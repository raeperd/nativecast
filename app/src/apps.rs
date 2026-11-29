// Built-in source: applications in the standard folders. The folders are read
// on every search, so an app installed while the launcher runs shows up at once.
// Results are ordered by how well the name matches, then by how often and how
// recently the app was opened from the launcher.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use unicode_normalization::UnicodeNormalization;

const MAX_RESULTS: usize = 8;
// Three recent opens lift a mid-word match over an unused prefix match.
const USAGE_BONUS_PER_OPEN: f64 = 10.;
const USAGE_BONUS_MAX: f64 = 30.;
const HALF_LIFE_MS: f64 = 10. * 24. * 60. * 60. * 1000.;

pub struct App {
    pub name: String,
    pub path: String,
}

/// `count` is the decayed number of opens as of `at`, in milliseconds since the epoch.
#[derive(Clone, Copy, Serialize, Deserialize)]
struct Usage {
    count: f64,
    at: f64,
}

pub struct Apps {
    dirs: Vec<PathBuf>,
    usage_file: PathBuf,
    usage: Mutex<HashMap<String, Usage>>,
}

impl Apps {
    /// Reads NATIVECAST_APP_DIRS (colon separated) and NATIVECAST_USAGE_FILE, which tests point at temporary paths.
    pub fn from_env(home: &Path) -> Self {
        let dirs = match std::env::var("NATIVECAST_APP_DIRS") {
            Ok(dirs) => dirs.split(':').map(PathBuf::from).collect(),
            Err(_) => vec!["/Applications".into(), "/System/Applications".into(), home.join("Applications")],
        };
        let usage_file = std::env::var_os("NATIVECAST_USAGE_FILE")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".nativecast/usage.json"));
        let usage =
            std::fs::read(&usage_file).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default();
        Self { dirs, usage_file, usage: Mutex::new(usage) }
    }

    pub fn search(&self, query: &str) -> Vec<App> {
        let usage = self.usage.lock().unwrap();
        let mut ranked: Vec<(f64, App)> = self
            .list()
            .into_iter()
            .filter_map(|app| {
                let bonus = (USAGE_BONUS_PER_OPEN * decayed_opens(&usage, &app.path)).min(USAGE_BONUS_MAX);
                match_score(query, &app.name).map(|score| (score + bonus, app))
            })
            .collect();
        ranked.sort_by(|(a_score, a), (b_score, b)| {
            b_score.total_cmp(a_score).then(a.name.len().cmp(&b.name.len())).then(a.name.cmp(&b.name))
        });
        ranked.into_iter().take(MAX_RESULTS).map(|(_, app)| app).collect()
    }

    /// What an empty search shows: the apps opened most.
    pub fn suggested(&self) -> Vec<App> {
        let usage = self.usage.lock().unwrap();
        let mut apps: Vec<App> = self.list().into_iter().filter(|app| usage.contains_key(&app.path)).collect();
        apps.sort_by(|a, b| decayed_opens(&usage, &b.path).total_cmp(&decayed_opens(&usage, &a.path)));
        apps.truncate(MAX_RESULTS);
        apps
    }

    pub fn record_open(&self, path: &str) {
        let mut usage = self.usage.lock().unwrap();
        let count = decayed_opens(&usage, path) + 1.;
        usage.insert(path.to_string(), Usage { count, at: now_ms() });
        if let Some(dir) = self.usage_file.parent() {
            _ = std::fs::create_dir_all(dir);
        }
        _ = std::fs::write(&self.usage_file, serde_json::to_vec(&*usage).unwrap());
    }

    /// Apps in each folder and one level of subfolders, such as Utilities.
    fn list(&self) -> Vec<App> {
        let mut apps = Vec::new();
        for dir in &self.dirs {
            for entry in names(dir) {
                let path = dir.join(&entry);
                if entry.ends_with(".app") {
                    apps.push(app(&path, &entry));
                } else {
                    apps.extend(
                        names(&path)
                            .into_iter()
                            .filter(|inner| inner.ends_with(".app"))
                            .map(|inner| app(&path.join(&inner), &inner)),
                    );
                }
            }
        }
        apps
    }
}

fn app(path: &Path, file: &str) -> App {
    // macOS stores Hangul file names decomposed (NFD); the search text is composed.
    App { name: file.trim_end_matches(".app").nfc().collect(), path: path.to_string_lossy().into_owned() }
}

/// A missing folder or a plain file reads as empty.
fn names(dir: &Path) -> Vec<String> {
    std::fs::read_dir(dir)
        .map(|entries| entries.filter_map(|entry| entry.ok()?.file_name().into_string().ok()).collect())
        .unwrap_or_default()
}

/// Opens halve every ten days, so daily use outranks one open last month.
fn decayed_opens(usage: &HashMap<String, Usage>, path: &str) -> f64 {
    usage.get(path).map_or(0., |used| used.count * 0.5_f64.powf((now_ms() - used.at) / HALF_LIFE_MS))
}

fn now_ms() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis() as f64
}

/// Whole name 100, name prefix 80, word prefix 60, word initials 50, substring
/// 40, letters in order 20. `tt` finds TickTick and `clc` finds Calculator.
fn match_score(query: &str, name: &str) -> Option<f64> {
    let needle = query.to_lowercase();
    let lower = name.to_lowercase();
    if lower == needle {
        return Some(100.);
    }
    if lower.starts_with(&needle) {
        return Some(80.);
    }
    let words = words(name);
    if words.iter().any(|word| word.starts_with(&needle)) {
        return Some(60.);
    }
    let initials: String = words.iter().filter_map(|word| word.chars().next()).collect();
    if initials.starts_with(&needle) {
        return Some(50.);
    }
    if lower.contains(&needle) {
        return Some(40.);
    }
    let mut wanted = needle.chars().peekable();
    for letter in lower.chars() {
        if wanted.peek() == Some(&letter) {
            wanted.next();
        }
    }
    wanted.peek().is_none().then_some(20.)
}

/// Lowercase words split at spaces, `-`, `_`, `.`, and lower-to-upper case changes.
fn words(name: &str) -> Vec<String> {
    let mut words = vec![String::new()];
    let mut previous_lower = false;
    for letter in name.chars() {
        if matches!(letter, ' ' | '-' | '_' | '.') || (previous_lower && letter.is_uppercase()) {
            words.push(String::new());
        }
        if !matches!(letter, ' ' | '-' | '_' | '.') {
            words.last_mut().unwrap().extend(letter.to_lowercase());
        }
        previous_lower = letter.is_lowercase();
    }
    words.retain(|word| !word.is_empty());
    words
}

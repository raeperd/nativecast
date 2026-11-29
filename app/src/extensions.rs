// Search across the built-in application source and Lua extensions.
//
// An extension is `<name>.lua` or a folder with `init.lua` in the extensions
// folder. It returns a table with `search(query, ctx)`, and optionally
// `keyword` and `query(query)`; see docs/extensions.md. Each extension runs on
// its own thread with its own Lua state, so a slow or broken one leaves the
// others alone. Saving a file reloads that extension.
//
// Only the latest search counts. Older searches see `ctx.cancelled()` turn
// true, `nativecast.sleep` returns false, and a busy loop is stopped.

use std::cell::Cell;
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use mlua::{Function, HookTriggers, Lua, LuaSerdeExt, Table, Value, VmState};
use notify::Watcher;
use smol::channel::Sender;

use crate::Event;
use crate::apps::Apps;

/// How long loading a file, a search, or a query hook may run.
const TIMEOUT: Duration = Duration::from_secs(5);
const RELOAD_DEBOUNCE: Duration = Duration::from_millis(50);

pub enum Action {
    Url(String),
    Copy(String),
    Open(String),
}

pub struct Row {
    pub source: String,
    pub title: String,
    pub subtitle: String,
    pub action: Action,
    /// An image file the extension named; application rows draw the app icon instead.
    pub icon: Option<String>,
}

/// A loaded extension, as the search side sees it.
#[derive(Clone)]
struct Extension {
    jobs: mpsc::Sender<Job>,
    keyword: Option<String>,
    has_query_hook: bool,
}

enum Job {
    Search { seq: u64, query: String, rows: mpsc::Sender<Row> },
    Query { seq: u64, query: String, reply: mpsc::Sender<String> },
}

pub struct Engine {
    apps: Apps,
    dir: PathBuf,
    extensions: Mutex<BTreeMap<String, Extension>>,
    /// The seq of the latest search; anything older is cancelled.
    current: Arc<AtomicU64>,
    events: Sender<Event>,
}

impl Engine {
    /// Loads every extension, reports `Ready`, then watches the folder.
    pub fn start(events: Sender<Event>) -> Arc<Self> {
        let home = PathBuf::from(std::env::var_os("HOME").expect("HOME"));
        let dir = std::env::var_os("NATIVECAST_EXTENSIONS_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".nativecast/extensions"));
        _ = std::fs::create_dir_all(&dir);
        let engine = Arc::new(Self {
            apps: Apps::from_env(&home),
            dir,
            extensions: Mutex::new(BTreeMap::new()),
            current: Arc::new(AtomicU64::new(0)),
            events,
        });
        let watcher_engine = engine.clone();
        thread::spawn(move || {
            let mut names: Vec<String> = std::fs::read_dir(&watcher_engine.dir)
                .map(|entries| entries.filter_map(|entry| entry.ok()?.file_name().into_string().ok()).collect())
                .unwrap_or_default();
            names.retain(|name| !name.starts_with('.'));
            names.sort();
            for name in names {
                watcher_engine.reload(&name);
            }
            watcher_engine.status("Ready".to_string());
            watcher_engine.watch();
        });
        engine
    }

    pub fn search(self: &Arc<Self>, seq: u64, query: String) {
        self.current.store(seq, Ordering::SeqCst);
        let engine = self.clone();
        thread::spawn(move || {
            _ = engine.events.send_blocking(Event::SearchStarted(seq));
            let extensions: Vec<(String, Extension)> =
                engine.extensions.lock().unwrap().iter().map(|(name, ext)| (name.clone(), ext.clone())).collect();
            let mut query = query;
            for (_, extension) in extensions.iter().filter(|(_, ext)| ext.has_query_hook) {
                let (reply, replies) = mpsc::channel();
                _ = extension.jobs.send(Job::Query { seq, query: query.clone(), reply });
                if let Ok(changed) = replies.recv() {
                    query = changed;
                }
            }
            // `stock 삼성` runs only the source with keyword `stock`, with query `삼성`.
            let (first, rest) = query.split_once(' ').unwrap_or((&query, ""));
            let keyword = extensions.iter().any(|(_, ext)| ext.keyword.as_deref() == Some(first)).then_some(first);
            let text = if keyword.is_some() { rest.trim() } else { query.trim() };
            let (rows, results) = mpsc::channel();
            if keyword.is_none() {
                let apps = if text.is_empty() { engine.apps.suggested() } else { engine.apps.search(text) };
                for app in apps {
                    _ = rows.send(Row {
                        source: "apps".to_string(),
                        title: app.name,
                        subtitle: app.path.clone(),
                        action: Action::Open(app.path),
                        icon: None,
                    });
                }
            }
            for (_, extension) in &extensions {
                let runs = match keyword {
                    Some(keyword) => extension.keyword.as_deref() == Some(keyword),
                    None => !text.is_empty(),
                };
                if runs {
                    _ = extension.jobs.send(Job::Search { seq, query: text.to_string(), rows: rows.clone() });
                }
            }
            drop(rows);
            for row in results {
                _ = engine.events.send_blocking(Event::Row(seq, row));
            }
            _ = engine.events.send_blocking(Event::SearchDone(seq));
        });
    }

    /// Opens the application and counts the open for ranking.
    pub fn open(self: &Arc<Self>, path: String) {
        let engine = self.clone();
        thread::spawn(move || {
            _ = std::process::Command::new("open").arg(&path).status();
            engine.apps.record_open(&path);
        });
    }

    fn status(&self, message: String) {
        _ = self.events.send_blocking(Event::Status(message));
    }

    /// Reloads each changed extension once things are quiet for RELOAD_DEBOUNCE.
    /// Reloads run one at a time on this thread, so a slow load cannot finish after a later removal.
    fn watch(&self) {
        let (changes, paths) = mpsc::channel();
        let mut watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
            if let Ok(event) = event {
                for path in event.paths {
                    _ = changes.send(path);
                }
            }
        })
        .expect("extension watcher");
        if let Err(error) = watcher.watch(&self.dir, notify::RecursiveMode::Recursive) {
            return self.status(format!("Error in extensions: {error}"));
        }
        // Paths may come back canonical, such as /private/var for /var.
        let canonical = self.dir.canonicalize().unwrap_or_else(|_| self.dir.clone());
        let name_of = |path: PathBuf| {
            let relative = path.strip_prefix(&self.dir).or_else(|_| path.strip_prefix(&canonical)).ok()?;
            let name = relative.components().next()?.as_os_str().to_str()?.to_string();
            (!name.starts_with('.')).then_some(name)
        };
        while let Ok(path) = paths.recv() {
            let mut changed: HashSet<String> = name_of(path).into_iter().collect();
            while let Ok(path) = paths.recv_timeout(RELOAD_DEBOUNCE) {
                changed.extend(name_of(path));
            }
            for name in changed {
                self.reload(&name);
            }
        }
    }

    fn reload(&self, name: &str) {
        let path = self.dir.join(name);
        let entry = if path.is_dir() { Some(path.join("init.lua")) } else { Some(path).filter(|path| path.is_file()) };
        let Some(entry) = entry.filter(|entry| entry.is_file() && entry.extension().is_some_and(|ext| ext == "lua"))
        else {
            self.extensions.lock().unwrap().remove(name);
            return self.status(format!("Removed {name}"));
        };
        let started = Instant::now();
        let (jobs, queue) = mpsc::channel();
        let (loaded, load_result) = mpsc::channel();
        let current = self.current.clone();
        let events = self.events.clone();
        let thread_name = name.to_string();
        thread::spawn(move || run(&thread_name, &entry, current, events, loaded, queue));
        match load_result.recv() {
            Ok(Ok((keyword, has_query_hook))) => {
                self.extensions.lock().unwrap().insert(name.to_string(), Extension { jobs, keyword, has_query_hook });
                self.status(format!("Loaded {name} in {} ms", started.elapsed().as_millis()));
            }
            Ok(Err(message)) => {
                self.extensions.lock().unwrap().remove(name);
                self.status(format!("Error in {name}: {message}"));
            }
            Err(_) => {
                self.extensions.lock().unwrap().remove(name);
            }
        }
    }
}

/// The time limit and seq of the call running now, which the instruction hook checks.
#[derive(Clone, Copy)]
struct Call {
    seq: Option<u64>,
    deadline: Instant,
}

/// The extension thread: loads the file, reports through `loaded`, then serves jobs
/// until the extension is replaced or removed and `queue` closes.
fn run(
    name: &str,
    entry: &Path,
    current: Arc<AtomicU64>,
    events: Sender<Event>,
    loaded: mpsc::Sender<Result<(Option<String>, bool), String>>,
    queue: mpsc::Receiver<Job>,
) {
    let lua = Lua::new();
    let call: Rc<Cell<Option<Call>>> = Rc::new(Cell::new(None));
    let is_cancelled = {
        let current = current.clone();
        move |call: &Call| call.seq.is_some_and(|seq| current.load(Ordering::SeqCst) != seq)
    };
    let hook_call = call.clone();
    let hook_cancelled = is_cancelled.clone();
    lua.set_hook(HookTriggers::new().every_nth_instruction(1000), move |_, _| match hook_call.get() {
        Some(call) if hook_cancelled(&call) => Err(mlua::Error::runtime("cancelled")),
        Some(call) if Instant::now() > call.deadline => Err(mlua::Error::runtime("timed out after 5s")),
        _ => Ok(VmState::Continue),
    })
    .expect("lua hook");
    let dir = entry.parent().unwrap().to_path_buf();
    let module = install_api(&lua, &dir, call.clone(), is_cancelled.clone()).and_then(|()| {
        call.set(Some(Call { seq: None, deadline: Instant::now() + TIMEOUT }));
        let source = std::fs::read_to_string(entry)?;
        let module: Table = lua.load(source).set_name(format!("@{}", entry.display())).eval()?;
        call.set(None);
        let search: Option<Function> = module.get("search")?;
        let query: Option<Function> = module.get("query")?;
        let keyword: Option<String> = module.get("keyword")?;
        if search.is_none() && query.is_none() {
            return Err(mlua::Error::runtime("the returned table has neither `search` nor `query`"));
        }
        Ok((search, query, keyword))
    });
    let (search, query_hook) = match module {
        Ok((search, query, keyword)) => {
            _ = loaded.send(Ok((keyword, query.is_some())));
            (search, query)
        }
        Err(error) => {
            _ = loaded.send(Err(first_line(&error)));
            return;
        }
    };
    let report = |seq: u64, error: mlua::Error| {
        // A cancelled call ends with an error on purpose; only real failures are shown.
        if current.load(Ordering::SeqCst) == seq {
            _ = events.send_blocking(Event::Status(format!("Error in {name}: {}", first_line(&error))));
        }
    };
    for job in queue {
        match job {
            Job::Search { seq, query, rows } => {
                let Some(search) = &search else { continue };
                if current.load(Ordering::SeqCst) != seq {
                    continue;
                }
                call.set(Some(Call { seq: Some(seq), deadline: Instant::now() + TIMEOUT }));
                let result = context(&lua, seq, &current).and_then(|ctx| search.call::<Value>((query, ctx)));
                call.set(None);
                match result.and_then(|items| parse_items(name, &dir, items)) {
                    Ok(items) => items.into_iter().for_each(|row| _ = rows.send(row)),
                    Err(error) => report(seq, error),
                }
            }
            Job::Query { seq, query, reply } => {
                let Some(hook) = &query_hook else { continue };
                call.set(Some(Call { seq: Some(seq), deadline: Instant::now() + TIMEOUT }));
                let result = hook.call::<Option<String>>(query.clone());
                call.set(None);
                match result {
                    Ok(changed) => _ = reply.send(changed.unwrap_or(query)),
                    Err(error) => {
                        report(seq, error);
                        _ = reply.send(query);
                    }
                }
            }
        }
    }
}

/// `ctx.cancelled()` turns true once the user types again.
fn context(lua: &Lua, seq: u64, current: &Arc<AtomicU64>) -> mlua::Result<Table> {
    let current = current.clone();
    let ctx = lua.create_table()?;
    ctx.set("cancelled", lua.create_function(move |_, ()| Ok(current.load(Ordering::SeqCst) != seq))?)?;
    Ok(ctx)
}

/// The `nativecast` global: http.get, json.decode, url.encode, and sleep.
/// `require` also finds modules in the extension's folder.
fn install_api(
    lua: &Lua,
    dir: &Path,
    call: Rc<Cell<Option<Call>>>,
    is_cancelled: impl Fn(&Call) -> bool + Clone + 'static,
) -> mlua::Result<()> {
    let package: Table = lua.globals().get("package")?;
    let path: String = package.get("path")?;
    package.set("path", format!("{0}/?.lua;{0}/?/init.lua;{path}", dir.display()))?;

    let api = lua.create_table()?;
    let http = lua.create_table()?;
    let http_call = call.clone();
    let http_cancelled = is_cancelled.clone();
    http.set(
        "get",
        lua.create_function(move |_, url: String| {
            let remaining =
                http_call.get().map_or(TIMEOUT, |call| call.deadline.saturating_duration_since(Instant::now()));
            let agent: ureq::Agent = ureq::Agent::config_builder()
                .timeout_global(Some(remaining))
                .http_status_as_error(false)
                .build()
                .into();
            let response = agent.get(&url).call().map_err(mlua::Error::external)?;
            let status = response.status().as_u16();
            let body = response.into_body().read_to_string().map_err(mlua::Error::external)?;
            if http_call.get().is_some_and(|call| http_cancelled(&call)) {
                return Err(mlua::Error::runtime("cancelled"));
            }
            Ok((body, status))
        })?,
    )?;
    api.set("http", http)?;

    let json = lua.create_table()?;
    json.set(
        "decode",
        lua.create_function(|lua, text: String| {
            let value: serde_json::Value = serde_json::from_str(&text).map_err(mlua::Error::external)?;
            lua.to_value(&value)
        })?,
    )?;
    api.set("json", json)?;

    let url = lua.create_table()?;
    url.set("encode", lua.create_function(|_, text: String| Ok(percent_encode(&text)))?)?;
    api.set("url", url)?;

    api.set(
        "sleep",
        lua.create_function(move |_, ms: u64| {
            let until = Instant::now() + Duration::from_millis(ms);
            while Instant::now() < until {
                if let Some(call) = call.get() {
                    if is_cancelled(&call) {
                        return Ok(false);
                    }
                    if Instant::now() > call.deadline {
                        return Err(mlua::Error::runtime("timed out after 5s"));
                    }
                }
                thread::sleep(Duration::from_millis(10).min(until.saturating_duration_since(Instant::now())));
            }
            Ok(true)
        })?,
    )?;
    lua.globals().set("nativecast", api)
}

/// Items are tables with `title`, and optionally `subtitle`, `url`, `copy`, and `icon`.
/// Enter opens `url`, or else copies `copy`, or else the title.
fn parse_items(name: &str, dir: &Path, items: Value) -> mlua::Result<Vec<Row>> {
    let Value::Table(items) = items else { return Ok(Vec::new()) };
    items
        .sequence_values::<Table>()
        .map(|item| {
            let item = item?;
            let title: String = item.get("title")?;
            let url: Option<String> = item.get("url")?;
            let copy: Option<String> = item.get("copy")?;
            let icon: Option<String> = item.get("icon")?;
            Ok(Row {
                source: name.to_string(),
                subtitle: item.get::<Option<String>>("subtitle")?.unwrap_or_default(),
                action: match url {
                    Some(url) => Action::Url(url),
                    None => Action::Copy(copy.unwrap_or_else(|| title.clone())),
                },
                title,
                icon: icon.map(|icon| dir.join(icon).to_string_lossy().into_owned()),
            })
        })
        .collect()
}

fn percent_encode(text: &str) -> String {
    text.bytes()
        .map(|byte| match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (byte as char).to_string(),
            _ => format!("%{byte:02X}"),
        })
        .collect()
}

fn first_line(error: &mlua::Error) -> String {
    error.to_string().lines().next().unwrap_or_default().to_string()
}

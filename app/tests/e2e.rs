// Real app, real extension files, real system apps. The app runs with
// NATIVECAST_CONTROL, so it reads test commands on stdin and prints its state as
// JSON on `snapshot`. Each test starts its own app in its own folder.
// Run with scripts/test-e2e.sh: one app at a time, since each registers the
// global shortcut and a menu bar item.

use std::io::{BufRead, BufReader, Lines, Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::Deserialize;

#[derive(Deserialize, Debug)]
#[serde(rename_all = "camelCase")]
struct Snapshot {
    status: String,
    status_events: u64,
    query: String,
    composing: bool,
    searching: bool,
    visible: bool,
    active: Option<bool>,
    rows: Vec<Row>,
}

#[derive(Deserialize, Debug)]
struct Row {
    title: String,
    icon: Option<String>,
}

impl Snapshot {
    /// Result titles from top to bottom.
    fn titles(&self) -> Vec<&str> {
        self.rows.iter().map(|row| row.title.as_str()).collect()
    }
}

struct Launcher {
    child: Child,
    stdin: ChildStdin,
    lines: Lines<BufReader<ChildStdout>>,
    home: PathBuf,
}

impl Launcher {
    fn start() -> Self {
        Self::start_with_opened(&[])
    }

    /// Starts with `opened` apps already counted as opened once, just now.
    fn start_with_opened(opened: &[&str]) -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let home = std::env::temp_dir().join(format!(
            "nativecast-e2e-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::SeqCst)
        ));
        _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(home.join("extensions")).unwrap();
        // Links to real system apps, so results do not depend on what this machine has installed.
        std::fs::create_dir_all(home.join("apps")).unwrap();
        for app in ["Calculator", "Calendar", "Utilities/Activity Monitor"] {
            let name = app.rsplit('/').next().unwrap();
            std::os::unix::fs::symlink(
                format!("/System/Applications/{app}.app"),
                home.join(format!("apps/{name}.app")),
            )
            .unwrap();
        }
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis() as f64;
        let usage: serde_json::Map<String, serde_json::Value> = opened
            .iter()
            .map(|app| {
                (home.join("apps").join(app).display().to_string(), serde_json::json!({ "count": 1, "at": now }))
            })
            .collect();
        std::fs::write(home.join("usage.json"), serde_json::to_vec(&usage).unwrap()).unwrap();

        let mut child = Command::new(env!("CARGO_BIN_EXE_nativecast"))
            .env("NATIVECAST_CONTROL", "1")
            .env("NATIVECAST_EXTENSIONS_DIR", home.join("extensions"))
            .env("NATIVECAST_APP_DIRS", home.join("apps"))
            .env("NATIVECAST_USAGE_FILE", home.join("usage.json"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take().unwrap();
        let lines = BufReader::new(child.stdout.take().unwrap()).lines();
        let mut launcher = Self { child, stdin, lines, home };
        launcher.wait_for("the extensions to load", |s| s.status == "Ready");
        launcher
    }

    fn extensions(&self) -> PathBuf {
        self.home.join("extensions")
    }

    fn send(&mut self, command: &str) {
        writeln!(self.stdin, "{command}").unwrap();
    }

    fn snapshot(&mut self) -> Snapshot {
        self.send("snapshot");
        serde_json::from_str(&self.lines.next().unwrap().unwrap()).unwrap()
    }

    fn wait_for(&mut self, what: &str, check: impl Fn(&Snapshot) -> bool) -> Snapshot {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let snapshot = self.snapshot();
            if check(&snapshot) {
                return snapshot;
            }
            assert!(Instant::now() < deadline, "timed out waiting for {what}; last state: {snapshot:?}");
            thread::sleep(Duration::from_millis(50));
        }
    }

    fn type_text(&mut self, text: &str) {
        self.send(&format!("type {text}"));
    }

    fn listed(&mut self, title: &str) -> Snapshot {
        self.wait_for(&format!("row {title:?}"), |s| s.titles().contains(&title))
    }

    /// The finished search for `query`.
    fn results(&mut self, query: &str) -> Snapshot {
        self.wait_for(&format!("results for {query:?}"), |s| s.query == query && !s.searching)
    }

    /// Waits for a status change after `after` that starts with `prefix`.
    fn status(&mut self, prefix: &str, after: u64) -> Snapshot {
        self.wait_for(&format!("status {prefix:?}"), |s| s.status_events > after && s.status.starts_with(prefix))
    }

    /// Built outside and moved in, so the watcher sees one change and loads once.
    fn install(&mut self, name: &str, source: &str) {
        let staged = self.home.join(name);
        std::fs::write(&staged, source).unwrap();
        self.move_in(&staged, name);
    }

    fn move_in(&mut self, staged: &Path, name: &str) {
        let after = self.snapshot().status_events;
        std::fs::rename(staged, self.extensions().join(name)).unwrap();
        self.status(&format!("Loaded {name} in"), after);
    }

    fn uninstall(&mut self, name: &str) {
        let after = self.snapshot().status_events;
        let path = self.extensions().join(name);
        if path.is_dir() { std::fs::remove_dir_all(path) } else { std::fs::remove_file(path) }.unwrap();
        self.status(&format!("Removed {name}"), after);
    }
}

impl Drop for Launcher {
    fn drop(&mut self) {
        _ = self.child.kill();
        _ = self.child.wait();
        _ = std::fs::remove_dir_all(&self.home);
    }
}

fn echo(prefix: &str) -> String {
    format!(
        r#"return {{ search = function(q) return {{ {{ title = "{prefix} " .. q, copy = "{prefix} copied " .. q }} }} end }}"#
    )
}

fn front_app() -> String {
    let asn = Command::new("lsappinfo").arg("front").output().unwrap().stdout;
    let asn = String::from_utf8(asn).unwrap();
    let info = Command::new("lsappinfo").args(["info", "-only", "bundlepath", asn.trim()]).output().unwrap().stdout;
    String::from_utf8(info).unwrap()
}

fn clipboard() -> String {
    String::from_utf8(Command::new("pbpaste").output().unwrap().stdout).unwrap()
}

fn set_clipboard(text: &str) {
    let mut copy = Command::new("pbcopy").stdin(Stdio::piped()).spawn().unwrap();
    copy.stdin.take().unwrap().write_all(text.as_bytes()).unwrap();
    copy.wait().unwrap();
}

#[test]
fn a_dropped_extension_shows_results() {
    let mut launcher = Launcher::start();
    launcher.install("drop.lua", &echo("dropped"));
    launcher.type_text("one");
    launcher.listed("dropped one");
}

#[test]
fn editing_an_extension_changes_the_next_search() {
    let mut launcher = Launcher::start();
    launcher.install("edit.lua", &echo("before"));
    launcher.type_text("two");
    launcher.listed("before two");
    launcher.install("edit.lua", &echo("after"));
    launcher.type_text("three");
    launcher.listed("after three");
}

#[test]
fn a_broken_extension_shows_an_error_leaves_others_working_and_recovers() {
    let mut launcher = Launcher::start();
    launcher.install("good.lua", &echo("good"));
    let after = launcher.snapshot().status_events;
    std::fs::write(launcher.home.join("broken.lua"), "return {").unwrap();
    std::fs::rename(launcher.home.join("broken.lua"), launcher.extensions().join("broken.lua")).unwrap();
    launcher.status("Error in broken.lua", after);
    launcher.type_text("four");
    launcher.listed("good four");
    launcher.install("broken.lua", &echo("fixed"));
    launcher.type_text("five");
    launcher.wait_for("both results", |s| s.titles().contains(&"good five") && s.titles().contains(&"fixed five"));
}

#[test]
fn an_error_while_searching_names_the_extension() {
    let mut launcher = Launcher::start();
    launcher.install("fails.lua", r#"return { search = function(q) error("no network") end }"#);
    let after = launcher.snapshot().status_events;
    launcher.type_text("six");
    let failed = launcher.status("Error in fails.lua", after);
    assert!(failed.status.contains("no network"), "{}", failed.status);
}

#[test]
fn deleting_an_extension_removes_its_results() {
    let mut launcher = Launcher::start();
    launcher.install("gone.lua", &echo("gone"));
    launcher.install("stays.lua", &echo("stays"));
    launcher.type_text("six");
    launcher.listed("gone six");
    launcher.uninstall("gone.lua");
    launcher.type_text("seven");
    assert_eq!(launcher.results("seven").titles(), ["stays seven"]);
}

#[test]
fn a_query_hook_rewrites_the_search_for_other_extensions() {
    let mut launcher = Launcher::start();
    launcher.install("alias.lua", r#"return { query = function(q) if q == "삼전" then return "삼성전자" end end }"#);
    launcher.install("echo.lua", &echo("echo"));
    launcher.type_text("삼전");
    launcher.listed("echo 삼성전자");
}

#[test]
fn a_keyword_runs_only_the_matching_source() {
    let mut launcher = Launcher::start();
    launcher.install("all.lua", &echo("all"));
    launcher.install(
        "stock.lua",
        r#"return { keyword = "stock", search = function(q) return { { title = "stock " .. q } } end }"#,
    );
    launcher.type_text("stock 삼성");
    assert_eq!(launcher.results("stock 삼성").titles(), ["stock 삼성"]);
}

#[test]
fn a_folder_extension_can_require_its_own_modules() {
    let mut launcher = Launcher::start();
    let staged = launcher.home.join("greeter");
    std::fs::create_dir_all(staged.join("lib")).unwrap();
    std::fs::write(staged.join("lib/greeting.lua"), r#"return { greet = function(q) return "greeted " .. q end }"#)
        .unwrap();
    std::fs::write(
        staged.join("init.lua"),
        r#"local greeting = require("lib.greeting")
           return { search = function(q) return { { title = greeting.greet(q) } } end }"#,
    )
    .unwrap();
    launcher.move_in(&staged, "greeter");
    launcher.type_text("eight");
    launcher.listed("greeted eight");
}

#[test]
fn an_extension_can_fetch_json_over_http() {
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = server.local_addr().unwrap().port();
    thread::spawn(move || {
        for stream in server.incoming() {
            let mut stream = stream.unwrap();
            let mut request = [0; 4096];
            let read = stream.read(&mut request).unwrap();
            let path = String::from_utf8_lossy(&request[..read]).split(' ').nth(1).unwrap_or_default().to_string();
            let body = serde_json::json!({ "items": [{ "name": format!("fetched {path}") }] }).to_string();
            let response =
                format!("HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len());
            stream.write_all(response.as_bytes()).unwrap();
        }
    });
    let mut launcher = Launcher::start();
    launcher.install(
        "fetch.lua",
        &format!(
            r#"return {{ search = function(q)
                 local body, status = nativecast.http.get("http://127.0.0.1:{port}/?q=" .. nativecast.url.encode(q))
                 local item = nativecast.json.decode(body).items[1]
                 return {{ {{ title = item.name .. " " .. status }} }}
               end }}"#
        ),
    );
    launcher.type_text("삼성 전자");
    launcher.listed("fetched /?q=%EC%82%BC%EC%84%B1%20%EC%A0%84%EC%9E%90 200");
}

#[test]
fn a_fast_source_shows_before_a_slow_one_finishes() {
    let mut launcher = Launcher::start();
    launcher.install("fast.lua", &echo("fast"));
    launcher.install(
        "slow.lua",
        r#"return { search = function(q) nativecast.sleep(2000) return { { title = "slow " .. q } } end }"#,
    );
    launcher.type_text("nine");
    assert!(!launcher.listed("fast nine").titles().contains(&"slow nine"));
    launcher.listed("slow nine");
}

#[test]
fn typing_on_cancels_earlier_searches_without_reporting_an_error() {
    let mut launcher = Launcher::start();
    let log = launcher.home.join("cancelled.log");
    launcher.install(
        "cancel.lua",
        &format!(
            r#"return {{ search = function(q, ctx)
                 if not nativecast.sleep(800) then
                   local log = io.open({log:?}, "a") log:write(q, "\n") log:close()
                   return {{}}
                 end
                 return {{ {{ title = "cancel " .. q }} }}
               end }}"#
        ),
    );
    for query in ["t", "te", "ten"] {
        launcher.type_text(query);
    }
    let finished = launcher.results("ten");
    assert_eq!(finished.titles(), ["cancel ten"]);
    assert!(finished.status.starts_with("Loaded cancel.lua"), "{}", finished.status);
    // A search that was already stale when its turn came is skipped without running.
    let cancelled = std::fs::read_to_string(&log).unwrap_or_default();
    assert!(cancelled.lines().all(|query| query == "t" || query == "te"), "{cancelled:?}");
}

#[test]
fn a_busy_loop_stops_when_the_user_types_again() {
    let mut launcher = Launcher::start();
    launcher.install(
        "spin.lua",
        r#"return { search = function(q) if q == "spin" then while true do end end return { { title = "ok " .. q } } end }"#,
    );
    launcher.type_text("spin");
    thread::sleep(Duration::from_millis(200));
    launcher.type_text("after");
    let finished = launcher.results("after");
    assert_eq!(finished.titles(), ["ok after"]);
    assert!(finished.status.starts_with("Loaded spin.lua"), "{}", finished.status);
}

#[test]
fn korean_composition_searches_and_commits() {
    let mut launcher = Launcher::start();
    launcher.install("ime.lua", &echo("ime"));
    launcher.send("compose ㅎ");
    launcher.listed("ime ㅎ");
    launcher.send("compose 하");
    launcher.listed("ime 하");
    launcher.send("compose 한");
    launcher.send("commit");
    let committed = launcher.listed("ime 한");
    assert_eq!(committed.query, "한");
    assert!(!committed.composing);
}

#[test]
fn arrow_selection_and_enter_copy_the_selected_result() {
    let saved = clipboard();
    let mut launcher = Launcher::start();
    launcher.install(
        "copy.lua",
        r#"return { search = function(q) return {
             { title = "first " .. q, copy = "first copied" },
             { title = "second " .. q, copy = "second copied" },
           } end }"#,
    );
    launcher.type_text("eleven");
    launcher.listed("second eleven");
    launcher.send("next");
    launcher.send("enter");
    let deadline = Instant::now() + Duration::from_secs(5);
    while clipboard() != "second copied" && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(100));
    }
    let copied = clipboard();
    set_clipboard(&saved);
    assert_eq!(copied, "second copied");
}

#[test]
fn an_extension_result_shows_the_icon_file_it_names() {
    let mut launcher = Launcher::start();
    let staged = launcher.home.join("iconic");
    std::fs::create_dir(&staged).unwrap();
    std::fs::write(
        staged.join("icon.svg"),
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 8 8"><rect width="8" height="8"/></svg>"#,
    )
    .unwrap();
    std::fs::write(
        staged.join("init.lua"),
        r#"return { search = function(q) return { { title = "with icon " .. q, icon = "icon.svg" }, { title = "plain " .. q } } end }"#,
    )
    .unwrap();
    launcher.move_in(&staged, "iconic");
    launcher.type_text("twelve");
    let shown = launcher.results("twelve");
    let icon = launcher.extensions().join("iconic/icon.svg").display().to_string();
    assert_eq!(shown.rows[0].icon.as_deref(), Some(icon.as_str()));
    assert_eq!(shown.rows[1].icon, None);
}

#[test]
fn applications_rank_by_how_well_the_name_matches() {
    let mut launcher = Launcher::start();
    launcher.type_text("cal");
    assert_eq!(launcher.results("cal").titles(), ["Calendar", "Calculator"]);
    launcher.type_text("am");
    assert_eq!(launcher.results("am").titles()[0], "Activity Monitor");
    launcher.type_text("clc");
    assert_eq!(launcher.results("clc").titles(), ["Calculator"]);
}

#[test]
fn applications_show_their_icon() {
    let mut launcher = Launcher::start();
    launcher.type_text("calcu");
    launcher.wait_for("the Calculator icon", |s| s.rows.first().is_some_and(|row| row.icon.is_some()));
}

#[test]
fn an_application_opens_on_enter_and_the_open_is_counted() {
    let running = || Command::new("pgrep").args(["-x", "Calculator"]).output().unwrap().status.success();
    let was_running = running();
    let mut launcher = Launcher::start();
    launcher.type_text("calcu");
    launcher.listed("Calculator");
    launcher.send("enter");
    let deadline = Instant::now() + Duration::from_secs(5);
    while !running() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(100));
    }
    assert!(running());
    if !was_running {
        Command::new("pkill").args(["-x", "Calculator"]).status().unwrap();
    }
    let usage: serde_json::Map<String, serde_json::Value> =
        serde_json::from_slice(&std::fs::read(launcher.home.join("usage.json")).unwrap()).unwrap();
    assert_eq!(usage.keys().collect::<Vec<_>>(), [&launcher.home.join("apps/Calculator.app").display().to_string()]);
}

#[test]
fn an_opened_application_ranks_above_an_equal_match() {
    let mut launcher = Launcher::start_with_opened(&["Calculator.app"]);
    launcher.type_text("cal");
    assert_eq!(launcher.results("cal").titles(), ["Calculator", "Calendar"]);
}

#[test]
fn an_empty_search_suggests_opened_applications() {
    let mut launcher = Launcher::start_with_opened(&["Calculator.app"]);
    launcher.type_text("x");
    launcher.results("x");
    launcher.type_text("");
    assert_eq!(launcher.results("").titles(), ["Calculator"]);
}

#[test]
fn showing_the_window_starts_from_an_empty_search_and_leaves_the_front_app_in_front() {
    let mut launcher = Launcher::start_with_opened(&["Calculator.app"]);
    launcher.type_text("am");
    launcher.results("am");
    let front = front_app();
    launcher.send("toggle");
    let shown = launcher.wait_for("the window", |s| s.visible && s.query.is_empty() && !s.searching);
    let front_while_shown = front_app();
    launcher.send("toggle");
    assert_eq!(shown.titles(), ["Calculator"]);
    assert_eq!(shown.active, Some(true));
    assert_eq!(front_while_shown, front);
    launcher.wait_for("the window to hide", |s| !s.visible);
    assert_eq!(front_app(), front);
}

#[test]
fn an_application_added_to_a_subfolder_shows_up_without_a_restart() {
    let mut launcher = Launcher::start();
    std::fs::create_dir(launcher.home.join("apps/Games")).unwrap();
    std::os::unix::fs::symlink("/System/Applications/Chess.app", launcher.home.join("apps/Games/Chess.app")).unwrap();
    launcher.type_text("chess");
    launcher.listed("Chess");
}

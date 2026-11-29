// The launcher UI. The window is a non-activating panel, so the app in front
// keeps being the active app while the launcher takes the keyboard, and gets
// the keyboard back when the panel closes.

mod apps;
mod extensions;
mod icon;
mod input;

use std::collections::HashMap;
use std::io::BufRead;
use std::path::PathBuf;
use std::sync::Arc;

use global_hotkey::hotkey::{Code, HotKey, Modifiers};
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
use gpui::{
    App, AppContext, Application, Bounds, ClipboardItem, Context, Entity, Focusable, Image, ImageFormat, ImageSource,
    KeyBinding, ScrollStrategy, SharedString, UniformListScrollHandle, Window, WindowBackgroundAppearance,
    WindowBounds, WindowHandle, WindowKind, WindowOptions, actions, div, img, prelude::*, px, rgb, size, uniform_list,
};
use tray_icon::menu::{Menu, MenuEvent, MenuItem};
use tray_icon::{TrayIcon, TrayIconBuilder};

use extensions::{Action, Engine, Row};
use input::TextInput;

actions!(launcher, [SelectNext, SelectPrevious, Activate, Hide]);

pub enum Event {
    /// An extension load, error, or removal, or a setup failure, shown in the status bar.
    Status(String),
    SearchStarted(u64),
    Row(u64, Row),
    SearchDone(u64),
    Hotkey,
    Menu(String),
    /// A test command from stdin, see `control`.
    Control(String),
}

struct Launcher {
    input: Entity<TextInput>,
    engine: Arc<Engine>,
    /// The query the last search was sent for.
    query: String,
    seq: u64,
    /// True until every source has answered the current search.
    searching: bool,
    rows: Vec<Row>,
    /// Application icons by bundle path. `None` while loading or when there is none.
    icons: HashMap<String, Option<Arc<Image>>>,
    selected: usize,
    status: SharedString,
    /// Counts status changes, so a test can tell a repeated status from a new one.
    status_events: u64,
    window: Option<WindowHandle<Launcher>>,
    scroll: UniformListScrollHandle,
    /// Removed from the menu bar when dropped.
    _tray: TrayIcon,
    toggle_item: MenuItem,
}

fn main() {
    Application::new().run(|cx: &mut App| {
        hide_from_dock();
        input::bind_keys(cx);
        cx.bind_keys([
            KeyBinding::new("down", SelectNext, Some("Launcher")),
            KeyBinding::new("up", SelectPrevious, Some("Launcher")),
            KeyBinding::new("enter", Activate, Some("Launcher")),
            KeyBinding::new("escape", Hide, Some("Launcher")),
        ]);
        let (events, receiver) = smol::channel::unbounded();
        let engine = Engine::start(events.clone());
        let launcher = cx.new(|cx| Launcher::new(engine, cx));
        cx.spawn(async move |cx| {
            while let Ok(event) = receiver.recv().await {
                if launcher.update(cx, |launcher, cx| launcher.on_event(event, cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
        // Control+Option+Space. Option+Space is often taken by other launchers.
        let hotkeys = GlobalHotKeyManager::new().expect("hotkey manager");
        let hotkey = HotKey::new(Some(Modifiers::CONTROL | Modifiers::ALT), Code::Space);
        if let Err(error) = hotkeys.register(hotkey) {
            _ = events.send_blocking(Event::Status(format!("Shortcut failed: {error}")));
        }
        std::mem::forget(hotkeys);
        let hotkey_events = events.clone();
        GlobalHotKeyEvent::set_event_handler(Some(move |event: GlobalHotKeyEvent| {
            if event.state == HotKeyState::Pressed {
                _ = hotkey_events.send_blocking(Event::Hotkey);
            }
        }));
        let menu_events = events.clone();
        MenuEvent::set_event_handler(Some(std::sync::Arc::new(move |event: MenuEvent| {
            _ = menu_events.send_blocking(Event::Menu(event.id.0));
        })));
        if std::env::var_os("NATIVECAST_CONTROL").is_some() {
            std::thread::spawn(move || {
                for line in std::io::stdin().lock().lines().map_while(Result::ok) {
                    _ = events.send_blocking(Event::Control(line));
                }
            });
        }
    });
}

/// GPUI makes the app a regular one at launch, with a Dock icon.
fn hide_from_dock() {
    use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy};
    let main_thread = objc2::MainThreadMarker::new().expect("main thread");
    NSApplication::sharedApplication(main_thread).setActivationPolicy(NSApplicationActivationPolicy::Accessory);
}

impl Launcher {
    fn new(engine: Arc<Engine>, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| TextInput::new("Search applications and extensions…", cx));
        cx.subscribe(&input, |this, input, _: &input::Changed, cx| {
            let text = input.read(cx).text().to_string();
            if text != this.query {
                this.search(text, cx);
            }
        })
        .detach();
        let toggle_item = MenuItem::with_id("toggle", "Show", true, None);
        let menu = Menu::new();
        menu.append_items(&[&toggle_item, &MenuItem::with_id("quit", "Quit", true, None)]).expect("tray menu");
        let tray = TrayIconBuilder::new()
            .with_title("NC")
            .with_tooltip("nativecast")
            .with_menu(Box::new(menu))
            .build()
            .expect("tray icon");
        Self {
            input,
            engine,
            query: String::new(),
            seq: 0,
            searching: false,
            rows: Vec::new(),
            icons: HashMap::new(),
            selected: 0,
            status: "Loading extensions…".into(),
            status_events: 0,
            window: None,
            scroll: UniformListScrollHandle::new(),
            _tray: tray,
            toggle_item,
        }
    }

    fn on_event(&mut self, event: Event, cx: &mut Context<Self>) {
        match event {
            Event::Status(message) => {
                self.status = message.into();
                self.status_events += 1;
            }
            Event::SearchStarted(seq) if seq == self.seq => {
                self.rows.clear();
                self.selected = 0;
                self.scroll.scroll_to_item(0, ScrollStrategy::Top);
            }
            Event::Row(seq, row) if seq == self.seq => {
                if let Action::Open(path) = &row.action {
                    self.load_icon(path.clone(), cx);
                }
                self.rows.push(row);
            }
            Event::SearchDone(seq) if seq == self.seq => self.searching = false,
            Event::SearchStarted(_) | Event::Row(..) | Event::SearchDone(_) => {}
            Event::Hotkey => self.toggle(cx),
            Event::Menu(id) if id == "toggle" => self.toggle(cx),
            Event::Menu(id) if id == "quit" => cx.quit(),
            Event::Menu(_) => {}
            Event::Control(command) => self.control(&command, cx),
        }
        cx.notify();
    }

    /// Reads the icon once per path, off the main thread.
    fn load_icon(&mut self, path: String, cx: &mut Context<Self>) {
        if self.icons.contains_key(&path) {
            return;
        }
        self.icons.insert(path.clone(), None);
        cx.spawn(async move |this, cx| {
            let lookup = path.clone();
            let png = cx.background_spawn(async move { icon::png(&lookup, 32.) }).await;
            let image = png.map(|bytes| Arc::new(Image::from_bytes(ImageFormat::Png, bytes)));
            _ = this.update(cx, |this, cx| {
                this.icons.insert(path, image);
                cx.notify();
            });
        })
        .detach();
    }

    fn icon(&self, row: &Row) -> Option<ImageSource> {
        match (&row.icon, &row.action) {
            (Some(path), _) => Some(PathBuf::from(path).into()),
            (None, Action::Open(path)) => self.icons.get(path).cloned().flatten().map(ImageSource::from),
            (None, _) => None,
        }
    }

    fn search(&mut self, query: String, cx: &mut Context<Self>) {
        self.seq += 1;
        self.searching = true;
        self.query = query;
        self.engine.search(self.seq, self.query.clone());
        cx.notify();
    }

    fn toggle(&mut self, cx: &mut Context<Self>) {
        if self.window.is_some() { self.hide(cx) } else { self.show(cx) }
    }

    /// The window opens on an empty search, which lists often-opened apps.
    fn show(&mut self, cx: &mut Context<Self>) {
        self.rows.clear();
        self.selected = 0;
        self.search(String::new(), cx);
        self.input.update(cx, |input, cx| input.set_text("", cx));
        self.toggle_item.set_text("Hide");
        let launcher = cx.entity();
        let input = self.input.focus_handle(cx);
        cx.defer(move |cx| {
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(None, size(px(640.), px(420.)), cx))),
                titlebar: None,
                kind: WindowKind::PopUp,
                is_movable: false,
                is_resizable: false,
                is_minimizable: false,
                window_background: WindowBackgroundAppearance::Transparent,
                ..Default::default()
            };
            let window = cx.open_window(options, |window, _| {
                window.focus(&input);
                launcher.clone()
            });
            if let Ok(window) = window {
                launcher.update(cx, |launcher, _| launcher.window = Some(window));
            }
        });
    }

    fn hide(&mut self, cx: &mut Context<Self>) {
        self.toggle_item.set_text("Show");
        if let Some(window) = self.window.take() {
            cx.defer(move |cx| _ = window.update(cx, |_, window, _| window.remove_window()));
        }
    }

    fn select(&mut self, index: usize, cx: &mut Context<Self>) {
        self.selected = index;
        self.scroll.scroll_to_item(index, ScrollStrategy::Center);
        cx.notify();
    }

    fn select_next(&mut self, _: &SelectNext, _: &mut Window, cx: &mut Context<Self>) {
        if self.selected + 1 < self.rows.len() {
            self.select(self.selected + 1, cx);
        }
    }

    fn select_previous(&mut self, _: &SelectPrevious, _: &mut Window, cx: &mut Context<Self>) {
        self.select(self.selected.saturating_sub(1), cx);
    }

    fn activate(&mut self, _: &Activate, _: &mut Window, cx: &mut Context<Self>) {
        self.open_selected(cx);
    }

    fn on_hide(&mut self, _: &Hide, _: &mut Window, cx: &mut Context<Self>) {
        self.hide(cx);
    }

    fn open_selected(&mut self, cx: &mut Context<Self>) {
        let Some(row) = self.rows.get(self.selected) else { return };
        match &row.action {
            Action::Url(url) => cx.open_url(url),
            Action::Open(path) => self.engine.open(path.clone()),
            Action::Copy(text) => cx.write_to_clipboard(ClipboardItem::new_string(text.clone())),
        }
        self.hide(cx);
    }

    /// Test commands, read from stdin when NATIVECAST_CONTROL is set. They call the
    /// same code as the keys and menu, and `snapshot` prints the state as JSON.
    fn control(&mut self, command: &str, cx: &mut Context<Self>) {
        let (name, argument) = command.split_once(' ').unwrap_or((command, ""));
        match name {
            "type" => self.input.update(cx, |input, cx| input.set_text(argument, cx)),
            "compose" => self.input.update(cx, |input, cx| input.compose(argument, cx)),
            "commit" => self.input.update(cx, |input, cx| input.commit(cx)),
            "next" if self.selected + 1 < self.rows.len() => self.select(self.selected + 1, cx),
            "enter" => self.open_selected(cx),
            "toggle" => self.toggle(cx),
            "snapshot" => {
                let active = self
                    .window
                    .and_then(|window| cx.update_window(window.into(), |_, window, _| window.is_window_active()).ok());
                let input = self.input.read(cx);
                let rows: Vec<_> = self
                    .rows
                    .iter()
                    .map(
                        |row| {
                            let icon = self.icon(row).map(|_| match (&row.icon, &row.action) {
                                (Some(path), _) | (None, Action::Open(path)) => path.as_str(),
                                _ => "",
                            });
                            serde_json::json!({ "source": row.source, "title": row.title, "subtitle": row.subtitle, "icon": icon })
                        },
                    )
                    .collect();
                let snapshot = serde_json::json!({
                    "status": self.status,
                    "statusEvents": self.status_events,
                    "query": input.text(),
                    "composing": input.is_composing(),
                    "searching": self.searching,
                    "visible": self.window.is_some(),
                    "active": active,
                    "rows": rows,
                });
                println!("{snapshot}");
            }
            _ => {}
        }
    }
}

impl Render for Launcher {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = rgb(0x9ca3af);
        let results = uniform_list(
            "results",
            self.rows.len(),
            cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                range
                    .map(|index| {
                        let row = &this.rows[index];
                        let icon = this.icon(row);
                        div()
                            .id(index)
                            .w_full()
                            .h(px(44.))
                            .px_3()
                            .flex()
                            .items_center()
                            .gap_3()
                            .rounded_md()
                            .when(index == this.selected, |row| row.bg(rgb(0x2f3a4f)))
                            .on_click(cx.listener(move |this, _, _, cx| this.select(index, cx)))
                            .child(
                                div()
                                    .flex_none()
                                    .size(px(28.))
                                    .when_some(icon, |slot, icon| slot.child(img(icon).size_full())),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .flex_grow()
                                    .min_w_0()
                                    .child(div().text_sm().truncate().child(row.title.clone()))
                                    .child(div().text_xs().text_color(muted).truncate().child(row.subtitle.clone())),
                            )
                            .child(div().flex_none().text_xs().text_color(muted).child(row.source.clone()))
                    })
                    .collect()
            }),
        )
        .track_scroll(self.scroll.clone())
        .flex_grow()
        .px_2();
        div()
            .key_context("Launcher")
            .on_action(cx.listener(Self::select_next))
            .on_action(cx.listener(Self::select_previous))
            .on_action(cx.listener(Self::activate))
            .on_action(cx.listener(Self::on_hide))
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(0x1c1c1f))
            .text_color(rgb(0xf3f4f6))
            .rounded(px(12.))
            .border_1()
            .border_color(rgb(0x3f3f46))
            .overflow_hidden()
            .child(
                div()
                    .px_4()
                    .py_3()
                    .text_size(px(20.))
                    .line_height(px(28.))
                    .border_b_1()
                    .border_color(rgb(0x2a2a2e))
                    .child(self.input.clone()),
            )
            .child(div().flex().flex_col().flex_grow().min_h_0().py_2().child(results))
            .child(
                div()
                    .px_4()
                    .py_1p5()
                    .border_t_1()
                    .border_color(rgb(0x2a2a2e))
                    .text_xs()
                    .text_color(muted)
                    .truncate()
                    .child(self.status.clone()),
            )
    }
}

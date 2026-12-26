//! Jetboost's browser: web pages next to a panel of notes and highlights, which can be sent to
//! an agent. It is its own small program, started by Jetboost when the browser is opened, so the
//! web engine costs nothing while it's closed and Jetboost itself doesn't depend on one.
//!
//! The window holds two web views: the panel (ours) and the page (untrusted). Jetboost talks to
//! this program over stdin/stdout, one JSON message per line; when Jetboost quits, so does this.
#![cfg_attr(all(not(debug_assertions), windows), windows_subsystem = "windows")]

mod store;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::hash::{BuildHasher, Hasher};
use std::io::{BufRead, Write};
use std::path::PathBuf;
use store::{Item, Page, Store};
use tao::dpi::LogicalSize;
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy};
use tao::window::{Window, WindowBuilder};
use wry::{NewWindowResponse, PageLoadEvent, PermissionKind, PermissionResponse, WebContext, WebView, WebViewBuilder};

const PANEL_WIDTH: u32 = 320;
/// Longest passage (and address) accepted from a page.
const MAX_TEXT: usize = 100_000;

const START: &str = "<!doctype html><meta name=color-scheme content=dark><title>New page</title><style>body{background:#0a0a0a;color:#a3a3a3;font:15px system-ui,sans-serif;height:95vh;display:grid;place-items:center}</style><p>Enter an address on the left to start.";

enum Msg {
    Panel(String),
    Page(String),
    Load(PageLoadEvent, String),
    Title(String),
    Open(String),
    Download,
    App(String),
    AppGone,
}

/// What Jetboost sends.
#[derive(Deserialize)]
#[serde(tag = "t", rename_all = "kebab-case")]
enum FromApp {
    Open { url: String },
    Agents { agents: Vec<Agent> },
    Sent { ok: bool, text: String },
}

#[derive(Clone, Serialize, Deserialize)]
struct Agent {
    id: u64,
    name: String,
}

/// What the panel sends.
#[derive(Deserialize)]
#[serde(tag = "t", rename_all = "kebab-case")]
enum FromPanel {
    Ready,
    Go { input: String },
    Back,
    Forward,
    Reload,
    External,
    Highlight,
    Show { id: u64 },
    PageNote { url: String, text: String },
    ItemNote { url: String, id: u64, text: String },
    Delete { url: String, id: u64 },
    Send { agent: u64, message: String, urls: Vec<String> },
}

/// What our script in the page sends. Pages can't be trusted, so `key` has to match.
#[derive(Deserialize)]
struct FromPage {
    key: String,
    #[serde(flatten)]
    what: PageMsg,
}

#[derive(Deserialize)]
#[serde(tag = "t", rename_all = "kebab-case")]
enum PageMsg {
    Highlight { item: Quote, note: bool, at: String },
    Nothing,
    Address,
    Moved,
}

#[derive(Deserialize)]
struct Quote {
    quote: String,
    exact: String,
    prefix: String,
    suffix: String,
}

struct Browser {
    window: Window,
    panel: WebView,
    view: WebView,
    store: Store,
    key: String,
    /// the web page being shown, if any
    page: Option<Page>,
    /// its full address
    url: String,
    agents: Vec<Agent>,
    /// pages in the notes being sent, until Jetboost answers
    sending: Vec<Page>,
    /// page to open once the panel is up
    first: Option<String>,
}

fn main() {
    let mut args = std::env::args().skip(1);
    let (mut data, mut first) = (None, None);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--version" => {
                println!("jetboost-browser {}", env!("CARGO_PKG_VERSION"));
                return;
            }
            "--data" => data = args.next().map(PathBuf::from),
            _ => first = Some(a),
        }
    }
    let Some(data) = data else {
        eprintln!("jetboost-browser is started by Jetboost: use its Browser button, or `jetboost ctl browse <address>`");
        std::process::exit(2);
    };
    if let Err(e) = run(data, first) {
        eprintln!("jetboost-browser: {e}");
        std::process::exit(1);
    }
}

fn run(data: PathBuf, first: Option<String>) -> Result<(), Box<dyn std::error::Error>> {
    let event_loop = EventLoopBuilder::<Msg>::with_user_event().build();
    #[cfg(target_os = "macos")]
    let _menu = edit_menu()?;
    let window = WindowBuilder::new()
        .with_title("Jetboost Browser")
        .with_inner_size(LogicalSize::new(1240.0, 820.0))
        .with_min_inner_size(LogicalSize::new(640.0, 400.0))
        .build(&event_loop)?;

    let proxy = event_loop.create_proxy();
    listen(proxy.clone());

    let key = random_key();
    let places = Places::new(&window)?;
    let mut context = WebContext::new(Some(data.join("web")));
    let send = |p: &EventLoopProxy<Msg>| p.clone();

    let p = send(&proxy);
    // both views share one context, so there is one network process
    let panel = WebViewBuilder::new_with_web_context(&mut context)
        .with_html(include_str!("panel.html"))
        .with_background_color((10, 10, 10, 255))
        // text dropped on the panel must not turn it into a web page
        .with_navigation_handler(|url| !url.starts_with("http") && !url.starts_with("file"))
        .with_new_window_req_handler(|_, _| NewWindowResponse::Deny)
        .with_ipc_handler(move |r| {
            let _ = p.send_event(Msg::Panel(r.into_body()));
        });
    let panel = places.build(&window, Side::Panel, panel)?;

    let (p1, p2, p3, p4, p5) = (send(&proxy), send(&proxy), send(&proxy), send(&proxy), send(&proxy));
    let view = WebViewBuilder::new_with_web_context(&mut context)
        .with_html(START)
        .with_initialization_script_for_main_only(include_str!("page.js").replace("__KEY__", &key), true)
        .with_hotkeys_zoom(true)
        .with_clipboard(true)
        .with_back_forward_navigation_gestures(true)
        // web pages don't get to open local files or other apps
        .with_navigation_handler(|url| ["http:", "https:", "about:", "data:", "blob:"].iter().any(|s| url.starts_with(s)))
        .with_permission_handler(|kind| match kind {
            PermissionKind::Microphone
            | PermissionKind::Camera
            | PermissionKind::Geolocation
            | PermissionKind::Notifications
            | PermissionKind::ClipboardRead
            | PermissionKind::DisplayCapture => PermissionResponse::Deny,
            _ => PermissionResponse::Default,
        })
        // one page at a time: links that ask for a new window open here
        .with_new_window_req_handler(move |url, _| {
            let _ = p1.send_event(Msg::Open(url));
            NewWindowResponse::Deny
        })
        .with_download_started_handler(move |_, _| {
            let _ = p2.send_event(Msg::Download);
            false
        })
        .with_document_title_changed_handler(move |t| {
            let _ = p3.send_event(Msg::Title(t));
        })
        .with_on_page_load_handler(move |e, url| {
            let _ = p4.send_event(Msg::Load(e, url));
        })
        .with_ipc_handler(move |r| {
            let _ = p5.send_event(Msg::Page(r.into_body()));
        });

    let view = places.build(&window, Side::Page, view)?;
    let mut b = Browser {
        window,
        panel,
        view,
        store: Store::new(data.join("notes")),
        key,
        page: None,
        url: String::new(),
        agents: vec![],
        sending: vec![],
        first,
    };

    event_loop.run(move |event, _, flow| {
        let _ = &context; // lives as long as the web views
        *flow = ControlFlow::Wait;
        match event {
            Event::UserEvent(Msg::AppGone) | Event::WindowEvent { event: WindowEvent::CloseRequested, .. } => *flow = ControlFlow::Exit,
            Event::WindowEvent { event: WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. }, .. } => b.layout(),
            Event::UserEvent(m) => b.handle(m),
            _ => {}
        }
    })
}

#[derive(Clone, Copy)]
enum Side {
    Panel,
    Page,
}

/// Where the web views go: the panel on the left, the page filling the rest.
#[cfg(target_os = "linux")]
struct Places {
    panel: gtk::Box,
    page: gtk::Box,
}

#[cfg(target_os = "linux")]
impl Places {
    fn new(window: &Window) -> Result<Self, Box<dyn std::error::Error>> {
        use gtk::prelude::*;
        use tao::platform::unix::WindowExtUnix;
        window.gtk_window().set_icon_name(Some("jetboost"));
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        let panel = gtk::Box::new(gtk::Orientation::Vertical, 0);
        panel.set_size_request(PANEL_WIDTH as i32, -1);
        let page = gtk::Box::new(gtk::Orientation::Vertical, 0);
        row.pack_start(&panel, false, false, 0);
        row.pack_start(&page, true, true, 0);
        window.default_vbox().ok_or("the window has no content area")?.pack_start(&row, true, true, 0);
        row.show_all();
        Ok(Self { panel, page })
    }

    fn build(&self, _: &Window, side: Side, view: WebViewBuilder) -> wry::Result<WebView> {
        use wry::WebViewBuilderExtUnix;
        view.build_gtk(match side {
            Side::Panel => &self.panel,
            Side::Page => &self.page,
        })
    }
}

#[cfg(not(target_os = "linux"))]
struct Places;

#[cfg(not(target_os = "linux"))]
impl Places {
    fn new(_: &Window) -> Result<Self, Box<dyn std::error::Error>> {
        Ok(Self)
    }

    fn build(&self, window: &Window, side: Side, view: WebViewBuilder) -> wry::Result<WebView> {
        let (panel, page) = bounds(window);
        let at = match side {
            Side::Panel => panel,
            Side::Page => page,
        };
        view.with_bounds(at).build_as_child(window)
    }
}

#[cfg(not(target_os = "linux"))]
fn bounds(window: &Window) -> (wry::Rect, wry::Rect) {
    use wry::dpi::{LogicalPosition, LogicalSize};
    let size = window.inner_size().to_logical::<u32>(window.scale_factor());
    let rect = |x: u32, w: u32| wry::Rect { position: LogicalPosition::new(x, 0).into(), size: LogicalSize::new(w, size.height).into() };
    (rect(0, PANEL_WIDTH), rect(PANEL_WIDTH, size.width.saturating_sub(PANEL_WIDTH)))
}

#[cfg(target_os = "macos")]
fn edit_menu() -> Result<muda::Menu, muda::Error> {
    use muda::{Menu, PredefinedMenuItem as P, Submenu};
    let app = Submenu::with_items("Jetboost Browser", true, &[&P::quit(None)])?;
    let edit = Submenu::with_items(
        "Edit",
        true,
        &[&P::undo(None), &P::redo(None), &P::separator(), &P::cut(None), &P::copy(None), &P::paste(None), &P::select_all(None)],
    )?;
    let window = Submenu::with_items("Window", true, &[&P::minimize(None), &P::close_window(None)])?;
    let menu = Menu::with_items(&[&app, &edit, &window])?;
    menu.init_for_nsapp();
    Ok(menu)
}

/// Read Jetboost's messages; end of input means it quit.
fn listen(proxy: EventLoopProxy<Msg>) {
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines() {
            let Ok(line) = line else { break };
            if proxy.send_event(Msg::App(line)).is_err() {
                return;
            }
        }
        let _ = proxy.send_event(Msg::AppGone);
    });
}

fn random_key() -> String {
    // RandomState is seeded from the OS's randomness
    let r = || std::collections::hash_map::RandomState::new().build_hasher().finish();
    format!("{:016x}{:016x}", r(), r())
}

fn is_web(url: &str) -> bool {
    url.starts_with("https://") || url.starts_with("http://")
}

/// What was typed in the address box, as an address: a site, a local server, or a web search.
fn address(input: &str) -> String {
    let s = input.trim();
    if is_web(s) {
        return s.to_string();
    }
    let host = s.split(['/', '?', '#']).next().unwrap_or("");
    let (name, port) = host.rsplit_once(':').map_or((host, None), |(n, p)| (n, Some(p)));
    let port_ok = port.is_none_or(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()));
    let local = name == "localhost" || name.ends_with(".localhost") || name == "[::1]" || name.parse::<std::net::Ipv4Addr>().is_ok();
    let site = name.contains('.') && !name.starts_with('.') && !name.ends_with('.') && name.chars().all(|c| c.is_alphanumeric() || c == '.' || c == '-');
    if port_ok && !s.contains(char::is_whitespace) && (local || site || (port.is_some() && !name.is_empty())) {
        return format!("{}://{s}", if local || !site { "http" } else { "https" });
    }
    let q: String = s
        .bytes()
        .map(|b| if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") })
        .collect();
    format!("https://duckduckgo.com/?q={q}")
}

fn open_outside(url: &str) {
    use std::process::Command;
    if !is_web(url) {
        return;
    }
    let mut c = if cfg!(windows) {
        let mut c = Command::new("rundll32");
        c.arg("url.dll,FileProtocolHandler");
        c
    } else if cfg!(target_os = "macos") {
        Command::new("open")
    } else {
        Command::new("xdg-open")
    };
    let _ = c.arg(url).stdout(std::process::Stdio::null()).spawn();
}

impl Browser {
    fn layout(&self) {
        // GTK lays the views out itself
        #[cfg(not(target_os = "linux"))]
        {
            let (l, r) = bounds(&self.window);
            let _ = self.panel.set_bounds(l);
            let _ = self.view.set_bounds(r);
        }
    }

    fn ui(&self, call: &str, args: &[Value]) {
        let args: Vec<String> = args.iter().map(Value::to_string).collect();
        let _ = self.panel.evaluate_script(&format!("ui.{call}({})", args.join(",")));
    }

    fn status(&self, text: &str) {
        self.ui("status", &[json!(text)]);
    }

    /// Show the current state in the panel.
    fn refresh(&self) {
        let pages: Vec<Value> = self
            .store
            .all()
            .iter()
            .map(|p| json!({ "url": p.url, "title": p.title, "unsent": p.unsent(), "count": p.items.len() + usize::from(!p.note.trim().is_empty()) }))
            .collect();
        let state = json!({
            "url": self.url,
            "page": self.page,
            "pages": pages,
            "agents": self.agents,
            "back": self.view.can_go_back().unwrap_or(false),
            "forward": self.view.can_go_forward().unwrap_or(false),
        });
        self.ui("state", &[state]);
    }

    /// Paint the page's highlights.
    fn paint(&self) {
        let items = self.page.as_ref().map(|p| &p.items);
        let _ = self.view.evaluate_script(&format!("window.__jetboost && __jetboost.paint({})", json!(items.unwrap_or(&vec![]))));
    }

    fn go(&self, input: &str) {
        self.status("");
        let _ = self.view.load_url(&address(input));
        let _ = self.view.focus();
    }

    /// The view is now at `url`: bring up its notes.
    fn at(&mut self, url: &str) {
        self.url = if is_web(url) { url.to_string() } else { String::new() };
        if !is_web(url) {
            self.page = None;
        } else if self.page.as_ref().is_none_or(|p| p.url != store::key(url)) {
            self.page = Some(self.store.load(url));
        }
        self.refresh();
    }

    fn save(&self, page: &mut Page) {
        if let Err(e) = self.store.save(page) {
            self.status(&format!("Couldn't save your notes: {e}"));
        }
    }

    /// Change the notes of a page, which may no longer be the one on screen, and save them.
    fn edit(&mut self, url: &str, change: impl FnOnce(&mut Page)) {
        match self.page.take() {
            Some(mut p) if p.url == url => {
                change(&mut p);
                self.save(&mut p);
                self.page = Some(p);
            }
            other => {
                self.page = other;
                let mut p = self.store.load(url);
                change(&mut p);
                self.save(&mut p);
            }
        }
    }

    fn handle(&mut self, m: Msg) {
        match m {
            Msg::Panel(s) => match serde_json::from_str(&s) {
                Ok(m) => self.from_panel(m),
                Err(e) => eprintln!("jetboost-browser: panel: {e}"),
            },
            Msg::Page(s) => {
                if s.len() <= MAX_TEXT * 3 {
                    if let Some(m) = serde_json::from_str::<FromPage>(&s).ok().filter(|m| m.key == self.key) {
                        self.from_page(m.what);
                    }
                }
            }
            Msg::Load(PageLoadEvent::Started, url) => self.at(&url),
            Msg::Load(PageLoadEvent::Finished, url) => {
                self.at(&url);
                self.paint();
            }
            Msg::Title(t) => {
                self.window.set_title(&if t.is_empty() { "Jetboost Browser".into() } else { format!("{t} · Jetboost Browser") });
                if let Some(p) = &mut self.page {
                    p.title = t;
                    self.refresh();
                }
            }
            Msg::Open(url) => {
                if is_web(&url) {
                    let _ = self.view.load_url(&url);
                }
            }
            Msg::Download => self.status("Downloads aren't supported here. Use \"Open outside\" to get the file in your normal browser."),
            Msg::App(line) => match serde_json::from_str(&line) {
                Ok(FromApp::Open { url }) => {
                    self.window.set_minimized(false);
                    self.window.set_focus();
                    if !url.is_empty() {
                        self.go(&url);
                    }
                }
                Ok(FromApp::Agents { agents }) => {
                    self.agents = agents;
                    self.refresh();
                }
                Ok(FromApp::Sent { ok, text }) => {
                    let sent = std::mem::take(&mut self.sending);
                    if ok {
                        for s in sent {
                            self.edit(&s.url, |p| mark_sent(p, &s));
                        }
                        self.refresh();
                    }
                    self.ui("sent", &[json!(ok), json!(text)]);
                }
                Err(e) => eprintln!("jetboost-browser: {e}"),
            },
            Msg::AppGone => {}
        }
    }

    fn from_panel(&mut self, m: FromPanel) {
        match m {
            FromPanel::Ready => {
                self.refresh();
                match self.first.take() {
                    Some(url) => self.go(&url),
                    None => {
                        let _ = self.panel.focus();
                        self.ui("address", &[]);
                    }
                }
            }
            FromPanel::Go { input } => self.go(&input),
            FromPanel::Back => drop(self.view.go_back()),
            FromPanel::Forward => drop(self.view.go_forward()),
            FromPanel::Reload => drop(self.view.reload()),
            FromPanel::External => open_outside(&self.url),
            FromPanel::Highlight => drop(self.view.evaluate_script("window.__jetboost && __jetboost.highlight(false)")),
            FromPanel::Show { id } => drop(self.view.evaluate_script(&format!("window.__jetboost && __jetboost.scrollTo({id})"))),
            FromPanel::PageNote { url, text } => {
                self.edit(&url, |p| {
                    p.note = text;
                    p.note_sent = false;
                });
                self.refresh();
            }
            FromPanel::ItemNote { url, id, text } => {
                self.edit(&url, |p| {
                    if let Some(i) = p.items.iter_mut().find(|i| i.id == id) {
                        i.note = text;
                        i.sent = false;
                    }
                });
                self.refresh();
            }
            FromPanel::Delete { url, id } => {
                self.edit(&url, |p| p.items.retain(|i| i.id != id));
                self.refresh();
                self.paint();
            }
            FromPanel::Send { agent, message, urls } => {
                self.sending = urls.iter().map(|u| self.store.load(u)).filter(|p| !p.is_empty()).collect();
                let line = json!({ "t": "send", "agent": agent, "text": store::markdown(&message, &self.sending) });
                let mut out = std::io::stdout().lock();
                if writeln!(out, "{line}").and_then(|_| out.flush()).is_err() {
                    self.ui("sent", &[json!(false), json!("Couldn't reach Jetboost")]);
                }
            }
        }
    }

    fn from_page(&mut self, m: PageMsg) {
        match m {
            PageMsg::Highlight { item, note, at } => {
                let Some(p) = &self.page else { return };
                // the old page is still on screen while the next one loads
                if store::key(&at) != p.url {
                    return self.status("Another page is loading. Try again in a moment.");
                }
                if item.exact.len() > MAX_TEXT || item.quote.len() > MAX_TEXT || item.prefix.len() > 400 || item.suffix.len() > 400 {
                    return;
                }
                let url = p.url.clone();
                let mut id = 0;
                self.edit(&url, |p| {
                    id = p.items.iter().map(|i| i.id).max().unwrap_or(0) + 1;
                    p.items.push(Item { id, quote: item.quote, exact: item.exact, prefix: item.prefix, suffix: item.suffix, ..Default::default() });
                });
                self.refresh();
                self.paint();
                if note {
                    let _ = self.panel.focus();
                }
                self.ui(if note { "note" } else { "added" }, &[json!(id)]);
            }
            PageMsg::Nothing => self.status("Select some text on the page first (up to about 20,000 characters)."),
            PageMsg::Address => {
                let _ = self.panel.focus();
                self.ui("address", &[]);
            }
            PageMsg::Moved => {
                let before = self.page.as_ref().map(|p| p.url.clone());
                self.at(&self.view.url().unwrap_or_default());
                if self.page.as_ref().map(|p| &p.url) != before.as_ref() {
                    self.paint();
                }
            }
        }
    }
}

/// Mark what was in `sent` as sent, unless it was edited in the meantime.
fn mark_sent(p: &mut Page, sent: &Page) {
    if p.note == sent.note {
        p.note_sent = true;
    }
    for i in &mut p.items {
        if sent.items.iter().any(|s| s.id == i.id && s.note == i.note) {
            i.sent = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses() {
        assert_eq!(address(" https://a.b/c "), "https://a.b/c");
        assert_eq!(address("example.com/x?y=1"), "https://example.com/x?y=1");
        assert_eq!(address("localhost:3000/a"), "http://localhost:3000/a");
        assert_eq!(address("127.0.0.1:8080"), "http://127.0.0.1:8080");
        assert_eq!(address("devbox:5173"), "http://devbox:5173");
        assert_eq!(address("rust vec"), "https://duckduckgo.com/?q=rust%20vec");
        assert_eq!(address("rust"), "https://duckduckgo.com/?q=rust");
        // never a way to run a script or read a file
        assert!(address("javascript:alert(1)").starts_with("https://duckduckgo.com/"));
        assert!(address("file:///etc/passwd").starts_with("https://duckduckgo.com/"));
    }

    #[test]
    fn page_messages() {
        let m = r#"{"t":"highlight","item":{"quote":"q","exact":"q","prefix":"","suffix":""},"note":true,"at":"https://a.b/","key":"k"}"#;
        assert!(matches!(serde_json::from_str::<FromPage>(m), Ok(FromPage { what: PageMsg::Highlight { note: true, .. }, .. })));
        assert!(serde_json::from_str::<FromPage>(r#"{"t":"moved"}"#).is_err());
    }

    #[test]
    fn edits_after_sending_stay_unsent() {
        let item = |id, note: &str| Item { id, note: note.into(), ..Default::default() };
        let sent = Page { note: "n".into(), items: vec![item(1, "a"), item(2, "b")], ..Default::default() };
        let mut now = Page { note: "n".into(), items: vec![item(1, "a"), item(2, "changed"), item(3, "")], ..Default::default() };
        mark_sent(&mut now, &sent);
        assert!(now.note_sent);
        assert_eq!(now.items.iter().map(|i| i.sent).collect::<Vec<_>>(), [true, false, false]);
    }
}

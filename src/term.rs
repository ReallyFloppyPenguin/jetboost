//! A small, fast terminal widget: portable-pty for the process, vt100 for screen state,
//! egui painter for rendering. One reader thread per terminal; the UI thread only paints.

use crate::chat::ChatName;
use eframe::egui::{self, Color32, FontId, Pos2, Rect, Sense, Vec2};
use portable_pty::{native_pty_system, Child, CommandBuilder, MasterPty, PtySize};
use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;

pub fn now_ms() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis() as u64
}

/// An agent counts as "working" while it produced output within this window.
const WORKING_WINDOW_MS: u64 = 1500;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Status {
    Working,
    Idle,
    Exited,
}

type Parser = vt100::Parser<ChatName>;
#[cfg(unix)]
type Reader = std::fs::File;
#[cfg(not(unix))]
type Reader = Box<dyn Read + Send>;
type Writer = Arc<Mutex<Box<dyn Write + Send>>>;

pub struct Terminal {
    pub id: u64,
    pub wt: PathBuf,
    pub title: String,
    pub preset: Option<String>,
    pub kind: Kind,
    /// the command line the agent was started with (used to tell its own helpers from jobs)
    pub command: Option<String>,
    /// the chat the agent is in, if known (see `resume`)
    pub chat: Option<String>,
    notice: Arc<Mutex<Option<String>>>,
    run_start: u64,
    parser: Arc<Mutex<Parser>>,
    writer: Writer,
    pty: Pty,
    /// held by the reader thread while it handles output, so a restart can't lose any
    #[cfg(unix)]
    gate: Arc<Mutex<()>>,
    last_output: Arc<AtomicU64>,
    last_input: u64,
    eof: Arc<AtomicBool>,
    exited: bool,
    /// set when the agent goes quiet (or asks for input) while not being looked at
    pub attention: Option<Attention>,
    /// the agent asked a question and nobody has typed anything since
    pub asking: bool,
    /// prompt lines that were on screen when input was last sent (already answered)
    answered: Vec<String>,
    was_working: bool,
    size: (u16, u16),
    sel: Option<((u16, u16), (u16, u16))>,
}

/// The terminal device and the program in it: started by us, or by the Jetboost we replaced.
enum Pty {
    Own { master: Box<dyn MasterPty + Send>, child: Box<dyn Child + Send + Sync> },
    #[cfg(unix)]
    Adopted { master: std::fs::File, pid: u32 },
}

impl Pty {
    fn resize(&self, rows: u16, cols: u16) {
        match self {
            Pty::Own { master, .. } => {
                let _ = master.resize(PtySize { rows, cols, pixel_width: 0, pixel_height: 0 });
            }
            #[cfg(unix)]
            Pty::Adopted { master, .. } => {
                use std::os::fd::AsRawFd;
                let size = libc::winsize { ws_row: rows, ws_col: cols, ws_xpixel: 0, ws_ypixel: 0 };
                unsafe { libc::ioctl(master.as_raw_fd(), libc::TIOCSWINSZ as _, &size as *const _) };
            }
        }
    }

    fn ended(&mut self) -> bool {
        match self {
            Pty::Own { child, .. } => matches!(child.try_wait(), Ok(Some(_))),
            #[cfg(unix)]
            Pty::Adopted { pid, .. } => crate::handover::exit_code(*pid).is_some(),
        }
    }

    fn pid(&self) -> Option<u32> {
        match self {
            Pty::Own { child, .. } => child.process_id(),
            #[cfg(unix)]
            Pty::Adopted { pid, .. } => Some(*pid),
        }
    }

    fn kill(&mut self) {
        match self {
            Pty::Own { child, .. } => {
                let _ = child.kill();
            }
            #[cfg(unix)]
            Pty::Adopted { pid, .. } => {
                // like closing a terminal window; insist if that's ignored
                let pid = *pid;
                unsafe { libc::kill(pid as i32, libc::SIGHUP) };
                std::thread::spawn(move || {
                    for _ in 0..5 {
                        if crate::handover::exit_code(pid).is_some() {
                            return;
                        }
                        std::thread::sleep(std::time::Duration::from_millis(50));
                    }
                    unsafe { libc::kill(pid as i32, libc::SIGKILL) };
                    std::thread::sleep(std::time::Duration::from_millis(50));
                    let _ = crate::handover::exit_code(pid);
                });
            }
        }
    }

    #[cfg(unix)]
    fn fd(&self) -> Option<i32> {
        use std::os::fd::AsRawFd;
        match self {
            Pty::Own { master, .. } => master.as_raw_fd(),
            Pty::Adopted { master, .. } => Some(master.as_raw_fd()),
        }
    }
}

/// Lines typed by `send_line` whose Enter is still to come.
static PENDING_ENTERS: AtomicUsize = AtomicUsize::new(0);

#[cfg(unix)]
pub fn typing() -> bool {
    PENDING_ENTERS.load(Ordering::Relaxed) > 0
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Agent,
    Shell,
    Head,
}

/// What the agent did when it went quiet.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Attention {
    Done,
    NeedsInput,
}

pub struct SpawnSpec {
    pub id: u64,
    pub wt: PathBuf,
    pub title: String,
    pub preset: Option<String>,
    pub kind: Kind,
    pub env: Vec<(String, String)>,
    pub shell: String,
    /// None = interactive shell; Some(cmd) = run cmd, then drop into a shell
    pub command: Option<String>,
    pub rows: u16,
    pub cols: u16,
    pub scrollback: usize,
}

impl Terminal {
    pub fn spawn(spec: SpawnSpec, ctx: egui::Context) -> Result<Self, String> {
        let size = PtySize { rows: spec.rows.max(2), cols: spec.cols.max(10), pixel_width: 0, pixel_height: 0 };
        let pair = native_pty_system().openpty(size).map_err(|e| e.to_string())?;

        let mut cmd = CommandBuilder::new(&spec.shell);
        if let Some(c) = spec.command.as_deref().filter(|c| !c.trim().is_empty()) {
            if cfg!(windows) {
                cmd.args(["-NoLogo", "-NoExit", "-Command", c]);
            } else {
                // -i loads the user's rc file (nvm, PATH tweaks...) so agents installed there resolve.
                let script = format!("{c}; exec {}{}", spec.shell, if cfg!(target_os = "macos") { " -l" } else { "" });
                if cfg!(target_os = "macos") {
                    // like Terminal.app: a login shell, so ~/.zprofile (Homebrew's PATH) is read too
                    cmd.arg("-l");
                }
                cmd.args(["-i", "-c", script.as_str()]);
            }
        } else if cfg!(windows) {
            cmd.arg("-NoLogo");
        } else if cfg!(target_os = "macos") {
            cmd.arg("-l");
        }
        cmd.cwd(&spec.wt);
        cmd.env("TERM", "xterm-256color");
        cmd.env("COLORTERM", "truecolor");
        cmd.env("JETBOOST_WORKTREE", &spec.wt);
        cmd.env("TERM_PROGRAM", "Jetboost");
        for (k, v) in &spec.env {
            cmd.env(k, v);
        }

        let child = pair.slave.spawn_command(cmd).map_err(|e| e.to_string())?;
        drop(pair.slave);
        let writer = pair.master.take_writer().map_err(|e| e.to_string())?;
        #[cfg(unix)]
        let reader = {
            use std::os::fd::BorrowedFd;
            let fd = pair.master.as_raw_fd().ok_or("the terminal has no file descriptor")?;
            let fd = unsafe { BorrowedFd::borrow_raw(fd) }.try_clone_to_owned().map_err(|e| e.to_string())?;
            std::fs::File::from(fd)
        };
        #[cfg(not(unix))]
        let reader = pair.master.try_clone_reader().map_err(|e| e.to_string())?;
        Self::start(spec, Pty::Own { master: pair.master, child }, reader, writer, "", ctx)
    }

    /// Carry on with a terminal from the Jetboost we replaced.
    #[cfg(unix)]
    pub fn adopt(t: crate::handover::TermState, scrollback: usize, ctx: egui::Context) -> Result<Self, String> {
        let master = std::fs::File::from(crate::handover::adopt_fd(t.fd).ok_or("the terminal was closed")?);
        let reader = master.try_clone().map_err(|e| e.to_string())?;
        let writer = master.try_clone().map_err(|e| e.to_string())?;
        let spec = SpawnSpec {
            id: t.id,
            wt: t.wt,
            title: t.title,
            preset: t.preset,
            kind: match t.kind.as_str() {
                "head" => Kind::Head,
                "shell" => Kind::Shell,
                _ => Kind::Agent,
            },
            env: vec![],
            shell: String::new(),
            command: t.command,
            rows: t.rows.max(2),
            cols: t.cols.max(10),
            scrollback,
        };
        let pty = Pty::Adopted { master, pid: t.pid };
        let mut term = Self::start(spec, pty, reader, Box::new(writer), &t.screen, ctx)?;
        term.chat = t.chat;
        term.asking = t.asking;
        term.attention = t.attention.map(|input| if input { Attention::NeedsInput } else { Attention::Done });
        Ok(term)
    }

    /// Stop reading output, for handing this terminal over. None if it's too busy right now.
    #[cfg(unix)]
    pub fn hold(&self) -> Option<std::sync::MutexGuard<'_, ()>> {
        let start = Instant::now();
        while start.elapsed().as_millis() < 1500 {
            if let Ok(g) = self.gate.try_lock() {
                return Some(g);
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        None
    }

    /// Everything the next Jetboost needs to carry on with this terminal. Call while it's held.
    #[cfg(unix)]
    pub fn state(&self) -> Option<crate::handover::TermState> {
        Some(crate::handover::TermState {
            id: self.id,
            wt: self.wt.clone(),
            title: self.title.clone(),
            chat: self.chat.clone(),
            preset: self.preset.clone(),
            kind: match self.kind {
                Kind::Agent => "agent",
                Kind::Shell => "shell",
                Kind::Head => "head",
            }
            .into(),
            command: self.command.clone(),
            fd: self.pty.fd()?,
            pid: self.pid()?,
            rows: self.size.0,
            cols: self.size.1,
            screen: redraw(self.parser.lock().unwrap().screen_mut()),
            asking: self.asking,
            attention: self.attention.map(|a| a == Attention::NeedsInput),
        })
    }

    /// `drawn`: escape codes for what is already on screen.
    fn start(spec: SpawnSpec, pty: Pty, mut reader: Reader, writer: Box<dyn Write + Send>, drawn: &str, ctx: egui::Context) -> Result<Self, String> {
        let size = (spec.rows.max(2), spec.cols.max(10));
        let writer: Writer = Arc::new(Mutex::new(writer));
        let chat = ChatName::new(spec.command.as_deref().filter(|_| spec.kind == Kind::Agent), &spec.wt);
        let mut parser = Parser::new_with_callbacks(nz(size.0), nz(size.1), spec.scrollback, chat);
        parser.process(drawn.as_bytes());
        let parser = Arc::new(Mutex::new(parser));
        let last_output = Arc::new(AtomicU64::new(now_ms()));
        let eof = Arc::new(AtomicBool::new(false));
        let notice: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        #[cfg(unix)]
        let gate = Arc::new(Mutex::new(()));

        {
            let (parser, writer, last_output, eof, notice) =
                (parser.clone(), writer.clone(), last_output.clone(), eof.clone(), notice.clone());
            #[cfg(unix)]
            let gate = gate.clone();
            std::thread::Builder::new()
                .name(format!("pty-{}", spec.id))
                .spawn(move || {
                    let mut buf = vec![0u8; 64 * 1024];
                    loop {
                        #[cfg(unix)]
                        wait_readable(&reader);
                        #[cfg(unix)]
                        let _busy = gate.lock().unwrap();
                        match reader.read(&mut buf) {
                            Ok(0) | Err(_) => break,
                            Ok(n) => {
                                let (replies, note) = {
                                    let mut p = parser.lock().unwrap();
                                    feed(&mut p, &buf[..n])
                                };
                                if let Some(note) = note {
                                    *notice.lock().unwrap() = Some(note);
                                }
                                if !replies.is_empty() {
                                    let mut w = writer.lock().unwrap();
                                    let _ = w.write_all(&replies);
                                    let _ = w.flush();
                                }
                                last_output.store(now_ms(), Ordering::Relaxed);
                                ctx.request_repaint();
                            }
                        }
                    }
                    eof.store(true, Ordering::Relaxed);
                    ctx.request_repaint();
                })
                .map_err(|e| e.to_string())?;
        }

        Ok(Self {
            id: spec.id,
            wt: spec.wt,
            title: spec.title,
            preset: spec.preset,
            kind: spec.kind,
            command: spec.command,
            chat: None,
            notice,
            run_start: 0,
            parser,
            writer,
            pty,
            #[cfg(unix)]
            gate,
            last_output,
            last_input: 0,
            eof,
            exited: false,
            attention: None,
            asking: false,
            answered: vec![],
            was_working: false,
            size,
            sel: None,
        })
    }

    pub fn write(&mut self, bytes: &[u8]) {
        self.last_input = now_ms();
        // someone answered whatever is on screen
        self.asking = false;
        self.attention = None;
        let lines = self.prompt_lines();
        if !lines.is_empty() {
            self.answered = lines;
        }
        let mut w = self.writer.lock().unwrap();
        let _ = w.write_all(bytes);
        let _ = w.flush();
    }

    /// Type a line of text and press Enter, the way a person would: pasted (bracketed, when the
    /// program asked for that) and then Enter a moment later, so TUIs don't treat it as one paste.
    pub fn send_line(&mut self, text: &str) {
        let bracketed = self.parser.lock().unwrap().screen().bracketed_paste();
        let mut bytes = Vec::new();
        if bracketed {
            bytes.extend_from_slice(b"\x1b[200~");
        }
        bytes.extend_from_slice(text.replace(['\r', '\n'], " ").as_bytes());
        if bracketed {
            bytes.extend_from_slice(b"\x1b[201~");
        }
        self.write(&bytes);
        let writer = self.writer.clone();
        PENDING_ENTERS.fetch_add(1, Ordering::Relaxed);
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(250));
            let mut w = writer.lock().unwrap();
            let _ = w.write_all(b"\r");
            let _ = w.flush();
            PENDING_ENTERS.fetch_sub(1, Ordering::Relaxed);
        });
    }

    /// Poll process state. Returns how long the agent had been working when it just went
    /// from Working to Idle, if it did.
    pub fn tick(&mut self) -> Option<u64> {
        if !self.exited && (self.eof.load(Ordering::Relaxed) || self.pty.ended()) {
            self.exited = true;
        }
        let working = self.status() == Status::Working;
        // forget answered prompts once they're gone from the screen, so the same question asked
        // again later still counts
        if working && !self.answered.is_empty() {
            let tail = self.screen_tail(7).to_lowercase();
            if !self.answered.iter().any(|l| tail.contains(l.as_str())) {
                self.answered.clear();
            }
        }
        if working && !self.was_working {
            self.run_start = now_ms();
        }
        let finished = (self.was_working && !working).then(|| self.idle_since().saturating_sub(self.run_start));
        self.was_working = working;
        finished
    }

    /// A bell or a notification escape sequence (OSC 9 / 777 / 99) the agent sent since last asked.
    pub fn take_notice(&self) -> Option<String> {
        self.notice.lock().unwrap().take()
    }

    /// Take the name of the chat the agent is in as its title. Returns whether that changed it.
    pub fn update_title(&mut self) -> bool {
        match self.parser.lock().unwrap().callbacks_mut().take() {
            Some(name) if name != self.title => {
                self.title = name;
                true
            }
            _ => false,
        }
    }

    fn idle_since(&self) -> u64 {
        self.last_output.load(Ordering::Relaxed)
    }

    pub fn idle_ms(&self) -> u64 {
        now_ms().saturating_sub(self.idle_since())
    }

    pub fn pid(&self) -> Option<u32> {
        self.pty.pid()
    }

    /// The last `n` non-empty lines on screen, as plain text.
    pub fn screen_tail(&self, n: usize) -> String {
        let text = self.parser.lock().unwrap().screen().contents();
        let lines: Vec<&str> = text.lines().map(str::trim_end).collect();
        let end = lines.iter().rposition(|l| !l.is_empty()).map(|i| i + 1).unwrap_or(0);
        lines[end.saturating_sub(n)..end].join("\n")
    }

    /// Guess whether a quiet agent is waiting on a question/permission rather than finished.
    pub fn looks_like_prompt(&self) -> bool {
        self.prompt_lines().iter().any(|l| !self.answered.contains(l))
    }

    /// Lines near the bottom of the screen that look like a question or permission request.
    fn prompt_lines(&self) -> Vec<String> {
        const PATTERNS: &[&str] = &[
            "do you want", "(y/n)", "[y/n]", "(yes/no)", "allow", "approve", "permission", "proceed?",
            "continue?", "press enter", "❯ 1.", "› 1.", "1. yes", "trust this",
        ];
        self.screen_tail(7)
            .to_lowercase()
            .lines()
            .map(str::trim)
            .filter(|l| PATTERNS.iter().any(|p| l.contains(p)))
            .map(String::from)
            .collect()
    }

    /// A menu or yes/no question is on screen, where typed text could pick an answer.
    pub fn at_menu(&self) -> bool {
        const MENUS: &[&str] = &[
            "❯ 1.", "❯ 2.", "❯ 3.", "› 1.", "› 2.", "› 3.", "1. yes", "(y/n)", "[y/n]", "(yes/no)", "press enter", "enter to confirm", "trust this",
        ];
        let tail = self.screen_tail(12).to_lowercase();
        MENUS.iter().any(|m| tail.contains(m))
    }

    /// The program is up and reading input: agents turn on bracketed paste when they are.
    pub fn accepts_input(&self) -> bool {
        self.parser.lock().unwrap().screen().bracketed_paste()
    }

    pub fn is_exited(&self) -> bool {
        self.exited
    }

    pub fn status(&self) -> Status {
        if self.exited {
            return Status::Exited;
        }
        let last = self.last_output.load(Ordering::Relaxed);
        let now = now_ms();
        // Output that is just the echo of our own typing doesn't count as the agent working.
        let echo = last.saturating_sub(self.last_input) < 300;
        if now.saturating_sub(last) < WORKING_WINDOW_MS && !echo {
            Status::Working
        } else {
            Status::Idle
        }
    }

    fn resize(&mut self, rows: u16, cols: u16) {
        if (rows, cols) == self.size || rows < 2 || cols < 10 {
            return;
        }
        self.size = (rows, cols);
        self.parser.lock().unwrap().set_size(nz(rows), nz(cols));
        self.pty.resize(rows, cols);
        self.sel = None;
    }

    pub fn grid(&self) -> (u16, u16) {
        self.size
    }

    pub fn kill(&mut self) {
        if !self.exited {
            self.pty.kill();
        }
    }

    /// Draw the terminal into the remaining space of `ui` and handle its input.
    pub fn ui(&mut self, ui: &mut egui::Ui, font_size: f32, focus_now: bool) -> egui::Response {
        let font = FontId::monospace(font_size);
        // measure the real advance over many glyphs: egui rounds per-glyph advances to pixels
        let (cw, ch) = ui.fonts(|f| {
            let w = f.layout_no_wrap("M".repeat(100), font.clone(), Color32::WHITE).size().x / 100.0;
            (w, f.row_height(&font))
        });
        // a stable id per terminal, so focus survives layout changes (tabs, board panes)
        let rect = ui.available_rect_before_wrap();
        ui.allocate_rect(rect, Sense::hover());
        let resp = ui.interact(rect, egui::Id::new(("jetboost-term", self.id)), Sense::click_and_drag());
        let pad = 6.0;
        let inner = rect.shrink(pad);
        let cols = ((inner.width() / cw).floor() as u16).max(10);
        let rows = ((inner.height() / ch).floor() as u16).max(2);
        self.resize(rows, cols);

        if focus_now || resp.clicked() || resp.drag_started() {
            resp.request_focus();
        }
        let focused = resp.has_focus();
        if focused {
            ui.memory_mut(|m| {
                m.set_focus_lock_filter(
                    resp.id,
                    egui::EventFilter { tab: true, horizontal_arrows: true, vertical_arrows: true, escape: true },
                )
            });
        }

        let cell_at = |p: Pos2| -> (u16, u16) {
            let c = ((p.x - inner.left()) / cw).floor().clamp(0.0, cols as f32 - 1.0) as u16;
            let r = ((p.y - inner.top()) / ch).floor().clamp(0.0, rows as f32 - 1.0) as u16;
            (r, c)
        };
        if resp.drag_started() {
            if let Some(p) = resp.interact_pointer_pos() {
                let c = cell_at(p);
                self.sel = Some((c, c));
            }
        } else if resp.dragged() {
            if let (Some(p), Some((a, _))) = (resp.interact_pointer_pos(), self.sel) {
                self.sel = Some((a, cell_at(p)));
            }
        } else if resp.clicked() {
            self.sel = None;
        }

        if resp.hovered() {
            let scroll = ui.input(|i| i.raw_scroll_delta.y);
            if scroll != 0.0 {
                let at = ui.input(|i| i.pointer.hover_pos()).map(cell_at).unwrap_or((0, 0));
                self.scroll(scroll, ch, at);
            }
        }
        if focused {
            self.handle_input(ui);
        }

        self.paint(ui, rect, inner, &font, cw, ch, focused);
        resp
    }

    /// Mouse wheel: to the app if it asked for mouse events, as arrow keys for other full-screen
    /// apps, otherwise through Jetboost's scrollback.
    fn scroll(&mut self, delta: f32, ch: f32, (row, col): (u16, u16)) {
        let lines = ((delta.abs() / ch).ceil() as usize).max(1);
        let (alt, mode, enc) = {
            let p = self.parser.lock().unwrap();
            let sc = p.screen();
            (sc.alternate_screen(), sc.mouse_protocol_mode(), sc.mouse_protocol_encoding())
        };
        if mode != vt100::MouseProtocolMode::None {
            let button: u16 = if delta > 0.0 { 64 } else { 65 };
            let (x, y) = (col + 1, row + 1);
            let event = match enc {
                vt100::MouseProtocolEncoding::Sgr => format!("\x1b[<{button};{x};{y}M").into_bytes(),
                _ => {
                    // legacy encoding: each value + 32 in one byte (coordinates cap at 223)
                    let b = |v: u16| (v.min(223) + 32) as u8;
                    vec![0x1b, b'[', b'M', b(button), b(x), b(y)]
                }
            };
            // terminals send one event per wheel notch (~4 lines here)
            self.write(&event.repeat(lines.div_ceil(4).min(5)));
        } else if alt {
            // full-screen apps: translate wheel to arrow keys
            let key: &[u8] = if delta > 0.0 { b"\x1b[A" } else { b"\x1b[B" };
            let bytes = key.repeat(lines.min(5));
            self.write(&bytes);
        } else {
            let mut p = self.parser.lock().unwrap();
            let cur = p.screen().scrollback();
            let next = if delta > 0.0 { cur + lines } else { cur.saturating_sub(lines) };
            p.screen_mut().set_scrollback(next);
        }
    }

    fn selection_text(&self) -> Option<String> {
        let ((r1, c1), (r2, c2)) = self.sel?;
        let (a, b) = if (r1, c1) <= (r2, c2) { ((r1, c1), (r2, c2)) } else { ((r2, c2), (r1, c1)) };
        if a == b {
            return None;
        }
        let p = self.parser.lock().unwrap();
        Some(p.screen().contents_between(a.0, a.1, b.0, b.1 + 1))
    }

    fn handle_input(&mut self, ui: &mut egui::Ui) {
        let (events, app_cursor, bracketed) = {
            let p = self.parser.lock().unwrap();
            let s = p.screen();
            (ui.input(|i| i.events.clone()), s.application_cursor(), s.bracketed_paste())
        };
        let mut out: Vec<u8> = Vec::new();
        for ev in events {
            match ev {
                egui::Event::Text(t) => out.extend_from_slice(t.as_bytes()),
                egui::Event::Paste(t) => {
                    let t = t.replace("\r\n", "\r").replace('\n', "\r");
                    if bracketed {
                        out.extend_from_slice(b"\x1b[200~");
                        out.extend_from_slice(t.as_bytes());
                        out.extend_from_slice(b"\x1b[201~");
                    } else {
                        out.extend_from_slice(t.as_bytes());
                    }
                }
                // egui turns Ctrl+C / Ctrl+X into Copy / Cut: copy if there's a selection, else forward the signal.
                egui::Event::Copy => match self.selection_text() {
                    Some(text) => {
                        ui.output_mut(|o| o.copied_text = text);
                        self.sel = None;
                    }
                    None => out.push(0x03),
                },
                egui::Event::Cut => out.push(0x18),
                egui::Event::Key { key, pressed: true, modifiers, .. } => {
                    if let Some(b) = key_bytes(key, modifiers, app_cursor) {
                        out.extend_from_slice(&b);
                    }
                }
                _ => {}
            }
        }
        if !out.is_empty() {
            self.sel = None;
            self.parser.lock().unwrap().screen_mut().set_scrollback(0);
            self.write(&out);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn paint(&self, ui: &egui::Ui, rect: Rect, inner: Rect, font: &FontId, cw: f32, ch: f32, focused: bool) {
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 0.0, DEFAULT_BG);

        let p = self.parser.lock().unwrap();
        let screen = p.screen();
        let (rows, cols) = screen.size();
        let (rows, cols) = (rows.get(), cols.get());
        let sel = self.sel.map(|((r1, c1), (r2, c2))| {
            if (r1, c1) <= (r2, c2) { ((r1, c1), (r2, c2)) } else { ((r2, c2), (r1, c1)) }
        });
        let in_sel = |r: u16, c: u16| match sel {
            Some((a, b)) if a != b => (r, c) >= a && (r, c) <= b,
            _ => false,
        };

        let mut run = String::new();
        for r in 0..rows {
            let y = inner.top() + r as f32 * ch;
            let mut run_start = 0u16;
            let mut run_color = DEFAULT_FG;
            run.clear();
            let flush = |run: &mut String, start: u16, color: Color32| {
                if !run.trim().is_empty() {
                    let g = painter.layout_no_wrap(run.clone(), font.clone(), color);
                    painter.galley(Pos2::new(inner.left() + start as f32 * cw, y), g, color);
                }
                run.clear();
            };
            for c in 0..cols {
                let Some(cell) = screen.cell(r, c) else { continue };
                if cell.is_wide_continuation() {
                    continue;
                }
                let (mut fg, mut bg) = (color(cell.fgcolor(), true), color(cell.bgcolor(), false));
                if cell.bold() {
                    fg = brighten(cell.fgcolor(), fg);
                }
                if cell.inverse() {
                    std::mem::swap(&mut fg, &mut bg);
                }
                if cell.dim() {
                    // faint text (SGR 2): ghost suggestions, hints. Blend halfway into the background.
                    fg = dim(fg, bg);
                }
                if in_sel(r, c) {
                    bg = SELECTION_BG;
                }
                let w = if cell.is_wide() { 2.0 } else { 1.0 };
                if bg != DEFAULT_BG {
                    let x = inner.left() + c as f32 * cw;
                    painter.rect_filled(Rect::from_min_size(Pos2::new(x, y), Vec2::new(cw * w, ch)), 0.0, bg);
                }
                let txt = cell.contents();
                let ascii = txt.len() <= 1 && !cell.is_wide();
                if !ascii || fg != run_color {
                    flush(&mut run, run_start, run_color);
                    run_start = c;
                    run_color = fg;
                }
                if txt.is_empty() {
                    run.push(' ');
                } else {
                    run.push_str(&txt);
                }
                if !ascii {
                    // wide/complex glyphs are placed on their own so the grid never drifts
                    flush(&mut run, run_start, run_color);
                    run_start = c + 1;
                }
            }
            flush(&mut run, run_start, run_color);
        }

        if !screen.hide_cursor() && screen.scrollback() == 0 {
            let (cr, cc) = screen.cursor_position();
            let pos = Pos2::new(inner.left() + cc as f32 * cw, inner.top() + cr as f32 * ch);
            let r = Rect::from_min_size(pos, Vec2::new(cw, ch));
            if focused {
                painter.rect_filled(r, 0.0, CURSOR.gamma_multiply(0.75));
            } else {
                painter.rect_stroke(r, 0.0, egui::Stroke::new(1.0_f32, CURSOR));
            }
        }
        if screen.scrollback() > 0 {
            let label = format!("scrolled back {} lines", screen.scrollback());
            painter.text(rect.right_top() + Vec2::new(-10.0, 8.0), egui::Align2::RIGHT_TOP, label, FontId::proportional(11.0), Color32::from_gray(150));
        }
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        if !self.exited {
            self.pty.kill();
        }
    }
}

/// Wait for output without taking it, so it stays in the terminal if we're replaced meanwhile.
#[cfg(unix)]
fn wait_readable(f: &std::fs::File) {
    use std::os::fd::AsRawFd;
    let mut p = libc::pollfd { fd: f.as_raw_fd(), events: libc::POLLIN, revents: 0 };
    while unsafe { libc::poll(&mut p, 1, -1) } < 0 && std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {}
}

/// Escape codes that bring a new, empty terminal of the same size to the same state, with its
/// scrollback. A full-screen program's screen comes back, but not what it is covering.
#[cfg(any(unix, test))]
fn redraw(s: &mut vt100::Screen) -> String {
    let (rows, cols) = (s.size().0.get(), s.size().1.get());
    let alt = s.alternate_screen();
    let mut out = String::new();
    if alt {
        out.push_str("\x1b[?1049h");
    } else {
        s.set_scrollback(usize::MAX);
        let total = s.scrollback();
        let mut left = total;
        while left > 0 {
            s.set_scrollback(left);
            let n = left.min(rows.into());
            for line in s.rows_formatted(0, cols).take(n) {
                out += &line;
                out.push_str("\x1b[m\r\n");
            }
            left -= n;
        }
        s.set_scrollback(0);
        if total > 0 {
            // push the last of it off the top
            out += &"\r\n".repeat(usize::from(rows) - 1);
        }
    }
    out += &s.state_formatted();
    out
}

/// Feed bytes to the parser, answering terminal queries (cursor position, device attributes,
/// colour queries) that TUI apps like Codex/Claude Code send at startup and may wait on.
fn feed(p: &mut Parser, data: &[u8]) -> (Vec<u8>, Option<String>) {
    let note = scan_notice(data);
    (answer_queries(p, data), note)
}

/// Find a desktop-notification request in the output: OSC 9 (iTerm2), OSC 777 (urxvt/Ghostty),
/// OSC 99 (kitty), or a bare BEL that isn't an OSC terminator.
fn scan_notice(data: &[u8]) -> Option<String> {
    let mut found = None;
    let mut i = 0;
    while i < data.len() {
        if data[i] == 0x1b && data.get(i + 1) == Some(&b']') {
            let body_start = i + 2;
            let mut j = body_start;
            while j < data.len() && data[j] != 0x07 && !(data[j] == 0x1b && data.get(j + 1) == Some(&b'\\')) {
                j += 1;
            }
            let body = String::from_utf8_lossy(&data[body_start..j.min(data.len())]).to_string();
            if let Some(msg) = body.strip_prefix("9;") {
                if !msg.starts_with("4;") {
                    found = Some(msg.to_string()); // 9;4;... is a progress report, not a notification
                }
            } else if let Some(rest) = body.strip_prefix("777;notify;") {
                found = Some(rest.splitn(2, ';').nth(1).unwrap_or(rest).to_string());
            } else if let Some(rest) = body.strip_prefix("99;") {
                found = Some(rest.rsplit(';').next().unwrap_or("").to_string());
            }
            i = j + 1;
            continue;
        }
        if data[i] == 0x07 {
            found.get_or_insert_with(String::new);
        }
        i += 1;
    }
    found
}

fn answer_queries(p: &mut Parser, data: &[u8]) -> Vec<u8> {
    const QUERIES: &[&[u8]] = &[b"\x1b[6n", b"\x1b[5n", b"\x1b[c", b"\x1b[0c", b"\x1b[>c", b"\x1b[>0c", b"\x1b]10;?", b"\x1b]11;?"];
    let mut replies = Vec::new();
    let mut start = 0;
    let mut i = 0;
    while i < data.len() {
        if data[i] == 0x1b {
            if let Some(q) = QUERIES.iter().find(|q| data[i..].starts_with(q)) {
                let end = i + q.len();
                p.process(&data[start..end]);
                start = end;
                match *q {
                    b"\x1b[6n" => {
                        let (r, c) = p.screen().cursor_position();
                        replies.extend_from_slice(format!("\x1b[{};{}R", r + 1, c + 1).as_bytes());
                    }
                    b"\x1b[5n" => replies.extend_from_slice(b"\x1b[0n"),
                    b"\x1b[c" | b"\x1b[0c" => replies.extend_from_slice(b"\x1b[?62;22c"),
                    b"\x1b[>c" | b"\x1b[>0c" => replies.extend_from_slice(b"\x1b[>0;10;0c"),
                    b"\x1b]10;?" => replies.extend_from_slice(b"\x1b]10;rgb:e5e5/e5e5/e5e5\x1b\\"),
                    _ => replies.extend_from_slice(b"\x1b]11;rgb:0000/0000/0000\x1b\\"),
                }
                i = end;
                continue;
            }
        }
        i += 1;
    }
    p.process(&data[start..]);
    replies
}

fn key_bytes(key: egui::Key, m: egui::Modifiers, app_cursor: bool) -> Option<Vec<u8>> {
    use egui::Key as K;
    let arrow = |c: u8| -> Vec<u8> {
        let modn = 1 + (m.shift as u8) + 2 * (m.alt as u8) + 4 * (m.ctrl as u8);
        if modn > 1 {
            format!("\x1b[1;{}{}", modn, c as char).into_bytes()
        } else if app_cursor {
            vec![0x1b, b'O', c]
        } else {
            vec![0x1b, b'[', c]
        }
    };
    let tilde = |n: u8| format!("\x1b[{n}~").into_bytes();
    let b = match key {
        K::Enter if m.shift || m.alt => b"\x1b\r".to_vec(), // newline in Claude Code / Codex prompts
        K::Enter => b"\r".to_vec(),
        K::Tab if m.shift => b"\x1b[Z".to_vec(),
        K::Tab => b"\t".to_vec(),
        K::Backspace if m.ctrl || m.alt => b"\x1b\x7f".to_vec(),
        K::Backspace => b"\x7f".to_vec(),
        K::Escape => b"\x1b".to_vec(),
        K::ArrowUp => arrow(b'A'),
        K::ArrowDown => arrow(b'B'),
        K::ArrowRight => arrow(b'C'),
        K::ArrowLeft => arrow(b'D'),
        K::Home => arrow(b'H'),
        K::End => arrow(b'F'),
        K::PageUp => tilde(5),
        K::PageDown => tilde(6),
        K::Insert => tilde(2),
        K::Delete => tilde(3),
        K::F1 => b"\x1bOP".to_vec(),
        K::F2 => b"\x1bOQ".to_vec(),
        K::F3 => b"\x1bOR".to_vec(),
        K::F4 => b"\x1bOS".to_vec(),
        K::F5 => tilde(15),
        K::F6 => tilde(17),
        K::F7 => tilde(18),
        K::F8 => tilde(19),
        K::F9 => tilde(20),
        K::F10 => tilde(21),
        K::F11 => tilde(23),
        K::F12 => tilde(24),
        K::Space if m.ctrl => vec![0],
        K::OpenBracket if m.ctrl => vec![0x1b],
        K::Backslash if m.ctrl => vec![0x1c],
        K::CloseBracket if m.ctrl => vec![0x1d],
        _ => {
            let name = key.name();
            let letter = name.len() == 1 && name.as_bytes()[0].is_ascii_alphabetic();
            if letter && m.ctrl && !m.shift && !m.mac_cmd {
                vec![name.as_bytes()[0].to_ascii_lowercase() & 0x1f]
            } else {
                return None;
            }
        }
    };
    Some(b)
}

// ---- colours -------------------------------------------------------------------------------

pub const DEFAULT_BG: Color32 = Color32::from_rgb(0x00, 0x00, 0x00);
const DEFAULT_FG: Color32 = Color32::from_rgb(0xe5, 0xe5, 0xe5);
const CURSOR: Color32 = Color32::from_rgb(0xfa, 0xfa, 0xfa);
const SELECTION_BG: Color32 = Color32::from_rgb(0x40, 0x40, 0x40);

const ANSI: [(u8, u8, u8); 16] = [
    (0x1d, 0x20, 0x26), (0xe0, 0x6c, 0x75), (0x98, 0xc3, 0x79), (0xe5, 0xc0, 0x7b),
    (0x61, 0xaf, 0xef), (0xc6, 0x78, 0xdd), (0x56, 0xb6, 0xc2), (0xab, 0xb2, 0xbf),
    (0x5c, 0x63, 0x70), (0xf0, 0x87, 0x8f), (0xb5, 0xdd, 0x96), (0xf2, 0xd3, 0x9b),
    (0x82, 0xc4, 0xff), (0xdb, 0x9b, 0xf0), (0x7f, 0xd4, 0xdd), (0xf0, 0xf2, 0xf5),
];

fn idx_color(i: u8) -> Color32 {
    match i {
        0..=15 => {
            let (r, g, b) = ANSI[i as usize];
            Color32::from_rgb(r, g, b)
        }
        16..=231 => {
            let i = i - 16;
            let lvl = |v: u8| if v == 0 { 0 } else { 55 + v * 40 };
            Color32::from_rgb(lvl(i / 36), lvl((i / 6) % 6), lvl(i % 6))
        }
        _ => {
            let g = 8 + (i - 232) * 10;
            Color32::from_rgb(g, g, g)
        }
    }
}

fn color(c: vt100::Color, fg: bool) -> Color32 {
    match c {
        vt100::Color::Default => if fg { DEFAULT_FG } else { DEFAULT_BG },
        vt100::Color::Idx(i) => idx_color(i),
        vt100::Color::Rgb(r, g, b) => Color32::from_rgb(r, g, b),
    }
}

fn dim(fg: Color32, bg: Color32) -> Color32 {
    let mix = |a: u8, b: u8| ((a as u16 + b as u16) / 2) as u8;
    Color32::from_rgb(mix(fg.r(), bg.r()), mix(fg.g(), bg.g()), mix(fg.b(), bg.b()))
}

fn brighten(c: vt100::Color, current: Color32) -> Color32 {
    match c {
        vt100::Color::Idx(i) if i < 8 => idx_color(i + 8),
        vt100::Color::Default => Color32::WHITE,
        _ => current,
    }
}

fn nz(n: u16) -> std::num::NonZeroU16 {
    std::num::NonZeroU16::new(n.max(1)).unwrap_or(std::num::NonZeroU16::MIN)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parser() -> Parser {
        Parser::new_with_callbacks(nz(5), nz(20), 100, ChatName::new(None, std::path::Path::new("/")))
    }

    fn everything(p: &mut Parser) -> Vec<String> {
        let s = p.screen_mut();
        s.set_scrollback(usize::MAX);
        let mut out = vec![];
        for n in (0..=s.scrollback()).rev() {
            s.set_scrollback(n);
            out.push(s.contents_formatted());
        }
        out
    }

    #[test]
    fn redraws_the_same_terminal() {
        let mut a = parser();
        for i in 0..23 {
            a.process(format!("\x1b[3{}mline {i}\x1b[m plain\r\n", i % 8).as_bytes());
        }
        a.process("\x1b[?2004h\x1b[1mprompt ❯ a line that wraps".as_bytes());
        let drawn = redraw(a.screen_mut());
        let mut b = parser();
        b.process(drawn.as_bytes());
        assert!(b.screen().bracketed_paste());
        assert_eq!(a.screen().cursor_position(), b.screen().cursor_position());
        assert_eq!(everything(&mut a), everything(&mut b));
    }

    #[test]
    fn redraws_a_full_screen_program() {
        let mut a = parser();
        a.process(b"shell\r\n\x1b[?1049h\x1b[2;3Hhi\x1b[?1000h\x1b[?1006h");
        let mut b = parser();
        b.process(redraw(a.screen_mut()).as_bytes());
        assert!(b.screen().alternate_screen());
        assert_eq!(a.screen().state_formatted(), b.screen().state_formatted());
    }
}

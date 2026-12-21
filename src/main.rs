#![cfg_attr(all(not(debug_assertions), windows), windows_subsystem = "windows")]

mod config;
mod git;
mod term;

use config::{shell_quote, Config, RepoCfg};
use eframe::egui::{self, Color32, Key, Modifiers, RichText};
use git::{FileChange, GitMsg, Worktree};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use term::{now_ms, SpawnSpec, Status, Terminal};

// Palette: black and white. Meaning is carried by shape and brightness, never by hue.
const BG: Color32 = Color32::from_rgb(0x0a, 0x0a, 0x0a);
const SURFACE: Color32 = Color32::from_rgb(0x17, 0x17, 0x17);
const LINE: Color32 = Color32::from_rgb(0x26, 0x26, 0x26);
const FG: Color32 = Color32::from_rgb(0xfa, 0xfa, 0xfa);
const MUTED: Color32 = Color32::from_rgb(0xa3, 0xa3, 0xa3);
const IDLE: Color32 = Color32::from_rgb(0x73, 0x73, 0x73);
const DIM: Color32 = Color32::from_rgb(0x40, 0x40, 0x40);

/// How an agent or worktree is doing, drawn as a dot.
#[derive(Clone, Copy, PartialEq)]
enum Dot {
    Working,   // solid white
    Attention, // white ring: finished, waiting for you
    Idle,      // grey
    Off,       // dim
}

fn draw_dot(ui: &mut egui::Ui, dot: Dot) {
    let (r, _) = ui.allocate_exact_size(egui::vec2(10.0, ui.spacing().interact_size.y), egui::Sense::hover());
    let c = r.center() + egui::vec2(0.0, 1.0);
    let p = ui.painter();
    match dot {
        Dot::Working => p.circle_filled(c, 3.5, FG),
        Dot::Attention => p.circle_stroke(c, 3.6, egui::Stroke::new(1.6_f32, FG)),
        Dot::Idle => p.circle_filled(c, 3.0, IDLE),
        Dot::Off => p.circle_filled(c, 2.5, DIM),
    };
}

fn main() -> eframe::Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Jetboost")
            .with_app_id("jetboost")
            .with_inner_size([1360.0, 860.0])
            .with_min_inner_size([720.0, 420.0]),
        vsync: true,
        ..Default::default()
    };
    eframe::run_native("Jetboost", options, Box::new(|cc| Ok(Box::new(App::new(cc)))))
}

struct NewWt {
    repo: PathBuf,
    branch: String,
    base: String,
    agent: Option<usize>,
    prompt: String,
}

struct RemoveWt {
    repo: PathBuf,
    path: PathBuf,
    branch: String,
    force: bool,
    delete_branch: bool,
}

enum Action {
    Select(PathBuf, PathBuf),
    NewTerm { wt: PathBuf, preset: Option<usize>, prompt: Option<String> },
    CloseTerm(u64),
    Activate(PathBuf, u64),
    NewWtDialog(PathBuf),
    RemoveWtDialog(PathBuf, Worktree),
    RemoveRepo(PathBuf),
    Refresh(PathBuf),
    OpenEditor(PathBuf),
    OpenFolder(PathBuf),
    ShowDiff(String, bool),
    ToggleCollapse(PathBuf),
}

struct App {
    cfg: Config,
    tx: Sender<GitMsg>,
    rx: Receiver<GitMsg>,
    worktrees: HashMap<PathBuf, Vec<Worktree>>,
    collapsed: HashSet<PathBuf>,
    selected: Option<(PathBuf, PathBuf)>,
    terms: Vec<Terminal>,
    active: HashMap<PathBuf, u64>,
    next_id: u64,
    focus_term: bool,
    grid: (u16, u16),

    show_changes: bool,
    status: HashMap<PathBuf, (String, Vec<FileChange>)>,
    watched: Arc<Mutex<Option<PathBuf>>>,
    last_list: u64,
    diff: Option<(PathBuf, String, String)>,

    add_repo: Option<String>,
    new_wt: Option<NewWt>,
    remove_wt: Option<RemoveWt>,
    settings: Option<Config>,
    toast: Option<(String, u64, bool)>,
    title: String,
}

impl App {
    fn new(cc: &eframe::CreationContext) -> Self {
        style(&cc.egui_ctx);
        let cfg = Config::load();
        let (tx, rx) = channel();
        let mut app = Self {
            cfg,
            tx,
            rx,
            worktrees: HashMap::new(),
            collapsed: HashSet::new(),
            selected: None,
            terms: vec![],
            active: HashMap::new(),
            next_id: 1,
            focus_term: false,
            grid: (32, 110),
            show_changes: true,
            status: HashMap::new(),
            watched: Arc::new(Mutex::new(None)),
            last_list: 0,
            diff: None,
            add_repo: None,
            new_wt: None,
            remove_wt: None,
            settings: None,
            toast: None,
            title: String::new(),
        };
        // `jetboost <path>` opens (and remembers) that repository, like `code .`
        if let Some(arg) = std::env::args().nth(1) {
            let dir = expand_tilde(&arg);
            if let Ok(top) = git::git(&dir, &["rev-parse", "--show-toplevel"]) {
                let wt = PathBuf::from(top.trim());
                // inside a linked worktree, register the main repository and select the worktree
                let repo = git::git(&dir, &["rev-parse", "--path-format=absolute", "--git-common-dir"])
                    .ok()
                    .map(|c| PathBuf::from(c.trim()))
                    .filter(|c| c.ends_with(".git"))
                    .and_then(|c| c.parent().map(Path::to_path_buf))
                    .unwrap_or_else(|| wt.clone());
                if !app.cfg.repos.iter().any(|r| r.path == repo) {
                    app.cfg.repos.push(RepoCfg { path: repo.clone() });
                    app.cfg.save();
                }
                app.selected = Some((repo, wt));
            }
        }
        app.refresh_all(&cc.egui_ctx);
        git::watch_status(app.watched.clone(), app.tx.clone(), cc.egui_ctx.clone());
        app
    }

    fn refresh_all(&mut self, ctx: &egui::Context) {
        self.last_list = now_ms();
        for r in &self.cfg.repos {
            git::list_worktrees(r.path.clone(), self.tx.clone(), ctx.clone());
        }
    }

    fn toast(&mut self, msg: impl Into<String>, error: bool) {
        self.toast = Some((msg.into(), now_ms(), error));
    }

    fn spawn_term(&mut self, ctx: &egui::Context, wt: PathBuf, preset: Option<usize>, prompt: Option<String>) {
        let p = preset.and_then(|i| self.cfg.agents.get(i)).cloned();
        let name = p.as_ref().map(|p| p.name.clone()).unwrap_or_else(|| "Shell".into());
        let command = p.as_ref().and_then(|p| {
            let prompt = prompt.as_deref().map(str::trim).filter(|s| !s.is_empty());
            match prompt {
                Some(pr) if !p.prompt_template.trim().is_empty() => {
                    Some(p.prompt_template.replace("{prompt}", &shell_quote(pr)))
                }
                _ => Some(p.command.clone()).filter(|c| !c.trim().is_empty()),
            }
        });
        let same = self.terms.iter().filter(|t| t.wt == wt && t.title.starts_with(&name)).count();
        let title = if same == 0 { name } else { format!("{name} {}", same + 1) };
        let id = self.next_id;
        self.next_id += 1;
        let spec = SpawnSpec {
            id,
            wt: wt.clone(),
            title,
            shell: self.cfg.shell(),
            command,
            rows: self.grid.0,
            cols: self.grid.1,
            scrollback: self.cfg.scrollback,
        };
        match Terminal::spawn(spec, ctx.clone()) {
            Ok(t) => {
                self.terms.push(t);
                self.active.insert(wt, id);
                self.focus_term = true;
            }
            Err(e) => self.toast(format!("Failed to start terminal: {e}"), true),
        }
    }

    fn close_term(&mut self, id: u64) {
        if let Some(i) = self.terms.iter().position(|t| t.id == id) {
            let mut t = self.terms.remove(i);
            t.kill();
            if self.active.get(&t.wt) == Some(&id) {
                match self.terms.iter().filter(|x| x.wt == t.wt).last() {
                    Some(next) => {
                        self.active.insert(t.wt.clone(), next.id);
                    }
                    None => {
                        self.active.remove(&t.wt);
                    }
                }
            }
        }
    }

    fn wt_status(&self, wt: &Path) -> Option<Status> {
        let mut any = false;
        let mut best = Status::Exited;
        for t in self.terms.iter().filter(|t| t.wt == wt) {
            any = true;
            match t.status() {
                Status::Working => return Some(Status::Working),
                Status::Idle => best = Status::Idle,
                Status::Exited => {}
            }
        }
        any.then_some(best)
    }

    fn handle_git(&mut self, ctx: &egui::Context) {
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                GitMsg::Worktrees { repo, result } => match result {
                    Ok(list) => {
                        self.worktrees.insert(repo, list);
                    }
                    Err(e) => {
                        self.worktrees.insert(repo.clone(), vec![]);
                        self.toast(format!("{}: {e}", repo.display()), true);
                    }
                },
                GitMsg::Status { wt, branch_line, files } => {
                    self.status.insert(wt, (branch_line, files));
                }
                GitMsg::Diff { wt, file, text } => self.diff = Some((wt, file, text)),
                GitMsg::Created { repo, path, launch } => {
                    git::list_worktrees(repo.clone(), self.tx.clone(), ctx.clone());
                    self.selected = Some((repo, path.clone()));
                    self.toast(format!("Created worktree {}", path.display()), false);
                    if let Some((preset, prompt)) = launch {
                        self.spawn_term(ctx, path, Some(preset), Some(prompt));
                    }
                }
                GitMsg::Removed { repo, path } => {
                    git::list_worktrees(repo, self.tx.clone(), ctx.clone());
                    if self.selected.as_ref().is_some_and(|(_, w)| *w == path) {
                        self.selected = None;
                    }
                    self.toast("Worktree removed", false);
                }
                GitMsg::Error(e) => self.toast(e, true),
            }
        }
    }

    fn apply(&mut self, ctx: &egui::Context, actions: Vec<Action>) {
        for a in actions {
            match a {
                Action::Select(repo, wt) => {
                    if self.selected.as_ref().map(|s| &s.1) != Some(&wt) {
                        self.diff = None;
                    }
                    self.selected = Some((repo, wt));
                    self.focus_term = true;
                }
                Action::NewTerm { wt, preset, prompt } => self.spawn_term(ctx, wt, preset, prompt),
                Action::CloseTerm(id) => self.close_term(id),
                Action::Activate(wt, id) => {
                    self.active.insert(wt, id);
                    self.focus_term = true;
                }
                Action::NewWtDialog(repo) => {
                    self.new_wt = Some(NewWt { repo, branch: String::new(), base: String::new(), agent: Some(0), prompt: String::new() })
                }
                Action::RemoveWtDialog(repo, wt) => {
                    self.remove_wt = Some(RemoveWt { repo, path: wt.path, branch: wt.branch, force: false, delete_branch: false })
                }
                Action::RemoveRepo(repo) => {
                    // running terminals keep going; Jetboost just stops listing the repo
                    self.cfg.repos.retain(|r| r.path != repo);
                    self.worktrees.remove(&repo);
                    if self.selected.as_ref().is_some_and(|(r, _)| *r == repo) {
                        self.selected = None;
                    }
                    self.cfg.save();
                }
                Action::Refresh(repo) => git::list_worktrees(repo, self.tx.clone(), ctx.clone()),
                Action::OpenEditor(p) => open_with(&self.cfg.editor, &p),
                Action::OpenFolder(p) => open_folder(&p),
                Action::ShowDiff(file, untracked) => {
                    if let Some((_, wt)) = &self.selected {
                        git::diff(wt.clone(), file, untracked, self.tx.clone(), ctx.clone());
                    }
                }
                Action::ToggleCollapse(repo) => {
                    if !self.collapsed.remove(&repo) {
                        self.collapsed.insert(repo);
                    }
                }
            }
        }
    }

    // ---- panels ---------------------------------------------------------------------------

    fn sidebar(&self, ui: &mut egui::Ui, actions: &mut Vec<Action>, open_add: &mut bool, open_settings: &mut bool) {
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            ui.add_space(4.0);
            ui.label(RichText::new("Jetboost").strong().size(15.0).color(FG));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.small_button("⚙").on_hover_text("Settings").clicked() {
                    *open_settings = true;
                }
                if ui.small_button("+").on_hover_text("Add repository").clicked() {
                    *open_add = true;
                }
            });
        });
        ui.add_space(6.0);
        ui.separator();

        egui::ScrollArea::vertical().auto_shrink([false; 2]).show(ui, |ui| {
            if self.cfg.repos.is_empty() {
                ui.add_space(20.0);
                ui.label(RichText::new("No repositories yet.").color(MUTED));
                if ui.button("Add a repository…").clicked() {
                    *open_add = true;
                }
            }
            for repo in &self.cfg.repos {
                let name = repo.path.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| repo.path.display().to_string());
                let collapsed = self.collapsed.contains(&repo.path);
                ui.add_space(4.0);
                let header = ui.horizontal(|ui| {
                    let (ar, ar_resp) = ui.allocate_exact_size(egui::vec2(12.0, 16.0), egui::Sense::click());
                    chevron(ui.painter(), ar.center(), !collapsed, MUTED);
                    let r = ui.add(egui::Label::new(RichText::new(name.as_str()).strong().color(FG)).sense(egui::Sense::click()));
                    if ar_resp.clicked() {
                        actions.push(Action::ToggleCollapse(repo.path.clone()));
                    }
                    if r.clicked() {
                        actions.push(Action::ToggleCollapse(repo.path.clone()));
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.small_button("+").on_hover_text("New worktree").clicked() {
                            actions.push(Action::NewWtDialog(repo.path.clone()));
                        }
                    });
                    r
                });
                header.inner.on_hover_text(repo.path.display().to_string()).context_menu(|ui| {
                    if ui.button("New worktree…").clicked() {
                        actions.push(Action::NewWtDialog(repo.path.clone()));
                        ui.close_menu();
                    }
                    if ui.button("Refresh").clicked() {
                        actions.push(Action::Refresh(repo.path.clone()));
                        ui.close_menu();
                    }
                    if ui.button("Open folder").clicked() {
                        actions.push(Action::OpenFolder(repo.path.clone()));
                        ui.close_menu();
                    }
                    ui.separator();
                    if ui.button("Remove from Jetboost").clicked() {
                        actions.push(Action::RemoveRepo(repo.path.clone()));
                        ui.close_menu();
                    }
                });
                if collapsed {
                    continue;
                }
                let Some(wts) = self.worktrees.get(&repo.path) else {
                    ui.label(RichText::new("   loading…").color(MUTED));
                    continue;
                };
                for wt in wts {
                    self.worktree_row(ui, repo, wt, actions);
                }
            }
        });
    }

    fn worktree_row(&self, ui: &mut egui::Ui, repo: &RepoCfg, wt: &Worktree, actions: &mut Vec<Action>) {
        let selected = self.selected.as_ref().is_some_and(|(_, w)| *w == wt.path);
        let attention = self.terms.iter().any(|t| t.wt == wt.path && t.attention);
        let n = self.terms.iter().filter(|t| t.wt == wt.path).count();
        let (dot, tip) = match self.wt_status(&wt.path) {
            Some(Status::Working) => (Dot::Working, "agent working"),
            _ if attention => (Dot::Attention, "agent finished — needs your attention"),
            Some(Status::Idle) => (Dot::Idle, "idle"),
            Some(Status::Exited) => (Dot::Off, "exited"),
            None => (Dot::Off, "no terminals"),
        };
        let label = if wt.branch.is_empty() { wt.head.clone() } else { wt.branch.clone() };
        let text = label;
        let resp = ui
            .horizontal(|ui| {
                ui.add_space(10.0);
                draw_dot(ui, dot);
                let mut rt = RichText::new(text);
                if attention {
                    rt = rt.strong();
                }
                let resp = ui.selectable_label(selected, rt);
                if wt.is_main {
                    ui.label(RichText::new("root").small().color(IDLE));
                }
                if n > 0 {
                    ui.label(RichText::new(n.to_string()).small().color(MUTED));
                }
                resp
            })
            .inner
            .on_hover_text(format!("{}\n{tip}", pretty_path(&wt.path)));
        if resp.clicked() {
            actions.push(Action::Select(repo.path.clone(), wt.path.clone()));
        }
        resp.context_menu(|ui| {
            for (i, a) in self.cfg.agents.iter().enumerate() {
                if ui.button(format!("New {}", a.name)).clicked() {
                    actions.push(Action::Select(repo.path.clone(), wt.path.clone()));
                    actions.push(Action::NewTerm { wt: wt.path.clone(), preset: Some(i), prompt: None });
                    ui.close_menu();
                }
            }
            ui.separator();
            if ui.button("Open in editor").clicked() {
                actions.push(Action::OpenEditor(wt.path.clone()));
                ui.close_menu();
            }
            if ui.button("Open folder").clicked() {
                actions.push(Action::OpenFolder(wt.path.clone()));
                ui.close_menu();
            }
            if !wt.is_main {
                ui.separator();
                if ui.button(RichText::new("Remove worktree…")).clicked() {
                    actions.push(Action::RemoveWtDialog(repo.path.clone(), wt.clone()));
                    ui.close_menu();
                }
            }
        });
    }

    fn changes_panel(&self, ui: &mut egui::Ui, wt: &Path, actions: &mut Vec<Action>) {
        let (branch, files) = match self.status.get(wt) {
            Some((b, f)) => (b.as_str(), f.as_slice()),
            None => ("", &[][..]),
        };
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new("Changes").strong());
            ui.label(RichText::new(files.len().to_string()).color(MUTED));
        });
        if !branch.is_empty() {
            ui.label(RichText::new(branch).small().color(MUTED));
        }
        ui.separator();
        let selected_file = self.diff.as_ref().filter(|d| d.0 == wt).map(|d| d.1.as_str());
        let list_h = (ui.available_height() * 0.35).max(80.0);
        egui::ScrollArea::vertical().id_salt("files").max_height(list_h).auto_shrink([false, true]).show(ui, |ui| {
            if files.is_empty() {
                ui.label(RichText::new("Working tree clean").color(MUTED));
            }
            for f in files {
                let c = if f.code.contains('D') { IDLE } else { MUTED };
                ui.horizontal(|ui| {
                    ui.label(RichText::new(format!("{:>2}", f.code.trim())).monospace().color(c));
                    if ui.selectable_label(selected_file == Some(f.path.as_str()), f.path.as_str()).clicked() {
                        actions.push(Action::ShowDiff(f.path.clone(), f.code == "??"));
                    }
                });
            }
        });
        ui.separator();
        if let Some((_, file, text)) = self.diff.as_ref().filter(|d| d.0 == wt) {
            ui.label(RichText::new(file).small().strong());
            egui::ScrollArea::both().id_salt("diff").auto_shrink([false; 2]).show(ui, |ui| {
                let mut job = egui::text::LayoutJob::default();
                job.wrap.max_width = f32::INFINITY;
                let font = egui::FontId::monospace(12.0);
                for line in text.lines().take(5000) {
                    // added: bright on a raised band; removed: dim; context: mid grey
                    let (color, band) = if line.starts_with("+++") || line.starts_with("---") || line.starts_with("@@") {
                        (IDLE, Color32::TRANSPARENT)
                    } else if line.starts_with('+') {
                        (FG, Color32::from_rgb(0x1f, 0x1f, 0x1f))
                    } else if line.starts_with('-') {
                        (IDLE, Color32::TRANSPARENT)
                    } else {
                        (MUTED, Color32::TRANSPARENT)
                    };
                    let fmt = egui::TextFormat { background: band, ..egui::TextFormat::simple(font.clone(), color) };
                    job.append(line, 0.0, fmt.clone());
                    job.append("\n", 0.0, fmt);
                }
                ui.add(egui::Label::new(job).wrap_mode(egui::TextWrapMode::Extend));
            });
        } else {
            ui.label(RichText::new("Select a file to see its diff").color(MUTED));
        }
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.handle_git(ctx);
        let now = now_ms();

        // periodic background refresh
        if now.saturating_sub(self.last_list) > 15_000 {
            self.refresh_all(ctx);
        }
        // the watcher thread keeps the selected worktree's status fresh; fetch at once on a new selection
        let sel = self.selected.as_ref().map(|s| s.1.clone());
        let changed = {
            let mut w = self.watched.lock().unwrap();
            let changed = *w != sel;
            *w = sel.clone();
            changed
        };
        if let (true, Some(wt)) = (changed, sel) {
            git::status(wt, self.tx.clone(), ctx.clone());
        }

        // agent status + attention
        let focused = ctx.input(|i| i.viewport().focused.unwrap_or(true));
        let visible_term = self.selected.as_ref().and_then(|(_, wt)| self.active.get(wt)).copied();
        let mut notify = false;
        for t in &mut self.terms {
            if t.tick() && (Some(t.id) != visible_term || !focused) {
                t.attention = true;
                notify = true;
            }
            if Some(t.id) == visible_term && focused {
                t.attention = false;
            }
        }
        if notify && self.cfg.notify && !focused {
            ctx.send_viewport_cmd(egui::ViewportCommand::RequestUserAttention(egui::UserAttentionType::Informational));
        }
        let working = self.terms.iter().filter(|t| t.status() == Status::Working).count();
        let waiting = self.terms.iter().filter(|t| t.attention).count();
        let title = match (working, waiting) {
            (0, 0) => "Jetboost".to_string(),
            (w, 0) => format!("Jetboost — {w} working"),
            (0, a) => format!("Jetboost — {a} waiting"),
            (w, a) => format!("Jetboost — {w} working, {a} waiting"),
        };
        if title != self.title {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title.clone()));
            self.title = title;
        }

        // global shortcuts (Ctrl+Shift on Linux/Windows, Cmd+Shift on macOS)
        let m = Modifiers::COMMAND | Modifiers::SHIFT;
        let (sc_t, sc_w, sc_n, sc_d) = ctx.input_mut(|i| {
            (i.consume_key(m, Key::T), i.consume_key(m, Key::W), i.consume_key(m, Key::N), i.consume_key(m, Key::D))
        });
        let mut actions = Vec::new();
        if let Some((repo, wt)) = self.selected.clone() {
            if sc_t {
                actions.push(Action::NewTerm { wt: wt.clone(), preset: None, prompt: None });
            }
            if sc_w {
                if let Some(id) = self.active.get(&wt) {
                    actions.push(Action::CloseTerm(*id));
                }
            }
            if sc_n {
                actions.push(Action::NewWtDialog(repo));
            }
            if sc_d {
                self.show_changes = !self.show_changes;
            }
        }

        let mut open_add = false;
        let mut open_settings = false;
        egui::SidePanel::left("sidebar").resizable(true).default_width(250.0).width_range(180.0..=480.0).show(ctx, |ui| {
            self.sidebar(ui, &mut actions, &mut open_add, &mut open_settings);
        });

        if let Some((_, wt)) = self.selected.clone() {
            if self.show_changes {
                egui::SidePanel::right("changes").resizable(true).default_width(380.0).width_range(240.0..=900.0).show(ctx, |ui| {
                    self.changes_panel(ui, &wt, &mut actions);
                });
            }
        }

        let font_size = self.cfg.font_size;
        egui::CentralPanel::default().frame(egui::Frame::none().fill(term::DEFAULT_BG)).show(ctx, |ui| {
            let Some((repo, wt)) = self.selected.clone() else {
                ui.centered_and_justified(|ui| {
                    ui.label(RichText::new("Select a worktree, or add a repository with +").color(MUTED).size(15.0));
                });
                return;
            };
            // toolbar
            egui::Frame::none().fill(ui.visuals().panel_fill).inner_margin(egui::Margin::symmetric(10.0, 6.0)).show(ui, |ui| {
                ui.horizontal(|ui| {
                    let branch = self
                        .worktrees
                        .get(&repo)
                        .and_then(|l| l.iter().find(|w| w.path == wt))
                        .map(|w| w.branch.clone())
                        .unwrap_or_default();
                    ui.label(RichText::new(branch).strong().color(FG));
                    ui.label(RichText::new(pretty_path(&wt)).small().color(MUTED));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let n = self.status.get(&wt).map(|s| s.1.len()).unwrap_or(0);
                        if ui.selectable_label(self.show_changes, format!("Changes {n}")).on_hover_text("Ctrl/Cmd+Shift+D").clicked() {
                            self.show_changes = !self.show_changes;
                        }
                        if ui.button("Folder").clicked() {
                            actions.push(Action::OpenFolder(wt.clone()));
                        }
                        if ui.button("Editor").clicked() {
                            actions.push(Action::OpenEditor(wt.clone()));
                        }
                        ui.menu_button("+ New agent", |ui| {
                            for (i, a) in self.cfg.agents.iter().enumerate() {
                                if ui.button(a.name.as_str()).clicked() {
                                    actions.push(Action::NewTerm { wt: wt.clone(), preset: Some(i), prompt: None });
                                    ui.close_menu();
                                }
                            }
                        });
                    });
                });
            });

            // tabs
            let ids: Vec<(u64, String, Status, bool)> =
                self.terms.iter().filter(|t| t.wt == wt).map(|t| (t.id, t.title.clone(), t.status(), t.attention)).collect();
            let active = self.active.get(&wt).copied().filter(|a| ids.iter().any(|x| x.0 == *a)).or(ids.last().map(|x| x.0));
            if ids.is_empty() {
                ui.add_space((ui.available_height() * 0.3).max(40.0));
                ui.vertical_centered(|ui| {
                    ui.label(RichText::new("No agents in this worktree").size(18.0).color(FG));
                    ui.add_space(4.0);
                    ui.label(RichText::new("Start one to begin working on this branch.").color(MUTED));
                    ui.add_space(16.0);
                    let row_w: f32 = self.cfg.agents.len() as f32 * 96.0;
                    ui.allocate_ui(egui::vec2(row_w.min(ui.available_width()), 36.0), |ui| {
                        ui.horizontal_wrapped(|ui| {
                            for (i, a) in self.cfg.agents.iter().enumerate() {
                                let text = RichText::new(a.name.as_str()).size(14.0);
                                let btn = if i == 0 {
                                    egui::Button::new(text.color(Color32::BLACK).strong()).fill(FG)
                                } else {
                                    egui::Button::new(text)
                                };
                                if ui.add(btn.min_size(egui::vec2(84.0, 32.0))).clicked() {
                                    actions.push(Action::NewTerm { wt: wt.clone(), preset: Some(i), prompt: None });
                                }
                            }
                        });
                    });
                    ui.add_space(20.0);
                    ui.label(RichText::new("Ctrl/Cmd+Shift+T: shell · Ctrl/Cmd+Shift+N: new worktree").small().color(MUTED));
                });
                return;
            }
            egui::Frame::none().fill(BG).inner_margin(egui::Margin::symmetric(8.0, 4.0)).show(ui, |ui| {
                ui.horizontal(|ui| {
                    for (id, title, st, att) in &ids {
                        draw_dot(ui, match st {
                            Status::Working => Dot::Working,
                            _ if *att => Dot::Attention,
                            Status::Idle => Dot::Idle,
                            Status::Exited => Dot::Off,
                        });
                        if ui.selectable_label(Some(*id) == active, title.as_str()).clicked() {
                            actions.push(Action::Activate(wt.clone(), *id));
                        }
                        if ui.small_button("×").on_hover_text("Close (Ctrl/Cmd+Shift+W)").clicked() {
                            actions.push(Action::CloseTerm(*id));
                        }
                        ui.add_space(6.0);
                    }
                });
            });

            let focus_now = std::mem::take(&mut self.focus_term);
            if let Some(t) = self.terms.iter_mut().find(|t| Some(t.id) == active) {
                t.ui(ui, font_size, focus_now);
                self.grid = t.grid();
            }
        });

        // ---- dialogs ----
        if open_add {
            self.add_repo = Some(String::new());
        }
        if open_settings {
            self.settings = Some(self.cfg.clone());
        }
        self.add_repo_dialog(ctx);
        self.new_wt_dialog(ctx);
        self.remove_wt_dialog(ctx);
        self.settings_dialog(ctx);

        if let Some((msg, at, err)) = &self.toast {
            if now.saturating_sub(*at) > 5_000 {
                self.toast = None;
            } else {
                let (msg, err) = (msg.clone(), *err);
                egui::Area::new(egui::Id::new("toast")).anchor(egui::Align2::CENTER_BOTTOM, [0.0, -18.0]).show(ctx, |ui| {
                    egui::Frame::popup(ui.style()).show(ui, |ui| {
                        ui.label(RichText::new(if err { format!("Error: {msg}") } else { msg }).color(FG));
                    });
                });
            }
        }

        self.apply(ctx, actions);
        let any_working = self.terms.iter().any(|t| t.status() == Status::Working);
        // Output already triggers repaints. While an agent works we need one more frame to notice it
        // went idle; otherwise only a slow fallback (worktree list refresh, exits on Windows).
        ctx.request_repaint_after(std::time::Duration::from_millis(if any_working { 600 } else { 10_000 }));
    }
}

// ---- dialogs ------------------------------------------------------------------------------

impl App {
    fn add_repo_dialog(&mut self, ctx: &egui::Context) {
        let Some(path) = &mut self.add_repo else { return };
        let mut open = true;
        let mut submit = false;
        egui::Window::new("Add repository").open(&mut open).collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
            ui.label("Path to a git repository:");
            let r = ui.add(egui::TextEdit::singleline(path).hint_text("~/code/my-project").desired_width(420.0));
            r.request_focus();
            if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                submit = true;
            }
            if ui.button("Add").clicked() {
                submit = true;
            }
        });
        if submit {
            let p = expand_tilde(path.trim());
            match git::git(&p, &["rev-parse", "--show-toplevel"]) {
                Ok(top) => {
                    let top = PathBuf::from(top.trim());
                    if !self.cfg.repos.iter().any(|r| r.path == top) {
                        self.cfg.repos.push(RepoCfg { path: top.clone() });
                        self.cfg.save();
                    }
                    git::list_worktrees(top, self.tx.clone(), ctx.clone());
                    self.add_repo = None;
                }
                Err(e) => self.toast(format!("Not a git repository: {e}"), true),
            }
        } else if !open {
            self.add_repo = None;
        }
    }

    fn new_wt_dialog(&mut self, ctx: &egui::Context) {
        let Some(d) = &mut self.new_wt else { return };
        let mut open = true;
        let mut create = false;
        let repo_name = d.repo.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
        let dest = self.cfg.workspace_dir.join(&repo_name).join(git::sanitize_branch(&d.branch));
        egui::Window::new(format!("New worktree — {repo_name}")).open(&mut open).collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
            egui::Grid::new("nwt").num_columns(2).spacing([10.0, 8.0]).show(ui, |ui| {
                ui.label("Branch");
                let r = ui.add(egui::TextEdit::singleline(&mut d.branch).hint_text("feature/login-page").desired_width(360.0));
                if d.branch.is_empty() && !r.has_focus() {
                    r.request_focus();
                }
                ui.end_row();
                ui.label("Base");
                ui.add(egui::TextEdit::singleline(&mut d.base).hint_text("HEAD").desired_width(360.0));
                ui.end_row();
                ui.label("Agent");
                let name = d.agent.and_then(|i| self.cfg.agents.get(i)).map(|a| a.name.clone()).unwrap_or_else(|| "None".into());
                egui::ComboBox::from_id_salt("agent").selected_text(name).show_ui(ui, |ui| {
                    ui.selectable_value(&mut d.agent, None, "None");
                    for (i, a) in self.cfg.agents.iter().enumerate() {
                        ui.selectable_value(&mut d.agent, Some(i), a.name.as_str());
                    }
                });
                ui.end_row();
                ui.label("Task");
                ui.add(egui::TextEdit::multiline(&mut d.prompt).hint_text("Optional: what should the agent do?").desired_rows(4).desired_width(360.0));
                ui.end_row();
            });
            ui.label(RichText::new(format!("Location: {}", pretty_path(&dest))).small().color(MUTED));
            ui.add_space(6.0);
            let ok = !d.branch.trim().is_empty();
            if ui.add_enabled(ok, egui::Button::new("Create worktree")).clicked() {
                create = true;
            }
        });
        if create {
            let d = self.new_wt.take().unwrap();
            let launch = d.agent.map(|a| (a, d.prompt.clone()));
            git::create_worktree(
                git::CreateReq { repo: d.repo, branch: d.branch.trim().to_string(), base: d.base, dest, launch },
                self.tx.clone(),
                ctx.clone(),
            );
        } else if !open {
            self.new_wt = None;
        }
    }

    fn remove_wt_dialog(&mut self, ctx: &egui::Context) {
        let Some(d) = &mut self.remove_wt else { return };
        let mut open = true;
        let mut confirm = false;
        let running = self.terms.iter().filter(|t| t.wt == d.path).count();
        egui::Window::new("Remove worktree").open(&mut open).collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
            ui.label(format!("Remove {} ?", d.path.display()));
            if running > 0 {
                ui.label(RichText::new(format!("{running} terminal(s) in it will be closed.")).color(FG).strong());
            }
            ui.checkbox(&mut d.force, "Force (discard uncommitted changes)");
            if !d.branch.is_empty() && d.branch != "(detached)" {
                ui.checkbox(&mut d.delete_branch, format!("Also delete branch '{}'", d.branch));
            }
            ui.add_space(6.0);
            if ui.button(RichText::new("Remove").strong()).clicked() {
                confirm = true;
            }
        });
        if confirm {
            let d = self.remove_wt.take().unwrap();
            let ids: Vec<u64> = self.terms.iter().filter(|t| t.wt == d.path).map(|t| t.id).collect();
            for id in ids {
                self.close_term(id);
            }
            let branch = d.delete_branch.then_some(d.branch);
            git::remove_worktree(d.repo, d.path, d.force, branch, self.tx.clone(), ctx.clone());
        } else if !open {
            self.remove_wt = None;
        }
    }

    fn settings_dialog(&mut self, ctx: &egui::Context) {
        let Some(s) = &mut self.settings else { return };
        let mut open = true;
        let mut save = false;
        egui::Window::new("Settings").open(&mut open).collapsible(false).default_width(620.0).show(ctx, |ui| {
            egui::Grid::new("settings").num_columns(2).spacing([10.0, 8.0]).show(ui, |ui| {
                ui.label("Shell");
                ui.add(egui::TextEdit::singleline(&mut s.shell).hint_text(if cfg!(windows) { "powershell.exe" } else { "$SHELL" }));
                ui.end_row();
                ui.label("Font size");
                ui.add(egui::Slider::new(&mut s.font_size, 9.0..=24.0));
                ui.end_row();
                ui.label("Worktrees folder");
                let mut w = s.workspace_dir.display().to_string();
                if ui.text_edit_singleline(&mut w).changed() {
                    s.workspace_dir = expand_tilde(&w);
                }
                ui.end_row();
                ui.label("Editor command");
                ui.text_edit_singleline(&mut s.editor);
                ui.end_row();
                ui.label("Scrollback lines");
                ui.add(egui::DragValue::new(&mut s.scrollback).range(500..=200_000));
                ui.end_row();
                ui.label("Notify");
                ui.checkbox(&mut s.notify, "Flash the window when an agent finishes in the background");
                ui.end_row();
            });
            ui.separator();
            ui.label(RichText::new("Agents").strong());
            ui.label(RichText::new("Command runs in the worktree. Template is used when a task is given; {prompt} is replaced with the quoted task.").small().color(MUTED));
            let mut remove = None;
            egui::Grid::new("agents").num_columns(4).spacing([8.0, 6.0]).show(ui, |ui| {
                ui.label(RichText::new("Name").small());
                ui.label(RichText::new("Command").small());
                ui.label(RichText::new("Template with task").small());
                ui.end_row();
                for (i, a) in s.agents.iter_mut().enumerate() {
                    ui.add(egui::TextEdit::singleline(&mut a.name).desired_width(90.0));
                    ui.add(egui::TextEdit::singleline(&mut a.command).desired_width(170.0));
                    ui.add(egui::TextEdit::singleline(&mut a.prompt_template).desired_width(220.0));
                    if ui.small_button("×").clicked() {
                        remove = Some(i);
                    }
                    ui.end_row();
                }
            });
            if let Some(i) = remove {
                s.agents.remove(i);
            }
            if ui.button("+ Add agent").clicked() {
                s.agents.push(config::AgentPreset { name: "Agent".into(), command: String::new(), prompt_template: String::new() });
            }
            ui.separator();
            ui.horizontal(|ui| {
                if ui.button("Save").clicked() {
                    save = true;
                }
                if ui.button("Reset to defaults").clicked() {
                    let repos = std::mem::take(&mut s.repos);
                    *s = Config { repos, ..Config::default() };
                }
            });
        });
        if save {
            let mut s = self.settings.take().unwrap();
            s.repos = self.cfg.repos.clone(); // repos may have changed while the dialog was open
            self.cfg = s;
            self.cfg.save();
        } else if !open {
            self.settings = None;
        }
    }
}

// ---- helpers ------------------------------------------------------------------------------

/// Show paths under the home directory as ~/...
fn pretty_path(p: &Path) -> String {
    match dirs::home_dir().and_then(|h| p.strip_prefix(h).ok().map(Path::to_path_buf)) {
        Some(rest) if rest.as_os_str().is_empty() => "~".into(),
        Some(rest) => format!("~{}{}", std::path::MAIN_SEPARATOR, rest.display()),
        None => p.display().to_string(),
    }
}

fn expand_tilde(p: &str) -> PathBuf {
    match p.strip_prefix("~") {
        Some(rest) => dirs::home_dir().unwrap_or_default().join(rest.trim_start_matches(['/', '\\'])),
        None => PathBuf::from(p),
    }
}

fn open_with(cmd: &str, path: &Path) {
    let mut parts = cmd.split_whitespace();
    let Some(prog) = parts.next() else { return };
    let args: Vec<&str> = parts.collect();
    let mut c = if cfg!(windows) {
        // so `code` resolves to code.cmd
        let mut c = std::process::Command::new("cmd");
        c.arg("/C").arg(prog);
        c
    } else {
        std::process::Command::new(prog)
    };
    let _ = c.args(args).arg(path).spawn();
}

fn open_folder(path: &Path) {
    let opener = if cfg!(target_os = "macos") {
        "open"
    } else if cfg!(windows) {
        "explorer"
    } else {
        "xdg-open"
    };
    let _ = std::process::Command::new(opener).arg(path).spawn();
}

/// Small disclosure triangle: pointing down when open, right when collapsed.
fn chevron(p: &egui::Painter, c: egui::Pos2, open: bool, color: Color32) {
    let s = 3.5;
    let pts = if open {
        vec![c + egui::vec2(-s, -s * 0.6), c + egui::vec2(s, -s * 0.6), c + egui::vec2(0.0, s * 0.8)]
    } else {
        vec![c + egui::vec2(-s * 0.6, -s), c + egui::vec2(s * 0.8, 0.0), c + egui::vec2(-s * 0.6, s)]
    };
    p.add(egui::Shape::convex_polygon(pts, color, egui::Stroke::NONE));
}

fn style(ctx: &egui::Context) {
    let mut v = egui::Visuals::dark();
    v.override_text_color = None;
    v.panel_fill = BG;
    v.window_fill = SURFACE;
    v.faint_bg_color = SURFACE;
    v.extreme_bg_color = Color32::from_rgb(0x00, 0x00, 0x00);
    v.window_stroke = egui::Stroke::new(1.0_f32, LINE);
    v.window_shadow = egui::epaint::Shadow { offset: egui::vec2(0.0, 8.0), blur: 24.0, spread: 0.0, color: Color32::from_black_alpha(90) };
    v.popup_shadow = egui::epaint::Shadow { offset: egui::vec2(0.0, 4.0), blur: 12.0, spread: 0.0, color: Color32::from_black_alpha(80) };
    v.window_rounding = egui::Rounding::same(10.0);
    v.menu_rounding = egui::Rounding::same(8.0);
    v.selection.bg_fill = LINE;
    v.selection.stroke = egui::Stroke::new(1.0_f32, FG);
    v.hyperlink_color = FG;
    v.text_cursor.stroke = egui::Stroke::new(2.0_f32, FG);

    // flat widgets: no borders, quiet fills, a slightly brighter hover
    let w = &mut v.widgets;
    w.noninteractive.bg_stroke = egui::Stroke::new(1.0_f32, LINE);
    w.noninteractive.fg_stroke = egui::Stroke::new(1.0_f32, MUTED);
    w.inactive.bg_fill = SURFACE;
    w.inactive.weak_bg_fill = SURFACE;
    w.inactive.bg_stroke = egui::Stroke::NONE;
    w.inactive.fg_stroke = egui::Stroke::new(1.0_f32, Color32::from_rgb(0xd4, 0xd4, 0xd4));
    w.hovered.bg_fill = Color32::from_rgb(0x26, 0x26, 0x26);
    w.hovered.weak_bg_fill = Color32::from_rgb(0x26, 0x26, 0x26);
    w.hovered.bg_stroke = egui::Stroke::NONE;
    w.hovered.fg_stroke = egui::Stroke::new(1.0_f32, FG);
    w.hovered.expansion = 0.0;
    w.active.bg_fill = DIM;
    w.active.weak_bg_fill = DIM;
    w.active.bg_stroke = egui::Stroke::NONE;
    w.active.fg_stroke = egui::Stroke::new(1.0_f32, FG);
    w.active.expansion = 0.0;
    w.open.weak_bg_fill = SURFACE;
    w.open.bg_stroke = egui::Stroke::NONE;
    for s in [&mut w.noninteractive, &mut w.inactive, &mut w.hovered, &mut w.active, &mut w.open] {
        s.rounding = egui::Rounding::same(6.0);
    }
    ctx.set_visuals(v);
    ctx.style_mut(|s| {
        s.spacing.item_spacing = egui::vec2(8.0, 6.0);
        s.spacing.button_padding = egui::vec2(10.0, 5.0);
        s.spacing.menu_margin = egui::Margin::same(6.0);
        s.spacing.window_margin = egui::Margin::same(16.0);
        s.interaction.selectable_labels = false;
    });
}

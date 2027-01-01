//! App state and behaviour: agents, attention, notifications, pausing/resuming, sessions,
//! and the `jetboost ctl` commands. Drawing lives in views.rs.

use crate::browser::{self, Browser};
use crate::config::{shell_quote, Config, RepoCfg};
use crate::git::{self, FileChange, GitMsg, Worktree};
use crate::github::{self, GhRepo};
use crate::resume::{self, Which};
use crate::session::{SavedAgent, Session};
use crate::term::{now_ms, Attention, Kind, SpawnSpec, Status, Terminal};
use crate::{ctl, head, notify, procs, update, views};
use eframe::egui::{self, Key, Modifiers};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum View {
    Worktree,
    Board,
    Head,
    Settings,
    AddProject,
}

/// An agent whose terminal was closed to save resources; reopens with its conversation.
pub struct Paused {
    pub id: u64,
    pub wt: PathBuf,
    pub preset: Option<String>,
    pub title: String,
    /// the chat to reopen, if known
    pub chat: Option<String>,
}

pub struct NewWt {
    pub repo: PathBuf,
    pub branch: String,
    pub base: String,
    pub agent: Option<String>,
    pub prompt: String,
    pub branches: git::Branches,
}

impl NewWt {
    pub fn new(repo: PathBuf, agent: Option<String>) -> Self {
        let branches = git::branches(&repo);
        Self { repo, branch: String::new(), base: String::new(), agent, prompt: String::new(), branches }
    }

    /// Switch the dialog to another project, keeping the agent and task.
    pub fn set_repo(&mut self, repo: PathBuf) {
        self.branches = git::branches(&repo);
        self.repo = repo;
        self.base.clear();
    }
}

pub struct RemoveWt {
    pub repo: PathBuf,
    pub path: PathBuf,
    pub branch: String,
    pub force: bool,
    pub delete_branch: bool,
}

pub enum Action {
    Select(PathBuf, PathBuf),
    Show(View),
    NewTerm { wt: PathBuf, preset: Option<String>, prompt: Option<String> },
    CloseTerm(u64),
    Activate(PathBuf, u64),
    Resume(u64),
    TogglePin(u64),
    NewWtDialog(PathBuf),
    RemoveWtDialog(PathBuf, Worktree),
    RemoveRepoDialog(PathBuf),
    RemoveRepo(PathBuf),
    /// Move a project to this position in the list (counted before it is taken out).
    MoveRepo(PathBuf, usize),
    /// Go to a tour step, or end the tour with None.
    Tour(Option<usize>),
    Refresh(PathBuf),
    OpenEditor(PathBuf),
    OpenFolder(PathBuf),
    ShowDiff(String, bool),
    ToggleCollapse(PathBuf),
    AddFolder(String),
    CreateProject(String),
    Clone(String),
    LoadRepos,
    RestartHead,
    Star(bool),
    Update(UpdateChoice),
    Pick(PickTarget),
    /// Open the browser, at an address unless it's empty.
    Browse(String),
    /// Restart into the version a package manager installed, or not now.
    Restart(bool),
}

pub struct App {
    pub cfg: Config,
    pub tx: Sender<GitMsg>,
    rx: Receiver<GitMsg>,
    ctl_rx: Receiver<ctl::Request>,
    pub view: View,
    pub worktrees: HashMap<PathBuf, Vec<Worktree>>,
    pub collapsed: HashSet<PathBuf>,
    pub selected: Option<(PathBuf, PathBuf)>,
    pub terms: Vec<Terminal>,
    pub paused: Vec<Paused>,
    pub pinned: Vec<u64>,
    pub active: HashMap<PathBuf, u64>,
    next_id: u64,
    /// terminal to give keyboard focus to on the next frame
    pub focus: Option<u64>,
    pub grid: (u16, u16),

    pub show_changes: bool,
    pub status: HashMap<PathBuf, (String, Vec<FileChange>)>,
    watched: Arc<Mutex<Option<PathBuf>>>,
    last_list: u64,
    pub diff: Option<(PathBuf, String, String)>,

    pub new_wt: Option<NewWt>,
    pub remove_wt: Option<RemoveWt>,
    /// Project waiting for "Remove from Jetboost?" confirmation.
    pub remove_repo: Option<PathBuf>,
    pub toast: Option<(String, u64, bool)>,
    title: String,
    pub window_focused: bool,

    /// installed harnesses; None while detecting
    pub harnesses: Option<Vec<String>>,
    pub head_id: Option<u64>,

    pub add_path: String,
    pub new_name: String,
    pub repos: Option<Result<Vec<GhRepo>, String>>,
    pub repos_loading: bool,
    pub repo_filter: String,
    pub cloning: HashSet<String>,
    pub ask_star: bool,
    /// The current step of the guided tour, while it is showing.
    pub tour: Option<usize>,
    /// A folder dialog is open.
    pub picking: bool,
    /// A newer release we're offering, and whether it's being installed.
    pub update_offer: Option<update::Release>,
    pub updating: bool,
    last_update_check: Option<u64>,
    /// the program to switch to as soon as nothing is in the middle of something
    restart_into: Option<PathBuf>,
    /// a package manager has installed a new version (Some(false) = the user said not now)
    pub restart_offer: Option<bool>,
    /// Windows: an installer to run once Jetboost is closed
    setup_on_exit: Option<PathBuf>,

    /// the note-taking browser, while its window is open
    pub browser: Option<Browser>,
    /// lines to type to agents as soon as they can take them
    outbox: Vec<(u64, String)>,

    waiters: Vec<(Sender<String>, u64)>,
    /// attention events nobody has `ctl wait`ed for yet (oldest first)
    unreported: std::collections::VecDeque<String>,
    pause_checking: HashSet<u64>,
    last_pause_scan: u64,
    chats: Arc<Mutex<resume::Watch>>,
    last_chat_scan: u64,
}

impl App {
    pub fn new(cc: &eframe::CreationContext) -> Self {
        views::style(&cc.egui_ctx);
        let ctx = cc.egui_ctx.clone();
        let cfg = Config::load();
        let (tx, rx) = channel();
        let (ctl_tx, ctl_rx) = channel();
        if let Err(e) = ctl::serve(ctl_tx, ctx.clone()) {
            eprintln!("jetboost: control channel unavailable: {e}");
        }
        let mut app = Self {
            cfg,
            tx,
            rx,
            ctl_rx,
            view: View::Worktree,
            worktrees: HashMap::new(),
            collapsed: HashSet::new(),
            selected: None,
            terms: vec![],
            paused: vec![],
            pinned: vec![],
            active: HashMap::new(),
            next_id: 1,
            focus: None,
            grid: (32, 110),
            show_changes: true,
            status: HashMap::new(),
            watched: Arc::new(Mutex::new(None)),
            last_list: 0,
            diff: None,
            new_wt: None,
            remove_wt: None,
            remove_repo: None,
            toast: None,
            title: String::new(),
            window_focused: true,
            harnesses: None,
            head_id: None,
            add_path: String::new(),
            new_name: String::new(),
            repos: github::cached_repos().map(Ok),
            repos_loading: false,
            repo_filter: String::new(),
            cloning: HashSet::new(),
            ask_star: false,
            tour: None,
            picking: false,
            update_offer: None,
            updating: false,
            last_update_check: None,
            restart_into: None,
            restart_offer: None,
            setup_on_exit: None,
            browser: None,
            outbox: vec![],
            waiters: vec![],
            unreported: Default::default(),
            pause_checking: HashSet::new(),
            last_pause_scan: 0,
            chats: Default::default(),
            last_chat_scan: 0,
        };

        // last session's agents come back paused; they reopen when their worktree is opened
        let mut session = Session::load();
        if let Some(h) = crate::handover::take() {
            session.agents.clear();
            app.adopt(h, &ctx);
        }
        for a in session.agents {
            // sessions from before 0.1.5 also saved plain shells; those don't come back as agents
            if !a.preset.as_deref().and_then(|n| app.cfg.agent(n)).is_some_and(|p| !p.command.trim().is_empty()) {
                continue;
            }
            let id = app.new_id();
            if a.pinned {
                app.pinned.push(id);
            }
            app.active.insert(a.wt.clone(), id);
            app.paused.push(Paused { id, wt: a.wt, preset: a.preset, title: a.title, chat: a.chat });
        }
        let mut selected = session.selected.filter(|(r, _)| app.cfg.repos.iter().any(|x| x.path == *r));

        // `jetboost <path>` opens (and remembers) that project, like `code .`
        if let Some(arg) = std::env::args().nth(1) {
            if let Some((repo, wt)) = resolve_project(&views::expand_tilde(&arg)) {
                if !app.cfg.repos.iter().any(|r| r.path == repo) {
                    app.cfg.repos.push(RepoCfg { path: repo.clone() });
                    app.cfg.save();
                }
                selected = Some((repo, wt));
            }
        }
        if let Some((repo, wt)) = selected {
            app.select(&ctx, repo, wt);
        } else if app.cfg.repos.is_empty() {
            app.view = View::AddProject;
        }
        if !app.cfg.tour_done {
            app.tour = Some(0); // first run: show the tour once
        }

        app.refresh_all(&ctx);
        git::watch_status(app.watched.clone(), app.tx.clone(), ctx.clone());
        {
            let (tx, ctx, shell) = (app.tx.clone(), ctx.clone(), app.cfg.shell());
            std::thread::spawn(move || {
                let _ = tx.send(GitMsg::Harnesses(head::detect(&shell)));
                ctx.request_repaint();
            });
        }
        update::cleanup();
        // fetch the repo list now, so "Add a project" has it ready
        app.load_repos(&ctx);
        if !app.cfg.star_asked {
            github::check_star(app.tx.clone(), ctx);
        }
        app
    }

    fn new_id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    fn refresh_all(&mut self, ctx: &egui::Context) {
        self.last_list = now_ms();
        for r in &self.cfg.repos {
            git::list_worktrees(r.path.clone(), self.tx.clone(), ctx.clone());
        }
    }

    pub fn toast(&mut self, msg: impl Into<String>, error: bool) {
        self.toast = Some((msg.into(), now_ms(), error));
    }

    /// (project name, branch) for a worktree path.
    pub fn label_for(&self, wt: &Path) -> (String, String) {
        for (repo, list) in &self.worktrees {
            if let Some(w) = list.iter().find(|w| w.path == wt) {
                let name = repo.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
                return (name, w.branch.clone());
            }
        }
        let name = wt.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        (name, String::new())
    }

    // ---- agents ----------------------------------------------------------------------------

    /// Start a terminal. `paused`: reopen this agent, in the chat it was in.
    pub fn spawn_term(
        &mut self,
        ctx: &egui::Context,
        wt: PathBuf,
        preset: Option<String>,
        prompt: Option<String>,
        paused: Option<Paused>,
    ) -> Option<u64> {
        let p = preset.as_deref().and_then(|n| self.cfg.agent(n)).cloned();
        let kind = if p.as_ref().is_some_and(|p| !p.command.trim().is_empty()) { Kind::Agent } else { Kind::Shell };
        let mut chat = None;
        let command = p.as_ref().and_then(|p| {
            if let Some(a) = paused.as_ref().filter(|_| !p.resume_command.trim().is_empty()) {
                let which = self.which_chat(a, &p.command);
                if let Which::Chat(c) = which {
                    chat = Some(c.to_string());
                }
                return Some(resume::command(&p.resume_command, &p.command, &wt, which));
            }
            match prompt.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                Some(pr) if !p.prompt_template.trim().is_empty() => Some(p.prompt_template.replace("{prompt}", &shell_quote(pr))),
                _ => Some(p.command.clone()).filter(|c| !c.trim().is_empty()),
            }
        });
        let name = preset.clone().unwrap_or_else(|| "Shell".into());
        let (id, title) = paused.map(|p| (p.id, p.title)).unwrap_or_else(|| {
            let same = self.terms.iter().filter(|t| t.wt == wt && t.title.starts_with(&name)).count()
                + self.paused.iter().filter(|t| t.wt == wt && t.title.starts_with(&name)).count();
            let title = if same == 0 { name.clone() } else { format!("{name} {}", same + 1) };
            (self.new_id(), title)
        });
        let spec = SpawnSpec {
            id,
            wt: wt.clone(),
            title,
            preset,
            kind,
            env: ctl_env(),
            shell: self.cfg.shell(),
            command,
            rows: self.grid.0,
            cols: self.grid.1,
            scrollback: self.cfg.scrollback,
        };
        match Terminal::spawn(spec, ctx.clone()) {
            Ok(mut t) => {
                t.chat = chat;
                self.terms.push(t);
                self.active.insert(wt, id);
                self.focus = Some(id);
                self.save_session();
                Some(id)
            }
            Err(e) => {
                self.toast(format!("Failed to start terminal: {e}"), true);
                None
            }
        }
    }

    /// The chat to reopen a paused agent in, never one that another agent has open.
    fn which_chat<'a>(&self, a: &'a Paused, command: &str) -> Which<'a> {
        let cli = resume::cli(command);
        let taken = a.chat.is_some() && self.terms.iter().any(|t| t.chat == a.chat && !t.is_exited());
        let shared = self
            .terms
            .iter()
            .filter(|t| t.kind == Kind::Agent && !t.is_exited())
            .map(|t| (t.id, &t.wt, &t.preset))
            .chain(self.paused.iter().map(|p| (p.id, &p.wt, &p.preset)))
            .filter(|(id, wt, _)| *id != a.id && **wt == a.wt)
            .any(|(_, _, preset)| preset.as_deref().and_then(|n| self.cfg.agent(n)).is_some_and(|p| resume::cli(&p.command) == cli));
        resume::which(a.chat.as_deref(), taken, shared)
    }

    /// Keep track of which chat each agent is in: it changes with `/clear` and `/resume`.
    fn track_chats(&mut self, ctx: &egui::Context) {
        let now = now_ms();
        if now.saturating_sub(self.last_chat_scan) < 3_000 {
            return;
        }
        self.last_chat_scan = now;
        let agents: Vec<(u64, u32)> =
            self.terms.iter().filter(|t| t.kind == Kind::Agent && !t.is_exited()).filter_map(|t| Some((t.id, t.pid()?))).collect();
        if agents.is_empty() {
            return;
        }
        let (watch, tx, ctx) = (self.chats.clone(), self.tx.clone(), ctx.clone());
        let known: HashMap<u64, Option<String>> = self.terms.iter().map(|t| (t.id, t.chat.clone())).collect();
        std::thread::spawn(move || {
            // skip this round if the last one is still going
            let Ok(mut watch) = watch.try_lock() else { return };
            let mut found = watch.scan(&agents);
            found.retain(|(id, chat)| known.get(id).is_some_and(|k| k.as_ref() != Some(chat)));
            if !found.is_empty() {
                let _ = tx.send(GitMsg::Chats(found));
                ctx.request_repaint();
            }
        });
    }

    /// Every terminal, running or paused, in any of a project's worktrees.
    pub fn project_term_ids(&self, repo: &Path) -> Vec<u64> {
        let mut wts: Vec<PathBuf> = self.worktrees.get(repo).map(|v| v.iter().map(|w| w.path.clone()).collect()).unwrap_or_default();
        wts.push(repo.to_path_buf());
        self.terms
            .iter()
            .filter(|t| t.kind != Kind::Head && wts.contains(&t.wt))
            .map(|t| t.id)
            .chain(self.paused.iter().filter(|p| wts.contains(&p.wt)).map(|p| p.id))
            .collect()
    }

    pub fn close_term(&mut self, id: u64) {
        let wt = if let Some(i) = self.terms.iter().position(|t| t.id == id) {
            let mut t = self.terms.remove(i);
            t.kill();
            Some(t.wt.clone())
        } else if let Some(i) = self.paused.iter().position(|p| p.id == id) {
            Some(self.paused.remove(i).wt)
        } else {
            None
        };
        self.pinned.retain(|p| *p != id);
        if self.head_id == Some(id) {
            self.head_id = None;
        }
        if let Some(wt) = wt {
            if self.active.get(&wt) == Some(&id) {
                let next = self.terms.iter().filter(|x| x.wt == wt).map(|t| t.id).chain(self.paused.iter().filter(|p| p.wt == wt).map(|p| p.id)).last();
                match next {
                    Some(n) => self.active.insert(wt, n),
                    None => self.active.remove(&wt),
                };
            }
        }
        self.save_session();
    }

    fn pause_term(&mut self, id: u64) {
        if let Some(i) = self.terms.iter().position(|t| t.id == id) {
            let mut t = self.terms.remove(i);
            t.kill();
            self.paused.push(Paused { id, wt: t.wt.clone(), preset: t.preset.clone(), title: t.title.clone(), chat: t.chat.clone() });
            self.save_session();
        }
    }

    pub fn resume(&mut self, ctx: &egui::Context, id: u64) -> bool {
        let Some(i) = self.paused.iter().position(|p| p.id == id) else { return false };
        let p = self.paused.remove(i);
        self.spawn_term(ctx, p.wt.clone(), p.preset.clone(), None, Some(p)).is_some()
    }

    fn select(&mut self, ctx: &egui::Context, repo: PathBuf, wt: PathBuf) {
        if self.selected.as_ref().map(|s| &s.1) != Some(&wt) {
            self.diff = None;
        }
        // reopening a project reopens its paused agents, like they never left
        let ids: Vec<u64> = self.paused.iter().filter(|p| p.wt == wt).map(|p| p.id).collect();
        let active = self.active.get(&wt).copied();
        for id in ids {
            self.resume(ctx, id);
        }
        if let Some(a) = active {
            self.active.insert(wt.clone(), a);
        }
        self.selected = Some((repo, wt));
        self.view = View::Worktree;
        self.focus = self.selected.as_ref().and_then(|(_, w)| self.active.get(w)).copied();
        self.save_session();
    }

    pub fn save_session(&self) {
        let mut agents: Vec<SavedAgent> = self
            .terms
            .iter()
            .filter(|t| t.kind == Kind::Agent && !t.is_exited()) // shells aren't agents: they aren't brought back
            .map(|t| SavedAgent { wt: t.wt.clone(), preset: t.preset.clone(), title: t.title.clone(), chat: t.chat.clone(), pinned: self.pinned.contains(&t.id) })
            .collect();
        agents.extend(self.paused.iter().map(|p| SavedAgent {
            wt: p.wt.clone(),
            preset: p.preset.clone(),
            title: p.title.clone(),
            chat: p.chat.clone(),
            pinned: self.pinned.contains(&p.id),
        }));
        Session { agents, selected: self.selected.clone() }.save();
    }

    pub fn head_harness(&self) -> Option<String> {
        let found = self.harnesses.as_ref()?;
        if self.cfg.head_harness != "auto" {
            return Some(self.cfg.head_harness.clone());
        }
        found.first().cloned()
    }

    /// Refresh the GitHub repo list in the background (the cached list stays on screen meanwhile).
    pub fn load_repos(&mut self, ctx: &egui::Context) {
        if !self.repos_loading {
            self.repos_loading = true;
            github::list_repos_async(self.tx.clone(), ctx.clone());
        }
    }

    pub fn ensure_head(&mut self, ctx: &egui::Context) {
        if self.head_id.is_some_and(|id| self.terms.iter().any(|t| t.id == id)) {
            return;
        }
        let Some(harness) = self.head_harness() else { return };
        let dir = head::prepare(&self.cfg.projects_dir);
        let marker = dir.join(".started");
        let resume = head::resume_command(&harness);
        let command =
            if marker.exists() && !resume.is_empty() { resume::command(resume, &harness, &dir, Which::Latest) } else { harness.clone() };
        let _ = std::fs::write(&marker, "");
        let id = self.new_id();
        let spec = SpawnSpec {
            id,
            wt: dir,
            title: format!("Head agent · {}", head::display_name(&harness)),
            preset: None,
            kind: Kind::Head,
            env: ctl_env(),
            shell: self.cfg.shell(),
            command: Some(command),
            rows: self.grid.0,
            cols: self.grid.1,
            scrollback: self.cfg.scrollback,
        };
        match Terminal::spawn(spec, ctx.clone()) {
            Ok(t) => {
                self.terms.push(t);
                self.head_id = Some(id);
                self.focus = Some(id);
            }
            Err(e) => self.toast(format!("Could not start the head agent: {e}"), true),
        }
    }

    pub fn wt_dot(&self, wt: &Path) -> views::Dot {
        // plain shells aren't agents: they don't colour the worktree's dot
        let ts: Vec<&Terminal> = self.terms.iter().filter(|t| t.wt == wt && t.kind != Kind::Shell).collect();
        if ts.iter().any(|t| t.status() == Status::Working) {
            views::Dot::Working
        } else if ts.iter().any(|t| t.attention.is_some()) {
            views::Dot::Attention
        } else if ts.iter().any(|t| t.status() == Status::Idle) {
            views::Dot::Idle
        } else {
            views::Dot::Off
        }
    }

    pub fn term_dot(&self, id: u64) -> views::Dot {
        match self.terms.iter().find(|t| t.id == id) {
            Some(t) if t.status() == Status::Working => views::Dot::Working,
            Some(t) if t.attention.is_some() => views::Dot::Attention,
            Some(t) if t.status() == Status::Idle => views::Dot::Idle,
            _ => views::Dot::Off,
        }
    }

    fn state_word(&self, t: &Terminal) -> &'static str {
        match t.status() {
            Status::Exited => "exited",
            Status::Working => "working",
            Status::Idle if t.asking => "needs-input",
            Status::Idle if t.attention == Some(Attention::Done) => "done",
            Status::Idle => "idle",
        }
    }

    /// Terminals currently on screen.
    fn visible(&self) -> HashSet<u64> {
        match self.view {
            View::Worktree => self.selected.as_ref().and_then(|(_, w)| self.active.get(w)).copied().into_iter().collect(),
            View::Board => self.pinned.iter().copied().collect(),
            View::Head => self.head_id.into_iter().collect(),
            _ => HashSet::new(),
        }
    }

    // ---- per-frame work --------------------------------------------------------------------

    fn handle_msgs(&mut self, ctx: &egui::Context) {
        let mut actions_after = Vec::new();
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
                GitMsg::Created { repo, path, launch, reply } => {
                    git::list_worktrees(repo.clone(), self.tx.clone(), ctx.clone());
                    self.select(ctx, repo, path.clone());
                    self.toast(format!("Created worktree {}", views::pretty_path(&path)), false);
                    let id = launch.and_then(|(preset, prompt)| self.spawn_term(ctx, path.clone(), Some(preset), Some(prompt), None));
                    if let Some(r) = reply {
                        let _ = r.send(match id {
                            Some(id) => format!("started {id} in {}", path.display()),
                            None => format!("created {}", path.display()),
                        });
                    }
                }
                GitMsg::Removed { repo, path } => {
                    git::list_worktrees(repo, self.tx.clone(), ctx.clone());
                    if self.selected.as_ref().is_some_and(|(_, w)| *w == path) {
                        self.selected = None;
                    }
                    self.toast("Worktree removed", false);
                }
                GitMsg::ProjectAdded { path, reply } => {
                    let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
                    self.cloning.retain(|c| !c.ends_with(&format!("/{name}")));
                    if !self.cfg.repos.iter().any(|r| r.path == path) {
                        self.cfg.repos.push(RepoCfg { path: path.clone() });
                        self.cfg.save();
                    }
                    git::list_worktrees(path.clone(), self.tx.clone(), ctx.clone());
                    if let Some(r) = reply {
                        let _ = r.send(format!("added {}", path.display()));
                    } else {
                        self.select(ctx, path.clone(), path.clone());
                    }
                    self.toast(format!("Added {name}"), false);
                }
                GitMsg::Repos(r) => {
                    self.repos_loading = false;
                    // a failed refresh keeps the list we already have
                    if r.is_ok() || !matches!(self.repos, Some(Ok(_))) {
                        self.repos = Some(r);
                    }
                }
                GitMsg::Harnesses(h) => self.harnesses = Some(h),
                GitMsg::Chats(found) => {
                    for (id, chat) in found {
                        if let Some(t) = self.terms.iter_mut().find(|t| t.id == id) {
                            t.chat = Some(chat);
                        }
                    }
                    self.save_session();
                }
                GitMsg::PauseCheck { id, busy } => {
                    self.pause_checking.remove(&id);
                    let still_idle = self
                        .terms
                        .iter()
                        .find(|t| t.id == id)
                        .is_some_and(|t| t.status() == Status::Idle && t.idle_ms() >= self.pause_after_ms());
                    if !busy && still_idle && !self.visible().contains(&id) {
                        self.pause_term(id);
                    }
                }
                GitMsg::AskStar => self.ask_star = !self.cfg.star_asked,
                GitMsg::Picked { target, result } => {
                    self.picking = false;
                    match result {
                        Ok(Some(path)) => match target {
                            PickTarget::Project => actions_after.push(Action::AddFolder(path.to_string_lossy().to_string())),
                            PickTarget::ProjectsDir => {
                                self.cfg.projects_dir = path;
                                self.cfg.save();
                            }
                            PickTarget::WorktreesDir => {
                                self.cfg.workspace_dir = path;
                                self.cfg.save();
                            }
                        },
                        Ok(None) => {}
                        Err(e) => self.toast(e, true),
                    }
                }
                GitMsg::Update { result, manual } => match result {
                    Ok(Some(rel)) if manual || rel.version() != self.cfg.skipped_version => self.update_offer = Some(rel),
                    Ok(_) if manual => self.toast(format!("Jetboost {} is the latest version", update::current()), false),
                    Err(e) if manual => self.toast(format!("Couldn't check for updates: {e}"), true),
                    _ => {}
                },
                GitMsg::Updated(r) => {
                    self.updating = false;
                    match r {
                        Ok(update::Outcome::Restart(exe)) if cfg!(unix) => self.restart_into = Some(exe),
                        Ok(update::Outcome::Restart(exe)) => {
                            if self.anything_running() {
                                self.update_offer = None;
                                self.toast("Updated. The new version starts the next time you open Jetboost", false);
                            } else {
                                match update::launch(&exe) {
                                    Ok(()) => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
                                    Err(e) => self.toast(format!("Updated, but couldn't restart: {e}"), true),
                                }
                            }
                        }
                        Ok(update::Outcome::Setup { installer, exe }) => {
                            if self.anything_running() {
                                self.update_offer = None;
                                self.setup_on_exit = Some(installer);
                                self.toast("The update installs when you close Jetboost, so nothing you have running is stopped", false);
                            } else {
                                match update::run_setup(&installer, Some(&exe)) {
                                    Ok(()) => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
                                    Err(e) => self.toast(format!("Update failed: {e}"), true),
                                }
                            }
                        }
                        Ok(update::Outcome::HandedOff(msg)) => {
                            self.update_offer = None;
                            self.toast(msg, false);
                        }
                        Err(e) => self.toast(format!("Update failed: {e}"), true),
                    }
                }
                GitMsg::Browser(browser::Event::Send { agent, text }) => {
                    let r = self.send_notes(ctx, agent, &text);
                    if let Some(b) = &mut self.browser {
                        b.sent(r);
                    }
                }
                GitMsg::Browser(browser::Event::Closed) => {
                    if let Some(p) = self.browser.take().and_then(Browser::problem) {
                        self.toast(p, true);
                    }
                }
                GitMsg::Info(m) => self.toast(m, false),
                GitMsg::Error(e) => {
                    self.cloning.clear();
                    self.toast(e, true)
                }
            }
        }
        if !actions_after.is_empty() {
            self.apply(ctx, actions_after);
        }
    }

    // ---- restarting ------------------------------------------------------------------------

    /// Is there anything a plain restart would stop?
    fn anything_running(&self) -> bool {
        self.browser.is_some() || self.terms.iter().any(|t| !t.is_exited())
    }

    /// Take over from the Jetboost this one replaced.
    #[cfg_attr(not(unix), allow(unused_variables))]
    fn adopt(&mut self, h: crate::handover::State, ctx: &egui::Context) {
        #[cfg(unix)]
        {
            self.next_id = h.next_id.max(1);
            self.pinned = h.pinned;
            self.active = h.active.into_iter().collect();
            self.head_id = h.head_id;
            self.outbox = h.outbox;
            self.unreported = h.unreported.into();
            self.paused = h.paused.into_iter().map(|p| Paused { id: p.id, wt: p.wt, preset: p.preset, title: p.title, chat: p.chat }).collect();
            for t in h.terms {
                let (id, wt, preset, title, chat, agent) =
                    (t.id, t.wt.clone(), t.preset.clone(), t.title.clone(), t.chat.clone(), t.kind == "agent");
                match Terminal::adopt(t, self.cfg.scrollback, ctx.clone()) {
                    Ok(t) => {
                        self.grid = t.grid();
                        self.terms.push(t);
                    }
                    // couldn't be kept: an agent can still pick up its conversation
                    Err(_) if agent => self.paused.push(Paused { id, wt, preset, title, chat }),
                    Err(_) => {}
                }
            }
            if self.head_id.is_some_and(|id| !self.terms.iter().any(|t| t.id == id)) {
                self.head_id = None;
            }
            self.browser = h.browser.and_then(|b| Browser::adopt(b, self.tx.clone(), ctx.clone()));
        }
    }

    /// Switch to another copy of Jetboost, keeping every terminal and the browser open.
    /// Only returns if that didn't work.
    #[cfg(unix)]
    fn hand_over(&mut self, exe: &Path) -> String {
        self.save_session();
        // `ctl wait` calls can't move over: let them ask again
        if !self.waiters.is_empty() {
            for (w, _) in self.waiters.drain(..) {
                let _ = w.send("timeout".into());
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        let Some(held) = self.terms.iter().map(Terminal::hold).collect::<Option<Vec<_>>>() else {
            return "a terminal is too busy right now".into();
        };
        let Some(terms) = self.terms.iter().map(Terminal::state).collect::<Option<Vec<_>>>() else {
            return "a terminal can't be kept open".into();
        };
        let state = crate::handover::State {
            terms,
            paused: self
                .paused
                .iter()
                .map(|p| crate::handover::PausedState { id: p.id, wt: p.wt.clone(), preset: p.preset.clone(), title: p.title.clone(), chat: p.chat.clone() })
                .collect(),
            pinned: self.pinned.clone(),
            active: self.active.iter().map(|(w, id)| (w.clone(), *id)).collect(),
            selected: self.selected.clone(),
            head_id: self.head_id,
            next_id: self.next_id,
            outbox: self.outbox.clone(),
            unreported: self.unreported.iter().cloned().collect(),
            browser: self.browser.as_ref().map(Browser::state),
        };
        let error = crate::handover::replace_with(exe, &state);
        drop(held);
        error
    }

    /// Restart once no clone is running and no line is half typed.
    fn restart_when_ready(&mut self) {
        #[cfg(unix)]
        if self.cloning.is_empty() && !crate::term::typing() {
            if let Some(exe) = self.restart_into.take() {
                let e = self.hand_over(&exe);
                self.update_offer = None;
                self.toast(format!("Couldn't restart Jetboost: {e}. Nothing was stopped"), true);
            }
        }
    }

    // ---- browser ---------------------------------------------------------------------------

    pub fn browse(&mut self, ctx: &egui::Context, url: &str) -> Result<(), String> {
        match &mut self.browser {
            Some(b) => b.open(url),
            None => self.browser = Some(Browser::start(url, self.tx.clone(), ctx.clone())?),
        }
        Ok(())
    }

    /// Agents notes can be sent to: the one in front first, then the rest, then the head agent.
    fn note_agents(&self) -> Vec<(u64, String)> {
        let front = self.selected.as_ref().and_then(|(_, w)| self.active.get(w)).copied();
        let mut out: Vec<(u64, String)> = self
            .terms
            .iter()
            .filter(|t| t.kind == Kind::Agent && !t.is_exited())
            .map(|t| (t.id, &t.title, &t.wt))
            .chain(self.paused.iter().map(|p| (p.id, &p.title, &p.wt)))
            .map(|(id, title, wt)| {
                let (project, branch) = self.label_for(wt);
                (id, if branch.is_empty() { format!("{title} · {project}") } else { format!("{title} · {project} · {branch}") })
            })
            .collect();
        out.sort_by_key(|(id, _)| (Some(*id) != front, *id));
        out.extend(self.terms.iter().filter(|t| t.kind == Kind::Head && !t.is_exited()).map(|t| (t.id, t.title.clone())));
        out
    }

    /// Hand notes to an agent, reopening it if it's paused. Returns what to tell the user.
    fn send_notes(&mut self, ctx: &egui::Context, id: u64, text: &str) -> Result<String, String> {
        let gone = || "That agent isn't open any more. Pick another one".to_string();
        let find = |app: &Self| app.terms.iter().find(|t| t.id == id && !t.is_exited()).map(|t| (t.wt.clone(), t.title.clone()));
        let paused = self.paused.iter().find(|p| p.id == id).map(|p| (p.wt.clone(), p.title.clone()));
        let (wt, title) = find(self).or(paused).ok_or_else(gone)?;
        let line = browser::write_notes(&wt, text)?;
        if self.paused.iter().any(|p| p.id == id) && !self.resume(ctx, id) {
            return Err(gone());
        }
        self.outbox.push((id, line));
        let asking = self.terms.iter().any(|t| t.id == id && t.at_menu());
        Ok(if asking { format!("{title} is asking you something. It gets your notes once you answer") } else { format!("Sent to {title}") })
    }

    /// Type waiting lines to agents that are ready: started up, and not showing a question that the
    /// text would answer.
    fn deliver(&mut self) {
        let mut rest = vec![];
        for (id, line) in std::mem::take(&mut self.outbox) {
            match self.terms.iter_mut().find(|t| t.id == id && !t.is_exited()) {
                Some(t) if t.accepts_input() && !t.at_menu() => t.send_line(&line),
                Some(_) => rest.push((id, line)),
                None if self.paused.iter().any(|p| p.id == id) => rest.push((id, line)),
                None => {}
            }
        }
        self.outbox = rest;
    }

    fn pause_after_ms(&self) -> u64 {
        self.cfg.pause_after_min as u64 * 60_000
    }

    /// Track agents finishing / asking for input; notify and wake `ctl wait`.
    fn track_attention(&mut self, ctx: &egui::Context) {
        let visible = self.visible();
        let focused = self.window_focused;
        let mut events: Vec<(u64, Attention, String, bool)> = vec![];
        let mut renamed = false;
        for t in &mut self.terms {
            renamed |= t.update_title();
            let seen = focused && visible.contains(&t.id);
            let mut ev = None;
            if let Some(msg) = t.take_notice() {
                if t.kind != Kind::Shell {
                    ev = Some((Attention::NeedsInput, msg));
                }
            }
            if let Some(run_ms) = t.tick() {
                if ev.is_none() {
                    let kind = if t.looks_like_prompt() { Attention::NeedsInput } else { Attention::Done };
                    // ignore blips (a shell echoing a quick command) unless it's a question
                    if run_ms >= 4_000 || kind == Attention::NeedsInput {
                        ev = Some((kind, String::new()));
                    }
                }
            }
            if let Some((kind, msg)) = ev {
                if kind == Attention::NeedsInput {
                    t.asking = true;
                }
                if !seen {
                    t.attention = Some(kind);
                }
                events.push((t.id, kind, msg, seen));
            }
            if seen {
                t.attention = None;
            }
        }
        if renamed {
            self.save_session();
        }
        for (id, kind, msg, seen) in events {
            let Some(t) = self.terms.iter().find(|t| t.id == id) else { continue };
            let (project, branch) = if t.kind == Kind::Head { ("Jetboost".into(), String::new()) } else { self.label_for(&t.wt) };
            let title = match kind {
                Attention::NeedsInput => format!("{} needs your input", t.title),
                Attention::Done => format!("{} finished", t.title),
            };
            let mut body = if branch.is_empty() { project.clone() } else { format!("{project} · {branch}") };
            if !msg.trim().is_empty() {
                body = format!("{body}\n{}", msg.trim());
            }
            if self.cfg.notify && !seen {
                notify::send(&title, &body);
                if !focused {
                    ctx.send_viewport_cmd(egui::ViewportCommand::RequestUserAttention(egui::UserAttentionType::Informational));
                }
            }
            let word = if kind == Attention::NeedsInput { "needs-input" } else { "done" };
            let line = format!("{id}\t{word}\t{project}\t{branch}\t{}", t.title);
            if self.waiters.is_empty() {
                self.unreported.retain(|l| !l.starts_with(&format!("{id}\t")));
                self.unreported.push_back(line);
                if self.unreported.len() > 50 {
                    self.unreported.pop_front();
                }
            } else {
                for (w, _) in self.waiters.drain(..) {
                    let _ = w.send(line.clone());
                }
            }
        }
        let now = now_ms();
        self.waiters.retain(|(w, deadline)| {
            if now >= *deadline {
                let _ = w.send("timeout".into());
                false
            } else {
                true
            }
        });
    }

    /// Pause agents idle for longer than the setting, unless they run background jobs.
    fn auto_pause(&mut self) {
        let now = now_ms();
        if self.cfg.pause_after_min == 0 || now.saturating_sub(self.last_pause_scan) < 20_000 {
            return;
        }
        self.last_pause_scan = now;
        let visible = self.visible();
        let limit = self.pause_after_ms();
        for t in &self.terms {
            let candidate = t.kind == Kind::Agent
                && t.status() == Status::Idle
                && t.idle_ms() >= limit
                && !t.asking
                && !visible.contains(&t.id)
                && !self.pause_checking.contains(&t.id);
            if !candidate {
                continue;
            }
            let Some(pid) = t.pid() else { continue };
            self.pause_checking.insert(t.id);
            let (tx, id, cmd) = (self.tx.clone(), t.id, t.command.clone().unwrap_or_default());
            std::thread::spawn(move || {
                let busy = procs::has_background_jobs(pid, &cmd);
                let _ = tx.send(GitMsg::PauseCheck { id, busy });
            });
        }
    }

    fn apply(&mut self, ctx: &egui::Context, actions: Vec<Action>) {
        for a in actions {
            match a {
                Action::Select(repo, wt) => self.select(ctx, repo, wt),
                Action::Show(v) => {
                    self.view = v;
                    match v {
                        View::Head => {
                            self.ensure_head(ctx);
                            self.focus = self.head_id;
                        }
                        View::Board => self.focus = self.pinned.first().copied(),
                        View::AddProject => self.load_repos(ctx),
                        _ => {}
                    }
                }
                Action::NewTerm { wt, preset, prompt } => {
                    self.spawn_term(ctx, wt, preset, prompt, None);
                }
                Action::CloseTerm(id) => self.close_term(id),
                Action::Activate(wt, id) => {
                    if self.paused.iter().any(|p| p.id == id) {
                        self.resume(ctx, id);
                    }
                    self.active.insert(wt, id);
                    self.focus = Some(id);
                }
                Action::Resume(id) => {
                    self.resume(ctx, id);
                }
                Action::TogglePin(id) => {
                    if self.pinned.contains(&id) {
                        self.pinned.retain(|p| *p != id);
                    } else {
                        self.pinned.push(id);
                        self.toast("Pinned to the board", false);
                    }
                    self.save_session();
                }
                Action::NewWtDialog(repo) => {
                    let agent = self.cfg.agents.first().map(|a| a.name.clone());
                    self.new_wt = Some(NewWt::new(repo, agent))
                }
                Action::RemoveWtDialog(repo, wt) => {
                    self.remove_wt = Some(RemoveWt { repo, path: wt.path, branch: wt.branch, force: false, delete_branch: false })
                }
                Action::RemoveRepoDialog(repo) => self.remove_repo = Some(repo),
                Action::RemoveRepo(repo) => {
                    self.remove_repo = None;
                    // close (and forget) the project's agents, running or paused
                    let ids: Vec<u64> = self.project_term_ids(&repo);
                    for id in ids {
                        self.close_term(id);
                    }
                    self.collapsed.remove(&repo);
                    self.cfg.repos.retain(|r| r.path != repo);
                    self.worktrees.remove(&repo);
                    if self.selected.as_ref().is_some_and(|(r, _)| *r == repo) {
                        self.selected = None;
                    }
                    self.cfg.save();
                    self.save_session();
                }
                Action::Refresh(repo) => git::list_worktrees(repo, self.tx.clone(), ctx.clone()),
                Action::OpenEditor(p) => views::open_with(&self.cfg.editor, &p),
                Action::OpenFolder(p) => views::open_folder(&p),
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
                Action::AddFolder(path) => match resolve_project(&views::expand_tilde(path.trim())) {
                    Some((repo, _)) => {
                        let _ = self.tx.send(GitMsg::ProjectAdded { path: repo, reply: None });
                        self.add_path.clear();
                    }
                    None => self.toast("That folder isn't a git repository", true),
                },
                Action::CreateProject(name) => {
                    let name = name.trim().to_string();
                    if name.is_empty() || name.contains(['/', '\\']) || name.starts_with('.') {
                        self.toast("Use a plain folder name", true);
                    } else {
                        git::new_project(self.cfg.projects_dir.join(&name), None, self.tx.clone(), ctx.clone());
                        self.new_name.clear();
                    }
                }
                Action::Clone(name) => {
                    self.cloning.insert(name.clone());
                    github::clone(name, self.cfg.projects_dir.clone(), None, self.tx.clone(), ctx.clone());
                }
                Action::LoadRepos => {
                    if matches!(self.repos, Some(Err(_))) {
                        self.repos = None;
                    }
                    self.load_repos(ctx);
                }
                Action::RestartHead => {
                    if let Some(id) = self.head_id.take() {
                        self.close_term(id);
                    }
                    self.ensure_head(ctx);
                }
                Action::Pick(target) => {
                    if !self.picking {
                        self.picking = true;
                        let start = match target {
                            PickTarget::Project => dirs::home_dir(),
                            PickTarget::ProjectsDir => Some(self.cfg.projects_dir.clone()),
                            PickTarget::WorktreesDir => Some(self.cfg.workspace_dir.clone()),
                        };
                        let (tx, ctx) = (self.tx.clone(), ctx.clone());
                        std::thread::spawn(move || {
                            let title = match target {
                                PickTarget::Project => "Choose a project folder",
                                PickTarget::ProjectsDir => "Choose the projects folder",
                                PickTarget::WorktreesDir => "Choose the worktrees folder",
                            };
                            let result = crate::pick::folder(title, start.as_deref());
                            let _ = tx.send(GitMsg::Picked { target, result });
                            ctx.request_repaint();
                        });
                    }
                }
                Action::Update(choice) => match choice {
                    UpdateChoice::Install => {
                        if let Some(rel) = self.update_offer.clone() {
                            self.updating = true;
                            update::apply(rel, self.tx.clone(), ctx.clone());
                        }
                    }
                    UpdateChoice::Later => self.update_offer = None,
                    UpdateChoice::Skip => {
                        if let Some(rel) = self.update_offer.take() {
                            self.cfg.skipped_version = rel.version().to_string();
                            self.cfg.save();
                        }
                    }
                    UpdateChoice::Check => {
                        self.last_update_check = Some(now_ms());
                        update::check(true, self.tx.clone(), ctx.clone());
                    }
                },
                Action::MoveRepo(repo, to) => {
                    if let Some(from) = self.cfg.repos.iter().position(|r| r.path == repo) {
                        let item = self.cfg.repos.remove(from);
                        let to = if to > from { to - 1 } else { to };
                        self.cfg.repos.insert(to.min(self.cfg.repos.len()), item);
                        self.cfg.save();
                    }
                }
                Action::Tour(step) => {
                    self.tour = step;
                    if step.is_none() && !self.cfg.tour_done {
                        self.cfg.tour_done = true;
                        self.cfg.save();
                    }
                }
                Action::Restart(now) => {
                    self.restart_offer = Some(false);
                    if now {
                        self.restart_into = update::program();
                    }
                }
                Action::Browse(url) => {
                    if let Err(e) = self.browse(ctx, &url) {
                        self.toast(e, true);
                    }
                }
                Action::Star(yes) => {
                    self.ask_star = false;
                    self.cfg.star_asked = true;
                    self.cfg.save();
                    if yes {
                        github::star(self.tx.clone(), ctx.clone());
                    }
                }
            }
        }
    }

    // ---- jetboost ctl ----------------------------------------------------------------------

    fn handle_ctl(&mut self, ctx: &egui::Context, req: ctl::Request) {
        let a = &req.args;
        let reply = req.reply.clone();
        let id_arg = |i: usize| a.get(i).and_then(|s| s.parse::<u64>().ok());
        let answer: Option<String> = match req.cmd.as_str() {
            "status" => {
                let mut out = String::from("id\tstate\tidle\tproject\tbranch\tagent\n");
                for t in self.terms.iter().filter(|t| t.kind == Kind::Agent) {
                    let (p, b) = self.label_for(&t.wt);
                    out += &format!("{}\t{}\t{}\t{p}\t{b}\t{}\n", t.id, self.state_word(t), fmt_idle(t.idle_ms()), t.title);
                }
                for x in &self.paused {
                    let (p, b) = self.label_for(&x.wt);
                    out += &format!("{}\tpaused\t-\t{p}\t{b}\t{}\n", x.id, x.title);
                }
                Some(out)
            }
            "projects" => {
                let mut out = String::new();
                for r in &self.cfg.repos {
                    let name = r.path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
                    out += &format!("{name}\t{}\n", r.path.display());
                    for w in self.worktrees.get(&r.path).map(Vec::as_slice).unwrap_or(&[]) {
                        out += &format!("  {}\t{}\n", w.branch, w.path.display());
                    }
                }
                Some(if out.is_empty() { "no projects yet\n".into() } else { out })
            }
            "read" => Some(match id_arg(0).and_then(|id| self.terms.iter().find(|t| t.id == id)) {
                Some(t) => t.screen_tail(a.get(1).and_then(|n| n.parse().ok()).unwrap_or(40)),
                None if id_arg(0).is_some_and(|id| self.paused.iter().any(|p| p.id == id)) => "error: that agent is paused; run `jetboost ctl resume <id>`".into(),
                None => "error: no such agent".into(),
            }),
            "send" => Some(match id_arg(0).and_then(|id| self.terms.iter_mut().find(|t| t.id == id)) {
                Some(t) if a.len() > 1 => {
                    t.send_line(&a[1..].join(" "));
                    "sent".into()
                }
                Some(_) => "error: nothing to send".into(),
                None => "error: no such running agent".into(),
            }),
            "key" => Some(match (id_arg(0).and_then(|id| self.terms.iter_mut().find(|t| t.id == id)), a.get(1).and_then(|k| key_bytes(k))) {
                (Some(t), Some(bytes)) => {
                    t.write(&bytes);
                    "ok".into()
                }
                (None, _) => "error: no such running agent".into(),
                (_, None) => "error: unknown key".into(),
            }),
            "pin" | "unpin" => Some(match id_arg(0) {
                Some(id) if self.terms.iter().any(|t| t.id == id) || self.paused.iter().any(|p| p.id == id) => {
                    let pinned = self.pinned.contains(&id);
                    if pinned != (req.cmd == "pin") {
                        if pinned {
                            self.pinned.retain(|p| *p != id);
                        } else {
                            self.pinned.push(id);
                        }
                        self.save_session();
                    }
                    format!("{}ned {id}", req.cmd)
                }
                _ => "error: no such agent".into(),
            }),
            "resume" => Some(match id_arg(0) {
                Some(id) if self.resume(ctx, id) => format!("resumed {id}"),
                _ => "error: no such paused agent".into(),
            }),
            "start" => self.ctl_start(ctx, a, &reply),
            "wait" => {
                if let Some(line) = self.unreported.pop_front() {
                    Some(line)
                } else {
                    let secs = a.first().and_then(|s| s.parse::<u64>().ok()).unwrap_or(3600).min(3 * 3600);
                    self.waiters.push((reply.clone(), now_ms() + secs * 1000));
                    None
                }
            }
            "new-project" => match a.first() {
                Some(n) if !n.contains(['/', '\\']) => {
                    git::new_project(self.cfg.projects_dir.join(n), Some(reply.clone()), self.tx.clone(), ctx.clone());
                    None
                }
                _ => Some("error: usage: new-project <name>".into()),
            },
            "clone" => match a.first() {
                Some(n) if n.contains('/') => {
                    github::clone(n.clone(), self.cfg.projects_dir.clone(), Some(reply.clone()), self.tx.clone(), ctx.clone());
                    None
                }
                _ => Some("error: usage: clone <owner/repo>".into()),
            },
            "repos" => {
                let r = reply.clone();
                std::thread::spawn(move || {
                    let _ = r.send(match github::list_repos() {
                        Ok(list) => list
                            .iter()
                            .map(|x| format!("{}{}\t{}\n", x.name_with_owner, if x.is_private { " (private)" } else { "" }, x.description.clone().unwrap_or_default()))
                            .collect(),
                        Err(e) => format!("error: {e}"),
                    });
                });
                None
            }
            "browse" => Some(match self.browse(ctx, &a.join(" ")) {
                Ok(()) => "ok".into(),
                Err(e) => format!("error: {e}"),
            }),
            "restart" if cfg!(unix) => {
                self.restart_into = update::program();
                Some("restarting".into())
            }
            "restart" => Some("error: not on Windows, where it would stop everything running".into()),
            "notify" => {
                notify::send("Jetboost", &a.join(" "));
                Some("ok".into())
            }
            other => Some(format!("error: unknown command '{other}' (see `jetboost ctl help`)")),
        };
        if let Some(ans) = answer {
            let _ = reply.send(ans);
        }
    }

    fn ctl_start(&mut self, ctx: &egui::Context, a: &[String], reply: &Sender<String>) -> Option<String> {
        let (Some(project), Some(agent)) = (a.first(), a.get(1)) else {
            return Some("error: usage: start <project> <agent> [--branch <name>] [--task <text>]".into());
        };
        let mut branch = None;
        let mut task = None;
        let mut i = 2;
        while i < a.len() {
            match a[i].as_str() {
                "--branch" => {
                    branch = a.get(i + 1).cloned();
                    i += 2;
                }
                "--task" => {
                    task = Some(a[i + 1..].join(" "));
                    break;
                }
                _ => i += 1,
            }
        }
        let Some(repo) = self.cfg.repos.iter().map(|r| r.path.clone()).find(|p| {
            p.file_name().is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case(project)) || p.to_string_lossy() == project.as_str()
        }) else {
            return Some(format!("error: no project named '{project}' (see `jetboost ctl projects`)"));
        };
        let Some(preset) = self.cfg.agents.iter().find(|p| p.name.eq_ignore_ascii_case(agent)).map(|p| p.name.clone()) else {
            let names: Vec<&str> = self.cfg.agents.iter().map(|p| p.name.as_str()).collect();
            return Some(format!("error: no agent named '{agent}'; choose one of {}", names.join(", ")));
        };
        // a branch that already has a worktree: start there
        let existing = branch.as_ref().and_then(|b| self.worktrees.get(&repo).and_then(|l| l.iter().find(|w| &w.branch == b)).map(|w| w.path.clone()));
        if let Some(wt) = existing {
            return Some(match self.spawn_term(ctx, wt.clone(), Some(preset), task, None) {
                Some(id) => format!("started {id} in {}", wt.display()),
                None => "error: could not start the agent".into(),
            });
        }
        match branch {
            Some(b) => {
                let name = repo.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
                let dest = self.cfg.workspace_dir.join(name).join(git::sanitize_branch(&b));
                git::create_worktree(
                    git::CreateReq { repo, branch: b, base: String::new(), dest, launch: Some((preset, task.unwrap_or_default())), reply: Some(reply.clone()) },
                    self.tx.clone(),
                    ctx.clone(),
                );
                None
            }
            None => Some(match self.spawn_term(ctx, repo.clone(), Some(preset), task, None) {
                Some(id) => format!("started {id} in {}", repo.display()),
                None => "error: could not start the agent".into(),
            }),
        }
    }
}

impl eframe::App for App {
    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        if let Some(installer) = self.setup_on_exit.take() {
            if let Err(e) = update::run_setup(&installer, None) {
                notify::send("Jetboost", &format!("Update failed: {e}"));
            }
        }
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.handle_msgs(ctx);
        while let Ok(req) = self.ctl_rx.try_recv() {
            self.handle_ctl(ctx, req);
        }
        let now = now_ms();
        if now.saturating_sub(self.last_list) > 15_000 {
            self.refresh_all(ctx);
            if self.restart_offer.is_none() && update::replaced() {
                self.restart_offer = Some(true);
            }
        }
        // the watcher thread keeps the selected worktree's status fresh; fetch at once on a new selection
        let sel = if self.view == View::Worktree { self.selected.as_ref().map(|s| s.1.clone()) } else { None };
        let changed = {
            let mut w = self.watched.lock().unwrap();
            let changed = *w != sel;
            *w = sel.clone();
            changed
        };
        if let (true, Some(wt)) = (changed, sel) {
            git::status(wt, self.tx.clone(), ctx.clone());
        }

        self.window_focused = ctx.input(|i| i.viewport().focused.unwrap_or(true));
        self.track_attention(ctx);
        self.track_chats(ctx);
        self.auto_pause();
        self.deliver();
        self.restart_when_ready();
        if self.browser.is_some() {
            let agents = self.note_agents();
            if let Some(b) = &mut self.browser {
                b.agents(&agents);
            }
        }
        // look for a new release at startup, then every 6 hours
        if self.cfg.check_updates && self.last_update_check.is_none_or(|t| now_ms().saturating_sub(t) > 6 * 3600 * 1000) {
            self.last_update_check = Some(now_ms());
            update::check(false, self.tx.clone(), ctx.clone());
        }

        let agents = || self.terms.iter().filter(|t| t.kind != Kind::Shell);
        let working = agents().filter(|t| t.status() == Status::Working).count();
        let waiting = agents().filter(|t| t.attention.is_some()).count();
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
        let (sc_o, sc_t, sc_w, sc_n, sc_d, sc_b) = ctx.input_mut(|i| {
            (i.consume_key(m, Key::O), i.consume_key(m, Key::T), i.consume_key(m, Key::W), i.consume_key(m, Key::N), i.consume_key(m, Key::D), i.consume_key(m, Key::B))
        });
        let mut actions = Vec::new();
        if sc_o {
            actions.push(Action::Browse(String::new()));
        }
        if sc_b {
            actions.push(Action::Show(if self.view == View::Board { View::Worktree } else { View::Board }));
        }
        if let Some((repo, wt)) = self.selected.clone().filter(|_| self.view == View::Worktree) {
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

        views::draw(self, ctx, &mut actions);
        self.apply(ctx, actions);

        let any_working = self.terms.iter().any(|t| t.status() == Status::Working);
        // Output already triggers repaints. While an agent works we need one more frame to notice it
        // went idle; otherwise only a slow fallback (refreshes, ctl wait timeouts, pause scans).
        ctx.request_repaint_after(std::time::Duration::from_millis(if any_working || !self.outbox.is_empty() || self.restart_into.is_some() { 600 } else { 10_000 }));
    }
}

/// Every terminal can reach `jetboost ctl` (the head agent relies on it).
fn ctl_env() -> Vec<(String, String)> {
    let mut env = vec![];
    if let Some(exe) = update::exe() {
        if let Some(dir) = exe.parent() {
            let sep = if cfg!(windows) { ";" } else { ":" };
            let path = std::env::var("PATH").unwrap_or_default();
            env.push(("PATH".into(), format!("{}{sep}{path}", dir.display())));
        }
        env.push(("JETBOOST_BIN".into(), exe.display().to_string()));
    }
    env
}

/// (main repository, worktree) for a path inside a git checkout.
pub fn resolve_project(dir: &Path) -> Option<(PathBuf, PathBuf)> {
    let top = git::git(dir, &["rev-parse", "--show-toplevel"]).ok()?;
    let wt = PathBuf::from(top.trim());
    // inside a linked worktree, register the main repository and select the worktree
    let repo = git::git(dir, &["rev-parse", "--path-format=absolute", "--git-common-dir"])
        .ok()
        .map(|c| PathBuf::from(c.trim()))
        .filter(|c| c.ends_with(".git"))
        .and_then(|c| c.parent().map(Path::to_path_buf))
        .unwrap_or_else(|| wt.clone());
    Some((repo, wt))
}

fn fmt_idle(ms: u64) -> String {
    let s = ms / 1000;
    if s < 60 {
        format!("{s}s")
    } else if s < 3600 {
        format!("{}m", s / 60)
    } else {
        format!("{}h", s / 3600)
    }
}

fn key_bytes(name: &str) -> Option<Vec<u8>> {
    Some(match name.to_lowercase().as_str() {
        "enter" | "return" => b"\r".to_vec(),
        "esc" | "escape" => b"\x1b".to_vec(),
        "up" => b"\x1b[A".to_vec(),
        "down" => b"\x1b[B".to_vec(),
        "right" => b"\x1b[C".to_vec(),
        "left" => b"\x1b[D".to_vec(),
        "tab" => b"\t".to_vec(),
        "shift-tab" => b"\x1b[Z".to_vec(),
        "space" => b" ".to_vec(),
        "backspace" => b"\x7f".to_vec(),
        "ctrl-c" => vec![0x03],
        "ctrl-d" => vec![0x04],
        k if k.chars().count() == 1 => k.as_bytes().to_vec(),
        _ => return None,
    })
}

#[derive(Clone, Copy, PartialEq)]
pub enum UpdateChoice {
    Install,
    Later,
    Skip,
    Check,
}

/// What a folder dialog is choosing.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PickTarget {
    Project,
    ProjectsDir,
    WorktreesDir,
}

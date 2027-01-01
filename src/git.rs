//! Thin wrapper over the `git` CLI (no libgit2: smaller binary, identical behaviour to the user's git).
//! Every call runs on a short-lived worker thread and reports back through a channel.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};

#[derive(Clone, Debug)]
pub struct Worktree {
    pub path: PathBuf,
    pub branch: String,
    pub head: String,
    pub is_main: bool,
}

#[derive(Clone, Debug)]
pub struct FileChange {
    pub code: String, // two-letter porcelain status, e.g. " M", "??", "A "
    pub path: String,
}

/// Everything background threads report to the UI thread.
pub enum GitMsg {
    Worktrees { repo: PathBuf, result: Result<Vec<Worktree>, String> },
    Status { wt: PathBuf, branch_line: String, files: Vec<FileChange> },
    Diff { wt: PathBuf, file: String, text: String },
    /// launch = (agent preset name, task)
    Created { repo: PathBuf, path: PathBuf, launch: Option<(String, String)>, reply: Option<Sender<String>> },
    Removed { repo: PathBuf, path: PathBuf },
    ProjectAdded { path: PathBuf, reply: Option<Sender<String>> },
    Repos(Result<Vec<crate::github::GhRepo>, String>),
    Harnesses(Vec<String>),
    PauseCheck { id: u64, busy: bool },
    /// which chat each agent is in: (agent, chat)
    Chats(Vec<(u64, String)>),
    AskStar,
    Browser(crate::browser::Event),
    Picked { target: crate::app::PickTarget, result: Result<Option<PathBuf>, String> },
    /// Ok(Some) = a newer release; manual = the user pressed "Check for updates"
    Update { result: Result<Option<crate::update::Release>, String>, manual: bool },
    Updated(Result<crate::update::Outcome, String>),
    Info(String),
    Error(String),
}

pub fn git(dir: &Path, args: &[&str]) -> Result<String, String> {
    let mut cmd = Command::new("git");
    cmd.arg("-C").arg(dir).args(args);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let out = cmd.output().map_err(|e| format!("failed to run git: {e}"))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

fn spawn(f: impl FnOnce() + Send + 'static) {
    std::thread::spawn(f);
}

pub fn list_worktrees(repo: PathBuf, tx: Sender<GitMsg>, ctx: eframe::egui::Context) {
    spawn(move || {
        let result = git(&repo, &["worktree", "list", "--porcelain"]).map(|s| parse_worktrees(&s));
        let _ = tx.send(GitMsg::Worktrees { repo, result });
        ctx.request_repaint();
    });
}

fn parse_worktrees(s: &str) -> Vec<Worktree> {
    let mut out = Vec::new();
    for (i, block) in s.split("\n\n").filter(|b| !b.trim().is_empty()).enumerate() {
        let mut wt = Worktree { path: PathBuf::new(), branch: String::new(), head: String::new(), is_main: i == 0 };
        let mut bare = false;
        for line in block.lines() {
            if let Some(p) = line.strip_prefix("worktree ") {
                wt.path = PathBuf::from(p);
            } else if let Some(h) = line.strip_prefix("HEAD ") {
                wt.head = h.chars().take(7).collect();
            } else if let Some(b) = line.strip_prefix("branch ") {
                wt.branch = b.trim_start_matches("refs/heads/").to_string();
            } else if line == "detached" {
                wt.branch = "(detached)".into();
            } else if line == "bare" {
                bare = true;
            }
        }
        if !bare && !wt.path.as_os_str().is_empty() {
            out.push(wt);
        }
    }
    out
}

fn parse_status(s: &str) -> (String, Vec<FileChange>) {
    let mut lines = s.lines();
    let branch_line = lines.next().unwrap_or("").trim_start_matches("## ").to_string();
    let files = lines
        .filter(|l| l.len() > 3)
        .map(|l| {
            let path = l[3..].to_string();
            // renames are shown as "old -> new"
            let path = path.rsplit(" -> ").next().unwrap_or(&path).trim_matches('"').to_string();
            FileChange { code: l[..2].to_string(), path }
        })
        .collect();
    (branch_line, files)
}

const STATUS_ARGS: &[&str] = &["status", "--porcelain=v1", "-b", "-uall"];

/// One-off status fetch (used right after the selection changes).
pub fn status(wt: PathBuf, tx: Sender<GitMsg>, ctx: eframe::egui::Context) {
    spawn(move || {
        let (branch_line, files) = parse_status(&git(&wt, STATUS_ARGS).unwrap_or_default());
        let _ = tx.send(GitMsg::Status { wt, branch_line, files });
        ctx.request_repaint();
    });
}

/// Background watcher: polls the selected worktree every few seconds and wakes the UI
/// only when the status actually changed, so an idle window never redraws.
pub fn watch_status(target: Arc<Mutex<Option<PathBuf>>>, tx: Sender<GitMsg>, ctx: eframe::egui::Context) {
    spawn(move || {
        let mut last: Option<(PathBuf, String)> = None;
        loop {
            std::thread::sleep(std::time::Duration::from_secs(3));
            let Some(wt) = target.lock().unwrap().clone() else { continue };
            let raw = git(&wt, STATUS_ARGS).unwrap_or_default();
            if last.as_ref().is_some_and(|(p, r)| *p == wt && *r == raw) {
                continue;
            }
            let (branch_line, files) = parse_status(&raw);
            last = Some((wt.clone(), raw));
            if tx.send(GitMsg::Status { wt, branch_line, files }).is_err() {
                break;
            }
            ctx.request_repaint();
        }
    });
}

pub fn diff(wt: PathBuf, file: String, untracked: bool, tx: Sender<GitMsg>, ctx: eframe::egui::Context) {
    spawn(move || {
        let text = if untracked {
            match std::fs::read(wt.join(&file)) {
                Ok(bytes) if bytes.contains(&0) => "(binary file)".to_string(),
                Ok(bytes) => String::from_utf8_lossy(&bytes).lines().map(|l| format!("+{l}\n")).collect(),
                Err(e) => e.to_string(),
            }
        } else {
            match git(&wt, &["diff", "HEAD", "--no-color", "--", &file]) {
                Ok(d) if d.trim().is_empty() => "(no textual changes)".to_string(),
                Ok(d) => d,
                Err(e) => e,
            }
        };
        let _ = tx.send(GitMsg::Diff { wt, file, text });
        ctx.request_repaint();
    });
}

pub fn sanitize_branch(b: &str) -> String {
    b.trim().replace(['/', '\\', ' ', ':'], "-")
}

pub struct CreateReq {
    pub repo: PathBuf,
    pub branch: String,
    pub base: String,
    pub dest: PathBuf,
    pub launch: Option<(String, String)>,
    pub reply: Option<Sender<String>>,
}

pub fn create_worktree(req: CreateReq, tx: Sender<GitMsg>, ctx: eframe::egui::Context) {
    spawn(move || {
        let dest = req.dest.to_string_lossy().to_string();
        if let Some(parent) = req.dest.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let exists = git(&req.repo, &["show-ref", "--verify", "--quiet", &format!("refs/heads/{}", req.branch)]).is_ok();
        let res = if exists {
            git(&req.repo, &["worktree", "add", &dest, &req.branch])
        } else {
            let base = if req.base.trim().is_empty() { "HEAD" } else { req.base.trim() };
            git(&req.repo, &["worktree", "add", "-b", &req.branch, &dest, base])
        };
        let msg = match res {
            Ok(_) => GitMsg::Created { repo: req.repo, path: req.dest, launch: req.launch, reply: req.reply },
            Err(e) => {
                if let Some(r) = &req.reply {
                    let _ = r.send(format!("error: could not create worktree: {e}"));
                }
                GitMsg::Error(format!("Could not create worktree: {e}"))
            }
        };
        let _ = tx.send(msg);
        ctx.request_repaint();
    });
}

/// Create an empty project (git init + an initial commit, so worktrees can branch from it).
pub fn new_project(dir: PathBuf, reply: Option<Sender<String>>, tx: Sender<GitMsg>, ctx: eframe::egui::Context) {
    spawn(move || {
        let res = (|| {
            if dir.exists() && std::fs::read_dir(&dir).map(|mut d| d.next().is_some()).unwrap_or(false) {
                return Err(format!("{} already exists and is not empty", dir.display()));
            }
            std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
            git(&dir, &["init", "-b", "main"])?;
            let name = dir.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
            std::fs::write(dir.join("README.md"), format!("# {name}\n")).map_err(|e| e.to_string())?;
            git(&dir, &["add", "README.md"])?;
            // without a git identity there's no first commit; the project is still usable
            Ok(git(&dir, &["commit", "-m", "Initial commit"]).is_ok())
        })();
        let msg = match res {
            Ok(committed) => {
                if !committed {
                    let _ = tx.send(GitMsg::Info("Created the project without a first commit: set git user.name and user.email to commit".into()));
                }
                GitMsg::ProjectAdded { path: dir, reply }
            }
            Err(e) => {
                if let Some(r) = reply {
                    let _ = r.send(format!("error: {e}"));
                }
                GitMsg::Error(format!("Could not create project: {e}"))
            }
        };
        let _ = tx.send(msg);
        ctx.request_repaint();
    });
}

pub fn remove_worktree(
    repo: PathBuf,
    path: PathBuf,
    force: bool,
    delete_branch: Option<String>,
    tx: Sender<GitMsg>,
    ctx: eframe::egui::Context,
) {
    spawn(move || {
        let p = path.to_string_lossy().to_string();
        let mut args = vec!["worktree", "remove", p.as_str()];
        if force {
            args.push("--force");
        }
        let msg = match git(&repo, &args) {
            Ok(_) => {
                if let Some(b) = delete_branch {
                    let _ = git(&repo, &["branch", if force { "-D" } else { "-d" }, &b]);
                }
                GitMsg::Removed { repo, path }
            }
            Err(e) => GitMsg::Error(format!("Could not remove worktree: {e}")),
        };
        let _ = tx.send(msg);
        ctx.request_repaint();
    });
}

/// A repository's branches, for the new-worktree pickers.
#[derive(Default, Clone)]
pub struct Branches {
    pub local: Vec<String>,
    /// e.g. origin/main (without origin/HEAD)
    pub remote: Vec<String>,
    /// local branches already checked out in some worktree (git refuses to check them out twice)
    pub in_use: Vec<String>,
    /// the branch the main checkout is on
    pub head: String,
}

pub fn branches(repo: &Path) -> Branches {
    let refs = |pattern: &str| -> Vec<String> {
        git(repo, &["for-each-ref", "--sort=-committerdate", "--format=%(refname:short)", pattern])
            .map(|o| o.lines().map(str::trim).filter(|b| !b.is_empty()).map(str::to_string).collect())
            .unwrap_or_default()
    };
    let local = refs("refs/heads");
    let remote = refs("refs/remotes").into_iter().filter(|b| b.contains('/') && !b.ends_with("/HEAD")).collect();
    let in_use = git(repo, &["worktree", "list", "--porcelain"])
        .map(|o| o.lines().filter_map(|l| l.strip_prefix("branch refs/heads/")).map(str::to_string).collect())
        .unwrap_or_default();
    let head = git(repo, &["rev-parse", "--abbrev-ref", "HEAD"]).map(|s| s.trim().to_string()).unwrap_or_default();
    Branches { local, remote, in_use, head }
}

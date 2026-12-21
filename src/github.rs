//! GitHub through the user's own `gh` CLI: list and clone their repos, and the one-time
//! "star Jetboost?" prompt when they're signed in.

use crate::git::GitMsg;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::process::Command;
use std::sync::mpsc::Sender;

pub const JETBOOST_REPO: &str = "ReallyFloppyPenguin/jetboost";

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GhRepo {
    pub name_with_owner: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub is_private: bool,
}

pub fn gh(args: &[&str]) -> Result<String, String> {
    let mut c = Command::new("gh");
    c.args(args);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000);
    }
    let out = c.output().map_err(|_| "GitHub CLI (gh) is not installed. Get it at https://cli.github.com".to_string())?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

pub fn list_repos() -> Result<Vec<GhRepo>, String> {
    let json = gh(&["repo", "list", "--limit", "200", "--json", "nameWithOwner,description,isPrivate"])?;
    serde_json::from_str(&json).map_err(|e| e.to_string())
}

fn cache_path() -> PathBuf {
    crate::config::dir().join("repos.json")
}

/// The list from the last successful fetch, so the page can show it instantly.
pub fn cached_repos() -> Option<Vec<GhRepo>> {
    serde_json::from_str(&std::fs::read_to_string(cache_path()).ok()?).ok()
}

/// Fetch the list in the background and refresh the cache.
pub fn list_repos_async(tx: Sender<GitMsg>, ctx: eframe::egui::Context) {
    std::thread::spawn(move || {
        let r = list_repos();
        if let Ok(list) = &r {
            if let Ok(json) = serde_json::to_string(list) {
                let _ = std::fs::write(cache_path(), json);
            }
        }
        let _ = tx.send(GitMsg::Repos(r));
        ctx.request_repaint();
    });
}

/// Clone `owner/repo` into `projects_dir/<repo>`; reports back as a new project.
pub fn clone(
    name_with_owner: String,
    projects_dir: PathBuf,
    reply: Option<Sender<String>>,
    tx: Sender<GitMsg>,
    ctx: eframe::egui::Context,
) {
    std::thread::spawn(move || {
        let repo = name_with_owner.rsplit('/').next().unwrap_or(&name_with_owner).to_string();
        let dest = projects_dir.join(&repo);
        let _ = std::fs::create_dir_all(&projects_dir);
        let dest_s = dest.to_string_lossy().to_string();
        let msg = match gh(&["repo", "clone", &name_with_owner, &dest_s]) {
            Ok(_) => GitMsg::ProjectAdded { path: dest, reply },
            Err(e) => {
                if let Some(r) = reply {
                    let _ = r.send(format!("error: {e}"));
                }
                GitMsg::Error(format!("Could not clone {name_with_owner}: {e}"))
            }
        };
        let _ = tx.send(msg);
        ctx.request_repaint();
    });
}

/// If gh is signed in and the user hasn't starred Jetboost yet, ask once.
pub fn check_star(tx: Sender<GitMsg>, ctx: eframe::egui::Context) {
    std::thread::spawn(move || {
        if gh(&["auth", "status"]).is_err() {
            return;
        }
        // 204 (already starred) exits 0; 404 (not starred) exits non-zero
        if gh(&["api", &format!("user/starred/{JETBOOST_REPO}")]).is_err() {
            let _ = tx.send(GitMsg::AskStar);
            ctx.request_repaint();
        }
    });
}

pub fn star(tx: Sender<GitMsg>, ctx: eframe::egui::Context) {
    std::thread::spawn(move || {
        let msg = match gh(&["api", "-X", "PUT", &format!("user/starred/{JETBOOST_REPO}")]) {
            Ok(_) => GitMsg::Info("Thanks for starring Jetboost!".into()),
            Err(e) => GitMsg::Error(format!("Could not star: {e}")),
        };
        let _ = tx.send(msg);
        ctx.request_repaint();
    });
}

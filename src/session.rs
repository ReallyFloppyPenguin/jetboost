//! What was open last time: agents (live or paused) per worktree, board pins and the
//! selected worktree. Restored as paused agents, reopened when you open their project.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SavedAgent {
    pub wt: PathBuf,
    /// preset name; None = plain shell
    pub preset: Option<String>,
    pub title: String,
    /// the chat it was in, if known (see `resume`)
    #[serde(default)]
    pub chat: Option<String>,
    #[serde(default)]
    pub pinned: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Session {
    pub agents: Vec<SavedAgent>,
    pub selected: Option<(PathBuf, PathBuf)>,
}

fn path() -> PathBuf {
    crate::config::dir().join("session.json")
}

impl Session {
    pub fn load() -> Self {
        std::fs::read_to_string(path()).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
    }

    pub fn save(&self) {
        let p = path();
        let _ = std::fs::create_dir_all(crate::config::dir());
        if let Ok(s) = serde_json::to_string_pretty(self) {
            let tmp = p.with_extension("json.tmp");
            if std::fs::write(&tmp, s).is_ok() {
                let _ = std::fs::rename(tmp, p);
            }
        }
    }
}

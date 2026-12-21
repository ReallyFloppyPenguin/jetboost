use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AgentPreset {
    pub name: String,
    /// Command run in the worktree. Empty = plain shell.
    pub command: String,
    /// Used when a task prompt is given. `{prompt}` is replaced with the shell-quoted prompt.
    #[serde(default)]
    pub prompt_template: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RepoCfg {
    pub path: PathBuf,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub repos: Vec<RepoCfg>,
    pub agents: Vec<AgentPreset>,
    /// Empty = $SHELL (Unix) / powershell.exe (Windows)
    pub shell: String,
    pub font_size: f32,
    /// Where new worktrees are created: <workspace_dir>/<repo>/<branch>
    pub workspace_dir: PathBuf,
    /// Command used for "Open in editor", receives the worktree path as its argument.
    pub editor: String,
    /// Ask the OS for attention when an agent finishes while the window is unfocused.
    pub notify: bool,
    pub scrollback: usize,
}

fn preset(name: &str, command: &str, prompt_template: &str) -> AgentPreset {
    AgentPreset { name: name.into(), command: command.into(), prompt_template: prompt_template.into() }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            repos: vec![],
            agents: vec![
                preset("Claude", "claude", "claude {prompt}"),
                preset("Codex", "codex", "codex {prompt}"),
                preset("Gemini", "gemini", "gemini -i {prompt}"),
                preset("OpenCode", "opencode", "opencode --prompt {prompt}"),
                preset("Aider", "aider", "aider --message {prompt}"),
                preset("Shell", "", ""),
            ],
            shell: String::new(),
            font_size: 13.5,
            workspace_dir: dirs::home_dir().unwrap_or_default().join("jetboost-workspaces"),
            editor: "code".into(),
            notify: true,
            scrollback: 10_000,
        }
    }
}

fn path() -> Option<PathBuf> {
    Some(dirs::config_dir()?.join("jetboost").join("config.json"))
}

impl Config {
    pub fn load() -> Self {
        path()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) {
        let Some(p) = path() else { return };
        if let Some(dir) = p.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Ok(s) = serde_json::to_string_pretty(self) {
            // write-then-rename so a crash never leaves a truncated config
            let tmp = p.with_extension("json.tmp");
            if std::fs::write(&tmp, s).is_ok() {
                let _ = std::fs::rename(tmp, p);
            }
        }
    }

    pub fn shell(&self) -> String {
        if !self.shell.trim().is_empty() {
            return self.shell.trim().to_string();
        }
        if cfg!(windows) {
            "powershell.exe".into()
        } else {
            std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".into())
        }
    }
}

/// Quote a string as a single argument for the shell we launch agents through.
pub fn shell_quote(s: &str) -> String {
    // Unix sh-family: '...' with ' -> '\''. PowerShell: '...' with ' -> ''.
    if cfg!(windows) {
        format!("'{}'", s.replace('\'', "''"))
    } else {
        format!("'{}'", s.replace('\'', r"'\''"))
    }
}

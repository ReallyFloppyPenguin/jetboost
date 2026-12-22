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
    /// Used to reopen a paused agent with its conversation (e.g. `claude --continue`). Empty = `command`.
    #[serde(default)]
    pub resume_command: String,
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
    /// Where cloned and newly created projects go.
    pub projects_dir: PathBuf,
    /// Close an idle agent's terminal after this many minutes (0 = never). It reopens with its
    /// conversation when you come back. Agents running background jobs are never paused.
    pub pause_after_min: u32,
    /// Harness for the head agent: "auto" or a command name such as "claude".
    pub head_harness: String,
    /// Whether we've already asked about starring Jetboost on GitHub.
    pub star_asked: bool,
    /// Whether the first-run tour has been shown (finished or skipped).
    pub tour_done: bool,
    /// Look for a newer Jetboost on GitHub Releases and offer to install it.
    pub check_updates: bool,
    /// A version the user chose to skip.
    pub skipped_version: String,
    /// Command used for "Open in editor", receives the worktree path as its argument.
    pub editor: String,
    /// Ask the OS for attention when an agent finishes while the window is unfocused.
    pub notify: bool,
    pub scrollback: usize,
}

fn preset(name: &str, command: &str, prompt_template: &str, resume: &str) -> AgentPreset {
    AgentPreset {
        name: name.into(),
        command: command.into(),
        prompt_template: prompt_template.into(),
        resume_command: resume.into(),
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            repos: vec![],
            agents: vec![
                preset("Claude", "claude", "claude {prompt}", "claude --continue"),
                preset("Codex", "codex", "codex {prompt}", "codex resume --last"),
                preset("Gemini", "gemini", "gemini -i {prompt}", ""),
                preset("OpenCode", "opencode", "opencode --prompt {prompt}", ""),
                preset("Aider", "aider", "aider --message {prompt}", "aider --restore-chat-history"),
                preset("Shell", "", "", ""),
            ],
            shell: String::new(),
            font_size: 13.5,
            workspace_dir: dirs::home_dir().unwrap_or_default().join("jetboost-workspaces"),
            projects_dir: dirs::home_dir().unwrap_or_default().join("jetboost-projects"),
            pause_after_min: 15,
            head_harness: "auto".into(),
            star_asked: false,
            tour_done: false,
            check_updates: true,
            skipped_version: String::new(),
            editor: "code".into(),
            notify: true,
            scrollback: 10_000,
        }
    }
}

/// Jetboost's own folder: config, session, control-channel file, head agent's home.
pub fn dir() -> PathBuf {
    dirs::config_dir().unwrap_or_else(std::env::temp_dir).join("jetboost")
}

fn path() -> Option<PathBuf> {
    Some(dir().join("config.json"))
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

    pub fn agent(&self, name: &str) -> Option<&AgentPreset> {
        self.agents.iter().find(|a| a.name == name)
    }

    pub fn shell(&self) -> String {
        if !self.shell.trim().is_empty() {
            return self.shell.trim().to_string();
        }
        if cfg!(windows) {
            "powershell.exe".into()
        } else {
            // apps started from Finder or a desktop menu may have no $SHELL
            std::env::var("SHELL").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| {
                if cfg!(target_os = "macos") { "/bin/zsh" } else { "/bin/bash" }.into()
            })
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

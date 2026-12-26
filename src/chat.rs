//! The name of the chat an agent is in, read from the terminal title its CLI sets (OSC 0 / 2).
//! Each CLI has its own title format; anything that doesn't match it (a shell's `user@host: ~/dir`,
//! a chat with no name yet) is ignored, so the agent keeps the name it had.

use std::path::Path;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Cli {
    Claude,
    Codex,
    OpenCode,
}

/// Watches a terminal's title for the chat's name.
pub struct ChatName {
    cli: Option<Cli>,
    /// the worktree's folder name, which Codex puts in its title
    dir: String,
    name: Option<String>,
}

impl ChatName {
    /// `command` is the agent's command line; None for terminals that keep their own name.
    pub fn new(command: Option<&str>, wt: &Path) -> Self {
        let cli = command.and_then(|c| {
            c.split_whitespace().find_map(|w| {
                let base = w.rsplit(['/', '\\']).next().unwrap_or(w).to_lowercase();
                match base.trim_end_matches(".exe").trim_end_matches(".cmd") {
                    "claude" => Some(Cli::Claude),
                    "codex" => Some(Cli::Codex),
                    "opencode" => Some(Cli::OpenCode),
                    _ => None,
                }
            })
        });
        let dir = wt.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        Self { cli, dir, name: None }
    }

    /// The chat's name, if the agent has set one since last asked.
    pub fn take(&mut self) -> Option<String> {
        self.name.take()
    }

    fn title(&mut self, title: &str) {
        if let Some(name) = self.cli.and_then(|c| parse(c, title, &self.dir)) {
            self.name = Some(name);
        }
    }
}

impl vt100::Callbacks for ChatName {
    fn set_window_title(&mut self, _: &mut vt100::Screen, title: &[u8]) {
        self.title(&String::from_utf8_lossy(title));
    }

    /// vt100 splits on `;`, so a title with one in it ends up here.
    fn unhandled_osc(&mut self, _: &mut vt100::Screen, params: &[&[u8]]) {
        if let [b"0" | b"2", rest @ ..] = params {
            self.title(&String::from_utf8_lossy(&rest.join(&b';')));
        }
    }
}

fn parse(cli: Cli, title: &str, dir: &str) -> Option<String> {
    let title = title.trim();
    // a leading status symbol, such as `✳` or a spinner frame
    let unmarked = title.split_once(' ').filter(|(mark, _)| {
        let mut c = mark.chars();
        c.next().is_some_and(|c| !c.is_ascii() && !c.is_alphanumeric()) && c.next().is_none()
    });
    let name = match cli {
        // `✳ <name>`, or `✳ Claude Code` before the chat has one
        Cli::Claude => unmarked?.1.trim(),
        // `[<spinner> ]<name> | <project>`, or just the project before the chat has a name
        Cli::Codex => {
            let (name, project) = unmarked.map_or(title, |(_, rest)| rest).rsplit_once(" | ")?;
            // long project names are cut short
            let project = project.trim_end_matches(['.', '…']);
            if project.is_empty() || !dir.starts_with(project) || name.contains("] Action Required") {
                return None;
            }
            name.trim()
        }
        // `OC | <name>`, or `OpenCode` before the chat has one
        Cli::OpenCode => title.strip_prefix("OC | ")?.trim(),
    };
    (!name.is_empty() && name != "Claude Code").then(|| name.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name(command: &str, output: &str) -> Option<String> {
        let n = |v| std::num::NonZeroU16::new(v).unwrap();
        let chat = ChatName::new(Some(command), Path::new("/src/acme-api"));
        let mut p = vt100::Parser::new_with_callbacks(n(24), n(80), 0, chat);
        // byte by byte: a title can be split across reads
        for b in output.as_bytes() {
            p.process(&[*b]);
        }
        p.callbacks_mut().take()
    }

    #[test]
    fn claude() {
        assert_eq!(name("claude", "\x1b]0;✳ Claude Code\x07"), None);
        assert_eq!(name("claude 'ask codex'", "\x1b]0;✳ Fix login; retry\x07").as_deref(), Some("Fix login; retry"));
        assert_eq!(name("/usr/bin/claude --continue", "\x1b]2;⠂ Fix login\x1b\\").as_deref(), Some("Fix login"));
        // quitting to the shell keeps the name
        assert_eq!(name("claude", "\x1b]0;✳ Fix login\x07\x1b]0;\x07\x1b]0;me@pc: ~/acme-api\x07").as_deref(), Some("Fix login"));
    }

    #[test]
    fn codex() {
        assert_eq!(name("codex", "\x1b]0;⠋ acme-api\x07"), None);
        assert_eq!(name("codex", "\x1b]0;⠋ Fix login | acme-api\x07").as_deref(), Some("Fix login"));
        assert_eq!(name("codex", "\x1b]0;Fix login | acme...\x07").as_deref(), Some("Fix login"));
        assert_eq!(name("codex", "\x1b]0;[ ! ] Action Required | Fix login | acme-api\x07"), None);
    }

    #[test]
    fn others() {
        assert_eq!(name("opencode", "\x1b]0;OpenCode\x07"), None);
        assert_eq!(name("opencode", "\x1b]0;OC | Fix login\x07").as_deref(), Some("Fix login"));
        assert_eq!(name("gemini", "\x1b]0;◇  Ready (acme-api)\x07"), None);
    }
}

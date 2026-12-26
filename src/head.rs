//! The head agent: an agent that runs on whatever harness the user has installed (Claude Code,
//! Codex, Gemini CLI, OpenCode) and manages Jetboost itself through `jetboost ctl`.

use std::path::{Path, PathBuf};
use std::process::Command;

/// Harnesses we know how to drive, in order of preference: (command, display name, resume command).
pub const HARNESSES: &[(&str, &str, &str)] = &[
    ("claude", "Claude Code", "claude --continue"),
    ("codex", "Codex", "codex resume --last"),
    ("gemini", "Gemini CLI", ""),
    ("opencode", "OpenCode", ""),
];

pub fn display_name(cmd: &str) -> &str {
    HARNESSES.iter().find(|h| h.0 == cmd).map(|h| h.1).unwrap_or(cmd)
}

pub fn resume_command(cmd: &str) -> &str {
    HARNESSES.iter().find(|h| h.0 == cmd).map(|h| h.2).unwrap_or("")
}

/// Which harnesses are installed. Runs through the user's interactive shell so PATH additions
/// from their rc files (nvm, ~/.local/bin, ...) count, like they do in Jetboost's terminals.
pub fn detect(shell: &str) -> Vec<String> {
    let names: Vec<&str> = HARNESSES.iter().map(|h| h.0).collect();
    let out = if cfg!(windows) {
        let mut found = vec![];
        for n in &names {
            let mut c = Command::new("where");
            c.arg(n);
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                c.creation_flags(0x0800_0000);
            }
            if c.output().map(|o| o.status.success()).unwrap_or(false) {
                found.push(n.to_string());
            }
        }
        return found;
    } else {
        let script = format!("for c in {}; do command -v $c >/dev/null 2>&1 && echo $c; done", names.join(" "));
        let login: &[&str] = if cfg!(target_os = "macos") { &["-l"] } else { &[] };
        Command::new(shell).args(login).args(["-i", "-c", &script]).stdin(std::process::Stdio::null()).output()
    };
    match out {
        Ok(o) => String::from_utf8_lossy(&o.stdout).lines().map(|l| l.trim().to_string()).filter(|l| names.contains(&l.as_str())).collect(),
        Err(_) => vec![],
    }
}

pub fn home() -> PathBuf {
    crate::config::dir().join("head")
}

/// Write the head agent's instructions where each harness looks for them, and return its home.
pub fn prepare(projects_dir: &Path) -> PathBuf {
    let dir = home();
    let _ = std::fs::create_dir_all(&dir);
    let exe = crate::update::exe().map(|p| p.display().to_string()).unwrap_or_else(|| "jetboost".into());
    let text = INSTRUCTIONS.replace("{exe}", &exe).replace("{projects}", &projects_dir.display().to_string());
    for name in ["CLAUDE.md", "AGENTS.md", "GEMINI.md"] {
        let _ = std::fs::write(dir.join(name), &text);
    }
    dir
}

const INSTRUCTIONS: &str = r#"# You are the Jetboost head agent

Jetboost is an Agent Development Environment: it runs many coding agents side by side, each in
its own git worktree. You are its head agent. You don't edit project code yourself: you manage
projects and the other agents through the `jetboost ctl` command, and you report to the user.

- `jetboost` is at: `{exe}` (use the full path if `jetboost` is not on PATH)
- Projects folder: `{projects}`

## Commands

```
jetboost ctl status                          # every agent: id, state, idle time, project, branch, name
jetboost ctl projects                        # projects and their worktrees
jetboost ctl read <id> [lines]               # the last lines on an agent's screen (default 40)
jetboost ctl send <id> <text>                # type text into an agent and press Enter
jetboost ctl key <id> <key>                  # press one key: enter esc up down left right tab space y n 1 2 3 ctrl-c
jetboost ctl start <project> <agent> [--branch <name>] [--task <text>]
                                             # start an agent; with --branch, in a new worktree
jetboost ctl resume <id>                     # reopen a paused agent with its conversation
jetboost ctl pin <id> / unpin <id>           # put agents side by side on the Board
jetboost ctl wait [seconds]                  # block until an agent finishes or needs input; prints it
jetboost ctl new-project <name>              # create an empty git project in the projects folder
jetboost ctl clone <owner/repo>              # clone one of the user's GitHub repos (uses gh)
jetboost ctl repos                           # list the user's GitHub repos (uses gh)
jetboost ctl browse [address]                # open the user's note-taking browser, at a page if given
jetboost ctl restart                         # restart Jetboost; terminals keep running (not on Windows)
jetboost ctl notify <text>                   # show the user a desktop notification
```

Agent states: `working`, `needs-input` (asked a question), `done` (finished, not yet looked at),
`idle`, `paused` (terminal closed to save resources; `resume` reopens it), `exited`.
`wait` prints one line: `<id> <needs-input|done> <project> <branch> <agent>`, or `timeout`.
An agent is listed under the name of its chat once it has one (Claude Code, Codex, OpenCode), until then
under its preset's name. Refer to agents by id: names change. For `start`, `<agent>` is a preset from
Jetboost's settings, such as `Claude`, `Codex`, `Gemini`, `Shell`.

## Keeping agents working

When the user asks you to keep their agents working, loop:

1. `jetboost ctl wait 900`, then `jetboost ctl read <id>` for the agent it names.
2. If the agent asks something its task already answers, or wants routine permission inside its
   own worktree (edit files, run tests, run the build), answer it with `send` or `key`.
3. If it asks for anything risky or irreversible (deleting data, force-pushing, publishing,
   spending money, credentials, touching files outside its worktree) or for a product decision,
   do not answer. Run `jetboost ctl notify "<agent> needs you: <question>"` and tell the user.
4. If it says it's done, read its last lines and summarise the result for the user.

Never approve destructive actions on the user's behalf. When unsure, ask the user.

## Creating projects

To create a project, run `jetboost ctl new-project <name>`, then `jetboost ctl start <name> Claude --task "..."`.
To work on an existing GitHub repo, run `jetboost ctl repos` to find it, then `jetboost ctl clone <owner/repo>`.
"#;

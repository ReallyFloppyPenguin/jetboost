//! Reopening an agent in the chat it was in.
//!
//! `claude --continue` opens the newest chat in a folder, so agents that share a worktree would
//! all get the same one. Claude Code notes which chat each running process is in (in
//! `~/.claude/sessions/<pid>.json`), so that is remembered per agent and that chat is reopened.
//! When an agent's own chat isn't known and others share its folder, its CLI asks which to open.

use crate::procs::{process_table, Proc};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// Which chat to reopen.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Which<'a> {
    Chat(&'a str),
    /// the newest in the folder
    Latest,
    /// let the user pick
    Ask,
}

/// `chat`: the agent's own chat. `taken`: another agent has it open. `shared`: other agents of
/// the same kind are in the same folder.
pub fn which(chat: Option<&str>, taken: bool, shared: bool) -> Which<'_> {
    match chat {
        Some(c) if !taken => Which::Chat(c),
        None if !shared => Which::Latest,
        _ => Which::Ask,
    }
}

/// The command that reopens an agent's chat, falling back to a fresh one when there is none to
/// continue (e.g. the agent was opened but never sent a message).
pub fn command(resume: &str, fresh: &str, cwd: &Path, which: Which) -> String {
    command_in(&claude_dir(), resume, fresh, cwd, which)
}

fn command_in(claude: &Path, resume: &str, fresh: &str, cwd: &Path, which: Which) -> String {
    if fresh.trim().is_empty() || resume.trim() == fresh.trim() {
        return resume.to_string();
    }
    if cli(fresh) == "claude" {
        let projects = claude.join("projects");
        let any = match which {
            Which::Chat(id) => std::fs::read_dir(&projects)
                .is_ok_and(|mut it| it.any(|d| d.is_ok_and(|d| d.path().join(format!("{id}.jsonl")).is_file()))),
            // chats are kept in a folder named after the cwd, with non-alphanumerics as '-'
            _ => {
                let key: String = cwd.to_string_lossy().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
                std::fs::read_dir(projects.join(key))
                    .is_ok_and(|mut it| it.any(|e| e.is_ok_and(|e| e.path().extension().is_some_and(|x| x == "jsonl"))))
            }
        };
        if !any {
            return fresh.to_string();
        }
    }
    let resume = pointed_at(resume, which);
    if cfg!(windows) {
        format!("{resume}; if (-not $?) {{ {fresh} }}")
    } else {
        format!("{resume} || {fresh}")
    }
}

/// Change "the latest chat" in a resume command to `which`. Commands we don't know stay as they are.
fn pointed_at(resume: &str, which: Which) -> String {
    let words: Vec<&str> = resume.split(' ').collect();
    let (latest, flag): (&[&str], &str) = match cli(resume).as_str() {
        "claude" => (&["--continue", "-c"], "--resume"),
        "codex" if words.contains(&"resume") => (&["--last"], ""),
        _ => return resume.to_string(),
    };
    let new = match which {
        Which::Latest => return resume.to_string(),
        Which::Chat(id) => format!("{flag} {id}"),
        Which::Ask => flag.to_string(),
    };
    let words: Vec<&str> = words.into_iter().map(|w| if latest.contains(&w) { new.trim() } else { w }).filter(|w| !w.is_empty()).collect();
    words.join(" ")
}

/// The program a command line runs, without its folder or extension.
pub fn cli(command: &str) -> String {
    let first = command.split_whitespace().next().unwrap_or_default();
    let base = first.rsplit(['/', '\\']).next().unwrap_or(first).to_lowercase();
    base.trim_end_matches(".exe").trim_end_matches(".cmd").to_string()
}

fn claude_dir() -> PathBuf {
    std::env::var_os("CLAUDE_CONFIG_DIR")
        .filter(|d| !d.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| dirs::home_dir().unwrap_or_default().join(".claude"))
}

/// A running Claude Code and the chat it's in.
struct Running {
    pid: u32,
    /// tells apart two processes that got the same pid
    started: String,
    chat: String,
}

/// Finds out which chat each agent is in.
#[derive(Default)]
pub struct Watch {
    /// The parents of each running Claude Code, nearest first. Looked up once per process, as
    /// listing processes is slow on Windows. Empty = not Claude Code (a leftover file).
    parents: HashMap<(u32, String), Vec<u32>>,
}

impl Watch {
    /// `agents`: each agent's id and its terminal's root process. Returns (agent, chat).
    pub fn scan(&mut self, agents: &[(u64, u32)]) -> Vec<(u64, String)> {
        let running = running(&claude_dir().join("sessions"));
        self.parents.retain(|k, _| running.iter().any(|r| r.pid == k.0 && r.started == k.1));
        if running.iter().any(|r| !self.parents.contains_key(&(r.pid, r.started.clone()))) {
            let Some(table) = process_table() else { return vec![] };
            for r in &running {
                self.parents.entry((r.pid, r.started.clone())).or_insert_with(|| parents(r.pid, &table));
            }
        }
        agents.iter().filter_map(|(id, root)| Some((*id, self.chat_under(*root, &running)?))).collect()
    }

    /// The chat of the Claude Code nearest to `root`: agents can start more of them as helpers.
    fn chat_under(&self, root: u32, running: &[Running]) -> Option<String> {
        running
            .iter()
            .filter_map(|r| {
                let depth = self.parents.get(&(r.pid, r.started.clone()))?.iter().position(|p| *p == root)?;
                Some((depth, &r.chat))
            })
            .min_by_key(|(depth, _)| *depth)
            .map(|(_, chat)| chat.clone())
    }
}

fn running(dir: &Path) -> Vec<Running> {
    let Ok(files) = std::fs::read_dir(dir) else { return vec![] };
    files
        .flatten()
        .filter(|f| f.path().extension().is_some_and(|x| x == "json"))
        .filter_map(|f| parse(&std::fs::read_to_string(f.path()).ok()?))
        .collect()
}

fn parse(text: &str) -> Option<Running> {
    let v: serde_json::Value = serde_json::from_str(text).ok()?;
    let chat = v["sessionId"].as_str()?;
    // it ends up in a command line
    if chat.is_empty() || chat.starts_with('-') || !chat.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
        return None;
    }
    Some(Running { pid: v["pid"].as_u64()?.try_into().ok()?, started: v["startedAt"].to_string(), chat: chat.into() })
}

fn parents(pid: u32, table: &[Proc]) -> Vec<u32> {
    let find = |pid: u32| table.iter().find(|p| p.pid == pid);
    let mut out = vec![];
    let mut at = find(pid).filter(|p| p.args.to_lowercase().contains("claude"));
    while let Some(p) = at {
        if p.ppid == 0 || out.contains(&p.ppid) {
            break;
        }
        out.push(p.ppid);
        at = find(p.ppid);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: &str = "0293eb55-2bf7-43d2-8604-4f7f4cad7459";
    const B: &str = "e4ce7edb-2bf7-43d2-8604-4f7f4cad7459";

    #[test]
    fn points_at_the_right_chat() {
        assert_eq!(pointed_at("claude --continue", Which::Chat(A)), format!("claude --resume {A}"));
        assert_eq!(pointed_at("claude --model opus -c", Which::Chat(A)), format!("claude --model opus --resume {A}"));
        assert_eq!(pointed_at("claude --continue", Which::Ask), "claude --resume");
        assert_eq!(pointed_at("claude --continue", Which::Latest), "claude --continue");
        assert_eq!(pointed_at("codex resume --last", Which::Ask), "codex resume");
        // a command of the user's own
        assert_eq!(pointed_at("my-claude --continue", Which::Ask), "my-claude --continue");
        assert_eq!(pointed_at("aider --restore-chat-history", Which::Ask), "aider --restore-chat-history");
    }

    #[test]
    fn never_opens_someone_elses_chat() {
        assert_eq!(which(Some(A), false, true), Which::Chat(A));
        assert_eq!(which(Some(A), true, true), Which::Ask);
        assert_eq!(which(None, false, true), Which::Ask);
        assert_eq!(which(None, false, false), Which::Latest);
    }

    #[test]
    fn falls_back_to_fresh() {
        let dir = std::env::temp_dir().join(format!("jetboost-resume-{}", std::process::id()));
        let project = dir.join("projects/-src-acme-api");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::write(project.join(format!("{A}.jsonl")), "").unwrap();
        let claude = |cwd: &str, w| command_in(&dir, "claude --continue", "claude", Path::new(cwd), w);
        assert!(claude("/src/acme-api", Which::Chat(A)).starts_with(&format!("claude --resume {A}")));
        // never sent a message, so nothing was saved
        assert_eq!(claude("/src/acme-api", Which::Chat(B)), "claude");
        assert!(claude("/src/acme-api", Which::Latest).starts_with("claude --continue"));
        assert_eq!(claude("/src/other", Which::Latest), "claude");
        let _ = std::fs::remove_dir_all(&dir);
        // other agents: try to resume, start fresh if that fails
        let codex = command("codex resume --last", "codex", Path::new("/src"), Which::Latest);
        assert!(codex == "codex resume --last || codex" || codex == "codex resume --last; if (-not $?) { codex }");
    }

    #[test]
    fn tells_agents_in_one_folder_apart() {
        let proc = |pid, ppid, args: &str| Proc { pid, ppid, tty: "?".into(), args: args.into() };
        let table = [
            proc(10, 1, "jetboost"),
            proc(20, 10, "bash -i -c claude"),
            proc(21, 20, "claude"),
            proc(22, 21, "bash -c claude"),
            proc(23, 22, "claude -p hi"), // started by the first agent
            proc(30, 10, "bash -i -c claude"),
            proc(31, 30, "claude"),
            proc(40, 30, "vim"), // has the pid of a Claude Code that crashed
        ];
        let entry = |pid: u32, chat: &str| parse(&format!(r#"{{"pid":{pid},"sessionId":"{chat}","startedAt":{pid}}}"#)).unwrap();
        let running = [entry(23, "helper"), entry(21, A), entry(40, "gone"), entry(31, B)];
        let mut w = Watch::default();
        for r in &running {
            w.parents.insert((r.pid, r.started.clone()), parents(r.pid, &table));
        }
        assert_eq!(w.chat_under(20, &running).as_deref(), Some(A));
        assert_eq!(w.chat_under(30, &running).as_deref(), Some(B));
        assert_eq!(w.chat_under(50, &running), None);
        assert!(parse(r#"{"pid":1,"sessionId":"a; rm -r x","startedAt":1}"#).is_none());
    }
}

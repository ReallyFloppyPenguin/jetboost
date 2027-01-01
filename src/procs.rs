//! Is an agent running background jobs? Used before pausing an idle agent.
//!
//! The terminal's root process is the shell; its child is the agent. Anything else that is
//! still alive in that terminal is work the agent started (a dev server, a test watcher, a
//! build), except the agent's own helpers: MCP servers and re-execs of the agent binary.
//! Jobs that detached from the process tree (`(cmd &)`, `nohup`) still hold the terminal, so on
//! Unix every process on the same TTY counts too.

use std::collections::{HashMap, HashSet};
use std::process::Command;

pub struct Proc {
    pub pid: u32,
    pub ppid: u32,
    pub tty: String,
    pub args: String,
}

/// `root`: the shell's pid. `agent_cmd`: the command the agent was started with.
/// Errs on the side of "busy" when the process table can't be read.
pub fn has_background_jobs(root: u32, agent_cmd: &str) -> bool {
    let Some(table) = process_table() else { return true };
    let agent_name = agent_cmd
        .split_whitespace()
        .next()
        .map(|w| w.rsplit(['/', '\\']).next().unwrap_or(w).to_lowercase())
        .unwrap_or_default();
    let is_helper = |args: &str| {
        let a = args.to_lowercase();
        a.contains("mcp") || (!agent_name.is_empty() && a.contains(&agent_name))
    };

    let mut children: HashMap<u32, Vec<&Proc>> = HashMap::new();
    for p in &table {
        children.entry(p.ppid).or_default().push(p);
    }
    // walk the tree: depth 1 is the agent itself; helpers and everything under them are fine
    let mut accounted: HashSet<u32> = HashSet::from([root]);
    let mut stack: Vec<(u32, usize)> = vec![(root, 0)];
    while let Some((pid, depth)) = stack.pop() {
        for c in children.get(&pid).map(Vec::as_slice).unwrap_or(&[]) {
            if depth >= 1 && !is_helper(&c.args) {
                return true;
            }
            accounted.insert(c.pid);
            if depth == 0 || !is_helper(&c.args) {
                stack.push((c.pid, depth + 1));
            } else {
                mark_subtree(c.pid, &children, &mut accounted);
            }
        }
    }
    // anything else still attached to the same terminal
    let tty = table.iter().find(|p| p.pid == root).map(|p| p.tty.clone()).unwrap_or_default();
    if tty.is_empty() || tty == "?" || tty == "??" {
        return false;
    }
    table.iter().any(|p| p.tty == tty && !accounted.contains(&p.pid) && !is_helper(&p.args))
}

fn mark_subtree(pid: u32, children: &HashMap<u32, Vec<&Proc>>, out: &mut HashSet<u32>) {
    let mut stack = vec![pid];
    while let Some(p) = stack.pop() {
        for c in children.get(&p).map(Vec::as_slice).unwrap_or(&[]) {
            if out.insert(c.pid) {
                stack.push(c.pid);
            }
        }
    }
}

pub fn process_table() -> Option<Vec<Proc>> {
    let out = if cfg!(windows) {
        let mut c = Command::new("powershell");
        c.args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "Get-CimInstance Win32_Process | ForEach-Object { \"$($_.ProcessId) $($_.ParentProcessId) ? $($_.CommandLine)\" }",
        ]);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            c.creation_flags(0x0800_0000);
        }
        c.output().ok()?
    } else {
        Command::new("ps").args(["-A", "-o", "pid=,ppid=,tty=,args="]).output().ok()?
    };
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    Some(
        text.lines()
            .filter_map(|l| {
                let mut it = l.split_whitespace();
                let pid = it.next()?.parse().ok()?;
                let ppid = it.next()?.parse().ok()?;
                let tty = it.next()?.to_string();
                Some(Proc { pid, ppid, tty, args: it.collect::<Vec<_>>().join(" ") })
            })
            .collect(),
    )
}

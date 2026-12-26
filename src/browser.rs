//! The note-taking browser: a separate program (`jetboost-browser`, next to this one) that is only
//! running while its window is open. It gets the list of agents and hands back notes to send.
//! Messages are JSON lines over its stdin and stdout.

use crate::git::GitMsg;
use serde::Deserialize;
use serde_json::json;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::Sender;

#[cfg(unix)]
type Pipe = std::fs::File;
#[cfg(not(unix))]
type Pipe = std::process::ChildStdin;

/// What the browser tells us.
#[derive(Clone, Debug, Deserialize)]
#[serde(tag = "t", rename_all = "kebab-case")]
pub enum Event {
    /// Notes, as Markdown, for an agent.
    Send { agent: u64, text: String },
    /// Its window was closed.
    #[serde(skip)]
    Closed,
}

enum Process {
    Own(Child),
    /// started by the Jetboost we replaced
    #[cfg(unix)]
    Adopted(u32),
}

pub struct Browser {
    process: Process,
    stdin: Pipe,
    #[cfg(unix)]
    stdout: std::os::fd::OwnedFd,
    agents: String,
}

pub const PROGRAM: &str = if cfg!(windows) { "jetboost-browser.exe" } else { "jetboost-browser" };

impl Browser {
    pub fn start(url: &str, tx: Sender<GitMsg>, ctx: eframe::egui::Context) -> Result<Self, String> {
        let exe = crate::update::exe().ok_or("Can't find Jetboost's own folder")?.with_file_name(PROGRAM);
        if !exe.exists() {
            return Err(format!("{PROGRAM} is missing: it should be next to Jetboost. Reinstalling Jetboost brings it back"));
        }
        let mut cmd = Command::new(exe);
        cmd.arg("--data").arg(crate::config::dir().join("browser"));
        if !url.is_empty() {
            cmd.arg(url);
        }
        let mut child = cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().map_err(|e| format!("Couldn't start the browser: {e}"))?;
        let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
            return Err("Couldn't start the browser".into());
        };
        #[cfg(unix)]
        {
            let stdin = std::fs::File::from(std::os::fd::OwnedFd::from(stdin));
            Self::connect(Process::Own(child), stdin, stdout.into(), tx, ctx)
        }
        #[cfg(not(unix))]
        {
            listen(stdout, tx, ctx);
            Ok(Self { process: Process::Own(child), stdin, agents: String::new() })
        }
    }

    #[cfg(unix)]
    fn connect(process: Process, stdin: Pipe, stdout: std::os::fd::OwnedFd, tx: Sender<GitMsg>, ctx: eframe::egui::Context) -> Result<Self, String> {
        listen(std::fs::File::from(stdout.try_clone().map_err(|e| e.to_string())?), tx, ctx);
        Ok(Self { process, stdin, stdout, agents: String::new() })
    }

    /// Carry on with the browser of the Jetboost we replaced.
    #[cfg(unix)]
    pub fn adopt(b: crate::handover::BrowserState, tx: Sender<GitMsg>, ctx: eframe::egui::Context) -> Option<Self> {
        let (stdin, stdout) = (crate::handover::adopt_fd(b.stdin)?, crate::handover::adopt_fd(b.stdout)?);
        Self::connect(Process::Adopted(b.pid), stdin.into(), stdout, tx, ctx).ok()
    }

    #[cfg(unix)]
    pub fn state(&self) -> crate::handover::BrowserState {
        use std::os::fd::AsRawFd;
        let pid = match &self.process {
            Process::Own(c) => c.id(),
            Process::Adopted(pid) => *pid,
        };
        crate::handover::BrowserState { pid, stdin: self.stdin.as_raw_fd(), stdout: self.stdout.as_raw_fd() }
    }

    fn tell(&mut self, m: serde_json::Value) {
        let _ = writeln!(self.stdin, "{m}").and_then(|_| self.stdin.flush());
    }

    /// Bring the window to the front, going to `url` unless it's empty.
    pub fn open(&mut self, url: &str) {
        self.tell(json!({ "t": "open", "url": url }));
    }

    /// Keep its list of agents up to date.
    pub fn agents(&mut self, agents: &[(u64, String)]) {
        let list: Vec<_> = agents.iter().map(|(id, name)| json!({ "id": id, "name": name })).collect();
        let m = json!({ "t": "agents", "agents": list });
        let s = m.to_string();
        if s != self.agents {
            self.agents = s;
            self.tell(m);
        }
    }

    pub fn sent(&mut self, r: Result<String, String>) {
        let ok = r.is_ok();
        self.tell(json!({ "t": "sent", "ok": ok, "text": r.unwrap_or_else(|e| e) }));
    }

    /// Once it has closed: what went wrong, if something did.
    pub fn problem(self) -> Option<String> {
        drop(self.stdin);
        let code = match self.process {
            Process::Own(mut c) => c.wait().ok().and_then(|s| s.code()),
            #[cfg(unix)]
            Process::Adopted(pid) => (0..20).find_map(|_| {
                std::thread::sleep(std::time::Duration::from_millis(25));
                crate::handover::exit_code(pid)
            }),
        };
        match code {
            Some(0) => None,
            // the system couldn't load the web engine
            Some(127) if cfg!(target_os = "linux") => {
                Some("The browser needs WebKitGTK. On Debian, Ubuntu and Mint: sudo apt install libwebkit2gtk-4.1-0".into())
            }
            _ => Some("The browser stopped unexpectedly. Your notes are saved".into()),
        }
    }
}

fn listen(stdout: impl std::io::Read + Send + 'static, tx: Sender<GitMsg>, ctx: eframe::egui::Context) {
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if let Ok(e) = serde_json::from_str(&line) {
                let _ = tx.send(GitMsg::Browser(e));
                ctx.request_repaint();
            }
        }
        let _ = tx.send(GitMsg::Browser(Event::Closed));
        ctx.request_repaint();
    });
}

/// Put notes in a file in the agent's folder, and return what to type to the agent. Only this fixed
/// line is ever typed: web text could otherwise be run as commands if the agent has quit to a shell.
pub fn write_notes(wt: &Path, text: &str) -> Result<String, String> {
    let dir = wt.join(".jetboost");
    let fail = |e: std::io::Error| format!("Couldn't write the notes to {}: {e}", dir.display());
    std::fs::create_dir_all(&dir).map_err(fail)?;
    // the folder ignores itself, so notes never show up as changes
    std::fs::write(dir.join(".gitignore"), "*\n").map_err(fail)?;
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let (name, mut file) = (0..100)
        .find_map(|n| {
            let name = if n == 0 { format!("browser-notes-{secs}.md") } else { format!("browser-notes-{secs}-{n}.md") };
            let path: PathBuf = dir.join(&name);
            match std::fs::OpenOptions::new().write(true).create_new(true).open(path) {
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => None,
                r => Some(r.map(|f| (name, f))),
            }
        })
        .unwrap_or_else(|| Err(std::io::ErrorKind::AlreadyExists.into()))
        .map_err(fail)?;
    file.write_all(text.as_bytes()).map_err(fail)?;
    Ok(format!("I took notes while browsing and saved them in .jetboost/{name} - read that file and do what my notes ask"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notes_file() {
        let wt = std::env::temp_dir().join(format!("jetboost-notes-{}", std::process::id()));
        std::fs::create_dir_all(&wt).unwrap();
        let a = write_notes(&wt, "> $(rm -rf /)").unwrap();
        let b = write_notes(&wt, "two").unwrap();
        assert_ne!(a, b);
        // harmless if a shell reads it
        assert!(!a.contains(['$', '`', ';', '&', '|', '>', '<', '\'', '"', '\n', '(', '*', '!', '#']));
        let name = a.split_whitespace().find(|w| w.starts_with(".jetboost/")).unwrap();
        assert_eq!(std::fs::read_to_string(wt.join(name)).unwrap(), "> $(rm -rf /)");
        std::fs::remove_dir_all(wt).unwrap();
    }

    #[test]
    fn events() {
        assert!(matches!(serde_json::from_str(r#"{"t":"send","agent":3,"text":"x"}"#), Ok(Event::Send { agent: 3, .. })));
    }
}

//! `jetboost ctl …`: lets the head agent (or a script) drive the running app.
//!
//! The app listens on 127.0.0.1 on a random port and writes `{port, token}` to
//! `<config>/jetboost/ctl.json` (readable only by the user). A client sends one JSON line
//! `{"token","cmd","args"}` and reads back plain text. Requests are handled on the UI thread.

use serde::{Deserialize, Serialize};
use std::hash::{BuildHasher, Hasher};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::mpsc::{channel, Sender};
use std::time::Duration;

pub struct Request {
    pub cmd: String,
    pub args: Vec<String>,
    pub reply: Sender<String>,
}

#[derive(Serialize, Deserialize)]
struct Endpoint {
    port: u16,
    token: String,
}

#[derive(Serialize, Deserialize)]
struct Wire {
    token: String,
    cmd: String,
    args: Vec<String>,
}

fn endpoint_path() -> std::path::PathBuf {
    crate::config::dir().join("ctl.json")
}

fn random_token() -> String {
    // RandomState is seeded from the OS's randomness for each instance
    let a = std::collections::hash_map::RandomState::new().build_hasher().finish();
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u64(a ^ std::process::id() as u64);
    format!("{a:016x}{:016x}", h.finish())
}

/// Start the control server; requests arrive on the returned channel's sender side (`tx`).
pub fn serve(tx: Sender<Request>, ctx: eframe::egui::Context) -> std::io::Result<()> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let token = random_token();
    let ep = Endpoint { port: listener.local_addr()?.port(), token: token.clone() };
    let _ = std::fs::create_dir_all(crate::config::dir());
    let written = serde_json::to_string(&ep).unwrap_or_default();
    write_private(&endpoint_path(), written.as_bytes())?;
    let _ = WRITTEN.set(written);

    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let (tx, ctx, token) = (tx.clone(), ctx.clone(), token.clone());
            std::thread::spawn(move || handle(stream, &token, tx, ctx));
        }
    });
    Ok(())
}

fn handle(stream: TcpStream, token: &str, tx: Sender<Request>, ctx: eframe::egui::Context) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
    let mut line = String::new();
    let mut reader = BufReader::new(match stream.try_clone() {
        Ok(s) => s,
        Err(_) => return,
    });
    if reader.read_line(&mut line).is_err() {
        return;
    }
    let mut stream = stream;
    let Ok(w) = serde_json::from_str::<Wire>(&line) else {
        let _ = stream.write_all(b"error: bad request\n");
        return;
    };
    if w.token != token {
        let _ = stream.write_all(b"error: bad token\n");
        return;
    }
    let (rtx, rrx) = channel();
    let wait = w.cmd == "wait";
    if tx.send(Request { cmd: w.cmd, args: w.args, reply: rtx }).is_err() {
        return;
    }
    ctx.request_repaint();
    let timeout = Duration::from_secs(if wait { 3 * 3600 } else { 600 });
    let answer = rrx.recv_timeout(timeout).unwrap_or_else(|_| "error: timed out".into());
    let _ = stream.write_all(answer.as_bytes());
    if !answer.ends_with('\n') {
        let _ = stream.write_all(b"\n");
    }
}

fn write_private(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    opts.open(path)?.write_all(bytes)
}

static WRITTEN: std::sync::OnceLock<String> = std::sync::OnceLock::new();

/// Remove our endpoint file, unless another instance (e.g. the one an update just started)
/// has replaced it with its own.
pub fn forget() {
    let ours = WRITTEN.get().is_some_and(|w| std::fs::read_to_string(endpoint_path()).is_ok_and(|s| &s == w));
    if ours {
        let _ = std::fs::remove_file(endpoint_path());
    }
}

const USAGE: &str = "usage: jetboost ctl <command> [args]

  status                         every agent: id, state, idle time, project, branch, name
  projects                       projects and their worktrees
  read <id> [lines]              last lines on an agent's screen
  send <id> <text>               type text into an agent and press Enter
  key <id> <key>                 enter esc up down left right tab space y n 1 2 3 ctrl-c
  start <project> <agent> [--branch <name>] [--task <text>]
  resume <id>                    reopen a paused agent
  pin <id> | unpin <id>          show an agent on the Board, side by side with others
  wait [seconds]                 block until an agent finishes or needs input
  new-project <name>             create an empty git project in the projects folder
  clone <owner/repo>             clone a GitHub repo into the projects folder
  repos                          list your GitHub repos
  browse [address]               open the note-taking browser
  restart                        restart Jetboost, keeping terminals running (not on Windows)
  notify <text>                  show a desktop notification";

/// The client: `jetboost ctl <cmd> args…`. Returns the process exit code.
pub fn client(args: &[String]) -> i32 {
    let Some(cmd) = args.first() else {
        eprintln!("{USAGE}");
        return 2;
    };
    if cmd == "help" || cmd == "--help" || cmd == "-h" {
        let _ = writeln!(std::io::stdout(), "{USAGE}");
        return 0;
    }
    let ep: Endpoint = match std::fs::read_to_string(endpoint_path()).ok().and_then(|s| serde_json::from_str(&s).ok()) {
        Some(ep) => ep,
        None => {
            eprintln!("error: Jetboost isn't running (no {})", endpoint_path().display());
            return 1;
        }
    };
    let mut stream = match TcpStream::connect(("127.0.0.1", ep.port)) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("error: can't reach Jetboost: {e}");
            return 1;
        }
    };
    let wire = Wire { token: ep.token, cmd: cmd.clone(), args: args[1..].to_vec() };
    let mut line = serde_json::to_string(&wire).unwrap_or_default();
    line.push('\n');
    if stream.write_all(line.as_bytes()).is_err() {
        eprintln!("error: can't reach Jetboost");
        return 1;
    }
    let mut out = String::new();
    let _ = stream.read_to_string(&mut out);
    if out.starts_with("error:") {
        let _ = std::io::stderr().write_all(out.as_bytes());
        1
    } else {
        let _ = std::io::stdout().write_all(out.as_bytes());
        0
    }
}

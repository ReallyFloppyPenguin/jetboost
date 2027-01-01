//! Restarting Jetboost without stopping what runs in it, so an update doesn't kill anyone's work.
//!
//! On Linux and macOS the new Jetboost replaces this one inside the same process (`exec`). The
//! terminals' file descriptors stay open across that, and their programs stay our children, so
//! they never notice. What was on screen is passed on in a private file.
//!
//! Windows can't hand a console over, so there an update waits until Jetboost is closed.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub struct TermState {
    pub id: u64,
    pub wt: PathBuf,
    pub title: String,
    pub chat: Option<String>,
    pub preset: Option<String>,
    /// "agent", "shell" or "head"
    pub kind: String,
    pub command: Option<String>,
    pub fd: i32,
    pub pid: u32,
    pub rows: u16,
    pub cols: u16,
    /// escape codes that draw the scrollback and the screen again
    pub screen: String,
    pub asking: bool,
    /// Some(true) = needs input, Some(false) = done, and nobody has looked yet
    pub attention: Option<bool>,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub struct PausedState {
    pub id: u64,
    pub wt: PathBuf,
    pub preset: Option<String>,
    pub title: String,
    pub chat: Option<String>,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub struct BrowserState {
    pub pid: u32,
    pub stdin: i32,
    pub stdout: i32,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    pub terms: Vec<TermState>,
    pub paused: Vec<PausedState>,
    pub pinned: Vec<u64>,
    pub active: Vec<(PathBuf, u64)>,
    pub selected: Option<(PathBuf, PathBuf)>,
    pub head_id: Option<u64>,
    pub next_id: u64,
    pub outbox: Vec<(u64, String)>,
    pub unreported: Vec<String>,
    pub browser: Option<BrowserState>,
}

#[cfg(unix)]
const VAR: &str = "JETBOOST_HANDOVER";

/// The state left by the Jetboost this one replaced, if it did.
pub fn take() -> Option<State> {
    #[cfg(unix)]
    {
        let path = std::env::var_os(VAR)?;
        // terminals started from here mustn't see it
        std::env::remove_var(VAR);
        let text = std::fs::read_to_string(&path);
        let _ = std::fs::remove_file(&path);
        serde_json::from_str(&text.ok()?).ok()
    }
    #[cfg(not(unix))]
    None
}

/// Become `exe`, keeping the file descriptors in `state` open. Only returns if that failed, and
/// then everything carries on as before.
#[cfg(unix)]
pub fn replace_with(exe: &std::path::Path, state: &State) -> String {
    use std::io::Write;
    use std::os::unix::{fs::OpenOptionsExt, process::CommandExt};

    let path = crate::config::dir().join(format!("handover-{}.json", std::process::id()));
    let _ = std::fs::remove_file(&path);
    // what's on people's screens is private
    let written = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)
        .and_then(|mut f| f.write_all(serde_json::to_string(state)?.as_bytes()));
    if let Err(e) = written {
        let _ = std::fs::remove_file(&path);
        return format!("couldn't save the terminals: {e}");
    }
    let mut fds: Vec<i32> = state.terms.iter().map(|t| t.fd).collect();
    fds.extend(state.browser.iter().flat_map(|b| [b.stdin, b.stdout]));
    fds.iter().for_each(|fd| keep_on_exec(*fd, true));
    // the arguments (a project to open) were dealt with when Jetboost first started
    let error = std::process::Command::new(exe).env(VAR, &path).env_remove("APPDIR").env_remove("ARGV0").exec();
    fds.iter().for_each(|fd| keep_on_exec(*fd, false));
    let _ = std::fs::remove_file(&path);
    format!("couldn't start {}: {error}", exe.display())
}

#[cfg(unix)]
fn keep_on_exec(fd: i32, keep: bool) {
    unsafe {
        let flags = libc::fcntl(fd, libc::F_GETFD);
        if flags >= 0 {
            libc::fcntl(fd, libc::F_SETFD, if keep { flags & !libc::FD_CLOEXEC } else { flags | libc::FD_CLOEXEC });
        }
    }
}

/// Take ownership of a descriptor that was handed over, if it really is open.
#[cfg(unix)]
pub fn adopt_fd(fd: i32) -> Option<std::os::fd::OwnedFd> {
    use std::os::fd::FromRawFd;
    if fd <= 2 || unsafe { libc::fcntl(fd, libc::F_GETFD) } < 0 {
        return None;
    }
    keep_on_exec(fd, false);
    Some(unsafe { std::os::fd::OwnedFd::from_raw_fd(fd) })
}

/// Has this process, taken over from the previous Jetboost, ended?
#[cfg(unix)]
pub fn exit_code(pid: u32) -> Option<i32> {
    let mut status = 0;
    match unsafe { libc::waitpid(pid as i32, &mut status, libc::WNOHANG) } {
        0 => None,
        // not our child (an AppImage can start its program in a new process): see if it exists
        -1 => (unsafe { libc::kill(pid as i32, 0) } != 0).then_some(0),
        _ if libc::WIFEXITED(status) => Some(libc::WEXITSTATUS(status)),
        _ => Some(-1),
    }
}

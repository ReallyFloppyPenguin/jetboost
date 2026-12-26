//! "Would you like to update?": checks GitHub Releases for a newer Jetboost and, where the
//! install can be replaced without admin rights, downloads it, swaps it in and restarts.
//!
//! Install kinds and how each updates:
//! - Windows setup (per-user, %LOCALAPPDATA%\Programs): run the new installer silently, restart.
//!   With terminals open it runs when Jetboost is closed instead: Windows can't keep them open.
//! - Windows zip / Linux tar.gz / AppImage / macOS .app in a folder you own: replace in place, restart.
//!   Terminals keep running across the restart, except on Windows (see handover.rs).
//! - Linux .deb (in /usr/bin) or anything else not writable: download the package and hand it to the
//!   system's installer, or open the release page.

use crate::git::GitMsg;
use serde::Deserialize;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc::Sender;

const LATEST: &str = "https://api.github.com/repos/ReallyFloppyPenguin/jetboost/releases/latest";

#[derive(Clone, Debug, Deserialize)]
pub struct Asset {
    pub name: String,
    pub browser_download_url: String,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Release {
    pub tag_name: String,
    pub html_url: String,
    #[serde(default)]
    pub assets: Vec<Asset>,
}

impl Release {
    pub fn version(&self) -> &str {
        self.tag_name.trim_start_matches('v')
    }
}

/// The running version (a debug build can pretend to be older, to try the update flow).
pub fn current() -> String {
    if cfg!(debug_assertions) {
        if let Ok(v) = std::env::var("JETBOOST_PRETEND_VERSION") {
            return v;
        }
    }
    env!("CARGO_PKG_VERSION").to_string()
}

fn parse(v: &str) -> Vec<u64> {
    v.trim_start_matches('v').split(['.', '-', '+']).take(3).map(|p| p.parse().unwrap_or(0)).collect()
}

pub fn is_newer(latest: &str, current: &str) -> bool {
    parse(latest) > parse(current)
}

fn quiet(c: &mut Command) -> &mut Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000);
    }
    c
}

fn curl(args: &[&str]) -> Result<Vec<u8>, String> {
    let out = quiet(Command::new("curl").args(["-fsSL", "--retry", "2", "-A", "jetboost"]).args(args))
        .output()
        .map_err(|e| format!("could not run curl: {e}"))?;
    if out.status.success() {
        Ok(out.stdout)
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

fn latest() -> Result<Release, String> {
    serde_json::from_slice(&curl(&[LATEST])?).map_err(|e| e.to_string())
}

/// Look for a newer release in the background. `manual` reports "up to date" too.
pub fn check(manual: bool, tx: Sender<GitMsg>, ctx: eframe::egui::Context) {
    std::thread::spawn(move || {
        let r = latest().map(|rel| is_newer(rel.version(), &current()).then_some(rel));
        let _ = tx.send(GitMsg::Update { result: r, manual });
        ctx.request_repaint();
    });
}

/// How this copy of Jetboost was installed.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Install {
    WindowsSetup,
    WindowsZip,
    AppImage,
    LinuxArchive,
    LinuxDeb,
    MacApp,
    /// Can't replace it ourselves: open the release page.
    Manual,
}

fn writable(dir: &Path) -> bool {
    let probe = dir.join(".jetboost-write-test");
    let ok = std::fs::write(&probe, b"").is_ok();
    let _ = std::fs::remove_file(probe);
    ok
}

pub fn exe() -> Option<PathBuf> {
    // inside an AppImage this is the program in its mount, not the AppImage
    let p = std::env::current_exe().ok()?;
    let p = p.to_string_lossy().strip_suffix(" (deleted)").map(PathBuf::from).unwrap_or(p);
    p.canonicalize().ok().or(Some(p))
}

/// The .app bundle the running binary lives in (…/Jetboost.app/Contents/MacOS/jetboost).
fn mac_bundle(exe: &Path) -> Option<PathBuf> {
    let b = exe.parent()?.parent()?.parent()?;
    (b.extension().is_some_and(|e| e == "app")).then(|| b.to_path_buf())
}

/// Worked out once: it probes the disk, and the prompt asks every frame.
pub fn install_kind() -> Install {
    static KIND: std::sync::OnceLock<Install> = std::sync::OnceLock::new();
    *KIND.get_or_init(detect_install)
}

fn detect_install() -> Install {
    let Some(exe) = exe() else { return Install::Manual };
    let dir = exe.parent().map(Path::to_path_buf).unwrap_or_default();
    if cfg!(windows) {
        let programs = dirs::data_local_dir().map(|d| d.join("Programs"));
        if programs.is_some_and(|p| exe.starts_with(p)) && dir.join("unins000.exe").exists() {
            return Install::WindowsSetup;
        }
        return if writable(&dir) { Install::WindowsZip } else { Install::Manual };
    }
    if cfg!(target_os = "macos") {
        return match mac_bundle(&exe) {
            Some(b) if b.parent().is_some_and(writable) => Install::MacApp,
            _ => Install::Manual,
        };
    }
    if let Some(a) = std::env::var_os("APPIMAGE").map(PathBuf::from) {
        return if a.parent().is_some_and(writable) { Install::AppImage } else { Install::Manual };
    }
    if exe.starts_with("/usr") {
        return Install::LinuxDeb;
    }
    if writable(&dir) {
        Install::LinuxArchive
    } else {
        Install::Manual
    }
}

/// What the Update button will do, for the prompt's small print.
pub fn describe(kind: Install) -> &'static str {
    match kind {
        Install::LinuxDeb => "Jetboost will download the new .deb and open it in your software installer.",
        Install::Manual => "Jetboost will open the download page.",
        Install::WindowsSetup | Install::WindowsZip => "Nothing you have running is stopped: with terminals open, the new version starts the next time you open Jetboost.",
        _ => "Jetboost will download it and restart. Everything in your terminals keeps running.",
    }
}

fn asset_name(kind: Install, v: &str) -> Option<String> {
    Some(match kind {
        Install::WindowsSetup => format!("Jetboost-{v}-windows-x64-setup.exe"),
        Install::WindowsZip => format!("Jetboost-{v}-windows-x64.zip"),
        Install::AppImage => format!("Jetboost-{v}-linux-x64.AppImage"),
        Install::LinuxArchive => format!("Jetboost-{v}-linux-x64.tar.gz"),
        Install::LinuxDeb => format!("jetboost_{v}_amd64.deb"),
        Install::MacApp => format!("Jetboost-{v}-macos-universal.zip"),
        Install::Manual => return None,
    })
}

/// What happened after an update ran.
pub enum Outcome {
    /// The new version is in place at this path: switch to it.
    Restart(PathBuf),
    /// Windows setup: runs once Jetboost has quit. The path is what to start afterwards.
    #[cfg_attr(not(windows), allow(dead_code))]
    Setup { installer: PathBuf, exe: PathBuf },
    /// Handed off to the system (installer or browser); keep running.
    HandedOff(String),
}

/// Download and install `rel`. Runs on a background thread.
pub fn apply(rel: Release, tx: Sender<GitMsg>, ctx: eframe::egui::Context) {
    std::thread::spawn(move || {
        let r = install(&rel);
        let _ = tx.send(GitMsg::Updated(r));
        ctx.request_repaint();
    });
}

fn install(rel: &Release) -> Result<Outcome, String> {
    let kind = install_kind();
    let v = rel.version();
    let asset = asset_name(kind, v).and_then(|n| rel.assets.iter().find(|a| a.name == n).cloned());
    let Some(asset) = asset else {
        crate::views::open_folder(Path::new(&rel.html_url));
        return Ok(Outcome::HandedOff("Opened the download page".into()));
    };
    let work = std::env::temp_dir().join(format!("jetboost-update-{v}"));
    let _ = std::fs::remove_dir_all(&work);
    std::fs::create_dir_all(&work).map_err(|e| e.to_string())?;
    let file = work.join(&asset.name);
    let file_s = file.to_string_lossy().to_string();
    curl(&["-o", &file_s, &asset.browser_download_url])?;
    verify(rel, &asset.name, &file)?;
    let exe = exe().ok_or("can't find the running program")?;

    match kind {
        Install::WindowsSetup => {
            Ok(Outcome::Setup { installer: file, exe })
        }
        Install::WindowsZip | Install::LinuxArchive => {
            extract(&file, &work)?;
            let name = if cfg!(windows) { "jetboost.exe" } else { "jetboost" };
            let new = find(&work, name).ok_or("the download didn't contain Jetboost")?;
            // the browser first: if that fails, the old Jetboost is still in place
            if let Some(b) = find(&work, crate::browser::PROGRAM) {
                replace_file(&b, &exe.with_file_name(crate::browser::PROGRAM))?;
            }
            replace_file(&new, &exe)?;
            Ok(Outcome::Restart(exe))
        }
        Install::AppImage => {
            let target = PathBuf::from(std::env::var_os("APPIMAGE").ok_or("not an AppImage")?);
            replace_file(&file, &target)?;
            Ok(Outcome::Restart(target))
        }
        Install::MacApp => {
            let bundle = mac_bundle(&exe).ok_or("not inside an .app")?;
            let out = work.join("new");
            run(Command::new("ditto").args(["-x", "-k"]).arg(&file).arg(&out))?;
            let new = std::fs::read_dir(&out)
                .map_err(|e| e.to_string())?
                .flatten()
                .map(|e| e.path())
                .find(|p| p.extension().is_some_and(|e| e == "app"))
                .ok_or("the download didn't contain Jetboost.app")?;
            let old = work.join("old.app");
            std::fs::rename(&bundle, &old).map_err(|e| e.to_string())?;
            if let Err(e) = std::fs::rename(&new, &bundle) {
                let _ = std::fs::rename(&old, &bundle);
                return Err(e.to_string());
            }
            Ok(Outcome::Restart(bundle.join("Contents/MacOS/jetboost")))
        }
        Install::LinuxDeb => {
            // Installing system packages needs the user's say-so: let their installer ask.
            let dest = dirs::download_dir().unwrap_or_else(|| work.clone()).join(&asset.name);
            std::fs::copy(&file, &dest).map_err(|e| e.to_string())?;
            crate::views::open_folder(&dest);
            Ok(Outcome::HandedOff(format!("Downloaded {} — install it to finish updating", dest.display())))
        }
        Install::Manual => unreachable!(),
    }
}

/// Check the download against the release's SHA256SUMS.txt when it has one.
fn verify(rel: &Release, name: &str, file: &Path) -> Result<(), String> {
    let Some(sums) = rel.assets.iter().find(|a| a.name == "SHA256SUMS.txt") else { return Ok(()) };
    let text = String::from_utf8(curl(&[&sums.browser_download_url])?).map_err(|e| e.to_string())?;
    let Some(want) = text.lines().find_map(|l| {
        let mut it = l.split_whitespace();
        let (h, n) = (it.next()?, it.next()?);
        (n.trim_start_matches('*') == name).then(|| h.to_lowercase())
    }) else {
        return Ok(());
    };
    let got = sha256(file)?;
    if got == want {
        Ok(())
    } else {
        Err("the download didn't match its checksum".into())
    }
}

fn sha256(file: &Path) -> Result<String, String> {
    let f = file.to_string_lossy().to_string();
    let out = if cfg!(windows) {
        quiet(Command::new("certutil").args(["-hashfile", &f, "SHA256"])).output()
    } else if cfg!(target_os = "macos") {
        Command::new("shasum").args(["-a", "256", &f]).output()
    } else {
        Command::new("sha256sum").arg(&f).output()
    }
    .map_err(|e| e.to_string())?;
    let text = String::from_utf8_lossy(&out.stdout);
    // sha256sum/shasum: "<hash>  <file>"; certutil: the hash on its own line
    text.lines()
        .map(|l| l.split_whitespace().next().unwrap_or("").to_lowercase())
        .find(|h| h.len() == 64 && h.chars().all(|c| c.is_ascii_hexdigit()))
        .ok_or_else(|| "could not checksum the download".into())
}

fn run(c: &mut Command) -> Result<(), String> {
    let out = quiet(c).output().map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

/// tar handles .tar.gz everywhere, and .zip on Windows 10+.
fn extract(archive: &Path, into: &Path) -> Result<(), String> {
    let flags = if archive.extension().is_some_and(|e| e == "zip") { "-xf" } else { "-xzf" };
    run(Command::new("tar").arg(flags).arg(archive).arg("-C").arg(into))
}

fn find(dir: &Path, name: &str) -> Option<PathBuf> {
    for e in std::fs::read_dir(dir).ok()?.flatten() {
        let p = e.path();
        if p.is_dir() {
            if let Some(f) = find(&p, name) {
                return Some(f);
            }
        } else if p.file_name().is_some_and(|n| n == name) {
            return Some(p);
        }
    }
    None
}

/// Swap in a new executable. The running file is moved aside first (allowed on every OS,
/// including Windows), so a failure part-way leaves the old version in place.
fn replace_file(new: &Path, target: &Path) -> Result<(), String> {
    let staged = target.with_extension("new");
    let old = target.with_extension("old");
    std::fs::copy(new, &staged).map_err(|e| format!("could not write {}: {e}", staged.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&staged, std::fs::Permissions::from_mode(0o755));
    }
    let _ = std::fs::remove_file(&old);
    let had = target.exists();
    if had {
        std::fs::rename(target, &old).map_err(|e| e.to_string())?;
    }
    if let Err(e) = std::fs::rename(&staged, target) {
        if had {
            let _ = std::fs::rename(&old, target);
        }
        return Err(e.to_string());
    }
    if !cfg!(windows) {
        let _ = std::fs::remove_file(&old);
    }
    Ok(())
}

/// Start the new version next to this one, which is about to quit.
pub fn launch(exe: &Path) -> Result<(), String> {
    let mut c = Command::new(exe);
    // The new process must not inherit our AppImage mount details.
    c.env_remove("APPDIR").env_remove("ARGV0");
    c.spawn().map(|_| ()).map_err(|e| e.to_string())
}

/// Windows: wait for us to quit, install silently, then start the new version if asked to.
pub fn run_setup(installer: &Path, start: Option<&Path>) -> Result<(), String> {
    let mut script = format!(
        "Start-Sleep -Seconds 2; Start-Process -Wait -FilePath '{}' -ArgumentList '/VERYSILENT','/SUPPRESSMSGBOXES','/NORESTART'",
        ps_quote(&installer.to_string_lossy())
    );
    if let Some(exe) = start {
        script += &format!("; Start-Process -FilePath '{}'", ps_quote(&exe.to_string_lossy()));
    }
    quiet(Command::new("powershell").args(["-NoProfile", "-WindowStyle", "Hidden", "-Command", &script])).spawn().map(|_| ()).map_err(|e| e.to_string())
}

/// The program to start for a Jetboost like this one, even if an update has replaced its file.
pub fn program() -> Option<PathBuf> {
    if let Some(a) = std::env::var_os("APPIMAGE") {
        return Some(a.into());
    }
    let exe = std::env::current_exe().ok()?;
    // Linux marks a replaced file this way
    Some(match exe.to_string_lossy().strip_suffix(" (deleted)") {
        Some(p) => PathBuf::from(p),
        None => exe,
    })
}

/// Has a package manager put a new version where this one was started from?
pub fn replaced() -> bool {
    cfg!(target_os = "linux")
        && std::env::var_os("APPIMAGE").is_none()
        && std::env::current_exe().is_ok_and(|e| e.to_string_lossy().ends_with(" (deleted)"))
        && program().is_some_and(|p| p.exists())
}

fn ps_quote(s: &str) -> String {
    s.replace('\'', "''")
}

/// Remove the previous executables left behind by a Windows in-place update.
pub fn cleanup() {
    if let Some(exe) = exe() {
        let _ = std::fs::remove_file(exe.with_extension("old"));
        let _ = std::fs::remove_file(exe.with_file_name(crate::browser::PROGRAM).with_extension("old"));
    }
}

#[cfg(test)]
mod tests {
    use super::is_newer;

    #[test]
    fn versions() {
        assert!(is_newer("0.1.2", "0.1.1"));
        assert!(is_newer("v0.2.0", "0.1.9"));
        assert!(is_newer("1.0.0", "0.10.0"));
        assert!(!is_newer("0.1.1", "0.1.1"));
        assert!(!is_newer("0.1.0", "0.1.1"));
    }
}

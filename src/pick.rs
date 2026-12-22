//! Native "choose a folder" dialogs through the OS's own tools, so Jetboost doesn't link a GUI
//! toolkit for one dialog: zenity or kdialog on Linux, AppleScript on macOS, WinForms on Windows.

use std::path::{Path, PathBuf};
use std::process::Command;

/// Show a folder picker and block until it closes. Ok(None) = cancelled.
pub fn folder(title: &str, start: Option<&Path>) -> Result<Option<PathBuf>, String> {
    let start = start.filter(|p| p.is_dir()).map(|p| p.to_string_lossy().to_string());
    let out = if cfg!(target_os = "macos") {
        let mut script = format!("POSIX path of (choose folder with prompt \"{}\"", applescript_quote(title));
        if let Some(s) = &start {
            script.push_str(&format!(" default location (POSIX file \"{}\")", applescript_quote(s)));
        }
        script.push(')');
        Command::new("osascript").args(["-e", &script]).output()
    } else if cfg!(windows) {
        let script = format!(
            "Add-Type -AssemblyName System.Windows.Forms; $d = New-Object System.Windows.Forms.FolderBrowserDialog; \
             $d.Description = '{}'; $d.ShowNewFolderButton = $true; {} \
             if ($d.ShowDialog() -eq 'OK') {{ [Console]::Out.Write($d.SelectedPath) }}",
            title.replace('\'', "''"),
            start.as_ref().map(|s| format!("$d.SelectedPath = '{}';", s.replace('\'', "''"))).unwrap_or_default()
        );
        let mut c = Command::new("powershell");
        c.args(["-NoProfile", "-STA", "-Command", &script]);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            c.creation_flags(0x0800_0000);
        }
        c.output()
    } else {
        let dir = start.clone().unwrap_or_else(|| dirs::home_dir().unwrap_or_default().to_string_lossy().to_string());
        let zenity = Command::new("zenity")
            .args(["--file-selection", "--directory", &format!("--title={title}"), &format!("--filename={dir}/")])
            .output();
        match zenity {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                match Command::new("kdialog").args(["--getexistingdirectory", &dir, "--title", title]).output() {
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                        return Err("No folder dialog found: install zenity (or kdialog), or type the path".into())
                    }
                    other => other,
                }
            }
            other => other,
        }
    }
    .map_err(|e| e.to_string())?;
    // Every tool exits non-zero on Cancel.
    let path = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if !out.status.success() || path.is_empty() {
        return Ok(None);
    }
    Ok(Some(PathBuf::from(path)))
}

fn applescript_quote(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

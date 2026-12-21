//! Native desktop notifications without extra dependencies: each OS's own notifier is
//! invoked on a short-lived thread (notify-send, osascript, or a PowerShell toast).

use std::process::Command;

pub fn send(title: &str, body: &str) {
    let (title, body) = (title.to_string(), body.to_string());
    std::thread::spawn(move || {
        let _ = run(&title, &body);
    });
}

#[cfg(target_os = "linux")]
fn run(title: &str, body: &str) -> std::io::Result<()> {
    Command::new("notify-send").args(["--app-name=Jetboost", title, body]).status().map(|_| ())
}

#[cfg(target_os = "macos")]
fn run(title: &str, body: &str) -> std::io::Result<()> {
    let q = |s: &str| format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""));
    let script = format!("display notification {} with title {}", q(body), q(title));
    Command::new("osascript").args(["-e", &script]).status().map(|_| ())
}

#[cfg(windows)]
fn run(title: &str, body: &str) -> std::io::Result<()> {
    use std::os::windows::process::CommandExt;
    // PowerShell's own AppUserModelID is registered on every Windows 10/11 install.
    let q = |s: &str| s.replace('\'', "''").replace(['\r', '\n'], " ");
    let script = format!(
        "[Windows.UI.Notifications.ToastNotificationManager, Windows.UI.Notifications, ContentType = WindowsRuntime] > $null;\
         $t = [Windows.UI.Notifications.ToastNotificationManager]::GetTemplateContent([Windows.UI.Notifications.ToastTemplateType]::ToastText02);\
         $x = $t.GetElementsByTagName('text');\
         $x.Item(0).AppendChild($t.CreateTextNode('{}')) > $null;\
         $x.Item(1).AppendChild($t.CreateTextNode('{}')) > $null;\
         [Windows.UI.Notifications.ToastNotificationManager]::CreateToastNotifier('{{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}}\\WindowsPowerShell\\v1.0\\powershell.exe').Show([Windows.UI.Notifications.ToastNotification]::new($t))",
        q(title),
        q(body)
    );
    Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", &script])
        .creation_flags(0x0800_0000)
        .status()
        .map(|_| ())
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn run(_title: &str, _body: &str) -> std::io::Result<()> {
    Ok(())
}

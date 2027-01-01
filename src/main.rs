#![cfg_attr(all(not(debug_assertions), windows), windows_subsystem = "windows")]

mod app;
mod browser;
mod chat;
mod config;
mod ctl;
mod git;
mod github;
mod handover;
mod head;
mod notify;
mod pick;
mod procs;
mod resume;
mod session;
mod term;
mod update;
mod views;

use eframe::egui;

fn main() -> eframe::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    // release builds on Windows are GUI apps: reconnect to the console for command-line use
    #[cfg(windows)]
    if args.len() > 1 && (args[1] == "ctl" || args[1].starts_with('-')) {
        attach_console();
    }
    match args.get(1).map(String::as_str) {
        // `jetboost ctl …` drives the running app (used by the head agent)
        Some("ctl") => {
            std::process::exit(ctl::client(&args[2..]));
        }
        Some("--version" | "-V") => {
            println!("jetboost {}", env!("CARGO_PKG_VERSION"));
            return Ok(());
        }
        Some("--help" | "-h") => {
            println!("usage: jetboost [project-folder]\n       jetboost ctl <command>   (see `jetboost ctl help`)");
            return Ok(());
        }
        _ => {}
    }

    let mut viewport = egui::ViewportBuilder::default().with_title("Jetboost");
    // Desktops match a window to jetboost.desktop (and its icon) by app id on Wayland and by
    // WM_CLASS on X11. On X11, egui would set WM_CLASS to ("", "jetboost"), which taskbars such
    // as Cinnamon's don't match, so there we let winit use the binary name for both fields.
    if !cfg!(target_os = "linux") || std::env::var_os("WAYLAND_DISPLAY").is_some() {
        viewport = viewport.with_app_id("jetboost");
    }
    let options = eframe::NativeOptions {
        viewport: viewport
            .with_inner_size([1360.0, 860.0])
            .with_min_inner_size([720.0, 420.0])
            .with_icon(app_icon()),
        vsync: true,
        ..Default::default()
    };
    let r = eframe::run_native("Jetboost", options, Box::new(|cc| Ok(Box::new(app::App::new(cc)))));
    ctl::forget();
    r
}

/// Release builds on Windows are GUI-subsystem apps; reattach to the caller's console for `ctl`.
#[cfg(windows)]
fn attach_console() {
    extern "system" {
        fn AttachConsole(pid: u32) -> i32;
    }
    unsafe {
        AttachConsole(u32::MAX);
    }
}

pub fn app_icon() -> egui::IconData {
    eframe::icon_data::from_png_bytes(include_bytes!("../packaging/icon-256.png")).unwrap_or_default()
}

#[cfg(test)]
mod icon_test {
    #[test]
    fn icon_decodes() {
        let i = eframe::icon_data::from_png_bytes(include_bytes!("../packaging/icon-256.png")).expect("decode");
        assert_eq!((i.width, i.height), (256, 256));
    }
}

// Embeds the app icon in jetboost-browser.exe on Windows. Nothing to do elsewhere.
fn main() {
    println!("cargo:rerun-if-changed=../packaging/icon.ico");
    #[cfg(windows)]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("../packaging/icon.ico");
        res.set("ProductName", "Jetboost");
        res.set("FileDescription", "Jetboost Browser");
        if let Err(e) = res.compile() {
            println!("cargo:warning=could not embed the icon: {e}");
        }
    }
}

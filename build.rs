// Embeds the application icon and version info into the Windows executable.
// No-op on every other target.
fn main() {
    println!("cargo:rerun-if-changed=assets/lyrtui.ico");
    #[cfg(windows)]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/lyrtui.ico");
        if let Err(e) = res.compile() {
            println!("cargo:warning=failed to embed Windows icon: {e}");
        }
    }
}

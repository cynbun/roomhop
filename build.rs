// Puts the logo into the Windows .exe so Explorer, the taskbar and the
// installer show it. Other platforms don't need anything here.
fn main() {
    println!("cargo:rerun-if-changed=assets/app.rc");
    println!("cargo:rerun-if-changed=assets/icon.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows")
        && std::path::Path::new("assets/icon.ico").exists()
    {
        let _ = embed_resource::compile("assets/app.rc", embed_resource::NONE);
    }
}

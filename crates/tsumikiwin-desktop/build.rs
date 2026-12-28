//! EXE にアイコンを埋め込む。資源 ID 1 がアプリ、2 がタスクトレイ（`src/shell.rs` が読む）。
//! Linux からのクロスビルドでも埋め込むため、ビルドする側ではなく対象の OS で判断する。
fn main() {
    println!("cargo:rerun-if-changed=icons/icon.ico");
    println!("cargo:rerun-if-changed=icons/tray.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let mut res = winresource::WindowsResource::new();
    res.set_icon("icons/icon.ico").set_icon_with_id("icons/tray.ico", "2");
    if let Err(e) = res.compile() {
        println!("cargo:warning=アイコンを埋め込めません: {e}");
    }
}

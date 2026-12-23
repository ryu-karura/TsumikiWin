//! Web UI のビルド成果物（`../tsumikiwin-ui/dist`）が無い開発環境でも埋め込みが失敗しないよう、
//! プレースホルダーを用意する。実際の UI は `trunk build --release` で生成される。
use std::path::Path;

fn main() {
    let dist = Path::new("../tsumikiwin-ui/dist");
    if !dist.join("index.html").exists() {
        let _ = std::fs::create_dir_all(dist);
        let _ = std::fs::write(
            dist.join("index.html"),
            "<!doctype html><meta charset=utf-8><title>TsumikiWin</title><p>Web UI が未ビルドです。<code>trunk build --release</code> を実行してください。</p>",
        );
    }
    println!("cargo:rerun-if-changed=../tsumikiwin-ui/dist");
}

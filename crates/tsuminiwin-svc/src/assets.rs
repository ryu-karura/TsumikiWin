//! Web UI の埋め込み配信（rust-embed）。

use rust_embed::RustEmbed;
use tsuminiwin_api::StaticAssets;

#[derive(RustEmbed)]
#[folder = "../tsuminiwin-ui/dist/"]
struct Dist;

pub struct Embedded;
impl StaticAssets for Embedded {
    fn get(&self, path: &str) -> Option<(String, Vec<u8>)> {
        let f = Dist::get(path)?;
        let mime = mime_guess::from_path(path).first_or_octet_stream().to_string();
        Some((mime, f.data.into_owned()))
    }
}

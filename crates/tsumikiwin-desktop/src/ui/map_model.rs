//! 接続図のデータと計算。Web UI の `map/model.rs` をそのまま読み込む。

const SECRET_DIR: &str = "/run/secrets";

/// ボリューム名か `--volume` の値から、シークレットの名前を取り出す。シークレットでなければ `None`。
fn secret_name(volume: &str) -> Option<&str> {
    volume.trim().strip_prefix("tsw-secret-")?.split(':').next().filter(|n| !n.is_empty())
}

#[path = "../../../tsumikiwin-ui/src/map/model.rs"]
#[allow(dead_code)] // Web UI だけが使う定義がある
mod model;
pub use model::*;

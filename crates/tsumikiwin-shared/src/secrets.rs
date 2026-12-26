//! 共通のシークレットのボリューム名と置き場所。定義は引数の検査と同じ `wslc-commands` を使う。

pub use wslc_commands::{SECRET_DIR, SECRET_VOLUME_PREFIX};

/// ボリューム名か `--volume` の値（入力欄の 1 行）から、シークレットの名前を取り出す。シークレットでなければ `None`。
pub fn secret_name(volume: &str) -> Option<&str> {
    wslc_commands::secret_name(volume.trim())
}

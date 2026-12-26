//! wslc コマンドログ。tracing のターゲット `wslc` に出す。
//!
//! 出力先はサーバー側（`tsumikiwin-svc` の `logging`）が決め、アプリログとは別ファイル
//! （`logs/wslc/`）に分ける。引数は `display_redacted` で `--env` などの値を伏せる。
//! stdout は量が多く機密を含み得るため残さない。失敗時のみ stderr の先頭を残す。

use crate::{CommandResult, Identity};
use wslc_commands::WslcCommand;

/// ログのターゲット名。サーバー側のフィルターと一致させる。
pub const TARGET: &str = "wslc";

/// 失敗時に残す stderr の最大文字数。
const STDERR_EXCERPT: usize = 500;

/// SSH の接続先（この PC なら項目ごと出さない）。
fn host(id: &Identity) -> Option<tracing::field::DisplayValue<String>> {
    id.remote.as_ref().map(|r| tracing::field::display(r.host.label()))
}

fn excerpt(s: &str) -> String {
    // `ssh -v`（接続の確認）の途中経過は残さない
    let s: Vec<&str> = s.trim().split('\n').filter(|l| !l.starts_with("debug1:")).collect();
    let s = s.join("\n");
    let t = s.trim();
    let mut out: String = t.chars().take(STDERR_EXCERPT).collect();
    if t.chars().count() > STDERR_EXCERPT {
        out.push('…');
    }
    out.replace(['\r', '\n'], " ")
}

/// 完了まで待つ実行（`Runner::run`）の結果。
pub(crate) fn finished(id: &Identity, cmd: &WslcCommand, r: &CommandResult) {
    let line = cmd.display_redacted();
    let ms = r.elapsed.as_millis() as u64;
    let exit = r.exit_code.map(|c| c as i64).unwrap_or(-1);
    if r.outcome.is_ok() {
        tracing::info!(target: TARGET, user = %id.account, host = host(id), outcome = %r.outcome.as_str(), exit, ms, "{line}");
    } else {
        tracing::warn!(target: TARGET, user = %id.account, host = host(id), outcome = %r.outcome.as_str(), exit, ms, stderr = %excerpt(&r.stderr), "{line}");
    }
}

/// ストリーム実行（`Runner::stream`）の開始。
pub(crate) fn stream_started(id: &Identity, cmd: &WslcCommand) {
    tracing::info!(target: TARGET, user = %id.account, host = host(id), outcome = %"stream_start", "{}", cmd.display_redacted());
}

/// ストリーム実行の終了（起動失敗を含む）。
pub(crate) fn stream_ended(id: &Identity, cmd: &WslcCommand, exit: Option<u32>, ms: u64, error: Option<&str>) {
    let line = cmd.display_redacted();
    let exit = exit.map(|c| c as i64).unwrap_or(-1);
    match error {
        Some(e) => {
            tracing::warn!(target: TARGET, user = %id.account, host = host(id), outcome = %"launch_error", exit, ms, stderr = %excerpt(e), "{line}")
        }
        None => tracing::info!(target: TARGET, user = %id.account, host = host(id), outcome = %"stream_end", exit, ms, "{line}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn excerpt_truncates_and_flattens() {
        assert_eq!(excerpt(" a\r\nb "), "a  b");
        assert_eq!(excerpt("debug1: Connecting\r\nboom\n"), "boom");
        let long = "x".repeat(STDERR_EXCERPT + 10);
        let e = excerpt(&long);
        assert_eq!(e.chars().count(), STDERR_EXCERPT + 1);
        assert!(e.ends_with('…'));
    }
}

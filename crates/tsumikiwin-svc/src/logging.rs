//! ログ出力の初期化（`docs/STORAGE.md`）。
//!
//! - アプリログ：`<root>\logs\app\<prefix>.YYYY-MM-DD.log`。レベルは `config.toml` の `log.level`
//! - wslc コマンドログ：`<root>\logs\wslc\wslc.YYYY-MM-DD.log`。tracing ターゲット `wslc`（`wslc_runner::LOG_TARGET`）だけ
//! - どちらも日ごとに切り替え、`log.retain_days` 個を超えた古いファイルは消す
//! - `console` なら標準エラーにもアプリログを出す

use crate::config::Config;
use crate::paths::Paths;
use tracing_appender::non_blocking::WorkerGuard;
use tracing_appender::rolling::{RollingFileAppender, Rotation};
use tracing_subscriber::filter::{EnvFilter, LevelFilter, Targets};
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::Layer;
use wslc_runner::LOG_TARGET as WSLC;

/// プロセスが終わるまで保持する（drop で未書き込み分を流す）。
pub struct Guards(#[allow(dead_code)] Vec<WorkerGuard>);

fn appender(dir: &std::path::Path, prefix: &str, keep: usize) -> Option<RollingFileAppender> {
    let _ = std::fs::create_dir_all(dir);
    RollingFileAppender::builder()
        .rotation(Rotation::DAILY)
        .filename_prefix(prefix)
        .filename_suffix("log")
        .max_log_files(keep.max(1))
        .build(dir)
        .map_err(|e| eprintln!("ログフォルダ {} を開けません: {e}", dir.display()))
        .ok()
}

/// アプリログのフィルター。wslc コマンドログは別ファイルなので除く。
fn app_filter(level: &str) -> EnvFilter {
    EnvFilter::try_new(format!("{level},{WSLC}=off")).unwrap_or_else(|_| EnvFilter::new(format!("info,{WSLC}=off")))
}

/// ログを初期化する。既に初期化済みなら何もしない（テスト・二重呼び出し）。
pub fn init(paths: &Paths, cfg: &Config, prefix: &str, console: bool) -> Guards {
    let keep = cfg.log.retain_days;
    let mut guards = Vec::new();

    let app = appender(&paths.app_logs(), prefix, keep).map(|a| {
        let (w, g) = tracing_appender::non_blocking(a);
        guards.push(g);
        tracing_subscriber::fmt::layer().with_writer(w).with_ansi(false).with_filter(app_filter(&cfg.log.level))
    });
    let wslc = appender(&paths.wslc_logs(), "wslc", keep).map(|a| {
        let (w, g) = tracing_appender::non_blocking(a);
        guards.push(g);
        tracing_subscriber::fmt::layer()
            .with_writer(w)
            .with_ansi(false)
            .with_target(false)
            .with_filter(Targets::new().with_target(WSLC, LevelFilter::INFO))
    });
    let stderr = console
        .then(|| tracing_subscriber::fmt::layer().with_writer(std::io::stderr).with_ansi(false).with_filter(app_filter(&cfg.log.level)));
    let _ = tracing_subscriber::registry().with(app).with(wslc).with(stderr).try_init();
    Guards(guards)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_filter_accepts_bad_level() {
        // 不正なレベル指定でも落ちない
        let _ = app_filter("not a level ===");
        let _ = app_filter("debug");
    }
}

//! Web UI（wasm32）とサーバーで共有する、画面に依らない型・計算・文言。
//!
//! - wslc の出力の解析は、サーバー側（`wslc-model`）で行う。ここでは API が返す値を扱う
//! - 通信・描画・OS の機能は持たない（wasm32 でもビルドできること）

pub mod build;
pub mod console;
pub mod images;
pub mod map;
pub mod ports;
pub mod remote;
pub mod reply;
pub mod restart;
pub mod runs;
pub mod schedule;
pub mod secrets;
pub mod stats;
pub mod template;

/// ジョブの履歴を残す件数（接続とコマンドの組ごと）。画面に出す件数も同じ。
pub const JOB_HISTORY_MAX: usize = 100;

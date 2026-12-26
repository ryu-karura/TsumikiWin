//! Web UI（wasm32）と画面アプリで共有する、画面に依らない型・計算・文言。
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
pub mod runs;
pub mod schedule;
pub mod secrets;
pub mod stats;
pub mod template;

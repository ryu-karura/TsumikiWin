//! API の応答を画面の文にする。

use serde_json::Value;

/// wslc の実行結果（`outcome`）の表示名。
pub fn outcome_label(o: &str) -> &'static str {
    match o {
        "success" => "成功",
        "failure" => "失敗",
        "partial_failure" => "一部失敗",
        "cancelled" => "取消",
        "timeout" => "タイムアウト",
        "launch_error" => "wslc を起動できません",
        "running" => "実行中",
        _ => "不明",
    }
}

pub fn is_ok(status: u16, body: &Value) -> bool {
    (200..300).contains(&status) && body.get("ok").and_then(Value::as_bool).unwrap_or(true)
}

/// 画面に出すメッセージ。エラー本文と stderr を優先する。
pub fn message(status: u16, body: &Value) -> String {
    if let Some(e) = body["error"].as_str() {
        return e.to_string();
    }
    let mut parts = vec![];
    if let Some(o) = body["outcome"].as_str() {
        parts.push(outcome_label(o).to_string());
    }
    for t in body["targets"].as_array().into_iter().flatten().filter(|t| t["ok"] == false) {
        parts.push(format!("失敗: {} {}", t["id"].as_str().unwrap_or(""), t["message"].as_str().unwrap_or("")));
    }
    if let Some(s) = body["stderr"].as_str().map(str::trim).filter(|s| !s.is_empty()) {
        parts.push(s.to_string());
    }
    if parts.is_empty() {
        format!("HTTP {status}")
    } else {
        parts.join("\n")
    }
}

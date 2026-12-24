//! API クライアント（同一オリジン。Cookie はブラウザが送る。状態を変える操作は CSRF ヘッダー付き）。

use gloo_net::http::Request;
use serde_json::Value;
use std::cell::RefCell;

thread_local! {
    static CSRF: RefCell<String> = const { RefCell::new(String::new()) };
}

thread_local! {
    /// 今表示している画面（`X-TSW-Screen` で送り、コンソールのタブを画面ごとに分ける）
    static SCREEN: RefCell<&'static str> = const { RefCell::new("home") };
}

pub fn set_screen(s: &'static str) {
    SCREEN.with(|c| *c.borrow_mut() = s);
}
fn screen() -> &'static str {
    SCREEN.with(|c| *c.borrow())
}

pub fn set_csrf(t: &str) {
    CSRF.with(|c| *c.borrow_mut() = t.to_string());
}
pub(crate) fn csrf() -> String {
    CSRF.with(|c| c.borrow().clone())
}

pub struct Reply {
    pub status: u16,
    pub body: Value,
}
impl Reply {
    pub fn ok(&self) -> bool {
        (200..300).contains(&self.status) && self.body.get("ok").and_then(Value::as_bool).unwrap_or(true)
    }
    /// 画面に出すメッセージ。エラー本文と stderr を優先。
    pub fn message(&self) -> String {
        if let Some(e) = self.body.get("error").and_then(Value::as_str) {
            return e.to_string();
        }
        let mut parts = vec![];
        if let Some(o) = self.body.get("outcome").and_then(Value::as_str) {
            parts.push(outcome_label(o).to_string());
        }
        if let Some(t) = self.body.get("targets").and_then(Value::as_array) {
            for x in t.iter().filter(|x| x["ok"] == false) {
                parts.push(format!("失敗: {} {}", x["id"].as_str().unwrap_or(""), x["message"].as_str().unwrap_or("")));
            }
        }
        if let Some(s) = self.body.get("stderr").and_then(Value::as_str).filter(|s| !s.trim().is_empty()) {
            parts.push(s.trim().to_string());
        }
        if parts.is_empty() {
            format!("HTTP {}", self.status)
        } else {
            parts.join("\n")
        }
    }
}

pub fn outcome_label(o: &str) -> &'static str {
    match o {
        "success" => "成功",
        "failure" => "失敗",
        "partial_failure" => "一部失敗",
        "cancelled" => "取消",
        "timeout" => "タイムアウト",
        "launch_error" => "wslc を起動できません",
        _ => "不明",
    }
}

pub async fn call(method: &str, path: &str, body: Option<Value>) -> Reply {
    let url = format!("/api{path}");
    let b = match method {
        "POST" => Request::post(&url),
        "PUT" => Request::put(&url),
        "DELETE" => Request::delete(&url),
        _ => Request::get(&url),
    };
    let b = b.header("X-TSW-Screen", screen());
    let b = if method == "GET" { b } else { b.header("X-CSRF-Token", &csrf()) };
    let req = match body {
        Some(v) => b.header("Content-Type", "application/json").body(v.to_string()),
        None => b.build(),
    };
    let sent = match req {
        Ok(r) => r.send().await,
        Err(e) => return Reply { status: 0, body: serde_json::json!({ "error": e.to_string() }) },
    };
    match sent {
        Ok(r) => {
            let status = r.status();
            let body = r.json::<Value>().await.unwrap_or(Value::Null);
            Reply { status, body }
        }
        Err(e) => Reply { status: 0, body: serde_json::json!({ "error": format!("通信エラー: {e}") }) },
    }
}

/// 現在のユーザーで接続する（ユーザー名・パスワードなし）。サーバーは独自ヘッダーを要求する。
pub async fn connect_current() -> Reply {
    match Request::post("/api/auth/current").header("X-TSW-Connect", "1").send().await {
        Ok(r) => {
            let status = r.status();
            let body = r.json::<Value>().await.unwrap_or(Value::Null);
            Reply { status, body }
        }
        Err(e) => Reply { status: 0, body: serde_json::json!({ "error": format!("通信エラー: {e}") }) },
    }
}

pub fn ws_url(path: &str) -> String {
    let loc = web_sys::window().unwrap().location();
    let proto = if loc.protocol().unwrap_or_default() == "https:" { "wss" } else { "ws" };
    let sep = if path.contains('?') { '&' } else { '?' };
    format!("{proto}://{}/api{path}{sep}screen={}", loc.host().unwrap_or_default(), screen())
}

/// コンテナの公開ポート文字列から `http://localhost:<port>` を作る（最初のホストポート）。
pub fn first_host_port(ports: &str) -> Option<u16> {
    // 例: "0.0.0.0:8080->80/tcp" または JSON 文字列化された配列
    let i = ports.find("->")?;
    let head = &ports[..i];
    let digits: String = head.chars().rev().take_while(|c| c.is_ascii_digit()).collect::<Vec<_>>().into_iter().rev().collect();
    digits.parse().ok().filter(|p| *p > 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn port_extract() {
        assert_eq!(first_host_port("0.0.0.0:8080->80/tcp"), Some(8080));
        assert_eq!(first_host_port("[\"127.0.0.1:9000->80/tcp\"]"), Some(9000));
        assert_eq!(first_host_port("80/tcp"), None);
        assert_eq!(first_host_port(""), None);
    }

    #[test]
    fn message_prefers_error() {
        let r = Reply { status: 403, body: serde_json::json!({"error":"x"}) };
        assert_eq!(r.message(), "x");
        let r = Reply {
            status: 207,
            body: serde_json::json!({"ok":false,"outcome":"partial_failure","targets":[{"id":"a","ok":false,"message":"m"}]}),
        };
        assert!(r.message().contains("一部失敗") && r.message().contains("失敗: a m"));
        assert!(!r.ok());
    }
}

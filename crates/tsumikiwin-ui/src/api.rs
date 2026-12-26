//! API クライアント（同一オリジン。Cookie はブラウザが送る。状態を変える操作は CSRF ヘッダー付き）。

use gloo_net::http::Request;
use serde_json::Value;
use std::cell::RefCell;
use tsumikiwin_shared::reply;
pub use tsumikiwin_shared::reply::outcome_label;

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
        reply::is_ok(self.status, &self.body)
    }
    /// 画面に出すメッセージ。
    pub fn message(&self) -> String {
        reply::message(self.status, &self.body)
    }
}

pub async fn call(method: &str, path: &str, body: Option<Value>) -> Reply {
    let url = format!("/api{path}");
    let b = match method {
        "POST" => Request::post(&url),
        "PUT" => Request::put(&url),
        "PATCH" => Request::patch(&url),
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

#[cfg(test)]
mod tests {
    use super::*;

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

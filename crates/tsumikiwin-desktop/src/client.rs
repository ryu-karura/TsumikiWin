//! サーバー（単体サーバまたはサービス）の REST / WebSocket クライアント。
//!
//! 通信は tokio のランタイムで行い、結果を画面（GPUI）へ返す。状態を変える要求には CSRF トークンを付ける。

use reqwest::cookie::{CookieStore, Jar};
use reqwest::Url;
use serde_json::{json, Value};
use std::future::Future;
use std::sync::{Arc, Mutex};
use tokio::sync::{mpsc, oneshot};
use tokio_tungstenite::tungstenite::{client::IntoClientRequest, Message};

/// 応答。通信できなかったときは `status` が 0。
#[derive(Debug, Clone)]
pub struct Reply {
    pub status: u16,
    pub body: Value,
}

impl Reply {
    fn error(e: impl std::fmt::Display) -> Self {
        Self { status: 0, body: json!({ "error": format!("通信エラー: {e}") }) }
    }

    pub fn ok(&self) -> bool {
        (200..300).contains(&self.status) && self.body.get("ok").and_then(Value::as_bool).unwrap_or(true)
    }

    /// 画面に出すメッセージ。エラー本文と stderr を優先する。
    pub fn message(&self) -> String {
        if let Some(e) = self.body.get("error").and_then(Value::as_str) {
            return e.to_string();
        }
        let mut parts = vec![];
        if let Some(o) = self.body.get("outcome").and_then(Value::as_str) {
            parts.push(outcome_label(o).to_string());
        }
        for t in self.body["targets"].as_array().into_iter().flatten().filter(|t| t["ok"] == false) {
            parts.push(format!("失敗: {} {}", text(t, "id"), text(t, "message")));
        }
        if let Some(s) = self.body["stderr"].as_str().map(str::trim).filter(|s| !s.is_empty()) {
            parts.push(s.to_string());
        }
        if parts.is_empty() {
            format!("HTTP {}", self.status)
        } else {
            parts.join("\n")
        }
    }
}

pub fn outcome_label(o: &str) -> &str {
    match o {
        "success" => "成功",
        "failure" => "失敗",
        "partial_failure" => "一部失敗",
        "cancelled" => "取消",
        "timeout" => "タイムアウト",
        "launch_error" => "wslc を起動できません",
        "running" => "実行中",
        other => other,
    }
}

/// JSON の項目を表示用の文字列にする。無ければ空。
pub fn text(v: &Value, key: &str) -> String {
    match &v[key] {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// 端末への入力。
pub enum TermIn {
    Data(Vec<u8>),
    /// 画面の大きさ（桁、行）
    Resize(u16, u16),
}

pub struct Client {
    http: reqwest::Client,
    jar: Arc<Jar>,
    base: Url,
    csrf: Mutex<String>,
    screen: Mutex<&'static str>,
    rt: tokio::runtime::Handle,
}

impl Client {
    /// `url` はサーバーの URL。単体サーバは起動トークン付き（`/launch?k=…`）で渡す。
    pub fn new(url: &str, rt: tokio::runtime::Handle) -> Result<Self, String> {
        let base = Url::parse(url).map_err(|e| e.to_string())?;
        let jar = Arc::new(Jar::default());
        // ループバックのサーバーだけに接続する。OS のプロキシは通さない
        let http_builder = reqwest::Client::builder().no_proxy();
        let http = http_builder.cookie_provider(jar.clone()).build().map_err(|e| e.to_string())?;
        Ok(Self { http, jar, base, csrf: Default::default(), screen: Mutex::new("home"), rt })
    }

    pub fn set_screen(&self, s: &'static str) {
        *self.screen.lock().unwrap() = s;
    }

    fn url(&self, path: &str) -> Url {
        let mut u = self.base.clone();
        let (p, q) = path.split_once('?').map_or((path, None), |(p, q)| (p, Some(q)));
        u.set_path(&format!("/api{p}"));
        u.set_query(q);
        u
    }

    fn spawn<T: Send + 'static>(&self, f: impl Future<Output = T> + Send + 'static) -> impl Future<Output = Option<T>> {
        let (tx, rx) = oneshot::channel();
        self.rt.spawn(async move {
            let _ = tx.send(f.await);
        });
        async move { rx.await.ok() }
    }

    fn send(&self, req: reqwest::RequestBuilder) -> impl Future<Output = Reply> {
        let task = self.spawn(async move {
            match req.send().await {
                Ok(r) => Reply { status: r.status().as_u16(), body: r.json().await.unwrap_or(Value::Null) },
                Err(e) => Reply::error(e),
            }
        });
        async move { task.await.unwrap_or_else(|| Reply::error("要求が中断されました")) }
    }

    pub fn call(&self, method: &str, path: &str, body: Option<Value>) -> impl Future<Output = Reply> {
        let method = reqwest::Method::from_bytes(method.as_bytes()).unwrap_or(reqwest::Method::GET);
        let get = method == reqwest::Method::GET;
        let mut req = self.http.request(method, self.url(path)).header("X-TSW-Screen", *self.screen.lock().unwrap());
        if !get {
            req = req.header("X-CSRF-Token", self.csrf.lock().unwrap().as_str());
        }
        if let Some(b) = body {
            req = req.json(&b);
        }
        self.send(req)
    }

    /// 単体サーバの入口を開いて、起動トークンの Cookie を受け取る。
    pub fn launch(&self) -> impl Future<Output = Reply> {
        let launch = self.base.path() == "/launch";
        let req = self.http.get(self.base.clone());
        let sent = launch.then(|| self.spawn(async move { req.send().await.map(|_| ()) }));
        async move {
            match sent {
                Some(f) => match f.await {
                    Some(Ok(())) => Reply { status: 200, body: Value::Null },
                    Some(Err(e)) => Reply::error(e),
                    None => Reply::error("要求が中断されました"),
                },
                None => Reply { status: 200, body: Value::Null },
            }
        }
    }

    /// 現在のユーザーで接続する（ユーザー名・パスワードなし）。
    pub fn connect_current(&self) -> impl Future<Output = Reply> {
        self.send(self.http.post(self.url("/auth/current")).header("X-TSW-Connect", "1"))
    }

    pub fn set_csrf(&self, token: &str) {
        *self.csrf.lock().unwrap() = token.to_string();
    }

    fn ws_request(&self, path: &str) -> Result<tokio_tungstenite::tungstenite::handshake::client::Request, String> {
        let mut u = self.url(path);
        let scheme = if u.scheme() == "https" { "wss" } else { "ws" };
        u.query_pairs_mut().append_pair("screen", *self.screen.lock().unwrap());
        let cookies = self.jar.cookies(&self.url(path));
        u.set_scheme(scheme).map_err(|()| "URL が正しくありません".to_string())?;
        let mut req = u.as_str().into_client_request().map_err(|e| e.to_string())?;
        if let Some(c) = cookies {
            req.headers_mut().insert("Cookie", c);
        }
        Ok(req)
    }

    /// ログの追従。受け手を捨てると接続を閉じる。
    pub fn follow(&self, path: &str) -> mpsc::UnboundedReceiver<String> {
        let (tx, rx) = mpsc::unbounded_channel();
        let req = self.ws_request(path);
        self.rt.spawn(async move {
            use futures_util::StreamExt;
            let mut ws = match req {
                Ok(r) => match tokio_tungstenite::connect_async(r).await {
                    Ok((ws, _)) => ws,
                    Err(e) => return drop(tx.send(format!("接続できません: {e}"))),
                },
                Err(e) => return drop(tx.send(e)),
            };
            loop {
                tokio::select! {
                    _ = tx.closed() => break,
                    m = ws.next() => match m {
                        Some(Ok(Message::Text(t))) => {
                            let v: Value = serde_json::from_str(&t).unwrap_or(Value::Null);
                            let line = match (v["stderr"].as_str(), v["exit"].is_number()) {
                                (Some(s), _) => s.to_string(),
                                (None, true) => format!("[終了] {}", v["exit"]),
                                _ => t.to_string(),
                            };
                            if tx.send(line).is_err() { break }
                        }
                        Some(Ok(_)) => {}
                        _ => break,
                    }
                }
            }
        });
        rx
    }

    /// コンテナの対話端末。出力の `Err` は終了の理由。
    pub fn terminal(
        &self,
        id: &str,
        shell: &str,
        cols: u16,
        rows: u16,
    ) -> (mpsc::UnboundedSender<TermIn>, mpsc::UnboundedReceiver<Result<Vec<u8>, String>>) {
        let (in_tx, mut in_rx) = mpsc::unbounded_channel::<TermIn>();
        let (out_tx, out_rx) = mpsc::unbounded_channel();
        let req = self.ws_request(&format!("/containers/{id}/exec"));
        let open = json!({ "csrf": *self.csrf.lock().unwrap(), "shell": shell, "cols": cols, "rows": rows }).to_string();
        self.rt.spawn(async move {
            use futures_util::{SinkExt, StreamExt};
            let connected = match req {
                Ok(r) => tokio_tungstenite::connect_async(r).await.map_err(|e| format!("接続できません: {e}")),
                Err(e) => Err(e),
            };
            let mut ws = match connected {
                Ok((ws, _)) => ws,
                Err(e) => return drop(out_tx.send(Err(e))),
            };
            if ws.send(Message::Text(open.into())).await.is_err() {
                return drop(out_tx.send(Err("接続が切れました".into())));
            }
            loop {
                tokio::select! {
                    i = in_rx.recv() => {
                        let m = match i {
                            Some(TermIn::Data(d)) => Message::Binary(d.into()),
                            Some(TermIn::Resize(cols, rows)) => Message::Text(json!({ "cols": cols, "rows": rows }).to_string().into()),
                            None => break,
                        };
                        if ws.send(m).await.is_err() { break }
                    }
                    m = ws.next() => match m {
                        Some(Ok(Message::Binary(b))) => if out_tx.send(Ok(b.to_vec())).is_err() { break },
                        Some(Ok(Message::Text(t))) => {
                            let v: Value = serde_json::from_str(&t).unwrap_or(Value::Null);
                            if let Some(e) = v["error"].as_str() {
                                let _ = out_tx.send(Err(e.to_string()));
                            } else if v.get("exit").is_some() {
                                let _ = out_tx.send(Err(format!("終了しました（終了コード {}）", v["exit"])));
                            }
                        }
                        Some(Ok(_)) => {}
                        _ => break,
                    }
                }
            }
        });
        (in_tx, out_rx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn message_prefers_error() {
        let r = Reply { status: 403, body: json!({"error":"x"}) };
        assert_eq!(r.message(), "x");
        let r =
            Reply { status: 207, body: json!({"ok":false,"outcome":"partial_failure","targets":[{"id":"a","ok":false,"message":"m"}]}) };
        assert!(r.message().contains("一部失敗") && r.message().contains("失敗: a m"));
        assert!(!r.ok());
    }
}

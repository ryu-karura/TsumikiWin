//! 共通ミドルウェアと抽出器：Host 検査（S8）・Origin 検査・セキュリティヘッダー（S9）・セッション/CSRF（S5）。

use crate::session::{ct_eq, Session};
use crate::AppState;
use axum::extract::{FromRequestParts, Request, State};
use axum::http::{header, request::Parts, HeaderValue, Method, StatusCode, Uri};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::json;
use std::sync::Arc;

pub const COOKIE: &str = "tsw_sid";
/// 単体モードの起動トークンを持つ Cookie。
pub const LAUNCH_COOKIE: &str = "tsw_launch";

pub trait StaticAssets: Send + Sync {
    /// (Content-Type, 内容)
    fn get(&self, path: &str) -> Option<(String, Vec<u8>)>;
}

pub struct ApiError(pub StatusCode, pub String);
impl ApiError {
    pub fn new(code: StatusCode, msg: impl Into<String>) -> Self {
        Self(code, msg.into())
    }
    pub fn bad(msg: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, msg)
    }
}
impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.0, Json(json!({ "ok": false, "error": self.1 }))).into_response()
    }
}
impl From<wslc_commands::CommandError> for ApiError {
    fn from(e: wslc_commands::CommandError) -> Self {
        ApiError::bad(e.to_string())
    }
}

/// `host:port` や `[::1]:port` からホスト部分だけを取り出す。
fn host_only(h: &str) -> String {
    let h = h.trim();
    if let Some(rest) = h.strip_prefix('[') {
        return rest.split(']').next().unwrap_or("").to_ascii_lowercase();
    }
    h.rsplit_once(':').filter(|(_, p)| p.chars().all(|c| c.is_ascii_digit())).map_or(h, |(a, _)| a).to_ascii_lowercase()
}

fn host_allowed(state: &AppState, host: &str) -> bool {
    let h = host_only(host);
    state.cfg.allowed_hosts.iter().any(|a| a.eq_ignore_ascii_case(&h))
}

/// 全リクエストに適用：DNS リバインディング対策、Origin 検査、セキュリティヘッダー。
pub async fn guard(State(state): State<Arc<AppState>>, req: Request, next: Next) -> Response {
    // HTTP/2 には Host ヘッダーが無く :authority（URI の authority）で届くため両方を見る
    let host = req
        .headers()
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string)
        .or_else(|| req.uri().authority().map(|a| a.to_string()));
    let host_ok = host.is_some_and(|h| host_allowed(&state, &h));
    if !host_ok {
        return with_security_headers(ApiError::new(StatusCode::FORBIDDEN, "許可されていない Host です").into_response());
    }
    // Origin が付くリクエスト（ブラウザの WebSocket・fetch）は自分の Host と一致するもののみ許可
    if let Some(origin) = req.headers().get(header::ORIGIN).and_then(|v| v.to_str().ok()) {
        let o_host = origin.parse::<Uri>().ok().and_then(|u| u.authority().map(|a| a.to_string()));
        let ok = o_host.is_some_and(|a| host_allowed(&state, &a));
        if !ok {
            return with_security_headers(ApiError::new(StatusCode::FORBIDDEN, "許可されていない Origin です").into_response());
        }
    }
    let is_api = req.uri().path().starts_with("/api/");
    // コンソールの記録に、要求を出した画面を付ける
    let screen = req
        .headers()
        .get("x-tsw-screen")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string)
        .or_else(|| req.uri().query().and_then(|q| q.split('&').find_map(|kv| kv.strip_prefix("screen=").map(str::to_string))))
        .map(|s| crate::console::sanitize_screen(&s))
        .unwrap_or_default();
    let mut res = crate::console::SCREEN.scope(screen, next.run(req)).await;
    if is_api {
        res.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    }
    with_security_headers(res)
}

/// CSP（S9）。`inline_hashes` は index.html のインライン `<script>`（trunk が生成する初期化コード）を許可する SHA-256。
pub fn csp(inline_hashes: &[String]) -> String {
    let hashes: String = inline_hashes.iter().map(|h| format!(" 'sha256-{h}'")).collect();
    format!(
        "default-src 'self'; script-src 'self' 'wasm-unsafe-eval'{hashes}; style-src 'self' 'unsafe-inline'; img-src 'self' data:; connect-src 'self' wss: ws:; frame-ancestors 'none'; base-uri 'none'; form-action 'self'"
    )
}

/// HTML 中の `src` 属性を持たないインライン `<script>` の SHA-256（base64）を列挙する。
pub fn inline_script_hashes(html: &str) -> Vec<String> {
    use base64::Engine;
    use sha2::{Digest, Sha256};
    let mut out = vec![];
    let mut rest = html;
    while let Some(i) = rest.find("<script") {
        rest = &rest[i + 7..];
        let Some(gt) = rest.find('>') else { break };
        let (attrs, after) = (&rest[..gt], &rest[gt + 1..]);
        let Some(end) = after.find("</script>") else { break };
        if !attrs.contains("src=") {
            out.push(base64::engine::general_purpose::STANDARD.encode(Sha256::digest(&after.as_bytes()[..end])));
        }
        rest = &after[end..];
    }
    out
}

fn with_security_headers(mut res: Response) -> Response {
    let h = res.headers_mut();
    let set = |h: &mut axum::http::HeaderMap, k: &'static str, v: &'static str| {
        h.insert(header::HeaderName::from_static(k), HeaderValue::from_static(v));
    };
    if !h.contains_key(header::CONTENT_SECURITY_POLICY) {
        h.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_str(&csp(&[])).unwrap());
    }
    set(h, "x-frame-options", "DENY");
    set(h, "x-content-type-options", "nosniff");
    set(h, "referrer-policy", "no-referrer");
    set(h, "strict-transport-security", "max-age=31536000");
    res
}

pub fn cookie_value(parts: &Parts, name: &str) -> Option<String> {
    parts
        .headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|s| s.split(';'))
        .filter_map(|kv| kv.trim().split_once('='))
        .find(|(k, _)| *k == name)
        .map(|(_, v)| v.to_string())
}

pub fn set_cookie(state: &AppState, value: &str, max_age: i64) -> HeaderValue {
    set_named_cookie(state, COOKIE, value, max_age)
}

pub fn set_named_cookie(state: &AppState, name: &str, value: &str, max_age: i64) -> HeaderValue {
    let secure = if state.cfg.secure_cookie { "; Secure" } else { "" };
    HeaderValue::from_str(&format!("{name}={value}; Path=/; HttpOnly; SameSite=Strict; Max-Age={max_age}{secure}")).unwrap()
}

/// 認証済みセッション。状態を変えるメソッドは `X-CSRF-Token` を要求する（S5）。
pub struct Authed(pub Arc<Session>);

impl FromRequestParts<Arc<AppState>> for Authed {
    type Rejection = ApiError;
    async fn from_request_parts(parts: &mut Parts, state: &Arc<AppState>) -> Result<Self, ApiError> {
        let sid = cookie_value(parts, COOKIE).ok_or_else(|| ApiError::new(StatusCode::UNAUTHORIZED, "ログインが必要です"))?;
        let s = state.sessions.get(&sid).ok_or_else(|| ApiError::new(StatusCode::UNAUTHORIZED, "セッションが無効または期限切れです"))?;
        let unsafe_method = !matches!(parts.method, Method::GET | Method::HEAD | Method::OPTIONS);
        if unsafe_method {
            let tok = parts.headers.get("x-csrf-token").and_then(|v| v.to_str().ok()).unwrap_or("");
            if !ct_eq(tok, &s.csrf) {
                return Err(ApiError::new(StatusCode::FORBIDDEN, "CSRF トークンが正しくありません"));
            }
        }
        Ok(Authed(s))
    }
}

pub async fn static_handler(State(state): State<Arc<AppState>>, uri: Uri) -> Response {
    let Some(assets) = &state.assets else {
        return (StatusCode::NOT_FOUND, "Not Found").into_response();
    };
    let path = uri.path().trim_start_matches('/');
    let path = if path.is_empty() { "index.html" } else { path };
    // SPA：該当ファイルが無く拡張子も無いパスは index.html に回す
    let found = assets.get(path).or_else(|| if path.contains('.') { None } else { assets.get("index.html") });
    match found {
        Some((mime, body)) => {
            let mut res = ([(header::CONTENT_TYPE, mime.clone())], body.clone()).into_response();
            if mime.starts_with("text/html") {
                let hashes = inline_script_hashes(&String::from_utf8_lossy(&body));
                res.headers_mut().insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_str(&csp(&hashes)).unwrap());
            }
            res
        }
        None => (StatusCode::NOT_FOUND, "Not Found").into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inline_script_hash_is_computed() {
        let h = inline_script_hashes("<script src=\"/a.js\"></script><script type=\"module\">alert(1)</script>");
        assert_eq!(h.len(), 1);
        // SHA-256("alert(1)") の base64
        assert_eq!(h[0], "bhHHL3z2vDgxUt0W3dWQOrprscmda2Y5pLsLg4GF+pI=");
        assert!(csp(&h).contains("'sha256-bhHHL3z2vDgxUt0W3dWQOrprscmda2Y5pLsLg4GF+pI='"));
        assert!(inline_script_hashes("<p>none</p>").is_empty());
    }

    #[test]
    fn host_parsing() {
        assert_eq!(host_only("localhost:47800"), "localhost");
        assert_eq!(host_only("LocalHost"), "localhost");
        assert_eq!(host_only("[::1]:80"), "::1");
        assert_eq!(host_only("evil.com:80"), "evil.com");
    }
}

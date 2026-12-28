//! TsumikiWin 自身の更新（`/api/update`）。確認・ダウンロード・入れ替えの実装は `Updater`（`tsumikiwin-svc` の `update.rs`）。

use crate::handlers::audit_local;
use crate::http::{ApiError, Authed};
use crate::session::Session;
use crate::{AppState, BoxFuture};
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::sync::Arc;

/// 今より新しいリリース 1 件。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Release {
    /// `0.8.0`（`v` は付けない）
    pub version: String,
    /// 変更履歴（Markdown）
    pub notes: String,
    pub published_at: String,
    /// リリースのページ
    pub url: String,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct UpdateStatus {
    /// 動いている版
    pub current: String,
    /// 今より新しいリリース（新しい順）。まだ確認していなければ空
    pub releases: Vec<Release>,
    /// 最後に確認できた時刻（UNIX 秒）
    pub checked_at: Option<u64>,
    /// この起動方法で更新できるか。できなければ `reason` に理由
    pub supported: bool,
    pub reason: Option<String>,
    /// 更新の処理中
    pub applying: bool,
    /// 直前の更新が失敗した理由
    pub error: Option<String>,
    /// 同梱している変更履歴（`CHANGELOG.md`）
    pub changelog: &'static str,
}

pub trait Updater: Send + Sync {
    fn status(&self) -> UpdateStatus;
    /// GitHub のリリースを確認する。`force` でなければ、前回から間が空いていないときは何もしない
    fn check(&self, force: bool) -> BoxFuture<'_, Result<(), String>>;
    /// 確認済みの版に更新する。成功時は画面に出す説明を返す（この後、アプリかサービスが再起動する）
    fn apply(&self, version: String) -> BoxFuture<'_, Result<String, String>>;
}

type St = State<Arc<AppState>>;
type R = Result<Response, ApiError>;

fn updater(state: &AppState) -> Result<Arc<dyn Updater>, ApiError> {
    state.update.clone().ok_or_else(|| ApiError::new(StatusCode::CONFLICT, "このモードでは更新を確認できません"))
}

/// サービスが動いているか（更新で止めることになるか）と、この画面がサービスのものか。
fn service_state(state: &AppState) -> (bool, bool) {
    state.service.as_ref().map(|c| c.status()).map_or((false, false), |s| (s.running, s.mode == "service"))
}

fn body(state: &AppState, s: &Session, u: &dyn Updater) -> Value {
    let (running, service_mode) = service_state(state);
    let mut v = json!(u.status());
    v["service_running"] = json!(running);
    v["needs_admin"] = json!(service_mode && !state.can_manage(s));
    v
}

/// 今わかっている状態。GitHub には接続しない。
pub async fn get(State(state): St, Authed(s): Authed) -> R {
    let u = updater(&state)?;
    Ok(Json(body(&state, &s, &*u)).into_response())
}

#[derive(Deserialize)]
pub struct CheckBody {
    #[serde(default)]
    force: bool,
}

pub async fn check(State(state): St, Authed(s): Authed, Json(b): Json<CheckBody>) -> R {
    let u = updater(&state)?;
    u.check(b.force).await.map_err(|e| ApiError::new(StatusCode::BAD_GATEWAY, e))?;
    Ok(Json(body(&state, &s, &*u)).into_response())
}

#[derive(Deserialize)]
pub struct ApplyBody {
    version: String,
    /// 稼働中のサービスを止めてよいか（画面で確認した結果）
    #[serde(default)]
    stop_service: bool,
}

/// 更新する。サービス連携モードでは、サービス管理と同じく、管理の権限があるセッションだけができる。
pub async fn apply(State(state): St, Authed(s): Authed, Json(b): Json<ApplyBody>) -> R {
    let u = updater(&state)?;
    let st = u.status();
    if !st.supported {
        return Err(ApiError::new(StatusCode::CONFLICT, st.reason.unwrap_or_else(|| "この環境では更新できません".into())));
    }
    let (running, service_mode) = service_state(&state);
    if service_mode && !state.can_manage(&s) {
        return Err(ApiError::new(StatusCode::FORBIDDEN, crate::NEEDS_ADMIN));
    }
    if running && !b.stop_service {
        return Err(ApiError::new(StatusCode::CONFLICT, "サービスが稼働中です。更新するには、サービスの停止を確認してください"));
    }
    if !st.releases.iter().any(|r| r.version == b.version) {
        return Err(ApiError::new(StatusCode::CONFLICT, "更新の情報が古くなっています。もう一度「更新を確認」を押してください"));
    }
    let r = u.apply(b.version.clone()).await;
    let result = r.as_ref().map_or_else(|e| e.clone(), |_| "success".into());
    audit_local(&state, &s, "update apply", &format!("{} -> {}", st.current, b.version), &result);
    let message = r.map_err(|e| ApiError::new(StatusCode::BAD_GATEWAY, e))?;
    Ok(Json(json!({ "ok": true, "message": message })).into_response())
}

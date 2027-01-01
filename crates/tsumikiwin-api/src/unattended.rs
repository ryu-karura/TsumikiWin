//! サインインしていない間の動作（`docs/RUNTIME.md` 5 章）。
//!
//! 有効にした人の自動起動とスケジュールを、サービスがパスワードなしで作った本人のトークンで動かす。
//! トークンの作り方は呼び出し側（サービス）が渡す。画面のログインには使わない。

use crate::handlers::{audit_local, internal};
use crate::http::{ApiError, Authed};
use crate::session::Session;
use crate::{AppState, AuditEvent, BoxFuture};
use axum::extract::State;
use axum::http::StatusCode;
use axum::Json;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use winauth::UserContext;
use wslc_runner::Outcome;

/// サインインしていないユーザー本人のトークンを作る（サービスだけ）。
pub trait UnattendedLogon: Send + Sync {
    /// 対象にできるアカウントか。できなければ理由を返す。
    fn check(&self, sid: &str) -> Result<(), String>;
    /// 昇格していないトークンを作る。
    fn logon(&self, sid: &str) -> BoxFuture<'_, Result<UserContext, String>>;
}

/// 最後の結果（メモリだけ。再起動で消える）。
#[derive(Debug, Clone, Serialize)]
pub struct Last {
    /// UNIX 秒
    pub at: i64,
    pub ok: bool,
    pub message: String,
}

#[derive(Default)]
pub struct UnattendedState {
    logon: OnceLock<Arc<dyn UnattendedLogon>>,
    last: Mutex<HashMap<String, Last>>,
}

impl UnattendedState {
    /// サービスの起動時に 1 回だけ呼ぶ。呼ばなければ使えない。
    pub fn provide(&self, logon: Arc<dyn UnattendedLogon>) {
        let _ = self.logon.set(logon);
    }
    pub(crate) fn record(&self, sid: &str, ok: bool, message: impl Into<String>) {
        let last = Last { at: jiff::Timestamp::now().as_second(), ok, message: message.into() };
        self.last.lock().unwrap().insert(sid.to_string(), last);
    }
}

fn provider(state: &AppState) -> Result<&Arc<dyn UnattendedLogon>, String> {
    if !state.cfg.unattended_enabled {
        return Err("設定ファイルで無効になっています（config.toml の [unattended] enabled = false）".into());
    }
    state.unattended.logon.get().ok_or_else(|| "TsumikiWin をサービスとして登録し、サービスの画面に接続したときだけ使えます".into())
}

/// 有効にしていて、いま使えるか。
pub fn is_enabled(state: &AppState, sid: &str) -> bool {
    provider(state).is_ok() && state.store.unattended(sid)
}

/// 自動起動とスケジュールを実行する本人のトークンを選ぶ。`signed_in` は、Windows にサインイン中ならそのトークン。
///
/// - 有効にした人：パスワードなしで作る。作れなければ `signed_in` で続ける
/// - 無効の人：`signed_in`
///
/// `Ok(None)` は対象外（無効で、サインインもしていない）、`Err` は有効なのに実行できないとき。
pub async fn user_for(state: &AppState, sid: &str, signed_in: Option<Arc<UserContext>>) -> Result<Option<Arc<UserContext>>, String> {
    let Ok(p) = provider(state) else { return Ok(signed_in) };
    if !state.store.unattended(sid) {
        return Ok(signed_in);
    }
    match p.logon(sid).await {
        Ok(u) => Ok(Some(Arc::new(u))),
        Err(e) if signed_in.is_some() => {
            tracing::warn!("サインインしていない間の権限を作れないため、サインイン中の権限で続けます: {e}");
            state.unattended.record(sid, false, format!("{e}。サインイン中の権限で続けました"));
            Ok(signed_in)
        }
        Err(e) => {
            tracing::warn!("サインインしていない間の権限を作れないため、実行できません（{sid}）: {e}");
            state.unattended.record(sid, false, e.clone());
            Err(e)
        }
    }
}

/// `sid` のユーザーの自動起動を行う。きっかけからは `worker::autostart` を呼ぶ。
pub async fn autostart(
    state: &Arc<AppState>,
    sid: &str,
    signed_in: Option<Arc<UserContext>>,
    trigger: crate::autostart::Trigger,
) -> crate::worker::Outcome {
    if state.store.autostart(sid).is_empty() {
        return None;
    }
    match user_for(state, sid, signed_in).await {
        Ok(Some(u)) => {
            let r = crate::autostart::run_for(state, &u, trigger).await?;
            let (n, ng) = (r.items.len(), r.failed());
            if u.s4u {
                let text = if ng == 0 { "成功".to_string() } else { format!("{n} 件中 {ng} 件失敗") };
                state.unattended.record(sid, ng == 0, format!("コンテナの自動起動（{}）：{text}", trigger.label()));
            }
            let when = trigger.label();
            Some(if ng == 0 {
                Ok(format!("{n} 件（{when}）"))
            } else {
                Err(format!("{n} 件中 {ng} 件を起動できません（{when}）"))
            })
        }
        Ok(None) => None,
        Err(e) => {
            state.audit.record(AuditEvent {
                event_id: 1100,
                user: sid.into(),
                action: "container autostart".into(),
                target: String::new(),
                result: format!("failure: {e}"),
                remote: None,
                s4u: true,
            });
            Some(Err(e))
        }
    }
}

// ---------- API ----------

type St = State<Arc<AppState>>;
type R = Result<Json<Value>, ApiError>;

/// 使えない理由。
fn unavailable(state: &AppState, s: &Session) -> Option<String> {
    if s.user.elevated {
        return Some("通常の権限のコンテナだけが対象です。通常モードでログインし直してください".into());
    }
    provider(state).and_then(|p| p.check(&s.user.sid)).err()
}

pub async fn get(State(state): St, Authed(s): Authed) -> R {
    let reason = unavailable(&state, &s);
    let last = state.unattended.last.lock().unwrap().get(&s.user.sid).cloned();
    Ok(Json(json!({ "available": reason.is_none(), "reason": reason, "enabled": state.store.unattended(&s.user.sid), "last": last })))
}

#[derive(Deserialize)]
pub struct Body {
    enabled: bool,
}

/// 自分の分だけを切り替える。有効にするときは、その場で試して、成功したときだけ登録する。
pub async fn put(State(state): St, Authed(s): Authed, Json(b): Json<Body>) -> R {
    if s.user.elevated {
        return Err(ApiError::new(StatusCode::CONFLICT, "通常の権限のコンテナだけが対象です。通常モードでログインし直してください"));
    }
    let sid = &s.user.sid;
    if !b.enabled {
        state.store.set_unattended(sid, None).map_err(internal)?;
        audit_local(&state, &s, "unattended disable", "", "success");
        return Ok(Json(json!({ "ok": true, "enabled": false })));
    }
    if let Some(reason) = unavailable(&state, &s) {
        return Err(ApiError::new(StatusCode::CONFLICT, reason));
    }
    if let Err(e) = try_out(&state, sid).await {
        audit_local(&state, &s, "unattended enable", "", &format!("failure: {e}"));
        state.unattended.record(sid, false, e.clone());
        return Err(ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, format!("有効にできませんでした。{e}")));
    }
    state.store.set_unattended(sid, Some(jiff::Timestamp::now().as_second())).map_err(internal)?;
    audit_local(&state, &s, "unattended enable", "", "success");
    state.unattended.record(sid, true, "有効にするときの確認：成功");
    Ok(Json(json!({ "ok": true, "enabled": true })))
}

async fn try_out(state: &AppState, sid: &str) -> Result<(), String> {
    let user = provider(state)?.logon(sid).await?;
    let r = crate::autostart::run_logged(state, &user, wslc_commands::container_list(true)).await;
    match &r.outcome {
        Outcome::Success => Ok(()),
        o => {
            let detail = crate::autostart::first_line(&r.stderr);
            Err(format!("wslc でコンテナの一覧を取得できません（{}）", if detail.is_empty() { o.as_str().to_string() } else { detail }))
        }
    }
}

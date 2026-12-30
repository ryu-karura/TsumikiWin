//! 保存データ：たまった記録を接続ごとに示し、選んで消す。仕様は `docs/STORAGE.md` 2.2 節。

use crate::handlers::{audit_local, internal};
use crate::http::{ApiError, Authed};
use crate::store::DataKind;
use crate::AppState;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::Arc;

type St = State<Arc<AppState>>;

pub async fn list(State(state): St, Authed(s): Authed) -> Result<Json<Value>, ApiError> {
    let sid = &s.user.sid;
    let current = s.remote.as_ref().map(|r| r.id);
    let groups: Vec<Value> = state
        .store
        .connections(sid)
        .map_err(internal)?
        .iter()
        .map(|c| {
            // 1 つを開けなくても、ほかは出す
            let (u, error) = match state.store.usage(sid, c) {
                Ok(u) => (u, None),
                Err(e) => (Default::default(), Some(e.to_string())),
            };
            json!({
                "id": c.id, "kind": if c.local { "local" } else { "ssh" },
                "name": crate::remote::name_of(c), "label": c.label, "registered": c.registered,
                "current": if c.local { current.is_none() } else { current == Some(c.id) },
                "jobs": u.jobs, "runs": u.runs, "exports": u.exports, "links": u.links,
                "file_bytes": u.file_bytes, "last_used": u.last_used, "error": error,
            })
        })
        .collect();
    Ok(Json(json!({ "groups": groups, "common_bytes": state.store.common_bytes(), "backups": state.store.backups() })))
}

#[derive(Deserialize)]
pub struct RemoveBody {
    id: i64,
    /// 「登録なし」の接続では使わない（フォルダごと消す）
    #[serde(default)]
    kinds: Vec<DataKind>,
}

pub async fn remove(State(state): St, Authed(s): Authed, Json(b): Json<RemoveBody>) -> Result<Response, ApiError> {
    let sid = &s.user.sid;
    // 本人の接続だけから探すため、ほかのユーザーの記録は指定できない
    let rows = state.store.connections(sid).map_err(internal)?;
    let c = rows
        .into_iter()
        .find(|c| c.id == b.id)
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "接続が見つかりません。削除された可能性があります"))?;
    let removed = if c.registered {
        if b.kinds.is_empty() {
            return Err(ApiError::bad("削除する種類を選んでください"));
        }
        let n = state.store.remove_data(sid, &c, &b.kinds).map_err(internal)?;
        if b.kinds.contains(&DataKind::Jobs) {
            state.jobs.forget_finished(sid, (!c.local).then_some(c.id));
        }
        n as i64
    } else {
        let u = state.store.usage(sid, &c).unwrap_or_default();
        crate::remote::delete_all(&state, &s, c.id)?;
        u.jobs + u.runs + u.exports + u.links
    };
    let target = if c.local { "wslc" } else { &c.label };
    audit_local(&state, &s, "data delete", target, "success");
    Ok(Json(json!({ "ok": true, "removed": removed })).into_response())
}

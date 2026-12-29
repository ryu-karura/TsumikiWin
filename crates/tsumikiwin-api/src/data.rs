//! 保存データ：たまった記録を接続先ごとに示し、選んで消す。仕様は `docs/STORAGE.md` 2.1 節。

use crate::handlers::{audit_local, internal};
use crate::http::{ApiError, Authed};
use crate::store::DataKind;
use crate::AppState;
use axum::extract::State;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::Arc;

type St = State<Arc<AppState>>;

/// 接続先のキー（`ssh:<ラベル>`、podman は末尾に `|podman`）を、ラベルとコマンドに分ける。空はこの PC。
fn parse_key(key: &str) -> (&str, &'static str) {
    let Some(rest) = key.strip_prefix("ssh:") else { return ("", "wslc") };
    match rest.strip_suffix("|podman") {
        Some(label) => (label, "podman"),
        None => (rest, "docker"),
    }
}

pub async fn list(State(state): St, Authed(s): Authed) -> Result<Json<Value>, ApiError> {
    let sid = &s.user.sid;
    let mut usage = state.store.usage(sid).map_err(internal)?;
    // 記録が無くても、この PC の行は出す
    usage.entry(sid.clone()).or_default();
    let hosts = crate::remote::registered(&state, &s);
    let current = s.scope();
    let groups: Vec<Value> = usage
        .iter()
        .map(|(scope, u)| {
            let key = scope[sid.len()..].trim_start_matches('|');
            let (label, engine) = parse_key(key);
            let name = hosts.iter().find(|(_, l)| l == label).map(|(n, _)| n);
            json!({
                "key": key, "label": label, "engine": engine, "name": name,
                "registered": key.is_empty() || name.is_some(), "current": *scope == current,
                "jobs": u.jobs, "runs": u.runs, "exports": u.exports, "links": u.links,
                "bytes": u.bytes, "last_used": u.last_used,
            })
        })
        .collect();
    Ok(Json(json!({ "file_bytes": state.store.file_bytes(), "groups": groups })))
}

#[derive(Deserialize)]
pub struct RemoveBody {
    key: String,
    kinds: Vec<DataKind>,
}

pub async fn remove(State(state): St, Authed(s): Authed, Json(b): Json<RemoveBody>) -> Result<Response, ApiError> {
    if b.kinds.is_empty() {
        return Err(ApiError::bad("削除する種類を選んでください"));
    }
    // SID を必ず付けるため、ほかのユーザーの記録は指定できない
    let scope = if b.key.is_empty() { s.user.sid.clone() } else { format!("{}|{}", s.user.sid, b.key) };
    let removed = state.store.remove_data(&scope, &b.kinds).map_err(internal)?;
    if b.kinds.contains(&DataKind::Jobs) {
        state.jobs.forget_finished(&scope);
    }
    if let Err(e) = state.store.compact() {
        tracing::warn!("データベースを詰め直せません: {e}");
    }
    let (label, engine) = parse_key(&b.key);
    let target = if label.is_empty() { engine.to_string() } else { format!("{label} {engine}") };
    audit_local(&state, &s, "data delete", &target, "success");
    Ok(Json(json!({ "ok": true, "removed": removed })).into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_name_the_target() {
        assert_eq!(parse_key(""), ("", "wslc"));
        assert_eq!(parse_key("ssh:me@srv:2222"), ("me@srv:2222", "docker"));
        assert_eq!(parse_key("ssh:me@srv|podman"), ("me@srv", "podman"));
    }
}

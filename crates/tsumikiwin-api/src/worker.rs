//! 常駐処理（`docs/RUNTIME.md` 7 章）。
//!
//! 自動起動・スケジュール・再起動の確認を、接続（この PC の Windows ユーザー）ごとの別のタスクで動かす。
//! 1 つの接続の失敗や待ち時間を、ほかの接続に影響させない。停止した人の分は始めない。

use crate::autostart::Trigger;
use crate::handlers::{audit_local, internal};
use crate::http::{ApiError, Authed};
use crate::unattended::Last;
use crate::AppState;
use axum::extract::State;
use axum::http::StatusCode;
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::sync::{Arc, Mutex};
use tokio::task::JoinHandle;
use winauth::UserContext;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Task {
    Autostart,
    Schedule,
    Restarts,
}

impl Task {
    const ALL: [Task; 3] = [Task::Autostart, Task::Schedule, Task::Restarts];

    fn id(self) -> &'static str {
        match self {
            Task::Autostart => "autostart",
            Task::Schedule => "schedule",
            Task::Restarts => "restarts",
        }
    }
    fn label(self) -> &'static str {
        match self {
            Task::Autostart => "自動起動",
            Task::Schedule => "スケジュール",
            Task::Restarts => "再起動の確認",
        }
    }
    /// この起動方法と設定で動くか。
    fn enabled(self, state: &AppState) -> bool {
        match self {
            Task::Autostart | Task::Restarts => state.cfg.autostart_when.is_some(),
            Task::Schedule => state.cfg.schedule_when.is_some(),
        }
    }
}

type Key = (String, Task);

/// 接続と処理の組ごとの、実行中の印と最後の結果（メモリだけ。再起動で消える）。
#[derive(Default)]
pub struct WorkerState {
    busy: Mutex<HashSet<Key>>,
    last: Mutex<HashMap<Key, Last>>,
}

impl WorkerState {
    pub fn is_busy(&self, sid: &str, task: Task) -> bool {
        self.busy.lock().unwrap().contains(&(sid.to_string(), task))
    }
}

/// 途中で止まっても、実行中の印を必ず消す。
struct Busy(Arc<AppState>, Key);
impl Drop for Busy {
    fn drop(&mut self) {
        if let Ok(mut b) = self.0.worker.busy.lock() {
            b.remove(&self.1);
        }
    }
}

/// 結果。`None` は、対象が無く何もしなかったとき。
pub type Outcome = Option<Result<String, String>>;

/// `sid` の処理を別のタスクで始める。停止中と、前回が終わっていないときは始めない。
pub(crate) fn start<F>(state: &Arc<AppState>, sid: &str, task: Task, work: F) -> Option<JoinHandle<()>>
where
    F: Future<Output = Outcome> + Send + 'static,
{
    let key = (sid.to_string(), task);
    if state.store.worker_stopped(sid) || !state.worker.busy.lock().unwrap().insert(key.clone()) {
        return None;
    }
    let busy = Busy(state.clone(), key);
    Some(tokio::spawn(async move {
        let result = match tokio::spawn(work).await {
            Ok(r) => r,
            Err(e) => {
                tracing::error!("常駐処理（{}、{}）が内部エラーで止まりました: {e}", task.label(), busy.1 .0);
                Some(Err("内部エラーで止まりました。次の機会にもう一度試します（詳しくはアプリログ）".into()))
            }
        };
        if let Some(r) = result {
            let ok = r.is_ok();
            let last = Last { at: jiff::Timestamp::now().as_second(), ok, message: r.unwrap_or_else(|e| e) };
            busy.0.worker.last.lock().unwrap().insert(busy.1.clone(), last);
        }
    }))
}

/// きっかけごとの自動起動。終わるまで待つ。`signed_in` は、Windows にサインイン中ならそのトークン。
pub async fn autostart(state: &Arc<AppState>, sid: &str, signed_in: Option<Arc<UserContext>>, trigger: Trigger) {
    let (st, id) = (state.clone(), sid.to_string());
    let work = async move { crate::unattended::autostart(&st, &id, signed_in, trigger).await };
    if let Some(h) = start(state, sid, Task::Autostart, work) {
        let _ = h.await;
    }
}

// ---------- API ----------

type St = State<Arc<AppState>>;
type R = Result<Json<Value>, ApiError>;

const NORMAL_ONLY: &str = "通常の権限のコンテナだけが対象です。通常モードでログインし直してください";

pub async fn get(State(state): St, Authed(s): Authed) -> R {
    if s.user.elevated {
        return Ok(Json(json!({ "available": false, "reason": NORMAL_ONLY })));
    }
    Ok(Json(status(&state, &s.user.sid)))
}

fn status(state: &AppState, sid: &str) -> Value {
    let (mut any, mut failed) = (false, false);
    let tasks: Vec<Value> = Task::ALL
        .iter()
        .map(|&t| {
            let enabled = t.enabled(state);
            let last = state.worker.last.lock().unwrap().get(&(sid.to_string(), t)).cloned();
            any |= enabled;
            failed |= enabled && last.as_ref().is_some_and(|l| !l.ok);
            json!({ "id": t.id(), "label": t.label(), "enabled": enabled, "busy": state.worker.is_busy(sid, t), "last": last })
        })
        .collect();
    let stopped = state.store.worker_stopped(sid);
    let name = match (any, stopped, failed) {
        (false, ..) => "off",
        (_, true, _) => "stopped",
        (.., true) => "failed",
        _ => "running",
    };
    json!({ "available": true, "state": name, "stopped": stopped, "tasks": tasks })
}

#[derive(Deserialize)]
pub struct Body {
    running: bool,
}

/// 自分の分だけを開始・停止する。開始したときに、自動起動は行わない。
pub async fn put(State(state): St, Authed(s): Authed, Json(b): Json<Body>) -> R {
    if s.user.elevated {
        return Err(ApiError::new(StatusCode::CONFLICT, NORMAL_ONLY));
    }
    let sid = &s.user.sid;
    let stopped_at = (!b.running).then(|| jiff::Timestamp::now().as_second());
    state.store.set_worker_stopped(sid, stopped_at).map_err(internal)?;
    if b.running {
        // 停止する前の失敗を、今の状態として出さない
        state.worker.last.lock().unwrap().retain(|(id, _), _| id != sid);
    }
    audit_local(&state, &s, if b.running { "worker start" } else { "worker stop" }, "", "success");
    Ok(Json(status(&state, sid)))
}

//! 長時間処理（pull / push / build など）のジョブ管理（設計書 7.7 節）。

use crate::session::{random_token, Session};
use crate::store::JobRecord;
use crate::AppState;
use serde::Serialize;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::sync::broadcast;
use tsumikiwin_shared::JOB_HISTORY_MAX;
use wslc_commands::Redactor;
use wslc_runner::{StreamEvent, WslcCommand};

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum JobState {
    Running,
    Success,
    Failure,
    Cancelled,
    Timeout,
}

pub struct Job {
    pub id: String,
    /// 所有者と接続先（`Session::scope`）
    pub owner_sid: String,
    pub kind: String,
    pub title: String,
    pub started_at: i64,
    pub state: JobState,
    pub exit_code: Option<u32>,
    pub log: Vec<String>,
    pub tx: broadcast::Sender<String>,
    cancel: tokio::sync::watch::Sender<bool>,
}

#[derive(Serialize)]
pub struct JobInfo {
    pub id: String,
    pub kind: String,
    pub title: String,
    pub started_at: i64,
    pub state: JobState,
    pub exit_code: Option<u32>,
}

#[derive(Default)]
pub struct JobStore {
    jobs: Mutex<HashMap<String, Job>>,
}

/// `scope`（`Session::scope`）が、その接続のものか（docker と podman を区別しない）。
fn in_connection(scope: &str, sid: &str, id: Option<i64>) -> bool {
    match id {
        None => scope == sid,
        Some(id) => scope.strip_prefix(&format!("{sid}|{id}")).is_some_and(|rest| rest.starts_with('|')),
    }
}

fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

impl JobStore {
    /// 自分のジョブ一覧（実行中・完了直後）。
    pub fn list(&self, sid: &str) -> Vec<JobInfo> {
        let m = self.jobs.lock().unwrap();
        let mut v: Vec<_> = m
            .values()
            .filter(|j| j.owner_sid == sid)
            .map(|j| JobInfo {
                id: j.id.clone(),
                kind: j.kind.clone(),
                title: j.title.clone(),
                started_at: j.started_at,
                state: j.state.clone(),
                exit_code: j.exit_code,
            })
            .collect();
        v.sort_by_key(|j| std::cmp::Reverse(j.started_at));
        v
    }

    /// 過去ログと新着の購読を同時に取得する（所有者のみ）。
    pub fn subscribe(&self, id: &str, sid: &str) -> Option<(Vec<String>, broadcast::Receiver<String>, JobState)> {
        let m = self.jobs.lock().unwrap();
        let j = m.get(id).filter(|j| j.owner_sid == sid)?;
        Some((j.log.clone(), j.tx.subscribe(), j.state.clone()))
    }

    pub fn cancel(&self, id: &str, sid: &str) -> bool {
        let m = self.jobs.lock().unwrap();
        match m.get(id).filter(|j| j.owner_sid == sid && j.state == JobState::Running) {
            Some(j) => {
                let _ = j.cancel.send(true);
                true
            }
            None => false,
        }
    }

    /// 終わったジョブを一覧から外す（履歴を消したとき）。実行中のものは残す。`id` は SSH 接続先の台帳の ID で、`None` はこの PC。
    pub fn forget_finished(&self, sid: &str, id: Option<i64>) {
        self.jobs.lock().unwrap().retain(|_, j| !in_connection(&j.owner_sid, sid, id) || j.state == JobState::Running);
    }

    /// 履歴と同じ件数を超えた、古い終わったジョブを一覧から外す。実行中のものは数えず、残す。
    fn trim_finished(&self, scope: &str) {
        let mut m = self.jobs.lock().unwrap();
        let mut done: Vec<_> =
            m.values().filter(|j| j.owner_sid == scope && j.state != JobState::Running).map(|j| (j.started_at, j.id.clone())).collect();
        done.sort_by(|a, b| b.cmp(a));
        for (_, id) in done.iter().skip(JOB_HISTORY_MAX) {
            m.remove(id);
        }
    }

    /// その接続に実行中のジョブがあるか。
    pub fn is_running(&self, sid: &str, id: Option<i64>) -> bool {
        self.jobs.lock().unwrap().values().any(|j| j.state == JobState::Running && in_connection(&j.owner_sid, sid, id))
    }

    fn push(&self, id: &str, line: String) {
        let mut m = self.jobs.lock().unwrap();
        if let Some(j) = m.get_mut(id) {
            if j.log.len() < 20_000 {
                j.log.push(line.clone());
            }
            let _ = j.tx.send(line);
        }
    }
}

/// ジョブを開始して ID を返す。
pub fn start(state: &Arc<AppState>, s: &Arc<Session>, kind: &str, title: &str, cmd: WslcCommand) -> String {
    start_then(state, s, kind, title, cmd, || {})
}

/// [`start`] と同じ。成功で終わったときだけ `on_success` を呼ぶ。
pub fn start_then(
    state: &Arc<AppState>,
    s: &Arc<Session>,
    kind: &str,
    title: &str,
    cmd: WslcCommand,
    on_success: impl FnOnce() + Send + 'static,
) -> String {
    let cmd = s.adapt(cmd);
    let id = random_token()[..16].to_string();
    let (tx, _) = broadcast::channel(512);
    let (ctx, mut crx) = tokio::sync::watch::channel(false);
    let started = now();
    state.jobs.jobs.lock().unwrap().insert(
        id.clone(),
        Job {
            id: id.clone(),
            owner_sid: s.scope(),
            kind: kind.into(),
            title: title.into(),
            started_at: started,
            state: JobState::Running,
            exit_code: None,
            log: vec![],
            tx,
            cancel: ctx,
        },
    );
    let ckey = crate::console::key_of(s);
    let cseq = state.console.begin_job(&ckey, "job", &cmd, Some(id.clone()));
    let t0 = std::time::Instant::now();
    let redactor = Redactor::new(&cmd);
    let (state2, s2, id2, kind2, title2) = (state.clone(), s.clone(), id.clone(), kind.to_string(), title.to_string());
    tokio::spawn(async move {
        let timeout = cmd.timeout;
        // 並行数制限：枠が空くまでキュー待ち
        let _permit = s2.limiter.clone().acquire_owned().await.ok();
        let mut stream = state2.exec.stream(&s2.identity, cmd);
        let deadline = async {
            match timeout {
                Some(t) => tokio::time::sleep(t).await,
                None => std::future::pending().await,
            }
        };
        tokio::pin!(deadline);
        let (mut exit, mut final_state) = (None, JobState::Failure);
        loop {
            tokio::select! {
                ev = stream.rx.recv() => match ev {
                    Some(StreamEvent::Stdout(l)) | Some(StreamEvent::Stderr(l)) => state2.jobs.push(&id2, redactor.apply(l)),
                    Some(StreamEvent::Exit(c)) => {
                        exit = c;
                        final_state = if c == Some(0) { JobState::Success } else { JobState::Failure };
                        break;
                    }
                    None => break,
                },
                _ = crx.changed() => { stream.cancel(); final_state = JobState::Cancelled; break; }
                _ = &mut deadline => { stream.cancel(); final_state = JobState::Timeout; break; }
            }
        }
        if final_state == JobState::Success {
            on_success();
        }
        let log = {
            let mut m = state2.jobs.jobs.lock().unwrap();
            let Some(j) = m.get_mut(&id2) else { return };
            j.state = final_state.clone();
            j.exit_code = exit;
            j.log.join("\n")
        };
        let code = exit.map_or_else(String::new, |c| format!("（終了コード {c}）"));
        // コンソールには末尾の 60 行だけ
        let tail: Vec<&str> = log.lines().rev().take(60).collect::<Vec<_>>().into_iter().rev().collect();
        let outcome = match final_state {
            JobState::Success => "success",
            JobState::Failure => "failure",
            JobState::Cancelled => "cancelled",
            JobState::Timeout => "timeout",
            JobState::Running => "running",
        };
        state2.jobs.push(&id2, format!("[終了] {}{code}", tsumikiwin_shared::reply::outcome_label(outcome)));
        state2.console.finish(&ckey, cseq, outcome, exit, t0.elapsed().as_millis() as u64, &tail.join("\n"));
        let rec = JobRecord {
            id: id2.clone(),
            kind: kind2,
            title: title2,
            started_at: started,
            finished_at: now(),
            exit_code: exit.map(i64::from),
            outcome: format!("{final_state:?}").to_lowercase(),
            log,
        };
        if let Err(e) = state2.store.add_job(&s2.scope(), &rec) {
            tracing::warn!("ジョブ履歴の保存に失敗: {e}");
        }
        state2.jobs.trim_finished(&s2.scope());
    });
    id
}

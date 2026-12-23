//! スケジュール実行：決めた日時に、コンテナの起動・停止・再起動・コンテナ内のコマンドを実行する。
//!
//! - 登録はユーザー（SID）ごとに DB に保存する。実行は必ずそのユーザー本人の通常のトークンで行う（呼び出し側が渡す）
//! - 「次回の予定」も DB に持つ。止まっていた間に過ぎた予定は、設定により 1 回だけ実行するか、見送る
//! - 同じスケジュールは重ねて実行しない。結果はスケジュールごとに `SCHEDULE_RUN_MAX` 件まで残す

use crate::handlers::{audit, internal};
use crate::http::{ApiError, Authed};
use crate::session::Session;
use crate::store::{ScheduleRow, ScheduleRun};
use crate::{AppState, AuditEvent};
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use chrono::{DateTime, Datelike, Days, Local, Months, NaiveDate, NaiveDateTime, NaiveTime, TimeDelta, TimeZone, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::Semaphore;
use winauth::UserContext;
use wslc_commands as c;
use wslc_commands::ContainerAction;
use wslc_model::{parse_list, ContainerSummary};
use wslc_runner::{CancelToken, CommandResult, Outcome, WslcCommand};

/// 予定からこの秒数を過ぎていたら「過ぎた予定」として扱う。
const LATE_SEC: i64 = 300;
const TICK: Duration = Duration::from_secs(10);
/// 起動直後は自動起動を先に始めさせる。
const FIRST_TICK: Duration = Duration::from_secs(15);
/// 1 コンテナあたりに残す出力の文字数（末尾）。
const OUTPUT_LIMIT: usize = 4000;
const MAX_SCHEDULES: usize = 100;
const MAX_CONTAINERS: usize = 50;

/// いつ実行するか。時刻はこの PC の現地時刻。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum When {
    /// 一定間隔（分）
    Interval { minutes: u32 },
    /// 曜日と時刻（0 = 日曜）。毎日は 7 つすべて
    Weekly { days: Vec<u8>, time: String },
    /// 毎月の日と時刻。その月に無い日は月末
    Monthly { day: u8, time: String },
    /// 1 回だけ（`2026-01-31T09:00`）
    Once { at: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Action {
    Start,
    Stop,
    Restart,
    /// コンテナの中で `command` を実行する
    Exec,
}

fn default_timeout() -> u32 {
    60
}

/// スケジュールの内容。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Spec {
    pub name: String,
    pub enabled: bool,
    pub action: Action,
    /// 対象のコンテナ名（この順に 1 つずつ実行する）
    pub containers: Vec<String>,
    /// `Exec` のコマンド（1 行）。コンテナの `/bin/sh -c` に渡す
    #[serde(default)]
    pub command: String,
    pub when: When,
    /// 止まっていた間に過ぎた予定を、動ける状態になったときに 1 回だけ実行する
    #[serde(default)]
    pub catch_up: bool,
    /// `Exec` の制限時間（分、コンテナごと）
    #[serde(default = "default_timeout")]
    pub timeout_min: u32,
}

/// コンテナ 1 つの結果。
#[derive(Debug, Clone, Serialize)]
struct Item {
    name: String,
    ok: bool,
    exit_code: Option<u32>,
    message: String,
    output: String,
}

fn parse_time(s: &str) -> Option<NaiveTime> {
    NaiveTime::parse_from_str(s, "%H:%M").ok()
}
fn parse_at(s: &str) -> Option<NaiveDateTime> {
    NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M").ok()
}

/// 現地時刻を確定する。夏時間で 2 回ある時刻は早いほう、存在しない時刻は存在する直後の時刻。
fn resolve<Z: TimeZone>(tz: &Z, t: NaiveDateTime) -> Option<DateTime<Z>> {
    (0..=12).find_map(|i| tz.from_local_datetime(&(t + TimeDelta::minutes(15 * i))).earliest())
}

impl When {
    fn validate(&self) -> Result<(), &'static str> {
        const TIME: &str = "時刻は 09:30 の形で指定してください";
        match self {
            When::Interval { minutes } if !(1..=10080).contains(minutes) => Err("間隔は 1〜10080 分（7 日）で指定してください"),
            When::Weekly { days, .. } if days.is_empty() || days.iter().any(|d| *d > 6) => Err("曜日を 1 つ以上選んでください"),
            When::Monthly { day, .. } if !(1..=31).contains(day) => Err("日は 1〜31 で指定してください"),
            When::Weekly { time, .. } | When::Monthly { time, .. } if parse_time(time).is_none() => Err(TIME),
            When::Once { at } if parse_at(at).is_none() => Err("実行する日時を指定してください"),
            _ => Ok(()),
        }
    }

    /// `after` より後の最初の予定。`from` は間隔の起点（前回の予定。登録したときは現在）。
    fn next<Z: TimeZone>(&self, from: &DateTime<Z>, after: &DateTime<Z>) -> Option<DateTime<Z>> {
        let tz = after.timezone();
        let today = after.naive_local().date();
        let first = |dates: &mut dyn Iterator<Item = NaiveDate>, time: &str| {
            let time = parse_time(time)?;
            dates.filter_map(|d| resolve(&tz, d.and_time(time))).find(|t| t > after)
        };
        match self {
            When::Interval { minutes } => {
                let step = i64::from((*minutes).max(1)) * 60;
                let n = (after.timestamp() - from.timestamp()).max(0) / step + 1;
                Some(from.clone() + TimeDelta::seconds(n * step))
            }
            When::Weekly { days, time } => {
                let mut dates = (0..=8).filter_map(|i| today.checked_add_days(Days::new(i)));
                first(&mut dates.by_ref().filter(|d| days.contains(&(d.weekday().num_days_from_sunday() as u8))), time)
            }
            When::Monthly { day, time } => {
                let month = today.with_day(1)?;
                let mut dates = (0..=2).filter_map(|i| {
                    let m = month.checked_add_months(Months::new(i))?;
                    (28..=u32::from(*day)).rev().chain(Some(u32::from(*day))).find_map(|d| m.with_day(d))
                });
                first(&mut dates, time)
            }
            When::Once { at } => resolve(&tz, parse_at(at)?).filter(|t| t > after),
        }
    }
}

impl Spec {
    /// 保存できる形に整える。
    fn checked(mut self) -> Result<Self, ApiError> {
        self.name = self.name.trim().to_string();
        if self.name.is_empty() || self.name.chars().count() > 64 || self.name.chars().any(char::is_control) {
            return Err(ApiError::bad("名前は 1〜64 文字で指定してください"));
        }
        let mut seen = std::collections::HashSet::new();
        self.containers.retain(|n| seen.insert(n.clone()));
        if self.containers.is_empty() || self.containers.len() > MAX_CONTAINERS {
            return Err(ApiError::bad(format!("対象のコンテナを 1〜{MAX_CONTAINERS} 件選んでください")));
        }
        self.command = if self.action == Action::Exec { self.command.trim().to_string() } else { String::new() };
        if self.command.chars().count() > 4000 {
            return Err(ApiError::bad("コマンドは 4000 文字までです"));
        }
        if !(1..=1440).contains(&self.timeout_min) {
            return Err(ApiError::bad("制限時間は 1〜1440 分で指定してください"));
        }
        self.when.validate().map_err(ApiError::bad)?;
        // 引数インジェクション（`-` 始まり）・空や改行入りのコマンドは、ここで拒否する
        for n in &self.containers {
            self.build(n, 0)?;
        }
        Ok(self)
    }

    fn build(&self, container: &str, stop_timeout: u32) -> Result<WslcCommand, c::CommandError> {
        let act = |a| c::container_action(a, &[container.to_string()], false, false, stop_timeout);
        match self.action {
            Action::Start => act(ContainerAction::Start),
            Action::Stop => act(ContainerAction::Stop),
            Action::Restart => act(ContainerAction::Restart),
            Action::Exec => {
                let mut cmd = c::container_exec_line(container, &self.command)?;
                cmd.timeout = Some(Duration::from_secs(u64::from(self.timeout_min) * 60));
                Ok(cmd)
            }
        }
    }

    /// 登録・変更したときの次回の予定。
    fn first_run(&self) -> Result<Option<i64>, ApiError> {
        if !self.enabled {
            return Ok(None);
        }
        let now = Local::now();
        match self.when.next(&now, &now) {
            Some(t) => Ok(Some(t.timestamp())),
            None => Err(ApiError::bad("実行する日時が過ぎています。これからの日時を指定してください")),
        }
    }
}

/// 実行中のスケジュール（ID → 取消の印）と、ユーザーごとの同時実行の上限。
#[derive(Default)]
pub struct ScheduleState {
    running: Mutex<HashMap<i64, CancelToken>>,
    limiters: Mutex<HashMap<String, Arc<Semaphore>>>,
}

impl ScheduleState {
    fn is_running(&self, id: i64) -> bool {
        self.running.lock().unwrap().contains_key(&id)
    }
    /// 実行中の印を付ける。既に実行中なら `None`。
    fn begin(&self, id: i64) -> Option<CancelToken> {
        let mut m = self.running.lock().unwrap();
        if m.contains_key(&id) {
            return None;
        }
        let t = CancelToken::new();
        m.insert(id, t.clone());
        Some(t)
    }
    fn limiter(&self, sid: &str, new: impl FnOnce() -> Arc<Semaphore>) -> Arc<Semaphore> {
        self.limiters.lock().unwrap().entry(sid.to_string()).or_insert_with(new).clone()
    }
}

/// 途中で失敗しても、実行中の印を必ず消す。
struct Running {
    state: Arc<AppState>,
    id: i64,
}
impl Drop for Running {
    fn drop(&mut self) {
        if let Ok(mut m) = self.state.schedule.running.lock() {
            m.remove(&self.id);
        }
    }
}

fn now() -> i64 {
    Utc::now().timestamp()
}

fn tail(s: &str) -> String {
    let s = s.trim();
    let n = s.chars().count();
    if n > OUTPUT_LIMIT {
        format!("…（先頭を省略）\n{}", s.chars().skip(n - OUTPUT_LIMIT).collect::<String>())
    } else {
        s.to_string()
    }
}

/// 予定を確かめ続ける。`users` は、いま実行できるユーザー本人（トークン）を返す。予定があるときだけ呼ぶ。
pub async fn run_loop<F, U>(state: Arc<AppState>, users: U)
where
    F: Future<Output = Vec<Arc<UserContext>>> + Send,
    U: Fn() -> F + Send,
{
    tokio::time::sleep(FIRST_TICK).await;
    loop {
        if state.store.schedule_due(now()) {
            let mut seen = std::collections::HashSet::new();
            for u in users().await {
                // 同じユーザーが複数の端末セッションを持つことがある
                if seen.insert(u.sid.clone()) {
                    tick(&state, &u, now());
                }
            }
        }
        tokio::time::sleep(TICK).await;
    }
}

/// `user` の、予定の時刻を過ぎたスケジュールを始める（完了は待たない）。
pub fn tick(state: &Arc<AppState>, user: &Arc<UserContext>, now: i64) {
    for row in state.store.schedules(&user.sid) {
        let Some(due) = row.next_run.filter(|t| *t <= now) else { continue };
        let Ok(spec) = serde_json::from_str::<Spec>(&row.json) else { continue };
        let late = now - due > LATE_SEC;
        // 起動直後の埋め合わせは、自動起動（対象のコンテナを起動中かもしれない）が終わるのを待つ
        if late && spec.catch_up && state.autostart.is_running(&user.sid) {
            continue;
        }
        let at = |t: i64| Local.timestamp_opt(t, 0).earliest();
        let next = at(due).zip(at(now)).and_then(|(due, now)| spec.when.next(&due, &now)).map(|t| t.timestamp());
        match state.store.claim_schedule(&row, next) {
            Ok(true) => {}
            Ok(false) => continue,
            Err(e) => {
                tracing::warn!("スケジュール「{}」の次回の予定を保存できないため、実行しません: {e}", spec.name);
                continue;
            }
        }
        if late && !spec.catch_up {
            skip(state, &row, &spec, now, "予定の時刻に動いていなかったため、見送りました");
            continue;
        }
        let trigger = if late { "過ぎた予定の実行" } else { "予定" };
        if !launch(state, user, &row, &spec, trigger) {
            skip(state, &row, &spec, now, "前回の実行が終わっていないため、見送りました");
        }
    }
}

fn skip(state: &AppState, row: &ScheduleRow, spec: &Spec, now: i64, message: &str) {
    tracing::warn!("スケジュール「{}」：{message}", spec.name);
    let r = ScheduleRun {
        started_at: now,
        finished_at: now,
        trigger: "予定".into(),
        outcome: "skipped".into(),
        message: message.into(),
        items: json!([]),
    };
    if let Err(e) = state.store.add_schedule_run(row.id, &r) {
        tracing::warn!("スケジュールの記録を保存できません: {e}");
    }
}

/// 別のタスクで実行を始める。既に実行中なら `false`。`user`（トークン）は終わるまで保持する。
fn launch(state: &Arc<AppState>, user: &Arc<UserContext>, row: &ScheduleRow, spec: &Spec, trigger: &str) -> bool {
    let Some(cancel) = state.schedule.begin(row.id) else { return false };
    let guard = Running { state: state.clone(), id: row.id };
    let (user, spec, trigger, id) = (user.clone(), spec.clone(), trigger.to_string(), row.id);
    tokio::spawn(async move {
        run(&guard.state, &user, id, &spec, trigger, &cancel).await;
        drop(guard);
    });
    true
}

async fn run(state: &Arc<AppState>, user: &UserContext, id: i64, spec: &Spec, trigger: String, cancel: &CancelToken) {
    tracing::info!("スケジュール「{}」を始めます（{trigger}、{}）", spec.name, user.account);
    let mut rec =
        ScheduleRun { started_at: now(), finished_at: 0, trigger, outcome: "running".into(), message: String::new(), items: json!([]) };
    let run_id = state.store.add_schedule_run(id, &rec).inspect_err(|e| tracing::warn!("スケジュールの記録を保存できません: {e}")).ok();

    // 現在の状態（取れなければ、そのまま実行を試す）
    let r = run_logged(state, user, c::container_list(true), cancel).await;
    let known: Option<Vec<ContainerSummary>> = if r.outcome.is_ok() { parse_list(&r.stdout).ok() } else { None };
    let mut items = vec![];
    for name in &spec.containers {
        if cancel.is_cancelled() {
            break;
        }
        items.push(run_one(state, user, spec, name, known.as_deref(), cancel).await);
    }

    let failed = items.iter().filter(|i| !i.ok).count();
    let (outcome, message) = if cancel.is_cancelled() {
        ("cancelled", "取り消しました".to_string())
    } else if failed > 0 {
        ("failure", format!("{} 件中 {failed} 件失敗しました", items.len()))
    } else {
        ("success", format!("{} 件成功しました", items.len()))
    };
    state.audit.record(AuditEvent {
        event_id: 1100,
        user: user.account.clone(),
        action: "schedule run".into(),
        target: spec.name.clone(),
        result: outcome.into(),
    });
    rec.finished_at = now();
    rec.outcome = outcome.into();
    rec.message = message;
    rec.items = json!(items);
    if let Some(Err(e)) = run_id.map(|i| state.store.finish_schedule_run(i, &rec)) {
        tracing::warn!("スケジュールの記録を保存できません: {e}");
    }
}

async fn run_one(
    state: &AppState,
    user: &UserContext,
    spec: &Spec,
    name: &str,
    known: Option<&[ContainerSummary]>,
    cancel: &CancelToken,
) -> Item {
    let done = |ok: bool, message: &str| Item { name: name.into(), ok, exit_code: None, message: message.into(), output: String::new() };
    if let Some(list) = known {
        match (spec.action, list.iter().find(|x| x.names.split(',').any(|n| n.trim() == name)).map(|x| x.is_running())) {
            (_, None) => return done(false, "コンテナが見つかりません。削除されたか名前が変わっています"),
            (Action::Start, Some(true)) => return done(true, "起動済み"),
            (Action::Stop, Some(false)) => return done(true, "停止済み"),
            (Action::Exec, Some(false)) => return done(false, "コンテナが停止中のため、コマンドを実行できません"),
            _ => {}
        }
    }
    let cmd = match spec.build(name, state.cfg.stop_timeout_sec) {
        Ok(cmd) => cmd,
        Err(e) => return done(false, &e.to_string()),
    };
    let r = run_logged(state, user, cmd, cancel).await;
    let message = match &r.outcome {
        Outcome::Success => "成功".to_string(),
        Outcome::Timeout => "制限時間を超えたため中断しました".into(),
        Outcome::Cancelled => "取り消しました".into(),
        Outcome::LaunchError(_) => "wslc を起動できません".into(),
        Outcome::Failure(_) | Outcome::PartialFailure => match r.exit_code {
            Some(code) => format!("失敗しました（終了コード {code}）"),
            None => "失敗しました".into(),
        },
    };
    Item {
        name: name.into(),
        ok: r.outcome.is_ok(),
        exit_code: r.exit_code,
        message,
        output: tail(&crate::console::join_output(&r.stdout, &r.stderr)),
    }
}

/// 実行して、そのユーザーの画面下のコンソールにも記録する（通常の権限だけ）。
async fn run_logged(state: &AppState, user: &UserContext, cmd: WslcCommand, cancel: &CancelToken) -> CommandResult {
    let limiter = state.schedule.limiter(&user.sid, || state.exec.new_limiter());
    let _p = limiter.acquire().await; // 閉じることはない
    let key = crate::console::key(&user.sid, false);
    let seq = state.console.begin(&key, "schedule", &cmd);
    let r = state.exec.run(&user.identity, cmd, cancel.clone()).await;
    state.console.finish_result(&key, seq, &r);
    r
}

// ---------- API ----------

type St = State<Arc<AppState>>;
type R = Result<Json<Value>, ApiError>;

/// 管理者モード（昇格トークン・別の wslc セッション）は対象外。昇格を伴う処理を無人で行わないため。
fn require_normal(s: &Session) -> Result<(), ApiError> {
    if s.user.elevated {
        Err(ApiError::new(StatusCode::CONFLICT, "スケジュールは通常モードのコンテナだけが対象です。通常モードでログインし直してください"))
    } else {
        Ok(())
    }
}

fn not_found() -> ApiError {
    ApiError::new(StatusCode::NOT_FOUND, "スケジュールが見つかりません。削除された可能性があります")
}

fn find(state: &AppState, s: &Session, id: i64) -> Result<ScheduleRow, ApiError> {
    state.store.schedules(&s.user.sid).into_iter().find(|r| r.id == id).ok_or_else(not_found)
}

pub async fn list(State(state): St, Authed(s): Authed) -> Json<Value> {
    let items: Vec<Value> = state
        .store
        .schedules(&s.user.sid)
        .into_iter()
        .map(|r| {
            json!({
                "id": r.id,
                "spec": serde_json::from_str::<Value>(&r.json).unwrap_or_default(),
                "next_run": r.next_run,
                "running": state.schedule.is_running(r.id),
                "last": state.store.schedule_runs(r.id, 1).first(),
            })
        })
        .collect();
    Json(json!({ "items": items, "when": state.cfg.schedule_when, "available": !s.user.elevated }))
}

pub async fn create(State(state): St, Authed(s): Authed, Json(b): Json<Spec>) -> R {
    require_normal(&s)?;
    let spec = b.checked()?;
    if state.store.schedules(&s.user.sid).len() >= MAX_SCHEDULES {
        return Err(ApiError::bad(format!("スケジュールは {MAX_SCHEDULES} 件までです。使わないものを削除してください")));
    }
    let next = spec.first_run()?;
    let id = state.store.add_schedule(&s.user.sid, &json!(spec).to_string(), next).map_err(internal)?;
    audit(&state, &s, "schedule add", &spec.name, "success");
    Ok(Json(json!({ "ok": true, "id": id, "next_run": next })))
}

pub async fn update(State(state): St, Authed(s): Authed, Path(id): Path<i64>, Json(b): Json<Spec>) -> R {
    require_normal(&s)?;
    let spec = b.checked()?;
    let next = spec.first_run()?;
    if !state.store.set_schedule(&s.user.sid, id, &json!(spec).to_string(), next).map_err(internal)? {
        return Err(not_found());
    }
    audit(&state, &s, "schedule set", &spec.name, "success");
    Ok(Json(json!({ "ok": true, "id": id, "next_run": next })))
}

/// 削除する。実行中なら取り消す。
pub async fn remove(State(state): St, Authed(s): Authed, Path(id): Path<i64>) -> R {
    require_normal(&s)?;
    if !state.store.remove_schedule(&s.user.sid, id).map_err(internal)? {
        return Err(not_found());
    }
    if let Some(t) = state.schedule.running.lock().unwrap().get(&id) {
        t.cancel();
    }
    audit(&state, &s, "schedule remove", &id.to_string(), "success");
    Ok(Json(json!({ "ok": true })))
}

/// 今すぐ実行する。完了は待たない。次回の予定は変えない。
pub async fn run_now(State(state): St, Authed(s): Authed, Path(id): Path<i64>) -> R {
    require_normal(&s)?;
    let row = find(&state, &s, id)?;
    let spec: Spec = serde_json::from_str(&row.json).map_err(internal)?;
    if !launch(&state, &s.user, &row, &spec, "手動実行") {
        return Err(ApiError::new(StatusCode::CONFLICT, "実行中です。終わってから再度お試しください"));
    }
    Ok(Json(json!({ "ok": true })))
}

pub async fn cancel(State(state): St, Authed(s): Authed, Path(id): Path<i64>) -> R {
    require_normal(&s)?;
    let row = find(&state, &s, id)?;
    match state.schedule.running.lock().unwrap().get(&row.id) {
        Some(t) => t.cancel(),
        None => return Err(ApiError::new(StatusCode::CONFLICT, "実行中ではありません")),
    }
    Ok(Json(json!({ "ok": true })))
}

pub async fn runs(State(state): St, Authed(s): Authed, Path(id): Path<i64>) -> R {
    let row = find(&state, &s, id)?;
    Ok(Json(json!({ "runs": state.store.schedule_runs(row.id, crate::store::SCHEDULE_RUN_MAX) })))
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::FixedOffset;

    fn t(s: &str) -> DateTime<FixedOffset> {
        let tz = FixedOffset::east_opt(9 * 3600).unwrap();
        tz.from_local_datetime(&parse_at(s).unwrap()).unwrap()
    }
    fn next(w: &When, after: &str) -> Option<String> {
        w.next(&t(after), &t(after)).map(|x| x.format("%Y-%m-%dT%H:%M").to_string())
    }

    #[test]
    fn weekly_and_once() {
        // 2026-12-23 は水曜
        let w = When::Weekly { days: vec![1, 3], time: "09:00".into() };
        assert_eq!(next(&w, "2026-12-23T08:59").unwrap(), "2026-12-23T09:00");
        assert_eq!(next(&w, "2026-12-23T09:00").unwrap(), "2026-12-28T09:00");
        let only_wed = When::Weekly { days: vec![3], time: "09:00".into() };
        assert_eq!(next(&only_wed, "2026-12-23T09:00").unwrap(), "2026-12-30T09:00");
        let once = When::Once { at: "2027-01-01T00:00".into() };
        assert_eq!(next(&once, "2026-12-31T23:59").unwrap(), "2027-01-01T00:00");
        assert!(next(&once, "2027-01-01T00:00").is_none());
    }

    #[test]
    fn monthly_uses_the_last_day_when_missing() {
        let w = When::Monthly { day: 31, time: "03:00".into() };
        assert_eq!(next(&w, "2027-01-31T03:00").unwrap(), "2027-02-28T03:00");
        assert_eq!(next(&w, "2027-02-28T03:00").unwrap(), "2027-03-31T03:00");
        let w = When::Monthly { day: 5, time: "03:00".into() };
        assert_eq!(next(&w, "2026-12-23T00:00").unwrap(), "2027-01-05T03:00");
    }

    #[test]
    fn interval_keeps_its_phase_after_a_gap() {
        let w = When::Interval { minutes: 30 };
        let n = w.next(&t("2026-12-23T10:00"), &t("2026-12-23T12:10")).unwrap();
        assert_eq!(n, t("2026-12-23T12:30"));
        assert_eq!(w.next(&t("2026-12-23T10:00"), &t("2026-12-23T10:30")).unwrap(), t("2026-12-23T11:00"));
    }

    #[test]
    fn invalid_when_is_rejected() {
        for w in [
            When::Interval { minutes: 0 },
            When::Weekly { days: vec![], time: "09:00".into() },
            When::Weekly { days: vec![7], time: "09:00".into() },
            When::Weekly { days: vec![1], time: "25:00".into() },
            When::Monthly { day: 0, time: "09:00".into() },
            When::Monthly { day: 1, time: "".into() },
            When::Once { at: "x".into() },
        ] {
            assert!(w.validate().is_err(), "{w:?}");
        }
    }
}

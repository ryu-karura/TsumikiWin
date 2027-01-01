//! スケジュール実行：決めた日時に、手順（コンテナの起動・停止、コマンド、確認、ボリュームのバックアップ）を順に実行する。
//!
//! - 登録はユーザー（SID）ごとに DB に保存する。実行は必ずそのユーザー本人の通常のトークンで行う（呼び出し側が渡す）
//! - 「次回の予定」も DB に持つ。止まっていた間に過ぎた予定は、設定により 1 回だけ実行するか、見送る
//! - 同じスケジュールは重ねて実行しない。結果はスケジュールごとに `SCHEDULE_RUN_MAX` 件まで残す
//! - 手順が失敗したら、後の手順は「必ず」のもの（止めたコンテナの起動など）だけを実行する。取り消したときも同じ

use crate::handlers::{audit_local, internal};
use crate::http::{ApiError, Authed};
use crate::session::Session;
use crate::store::{ExportRecord, ScheduleRow, ScheduleRun};
use crate::worker::{self, Task};
use crate::{AppState, AuditEvent};
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use jiff::civil::{Date, DateTime, Time};
use jiff::tz::{AmbiguousOffset, TimeZone};
use jiff::{Timestamp, ToSpan, ZonedDateTime};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::Semaphore;
use winauth::UserContext;
use wslc_commands as c;
use wslc_commands::ContainerAction;
use wslc_model::{parse_list, ContainerSummary, NamedResource};
use wslc_runner::{CancelToken, CommandResult, Outcome, WslcCommand};

/// 予定からこの秒数を過ぎていたら「過ぎた予定」として扱う。
const LATE_SEC: i64 = 300;
const TICK: Duration = Duration::from_secs(10);
/// 起動直後は自動起動を先に始めさせる。
const FIRST_TICK: Duration = Duration::from_secs(15);
/// 手順 1 つあたりに残す出力の文字数（末尾）。
const OUTPUT_LIMIT: usize = 4000;
const MAX_SCHEDULES: usize = 100;
const MAX_STEPS: usize = 50;
/// 「状態の確認」で一覧を取り直す間隔。
const CONFIRM_INTERVAL: Duration = Duration::from_secs(2);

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

/// 手順の内容。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "kebab-case")]
pub enum Op {
    Start {
        container: String,
    },
    Stop {
        container: String,
    },
    Restart {
        container: String,
    },
    /// コンテナの中で 1 行のコマンドを実行する（`/bin/sh -c` に渡す）
    Exec {
        container: String,
        command: String,
    },
    /// 変化の確認：コンテナの中のコマンドの標準出力を、前回成功した実行のときと比べる
    Check {
        container: String,
        command: String,
    },
    /// 状態の確認：実行中（`running`）か停止中になるまで、制限時間まで待つ
    Confirm {
        container: String,
        running: bool,
    },
    /// ボリュームを `<dir>/<volume>-<日時>.tar` に書き出し、新しい `keep` 個だけ残す（0 は消さない）
    Backup {
        volume: String,
        dir: String,
        #[serde(default)]
        keep: u32,
        /// 補助コンテナのイメージ（空なら既定）
        #[serde(default)]
        image: String,
    },
}

/// 手順を実行する条件。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RunIf {
    /// ここまでに失敗が無いとき
    #[default]
    Ok,
    /// 失敗が無く、直前の「変化の確認」で変化があったとき
    Changed,
    /// 失敗・取消の後でも必ず（後片付け）
    Always,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Step {
    #[serde(flatten)]
    pub op: Op,
    #[serde(default)]
    pub run: RunIf,
    /// 制限時間（分）。起動・停止・再起動は wslc の操作の既定（120 秒）を使う
    #[serde(default = "default_timeout")]
    pub timeout_min: u32,
}

fn default_timeout() -> u32 {
    60
}

/// スケジュールの内容。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Spec {
    pub name: String,
    pub enabled: bool,
    pub when: When,
    /// 上から順に実行する
    pub steps: Vec<Step>,
    /// 止まっていた間に過ぎた予定を、動ける状態になったときに 1 回だけ実行する
    #[serde(default)]
    pub catch_up: bool,
}

/// 手順 1 つの結果。
#[derive(Debug, Clone, Serialize)]
struct Item {
    name: String,
    /// `ok` / `failed` / `skipped`
    state: &'static str,
    exit_code: Option<u32>,
    message: String,
    output: String,
}

fn parse_time(s: &str) -> Option<Time> {
    Time::strptime("%H:%M", s).ok()
}
fn parse_at(s: &str) -> Option<DateTime> {
    DateTime::strptime("%Y-%m-%dT%H:%M", s).ok()
}

/// 現地時刻を確定する。夏時間で 2 回ある時刻は早いほう、存在しない時刻は存在する直後の時刻。
fn resolve(tz: &TimeZone, t: DateTime) -> Option<ZonedDateTime> {
    (0..=12).find_map(|i| {
        let a = tz.to_ambiguous_zoned_datetime(t.checked_add((15 * i).minutes()).ok()?);
        if matches!(a.offset(), AmbiguousOffset::Gap { .. }) {
            return None;
        }
        a.earlier().ok()
    })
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
    fn next(&self, from: &ZonedDateTime, after: &ZonedDateTime) -> Option<ZonedDateTime> {
        let tz = after.time_zone();
        let today = after.date();
        let first = |dates: &mut dyn Iterator<Item = Date>, time: &str| {
            let time = parse_time(time)?;
            dates.filter_map(|d| resolve(tz, d.to_datetime(time))).find(|t| t > after)
        };
        match self {
            When::Interval { minutes } => {
                let step = i64::from((*minutes).max(1)) * 60;
                let n = (after.timestamp().as_second() - from.timestamp().as_second()).max(0) / step + 1;
                from.checked_add((n * step).seconds()).ok()
            }
            When::Weekly { days, time } => {
                let dates = (0..=8).filter_map(|i| today.checked_add(i.days()).ok());
                first(&mut dates.filter(|d| days.contains(&(d.weekday().to_sunday_zero_offset() as u8))), time)
            }
            When::Monthly { day, time } => {
                let mut dates = (0..=2).filter_map(|i| {
                    let m = today.first_of_month().checked_add(i.months()).ok()?;
                    Date::new(m.year(), m.month(), (*day as i8).min(m.days_in_month())).ok()
                });
                first(&mut dates, time)
            }
            When::Once { at } => resolve(tz, parse_at(at)?).filter(|t| t > after),
        }
    }
}

impl Op {
    /// 値を整えて検査する。引数インジェクション（`-` 始まり）・空や改行入りのコマンドは、ここで拒否する。
    fn check(&mut self) -> Result<(), String> {
        match self {
            Op::Exec { command, .. } | Op::Check { command, .. } => {
                *command = command.trim().to_string();
                if command.chars().count() > 4000 {
                    return Err("コマンドは 4000 文字までです".into());
                }
            }
            Op::Backup { volume, dir, keep, image } => {
                for v in [volume, dir, image] {
                    *v = v.trim().to_string();
                }
                if *keep > 1000 {
                    return Err("残す世代は 1000 個までです".into());
                }
            }
            _ => {}
        }
        self.command(0).map(|_| ()).map_err(|e| e.to_string())
    }

    /// 実行する `wslc`（「状態の確認」は一覧）。バックアップは書き出すファイルのパスも返す。
    fn command(&self, stop_timeout: u32) -> Result<(WslcCommand, Option<String>), c::CommandError> {
        let act = |a, n: &str| c::container_action(a, &[n.to_string()], false, false, stop_timeout);
        let cmd = match self {
            Op::Start { container } => act(ContainerAction::Start, container)?,
            Op::Stop { container } => act(ContainerAction::Stop, container)?,
            Op::Restart { container } => act(ContainerAction::Restart, container)?,
            Op::Exec { container, command } | Op::Check { container, command } => c::container_exec_line(container, command)?,
            Op::Confirm { container, .. } => {
                c::check_ref("コンテナ ID", container)?;
                c::container_list(true)
            }
            Op::Backup { volume, dir, keep, image } => {
                let image = if image.is_empty() { c::HELPER_IMAGE } else { image };
                let stamp = ZonedDateTime::now().strftime("%Y%m%d-%H%M%S").to_string();
                let (cmd, path) = c::volume_backup(volume, dir, &stamp, *keep, image)?;
                return Ok((cmd, Some(path)));
            }
        };
        Ok((cmd, None))
    }

    /// 対象のコンテナ。バックアップは無い。
    fn container(&self) -> Option<&str> {
        match self {
            Op::Start { container }
            | Op::Stop { container }
            | Op::Restart { container }
            | Op::Exec { container, .. }
            | Op::Check { container, .. }
            | Op::Confirm { container, .. } => Some(container),
            Op::Backup { .. } => None,
        }
    }

    /// 記録に出す名前。
    fn label(&self) -> String {
        match self {
            Op::Start { container } => format!("起動：{container}"),
            Op::Stop { container } => format!("停止：{container}"),
            Op::Restart { container } => format!("再起動：{container}"),
            Op::Exec { container, .. } => format!("コマンド：{container}"),
            Op::Check { container, .. } => format!("変化の確認：{container}"),
            Op::Confirm { container, running } => format!("{}の確認：{container}", if *running { "起動" } else { "停止" }),
            Op::Backup { volume, .. } => format!("バックアップ：{volume}"),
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
        if self.steps.is_empty() || self.steps.len() > MAX_STEPS {
            return Err(ApiError::bad(format!("手順を 1〜{MAX_STEPS} 件追加してください")));
        }
        let mut checked = false;
        for (i, step) in self.steps.iter_mut().enumerate() {
            let bad = |m: String| ApiError::bad(format!("手順 {}：{m}", i + 1));
            step.op.check().map_err(bad)?;
            if !(1..=1440).contains(&step.timeout_min) {
                return Err(bad("制限時間は 1〜1440 分で指定してください".into()));
            }
            if step.run == RunIf::Changed && !checked {
                return Err(bad("「変化があったとき」を使うには、前に「変化の確認」の手順が要ります".into()));
            }
            checked |= matches!(step.op, Op::Check { .. });
        }
        self.when.validate().map_err(ApiError::bad)?;
        Ok(self)
    }

    /// 登録・変更したときの次回の予定。
    fn first_run(&self) -> Result<Option<i64>, ApiError> {
        if !self.enabled {
            return Ok(None);
        }
        let now = ZonedDateTime::now();
        match self.when.next(&now, &now) {
            Some(t) => Ok(Some(t.timestamp().as_second())),
            None => Err(ApiError::bad("実行する日時が過ぎています。これからの日時を指定してください")),
        }
    }
}

/// 実行中のスケジュール（SID と ID → 取消の印。ID はユーザーごとのデータベースで付ける）と、ユーザーごとの同時実行の上限。
#[derive(Default)]
pub struct ScheduleState {
    running: Mutex<HashMap<(String, i64), CancelToken>>,
    limiters: Mutex<HashMap<String, Arc<Semaphore>>>,
}

impl ScheduleState {
    fn is_running(&self, sid: &str, id: i64) -> bool {
        self.running.lock().unwrap().contains_key(&(sid.to_string(), id))
    }
    /// 実行中の印を付ける。既に実行中なら `None`。
    fn begin(&self, sid: &str, id: i64) -> Option<CancelToken> {
        let mut m = self.running.lock().unwrap();
        let key = (sid.to_string(), id);
        if m.contains_key(&key) {
            return None;
        }
        let t = CancelToken::new();
        m.insert(key, t.clone());
        Some(t)
    }
    fn limiter(&self, sid: &str, new: impl FnOnce() -> Arc<Semaphore>) -> Arc<Semaphore> {
        self.limiters.lock().unwrap().entry(sid.to_string()).or_insert_with(new).clone()
    }
}

/// 途中で失敗しても、実行中の印を必ず消す。
struct Running {
    state: Arc<AppState>,
    key: (String, i64),
}
impl Drop for Running {
    fn drop(&mut self) {
        if let Ok(mut m) = self.state.schedule.running.lock() {
            m.remove(&self.key);
        }
    }
}

fn now() -> i64 {
    Timestamp::now().as_second()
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

/// 予定を確かめ続ける。`users` は、サインイン中のユーザー本人（トークン）を返す。予定があるときだけ呼ぶ。
/// サインインしていない間も動かす人の分は、`unattended` で作る。
pub async fn run_loop<F, U>(state: Arc<AppState>, users: U)
where
    F: Future<Output = Vec<Arc<UserContext>>> + Send,
    U: Fn() -> F + Send,
{
    if let Err(e) = TimeZone::try_system() {
        tracing::warn!("この PC のタイムゾーンを取得できないため、スケジュールの時刻は UTC として扱います: {e}");
    }
    tokio::time::sleep(FIRST_TICK).await;
    loop {
        if !due_users(&state).is_empty() {
            // 接続ごとに別のタスクで始め、終わるのを待たない
            start_due(&state, &users().await);
        }
        tokio::time::sleep(TICK).await;
    }
}

/// 予定の時刻を過ぎたスケジュールを、本人のトークンで始める。`signed_in` はサインイン中のユーザー。
/// 始め終わるまで待つ（手順の完了は待たない）。
pub async fn run_due(state: &Arc<AppState>, signed_in: &[Arc<UserContext>]) {
    for h in start_due(state, signed_in) {
        let _ = h.await;
    }
}

/// 予定の時刻を過ぎたスケジュールがあり、常駐処理を停止していないユーザー。
fn due_users(state: &AppState) -> Vec<String> {
    state.store.schedule_due(now()).into_iter().filter(|sid| !state.store.worker_stopped(sid)).collect()
}

fn start_due(state: &Arc<AppState>, signed_in: &[Arc<UserContext>]) -> Vec<tokio::task::JoinHandle<()>> {
    due_users(state)
        .into_iter()
        .filter_map(|sid| {
            let own = signed_in.iter().find(|u| u.sid == sid).cloned();
            let (st, id) = (state.clone(), sid.clone());
            worker::start(state, &sid, Task::Schedule, async move { due(&st, &id, own).await })
        })
        .collect()
}

async fn due(state: &Arc<AppState>, sid: &str, own: Option<Arc<UserContext>>) -> worker::Outcome {
    match crate::unattended::user_for(state, sid, own).await {
        // 権限を用意している間に停止されたら、予定を残したままやめる
        Ok(_) if state.store.worker_stopped(sid) => None,
        Ok(Some(u)) => {
            if u.s4u {
                state.unattended.record(sid, true, "スケジュールの実行：権限の用意に成功");
            }
            tick(state, &u, now());
            Some(Ok("時刻の来た予定を始めました".into()))
        }
        Ok(None) => None,
        Err(e) => {
            fail_due(state, sid, now(), &e);
            Some(Err(e))
        }
    }
}

/// `user` の、予定の時刻を過ぎたスケジュールを始める（完了は待たない）。
pub fn tick(state: &Arc<AppState>, user: &Arc<UserContext>, now: i64) {
    for (row, spec, late) in claim_due(state, &user.sid, now) {
        let trigger = if late { "過ぎた予定の実行" } else { "予定" };
        if let Err(Refused::Running) = launch(state, user, &row, &spec, trigger) {
            record_unrun(state, &user.sid, &row, &spec, now, "skipped", "前回の実行が終わっていないため、見送りました");
        }
    }
}

/// 本人のトークンを用意できず、予定の時刻に実行できなかったことを記録する。
fn fail_due(state: &AppState, sid: &str, now: i64, message: &str) {
    for (row, spec, _) in claim_due(state, sid, now) {
        record_unrun(state, sid, &row, &spec, now, "failure", message);
        state.audit.record(AuditEvent {
            event_id: 1100,
            user: sid.into(),
            action: "schedule run".into(),
            target: spec.name,
            result: format!("failure: {message}"),
            remote: None,
            s4u: true,
        });
    }
}

/// 予定の時刻を過ぎたものを引き受けて次回に進め、実行するもの（と、遅れているか）を返す。
fn claim_due(state: &AppState, sid: &str, now: i64) -> Vec<(ScheduleRow, Spec, bool)> {
    let mut out = vec![];
    for row in state.store.schedules(sid) {
        let Some(due) = row.next_run.filter(|t| *t <= now) else { continue };
        let spec = match serde_json::from_str::<Spec>(&row.json) {
            Ok(s) => s,
            Err(e) => {
                tracing::warn!("スケジュール {} の内容を読めないため、予定を止めます: {e}", row.id);
                let _ = state.store.claim_schedule(sid, &row, None);
                continue;
            }
        };
        let late = now - due > LATE_SEC;
        // 起動直後の埋め合わせは、自動起動（対象のコンテナを起動中かもしれない）が終わるのを待つ
        if late && spec.catch_up && state.autostart.is_running(sid) {
            continue;
        }
        let tz = TimeZone::system();
        let at = |t: i64| Timestamp::from_second(t).ok().map(|t| t.to_zoned_datetime(tz.clone()));
        let next = at(due).zip(at(now)).and_then(|(due, now)| spec.when.next(&due, &now)).map(|t| t.timestamp().as_second());
        match state.store.claim_schedule(sid, &row, next) {
            Ok(true) => {}
            Ok(false) => continue,
            Err(e) => {
                tracing::warn!("スケジュール「{}」の次回の予定を保存できないため、実行しません: {e}", spec.name);
                continue;
            }
        }
        if late && !spec.catch_up {
            record_unrun(state, sid, &row, &spec, now, "skipped", "予定の時刻に動いていなかったため、見送りました");
            continue;
        }
        out.push((row, spec, late));
    }
    out
}

/// 実行しなかった予定を記録する。
fn record_unrun(state: &AppState, sid: &str, row: &ScheduleRow, spec: &Spec, now: i64, outcome: &str, message: &str) {
    tracing::warn!("スケジュール「{}」：{message}", spec.name);
    let r = ScheduleRun {
        started_at: now,
        finished_at: now,
        trigger: "予定".into(),
        outcome: outcome.into(),
        message: message.into(),
        items: json!([]),
    };
    if let Err(e) = state.store.add_schedule_run(sid, row.id, &r) {
        tracing::warn!("スケジュールの記録を保存できません: {e}");
    }
}

/// 実行を始められない理由。
enum Refused {
    Running,
    Removed,
}

/// 別のタスクで実行を始める。`user`（トークン）は終わるまで保持する。
fn launch(state: &Arc<AppState>, user: &Arc<UserContext>, row: &ScheduleRow, spec: &Spec, trigger: &str) -> Result<(), Refused> {
    let Some(cancel) = state.schedule.begin(&user.sid, row.id) else { return Err(Refused::Running) };
    let guard = Running { state: state.clone(), key: (user.sid.clone(), row.id) };
    // `row` を読んだ後に削除されていれば始めない。印を付けた後に確かめ、`remove` は消した後に印を見るため、
    // 同時に起きても、ここで気づくか `remove` が取り消すかのどちらかになる
    if !state.store.schedules(&user.sid).iter().any(|r| r.id == row.id) {
        return Err(Refused::Removed);
    }
    let (user, spec, trigger, id) = (user.clone(), spec.clone(), trigger.to_string(), row.id);
    tokio::spawn(async move {
        run(&guard.state, &user, id, &spec, trigger, &cancel).await;
        drop(guard);
    });
    Ok(())
}

async fn run(state: &Arc<AppState>, user: &UserContext, id: i64, spec: &Spec, trigger: String, cancel: &CancelToken) {
    tracing::info!("スケジュール「{}」を始めます（{trigger}、{}）", spec.name, user.account);
    let mut rec =
        ScheduleRun { started_at: now(), finished_at: 0, trigger, outcome: "running".into(), message: String::new(), items: json!([]) };
    let run_id =
        state.store.add_schedule_run(&user.sid, id, &rec).inspect_err(|e| tracing::warn!("スケジュールの記録を保存できません: {e}")).ok();

    let save = |rec: &ScheduleRun| {
        if let Some(Err(e)) = run_id.map(|i| state.store.finish_schedule_run(&user.sid, i, rec)) {
            tracing::warn!("スケジュールの記録を保存できません: {e}");
        }
    };
    let total = spec.steps.len();
    let mut items: Vec<Item> = Vec::with_capacity(total);
    let mut failed = None::<String>; // 最初に失敗した手順
    let mut changed = false; // 直前の「変化の確認」の結果
    let mut seen = vec![];
    for (i, step) in spec.steps.iter().enumerate() {
        rec.message = format!("手順 {} / {total} を実行中", i + 1);
        rec.items = json!(items);
        save(&rec);
        let label = step.op.label();
        let skip = match step.run {
            RunIf::Always => None,
            _ if cancel.is_cancelled() => Some("取り消したため、実行していません"),
            _ if failed.is_some() => Some("前の手順が失敗したため、実行していません"),
            RunIf::Changed if !changed => Some("変化が無いため、実行していません"),
            _ => None,
        };
        if let Some(m) = skip {
            items.push(Item { name: label, state: "skipped", exit_code: None, message: m.into(), output: String::new() });
            continue;
        }
        // 後片付けは、取り消した後でも最後まで行う
        let token = if step.run == RunIf::Always { CancelToken::new() } else { cancel.clone() };
        let ctx = Ctx { state, user, id, cancel: &token };
        let done = run_step(&ctx, step).await;
        if let Some((key, value, diff)) = done.seen {
            changed = diff;
            seen.push((key, value));
        }
        if !done.ok && failed.is_none() {
            failed = Some(format!("手順 {}「{label}」で失敗しました", i + 1));
        }
        let state = if done.ok { "ok" } else { "failed" };
        items.push(Item { name: label, state, exit_code: done.exit_code, message: done.message, output: done.output });
    }

    let (outcome, message) = if cancel.is_cancelled() {
        ("cancelled", "取り消しました".to_string())
    } else if let Some(m) = failed {
        ("failure", m)
    } else {
        let n = items.iter().filter(|i| i.state == "skipped").count();
        let note = if n > 0 { format!("（{n} 件は変化が無いため省略）") } else { String::new() };
        ("success", format!("{} 件の手順が終わりました{note}", total - n))
    };
    // 見た値は、最後まで成功したときだけ覚える。途中で失敗したら、次回も「変化あり」としてやり直す
    if outcome == "success" {
        for (key, value) in &seen {
            if let Err(e) = state.store.set_schedule_seen(&user.sid, id, key, value) {
                tracing::warn!("変化の確認の結果を保存できません: {e}");
            }
        }
    }
    state.audit.record(AuditEvent {
        event_id: 1100,
        user: user.account.clone(),
        action: "schedule run".into(),
        target: spec.name.clone(),
        result: outcome.into(),
        remote: None,
        s4u: user.s4u,
    });
    rec.finished_at = now();
    rec.outcome = outcome.into();
    rec.message = message;
    rec.items = json!(items);
    save(&rec);
}

struct Ctx<'a> {
    state: &'a AppState,
    user: &'a UserContext,
    /// スケジュールの ID
    id: i64,
    cancel: &'a CancelToken,
}

struct Done {
    ok: bool,
    exit_code: Option<u32>,
    message: String,
    output: String,
    /// 「変化の確認」の（キー、今回の値、変化したか）
    seen: Option<(String, String, bool)>,
}

impl Done {
    fn of(ok: bool, message: impl Into<String>) -> Self {
        Done { ok, exit_code: None, message: message.into(), output: String::new(), seen: None }
    }
}

fn outcome_message(r: &CommandResult) -> String {
    match &r.outcome {
        Outcome::Success => "成功".to_string(),
        Outcome::Timeout => "制限時間を超えたため中断しました".into(),
        Outcome::Cancelled => "取り消しました".into(),
        Outcome::LaunchError(_) => "wslc を起動できません".into(),
        Outcome::Failure(_) | Outcome::PartialFailure => match r.exit_code {
            Some(code) => format!("失敗しました（終了コード {code}）"),
            None => "失敗しました".into(),
        },
    }
}

/// コンテナが実行中か。`Err` は一覧を取れないとき、`Ok(None)` は無いとき。
async fn is_running(x: &Ctx<'_>, name: &str) -> Result<Option<bool>, String> {
    let r = run_logged(x, c::container_list(true)).await;
    if !r.outcome.is_ok() {
        return Err(format!("コンテナの一覧を取得できません：{}", outcome_message(&r)));
    }
    let list = parse_list::<ContainerSummary>(&r.stdout).map_err(|e| format!("コンテナの一覧を読み取れません：{e}"))?;
    Ok(list.iter().find(|x| x.has_name(name)).map(|x| x.is_running()))
}

async fn run_step(x: &Ctx<'_>, step: &Step) -> Done {
    const MISSING: &str = "コンテナが見つかりません。削除されたか名前が変わっています";
    let timeout = Duration::from_secs(u64::from(step.timeout_min) * 60);
    if let Op::Confirm { container, running } = &step.op {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let now = is_running(x, container).await;
            match &now {
                Ok(None) => return Done::of(false, MISSING),
                Ok(Some(r)) if r == running => return Done::of(true, if *running { "起動しています" } else { "停止しています" }),
                _ => {}
            }
            if x.cancel.is_cancelled() {
                return Done::of(false, "取り消しました");
            }
            if tokio::time::Instant::now() + CONFIRM_INTERVAL > deadline {
                return Done::of(
                    false,
                    now.err().unwrap_or_else(|| format!("制限時間までに{}しませんでした", if *running { "起動" } else { "停止" })),
                );
            }
            tokio::time::sleep(CONFIRM_INTERVAL).await;
        }
    }
    // 状態が取れなければ、そのまま実行を試す
    if let Some(name) = step.op.container() {
        match (&step.op, is_running(x, name).await) {
            (_, Ok(None)) => return Done::of(false, MISSING),
            (Op::Start { .. }, Ok(Some(true))) => return Done::of(true, "起動済み"),
            (Op::Stop { .. }, Ok(Some(false))) => return Done::of(true, "停止済み"),
            (Op::Exec { .. } | Op::Check { .. }, Ok(Some(false))) => {
                return Done::of(false, "コンテナが停止中のため、コマンドを実行できません");
            }
            _ => {}
        }
    }
    // 無いボリュームを指定すると空のボリュームが作られ、空のバックアップが「成功」してしまうため、先に確かめる
    if let Op::Backup { volume, .. } = &step.op {
        let r = run_logged(x, c::volume_list()).await;
        if !r.outcome.is_ok() {
            return Done::of(false, format!("ボリュームの一覧を取得できません：{}", outcome_message(&r)));
        }
        if !parse_list::<NamedResource>(&r.stdout).is_ok_and(|v| v.iter().any(|n| n.name == *volume)) {
            return Done::of(false, "ボリュームが見つかりません");
        }
    }
    let (mut cmd, file) = match step.op.command(x.state.cfg.stop_timeout_sec) {
        Ok(v) => v,
        Err(e) => return Done::of(false, e.to_string()),
    };
    if matches!(step.op, Op::Exec { .. } | Op::Check { .. } | Op::Backup { .. }) {
        cmd.timeout = Some(timeout);
    }
    let r = run_logged(x, cmd).await;
    let mut done = Done {
        ok: r.outcome.is_ok(),
        exit_code: r.exit_code,
        message: outcome_message(&r),
        output: tail(&crate::console::join_output(&r.stdout, &r.stderr)),
        seen: None,
    };
    if !done.ok {
        return done;
    }
    match (&step.op, file) {
        (Op::Check { container, command }, _) => {
            let key = format!("{container}\n{command}");
            let value: String = Sha256::digest(r.stdout.as_bytes()).iter().map(|b| format!("{b:02x}")).collect();
            let before = x.state.store.schedule_seen(&x.user.sid, x.id, &key);
            done.message = match &before {
                None => "初回のため、変化ありとして扱います",
                Some(v) if *v == value => "変化はありません",
                Some(_) => "変化がありました",
            }
            .into();
            let diff = before.as_ref() != Some(&value);
            done.seen = Some((key, value, diff));
        }
        (Op::Backup { volume, .. }, Some(path)) => {
            done.message = format!("{path} に書き出しました");
            // インポートの候補に出す
            let rec = ExportRecord { path, target: volume.clone(), created_at: Timestamp::now().as_millisecond() };
            if let Err(e) = x.state.store.add_export(&x.user.sid, "volume", &rec) {
                tracing::warn!("エクスポート先の履歴を保存できません: {e}");
            }
        }
        _ => {}
    }
    done
}

/// 実行して、そのユーザーの画面下のコンソールにも記録する（通常の権限だけ）。
async fn run_logged(x: &Ctx<'_>, cmd: WslcCommand) -> CommandResult {
    let Ctx { state, user, cancel, .. } = x;
    let limiter = state.schedule.limiter(&user.sid, || state.exec.new_limiter());
    let _p = limiter.acquire().await; // 閉じることはない
    let key = crate::console::key(&user.sid, false);
    let seq = state.console.begin(&key, "schedule", &cmd);
    let r = state.exec.run(&user.identity, cmd, CancelToken::clone(cancel)).await;
    state.console.finish_result(&key, seq, &r);
    r
}

// ---------- API ----------

type St = State<Arc<AppState>>;
type R = Result<Json<Value>, ApiError>;

/// 管理者モード（昇格トークン・別の wslc セッション）は対象外。昇格を伴う処理を無人で行わないため。
fn require_normal(s: &Session) -> Result<(), ApiError> {
    if s.remote.is_some() {
        Err(ApiError::new(StatusCode::CONFLICT, "スケジュールはこの PC のコンテナだけが対象です。「接続先」画面でこの PC に戻してください"))
    } else if s.user.elevated {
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

pub async fn list(State(state): St, Authed(s): Authed) -> R {
    state.store.ready(&s.user.sid).map_err(internal)?;
    let items: Vec<Value> = state
        .store
        .schedules(&s.user.sid)
        .into_iter()
        .map(|r| {
            json!({
                "id": r.id,
                "spec": serde_json::from_str::<Value>(&r.json).unwrap_or_default(),
                "next_run": r.next_run,
                "running": state.schedule.is_running(&s.user.sid, r.id),
                "last": state.store.schedule_runs(&s.user.sid, r.id, 1).first(),
            })
        })
        .collect();
    Ok(Json(json!({ "items": items, "when": state.cfg.schedule_when, "stopped": state.store.worker_stopped(&s.user.sid),
        "available": !s.user.elevated && s.remote.is_none() })))
}

pub async fn create(State(state): St, Authed(s): Authed, Json(b): Json<Spec>) -> R {
    require_normal(&s)?;
    let spec = b.checked()?;
    if state.store.schedules(&s.user.sid).len() >= MAX_SCHEDULES {
        return Err(ApiError::bad(format!("スケジュールは {MAX_SCHEDULES} 件までです。使わないものを削除してください")));
    }
    let next = spec.first_run()?;
    let id = state.store.add_schedule(&s.user.sid, &json!(spec).to_string(), next).map_err(internal)?;
    audit_local(&state, &s, "schedule add", &spec.name, "success");
    Ok(Json(json!({ "ok": true, "id": id, "next_run": next })))
}

pub async fn update(State(state): St, Authed(s): Authed, Path(id): Path<i64>, Json(b): Json<Spec>) -> R {
    require_normal(&s)?;
    let spec = b.checked()?;
    let next = spec.first_run()?;
    if !state.store.set_schedule(&s.user.sid, id, &json!(spec).to_string(), next).map_err(internal)? {
        return Err(not_found());
    }
    audit_local(&state, &s, "schedule set", &spec.name, "success");
    Ok(Json(json!({ "ok": true, "id": id, "next_run": next })))
}

/// 削除する。実行中なら取り消す。
pub async fn remove(State(state): St, Authed(s): Authed, Path(id): Path<i64>) -> R {
    require_normal(&s)?;
    if !state.store.remove_schedule(&s.user.sid, id).map_err(internal)? {
        return Err(not_found());
    }
    if let Some(t) = state.schedule.running.lock().unwrap().get(&(s.user.sid.clone(), id)) {
        t.cancel();
    }
    audit_local(&state, &s, "schedule remove", &id.to_string(), "success");
    Ok(Json(json!({ "ok": true })))
}

/// 今すぐ実行する。完了は待たない。次回の予定は変えない。
pub async fn run_now(State(state): St, Authed(s): Authed, Path(id): Path<i64>) -> R {
    require_normal(&s)?;
    let row = find(&state, &s, id)?;
    let spec: Spec = serde_json::from_str(&row.json).map_err(internal)?;
    match launch(&state, &s.user, &row, &spec, "手動実行") {
        Ok(()) => Ok(Json(json!({ "ok": true }))),
        Err(Refused::Running) => Err(ApiError::new(StatusCode::CONFLICT, "実行中です。終わってから再度お試しください")),
        Err(Refused::Removed) => Err(not_found()),
    }
}

pub async fn cancel(State(state): St, Authed(s): Authed, Path(id): Path<i64>) -> R {
    require_normal(&s)?;
    let row = find(&state, &s, id)?;
    match state.schedule.running.lock().unwrap().get(&(s.user.sid.clone(), row.id)) {
        Some(t) => t.cancel(),
        None => return Err(ApiError::new(StatusCode::CONFLICT, "実行中ではありません")),
    }
    Ok(Json(json!({ "ok": true })))
}

pub async fn runs(State(state): St, Authed(s): Authed, Path(id): Path<i64>) -> R {
    let row = find(&state, &s, id)?;
    Ok(Json(json!({ "runs": state.store.schedule_runs(&s.user.sid, row.id, crate::store::SCHEDULE_RUN_MAX) })))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 予定を読んだ後に削除されたスケジュールは、実行を始めず、印も残さない。
    #[tokio::test]
    async fn removed_schedule_is_not_launched() {
        use crate::{ApiConfig, TracingAudit};
        let runner = wslc_runner::Runner::new(wslc_runner::StdSpawner, "wslc-none", 1);
        let store = Arc::new(crate::store::Store::memory().unwrap());
        let auth = Arc::new(winauth::DevAuthenticator);
        let st = AppState::new(ApiConfig::default(), auth, Arc::new(runner), store.clone(), Arc::new(TracingAudit), None);
        let user = Arc::new(winauth::current_user());
        let spec = Spec { name: "x".into(), enabled: true, when: When::Interval { minutes: 1 }, steps: vec![], catch_up: false };
        let id = store.add_schedule(&user.sid, &serde_json::to_string(&spec).unwrap(), None).unwrap();
        let row = store.schedules(&user.sid).remove(0);
        store.remove_schedule(&user.sid, id).unwrap();
        assert!(matches!(launch(&st, &user, &row, &spec, "x"), Err(Refused::Removed)));
        assert!(!st.schedule.is_running(&user.sid, id));
        assert!(store.schedule_runs(&user.sid, id, 9).is_empty());
    }

    fn t(s: &str) -> ZonedDateTime {
        parse_at(s).unwrap().to_zoned_datetime(TimeZone::fixed(jiff::tz::offset(9))).unwrap()
    }
    fn next(w: &When, after: &str) -> Option<String> {
        w.next(&t(after), &t(after)).map(|x| x.strftime("%Y-%m-%dT%H:%M").to_string())
    }

    /// 画面が作る手順と日時（`tsumikiwin-shared`）を、ここの型で読めること。
    #[test]
    fn screen_input_matches_the_types() {
        use tsumikiwin_shared::schedule::{when_json, StepInput, OPS};
        for (op, _) in OPS {
            let mut input = StepInput::from_json(&serde_json::json!({ "op": op }));
            input.container = "web".into();
            input.command = "true".into();
            input.volume = "data".into();
            input.dir = "C:\\backup".into();
            let step: Step = serde_json::from_value(input.to_json()).unwrap_or_else(|e| panic!("{op}: {e}"));
            assert_eq!(serde_json::to_value(&step).unwrap()["op"], op);
        }
        for kind in ["interval", "weekly", "monthly", "once"] {
            let v = when_json(kind, "5", "1", &[1], "09:00", "2027-01-01T09:00");
            let when: When = serde_json::from_value(v).unwrap_or_else(|e| panic!("{kind}: {e}"));
            assert_eq!(serde_json::to_value(&when).unwrap()["kind"], kind);
        }
    }

    #[test]
    fn daylight_saving_time() {
        // 米国東部：2027-03-14 02:00 → 03:00、2027-11-07 02:00 → 01:00
        let tz = TimeZone::posix("EST5EDT,M3.2.0,M11.1.0").unwrap();
        let at = |s: &str| resolve(&tz, parse_at(s).unwrap()).unwrap().strftime("%H:%M %z").to_string();
        assert_eq!(at("2027-03-14T02:30"), "03:00 -0400");
        assert_eq!(at("2027-11-07T01:30"), "01:30 -0400");
        assert_eq!(at("2027-12-01T09:00"), "09:00 -0500");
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

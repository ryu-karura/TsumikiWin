//! コンテナの自動起動。
//!
//! - ユーザー（SID）ごとに「自動起動するコンテナ名と起動順」を DB に保存する。載っていないコンテナは手動起動。
//! - 実行は必ずそのユーザー本人のトークン（`Identity`）で行う。呼び出し側（サービス・単体モード）が渡す。
//! - 1 つずつ順番に `container start` し、失敗したものは間隔を空けて再試行する（起動直後は WSL の準備が遅れることがある）。
//! - 最後の実行結果はメモリ上に残し、設定画面に出す（再起動で消える）。

use crate::{AppState, AuditEvent};
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};
use winauth::UserContext;
use wslc_commands as c;
use wslc_model::{parse_list, ContainerSummary};
use wslc_runner::{CancelToken, Outcome};

/// 何をきっかけに自動起動したか。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Trigger {
    /// サービスの起動時（既にサインインしているユーザー）
    ServiceStart,
    /// Windows へのサインイン時（サービス稼働中）
    Logon,
    /// Windows からのサインアウト時（サインインしていない間も動かす人だけ）
    Logoff,
    /// 画面アプリ（単体モード）・開発用コンソールの起動時
    AppStart,
    /// 設定画面の「今すぐ実行」
    Manual,
}

impl Trigger {
    pub fn label(self) -> &'static str {
        match self {
            Trigger::ServiceStart => "サービス起動時",
            Trigger::Logon => "Windows サインイン時",
            Trigger::Logoff => "Windows サインアウト時",
            Trigger::AppStart => "アプリ起動時",
            Trigger::Manual => "手動実行",
        }
    }
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Item {
    pub name: String,
    pub ok: bool,
    pub attempts: u32,
    /// 結果の説明（失敗時は wslc の標準エラーの先頭）
    pub message: String,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Report {
    pub trigger: Trigger,
    pub trigger_label: &'static str,
    /// UNIX 秒
    pub started_at: u64,
    pub finished_at: u64,
    pub items: Vec<Item>,
}

impl Report {
    pub fn failed(&self) -> usize {
        self.items.iter().filter(|i| !i.ok).count()
    }
}

#[derive(Default)]
pub struct AutostartState {
    last: Mutex<HashMap<String, Report>>,
    running: Mutex<HashSet<String>>,
}

impl AutostartState {
    pub fn last(&self, sid: &str) -> Option<Report> {
        self.last.lock().unwrap().get(sid).cloned()
    }
    pub fn is_running(&self, sid: &str) -> bool {
        self.running.lock().unwrap().contains(sid)
    }
}

/// 途中で止まっても、実行中の印を必ず消す。
struct Running<'a>(&'a AutostartState, &'a str);
impl Drop for Running<'_> {
    fn drop(&mut self) {
        if let Ok(mut r) = self.0.running.lock() {
            r.remove(self.1);
        }
    }
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

pub(crate) fn first_line(s: &str) -> String {
    let l = s.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("");
    l.chars().take(300).collect()
}

/// 実行して、そのユーザーの画面下のコンソールにも記録する（自動起動は通常の権限だけ）。
pub(crate) async fn run_logged(state: &AppState, user: &UserContext, cmd: wslc_runner::WslcCommand) -> wslc_runner::CommandResult {
    let key = crate::console::key(&user.sid, false);
    let seq = state.console.begin(&key, "autostart", &cmd);
    let r = state.exec.run(&user.identity, cmd, CancelToken::new()).await;
    state.console.finish_result(&key, seq, &r);
    r
}

/// `user` の自動起動コンテナを、本人のトークンで順に起動する。
/// 対象が無いとき・同じユーザーで実行中のときは何もしないで `None`。
pub async fn run_for(state: &Arc<AppState>, user: &UserContext, trigger: Trigger) -> Option<Report> {
    let (sid, account) = (user.sid.as_str(), user.account.as_str());
    let names = state.store.autostart(sid);
    if names.is_empty() {
        return None;
    }
    if !state.autostart.running.lock().unwrap().insert(sid.to_string()) {
        return None;
    }
    let _running = Running(&state.autostart, sid);
    // 実行中に常駐処理が停止されたら、残りはやめる（「今すぐ実行」は続ける）
    let halted = || trigger != Trigger::Manual && state.store.worker_stopped(sid);
    tracing::info!("コンテナの自動起動を始めます（{}、{account}、{} 件）", trigger.label(), names.len());
    let started_at = now();

    // 現在の状態（取れなければ全件 start を試す）
    let known: Option<Vec<ContainerSummary>> = {
        let r = run_logged(state, user, c::container_list(true)).await;
        if r.outcome.is_ok() {
            parse_list(&r.stdout).ok()
        } else {
            None
        }
    };

    let delays = state.store.autostart_delays(sid);
    let mut items = Vec::with_capacity(names.len());
    for name in names {
        if let Some(list) = &known {
            match list.iter().find(|x| x.has_name(&name)) {
                None => {
                    items.push(Item {
                        name,
                        ok: false,
                        attempts: 0,
                        message: "コンテナが見つかりません。削除されたか名前が変わっています".into(),
                    });
                    continue;
                }
                Some(x) if x.is_running() => {
                    items.push(Item { name, ok: true, attempts: 0, message: "起動済み".into() });
                    continue;
                }
                Some(_) => {}
            }
        }
        // 先に起動したコンテナ（DB など）の準備を待つ
        if let Some(&sec) = delays.get(&name).filter(|_| !halted()) {
            tokio::time::sleep(std::time::Duration::from_secs(sec.into())).await;
        }
        if halted() {
            items.push(Item {
                name, ok: false, attempts: 0, message: "常駐処理を停止したため、起動していません".into()
            });
            continue;
        }
        let mut attempts = 0;
        let mut message = String::new();
        let mut ok = false;
        for delay in std::iter::once(None).chain(state.cfg.autostart_retry.iter().copied().map(Some)) {
            if let Some(d) = delay {
                tokio::time::sleep(d).await;
                if halted() {
                    break;
                }
            }
            attempts += 1;
            let cmd = match c::container_action(c::ContainerAction::Start, std::slice::from_ref(&name), false, false, 0) {
                Ok(cmd) => cmd,
                Err(e) => {
                    message = e.to_string();
                    break;
                }
            };
            let r = run_logged(state, user, cmd).await;
            if r.outcome.is_ok() {
                ok = true;
                message = "起動しました".into();
                break;
            }
            message = match &r.outcome {
                Outcome::Failure(_) | Outcome::PartialFailure => first_line(&r.stderr),
                o => o.as_str().to_string(),
            };
            if message.is_empty() {
                message = format!("失敗しました（終了コード {:?}）", r.exit_code);
            }
            // 引数の誤りなど、再試行しても変わらないもの
            if matches!(&r.outcome, Outcome::Failure(wslc_runner::ErrorClass::NotFound)) {
                break;
            }
        }
        state.audit.record(AuditEvent {
            event_id: 1100,
            user: account.to_string(),
            action: "container autostart".into(),
            target: name.clone(),
            result: if ok { "success".into() } else { format!("failure: {message}") },
            remote: None,
            s4u: user.s4u,
        });
        items.push(Item { name, ok, attempts, message });
    }

    let report = Report { trigger, trigger_label: trigger.label(), started_at, finished_at: now(), items };
    if report.failed() > 0 {
        tracing::warn!("コンテナの自動起動で {} 件失敗しました（{account}）", report.failed());
    } else {
        tracing::info!("コンテナの自動起動が終わりました（{account}）");
    }
    state.autostart.last.lock().unwrap().insert(sid.to_string(), report.clone());
    let _ = crate::restarts::check(state, user).await;
    Some(report)
}

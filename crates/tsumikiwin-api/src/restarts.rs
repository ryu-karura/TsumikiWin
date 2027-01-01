//! 「自動」のコンテナが再起動した回数の確認（`docs/RUNTIME.md` 6 章）。
//!
//! 再起動は `wslc` の再起動ポリシーが行う。ここでは、増えた回数と中止を記録するだけで、コンテナは変えない。

use crate::worker::{self, Task};
use crate::{AppState, AuditEvent};
use serde_json::Value;
use std::collections::{BTreeSet, HashMap};
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;
use tsumikiwin_shared::restart::Restarts;
use winauth::UserContext;
use wslc_commands as c;
use wslc_model::{parse_inspect, parse_list, ContainerSummary};
use wslc_runner::{CancelToken, WslcCommand};

const FIRST_CHECK: Duration = Duration::from_secs(60);
const INTERVAL: Duration = Duration::from_secs(5 * 60);

/// コンテナの `inspect` から読む。
pub(crate) fn from_inspect(v: &Value) -> Restarts {
    let state = &v["State"];
    Restarts {
        policy: policy(v).unwrap_or_else(|| "no".into()),
        count: v["RestartCount"].as_u64().unwrap_or(0),
        running: state["Running"] == true,
        exit: state["ExitCode"].as_i64().unwrap_or(0),
        started: state["StartedAt"].as_str().unwrap_or("").into(),
    }
}

/// 再起動ポリシー（`--restart` に渡す形）。指定なしと `no` は `None`。
pub(crate) fn policy(v: &Value) -> Option<String> {
    let p = &v["HostConfig"]["RestartPolicy"];
    let name = p["Name"].as_str().filter(|n| !n.is_empty() && *n != "no")?;
    let max = p["MaximumRetryCount"].as_u64().filter(|n| *n > 0).map(|n| n.to_string()).unwrap_or_default();
    Some(tsumikiwin_shared::restart::join(name, &max))
}

/// 定期に確かめ続ける。接続ごとに別のタスクで行い、終わるのを待たない。`users` は、サインイン中のユーザー本人（トークン）を返す。
pub async fn run_loop<F, U>(state: Arc<AppState>, users: U)
where
    F: Future<Output = Vec<Arc<UserContext>>> + Send,
    U: Fn() -> F + Send,
{
    tokio::time::sleep(FIRST_CHECK).await;
    loop {
        check_all(&state, &users().await);
        tokio::time::sleep(INTERVAL).await;
    }
}

fn check_all(state: &Arc<AppState>, signed_in: &[Arc<UserContext>]) {
    let sids: BTreeSet<String> = signed_in.iter().map(|u| u.sid.clone()).chain(state.store.unattended_users()).collect();
    for sid in sids {
        // 自動起動の実行中は、終わったときに確かめる
        if state.store.autostart(&sid).is_empty() || state.autostart.is_running(&sid) {
            continue;
        }
        let own = signed_in.iter().find(|u| u.sid == sid).cloned();
        let (st, id) = (state.clone(), sid.clone());
        worker::start(state, &sid, Task::Restarts, async move {
            match crate::unattended::user_for(&st, &id, own).await {
                Ok(Some(u)) => Some(check(&st, &u).await.map(|()| "確認しました".into())),
                Ok(None) => None,
                Err(e) => Some(Err(e)),
            }
        });
    }
}

/// `user` の「自動」のコンテナを、本人のトークンで確かめる。
pub(crate) async fn check(state: &AppState, user: &UserContext) -> Result<(), String> {
    let names = state.store.autostart(&user.sid);
    let Some(list) = read(state, user, c::container_list(true)).await.and_then(|t| parse_list::<ContainerSummary>(&t).ok()) else {
        tracing::debug!("再起動の回数を確認できません（コンテナの一覧を取得できない）");
        return Err("コンテナの一覧を取得できません（詳しくは wslc コマンドログ）".into());
    };
    let before = state.store.restarts(&user.sid);
    let mut now = HashMap::new();
    for name in names {
        let Some(x) = list.iter().find(|x| x.has_name(&name)) else { continue };
        let old = before.get(&name);
        let Some(r) = inspect(state, user, &x.id).await else {
            // 確認できなかったものは、次に比べられるように残す
            now.extend(old.map(|o| (name, o.clone())));
            continue;
        };
        let news = r.since(old);
        if news.added > 0 {
            tracing::info!("コンテナ {name} が {} 回再起動しました（合計 {} 回、{}）", news.added, r.count, r.policy);
            audit(state, user, &name, format!("restarted {} times (total {})", news.added, r.count));
        }
        if news.gave_up {
            tracing::warn!(
                "コンテナ {name} は {} 回再起動しても終了したため、wslc が再起動を中止しました（終了コード {}）",
                r.count,
                r.exit
            );
            audit(state, user, &name, format!("failure: gave up after {} restarts (exit={})", r.count, r.exit));
        }
        now.insert(name, r);
    }
    if now != before {
        if let Err(e) = state.store.set_restarts(&user.sid, &now) {
            tracing::warn!("再起動の回数を保存できません: {e}");
            return Err(format!("再起動の回数を保存できません: {e}"));
        }
    }
    Ok(())
}

/// コンソールには出さずに実行する。
async fn read(state: &AppState, user: &UserContext, cmd: WslcCommand) -> Option<String> {
    let r = state.exec.run(&user.identity, cmd, CancelToken::new()).await;
    r.outcome.is_ok().then_some(r.stdout)
}

async fn inspect(state: &AppState, user: &UserContext, id: &str) -> Option<Restarts> {
    let text = read(state, user, c::container_inspect(id).ok()?).await?;
    parse_inspect(&text).ok()?.first().map(from_inspect)
}

fn audit(state: &AppState, user: &UserContext, name: &str, result: String) {
    state.audit.record(AuditEvent {
        event_id: 1100,
        user: user.account.clone(),
        action: "container restarted".into(),
        target: name.into(),
        result,
        remote: None,
        s4u: user.s4u,
    });
}

//! SSH 接続先の登録・接続・切断。仕様は `docs/REMOTE.md`。
//!
//! パスワードとパスフレーズは保存せず、接続している間だけセッションに置く。

use crate::handlers::{audit, internal, session_response};
use crate::http::{ApiError, Authed};
use crate::session::{RemoteInfo, Session};
use crate::AppState;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::sync::Arc;
use wslc_commands::ssh::{SshAuth, SshHost, SshMode};
use wslc_commands::{self as c, SecretText};
use wslc_runner::{CancelToken, CommandResult, ErrorClass, Identity, Outcome, Remote};

type St = State<Arc<AppState>>;
type R<T = Response> = Result<T, ApiError>;

/// 利用者の設定のうち、接続先の一覧を入れる項目。
const KEY: &str = "ssh_hosts";
const MAX_HOSTS: usize = 50;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Entry {
    name: String,
    #[serde(flatten)]
    host: SshHost,
}

fn entries(state: &AppState, s: &Session) -> Vec<Entry> {
    let v = state.store.get_settings(&s.user.sid).and_then(|j| serde_json::from_str::<Value>(&j).ok()).unwrap_or_default();
    serde_json::from_value(v[KEY].clone()).unwrap_or_default()
}

fn save(state: &AppState, s: &Session, list: &[Entry]) -> R<()> {
    state.store.patch_settings(&s.user.sid, &json!({ KEY: list }).to_string()).map_err(internal)
}

fn require_enabled(state: &AppState) -> R<()> {
    if state.cfg.ssh_enabled {
        Ok(())
    } else {
        Err(ApiError::new(StatusCode::FORBIDDEN, "SSH 接続は無効です。使うには config.toml の [ssh] enabled を true にしてください"))
    }
}

pub async fn list(State(state): St, Authed(s): Authed) -> Json<Value> {
    let hosts: Vec<Value> = entries(&state, &s)
        .iter()
        .map(|e| {
            let mut v = json!(e);
            v["label"] = json!(e.host.label());
            v
        })
        .collect();
    Json(json!({ "enabled": state.cfg.ssh_enabled, "hosts": hosts, "current": s.remote }))
}

#[derive(Deserialize)]
pub struct PutBody {
    #[serde(flatten)]
    entry: Entry,
    /// 変更する接続先の元の名前。無ければ追加
    #[serde(default)]
    replace: Option<String>,
}

pub async fn put(State(state): St, Authed(s): Authed, Json(b): Json<PutBody>) -> R {
    require_enabled(&state)?;
    let mut e = b.entry;
    for v in [&mut e.name, &mut e.host.host, &mut e.host.user, &mut e.host.key_path] {
        *v = v.trim().to_string();
    }
    if e.name.is_empty() || e.name.chars().count() > 64 || e.name.chars().any(char::is_control) {
        return Err(ApiError::bad("名前は 1〜64 文字で指定してください"));
    }
    e.host.check()?;
    let mut list = entries(&state, &s);
    if list.iter().any(|x| x.name == e.name && b.replace.as_deref() != Some(&x.name)) {
        return Err(ApiError::new(StatusCode::CONFLICT, format!("接続先「{}」は既にあります。別の名前にしてください", e.name)));
    }
    let name = e.name.clone();
    match &b.replace {
        Some(old) => match list.iter_mut().find(|x| x.name == *old) {
            Some(x) => *x = e,
            None => return Err(not_found()),
        },
        None if list.len() >= MAX_HOSTS => return Err(ApiError::bad(format!("接続先は {MAX_HOSTS} 件までです"))),
        None => list.push(e),
    }
    save(&state, &s, &list)?;
    audit(&state, &s, "remote save", &name, "success");
    Ok(Json(json!({ "ok": true })).into_response())
}

fn not_found() -> ApiError {
    ApiError::new(StatusCode::NOT_FOUND, "接続先が見つかりません。削除された可能性があります")
}

#[derive(Deserialize)]
pub struct NameBody {
    name: String,
}

pub async fn remove(State(state): St, Authed(s): Authed, Json(b): Json<NameBody>) -> R {
    let mut list = entries(&state, &s);
    let before = list.len();
    list.retain(|x| x.name != b.name);
    if list.len() == before {
        return Err(not_found());
    }
    save(&state, &s, &list)?;
    audit(&state, &s, "remote delete", &b.name, "success");
    Ok(Json(json!({ "ok": true })).into_response())
}

// ---------- 接続 ----------

/// `ssh -v` の標準エラーから読み取るホスト鍵。
#[derive(Debug, Clone, PartialEq, Serialize)]
struct HostKey {
    kind: String,
    fingerprint: String,
}

/// 踏み台を使うと踏み台の鍵も出るため、最後のものを接続先の鍵とする。
fn host_key(stderr: &str) -> Option<HostKey> {
    let line = stderr.lines().rev().find_map(|l| l.trim().strip_prefix("debug1: Server host key: "))?;
    let (kind, fingerprint) = line.split_once(' ')?;
    Some(HostKey { kind: kind.into(), fingerprint: fingerprint.trim().into() })
}

fn is_unknown_host(stderr: &str) -> bool {
    stderr.contains("host key is known for")
}

/// 実際につないだホスト名（`~/.ssh/config` の `Host` 名を解決したもの）。踏み台を使うときは分からないため、登録したまま。
fn open_host(stderr: &str, h: &SshHost) -> String {
    let proxied = stderr.contains("Executing proxy command") || stderr.contains("ProxyJump");
    let line = stderr.lines().find_map(|l| l.trim().strip_prefix("debug1: Connecting to "));
    let host = line.filter(|_| !proxied).and_then(|l| l.split(' ').next()).unwrap_or(&h.host);
    host.to_string()
}

/// `ssh` の途中経過を除いた標準エラー。
fn detail(stderr: &str) -> String {
    let progress = ["debug1:", "OpenSSH_", "Authenticated to ", "Warning: Permanently added "];
    stderr.lines().map(str::trim).filter(|l| !l.is_empty() && !progress.iter().any(|p| l.starts_with(p))).collect::<Vec<_>>().join("\n")
}

/// 接続の確認の結果を、利用者への説明にする。`Ok` は Docker Engine が応答した。
fn diagnose(r: &CommandResult, h: &SshHost) -> Result<(), String> {
    let text = detail(&r.stderr);
    let with = |m: &str| if text.is_empty() { m.to_string() } else { format!("{m}\n{text}") };
    if text.contains("REMOTE HOST IDENTIFICATION HAS CHANGED") {
        return Err(with(
            "接続先のホスト鍵が、登録済みのものと違います。別のコンピューターにつながっているおそれがあるため、接続を中止しました。接続先の管理者に確かめ、正しければ、この PC で ssh-keygen -R <ホスト> を実行して古い鍵を消してください",
        ));
    }
    match &r.outcome {
        Outcome::Success => {
            let v: Value = serde_json::from_str(r.stdout.trim()).unwrap_or_default();
            if v["Server"].is_object() {
                Ok(())
            } else {
                Err(with("接続先の Docker Engine から応答がありません。起動しているか確かめてください"))
            }
        }
        Outcome::Timeout => Err(with("接続先から応答がありません。ホストとポートを確かめてください")),
        Outcome::Failure(ErrorClass::Connection) if text.contains("Permission denied (") => {
            Err(with(match h.auth {
                SshAuth::Password => "SSH の認証に失敗しました。ユーザーとパスワードを確かめてください",
                SshAuth::Passphrase => "SSH の認証に失敗しました。ユーザー・秘密鍵・パスフレーズを確かめてください",
                SshAuth::Key => {
                    "SSH の認証に失敗しました。ユーザーと秘密鍵を確かめてください。鍵にパスフレーズがあるときは、認証を「パスフレーズ付きの鍵」にするか、ssh-agent に登録してください"
                }
            }))
        }
        Outcome::Failure(ErrorClass::Connection) => Err(with("SSH で接続できません。ホスト・ポート・ユーザーを確かめてください")),
        Outcome::Failure(ErrorClass::AccessDenied) => Err(with(
            "接続先のユーザーに docker を実行する権限がありません。接続先で sudo usermod -aG docker <ユーザー> を実行してから、接続し直してください（docker グループのユーザーは、接続先の管理者と同じ力を持ちます）",
        )),
        Outcome::Failure(_) if r.exit_code == Some(127) => {
            Err(with("接続先に docker コマンドがありません。Docker を導入し、SSH でログインしたときの PATH に入っているか確かめてください"))
        }
        Outcome::Failure(_) => Err(with("接続先の docker から応答がありません。Docker Engine が起動しているか確かめてください")),
        _ => Err(with("SSH で接続できません")),
    }
}

#[derive(Deserialize)]
pub struct ConnectBody {
    name: String,
    /// パスワードかパスフレーズ
    #[serde(default)]
    secret: Option<SecretText>,
    /// 利用者が確認したホスト鍵の指紋
    #[serde(default)]
    fingerprint: Option<String>,
}

pub async fn connect(State(state): St, Authed(s): Authed, Json(b): Json<ConnectBody>) -> R {
    require_enabled(&state)?;
    let entry = entries(&state, &s).into_iter().find(|e| e.name == b.name).ok_or_else(not_found)?;
    let host = entry.host;
    let secret = b.secret.filter(|v| host.auth != SshAuth::Key && !v.expose().is_empty());
    if host.auth != SshAuth::Key && secret.is_none() {
        let what = if host.auth == SshAuth::Password { "パスワード" } else { "パスフレーズ" };
        return Err(ApiError::bad(format!("{what}を入力してください")));
    }
    // askpass は 1 行だけを渡す
    if secret.as_ref().is_some_and(|v| v.expose().contains(['\r', '\n', '\0'])) {
        return Err(ApiError::bad("パスワードとパスフレーズに改行は使えません"));
    }
    host.check()?;
    let label = host.label();
    let refuse = |code: StatusCode, msg: String| {
        audit(&state, &s, "remote connect", &label, "failure");
        Err(ApiError::new(code, msg))
    };
    let probe = |mode: SshMode| {
        let remote = Remote::new(host.clone(), secret.clone(), mode);
        let id = Identity { remote: Some(Arc::new(remote)), ..s.user.identity.clone() };
        let state = &state;
        async move { state.exec.run(&id, c::version(), CancelToken::new()).await }
    };
    let mut r = probe(SshMode::Probe).await;
    if is_unknown_host(&r.stderr) {
        let Some(key) = host_key(&r.stderr) else {
            return refuse(StatusCode::BAD_GATEWAY, format!("ホスト鍵を読み取れません\n{}", detail(&r.stderr)));
        };
        if b.fingerprint.as_ref() != Some(&key.fingerprint) {
            let msg = "初めて接続するホストです。鍵の指紋を確認してください";
            return Ok((StatusCode::CONFLICT, Json(json!({ "ok": false, "error": msg, "host_key": key }))).into_response());
        }
        let accepted = probe(SshMode::AcceptKey).await;
        if host_key(&accepted.stderr).as_ref() != Some(&key) {
            return refuse(
                StatusCode::CONFLICT,
                "確認した後にホスト鍵が変わったため、接続を中止しました。この PC で ssh-keygen -R <ホスト> を実行して登録された鍵を消し、接続先の管理者に確かめてください".into(),
            );
        }
        r = probe(SshMode::Probe).await;
        if is_unknown_host(&r.stderr) {
            let msg =
                "ホスト鍵を登録できません。踏み台を使うときは、この PC のターミナルから一度 ssh で接続して、踏み台の鍵を登録してください";
            return refuse(StatusCode::BAD_GATEWAY, format!("{msg}\n{}", detail(&r.stderr)));
        }
    }
    if let Err(msg) = diagnose(&r, &host) {
        return refuse(StatusCode::BAD_GATEWAY, msg);
    }
    let info = RemoteInfo { name: entry.name, label: label.clone(), open_host: open_host(&r.stderr, &host) };
    Ok(switch(&state, &s, "remote connect", &label, Some((info, Arc::new(Remote::new(host, secret, SshMode::Run))))))
}

pub async fn disconnect(State(state): St, Authed(s): Authed) -> R {
    let Some(r) = &s.remote else { return Err(ApiError::new(StatusCode::CONFLICT, "接続先を操作していません")) };
    Ok(switch(&state, &s, "remote disconnect", &r.label, None))
}

fn switch(state: &Arc<AppState>, old: &Session, action: &str, target: &str, remote: Option<(RemoteInfo, Arc<Remote>)>) -> Response {
    let s = state.sessions.switch(old, remote);
    crate::metrics::ensure_collector(state, &s);
    audit(state, &s, action, target, "success");
    session_response(state, &s)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ssh_log_is_read() {
        let log = "OpenSSH_9.6p1, OpenSSL 3\r\ndebug1: Connecting to srv.example [192.0.2.1] port 22.\r\ndebug1: Server host key: ssh-ed25519 SHA256:abc\r\nNo ED25519 host key is known for srv and you have requested strict checking.\r\n";
        assert_eq!(host_key(log), Some(HostKey { kind: "ssh-ed25519".into(), fingerprint: "SHA256:abc".into() }));
        assert!(is_unknown_host(log));
        let h = SshHost { host: "alias".into(), ..Default::default() };
        assert_eq!(open_host(log, &h), "srv.example");
        assert_eq!(open_host(&format!("debug1: Executing proxy command: exec ssh -W\n{log}"), &h), "alias");
        assert_eq!(detail(log), "No ED25519 host key is known for srv and you have requested strict checking.");
    }
}

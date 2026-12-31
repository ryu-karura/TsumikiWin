//! REST ハンドラ。操作系は終了コードで成否を判定し、共通レスポンス（設計書 10 章）で返す。

use crate::http::{cookie_value, set_cookie, set_named_cookie, ApiError, Authed, LAUNCH_COOKIE};
use crate::jobs;
use crate::session::Session;
use crate::store::ExportRecord;
use crate::{AppState, AuditEvent, AuditRemote};
use axum::extract::{ConnectInfo, Query, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};
use std::net::SocketAddr;
use std::sync::Arc;
use winauth::{AuthError, LogonRequest};
use wslc_commands as c;
use wslc_commands::ContainerAction;
use wslc_model::{parse_inspect, parse_list, ContainerSummary, ImageSummary, NamedResource};
use wslc_runner::{CancelToken, CommandResult, Outcome, WslcCommand};
use zeroize::Zeroizing;

type St = State<Arc<AppState>>;
type R<T = Response> = Result<T, ApiError>;

/// 操作している対象（この PC か SSH 接続先）への操作を監査に残す。
pub(crate) fn audit(state: &AppState, s: &Session, action: &str, target: &str, result: &str) {
    let remote = s.remote.as_ref().map(|r| AuditRemote { host: r.label.clone(), engine: r.engine });
    record(state, s, action, target, result, remote);
}

/// 接続先に関わらず、この PC の TsumikiWin が対象の操作を監査に残す。
pub(crate) fn audit_local(state: &AppState, s: &Session, action: &str, target: &str, result: &str) {
    record(state, s, action, target, result, None);
}

fn record(state: &AppState, s: &Session, action: &str, target: &str, result: &str, remote: Option<AuditRemote>) {
    state.audit.record(AuditEvent {
        event_id: 1100,
        user: s.user.account.clone(),
        action: action.into(),
        target: target.into(),
        result: result.into(),
        remote,
        s4u: false,
    });
}

/// wslc を実行（並行数制限つき）。
pub(crate) async fn exec(state: &AppState, s: &Session, cmd: WslcCommand) -> R<CommandResult> {
    let _p = s.limiter.acquire().await.map_err(|_| ApiError::new(StatusCode::SERVICE_UNAVAILABLE, "停止中です"))?;
    let cmd = s.adapt(cmd);
    // 画面下のコンソールに記録する
    let key = crate::console::key_of(s);
    let seq = state.console.begin(&key, crate::console::kind_name(cmd.kind), &cmd);
    let r = state.exec.run(&s.identity, cmd, CancelToken::new()).await;
    state.console.finish_result(&key, seq, &r);
    Ok(r)
}

fn status_for(o: &Outcome) -> StatusCode {
    match o {
        Outcome::Success => StatusCode::OK,
        Outcome::PartialFailure => StatusCode::MULTI_STATUS,
        Outcome::Failure(_) => StatusCode::UNPROCESSABLE_ENTITY,
        Outcome::Timeout => StatusCode::GATEWAY_TIMEOUT,
        Outcome::LaunchError(_) => StatusCode::BAD_GATEWAY,
        Outcome::Cancelled => StatusCode::REQUEST_TIMEOUT,
    }
}

/// 操作系の共通レスポンス。
pub(crate) fn op_response(r: &CommandResult, extra: Option<Value>) -> Response {
    let mut body = json!({
        "ok": r.outcome.is_ok(),
        "outcome": r.outcome.as_str(),
        "exit_code": r.exit_code,
        "targets": r.per_target,
        "stderr": r.stderr,
        "elapsed_ms": r.elapsed.as_millis() as u64,
    });
    if let Outcome::Failure(class) = &r.outcome {
        body["error_class"] = json!(class);
    }
    if let Some(code) = wslc_runner::extract_error_code(&r.stderr) {
        body["error_code"] = json!(code);
    }
    if let Outcome::LaunchError(code) = &r.outcome {
        body["win32_error"] = json!(code);
    }
    if let Some(x) = extra {
        body["data"] = x;
    }
    (status_for(&r.outcome), Json(body)).into_response()
}

/// 状態を変える操作：実行→監査→共通レスポンス。
async fn mutate(state: &AppState, s: &Session, action: &str, target: &str, cmd: WslcCommand) -> R {
    let r = exec(state, s, cmd).await?;
    audit(state, s, action, target, &format!("{} (exit={:?})", r.outcome.as_str(), r.exit_code));
    Ok(op_response(&r, None))
}

/// 取得系：成功なら JSON を返し、失敗は共通レスポンス。
async fn query<T: serde::Serialize>(
    state: &AppState,
    s: &Session,
    cmd: WslcCommand,
    parse: impl FnOnce(&str) -> Result<T, wslc_model::ParseError>,
) -> R {
    let r = exec(state, s, cmd).await?;
    if !r.outcome.is_ok() {
        return Ok(op_response(&r, None));
    }
    match parse(&r.stdout) {
        Ok(v) => Ok(Json(v).into_response()),
        Err(e) => Err(ApiError::new(StatusCode::BAD_GATEWAY, format!("コマンドの出力を解析できません: {e}"))),
    }
}

// ---------- 認証 ----------

#[derive(Deserialize)]
pub struct LoginBody {
    pub account: String,
    pub password: Zeroizing<String>,
    #[serde(default)]
    pub admin_mode: bool,
}

pub async fn login(State(state): St, parts: axum::http::request::Parts, Json(b): Json<LoginBody>) -> R {
    if !state.cfg.other_user {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "別のユーザーで接続するには、サービスの登録が必要です。現在のユーザーで接続してください",
        ));
    }
    let ip_key =
        format!("ip:{}", parts.extensions.get::<ConnectInfo<SocketAddr>>().map(|a| a.0.ip().to_string()).unwrap_or_else(|| "local".into()));
    let user_key = format!("user:{}", b.account.trim().to_lowercase());
    if let Some(left) = state.user_lockout.locked(&user_key).or_else(|| state.ip_lockout.locked(&ip_key)) {
        state.audit.record(AuditEvent {
            event_id: 1001,
            user: b.account.clone(),
            action: "login".into(),
            target: "".into(),
            result: "locked".into(),
            remote: None,
            s4u: false,
        });
        return Err(ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            format!("ログイン試行が多すぎます。{} 秒後に再試行してください", left.as_secs() + 1),
        ));
    }
    if b.admin_mode && !state.cfg.allow_admin_mode {
        return Err(ApiError::new(StatusCode::FORBIDDEN, "管理者モードは無効です"));
    }
    let account = b.account.clone();
    match state.auth.logon(LogonRequest { account: b.account, password: b.password, admin_mode: b.admin_mode }).await {
        Ok(user) => {
            state.user_lockout.success(&user_key);
            state.ip_lockout.success(&ip_key);
            Ok(open_session(&state, user, "login"))
        }
        Err(e) => {
            state.user_lockout.fail(&user_key);
            state.ip_lockout.fail(&ip_key);
            state.audit.record(AuditEvent {
                event_id: 1001,
                user: account,
                action: "login".into(),
                target: "".into(),
                result: e.to_string(),
                remote: None,
                s4u: false,
            });
            let code = match e {
                AuthError::InvalidCredentials => StatusCode::UNAUTHORIZED,
                AuthError::NotAllowed => StatusCode::FORBIDDEN,
                AuthError::Other(_) => StatusCode::INTERNAL_SERVER_ERROR,
            };
            // 内部エラーの詳細は返さない
            let msg = if matches!(e, AuthError::Other(_)) { "認証処理に失敗しました".to_string() } else { e.to_string() };
            Err(ApiError::new(code, msg))
        }
    }
}

/// 認証できた本人の画面セッションを作り、Cookie と CSRF トークンを返す。
fn open_session(state: &std::sync::Arc<AppState>, user: winauth::UserContext, action: &str) -> Response {
    state.sessions.reap();
    let s = state.sessions.create(user);
    crate::metrics::ensure_collector(state, &s);
    state.audit.record(AuditEvent {
        event_id: 1000,
        user: s.user.account.clone(),
        action: action.into(),
        target: s.user.wslc_session.clone(),
        result: "success".into(),
        remote: None,
        s4u: false,
    });
    session_response(state, &s)
}

/// 新しいセッションの Cookie・CSRF トークン・利用者の情報。
pub(crate) fn session_response(state: &AppState, s: &Session) -> Response {
    let body = json!({ "ok": true, "csrf_token": s.csrf, "user": user_json(s) });
    let mut res = Json(body).into_response();
    let left = state.cfg.absolute_timeout.saturating_sub(s.created.elapsed());
    res.headers_mut().insert(header::SET_COOKIE, set_cookie(state, &s.id, left.as_secs() as i64));
    res
}

/// ループバックの接続元アドレス。それ以外（LAN からの接続など）は `None`。
fn loopback_peer(parts: &axum::http::request::Parts) -> Option<SocketAddr> {
    parts.extensions.get::<ConnectInfo<SocketAddr>>().map(|a| a.0).filter(|a| a.ip().to_canonical().is_loopback())
}

/// 単体モードで、起動トークン付き URL を開いた画面かどうか。
fn launched(state: &AppState, parts: &axum::http::request::Parts) -> bool {
    match (state.launch_token.as_deref(), cookie_value(parts, LAUNCH_COOKIE)) {
        (Some(t), Some(c)) => crate::session::ct_eq(t, &c),
        _ => false,
    }
}

/// ログイン画面で選べる接続方法（認証前に呼ぶ。利用者の情報は返さない）。
pub async fn login_options(State(state): St, parts: axum::http::request::Parts) -> Json<Value> {
    let current = match state.launch_token {
        Some(_) => launched(&state, &parts),
        None => state.local_user.is_some() && loopback_peer(&parts).is_some(),
    };
    Json(
        json!({ "current_user": current, "other_user": state.cfg.other_user, "admin_mode": state.cfg.allow_admin_mode, "ssh": state.cfg.ssh_enabled }),
    )
}

/// 現在のユーザーで接続（ユーザー名・パスワードなし）。管理者モードにはならない。
pub async fn login_current(State(state): St, parts: axum::http::request::Parts) -> R {
    // 独自ヘッダーを要求し、別オリジンのページからの送信はプリフライトで止める
    if !parts.headers.contains_key("x-tsw-connect") {
        return Err(ApiError::new(StatusCode::FORBIDDEN, "接続の要求が正しくありません"));
    }
    let result = if state.launch_token.is_some() {
        if launched(&state, &parts) {
            Ok(winauth::current_user())
        } else {
            Err(AuthError::NotAllowed)
        }
    } else {
        match (&state.local_user, loopback_peer(&parts)) {
            (Some(l), Some(peer)) => l.logon(peer).await,
            _ => Err(AuthError::NotAllowed),
        }
    };
    match result {
        Ok(user) => Ok(open_session(&state, user, "connect current user")),
        Err(e) => {
            state.audit.record(AuditEvent {
                event_id: 1001,
                user: "".into(),
                action: "connect current user".into(),
                target: "".into(),
                result: e.to_string(),
                remote: None,
                s4u: false,
            });
            let (code, msg) = match e {
                AuthError::NotAllowed => (
                    StatusCode::FORBIDDEN,
                    "現在のユーザーでは接続できません。Windows にサインインしているユーザーで開いた画面から接続するか、ユーザー名とパスワードで接続してください",
                ),
                _ => (StatusCode::INTERNAL_SERVER_ERROR, "現在のユーザーを確認できません。ユーザー名とパスワードで接続してください"),
            };
            Err(ApiError::new(code, msg))
        }
    }
}

fn user_json(s: &Session) -> Value {
    let session = s.remote.as_ref().map_or_else(|| s.user.wslc_session.clone(), |r| format!("SSH: {}", r.label));
    json!({ "account": s.user.account, "sid": s.user.sid, "session": session, "elevated": s.user.elevated, "is_admin": s.user.is_admin, "remote": s.remote })
}

pub async fn logout(State(state): St, Authed(s): Authed) -> R {
    state.audit.record(AuditEvent {
        event_id: 1002,
        user: s.user.account.clone(),
        action: "logout".into(),
        target: "".into(),
        result: "success".into(),
        remote: None,
        s4u: false,
    });
    state.sessions.remove(&s.id);
    let mut res = Json(json!({ "ok": true })).into_response();
    res.headers_mut().insert(header::SET_COOKIE, set_cookie(&state, "", 0));
    Ok(res)
}

pub async fn me(Authed(s): Authed) -> Json<Value> {
    Json(json!({ "ok": true, "csrf_token": s.csrf, "user": user_json(&s) }))
}

// ---------- システム ----------

pub async fn system_info(State(state): St, Authed(s): Authed) -> R {
    query(&state, &s, c::system_info(), parse_inspect).await
}
pub async fn system_version(State(state): St, Authed(s): Authed) -> R {
    query(&state, &s, c::version(), parse_inspect).await
}

// ---------- コンテナ ----------

#[derive(Deserialize)]
pub struct AllQ {
    #[serde(default)]
    all: bool,
}

pub async fn containers_list(State(state): St, Authed(s): Authed, Query(q): Query<AllQ>) -> R {
    query(&state, &s, c::container_list(q.all), |t| {
        let v: Vec<ContainerSummary> = parse_list(t)?;
        Ok(v.into_iter()
            .map(|x| json!({ "name": x.name(), "published": x.published(), "running": x.is_running(), "summary": x }))
            .collect::<Vec<_>>())
    })
    .await
}

pub async fn metrics(State(state): St, Authed(s): Authed) -> R {
    crate::metrics::ensure_collector(&state, &s);
    let samples = state.metrics.history(&crate::metrics::key_of(&s));
    Ok(Json(
        json!({ "interval_sec": state.cfg.metrics_interval.as_secs_f64(), "capacity": state.cfg.metrics_capacity, "samples": samples }),
    )
    .into_response())
}

pub async fn containers_stats(State(state): St, Authed(s): Authed) -> R {
    query(&state, &s, c::container_stats(&[])?, parse_list::<wslc_model::ContainerStats>).await
}

pub async fn containers_run(State(state): St, Authed(s): Authed, Json(spec): Json<RunBody>) -> R {
    // 置き換える場合も、先に新しい設定を検査する（不正な入力で元のコンテナを失わない）
    let cmd = c::container_run(&spec.spec, spec.create_only)?;
    crate::secrets::require(&state, &s, &spec.spec.volumes).await?;
    let display = s.adapt(cmd.clone()).display();
    if let Some(old) = spec.replace.as_deref() {
        let remove = c::container_action(ContainerAction::Remove, &[old.to_string()], true, false, state.cfg.stop_timeout_sec)?;
        let r = exec(&state, &s, remove).await?;
        audit(&state, &s, "container replace", old, r.outcome.as_str());
        if !r.outcome.is_ok() {
            return Ok(op_response(&r, None));
        }
    }
    let r = exec(&state, &s, cmd).await?;
    audit(&state, &s, if spec.create_only { "container create" } else { "container run" }, &spec.spec.image, r.outcome.as_str());
    if r.outcome.is_ok() {
        remember_run(&state, &s, spec.spec);
    }
    let mut data = json!({ "container_id": r.stdout.trim(), "command": display });
    if spec.replace.is_some() && !r.outcome.is_ok() {
        data["removed_original"] = json!(true);
    }
    Ok(op_response(&r, Some(data)))
}

#[derive(Deserialize)]
pub struct RunBody {
    #[serde(flatten)]
    spec: c::RunSpec,
    #[serde(default)]
    create_only: bool,
    /// 作成の前に削除する元のコンテナ（作り直し）
    #[serde(default)]
    replace: Option<String>,
}

/// 作り直し用に、既存コンテナの設定を返す。
pub async fn container_recreate_spec(State(state): St, Authed(s): Authed, axum::extract::Path(id): axum::extract::Path<String>) -> R {
    let r = exec(&state, &s, c::container_inspect(&id)?).await?;
    if !r.outcome.is_ok() {
        return Ok(op_response(&r, None));
    }
    let list =
        parse_inspect(&r.stdout).map_err(|e| ApiError::new(StatusCode::BAD_GATEWAY, format!("コマンドの出力を解析できません: {e}")))?;
    let Some(v) = list.first() else { return Err(ApiError::new(StatusCode::NOT_FOUND, "コンテナがありません")) };
    let (spec, notes) = crate::recreate::from_inspect(v);
    Ok(Json(json!({ "spec": spec, "notes": notes })).into_response())
}

// ---------- 実行設定の履歴 ----------

/// 保存する設定が大きすぎないかの上限（テンプレート・履歴とも）。
const SPEC_MAX_BYTES: usize = 64 * 1024;

/// 環境変数の値を取り除き、取り除いた変数の名前を返す（自動で残す履歴に秘密を書かないため）。
fn mask_env(spec: &mut c::RunSpec) -> Vec<String> {
    let mut masked = Vec::new();
    for e in &mut spec.env {
        let name = e.split('=').next().unwrap_or_default().to_string();
        // もともと空の値は秘密ではないので、そのまま使えるように区別する
        if e.len() > name.len() + 1 {
            masked.push(name.clone());
        }
        *e = format!("{name}=");
    }
    masked
}

/// 成功した実行設定を履歴に残す。残せなくても、実行そのものは成功として扱う。
fn remember_run(state: &AppState, s: &Session, mut spec: c::RunSpec) {
    let masked = mask_env(&mut spec);
    let text = json!({ "spec": spec, "masked": masked }).to_string();
    if text.len() > SPEC_MAX_BYTES {
        tracing::warn!("実行設定が大きすぎるため、履歴に残しません");
        return;
    }
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0);
    if let Err(e) = state.store.add_run(&s.scope(), &text, now) {
        tracing::warn!("実行設定の履歴の保存に失敗: {e}");
    }
}

pub async fn run_history_get(State(state): St, Authed(s): Authed) -> R<Json<Value>> {
    state.store.ready(&s.scope()).map_err(internal)?;
    let list: Vec<Value> = state
        .store
        .runs(&s.scope())
        .into_iter()
        .filter_map(|r| {
            let v = serde_json::from_str::<Value>(&r.json).ok()?;
            Some(json!({ "id": r.id, "used_at": r.used_at, "spec": v["spec"], "masked": v["masked"] }))
        })
        .collect();
    Ok(Json(json!(list)))
}

#[derive(Deserialize)]
pub struct RunHistoryDelete {
    #[serde(default)]
    id: Option<i64>,
    #[serde(default)]
    all: bool,
}

pub async fn run_history_delete(State(state): St, Authed(s): Authed, Json(b): Json<RunHistoryDelete>) -> R {
    // id の付け忘れで全件を消さないように、全件は all を明示したときだけ
    if b.id.is_some() == b.all {
        return Err(ApiError::bad("削除する履歴（id）か、すべて（all）のどちらかを指定してください"));
    }
    state.store.remove_runs(&s.scope(), b.id).map_err(internal)?;
    let target = b.id.map_or("all".to_string(), |id| id.to_string());
    audit(&state, &s, "run history delete", &target, "success");
    Ok(Json(json!({ "ok": true })).into_response())
}

// ---------- 実行テンプレート ----------

pub async fn templates_get(State(state): St, Authed(s): Authed) -> Json<Value> {
    let list: Vec<Value> = state
        .store
        .templates(&s.user.sid)
        .into_iter()
        .filter_map(|(name, spec)| serde_json::from_str::<Value>(&spec).ok().map(|spec| json!({ "name": name, "spec": spec })))
        .collect();
    Json(json!(list))
}

#[derive(Deserialize)]
pub struct TemplateBody {
    name: String,
    #[serde(default)]
    spec: c::RunSpec,
}

pub(crate) fn internal(e: impl std::fmt::Display) -> ApiError {
    ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string())
}

pub async fn templates_put(State(state): St, Authed(s): Authed, Json(b): Json<TemplateBody>) -> R {
    let name = b.name.trim();
    if name.is_empty() || name.chars().count() > 64 || name.chars().any(char::is_control) {
        return Err(ApiError::bad("テンプレート名は 1〜64 文字で指定してください"));
    }
    let text = serde_json::to_string(&b.spec).map_err(internal)?;
    if text.len() > SPEC_MAX_BYTES {
        return Err(ApiError::new(StatusCode::PAYLOAD_TOO_LARGE, "テンプレートが大きすぎます"));
    }
    let known = state.store.templates(&s.user.sid);
    if known.len() >= 100 && !known.iter().any(|(n, _)| n == name) {
        return Err(ApiError::bad("テンプレートは 100 件までです"));
    }
    state.store.put_template(&s.user.sid, name, &text).map_err(internal)?;
    audit_local(&state, &s, "template save", name, "success");
    Ok(Json(json!({ "ok": true })).into_response())
}

pub async fn templates_delete(State(state): St, Authed(s): Authed, Json(b): Json<NameBody>) -> R {
    state.store.remove_template(&s.user.sid, &b.name).map_err(internal)?;
    audit_local(&state, &s, "template delete", &b.name, "success");
    Ok(Json(json!({ "ok": true })).into_response())
}

pub async fn container_inspect(State(state): St, Authed(s): Authed, axum::extract::Path(id): axum::extract::Path<String>) -> R {
    query(&state, &s, c::container_inspect(&id)?, parse_inspect).await
}

#[derive(Deserialize)]
pub struct ActionBody {
    action: String,
    ids: Vec<String>,
    #[serde(default)]
    force: bool,
    #[serde(default)]
    volumes: bool,
}

pub async fn containers_actions(State(state): St, Authed(s): Authed, Json(b): Json<ActionBody>) -> R {
    let action = match b.action.as_str() {
        "start" => ContainerAction::Start,
        "stop" => ContainerAction::Stop,
        "restart" => ContainerAction::Restart,
        "kill" => ContainerAction::Kill,
        "remove" => ContainerAction::Remove,
        other => return Err(ApiError::bad(format!("未対応の操作です: {other}"))),
    };
    // 確認プロンプトで拒否→終了コード 0 の罠（7.4 節）を避けるため、remove は常に --force
    let force = b.force || action == ContainerAction::Remove;
    let cmd = c::container_action(action, &b.ids, force, b.volumes, state.cfg.stop_timeout_sec)?;
    mutate(&state, &s, &format!("container {}", b.action), &b.ids.join(","), cmd).await
}

pub async fn containers_prune(State(state): St, Authed(s): Authed) -> R {
    mutate(&state, &s, "container prune", "", c::container_prune()).await
}

// ---------- イメージ ----------

pub async fn images_list(State(state): St, Authed(s): Authed) -> R {
    query(&state, &s, c::image_list(), |t| {
        let v: Vec<ImageSummary> = parse_list(t)?;
        Ok(v.into_iter()
            .map(|x| json!({ "summary": x, "reference": x.reference(), "dangling": x.is_dangling(), "in_use": x.container_count().map(|n| n > 0) }))
            .collect::<Vec<_>>())
    })
    .await
}

#[derive(Deserialize)]
pub struct RefBody {
    #[serde(rename = "ref")]
    reference: String,
}

pub async fn image_inspect(State(state): St, Authed(s): Authed, Json(b): Json<RefBody>) -> R {
    query(&state, &s, c::image_inspect(&b.reference)?, parse_inspect).await
}

fn job_response(id: String) -> Response {
    (StatusCode::ACCEPTED, Json(json!({ "ok": true, "job_id": id }))).into_response()
}

pub async fn images_pull(State(state): St, Authed(s): Authed, Json(b): Json<RefBody>) -> R {
    let cmd = c::image_pull(&b.reference)?;
    audit(&state, &s, "image pull", &b.reference, "accepted");
    Ok(job_response(jobs::start(&state, &s, "pull", &b.reference, cmd)))
}
pub async fn images_push(State(state): St, Authed(s): Authed, Json(b): Json<RefBody>) -> R {
    let cmd = c::image_push(&b.reference)?;
    audit(&state, &s, "image push", &b.reference, "accepted");
    Ok(job_response(jobs::start(&state, &s, "push", &b.reference, cmd)))
}
pub async fn images_build(State(state): St, Authed(s): Authed, Json(b): Json<c::BuildSpec>) -> R {
    let cmd = c::image_build(&b)?;
    let title = b.tags.first().cloned().unwrap_or_else(|| b.context.clone());
    audit(&state, &s, "image build", &title, "accepted");
    Ok(job_response(jobs::start(&state, &s, "build", &title, cmd)))
}

#[derive(Deserialize)]
pub struct TagBody {
    source: String,
    target: String,
}
pub async fn images_tag(State(state): St, Authed(s): Authed, Json(b): Json<TagBody>) -> R {
    mutate(&state, &s, "image tag", &b.target, c::image_tag(&b.source, &b.target)?).await
}

#[derive(Deserialize)]
pub struct RemoveBody {
    refs: Vec<String>,
    #[serde(default)]
    force: bool,
}
pub async fn images_delete(State(state): St, Authed(s): Authed, Json(b): Json<RemoveBody>) -> R {
    mutate(&state, &s, "image remove", &b.refs.join(","), c::image_remove(&b.refs, b.force)?).await
}

#[derive(Deserialize, Default)]
pub struct PruneBody {
    #[serde(default)]
    all: bool,
}
pub async fn images_prune(State(state): St, Authed(s): Authed, body: Option<Json<PruneBody>>) -> R {
    let all = body.map(|b| b.0.all).unwrap_or(false);
    mutate(&state, &s, "image prune", "", c::image_prune(all)).await
}

// ---------- ボリューム・ネットワーク ----------

pub async fn volumes_list(State(state): St, Authed(s): Authed) -> R {
    // シークレットの中身のボリュームは「シークレット」の画面で扱う
    query(&state, &s, c::volume_list(), |t| {
        parse_list::<NamedResource>(t).map(|v| v.into_iter().filter(|x| c::secret_name(&x.name).is_none()).collect::<Vec<_>>())
    })
    .await
}
#[derive(Deserialize)]
pub struct NameBody {
    name: String,
}
pub async fn volumes_create(State(state): St, Authed(s): Authed, Json(b): Json<NameBody>) -> R {
    if c::secret_name(&b.name).is_some() {
        return Err(ApiError::bad(format!(
            "{} で始まる名前はシークレット用です。「シークレット」の画面で作成してください",
            c::SECRET_VOLUME_PREFIX
        )));
    }
    mutate(&state, &s, "volume create", &b.name, c::volume_create(&b.name)?).await
}
#[derive(Deserialize)]
pub struct NamesBody {
    names: Vec<String>,
}
pub async fn volumes_delete(State(state): St, Authed(s): Authed, Json(b): Json<NamesBody>) -> R {
    mutate(&state, &s, "volume remove", &b.names.join(","), c::volume_remove(&b.names)?).await
}
pub async fn volumes_prune(State(state): St, Authed(s): Authed, body: Option<Json<PruneBody>>) -> R {
    let all = body.map(|b| b.0.all).unwrap_or(false);
    mutate(&state, &s, "volume prune", "", c::volume_prune(all)).await
}

pub async fn networks_list(State(state): St, Authed(s): Authed) -> R {
    query(&state, &s, c::network_list(), parse_list::<NamedResource>).await
}
pub async fn networks_create(State(state): St, Authed(s): Authed, Json(b): Json<NameBody>) -> R {
    mutate(&state, &s, "network create", &b.name, c::network_create(&b.name)?).await
}
pub async fn networks_delete(State(state): St, Authed(s): Authed, Json(b): Json<NamesBody>) -> R {
    mutate(&state, &s, "network remove", &b.names.join(","), c::network_remove(&b.names)?).await
}
pub async fn networks_prune(State(state): St, Authed(s): Authed) -> R {
    mutate(&state, &s, "network prune", "", c::network_prune()).await
}
#[derive(Deserialize)]
pub struct ConnectBody {
    network: String,
    container: String,
    #[serde(default = "yes")]
    connect: bool,
}
fn yes() -> bool {
    true
}
pub async fn networks_connect(State(state): St, Authed(s): Authed, Json(b): Json<ConnectBody>) -> R {
    mutate(&state, &s, "network connect", &b.network, c::network_connect(&b.network, &b.container, b.connect)?).await
}

// ---------- エクスポート・インポート ----------

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ExportKind {
    Image,
    Volume,
}

impl ExportKind {
    fn as_str(self) -> &'static str {
        match self {
            ExportKind::Image => "image",
            ExportKind::Volume => "volume",
        }
    }
}

/// ファイルが「無い」と言い切れるとき true。ドライブや共有そのものが見えないとき（USB を外した、
/// サービスから見えないネットワークドライブなど）は false にして、履歴を残す。
async fn is_gone(path: String) -> bool {
    tokio::task::spawn_blocking(move || {
        let p = std::path::Path::new(&path);
        match std::fs::metadata(p) {
            Ok(m) => !m.is_file(),
            Err(e) => e.kind() == std::io::ErrorKind::NotFound && p.ancestors().last().is_some_and(|root| root.exists()),
        }
    })
    .await
    .unwrap_or(false)
}

#[derive(Deserialize)]
pub struct ExportsQuery {
    kind: ExportKind,
}

/// 覚えているエクスポート先。ファイルが無くなったものは、ここで履歴から削除する。
pub async fn exports_list(State(state): St, Authed(s): Authed, Query(q): Query<ExportsQuery>) -> R {
    state.store.ready(&s.scope()).map_err(internal)?;
    let kind = q.kind.as_str();
    let mut list = Vec::new();
    for r in state.store.exports(&s.scope(), kind) {
        // 接続先のファイルは、この PC からは調べられない
        if s.remote.is_none() && is_gone(r.path.clone()).await {
            forget_export(&state, &s, kind, &r);
        } else {
            list.push(r);
        }
    }
    Ok(Json(list).into_response())
}

fn forget_export(state: &AppState, s: &Session, kind: &str, record: &ExportRecord) {
    if let Err(e) = state.store.remove_export(&s.scope(), kind, record) {
        tracing::warn!("エクスポート履歴の削除に失敗: {e}");
    }
}

/// 覚えているファイルが無ければ、履歴から消してエラーにする（覚えていないパスは調べず wslc に任せる）。
async fn require_present(state: &AppState, s: &Session, kind: ExportKind, path: &str) -> R<()> {
    if s.remote.is_some() {
        return Ok(());
    }
    let kind = kind.as_str();
    if let Some(r) = state.store.exports(&s.scope(), kind).into_iter().find(|r| r.path == path) {
        if is_gone(r.path.clone()).await {
            forget_export(state, s, kind, &r);
            return Err(ApiError::new(StatusCode::NOT_FOUND, "ファイルがありません。履歴から削除しました。別のファイルを選んでください"));
        }
    }
    Ok(())
}

/// エクスポートのジョブ。成功したら保存先を覚える。
fn export_job(state: &Arc<AppState>, s: &Arc<Session>, kind: ExportKind, target: &str, path: &str, cmd: WslcCommand) -> Response {
    let action = format!("{} export", kind.as_str());
    audit(state, s, &action, target, "accepted");
    let (st, sid) = (state.clone(), s.scope());
    let mut record = ExportRecord { path: path.into(), target: target.into(), created_at: 0 };
    job_response(jobs::start_then(state, s, &action, target, cmd, move || {
        record.created_at = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0);
        if let Err(e) = st.store.add_export(&sid, kind.as_str(), &record) {
            tracing::warn!("エクスポート履歴の保存に失敗: {e}");
        }
    }))
}

#[derive(Deserialize)]
pub struct ImageExportBody {
    #[serde(rename = "ref")]
    reference: String,
    path: String,
}
pub async fn images_export(State(state): St, Authed(s): Authed, Json(b): Json<ImageExportBody>) -> R {
    c::check_file_path("出力先", &b.path)?;
    let cmd = c::image_save(std::slice::from_ref(&b.reference), &b.path)?;
    Ok(export_job(&state, &s, ExportKind::Image, &b.reference, &b.path, cmd))
}

#[derive(Deserialize)]
pub struct ImageImportBody {
    path: String,
}
pub async fn images_import(State(state): St, Authed(s): Authed, Json(b): Json<ImageImportBody>) -> R {
    c::check_file_path("入力元", &b.path)?;
    let cmd = c::image_load(&b.path)?;
    require_present(&state, &s, ExportKind::Image, &b.path).await?;
    audit(&state, &s, "image import", &b.path, "accepted");
    Ok(job_response(jobs::start(&state, &s, "image import", &b.path, cmd)))
}

#[derive(Deserialize)]
pub struct VolumeFileBody {
    name: String,
    path: String,
    /// 補助コンテナのイメージ（空なら既定）
    #[serde(default)]
    image: String,
}
impl VolumeFileBody {
    fn helper(&self) -> &str {
        match self.image.trim() {
            "" => c::HELPER_IMAGE,
            i => i,
        }
    }
}
pub async fn volumes_export(State(state): St, Authed(s): Authed, Json(b): Json<VolumeFileBody>) -> R {
    let cmd = c::volume_export(&b.name, &b.path, b.helper())?;
    Ok(export_job(&state, &s, ExportKind::Volume, &b.name, &b.path, cmd))
}
pub async fn volumes_import(State(state): St, Authed(s): Authed, Json(b): Json<VolumeFileBody>) -> R {
    let cmd = c::volume_import(&b.name, &b.path, b.helper())?;
    require_present(&state, &s, ExportKind::Volume, &b.path).await?;
    // 取り込み先を用意する。同名があって失敗した場合は、そのボリュームに展開する
    let created = exec(&state, &s, c::volume_create(&b.name)?).await?;
    if !created.outcome.is_ok() {
        let list = exec(&state, &s, c::volume_list()).await?;
        let exists = parse_list::<NamedResource>(&list.stdout).is_ok_and(|v| v.iter().any(|x| x.name == b.name));
        if !exists {
            return Ok(op_response(&created, None));
        }
    }
    audit(&state, &s, "volume import", &b.name, "accepted");
    Ok(job_response(jobs::start(&state, &s, "volume import", &b.name, cmd)))
}

// ---------- レジストリ ----------

#[derive(Deserialize)]
pub struct RegLogin {
    server: String,
    username: String,
    password: Zeroizing<String>,
}
pub async fn registry_login(State(state): St, Authed(s): Authed, Json(b): Json<RegLogin>) -> R {
    // パスワードは標準入力で渡す。監査ログにも載せない
    mutate(&state, &s, "registry login", &b.server, c::registry_login(&b.server, &b.username, b.password)?).await
}
#[derive(Deserialize)]
pub struct ServerBody {
    server: String,
}
pub async fn registry_logout(State(state): St, Authed(s): Authed, Json(b): Json<ServerBody>) -> R {
    mutate(&state, &s, "registry logout", &b.server, c::registry_logout(&b.server)?).await
}

// ---------- ジョブ・設定・管理 ----------

pub async fn jobs_list(State(state): St, Authed(s): Authed) -> R<Json<Value>> {
    state.store.ready(&s.scope()).map_err(internal)?;
    Ok(Json(json!({ "running": state.jobs.list(&s.scope()), "history": state.store.jobs(&s.scope()) })))
}
pub async fn job_cancel(State(state): St, Authed(s): Authed, axum::extract::Path(id): axum::extract::Path<String>) -> R {
    if state.jobs.cancel(&id, &s.scope()) {
        audit(&state, &s, "job cancel", &id, "success");
        Ok(Json(json!({ "ok": true })).into_response())
    } else {
        Err(ApiError::new(StatusCode::NOT_FOUND, "実行中のジョブがありません"))
    }
}

pub async fn settings_get(State(state): St, Authed(s): Authed) -> Json<Value> {
    let v = state.store.get_settings(&s.user.sid).and_then(|j| serde_json::from_str(&j).ok()).unwrap_or_else(|| json!({}));
    Json(v)
}
/// 設定の本文を検査して文字列にする。
fn settings_text(v: &Value) -> Result<String, ApiError> {
    if !v.is_object() {
        return Err(ApiError::bad("設定は JSON オブジェクトで指定してください"));
    }
    let text = v.to_string();
    if text.len() > 64 * 1024 {
        return Err(ApiError::new(StatusCode::PAYLOAD_TOO_LARGE, "設定が大きすぎます"));
    }
    Ok(text)
}
pub async fn settings_put(State(state): St, Authed(s): Authed, Json(v): Json<Value>) -> R {
    let text = settings_text(&v)?;
    state.store.put_settings(&s.user.sid, &text).map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(json!({ "ok": true })).into_response())
}
/// 渡した項目だけを変える（値が null の項目は消す）。
pub async fn settings_patch(State(state): St, Authed(s): Authed, Json(v): Json<Value>) -> R {
    let text = settings_text(&v)?;
    state.store.patch_settings(&s.user.sid, &text).map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(json!({ "ok": true })).into_response())
}
// ---------- コンソール（画面下の wslc 実行ログ） ----------

#[derive(Deserialize)]
pub struct ConsoleQuery {
    #[serde(default)]
    after: u64,
}

/// `after` より後に追加・更新された記録。画面は最後に受け取った `seq` を次の `after` に渡す。
pub async fn console_get(State(state): St, Authed(s): Authed, Query(q): Query<ConsoleQuery>) -> Json<Value> {
    let entries = state.console.since(&crate::console::key_of(&s), q.after);
    Json(json!({ "entries": entries }))
}

pub async fn console_clear(State(state): St, Authed(s): Authed) -> Json<Value> {
    state.console.clear(&crate::console::key_of(&s));
    Json(json!({ "ok": true }))
}

// ---------- コンテナの自動起動 ----------

/// 管理者モード（昇格トークン・別の wslc セッション）は自動起動の対象外。昇格を伴う処理を無人で行わないため。
fn require_normal(s: &Session) -> R<()> {
    if s.remote.is_some() {
        Err(ApiError::new(
            StatusCode::CONFLICT,
            "自動起動はこの PC のコンテナだけが対象です。接続先では、コンテナの再起動ポリシー（always・unless-stopped）を使ってください",
        ))
    } else if s.user.elevated {
        Err(ApiError::new(StatusCode::CONFLICT, "自動起動は通常モードのコンテナだけが対象です。通常モードでログインし直してください"))
    } else {
        Ok(())
    }
}

pub async fn autostart_get(State(state): St, Authed(s): Authed) -> R<Json<Value>> {
    state.store.ready(&s.user.sid).map_err(internal)?;
    Ok(Json(json!({
        "containers": state.store.autostart(&s.user.sid),
        "delays": state.store.autostart_delays(&s.user.sid),
        "restarts": state.store.restarts(&s.user.sid),
        "when": state.cfg.autostart_when,
        "available": !s.user.elevated && s.remote.is_none(),
        "running": state.autostart.is_running(&s.user.sid),
        "last": state.autostart.last(&s.user.sid),
    })))
}

const MAX_DELAY_SEC: u32 = 600;

#[derive(Deserialize)]
pub struct AutostartBody {
    containers: Vec<String>,
    /// コンテナ名 → 起動前に待つ秒数。省略時は変更しない
    #[serde(default)]
    delays: Option<std::collections::HashMap<String, u32>>,
}

#[derive(Deserialize)]
pub struct AutostartOneBody {
    container: String,
    enabled: bool,
}

/// 1 件だけを切り替える（一覧を丸ごと送ると、画面を開いている間のほかの変更を消してしまうため）。
pub async fn autostart_set_one(State(state): St, Authed(s): Authed, Json(b): Json<AutostartOneBody>) -> R {
    require_normal(&s)?;
    let name = b.container.trim().to_string();
    c::container_action(ContainerAction::Start, std::slice::from_ref(&name), false, false, 0)?;
    let names = state
        .store
        .set_autostart_one(&s.user.sid, &name, b.enabled, 500)
        .map_err(internal)?
        .ok_or_else(|| ApiError::bad("自動起動に指定できるコンテナは 500 件までです"))?;
    audit_local(&state, &s, "autostart set", &format!("{name} {}", b.enabled), "success");
    Ok(Json(json!({ "ok": true, "containers": names })).into_response())
}

pub async fn autostart_put(State(state): St, Authed(s): Authed, Json(b): Json<AutostartBody>) -> R {
    require_normal(&s)?;
    if b.containers.len() > 500 {
        return Err(ApiError::bad("自動起動に指定できるコンテナは 500 件までです"));
    }
    let names: Vec<String> = b.containers.iter().map(|n| n.trim().to_string()).filter(|n| !n.is_empty()).collect();
    // 引数インジェクション（`-` 始まり）・不正な文字はここで拒否する
    if !names.is_empty() {
        c::container_action(ContainerAction::Start, &names, false, false, 0)?;
    }
    if let Some(d) = &b.delays {
        if d.len() > 500 || d.values().any(|&v| v > MAX_DELAY_SEC) {
            return Err(ApiError::bad(format!("起動前の待ち時間は {MAX_DELAY_SEC} 秒以下です")));
        }
        state.store.set_autostart_delays(&s.user.sid, d).map_err(internal)?;
    }
    state.store.set_autostart(&s.user.sid, &names).map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    audit_local(&state, &s, "autostart set", &names.join(","), "success");
    Ok(Json(json!({ "ok": true, "containers": state.store.autostart(&s.user.sid) })).into_response())
}

/// 自動起動を今すぐ実行する（設定の確認用）。完了まで待って結果を返す。
pub async fn autostart_run(State(state): St, Authed(s): Authed) -> R {
    require_normal(&s)?;
    if state.store.autostart(&s.user.sid).is_empty() {
        return Err(ApiError::bad("自動起動するコンテナがありません。一覧で「自動」に切り替えてください"));
    }
    match crate::autostart::run_for(&state, &s.user, crate::autostart::Trigger::Manual).await {
        Some(r) => Ok(Json(json!({ "ok": r.failed() == 0, "report": r })).into_response()),
        None => Err(ApiError::new(StatusCode::CONFLICT, "自動起動を実行中です。終わってから再度お試しください")),
    }
}

/// `settings.yaml` の編集は設定キー（V-06）が未確定のため未対応。
pub async fn settings_wslc_unsupported(Authed(_s): Authed) -> ApiError {
    ApiError::new(StatusCode::NOT_IMPLEMENTED, "wslc の settings.yaml 編集は未実装です（検証項目 V-06）")
}

fn require_admin(s: &Session) -> R<()> {
    if s.user.elevated {
        Ok(())
    } else {
        Err(ApiError::new(StatusCode::FORBIDDEN, "管理者モードでログインしてください"))
    }
}
pub async fn admin_sessions(State(state): St, Authed(s): Authed) -> R {
    require_admin(&s)?;
    let r = exec(&state, &s, c::session_list()).await?;
    Ok(op_response(&r, Some(json!({ "lines": r.stdout.lines().collect::<Vec<_>>() }))))
}
pub async fn admin_session_terminate(State(state): St, Authed(s): Authed, Json(b): Json<NameBody>) -> R {
    require_admin(&s)?;
    mutate(&state, &s, "session terminate", &b.name, c::session_terminate(&b.name)?).await
}

// ---------- 単体モード・サービス登録 ----------

#[derive(Deserialize)]
pub struct LaunchQuery {
    k: String,
}

/// 単体モードの入口。起動トークンが合えば、その画面に「現在のユーザーで接続」を許す Cookie を渡して `/` へ移す。
pub async fn launch(State(state): St, axum::extract::Query(q): axum::extract::Query<LaunchQuery>) -> Response {
    let Some(tok) = state.launch_token.as_deref() else { return StatusCode::NOT_FOUND.into_response() };
    if !crate::session::ct_eq(tok, &q.k) {
        state.audit.record(AuditEvent {
            event_id: 1001,
            user: "".into(),
            action: "launch".into(),
            target: "".into(),
            result: "bad token".into(),
            remote: None,
            s4u: false,
        });
        return StatusCode::FORBIDDEN.into_response();
    }
    let mut res = StatusCode::SEE_OTHER.into_response();
    res.headers_mut().insert(header::LOCATION, "/".parse().unwrap());
    res.headers_mut().insert(header::SET_COOKIE, set_named_cookie(&state, LAUNCH_COOKIE, tok, state.cfg.absolute_timeout.as_secs() as i64));
    res
}

pub async fn service_status(State(state): St, Authed(s): Authed) -> R {
    let st = match &state.service {
        Some(c) => c.status(),
        None => crate::ServiceStatus {
            mode: "service",
            name: "TsumikiWinSvc",
            registered: true,
            running: true,
            state: "running",
            start_type: None,
            supported: false,
            can_register: false,
        },
    };
    let needs_admin = st.mode == "service" && !state.can_manage(&s);
    let mut v = json!(st);
    v["needs_admin"] = json!(needs_admin);
    Ok(Json(v).into_response())
}

/// サービス管理の操作。サービス連携モードでは、管理の権限があるセッションだけが操作できる。
async fn service_control(state: &AppState, s: &Session, op: crate::ServiceOp) -> R {
    use crate::ServiceOp as Op;
    let Some(c) = state.service.clone() else {
        return Err(ApiError::new(StatusCode::CONFLICT, "このモードではサービスを操作できません"));
    };
    let st = c.status();
    if !st.supported {
        return Err(ApiError::new(StatusCode::CONFLICT, "この環境ではサービスを操作できません（Windows のみ）"));
    }
    if st.mode == "service" {
        if !state.can_manage(s) {
            return Err(ApiError::new(StatusCode::FORBIDDEN, crate::NEEDS_ADMIN));
        }
        if matches!(op, Op::Register | Op::Start) {
            return Err(ApiError::new(StatusCode::CONFLICT, "サービスは既に登録・稼働しています"));
        }
    }
    let conflict = match op {
        Op::Register if st.registered => Some("サービスは既に登録されています"),
        Op::Unregister | Op::Start | Op::Stop | Op::SetStartType(_) if !st.registered => {
            Some("サービスが登録されていません。先に登録してください")
        }
        Op::Start if st.running => Some("サービスは既に稼働中です"),
        Op::Start if st.start_type == Some(crate::StartType::Disabled) => {
            Some("起動方法が「無効」のため開始できません。起動方法を変えてください")
        }
        Op::Stop if !st.running => Some("サービスは停止しています"),
        Op::SetStartType(t) if st.start_type == Some(t) => Some("既にその起動方法です"),
        _ => None,
    };
    if let Some(m) = conflict {
        return Err(ApiError::new(StatusCode::CONFLICT, m));
    }
    let target = match op {
        Op::SetStartType(t) => format!("TsumikiWinSvc={}", t.arg()),
        _ => "TsumikiWinSvc".into(),
    };
    let r = c.control(op).await;
    audit_local(
        state,
        s,
        op.name(),
        &target,
        &match &r {
            Ok(_) => "success".to_string(),
            Err(e) => e.clone(),
        },
    );
    match r {
        Ok(message) => Ok(Json(json!({ "ok": true, "message": message, "status": c.status() })).into_response()),
        Err(e) => Err(ApiError::new(StatusCode::BAD_GATEWAY, e)),
    }
}

pub async fn service_op(State(state): St, Authed(s): Authed, axum::extract::Path(op): axum::extract::Path<String>) -> R {
    let op = match op.as_str() {
        "register" => crate::ServiceOp::Register,
        "unregister" => crate::ServiceOp::Unregister,
        "start" => crate::ServiceOp::Start,
        "stop" => crate::ServiceOp::Stop,
        _ => return Err(ApiError::new(StatusCode::NOT_FOUND, "未対応のサービス操作です")),
    };
    service_control(&state, &s, op).await
}

#[derive(Deserialize)]
pub struct StartTypeBody {
    start_type: crate::StartType,
}

pub async fn service_start_type(State(state): St, Authed(s): Authed, Json(b): Json<StartTypeBody>) -> R {
    service_control(&state, &s, crate::ServiceOp::SetStartType(b.start_type)).await
}

#[cfg(test)]
mod audit_tests {
    use super::*;
    use crate::session::RemoteInfo;
    use crate::{ApiConfig, AuditSink};
    use std::sync::Mutex;
    use wslc_commands::Engine;

    #[derive(Default)]
    struct Sink(Mutex<Vec<String>>);
    impl AuditSink for Sink {
        fn record(&self, ev: AuditEvent) {
            self.0.lock().unwrap().push(ev.to_string());
        }
    }

    /// 接続先への操作だけに、接続先と使ったコマンドが付く。
    #[tokio::test]
    async fn remote_operations_name_the_host() {
        let sink = Arc::new(Sink::default());
        let runner = wslc_runner::Runner::new(wslc_runner::StdSpawner, "wslc-none", 1);
        let store = Arc::new(crate::store::Store::memory().unwrap());
        let st = AppState::new(ApiConfig::default(), Arc::new(winauth::DevAuthenticator), Arc::new(runner), store, sink.clone(), None);
        let local = st.sessions.create(winauth::current_user());
        audit(&st, &local, "container remove", "web", "success");
        let info =
            RemoteInfo { id: 2, name: "開発".into(), label: "me@srv:2222".into(), open_host: "srv".into(), engine: Engine::Podman };
        let remote = st.sessions.switch(&local, Some((info, Arc::default())));
        audit(&st, &remote, "container remove", "web", "success");
        audit_local(&st, &remote, "update apply", "x", "success");
        let user = &local.user.account;
        assert_eq!(
            *sink.0.lock().unwrap(),
            [
                format!("user={user} action=container remove target=web result=success"),
                format!("user={user} action=container remove target=web result=success host=me@srv:2222 engine=podman"),
                format!("user={user} action=update apply target=x result=success"),
            ]
        );
    }
}

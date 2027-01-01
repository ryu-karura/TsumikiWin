//! TsumikiWin の REST / WebSocket API（設計書 8・10 章）。

pub mod autostart;
pub mod console;
mod data;
mod handlers;
mod http;
mod jobs;
mod map;
mod metrics;
mod migrate;
mod recreate;
mod remote;
pub mod restarts;
pub mod schedule;
mod secrets;
pub mod session;
mod sockets;
pub mod store;
pub mod unattended;
pub mod update;
pub mod worker;
mod ws;

use axum::routing::{delete, get, post};
use axum::Router;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Semaphore;
use winauth::{AuthError, Authenticator, LogonRequest, UserContext};
use wslc_runner::{CancelToken, CommandResult, Identity, Runner, Spawner, Stream, Terminal, TerminalSize, WslcCommand};

pub use http::StaticAssets;
pub use jobs::JobStore;

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// 認証の境界（`Authenticator` をオブジェクトとして扱うための薄い層）。
pub trait DynAuth: Send + Sync {
    fn logon(&self, req: LogonRequest) -> BoxFuture<'_, Result<UserContext, AuthError>>;
}
impl<A: Authenticator> DynAuth for A {
    fn logon(&self, req: LogonRequest) -> BoxFuture<'_, Result<UserContext, AuthError>> {
        Box::pin(Authenticator::logon(self, req))
    }
}

/// wslc 実行の境界。
pub trait Exec: Send + Sync {
    fn run<'a>(&'a self, id: &'a Identity, cmd: WslcCommand, cancel: CancelToken) -> BoxFuture<'a, CommandResult>;
    fn stream(&self, id: &Identity, cmd: WslcCommand) -> Stream;
    fn terminal(&self, id: &Identity, cmd: WslcCommand, size: TerminalSize) -> Terminal;
    fn new_limiter(&self) -> Arc<Semaphore>;
}
impl<S: Spawner> Exec for Runner<S> {
    fn run<'a>(&'a self, id: &'a Identity, cmd: WslcCommand, cancel: CancelToken) -> BoxFuture<'a, CommandResult> {
        Box::pin(Runner::run(self, id, cmd, cancel))
    }
    fn stream(&self, id: &Identity, cmd: WslcCommand) -> Stream {
        Runner::stream(self, id, cmd)
    }
    fn terminal(&self, id: &Identity, cmd: WslcCommand, size: TerminalSize) -> Terminal {
        Runner::terminal(self, id, cmd, size)
    }
    fn new_limiter(&self) -> Arc<Semaphore> {
        Runner::new_limiter(self)
    }
}

/// 監査イベント（S7）。
#[derive(Debug, Clone)]
pub struct AuditEvent {
    /// 1000 ログイン成功、1001 失敗、1002 ログアウト、1100 操作
    pub event_id: u32,
    pub user: String,
    pub action: String,
    pub target: String,
    pub result: String,
    /// 操作の対象にした SSH 接続先。この PC が対象なら無し
    pub remote: Option<AuditRemote>,
    /// サインインしていない間のために、パスワードなしで作ったトークンで行ったか
    pub s4u: bool,
}
/// 監査に残す SSH 接続先。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditRemote {
    /// `user@host:port`
    pub host: String,
    pub engine: wslc_commands::Engine,
}
impl std::fmt::Display for AuditEvent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "user={} action={} target={} result={}", self.user, self.action, self.target, self.result)?;
        if let Some(r) = &self.remote {
            write!(f, " host={} engine={}", r.host, r.engine.name())?;
        }
        if self.s4u {
            f.write_str(" logon=s4u")?;
        }
        Ok(())
    }
}
pub trait AuditSink: Send + Sync {
    fn record(&self, ev: AuditEvent);
}
/// 既定：tracing に出力（サービスは Windows イベントログも併用する）。
pub struct TracingAudit;
impl AuditSink for TracingAudit {
    fn record(&self, ev: AuditEvent) {
        use tracing::field::display;
        let host = ev.remote.as_ref().map(|r| display(&r.host));
        let engine = ev.remote.as_ref().map(|r| display(r.engine.name()));
        let logon = ev.s4u.then_some("s4u");
        tracing::info!(target: "audit", event_id = ev.event_id, user = %ev.user, action = %ev.action, target = %ev.target, result = %ev.result, host, engine, logon);
    }
}

#[derive(Debug, Clone)]
pub struct ApiConfig {
    /// `Host` ヘッダーの許可リスト（S8）。ポートは無視して比較
    pub allowed_hosts: Vec<String>,
    pub idle_timeout: Duration,
    pub absolute_timeout: Duration,
    pub lockout_threshold: u32,
    pub lockout_duration: Duration,
    pub allow_admin_mode: bool,
    /// Cookie に `Secure` を付ける（HTTPS のとき true）
    pub secure_cookie: bool,
    pub max_parallel_per_user: usize,
    pub stop_timeout_sec: u32,
    /// リソース使用量の収集間隔と保持点数（既定 10 秒 × 360 点 = 1 時間）
    pub metrics_interval: Duration,
    pub metrics_capacity: usize,
    /// コンテナの自動起動に失敗したときの再試行の間隔（回数 = 要素数）
    pub autostart_retry: Vec<Duration>,
    /// 自動起動がいつ行われるか（設定画面の説明）。`None` はこの起動方法では自動では行わない
    pub autostart_when: Option<String>,
    /// スケジュールがいつ動くか（画面の説明）。`None` はこの起動方法では自動では行わない
    pub schedule_when: Option<String>,
    /// ユーザー名とパスワードで別のユーザーとして接続できるか（単体モード・`--no-auth` は不可）
    pub other_user: bool,
    /// SSH で接続した先の docker・podman を操作できるか
    pub ssh_enabled: bool,
    /// サインインしていない間の動作を、利用者が有効にできるか（`config.toml`）
    pub unattended_enabled: bool,
}
impl Default for ApiConfig {
    fn default() -> Self {
        Self {
            allowed_hosts: vec!["localhost".into(), "127.0.0.1".into()],
            idle_timeout: Duration::from_secs(30 * 60),
            absolute_timeout: Duration::from_secs(8 * 3600),
            lockout_threshold: 5,
            lockout_duration: Duration::from_secs(15 * 60),
            allow_admin_mode: true,
            secure_cookie: true,
            max_parallel_per_user: 4,
            stop_timeout_sec: 10,
            metrics_interval: Duration::from_secs(10),
            metrics_capacity: 360,
            autostart_retry: vec![Duration::from_secs(10), Duration::from_secs(30)],
            autostart_when: None,
            schedule_when: None,
            other_user: true,
            ssh_enabled: true,
            unattended_enabled: true,
        }
    }
}

/// 「現在のユーザーで接続」（パスワードなし）。接続してきた本人を特定して、その本人の実行コンテキストを返す。
pub trait LocalUser: Send + Sync {
    /// `peer` はループバックの接続元アドレス。本人と確かめられなければエラー。
    fn logon(&self, peer: std::net::SocketAddr) -> BoxFuture<'_, Result<winauth::UserContext, winauth::AuthError>>;
}

/// サービスの起動方法（`sc config start=`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum StartType {
    /// 自動（遅延開始）。`install` の既定
    DelayedAuto,
    /// 自動
    Auto,
    /// 手動
    Manual,
    /// 無効
    Disabled,
}

impl StartType {
    /// `sc config <name> start= <値>` の値
    pub fn sc_value(self) -> &'static str {
        match self {
            StartType::DelayedAuto => "delayed-auto",
            StartType::Auto => "auto",
            StartType::Manual => "demand",
            StartType::Disabled => "disabled",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            StartType::DelayedAuto => "自動（遅延開始）",
            StartType::Auto => "自動",
            StartType::Manual => "手動",
            StartType::Disabled => "無効",
        }
    }
    /// コマンドライン引数（`delayed-auto` / `auto` / `manual` / `disabled`）から。
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "delayed-auto" => Some(StartType::DelayedAuto),
            "auto" => Some(StartType::Auto),
            "manual" => Some(StartType::Manual),
            "disabled" => Some(StartType::Disabled),
            _ => None,
        }
    }
    pub fn arg(self) -> &'static str {
        match self {
            StartType::DelayedAuto => "delayed-auto",
            StartType::Auto => "auto",
            StartType::Manual => "manual",
            StartType::Disabled => "disabled",
        }
    }
}

/// サービス管理の操作。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServiceOp {
    Register,
    Unregister,
    Start,
    Stop,
    SetStartType(StartType),
}

impl ServiceOp {
    pub fn name(self) -> &'static str {
        match self {
            ServiceOp::Register => "service register",
            ServiceOp::Unregister => "service unregister",
            ServiceOp::Start => "service start",
            ServiceOp::Stop => "service stop",
            ServiceOp::SetStartType(_) => "service start-type",
        }
    }
}

/// Windows サービスとしての登録・状態（サービス管理画面）。
#[derive(Debug, Clone, serde::Serialize, PartialEq, Eq)]
pub struct ServiceStatus {
    /// `"service"`（サービスが提供している）または `"standalone"`（画面アプリの単体モード）
    pub mode: &'static str,
    pub name: &'static str,
    pub registered: bool,
    pub running: bool,
    /// `running` / `stopped` / `start-pending` / `stop-pending` / `not-registered` / `unknown`
    pub state: &'static str,
    pub start_type: Option<StartType>,
    /// この環境でサービスを操作できるか（Windows のみ）
    pub supported: bool,
    /// この画面から登録できるか（単体モードで未登録のとき）
    pub can_register: bool,
}

pub trait ServiceControl: Send + Sync {
    fn status(&self) -> ServiceStatus;
    /// 操作する。単体モードは管理者権限（UAC）で実行し、完了まで待つ。成功時は画面に出す説明を返す
    fn control(&self, op: ServiceOp) -> BoxFuture<'_, Result<String, String>>;
}

pub struct AppState {
    pub cfg: ApiConfig,
    pub auth: Arc<dyn DynAuth>,
    pub exec: Arc<dyn Exec>,
    pub audit: Arc<dyn AuditSink>,
    pub store: Arc<store::Store>,
    pub sessions: session::SessionStore,
    pub user_lockout: session::Lockout,
    pub ip_lockout: session::Lockout,
    pub jobs: JobStore,
    pub metrics: metrics::MetricsStore,
    pub autostart: autostart::AutostartState,
    pub schedule: schedule::ScheduleState,
    pub unattended: unattended::UnattendedState,
    pub worker: worker::WorkerState,
    pub console: console::ConsoleStore,
    pub configuring: map::Configuring,
    pub assets: Option<Arc<dyn StaticAssets>>,
    pub service: Option<Arc<dyn ServiceControl>>,
    /// 単体モードの起動トークン。`/launch?k=<token>` を開いた画面だけが「現在のユーザーで接続」できる（ローカルの他ユーザーには推測できない値）
    pub launch_token: Option<String>,
    /// サービス連携モード・`--no-auth` の「現在のユーザーで接続」。`None` は使えない
    pub local_user: Option<Arc<dyn LocalUser>>,
    /// TsumikiWin 自身の更新
    pub update: Option<Arc<dyn update::Updater>>,
}

impl AppState {
    pub fn new(
        cfg: ApiConfig,
        auth: Arc<dyn DynAuth>,
        exec: Arc<dyn Exec>,
        store: Arc<store::Store>,
        audit: Arc<dyn AuditSink>,
        assets: Option<Arc<dyn StaticAssets>>,
    ) -> Arc<Self> {
        Self::new_with(cfg, auth, exec, store, audit, assets, None, None, None, None)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn new_with(
        cfg: ApiConfig,
        auth: Arc<dyn DynAuth>,
        exec: Arc<dyn Exec>,
        store: Arc<store::Store>,
        audit: Arc<dyn AuditSink>,
        assets: Option<Arc<dyn StaticAssets>>,
        service: Option<Arc<dyn ServiceControl>>,
        launch_token: Option<String>,
        local_user: Option<Arc<dyn LocalUser>>,
        update: Option<Arc<dyn update::Updater>>,
    ) -> Arc<Self> {
        Arc::new(Self {
            sessions: session::SessionStore::new(cfg.idle_timeout, cfg.absolute_timeout, cfg.max_parallel_per_user),
            user_lockout: session::Lockout::new(cfg.lockout_threshold, cfg.lockout_duration),
            ip_lockout: session::Lockout::new(cfg.lockout_threshold * 4, cfg.lockout_duration),
            jobs: JobStore::default(),
            metrics: Default::default(),
            autostart: Default::default(),
            schedule: Default::default(),
            unattended: Default::default(),
            worker: Default::default(),
            console: Default::default(),
            configuring: Default::default(),
            cfg,
            auth,
            exec,
            audit,
            store,
            assets,
            service,
            launch_token,
            local_user,
            update,
        })
    }

    /// サービスの画面から、サービスの操作と更新をしてよいセッションか（`docs/SPEC.md` 5.2 節）。
    pub(crate) fn can_manage(&self, s: &session::Session) -> bool {
        self.cfg.allow_admin_mode && s.user.can_manage
    }
}

/// 管理の権限が無いときの案内。
pub(crate) const NEEDS_ADMIN: &str =
    "この操作には管理者の権限が必要です。この PC の管理者が「現在のユーザー」で接続するか、「別のユーザー」で「管理者モード」を選んでログインしてください";

pub fn router(state: Arc<AppState>) -> Router {
    use handlers as h;
    let api = Router::new()
        .route("/auth/login", post(h::login))
        .route("/auth/current", post(h::login_current))
        .route("/auth/options", get(h::login_options))
        .route("/auth/logout", post(h::logout))
        .route("/auth/me", get(h::me))
        .route("/system/info", get(h::system_info))
        .route("/system/version", get(h::system_version))
        .route("/containers", get(h::containers_list).post(h::containers_run))
        .route("/containers/stats", get(h::containers_stats))
        .route("/metrics", get(h::metrics))
        .route("/containers/actions", post(h::containers_actions))
        .route("/containers/prune", post(h::containers_prune))
        .route("/containers/{id}", get(h::container_inspect))
        .route("/containers/{id}/recreate", get(h::container_recreate_spec))
        .route("/containers/{id}/configure", post(map::configure))
        .route("/map", get(map::get))
        .route("/templates", get(h::templates_get).put(h::templates_put).delete(h::templates_delete))
        .route("/run-history", get(h::run_history_get).delete(h::run_history_delete))
        .route("/containers/{id}/logs", get(ws::container_logs))
        .route("/containers/{id}/exec", get(ws::container_exec))
        .route("/images", get(h::images_list).delete(h::images_delete))
        .route("/images/pull", post(h::images_pull))
        .route("/images/build", post(h::images_build))
        .route("/images/prune", post(h::images_prune))
        .route("/images/inspect", post(h::image_inspect))
        .route("/images/push", post(h::images_push))
        .route("/images/tag", post(h::images_tag))
        .route("/volumes", get(h::volumes_list).post(h::volumes_create).delete(h::volumes_delete))
        .route("/volumes/prune", post(h::volumes_prune))
        .route("/volumes/export", post(h::volumes_export))
        .route("/volumes/import", post(h::volumes_import))
        .route("/secrets", get(secrets::list).post(secrets::create).put(secrets::update).delete(secrets::remove))
        .route("/images/export", post(h::images_export))
        .route("/images/import", post(h::images_import))
        .route("/exports", get(h::exports_list))
        .route("/networks", get(h::networks_list).post(h::networks_create).delete(h::networks_delete))
        .route("/networks/prune", post(h::networks_prune))
        .route("/networks/connect", post(h::networks_connect))
        .route("/registry/login", post(h::registry_login))
        .route("/registry/logout", post(h::registry_logout))
        .route("/jobs", get(h::jobs_list))
        .route("/jobs/{id}", delete(h::job_cancel))
        .route("/jobs/{id}/stream", get(ws::job_stream))
        .route("/events", get(ws::events))
        .route("/console", get(h::console_get).delete(h::console_clear))
        .route("/autostart", get(h::autostart_get).put(h::autostart_put))
        .route("/autostart/container", axum::routing::put(h::autostart_set_one))
        .route("/autostart/run", post(h::autostart_run))
        .route("/worker", get(worker::get).put(worker::put))
        .route("/unattended", get(unattended::get).put(unattended::put))
        .route("/schedules", get(schedule::list).post(schedule::create))
        .route("/schedules/{id}", axum::routing::put(schedule::update).delete(schedule::remove))
        .route("/schedules/{id}/run", post(schedule::run_now))
        .route("/schedules/{id}/cancel", post(schedule::cancel))
        .route("/schedules/{id}/runs", get(schedule::runs))
        .route("/settings/user", get(h::settings_get).put(h::settings_put).patch(h::settings_patch))
        .route("/settings/wslc", get(h::settings_wslc_unsupported).put(h::settings_wslc_unsupported))
        .route("/remotes", get(remote::list).put(remote::put).delete(remote::remove))
        .route("/data", get(data::list).delete(data::remove))
        .route("/remotes/connect", post(remote::connect))
        .route("/remotes/disconnect", post(remote::disconnect))
        .route("/service/status", get(h::service_status))
        .route("/service/start-type", axum::routing::put(h::service_start_type))
        .route("/service/{op}", post(h::service_op))
        .route("/update", get(update::get))
        .route("/update/check", post(update::check))
        .route("/update/apply", post(update::apply))
        .route("/admin/sessions", get(h::admin_sessions).delete(h::admin_session_terminate));
    Router::new()
        .nest("/api", api)
        .route("/launch", get(h::launch))
        .fallback(http::static_handler)
        .layer(axum::middleware::from_fn_with_state(state.clone(), http::guard))
        .with_state(state)
}

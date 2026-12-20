//! TsuminiWin の REST / WebSocket API（設計書 8・10 章）。

pub mod autostart;
mod handlers;
mod http;
mod jobs;
mod metrics;
pub mod session;
pub mod store;
mod ws;

use axum::routing::{delete, get, post};
use axum::Router;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Semaphore;
use winauth::{AuthError, Authenticator, LogonRequest, UserContext};
use wslc_runner::{CancelToken, CommandResult, Identity, Runner, Spawner, Stream, WslcCommand};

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
    fn new_limiter(&self) -> Arc<Semaphore>;
}
impl<S: Spawner> Exec for Runner<S> {
    fn run<'a>(&'a self, id: &'a Identity, cmd: WslcCommand, cancel: CancelToken) -> BoxFuture<'a, CommandResult> {
        Box::pin(Runner::run(self, id, cmd, cancel))
    }
    fn stream(&self, id: &Identity, cmd: WslcCommand) -> Stream {
        Runner::stream(self, id, cmd)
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
}
pub trait AuditSink: Send + Sync {
    fn record(&self, ev: AuditEvent);
}
/// 既定：tracing に出力（サービスは Windows イベントログも併用する）。
pub struct TracingAudit;
impl AuditSink for TracingAudit {
    fn record(&self, ev: AuditEvent) {
        tracing::info!(target: "audit", event_id = ev.event_id, user = %ev.user, action = %ev.action, target = %ev.target, result = %ev.result);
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
        }
    }
}

/// Windows サービスとしての登録・状態の確認（単体モードの画面から登録できるようにする）。
#[derive(Debug, Clone, serde::Serialize, PartialEq, Eq)]
pub struct ServiceStatus {
    /// `"service"`（サービスが提供している）または `"standalone"`（画面アプリの単体モード）
    pub mode: &'static str,
    pub registered: bool,
    pub running: bool,
    /// この画面から登録できるか（単体モードのみ true）
    pub can_register: bool,
}
pub trait ServiceControl: Send + Sync {
    fn status(&self) -> ServiceStatus;
    /// 管理者権限（UAC）で登録して起動する。完了まで待つ
    fn register(&self) -> BoxFuture<'_, Result<(), String>>;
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
    pub assets: Option<Arc<dyn StaticAssets>>,
    pub service: Option<Arc<dyn ServiceControl>>,
    /// 単体モードの起動トークン。`/launch?k=<token>` でログイン不要の画面セッションを作る（ローカルの他ユーザーには推測できない値）
    pub launch_token: Option<String>,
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
        Self::new_with(cfg, auth, exec, store, audit, assets, None, None)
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
    ) -> Arc<Self> {
        Arc::new(Self {
            sessions: session::SessionStore::new(cfg.idle_timeout, cfg.absolute_timeout, cfg.max_parallel_per_user),
            user_lockout: session::Lockout::new(cfg.lockout_threshold, cfg.lockout_duration),
            ip_lockout: session::Lockout::new(cfg.lockout_threshold * 4, cfg.lockout_duration),
            jobs: JobStore::default(),
            metrics: Default::default(),
            autostart: Default::default(),
            cfg,
            auth,
            exec,
            audit,
            store,
            assets,
            service,
            launch_token,
        })
    }
}

pub fn router(state: Arc<AppState>) -> Router {
    use handlers as h;
    let api = Router::new()
        .route("/auth/login", post(h::login))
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
        .route("/networks", get(h::networks_list).post(h::networks_create).delete(h::networks_delete))
        .route("/networks/prune", post(h::networks_prune))
        .route("/networks/connect", post(h::networks_connect))
        .route("/registry/login", post(h::registry_login))
        .route("/registry/logout", post(h::registry_logout))
        .route("/jobs", get(h::jobs_list))
        .route("/jobs/{id}", delete(h::job_cancel))
        .route("/jobs/{id}/stream", get(ws::job_stream))
        .route("/events", get(ws::events))
        .route("/autostart", get(h::autostart_get).put(h::autostart_put))
        .route("/autostart/run", post(h::autostart_run))
        .route("/settings/user", get(h::settings_get).put(h::settings_put))
        .route("/settings/wslc", get(h::settings_wslc_unsupported).put(h::settings_wslc_unsupported))
        .route("/service/status", get(h::service_status))
        .route("/service/register", post(h::service_register))
        .route("/admin/sessions", get(h::admin_sessions).delete(h::admin_session_terminate));
    Router::new()
        .nest("/api", api)
        .route("/launch", get(h::launch))
        .fallback(http::static_handler)
        .layer(axum::middleware::from_fn_with_state(state.clone(), http::guard))
        .with_state(state)
}

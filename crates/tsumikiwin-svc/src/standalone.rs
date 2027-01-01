//! 単体モード：サービス未登録でも、現在のユーザー権限で画面と API を動かす。
//!
//! - 待受は `127.0.0.1` の任意ポート（HTTP）。外部からは到達できない
//! - 起動ごとに作る「起動トークン」付き URL（`/launch?k=...`）を開くとログイン画面が出て、
//!   「現在のユーザーで接続」（ユーザー名・パスワードなし）だけを選べる
//! - `wslc` は現在のユーザーのまま `StdSpawner` で実行する（トークンの切替なし）

use crate::paths::Paths;
use crate::{assets, config, logging, service_ctl, update, Options};
use anyhow::{Context, Result};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::oneshot;
use tsumikiwin_api::{router, session::random_token, AppState, AuditSink, BoxFuture, DynAuth, TracingAudit};
use winauth::{AuthError, LogonRequest, UserContext};
use wslc_runner::{Runner, StdSpawner};

/// 単体モードではパスワード認証（別のユーザーでの接続）を使わない。
struct NoLogin;
impl DynAuth for NoLogin {
    fn logon(&self, _req: LogonRequest) -> BoxFuture<'_, Result<UserContext, AuthError>> {
        Box::pin(async { Err(AuthError::NotAllowed) })
    }
}

/// 起動中の単体サーバ。
pub struct Running {
    /// 画面を開く URL（起動トークン付き）
    pub url: String,
    pub addr: SocketAddr,
    stop: Option<oneshot::Sender<()>>,
    task: tokio::task::JoinHandle<()>,
}

impl Running {
    /// 停止して、終わるまで待つ。
    pub async fn shutdown(mut self) {
        if let Some(s) = self.stop.take() {
            let _ = s.send(());
        }
        let _ = tokio::time::timeout(Duration::from_secs(5), &mut self.task).await;
    }
}

/// 単体モードの保存先（`--data-dir` > EXE と同じフォルダ > `%LOCALAPPDATA%\TsumikiWin`）。
pub fn paths(o: &Options) -> Paths {
    crate::paths::resolve(o.data_dir.as_deref(), crate::paths::user_fallback)
}

/// 単体サーバを起動する。`wslc` の場所は `o.wslc` > 設定ファイル > 既定の順。
pub async fn start(o: &Options) -> Result<Running> {
    let paths = paths(o);
    paths.create_dirs()?;
    let cfg_path = o.config.clone().unwrap_or_else(|| paths.config());
    let (mut cfg, warn) = config::Config::load(&cfg_path);
    if let Some(w) = warn {
        tracing::warn!("{w}");
    }
    if let Some(w) = &o.wslc {
        cfg.wslc.path = w.clone();
    }
    let wslc = config::resolve_wslc(&cfg.wslc.path);
    let runner = Runner::new(StdSpawner, wslc, cfg.wslc.max_parallel_per_user);
    let store = crate::open_store(&paths)?;

    let mut api_cfg = cfg.api_config();
    api_cfg.secure_cookie = false; // 127.0.0.1 の HTTP
    api_cfg.allow_admin_mode = false;
    api_cfg.other_user = false;
    api_cfg.idle_timeout = Duration::from_secs(30 * 24 * 3600);
    api_cfg.absolute_timeout = Duration::from_secs(30 * 24 * 3600);
    api_cfg.allowed_hosts = vec!["127.0.0.1".into(), "localhost".into()];
    if cfg.autostart.enabled {
        api_cfg.autostart_when = Some("このアプリ（単体モード）の起動時（現在の Windows ユーザーの権限で実行）".into());
    }

    if cfg.schedule.enabled {
        api_cfg.schedule_when = Some("このアプリ（単体モード）が起動している間（現在の Windows ユーザーの権限で実行）".into());
    }

    let token = random_token();
    let audit: Arc<dyn AuditSink> = Arc::new(TracingAudit);
    let mode = o.restart.clone().map_or(update::Mode::CheckOnly, update::Mode::Desktop);
    let updater = update::Update::new(mode, paths.clone());
    updater.spawn_cleanup();
    let state = AppState::new_with(
        api_cfg,
        Arc::new(NoLogin),
        Arc::new(runner),
        store,
        audit,
        Some(Arc::new(assets::Embedded)),
        Some(Arc::new(service_ctl::Control { standalone: true })),
        Some(token.clone()),
        None,
        Some(Arc::new(updater)),
    );
    // コンテナの自動起動（現在のユーザー。画面のセッションと同じ SID で設定を引く）
    if cfg.autostart.enabled {
        let st = state.clone();
        tokio::spawn(async move {
            let me = Arc::new(winauth::current_user());
            tsumikiwin_api::worker::autostart(&st, &me.sid.clone(), Some(me), tsumikiwin_api::autostart::Trigger::AppStart).await;
        });
    }
    let scheduler = cfg
        .schedule
        .enabled
        .then(|| tokio::spawn(tsumikiwin_api::schedule::run_loop(state.clone(), || async { vec![Arc::new(winauth::current_user())] })));
    let watcher = cfg
        .autostart
        .enabled
        .then(|| tokio::spawn(tsumikiwin_api::restarts::run_loop(state.clone(), || async { vec![Arc::new(winauth::current_user())] })));
    let app = router(state.clone()).into_make_service_with_connect_info::<SocketAddr>();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.context("待受ポートを開けません")?;
    let addr = listener.local_addr()?;
    let (tx, rx) = oneshot::channel::<()>();
    let st = state.clone();
    let task = tokio::spawn(async move {
        let sweep = tokio::spawn({
            let st = st.clone();
            async move {
                let mut t = tokio::time::interval(Duration::from_secs(60));
                loop {
                    t.tick().await;
                    st.sessions.reap();
                }
            }
        });
        let _ = axum::serve(listener, app)
            .with_graceful_shutdown(async move {
                let _ = rx.await;
            })
            .await;
        sweep.abort();
        for s in [scheduler, watcher].into_iter().flatten() {
            s.abort();
        }
        st.sessions.clear();
    });
    tracing::info!("単体モードで待受開始: http://{addr}/");
    Ok(Running { url: format!("http://127.0.0.1:{}/launch?k={token}", addr.port()), addr, stop: Some(tx), task })
}

/// `tsumikiwin-svc standalone`：前面で動かし URL を表示する（診断・開発・E2E 用）。
pub fn run_foreground(o: Options) -> Result<()> {
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build()?;
    let p = paths(&o);
    let (cfg, _) = config::Config::load(&o.config.clone().unwrap_or_else(|| p.config()));
    let _log = logging::init(&p, &cfg, "tsumikiwin-standalone", false); // 標準出力は URL だけにする（E2E が 1 行目を読む）
    rt.block_on(async {
        let r = start(&o).await?;
        println!("{}", r.url);
        let _ = tokio::signal::ctrl_c().await;
        r.shutdown().await;
        Ok(())
    })
}

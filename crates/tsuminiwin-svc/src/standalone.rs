//! 単体モード：サービス未登録でも、現在のユーザー権限で画面と API を動かす。
//!
//! - 待受は `127.0.0.1` の任意ポート（HTTP）。外部からは到達できない
//! - ログイン画面は使わない。起動ごとに作る一回限りでない「起動トークン」付き URL
//!   （`/launch?k=...`）を開くと、現在のユーザーのセッションが作られる
//! - `wslc` は現在のユーザーのまま `StdSpawner` で実行する（トークンの切替なし）

use crate::{assets, config, service_ctl, Options};
use anyhow::{Context, Result};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::oneshot;
use tsuminiwin_api::{router, session::random_token, store::Store, AppState, AuditSink, BoxFuture, DynAuth, TracingAudit};
use winauth::{AuthError, LogonRequest, UserContext};
use wslc_runner::{Runner, StdSpawner};

/// 単体モードではパスワード認証を使わない。
struct NoLogin;
impl DynAuth for NoLogin {
    fn logon(&self, _req: LogonRequest) -> BoxFuture<'_, Result<UserContext, AuthError>> {
        Box::pin(async {
            Err(AuthError::Other("単体モードではログインは不要です。アプリを開き直してください".into()))
        })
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

/// 単体モードの既定データ保存先（`%LOCALAPPDATA%\TsuminiWin`）。
pub fn default_data_dir() -> PathBuf {
    if let Some(p) = std::env::var_os("LOCALAPPDATA") {
        return PathBuf::from(p).join("TsuminiWin");
    }
    if let Some(p) = std::env::var_os("XDG_DATA_HOME") {
        return PathBuf::from(p).join("tsuminiwin");
    }
    if let Some(h) = std::env::var_os("HOME") {
        return PathBuf::from(h).join(".local/share/tsuminiwin");
    }
    PathBuf::from("./tsuminiwin-data")
}

/// 単体サーバを起動する。`wslc` の場所は `o.wslc` > 設定ファイル > 既定の順。
pub async fn start(o: &Options) -> Result<Running> {
    let data_dir = o.data_dir.clone().unwrap_or_else(default_data_dir);
    std::fs::create_dir_all(&data_dir).with_context(|| format!("{} を作成できません", data_dir.display()))?;
    let cfg_path = o.config.clone().unwrap_or_else(|| data_dir.join("config.toml"));
    let (mut cfg, warn) = config::Config::load(&cfg_path);
    if let Some(w) = warn {
        tracing::warn!("{w}");
    }
    if let Some(w) = &o.wslc {
        cfg.wslc.path = w.clone();
    }
    let wslc = config::resolve_wslc(&cfg.wslc.path);
    let runner = Runner::new(StdSpawner, wslc, cfg.wslc.max_parallel_per_user);
    let store = Arc::new(Store::open(&data_dir.join("tsuminiwin.db")).context("データベースを開けません")?);

    let mut api_cfg = cfg.api_config();
    api_cfg.secure_cookie = false; // 127.0.0.1 の HTTP
    api_cfg.allow_admin_mode = false;
    api_cfg.idle_timeout = Duration::from_secs(30 * 24 * 3600);
    api_cfg.absolute_timeout = Duration::from_secs(30 * 24 * 3600);
    api_cfg.allowed_hosts = vec!["127.0.0.1".into(), "localhost".into()];

    let token = random_token();
    let audit: Arc<dyn AuditSink> = Arc::new(TracingAudit);
    let state = AppState::new_with(
        api_cfg,
        Arc::new(NoLogin),
        Arc::new(runner),
        store,
        audit,
        Some(Arc::new(assets::Embedded)),
        Some(Arc::new(service_ctl::Control { standalone: true })),
        Some(token.clone()),
    );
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
        st.sessions.clear();
    });
    tracing::info!("単体モードで待受開始: http://{addr}/");
    Ok(Running { url: format!("http://127.0.0.1:{}/launch?k={token}", addr.port()), addr, stop: Some(tx), task })
}

/// `tsuminiwin-svc standalone`：前面で動かし URL を表示する（診断・開発・E2E 用）。
pub fn run_foreground(o: Options) -> Result<()> {
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build()?;
    rt.block_on(async {
        let r = start(&o).await?;
        println!("{}", r.url);
        let _ = tokio::signal::ctrl_c().await;
        r.shutdown().await;
        Ok(())
    })
}

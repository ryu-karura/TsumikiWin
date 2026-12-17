//! TsuminiWin サーバー本体（設計書 9 章）。サービス（`tsuminiwin-svc.exe`）と画面アプリの単体モードの両方から使う。
//!
//! - 既定：SCM から起動されるサービスとして動く（Windows）
//! - `install` / `uninstall`：サービスの導入・撤去（管理者権限。単一 EXE の配布用）
//! - `--console`：フォアグラウンド実行（開発・診断用。Ctrl+C で停止）

pub mod assets;
pub mod config;
#[cfg(windows)]
mod eventlog;
pub mod service_ctl;
pub mod setup;
pub mod standalone;
mod tls;

use anyhow::{bail, Context, Result};
use config::Config;
use std::future::Future;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tsuminiwin_api::{router, store::Store, AppState, AuditEvent, AuditSink, TracingAudit};
#[cfg(any(windows, feature = "dev-auth"))]
use wslc_runner::Runner;

#[derive(Debug, Clone, Default)]
pub struct Options {
    /// `service`：SCM から起動されたサービスとして動く（Windows）
    pub service: bool,
    pub console: bool,
    /// 昇格した別ウィンドウで実行されたとき、終了前に Enter 待ちをする
    pub pause: bool,
    pub config: Option<PathBuf>,
    pub data_dir: Option<PathBuf>,
    pub wslc: Option<String>,
    pub dev_auth: bool,
    /// `install` / `uninstall`
    pub command: Option<String>,
}

pub fn parse_args() -> Result<Options> {
    let mut o = Options::default();
    let mut it = std::env::args().skip(1);
    while let Some(a) = it.next() {
        match a.as_str() {
            "install" | "uninstall" | "standalone" => o.command = Some(a),
            "service" => o.service = true,
            "--console" => o.console = true,
            "--dev-auth" => o.dev_auth = true,
            "--pause" => o.pause = true,
            "--config" => o.config = Some(it.next().context("--config にパスが必要です")?.into()),
            "--data-dir" => o.data_dir = Some(it.next().context("--data-dir にパスが必要です")?.into()),
            "--wslc" => o.wslc = Some(it.next().context("--wslc にパスが必要です")?),
            "-h" | "--help" => {
                println!("tsuminiwin-svc service                 （サービスとして起動。SCM が使う）\ntsuminiwin-svc install | uninstall   （管理者権限。サービスの導入・撤去）\ntsuminiwin-svc standalone            （単体モード。開発・診断用。画面アプリは tsuminiwin.exe）\ntsuminiwin-svc [--console] [--config <config.toml>] [--data-dir <dir>] [--wslc <wslc.exe>] [--dev-auth]");
                std::process::exit(0);
            }
            other => bail!("不明な引数: {other}"),
        }
    }
    Ok(o)
}

/// 監査を複数の出力先へ流す。
struct Fanout(Vec<Arc<dyn AuditSink>>);
impl AuditSink for Fanout {
    fn record(&self, ev: AuditEvent) {
        for s in &self.0 {
            s.record(ev.clone());
        }
    }
}

fn init_logging(data_dir: &std::path::Path, cfg: &Config, console: bool) -> tracing_appender::non_blocking::WorkerGuard {
    let dir = data_dir.join("logs");
    let _ = std::fs::create_dir_all(&dir);
    let appender = tracing_appender::rolling::RollingFileAppender::builder()
        .rotation(tracing_appender::rolling::Rotation::DAILY)
        .filename_prefix("tsuminiwin-svc")
        .filename_suffix("log")
        .max_log_files(cfg.log.retain_days.max(1))
        .build(&dir)
        .expect("ログフォルダを開けません");
    let (nb, guard) = tracing_appender::non_blocking(appender);
    let filter = tracing_subscriber::EnvFilter::try_new(&cfg.log.level).unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
    let b = tracing_subscriber::fmt().with_env_filter(filter).with_ansi(false);
    // コンソール実行ではファイルに加えて標準エラーにも出す
    if console {
        let _ = b.with_writer(std::io::stderr.and(nb)).try_init();
    } else {
        let _ = b.with_writer(nb).try_init();
    }
    guard
}
use tracing_subscriber::fmt::writer::MakeWriterExt;

/// サービス本体。`shutdown` が完了したら新規受付を止めて終了する。
pub async fn run(o: Options, shutdown: impl Future<Output = ()> + Send + 'static, on_ready: impl FnOnce()) -> Result<()> {
    let data_dir = o.data_dir.clone().unwrap_or_else(config::default_data_dir);
    std::fs::create_dir_all(&data_dir).with_context(|| format!("{} を作成できません", data_dir.display()))?;
    let cfg_path = o.config.clone().unwrap_or_else(|| data_dir.join("config.toml"));
    let (mut cfg, warn) = Config::load(&cfg_path);
    if let Some(w) = &o.wslc {
        cfg.wslc.path = w.clone();
    }
    cfg.wslc.path = config::resolve_wslc(&cfg.wslc.path);
    let _log = init_logging(&data_dir, &cfg, o.console);
    if let Some(w) = warn {
        tracing::warn!("{w}");
    }
    tracing::info!("TsuminiWin サービスを起動します（設定: {}）", cfg_path.display());

    // wslc の存在確認のみ。SYSTEM では実行しない（P2）。バージョン確認はユーザーログイン後
    if !std::path::Path::new(&cfg.wslc.path).exists() {
        tracing::warn!("wslc が見つかりません: {}（WSL を更新してください: wsl --update）", cfg.wslc.path);
    }

    #[allow(unused_mut)]
    let mut audit: Vec<Arc<dyn AuditSink>> = vec![Arc::new(TracingAudit)];
    #[cfg(windows)]
    if let Some(e) = eventlog::EventLogSink::open() {
        audit.push(Arc::new(e));
    }

    let (auth, exec) = build_backends(&cfg, &o)?;
    let store = Arc::new(Store::open(&data_dir.join("tsuminiwin.db")).context("データベースを開けません")?);
    let mut api_cfg = cfg.api_config();
    api_cfg.secure_cookie = true;
    let state = AppState::new_with(
        api_cfg,
        auth,
        exec,
        store,
        Arc::new(Fanout(audit)),
        Some(Arc::new(assets::Embedded)),
        Some(Arc::new(service_ctl::Control { standalone: false })),
        None,
    );
    let app = router(state.clone());

    let addr: SocketAddr = cfg.server.bind.parse()?;
    let paths = tls::ensure_cert(&data_dir, &cfg.server.tls_cert, &cfg.server.tls_key, &cfg.server.allowed_hosts)?;
    let tls_cfg = tls::load(&paths).await?;

    // 期限切れセッションの掃除
    let sweeper = state.clone();
    let sweep = tokio::spawn(async move {
        let mut t = tokio::time::interval(Duration::from_secs(60));
        loop {
            t.tick().await;
            let n = sweeper.sessions.reap();
            if n > 0 {
                tracing::info!("期限切れセッションを {n} 件破棄");
            }
        }
    });

    let handle = axum_server::Handle::new();
    let h2 = handle.clone();
    tokio::spawn(async move {
        shutdown.await;
        h2.graceful_shutdown(Some(Duration::from_secs(10)));
    });
    tracing::info!("待受開始: https://{addr}/");
    on_ready();
    let r = axum_server::bind_rustls(addr, tls_cfg).handle(handle).serve(app.into_make_service_with_connect_info::<SocketAddr>()).await;
    // 停止処理：全セッションのトークン・プロファイルを解放
    sweep.abort();
    state.sessions.clear();
    tracing::info!("停止しました");
    r.context("HTTPS サーバがエラー終了しました")
}

#[cfg(windows)]
fn build_backends(cfg: &Config, o: &Options) -> Result<(Arc<dyn tsuminiwin_api::DynAuth>, Arc<dyn tsuminiwin_api::Exec>)> {
    if o.dev_auth {
        bail!("--dev-auth は Windows 本番ビルドでは使えません");
    }
    let auth = winauth::windows::WindowsAuthenticator {
        allowed_group: cfg.auth.allowed_group.clone(),
        logon_type: if cfg.auth.logon_type == "batch" { winauth::LogonType::Batch } else { winauth::LogonType::Interactive },
        allow_admin_mode: cfg.auth.allow_admin_mode,
    };
    let runner = Runner::new(wslc_runner::win::WinSpawner, cfg.wslc.path.clone(), cfg.wslc.max_parallel_per_user);
    Ok((Arc::new(auth), Arc::new(runner)))
}

#[cfg(not(windows))]
fn build_backends(cfg: &Config, o: &Options) -> Result<(Arc<dyn tsuminiwin_api::DynAuth>, Arc<dyn tsuminiwin_api::Exec>)> {
    #[cfg(feature = "dev-auth")]
    if o.dev_auth {
        tracing::warn!("開発用認証が有効です。本番では使用しないでください");
        let runner = Runner::new(wslc_runner::StdSpawner, cfg.wslc.path.clone(), cfg.wslc.max_parallel_per_user);
        return Ok((Arc::new(winauth::DevAuthenticator), Arc::new(runner)));
    }
    let _ = (cfg, o);
    bail!("このプラットフォームでは Windows 認証を使えません。開発時は dev-auth 機能付きでビルドし --dev-auth を指定してください")
}

#[cfg(windows)]
pub mod winsvc;

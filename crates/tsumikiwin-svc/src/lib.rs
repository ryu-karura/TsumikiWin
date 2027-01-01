//! TsumikiWin サーバー本体（設計書 9 章）。サービス（`tsumikiwin-svc.exe`）と画面アプリの単体モードの両方から使う。
//!
//! - 既定：SCM から起動されるサービスとして動く（Windows）
//! - `install` / `uninstall`：サービスの導入・撤去（管理者権限。単一 EXE の配布用）
//! - `--console`：フォアグラウンド実行（開発・診断用。Ctrl+C で停止）

pub mod assets;
pub mod config;
#[cfg(windows)]
mod eventlog;
pub mod logging;
pub mod paths;
pub mod service_ctl;
pub mod setup;
pub mod standalone;
mod tls;
pub mod update;

use anyhow::{bail, Context, Result};
use config::Config;
use std::future::Future;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tsumikiwin_api::{router, store::Store, AppState, AuditEvent, AuditSink, TracingAudit};
pub use wslc_runner::run_host_if_requested;
use wslc_runner::Runner;

#[derive(Debug, Clone, Default)]
pub struct Options {
    /// `service`：SCM から起動されたサービスとして動く（Windows）
    pub service: bool,
    pub console: bool,
    /// 昇格した別ウィンドウで実行されたとき、終了前に Enter 待ちをする
    pub pause: bool,
    pub config: Option<PathBuf>,
    /// 保存先のルート（既定は EXE と同じフォルダ。`paths` 参照）
    pub data_dir: Option<PathBuf>,
    pub wslc: Option<String>,
    pub dev_auth: bool,
    /// 開発用：認証なし（`--console` のみ・ループバック限定・現在のユーザーで実行）
    pub no_auth: bool,
    /// `install` / `uninstall` / `standalone` / `service-start` / `service-stop` / `service-start-type`
    pub command: Option<String>,
    /// `service-start-type` の値（`delayed-auto` / `auto` / `manual` / `disabled`）、`update-apply` の展開先、`update-fetch` の版
    pub value: Option<String>,
    /// 画面アプリの単体モード：更新の後に再起動を頼む先
    pub restart: Option<std::sync::mpsc::Sender<()>>,
}

pub fn parse_args() -> Result<Options> {
    let mut o = Options::default();
    let mut it = std::env::args().skip(1);
    while let Some(a) = it.next() {
        match a.as_str() {
            "install" | "uninstall" | "standalone" | "service-start" | "service-stop" => o.command = Some(a),
            "service-start-type" => {
                o.value = Some(it.next().context("service-start-type に値が必要です（delayed-auto / auto / manual / disabled）")?);
                o.command = Some(a);
            }
            // 内部用：更新の入れ替え（`update` 参照）
            "update-apply" | "update-fetch" => {
                o.value = Some(it.next().context("展開先のフォルダか版が必要です")?);
                o.command = Some(a);
            }
            "service" => o.service = true,
            "--console" => o.console = true,
            "--dev-auth" => o.dev_auth = true,
            "--no-auth" => o.no_auth = true,
            "--pause" => o.pause = true,
            "--config" => o.config = Some(it.next().context("--config にパスが必要です")?.into()),
            "--data-dir" => o.data_dir = Some(it.next().context("--data-dir にパスが必要です")?.into()),
            "--wslc" => o.wslc = Some(it.next().context("--wslc にパスが必要です")?),
            "-h" | "--help" => {
                println!("tsumikiwin-svc service                 （サービスとして起動。SCM が使う）\ntsumikiwin-svc install | uninstall   （管理者権限。サービスの導入・撤去）\ntsumikiwin-svc service-start | service-stop | service-start-type <delayed-auto|auto|manual|disabled>   （管理者権限。開始・停止・起動方法）\ntsumikiwin-svc standalone            （単体モード。開発・診断用。画面アプリは tsumikiwin.exe）\ntsumikiwin-svc [--console] [--config <config.toml>] [--data-dir <dir>] [--wslc <wslc.exe>] [--dev-auth] [--no-auth]");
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

/// Windows へのサインインとサインアウト（端末セッション ID）。
#[derive(Debug, Clone, Copy)]
pub enum SessionEvent {
    Logon(u32),
    Logoff(u32),
}
/// サインインとサインアウトの通知。サービスのときだけ SCM から届く。
pub type LogonEvents = tokio::sync::mpsc::UnboundedReceiver<SessionEvent>;

/// データベースを開く。以前の形なら移行する。失敗したら、記録が空に見える状態では動かさずに起動を中止する。
pub(crate) fn open_store(paths: &paths::Paths) -> Result<Arc<Store>> {
    let store = Store::open(&paths.db(), &paths.connections())
        .with_context(|| format!("データベースを開けないため、起動を中止しました。元の記録は残っています（{}）", paths.data().display()))
        .inspect_err(|e| tracing::error!("{e:#}"))?;
    Ok(Arc::new(store))
}

/// サービス本体。`shutdown` が完了したら新規受付を止めて終了する。
/// `logons` はサービスのとき、Windows へのサインインとサインアウトを受け取ってコンテナの自動起動に使う。
pub async fn run(
    o: Options,
    shutdown: impl Future<Output = ()> + Send + 'static,
    on_ready: impl FnOnce(),
    logons: Option<LogonEvents>,
) -> Result<()> {
    let paths = paths::resolve(o.data_dir.as_deref(), paths::service_fallback);
    paths.create_dirs()?;
    let cfg_path = o.config.clone().unwrap_or_else(|| paths.config());
    let (mut cfg, warn) = Config::load(&cfg_path);
    if let Some(w) = &o.wslc {
        cfg.wslc.path = w.clone();
    }
    cfg.wslc.path = config::resolve_wslc(&cfg.wslc.path);
    check_no_auth(&o, &cfg)?;
    let _log = logging::init(&paths, &cfg, "tsumikiwin-svc", o.console);
    if let Some(w) = warn {
        tracing::warn!("{w}");
    }
    tracing::info!("TsumikiWin サービスを起動します（保存先: {}、設定: {}）", paths.root.display(), cfg_path.display());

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
    let store = open_store(&paths)?;
    let mut api_cfg = cfg.api_config();
    api_cfg.secure_cookie = true;
    if o.no_auth {
        api_cfg.other_user = false;
        api_cfg.allow_admin_mode = false;
    }
    let local_user = local_user(&cfg, &o)?;
    api_cfg.autostart_when = autostart_when(&cfg, &o).map(String::from);
    api_cfg.schedule_when = schedule_when(&cfg, &o).map(String::from);
    let mode = if o.service { update::Mode::Service } else { update::Mode::CheckOnly };
    let updater = update::Update::new(mode, paths.clone());
    updater.spawn_cleanup();
    let state = AppState::new_with(
        api_cfg,
        auth,
        exec,
        store,
        Arc::new(Fanout(audit)),
        Some(Arc::new(assets::Embedded)),
        Some(Arc::new(service_ctl::Control { standalone: false })),
        None,
        local_user,
        Some(Arc::new(updater)),
    );
    let app = router(state.clone());

    let addr: SocketAddr = cfg.server.bind.parse()?;
    let paths = tls::ensure_cert(&paths.data(), &cfg.server.tls_cert, &cfg.server.tls_key, &cfg.server.allowed_hosts)?;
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

    #[cfg(windows)]
    if o.service {
        state.unattended.provide(Arc::new(S4u));
    }
    spawn_autostart(&state, &cfg, &o, logons);
    let scheduler = spawn_schedule(&state, &cfg, &o);
    let watcher = spawn_restarts(&state, &cfg, &o);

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
    for s in [scheduler, watcher].into_iter().flatten() {
        s.abort();
    }
    state.sessions.clear();
    tracing::info!("停止しました");
    r.context("HTTPS サーバがエラー終了しました")
}

/// この起動方法で、コンテナの自動起動がいつ行われるか（設定画面の説明）。
fn autostart_when(cfg: &Config, o: &Options) -> Option<&'static str> {
    if !cfg.autostart.enabled {
        return None;
    }
    if o.service {
        Some("サービスの起動時と、Windows へのサインイン時（本人の権限で実行）。「サインインしていない間も動かす」が有効なら、サインインしていなくても動き、サインアウト時にも実行")
    } else if o.no_auth {
        Some("起動時（開発用 --no-auth。現在のユーザーで実行）")
    } else {
        None
    }
}

/// この起動方法で、スケジュールがいつ動くか（画面の説明）。
fn schedule_when(cfg: &Config, o: &Options) -> Option<&'static str> {
    if !cfg.schedule.enabled {
        None
    } else if o.service {
        Some("サービスの稼働中で、あなたが Windows にサインインしている間（画面のロック中も含む。本人の権限で実行）。「設定」の「サインインしていない間も動かす」が有効なら、サインアウト後と PC の起動後も")
    } else if o.no_auth {
        Some("起動している間（開発用 --no-auth。現在のユーザーで実行）")
    } else {
        None
    }
}

/// スケジュール実行を始める。実行者は自動起動と同じ（`docs/SPEC.md` 5.3 節）。
/// トークンは予定が来たときに取り、実行が終わるまで保持する（パスワードは保存しない）。
fn spawn_schedule(state: &Arc<AppState>, cfg: &Config, o: &Options) -> Option<tokio::task::JoinHandle<()>> {
    use tsumikiwin_api::schedule::run_loop;
    if !cfg.schedule.enabled {
        tracing::info!("スケジュール実行は設定で無効です（[schedule] enabled = false）");
        return None;
    }
    if o.no_auth {
        return Some(tokio::spawn(run_loop(state.clone(), || async { vec![Arc::new(no_auth_user())] })));
    }
    #[cfg(windows)]
    if o.service {
        return Some(tokio::spawn(run_loop(state.clone(), || async {
            tokio::task::spawn_blocking(signed_in_users).await.unwrap_or_default()
        })));
    }
    let _ = state;
    None
}

/// 「自動」のコンテナが再起動した回数の確認を始める。実行者は自動起動と同じ（`docs/RUNTIME.md` 6 章）。
fn spawn_restarts(state: &Arc<AppState>, cfg: &Config, o: &Options) -> Option<tokio::task::JoinHandle<()>> {
    use tsumikiwin_api::restarts::run_loop;
    if !cfg.autostart.enabled {
        return None;
    }
    if o.no_auth {
        return Some(tokio::spawn(run_loop(state.clone(), || async { vec![Arc::new(no_auth_user())] })));
    }
    #[cfg(windows)]
    if o.service {
        return Some(tokio::spawn(run_loop(state.clone(), || async {
            tokio::task::spawn_blocking(signed_in_users).await.unwrap_or_default()
        })));
    }
    None
}

/// Windows にサインインしているユーザー（サービスのみ）。
#[cfg(windows)]
fn signed_in_users() -> Vec<Arc<winauth::UserContext>> {
    winauth::windows::signed_in_sessions()
        .into_iter()
        .filter_map(|id| match winauth::windows::session_user(id) {
            Ok(ctx) => Some(Arc::new(ctx)),
            Err(e) => {
                tracing::debug!("端末セッション {id} のユーザーを確認できません: {e}");
                None
            }
        })
        .collect()
}

/// コンテナの自動起動を始める。実行は必ずそのユーザー本人のトークンで行う（`docs/SPEC.md` 5 章）。
/// - サービス：起動時にサインイン済みのユーザー、以後は Windows へのサインインごと（`WTSQueryUserToken`）。
///   サインインしていない間も動かす人は、サインインしていなくても行い、サインアウトの後にも行う（`docs/RUNTIME.md` 5.4 節）
/// - `--no-auth`：現在のユーザー
/// - それ以外（`--console` の Windows 認証・`--dev-auth`）：自動では行わない
fn spawn_autostart(state: &Arc<AppState>, cfg: &Config, o: &Options, logons: Option<LogonEvents>) {
    use tsumikiwin_api::{autostart::Trigger, worker::autostart};
    if !cfg.autostart.enabled {
        tracing::info!("コンテナの自動起動は設定で無効です（[autostart] enabled = false）");
        return;
    }
    if o.no_auth {
        let state = state.clone();
        tokio::spawn(async move {
            let me = Arc::new(no_auth_user());
            autostart(&state, &me.sid.clone(), Some(me), Trigger::AppStart).await
        });
        return;
    }
    #[cfg(windows)]
    if o.service {
        let state = state.clone();
        tokio::spawn(async move {
            // サインアウトの通知の時点ではトークンを取れないため、誰の端末セッションかを覚えておく
            let mut owners = std::collections::HashMap::<u32, String>::new();
            let mut users = std::collections::BTreeMap::<String, Option<Arc<winauth::UserContext>>>::new();
            for sid in state.store.unattended_users() {
                users.insert(sid, None);
            }
            for id in tokio::task::spawn_blocking(winauth::windows::signed_in_sessions).await.unwrap_or_default() {
                if let Some(u) = signed_in_user(id).await {
                    owners.insert(id, u.sid.clone());
                    users.insert(u.sid.clone(), Some(u));
                }
            }
            for (sid, u) in users {
                let state = state.clone();
                tokio::spawn(async move { autostart(&state, &sid, u, Trigger::ServiceStart).await });
            }
            let Some(mut rx) = logons else { return };
            while let Some(ev) = rx.recv().await {
                match ev {
                    SessionEvent::Logon(id) => {
                        let Some(u) = signed_in_user(id).await else { continue };
                        owners.insert(id, u.sid.clone());
                        let state = state.clone();
                        tokio::spawn(async move { autostart(&state, &u.sid.clone(), Some(u), Trigger::Logon).await });
                    }
                    SessionEvent::Logoff(id) => {
                        let Some(sid) = owners.remove(&id) else { continue };
                        let state = state.clone();
                        tokio::spawn(async move { autostart_after_logoff(&state, &sid).await });
                    }
                }
            }
        });
        return;
    }
    let _ = (state, logons);
}

/// 端末セッションにサインインしているユーザー本人（サービスのみ）。
#[cfg(windows)]
async fn signed_in_user(session_id: u32) -> Option<Arc<winauth::UserContext>> {
    match tokio::task::spawn_blocking(move || winauth::windows::session_user(session_id)).await {
        Ok(Ok(ctx)) => return Some(Arc::new(ctx)),
        Ok(Err(e)) => tracing::warn!("端末セッション {session_id} のユーザーを確認できません: {e}"),
        Err(e) => tracing::warn!("端末セッション {session_id} の確認に失敗しました: {e}"),
    }
    None
}

/// サインアウトで止まったコンテナを起動し直す。サインインしていない間も動かす人だけ。
#[cfg(windows)]
async fn autostart_after_logoff(state: &Arc<AppState>, sid: &str) {
    use tsumikiwin_api::{autostart::Trigger, unattended, worker};
    if !unattended::is_enabled(state, sid) {
        return;
    }
    // 本人のプロセスが終わるのを待つ
    tokio::time::sleep(Duration::from_secs(15)).await;
    // 実行中のものは、止まる前の状態を見ているかもしれないため、終わってからやり直す
    while state.autostart.is_running(sid) || state.worker.is_busy(sid, worker::Task::Autostart) {
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    worker::autostart(state, sid, None, Trigger::Logoff).await;
}

/// サインインしていないユーザー本人のトークン（`winauth::unattended::s4u_user`）。
#[cfg(windows)]
struct S4u;
#[cfg(windows)]
impl tsumikiwin_api::unattended::UnattendedLogon for S4u {
    fn check(&self, sid: &str) -> Result<(), String> {
        winauth::unattended::local_account(sid).map(drop)
    }
    fn logon(&self, sid: &str) -> tsumikiwin_api::BoxFuture<'_, Result<winauth::UserContext, String>> {
        let sid = sid.to_string();
        Box::pin(async move { tokio::task::spawn_blocking(move || winauth::unattended::s4u_user(&sid)).await.map_err(|e| e.to_string())? })
    }
}

/// `--no-auth` の条件（開発専用）。サービスとして動くとき、開発用認証と併用するとき、
/// ループバック以外で待ち受けるときは起動しない。
fn check_no_auth(o: &Options, cfg: &Config) -> Result<()> {
    if !o.no_auth {
        return Ok(());
    }
    if o.service {
        bail!("--no-auth はサービスとしては使えません（開発用の --console で使ってください）");
    }
    if o.dev_auth {
        bail!("--no-auth と --dev-auth は同時に使えません");
    }
    let addr: SocketAddr = cfg.server.bind.parse()?;
    if !addr.ip().is_loopback() {
        bail!("--no-auth はループバック（127.0.0.1 など）でだけ使えます。server.bind を確認してください");
    }
    tracing::warn!("認証なしで起動しています（開発用）。接続は {addr} のみ・実行は現在のユーザー（{}）として行います", standalone_user());
    Ok(())
}

/// 認証なし（開発用）。パスワード認証は受け付けず、「現在のユーザーで接続」だけを通す。
/// 実行は現在のプロセスのユーザー（`StdSpawner`）で、別のアカウント・昇格（管理者モード）は使わない。
struct LocalOnlyAuth;
impl tsumikiwin_api::DynAuth for LocalOnlyAuth {
    fn logon(&self, _req: winauth::LogonRequest) -> tsumikiwin_api::BoxFuture<'_, Result<winauth::UserContext, winauth::AuthError>> {
        Box::pin(async { Err(winauth::AuthError::NotAllowed) })
    }
}
impl tsumikiwin_api::LocalUser for LocalOnlyAuth {
    fn logon(&self, _peer: SocketAddr) -> tsumikiwin_api::BoxFuture<'_, Result<winauth::UserContext, winauth::AuthError>> {
        Box::pin(async { Ok(no_auth_user()) })
    }
}

fn no_auth_user() -> winauth::UserContext {
    let me = standalone_user();
    let identity = wslc_runner::Identity { account: me.clone(), token: 0, profile_dir: None, remote: None };
    winauth::UserContext::new(format!("noauth-{me}"), me.clone(), &me, false, false, identity, Box::new(()))
}

/// サービス（LocalSystem）で、接続してきたプロセスの持ち主を特定する（`winauth::windows::peer_user`）。
#[cfg(windows)]
struct PeerUser {
    port: u16,
}
#[cfg(windows)]
impl tsumikiwin_api::LocalUser for PeerUser {
    fn logon(&self, peer: SocketAddr) -> tsumikiwin_api::BoxFuture<'_, Result<winauth::UserContext, winauth::AuthError>> {
        let port = self.port;
        Box::pin(async move {
            tokio::task::spawn_blocking(move || winauth::windows::peer_user(peer, port))
                .await
                .map_err(|e| winauth::AuthError::Other(e.to_string()))?
                .inspect_err(|e| tracing::warn!("現在のユーザーでの接続を拒否しました: {e}"))
        })
    }
}

/// この起動方法の「現在のユーザーで接続」。`--console` の Windows 認証は、サービスのトークン取得ができないため使えない。
fn local_user(cfg: &Config, o: &Options) -> Result<Option<Arc<dyn tsumikiwin_api::LocalUser>>> {
    if o.no_auth {
        return Ok(Some(Arc::new(LocalOnlyAuth)));
    }
    #[cfg(windows)]
    if o.service {
        let port = cfg.server.bind.parse::<SocketAddr>()?.port();
        return Ok(Some(Arc::new(PeerUser { port })));
    }
    let _ = cfg;
    Ok(None)
}

/// 現在のユーザー名（Windows は `USERNAME`）。
fn standalone_user() -> String {
    std::env::var("USERNAME").or_else(|_| std::env::var("USER")).unwrap_or_else(|_| "user".into())
}

/// `--no-auth` のバックエンド。`wslc` は現在のプロセスのユーザーで起動する。
fn build_no_auth(cfg: &Config) -> (Arc<dyn tsumikiwin_api::DynAuth>, Arc<dyn tsumikiwin_api::Exec>) {
    let runner = Runner::new(wslc_runner::StdSpawner, cfg.wslc.path.clone(), cfg.wslc.max_parallel_per_user);
    (Arc::new(LocalOnlyAuth), Arc::new(runner))
}

#[cfg(windows)]
fn build_backends(cfg: &Config, o: &Options) -> Result<(Arc<dyn tsumikiwin_api::DynAuth>, Arc<dyn tsumikiwin_api::Exec>)> {
    if o.no_auth {
        return Ok(build_no_auth(cfg));
    }
    if o.dev_auth {
        bail!("--dev-auth は Windows 本番ビルドでは使えません");
    }
    let auth = winauth::windows::WindowsAuthenticator {
        logon_type: if cfg.auth.logon_type == "batch" { winauth::LogonType::Batch } else { winauth::LogonType::Interactive },
        allow_admin_mode: cfg.auth.allow_admin_mode,
    };
    let runner = Runner::new(wslc_runner::win::WinSpawner, cfg.wslc.path.clone(), cfg.wslc.max_parallel_per_user);
    Ok((Arc::new(auth), Arc::new(runner)))
}

#[cfg(not(windows))]
fn build_backends(cfg: &Config, o: &Options) -> Result<(Arc<dyn tsumikiwin_api::DynAuth>, Arc<dyn tsumikiwin_api::Exec>)> {
    if o.no_auth {
        return Ok(build_no_auth(cfg));
    }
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

#[cfg(test)]
mod no_auth_tests {
    use super::*;
    use zeroize::Zeroizing;

    #[tokio::test]
    async fn no_auth_connects_only_the_current_user_without_elevation() {
        let ok = tsumikiwin_api::LocalUser::logon(&LocalOnlyAuth, "127.0.0.1:50000".parse().unwrap()).await.unwrap();
        assert_eq!(ok.account, standalone_user());
        assert!(!ok.elevated);
        let req = winauth::LogonRequest { account: standalone_user(), password: Zeroizing::new(String::new()), admin_mode: false };
        let other = tsumikiwin_api::DynAuth::logon(&LocalOnlyAuth, req).await;
        assert!(matches!(other, Err(winauth::AuthError::NotAllowed)));
    }

    #[test]
    fn no_auth_refused_for_service_dev_auth_and_non_loopback() {
        let mut o = Options { no_auth: true, console: true, ..Default::default() };
        let cfg = Config::default();
        assert!(check_no_auth(&o, &cfg).is_ok());
        o.service = true;
        assert!(check_no_auth(&o, &cfg).is_err());
        o.service = false;
        o.dev_auth = true;
        assert!(check_no_auth(&o, &cfg).is_err());
        o.dev_auth = false;
        let mut lan = Config::default();
        lan.server.bind = "0.0.0.0:47800".into();
        lan.server.tls_cert = "a".into();
        lan.server.tls_key = "b".into();
        assert!(check_no_auth(&o, &lan).is_err());
    }
}

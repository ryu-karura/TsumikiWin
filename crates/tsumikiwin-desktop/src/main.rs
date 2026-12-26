//! TsumikiWin 画面アプリ（`tsumikiwin.exe`、GPUI）。起動方法は引数なしの 1 通りで、状態から動作を決める。
//!
//! - **サービス登録あり・稼働中**：サービス（`https://localhost:47800/`）の API を使う（ログイン画面）
//! - **サービス未登録**：同じプロセスの中で単体サーバを起動し（現在のユーザー権限・パスワード不要）、その API を使う
//! - 単体モード中にサービスが登録・開始されたら、自動でサービスに切り替える（逆も同様）
//! - トレイメニューからサービスの登録・解除ができる（UAC の確認が出る）
//! - 閉じるとトレイに格納する
//! - 単体モードで更新したら、新しい EXE で起動し直す（`tsumikiwin_svc::update`）
//! - ログは保存先の `logs\app\tsumikiwin.*.log`、wslc コマンドは `logs\wslc\`（`docs/STORAGE.md`）

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod client;
mod shell;
mod ui;

use client::Client;
use gpui_kit::*;
use std::sync::{mpsc, Arc};
use std::time::Duration;
use tsumikiwin_svc::service_ctl::{self, SERVICE_URL};
use tsumikiwin_svc::standalone::{self, Running};
use tsumikiwin_svc::{config::Config, logging, Options};

/// 更新で再起動するとき、`--hidden` で起動していても画面を開くための目印。
const SHOW_ENV: &str = "TSUMIKIWIN_SHOW";

/// 今どのサーバを使っているか。`running` があれば単体モード。
struct Server {
    url: String,
    running: Option<Running>,
}

/// サービスが稼働していればサービス、なければ単体サーバを起動して決める。
async fn decide(restart: mpsc::Sender<()>) -> Result<Server, String> {
    let s = service_ctl::query();
    if s.registered && s.running {
        return Ok(Server { url: SERVICE_URL.into(), running: None });
    }
    let r = standalone::start(&Options { restart: Some(restart), ..Default::default() }).await.map_err(|e| format!("{e:#}"))?;
    Ok(Server { url: r.url.clone(), running: Some(r) })
}

fn client(url: &str, rt: &tokio::runtime::Handle) -> Arc<Client> {
    Arc::new(Client::new(url, rt.clone()).expect("サーバーの URL が正しくありません"))
}

fn main() {
    // 対話端末の補助プロセス（ユーザー本人の権限で起動される）のときは、ここで終わる
    tsumikiwin_svc::run_host_if_requested();
    let hidden = std::env::args().any(|a| a == "--hidden") && std::env::var_os(SHOW_ENV).is_none();
    std::env::remove_var(SHOW_ENV);
    if shell::already_running() {
        return;
    }
    // 単体モードと同じ保存先にログを書く（サービス連携モードでも画面アプリ自身のログはここ）
    let paths = standalone::paths(&Options::default());
    let (cfg, _) = Config::load(&paths.config());
    let _log = logging::init(&paths, &cfg, "tsumikiwin", cfg!(debug_assertions));

    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().expect("非同期ランタイムを起動できません");
    let (restart_tx, restart_rx) = mpsc::channel::<()>();
    let server = match rt.block_on(decide(restart_tx.clone())) {
        Ok(s) => s,
        Err(e) => {
            tracing::error!("起動できません: {e}");
            eprintln!("起動できません: {e}");
            std::process::exit(1);
        }
    };
    let handle = rt.handle().clone();

    gpui_kit::application().with_assets(gpui_kit::assets::Assets).run(move |cx| {
        gpui_kit::init(cx);
        ui::init_theme(cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(None, size(px(1280.), px(800.)), cx))),
            window_min_size: Some(size(px(900.), px(600.))),
            titlebar: Some(TitlebarOptions { title: Some("TsumikiWin".into()), ..Default::default() }),
            show: !hidden,
            ..Default::default()
        };
        let first = client(&server.url, &handle);
        let opened = gpui_kit::open_window(options, cx, move |window, cx| {
            let view = cx.new(|cx| ui::App::new(first, window, cx));
            window.on_window_should_close(cx, |window, cx| {
                // トレイがあれば格納して常駐する。無い環境では閉じて終了する
                if shell::has_tray() {
                    shell::hide(window);
                    false
                } else {
                    cx.quit();
                    true
                }
            });
            view
        });
        cx.spawn(async move |cx| match opened.await {
            Ok((window, view)) => {
                cx.update(|cx| watch(window, view, server, handle, restart_tx, restart_rx, cx));
            }
            Err(e) => {
                tracing::error!("画面を開けません: {e:#}");
                cx.update(|cx| cx.quit());
            }
        })
        .detach();
    });
}

/// トレイの操作、サービスの状態、更新後の再起動を見る。
fn watch(
    window: AnyWindowHandle,
    view: Entity<ui::App>,
    mut server: Server,
    rt: tokio::runtime::Handle,
    restart_tx: mpsc::Sender<()>,
    restart_rx: mpsc::Receiver<()>,
    cx: &mut gpui_kit::App,
) {
    let tray = shell::Tray::new();
    cx.spawn(async move |cx| {
        let mut tick = 0u32;
        loop {
            cx.background_executor().timer(Duration::from_millis(200)).await;
            tick = tick.wrapping_add(1);
            if restart_rx.try_recv().is_ok() {
                tracing::info!("更新したため、アプリを再起動します");
                if let Ok(exe) = std::env::current_exe() {
                    if let Err(e) = std::process::Command::new(exe).env(SHOW_ENV, "1").spawn() {
                        tracing::error!("再起動できません: {e}");
                    }
                }
                cx.update(|cx| cx.quit());
                return;
            }
            // 最小化もトレイに格納する
            if shell::has_tray() {
                let _ = window.update(cx, |_, window, _| {
                    if shell::minimized(window) {
                        shell::hide(window);
                    }
                });
            }
            if let Some(command) = tray.as_ref().and_then(shell::Tray::poll) {
                match command {
                    shell::Command::Open => {
                        let _ = window.update(cx, |_, window, _| shell::show(window));
                    }
                    shell::Command::Register => {
                        elevated(service_ctl::register_elevated_blocking, "サービスを登録しました。画面を切り替えます", cx)
                    }
                    shell::Command::Unregister => elevated(service_ctl::unregister_elevated_blocking, "サービスの登録を解除しました", cx),
                    shell::Command::ToggleAutostart => {}
                    shell::Command::Quit => {
                        cx.update(|cx| cx.quit());
                        return;
                    }
                }
            }
            // 3 秒ごとにサービスの状態を見て、接続先とトレイのメニューを合わせる
            if tick % 15 != 1 {
                continue;
            }
            let q = cx.background_executor().spawn(async { service_ctl::query() }).await;
            let standalone = server.running.is_some();
            let switch = if standalone && q.registered && q.running {
                Some(Ok(Server { url: SERVICE_URL.into(), running: None }))
            } else if !standalone && !q.running {
                let tx = restart_tx.clone();
                let task = rt.spawn(decide(tx));
                Some(task.await.unwrap_or_else(|e| Err(e.to_string())))
            } else {
                None
            };
            match switch {
                Some(Ok(next)) => {
                    shell::notify(if next.running.is_none() {
                        "サービスと連携します。ログインしてください"
                    } else {
                        "サービスが停止しているため、単体モードに切り替えました"
                    });
                    let old = std::mem::replace(&mut server, next);
                    if let Some(r) = old.running {
                        rt.spawn(r.shutdown());
                    }
                    let next = client(&server.url, &rt);
                    let _ = window.update(cx, |_, window, cx| {
                        ui::close_dialogs(window, cx);
                        view.update(cx, |app, cx| app.connect(next, cx));
                    });
                }
                Some(Err(e)) => tracing::error!("単体モードに切り替えられません: {e}"),
                None => {}
            }
            if let Some(t) = &tray {
                let mode = if server.running.is_some() {
                    "単体モード（このアプリだけで動作）"
                } else {
                    "サービス連携モード"
                };
                t.update(mode, server.running.is_some() && !q.registered && cfg!(windows), q.registered && cfg!(windows));
            }
        }
    })
    .detach();
}

/// UAC で昇格して登録・解除する。別スレッドで待ち、結果を通知する。
fn elevated(f: fn() -> Result<(), String>, ok: &'static str, cx: &mut AsyncApp) {
    shell::notify("管理者権限の確認（UAC）が表示されます。許可してください");
    let task = cx.background_executor().spawn(async move { f() });
    cx.spawn(async move |_| match task.await {
        Ok(()) => {
            tracing::info!("{ok}");
            shell::notify(ok);
        }
        Err(e) => {
            tracing::error!("サービスの登録・解除に失敗: {e}");
            shell::notify(&e);
        }
    })
    .detach();
}

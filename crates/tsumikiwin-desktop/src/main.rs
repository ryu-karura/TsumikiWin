//! TsumikiWin 画面アプリ（`tsumikiwin.exe`）。起動方法は引数なしの 1 通りで、状態から動作を決める。
//!
//! - **サービス登録あり・稼働中**：サービスが配信する `https://localhost:47800/` を表示する（ログイン画面）
//! - **サービス未登録**：同じプロセスの中で単体サーバを起動し（現在のユーザー権限・パスワード不要）、それを表示する
//! - 単体モード中にサービスが登録・開始されたら、自動でサービスの画面に切り替える（逆も同様）
//! - トレイメニューからサービスの登録・解除ができる（UAC の確認が出る）
//! - 閉じる・最小化するとトレイに格納する
//! - 画面の中の別ウィンドウで開くリンク（コンテナの公開ポート）は、OS の既定のブラウザーで開く
//! - 単体モードで更新したら、新しい EXE で起動し直す（`tsumikiwin_svc::update`）
//! - ログは保存先の `logs\app\tsumikiwin.*.log`、wslc コマンドは `logs\wslc\`（`docs/STORAGE.md`）

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::sync::{mpsc, Mutex, OnceLock};
use std::time::Duration;
use tauri::menu::{CheckMenuItem, Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::webview::NewWindowResponse;
use tauri::{AppHandle, Manager, WebviewUrl, WebviewWindowBuilder, WindowEvent};
use tauri_plugin_autostart::{MacosLauncher, ManagerExt};
use tauri_plugin_notification::NotificationExt;
use tsumikiwin_svc::service_ctl::{self, SERVICE_URL};
use tsumikiwin_svc::standalone::{self, Running};
use tsumikiwin_svc::{config::Config, logging, Options};

/// 更新で再起動するとき、`--hidden` で起動していても画面を開くための目印（再起動後のプロセスに引き継がれる）。
const SHOW_ENV: &str = "TSUMIKIWIN_SHOW";

/// 更新の後の再起動を頼む先（単体サーバから `spawn_restarter` へ）。
static RESTART: OnceLock<mpsc::Sender<()>> = OnceLock::new();

const LABEL: &str = "main";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Service,
    Standalone,
}

/// 今どのサーバを表示しているか。
struct Core {
    mode: Mode,
    url: String,
    running: Option<Running>,
}
struct Shared(Mutex<Core>);

fn notify(app: &AppHandle, body: &str) {
    let _ = app.notification().builder().title("TsumikiWin").body(body).show();
}

/// サービスが稼働していればサービス、なければ単体サーバを起動して決める。
async fn decide() -> Result<Core, String> {
    let s = service_ctl::query();
    if s.registered && s.running {
        return Ok(Core { mode: Mode::Service, url: SERVICE_URL.into(), running: None });
    }
    let r = standalone::start(&Options { restart: RESTART.get().cloned(), ..Default::default() }).await.map_err(|e| format!("{e:#}"))?;
    Ok(Core { mode: Mode::Standalone, url: r.url.clone(), running: Some(r) })
}

/// OS で既定に設定されたブラウザーで URL を開く。
#[cfg(windows)]
fn open_browser(url: &str) -> Result<(), String> {
    use windows::core::{w, HSTRING, PCWSTR};
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    let r = unsafe { ShellExecuteW(None, w!("open"), &HSTRING::from(url), PCWSTR::null(), PCWSTR::null(), SW_SHOWNORMAL) };
    // 32 以下はエラーコード
    match r.0 as isize {
        code if code > 32 => Ok(()),
        code => Err(format!("ShellExecuteW のエラーコード {code}")),
    }
}
#[cfg(not(windows))]
fn open_browser(_: &str) -> Result<(), String> {
    Err("Windows 以外では対応していません".into())
}

/// 画面を開く。既にあれば前面に出す。
fn show_dashboard(app: &AppHandle) {
    if let Some(w) = app.get_webview_window(LABEL) {
        let _ = w.show();
        let _ = w.unminimize();
        let _ = w.set_focus();
        return;
    }
    let url = app.state::<Shared>().0.lock().unwrap().url.clone();
    let Ok(parsed) = url.parse() else { return };
    let _ = WebviewWindowBuilder::new(app, LABEL, WebviewUrl::External(parsed))
        .title("TsumikiWin")
        .inner_size(1280.0, 800.0)
        .min_inner_size(900.0, 600.0)
        // 指定しないと、`target="_blank"` のリンクは何も起きずに捨てられる
        .on_new_window({
            let app = app.clone();
            move |url, _| {
                // http(s) 以外は、関連付けられたほかのアプリやファイルを起動し得るため渡さない
                if matches!(url.scheme(), "http" | "https") {
                    if let Err(e) = open_browser(url.as_str()) {
                        tracing::error!("ブラウザーを開けません（{url}）: {e}");
                        notify(&app, "ブラウザーを開けません。Windows の設定で既定のブラウザーを確認してください");
                    }
                }
                NewWindowResponse::Deny
            }
        })
        .build();
}

/// 表示先を切り替える（ウィンドウがあれば遷移させる）。
fn navigate(app: &AppHandle, url: &str) {
    if let (Some(w), Ok(u)) = (app.get_webview_window(LABEL), url.parse()) {
        let _ = w.navigate(u);
    }
}

/// 3 秒ごとにサービスの状態を見て、表示先とトレイメニューを合わせる。
fn spawn_watcher(app: AppHandle, register: MenuItem<tauri::Wry>, unregister: MenuItem<tauri::Wry>, mode_label: MenuItem<tauri::Wry>) {
    std::thread::spawn(move || loop {
        std::thread::sleep(Duration::from_secs(3));
        let q = service_ctl::query();
        let shared = app.state::<Shared>();
        let mut old: Option<Running> = None;
        let mut switch: Option<String> = None;
        let mut message: Option<&str> = None;
        {
            let mut core = shared.0.lock().unwrap();
            match core.mode {
                Mode::Standalone if q.registered && q.running => {
                    old = core.running.take();
                    core.mode = Mode::Service;
                    core.url = SERVICE_URL.into();
                    switch = Some(core.url.clone());
                    message = Some("サービスと連携します。ログインしてください");
                }
                Mode::Service if !q.running => match tauri::async_runtime::block_on(decide()) {
                    Ok(c) => {
                        *core = c;
                        switch = Some(core.url.clone());
                        message = Some("サービスが停止しているため、単体モードに切り替えました");
                    }
                    Err(e) => tracing_err(&e),
                },
                _ => {}
            }
            if let Some(m) = message {
                tracing::info!("{m}");
            }
            let _ = mode_label.set_text(match core.mode {
                Mode::Service => "サービス連携モード",
                Mode::Standalone => "単体モード（このアプリだけで動作）",
            });
            let _ = register.set_enabled(core.mode == Mode::Standalone && !q.registered && cfg!(windows));
            let _ = unregister.set_enabled(q.registered && cfg!(windows));
        }
        if let Some(u) = switch {
            navigate(&app, &u);
        }
        if let Some(m) = message {
            notify(&app, m);
        }
        if let Some(r) = old {
            tauri::async_runtime::spawn(r.shutdown());
        }
    });
}

/// 更新で EXE が入れ替わったら、新しい EXE で起動し直す。
fn spawn_restarter(app: AppHandle, rx: mpsc::Receiver<()>) {
    std::thread::spawn(move || {
        if rx.recv().is_ok() {
            tracing::info!("更新したため、アプリを再起動します");
            std::env::set_var(SHOW_ENV, "1");
            app.request_restart();
        }
    });
}

fn tracing_err(e: &str) {
    tracing::error!("{e}");
}

/// UAC で昇格して登録・解除する。別スレッドで待ち、結果を通知する。
fn elevated(app: &AppHandle, f: fn() -> Result<(), String>, ok: &'static str) {
    let app = app.clone();
    notify(&app, "管理者権限の確認（UAC）が表示されます。許可してください");
    std::thread::spawn(move || match f() {
        Ok(()) => {
            tracing::info!("{ok}");
            notify(&app, ok)
        }
        Err(e) => {
            tracing::error!("サービスの登録・解除に失敗: {e}");
            notify(&app, &e)
        }
    });
}

fn main() {
    // 対話端末の補助プロセス（ユーザー本人の権限で起動される）のときは、ここで終わる
    tsumikiwin_svc::run_host_if_requested();
    let hidden = std::env::args().any(|a| a == "--hidden") && std::env::var_os(SHOW_ENV).is_none();
    std::env::remove_var(SHOW_ENV);
    // 単体モードと同じ保存先にログを書く（サービス連携モードでも画面アプリ自身のログはここ）
    let paths = standalone::paths(&Options::default());
    let (cfg, _) = Config::load(&paths.config());
    let _log = logging::init(&paths, &cfg, "tsumikiwin", cfg!(debug_assertions));
    tracing::info!("TsumikiWin 画面アプリを起動します（保存先: {}）", paths.root.display());
    tauri::Builder::default()
        // 二重起動は既存の画面を前面に出すだけ（必ず最初に登録する）
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| show_dashboard(app)))
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_autostart::init(MacosLauncher::LaunchAgent, Some(vec!["--hidden"])))
        .setup(move |app| {
            let (tx, rx) = mpsc::channel();
            let _ = RESTART.set(tx);
            spawn_restarter(app.handle().clone(), rx);
            let core = tauri::async_runtime::block_on(decide()).map_err(|e| {
                tracing::error!("TsumikiWin を開始できません: {e}");
                e
            })?;
            app.manage(Shared(Mutex::new(core)));

            let open = MenuItem::with_id(app, "open", "画面を開く", true, None::<&str>)?;
            let mode_label = MenuItem::with_id(app, "mode", "", false, None::<&str>)?;
            let register = MenuItem::with_id(app, "register", "サービスとして登録…", cfg!(windows), None::<&str>)?;
            let unregister = MenuItem::with_id(app, "unregister", "サービスの登録を解除…", false, None::<&str>)?;
            let auto_on = app.autolaunch().is_enabled().unwrap_or(false);
            let auto = CheckMenuItem::with_id(app, "autostart", "ログオン時に自動起動", true, auto_on, None::<&str>)?;
            let quit = MenuItem::with_id(app, "quit", "終了", true, None::<&str>)?;
            let menu = Menu::with_items(
                app,
                &[
                    &open,
                    &mode_label,
                    &PredefinedMenuItem::separator(app)?,
                    &register,
                    &unregister,
                    &auto,
                    &PredefinedMenuItem::separator(app)?,
                    &quit,
                ],
            )?;
            let icon = app.default_window_icon().cloned().expect("アイコンが必要です");
            TrayIconBuilder::new()
                .icon(icon)
                .tooltip("TsumikiWin")
                .menu(&menu)
                .show_menu_on_left_click(false)
                .on_menu_event(move |app, ev| match ev.id().as_ref() {
                    "open" => show_dashboard(app),
                    "register" => elevated(app, service_ctl::register_elevated_blocking, "サービスを登録しました。画面を切り替えます"),
                    "unregister" => elevated(app, service_ctl::unregister_elevated_blocking, "サービスの登録を解除しました"),
                    "autostart" => {
                        let m = app.autolaunch();
                        let _ = if m.is_enabled().unwrap_or(false) { m.disable() } else { m.enable() };
                        let _ = auto.set_checked(m.is_enabled().unwrap_or(false));
                    }
                    "quit" => app.exit(0),
                    _ => {}
                })
                .on_tray_icon_event(|tray, ev| {
                    if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = ev {
                        show_dashboard(tray.app_handle());
                    }
                })
                .build(app)?;

            spawn_watcher(app.handle().clone(), register, unregister, mode_label);
            if !hidden {
                show_dashboard(app.handle());
            }
            Ok(())
        })
        .on_window_event(|w, ev| match ev {
            // 閉じるボタンはトレイに格納（常駐）
            WindowEvent::CloseRequested { api, .. } => {
                api.prevent_close();
                let _ = w.hide();
            }
            // 最小化もトレイに格納する
            WindowEvent::Resized(_) if w.is_minimized().unwrap_or(false) => {
                let _ = w.hide();
            }
            _ => {}
        })
        .run(tauri::generate_context!())
        .expect("TsumikiWin 画面アプリの起動に失敗しました");
}

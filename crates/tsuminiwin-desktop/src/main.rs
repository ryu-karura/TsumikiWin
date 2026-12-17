//! TsuminiWin デスクトップシェル（設計書 9.4 節）。
//!
//! サービスが配信する Web UI（`https://localhost:47800/`）を WebView2 で表示し、
//! トレイ常駐・ログオン時の自動起動を提供する。UI 本体・認証はサービス側にある。

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use tauri::menu::{CheckMenuItem, Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager, WebviewUrl, WebviewWindowBuilder, WindowEvent};
use tauri_plugin_autostart::{MacosLauncher, ManagerExt};

const DASHBOARD_URL: &str = "https://localhost:47800/";
const LABEL: &str = "main";

/// ダッシュボードを開く。既にあれば前面に出す。
fn show_dashboard(app: &AppHandle) {
    if let Some(w) = app.get_webview_window(LABEL) {
        let _ = w.show();
        let _ = w.unminimize();
        let _ = w.set_focus();
        return;
    }
    let url = DASHBOARD_URL.parse().expect("固定 URL");
    let _ = WebviewWindowBuilder::new(app, LABEL, WebviewUrl::External(url))
        .title("TsuminiWin")
        .inner_size(1280.0, 800.0)
        .min_inner_size(900.0, 600.0)
        .build();
}

fn main() {
    tauri::Builder::default()
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_autostart::init(MacosLauncher::LaunchAgent, None))
        .setup(|app| {
            let open = MenuItem::with_id(app, "open", "ダッシュボードを開く", true, None::<&str>)?;
            let auto_on = app.autolaunch().is_enabled().unwrap_or(false);
            let auto = CheckMenuItem::with_id(app, "autostart", "ログオン時に自動起動", true, auto_on, None::<&str>)?;
            let quit = MenuItem::with_id(app, "quit", "終了", true, None::<&str>)?;
            let menu = Menu::with_items(app, &[&open, &auto, &PredefinedMenuItem::separator(app)?, &quit])?;
            let icon = app.default_window_icon().cloned().expect("アイコンが必要です");
            TrayIconBuilder::new()
                .icon(icon)
                .tooltip("TsuminiWin")
                .menu(&menu)
                .show_menu_on_left_click(false)
                .on_menu_event(move |app, ev| match ev.id().as_ref() {
                    "open" => show_dashboard(app),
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
            show_dashboard(app.handle());
            Ok(())
        })
        // 閉じるボタンはトレイに格納（常駐）
        .on_window_event(|w, ev| {
            if let WindowEvent::CloseRequested { api, .. } = ev {
                api.prevent_close();
                let _ = w.hide();
            }
        })
        .run(tauri::generate_context!())
        .expect("TsuminiWin デスクトップの起動に失敗しました");
}

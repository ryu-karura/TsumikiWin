//! OS との連携（Windows）：二重起動の防止、トレイ、ウィンドウの格納、ログオン時の起動。
//! Windows 以外では何もしない（開発で画面を確かめるため）。

/// トレイのメニューで選ばれた操作。
#[cfg_attr(not(windows), allow(dead_code))]
pub enum Command {
    Open,
    Register,
    Unregister,
    ToggleAutostart,
    Quit,
}

#[cfg(windows)]
pub use windows_impl::*;

#[cfg(not(windows))]
pub use other_impl::*;

#[cfg(not(windows))]
mod other_impl {
    use super::Command;
    use gpui_kit::Window;

    pub fn already_running() -> bool {
        false
    }
    pub fn has_tray() -> bool {
        false
    }
    pub fn hide(_: &mut Window) {}
    pub fn minimized(_: &Window) -> bool {
        false
    }
    pub fn notify(body: &str) {
        tracing::info!("通知: {body}");
    }
    pub fn show(window: &mut Window) {
        window.activate_window();
    }

    pub struct Tray;
    impl Tray {
        pub fn new() -> Option<Self> {
            None
        }
        pub fn update(&self, _mode: &str, _can_register: bool, _can_unregister: bool) {}
        pub fn poll(&self) -> Option<Command> {
            None
        }
    }
}

#[cfg(windows)]
mod windows_impl {
    use super::Command;
    use gpui_kit::Window;
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use std::sync::atomic::{AtomicBool, Ordering};
    use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem};
    use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
    use windows::core::w;
    use windows::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS, HWND};
    use windows::Win32::System::Registry::{RegSetKeyValueW, HKEY_CURRENT_USER, REG_SZ};
    use windows::Win32::System::Threading::CreateMutexW;
    use windows::Win32::UI::WindowsAndMessaging::{
        FindWindowW, GetSystemMetrics, IsIconic, SetForegroundWindow, ShowWindow, SM_CXSMICON, SW_HIDE, SW_RESTORE, SW_SHOW,
    };

    static HAS_TRAY: AtomicBool = AtomicBool::new(false);

    /// トレイがあれば、閉じても戻せる。
    pub fn has_tray() -> bool {
        HAS_TRAY.load(Ordering::Relaxed)
    }

    fn front(hwnd: HWND) {
        unsafe {
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = ShowWindow(hwnd, SW_RESTORE);
            let _ = SetForegroundWindow(hwnd);
        }
    }

    /// 起動中のアプリがあれば、その画面を前面に出して `true`。
    pub fn already_running() -> bool {
        // ミューテックスはプロセスが終わるまで持ち続ける（ハンドルは閉じない）
        let made = unsafe { CreateMutexW(None, true, w!("Local\\TsumikiWinDesktop")) };
        if made.is_err() || unsafe { GetLastError() } != ERROR_ALREADY_EXISTS {
            return false;
        }
        if let Ok(hwnd) = unsafe { FindWindowW(w!("Zed::Window"), w!("TsumikiWin")) } {
            front(hwnd);
        }
        true
    }

    fn hwnd(window: &Window) -> Option<HWND> {
        match HasWindowHandle::window_handle(window).ok()?.as_raw() {
            RawWindowHandle::Win32(h) => Some(HWND(h.hwnd.get() as *mut std::ffi::c_void)),
            _ => None,
        }
    }

    pub fn hide(window: &mut Window) {
        if let Some(h) = hwnd(window) {
            unsafe {
                let _ = ShowWindow(h, SW_HIDE);
            }
        }
    }

    pub fn minimized(window: &Window) -> bool {
        hwnd(window).is_some_and(|h| unsafe { IsIconic(h) }.as_bool())
    }

    /// 通知の送り主として登録する名前。
    const APP_ID: &str = "TsumikiWin";

    /// Windows の通知を出す。出せなくても動作は続ける。
    pub fn notify(body: &str) {
        // インストーラーが無いため、送り主の表示名を現在のユーザーのレジストリに登録する
        let name: Vec<u16> = APP_ID.encode_utf16().chain([0]).collect();
        let registered = unsafe {
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                w!("Software\\Classes\\AppUserModelId\\TsumikiWin"),
                w!("DisplayName"),
                REG_SZ.0,
                Some(name.as_ptr().cast()),
                (name.len() * 2) as u32,
            )
        };
        if let Err(e) = registered.ok() {
            tracing::warn!("通知の送り主を登録できません: {e}");
        }
        if let Err(e) = tauri_winrt_notification::Toast::new(APP_ID).title("TsumikiWin").text1(body).show() {
            tracing::warn!("通知を出せません: {e}");
        }
    }

    pub fn show(window: &mut Window) {
        if let Some(h) = hwnd(window) {
            front(h);
        }
    }

    fn autostart() -> Option<auto_launch::AutoLaunch> {
        let exe = std::env::current_exe().ok()?;
        auto_launch::AutoLaunchBuilder::new().set_app_name("TsumikiWin").set_app_path(exe.to_str()?).set_args(&["--hidden"]).build().ok()
    }

    pub fn toggle_autostart() -> bool {
        let Some(a) = autostart() else { return false };
        let on = a.is_enabled().unwrap_or(false);
        if let Err(e) = if on { a.disable() } else { a.enable() } {
            tracing::error!("ログオン時の起動を変更できません: {e}");
        }
        a.is_enabled().unwrap_or(false)
    }

    pub struct Tray {
        _icon: TrayIcon,
        mode: MenuItem,
        register: MenuItem,
        unregister: MenuItem,
        auto: CheckMenuItem,
    }

    impl Tray {
        pub fn new() -> Option<Self> {
            let mode = MenuItem::with_id("mode", "確認中…", false, None);
            let open = MenuItem::with_id("open", "画面を開く", true, None);
            let register = MenuItem::with_id("register", "サービスとして登録", false, None);
            let unregister = MenuItem::with_id("unregister", "サービスの登録を解除", false, None);
            let enabled = autostart().and_then(|a| a.is_enabled().ok()).unwrap_or(false);
            let auto = CheckMenuItem::with_id("autostart", "ログオン時に起動", true, enabled, None);
            let quit = MenuItem::with_id("quit", "終了", true, None);
            let menu = Menu::new();
            let line = PredefinedMenuItem::separator;
            menu.append_items(&[&mode, &line(), &open, &register, &unregister, &auto, &line(), &quit]).ok()?;
            // build.rs で埋め込んだトレイ用のアイコン（資源 ID は 2）。画面の倍率に合う大きさを選ぶ
            let side = unsafe { GetSystemMetrics(SM_CXSMICON) }.max(16) as u32;
            let icon = Icon::from_resource(2, Some((side, side))).map_err(|e| tracing::error!("トレイアイコンを読めません: {e}")).ok()?;
            let icon = TrayIconBuilder::new()
                .with_menu(Box::new(menu))
                .with_menu_on_left_click(false)
                .with_tooltip("TsumikiWin")
                .with_icon(icon)
                .build()
                .map_err(|e| tracing::error!("トレイアイコンを作れません: {e}"))
                .ok()?;
            HAS_TRAY.store(true, Ordering::Relaxed);
            Some(Self { _icon: icon, mode, register, unregister, auto })
        }

        pub fn update(&self, mode: &str, can_register: bool, can_unregister: bool) {
            self.mode.set_text(mode);
            self.register.set_enabled(can_register);
            self.unregister.set_enabled(can_unregister);
        }

        pub fn poll(&self) -> Option<Command> {
            while let Ok(e) = TrayIconEvent::receiver().try_recv() {
                if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = e {
                    return Some(Command::Open);
                }
            }
            let e = MenuEvent::receiver().try_recv().ok()?;
            match e.id.0.as_str() {
                "open" => Some(Command::Open),
                "register" => Some(Command::Register),
                "unregister" => Some(Command::Unregister),
                "autostart" => {
                    self.auto.set_checked(toggle_autostart());
                    Some(Command::ToggleAutostart)
                }
                "quit" => Some(Command::Quit),
                _ => None,
            }
        }
    }
}

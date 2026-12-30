//! OS との連携：通知、既定のブラウザー、トレイのアイコン。通知とブラウザーは Windows だけで動く。

use tauri::image::Image;

/// トレイ用のアイコン（大きさごとの PNG を収めた ICO）。
const TRAY_ICO: &[u8] = include_bytes!("../icons/tray.ico");

/// ICO から、1 辺が `side` 以上で最も小さい画像の PNG を取り出す。無ければ最も大きいもの。
fn ico_png(ico: &[u8], side: u32) -> Option<&[u8]> {
    let count = u16::from_le_bytes(ico.get(4..6)?.try_into().ok()?) as usize;
    let entries = ico.get(6..6 + count * 16)?.as_chunks::<16>().0;
    // 幅の 0 は 256 を表す
    let width = |e: &[u8; 16]| if e[0] == 0 { 256 } else { u32::from(e[0]) };
    let entry = entries.iter().filter(|e| width(e) >= side).min_by_key(|e| width(e)).or_else(|| entries.iter().max_by_key(|e| width(e)))?;
    let size = u32::from_le_bytes(entry[8..12].try_into().ok()?) as usize;
    let start = u32::from_le_bytes(entry[12..16].try_into().ok()?) as usize;
    ico.get(start..start.checked_add(size)?)
}

/// 画面の倍率に合う大きさのトレイアイコン（縮小すると字がつぶれるため、大きさごとの絵を使う）。
pub fn tray_icon() -> tauri::Result<Image<'static>> {
    #[cfg(windows)]
    let side = {
        use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXSMICON};
        unsafe { GetSystemMetrics(SM_CXSMICON) }.max(16) as u32
    };
    #[cfg(not(windows))]
    let side = 32;
    Image::from_bytes(ico_png(TRAY_ICO, side).expect("トレイアイコンの形式が正しくありません"))
}

/// Windows の通知を出す。出せなくても動作は続ける。
#[cfg(windows)]
pub fn notify(body: &str) {
    use windows::core::w;
    use windows::Win32::System::Registry::{RegSetKeyValueW, HKEY_CURRENT_USER, REG_SZ};
    /// 通知の送り主として登録する名前。
    const APP_ID: &str = "TsumikiWin";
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
#[cfg(not(windows))]
pub fn notify(body: &str) {
    tracing::info!("通知: {body}");
}

/// 起動できない理由を画面に出し、閉じるまで待つ（トレイも画面もまだ無く、ログだけでは気づけないため）。
#[cfg(windows)]
pub fn error_box(body: &str) {
    use windows::core::{w, HSTRING};
    use windows::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR, MB_OK, MB_SETFOREGROUND};
    unsafe { MessageBoxW(None, &HSTRING::from(body), w!("TsumikiWin"), MB_OK | MB_ICONERROR | MB_SETFOREGROUND) };
}
#[cfg(not(windows))]
pub fn error_box(_: &str) {}

/// OS で既定に設定されたブラウザーで URL を開く。
#[cfg(windows)]
pub fn open_browser(url: &str) -> Result<(), String> {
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
pub fn open_browser(_: &str) -> Result<(), String> {
    Err("Windows 以外では対応していません".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tray_icon_matches_the_requested_size() {
        for (side, want) in [(16, 16), (32, 32)] {
            let image = Image::from_bytes(ico_png(TRAY_ICO, side).unwrap()).unwrap();
            assert_eq!((image.width(), image.height()), (want, want));
        }
        // 用意した中で最も大きいものより大きければ、最も大きいものを使う
        assert!(ico_png(TRAY_ICO, 1000).is_some());
        assert!(ico_png(b"", 16).is_none());
    }
}

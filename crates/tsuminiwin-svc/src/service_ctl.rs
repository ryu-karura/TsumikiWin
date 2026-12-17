//! Windows サービス `TsuminiWinSvc` の状態確認と、画面からの（UAC 昇格つき）登録。

use std::path::PathBuf;
use std::process::Command;
use tsuminiwin_api::{BoxFuture, ServiceControl, ServiceStatus};

pub const SERVICE_NAME: &str = "TsuminiWinSvc";
/// サービスが提供する画面の URL（`install` が証明書を信頼ストアに登録する）。
pub const SERVICE_URL: &str = "https://localhost:47800/";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SvcState {
    pub registered: bool,
    pub running: bool,
}

#[cfg(windows)]
fn no_window(c: &mut Command) -> &mut Command {
    use std::os::windows::process::CommandExt;
    c.creation_flags(0x0800_0000) // CREATE_NO_WINDOW
}
#[cfg(not(windows))]
fn no_window(c: &mut Command) -> &mut Command {
    c
}

/// `sc query` の出力から状態を読む（権限不要。ロケールに依存しないよう、状態名の英字で判定）。
pub fn parse_sc_query(success: bool, stdout: &str) -> SvcState {
    SvcState { registered: success, running: success && stdout.contains("RUNNING") }
}

pub fn query() -> SvcState {
    if !cfg!(windows) {
        return SvcState { registered: false, running: false };
    }
    let mut c = Command::new("sc.exe");
    c.args(["query", SERVICE_NAME]);
    match no_window(&mut c).output() {
        Ok(o) => parse_sc_query(o.status.success(), &String::from_utf8_lossy(&o.stdout)),
        Err(_) => SvcState { registered: false, running: false },
    }
}

/// 同じフォルダの `tsuminiwin-svc.exe`（自分自身がそれなら自分）。
pub fn svc_exe() -> Result<PathBuf, String> {
    let me = std::env::current_exe().map_err(|e| e.to_string())?;
    if me.file_name().map(|n| n.eq_ignore_ascii_case("tsuminiwin-svc.exe") || n == "tsuminiwin-svc").unwrap_or(false) {
        return Ok(me);
    }
    let p = me
        .parent()
        .map(|d| d.join(if cfg!(windows) { "tsuminiwin-svc.exe" } else { "tsuminiwin-svc" }))
        .ok_or("実行ファイルの場所が不明です")?;
    if p.exists() {
        Ok(p)
    } else {
        Err(format!("{} が見つかりません。tsuminiwin.exe と同じフォルダに置いてください", p.display()))
    }
}

/// 管理者権限（UAC）の別ウィンドウで `tsuminiwin-svc <sub> --pause` を実行し、終わるまで待つ。
fn run_elevated(sub: &str) -> Result<(), String> {
    if !cfg!(windows) {
        return Err("サービスの登録・解除は Windows のみ対応しています".into());
    }
    let exe = svc_exe()?;
    let q = |s: &str| s.replace('\'', "''");
    let script = format!("Start-Process -FilePath '{}' -ArgumentList '{sub}','--pause' -Verb RunAs -Wait", q(&exe.to_string_lossy()));
    let mut c = Command::new("powershell.exe");
    c.args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-WindowStyle", "Hidden", "-Command", &script]);
    let st = no_window(&mut c).status().map_err(|e| format!("起動できません: {e}"))?;
    if st.success() {
        Ok(())
    } else {
        Err("管理者権限での実行が許可されませんでした（UAC の確認がキャンセルされた可能性があります）".into())
    }
}

/// サービスを登録して起動する（UAC の確認が出る）。完了後に状態を確認する。
pub fn register_elevated_blocking() -> Result<(), String> {
    run_elevated("install")?;
    let s = query();
    if s.registered && s.running {
        Ok(())
    } else if s.registered {
        Err("サービスは登録されましたが、開始されていません。WSL を更新（wsl --update）して再度お試しください".into())
    } else {
        Err("サービスが登録されていません。表示されたウィンドウのメッセージを確認してください".into())
    }
}

/// サービスを停止して登録解除する（UAC の確認が出る）。
pub fn unregister_elevated_blocking() -> Result<(), String> {
    run_elevated("uninstall")?;
    if query().registered {
        Err("サービスが解除されていません。表示されたウィンドウのメッセージを確認してください".into())
    } else {
        Ok(())
    }
}

/// API に渡すサービス制御。`standalone` は画面アプリの単体モード。
pub struct Control {
    pub standalone: bool,
}

impl ServiceControl for Control {
    fn status(&self) -> ServiceStatus {
        let s = query();
        if self.standalone {
            ServiceStatus { mode: "standalone", registered: s.registered, running: s.running, can_register: cfg!(windows) && !s.registered }
        } else {
            ServiceStatus { mode: "service", registered: true, running: true, can_register: false }
        }
    }
    fn register(&self) -> BoxFuture<'_, Result<(), String>> {
        Box::pin(async { tokio::task::spawn_blocking(register_elevated_blocking).await.map_err(|e| e.to_string())? })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sc_query_parse() {
        let running = "SERVICE_NAME: TsuminiWinSvc\n        STATE              : 4  RUNNING\n";
        let stopped = "SERVICE_NAME: TsuminiWinSvc\n        STATE              : 1  STOPPED\n";
        assert_eq!(parse_sc_query(true, running), SvcState { registered: true, running: true });
        assert_eq!(parse_sc_query(true, stopped), SvcState { registered: true, running: false });
        assert_eq!(parse_sc_query(false, ""), SvcState { registered: false, running: false });
    }
}

//! Windows サービス `TsumikiWinSvc` の状態確認と、画面からの（UAC 昇格つき）登録。

use std::path::PathBuf;
use std::process::Command;
use tsumikiwin_api::{BoxFuture, ServiceControl, ServiceOp, ServiceStatus, StartType};

pub const SERVICE_NAME: &str = "TsumikiWinSvc";
/// サービスが提供する画面の URL（`install` が証明書を信頼ストアに登録する）。
pub const SERVICE_URL: &str = "https://localhost:47800/";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SvcState {
    pub registered: bool,
    pub running: bool,
    /// `sc query` の STATE の番号（1 停止、2 開始中、3 停止中、4 稼働中…）。取れなければ 0
    pub state_code: u32,
}

impl SvcState {
    pub fn state_name(&self) -> &'static str {
        if !self.registered {
            return "not-registered";
        }
        match self.state_code {
            1 => "stopped",
            2 => "start-pending",
            3 => "stop-pending",
            4 => "running",
            _ => "unknown",
        }
    }
}

#[cfg(windows)]
pub(crate) fn no_window(c: &mut Command) -> &mut Command {
    use std::os::windows::process::CommandExt;
    c.creation_flags(0x0800_0000) // CREATE_NO_WINDOW
}
#[cfg(not(windows))]
pub(crate) fn no_window(c: &mut Command) -> &mut Command {
    c
}

/// `sc` の出力で `<項目> : <番号> <名前>` の行の番号（ロケールに依存しないよう番号で判定）。
fn field_code(stdout: &str, key: &str) -> Option<u32> {
    let line = stdout.lines().find(|l| l.trim_start().starts_with(key))?;
    line.split_once(':')?.1.split_whitespace().next()?.parse().ok()
}

/// `sc query` の出力から状態を読む（権限不要）。
pub fn parse_sc_query(success: bool, stdout: &str) -> SvcState {
    let code = if success { field_code(stdout, "STATE").unwrap_or(if stdout.contains("RUNNING") { 4 } else { 0 }) } else { 0 };
    SvcState { registered: success, running: success && code == 4, state_code: code }
}

/// `sc qc` の出力から起動方法を読む（2 = 自動、遅延は `(DELAYED)`、3 = 手動、4 = 無効）。
pub fn parse_sc_qc(stdout: &str) -> Option<StartType> {
    let line = stdout.lines().find(|l| l.trim_start().starts_with("START_TYPE"))?;
    match field_code(stdout, "START_TYPE")? {
        2 if line.contains("DELAYED") => Some(StartType::DelayedAuto),
        2 => Some(StartType::Auto),
        3 => Some(StartType::Manual),
        4 => Some(StartType::Disabled),
        _ => None,
    }
}

fn sc(args: &[&str]) -> Option<(bool, String)> {
    let mut c = Command::new("sc.exe");
    c.args(args);
    no_window(&mut c).output().ok().map(|o| (o.status.success(), String::from_utf8_lossy(&o.stdout).into_owned()))
}

pub fn query() -> SvcState {
    if !cfg!(windows) {
        return SvcState { registered: false, running: false, state_code: 0 };
    }
    match sc(&["query", SERVICE_NAME]) {
        Some((ok, out)) => parse_sc_query(ok, &out),
        None => SvcState { registered: false, running: false, state_code: 0 },
    }
}

/// 起動方法（権限不要）。未登録・取得失敗は `None`。
pub fn query_start_type() -> Option<StartType> {
    if !cfg!(windows) {
        return None;
    }
    let (ok, out) = sc(&["qc", SERVICE_NAME])?;
    if ok {
        parse_sc_qc(&out)
    } else {
        None
    }
}

/// 状態が `want` になるまで待つ（最大 `secs` 秒）。
fn wait_for(secs: u64, want: impl Fn(&SvcState) -> bool) -> SvcState {
    let mut s = query();
    for _ in 0..secs * 2 {
        if want(&s) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(500));
        s = query();
    }
    s
}

/// サービスを停止し、止まるまで待つ（管理者または LocalSystem）。
pub(crate) fn stop_and_wait() -> bool {
    sc(&["stop", SERVICE_NAME]);
    wait_for(60, |s| s.state_code == 1).state_code == 1
}

/// サービスを開始し、稼働するまで待つ（管理者または LocalSystem）。
pub(crate) fn start_and_wait() -> Result<(), String> {
    sc(&["start", SERVICE_NAME]);
    match wait_for(60, |s| s.running) {
        s if s.running => Ok(()),
        s => Err(format!("サービスを開始できません（状態: {}）", s.state_name())),
    }
}

/// 同じフォルダの `tsumikiwin-svc.exe`（自分自身がそれなら自分）。
pub fn svc_exe() -> Result<PathBuf, String> {
    let me = std::env::current_exe().map_err(|e| e.to_string())?;
    if me.file_name().map(|n| n.eq_ignore_ascii_case("tsumikiwin-svc.exe") || n == "tsumikiwin-svc").unwrap_or(false) {
        return Ok(me);
    }
    let p = me
        .parent()
        .map(|d| d.join(if cfg!(windows) { "tsumikiwin-svc.exe" } else { "tsumikiwin-svc" }))
        .ok_or("実行ファイルの場所が不明です")?;
    if p.exists() {
        Ok(p)
    } else {
        Err(format!("{} が見つかりません。tsumikiwin.exe と同じフォルダに置いてください", p.display()))
    }
}

/// 管理者権限（UAC）で `tsumikiwin-svc <args>` を実行し、終わるまで待つ。
/// `visible` のときは結果を読めるよう別ウィンドウに出して Enter 待ちにする（登録・解除）。それ以外は非表示。
pub(crate) fn run_elevated(args: &[&str], visible: bool) -> Result<(), String> {
    if !cfg!(windows) {
        return Err("サービスの操作は Windows のみ対応しています".into());
    }
    let exe = svc_exe()?;
    // 引数は固定の語（サブコマンドと起動方法の値）と更新の展開先だけ。PowerShell の単一引用符で囲む
    let q = |s: &str| s.replace('\'', "''");
    // Start-Process は引数を空白でつなぐだけなので、空白を含むパスは二重引用符でも囲む
    let mut list: Vec<String> =
        args.iter().map(|a| if a.contains(' ') { format!("'\"{}\"'", q(a)) } else { format!("'{}'", q(a)) }).collect();
    if visible {
        list.push("'--pause'".into());
    }
    let script = format!(
        "$p = Start-Process -FilePath '{}' -ArgumentList {} -Verb RunAs -Wait -PassThru{}; exit $p.ExitCode",
        q(&exe.to_string_lossy()),
        list.join(","),
        if visible { "" } else { " -WindowStyle Hidden" }
    );
    let mut c = Command::new("powershell.exe");
    c.args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-WindowStyle", "Hidden", "-Command", &script]);
    let st = no_window(&mut c).status().map_err(|e| format!("起動できません: {e}"))?;
    if st.success() {
        Ok(())
    } else {
        Err("管理者権限での実行が許可されなかったか、失敗しました（UAC の確認がキャンセルされた可能性があります）".into())
    }
}

/// サービスを登録して起動する（UAC の確認が出る）。完了後に状態を確認する。
pub fn register_elevated_blocking() -> Result<(), String> {
    run_elevated(&["install"], true)?;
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
    run_elevated(&["uninstall"], true)?;
    if query().registered {
        Err("サービスが解除されていません。表示されたウィンドウのメッセージを確認してください".into())
    } else {
        Ok(())
    }
}

/// 単体モード（画面アプリ）から UAC で操作する。完了まで待ち、結果の状態を確かめる。
fn control_elevated(op: ServiceOp) -> Result<String, String> {
    match op {
        ServiceOp::Register => {
            register_elevated_blocking().map(|_| "サービスを登録して開始しました。サービスの画面に切り替わります".into())
        }
        ServiceOp::Unregister => unregister_elevated_blocking().map(|_| "サービスの登録を解除しました".into()),
        ServiceOp::Start => {
            run_elevated(&["service-start"], false)?;
            if wait_for(30, |s| s.running).running {
                Ok("サービスを開始しました。サービスの画面に切り替わります".into())
            } else {
                Err("サービスが開始されませんでした。サービスのログ（logs\\app\\tsumikiwin-svc.*.log）を確認してください".into())
            }
        }
        ServiceOp::Stop => {
            run_elevated(&["service-stop"], false)?;
            if wait_for(30, |s| !s.running).running {
                Err("サービスが停止しませんでした。しばらく待ってから状態を確認してください".into())
            } else {
                Ok("サービスを停止しました".into())
            }
        }
        ServiceOp::SetStartType(t) => {
            run_elevated(&["service-start-type", t.arg()], false)?;
            if query_start_type() == Some(t) {
                Ok(format!("起動方法を「{}」にしました", t.label()))
            } else {
                Err("起動方法を変更できませんでした".into())
            }
        }
    }
}

/// サービス自身（LocalSystem）が操作する。停止・解除は応答を返してから別プロセスで行う（自分が止まるため）。
fn control_from_service(op: ServiceOp) -> Result<String, String> {
    match op {
        ServiceOp::SetStartType(t) => {
            crate::setup::set_start_type(t).map_err(|e| format!("{e:#}"))?;
            Ok(format!("起動方法を「{}」にしました", t.label()))
        }
        ServiceOp::Stop | ServiceOp::Unregister => {
            let exe = svc_exe()?;
            let sub = if op == ServiceOp::Stop { "service-stop" } else { "uninstall" };
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_secs(1));
                let mut c = Command::new(exe);
                c.arg(sub);
                if let Err(e) = no_window(&mut c).spawn() {
                    tracing::error!("サービスの{}を開始できません: {e}", if sub == "uninstall" { "登録解除" } else { "停止" });
                }
            });
            Ok(if op == ServiceOp::Stop {
                "サービスを停止します。この画面はまもなく接続できなくなります（画面アプリは単体モードに切り替わります）".into()
            } else {
                "サービスの登録を解除します。この画面はまもなく接続できなくなります（画面アプリは単体モードに切り替わります）".into()
            })
        }
        ServiceOp::Register | ServiceOp::Start => Err("サービスは既に登録・稼働しています".into()),
    }
}

/// API に渡すサービス制御。`standalone` は画面アプリの単体モード。
pub struct Control {
    pub standalone: bool,
}

impl ServiceControl for Control {
    fn status(&self) -> ServiceStatus {
        let s = query();
        let start_type = if s.registered { query_start_type() } else { None };
        ServiceStatus {
            mode: if self.standalone { "standalone" } else { "service" },
            name: SERVICE_NAME,
            registered: s.registered,
            running: s.running,
            state: s.state_name(),
            start_type,
            supported: cfg!(windows),
            can_register: self.standalone && cfg!(windows) && !s.registered,
        }
    }
    fn control(&self, op: ServiceOp) -> BoxFuture<'_, Result<String, String>> {
        let standalone = self.standalone;
        Box::pin(async move {
            tokio::task::spawn_blocking(move || if standalone { control_elevated(op) } else { control_from_service(op) })
                .await
                .map_err(|e| e.to_string())?
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sc_query_parse() {
        let running = "SERVICE_NAME: TsumikiWinSvc\n        STATE              : 4  RUNNING\n";
        let stopped = "SERVICE_NAME: TsumikiWinSvc\n        STATE              : 1  STOPPED\n";
        assert_eq!(parse_sc_query(true, running), SvcState { registered: true, running: true, state_code: 4 });
        assert_eq!(parse_sc_query(true, stopped), SvcState { registered: true, running: false, state_code: 1 });
        assert_eq!(parse_sc_query(true, stopped).state_name(), "stopped");
        assert_eq!(parse_sc_query(true, "        STATE              : 2  START_PENDING\n").state_name(), "start-pending");
        assert_eq!(parse_sc_query(false, ""), SvcState { registered: false, running: false, state_code: 0 });
        assert_eq!(parse_sc_query(false, "").state_name(), "not-registered");
    }

    #[test]
    fn sc_qc_parse() {
        let qc = |t: &str| {
            format!("[SC] QueryServiceConfig SUCCESS\n\nSERVICE_NAME: TsumikiWinSvc\n        TYPE               : 10  WIN32_OWN_PROCESS\n        START_TYPE         : {t}\n        ERROR_CONTROL      : 1   NORMAL\n")
        };
        assert_eq!(parse_sc_qc(&qc("2   AUTO_START  (DELAYED)")), Some(StartType::DelayedAuto));
        assert_eq!(parse_sc_qc(&qc("2   AUTO_START")), Some(StartType::Auto));
        assert_eq!(parse_sc_qc(&qc("3   DEMAND_START")), Some(StartType::Manual));
        assert_eq!(parse_sc_qc(&qc("4   DISABLED")), Some(StartType::Disabled));
        assert_eq!(parse_sc_qc("garbage"), None);
    }
}

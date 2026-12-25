//! `tsumikiwin-svc install` / `uninstall`：単一 EXE だけで導入・撤去できるようにする（旧インストーラーの代替）。
//!
//! 管理者権限（昇格したコマンドプロンプトまたは PowerShell）で実行する。やること：
//! 1. EXE を `%ProgramFiles%\TsumikiWin\` へコピー
//! 2. 保存先（コピー先と同じフォルダ）の `data\` と `logs\` を作り、SYSTEM と Administrators だけに権限を絞る
//! 3. 許可グループ `TsumikiWinUsers` を作り、実行したユーザーを追加
//! 4. イベントログのソースを登録
//! 5. サービス登録（自動・遅延開始、WSL サービスに依存、失敗時は 1 分後に再起動）と起動
//! 6. 初回起動で作られた自己署名証明書を、このコンピューターの信頼ストアへ登録

use anyhow::{bail, Context, Result};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::Duration;

use crate::service_ctl::SERVICE_NAME as SERVICE;
const GROUP: &str = "TsumikiWinUsers";
const EVENT_KEY: &str = r"HKLM\SYSTEM\CurrentControlSet\Services\EventLog\Application\TsumikiWin";

pub(crate) fn program_dir() -> PathBuf {
    PathBuf::from(std::env::var_os("ProgramFiles").unwrap_or_else(|| r"C:\Program Files".into())).join("TsumikiWin")
}

/// 管理者権限で更新するときの作業フォルダ。一般ユーザーは書き込めない場所に置く。
pub(crate) fn elevated_update_dir() -> PathBuf {
    program_dir().with_file_name("TsumikiWin-update")
}

/// 導入後のサービスの保存先（EXE と同じフォルダ。`paths` 参照）。
fn installed_paths() -> crate::paths::Paths {
    crate::paths::Paths::at(program_dir())
}

/// コマンドを実行して成否を返す。出力は表示しない（`quiet`）か、そのまま流す。
fn run(program: &str, args: &[&str], quiet: bool) -> bool {
    let mut c = Command::new(program);
    c.args(args);
    if quiet {
        c.stdout(Stdio::null()).stderr(Stdio::null());
    }
    c.status().map(|s| s.success()).unwrap_or(false)
}

fn step(msg: &str) {
    println!("▶ {msg}");
}

fn is_admin() -> bool {
    // `net session` は管理者権限がないと失敗する
    run("net.exe", &["session"], true)
}

pub(crate) fn require_windows_admin() -> Result<()> {
    if !cfg!(windows) {
        bail!("install / uninstall は Windows 専用です");
    }
    if !is_admin() {
        bail!("管理者権限が必要です。「管理者として実行」したコマンドプロンプトまたは PowerShell から実行してください");
    }
    Ok(())
}

fn stop_and_delete_service() {
    run("sc.exe", &["stop", SERVICE], true);
    // 停止の完了を待つ
    for _ in 0..20 {
        let stopped = Command::new("sc.exe")
            .args(["query", SERVICE])
            .output()
            .map(|o| {
                let t = String::from_utf8_lossy(&o.stdout).to_string();
                t.contains("STOPPED") || !o.status.success()
            })
            .unwrap_or(true);
        if stopped {
            break;
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    run("sc.exe", &["delete", SERVICE], true);
}

pub fn install(pause: bool) -> Result<()> {
    let r = install_inner();
    if let Err(e) = &r {
        eprintln!("\n失敗しました: {e:#}");
    }
    if pause {
        wait_enter();
    }
    r
}

/// 画面アプリから別ウィンドウで実行されたとき、結果を読めるよう Enter まで閉じない。
fn wait_enter() {
    println!("\nEnter キーで閉じます。");
    let mut s = String::new();
    let _ = std::io::stdin().read_line(&mut s);
}

fn install_inner() -> Result<()> {
    require_windows_admin()?;
    let src = std::env::current_exe().context("実行ファイルの場所を取得できません")?;
    let dir = program_dir();
    let dst = dir.join("tsumikiwin-svc.exe");

    step("既存のサービスを停止");
    stop_and_delete_service();
    std::thread::sleep(Duration::from_millis(1000));

    step(&format!("実行ファイルをコピー: {}", dst.display()));
    std::fs::create_dir_all(&dir)?;
    if src != dst {
        std::fs::copy(&src, &dst).with_context(|| format!("コピーに失敗しました: {}", dst.display()))?;
    }
    // 画面アプリ（tsumikiwin.exe）が同じフォルダにあれば一緒に置く
    if let Some(gui) = src.parent().map(|p| p.join("tsumikiwin.exe")).filter(|g| g.exists()) {
        let gdst = dir.join("tsumikiwin.exe");
        if gui != gdst {
            std::fs::copy(&gui, &gdst).with_context(|| format!("コピーに失敗しました: {}", gdst.display()))?;
        }
    }

    // data（DB・証明書の秘密鍵）と logs（ユーザー名を含む）は一般ユーザーから読めないようにする
    let paths = installed_paths();
    paths.create_dirs()?;
    for dir in [paths.data(), paths.logs()] {
        step(&format!("フォルダの権限を設定: {}", dir.display()));
        let d = dir.to_string_lossy().to_string();
        if !run("icacls.exe", &[&d, "/inheritance:r", "/grant:r", "*S-1-5-18:(OI)(CI)F", "*S-1-5-32-544:(OI)(CI)F"], true) {
            bail!("{} の権限設定に失敗しました", dir.display());
        }
    }

    step(&format!("許可グループ {GROUP} を作成（既にあれば何もしない）"));
    run("net.exe", &["localgroup", GROUP, "/add", "/comment:TsumikiWin users"], true);
    if let (Some(dom), Some(user)) = (std::env::var_os("USERDOMAIN"), std::env::var_os("USERNAME")) {
        let account = format!("{}\\{}", dom.to_string_lossy(), user.to_string_lossy());
        if run("net.exe", &["localgroup", GROUP, &account, "/add"], true) {
            println!("  {account} を {GROUP} に追加しました");
        } else {
            println!("  {account} は既に {GROUP} のメンバーか、追加できませんでした");
        }
    }

    step("イベントログのソースを登録");
    run(
        "reg.exe",
        &["add", EVENT_KEY, "/v", "EventMessageFile", "/t", "REG_EXPAND_SZ", "/d", r"%SystemRoot%\System32\EventCreate.exe", "/f"],
        true,
    );
    run("reg.exe", &["add", EVENT_KEY, "/v", "TypesSupported", "/t", "REG_DWORD", "/d", "7", "/f"], true);

    step("サービスを登録");
    let bin = format!("\"{}\" service", dst.display());
    let created = run(
        "sc.exe",
        &["create", SERVICE, "binPath=", &bin, "start=", "delayed-auto", "depend=", "WSLService", "DisplayName=", "TsumikiWin Service"],
        false,
    );
    if !created {
        bail!("サービスの登録に失敗しました");
    }
    run("sc.exe", &["description", SERVICE, "wslc 用 GUI 管理ツール TsumikiWin のサービス"], true);
    run("sc.exe", &["failure", SERVICE, "reset=", "86400", "actions=", "restart/60000/restart/60000//"], true);

    step("サービスを開始");
    if !run("sc.exe", &["start", SERVICE], false) {
        bail!("サービスを開始できません。`wsl --update` で WSL を更新し、再度実行してください");
    }

    step("自己署名証明書を信頼ストアへ登録（初回起動で作られるまで最大 30 秒待つ）");
    let cert = paths.data().join("tls").join("cert.pem");
    for _ in 0..30 {
        if cert.exists() {
            break;
        }
        std::thread::sleep(Duration::from_secs(1));
    }
    if cert.exists() {
        if !run("certutil.exe", &["-addstore", "-f", "Root", &cert.to_string_lossy()], true) {
            println!("  証明書の登録に失敗しました。ブラウザーに警告が出る場合は {} を手動で信頼してください", cert.display());
        }
    } else {
        println!("  証明書がまだ作られていません。サービスのログ（{}）を確認してください", paths.app_logs().display());
    }

    println!("\n完了しました。ブラウザーで https://localhost:47800/ を開き、Windows アカウントでログインしてください。");
    println!("ログインできるのは {GROUP} のメンバー（実行したユーザーは追加済み）です。追加: net localgroup {GROUP} <ユーザー名> /add");
    Ok(())
}

pub fn uninstall(pause: bool) -> Result<()> {
    let r = uninstall_inner();
    if let Err(e) = &r {
        eprintln!("\n失敗しました: {e:#}");
    }
    if pause {
        wait_enter();
    }
    r
}

fn uninstall_inner() -> Result<()> {
    require_windows_admin()?;
    step("サービスを停止して削除");
    stop_and_delete_service();

    step("信頼ストアから TsumikiWin の証明書だけを削除");
    let cert = installed_paths().data().join("tls").join("cert.pem");
    if cert.exists() {
        let ps = format!(
            "$c=New-Object Security.Cryptography.X509Certificates.X509Certificate2('{}'); certutil.exe -delstore Root $c.Thumbprint",
            cert.display()
        );
        run("powershell.exe", &["-NoProfile", "-ExecutionPolicy", "Bypass", "-Command", &ps], true);
    }

    step("イベントログのソースを削除");
    run("reg.exe", &["delete", EVENT_KEY, "/f"], true);

    println!("\n撤去しました。次のものは残してあります（不要なら手動で削除してください）：");
    println!("  実行ファイル・設定・データ・ログ: {}", program_dir().display());
    println!("  許可グループ: {GROUP}（net localgroup {GROUP} /delete）");
    Ok(())
}

/// 起動方法を変える（`sc config`）。管理者または LocalSystem で実行する。
pub fn set_start_type(t: tsumikiwin_api::StartType) -> Result<()> {
    if !cfg!(windows) {
        bail!("サービスの操作は Windows 専用です");
    }
    // 遅延開始は start= auto と delayed-auto の組み合わせで決まるため、値をそのまま渡す
    if !run("sc.exe", &["config", SERVICE, "start=", t.sc_value()], true) {
        bail!("起動方法を変更できませんでした（sc config {SERVICE} start= {}）", t.sc_value());
    }
    Ok(())
}

fn service_start() -> Result<()> {
    require_windows_admin()?;
    step("サービスを開始");
    if !run("sc.exe", &["start", SERVICE], true) {
        bail!("サービスを開始できません。起動方法が「無効」でないか、`wsl --update` で WSL が最新かを確認してください");
    }
    Ok(())
}

fn service_stop() -> Result<()> {
    require_windows_admin()?;
    step("サービスを停止");
    if !run("sc.exe", &["stop", SERVICE], true) {
        bail!("サービスを停止できません。状態を確認してください（sc query {SERVICE}）");
    }
    Ok(())
}

/// `install` / `uninstall` / `service-start` / `service-stop` / `service-start-type <値>` / `update-apply <展開先>` / `update-fetch <版>` なら実行して true。
pub fn dispatch(o: &crate::Options) -> Result<bool> {
    let Some(cmd) = o.command.as_deref() else { return Ok(false) };
    match cmd {
        "install" => install(o.pause).map(|_| true),
        "uninstall" => uninstall(o.pause).map(|_| true),
        "service-start" => service_start().map(|_| true),
        "service-stop" => service_stop().map(|_| true),
        "service-start-type" => {
            require_windows_admin()?;
            let v = o.value.as_deref().unwrap_or("");
            let t = tsumikiwin_api::StartType::parse(v)
                .with_context(|| format!("起動方法が不正です: {v}（delayed-auto / auto / manual / disabled）"))?;
            step(&format!("起動方法を「{}」に変更", t.label()));
            set_start_type(t).map(|_| true)
        }
        "update-apply" => crate::update::apply_staged(std::path::Path::new(o.value.as_deref().unwrap_or(""))).map(|_| true),
        "update-fetch" => crate::update::fetch_and_apply(o.value.as_deref().unwrap_or("")).map(|_| true),
        _ => Ok(false),
    }
}

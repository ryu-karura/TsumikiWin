//! TsumikiWin 自身の更新。GitHub のリリースを確認し、配布 ZIP の EXE に入れ替える（`docs/SPEC.md` 8 章）。
//!
//! - 通信と展開は Windows に付属の `curl.exe` と `tar.exe` を絶対パスで呼ぶ（EXE と同じフォルダや PATH の同名ファイルを実行しない）
//! - ZIP は同じリリースの `SHA256SUMS.txt` と照合する。合わなければ何も変えない
//! - 動いている EXE は上書きできないが改名はできる。元を `<名前>.old` に改名してから新しいファイルを置く。途中で失敗したら戻す
//! - 単体モード：入れ替えてから画面アプリを再起動する。サービスが登録されているか、フォルダに書き込めなければ UAC で昇格する
//! - 昇格した側（`update-fetch`）は、一般ユーザーが差し替えられるファイルを使わず、自分で保護されたフォルダにダウンロードして確かめる
//! - サービス：別プロセス（`update-apply`）が入れ替え、サービスを停止・開始する。開始できなければ元に戻す

use crate::paths::{self, Paths};
use crate::service_ctl::{self, no_window};
use crate::setup;
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tsumikiwin_api::update::{Release, UpdateStatus, Updater};
use tsumikiwin_api::BoxFuture;

const REPO: &str = env!("CARGO_PKG_REPOSITORY");
const CURRENT: &str = env!("CARGO_PKG_VERSION");
const CHANGELOG: &str = include_str!("../../../CHANGELOG.md");

/// 必ず置く EXE。
const EXES: [&str; 2] = ["tsumikiwin.exe", "tsumikiwin-svc.exe"];
/// 前の版のものがあるときだけ入れ替える文書。
const DOCS: [&str; 2] = ["README.txt", "THIRD-PARTY-NOTICES.html"];

/// 自動の確認の間隔。失敗したときは短くする
const CHECK_INTERVAL_SEC: u64 = 24 * 3600;
const RETRY_INTERVAL_SEC: u64 = 3600;

// ---------- リリースの確認 ----------

type Version = (u64, u64, u64);

/// `0.8.0`。`v` や `-rc1` が付くものは読まない。
fn parse_version(s: &str) -> Option<Version> {
    let mut it = s.split('.').map(|p| if p.bytes().all(|b| b.is_ascii_digit()) { p.parse().ok() } else { None });
    let v = (it.next()??, it.next()??, it.next()??);
    it.next().is_none().then_some(v)
}

fn zip_name(version: &str) -> String {
    format!("TsumikiWin-v{version}-windows-x64.zip")
}

#[derive(Deserialize)]
struct GhRelease {
    tag_name: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    body: Option<String>,
    published_at: Option<String>,
    #[serde(default)]
    assets: Vec<GhAsset>,
}
#[derive(Deserialize)]
struct GhAsset {
    name: String,
}

/// GitHub が自動で付ける PR の一覧は、変更履歴が書いてあれば省く。
fn trim_notes(body: &str) -> String {
    let body = body.replace("\r\n", "\n");
    match body.split_once("## What's Changed") {
        Some((own, _)) if !own.trim().is_empty() => own.trim().into(),
        _ => body.trim().into(),
    }
}

/// `current` より新しく、配布物がそろっているリリースを新しい順に返す。
/// 先行版（pre-release）は、0.x を使っている間だけ対象にする。
fn newer_releases(json: &[u8], current: &str) -> Result<Vec<Release>, String> {
    let all: Vec<GhRelease> =
        serde_json::from_slice(json).map_err(|e| format!("GitHub の応答を読み取れません（{e}）。時間をおいて再度お試しください"))?;
    let cur = parse_version(current).ok_or("現在のバージョンを読み取れません")?;
    let mut out: Vec<(Version, Release)> = all
        .into_iter()
        .filter_map(|r| {
            let version = r.tag_name.strip_prefix('v')?.to_string();
            let v = parse_version(&version)?;
            let has = |n: &str| r.assets.iter().any(|a| a.name == n);
            let complete = has(&zip_name(&version)) && has("SHA256SUMS.txt");
            if r.draft || (r.prerelease && cur.0 > 0) || v <= cur || !complete {
                return None;
            }
            let url = format!("{REPO}/releases/tag/v{version}");
            let notes = trim_notes(r.body.as_deref().unwrap_or(""));
            Some((v, Release { version, notes, published_at: r.published_at.unwrap_or_default(), url }))
        })
        .collect();
    out.sort_by_key(|(v, _)| std::cmp::Reverse(*v));
    Ok(out.into_iter().map(|(_, r)| r).collect())
}

// ---------- ダウンロード ----------

/// Windows に付属のコマンド。同名のファイルを実行しないよう絶対パスで呼ぶ。
/// 昇格しても環境変数は利用者が変えられるため、場所は Windows に聞き、curl が信頼する証明書を変える変数は渡さない。
#[cfg(windows)]
fn system_command(name: &str) -> Command {
    let mut buf = [0u16; 260];
    let n = unsafe { windows::Win32::System::SystemInformation::GetSystemDirectoryW(Some(&mut buf)) } as usize;
    let dir = match buf.get(..n) {
        Some(d) if n > 0 => PathBuf::from(String::from_utf16_lossy(d)),
        _ => PathBuf::from(r"C:\Windows\System32"),
    };
    let mut c = Command::new(dir.join(format!("{name}.exe")));
    for k in ["CURL_CA_BUNDLE", "SSL_CERT_FILE", "SSL_CERT_DIR", "CURL_SSL_BACKEND"] {
        c.env_remove(k);
    }
    no_window(&mut c);
    c
}
#[cfg(not(windows))]
fn system_command(name: &str) -> Command {
    Command::new(name)
}

/// HTTPS だけで取得する。`out` があればファイルに書く。
fn download(url: &str, out: Option<&Path>, max_time: u32) -> Result<Vec<u8>, String> {
    let mut c = system_command("curl");
    // --disable（利用者の設定ファイルを読まない）は先頭でないと効かない
    c.args(["--disable", "--fail", "--silent", "--show-error", "--location", "--proto", "=https", "--proto-redir", "=https"]);
    c.args(["--user-agent", "TsumikiWin", "--connect-timeout", "15", "--max-filesize", "300000000", "--max-time", &max_time.to_string()]);
    if let Some(p) = out {
        c.arg("--output").arg(p);
    }
    let o = c.arg(url).output().map_err(|e| format!("curl を起動できません: {e}"))?;
    if !o.status.success() {
        let detail = String::from_utf8_lossy(&o.stderr);
        return Err(format!(
            "GitHub に接続できません。ネットワークを確認して、時間をおいて再度お試しください（{}）",
            detail.trim().lines().last().unwrap_or("詳細不明")
        ));
    }
    Ok(o.stdout)
}

/// `SHA256SUMS.txt`（`<ハッシュ>  <ファイル名>`）から探す。
fn expected_hash(sums: &str, name: &str) -> Option<String> {
    sums.lines().find_map(|l| {
        let (hash, file) = l.trim().trim_start_matches('\u{feff}').split_once(char::is_whitespace)?;
        (file.trim().trim_start_matches('*') == name && hash.len() == 64).then(|| hash.to_ascii_lowercase())
    })
}

fn sha256_hex(data: &[u8]) -> String {
    Sha256::digest(data).iter().map(|b| format!("{b:02x}")).collect()
}

/// ZIP から決まった名前のファイルだけを取り出す。
fn extract(zip: &Path, to: &Path) -> Result<(), String> {
    let mut c = system_command("tar");
    c.arg("-xf").arg(zip).arg("-C").arg(to).args(EXES).args(DOCS);
    let o = c.output().map_err(|e| format!("tar を起動できません: {e}"))?;
    if !o.status.success() {
        return Err(format!("更新のファイルを展開できません: {}", String::from_utf8_lossy(&o.stderr).trim()));
    }
    Ok(())
}

/// ダウンロードして確かめ、`dir` に展開する。
fn stage(version: &str, dir: &Path) -> Result<(), String> {
    if parse_version(version) <= parse_version(CURRENT) {
        return Err(format!("今より新しい版ではありません: {version}"));
    }
    let io = |e: std::io::Error| format!("更新の作業フォルダ（{}）に書き込めません: {e}", dir.display());
    if dir.exists() {
        std::fs::remove_dir_all(dir).map_err(io)?;
    }
    std::fs::create_dir_all(dir).map_err(io)?;
    let name = zip_name(version);
    let base = format!("{REPO}/releases/download/v{version}");
    let sums = download(&format!("{base}/SHA256SUMS.txt"), None, 60)?;
    let want = expected_hash(&String::from_utf8_lossy(&sums), &name).ok_or("リリースの SHA256SUMS.txt に配布物のハッシュがありません")?;
    let zip = dir.join(&name);
    download(&format!("{base}/{name}"), Some(&zip), 900)?;
    if sha256_hex(&std::fs::read(&zip).map_err(io)?) != want {
        return Err("ダウンロードしたファイルのハッシュが一致しません。更新を中止しました。もう一度お試しください".into());
    }
    extract(&zip, dir)
}

// ---------- 入れ替え ----------

/// 入れ替えた 1 ファイル。`old` は元のファイルの退避先（元が無ければ `None`）。
struct Swap {
    dst: PathBuf,
    old: Option<PathBuf>,
}

/// 退避先の名前。前の退避が残っていて消せなければ（まだ動いている）番号を付ける。
/// `keep`（元に戻すときに使う退避）は選ばない。
fn backup_path(dst: &Path, keep: Option<&Path>) -> PathBuf {
    let name = dst.file_name().unwrap_or_default().to_string_lossy();
    let mut n = 0;
    loop {
        let p = dst.with_file_name(if n == 0 { format!("{name}.old") } else { format!("{name}.old{n}") });
        if Some(p.as_path()) != keep && (!p.exists() || std::fs::remove_file(&p).is_ok()) {
            return p;
        }
        n += 1;
    }
}

fn is_backup(name: &str) -> bool {
    EXES.iter()
        .chain(&DOCS)
        .any(|f| name.strip_prefix(f).and_then(|r| r.strip_prefix(".old")).is_some_and(|n| n.bytes().all(|b| b.is_ascii_digit())))
}

/// `dir` で入れ替えるファイル。利用者の別の README.txt などを消さないよう、文書は TsumikiWin のものだけ。
fn targets(from: &Path, dir: &Path) -> Vec<&'static str> {
    let ours =
        |f: &&&str| from.join(f).is_file() && std::fs::read(dir.join(f)).is_ok_and(|b| String::from_utf8_lossy(&b).contains("TsumikiWin"));
    EXES.iter().chain(DOCS.iter().filter(ours)).copied().collect()
}

/// `from` のファイルを各フォルダに置く。1 つでも失敗したら、すべて元に戻してエラーを返す。
fn replace(from: &Path, dirs: &[PathBuf]) -> Result<Vec<Swap>> {
    let files: Vec<(PathBuf, PathBuf)> =
        dirs.iter().flat_map(|d| targets(from, d).into_iter().map(|f| (d.join(f), d.join(format!("{f}.new"))))).collect();
    let discard = || files.iter().for_each(|(_, new)| drop(std::fs::remove_file(new)));
    // 先に全部を同じフォルダへコピーし、容量や権限の問題を入れ替えの前に見つける
    for (dst, new) in &files {
        let src = from.join(dst.file_name().unwrap_or_default());
        if let Err(e) = std::fs::copy(&src, new) {
            discard();
            return Err(e).with_context(|| format!("{} に書き込めません", new.display()));
        }
    }
    let mut done = Vec::new();
    for (dst, new) in &files {
        if let Err(e) = swap(dst, new).map(|s| done.push(s)) {
            rollback(done);
            discard();
            return Err(e).with_context(|| format!("{} を入れ替えられません", dst.display()));
        }
    }
    Ok(done)
}

fn swap(dst: &Path, new: &Path) -> std::io::Result<Swap> {
    let old = dst.exists().then(|| backup_path(dst, None));
    if let Some(old) = &old {
        std::fs::rename(dst, old)?;
    }
    if let Err(e) = std::fs::rename(new, dst) {
        if let Some(old) = &old {
            let _ = std::fs::rename(old, dst);
        }
        return Err(e);
    }
    Ok(Swap { dst: dst.into(), old })
}

fn rollback(done: Vec<Swap>) {
    for s in done.into_iter().rev() {
        // 動いていて消せないこともあるため、消さずに改名する（後で掃除する）
        let r = std::fs::rename(&s.dst, backup_path(&s.dst, s.old.as_deref()))
            .and_then(|_| s.old.map_or(Ok(()), |old| std::fs::rename(old, &s.dst)));
        if let Err(e) = r {
            tracing::error!("{} を元に戻せません: {e}", s.dst.display());
        }
    }
}

/// `tsumikiwin-svc update-apply <展開先>`：サービス自身が、権限を絞ったフォルダに展開したもので入れ替える。
pub fn apply_staged(from: &Path) -> Result<()> {
    with_admin(|me| apply_dirs(from, me))
}

/// `tsumikiwin-svc update-fetch <版>`：UAC で昇格した側で、ダウンロードから入れ替えまで行う。
/// 昇格の前に一般ユーザーの権限で用意したファイルは、同意の後に差し替えられ得るため受け取らない。
pub fn fetch_and_apply(version: &str) -> Result<()> {
    with_admin(|me| {
        let dir = setup::elevated_update_dir();
        let r = stage(version, &dir).map_err(anyhow::Error::msg).and_then(|_| apply_dirs(&dir, me));
        let _ = std::fs::remove_dir_all(&dir);
        r
    })
}

/// 管理者権限を確かめ、ログを用意して実行する。サービスが稼働中なら `f` の中で停止して開始し直す。
fn with_admin(f: impl FnOnce(PathBuf) -> Result<()>) -> Result<()> {
    setup::require_windows_admin()?;
    let me = paths::exe_dir().context("実行ファイルの場所を取得できません")?;
    let root = Paths::at(&me);
    let (cfg, _) = crate::config::Config::load(&root.config());
    let _log = crate::logging::init(&root, &cfg, "tsumikiwin-update", false);
    let r = f(me);
    match &r {
        Ok(()) => tracing::info!("更新しました"),
        Err(e) => tracing::error!("更新に失敗しました: {e:#}"),
    }
    r
}

fn apply_dirs(from: &Path, me: PathBuf) -> Result<()> {
    let svc = service_ctl::query();
    let mut dirs = vec![me];
    let installed = setup::program_dir();
    if svc.registered && !same_dir(&dirs[0], &installed) {
        dirs.push(installed);
    }
    tracing::info!("更新します: {dirs:?}（サービス: {}）", svc.state_name());
    let done = replace(from, &dirs)?;
    if svc.running {
        if let Err(e) = restart_service() {
            rollback(done);
            if let Err(e) = service_ctl::start_and_wait() {
                tracing::error!("元の版のサービスを開始できません: {e}");
            }
            return Err(e.context("元の版に戻しました"));
        }
    }
    Ok(())
}

fn restart_service() -> Result<()> {
    if !service_ctl::stop_and_wait() {
        bail!("サービスを停止できません");
    }
    service_ctl::start_and_wait().map_err(anyhow::Error::msg)
}

fn same_dir(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    }
}

// ---------- API に渡す実装 ----------

/// どこから更新するか。
pub enum Mode {
    /// 画面アプリの単体モード。入れ替えの後、送ると画面アプリが再起動する
    Desktop(Sender<()>),
    /// サービス自身（LocalSystem）
    Service,
    /// 確認だけ（開発用の起動など）
    CheckOnly,
}

/// 確認の結果。再起動しても間隔を守れるよう、ファイルに残す。時刻は UNIX 秒。
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Checked {
    releases: Vec<Release>,
    at: Option<u64>,
    tried: Option<u64>,
}

impl Checked {
    /// 読めなければ未確認として扱う。更新した後は、使っている版以前のものを除く。
    fn load(path: &Path, current: &str) -> Self {
        let mut c: Self = std::fs::read(path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        c.releases.retain(|r| parse_version(&r.version) > parse_version(current));
        c
    }

    fn save(&self, path: &Path) {
        let r = serde_json::to_vec(self).map_err(std::io::Error::from).and_then(|b| std::fs::write(path, b));
        if let Err(e) = r {
            tracing::warn!("更新の確認の結果を {} に保存できません: {e}", path.display());
        }
    }

    /// 自動の確認をする時期か。時計が戻って未来の記録になったものは使わない。
    fn due(&self, now: u64) -> bool {
        let within = |t: Option<u64>, sec: u64| t.is_some_and(|t| t <= now && now - t < sec);
        !within(self.at, CHECK_INTERVAL_SEC) && !within(self.tried, RETRY_INTERVAL_SEC)
    }
}

fn unix_now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

struct Inner {
    mode: Mode,
    paths: Paths,
    checked: Mutex<Checked>,
    error: Mutex<Option<String>>,
    checking: tokio::sync::Mutex<()>,
    applying: Arc<tokio::sync::Mutex<()>>,
}

#[derive(Clone)]
pub struct Update(Arc<Inner>);

impl Update {
    pub fn new(mode: Mode, paths: Paths) -> Self {
        Self(Arc::new(Inner {
            mode,
            checked: Mutex::new(Checked::load(&paths.update_check(), CURRENT)),
            paths,
            error: Default::default(),
            checking: Default::default(),
            applying: Default::default(),
        }))
    }

    /// 前の更新の残り（退避したファイルと作業フォルダ）を消す。
    /// 更新の直後は、別プロセスが元に戻すために使うことがあるため、しばらく待つ。
    pub fn spawn_cleanup(&self) {
        if self.unsupported().is_some() {
            return;
        }
        let me = self.0.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(180)).await;
            let Ok(_guard) = me.applying.clone().try_lock_owned() else { return };
            let _ = std::fs::remove_dir_all(me.paths.update());
            for e in paths::exe_dir().and_then(|d| std::fs::read_dir(d).ok()).into_iter().flatten().flatten() {
                if is_backup(&e.file_name().to_string_lossy()) {
                    let _ = std::fs::remove_file(e.path());
                }
            }
        });
    }

    /// 更新できない理由。
    fn unsupported(&self) -> Option<&'static str> {
        const MANUAL: &str = "この起動方法では更新できません。GitHub のリリースから ZIP をダウンロードしてください";
        if !cfg!(windows) {
            return Some("この環境では更新できません（Windows のみ）");
        }
        match &self.0.mode {
            Mode::Desktop(_) => None,
            // 一般ユーザーが書き込める場所のファイルを LocalSystem で実行しない
            Mode::Service if paths::exe_dir().is_some_and(|d| d == self.0.paths.root) => None,
            Mode::Service | Mode::CheckOnly => Some(MANUAL),
        }
    }

    fn check_blocking(&self) -> Result<(), String> {
        let api = REPO.replacen("https://github.com/", "https://api.github.com/repos/", 1);
        let file = self.0.paths.update_check();
        {
            let mut c = self.0.checked.lock().unwrap();
            c.tried = Some(unix_now());
            c.save(&file);
        }
        let releases = newer_releases(&download(&format!("{api}/releases?per_page=30"), None, 60)?, CURRENT)?;
        tracing::info!("更新を確認しました（現在 {CURRENT}、最新 {}）", releases.first().map_or(CURRENT, |r| &r.version));
        let mut c = self.0.checked.lock().unwrap();
        c.releases = releases;
        c.at = Some(unix_now());
        c.save(&file);
        Ok(())
    }

    fn apply_blocking(&self, version: &str, guard: tokio::sync::OwnedMutexGuard<()>) -> Result<String, String> {
        *self.0.error.lock().unwrap() = None;
        let dir = self.0.paths.update();
        tracing::info!("更新を開始します: {CURRENT} -> {version}");
        match &self.0.mode {
            Mode::Desktop(restart) => {
                let me = paths::exe_dir().ok_or("実行ファイルの場所を取得できません")?;
                let r = if service_ctl::query().registered || !paths::is_writable(&me) {
                    service_ctl::run_elevated(&["update-fetch", version], false)
                        .map_err(|e| format!("{e}。詳細はログ（logs\\app\\tsumikiwin-update.*.log）を確認してください"))
                } else {
                    stage(version, &dir).and_then(|_| replace(&dir, &[me]).map(drop).map_err(|e| format!("{e:#}")))
                };
                let _ = std::fs::remove_dir_all(&dir);
                r?;
                let restart = restart.clone();
                // 応答が画面に届いてから再起動する
                std::thread::spawn(move || {
                    std::thread::sleep(Duration::from_secs(2));
                    let _ = restart.send(());
                    drop(guard);
                });
                Ok(format!("{version} に更新しました。アプリを再起動します"))
            }
            Mode::Service => {
                stage(version, &dir)?;
                let exe = service_ctl::svc_exe()?;
                let me = self.clone();
                std::thread::spawn(move || {
                    std::thread::sleep(Duration::from_secs(1));
                    let mut c = Command::new(exe);
                    c.arg("update-apply").arg(&dir);
                    // うまくいけば、途中でこのサービス自身が止まる
                    if !no_window(&mut c).status().is_ok_and(|s| s.success()) {
                        let e = "更新に失敗しました。ログ（logs\\app\\tsumikiwin-update.*.log）を確認してください";
                        tracing::error!("{e}");
                        *me.0.error.lock().unwrap() = Some(e.into());
                    }
                    drop(guard);
                });
                Ok(format!("{version} に更新しています。サービスを再起動するため、この画面は一度切断されます"))
            }
            Mode::CheckOnly => Err("この起動方法では更新できません".into()),
        }
    }
}

impl Updater for Update {
    fn status(&self) -> UpdateStatus {
        let reason = self.unsupported();
        let c = self.0.checked.lock().unwrap();
        UpdateStatus {
            current: CURRENT.into(),
            releases: c.releases.clone(),
            checked_at: c.at,
            supported: reason.is_none(),
            reason: reason.map(String::from),
            applying: self.0.applying.try_lock().is_err(),
            error: self.0.error.lock().unwrap().clone(),
            changelog: CHANGELOG,
        }
    }

    fn check(&self, force: bool) -> BoxFuture<'_, Result<(), String>> {
        Box::pin(async move {
            let _one = self.0.checking.lock().await;
            let due = self.0.checked.lock().unwrap().due(unix_now());
            if !due && !force {
                return Ok(());
            }
            let me = self.clone();
            tokio::task::spawn_blocking(move || me.check_blocking()).await.map_err(|e| e.to_string())?
        })
    }

    fn apply(&self, version: String) -> BoxFuture<'_, Result<String, String>> {
        Box::pin(async move {
            let guard = self.0.applying.clone().try_lock_owned().map_err(|_| "更新の処理中です。終わるまでお待ちください")?;
            let me = self.clone();
            tokio::task::spawn_blocking(move || me.apply_blocking(&version, guard)).await.map_err(|e| e.to_string())?
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Tmp(PathBuf);
    impl Tmp {
        fn new(name: &str) -> Self {
            let d = std::env::temp_dir().join(format!("tsw-update-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&d);
            std::fs::create_dir_all(&d).unwrap();
            Self(d)
        }
        fn dir(&self, name: &str, files: &[(&str, &str)]) -> PathBuf {
            let d = self.0.join(name);
            std::fs::create_dir_all(&d).unwrap();
            for (f, text) in files {
                std::fs::write(d.join(f), text).unwrap();
            }
            d
        }
    }
    impl Drop for Tmp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    fn read(d: &Path, f: &str) -> String {
        std::fs::read_to_string(d.join(f)).unwrap()
    }

    #[test]
    fn versions() {
        assert_eq!(parse_version("0.10.2"), Some((0, 10, 2)));
        assert!(parse_version("0.10.0") > parse_version("0.9.9"));
        for bad in ["v0.1.0", "0.1", "0.1.0.1", "0.1.0-rc1", "", "+1.0.0", "0..1"] {
            assert_eq!(parse_version(bad), None, "{bad}");
        }
        assert!(parse_version(CURRENT).is_some());
    }

    fn release(tag: &str, pre: bool, draft: bool, assets: bool) -> serde_json::Value {
        let zip = zip_name(tag.trim_start_matches('v'));
        let assets = if assets { serde_json::json!([{ "name": zip }, { "name": "SHA256SUMS.txt" }]) } else { serde_json::json!([]) };
        serde_json::json!({ "tag_name": tag, "prerelease": pre, "draft": draft, "body": "- x", "published_at": "2026-01-01T00:00:00Z", "assets": assets })
    }

    #[test]
    fn only_newer_complete_releases_are_listed() {
        let json = serde_json::json!([
            release("v0.9.0", true, false, true),
            release("v0.10.0", true, false, true),
            release("v0.7.0", true, false, true),
            release("v0.11.0", true, true, true),
            release("v0.12.0", true, false, false),
            release("nightly", true, false, true),
            release("v1.0.0", false, false, true),
        ])
        .to_string();
        let list = |cur: &str| newer_releases(json.as_bytes(), cur).unwrap().into_iter().map(|r| r.version).collect::<Vec<_>>();
        assert_eq!(list("0.7.0"), ["1.0.0", "0.10.0", "0.9.0"]);
        assert!(list("1.0.0").is_empty());
        // 1.0 以降は先行版を勧めない
        let pre = serde_json::json!([release("v1.1.0", true, false, true)]).to_string();
        assert!(newer_releases(pre.as_bytes(), "1.0.0").unwrap().is_empty());
        assert!(newer_releases(b"{}", "0.7.0").is_err());
    }

    #[test]
    fn check_interval_survives_restart() {
        let t = Tmp::new("check");
        let file = t.0.join("update-check.json");
        assert!(Checked::load(&file, "0.7.0").due(0));
        let r = |v: &str| Release { version: v.into(), notes: "n".into(), published_at: "".into(), url: "".into() };
        let now = 1_000_000;
        Checked { releases: vec![r("0.9.0"), r("0.8.0")], at: Some(now), tried: Some(now) }.save(&file);
        // 0.8.0 に更新して起動し直した
        let c = Checked::load(&file, "0.8.0");
        assert_eq!(c.releases, [r("0.9.0")]);
        assert!(!c.due(now) && !c.due(now + 24 * 3600 - 1) && c.due(now + 24 * 3600));
        assert!(c.due(now - 1), "時計が戻ったら確認し直す");
        // 失敗だけのときは 1 時間
        Checked { tried: Some(now), ..Default::default() }.save(&file);
        let c = Checked::load(&file, "0.8.0");
        assert!(!c.due(now + 3599) && c.due(now + 3600));
        std::fs::write(&file, "{broken").unwrap();
        assert!(Checked::load(&file, "0.8.0").due(now));
    }

    #[test]
    fn stage_refuses_old_or_malformed_versions() {
        let t = Tmp::new("stage");
        for v in [CURRENT, "0.0.1", "../x", ""] {
            assert!(stage(v, &t.0.join("s")).is_err());
        }
        assert!(!t.0.join("s").exists());
    }

    #[test]
    fn generated_notes_are_dropped_only_when_changelog_exists() {
        assert_eq!(trim_notes("### 追加\r\n- a\r\n\r\n## What's Changed\r\n* b"), "### 追加\n- a");
        assert!(trim_notes("## What's Changed\n* b").contains("* b"));
    }

    #[test]
    fn hashes() {
        let h = sha256_hex(b"alert(1)");
        assert_eq!(h, "6e11c72f7cf6bc383152dd16ddd5903aba6bb1c99d6b6639a4bb0b838185fa92");
        let sums = format!("{}  a.zip\r\n{}  b.zip\r\n", "0".repeat(64), h.to_uppercase());
        assert_eq!(expected_hash(&sums, "b.zip"), Some(h));
        assert_eq!(expected_hash(&sums, "c.zip"), None);
        assert_eq!(expected_hash("abc  a.zip", "a.zip"), None);
    }

    #[test]
    fn replace_and_rollback() {
        let t = Tmp::new("replace");
        let from = t.dir("from", &[("tsumikiwin.exe", "n1"), ("tsumikiwin-svc.exe", "n2"), ("README.txt", "TsumikiWin new")]);
        let a =
            t.dir("a", &[("tsumikiwin.exe", "o1"), ("tsumikiwin-svc.exe", "o2"), ("README.txt", "TsumikiWin old"), ("config.toml", "c")]);
        // 別のソフトの README.txt は変えない。無かった EXE は置く
        let b = t.dir("b", &[("tsumikiwin-svc.exe", "o2"), ("README.txt", "other")]);
        let done = replace(&from, &[a.clone(), b.clone()]).unwrap();
        assert_eq!((read(&a, "tsumikiwin.exe"), read(&a, "README.txt")), ("n1".into(), "TsumikiWin new".into()));
        assert_eq!((read(&b, "tsumikiwin.exe"), read(&b, "tsumikiwin-svc.exe")), ("n1".into(), "n2".into()));
        assert_eq!((read(&b, "README.txt"), read(&a, "config.toml")), ("other".into(), "c".into()));
        assert_eq!(read(&a, "tsumikiwin.exe.old"), "o1");
        rollback(done);
        assert_eq!((read(&a, "tsumikiwin.exe"), read(&a, "README.txt")), ("o1".into(), "TsumikiWin old".into()));
        assert_eq!(read(&b, "tsumikiwin-svc.exe"), "o2");
        assert!(!b.join("tsumikiwin.exe").exists());
    }

    #[test]
    fn failed_replace_changes_nothing() {
        let t = Tmp::new("fail");
        // svc の EXE が無い
        let from = t.dir("from", &[("tsumikiwin.exe", "n1")]);
        let a = t.dir("a", &[("tsumikiwin.exe", "o1"), ("tsumikiwin-svc.exe", "o2")]);
        assert!(replace(&from, std::slice::from_ref(&a)).is_err());
        assert_eq!((read(&a, "tsumikiwin.exe"), read(&a, "tsumikiwin-svc.exe")), ("o1".into(), "o2".into()));
        assert_eq!(std::fs::read_dir(&a).unwrap().count(), 2);
    }

    #[test]
    fn backup_names() {
        assert!(is_backup("tsumikiwin.exe.old") && is_backup("tsumikiwin-svc.exe.old12") && is_backup("README.txt.old"));
        assert!(!is_backup("tsumikiwin.exe") && !is_backup("tsumikiwin.exe.older") && !is_backup("my.exe.old"));
    }

    #[test]
    fn changelog_has_a_section_for_this_version() {
        assert!(CHANGELOG.lines().any(|l| l.starts_with(&format!("## {CURRENT} "))), "CHANGELOG.md に {CURRENT} の節がありません");
    }

    /// 配布物と同じ作り方の ZIP を Windows の tar.exe で展開し、動いている EXE を入れ替えられること。
    #[cfg(windows)]
    #[test]
    fn extract_and_replace_running_exe() {
        let t = Tmp::new("win dir");
        let pkg = t.dir("pkg", &[("tsumikiwin.exe", "n1"), ("tsumikiwin-svc.exe", "n2"), ("README.txt", "r"), ("LICENSE", "l")]);
        std::fs::write(pkg.join("THIRD-PARTY-NOTICES.html"), "t").unwrap();
        let zip = t.0.join("a.zip");
        let script = format!("Compress-Archive -Path '{}\\*' -DestinationPath '{}'", pkg.display(), zip.display());
        assert!(Command::new("powershell.exe").args(["-NoProfile", "-Command", &script]).status().unwrap().success());
        let from = t.dir("from", &[]);
        extract(&zip, &from).unwrap();
        assert_eq!(read(&from, "tsumikiwin-svc.exe"), "n2");
        assert!(!from.join("LICENSE").exists());

        let app = t.dir("app", &[]);
        let ping = PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join(r"System32\ping.exe");
        std::fs::copy(ping, app.join("tsumikiwin.exe")).unwrap();
        let mut child = Command::new(app.join("tsumikiwin.exe")).args(["-n", "30", "127.0.0.1"]).spawn().unwrap();
        let r = replace(&from, std::slice::from_ref(&app));
        let ok = r.is_ok() && read(&app, "tsumikiwin.exe") == "n1" && child.try_wait().unwrap().is_none();
        let _ = child.kill();
        let _ = child.wait();
        assert!(ok);
    }
}

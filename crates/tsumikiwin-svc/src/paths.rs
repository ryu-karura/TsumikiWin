//! 設定・データ・ログの保存先（`docs/STORAGE.md`）。
//!
//! 保存先のルートは次の順で決める。
//! 1. `--data-dir` の指定
//! 2. 実行ファイル（EXE）と同じフォルダ（書き込めるときだけ）
//! 3. 書き込めなければ、モードごとの退避先（サービス `%ProgramData%\TsumikiWin`、単体 `%LOCALAPPDATA%\TsumikiWin`）
//!
//! ルートの下の配置：
//! ```text
//! <root>\config.toml            設定（無ければ既定値）
//! <root>\data\tsumikiwin.db     共通のデータベース
//! <root>\data\connections\      接続ごとのデータベース
//! <root>\data\tls\              自己署名証明書（サービスのみ）
//! <root>\data\update-check.json 更新の確認の結果
//! <root>\data\update\          更新の作業フォルダ（更新中だけ）
//! <root>\logs\app\              アプリログ（日ごと）
//! <root>\logs\wslc\             wslc コマンドログ（日ごと）
//! ```

use anyhow::{Context, Result};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Paths {
    pub root: PathBuf,
}

impl Paths {
    pub fn at(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }
    pub fn config(&self) -> PathBuf {
        self.root.join("config.toml")
    }
    pub fn data(&self) -> PathBuf {
        self.root.join("data")
    }
    pub fn db(&self) -> PathBuf {
        self.data().join("tsumikiwin.db")
    }
    /// 接続ごとのデータベースを、`<ID>\data.db` に置く
    pub fn connections(&self) -> PathBuf {
        self.data().join("connections")
    }
    /// 更新のダウンロードと展開に使う作業フォルダ（`install` が `data` の権限を絞る）
    pub fn update(&self) -> PathBuf {
        self.data().join("update")
    }
    /// 更新の確認の結果（次の起動でも、確認の間隔と見つけた版を引き継ぐ）
    pub fn update_check(&self) -> PathBuf {
        self.data().join("update-check.json")
    }
    pub fn logs(&self) -> PathBuf {
        self.root.join("logs")
    }
    pub fn app_logs(&self) -> PathBuf {
        self.logs().join("app")
    }
    pub fn wslc_logs(&self) -> PathBuf {
        self.logs().join("wslc")
    }
    /// データとログのフォルダを作る。
    pub fn create_dirs(&self) -> Result<()> {
        for d in [self.data(), self.app_logs(), self.wslc_logs()] {
            std::fs::create_dir_all(&d).with_context(|| format!("{} を作成できません", d.display()))?;
        }
        Ok(())
    }
}

/// 実行ファイルのあるフォルダ。
pub fn exe_dir() -> Option<PathBuf> {
    std::env::current_exe().ok()?.parent().map(Path::to_path_buf)
}

/// 実際にファイルを作って消せるか試す（`Program Files` など読み取り専用の場所を避ける）。
pub fn is_writable(dir: &Path) -> bool {
    if std::fs::create_dir_all(dir).is_err() {
        return false;
    }
    let probe = dir.join(format!(".tsumikiwin-write-test-{}", std::process::id()));
    let ok = std::fs::write(&probe, b"").is_ok();
    let _ = std::fs::remove_file(&probe);
    ok
}

/// 保存先を決める（`--data-dir` > EXE と同じフォルダ > 退避先）。
pub fn resolve(explicit: Option<&Path>, fallback: impl FnOnce() -> PathBuf) -> Paths {
    if let Some(p) = explicit {
        return Paths::at(p);
    }
    match exe_dir() {
        Some(d) if is_writable(&d) => Paths::at(d),
        _ => Paths::at(fallback()),
    }
}

/// サービスの退避先（`%ProgramData%\TsumikiWin`）。
pub fn service_fallback() -> PathBuf {
    match std::env::var_os("ProgramData") {
        Some(p) => PathBuf::from(p).join("TsumikiWin"),
        None => PathBuf::from("./tsumikiwin-data"),
    }
}

/// 単体モード（画面アプリ）の退避先（`%LOCALAPPDATA%\TsumikiWin`）。
pub fn user_fallback() -> PathBuf {
    if let Some(p) = std::env::var_os("LOCALAPPDATA") {
        return PathBuf::from(p).join("TsumikiWin");
    }
    if let Some(p) = std::env::var_os("XDG_DATA_HOME") {
        return PathBuf::from(p).join("tsumikiwin");
    }
    if let Some(h) = std::env::var_os("HOME") {
        return PathBuf::from(h).join(".local/share/tsumikiwin");
    }
    PathBuf::from("./tsumikiwin-data")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_under_root() {
        let p = Paths::at("/r");
        assert_eq!(p.config(), Path::new("/r/config.toml"));
        assert_eq!(p.db(), Path::new("/r/data/tsumikiwin.db"));
        assert_eq!(p.connections(), Path::new("/r/data/connections"));
        assert_eq!(p.update(), Path::new("/r/data/update"));
        assert_eq!(p.app_logs(), Path::new("/r/logs/app"));
        assert_eq!(p.wslc_logs(), Path::new("/r/logs/wslc"));
    }

    #[test]
    fn explicit_wins_and_exe_dir_is_default() {
        assert_eq!(resolve(Some(Path::new("/x")), || unreachable!()).root, Path::new("/x"));
        // テスト実行ファイルのフォルダ（target/…）は書き込める
        assert_eq!(resolve(None, || PathBuf::from("/fallback")).root, exe_dir().unwrap());
    }

    #[test]
    fn temp_dir_is_writable() {
        let d = std::env::temp_dir().join(format!("tsw-paths-{}", std::process::id()));
        assert!(is_writable(&d));
        let _ = std::fs::remove_dir_all(&d);
    }
}

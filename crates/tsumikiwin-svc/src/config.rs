//! `config.toml`（設計書 9.3 節）。不正なら既定値で起動し、警告を返す。

use serde::Deserialize;
use std::path::Path;
use std::time::Duration;

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
#[derive(Default)]
pub struct Config {
    pub server: Server,
    pub wslc: Wslc,
    pub auth: Auth,
    pub log: Log,
    pub autostart: Autostart,
    pub schedule: Schedule,
    pub ssh: Ssh,
    pub unattended: Unattended,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct Server {
    pub bind: String,
    pub allowed_hosts: Vec<String>,
    pub tls_cert: String,
    pub tls_key: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct Wslc {
    pub path: String,
    pub max_parallel_per_user: usize,
    pub list_timeout_sec: u64,
    pub long_job_timeout_min: u64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct Auth {
    /// 廃止（0.10.0 まで）。使わない。書いてあれば警告するためだけに読む
    pub allowed_group: Option<String>,
    /// `interactive` または `batch`
    pub logon_type: String,
    pub idle_timeout_min: u64,
    pub absolute_timeout_hour: u64,
    pub lockout_threshold: u32,
    pub lockout_minutes: u64,
    pub allow_admin_mode: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct Log {
    pub level: String,
    pub retain_days: usize,
}

/// コンテナの自動起動（対象のコンテナは画面の設定でユーザーごとに選ぶ）。
#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct Autostart {
    /// false にすると、サービス起動時・サインイン時・アプリ起動時の自動起動を行わない（設定画面の「今すぐ実行」は使える）
    pub enabled: bool,
    /// 失敗したときの再試行の間隔（秒）。回数は要素数
    pub retry_sec: Vec<u64>,
}
/// スケジュール実行（内容は画面でユーザーごとに登録する）。
#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct Schedule {
    /// false にすると、予定の時刻になっても実行しない（画面の「今すぐ実行」は使える）
    pub enabled: bool,
}
impl Default for Schedule {
    fn default() -> Self {
        Self { enabled: true }
    }
}

/// SSH で接続した先の docker・podman の操作。
#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct Ssh {
    /// false にすると、接続先の登録と接続を受け付けない
    pub enabled: bool,
}
impl Default for Ssh {
    fn default() -> Self {
        Self { enabled: true }
    }
}

/// サインインしていない間の動作（サービスだけ。画面でユーザーごとに有効にする。`docs/RUNTIME.md` 5 章）。
#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct Unattended {
    /// false にすると、誰も有効にできず、有効にした分も動かない
    pub enabled: bool,
}
impl Default for Unattended {
    fn default() -> Self {
        Self { enabled: true }
    }
}

impl Default for Autostart {
    fn default() -> Self {
        Self { enabled: true, retry_sec: vec![10, 30] }
    }
}

impl Default for Server {
    fn default() -> Self {
        Self {
            bind: "127.0.0.1:47800".into(),
            allowed_hosts: vec!["localhost".into(), "127.0.0.1".into()],
            tls_cert: String::new(),
            tls_key: String::new(),
        }
    }
}
impl Default for Wslc {
    fn default() -> Self {
        Self { path: r"C:\Program Files\WSL\wslc.exe".into(), max_parallel_per_user: 4, list_timeout_sec: 30, long_job_timeout_min: 60 }
    }
}
impl Default for Auth {
    fn default() -> Self {
        Self {
            allowed_group: None,
            logon_type: "interactive".into(),
            idle_timeout_min: 30,
            absolute_timeout_hour: 8,
            lockout_threshold: 5,
            lockout_minutes: 15,
            allow_admin_mode: true,
        }
    }
}
impl Default for Log {
    fn default() -> Self {
        Self { level: "info".into(), retain_days: 14 }
    }
}

impl Config {
    /// 読込。ファイルが無ければ既定値。解析失敗は既定値＋警告メッセージ。
    pub fn load(path: &Path) -> (Config, Option<String>) {
        match std::fs::read_to_string(path) {
            Ok(t) => match toml::from_str::<Config>(&t) {
                Ok(c) => match c.validate() {
                    Ok(()) => {
                        let warn = c.auth.allowed_group.is_some().then(|| {
                            format!("{}: auth.allowed_group は廃止したため無視します。グループでログインを制限できません", path.display())
                        });
                        (c, warn)
                    }
                    Err(e) => (Config::default(), Some(format!("{}: {e}。既定値で起動します", path.display()))),
                },
                Err(e) => (Config::default(), Some(format!("{} を解析できません: {e}。既定値で起動します", path.display()))),
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (Config::default(), None),
            Err(e) => (Config::default(), Some(format!("{} を読めません: {e}。既定値で起動します", path.display()))),
        }
    }

    pub fn validate(&self) -> Result<(), String> {
        self.server.bind.parse::<std::net::SocketAddr>().map_err(|e| format!("server.bind が不正です: {e}"))?;
        if !matches!(self.auth.logon_type.as_str(), "interactive" | "batch") {
            return Err("auth.logon_type は interactive か batch です".into());
        }
        // LAN 公開（非ループバック）は正規証明書の指定が必須（S1）
        let addr: std::net::SocketAddr = self.server.bind.parse().unwrap();
        if !addr.ip().is_loopback() && (self.server.tls_cert.is_empty() || self.server.tls_key.is_empty()) {
            return Err("ループバック以外で待ち受けるには server.tls_cert / tls_key（正規証明書）が必要です".into());
        }
        if self.autostart.retry_sec.len() > 10 || self.autostart.retry_sec.iter().any(|&s| s > 600) {
            return Err("autostart.retry_sec は 10 個まで、各 600 秒以下です".into());
        }
        if self.wslc.max_parallel_per_user == 0 {
            return Err("wslc.max_parallel_per_user は 1 以上です".into());
        }
        Ok(())
    }

    pub fn api_config(&self) -> tsumikiwin_api::ApiConfig {
        tsumikiwin_api::ApiConfig {
            allowed_hosts: self.server.allowed_hosts.clone(),
            idle_timeout: Duration::from_secs(self.auth.idle_timeout_min * 60),
            absolute_timeout: Duration::from_secs(self.auth.absolute_timeout_hour * 3600),
            lockout_threshold: self.auth.lockout_threshold,
            lockout_duration: Duration::from_secs(self.auth.lockout_minutes * 60),
            allow_admin_mode: self.auth.allow_admin_mode,
            secure_cookie: true,
            ssh_enabled: self.ssh.enabled,
            unattended_enabled: self.unattended.enabled,
            max_parallel_per_user: self.wslc.max_parallel_per_user,
            stop_timeout_sec: 10,
            autostart_retry: self.autostart.retry_sec.iter().map(|&s| Duration::from_secs(s)).collect(),
            ..Default::default()
        }
    }
}

/// 設定の `wslc.path` が存在しなければ、PATH から `wslc.exe` を探す。見つからなければ元の値のまま。
pub fn resolve_wslc(configured: &str) -> String {
    if Path::new(configured).exists() {
        return configured.to_string();
    }
    if let Some(paths) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&paths) {
            for name in ["wslc.exe", "wslc"] {
                let c = dir.join(name);
                if c.is_file() {
                    return c.to_string_lossy().into_owned();
                }
            }
        }
    }
    configured.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_wslc_keeps_existing_and_falls_back() {
        let exe = std::env::current_exe().unwrap();
        assert_eq!(resolve_wslc(&exe.to_string_lossy()), exe.to_string_lossy());
        // 見つからなければ元の値、PATH に wslc があればそのパス（実機の CI ランナーには入っている）
        let r = resolve_wslc("/nonexistent/zzz-wslc");
        assert!(r == "/nonexistent/zzz-wslc" || Path::new(&r).is_file(), "{r}");
    }

    #[test]
    fn defaults_are_valid() {
        Config::default().validate().unwrap();
    }

    #[test]
    fn partial_toml_uses_defaults() {
        let c: Config = toml::from_str("[auth]\nlockout_threshold = 3\n").unwrap();
        assert_eq!(c.auth.lockout_threshold, 3);
        assert!(c.autostart.enabled);
        let c: Config = toml::from_str("[autostart]\nenabled = false\n").unwrap();
        assert!(!c.autostart.enabled && c.schedule.enabled && c.ssh.enabled);
        let c: Config = toml::from_str("[ssh]\nenabled = false\n").unwrap();
        assert!(!c.api_config().ssh_enabled && c.api_config().unattended_enabled);
        let c: Config = toml::from_str("[unattended]\nenabled = false\n").unwrap();
        assert!(!c.api_config().unattended_enabled);
        let c = Config::default();
        assert_eq!(c.api_config().autostart_retry.len(), 2);
        assert_eq!(c.server.bind, "127.0.0.1:47800");
    }

    #[test]
    fn lan_bind_requires_cert() {
        let mut c = Config::default();
        c.server.bind = "0.0.0.0:47800".into();
        assert!(c.validate().is_err());
        c.server.tls_cert = "a".into();
        c.server.tls_key = "b".into();
        assert!(c.validate().is_ok());
    }

    #[test]
    fn invalid_values_rejected() {
        let mut c = Config::default();
        c.auth.logon_type = "network".into();
        assert!(c.validate().is_err());
    }

    #[test]
    fn removed_allowed_group_is_ignored_with_warning() {
        let d = std::env::temp_dir().join(format!("tsw-cfg-group-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let p = d.join("config.toml");
        std::fs::write(&p, "[auth]\nallowed_group = \"TsumikiWinUsers\"\nlockout_threshold = 3\n").unwrap();
        let (c, w) = Config::load(&p);
        assert!(w.unwrap().contains("allowed_group"));
        assert_eq!(c.auth.lockout_threshold, 3, "ほかの設定は使う");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn broken_file_falls_back_with_warning() {
        let d = std::env::temp_dir().join(format!("tsw-cfg-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let p = d.join("config.toml");
        std::fs::write(&p, "this is not toml [[[").unwrap();
        let (c, w) = Config::load(&p);
        assert!(w.is_some());
        assert_eq!(c.server.bind, "127.0.0.1:47800");
        let (_, w) = Config::load(&d.join("none.toml"));
        assert!(w.is_none());
        let _ = std::fs::remove_dir_all(&d);
    }
}

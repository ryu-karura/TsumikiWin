//! 戻り値（終了コード）判定（設計書 7.4・7.5 節）。

use serde::Serialize;
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorClass {
    /// `E_ACCESSDENIED`
    AccessDenied,
    /// `ERROR_ELEVATION_REQUIRED`
    ElevationRequired,
    /// `WSL_E_LOCAL_SYSTEM_NOT_SUPPORTED`（実装不具合）
    LocalSystem,
    /// `WSLC_E_*_NOT_FOUND`（実機 3.0.5.0 で確認）、docker の `No such …`、podman の [`PODMAN_NOT_FOUND`]（対象が存在しない）
    NotFound,
    /// SSH で接続先につながらない（認証の失敗を含む）
    Connection,
    /// 分類不能（stderr 原文を表示）
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", content = "detail", rename_all = "snake_case")]
pub enum Outcome {
    Success,
    Failure(ErrorClass),
    PartialFailure,
    Cancelled,
    Timeout,
    /// 起動失敗（Win32 エラーコード）
    LaunchError(u32),
}

impl Outcome {
    /// API の `outcome` 文字列（10 章）。
    pub fn as_str(&self) -> &'static str {
        match self {
            Outcome::Success => "success",
            Outcome::Failure(_) => "failure",
            Outcome::PartialFailure => "partial_failure",
            Outcome::Cancelled => "cancelled",
            Outcome::Timeout => "timeout",
            Outcome::LaunchError(_) => "launch_error",
        }
    }
    pub fn is_ok(&self) -> bool {
        matches!(self, Outcome::Success)
    }
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct TargetResult {
    pub id: String,
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CommandResult {
    pub outcome: Outcome,
    pub exit_code: Option<u32>,
    pub stdout: String,
    pub stderr: String,
    pub per_target: Vec<TargetResult>,
    pub elapsed: Duration,
    /// SSH 接続先で実行したときの、接続の結果
    #[serde(skip)]
    pub ssh: Option<crate::SshReport>,
}

/// podman が、対象が無いときに出すエラー（`docs/COMMANDS.md` 4.3 節）。
const PODMAN_NOT_FOUND: [&str; 5] = ["no such container", "no such volume", "no such object", "image not known", "network not found"];

/// stderr の HRESULT 文字列を分類（7.5 節）。
pub fn classify_error(stderr: &str) -> ErrorClass {
    let s = stderr;
    if s.contains("WSL_E_LOCAL_SYSTEM_NOT_SUPPORTED") {
        ErrorClass::LocalSystem
    } else if s.contains("ERROR_ELEVATION_REQUIRED") {
        ErrorClass::ElevationRequired
    } else if s.contains("E_ACCESSDENIED") || s.contains("permission denied while trying to connect to the") {
        ErrorClass::AccessDenied
    } else if s.contains("WSLC_E_") && s.contains("NOT_FOUND") || s.contains("No such ") || PODMAN_NOT_FOUND.iter().any(|m| s.contains(m)) {
        ErrorClass::NotFound
    } else {
        ErrorClass::Unknown
    }
}

/// stderr からエラーコード名（`WSLC_E_*` / `WSL_E_*` / `E_*` / `ERROR_*`）を取り出す。
/// メッセージは OS 言語で翻訳されるため、コード名だけが言語非依存の手掛かりになる。
pub fn extract_error_code(stderr: &str) -> Option<String> {
    stderr
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .find(|w| {
            w.len() > 3
                && w.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
                && (w.starts_with("WSLC_E_") || w.starts_with("WSL_E_") || w.starts_with("E_") || w.starts_with("ERROR_"))
        })
        .map(str::to_string)
}

/// 対象 ID が stdout の行と一致するか。wslc は ID を短縮して返す場合があるため、前方一致（4 文字以上）も許す。
pub(crate) fn matches_target(target: &str, line: &str) -> bool {
    let line = line.trim();
    if line.is_empty() {
        return false;
    }
    line == target || (line.len() >= 4 && target.starts_with(line)) || (target.len() >= 4 && line.starts_with(target))
}

/// 終了コードと出力から結果を判定する。`targets` は一部失敗の突合対象。
pub fn judge(exit_code: u32, targets: &[String], stdout: &str, stderr: &str) -> (Outcome, Vec<TargetResult>) {
    let ok_lines: Vec<&str> = stdout.lines().collect();
    let mut per: Vec<TargetResult> = targets
        .iter()
        .map(|t| TargetResult { id: t.clone(), ok: exit_code == 0 || ok_lines.iter().any(|l| matches_target(t, l)), message: None })
        .collect();
    if exit_code == 0 {
        return (Outcome::Success, per);
    }
    for r in per.iter_mut().filter(|r| !r.ok) {
        r.message = stderr.lines().find(|l| l.contains(&r.id)).map(|l| l.trim().to_string());
    }
    let any_ok = per.iter().any(|r| r.ok);
    let any_ng = per.iter().any(|r| !r.ok);
    // 全 ID が成功扱いなのに exit != 0 は「一部失敗」ではなく通常の失敗として扱う
    if any_ok && any_ng {
        (Outcome::PartialFailure, per)
    } else {
        (Outcome::Failure(classify_error(stderr)), per)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn t(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn exit0_is_success() {
        let (o, per) = judge(0, &t(&["a", "b"]), "a\nb\n", "");
        assert_eq!(o, Outcome::Success);
        assert!(per.iter().all(|r| r.ok));
    }

    #[test]
    fn partial_failure_matches_ids() {
        let (o, per) = judge(1, &t(&["aaaa1111", "bbbb2222", "cccc3333"]), "aaaa1111\ncccc\n", "Error: bbbb2222 not found\n");
        assert_eq!(o, Outcome::PartialFailure);
        assert!(per[0].ok && !per[1].ok && per[2].ok);
        assert_eq!(per[1].message.as_deref(), Some("Error: bbbb2222 not found"));
    }

    #[test]
    fn all_failed() {
        let (o, _) = judge(1, &t(&["a"]), "", "Error code: E_ACCESSDENIED");
        assert_eq!(o, Outcome::Failure(ErrorClass::AccessDenied));
        let (o, per) = judge(1, &[], "", "boom");
        assert_eq!(o, Outcome::Failure(ErrorClass::Unknown));
        assert!(per.is_empty());
    }

    #[test]
    fn real_localized_not_found() {
        let e = "コンテナー 'x' が見つかりません。\nエラー コード: WSLC_E_CONTAINER_NOT_FOUND\n";
        assert_eq!(classify_error(e), ErrorClass::NotFound);
        assert_eq!(extract_error_code(e).as_deref(), Some("WSLC_E_CONTAINER_NOT_FOUND"));
        assert_eq!(extract_error_code("boom"), None);
    }

    #[test]
    fn classify() {
        assert_eq!(classify_error("x ERROR_ELEVATION_REQUIRED"), ErrorClass::ElevationRequired);
        assert_eq!(classify_error("WSL_E_LOCAL_SYSTEM_NOT_SUPPORTED"), ErrorClass::LocalSystem);
        assert_eq!(classify_error("Error response from daemon: No such container: x"), ErrorClass::NotFound);
        for m in [
            "Error: no container with name or ID \"x\" found: no such container",
            "Error: x: image not known",
            "Error: unable to find network with name or ID x: network not found",
        ] {
            assert_eq!(classify_error(m), ErrorClass::NotFound);
        }
        assert_eq!(classify_error("permission denied while trying to connect to the docker API at unix:///x"), ErrorClass::AccessDenied);
        assert_eq!(classify_error("E_UNEXPECTED"), ErrorClass::Unknown);
    }

    #[test]
    fn outcome_strings() {
        assert_eq!(Outcome::PartialFailure.as_str(), "partial_failure");
        assert_eq!(Outcome::LaunchError(2).as_str(), "launch_error");
    }
}

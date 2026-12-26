//! SSH の補助プロセス。仕様は `docs/REMOTE.md` 2 章。
//!
//! 通信は、サーバー自身ではなく **ユーザーのトークンで起動した自分の EXE**（`ssh-client`）の中で行う。サービス（LocalSystem）の中で
//! 行うと、本人が読めない秘密鍵や SYSTEM の `ssh-agent` を使えてしまうため。
//!
//! - 標準入力：最初の 1 行が [`Request`]（JSON）。続きは接続先のコマンドの標準入力。対話端末では `pty` と同じ枠
//! - 標準エラー：最初の 1 行が [`SshReport`]（JSON）。続きは接続先のコマンドの標準エラー
//! - 標準出力と終了コード：接続先のコマンドのもの

mod client;
mod config;
mod known_hosts;

use crate::TerminalSize;
use serde::{Deserialize, Serialize};
use std::io::{self, BufRead};
use std::path::{Path, PathBuf};
use wslc_commands::ssh::{SshExec, SshHost};
use wslc_commands::SecretText;
use zeroize::Zeroizing;

/// SSH の補助プロセスとして起動したことを示す最初の引数。
pub const CLIENT_ARG: &str = "ssh-client";

/// 接続先のコマンドが終わる前に通信が切れたときの、標準エラーの最後の行。
pub(crate) const LOST: &str = "SSH の接続が切れました";

/// SSH の失敗を表す補助プロセスの終了コード。
const FAILED: u32 = 255;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SshFailKind {
    /// 初めてのホスト（`host_key` が付く）
    UnknownHost,
    /// 登録済みのホスト鍵と違う
    HostKeyChanged,
    Auth,
    /// つながらない、設定が使えないなど
    Connect,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostKey {
    /// 鍵の持ち主（踏み台のこともある）
    pub host: String,
    pub kind: String,
    pub fingerprint: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SshFailure {
    pub kind: SshFailKind,
    pub message: String,
    #[serde(default)]
    pub host_key: Option<HostKey>,
}

impl SshFailure {
    fn new(kind: SshFailKind, message: impl Into<String>) -> Self {
        Self { kind, message: message.into(), host_key: None }
    }
}

/// 接続の結果。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SshReport {
    /// 認証まで終わった。`host` は実際につないだホスト名（踏み台を使うときは登録したまま）
    Connected {
        host: String,
    },
    Failed(SshFailure),
}

impl SshReport {
    pub(crate) fn parse(line: &str) -> Option<Self> {
        serde_json::from_str(line.trim_end()).ok()
    }

    /// 標準エラーの先頭から取り出す。失敗なら、その説明を代わりに置く。
    pub(crate) fn take(stderr: &mut String) -> Option<Self> {
        let (first, rest) = stderr.split_once('\n')?;
        let report = Self::parse(first)?;
        *stderr = match &report {
            Self::Connected { .. } => rest.to_string(),
            Self::Failed(f) => f.message.clone(),
        };
        Some(report)
    }
}

/// 補助プロセスへの依頼。
#[derive(Deserialize)]
struct Request {
    host: SshHost,
    secret: Option<SecretText>,
    line: String,
    /// 接続先の端末の大きさ。無ければ端末を割り当てない
    tty: Option<(u16, u16)>,
    /// 標準入力が枠（対話端末）か
    interactive: bool,
    /// 利用者が認めたホスト鍵の指紋
    accept: Option<String>,
    /// 本人のプロファイルフォルダ。無ければ補助プロセスの環境から決める
    home: Option<PathBuf>,
}

/// [`Request`] を作る側。秘密を複製しないように借りる。
#[derive(Serialize)]
struct RequestRef<'a> {
    host: &'a SshHost,
    secret: Option<&'a str>,
    line: &'a str,
    tty: Option<(u16, u16)>,
    interactive: bool,
    accept: Option<&'a str>,
    home: Option<&'a Path>,
}

/// 補助プロセスの標準入力に渡すもの。
pub(crate) fn request(
    host: &SshHost,
    secret: Option<&SecretText>,
    accept: Option<&str>,
    home: Option<&Path>,
    exec: SshExec,
    terminal: Option<TerminalSize>,
) -> Result<Zeroizing<Vec<u8>>, String> {
    let secret = secret.map(SecretText::expose);
    let payload = exec.stdin.as_deref().map_or(&[][..], Vec::as_slice);
    // 途中で広げると、消していない写しがメモリに残る
    let size = 4096 + secret.map_or(0, |s| s.len() * 6) + exec.line.len() * 2 + payload.len();
    let mut out = Zeroizing::new(Vec::with_capacity(size));
    let r = RequestRef {
        host,
        secret,
        line: &exec.line,
        tty: terminal.map(|s| (s.cols, s.rows)).or(exec.tty.then_some((0, 0))),
        interactive: terminal.is_some(),
        accept,
        home,
    };
    serde_json::to_writer(&mut *out, &r).map_err(|e| format!("SSH の依頼を作れません: {e}"))?;
    out.push(b'\n');
    out.extend_from_slice(payload);
    Ok(out)
}

/// 補助プロセスの本体。終了コードを返す。
pub(crate) fn run() -> u32 {
    let mut line = Zeroizing::new(Vec::with_capacity(64 * 1024));
    let request = io::stdin().lock().read_until(b'\n', &mut line).ok().and_then(|_| serde_json::from_slice::<Request>(&line).ok());
    let Some(request) = request else {
        eprintln!("{CLIENT_ARG} は TsumikiWin が内部で使う引数です");
        return 2;
    };
    drop(line);
    match tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build() {
        Ok(rt) => rt.block_on(client::run(request)),
        Err(e) => {
            eprintln!("SSH の処理を始められません: {e}");
            1
        }
    }
}

/// `*` と `?` のワイルドカード。大文字と小文字は区別しない。
fn glob(pattern: &str, text: &str) -> bool {
    fn go(p: &[char], t: &[char]) -> bool {
        match (p.split_first(), t.split_first()) {
            (None, None) => true,
            (Some(('*', rest)), _) => (0..=t.len()).any(|i| go(rest, &t[i..])),
            (Some(('?', p)), Some((_, t))) => go(p, t),
            (Some((a, p)), Some((b, t))) => a == b && go(p, t),
            _ => false,
        }
    }
    // `**` は 1 つと同じ。続けて書かれても組み合わせが増えないようにする
    let mut p: Vec<char> = pattern.to_lowercase().chars().collect();
    p.dedup_by(|a, b| *a == '*' && *b == '*');
    go(&p, &text.to_lowercase().chars().collect::<Vec<_>>())
}

/// `!` の否定を含むパターンの並びに合うか。
fn matches_any<'a>(patterns: impl IntoIterator<Item = &'a str>, text: &str) -> bool {
    let mut hit = false;
    for p in patterns {
        match p.strip_prefix('!') {
            Some(p) if glob(p, text) => return false,
            Some(_) => {}
            None => hit |= glob(p, text),
        }
    }
    hit
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patterns() {
        assert!(glob("*.Example.com", "a.example.com") && glob("192.0.2.?", "192.0.2.7") && glob("*", ""));
        assert!(!glob("*.example.com", "example.com") && !glob("srv", "srv2"));
        assert!(matches_any(["*", "!bad"], "good") && !matches_any(["*", "!bad"], "bad") && !matches_any(["!bad"], "good"));
    }

    #[test]
    fn report_is_taken_from_the_first_line_only() {
        let ok = serde_json::to_string(&SshReport::Connected { host: "h".into() }).unwrap();
        let mut s = format!("{ok}\r\nboom\n");
        assert_eq!(SshReport::take(&mut s), Some(SshReport::Connected { host: "h".into() }));
        assert_eq!(s, "boom\n");
        // 接続先の出力に同じ形があっても、結果とはみなさない
        let mut s = format!("boom\n{ok}\n");
        assert!(SshReport::take(&mut s).is_none() && s.starts_with("boom"));
        let f = SshReport::Failed(SshFailure::new(SshFailKind::Auth, "だめ"));
        let mut s = serde_json::to_string(&f).unwrap() + "\n";
        assert!(SshReport::take(&mut s) == Some(f) && s == "だめ");
    }

    #[test]
    fn request_keeps_the_payload_apart() {
        let exec = SshExec { line: "docker 'x'".into(), stdin: Some(Zeroizing::new(b"a\nb".to_vec())), tty: false };
        let host = SshHost { host: "srv".into(), ..Default::default() };
        let v = request(&host, Some(&SecretText::new("p\"w\n".into())), None, None, exec, None).unwrap();
        let at = v.iter().position(|b| *b == b'\n').unwrap();
        let r: Request = serde_json::from_slice(&v[..at]).unwrap();
        assert_eq!((r.secret.unwrap().expose(), r.line.as_str(), &v[at + 1..]), ("p\"w\n", "docker 'x'", &b"a\nb"[..]));
    }
}

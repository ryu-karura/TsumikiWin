//! 実行するコマンドを決める。この PC なら `wslc`、SSH 接続先なら `ssh`（中で `docker`）。仕様は `docs/REMOTE.md`。

use crate::outcome::ErrorClass;
use crate::{CommandResult, Identity, Outcome};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use wslc_commands::ssh::{askpass_env, SshHost, SshMode, ASKPASS_ENV};
use wslc_commands::{Engine, SecretText, WslcCommand};

/// `ssh` が、自分の失敗（接続・認証）を表す終了コード。
const SSH_FAILED: u32 = 255;

/// SSH の接続先。`Identity` に入れると、そのユーザーの実行がすべて接続先の `docker` になる。
#[derive(Debug, Default)]
pub struct Remote {
    pub host: SshHost,
    /// パスワードかパスフレーズ
    pub secret: Option<SecretText>,
    pub mode: SshMode,
    /// 認証に失敗した。以後は接続しない（失敗を繰り返して、接続先のアカウントがロックされるのを防ぐ）
    rejected: AtomicBool,
}

impl Remote {
    pub fn new(host: SshHost, secret: Option<SecretText>, mode: SshMode) -> Self {
        Self { host, secret, mode, rejected: AtomicBool::new(false) }
    }

    /// `ssh` の標準エラーを見て、認証の失敗を覚える。
    pub(crate) fn note(&self, stderr: &str) {
        if self.mode == SshMode::Run && stderr.lines().any(|l| l.contains("Permission denied (") && l.trim_end().ends_with(").")) {
            self.rejected.store(true, Ordering::SeqCst);
        }
    }

    /// 終了コードから、SSH の失敗を `docker` の失敗と区別する。
    pub(crate) fn judge(&self, r: &mut CommandResult) {
        if r.exit_code == Some(SSH_FAILED) && matches!(r.outcome, Outcome::Failure(_)) && !r.stderr.trim().is_empty() {
            self.note(&r.stderr);
            r.outcome = Outcome::Failure(ErrorClass::Connection);
        }
    }
}

/// 起動するものと、ログに残すもの。
pub(crate) struct Prepared {
    pub path: PathBuf,
    pub exec: WslcCommand,
    pub log: WslcCommand,
}

pub(crate) fn prepare(id: &Identity, wslc: &Path, ssh: &Path, helper: Option<&Path>, cmd: &WslcCommand) -> Result<Prepared, String> {
    let Some(remote) = &id.remote else {
        if cmd.engine != Engine::Wslc {
            return Err("この PC では docker を実行しません".into());
        }
        return Ok(Prepared { path: wslc.into(), exec: cmd.clone(), log: cmd.clone() });
    };
    if remote.rejected.load(Ordering::SeqCst) {
        return Err("SSH の認証に失敗したため、接続を止めています。「接続先」画面で接続し直してください".into());
    }
    let log = cmd.to_docker().map_err(|e| e.to_string())?;
    let (args, stdin) = remote.host.command(&log, remote.mode).map_err(|e| e.to_string())?;
    let secret_env = match &remote.secret {
        Some(s) if remote.mode != SshMode::AcceptKey => {
            let helper = helper.and_then(|p| p.to_str()).ok_or("パスワードを ssh に渡すプログラムが見つかりません")?;
            askpass_env(s, helper)
        }
        _ => vec![],
    };
    Ok(Prepared { path: ssh.into(), exec: WslcCommand { args, stdin, secret_env, ..log.clone() }, log })
}

/// `ssh` に askpass として起動されていれば、答えを標準出力に出してプロセスを終える（戻らない）。
pub(crate) fn answer_if_requested() {
    if let Some(v) = std::env::var_os(ASKPASS_ENV) {
        let v = SecretText::new(v.into_string().unwrap_or_default());
        println!("{}", v.expose());
        std::process::exit(0);
    }
}

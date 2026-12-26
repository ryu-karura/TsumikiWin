//! 実行するコマンドを決める。この PC なら `wslc`、SSH 接続先なら `ssh`（中で `docker` か `podman`）。仕様は `docs/REMOTE.md`。

use crate::outcome::{matches_target, ErrorClass};
use crate::{CommandResult, Identity, Outcome};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use wslc_commands::ssh::{askpass_env, SshHost, SshMode, ASKPASS_ENV};
use wslc_commands::{Engine, SecretText, WslcCommand};

/// `ssh` が、自分の失敗（接続・認証）を表す終了コード。
const SSH_FAILED: u32 = 255;

/// SSH の接続先。`Identity` に入れると、そのユーザーの実行がすべて接続先の `docker` か `podman` になる。
#[derive(Debug, Default)]
pub struct Remote {
    pub host: SshHost,
    /// パスワードかパスフレーズ
    pub secret: Option<SecretText>,
    pub mode: SshMode,
    /// 接続先で実行するコマンド
    pub engine: Engine,
    /// 認証に失敗した。以後は接続しない（失敗を繰り返して、接続先のアカウントがロックされるのを防ぐ）
    rejected: AtomicBool,
}

impl Remote {
    pub fn new(host: SshHost, secret: Option<SecretText>, mode: SshMode, engine: Engine) -> Self {
        Self { host, secret, mode, engine, rejected: AtomicBool::new(false) }
    }

    /// `ssh` の標準エラーを見て、認証の失敗を覚える。
    pub(crate) fn note(&self, stderr: &str) {
        if self.mode == SshMode::Run && stderr.lines().any(|l| l.contains("Permission denied (") && l.trim_end().ends_with(").")) {
            self.rejected.store(true, Ordering::SeqCst);
        }
    }

    /// 終了コードから、SSH の失敗を、接続先のコマンドの失敗と区別する。
    pub(crate) fn judge(&self, cmd: &WslcCommand, r: &mut CommandResult) {
        if r.exit_code == Some(SSH_FAILED) && matches!(r.outcome, Outcome::Failure(_)) && !r.stderr.trim().is_empty() {
            self.note(&r.stderr);
            r.outcome = Outcome::Failure(ErrorClass::Connection);
        }
        if cmd.engine == Engine::Podman && cmd.args.starts_with(&["container".into(), "rm".into()]) {
            check_removed(r);
        }
    }
}

/// podman 4 系は、一括の `rm --force` の対象が 1 つでも無いと、何も消さずに終了コード 0 を返す。消したものは標準出力に出る。
fn check_removed(r: &mut CommandResult) {
    // 1 件だけなら、もう無いということなので成功のままにする
    if r.outcome != Outcome::Success || r.per_target.len() < 2 {
        return;
    }
    for t in r.per_target.iter_mut().filter(|t| !r.stdout.lines().any(|l| matches_target(&t.id, l))) {
        t.ok = false;
        t.message = Some("削除されていないか、既にありません。一覧を更新してから、もう一度実行してください".into());
    }
    let failed = r.per_target.iter().filter(|t| !t.ok).count();
    if failed == r.per_target.len() {
        r.outcome = Outcome::Failure(ErrorClass::NotFound);
        r.stderr.push_str(
            "対象の中に、既に無いコンテナがあるため、podman が 1 件も削除しませんでした。一覧を更新してから、もう一度実行してください\n",
        );
    } else if failed > 0 {
        r.outcome = Outcome::PartialFailure;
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
            return Err(format!("この PC では {} を実行しません", cmd.engine.name()));
        }
        return Ok(Prepared { path: wslc.into(), exec: cmd.clone(), log: cmd.clone() });
    };
    if remote.rejected.load(Ordering::SeqCst) {
        return Err("SSH の認証に失敗したため、接続を止めています。「接続先」画面で接続し直してください".into());
    }
    let log = cmd.to_engine(remote.engine).map_err(|e| e.to_string())?;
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::TargetResult;

    fn removed(ids: &[&str], stdout: &str) -> CommandResult {
        let per_target = ids.iter().map(|i| TargetResult { id: i.to_string(), ok: true, message: None }).collect();
        let mut r = CommandResult {
            outcome: Outcome::Success,
            exit_code: Some(0),
            stdout: stdout.into(),
            stderr: String::new(),
            per_target,
            elapsed: Default::default(),
        };
        check_removed(&mut r);
        r
    }

    #[test]
    fn silent_podman_removal_is_not_a_success() {
        assert_eq!(removed(&["aaaa", "bbbb"], "bbbb\naaaa\n").outcome, Outcome::Success);
        assert_eq!(removed(&["aaaa"], "").outcome, Outcome::Success);
        let r = removed(&["aaaa", "bbbb"], "");
        assert!(r.outcome == Outcome::Failure(ErrorClass::NotFound) && !r.stderr.is_empty());
        let r = removed(&["aaaa", "bbbb"], "aaaa\n");
        assert!(r.outcome == Outcome::PartialFailure && r.per_target[0].ok && !r.per_target[1].ok);
    }
}

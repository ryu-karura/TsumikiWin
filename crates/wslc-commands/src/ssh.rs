//! SSH の接続先と、そこで実行する `docker`・`podman` の 1 行。仕様は `docs/REMOTE.md`。
//!
//! SSH が接続先に渡せるのは 1 本の文字列だけで、接続先のログインシェルが解釈する。文字列にするのはこのファイルだけで行い、
//! すべての引数を [`quote`] で引用する。

use crate::{check_file_path, CommandError, CommandKind, Engine, WslcCommand};
use zeroize::Zeroizing;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SshAuth {
    /// `ssh-agent` か、パスフレーズの無い鍵
    #[default]
    Key,
    Passphrase,
    Password,
}

/// SSH の接続先。空の項目は `~/.ssh/config` と既定の値で決める。
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct SshHost {
    pub host: String,
    pub user: String,
    pub port: Option<u16>,
    /// 秘密鍵（この PC の絶対パス）
    pub key_path: String,
    pub auth: SshAuth,
}

/// 接続先で実行するもの。
pub struct SshExec {
    /// 接続先のログインシェルに渡す 1 行
    pub line: String,
    pub stdin: Stdin,
    /// 端末を割り当てる（ログ・イベントと対話端末）。切断すると、接続先のコマンドに SIGHUP が届いて終わる
    pub tty: bool,
}

/// 標準入力に渡すもの（秘密を含み得る）。
type Stdin = Option<Zeroizing<Vec<u8>>>;

fn check_word(field: &'static str, v: &str) -> Result<(), CommandError> {
    if v.starts_with('-') || v.len() > 255 || !v.chars().all(|c| c.is_alphanumeric() || "_.-:%\\@+".contains(c)) {
        return Err(CommandError::Invalid { field, value: v.into() });
    }
    Ok(())
}

impl SshHost {
    pub fn check(&self) -> Result<(), CommandError> {
        if self.host.is_empty() {
            return Err(CommandError::Empty { field: "ホスト" });
        }
        check_word("ホスト", &self.host)?;
        // ユーザーは別の欄に入れる
        if self.host.contains(['@', '\\']) {
            return Err(CommandError::Invalid {
                field: "ホスト（ユーザーは別の欄に入れてください）", value: self.host.clone()
            });
        }
        check_word("ユーザー", &self.user)?;
        if self.port == Some(0) {
            return Err(CommandError::Invalid { field: "SSH のポート", value: "0".into() });
        }
        if self.key_path.is_empty() {
            return Ok(());
        }
        check_file_path("秘密鍵", &self.key_path)
    }

    /// 画面とログでの表示（`user@host:port`。既定のものは省く）。
    pub fn label(&self) -> String {
        let user = if self.user.is_empty() { String::new() } else { format!("{}@", self.user) };
        let port = self.port.filter(|p| *p != 22).map(|p| format!(":{p}")).unwrap_or_default();
        format!("{user}{}{port}", self.host)
    }

    /// `docker`・`podman` のコマンド（[`WslcCommand::to_engine`]）を、接続先で実行する形にする。
    pub fn exec(&self, cmd: &WslcCommand) -> Result<SshExec, CommandError> {
        self.check()?;
        let (line, stdin) = remote_line(cmd)?;
        Ok(SshExec { line, stdin, tty: matches!(cmd.kind, CommandKind::Stream | CommandKind::Interactive) })
    }
}

/// シェルの 1 引数にする。`'` と `\` は引用の外に出す（`fish` は `'…'` の中の `\` も特別に扱うため）。
fn quote(s: &str) -> String {
    let mut out = String::from("'");
    for c in s.chars() {
        match c {
            '\'' | '\\' => {
                out.push_str("'\\");
                out.push(c);
                out.push('\'');
            }
            _ => out.push(c),
        }
    }
    out.push('\'');
    out
}

/// 接続先で実行する 1 行と、標準入力。
fn remote_line(cmd: &WslcCommand) -> Result<(String, Stdin), CommandError> {
    if cmd.engine == Engine::Wslc {
        return Err(CommandError::Unsupported("wslc".into()));
    }
    let name = cmd.engine.name();
    let mut args = String::new();
    for a in &cmd.args {
        let a = a.to_str().ok_or_else(|| CommandError::Invalid { field: "引数", value: a.to_string_lossy().into_owned() })?;
        args.push(' ');
        args.push_str(&quote(a));
    }
    // docker は 23.0 より前の版で BuildKit が既定ではない
    let buildkit = cmd.engine == Engine::Docker && matches!(cmd.kind, CommandKind::Job { build: true });
    if cmd.secret_env.is_empty() {
        let env = if buildkit { "env DOCKER_BUILDKIT=1 " } else { "" };
        return Ok((format!("{env}{name}{args}"), cmd.stdin.clone()));
    }
    // 秘密の値は引数にせず、標準入力で渡した代入文を `/bin/sh` に読ませる
    let script = format!("eval \"$(cat)\"; {}exec {name} \"$@\"", if buildkit { "export DOCKER_BUILDKIT=1; " } else { "" });
    let mut text = Zeroizing::new(Vec::with_capacity(cmd.secret_env.iter().map(|(k, v)| k.len() + v.expose().len() * 4 + 16).sum()));
    for (k, v) in &cmd.secret_env {
        text.extend_from_slice(format!("export {k}=").as_bytes());
        let quoted = Zeroizing::new(quote(v.expose()));
        text.extend_from_slice(quoted.as_bytes());
        text.push(b'\n');
    }
    Ok((format!("/bin/sh -c {} {name}{args}", quote(&script)), Some(text)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate as c;

    fn host() -> SshHost {
        SshHost { host: "srv".into(), user: "me".into(), port: Some(2222), ..Default::default() }
    }

    #[test]
    fn arguments_are_quoted_into_one_line() {
        let run = |cmd: WslcCommand| host().exec(&cmd.to_engine(Engine::Docker).unwrap()).unwrap();
        let e = run(c::container_list(true));
        assert_eq!((e.line.as_str(), e.tty), ("docker 'container' 'list' '--format' '{{json .}}' '--no-trunc' '--all'", false));
        assert!(run(c::container_logs("web", true, 5, true).unwrap()).tty);
        assert!(host().exec(&c::version()).is_err());
    }

    #[test]
    fn bad_hosts_are_rejected() {
        let bad = |f: fn(&mut SshHost)| {
            let mut h = host();
            f(&mut h);
            assert!(h.check().is_err(), "{h:?}");
        };
        bad(|h| h.host = "-oProxyCommand=calc".into());
        bad(|h| h.host = "a b".into());
        bad(|h| h.host = "root@srv".into());
        bad(|h| h.host = String::new());
        bad(|h| h.user = "-l".into());
        bad(|h| h.user = "a;b".into());
        bad(|h| h.key_path = "id_rsa".into());
        assert!(SshHost { key_path: r"C:\Users\me\.ssh\id_ed25519".into(), ..host() }.check().is_ok());
        assert_eq!(host().label(), "me@srv:2222");
    }

    #[test]
    fn secret_values_go_to_stdin_only() {
        let spec: c::BuildSpec =
            serde_json::from_str(r#"{"context":"/src","secrets":[{"id":"a","type":"value","value":"hi'mi\\tsu"}]}"#).unwrap();
        let SshExec { line, stdin, .. } = host().exec(&c::image_build(&spec).unwrap().to_engine(Engine::Podman).unwrap()).unwrap();
        assert!(line.contains("exec podman ") && !line.contains("BUILDKIT") && !line.contains("tsu'"), "{line}");
        assert_eq!(std::str::from_utf8(&stdin.unwrap()).unwrap(), "export TSW_SECRET_0='hi'\\''mi'\\\\'tsu'\n");
    }

    /// 実際のシェルで、引数が 1 つも崩れずに届くことを確かめる。
    #[cfg(unix)]
    #[test]
    fn shell_receives_the_same_arguments() {
        let nasty =
            ["a b", "'", "\\", "\\'", "$(id)", "`id`", "a;b&c|d", "\"x\"", "*", "~", "!!", "{{json .}}", "", "日本", "-n", "a\nb", "%s\\n"];
        let line: String = nasty.iter().map(|x| format!(" {}", quote(x))).collect();
        for sh in ["sh", "bash", "zsh", "fish"] {
            let Ok(o) = std::process::Command::new(sh).args(["-c", &format!("printf '%s\\0'{line}")]).output() else { continue };
            let got: Vec<String> = String::from_utf8(o.stdout).unwrap().split_terminator('\0').map(String::from).collect();
            assert_eq!(got, nasty, "{sh}");
        }
    }
}

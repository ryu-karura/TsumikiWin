//! SSH 接続先で `docker`・`podman` を実行するための `ssh` の引数。仕様は `docs/REMOTE.md`。
//!
//! SSH が接続先に渡せるのは 1 本の文字列だけで、接続先のログインシェルが解釈する。文字列にするのはこのファイルだけで行い、
//! すべての引数を [`quote`] で引用する。

use crate::{check_file_path, CommandError, CommandKind, Engine, SecretText, WslcCommand};
use std::ffi::OsString;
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

/// SSH の接続先。空の項目は `~/.ssh/config` と `ssh` の既定に任せる。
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

/// 接続の目的。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SshMode {
    #[default]
    Run,
    /// 接続の確認。ホスト鍵の指紋を標準エラーに出す
    Probe,
    /// 初めてのホストの鍵を `known_hosts` に加える。認証はしない
    AcceptKey,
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
        // `ssh` はホストの欄の `user@host` も受け付けるが、ユーザーの欄と食い違うと表示と実際がずれる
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
        // `-i` の値の `%` は `ssh` が置き換える
        if self.key_path.contains(['%', '"']) {
            return Err(CommandError::Invalid { field: "秘密鍵", value: self.key_path.clone() });
        }
        check_file_path("秘密鍵", &self.key_path)
    }

    /// 画面とログでの表示（`user@host:port`。既定のものは省く）。
    pub fn label(&self) -> String {
        let user = if self.user.is_empty() { String::new() } else { format!("{}@", self.user) };
        let port = self.port.filter(|p| *p != 22).map(|p| format!(":{p}")).unwrap_or_default();
        format!("{user}{}{port}", self.host)
    }

    /// `docker`・`podman` のコマンド（[`WslcCommand::to_engine`]）を、接続先で実行する `ssh` の引数と標準入力にする。
    pub fn command(&self, cmd: &WslcCommand, mode: SshMode) -> Result<(Vec<OsString>, Stdin), CommandError> {
        self.check()?;
        let (line, stdin) = remote_line(cmd)?;
        // ログ・イベントと対話端末は端末を割り当てる。切断すると接続先のコマンドに SIGHUP が届いて終わる
        let tty = mode == SshMode::Run && matches!(cmd.kind, CommandKind::Stream | CommandKind::Interactive);
        let mut a: Vec<OsString> = [if tty { "-tt" } else { "-T" }, "-a", "-x"].map(OsString::from).into();
        let mut opt = |v: &str| a.extend(["-o".into(), OsString::from(v)]);
        for o in [
            "ConnectTimeout=10",
            "ServerAliveInterval=15",
            "ServerAliveCountMax=3",
            // `~/.ssh/config` に書いてあっても使わない（操作のたびに動き、ポートの転送は 2 本目から失敗する）
            "ClearAllForwardings=yes",
            "PermitLocalCommand=no",
            "RemoteCommand=none",
        ] {
            opt(o);
        }
        opt(if mode == SshMode::AcceptKey { "StrictHostKeyChecking=accept-new" } else { "StrictHostKeyChecking=yes" });
        if mode == SshMode::AcceptKey {
            opt("PreferredAuthentications=none");
            opt("BatchMode=yes");
        } else {
            match self.auth {
                SshAuth::Key => opt("BatchMode=yes"),
                SshAuth::Passphrase => opt("PreferredAuthentications=publickey"),
                SshAuth::Password => {
                    opt("PreferredAuthentications=password,keyboard-interactive");
                    opt("PubkeyAuthentication=no");
                }
            }
        }
        if self.auth != SshAuth::Key {
            opt("NumberOfPasswordPrompts=1");
            // 入力した値を踏み台に渡さない
            opt("ProxyJump=none");
            opt("ProxyCommand=none");
        }
        if !self.key_path.is_empty() && self.auth != SshAuth::Password {
            opt("IdentitiesOnly=yes");
            a.extend(["-i".into(), OsString::from(&self.key_path)]);
        }
        match mode {
            SshMode::Run => a.extend(["-o".into(), "LogLevel=ERROR".into()]),
            SshMode::Probe | SshMode::AcceptKey => a.push("-v".into()),
        }
        if !self.user.is_empty() {
            a.extend(["-l".into(), OsString::from(&self.user)]);
        }
        if let Some(p) = self.port {
            a.extend(["-p".into(), p.to_string().into()]);
        }
        a.extend(["--".into(), OsString::from(&self.host), line.into()]);
        Ok((a, stdin))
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

/// パスワード・パスフレーズを渡す環境変数。askpass として起動された自分の EXE が読む。
pub const ASKPASS_ENV: &str = "TSW_SSH_ANSWER";

/// `ssh` に askpass を使わせる環境変数。`helper` は、[`ASKPASS_ENV`] の値を標準出力に出すプログラム。
pub fn askpass_env(secret: &SecretText, helper: &str) -> Vec<(String, SecretText)> {
    [("SSH_ASKPASS", helper), ("SSH_ASKPASS_REQUIRE", "force"), ("DISPLAY", "tsumikiwin")]
        .map(|(k, v)| (k.to_string(), SecretText::new(v.to_string())))
        .into_iter()
        .chain([(ASKPASS_ENV.to_string(), secret.clone())])
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate as c;

    fn host() -> SshHost {
        SshHost { host: "srv".into(), user: "me".into(), port: Some(2222), ..Default::default() }
    }
    fn args(h: &SshHost, cmd: &WslcCommand, mode: SshMode) -> Vec<String> {
        h.command(&cmd.to_engine(Engine::Docker).unwrap(), mode).unwrap().0.into_iter().map(|a| a.into_string().unwrap()).collect()
    }

    #[test]
    fn destination_is_after_the_options() {
        let a = args(&host(), &c::container_list(true), SshMode::Run);
        assert_eq!(&a[a.len() - 7..a.len() - 1], ["-l", "me", "-p", "2222", "--", "srv"]);
        assert_eq!(a.last().unwrap(), "docker 'container' 'list' '--format' '{{json .}}' '--no-trunc' '--all'");
        assert!(a.contains(&"StrictHostKeyChecking=yes".to_string()) && a.contains(&"BatchMode=yes".to_string()));
        assert_eq!(a[0], "-T");
        assert_eq!(args(&host(), &c::container_logs("web", true, 5, true).unwrap(), SshMode::Run)[0], "-tt");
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
        bad(|h| h.key_path = r"C:\%h\id".into());
        assert!(SshHost { key_path: r"C:\Users\me\.ssh\id_ed25519".into(), ..host() }.check().is_ok());
        assert_eq!(host().label(), "me@srv:2222");
    }

    #[test]
    fn password_is_not_sent_before_the_key_is_accepted_nor_to_a_jump_host() {
        let h = SshHost { auth: SshAuth::Password, ..host() };
        let a = args(&h, &c::version(), SshMode::AcceptKey);
        assert!(a.contains(&"PreferredAuthentications=none".to_string()) && !a.iter().any(|x| x.contains("password")));
        let a = args(&h, &c::version(), SshMode::Probe);
        assert!(a.contains(&"StrictHostKeyChecking=yes".to_string()) && a.contains(&"ProxyJump=none".to_string()));
    }

    #[test]
    fn secret_values_go_to_stdin_only() {
        let spec: c::BuildSpec =
            serde_json::from_str(r#"{"context":"/src","secrets":[{"id":"a","type":"value","value":"hi'mi\\tsu"}]}"#).unwrap();
        let (a, stdin) = host().command(&c::image_build(&spec).unwrap().to_engine(Engine::Podman).unwrap(), SshMode::Run).unwrap();
        let line = a.last().unwrap().to_str().unwrap();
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

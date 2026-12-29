//! `~/.ssh/config` の読み取り。使う項目は `docs/REMOTE.md` 2.1 節。

use super::{glob, matches_any};
use std::path::{Path, PathBuf};
use wslc_commands::ssh::{SshAuth, SshHost};

/// `Include` の深さの上限（OpenSSH と同じ）。
const MAX_DEPTH: usize = 16;

/// 接続に使う値。
#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct Settings {
    pub host: String,
    pub port: u16,
    pub user: String,
    /// 試す秘密鍵
    pub keys: Vec<PathBuf>,
    /// 秘密鍵が指定されたもので、無ければ失敗にする
    pub key_required: bool,
    /// `ssh-agent` の鍵のうち、`keys` と同じものだけを使う
    pub identities_only: bool,
    /// `IdentityAgent`（パス、`SSH_AUTH_SOCK`、`none`）
    pub agent: Option<String>,
    /// ホスト鍵を加えるファイル（先頭）と、調べるファイル
    pub known_hosts: Vec<PathBuf>,
    /// 経由する順の踏み台
    pub jump: Vec<SshHost>,
}

/// ファイルに書かれた値。先に出たものを優先する。
#[derive(Debug, Default)]
struct Raw {
    host_name: Option<String>,
    user: Option<String>,
    port: Option<u16>,
    identity_files: Vec<String>,
    identities_only: Option<bool>,
    identity_agent: Option<String>,
    known_hosts: Option<Vec<String>>,
    proxy_jump: Option<String>,
    proxy_command: Option<String>,
}

/// 1 行を、小文字にした項目名と値に分ける。`"…"` の中の空白は区切らない。
fn words(line: &str) -> Option<(String, Vec<String>)> {
    let line = line.trim();
    if line.is_empty() || line.starts_with('#') {
        return None;
    }
    let end = line.find(|c: char| c.is_whitespace() || c == '=').unwrap_or(line.len());
    let rest = line[end..].trim_start();
    let rest = rest.strip_prefix('=').unwrap_or(rest);
    let (mut out, mut word, mut quoted, mut started) = (vec![], String::new(), false, false);
    for c in rest.chars() {
        match c {
            '"' => (quoted, started) = (!quoted, true),
            c if c.is_whitespace() && !quoted => {
                if started {
                    out.push(std::mem::take(&mut word));
                }
                started = false;
            }
            '#' if !started => break,
            c => {
                word.push(c);
                started = true;
            }
        }
    }
    if started {
        out.push(word);
    }
    Some((line[..end].to_lowercase(), out))
}

struct Reader<'a> {
    /// 登録したホスト名（`Host` と比べる）
    name: &'a str,
    home: &'a Path,
    raw: Raw,
}

impl Reader<'_> {
    /// `dir` は、相対パスの `Include` の基準。
    fn file(&mut self, path: &Path, dir: &Path, enclosing: bool, depth: usize) -> Result<(), String> {
        let text = match std::fs::read(path) {
            Ok(b) => String::from_utf8_lossy(&b).into_owned(),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(format!("{} を読めません: {e}", path.display())),
        };
        let mut active = enclosing;
        for line in text.trim_start_matches('\u{feff}').lines() {
            let Some((key, args)) = words(line) else { continue };
            match key.as_str() {
                "host" => active = enclosing && matches_any(args.iter().map(String::as_str), self.name),
                "match" => active = enclosing && args.len() == 1 && args[0].eq_ignore_ascii_case("all"),
                _ if !active => {}
                "include" if depth < MAX_DEPTH => {
                    for a in &args {
                        for f in include(&self.path(a, dir)) {
                            self.file(&f, dir, true, depth + 1)?;
                        }
                    }
                }
                _ => self.option(&key, args)?,
            }
        }
        Ok(())
    }

    fn option(&mut self, key: &str, args: Vec<String>) -> Result<(), String> {
        let Some(first) = args.first().cloned() else { return Ok(()) };
        let r = &mut self.raw;
        match key {
            "hostname" => _ = r.host_name.get_or_insert(first),
            "user" => _ = r.user.get_or_insert(first),
            "port" => {
                let p = first.parse().ok().filter(|p| *p != 0).ok_or(format!("~/.ssh/config の Port が正しくありません: {first}"))?;
                r.port.get_or_insert(p);
            }
            "identityfile" => r.identity_files.push(first),
            "identitiesonly" => _ = r.identities_only.get_or_insert(first.eq_ignore_ascii_case("yes")),
            "identityagent" => _ = r.identity_agent.get_or_insert(first),
            "userknownhostsfile" => _ = r.known_hosts.get_or_insert(args),
            // OpenSSH と同じく、先に書いた方だけが効く
            "proxyjump" if r.proxy_command.is_none() => _ = r.proxy_jump.get_or_insert(first),
            "proxycommand" if r.proxy_jump.is_none() => _ = r.proxy_command.get_or_insert(first),
            _ => {}
        }
        Ok(())
    }

    fn path(&self, value: &str, dir: &Path) -> PathBuf {
        tilde(value, self.home).unwrap_or_else(|| dir.join(value))
    }
}

/// `~` と `~/…` をプロファイルフォルダにする。
fn tilde(value: &str, home: &Path) -> Option<PathBuf> {
    let rest = value.strip_prefix('~')?;
    let rest = rest.strip_prefix(['/', '\\']).or(rest.is_empty().then_some(""))?;
    Some(home.join(rest))
}

/// `Include` のファイル。ワイルドカードはファイル名だけに使える。
fn include(path: &Path) -> Vec<PathBuf> {
    let Some(name) = path.file_name().and_then(|n| n.to_str()).filter(|n| n.contains(['*', '?'])) else { return vec![path.into()] };
    let entries = path.parent().and_then(|d| std::fs::read_dir(d).ok()).into_iter().flatten().flatten();
    let mut v: Vec<PathBuf> = entries.filter(|e| e.file_name().to_str().is_some_and(|n| glob(name, n))).map(|e| e.path()).collect();
    v.sort();
    v
}

/// PC 全体の設定のフォルダ。
fn system_dir() -> PathBuf {
    if cfg!(windows) {
        PathBuf::from(std::env::var_os("ProgramData").unwrap_or_else(|| r"C:\ProgramData".into())).join("ssh")
    } else {
        "/etc/ssh".into()
    }
}

fn local_user() -> String {
    ["USERNAME", "USER", "LOGNAME"].iter().find_map(|n| std::env::var(n).ok().filter(|v| !v.is_empty())).unwrap_or_default()
}

/// `%` の置き換え。知らないものはそのまま残す。
fn expand(value: &str, tokens: &[(char, &str)]) -> String {
    let (mut out, mut it) = (String::new(), value.chars());
    while let Some(c) = it.next() {
        if c != '%' {
            out.push(c);
            continue;
        }
        match it.next() {
            Some(t) => match tokens.iter().find(|(k, _)| *k == t) {
                Some((_, v)) => out.push_str(v),
                None if t == '%' => out.push('%'),
                None => out.extend(['%', t]),
            },
            None => out.push('%'),
        }
    }
    out
}

/// `user@host:port`・`ssh://…`・`[IPv6]:port` を読む。
fn jump_host(v: &str) -> Result<SshHost, String> {
    let bad = || format!("~/.ssh/config の ProxyJump を読み取れません: {v}");
    let s = v.trim().strip_prefix("ssh://").unwrap_or(v.trim()).trim_end_matches('/');
    let (user, rest) = s.rsplit_once('@').unwrap_or(("", s));
    let (host, port) = match rest.strip_prefix('[').and_then(|r| r.split_once(']')) {
        Some((h, p)) => (h, p.strip_prefix(':')),
        None if rest.matches(':').count() == 1 => rest.split_once(':').map(|(h, p)| (h, Some(p))).unwrap(),
        None => (rest, None),
    };
    let port = port.map(|p| p.parse().map_err(|_| bad())).transpose()?;
    let h = SshHost { host: host.into(), user: user.into(), port, ..Default::default() };
    h.check().map_err(|_| bad())?;
    Ok(h)
}

/// 登録の値、`~/.ssh/config`、PC 全体の設定、既定の順に決める。
pub(super) fn resolve(h: &SshHost, home: &Path) -> Result<Settings, String> {
    let (user_dir, system) = (home.join(".ssh"), system_dir());
    let mut r = Reader { name: &h.host, home, raw: Raw::default() };
    r.file(&user_dir.join("config"), &user_dir, true, 0)?;
    r.file(&system.join("ssh_config"), &system, true, 0)?;
    let raw = r.raw;

    let host = raw.host_name.map_or(h.host.clone(), |v| expand(&v, &[('h', &h.host)])).to_lowercase();
    let port = h.port.or(raw.port).unwrap_or(22);
    let local = local_user();
    let user = Some(h.user.clone()).filter(|u| !u.is_empty()).or(raw.user).unwrap_or_else(|| local.clone());
    if user.is_empty() {
        return Err("接続先のユーザーが分かりません。登録の「ユーザー」に入れてください".into());
    }
    let (port_text, home_text) = (port.to_string(), home.to_string_lossy());
    let tokens = [('h', host.as_str()), ('n', &h.host), ('p', &port_text), ('r', &user), ('u', &local), ('d', &home_text)];
    let file = |v: &str| {
        let v = expand(v, &tokens);
        tilde(&v, home).unwrap_or_else(|| home.join(v))
    };

    let configured: Vec<PathBuf> = raw.identity_files.iter().filter(|f| !f.eq_ignore_ascii_case("none")).map(|f| file(f)).collect();
    let given = !h.key_path.is_empty() && h.auth != SshAuth::Password;
    let keys = if given {
        vec![PathBuf::from(&h.key_path)]
    } else if raw.identity_files.is_empty() {
        ["id_ed25519", "id_ecdsa", "id_rsa"].map(|n| user_dir.join(n)).into()
    } else {
        configured
    };
    let mut known_hosts: Vec<PathBuf> = match raw.known_hosts {
        Some(v) => v.iter().filter(|f| !f.eq_ignore_ascii_case("none")).map(|f| file(f)).collect(),
        None => ["known_hosts", "known_hosts2"].map(|n| user_dir.join(n)).into(),
    };
    if known_hosts.is_empty() {
        known_hosts.push(user_dir.join("known_hosts"));
    }
    known_hosts.push(system.join("ssh_known_hosts"));

    let set = |v: Option<String>| v.filter(|v| !v.eq_ignore_ascii_case("none"));
    // 入力した値を踏み台に渡さないよう、秘密を使う認証では直接つなぐ
    let direct = h.auth != SshAuth::Key;
    if set(raw.proxy_command).is_some() && !direct {
        return Err("~/.ssh/config の ProxyCommand には対応していません。ProxyJump に書き換えてください".into());
    }
    let jump = match set(raw.proxy_jump) {
        Some(v) if !direct => v.split(',').map(jump_host).collect::<Result<_, _>>()?,
        _ => vec![],
    };
    let agent = raw.identity_agent.map(|v| if v == "SSH_AUTH_SOCK" || v == "none" { v } else { file(&v).to_string_lossy().into_owned() });
    Ok(Settings {
        host,
        port,
        user,
        keys,
        key_required: given,
        identities_only: given || raw.identities_only.unwrap_or(false),
        agent,
        known_hosts,
        jump,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(test: &str, config: &str, extra: &[(&str, &str)]) -> PathBuf {
        let home = std::env::temp_dir().join(format!("tsw-ssh-config-{test}-{}", std::process::id()));
        std::fs::create_dir_all(home.join(".ssh/conf.d")).unwrap();
        std::fs::write(home.join(".ssh/config"), config).unwrap();
        for (name, text) in extra {
            std::fs::write(home.join(".ssh").join(name), text).unwrap();
        }
        home
    }
    fn host(name: &str) -> SshHost {
        SshHost { host: name.into(), ..Default::default() }
    }

    #[test]
    fn first_value_wins_and_the_registration_comes_first() {
        let home = at(
            "first",
            "# c\nInclude conf.d/*.conf\nHost dev !devil\n  HostName %h.Example.com\n  Port=2200\n  User \"a b\"\n  IdentityFile \"~/my keys/%r\"\n\
             Match host dev\n  User never\nHost *\n  User other\n  Port 9\n  IdentityFile /k\n",
            &[("conf.d/a.conf", "Host dev\n  UserKnownHostsFile ~/kh\n")],
        );
        let s = resolve(&host("dev"), &home).unwrap();
        assert_eq!((s.host.as_str(), s.port, s.user.as_str()), ("dev.example.com", 2200, "a b"));
        // Windows では、`/k` に設定のあるドライブの名前が付く
        let k = Path::new("/k");
        assert_eq!(s.keys, [home.join("my keys/a b"), home.join(k)]);
        assert_eq!((&s.known_hosts[0], s.identities_only, s.key_required), (&home.join("kh"), false, false));
        let h = SshHost { user: "me".into(), port: Some(22), key_path: "/key".into(), ..host("dev") };
        let s = resolve(&h, &home).unwrap();
        assert_eq!((s.port, s.user.as_str(), s.keys, s.identities_only), (22, "me", vec!["/key".into()], true));
        let s = resolve(&host("srv"), &home).unwrap();
        assert_eq!((s.host.as_str(), s.port, s.user.as_str(), &s.known_hosts[0]), ("srv", 9, "other", &home.join(".ssh/known_hosts")));
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn jump_hosts_are_not_used_with_typed_secrets() {
        let home = at(
            "jump",
            "Host a\n ProxyJump u@j1:2222,[::1]:23\nHost b\n ProxyCommand nc %h\nHost c\n ProxyJump none\nHost *\n User me\n",
            &[],
        );
        let j = resolve(&host("a"), &home).unwrap().jump;
        assert_eq!(j[0], SshHost { user: "u".into(), port: Some(2222), ..host("j1") });
        assert_eq!(j[1], SshHost { port: Some(23), ..host("::1") });
        assert!(resolve(&host("b"), &home).unwrap_err().contains("ProxyJump"));
        assert!(resolve(&host("c"), &home).unwrap().jump.is_empty());
        for name in ["a", "b"] {
            assert!(resolve(&SshHost { auth: SshAuth::Password, ..host(name) }, &home).unwrap().jump.is_empty());
        }
        std::fs::remove_dir_all(home).unwrap();
    }
}

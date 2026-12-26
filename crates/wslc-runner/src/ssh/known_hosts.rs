//! `known_hosts` の照合と追加。

use super::matches_any;
use russh::keys::ssh_key::known_hosts::{Entry, HostPatterns, Marker};
use russh::keys::PublicKey;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

#[derive(Debug, PartialEq)]
pub(super) enum Verdict {
    Known,
    Unknown,
    /// 登録済みの鍵と違う
    Changed,
    Revoked,
}

/// 1 つのホストの登録済みの鍵。
#[derive(Debug)]
pub(super) struct Known {
    keys: Vec<PublicKey>,
    revoked: Vec<PublicKey>,
}

/// `known_hosts` での名前。
fn name(host: &str, port: u16) -> String {
    if port == 22 {
        host.into()
    } else {
        format!("[{host}]:{port}")
    }
}

fn matches(p: &HostPatterns, name: &str) -> bool {
    match p {
        HostPatterns::Patterns(v) => matches_any(v.iter().map(String::as_str), name),
        HostPatterns::HashedName { salt, hash } => {
            let key = ring::hmac::Key::new(ring::hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY, salt);
            ring::hmac::verify(&key, name.as_bytes(), hash).is_ok()
        }
    }
}

impl Known {
    /// 読めないファイルがあれば失敗にする（無いものとして扱うと、登録済みのホストを初めてとみなしてしまう）。
    pub fn load(files: &[PathBuf], host: &str, port: u16) -> Result<Self, String> {
        let name = name(host, port);
        let mut k = Known { keys: vec![], revoked: vec![] };
        for f in files {
            let text = match std::fs::read(f) {
                Ok(b) => b,
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(e) => return Err(format!("{} を読めません: {e}", f.display())),
            };
            for line in String::from_utf8_lossy(&text).lines().filter(|l| !l.trim_start().starts_with('#')) {
                // 扱えない種類の鍵の行は飛ばす
                let Ok(e) = line.parse::<Entry>() else { continue };
                if !matches(e.host_patterns(), &name) {
                    continue;
                }
                match e.marker() {
                    None => k.keys.push(e.into()),
                    Some(Marker::Revoked) => k.revoked.push(e.into()),
                    Some(Marker::CertAuthority) => {}
                }
            }
        }
        Ok(k)
    }

    /// 登録済みの鍵と同じ種類か（サーバーに求める順番に使う）。
    pub fn has_kind_of(&self, a: &russh::keys::Algorithm) -> bool {
        self.keys.iter().any(|k| {
            let b = k.algorithm();
            b == *a || (b.is_rsa() && a.clone().is_rsa())
        })
    }

    pub fn check(&self, key: &PublicKey) -> Verdict {
        let same = |k: &PublicKey| k.key_data() == key.key_data();
        if self.revoked.iter().any(same) {
            Verdict::Revoked
        } else if self.keys.iter().any(same) {
            Verdict::Known
        } else if self.keys.is_empty() {
            Verdict::Unknown
        } else {
            Verdict::Changed
        }
    }
}

/// 鍵を加える。
pub(super) fn add(file: &Path, host: &str, port: u16, key: &PublicKey) -> Result<(), String> {
    let write = || -> io::Result<()> {
        if let Some(d) = file.parent() {
            std::fs::create_dir_all(d)?;
        }
        let ends_with_newline = std::fs::read(file).map_or(true, |b| b.last().is_none_or(|c| *c == b'\n'));
        let key = PublicKey::from(key.key_data().clone()).to_openssh().map_err(io::Error::other)?;
        let mut o = std::fs::OpenOptions::new();
        o.append(true).create(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
        let line = format!("{}{} {}\n", if ends_with_newline { "" } else { "\n" }, name(host, port), key.trim_end());
        o.open(file)?.write_all(line.as_bytes())
    };
    write().map_err(|e| format!("ホスト鍵を {} に登録できません: {e}", file.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: &str = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIJdD7y3aLq454yWBdwLWbieU1ebz9/cu7/QEXn9OIeZJ";
    const B: &str = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIA6rWI3G1sz07DnfFlrouTcysQlj2P+jpNSOEWD9OJ3X";
    const HASHED: &str = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAILIG2T/B0l0gaqj3puu510tu9N1OkQ4znY3LYuEm5zCF";

    fn key(s: &str) -> PublicKey {
        PublicKey::from_openssh(s).unwrap()
    }

    #[test]
    fn keys_are_checked_and_added() {
        let dir = std::env::temp_dir().join(format!("tsw-known-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let f = dir.join("known_hosts");
        let check = |host: &str, port, k: &str| Known::load(std::slice::from_ref(&f), host, port).unwrap().check(&key(k));
        assert_eq!(check("srv", 22, A), Verdict::Unknown);
        add(&f, "srv", 2222, &key(A)).unwrap();
        assert_eq!(
            (check("srv", 2222, A), check("srv", 2222, B), check("srv", 22, A)),
            (Verdict::Known, Verdict::Changed, Verdict::Unknown)
        );
        let text = format!(
            "#srv {A}\n@cert-authority * {B}\nsrv,*.example\t{A} c\n@revoked * {B}\nbroken\n\
             |1|O33ESRMWPVkMYIwJ1Uw+n877jTo=|nuuC5vEqXlEZ/8BXQR7m619W6Ak= {HASHED}"
        );
        std::fs::write(&f, text).unwrap();
        assert_eq!((check("srv", 22, A), check("a.example", 22, A), check("x", 22, A)), (Verdict::Known, Verdict::Known, Verdict::Unknown));
        assert_eq!((check("srv", 22, B), check("x", 22, B)), (Verdict::Revoked, Verdict::Revoked));
        assert_eq!((check("example.com", 22, HASHED), check("example.com", 22, A)), (Verdict::Known, Verdict::Changed));
        // 最後の行に改行が無くても、行がつながらない
        add(&f, "new", 22, &key(A)).unwrap();
        assert_eq!((check("new", 22, A), check("example.com", 22, HASHED)), (Verdict::Known, Verdict::Known));
        std::fs::remove_dir_all(dir).unwrap();
    }
}

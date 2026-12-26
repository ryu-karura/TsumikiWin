//! 結合テスト用の偽 ssh。最後の引数を、ログインシェルの代わりの `sh` で実行する。接続先の `docker`・`podman` は `fake-wslc`（Linux・macOS のみ）。
//!
//! 動作はホスト名で決める（環境変数に依存しない）。
//! - `podman…`：`docker` が無く `podman` だけがある。`oldpodman…`：その podman が古い。`both…`：両方ある。ほかは `docker` だけ
//! - `noauth…`：認証に失敗する。`nodocker…`：どちらも無い。`noperm…`：`docker` を使う権限が無い
//! - `new…`：初めてのホスト。`accept-new` で接続すると覚える（一時フォルダの `tsw-fake-ssh-<ホスト>`）
//! - `changed…`：登録済みの鍵と違う
//! - パスワードかパスフレーズの認証では、`SSH_ASKPASS` を実行し、答えが `right` のときだけつながる

#[cfg(not(unix))]
fn main() {
    eprintln!("fake-ssh は Linux と macOS だけで使えます");
    std::process::exit(255);
}

#[cfg(unix)]
fn main() {
    use std::process::Command;

    let args: Vec<String> = std::env::args().skip(1).collect();
    let end = args.iter().position(|a| a == "--").expect("-- がありません");
    let (opts, [_, host, line]) = args.split_at(end) else { panic!("ホストとコマンドが要ります: {args:?}") };
    let has = |o: &str| opts.iter().any(|a| a == o);
    let fail = |m: &str| -> ! {
        eprintln!("{m}");
        std::process::exit(255)
    };
    if has("-v") {
        eprintln!("debug1: Connecting to {host}.example [192.0.2.1] port 22.");
        eprintln!("debug1: Server host key: ssh-ed25519 SHA256:fakefingerprint");
    }
    if host.starts_with("changed") {
        eprintln!("@    WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED!     @");
        fail("Host key verification failed.");
    }
    let known = std::env::temp_dir().join(format!("tsw-fake-ssh-{host}"));
    if has("StrictHostKeyChecking=accept-new") {
        std::fs::write(&known, "").unwrap();
    } else if host.starts_with("new") && !known.exists() {
        eprintln!("No ED25519 host key is known for {host} and you have requested strict checking.");
        fail("Host key verification failed.");
    }
    let denied = format!("me@{host}: Permission denied (publickey,password).");
    if host.starts_with("noauth") || has("PreferredAuthentications=none") {
        fail(&denied);
    }
    if !has("BatchMode=yes") {
        let helper = std::env::var_os("SSH_ASKPASS").expect("SSH_ASKPASS");
        let o = Command::new(helper).arg(format!("me@{host}'s password: ")).output().unwrap();
        if o.stdout != b"right\n" {
            fail(&denied);
        }
    }
    if host.starts_with("noperm") && line.starts_with("docker") {
        println!("{{\"Client\":{{\"Version\":\"29.0.0\"}},\"Server\":null}}");
        eprintln!("permission denied while trying to connect to the docker API at unix:///var/run/docker.sock");
        std::process::exit(1);
    }
    let exe = std::env::current_exe().unwrap();
    let (dir, names): (_, &[&str]) = match host {
        h if h.starts_with("podman") => ("fake-ssh-podman", &["podman"]),
        h if h.starts_with("oldpodman") => ("fake-ssh-oldpodman", &["podman"]),
        h if h.starts_with("both") => ("fake-ssh-both", &["docker", "podman"]),
        _ => ("fake-ssh-bin", &["docker"]),
    };
    let bin = exe.with_file_name(dir);
    // テストするコンピューターに本物の docker・podman があっても見つけないように、要るコマンドだけを置く
    let mut path = std::ffi::OsString::from("/nonexistent");
    if !host.starts_with("nodocker") {
        std::fs::create_dir_all(&bin).unwrap();
        for n in names {
            let _ = std::os::unix::fs::symlink(exe.with_file_name("fake-wslc"), bin.join(n));
        }
        for n in ["cat", "env"] {
            let real = ["/usr/bin", "/bin"].map(|d| std::path::Path::new(d).join(n)).into_iter().find(|p| p.exists()).unwrap();
            let _ = std::os::unix::fs::symlink(real, bin.join(n));
        }
        path = bin.into();
    }
    let mut c = Command::new("/bin/sh");
    // 実物と同じく、手元の環境変数は接続先に届かない
    c.args(["-c", line]).env_clear().env("PATH", path);
    if host.starts_with("oldpodman") {
        c.env("FAKE_PODMAN_VERSION", "3.4.4");
    }
    std::process::exit(c.status().unwrap().code().unwrap_or(1));
}

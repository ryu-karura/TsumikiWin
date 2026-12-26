//! 結合テスト用の偽の SSH サーバー。届いた 1 行を、ログインシェルの代わりの `sh` で実行する。接続先の `docker`・`podman` は
//! `fake-wslc`（Linux・macOS のみ）。
//!
//! 動作ごとに別のポートで待ち受け、`~/.ssh/config` の `Host` 名（[`NAMES`]）で選ぶ。
//! - `podman`：`docker` が無く `podman` だけがある。`oldpodman`：その podman が古い。`both`：両方ある。ほかは `docker` だけ
//! - `noauth`：認証に失敗する。`nodocker`：どちらも無い。`noperm`：`docker` を使う権限が無い
//! - `new`：初めてのホスト。`changed`：登録済みの鍵と違う。`kbd`：keyboard-interactive だけを受け付ける
//! - `jump`：`srv` を踏み台にして `podman` につなぐ。パスワードは `right` だけが正しい

use russh::keys::ssh_key::rand_core::UnwrapErr;
use russh::keys::{Algorithm, PrivateKey};
use russh::server::{self, Auth, ChannelOpenHandle, Msg, Response, Session, VerifiedPublicKey};
use russh::{Channel, ChannelId, ChannelMsg, MethodKind, MethodSet, Pty};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const NAMES: [&str; 10] = ["srv", "podman", "oldpodman", "both", "noauth", "nodocker", "noperm", "new", "changed", "kbd"];

/// サーバーを始めて、接続に使うプロファイルフォルダ（`.ssh` を含む）を返す。プロセスが終わるまで動く。
pub fn start(fake_wslc: &'static str) -> PathBuf {
    static HOME: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    HOME.get_or_init(|| {
        let home = std::env::temp_dir().join(format!("tsw-fake-sshd-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(home.join(".ssh")).unwrap();
        let new_key = || PrivateKey::random(&mut UnwrapErr(getrandom()), Algorithm::Ed25519).unwrap();
        let key = new_key();
        let mut config = String::from("IdentityAgent none\n");
        let mut known = String::new();
        let mut listeners = vec![];
        for name in NAMES {
            let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            l.set_nonblocking(true).unwrap();
            let port = l.local_addr().unwrap().port();
            config += &format!("Host {name}\n  HostName 127.0.0.1\n  Port {port}\n");
            let registered = if name == "changed" { new_key() } else { key.clone() };
            if name == "podman" {
                config += &format!("Host jump\n  HostName 127.0.0.1\n  Port {port}\n  ProxyJump me@srv\n");
            }
            if name != "new" {
                known += &format!("[127.0.0.1]:{port} {}\n", registered.public_key().to_openssh().unwrap());
            }
            listeners.push((name, l));
        }
        let write = |name: &str, text: &str| std::fs::write(home.join(".ssh").join(name), text).unwrap();
        write("config", &config);
        write("known_hosts", &known);
        write("id_ed25519", &new_key().to_openssh(Default::default()).unwrap());
        std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
            rt.block_on(async {
                for (name, l) in listeners {
                    tokio::spawn(serve(name, tokio::net::TcpListener::from_std(l).unwrap(), key.clone(), fake_wslc));
                }
                std::future::pending::<()>().await
            })
        });
        home
    })
    .clone()
}

fn getrandom() -> impl russh::keys::ssh_key::rand_core::TryCryptoRng<Error = std::io::Error> {
    struct Os;
    use russh::keys::ssh_key::rand_core::{TryCryptoRng, TryRng};
    impl TryRng for Os {
        type Error = std::io::Error;
        fn try_next_u32(&mut self) -> Result<u32, Self::Error> {
            let mut b = [0; 4];
            self.try_fill_bytes(&mut b)?;
            Ok(u32::from_ne_bytes(b))
        }
        fn try_next_u64(&mut self) -> Result<u64, Self::Error> {
            let mut b = [0; 8];
            self.try_fill_bytes(&mut b)?;
            Ok(u64::from_ne_bytes(b))
        }
        fn try_fill_bytes(&mut self, b: &mut [u8]) -> Result<(), Self::Error> {
            std::io::Read::read_exact(&mut std::fs::File::open("/dev/urandom")?, b)
        }
    }
    impl TryCryptoRng for Os {}
    Os
}

async fn serve(name: &'static str, l: tokio::net::TcpListener, key: PrivateKey, fake_wslc: &'static str) {
    let methods: &[MethodKind] =
        if name == "kbd" { &[MethodKind::KeyboardInteractive] } else { &[MethodKind::PublicKey, MethodKind::Password] };
    let mut config = server::Config::default();
    config.keys = vec![key];
    config.methods = MethodSet::from(methods);
    config.auth_rejection_time = std::time::Duration::from_millis(1);
    let config = Arc::new(config);
    while let Ok((s, _)) = l.accept().await {
        let h = Handler { name, fake_wslc, channels: HashMap::new(), pty: false };
        let config = config.clone();
        tokio::spawn(async move {
            if let Ok(s) = server::run_stream(config, s, h).await {
                let _ = s.await;
            }
        });
    }
}

struct Handler {
    name: &'static str,
    fake_wslc: &'static str,
    channels: HashMap<ChannelId, Channel<Msg>>,
    pty: bool,
}

impl Handler {
    fn accept(&self, ok: bool) -> Result<Auth, russh::Error> {
        Ok(if ok && self.name != "noauth" { Auth::Accept } else { Auth::reject() })
    }
}

impl server::Handler for Handler {
    type Error = russh::Error;

    async fn auth_password(&mut self, _: &str, password: &str) -> Result<Auth, Self::Error> {
        self.accept(password == "right")
    }
    async fn auth_publickey(&mut self, _: &str, _: VerifiedPublicKey<'_>) -> Result<Auth, Self::Error> {
        self.accept(true)
    }
    async fn auth_keyboard_interactive<'a>(&'a mut self, _: &str, _: &str, r: Option<Response<'a>>) -> Result<Auth, Self::Error> {
        match r {
            None => Ok(Auth::Partial { name: "".into(), instructions: "".into(), prompts: vec![("Password: ".into(), false)].into() }),
            Some(mut r) => self.accept(r.next().is_some_and(|b| b.as_ref() == b"right")),
        }
    }
    async fn channel_open_session(&mut self, c: Channel<Msg>, reply: ChannelOpenHandle, _: &mut Session) -> Result<(), Self::Error> {
        self.channels.insert(c.id(), c);
        reply.accept().await;
        Ok(())
    }
    async fn channel_open_direct_tcpip(
        &mut self,
        c: Channel<Msg>,
        host: &str,
        port: u32,
        _: &str,
        _: u32,
        reply: ChannelOpenHandle,
        _: &mut Session,
    ) -> Result<(), Self::Error> {
        let mut to = tokio::net::TcpStream::connect((host, port as u16)).await?;
        reply.accept().await;
        tokio::spawn(async move { tokio::io::copy_bidirectional(&mut c.into_stream(), &mut to).await });
        Ok(())
    }
    async fn pty_request(
        &mut self,
        c: ChannelId,
        _: &str,
        _: u32,
        _: u32,
        _: u32,
        _: u32,
        _: &[(Pty, u32)],
        s: &mut Session,
    ) -> Result<(), Self::Error> {
        self.pty = true;
        s.channel_success(c)
    }
    async fn exec_request(&mut self, id: ChannelId, line: &[u8], s: &mut Session) -> Result<(), Self::Error> {
        let c = self.channels.remove(&id).unwrap();
        let cmd = shell(self.name, self.fake_wslc, std::str::from_utf8(line).unwrap());
        s.channel_success(id)?;
        tokio::spawn(relay(c, cmd, self.pty));
        Ok(())
    }
}

/// 接続先のシェル。テストするコンピューターに本物の docker・podman があっても見つけないように、要るコマンドだけを置く。
fn shell(name: &str, fake_wslc: &str, line: &str) -> tokio::process::Command {
    let mut c = tokio::process::Command::new("/bin/sh");
    if name == "noperm" && line.starts_with("docker") {
        c.args([
            "-c",
            "echo '{\"Client\":{\"Version\":\"29.0.0\"},\"Server\":null}'; \
             echo 'permission denied while trying to connect to the docker API at unix:///var/run/docker.sock' >&2; exit 1",
        ]);
        return c;
    }
    let commands: &[&str] = match name {
        "podman" | "oldpodman" => &["podman"],
        "both" => &["docker", "podman"],
        "nodocker" => &[],
        _ => &["docker"],
    };
    let bin = Path::new(fake_wslc).with_file_name(format!("fake-sshd-{name}"));
    std::fs::create_dir_all(&bin).unwrap();
    for n in commands {
        let _ = std::os::unix::fs::symlink(fake_wslc, bin.join(n));
    }
    for n in ["cat", "env"] {
        let real = ["/usr/bin", "/bin"].map(|d| Path::new(d).join(n)).into_iter().find(|p| p.exists()).unwrap();
        let _ = std::os::unix::fs::symlink(real, bin.join(n));
    }
    // 実物と同じく、手元の環境変数は接続先に届かない
    c.args(["-c", line]).env_clear().env("PATH", bin);
    if name == "oldpodman" {
        c.env("FAKE_PODMAN_VERSION", "3.4.4");
    }
    c
}

async fn relay(c: Channel<Msg>, mut cmd: tokio::process::Command, pty: bool) {
    let mut child = cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true).spawn().unwrap();
    let mut stdin = child.stdin.take();
    let (mut out, mut err) = (child.stdout.take().unwrap(), child.stderr.take().unwrap());
    let (mut input, output) = c.split();
    let (mut a, mut b) = ([0u8; 8192], [0u8; 8192]);
    let (mut out_open, mut err_open, mut connected) = (true, true, true);
    while out_open || err_open {
        tokio::select! {
            n = out.read(&mut a), if out_open => match n {
                Ok(n @ 1..) => drop(output.data_bytes(a[..n].to_vec()).await),
                _ => out_open = false,
            },
            n = err.read(&mut b), if err_open => match n {
                Ok(n @ 1..) if pty => drop(output.data_bytes(b[..n].to_vec()).await),
                Ok(n @ 1..) => drop(output.extended_data_bytes(1, b[..n].to_vec()).await),
                _ => err_open = false,
            },
            m = input.wait(), if connected => match m {
                Some(ChannelMsg::Data { data }) => if let Some(w) = &mut stdin {
                    let _ = w.write_all(&data).await;
                    let _ = w.flush().await;
                },
                Some(ChannelMsg::Eof) => stdin = None,
                Some(ChannelMsg::Close) | None => {
                    connected = false;
                    let _ = child.start_kill();
                }
                Some(_) => {}
            },
        }
    }
    let code = child.wait().await.ok().and_then(|s| s.code()).unwrap_or(1);
    let _ = output.exit_status(code as u32).await;
    let _ = output.eof().await;
    let _ = output.close().await;
}

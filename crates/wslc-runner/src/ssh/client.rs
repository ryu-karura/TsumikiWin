//! 補助プロセスの中の SSH の通信（`russh`）。

use super::config::{resolve, Settings};
use super::known_hosts::{add, Known, Verdict};
use super::{HostKey, Request, SshFailKind, SshFailure, SshReport, FAILED, LOST};
use crate::pty::read_frame;
use crate::TerminalInput;
use russh::client::{self, AuthResult, Handle, KeyboardInteractiveAuthResponse as Reply};
use russh::keys::agent::client::{AgentClient, AgentStream};
use russh::keys::agent::AgentIdentity;
use russh::keys::{decode_secret_key, load_public_key, HashAlg, PrivateKey, PrivateKeyWithHashAlg, PublicKey, PublicKeyOrCertificate};
use russh::{ChannelMsg, Disconnect, MethodKind, MethodSet, Preferred, Sig};
use std::future::Future;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{mpsc, oneshot};
use tokio::time::timeout;
use wslc_commands::ssh::{SshAuth, SshHost};
use wslc_commands::SecretText;
use zeroize::Zeroizing;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(15);
const AUTH_TIMEOUT: Duration = Duration::from_secs(30);
const AGENT_TIMEOUT: Duration = Duration::from_secs(5);
/// 踏み台の設定がさらに踏み台を指すときの深さの上限。
const MAX_HOPS: usize = 8;

type R<T> = Result<T, SshFailure>;

fn fail<T>(kind: SshFailKind, message: impl Into<String>) -> R<T> {
    Err(SshFailure::new(kind, message))
}

/// 依頼を実行して、終了コードを返す。
pub(super) async fn run(r: Request) -> u32 {
    let mut hops = vec![];
    let opened = async {
        let Some(home) = r.home.clone().or_else(std::env::home_dir) else {
            return fail(SshFailKind::Connect, "ユーザーのフォルダが分からないため、~/.ssh を読めません");
        };
        open(&r.host, None, &r, &home, 0, &mut hops).await
    };
    let (handle, host) = match opened.await {
        Ok(v) => v,
        Err(f) => {
            report(&SshReport::Failed(f));
            return FAILED;
        }
    };
    report(&SshReport::Connected { host });
    let code = match execute(&handle, r).await {
        Ok(c) => c,
        Err(e) => {
            eprintln!("接続先でコマンドを実行できません: {e}\n{LOST}");
            FAILED
        }
    };
    let _ = timeout(Duration::from_secs(1), handle.disconnect(Disconnect::ByApplication, "", "")).await;
    code
}

fn report(r: &SshReport) {
    eprintln!("{}", serde_json::to_string(r).unwrap_or_default());
}

// ---------- 接続 ----------

/// ホスト鍵を確かめる。断った理由は `reason` に残す（`russh` は「知らない鍵」としか返さない）。
struct Checker {
    host: String,
    port: u16,
    known: Known,
    file: PathBuf,
    accept: Option<String>,
    reason: Arc<Mutex<Option<SshFailure>>>,
}

impl Checker {
    fn judge(&self, key: &PublicKey) -> R<()> {
        let fingerprint = key.fingerprint(HashAlg::Sha256).to_string();
        let host = at(&self.host, self.port);
        match self.known.check(key) {
            Verdict::Known => Ok(()),
            Verdict::Unknown if self.accept.as_ref() == Some(&fingerprint) => {
                add(&self.file, &self.host, self.port, key).map_err(|m| SshFailure::new(SshFailKind::Connect, m))
            }
            Verdict::Unknown => {
                let kind = key.algorithm().to_string();
                let message = format!("{host} のホスト鍵が登録されていません。「接続先」画面で接続し直して、鍵の指紋を確認してください");
                let host_key = Some(HostKey { host, kind, fingerprint });
                Err(SshFailure { kind: SshFailKind::UnknownHost, message, host_key })
            }
            Verdict::Changed => fail(
                SshFailKind::HostKeyChanged,
                format!("{host} のホスト鍵（{fingerprint}）が、{} に登録済みのものと違います", self.file.display()),
            ),
            Verdict::Revoked => fail(
                SshFailKind::HostKeyChanged,
                format!("{host} のホスト鍵（{fingerprint}）は、使えないもの（@revoked）として登録されています"),
            ),
        }
    }
}

impl client::Handler for Checker {
    type Error = russh::Error;

    async fn check_server_key(&mut self, key: &PublicKeyOrCertificate) -> Result<bool, Self::Error> {
        let result = match key {
            PublicKeyOrCertificate::PublicKey { key, .. } => self.judge(key),
            // 求めていないので、正しいサーバーは送ってこない
            PublicKeyOrCertificate::Certificate(_) => fail(SshFailKind::Connect, "ホストの証明書には対応していません"),
        };
        let ok = result.is_ok();
        *self.reason.lock().unwrap() = result.err();
        Ok(ok)
    }
}

fn at(host: &str, port: u16) -> String {
    if host.contains(':') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    }
}

type Opened<'a> = Pin<Box<dyn Future<Output = R<(Handle<Checker>, String)>> + 'a>>;

/// 踏み台を経由して接続し、認証する。`via` は、手前の踏み台（設定より優先する）。`hops` に踏み台の接続を残す。
/// 返す名前は、実際につないだホスト。踏み台を使ったときは登録したまま。
fn open<'a>(
    h: &'a SshHost,
    via: Option<&'a [SshHost]>,
    r: &'a Request,
    home: &'a Path,
    depth: usize,
    hops: &'a mut Vec<Handle<Checker>>,
) -> Opened<'a> {
    Box::pin(async move {
        let s = resolve(h, home).map_err(|m| SshFailure::new(SshFailKind::Connect, m))?;
        let name = at(&s.host, s.port);
        let known = Known::load(&s.known_hosts, &s.host, s.port).map_err(|m| SshFailure::new(SshFailKind::Connect, m))?;
        let config = Arc::new(client_config(&known));
        let reason = Arc::new(Mutex::new(None));
        let checker = Checker {
            host: s.host.clone(),
            port: s.port,
            known,
            file: s.known_hosts[0].clone(),
            accept: r.accept.clone(),
            reason: reason.clone(),
        };
        let cannot = |e: String| SshFailure::new(SshFailKind::Connect, format!("{name} に接続できません: {e}"));
        let late = |_| cannot("時間内に応答がありません".into());

        let jump = via.unwrap_or(&s.jump);
        let connected = if let Some((last, before)) = jump.split_last() {
            // 踏み台の設定が互いを指していても止まるようにする
            if depth >= MAX_HOPS {
                return Err(cannot("踏み台が多すぎます".into()));
            }
            // 先頭の踏み台だけは、それ自身の設定の踏み台も使う
            let before = (!before.is_empty()).then_some(before);
            let (proxy, _) = open(last, before, r, home, depth + 1, hops).await?;
            let channel = timeout(CONNECT_TIMEOUT, proxy.channel_open_direct_tcpip(s.host.clone(), s.port.into(), "127.0.0.1", 0))
                .await
                .map_err(late)?
                .map_err(|e| cannot(format!("踏み台から先に進めません（{e}）")))?;
            hops.push(proxy);
            timeout(HANDSHAKE_TIMEOUT, client::connect_stream(config, channel.into_stream(), checker)).await
        } else {
            let tcp = timeout(CONNECT_TIMEOUT, tokio::net::TcpStream::connect((s.host.as_str(), s.port)));
            let tcp = tcp.await.map_err(late)?.map_err(|e| cannot(e.to_string()))?;
            let _ = tcp.set_nodelay(true);
            timeout(HANDSHAKE_TIMEOUT, client::connect_stream(config, tcp, checker)).await
        };
        let mut handle = match connected {
            Ok(Ok(h)) => h,
            _ if reason.lock().unwrap().is_some() => return Err(reason.lock().unwrap().take().unwrap()),
            Ok(Err(russh::Error::NoCommonAlgo { kind, theirs, .. })) => {
                return Err(cannot(format!("サーバーが古い暗号（{kind:?}: {}）だけに対応しています", theirs.join(", "))));
            }
            Ok(Err(e)) => return Err(cannot(e.to_string())),
            Err(e) => return Err(late(e)),
        };
        // 踏み台には、入力した値も、登録した秘密鍵も使わない（`h` は `ProxyJump` から作ったもので、認証は「鍵」）
        let secret = r.secret.as_ref().filter(|_| h.auth != SshAuth::Key);
        timeout(AUTH_TIMEOUT, authenticate(&mut handle, &s, h.auth, secret)).await.map_err(late)??;
        let shown = if jump.is_empty() { s.host } else { h.host.clone() };
        Ok((handle, shown))
    })
}

fn client_config(known: &Known) -> client::Config {
    let mut preferred = Preferred::DEFAULT;
    // SHA-1 の署名（ssh-rsa）は使わない。登録済みの種類の鍵を先に求める
    let mut key: Vec<_> = preferred.key.iter().filter(|a| !matches!(a, russh::keys::Algorithm::Rsa { hash: None })).cloned().collect();
    key.sort_by_key(|a| !known.has_kind_of(a));
    preferred.key = key.into();
    let mut c = client::Config::default();
    c.preferred = preferred;
    c.keepalive_interval = Some(Duration::from_secs(15));
    c.keepalive_max = 3;
    c
}

// ---------- 認証 ----------

/// 秘密鍵のファイル。
struct FileKey {
    path: PathBuf,
    public: Option<PublicKey>,
    private: Option<PrivateKey>,
    /// 使えない理由
    problem: Option<String>,
}

fn load_key(path: &Path, passphrase: Option<&SecretText>) -> io::Result<FileKey> {
    let text = Zeroizing::new(std::fs::read(path)?);
    let text = Zeroizing::new(String::from_utf8_lossy(&text).into_owned());
    let mut beside = path.as_os_str().to_owned();
    beside.push(".pub");
    // OpenSSH の形式なら、パスフレーズがあっても公開鍵を読める
    let envelope = PrivateKey::from_openssh(text.as_bytes()).ok();
    let public = load_public_key(beside).ok().or_else(|| envelope.as_ref().map(|k| k.public_key().clone()));
    let encrypted =
        envelope.as_ref().is_some_and(PrivateKey::is_encrypted) || text.contains("ENCRYPTED") || text.contains("Encryption: aes256-cbc");
    let decoded = match passphrase {
        Some(p) if encrypted => decode_secret_key(&text, Some(p.expose())),
        _ if encrypted => {
            let problem = Some(format!("{} にはパスフレーズがあります", path.display()));
            return Ok(FileKey { path: path.into(), public, private: None, problem });
        }
        _ => decode_secret_key(&text, None),
    };
    Ok(match decoded {
        Ok(k) => FileKey { path: path.into(), public: Some(k.public_key().clone()), private: Some(k), problem: None },
        Err(_) if encrypted => {
            let problem = Some(format!("パスフレーズが違うか、{} を読み取れません", path.display()));
            FileKey { path: path.into(), public, private: None, problem }
        }
        Err(e) => {
            FileKey { path: path.into(), public, private: None, problem: Some(format!("{} を読み取れません: {e}", path.display())) }
        }
    })
}

type Agent = AgentClient<Box<dyn AgentStream + Send + Unpin>>;

async fn agent(s: &Settings) -> Option<Agent> {
    if s.agent.as_deref() == Some("none") {
        return None;
    }
    let configured = s.agent.clone().filter(|a| a != "SSH_AUTH_SOCK");
    let path = configured.or_else(|| std::env::var("SSH_AUTH_SOCK").ok().filter(|v| !v.is_empty()));
    #[cfg(windows)]
    let connect = async move { AgentClient::connect_named_pipe(path.unwrap_or_else(|| r"\\.\pipe\openssh-ssh-agent".into())).await };
    #[cfg(not(windows))]
    let connect = AgentClient::connect_uds(path?);
    Some(timeout(AGENT_TIMEOUT, connect).await.ok()?.ok()?.dynamic())
}

/// 1 回の認証の結果。続けて試すなら `None`。
fn settled(r: AuthResult, name: &str) -> Option<R<()>> {
    match r {
        AuthResult::Success => Some(Ok(())),
        AuthResult::Failure { partial_success: true, .. } => {
            Some(fail(SshFailKind::Auth, format!("{name} は、2 つ以上の認証を求めています。1 つで認証できるユーザーを使ってください")))
        }
        AuthResult::Failure { .. } => None,
    }
}

fn method_names(m: &MethodSet) -> String {
    m.iter().map(<&str>::from).collect::<Vec<_>>().join(", ")
}

async fn authenticate(h: &mut Handle<Checker>, s: &Settings, auth: SshAuth, secret: Option<&SecretText>) -> R<()> {
    let name = at(&s.host, s.port);
    let broken = |e: russh::Error| SshFailure::new(SshFailKind::Connect, format!("{name} の認証中に接続が切れました: {e}"));
    let methods = match h.authenticate_none(&s.user).await.map_err(broken)? {
        AuthResult::Success => return Ok(()),
        AuthResult::Failure { remaining_methods, .. } => remaining_methods,
    };
    if h.is_closed() {
        return Err(broken(russh::Error::Disconnect));
    }
    let who = format!("{}@{name}", s.user);
    let denied = |note: &str| {
        let note = if note.is_empty() { String::new() } else { format!("\n{note}") };
        fail(SshFailKind::Auth, format!("{who} の認証が断られました（サーバーが受け付ける認証: {}）{note}", method_names(&methods)))
    };
    if auth == SshAuth::Password {
        let Some(secret) = secret else { return denied("") };
        // 失敗の回数を増やさないように、どちらか 1 つだけを 1 回試す
        if methods.contains(&MethodKind::Password) {
            let r = h.authenticate_password(&s.user, secret.expose()).await.map_err(broken)?;
            return settled(r, &name).unwrap_or_else(|| denied(""));
        }
        if methods.contains(&MethodKind::KeyboardInteractive) {
            return if keyboard(h, &s.user, secret).await.map_err(broken)? { Ok(()) } else { denied("") };
        }
        return denied("パスワードを受け付けないサーバーです");
    }
    if !methods.contains(&MethodKind::PublicKey) {
        return denied("鍵を受け付けないサーバーです");
    }

    let mut files = vec![];
    for path in &s.keys {
        match load_key(path, secret) {
            Ok(k) => files.push(k),
            Err(e) if s.key_required => return fail(SshFailKind::Auth, format!("秘密鍵 {} を開けません: {e}", path.display())),
            // 既定の場所に無いのは普通のこと
            Err(_) => {}
        }
    }
    let mut hash = None;
    let mut tried: Vec<PublicKey> = vec![];
    if auth == SshAuth::Key {
        if let Some(mut agent) = agent(s).await {
            let ids = timeout(AGENT_TIMEOUT, agent.request_identities()).await.ok().and_then(Result::ok).unwrap_or_default();
            let ids = ids.into_iter().filter_map(|i| match i {
                AgentIdentity::PublicKey { key, .. } => Some(key),
                AgentIdentity::Certificate { .. } => None,
            });
            let same = |k: &PublicKey| files.iter().any(|f| f.public.as_ref().is_some_and(|p| p.key_data() == k.key_data()));
            let (mut ids, others): (Vec<_>, Vec<_>) = ids.partition(same);
            if !s.identities_only {
                ids.extend(others);
            }
            for key in ids {
                let alg = rsa_hash(h, &key, &mut hash).await;
                // エージェントが署名を断った鍵は飛ばす
                if let Ok(r) = h.authenticate_publickey_with(&s.user, key.clone(), alg, &mut agent).await {
                    if let Some(r) = settled(r, &name) {
                        return r;
                    }
                }
                if h.is_closed() {
                    return denied("試した鍵が多すぎて、サーバーが接続を切りました。登録の「秘密鍵」で、使う鍵を指定してください");
                }
                tried.push(key);
            }
        }
    }
    let mut notes = vec![];
    for f in files {
        // 同じ鍵がエージェントで断られている
        if f.public.as_ref().is_some_and(|p| tried.iter().any(|t| t.key_data() == p.key_data())) {
            continue;
        }
        let Some(key) = f.private else {
            notes.extend(f.problem);
            continue;
        };
        let alg = rsa_hash(h, key.public_key(), &mut hash).await;
        let r = h.authenticate_publickey(&s.user, PrivateKeyWithHashAlg::new(Arc::new(key), alg)).await.map_err(broken)?;
        if let Some(r) = settled(r, &name) {
            return r;
        }
        notes.push(format!("{} は受け付けられませんでした", f.path.display()));
        if h.is_closed() {
            break;
        }
    }
    if notes.is_empty() && tried.is_empty() {
        notes.push("使える秘密鍵が、~/.ssh にも ssh-agent にもありません".into());
    }
    denied(&notes.join("\n"))
}

/// RSA の署名に使うハッシュ。サーバーが知らせないときは SHA-256（SHA-1 は使わない）。
async fn rsa_hash(h: &Handle<Checker>, key: &PublicKey, cache: &mut Option<HashAlg>) -> Option<HashAlg> {
    if !key.algorithm().is_rsa() {
        return None;
    }
    if cache.is_none() {
        *cache = Some(h.best_supported_rsa_hash().await.ok().flatten().flatten().unwrap_or(HashAlg::Sha256));
    }
    *cache
}

/// keyboard-interactive。文字を隠す問いが 1 つだけのときに、1 回だけ答える。
async fn keyboard(h: &mut Handle<Checker>, user: &str, secret: &SecretText) -> Result<bool, russh::Error> {
    let mut answered = false;
    let mut reply = h.authenticate_keyboard_interactive_start(user, None).await?;
    loop {
        let answers = match reply {
            Reply::Success => return Ok(true),
            Reply::Failure { .. } => return Ok(false),
            Reply::InfoRequest { prompts, .. } if prompts.is_empty() => vec![],
            Reply::InfoRequest { prompts, .. } if !answered && prompts.len() == 1 && !prompts[0].echo => {
                answered = true;
                vec![secret.expose().to_string()]
            }
            // 確認コードなど、入力したパスワードでは答えられないもの
            Reply::InfoRequest { .. } => return Ok(false),
        };
        reply = h.authenticate_keyboard_interactive_respond(answers).await?;
    }
}

// ---------- 実行 ----------

/// 標準入力を読む。枠のときは、入力と大きさの変更に分ける。
fn read_input(interactive: bool) -> mpsc::Receiver<TerminalInput> {
    let (tx, rx) = mpsc::channel(16);
    std::thread::spawn(move || {
        let mut stdin = io::stdin().lock();
        let mut buf = vec![0u8; 32 * 1024];
        loop {
            let next = if interactive {
                read_frame(&mut stdin).ok().flatten()
            } else {
                stdin.read(&mut buf).ok().filter(|n| *n > 0).map(|n| TerminalInput::Data(buf[..n].to_vec()))
            };
            let Some(i) = next else { break };
            if tx.blocking_send(i).is_err() {
                break;
            }
        }
    });
    rx
}

async fn execute(handle: &Handle<Checker>, r: Request) -> Result<u32, russh::Error> {
    let channel = handle.channel_open_session().await?;
    if let Some((cols, rows)) = r.tty {
        channel.request_pty(true, "xterm-256color", cols.into(), rows.into(), 0, 0, &[]).await?;
    }
    channel.exec(true, r.line).await?;
    let (mut output, input) = channel.split();

    // 相手が読むのを待つ間も出力を受け取れるように、入力は別に送る
    let (closed_tx, mut closed) = oneshot::channel::<()>();
    // ログの追従などは、端末を割り当てるが入力は無い
    if r.interactive || r.tty.is_none() {
        let mut rx = read_input(r.interactive);
        tokio::spawn(async move {
            while let Some(i) = rx.recv().await {
                let sent = match i {
                    TerminalInput::Data(d) => input.data_bytes(d).await,
                    TerminalInput::Resize(s) => input.window_change(s.cols.into(), s.rows.into(), 0, 0).await,
                };
                if sent.is_err() {
                    break;
                }
            }
            if r.interactive {
                let _ = closed_tx.send(());
            } else {
                let _ = input.eof().await;
                // 送信側を落とすと、終わりの知らせが届かない
                std::future::pending::<()>().await;
            }
        });
    } else {
        std::mem::forget(closed_tx);
    }

    let mut exit = None;
    loop {
        let msg = tokio::select! {
            m = output.wait() => m,
            // 画面が端末を閉じた。切断すると、接続先のコマンドに SIGHUP が届く
            Ok(()) = &mut closed => return Ok(exit.unwrap_or(1)),
        };
        let written = match msg {
            Some(ChannelMsg::Data { data }) => write(&mut io::stdout().lock(), &data),
            Some(ChannelMsg::ExtendedData { data, .. }) => write(&mut io::stderr().lock(), &data),
            Some(ChannelMsg::ExitStatus { exit_status }) => {
                exit = Some(exit_status);
                Ok(())
            }
            Some(ChannelMsg::ExitSignal { signal_name, .. }) => {
                exit = Some(128 + signal_number(&signal_name));
                Ok(())
            }
            Some(ChannelMsg::Failure) => return Err(russh::Error::RequestDenied),
            Some(ChannelMsg::Close) | None => break,
            Some(_) => Ok(()),
        };
        // サーバーが受け取りをやめた
        if written.is_err() {
            return Ok(1);
        }
    }
    exit.ok_or(russh::Error::Disconnect)
}

fn write(w: &mut dyn Write, data: &[u8]) -> io::Result<()> {
    w.write_all(data)?;
    w.flush()
}

fn signal_number(s: &Sig) -> u32 {
    match s {
        Sig::HUP => 1,
        Sig::INT => 2,
        Sig::QUIT => 3,
        Sig::ILL => 4,
        Sig::ABRT => 6,
        Sig::FPE => 8,
        Sig::KILL => 9,
        Sig::SEGV => 11,
        Sig::PIPE => 13,
        Sig::ALRM => 14,
        Sig::TERM => 15,
        _ => 0,
    }
}

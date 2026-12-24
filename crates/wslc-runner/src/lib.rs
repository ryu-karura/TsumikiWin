//! wslc 子プロセス実行（設計書 7 章）。
//!
//! - `Spawner`：プロセスを起動する部分。Windows は `CreateProcessAsUserW`（ユーザートークン）、
//!   それ以外（開発・テスト）は現在のユーザーで `std::process` を使う
//! - `Runner`：タイムアウト・出力上限・文字コード・終了コード判定・ストリームを共通化

mod cmdlog;
#[cfg(windows)]
mod conpty;
mod decode;
mod outcome;
mod pty;
mod spawn;
#[cfg(windows)]
pub mod win;

pub use cmdlog::TARGET as LOG_TARGET;
pub use decode::decode_output;
pub use outcome::{classify_error, extract_error_code, judge, CommandResult, ErrorClass, Outcome, TargetResult};
pub use pty::{run_host_if_requested, Terminal, TerminalEvent, TerminalInput, TerminalSize};
pub use spawn::{ChildProc, Identity, Spawner, StdSpawner};
pub use wslc_commands::{CommandKind, WslcCommand};

use std::io::{BufRead, BufReader, Read, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};
use tokio::sync::{mpsc as tmpsc, Semaphore};

/// stdout の上限（7.3 節：64 MiB）。
pub const MAX_OUTPUT: usize = 64 * 1024 * 1024;

/// 外部から実行を取り消すための印。
#[derive(Debug, Clone, Default)]
pub struct CancelToken(Arc<AtomicBool>);
impl CancelToken {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn cancel(&self) {
        self.0.store(true, Ordering::SeqCst);
    }
    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

/// ストリーム実行で届くイベント。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StreamEvent {
    Stdout(String),
    Stderr(String),
    /// 終了（終了コード、起動後に取得できなかった場合は None）
    Exit(Option<u32>),
}

/// 実行中ストリーム。`cancel` または drop で子プロセスを終了させる。
pub struct Stream {
    pub rx: tmpsc::Receiver<StreamEvent>,
    cancel: CancelToken,
}
impl Stream {
    pub fn cancel(&self) {
        self.cancel.cancel();
    }
}
impl Drop for Stream {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

pub struct Runner<S: Spawner> {
    spawner: Arc<S>,
    wslc_path: PathBuf,
    /// ユーザーあたり同時実行数の上限（7.3 節：4）
    max_parallel: usize,
    /// 対話端末の補助プロセスにする EXE（`run_host_if_requested` を呼ぶもの）
    pty_host: Option<PathBuf>,
}

impl<S: Spawner> Runner<S> {
    pub fn new(spawner: S, wslc_path: impl Into<PathBuf>, max_parallel: usize) -> Self {
        Self {
            spawner: Arc::new(spawner),
            wslc_path: wslc_path.into(),
            max_parallel: max_parallel.max(1),
            pty_host: std::env::current_exe().ok(),
        }
    }
    /// 対話端末の補助プロセスを、自分の EXE 以外にする（テスト用）。
    pub fn with_pty_host(mut self, exe: impl Into<PathBuf>) -> Self {
        self.pty_host = Some(exe.into());
        self
    }
    pub fn wslc_path(&self) -> &std::path::Path {
        &self.wslc_path
    }
    pub fn max_parallel(&self) -> usize {
        self.max_parallel
    }
    /// ユーザーごとの同時実行制御用セマフォを作る。
    pub fn new_limiter(&self) -> Arc<Semaphore> {
        Arc::new(Semaphore::new(self.max_parallel))
    }

    /// コマンドを実行して完了まで待つ。終了コードで判定（一次判定）。
    pub async fn run(&self, id: &Identity, cmd: WslcCommand, cancel: CancelToken) -> CommandResult {
        let spawner = self.spawner.clone();
        let (id2, path, cmd2) = (id.clone(), self.wslc_path.clone(), cmd.clone());
        let r = tokio::task::spawn_blocking(move || run_blocking(&*spawner, &id2, &path, &cmd2, &cancel))
            .await
            .unwrap_or_else(|e| launch_failure(1, format!("内部エラー: {e}")));
        cmdlog::finished(id, &cmd, &r);
        r
    }

    /// logs・events などのストリーム実行。行単位でイベントを送る。
    pub fn stream(&self, id: &Identity, cmd: WslcCommand) -> Stream {
        let (tx, rx) = tmpsc::channel(256);
        let cancel = CancelToken::new();
        let (spawner, id, path, c2) = (self.spawner.clone(), id.clone(), self.wslc_path.clone(), cancel.clone());
        std::thread::spawn(move || stream_blocking(&*spawner, &id, &path, &cmd, &c2, tx));
        Stream { rx, cancel }
    }

    /// 対話端末を開く（`container exec --interactive --tty`）。
    pub fn terminal(&self, id: &Identity, cmd: WslcCommand, size: TerminalSize) -> Terminal {
        pty::open(self.spawner.clone(), id.clone(), self.pty_host.clone(), self.wslc_path.clone(), cmd, size)
    }
}

fn launch_failure(code: u32, stderr: String) -> CommandResult {
    CommandResult {
        outcome: Outcome::LaunchError(code),
        exit_code: None,
        stdout: String::new(),
        stderr,
        per_target: vec![],
        elapsed: Duration::ZERO,
    }
}

fn run_blocking<S: Spawner>(sp: &S, id: &Identity, path: &std::path::Path, cmd: &WslcCommand, cancel: &CancelToken) -> CommandResult {
    let start = Instant::now();
    let mut child = match sp.spawn(id, path, cmd) {
        Ok(c) => c,
        Err(e) => {
            let mut r = launch_failure(e.raw_os_error().unwrap_or(0) as u32, format!("wslc を起動できません: {e}"));
            r.elapsed = start.elapsed();
            return r;
        }
    };
    if let Some(data) = cmd.stdin.clone() {
        // 相手が読まないと書き込みが止まるため、時間切れと取消が効くように別スレッドで書く
        if let Some(mut w) = child.stdin.take() {
            std::thread::spawn(move || {
                let _ = w.write_all(&data);
            }); // drop で閉じる
        }
    } else {
        drop(child.stdin.take());
    }
    let overflow = Arc::new(AtomicBool::new(false));
    let out_h = reader_thread(child.stdout.take(), Some((MAX_OUTPUT, overflow.clone(), child.killer.clone())));
    let err_h = reader_thread(child.stderr.take(), None);
    let (tx, rx) = mpsc::channel::<Option<u32>>();
    let mut waiter = child.waiter.take();
    std::thread::spawn(move || {
        if let Some(w) = waiter.take() {
            let _ = tx.send(w());
        }
    });

    let deadline = cmd.timeout.map(|t| start + t);
    let (mut timed_out, mut cancelled) = (false, false);
    let exit = loop {
        match rx.recv_timeout(Duration::from_millis(50)) {
            Ok(code) => break code,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if cancel.is_cancelled() {
                    cancelled = true;
                } else if deadline.is_some_and(|d| Instant::now() >= d) {
                    timed_out = true;
                } else {
                    continue;
                }
                (child.killer)();
                break rx.recv().ok().flatten();
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break None,
        }
    };
    let stdout = decode_output(&out_h.join().unwrap_or_default());
    let stderr = decode_output(&err_h.join().unwrap_or_default());
    let elapsed = start.elapsed();

    if timed_out || cancelled {
        return CommandResult {
            outcome: if timed_out { Outcome::Timeout } else { Outcome::Cancelled },
            exit_code: exit,
            stdout,
            stderr,
            per_target: vec![],
            elapsed,
        };
    }
    if overflow.load(Ordering::SeqCst) {
        return CommandResult {
            outcome: Outcome::Failure(ErrorClass::Unknown),
            exit_code: exit,
            stdout: String::new(),
            stderr: format!("{stderr}\n出力が上限（{} MiB）を超えたため中断しました", MAX_OUTPUT >> 20),
            per_target: vec![],
            elapsed,
        };
    }
    let code = exit.unwrap_or(1);
    let (outcome, per_target) = judge(code, &cmd.targets, &stdout, &stderr);
    CommandResult { outcome, exit_code: exit, stdout, stderr, per_target, elapsed }
}

type Killer = Arc<dyn Fn() + Send + Sync>;

fn reader_thread(src: Option<Box<dyn Read + Send>>, limit: Option<(usize, Arc<AtomicBool>, Killer)>) -> std::thread::JoinHandle<Vec<u8>> {
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        let Some(mut r) = src else { return buf };
        let mut chunk = [0u8; 16 * 1024];
        loop {
            match r.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    buf.extend_from_slice(&chunk[..n]);
                    if let Some((max, flag, killer)) = &limit {
                        if buf.len() > *max {
                            flag.store(true, Ordering::SeqCst);
                            killer();
                            buf.clear();
                            break;
                        }
                    }
                }
            }
        }
        buf
    })
}

fn stream_blocking<S: Spawner>(
    sp: &S,
    id: &Identity,
    path: &std::path::Path,
    cmd: &WslcCommand,
    cancel: &CancelToken,
    tx: tmpsc::Sender<StreamEvent>,
) {
    let start = Instant::now();
    let mut child = match sp.spawn(id, path, cmd) {
        Ok(c) => c,
        Err(e) => {
            let msg = format!("wslc を起動できません: {e}");
            cmdlog::stream_ended(id, cmd, None, 0, Some(&msg));
            let _ = tx.blocking_send(StreamEvent::Stderr(msg));
            let _ = tx.blocking_send(StreamEvent::Exit(None));
            return;
        }
    };
    cmdlog::stream_started(id, cmd);
    drop(child.stdin.take());
    let spawn_lines = |src: Option<Box<dyn Read + Send>>, err: bool| {
        let tx = tx.clone();
        std::thread::spawn(move || {
            let Some(r) = src else { return };
            for line in BufReader::new(r).split(b'\n') {
                let Ok(mut l) = line else { break };
                if l.last() == Some(&b'\r') {
                    l.pop();
                }
                let s = String::from_utf8_lossy(l.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(&l)).into_owned();
                let ev = if err { StreamEvent::Stderr(s) } else { StreamEvent::Stdout(s) };
                if tx.blocking_send(ev).is_err() {
                    break; // 受信側が閉じた
                }
            }
        })
    };
    let h1 = spawn_lines(child.stdout.take(), false);
    let h2 = spawn_lines(child.stderr.take(), true);
    let (dtx, drx) = mpsc::channel();
    let mut waiter = child.waiter.take();
    std::thread::spawn(move || {
        if let Some(w) = waiter.take() {
            let _ = dtx.send(w());
        }
    });
    let exit = loop {
        match drx.recv_timeout(Duration::from_millis(50)) {
            Ok(c) => break c,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if cancel.is_cancelled() || tx.is_closed() {
                    (child.killer)();
                    break drx.recv().ok().flatten();
                }
            }
            Err(_) => break None,
        }
    };
    let _ = h1.join();
    let _ = h2.join();
    cmdlog::stream_ended(id, cmd, exit, start.elapsed().as_millis() as u64, None);
    let _ = tx.blocking_send(StreamEvent::Exit(exit));
}

//! 対話端末（`container exec --interactive --tty`）。
//!
//! 擬似コンソール（ConPTY）は、サーバー自身ではなく **ユーザーのトークンで起動した補助プロセス** の中で作る。
//! サービス（LocalSystem）の中で `CreatePseudoConsole` を呼ぶと、端末を処理する `conhost.exe` が
//! SYSTEM で動いてしまうため。流れは次のとおり。
//!
//! ```text
//! サーバー ─ Spawner（ユーザーのトークン・Job） → 自分の EXE `pty-host …` ─ ConPTY → wslc
//! ```
//!
//! - 補助プロセスの標準入力：`Input` を枠（種類 1 バイト、長さ 4 バイト LE、中身）で送る。閉じると端末を終える
//! - 標準出力：端末の出力そのまま（VT シーケンスを含む UTF-8）。標準エラー：起動できない理由
//! - 終了コード：`wslc` の終了コード
//!
//! Windows 以外（開発・テスト）には ConPTY が無いため、パイプのまま中継する。

use crate::cmdlog;
use crate::remote::Prepared;
use crate::spawn::{Identity, Spawner};
use crate::ssh::{self, SshReport};
use crate::{decode_output, reader_thread, CancelToken};
use std::ffi::OsString;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};
use tokio::sync::mpsc as tmpsc;
use wslc_commands::WslcCommand;

/// 補助プロセスとして起動したことを示す最初の引数。
pub const HOST_ARG: &str = "pty-host";
/// 端末を閉じてから、補助プロセスが自分で終わるのを待つ時間。過ぎたら強制終了する。
const CLOSE_GRACE: Duration = Duration::from_secs(8);
/// 1 つの枠の上限（壊れた長さで巨大な確保をしない）。
const MAX_FRAME: usize = 16 * 1024 * 1024;

/// 端末の大きさ（文字数）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TerminalSize {
    pub cols: u16,
    pub rows: u16,
}
impl TerminalSize {
    /// 0 や極端な値を、ConPTY が受け付ける範囲に収める。
    pub fn new(cols: u16, rows: u16) -> Self {
        Self { cols: cols.clamp(2, 1000), rows: rows.clamp(1, 1000) }
    }
}

/// 端末への入力。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TerminalInput {
    Data(Vec<u8>),
    Resize(TerminalSize),
}

/// 端末から届くイベント。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TerminalEvent {
    Output(Vec<u8>),
    /// 起動できない理由など
    Error(String),
    Exit(Option<u32>),
}

/// 開いている端末。drop で閉じる（中の `wslc` も終わる）。
pub struct Terminal {
    pub rx: tmpsc::Receiver<TerminalEvent>,
    /// 入力。空きを待つ間も `rx` を受け取り続けること（出力が詰まると、端末が入力を読まなくなって止まる）
    pub input: tmpsc::Sender<TerminalInput>,
    cancel: CancelToken,
}
impl Drop for Terminal {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

fn write_frame(w: &mut dyn Write, input: &TerminalInput) -> io::Result<()> {
    let (kind, body) = match input {
        TerminalInput::Data(d) => (0u8, d.clone()),
        TerminalInput::Resize(s) => (1u8, [s.cols.to_le_bytes(), s.rows.to_le_bytes()].concat()),
    };
    let mut f = Vec::with_capacity(body.len() + 5);
    f.push(kind);
    f.extend((body.len() as u32).to_le_bytes());
    f.extend(body);
    w.write_all(&f)?;
    w.flush()
}

/// 次の枠。入力が閉じられたら `None`。
pub(crate) fn read_frame(r: &mut dyn Read) -> io::Result<Option<TerminalInput>> {
    let mut head = [0u8; 5];
    match r.read_exact(&mut head) {
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        other => other?,
    }
    let len = u32::from_le_bytes([head[1], head[2], head[3], head[4]]) as usize;
    if len > MAX_FRAME {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut body = vec![0u8; len];
    r.read_exact(&mut body)?;
    match (head[0], body.as_slice()) {
        (0, _) => Ok(Some(TerminalInput::Data(body))),
        (1, &[a, b, c, d]) => Ok(Some(TerminalInput::Resize(TerminalSize::new(u16::from_le_bytes([a, b]), u16::from_le_bytes([c, d]))))),
        _ => Err(io::ErrorKind::InvalidData.into()),
    }
}

/// `host` は補助プロセスとして使う EXE（`run_host_if_requested` を最初に呼ぶもの）。
pub(crate) fn open<S: Spawner>(
    sp: std::sync::Arc<S>,
    id: Identity,
    host: Option<PathBuf>,
    prepared: Result<Prepared, String>,
    cmd: WslcCommand,
    size: TerminalSize,
) -> Terminal {
    let (tx, rx) = tmpsc::channel(256);
    let (input, input_rx) = tmpsc::channel(64);
    let cancel = CancelToken::new();
    let c2 = cancel.clone();
    std::thread::spawn(move || terminal_blocking(&*sp, &id, host, prepared, &cmd, size, &c2, tx, input_rx));
    Terminal { rx, input, cancel }
}

#[allow(clippy::too_many_arguments)]
fn terminal_blocking<S: Spawner>(
    sp: &S,
    id: &Identity,
    host: Option<PathBuf>,
    prepared: Result<Prepared, String>,
    cmd: &WslcCommand,
    size: TerminalSize,
    cancel: &CancelToken,
    tx: tmpsc::Sender<TerminalEvent>,
    mut input: tmpsc::Receiver<TerminalInput>,
) {
    let start = Instant::now();
    let spawned = prepared.and_then(|Prepared { path, exec, log }| {
        // 接続先の端末は SSH が割り当てるため、この PC の擬似コンソールは要らない
        if id.remote.is_some() {
            return sp.spawn(id, &path, &exec).map(|c| (c, log, exec.stdin)).map_err(|e| e.to_string());
        }
        let mut args: Vec<OsString> = vec![HOST_ARG.into(), size.cols.to_string().into(), size.rows.to_string().into(), path.into()];
        args.extend(exec.args.iter().cloned());
        let host_cmd = WslcCommand { args, ..exec };
        let child = host.ok_or_else(|| io::Error::from(io::ErrorKind::NotFound)).and_then(|h| sp.spawn(id, &h, &host_cmd));
        child.map(|c| (c, log, None)).map_err(|e| e.to_string())
    });
    let (mut child, log, request) = match spawned {
        Ok(c) => c,
        Err(e) => {
            let msg = format!("端末を起動できません: {e}");
            cmdlog::stream_ended(id, cmd, None, 0, Some(&msg));
            let _ = tx.blocking_send(TerminalEvent::Error(msg));
            let _ = tx.blocking_send(TerminalEvent::Exit(None));
            return;
        }
    };
    let cmd = &log;
    cmdlog::stream_started(id, cmd);
    if let Some(mut w) = child.stdin.take() {
        // 画面が閉じる（`Terminal` の drop）と終わり、標準入力が閉じて補助プロセスに伝わる
        std::thread::spawn(move || {
            if request.is_some_and(|r| w.write_all(&r).is_err()) {
                return;
            }
            while let Some(i) = input.blocking_recv() {
                if write_frame(&mut *w, &i).is_err() {
                    break;
                }
            }
        });
    }
    let out = child.stdout.take().map(|mut r| {
        let tx = tx.clone();
        std::thread::spawn(move || {
            let mut buf = [0u8; 16 * 1024];
            while let Ok(n @ 1..) = r.read(&mut buf) {
                if tx.blocking_send(TerminalEvent::Output(buf[..n].to_vec())).is_err() {
                    break;
                }
            }
        })
    });
    let err = reader_thread(child.stderr.take(), None);
    let (dtx, drx) = mpsc::channel();
    if let Some(w) = child.waiter.take() {
        std::thread::spawn(move || {
            let _ = dtx.send(w());
        });
    }
    let mut closing: Option<Instant> = None;
    let exit = loop {
        match drx.recv_timeout(Duration::from_millis(50)) {
            Ok(c) => break c,
            Err(RecvTimeoutError::Timeout) => {
                if cancel.is_cancelled() && closing.get_or_insert_with(Instant::now).elapsed() > CLOSE_GRACE {
                    (child.killer)();
                    break drx.recv().ok().flatten();
                }
            }
            Err(RecvTimeoutError::Disconnected) => break None,
        }
    };
    if let Some(h) = out {
        let _ = h.join();
    }
    let mut err = decode_output(&err.join().unwrap_or_default());
    if let Some(remote) = &id.remote {
        SshReport::take(&mut err).inspect(|r| remote.note(r));
    }
    let err = err.trim();
    cmdlog::stream_ended(id, cmd, exit, start.elapsed().as_millis() as u64, (!err.is_empty()).then_some(err));
    if !err.is_empty() {
        let _ = tx.blocking_send(TerminalEvent::Error(err.to_string()));
    }
    let _ = tx.blocking_send(TerminalEvent::Exit(exit));
}

/// 補助プロセス（端末の中継、SSH の通信）として起動されていれば、その仕事をしてプロセスを終える（戻らない）。
/// 端末を使う EXE は、`main` の最初（引数の解釈やログの初期化より前）に呼ぶこと。
pub fn run_host_if_requested() {
    let mut args = std::env::args_os().skip(1);
    match args.next() {
        Some(a) if a == ssh::CLIENT_ARG => std::process::exit(ssh::run() as i32),
        Some(a) if a == HOST_ARG => {}
        _ => return,
    }
    let mut num = || args.next().and_then(|a| a.to_str()?.parse::<u16>().ok());
    let (cols, rows) = (num(), num());
    let (Some(cols), Some(rows), Some(exe)) = (cols, rows, args.next()) else {
        eprintln!("{HOST_ARG} は TsumikiWin が内部で使う引数です");
        std::process::exit(2);
    };
    let rest: Vec<OsString> = args.collect();
    let code = host(TerminalSize::new(cols, rows), Path::new(&exe), &rest).unwrap_or_else(|e| {
        eprintln!("端末で {} を起動できません: {e}", crate::program(Path::new(&exe)));
        1
    });
    // Windows の終了コードは u32。ビット列をそのまま渡す
    std::process::exit(code as i32);
}

/// 標準入力から来た指示。
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) enum HostEvent {
    Resize(TerminalSize),
    /// サーバー側が端末を閉じた
    Closed,
    Exited(u32),
}

/// 標準入力の枠を読み、文字は `w` に書き、ほかは `ev` に送る。
pub(crate) fn pump_input(mut w: impl Write + Send + 'static, ev: mpsc::Sender<HostEvent>) {
    std::thread::spawn(move || {
        let mut stdin = io::stdin().lock();
        while let Ok(Some(i)) = read_frame(&mut stdin) {
            let ok = match i {
                TerminalInput::Data(d) => w.write_all(&d).and_then(|_| w.flush()).is_ok(),
                TerminalInput::Resize(s) => ev.send(HostEvent::Resize(s)).is_ok(),
            };
            if !ok {
                break;
            }
        }
        let _ = ev.send(HostEvent::Closed);
        // ここで w を閉じる
    });
}

#[cfg(windows)]
use crate::conpty::host;

#[cfg(not(windows))]
fn host(_size: TerminalSize, exe: &Path, args: &[OsString]) -> io::Result<u32> {
    use std::os::fd::AsFd;
    use std::process::{Command, Stdio};
    // 端末と同じく標準エラーも出力に合流させる。自分の標準エラーを継がせると、端末の内容が wslc コマンドログに残る
    let stderr = Stdio::from(io::stdout().as_fd().try_clone_to_owned()?);
    let mut child = Command::new(exe).args(args).stdin(Stdio::piped()).stderr(stderr).spawn()?;
    let (ev, rx) = mpsc::channel();
    if let Some(w) = child.stdin.take() {
        pump_input(w, ev);
    }
    let mut closed: Option<Instant> = None;
    loop {
        if let Some(s) = child.try_wait()? {
            return Ok(s.code().unwrap_or(1) as u32);
        }
        if closed.is_some_and(|t| t.elapsed() > Duration::from_secs(3)) {
            child.kill()?;
        }
        if let Ok(HostEvent::Closed) = rx.recv_timeout(Duration::from_millis(20)) {
            closed = Some(Instant::now());
        } else if closed.is_some() {
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_round_trip() {
        let v = [
            TerminalInput::Data("あ\r".as_bytes().to_vec()),
            TerminalInput::Resize(TerminalSize { cols: 132, rows: 43 }),
            TerminalInput::Data(vec![]),
        ];
        let mut buf = Vec::new();
        for i in &v {
            write_frame(&mut buf, i).unwrap();
        }
        let mut r = buf.as_slice();
        for i in &v {
            assert_eq!(read_frame(&mut r).unwrap().as_ref(), Some(i));
        }
        assert_eq!(read_frame(&mut r).unwrap(), None);
    }

    #[test]
    fn broken_frames_are_errors() {
        assert!(read_frame(&mut [9u8, 0, 0, 0, 0].as_slice()).is_err());
        assert!(read_frame(&mut [0u8, 255, 255, 255, 255].as_slice()).is_err());
        assert!(read_frame(&mut [1u8, 1, 0, 0, 0, 7].as_slice()).is_err());
    }

    #[test]
    fn size_is_clamped() {
        assert_eq!(TerminalSize::new(0, 0), TerminalSize { cols: 2, rows: 1 });
        assert_eq!(TerminalSize::new(9999, 24), TerminalSize { cols: 1000, rows: 24 });
    }
}

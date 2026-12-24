//! 補助プロセス側の ConPTY（Windows）。このプロセスは操作するユーザー本人の権限で動いている（`pty` を参照）。

use crate::pty::{pump_input, HostEvent, TerminalSize};
use crate::win::{build_command_line, kill_on_close_job, os_err, Owned, PipeReader, PipeWriter};
use std::ffi::{c_void, OsString};
use std::io::{self, Read, Write};
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::sync::mpsc;
use std::time::Duration;
use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::HANDLE;
use windows::Win32::System::Console::{ClosePseudoConsole, CreatePseudoConsole, ResizePseudoConsole, COORD, HPCON};
use windows::Win32::System::JobObjects::{AssignProcessToJobObject, TerminateJobObject};
use windows::Win32::System::Pipes::CreatePipe;
use windows::Win32::System::Threading::{
    CreateProcessW, DeleteProcThreadAttributeList, GetExitCodeProcess, InitializeProcThreadAttributeList, ResumeThread, TerminateProcess,
    UpdateProcThreadAttribute, WaitForSingleObject, CREATE_SUSPENDED, EXTENDED_STARTUPINFO_PRESENT, INFINITE, LPPROC_THREAD_ATTRIBUTE_LIST,
    PROCESS_INFORMATION, PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE, STARTF_USESTDHANDLES, STARTUPINFOEXW,
};

/// 端末を閉じたことを `wslc` に伝えてから、強制終了するまでの時間。
const EXIT_GRACE: Duration = Duration::from_secs(3);

fn coord(s: TerminalSize) -> COORD {
    COORD { X: s.cols as i16, Y: s.rows as i16 }
}

/// 擬似コンソール。drop で閉じる（つながっているプロセスには終了が通知される）。
struct Console(HPCON);
impl Drop for Console {
    fn drop(&mut self) {
        unsafe { ClosePseudoConsole(self.0) }
    }
}

/// 継承しないパイプ（読み取り側、書き込み側）。
fn pipe() -> io::Result<(Owned, Owned)> {
    let (mut r, mut w) = (HANDLE::default(), HANDLE::default());
    unsafe { CreatePipe(&mut r, &mut w, None, 0) }.map_err(os_err)?;
    Ok((Owned(r), Owned(w)))
}

/// 擬似コンソールにつないだプロセスを、中断状態で起動する。戻り値は（プロセス、主スレッド）。
fn spawn_attached(pc: &Console, exe: &Path, args: &[OsString]) -> io::Result<(Owned, Owned)> {
    let mut size = 0usize;
    // 1 回目は必要な大きさを得るだけ（失敗が正常）
    let _ = unsafe { InitializeProcThreadAttributeList(None, 1, None, &mut size) };
    let mut buf = vec![0usize; size.div_ceil(std::mem::size_of::<usize>())];
    let list = LPPROC_THREAD_ATTRIBUTE_LIST(buf.as_mut_ptr() as *mut c_void);
    unsafe { InitializeProcThreadAttributeList(Some(list), 1, None, &mut size) }.map_err(os_err)?;

    let mut si = STARTUPINFOEXW::default();
    si.StartupInfo.cb = std::mem::size_of::<STARTUPINFOEXW>() as u32;
    // 自分の標準入出力（サーバーとのパイプ）を子に渡さず、擬似コンソールを使わせる
    si.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
    si.lpAttributeList = list;
    let file: Vec<u16> = exe.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut cmdline = build_command_line(exe, args);
    let mut pi = PROCESS_INFORMATION::default();
    let r = unsafe {
        UpdateProcThreadAttribute(
            list,
            0,
            PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE as usize,
            Some(pc.0 .0 as *const c_void),
            std::mem::size_of::<HPCON>(),
            None,
            None,
        )
        .and_then(|_| {
            CreateProcessW(
                PCWSTR(file.as_ptr()),
                Some(PWSTR(cmdline.as_mut_ptr())),
                None,
                None,
                false,
                EXTENDED_STARTUPINFO_PRESENT | CREATE_SUSPENDED,
                None,
                PCWSTR::null(),
                &si.StartupInfo,
                &mut pi,
            )
        })
    };
    unsafe { DeleteProcThreadAttributeList(list) };
    r.map_err(os_err)?;
    Ok((Owned(pi.hProcess), Owned(pi.hThread)))
}

pub(crate) fn host(size: TerminalSize, exe: &Path, args: &[OsString]) -> io::Result<u32> {
    let (in_r, in_w) = pipe()?;
    let (out_r, out_w) = pipe()?;
    let pc = Console(unsafe { CreatePseudoConsole(coord(size), in_r.0, out_w.0, 0) }.map_err(os_err)?);
    // 擬似コンソールが複製を持つ。残すと閉じたことが伝わらない
    drop((in_r, out_w));

    // 閉じるときに残りの出力が流れるため、最後まで読み続ける（サーバーがいなくなっても読み捨てる）
    let output = std::thread::spawn(move || {
        let (mut r, mut buf) = (PipeReader(out_r), [0u8; 16 * 1024]);
        let mut stdout = io::stdout().lock();
        let mut alive = true;
        while let Ok(n @ 1..) = r.read(&mut buf) {
            alive = alive && stdout.write_all(&buf[..n]).and_then(|_| stdout.flush()).is_ok();
        }
    });

    // 補助プロセスが強制終了されても wslc が残らないように、Job に入れてから動かす
    let job = kill_on_close_job()?;
    let (process, thread) = spawn_attached(&pc, exe, args)?;
    if let Err(e) = unsafe { AssignProcessToJobObject(job.0, process.0) } {
        let _ = unsafe { TerminateProcess(process.0, 1) };
        return Err(os_err(e));
    }
    if unsafe { ResumeThread(thread.0) } == u32::MAX {
        return Err(io::Error::last_os_error());
    }
    drop(thread);

    let (tx, rx) = mpsc::channel();
    pump_input(PipeWriter(in_w), tx.clone());
    std::thread::spawn(move || {
        let process = process; // `Owned` ごと移す（中の HANDLE だけでは Send でない）
        let mut code = 1u32;
        unsafe {
            WaitForSingleObject(process.0, INFINITE);
            let _ = GetExitCodeProcess(process.0, &mut code);
        }
        let _ = tx.send(HostEvent::Exited(code));
    });

    let mut code = 1;
    while let Ok(e) = rx.recv() {
        match e {
            HostEvent::Resize(s) => {
                let _ = unsafe { ResizePseudoConsole(pc.0, coord(s)) };
            }
            HostEvent::Exited(c) => {
                code = c;
                break;
            }
            HostEvent::Closed => {
                drop(pc);
                if let Ok(HostEvent::Exited(c)) = rx.recv_timeout(EXIT_GRACE) {
                    code = c;
                } else {
                    let _ = unsafe { TerminateJobObject(job.0, 1) };
                }
                let _ = output.join();
                return Ok(code);
            }
        }
    }
    drop(pc);
    let _ = output.join();
    Ok(code)
}

//! Windows 実装：ユーザートークンで `CreateProcessAsUserW`（設計書 7.2・7.3 節）。
//!
//! - 標準入出力はパイプ。親側のハンドルは継承しない
//! - 実行ごとに Job Object（`KILL_ON_JOB_CLOSE`）へ所属させ、キャンセル・タイムアウトで子孫ごと終了
//! - 環境は `CreateEnvironmentBlock(token)` ＋ `NO_COLOR=1` ＋ シークレットの値（`WslcCommand::secret_env`）
//!
//! 実機での確認は設計書 12 章の V-02・V-03・V-08 を参照。

use crate::spawn::{ChildProc, Identity, Spawner};
use std::ffi::{c_void, OsStr, OsString};
use std::io::{self, Read, Write};
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::sync::Arc;
use windows::core::{BOOL, PCWSTR, PWSTR};
use windows::Win32::Foundation::{
    CloseHandle, SetHandleInformation, ERROR_BROKEN_PIPE, HANDLE, HANDLE_FLAGS, HANDLE_FLAG_INHERIT, WAIT_OBJECT_0,
};
use windows::Win32::Security::SECURITY_ATTRIBUTES;
use windows::Win32::Storage::FileSystem::{ReadFile, WriteFile};
use windows::Win32::System::Environment::{CreateEnvironmentBlock, DestroyEnvironmentBlock};
use windows::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation, SetInformationJobObject, TerminateJobObject,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
};
use windows::Win32::System::Pipes::CreatePipe;
use windows::Win32::System::Threading::{
    CreateProcessAsUserW, GetExitCodeProcess, ResumeThread, WaitForSingleObject, CREATE_NO_WINDOW, CREATE_SUSPENDED,
    CREATE_UNICODE_ENVIRONMENT, INFINITE, PROCESS_INFORMATION, STARTF_USESTDHANDLES, STARTUPINFOW,
};
use wslc_commands::{SecretText, WslcCommand};
use zeroize::Zeroizing;

/// 所有するハンドル。スレッド間で渡せるようにする。
pub(crate) struct Owned(pub(crate) HANDLE);
unsafe impl Send for Owned {}
unsafe impl Sync for Owned {}
impl Drop for Owned {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

pub(crate) struct PipeReader(pub(crate) Owned);
impl Read for PipeReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let mut n = 0u32;
        match unsafe { ReadFile((self.0).0, Some(buf), Some(&mut n), None) } {
            Ok(()) => Ok(n as usize),
            Err(e) if e.code() == ERROR_BROKEN_PIPE.to_hresult() => Ok(0),
            Err(e) => Err(io::Error::from_raw_os_error(e.code().0 & 0xFFFF)),
        }
    }
}

pub(crate) struct PipeWriter(pub(crate) Owned);
impl Write for PipeWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let mut n = 0u32;
        unsafe { WriteFile((self.0).0, Some(buf), Some(&mut n), None) }.map_err(|e| io::Error::from_raw_os_error(e.code().0 & 0xFFFF))?;
        Ok(n as usize)
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

pub(crate) fn os_err(e: windows::core::Error) -> io::Error {
    io::Error::from_raw_os_error(e.code().0 & 0xFFFF)
}

/// 閉じると中のプロセスが子孫ごと終わる Job。
pub(crate) fn kill_on_close_job() -> io::Result<Owned> {
    let job = Owned(unsafe { CreateJobObjectW(None, PCWSTR::null()) }.map_err(os_err)?);
    let mut limit = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    limit.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    unsafe {
        SetInformationJobObject(
            job.0,
            JobObjectExtendedLimitInformation,
            &limit as *const _ as *const c_void,
            std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        )
    }
    .map_err(os_err)?;
    Ok(job)
}

/// 継承可能な書き込み側（子が使う）と、継承しない読み取り側（親が使う）のパイプ。
fn pipe(child_reads: bool) -> io::Result<(Owned, Owned)> {
    let sa = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: std::ptr::null_mut(),
        bInheritHandle: BOOL(1),
    };
    let (mut r, mut w) = (HANDLE::default(), HANDLE::default());
    unsafe { CreatePipe(&mut r, &mut w, Some(&sa), 0) }.map_err(os_err)?;
    let (r, w) = (Owned(r), Owned(w));
    // 親側の端は継承させない
    let parent = if child_reads { &w } else { &r };
    unsafe { SetHandleInformation(parent.0, HANDLE_FLAG_INHERIT.0, HANDLE_FLAGS(0)) }.map_err(os_err)?;
    Ok((r, w))
}

/// Windows の引用規則で 1 引数をエスケープ（CommandLineToArgvW と整合）。
pub fn quote_arg(arg: &OsStr, out: &mut Vec<u16>) {
    let w: Vec<u16> = arg.encode_wide().collect();
    let needs =
        w.is_empty() || w.iter().any(|&c| c == b' ' as u16 || c == b'\t' as u16 || c == b'"' as u16 || c == b'\n' as u16 || c == 0x0B);
    if !needs {
        out.extend(w);
        return;
    }
    out.push(b'"' as u16);
    let mut backslashes = 0usize;
    for c in w {
        if c == b'\\' as u16 {
            backslashes += 1;
        } else if c == b'"' as u16 {
            out.extend(std::iter::repeat_n(b'\\' as u16, backslashes * 2 + 1));
            out.push(c);
            backslashes = 0;
        } else {
            out.extend(std::iter::repeat_n(b'\\' as u16, backslashes));
            out.push(c);
            backslashes = 0;
        }
    }
    out.extend(std::iter::repeat_n(b'\\' as u16, backslashes * 2));
    out.push(b'"' as u16);
}

pub fn build_command_line(exe: &Path, args: &[OsString]) -> Vec<u16> {
    let mut v = Vec::new();
    quote_arg(exe.as_os_str(), &mut v);
    for a in args {
        v.push(b' ' as u16);
        quote_arg(a, &mut v);
    }
    v.push(0);
    v
}

/// ユーザーの環境ブロックに `NO_COLOR=1` とシークレットの値を足したものを作る（UTF-16、末尾は二重 NUL）。
/// 秘密を含むため、使い終わったら消去する。
fn environment_block(token: HANDLE, secrets: &[(String, SecretText)]) -> io::Result<Zeroizing<Vec<u16>>> {
    let mut p: *mut c_void = std::ptr::null_mut();
    unsafe { CreateEnvironmentBlock(&mut p, Some(token), false) }.map_err(os_err)?;
    let mut v: Vec<u16> = Vec::new();
    unsafe {
        let mut q = p as *const u16;
        while *q != 0 {
            let len = (0..).take_while(|i| *q.add(*i) != 0).count();
            let entry = std::slice::from_raw_parts(q, len);
            // 同じ名前が 2 つあると先のほうが使われるため、足すものは元のブロックから除く
            if !overridden(entry, secrets) {
                v.extend_from_slice(entry);
                v.push(0);
            }
            q = q.add(len + 1);
        }
        let _ = DestroyEnvironmentBlock(p);
    }
    v.extend("NO_COLOR=1".encode_utf16());
    v.push(0);
    Ok(append_secrets(v, secrets))
}

/// `名前=値` の名前が、足すものの中にあるか（大文字と小文字は区別しない）。
fn overridden(entry: &[u16], secrets: &[(String, SecretText)]) -> bool {
    let entry = String::from_utf16_lossy(entry);
    entry.split_once('=').is_some_and(|(name, _)| secrets.iter().any(|(k, _)| k.eq_ignore_ascii_case(name)))
}

/// `名前=値` を 1 つずつ NUL で終えて足し、最後にブロックの終端の NUL を付ける。
fn append_secrets(mut v: Vec<u16>, secrets: &[(String, SecretText)]) -> Zeroizing<Vec<u16>> {
    // 途中の再確保で秘密の写しが残らないように、先に確保する
    v.reserve_exact(secrets.iter().map(|(k, s)| k.len() + s.expose().len() + 2).sum::<usize>() + 1);
    for (k, s) in secrets {
        v.extend(k.encode_utf16());
        v.push(b'=' as u16);
        v.extend(s.expose().encode_utf16());
        v.push(0);
    }
    v.push(0);
    Zeroizing::new(v)
}

#[derive(Debug, Default, Clone)]
pub struct WinSpawner;

impl Spawner for WinSpawner {
    fn spawn(&self, id: &Identity, path: &Path, cmd: &WslcCommand) -> io::Result<ChildProc> {
        if id.token == 0 {
            return Err(io::Error::new(io::ErrorKind::PermissionDenied, "ユーザートークンがありません"));
        }
        let token = HANDLE(id.token as *mut c_void);
        let (in_r, in_w) = pipe(true)?;
        let (out_r, out_w) = pipe(false)?;
        let (err_r, err_w) = pipe(false)?;

        let mut si = STARTUPINFOW { cb: std::mem::size_of::<STARTUPINFOW>() as u32, dwFlags: STARTF_USESTDHANDLES, ..Default::default() };
        si.hStdInput = in_r.0;
        si.hStdOutput = out_w.0;
        si.hStdError = err_w.0;

        let mut cmdline = build_command_line(path, &cmd.args);
        let exe: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
        let env = environment_block(token, &cmd.secret_env)?;
        let cwd: Option<Vec<u16>> = id.profile_dir.as_ref().map(|d| d.as_os_str().encode_wide().chain(Some(0)).collect());

        // 子孫ごと終了できるよう、中断状態で作って Job に入れてから再開する
        let job = kill_on_close_job()?;

        let mut pi = PROCESS_INFORMATION::default();
        unsafe {
            CreateProcessAsUserW(
                Some(token),
                PCWSTR(exe.as_ptr()),
                Some(PWSTR(cmdline.as_mut_ptr())),
                None,
                None,
                true,
                CREATE_NO_WINDOW | CREATE_UNICODE_ENVIRONMENT | CREATE_SUSPENDED,
                Some(env.as_ptr() as *const c_void),
                cwd.as_ref().map_or(PCWSTR::null(), |c| PCWSTR(c.as_ptr())),
                &si,
                &mut pi,
            )
        }
        .map_err(os_err)?;
        let (process, thread) = (Owned(pi.hProcess), Owned(pi.hThread));
        // 子側の端は親では不要。閉じないと EOF が届かない
        drop((in_r, out_w, err_w));

        unsafe { AssignProcessToJobObject(job.0, process.0) }.map_err(os_err)?;
        if unsafe { ResumeThread(thread.0) } == u32::MAX {
            return Err(io::Error::last_os_error());
        }
        drop(thread);

        let job = Arc::new(job);
        let process = Arc::new(process);
        let kill_job = job.clone();
        let wait_proc = process.clone();
        Ok(ChildProc {
            stdin: Some(Box::new(PipeWriter(in_w))),
            stdout: Some(Box::new(PipeReader(out_r))),
            stderr: Some(Box::new(PipeReader(err_r))),
            killer: Arc::new(move || unsafe {
                let _ = TerminateJobObject(kill_job.0, 1);
            }),
            waiter: Some(Box::new(move || {
                let _keep_job = job; // 終了後に Job を閉じる
                unsafe {
                    if WaitForSingleObject(wait_proc.0, INFINITE) != WAIT_OBJECT_0 {
                        return None;
                    }
                    let mut code = 0u32;
                    GetExitCodeProcess(wait_proc.0, &mut code).ok()?;
                    Some(code)
                }
            })),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn q(s: &str) -> String {
        let mut v = Vec::new();
        quote_arg(OsStr::new(s), &mut v);
        String::from_utf16(&v).unwrap()
    }

    #[test]
    fn secrets_are_appended_to_environment_block() {
        let base: Vec<u16> = "A=1\0".encode_utf16().collect();
        let text = |s: &[(String, SecretText)]| String::from_utf16(&append_secrets(base.clone(), s)).unwrap();
        assert_eq!(text(&[]), "A=1\0\0");
        assert_eq!(
            text(&[("K".into(), SecretText::new("値 1".into())), ("L".into(), SecretText::new("2".into()))]),
            "A=1\0K=値 1\0L=2\0\0"
        );
        let has = |e: &str| overridden(&e.encode_utf16().collect::<Vec<_>>(), &[("SSH_ASKPASS".into(), SecretText::new("x".into()))]);
        assert!(has("ssh_askpass=old") && !has("PATH=SSH_ASKPASS") && !has("=C:=C:\\"));
    }

    #[test]
    fn quoting() {
        assert_eq!(q("abc"), "abc");
        assert_eq!(q(""), "\"\"");
        assert_eq!(q("a b"), "\"a b\"");
        assert_eq!(q("a\"b"), "\"a\\\"b\"");
        assert_eq!(q("a b\\"), "\"a b\\\\\"");
        assert_eq!(q("a;b&c"), "a;b&c");
    }
}

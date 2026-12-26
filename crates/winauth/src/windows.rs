//! `LogonUserW` による本番認証（設計書 8 章）。実機での確認項目は V-01（昇格状態）・V-02・V-08。

use crate::{split_account, AuthError, Authenticator, LogonRequest, LogonType, UserContext};
use std::ffi::c_void;
use std::net::{IpAddr, SocketAddr};
use windows::core::{BOOL, PCWSTR, PWSTR};
use windows::Win32::Foundation::{
    CloseHandle, LocalFree, ERROR_ACCOUNT_DISABLED, ERROR_ACCOUNT_LOCKED_OUT, ERROR_ACCOUNT_RESTRICTION, ERROR_LOGON_FAILURE,
    ERROR_LOGON_TYPE_NOT_GRANTED, ERROR_PASSWORD_EXPIRED, ERROR_PASSWORD_MUST_CHANGE, HANDLE, HLOCAL,
};
use windows::Win32::NetworkManagement::IpHelper::{
    GetExtendedTcpTable, MIB_TCP6TABLE_OWNER_PID, MIB_TCPTABLE_OWNER_PID, TCP_TABLE_OWNER_PID_CONNECTIONS,
};
use windows::Win32::Networking::WinSock::{AF_INET, AF_INET6};
use windows::Win32::Security::Authorization::ConvertSidToStringSidW;
use windows::Win32::Security::{
    CheckTokenMembership, CreateWellKnownSid, DuplicateTokenEx, GetTokenInformation, LogonUserW, LookupAccountNameW, LookupAccountSidW,
    SecurityImpersonation, TokenElevation, TokenElevationType, TokenElevationTypeFull, TokenElevationTypeLimited, TokenImpersonation,
    TokenLinkedToken, TokenPrimary, TokenUser, WinBuiltinAdministratorsSid, LOGON32_LOGON_BATCH, LOGON32_LOGON_INTERACTIVE,
    LOGON32_PROVIDER_DEFAULT, PSID, SID_NAME_USE, TOKEN_ACCESS_MASK, TOKEN_ALL_ACCESS, TOKEN_ELEVATION, TOKEN_ELEVATION_TYPE,
    TOKEN_LINKED_TOKEN, TOKEN_QUERY, TOKEN_USER,
};
use windows::Win32::System::RemoteDesktop::ProcessIdToSessionId;
use windows::Win32::System::RemoteDesktop::{
    WTSActive, WTSDisconnected, WTSEnumerateSessionsW, WTSFreeMemory, WTSQueryUserToken, WTS_SESSION_INFOW,
};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION};
use windows::Win32::UI::Shell::{GetUserProfileDirectoryW, LoadUserProfileW, UnloadUserProfile, PROFILEINFOW};
use wslc_runner::Identity;
use zeroize::Zeroize;

struct Token(HANDLE);
unsafe impl Send for Token {}
unsafe impl Sync for Token {}
impl Drop for Token {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

/// UserContext が保持し、drop でプロファイルのアンロードとトークンの解放を行う（S3）。
struct Guard {
    token: Token,
    profile: HANDLE,
}
unsafe impl Send for Guard {}
unsafe impl Sync for Guard {}
impl Drop for Guard {
    fn drop(&mut self) {
        unsafe {
            if !self.profile.is_invalid() {
                let _ = UnloadUserProfile(self.token.0, self.profile);
            }
        }
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

fn dup(token: HANDLE, primary: bool) -> windows::core::Result<Token> {
    let mut out = HANDLE::default();
    unsafe {
        DuplicateTokenEx(
            token,
            TOKEN_ACCESS_MASK(TOKEN_ALL_ACCESS.0),
            None,
            SecurityImpersonation,
            if primary { TokenPrimary } else { TokenImpersonation },
            &mut out,
        )?
    };
    Ok(Token(out))
}

fn token_info<T>(token: HANDLE, class: windows::Win32::Security::TOKEN_INFORMATION_CLASS) -> windows::core::Result<Vec<u8>> {
    let mut len = 0u32;
    unsafe {
        let _ = GetTokenInformation(token, class, None, 0, &mut len);
    }
    let mut buf = vec![0u8; (len as usize).max(std::mem::size_of::<T>())];
    unsafe { GetTokenInformation(token, class, Some(buf.as_mut_ptr() as *mut c_void), buf.len() as u32, &mut len)? };
    Ok(buf)
}

fn elevation_type(token: HANDLE) -> windows::core::Result<TOKEN_ELEVATION_TYPE> {
    let b = token_info::<TOKEN_ELEVATION_TYPE>(token, TokenElevationType)?;
    Ok(TOKEN_ELEVATION_TYPE(i32::from_ne_bytes(b[..4].try_into().unwrap())))
}

fn is_member(imp_token: HANDLE, sid: PSID) -> bool {
    let mut r = BOOL(0);
    unsafe { CheckTokenMembership(Some(imp_token), sid, &mut r) }.is_ok() && r.as_bool()
}

fn builtin_admins_sid() -> Vec<u8> {
    let mut len = 0u32;
    unsafe {
        let _ = CreateWellKnownSid(WinBuiltinAdministratorsSid, None, None, &mut len);
    }
    let mut buf = vec![0u8; len as usize];
    unsafe {
        let _ = CreateWellKnownSid(WinBuiltinAdministratorsSid, None, Some(PSID(buf.as_mut_ptr() as *mut c_void)), &mut len);
    }
    buf
}

fn group_sid(name: &str) -> Option<Vec<u8>> {
    let n = wide(name);
    let (mut sl, mut dl, mut us) = (0u32, 0u32, SID_NAME_USE::default());
    unsafe {
        let _ = LookupAccountNameW(PCWSTR::null(), PCWSTR(n.as_ptr()), None, &mut sl, None, &mut dl, &mut us);
    }
    if sl == 0 {
        return None;
    }
    let mut sid = vec![0u8; sl as usize];
    let mut dom = vec![0u16; dl as usize];
    unsafe {
        LookupAccountNameW(
            PCWSTR::null(),
            PCWSTR(n.as_ptr()),
            Some(PSID(sid.as_mut_ptr() as *mut c_void)),
            &mut sl,
            Some(PWSTR(dom.as_mut_ptr())),
            &mut dl,
            &mut us,
        )
        .ok()?;
    }
    Some(sid)
}

fn sid_string(token: HANDLE) -> windows::core::Result<String> {
    let b = token_info::<TOKEN_USER>(token, TokenUser)?;
    let tu = unsafe { &*(b.as_ptr() as *const TOKEN_USER) };
    let mut p = PWSTR::null();
    unsafe { ConvertSidToStringSidW(tu.User.Sid, &mut p)? };
    let s = unsafe { p.to_string().unwrap_or_default() };
    unsafe {
        let _ = LocalFree(Some(HLOCAL(p.0 as *mut c_void)));
    }
    Ok(s)
}

fn profile_dir(token: HANDLE) -> Option<std::path::PathBuf> {
    let mut len = 0u32;
    unsafe {
        let _ = GetUserProfileDirectoryW(token, None, &mut len);
    }
    if len == 0 {
        return None;
    }
    let mut buf = vec![0u16; len as usize];
    unsafe { GetUserProfileDirectoryW(token, Some(PWSTR(buf.as_mut_ptr())), &mut len).ok()? };
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    Some(String::from_utf16_lossy(&buf[..end]).into())
}

#[derive(Debug, Clone)]
pub struct WindowsAuthenticator {
    pub allowed_group: String,
    pub logon_type: LogonType,
    pub allow_admin_mode: bool,
}

impl WindowsAuthenticator {
    fn logon_blocking(&self, req: LogonRequest) -> Result<UserContext, AuthError> {
        let (user, domain) = split_account(&req.account);
        let admin_mode = req.admin_mode;
        let mut pw = wide(&req.password);
        let (u, d) = (wide(&user), wide(domain.as_deref().unwrap_or(".")));
        let mut raw = HANDLE::default();
        let r = unsafe {
            LogonUserW(
                PCWSTR(u.as_ptr()),
                PCWSTR(d.as_ptr()),
                PCWSTR(pw.as_ptr()),
                match self.logon_type {
                    LogonType::Interactive => LOGON32_LOGON_INTERACTIVE,
                    LogonType::Batch => LOGON32_LOGON_BATCH,
                },
                LOGON32_PROVIDER_DEFAULT,
                &mut raw,
            )
        };
        pw.zeroize(); // 受信後ただちに消去（S2）
        drop(req); // Zeroizing<String> もここで消える
        if let Err(e) = r {
            let code = (e.code().0 & 0xFFFF) as u32;
            return Err(if code == ERROR_LOGON_FAILURE.0 || code == ERROR_PASSWORD_EXPIRED.0 || code == ERROR_PASSWORD_MUST_CHANGE.0 {
                AuthError::InvalidCredentials
            } else if [ERROR_LOGON_TYPE_NOT_GRANTED.0, ERROR_ACCOUNT_RESTRICTION.0, ERROR_ACCOUNT_DISABLED.0, ERROR_ACCOUNT_LOCKED_OUT.0]
                .contains(&code)
            {
                AuthError::NotAllowed
            } else {
                AuthError::Other(format!("LogonUserW: Win32 エラー {code}"))
            });
        }
        let logon = Token(raw);

        // 許可グループ（権限は偽装トークンで確認する）
        let imp = dup(logon.0, false).map_err(|e| AuthError::Other(e.to_string()))?;
        let gsid = group_sid(&self.allowed_group)
            .ok_or_else(|| AuthError::Other(format!("許可グループ {} が存在しません", self.allowed_group)))?;
        if !is_member(imp.0, PSID(gsid.as_ptr() as *mut c_void)) {
            return Err(AuthError::NotAllowed);
        }

        // UAC：制限／昇格の 2 つのトークンを整理する（8.5 節。実機確認 V-01）
        let et = elevation_type(logon.0).map_err(|e| AuthError::Other(e.to_string()))?;
        let linked = |t: HANDLE| -> Option<Token> {
            let b = token_info::<TOKEN_LINKED_TOKEN>(t, TokenLinkedToken).ok()?;
            let h = unsafe { (*(b.as_ptr() as *const TOKEN_LINKED_TOKEN)).LinkedToken };
            Some(Token(h))
        };
        let admins = builtin_admins_sid();
        let admin_sid = PSID(admins.as_ptr() as *mut c_void);
        let (limited, full): (Token, Option<Token>) = if et == TokenElevationTypeLimited {
            (logon, linked(imp.0))
        } else if et == TokenElevationTypeFull {
            let l = linked(imp.0);
            match l {
                Some(l) => (l, Some(logon)),
                None => (logon, None),
            }
        } else {
            (logon, None) // 昇格なし（標準ユーザー）または UAC 無効
        };
        let full_for_check = full.as_ref().unwrap_or(&limited);
        let full_imp = dup(full_for_check.0, false).map_err(|e| AuthError::Other(e.to_string()))?;
        let is_admin = is_member(full_imp.0, admin_sid);

        if admin_mode && !(self.allow_admin_mode && is_admin) {
            return Err(AuthError::NotAllowed);
        }
        let elevated = admin_mode && is_admin;
        // 既定は制限（非昇格）トークン。管理者モードのときだけ昇格トークン
        let chosen = if elevated { full.as_ref().unwrap_or(&limited) } else { &limited };
        let primary = dup(chosen.0, true).map_err(|e| AuthError::Other(e.to_string()))?;

        let sid = sid_string(primary.0).map_err(|e| AuthError::Other(e.to_string()))?;
        let mut up = wide(&user);
        let mut pi =
            PROFILEINFOW { dwSize: std::mem::size_of::<PROFILEINFOW>() as u32, lpUserName: PWSTR(up.as_mut_ptr()), ..Default::default() };
        // wslc はユーザープロファイル（LocalAppData）に状態を持つため、起動前にロード必須（P5）
        unsafe { LoadUserProfileW(primary.0, &mut pi) }.map_err(|e| AuthError::Other(format!("LoadUserProfileW: {e}")))?;
        let dir = profile_dir(primary.0);
        let account = match domain.as_deref() {
            Some(d) if !d.is_empty() => format!("{d}\\{user}"),
            _ => user.clone(),
        };
        let identity = Identity { account: account.clone(), token: primary.0 .0 as isize, profile_dir: dir, remote: None };
        let guard = Guard { token: primary, profile: pi.hProfile };
        Ok(UserContext::new(sid, account, &user, elevated, is_admin, identity, Box::new(guard)))
    }
}

impl Authenticator for WindowsAuthenticator {
    async fn logon(&self, req: LogonRequest) -> Result<UserContext, AuthError> {
        let me = self.clone();
        tokio::task::spawn_blocking(move || me.logon_blocking(req)).await.map_err(|e| AuthError::Other(e.to_string()))?
    }
}

/// このプロセス自身のトークンについて（昇格しているか, SID 文字列）。単体モードの表示用。
pub fn current_process_info() -> (bool, String) {
    let mut t = HANDLE::default();
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut t) }.is_err() {
        return (false, String::new());
    }
    let tok = Token(t);
    let elevated = token_info::<TOKEN_ELEVATION>(tok.0, TokenElevation)
        .ok()
        .and_then(|b| b.get(..4).map(|x| u32::from_ne_bytes(x.try_into().unwrap()) != 0))
        .unwrap_or(false);
    (elevated, sid_string(tok.0).unwrap_or_default())
}

/// Windows にサインインしているユーザーの端末セッション ID（接続中・切断中）。
pub fn signed_in_sessions() -> Vec<u32> {
    let mut p: *mut WTS_SESSION_INFOW = std::ptr::null_mut();
    let mut n = 0u32;
    if unsafe { WTSEnumerateSessionsW(None, 0, 1, &mut p, &mut n) }.is_err() || p.is_null() {
        return vec![];
    }
    let list = unsafe { std::slice::from_raw_parts(p, n as usize) };
    let ids =
        list.iter().filter(|s| s.SessionId != 0 && (s.State == WTSActive || s.State == WTSDisconnected)).map(|s| s.SessionId).collect();
    unsafe { WTSFreeMemory(p as *mut c_void) };
    ids
}

/// トークンのユーザー名 (user, domain)。
fn token_account(token: HANDLE) -> windows::core::Result<(String, String)> {
    let b = token_info::<TOKEN_USER>(token, TokenUser)?;
    let sid = unsafe { (*(b.as_ptr() as *const TOKEN_USER)).User.Sid };
    let (mut nl, mut dl, mut us) = (0u32, 0u32, SID_NAME_USE::default());
    unsafe {
        let _ = LookupAccountSidW(PCWSTR::null(), sid, None, &mut nl, None, &mut dl, &mut us);
    }
    let mut name = vec![0u16; nl.max(1) as usize];
    let mut dom = vec![0u16; dl.max(1) as usize];
    unsafe {
        LookupAccountSidW(PCWSTR::null(), sid, Some(PWSTR(name.as_mut_ptr())), &mut nl, Some(PWSTR(dom.as_mut_ptr())), &mut dl, &mut us)?
    };
    let s = |v: &[u16]| String::from_utf16_lossy(&v[..v.iter().position(|&c| c == 0).unwrap_or(v.len())]);
    Ok((s(&name), s(&dom)))
}

/// ループバック接続の相手側ソケット（ローカル `peer`、リモートのポート `server_port`）を持つプロセスの ID。
fn peer_pid(peer: SocketAddr, server_port: u16) -> Option<u32> {
    let peer_ip = peer.ip().to_canonical();
    let family = if peer_ip.is_ipv4() { AF_INET.0 } else { AF_INET6.0 } as u32;
    let mut len = 0u32;
    unsafe {
        let _ = GetExtendedTcpTable(None, &mut len, false, family, TCP_TABLE_OWNER_PID_CONNECTIONS, 0);
    }
    // 2 回の呼び出しの間に接続が増えても収まるように余裕を持たせる。u64 はアライメントのため
    len += 16 * 1024;
    let mut buf = vec![0u64; (len as usize).div_ceil(8)];
    let r =
        unsafe { GetExtendedTcpTable(Some(buf.as_mut_ptr() as *mut c_void), &mut len, false, family, TCP_TABLE_OWNER_PID_CONNECTIONS, 0) };
    if r != 0 {
        return None;
    }
    // ポートはネットワークバイトオーダーで下位 16 ビットに入る
    let port = |v: u32| u16::from_be(v as u16);
    if peer_ip.is_ipv4() {
        let t = buf.as_ptr() as *const MIB_TCPTABLE_OWNER_PID;
        let rows = unsafe { std::slice::from_raw_parts((*t).table.as_ptr(), (*t).dwNumEntries as usize) };
        rows.iter()
            .find(|r| {
                IpAddr::from(r.dwLocalAddr.to_ne_bytes()) == peer_ip
                    && port(r.dwLocalPort) == peer.port()
                    && IpAddr::from(r.dwRemoteAddr.to_ne_bytes()).is_loopback()
                    && port(r.dwRemotePort) == server_port
            })
            .map(|r| r.dwOwningPid)
    } else {
        let t = buf.as_ptr() as *const MIB_TCP6TABLE_OWNER_PID;
        let rows = unsafe { std::slice::from_raw_parts((*t).table.as_ptr(), (*t).dwNumEntries as usize) };
        rows.iter()
            .find(|r| {
                IpAddr::from(r.ucLocalAddr) == peer_ip
                    && port(r.dwLocalPort) == peer.port()
                    && IpAddr::from(r.ucRemoteAddr).is_loopback()
                    && port(r.dwRemotePort) == server_port
            })
            .map(|r| r.dwOwningPid)
    }
}

/// プロセスの持ち主の SID と端末セッション ID。
fn process_owner(pid: u32) -> windows::core::Result<(String, u32)> {
    let process = Token(unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid)? });
    let mut raw = HANDLE::default();
    unsafe { OpenProcessToken(process.0, TOKEN_QUERY, &mut raw)? };
    let token = Token(raw);
    let mut session = 0u32;
    unsafe { ProcessIdToSessionId(pid, &mut session)? };
    Ok((sid_string(token.0)?, session))
}

/// 「現在のユーザーで接続」：ループバックで接続してきたプロセスの持ち主を特定し、本人の実行コンテキストを作る。
/// サービス（LocalSystem）からだけ使える。パスワードは扱わない。
///
/// - 接続元プロセスの持ち主と、その端末セッションにサインインしているユーザーが同じときだけ通す
///   （`runas` で起動したブラウザーやセッション 0 のサービスは拒否する）
/// - トークンは [`session_user`] と同じ（非昇格、許可グループのメンバーだけ）
pub fn peer_user(peer: SocketAddr, server_port: u16, allowed_group: &str) -> Result<UserContext, AuthError> {
    let pid = peer_pid(peer, server_port).ok_or_else(|| AuthError::Other("接続元のプロセスが見つかりません".into()))?;
    let (sid, session) = process_owner(pid).map_err(|e| AuthError::Other(format!("接続元プロセス {pid} を確認できません: {e}")))?;
    // 確認の間にプロセス ID が再利用されていないこと
    if peer_pid(peer, server_port) != Some(pid) {
        return Err(AuthError::Other("接続元のプロセスが変わりました".into()));
    }
    if session == 0 {
        return Err(AuthError::NotAllowed);
    }
    let ctx = session_user(session, allowed_group)?;
    if ctx.sid != sid {
        return Err(AuthError::NotAllowed);
    }
    Ok(ctx)
}

/// Windows にサインインしている本人のトークン（`WTSQueryUserToken`）から実行コンテキストを作る。
/// サービス（LocalSystem）からだけ使える。コンテナの自動起動に使い、パスワードは扱わない。
///
/// - 得られるのはサインインで作られた通常のトークン（UAC が有効なら制限トークン）。昇格トークンは使わない
/// - 許可グループに属していなければ `NotAllowed`
/// - プロファイルはサインインで読み込まれているため、ここでは読み込まない
pub fn session_user(session_id: u32, allowed_group: &str) -> Result<UserContext, AuthError> {
    let mut raw = HANDLE::default();
    unsafe { WTSQueryUserToken(session_id, &mut raw) }.map_err(|e| AuthError::Other(format!("WTSQueryUserToken: {e}")))?;
    let token = Token(raw);
    let imp = dup(token.0, false).map_err(|e| AuthError::Other(e.to_string()))?;
    let gsid = group_sid(allowed_group).ok_or_else(|| AuthError::Other(format!("許可グループ {allowed_group} が存在しません")))?;
    if !is_member(imp.0, PSID(gsid.as_ptr() as *mut c_void)) {
        return Err(AuthError::NotAllowed);
    }
    let primary = dup(token.0, true).map_err(|e| AuthError::Other(e.to_string()))?;
    let sid = sid_string(primary.0).map_err(|e| AuthError::Other(e.to_string()))?;
    let (user, domain) = token_account(primary.0).map_err(|e| AuthError::Other(format!("LookupAccountSidW: {e}")))?;
    let account = if domain.is_empty() { user.clone() } else { format!("{domain}\\{user}") };
    let identity = Identity { account: account.clone(), token: primary.0 .0 as isize, profile_dir: profile_dir(primary.0), remote: None };
    let guard = Guard { token: primary, profile: HANDLE::default() };
    Ok(UserContext::new(sid, account, &user, false, false, identity, Box::new(guard)))
}

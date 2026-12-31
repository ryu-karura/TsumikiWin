//! サインインしていない間の、本人のトークン（`docs/RUNTIME.md` 5.3 節）。サービス（LocalSystem）からだけ作れる。
//!
//! パスワードを使わずに S4U でログオンし、昇格していれば外す。昇格したままだと、`wslc` は管理者用の別の置き場を使う。

use crate::windows::{dup, is_admin_user, is_elevated, profile_dir, sid_string, wide, Guard, Token};
use crate::UserContext;
use std::ffi::c_void;
use windows::core::{PCWSTR, PSTR, PWSTR};
use windows::Win32::Foundation::{
    LocalFree, ERROR_ACCOUNT_DISABLED, ERROR_ACCOUNT_EXPIRED, ERROR_ACCOUNT_LOCKED_OUT, ERROR_ACCOUNT_RESTRICTION,
    ERROR_INVALID_LOGON_HOURS, ERROR_LOGON_TYPE_NOT_GRANTED, HANDLE, HLOCAL, LUID, NTSTATUS,
};
use windows::Win32::Security::Authentication::Identity::{
    LsaDeregisterLogonProcess, LsaFreeReturnBuffer, LsaLogonUser, LsaLookupAuthenticationPackage, LsaNtStatusToWinError,
    LsaRegisterLogonProcess, MsV1_0S4ULogon, LSA_STRING, LSA_UNICODE_STRING, MSV1_0_S4U_LOGON, MSV1_0_S4U_LOGON_FLAG_CHECK_LOGONHOURS,
    SECURITY_LOGON_TYPE,
};
use windows::Win32::Security::Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, ConvertStringSidToSidW};
use windows::Win32::Security::{
    AllocateLocallyUniqueId, CreateRestrictedToken, GetLengthSid, GetSecurityDescriptorDacl, LookupAccountSidW, SetTokenInformation,
    SidTypeUser, TokenDefaultDacl, TokenIntegrityLevel, TokenOwner, LUA_TOKEN, PSECURITY_DESCRIPTOR, PSID, QUOTA_LIMITS,
    SID_AND_ATTRIBUTES, SID_NAME_USE, TOKEN_DEFAULT_DACL, TOKEN_MANDATORY_LABEL, TOKEN_OWNER, TOKEN_SOURCE,
};
use windows::Win32::System::SystemServices::SE_GROUP_INTEGRITY;
use windows::Win32::UI::Shell::{LoadUserProfileW, PROFILEINFOW};
use wslc_runner::Identity;

/// `LocalFree` で返すもの。
struct Local(*mut c_void);
impl Drop for Local {
    fn drop(&mut self) {
        unsafe {
            let _ = LocalFree(Some(HLOCAL(self.0)));
        }
    }
}
fn parse_sid(sid: &str) -> windows::core::Result<Local> {
    let (s, mut out) = (wide(sid), PSID::default());
    unsafe { ConvertStringSidToSidW(PCWSTR(s.as_ptr()), &mut out)? };
    Ok(Local(out.0))
}

/// この PC のローカルアカウントの名前（ユーザー, PC）。ほかの種類のアカウントはエラー。
pub fn local_account(sid: &str) -> Result<(String, String), String> {
    let e = |e: windows::core::Error| format!("アカウントを確認できません: {e}");
    let p = parse_sid(sid).map_err(e)?;
    let (mut name, mut domain) = (vec![0u16; 256], vec![0u16; 256]);
    let (mut n, mut d, mut kind) = (name.len() as u32, domain.len() as u32, SID_NAME_USE::default());
    unsafe {
        LookupAccountSidW(
            PCWSTR::null(),
            PSID(p.0),
            Some(PWSTR(name.as_mut_ptr())),
            &mut n,
            Some(PWSTR(domain.as_mut_ptr())),
            &mut d,
            &mut kind,
        )
    }
    .map_err(e)?;
    let (name, domain) = (String::from_utf16_lossy(&name[..n as usize]), String::from_utf16_lossy(&domain[..d as usize]));
    let pc = std::env::var("COMPUTERNAME").unwrap_or_default();
    if kind != SidTypeUser || pc.is_empty() || !domain.eq_ignore_ascii_case(&pc) {
        return Err("この PC のローカルアカウントだけが使えます（ドメインと、職場・学校のアカウントは使えません）".into());
    }
    Ok((name, domain))
}

/// `sid` のユーザー本人の、昇格していないトークンを作る。使い終わったら捨てる。
pub fn s4u_user(sid: &str) -> Result<UserContext, String> {
    let (user, domain) = local_account(sid)?;
    let full = s4u_logon(&user, &domain)?;
    let e = |what: &'static str| move |e: windows::core::Error| format!("{what}: {e}");
    let actual = sid_string(full.0).map_err(e("トークンのユーザーを確認できません"))?;
    if actual != sid {
        return Err("別のユーザーのトークンが作られたため、使いませんでした".into());
    }
    let is_admin = is_admin_user(full.0).unwrap_or(false);
    let limited = drop_elevation(&full, sid).map_err(e("昇格を外せません"))?;
    if is_elevated(limited.0).map_err(e("昇格の有無を確認できません"))? {
        return Err("昇格を外せなかったため、使いませんでした".into());
    }
    let mut name = wide(&user);
    let mut pi =
        PROFILEINFOW { dwSize: std::mem::size_of::<PROFILEINFOW>() as u32, lpUserName: PWSTR(name.as_mut_ptr()), ..Default::default() };
    unsafe { LoadUserProfileW(full.0, &mut pi) }.map_err(e("ユーザーのプロファイルを読み込めません"))?;
    // プロファイルは、読み込んだときのトークンで閉じる
    let guard = Guard { token: full, profile: pi.hProfile };
    let account = format!("{domain}\\{user}");
    let identity = Identity { account: account.clone(), token: limited.0 .0 as isize, profile_dir: profile_dir(limited.0), remote: None };
    let mut ctx = UserContext::new(sid.to_string(), account, &user, false, is_admin, identity, Box::new((limited, guard)));
    ctx.can_manage = false;
    ctx.s4u = true;
    Ok(ctx)
}

struct Lsa(HANDLE);
impl Drop for Lsa {
    fn drop(&mut self) {
        unsafe {
            let _ = LsaDeregisterLogonProcess(self.0);
        }
    }
}

fn lsa_string(s: &mut [u8]) -> LSA_STRING {
    LSA_STRING { Length: s.len() as u16, MaximumLength: s.len() as u16, Buffer: PSTR(s.as_mut_ptr()) }
}

/// ログオンの要求と、それが指す文字列を、1 つの連続した領域に置く（LSA が領域ごと複製するため）。
fn s4u_request(user: &str, domain: &str) -> Vec<u64> {
    let (u, d): (Vec<u16>, Vec<u16>) = (user.encode_utf16().collect(), domain.encode_utf16().collect());
    let head = std::mem::size_of::<MSV1_0_S4U_LOGON>();
    let bytes = head + (u.len() + d.len()) * 2;
    let mut buf = vec![0u64; bytes.div_ceil(8)]; // 構造体の境界に合わせる
    unsafe {
        let base = buf.as_mut_ptr() as *mut u8;
        let text = |offset: usize, s: &[u16]| {
            let p = base.add(offset) as *mut u16;
            std::ptr::copy_nonoverlapping(s.as_ptr(), p, s.len());
            let len = (s.len() * 2) as u16;
            LSA_UNICODE_STRING { Length: len, MaximumLength: len, Buffer: PWSTR(p) }
        };
        let request = MSV1_0_S4U_LOGON {
            MessageType: MsV1_0S4ULogon,
            Flags: MSV1_0_S4U_LOGON_FLAG_CHECK_LOGONHOURS,
            UserPrincipalName: text(head, &u),
            DomainName: text(head + u.len() * 2, &d),
        };
        std::ptr::write(base as *mut MSV1_0_S4U_LOGON, request);
    }
    buf
}

fn s4u_logon(user: &str, domain: &str) -> Result<Token, String> {
    let check = |what: &str, s: NTSTATUS| if s.is_ok() { Ok(()) } else { Err(logon_error(what, s)) };
    let (mut name, mut package) = (*b"TsumikiWin", *b"MICROSOFT_AUTHENTICATION_PACKAGE_V1_0");
    let (mut h, mut mode) = (HANDLE::default(), 0u32);
    unsafe {
        check("LsaRegisterLogonProcess", LsaRegisterLogonProcess(&lsa_string(&mut name), &mut h, &mut mode))?;
        let lsa = Lsa(h);
        let mut id = 0u32;
        check("LsaLookupAuthenticationPackage", LsaLookupAuthenticationPackage(lsa.0, &lsa_string(&mut package), &mut id))?;
        let mut source = TOKEN_SOURCE { SourceName: b"TsumikiW".map(|b| b as i8), ..Default::default() };
        AllocateLocallyUniqueId(&mut source.SourceIdentifier).map_err(|e| e.to_string())?;

        let request = s4u_request(user, domain);
        let (mut profile, mut profile_len) = (std::ptr::null_mut::<c_void>(), 0u32);
        let (mut luid, mut token, mut quotas, mut sub) = (LUID::default(), HANDLE::default(), QUOTA_LIMITS::default(), 0i32);
        let status = LsaLogonUser(
            lsa.0,
            &lsa_string(&mut name),
            SECURITY_LOGON_TYPE::Batch,
            id,
            request.as_ptr() as *const c_void,
            (request.len() * 8) as u32,
            None,
            &source,
            &mut profile,
            &mut profile_len,
            &mut luid,
            &mut token,
            &mut quotas,
            &mut sub,
        );
        if !profile.is_null() {
            let _ = LsaFreeReturnBuffer(profile);
        }
        // アカウントの制限のとき、詳しい理由は `sub` にある
        check("LsaLogonUser", if status.is_err() && sub < 0 { NTSTATUS(sub) } else { status })?;
        Ok(Token(token))
    }
}

/// 利用者への説明。
fn logon_error(what: &str, status: NTSTATUS) -> String {
    let code = unsafe { LsaNtStatusToWinError(status) };
    let known = [
        (
            ERROR_LOGON_TYPE_NOT_GRANTED.0,
            "このアカウントに「バッチ ジョブとしてログオン」の権利がありません。この PC の管理者が、ローカル セキュリティ ポリシーの「ユーザー権利の割り当て」で追加してください",
        ),
        (ERROR_ACCOUNT_DISABLED.0, "アカウントが無効です"),
        (ERROR_ACCOUNT_EXPIRED.0, "アカウントの期限が切れています"),
        (ERROR_ACCOUNT_LOCKED_OUT.0, "アカウントがロックされています"),
        (ERROR_ACCOUNT_RESTRICTION.0, "アカウントの制限により、ログオンできません"),
        (ERROR_INVALID_LOGON_HOURS.0, "このアカウントのログオンが許可された時間帯ではありません"),
    ];
    match known.iter().find(|(c, _)| *c == code) {
        Some((_, m)) => (*m).into(),
        None => format!("本人の権限を作れません（{what}: Win32 エラー {code}）"),
    }
}

/// 昇格を外した複製を作る。Administrators を拒否専用にし、特権を減らし、整合性レベルを「中」にする。
/// S4U のトークンには UAC の対のトークンが無いため、対のトークンは使えない（`docs/FACTS.md` 7 章）。
fn drop_elevation(token: &Token, sid: &str) -> windows::core::Result<Token> {
    if !is_elevated(token.0)? {
        return dup(token.0, true);
    }
    let mut raw = HANDLE::default();
    unsafe { CreateRestrictedToken(token.0, LUA_TOKEN, None, None, None, &mut raw)? };
    let restricted = Token(raw);
    let out = dup(restricted.0, true)?;

    // 昇格したトークンの既定では、作ったものの持ち主が Administrators になり、自分のプロセスを開けなくなる
    let user = parse_sid(sid)?;
    let owner = TOKEN_OWNER { Owner: PSID(user.0) };
    let sddl = wide(&format!("D:(A;;GA;;;{sid})(A;;GA;;;SY)"));
    let mut sd = PSECURITY_DESCRIPTOR::default();
    unsafe { ConvertStringSecurityDescriptorToSecurityDescriptorW(PCWSTR(sddl.as_ptr()), 1, &mut sd, None)? };
    let _sd = Local(sd.0);
    let mut dacl = TOKEN_DEFAULT_DACL::default();
    let (mut present, mut defaulted) = Default::default();
    unsafe { GetSecurityDescriptorDacl(sd, &mut present, &mut dacl.DefaultDacl, &mut defaulted)? };

    let medium = parse_sid("S-1-16-8192")?;
    let label = TOKEN_MANDATORY_LABEL { Label: SID_AND_ATTRIBUTES { Sid: PSID(medium.0), Attributes: SE_GROUP_INTEGRITY as u32 } };
    unsafe {
        SetTokenInformation(out.0, TokenOwner, &owner as *const _ as *const c_void, std::mem::size_of_val(&owner) as u32)?;
        SetTokenInformation(out.0, TokenDefaultDacl, &dacl as *const _ as *const c_void, std::mem::size_of_val(&dacl) as u32)?;
        let len = std::mem::size_of_val(&label) as u32 + GetLengthSid(PSID(medium.0));
        SetTokenInformation(out.0, TokenIntegrityLevel, &label as *const _ as *const c_void, len)?;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::windows::current_process_token;

    #[test]
    fn request_strings_are_inside_the_buffer() {
        let b = s4u_request("利用者", "PC01");
        let (start, end) = (b.as_ptr() as usize, b.as_ptr() as usize + b.len() * 8);
        let r = unsafe { &*(b.as_ptr() as *const MSV1_0_S4U_LOGON) };
        for (s, want) in [(r.UserPrincipalName, "利用者"), (r.DomainName, "PC01")] {
            let p = s.Buffer.0 as usize;
            assert!(p >= start && p + s.Length as usize <= end);
            let text = unsafe { std::slice::from_raw_parts(s.Buffer.0, s.Length as usize / 2) };
            assert_eq!(String::from_utf16_lossy(text), want);
        }
    }

    #[test]
    fn only_local_users_are_accepted() {
        // LocalSystem、Administrators（グループ）、Entra ID の形の SID、壊れた SID
        for sid in ["S-1-5-18", "S-1-5-32-544", "S-1-12-1-1-2-3-4", "x"] {
            assert!(local_account(sid).is_err(), "{sid}");
        }
    }

    /// CI のように昇格した環境では、外れることを確かめる。昇格していなければ、そのまま複製する。
    #[test]
    fn elevation_is_dropped() {
        let t = current_process_token().unwrap();
        let sid = sid_string(t.0).unwrap();
        let limited = drop_elevation(&t, &sid).unwrap();
        assert!(!is_elevated(limited.0).unwrap());
        assert_eq!(sid_string(limited.0).unwrap(), sid);
    }

    /// サービス以外（特権の無いプロセス）では、理由を付けて失敗する。
    #[test]
    fn needs_the_service() {
        let t = current_process_token().unwrap();
        if let Err(e) = s4u_user(&sid_string(t.0).unwrap()) {
            assert!(!e.is_empty());
        }
    }
}

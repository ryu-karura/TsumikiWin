//! Windows アカウント認証（設計書 8 章）。
//!
//! `Authenticator` が認証の境界。本番は `windows::WindowsAuthenticator`（`LogonUserW`）。
//! `dev-auth` 機能では Linux 等でも動く開発用認証を使える（本番ビルドでは無効）。

use std::any::Any;
use wslc_runner::Identity;
use zeroize::Zeroizing;

#[cfg(windows)]
pub mod unattended;
#[cfg(windows)]
pub mod windows;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LogonType {
    #[default]
    Interactive,
    Batch,
}

#[derive(Debug, thiserror::Error)]
pub enum AuthError {
    /// ユーザー名またはパスワードが違う（理由は区別して返さない）
    #[error("ユーザー名またはパスワードが正しくありません")]
    InvalidCredentials,
    /// ログオンが許可されていない、接続元が Windows にサインインしている本人ではない、
    /// または管理者モードを要求したが管理者ではない
    #[error("このアカウントには利用が許可されていません")]
    NotAllowed,
    #[error("認証に失敗しました: {0}")]
    Other(String),
}

#[derive(Debug, Clone)]
pub struct LogonRequest {
    /// `DOMAIN\user`、`user@domain`、`.\user`、`user`
    pub account: String,
    pub password: Zeroizing<String>,
    pub admin_mode: bool,
}

/// ログイン済みユーザーの実行コンテキスト（セッションが保持する）。drop でトークンとプロファイルを解放（S3）。
pub struct UserContext {
    pub sid: String,
    /// 表示用 `DOMAIN\user`
    pub account: String,
    pub elevated: bool,
    /// ローカル Administrators 所属（昇格の可否）
    pub is_admin: bool,
    /// サービスの操作と更新をしてよいか（`docs/SPEC.md` 5.2 節）。wslc の実行の権限には関係しない
    pub can_manage: bool,
    /// サインインしていない間のために、サービスがパスワードなしで作ったトークンか（監査に残す）
    pub s4u: bool,
    /// 表示用 wslc セッション名（P3）
    pub wslc_session: String,
    /// wslc 実行に使う識別（トークン生ハンドル値）
    pub identity: Identity,
    _guard: Box<dyn Any + Send + Sync>,
}

impl UserContext {
    pub fn new(
        sid: String,
        account: String,
        user_part: &str,
        elevated: bool,
        is_admin: bool,
        identity: Identity,
        guard: Box<dyn Any + Send + Sync>,
    ) -> Self {
        let wslc_session = if elevated { format!("wslc-cli-admin-{user_part}") } else { format!("wslc-cli-{user_part}") };
        Self { sid, account, elevated, is_admin, can_manage: elevated, s4u: false, wslc_session, identity, _guard: guard }
    }
}

impl std::fmt::Debug for UserContext {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UserContext").field("account", &self.account).field("elevated", &self.elevated).finish_non_exhaustive()
    }
}

/// 単体モード用：ログオン処理を行わず、このプロセスを動かしているユーザー自身のコンテキストを作る。
/// wslc は `StdSpawner`（このプロセスと同じトークン）で実行するため、`identity.token` は使わない。
pub fn current_user() -> UserContext {
    let user = std::env::var("USERNAME").or_else(|_| std::env::var("USER")).unwrap_or_else(|_| "user".into());
    let domain = std::env::var("USERDOMAIN").or_else(|_| std::env::var("HOSTNAME")).unwrap_or_default();
    let account = if domain.is_empty() { user.clone() } else { format!("{domain}\\{user}") };
    #[cfg(windows)]
    let (elevated, sid) = windows::current_process_info();
    #[cfg(not(windows))]
    let (elevated, sid) = (false, String::new());
    UserContext::new(
        sid,
        account,
        &user,
        elevated,
        elevated,
        Identity { account: user.clone(), token: 0, profile_dir: None, remote: None },
        Box::new(()),
    )
}

/// `DOMAIN\user` / `user@domain` / `.\user` / `user` を (user, domain) に分解。
pub fn split_account(account: &str) -> (String, Option<String>) {
    let a = account.trim();
    if let Some((d, u)) = a.split_once('\\') {
        return (u.to_string(), Some(if d == "." { String::new() } else { d.to_string() }));
    }
    if let Some((u, d)) = a.rsplit_once('@') {
        return (u.to_string(), Some(d.to_string()));
    }
    (a.to_string(), None)
}

pub trait Authenticator: Send + Sync + 'static {
    fn logon(&self, req: LogonRequest) -> impl std::future::Future<Output = Result<UserContext, AuthError>> + Send;
}

/// 開発・テスト用。パスワードが `dev` と一致すれば誰でも受理し、`admin` を含む名前は管理者扱い。
#[cfg(feature = "dev-auth")]
#[derive(Debug, Default, Clone)]
pub struct DevAuthenticator;

#[cfg(feature = "dev-auth")]
impl Authenticator for DevAuthenticator {
    async fn logon(&self, req: LogonRequest) -> Result<UserContext, AuthError> {
        if req.password.as_str() != "dev" {
            return Err(AuthError::InvalidCredentials);
        }
        let (user, domain) = split_account(&req.account);
        if user.is_empty() {
            return Err(AuthError::InvalidCredentials);
        }
        let is_admin = user.contains("admin");
        if req.admin_mode && !is_admin {
            return Err(AuthError::NotAllowed);
        }
        let account = format!("{}\\{}", domain.filter(|d| !d.is_empty()).unwrap_or_else(|| "DEV".into()), user);
        Ok(UserContext::new(
            format!("S-1-5-21-dev-{user}"),
            account,
            &user,
            req.admin_mode,
            is_admin,
            Identity { account: user.clone(), token: 0, profile_dir: None, remote: None },
            Box::new(()),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split() {
        assert_eq!(split_account(r"CORP\rt"), ("rt".into(), Some("CORP".into())));
        assert_eq!(split_account(r".\rt"), ("rt".into(), Some("".into())));
        assert_eq!(split_account("rt@corp.local"), ("rt".into(), Some("corp.local".into())));
        assert_eq!(split_account("rt"), ("rt".into(), None));
    }

    #[cfg(feature = "dev-auth")]
    #[tokio::test]
    async fn dev_auth() {
        let a = DevAuthenticator;
        let ok = a.logon(LogonRequest { account: "rt".into(), password: Zeroizing::new("dev".into()), admin_mode: false }).await.unwrap();
        assert_eq!(ok.wslc_session, "wslc-cli-rt");
        let bad = a.logon(LogonRequest { account: "rt".into(), password: Zeroizing::new("x".into()), admin_mode: false }).await;
        assert!(matches!(bad, Err(AuthError::InvalidCredentials)));
        let adm =
            a.logon(LogonRequest { account: "root-admin".into(), password: Zeroizing::new("dev".into()), admin_mode: true }).await.unwrap();
        assert_eq!(adm.wslc_session, "wslc-cli-admin-root-admin");
        let no = a.logon(LogonRequest { account: "rt".into(), password: Zeroizing::new("dev".into()), admin_mode: true }).await;
        assert!(matches!(no, Err(AuthError::NotAllowed)));
    }
}

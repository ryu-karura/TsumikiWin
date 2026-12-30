//! SSH 接続先を操作しているときの表示。

use serde_json::Value;
use std::cell::RefCell;

/// 認証の選択肢（値、表示名）。
pub const AUTHS: [(&str, &str); 3] =
    [("key", "鍵（ssh-agent・パスフレーズなし）"), ("passphrase", "パスフレーズ付きの鍵"), ("password", "パスワード")];

/// 接続の画面に出す注意。
pub const CONNECT_NOTE: &str = "docker を実行できるユーザーは、接続先の管理者と同じ力を持ちます。同じ接続先を使うほかの人のコンテナも表示・操作できます。podman では、ログインするユーザーのコンテナだけを操作します。root 以外のユーザーのコンテナは、そのユーザーが接続先からログアウトすると止まることがあります。防ぐには、接続先で loginctl enable-linger を実行してください。";
/// 接続先で使うコマンドの選択肢（値、表示名）。
pub const ENGINES: [(&str, &str); 3] = [("auto", "自動（docker。使えなければ podman）"), ("docker", "docker"), ("podman", "podman")];
pub const NO_AUTOSTART: &str = "自動起動はこの PC のコンテナだけが対象です。SSH 接続先では、コンテナの再起動ポリシーを使ってください（docker は always か unless-stopped。podman は always にし、接続先の podman-restart サービスを有効にする）。この PC に戻ると設定できます。";
pub const NO_SCHEDULE: &str = "スケジュールはこの PC のコンテナだけが対象です。この PC に戻ると設定できます。";

/// 操作している SSH 接続先（`user.remote`）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Target {
    /// 台帳の ID
    pub id: i64,
    pub name: String,
    pub label: String,
    pub open_host: String,
    /// 接続先で使うコマンド（`docker` か `podman`）
    pub engine: String,
}

impl Target {
    /// API の応答の `user` から。この PC なら `None`。
    pub fn from_user(user: &Value) -> Option<Self> {
        let r = user["remote"].as_object()?;
        let text = |k: &str| r.get(k).and_then(Value::as_str).unwrap_or("").to_string();
        Some(Self {
            id: r.get("id").and_then(Value::as_i64).unwrap_or(0),
            name: text("name"),
            label: text("label"),
            open_host: text("open_host"),
            engine: text("engine"),
        })
    }
}

thread_local! {
    /// 操作している接続先。画面のスレッドだけが使い、切り替えると画面全体を作り直す
    static CURRENT: RefCell<Option<Target>> = const { RefCell::new(None) };
}

pub fn set_current(t: Option<Target>) {
    CURRENT.with(|c| *c.borrow_mut() = t);
}

pub fn current() -> Option<Target> {
    CURRENT.with(|c| c.borrow().clone())
}

pub fn is_remote() -> bool {
    CURRENT.with(|c| c.borrow().is_some())
}

/// 入力例を、この PC（Windows）と接続先（Linux）で替える。
pub fn sample(windows: &'static str, unix: &'static str) -> &'static str {
    if is_remote() {
        unix
    } else {
        windows
    }
}

/// 操作しているコマンド。
pub fn engine() -> &'static str {
    CURRENT.with(|c| match c.borrow().as_ref() {
        None => "wslc",
        Some(t) if t.engine == "podman" => "podman",
        Some(_) => "docker",
    })
}

/// 「接続先」の画面に出す、今の操作の対象。
pub fn target_text() -> String {
    current().map_or("この PC（wslc）".to_string(), |c| format!("{}（SSH: {}、{}）", c.name, c.label, engine()))
}

/// ファイル・フォルダ・ポートがある場所。
pub fn place() -> &'static str {
    if is_remote() {
        "SSH 接続先"
    } else {
        "この PC"
    }
}

/// 接続図に出す公開ポート。待ち受けの IP が無ければ、開くときのホスト名を付ける。
pub fn port_label(port: &str) -> String {
    if port.contains(':') {
        return port.to_string();
    }
    let host = current().map_or("localhost".to_string(), |t| t.open_host);
    if host.contains(':') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    }
}

/// 応答が無いときの案内。
pub fn down_hint() -> &'static str {
    if engine() == "podman" {
        "接続先の podman が応答しません。「接続先」画面で接続し直すか、接続先で podman info を実行して確認してください。"
    } else if is_remote() {
        "接続先の docker が応答しません。「接続先」画面で接続し直すか、接続先の Docker Engine と SSH サーバーを確認してください。"
    } else {
        "wslc が応答しません。WSL の更新（wsl --update）と、サービスの設定（wslc のパス）を確認してください。"
    }
}

/// 認証で入力するもの。`None` は入力しない。
pub fn secret_label(auth: &str) -> Option<&'static str> {
    match auth {
        "passphrase" => Some("秘密鍵のパスフレーズ"),
        "password" => Some("接続先のパスワード"),
        _ => None,
    }
}

pub fn auth_label(auth: &str) -> &'static str {
    AUTHS.iter().find(|(k, _)| *k == auth).map_or("", |(_, l)| l)
}

/// 初めてのホストの確認の文。`key` は応答の `host_key`。
pub fn host_key_question(label: &str, key: &Value) -> String {
    format!(
        "{label} に接続するために、初めてのホスト {} の鍵を確認します。\n鍵の種類: {}\n指紋: {}\n\nそのホストの管理者から聞いた指紋か、そのホストで ssh-keygen -lf <公開鍵> を実行した結果と同じか確かめてください。接続すると、この PC の known_hosts に登録します。",
        key["host"].as_str().unwrap_or(label),
        key["kind"].as_str().unwrap_or(""),
        key["fingerprint"].as_str().unwrap_or("")
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn target_comes_from_the_user() {
        assert_eq!(Target::from_user(&json!({ "account": "a", "remote": null })), None);
        let t =
            Target::from_user(&json!({ "remote": { "id": 3, "name": "開発", "label": "me@srv", "open_host": "srv", "engine": "podman" } }))
                .unwrap();
        assert_eq!((t.id, t.engine.as_str()), (3, "podman"));
        assert_eq!((t.name.as_str(), t.label.as_str(), t.open_host.as_str()), ("開発", "me@srv", "srv"));
    }

    #[test]
    fn ports_and_words_follow_the_target() {
        assert_eq!((port_label("8080").as_str(), engine(), place()), ("localhost:8080", "wslc", "この PC"));
        set_current(Some(Target { open_host: "srv".into(), ..Target::default() }));
        assert_eq!((port_label("8080").as_str(), engine(), place()), ("srv:8080", "docker", "SSH 接続先"));
        assert_eq!(port_label("127.0.0.1:80"), "127.0.0.1:80");
        set_current(Some(Target { open_host: "fd00::1".into(), ..Target::default() }));
        assert_eq!(port_label("80"), "[fd00::1]:80");
        set_current(Some(Target { name: "a".into(), label: "b".into(), engine: "podman".into(), ..Target::default() }));
        assert_eq!((engine(), target_text().as_str()), ("podman", "a（SSH: b、podman）"));
        set_current(None);
    }

    #[test]
    fn auth_choices_match_the_server() {
        for (k, _) in AUTHS {
            assert!(serde_json::from_value::<wslc_commands::ssh::SshAuth>(json!(k)).is_ok(), "{k}");
        }
        assert!(secret_label("key").is_none() && secret_label("password").is_some() && secret_label("passphrase").is_some());
    }
}

//! 「接続先」の画面：SSH 接続先の登録と、操作する対象の切り替え。仕様は `docs/REMOTE.md`。

use super::form::{self, field, request, Field, Kind, Request, Spec, Values};
use super::pages::{actions, cell, table};
use super::{btn, muted, panel, App, Page, OK};
use crate::client::text;
use gpui_kit::component::button::ButtonVariants;
use gpui_kit::component::Disableable;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use serde_json::{json, Value};
use tsumikiwin_shared::remote::{auth_label, current, secret_label, target_text, AUTHS, CONNECT_NOTE, ENGINES};

fn choices(list: &[(&str, &str)]) -> Kind {
    Kind::Choice(list.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect())
}

/// 追加（`host` が `null`）と変更。
fn edit(app: WeakEntity<App>, host: &Value, window: &mut Window, cx: &mut gpui_kit::App) {
    let old = host["name"].as_str().map(String::from);
    let title = if old.is_some() { "接続先を変更" } else { "接続先を追加" };
    let line = |k: &'static str, label: &str| field(k, label, Kind::Text).with(text(host, k));
    let with_key: fn(&Values) -> bool = |v| v.get("auth") != "password";
    let fields: Vec<Field> = vec![
        line("name", "名前（画面での表示名）"),
        line("host", "ホスト（ホスト名・IP アドレス・~/.ssh/config の Host 名）"),
        line("user", "ユーザー（空なら ~/.ssh/config か、Windows のユーザー名）"),
        line("port", "ポート（空なら ~/.ssh/config か 22）"),
        field("engine", "接続先で使うコマンド", choices(&ENGINES)).with(host["engine"].as_str().unwrap_or("auto")),
        field("auth", "認証", choices(&AUTHS)).with(host["auth"].as_str().unwrap_or("key")),
        line("key_path", "秘密鍵（この PC の絶対パス。空なら既定の鍵と ssh-agent）").when(with_key),
    ];
    let spec = Spec::new(title, "保存", move |v| {
        let port = match v.get("port") {
            "" => None,
            p => Some(p.parse::<u16>().ok().filter(|p| *p > 0).ok_or("ポートは 1〜65535 の番号で入力してください")?),
        };
        let body = json!({
            "name": v.get("name"), "host": v.get("host"), "user": v.get("user"), "port": port,
            "key_path": v.get("key_path"), "auth": v.get("auth"), "engine": v.get("engine"), "replace": old,
        });
        request("PUT", "/remotes", body, "接続先を保存しました")
    })
    .fields(fields)
    .message("パスワードとパスフレーズは保存しません。接続のたびに入力します。");
    form::open(app, spec, window, cx);
}

/// 接続。成功すると `App::entered` で画面を切り替える（`form` が応答を渡す）。
fn connect(app: WeakEntity<App>, host: &Value, window: &mut Window, cx: &mut gpui_kit::App) {
    let name = text(host, "name");
    let mut fields = vec![field("label", "", Kind::Hidden).with(text(host, "label")), field("fingerprint", "", Kind::Hidden)];
    let ask = secret_label(host["auth"].as_str().unwrap_or("key"));
    if let Some(label) = ask {
        fields.push(field("secret", label, Kind::Password));
    }
    let title = format!("{name} に接続");
    let spec = Spec::new(title, "接続", move |v| {
        if let Some(label) = ask.filter(|_| v.raw("secret").is_empty()) {
            return Err(format!("{label}を入力してください"));
        }
        let fingerprint = Some(v.get("fingerprint")).filter(|f| !f.is_empty());
        request("POST", "/remotes/connect", json!({ "name": name, "secret": v.raw("secret"), "fingerprint": fingerprint }), "接続しました")
    })
    .fields(fields)
    .message(CONNECT_NOTE);
    form::open(app, spec, window, cx);
}

impl App {
    fn disconnect_remote(&mut self, cx: &mut Context<Self>) {
        let client = self.client.clone();
        cx.spawn(async move |this, cx| {
            let r = client.call("POST", "/remotes/disconnect", None).await;
            let _ = this.update(cx, |app, cx| {
                if r.status == 200 {
                    app.entered(&r.body, cx);
                } else {
                    app.notice = Some((false, r.message()));
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn remotes(&mut self, cx: &mut Context<Self>) -> Div {
        let data = self.value("/remotes").clone();
        let enabled = data["enabled"] == true;
        let now = current();
        let state = panel()
            .flex()
            .items_center()
            .gap_3()
            .child(div().flex_1().child(muted("今の操作の対象")).child(div().font_weight(FontWeight::BOLD).child(target_text())))
            .when(now.is_some(), |d| {
                d.child(btn("disconnect", "この PC に戻る").on_click(cx.listener(|app, _, _, cx| app.disconnect_remote(cx))))
            });
        let mut rows = vec![];
        for h in data["hosts"].as_array().into_iter().flatten() {
            let name = text(h, "name");
            let active = now.as_ref().is_some_and(|c| c.name == name);
            let (h1, h2, n) = (h.clone(), h.clone(), name.clone());
            let label = if active { "接続し直す" } else { "接続" };
            let buttons = vec![
                btn(format!("connect-{name}"), label)
                    .primary()
                    .disabled(!enabled)
                    .on_click(cx.listener(move |_, _, w, cx| connect(cx.weak_entity(), &h1, w, cx))),
                btn(format!("edit-{name}"), "編集")
                    .disabled(!enabled)
                    .on_click(cx.listener(move |_, _, w, cx| edit(cx.weak_entity(), &h2, w, cx))),
                btn(format!("rm-{name}"), "削除").danger().on_click(cx.listener(move |_, _, w, cx| {
                    let name = n.clone();
                    let req = move || Request {
                        method: "DELETE",
                        path: "/remotes".into(),
                        body: Some(json!({ "name": name })),
                        done: "削除しました",
                        confirm: None,
                    };
                    let message = format!("接続先「{n}」の登録を削除します。接続先のコンテナなどは変わりません。よろしいですか？");
                    form::confirm(cx.weak_entity(), message, "削除", req, w, cx);
                })),
            ];
            let title = div().when(active, |d| d.text_color(rgb(OK))).child(if active { format!("{name}（操作中）") } else { name });
            rows.push(vec![title.into_any_element(), cell(text(h, "label")), cell(auth_label(&text(h, "auth"))), actions(buttons)]);
        }
        let add = btn("create", "+ 接続先を追加")
            .primary()
            .disabled(!enabled)
            .on_click(cx.listener(|_, _, w, cx| edit(cx.weak_entity(), &Value::Null, w, cx)));
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(muted("SSH でログインした先の docker か podman を、この PC の wslc と同じ画面で操作します。"))
            .when(data["enabled"] == false, |d| {
                d.child("SSH 接続は無効です。使うには config.toml の [ssh] enabled を true にしてください。")
            })
            .child(state)
            .child(div().flex().child(add))
            .child(table(&["名前", "ホスト", "認証", ""], &[180., 220., 200., 220.], rows))
    }

    /// 上部に常に出す、操作している接続先。
    pub(super) fn remote_mark(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let label = current()?.label;
        Some(
            btn("remote-mark", format!("⇄ SSH: {label}"))
                .bg(rgb(0xfff3df))
                .text_color(rgb(0x96620f))
                .on_click(cx.listener(|app, _, _, cx| app.go(Page::Remote, cx))),
        )
    }
}

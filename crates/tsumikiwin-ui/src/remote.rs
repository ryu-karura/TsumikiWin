//! 「接続先」の画面：SSH 接続先の登録と、操作する対象の切り替え。仕様は `docs/REMOTE.md`。

use crate::api::call;
use crate::pages::{Notice, NoticeBar};
use crate::{enter, User};
use leptos::prelude::*;
use leptos::task::spawn_local;
use serde_json::{json, Value};
use tsumikiwin_shared::remote as remote_state;
use tsumikiwin_shared::remote::{auth_label, host_key_question, secret_label, AUTHS, CONNECT_NOTE, ENGINES};

fn text(v: &Value, k: &str) -> String {
    v[k].as_str().unwrap_or("").to_string()
}

/// 追加（`host` が `null`）と変更。
#[component]
fn HostDialog(host: Value, on_close: impl Fn(bool) + 'static + Copy + Send + Sync) -> impl IntoView {
    let old = host["id"].as_i64();
    let field = |k: &str| RwSignal::new(text(&host, k));
    let (name, addr, user, key_path) = (field("name"), field("host"), field("user"), field("key_path"));
    let port = RwSignal::new(host["port"].as_u64().map(|p| p.to_string()).unwrap_or_default());
    let auth = RwSignal::new(host["auth"].as_str().unwrap_or("key").to_string());
    let engine = RwSignal::new(host["engine"].as_str().unwrap_or("auto").to_string());
    let err = RwSignal::new(String::new());
    let title = if old.is_some() { "接続先を変更" } else { "接続先を追加" };
    let save = move |_| {
        let port = match port.get_untracked().trim() {
            "" => None,
            p => match p.parse::<u16>() {
                Ok(p) if p > 0 => Some(p),
                _ => return err.set("ポートは 1〜65535 の番号で入力してください".into()),
            },
        };
        let body = json!({
            "name": name.get_untracked(), "host": addr.get_untracked(), "user": user.get_untracked(), "port": port,
            "key_path": key_path.get_untracked(), "auth": auth.get_untracked(), "engine": engine.get_untracked(), "id": old,
        });
        spawn_local(async move {
            let r = call("PUT", "/remotes", Some(body)).await;
            if r.ok() {
                on_close(true);
            } else {
                err.set(r.message());
            }
        });
    };
    let input = |id: &'static str, label: &'static str, hint: &'static str, v: RwSignal<String>| {
        view! { <label>{label}<input id=id placeholder=hint autocomplete="off" prop:value=move || v.get() on:input=move |e| v.set(event_target_value(&e)) /></label> }
    };
    view! {
        <div class="dialog-bg"><div class="dialog" id="remote-dialog">
            <h2>{title}</h2>
            {input("remote-name", "名前（画面での表示名）", "開発サーバー", name)}
            {input("remote-host", "ホスト（ホスト名・IP アドレス・~/.ssh/config の Host 名）", "server.example.com", addr)}
            {input("remote-user", "ユーザー（空なら ~/.ssh/config か、Windows のユーザー名）", "ubuntu", user)}
            {input("remote-port", "ポート（空なら ~/.ssh/config か 22）", "22", port)}
            <label>"接続先で使うコマンド"<select id="remote-engine" on:change=move |e| engine.set(event_target_value(&e))>
                {ENGINES.map(|(k, l)| view! { <option value=k selected=move || engine.get() == k>{l}</option> }).collect_view()}
            </select></label>
            <label>"認証"<select id="remote-auth" on:change=move |e| auth.set(event_target_value(&e))>
                {AUTHS.map(|(k, l)| view! { <option value=k selected=move || auth.get() == k>{l}</option> }).collect_view()}
            </select></label>
            <Show when=move || auth.get() != "password">
                {input("remote-key", "秘密鍵（この PC の絶対パス。空なら既定の鍵と ssh-agent）", "C:\\Users\\you\\.ssh\\id_ed25519", key_path)}
            </Show>
            <p class="sm muted">"パスワードとパスフレーズは保存しません。接続のたびに入力します。"</p>
            <Show when=move || !err.get().is_empty()><div class="msg ng">{move || err.get()}</div></Show>
            <div class="bar"><span class="spacer"></span>
                <button on:click=move |_| on_close(false)>"キャンセル"</button>
                <button id="remote-save" class="primary" disabled=move || name.get().trim().is_empty() || addr.get().trim().is_empty() on:click=save>"保存"</button></div>
        </div></div>
    }
}

/// 接続。必要なら秘密を入力し、初めてのホストなら指紋を確かめる。
#[component]
fn ConnectDialog(
    host: Value,
    on_close: impl Fn() + 'static + Copy + Send + Sync,
    on_switch: impl Fn(User) + 'static + Copy + Send + Sync,
) -> impl IntoView {
    let (name, label, id) = (text(&host, "name"), text(&host, "label"), host["id"].as_i64());
    let ask = secret_label(host["auth"].as_str().unwrap_or("key"));
    let secret = RwSignal::new(String::new());
    // 確認を待っているホスト鍵
    let key = RwSignal::new(Value::Null);
    let busy = RwSignal::new(false);
    let err = RwSignal::new(String::new());
    let title = format!("{name} に接続");
    let connect = move || {
        let body = json!({ "id": id, "secret": secret.get_untracked(), "fingerprint": key.with_untracked(|k| k["fingerprint"].clone()) });
        busy.set(true);
        err.set(String::new());
        spawn_local(async move {
            let r = call("POST", "/remotes/connect", Some(body)).await;
            if r.status == 200 {
                return on_switch(enter(&r.body));
            }
            busy.set(false);
            if r.body["host_key"].is_object() {
                key.set(r.body["host_key"].clone());
            } else {
                key.set(Value::Null);
                err.set(r.message());
            }
        });
    };
    let start = connect;
    // 入力するものが無ければ、すぐに接続する
    if ask.is_none() {
        start();
    }
    view! {
        <div class="dialog-bg"><form class="dialog" id="connect-dialog" on:submit=move |e| { e.prevent_default(); connect(); }>
            <h2>{title}</h2>
            {ask.map(|l| view! { <label>{l}<input id="connect-secret" type="password" autocomplete="off" prop:value=move || secret.get()
                disabled=move || busy.get() on:input=move |e| secret.set(event_target_value(&e)) /></label> })}
            <div class="msg">{CONNECT_NOTE}</div>
            <Show when=move || key.get().is_object()><div class="msg" id="host-key">{host_key_question(&label, &key.get())}</div></Show>
            <Show when=move || !err.get().is_empty()><div class="msg ng" id="connect-error">{move || err.get()}</div></Show>
            <div class="bar"><span class="spacer"></span>
                <button type="button" on:click=move |_| on_close()>"キャンセル"</button>
                <button id="connect-submit" type="submit" class="primary" disabled=move || busy.get() || (ask.is_some() && secret.get().is_empty())>
                    {move || if busy.get() { "接続中…" } else if key.get().is_object() { "この鍵を信頼して接続" } else { "接続" }}</button></div>
        </form></div>
    }
}

/// ログイン画面での接続先の選択と追加。
#[component]
pub fn Picker(on_back: impl Fn() + 'static + Copy + Send + Sync, on_switch: impl Fn(User) + 'static + Copy + Send + Sync) -> impl IntoView {
    let data = RwSignal::new(Value::Null);
    let err = RwSignal::new(String::new());
    let bump = RwSignal::new(0u32);
    let adding = RwSignal::new(false);
    let connecting = RwSignal::new(None::<Value>);
    Effect::new(move |_| {
        bump.track();
        spawn_local(async move {
            let r = call("GET", "/remotes", None).await;
            if r.status == 200 {
                data.set(r.body);
            } else {
                err.set(r.message());
            }
        });
    });
    let hosts = move || data.with(|d| d["hosts"].as_array().cloned().unwrap_or_default());
    let row = move |h: Value| {
        let engine = match h["engine"].as_str() {
            Some("docker") => "docker",
            Some("podman") => "podman",
            _ => "docker / podman",
        };
        let (name, label) = (text(&h, "name"), text(&h, "label"));
        let id = name.clone();
        view! {
            <button type="button" class="target remote" data-remote=id on:click=move |_| connecting.set(Some(h.clone()))>
                <i aria-hidden="true">"⇄"</i>
                <span class="what"><b>{name}</b><small>{label}</small></span>
                <span class="tag">{engine}</span>
            </button>
        }
    };
    view! {
        <div class="login" id="remote-picker">
            <div class="brand"><img class="brandmark" src="/icon.svg" alt="" /><span>"別のパソコンに接続"</span></div>
            <span class="muted">"SSH でつなぐ接続先を選んでください"</span>
            <Show when=move || !err.get().is_empty()><div class="msg ng">{move || err.get()}</div></Show>
            <Show when=move || data.with(Value::is_object) && hosts().is_empty()>
                <div class="empty">"接続先がまだありません。「+ 接続先を追加」で登録します。"</div></Show>
            <div class="targets hosts">{move || hosts().into_iter().map(row).collect_view()}</div>
            <div class="bar">
                <button type="button" id="picker-back" on:click=move |_| on_back()>"← 戻る"</button>
                <span class="spacer"></span>
                <button type="button" id="picker-add" on:click=move |_| adding.set(true)>"+ 接続先を追加"</button>
            </div>
        </div>
        {move || adding.get().then(|| view! { <HostDialog host=Value::Null on_close=move |saved| {
            adding.set(false);
            if saved { bump.update(|b| *b += 1); }
        } /> })}
        {move || connecting.get().map(|h| view! { <ConnectDialog host=h on_close=move || connecting.set(None) on_switch=on_switch /> })}
    }
}

/// 登録の削除。記録も消すかを選ぶ。
#[component]
fn RemoveDialog(host: Value, on_close: impl Fn(Option<Notice>) + 'static + Copy + Send + Sync) -> impl IntoView {
    let (name, id) = (text(&host, "name"), host["id"].as_i64());
    let data = RwSignal::new(false);
    let busy = RwSignal::new(false);
    let err = RwSignal::new(String::new());
    let remove = move |_| {
        busy.set(true);
        spawn_local(async move {
            let r = call("DELETE", "/remotes", Some(json!({ "id": id, "delete_data": data.get_untracked() }))).await;
            if r.ok() {
                on_close(Some(Notice { ok: true, text: "接続先の登録を削除しました".into() }));
            } else {
                busy.set(false);
                err.set(r.message());
            }
        });
    };
    view! {
        <div class="dialog-bg"><div class="dialog" id="remote-remove-dialog">
            <h2>{format!("接続先「{name}」の登録を削除")}</h2>
            <label class="check"><input id="remote-remove-data" type="checkbox" prop:checked=move || data.get()
                on:change=move |e| data.set(event_target_checked(&e)) />" 記録（ジョブ、実行設定、エクスポート、接続図の通信）も削除する"</label>
            <p class="sm muted">{move || if data.get() {
                "削除した記録は元に戻せません。接続先のコンテナなどは変わりません。"
            } else {
                "記録は「設定」の「保存データ」に「登録なし」として残り、後から削除できます。登録し直しても、残した記録は引き継ぎません。接続先のコンテナなどは変わりません。"
            }}</p>
            <Show when=move || !err.get().is_empty()><div class="msg ng">{move || err.get()}</div></Show>
            <div class="bar"><span class="spacer"></span>
                <button on:click=move |_| on_close(None)>"キャンセル"</button>
                <button id="remote-remove" class="danger" disabled=move || busy.get() on:click=remove>"削除"</button></div>
        </div></div>
    }
}

#[component]
pub fn Remotes(on_switch: impl Fn(User) + 'static + Copy + Send + Sync) -> impl IntoView {
    let data = RwSignal::new(Value::Null);
    let notice = RwSignal::new(None::<Notice>);
    let bump = RwSignal::new(0u32);
    // 開いているダイアログ（編集は `null` が追加）
    let editing = RwSignal::new(None::<Value>);
    let connecting = RwSignal::new(None::<Value>);
    Effect::new(move |_| {
        bump.track();
        spawn_local(async move {
            let r = call("GET", "/remotes", None).await;
            if r.status == 200 {
                data.set(r.body);
            } else {
                notice.set(Some(Notice { ok: false, text: r.message() }));
            }
        });
    });
    let current = remote_state::current();
    let here = current.is_none();
    let current_id = current.as_ref().map(|c| c.id);
    let disconnect = move |_| {
        spawn_local(async move {
            let r = call("POST", "/remotes/disconnect", None).await;
            if r.status == 200 {
                on_switch(enter(&r.body));
            } else {
                notice.set(Some(Notice { ok: false, text: r.message() }));
            }
        });
    };
    let removing = RwSignal::new(None::<Value>);
    let enabled = move || data.with(|d| d["enabled"] == true);
    let row = move |h: Value| {
        let (name, auth) = (text(&h, "name"), text(&h, "auth"));
        let active = current_id.is_some() && current_id == h["id"].as_i64();
        let (h1, h2, h3, shown) = (h.clone(), h.clone(), h.clone(), name.clone());
        view! {
            <tr data-remote=name>
                <td><b>{shown}</b>" "{active.then(|| view! { <span class="badge run">"操作中"</span> })}<br/><small class="muted">{text(&h, "label")}</small></td>
                <td>{auth_label(&auth)}</td>
                <td class="act"><button class="primary" disabled=move || !enabled() on:click=move |_| connecting.set(Some(h1.clone()))>
                        {if active { "接続し直す" } else { "接続" }}</button>" "
                    <button disabled=move || !enabled() on:click=move |_| editing.set(Some(h2.clone()))>"編集"</button>" "
                    <button class="danger" disabled=active title=active.then_some("操作中です。「この PC に戻る」を押すと削除できます")
                        on:click=move |_| removing.set(Some(h3.clone()))>"削除…"</button></td>
            </tr>
        }
    };
    let hosts = move || data.with(|d| d["hosts"].as_array().cloned().unwrap_or_default());
    let row = StoredValue::new(row);
    view! {
        <div class="heading"><div><h1>"接続先"</h1>
            <p>"SSH でログインした先の docker か podman を、この PC の wslc と同じ画面で操作します。"</p></div>
            <button class="primary" id="remote-add" disabled=move || !enabled() on:click=move |_| editing.set(Some(Value::Null))>"+ 接続先を追加"</button></div>
        <NoticeBar n=notice />
        <Show when=move || data.with(|d| d["enabled"] == false)>
            <div class="msg">"SSH 接続は無効です。使うには config.toml の [ssh] enabled を true にしてください。"</div></Show>
        <div class="when" id="remote-current"><span class="whenicon">"⇄"</span><div>
            <b>"今の操作の対象"</b>
            <span>{remote_state::target_text()}</span></div>
            {(!here).then(|| view! { <span class="spacer"></span><button id="remote-disconnect" on:click=disconnect>"この PC に戻る"</button> })}
        </div>
        <Show when=move || data.with(Value::is_object) && hosts().is_empty()>
            <div class="empty">"接続先がありません。「+ 接続先を追加」で登録します。"</div></Show>
        <Show when=move || !hosts().is_empty()>
            <table id="remotes-table"><thead><tr><th>"名前 / ホスト"</th><th>"認証"</th><th></th></tr></thead>
                <tbody>{move || hosts().into_iter().map(|h| row.with_value(|r| r(h))).collect_view()}</tbody></table></Show>
        {move || editing.get().map(|h| view! { <HostDialog host=h on_close=move |saved| {
            editing.set(None);
            if saved { bump.update(|b| *b += 1); }
        } /> })}
        {move || removing.get().map(|h| view! { <RemoveDialog host=h on_close=move |done| {
            removing.set(None);
            if done.is_some() {
                notice.set(done);
                bump.update(|b| *b += 1);
            }
        } /> })}
        {move || connecting.get().map(|h| view! { <ConnectDialog host=h on_close=move || connecting.set(None) on_switch=on_switch /> })}
    }
}

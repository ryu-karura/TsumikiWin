//! 複数のコンテナで共有するシークレットの画面と、コンテナの作成での選択。値は登録と変更のときに送るだけで、読み出せない。

use crate::api::call;
use crate::pages::{confirm, every, lines, Notice, NoticeBar};
use leptos::prelude::*;
use leptos::task::spawn_local;
use serde_json::{json, Value};
use std::time::Duration;

/// シークレットを入れるボリュームの名前の先頭と、コンテナ内の置き場所（`wslc-commands` と同じ値）。
const PREFIX: &str = "tsw-secret-";
pub(crate) const SECRET_DIR: &str = "/run/secrets";

/// ボリューム名か `--volume` の値から、シークレットの名前を取り出す。シークレットでなければ `None`。
pub(crate) fn secret_name(volume: &str) -> Option<&str> {
    volume.trim().strip_prefix(PREFIX)?.split(':').next().filter(|n| !n.is_empty())
}

/// ボリューム欄（1 行 1 件）に、シークレットを付け外しする。
fn toggle(volumes: &str, name: &str, on: bool) -> String {
    let mut v = lines(volumes);
    v.retain(|l| secret_name(l) != Some(name));
    if on {
        v.push(format!("{PREFIX}{name}:{SECRET_DIR}/{name}:ro"));
    }
    v.join("\n")
}

fn name_of(v: &Value) -> String {
    v["name"].as_str().unwrap_or("").to_string()
}

/// コンテナの作成で、使うシークレットを選ぶ。選んだものはボリューム欄に入る。
#[component]
pub(crate) fn SecretPicker(volumes: RwSignal<String>) -> impl IntoView {
    let names = RwSignal::new(Vec::<String>::new());
    let error = RwSignal::new(String::new());
    spawn_local(async move {
        let r = call("GET", "/secrets?names=true", None).await;
        if r.status == 200 {
            names.set(r.body["secrets"].as_array().into_iter().flatten().map(name_of).collect());
        } else {
            error.set(r.message());
        }
    });
    let has = move |n: &str| volumes.with(|v| v.lines().any(|l| secret_name(l) == Some(n)));
    let paths = move || {
        let v = names.get().into_iter().filter(|n| has(n)).map(|n| format!("{SECRET_DIR}/{n}/value")).collect::<Vec<_>>();
        v.join("\n")
    };
    view! {
        <div id="run-secrets">
            <span class="sm">"シークレット（「シークレット」の画面で登録したもの）"</span>
            {move || {
                let list = names.get();
                if !error.get().is_empty() {
                    view! { <div class="msg ng">{error.get()}</div> }.into_any()
                } else if list.is_empty() {
                    view! { <div class="sm muted">"登録したものはありません"</div> }.into_any()
                } else {
                    let boxes = list.into_iter().map(|n| {
                        let (n1, n2) = (n.clone(), n.clone());
                        view! { <label class="check"><input type="checkbox" data-secret=n.clone() prop:checked=move || has(&n1)
                            on:change=move |e| { let on = event_target_checked(&e); volumes.update(|v| *v = toggle(v, &n2, on)); } />" "{n}</label> }
                    }).collect_view();
                    view! { <div class="bar">{boxes}</div> }.into_any()
                }
            }}
            <Show when=move || !paths().is_empty()>
                <div class="msg secret-note"><p>"コンテナの中では、次のファイルから読みます。ファイルから読む環境変数（例: POSTGRES_PASSWORD_FILE）があるイメージなら、このパスを指定します。"</p>
                    <code class="cmd">{paths}</code></div>
            </Show>
        </div>
    }
}

/// 登録（`name` が空）と、値の変更。
#[component]
fn SecretDialog(name: String, on_close: impl Fn(bool) + 'static + Copy + Send + Sync, notice: RwSignal<Option<Notice>>) -> impl IntoView {
    let new = name.is_empty();
    let title = if new { "シークレットを登録".to_string() } else { format!("{name} の値を変更") };
    let name = RwSignal::new(name);
    let value = RwSignal::new(String::new());
    let show = RwSignal::new(false);
    let sending = RwSignal::new(false);
    let err = RwSignal::new(String::new());
    let save = move |_| {
        let n = name.get_untracked().trim().to_string();
        // 値は前後の空白や改行も含めてそのまま渡す
        let body = json!({ "name": n, "value": value.get_untracked() });
        err.set(String::new());
        sending.set(true);
        spawn_local(async move {
            let r = call(if new { "POST" } else { "PUT" }, "/secrets", Some(body)).await;
            sending.set(false);
            if r.ok() {
                let text = if new {
                    format!("{n} を登録しました。コンテナの作成か、接続図の「設定を変更」で選べます。")
                } else {
                    format!("{n} の値を変更しました。起動時にだけ値を読むアプリは、コンテナの再起動が必要です。")
                };
                notice.set(Some(Notice { ok: true, text }));
                on_close(true);
            } else {
                err.set(r.message());
            }
        });
    };
    view! {
        <div class="dialog-bg"><div class="dialog">
            <h2>{title}</h2>
            {new.then(|| view! { <label>"名前（英数字と _.-）"
                <input id="shared-secret-name" placeholder="db_password" autocomplete="off" prop:value=move || name.get() on:input=move |e| name.set(event_target_value(&e)) /></label> })}
            <label>"値（複数行も可。64 KB まで）"
                <textarea id="shared-secret-value" class:masked=move || !show.get() rows="3" autocomplete="off" spellcheck="false"
                    prop:value=move || value.get() on:input=move |e| value.set(event_target_value(&e))></textarea></label>
            <label class="check"><input type="checkbox" on:change=move |e| show.set(event_target_checked(&e)) />" 値を表示"</label>
            <div class="msg secret-note">
                <p>"値は wslc のボリュームに暗号化せずに置きます。登録した後は、この画面では読み出せません。"</p>
                <p>"初回は、書き込みに使うイメージ（alpine）を取得するため時間がかかることがあります。"</p>
            </div>
            <Show when=move || !err.get().is_empty()><div class="msg ng" id="shared-secret-error">{move || err.get()}</div></Show>
            <div class="bar"><span class="spacer"></span>
                <button on:click=move |_| on_close(false)>"キャンセル"</button>
                <button id="shared-secret-save" class="primary" disabled=move || sending.get() || name.get().trim().is_empty() || value.get().is_empty()
                    on:click=save>{move || if sending.get() { "書き込み中…" } else if new { "登録" } else { "変更" }}</button></div>
        </div></div>
    }
}

#[component]
pub fn Secrets() -> impl IntoView {
    let data = RwSignal::new(Value::Null);
    let error = RwSignal::new(String::new());
    let bump = RwSignal::new(0u32);
    let notice = RwSignal::new(None::<Notice>);
    // 開いているダイアログ。空文字列は新規
    let editing = RwSignal::new(None::<String>);
    Effect::new(move |_| {
        bump.track();
        spawn_local(async move {
            let r = call("GET", "/secrets", None).await;
            if r.status == 200 {
                data.set(r.body);
                error.set(String::new());
            } else {
                error.set(r.message());
            }
        });
    });
    // コンテナごとに inspect するため、ほかの一覧より間隔を空ける
    every(Duration::from_secs(30), move || bump.update(|b| *b += 1));
    let delete = move |n: String| {
        if !confirm(&format!("シークレット {n} を削除します。値は元に戻せません。よろしいですか？")) {
            return;
        }
        spawn_local(async move {
            let r = call("DELETE", "/secrets", Some(json!({ "name": n }))).await;
            crate::pages::notify(notice, &r);
            bump.update(|b| *b += 1);
        });
    };
    let row = move |s: Value| {
        let n = name_of(&s);
        let (n1, n2) = (n.clone(), n.clone());
        let used: Vec<String> = s["used_by"].as_array().into_iter().flatten().map(name_of).collect();
        let in_use = !used.is_empty();
        view! {
            <tr data-secret=n.clone()>
                <td>{n.clone()}<br/><small class="muted">{format!("{SECRET_DIR}/{n}/value")}</small></td>
                <td>{if in_use { used.join("、") } else { "なし".into() }}</td>
                <td class="act"><button on:click=move |_| editing.set(Some(n1.clone()))>"値を変更"</button>" "
                    <button class="danger" disabled=in_use title=if in_use { "使用中のコンテナから外すと削除できます" } else { "" }
                        on:click=move |_| delete(n2.clone())>"削除"</button></td>
            </tr>
        }
    };
    view! {
        <div class="heading"><div><h1>"シークレット"</h1>
            <p class="muted">"パスワードや API キーを 1 か所に登録し、複数のコンテナで使います。"</p></div></div>
        <NoticeBar n=notice />
        <Show when=move || !error.get().is_empty()><div class="msg ng">{move || error.get()}</div></Show>
        <Show when=move || data.get()["incomplete"] == true><div class="msg">"一部のコンテナの設定を読み取れないため、「使用中のコンテナ」に出ていないものがあります。"</div></Show>
        <div class="bar"><button id="shared-secret-add" class="primary" on:click=move |_| editing.set(Some(String::new()))>"＋ 登録"</button></div>
        <table id="secrets-table">
            <thead><tr><th>"名前 / コンテナ内のファイル"</th><th>"使用中のコンテナ"</th><th></th></tr></thead>
            <tbody>{move || data.get()["secrets"].as_array().cloned().unwrap_or_default().into_iter().map(row).collect_view()}</tbody>
        </table>
        {move || editing.get().map(|n| view! { <SecretDialog name=n notice=notice on_close=move |saved| {
            editing.set(None);
            if saved { bump.update(|b| *b += 1); }
        } /> })}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toggles_a_volume_line() {
        let on = toggle("data:/data", "db", true);
        assert_eq!(on, "data:/data\ntsw-secret-db:/run/secrets/db:ro");
        assert_eq!(toggle(&on, "db", true), on);
        // 名前が前方一致するだけの別のシークレットは残す
        assert_eq!(toggle("tsw-secret-db2:/x:ro\ntsw-secret-db:/y", "db", false), "tsw-secret-db2:/x:ro");
        assert_eq!((secret_name("tsw-secret-a"), secret_name("data"), secret_name("tsw-secret-")), (Some("a"), None, None));
    }
}

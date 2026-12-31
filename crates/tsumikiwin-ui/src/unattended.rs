//! 設定ページの「サインインしていない間も動かす」。仕様は `docs/RUNTIME.md` 5 章。

use crate::api::call;
use crate::pages::fmt_unix;
use leptos::prelude::*;
use leptos::task::spawn_local;
use serde_json::{json, Value};
use tsumikiwin_shared::remote as remote_state;

#[component]
pub fn Unattended() -> impl IntoView {
    let data = RwSignal::new(Value::Null);
    let bump = RwSignal::new(0u32);
    let confirming = RwSignal::new(false);
    let busy = RwSignal::new(false);
    let err = RwSignal::new(String::new());
    Effect::new(move |_| {
        bump.track();
        spawn_local(async move {
            let r = call("GET", "/unattended", None).await;
            if r.status == 200 {
                data.set(r.body);
            } else {
                err.set(r.message());
            }
        });
    });
    let on = Memo::new(move |_| data.with(|d| d["enabled"] == true));
    let available = Memo::new(move |_| data.with(|d| d["available"] == true));
    let reason = move || data.with(|d| d["reason"].as_str().map(String::from));
    let last = move || data.with(|d| d["last"].clone());
    let set = move |enabled: bool| {
        confirming.set(false);
        busy.set(true);
        err.set(String::new());
        spawn_local(async move {
            let r = call("PUT", "/unattended", Some(json!({ "enabled": enabled }))).await;
            if !r.ok() {
                err.set(r.message());
            }
            busy.set(false);
            bump.update(|b| *b += 1);
        });
    };
    view! {
        <div class="unattended" id="unattended">
            <div class="grow">
                <b>"サインインしていない間も動かす"</b>
                <p class="muted sm">"PC の起動後とサインアウト後も、あなたの権限でコンテナの自動起動とスケジュールを実行します。パスワードは保存しません。"
                    {remote_state::is_remote().then_some("（接続先ではなく、この PC の設定です）")}</p>
                {move || reason().map(|t| view! { <p class="sm" id="unattended-reason">{format!("使えません：{t}")}</p> })}
                <Show when=move || busy.get()><p class="sm" role="status">"確認しています…"</p></Show>
                <Show when=move || !err.get().is_empty()><div class="msg ng" role="alert">{move || err.get()}</div></Show>
                {move || { let l = last(); (!l.is_null()).then(|| view! {
                    <p class="sm" id="unattended-last">
                        <span class="badge" class:run=l["ok"] == true class:warn=l["ok"] != true>{if l["ok"] == true { "成功" } else { "失敗" }}</span>
                        {format!(" {}　{}", fmt_unix(l["at"].as_u64().unwrap_or(0)), l["message"].as_str().unwrap_or(""))}
                    </p>
                }) }}
            </div>
            <div class="seg" role="group" aria-label="サインインしていない間も動かす">
                <button class:on=on aria-pressed=move || on.get().to_string() disabled=move || busy.get() || !available.get()
                    on:click=move |_| if !on.get() { confirming.set(true) }>"有効"</button>
                // 使えなくなった後でも、無効には戻せる
                <button class:on=move || !on.get() aria-pressed=move || (!on.get()).to_string() disabled=move || busy.get() || !(available.get() || on.get())
                    on:click=move |_| if on.get() { set(false) }>"無効"</button>
            </div>
        </div>
        <Show when=move || confirming.get()>
            <div class="dialog-bg"><div class="dialog" id="unattended-dialog">
                <h2>"サインインしていない間も動かしますか？"</h2>
                <ul class="sm">
                    <li>"サインアウトした後と、PC の起動後にまだ誰もサインインしていないときも、あなたの権限で「自動」のコンテナとスケジュールが動きます。"</li>
                    <li>"サインアウトの 15 秒後に、止まっている「自動」のコンテナを起動し直します。手動で止めたものも起動するため、止めておきたいコンテナは「手動」にしてください。"</li>
                    <li>"スケジュールのバックアップの保存先に、ネットワークの共有フォルダは使えません。"</li>
                </ul>
                <p class="sm muted">"有効にする前に、この場で動くかを確かめます。いつでも無効に戻せます。"</p>
                <div class="bar"><span class="spacer"></span>
                    <button on:click=move |_| confirming.set(false)>"キャンセル"</button>
                    <button id="unattended-ok" class="primary" on:click=move |_| set(true)>"確認して有効にする"</button></div>
            </div></div>
        </Show>
    }
}

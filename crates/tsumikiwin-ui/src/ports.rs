//! 公開ポートを既定のブラウザーで開くリンクと、開かないポートの除外リスト。
//!
//! - リンクは `target="_blank"`。画面アプリでは `tsumikiwin-desktop` が受け取って OS の既定のブラウザーに渡す
//! - 除外リストは `/settings/user` の `browser_exclude` にアカウントごとに保存する。未保存なら `DEFAULT_EXCLUDE`

use crate::api::call;
use crate::pages::Notice;
use leptos::prelude::*;
use leptos::task::spawn_local;
use serde_json::json;
use tsumikiwin_shared::ports::{open_url, parse_exclude, PublishedPort, DEFAULT_EXCLUDE};
use tsumikiwin_shared::remote as remote_state;

const KEY: &str = "browser_exclude";

/// 除外リスト。読み込みが終わるまでは `None`（リンクを出さない）。
#[derive(Clone, Copy)]
pub struct BrowserPorts(RwSignal<Option<String>>);

impl BrowserPorts {
    pub fn new() -> Self {
        let text = RwSignal::new(None);
        spawn_local(async move {
            let r = call("GET", "/settings/user", None).await;
            text.set(Some(r.body[KEY].as_str().unwrap_or(DEFAULT_EXCLUDE).to_string()));
        });
        Self(text)
    }

    pub fn url(&self, p: &PublishedPort) -> Option<String> {
        self.0.with(|t| open_url(p, &parse_exclude(t.as_ref()?).ok()?, remote_state::current().as_ref().map(|r| r.open_host.as_str())))
    }
}

/// 公開ポートの表示。起動中で、除外リストに無ければブラウザーで開くリンクにする。
pub fn port_link(p: PublishedPort, label: String, running: bool, browser: BrowserPorts) -> impl IntoView {
    move || match browser.url(&p).filter(|_| running) {
        Some(url) => {
            let title = format!("{url} を既定のブラウザーで開きます");
            view! { <a class="portlink" href=url target="_blank" rel="noopener noreferrer" title=title>{format!("{label} ↗")}</a> }
                .into_any()
        }
        None => view! { <span class="muted">{label.clone()}</span> }.into_any(),
    }
}

/// 設定ページの「ブラウザーで開かないポート」。
#[component]
pub fn ExcludePanel() -> impl IntoView {
    let saved = BrowserPorts::new().0;
    let text = RwSignal::new(String::new());
    let busy = RwSignal::new(false);
    let result = RwSignal::new(None::<Notice>);
    Effect::new(move |_| {
        if let Some(t) = saved.get() {
            text.set(t);
        }
    });
    // `None` は既定に戻す（保存した値を消す）
    let save = move |value: Option<String>| {
        if let Some(Err(bad)) = value.as_deref().map(parse_exclude) {
            let text = format!("「{bad}」を読み取れません。1〜65535 の番号か、8000-8010 のような範囲で入力してください");
            result.set(Some(Notice { ok: false, text }));
            return;
        }
        busy.set(true);
        spawn_local(async move {
            // 渡した項目だけが変わる。null は保存した値を消す
            let r = call("PATCH", "/settings/user", Some(json!({ KEY: value }))).await;
            busy.set(false);
            if r.ok() {
                saved.set(Some(value.unwrap_or_else(|| DEFAULT_EXCLUDE.into())));
            }
            result.set(Some(Notice { ok: r.ok(), text: if r.ok() { "保存しました".into() } else { r.message() } }));
        });
    };
    let off = move || busy.get() || saved.with(Option::is_none);
    view! {
        <section class="panel" id="browser-panel">
            <h3>"ブラウザーで開かないポート"</h3>
            <p class="sm muted">"起動中のコンテナの公開ポートは、クリックすると既定のブラウザーで開きます。ここに書いたポートはリンクにしません。PC 側とコンテナ側のどちらかの番号が合えば除外します。"</p>
            <textarea id="browser-exclude" rows="5" aria-label="ブラウザーで開かないポート" disabled=off
                prop:value=move || text.get() on:input=move |e| text.set(event_target_value(&e))></textarea>
            <p class="sm muted">"カンマか空白で区切ります。8000-8010 のような範囲も使えます。既定は FTP・SSH・SMTP・POP3・IMAP・データベースなどです。"</p>
            {move || result.get().map(|n| view! { <div class="msg" class:ok=n.ok class:ng=!n.ok on:click=move |_| result.set(None)>{n.text}</div> })}
            <div class="bar">
                <button class="primary" id="browser-save" disabled=off on:click=move |_| save(Some(text.get_untracked().trim().to_string()))>"保存"</button>
                <button id="browser-reset" disabled=off on:click=move |_| save(None)>"既定に戻す"</button>
            </div>
        </section>
    }
}

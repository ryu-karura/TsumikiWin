//! 画面下のコンソール：画面操作で実行した wslc コマンドと結果（`GET /api/console`）。
//!
//! - トップバーの「コンソール」で表示・非表示を切り替える（ブラウザーに保存）
//! - 既定は操作（起動・停止など）とジョブだけ。「一覧取得も表示」で 10 秒ごとの一覧取得も出す
//! - 表示中だけ 2 秒ごとに差分（`after`）を取りに行く

use crate::api::call;
use leptos::prelude::*;
use leptos::task::spawn_local;
use serde_json::Value;
use std::time::Duration;

const KEY_OPEN: &str = "tsw.console.open";
const KEY_ALL: &str = "tsw.console.all";
const MAX: usize = 300;

fn storage() -> Option<web_sys::Storage> {
    web_sys::window().and_then(|w| w.local_storage().ok().flatten())
}
pub fn load_flag(key: &str) -> bool {
    storage().and_then(|s| s.get_item(key).ok().flatten()).is_some_and(|v| v == "1")
}
pub fn save_flag(key: &str, on: bool) {
    if let Some(s) = storage() {
        let _ = s.set_item(key, if on { "1" } else { "0" });
    }
}

/// 表示・非表示（トップバーのボタンと共有）。
pub fn open_signal() -> RwSignal<bool> {
    let open = RwSignal::new(load_flag(KEY_OPEN));
    Effect::new(move |_| save_flag(KEY_OPEN, open.get()));
    open
}

fn clock(ms: u64) -> String {
    let d = js_sys::Date::new(&wasm_bindgen::JsValue::from_f64(ms as f64));
    format!("{:02}:{:02}:{:02}", d.get_hours(), d.get_minutes(), d.get_seconds())
}

fn outcome_text(e: &Value) -> (String, &'static str) {
    let o = e["outcome"].as_str().unwrap_or("");
    let exit = e["exit_code"].as_u64().map(|c| format!(" 終了コード {c}")).unwrap_or_default();
    let ms = e["ms"].as_u64().unwrap_or(0);
    match o {
        "running" => ("実行中…".into(), "run"),
        "stream_start" => ("ストリーム開始".into(), "run"),
        "success" => (format!("✓ 成功{exit} · {ms} ms"), "ok"),
        "partial_failure" => (format!("△ 一部失敗{exit} · {ms} ms"), "warn"),
        "cancelled" => ("取消".into(), "warn"),
        "timeout" => (format!("✕ タイムアウト · {ms} ms"), "ng"),
        "launch_error" => ("✕ 起動できません".into(), "ng"),
        _ => (format!("✕ 失敗{exit} · {ms} ms"), "ng"),
    }
}

fn kind_label(k: &str) -> &'static str {
    match k {
        "query" => "取得",
        "action" => "操作",
        "job" => "ジョブ",
        "stream" => "ログ",
        "autostart" => "自動起動",
        _ => "",
    }
}

#[component]
pub fn Console(open: RwSignal<bool>) -> impl IntoView {
    let entries = RwSignal::new(Vec::<Value>::new());
    let last = RwSignal::new(0u64);
    let show_all = RwSignal::new(load_flag(KEY_ALL));
    let error = RwSignal::new(String::new());
    let body = NodeRef::<leptos::html::Div>::new();
    let fetch = move || {
        if !open.get_untracked() {
            return;
        }
        spawn_local(async move {
            let r = call("GET", &format!("/console?after={}", last.get_untracked()), None).await;
            if r.status != 200 {
                error.set(r.message());
                return;
            }
            error.set(String::new());
            let new = r.body["entries"].as_array().cloned().unwrap_or_default();
            if new.is_empty() {
                return;
            }
            let max_seq = new.iter().filter_map(|e| e["seq"].as_u64()).max().unwrap_or(0);
            last.update(|l| *l = (*l).max(max_seq));
            entries.update(|v| {
                for e in new {
                    // 実行中の行は結果で置き換える（同じ id）
                    match v.iter().position(|x| x["id"] == e["id"]) {
                        Some(i) => v[i] = e,
                        None => v.push(e),
                    }
                }
                let over = v.len().saturating_sub(MAX);
                v.drain(..over);
            });
        });
    };
    Effect::new(move |_| {
        if open.get() {
            fetch();
        }
    });
    let _ = set_interval_with_handle(fetch, Duration::from_secs(2));
    let visible = move || {
        let all = show_all.get();
        entries.get().into_iter().filter(|e| all || e["kind"] != "query").collect::<Vec<_>>()
    };
    // 新しい行が来たら一番下までスクロールする
    Effect::new(move |_| {
        let n = visible().len();
        if let Some(el) = body.get() {
            let _ = n;
            el.set_scroll_top(el.scroll_height());
        }
    });
    let clear = move |_| {
        spawn_local(async move {
            let _ = call("DELETE", "/console", None).await;
            entries.set(vec![]);
        });
    };
    view! {
        <Show when=move || open.get()>
            <section class="console" id="console" aria-label="wslc コンソール">
                <div class="console-head">
                    <b>"⌨ コンソール"</b>
                    <span class="muted">"画面操作で実行した wslc コマンド"</span>
                    <span class="spacer"></span>
                    <label class="console-opt"><input type="checkbox" id="console-all" prop:checked=move || show_all.get()
                        on:change=move |e| { let on = event_target_checked(&e); show_all.set(on); save_flag(KEY_ALL, on); } />" 一覧取得も表示"</label>
                    <button class="ghost" on:click=clear title="この画面とサーバーの記録を消します">"消去"</button>
                    <button class="ghost" id="console-close" on:click=move |_| open.set(false) aria-label="コンソールを閉じる">"✕"</button>
                </div>
                <div class="console-body" node_ref=body>
                    <Show when=move || !error.get().is_empty()><div class="cl-err">{move || error.get()}</div></Show>
                    <Show when=move || visible().is_empty()>
                        <div class="cl-empty">"まだ記録がありません。コンテナの起動・停止などを行うと、実行した wslc コマンドと結果がここに出ます。"</div>
                    </Show>
                    <For each=visible key=|e| format!("{}-{}", e["id"], e["seq"]) let(e)>
                        {
                            let (status, cls) = outcome_text(&e);
                            let output = e["output"].as_str().unwrap_or("").to_string();
                            let truncated = e["truncated"] == true;
                            view! {
                                <div class=format!("cl-entry {cls}")>
                                    <div class="cl-line">
                                        <span class="cl-time">{clock(e["t"].as_u64().unwrap_or(0))}</span>
                                        <span class="cl-kind">{kind_label(e["kind"].as_str().unwrap_or(""))}</span>
                                        <span class="cl-cmd"><span class="cl-prompt">"$ "</span>{e["command"].as_str().unwrap_or("").to_string()}</span>
                                        <span class="cl-status">{status}</span>
                                    </div>
                                    <Show when={let o = output.clone(); move || !o.is_empty()}>
                                        <pre class="cl-out">{output.clone()}{if truncated { "\n…（以降は省略）" } else { "" }}</pre>
                                    </Show>
                                </div>
                            }
                        }
                    </For>
                </div>
            </section>
        </Show>
    }
}

//! 設定ページの「常駐処理」。仕様は `docs/RUNTIME.md` 7 章。

use crate::api::call;
use crate::pages::{every, fmt_unix};
use leptos::prelude::*;
use leptos::task::spawn_local;
use serde_json::{json, Value};
use std::time::Duration;
use tsumikiwin_shared::remote as remote_state;

/// 状態の札（見た目のクラスと文言）。
fn badge(state: &str) -> (&'static str, &'static str) {
    match state {
        "running" => ("badge run", "動作中"),
        "stopped" => ("badge warn", "停止中"),
        "failed" => ("badge warn", "失敗"),
        _ => ("badge", "動きません"),
    }
}

/// 処理 1 つの最後の結果。
fn task_line(t: &Value) -> String {
    let last = &t["last"];
    if t["enabled"] != true {
        "動きません（起動方法か設定ファイルによる）".into()
    } else if t["busy"] == true {
        "実行中".into()
    } else if last.is_null() {
        "まだ実行していません".into()
    } else {
        let mark = if last["ok"] == true { "成功" } else { "⚠ 失敗" };
        format!("{}　{mark}：{}", fmt_unix(last["at"].as_u64().unwrap_or(0)), last["message"].as_str().unwrap_or(""))
    }
}

#[component]
pub fn Worker() -> impl IntoView {
    let data = RwSignal::new(Value::Null);
    let busy = RwSignal::new(false);
    let err = RwSignal::new(String::new());
    let load = move || {
        spawn_local(async move {
            let r = call("GET", "/worker", None).await;
            // 操作中に始めた取得の、古い結果で上書きしない
            if r.status == 200 && !busy.try_get_untracked().unwrap_or(true) {
                data.try_set(r.body);
            }
        });
    };
    load();
    every(Duration::from_secs(10), load);
    let set = move |running: bool| {
        busy.set(true);
        err.set(String::new());
        spawn_local(async move {
            let r = call("PUT", "/worker", Some(json!({ "running": running }))).await;
            if r.ok() {
                data.try_set(r.body);
            } else {
                err.try_set(r.message());
            }
            busy.try_set(false);
        });
    };
    let state = Memo::new(move |_| data.with(|d| d["state"].as_str().unwrap_or("off").to_string()));
    let stopped = Memo::new(move |_| data.with(|d| d["stopped"] == true));
    let available = Memo::new(move |_| data.with(|d| d["available"] == true));
    let tasks = move || data.with(|d| d["tasks"].as_array().cloned().unwrap_or_default());
    view! {
        <Show when=move || available.get()>
            <div class="unattended" id="worker">
                <div class="grow">
                    <b>"常駐処理 "</b><span id="worker-state" class=move || badge(&state.get()).0>{move || badge(&state.get()).1}</span>
                    <p class="muted sm">"自動起動・スケジュールなど、決まった時に自動で動く処理です。あなたの分だけを停止・開始します。"
                        {remote_state::is_remote().then_some("（接続先ではなく、この PC の設定です）")}</p>
                    <ul class="tasks sm">
                        {move || tasks().into_iter().map(|t| view! {
                            <li class:mbad=t["enabled"] == true && t["last"]["ok"] == false data-task=t["id"].as_str().unwrap_or("").to_string()>
                                <b>{t["label"].as_str().unwrap_or("").to_string()}</b>" "{task_line(&t)}</li>
                        }).collect_view()}
                    </ul>
                    <Show when=move || stopped.get()>
                        <p class="sm">"開始するまで、自動起動とスケジュールは動きません。動いているコンテナは止めません。「今すぐ実行」は使えます。"</p>
                    </Show>
                    <Show when=move || !err.get().is_empty()><div class="msg ng" role="alert">{move || err.get()}</div></Show>
                </div>
                <button id="worker-toggle" disabled=move || busy.get() on:click=move |_| set(stopped.get_untracked())>
                    {move || if stopped.get() { "▶ 開始" } else { "■ 停止" }}
                </button>
            </div>
        </Show>
    }
}

//! 画面下のコンソール：画面操作で実行した wslc コマンドと結果（`GET /api/console`）。
//!
//! - トップバーの「コンソール」で表示・非表示を切り替える（ブラウザーに保存）
//! - wslc は並行して動くため、実行 1 回ごとにタブを分けて出力を混ぜない。「一覧」タブは全実行の 1 行要約
//! - 新しい実行は自動でタブを開く（「新しい実行を開く」を外すと、今のタブのまま）。タブは最大 `MAX_TABS`
//! - 既定は操作（起動・停止など）・ジョブ・自動起動・スケジュールだけ。「一覧取得も表示」で 10 秒ごとの一覧取得も出す
//! - 表示中だけ 2 秒ごとに差分（`after`）を取りに行く。実行中のジョブはタブで WebSocket から出力を受け取る

use crate::api::call;
use leptos::prelude::*;
use leptos::task::spawn_local;
use serde_json::Value;
use std::time::Duration;

const KEY_OPEN: &str = "tsw.console.open";
const KEY_ALL: &str = "tsw.console.all";
const MAX: usize = 300;
const MAX_TABS: usize = 12;
const KEY_FOLLOW: &str = "tsw.console.follow";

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

/// 画面名（`X-TSW-Screen`）の表示名。
fn screen_label(s: &str) -> &'static str {
    match s {
        "home" => "ホーム",
        "map" => "接続図",
        "containers" => "コンテナ",
        "images" => "イメージ",
        "volumes" => "ボリューム",
        "secrets" => "シークレット",
        "networks" => "ネットワーク",
        "jobs" => "ジョブ",
        "service" => "サービス",
        "settings" => "設定",
        "autostart" => "自動起動",
        "schedule" => "スケジュール",
        _ => "その他",
    }
}

fn kind_label(k: &str) -> &'static str {
    match k {
        "query" => "取得",
        "action" => "操作",
        "job" => "ジョブ",
        "stream" => "ログ",
        "terminal" => "端末",
        "autostart" => "自動起動",
        "schedule" => "スケジュール",
        _ => "",
    }
}

/// タブの見出し用の短いコマンド（`wslc` と `--format json` などのオプションを省く）。
fn short_command(cmd: &str) -> String {
    let parts: Vec<&str> = cmd.split_whitespace().skip(1).collect();
    let mut out = Vec::new();
    let mut skip_value = false;
    for p in parts {
        if skip_value {
            skip_value = false;
            continue;
        }
        if p.starts_with('-') {
            skip_value = matches!(
                p,
                "--format" | "--time" | "--timeout" | "--tail" | "--name" | "-p" | "--publish" | "-e" | "--env" | "-v" | "--volume"
            );
            continue;
        }
        out.push(p);
    }
    let s = out.join(" ");
    if s.chars().count() > 28 {
        format!("{}…", s.chars().take(27).collect::<String>())
    } else {
        s
    }
}

fn is_running(e: &Value) -> bool {
    matches!(e["outcome"].as_str(), Some("running") | Some("stream_start"))
}

/// 実行中のジョブの出力（WebSocket）。タブを閉じる・切り替えると切断する。
#[component]
fn JobLive(job_id: String) -> impl IntoView {
    use wasm_bindgen::prelude::*;
    use wasm_bindgen::JsCast;
    let text = RwSignal::new(String::new());
    let ws = web_sys::WebSocket::new(&crate::api::ws_url(&format!("/jobs/{job_id}/stream"))).ok();
    if let Some(ws) = &ws {
        let cb = Closure::<dyn FnMut(web_sys::MessageEvent)>::new(move |e: web_sys::MessageEvent| {
            if let Some(s) = e.data().as_string() {
                text.update(|t| {
                    if t.len() > 200_000 {
                        t.drain(..50_000);
                    }
                    t.push_str(&s);
                    t.push('\n');
                });
            }
        });
        ws.set_onmessage(Some(cb.as_ref().unchecked_ref()));
        cb.forget();
    }
    let ws = StoredValue::new_local(ws);
    on_cleanup(move || {
        ws.with_value(|w| {
            if let Some(w) = w {
                let _ = w.close();
            }
        })
    });
    view! { <pre class="cl-out live">{move || { let t = text.get(); if t.is_empty() { "出力を待っています…".to_string() } else { t } }}</pre> }
}

#[component]
pub fn Console(open: RwSignal<bool>) -> impl IntoView {
    let entries = RwSignal::new(Vec::<Value>::new());
    let last = RwSignal::new(0u64);
    let show_all = RwSignal::new(load_flag(KEY_ALL));
    let follow = RwSignal::new(storage().and_then(|s| s.get_item(KEY_FOLLOW).ok().flatten()).is_none_or(|v| v == "1"));
    let error = RwSignal::new(String::new());
    // タブ（キー）と、各タブが今表示している記録の id。選択中（None は「一覧」）
    // 1 つのタブには 1 回の実行だけを出す。同じ画面の実行が終わったタブは、その画面の次の実行に再利用する
    let tabs = RwSignal::new(Vec::<u64>::new());
    let tab_entry = RwSignal::new(std::collections::HashMap::<u64, u64>::new());
    let selected = RwSignal::new(None::<u64>);
    let body = NodeRef::<leptos::html::Div>::new();
    let shown = move |e: &Value| show_all.get_untracked() || e["kind"] != "query";
    let find = move |id: u64| entries.with_untracked(|v| v.iter().find(|e| e["id"].as_u64() == Some(id)).cloned());
    let cur = move |key: u64| tab_entry.with_untracked(|m| m.get(&key).copied());
    let busy_tab = move |key: u64| cur(key).and_then(find).is_some_and(|e| is_running(&e));
    let open_tab = move |id: u64, select: bool, reuse: bool| {
        // 既にどこかのタブに出ていればそれを選ぶ
        let shown_in = tabs.get_untracked().into_iter().find(|k| cur(*k) == Some(id));
        let key = match shown_in {
            Some(k) => k,
            None => {
                let screen = find(id).map(|e| e["screen"].as_str().unwrap_or("").to_string()).unwrap_or_default();
                let reusable = if reuse && !screen.is_empty() {
                    tabs.get_untracked()
                        .into_iter()
                        .find(|k| !busy_tab(*k) && cur(*k).and_then(find).is_some_and(|e| e["screen"].as_str() == Some(screen.as_str())))
                } else {
                    None
                };
                let k = reusable.unwrap_or(id);
                tab_entry.update(|m| {
                    m.insert(k, id);
                });
                if reusable.is_none() {
                    tabs.update(|t| t.push(k));
                }
                k
            }
        };
        // 多すぎたら、選択中でも実行中でもない古いタブから閉じる
        while tabs.with_untracked(|t| t.len()) > MAX_TABS {
            let sel = selected.get_untracked();
            match tabs.get_untracked().into_iter().find(|x| Some(*x) != sel && *x != key && !busy_tab(*x)) {
                Some(old) => {
                    tabs.update(|t| t.retain(|x| *x != old));
                    tab_entry.update(|m| {
                        m.remove(&old);
                    });
                }
                None => break,
            }
        }
        if select {
            selected.set(Some(key));
        }
    };
    let close_tab = move |key: u64| {
        tabs.update(|t| t.retain(|x| *x != key));
        tab_entry.update(|m| {
            m.remove(&key);
        });
        if selected.get_untracked() == Some(key) {
            selected.set(tabs.get_untracked().last().copied());
        }
    };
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
            let first_load = last.get_untracked() == 0;
            let max_seq = new.iter().filter_map(|e| e["seq"].as_u64()).max().unwrap_or(0);
            last.update(|l| *l = (*l).max(max_seq));
            let mut added = Vec::new();
            entries.update(|v| {
                for e in new {
                    match v.iter().position(|x| x["id"] == e["id"]) {
                        Some(i) => v[i] = e,
                        None => {
                            if shown(&e) {
                                added.push(e["id"].as_u64().unwrap_or(0));
                            }
                            v.push(e);
                        }
                    }
                }
                let over = v.len().saturating_sub(MAX);
                v.drain(..over);
            });
            // 画面を開き直したときの過去分はタブにしない（「一覧」から開ける）
            if !first_load {
                for id in added {
                    open_tab(id, follow.get_untracked(), true);
                }
            }
        });
    };
    Effect::new(move |_| {
        if open.get() {
            fetch();
        }
    });
    crate::pages::every(Duration::from_secs(2), fetch);
    let entry = move |id: u64| entries.with(|v| v.iter().find(|e| e["id"].as_u64() == Some(id)).cloned());
    let visible = move || {
        let all = show_all.get();
        entries.get().into_iter().filter(|e| all || e["kind"] != "query").collect::<Vec<_>>()
    };
    // 一覧・出力が増えたら一番下までスクロールする
    Effect::new(move |_| {
        let _ = (visible().len(), selected.get(), entries.with(|v| v.len()));
        if let Some(el) = body.get() {
            el.set_scroll_top(el.scroll_height());
        }
    });
    let clear = move |_| {
        spawn_local(async move {
            let _ = call("DELETE", "/console", None).await;
            entries.set(vec![]);
            tabs.set(vec![]);
            tab_entry.set(Default::default());
            selected.set(None);
        });
    };
    // 選択中のタブの記録。その記録が変わったときだけ描き直す（実行中のジョブの接続を保つ）
    let detail = Memo::new(move |_| selected.get().and_then(|k| tab_entry.with(|m| m.get(&k).copied())).and_then(entry));
    let running_count = move || entries.with(|v| v.iter().filter(|e| is_running(e) && e["kind"] != "stream").count());

    view! {
        <Show when=move || open.get()>
            <section class="console" id="console" aria-label="wslc コンソール">
                <div class="console-head">
                    <b>"⌨ コンソール"</b>
                    <span class="muted">{move || match running_count() { 0 => "画面操作で実行した wslc コマンド".to_string(), n => format!("{n} 件実行中") }}</span>
                    <span class="spacer"></span>
                    <label class="console-opt" title="新しく実行したコマンドのタブを自動で開いて表示します">
                        <input type="checkbox" id="console-follow" prop:checked=move || follow.get()
                            on:change=move |e| { let on = event_target_checked(&e); follow.set(on); save_flag(KEY_FOLLOW, on); } />" 新しい実行を開く"</label>
                    <label class="console-opt"><input type="checkbox" id="console-all" prop:checked=move || show_all.get()
                        on:change=move |e| { let on = event_target_checked(&e); show_all.set(on); save_flag(KEY_ALL, on); } />" 一覧取得も表示"</label>
                    <button class="ghost" on:click=clear title="すべてのタブと記録を消します">"消去"</button>
                    <button class="ghost" id="console-close" on:click=move |_| open.set(false) aria-label="コンソールを閉じる">"✕"</button>
                </div>
                <div class="cl-tabs" role="tablist">
                    <button class="cl-tab" role="tab" id="console-tab-list" class:on=move || selected.get().is_none()
                        aria-selected=move || selected.get().is_none().to_string() on:click=move |_| selected.set(None)>
                        {move || format!("≡ 一覧（{}）", visible().len())}
                    </button>
                    <For each=move || tabs.get() key=|id| *id let(id)>
                        {
                            let shown_entry = move || tab_entry.with(|m| m.get(&id).copied()).and_then(entry);
                            let label = move || shown_entry().map(|e| format!("{} · {}", screen_label(e["screen"].as_str().unwrap_or("")), short_command(e["command"].as_str().unwrap_or("")))).unwrap_or_default();
                            let cls = move || shown_entry().map(|e| outcome_text(&e).1).unwrap_or("");
                            view! {
                                <span class=move || format!("cl-tab {}", cls()) class:on=move || selected.get() == Some(id) role="tab"
                                    aria-selected=move || (selected.get() == Some(id)).to_string() data-id=id.to_string()>
                                    <button class="cl-tab-main" on:click=move |_| selected.set(Some(id)) title=move || shown_entry().map(|e| e["command"].as_str().unwrap_or("").to_string()).unwrap_or_default()>
                                        <i class="cl-dot"></i>{label}
                                    </button>
                                    <button class="cl-tab-x" aria-label="タブを閉じる" on:click=move |_| close_tab(id)>"×"</button>
                                </span>
                            }
                        }
                    </For>
                </div>
                <div class="console-body" node_ref=body>
                    <Show when=move || !error.get().is_empty()><div class="cl-err">{move || error.get()}</div></Show>
                    {move || match selected.get().map(|_| detail.get()) {
                        None => view! {
                            <Show when=move || visible().is_empty()>
                                <div class="cl-empty">"まだ記録がありません。コンテナの起動・停止などを行うと、実行した wslc コマンドごとにタブが開きます。"</div>
                            </Show>
                            <div class="cl-list">
                                <For each=visible key=|e| format!("{}-{}", e["id"], e["seq"]) let(e)>
                                    {
                                        let (status, cls) = outcome_text(&e);
                                        let id = e["id"].as_u64().unwrap_or(0);
                                        view! {
                                            <button class=format!("cl-row {cls}") on:click=move |_| open_tab(id, true, false) title="タブで開く">
                                                <span class="cl-time">{clock(e["t"].as_u64().unwrap_or(0))}</span>
                                                <span class="cl-kind">{kind_label(e["kind"].as_str().unwrap_or(""))}</span>
                                                <span class="cl-cmd"><span class="cl-prompt">"$ "</span>{e["command"].as_str().unwrap_or("").to_string()}</span>
                                                <span class="cl-status">{status}</span>
                                            </button>
                                        }
                                    }
                                </For>
                            </div>
                        }.into_any(),
                        Some(d) => match d {
                            None => view! { <div class="cl-empty">"この記録は消去されました。"</div> }.into_any(),
                            Some(e) => {
                                let (status, cls) = outcome_text(&e);
                                let output = e["output"].as_str().unwrap_or("").to_string();
                                let truncated = e["truncated"] == true;
                                let live = e["job_id"].as_str().filter(|_| is_running(&e)).map(String::from);
                                view! {
                                    <div class=format!("cl-detail {cls}") id="console-detail">
                                        <div class="cl-line">
                                            <span class="cl-time">{clock(e["t"].as_u64().unwrap_or(0))}</span>
                                            <span class="cl-kind">{kind_label(e["kind"].as_str().unwrap_or(""))}</span>
                                            <span class="cl-cmd"><span class="cl-prompt">"$ "</span>{e["command"].as_str().unwrap_or("").to_string()}</span>
                                            <span class="cl-status">{status}</span>
                                        </div>
                                        {match live {
                                            Some(job) => view! { <JobLive job_id=job /> }.into_any(),
                                            None if output.is_empty() && is_running(&e) => view! { <pre class="cl-out">"実行中…"</pre> }.into_any(),
                                            None if output.is_empty() => view! { <pre class="cl-out muted">"（出力なし）"</pre> }.into_any(),
                                            None => view! { <pre class="cl-out">{output}{if truncated { "\n…（以降は省略）" } else { "" }}</pre> }.into_any(),
                                        }}
                                    </div>
                                }.into_any()
                            }
                        },
                    }}
                </div>
            </section>
        </Show>
    }
}

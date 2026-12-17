//! 各画面。一覧は 10 秒ごとのポーリングで更新（6.2 節）。

use crate::api::{self, call, first_host_port};
use leptos::prelude::*;
use leptos::task::spawn_local;
use serde_json::{json, Value};
use std::collections::HashSet;
use std::time::Duration;

/// 結果メッセージ表示用。
#[derive(Clone, Default, PartialEq)]
struct Notice {
    ok: bool,
    text: String,
}

fn notify(n: RwSignal<Option<Notice>>, r: &api::Reply) {
    n.set(Some(Notice { ok: r.ok(), text: if r.ok() { "完了しました".into() } else { r.message() } }));
}

#[component]
fn NoticeBar(n: RwSignal<Option<Notice>>) -> impl IntoView {
    view! {
        {move || n.get().map(|x| view! { <div class="msg" class:ok=x.ok class:ng=!x.ok on:click=move |_| n.set(None)>{x.text}</div> })}
    }
}

/// 一覧取得＋自動更新。`bump` を増やすと即再取得。
fn use_list(path: &'static str) -> (RwSignal<Vec<Value>>, RwSignal<String>, RwSignal<u32>) {
    let rows = RwSignal::new(Vec::<Value>::new());
    let error = RwSignal::new(String::new());
    let bump = RwSignal::new(0u32);
    Effect::new(move |_| {
        bump.track();
        spawn_local(async move {
            let r = call("GET", path, None).await;
            if r.status == 200 {
                rows.set(r.body.as_array().cloned().unwrap_or_default());
                error.set(String::new());
            } else {
                error.set(r.message());
            }
        });
    });
    let _ = set_interval_with_handle(move || bump.update(|b| *b += 1), Duration::from_secs(10));
    (rows, error, bump)
}

/// 系列の値を計算する関数（サンプル列、現在のサンプル、コンテナ名、添字）。
type ValueFn<'a> = &'a dyn Fn(&[Value], &Value, &str, usize) -> f64;

/// リソース使用量の履歴（サービスが定期収集したもの）を 10 秒ごとに取得する。
fn use_metrics() -> RwSignal<Vec<Value>> {
    let samples = RwSignal::new(Vec::<Value>::new());
    let bump = RwSignal::new(0u32);
    Effect::new(move |_| {
        bump.track();
        spawn_local(async move {
            let r = call("GET", "/metrics", None).await;
            if r.status == 200 {
                samples.set(r.body["samples"].as_array().cloned().unwrap_or_default());
            }
        });
    });
    let _ = set_interval_with_handle(move || bump.update(|b| *b += 1), Duration::from_secs(10));
    samples
}

#[component]
pub fn Home(healthy: RwSignal<Option<bool>>, version: RwSignal<String>, session: String) -> impl IntoView {
    use crate::charts::{fmt_bytes, fmt_percent, names_of, value_of, LineChart, Series, COLORS};
    let (containers, _, _) = use_list("/containers?all=true");
    let (images, _, _) = use_list("/images");
    let (volumes, _, _) = use_list("/volumes");
    let metrics = use_metrics();
    let running = move || containers.get().iter().filter(|r| r["running"] == true).count();
    let total = move || containers.get().len();
    let unused = move || images.get().iter().filter(|r| r["Containers"].as_str().map(|c| c == "0").unwrap_or(false)).count();

    let ts = move || metrics.get().iter().map(|s| s["t"].as_u64().unwrap_or(0)).collect::<Vec<_>>();
    // 名前ごとの系列を作る共通処理
    let series_of = move |f: ValueFn, skip_first: bool| -> Vec<Series> {
        let m = metrics.get();
        let names = names_of(&m, COLORS.len());
        names
            .iter()
            .enumerate()
            .map(|(k, name)| Series {
                name: name.clone(),
                color: COLORS[k % COLORS.len()],
                values: m.iter().enumerate().skip(usize::from(skip_first)).map(|(i, s)| f(&m, s, name, i)).collect(),
            })
            .collect()
    };
    let cpu = move || series_of(&|_, s, n, _| value_of(s, n, "cpu"), false);
    let mem = move || series_of(&|_, s, n, _| value_of(s, n, "mem"), false);
    // ネットワークはカウンタの累計なので、前回との差を秒あたりに直す
    let net = move || {
        series_of(
            &|m, s, n, i| {
                let cur = value_of(s, n, "net_rx") + value_of(s, n, "net_tx");
                let prev = value_of(&m[i - 1], n, "net_rx") + value_of(&m[i - 1], n, "net_tx");
                let dt = (s["t"].as_u64().unwrap_or(0).saturating_sub(m[i - 1]["t"].as_u64().unwrap_or(0))).max(1) as f64;
                ((cur - prev) / dt).max(0.0)
            },
            true,
        )
    };
    let net_ts = move || ts().into_iter().skip(1).collect::<Vec<_>>();
    let latest = move || metrics.get().last().and_then(|s| s["containers"].as_array().cloned()).unwrap_or_default();
    let fmt_rate: fn(f64) -> String = |v| format!("{}/s", fmt_bytes(v));
    let fmt_b: fn(f64) -> String = fmt_bytes;
    let fmt_p: fn(f64) -> String = fmt_percent;

    view! {
        <div class="heading"><div><h1>"ホーム"</h1><p>{move || format!("wslc {} / セッション {}", version.get(), session)}</p></div></div>
        {move || match healthy.get() {
            Some(false) => view! { <div class="msg ng">"wslc が応答しません。WSL の更新（wsl --update）と、サービスの設定（wslc のパス）を確認してください。"</div> }.into_any(),
            _ => view! { <span></span> }.into_any(),
        }}
        <div class="stats">
            <div class="stat"><div class="label">"実行中コンテナ"</div><strong>{running}</strong><div class="delta ok">{move || format!("全 {} 件中", total())}</div></div>
            <div class="stat"><div class="label">"停止中"</div><strong>{move || total() - running()}</strong><div class="delta">"コンテナ"</div></div>
            <div class="stat"><div class="label">"イメージ"</div><strong>{move || images.get().len()}</strong><div class="delta warn">{move || format!("未使用 {} 件", unused())}</div></div>
            <div class="stat"><div class="label">"ボリューム"</div><strong>{move || volumes.get().len()}</strong><div class="delta">"一覧"</div></div>
        </div>
        <div class="grid2">
            <div class="panel">
                <div class="panelhead"><span>"CPU 使用率（コンテナ別）"</span><span class="muted sm">"10 秒ごとに収集 / 直近 1 時間"</span></div>
                {move || view! { <LineChart series=cpu() ts=ts() fmt=fmt_p min_max=10.0 /> }}
            </div>
            <div class="panel">
                <div class="panelhead"><span>"実行中コンテナの現在値"</span><span class="muted sm">"container stats"</span></div>
                {move || {
                    let rows = latest();
                    if rows.is_empty() {
                        view! { <div class="empty">"実行中のコンテナはありません。"</div> }.into_any()
                    } else {
                        rows.into_iter().map(|c| {
                            let cpu = c["cpu"].as_f64().unwrap_or(0.0);
                            let mem = c["mem"].as_f64().unwrap_or(0.0);
                            let lim = c["mem_limit"].as_f64().unwrap_or(0.0);
                            let mp = if lim > 0.0 { mem / lim * 100.0 } else { 0.0 };
                            view! {
                                <div class="cres">
                                    <div class="cname">{c["name"].as_str().unwrap_or("").to_string()}<span class="muted sm">{format!("PID {}", c["pids"])}</span></div>
                                    <div class="meter"><span>"CPU"</span><div class="mbar"><i style=format!("width:{:.1}%", cpu.clamp(0.0, 100.0))></i></div><b>{fmt_percent(cpu)}</b></div>
                                    <div class="meter"><span>"メモリ"</span><div class="mbar t"><i style=format!("width:{:.1}%", mp.clamp(0.0, 100.0).max(if mem > 0.0 { 1.0 } else { 0.0 }))></i></div><b>{fmt_bytes(mem)}</b></div>
                                </div>
                            }
                        }).collect_view().into_any()
                    }
                }}
            </div>
        </div>
        <div class="grid2 even">
            <div class="panel">
                <div class="panelhead"><span>"メモリ使用量"</span><span class="muted sm">"RSS 相当"</span></div>
                {move || view! { <LineChart series=mem() ts=ts() fmt=fmt_b min_max=16.0 * 1024.0 * 1024.0 /> }}
            </div>
            <div class="panel">
                <div class="panelhead"><span>"ネットワーク I/O（送受信の合計）"</span><span class="muted sm">"1 秒あたり"</span></div>
                {move || view! { <LineChart series=net() ts=net_ts() fmt=fmt_rate min_max=1024.0 /> }}
            </div>
        </div>
    }
}

#[component]
pub fn Containers() -> impl IntoView {
    let (rows, error, bump) = use_list("/containers?all=true");
    let (stats, _, _) = use_list("/containers/stats");
    let stat_of = move |id: &str, key: &str| -> String {
        stats
            .get()
            .iter()
            .find(|s| s["ID"].as_str() == Some(id))
            .map(|s| match &s[key] {
                Value::String(t) => t.clone(),
                Value::Null => String::new(),
                v => v.to_string(),
            })
            .unwrap_or_else(|| "—".into())
    };
    let selected = RwSignal::new(HashSet::<String>::new());
    let only_running = RwSignal::new(false);
    let query = RwSignal::new(String::new());
    let notice = RwSignal::new(None::<Notice>);
    let show_run = RwSignal::new(false);
    let logs_for = RwSignal::new(None::<String>);

    let act = move |action: &'static str, ids: Vec<String>| {
        if ids.is_empty() {
            return;
        }
        if action == "remove" && !confirm(&format!("{} 件のコンテナを削除します。よろしいですか？", ids.len())) {
            return;
        }
        spawn_local(async move {
            let r = call("POST", "/containers/actions", Some(json!({ "action": action, "ids": ids }))).await;
            notify(notice, &r);
            selected.set(HashSet::new());
            bump.update(|b| *b += 1);
        });
    };
    let visible = move || {
        let q = query.get().to_lowercase();
        rows.get()
            .into_iter()
            .filter(|r| !only_running.get() || r["running"] == true)
            .filter(|r| {
                q.is_empty()
                    || r["summary"]["Names"].as_str().unwrap_or("").to_lowercase().contains(&q)
                    || r["summary"]["Image"].as_str().unwrap_or("").to_lowercase().contains(&q)
            })
            .collect::<Vec<_>>()
    };
    view! {
        <div class="heading"><div><h1>"コンテナ"</h1></div></div>
        <NoticeBar n=notice />
        <Show when=move || !error.get().is_empty()><div class="msg ng">{move || error.get()}</div></Show>
        <div class="bar">
            <input placeholder="名前・イメージで検索" on:input=move |e| query.set(event_target_value(&e)) />
            <label><input type="checkbox" on:change=move |e| only_running.set(event_target_checked(&e)) />" 実行中のみ"</label>
            <span class="spacer"></span>
            <span class="muted">{move || format!("選択中 {} 件", selected.get().len())}</span>
            <button disabled=move || selected.get().is_empty() on:click=move |_| act("start", selected.get().into_iter().collect())>"▶ 起動"</button>
            <button disabled=move || selected.get().is_empty() on:click=move |_| act("stop", selected.get().into_iter().collect())>"■ 停止"</button>
            <button disabled=move || selected.get().is_empty() on:click=move |_| act("restart", selected.get().into_iter().collect())>"⟳ 再起動"</button>
            <button class="danger" disabled=move || selected.get().is_empty() on:click=move |_| act("remove", selected.get().into_iter().collect())>"削除"</button>
            <button class="primary" on:click=move |_| show_run.set(true)>"+ コンテナ実行"</button>
        </div>
        <table>
            <thead><tr><th></th><th>"名前"</th><th>"イメージ"</th><th>"状態"</th><th>"CPU"</th><th>"メモリ（使用 / 上限）"</th><th>"PID"</th><th>"ポート"</th><th></th></tr></thead>
            <tbody>
                <For each=visible key=|r| r["summary"]["ID"].as_str().unwrap_or("").to_string() + r["summary"]["State"].as_str().unwrap_or("") let(r)>
                    {
                        let id = r["summary"]["ID"].as_str().unwrap_or("").to_string();
                        let name = r["summary"]["Names"].as_str().unwrap_or("").to_string();
                        let running = r["running"] == true;
                        let ports = r["summary"]["Ports"].as_str().unwrap_or("").to_string();
                        let port = first_host_port(&ports);
                        let (sid, sid2, sid3) = (id.clone(), id.clone(), id.clone());
                        let (i1, i2, i3, i4, i5) = (id.clone(), id.clone(), id.clone(), id.clone(), id.clone());
                        view! {
                            <tr>
                                <td><input type="checkbox" prop:checked=move || selected.get().contains(&i1)
                                    on:change=move |e| { let on = event_target_checked(&e); selected.update(|s| { if on { s.insert(i2.clone()); } else { s.remove(&i2); } }) } /></td>
                                <td>{name}</td>
                                <td>{r["summary"]["Image"].as_str().unwrap_or("").to_string()}</td>
                                <td><span class="badge" class:run=running>{r["summary"]["State"].as_str().unwrap_or("").to_string()}</span></td>
                                <td>{move || stat_of(&sid, "CPUPerc")}</td>
                                <td>{move || { let u = stat_of(&sid2, "MemUsage"); let p = stat_of(&sid2, "MemPerc"); if p == "—" { u } else { format!("{u}（{p}）") } }}</td>
                                <td>{move || stat_of(&sid3, "PIDs")}</td>
                                <td>{match port { Some(p) => view! { <a href=format!("http://localhost:{p}") target="_blank" rel="noopener">{format!("{p} ↗")}</a> }.into_any(), None => view! { <span class="muted">{ports.clone()}</span> }.into_any() }}</td>
                                <td class="act">
                                    <button on:click=move |_| act(if running { "stop" } else { "start" }, vec![i3.clone()])>{if running { "■" } else { "▶" }}</button>
                                    <button on:click=move |_| act("restart", vec![i4.clone()])>"⟳"</button>
                                    <button on:click=move |_| logs_for.set(Some(i5.clone()))>"ログ"</button>
                                </td>
                            </tr>
                        }
                    }
                </For>
            </tbody>
        </table>
        <Show when=move || show_run.get()><RunDialog on_close=move |done| { show_run.set(false); if done { bump.update(|b| *b += 1); } } notice=notice /></Show>
        {move || logs_for.get().map(|id| view! { <LogsDialog id=id on_close=move || logs_for.set(None) /> })}
    }
}

fn confirm(msg: &str) -> bool {
    web_sys::window().and_then(|w| w.confirm_with_message(msg).ok()).unwrap_or(false)
}

fn lines(s: &str) -> Vec<String> {
    s.lines().map(str::trim).filter(|l| !l.is_empty()).map(String::from).collect()
}

#[component]
fn RunDialog(on_close: impl Fn(bool) + 'static + Copy + Send + Sync, notice: RwSignal<Option<Notice>>) -> impl IntoView {
    let image = RwSignal::new(String::new());
    let name = RwSignal::new(String::new());
    let ports = RwSignal::new(String::new());
    let volumes = RwSignal::new(String::new());
    let env = RwSignal::new(String::new());
    let restart = RwSignal::new(String::new());
    let err = RwSignal::new(String::new());
    let preview = RwSignal::new(String::new());
    let body = move || {
        let opt = |s: String| if s.is_empty() { Value::Null } else { Value::String(s) };
        json!({ "image": image.get_untracked(), "name": opt(name.get_untracked()), "ports": lines(&ports.get_untracked()),
                "volumes": lines(&volumes.get_untracked()), "env": lines(&env.get_untracked()), "restart": opt(restart.get_untracked()) })
    };
    let run = move |_| {
        let b = body();
        spawn_local(async move {
            let r = call("POST", "/containers", Some(b)).await;
            if r.ok() {
                if let Some(c) = r.body["data"]["command"].as_str() {
                    preview.set(c.to_string());
                }
                notify(notice, &r);
                on_close(true);
            } else {
                err.set(r.message());
            }
        });
    };
    view! {
        <div class="dialog-bg"><div class="dialog">
            <h2>"コンテナ実行"</h2>
            <label>"イメージ（必須）"<input placeholder="nginx:latest" on:input=move |e| image.set(event_target_value(&e)) /></label>
            <label>"コンテナ名"<input on:input=move |e| name.set(event_target_value(&e)) /></label>
            <label>"ポート（ホスト:コンテナ/プロトコル、1 行 1 件）"<textarea rows="2" placeholder="8080:80/tcp" on:input=move |e| ports.set(event_target_value(&e))></textarea></label>
            <label>"ボリューム（名前またはホストパス:コンテナパス）"<textarea rows="2" on:input=move |e| volumes.set(event_target_value(&e))></textarea></label>
            <label>"環境変数（KEY=VALUE）"<textarea rows="2" on:input=move |e| env.set(event_target_value(&e))></textarea></label>
            <label>"再起動ポリシー"
                <select on:change=move |e| restart.set(event_target_value(&e))>
                    <option value="">"指定なし"</option><option value="no">"no"</option><option value="always">"always"</option>
                    <option value="on-failure">"on-failure"</option><option value="unless-stopped">"unless-stopped"</option>
                </select></label>
            <Show when=move || !err.get().is_empty()><div class="msg ng">{move || err.get()}</div></Show>
            <div class="bar"><span class="spacer"></span>
                <button on:click=move |_| on_close(false)>"キャンセル"</button>
                <button class="primary" disabled=move || image.get().is_empty() on:click=run>"実行"</button></div>
        </div></div>
    }
}

#[component]
fn LogsDialog(id: String, on_close: impl Fn() + 'static + Copy + Send + Sync) -> impl IntoView {
    use wasm_bindgen::prelude::*;
    use wasm_bindgen::JsCast;
    let text = RwSignal::new(String::new());
    let ws = web_sys::WebSocket::new(&api::ws_url(&format!("/containers/{id}/logs"))).ok();
    if let Some(ws) = ws.clone() {
        let cb = Closure::<dyn FnMut(web_sys::MessageEvent)>::new(move |e: web_sys::MessageEvent| {
            if let Some(s) = e.data().as_string() {
                text.update(|t| {
                    if t.len() > 2_000_000 {
                        t.drain(..500_000);
                    }
                    t.push_str(&s);
                    t.push('\n');
                });
            }
        });
        ws.set_onmessage(Some(cb.as_ref().unchecked_ref()));
        cb.forget();
    }
    let close = move |_| {
        if let Some(ws) = &ws {
            let _ = ws.close();
        }
        on_close();
    };
    view! {
        <div class="dialog-bg"><div class="dialog" style="width:min(900px,95vw)">
            <h2>{format!("ログ: {id}")}</h2>
            <pre class="log">{move || text.get()}</pre>
            <div class="bar"><button on:click=move |_| text.set(String::new())>"クリア"</button><span class="spacer"></span><button on:click=close>"閉じる"</button></div>
        </div></div>
    }
}

#[component]
pub fn Images() -> impl IntoView {
    let (rows, error, bump) = use_list("/images");
    let notice = RwSignal::new(None::<Notice>);
    let pull_ref = RwSignal::new(String::new());
    let delete = move |reference: String| {
        if !confirm(&format!("イメージ {reference} を削除します。よろしいですか？")) {
            return;
        }
        spawn_local(async move {
            let r = call("DELETE", "/images", Some(json!({ "refs": [reference] }))).await;
            notify(notice, &r);
            bump.update(|b| *b += 1);
        });
    };
    let pull = move |_| {
        let image = pull_ref.get_untracked();
        spawn_local(async move {
            let r = call("POST", "/images/pull", Some(json!({ "ref": image }))).await;
            if r.status == 202 {
                notice.set(Some(Notice {
                    ok: true, text: "Pull を開始しました。進捗は「ジョブ・操作ログ」で確認できます。".into()
                }));
            } else {
                notify(notice, &r);
            }
        });
    };
    let prune = move |_| {
        if !confirm("未使用（dangling）のイメージを削除します。よろしいですか？") {
            return;
        }
        spawn_local(async move {
            let r = call("POST", "/images/prune", Some(json!({ "all": false }))).await;
            notify(notice, &r);
            bump.update(|b| *b += 1);
        });
    };
    view! {
        <div class="heading"><div><h1>"イメージ"</h1></div></div>
        <NoticeBar n=notice />
        <Show when=move || !error.get().is_empty()><div class="msg ng">{move || error.get()}</div></Show>
        <div class="bar">
            <input placeholder="Pull するイメージ（例: nginx:latest）" size="34" on:input=move |e| pull_ref.set(event_target_value(&e)) />
            <button class="primary" disabled=move || pull_ref.get().is_empty() on:click=pull>"Pull"</button>
            <span class="spacer"></span>
            <button on:click=prune>"クリーンアップ"</button>
        </div>
        <table>
            <thead><tr><th>"リポジトリ:タグ"</th><th>"ID"</th><th>"サイズ"</th><th>"作成"</th><th>"状態"</th><th></th></tr></thead>
            <tbody>
                <For each=move || rows.get() key=|r| r["summary"]["ID"].as_str().unwrap_or("").to_string() + r["reference"].as_str().unwrap_or("") let(r)>
                    {
                        let reference = r["reference"].as_str().unwrap_or("").to_string();
                        let state = if r["dangling"] == true { "dangling" } else if r["in_use"] == true { "使用中" } else { "未使用" };
                        let rf = reference.clone();
                        view! { <tr>
                            <td>{reference}</td>
                            <td class="muted">{r["summary"]["ID"].as_str().unwrap_or("").chars().take(19).collect::<String>()}</td>
                            <td>{r["summary"]["Size"].as_str().unwrap_or("").to_string()}</td>
                            <td>{r["summary"]["CreatedSince"].as_str().unwrap_or("").to_string()}</td>
                            <td><span class="badge">{state}</span></td>
                            <td class="act"><button class="danger" on:click=move |_| delete(rf.clone())>"削除"</button></td>
                        </tr> }
                    }
                </For>
            </tbody>
        </table>
    }
}

/// ボリューム・ネットワーク共通の一覧（作成・削除）。
#[component]
pub fn Resources(kind: &'static str, title: &'static str) -> impl IntoView {
    let path: &'static str = if kind == "volumes" { "/volumes" } else { "/networks" };
    let (rows, error, bump) = use_list(path);
    let notice = RwSignal::new(None::<Notice>);
    let new_name = RwSignal::new(String::new());
    let create = move |_| {
        let n = new_name.get_untracked();
        spawn_local(async move {
            let r = call("POST", path, Some(json!({ "name": n }))).await;
            notify(notice, &r);
            bump.update(|b| *b += 1);
        });
    };
    let delete = move |n: String| {
        if !confirm(&format!("{n} を削除します。よろしいですか？")) {
            return;
        }
        spawn_local(async move {
            let r = call("DELETE", path, Some(json!({ "names": [n] }))).await;
            notify(notice, &r);
            bump.update(|b| *b += 1);
        });
    };
    view! {
        <div class="heading"><div><h1>{title}</h1></div></div>
        <NoticeBar n=notice />
        <Show when=move || !error.get().is_empty()><div class="msg ng">{move || error.get()}</div></Show>
        <div class="bar">
            <input placeholder="新しい名前（英数字と _.-）" on:input=move |e| new_name.set(event_target_value(&e)) />
            <button class="primary" disabled=move || new_name.get().is_empty() on:click=create>"作成"</button>
        </div>
        <table>
            <thead><tr><th>"名前"</th><th>"ドライバ"</th><th></th></tr></thead>
            <tbody>
                <For each=move || rows.get() key=|r| r["Name"].as_str().unwrap_or("").to_string() let(r)>
                    {
                        let n = r["Name"].as_str().unwrap_or("").to_string();
                        let n2 = n.clone();
                        view! { <tr><td>{n}</td><td>{r["Driver"].as_str().unwrap_or("").to_string()}</td>
                            <td class="act"><button class="danger" on:click=move |_| delete(n2.clone())>"削除"</button></td></tr> }
                    }
                </For>
            </tbody>
        </table>
    }
}

#[component]
pub fn Jobs() -> impl IntoView {
    let data = RwSignal::new(Value::Null);
    let bump = RwSignal::new(0u32);
    let log_of = RwSignal::new(String::new());
    Effect::new(move |_| {
        bump.track();
        spawn_local(async move {
            let r = call("GET", "/jobs", None).await;
            if r.status == 200 {
                data.set(r.body);
            }
        });
    });
    let _ = set_interval_with_handle(move || bump.update(|b| *b += 1), Duration::from_secs(3));
    let list = move |key: &'static str| data.get()[key].as_array().cloned().unwrap_or_default();
    view! {
        <div class="heading"><div><h1>"ジョブ・操作ログ"</h1></div></div>
        <h3>"実行中"</h3>
        <table><thead><tr><th>"種別"</th><th>"対象"</th><th>"状態"</th><th></th></tr></thead><tbody>
            <For each=move || list("running") key=|j| j["id"].as_str().unwrap_or("").to_string() + j["state"].as_str().unwrap_or("") let(j)>
                {
                    let id = j["id"].as_str().unwrap_or("").to_string();
                    let running = j["state"] == "running";
                    view! { <tr><td>{j["kind"].as_str().unwrap_or("").to_string()}</td><td>{j["title"].as_str().unwrap_or("").to_string()}</td>
                        <td><span class="badge" class:run=running>{j["state"].as_str().unwrap_or("").to_string()}</span></td>
                        <td class="act"><Show when=move || running><button on:click={let id = id.clone(); move |_| { let id = id.clone(); spawn_local(async move { let _ = call("DELETE", &format!("/jobs/{id}"), None).await; bump.update(|b| *b += 1); }) }}>"取消"</button></Show></td></tr> }
                }
            </For>
        </tbody></table>
        <h3>"履歴"</h3>
        <table><thead><tr><th>"種別"</th><th>"対象"</th><th>"結果"</th><th>"終了コード"</th><th></th></tr></thead><tbody>
            <For each=move || list("history") key=|j| j["id"].as_str().unwrap_or("").to_string() let(j)>
                {
                    let log = j["log"].as_str().unwrap_or("").to_string();
                    view! { <tr><td>{j["kind"].as_str().unwrap_or("").to_string()}</td><td>{j["title"].as_str().unwrap_or("").to_string()}</td>
                        <td>{j["outcome"].as_str().unwrap_or("").to_string()}</td><td>{j["exit_code"].to_string()}</td>
                        <td class="act"><button on:click=move |_| log_of.set(log.clone())>"ログ"</button></td></tr> }
                }
            </For>
        </tbody></table>
        <Show when=move || !log_of.get().is_empty()>
            <div class="dialog-bg"><div class="dialog" style="width:min(900px,95vw)"><pre class="log">{move || log_of.get()}</pre>
                <div class="bar"><span class="spacer"></span><button on:click=move |_| log_of.set(String::new())>"閉じる"</button></div></div></div>
        </Show>
    }
}

/// 設定：動作モードの表示と、サービス登録（単体モードのとき）。
#[component]
pub fn Settings() -> impl IntoView {
    let status = RwSignal::new(Value::Null);
    let bump = RwSignal::new(0u32);
    let busy = RwSignal::new(false);
    let notice = RwSignal::new(None::<Notice>);
    Effect::new(move |_| {
        bump.track();
        spawn_local(async move {
            let r = call("GET", "/service/status", None).await;
            if r.status == 200 {
                status.set(r.body);
            }
        });
    });
    let _ = set_interval_with_handle(move || bump.update(|b| *b += 1), Duration::from_secs(3));
    let mode = move || status.get()["mode"].as_str().unwrap_or("").to_string();
    let flag = move |k: &'static str| status.get()[k].as_bool().unwrap_or(false);
    let register = move |_| {
        busy.set(true);
        notice.set(Some(Notice {
            ok: true, text: "管理者権限の確認（UAC）が表示されます。許可してください".into()
        }));
        spawn_local(async move {
            let r = call("POST", "/service/register", None).await;
            busy.set(false);
            if r.ok() {
                notice.set(Some(Notice {
                    ok: true, text: "サービスを登録しました。サービスの画面に切り替わります".into()
                }));
            } else {
                notify(notice, &r);
            }
            bump.update(|b| *b += 1);
        });
    };
    view! {
        <div class="heading"><div><h1>"設定"</h1></div></div>
        <NoticeBar n=notice />
        <div class="panel" id="mode-panel">
            <h3>"動作モード"</h3>
            <p id="mode-name">
                {move || match mode().as_str() {
                    "standalone" => "単体モード：このアプリだけで動作しています（ログイン不要。現在の Windows ユーザーの権限で wslc を実行）",
                    "service" => "サービス連携モード：Windows サービスと連携して動作しています（ログインが必要）",
                    _ => "確認中…",
                }}
            </p>
            <p>
                "サービス："
                <span class="badge" class:run=move || flag("running")>
                    {move || if flag("running") { "稼働中" } else if flag("registered") { "停止中" } else { "未登録" }}
                </span>
            </p>
            <Show when=move || mode() == "standalone">
                <p class="sm">"サービスとして登録すると、ログオン前から常時動作し、ブラウザからもアクセスできます。登録には管理者権限（UAC の確認）が必要です。"</p>
                <button class="primary" id="register-btn" disabled=move || busy.get() || !flag("can_register") on:click=register>
                    {move || if busy.get() { "登録中…" } else { "サービスとして登録する" }}
                </button>
                <Show when=move || !flag("can_register")><p class="sm">{move || if flag("registered") { "サービスは登録済みです。起動後に自動で切り替わります。" } else { "この環境ではサービス登録を利用できません（Windows のみ）。" }}</p></Show>
            </Show>
        </div>
    }
}

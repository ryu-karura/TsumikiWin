//! 各画面。一覧は 10 秒ごとのポーリングで更新（6.2 節）。

use crate::api::{self, call};
use crate::image_build::BuildDialog;
use crate::ports::{parse_ports, port_link, BrowserPorts, ExcludePanel};
use crate::secrets::SecretPicker;
use leptos::prelude::*;
use leptos::task::spawn_local;
use serde_json::{json, Value};
use std::collections::HashSet;
use std::time::Duration;

/// 一定間隔で `f` を呼ぶ。呼び出したコンポーネントが破棄されたら止める（破棄済みのシグナルに触れないため）。
pub fn every(interval: Duration, f: impl Fn() + 'static) {
    if let Ok(h) = set_interval_with_handle(f, interval) {
        on_cleanup(move || h.clear());
    }
}

/// 結果メッセージ表示用。
#[derive(Clone, Default, PartialEq)]
pub(crate) struct Notice {
    pub ok: bool,
    pub text: String,
}

pub(crate) fn notify(n: RwSignal<Option<Notice>>, r: &api::Reply) {
    n.set(Some(Notice { ok: r.ok(), text: if r.ok() { "完了しました".into() } else { r.message() } }));
}

#[component]
pub(crate) fn NoticeBar(n: RwSignal<Option<Notice>>) -> impl IntoView {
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
    every(Duration::from_secs(10), move || bump.update(|b| *b += 1));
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
    every(Duration::from_secs(10), move || bump.update(|b| *b += 1));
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

/// 一覧の「ポート」列。公開ポートごとに PC 側の番号を出す。解釈できないものは元の文字列のまま出す。
fn ports_cell(ports: &str, running: bool, browser: BrowserPorts) -> AnyView {
    let list = parse_ports(ports);
    if list.is_empty() {
        return view! { <span class="muted">{ports.to_string()}</span> }.into_any();
    }
    list.into_iter()
        .map(|p| {
            let label = p.host.clone();
            port_link(p, label, running, browser)
        })
        .collect_view()
        .into_any()
}

#[component]
pub fn Containers() -> impl IntoView {
    let (rows, error, bump) = use_list("/containers?all=true");
    let (stats, _, _) = use_list("/containers/stats");
    let browser = BrowserPorts::new();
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
    let recreate = RwSignal::new(None::<Recreate>);
    let open_recreate = move |id: String, name: String| {
        spawn_local(async move {
            let r = call("GET", &format!("/containers/{id}/recreate"), None).await;
            if r.status == 200 {
                let notes =
                    r.body["notes"].as_array().map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect()).unwrap_or_default();
                recreate.set(Some(Recreate { id, name, spec: r.body["spec"].clone(), notes }));
            } else {
                notify(notice, &r);
            }
        });
    };
    let logs_for = RwSignal::new(None::<String>);
    // ターミナルを開いているコンテナ（ID、名前）
    let terminal_for = RwSignal::new(None::<(String, String)>);
    let auto = Autostart::new();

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
        <table class="containers">
            <thead><tr><th></th><th>"名前"</th><th>"イメージ"</th><th>"状態"</th><th>"CPU"</th><th>"メモリ（使用 / 上限）"</th><th>"PID"</th><th>"ポート"</th><th title="サービス・アプリの起動時に自動で起動するか（設定で変更・並べ替え）">"起動"</th><th></th></tr></thead>
            <tbody>
                <For each=visible key=|r| r["summary"]["ID"].as_str().unwrap_or("").to_string() + r["summary"]["State"].as_str().unwrap_or("") let(r)>
                    {
                        let id = r["summary"]["ID"].as_str().unwrap_or("").to_string();
                        let name = r["summary"]["Names"].as_str().unwrap_or("").to_string();
                        let running = r["running"] == true;
                        let ports = r["summary"]["Ports"].as_str().unwrap_or("").to_string();
                        let (sid, sid2, sid3) = (id.clone(), id.clone(), id.clone());
                        let cname = container_name(&r);
                        let (rid, rname) = (id.clone(), cname.clone());
                        let (tid, tname) = (id.clone(), cname.clone());
                        let (cn1, cn2) = (cname.clone(), cname.clone());
                        let is_auto = Memo::new(move |_| auto.is_auto(&cn1));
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
                                <td class="ports">{ports_cell(&ports, running, browser)}</td>
                                <td><button class="pill" class:on=is_auto disabled=move || !auto.available() aria-pressed=move || is_auto.get().to_string()
                                    title=move || if is_auto.get() { "自動起動します。クリックで手動に戻します" } else { "手動起動です。クリックで自動起動にします" }
                                    on:click=move |_| auto.set(&cn2, !is_auto.get_untracked(), notice)>{move || if is_auto.get() { "⏻ 自動" } else { "手動" }}</button></td>
                                <td class="act">
                                    <button on:click=move |_| act(if running { "stop" } else { "start" }, vec![i3.clone()])>{if running { "■" } else { "▶" }}</button>
                                    <button on:click=move |_| act("restart", vec![i4.clone()])>"⟳"</button>
                                    <button on:click=move |_| logs_for.set(Some(i5.clone()))>"ログ"</button>
                                    <button class="term-open" disabled=!running title=if running { "コンテナの中でコマンドを実行します" } else { "起動中のコンテナだけで使えます" }
                                        on:click=move |_| terminal_for.set(Some((tid.clone(), tname.clone())))>"ターミナル"</button>
                                    <button on:click=move |_| open_recreate(rid.clone(), rname.clone())>"作り直し"</button>
                                </td>
                            </tr>
                        }
                    }
                </For>
            </tbody>
        </table>
        <Show when=move || show_run.get()><RunDialog on_close=move |done| { show_run.set(false); if done { bump.update(|b| *b += 1); } } notice=notice recreate=None /></Show>
        {move || recreate.get().map(|r| view! { <RunDialog on_close=move |_| { recreate.set(None); bump.update(|b| *b += 1); } notice=notice recreate=Some(r) /> })}
        {move || logs_for.get().map(|id| view! { <LogsDialog id=id on_close=move || logs_for.set(None) /> })}
        {move || terminal_for.get().map(|(id, name)| view! { <crate::terminal::TerminalDialog id=id name=name on_close=move || terminal_for.set(None) /> })}
    }
}

pub(crate) fn confirm(msg: &str) -> bool {
    web_sys::window().and_then(|w| w.confirm_with_message(msg).ok()).unwrap_or(false)
}

pub(crate) fn lines(s: &str) -> Vec<String> {
    s.lines().map(str::trim).filter(|l| !l.is_empty()).map(String::from).collect()
}

/// タグ・ダイジェストと、Docker Hub の省略できる部分を除いたイメージ名。
fn image_repo(image: &str) -> &str {
    let s = image.trim().split('@').next().unwrap_or("");
    // 最後の `/` より前の `:` はレジストリのポート
    let s = match s.rfind(':') {
        Some(i) if !s[i..].contains('/') => &s[..i],
        _ => s,
    };
    let s = s.strip_prefix("docker.io/").unwrap_or(s);
    s.strip_prefix("library/").unwrap_or(s)
}

/// 同じイメージ（タグ違いを含む）の設定を先頭に寄せる。それぞれの中の順番は変えない。
fn same_image_first(mut list: Vec<Value>, image: &str) -> Vec<Value> {
    if !image.is_empty() {
        list.sort_by_key(|x| image_repo(x["spec"]["image"].as_str().unwrap_or("")) != image_repo(image));
    }
    list
}

/// 履歴の選択肢の表示（日時・イメージ・名前・ポート）。
fn run_label(h: &Value) -> String {
    let s = &h["spec"];
    let mut v = vec![fmt_unix(h["used_at"].as_u64().unwrap_or(0) / 1000)];
    v.extend([&s["image"], &s["name"]].into_iter().filter_map(Value::as_str).filter(|x| !x.is_empty()).map(String::from));
    v.extend(s["ports"].as_array().into_iter().flatten().filter_map(Value::as_str).map(String::from));
    v.join(" ")
}

/// テンプレートのファイル（リポジトリの `templates/*.json`）を読む。
/// 入力欄に入らない項目を黙って捨てないように、項目名と型を検査する。
fn parse_template(text: &str) -> Result<Value, String> {
    const TEXT: &str = "改行を含まない文字列";
    const LIST: &str = "文字列の配列（1 件に改行を含めない）";
    const FLAG: &str = "true か false";
    let check = |v: &Value, prefix: &str, known: &[(&str, &'static str)]| -> Result<(), String> {
        let o = v
            .as_object()
            .ok_or_else(|| format!("{}は {{ }} で囲んだ形にしてください", if prefix.is_empty() { "全体" } else { "spec " }))?;
        for (k, v) in o {
            let Some((_, want)) = known.iter().find(|(n, _)| n == k) else {
                let names = known.iter().map(|(n, _)| *n).collect::<Vec<_>>().join("、");
                return Err(format!("{prefix}{k} は使えない項目です。使える項目: {names}"));
            };
            // 複数行の入力欄では改行が件の区切りになる
            let one_line = |x: &Value| x.as_str().is_some_and(|s| !s.contains(['\n', '\r']));
            let ok = match *want {
                TEXT => one_line(v),
                LIST => v.as_array().is_some_and(|a| a.iter().all(one_line)),
                FLAG => v.is_boolean(),
                _ => true,
            };
            // null は省略と同じ
            if !ok && !v.is_null() {
                return Err(format!("{prefix}{k} は{want}で書いてください"));
            }
        }
        Ok(())
    };
    let v: Value =
        serde_json::from_str(text.trim_start_matches('\u{feff}')).map_err(|e| format!("JSON として読めません（{} 行目）", e.line()))?;
    check(&v, "", &[("name", TEXT), ("steps", LIST), ("spec", "")])?;
    let spec = [
        ("image", TEXT),
        ("name", TEXT),
        ("ports", LIST),
        ("volumes", LIST),
        ("env", LIST),
        ("restart", TEXT),
        ("command", LIST),
        ("cpus", TEXT),
        ("memory", TEXT),
        ("gpus", FLAG),
        ("rm", FLAG),
    ];
    check(&v["spec"], "spec.", &spec)?;
    if v["spec"]["image"].as_str().is_none_or(|i| i.trim().is_empty()) {
        return Err("spec.image にイメージを書いてください".into());
    }
    Ok(v)
}

/// 作り直すときの元コンテナと、引き継いだ設定。
#[derive(Clone)]
pub(crate) struct Recreate {
    id: String,
    name: String,
    spec: Value,
    notes: Vec<String>,
}

#[component]
pub(crate) fn RunDialog(
    on_close: impl Fn(bool) + 'static + Copy + Send + Sync,
    notice: RwSignal<Option<Notice>>,
    recreate: Option<Recreate>,
    /// 最初から入れておくイメージ。空でなければ、履歴・テンプレートを選んでもイメージ欄は変えない
    #[prop(optional)]
    initial_image: String,
) -> impl IntoView {
    let fixed = StoredValue::new(initial_image.clone());
    let image = RwSignal::new(initial_image);
    let name = RwSignal::new(String::new());
    let ports = RwSignal::new(String::new());
    let volumes = RwSignal::new(String::new());
    let env = RwSignal::new(String::new());
    let restart = RwSignal::new(String::new());
    let command = RwSignal::new(String::new());
    let cpus = RwSignal::new(String::new());
    let memory = RwSignal::new(String::new());
    let gpus = RwSignal::new(false);
    let rm = RwSignal::new(false);
    let replace = RwSignal::new(false);
    let templates = RwSignal::new(Vec::<Value>::new());
    let history = RwSignal::new(Vec::<Value>::new());
    // 選択中の履歴（`h:<id>`）かテンプレート（`t:<名前>`）
    let picked = RwSignal::new(String::new());
    // 履歴に値を残していない環境変数の名前
    let masked = RwSignal::new(Vec::<String>::new());
    let template_name = RwSignal::new(String::new());
    // ファイルから読み込んだテンプレートの手順
    let steps = RwSignal::new(Vec::<String>::new());
    let save_env = RwSignal::new(false);
    let err = RwSignal::new(String::new());
    let saved = RwSignal::new(String::new());

    let fill = move |s: &Value| {
        let text = |k: &str| s[k].as_str().unwrap_or("").to_string();
        let list = |k: &str| s[k].as_array().map(|a| a.iter().filter_map(Value::as_str).collect::<Vec<_>>().join("\n")).unwrap_or_default();
        if fixed.with_value(String::is_empty) {
            image.set(text("image"));
        }
        name.set(text("name"));
        ports.set(list("ports"));
        volumes.set(list("volumes"));
        env.set(list("env"));
        restart.set(text("restart"));
        command.set(list("command"));
        cpus.set(text("cpus"));
        memory.set(text("memory"));
        gpus.set(s["gpus"] == true);
        rm.set(s["rm"] == true);
    };
    if let Some(r) = &recreate {
        fill(&r.spec);
        name.set(format!("{}-2", r.name));
    }
    let load = move || {
        spawn_local(async move {
            let r = call("GET", "/templates", None).await;
            if r.status == 200 {
                templates.set(same_image_first(r.body.as_array().cloned().unwrap_or_default(), &fixed.get_value()));
            }
        });
    };
    load();
    let load_history = move || {
        spawn_local(async move {
            let r = call("GET", "/run-history", None).await;
            if r.status == 200 {
                history.set(same_image_first(r.body.as_array().cloned().unwrap_or_default(), &fixed.get_value()));
            }
        });
    };
    load_history();

    // 履歴から入力した環境変数のうち、値が空のままの行。空の値で上書きしないように、指定から外す
    let is_unfilled = move |line: &str| line.strip_suffix('=').is_some_and(|n| masked.with_untracked(|m| m.iter().any(|x| x == n)));
    let env_lines = move || lines(&env.get_untracked()).into_iter().filter(|l| !is_unfilled(l)).collect::<Vec<_>>();
    let body = move || {
        let opt = |s: String| if s.is_empty() { Value::Null } else { Value::String(s) };
        json!({ "image": image.get_untracked().trim(), "name": opt(name.get_untracked()), "ports": lines(&ports.get_untracked()),
                "volumes": lines(&volumes.get_untracked()), "env": env_lines(), "restart": opt(restart.get_untracked()),
                "command": lines(&command.get_untracked()), "cpus": opt(cpus.get_untracked()), "memory": opt(memory.get_untracked()),
                "gpus": gpus.get_untracked(), "rm": rm.get_untracked() })
    };
    let original = recreate.as_ref().map(|r| (r.id.clone(), r.name.clone()));
    let original_name = original.as_ref().map(|o| o.1.clone()).unwrap_or_default();
    let run = {
        let original = original.clone();
        move |create_only: bool| {
            let blank: Vec<String> =
                lines(&env.get_untracked()).iter().filter(|l| is_unfilled(l)).map(|l| l.trim_end_matches('=').to_string()).collect();
            if !blank.is_empty()
                && !confirm(&format!(
                    "値が空の環境変数（{}）は指定せずに作成します（イメージに既定値があれば使われます）。よろしいですか？",
                    blank.join(", ")
                ))
            {
                return;
            }
            let mut b = body();
            b["create_only"] = json!(create_only);
            if let Some((id, old)) = original.as_ref().filter(|_| replace.get_untracked()) {
                if !confirm(&format!("コンテナ {old} を削除してから作り直します。コンテナ内だけにあるデータは失われます。よろしいですか？"))
                {
                    return;
                }
                b["replace"] = json!(id);
            }
            spawn_local(async move {
                let r = call("POST", "/containers", Some(b)).await;
                if r.ok() {
                    notify(notice, &r);
                    on_close(true);
                } else if r.body["data"]["removed_original"] == true {
                    // 元は削除済み。入力を残して、直してもう一度実行できるようにする
                    replace.set(false);
                    err.set(format!(
                        "元のコンテナは削除しましたが、作成に失敗しました。内容を直して、もう一度実行してください。\n{}",
                        r.message()
                    ));
                } else {
                    err.set(r.message());
                }
            });
        }
    };
    let create = run.clone();
    let pick = move |e| {
        let v = event_target_value(&e);
        if let Some(n) = v.strip_prefix("t:") {
            if let Some(t) = templates.get_untracked().iter().find(|t| t["name"].as_str() == Some(n)) {
                fill(&t["spec"]);
                masked.set(vec![]);
                template_name.set(n.to_string());
            }
        } else if let Some(h) =
            v.strip_prefix("h:").and_then(|id| history.get_untracked().into_iter().find(|h| h["id"].as_i64() == id.parse().ok()))
        {
            fill(&h["spec"]);
            masked.set(h["masked"].as_array().into_iter().flatten().filter_map(Value::as_str).map(String::from).collect());
        }
        steps.set(vec![]);
        picked.set(v);
    };
    let read_file = move |e| {
        use wasm_bindgen::{prelude::Closure, JsCast};
        let input = event_target::<web_sys::HtmlInputElement>(&e);
        let Some(file) = input.files().and_then(|f| f.get(0)) else { return };
        // 同じファイルをもう一度選べるようにする
        input.set_value("");
        let fail = move |why: &str| err.set(format!("テンプレートのファイルを読み込めません。{why}"));
        if file.size() > 256.0 * 1024.0 {
            return fail("256 KB 以下のファイルを選んでください");
        }
        let Ok(reader) = web_sys::FileReader::new() else { return };
        let r = reader.clone();
        let done = Closure::once_into_js(move || match parse_template(&r.result().ok().and_then(|t| t.as_string()).unwrap_or_default()) {
            Ok(t) => {
                fill(&t["spec"]);
                masked.set(vec![]);
                picked.set(String::new());
                template_name.set(t["name"].as_str().unwrap_or("").to_string());
                steps.set(t["steps"].as_array().into_iter().flatten().filter_map(Value::as_str).map(String::from).collect());
                err.set(String::new());
                saved.set(String::new());
            }
            Err(why) => fail(&why),
        });
        reader.set_onloadend(Some(done.unchecked_ref()));
        let _ = reader.read_as_text(&file);
    };
    // 2 つの選択欄のうち、最後に選んだほうだけを選択状態にする
    let picked_in = move |prefix: &str| Some(picked.get()).filter(|p| p.starts_with(prefix)).unwrap_or_default();
    let forget = move |all: bool| {
        let id = picked.get_untracked().strip_prefix("h:").and_then(|x| x.parse::<i64>().ok());
        let what = if all { "実行設定の履歴をすべて" } else { "選んだ履歴を" };
        if !confirm(&format!("{what}削除します。よろしいですか？")) {
            return;
        }
        let b = if all { json!({ "all": true }) } else { json!({ "id": id }) };
        spawn_local(async move {
            let r = call("DELETE", "/run-history", Some(b)).await;
            if r.ok() {
                picked.set(String::new());
                load_history();
            } else {
                err.set(r.message());
            }
        });
    };
    let save = move |_| {
        let mut spec = body();
        if !save_env.get_untracked() {
            spec["env"] = json!([]);
        }
        let n = template_name.get_untracked();
        spawn_local(async move {
            let r = call("PUT", "/templates", Some(json!({ "name": n, "spec": spec }))).await;
            if r.ok() {
                saved.set("テンプレートを保存しました".into());
                err.set(String::new());
                load();
            } else {
                err.set(r.message());
            }
        });
    };
    let remove = move |_| {
        let n = template_name.get_untracked();
        if !confirm(&format!("テンプレート {n} を削除します。よろしいですか？")) {
            return;
        }
        spawn_local(async move {
            let r = call("DELETE", "/templates", Some(json!({ "name": n }))).await;
            if r.ok() {
                saved.set("テンプレートを削除しました".into());
                load();
            } else {
                err.set(r.message());
            }
        });
    };
    let notes = recreate.as_ref().map(|r| r.notes.join("\n"));
    let title = match &original {
        Some((_, n)) => format!("{n} を設定を変えて作り直す"),
        None => "コンテナの作成・実行".to_string(),
    };
    view! {
        <div class="dialog-bg"><div class="dialog">
            <h2>{title}</h2>
            {notes.map(|n| view! { <div class="msg">{n}</div> })}
            <label>"履歴から入力（環境変数の値は残していません）"
                <select id="history-select" prop:value=move || picked_in("h:") on:change=pick>
                    <option value="">{move || if history.get().is_empty() { "履歴はありません" } else { "選んでください" }}</option>
                    {move || history.get().into_iter().map(|h| view! { <option value=format!("h:{}", h["id"])>{run_label(&h)}</option> }).collect_view()}
                </select></label>
            <Show when=move || !history.get().is_empty()>
                <div class="bar"><span class="spacer"></span>
                    <button id="history-remove" disabled=move || picked_in("h:").is_empty() on:click=move |_| forget(false)>"選んだ履歴を削除"</button>
                    <button id="history-clear" class="danger" on:click=move |_| forget(true)>"履歴をすべて削除"</button></div>
            </Show>
            <label>"テンプレートから入力"
                <select id="template-select" prop:value=move || picked_in("t:") on:change=pick>
                    <option value="">{move || if templates.get().is_empty() { "保存したテンプレートはありません" } else { "選んでください" }}</option>
                    {move || templates.get().into_iter().map(|t| {
                        let n = t["name"].as_str().unwrap_or("").to_string();
                        view! { <option value=format!("t:{n}")>{n.clone()}</option> }
                    }).collect_view()}
                </select></label>
            <label>"テンプレートのファイルを読み込む（.json）"
                <input id="template-file" type="file" accept=".json,application/json" on:change=read_file /></label>
            <Show when=move || !steps.get().is_empty()>
                <div class="msg template-steps"><p>"手順"</p>
                    <ol>{move || steps.get().into_iter().map(|t| view! { <li>{t}</li> }).collect_view()}</ol></div>
            </Show>
            <label>"イメージ（必須）"<input id="run-image" placeholder="nginx:latest" prop:value=move || image.get() on:input=move |e| image.set(event_target_value(&e)) /></label>
            <label>"コンテナ名"<input id="run-name" prop:value=move || name.get() on:input=move |e| name.set(event_target_value(&e)) /></label>
            <label>"ポート（ホスト:コンテナ/プロトコル、1 行 1 件）"<textarea rows="2" placeholder="8080:80/tcp" prop:value=move || ports.get() on:input=move |e| ports.set(event_target_value(&e))></textarea></label>
            <label>"ボリューム（名前またはホストパス:コンテナパス）"<textarea id="run-volumes" rows="2" prop:value=move || volumes.get() on:input=move |e| volumes.set(event_target_value(&e))></textarea></label>
            <SecretPicker volumes=volumes />
            <label>"環境変数（KEY=VALUE）"<textarea id="run-env" rows="2" prop:value=move || env.get() on:input=move |e| env.set(event_target_value(&e))></textarea></label>
            <Show when=move || !masked.get().is_empty()>
                <div class="msg" id="masked-note">{move || format!("環境変数 {} の値を入れてください。空のままなら指定しません。", masked.get().join(", "))}</div>
            </Show>
            <label>"起動コマンド（引数を 1 行に 1 つ。空ならイメージの既定）"<textarea rows="2" placeholder="nginx\n-g\ndaemon off;" prop:value=move || command.get() on:input=move |e| command.set(event_target_value(&e))></textarea></label>
            <label>"CPU 数（例: 1.5）"<input prop:value=move || cpus.get() on:input=move |e| cpus.set(event_target_value(&e)) /></label>
            <label>"メモリ上限（例: 512m、2g）"<input prop:value=move || memory.get() on:input=move |e| memory.set(event_target_value(&e)) /></label>
            <label>"再起動ポリシー（on-failure:回数 も指定可）"
                <input list="restart-list" prop:value=move || restart.get() on:input=move |e| restart.set(event_target_value(&e)) />
                <datalist id="restart-list"><option value="no"></option><option value="always"></option><option value="on-failure"></option><option value="unless-stopped"></option></datalist></label>
            <div class="bar">
                <label class="check"><input type="checkbox" prop:checked=move || gpus.get() on:change=move |e| gpus.set(event_target_checked(&e)) />" GPU を使う"</label>
                <label class="check"><input type="checkbox" prop:checked=move || rm.get() on:change=move |e| rm.set(event_target_checked(&e)) />" 終了したら削除"</label>
            </div>
            <div class="bar">
                <input id="template-name" placeholder="テンプレート名" prop:value=move || template_name.get() on:input=move |e| { template_name.set(event_target_value(&e)); saved.set(String::new()); } />
                <button id="template-save" disabled=move || template_name.get().trim().is_empty() || image.get().is_empty() on:click=save>"保存"</button>
                <button class="danger" disabled=move || !templates.get().iter().any(|t| t["name"].as_str() == Some(template_name.get().as_str())) on:click=remove>"削除"</button>
                <label class="check"><input type="checkbox" on:change=move |e| save_env.set(event_target_checked(&e)) />" 環境変数も保存（平文）"</label>
            </div>
            <Show when=move || !saved.get().is_empty()><div class="msg ok">{move || saved.get()}</div></Show>
            {original.is_some().then(|| view! {
                <label class="check"><span><input type="checkbox" prop:checked=move || replace.get() on:change=move |e| {
                    let on = event_target_checked(&e);
                    replace.set(on);
                    if on { name.set(original_name.clone()); }
                } />" 元のコンテナを削除して置き換える（オフなら別名で追加し、元は残す）"</span></label>
            })}
            <Show when=move || !err.get().is_empty()><div class="msg ng">{move || err.get()}</div></Show>
            <div class="bar"><span class="spacer"></span>
                <button on:click=move |_| on_close(false)>"キャンセル"</button>
                <button id="create-submit" title="作成だけして、起動しません" disabled=move || image.get().trim().is_empty() on:click=move |_| create(true)>"作成のみ"</button>
                <button id="run-submit" class="primary" disabled=move || image.get().trim().is_empty() on:click=move |_| run(false)>"実行"</button></div>
        </div></div>
    }
}

#[component]
pub(crate) fn LogsDialog(id: String, on_close: impl Fn() + 'static + Copy + Send + Sync) -> impl IntoView {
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

/// エクスポート先の入力。
#[component]
pub(crate) fn ExportDialog(
    kind: &'static str,
    target: String,
    on_close: impl Fn() + 'static + Copy + Send + Sync,
    notice: RwSignal<Option<Notice>>,
) -> impl IntoView {
    let volume = kind == "volume";
    let path = RwSignal::new(String::new());
    let image = RwSignal::new(String::new());
    let err = RwSignal::new(String::new());
    let title = format!("{target} をエクスポート");
    let run = move |_| {
        let p = path.get_untracked().trim().to_string();
        let (url, body) = if volume {
            ("/volumes/export", json!({ "name": target, "path": p, "image": image.get_untracked() }))
        } else {
            ("/images/export", json!({ "ref": target, "path": p }))
        };
        spawn_local(async move {
            let r = call("POST", url, Some(body)).await;
            if r.status == 202 {
                notice
                    .set(Some(Notice {
                        ok: true, text: "エクスポートを開始しました。結果は「ジョブ・操作ログ」で確認できます。".into()
                    }));
                on_close();
            } else {
                err.set(r.message());
            }
        });
    };
    view! {
        <div class="dialog-bg"><div class="dialog">
            <h2>{title}</h2>
            <label>"保存先のファイル（このPCの絶対パス。同名のファイルは上書き）"
                <input id="export-path" placeholder="C:\\Users\\you\\Documents\\backup.tar" on:input=move |e| path.set(event_target_value(&e)) /></label>
            {volume.then(|| view! {
                <label>"補助コンテナのイメージ（tar が入っているもの。空なら alpine:latest）"
                    <input on:input=move |e| image.set(event_target_value(&e)) /></label>
            })}
            <Show when=move || !err.get().is_empty()><div class="msg ng">{move || err.get()}</div></Show>
            <div class="bar"><span class="spacer"></span>
                <button on:click=move |_| on_close()>"キャンセル"</button>
                <button class="primary" disabled=move || path.get().trim().is_empty() on:click=run>"エクスポート"</button></div>
        </div></div>
    }
}

/// インポート。エクスポート履歴から選ぶか、パスを入力する。
#[component]
fn ImportDialog(kind: &'static str, on_close: impl Fn() + 'static + Copy + Send + Sync, notice: RwSignal<Option<Notice>>) -> impl IntoView {
    let volume = kind == "volume";
    let history = RwSignal::new(Vec::<Value>::new());
    let path = RwSignal::new(String::new());
    let name = RwSignal::new(String::new());
    let image = RwSignal::new(String::new());
    let err = RwSignal::new(String::new());
    let load = move || {
        spawn_local(async move {
            let r = call("GET", &format!("/exports?kind={kind}"), None).await;
            if r.status == 200 {
                history.set(r.body.as_array().cloned().unwrap_or_default());
            } else {
                err.set(r.message());
            }
        });
    };
    load();
    let pick = move |e| {
        let p = event_target_value(&e);
        if let Some(h) = history.get_untracked().iter().find(|h| h["path"].as_str() == Some(p.as_str())) {
            name.set(h["target"].as_str().unwrap_or("").to_string());
        }
        path.set(p);
    };
    let run = move |_| {
        let p = path.get_untracked().trim().to_string();
        let (url, body) = if volume {
            let n = name.get_untracked().trim().to_string();
            if !confirm(&format!("ボリューム {n} に展開します。同名のボリュームがあれば、同名のファイルは上書きされます。よろしいですか？"))
            {
                return;
            }
            ("/volumes/import", json!({ "name": n, "path": p, "image": image.get_untracked() }))
        } else {
            ("/images/import", json!({ "path": p }))
        };
        spawn_local(async move {
            let r = call("POST", url, Some(body)).await;
            if r.status == 202 {
                notice.set(Some(Notice {
                    ok: true, text: "インポートを開始しました。結果は「ジョブ・操作ログ」で確認できます。".into()
                }));
                on_close();
            } else {
                err.set(r.message());
                if r.status == 404 {
                    path.set(String::new());
                    load();
                }
            }
        });
    };
    view! {
        <div class="dialog-bg"><div class="dialog">
            <h2>{if volume { "ボリュームをインポート" } else { "イメージをインポート" }}</h2>
            <label>"エクスポート履歴から選ぶ"
                <select id="import-history" prop:value=move || path.get() on:change=pick>
                    <option value="">{move || if history.get().is_empty() { "履歴はありません" } else { "選んでください" }}</option>
                    {move || history.get().into_iter().map(|h| {
                        let p = h["path"].as_str().unwrap_or("").to_string();
                        let label = format!("{}（{}・{}）", p, h["target"].as_str().unwrap_or(""), fmt_unix(h["created_at"].as_u64().unwrap_or(0) / 1000));
                        view! { <option value=p>{label}</option> }
                    }).collect_view()}
                </select></label>
            <label>"ファイル（このPCの絶対パス）"
                <input id="import-path" prop:value=move || path.get() on:input=move |e| path.set(event_target_value(&e)) /></label>
            {volume.then(|| view! {
                <label>"取り込み先のボリューム名（無ければ作成）"
                    <input id="import-name" prop:value=move || name.get() on:input=move |e| name.set(event_target_value(&e)) /></label>
                <label>"補助コンテナのイメージ（tar が入っているもの。空なら alpine:latest）"
                    <input on:input=move |e| image.set(event_target_value(&e)) /></label>
            })}
            <Show when=move || !err.get().is_empty()><div class="msg ng">{move || err.get()}</div></Show>
            <div class="bar"><span class="spacer"></span>
                <button on:click=move |_| on_close()>"キャンセル"</button>
                <button class="primary" disabled=move || path.get().trim().is_empty() || (volume && name.get().trim().is_empty()) on:click=run>"インポート"</button></div>
        </div></div>
    }
}

#[component]
pub fn Images() -> impl IntoView {
    let (rows, error, bump) = use_list("/images");
    let notice = RwSignal::new(None::<Notice>);
    let pull_ref = RwSignal::new(String::new());
    let export_of = RwSignal::new(None::<String>);
    let importing = RwSignal::new(false);
    let creating = RwSignal::new(None::<String>);
    let building = RwSignal::new(false);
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
            <button id="build-open" on:click=move |_| building.set(true)>"ビルド"</button>
            <button on:click=move |_| importing.set(true)>"インポート"</button>
            <button on:click=prune>"クリーンアップ"</button>
        </div>
        <table>
            <thead><tr><th>"リポジトリ:タグ"</th><th>"ID"</th><th>"サイズ"</th><th>"作成"</th><th>"状態"</th><th></th></tr></thead>
            <tbody>
                <For each=move || rows.get() key=|r| r["summary"]["ID"].as_str().unwrap_or("").to_string() + r["reference"].as_str().unwrap_or("") let(r)>
                    {
                        let reference = r["reference"].as_str().unwrap_or("").to_string();
                        let state = if r["dangling"] == true { "dangling" } else if r["in_use"] == true { "使用中" } else { "未使用" };
                        let (rf, rf2, rf3) = (reference.clone(), reference.clone(), reference.clone());
                        let dangling = r["dangling"] == true;
                        view! { <tr>
                            <td>{reference}</td>
                            <td class="muted">{r["summary"]["ID"].as_str().unwrap_or("").chars().take(19).collect::<String>()}</td>
                            <td>{r["summary"]["Size"].as_str().unwrap_or("").to_string()}</td>
                            <td>{r["summary"]["CreatedSince"].as_str().unwrap_or("").to_string()}</td>
                            <td><span class="badge">{state}</span></td>
                            <td class="act">
                                <button disabled=dangling on:click=move |_| creating.set(Some(rf3.clone()))>"コンテナ作成"</button>
                                <button disabled=dangling on:click=move |_| export_of.set(Some(rf2.clone()))>"エクスポート"</button>
                                <button class="danger" on:click=move |_| delete(rf.clone())>"削除"</button>
                            </td>
                        </tr> }
                    }
                </For>
            </tbody>
        </table>
        {move || export_of.get().map(|t| view! { <ExportDialog kind="image" target=t on_close=move || export_of.set(None) notice=notice /> })}
        {move || creating.get().map(|i| view! { <RunDialog on_close=move |done| { creating.set(None); if done { bump.update(|b| *b += 1); } } notice=notice recreate=None initial_image=i /> })}
        <Show when=move || importing.get()><ImportDialog kind="image" on_close=move || importing.set(false) notice=notice /></Show>
        <Show when=move || building.get()><BuildDialog on_close=move || building.set(false) notice=notice /></Show>
    }
}

/// ボリューム・ネットワーク共通の一覧（作成・削除）。
#[component]
pub fn Resources(kind: &'static str, title: &'static str) -> impl IntoView {
    let path: &'static str = if kind == "volumes" { "/volumes" } else { "/networks" };
    let (rows, error, bump) = use_list(path);
    let notice = RwSignal::new(None::<Notice>);
    let new_name = RwSignal::new(String::new());
    let volume = kind == "volumes";
    let export_of = RwSignal::new(None::<String>);
    let importing = RwSignal::new(false);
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
            {volume.then(|| view! { <span class="spacer"></span><button on:click=move |_| importing.set(true)>"インポート"</button> })}
        </div>
        <table>
            <thead><tr><th>"名前"</th><th>"ドライバ"</th><th></th></tr></thead>
            <tbody>
                <For each=move || rows.get() key=|r| r["Name"].as_str().unwrap_or("").to_string() let(r)>
                    {
                        let n = r["Name"].as_str().unwrap_or("").to_string();
                        let (n2, n3) = (n.clone(), n.clone());
                        view! { <tr><td>{n}</td><td>{r["Driver"].as_str().unwrap_or("").to_string()}</td>
                            <td class="act">
                                {volume.then(|| view! { <button on:click=move |_| export_of.set(Some(n3.clone()))>"エクスポート"</button>" " })}
                                <button class="danger" on:click=move |_| delete(n2.clone())>"削除"</button>
                            </td></tr> }
                    }
                </For>
            </tbody>
        </table>
        {move || export_of.get().map(|t| view! { <ExportDialog kind="volume" target=t on_close=move || export_of.set(None) notice=notice /> })}
        <Show when=move || importing.get()><ImportDialog kind="volume" on_close=move || importing.set(false) notice=notice /></Show>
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
    every(Duration::from_secs(3), move || bump.update(|b| *b += 1));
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

/// UNIX 秒 → 画面表示の日時（ブラウザのローカル時刻）。
pub(crate) fn fmt_unix(secs: u64) -> String {
    if secs == 0 {
        return "—".into();
    }
    let d = js_sys::Date::new(&wasm_bindgen::JsValue::from_f64(secs as f64 * 1000.0));
    format!("{}/{} {:02}:{:02}", d.get_month() + 1, d.get_date(), d.get_hours(), d.get_minutes())
}

/// コンテナ一覧の 1 行の名前（複数名なら先頭）。
pub(crate) fn container_name(r: &Value) -> String {
    r["summary"]["Names"].as_str().unwrap_or("").split(',').next().unwrap_or("").trim().to_string()
}

/// 自動起動の設定（`GET /autostart`）を取得・保存する。
#[derive(Clone, Copy)]
struct Autostart {
    data: RwSignal<Value>,
    bump: RwSignal<u32>,
}

impl Autostart {
    fn new() -> Self {
        let data = RwSignal::new(Value::Null);
        let bump = RwSignal::new(0u32);
        Effect::new(move |_| {
            bump.track();
            spawn_local(async move {
                let r = call("GET", "/autostart", None).await;
                if r.status == 200 {
                    data.set(r.body);
                }
            });
        });
        Self { data, bump }
    }
    fn names(&self) -> Vec<String> {
        self.data.with(|d| {
            d["containers"].as_array().map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect()).unwrap_or_default()
        })
    }
    fn is_auto(&self, name: &str) -> bool {
        self.data.with(|d| d["containers"].as_array().is_some_and(|a| a.iter().any(|v| v.as_str() == Some(name))))
    }
    fn delay(&self, name: &str) -> u64 {
        self.data.with(|d| d["delays"][name].as_u64().unwrap_or(0))
    }
    fn set_delay(self, name: &str, sec: u64, notice: RwSignal<Option<Notice>>) {
        self.data.update(|d| {
            if d.is_object() {
                if !d["delays"].is_object() {
                    d["delays"] = json!({});
                }
                d["delays"][name] = json!(sec);
            }
        });
        let body = self.data.with_untracked(|d| json!({ "containers": d["containers"], "delays": d["delays"] }));
        spawn_local(async move {
            let r = call("PUT", "/autostart", Some(body)).await;
            if !r.ok() {
                notify(notice, &r);
            }
            self.bump.update(|b| *b += 1);
        });
    }
    fn available(&self) -> bool {
        self.data.with(|d| d["available"].as_bool().unwrap_or(false))
    }
    /// 一覧を保存する（画面は先に更新し、失敗したら取り直す）。
    fn save(self, list: Vec<String>, notice: RwSignal<Option<Notice>>) {
        self.data.update(|d| {
            if d.is_object() {
                d["containers"] = json!(list);
            }
        });
        spawn_local(async move {
            let r = call("PUT", "/autostart", Some(json!({ "containers": list }))).await;
            if !r.ok() {
                notify(notice, &r);
            }
            self.bump.update(|b| *b += 1);
        });
    }
    fn set(self, name: &str, auto: bool, notice: RwSignal<Option<Notice>>) {
        let mut list = self.names();
        list.retain(|n| n != name);
        if auto {
            list.push(name.to_string());
        }
        self.save(list, notice);
    }
    fn shift(self, name: &str, delta: isize, notice: RwSignal<Option<Notice>>) {
        let mut list = self.names();
        let Some(i) = list.iter().position(|n| n == name) else { return };
        let j = i as isize + delta;
        if j < 0 || j as usize >= list.len() {
            return;
        }
        list.swap(i, j as usize);
        self.save(list, notice);
    }
}

/// 「自動 / 手動」の切替。
#[component]
fn StartModeSwitch(name: String, auto: Autostart, notice: RwSignal<Option<Notice>>) -> impl IntoView {
    let (n1, n2, n3) = (name.clone(), name.clone(), name.clone());
    let on = Memo::new(move |_| auto.is_auto(&n1));
    view! {
        <div class="seg" role="group" aria-label=format!("{name} の起動方法")>
            <button class:on=on aria-pressed=move || on.get().to_string() disabled=move || !auto.available()
                on:click=move |_| if !auto.is_auto(&n2) { auto.set(&n2, true, notice) }>"自動"</button>
            <button class:on=move || !on.get() aria-pressed=move || (!on.get()).to_string() disabled=move || !auto.available()
                on:click=move |_| if auto.is_auto(&n3) { auto.set(&n3, false, notice) }>"手動"</button>
        </div>
    }
}

/// 設定：コンテナの起動方法（自動 / 手動）、動作モード、このセッション。
#[component]
pub fn Settings(
    account: String,
    session: String,
    elevated: bool,
    update: crate::update::Update,
    on_open_service: impl Fn() + 'static + Copy + Send + Sync,
) -> impl IntoView {
    let status = RwSignal::new(Value::Null);
    let bump = RwSignal::new(0u32);
    let running_now = RwSignal::new(false);
    let notice = RwSignal::new(None::<Notice>);
    let (containers, list_error, _) = use_list("/containers?all=true");
    let auto = Autostart::new();
    Effect::new(move |_| {
        bump.track();
        spawn_local(async move {
            let r = call("GET", "/service/status", None).await;
            if r.status == 200 {
                status.set(r.body);
            }
        });
    });
    every(Duration::from_secs(3), move || {
        bump.update(|b| *b += 1);
        if auto.data.with(|d| d["running"] == true) {
            auto.bump.update(|b| *b += 1);
        }
    });
    let mode = move || status.get()["mode"].as_str().unwrap_or("").to_string();
    let flag = move |k: &'static str| status.get()[k].as_bool().unwrap_or(false);
    let run_now = move |_| {
        running_now.set(true);
        spawn_local(async move {
            let r = call("POST", "/autostart/run", None).await;
            running_now.set(false);
            let items = r.body["report"]["items"].as_array().cloned().unwrap_or_default();
            if r.status == 200 {
                let ng = items.iter().filter(|i| i["ok"] != true).count();
                notice.set(Some(Notice {
                    ok: ng == 0,
                    text: if ng == 0 {
                        format!("自動起動を実行しました（{} 件すべて成功）", items.len())
                    } else {
                        format!("自動起動を実行しました（{} 件中 {ng} 件失敗）。下の「前回の実行」で理由を確認してください", items.len())
                    },
                }));
            } else {
                notify(notice, &r);
            }
            auto.bump.update(|b| *b += 1);
        });
    };

    // 自動の行（起動順）→ 手動の行（名前順）。自動に登録されているが存在しないものも出す
    let rows = move || {
        let all = containers.get();
        let names = auto.names();
        let mut out: Vec<(String, Option<Value>, Option<usize>)> =
            names.iter().enumerate().map(|(i, n)| (n.clone(), all.iter().find(|r| &container_name(r) == n).cloned(), Some(i))).collect();
        let mut manual: Vec<_> =
            all.iter().filter(|r| !names.contains(&container_name(r))).map(|r| (container_name(r), Some(r.clone()), None)).collect();
        manual.sort_by(|a, b| a.0.cmp(&b.0));
        out.extend(manual);
        out
    };
    let auto_count = move || auto.names().len();
    let manual_count = move || containers.with(|c| c.iter().filter(|r| !auto.is_auto(&container_name(r))).count());
    let last = move || auto.data.with(|d| d["last"].clone());
    let when = move || auto.data.with(|d| d["when"].as_str().map(String::from));

    view! {
        <div class="heading"><div><h1>"設定"</h1><p>"コンテナの起動方法・動作モード・更新・ブラウザーで開かないポート・このセッション"</p></div></div>
        <NoticeBar n=notice />
        <div class="settings">
            <section class="panel" id="autostart-panel">
                <div class="sechead">
                    <div>
                        <h2>"コンテナの起動方法"</h2>
                        <p class="muted sm">"「自動」にしたコンテナは、下の時点で上から順に起動します。「手動」のコンテナは起動しません。"</p>
                    </div>
                    <button id="autostart-run" disabled=move || running_now.get() || auto_count() == 0 || !auto.available()
                        on:click=run_now title="自動のコンテナを今すぐ起動して、設定を確かめます">
                        {move || if running_now.get() { "実行中…" } else { "▶ 今すぐ実行" }}
                    </button>
                </div>
                <div class="when" id="autostart-when">
                    <span class="whenicon">"⏻"</span>
                    <div>
                        <b>"自動起動のタイミング"</b>
                        <span>{move || when().unwrap_or_else(|| "この起動方法では自動では実行しません（設定ファイルで無効、または開発用の起動）。「今すぐ実行」は使えます".into())}</span>
                    </div>
                </div>
                <Show when=move || !elevated>
                    <div class="minis">
                        <div class="mini"><span>"自動"</span><strong id="auto-count">{auto_count}</strong></div>
                        <div class="mini"><span>"手動"</span><strong>{manual_count}</strong></div>
                        <div class="mini wide"><span>"前回の実行"</span>
                            <strong class="sm">{move || {
                                let l = last();
                                if l.is_null() { return "まだありません".to_string(); }
                                let items = l["items"].as_array().cloned().unwrap_or_default();
                                let ng = items.iter().filter(|i| i["ok"] != true).count();
                                format!("{}（{}）・{}", fmt_unix(l["finished_at"].as_u64().unwrap_or(0)), l["trigger_label"].as_str().unwrap_or(""),
                                    if ng == 0 { format!("{} 件成功", items.len()) } else { format!("{ng} 件失敗") })
                            }}</strong>
                        </div>
                    </div>
                </Show>
                <Show when=move || elevated>
                    <div class="msg">"管理者モードのコンテナ（別の wslc セッション）は自動起動の対象外です。昇格を伴う起動を無人で行わないためです。通常モードでログインすると設定できます。"</div>
                </Show>
                <Show when=move || !list_error.get().is_empty()><div class="msg ng">{move || list_error.get()}</div></Show>
                <Show when=move || !elevated>
                    <ul class="startlist" id="autostart-list">
                        <For each=rows key=|(n, r, pos)| format!("{n}|{pos:?}|{}", r.as_ref().map(|r| r["summary"]["State"].as_str().unwrap_or("").to_string()).unwrap_or_default()) let((name, row, pos))>
                            {
                                let exists = row.is_some();
                                let running = row.as_ref().is_some_and(|r| r["running"] == true);
                                let state_text = row.as_ref().map(|r| r["summary"]["State"].as_str().unwrap_or("").to_string()).unwrap_or_else(|| "見つかりません".into());
                                let image = row.as_ref().map(|r| r["summary"]["Image"].as_str().unwrap_or("").to_string()).unwrap_or_default();
                                let (up, down, rm) = (name.clone(), name.clone(), name.clone());
                                let (dn, dn2) = (name.clone(), name.clone());
                                view! {
                                    <li class="startrow" class:auto=pos.is_some() data-name=name.clone()>
                                        <span class="order">{match pos { Some(i) => format!("{}", i + 1), None => "—".into() }}</span>
                                        <div class="cinfo">
                                            <b>{name.clone()}</b>
                                            <span class="muted sm">{if exists { image } else { "自動起動に登録されていますが、コンテナがありません".into() }}</span>
                                        </div>
                                        <span class="badge" class:run=running class:warn=!exists>{state_text}</span>
                                        <div class="rowact">
                                            {pos.map(|_| view! {
                                                <label class="muted sm" title="このコンテナを起動する前に待つ秒数（0〜600）">"待ち "
                                                    <input class="delay" type="number" min="0" max="600" prop:value=move || auto.delay(&dn).to_string()
                                                        on:change=move |e| auto.set_delay(&dn2, event_target_value(&e).parse().unwrap_or(0), notice) />" 秒"</label>
                                            })}
                                            {pos.map(|i| view! {
                                                <button class="ib" title="先に起動" aria-label="先に起動" disabled=i == 0 on:click=move |_| auto.shift(&up, -1, notice)>"↑"</button>
                                                <button class="ib" title="後に起動" aria-label="後に起動" disabled={move || i + 1 >= auto.names().len()} on:click=move |_| auto.shift(&down, 1, notice)>"↓"</button>
                                            })}
                                            {if exists {
                                                view! { <StartModeSwitch name=name.clone() auto=auto notice=notice /> }.into_any()
                                            } else {
                                                view! { <button class="danger" on:click=move |_| auto.set(&rm, false, notice)>"一覧から外す"</button> }.into_any()
                                            }}
                                        </div>
                                    </li>
                                }
                            }
                        </For>
                    </ul>
                    <Show when=move || rows().is_empty()>
                        <div class="empty">"コンテナがありません。「コンテナ」画面で作成すると、ここで起動方法を選べます。"</div>
                    </Show>
                    <Show when=move || last()["items"].as_array().is_some_and(|a| !a.is_empty())>
                        <details class="lastrun" id="autostart-last">
                            <summary>{move || format!("前回の実行の詳細（{}）", last()["trigger_label"].as_str().unwrap_or(""))}</summary>
                            <ul>
                                {move || last()["items"].as_array().cloned().unwrap_or_default().into_iter().map(|i| {
                                    let ok = i["ok"] == true;
                                    view! { <li class:ng=!ok><span class="mark">{if ok { "✓" } else { "✕" }}</span>
                                        <b>{i["name"].as_str().unwrap_or("").to_string()}</b>
                                        <span class="muted">{i["message"].as_str().unwrap_or("").to_string()}</span>
                                        <span class="muted sm">{format!("試行 {} 回", i["attempts"].as_u64().unwrap_or(0))}</span></li> }
                                }).collect_view()}
                            </ul>
                        </details>
                    </Show>
                </Show>
            </section>

            <div class="sidecol">
                <section class="panel" id="mode-panel">
                    <h3>"動作モード"</h3>
                    <p id="mode-name" class="sm">
                        {move || match mode().as_str() {
                            "standalone" => "単体モード：このアプリだけで動作しています（パスワード不要。現在の Windows ユーザーの権限で wslc を実行）",
                            "service" => "サービス連携モード：Windows サービスと連携して動作しています（ログインが必要）",
                            _ => "確認中…",
                        }}
                    </p>
                    <dl class="kv">
                        <dt>"サービス"</dt>
                        <dd><span class="badge" class:run=move || flag("running")>
                            {move || if flag("running") { "稼働中" } else if flag("registered") { "停止中" } else { "未登録" }}
                        </span></dd>
                        <Show when=move || flag("registered")>
                            <dt>"起動方法"</dt><dd>{move || start_type_label(status.get()["start_type"].as_str().unwrap_or(""))}</dd>
                        </Show>
                    </dl>
                    <p class="sm muted">"サービスとして登録すると、ログオン前から常時動作し、Windows へのサインイン時にコンテナを自動起動できます。"</p>
                    <button id="open-service" on:click=move |_| on_open_service()>"サービス管理を開く →"</button>
                </section>
                <crate::update::UpdatePanel update=update />
                <ExcludePanel />
                <section class="panel" id="session-panel">
                    <h3>"このセッション"</h3>
                    <dl class="kv">
                        <dt>"アカウント"</dt><dd>{account}</dd>
                        <dt>"wslc セッション"</dt><dd><code>{session}</code></dd>
                        <dt>"権限"</dt><dd><span class="badge" class:warn=elevated>{if elevated { "管理者（昇格）" } else { "通常" }}</span></dd>
                    </dl>
                    <p class="sm muted">"自動起動の設定はアカウントごとに保存され、そのアカウント本人の権限で実行されます。"</p>
                </section>
            </div>
        </div>
    }
}

fn start_type_label(v: &str) -> &'static str {
    match v {
        "delayed-auto" => "自動（遅延開始）",
        "auto" => "自動",
        "manual" => "手動",
        "disabled" => "無効",
        _ => "—",
    }
}

/// 起動方法の選択肢（値、名前、説明）。
const START_TYPES: [(&str, &str, &str); 4] = [
    ("delayed-auto", "自動（遅延開始）", "Windows の起動後、少し遅れて開始します。WSL の準備を待つため推奨"),
    ("auto", "自動", "Windows の起動と同時に開始します"),
    ("manual", "手動", "この画面などから開始したときだけ動きます"),
    ("disabled", "無効", "開始できません。一時的に止めておくとき"),
];

/// サービス管理：登録・解除・開始・停止・起動方法。
#[component]
pub fn Service(elevated: bool) -> impl IntoView {
    let status = RwSignal::new(Value::Null);
    let bump = RwSignal::new(0u32);
    let busy = RwSignal::new(None::<&'static str>);
    let notice = RwSignal::new(None::<Notice>);
    let confirm_unregister = RwSignal::new(false);
    Effect::new(move |_| {
        bump.track();
        spawn_local(async move {
            let r = call("GET", "/service/status", None).await;
            if r.status == 200 {
                status.set(r.body);
            }
        });
    });
    every(Duration::from_secs(3), move || bump.update(|b| *b += 1));
    let text = move |k: &'static str| status.with(|s| s[k].as_str().unwrap_or("").to_string());
    let flag = move |k: &'static str| status.with(|s| s[k].as_bool().unwrap_or(false));
    let mode = move || text("mode");
    let st = move || text("state");
    // 操作できるか：Windows で、単体モード（UAC）か、サービス連携モードの管理者セッション
    let can_operate = move || flag("supported") && (mode() == "standalone" || elevated);
    let blocked = move || busy.get().is_some() || !can_operate();

    let run = move |label: &'static str, method: &'static str, path: &'static str, body: Option<Value>| {
        busy.set(Some(label));
        notice.set(Some(Notice {
            ok: true,
            text: if mode() == "standalone" {
                format!("{label}しています。管理者権限の確認（UAC）が表示されたら許可してください")
            } else {
                format!("{label}しています…")
            },
        }));
        spawn_local(async move {
            let r = call(method, path, body).await;
            busy.set(None);
            if r.ok() {
                notice.set(Some(Notice { ok: true, text: r.body["message"].as_str().unwrap_or("完了しました").to_string() }));
                if r.body["status"].is_object() {
                    status.set(r.body["status"].clone());
                }
            } else {
                notify(notice, &r);
            }
            bump.update(|b| *b += 1);
        });
    };
    let state_label = move || match st().as_str() {
        "running" => "稼働中",
        "stopped" => "停止中",
        "start-pending" => "開始中…",
        "stop-pending" => "停止中…",
        "not-registered" => "未登録",
        "" => "確認中",
        _ => "不明",
    };
    let state_desc = move || match st().as_str() {
        "running" => "サービスが動いています。https://localhost:47800/ で Windows アカウントでログインして使えます。",
        "stopped" => "サービスは登録されていますが、止まっています。画面アプリは単体モードで動きます。",
        "start-pending" | "stop-pending" => "状態が変わるまでお待ちください。",
        "not-registered" => "サービスとして登録されていません。画面アプリは単体モード（このアプリだけ）で動いています。",
        _ => "",
    };

    view! {
        <div class="heading"><div><h1>"サービス"</h1><p>"Windows サービス TsumikiWinSvc の登録・開始・停止と起動方法"</p></div></div>
        <NoticeBar n=notice />
        <Show when=move || !status.get().is_null() && !flag("supported")>
            <div class="msg">"この環境ではサービスを操作できません（Windows のみ）。"</div>
        </Show>
        <Show when=move || mode() == "service" && !elevated && flag("supported")>
            <div class="msg">"サービスの操作は、管理者モードでログインしたときだけできます（ログイン画面で「管理者モード」を選ぶ）。"</div>
        </Show>
        <section class="panel svc-hero" id="service-panel" data-state=st>
            <div class="svc-icon" class:run=move || st() == "running" class:off=move || st() == "not-registered">"⚙"</div>
            <div class="svc-main">
                <div class="svc-title"><b>"TsumikiWinSvc"</b>
                    <span class="badge" id="service-state" class:run=move || st() == "running" class:warn=move || st().ends_with("pending")>{state_label}</span>
                </div>
                <p class="muted sm">{state_desc}</p>
                <dl class="kv inline">
                    <dt>"起動方法"</dt><dd>{move || start_type_label(&text("start_type"))}</dd>
                    <dt>"この画面"</dt><dd>{move || if mode() == "service" { "サービス連携モード" } else { "単体モード" }}</dd>
                </dl>
            </div>
            <div class="svc-actions">
                <Show when=move || !flag("registered")>
                    <button class="primary" id="register-btn" disabled=move || blocked() || !flag("can_register")
                        on:click=move |_| run("サービスを登録", "POST", "/service/register", None)>
                        {move || if busy.get() == Some("サービスを登録") { "登録中…" } else { "サービスとして登録" }}
                    </button>
                </Show>
                <Show when=move || flag("registered")>
                    <Show when=move || !flag("running")>
                        <button class="primary" id="start-btn" disabled=move || blocked() || st() != "stopped" || text("start_type") == "disabled"
                            title=move || if text("start_type") == "disabled" { "起動方法が「無効」のため開始できません" } else { "" }
                            on:click=move |_| run("サービスを開始", "POST", "/service/start", None)>"▶ 開始"</button>
                    </Show>
                    <Show when=move || flag("running")>
                        <button id="stop-btn" disabled=blocked on:click=move |_| run("サービスを停止", "POST", "/service/stop", None)>"■ 停止"</button>
                    </Show>
                    <button class="danger" id="unregister-btn" disabled=blocked on:click=move |_| confirm_unregister.set(true)>"登録を解除"</button>
                </Show>
            </div>
        </section>
        <div class="grid2 even svc-grid">
            <section class="panel" id="start-type-panel">
                <div class="panelhead"><span>"起動方法"</span><span class="muted sm">"Windows の起動時にサービスをどう開始するか"</span></div>
                <div class="choices" role="radiogroup" aria-label="起動方法">
                    {START_TYPES.iter().map(|&(v, name, desc)| view! {
                        <button class="choice" role="radio" data-value=v
                            class:on=move || text("start_type") == v aria-checked=move || (text("start_type") == v).to_string()
                            disabled=move || blocked() || !flag("registered")
                            on:click=move |_| if text("start_type") != v { run("起動方法を変更", "PUT", "/service/start-type", Some(json!({ "start_type": v }))) }>
                            <span class="dot"></span>
                            <span><b>{name}</b>{if v == "delayed-auto" { view! { <em>"推奨"</em> }.into_any() } else { ().into_any() }}<small>{desc}</small></span>
                        </button>
                    }).collect_view()}
                </div>
                <Show when=move || !flag("registered")><p class="muted sm">"登録すると選べます（登録時は「自動（遅延開始）」）。"</p></Show>
            </section>
            <section class="panel">
                <div class="panelhead"><span>"サービスについて"</span></div>
                <ul class="facts">
                    <li><b>"常時動作"</b><span>"ログオン前から動き、ブラウザー（https://localhost:47800/）からも使えます。ログインできるのは TsumikiWinUsers のメンバーです。"</span></li>
                    <li><b>"コンテナの自動起動"</b><span>"サービスの起動時と Windows へのサインイン時に、各ユーザーが「自動」にしたコンテナを本人の権限で起動します。"</span></li>
                    <li><b>"必要な権限"</b><span>{move || if mode() == "service" { "サービスの画面からは、管理者モードのログインで操作できます。" } else { "登録・解除・開始・停止・起動方法の変更には、管理者権限の確認（UAC）が出ます。" }}</span></li>
                    <li><b>"登録を解除しても残るもの"</b><span>"%ProgramFiles%\\TsumikiWin の設定・データ・ログと、許可グループ TsumikiWinUsers。"</span></li>
                </ul>
            </section>
        </div>
        <Show when=move || confirm_unregister.get()>
            <div class="dialog-bg"><div class="dialog" role="dialog" aria-labelledby="unreg-title">
                <h2 id="unreg-title">"サービスの登録を解除しますか？"</h2>
                <p class="sm">"次のことを行います。"</p>
                <ul class="sm">
                    <li>"サービス TsumikiWinSvc を停止して削除"</li>
                    <li>"信頼ストアから TsumikiWin の証明書を削除"</li>
                    <li>"イベントログのソースを削除"</li>
                </ul>
                <p class="sm muted">"設定・データ・ログと許可グループは残ります。サービスで動いているコンテナの自動起動は行われなくなります。"</p>
                <div class="bar"><span class="spacer"></span>
                    <button on:click=move |_| confirm_unregister.set(false)>"キャンセル"</button>
                    <button class="danger" id="unregister-confirm" on:click=move |_| { confirm_unregister.set(false); run("サービスの登録を解除", "POST", "/service/unregister", None) }>"登録を解除"</button>
                </div>
            </div></div>
        </Show>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn template_file_is_checked() {
        for f in ["apache2", "mailpit", "redmine-db", "redmine-web"] {
            let path = format!("{}/../../templates/{f}.json", env!("CARGO_MANIFEST_DIR"));
            parse_template(&std::fs::read_to_string(path).unwrap()).unwrap();
        }
        assert!(parse_template("\u{feff}{\"spec\":{\"image\":\"a\",\"cpus\":null}}").is_ok());
        for (text, want) in [
            ("{", "JSON"),
            ("[]", "全体"),
            ("{}", "spec "),
            (r#"{"spec":{}}"#, "spec.image"),
            (r#"{"spec":{"image":"a","port":["80:80"]}}"#, "spec.port は使えない"),
            (r#"{"spec":{"image":"a","ports":"80:80"}}"#, "spec.ports"),
            (r#"{"spec":{"image":"a","volumes":[1]}}"#, "spec.volumes"),
            (r#"{"spec":{"image":"a","env":["A=1\nB=2"]}}"#, "spec.env"),
            (r#"{"spec":{"image":"a","cpus":1.5}}"#, "spec.cpus"),
            (r#"{"spec":{"image":"a","name":"a\nb"}}"#, "spec.name は改行を含まない文字列"),
            (r#"{"spec":{"image":"a","gpus":"true"}}"#, "spec.gpus"),
            (r#"{"steps":"x","spec":{"image":"a"}}"#, "steps"),
        ] {
            let e = parse_template(text).unwrap_err();
            assert!(e.contains(want), "{text}: {e}");
        }
    }

    #[test]
    fn same_image_ignores_tag_and_keeps_order() {
        assert_eq!(image_repo("localhost:5000/a/b:1"), "localhost:5000/a/b");
        assert_eq!(image_repo("localhost:5000/a"), "localhost:5000/a");
        assert_eq!(image_repo("docker.io/library/nginx@sha256:00"), "nginx");
        let of = |i: &str| json!({ "spec": { "image": i } });
        let list = same_image_first(vec![of("redis"), of("nginx:1"), of("db"), of("nginx")], "nginx:latest");
        assert_eq!(list, [of("nginx:1"), of("nginx"), of("redis"), of("db")]);
    }
}

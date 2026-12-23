//! スケジュール：決めた日時に順に実行する手順（コンテナの操作、コマンド、確認、バックアップ）の設定と結果。

use crate::api::call;
use crate::pages::{confirm, container_name, every, fmt_unix, notify, Notice, NoticeBar};
use leptos::prelude::*;
use leptos::task::spawn_local;
use serde_json::{json, Value};
use std::time::Duration;

const WEEKDAYS: [&str; 7] = ["日", "月", "火", "水", "木", "金", "土"];
/// 手順の種類（値、名前）。
const OPS: [(&str, &str); 7] = [
    ("start", "コンテナを起動"),
    ("stop", "コンテナを停止"),
    ("restart", "コンテナを再起動"),
    ("confirm", "状態を確認（なるまで待つ）"),
    ("exec", "コマンドを実行"),
    ("check", "変化を確認"),
    ("backup", "ボリュームをバックアップ"),
];

/// 手順の短い説明（一覧）。
fn step_label(s: &Value) -> String {
    let t = |k: &str| s[k].as_str().unwrap_or("").to_string();
    let c = t("container");
    let body = match s["op"].as_str().unwrap_or("") {
        "start" => format!("{c} を起動"),
        "stop" => format!("{c} を停止"),
        "restart" => format!("{c} を再起動"),
        "confirm" => format!("{c} の{}を確認", if s["running"] == true { "起動" } else { "停止" }),
        "exec" => format!("{c} で {}", t("command")),
        "check" => format!("{c} の変化を確認：{}", t("command")),
        "backup" => format!("{} を {} へバックアップ", t("volume"), t("dir")),
        _ => String::new(),
    };
    match s["run"].as_str().unwrap_or("ok") {
        "changed" => format!("変化があれば、{body}"),
        "always" => format!("必ず、{body}"),
        _ => body,
    }
}

/// 編集中の手順 1 つ。入力の途中の値を、種類を切り替えても失わないように文字列で持つ。
#[derive(Clone, Copy)]
struct Row {
    key: u32,
    op: RwSignal<String>,
    container: RwSignal<String>,
    command: RwSignal<String>,
    state: RwSignal<String>,
    volume: RwSignal<String>,
    dir: RwSignal<String>,
    keep: RwSignal<String>,
    image: RwSignal<String>,
    run: RwSignal<String>,
    timeout: RwSignal<String>,
}

impl Row {
    fn new(key: u32, s: &Value) -> Self {
        let t = |k: &str, d: &str| RwSignal::new(s[k].as_str().unwrap_or(d).to_string());
        let n = |k: &str, d: u64| RwSignal::new(s[k].as_u64().unwrap_or(d).to_string());
        Row {
            key,
            op: t("op", "start"),
            container: t("container", ""),
            command: t("command", ""),
            state: RwSignal::new(if s["running"] == true { "running" } else { "stopped" }.into()),
            volume: t("volume", ""),
            dir: t("dir", ""),
            keep: n("keep", 0),
            image: t("image", ""),
            run: t("run", "ok"),
            timeout: n("timeout_min", 60),
        }
    }
    fn to_json(self) -> Value {
        let t = |s: RwSignal<String>| s.get_untracked().trim().to_string();
        let op = t(self.op);
        let mut v = json!({ "op": op, "run": t(self.run), "timeout_min": num(self.timeout) });
        match op.as_str() {
            "backup" => {
                v["volume"] = json!(t(self.volume));
                v["dir"] = json!(t(self.dir));
                v["keep"] = json!(num(self.keep));
                v["image"] = json!(t(self.image));
            }
            _ => v["container"] = json!(t(self.container)),
        }
        match op.as_str() {
            "exec" | "check" => v["command"] = json!(t(self.command)),
            "confirm" => v["running"] = json!(t(self.state) == "running"),
            _ => {}
        }
        v
    }
}

fn num(s: RwSignal<String>) -> u32 {
    s.get_untracked().trim().parse().unwrap_or(0)
}

/// 見本の手順。コンテナ・ボリューム・フォルダは利用者が入れる。
fn sample(kind: &str) -> (&'static str, Vec<Value>) {
    match kind {
        "backup" => (
            "データベースのバックアップ",
            vec![
                json!({ "op": "stop" }),
                json!({ "op": "confirm", "running": false, "timeout_min": 2 }),
                json!({ "op": "backup", "keep": 7 }),
                json!({ "op": "start", "run": "always" }),
            ],
        ),
        _ => (
            "証明書の更新を反映",
            vec![
                json!({ "op": "check", "command": "cat /etc/letsencrypt/live/*/fullchain.pem", "timeout_min": 1 }),
                json!({ "op": "exec", "command": "nginx -t && nginx -s reload", "run": "changed", "timeout_min": 1 }),
            ],
        ),
    }
}

fn outcome_label(o: &str) -> &'static str {
    match o {
        "running" => "実行中",
        "success" => "成功",
        "failure" => "失敗",
        "cancelled" => "取消",
        "skipped" => "見送り",
        "interrupted" => "中断",
        _ => "—",
    }
}

/// 実行の間隔の説明。
fn when_label(w: &Value) -> String {
    let time = w["time"].as_str().unwrap_or("");
    match w["kind"].as_str().unwrap_or("") {
        "interval" => match w["minutes"].as_u64().unwrap_or(0) {
            m if m > 0 && m % 60 == 0 => format!("{} 時間ごと", m / 60),
            m => format!("{m} 分ごと"),
        },
        "weekly" => {
            let days: Vec<usize> =
                w["days"].as_array().map(|a| a.iter().filter_map(|d| d.as_u64().map(|d| d as usize)).collect()).unwrap_or_default();
            if days.len() == 7 {
                format!("毎日 {time}")
            } else {
                let names: Vec<_> = WEEKDAYS.iter().enumerate().filter(|(i, _)| days.contains(i)).map(|(_, n)| *n).collect();
                format!("毎週 {} {time}", names.join("・"))
            }
        }
        "monthly" => format!("毎月 {} 日 {time}", w["day"]),
        "once" => format!("1 回だけ {}", w["at"].as_str().unwrap_or("").replace('T', " ")),
        _ => String::new(),
    }
}

#[component]
pub fn Schedule() -> impl IntoView {
    let data = RwSignal::new(Value::Null);
    let error = RwSignal::new(String::new());
    let bump = RwSignal::new(0u32);
    let notice = RwSignal::new(None::<Notice>);
    // 編集中の (ID, 内容)。新規は ID なし
    let editing = RwSignal::new(None::<(Option<i64>, Value)>);
    let history = RwSignal::new(None::<(i64, String)>);
    Effect::new(move |_| {
        bump.track();
        spawn_local(async move {
            let r = call("GET", "/schedules", None).await;
            if r.status == 200 {
                data.set(r.body);
                error.set(String::new());
            } else {
                error.set(r.message());
            }
        });
    });
    every(Duration::from_secs(3), move || bump.update(|b| *b += 1));
    let send = move |method: &'static str, path: String, body: Option<Value>, done: &'static str| {
        spawn_local(async move {
            let r = call(method, &path, body).await;
            notify(notice, &r);
            if r.ok() {
                notice.set(Some(Notice { ok: true, text: done.into() }));
            }
            bump.update(|b| *b += 1);
        });
    };
    let loaded = move || data.with(|d| d.is_object());
    let available = move || data.with(|d| d["available"] == true);
    let items = move || data.with(|d| d["items"].as_array().cloned().unwrap_or_default());
    let when = move || data.with(|d| d["when"].as_str().map(String::from));
    let blank = || {
        json!({ "name": "", "enabled": true, "steps": [{ "op": "start" }], "catch_up": false,
                "when": { "kind": "weekly", "days": [0, 1, 2, 3, 4, 5, 6], "time": "09:00" } })
    };
    view! {
        <div class="heading"><div><h1>"スケジュール"</h1><p>"決めた日時に、コンテナの操作・コマンド・バックアップなどの手順を順に実行します"</p></div>
            <button class="primary" id="schedule-add" disabled=move || !available() on:click=move |_| editing.set(Some((None, blank())))>"+ スケジュール追加"</button>
        </div>
        <NoticeBar n=notice />
        <Show when=move || !error.get().is_empty()><div class="msg ng">{move || error.get()}</div></Show>
        <Show when=move || loaded() && !available()>
            <div class="msg">"管理者モードのコンテナ（別の wslc セッション）は対象外です。昇格を伴う処理を無人で行わないためです。通常モードでログインすると設定できます。"</div>
        </Show>
        <Show when=loaded>
            <div class="when" id="schedule-when"><span class="whenicon">"◴"</span><div>
                <b>"スケジュールが動くとき"</b>
                <span>{move || when().unwrap_or_else(|| "この起動方法では自動では実行しません（設定ファイルで無効、または開発用の起動）。「今すぐ実行」は使えます".into())}</span>
            </div></div>
        </Show>
        <Show when=move || loaded() && items().is_empty()>
            <div class="empty">"スケジュールがありません。「+ スケジュール追加」で登録します。"</div>
        </Show>
        <Show when=move || !items().is_empty()>
            <div class="schedules" id="schedule-list">
                <For each=items key=|i| i.to_string() let(i)>
                    {
                        let id = i["id"].as_i64().unwrap_or(0);
                        let spec = i["spec"].clone();
                        let name = spec["name"].as_str().unwrap_or("").to_string();
                        let enabled = spec["enabled"] == true;
                        let running = i["running"] == true;
                        let last = i["last"].clone();
                        let outcome = last["outcome"].as_str().unwrap_or("").to_string();
                        let bad = matches!(outcome.as_str(), "failure" | "skipped" | "interrupted");
                        let next = match i["next_run"].as_u64() { Some(t) => fmt_unix(t), None => "予定なし".into() };
                        let mut toggled = spec.clone();
                        toggled["enabled"] = json!(!enabled);
                        let (edit, n1, n2) = (spec.clone(), name.clone(), name.clone());
                        view! {
                            <section class="panel sched" class:off=!enabled data-name=name.clone()>
                                <div class="sched-main">
                                    <div class="sched-title"><b>{name.clone()}</b>
                                        {running.then(|| view! { <span class="badge run">"実行中"</span> })}
                                    </div>
                                    <div class="sm">{when_label(&spec["when"])}</div>
                                    <ol class="sched-steps">{spec["steps"].as_array().cloned().unwrap_or_default().iter().map(|s| view! { <li>{step_label(s)}</li> }).collect_view()}</ol>
                                    <div class="muted sm">{format!("次回：{next}")}
                                        {(!last.is_null()).then(|| view! { " ／ 前回："{fmt_unix(last["started_at"].as_u64().unwrap_or(0))}" "
                                            <span class="badge" class:run=outcome == "success" class:warn=bad>{outcome_label(&outcome)}</span>" "{last["message"].as_str().unwrap_or("").to_string()} })}
                                    </div>
                                </div>
                                <div class="sched-act">
                                    <button class="pill" class:on=enabled aria-pressed=enabled.to_string() disabled=move || !available()
                                        title=if enabled { "クリックで無効にします" } else { "クリックで有効にします" }
                                        on:click=move |_| send("PUT", format!("/schedules/{id}"), Some(toggled.clone()), "保存しました")>{if enabled { "有効" } else { "無効" }}</button>
                                    {if running {
                                        view! { <button on:click=move |_| send("POST", format!("/schedules/{id}/cancel"), None, "取消を要求しました")>"取消"</button> }.into_any()
                                    } else {
                                        view! { <button disabled=move || !available() on:click=move |_| send("POST", format!("/schedules/{id}/run"), None, "実行を始めました")>"▶ 今すぐ実行"</button> }.into_any()
                                    }}
                                    <button on:click=move |_| history.set(Some((id, n1.clone())))>"記録"</button>
                                    <button disabled=move || !available() on:click=move |_| editing.set(Some((Some(id), edit.clone())))>"編集"</button>
                                    <button class="danger" disabled=move || !available() on:click=move |_| if confirm(&format!("スケジュール「{n2}」と実行の記録を削除します。よろしいですか？")) {
                                        send("DELETE", format!("/schedules/{id}"), None, "削除しました")
                                    }>"削除"</button>
                                </div>
                            </section>
                        }
                    }
                </For>
            </div>
        </Show>
        {move || editing.get().map(|(id, spec)| view! { <EditDialog id=id spec=spec on_close=move |saved: bool| {
            editing.set(None);
            if saved { notice.set(Some(Notice { ok: true, text: "保存しました".into() })); bump.update(|b| *b += 1); }
        } /> })}
        {move || history.get().map(|(id, name)| view! { <HistoryDialog id=id name=name on_close=move || history.set(None) /> })}
    }
}

#[component]
fn EditDialog(id: Option<i64>, spec: Value, on_close: impl Fn(bool) + 'static + Copy + Send + Sync) -> impl IntoView {
    let text = |v: &Value, d: &str| v.as_str().unwrap_or(d).to_string();
    let w = spec["when"].clone();
    let name = RwSignal::new(text(&spec["name"], ""));
    let next_key = StoredValue::new(0u32);
    let make = move |s: &Value| {
        let k = next_key.get_value();
        next_key.set_value(k + 1);
        Row::new(k, s)
    };
    let rows = RwSignal::new(spec["steps"].as_array().map(|a| a.iter().map(make).collect::<Vec<_>>()).unwrap_or_default());
    let catch_up = RwSignal::new(spec["catch_up"] == true);
    let kind = RwSignal::new(text(&w["kind"], "weekly"));
    let days = RwSignal::new(
        w["days"].as_array().map(|a| a.iter().filter_map(Value::as_u64).collect::<Vec<_>>()).unwrap_or_else(|| (0..7).collect()),
    );
    let time = RwSignal::new(text(&w["time"], "09:00"));
    let day = RwSignal::new(w["day"].as_u64().unwrap_or(1).to_string());
    let minutes = RwSignal::new(w["minutes"].as_u64().unwrap_or(60).to_string());
    let at = RwSignal::new(text(&w["at"], ""));
    let enabled = spec["enabled"] == true;
    let error = RwSignal::new(String::new());
    let busy = RwSignal::new(false);
    // 入力の候補（今は無い名前も入力できる）
    let containers = RwSignal::new(Vec::<String>::new());
    let volumes = RwSignal::new(Vec::<String>::new());
    spawn_local(async move {
        let r = call("GET", "/containers?all=true", None).await;
        if r.status == 200 {
            containers.set(r.body.as_array().map(|a| a.iter().map(container_name).filter(|n| !n.is_empty()).collect()).unwrap_or_default());
        }
        let r = call("GET", "/volumes", None).await;
        if r.status == 200 {
            volumes.set(
                r.body.as_array().map(|a| a.iter().filter_map(|v| v["Name"].as_str().map(String::from)).collect()).unwrap_or_default(),
            );
        }
    });
    let shift = move |key: u32, delta: isize| {
        rows.update(|v| {
            let Some(i) = v.iter().position(|r| r.key == key) else { return };
            let j = i as isize + delta;
            if j >= 0 && (j as usize) < v.len() {
                v.swap(i, j as usize);
            }
        })
    };
    let use_sample = move |kind: &'static str| {
        let (title, steps) = sample(kind);
        if name.with_untracked(|n| n.trim().is_empty()) {
            name.set(title.into());
        }
        rows.set(steps.iter().map(make).collect());
    };
    let save = move || {
        let when = match kind.get_untracked().as_str() {
            "interval" => json!({ "kind": "interval", "minutes": num(minutes) }),
            "monthly" => json!({ "kind": "monthly", "day": num(day).min(99), "time": time.get_untracked() }),
            "once" => json!({ "kind": "once", "at": at.get_untracked() }),
            _ => json!({ "kind": "weekly", "days": days.get_untracked(), "time": time.get_untracked() }),
        };
        let steps: Vec<Value> = rows.get_untracked().into_iter().map(Row::to_json).collect();
        let body =
            json!({ "name": name.get_untracked(), "enabled": enabled, "steps": steps, "when": when, "catch_up": catch_up.get_untracked() });
        busy.set(true);
        spawn_local(async move {
            let r = match id {
                Some(id) => call("PUT", &format!("/schedules/{id}"), Some(body)).await,
                None => call("POST", "/schedules", Some(body)).await,
            };
            busy.set(false);
            if r.ok() {
                on_close(true);
            } else {
                error.set(r.message());
            }
        });
    };
    let is = move |k: &'static str| kind.get() == k;
    view! {
        <div class="dialog-bg"><form class="dialog sched-edit" role="dialog" aria-labelledby="sched-title" on:submit=move |e| { e.prevent_default(); save(); }>
            <h2 id="sched-title">{if id.is_some() { "スケジュールの編集" } else { "スケジュールの追加" }}</h2>
            <label>"名前"<input id="sched-name" maxlength="64" placeholder="例：夜間バックアップ" prop:value=move || name.get() on:input=move |e| name.set(event_target_value(&e)) /></label>
            <Show when=move || id.is_none()>
                <div class="bar sched-samples"><span class="muted sm">"見本から始める："</span>
                    <button type="button" id="sample-backup" on:click=move |_| use_sample("backup")>"DB を止めてバックアップ"</button>
                    <button type="button" id="sample-cert" on:click=move |_| use_sample("cert")>"証明書が変わったらリロード"</button>
                </div>
            </Show>
            <datalist id="sched-dl-containers">{move || containers.get().into_iter().map(|n| view! { <option value=n></option> }).collect_view()}</datalist>
            <datalist id="sched-dl-volumes">{move || volumes.get().into_iter().map(|n| view! { <option value=n></option> }).collect_view()}</datalist>
            <h3>"手順（上から順に実行）"</h3>
            <ol class="sched-rows" id="sched-rows">
                <For each=move || rows.get() key=|r| r.key let(r)>
                    <StepEditor row=r on_shift=move |d| shift(r.key, d) on_remove=move || rows.update(|v| v.retain(|x| x.key != r.key)) />
                </For>
            </ol>
            <div class="bar"><button type="button" id="step-add" on:click=move |_| { let r = make(&json!({ "op": "start" })); rows.update(|v| v.push(r)); }>"+ 手順を追加"</button></div>
            <p class="fine">"手順が失敗すると、後の手順は「必ず」のものだけを実行します。止めたコンテナを起動する手順は「必ず」にしてください。コマンドと出力はそのまま記録に残るため、パスワードなどを書かないでください。"</p>
            <label>"実行する時期"<select id="sched-kind" on:change=move |e| kind.set(event_target_value(&e))>
                {[("weekly", "曜日と時刻"), ("monthly", "毎月"), ("interval", "一定間隔"), ("once", "1 回だけ")].into_iter()
                    .map(|(v, l)| view! { <option value=v selected=move || kind.get() == v>{l}</option> }).collect_view()}
            </select></label>
            <Show when=move || is("weekly")>
                <fieldset class="sched-set"><legend>"曜日"</legend>
                    {WEEKDAYS.iter().enumerate().map(|(i, l)| { let i = i as u64; view! {
                        <label class="check"><input type="checkbox" prop:checked=move || days.with(|d| d.contains(&i))
                            on:change=move |e| { let on = event_target_checked(&e); days.update(|d| { d.retain(|x| *x != i); if on { d.push(i); } }) } />{*l}</label>
                    }}).collect_view()}
                </fieldset>
            </Show>
            <Show when=move || is("monthly")>
                <label>"日（その月に無い日は月末）"<input type="number" min="1" max="31" prop:value=move || day.get() on:input=move |e| day.set(event_target_value(&e)) /></label>
            </Show>
            <Show when=move || is("weekly") || is("monthly")>
                <label>"時刻"<input id="sched-time" type="time" prop:value=move || time.get() on:input=move |e| time.set(event_target_value(&e)) /></label>
            </Show>
            <Show when=move || is("interval")>
                <label>"間隔（分）"<input id="sched-minutes" type="number" min="1" max="10080" prop:value=move || minutes.get() on:input=move |e| minutes.set(event_target_value(&e)) /></label>
            </Show>
            <Show when=move || is("once")>
                <label>"日時"<input id="sched-at" type="datetime-local" prop:value=move || at.get() on:input=move |e| at.set(event_target_value(&e)) /></label>
            </Show>
            <label class="check"><input type="checkbox" prop:checked=move || catch_up.get() on:change=move |e| catch_up.set(event_target_checked(&e)) />"動いていない間に過ぎた予定を、動き始めたときに 1 回だけ実行する"</label>
            <Show when=move || !error.get().is_empty()><div class="msg ng">{move || error.get()}</div></Show>
            <div class="bar"><span class="spacer"></span>
                <button type="button" on:click=move |_| on_close(false)>"キャンセル"</button>
                <button class="primary" id="sched-save" type="submit" disabled=move || busy.get()>"保存"</button>
            </div>
        </form></div>
    }
}

/// 手順 1 つの入力欄。
#[component]
fn StepEditor(
    row: Row,
    on_shift: impl Fn(isize) + 'static + Copy + Send + Sync,
    on_remove: impl Fn() + 'static + Copy + Send + Sync,
) -> impl IntoView {
    let op = row.op;
    let is = move |list: &'static [&'static str]| op.with(|o| list.contains(&o.as_str()));
    let options = move |list: &'static [(&'static str, &'static str)], sig: RwSignal<String>| {
        list.iter().map(|&(v, l)| view! { <option value=v selected=move || sig.with(|x| x == v)>{l}</option> }).collect_view()
    };
    view! {
        <li class="sched-row">
            <div class="sched-rowhead">
                <select data-f="op" aria-label="手順の種類" on:change=move |e| op.set(event_target_value(&e))>{options(&OPS, op)}</select>
                <select data-f="run" aria-label="実行する条件" on:change=move |e| row.run.set(event_target_value(&e))>
                    {options(&[("ok", "前の手順が成功したら"), ("changed", "変化があったら"), ("always", "必ず（失敗・取消の後も）")], row.run)}
                </select>
                <button type="button" class="ib" title="前へ" aria-label="手順を前へ" on:click=move |_| on_shift(-1)>"↑"</button>
                <button type="button" class="ib" title="後へ" aria-label="手順を後へ" on:click=move |_| on_shift(1)>"↓"</button>
                <button type="button" class="ib danger" title="手順を外す" aria-label="手順を外す" on:click=move |_| on_remove()>"✕"</button>
            </div>
            <div class="sched-fields">
                <Show when=move || !is(&["backup"])>
                    <label>"コンテナ"<input data-f="container" list="sched-dl-containers" prop:value=move || row.container.get() on:input=move |e| row.container.set(event_target_value(&e)) /></label>
                </Show>
                <Show when=move || is(&["confirm"])>
                    <label>"状態"<select data-f="state" on:change=move |e| row.state.set(event_target_value(&e))>{options(&[("stopped", "停止している"), ("running", "起動している")], row.state)}</select></label>
                </Show>
                <Show when=move || is(&["exec", "check"])>
                    <label class="wide">"コマンド（コンテナの中の /bin/sh で実行する 1 行）"<input data-f="command" prop:value=move || row.command.get() on:input=move |e| row.command.set(event_target_value(&e)) /></label>
                </Show>
                <Show when=move || is(&["backup"])>
                    <label>"ボリューム"<input data-f="volume" list="sched-dl-volumes" prop:value=move || row.volume.get() on:input=move |e| row.volume.set(event_target_value(&e)) /></label>
                    <label>"保存先のフォルダ（この PC の絶対パス）"<input data-f="dir" placeholder="C:\\backup" prop:value=move || row.dir.get() on:input=move |e| row.dir.set(event_target_value(&e)) /></label>
                    <label>"残す世代の数（0 は消さない）"<input data-f="keep" type="number" min="0" max="1000" prop:value=move || row.keep.get() on:input=move |e| row.keep.set(event_target_value(&e)) /></label>
                    <label>"補助イメージ（空なら alpine:latest）"<input data-f="image" prop:value=move || row.image.get() on:input=move |e| row.image.set(event_target_value(&e)) /></label>
                </Show>
                <Show when=move || is(&["confirm", "exec", "check", "backup"])>
                    <label>"制限時間（分）"<input data-f="timeout" type="number" min="1" max="1440" prop:value=move || row.timeout.get() on:input=move |e| row.timeout.set(event_target_value(&e)) /></label>
                </Show>
            </div>
            <Show when=move || is(&["check"])><p class="fine">"コマンドの標準出力を、前回最後まで成功した実行のときと比べます。初回は変化ありとして扱います。"</p></Show>
            <Show when=move || is(&["backup"]) && row.keep.with(|k| k.trim().parse::<u32>().unwrap_or(0) > 0)>
                <p class="fine">"書き出しに成功した後、フォルダの「ボリューム名-日時.tar」のうち古いものを削除します。"</p>
            </Show>
        </li>
    }
}

#[component]
fn HistoryDialog(id: i64, name: String, on_close: impl Fn() + 'static + Copy + Send + Sync) -> impl IntoView {
    let runs = RwSignal::new(None::<Vec<Value>>);
    let error = RwSignal::new(String::new());
    spawn_local(async move {
        let r = call("GET", &format!("/schedules/{id}/runs"), None).await;
        if r.status == 200 {
            runs.set(Some(r.body["runs"].as_array().cloned().unwrap_or_default()));
        } else {
            error.set(r.message());
        }
    });
    view! {
        <div class="dialog-bg"><div class="dialog sched-history" role="dialog" aria-labelledby="hist-title">
            <h2 id="hist-title">{format!("実行の記録：{name}")}</h2>
            <Show when=move || !error.get().is_empty()><div class="msg ng">{move || error.get()}</div></Show>
            <Show when=move || runs.with(|r| r.as_ref().is_some_and(Vec::is_empty))><div class="empty">"まだ実行していません。"</div></Show>
            {move || runs.get().unwrap_or_default().into_iter().enumerate().map(|(n, r)| {
                let o = r["outcome"].as_str().unwrap_or("").to_string();
                let bad = matches!(o.as_str(), "failure" | "skipped" | "interrupted");
                view! {
                    <details class="lastrun" open=n == 0>
                        <summary>{fmt_unix(r["started_at"].as_u64().unwrap_or(0))}" "<span class="badge" class:run=o == "success" class:warn=bad>{outcome_label(&o)}</span>
                            {format!(" {}（{}）", r["message"].as_str().unwrap_or(""), r["trigger"].as_str().unwrap_or(""))}</summary>
                        <ul>{r["items"].as_array().cloned().unwrap_or_default().into_iter().map(|i| {
                            let ng = i["state"] == "failed";
                            let mark = match i["state"].as_str() { Some("ok") => "✓", Some("failed") => "✕", _ => "－" };
                            let out = i["output"].as_str().unwrap_or("").to_string();
                            view! { <li class:ng=ng><span class="mark">{mark}</span><b>{i["name"].as_str().unwrap_or("").to_string()}</b>
                                <span class="muted">{i["message"].as_str().unwrap_or("").to_string()}</span>
                                {(!out.is_empty()).then(|| view! { <pre class="log">{out}</pre> })}</li> }
                        }).collect_view()}</ul>
                    </details>
                }
            }).collect_view()}
            <p class="fine">"新しい順に 30 件まで残ります。出力は手順ごとに末尾の 4000 文字までです。"</p>
            <div class="bar"><span class="spacer"></span><button on:click=move |_| on_close()>"閉じる"</button></div>
        </div></div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn when_labels() {
        assert_eq!(when_label(&json!({ "kind": "interval", "minutes": 120 })), "2 時間ごと");
        assert_eq!(when_label(&json!({ "kind": "interval", "minutes": 90 })), "90 分ごと");
        assert_eq!(when_label(&json!({ "kind": "weekly", "days": [5, 1], "time": "09:00" })), "毎週 月・金 09:00");
        assert_eq!(when_label(&json!({ "kind": "weekly", "days": [0, 1, 2, 3, 4, 5, 6], "time": "09:00" })), "毎日 09:00");
        assert_eq!(when_label(&json!({ "kind": "once", "at": "2027-01-01T09:00" })), "1 回だけ 2027-01-01 09:00");
    }

    #[test]
    fn step_labels() {
        let v = json!({ "op": "confirm", "container": "db", "running": false });
        assert_eq!(step_label(&v), "db の停止を確認");
        let v = json!({ "op": "start", "container": "db", "run": "always" });
        assert_eq!(step_label(&v), "必ず、db を起動");
        let v = json!({ "op": "exec", "container": "web", "command": "nginx -s reload", "run": "changed" });
        assert_eq!(step_label(&v), "変化があれば、web で nginx -s reload");
    }
}

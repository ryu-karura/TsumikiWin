//! スケジュール：決めた日時に、コンテナの起動・停止・再起動・コンテナ内のコマンドを実行する設定と結果。

use crate::api::call;
use crate::pages::{confirm, container_name, every, fmt_unix, notify, Notice, NoticeBar};
use leptos::prelude::*;
use leptos::task::spawn_local;
use serde_json::{json, Value};
use std::time::Duration;

const WEEKDAYS: [&str; 7] = ["日", "月", "火", "水", "木", "金", "土"];
const ACTIONS: [(&str, &str); 4] = [("start", "起動"), ("stop", "停止"), ("restart", "再起動"), ("exec", "コマンド実行")];

fn action_label(a: &str) -> &'static str {
    ACTIONS.iter().find(|x| x.0 == a).map(|x| x.1).unwrap_or("—")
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

fn strings(v: &Value) -> Vec<String> {
    v.as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default()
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
        json!({ "name": "", "enabled": true, "action": "start", "containers": [], "command": "", "catch_up": false, "timeout_min": 60,
                "when": { "kind": "weekly", "days": [0, 1, 2, 3, 4, 5, 6], "time": "09:00" } })
    };
    view! {
        <div class="heading"><div><h1>"スケジュール"</h1><p>"決めた日時に、コンテナの起動・停止・再起動や、コンテナ内のコマンドを実行します"</p></div>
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
                                        <span class="badge">{action_label(spec["action"].as_str().unwrap_or(""))}</span>
                                        {running.then(|| view! { <span class="badge run">"実行中"</span> })}
                                    </div>
                                    <div class="sm">{when_label(&spec["when"])}" ／ 対象："{strings(&spec["containers"]).join("、")}</div>
                                    {(spec["action"] == "exec").then(|| view! { <code class="sched-cmd">{spec["command"].as_str().unwrap_or("").to_string()}</code> })}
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
    let action = RwSignal::new(text(&spec["action"], "start"));
    let command = RwSignal::new(text(&spec["command"], ""));
    let selected = RwSignal::new(strings(&spec["containers"]));
    let catch_up = RwSignal::new(spec["catch_up"] == true);
    let timeout = RwSignal::new(spec["timeout_min"].as_u64().unwrap_or(60).to_string());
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
    // 選べるコンテナ。今は無いものも、選んであれば残す
    let known = RwSignal::new(Vec::<String>::new());
    spawn_local(async move {
        let r = call("GET", "/containers?all=true", None).await;
        if r.status == 200 {
            known.set(r.body.as_array().map(|a| a.iter().map(container_name).filter(|n| !n.is_empty()).collect()).unwrap_or_default());
        } else {
            error.set(r.message());
        }
    });
    let choices = Memo::new(move |_| {
        let mut v = known.get();
        v.sort();
        let gone: Vec<String> = selected.get().into_iter().filter(|n| !v.contains(n)).collect();
        v.extend(gone);
        v
    });
    let num = |s: RwSignal<String>| s.get_untracked().trim().parse::<u32>().unwrap_or(0);
    let save = move || {
        let when = match kind.get_untracked().as_str() {
            "interval" => json!({ "kind": "interval", "minutes": num(minutes) }),
            "monthly" => json!({ "kind": "monthly", "day": num(day).min(99), "time": time.get_untracked() }),
            "once" => json!({ "kind": "once", "at": at.get_untracked() }),
            _ => json!({ "kind": "weekly", "days": days.get_untracked(), "time": time.get_untracked() }),
        };
        let body = json!({ "name": name.get_untracked(), "enabled": enabled, "action": action.get_untracked(), "containers": selected.get_untracked(),
            "command": command.get_untracked(), "when": when, "catch_up": catch_up.get_untracked(), "timeout_min": num(timeout) });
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
        <div class="dialog-bg"><form class="dialog" role="dialog" aria-labelledby="sched-title" on:submit=move |e| { e.prevent_default(); save(); }>
            <h2 id="sched-title">{if id.is_some() { "スケジュールの編集" } else { "スケジュールの追加" }}</h2>
            <label>"名前"<input id="sched-name" maxlength="64" placeholder="例：夜間バックアップ" prop:value=move || name.get() on:input=move |e| name.set(event_target_value(&e)) /></label>
            <label>"内容"<select id="sched-action" prop:value=move || action.get() on:change=move |e| action.set(event_target_value(&e))>
                {ACTIONS.iter().map(|&(v, l)| view! { <option value=v selected=move || action.get() == v>{l}</option> }).collect_view()}
            </select></label>
            <Show when=move || action.get() == "exec">
                <label>"コマンド（コンテナの中の /bin/sh で実行する 1 行）"<input id="sched-command" placeholder="例：pg_dump -U app app > /backup/app.sql" prop:value=move || command.get() on:input=move |e| command.set(event_target_value(&e)) /></label>
                <p class="fine">"コマンドと出力はそのまま記録に残ります。パスワードなどを書かないでください。停止中のコンテナと /bin/sh の無いコンテナでは失敗します。"</p>
                <label>"制限時間（分、コンテナごと）"<input type="number" min="1" max="1440" prop:value=move || timeout.get() on:input=move |e| timeout.set(event_target_value(&e)) /></label>
            </Show>
            <fieldset class="sched-set" id="sched-containers"><legend>"対象のコンテナ（選んだ順に 1 つずつ実行）"</legend>
                <For each=move || choices.get() key=|n| n.clone() let(n)>
                    {
                        let (n1, n2, n3) = (n.clone(), n.clone(), n.clone());
                        view! { <label class="check"><input type="checkbox" prop:checked=move || selected.with(|s| s.contains(&n1))
                            on:change=move |e| { let on = event_target_checked(&e); selected.update(|s| { s.retain(|x| x != &n2); if on { s.push(n2.clone()); } }) } />
                            {n.clone()}{move || selected.with(|s| s.iter().position(|x| x == &n3)).map(|i| format!("（{}）", i + 1))}</label> }
                    }
                </For>
                <Show when=move || choices.get().is_empty()><span class="muted sm">"コンテナがありません。"</span></Show>
            </fieldset>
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
                            let ok = i["ok"] == true;
                            let out = i["output"].as_str().unwrap_or("").to_string();
                            view! { <li class:ng=!ok><span class="mark">{if ok { "✓" } else { "✕" }}</span><b>{i["name"].as_str().unwrap_or("").to_string()}</b>
                                <span class="muted">{i["message"].as_str().unwrap_or("").to_string()}</span>
                                {(!out.is_empty()).then(|| view! { <pre class="log">{out}</pre> })}</li> }
                        }).collect_view()}</ul>
                    </details>
                }
            }).collect_view()}
            <p class="fine">"新しい順に 30 件まで残ります。出力は末尾の 4000 文字までです。"</p>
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
}

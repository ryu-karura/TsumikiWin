//! 設定ページの「保存データ」：たまった記録を接続ごとに示し、選んで消す。仕様は `docs/STORAGE.md` 2.2 節。

use crate::api::call;
use crate::pages::{fmt_unix, Notice, NoticeBar};
use leptos::prelude::*;
use leptos::task::spawn_local;
use serde_json::{json, Value};
use tsumikiwin_shared::stats::fmt_bytes;

/// 記録の種類（API の値、表示名）。
const KINDS: [(&str, &str); 4] = [
    ("jobs", "ジョブの履歴"),
    ("runs", "実行設定の履歴"),
    ("exports", "エクスポートの記録"),
    ("links", "接続図に登録した通信（0.15.0 まで）"),
];

fn count(g: &Value, kind: &str) -> i64 {
    g[kind].as_i64().unwrap_or(0)
}

/// 接続先の表示名。
fn title(g: &Value) -> String {
    match (g["name"].as_str(), g["label"].as_str().unwrap_or("")) {
        (_, "") => "この PC".into(),
        (Some(name), _) => name.into(),
        (None, label) => label.into(),
    }
}

#[component]
fn RemoveDialog(group: Value, on_close: impl Fn(Option<Notice>) + 'static + Copy + Send + Sync) -> impl IntoView {
    let registered = group["registered"] == true;
    // 登録した通信は今は使わないが、利用者が入力したものなので、最初は選ばない
    let picks = KINDS.map(|(k, l)| {
        let n = count(&group, k);
        (k, l, n, RwSignal::new(n > 0 && k != "links"))
    });
    let busy = RwSignal::new(false);
    let err = RwSignal::new(String::new());
    let id = group["id"].clone();
    let chosen = move || picks.iter().filter(|p| p.3.get()).map(|p| p.0).collect::<Vec<_>>();
    let remove = move |_| {
        let body = if registered { json!({ "id": id, "kinds": untrack(chosen) }) } else { json!({ "id": id }) };
        busy.set(true);
        spawn_local(async move {
            let r = call("DELETE", "/data", Some(body)).await;
            if r.ok() {
                on_close(Some(Notice {
                    ok: true, text: format!("{} 件の記録を削除しました", r.body["removed"].as_i64().unwrap_or(0))
                }));
            } else {
                busy.set(false);
                err.set(r.message());
            }
        });
    };
    view! {
        <div class="dialog-bg"><div class="dialog" id="data-dialog">
            <h2>{format!("{} の記録を削除", title(&group))}</h2>
            {if registered { view! { <div class="checks">{picks.map(|(k, l, n, on)| view! {
                <label class="check"><input type="checkbox" data-kind=k disabled=n == 0 prop:checked=move || on.get()
                    on:change=move |e| on.set(event_target_checked(&e)) />{format!(" {l}（{n} 件）")}</label>
            }).collect_view()}</div> }.into_any() } else {
                view! { <p id="data-whole">"登録に無い接続先です。この接続先のフォルダごと、すべての記録を削除します。"</p> }.into_any()
            }}
            <p class="sm muted">"削除した記録は元に戻せません。コンテナ、イメージ、ボリューム、書き出したファイルは変わりません。"</p>
            <Show when=move || !err.get().is_empty()><div class="msg ng">{move || err.get()}</div></Show>
            <div class="bar"><span class="spacer"></span>
                <button on:click=move |_| on_close(None)>"キャンセル"</button>
                <button id="data-remove" class="danger" disabled=move || busy.get() || (registered && chosen().is_empty()) on:click=remove>"削除"</button></div>
        </div></div>
    }
}

#[component]
pub fn DataPanel() -> impl IntoView {
    let data = RwSignal::new(Value::Null);
    let notice = RwSignal::new(None::<Notice>);
    let bump = RwSignal::new(0u32);
    let removing = RwSignal::new(None::<Value>);
    Effect::new(move |_| {
        bump.track();
        spawn_local(async move {
            let r = call("GET", "/data", None).await;
            if r.status == 200 {
                data.set(r.body);
            } else {
                notice.set(Some(Notice { ok: false, text: r.message() }));
            }
        });
    });
    let row = move |g: Value| {
        let total: i64 = KINDS.iter().map(|(k, _)| count(&g, k)).sum();
        let detail = KINDS.iter().filter(|(k, _)| count(&g, k) > 0).map(|(k, l)| format!("{l} {}", count(&g, k))).collect::<Vec<_>>();
        let detail = match g["error"].as_str() {
            Some(e) => format!("開けません: {e}"),
            None if detail.is_empty() => "記録なし".to_string(),
            None => detail.join("、"),
        };
        let label = g["label"].as_str().unwrap_or("").to_string();
        let sub = if label.is_empty() { "ローカル・wslc".to_string() } else { format!("SSH: {label}") };
        let (current, orphan) = (g["current"] == true, g["registered"] == false);
        let (name, id, kind) = (title(&g), g["id"].to_string(), g["kind"].as_str().unwrap_or("").to_string());
        view! {
            <tr data-id=id data-kind=kind>
                <td><b>{name}</b>" "{current.then(|| view! { <span class="badge run">"操作中"</span> })}
                    {orphan.then(|| view! { <span class="badge warn" title="この接続先は登録にありません。登録を削除したときに残した記録です">"登録なし"</span> })}
                    <br/><small class="muted">{sub}</small></td>
                <td class="sm">{detail}</td>
                <td class="nw">{fmt_bytes(g["file_bytes"].as_f64().unwrap_or(0.0))}</td>
                <td class="nw">{fmt_unix(g["last_used"].as_u64().unwrap_or(0))}</td>
                <td class="act"><button class="danger" disabled=total == 0 && !orphan on:click=move |_| removing.set(Some(g.clone()))>"削除…"</button></td>
            </tr>
        }
    };
    let rows = move || data.with(|d| d["groups"].as_array().cloned().unwrap_or_default());
    view! {
        <section class="panel" id="data-panel">
            <div class="sechead"><div>
                <h2>"保存データ"</h2>
                <p class="muted sm">"記録は接続ごとのファイルに分けています。たまったものを確かめて削除できます。「登録なし」は、もう登録に無い接続先の記録です。"</p></div>
                <span class="muted sm nw">{move || data.with(|d| d["common_bytes"].as_f64()).map(|b| format!("共通の設定 {}", fmt_bytes(b)))}</span>
            </div>
            <NoticeBar n=notice />
            <table><thead><tr><th>"接続先"</th><th>"記録"</th><th>"容量"</th><th>"最後の記録"</th><th></th></tr></thead>
                <tbody>{move || rows().into_iter().map(row).collect_view()}</tbody></table>
            {move || data.with(|d| d["backups"].as_array().cloned().unwrap_or_default()).into_iter().map(|b| view! {
                <p class="sm" data-backup>{format!("以前の形から移したときのバックアップ: {}（{}）。{} を過ぎた後の起動で自動で消えます。すぐに消すには、TsumikiWin を終了してファイルを削除してください。",
                    b["path"].as_str().unwrap_or(""), fmt_bytes(b["bytes"].as_f64().unwrap_or(0.0)), fmt_unix(b["remove_at"].as_u64().unwrap_or(0)))}</p>
            }).collect_view()}
            <p class="muted sm">"リソース使用量のグラフは保存していません（アプリを終了すると消えます）。テンプレート、スケジュール、接続先の登録は、それぞれの画面で削除します。"</p>
        </section>
        {move || removing.get().map(|g| view! { <RemoveDialog group=g on_close=move |done| {
            removing.set(None);
            if done.is_some() {
                notice.set(done);
                bump.update(|b| *b += 1);
            }
        } /> })}
    }
}

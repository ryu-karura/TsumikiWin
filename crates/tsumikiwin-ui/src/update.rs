//! TsumikiWin 自身の更新：設定ページの「更新」、トップバーの「更新あり」、変更履歴の表示。
//!
//! 自動確認の設定は `/settings/user` の `update_check`（アカウントごと。未保存ならオン）。間隔はサーバーが決める。

use crate::api::{self, call};
use crate::pages::{every, fmt_unix, notify, Notice, NoticeBar};
use leptos::prelude::*;
use leptos::task::spawn_local;
use serde_json::{json, Value};
use std::time::Duration;

const KEY: &str = "update_check";

/// 更新の状態（`/api/update` の応答）。トップバーと設定ページで共有する。
#[derive(Clone, Copy)]
pub struct Update {
    status: RwSignal<Value>,
    /// 自動確認の設定。読み込みが終わるまでは `None`
    auto: RwSignal<Option<bool>>,
}

impl Update {
    /// 設定を読み、オンなら確認する。画面を開いている間は 1 時間ごとに見る。
    pub fn new() -> Self {
        let me = Self { status: RwSignal::new(Value::Null), auto: RwSignal::new(None) };
        spawn_local(async move {
            let r = call("GET", "/settings/user", None).await;
            // 設定を読めないときは、勝手に接続しない
            me.auto.set(r.ok().then(|| r.body[KEY].as_bool().unwrap_or(true)));
            me.auto_check().await;
        });
        every(Duration::from_secs(3600), move || spawn_local(me.auto_check()));
        me
    }

    async fn auto_check(self) {
        // 自動の確認の失敗は画面に出さない（次の機会にやり直す）
        let r = if self.auto.get_untracked() == Some(true) {
            call("POST", "/update/check", Some(json!({ "force": false }))).await
        } else {
            call("GET", "/update", None).await
        };
        if r.ok() {
            self.status.set(r.body);
        }
    }

    async fn reload(self) -> api::Reply {
        let r = call("GET", "/update", None).await;
        if r.ok() {
            self.status.set(r.body.clone());
        }
        r
    }

    fn latest(&self) -> Option<String> {
        self.status.with(|s| s["releases"][0]["version"].as_str().map(String::from))
    }
}

/// トップバーの「更新あり」。自動確認がオンで、新しい版があるときだけ出す。
#[component]
pub fn UpdateBadge(update: Update, on_open: impl Fn() + 'static + Copy + Send + Sync) -> impl IntoView {
    move || {
        update.latest().filter(|_| update.auto.get() == Some(true)).map(|v| {
            view! {
                <button class="update-badge" id="update-badge" title="設定の「更新」を開きます" on:click=move |_| on_open()>
                    {format!("↑ 更新あり {v}")}
                </button>
            }
        })
    }
}

/// 変更履歴の 1 行。
#[derive(Debug, PartialEq)]
enum Line {
    /// 見出し（段階）
    Head(usize, String),
    /// 箇条書き（字下げの段階）
    Item(usize, String),
    Text(String),
}

/// 変更履歴で使う Markdown（見出し・箇条書き・段落）だけを読む。
fn parse_notes(md: &str) -> Vec<Line> {
    md.lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| {
            let t = l.trim();
            let level = t.bytes().take_while(|b| *b == b'#').count();
            if let Some(h) = t[level..].strip_prefix(' ').filter(|_| level > 0) {
                return Line::Head(level, h.trim().into());
            }
            match t.strip_prefix("- ").or_else(|| t.strip_prefix("* ")) {
                Some(i) => Line::Item((l.len() - l.trim_start().len()) / 2, i.trim().into()),
                None => Line::Text(t.into()),
            }
        })
        .collect()
}

/// `コード` だけを装飾する。ほかは文字のまま出す（HTML として解釈しない）。
fn inline(text: &str) -> impl IntoView {
    text.split('`')
        .enumerate()
        .map(|(i, s)| if i % 2 == 1 { view! { <code>{s.to_string()}</code> }.into_any() } else { s.to_string().into_any() })
        .collect_view()
}

fn notes_view(md: &str) -> impl IntoView {
    parse_notes(md)
        .into_iter()
        .map(|l| match l {
            Line::Head(1 | 2, t) => view! { <h3>{inline(&t)}</h3> }.into_any(),
            Line::Head(_, t) => view! { <h4>{inline(&t)}</h4> }.into_any(),
            Line::Item(n, t) => view! { <p class="item" style=format!("margin-left:{}px", 14 * n.min(4))>{inline(&t)}</p> }.into_any(),
            Line::Text(t) => view! { <p>{inline(&t)}</p> }.into_any(),
        })
        .collect_view()
}

/// 同梱の変更履歴から、最初の版の見出しより前（文書の説明）と、中身の無い節を省く。
fn history(changelog: &str) -> String {
    changelog.split("\n## ").skip(1).filter(|s| s.lines().skip(1).any(|l| !l.trim().is_empty())).map(|s| format!("## {s}\n")).collect()
}

/// GitHub のリリースのページを既定のブラウザーで開くリンク。GitHub 以外の URL は出さない。
fn release_link(release: &Value, label: String) -> impl IntoView {
    release["url"].as_str().filter(|u| u.starts_with("https://github.com/")).map(|u| {
        view! { <a class="portlink" href=u.to_string() target="_blank" rel="noopener noreferrer">{label}</a> }
    })
}

/// 設定ページの「更新」。
#[component]
pub fn UpdatePanel(update: Update) -> impl IntoView {
    let busy = RwSignal::new(None::<&'static str>);
    let notice = RwSignal::new(None::<Notice>);
    let confirming = RwSignal::new(false);
    let history_open = RwSignal::new(false);
    let status = update.status;
    let text = move |k: &'static str| status.with(|s| s[k].as_str().unwrap_or("").to_string());
    let flag = move |k: &'static str| status.with(|s| s[k].as_bool().unwrap_or(false));
    let releases = move || status.with(|s| s["releases"].as_array().cloned().unwrap_or_default());
    spawn_local(async move {
        update.reload().await;
    });

    let check = move |_| {
        busy.set(Some("確認中…"));
        notice.set(None);
        spawn_local(async move {
            let r = call("POST", "/update/check", Some(json!({ "force": true }))).await;
            busy.set(None);
            if r.ok() {
                if r.body["releases"].as_array().is_none_or(Vec::is_empty) {
                    notice.set(Some(Notice { ok: true, text: "最新の版です".into() }));
                }
                status.set(r.body);
            } else {
                notify(notice, &r);
            }
        });
    };
    let set_auto = move |on: bool| {
        let old = update.auto.get_untracked();
        update.auto.set(Some(on));
        spawn_local(async move {
            let r = call("PATCH", "/settings/user", Some(json!({ KEY: on }))).await;
            if r.ok() {
                update.auto_check().await;
            } else {
                update.auto.set(old);
                notify(notice, &r);
            }
        });
    };
    // 確認画面を出す前に、サービスの状態を取り直す
    let ask = move |_| {
        spawn_local(async move {
            let r = update.reload().await;
            if r.ok() {
                confirming.set(true);
            } else {
                notify(notice, &r);
            }
        });
    };
    let apply = move |_| {
        let Some(version) = update.latest() else { return };
        // 画面で見せた内容（サービスを止めるか）への同意として送る
        let stop = flag("service_running");
        confirming.set(false);
        busy.set(Some("更新中…"));
        notice.set(Some(Notice {
            ok: true,
            text: "ダウンロードしています。終わるまで数分かかることがあります。管理者権限の確認（UAC）が出たら許可してください".into(),
        }));
        spawn_local(async move {
            let r = call("POST", "/update/apply", Some(json!({ "version": version, "stop_service": stop }))).await;
            if !r.ok() {
                busy.set(None);
                notify(notice, &r);
                return;
            }
            notice.set(Some(Notice { ok: true, text: r.body["message"].as_str().unwrap_or("更新しています").into() }));
            wait_restart(update, busy, notice).await;
        });
    };

    view! {
        <section class="panel" id="update-panel">
            <h3>"更新"</h3>
            <dl class="kv">
                <dt>"現在の版"</dt><dd id="update-current">{move || text("current")}</dd>
                <dt>"最新の版"</dt>
                <dd id="update-latest">{move || match (update.latest(), status.with(|s| s["checked_at"].as_u64())) {
                    (Some(v), _) => view! { <span class="badge warn">{format!("{v}（更新あり）")}</span> }.into_any(),
                    (None, Some(_)) => "最新です".into_any(),
                    (None, None) => "未確認".into_any(),
                }}</dd>
                <dt>"最後の確認"</dt>
                <dd>{move || status.with(|s| s["checked_at"].as_u64()).map_or("—".to_string(), fmt_unix)}</dd>
            </dl>
            <label class="sm update-auto"><input type="checkbox" id="update-auto" prop:checked=move || update.auto.get() == Some(true)
                disabled=move || update.auto.get().is_none() on:change=move |e| set_auto(event_target_checked(&e)) />
                " 更新を自動で確認する"</label>
            <p class="sm muted">"1 日に 1 回、GitHub のリリースを確認し、新しい版があれば画面の上に表示します。自動では更新しません。"</p>
            <NoticeBar n=notice />
            <Show when=move || !releases().is_empty()>
                <details class="notes" id="update-notes" open>
                    <summary>"新しい版の変更履歴"</summary>
                    <div>{move || releases().into_iter().map(|r| {
                        let version = r["version"].as_str().unwrap_or("").to_string();
                        let day = r["published_at"].as_str().unwrap_or("").chars().take(10).collect::<String>();
                        view! {
                            <h3>{format!("{version} - {day} ")}
                                {release_link(&r, "GitHub で見る ↗".into())}</h3>
                            {notes_view(r["notes"].as_str().unwrap_or(""))}
                        }
                    }).collect_view()}</div>
                </details>
                <Show when=move || !flag("supported")><p class="sm muted">{move || text("reason")}</p></Show>
                <Show when=move || flag("supported") && flag("needs_admin")>
                    <p class="sm muted">"この PC の管理者が「現在のユーザー」で接続するか、「別のユーザー」で「管理者モード」を選んでログインすると更新できます。"</p>
                </Show>
            </Show>
            <div class="bar">
                <button id="update-check" disabled=move || busy.get().is_some() on:click=check>
                    {move || busy.get().filter(|b| *b == "確認中…").unwrap_or("更新を確認")}</button>
                <Show when=move || !releases().is_empty()>
                    <button class="primary" id="update-apply" on:click=ask
                        disabled=move || busy.get().is_some() || flag("applying") || !flag("supported") || flag("needs_admin")>
                        {move || busy.get().filter(|b| *b == "更新中…").map_or_else(|| format!("{} に更新", update.latest().unwrap_or_default()), String::from)}</button>
                </Show>
                <button id="update-history" on:click=move |_| history_open.set(true)>"変更履歴"</button>
            </div>
        </section>
        <Show when=move || confirming.get()>
            <div class="dialog-bg"><div class="dialog" role="dialog" aria-labelledby="update-title" id="update-dialog">
                <h2 id="update-title">{move || if flag("service_running") { "サービスを停止して更新しますか？" } else { "更新しますか？" }}</h2>
                <p class="sm">{move || format!("TsumikiWin を {} から {} に更新します。", text("current"), update.latest().unwrap_or_default())}</p>
                <p class="sm" id="update-release">{move || releases().first().map(|r| {
                    release_link(r, format!("{} の変更履歴を GitHub で見る ↗", r["version"].as_str().unwrap_or("")))
                })}</p>
                <ul class="sm">
                    <li>"GitHub から配布物をダウンロードし、ハッシュを確かめて入れ替えます"</li>
                    {move || if flag("service_running") {
                        view! { <li><b>"稼働中のサービス TsumikiWinSvc を停止し、入れ替えた後に開始し直します"</b>"（接続しているすべてのユーザーの画面が切断されます）"</li> }.into_any()
                    } else {
                        view! { <li>"アプリを再起動します。サービスが登録されているときは、管理者権限の確認（UAC）が出ます"</li> }.into_any()
                    }}
                    <li>"実行中のジョブ・スケジュール・ターミナルは中断します。コンテナは止まりません"</li>
                </ul>
                <p class="sm muted">"設定・データ・ログは残ります。"</p>
                <div class="bar"><span class="spacer"></span>
                    <button on:click=move |_| confirming.set(false)>"キャンセル"</button>
                    <button class="primary" id="update-confirm" on:click=apply>
                        {move || if flag("service_running") { "サービスを停止して更新" } else { "更新" }}</button>
                </div>
            </div></div>
        </Show>
        <Show when=move || history_open.get()>
            <div class="dialog-bg"><div class="dialog" role="dialog" aria-labelledby="history-title" id="history-dialog">
                <h2 id="history-title">"変更履歴"</h2>
                <div class="notes">{move || notes_view(&history(&text("changelog")))}</div>
                <div class="bar"><span class="spacer"></span><button on:click=move |_| history_open.set(false)>"閉じる"</button></div>
            </div></div>
        </Show>
    }
}

/// サービスが再起動するのを待ち、戻ったら画面を読み込み直す。画面アプリの再起動では、この画面ごと閉じる。
async fn wait_restart(update: Update, busy: RwSignal<Option<&'static str>>, notice: RwSignal<Option<Notice>>) {
    let mut lost = false;
    for _ in 0..90 {
        sleep(Duration::from_secs(2)).await;
        // 設定ページを離れたら、画面の表示はやめる（破棄済みのシグナルに触れない）
        if busy.try_get_untracked().is_none() {
            return;
        }
        let r = call("GET", "/update", None).await;
        match r.status {
            0 => lost = true,
            // サービスが入れ替わるとセッションが無くなる
            200 if !lost => {
                if let Some(e) = r.body["error"].as_str() {
                    let _ = notice.try_set(Some(Notice { ok: false, text: e.into() }));
                    let _ = busy.try_set(None);
                    let _ = update.status.try_set(r.body.clone());
                    return;
                }
            }
            _ => {
                if let Some(w) = web_sys::window() {
                    let _ = w.location().reload();
                }
                return;
            }
        }
    }
    let _ = busy.try_set(None);
    let text = "再起動を確認できません。ログ（logs\\app\\tsumikiwin-update.*.log）を確認してください".into();
    let _ = notice.try_set(Some(Notice { ok: false, text }));
}

async fn sleep(d: Duration) {
    let p = js_sys::Promise::new(&mut |ok, _| {
        set_timeout(
            move || {
                let _ = ok.call0(&wasm_bindgen::JsValue::NULL);
            },
            d,
        );
    });
    let _ = wasm_bindgen_futures::JsFuture::from(p).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notes_are_parsed() {
        let l = parse_notes("## 0.8.0\n\n### 追加\n- a `b`\n  - c\n* d\n本文\n#番号");
        assert_eq!(
            l,
            [
                Line::Head(2, "0.8.0".into()),
                Line::Head(3, "追加".into()),
                Line::Item(0, "a `b`".into()),
                Line::Item(1, "c".into()),
                Line::Item(0, "d".into()),
                Line::Text("本文".into()),
                Line::Text("#番号".into()),
            ]
        );
    }

    #[test]
    fn history_skips_preamble_and_empty_sections() {
        assert_eq!(history("# 変更履歴\n\n説明\n\n## 未リリース\n\n## 0.7.0 - x\n\n- a\n"), "## 0.7.0 - x\n\n- a\n\n");
    }
}

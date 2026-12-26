//! 一覧のページ（コンテナ、イメージ、ボリューム、ネットワーク、シークレット、スケジュール、ジョブ）。

use super::form::{self, Request};
use super::{badge, btn, dialogs, muted, panel, terminal, App, ACCENT, LINE, MUTED, NG, OK};
use crate::client::text;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::Input;
use gpui_kit::component::Disableable;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use serde_json::{json, Value};
use tsumikiwin_shared::ports::{open_url, PublishedPort};
use tsumikiwin_shared::remote::{is_remote, NO_SCHEDULE};
use tsumikiwin_shared::reply::outcome_label;

/// 表。`widths` は列の幅の比（px）。
pub fn table(head: &[&str], widths: &[f32], rows: Vec<Vec<AnyElement>>) -> Div {
    let line = |cells: Vec<AnyElement>| {
        let mut r = div().flex().items_center().gap_2().px_3().py_2().border_b_1().border_color(rgb(LINE));
        for (i, c) in cells.into_iter().enumerate() {
            let w = widths.get(i).copied().unwrap_or(1.);
            r = r.child(div().flex_basis(px(w)).flex_grow(1.).flex_shrink(1.).min_w_0().overflow_hidden().child(c));
        }
        r
    };
    let header = head.iter().map(|h| muted(h.to_string()).into_any_element()).collect();
    let empty = rows.is_empty();
    let mut t = panel().p_0().text_size(px(13.)).child(line(header));
    for r in rows {
        t = t.child(line(r));
    }
    if empty {
        t = t.child(div().p_4().text_color(rgb(MUTED)).child("表示するものがありません"));
    }
    t
}

pub fn cell(s: impl Into<SharedString>) -> AnyElement {
    div().truncate().child(s.into()).into_any_element()
}

pub fn actions(buttons: Vec<Button>) -> AnyElement {
    div().flex().flex_wrap().justify_end().gap_1().children(buttons).into_any_element()
}

fn bar() -> Div {
    div().flex().flex_wrap().items_center().gap_2()
}

/// 確認してから消すボタン。
fn remove_button(id: String, message: String, method: &'static str, path: &'static str, body: Value, cx: &mut Context<App>) -> Button {
    btn(id, "削除").danger().on_click(cx.listener(move |_, _, w, cx| {
        let body = body.clone();
        let req = move || Request { method, path: path.into(), body: Some(body.clone()), done: "削除しました", confirm: None };
        form::confirm(cx.weak_entity(), message.clone(), "削除", req, w, cx);
    }))
}

impl App {
    pub(super) fn containers(&mut self, _: &mut Window, cx: &mut Context<Self>) -> Div {
        let q = self.search.read(cx).value().to_lowercase();
        let stats = self.rows("/containers/stats").to_vec();
        let auto: Vec<Value> = self.value("/autostart")["containers"].as_array().cloned().unwrap_or_default();
        let available = self.value("/autostart")["available"] == true;
        let target = tsumikiwin_shared::remote::current();
        let open_host = target.as_ref().map(|t| t.open_host.as_str());
        let exclude = dialogs::exclude_list(self.value("/settings/user"));
        let rows: Vec<Value> = self
            .rows("/containers?all=true")
            .iter()
            .filter(|r| !self.only_running || r["running"] == true)
            .filter(|r| {
                let s = &r["summary"];
                q.is_empty() || text(s, "Names").to_lowercase().contains(&q) || text(s, "Image").to_lowercase().contains(&q)
            })
            .cloned()
            .collect();
        let out: Vec<Vec<AnyElement>> = rows
            .iter()
            .map(|r| {
                let s = &r["summary"];
                let (id, name, running) = (text(s, "ID"), text(r, "name"), r["running"] == true);
                let [cpu, mem, pids] = tsumikiwin_shared::stats::cells(&stats, &id);
                let checked = self.selected.contains(&id);
                let sel = id.clone();
                let check =
                    Checkbox::new(SharedString::from(format!("sel-{id}"))).checked(checked).on_click(cx.listener(move |app, on, _, cx| {
                        if *on {
                            app.selected.insert(sel.clone());
                        } else {
                            app.selected.remove(&sel);
                        }
                        cx.notify();
                    }));
                let ports = text(s, "Ports");
                let mut links = div().flex().flex_wrap().gap_1();
                let published: Vec<PublishedPort> = serde_json::from_value(r["published"].clone()).unwrap_or_default();
                if published.is_empty() {
                    links = links.child(muted(ports));
                }
                for (i, p) in published.into_iter().enumerate() {
                    match open_url(&p, &exclude, open_host).filter(|_| running) {
                        Some(url) => {
                            links = links.child(
                                div()
                                    .id(SharedString::from(format!("port-{id}-{i}")))
                                    .cursor_pointer()
                                    .text_color(rgb(ACCENT))
                                    .child(format!("{} ↗", p.host))
                                    .on_click(move |_, _, cx| cx.open_url(&url)),
                            )
                        }
                        None => links = links.child(muted(p.host)),
                    }
                }
                let is_auto = auto.iter().any(|v| v.as_str() == Some(name.as_str()));
                let one_auto = json!({ "container": name, "enabled": !is_auto });
                let mode = btn(format!("auto-{id}"), if is_auto { "⏻ 自動" } else { "手動" }).disabled(!available).on_click(cx.listener(
                    move |app, _, _, cx| app.act("PUT", "/autostart/container", Some(one_auto.clone()), "起動方法を変更しました", cx),
                ));
                let one = |key: &str, label: &str, action: &'static str, cx: &mut Context<Self>| {
                    let id = id.clone();
                    btn(format!("{key}-{id}"), label.to_string()).on_click(cx.listener(move |app, _, _, cx| {
                        app.act("POST", "/containers/actions", Some(json!({ "action": action, "ids": [id.clone()] })), "完了しました", cx)
                    }))
                };
                let toggle = if running { one("toggle", "■", "stop", cx) } else { one("toggle", "▶", "start", cx) };
                let restart = one("restart", "⟳", "restart", cx);
                let (logs_id, term_id, term_name, re_id, re_name, ins_id) =
                    (id.clone(), id.clone(), name.clone(), id.clone(), name.clone(), id.clone());
                let buttons = vec![
                    toggle,
                    restart,
                    btn(format!("logs-{id}"), "ログ")
                        .on_click(cx.listener(move |app, _, w, cx| terminal::open_logs(app.client.clone(), &logs_id, w, cx))),
                    btn(format!("term-{id}"), "ターミナル").disabled(!running).on_click(
                        cx.listener(move |app, _, w, cx| terminal::open_terminal(app.client.clone(), &term_id, &term_name, w, cx)),
                    ),
                    btn(format!("inspect-{id}"), "詳細").on_click(cx.listener(move |app, _, w, cx| {
                        dialogs::inspect(app.client.clone(), "GET", format!("/containers/{ins_id}"), None, w, cx)
                    })),
                    btn(format!("recreate-{id}"), "作り直し").on_click(cx.listener(move |app, _, w, cx| {
                        dialogs::recreate(app.client.clone(), cx.weak_entity(), re_id.clone(), re_name.clone(), w, cx)
                    })),
                ];
                let state = text(s, "State");
                vec![
                    check.into_any_element(),
                    cell(name),
                    cell(text(s, "Image")),
                    div().flex().child(badge(state, if running { OK } else { MUTED })).into_any_element(),
                    cell(cpu),
                    cell(mem),
                    cell(pids),
                    links.into_any_element(),
                    mode.into_any_element(),
                    actions(buttons),
                ]
            })
            .collect();
        let n = self.selected.len();
        let bulk = |key: &str, label: &str, action: &'static str, cx: &mut Context<Self>| {
            btn(key.to_string(), label.to_string()).disabled(n == 0).on_click(cx.listener(move |app, _, w, cx| {
                let ids: Vec<String> = app.selected.iter().cloned().collect();
                let body = json!({ "action": action, "ids": ids });
                if action == "remove" {
                    let msg = format!("{} 件のコンテナを削除します。よろしいですか？", ids.len());
                    let req = move || Request {
                        method: "POST",
                        path: "/containers/actions".into(),
                        body: Some(body.clone()),
                        done: "削除しました",
                        confirm: None,
                    };
                    form::confirm(cx.weak_entity(), msg, "削除", req, w, cx);
                } else {
                    app.act("POST", "/containers/actions", Some(body), "完了しました", cx);
                }
            }))
        };
        let top = bar()
            .child(div().w(px(240.)).child(Input::new(&self.search)))
            .child(btn("only-running", if self.only_running { "☑ 実行中のみ" } else { "☐ 実行中のみ" }).ghost().on_click(cx.listener(
                |app, _, _, cx| {
                    app.only_running = !app.only_running;
                    cx.notify();
                },
            )))
            .child(div().flex_1())
            .child(muted(format!("選択中 {n} 件")))
            .child(bulk("bulk-start", "▶ 起動", "start", cx))
            .child(bulk("bulk-stop", "■ 停止", "stop", cx))
            .child(bulk("bulk-restart", "⟳ 再起動", "restart", cx))
            .child(bulk("bulk-remove", "削除", "remove", cx).danger())
            .child(
                btn("run-open", "+ コンテナ実行")
                    .primary()
                    .on_click(cx.listener(|app, _, w, cx| dialogs::run(app.client.clone(), cx.weak_entity(), String::new(), w, cx))),
            );
        div().flex().flex_col().gap_3().child(top).child(table(
            &["", "名前", "イメージ", "状態", "CPU", "メモリ", "PID", "ポート", "起動", ""],
            &[30., 120., 130., 70., 60., 120., 40., 80., 90., 320.],
            out,
        ))
    }

    pub(super) fn images(&mut self, cx: &mut Context<Self>) -> Div {
        let rows: Vec<Vec<AnyElement>> = self
            .rows("/images")
            .iter()
            .map(|r| {
                let s = &r["summary"];
                let reference = text(r, "reference");
                let dangling = r["dangling"] == true;
                let state = if dangling {
                    "dangling"
                } else if r["in_use"] == true {
                    "使用中"
                } else {
                    "未使用"
                };
                let (a, b, c, d) = (reference.clone(), reference.clone(), reference.clone(), reference.clone());
                let buttons = vec![
                    btn(format!("create-{reference}"), "コンテナ作成")
                        .disabled(dangling)
                        .on_click(cx.listener(move |app, _, w, cx| dialogs::run(app.client.clone(), cx.weak_entity(), a.clone(), w, cx))),
                    btn(format!("tag-{reference}"), "タグ")
                        .on_click(cx.listener(move |_, _, w, cx| dialogs::tag(cx.weak_entity(), &b, w, cx))),
                    btn(format!("export-{reference}"), "エクスポート")
                        .disabled(dangling)
                        .on_click(cx.listener(move |_, _, w, cx| dialogs::export(cx.weak_entity(), false, &c, w, cx))),
                    btn(format!("inspect-{reference}"), "詳細").on_click(cx.listener(move |app, _, w, cx| {
                        dialogs::inspect(app.client.clone(), "POST", "/images/inspect".into(), Some(json!({ "ref": d })), w, cx)
                    })),
                    remove_button(
                        format!("rm-{reference}"),
                        format!("イメージ {reference} を削除します。よろしいですか？"),
                        "DELETE",
                        "/images",
                        json!({ "refs": [reference.clone()] }),
                        cx,
                    ),
                ];
                vec![
                    cell(reference),
                    cell(text(s, "ID").chars().take(19).collect::<String>()),
                    cell(text(s, "Size")),
                    cell(text(s, "CreatedSince")),
                    cell(state),
                    actions(buttons),
                ]
            })
            .collect();
        let top = bar()
            .child(btn("pull", "Pull").primary().on_click(cx.listener(|_, _, w, cx| dialogs::pull(cx.weak_entity(), w, cx))))
            .child(btn("build", "ビルド").on_click(cx.listener(|_, _, w, cx| dialogs::build(cx.weak_entity(), w, cx))))
            .child(btn("import", "インポート").on_click(cx.listener(|_, _, w, cx| dialogs::import(cx.weak_entity(), false, w, cx))))
            .child(btn("registry", "レジストリ").on_click(cx.listener(|_, _, w, cx| dialogs::registry(cx.weak_entity(), w, cx))))
            .child(btn("prune", "クリーンアップ").on_click(cx.listener(|_, _, w, cx| {
                let req = || Request {
                    method: "POST",
                    path: "/images/prune".into(),
                    body: Some(json!({ "all": false })),
                    done: "削除しました",
                    confirm: None,
                };
                form::confirm(cx.weak_entity(), "未使用（dangling）のイメージを削除します。よろしいですか？".into(), "削除", req, w, cx);
            })));
        div().flex().flex_col().gap_3().child(top).child(table(
            &["リポジトリ:タグ", "ID", "サイズ", "作成", "状態", ""],
            &[220., 150., 70., 110., 60., 360.],
            rows,
        ))
    }

    pub(super) fn named(&mut self, kind: &'static str, cx: &mut Context<Self>) -> Div {
        let volume = kind == "volumes";
        let path: &'static str = if volume { "/volumes" } else { "/networks" };
        let rows: Vec<Vec<AnyElement>> = self
            .rows(path)
            .iter()
            .map(|r| {
                let name = text(r, "Name");
                let mut buttons = vec![];
                if volume {
                    let n = name.clone();
                    buttons.push(
                        btn(format!("export-{name}"), "エクスポート")
                            .on_click(cx.listener(move |_, _, w, cx| dialogs::export(cx.weak_entity(), true, &n, w, cx))),
                    );
                } else {
                    let n = name.clone();
                    buttons.push(
                        btn(format!("connect-{name}"), "接続・切断")
                            .on_click(cx.listener(move |_, _, w, cx| dialogs::connect(cx.weak_entity(), &n, w, cx))),
                    );
                }
                buttons.push(remove_button(
                    format!("rm-{name}"),
                    format!("{name} を削除します。よろしいですか？"),
                    "DELETE",
                    path,
                    json!({ "names": [name.clone()] }),
                    cx,
                ));
                vec![cell(name), cell(text(r, "Driver")), actions(buttons)]
            })
            .collect();
        let mut top = bar().child(
            btn("create", "作成").primary().on_click(cx.listener(move |_, _, w, cx| dialogs::create_named(cx.weak_entity(), path, w, cx))),
        );
        if volume {
            top =
                top.child(btn("import", "インポート").on_click(cx.listener(|_, _, w, cx| dialogs::import(cx.weak_entity(), true, w, cx))));
        }
        top = top.child(btn("prune", "クリーンアップ").on_click(cx.listener(move |_, _, w, cx| {
            let req = move || Request {
                method: "POST",
                path: format!("{path}/prune"),
                body: Some(json!({})),
                done: "削除しました",
                confirm: None,
            };
            form::confirm(cx.weak_entity(), "使っていないものを削除します。よろしいですか？".into(), "削除", req, w, cx);
        })));
        div().flex().flex_col().gap_3().child(top).child(table(&["名前", "ドライバ", ""], &[300., 150., 300.], rows))
    }

    pub(super) fn secrets(&mut self, cx: &mut Context<Self>) -> Div {
        let rows: Vec<Vec<AnyElement>> = self.value("/secrets")["secrets"]
            .as_array()
            .cloned()
            .unwrap_or_default()
            .iter()
            .map(|r| {
                let name = text(r, "name");
                let used: Vec<String> = r["used_by"].as_array().into_iter().flatten().map(|u| text(u, "name")).collect();
                let n = name.clone();
                let buttons = vec![
                    btn(format!("edit-{name}"), "値を変更")
                        .on_click(cx.listener(move |_, _, w, cx| dialogs::secret(cx.weak_entity(), Some(&n), w, cx))),
                    remove_button(
                        format!("rm-{name}"),
                        format!("シークレット {name} を削除します。よろしいですか？"),
                        "DELETE",
                        "/secrets",
                        json!({ "name": name.clone() }),
                        cx,
                    )
                    .disabled(!used.is_empty()),
                ];
                vec![cell(name.clone()), cell(format!("/run/secrets/{name}")), cell(used.join(", ")), actions(buttons)]
            })
            .collect();
        let top = bar()
            .child(btn("create", "登録").primary().on_click(cx.listener(|_, _, w, cx| dialogs::secret(cx.weak_entity(), None, w, cx))));
        let note = (self.value("/secrets")["incomplete"] == true)
            .then(|| muted("一部のコンテナの設定を読み取れないため、「使用中のコンテナ」に出ていないものがあります。"));
        div().flex().flex_col().gap_3().children(note).child(top).child(table(
            &["名前", "コンテナ内のパス", "使用中のコンテナ", ""],
            &[200., 220., 220., 220.],
            rows,
        ))
    }

    pub(super) fn schedules(&mut self, cx: &mut Context<Self>) -> Div {
        let data = self.value("/schedules").clone();
        let available = data["available"] == true;
        let when = data["when"].as_str().unwrap_or("この起動方法ではスケジュールは自動では動きません（「今すぐ実行」は使えます）");
        let when = if is_remote() { NO_SCHEDULE } else { when };
        let mut out = div().flex().flex_col().gap_3().child(muted(when.to_string()));
        out = out.child(
            bar().child(
                btn("create", "+ スケジュール追加")
                    .primary()
                    .disabled(!available)
                    .on_click(cx.listener(|_, _, w, cx| dialogs::schedule(cx.weak_entity(), None, w, cx))),
            ),
        );
        for item in data["items"].as_array().into_iter().flatten() {
            let id = item["id"].as_i64().unwrap_or(0);
            let spec = item["spec"].clone();
            let running = item["running"] == true;
            let (when, steps) = dialogs::schedule_summary(&spec);
            let last = &item["last"];
            let last = if last.is_null() {
                "まだありません".into()
            } else {
                tsumikiwin_shared::schedule::outcome_label(&text(last, "outcome")).to_string()
            };
            let (edit, name) = (spec.clone(), text(&spec, "name"));
            let buttons = vec![
                btn(format!("run-{id}"), "今すぐ実行").disabled(running || !available).on_click(
                    cx.listener(move |app, _, _, cx| app.act("POST", format!("/schedules/{id}/run"), None, "実行を開始しました", cx)),
                ),
                btn(format!("cancel-{id}"), "取消").disabled(!running).on_click(
                    cx.listener(move |app, _, _, cx| app.act("POST", format!("/schedules/{id}/cancel"), None, "取り消しました", cx)),
                ),
                btn(format!("runs-{id}"), "実行の記録")
                    .on_click(cx.listener(move |app, _, w, cx| dialogs::schedule_history(app.client.clone(), id, w, cx))),
                btn(format!("edit-{id}"), "編集")
                    .on_click(cx.listener(move |_, _, w, cx| dialogs::schedule(cx.weak_entity(), Some((id, edit.clone())), w, cx))),
                btn(format!("rm-{id}"), "削除").danger().on_click(cx.listener(move |_, _, w, cx| {
                    let req = move || Request {
                        method: "DELETE",
                        path: format!("/schedules/{id}"),
                        body: None,
                        done: "削除しました",
                        confirm: None,
                    };
                    form::confirm(cx.weak_entity(), format!("スケジュール {name} を削除します。よろしいですか？"), "削除", req, w, cx);
                })),
            ];
            out = out.child(
                panel()
                    .flex()
                    .gap_3()
                    .when(spec["enabled"] != true, |d| d.opacity(0.55))
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(div().font_weight(FontWeight::BOLD).child(text(&spec, "name")))
                            .child(muted(when))
                            .children(steps.into_iter().enumerate().map(|(i, l)| div().text_size(px(12.)).child(format!("{}. {l}", i + 1))))
                            .child(muted(format!(
                                "次回 {} / 前回 {last}{}",
                                dialogs::fmt_time(item["next_run"].as_i64().unwrap_or(0)),
                                if running { " / 実行中" } else { "" }
                            ))),
                    )
                    .child(div().w(px(220.)).child(actions(buttons))),
            );
        }
        out
    }

    pub(super) fn jobs(&mut self, cx: &mut Context<Self>) -> Div {
        let data = self.value("/jobs").clone();
        let running: Vec<Vec<AnyElement>> = data["running"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|j| {
                let id = text(j, "id");
                let on = j["state"] == "running";
                let (watch, stop) = (id.clone(), id.clone());
                let buttons = vec![
                    btn(format!("watch-{id}"), "進捗")
                        .on_click(cx.listener(move |app, _, w, cx| terminal::open_job(app.client.clone(), &watch, w, cx))),
                    btn(format!("stop-{id}"), "取消")
                        .disabled(!on)
                        .on_click(cx.listener(move |app, _, _, cx| app.act("DELETE", format!("/jobs/{stop}"), None, "取り消しました", cx))),
                ];
                vec![cell(text(j, "kind")), cell(text(j, "title")), cell(outcome_label(&text(j, "state"))), actions(buttons)]
            })
            .collect();
        let history: Vec<Vec<AnyElement>> = data["history"]
            .as_array()
            .into_iter()
            .flatten()
            .enumerate()
            .map(|(i, j)| {
                let log = text(j, "log");
                let ok = j["outcome"] == "success";
                vec![
                    cell(text(j, "kind")),
                    cell(text(j, "title")),
                    div()
                        .text_color(rgb(if ok { OK } else { NG }))
                        .child(outcome_label(&text(j, "outcome")).to_string())
                        .into_any_element(),
                    cell(text(j, "exit_code")),
                    actions(vec![btn(format!("log-{i}"), "ログ")
                        .on_click(cx.listener(move |_, _, w, cx| terminal::open_text("ログ", log.clone(), w, cx)))]),
                ]
            })
            .collect();
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child("実行中")
            .child(table(&["種別", "対象", "状態", ""], &[120., 300., 80., 160.], running))
            .child("履歴")
            .child(table(&["種別", "対象", "結果", "終了コード", ""], &[120., 300., 80., 60., 80.], history))
    }
}

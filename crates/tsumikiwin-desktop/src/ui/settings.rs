//! サービス管理と設定。

use super::form::{self, field, request, Kind, Request, Spec};
use super::{badge, btn, dialogs, muted, panel, App, MUTED, NG, OK, WARN};
use crate::client::text;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::Disableable;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use serde_json::{json, Value};
use tsumikiwin_shared::ports::parse_exclude;
use tsumikiwin_shared::remote::{is_remote, NO_AUTOSTART};

const START_TYPES: [(&str, &str, &str); 4] = [
    ("delayed-auto", "自動（遅延開始）", "Windows の起動後、少し遅れて開始します。WSL の準備を待つため推奨"),
    ("auto", "自動", "Windows の起動と同時に開始します"),
    ("manual", "手動", "この画面などから開始したときだけ動きます"),
    ("disabled", "無効", "開始できません。一時的に止めておくとき"),
];

fn service_badge(s: &Value) -> Div {
    let (label, color) = match text(s, "state").as_str() {
        "running" => ("稼働中", OK),
        "stopped" => ("停止中", MUTED),
        "start-pending" => ("開始中…", WARN),
        "stop-pending" => ("停止中…", WARN),
        "not-registered" => ("未登録", MUTED),
        _ => ("確認中", MUTED),
    };
    div().flex().child(badge(label, color))
}

fn heading(s: &str) -> Div {
    div().font_weight(FontWeight::BOLD).child(s.to_string())
}

impl App {
    pub(super) fn service(&mut self, cx: &mut Context<Self>) -> Div {
        let s = self.value("/service/status").clone();
        let standalone = s["mode"] == "standalone";
        let can = s["supported"] == true && s["needs_admin"] != true;
        let registered = s["registered"] == true;
        let op = |id: &str, label: &str, path: &'static str, on: bool, cx: &mut Context<Self>| -> Button {
            btn(id.to_string(), label.to_string()).disabled(!on).on_click(cx.listener(move |app, _, _, cx| {
                app.notice = Some((true, "実行しています。管理者権限の確認（UAC）が出たら許可してください".into()));
                app.act("POST", path, None, "完了しました", cx);
                cx.notify();
            }))
        };
        let mut actions = div().flex().gap_2();
        if !registered {
            actions =
                actions.child(op("register", "サービスとして登録", "/service/register", can && s["can_register"] == true, cx).primary());
        } else {
            if s["running"] == true {
                actions = actions.child(op("stop", "■ 停止", "/service/stop", can, cx));
            } else {
                let on = can && s["state"] == "stopped" && s["start_type"] != "disabled";
                actions = actions.child(op("start", "▶ 開始", "/service/start", on, cx).primary());
            }
            actions = actions.child(btn("unregister", "登録を解除").danger().disabled(!can).on_click(cx.listener(|_, _, w, cx| {
                let msg = "サービス TsumikiWinSvc を停止して削除し、信頼ストアの証明書とイベントログのソースも削除します。設定・データ・ログは残ります。";
                let req = || Request { method: "POST", path: "/service/unregister".into(), body: None, done: "登録を解除しました", confirm: None };
                form::confirm(cx.weak_entity(), msg.into(), "登録を解除", req, w, cx);
            })));
        }
        let mut types = panel().flex().flex_col().gap_2().child(heading("起動方法"));
        for (value, label, note) in START_TYPES {
            let on = s["start_type"] == value;
            let b = btn(value, label).disabled(!can || !registered);
            let b = if on { b.primary() } else { b };
            types = types.child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(div().w(px(180.)).child(b.on_click(cx.listener(move |app, _, _, cx| {
                        app.act("PUT", "/service/start-type", Some(json!({ "start_type": value })), "起動方法を変更しました", cx)
                    }))))
                    .child(muted(note)),
            );
        }
        let mut out = div().flex().flex_col().gap_3();
        if !s.is_null() && s["supported"] != true {
            out = out.child(muted("この環境ではサービスを操作できません（Windows のみ）。"));
        }
        if s["needs_admin"] == true && s["supported"] == true {
            out = out.child(muted(
                "この PC の管理者が「現在のユーザー」で接続するか、「別のユーザー」で「管理者モード」を選んでログインすると操作できます。",
            ));
        }
        let summary = match text(&s, "state").as_str() {
            "running" => "サービスが動いています。https://localhost:47800/ で Windows アカウントでログインして使えます。",
            "stopped" => "サービスは登録されていますが、止まっています。画面アプリは単体モードで動きます。",
            "start-pending" | "stop-pending" => "状態が変わるまでお待ちください。",
            "not-registered" => "サービスとして登録されていません。画面アプリは単体モード（このアプリだけ）で動いています。",
            _ => "",
        };
        let mut about = panel().flex().flex_col().gap_1().child(heading("サービスについて"));
        for (title, body) in [
            ("常時動作", "ログオン前から動き、ブラウザー（https://localhost:47800/）からも使えます。この PC の Windows ユーザーがログインできます。"),
            ("コンテナの自動起動", "サービスの起動時と Windows へのサインイン時に、各ユーザーが「自動」にしたコンテナを本人の権限で起動します。"),
            ("必要な権限", "サービスの画面からは、この PC の管理者が「現在のユーザー」で接続するか、「別のユーザー」で「管理者モード」を選んでログインすると操作できます。単体モードでは、登録・解除・開始・停止・起動方法の変更に、管理者権限の確認（UAC）が出ます。"),
            ("登録を解除しても残るもの", "%ProgramFiles%\\TsumikiWin の設定・データ・ログ。"),
        ] {
            about = about.child(div().child(title)).child(muted(body));
        }
        out.child(muted(summary))
            .child(
                panel()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(heading("TsumikiWinSvc"))
                    .child(service_badge(&s))
                    .child(muted(if standalone { "この画面: 単体モード" } else { "この画面: サービス連携モード" }))
                    .child(div().flex_1())
                    .child(actions),
            )
            .child(types)
            .child(about)
    }

    fn autostart_panel(&mut self, cx: &mut Context<Self>) -> Div {
        let data = self.value("/autostart").clone();
        let available = data["available"] == true;
        let containers = self.rows("/containers?all=true").to_vec();
        let list: Vec<String> = data["containers"].as_array().into_iter().flatten().filter_map(Value::as_str).map(String::from).collect();
        let delays = data["delays"].clone();
        let mut rows: Vec<(String, Option<usize>)> = list.iter().enumerate().map(|(i, n)| (n.clone(), Some(i))).collect();
        let mut manual: Vec<String> = containers.iter().map(|r| text(r, "name")).filter(|n| !list.contains(n)).collect();
        manual.sort();
        rows.extend(manual.into_iter().map(|n| (n, None)));

        let put = |id: String, label: &str, names: Vec<String>, on: bool, cx: &mut Context<Self>| {
            btn(id, label.to_string()).disabled(!on).on_click(
                cx.listener(move |app, _, _, cx| app.act("PUT", "/autostart", Some(json!({ "containers": names })), "保存しました", cx)),
            )
        };
        let mut out = panel()
            .flex()
            .flex_col()
            .gap_2()
            .child(heading("コンテナの起動方法"))
            .child(muted("「自動」にしたコンテナは、下の時点で上から順に起動します。"))
            .child(muted(data["when"].as_str().unwrap_or("この起動方法では自動では実行しません。「今すぐ実行」は使えます。").to_string()));
        out = out.child(
            div().flex().child(
                btn("autostart-run", "▶ 今すぐ実行")
                    .disabled(list.is_empty() || !available)
                    .on_click(cx.listener(|app, _, _, cx| app.act("POST", "/autostart/run", None, "自動起動を実行しました", cx))),
            ),
        );
        for (name, pos) in rows {
            let exists = containers.iter().any(|r| text(r, "name") == name);
            let delay = delays[&name].as_u64().unwrap_or(0);
            let mut line = div()
                .flex()
                .items_center()
                .gap_2()
                .child(div().w(px(24.)).child(pos.map_or("—".to_string(), |i| (i + 1).to_string())))
                .child(div().flex_1().truncate().child(if exists {
                    name.clone()
                } else {
                    format!("{name}（コンテナがありません）")
                }));
            if let Some(i) = pos {
                let moved = |to: usize| {
                    let mut l = list.clone();
                    l.swap(i, to);
                    l
                };
                let n = name.clone();
                let all = list.clone();
                let current = delays.clone();
                line = line.child(btn(format!("delay-{name}"), format!("待ち {delay} 秒")).disabled(!available).on_click(cx.listener(
                    move |_, _, w, cx| {
                        let (n, all, current) = (n.clone(), all.clone(), current.clone());
                        let spec = Spec::new(format!("{n} の起動前の待ち時間"), "保存", move |v| {
                            let sec: u32 = v.get("sec").parse().map_err(|_| "秒数を数字で入力してください")?;
                            let mut delays = if current.is_object() { current.clone() } else { json!({}) };
                            delays[&n] = json!(sec);
                            request("PUT", "/autostart", json!({ "containers": all, "delays": delays }), "保存しました")
                        })
                        .fields(vec![field("sec", "秒（0〜600）", Kind::Text).with(delay.to_string())]);
                        form::open(cx.weak_entity(), spec, w, cx);
                    },
                )));
                line = line.child(put(format!("up-{name}"), "↑", if i > 0 { moved(i - 1) } else { list.clone() }, available && i > 0, cx));
                let last = i + 1 >= list.len();
                line = line.child(put(format!("down-{name}"), "↓", if last { list.clone() } else { moved(i + 1) }, available && !last, cx));
            }
            // 切り替えは 1 件だけを送る（並べ替えと違い、一覧全体を書き換えない）
            let one = json!({ "container": name, "enabled": pos.is_none() });
            line = line.child(
                btn(format!("mode-{name}"), if pos.is_some() { "⏻ 自動" } else { "手動" }.to_string()).disabled(!available).on_click(
                    cx.listener(move |app, _, _, cx| app.act("PUT", "/autostart/container", Some(one.clone()), "保存しました", cx)),
                ),
            );
            out = out.child(line);
        }
        if let Some(items) = data["last"]["items"].as_array() {
            out = out.child(muted(format!("前回の実行（{}）", text(&data["last"], "trigger_label"))));
            for i in items {
                let ok = i["ok"] == true;
                out = out.child(div().text_size(px(12.)).when(!ok, |d| d.text_color(rgb(NG))).child(format!(
                    "{} {} {}",
                    if ok { "✓" } else { "✕" },
                    text(i, "name"),
                    text(i, "message")
                )));
            }
        }
        out
    }

    pub(super) fn settings(&mut self, cx: &mut Context<Self>) -> Div {
        let user = self.user.clone().unwrap_or_default();
        let service = self.value("/service/status").clone();
        let update = self.value("/update").clone();
        let exclude = dialogs::exclude_text(self.value("/settings/user"));
        let mode = match service["mode"].as_str() {
            Some("standalone") => {
                "単体モード：このアプリだけで動作しています（パスワード不要。現在の Windows ユーザーの権限で wslc を実行）"
            }
            Some("service") => "サービス連携モード：Windows サービスと連携して動作しています（ログインが必要）",
            _ => "確認中…",
        };
        let mode_panel =
            panel().flex().flex_col().gap_2().child(heading("動作モード")).child(div().child(mode)).child(service_badge(&service)).child(
                div().flex().child(
                    btn("open-service", "サービス管理を開く →").on_click(cx.listener(|app, _, _, cx| app.go(super::Page::Service, cx))),
                ),
            );

        let mut up =
            panel().flex().flex_col().gap_2().child(heading("更新")).child(muted(format!("現在の版 {}", text(&update, "current"))));
        let latest = &update["releases"][0];
        if latest.is_object() {
            let version = text(latest, "version");
            up = up.child(div().child(format!("新しい版 {version}"))).child(div().text_size(px(12.)).child(text(latest, "notes")));
            up = up.child(muted("GitHub から配布物をダウンロードし、ハッシュを確かめて入れ替えます。"));
            let url = text(latest, "url");
            up = up.child(div().flex().child(btn("release-page", "リリースのページ ↗").on_click(move |_, _, cx| cx.open_url(&url))));
            if update["supported"] == true {
                let running = update["service_running"] == true;
                let label = if running { "サービスを停止して更新".to_string() } else { format!("{version} に更新") };
                let how = if running {
                    "稼働中のサービス TsumikiWinSvc を停止し、入れ替えた後に開始し直します（接続しているすべてのユーザーの画面が切断されます）。"
                } else {
                    "アプリを再起動します。サービスが登録されているときは、管理者権限の確認（UAC）が出ます。"
                };
                let msg = format!(
                    "TsumikiWin を {} から {version} に更新します。\n{how}\n実行中のジョブ・スケジュール・ターミナルは中断します。コンテナは止まりません。設定・データ・ログは残ります。",
                    text(&update, "current")
                );
                up = up.child(div().flex().child(btn("apply", label).primary().disabled(update["needs_admin"] == true).on_click(
                    cx.listener(move |_, _, w, cx| {
                        let version = version.clone();
                        let req = move || Request {
                            method: "POST",
                            path: "/update/apply".into(),
                            body: Some(json!({ "version": version, "stop_service": running })),
                            done: "更新しました",
                            confirm: None,
                        };
                        form::confirm(cx.weak_entity(), msg.clone(), "更新する", req, w, cx);
                    }),
                )));
            } else {
                up = up.child(muted(text(&update, "reason")));
            }
        }
        up =
            up.child(div().flex().child(btn("check", "更新を確認").on_click(
                cx.listener(|app, _, _, cx| app.act("POST", "/update/check", Some(json!({ "force": true })), "確認しました", cx)),
            )));

        let current = exclude.clone();
        let ports = panel().flex().flex_col().gap_2().child(heading("ブラウザーで開かないポート")).child(muted(exclude)).child(
            div().flex().child(btn("exclude", "編集").on_click(cx.listener(move |_, _, w, cx| {
                let spec = Spec::new("ブラウザーで開かないポート", "保存", |v| {
                    if parse_exclude(v.get("list")).is_err() {
                        return Err("80, 8000-8010 のように番号か範囲で入力してください".into());
                    }
                    request("PATCH", "/settings/user", json!({ "browser_exclude": v.get("list") }), "保存しました")
                })
                .fields(vec![field("list", "番号か範囲（カンマ区切り）", Kind::Multi).with(current.clone())])
                .also("既定値に戻す", |_| request("PATCH", "/settings/user", json!({ "browser_exclude": null }), "保存しました"));
                form::open(cx.weak_entity(), spec, w, cx);
            }))),
        );

        let session = panel()
            .flex()
            .flex_col()
            .gap_1()
            .child(heading("このセッション"))
            .child(muted(format!("アカウント {}", user.account)))
            .child(muted(format!("{} {}", if is_remote() { "操作の対象" } else { "wslc セッション" }, user.session)))
            .child(muted(if user.elevated { "権限 管理者（昇格）" } else { "権限 通常" }));

        let left = if is_remote() {
            panel().child(NO_AUTOSTART)
        } else if user.elevated {
            panel().child("管理者モードのコンテナは自動起動の対象外です。昇格を伴う起動を無人で行わないためです。")
        } else {
            self.autostart_panel(cx)
        };
        div()
            .flex()
            .flex_wrap()
            .items_start()
            .gap_3()
            .child(left.flex_1().min_w(px(420.)))
            .child(div().w(px(360.)).flex().flex_col().gap_3().child(mode_panel).child(up).child(ports).child(session))
    }
}

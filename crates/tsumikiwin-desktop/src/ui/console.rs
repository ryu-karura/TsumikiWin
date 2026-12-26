//! wslc コンソール。画面操作で実行した wslc コマンドを、実行ごとのタブと一覧で見せる。

use super::{btn, App, CON, CON2, CONINK, CONMUTED};
use crate::client::text;
use gpui_kit::component::button::ButtonVariants;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use serde_json::Value;
use tsumikiwin_shared::console::{kind_label, screen_label, short_command};

/// 同時に開くタブと、保持する記録の上限。
const MAX_TABS: usize = 12;
const MAX: usize = 300;

pub struct Console {
    pub open: bool,
    entries: Vec<Value>,
    seq: u64,
    tabs: Vec<u64>,
    /// `None` は一覧
    pick: Option<u64>,
    show_all: bool,
    follow: bool,
    /// 実行中のジョブの出力（記録の ID, 本文, 受信の処理）
    live: Option<(u64, String, Task<()>)>,
}

impl Default for Console {
    fn default() -> Self {
        Self { open: false, entries: vec![], seq: 0, tabs: vec![], pick: None, show_all: false, follow: true, live: None }
    }
}

impl Console {
    /// 接続し直したときに、記録を捨てる。
    pub fn reset(&mut self) {
        *self = Self { open: self.open, show_all: self.show_all, follow: self.follow, ..Self::default() };
    }

    fn entry(&self, id: u64) -> Option<&Value> {
        self.entries.iter().find(|e| e["id"].as_u64() == Some(id))
    }

    fn visible(&self) -> impl Iterator<Item = &Value> {
        self.entries.iter().filter(|e| self.show_all || e["kind"] != "query")
    }

    fn open_tab(&mut self, id: u64, select: bool) {
        if !self.tabs.contains(&id) {
            self.tabs.push(id);
            while self.tabs.len() > MAX_TABS {
                let Some(old) = self.tabs.iter().position(|x| Some(*x) != self.pick && *x != id) else { break };
                self.tabs.remove(old);
            }
        }
        if select {
            self.pick = Some(id);
        }
    }

    fn close_tab(&mut self, id: u64) {
        self.tabs.retain(|x| *x != id);
        if self.pick == Some(id) {
            self.pick = self.tabs.last().copied();
        }
    }

    /// 取得した差分を反映する。開き直したときの過去分はタブにしない（一覧から開ける）。
    fn merge(&mut self, list: &[Value]) {
        let first = self.seq == 0;
        for e in list {
            self.seq = self.seq.max(e["seq"].as_u64().unwrap_or(0));
            match self.entries.iter_mut().find(|x| x["id"] == e["id"]) {
                Some(x) => *x = e.clone(),
                None => {
                    self.entries.push(e.clone());
                    if !first && (self.show_all || e["kind"] != "query") {
                        let follow = self.follow;
                        self.open_tab(e["id"].as_u64().unwrap_or(0), follow);
                    }
                }
            }
        }
        let over = self.entries.len().saturating_sub(MAX);
        self.entries.drain(..over);
    }
}

/// 結果の表示と色。
fn outcome(e: &Value) -> (String, u32) {
    let exit = e["exit_code"].as_u64().map(|c| format!(" 終了コード {c}")).unwrap_or_default();
    let ms = e["ms"].as_u64().unwrap_or(0);
    const OK: u32 = 0x7bd8a8;
    const WARN: u32 = 0xf2c46d;
    const NG: u32 = 0xff9aa2;
    match e["outcome"].as_str().unwrap_or("") {
        "running" => ("実行中…".into(), CONINK),
        "stream_start" => ("ストリーム開始".into(), CONINK),
        "success" => (format!("✓ 成功{exit} · {ms} ms"), OK),
        "partial_failure" => (format!("△ 一部失敗{exit} · {ms} ms"), WARN),
        "cancelled" => ("取消".into(), WARN),
        "timeout" => (format!("✕ タイムアウト · {ms} ms"), NG),
        "launch_error" => ("✕ 起動できません".into(), NG),
        _ => (format!("✕ 失敗{exit} · {ms} ms"), NG),
    }
}

fn running(e: &Value) -> bool {
    matches!(e["outcome"].as_str(), Some("running" | "stream_start"))
}

fn clock(t: u64) -> String {
    let t = if t > 100_000_000_000 { t / 1000 } else { t };
    jiff::Timestamp::from_second(t as i64)
        .map(|ts| ts.to_zoned(jiff::tz::TimeZone::system()).strftime("%H:%M:%S").to_string())
        .unwrap_or_default()
}

fn head_line(e: &Value) -> Div {
    let (status, color) = outcome(e);
    div()
        .flex()
        .gap_2()
        .child(div().w(px(64.)).flex_shrink_0().text_color(rgb(CONMUTED)).child(clock(e["t"].as_u64().unwrap_or(0))))
        .child(div().w(px(72.)).flex_shrink_0().text_color(rgb(CONMUTED)).child(kind_label(e["kind"].as_str().unwrap_or(""))))
        .child(div().flex_1().min_w_0().truncate().child(format!("$ {}", text(e, "command"))))
        .child(div().flex_shrink_0().text_color(rgb(color)).child(status))
}

impl App {
    pub(super) fn poll_console(&mut self, cx: &mut Context<Self>) {
        let client = self.client.clone();
        let after = self.console.seq;
        let token = client.csrf();
        cx.spawn(async move |this, cx| {
            let r = client.call("GET", &format!("/console?after={after}"), None).await;
            let _ = this.update(cx, |app, cx| {
                if app.client.csrf() != token {
                    return;
                }
                let Some(list) = r.body["entries"].as_array().filter(|l| !l.is_empty()) else { return };
                app.console.merge(list);
                app.follow_job(cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// 選んでいる記録が実行中のジョブなら、出力を受け取る。ほかを選ぶと切断する。
    fn follow_job(&mut self, cx: &mut Context<Self>) {
        let target = self
            .console
            .pick
            .and_then(|id| self.console.entry(id).filter(|e| running(e)).map(|e| (id, text(e, "job_id"))))
            .filter(|(_, job)| !job.is_empty());
        if self.console.live.as_ref().map(|l| l.0) == target.as_ref().map(|t| t.0) {
            return;
        }
        self.console.live = target.map(|(id, job)| {
            let mut lines = self.client.follow(&format!("/jobs/{job}/stream"));
            let task = cx.spawn(async move |this, cx| {
                while let Some(line) = lines.recv().await {
                    let ok = this.update(cx, |app, cx| {
                        if let Some((_, out, _)) = &mut app.console.live {
                            out.push_str(&line);
                            out.push('\n');
                            // 末尾だけを残す
                            if out.len() > 200_000 {
                                let mut cut = out.len() - 100_000;
                                while !out.is_char_boundary(cut) {
                                    cut += 1;
                                }
                                out.drain(..cut);
                            }
                        }
                        cx.notify();
                    });
                    if ok.is_err() {
                        break;
                    }
                }
            });
            (id, String::new(), task)
        });
    }

    pub(super) fn console_view(&mut self, cx: &mut Context<Self>) -> Div {
        let c = &self.console;
        let count = c.entries.iter().filter(|e| running(e) && e["kind"] != "stream").count();
        let toggle = |id: &'static str, label: &'static str, on: bool| btn(id, format!("{} {label}", if on { "☑" } else { "☐" })).ghost();
        let head = div()
            .flex()
            .items_center()
            .gap_2()
            .px_3()
            .py_1()
            .child(div().font_weight(FontWeight::BOLD).child("⌨ コンソール"))
            .child(div().text_size(px(11.)).text_color(rgb(CONMUTED)).child(match count {
                0 => format!("画面操作で実行した {} コマンド", tsumikiwin_shared::remote::engine()),
                n => format!("{n} 件実行中"),
            }))
            .child(div().flex_1())
            .child(toggle("con-follow", "新しい実行を開く", c.follow).text_color(rgb(CONINK)).on_click(cx.listener(|app, _, _, cx| {
                app.console.follow = !app.console.follow;
                cx.notify();
            })))
            .child(toggle("con-all", "一覧取得も表示", c.show_all).text_color(rgb(CONINK)).on_click(cx.listener(|app, _, _, cx| {
                app.console.show_all = !app.console.show_all;
                cx.notify();
            })))
            .child(btn("con-clear", "消去").ghost().text_color(rgb(CONINK)).on_click(cx.listener(|app, _, _, cx| {
                app.console.entries.clear();
                app.console.tabs.clear();
                app.console.pick = None;
                app.console.live = None;
                app.act("DELETE", "/console", None, "コンソールの記録を消しました", cx);
            })))
            .child(btn("con-close", "✕").ghost().text_color(rgb(CONINK)).on_click(cx.listener(|app, _, _, cx| {
                app.console.open = false;
                app.console.live = None;
                cx.notify();
            })));

        let tab =
            |on: bool| div().flex().items_center().flex_shrink_0().gap_1().px_2().py_1().rounded(px(6.)).when(on, |d| d.bg(rgb(CON2)));
        let mut tabs = div().id("con-tabs").flex().gap_1().overflow_x_scroll().px_2().text_size(px(11.)).child(
            tab(c.pick.is_none()).id("con-list").cursor_pointer().child(format!("≡ 一覧（{}）", c.visible().count())).on_click(
                cx.listener(|app, _, _, cx| {
                    app.console.pick = None;
                    app.console.live = None;
                    cx.notify();
                }),
            ),
        );
        for &id in &c.tabs {
            let Some(e) = c.entry(id) else { continue };
            let label = format!("{} · {}", screen_label(e["screen"].as_str().unwrap_or("")), short_command(&text(e, "command")));
            tabs = tabs.child(
                tab(c.pick == Some(id))
                    .text_color(rgb(outcome(e).1))
                    .child(div().id(("con", id as usize)).cursor_pointer().child(label).on_click(cx.listener(move |app, _, _, cx| {
                        app.console.pick = Some(id);
                        app.follow_job(cx);
                        cx.notify();
                    })))
                    .child(div().id(("con-x", id as usize)).cursor_pointer().px_1().child("×").on_click(cx.listener(
                        move |app, _, _, cx| {
                            app.console.close_tab(id);
                            app.follow_job(cx);
                            cx.notify();
                        },
                    ))),
            );
        }

        let mut body = div().id("con-body").flex_1().overflow_y_scroll().px_3().py_1().text_size(px(12.)).font_family("Consolas");
        match c.pick {
            None => {
                if c.visible().next().is_none() {
                    body = body.child("まだ記録がありません。コンテナの起動・停止などを行うと、実行したコマンドごとにタブが開きます。");
                }
                // 新しいものを上に出す
                let rows: Vec<&Value> = c.visible().collect();
                for e in rows.into_iter().rev() {
                    let id = e["id"].as_u64().unwrap_or(0);
                    body = body.child(head_line(e).id(("con-row", id as usize)).cursor_pointer().on_click(cx.listener(
                        move |app, _, _, cx| {
                            app.console.open_tab(id, true);
                            app.follow_job(cx);
                            cx.notify();
                        },
                    )));
                }
            }
            Some(id) => match c.entry(id) {
                None => body = body.child("この記録は消去されました。"),
                Some(e) => {
                    let live = c.live.as_ref().filter(|l| l.0 == id && !l.1.is_empty()).map(|l| l.1.clone());
                    let mut out = live.unwrap_or_else(|| text(e, "output"));
                    if out.is_empty() {
                        out = if running(e) { "実行中…".into() } else { "（出力なし）".into() };
                    } else if e["truncated"] == true {
                        out.push_str("\n…（以降は省略）");
                    }
                    let command = text(e, "command");
                    body =
                        body.child(head_line(e)).child(div().pt_1().child(command.clone())).child(div().pt_1().child(out.clone())).child(
                            div().pt_2().flex().child(
                                btn("con-copy", "コピー").on_click(move |_, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(format!("$ {command}\n{out}")))
                                }),
                            ),
                        );
                }
            },
        }
        div().h(px(260.)).flex_shrink_0().flex().flex_col().bg(rgb(CON)).text_color(rgb(CONINK)).child(head).child(tabs).child(body)
    }
}

#[cfg(test)]
mod tests {
    use super::Console;
    use serde_json::json;

    #[test]
    fn tabs_open_for_new_entries_only() {
        let mut c = Console::default();
        c.merge(&[json!({ "id": 1, "seq": 1, "kind": "action" })]);
        assert!(c.tabs.is_empty(), "開き直したときの過去分はタブにしない");
        let more: Vec<_> = (2..20).map(|i| json!({ "id": i, "seq": i, "kind": "action" })).collect();
        c.merge(&more);
        assert_eq!((c.tabs.len(), c.pick), (super::MAX_TABS, Some(19)));
        c.close_tab(19);
        assert_eq!(c.pick, Some(18));
        c.merge(&[json!({ "id": 30, "seq": 30, "kind": "query" })]);
        assert!(!c.tabs.contains(&30), "一覧取得は、表示していないときは開かない");
    }
}

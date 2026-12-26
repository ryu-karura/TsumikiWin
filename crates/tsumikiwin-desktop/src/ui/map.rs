//! 接続図：積み木（`blocks`、既定）と線の図を切り替え、選んだコンテナの詳細を下に出す。
//!
//! 線の図は、左にイメージ、中央にコンテナ、右にネットワークと保存先を固定の行で並べる。

use super::{btn, muted, panel, App, ACCENT, MUTED, OK, PANEL};
use super::{configure, dialogs, terminal};
use crate::client::text;
use gpui_kit::component::button::ButtonVariants;
use gpui_kit::component::Disableable;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use serde_json::Value;
use tsumikiwin_shared::map::{Data, Kind};

const ROW: f32 = 58.;
const W: f32 = 200.;
const GAP: f32 = 120.;
const PURPLE: u32 = 0x7b61b8;

/// 線（始点、終点、色）。
type Edge = ((f32, f32), (f32, f32), u32);

fn names(v: &Value, key: &str) -> Vec<String> {
    v[key].as_array().into_iter().flatten().filter_map(Value::as_str).map(String::from).collect()
}

/// 公開ポート（`ホスト側 → コンテナ側`）。
fn ports(v: &Value) -> String {
    v["ports"].as_array().into_iter().flatten().map(|p| format!("{} → {}", text(p, "host"), text(p, "to"))).collect::<Vec<_>>().join(", ")
}

impl App {
    pub(super) fn map_view(&mut self, cx: &mut Context<Self>) -> Div {
        let map = self.value("/map").clone();
        let containers: Vec<Value> = map["containers"].as_array().cloned().unwrap_or_default();
        let mut images: Vec<String> = containers.iter().map(|c| text(c, "image")).collect();
        images.sort();
        images.dedup();
        // 右の列：ネットワーク、次に保存先
        let mut right: Vec<(String, u32)> = vec![];
        let mut add = |name: String, color: u32| {
            if !right.iter().any(|r| r.0 == name) {
                right.push((name, color));
            }
        };
        containers.iter().flat_map(|c| names(c, "nets")).for_each(|n| add(format!("⇄ {n}"), ACCENT));
        for m in containers.iter().flat_map(|c| c["mounts"].as_array().cloned().unwrap_or_default()) {
            add(format!("◎ {}", text(&m, "src")), OK);
        }

        let x = [0., W + GAP, 2. * (W + GAP)];
        let y = |row: usize| row as f32 * ROW + 24.;
        let mut edges: Vec<Edge> = vec![];
        for (i, c) in containers.iter().enumerate() {
            if let Some(j) = images.iter().position(|n| *n == text(c, "image")) {
                edges.push(((x[0] + W, y(j)), (x[1], y(i)), ACCENT));
            }
            let targets = names(c, "nets")
                .into_iter()
                .map(|n| (format!("⇄ {n}"), ACCENT))
                .chain(c["mounts"].as_array().into_iter().flatten().map(|m| (format!("◎ {}", text(m, "src")), OK)));
            for (name, color) in targets {
                if let Some(j) = right.iter().position(|r| r.0 == name) {
                    edges.push(((x[1] + W, y(i)), (x[2], y(j)), color));
                }
            }
            for link in c["links"].as_array().into_iter().flatten() {
                if let Some(j) = containers.iter().position(|o| o["name"] == link["to"]) {
                    edges.push(((x[1], y(i) + 10.), (x[1], y(j) - 10.), PURPLE));
                }
            }
        }
        let height = containers.len().max(images.len()).max(right.len()).max(1) as f32 * ROW;
        let pick = self.map_pick.clone();
        let lines = canvas(
            |_, _, _| {},
            move |b, _, window, _| {
                for (from, to, color) in &edges {
                    let p = |(x, y): (f32, f32)| b.origin + point(px(x), px(y));
                    let mut path = PathBuilder::stroke(px(1.5));
                    path.move_to(p(*from));
                    // 通信の線は、列の左側へふくらませる
                    let bend = if from.0 == to.0 { -50. } else { (to.0 - from.0) / 2. };
                    let end = if from.0 == to.0 { bend } else { -bend };
                    path.cubic_bezier_to(p(*to), p((from.0 + bend, from.1)), p((to.0 + end, to.1)));
                    if let Ok(path) = path.build() {
                        window.paint_path(path, rgb(*color));
                    }
                }
            },
        )
        .absolute()
        .size_full();

        let node = |column: usize, row: usize, title: String, note: String, color: u32| {
            div()
                .absolute()
                .left(px(x[column]))
                .top(px(y(row) - 22.))
                .w(px(W))
                .h(px(44.))
                .px_2()
                .rounded(px(8.))
                .border_2()
                .border_color(rgb(color))
                .bg(rgb(PANEL))
                .child(div().truncate().text_size(px(12.)).child(title))
                .child(div().truncate().text_size(px(10.)).text_color(rgb(MUTED)).child(note))
        };
        let mut board = div().relative().h(px(height)).w(px(3. * W + 2. * GAP)).child(lines);
        for (i, name) in images.iter().enumerate() {
            board = board.child(node(0, i, name.clone(), "イメージ".into(), ACCENT));
        }
        for (i, c) in containers.iter().enumerate() {
            let name = text(c, "name");
            let note = format!("{} {}", text(c, "state"), ports(c));
            let color = if c["running"] == true { OK } else { MUTED };
            let picked = pick.as_deref() == Some(&name);
            let id = SharedString::from(format!("node-{name}"));
            board = board.child(
                node(1, i, name.clone(), note, color).when(picked, |d| d.bg(rgb(super::ACCENT2))).id(id).cursor_pointer().on_click(
                    cx.listener(move |app, _, _, cx| {
                        app.map_pick = Some(name.clone());
                        cx.notify();
                    }),
                ),
            );
        }
        for (i, (name, color)) in right.iter().enumerate() {
            board = board.child(node(2, i, name.clone(), String::new(), *color));
        }

        let lines_view = self.map_lines;
        let mut switch = div().flex().gap_2().items_center();
        for (id, label, value) in [("map-blocks", "積み木", false), ("map-lines", "線の図", true)] {
            let b = btn(id, label).on_click(cx.listener(move |app, _, _, cx| {
                app.map_lines = value;
                cx.notify();
            }));
            switch = switch.child(if value == lines_view { b.primary() } else { b });
        }
        switch = switch.child(muted("紫の線は通信（環境変数からの推定と登録したもの）"));
        let figure = if lines_view {
            div().child(div().id("map-scroll-lines").overflow_x_scroll().child(board))
        } else {
            self.blocks_view(&map, cx)
        };
        let mut out = div().flex().flex_col().gap_3().child(switch).child(figure).child(self.toy_box(&map, cx));
        if let Some(c) = containers.iter().find(|c| Some(text(c, "name")) == pick) {
            let (id, name) = (text(c, "id"), text(c, "name"));
            let (logs, term, term_name, re_id, re_name) = (id.clone(), id.clone(), name.clone(), id.clone(), name.clone());
            let edit_name = name.clone();
            let links: Vec<String> =
                c["links"].as_array().into_iter().flatten().map(|l| format!("{}:{}", text(l, "to"), l["port"])).collect();
            out = out.child(
                panel()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(div().font_weight(FontWeight::BOLD).child(name))
                    .child(muted(format!("イメージ {}", text(c, "image"))))
                    .child(muted(format!("ネットワーク {}", names(c, "nets").join(", "))))
                    .child(muted(format!("ポート {}", ports(c))))
                    .child(muted(format!(
                        "環境変数（名前だけ） {}",
                        c["env"].as_array().into_iter().flatten().map(|e| text(e, "name")).collect::<Vec<_>>().join(", ")
                    )))
                    .child(muted(format!("通信先 {}", links.join(", "))))
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .child(
                                btn("map-logs", "ログ")
                                    .on_click(cx.listener(move |app, _, w, cx| terminal::open_logs(app.client.clone(), &logs, w, cx))),
                            )
                            .child(btn("map-term", "ターミナル").disabled(c["running"] != true).on_click(
                                cx.listener(move |app, _, w, cx| terminal::open_terminal(app.client.clone(), &term, &term_name, w, cx)),
                            ))
                            .child(
                                btn("map-config", "設定を変更・通信を登録")
                                    .primary()
                                    .on_click(cx.listener(move |_, _, w, cx| configure::open(cx.weak_entity(), edit_name.clone(), w, cx))),
                            )
                            .child(btn("map-edit", "設定を変えて作り直す").on_click(cx.listener(move |app, _, w, cx| {
                                dialogs::recreate(app.client.clone(), cx.weak_entity(), re_id.clone(), re_name.clone(), w, cx)
                            }))),
                    ),
            );
        }
        out
    }

    /// おもちゃ箱：どのコンテナも使っていないイメージ・ボリューム・ネットワーク。
    fn toy_box(&mut self, map: &Value, cx: &mut Context<Self>) -> Div {
        let data: Data = serde_json::from_value(map.clone()).unwrap_or_default();
        let unused = |kind: Kind| data.items(kind).into_iter().filter(|i| data.users(kind, &i.id).is_empty()).collect::<Vec<_>>();
        let mut body = panel().flex().flex_col().gap_1().child(div().font_weight(FontWeight::BOLD).child("おもちゃ箱（未使用）"));
        for (kind, label) in [(Kind::Image, "イメージ"), (Kind::Store, "ボリューム"), (Kind::Net, "ネットワーク")] {
            let mut row = div().flex().flex_wrap().items_center().gap_2().child(div().w(px(100.)).child(muted(label)));
            let items = unused(kind);
            if items.is_empty() {
                row = row.child(muted("なし"));
            }
            for (i, item) in items.into_iter().enumerate() {
                let name = tsumikiwin_shared::map::short(&item.id);
                if kind == Kind::Image {
                    let image = item.id.clone();
                    row = row.child(btn(format!("toy-image-{i}"), format!("{name} を実行")).on_click(
                        cx.listener(move |app, _, w, cx| dialogs::run(app.client.clone(), cx.weak_entity(), image.clone(), w, cx)),
                    ));
                } else {
                    row = row.child(div().px_2().rounded(px(6.)).border_1().border_color(rgb(super::LINE)).child(name));
                }
            }
            body = body.child(row);
        }
        body.child(
            div()
                .flex()
                .gap_2()
                .pt_2()
                .child(
                    btn("toy-net", "＋ ネットワーク")
                        .on_click(cx.listener(|_, _, w, cx| dialogs::create_named(cx.weak_entity(), "/networks", w, cx))),
                )
                .child(
                    btn("toy-volume", "＋ ボリューム")
                        .on_click(cx.listener(|_, _, w, cx| dialogs::create_named(cx.weak_entity(), "/volumes", w, cx))),
                )
                .child(
                    btn("toy-run", "＋ コンテナ実行")
                        .on_click(cx.listener(|app, _, w, cx| dialogs::run(app.client.clone(), cx.weak_entity(), String::new(), w, cx))),
                ),
        )
    }
}

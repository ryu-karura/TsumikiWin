//! 接続図の積み木：机の上に並べた立体の積み木で描く。
//!
//! 場所と線の通り道は、Web UI の `map/layout.rs` をそのまま使う。板＝ネットワーク、積み木＝コンテナ（色と屋根＝イメージ）、
//! 丸太・フォルダ＝保存先、紫の線＝通信、木の線＝保存。図形は canvas に描き、文字の札はその上に重ねる。

#[path = "../../../tsumikiwin-ui/src/map/layout.rs"]
mod layout;

use super::{App, MUTED, NG, OK, PANEL, WARN};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use layout::{groups, layout, Block, Scene, Shelf, ROUND, SIDE, TALL};
use serde::Deserialize;
use serde_json::Value;

#[derive(Clone, Default, Deserialize)]
pub struct Port {
    host: String,
    to: String,
}
#[derive(Clone, Default, Deserialize)]
pub struct Mount {
    pub src: String,
    pub ro: bool,
}
#[derive(Clone, Default, Deserialize)]
pub struct Link {
    pub to: String,
    #[serde(default, deserialize_with = "number")]
    pub port: String,
}
#[derive(Clone, Default, Deserialize)]
#[serde(default)]
pub struct Ct {
    pub name: String,
    image: String,
    running: bool,
    pub nets: Vec<String>,
    ports: Vec<Port>,
    pub mounts: Vec<Mount>,
    pub links: Vec<Link>,
}
#[derive(Clone, Default, Deserialize)]
pub struct Item {
    pub id: String,
}
/// `GET /api/map` のうち、図に使う項目。
#[derive(Clone, Default, Deserialize)]
#[serde(default)]
pub struct Data {
    pub containers: Vec<Ct>,
    pub networks: Vec<Item>,
}

fn number<'de, D: serde::Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    Ok(Value::deserialize(d)?.to_string())
}

impl Data {
    fn get(&self, name: &str) -> Option<&Ct> {
        self.containers.iter().find(|c| c.name == name)
    }
    /// 通信が届くか。`Ok` は経由するネットワーク、`Err` は届かない理由。
    pub fn reach(&self, c: &Ct, l: &Link) -> Result<String, String> {
        let t = self.get(&l.to).ok_or("相手のコンテナが無い")?;
        let net = c.nets.iter().find(|n| t.nets.contains(n)).ok_or("同じネットワークにいない")?;
        if !t.running {
            return Err("相手が停止中".into());
        }
        Ok(net.clone())
    }
}

/// 1 単位の画面上の長さ（px、等倍）と、斜め 30 度の横方向の縮み。
const S: f32 = 34.0;
const C: f32 = 0.866;
/// 積み木の色：正面、上、横。
const PAINTS: [(u32, u32, u32); 8] = [
    (0x2c69ab, 0x74a7de, 0x1c497d),
    (0xf2b632, 0xffd873, 0xc08510),
    (0xbf3f2a, 0xea8a76, 0x8a2818),
    (0x2f7d5b, 0x7cc0a0, 0x1d543c),
    (0xe07b28, 0xf7b983, 0xa8560f),
    (0xa8437e, 0xdc92bc, 0x752a56),
    (0x5b6b86, 0x9fb0ca, 0x3c4860),
    (0xc9d24a, 0xe6ec94, 0x8f9726),
];
const WOOD: (u32, u32, u32) = (0xe6c48d, 0xf6e0b9, 0xbb9354);
/// 板の色：上、横、文字。
const TRAYS: [(u32, u32, u32); 5] = [
    (0xa5dcd8, 0x35827f, 0x0b4b4f),
    (0xd5c6ef, 0x73569f, 0x47287c),
    (0xf3cfc0, 0xa8674e, 0x6d2f18),
    (0xd3e2a8, 0x7f9142, 0x3f4d12),
    (0xc3d4ea, 0x5d7ba3, 0x213f68),
];
/// シークレットを入れるボリューム名の先頭（`wslc_commands::SECRET_VOLUME_PREFIX` と同じ）。
const SECRET_PREFIX: &str = "tsw-secret-";
const PURPLE: u32 = 0x7b61b8;
const RAIL: u32 = 0x9b7a45;

/// 床の座標を画面の座標（px）にする。
#[derive(Clone, Copy)]
struct View {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    s: f32,
}

impl View {
    fn new(scene: &Scene, zoom: f32) -> Self {
        let s = S * zoom;
        let mut p: Vec<(f64, f64)> =
            scene.trays.iter().flat_map(|t| [(t.x, t.y), (t.x + t.w, t.y), (t.x, t.y + t.d), (t.x + t.w, t.y + t.d)]).collect();
        p.extend(scene.blocks.iter().flat_map(|b| [(b.x, b.y), (b.x + SIDE, b.y), (b.x, b.y + SIDE), (b.x + SIDE, b.y + SIDE)]));
        p.extend(scene.stores.iter().map(|t| (t.x, t.y + 1.0)));
        let flat = |x: f64, y: f64| ((x - y) as f32 * C * s, (x + y) as f32 * 0.5 * s);
        let q: Vec<_> = p.iter().map(|&(x, y)| flat(x, y)).collect();
        let min_x = q.iter().map(|p| p.0).fold(f32::MAX, f32::min);
        let max_x = q.iter().map(|p| p.0).fold(f32::MIN, f32::max);
        let max_y = q.iter().map(|p| p.1).fold(f32::MIN, f32::max);
        // 積み木の高さと札の分だけ上を空ける
        let top = q.iter().map(|p| p.1).fold(f32::MAX, f32::min);
        let tags = scene.blocks.iter().map(|b| flat(b.x + SIDE / 2.0, b.y + SIDE / 2.0).1 - 3.5 * s).fold(top, f32::min);
        let (x0, y0) = (min_x - 90.0, tags - 70.0);
        View { x: -x0, y: -y0, w: max_x + 90.0 - x0, h: max_y + 40.0 - y0, s }
    }
    fn at(&self, x: f64, y: f64, z: f64) -> (f32, f32) {
        let (x, y, z) = (x as f32, y as f32, z as f32);
        (self.x + (x - y) * C * self.s, self.y + (x + y) * 0.5 * self.s - z * self.s)
    }
    fn poly(&self, p: &[(f64, f64, f64)]) -> Vec<(f32, f32)> {
        p.iter().map(|&(x, y, z)| self.at(x, y, z)).collect()
    }
    /// 直方体の見える 3 面（正面、横、上）。
    fn cuboid(&self, (x, y, z): (f64, f64, f64), (w, d, h): (f64, f64, f64), c: (u32, u32, u32)) -> Vec<Shape> {
        let (r, f, t) = (x + w, y + d, z + h);
        vec![
            Shape::Fill(self.poly(&[(x, f, z), (r, f, z), (r, f, t), (x, f, t)]), c.0),
            Shape::Fill(self.poly(&[(r, y, z), (r, f, z), (r, f, t), (r, y, t)]), c.2),
            Shape::Fill(self.poly(&[(x, y, t), (r, y, t), (r, f, t), (x, f, t)]), c.1),
        ]
    }
}

enum Shape {
    Fill(Vec<(f32, f32)>, u32),
    Line(Vec<(f32, f32)>, f32, u32),
}

/// 床に沿った円（丸太の断面）。
fn ring(v: &View, x: f64, y: f64, z: f64, r: f64) -> Vec<(f32, f32)> {
    (0..24).map(|i| f64::from(i) * std::f64::consts::TAU / 24.0).map(|a| v.at(x + r * a.cos(), y + r * a.sin(), z)).collect()
}

/// 積み木と屋根。屋根は 0 = 平ら、1 = 切妻、2 = とがり。
fn toy(v: &View, b: &Block, h: f64, roof: usize, c: (u32, u32, u32)) -> Vec<Shape> {
    let (x, y) = (b.x, b.y);
    let mut out = v.cuboid((x, y, 0.0), (SIDE, SIDE, h), c);
    let (r, f, mx, my) = (x + SIDE, y + SIDE, x + SIDE / 2.0, y + SIDE / 2.0);
    let t = h + 1.1;
    match roof {
        1 => {
            out.pop();
            out.push(Shape::Fill(v.poly(&[(r, y, h), (r, f, h), (r, my, t)]), c.2));
            out.push(Shape::Fill(v.poly(&[(x, f, h), (r, f, h), (r, my, t), (x, my, t)]), c.1));
        }
        2 => {
            out.push(Shape::Fill(v.poly(&[(x, f, h), (r, f, h), (mx, my, t)]), c.1));
            out.push(Shape::Fill(v.poly(&[(r, y, h), (r, f, h), (mx, my, t)]), c.2));
        }
        _ => {}
    }
    out
}

/// 保存先。名前に区切り文字があれば PC のフォルダ、無ければボリューム（丸太）。
fn store(v: &View, t: &Shelf) -> Vec<Shape> {
    if t.id.contains(['/', '\\']) {
        let mut out = v.cuboid((t.x - ROUND, t.y - ROUND, 0.0), (1.5, 1.5, 0.35), WOOD);
        out.extend(v.cuboid((t.x - ROUND + 0.1, t.y - ROUND + 0.1, 0.35), (0.7, 1.3, 0.14), WOOD));
        return out;
    }
    let (bottom, top) = (ring(v, t.x, t.y, 0.0, ROUND), ring(v, t.x, t.y, 0.9, ROUND));
    // 側面は、上下の円の間を短冊で埋める（奥の面は上の円が隠す）
    let mut out: Vec<Shape> =
        (0..24).map(|i| (i, (i + 1) % 24)).map(|(i, j)| Shape::Fill(vec![bottom[i], bottom[j], top[j], top[i]], WOOD.0)).collect();
    out.push(Shape::Fill(top, WOOD.1));
    let mut inner = ring(v, t.x, t.y, 0.9, ROUND * 0.55);
    inner.push(inner[0]);
    out.push(Shape::Line(inner, 1.5, WOOD.2));
    out
}

/// 長い名前と ID を短くする。
fn short(id: &str) -> String {
    if let Some(name) = id.strip_prefix(SECRET_PREFIX) {
        return format!("シークレット {name}");
    }
    let hex = id.strip_prefix("sha256:").unwrap_or(id);
    if hex.len() >= 40 && hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return format!("{}…", &hex[..12]);
    }
    id.to_string()
}

/// `len` だけ終点から戻った位置（短い線では中央）。
fn back(p: &[(f64, f64)], len: f64) -> (f64, f64) {
    let seg = |a: (f64, f64), b: (f64, f64)| (a.0 - b.0).abs() + (a.1 - b.1).abs();
    let total: f64 = p.windows(2).map(|w| seg(w[0], w[1])).sum();
    let mut rest = len.min(total / 2.0);
    for w in p.windows(2).rev() {
        let l = seg(w[0], w[1]);
        if rest <= l && l > 0.0 {
            let k = rest / l;
            return (w[1].0 + (w[0].0 - w[1].0) * k, w[1].1 + (w[0].1 - w[1].1) * k);
        }
        rest -= l;
    }
    p[0]
}

fn paint(shapes: Vec<Shape>) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |b, _, window, _| {
            let p = |(x, y): (f32, f32)| b.origin + point(px(x), px(y));
            for shape in &shapes {
                let (points, mut path, color) = match shape {
                    Shape::Fill(points, color) => (points, PathBuilder::fill(), *color),
                    Shape::Line(points, width, color) => (points, PathBuilder::stroke(px(*width)), *color),
                };
                let Some((first, rest)) = points.split_first() else { continue };
                path.move_to(p(*first));
                rest.iter().for_each(|q| path.line_to(p(*q)));
                if matches!(shape, Shape::Fill(..)) {
                    path.close();
                }
                if let Ok(path) = path.build() {
                    window.paint_path(path, rgb(color));
                }
            }
        },
    )
    .absolute()
    .size_full()
}

/// 点を中心にした位置へ置く文字の札。
fn tag(x: f32, y: f32, w: f32) -> Div {
    div().absolute().left(px(x - w / 2.0)).top(px(y)).w(px(w)).flex().flex_col().items_center()
}

fn label(text: impl Into<SharedString>, color: u32, size: f32) -> Div {
    div().max_w_full().truncate().text_size(px(size)).text_color(rgb(color)).child(text.into())
}

impl App {
    /// 積み木の図。ネットワークの組が複数あれば、タブで切り替える。
    pub(super) fn blocks_view(&mut self, map: &Value, cx: &mut Context<Self>) -> Div {
        let data: Data = serde_json::from_value(map.clone()).unwrap_or_default();
        let mut images: Vec<&str> = data.containers.iter().map(|c| c.image.as_str()).collect();
        images.sort_unstable();
        images.dedup();
        let look = |image: &str| {
            let i = images.iter().position(|x| *x == image).unwrap_or(0);
            (PAINTS[i % PAINTS.len()], i % 3)
        };
        let tabs = groups(&data);
        // 選んだコンテナがある組を開く
        let picked = self.map_pick.clone();
        let active = picked
            .as_ref()
            .and_then(|n| tabs.iter().position(|g| g.containers.contains(n)))
            .unwrap_or(self.map_tab)
            .min(tabs.len().saturating_sub(1));
        let mut bar = div().flex().flex_wrap().gap_2().items_center();
        for (i, g) in tabs.iter().enumerate() {
            let name = if g.nets.is_empty() { "ネットワークなし".to_string() } else { g.nets.join(" ＋ ") };
            let b = super::btn(format!("map-tab-{i}"), format!("{name}（{}）", g.containers.len()));
            let b = if i == active { gpui_kit::component::button::ButtonVariants::primary(b) } else { b };
            bar = bar.child(b.on_click(cx.listener(move |app, _, _, cx| {
                app.map_tab = i;
                app.map_pick = None;
                cx.notify();
            })));
        }
        let zoom = self.map_zoom;
        for (id, text, to) in [("zoom-out", "−", zoom * 0.8), ("zoom-reset", "100%", 1.0), ("zoom-in", "＋", zoom * 1.25)] {
            bar = bar.child(super::btn(id, text).on_click(cx.listener(move |app, _, _, cx| {
                app.map_zoom = to.clamp(0.4, 1.6);
                cx.notify();
            })));
        }

        let mut shown = data.clone();
        if let Some(g) = tabs.get(active) {
            shown.containers.retain(|c| g.containers.contains(&c.name));
        }
        if shown.containers.is_empty() {
            return div().flex().flex_col().gap_2().child(super::muted("表示するコンテナはありません。"));
        }
        let scene = layout(&shown);
        let v = View::new(&scene, zoom);
        let font = |size: f32| (size * zoom).max(9.0);
        let mut shapes: Vec<Shape> = vec![];
        let mut tags: Vec<AnyElement> = vec![];

        for (i, t) in scene.trays.iter().enumerate() {
            let c = TRAYS[i % TRAYS.len()];
            shapes.extend(v.cuboid((t.x, t.y, -0.3), (t.w, t.d, 0.3), (c.1, c.0, c.1)));
            let (x, y) = v.at(t.x + 0.3, t.y + t.d - 1.0, 0.0);
            tags.push(
                div()
                    .absolute()
                    .left(px(x))
                    .top(px(y))
                    .font_weight(FontWeight::BOLD)
                    .child(label(short(&t.net), c.2, font(16.)))
                    .into_any_element(),
            );
        }

        // 線は板の上、積み木の下。選んだコンテナにつながらない線は薄くする
        let mut seen: Vec<(&str, &str, &str)> = vec![];
        for p in &scene.paths {
            let dim = picked.as_ref().is_some_and(|n| p.from != *n && !(p.via.is_some() && p.to == *n));
            let rail = p.via.is_some();
            let color = match (dim, rail, p.ro) {
                (true, ..) => 0xc9ced8,
                (_, true, _) => PURPLE,
                (_, false, true) => WOOD.2,
                _ => RAIL,
            };
            let mut points = p.points.clone();
            let n = points.len();
            if rail && n >= 2 {
                let ((x0, y0), (x1, y1)) = (points[n - 2], points[n - 1]);
                let long = ((x1 - x0).abs() + (y1 - y0).abs()).max(0.01);
                let (ux, uy) = ((x1 - x0) / long, (y1 - y0) / long);
                // 矢じりの分だけ線を短くする
                let k = long.min(0.85);
                let (bx, by) = (x1 - ux * k, y1 - uy * k);
                points[n - 1] = (bx, by);
                shapes.push(Shape::Fill(
                    v.poly(&[(x1, y1, 0.0), (bx - uy * 0.5, by + ux * 0.5, 0.0), (bx + uy * 0.5, by - ux * 0.5, 0.0)]),
                    color,
                ));
            }
            let width = if rail { 3.5 } else { 2.5 };
            shapes.push(Shape::Line(points.iter().map(|&(x, y)| v.at(x, y, 0.0)).collect(), width * zoom, color));
            // ポート番号は、同じ相手・ポートの矢印の先に 1 つだけ付ける
            if let Some((net, port)) = &p.via {
                let key = (p.to.as_str(), port.as_str(), net.as_str());
                if !seen.contains(&key) {
                    seen.push(key);
                    let (x, y) = back(&p.points, 1.7);
                    let (x, y) = v.at(x, y, 0.0);
                    tags.push(
                        tag(x, y - 9.0, 52.0)
                            .child(div().px_1().rounded_full().bg(rgb(PURPLE)).child(label(port.clone(), PANEL, font(11.))))
                            .into_any_element(),
                    );
                }
            }
        }

        // 奥から手前の順に描く。底面が重ならないので、中心の位置で決まる
        enum Thing<'a> {
            Block(&'a Block, &'a Ct),
            Store(&'a Shelf),
        }
        let mut things: Vec<(f64, Thing)> =
            scene.blocks.iter().filter_map(|b| Some((b.x + b.y + SIDE, Thing::Block(b, shown.get(&b.name)?)))).collect();
        things.extend(scene.stores.iter().map(|t| (t.x + t.y, Thing::Store(t))));
        things.sort_by(|a, b| a.0.total_cmp(&b.0));
        for (index, (_, thing)) in things.iter().enumerate() {
            match thing {
                Thing::Block(b, c) => {
                    let (paint, roof) = look(&c.image);
                    let guest = b.guest.is_some();
                    let h = match (guest, c.running) {
                        (true, _) => 0.25,
                        (false, true) => TALL,
                        _ => 1.1,
                    };
                    let roof = if guest { 0 } else { roof };
                    shapes.extend(toy(&v, b, h, roof, paint));
                    let z = h + if roof > 0 { 1.1 } else { 0.0 };
                    let (x, y) = v.at(b.x + SIDE / 2.0, b.y + SIDE / 2.0, z);
                    let selected = picked.as_deref() == Some(&c.name);
                    let mut lines: Vec<(String, u32)> = vec![];
                    if guest {
                        lines.push(("も参加中".into(), MUTED));
                    } else {
                        lines.push((short(&c.image), MUTED));
                        for p in &c.ports {
                            let host = if p.host.contains(':') { p.host.clone() } else { format!("localhost:{}", p.host) };
                            lines.push((format!("{host} → {}", p.to), MUTED));
                        }
                        for l in c.links.iter().filter(|l| l.port != "null") {
                            if let Err(e) = data.reach(c, l) {
                                lines.push((format!("⚠ {}:{} に届かない（{e}）", l.to, l.port), NG));
                            }
                        }
                    }
                    let height = 22.0 + lines.len() as f32 * (font(10.) + 4.0);
                    let name = c.name.clone();
                    let state = if c.running { ("実行中", OK) } else { ("停止中", WARN) };
                    let card = div()
                        .id(SharedString::from(format!("toy-{index}")))
                        .max_w_full()
                        .flex()
                        .flex_col()
                        .items_center()
                        .px_2()
                        .rounded(px(6.))
                        .bg(rgb(if selected { super::ACCENT2 } else { PANEL }))
                        .border_1()
                        .border_color(rgb(if selected { super::ACCENT } else { super::LINE }))
                        .cursor_pointer()
                        .child(
                            div()
                                .flex()
                                .gap_1()
                                .items_center()
                                .child(label(c.name.clone(), super::INK, font(12.)).font_weight(FontWeight::BOLD))
                                .when(!guest, |d| d.child(label(state.0, state.1, font(9.)))),
                        )
                        .children(lines.into_iter().map(|(t, color)| label(t, color, font(10.))))
                        .on_click(cx.listener(move |app, _, _, cx| {
                            app.map_pick = Some(name.clone());
                            cx.notify();
                        }));
                    tags.push(tag(x, y - height - 4.0, 190.0).child(card).into_any_element());
                }
                Thing::Store(t) => {
                    shapes.extend(store(&v, t));
                    let (x, y) = v.at(t.x, t.y + 0.9, 0.0);
                    let users: Vec<&Ct> = data.containers.iter().filter(|c| c.mounts.iter().any(|m| m.src == t.id)).collect();
                    let ro = users.iter().all(|c| c.mounts.iter().filter(|m| m.src == t.id).all(|m| m.ro));
                    let mut note = vec![];
                    if ro {
                        note.push("読取専用".to_string());
                    }
                    if users.len() > 1 {
                        note.push(format!("{} 個で共有", users.len()));
                    }
                    tags.push(
                        tag(x, y, 130.0)
                            .child(label(short(&t.id), super::INK, font(10.)))
                            .when(!note.is_empty(), |d| d.child(label(note.join("・"), MUTED, font(9.))))
                            .into_any_element(),
                    );
                }
            }
        }

        let stage = div().relative().w(px(v.w)).h(px(v.h)).child(paint(shapes)).children(tags);
        // 積み木の色と形（0: 箱、1: 三角屋根、2: 円柱）の見本
        let mut legend = div().flex().flex_wrap().gap_3().child(label("色と形の見本", MUTED, 11.));
        for image in &images {
            let (paint, roof) = look(image);
            let shape = ["箱", "切妻屋根", "とがり屋根"][roof];
            legend = legend.child(div().flex().items_center().gap_1().child(div().size(px(10.)).bg(rgb(paint.0))).child(label(
                format!("{}（{shape}）", short(image)),
                super::INK,
                11.,
            )));
        }
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(bar)
            .child(div().id("map-scroll").overflow_x_scroll().bg(rgb(0xf7ecd8)).rounded(px(10.)).child(stage))
            .child(legend)
    }
}

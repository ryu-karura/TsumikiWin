//! 積み木の図：机の上に広げた立体の積み木で、接続図を描く。場所と線の通り道は `layout` が決める。
//!
//! 板＝ネットワーク、積み木＝コンテナ（色と形＝イメージ）、丸太・フォルダ＝保存先、紫の線＝通信、木の線＝保存。
//! 図形は 1 つの SVG、文字の札（キーボードでも選べるボタン）はその上に重ねる。

use super::layout::{groups, layout, Block, Group, Scene, Shelf, Tray, ROUND, SIDE, TALL};
use super::*;

/// 1 単位の画面上の長さ（px）と、斜め 30 度の横方向の縮み。
const S: f64 = 34.0;
const C: f64 = 0.866;
/// 板の外側に、文字の札のために空ける幅（左右、上、下）。
const EDGE: (f64, f64, f64) = (150.0, 130.0, 40.0);

/// 積み木の色：正面、上、横、文字。
type Paint = (&'static str, &'static str, &'static str, &'static str);
const PAINTS: [Paint; 8] = [
    ("#2c69ab", "#74a7de", "#1c497d", "#ffffff"),
    ("#f2b632", "#ffd873", "#c08510", "#2a1d00"),
    ("#bf3f2a", "#ea8a76", "#8a2818", "#ffffff"),
    ("#2f7d5b", "#7cc0a0", "#1d543c", "#ffffff"),
    ("#e07b28", "#f7b983", "#a8560f", "#2a1400"),
    ("#a8437e", "#dc92bc", "#752a56", "#ffffff"),
    ("#5b6b86", "#9fb0ca", "#3c4860", "#ffffff"),
    ("#c9d24a", "#e6ec94", "#8f9726", "#23260a"),
];
const WOOD: Paint = ("#e6c48d", "#f6e0b9", "#bb9354", "#3b2a10");
/// 板の色：上、横、文字。
const TRAYS: [(&str, &str, &str); 5] = [
    ("#a5dcd8", "#35827f", "#0b4b4f"),
    ("#d5c6ef", "#73569f", "#47287c"),
    ("#f3cfc0", "#a8674e", "#6d2f18"),
    ("#d3e2a8", "#7f9142", "#3f4d12"),
    ("#c3d4ea", "#5d7ba3", "#213f68"),
];

/// 画像の並びで決まる色と屋根の形（平ら、切妻、とがり）。名前順なので、選択や編集では変わらない。
fn look(d: &Data, image: &str) -> (Paint, usize) {
    let mut ids: Vec<String> = d.items(Kind::Image).into_iter().map(|i| i.id).collect();
    ids.sort();
    let i = ids.iter().position(|x| x == image).unwrap_or(0);
    (PAINTS[i % PAINTS.len()], i % 3)
}

#[derive(Clone, Copy)]
struct View {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
}

impl View {
    fn new(s: &Scene) -> Self {
        let mut p: Vec<(f64, f64)> =
            s.trays.iter().flat_map(|t| [(t.x, t.y), (t.x + t.w, t.y), (t.x, t.y + t.d), (t.x + t.w, t.y + t.d)]).collect();
        p.extend(s.blocks.iter().flat_map(|b| [(b.x, b.y), (b.x + SIDE, b.y), (b.x, b.y + SIDE), (b.x + SIDE, b.y + SIDE)]));
        p.extend(s.stores.iter().map(|t| (t.x, t.y + 1.0)));
        let flat = |p: &(f64, f64)| ((p.0 - p.1) * C * S, (p.0 + p.1) * 0.5 * S);
        let q: Vec<_> = p.iter().map(flat).collect();
        let min = |f: fn(&(f64, f64)) -> f64| q.iter().map(f).fold(f64::MAX, f64::min);
        let max = |f: fn(&(f64, f64)) -> f64| q.iter().map(f).fold(f64::MIN, f64::max);
        // 積み木の高さと札の分だけ上を空ける
        let top = q.iter().map(|p| p.1).fold(f64::MAX, f64::min);
        let tags = s.blocks.iter().map(|b| flat(&(b.x + 1.5, b.y + 1.5)).1 - 3.5 * S).fold(top, f64::min);
        let (x0, y0) = (min(|p| p.0) - EDGE.0, tags - EDGE.1 + 40.0);
        View { x: -x0, y: -y0, w: max(|p| p.0) + EDGE.0 - x0, h: max(|p| p.1) + EDGE.2 - y0 }
    }
    fn at(&self, x: f64, y: f64, z: f64) -> (f64, f64) {
        (self.x + (x - y) * C * S, self.y + (x + y) * 0.5 * S - z * S)
    }
    fn face(&self, p: &[(f64, f64, f64)]) -> String {
        let v: Vec<String> = p.iter().map(|&(x, y, z)| self.at(x, y, z)).map(|(x, y)| format!("{x:.1} {y:.1}")).collect();
        format!("M{}z", v.join("L"))
    }
    /// 直方体の見える 3 面（正面、横、上）。
    fn cuboid(&self, (x, y, z): (f64, f64, f64), (w, d, h): (f64, f64, f64), c: Paint) -> Vec<(String, &'static str)> {
        let (r, f, t) = (x + w, y + d, z + h);
        vec![
            (self.face(&[(x, f, z), (r, f, z), (r, f, t), (x, f, t)]), c.0),
            (self.face(&[(r, y, z), (r, f, z), (r, f, t), (r, y, t)]), c.2),
            (self.face(&[(x, y, t), (r, y, t), (r, f, t), (x, f, t)]), c.1),
        ]
    }
}

fn faces(v: Vec<(String, &'static str)>) -> impl IntoView {
    v.into_iter().map(|(d, c)| view! { <path d=d fill=c stroke=c stroke-width="0.8" stroke-linejoin="round"></path> }).collect_view()
}

/// 図形の下の面と屋根。
fn shape(v: &View, b: (f64, f64), h: f64, roof: usize, c: Paint) -> Vec<(String, &'static str)> {
    let (x, y) = b;
    let mut out = v.cuboid((x, y, 0.0), (SIDE, SIDE, h), c);
    let (r, f, mx, my) = (x + SIDE, y + SIDE, x + SIDE / 2.0, y + SIDE / 2.0);
    let t = h + 1.1;
    match roof {
        1 => {
            out.pop();
            out.push((v.face(&[(r, y, h), (r, f, h), (r, my, t)]), c.2));
            out.push((v.face(&[(x, f, h), (r, f, h), (r, my, t), (x, my, t)]), c.1));
        }
        2 => {
            out.push((v.face(&[(x, f, h), (r, f, h), (mx, my, t)]), c.1));
            out.push((v.face(&[(r, y, h), (r, f, h), (mx, my, t)]), c.2));
        }
        _ => {}
    }
    out
}

fn cut(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_string()
    } else {
        format!("{}…", s.chars().take(n - 1).collect::<String>())
    }
}

/// 積み木の面に沿って書く文字。`skew` は正面が 0.5、横が -0.5。
fn carved(v: &View, at: (f64, f64, f64), skew: f64, text: String, max: f64, color: &'static str) -> impl IntoView {
    let (x, y) = v.at(at.0, at.1, at.2);
    let size = (92.0 / (0.6 * text.chars().count().max(1) as f64)).clamp(11.0, max);
    view! { <text transform=format!("matrix({C} {skew} 0 1 {x:.1} {y:.1})") font-size=format!("{size:.1}") font-weight="800" text-anchor="middle" fill=color>{text}</text> }
}

fn state_name(c: &Ct) -> String {
    match c.state.as_str() {
        _ if c.running => "実行中".into(),
        "exited" | "stopped" | "created" | "" => "停止中".into(),
        s => s.into(),
    }
}

fn height(c: &Ct) -> f64 {
    if c.running {
        TALL
    } else {
        1.1
    }
}

/// 線の見た目。選んだものが線の両端か、通るネットワークなら強調する。
fn wire_class(cx: Ctx, base: &'static str, keys: Vec<Key>) -> impl Fn() -> String {
    move || match cx.sel.get() {
        Some(s) if !keys.contains(&s) => format!("{base} dim"),
        _ => base.to_string(),
    }
}

#[component]
pub(super) fn Blocks(cx: Ctx, shown: Memo<Data>, zoom: RwSignal<Option<f64>>, fit: RwSignal<f64>) -> impl IntoView {
    // 配置に関わる項目だけを取り出し、入力のたびに計算し直さない
    let topo = Memo::new(move |_| {
        shown.with(|d| Data {
            containers: d
                .containers
                .iter()
                .map(|c| Ct {
                    name: c.name.clone(),
                    running: c.running,
                    nets: c.nets.clone(),
                    links: c.links.iter().map(|l| Link { by: String::new(), ..l.clone() }).collect(),
                    mounts: c.mounts.iter().map(|m| Mount { dst: String::new(), ..m.clone() }).collect(),
                    ..Default::default()
                })
                .collect(),
            networks: d.networks.clone(),
            ..Default::default()
        })
    });
    let tabs = Memo::new(move |_| topo.with(groups));
    // 開いているタブは、組の中身（ネットワークとコンテナ）で覚える。組が分かれたり合わさったりしても、先頭の要素に付いていく
    let active = Memo::new(move |_| {
        let find = |k: &Key| {
            tabs.with(|t| t.iter().position(|g| if k.0 == Kind::Net { g.nets.contains(&k.1) } else { g.containers.contains(&k.1) }))
        };
        cx.tab.with(|t| t.iter().find_map(find)).unwrap_or(0)
    });
    let open = move |i: usize, first: Option<Key>| {
        let keys = tabs.with_untracked(|t| t.get(i).map(members)).unwrap_or_default();
        cx.tab.set(first.into_iter().chain(keys).collect());
    };
    let moved = move |i: usize| {
        if active.get_untracked() != i {
            zoom.set(None);
        }
    };
    // 選んだものが今のタブに無ければ、それがあるタブを開く
    Effect::new(move |_| {
        let Some(key) = cx.sel.get() else { return };
        let hits = shown.with_untracked(|d| tabs.with_untracked(|t| t.iter().map(|g| holds(d, g, &key)).collect::<Vec<_>>()));
        let now = active.get_untracked();
        let to = if hits.get(now) == Some(&true) { Some(now) } else { hits.iter().position(|h| *h) };
        if let Some(i) = to {
            moved(i);
            open(i, (key.0 == Kind::Container).then_some(key));
        }
    });
    let choose = move |i: usize| {
        moved(i);
        open(i, None);
        // 前のタブで選んだものの強調を残さない。編集中は、別のタブの板も付け外しできるように選択を保つ
        if cx.edit.with_untracked(Option::is_none) {
            cx.sel.set(None);
        }
    };
    let scene = Memo::new(move |_| {
        let mut d = topo.get();
        if let Some(g) = tabs.with(|t| t.get(active.get()).cloned()) {
            d.containers.retain(|c| g.containers.contains(&c.name));
        }
        layout(&d)
    });
    // 初めは文字が読める 0.6 倍までに留め、それより広い図は横にスクロールする
    let scale = move || zoom.get().unwrap_or_else(|| fit.get().max(0.6));
    let step = move |k: f64| zoom.set(Some((scale() * k).clamp(0.3, 1.6)));
    view! {
        {move || shelf(cx, shown)}
        <div class="btabs" id="map-tabs" role="tablist" aria-label="ネットワーク">
            {move || shown.with(|d| tabs.with(|t| t.iter().enumerate().map(|(i, g)| tab(cx, shown, d, g, active, i, choose)).collect_view()))}
        </div>
        <div class="bdesk">
            <div class="bzoom">
                <button type="button" aria-label="縮小" title="縮小" on:click=move |_| step(0.8)>"−"</button>
                <button type="button" id="map-fit" title="図の全体が入る大きさにする" on:click=move |_| zoom.set(Some(fit.get()))>"全体"</button>
                <button type="button" aria-label="拡大" title="拡大" on:click=move |_| step(1.25)>"＋"</button>
            </div>
            <div class="bscroll" id="map-scroll">
                {move || {
                    let s = scene.get();
                    let v = View::new(&s);
                    if s.blocks.is_empty() {
                        return view! { <p class="bnone">"表示するコンテナはありません。"</p> }.into_any();
                    }
                    let size = format!("width:{:.0}px;height:{:.0}px", v.w, v.h);
                    view! {
                        <div class="bstage" id="map-stage" data-w=format!("{:.0}", v.w) style=size style:zoom=move || format!("{:.3}", scale())>
                            {shown.with(|d| picture(cx, shown, d, &s, v))}
                        </div>
                    }.into_any()
                }}
            </div>
        </div>
    }
}

fn members(g: &Group) -> Vec<Key> {
    let nets = g.nets.iter().map(|n| (Kind::Net, n.clone()));
    nets.chain(g.containers.iter().map(|c| (Kind::Container, c.clone()))).collect()
}

/// 選んだものか、それを使うコンテナが、組の中にあるか。
fn holds(d: &Data, g: &Group, key: &Key) -> bool {
    match key.0 {
        Kind::Container => g.containers.contains(&key.1),
        Kind::Net => g.nets.contains(&key.1),
        k => d.users(k, &key.1).iter().any(|c| g.containers.contains(&c.name)),
    }
}

/// つながるネットワークの組を開くタブ。
fn tab(cx: Ctx, shown: Memo<Data>, d: &Data, g: &Group, active: Memo<usize>, i: usize, choose: impl Fn(usize) + 'static) -> impl IntoView {
    let names: Vec<String> = g.nets.iter().map(|n| short(n)).collect();
    let label = match names.len() {
        0 => "ネットワークなし".to_string(),
        n if n > 3 => format!("{} ほか {}", names[..2].join(" ＋ "), n - 2),
        _ => names.join(" ＋ "),
    };
    let title =
        if g.nets.is_empty() { "どのネットワークにも参加していないコンテナ".to_string() } else { g.nets.join("、") };
    let inside = |c: &&Ct| g.containers.contains(&c.name);
    let bad = d.containers.iter().filter(inside).any(|c| c.links.iter().any(|l| !l.port.is_empty() && d.reach(c, l).is_err()));
    let group = g.clone();
    // 選んだイメージや保存先を使うコンテナが、ほかのタブにもあることを示す
    let hit = move || active.get() != i && cx.sel.get().is_some_and(|k| shown.with(|d| holds(d, &group, &k)));
    view! {
        <button type="button" role="tab" class="btab" class:on=move || active.get() == i class:hit=hit title=title
            aria-selected=move || (active.get() == i).to_string() on:click=move |_| choose(i)>
            <b>{label}</b><small>{format!("{} 個", g.containers.len())}</small>
            {bad.then(|| view! { <span class="mbad" title="届かない接続先があります">"⚠"</span> })}
        </button>
    }
}

fn picture(cx: Ctx, shown: Memo<Data>, d: &Data, s: &Scene, v: View) -> impl IntoView {
    // 図の順番は、奥から手前。積み木と保存先は底面が重ならないので、中心の位置で決まる
    enum Thing<'a> {
        Block(&'a Block, &'a Ct),
        Store(&'a Shelf),
    }
    let mut things: Vec<(f64, Thing)> =
        s.blocks.iter().filter_map(|b| Some((b.x + b.y + SIDE, Thing::Block(b, d.get(&b.name)?)))).collect();
    things.extend(s.stores.iter().map(|t| (t.x + t.y, Thing::Store(t))));
    things.sort_by(|a, b| a.0.total_cmp(&b.0));

    let trays = s.trays.iter().enumerate().map(|(i, t)| tray(cx, shown, &v, t, TRAYS[i % TRAYS.len()])).collect_view();
    let floor = format!("matrix({0:.3} {1:.3} -{0:.3} {1:.3} {2:.1} {3:.1})", C * S, 0.5 * S, v.x, v.y);
    let paths = s
        .paths
        .iter()
        .map(|p| {
            let rail = p.via.is_some();
            let mut keys = vec![(Kind::Container, p.from.clone())];
            keys.push((if rail { Kind::Container } else { Kind::Store }, p.to.clone()));
            keys.extend(p.via.iter().map(|(n, _)| (Kind::Net, n.clone())));
            let mut pts = p.points.clone();
            let n = pts.len();
            let ((x0, y0), (x1, y1)) = (pts[n - 2], pts[n - 1]);
            let long = (x1 - x0).abs() + (y1 - y0).abs();
            let (ux, uy) = ((x1 - x0) / long, (y1 - y0) / long);
            let head = rail.then(|| {
                // 矢じりの分だけ線を短くする
                let k = 0.85f64.min(long);
                let (bx, by) = (x1 - ux * k, y1 - uy * k);
                pts[n - 1] = (bx, by);
                format!("M{x1} {y1}L{} {}L{} {}z", bx - uy * 0.5, by + ux * 0.5, bx + uy * 0.5, by - ux * 0.5)
            });
            let line = format!("M{}", pts.iter().map(|(x, y)| format!("{x} {y}")).collect::<Vec<_>>().join("L"));
            let class = wire_class(cx, if rail { "link" } else if p.ro { "keep ro" } else { "keep" }, keys);
            view! { <g class=class><path class="under" d=line.clone() transform="translate(.07 .07)"></path><path d=line></path>{head.map(|h| view! { <path class="head" d=h></path> })}</g> }
        })
        .collect_view();
    // ポート番号は、同じ相手・ポートの矢印の先に 1 つだけ付ける
    let mut seen: Vec<(&str, &str, &str)> = vec![];
    let ports = s
        .paths
        .iter()
        .filter_map(|p| {
            let (net, port) = p.via.as_ref()?;
            let key = (p.to.as_str(), port.as_str(), net.as_str());
            if seen.contains(&key) {
                return None;
            }
            seen.push(key);
            let (x, y) = back(&p.points, 1.7);
            let mut keys = vec![(Kind::Container, p.to.clone()), (Kind::Net, net.clone())];
            keys.extend(s.paths.iter().filter(|q| q.to == p.to && q.via == p.via).map(|q| (Kind::Container, q.from.clone())));
            let (x, y) = v.at(x, y, 0.0);
            Some(view! { <span class=wire_class(cx, "bport", keys) style=format!("left:{x:.0}px;top:{y:.0}px")>{port.clone()}</span> })
        })
        .collect_view();
    let tags = things
        .iter()
        .map(|(_, t)| match t {
            Thing::Block(b, c) => block_tag(cx, shown, d, &v, b, c).into_any(),
            Thing::Store(t) => store_tag(cx, shown, d, &v, t).into_any(),
        })
        .collect_view();
    let bodies = things
        .iter()
        .map(|(_, t)| match t {
            Thing::Block(b, c) => block(cx, shown, d, &v, b, c).into_any(),
            Thing::Store(t) => store(cx, shown, &v, t).into_any(),
        })
        .collect_view();
    view! {
        <svg width=format!("{:.0}", v.w) height=format!("{:.0}", v.h)>
            {trays}<g class="bfloor" transform=floor aria-hidden="true">{paths}</g><g aria-hidden="true">{bodies}</g>
        </svg>
        {ports}{tags}
    }
}

/// 線の終わりから `len` だけ戻った位置（短い線では中央）。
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

fn tray(cx: Ctx, shown: Memo<Data>, v: &View, t: &Tray, c: (&'static str, &'static str, &'static str)) -> impl IntoView {
    let body = v.cuboid((t.x, t.y, -0.3), (t.w, t.d, 0.3), (c.1, c.0, c.1, c.2));
    let (x, y) = v.at(t.x + 0.5, t.y + t.d - 0.45, 0.0);
    let (net, by_key) = (t.net.clone(), t.net.clone());
    view! {
        <g class=node_class(cx, shown, "btray".into(), Kind::Net, t.net.clone()) data-key=attr(Kind::Net, &t.net) role="button" tabindex="0" aria-label=format!("ネットワーク {}", t.net)
            on:click=move |_| cx.click(Kind::Net, &net)
            on:keydown=move |e| if e.key() == "Enter" || e.key() == " " { e.prevent_default(); cx.click(Kind::Net, &by_key) }>
            {faces(body)}
            <text transform=format!("matrix({C} .5 -{C} .5 {x:.1} {y:.1})") font-size="25" font-weight="800" fill=c.2>{cut(&short(&t.net), 24)}</text>
        </g>
    }
}

fn block(cx: Ctx, shown: Memo<Data>, d: &Data, v: &View, b: &Block, c: &Ct) -> impl IntoView {
    let (paint, roof) = look(d, &c.image);
    let (guest, h) = (b.guest.is_some(), height(c));
    let body = if guest { v.cuboid((b.x, b.y, 0.0), (SIDE, SIDE, 0.25), paint) } else { shape(v, (b.x, b.y), h, roof, paint) };
    let text = (!guest).then(|| {
        let z = h / 2.0 - 0.25;
        let ports = c.listen.iter().map(|p| p.split('/').next().unwrap_or(p)).collect::<Vec<_>>().join(" ");
        view! {
            {carved(v, (b.x + SIDE / 2.0, b.y + SIDE, z), 0.5, cut(&c.name, 14), 27.0, paint.3)}
            {(!ports.is_empty()).then(|| carved(v, (b.x + SIDE, b.y + SIDE / 2.0, z), -0.5, cut(&ports, 14), 18.0, "#ffffff"))}
        }
    });
    let name = c.name.clone();
    let base = format!("bbody{}{}", if c.running { "" } else { " off" }, if guest { " guest" } else { "" });
    view! { <g class=node_class(cx, shown, base, Kind::Container, c.name.clone()) on:click=move |_| cx.click(Kind::Container, &name)>{faces(body)}{text}</g> }
}

fn block_tag(cx: Ctx, shown: Memo<Data>, d: &Data, v: &View, b: &Block, c: &Ct) -> impl IntoView {
    let (_, roof) = look(d, &c.image);
    let guest = b.guest.is_some();
    let z = if guest { 0.25 } else { height(c) + if roof > 0 { 1.1 } else { 0.0 } };
    let (x, y) = v.at(b.x + SIDE / 2.0, b.y + SIDE / 2.0, z);
    let name = c.name.clone();
    let pressed = (Kind::Container, c.name.clone());
    let editing = cx.edit.with(|e| e.as_ref().is_some_and(|(a, _)| a.name == c.name));
    let lines = if guest {
        view! { <span>"も参加中"</span> }.into_any()
    } else {
        let url = |p: &Port| if p.host.contains(':') { p.host.clone() } else { format!("localhost:{}", p.host) };
        let bad = c.links.iter().filter(|l| !l.port.is_empty()).filter_map(|l| {
            d.reach(c, l).err().map(|e| view! { <span class="mbad">{format!("⚠ {}:{} に届かない（{e}）", l.to, l.port)}</span> })
        });
        view! {
            <span>{short(&c.image)}</span>
            {c.ports.iter().map(|p| view! { <span class="burl">{format!("{} → {}", url(p), p.to)}</span> }).collect_view()}
            {bad.collect_view()}
        }
        .into_any()
    };
    let base = format!("btag{}{}", if guest { " guest" } else { "" }, if c.running { "" } else { " off" });
    view! {
        <button type="button" class=node_class(cx, shown, base, Kind::Container, c.name.clone()) data-key=attr(Kind::Container, &c.name)
            style=format!("left:{x:.0}px;top:{y:.0}px") title=c.name.clone() aria-pressed=move || (cx.sel.get().as_ref() == Some(&pressed)).to_string()
            on:click=move |_| cx.click(Kind::Container, &name)>
            <b>{c.name.clone()}{(!guest).then(|| view! { <i class:run=c.running>{state_name(c)}</i> })}{(editing && !guest).then(|| view! { <i class="ed">"編集中"</i> })}</b>
            {lines}
        </button>
    }
}

fn store(cx: Ctx, shown: Memo<Data>, v: &View, t: &Shelf) -> impl IntoView {
    let body = if is_folder(&t.id) {
        let mut f = v.cuboid((t.x - ROUND, t.y - ROUND, 0.0), (1.5, 1.5, 0.35), WOOD);
        f.extend(v.cuboid((t.x - ROUND + 0.1, t.y - ROUND + 0.1, 0.35), (0.7, 1.3, 0.14), WOOD));
        faces(f).into_any()
    } else {
        // 丸太
        let (cx_, cy) = v.at(t.x, t.y, 0.9);
        let (rx, ry, h) = (ROUND * 1.2247 * S, ROUND * std::f64::consts::FRAC_1_SQRT_2 * S, 0.9 * S);
        let side = format!("M{:.1} {cy:.1}v{h:.1}a{rx:.1} {ry:.1} 0 0 0 {:.1} 0v-{h:.1}z", cx_ - rx, rx * 2.0);
        let dark = format!(
            "M{:.1} {:.1}A{rx:.1} {ry:.1} 0 0 0 {:.1} {:.1}v-{h:.1}H{:.1}z",
            cx_ + rx * 0.35,
            cy + h + ry * 0.937,
            cx_ + rx,
            cy + h,
            cx_ + rx * 0.35
        );
        let (x, y) = (format!("{cx_:.1}"), format!("{cy:.1}"));
        view! {
            <path d=side fill=WOOD.0></path><path d=dark fill=WOOD.2></path>
            <ellipse cx=x.clone() cy=y.clone() rx=format!("{rx:.1}") ry=format!("{ry:.1}") fill=WOOD.1></ellipse>
            <ellipse cx=x cy=y rx=format!("{:.1}", rx * 0.55) ry=format!("{:.1}", ry * 0.55) fill="none" stroke=WOOD.2 stroke-width="1.6"></ellipse>
        }
        .into_any()
    };
    let id = t.id.clone();
    view! { <g class=node_class(cx, shown, "bbody".into(), Kind::Store, t.id.clone()) on:click=move |_| cx.click(Kind::Store, &id)>{body}</g> }
}

fn store_tag(cx: Ctx, shown: Memo<Data>, d: &Data, v: &View, t: &Shelf) -> impl IntoView {
    let (x, y) = v.at(t.x, t.y, 0.3);
    let users = d.users(Kind::Store, &t.id);
    let shared = (users.len() > 1).then(|| format!("{} 個で共有", users.len()));
    let ro = users.iter().all(|c| c.mounts.iter().filter(|m| m.src == t.id).all(|m| m.ro));
    let id = t.id.clone();
    let pressed = (Kind::Store, t.id.clone());
    view! {
        <button type="button" class=node_class(cx, shown, "bstore".into(), Kind::Store, t.id.clone()) data-key=attr(Kind::Store, &t.id)
            style=format!("left:{:.0}px;top:{y:.0}px", x - ROUND * 1.2247 * S - 5.0) title=t.id.clone()
            aria-pressed=move || (cx.sel.get().as_ref() == Some(&pressed)).to_string() on:click=move |_| cx.click(Kind::Store, &id)>
            <b>{short(&t.id)}</b>{ro.then(|| view! { <span>"読取専用"</span> })}{shared.map(|t| view! { <span>{t}</span> })}
        </button>
    }
}

/// 小さな積み木の絵。
fn icon(c: Paint, roof: usize) -> impl IntoView {
    let v = View { x: 88.4, y: 118.0, w: 0.0, h: 0.0 };
    view! { <svg viewBox="-6 -10 190 236" width="26" height="30" aria-hidden="true">{faces(shape(&v, (0.0, 0.0), 2.4, roof, c))}</svg> }
}

/// 机の手前の棚：イメージの色と形の見本と、使っていないものを入れたおもちゃ箱。
fn shelf(cx: Ctx, shown: Memo<Data>) -> impl IntoView {
    let chip = move |k: Kind, id: String, used: bool, note: &'static str, pic: AnyView| {
        let (key, press) = (id.clone(), (k, id.clone()));
        view! {
            <button type="button" class=node_class(cx, shown, "bchip".into(), k, id.clone()) class:idle=!used data-key=attr(k, &id) title=id.clone()
                aria-pressed=move || (cx.sel.get().as_ref() == Some(&press)).to_string() on:click=move |_| cx.click(k, &key)>
                {pic}<span><b>{short(&id)}</b>{(!used).then_some(note)}</span></button>
        }
    };
    shown.with(|d| {
        let image = |id: &str| {
            let (c, r) = look(d, id);
            icon(c, r).into_any()
        };
        let (used, rest): (Vec<_>, Vec<_>) = visible(cx, d, Kind::Image).into_iter().partition(|(_, n)| *n > 0);
        let idle = |k: Kind| visible(cx, d, k).into_iter().filter(|(_, n)| *n == 0).map(|(i, _)| i.id).collect::<Vec<_>>();
        let (nets, stores) = (idle(Kind::Net), idle(Kind::Store));
        let empty = rest.is_empty() && nets.is_empty() && stores.is_empty();
        let samples = used.into_iter().map(|(i, _)| chip(Kind::Image, i.id.clone(), true, "", image(&i.id))).collect_view();
        let toys = view! {
            {rest.into_iter().map(|(i, _)| chip(Kind::Image, i.id.clone(), false, "イメージ", image(&i.id))).collect_view()}
            {stores.into_iter().map(|id| chip(Kind::Store, id.clone(), false, if secret_name(&id).is_some() { "コンテナで共有" } else { "ボリューム" }, view! { <i class="log"></i> }.into_any())).collect_view()}
            {nets.into_iter().map(|id| chip(Kind::Net, id, false, "ネットワーク", view! { <i class="plate"></i> }.into_any())).collect_view()}
        };
        view! {
            <div class="bshelf">
                <div class="brow"><h2>"イメージの色と形"</h2>{samples}</div>
                <div class="brow toys"><h2>"おもちゃ箱（未使用）"</h2>{toys}{empty.then(|| view! { <span class="muted sm">"なし"</span> })}<span class="spacer"></span>
                    <button class="ghost" id="map-new-net" on:click=move |_| cx.creating.set(Some(Kind::Net))>"＋ ネットワーク"</button>
                    <button class="ghost" id="map-new-volume" on:click=move |_| cx.creating.set(Some(Kind::Store))>"＋ ボリューム"</button></div>
            </div>
        }
    })
}

/// 図の全体が横幅に入る倍率を測る。
pub(super) fn measure(fit: RwSignal<f64>) {
    let Some(doc) = web_sys::window().and_then(|w| w.document()) else { return };
    let (Some(area), Some(stage)) = (doc.get_element_by_id("map-scroll"), doc.get_element_by_id("map-stage")) else { return };
    let Some(w) = stage.get_attribute("data-w").and_then(|v| v.parse::<f64>().ok()).filter(|w| *w > 0.0) else { return };
    let k = (area.client_width() as f64 / w).clamp(0.3, 1.0);
    if fit.try_get_untracked().is_some_and(|old| (old - k).abs() > 0.001) {
        fit.set(k);
    }
}

//! 積み木の図の配置。どんな構成でも、積み木・板・保存先の場所と、線の通り道を決める（画面には触れない）。
//!
//! 座標は床の上の単位（積み木の底面が 3×3）。x は画面の右下、y は左下へ進む。
//! - 板＝ネットワーク。コンテナを共有する板は隣に並べ、共有するコンテナを継ぎ目に置く
//! - 継ぎ目に置けない参加先には、薄い札（`guest`）を置く
//! - 保存先は、最初に使うコンテナの手前に 1 つだけ置き、使うコンテナと線で結ぶ

use super::Data;
use std::cmp::Reverse;
use std::collections::{BTreeMap, BinaryHeap};

/// 積み木の底面の辺と、実行中の積み木の高さ。
pub const SIDE: f64 = 3.0;
pub const TALL: f64 = 2.4;
/// 保存先の半径。
pub const ROUND: f64 = 0.75;
/// 横の隙間、段の間隔（奥の段の線と、手前の段の札が重ならない距離）。
const GAP: f64 = 3.2;
const ROW: f64 = 11.5;
/// 保存先を並べる間隔。
const SLOT: f64 = 2.2;
/// 通り道を探すマスの大きさ。
const CELL: f64 = 0.5;

#[derive(Clone, PartialEq, Debug)]
pub struct Tray {
    pub net: String,
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub d: f64,
}
#[derive(Clone, PartialEq, Debug)]
pub struct Block {
    pub name: String,
    pub x: f64,
    pub y: f64,
    /// ほかの板に置いた「参加中」の札なら、その板のネットワーク
    pub guest: Option<String>,
}
#[derive(Clone, PartialEq, Debug)]
pub struct Shelf {
    pub id: String,
    /// 中心
    pub x: f64,
    pub y: f64,
}
#[derive(Clone, PartialEq, Debug)]
pub struct Path {
    pub from: String,
    pub to: String,
    /// 通信なら経由するネットワークとポート。保存先への線なら `None`
    pub via: Option<(String, String)>,
    pub ro: bool,
    pub points: Vec<(f64, f64)>,
}
#[derive(Clone, Default, PartialEq, Debug)]
pub struct Scene {
    pub trays: Vec<Tray>,
    pub blocks: Vec<Block>,
    pub stores: Vec<Shelf>,
    pub paths: Vec<Path>,
}

/// 1 つのタブに出す組。
#[derive(Clone, Default, PartialEq, Debug)]
pub struct Group {
    /// 空なら、どのネットワークにも参加していないコンテナの組
    pub nets: Vec<String>,
    pub containers: Vec<String>,
}

/// コンテナを共有してつながるネットワークを 1 つの組にまとめる。
/// 並びはネットワークの一覧の順で、参加先の無いコンテナの組を最後に置く。
pub fn groups(d: &Data) -> Vec<Group> {
    let mut out: Vec<Group> = vec![];
    let mut alone = Group::default();
    for c in &d.containers {
        if c.nets.is_empty() {
            alone.containers.push(c.name.clone());
            continue;
        }
        let (joined, mut rest): (Vec<_>, Vec<_>) = out.into_iter().partition(|g| g.nets.iter().any(|n| c.nets.contains(n)));
        let mut g = Group::default();
        for j in joined {
            g.nets.extend(j.nets);
            g.containers.extend(j.containers);
        }
        for n in &c.nets {
            if !g.nets.contains(n) {
                g.nets.push(n.clone());
            }
        }
        g.containers.push(c.name.clone());
        rest.push(g);
        out = rest;
    }
    let order = |n: &String| (d.networks.iter().position(|x| x.id == *n).unwrap_or(usize::MAX), n.clone());
    for g in &mut out {
        g.nets.sort_by_key(order);
    }
    out.sort_by_key(|g| order(&g.nets[0]));
    if !alone.containers.is_empty() {
        out.push(alone);
    }
    out
}

/// 接続される側ほど大きい。左から右へ通信が流れるように並べるのに使う。
fn levels(d: &Data) -> BTreeMap<&str, usize> {
    let mut lv: BTreeMap<&str, usize> = d.containers.iter().map(|c| (c.name.as_str(), 0)).collect();
    // 互いに接続し合うと終わらないため、回数を限る
    for _ in 0..d.containers.len().min(6) {
        for c in &d.containers {
            for l in &c.links {
                let next = lv[c.name.as_str()] + 1;
                if l.to != c.name && next <= 6 {
                    if let Some(v) = lv.get_mut(l.to.as_str()) {
                        *v = (*v).max(next);
                    }
                }
            }
        }
    }
    lv
}

pub fn layout(d: &Data) -> Scene {
    let lv = levels(d);
    let mut order: Vec<usize> = (0..d.containers.len()).collect();
    order.sort_by_key(|&i| (lv[d.containers[i].name.as_str()], i));
    let joined = |i: usize, net: &str| d.containers[i].nets.iter().any(|n| n == net);

    // 使っているネットワークを、通信の上流から並べる
    let mut nets: Vec<String> = vec![];
    for &i in &order {
        for n in &d.containers[i].nets {
            if !nets.contains(n) {
                nets.push(n.clone());
            }
        }
    }
    let mean = |net: &String| {
        let v: Vec<usize> = order.iter().filter(|&&i| joined(i, net)).map(|&i| lv[d.containers[i].name.as_str()]).collect();
        v.iter().sum::<usize>() * 100 / v.len().max(1)
    };
    nets.sort_by_key(mean);

    // 保存先は、最初に使うコンテナが持つ
    let mut owned: Vec<Vec<String>> = vec![vec![]; d.containers.len()];
    let mut seen: Vec<&str> = vec![];
    for &i in &order {
        for m in &d.containers[i].mounts {
            if !m.src.is_empty() && !seen.contains(&m.src.as_str()) {
                seen.push(&m.src);
                owned[i].push(m.src.clone());
            }
        }
    }

    let mut s = Scene::default();
    let mut placed = vec![false; d.containers.len()];
    let mut top = 0.0;
    let put = |s: &mut Scene, i: usize, x: f64, y: f64| {
        s.blocks.push(Block { name: d.containers[i].name.clone(), x, y, guest: None });
        for (k, id) in owned[i].iter().enumerate() {
            s.stores.push(Shelf { id: id.clone(), x: x + 1.7 + SLOT * k as f64, y: y + SIDE + 1.6 });
        }
    };
    let width = |i: usize| SIDE.max(SLOT * owned[i].len() as f64);

    while !nets.is_empty() {
        // コンテナを共有するネットワークを、隣り合うようにつなぐ
        let mut chain = vec![nets.remove(0)];
        let mut seams: Vec<Vec<usize>> = vec![];
        let mut taken = placed.clone();
        loop {
            let last = chain[chain.len() - 1].clone();
            let shared =
                |n: &String| -> Vec<usize> { order.iter().copied().filter(|&i| !taken[i] && joined(i, &last) && joined(i, n)).collect() };
            let best = (0..nets.len()).max_by_key(|&k| (shared(&nets[k]).len(), Reverse(k)));
            let Some((k, both)) = best.map(|k| (k, shared(&nets[k]))).filter(|(_, b)| !b.is_empty()) else { break };
            both.iter().for_each(|&i| taken[i] = true);
            seams.push(both);
            chain.push(nets.remove(k));
        }
        for i in seams.iter().flatten() {
            placed[*i] = true;
        }

        let (mut x, mut depth) = (0.0, 0.0f64);
        for (k, net) in chain.iter().enumerate() {
            let left = k.checked_sub(1).map(|p| &seams[p]);
            let right = seams.get(k);
            let seamed = |i: usize| left.is_some_and(|v| v.contains(&i)) || right.is_some_and(|v| v.contains(&i));
            let inside: Vec<usize> = order.iter().copied().filter(|&i| joined(i, net) && !seamed(i)).collect();
            let start = x;
            let mut cur = match left {
                Some(v) => x - SIDE / 2.0 + v.iter().map(|&i| width(i)).fold(SIDE, f64::max) + GAP,
                None => x + 1.2,
            };
            let rows = if inside.len() <= 3 { 1 } else { (inside.len() as f64 / 2.0).sqrt().ceil() as usize };
            let mut has_store = left.into_iter().chain(right).flatten().any(|&i| !owned[i].is_empty());
            for col in inside.chunks(rows) {
                let mut w = SIDE;
                for (r, &i) in col.iter().enumerate() {
                    let y = top + 1.4 + ROW * r as f64;
                    if placed[i] {
                        s.blocks.push(Block { name: d.containers[i].name.clone(), x: cur, y, guest: Some(net.clone()) });
                    } else {
                        placed[i] = true;
                        put(&mut s, i, cur, y);
                        w = w.max(width(i));
                        has_store |= !owned[i].is_empty();
                    }
                }
                cur += w + GAP;
            }
            // ネットワーク名が板に収まる幅を確保する
            let label = start + 1.4 + 0.62 * net.chars().take(24).count() as f64;
            let end = match right {
                Some(v) => {
                    let seam = (cur + SIDE / 2.0).max(label);
                    for (r, &i) in v.iter().enumerate() {
                        put(&mut s, i, seam - SIDE / 2.0, top + 1.4 + ROW * r as f64);
                    }
                    seam
                }
                None => (cur - GAP + 1.6).max(label),
            };
            let lines = rows.max(left.map_or(0, Vec::len)).max(right.map_or(0, Vec::len));
            let dd = 1.4 + ROW * (lines - 1) as f64 + SIDE + if has_store { 5.0 } else { 3.8 };
            s.trays.push(Tray { net: net.clone(), x: start, y: top, w: end - start, d: dd });
            depth = depth.max(dd);
            x = end;
        }
        top += depth + 2.8;
    }
    // どのネットワークにも参加していないコンテナは、板の無い場所に並べる
    let mut x = 1.2;
    for &i in &order {
        if !placed[i] {
            put(&mut s, i, x, top + 1.4);
            x += width(i) + GAP;
        }
    }
    route(d, &mut s);
    s
}

/// 通り道を探す床。
struct Floor {
    x: f64,
    y: f64,
    w: usize,
    h: usize,
    /// 積み木・保存先の底面（1 からの番号。0 は空き）
    owner: Vec<usize>,
    /// 積み木の陰になって見えない場所
    hidden: Vec<bool>,
    tray: Vec<bool>,
    /// 通した線（1 からの組の番号）
    used: Vec<usize>,
}

impl Floor {
    fn center(&self, c: usize) -> (f64, f64) {
        (self.x + ((c % self.w) as f64 + 0.5) * CELL, self.y + ((c / self.w) as f64 + 0.5) * CELL)
    }

    /// `from` から `to` の底面までの通り道。曲がり角・陰・ほかの組の線を避ける。
    fn path(&mut self, from: usize, to: usize, group: usize) -> Option<Vec<(f64, f64)>> {
        let n = self.w * self.h;
        let mid = |id: usize| {
            let v: Vec<_> = (0..n).filter(|&c| self.owner[c] == id).map(|c| self.center(c)).collect();
            let k = v.len().max(1) as f64;
            (v.iter().map(|p| p.0).sum::<f64>() / k, v.iter().map(|p| p.1).sum::<f64>() / k)
        };
        let (a, b) = (mid(from), mid(to));
        // 状態は（マス, 向き）。向き 4 は出発点
        let mut best = vec![i32::MAX; n * 5];
        let mut prev = vec![usize::MAX; n * 5];
        let mut heap = BinaryHeap::new();
        for c in (0..n).filter(|&c| self.owner[c] == from) {
            best[c * 5 + 4] = 0;
            heap.push(Reverse((0, c * 5 + 4)));
        }
        let goal = loop {
            let Reverse((cost, at)) = heap.pop()?;
            let (c, dir) = (at / 5, at % 5);
            if cost > best[at] {
                continue;
            }
            if self.owner[c] == to {
                break at;
            }
            let (cx, cy) = (c % self.w, c / self.w);
            for (nd, (dx, dy)) in [(1i32, 0i32), (0, 1), (-1, 0), (0, -1)].into_iter().enumerate() {
                let (nx, ny) = (cx as i32 + dx, cy as i32 + dy);
                if nx < 0 || ny < 0 || nx >= self.w as i32 || ny >= self.h as i32 {
                    continue;
                }
                let next = ny as usize * self.w + nx as usize;
                let o = self.owner[next];
                if o == from || (o != 0 && o != to) {
                    continue;
                }
                // 面の中央から出入りする
                let off = |p: (f64, f64), q: (f64, f64)| ((if dx != 0 { q.1 - p.1 } else { q.0 - p.0 }).abs() * 8.0) as i32;
                let mut step = 10;
                if dir == 4 {
                    step += off(a, self.center(c));
                } else if dir != nd {
                    step += 12;
                }
                if o == to {
                    step += off(b, self.center(next));
                } else {
                    step += if self.hidden[next] { 40 } else { 0 } + if self.tray[next] { 0 } else { 15 };
                    step += match self.used[next] {
                        0 => 0,
                        g if g == group => -4,
                        _ => 40,
                    };
                }
                let to_state = next * 5 + nd;
                if cost + step < best[to_state] {
                    best[to_state] = cost + step;
                    prev[to_state] = at;
                    heap.push(Reverse((cost + step, to_state)));
                }
            }
        };
        let mut cells = vec![goal / 5];
        let mut at = goal;
        while prev[at] != usize::MAX {
            at = prev[at];
            cells.push(at / 5);
        }
        cells.reverse();
        for &c in &cells {
            if self.owner[c] == 0 {
                self.used[c] = group;
            }
        }
        let mut pts: Vec<(f64, f64)> = cells.iter().map(|&c| self.center(c)).collect();
        // 両端を面の上に合わせ、まっすぐな部分をまとめる
        let half = |p: (f64, f64), q: (f64, f64)| ((p.0 + q.0) / 2.0, (p.1 + q.1) / 2.0);
        let k = pts.len();
        let (first, last) = (half(pts[0], pts[1]), half(pts[k - 2], pts[k - 1]));
        pts[0] = first;
        pts[k - 1] = last;
        let mut out: Vec<(f64, f64)> = vec![];
        for p in pts {
            if out.last() == Some(&p) {
                continue;
            }
            if let [.., q, r] = out[..] {
                if (q.0 == r.0 && r.0 == p.0) || (q.1 == r.1 && r.1 == p.1) {
                    out.pop();
                }
            }
            out.push(p);
        }
        Some(out)
    }
}

fn route(d: &Data, s: &mut Scene) {
    let far = |f: fn(&(f64, f64)) -> f64| {
        let trays = s.trays.iter().map(|t| (t.x + t.w, t.y + t.d));
        let blocks = s.blocks.iter().map(|b| (b.x + SIDE, b.y + SIDE + 2.0));
        trays.chain(blocks).chain(s.stores.iter().map(|t| (t.x + 1.0, t.y + 1.0))).map(|p| f(&p)).fold(0.0, f64::max)
    };
    let (w, h) = (((far(|p| p.0) + 3.0) / CELL).ceil() as usize, ((far(|p| p.1) + 3.0) / CELL).ceil() as usize);
    let n = w * h;
    let mut f = Floor { x: -1.5, y: -1.5, w, h, owner: vec![0; n], hidden: vec![false; n], tray: vec![false; n], used: vec![0; n] };
    for c in 0..n {
        let (x, y) = f.center(c);
        let on = |b: &Block, t: f64| x + t > b.x && x + t < b.x + SIDE && y + t > b.y && y + t < b.y + SIDE;
        f.tray[c] = s.trays.iter().any(|t| x > t.x && x < t.x + t.w && y > t.y && y < t.y + t.d);
        let log = |t: &Shelf| [0.45, 0.9].iter().any(|z| (t.x - x - z).abs() < ROUND && (t.y - y - z).abs() < ROUND);
        f.hidden[c] =
            s.blocks.iter().any(|b| b.guest.is_none() && (1..=4).any(|k| on(b, k as f64 * TALL / 4.0))) || s.stores.iter().any(log);
        f.owner[c] = match s.blocks.iter().position(|b| on(b, 0.0)) {
            Some(i) => i + 1,
            None => s.stores.iter().position(|t| (t.x - x).abs() < ROUND && (t.y - y).abs() < ROUND).map_or(0, |i| s.blocks.len() + i + 1),
        };
    }
    let block = |name: &str, net: Option<&str>| {
        let guest = net.and_then(|n| s.blocks.iter().position(|b| b.name == name && b.guest.as_deref() == Some(n)));
        guest.or_else(|| s.blocks.iter().position(|b| b.name == name && b.guest.is_none())).map(|i| i + 1)
    };
    let mut paths = vec![];
    // 保存先への短い線を先に引き、通信はそれを避ける
    for c in &d.containers {
        for (k, m) in c.mounts.iter().enumerate() {
            if c.mounts[..k].iter().any(|x| x.src == m.src) {
                continue;
            }
            let Some(to) = s.stores.iter().position(|t| t.id == m.src).map(|i| s.blocks.len() + i + 1) else { continue };
            let Some(from) = block(&c.name, None) else { continue };
            if let Some(points) = f.path(from, to, 1000 + to) {
                paths.push(Path { from: c.name.clone(), to: m.src.clone(), via: None, ro: m.ro, points });
            }
        }
    }
    let mut groups: Vec<(&str, &str)> = vec![];
    for c in &d.containers {
        for l in &c.links {
            let Ok(net) = d.reach(c, l) else { continue };
            let (Some(from), Some(to)) = (block(&c.name, Some(&net)), block(&l.to, Some(&net))) else { continue };
            let key = (l.to.as_str(), l.port.as_str());
            let g = groups.iter().position(|x| *x == key).unwrap_or_else(|| {
                groups.push(key);
                groups.len() - 1
            });
            if from == to {
                continue;
            }
            if let Some(points) = f.path(from, to, g + 1) {
                paths.push(Path { from: c.name.clone(), to: l.to.clone(), via: Some((net, l.port.clone())), ro: false, points });
            }
        }
    }
    s.paths = paths;
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn check(d: &Data) -> Scene {
        let s = layout(d);
        for c in &d.containers {
            assert_eq!(s.blocks.iter().filter(|b| b.name == c.name && b.guest.is_none()).count(), 1, "{} は 1 個だけ", c.name);
            // 参加先のどの板にも、本体か札が載っている
            for n in &c.nets {
                let t = s.trays.iter().find(|t| t.net == *n).unwrap();
                let on = |b: &&Block| b.x < t.x + t.w && b.x + SIDE > t.x && b.y >= t.y && b.y + SIDE <= t.y + t.d;
                assert!(s.blocks.iter().filter(|b| b.name == c.name).any(|b| on(&b)), "{} が {n} に載っていない", c.name);
            }
        }
        for (i, a) in s.blocks.iter().enumerate() {
            assert!(!s.blocks[..i].iter().any(|b| (a.x - b.x).abs() < SIDE && (a.y - b.y).abs() < SIDE), "積み木が重なる");
        }
        s
    }

    #[test]
    fn shared_container_sits_on_the_seam() {
        let d: Data = serde_json::from_value(json!({ "containers": [
            { "name": "db", "running": true, "nets": ["back"], "mounts": [{ "src": "data", "dst": "/d", "ro": false }] },
            { "name": "api", "running": true, "nets": ["back", "front"], "links": [{ "to": "db", "port": 5432, "by": "" }],
              "mounts": [{ "src": "up", "dst": "/u", "ro": false }] },
            { "name": "web", "running": true, "nets": ["front"], "links": [{ "to": "api", "port": 3000, "by": "" }] },
            { "name": "worker", "running": true, "nets": ["back"], "links": [{ "to": "db", "port": 5432, "by": "" }],
              "mounts": [{ "src": "up", "dst": "/u", "ro": true }] },
            { "name": "alone" },
        ]}))
        .unwrap();
        let s = check(&d);
        assert!(s.blocks.iter().all(|b| b.guest.is_none()));
        assert_eq!(s.trays.iter().map(|t| t.net.as_str()).collect::<Vec<_>>(), ["front", "back"]);
        assert_eq!(s.stores.len(), 2);
        assert_eq!(s.paths.iter().filter(|p| p.via.is_some()).count(), 3);
        assert_eq!(s.paths.iter().filter(|p| p.to == "up").count(), 2, "共有の保存先は 1 つで、両方と結ぶ");
    }

    #[test]
    fn networks_sharing_a_container_are_one_group() {
        let d: Data = serde_json::from_value(json!({
            "networks": (["bridge", "a", "b", "c"].map(|n| json!({ "id": n, "note": "" }))),
            "containers": [
                { "name": "alone" },
                { "name": "x", "nets": ["c"] },
                { "name": "y", "nets": ["a"] },
                { "name": "z", "nets": ["bridge"] },
                { "name": "ab", "nets": ["b", "a"] },
                { "name": "bc", "nets": ["b", "c"] },
            ],
        }))
        .unwrap();
        let g = groups(&d);
        assert_eq!(g.iter().map(|g| g.nets.join(",")).collect::<Vec<_>>(), ["bridge", "a,b,c", ""], "間接的につながるものも 1 つにする");
        assert_eq!(g.iter().map(|g| g.containers.len()).collect::<Vec<_>>(), [1, 4, 1]);
        assert!(groups(&Data::default()).is_empty());
    }

    #[test]
    fn many_containers_in_many_networks() {
        let name = |i: usize| format!("c{i}");
        let containers: Vec<_> = (0..40)
            .map(|i| {
                let nets: Vec<String> = (0..6).filter(|n| (i + n) % 5 == 0 || i % 6 == *n).map(|n| format!("n{n}")).collect();
                json!({ "name": name(i), "running": true, "nets": nets, "links": [{ "to": name((i * 7 + 3) % 40), "port": 80, "by": "" }],
                    "mounts": [{ "src": format!("v{}", i % 9), "dst": "/d", "ro": false }] })
            })
            .collect();
        let d: Data = serde_json::from_value(json!({ "containers": containers })).unwrap();
        let s = check(&d);
        assert_eq!(s.stores.len(), 9);
        assert!(layout(&Data::default()).blocks.is_empty());
    }
}

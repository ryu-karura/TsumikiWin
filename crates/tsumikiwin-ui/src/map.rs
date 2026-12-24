//! 接続図：コンテナとイメージ・ネットワーク・保存先・通信のつながりと、設定の変更。
//!
//! - 見せ方は 2 つ：立体の積み木（`blocks`、既定）と、カードを線で結ぶ線の図（この中の `nodes`・`frames`・`draw_wires`。見本は `design/mockup/map.js`）
//! - 図のデータは `GET /map`。環境変数は名前だけが届く（値は届かない）
//! - 編集中の内容は `edit` に持ち、図にはすぐ反映する。入力欄は `form` が増えたときだけ作り直す（入力中にフォーカスを失わないため）
//! - 線の図の線は、描画の後に要素の位置を測って SVG で描く（`draw_wires`）

mod blocks;
mod layout;

use crate::api::call;
use crate::console::{load_flag, save_flag};
use crate::pages::{confirm, every, notify, ExportDialog, LogsDialog, Notice, NoticeBar, RunDialog};
use crate::ports::{port_link, BrowserPorts, Published};
use crate::secrets::{secret_name, SECRET_DIR};
use leptos::prelude::*;
use leptos::task::spawn_local;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;
use wasm_bindgen::JsCast;
use web_sys::Element;

#[derive(Clone, Default, PartialEq, Deserialize)]
struct Port {
    host: String,
    to: String,
}
#[derive(Clone, Default, PartialEq, Deserialize)]
struct Mount {
    src: String,
    dst: String,
    ro: bool,
}
/// `port` は入力途中の文字も持つため文字列。`by` は推定の元の環境変数名（空なら利用者の登録）。
#[derive(Clone, Default, PartialEq)]
struct Link {
    to: String,
    port: String,
    by: String,
}
/// `value` が `None` なら今の値のまま。
#[derive(Clone, Default, PartialEq, Deserialize)]
struct Env {
    name: String,
    #[serde(default)]
    value: Option<String>,
    /// 追加した行（値が要る）
    #[serde(skip)]
    new: bool,
}
#[derive(Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
struct Ct {
    id: String,
    name: String,
    image: String,
    running: bool,
    state: String,
    editable: bool,
    nets: Vec<String>,
    listen: Vec<String>,
    ports: Vec<Port>,
    mounts: Vec<Mount>,
    #[serde(deserialize_with = "links")]
    links: Vec<Link>,
    env: Vec<Env>,
    cpu: String,
    mem: String,
    restart: String,
    command: Vec<String>,
    lost: Vec<String>,
    #[serde(skip)]
    auto: bool,
}
/// イメージ・ネットワーク・保存先。
#[derive(Clone, Default, PartialEq, Deserialize)]
struct Item {
    id: String,
    note: String,
}
#[derive(Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
struct Data {
    containers: Vec<Ct>,
    images: Vec<Item>,
    networks: Vec<Item>,
    volumes: Vec<Item>,
}

fn links<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<Link>, D::Error> {
    let text = |v: &Value| v.as_str().unwrap_or("").to_string();
    Ok(Vec::<Value>::deserialize(d)?.iter().map(|v| Link { to: text(&v["to"]), port: v["port"].to_string(), by: text(&v["by"]) }).collect())
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Kind {
    Container,
    Image,
    Net,
    Store,
}
type Key = (Kind, String);

/// 要素の `data-key`。
fn attr(k: Kind, id: &str) -> String {
    let p = match k {
        Kind::Container => "ct",
        Kind::Image => "image",
        Kind::Net => "net",
        Kind::Store => "store",
    };
    format!("{p}|{id}")
}

/// ボリューム名ではなく、この PC のフォルダか。
fn is_folder(id: &str) -> bool {
    id.contains(['/', '\\'])
}
fn store_icon(id: &str) -> &'static str {
    if secret_name(id).is_some() {
        "⚿"
    } else if is_folder(id) {
        "▭"
    } else {
        "▤"
    }
}
/// 長い ID（名前の無いボリュームやイメージ）を短くする。
fn short(id: &str) -> String {
    if let Some(n) = secret_name(id) {
        return format!("シークレット {n}");
    }
    let hex = id.strip_prefix("sha256:").unwrap_or(id);
    if hex.len() >= 40 && hex.chars().all(|c| c.is_ascii_hexdigit()) {
        format!("{}…", &hex[..12])
    } else {
        id.to_string()
    }
}

impl Data {
    fn get(&self, name: &str) -> Option<&Ct> {
        self.containers.iter().find(|c| c.name == name)
    }
    fn users(&self, k: Kind, id: &str) -> Vec<&Ct> {
        let uses = |c: &&Ct| match k {
            Kind::Container => c.name == id,
            Kind::Image => c.image == id,
            Kind::Net => c.nets.iter().any(|n| n == id),
            Kind::Store => c.mounts.iter().any(|m| m.src == id),
        };
        self.containers.iter().filter(uses).collect()
    }
    /// 一覧に、コンテナが使っているのに一覧に無いもの（取得済みでないイメージ、PC のフォルダなど）を足す。
    fn items(&self, k: Kind) -> Vec<Item> {
        let mut out = match k {
            Kind::Image => self.images.clone(),
            Kind::Net => self.networks.clone(),
            Kind::Store => self.volumes.clone(),
            Kind::Container => vec![],
        };
        for c in &self.containers {
            let used: Vec<&String> = match k {
                Kind::Image => vec![&c.image],
                Kind::Net => c.nets.iter().collect(),
                Kind::Store => c.mounts.iter().map(|m| &m.src).collect(),
                Kind::Container => vec![],
            };
            for u in used {
                if !u.is_empty() && !out.iter().any(|i| i.id == *u) {
                    out.push(Item { id: u.clone(), note: String::new() });
                }
            }
        }
        out
    }
    /// 通信が届くか。`Ok` は経由するネットワーク、`Err` は届かない理由。
    fn reach(&self, c: &Ct, l: &Link) -> Result<String, String> {
        let t = self.get(&l.to).ok_or("相手のコンテナが無い")?;
        let net = c.nets.iter().find(|n| t.nets.contains(n)).ok_or("同じネットワークにいない")?;
        if !t.running {
            return Err("相手が停止中".into());
        }
        Ok(net.clone())
    }
    fn incoming(&self, name: &str) -> Vec<(&Ct, &Link)> {
        self.containers.iter().flat_map(|c| c.links.iter().filter(|l| l.to == name).map(move |l| (c, l))).collect()
    }
    /// 選んだものとつながっている要素。
    fn related(&self, sel: &Key) -> BTreeSet<String> {
        let mut out = BTreeSet::from([attr(sel.0, &sel.1)]);
        if sel.0 != Kind::Container {
            out.extend(self.users(sel.0, &sel.1).iter().map(|c| attr(Kind::Container, &c.name)));
        } else if let Some(c) = self.get(&sel.1) {
            out.insert(attr(Kind::Image, &c.image));
            out.extend(c.nets.iter().map(|n| attr(Kind::Net, n)));
            out.extend(c.mounts.iter().map(|m| attr(Kind::Store, &m.src)));
            out.extend(c.links.iter().map(|l| attr(Kind::Container, &l.to)));
            out.extend(self.incoming(&c.name).iter().map(|(s, _)| attr(Kind::Container, &s.name)));
        }
        out
    }
}

/// 待ち受けポートの一覧。通信先になっているのに一覧に無いポートも足す。
fn sockets(d: &Data, c: &Ct) -> Vec<String> {
    let mut v = c.listen.clone();
    for (_, l) in d.incoming(&c.name) {
        if !l.port.is_empty() && !v.contains(&l.port) {
            v.push(l.port.clone());
        }
    }
    v
}

// ---------- 変更点 ----------

struct Change {
    name: &'static str,
    from: String,
    to: String,
    /// コンテナを作り直さずに反映できる
    now: bool,
}

fn changes(a: &Ct, b: &Ct) -> Vec<Change> {
    let join = |v: Vec<String>| v.join("、");
    let sorted = |v: &[String]| join(v.iter().cloned().collect::<BTreeSet<_>>().into_iter().collect());
    let links = |c: &Ct| join(c.links.iter().map(|l| format!("{}:{}", l.to, l.port)).collect());
    let ports = |c: &Ct| join(c.ports.iter().map(|p| format!("{} → {}", p.host, p.to)).collect());
    let mounts = |c: &Ct| {
        join(c.mounts.iter().map(|m| format!("{} → {}{}", short(&m.src), m.dst, if m.ro { "（読取専用）" } else { "" })).collect())
    };
    let env = |c: &Ct| join(c.env.iter().map(|e| format!("{}{}", e.name, if e.value.is_some() { "（値を変更）" } else { "" })).collect());
    let auto = |c: &Ct| if c.auto { "自動" } else { "手動" }.to_string();
    let rows = [
        ("ネットワーク", sorted(&a.nets), sorted(&b.nets), true),
        ("自動起動", auto(a), auto(b), true),
        ("接続先の表示", links(a), links(b), true),
        ("イメージ", a.image.clone(), b.image.clone(), false),
        ("公開ポート", ports(a), ports(b), false),
        ("保存先", mounts(a), mounts(b), false),
        ("環境変数", env(a), env(b), false),
        ("CPU", a.cpu.clone(), b.cpu.clone(), false),
        ("メモリ", a.mem.clone(), b.mem.clone(), false),
        ("再起動", a.restart.clone(), b.restart.clone(), false),
        ("起動コマンド", a.command.join(" "), b.command.join(" "), false),
    ];
    let shown = |s: String| if s.is_empty() { "なし".to_string() } else { s };
    let differs = |name: &str, f: &str, t: &str| f != t || (name == "起動コマンド" && a.command != b.command);
    rows.into_iter()
        .filter(|(n, f, t, _)| differs(n, f, t))
        .map(|(name, f, t, now)| Change { name, from: shown(f), to: shown(t), now })
        .collect()
}

fn valid_port(s: &str) -> bool {
    s.parse::<u16>().is_ok_and(|p| p > 0)
}

/// 反映できない入力。
fn problems(d: &Data, a: &Ct, c: &Ct) -> Vec<String> {
    let mut out = BTreeSet::new();
    // PC 側は `IP:ポート` も可。コンテナ側は `/udp` を付けられる
    let host_port = |h: &str| h.rsplit(':').next().unwrap_or("").to_string();
    let proto = |p: &Port| if p.to.ends_with("/udp") { "udp" } else { "tcp" };
    for (i, p) in c.ports.iter().enumerate() {
        let to = p.to.strip_suffix("/udp").or_else(|| p.to.strip_suffix("/tcp")).unwrap_or(&p.to);
        if !valid_port(&host_port(&p.host)) || !valid_port(to) {
            out.insert("公開ポートは 1〜65535 の数字で入力してください".to_string());
            continue;
        }
        let same = |x: &Port| host_port(&x.host) == host_port(&p.host) && proto(x) == proto(p);
        if c.ports.iter().take(i).any(|x| x == p) {
            out.insert(format!("PC のポート {} が重複しています", p.host));
        }
        // 前から同じ設定のものは指摘しない（停止中のコンテナ同士などで重なっていることがある）
        if !a.ports.contains(p) {
            if let Some(o) = d.containers.iter().find(|o| o.name != c.name && o.ports.iter().any(same)) {
                out.insert(format!("PC のポート {} は {} が使っています", p.host, o.name));
            }
        }
    }
    if c.mounts != a.mounts {
        if c.mounts.iter().any(|m| !m.dst.starts_with('/') || m.dst.contains(':')) {
            out.insert("保存先のコンテナ内のパスは / から始めてください（: は使えません）".into());
        }
        for (m, n) in c.mounts.iter().filter_map(|m| Some((m, secret_name(&m.src)?))) {
            if !m.ro || m.dst != format!("{SECRET_DIR}/{n}") {
                out.insert(format!("シークレット {n} は、コンテナ内のパスを {SECRET_DIR}/{n} とし、読取専用にしてください"));
            }
        }
        if c.mounts.iter().any(|m| m.src.is_empty()) {
            out.insert("保存先のボリュームか PC のフォルダを入力してください".into());
        }
    }
    if c.links.iter().any(|l| l.to.is_empty() || !valid_port(&l.port)) {
        out.insert("接続先はコンテナと、1〜65535 のポートを入力してください".into());
    }
    if c.env.iter().any(|e| e.name.trim().is_empty() || e.name.contains('=')) {
        out.insert("環境変数の名前を入力してください（= は使えません）".into());
    }
    if c.env.iter().enumerate().any(|(i, e)| c.env.iter().take(i).any(|x| x.name == e.name)) {
        out.insert("環境変数の名前が重複しています".into());
    }
    if let Some(e) = c.env.iter().find(|e| e.new && e.value.is_none() && !a.env.iter().any(|x| x.name == e.name)) {
        out.insert(format!("環境変数 {} の値を入力してください", e.name));
    }
    out.into_iter().collect()
}

/// `POST /containers/{id}/configure` の本体。変えた項目だけを送る。送るものが無ければ `None`。
fn configure_body(a: &Ct, b: &Ct) -> Option<Value> {
    let mut body = json!({});
    let ch = changes(a, b);
    let has = |n: &str| ch.iter().any(|c| c.name == n);
    if has("ネットワーク") {
        body["networks"] = json!(b.nets);
    }
    if ch.iter().any(|c| !c.now) {
        let mut p = json!({});
        if has("イメージ") {
            p["image"] = json!(b.image);
        }
        if has("公開ポート") {
            p["ports"] = b.ports.iter().map(|x| format!("{}:{}", x.host, x.to)).collect();
        }
        if has("保存先") {
            p["volumes"] = b.mounts.iter().map(|m| format!("{}:{}{}", m.src, m.dst, if m.ro { ":ro" } else { "" })).collect();
        }
        if has("環境変数") {
            p["env"] = b.env.iter().map(|e| json!({ "name": e.name, "value": e.value })).collect();
        }
        for (name, key, v) in [("CPU", "cpus", &b.cpu), ("メモリ", "memory", &b.mem), ("再起動", "restart", &b.restart)] {
            if has(name) {
                p[key] = json!(v.trim());
            }
        }
        if has("起動コマンド") {
            p["command"] = json!(b.command);
        }
        body["patch"] = p;
    }
    body.as_object().is_some_and(|o| !o.is_empty()).then_some(body)
}

/// 反映のときに行うこと（確認画面に出す）。
fn steps(a: &Ct, b: &Ct) -> Vec<String> {
    let ch = changes(a, b);
    let mut out = vec![];
    if ch.iter().any(|c| !c.now) {
        out.push("新しい設定とイメージを確かめる".to_string());
        out.push(format!("コンテナ {} を{}削除する", a.name, if a.running { "停止して" } else { "" }));
        out.push(format!("新しい設定で {} を作成する", a.name));
        if !b.nets.is_empty() {
            out.push(format!("ネットワーク {} に接続する", b.nets.join("、")));
        }
        if a.running {
            out.push(format!("{} を起動する", a.name));
        }
    } else {
        out.extend(b.nets.iter().filter(|n| !a.nets.contains(n)).map(|n| format!("ネットワーク {n} に接続する")));
        out.extend(a.nets.iter().filter(|n| !b.nets.contains(n)).map(|n| format!("ネットワーク {n} から切断する")));
    }
    if ch.iter().any(|c| matches!(c.name, "自動起動" | "接続先の表示")) {
        out.push("TsumikiWin の設定を保存する".into());
    }
    out
}

// ---------- 線 ----------

struct Rect {
    l: f64,
    r: f64,
    t: f64,
    h: f64,
}
impl Rect {
    fn mid(&self) -> f64 {
        self.t + self.h / 2.0
    }
}

fn elements(root: &Element, selector: &str) -> Vec<Element> {
    let Ok(list) = root.query_selector_all(selector) else { return vec![] };
    (0..list.length()).filter_map(|i| list.item(i)?.dyn_into().ok()).collect()
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// 図の要素の位置を測り、線を描く。`d` は図に出しているコンテナだけのデータ。
fn draw_wires(d: &Data, sel: Option<&Key>) {
    let Some(doc) = web_sys::window().and_then(|w| w.document()) else { return };
    let (Some(map), Some(svg)) = (doc.get_element_by_id("map-canvas"), doc.get_element_by_id("map-wires")) else { return };
    let base = map.get_bounding_client_rect();
    let at = |e: &Element| {
        let r = e.get_bounding_client_rect();
        Rect { l: r.left() - base.left(), r: r.right() - base.left(), t: r.top() - base.top(), h: r.height() }
    };
    let find = |root: &Element, selector: &str, key: &str| {
        elements(root, selector).into_iter().find(|e| e.get_attribute("data-key").as_deref() == Some(key))
    };
    let selected = sel.map(|(k, id)| attr(*k, id));
    let mark = |keys: &[&str]| match &selected {
        None => "",
        Some(s) if keys.contains(&s.as_str()) => " hot",
        Some(_) => " dim",
    };
    let mut out = String::new();
    // bend まで曲線、そこから先は水平（枠の見出しやポート番号に重ねない）
    let curve = |x1: f64, y1: f64, x2: f64, y2: f64, bend: f64, class: &str, dash: bool, mark: &str| {
        let m = (x1 + bend) / 2.0;
        let dash = if dash { " stroke-dasharray=\"5 4\"" } else { "" };
        format!(
            "<g class=\"{class}{mark}\"><path d=\"M{x1} {y1}C{m} {y1} {m} {y2} {bend} {y2}H{x2}\"{dash}/>\
             <circle cx=\"{x1}\" cy=\"{y1}\" r=\"3.5\"/><circle cx=\"{x2}\" cy=\"{y2}\" r=\"3.5\"/></g>"
        )
    };
    for c in &d.containers {
        let key = attr(Kind::Container, &c.name);
        let Some(card) = find(&map, ".mcard", &key) else { continue };
        let a = at(&card);
        let ikey = attr(Kind::Image, &c.image);
        if let Some(i) = find(&map, ".mnode", &ikey) {
            let i = at(&i);
            let bend = card.closest(".mnet").ok().flatten().map_or(a.l, |f| at(&f).l);
            out += &curve(i.r, i.mid(), a.l, a.mid(), bend, "image", false, mark(&[&key, &ikey]));
        }
        for (m, e) in c.mounts.iter().zip(elements(&card, ".mmount")) {
            let skey = attr(Kind::Store, &m.src);
            if let Some(s) = find(&map, ".mnode", &skey) {
                let s = at(&s);
                out += &curve(a.r, at(&e).mid(), s.l, s.mid(), s.l, "store", m.ro, mark(&[&key, &skey]));
            }
        }
    }
    // 通信：枠の左の余白に、相手の待ち受けポートへ向かう矢印を描く。線は相手とポートごとに 1 列にまとめる
    let related = sel.map(|s| d.related(s));
    for frame in elements(&map, ".mnet[data-net]") {
        let net = frame.get_attribute("data-net").unwrap_or_default();
        let spot = |name: &str| find(&frame, "[data-key]", &attr(Kind::Container, name));
        let socket = |name: &str, i: usize| {
            let e = spot(name)?;
            let r = at(&e);
            Some((r.l, if e.class_list().contains("mcard") { r.t + 15.0 + i as f64 * 21.0 } else { r.mid() }))
        };
        let mut groups: BTreeMap<(String, String), Vec<String>> = BTreeMap::new();
        for c in &d.containers {
            for l in c.links.iter().filter(|l| d.reach(c, l).as_ref() == Ok(&net)) {
                groups.entry((l.to.clone(), l.port.clone())).or_default().push(c.name.clone());
            }
        }
        for (lane, ((to, port), from)) in groups.iter().enumerate() {
            let Some(t) = d.get(to) else { continue };
            let i = sockets(d, t).iter().position(|p| p == port).unwrap_or(0);
            let Some((sx, sy)) = socket(to, i) else { continue };
            // 余白からはみ出さない範囲で列を分ける
            let x = sx - 56.0 - 6.0 * (lane % 4) as f64;
            for name in from {
                let Some(e) = spot(name) else { continue };
                let r = at(&e);
                let y = r.t + r.h - 13.0;
                let k = if sy > y { 1.0 } else { -1.0 };
                let m = mark(&[&attr(Kind::Container, name), &attr(Kind::Container, to), &attr(Kind::Net, &net)]);
                out += &format!(
                    "<g class=\"link{m}\"><path d=\"M{} {y}H{}Q{x} {y} {x} {}V{}Q{x} {sy} {} {sy}H{}\"/>\
                     <path class=\"head\" d=\"M{} {}l7 4.5l-7 4.5z\"/><circle cx=\"{}\" cy=\"{y}\" r=\"3.5\"/></g>",
                    r.l,
                    x + 6.0,
                    y + 6.0 * k,
                    sy - 6.0 * k,
                    x + 6.0,
                    sx - 48.0,
                    sx - 50.0,
                    sy - 4.5,
                    r.l
                );
            }
        }
        for c in d.users(Kind::Net, &net) {
            let ports = sockets(d, c);
            let faded = related.as_ref().is_some_and(|r| !r.contains(&attr(Kind::Container, &c.name)));
            let guest = spot(&c.name).is_some_and(|e| !e.class_list().contains("mcard"));
            for (i, p) in ports.iter().enumerate() {
                let used = groups.contains_key(&(c.name.clone(), p.clone()));
                // 「参加中」の行は 1 行分の高さしか無いので、通信先のポート（無ければ先頭）だけを出す
                if guest && !used && (i > 0 || groups.keys().any(|(t, _)| *t == c.name)) {
                    continue;
                }
                let Some((x, y)) = socket(&c.name, i) else { continue };
                out += &format!(
                    "<g class=\"sock{}{}\"><rect x=\"{}\" y=\"{}\" width=\"42\" height=\"18\" rx=\"5\"/>\
                     <text x=\"{}\" y=\"{}\" text-anchor=\"middle\">{}</text></g>",
                    if used { " used" } else { "" },
                    if faded { " dim" } else { "" },
                    x - 42.0,
                    y - 9.0,
                    x - 21.0,
                    y + 4.0,
                    escape(p.split('/').next().unwrap_or(p))
                );
            }
        }
    }
    let _ = svg.set_attribute("viewBox", &format!("0 0 {} {}", base.width(), base.height()));
    svg.set_inner_html(&out);
}

// ---------- 画面 ----------

/// 線の図を選んでいるか（ブラウザーに保存）。
const KEY_WIRES: &str = "tsw.map.wires";

/// 編集中の設定（変更前, 変更後）。
type Edit = Option<(Ct, Ct)>;

#[derive(Clone, Copy)]
struct Ctx {
    data: RwSignal<Data>,
    auto_ok: RwSignal<bool>,
    sel: RwSignal<Option<Key>>,
    edit: RwSignal<Edit>,
    /// 入力欄を作り直す合図
    form: RwSignal<u32>,
    review: RwSignal<bool>,
    busy: RwSignal<bool>,
    notice: RwSignal<Option<Notice>>,
    bump: RwSignal<u32>,
    only_running: RwSignal<bool>,
    show_unused: RwSignal<bool>,
    creating: RwSignal<Option<Kind>>,
    logs: RwSignal<Option<String>>,
    export: RwSignal<Option<(&'static str, String)>>,
    run: RwSignal<Option<String>>,
    /// 積み木の図で開いているタブの中身。先頭から順に、今もあるものを探す
    tab: RwSignal<Vec<Key>>,
    browser: BrowserPorts,
}

impl Ctx {
    /// 図に出すデータ（編集中のコンテナは変更後の内容。絞り込みは編集していないときだけ）。
    fn shown(&self) -> Data {
        let mut d = self.data.get();
        match self.edit.get() {
            Some((a, b)) => {
                for c in d.containers.iter_mut().filter(|c| c.name == a.name) {
                    *c = b.clone();
                }
            }
            None if self.only_running.get() => d.containers.retain(|c| c.running),
            None => {}
        }
        d
    }
    fn change(&self, f: impl FnOnce(&mut Ct)) {
        self.edit.update(|e| {
            if let Some((_, b)) = e {
                f(b);
            }
        });
    }
    /// 行の増減など、入力欄も作り直す変更。
    fn change_form(&self, f: impl FnOnce(&mut Ct)) {
        self.change(f);
        self.form.update(|n| *n += 1);
    }
    fn toggle_net(&self, net: &str) {
        self.edit.update(|e| {
            let Some((a, b)) = e else { return };
            if b.nets.iter().any(|n| n == net) {
                b.nets.retain(|n| n != net);
            } else {
                b.nets.push(net.to_string());
                // 付け直したときは元の順に戻す（カードを置く枠が変わらないように）
                b.nets.sort_by_key(|n| a.nets.iter().position(|x| x == n).unwrap_or(usize::MAX));
            }
        });
    }
    fn click(&self, k: Kind, id: &str) {
        if self.edit.with_untracked(Option::is_none) {
            let key = Some((k, id.to_string()));
            self.sel.set(if self.sel.get_untracked() == key { None } else { key });
            return;
        }
        // 編集中は、そのコンテナとのつながりを付け外しする
        match k {
            Kind::Container => return,
            Kind::Net => self.toggle_net(id),
            Kind::Image => self.change(|c| c.image = id.to_string()),
            Kind::Store => self.change(|c| {
                if c.mounts.iter().any(|m| m.src == id) {
                    c.mounts.retain(|m| m.src != id);
                } else if let Some(n) = secret_name(id) {
                    c.mounts.push(Mount { src: id.into(), dst: format!("{SECRET_DIR}/{n}"), ro: true });
                } else {
                    let base = id.rsplit(['/', '\\']).find(|s| !s.is_empty()).unwrap_or("data").replace(':', "");
                    c.mounts.push(Mount { src: id.into(), dst: format!("/{}", short(&base).trim_end_matches('…')), ro: false });
                }
            }),
        }
        self.form.update(|n| *n += 1);
    }
    fn refresh(&self) {
        self.bump.update(|n| *n += 1);
    }
    fn act(&self, method: &'static str, path: &'static str, body: Value) {
        let cx = *self;
        spawn_local(async move {
            let r = call(method, path, Some(body)).await;
            notify(cx.notice, &r);
            cx.refresh();
        });
    }
}

/// 反映する。コンテナ → 自動起動・接続先の順。コンテナを変更できなければ、編集中のまま理由を返す。
async fn save(cx: Ctx, a: Ct, b: Ct) -> Result<(), String> {
    let mut errors = vec![];
    if let Some(body) = configure_body(&a, &b) {
        let r = call("POST", &format!("/containers/{}/configure", a.name), Some(body)).await;
        if !r.ok() {
            errors.push(r.message());
            if r.body["applied"] != true {
                return Err(errors.join("\n"));
            }
        }
    }
    if a.auto != b.auto {
        let now = call("GET", "/autostart", None).await;
        let mut list: Vec<String> = serde_json::from_value(now.body["containers"].clone()).unwrap_or_default();
        list.retain(|n| *n != b.name);
        if b.auto {
            list.push(b.name.clone());
        }
        let r = if now.status == 200 { call("PUT", "/autostart", Some(json!({ "containers": list }))).await } else { now };
        if !r.ok() {
            errors.push(format!("自動起動を保存できません: {}", r.message()));
        }
    }
    if a.links != b.links {
        let own: Vec<Value> =
            b.links.iter().filter(|l| l.by.is_empty()).map(|l| json!({ "to": l.to, "port": l.port.parse::<u16>().unwrap_or(0) })).collect();
        let r = call("PUT", "/map/links", Some(json!({ "container": b.name, "links": own }))).await;
        if !r.ok() {
            errors.push(format!("接続先を保存できません: {}", r.message()));
        }
    }
    let ok = errors.is_empty();
    cx.notice.set(Some(Notice { ok, text: if ok { format!("{} に変更を反映しました", b.name) } else { errors.join("\n") } }));
    cx.edit.set(None);
    Ok(())
}

#[component]
pub fn Map() -> impl IntoView {
    let cx = Ctx {
        data: RwSignal::new(Data::default()),
        auto_ok: RwSignal::new(false),
        sel: RwSignal::new(None),
        edit: RwSignal::new(None),
        form: RwSignal::new(0),
        review: RwSignal::new(false),
        busy: RwSignal::new(false),
        notice: RwSignal::new(None),
        bump: RwSignal::new(0),
        only_running: RwSignal::new(false),
        show_unused: RwSignal::new(true),
        creating: RwSignal::new(None),
        logs: RwSignal::new(None),
        export: RwSignal::new(None),
        run: RwSignal::new(None),
        tab: RwSignal::new(vec![]),
        browser: BrowserPorts::new(),
    };
    let error = RwSignal::new(String::new());
    let loaded = RwSignal::new(false);
    let fetching = RwSignal::new(false);
    let wires = RwSignal::new(load_flag(KEY_WIRES));
    let (zoom, fit) = (RwSignal::new(None), RwSignal::new(1.0));
    let show = move |on: bool| {
        save_flag(KEY_WIRES, on);
        wires.set(on);
    };
    Effect::new(move |_| {
        cx.bump.track();
        fetching.set(true);
        spawn_local(async move {
            let auto = call("GET", "/autostart", None).await;
            let r = call("GET", "/map", None).await;
            let parsed =
                if r.status == 200 { serde_json::from_value::<Data>(r.body.clone()).map_err(|e| e.to_string()) } else { Err(r.message()) };
            // 画面を離れた後に届いた分は捨てる
            if fetching.try_set(false).is_some() {
                return;
            }
            match parsed {
                Ok(mut d) => {
                    let names: Vec<String> = serde_json::from_value(auto.body["containers"].clone()).unwrap_or_default();
                    d.containers.iter_mut().for_each(|c| c.auto = names.contains(&c.name));
                    cx.auto_ok.set(auto.body["available"] == true);
                    if cx.data.with_untracked(|old| *old != d) {
                        cx.data.set(d);
                    }
                    error.set(String::new());
                }
                Err(e) => error.set(e),
            }
            loaded.set(true);
        });
    });
    // コンテナごとに inspect するため、一覧より間隔を空ける。編集中は図を動かさない
    every(Duration::from_secs(30), move || {
        if cx.edit.with_untracked(Option::is_none) && !fetching.get_untracked() {
            cx.refresh();
        }
    });

    let shown = Memo::new(move |_| cx.shown());
    // 選んだものが無くなったら選択を外す
    Effect::new(move |_| {
        let gone = cx.sel.get().is_some_and(|(k, id)| {
            shown.with(|d| if k == Kind::Container { d.get(&id).is_none() } else { !d.items(k).iter().any(|i| i.id == id) })
        });
        if gone {
            cx.sel.set(None);
        }
    });
    let redraw = move || {
        request_animation_frame(move || {
            blocks::measure(fit);
            let _ = shown.try_with_untracked(|d| cx.sel.try_with_untracked(|s| draw_wires(d, s.as_ref())));
        });
    };
    Effect::new(move |_| {
        shown.track();
        cx.sel.track();
        cx.tab.track();
        cx.show_unused.track();
        cx.edit.track();
        cx.notice.track();
        loaded.track();
        wires.track();
        redraw();
    });
    let resize = window_event_listener(leptos::ev::resize, move |_| redraw());
    let keys = window_event_listener(leptos::ev::keydown, move |e| {
        if e.key() == "Escape" && cx.edit.with_untracked(Option::is_none) && cx.creating.with_untracked(Option::is_none) {
            cx.sel.set(None);
        }
    });
    on_cleanup(move || {
        resize.remove();
        keys.remove();
    });

    // Memo にして、入力のたびに編集欄を作り直さない（フォーカスを失わないため）
    let editing = Memo::new(move |_| cx.edit.with(Option::is_some));
    view! {
        <div class="heading">
            <div><h1>"接続図"</h1><p>"コンテナが、どのイメージから作られ、どのコンテナのどのポートへ通信し、どこに保存しているか"</p></div>
            <button class="primary" disabled=move || editing.get() on:click=move |_| cx.run.set(Some(String::new()))>"+ コンテナ実行"</button>
        </div>
        <NoticeBar n=cx.notice />
        <Show when=move || !error.get().is_empty()><div class="msg ng">{move || error.get()}</div></Show>
        <div class="bar">
            <div class="seg" role="group" aria-label="図の見せ方">
                <button type="button" id="map-blocks" class:on=move || !wires.get() aria-pressed=move || (!wires.get()).to_string() on:click=move |_| show(false)>"積み木"</button>
                <button type="button" id="map-lines" class:on=move || wires.get() aria-pressed=move || wires.get().to_string() on:click=move |_| show(true)>"線の図"</button>
            </div>
            <label><input id="map-running" type="checkbox" disabled=move || editing.get() on:change=move |e| cx.only_running.set(event_target_checked(&e)) />" 実行中のみ"</label>
            <label><input id="map-unused" type="checkbox" checked disabled=move || editing.get() on:change=move |e| cx.show_unused.set(event_target_checked(&e)) />" 未使用も表示"</label>
            <span class="spacer"></span>
            <Show when=move || wires.get() fallback=blocks_legend>
                <div class="mlegend">
                    <span><i></i>"イメージから作成"</span><span><i class="s"></i>"保存（読み書き）"</span><span><i class="r"></i>"保存（読取専用）"</span>
                    <span title=GUESS><i class="l"></i>"通信（推定・登録）"</span><span><i class="n"></i>"同じ枠＝通信できる範囲"</span>
                </div>
            </Show>
        </div>
        <Show when=move || loaded.get() fallback=|| view! { <p class="muted">"読み込み中…"</p> }>
            <Show when=move || wires.get() fallback=move || view! { <blocks::Blocks cx=cx shown=shown zoom=zoom fit=fit /> }>
            <div class="map" id="map-canvas" class:editing=move || editing.get()>
                <div class="mcol images"><div class="mcolhead">"イメージ"<small>"コンテナの元"</small></div>{move || nodes(cx, shown, Kind::Image)}</div>
                <div class="mcol nets"><div class="mcolhead">"ネットワークとコンテナ"<small>"枠がネットワーク、白いカードがコンテナ"</small>
                    <button class="ghost" id="map-new-net" on:click=move |_| cx.creating.set(Some(Kind::Net))>"＋ 作成"</button></div>{move || frames(cx, shown)}</div>
                <div class="mcol stores"><div class="mcolhead">"保存先"<small>"ボリュームと、PC のフォルダ"</small>
                    <button class="ghost" id="map-new-volume" on:click=move |_| cx.creating.set(Some(Kind::Store))>"＋ 作成"</button></div>{move || nodes(cx, shown, Kind::Store)}</div>
                <svg id="map-wires" aria-hidden="true"></svg>
            </div>
            </Show>
            <div class="panel mdetail" id="map-detail" class:open=move || cx.sel.with(Option::is_some)>
                {move || match (editing.get(), cx.sel.get()) {
                    (true, _) => view! { <EditForm cx=cx /> }.into_any(),
                    (_, Some((k, id))) => shown.with(|d| detail(cx, d, k, &id)),
                    _ => view! { <p class="muted sm">"図の項目を選ぶと、つながっているものだけを強調し、ここに設定を表示します。コンテナは、ここから設定を変更できます。"</p> }.into_any(),
                }}
            </div>
        </Show>
        <Show when=move || cx.review.get()><Review cx=cx /></Show>
        {move || cx.creating.get().map(|k| view! { <Create cx=cx net=k == Kind::Net /> })}
        {move || cx.logs.get().map(|id| view! { <LogsDialog id=id on_close=move || cx.logs.set(None) /> })}
        {move || cx.export.get().map(|(kind, t)| view! { <ExportDialog kind=kind target=t on_close=move || cx.export.set(None) notice=cx.notice /> })}
        {move || cx.run.get().map(|i| view! { <RunDialog on_close=move |done| { cx.run.set(None); if done { cx.refresh(); } } notice=cx.notice recreate=None initial_image=i /> })}
    }
}

/// 通信の線についての説明。
const GUESS: &str = "wslc からは通信の記録を取れないため、環境変数の「コンテナ名:ポート」からの推定と、登録した接続先を表示しています";

fn blocks_legend() -> impl IntoView {
    view! {
        <div class="mlegend">
            <span><i class="n"></i>"板＝通信できる範囲"</span><span title=GUESS><i class="l"></i>"通信（推定・登録）"</span>
            <span><i class="w"></i>"保存"</span><span><i class="w r"></i>"保存（読取専用）"</span>
        </div>
    }
}

/// 選択による見た目（強調・薄く表示・編集中のつながり）。
fn node_class(cx: Ctx, shown: Memo<Data>, base: String, k: Kind, id: String) -> impl Fn() -> String {
    move || {
        let Some(sel) = cx.sel.get() else { return base.clone() };
        let key = attr(k, &id);
        let mut out = base.clone();
        shown.with(|d| {
            let me = (sel.0 == Kind::Container).then(|| d.get(&sel.1)).flatten();
            let editing = cx.edit.with(Option::is_some);
            if sel == (k, id.clone()) {
                out += " sel";
            } else if !d.related(&sel).contains(&key) && !(editing && k != Kind::Container) {
                out += " dim";
                // 同じネットワークにいて通信できる相手は、薄くしすぎない
                let peer = |m: &Ct, o: &Ct| m.running && o.running && m.nets.iter().any(|n| o.nets.contains(n));
                if k == Kind::Container && me.zip(d.get(&id)).is_some_and(|(m, o)| peer(m, o)) {
                    out += " peer";
                }
            } else if editing && k != Kind::Container && d.users(k, &id).iter().any(|c| c.name == sel.1) {
                out += " joined";
            }
        });
        out
    }
}

fn visible(cx: Ctx, d: &Data, k: Kind) -> Vec<(Item, usize)> {
    let all = cx.show_unused.get() || cx.edit.with(Option::is_some);
    let mut items = d.items(k);
    if k != Kind::Net {
        // 使うコンテナの並びに合わせ、線の交差を減らす。編集中に並びが動かないよう、変更前のデータで決める
        cx.data.with(|d| {
            let home = |c: &Ct| d.networks.iter().position(|n| c.nets.first() == Some(&n.id)).unwrap_or(usize::MAX);
            items.sort_by_key(|i| {
                let order = |c: &&Ct| (home(c), d.containers.iter().position(|x| x.name == c.name));
                d.users(k, &i.id).iter().map(order).min().unwrap_or((usize::MAX, Some(usize::MAX)))
            });
        });
    }
    items
        .into_iter()
        .map(|i| {
            let n = d.users(k, &i.id).len();
            (i, n)
        })
        .filter(|(_, n)| all || *n > 0)
        .collect()
}

fn nodes(cx: Ctx, shown: Memo<Data>, k: Kind) -> impl IntoView {
    let list = shown.with(|d| visible(cx, d, k));
    if list.is_empty() {
        return view! { <div class="empty">{if k == Kind::Image { "イメージはありません。" } else { "保存先はありません。" }}</div> }
            .into_any();
    }
    list.into_iter()
        .map(|(i, n)| {
            let (icon, base) = if k == Kind::Image { ("◈", "mnode image") } else { (store_icon(&i.id), "mnode store") };
            let base = format!("{base}{}", if n > 0 { "" } else { " idle" });
            let note = match k {
                Kind::Store if is_folder(&i.id) => "この PC のフォルダ".to_string(),
                Kind::Store if secret_name(&i.id).is_some() => "コンテナで共有".to_string(),
                Kind::Store => "ボリューム".to_string(),
                _ if i.note.is_empty() => "一覧に無いイメージ".to_string(),
                _ => i.note.clone(),
            };
            let id = i.id.clone();
            let pressed = (k, i.id.clone());
            view! {
                <button type="button" class=node_class(cx, shown, base, k, i.id.clone()) data-key=attr(k, &i.id) title=i.id.clone()
                    aria-pressed=move || (cx.sel.get().as_ref() == Some(&pressed)).to_string() on:click=move |_| cx.click(k, &id)>
                    <b>{format!("{icon} {}", short(&i.id))}</b><small>{note}</small>
                    <small>{if n > 0 { format!("{n} 個のコンテナが使用") } else { "未使用".into() }}</small>
                </button>
            }
        })
        .collect_view()
        .into_any()
}

/// ネットワークの枠。コンテナは最初のネットワークの枠にカードを置き、ほかの枠には「参加中」の行だけを出す。
fn frames(cx: Ctx, shown: Memo<Data>) -> impl IntoView {
    shown.with(|d| {
        let nets = visible(cx, d, Kind::Net);
        let alone: Vec<Ct> = d.containers.iter().filter(|c| c.nets.is_empty()).cloned().collect();
        let frames = nets
            .into_iter()
            .map(|(net, n)| {
                let members = d.users(Kind::Net, &net.id);
                let (home, guest): (Vec<&Ct>, Vec<&Ct>) = members.into_iter().partition(|c| c.nets[0] == net.id);
                let cards = home.into_iter().map(|c| card(cx, shown, d, c)).collect_view();
                let guests = guest
                    .into_iter()
                    .map(|c| {
                        let name = c.name.clone();
                        view! {
                            <button type="button" class=node_class(cx, shown, "mguest".into(), Kind::Container, c.name.clone())
                                data-key=attr(Kind::Container, &c.name) on:click=move |_| cx.click(Kind::Container, &name)>
                                <b>{c.name.clone()}</b>" も参加中"<small>{format!("カードは {} の枠", c.nets[0])}</small></button>
                        }
                    })
                    .collect_view();
                let id = net.id.clone();
                view! {
                    <div class="mnet" class:idle=n == 0 data-net=net.id.clone()>
                        <button type="button" class=node_class(cx, shown, "mnethead".into(), Kind::Net, net.id.clone())
                            data-key=attr(Kind::Net, &net.id) on:click=move |_| cx.click(Kind::Net, &id)>
                            <b>{format!("⌘ {}", net.id)}</b><small>{net.note.clone()}</small><span class="spacer"></span>
                            <small>{if n > 0 { format!("{n} 個が参加") } else { "未使用".into() }}</small></button>
                        {cards}{guests}
                    </div>
                }
            })
            .collect_view();
        let alone = (!alone.is_empty()).then(|| {
            view! { <div class="mnet idle"><div class="mnethead"><b>"どのネットワークにも参加していない"</b></div>
            {alone.iter().map(|c| card(cx, shown, d, c)).collect_view()}</div> }
        });
        let none = d.containers.is_empty().then(|| view! { <div class="empty">"表示するコンテナはありません。"</div> });
        view! { {none}{frames}{alone} }
    })
}

fn state_badge(c: &Ct) -> impl IntoView {
    view! { <span class="badge" class:run=c.running>{c.state.clone()}</span> }
}

fn card(cx: Ctx, shown: Memo<Data>, d: &Data, c: &Ct) -> impl IntoView {
    let ports = if c.ports.is_empty() {
        view! { <span class="mnoport">"PC への公開なし"</span> }.into_any()
    } else {
        let url = |p: &Port| if p.host.contains(':') { p.host.clone() } else { format!("localhost:{}", p.host) };
        c.ports.iter().map(|p| view! { <span class="mport">{format!("{} → {}", url(p), p.to)}</span> }).collect_view().into_any()
    };
    let limit = |label: &str, v: &str| (!v.is_empty()).then(|| format!("{label} {v}"));
    let chips = [
        limit("CPU", &c.cpu),
        limit("メモリ", &c.mem),
        limit("再起動", &c.restart),
        (!c.env.is_empty()).then(|| format!("環境変数 {}", c.env.len())),
        c.auto.then(|| "⏻ 自動起動".to_string()),
    ];
    let bad = c
        .links
        .iter()
        .filter(|l| !l.port.is_empty())
        .filter_map(|l| {
            d.reach(c, l).err().map(|e| view! { <span class="mbad">{format!("⚠ {}:{} に届かない（{e}）", l.to, l.port)}</span> })
        })
        .collect_view();
    let stores: Vec<String> = c.mounts.iter().map(|m| short(&m.src)).collect();
    let mut rel = format!("◈ {}　▤ {}", short(&c.image), if stores.is_empty() { "なし".into() } else { stores.join("、") });
    if !c.links.is_empty() {
        rel += &format!("　→ {}", c.links.iter().map(|l| format!("{}:{}", l.to, l.port)).collect::<Vec<_>>().join("、"));
    }
    let editing = cx.edit.with(|e| e.as_ref().is_some_and(|(a, _)| a.name == c.name));
    let name = c.name.clone();
    let pressed = (Kind::Container, c.name.clone());
    let base = format!("mcard{}", if c.running { "" } else { " off" });
    // ポート番号の札が縦に並ぶ高さを確保する
    let height = format!("min-height:{}px", 12 + 21 * sockets(d, c).len());
    view! {
        <button type="button" class=node_class(cx, shown, base, Kind::Container, c.name.clone()) data-key=attr(Kind::Container, &c.name) style=height
            aria-pressed=move || (cx.sel.get().as_ref() == Some(&pressed)).to_string() on:click=move |_| cx.click(Kind::Container, &name)>
            <span class="mmain">
                <span class="mname"><b>{c.name.clone()}</b>{state_badge(c)}{ports}{editing.then(|| view! { <span class="badge warn">"編集中"</span> })}</span>
                <span class="mchips">{chips.into_iter().flatten().map(|t| view! { <i>{t}</i> }).collect_view()}</span>
                {bad}
                <span class="mrel">{rel}</span>
            </span>
            <span class="mmounts">{c.mounts.iter().map(|m| view! {
                <span class="mmount"><span>{if m.dst.is_empty() { "（パス未入力）".into() } else { m.dst.clone() }}</span>{m.ro.then(|| view! { <em>"読取専用"</em> })}</span>
            }).collect_view()}</span>
        </button>
    }
}

// ---------- 詳細 ----------

fn or_none(v: Vec<String>, none: &str) -> String {
    if v.is_empty() {
        none.to_string()
    } else {
        v.join("、")
    }
}

fn detail(cx: Ctx, d: &Data, k: Kind, id: &str) -> AnyView {
    let users = d.users(k, id);
    let names = or_none(users.iter().map(|c| c.name.clone()).collect(), "なし");
    let rows = |r: Vec<(String, AnyView)>| {
        view! { <dl class="kv">{r.into_iter().map(|(t, v)| view! { <dt>{t}</dt><dd>{v}</dd> }).collect_view()}</dl> }
    };
    let text = |k: &str, v: String| (k.to_string(), v.into_any());
    let lines = |v: Vec<String>| v.into_iter().map(|l| view! { <div>{l}</div> }).collect_view().into_any();
    let head = |icon: &str, kind: &'static str, buttons: AnyView| {
        view! {
            <div class="panelhead"><span>{format!("{icon} {}", short(id))}" "<span class="muted sm">{kind}</span></span>
                <span class="mbtns">{buttons}<button class="ghost" on:click=move |_| cx.sel.set(None)>"✕ 選択を解除"</button></span></div>
        }
    };
    let used = !users.is_empty();
    let target = id.to_string();
    let delete = move |what: &'static str, method: &'static str, path: &'static str, body: Value| {
        let label = format!("{what} {} を削除します。よろしいですか？", short(&target));
        let hint = if used { "使用中のため削除できません" } else { "" };
        view! { <button class="danger" disabled=used title=hint on:click=move |_| if confirm(&label) { cx.act(method, path, body.clone()) }>"削除"</button> }
    };
    match k {
        Kind::Container => match d.get(id) {
            Some(c) => container_detail(cx, d, c),
            None => ().into_any(),
        },
        Kind::Image => {
            let size = d.images.iter().find(|i| i.id == id).map(|i| i.note.clone());
            let image = id.to_string();
            let buttons = view! {
                <button on:click=move |_| cx.run.set(Some(image.clone()))>"＋ このイメージで実行"</button>
                {size.is_some().then(|| delete("イメージ", "DELETE", "/images", json!({ "refs": [id] })))}
            };
            view! { {head("◈", "イメージ", buttons.into_any())}
            {rows(vec![text("使用中のコンテナ", names), text("サイズ", size.unwrap_or_else(|| "一覧に無いイメージ".into()))])} }
            .into_any()
        }
        Kind::Net => {
            let links = users
                .iter()
                .flat_map(|c| {
                    c.links.iter().filter(|l| d.reach(c, l).as_deref() == Ok(id)).map(|l| format!("{} → {}:{}", c.name, l.to, l.port))
                })
                .collect::<Vec<_>>();
            let links = if links.is_empty() { vec!["なし".into()] } else { links };
            let buttons = delete("ネットワーク", "DELETE", "/networks", json!({ "names": [id] })).into_any();
            view! { {head("⌘", "ネットワーク", buttons)}
            {rows(vec![text("参加中", names), ("通信".into(), lines(links)), text("参加の変更", "コンテナを選び、「設定を変更」から付け外しします".into())])} }
            .into_any()
        }
        Kind::Store => {
            let folder = is_folder(id);
            let mut r = vec![(
                "使用中のコンテナ".to_string(),
                lines(if users.is_empty() {
                    vec!["なし".into()]
                } else {
                    users
                        .iter()
                        .flat_map(|c| c.mounts.iter().filter(|m| m.src == id).map(move |m| (c, m)))
                        .map(|(c, m)| format!("{} の {}（{}）", c.name, m.dst, if m.ro { "読取専用" } else { "読み書き" }))
                        .collect()
                }),
            )];
            let secret = secret_name(id).map(String::from);
            if users.len() > 1 && secret.is_none() {
                r.push(text("注意", format!("{names} が同じ中身を共有しています")));
            }
            let name = id.to_string();
            let buttons = if let Some(n) = &secret {
                r.push(text("値の変更", "「シークレット」の画面で行います".into()));
                Some(delete("シークレット", "DELETE", "/secrets", json!({ "name": n })).into_any())
            } else if folder {
                None
            } else {
                Some(
                    view! {
                        <button on:click=move |_| cx.export.set(Some(("volume", name.clone())))>"エクスポート"</button>
                        {delete("ボリューム", "DELETE", "/volumes", json!({ "names": [id] }))}
                    }
                    .into_any(),
                )
            };
            let kind = if secret.is_some() {
                "コンテナで共有"
            } else if folder {
                "この PC のフォルダ"
            } else {
                "ボリューム"
            };
            view! { {head(store_icon(id), kind, buttons.into_any())}{rows(r)} }.into_any()
        }
    }
}

fn container_detail(cx: Ctx, d: &Data, c: &Ct) -> AnyView {
    let why = |l: &Link| if l.by.is_empty() { "登録した接続先".to_string() } else { format!("環境変数 {} から推定", l.by) };
    let div = |v: Vec<AnyView>, none: &'static str| if v.is_empty() { none.into_any() } else { v.into_any() };
    let outgoing = c
        .links
        .iter()
        .map(|l| {
            let to = format!("→ {}:{}", l.to, l.port);
            match d.reach(c, l) {
                Ok(net) => view! { <div><b>{to}</b>" "<span class="muted">{format!("{net} 経由・{}", why(l))}</span></div> }.into_any(),
                Err(e) => {
                    view! { <div><b>{to}</b>" "<span class="mbad">{format!("⚠ {e}")}</span>" "<span class="muted">{why(l)}</span></div> }
                        .into_any()
                }
            }
        })
        .collect();
    let incoming = d
        .incoming(&c.name)
        .into_iter()
        .map(|(s, l)| {
            view! { <div>"← "<b>{s.name.clone()}</b>{format!(" が {} へ ", l.port)}<span class="muted">{why(l)}</span></div> }.into_any()
        })
        .collect();
    let peers = d.containers.iter().filter(|o| o.name != c.name && o.running && c.running && o.nets.iter().any(|n| c.nets.contains(n)));
    let peers = or_none(peers.map(|o| o.name.clone()).collect(), if c.running { "なし" } else { "なし（停止中）" });
    let ports = c
        .ports
        .iter()
        .map(|p| {
            let link = port_link(Published::new(&p.host, &p.to), format!("{} → {}", p.host, p.to), c.running, cx.browser);
            view! { <div>{link}</div> }.into_any()
        })
        .collect();
    let limit = |v: &str| if v.is_empty() { "上限なし".to_string() } else { v.to_string() };
    let codes = |v: Vec<String>| v.into_iter().map(|t| view! { <code>{t}</code>" " }).collect_view().into_any();
    let (start, id) = (!c.running, c.id.clone());
    let log_id = c.id.clone();
    let act =
        move |_| cx.act("POST", "/containers/actions", json!({ "action": if start { "start" } else { "stop" }, "ids": [id.clone()] }));
    let me = c.clone();
    let edit = move |_| {
        // 前の画面のデータが古くても、開いた時点の内容を「変更前」にする
        cx.edit.set(Some((me.clone(), me.clone())));
        cx.form.update(|n| *n += 1);
    };
    let locked = (!c.editable).then_some("host・none・共有のネットワークを使うか、詳細を取得できないコンテナは、ここから変更できません");
    view! {
        <div class="panelhead"><span>{format!("▣ {}", c.name)}" "<span class="muted sm">"コンテナ "</span>{state_badge(c)}</span>
            <span class="mbtns">
                <button on:click=act>{if start { "▶ 起動" } else { "■ 停止" }}</button>
                <button on:click=move |_| cx.logs.set(Some(log_id.clone()))>"ログ"</button>
                <button class="primary" id="map-edit" disabled=!c.editable title=locked.unwrap_or("") on:click=edit>"✎ 設定を変更"</button>
                <button class="ghost" on:click=move |_| cx.sel.set(None)>"✕ 選択を解除"</button>
            </span></div>
        <div class="mcols">
            <div><h3>"通信"</h3><dl class="kv">
                <dt>"待ち受け"</dt><dd>{if c.listen.is_empty() { "不明・なし".into_any() } else { codes(c.listen.clone()) }}</dd>
                <dt>"接続先"</dt><dd>{div(outgoing, "なし")}</dd>
                <dt>"接続元"</dt><dd>{div(incoming, "なし")}</dd>
                <dt>"この PC から"</dt><dd>{div(ports, "接続できない（公開なし）")}</dd>
                <dt>"ネットワーク"</dt><dd>{or_none(c.nets.clone(), "なし")}</dd>
                <dt>"通信できる相手"</dt><dd>{peers}</dd></dl></div>
            <div><h3>"イメージと保存先"</h3><dl class="kv">
                <dt>"元のイメージ"</dt><dd>{short(&c.image)}</dd>
                {c.mounts.iter().map(|m| view! { <dt>{m.dst.clone()}</dt><dd>{format!("← {}{}", short(&m.src), if m.ro { "（読取専用）" } else { "" })}</dd> }).collect_view()}</dl></div>
            <div><h3>"設定"</h3><dl class="kv">
                <dt>"CPU / メモリ"</dt><dd>{format!("{} / {}", limit(&c.cpu), limit(&c.mem))}</dd>
                <dt>"再起動"</dt><dd>{c.restart.clone()}</dd>
                <dt>"自動起動"</dt><dd>{if c.auto { "自動" } else { "手動" }}</dd>
                <dt>"環境変数"</dt><dd>{if c.env.is_empty() { "なし".into_any() } else { codes(c.env.iter().map(|e| e.name.clone()).collect()) }}</dd>
                <dt>"起動コマンド"</dt><dd>{if c.command.is_empty() { "イメージの既定".into_any() } else { codes(vec![c.command.join(" ")]) }}</dd></dl></div>
        </div>
    }
    .into_any()
}

// ---------- 設定の変更 ----------

/// 入力欄。値は最初だけ入れ、入力は `set` で編集中の設定に書く。
fn field(value: String, placeholder: &'static str, label: &'static str, cx: Ctx, set: impl Fn(&mut Ct, String) + 'static) -> impl IntoView {
    view! { <input prop:value=value placeholder=placeholder aria-label=label autocomplete="off"
    on:input=move |e| { let v = event_target_value(&e); cx.change(|c| set(c, v)); } /> }
}

fn check(on: bool, label: String, cx: Ctx, set: impl Fn(&mut Ct, bool) + 'static) -> impl IntoView {
    view! { <label class="check"><input type="checkbox" prop:checked=on on:change=move |e| { let v = event_target_checked(&e); cx.change(|c| set(c, v)); } />" "{label}</label> }
}

fn pick(options: Vec<String>, value: String, label: &'static str, cx: Ctx, set: impl Fn(&mut Ct, String) + 'static) -> impl IntoView {
    let mut options = options;
    if !options.contains(&value) {
        options.insert(0, value.clone());
    }
    view! {
        <select aria-label=label on:change=move |e| { let v = event_target_value(&e); cx.change(|c| set(c, v)); }>
            {options.into_iter().map(|o| view! { <option value=o.clone() selected=o == value>{short(&o)}</option> }).collect_view()}
        </select>
    }
}

fn row(cx: Ctx, fields: impl IntoView, remove: impl Fn(&mut Ct) + 'static) -> impl IntoView {
    view! { <div class="frow">{fields}<button type="button" class="ib" aria-label="この行を外す" title="この行を外す" on:click=move |_| cx.change_form(&remove)>"✕"</button></div> }
}

#[component]
fn EditForm(cx: Ctx) -> impl IntoView {
    let add = move |label: &'static str, f: fn(&mut Ct)| view! { <button type="button" class="ghost" on:click=move |_| cx.change_form(f)>{format!("＋ {label}")}</button> };
    let body = move || {
        cx.form.track();
        let (a, c) = cx.edit.get_untracked()?;
        let d = cx.data.get_untracked();
        let ids = |k: Kind| d.items(k).into_iter().map(|i| i.id).collect::<Vec<_>>();
        let others: Vec<String> = d.containers.iter().map(|o| o.name.clone()).filter(|n| *n != c.name).collect();
        let now = || view! { <em class="fnow">"すぐ反映"</em> };
        let re = || view! { <em class="fre">"作り直し"</em> };
        let nets = ids(Kind::Net)
            .into_iter()
            .map(|n| {
                let (on, net) = (c.nets.contains(&n), n.clone());
                view! { <label class="check"><input type="checkbox" data-net=n.clone() prop:checked=on on:change=move |_| cx.toggle_net(&net) />" "{n}</label> }
            })
            .collect_view();
        let links = c
            .links
            .iter()
            .cloned()
            .enumerate()
            .map(|(i, l)| {
                if !l.by.is_empty() {
                    return view! { <div class="frow"><span class="fauto"><b>{format!("{}:{}", l.to, l.port)}</b><small>{format!("{} から推定", l.by)}</small></span></div> }.into_any();
                }
                let fields = view! {
                    {pick(others.clone(), l.to, "接続先のコンテナ", cx, move |c, v| c.links[i].to = v)}
                    {field(l.port, "ポート", "接続先のポート", cx, move |c, v| c.links[i].port = v.trim().into())}
                };
                row(cx, fields, move |c| { c.links.remove(i); }).into_any()
            })
            .collect_view();
        let ports = c
            .ports
            .iter()
            .cloned()
            .enumerate()
            .map(|(i, p)| {
                let fields = view! {
                    {field(p.host, "PC 側", "PC 側のポート", cx, move |c, v| c.ports[i].host = v.trim().into())}<span>"→"</span>
                    {field(p.to, "コンテナ側", "コンテナ側のポート", cx, move |c, v| c.ports[i].to = v.trim().into())}
                };
                row(cx, fields, move |c| {
                    c.ports.remove(i);
                })
            })
            .collect_view();
        let mounts = c
            .mounts
            .iter()
            .cloned()
            .enumerate()
            .map(|(i, m)| {
                let fields = view! {
                    <input list="map-store-list" prop:value=m.src placeholder="ボリューム / C:\\フォルダ" aria-label="保存先" autocomplete="off"
                        on:input=move |e| { let v = event_target_value(&e); cx.change(|c| c.mounts[i].src = v.trim().into()); } /><span>"→"</span>
                    {field(m.dst, "コンテナ内のパス", "コンテナ内のパス", cx, move |c, v| c.mounts[i].dst = v.trim().into())}
                    {check(m.ro, "読取専用".into(), cx, move |c, v| c.mounts[i].ro = v)}
                };
                row(cx, fields, move |c| { c.mounts.remove(i); })
            })
            .collect_view();
        let env = c
            .env
            .iter()
            .cloned()
            .enumerate()
            .map(|(i, e)| {
                let known = !e.new;
                let name = e.name.clone();
                let fields = view! {
                    <input prop:value=e.name.clone() placeholder="名前" aria-label="環境変数の名前" autocomplete="off" readonly=known
                        on:input=move |ev| { let v = event_target_value(&ev); cx.change(|c| c.env[i].name = v.trim().into()); } />
                    <input prop:value=e.value.clone().unwrap_or_default() placeholder=if known { "値は変更しない" } else { "値" } aria-label="環境変数の値" autocomplete="off"
                        on:input=move |ev| { let v = event_target_value(&ev); cx.change(|c| c.env[i].value = Some(v).filter(|v| !known || !v.is_empty())); } />
                };
                row(cx, fields, move |c| {
                    c.env.remove(i);
                    // 推定の元が無くなる接続先も外す
                    c.links.retain(|l| l.by.is_empty() || l.by != name);
                })
            })
            .collect_view();
        let auto = c.auto;
        Some(view! {
            <div class="panelhead"><span>{format!("▣ {} ", a.name)}<span class="muted sm">"設定を変更中。変更は図にすぐ表示されます（反映は確認の後）。図のイメージ・ネットワーク・保存先をクリックしても付け外しできます"</span></span></div>
            <datalist id="map-store-list">{ids(Kind::Store).into_iter().map(|s| view! { <option value=s></option> }).collect_view()}</datalist>
            <div class="fgrid">
                <fieldset><legend>"参加するネットワーク"{now()}</legend><div class="fchecks">{nets}</div>
                    <h4>"自動起動"{now()}</h4>
                    <label class="check"><input id="map-auto" type="checkbox" prop:checked=auto disabled=move || !cx.auto_ok.get()
                        on:change=move |e| { let v = event_target_checked(&e); cx.change(|c| c.auto = v); } />" 自動で起動する"</label></fieldset>
                <fieldset id="map-links"><legend>"接続先のコンテナとポート"<em class="fnow">"図の表示だけ"</em></legend>{links}
                    {add("接続先を登録", |c| c.links.push(Link::default()))}</fieldset>
                <fieldset id="map-ports"><legend>"この PC に公開するポート"{re()}</legend>{ports}
                    {add("ポートを追加", |c| { let to = c.listen.first().cloned().unwrap_or_default(); c.ports.push(Port { host: String::new(), to }); })}</fieldset>
                <fieldset id="map-mounts"><legend>"保存先"{re()}</legend>{mounts}{add("保存先を追加", |c| c.mounts.push(Mount::default()))}</fieldset>
                <fieldset id="map-env"><legend>"環境変数"{re()}</legend>{env}{add("環境変数を追加", |c| c.env.push(Env { new: true, ..Default::default() }))}</fieldset>
                <fieldset><legend>"イメージ・上限・起動"{re()}</legend><div class="fpair">
                    <label>"イメージ"{pick(ids(Kind::Image), c.image.clone(), "イメージ", cx, |c, v| c.image = v)}</label>
                    <label>"再起動"{pick(["no", "always", "on-failure", "unless-stopped"].map(String::from).to_vec(), c.restart.clone(), "再起動", cx, |c, v| c.restart = v)}</label>
                    <label>"CPU 数"{field(c.cpu.clone(), "上限なし", "CPU 数", cx, |c, v| c.cpu = v.trim().into())}</label>
                    <label>"メモリ"{field(c.mem.clone(), "上限なし（例: 512m）", "メモリ", cx, |c, v| c.mem = v.trim().into())}</label>
                    <label class="full">"起動コマンド（引数を 1 行に 1 つ。空ならイメージの既定）"
                        <textarea rows="2" prop:value=c.command.join("\n")
                            on:input=move |e| { let v = event_target_value(&e); cx.change(|c| c.command = v.lines().map(|l| l.trim_end_matches('\r').to_string()).filter(|l| !l.is_empty()).collect()); }></textarea></label>
                </div></fieldset>
            </div>
        })
    };
    let status = Memo::new(move |_| {
        cx.edit.with(|e| {
            let Some((a, b)) = e else { return (0, false, vec![]) };
            let ch = changes(a, b);
            (ch.len(), ch.iter().any(|c| !c.now), cx.data.with(|d| problems(d, a, b)))
        })
    });
    view! {
        {body}
        <div class="ffoot">
            <span class="sm">{move || {
                let (n, recreate, bad) = status.get();
                if !bad.is_empty() {
                    view! { <span class="mbad">{format!("⚠ {}", bad.join(" / "))}</span> }.into_any()
                } else if n == 0 {
                    view! { <span class="muted">"まだ変更はありません"</span> }.into_any()
                } else {
                    format!("変更 {n} 件：{}", if recreate { "反映にはコンテナの作り直しが必要です" } else { "作り直さずに反映できます" }).into_any()
                }
            }}</span>
            <span class="spacer"></span>
            <button type="button" id="map-cancel" on:click=move |_| cx.edit.set(None)>"キャンセル"</button>
            <button type="button" id="map-review" class="primary" disabled=move || { let s = status.get(); s.0 == 0 || !s.2.is_empty() }
                on:click=move |_| cx.review.set(true)>"変更を確認…"</button>
        </div>
    }
}

/// 反映の前の確認：変更前後、行うこと、作り直しの注意。
#[component]
fn Review(cx: Ctx) -> impl IntoView {
    let Some((a, b)) = cx.edit.get_untracked() else { return ().into_any() };
    let ch = changes(&a, &b);
    let recreate = ch.iter().any(|c| !c.now);
    let todo = steps(&a, &b);
    let mut lost = a.lost.clone();
    lost.push("この画面に出ない設定（GPU、固定 IP など）".into());
    let title = format!("{} の変更を確認", a.name);
    let err = RwSignal::new(String::new());
    let run = move |_| {
        let (a, b) = (a.clone(), b.clone());
        cx.busy.set(true);
        spawn_local(async move {
            err.set(String::new());
            let r = save(cx, a, b).await;
            cx.busy.set(false);
            match r {
                Ok(()) => cx.review.set(false),
                Err(e) => err.set(e),
            }
            cx.refresh();
        });
    };
    view! {
        <div class="dialog-bg"><div class="dialog" id="map-confirm" role="dialog" aria-modal="true">
            <h2>{title}</h2>
            <table><thead><tr><th>"項目"</th><th>"変更前"</th><th>"変更後"</th></tr></thead><tbody>
                {ch.into_iter().map(|c| view! { <tr><td>{c.name}</td><td class="muted">{c.from}</td><td><b>{c.to}</b></td></tr> }).collect_view()}
            </tbody></table>
            <h3>"行うこと"</h3><ol>{todo.into_iter().map(|s| view! { <li>{s}</li> }).collect_view()}</ol>
            {recreate.then(|| view! {
                <div class="fwarn"><b>"コンテナを作り直します。"</b>"作業中は停止します。コンテナの中だけにあるデータは失われます。ボリュームと PC のフォルダの中身は残ります。"
                    <br />{format!("引き継がれない設定：{}", lost.join("、"))}</div>
            })}
            <Show when=move || !err.get().is_empty()><div class="msg ng">{move || err.get()}</div></Show>
            <div class="bar"><span class="spacer"></span>
                <button disabled=move || cx.busy.get() on:click=move |_| cx.review.set(false)>"戻る"</button>
                <button class="primary" id="map-apply" disabled=move || cx.busy.get() on:click=run>
                    {move || if cx.busy.get() { "反映しています…" } else if recreate { "作り直して反映" } else { "反映" }}</button></div>
        </div></div>
    }
    .into_any()
}

/// ネットワーク・ボリュームの作成。
#[component]
fn Create(cx: Ctx, net: bool) -> impl IntoView {
    let name = RwSignal::new(String::new());
    let err = RwSignal::new(String::new());
    let submit = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        let n = name.get_untracked().trim().to_string();
        spawn_local(async move {
            let r = call("POST", if net { "/networks" } else { "/volumes" }, Some(json!({ "name": n }))).await;
            if r.ok() {
                // 編集中でも、作ったものをすぐ選べるようにする
                cx.data.update(|d| {
                    let list = if net { &mut d.networks } else { &mut d.volumes };
                    if !list.iter().any(|i| i.id == n) {
                        list.push(Item { id: n, note: String::new() });
                    }
                });
                cx.form.update(|f| *f += 1);
                cx.creating.set(None);
                if cx.edit.with_untracked(Option::is_none) {
                    notify(cx.notice, &r);
                    cx.refresh();
                }
            } else {
                err.set(r.message());
            }
        });
    };
    view! {
        <div class="dialog-bg"><form class="dialog" on:submit=submit>
            <h2>{if net { "ネットワークを作成" } else { "ボリュームを作成" }}</h2>
            <label>"名前（英数字と _.-）"<input id="map-new-name" autofocus autocomplete="off" on:input=move |e| name.set(event_target_value(&e)) /></label>
            <Show when=move || !err.get().is_empty()><div class="msg ng">{move || err.get()}</div></Show>
            <div class="bar"><span class="spacer"></span>
                <button type="button" on:click=move |_| cx.creating.set(None)>"キャンセル"</button>
                <button class="primary" type="submit" disabled=move || name.get().trim().is_empty()>"作成"</button></div>
        </form></div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn data() -> Data {
        serde_json::from_value(json!({
            "containers": [
                { "name": "web", "running": true, "nets": ["back", "bridge"], "image": "nginx", "ports": [{ "host": "8080", "to": "80" }],
                  "links": [{ "to": "db", "port": 5432, "by": "URL" }], "env": [{ "name": "URL" }] },
                { "name": "db", "running": true, "nets": ["back"], "listen": ["5432"], "mounts": [{ "src": "data", "dst": "/d", "ro": false }] },
            ],
            "networks": [{ "id": "bridge", "note": "bridge" }]
        }))
        .unwrap()
    }

    #[test]
    fn relations() {
        let mut d = data();
        assert_eq!(d.reach(&d.containers[0], &d.containers[0].links[0]).as_deref(), Ok("back"));
        assert_eq!(d.items(Kind::Net).len(), 2);
        assert!(d.related(&(Kind::Container, "db".into())).contains("ct|web"));
        d.containers[1].running = false;
        assert!(d.reach(&d.containers[0], &d.containers[0].links[0]).is_err());
    }

    #[test]
    fn only_changed_items_are_sent() {
        let d = data();
        let a = d.containers[0].clone();
        assert!(configure_body(&a, &a).is_none());
        let mut b = a.clone();
        b.nets = vec!["bridge".into(), "back".into()];
        assert!(changes(&a, &b).is_empty(), "順序だけの違いは変更ではない");
        b.nets.pop();
        assert_eq!(configure_body(&a, &b), Some(json!({ "networks": ["bridge"] })));
        b.mem = "1g".into();
        b.env.push(Env { name: "N".into(), value: Some("v".into()), new: true });
        assert_eq!(
            configure_body(&a, &b).unwrap()["patch"],
            json!({ "memory": "1g", "env": [{ "name": "URL", "value": null }, { "name": "N", "value": "v" }] })
        );
        b = a.clone();
        b.auto = true;
        assert!(configure_body(&a, &b).is_none());
    }

    #[test]
    fn input_checks() {
        let d = data();
        let a = d.containers[1].clone();
        let bad = |f: fn(&mut Ct)| {
            let mut b = a.clone();
            f(&mut b);
            problems(&d, &a, &b).len()
        };
        assert_eq!(bad(|_| ()), 0);
        assert_eq!(bad(|b| b.ports.push(Port { host: "8080".into(), to: "80".into() })), 1);
        assert_eq!(bad(|b| b.ports.push(Port { host: "8080".into(), to: "80/udp".into() })), 0);
        assert_eq!(bad(|b| b.ports.push(Port { host: "127.0.0.1:81".into(), to: "80".into() })), 0);
        assert_eq!(bad(|b| b.mounts[0].dst = "d".into()), 1);
        assert_eq!(bad(|b| b.env.push(Env { name: "A".into(), value: None, new: true })), 1);
    }
}

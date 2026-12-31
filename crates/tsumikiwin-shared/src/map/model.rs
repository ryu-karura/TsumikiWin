//! 接続図のデータと、画面に依らない計算（変更点・入力の検査・送る内容）。

use super::{secret_name, SECRET_DIR};
use crate::remote::place;
use crate::restart::{split, valid_max, Restarts};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::BTreeSet;

#[derive(Clone, Default, PartialEq, Deserialize)]
pub struct Port {
    pub host: String,
    pub to: String,
}
#[derive(Clone, Default, PartialEq, Deserialize)]
pub struct Mount {
    pub src: String,
    pub dst: String,
    pub ro: bool,
}
/// `port` は入力途中の文字も持つため文字列。`by` は推定の元の環境変数名（空なら利用者の登録）。
#[derive(Clone, Default, PartialEq)]
pub struct Link {
    pub to: String,
    pub port: String,
    pub by: String,
}
/// `value` が `None` なら今の値のまま。
#[derive(Clone, Default, PartialEq, Deserialize)]
pub struct Env {
    pub name: String,
    #[serde(default)]
    pub value: Option<String>,
    /// 追加した行（値が要る）
    #[serde(skip)]
    pub new: bool,
}
#[derive(Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Ct {
    pub id: String,
    pub name: String,
    pub image: String,
    pub running: bool,
    pub state: String,
    pub editable: bool,
    pub nets: Vec<String>,
    pub listen: Vec<String>,
    pub ports: Vec<Port>,
    pub mounts: Vec<Mount>,
    #[serde(deserialize_with = "links")]
    pub links: Vec<Link>,
    pub env: Vec<Env>,
    pub cpu: String,
    pub mem: String,
    pub restart: String,
    pub restarts: Restarts,
    pub command: Vec<String>,
    pub lost: Vec<String>,
    #[serde(skip)]
    pub auto: bool,
}
/// イメージ・ネットワーク・保存先。
#[derive(Clone, Default, PartialEq, Deserialize)]
pub struct Item {
    pub id: String,
    pub note: String,
}
#[derive(Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Data {
    pub containers: Vec<Ct>,
    pub images: Vec<Item>,
    pub networks: Vec<Item>,
    pub volumes: Vec<Item>,
}

pub fn links<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<Link>, D::Error> {
    let text = |v: &Value| v.as_str().unwrap_or("").to_string();
    Ok(Vec::<Value>::deserialize(d)?.iter().map(|v| Link { to: text(&v["to"]), port: v["port"].to_string(), by: text(&v["by"]) }).collect())
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Container,
    Image,
    Net,
    Store,
}
pub type Key = (Kind, String);

/// 要素の `data-key`。
pub fn attr(k: Kind, id: &str) -> String {
    let p = match k {
        Kind::Container => "ct",
        Kind::Image => "image",
        Kind::Net => "net",
        Kind::Store => "store",
    };
    format!("{p}|{id}")
}

/// ボリューム名ではなく、この PC のフォルダか。
pub fn is_folder(id: &str) -> bool {
    id.contains(['/', '\\'])
}
pub fn store_icon(id: &str) -> &'static str {
    if secret_name(id).is_some() {
        "⚿"
    } else if is_folder(id) {
        "▭"
    } else {
        "▤"
    }
}
/// 長い ID（名前の無いボリュームやイメージ）を短くする。
pub fn short(id: &str) -> String {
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
    pub fn get(&self, name: &str) -> Option<&Ct> {
        self.containers.iter().find(|c| c.name == name)
    }
    pub fn users(&self, k: Kind, id: &str) -> Vec<&Ct> {
        let uses = |c: &&Ct| match k {
            Kind::Container => c.name == id,
            Kind::Image => c.image == id,
            Kind::Net => c.nets.iter().any(|n| n == id),
            Kind::Store => c.mounts.iter().any(|m| m.src == id),
        };
        self.containers.iter().filter(uses).collect()
    }
    /// 一覧に、コンテナが使っているのに一覧に無いもの（取得済みでないイメージ、PC のフォルダなど）を足す。
    pub fn items(&self, k: Kind) -> Vec<Item> {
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
    pub fn reach(&self, c: &Ct, l: &Link) -> Result<String, String> {
        let t = self.get(&l.to).ok_or("相手のコンテナが無い")?;
        let net = c.nets.iter().find(|n| t.nets.contains(n)).ok_or("同じネットワークにいない")?;
        if !t.running {
            return Err("相手が停止中".into());
        }
        Ok(net.clone())
    }
    pub fn incoming(&self, name: &str) -> Vec<(&Ct, &Link)> {
        self.containers.iter().flat_map(|c| c.links.iter().filter(|l| l.to == name).map(move |l| (c, l))).collect()
    }
    /// 選んだものとつながっている要素。
    pub fn related(&self, sel: &Key) -> BTreeSet<String> {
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
pub fn sockets(d: &Data, c: &Ct) -> Vec<String> {
    let mut v = c.listen.clone();
    for (_, l) in d.incoming(&c.name) {
        if !l.port.is_empty() && !v.contains(&l.port) {
            v.push(l.port.clone());
        }
    }
    v
}

// ---------- 変更点 ----------

pub struct Change {
    pub name: &'static str,
    pub from: String,
    pub to: String,
    /// コンテナを作り直さずに反映できる
    pub now: bool,
}

pub fn changes(a: &Ct, b: &Ct) -> Vec<Change> {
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

pub fn valid_port(s: &str) -> bool {
    s.parse::<u16>().is_ok_and(|p| p > 0)
}

/// 反映できない入力。
pub fn problems(d: &Data, a: &Ct, c: &Ct) -> Vec<String> {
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
            out.insert(format!("{}のポート {} が重複しています", place(), p.host));
        }
        // 前から同じ設定のものは指摘しない（停止中のコンテナ同士などで重なっていることがある）
        if !a.ports.contains(p) {
            if let Some(o) = d.containers.iter().find(|o| o.name != c.name && o.ports.iter().any(same)) {
                out.insert(format!("{}のポート {} は {} が使っています", place(), p.host, o.name));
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
            out.insert(format!("保存先のボリュームか、{}のフォルダを入力してください", place()));
        }
    }
    if c.links.iter().any(|l| l.to.is_empty() || !valid_port(&l.port)) {
        out.insert("接続先はコンテナと、1〜65535 のポートを入力してください".into());
    }
    if c.restart != a.restart && !valid_max(split(&c.restart).1) {
        out.insert("再起動の上限は、1 以上の回数を入力してください（空なら制限なし）".into());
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
pub fn configure_body(a: &Ct, b: &Ct) -> Option<Value> {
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
pub fn steps(a: &Ct, b: &Ct) -> Vec<String> {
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

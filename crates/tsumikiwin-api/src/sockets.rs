//! コンテナの間の、今つながっている TCP の接続（`docs/SPEC.md` 3 章の接続図）。
//!
//! コンテナの中の `/proc/net/tcp`・`tcp6` と、`inspect` の IP アドレスだけから決める。確かめられない接続は出さない。

use serde::Serialize;
use serde_json::Value;
use std::collections::{BTreeSet, HashMap};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

/// `to` の `port` へ、ネットワーク `net` を通ってつながっている。
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct Link {
    pub to: String,
    pub port: u16,
    pub net: String,
}

/// 1 つのコンテナの接続の一覧。
#[derive(Debug, Default, PartialEq)]
pub struct Table {
    listen: BTreeSet<u16>,
    /// 接続中の（自分, 相手）
    open: Vec<(SocketAddr, SocketAddr)>,
}

/// `030012AC:1538`。アドレスは 4 バイトごとに、バイトの順が逆になっている。
fn address(s: &str) -> Option<SocketAddr> {
    let (ip, port) = s.split_once(':')?;
    if !ip.is_ascii() || !matches!(ip.len(), 8 | 32) {
        return None;
    }
    let mut bytes = vec![];
    for i in (0..ip.len()).step_by(8) {
        bytes.extend(u32::from_str_radix(&ip[i..i + 8], 16).ok()?.to_le_bytes());
    }
    let ip = match <[u8; 4]>::try_from(bytes.as_slice()) {
        Ok(v4) => IpAddr::V4(Ipv4Addr::from(v4)),
        // IPv4 射影アドレスは IPv4 として比べる
        Err(_) => Ipv6Addr::from(<[u8; 16]>::try_from(bytes.as_slice()).ok()?).to_canonical(),
    };
    Some(SocketAddr::new(ip, u16::from_str_radix(port, 16).ok()?))
}

/// `/proc/net/tcp` と `tcp6` を続けて出したもの。見出しが無ければ、読めなかったとみなす。
pub fn parse(text: &str) -> Option<Table> {
    if !text.contains("local_address") {
        return None;
    }
    let mut t = Table::default();
    for line in text.lines() {
        let mut f = line.split_whitespace().skip(1);
        let (Some(local), Some(remote), Some(state)) = (f.next().and_then(address), f.next().and_then(address), f.next()) else { continue };
        match state {
            // ほかのコンテナから届かない待ち受けは除く
            "0A" if !local.ip().is_loopback() => {
                t.listen.insert(local.port());
            }
            "01" => t.open.push((local, remote)),
            _ => {}
        }
    }
    Some(t)
}

/// 接続を調べるコンテナ。
pub struct Node {
    pub name: String,
    /// IP アドレスと、そのネットワーク
    pub addrs: Vec<(IpAddr, String)>,
    /// 宣言か公開の設定にあるポート（`80`、`53/udp`）
    pub declared: Vec<String>,
    pub table: Option<Table>,
}

pub fn addresses(inspect: &Value) -> Vec<(IpAddr, String)> {
    let nets = inspect["NetworkSettings"]["Networks"].as_object();
    nets.into_iter()
        .flatten()
        .flat_map(|(net, v)| {
            ["IPAddress", "GlobalIPv6Address"].into_iter().filter_map(move |k| Some((v[k].as_str()?.parse().ok()?, net.clone())))
        })
        .collect()
}

/// 接続を始めたコンテナの名前ごとの接続先。
pub fn links(nodes: &[Node]) -> HashMap<String, BTreeSet<Link>> {
    // 同じアドレスのコンテナが複数あれば、どれか分からないので使わない
    let mut owner: HashMap<IpAddr, Option<(usize, &str)>> = HashMap::new();
    for (i, n) in nodes.iter().enumerate() {
        for (ip, net) in &n.addrs {
            owner.entry(*ip).and_modify(|o| *o = None).or_insert(Some((i, net)));
        }
    }
    let find = |a: &SocketAddr| owner.get(&a.ip()).copied().flatten();
    let mut out: HashMap<String, BTreeSet<Link>> = HashMap::new();
    for (me, n) in nodes.iter().enumerate() {
        let Some(t) = &n.table else { continue };
        for (local, remote) in &t.open {
            let (Some((own, _)), Some((peer, net))) = (find(local), find(remote)) else { continue };
            if own != me || peer == me {
                continue;
            }
            let p = &nodes[peer];
            let accepts = |port: u16| match &p.table {
                Some(t) => t.listen.contains(&port),
                None => p.declared.iter().any(|d| *d == port.to_string()),
            };
            let (from, to, port) = if t.listen.contains(&local.port()) {
                (p, n, local.port())
            } else if accepts(remote.port()) {
                (n, p, remote.port())
            } else {
                continue;
            };
            out.entry(from.name.clone()).or_default().insert(Link { to: to.name.clone(), port, net: net.to_string() });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const HEAD: &str = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n";
    // wslc 3.1.0.0 の 2 つのコンテナ（web 172.18.0.3 → db 172.18.0.2:5432）
    const DB: &str = "   0: 0B00007F:9E29 00000000:0000 0A 0\n   0: 00000000000000000000000000000000:1538 00000000000000000000000000000000:0000 0A 0\n   1: 0000000000000000FFFF0000020012AC:1538 0000000000000000FFFF0000030012AC:9F4F 01 0\n";
    const WEB: &str = "   0: 0B00007F:8EC9 00000000:0000 0A 0\n   1: 030012AC:9F4F 020012AC:1538 01 0\n   0: 00000000000000000000000000000000:0050 00000000000000000000000000000000:0000 0A 0\n";

    fn node(name: &str, ip: &str, text: Option<&str>) -> Node {
        let v = json!({ "NetworkSettings": { "Networks": { "back": { "IPAddress": ip, "GlobalIPv6Address": "" } } } });
        Node { name: name.into(), addrs: addresses(&v), declared: vec![], table: text.map(|t| parse(&format!("{HEAD}{t}")).unwrap()) }
    }
    fn shown(nodes: &[Node]) -> Vec<String> {
        links(nodes).into_iter().flat_map(|(from, l)| l.into_iter().map(move |l| format!("{from}>{}:{} {}", l.to, l.port, l.net))).collect()
    }

    #[test]
    fn both_sides_agree_on_one_link() {
        let (db, web) = ("172.18.0.2", "172.18.0.3");
        assert_eq!(shown(&[node("db", db, Some(DB)), node("web", web, Some(WEB))]), ["web>db:5432 back"]);
        // 受けた側だけ読めても、始めた側だけ読めても分かる
        assert_eq!(shown(&[node("db", db, Some(DB)), node("web", web, None)]), ["web>db:5432 back"]);
        let mut unread = node("db", db, None);
        assert!(shown(&[unread, node("web", web, Some(WEB))]).is_empty(), "待ち受けを確かめられない");
        unread = node("db", db, None);
        unread.declared = vec!["5432".into()];
        assert_eq!(shown(&[unread, node("web", web, Some(WEB))]), ["web>db:5432 back"]);
    }

    #[test]
    fn unknown_and_ambiguous_peers_are_ignored() {
        let db = || node("db", "172.18.0.2", Some(DB));
        assert!(shown(&[db()]).is_empty(), "コンテナではない相手");
        assert!(shown(&[db(), node("a", "172.18.0.3", None), node("b", "172.18.0.3", None)]).is_empty());
        // 終了待ち（06）は接続中ではない
        let closed = WEB.replace(" 01 ", " 06 ");
        assert!(shown(&[node("db", "172.18.0.2", Some("")), node("web", "172.18.0.3", Some(&closed))]).is_empty());
    }

    #[test]
    fn unreadable_output_is_not_an_empty_table() {
        assert!(parse("").is_none() && parse("cat: not found\n").is_none());
        assert_eq!(parse(HEAD), Some(Table::default()));
        // IPv6 と、壊れた行
        let t = parse(&format!(
            "{HEAD}   0: B80D0120000000000000000001000000:0050 B80D0120000000000000000002000000:C350 01\n x\n   1: zz:1 é 01\n"
        ));
        assert_eq!(t.unwrap().open, [("[2001:db8::1]:80".parse().unwrap(), "[2001:db8::2]:50000".parse().unwrap())]);
    }
}

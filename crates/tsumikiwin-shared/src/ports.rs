//! 公開ポートをブラウザーで開くための URL と、開かないポートの除外リスト。

pub use wslc_model::PublishedPort;

/// ブラウザーでは使えない、よく使われるポート。
/// FTP、SSH、Telnet、SMTP、DNS、POP3、IMAP、SMB、LDAP、FTPS、データベース、メッセージキュー、リモート画面。
pub const DEFAULT_EXCLUDE: &str = "20-23, 25, 53, 110, 139, 143, 389, 445, 465, 587, 636, 989, 990, 993, 995, \
1433, 1521, 1883, 3306, 3389, 5432, 5672, 5900, 6379, 8883, 9092, 11211, 27017";

/// ブラウザーで開く URL。`remote` は、SSH 接続先を操作しているときのホスト名。
/// 除外リストのポート、TCP 以外、範囲（`8000-8010`）、接続先のループバックだけのものは `None`。
pub fn open_url(p: &PublishedPort, exclude: &[(u16, u16)], remote: Option<&str>) -> Option<String> {
    let host = p.host.parse::<u16>().ok().filter(|p| *p > 0)?;
    let to = p.to.parse::<u16>().ok()?;
    if exclude.iter().any(|(a, b)| (*a..=*b).contains(&host) || (*a..=*b).contains(&to)) {
        return None;
    }
    let scheme = if matches!(to, 443 | 8443) { "https" } else { "http" };
    let ip = match (p.ip.as_str(), remote) {
        ("", Some(_)) if p.loopback => return None,
        ("", host) => host.unwrap_or("localhost"),
        (ip, _) => ip,
    };
    let ip = match ip {
        v6 if v6.contains(':') => format!("[{v6}]"),
        v4 => v4.to_string(),
    };
    Some(format!("{scheme}://{ip}:{host}"))
}

/// 除外リストの入力（カンマ・空白・改行区切りの番号と `開始-終了`）。解釈できないものがあれば、それを返す。
pub fn parse_exclude(text: &str) -> Result<Vec<(u16, u16)>, String> {
    text.split([',', '、', ' ', '　', '\n', '\r', '\t'])
        .filter(|t| !t.is_empty())
        .map(|t| {
            let (a, b) = t.split_once('-').unwrap_or((t, t));
            match (a.parse::<u16>(), b.parse::<u16>()) {
                (Ok(a), Ok(b)) if a > 0 && a <= b => Ok((a, b)),
                _ => Err(t.to_string()),
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use wslc_model::ContainerSummary;

    fn urls(ports: &str, exclude: &str) -> Vec<Option<String>> {
        let ex = parse_exclude(exclude).unwrap();
        let c = ContainerSummary { ports: ports.into(), ..Default::default() };
        c.published().iter().map(|p| open_url(p, &ex, None)).collect()
    }
    fn some(s: &str) -> Option<String> {
        Some(s.into())
    }

    #[test]
    fn published_ports_become_urls() {
        assert_eq!(urls("0.0.0.0:8080->80/tcp, [::]:8080->80/tcp", ""), [some("http://localhost:8080")]);
        assert_eq!(
            urls("[\"127.0.0.1:9000->80/tcp\",\"8443->443/tcp\"]", ""),
            [some("http://localhost:9000"), some("https://localhost:8443")]
        );
        assert_eq!(urls("192.168.1.5:81->80/tcp, [fd00::1]:82->80", ""), [some("http://192.168.1.5:81"), some("http://[fd00::1]:82")]);
        assert!(urls("80/tcp", "").is_empty() && urls("", "").is_empty());
        // UDP と広い範囲は開けない
        assert_eq!(urls("0.0.0.0:53->53/udp, 0.0.0.0:7000-7099->7000-7099/tcp", ""), [None, None]);
        assert_eq!(urls("0.0.0.0:7000-7001->80-81/tcp", ""), [some("http://localhost:7000"), some("http://localhost:7001")]);
    }

    #[test]
    fn remote_ports_open_at_the_remote_host() {
        let url = |host: &str| open_url(&PublishedPort::new(host, "80"), &[], Some("srv"));
        assert_eq!(url("0.0.0.0:8080"), some("http://srv:8080"));
        assert_eq!(url("192.168.1.5:81"), some("http://192.168.1.5:81"));
        assert_eq!(url("127.0.0.1:8080"), None);
        assert_eq!(open_url(&PublishedPort::new("[::]:8080", "80"), &[], Some("fd00::1")), some("http://[fd00::1]:8080"));
    }

    #[test]
    fn default_excludes_non_web_protocols() {
        // コンテナ側（2525->25）と PC 側（143->8000）のどちらが合っても除外する
        assert_eq!(urls("2525->25/tcp, 143->8000/tcp, 5432->5432/tcp", DEFAULT_EXCLUDE), [None, None, None]);
        for p in [20, 21, 25, 110, 143, 465, 587, 993, 995] {
            assert_eq!(open_url(&PublishedPort::new("40000", &p.to_string()), &parse_exclude(DEFAULT_EXCLUDE).unwrap(), None), None, "{p}");
        }
        for p in [80, 443, 3000, 5000, 8000, 8080, 8443, 9000] {
            assert!(
                open_url(&PublishedPort::new(&p.to_string(), &p.to_string()), &parse_exclude(DEFAULT_EXCLUDE).unwrap(), None).is_some(),
                "{p}"
            );
        }
    }

    #[test]
    fn exclude_input() {
        assert_eq!(parse_exclude("21, 8000-8010\n53、25").unwrap(), [(21, 21), (8000, 8010), (53, 53), (25, 25)]);
        assert!(parse_exclude("  ").unwrap().is_empty());
        for bad in ["ftp", "0", "70000", "20-10", "1-", "-5"] {
            assert_eq!(parse_exclude(&format!("80 {bad}")), Err(bad.to_string()));
        }
    }
}

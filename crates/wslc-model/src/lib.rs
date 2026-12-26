//! wslc の JSON 出力に対応する型とパーサ（設計書 4.4 節・11 章）。
//!
//! - 一覧系は JSON Lines（1 行 1 オブジェクト）、inspect 系は JSON 配列（P6・P7）
//! - 未知フィールドは無視し、欠損は既定値にする。wslc 更新で壊れないため
//! - 型が実機未確認のフィールド（V-04）は、文字列でも他の JSON 値でも受け取り文字列化する

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

#[derive(Debug, thiserror::Error)]
pub enum ParseError {
    #[error("JSON の解析に失敗しました（{line} 行目）: {source}")]
    Line {
        line: usize,
        #[source]
        source: serde_json::Error,
    },
    #[error("JSON の解析に失敗しました: {0}")]
    Json(#[from] serde_json::Error),
}

/// 文字列・数値・配列・オブジェクト・null のいずれも文字列として受け取る。
fn flex_string<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    Ok(match Value::deserialize(d)? {
        Value::Null => String::new(),
        Value::String(s) => s,
        other => other.to_string(),
    })
}

/// `"<none>"` と空文字を None にする。
fn none_if_placeholder(s: &str) -> Option<String> {
    let t = s.trim();
    if t.is_empty() || t == "<none>" {
        None
    } else {
        Some(t.to_string())
    }
}

/// `container list --format json` の 1 行。
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default, rename_all = "PascalCase")]
pub struct ContainerSummary {
    #[serde(rename = "ID", deserialize_with = "flex_string")]
    pub id: String,
    #[serde(deserialize_with = "flex_string")]
    pub names: String,
    #[serde(deserialize_with = "flex_string")]
    pub image: String,
    #[serde(deserialize_with = "flex_string")]
    pub command: String,
    #[serde(deserialize_with = "flex_string")]
    pub created_at: String,
    #[serde(deserialize_with = "flex_string")]
    pub running_for: String,
    #[serde(deserialize_with = "flex_string")]
    pub state: String,
    #[serde(deserialize_with = "flex_string")]
    pub status: String,
    #[serde(deserialize_with = "flex_string")]
    pub health_status: String,
    #[serde(deserialize_with = "flex_string")]
    pub ports: String,
    #[serde(deserialize_with = "flex_string")]
    pub mounts: String,
    #[serde(deserialize_with = "flex_string")]
    pub networks: String,
    #[serde(deserialize_with = "flex_string")]
    pub labels: String,
    #[serde(deserialize_with = "flex_string")]
    pub local_volumes: String,
    #[serde(deserialize_with = "flex_string")]
    pub size: String,
    #[serde(deserialize_with = "flex_string")]
    pub platform: String,
}

impl ContainerSummary {
    /// 実行中か。`State` の大文字小文字を無視して判定する。
    pub fn is_running(&self) -> bool {
        self.state.eq_ignore_ascii_case("running")
    }

    /// 表示名（`Names` の先頭。Docker 形式の先頭の `/` は除く）。
    pub fn name(&self) -> String {
        self.names.split(',').next().unwrap_or("").trim().trim_start_matches('/').to_string()
    }

    /// `Names` のどれかが `name` か。
    pub fn has_name(&self, name: &str) -> bool {
        self.names.split(',').any(|n| n.trim().trim_start_matches('/') == name)
    }

    /// `Ports`（`0.0.0.0:8080->80/tcp, [::]:8080->80/tcp`、JSON の配列の文字列も可）の公開ポート。公開していないポートは含めない。
    pub fn published(&self) -> Vec<PublishedPort> {
        let mut out = Vec::new();
        for item in self.ports.trim().trim_start_matches("[\"").trim_end_matches("\"]").split(',') {
            let Some((host, to)) = item.trim_matches(['"', ' ']).split_once("->") else { continue };
            for p in expand(host, to) {
                if !out.contains(&p) {
                    out.push(p);
                }
            }
        }
        out
    }
}

/// 1 つずつに分ける、続き番号の公開ポートの数の上限。
const MAX_SPLIT: usize = 10;

/// docker と podman は、続き番号のポートを `0.0.0.0:8080-8081->80-81/tcp` とまとめることがある。
/// 多すぎるものは、一覧が読めなくなるため分けない。
fn expand(host: &str, to: &str) -> Vec<PublishedPort> {
    let range = |s: &str| {
        let (a, b) = s.split_once('-')?;
        let (a, b): (u16, u16) = (a.parse().ok()?, b.parse().ok()?);
        (a <= b).then_some(a..=b)
    };
    let (ip, ports) = host.rsplit_once(':').map_or(("", host), |(ip, p)| (ip, p));
    let (inner, proto) = to.split_once('/').unwrap_or((to, "tcp"));
    match (range(ports), range(inner)) {
        (Some(h), Some(c)) if h.len() == c.len() && h.len() <= MAX_SPLIT => {
            h.zip(c).map(|(h, c)| PublishedPort::new(&format!("{ip}:{h}"), &format!("{c}/{proto}"))).collect()
        }
        _ => vec![PublishedPort::new(host, to)],
    }
}

/// 公開ポート 1 件。`host` は PC 側の番号、`to` はコンテナ側（`80`、`53/udp`）。
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct PublishedPort {
    /// 特定のアドレスで待ち受けるときだけ入る。空なら `localhost` で開ける
    pub ip: String,
    pub host: String,
    pub to: String,
    /// ループバックだけで待ち受けるか（SSH 接続先のものは、この PC からは開けない）
    #[serde(default)]
    pub loopback: bool,
}

impl PublishedPort {
    /// `8080` / `127.0.0.1:8080` / `[::]:8080` の形の PC 側と、コンテナ側のポートから。
    pub fn new(host: &str, to: &str) -> Self {
        let (ip, host) = host.rsplit_once(':').unwrap_or(("", host));
        let ip = ip.trim_matches(['[', ']']);
        let loopback = matches!(ip, "127.0.0.1" | "::1");
        // すべてのアドレスとループバックでの待ち受けは localhost で開ける
        let ip = if matches!(ip, "0.0.0.0" | "::" | "127.0.0.1" | "::1") { "" } else { ip };
        Self { ip: ip.into(), host: host.into(), to: to.trim_end_matches("/tcp").into(), loopback }
    }
}

/// `container stats --format json` の 1 行。値は表示用の文字列のまま持つ。
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct ContainerStats {
    #[serde(rename = "ID", deserialize_with = "flex_string")]
    pub id: String,
    #[serde(rename = "Name", deserialize_with = "flex_string")]
    pub name: String,
    #[serde(rename = "CPUPerc", deserialize_with = "flex_string")]
    pub cpu_perc: String,
    #[serde(rename = "MemUsage", deserialize_with = "flex_string")]
    pub mem_usage: String,
    #[serde(rename = "MemPerc", deserialize_with = "flex_string")]
    pub mem_perc: String,
    #[serde(rename = "NetIO", deserialize_with = "flex_string")]
    pub net_io: String,
    #[serde(rename = "BlockIO", deserialize_with = "flex_string")]
    pub block_io: String,
    #[serde(rename = "PIDs", deserialize_with = "flex_string")]
    pub pids: String,
}

/// `image list --format json` の 1 行。値はすべて文字列、欠損は `"<none>"`。
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default, rename_all = "PascalCase")]
pub struct ImageSummary {
    #[serde(deserialize_with = "flex_string")]
    pub containers: String,
    #[serde(deserialize_with = "flex_string")]
    pub created_at: String,
    #[serde(deserialize_with = "flex_string")]
    pub created_since: String,
    #[serde(deserialize_with = "flex_string")]
    pub digest: String,
    #[serde(rename = "ID", deserialize_with = "flex_string")]
    pub id: String,
    #[serde(deserialize_with = "flex_string")]
    pub repository: String,
    #[serde(deserialize_with = "flex_string")]
    pub shared_size: String,
    #[serde(deserialize_with = "flex_string")]
    pub size: String,
    #[serde(deserialize_with = "flex_string")]
    pub tag: String,
    #[serde(deserialize_with = "flex_string")]
    pub unique_size: String,
}

impl ImageSummary {
    pub fn repository_opt(&self) -> Option<String> {
        none_if_placeholder(&self.repository)
    }
    pub fn tag_opt(&self) -> Option<String> {
        none_if_placeholder(&self.tag)
    }
    /// dangling（タグもリポジトリも無い）か。
    pub fn is_dangling(&self) -> bool {
        self.repository_opt().is_none() && self.tag_opt().is_none()
    }
    /// 使用中コンテナ数。数でなければ（docker の版による `N/A`）`None`。
    pub fn container_count(&self) -> Option<u32> {
        self.containers.trim().parse().ok()
    }
    /// `repo:tag` 形式の参照。タグ無しは ID を返す。
    pub fn reference(&self) -> String {
        match (self.repository_opt(), self.tag_opt()) {
            (Some(r), Some(t)) => format!("{r}:{t}"),
            (Some(r), None) => r,
            _ => self.id.clone(),
        }
    }
}

/// volume / network の一覧。形式は V-04 で確定するまで、よく使う名前だけ取り出し残りは保持する。
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default, rename_all = "PascalCase")]
pub struct NamedResource {
    #[serde(deserialize_with = "flex_string")]
    pub name: String,
    #[serde(deserialize_with = "flex_string")]
    pub driver: String,
    #[serde(flatten)]
    pub extra: serde_json::Map<String, Value>,
}

/// JSON Lines を型付きで読む。空行は無視。
pub fn parse_lines<T: for<'de> Deserialize<'de>>(text: &str) -> Result<Vec<T>, ParseError> {
    let mut out = Vec::new();
    for (i, line) in text.lines().enumerate() {
        let line = line.trim_start_matches('\u{feff}').trim();
        if line.is_empty() {
            continue;
        }
        let v = serde_json::from_str(line).map_err(|source| ParseError::Line { line: i + 1, source })?;
        out.push(v);
    }
    Ok(out)
}

/// inspect の JSON 配列を読む。単一オブジェクトでも配列に包んで返す。
pub fn parse_inspect(text: &str) -> Result<Vec<Value>, ParseError> {
    let v: Value = serde_json::from_str(text.trim_start_matches('\u{feff}'))?;
    Ok(match v {
        Value::Array(a) => a,
        other => vec![other],
    })
}

/// 一覧を JSON Lines として読み、配列で来ても受け付ける（形式差の保険）。
pub fn parse_list<T: for<'de> Deserialize<'de>>(text: &str) -> Result<Vec<T>, ParseError> {
    let t = text.trim_start_matches('\u{feff}').trim_start();
    if t.starts_with('[') {
        return Ok(serde_json::from_str(t)?);
    }
    parse_lines(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_published_ports() {
        let c = ContainerSummary {
            names: "/web,alias".into(),
            ports: r#"["0.0.0.0:8080->80/tcp, [::]:8080->80/tcp, [fd00::1]:82->80/tcp, 9000/tcp, 53->53/udp"]"#.into(),
            ..Default::default()
        };
        assert_eq!(c.name(), "web");
        assert!(c.has_name("web") && c.has_name("alias") && !c.has_name("we"));
        let got: Vec<_> = c.published().into_iter().map(|p| (p.ip, p.host, p.to)).collect();
        let want = [("", "8080", "80"), ("fd00::1", "82", "80"), ("", "53", "53/udp")];
        assert_eq!(got, want.map(|(a, b, c)| (a.to_string(), b.to_string(), c.to_string())));
    }

    #[test]
    fn port_ranges_are_split() {
        let c = ContainerSummary { ports: "0.0.0.0:18080-18081->80-81/tcp, 127.0.0.1:53-54->53-54/udp".into(), ..Default::default() };
        let got: Vec<_> = c.published().into_iter().map(|p| format!("{} {} {}", p.host, p.to, p.loopback)).collect();
        assert_eq!(got, ["18080 80 false", "18081 81 false", "53 53/udp true", "54 54/udp true"]);
    }

    /// Podman 4.9.3 の出力（項目を並べたテンプレート）
    #[test]
    fn podman_lines() {
        let l = r#"{"ID":"8b2a","Names":"t1","Image":"docker.io/library/alpine:latest","Command":"sleep 999","CreatedAt":"2026-12-26 19:35:03 +0000 UTC","RunningFor":"19 seconds ago","State":"running","Status":"Up 19 seconds","Ports":"0.0.0.0:8080->80/tcp, 127.0.0.1:8081->81/tcp","Networks":""}"#;
        let v: Vec<ContainerSummary> = parse_list(l).unwrap();
        assert!(v[0].is_running() && v[0].published().len() == 2);
        let l = r#"{"ID":"sha256:8464","Repository":"docker.io/library/alpine","Tag":"latest","Digest":"sha256:deac","Size":"8.76 MB","CreatedAt":"x","CreatedSince":"10 days ago","Containers":2}"#;
        let v: Vec<ImageSummary> = parse_list(l).unwrap();
        assert_eq!((v[0].container_count(), v[0].reference().as_str()), (Some(2), "docker.io/library/alpine:latest"));
    }

    #[test]
    fn container_lines_ignore_unknown_and_missing() {
        let text = concat!(
            r#"{"ID":"abc","Names":"web","Image":"nginx","State":"running","Ports":["8080->80"],"Future":1}"#,
            "\n\n",
            r#"{"ID":"def","State":"exited"}"#,
            "\n"
        );
        let v: Vec<ContainerSummary> = parse_lines(text).unwrap();
        assert_eq!(v.len(), 2);
        assert_eq!(v[0].names, "web");
        assert!(v[0].is_running());
        assert_eq!(v[0].ports, r#"["8080->80"]"#);
        assert_eq!(v[1].names, "");
        assert!(!v[1].is_running());
    }

    #[test]
    fn image_none_placeholders() {
        let l = r#"{"ID":"sha256:1","Repository":"<none>","Tag":"<none>","Containers":"2"}"#;
        let v: Vec<ImageSummary> = parse_lines(l).unwrap();
        assert!(v[0].is_dangling());
        assert_eq!(v[0].container_count(), Some(2));
        assert_eq!(v[0].reference(), "sha256:1");
        let l = r#"{"ID":"x","Repository":"nginx","Tag":"latest"}"#;
        let v: Vec<ImageSummary> = parse_lines(l).unwrap();
        assert_eq!(v[0].reference(), "nginx:latest");
    }

    #[test]
    fn error_has_line_number() {
        let e = parse_lines::<ContainerSummary>("{}\nnot json").unwrap_err();
        assert!(e.to_string().contains("2 行目"));
    }

    #[test]
    fn inspect_array_and_object() {
        assert_eq!(parse_inspect(r#"[{"a":1}]"#).unwrap().len(), 1);
        assert_eq!(parse_inspect(r#"{"a":1}"#).unwrap().len(), 1);
    }

    #[test]
    fn list_accepts_array_and_bom() {
        let v: Vec<NamedResource> = parse_list("\u{feff}[{\"Name\":\"v1\",\"X\":2}]").unwrap();
        assert_eq!(v[0].name, "v1");
        assert!(v[0].extra.contains_key("X"));
    }

    // 実機 wslc 3.0.5.0 の出力（docs/FACTS.md）
    const REAL_CONTAINER: &str = r#"{"Command":"\"sleep 120\"","CreatedAt":"2026-12-17 22:42:11 +0900 JST","HealthStatus":"","ID":"9cd89dfc08cac406dd27266adf9d6fb6d43dd5506d1a7e1783b11ba12fbeb6e1","Image":"alpine:latest","Labels":"com.microsoft.wsl.container.metadata={\"V1\":{\"Flags\":0}}","LocalVolumes":"0","Mounts":"","Names":"tsw-facts-probe","Networks":"bridge","Platform":{"architecture":"amd64","os":"linux"},"Ports":"","RunningFor":"1 second ago","Size":"0B","State":"running","Status":"Up Less than a second"}"#;

    #[test]
    fn real_container_line() {
        let v: Vec<ContainerSummary> = parse_list(REAL_CONTAINER).unwrap();
        assert_eq!(v.len(), 1);
        assert_eq!(v[0].names, "tsw-facts-probe");
        assert!(v[0].is_running());
        assert_eq!(v[0].networks, "bridge");
        assert!(v[0].platform.contains("amd64"));
    }

    #[test]
    fn real_image_line() {
        let l = r#"{"Containers":"1","CreatedAt":"2026-12-16 10:13:48 +0900 JST","CreatedSince":"36 hours ago","Digest":"<none>","ID":"sha256:846446f1","Repository":"alpine","SharedSize":"N/A","Size":"8.46MB","Tag":"latest","UniqueSize":"N/A"}"#;
        let v: Vec<ImageSummary> = parse_list(l).unwrap();
        assert_eq!((v[0].repository.as_str(), v[0].tag.as_str(), v[0].size.as_str()), ("alpine", "latest", "8.46MB"));
    }

    #[test]
    fn real_inspect_is_array_and_empty_array_when_missing() {
        let v = parse_inspect("[{\"Id\":\"x\",\"State\":{\"Running\":true}}]\r\n").unwrap();
        assert_eq!(v[0]["State"]["Running"], true);
        assert!(parse_inspect("[]\r\n").unwrap().is_empty());
    }
}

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
    /// 使用中コンテナ数。解釈できなければ 0。
    pub fn container_count(&self) -> u32 {
        self.containers.trim().parse().unwrap_or(0)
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
        let v = serde_json::from_str(line).map_err(|source| ParseError::Line {
            line: i + 1,
            source,
        })?;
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
        assert_eq!(v[0].container_count(), 2);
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
}

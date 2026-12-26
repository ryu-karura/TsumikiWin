//! コンテナの作成・実行と、端末の終了の表示。

use serde_json::Value;
use wslc_commands::RunSpec;

/// タグ・ダイジェストと、Docker Hub の省略できる部分を除いたイメージ名。
pub fn image_repo(image: &str) -> &str {
    let s = image.trim().split('@').next().unwrap_or("");
    // 最後の `/` より前の `:` はレジストリのポート
    let s = match s.rfind(':') {
        Some(i) if !s[i..].contains('/') => &s[..i],
        _ => s,
    };
    let s = s.strip_prefix("docker.io/").unwrap_or(s);
    s.strip_prefix("library/").unwrap_or(s)
}

/// 同じイメージ（タグ違いを含む）の設定を先頭に寄せる。それぞれの中の順番は変えない。
pub fn same_image_first(mut list: Vec<Value>, image: &str) -> Vec<Value> {
    if !image.is_empty() {
        list.sort_by_key(|x| image_repo(x["spec"]["image"].as_str().unwrap_or("")) != image_repo(image));
    }
    list
}

/// 作成・実行の入力欄の値。複数の値を取る欄は 1 行 1 件。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RunInput {
    pub image: String,
    pub name: String,
    pub ports: String,
    pub volumes: String,
    pub env: String,
    pub command: String,
    pub restart: String,
    pub cpus: String,
    pub memory: String,
    pub gpus: bool,
    pub rm: bool,
}

/// 入力欄の行（空行は除く）。
pub fn lines(s: &str) -> Vec<String> {
    s.lines().map(str::trim).filter(|l| !l.is_empty()).map(String::from).collect()
}

impl RunInput {
    /// 保存された実行設定（`RunSpec`）を入力欄の値にする。
    pub fn from_spec(spec: &Value) -> Self {
        let s: RunSpec = serde_json::from_value(spec.clone()).unwrap_or_default();
        Self {
            image: s.image,
            name: s.name.unwrap_or_default(),
            ports: s.ports.join("\n"),
            volumes: s.volumes.join("\n"),
            env: s.env.join("\n"),
            command: s.command.join("\n"),
            restart: s.restart.unwrap_or_default(),
            cpus: s.cpus.unwrap_or_default(),
            memory: s.memory.unwrap_or_default(),
            gpus: s.gpus,
            rm: s.rm,
        }
    }

    /// 送る実行設定と、指定から外した環境変数の名前（[`split_env`]）。
    pub fn to_spec(&self, masked: &[String]) -> (RunSpec, Vec<String>) {
        let opt = |s: &str| Some(s.trim().to_string()).filter(|s| !s.is_empty());
        let (env, unfilled) = split_env(lines(&self.env), masked);
        let spec = RunSpec {
            image: self.image.trim().to_string(),
            name: opt(&self.name),
            ports: lines(&self.ports),
            volumes: lines(&self.volumes),
            env,
            restart: opt(&self.restart),
            pull: None,
            rm: self.rm,
            gpus: self.gpus,
            cpus: opt(&self.cpus),
            memory: opt(&self.memory),
            command: lines(&self.command),
        };
        (spec, unfilled)
    }
}

/// 環境変数の行を、送る行と、指定から外す変数名に分ける。履歴に値を残していない変数が空のままなら外す
/// （空の値でイメージの既定値を上書きしないため）。
pub fn split_env(env: Vec<String>, masked: &[String]) -> (Vec<String>, Vec<String>) {
    let mut unfilled = vec![];
    let kept = env
        .into_iter()
        .filter(|line| match line.strip_suffix('=') {
            Some(name) if masked.iter().any(|m| m == name) => {
                unfilled.push(name.to_string());
                false
            }
            _ => true,
        })
        .collect();
    (kept, unfilled)
}

/// 終了の表示。シェルが無いイメージでは起動直後に終わるため、別のシェルを案内する。
pub fn exit_text(code: Option<u64>) -> String {
    match code {
        Some(0) => "終了しました".into(),
        Some(c @ (126 | 127)) => {
            format!("終了しました（終了コード {c}）。シェルが無いイメージの可能性があります。別のシェルを選んでください")
        }
        Some(c) => format!("終了しました（終了コード {c}）"),
        None => "ターミナルを起動できませんでした".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn same_image_ignores_tag_and_keeps_order() {
        assert_eq!(image_repo("localhost:5000/a/b:1"), "localhost:5000/a/b");
        assert_eq!(image_repo("localhost:5000/a"), "localhost:5000/a");
        assert_eq!(image_repo("docker.io/library/nginx@sha256:00"), "nginx");
        let of = |i: &str| json!({ "spec": { "image": i } });
        let list = same_image_first(vec![of("redis"), of("nginx:1"), of("db"), of("nginx")], "nginx:latest");
        assert_eq!(list, [of("nginx:1"), of("nginx"), of("redis"), of("db")]);
    }

    #[test]
    fn exit_text_suggests_another_shell_only_when_missing() {
        assert_eq!(exit_text(Some(0)), "終了しました");
        assert_eq!(exit_text(Some(130)), "終了しました（終了コード 130）");
        assert!(exit_text(Some(127)).contains("別のシェル"));
        assert!(exit_text(None).contains("起動できません"));
    }

    #[test]
    fn run_input_round_trip() {
        let spec = json!({ "image": "nginx", "name": "web", "ports": ["80:80"], "env": ["A=", "B=1"], "rm": true });
        let input = RunInput::from_spec(&spec);
        let (out, unfilled) = input.to_spec(&["A".to_string()]);
        assert_eq!((out.image.as_str(), out.name.as_deref(), out.rm), ("nginx", Some("web"), true));
        assert_eq!((out.env, unfilled), (vec!["B=1".to_string()], vec!["A".to_string()]));
    }

    #[test]
    fn unfilled_masked_env_is_dropped() {
        let lines = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let (kept, dropped) = split_env(lines(&["A=", "B=x", "C=", "D="]), &lines(&["A", "B", "D"]));
        // 値を入れた B と、もともと空の C は残す
        assert_eq!((kept, dropped), (lines(&["B=x", "C="]), lines(&["A", "D"])));
    }
}

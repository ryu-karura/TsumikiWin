//! コンテナの作成・実行と、端末の終了の表示。

use serde_json::Value;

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
    fn unfilled_masked_env_is_dropped() {
        let lines = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let (kept, dropped) = split_env(lines(&["A=", "B=x", "C=", "D="]), &lines(&["A", "B", "D"]));
        // 値を入れた B と、もともと空の C は残す
        assert_eq!((kept, dropped), (lines(&["B=x", "C="]), lines(&["A", "D"])));
    }
}

//! 実行テンプレートのファイルの読み取り。画面アプリ（`tsumikiwin-desktop`）も同じファイルを読み込む。

use serde_json::Value;

/// テンプレートのファイル（リポジトリの `templates/*.json`）を読む。
/// 入力欄に入らない項目を黙って捨てないように、項目名と型を検査する。
pub fn parse_template(text: &str) -> Result<Value, String> {
    const TEXT: &str = "改行を含まない文字列";
    const LIST: &str = "文字列の配列（1 件に改行を含めない）";
    const FLAG: &str = "true か false";
    let check = |v: &Value, prefix: &str, known: &[(&str, &'static str)]| -> Result<(), String> {
        let o = v
            .as_object()
            .ok_or_else(|| format!("{}は {{ }} で囲んだ形にしてください", if prefix.is_empty() { "全体" } else { "spec " }))?;
        for (k, v) in o {
            let Some((_, want)) = known.iter().find(|(n, _)| n == k) else {
                let names = known.iter().map(|(n, _)| *n).collect::<Vec<_>>().join("、");
                return Err(format!("{prefix}{k} は使えない項目です。使える項目: {names}"));
            };
            // 複数行の入力欄では改行が件の区切りになる
            let one_line = |x: &Value| x.as_str().is_some_and(|s| !s.contains(['\n', '\r']));
            let ok = match *want {
                TEXT => one_line(v),
                LIST => v.as_array().is_some_and(|a| a.iter().all(one_line)),
                FLAG => v.is_boolean(),
                _ => true,
            };
            // null は省略と同じ
            if !ok && !v.is_null() {
                return Err(format!("{prefix}{k} は{want}で書いてください"));
            }
        }
        Ok(())
    };
    let v: Value =
        serde_json::from_str(text.trim_start_matches('\u{feff}')).map_err(|e| format!("JSON として読めません（{} 行目）", e.line()))?;
    check(&v, "", &[("name", TEXT), ("steps", LIST), ("spec", "")])?;
    let spec = [
        ("image", TEXT),
        ("name", TEXT),
        ("ports", LIST),
        ("volumes", LIST),
        ("env", LIST),
        ("restart", TEXT),
        ("command", LIST),
        ("cpus", TEXT),
        ("memory", TEXT),
        ("gpus", FLAG),
        ("rm", FLAG),
    ];
    check(&v["spec"], "spec.", &spec)?;
    if v["spec"]["image"].as_str().is_none_or(|i| i.trim().is_empty()) {
        return Err("spec.image にイメージを書いてください".into());
    }
    Ok(v)
}

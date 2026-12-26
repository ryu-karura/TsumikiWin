//! イメージの状態の表示。API の `in_use` は、使用中か分からないとき（docker の版による）に `null` になる。

use serde_json::Value;

/// 一覧の「状態」。
pub fn state_label(image: &Value) -> &'static str {
    match (image["dangling"] == true, image["in_use"].as_bool()) {
        (true, _) => "dangling",
        (_, Some(true)) => "使用中",
        (_, Some(false)) => "未使用",
        (_, None) => "不明",
    }
}

/// ホームに出す未使用の件数。
pub fn unused_note(images: &[Value]) -> String {
    let unused = images.iter().filter(|r| r["in_use"] == false).count();
    match images.iter().filter(|r| r["in_use"].is_null()).count() {
        0 => format!("未使用 {unused} 件"),
        unknown => format!("未使用 {unused} 件・不明 {unknown} 件"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn unknown_usage_is_not_shown_as_unused() {
        let image = |dangling: bool, in_use: Value| json!({ "dangling": dangling, "in_use": in_use });
        let v = [image(false, json!(true)), image(false, json!(false)), image(false, json!(null)), image(true, json!(null))];
        assert_eq!(v.each_ref().map(state_label), ["使用中", "未使用", "不明", "dangling"]);
        assert_eq!(unused_note(&v), "未使用 1 件・不明 2 件");
        assert_eq!(unused_note(&v[..2]), "未使用 1 件");
    }
}

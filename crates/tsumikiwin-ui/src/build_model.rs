//! イメージのビルドの入力の補助。画面アプリ（`tsumikiwin-desktop`）も同じファイルを読み込む。

/// エクスプローラーの「パスのコピー」で付く引用符を外す。
pub fn path_of(s: &str) -> String {
    s.trim().trim_matches('"').to_string()
}

/// 名前から秘密と思われるビルド引数。値がイメージの履歴に残るため、シークレットを勧める。
pub fn suspicious_args(args: &[String]) -> Vec<String> {
    const WORDS: [&str; 6] = ["TOKEN", "PASSWORD", "PASSWD", "SECRET", "KEY", "CREDENTIAL"];
    args.iter()
        .map(|a| a.split('=').next().unwrap_or("").to_string())
        .filter(|n| WORDS.iter().any(|w| n.to_ascii_uppercase().contains(w)))
        .collect()
}

/// Dockerfile での受け取り方の例。ファイルはパスで、値と環境変数は環境変数で受け取る。
pub fn dockerfile_example(id: &str, kind: &str) -> String {
    let id = if id.is_empty() { "ID" } else { id };
    if kind == "file" {
        format!("RUN --mount=type=secret,id={id} \\\n    コマンド  # /run/secrets/{id} を読む")
    } else {
        let mut name: String = id.chars().map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_uppercase() } else { '_' }).collect();
        if name.starts_with(|c: char| c.is_ascii_digit()) {
            name.insert(0, '_');
        }
        format!("RUN --mount=type=secret,id={id},env={name} \\\n    コマンド  # 環境変数 {name} を読む")
    }
}

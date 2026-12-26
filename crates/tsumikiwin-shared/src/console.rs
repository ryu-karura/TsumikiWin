//! コンソールの表示の文言。Web UI と画面アプリで共有する。

/// 画面名（`X-TSW-Screen`）の表示名。
pub fn screen_label(s: &str) -> &'static str {
    match s {
        "home" => "ホーム",
        "map" => "接続図",
        "containers" => "コンテナ",
        "images" => "イメージ",
        "volumes" => "ボリューム",
        "secrets" => "シークレット",
        "networks" => "ネットワーク",
        "jobs" => "ジョブ",
        "remote" => "接続先",
        "service" => "サービス",
        "settings" => "設定",
        "autostart" => "自動起動",
        "schedule" => "スケジュール",
        _ => "その他",
    }
}

pub fn kind_label(k: &str) -> &'static str {
    match k {
        "query" => "取得",
        "action" => "操作",
        "job" => "ジョブ",
        "stream" => "ログ",
        "terminal" => "端末",
        "autostart" => "自動起動",
        "schedule" => "スケジュール",
        _ => "",
    }
}

/// タブの見出し用の短いコマンド（`wslc` と `--format json` などのオプションを省く）。
pub fn short_command(cmd: &str) -> String {
    let parts: Vec<&str> = cmd.split_whitespace().skip(1).collect();
    let mut out = Vec::new();
    let mut skip_value = false;
    for p in parts {
        if skip_value {
            skip_value = false;
            continue;
        }
        if p.starts_with('-') {
            skip_value = matches!(
                p,
                "--format" | "--time" | "--timeout" | "--tail" | "--name" | "-p" | "--publish" | "-e" | "--env" | "-v" | "--volume"
            );
            continue;
        }
        out.push(p);
    }
    let s = out.join(" ");
    if s.chars().count() > 28 {
        format!("{}…", s.chars().take(27).collect::<String>())
    } else {
        s
    }
}

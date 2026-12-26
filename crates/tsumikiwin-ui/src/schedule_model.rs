//! スケジュールの表示の文言と見本。画面アプリ（`tsumikiwin-desktop`）も同じファイルを読み込む。

use serde_json::{json, Value};

pub const WEEKDAYS: [&str; 7] = ["日", "月", "火", "水", "木", "金", "土"];

/// 手順の種類（値、名前）。
pub const OPS: [(&str, &str); 7] = [
    ("start", "コンテナを起動"),
    ("stop", "コンテナを停止"),
    ("restart", "コンテナを再起動"),
    ("confirm", "状態を確認（なるまで待つ）"),
    ("exec", "コマンドを実行"),
    ("check", "変化を確認"),
    ("backup", "ボリュームをバックアップ"),
];

/// 手順の短い説明（一覧）。
pub fn step_label(s: &Value) -> String {
    let t = |k: &str| s[k].as_str().unwrap_or("").to_string();
    let c = t("container");
    let body = match s["op"].as_str().unwrap_or("") {
        "start" => format!("{c} を起動"),
        "stop" => format!("{c} を停止"),
        "restart" => format!("{c} を再起動"),
        "confirm" => format!("{c} の{}を確認", if s["running"] == true { "起動" } else { "停止" }),
        "exec" => format!("{c} で {}", t("command")),
        "check" => format!("{c} の変化を確認：{}", t("command")),
        "backup" => format!("{} を {} へバックアップ", t("volume"), t("dir")),
        _ => String::new(),
    };
    match s["run"].as_str().unwrap_or("ok") {
        "changed" => format!("変化があれば、{body}"),
        "always" => format!("必ず、{body}"),
        _ => body,
    }
}

/// 見本の手順。コンテナ・ボリューム・フォルダは利用者が入れる。
pub fn sample(kind: &str) -> (&'static str, Vec<Value>) {
    match kind {
        "backup" => (
            "データベースのバックアップ",
            vec![
                json!({ "op": "stop" }),
                json!({ "op": "confirm", "running": false, "timeout_min": 2 }),
                json!({ "op": "backup", "keep": 7 }),
                json!({ "op": "start", "run": "always" }),
            ],
        ),
        _ => (
            "証明書の更新を反映",
            vec![
                json!({ "op": "check", "command": "cat /etc/letsencrypt/live/*/fullchain.pem", "timeout_min": 1 }),
                json!({ "op": "exec", "command": "nginx -t && nginx -s reload", "run": "changed", "timeout_min": 1 }),
            ],
        ),
    }
}

pub fn outcome_label(o: &str) -> &'static str {
    match o {
        "running" => "実行中",
        "success" => "成功",
        "failure" => "失敗",
        "cancelled" => "取消",
        "skipped" => "見送り",
        "interrupted" => "中断",
        _ => "—",
    }
}

/// 実行の間隔の説明。
pub fn when_label(w: &Value) -> String {
    let time = w["time"].as_str().unwrap_or("");
    match w["kind"].as_str().unwrap_or("") {
        "interval" => match w["minutes"].as_u64().unwrap_or(0) {
            m if m > 0 && m % 60 == 0 => format!("{} 時間ごと", m / 60),
            m => format!("{m} 分ごと"),
        },
        "weekly" => {
            let days: Vec<usize> =
                w["days"].as_array().map(|a| a.iter().filter_map(|d| d.as_u64().map(|d| d as usize)).collect()).unwrap_or_default();
            if days.len() == 7 {
                format!("毎日 {time}")
            } else {
                let names: Vec<_> = WEEKDAYS.iter().enumerate().filter(|(i, _)| days.contains(i)).map(|(_, n)| *n).collect();
                format!("毎週 {} {time}", names.join("・"))
            }
        }
        "monthly" => format!("毎月 {} 日 {time}", w["day"]),
        "once" => format!("1 回だけ {}", w["at"].as_str().unwrap_or("").replace('T', " ")),
        _ => String::new(),
    }
}

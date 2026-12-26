//! スケジュールの表示の文言と見本。Web UI と画面アプリで共有する。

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

/// 手順の入力欄の値。種類を切り替えても失わないように、すべて文字列で持つ。
#[derive(Debug, Clone, PartialEq)]
pub struct StepInput {
    pub op: String,
    pub run: String,
    pub container: String,
    /// `running` / `stopped`
    pub state: String,
    pub command: String,
    pub volume: String,
    pub dir: String,
    pub keep: String,
    pub image: String,
    pub timeout: String,
}

fn num(s: &str) -> u32 {
    s.trim().parse().unwrap_or(0)
}

impl StepInput {
    /// 保存された手順（や見本）から。無い項目は既定値。
    pub fn from_json(s: &Value) -> Self {
        let t = |k: &str, d: &str| s[k].as_str().unwrap_or(d).to_string();
        let n = |k: &str, d: u64| s[k].as_u64().unwrap_or(d).to_string();
        Self {
            op: t("op", "start"),
            run: t("run", "ok"),
            container: t("container", ""),
            state: if s["running"] == true { "running" } else { "stopped" }.into(),
            command: t("command", ""),
            volume: t("volume", ""),
            dir: t("dir", ""),
            keep: n("keep", 0),
            image: t("image", ""),
            timeout: n("timeout_min", 60),
        }
    }

    /// API に送る形。手順の種類が使う項目だけを入れる。
    pub fn to_json(&self) -> Value {
        let op = self.op.trim();
        let mut v = json!({ "op": op, "run": self.run.trim(), "timeout_min": num(&self.timeout) });
        if op == "backup" {
            v["volume"] = json!(self.volume.trim());
            v["dir"] = json!(self.dir.trim());
            v["keep"] = json!(num(&self.keep));
            v["image"] = json!(self.image.trim());
        } else {
            v["container"] = json!(self.container.trim());
        }
        match op {
            "exec" | "check" => v["command"] = json!(self.command.trim()),
            "confirm" => v["running"] = json!(self.state.trim() == "running"),
            _ => {}
        }
        v
    }
}

/// 「いつ実行するか」の入力欄の値から、API に送る形を作る。`days` は曜日（0 = 日曜）。
pub fn when_json(kind: &str, minutes: &str, day: &str, days: &[u64], time: &str, at: &str) -> Value {
    match kind {
        "interval" => json!({ "kind": "interval", "minutes": num(minutes) }),
        "monthly" => json!({ "kind": "monthly", "day": num(day).min(99), "time": time.trim() }),
        "once" => json!({ "kind": "once", "at": at.trim() }),
        _ => json!({ "kind": "weekly", "days": days, "time": time.trim() }),
    }
}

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

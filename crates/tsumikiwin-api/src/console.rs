//! 画面下のコンソール：このユーザーが画面操作で実行した wslc コマンドと結果の記録（メモリ上のみ）。
//!
//! - 記録の単位はユーザーと権限（SID・昇格）ごと。他のユーザーの記録は見えない
//! - コマンドは `display_redacted`（`--env` などの値を伏せた形）。パスワードは標準入力で渡すため現れない
//! - 出力は先頭だけ残す（`OUTPUT_LIMIT`）。件数は `CAPACITY` まで。サービスの再起動で消える
//! - リソース使用量の定期収集（`metrics`）は記録しない（10 秒ごとに増えて読めなくなるため）。接続図の `inspect`（`map`）は、同じ理由と、環境変数の値を含むため記録しない

use crate::session::Session;
use serde::Serialize;
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};
use wslc_runner::{CommandKind, CommandResult, WslcCommand};

tokio::task_local! {
    /// 要求を出した画面（`X-TSW-Screen` ヘッダー、WebSocket は `?screen=`）。`http::guard` が要求ごとに設定する
    pub static SCREEN: String;
}

/// 画面名として受け付ける形（英小文字・数字・`-`、20 文字まで）。それ以外は空にする。
pub fn sanitize_screen(s: &str) -> String {
    if !s.is_empty() && s.len() <= 20 && s.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-') {
        s.to_string()
    } else {
        String::new()
    }
}

pub(crate) fn current_screen() -> String {
    SCREEN.try_with(|s| s.clone()).unwrap_or_default()
}

/// 1 ユーザーあたりの保持件数
pub const CAPACITY: usize = 300;
/// 1 件あたりの出力の保持文字数
pub const OUTPUT_LIMIT: usize = 4000;

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Entry {
    /// 記録の ID（変わらない）。画面はこれで実行中の行を結果に置き換える
    pub id: u64,
    /// 追加・更新の番号（更新のたびに増える）
    pub seq: u64,
    /// UNIX ミリ秒（開始時刻）
    pub t: u64,
    /// `query`（一覧・詳細）/ `action`（起動・停止など）/ `job`（pull・build など）/ `stream`（ログ・イベント）/ `terminal`（対話端末）/ `autostart` / `schedule`
    pub kind: &'static str,
    pub command: String,
    /// `running` / `success` / `failure` / `partial_failure` / `timeout` / `cancelled` / `launch_error` / `stream_start`
    pub outcome: String,
    pub exit_code: Option<u32>,
    pub ms: u64,
    /// 標準出力と標準エラー（先頭だけ）
    pub output: String,
    pub truncated: bool,
    /// 要求を出した画面（`containers` など）。画面は同じ画面のタブだけを再利用する。自動起動は `autostart`、スケジュールは `schedule`
    pub screen: String,
    /// ジョブ（pull・build など）の ID。画面は実行中の出力を `/api/jobs/<id>/stream` で受け取る
    pub job_id: Option<String>,
}

#[derive(Default)]
pub struct ConsoleStore {
    next: AtomicU64,
    map: Mutex<HashMap<String, VecDeque<Entry>>>,
}

/// 記録のキー（ユーザーと権限ごと）。
pub fn key(sid: &str, elevated: bool) -> String {
    format!("{sid}|{elevated}")
}
pub fn key_of(s: &Session) -> String {
    key(&s.scope(), s.user.elevated)
}

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

pub fn kind_name(k: CommandKind) -> &'static str {
    match k {
        CommandKind::Query => "query",
        CommandKind::Mutation => "action",
        CommandKind::Job { .. } => "job",
        CommandKind::Stream | CommandKind::Interactive => "stream",
    }
}

/// 出力を先頭 `OUTPUT_LIMIT` 文字に切り詰める。
fn clip(s: &str) -> (String, bool) {
    let s = s.trim_end();
    match s.char_indices().nth(OUTPUT_LIMIT) {
        Some((i, _)) => (s[..i].to_string(), true),
        None => (s.to_string(), false),
    }
}

pub(crate) fn join_output(stdout: &str, stderr: &str) -> String {
    match (stdout.trim().is_empty(), stderr.trim().is_empty()) {
        (_, true) => stdout.to_string(),
        (true, false) => stderr.to_string(),
        (false, false) => format!("{}\n{}", stdout.trim_end(), stderr),
    }
}

impl ConsoleStore {
    /// 実行開始を記録して番号を返す（終わったら `finish` で結果を入れる）。
    pub fn begin(&self, key: &str, kind: &'static str, cmd: &WslcCommand) -> u64 {
        self.begin_job(key, kind, cmd, None)
    }

    /// `begin` と同じ。ジョブの ID を添える。
    pub fn begin_job(&self, key: &str, kind: &'static str, cmd: &WslcCommand, job_id: Option<String>) -> u64 {
        let seq = self.next.fetch_add(1, Ordering::Relaxed) + 1;
        let e = Entry {
            id: seq,
            seq,
            t: now_ms(),
            kind,
            command: cmd.display_redacted(),
            outcome: if kind == "stream" { "stream_start".into() } else { "running".into() },
            exit_code: None,
            ms: 0,
            output: String::new(),
            truncated: false,
            screen: if matches!(kind, "autostart" | "schedule") { kind.into() } else { current_screen() },
            job_id,
        };
        let mut m = self.map.lock().unwrap();
        let q = m.entry(key.to_string()).or_default();
        q.push_back(e);
        while q.len() > CAPACITY {
            q.pop_front();
        }
        seq
    }

    /// 結果を入れる。番号を振り直して、画面の差分取得（`after`）で更新が届くようにする。
    pub fn finish(&self, key: &str, seq: u64, outcome: &str, exit_code: Option<u32>, ms: u64, output: &str) {
        let new_seq = self.next.fetch_add(1, Ordering::Relaxed) + 1;
        let (output, truncated) = clip(output);
        let mut m = self.map.lock().unwrap();
        let Some(q) = m.get_mut(key) else { return };
        let Some(i) = q.iter().position(|e| e.seq == seq) else { return };
        let mut e = q.remove(i).unwrap();
        e.seq = new_seq;
        e.outcome = outcome.to_string();
        e.exit_code = exit_code;
        e.ms = ms;
        e.output = output;
        e.truncated = truncated;
        q.push_back(e);
    }

    pub fn finish_result(&self, key: &str, seq: u64, r: &CommandResult) {
        self.finish(key, seq, r.outcome.as_str(), r.exit_code, r.elapsed.as_millis() as u64, &join_output(&r.stdout, &r.stderr));
    }

    /// `after` より後に追加・更新された記録（番号順）。
    pub fn since(&self, key: &str, after: u64) -> Vec<Entry> {
        let m = self.map.lock().unwrap();
        let mut v: Vec<Entry> = m.get(key).map(|q| q.iter().filter(|e| e.seq > after).cloned().collect()).unwrap_or_default();
        v.sort_by_key(|e| e.seq);
        v
    }

    pub fn clear(&self, key: &str) {
        self.map.lock().unwrap().remove(key);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use wslc_runner::Outcome;

    fn result(stdout: &str) -> CommandResult {
        CommandResult {
            ssh: None,
            outcome: Outcome::Success,
            exit_code: Some(0),
            stdout: stdout.into(),
            stderr: String::new(),
            per_target: vec![],
            elapsed: Duration::from_millis(12),
        }
    }

    #[test]
    fn begin_finish_since_and_capacity() {
        let c = ConsoleStore::default();
        let cmd = wslc_commands::container_list(true);
        let a = c.begin("u", "query", &cmd);
        assert_eq!(c.since("u", 0)[0].outcome, "running");
        c.finish_result("u", a, &result("web\n"));
        let v = c.since("u", 0);
        assert_eq!((v.len(), v[0].outcome.as_str(), v[0].output.as_str(), v[0].exit_code), (1, "success", "web", Some(0)));
        // 更新は新しい番号で届く
        assert!(v[0].seq > a);
        assert!(c.since("u", v[0].seq).is_empty());
        assert!(c.since("other", 0).is_empty());
        for _ in 0..CAPACITY + 5 {
            c.begin("u", "query", &cmd);
        }
        assert_eq!(c.since("u", 0).len(), CAPACITY);
        c.clear("u");
        assert!(c.since("u", 0).is_empty());
    }

    #[tokio::test]
    async fn screen_comes_from_request_scope() {
        let c = ConsoleStore::default();
        let cmd = wslc_commands::container_list(true);
        SCREEN.scope("containers".into(), async { c.begin("u", "query", &cmd) }).await;
        c.begin("u", "query", &cmd);
        c.begin("u", "autostart", &cmd);
        let v = c.since("u", 0);
        assert_eq!(v.iter().map(|e| e.screen.as_str()).collect::<Vec<_>>(), ["containers", "", "autostart"]);
        assert_eq!(sanitize_screen("images"), "images");
        assert_eq!(sanitize_screen("Bad<script>"), "");
    }

    #[test]
    fn output_is_clipped_and_env_is_redacted() {
        let c = ConsoleStore::default();
        let spec = wslc_commands::RunSpec { image: "nginx".into(), env: vec!["TOKEN=secret".into()], ..Default::default() };
        let cmd = wslc_commands::container_run(&spec, false).unwrap();
        let s = c.begin("u", "action", &cmd);
        c.finish_result("u", s, &result(&"x".repeat(OUTPUT_LIMIT + 10)));
        let e = &c.since("u", 0)[0];
        assert!(!e.command.contains("secret"), "{}", e.command);
        assert!(e.truncated && e.output.chars().count() == OUTPUT_LIMIT);
    }
}

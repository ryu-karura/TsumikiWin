//! コンテナのリソース使用量の定期収集と履歴（グラフ用）。
//!
//! - ログイン中のユーザーごとに、`container stats` をそのユーザーのトークンで一定間隔に実行して保存する。
//! - 履歴はメモリ上のリングバッファ（既定 10 秒間隔 × 360 点 = 1 時間）。サービス再起動で消える。
//! - セッションが期限切れ・ログアウトになると収集を止める（トークンを保持し続けない）。
//! - `stats` の値は単位付き文字列（`2.492MiB / 14.02GiB` など）なので、ここで数値に直す。

use crate::session::Session;
use crate::AppState;
use serde::Serialize;
use serde_json::Value;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};
use wslc_commands as c;
use wslc_runner::CancelToken;

#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct ContainerSample {
    pub id: String,
    pub name: String,
    /// CPU 使用率（%。1 コア使用で 100 を超えうる）
    pub cpu: f64,
    pub mem: u64,
    pub mem_limit: u64,
    pub net_rx: u64,
    pub net_tx: u64,
    pub blk_r: u64,
    pub blk_w: u64,
    pub pids: u64,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Sample {
    /// UNIX 秒
    pub t: u64,
    pub containers: Vec<ContainerSample>,
}

/// `"3.25%"` → 3.25
pub fn parse_percent(s: &str) -> f64 {
    s.trim().trim_end_matches('%').trim().parse().unwrap_or(0.0)
}

/// `"2.492MiB"` → バイト数。単位なしは B。
pub fn parse_size(s: &str) -> u64 {
    let t = s.trim();
    let split = t.find(|c: char| c.is_ascii_alphabetic()).unwrap_or(t.len());
    let (num, unit) = t.split_at(split);
    let n: f64 = num.trim().parse().unwrap_or(0.0);
    let mult: f64 = match unit.trim().to_ascii_lowercase().as_str() {
        "" | "b" => 1.0,
        "kb" => 1e3,
        "mb" => 1e6,
        "gb" => 1e9,
        "tb" => 1e12,
        "kib" => 1024.0,
        "mib" => 1024.0 * 1024.0,
        "gib" => 1024.0 * 1024.0 * 1024.0,
        "tib" => 1024.0 * 1024.0 * 1024.0 * 1024.0,
        _ => 1.0,
    };
    (n * mult).round() as u64
}

/// `"1.52MB / 0B"` → (1520000, 0)
pub fn parse_pair(s: &str) -> (u64, u64) {
    let mut it = s.splitn(2, '/');
    (parse_size(it.next().unwrap_or("")), parse_size(it.next().unwrap_or("")))
}

fn text(v: &Value, k: &str) -> String {
    match &v[k] {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        o => o.to_string(),
    }
}

/// `container stats --format json` の 1 行を数値化する。
pub fn parse_stats_row(v: &Value) -> ContainerSample {
    let (mem, mem_limit) = parse_pair(&text(v, "MemUsage"));
    let (net_rx, net_tx) = parse_pair(&text(v, "NetIO"));
    let (blk_r, blk_w) = parse_pair(&text(v, "BlockIO"));
    ContainerSample {
        id: text(v, "ID"),
        name: text(v, "Name"),
        cpu: parse_percent(&text(v, "CPUPerc")),
        mem,
        mem_limit,
        net_rx,
        net_tx,
        blk_r,
        blk_w,
        pids: text(v, "PIDs").trim().parse().unwrap_or(0),
    }
}

#[derive(Default)]
pub struct MetricsStore {
    data: Mutex<HashMap<String, VecDeque<Sample>>>,
    active: Mutex<HashSet<String>>,
}

impl MetricsStore {
    pub fn push(&self, key: &str, s: Sample, cap: usize) {
        let mut d = self.data.lock().unwrap();
        let q = d.entry(key.to_string()).or_default();
        q.push_back(s);
        while q.len() > cap {
            q.pop_front();
        }
    }
    pub fn history(&self, key: &str) -> Vec<Sample> {
        self.data.lock().unwrap().get(key).map(|q| q.iter().cloned().collect()).unwrap_or_default()
    }
    fn try_activate(&self, key: &str) -> bool {
        self.active.lock().unwrap().insert(key.to_string())
    }
    fn deactivate(&self, key: &str) {
        self.active.lock().unwrap().remove(key);
    }
}

/// 履歴のキー（ユーザーと権限ごとに別の wslc セッションなので分ける）。
pub fn key_of(s: &Session) -> String {
    format!("{}|{}", s.user.account.to_lowercase(), s.user.elevated)
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// そのユーザーの収集タスクが動いていなければ起動する。
pub fn ensure_collector(state: &Arc<AppState>, session: &Session) {
    let key = key_of(session);
    if !state.metrics.try_activate(&key) {
        return;
    }
    let state = state.clone();
    let sid = session.id.clone();
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(state.cfg.metrics_interval);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tick.tick().await;
            // セッションが生きている間だけ収集する。peek は最終操作時刻を更新しない（収集で期限を延ばさない）。
            let Some(s) = state.sessions.peek(&sid) else { break };
            let Ok(_permit) = s.limiter.clone().try_acquire_owned() else { continue };
            let Ok(cmd) = c::container_stats(&[]) else { continue };
            let r = state.exec.run(&s.user.identity, cmd, CancelToken::new()).await;
            if !r.outcome.is_ok() {
                continue;
            }
            let rows: Vec<Value> = wslc_model::parse_list(&r.stdout).unwrap_or_default();
            let containers = rows.iter().map(parse_stats_row).collect();
            state.metrics.push(&key_of(&s), Sample { t: now(), containers }, state.cfg.metrics_capacity);
        }
        state.metrics.deactivate(&key);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn units() {
        assert_eq!(parse_size("682B"), 682);
        assert_eq!(parse_size("1.52MB"), 1_520_000);
        assert_eq!(parse_size("2.492MiB"), 2_613_051);
        assert_eq!(parse_size("14.02GiB"), 15_053_860_372);
        assert_eq!(parse_size("0B"), 0);
        assert_eq!(parse_size("garbage"), 0);
        assert_eq!(parse_percent("3.25%"), 3.25);
        assert_eq!(parse_pair("1.52MB / 0B"), (1_520_000, 0));
    }

    #[test]
    fn real_row() {
        let v: Value = serde_json::from_str(
            r#"{"BlockIO":"1.52MB / 0B","CPUPerc":"0.00%","ID":"9cd8","MemPerc":"0.02%","MemUsage":"2.492MiB / 14.02GiB","Name":"tsw-facts-probe","NetIO":"682B / 0B","PIDs":1}"#,
        )
        .unwrap();
        let s = parse_stats_row(&v);
        assert_eq!((s.name.as_str(), s.pids, s.net_rx, s.mem_limit), ("tsw-facts-probe", 1, 682, 15_053_860_372));
    }

    #[test]
    fn ring_buffer_is_capped() {
        let m = MetricsStore::default();
        for t in 0..5 {
            m.push("k", Sample { t, containers: vec![] }, 3);
        }
        let h = m.history("k");
        assert_eq!(h.iter().map(|s| s.t).collect::<Vec<_>>(), [2, 3, 4]);
        assert!(m.history("other").is_empty());
    }
}

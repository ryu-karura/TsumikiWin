//! コンテナの使用量：一覧の列と、ホームのグラフの系列。

use serde_json::Value;

/// `/containers/stats` の行から、一覧の「CPU」「メモリ」「PID」を作る。行が無ければ `—`。
pub fn cells(rows: &[Value], id: &str) -> [String; 3] {
    let row = rows.iter().find(|r| r["ID"].as_str() == Some(id));
    let get = |k: &str| row.and_then(|r| r[k].as_str()).filter(|s| !s.is_empty()).unwrap_or("—").to_string();
    let mem = match (get("MemUsage"), get("MemPerc")) {
        (u, p) if p == "—" => u,
        (u, p) => format!("{u}（{p}）"),
    };
    [get("CPUPerc"), mem, get("PIDs")]
}

/// グラフに出すコンテナ名（新しい記録にあるものから `limit` 個）。
pub fn names(samples: &[Value], limit: usize) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for s in samples.iter().rev() {
        for c in s["containers"].as_array().into_iter().flatten() {
            let n = c["name"].as_str().unwrap_or("").to_string();
            if !n.is_empty() && !out.contains(&n) && out.len() < limit {
                out.push(n);
            }
        }
    }
    out
}

fn value_of(sample: &Value, name: &str, key: &str) -> f64 {
    sample["containers"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|c| c["name"].as_str() == Some(name))
        .and_then(|c| c[key].as_f64())
        .unwrap_or(0.0)
}

/// 記録ごとの値（`cpu`・`mem`）。
pub fn series(samples: &[Value], name: &str, key: &str) -> Vec<f64> {
    samples.iter().map(|s| value_of(s, name, key)).collect()
}

/// ネットワークはカウンタの累計なので、前の記録との差を秒あたりに直す（件数は 1 つ少ない）。
pub fn net_rate(samples: &[Value], name: &str) -> Vec<f64> {
    let total = |s: &Value| value_of(s, name, "net_rx") + value_of(s, name, "net_tx");
    samples
        .windows(2)
        .map(|w| {
            let dt = w[1]["t"].as_u64().unwrap_or(0).saturating_sub(w[0]["t"].as_u64().unwrap_or(0)).max(1);
            ((total(&w[1]) - total(&w[0])) / dt as f64).max(0.0)
        })
        .collect()
}

pub fn fmt_bytes(b: f64) -> String {
    const U: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut v = b.max(0.0);
    let mut i = 0;
    while v >= 1024.0 && i < U.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 || v >= 100.0 {
        format!("{:.0} {}", v, U[i])
    } else {
        format!("{:.1} {}", v, U[i])
    }
}

pub fn fmt_percent(v: f64) -> String {
    if v >= 10.0 {
        format!("{v:.0}%")
    } else {
        format!("{v:.1}%")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn series_and_cells() {
        let samples = [
            json!({ "t": 0, "containers": [{ "name": "a", "net_rx": 0.0, "net_tx": 0.0 }] }),
            json!({ "t": 10, "containers": [{ "name": "b", "net_rx": 50.0, "net_tx": 50.0 }] }),
        ];
        assert_eq!(names(&samples, 6), ["b", "a"]);
        assert_eq!(net_rate(&samples, "b"), [10.0]);
        let rows = [json!({ "ID": "x", "CPUPerc": "1%", "MemUsage": "2MiB", "MemPerc": "3%", "PIDs": "4" })];
        assert_eq!(cells(&rows, "x"), ["1%", "2MiB（3%）", "4"]);
        assert_eq!(cells(&rows, "y"), ["—", "—", "—"]);
    }
}

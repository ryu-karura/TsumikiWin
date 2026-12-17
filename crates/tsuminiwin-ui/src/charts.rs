//! SVG の折れ線グラフ（外部ライブラリなし）。モックの見た目（design/mockup）に合わせる。

use leptos::prelude::*;
use serde_json::Value;

pub const COLORS: [&str; 6] = ["#4778c7", "#7eb9b0", "#d98f2b", "#8a6fd1", "#c4566b", "#5aa05a"];

#[derive(Clone, PartialEq)]
pub struct Series {
    pub name: String,
    pub color: &'static str,
    pub values: Vec<f64>,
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

/// 目盛りが読みやすい上限（1・2・5 × 10^n）に切り上げる。
pub fn nice_max(v: f64) -> f64 {
    if v <= 0.0 || !v.is_finite() {
        return 1.0;
    }
    let e = 10f64.powf(v.log10().floor());
    let m = v / e;
    let n = if m <= 1.0 {
        1.0
    } else if m <= 2.0 {
        2.0
    } else if m <= 5.0 {
        5.0
    } else {
        10.0
    };
    n * e
}

/// 出現順にコンテナ名を集める（最大 `limit` 件）。
pub fn names_of(samples: &[Value], limit: usize) -> Vec<String> {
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

pub fn value_of(sample: &Value, name: &str, key: &str) -> f64 {
    sample["containers"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|c| c["name"].as_str() == Some(name))
        .and_then(|c| c[key].as_f64())
        .unwrap_or(0.0)
}

#[component]
pub fn LineChart(series: Vec<Series>, ts: Vec<u64>, fmt: fn(f64) -> String, min_max: f64) -> impl IntoView {
    const W: f64 = 640.0;
    const H: f64 = 170.0;
    const X0: f64 = 64.0;
    const X1: f64 = 628.0;
    const Y0: f64 = 12.0;
    const Y1: f64 = 128.0;
    let n = ts.len();
    if n < 2 || series.is_empty() {
        return view! { <div class="empty">"データ収集中です。数十秒後にグラフが表示されます。"</div> }.into_any();
    }
    let peak = series.iter().flat_map(|s| s.values.iter().copied()).fold(0.0_f64, f64::max);
    let ymax = nice_max(peak.max(min_max));
    let x = |i: usize| X0 + (X1 - X0) * i as f64 / (n - 1) as f64;
    let y = |v: f64| Y1 - (Y1 - Y0) * (v / ymax).clamp(0.0, 1.0);
    let single = series.len() == 1;
    let span = ts[n - 1].saturating_sub(ts[0]);
    let x_label = |secs: u64| {
        if secs == 0 {
            "現在".to_string()
        } else if secs >= 90 {
            format!("-{}分", (secs as f64 / 60.0).round() as u64)
        } else {
            format!("-{secs}秒")
        }
    };
    let grid: Vec<_> = (0..=4)
        .map(|i| {
            let v = ymax * i as f64 / 4.0;
            let yy = y(v);
            view! {
                <path d=format!("M{X0} {yy:.1}H{X1}") stroke="#edf0f4"/>
                <text x=X0 - 6.0 y=yy + 3.0 text-anchor="end" fill="#8995a5" font-size="10">{fmt(v)}</text>
            }
        })
        .collect();
    let ticks: Vec<_> = [0usize, (n - 1) / 2, n - 1]
        .into_iter()
        .map(|i| {
            let secs = ts[n - 1].saturating_sub(ts[i]);
            let anchor = if i == 0 {
                "start"
            } else if i == n - 1 {
                "end"
            } else {
                "middle"
            };
            view! { <text x=x(i) y=H - 8.0 text-anchor=anchor fill="#8995a5" font-size="10">{x_label(secs)}</text> }
        })
        .collect();
    let lines: Vec<_> = series
        .iter()
        .map(|s| {
            let pts: Vec<String> = s.values.iter().enumerate().take(n).map(|(i, v)| format!("{:.1} {:.1}", x(i), y(*v))).collect();
            let line = format!("M{}", pts.join(" L"));
            let area = format!("{line} L{:.1} {Y1} L{X0} {Y1}Z", x(pts.len() - 1));
            let color = s.color;
            view! {
                {single.then(|| view! { <path d=area fill=color opacity=".10"/> })}
                <path d=line fill="none" stroke=color stroke-width="2.5" stroke-linecap="round" stroke-linejoin="round"/>
            }
        })
        .collect();
    let legend: Vec<_> =
        series.iter().map(|s| view! { <span><i style=format!("background:{}", s.color)></i>{s.name.clone()}</span> }).collect();
    let _ = span;
    view! {
        <svg class="chart" viewBox=format!("0 0 {W} {H}") role="img">{grid}{lines}{ticks}</svg>
        <div class="legend">{legend}</div>
    }
    .into_any()
}

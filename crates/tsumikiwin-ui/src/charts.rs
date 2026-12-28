//! SVG の折れ線グラフ（外部ライブラリなし）。モックの見た目（design/mockup）に合わせる。

use leptos::prelude::*;
pub use tsumikiwin_shared::stats::{fmt_bytes, fmt_percent};

/// 系列の色。白い背景で見え、色覚の違いがあっても隣どうしを見分けられる組。順番も含めて決めている。
pub const COLORS: [&str; 6] = ["#2563b8", "#c2620a", "#00897b", "#7048c0", "#5c8a1c", "#b8286a"];

#[derive(Clone, PartialEq)]
pub struct Series {
    pub name: String,
    pub color: &'static str,
    pub values: Vec<f64>,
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

#[component]
pub fn LineChart(series: Vec<Series>, ts: Vec<u64>, fmt: fn(f64) -> String, min_max: f64) -> impl IntoView {
    let n = ts.len();
    if n < 2 || series.is_empty() {
        return view! { <div class="empty">"データ収集中です。数十秒後にグラフが表示されます。"</div> }.into_any();
    }
    let peak = series.iter().flat_map(|s| s.values.iter().copied()).fold(0.0_f64, f64::max);
    let ymax = nice_max(peak.max(min_max));
    // 図の中の位置（0〜100。左上が原点）。文字の位置にも % として使う
    let x = |i: usize| 100.0 * i as f64 / (n - 1) as f64;
    let y = |v: f64| 100.0 * (1.0 - (v / ymax).clamp(0.0, 1.0));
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
            let class = if i == 0 { "grid base" } else { "grid" };
            view! { <path class=class d=format!("M0 {}H100", 100 - i * 25)/> }
        })
        .collect();
    let levels: Vec<_> = (0..=4)
        .map(|i| {
            let v = ymax * i as f64 / 4.0;
            view! { <span class="y" style=format!("top:{}%", 100 - i * 25)>{fmt(v)}</span> }
        })
        .collect();
    // 点が 2 つだけのときは、中央の目盛りが左端と重なるため出さない
    let ticks: Vec<_> = [0usize, (n - 1) / 2, n - 1]
        .into_iter()
        .enumerate()
        .filter(|&(k, i)| k != 1 || i != 0)
        .map(|(_, i)| i)
        .map(|i| {
            let secs = ts[n - 1].saturating_sub(ts[i]);
            let class = if i == 0 {
                "x start"
            } else if i == n - 1 {
                "x end"
            } else {
                "x"
            };
            view! { <span class=class style=format!("left:{:.1}%", x(i))>{x_label(secs)}</span> }
        })
        .collect();
    let lines: Vec<_> = series
        .iter()
        .map(|s| {
            let pts: Vec<String> = s.values.iter().enumerate().take(n).map(|(i, v)| format!("{:.2} {:.2}", x(i), y(*v))).collect();
            let line = format!("M{}", pts.join(" L"));
            let area = format!("{line} L{:.2} 100 L0 100Z", x(pts.len() - 1));
            let color = s.color;
            view! {
                {single.then(|| view! { <path d=area fill=color opacity=".14"/> })}
                <path d=line fill="none" stroke=color stroke-width="2.5" stroke-linecap="round" stroke-linejoin="round"/>
            }
        })
        .collect();
    let legend: Vec<_> =
        series.iter().map(|s| view! { <span><i style=format!("background:{}", s.color)></i>{s.name.clone()}</span> }).collect();
    let _ = span;
    view! {
        <div class="chart"><div class="plot">
            <svg viewBox="0 0 100 100" preserveAspectRatio="none" role="img">{grid}{lines}</svg>
            {levels}{ticks}
        </div></div>
        <div class="legend">{legend}</div>
    }
    .into_any()
}

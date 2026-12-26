//! ホーム：要約と、リソース使用量の履歴。

use super::{muted, panel, App, ACCENT, LINE, NG, OK, WARN};
use crate::client::text;
use gpui_kit::*;
use serde_json::Value;

const COLORS: [u32; 6] = [0x386bb5, 0x23845d, 0xb7791f, 0xbd4b55, 0x7b61b8, 0x2b8c9b];

fn bytes(v: f64) -> String {
    let units = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut v = v;
    let mut u = 0;
    while v >= 1024.0 && u + 1 < units.len() {
        v /= 1024.0;
        u += 1;
    }
    format!("{v:.1} {}", units[u])
}

fn value_of(sample: &Value, name: &str, key: &str) -> f64 {
    sample["containers"].as_array().into_iter().flatten().find(|c| c["name"] == name).and_then(|c| c[key].as_f64()).unwrap_or(0.0)
}

/// 折れ線グラフ。
fn chart(title: &str, names: &[String], series: Vec<Vec<f64>>, min_max: f64, format: fn(f64) -> String) -> Div {
    let max = series.iter().flatten().copied().fold(min_max, f64::max);
    let lines = canvas(
        |_, _, _| {},
        move |b, _, window, _| {
            for (k, s) in series.iter().enumerate().filter(|(_, s)| s.len() > 1) {
                let mut path = PathBuilder::stroke(px(1.5));
                for (i, v) in s.iter().enumerate() {
                    let x = b.origin.x + b.size.width * (i as f32 / (s.len() - 1) as f32);
                    let y = b.origin.y + b.size.height * (1.0 - (*v / max) as f32);
                    if i == 0 {
                        path.move_to(point(x, y));
                    } else {
                        path.line_to(point(x, y));
                    }
                }
                if let Ok(p) = path.build() {
                    window.paint_path(p, rgb(COLORS[k % COLORS.len()]));
                }
            }
        },
    )
    .w_full()
    .h(px(140.));
    let legend = div().flex().flex_wrap().gap_3().children(
        names.iter().enumerate().map(|(k, n)| div().text_size(px(11.)).text_color(rgb(COLORS[k % COLORS.len()])).child(n.clone())),
    );
    panel()
        .flex_1()
        .min_w(px(360.))
        .flex()
        .flex_col()
        .gap_1()
        .child(div().font_weight(FontWeight::BOLD).child(title.to_string()))
        .child(muted(format!("最大 {}", format(max))))
        .child(div().border_b_1().border_color(rgb(LINE)).child(lines))
        .child(legend)
}

impl App {
    pub(super) fn home(&mut self, _: &mut Context<Self>) -> Div {
        let containers = self.rows("/containers?all=true");
        let images = self.rows("/images");
        let running = containers.iter().filter(|r| r["running"] == true).count();
        let unused = images.iter().filter(|r| r["summary"]["Containers"] == "0").count();
        let stat = |label: &str, value: usize, note: String, color: u32| {
            panel()
                .flex_1()
                .child(muted(label.to_string()))
                .child(div().text_size(px(28.)).font_weight(FontWeight::BOLD).child(value.to_string()))
                .child(div().text_size(px(12.)).text_color(rgb(color)).child(note))
        };
        let stats = div()
            .flex()
            .gap_3()
            .child(stat("実行中コンテナ", running, format!("全 {} 件中", containers.len()), OK))
            .child(stat("停止中", containers.len() - running, "コンテナ".into(), ACCENT))
            .child(stat("イメージ", images.len(), format!("未使用 {unused} 件"), WARN))
            .child(stat("ボリューム", self.rows("/volumes").len(), "一覧".into(), ACCENT));

        let samples = self.value("/metrics")["samples"].as_array().cloned().unwrap_or_default();
        let latest = samples.last().and_then(|s| s["containers"].as_array()).cloned().unwrap_or_default();
        let names: Vec<String> = latest.iter().map(|c| text(c, "name")).take(COLORS.len()).collect();
        let series = |key: &str| names.iter().map(|n| samples.iter().map(|s| value_of(s, n, key)).collect()).collect::<Vec<Vec<f64>>>();
        // ネットワークはカウンタの累計なので、前回との差を秒あたりに直す
        let net: Vec<Vec<f64>> = names
            .iter()
            .map(|n| {
                samples
                    .windows(2)
                    .map(|w| {
                        let total = |s: &Value| value_of(s, n, "net_rx") + value_of(s, n, "net_tx");
                        let dt = w[1]["t"].as_u64().unwrap_or(0).saturating_sub(w[0]["t"].as_u64().unwrap_or(0)).max(1);
                        ((total(&w[1]) - total(&w[0])) / dt as f64).max(0.0)
                    })
                    .collect()
            })
            .collect();
        let charts = div()
            .flex()
            .flex_wrap()
            .gap_3()
            .child(chart("CPU 使用率（コンテナ別）", &names, series("cpu"), 10.0, |v| format!("{v:.1}%")))
            .child(chart("メモリ使用量", &names, series("mem"), 16.0 * 1024.0 * 1024.0, bytes))
            .child(chart("ネットワーク I/O（送受信の合計 / 秒）", &names, net, 1024.0, bytes));

        let mut out = div().flex().flex_col().gap_3();
        if self.healthy == Some(false) {
            out = out.child(
                div()
                    .text_color(rgb(NG))
                    .child("wslc が応答しません。WSL の更新（wsl --update）と、サービスの設定（wslc のパス）を確認してください。"),
            );
        }
        out.child(stats).child(charts)
    }
}

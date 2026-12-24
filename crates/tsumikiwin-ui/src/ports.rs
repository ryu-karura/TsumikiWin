//! 公開ポートを既定のブラウザーで開くリンクと、開かないポートの除外リスト。
//!
//! - リンクは `target="_blank"`。画面アプリでは `tsumikiwin-desktop` が受け取って OS の既定のブラウザーに渡す
//! - 除外リストは `/settings/user` の `browser_exclude` にアカウントごとに保存する。未保存なら `DEFAULT_EXCLUDE`

use crate::api::call;
use crate::pages::Notice;
use leptos::prelude::*;
use leptos::task::spawn_local;
use serde_json::json;

const KEY: &str = "browser_exclude";

/// ブラウザーでは使えない、よく使われるポート。
/// FTP、SSH、Telnet、SMTP、DNS、POP3、IMAP、SMB、LDAP、FTPS、データベース、メッセージキュー、リモート画面。
pub const DEFAULT_EXCLUDE: &str = "20-23, 25, 53, 110, 139, 143, 389, 445, 465, 587, 636, 989, 990, 993, 995, \
1433, 1521, 1883, 3306, 3389, 5432, 5672, 5900, 6379, 8883, 9092, 11211, 27017";

/// 公開ポート 1 件。`host` は PC 側、`to` はコンテナ側（`80`、`53/udp`）。
#[derive(Clone, Debug, PartialEq)]
pub struct Published {
    pub ip: String,
    pub host: String,
    pub to: String,
}

impl Published {
    /// 接続図の `8080` / `127.0.0.1:8080` と、コンテナ側のポートから。
    pub fn new(host: &str, to: &str) -> Self {
        let (ip, host) = host.rsplit_once(':').unwrap_or(("", host));
        let ip = ip.trim_matches(['[', ']']);
        // すべてのアドレスとループバックでの待ち受けは localhost で開ける
        let ip = if matches!(ip, "0.0.0.0" | "::" | "127.0.0.1" | "::1") { "" } else { ip };
        Self { ip: ip.into(), host: host.into(), to: to.trim_end_matches("/tcp").into() }
    }

    /// ブラウザーで開く URL。除外リストのポート、TCP 以外、範囲（`8000-8010`）は `None`。
    pub fn url(&self, exclude: &[(u16, u16)]) -> Option<String> {
        let host = self.host.parse::<u16>().ok().filter(|p| *p > 0)?;
        let to = self.to.parse::<u16>().ok()?;
        if exclude.iter().any(|(a, b)| (*a..=*b).contains(&host) || (*a..=*b).contains(&to)) {
            return None;
        }
        let scheme = if matches!(to, 443 | 8443) { "https" } else { "http" };
        let ip = match self.ip.as_str() {
            "" => "localhost".to_string(),
            v6 if v6.contains(':') => format!("[{v6}]"),
            v4 => v4.to_string(),
        };
        Some(format!("{scheme}://{ip}:{host}"))
    }
}

/// `container list` の `Ports`（`0.0.0.0:8080->80/tcp, [::]:8080->80/tcp`、JSON の配列の文字列も可）。公開していないポートは含めない。
pub fn parse_ports(ports: &str) -> Vec<Published> {
    let mut out = Vec::new();
    for item in ports.trim().trim_start_matches("[\"").trim_end_matches("\"]").split(',') {
        let Some((host, to)) = item.trim_matches(['"', ' ']).split_once("->") else { continue };
        let p = Published::new(host, to);
        if !out.contains(&p) {
            out.push(p);
        }
    }
    out
}

/// 除外リストの入力（カンマ・空白・改行区切りの番号と `開始-終了`）。解釈できないものがあれば、それを返す。
pub fn parse_exclude(text: &str) -> Result<Vec<(u16, u16)>, String> {
    text.split([',', '、', ' ', '　', '\n', '\r', '\t'])
        .filter(|t| !t.is_empty())
        .map(|t| {
            let (a, b) = t.split_once('-').unwrap_or((t, t));
            match (a.parse::<u16>(), b.parse::<u16>()) {
                (Ok(a), Ok(b)) if a > 0 && a <= b => Ok((a, b)),
                _ => Err(t.to_string()),
            }
        })
        .collect()
}

/// 除外リスト。読み込みが終わるまでは `None`（リンクを出さない）。
#[derive(Clone, Copy)]
pub struct BrowserPorts(RwSignal<Option<String>>);

impl BrowserPorts {
    pub fn new() -> Self {
        let text = RwSignal::new(None);
        spawn_local(async move {
            let r = call("GET", "/settings/user", None).await;
            text.set(Some(r.body[KEY].as_str().unwrap_or(DEFAULT_EXCLUDE).to_string()));
        });
        Self(text)
    }

    pub fn url(&self, p: &Published) -> Option<String> {
        self.0.with(|t| p.url(&parse_exclude(t.as_ref()?).ok()?))
    }
}

/// 公開ポートの表示。起動中で、除外リストに無ければブラウザーで開くリンクにする。
pub fn port_link(p: Published, label: String, running: bool, browser: BrowserPorts) -> impl IntoView {
    move || match browser.url(&p).filter(|_| running) {
        Some(url) => {
            let title = format!("{url} を既定のブラウザーで開きます");
            view! { <a class="portlink" href=url target="_blank" rel="noopener noreferrer" title=title>{format!("{label} ↗")}</a> }
                .into_any()
        }
        None => view! { <span class="muted">{label.clone()}</span> }.into_any(),
    }
}

/// 設定ページの「ブラウザーで開かないポート」。
#[component]
pub fn ExcludePanel() -> impl IntoView {
    let saved = BrowserPorts::new().0;
    let text = RwSignal::new(String::new());
    let busy = RwSignal::new(false);
    let result = RwSignal::new(None::<Notice>);
    Effect::new(move |_| {
        if let Some(t) = saved.get() {
            text.set(t);
        }
    });
    // `None` は既定に戻す（保存した値を消す）
    let save = move |value: Option<String>| {
        if let Some(Err(bad)) = value.as_deref().map(parse_exclude) {
            let text = format!("「{bad}」を読み取れません。1〜65535 の番号か、8000-8010 のような範囲で入力してください");
            result.set(Some(Notice { ok: false, text }));
            return;
        }
        busy.set(true);
        spawn_local(async move {
            // ほかの設定を消さないよう、取り直してからこの項目だけを変える
            let mut r = call("GET", "/settings/user", None).await;
            if r.status == 200 && r.body.is_object() {
                let mut body = r.body.clone();
                if let Some(o) = body.as_object_mut() {
                    match &value {
                        Some(v) => o.insert(KEY.into(), json!(v)),
                        None => o.remove(KEY),
                    };
                }
                r = call("PUT", "/settings/user", Some(body)).await;
            }
            busy.set(false);
            if r.ok() {
                saved.set(Some(value.unwrap_or_else(|| DEFAULT_EXCLUDE.into())));
            }
            result.set(Some(Notice { ok: r.ok(), text: if r.ok() { "保存しました".into() } else { r.message() } }));
        });
    };
    let off = move || busy.get() || saved.with(Option::is_none);
    view! {
        <section class="panel" id="browser-panel">
            <h3>"ブラウザーで開かないポート"</h3>
            <p class="sm muted">"起動中のコンテナの公開ポートは、クリックすると既定のブラウザーで開きます。ここに書いたポートはリンクにしません。PC 側とコンテナ側のどちらかの番号が合えば除外します。"</p>
            <textarea id="browser-exclude" rows="5" aria-label="ブラウザーで開かないポート" disabled=off
                prop:value=move || text.get() on:input=move |e| text.set(event_target_value(&e))></textarea>
            <p class="sm muted">"カンマか空白で区切ります。8000-8010 のような範囲も使えます。既定は FTP・SSH・SMTP・POP3・IMAP・データベースなどです。"</p>
            {move || result.get().map(|n| view! { <div class="msg" class:ok=n.ok class:ng=!n.ok on:click=move |_| result.set(None)>{n.text}</div> })}
            <div class="bar">
                <button class="primary" id="browser-save" disabled=off on:click=move |_| save(Some(text.get_untracked().trim().to_string()))>"保存"</button>
                <button id="browser-reset" disabled=off on:click=move |_| save(None)>"既定に戻す"</button>
            </div>
        </section>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn urls(ports: &str, exclude: &str) -> Vec<Option<String>> {
        let ex = parse_exclude(exclude).unwrap();
        parse_ports(ports).iter().map(|p| p.url(&ex)).collect()
    }
    fn some(s: &str) -> Option<String> {
        Some(s.into())
    }

    #[test]
    fn published_ports_become_urls() {
        assert_eq!(urls("0.0.0.0:8080->80/tcp, [::]:8080->80/tcp", ""), [some("http://localhost:8080")]);
        assert_eq!(
            urls("[\"127.0.0.1:9000->80/tcp\",\"8443->443/tcp\"]", ""),
            [some("http://localhost:9000"), some("https://localhost:8443")]
        );
        assert_eq!(urls("192.168.1.5:81->80/tcp, [fd00::1]:82->80", ""), [some("http://192.168.1.5:81"), some("http://[fd00::1]:82")]);
        assert!(urls("80/tcp", "").is_empty() && urls("", "").is_empty());
        // UDP と範囲は開けない
        assert_eq!(urls("0.0.0.0:53->53/udp, 0.0.0.0:7000-7002->7000-7002/tcp", ""), [None, None]);
    }

    #[test]
    fn default_excludes_non_web_protocols() {
        // コンテナ側（2525->25）と PC 側（143->8000）のどちらが合っても除外する
        assert_eq!(urls("2525->25/tcp, 143->8000/tcp, 5432->5432/tcp", DEFAULT_EXCLUDE), [None, None, None]);
        for p in [20, 21, 25, 110, 143, 465, 587, 993, 995] {
            assert_eq!(Published::new("40000", &p.to_string()).url(&parse_exclude(DEFAULT_EXCLUDE).unwrap()), None, "{p}");
        }
        for p in [80, 443, 3000, 5000, 8000, 8080, 8443, 9000] {
            assert!(Published::new(&p.to_string(), &p.to_string()).url(&parse_exclude(DEFAULT_EXCLUDE).unwrap()).is_some(), "{p}");
        }
    }

    #[test]
    fn exclude_input() {
        assert_eq!(parse_exclude("21, 8000-8010\n53、25").unwrap(), [(21, 21), (8000, 8010), (53, 53), (25, 25)]);
        assert!(parse_exclude("  ").unwrap().is_empty());
        for bad in ["ftp", "0", "70000", "20-10", "1-", "-5"] {
            assert_eq!(parse_exclude(&format!("80 {bad}")), Err(bad.to_string()));
        }
    }
}

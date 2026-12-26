//! 各操作のダイアログの中身と、画面の表示に使う変換。

use super::form::{self, field, request, Kind, Request, Spec, Values};
use super::{terminal, App};
use crate::client::{text, Client};
use gpui_kit::component::WindowExt;
use gpui_kit::*;
use serde_json::{json, Value};
use std::sync::Arc;

/// ブラウザーでは使えない、よく使われるポート（Web UI と同じ値）。
pub const DEFAULT_EXCLUDE: &str = "20-23, 25, 53, 110, 139, 143, 389, 445, 465, 587, 636, 989, 990, 993, 995, \
1433, 1521, 1883, 3306, 3389, 5432, 5672, 5900, 6379, 8883, 9092, 11211, 27017";

fn opt(s: &str) -> Value {
    if s.is_empty() {
        Value::Null
    } else {
        json!(s)
    }
}

fn required<'a>(v: &'a Values, key: &str, label: &str) -> Result<&'a str, String> {
    match v.get(key) {
        "" => Err(format!("{label}を入力してください")),
        s => Ok(s),
    }
}

/// `"80, 8000-8010"` → 範囲の一覧。解釈できない項目は `None`。
pub fn parse_ranges(s: &str) -> Option<Vec<(u16, u16)>> {
    s.split([',', '、', '\n', ' '])
        .filter(|x| !x.trim().is_empty())
        .map(|x| {
            let (a, b) = x.trim().split_once('-').unwrap_or((x.trim(), x.trim()));
            Some((a.parse().ok()?, b.parse().ok()?))
        })
        .collect()
}

/// `/settings/user` の除外リストの文字列。未保存なら既定値。
pub fn exclude_text(settings: &Value) -> String {
    settings["browser_exclude"].as_str().unwrap_or(DEFAULT_EXCLUDE).to_string()
}

pub fn exclude_list(settings: &Value) -> Vec<(u16, u16)> {
    parse_ranges(&exclude_text(settings)).unwrap_or_default()
}

/// 公開ポート 1 件。`host` は PC 側、`to` はコンテナ側。
#[derive(Debug, PartialEq)]
pub struct Published {
    pub ip: String,
    pub host: String,
    pub to: String,
}

impl Published {
    /// ブラウザーで開く URL。除外リストのポート、TCP 以外、範囲は `None`。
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

/// `container list` の `Ports`（`0.0.0.0:8080->80/tcp, [::]:8080->80/tcp`、JSON の配列の文字列も可）。
pub fn parse_ports(ports: &str) -> Vec<Published> {
    let mut out = Vec::new();
    for item in ports.trim().trim_start_matches("[\"").trim_end_matches("\"]").split(',') {
        let Some((host, to)) = item.trim_matches(['"', ' ']).split_once("->") else { continue };
        let (ip, host) = host.rsplit_once(':').unwrap_or(("", host));
        let ip = ip.trim_matches(['[', ']']);
        let ip = if matches!(ip, "0.0.0.0" | "::" | "127.0.0.1" | "::1") { "" } else { ip };
        let p = Published { ip: ip.into(), host: host.into(), to: to.trim_end_matches("/tcp").into() };
        if !out.contains(&p) {
            out.push(p);
        }
    }
    out
}

/// 詳細（JSON）を読み取り専用で見せる。
pub fn inspect(client: Arc<Client>, method: &'static str, path: String, body: Option<Value>, window: &mut Window, cx: &mut Context<App>) {
    cx.spawn_in(window, async move |_, cx| {
        let r = client.call(method, &path, body).await;
        let out = if r.status == 200 { serde_json::to_string_pretty(&r.body).unwrap_or_default() } else { r.message() };
        let _ = cx.update(|window, cx| terminal::open_text("詳細", out, window, cx));
    })
    .detach();
}

fn run_fields() -> Vec<form::Field> {
    vec![
        field("image", "イメージ（必須）", Kind::Text),
        field("name", "コンテナ名", Kind::Text),
        field("ports", "ポート（ホスト:コンテナ/プロトコル、1 行 1 件）", Kind::Multi),
        field(
            "volumes",
            "ボリューム（名前またはホストパス:コンテナパス）。シークレットは tsw-secret-<名前>:/run/secrets/<名前>:ro",
            Kind::Multi,
        ),
        field("env", "環境変数（KEY=VALUE）", Kind::Multi),
        field("command", "起動コマンド（引数を 1 行に 1 つ。空ならイメージの既定）", Kind::Multi),
        field("cpus", "CPU 数（例: 1.5）", Kind::Text),
        field("memory", "メモリ上限（例: 512m、2g）", Kind::Text),
        field("restart", "再起動ポリシー（no / always / on-failure[:回数] / unless-stopped）", Kind::Text),
        field("gpus", "GPU を使う", Kind::Check),
        field("rm", "終了したら削除", Kind::Check),
        // 履歴に値を残していない環境変数の名前（1 行に 1 つ）
        field("masked", "", Kind::Hidden),
    ]
}

/// 保存された実行設定（`RunSpec`）を入力欄の値にする。
fn run_values(spec: &Value) -> Vec<(&'static str, String)> {
    let list = |k: &str| spec[k].as_array().map(|a| a.iter().filter_map(Value::as_str).collect::<Vec<_>>().join("\n")).unwrap_or_default();
    let mut out: Vec<(&'static str, String)> = ["image", "name", "cpus", "memory", "restart"].iter().map(|&k| (k, text(spec, k))).collect();
    out.extend(["ports", "volumes", "env", "command"].iter().map(|&k| (k, list(k))));
    out.push(("masked", String::new()));
    out.extend(["gpus", "rm"].iter().map(|&k| (k, if spec[k] == true { "1".to_string() } else { String::new() })));
    out
}

/// 環境変数の行を、送る行と、指定から外す変数名に分ける。履歴に値を残していない変数が空のままなら外す
/// （空の値でイメージの既定値を上書きしないため）。
fn split_env(env: Vec<String>, masked: &[String]) -> (Vec<String>, Vec<String>) {
    let mut unfilled = vec![];
    let kept = env
        .into_iter()
        .filter(|line| match line.strip_suffix('=') {
            Some(name) if masked.iter().any(|m| m == name) => {
                unfilled.push(name.to_string());
                false
            }
            _ => true,
        })
        .collect();
    (kept, unfilled)
}

fn blank_env(v: &Values) -> Option<String> {
    let (_, names) = split_env(v.lines("env"), &v.lines("masked"));
    (!names.is_empty()).then(|| {
        format!(
            "値が空の環境変数（{}）は指定せずに作成します（イメージに既定値があれば使われます）。指定するには値を入れてください。",
            names.join(", ")
        )
    })
}

fn run_body(v: &Values) -> Result<Value, String> {
    Ok(json!({
        "image": required(v, "image", "イメージ")?, "name": opt(v.get("name")), "ports": v.lines("ports"),
        "volumes": v.lines("volumes"), "env": split_env(v.lines("env"), &v.lines("masked")).0, "restart": opt(v.get("restart")),
        "command": v.lines("command"), "cpus": opt(v.get("cpus")), "memory": opt(v.get("memory")),
        "gpus": v.on("gpus"), "rm": v.on("rm"),
    }))
}

fn create_request(v: &Values, create_only: bool, replace: Option<&str>) -> Result<Request, String> {
    let mut body = run_body(v)?;
    body["create_only"] = json!(create_only);
    if let Some(id) = replace {
        body["replace"] = json!(id);
    }
    request("POST", "/containers", body, if create_only { "作成しました" } else { "起動しました" })
}

/// コンテナの作成・実行。`image` が空でなければ最初から入れる。
pub fn run(client: Arc<Client>, app: WeakEntity<App>, image: String, window: &mut Window, cx: &mut Context<App>) {
    cx.spawn_in(window, async move |_, cx| {
        let templates = client.call("GET", "/templates", None).await;
        let history = client.call("GET", "/run-history", None).await;
        let mut presets = vec![];
        for h in history.body.as_array().into_iter().flatten().take(6) {
            let mut values = run_values(&h["spec"]);
            let masked: Vec<&str> = h["masked"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
            values.iter_mut().filter(|v| v.0 == "masked").for_each(|v| v.1 = masked.join("\n"));
            presets.push((format!("履歴: {} {}", text(&h["spec"], "image"), text(&h["spec"], "name")), values));
        }
        for t in templates.body.as_array().into_iter().flatten() {
            presets.push((format!("テンプレート: {}", text(t, "name")), run_values(&t["spec"])));
        }
        if !image.is_empty() {
            // 選んだイメージは、履歴やテンプレートを選んでも変えない
            presets.iter_mut().for_each(|p| p.1.retain(|(k, _)| *k != "image"));
        }
        let mut fields = run_fields();
        fields[0].value = image;
        fields.push(field("template", "テンプレート名（保存・削除するとき）", Kind::Text));
        let mut spec = Spec::new("コンテナの作成・実行", "実行", |v| create_request(v, false, None))
            .fields(fields)
            .also("作成のみ", |v| create_request(v, true, None))
            .also("テンプレートに保存", |v| {
                // 環境変数は秘密を含み得るため保存しない
                let mut body = run_body(v)?;
                body["env"] = json!([]);
                request(
                    "PUT",
                    "/templates",
                    json!({ "name": required(v, "template", "テンプレート名")?, "spec": body }),
                    "テンプレートを保存しました",
                )
            })
            .also("テンプレートを削除", |v| {
                request("DELETE", "/templates", json!({ "name": required(v, "template", "テンプレート名")? }), "テンプレートを削除しました")
            });
        spec.presets = presets;
        spec.warn = Some(("/containers", blank_env));
        let _ = cx.update(|window, cx| form::open(app, spec, window, cx));
    })
    .detach();
}

/// 設定を引き継いで作り直す。
pub fn recreate(client: Arc<Client>, app: WeakEntity<App>, id: String, name: String, window: &mut Window, cx: &mut Context<App>) {
    cx.spawn_in(window, async move |_, cx| {
        let r = client.call("GET", &format!("/containers/{id}/recreate"), None).await;
        let _ = cx.update(|window, cx| {
            if r.status != 200 {
                return terminal::open_text("作り直せません", r.message(), window, cx);
            }
            let values = run_values(&r.body["spec"]);
            let mut fields = run_fields();
            for f in &mut fields {
                if let Some((_, v)) = values.iter().find(|(k, _)| *k == f.key) {
                    f.value = v.clone();
                }
            }
            fields[1].value = format!("{name}-2");
            fields.push(field(
                "replace",
                format!("元のコンテナ {name} を削除して置き換える（コンテナ内だけのデータは失われます）"),
                Kind::Check,
            ));
            let notes: Vec<&str> = r.body["notes"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
            let spec = Spec::new(format!("{name} を設定を変えて作り直す"), "実行", move |v| {
                create_request(v, false, v.on("replace").then_some(id.as_str()))
            })
            .message(notes.join("\n"))
            .fields(fields);
            form::open(app, spec, window, cx);
        });
    })
    .detach();
}

pub fn pull(app: WeakEntity<App>, window: &mut Window, cx: &mut gpui_kit::App) {
    let spec = Spec::new("イメージを Pull", "Pull", |v| {
        request(
            "POST",
            "/images/pull",
            json!({ "ref": required(v, "ref", "イメージ")? }),
            "Pull を開始しました。進捗は「ジョブ・操作ログ」で確認できます",
        )
    })
    .fields(vec![field("ref", "イメージ（例: nginx:latest）", Kind::Text)]);
    form::open(app, spec, window, cx);
}

/// ビルドのシークレット。`id=file:パス` か `id=env:変数名` を 1 行に 1 件。
fn build_secrets(v: &Values) -> Result<Vec<Value>, String> {
    let mut out = v
        .lines("secrets")
        .iter()
        .map(|l| {
            let bad = || format!("シークレットは ID=file:パス か ID=env:変数名 の形で書いてください: {l}");
            let (id, rest) = l.split_once('=').ok_or_else(bad)?;
            match rest.split_once(':').ok_or_else(bad)? {
                ("file", path) => Ok(json!({ "id": id, "type": "file", "path": path })),
                ("env", name) => Ok(json!({ "id": id, "type": "env", "name": name })),
                _ => Err(bad()),
            }
        })
        .collect::<Result<Vec<_>, String>>()?;
    if !v.get("secret_id").is_empty() {
        out.push(json!({ "id": v.get("secret_id"), "type": "value", "value": v.raw("secret_value") }));
    }
    Ok(out)
}

pub fn build(app: WeakEntity<App>, window: &mut Window, cx: &mut gpui_kit::App) {
    let spec = Spec::new("イメージのビルド", "ビルド", |v| {
        let body = json!({
            "context": required(v, "context", "フォルダ")?, "dockerfile": opt(v.get("dockerfile")), "tags": v.lines("tags"),
            "build_args": v.lines("args"), "target": opt(v.get("target")), "no_cache": v.on("no_cache"), "pull": v.on("pull"),
            "secrets": build_secrets(v)?,
        });
        request("POST", "/images/build", body, "ビルドを開始しました。進捗は「ジョブ・操作ログ」で確認できます")
    })
    .fields(vec![
        field("context", "フォルダ（絶対パス）", Kind::Text),
        field("dockerfile", "Dockerfile（空ならフォルダ直下）", Kind::Text),
        field("tags", "タグ（1 行 1 件）", Kind::Multi),
        field("args", "ビルド引数（KEY=VALUE）", Kind::Multi),
        field("target", "ターゲット", Kind::Text),
        field("secrets", "シークレット（ID=file:パス か ID=env:変数名）", Kind::Multi),
        field("secret_id", "値を入力するシークレットの ID", Kind::Text),
        field("secret_value", "その値", Kind::Password),
        field("no_cache", "キャッシュを使わない", Kind::Check),
        field("pull", "ベースイメージを取り直す", Kind::Check),
    ]);
    form::open(app, spec, window, cx);
}

pub fn tag(app: WeakEntity<App>, source: &str, window: &mut Window, cx: &mut gpui_kit::App) {
    let source = source.to_string();
    let spec = Spec::new(format!("{source} にタグを付ける"), "タグを付ける", move |v| {
        request("POST", "/images/tag", json!({ "source": source, "target": required(v, "target", "新しい名前")? }), "タグを付けました")
    })
    .fields(vec![field("target", "新しい名前（リポジトリ:タグ）", Kind::Text)])
    .also("Push", |v| request("POST", "/images/push", json!({ "ref": required(v, "target", "Push する名前")? }), "Push を開始しました"));
    form::open(app, spec, window, cx);
}

pub fn export(app: WeakEntity<App>, volume: bool, target: &str, window: &mut Window, cx: &mut gpui_kit::App) {
    let target = target.to_string();
    let mut fields = vec![field("path", "出力先のファイル（この PC の絶対パス。.tar）", Kind::Text)];
    if volume {
        fields.push(field("image", "補助コンテナのイメージ（空なら alpine:latest）", Kind::Text));
    }
    let spec = Spec::new(format!("{target} をエクスポート"), "エクスポート", move |v| {
        let path = required(v, "path", "出力先")?;
        let (url, body) = if volume {
            ("/volumes/export", json!({ "name": target, "path": path, "image": v.get("image") }))
        } else {
            ("/images/export", json!({ "ref": target, "path": path }))
        };
        request("POST", url, body, "エクスポートを開始しました")
    })
    .fields(fields);
    form::open(app, spec, window, cx);
}

pub fn import(app: WeakEntity<App>, volume: bool, window: &mut Window, cx: &mut Context<App>) {
    let client = app.upgrade().map(|_| ());
    if client.is_none() {
        return;
    }
    cx.spawn_in(window, async move |this, cx| {
        let Ok(client) = this.read_with(cx, |a, _| a.client.clone()) else { return };
        let kind = if volume { "volume" } else { "image" };
        let history = client.call("GET", &format!("/exports?kind={kind}"), None).await;
        let mut fields = vec![field("path", "ファイル（この PC の絶対パス）", Kind::Text)];
        if volume {
            fields.push(field("name", "取り込み先のボリューム名（無ければ作成）", Kind::Text));
            fields.push(field("image", "補助コンテナのイメージ（空なら alpine:latest）", Kind::Text));
        }
        let title = if volume { "ボリュームをインポート" } else { "イメージをインポート" };
        let mut spec = Spec::new(title, "インポート", move |v| {
            let path = required(v, "path", "ファイル")?;
            let (url, body) = if volume {
                ("/volumes/import", json!({ "name": required(v, "name", "ボリューム名")?, "path": path, "image": v.get("image") }))
            } else {
                ("/images/import", json!({ "path": path }))
            };
            request("POST", url, body, "インポートを開始しました")
        })
        .fields(fields);
        spec.presets =
            history.body.as_array().into_iter().flatten().take(8).map(|h| (text(h, "path"), vec![("path", text(h, "path"))])).collect();
        let _ = cx.update(|window, cx| form::open(app, spec, window, cx));
    })
    .detach();
}

pub fn registry(app: WeakEntity<App>, window: &mut Window, cx: &mut gpui_kit::App) {
    let spec = Spec::new("レジストリ", "ログイン", |v| {
        let body = json!({ "server": required(v, "server", "サーバー")?, "username": required(v, "username", "ユーザー名")?,
                           "password": v.raw("password") });
        request("POST", "/registry/login", body, "ログインしました")
    })
    .fields(vec![
        field("server", "サーバー", Kind::Text),
        field("username", "ユーザー名", Kind::Text),
        field("password", "パスワード", Kind::Password),
    ])
    .also("ログアウト", |v| {
        request("POST", "/registry/logout", json!({ "server": required(v, "server", "サーバー")? }), "ログアウトしました")
    });
    form::open(app, spec, window, cx);
}

pub fn create_named(app: WeakEntity<App>, path: &'static str, window: &mut Window, cx: &mut gpui_kit::App) {
    let spec =
        Spec::new("作成", "作成", move |v| request("POST", path, json!({ "name": required(v, "name", "名前")? }), "作成しました"))
            .fields(vec![field("name", "名前（英数字と _.-）", Kind::Text)]);
    form::open(app, spec, window, cx);
}

pub fn connect(app: WeakEntity<App>, network: &str, window: &mut Window, cx: &mut gpui_kit::App) {
    let network = network.to_string();
    let other = network.clone();
    let body = |network: &str, v: &Values, connect: bool| {
        let body = json!({ "network": network, "container": required(v, "container", "コンテナ")?, "connect": connect });
        request("POST", "/networks/connect", body, if connect { "接続しました" } else { "切断しました" })
    };
    let spec = Spec::new(format!("{network} の接続・切断"), "接続", move |v| body(&network, v, true))
        .fields(vec![field("container", "コンテナ名", Kind::Text)])
        .also("切断", move |v| body(&other, v, false));
    form::open(app, spec, window, cx);
}

/// シークレットの登録（`name` が `None`）か値の変更。
pub fn secret(app: WeakEntity<App>, name: Option<&str>, window: &mut Window, cx: &mut gpui_kit::App) {
    let name = name.map(String::from);
    let mut fields = vec![
        field("value", "値（伏せ字。複数行の値は Web UI で登録してください）", Kind::Password),
        field("image", "補助コンテナのイメージ（空なら alpine:latest）", Kind::Text),
    ];
    if name.is_none() {
        fields.insert(0, field("name", "名前", Kind::Text));
    }
    let title = name.as_ref().map_or_else(|| "シークレットの登録".into(), |n| format!("{n} の値を変更"));
    let spec = Spec::new(title, "保存", move |v| {
        if v.raw("value").is_empty() {
            return Err("値を入力してください".into());
        }
        let n = match &name {
            Some(n) => n.clone(),
            None => required(v, "name", "名前")?.to_string(),
        };
        let method = if name.is_some() { "PUT" } else { "POST" };
        request(method, "/secrets", json!({ "name": n, "value": v.raw("value"), "image": v.get("image") }), "保存しました")
    })
    .fields(fields);
    form::open(app, spec, window, cx);
}

// ---------- スケジュール ----------

/// 手順 1 件を 1 行にする。書式は `[changed:|always:]操作[@分] 対象 引数`。
fn step_line(s: &Value) -> String {
    let op = text(s, "op");
    let cond = match s["run"].as_str() {
        Some("changed") => "changed:",
        Some("always") => "always:",
        _ => "",
    };
    let limit = match s["timeout_min"].as_u64() {
        Some(60) | None => String::new(),
        Some(m) => format!("@{m}"),
    };
    let rest = match op.as_str() {
        "exec" | "check" => format!("{} {}", text(s, "container"), text(s, "command")),
        "confirm" => format!("{} {}", text(s, "container"), if s["running"] == true { "running" } else { "stopped" }),
        "backup" => {
            let image = text(s, "image");
            let image = if image.is_empty() { image } else { format!(" | {image}") };
            format!("{} {} {}{image}", text(s, "volume"), s["keep"].as_u64().unwrap_or(0), text(s, "dir"))
        }
        _ => text(s, "container"),
    };
    format!("{cond}{op}{limit} {rest}")
}

pub fn step_lines(steps: &Value) -> String {
    steps.as_array().into_iter().flatten().map(step_line).collect::<Vec<_>>().join("\n")
}

fn parse_step(line: &str) -> Result<Value, String> {
    let bad = || format!("手順の書き方が正しくありません: {line}");
    let (head, rest) = line.trim().split_once(' ').ok_or_else(bad)?;
    let (run, head) = match head.split_once(':') {
        Some((c @ ("changed" | "always"), h)) => (c, h),
        _ => ("ok", head),
    };
    let (op, limit) = match head.split_once('@') {
        Some((op, m)) => (op, m.parse::<u32>().map_err(|_| bad())?),
        None => (head, 60),
    };
    let rest = rest.trim();
    let mut s = json!({ "op": op, "run": run, "timeout_min": limit });
    match op {
        "start" | "stop" | "restart" => s["container"] = json!(rest),
        "exec" | "check" => {
            let (c, command) = rest.split_once(' ').ok_or_else(bad)?;
            s["container"] = json!(c);
            s["command"] = json!(command.trim());
        }
        "confirm" => {
            let (c, state) = rest.split_once(' ').ok_or_else(bad)?;
            s["container"] = json!(c);
            s["running"] = json!(match state.trim() {
                "running" => true,
                "stopped" => false,
                _ => return Err(bad()),
            });
        }
        "backup" => {
            let mut parts = rest.splitn(3, ' ');
            let (volume, keep, dir) = (parts.next(), parts.next(), parts.next());
            let (Some(volume), Some(keep), Some(dir)) = (volume, keep, dir) else { return Err(bad()) };
            let (dir, image) = dir.split_once('|').unwrap_or((dir, ""));
            s["volume"] = json!(volume);
            s["keep"] = json!(keep.parse::<u32>().map_err(|_| bad())?);
            s["dir"] = json!(dir.trim());
            s["image"] = json!(image.trim());
        }
        _ => return Err(bad()),
    }
    Ok(s)
}

pub fn when_text(w: &Value) -> String {
    let days = ["日", "月", "火", "水", "木", "金", "土"];
    match w["kind"].as_str() {
        Some("interval") => format!("{} 分ごと", w["minutes"]),
        Some("weekly") => {
            let d: Vec<&str> = w["days"].as_array().into_iter().flatten().filter_map(|d| days.get(d.as_u64()? as usize).copied()).collect();
            format!("毎週 {} {}", d.join("・"), text(w, "time"))
        }
        Some("monthly") => format!("毎月 {} 日 {}", w["day"], text(w, "time")),
        Some("once") => format!("1 回だけ {}", text(w, "at")),
        _ => String::new(),
    }
}

/// UNIX 秒（ミリ秒でも可）を現地時刻にする。
pub fn fmt_time(t: i64) -> String {
    let t = if t > 100_000_000_000 { t / 1000 } else { t };
    match jiff::Timestamp::from_second(t) {
        Ok(ts) if t > 0 => ts.to_zoned(jiff::tz::TimeZone::system()).strftime("%-m/%-d %H:%M").to_string(),
        _ => "—".into(),
    }
}

fn when_from(v: &Values) -> Result<Value, String> {
    let arg = v.get("arg");
    Ok(match v.get("kind") {
        "interval" => json!({ "kind": "interval", "minutes": arg.parse::<u32>().map_err(|_| "間隔（分）を数字で入力してください")? }),
        "weekly" => {
            let days = ['日', '月', '火', '水', '木', '金', '土'];
            let picked: Vec<usize> = (0..7).filter(|&i| arg.is_empty() || arg.contains(days[i])).collect();
            json!({ "kind": "weekly", "days": picked, "time": v.get("time") })
        }
        "monthly" => {
            json!({ "kind": "monthly", "day": arg.parse::<u8>().map_err(|_| "日を数字で入力してください")?, "time": v.get("time") })
        }
        _ => json!({ "kind": "once", "at": arg }),
    })
}

/// スケジュールの追加（`current` が `None`）か編集。
pub fn schedule(app: WeakEntity<App>, current: Option<(i64, Value)>, window: &mut Window, cx: &mut gpui_kit::App) {
    let spec_value = current.as_ref().map_or(Value::Null, |c| c.1.clone());
    let w = &spec_value["when"];
    let kind = w["kind"].as_str().unwrap_or("weekly");
    let arg = match kind {
        "interval" => text(w, "minutes"),
        "monthly" => text(w, "day"),
        "once" => text(w, "at"),
        _ => w["days"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|d| ["日", "月", "火", "水", "木", "金", "土"].get(d.as_u64()? as usize).copied())
            .collect(),
    };
    let kinds = [("weekly", "毎週"), ("interval", "一定間隔"), ("monthly", "毎月"), ("once", "1 回だけ")];
    let flag = |b: bool| if b { "1" } else { "" };
    let id = current.as_ref().map(|c| c.0);
    let spec = Spec::new(if id.is_some() { "スケジュールの編集" } else { "スケジュールの追加" }, "保存", move |v| {
        let steps = v.lines("steps").iter().map(|l| parse_step(l)).collect::<Result<Vec<_>, _>>()?;
        let body = json!({ "name": required(v, "name", "名前")?, "enabled": v.on("enabled"), "catch_up": v.on("catch_up"),
                           "when": when_from(v)?, "steps": steps });
        match id {
            Some(id) => request("PUT", format!("/schedules/{id}"), body, "保存しました"),
            None => request("POST", "/schedules", body, "追加しました"),
        }
    })
    .fields(vec![
        field("name", "名前", Kind::Text).with(text(&spec_value, "name")),
        field("kind", "時期", Kind::Choice(kinds.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect())).with(kind),
        field("arg", "毎週: 曜日（例: 月水金。空なら毎日） / 一定間隔: 分 / 毎月: 日 / 1 回: 2026-01-31T09:00", Kind::Text).with(arg),
        field("time", "時刻（毎週・毎月。例: 03:30）", Kind::Text).with(text(w, "time")),
        field("steps", "手順（1 行 1 件）: start 名前 / stop / restart / confirm 名前 running|stopped / exec 名前 コマンド / check 名前 コマンド / backup ボリューム 残す数 フォルダ。先頭の changed: / always: と @分 で条件と制限時間", Kind::Multi)
            .with(step_lines(&spec_value["steps"])),
        field("enabled", "有効", Kind::Check).with(flag(spec_value["enabled"] != false)),
        field("catch_up", "過ぎた予定を、動けるようになったときに 1 回実行する", Kind::Check).with(flag(spec_value["catch_up"] == true)),
    ]);
    form::open(app, spec, window, cx);
}

/// ダイアログを全部閉じる（接続先を替えるとき）。
pub fn close_all(window: &mut Window, cx: &mut gpui_kit::App) {
    window.close_all_dialogs(cx);
}

#[cfg(test)]
mod tests {
    // `super::*` だと GPUI の `test` マクロが入るため、要るものだけを取り込む
    use super::{parse_ports, parse_ranges, parse_step, split_env, step_lines, DEFAULT_EXCLUDE};
    use serde_json::{json, Value};

    #[test]
    fn steps_round_trip() {
        let text =
            "stop web\nchanged:exec@5 web ls -l /data\nalways:confirm web running\nbackup@90 vol 3 C:\\back up | alpine:3\ncheck db cat a";
        let steps: Vec<Value> = text.lines().map(|l| parse_step(l).unwrap()).collect();
        assert_eq!(step_lines(&json!(steps)), text);
        assert_eq!(steps[3]["dir"], "C:\\back up");
        assert!(parse_step("explode web").is_err());
        assert!(parse_step("confirm web maybe").is_err());
    }

    #[test]
    fn ports_and_exclude() {
        let p = parse_ports("0.0.0.0:8080->80/tcp, [::]:8080->80/tcp");
        assert_eq!(p.len(), 1);
        assert_eq!(p[0].url(&[]), Some("http://localhost:8080".into()));
        assert_eq!(p[0].url(&parse_ranges(DEFAULT_EXCLUDE).unwrap()), Some("http://localhost:8080".into()));
        assert_eq!(p[0].url(&[(80, 80)]), None);
        assert!(parse_ranges("a").is_none());
    }

    #[test]
    fn unfilled_masked_env_is_dropped() {
        let lines = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let (kept, dropped) = split_env(lines(&["A=", "B=x", "C=", "D="]), &lines(&["A", "B", "D"]));
        // 値を入れた B と、もともと空の C は残す
        assert_eq!((kept, dropped), (lines(&["B=x", "C="]), lines(&["A", "D"])));
    }
}

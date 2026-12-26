//! 各操作のダイアログの中身と、画面の表示に使う変換。

use super::build_model::{dockerfile_example, path_of, suspicious_args};
use super::form::{self, field, request, Field, Form, Group, Kind, Request, Spec, Values};
use super::schedule_model::{outcome_label, sample, step_label, when_label, OPS, WEEKDAYS};
use super::template::parse_template;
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
    out.extend(["masked", "history"].map(|k| (k, String::new())));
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

/// 作り直しで置き換える元のコンテナ（ID と名前）。
type Replace = Option<(String, String)>;

fn create_request(v: &Values, create_only: bool, replace: &Replace) -> Result<Request, String> {
    let mut body = run_body(v)?;
    body["create_only"] = json!(create_only);
    let replace = replace.as_ref().filter(|_| v.on("replace"));
    if let Some((id, _)) = replace {
        body["name"] = opt(v.get("replace_name"));
        body["replace"] = json!(id);
    }
    let mut confirm: Vec<String> = blank_env(v).map(|_| "値が空の環境変数は指定せずに作成します。".to_string()).into_iter().collect();
    if let Some((_, name)) = replace {
        confirm.push(format!("コンテナ {name} を削除してから作り直します。コンテナ内だけにあるデータは失われます。"));
    }
    let mut r = request("POST", "/containers", body, if create_only { "作成しました" } else { "起動しました" })?;
    r.confirm = (!confirm.is_empty()).then(|| confirm.join("\n"));
    Ok(r)
}

fn delete_history(v: &Values, all: bool) -> Result<Request, String> {
    let body = if all {
        json!({ "all": true })
    } else {
        json!({ "id": v.get("history").parse::<i64>().map_err(|_| "先に、削除する履歴を選んでください")? })
    };
    let mut r = request("DELETE", "/run-history", body, "履歴を削除しました")?;
    r.confirm = Some(format!("{}を削除します。", if all { "実行設定の履歴をすべて" } else { "選んだ履歴を" }));
    Ok(r)
}

/// OS のファイル選択でテンプレート（JSON）を選び、入力欄へ入れる。
fn load_template(_: &mut Form, window: &mut Window, cx: &mut Context<Form>) {
    let picked = cx.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple: false, prompt: None });
    cx.spawn_in(window, async move |this, cx| {
        let result = match picked.await {
            Ok(Ok(Some(paths))) => match paths.first() {
                Some(p) => read_template(p),
                None => return,
            },
            Ok(Ok(None)) => return,
            Ok(Err(e)) => Err(format!("ファイルの選択画面を開けません: {e}")),
            Err(_) => return,
        };
        let _ = this.update_in(cx, |form, window, cx| match result {
            Ok(t) => {
                let mut values = run_values(&t["spec"]);
                values.push(("template", text(&t, "name")));
                form.set(&values, window, cx);
                form.set_error("", cx);
            }
            Err(why) => form.set_error(format!("テンプレートのファイルを読み込めません。{why}"), cx),
        });
    })
    .detach();
}

fn read_template(path: &std::path::Path) -> Result<Value, String> {
    if std::fs::metadata(path).map_err(|e| e.to_string())?.len() > 256 * 1024 {
        return Err("256 KB 以下のファイルを選んでください".into());
    }
    parse_template(&std::fs::read_to_string(path).map_err(|e| e.to_string())?)
}

/// タグ・ダイジェストと、Docker Hub の省略できる部分を除いたイメージ名。
fn image_repo(image: &str) -> &str {
    let s = image.trim().split('@').next().unwrap_or("");
    // 最後の `/` より前の `:` はレジストリのポート
    let s = match s.rfind(':') {
        Some(i) if !s[i..].contains('/') => &s[..i],
        _ => s,
    };
    let s = s.strip_prefix("docker.io/").unwrap_or(s);
    s.strip_prefix("library/").unwrap_or(s)
}

/// 同じイメージ（タグ違いを含む）の設定を先頭に寄せる。
fn same_image_first(list: &Value, image: &str) -> Vec<Value> {
    let mut list = list.as_array().cloned().unwrap_or_default();
    if !image.is_empty() {
        list.sort_by_key(|x| image_repo(x["spec"]["image"].as_str().unwrap_or("")) != image_repo(image));
    }
    list
}

/// コンテナの作成・実行。`image` が空でなければ最初から入れる。
pub fn run(client: Arc<Client>, app: WeakEntity<App>, image: String, window: &mut Window, cx: &mut Context<App>) {
    cx.spawn_in(window, async move |_, cx| {
        let templates = client.call("GET", "/templates", None).await;
        let history = client.call("GET", "/run-history", None).await;
        let mut presets = vec![];
        for h in same_image_first(&history.body, &image) {
            let mut values = run_values(&h["spec"]);
            let masked: Vec<&str> = h["masked"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
            for v in &mut values {
                match v.0 {
                    "masked" => v.1 = masked.join("\n"),
                    "history" => v.1 = h["id"].to_string(),
                    _ => {}
                }
            }
            let when = fmt_time(h["used_at"].as_i64().unwrap_or(0));
            presets.push((format!("{when} {} {}", text(&h["spec"], "image"), text(&h["spec"], "name")), values));
        }
        for t in same_image_first(&templates.body, &image) {
            let mut values = run_values(&t["spec"]);
            values.push(("template", text(&t, "name")));
            presets.push((format!("テンプレート: {}", text(&t, "name")), values));
        }
        if !image.is_empty() {
            // 選んだイメージは、履歴やテンプレートを選んでも変えない
            presets.iter_mut().for_each(|p| p.1.retain(|(k, _)| *k != "image"));
        }
        let mut fields = run_fields();
        fields[0].value = image;
        fields.push(field("template", "テンプレート名（保存・削除するとき）", Kind::Text));
        let mut spec = Spec::new("コンテナの作成・実行", "実行", |v| create_request(v, false, &None))
            .fields(fields)
            .note(blank_env)
            .tool("テンプレートのファイルを読み込む（.json）", load_template)
            .also("作成のみ", |v| create_request(v, true, &None))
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
            })
            .also("選んだ履歴を削除", |v| delete_history(v, false))
            .also("履歴をすべて削除", |v| delete_history(v, true));
        spec.presets = presets;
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
            // 置き換えるときは元の名前、別名で追加するときは別の名前を入れる
            fields[1].value = format!("{name}-2");
            fields[1].show = Some(|v| !v.on("replace"));
            fields.insert(2, field("replace_name", "コンテナ名", Kind::Text).with(name.clone()).when(|v| v.on("replace")));
            fields.push(field(
                "replace",
                format!("元のコンテナ {name} を削除して置き換える（コンテナ内だけのデータは失われます）"),
                Kind::Check,
            ));
            let notes: Vec<&str> = r.body["notes"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
            let replace = Some((id, name.clone()));
            let spec =
                Spec::new(format!("{name} を設定を変えて作り直す"), "実行", move |v| create_request(v, false, &replace))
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

/// ビルドのシークレット 1 件の項目。
fn secret_fields() -> Vec<Field> {
    let kinds = [("file", "ファイル"), ("value", "値を入力"), ("env", "PC の環境変数")];
    vec![
        field("id", "ID（例: api_key）", Kind::Text),
        field("kind", "渡し方", Kind::Choice(kinds.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect())).with("file"),
        field("path", "ファイルのパス（例: C:\\keys\\token.txt）", Kind::Text).when(|v| v.get("kind") == "file"),
        // 伏せ字の欄と、ほかの欄を分ける（入力した値が、伏せ字でない欄に出ないように）
        field("value", "値（保存しません。複数行の値はファイルで渡してください）", Kind::Password).when(|v| v.get("kind") == "value"),
        field("name", "環境変数の名前（例: API_KEY）", Kind::Text).when(|v| v.get("kind") == "env"),
    ]
}

fn build_secret(v: &Values) -> Value {
    let id = v.get("id");
    match v.get("kind") {
        "value" => json!({ "id": id, "type": "value", "value": v.raw("value") }),
        "env" => json!({ "id": id, "type": "env", "name": v.get("name") }),
        _ => json!({ "id": id, "type": "file", "path": path_of(v.get("path")) }),
    }
}

fn build_note(v: &Values) -> Option<String> {
    let mut out = vec![];
    let risky = suspicious_args(&v.lines("args"));
    if !risky.is_empty() {
        out.push(format!(
            "ビルド引数（{}）の値はイメージの履歴に残り、イメージを入手した人が読めます。秘密の値はシークレットで渡してください。",
            risky.join(", ")
        ));
    }
    if let Some(first) = v.rows("secrets").first() {
        out.push(format!("Dockerfile では次のように受け取ります:\n{}", dockerfile_example(first.get("id"), first.get("kind"))));
    }
    (!out.is_empty()).then(|| out.join("\n"))
}

pub fn build(app: WeakEntity<App>, window: &mut Window, cx: &mut gpui_kit::App) {
    let spec = Spec::new("イメージのビルド", "ビルド", |v| {
        let body = json!({
            "context": path_of(required(v, "context", "フォルダ")?), "dockerfile": opt(&path_of(v.get("dockerfile"))), "tags": v.lines("tags"),
            "build_args": v.lines("args"), "target": opt(v.get("target")), "no_cache": v.on("no_cache"), "pull": v.on("pull"),
            "secrets": v.rows("secrets").iter().map(build_secret).collect::<Vec<_>>(),
        });
        request("POST", "/images/build", body, "ビルドを開始しました。進捗は「ジョブ・操作ログ」で確認できます")
    })
    .fields(vec![
        field("context", "フォルダ（絶対パス）", Kind::Text),
        field("dockerfile", "Dockerfile（空ならフォルダ直下）", Kind::Text),
        field("tags", "タグ（1 行 1 件）", Kind::Multi),
        field("args", "ビルド引数（KEY=VALUE）", Kind::Multi),
        field("target", "ターゲット", Kind::Text),
        field("no_cache", "キャッシュを使わない", Kind::Check),
        field("pull", "ベースイメージを取り直す", Kind::Check),
    ])
    .group(Group::new("secrets", "シークレット（ビルド中だけ渡し、イメージに残さない）", "シークレット", secret_fields, vec![]))
    .note(build_note);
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

/// ファイルを選び、中身をシークレットの値の欄へ入れる。
fn load_secret(_: &mut Form, window: &mut Window, cx: &mut Context<Form>) {
    let picked = cx.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple: false, prompt: None });
    cx.spawn_in(window, async move |this, cx| {
        let Ok(Ok(Some(paths))) = picked.await else { return };
        let Some(path) = paths.first() else { return };
        let read = if std::fs::metadata(path).is_ok_and(|m| m.len() > 64 * 1024) {
            Err("64 KB 以下のファイルを選んでください".to_string())
        } else {
            std::fs::read_to_string(path).map_err(|e| format!("ファイルを読めません: {e}"))
        };
        let _ = this.update_in(cx, |form, window, cx| match read {
            Ok(text) => form.set(&[("multi", "1".into()), ("text", text)], window, cx),
            Err(e) => form.set_error(e, cx),
        });
    })
    .detach();
}

/// シークレットの登録（`name` が `None`）か値の変更。
pub fn secret(app: WeakEntity<App>, name: Option<&str>, window: &mut Window, cx: &mut gpui_kit::App) {
    let name = name.map(String::from);
    let mut fields = vec![
        field("value", "値（伏せ字）", Kind::Password).when(|v| !v.on("multi")),
        field("multi", "複数行の値を入力する（値が画面に表示されます）", Kind::Check),
        field("text", "値（64 KB まで）", Kind::Multi).when(|v| v.on("multi")),
        field("image", "補助コンテナのイメージ（空なら alpine:latest）", Kind::Text),
    ];
    if name.is_none() {
        fields.insert(0, field("name", "名前（英数字と _.-）", Kind::Text));
    }
    let title = name.as_ref().map_or_else(|| "シークレットの登録".into(), |n| format!("{n} の値を変更"));
    let spec = Spec::new(title, "保存", move |v| {
        // 改行は LF にそろえる
        let value = if v.on("multi") { v.raw("text").replace("\r\n", "\n") } else { v.raw("value").to_string() };
        if value.is_empty() {
            return Err("値を入力してください".into());
        }
        let n = match &name {
            Some(n) => n.clone(),
            None => required(v, "name", "名前")?.to_string(),
        };
        let method = if name.is_some() { "PUT" } else { "POST" };
        request(method, "/secrets", json!({ "name": n, "value": value, "image": v.get("image") }), "保存しました")
    })
    .fields(fields)
    .message("値は wslc のボリュームに暗号化せずに置きます。登録した後は、この画面では読み出せません。")
    .tool("値をファイルから読み込む", load_secret);
    form::open(app, spec, window, cx);
}

// ---------- スケジュール ----------

/// UNIX 秒（ミリ秒でも可）を現地時刻にする。
pub fn fmt_time(t: i64) -> String {
    let t = if t > 100_000_000_000 { t / 1000 } else { t };
    match jiff::Timestamp::from_second(t) {
        Ok(ts) if t > 0 => ts.to_zoned(jiff::tz::TimeZone::system()).strftime("%-m/%-d %H:%M").to_string(),
        _ => "—".into(),
    }
}

fn choices(list: &[(&str, &str)]) -> Kind {
    Kind::Choice(list.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect())
}

fn step_fields() -> Vec<Field> {
    let runs = [("ok", "前の手順が成功したら"), ("changed", "変化があったら"), ("always", "必ず（失敗・取消の後も）")];
    let states = [("stopped", "停止している"), ("running", "起動している")];
    let command: fn(&Values) -> bool = |v| matches!(v.get("op"), "exec" | "check");
    let backup: fn(&Values) -> bool = |v| v.get("op") == "backup";
    vec![
        field("op", "手順の種類", choices(&OPS)).with("start"),
        field("run", "実行する条件", choices(&runs)).with("ok"),
        field("container", "コンテナ", Kind::Text).when(|v| v.get("op") != "backup"),
        field("state", "状態", choices(&states)).with("stopped").when(|v| v.get("op") == "confirm"),
        field("command", "コマンド（コンテナの中の /bin/sh で実行する 1 行）", Kind::Text).when(command),
        field("volume", "ボリューム", Kind::Text).when(backup),
        field("dir", "保存先のフォルダ（この PC の絶対パス）", Kind::Text).when(backup),
        field("keep", "残す世代の数（0 は消さない）", Kind::Text).with("0").when(backup),
        field("image", "補助イメージ（空なら alpine:latest）", Kind::Text).when(backup),
        field("timeout", "制限時間（分）", Kind::Text).with("60").when(|v| matches!(v.get("op"), "confirm" | "exec" | "check" | "backup")),
    ]
}

/// 保存された手順を、入力欄の値にする。
fn step_values(s: &Value) -> Vec<(&'static str, String)> {
    let or = |k: &str, d: &str| s[k].as_str().unwrap_or(d).to_string();
    vec![
        ("op", or("op", "start")),
        ("run", or("run", "ok")),
        ("container", or("container", "")),
        ("state", if s["running"] == true { "running" } else { "stopped" }.to_string()),
        ("command", or("command", "")),
        ("volume", or("volume", "")),
        ("dir", or("dir", "")),
        ("keep", s["keep"].as_u64().unwrap_or(0).to_string()),
        ("image", or("image", "")),
        ("timeout", s["timeout_min"].as_u64().unwrap_or(60).to_string()),
    ]
}

fn step_json(v: &Values) -> Value {
    let op = v.get("op");
    let num = |k: &str| v.get(k).parse::<u32>().unwrap_or(0);
    let mut s = json!({ "op": op, "run": v.get("run"), "timeout_min": num("timeout") });
    if op == "backup" {
        s["volume"] = json!(v.get("volume"));
        s["dir"] = json!(v.get("dir"));
        s["keep"] = json!(num("keep"));
        s["image"] = json!(v.get("image"));
    } else {
        s["container"] = json!(v.get("container"));
    }
    match op {
        "exec" | "check" => s["command"] = json!(v.get("command")),
        "confirm" => s["running"] = json!(v.get("state") == "running"),
        _ => {}
    }
    s
}

fn when_json(v: &Values) -> Value {
    let num = |k: &str| v.get(k).parse::<u32>().unwrap_or(0);
    match v.get("kind") {
        "interval" => json!({ "kind": "interval", "minutes": num("minutes") }),
        "monthly" => json!({ "kind": "monthly", "day": num("day").min(99), "time": v.get("time") }),
        "once" => json!({ "kind": "once", "at": v.get("at") }),
        _ => {
            let days: Vec<usize> = (0..7).filter(|&i| v.lines("days").iter().any(|d| d == WEEKDAYS[i])).collect();
            json!({ "kind": "weekly", "days": days, "time": v.get("time") })
        }
    }
}

fn use_sample(kind: &'static str) -> impl Fn(&mut Form, &mut Window, &mut Context<Form>) {
    move |form, window, cx| {
        let (title, steps) = sample(kind);
        if form.value("name", cx).is_empty() {
            form.set(&[("name", title.to_string())], window, cx);
        }
        form.set_rows("steps", steps.iter().map(step_values).collect(), window, cx);
    }
}

/// 実行の記録を読みやすい文にする。
fn history_text(runs: &Value) -> String {
    let runs = runs.as_array().cloned().unwrap_or_default();
    if runs.is_empty() {
        return "まだ実行していません。".into();
    }
    let mut out = vec![];
    for r in &runs {
        let at = fmt_time(r["started_at"].as_i64().unwrap_or(0));
        out.push(format!("■ {at} {} {}（{}）", outcome_label(&text(r, "outcome")), text(r, "message"), text(r, "trigger")));
        for i in r["items"].as_array().into_iter().flatten() {
            let mark = match i["state"].as_str() {
                Some("ok") => "✓",
                Some("failed") => "✕",
                _ => "－",
            };
            out.push(format!("  {mark} {} {}", text(i, "name"), text(i, "message")));
            out.extend(text(i, "output").lines().map(|l| format!("      {l}")));
        }
        out.push(String::new());
    }
    out.push("新しい順に 30 件まで残ります。出力は手順ごとに末尾の 4000 文字までです。".into());
    out.join("\n")
}

pub fn schedule_history(client: Arc<Client>, id: i64, window: &mut Window, cx: &mut Context<App>) {
    cx.spawn_in(window, async move |_, cx| {
        let r = client.call("GET", &format!("/schedules/{id}/runs"), None).await;
        let out = if r.status == 200 { history_text(&r.body["runs"]) } else { r.message() };
        let _ = cx.update(|window, cx| terminal::open_text("実行の記録", out, window, cx));
    })
    .detach();
}

/// 手順の説明と、実行の間隔の説明（一覧に出す）。
pub fn schedule_summary(spec: &Value) -> (String, Vec<String>) {
    (when_label(&spec["when"]), spec["steps"].as_array().into_iter().flatten().map(step_label).collect())
}

/// スケジュールの追加（`current` が `None`）か編集。
pub fn schedule(app: WeakEntity<App>, current: Option<(i64, Value)>, window: &mut Window, cx: &mut Context<App>) {
    cx.spawn_in(window, async move |this, cx| {
        let Ok(client) = this.read_with(cx, |a, _| a.client.clone()) else { return };
        // 名前の候補。今は無い名前も入力できる
        let containers = client.call("GET", "/containers?all=true", None).await;
        let volumes = client.call("GET", "/volumes", None).await;
        let names = |v: &Value, key: &str| {
            v.as_array().into_iter().flatten().map(|c| text(c, key)).filter(|n| !n.is_empty()).collect::<Vec<_>>().join(", ")
        };
        let hint = format!(
            "コンテナ: {} ／ ボリューム: {}",
            containers.body.as_array().into_iter().flatten().map(super::pages::container_name).collect::<Vec<_>>().join(", "),
            names(&volumes.body, "Name")
        );
        let _ = cx.update(|window, cx| open_schedule(app, current, hint, window, cx));
    })
    .detach();
}

fn open_schedule(app: WeakEntity<App>, current: Option<(i64, Value)>, hint: String, window: &mut Window, cx: &mut gpui_kit::App) {
    let spec_value = current.as_ref().map_or(Value::Null, |c| c.1.clone());
    let w = &spec_value["when"];
    let or = |v: &Value, d: &str| v.as_str().unwrap_or(d).to_string();
    let days: Vec<&str> = match w["days"].as_array() {
        Some(a) => a.iter().filter_map(|d| WEEKDAYS.get(d.as_u64()? as usize).copied()).collect(),
        None => WEEKDAYS.to_vec(),
    };
    let kinds = [("weekly", "曜日と時刻"), ("monthly", "毎月"), ("interval", "一定間隔"), ("once", "1 回だけ")];
    let flag = |b: bool| if b { "1" } else { "" };
    let id = current.as_ref().map(|c| c.0);
    let steps = match spec_value["steps"].as_array() {
        Some(a) => a.iter().map(step_values).collect(),
        None => vec![step_values(&json!({ "op": "start" }))],
    };
    let fields = vec![
        field("name", "名前", Kind::Text).with(text(&spec_value, "name")),
        field("kind", "実行する時期", choices(&kinds)).with(or(&w["kind"], "weekly")),
        field("days", "曜日", Kind::Multiple(WEEKDAYS.iter().map(|d| d.to_string()).collect()))
            .with(days.join("\n"))
            .when(|v| v.get("kind") == "weekly"),
        field("day", "日（その月に無い日は月末）", Kind::Text)
            .with(w["day"].as_u64().unwrap_or(1).to_string())
            .when(|v| v.get("kind") == "monthly"),
        field("time", "時刻（例: 03:30）", Kind::Text)
            .with(or(&w["time"], "09:00"))
            .when(|v| matches!(v.get("kind"), "weekly" | "monthly")),
        field("minutes", "間隔（分）", Kind::Text)
            .with(w["minutes"].as_u64().unwrap_or(60).to_string())
            .when(|v| v.get("kind") == "interval"),
        field("at", "日時（例: 2026-01-31T09:00）", Kind::Text).with(or(&w["at"], "")).when(|v| v.get("kind") == "once"),
        field("enabled", "有効", Kind::Check).with(flag(spec_value["enabled"] != false)),
        field("catch_up", "動いていない間に過ぎた予定を、動き始めたときに 1 回だけ実行する", Kind::Check)
            .with(flag(spec_value["catch_up"] == true)),
    ];
    let title = if id.is_some() { "スケジュールの編集" } else { "スケジュールの追加" };
    let mut spec = Spec::new(title, "保存", move |v| {
        let steps: Vec<Value> = v.rows("steps").iter().map(step_json).collect();
        let body = json!({ "name": required(v, "name", "名前")?, "enabled": v.on("enabled"), "catch_up": v.on("catch_up"),
                           "when": when_json(v), "steps": steps });
        match id {
            Some(id) => request("PUT", format!("/schedules/{id}"), body, "保存しました"),
            None => request("POST", "/schedules", body, "追加しました"),
        }
    })
    .fields(fields)
    .group(Group::new("steps", format!("手順（上から順に実行）　{hint}"), "手順を追加", step_fields, steps).ordered())
    .message("手順が失敗すると、後の手順は「必ず」のものだけを実行します。止めたコンテナを起動する手順は「必ず」にしてください。コマンドと出力はそのまま記録に残るため、パスワードなどを書かないでください。");
    if id.is_none() {
        spec =
            spec.tool("見本: DB を止めてバックアップ", use_sample("backup")).tool("見本: 証明書が変わったらリロード", use_sample("cert"));
    }
    form::open(app, spec, window, cx);
}

/// ダイアログを全部閉じる（接続先を替えるとき）。
pub fn close_all(window: &mut Window, cx: &mut gpui_kit::App) {
    window.close_all_dialogs(cx);
}

#[cfg(test)]
mod tests {
    // `super::*` だと GPUI の `test` マクロが入るため、要るものだけを取り込む
    use super::{parse_ports, parse_ranges, split_env, step_values, DEFAULT_EXCLUDE};
    use serde_json::json;

    #[test]
    fn steps_round_trip() {
        let saved = json!({ "op": "backup", "run": "always", "timeout_min": 90, "volume": "vol", "dir": "C:\\back up",
                            "keep": 3, "image": "" });
        let values = step_values(&saved);
        assert_eq!(values.iter().find(|v| v.0 == "timeout").unwrap().1, "90");
        assert_eq!(values.iter().find(|v| v.0 == "keep").unwrap().1, "3");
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

//! 接続図：コンテナとイメージ・ネットワーク・保存先・通信のつながりの取得と、設定の変更。
//!
//! - 環境変数の値は画面に送らない。名前だけを返し、変更しないものは反映のときに `inspect` から引き継ぐ
//! - 通信の向きは wslc から取れない。環境変数の `コンテナ名:ポート` からの推定と、利用者の登録で示す
//! - 項目ごとの `inspect` は件数が多いため、画面下のコンソールには記録しない（一覧の取得は記録する）

use crate::handlers::{audit, exec, op_response};
use crate::http::{ApiError, Authed};
use crate::recreate::{from_inspect, strings};
use crate::secrets::listed;
use crate::session::Session;
use crate::AppState;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use futures_util::future::join_all;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::{Arc, Mutex};
use wslc_commands::{self as c, ContainerAction, RunSpec};
use wslc_model::{parse_inspect, parse_list, ContainerSummary, ImageSummary, NamedResource};
use wslc_runner::{CancelToken, CommandResult, WslcCommand};

type R<T = Response> = Result<T, ApiError>;

/// コンテナから、ほかのコンテナのポートへの通信。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Link {
    pub to: String,
    pub port: u16,
    /// 推定の元の環境変数名。空なら利用者の登録
    #[serde(default)]
    pub by: String,
}

// ---------- inspect の読み取り ----------

fn network_names(v: &Value) -> Vec<String> {
    v["NetworkSettings"]["Networks"].as_object().map(|m| m.keys().cloned().collect()).unwrap_or_default()
}

/// ほかのネットワークに付け替えられない設定（host・none・ほかのコンテナと共有）か。
fn fixed_network(v: &Value) -> bool {
    let fixed = |n: &str| n == "host" || n == "none" || n.starts_with("container:");
    fixed(v["HostConfig"]["NetworkMode"].as_str().unwrap_or("")) || network_names(v).iter().any(|n| fixed(n))
}

/// podman の root 以外の既定のネットワークか。動いている間も止めている間も、ほかのネットワークに接続できない。
fn user_network(v: &Value) -> bool {
    v["HostConfig"]["NetworkMode"].as_str().is_some_and(|n| n.starts_with("pasta") || n.starts_with("slirp4netns"))
}

fn is_running(v: &Value) -> bool {
    v["State"]["Running"] == true || v["State"]["Status"].as_str().is_some_and(|s| s.eq_ignore_ascii_case("running"))
}

/// イメージから来た環境変数とコマンドを除く（イメージを変えたときに、古いイメージの値を持ち越さないため）。
fn without_image_defaults(mut spec: RunSpec, image: Option<&Value>) -> RunSpec {
    if let Some(i) = image {
        let env = strings(&i["Config"]["Env"]);
        spec.env.retain(|e| !env.contains(e));
        if spec.command == strings(&i["Config"]["Cmd"]) {
            spec.command.clear();
        }
    }
    spec
}

/// 作り直すと失われる、イメージの既定から変えた設定。
fn lost_settings(v: &Value, image: Option<&Value>) -> Vec<&'static str> {
    let Some(i) = image else { return vec![] };
    let empty = |x: &Value| {
        x.is_null() || x.as_str() == Some("") || x.as_array().is_some_and(|a| a.is_empty()) || x.as_object().is_some_and(|o| o.is_empty())
    };
    let mut lost: Vec<&str> =
        [("Entrypoint", "ENTRYPOINT の上書き"), ("User", "実行ユーザー"), ("WorkingDir", "作業フォルダ"), ("Labels", "ラベル")]
            .into_iter()
            .filter(|(k, _)| {
                let (a, b) = (&v["Config"][k], &i["Config"][k]);
                // podman は、作業フォルダの既定の `/` を書き、4 系は ENTRYPOINT を空白でつないだ文字列にする
                let same = a == b
                    || (*k == "WorkingDir" && a == "/" && empty(b))
                    || (*k == "Entrypoint" && a.as_str().is_some_and(|a| a == crate::recreate::strings(b).join(" ")));
                !empty(a) && !same
            })
            .map(|(_, label)| label)
            .collect();
    if crate::recreate::has_unsupported_publish(v) {
        lost.push("特定の IPv6 アドレスでのポート公開");
    }
    lost
}

/// 待ち受けポート（`80`、`53/udp`）。コンテナ・イメージの EXPOSE と、公開ポートから集める。
fn listen_ports(v: &Value, image: Option<&Value>, spec: &RunSpec) -> Vec<String> {
    let mut out = BTreeSet::new();
    for o in [Some(v), image].into_iter().flatten().filter_map(|x| x["Config"]["ExposedPorts"].as_object()) {
        out.extend(o.keys().cloned());
    }
    out.extend(spec.ports.iter().filter_map(|p| p.rsplit_once(':')).map(|(_, p)| p.to_string()));
    let names: BTreeSet<String> = out.iter().map(|p| p.trim_end_matches("/tcp").to_string()).collect();
    let mut v: Vec<String> = names.into_iter().collect();
    v.sort_by_key(|p| p.split('/').next().and_then(|n| n.parse::<u32>().ok()).unwrap_or(u32::MAX));
    v
}

/// `元:先[:オプション]` → (元, 先, 読取専用)。元は Windows のパス（`C:\data`）のことがある。
pub(crate) fn split_volume(s: &str) -> (String, String, bool) {
    let (body, opts) = match s.rsplit_once(':') {
        Some((b, o)) if !o.starts_with('/') => (b, o),
        _ => (s, ""),
    };
    let (src, dst) = body.rsplit_once(':').unwrap_or(("", body));
    (src.into(), dst.into(), opts.split(',').any(|o| o == "ro"))
}

/// バイト数を `512m`・`2g` の形にする（割り切れなければそのまま）。
fn short_memory(s: &str) -> String {
    match s.parse::<u64>() {
        Ok(n) if n > 0 && n % (1 << 30) == 0 => format!("{}g", n >> 30),
        Ok(n) if n > 0 && n % (1 << 20) == 0 => format!("{}m", n >> 20),
        _ => s.to_string(),
    }
}

/// 環境変数の値にある `コンテナ名:ポート` を、そのコンテナへの通信とみなす。
fn infer_links(own: &str, env: &[String], names: &[String]) -> Vec<Link> {
    let part = |ch: char| ch.is_ascii_alphanumeric() || "_.-".contains(ch);
    let mut out: Vec<Link> = vec![];
    for (key, value) in env.iter().filter_map(|e| e.split_once('=')) {
        for (i, _) in value.match_indices(':') {
            let head = &value[..i];
            let host = &head[head.rfind(|ch| !part(ch)).map(|p| p + head[p..].chars().next().map_or(1, char::len_utf8)).unwrap_or(0)..];
            let digits: String = value[i + 1..].chars().take_while(char::is_ascii_digit).collect();
            // 後ろに文字が続くもの（パスワードの一部など）は数字だけのポートとみなさない
            if value[i + 1 + digits.len()..].chars().next().is_some_and(part) {
                continue;
            }
            let Ok(port) = digits.parse::<u16>() else { continue };
            if port > 0 && host != own && names.iter().any(|n| n == host) && !out.iter().any(|l| l.to == host && l.port == port) {
                out.push(Link { to: host.into(), port, by: key.into() });
            }
        }
    }
    out
}

// ---------- 取得 ----------

/// コンソールに記録しない取得。
pub(crate) async fn quiet(state: &AppState, s: &Session, cmd: WslcCommand) -> Option<CommandResult> {
    let _p = s.limiter.acquire().await.ok()?;
    Some(state.exec.run(&s.identity, cmd, CancelToken::new()).await)
}

pub(crate) fn first_object(r: CommandResult) -> Option<Value> {
    if r.outcome.is_ok() {
        parse_inspect(&r.stdout).ok()?.into_iter().next()
    } else {
        None
    }
}

async fn inspect_image(state: &AppState, s: &Session, reference: &str) -> Option<Value> {
    first_object(quiet(state, s, c::image_inspect(reference).ok()?).await?)
}

/// コンテナの元のイメージ。タグは付け替わるので、ID があれば ID で引く。
fn image_of(v: &Value) -> String {
    let id = v["Image"].as_str().unwrap_or("");
    if id.is_empty() {
        v["Config"]["Image"].as_str().unwrap_or("").to_string()
    } else {
        id.to_string()
    }
}

/// 一覧のイメージのうち、コンテナの元になったものの参照。無ければ指定された名前のまま。
fn image_key(images: &[ImageSummary], id: &str, text: &str) -> String {
    let named = |i: &ImageSummary| i.reference() == text || i.reference() == format!("{text}:latest");
    // podman の `inspect` の ID には `sha256:` が付かない
    let bare = |s: &str| s.trim_start_matches("sha256:").to_string();
    let same = || images.iter().filter(|i| !id.is_empty() && bare(&i.id) == bare(id));
    same()
        .find(|i| named(i))
        .or_else(|| same().next())
        .or_else(|| images.iter().find(|i| named(i)))
        .map(ImageSummary::reference)
        .unwrap_or_else(|| text.to_string())
}

fn container_json(
    x: &ContainerSummary,
    v: Option<&Value>,
    image: Option<&Value>,
    images: &[ImageSummary],
    names: &[String],
    saved: &[Link],
) -> Value {
    let name = x.name();
    let mut out = json!({
        "id": x.id, "name": name, "running": x.is_running(), "state": x.state,
        "image": image_key(images, v.and_then(|v| v["Image"].as_str()).unwrap_or(""), &x.image),
        "nets": x.networks.split(',').map(str::trim).filter(|n| !n.is_empty()).collect::<Vec<_>>(),
        "editable": false, "listen": [], "ports": [], "mounts": [], "env": [], "command": [],
        "cpu": "", "mem": "", "restart": "no", "restarts": {}, "lost": [],
        "links": saved,
    });
    // 一覧の取得の後に消えたコンテナなど、詳細が取れないものは一覧の情報だけで表示する
    let Some(v) = v else { return out };
    let spec = without_image_defaults(from_inspect(v).0, image);
    let mut links = infer_links(&name, &spec.env, names);
    links.extend(saved.iter().filter(|l| !links.iter().any(|i| i.to == l.to && i.port == l.port)).cloned().collect::<Vec<_>>());
    let nets = network_names(v);
    if !nets.is_empty() {
        out["nets"] = json!(nets);
    }
    out["editable"] = json!(!fixed_network(v));
    out["listen"] = json!(listen_ports(v, image, &spec));
    out["ports"] = spec
        .ports
        .iter()
        .filter_map(|p| p.rsplit_once(':'))
        .map(|(host, to)| json!({ "host": host, "to": to.trim_end_matches("/tcp") }))
        .collect();
    out["mounts"] =
        spec.volumes.iter().map(|m| split_volume(m)).map(|(src, dst, ro)| json!({ "src": src, "dst": dst, "ro": ro })).collect();
    out["env"] = spec.env.iter().map(|e| json!({ "name": e.split('=').next().unwrap_or("") })).collect();
    out["command"] = json!(spec.command);
    out["cpu"] = json!(spec.cpus.unwrap_or_default());
    out["mem"] = json!(short_memory(&spec.memory.unwrap_or_default()));
    out["restart"] = json!(spec.restart.unwrap_or_else(|| "no".into()));
    out["restarts"] = json!(crate::restarts::from_inspect(v));
    out["lost"] = json!(lost_settings(v, image));
    out["links"] = json!(links);
    out
}

pub async fn get(State(state): State<Arc<AppState>>, Authed(s): Authed) -> R {
    let lists =
        join_all([c::container_list(true), c::image_list(), c::network_list(), c::volume_list()].map(|cmd| exec(&state, &s, cmd))).await;
    let lists = lists.into_iter().collect::<Result<Vec<_>, _>>()?;
    if let Some(bad) = lists.iter().find(|r| !r.outcome.is_ok()) {
        return Ok(op_response(bad, None));
    }
    let containers: Vec<ContainerSummary> = listed(&lists[0], parse_list)?;
    let images: Vec<ImageSummary> = listed(&lists[1], parse_list)?;
    let networks: Vec<NamedResource> = listed(&lists[2], parse_list)?;
    let volumes: Vec<NamedResource> = listed(&lists[3], parse_list)?;

    let details: Vec<Option<Value>> =
        join_all(containers.iter().map(|x| async { first_object(quiet(&state, &s, c::container_inspect(&x.id).ok()?).await?) })).await;
    let refs: BTreeSet<String> = details.iter().flatten().map(image_of).filter(|i| !i.is_empty()).collect();
    let configs: HashMap<String, Value> = join_all(refs.into_iter().map(|i| async { inspect_image(&state, &s, &i).await.map(|v| (i, v)) }))
        .await
        .into_iter()
        .flatten()
        .collect();

    let names: Vec<String> = containers.iter().map(ContainerSummary::name).collect();
    let mut saved = {
        state.store.ready(&s.scope()).map_err(crate::handlers::internal)?;
        state.store.links(&s.scope(), s.user.elevated)
    };
    let list: Vec<Value> = containers
        .iter()
        .zip(&details)
        .map(|(x, v)| {
            let image = v.as_ref().and_then(|v| configs.get(&image_of(v)));
            container_json(x, v.as_ref(), image, &images, &names, &saved.remove(&x.name()).unwrap_or_default())
        })
        .collect();
    let used = |r: &str| list.iter().any(|x| x["image"] == *r);
    Ok(Json(json!({
        "containers": list,
        // 名前の無い未使用のイメージは出さない（片付けはイメージの画面で行う）
        "images": images.iter().filter(|i| !i.is_dangling() || used(&i.reference()))
            .map(|i| json!({ "id": i.reference(), "note": i.size })).collect::<Vec<_>>(),
        "networks": networks.iter().map(|n| json!({ "id": n.name, "note": n.driver })).collect::<Vec<_>>(),
        "volumes": volumes.iter().map(|v| json!({ "id": v.name, "note": "" })).collect::<Vec<_>>(),
    }))
    .into_response())
}

#[derive(Deserialize)]
pub struct LinksBody {
    container: String,
    links: Vec<Link>,
}

/// 利用者が登録した通信を、コンテナごとに置き換える（推定したものは保存しない）。
pub async fn put_links(State(state): State<Arc<AppState>>, Authed(s): Authed, Json(b): Json<LinksBody>) -> R {
    c::check_name("コンテナ名", &b.container)?;
    if b.links.len() > 100 {
        return Err(ApiError::bad("登録できる接続先は、コンテナごとに 100 件までです"));
    }
    for l in &b.links {
        c::check_name("接続先のコンテナ名", &l.to)?;
        if l.port == 0 {
            return Err(ApiError::bad("接続先のポートは 1〜65535 で指定してください"));
        }
    }
    let links: Vec<Link> = b.links.into_iter().filter(|l| l.by.is_empty()).collect();
    state
        .store
        .set_links(&s.scope(), s.user.elevated, &b.container, &links)
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    audit(&state, &s, "map links", &b.container, "success");
    Ok(Json(json!({ "ok": true })).into_response())
}

// ---------- 設定の変更 ----------

#[derive(Deserialize)]
pub struct EnvPatch {
    name: String,
    /// 省略すると今の値を引き継ぐ
    #[serde(default)]
    value: Option<String>,
}

/// 変える項目だけを指定する。省略した項目は今の設定のまま。
#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub struct Patch {
    image: Option<String>,
    ports: Option<Vec<String>>,
    volumes: Option<Vec<String>>,
    env: Option<Vec<EnvPatch>>,
    restart: Option<String>,
    cpus: Option<String>,
    memory: Option<String>,
    command: Option<Vec<String>>,
}

#[derive(Deserialize)]
pub struct ConfigureBody {
    /// 指定があればコンテナを作り直す
    #[serde(default)]
    patch: Option<Patch>,
    /// 参加するネットワークの全体。省略すると今のまま
    #[serde(default)]
    networks: Option<Vec<String>>,
}

fn apply(mut spec: RunSpec, p: Patch) -> Result<RunSpec, String> {
    if let Some(env) = p.env {
        let old = std::mem::take(&mut spec.env);
        for e in env {
            let kept = || old.iter().find(|o| o.split_once('=').is_some_and(|(k, _)| k == e.name)).cloned();
            let line = match &e.value {
                Some(v) => Some(format!("{}={v}", e.name)),
                None => kept(),
            };
            spec.env.push(line.ok_or_else(|| format!("環境変数 {} の値を入力してください", e.name))?);
        }
    }
    spec.image = p.image.unwrap_or(spec.image);
    spec.ports = p.ports.unwrap_or(spec.ports);
    spec.volumes = p.volumes.unwrap_or(spec.volumes);
    spec.command = p.command.unwrap_or(spec.command);
    spec.restart = p.restart.or(spec.restart);
    spec.cpus = p.cpus.or(spec.cpus);
    spec.memory = p.memory.or(spec.memory);
    Ok(spec)
}

fn reason(r: &CommandResult) -> String {
    let e = r.stderr.trim();
    if e.is_empty() {
        r.outcome.as_str().to_string()
    } else {
        e.to_string()
    }
}

/// 1 コマンドを実行し、失敗なら理由を返す。
async fn step(state: &AppState, s: &Session, cmd: Result<WslcCommand, c::CommandError>) -> Result<String, String> {
    let r = exec(state, s, cmd.map_err(|e| e.to_string())?).await.map_err(|e| e.1)?;
    if r.outcome.is_ok() {
        Ok(r.stdout)
    } else {
        Err(reason(&r))
    }
}

/// 参加するネットワークを `want` に合わせる。先に接続し、1 つでも失敗したら切断はしない（通信を途切れさせないため）。
/// `None`（今のネットワークを読み取れず、指定も無い）なら何もしない。
async fn sync_networks(state: &AppState, s: &Session, id: &str, want: Option<&[String]>) -> Result<(), String> {
    let Some(want) = want else { return Ok(()) };
    // 環境変数の値を含むため、コンソールには記録しない
    let r = quiet(state, s, c::container_inspect(id).map_err(|e| e.to_string())?).await.ok_or("停止中です")?;
    if !r.outcome.is_ok() {
        return Err(reason(&r));
    }
    let v = parse_inspect(&r.stdout).map_err(|e| e.to_string())?.into_iter().next().unwrap_or(Value::Null);
    let now = network_names(&v);
    let mut failed = vec![];
    for n in want.iter().filter(|n| !now.contains(n)) {
        if let Err(e) = step(state, s, c::network_connect(n, id, true)).await {
            failed.push(format!("{n} に接続できません: {e}"));
        }
    }
    if failed.is_empty() {
        for n in now.iter().filter(|n| !want.contains(n)) {
            if let Err(e) = step(state, s, c::network_connect(n, id, false)).await {
                failed.push(format!("{n} から切断できません: {e}"));
            }
        }
    }
    if failed.is_empty() {
        Ok(())
    } else {
        Err(failed.join("\n"))
    }
}

/// 作成 → ネットワークに接続 → 起動。`Ok(Some(_))` はネットワークだけ失敗。
/// 起動の前に接続するのは、起動した直後からほかのコンテナと通信できるようにするため。
async fn build(state: &AppState, s: &Session, spec: &RunSpec, nets: Option<&[String]>, start: bool) -> Result<Option<String>, String> {
    let out = step(state, s, c::container_run(spec, true)).await?;
    let id = spec.name.clone().unwrap_or_else(|| out.trim().to_string());
    let mut net = sync_networks(state, s, &id, nets).await;
    if start {
        step(state, s, c::container_action(ContainerAction::Start, std::slice::from_ref(&id), false, false, 0)).await?;
        // 起動の前には変えられなかった場合もあるため、もう一度合わせる
        net = sync_networks(state, s, &id, nets).await;
    }
    Ok(net.err())
}

pub async fn configure(State(state): State<Arc<AppState>>, Authed(s): Authed, Path(id): Path<String>, Json(b): Json<ConfigureBody>) -> R {
    // 画面が閉じられても途中で止めない（削除と作成の間で終わるとコンテナを失うため）
    let screen = crate::console::current_screen();
    tokio::spawn(crate::console::SCREEN.scope(screen, async move { run_configure(&state, &s, &id, b).await }))
        .await
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
}

/// 設定を変更しているユーザー。停止・削除・作成の途中に別の変更が割り込むとコンテナを失うため、1 件ずつにする。
/// 同じコンテナを名前でも ID でも指定できるので、コンテナではなくユーザーと権限の単位で数える。
#[derive(Default)]
pub struct Configuring(Mutex<HashSet<String>>);

struct ConfigureGuard<'a>(&'a Configuring, String);

impl Configuring {
    fn begin(&self, key: String) -> Option<ConfigureGuard<'_>> {
        // 断るときにガードを作らない（破棄されると、実行中の側の印まで消してしまう）
        let added = self.0.lock().unwrap().insert(key.clone());
        added.then(|| ConfigureGuard(self, key))
    }
}

impl Drop for ConfigureGuard<'_> {
    fn drop(&mut self) {
        self.0 .0.lock().unwrap().remove(&self.1);
    }
}

async fn run_configure(state: &AppState, s: &Session, id: &str, b: ConfigureBody) -> R {
    let _guard = state.configuring.begin(crate::console::key_of(s)).ok_or_else(|| {
        ApiError::new(StatusCode::CONFLICT, "ほかの設定変更を実行中のため、変更していません。終わってから、もう一度実行してください")
    })?;
    // 環境変数の値を含むため、コンソールには記録しない
    let r = quiet(state, s, c::container_inspect(id)?).await.ok_or_else(|| ApiError::new(StatusCode::SERVICE_UNAVAILABLE, "停止中です"))?;
    if !r.outcome.is_ok() {
        return Ok(op_response(&r, None));
    }
    let v = first_object(r).ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "コンテナがありません"))?;
    if fixed_network(&v) {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "host・none・ほかのコンテナと共有のネットワークを使うコンテナは、接続図から変更できません。コンテナの画面の「作り直し」を使ってください",
        ));
    }
    if b.patch.is_none() && user_network(&v) {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "このコンテナは podman の既定のネットワーク（pasta か slirp4netns）を使っているため、ほかのネットワークに接続できません。コンテナの画面の「作り直し」で作り直すと、接続できるようになります",
        ));
    }
    let before = v["NetworkSettings"]["Networks"].is_object().then(|| network_names(&v));
    let nets = b.networks.or_else(|| before.clone());
    for n in nets.iter().flatten() {
        c::network_connect(n, id, true)?;
    }
    let done = |net: Option<String>| match net {
        None => Json(json!({ "ok": true, "applied": true })).into_response(),
        Some(e) => {
            let msg = format!("ネットワークの変更に失敗しました。ほかの変更は反映済みです。\n{e}");
            (StatusCode::MULTI_STATUS, Json(json!({ "ok": false, "applied": true, "error": msg }))).into_response()
        }
    };
    let Some(patch) = b.patch else {
        let net = sync_networks(state, s, id, nets.as_deref()).await.err();
        audit(state, s, "container networks", id, if net.is_none() { "success" } else { "failure" });
        return Ok(done(net));
    };

    // 元のコンテナを消す前に、新しい設定とイメージの有無を確かめる
    let original = from_inspect(&v).0;
    let name = original.name.clone().ok_or_else(|| ApiError::bad("コンテナ名を読み取れないため、作り直せません"))?;
    let image = inspect_image(state, s, &image_of(&v)).await;
    let spec = apply(without_image_defaults(original.clone(), image.as_ref()), patch).map_err(ApiError::bad)?;
    c::container_run(&spec, true)?;
    c::image_inspect(&spec.image)?;
    crate::secrets::require(state, s, &spec.volumes).await?;
    if inspect_image(state, s, &spec.image).await.is_none() {
        return Err(ApiError::bad(format!("イメージ {} がありません。先に取得（Pull）してください", spec.image)));
    }

    let running = is_running(&v);
    let target = [name.clone()];
    let fail =
        |msg: String| (StatusCode::UNPROCESSABLE_ENTITY, Json(json!({ "ok": false, "applied": false, "error": msg }))).into_response();
    let timeout = state.cfg.stop_timeout_sec;
    if running {
        // 強制終了でデータを壊さないよう、先に通常の停止をする
        if let Err(e) = step(state, s, c::container_action(ContainerAction::Stop, &target, false, false, timeout)).await {
            return Ok(fail(format!("停止できないため、変更していません。\n{e}")));
        }
    }
    let remove = || c::container_action(ContainerAction::Remove, &target, true, false, timeout);
    if let Err(e) = step(state, s, remove()).await {
        if running {
            let _ = step(state, s, c::container_action(ContainerAction::Start, &target, false, false, timeout)).await;
        }
        return Ok(fail(format!("元のコンテナを削除できないため、変更していません。\n{e}")));
    }
    match build(state, s, &spec, nets.as_deref(), running).await {
        Ok(net) => {
            audit(state, s, "container configure", &name, if net.is_none() { "success" } else { "partial_failure" });
            Ok(done(net))
        }
        Err(e) => {
            // 作りかけを消して、元の設定で作り直す
            let _ = step(state, s, remove()).await;
            let msg = match build(state, s, &original, before.as_deref(), running).await {
                Ok(None) => format!("新しい設定で作成できないため、元の設定で作り直しました。\n{e}"),
                Ok(Some(n)) => format!("新しい設定で作成できないため、元の設定で作り直しました。ネットワークは戻せていません。\n{e}\n{n}"),
                Err(o) => format!(
                    "新しい設定で作成できず、元の設定にも戻せませんでした。コンテナ {name} は削除されています。\n{e}\n元に戻すときのエラー: {o}"
                ),
            };
            audit(state, s, "container configure", &name, "failure");
            Ok(fail(msg))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn links_from_env() {
        let names = s(&["api", "db", "my-db"]);
        let l = infer_links(
            "api",
            &s(&[
                "DATABASE_URL=postgres://u:5432@db:5432/app",
                "A=my-db:6379",
                "SELF=api:3000",
                "B=xdb:1",
                "C=db:54a",
                "D=日本db:80",
                "E=db:99999",
            ]),
            &names,
        );
        let got: Vec<_> = l.iter().map(|l| (l.to.as_str(), l.port, l.by.as_str())).collect();
        assert_eq!(got, [("db", 5432, "DATABASE_URL"), ("my-db", 6379, "A"), ("db", 80, "D")]);
    }

    #[test]
    fn volume_forms() {
        assert_eq!(split_volume(r"C:\data:/data:ro"), (r"C:\data".into(), "/data".into(), true));
        assert_eq!(split_volume("vol:/data"), ("vol".into(), "/data".into(), false));
        assert_eq!(split_volume("vol:/data:ro,z"), ("vol".into(), "/data".into(), true));
    }

    #[test]
    fn image_defaults_are_removed_and_kept_values_survive() {
        let img = json!({ "Config": { "Env": ["PATH=/bin"], "Cmd": ["run"], "Entrypoint": ["/e"] } });
        let spec = RunSpec { image: "a".into(), env: s(&["PATH=/bin", "PW=x=y"]), command: s(&["run"]), ..Default::default() };
        let spec = without_image_defaults(spec, Some(&img));
        assert_eq!((spec.env.as_slice(), spec.command.len()), (s(&["PW=x=y"]).as_slice(), 0));
        let p: Patch = serde_json::from_value(json!({ "env": [{ "name": "PW" }, { "name": "N", "value": "" }], "restart": "" })).unwrap();
        let new = apply(spec.clone(), p).unwrap();
        assert_eq!(new.env, ["PW=x=y", "N="]);
        let p: Patch = serde_json::from_value(json!({ "env": [{ "name": "NEW" }] })).unwrap();
        assert!(apply(spec, p).unwrap_err().contains("NEW"));
        let v = json!({ "Config": { "Entrypoint": ["/other"], "User": "", "Labels": {} } });
        assert_eq!(lost_settings(&v, Some(&img)), ["ENTRYPOINT の上書き"]);
        let podman = json!({ "Config": { "Entrypoint": "/e", "WorkingDir": "/", "Labels": null } });
        assert!(lost_settings(&podman, Some(&img)).is_empty());
    }

    #[test]
    fn listen_and_memory() {
        let v = json!({ "Config": { "ExposedPorts": { "443/tcp": {}, "80/tcp": {}, "53/udp": {} } } });
        let spec = RunSpec { ports: s(&["127.0.0.1:8080:80/tcp", "9000:9000"]), ..Default::default() };
        assert_eq!(listen_ports(&v, None, &spec), ["53/udp", "80", "443", "9000"]);
        assert_eq!(
            (short_memory("536870912"), short_memory("1073741824"), short_memory("1000")),
            ("512m".into(), "1g".into(), "1000".into())
        );
    }

    #[test]
    fn shared_networks_are_fixed() {
        assert!(fixed_network(&json!({ "HostConfig": { "NetworkMode": "container:x" } })));
        assert!(fixed_network(&json!({ "NetworkSettings": { "Networks": { "host": {} } } })));
        assert!(
            user_network(&json!({ "HostConfig": { "NetworkMode": "pasta" } }))
                && !user_network(&json!({ "HostConfig": { "NetworkMode": "bridge" } }))
        );
        assert!(!fixed_network(&json!({ "NetworkSettings": { "Networks": { "back": {} } } })));
    }

    #[test]
    fn image_is_matched_by_id_then_name() {
        let i = |id: &str, tag: &str| ImageSummary { id: id.into(), repository: "app".into(), tag: tag.into(), ..Default::default() };
        let l = [i("sha256:1", "latest"), i("sha256:2", "old"), i("sha256:2", "v2")];
        assert_eq!(image_key(&l, "sha256:2", "app:v2"), "app:v2");
        assert_eq!(image_key(&l, "sha256:2", "app"), "app:old");
        assert_eq!(image_key(&l, "2", "x"), "app:old");
        assert_eq!(image_key(&l, "", "app"), "app:latest");
        assert_eq!(image_key(&l, "sha256:9", "gone:1"), "gone:1");
    }
}

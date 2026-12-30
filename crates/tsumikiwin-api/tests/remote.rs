//! SSH 接続先の登録・接続・操作・切断（偽の SSH サーバー・docker・podman）。
#![cfg(unix)]

#[path = "../../wslc-runner/tests/sshd/mod.rs"]
mod sshd;

use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use std::sync::Arc;
use tower::ServiceExt;
use tsumikiwin_api::{router, store::Store, ApiConfig, AppState, TracingAudit};
use winauth::DevAuthenticator;
use wslc_runner::{Runner, StdSpawner};

fn app(ssh_enabled: bool) -> axum::Router {
    let fake = env!("CARGO_BIN_EXE_fake-wslc");
    // 補助プロセスが読む `.ssh` を、偽のサーバーのものにする
    std::env::set_var("HOME", sshd::start(fake));
    let runner = Runner::new(StdSpawner, fake, 4).with_pty_host(fake);
    let cfg = ApiConfig { secure_cookie: false, ssh_enabled, ..Default::default() };
    let store = Arc::new(Store::memory().unwrap());
    router(AppState::new(cfg, Arc::new(DevAuthenticator), Arc::new(runner), store, Arc::new(TracingAudit), None))
}

/// 1 つの画面。接続先を切り替えると Cookie と CSRF トークンが変わる。
#[derive(Clone)]
struct Client {
    app: axum::Router,
    sid: String,
    csrf: String,
}

impl Client {
    async fn login(app: axum::Router) -> Self {
        let mut c = Client { app, sid: String::new(), csrf: String::new() };
        let r = c.switch("/auth/login", json!({ "account": "rt", "password": "dev" })).await;
        assert_eq!(r.0, StatusCode::OK);
        c
    }
    async fn send(&self, method: &str, path: &str, body: Value) -> (StatusCode, Value, Option<String>) {
        let req = Request::builder()
            .method(method)
            .uri(format!("/api{path}"))
            .header(header::HOST, "localhost")
            .header(header::COOKIE, format!("tsw_sid={}", self.sid))
            .header("x-csrf-token", &self.csrf)
            .header(header::CONTENT_TYPE, "application/json")
            .body(if body.is_null() { Body::empty() } else { Body::from(body.to_string()) })
            .unwrap();
        let res = self.app.clone().oneshot(req).await.unwrap();
        let cookie = res.headers().get(header::SET_COOKIE).map(|v| v.to_str().unwrap().to_string());
        let status = res.status();
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        (status, serde_json::from_slice(&bytes).unwrap_or_default(), cookie)
    }
    async fn call(&self, method: &str, path: &str, body: Value) -> (StatusCode, Value) {
        let r = self.send(method, path, body).await;
        (r.0, r.1)
    }
    /// 新しいセッションを受け取る要求。
    async fn switch(&mut self, path: &str, body: Value) -> (StatusCode, Value) {
        let (status, body, cookie) = self.send("POST", path, body).await;
        if let Some(c) = cookie {
            self.sid = c.split(';').next().unwrap().trim_start_matches("tsw_sid=").into();
            self.csrf = body["csrf_token"].as_str().unwrap().into();
        }
        (status, body)
    }
    async fn add(&self, name: &str, host: &str, auth: &str) {
        let r = self.call("PUT", "/remotes", json!({ "name": name, "host": host, "user": "me", "auth": auth })).await;
        assert_eq!(r.0, StatusCode::OK, "{:?}", r.1);
    }
    async fn connect(&mut self, name: &str, extra: Value) -> (StatusCode, Value) {
        let (_, v) = self.call("GET", "/remotes", Value::Null).await;
        let id = v["hosts"].as_array().unwrap().iter().find(|h| h["name"] == name).map_or(json!(0), |h| h["id"].clone());
        let mut body = json!({ "id": id });
        body.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        self.switch("/remotes/connect", body).await
    }
}

#[tokio::test]
async fn hosts_are_saved_and_validated() {
    let c = Client::login(app(true)).await;
    c.add("開発", "srv", "key").await;
    let put = |b: Value| async { c.call("PUT", "/remotes", b).await.0 };
    assert_eq!(put(json!({ "name": "開発", "host": "other" })).await, StatusCode::CONFLICT);
    assert_eq!(put(json!({ "name": "x", "host": "-oProxyCommand=calc" })).await, StatusCode::BAD_REQUEST);
    assert_eq!(put(json!({ "name": "x", "host": "y", "id": 999 })).await, StatusCode::NOT_FOUND);
    let id = c.call("GET", "/remotes", Value::Null).await.1["hosts"][0]["id"].clone();
    assert_eq!(put(json!({ "name": "本番", "host": "srv2", "port": 2222, "id": id })).await, StatusCode::OK);
    let (_, v) = c.call("GET", "/remotes", Value::Null).await;
    assert_eq!((v["hosts"].as_array().unwrap().len(), &v["hosts"][0]["label"], &v["current"]), (1, &json!("srv2:2222"), &Value::Null));
    assert_eq!(c.call("DELETE", "/remotes", json!({ "id": id })).await.0, StatusCode::OK);
    assert_eq!(c.call("DELETE", "/remotes", json!({ "id": id })).await.0, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn disabled_by_config() {
    let mut c = Client::login(app(false)).await;
    assert_eq!(c.call("PUT", "/remotes", json!({ "name": "a", "host": "srv" })).await.0, StatusCode::FORBIDDEN);
    assert_eq!(c.connect("a", json!({})).await.0, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn screens_show_the_remote_docker_until_disconnected() {
    let mut c = Client::login(app(true)).await;
    c.add("開発", "srv", "key").await;
    let before = c.clone();
    let (status, v) = c.connect("開発", json!({})).await;
    assert_eq!(status, StatusCode::OK, "{v}");
    let id = v["user"]["remote"]["id"].clone();
    assert_eq!(v["user"]["remote"], json!({ "id": id, "name": "開発", "label": "me@srv", "open_host": "127.0.0.1", "engine": "docker" }));
    // 操作中の接続先の登録は消せない
    assert_eq!(c.call("DELETE", "/remotes", json!({ "id": id })).await.0, StatusCode::CONFLICT);
    // 切り替え前の画面からは操作できない
    assert_eq!(before.call("GET", "/containers", Value::Null).await.0, StatusCode::UNAUTHORIZED);

    assert_eq!(c.call("GET", "/containers?all=true", Value::Null).await.1.as_array().unwrap().len(), 2);
    assert_eq!(c.call("GET", "/map", Value::Null).await.0, StatusCode::OK);
    let (_, log) = c.call("GET", "/console", Value::Null).await;
    let first = log["entries"][0]["command"].as_str().unwrap();
    assert!(first.starts_with("docker container list"), "{first}");
    let (status, job) = c.call("POST", "/images/pull", json!({ "ref": "nginx" })).await;
    assert_eq!((status, job["ok"].as_bool()), (StatusCode::ACCEPTED, Some(true)));
    // この PC だけの機能
    assert_eq!(c.call("GET", "/autostart", Value::Null).await.1["available"], false);
    assert_eq!(c.call("PUT", "/autostart", json!({ "containers": ["web"] })).await.0, StatusCode::CONFLICT);
    assert_eq!(c.call("GET", "/schedules", Value::Null).await.1["available"], false);

    let (status, v) = c.switch("/remotes/disconnect", Value::Null).await;
    assert_eq!((status, &v["user"]["remote"]), (StatusCode::OK, &Value::Null));
    // 接続先の記録は、この PC の画面に混ざらない
    assert_eq!(c.call("GET", "/console", Value::Null).await.1["entries"], json!([]));
    assert_eq!(c.call("GET", "/jobs", Value::Null).await.1["running"], json!([]));
    assert_eq!(c.switch("/remotes/disconnect", Value::Null).await.0, StatusCode::CONFLICT);
}

#[tokio::test]
async fn podman_is_used_when_chosen_or_when_docker_is_missing() {
    let mut c = Client::login(app(true)).await;
    for (host, engine, want) in [
        ("podman", "auto", "podman"),
        ("podman", "docker", "docker コマンドがありません"),
        ("podman", "podman", "podman"),
        ("srv", "podman", "podman コマンドがありません"),
        ("both", "auto", "docker"),
        ("both", "podman", "podman"),
    ] {
        let name = format!("{host}-{engine}");
        let r = c.call("PUT", "/remotes", json!({ "name": name, "host": host, "user": "me", "engine": engine })).await;
        assert_eq!(r.0, StatusCode::OK, "{:?}", r.1);
        let (status, v) = c.connect(&name, json!({})).await;
        if want.contains(' ') {
            assert!(!status.is_success() && v["error"].as_str().unwrap().contains(want), "{name}: {v}");
            continue;
        }
        assert_eq!((status, &v["user"]["remote"]["engine"]), (StatusCode::OK, &json!(want)), "{name}: {v}");
        assert_eq!(c.call("GET", "/map", Value::Null).await.0, StatusCode::OK);
        let (_, log) = c.call("GET", "/console", Value::Null).await;
        let commands: Vec<&str> = log["entries"].as_array().unwrap().iter().map(|e| e["command"].as_str().unwrap()).collect();
        // 断ったコマンドは、元の wslc の形で残る
        let commands: Vec<&str> = commands.into_iter().filter(|x| !x.contains(" prune ")).collect();
        assert!(!commands.is_empty() && commands.iter().all(|x| x.starts_with(&format!("{want} "))), "{commands:?}");
        // 名前付きのボリュームまで消す片付けは断る
        let prune = c.call("POST", "/volumes/prune", json!({ "all": false })).await;
        assert_eq!(prune.1["ok"].as_bool().unwrap_or(false), want == "docker", "{:?}", prune.1);
    }
    assert_eq!(c.call("PUT", "/remotes", json!({ "name": "x", "host": "y", "engine": "lxc" })).await.0, StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test]
async fn unknown_host_needs_the_confirmed_fingerprint() {
    let known = || std::fs::read_to_string(sshd::start(env!("CARGO_BIN_EXE_fake-wslc")).join(".ssh/known_hosts")).unwrap();
    let before = known();
    let mut c = Client::login(app(true)).await;
    c.add("新", "new", "password").await;
    let (status, v) = c.connect("新", json!({ "secret": "right" })).await;
    let fingerprint = v["host_key"]["fingerprint"].as_str().unwrap().to_string();
    assert!(status == StatusCode::CONFLICT && fingerprint.starts_with("SHA256:"), "{v}");
    assert_eq!(c.connect("新", json!({ "secret": "right", "fingerprint": "SHA256:other" })).await.0, StatusCode::CONFLICT);
    assert_eq!(known(), before);
    let (status, v) = c.connect("新", json!({ "secret": "right", "fingerprint": fingerprint })).await;
    assert_eq!(status, StatusCode::OK, "{v}");
}

#[tokio::test]
async fn failures_are_explained_and_keep_this_pc() {
    let mut c = Client::login(app(true)).await;
    for (host, auth, secret, want) in [
        ("noauth", "key", "", "認証に失敗"),
        ("srv", "password", "wrong", "認証に失敗"),
        ("srv", "password", "", "パスワードを入力"),
        ("nodocker", "key", "", "docker コマンドも podman コマンドもありません"),
        ("oldpodman", "key", "", "3.4.4"),
        ("noperm", "key", "", "docker グループ"),
        ("changed", "key", "", "登録済みのものと違います"),
    ] {
        let name = format!("{host}-{auth}-{secret}");
        c.add(&name, host, auth).await;
        let (status, v) = c.connect(&name, json!({ "secret": secret })).await;
        let error = v["error"].as_str().unwrap_or_default();
        assert!(!status.is_success() && error.contains(want), "{name}: {status} {error}");
        assert!(secret.is_empty() || !error.contains(secret), "{error}");
        assert!(!error.contains("host_key"), "{error}");
        // 401 を返すと、画面がログアウトしたとみなす
        assert_ne!(status, StatusCode::UNAUTHORIZED);
    }
    assert_eq!(c.call("GET", "/auth/me", Value::Null).await.1["user"]["remote"], Value::Null);
}

/// 同じホストでも、docker と podman の使用量を同じグラフに混ぜない。
#[tokio::test]
async fn metrics_are_kept_apart_by_engine() {
    let mut c = Client::login(app(true)).await;
    for engine in ["docker", "podman"] {
        let body = json!({ "name": engine, "host": "both", "user": "me", "engine": engine });
        assert_eq!(c.call("PUT", "/remotes", body).await.0, StatusCode::OK);
        let started = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
        assert_eq!(c.connect(engine, json!({})).await.0, StatusCode::OK);
        // 収集は接続の直後に 1 回、次は 10 秒後。先に使ったほうの測定値が見えてはいけない
        tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
        let (_, v) = c.call("GET", "/metrics", Value::Null).await;
        let times: Vec<u64> = v["samples"].as_array().unwrap().iter().map(|s| s["t"].as_u64().unwrap()).collect();
        assert!(times.len() == 1 && times[0] >= started, "{engine}: {started} {times:?}");
    }
}

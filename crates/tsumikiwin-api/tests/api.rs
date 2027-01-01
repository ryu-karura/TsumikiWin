use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt;
use tsumikiwin_api::{router, store::Store, ApiConfig, AppState, TracingAudit};
use winauth::DevAuthenticator;
use wslc_runner::{Runner, StdSpawner};

fn app_with(cfg: ApiConfig) -> axum::Router {
    let runner = Runner::new(StdSpawner, env!("CARGO_BIN_EXE_fake-wslc"), 4).with_pty_host(env!("CARGO_BIN_EXE_fake-wslc"));
    let st =
        AppState::new(cfg, Arc::new(DevAuthenticator), Arc::new(runner), Arc::new(Store::memory().unwrap()), Arc::new(TracingAudit), None);
    router(st)
}
fn app() -> axum::Router {
    app_with(ApiConfig { secure_cookie: false, ..Default::default() })
}

struct Resp {
    status: StatusCode,
    headers: axum::http::HeaderMap,
    body: Value,
}

async fn call(app: &axum::Router, method: &str, path: &str, cookie: Option<&str>, csrf: Option<&str>, body: Option<Value>) -> Resp {
    let mut b = Request::builder().method(method).uri(path).header(header::HOST, "localhost:47800");
    if let Some(c) = cookie {
        b = b.header(header::COOKIE, format!("tsw_sid={c}"));
    }
    if let Some(t) = csrf {
        b = b.header("x-csrf-token", t);
    }
    let req = match body {
        Some(v) => b.header(header::CONTENT_TYPE, "application/json").body(Body::from(v.to_string())).unwrap(),
        None => b.body(Body::empty()).unwrap(),
    };
    let res = app.clone().oneshot(req).await.unwrap();
    let (status, headers) = (res.status(), res.headers().clone());
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    Resp { status, headers, body: serde_json::from_slice(&bytes).unwrap_or(Value::Null) }
}

/// ログインして (sid, csrf) を返す。
async fn login(app: &axum::Router, account: &str, admin: bool) -> (String, String) {
    let r =
        call(app, "POST", "/api/auth/login", None, None, Some(json!({"account": account, "password": "dev", "admin_mode": admin}))).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    let sc = r.headers.get(header::SET_COOKIE).unwrap().to_str().unwrap().to_string();
    assert!(sc.contains("HttpOnly") && sc.contains("SameSite=Strict"), "{sc}");
    let sid = sc.split(';').next().unwrap().trim_start_matches("tsw_sid=").to_string();
    (sid, r.body["csrf_token"].as_str().unwrap().to_string())
}

#[tokio::test]
async fn unauthenticated_is_rejected() {
    let a = app();
    assert_eq!(call(&a, "GET", "/api/containers", None, None, None).await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(call(&a, "GET", "/api/containers", Some("bogus"), None, None).await.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn login_me_logout() {
    let a = app();
    let (sid, csrf) = login(&a, "rt", false).await;
    let me = call(&a, "GET", "/api/auth/me", Some(&sid), None, None).await;
    assert_eq!(me.body["user"]["session"], "wslc-cli-rt");
    // CSRF なしのログアウトは拒否
    assert_eq!(call(&a, "POST", "/api/auth/logout", Some(&sid), None, None).await.status, StatusCode::FORBIDDEN);
    assert_eq!(call(&a, "POST", "/api/auth/logout", Some(&sid), Some("wrong"), None).await.status, StatusCode::FORBIDDEN);
    assert_eq!(call(&a, "POST", "/api/auth/logout", Some(&sid), Some(&csrf), None).await.status, StatusCode::OK);
    assert_eq!(call(&a, "GET", "/api/auth/me", Some(&sid), None, None).await.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn wrong_password_and_lockout() {
    let a = app();
    for _ in 0..5 {
        let r = call(&a, "POST", "/api/auth/login", None, None, Some(json!({"account":"x","password":"bad"}))).await;
        assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    }
    // 6 回目は正しいパスワードでもロック
    let r = call(&a, "POST", "/api/auth/login", None, None, Some(json!({"account":"x","password":"dev"}))).await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS);
    // 別ユーザーは影響なし
    login(&a, "y", false).await;
}

#[tokio::test]
async fn host_and_origin_checks() {
    let a = app();
    let req = Request::builder().uri("/api/auth/me").header(header::HOST, "evil.example").body(Body::empty()).unwrap();
    assert_eq!(a.clone().oneshot(req).await.unwrap().status(), StatusCode::FORBIDDEN);
    let req = Request::builder()
        .uri("/api/auth/me")
        .header(header::HOST, "localhost")
        .header(header::ORIGIN, "https://evil.example")
        .body(Body::empty())
        .unwrap();
    assert_eq!(a.clone().oneshot(req).await.unwrap().status(), StatusCode::FORBIDDEN);
    let req = Request::builder()
        .uri("/api/auth/me")
        .header(header::HOST, "localhost:47800")
        .header(header::ORIGIN, "https://localhost:47800")
        .body(Body::empty())
        .unwrap();
    let res = a.clone().oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED); // Origin は通り、未ログインで 401
    for h in ["content-security-policy", "x-frame-options", "strict-transport-security", "x-content-type-options"] {
        assert!(res.headers().contains_key(h), "{h}");
    }
}

#[tokio::test]
async fn http2_authority_without_host_header() {
    let a = app();
    let ok = Request::builder().uri("https://localhost:47800/api/auth/me").body(Body::empty()).unwrap();
    assert_eq!(a.clone().oneshot(ok).await.unwrap().status(), StatusCode::UNAUTHORIZED);
    let bad = Request::builder().uri("https://evil.example/api/auth/me").body(Body::empty()).unwrap();
    assert_eq!(a.clone().oneshot(bad).await.unwrap().status(), StatusCode::FORBIDDEN);
    let none = Request::builder().uri("/api/auth/me").body(Body::empty()).unwrap();
    assert_eq!(a.clone().oneshot(none).await.unwrap().status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn container_list_and_actions() {
    let a = app();
    let (sid, csrf) = login(&a, "rt", false).await;
    let l = call(&a, "GET", "/api/containers?all=true", Some(&sid), None, None).await;
    assert_eq!(l.status, StatusCode::OK);
    assert_eq!(l.body.as_array().unwrap().len(), 2);
    assert_eq!(l.body[0]["running"], true);

    let ok = call(&a, "POST", "/api/containers/actions", Some(&sid), Some(&csrf), Some(json!({"action":"stop","ids":["aaaa1111"]}))).await;
    assert_eq!(ok.status, StatusCode::OK);
    assert_eq!(ok.body["outcome"], "success");

    let part = call(
        &a,
        "POST",
        "/api/containers/actions",
        Some(&sid),
        Some(&csrf),
        Some(json!({"action":"remove","ids":["aaaa1111","badbbbb2"]})),
    )
    .await;
    assert_eq!(part.status, StatusCode::MULTI_STATUS);
    assert_eq!(part.body["outcome"], "partial_failure");
    assert_eq!(part.body["targets"][1]["ok"], false);

    // 引数インジェクション
    let inj = call(&a, "POST", "/api/containers/actions", Some(&sid), Some(&csrf), Some(json!({"action":"start","ids":["--all"]}))).await;
    assert_eq!(inj.status, StatusCode::BAD_REQUEST);
    let unk = call(&a, "POST", "/api/containers/actions", Some(&sid), Some(&csrf), Some(json!({"action":"explode","ids":["a"]}))).await;
    assert_eq!(unk.status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn run_returns_container_id() {
    let a = app();
    let (sid, csrf) = login(&a, "rt", false).await;
    let r = call(&a, "POST", "/api/containers", Some(&sid), Some(&csrf), Some(json!({"image":"nginx","ports":["8080:80"]}))).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    assert_eq!(r.body["data"]["container_id"], "cccc3333");
    assert!(r.body["data"]["command"].as_str().unwrap().contains("--detach"));
}

#[tokio::test]
async fn images_volumes_networks() {
    let a = app();
    let (sid, _) = login(&a, "rt", false).await;
    let i = call(&a, "GET", "/api/images", Some(&sid), None, None).await;
    assert_eq!(i.body[0]["reference"], "nginx:latest");
    assert_eq!(i.body[1]["dangling"], true);
    assert_eq!(call(&a, "GET", "/api/volumes", Some(&sid), None, None).await.body[0]["Name"], "data");
    assert_eq!(call(&a, "GET", "/api/networks", Some(&sid), None, None).await.body[0]["Name"], "bridge");
}

#[tokio::test]
async fn failure_is_reported_with_class() {
    std::env::set_var("FAKE_WSLC_FAIL_INFO", "1");
    let a = app();
    let (sid, _) = login(&a, "rt", false).await;
    let r = call(&a, "GET", "/api/system/info", Some(&sid), None, None).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(r.body["error_class"], "access_denied");
}

#[tokio::test]
async fn admin_endpoints_require_admin_mode() {
    let a = app();
    let (sid, _) = login(&a, "rt", false).await;
    assert_eq!(call(&a, "GET", "/api/admin/sessions", Some(&sid), None, None).await.status, StatusCode::FORBIDDEN);
    // 管理者でない人が管理者モードを要求 → 拒否
    let r = call(&a, "POST", "/api/auth/login", None, None, Some(json!({"account":"rt","password":"dev","admin_mode":true}))).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn settings_are_per_user() {
    let a = app();
    let (s1, c1) = login(&a, "alice", false).await;
    let (s2, _) = login(&a, "bob", false).await;
    assert_eq!(call(&a, "PUT", "/api/settings/user", Some(&s1), Some(&c1), Some(json!({"theme":"dark"}))).await.status, StatusCode::OK);
    assert_eq!(call(&a, "GET", "/api/settings/user", Some(&s1), None, None).await.body["theme"], "dark");
    assert_eq!(call(&a, "GET", "/api/settings/user", Some(&s2), None, None).await.body, json!({}));
}

#[tokio::test]
async fn settings_patch_changes_only_given_keys() {
    let a = app();
    let (s, c) = login(&a, "alice", false).await;
    let uri = "/api/settings/user";
    assert_eq!(call(&a, "PATCH", uri, Some(&s), None, Some(json!({"x":"1"}))).await.status, StatusCode::FORBIDDEN);
    assert_eq!(call(&a, "PATCH", uri, Some(&s), Some(&c), Some(json!([1]))).await.status, StatusCode::BAD_REQUEST);
    // 未保存のときの null は何も残さない
    for (patch, want) in [
        (json!({"x":null,"theme":"dark"}), json!({"theme":"dark"})),
        (json!({"x":"1"}), json!({"theme":"dark","x":"1"})),
        (json!({"x":null}), json!({"theme":"dark"})),
    ] {
        assert_eq!(call(&a, "PATCH", uri, Some(&s), Some(&c), Some(patch)).await.status, StatusCode::OK);
        assert_eq!(call(&a, "GET", uri, Some(&s), None, None).await.body, want);
    }
}

#[tokio::test]
async fn session_idle_timeout() {
    let a = app_with(ApiConfig { secure_cookie: false, idle_timeout: Duration::from_millis(150), ..Default::default() });
    let (sid, _) = login(&a, "rt", false).await;
    assert_eq!(call(&a, "GET", "/api/auth/me", Some(&sid), None, None).await.status, StatusCode::OK);
    tokio::time::sleep(Duration::from_millis(250)).await;
    assert_eq!(call(&a, "GET", "/api/auth/me", Some(&sid), None, None).await.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn pull_job_runs_and_is_owner_scoped() {
    let a = app();
    let (sid, csrf) = login(&a, "rt", false).await;
    let (other, other_csrf) = login(&a, "other", false).await;
    let r = call(&a, "POST", "/api/images/pull", Some(&sid), Some(&csrf), Some(json!({"ref":"nginx"}))).await;
    assert_eq!(r.status, StatusCode::ACCEPTED);
    let id = r.body["job_id"].as_str().unwrap().to_string();
    let mut done = false;
    for _ in 0..50 {
        let j = call(&a, "GET", "/api/jobs", Some(&sid), None, None).await;
        if j.body["history"].as_array().is_some_and(|h| h.iter().any(|x| x["id"] == id.as_str() && x["outcome"] == "success")) {
            done = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(done, "ジョブが完了しない");
    let theirs = call(&a, "GET", "/api/jobs", Some(&other), None, None).await;
    assert!(theirs.body["history"].as_array().unwrap().is_empty());
    // 他人のジョブは取り消せない
    assert_eq!(call(&a, "DELETE", &format!("/api/jobs/{id}"), Some(&other), Some(&other_csrf), None).await.status, StatusCode::NOT_FOUND);
}

/// 複数のコンテナで共有するシークレット。値は wslc に標準入力で渡し、応答にも記録にも出ない。
#[tokio::test]
async fn shared_secrets() {
    let a = app();
    let (sid, csrf) = login(&a, "rt", false).await;
    let l = call(&a, "GET", "/api/secrets", Some(&sid), None, None).await.body;
    assert_eq!(l["incomplete"], false);
    assert_eq!(l["secrets"].as_array().unwrap().len(), 1, "{l}");
    assert_eq!(l["secrets"][0]["name"], "db_password");
    let users: Vec<&str> = l["secrets"][0]["used_by"].as_array().unwrap().iter().map(|u| u["name"].as_str().unwrap()).collect();
    assert_eq!(users, ["web", "db"]);
    // ボリュームの一覧には出さない
    assert_eq!(call(&a, "GET", "/api/volumes", Some(&sid), None, None).await.body.as_array().unwrap().len(), 1);

    let send = async |method: &str, name: &str, value: &str| {
        call(&a, method, "/api/secrets", Some(&sid), Some(&csrf), Some(json!({ "name": name, "value": value }))).await
    };
    assert_eq!(send("POST", "api_key", "himitsu\n2 行目").await.status, StatusCode::OK);
    assert_eq!(send("POST", "db_password", "himitsu").await.status, StatusCode::CONFLICT);
    assert_eq!(send("PUT", "db_password", "himitsu").await.status, StatusCode::OK);
    assert_eq!(send("PUT", "none", "himitsu").await.status, StatusCode::NOT_FOUND);
    assert_eq!(send("POST", "a:b", "himitsu").await.status, StatusCode::BAD_REQUEST);
    assert_eq!(send("POST", "empty", "").await.status, StatusCode::BAD_REQUEST);
    // 書き込めなかったら、作ったボリュームを残さない
    let body = json!({ "name": "broken", "value": "himitsu", "image": "bad-image" });
    assert_eq!(call(&a, "POST", "/api/secrets", Some(&sid), Some(&csrf), Some(body)).await.status, StatusCode::UNPROCESSABLE_ENTITY);
    let log = actions(&a, &sid).await;
    assert!(log.last().unwrap().contains("volume remove tsw-secret-broken"), "{log:?}");
    assert!(!log.join("\n").contains("himitsu"));
    let r = call(&a, "DELETE", "/api/secrets", Some(&sid), Some(&csrf), Some(json!({ "name": "db_password" }))).await;
    assert_eq!(r.status, StatusCode::OK);

    // 決まった場所に、読み取り専用でだけ使える（作成・接続図からの変更とも）
    for v in ["tsw-secret-db_password:/run/secrets/db_password", "tsw-secret-db_password:/tmp/db:ro", "tsw-secret-db_password:/tmp/db"] {
        for (url, body) in [
            ("/api/containers", json!({ "image": "nginx", "volumes": [v] })),
            ("/api/containers/web/configure", json!({ "patch": { "volumes": [v] } })),
        ] {
            let r = call(&a, "POST", url, Some(&sid), Some(&csrf), Some(body)).await;
            assert_eq!(r.status, StatusCode::BAD_REQUEST, "{url} {v}");
        }
    }

    // 無いシークレットを指定したコンテナは作らない（空のボリュームが作られるのを防ぐ）
    let run = async |secret: &str| {
        let volumes = json!([format!("tsw-secret-{secret}:/run/secrets/{secret}:ro")]);
        call(&a, "POST", "/api/containers", Some(&sid), Some(&csrf), Some(json!({ "image": "nginx", "volumes": volumes }))).await
    };
    assert_eq!(run("db_password").await.status, StatusCode::OK);
    let r = run("none").await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert!(r.body["error"].to_string().contains("none"), "{:?}", r.body);
}

/// 値はビルドに届くが、ジョブの出力・履歴・コンソールには残らない。
#[tokio::test]
async fn build_secret_reaches_wslc_but_not_logs() {
    let a = app();
    let (sid, csrf) = login(&a, "rt", false).await;
    let body = |secrets: Value| json!({ "context": "C:\\work\\app", "tags": ["app:1"], "secrets": secrets });
    let secrets = json!([
        { "id": "key", "type": "value", "value": "himitsu-value" },
        { "id": "cred", "type": "file", "path": "C:\\keys\\cred.txt" },
    ]);
    let r = call(&a, "POST", "/api/images/build", Some(&sid), Some(&csrf), Some(body(secrets))).await;
    assert_eq!(r.status, StatusCode::ACCEPTED, "{:?}", r.body);
    let id = r.body["job_id"].as_str().unwrap().to_string();
    let mut job = Value::Null;
    for _ in 0..50 {
        let j = call(&a, "GET", "/api/jobs", Some(&sid), None, None).await.body;
        if let Some(h) = j["history"].as_array().and_then(|h| h.iter().find(|x| x["id"] == id.as_str())) {
            job = h.clone();
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(job["outcome"], "success", "{job}");
    let log = job["log"].as_str().unwrap();
    // 偽 wslc は変数が無いと失敗するため、伏せ字の行が出ていれば値は届いている
    assert!(log.contains("key=***") && log.contains(r"cred=C:\keys\cred.txt"), "{log}");
    let console = call(&a, "GET", "/api/console", Some(&sid), None, None).await.body.to_string();
    assert!(console.contains("env=TSW_SECRET_0"), "{console}");
    assert!(!job.to_string().contains("himitsu") && !console.contains("himitsu"));

    // 不正な指定は、値を返さずに断る
    let bad = json!([{ "id": "a b", "type": "value", "value": "himitsu-value" }]);
    let r = call(&a, "POST", "/api/images/build", Some(&sid), Some(&csrf), Some(body(bad))).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert!(!r.body.to_string().contains("himitsu"));
}

#[tokio::test]
async fn registry_password_not_leaked_in_response() {
    let a = app();
    let (sid, csrf) = login(&a, "rt", false).await;
    let r = call(
        &a,
        "POST",
        "/api/registry/login",
        Some(&sid),
        Some(&csrf),
        Some(json!({"server":"ghcr.io","username":"me","password":"wrong"})),
    )
    .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(!r.body.to_string().contains("wrong"));
    let r = call(
        &a,
        "POST",
        "/api/registry/login",
        Some(&sid),
        Some(&csrf),
        Some(json!({"server":"ghcr.io","username":"me","password":"right"})),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK);
}

#[tokio::test]
async fn metrics_are_collected_in_background() {
    let a = app_with(ApiConfig { secure_cookie: false, metrics_interval: Duration::from_millis(80), ..Default::default() });
    let (sid, _) = login(&a, "rt", false).await;
    let mut r = call(&a, "GET", "/api/metrics", Some(&sid), None, None).await;
    for _ in 0..200 {
        if r.body["samples"].as_array().is_some_and(|s| !s.is_empty()) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
        r = call(&a, "GET", "/api/metrics", Some(&sid), None, None).await;
    }
    assert_eq!(r.status, StatusCode::OK);
    let samples = r.body["samples"].as_array().unwrap();
    assert!(!samples.is_empty(), "収集されていない: {}", r.body);
    let c = &samples[0]["containers"][0];
    assert_eq!(c["name"], "web");
    assert_eq!(c["cpu"], 3.25);
    assert_eq!(c["pids"], 3);
    assert!(c["mem"].as_u64().unwrap() > 2_000_000);
}

#[tokio::test]
async fn metrics_stop_when_session_expires() {
    let a = app_with(ApiConfig {
        secure_cookie: false,
        metrics_interval: Duration::from_millis(50),
        idle_timeout: Duration::from_millis(200),
        ..Default::default()
    });
    let (sid, _) = login(&a, "rt", false).await;
    tokio::time::sleep(Duration::from_millis(700)).await;
    // 収集は最終操作時刻を延ばさないので、操作しなければ期限切れになる
    assert_eq!(call(&a, "GET", "/api/metrics", Some(&sid), None, None).await.status, StatusCode::UNAUTHORIZED);
}

#[derive(Default)]
struct FakeService {
    service_mode: bool,
    state: std::sync::Mutex<(bool, bool, Option<tsumikiwin_api::StartType>)>,
}
impl tsumikiwin_api::ServiceControl for FakeService {
    fn status(&self) -> tsumikiwin_api::ServiceStatus {
        let (registered, running, start_type) = *self.state.lock().unwrap();
        tsumikiwin_api::ServiceStatus {
            mode: if self.service_mode { "service" } else { "standalone" },
            name: "TsumikiWinSvc",
            registered,
            running,
            state: if !registered {
                "not-registered"
            } else if running {
                "running"
            } else {
                "stopped"
            },
            start_type,
            supported: true,
            can_register: !self.service_mode && !registered,
        }
    }
    fn control(&self, op: tsumikiwin_api::ServiceOp) -> tsumikiwin_api::BoxFuture<'_, Result<String, String>> {
        use tsumikiwin_api::ServiceOp as Op;
        Box::pin(async move {
            let mut s = self.state.lock().unwrap();
            match op {
                Op::Register => *s = (true, true, Some(tsumikiwin_api::StartType::DelayedAuto)),
                Op::Unregister => *s = (false, false, None),
                Op::Start => s.1 = true,
                Op::Stop => s.1 = false,
                Op::SetStartType(t) => s.2 = Some(t),
            }
            Ok("done".into())
        })
    }
}

fn standalone_app() -> axum::Router {
    let runner = Runner::new(StdSpawner, env!("CARGO_BIN_EXE_fake-wslc"), 4);
    let st = AppState::new_with(
        ApiConfig { secure_cookie: false, ..Default::default() },
        Arc::new(DevAuthenticator),
        Arc::new(runner),
        Arc::new(Store::memory().unwrap()),
        Arc::new(TracingAudit),
        None,
        Some(Arc::new(FakeService::default())),
        Some("secret-launch-token".into()),
        None,
        None,
    );
    router(st)
}

/// 「現在のユーザーで接続」を呼ぶ。`cookie` は `name=value`。
async fn connect_current(app: &axum::Router, cookie: Option<&str>, header_on: bool) -> Resp {
    let mut b = Request::builder().method("POST").uri("/api/auth/current").header(header::HOST, "localhost:47800");
    if let Some(c) = cookie {
        b = b.header(header::COOKIE, c);
    }
    if header_on {
        b = b.header("x-tsw-connect", "1");
    }
    let res = app.clone().oneshot(b.body(Body::empty()).unwrap()).await.unwrap();
    let (status, headers) = (res.status(), res.headers().clone());
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    Resp { status, headers, body: serde_json::from_slice(&bytes).unwrap_or(Value::Null) }
}

fn first_cookie(r: &Resp) -> String {
    r.headers.get(header::SET_COOKIE).unwrap().to_str().unwrap().split(';').next().unwrap().to_string()
}

/// 単体モード：起動 URL を開いて「現在のユーザーで接続」し、sid を返す。
async fn connect_standalone(app: &axum::Router) -> String {
    let launch = first_cookie(&call(app, "GET", "/launch?k=secret-launch-token", None, None, None).await);
    let r = connect_current(app, Some(&launch), true).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    first_cookie(&r).trim_start_matches("tsw_sid=").to_string()
}

#[tokio::test]
async fn standalone_shows_login_and_connects_current_user_only() {
    let a = standalone_app();
    // トークンなし／誤りは接続できない
    assert_eq!(call(&a, "GET", "/launch?k=wrong", None, None, None).await.status, StatusCode::FORBIDDEN);
    assert_eq!(connect_current(&a, None, true).await.status, StatusCode::FORBIDDEN);
    assert_eq!(connect_current(&a, Some("tsw_launch=wrong"), true).await.status, StatusCode::FORBIDDEN);
    // 正しいトークン：303 で / へ。この時点ではまだセッションを作らない
    let r = call(&a, "GET", "/launch?k=secret-launch-token", None, None, None).await;
    assert_eq!(r.status, StatusCode::SEE_OTHER);
    assert_eq!(r.headers.get(header::LOCATION).unwrap(), "/");
    let sc = r.headers.get(header::SET_COOKIE).unwrap().to_str().unwrap().to_string();
    assert!(sc.starts_with("tsw_launch=") && sc.contains("HttpOnly") && sc.contains("SameSite=Strict"), "{sc}");
    // 独自ヘッダーなしは拒否
    let launch = first_cookie(&r);
    assert_eq!(connect_current(&a, Some(&launch), false).await.status, StatusCode::FORBIDDEN);
    let sid = connect_standalone(&a).await;
    assert_eq!(call(&a, "GET", "/api/containers", Some(&sid), None, None).await.status, StatusCode::OK);
}

#[tokio::test]
async fn other_user_can_be_disabled() {
    let a = app_with(ApiConfig { secure_cookie: false, other_user: false, ..Default::default() });
    let o = call(&a, "GET", "/api/auth/options", None, None, None).await;
    assert_eq!((o.body["current_user"].as_bool(), o.body["other_user"].as_bool()), (Some(false), Some(false)));
    let r = call(&a, "POST", "/api/auth/login", None, None, Some(json!({"account":"x","password":"dev"}))).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn saved_data_is_listed_and_removed() {
    let a = app();
    let (sid, csrf) = login(&a, "rt", false).await;
    let r = call(&a, "POST", "/api/images/pull", Some(&sid), Some(&csrf), Some(json!({"ref":"nginx"}))).await;
    assert_eq!(r.status, StatusCode::ACCEPTED);
    let list = || async { call(&a, "GET", "/api/data", Some(&sid), None, None).await.body["groups"][0].clone() };
    for _ in 0..100 {
        if list().await["jobs"] == 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let g = list().await;
    assert_eq!((&g["kind"], &g["jobs"], &g["current"]), (&json!("local"), &json!(1), &json!(true)));
    let id = &g["id"];
    let del = |b: Value| call(&a, "DELETE", "/api/data", Some(&sid), Some(&csrf), Some(b));
    assert_eq!(del(json!({"id":id,"kinds":[]})).await.status, StatusCode::BAD_REQUEST);
    assert_eq!(del(json!({"id":999,"kinds":["jobs"]})).await.status, StatusCode::NOT_FOUND);
    assert_eq!(del(json!({"id":id,"kinds":["jobs"]})).await.body["removed"], 1);
    // 一覧にも残らない
    let jobs = call(&a, "GET", "/api/jobs", Some(&sid), None, None).await.body;
    assert_eq!((&jobs["running"], &jobs["history"]), (&json!([]), &json!([])));
}

/// 接続先の登録を消すと、記録があれば「登録なし」として残り、フォルダごと消せる。
#[tokio::test]
async fn removed_host_keeps_its_records_until_deleted() {
    let runner = Runner::new(StdSpawner, env!("CARGO_BIN_EXE_fake-wslc"), 4);
    let store = Arc::new(Store::memory().unwrap());
    let cfg = ApiConfig { ssh_enabled: true, ..Default::default() };
    let a = router(AppState::new(cfg, Arc::new(DevAuthenticator), Arc::new(runner), store.clone(), Arc::new(TracingAudit), None));
    let (sid, csrf) = login(&a, "rt", false).await;
    let me = call(&a, "GET", "/api/auth/me", Some(&sid), None, None).await.body["user"]["sid"].as_str().unwrap().to_string();
    let send = |method: &'static str, path: &'static str, b: Value| call(&a, method, path, Some(&sid), Some(&csrf), Some(b));
    let groups = || async { call(&a, "GET", "/api/data", Some(&sid), None, None).await.body["groups"].as_array().unwrap().clone() };
    let id = send("PUT", "/api/remotes", json!({"name":"dev","host":"srv"})).await.body["id"].as_i64().unwrap();
    let empty = send("PUT", "/api/remotes", json!({"name":"empty","host":"srv"})).await.body["id"].as_i64().unwrap();
    store.add_run(&format!("{me}|{id}|podman"), "{}", 7000).unwrap();
    // ホストを変えても、同じ接続のまま
    assert_eq!(send("PUT", "/api/remotes", json!({"id":id,"name":"dev","host":"srv2"})).await.status, StatusCode::OK);
    let g = groups().await;
    assert_eq!((&g[1]["label"], &g[1]["runs"], &g[1]["last_used"]), (&json!("srv2"), &json!(1), &json!(7)));
    // ほかのユーザーからは見えず、消せない
    let (other, other_csrf) = login(&a, "someone", false).await;
    for path in ["/api/remotes", "/api/data"] {
        let r = call(&a, "DELETE", path, Some(&other), Some(&other_csrf), Some(json!({"id":id,"kinds":["runs"],"delete_data":true}))).await;
        assert_eq!(r.status, StatusCode::NOT_FOUND);
    }
    // 記録が無ければ、何も残さない
    assert_eq!(send("DELETE", "/api/remotes", json!({"id":empty})).await.status, StatusCode::OK);
    assert_eq!(send("DELETE", "/api/remotes", json!({"id":id})).await.status, StatusCode::OK);
    let g = groups().await;
    assert_eq!((g.len(), &g[1]["registered"], &g[1]["name"]), (2, &json!(false), &json!("dev")));
    assert_eq!(send("DELETE", "/api/data", json!({"id":id})).await.body["removed"], 1);
    assert_eq!(groups().await.len(), 1);
}

#[tokio::test]
async fn launch_is_disabled_without_token() {
    // サービスモード（起動トークンなし）では /launch は存在しない扱い
    assert_eq!(call(&app(), "GET", "/launch?k=anything", None, None, None).await.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn service_status_and_register() {
    let a = standalone_app();
    let sid = connect_standalone(&a).await;
    let csrf = call(&a, "GET", "/api/auth/me", Some(&sid), None, None).await.body["csrf_token"].as_str().unwrap().to_string();
    let st = call(&a, "GET", "/api/service/status", Some(&sid), None, None).await;
    assert_eq!((st.body["mode"].as_str(), st.body["can_register"].as_bool()), (Some("standalone"), Some(true)));
    // CSRF なしの登録は拒否
    assert_eq!(call(&a, "POST", "/api/service/register", Some(&sid), None, None).await.status, StatusCode::FORBIDDEN);
    let ok = call(&a, "POST", "/api/service/register", Some(&sid), Some(&csrf), None).await;
    assert_eq!(ok.status, StatusCode::OK, "{:?}", ok.body);
    // 登録後はもう登録できない
    let again = call(&a, "POST", "/api/service/register", Some(&sid), Some(&csrf), None).await;
    assert_eq!(again.status, StatusCode::CONFLICT);
    assert_eq!(ok.body["status"]["start_type"], "delayed-auto");
    // 稼働中の開始は不可、停止→開始
    assert_eq!(call(&a, "POST", "/api/service/start", Some(&sid), Some(&csrf), None).await.status, StatusCode::CONFLICT);
    let st = call(&a, "POST", "/api/service/stop", Some(&sid), Some(&csrf), None).await;
    assert_eq!((st.status, st.body["status"]["state"].as_str()), (StatusCode::OK, Some("stopped")));
    // 起動方法の変更（不正な値は 422、同じ値は 409）
    let bad = call(&a, "PUT", "/api/service/start-type", Some(&sid), Some(&csrf), Some(json!({"start_type": "sometimes"}))).await;
    assert!(bad.status.is_client_error());
    let m = call(&a, "PUT", "/api/service/start-type", Some(&sid), Some(&csrf), Some(json!({"start_type": "disabled"}))).await;
    assert_eq!((m.status, m.body["status"]["start_type"].as_str()), (StatusCode::OK, Some("disabled")));
    let same = call(&a, "PUT", "/api/service/start-type", Some(&sid), Some(&csrf), Some(json!({"start_type": "disabled"}))).await;
    assert_eq!(same.status, StatusCode::CONFLICT);
    // 無効のままでは開始できない
    assert_eq!(call(&a, "POST", "/api/service/start", Some(&sid), Some(&csrf), None).await.status, StatusCode::CONFLICT);
    call(&a, "PUT", "/api/service/start-type", Some(&sid), Some(&csrf), Some(json!({"start_type": "manual"}))).await;
    assert_eq!(call(&a, "POST", "/api/service/start", Some(&sid), Some(&csrf), None).await.status, StatusCode::OK);
    assert_eq!(call(&a, "POST", "/api/service/unregister", Some(&sid), Some(&csrf), None).await.status, StatusCode::OK);
    assert_eq!(call(&a, "POST", "/api/service/stop", Some(&sid), Some(&csrf), None).await.status, StatusCode::CONFLICT);
    assert_eq!(call(&a, "POST", "/api/service/bogus", Some(&sid), Some(&csrf), None).await.status, StatusCode::NOT_FOUND);
    // 認証なしでは見えない
    assert_eq!(call(&a, "GET", "/api/service/status", None, None, None).await.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn autostart_settings_and_run() {
    let a = app_with(ApiConfig { secure_cookie: false, autostart_retry: vec![], ..Default::default() });
    let (sid, csrf) = login(&a, "rt", false).await;
    let g = call(&a, "GET", "/api/autostart", Some(&sid), None, None).await;
    assert_eq!(g.body["containers"], json!([]));
    assert_eq!(g.body["available"], true);
    // 対象が無ければ実行できない
    assert_eq!(call(&a, "POST", "/api/autostart/run", Some(&sid), Some(&csrf), None).await.status, StatusCode::BAD_REQUEST);
    // CSRF なしは拒否、`-` 始まりは拒否
    // 重複は除き、順番は保つ
    let body = json!({"containers": ["db", "web", "db", "gone"]});
    assert_eq!(call(&a, "PUT", "/api/autostart", Some(&sid), None, Some(body.clone())).await.status, StatusCode::FORBIDDEN);
    let bad = call(&a, "PUT", "/api/autostart", Some(&sid), Some(&csrf), Some(json!({"containers": ["--rm"]}))).await;
    assert_eq!(bad.status, StatusCode::BAD_REQUEST);
    let p = call(&a, "PUT", "/api/autostart", Some(&sid), Some(&csrf), Some(body)).await;
    assert_eq!(p.status, StatusCode::OK, "{:?}", p.body);
    assert_eq!(p.body["containers"], json!(["db", "web", "gone"]));

    let r = call(&a, "POST", "/api/autostart/run", Some(&sid), Some(&csrf), None).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    let items = r.body["report"]["items"].as_array().unwrap();
    assert_eq!(items.len(), 3);
    assert_eq!((items[0]["name"].as_str(), items[0]["ok"].as_bool(), items[0]["attempts"].as_u64()), (Some("db"), Some(true), Some(1)));
    assert_eq!((items[1]["ok"].as_bool(), items[1]["message"].as_str()), (Some(true), Some("起動済み")));
    assert_eq!(items[2]["ok"], false);
    assert_eq!(r.body["ok"], false);
    assert_eq!(r.body["report"]["trigger"], "manual");
    let g = call(&a, "GET", "/api/autostart", Some(&sid), None, None).await;
    assert_eq!(g.body["last"]["items"].as_array().unwrap().len(), 3);
    // 保存し直すと、前の一覧は残らない
    call(&a, "PUT", "/api/autostart", Some(&sid), Some(&csrf), Some(json!({"containers": ["web"]}))).await;
    assert_eq!(call(&a, "GET", "/api/autostart", Some(&sid), None, None).await.body["containers"], json!(["web"]));

    // 再起動した回数も確かめる（コンソールには出さない）
    assert_eq!((&g.body["restarts"]["db"]["policy"], &g.body["restarts"]["db"]["count"]), (&json!("on-failure:3"), &json!(3)));
    assert_eq!(g.body["restarts"]["web"]["policy"], "no");
    let c = call(&a, "GET", "/api/console", Some(&sid), None, None).await;
    assert!(!c.body.to_string().contains("inspect"));

    // 設定はユーザーごと
    let (sid2, _) = login(&a, "other", false).await;
    assert_eq!(call(&a, "GET", "/api/autostart", Some(&sid2), None, None).await.body["containers"], json!([]));
    // 管理者モードは対象外
    let (asid, acsrf) = login(&a, "root-admin", true).await;
    assert_eq!(call(&a, "GET", "/api/autostart", Some(&asid), None, None).await.body["available"], false);
    let x = call(&a, "PUT", "/api/autostart", Some(&asid), Some(&acsrf), Some(json!({"containers": ["web"]}))).await;
    assert_eq!(x.status, StatusCode::CONFLICT);
}

#[tokio::test]
async fn service_mode_requires_admin_session_for_control() {
    let runner = Runner::new(StdSpawner, env!("CARGO_BIN_EXE_fake-wslc"), 4);
    let svc = FakeService { service_mode: true, state: std::sync::Mutex::new((true, true, Some(tsumikiwin_api::StartType::DelayedAuto))) };
    let st = AppState::new_with(
        ApiConfig { secure_cookie: false, ..Default::default() },
        Arc::new(DevAuthenticator),
        Arc::new(runner),
        Arc::new(Store::memory().unwrap()),
        Arc::new(TracingAudit),
        None,
        Some(Arc::new(svc)),
        None,
        None,
        None,
    );
    let a = router(st);
    let (sid, csrf) = login(&a, "rt", false).await;
    assert_eq!(call(&a, "GET", "/api/service/status", Some(&sid), None, None).await.body["mode"], "service");
    // 通常のログインでは操作できない
    let r = call(&a, "PUT", "/api/service/start-type", Some(&sid), Some(&csrf), Some(json!({"start_type": "manual"}))).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let (asid, acsrf) = login(&a, "root-admin", true).await;
    let r = call(&a, "PUT", "/api/service/start-type", Some(&asid), Some(&acsrf), Some(json!({"start_type": "manual"}))).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    // サービス自身からの登録・開始は意味がない
    assert_eq!(call(&a, "POST", "/api/service/register", Some(&asid), Some(&acsrf), None).await.status, StatusCode::CONFLICT);
    assert_eq!(call(&a, "POST", "/api/service/stop", Some(&asid), Some(&acsrf), None).await.status, StatusCode::OK);
}

#[tokio::test]
async fn console_records_own_commands_only() {
    let a = app();
    let (sid, csrf) = login(&a, "rt", false).await;
    assert_eq!(call(&a, "GET", "/api/console", Some(&sid), None, None).await.body["entries"], json!([]));
    call(&a, "GET", "/api/containers?all=true&screen=containers", Some(&sid), None, None).await;
    call(&a, "POST", "/api/containers/actions", Some(&sid), Some(&csrf), Some(json!({"action": "start", "ids": ["bad1"]}))).await;
    let c = call(&a, "GET", "/api/console", Some(&sid), None, None).await;
    let e = c.body["entries"].as_array().unwrap();
    assert_eq!(e.len(), 2, "{e:?}");
    assert_eq!((e[0]["kind"].as_str(), e[0]["outcome"].as_str()), (Some("query"), Some("success")));
    assert!(e[0]["command"].as_str().unwrap().starts_with("wslc container list"));
    assert_eq!((e[0]["screen"].as_str(), e[1]["screen"].as_str()), (Some("containers"), Some("")));
    assert_eq!((e[1]["kind"].as_str(), e[1]["outcome"].as_str()), (Some("action"), Some("failure")));
    assert!(e[1]["output"].as_str().unwrap().contains("bad1"));
    // 差分取得
    let last = e[1]["seq"].as_u64().unwrap();
    assert_eq!(call(&a, "GET", &format!("/api/console?after={last}"), Some(&sid), None, None).await.body["entries"], json!([]));
    // 他のユーザーには見えない
    let (sid2, _) = login(&a, "other", false).await;
    assert_eq!(call(&a, "GET", "/api/console", Some(&sid2), None, None).await.body["entries"], json!([]));
    // 消去（CSRF 必須）
    assert_eq!(call(&a, "DELETE", "/api/console", Some(&sid), None, None).await.status, StatusCode::FORBIDDEN);
    assert_eq!(call(&a, "DELETE", "/api/console", Some(&sid), Some(&csrf), None).await.status, StatusCode::OK);
    assert_eq!(call(&a, "GET", "/api/console", Some(&sid), None, None).await.body["entries"], json!([]));
}

/// ジョブが終わるまで待つ。
async fn wait_job(a: &axum::Router, sid: &str, id: &str) {
    for _ in 0..200 {
        let r = call(a, "GET", "/api/jobs", Some(sid), None, None).await;
        if r.body["running"].as_array().unwrap().iter().any(|j| j["id"] == id && j["state"] != "running") {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("ジョブが終わりません");
}

#[tokio::test]
async fn export_is_remembered_and_forgotten_when_file_is_gone() {
    let a = app();
    let (sid, csrf) = login(&a, "rt", false).await;
    let dir = std::env::temp_dir().join(format!("tsw-export-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for (kind, url, key, target) in [("image", "/api/images", "ref", "nginx:latest"), ("volume", "/api/volumes", "name", "data")] {
        let file = dir.join(format!("{kind}.tar"));
        std::fs::write(&file, b"x").unwrap();
        let path = file.to_str().unwrap();
        let body = json!({ key: target, "path": path });
        let r = call(&a, "POST", &format!("{url}/export"), Some(&sid), Some(&csrf), Some(body.clone())).await;
        assert_eq!(r.status, StatusCode::ACCEPTED, "{:?}", r.body);
        wait_job(&a, &sid, r.body["job_id"].as_str().unwrap()).await;

        let list = format!("/api/exports?kind={kind}");
        let h = call(&a, "GET", &list, Some(&sid), None, None).await;
        assert_eq!(h.body[0]["path"], path);
        assert_eq!(h.body[0]["target"], target);
        let r = call(&a, "POST", &format!("{url}/import"), Some(&sid), Some(&csrf), Some(body.clone())).await;
        assert_eq!(r.status, StatusCode::ACCEPTED, "{:?}", r.body);

        std::fs::remove_file(&file).unwrap();
        let r = call(&a, "POST", &format!("{url}/import"), Some(&sid), Some(&csrf), Some(body)).await;
        assert_eq!(r.status, StatusCode::NOT_FOUND, "{:?}", r.body);
        assert_eq!(call(&a, "GET", &list, Some(&sid), None, None).await.body, json!([]));
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn failed_export_is_not_remembered() {
    let a = app();
    let (sid, csrf) = login(&a, "rt", false).await;
    let body = json!({ "ref": "bad", "path": "/tmp/bad.tar" });
    let r = call(&a, "POST", "/api/images/export", Some(&sid), Some(&csrf), Some(body)).await;
    wait_job(&a, &sid, r.body["job_id"].as_str().unwrap()).await;
    assert_eq!(call(&a, "GET", "/api/exports?kind=image", Some(&sid), None, None).await.body, json!([]));
}

#[tokio::test]
async fn recreate_and_templates() {
    let a = app();
    let (sid, csrf) = login(&a, "rt", false).await;
    let r = call(&a, "GET", "/api/containers/aaaa1111/recreate", Some(&sid), None, None).await;
    assert_eq!(r.body["spec"]["ports"], json!(["8080:80/tcp"]), "{:?}", r.body);
    // 設定が不正なら、元のコンテナは削除しない
    let bad = json!({ "image": "-x", "replace": "aaaa1111" });
    assert_eq!(call(&a, "POST", "/api/containers", Some(&sid), Some(&csrf), Some(bad)).await.status, StatusCode::BAD_REQUEST);
    let mut spec = r.body["spec"].clone();
    spec["replace"] = json!("aaaa1111");
    assert_eq!(call(&a, "POST", "/api/containers", Some(&sid), Some(&csrf), Some(spec)).await.status, StatusCode::OK);

    let t = json!({ "name": "web", "spec": { "image": "nginx" } });
    assert_eq!(call(&a, "PUT", "/api/templates", Some(&sid), Some(&csrf), Some(t)).await.status, StatusCode::OK);
    assert_eq!(call(&a, "GET", "/api/templates", Some(&sid), None, None).await.body[0]["spec"]["image"], "nginx");
    let (other, _) = login(&a, "bob", false).await;
    assert_eq!(call(&a, "GET", "/api/templates", Some(&other), None, None).await.body, json!([]));
    call(&a, "DELETE", "/api/templates", Some(&sid), Some(&csrf), Some(json!({ "name": "web" }))).await;
    assert_eq!(call(&a, "GET", "/api/templates", Some(&sid), None, None).await.body, json!([]));
}

#[tokio::test]
async fn run_history_keeps_successful_runs_without_env_values() {
    let a = app();
    let (sid, csrf) = login(&a, "rt", false).await;
    let run = |b: Value| {
        let (a, sid, csrf) = (a.clone(), sid.clone(), csrf.clone());
        async move { call(&a, "POST", "/api/containers", Some(&sid), Some(&csrf), Some(b)).await }
    };
    let history = |sid: String| {
        let a = a.clone();
        async move { call(&a, "GET", "/api/run-history", Some(&sid), None, None).await.body }
    };
    let spec = |pw: &str| json!({ "image": "nginx", "name": "web", "env": [format!("PW={pw}"), "EMPTY="] });
    assert_eq!(run(spec("himitsu=1")).await.status, StatusCode::OK);
    // 値だけ違う設定は、同じ 1 件になる
    assert_eq!(run(spec("betsu")).await.status, StatusCode::OK);
    let h = history(sid.clone()).await;
    assert_eq!(h.as_array().unwrap().len(), 1, "{h}");
    assert_eq!((&h[0]["spec"]["env"], &h[0]["masked"]), (&json!(["PW=", "EMPTY="]), &json!(["PW"])));
    assert!(!h.to_string().contains("himitsu"));
    // 作成だけでも残す。失敗は残さない
    assert_eq!(run(json!({ "image": "redis", "create_only": true })).await.status, StatusCode::OK);
    assert!(!run(json!({ "image": "bad-image", "create_only": true })).await.status.is_success());
    let h = history(sid.clone()).await;
    assert_eq!(h.as_array().unwrap().len(), 2);
    let (other, _) = login(&a, "bob", false).await;
    assert_eq!(history(other).await, json!([]));

    let del = |csrf: Option<String>, b: Value| {
        let (a, sid) = (a.clone(), sid.clone());
        async move { call(&a, "DELETE", "/api/run-history", Some(&sid), csrf.as_deref(), Some(b)).await.status }
    };
    assert_eq!(del(None, json!({ "all": true })).await, StatusCode::FORBIDDEN);
    assert_eq!(del(Some(csrf.clone()), json!({})).await, StatusCode::BAD_REQUEST);
    assert_eq!(del(Some(csrf.clone()), json!({ "id": h[0]["id"] })).await, StatusCode::OK);
    assert_eq!(history(sid.clone()).await.as_array().unwrap().len(), 1);
    assert_eq!(del(Some(csrf.clone()), json!({ "all": true })).await, StatusCode::OK);
    assert_eq!(history(sid.clone()).await, json!([]));
}

#[tokio::test]
async fn autostart_can_be_switched_one_by_one() {
    let a = app_with(ApiConfig { secure_cookie: false, autostart_retry: vec![], ..Default::default() });
    let (sid, csrf) = login(&a, "rt", false).await;
    let one = |name: &str, on: bool| Some(json!({ "container": name, "enabled": on }));
    call(&a, "PUT", "/api/autostart", Some(&sid), Some(&csrf), Some(json!({ "containers": ["db"] }))).await;
    let r = call(&a, "PUT", "/api/autostart/container", Some(&sid), Some(&csrf), one("web", true)).await;
    assert_eq!(r.body["containers"], json!(["db", "web"]));
    let r = call(&a, "PUT", "/api/autostart/container", Some(&sid), Some(&csrf), one("db", false)).await;
    assert_eq!(r.body["containers"], json!(["web"]));
    assert_eq!(call(&a, "PUT", "/api/autostart/container", Some(&sid), None, one("db", true)).await.status, StatusCode::FORBIDDEN);
    let bad = call(&a, "PUT", "/api/autostart/container", Some(&sid), Some(&csrf), one("--rm", true)).await;
    assert_eq!(bad.status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn autostart_delays_are_saved_and_limited() {
    let a = app();
    let (sid, csrf) = login(&a, "rt", false).await;
    let put = |d: u32| json!({ "containers": ["web"], "delays": { "web": d } });
    assert_eq!(call(&a, "PUT", "/api/autostart", Some(&sid), Some(&csrf), Some(put(601))).await.status, StatusCode::BAD_REQUEST);
    assert_eq!(call(&a, "PUT", "/api/autostart", Some(&sid), Some(&csrf), Some(put(5))).await.status, StatusCode::OK);
    // 省略した保存では変わらない
    call(&a, "PUT", "/api/autostart", Some(&sid), Some(&csrf), Some(json!({ "containers": ["web"] }))).await;
    assert_eq!(call(&a, "GET", "/api/autostart", Some(&sid), None, None).await.body["delays"]["web"], 5);
}

#[derive(Default)]
struct Recorded(std::sync::Mutex<Vec<String>>);
impl tsumikiwin_api::AuditSink for Recorded {
    fn record(&self, ev: tsumikiwin_api::AuditEvent) {
        if ev.action == "container restarted" {
            self.0.lock().unwrap().push(format!("{} {}", ev.target, ev.result));
        }
    }
}

/// wslc が再起動した回数と中止を監査に残す。同じことは 2 度残さない。
#[tokio::test]
async fn restarts_are_audited_once() {
    let runner = Runner::new(StdSpawner, env!("CARGO_BIN_EXE_fake-wslc"), 4);
    let (store, log) = (Arc::new(Store::memory().unwrap()), Arc::new(Recorded::default()));
    let st = AppState::new(ApiConfig::default(), Arc::new(DevAuthenticator), Arc::new(runner), store.clone(), log.clone(), None);
    let user = winauth::current_user();
    store.set_autostart(&user.sid, &["db".into(), "web".into()]).unwrap();
    for _ in 0..2 {
        tsumikiwin_api::autostart::run_for(&st, &user, tsumikiwin_api::autostart::Trigger::AppStart).await.unwrap();
        assert_eq!(*log.0.lock().unwrap(), ["db restarted 3 times (total 3)", "db failure: gave up after 3 restarts (exit=1)"]);
    }
}

/// 記録された wslc コマンド（操作だけ）。
async fn actions(a: &axum::Router, sid: &str) -> Vec<String> {
    let c = call(a, "GET", "/api/console", Some(sid), None, None).await;
    let list = c.body["entries"].as_array().unwrap().iter().filter(|e| e["kind"] == "action");
    let mut v: Vec<(u64, String)> = list.map(|e| (e["id"].as_u64().unwrap(), e["command"].as_str().unwrap().to_string())).collect();
    v.sort();
    v.into_iter().map(|x| x.1).collect()
}

#[tokio::test]
async fn map_shows_relations_without_env_values() {
    let a = app();
    let (sid, _) = login(&a, "rt", false).await;
    let m = call(&a, "GET", "/api/map", Some(&sid), None, None).await;
    assert_eq!(m.status, StatusCode::OK, "{:?}", m.body);
    let (web, db) = (&m.body["containers"][0], &m.body["containers"][1]);
    assert_eq!(web["image"], "nginx:latest");
    assert_eq!(web["nets"], json!(["backend", "bridge"]));
    assert_eq!(web["ports"], json!([{ "host": "8080", "to": "80" }]));
    let secret = json!({ "src": "tsw-secret-db_password", "dst": "/run/secrets/db_password", "ro": true });
    assert_eq!(web["mounts"], json!([{ "src": "C:\\work\\site", "dst": "/usr/share/nginx/html", "ro": true }, secret]));
    // 環境変数に相手の名前とポートがあっても、つながっていなければ出さない
    assert_eq!((&web["links"], &db["links"]), (&json!([]), &json!([])));
    assert_eq!((&web["unread"], &db["unread"]), (&json!(false), &json!(false)));
    assert_eq!(db["listen"], json!(["5432"]));
    assert_eq!(db["mem"], "512m");
    assert_eq!((&db["restart"], &db["restarts"]["count"]), (&json!("on-failure:3"), &json!(3)));
    // イメージの環境変数は出さず、値はどれも返さない
    assert_eq!(db["env"], json!([{ "name": "HOOK" }]));
    assert!(!m.body.to_string().contains("himitsu"));
    // コンテナごとの inspect はコンソールに記録しない
    let c = call(&a, "GET", "/api/console", Some(&sid), None, None).await;
    assert!(!c.body.to_string().contains("inspect"));
}

#[tokio::test]
async fn configure_networks_without_recreating() {
    let a = app();
    let (sid, csrf) = login(&a, "rt", false).await;
    let body = json!({ "networks": ["backend"] });
    assert_eq!(call(&a, "POST", "/api/containers/web/configure", Some(&sid), None, Some(body.clone())).await.status, StatusCode::FORBIDDEN);
    let r = call(&a, "POST", "/api/containers/web/configure", Some(&sid), Some(&csrf), Some(body)).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    assert_eq!(actions(&a, &sid).await, ["wslc network disconnect bridge web"]);
    // 接続に失敗したら、切断はしない
    let r = call(&a, "POST", "/api/containers/web/configure", Some(&sid), Some(&csrf), Some(json!({ "networks": ["bad-net"] }))).await;
    assert_eq!((r.status, &r.body["applied"]), (StatusCode::MULTI_STATUS, &json!(true)));
    assert_eq!(actions(&a, &sid).await.len(), 2);
}

#[tokio::test]
async fn configure_recreates_and_restores_on_failure() {
    let a = app();
    let (sid, csrf) = login(&a, "rt", false).await;
    let post = |body: Value| call(&a, "POST", "/api/containers/web/configure", Some(&sid), Some(&csrf), Some(body));
    // 不正な設定・無いイメージでは、元のコンテナに触れない
    for patch in [json!({ "ports": ["x"] }), json!({ "image": "missing:1" }), json!({ "env": [{ "name": "NEW" }] })] {
        let r = post(json!({ "patch": patch })).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{:?}", r.body);
    }
    assert!(actions(&a, &sid).await.is_empty());

    let r = post(json!({ "patch": { "memory": "1g", "env": [{ "name": "DATABASE_URL" }] } })).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    let log = actions(&a, &sid).await;
    assert!(log[0].starts_with("wslc container stop") && log[1] == "wslc container remove --force web", "{log:?}");
    assert!(log[2].contains("--memory 1g") && log[2].contains("DATABASE_URL=***") && !log[2].contains("A="), "{log:?}");
    assert_eq!(log[3], "wslc container start web");

    let r = post(json!({ "patch": { "image": "bad-image" } })).await;
    assert_eq!((r.status, &r.body["applied"]), (StatusCode::UNPROCESSABLE_ENTITY, &json!(false)));
    assert!(r.body["error"].as_str().unwrap().contains("元の設定で作り直しました"), "{:?}", r.body);
    let log = actions(&a, &sid).await;
    assert!(log[log.len() - 2].contains("container create") && log[log.len() - 2].contains("nginx"), "{log:?}");

    // ネットワークだけの変更も含めて、環境変数の値を記録に残さない
    assert_eq!(post(json!({ "networks": ["backend"] })).await.status, StatusCode::OK);
    let log = call(&a, "GET", "/api/console", Some(&sid), None, None).await.body.to_string();
    assert!(log.contains("network disconnect") && !log.contains("himitsu"), "{log}");
}

#[tokio::test]
async fn configure_runs_one_at_a_time() {
    let a = app();
    let (sid, csrf) = login(&a, "rt", false).await;
    let post = || {
        let body = json!({ "patch": { "memory": "1g" } });
        call(&a, "POST", "/api/containers/web/configure", Some(&sid), Some(&csrf), Some(body))
    };
    let (x, y) = tokio::join!(post(), post());
    let mut got = [x.status, y.status];
    got.sort();
    assert_eq!(got, [StatusCode::OK, StatusCode::CONFLICT]);
    assert_eq!(actions(&a, &sid).await.iter().filter(|c| c.contains("container remove")).count(), 1);
    assert_eq!(post().await.status, StatusCode::OK, "終わった後は、また変更できる");
}

fn scenario(steps: Value) -> Value {
    json!({ "name": "夜間", "enabled": true, "steps": steps, "when": { "kind": "interval", "minutes": 60 } })
}
/// コンテナごとに同じ手順を並べる。
fn schedule(op: &str, containers: &[&str], command: &str) -> Value {
    scenario(containers.iter().map(|c| json!({ "op": op, "container": c, "command": command })).collect())
}

/// 実行が終わるまで待って、最後の実行記録を返す。
async fn last_run(a: &axum::Router, sid: &str, id: i64) -> Value {
    for _ in 0..200 {
        let r = call(a, "GET", &format!("/api/schedules/{id}/runs"), Some(sid), None, None).await;
        if r.body["runs"][0].is_object() && r.body["runs"][0]["outcome"] != "running" {
            return r.body["runs"][0].clone();
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("終わらない");
}

#[tokio::test]
async fn schedule_is_validated_and_private() {
    let a = app();
    let (sid, csrf) = login(&a, "rt", false).await;
    assert_eq!(
        call(&a, "POST", "/api/schedules", Some(&sid), None, Some(schedule("stop", &["web"], ""))).await.status,
        StatusCode::FORBIDDEN
    );
    let mut past = schedule("stop", &["web"], "");
    past["when"] = json!({ "kind": "once", "at": "2020-01-01T00:00" });
    for bad in [
        schedule("stop", &[], ""),
        schedule("stop", &["--all"], ""),
        schedule("exec", &["web"], " "),
        schedule("exec", &["web"], "a\nb"),
        past,
    ] {
        let r = call(&a, "POST", "/api/schedules", Some(&sid), Some(&csrf), Some(bad)).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{:?}", r.body);
    }
    let r = call(&a, "POST", "/api/schedules", Some(&sid), Some(&csrf), Some(schedule("stop", &["web"], ""))).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    let path = format!("/api/schedules/{}", r.body["id"]);

    // ほかのユーザーからは見えず、操作できない
    let (o, oc) = login(&a, "bob", false).await;
    assert_eq!(call(&a, "GET", "/api/schedules", Some(&o), None, None).await.body["items"], json!([]));
    assert_eq!(call(&a, "GET", &format!("{path}/runs"), Some(&o), None, None).await.status, StatusCode::NOT_FOUND);
    assert_eq!(call(&a, "POST", &format!("{path}/run"), Some(&o), Some(&oc), None).await.status, StatusCode::NOT_FOUND);
    assert_eq!(call(&a, "PUT", &path, Some(&o), Some(&oc), Some(schedule("start", &["web"], ""))).await.status, StatusCode::NOT_FOUND);
    assert_eq!(call(&a, "DELETE", &path, Some(&o), Some(&oc), None).await.status, StatusCode::NOT_FOUND);
    // 管理者モードでは使えない
    let (ad, ac) = login(&a, "root-admin", true).await;
    assert_eq!(
        call(&a, "POST", "/api/schedules", Some(&ad), Some(&ac), Some(schedule("stop", &["web"], ""))).await.status,
        StatusCode::CONFLICT
    );

    // 無効にすると次回の予定が消える
    let mut off = schedule("stop", &["web"], "");
    off["enabled"] = json!(false);
    call(&a, "PUT", &path, Some(&sid), Some(&csrf), Some(off)).await;
    assert_eq!(call(&a, "GET", "/api/schedules", Some(&sid), None, None).await.body["items"][0]["next_run"], Value::Null);
    assert_eq!(call(&a, "DELETE", &path, Some(&sid), Some(&csrf), None).await.status, StatusCode::OK);
}

#[tokio::test]
async fn schedule_run_now_records_results_and_can_be_cancelled() {
    let a = app();
    let (sid, csrf) = login(&a, "rt", false).await;
    let add = async |b: Value| call(&a, "POST", "/api/schedules", Some(&sid), Some(&csrf), Some(b)).await.body["id"].as_i64().unwrap();
    let post = async |id: i64, op: &str| call(&a, "POST", &format!("/api/schedules/{id}/{op}"), Some(&sid), Some(&csrf), None).await.status;

    // web は実行中、db は停止中、none は無い
    let id = add(schedule("exec", &["web", "db", "none"], "echo a && ls")).await;
    assert_eq!(post(id, "run").await, StatusCode::OK);
    let r = last_run(&a, &sid, id).await;
    assert_eq!(r["outcome"], "failure");
    assert_eq!((&r["items"][0]["state"], &r["items"][0]["output"]), (&json!("ok"), &json!("exec: echo a && ls")));
    assert!(r["items"][1]["message"].as_str().unwrap().contains("停止中"));
    // 失敗の後は実行しない
    assert_eq!(r["items"][2]["state"], "skipped");

    let id = add(schedule("exec", &["web"], "exit 3")).await;
    post(id, "run").await;
    assert_eq!(last_run(&a, &sid, id).await["items"][0]["exit_code"], 3);

    let id = add(schedule("start", &["web", "db"], "")).await;
    post(id, "run").await;
    assert_eq!(last_run(&a, &sid, id).await["outcome"], "success");

    let id = add(schedule("exec", &["web"], "hang")).await;
    assert_eq!(post(id, "run").await, StatusCode::OK);
    assert_eq!(post(id, "run").await, StatusCode::CONFLICT);
    assert_eq!(post(id, "cancel").await, StatusCode::OK);
    assert_eq!(last_run(&a, &sid, id).await["outcome"], "cancelled");
}

#[tokio::test]
async fn schedule_tick_runs_due_and_handles_missed() {
    use tsumikiwin_api::schedule::tick;
    let runner = Runner::new(StdSpawner, env!("CARGO_BIN_EXE_fake-wslc"), 4);
    let store = Arc::new(Store::memory().unwrap());
    let st = AppState::new(ApiConfig::default(), Arc::new(DevAuthenticator), Arc::new(runner), store.clone(), Arc::new(TracingAudit), None);
    let user = Arc::new(winauth::current_user());
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64;
    let add = |due: i64, catch_up: bool| {
        let mut s = schedule("stop", &["web"], "");
        s["catch_up"] = json!(catch_up);
        store.add_schedule(&user.sid, &s.to_string(), Some(due)).unwrap()
    };
    let (future, on_time, missed, caught) = (add(now + 60, false), add(now - 5, false), add(now - 7300, false), add(now - 7300, true));
    assert_eq!(store.schedule_due(now).len(), 1);
    tick(&st, &user, now);
    assert!(store.schedule_due(now).is_empty()); // すべて次回に進んだ
    tick(&st, &user, now); // 2 重には実行しない
    for _ in 0..200 {
        if [on_time, caught].iter().all(|i| store.schedule_runs(&user.sid, *i, 9).iter().any(|r| r.outcome == "success")) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let outcomes = |i| store.schedule_runs(&user.sid, i, 9).into_iter().map(|r| r.outcome).collect::<Vec<_>>();
    assert!(outcomes(future).is_empty());
    assert_eq!(outcomes(on_time), ["success"]);
    assert_eq!(outcomes(missed), ["skipped"]);
    assert_eq!(outcomes(caught), ["success"]);
}

/// 今すぐ実行して、終わるまで待つ（直前の記録と区別するため、件数が増えるのを待つ）。
async fn run_scenario(a: &axum::Router, sid: &str, csrf: &str, id: i64) -> Value {
    let r = call(a, "POST", &format!("/api/schedules/{id}/run"), Some(sid), Some(csrf), None).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    for _ in 0..200 {
        tokio::time::sleep(Duration::from_millis(25)).await;
        let l = call(a, "GET", "/api/schedules", Some(sid), None, None).await;
        let me = l.body["items"].as_array().unwrap().iter().find(|i| i["id"] == id).unwrap().clone();
        if me["running"] == false && me["last"].is_object() {
            return me["last"].clone();
        }
    }
    panic!("終わらない");
}
fn states(run: &Value) -> Vec<&str> {
    run["items"].as_array().unwrap().iter().map(|i| i["state"].as_str().unwrap()).collect()
}

#[tokio::test]
async fn scenario_backs_up_and_always_starts_the_database() {
    let a = app();
    let (sid, csrf) = login(&a, "rt", false).await;
    let add = async |b: Value| {
        let r = call(&a, "POST", "/api/schedules", Some(&sid), Some(&csrf), Some(b)).await;
        assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
        r.body["id"].as_i64().unwrap()
    };
    let steps = |volume: &str, image: &str| {
        scenario(json!([
            { "op": "stop", "container": "db" },
            { "op": "confirm", "container": "db", "running": false, "timeout_min": 1 },
            { "op": "backup", "volume": volume, "dir": "C:\\backup", "keep": 7, "image": image },
            { "op": "start", "container": "db", "run": "always" },
        ]))
    };
    let r = run_scenario(&a, &sid, &csrf, add(steps("data", "")).await).await;
    assert_eq!((r["outcome"].as_str().unwrap(), states(&r)), ("success", vec!["ok"; 4]), "{r}");
    // 書き出したファイルはインポートの候補になる
    assert!(r["items"][2]["message"].as_str().unwrap().starts_with("C:\\backup\\data-"), "{r}");

    // バックアップに失敗しても、データベースは起動する。無いボリュームは空のバックアップを作らずに失敗する
    for (volume, image) in [("data", "bad-image"), ("none", "")] {
        let r = run_scenario(&a, &sid, &csrf, add(steps(volume, image)).await).await;
        assert_eq!((r["outcome"].as_str().unwrap(), states(&r)), ("failure", vec!["ok", "ok", "failed", "ok"]), "{r}");
        assert!(r["message"].as_str().unwrap().starts_with("手順 3"), "{r}");
    }

    // 取り消しても、後片付けは行う
    let id = add(scenario(json!([
        { "op": "exec", "container": "web", "command": "hang" },
        { "op": "exec", "container": "web", "command": "ls" },
        { "op": "start", "container": "db", "run": "always" },
    ])))
    .await;
    call(&a, "POST", &format!("/api/schedules/{id}/run"), Some(&sid), Some(&csrf), None).await;
    call(&a, "POST", &format!("/api/schedules/{id}/cancel"), Some(&sid), Some(&csrf), None).await;
    let r = last_run(&a, &sid, id).await;
    assert_eq!(r["outcome"], "cancelled");
    assert_eq!(states(&r)[1..], ["skipped", "ok"]);
}

#[tokio::test]
async fn scenario_runs_only_when_the_checked_output_changed() {
    let a = app();
    let (sid, csrf) = login(&a, "rt", false).await;
    let steps = |check: &str, reload: &str| {
        scenario(json!([
            { "op": "check", "container": "web", "command": check },
            { "op": "exec", "container": "web", "command": reload, "run": "changed" },
        ]))
    };
    let r = call(&a, "POST", "/api/schedules", Some(&sid), Some(&csrf), Some(steps("cert", "exit 1"))).await;
    let id = r.body["id"].as_i64().unwrap();
    let put = async |b: Value| call(&a, "PUT", &format!("/api/schedules/{id}"), Some(&sid), Some(&csrf), Some(b)).await.status;
    // リロードに失敗したら覚えず、次回もやり直す
    for _ in 0..2 {
        assert_eq!(states(&run_scenario(&a, &sid, &csrf, id).await), ["ok", "failed"]);
    }
    assert_eq!(put(steps("cert", "reload")).await, StatusCode::OK);
    assert_eq!(states(&run_scenario(&a, &sid, &csrf, id).await), ["ok", "ok"]);
    let r = run_scenario(&a, &sid, &csrf, id).await;
    assert_eq!((r["outcome"].as_str().unwrap(), states(&r)), ("success", vec!["ok", "skipped"]));
    // 出力が毎回変わるコマンド
    put(steps("now", "reload")).await;
    for _ in 0..2 {
        assert_eq!(states(&run_scenario(&a, &sid, &csrf, id).await), ["ok", "ok"]);
    }
    // 前に確認の手順が無ければ登録できない
    let bad = scenario(json!([{ "op": "start", "container": "web", "run": "changed" }]));
    assert_eq!(put(bad).await, StatusCode::BAD_REQUEST);
}

type Ws = tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

/// 端末の WebSocket を開き、最初のメッセージを送る。
async fn open_terminal(addr: std::net::SocketAddr, sid: &str, id: &str, first: Value) -> Ws {
    use futures_util::SinkExt;
    use tokio_tungstenite::tungstenite::{client::IntoClientRequest, Message};
    let mut req = format!("ws://127.0.0.1:{}/api/containers/{id}/exec?screen=containers", addr.port()).into_client_request().unwrap();
    req.headers_mut().insert(header::COOKIE, format!("tsw_sid={sid}").parse().unwrap());
    let (mut ws, _) = tokio_tungstenite::connect_async(req).await.unwrap();
    ws.send(Message::text(first.to_string())).await.unwrap();
    ws
}

/// `until` を含むまで（または閉じるまで）読み、届いたものをつなげて返す。
async fn read_terminal(ws: &mut Ws, until: &str) -> String {
    use futures_util::StreamExt;
    use tokio_tungstenite::tungstenite::Message;
    let mut all = String::new();
    let read = async {
        while let Some(Ok(m)) = ws.next().await {
            match m {
                Message::Text(t) => all.push_str(&t),
                Message::Binary(b) => all.push_str(&String::from_utf8_lossy(&b)),
                _ => {}
            }
            if !until.is_empty() && all.contains(until) {
                break;
            }
        }
    };
    let done = tokio::time::timeout(Duration::from_secs(20), read).await;
    assert!(done.is_ok(), "時間内に {until:?} が届かない: {all:?}");
    all
}

#[tokio::test(flavor = "multi_thread")]
async fn terminal_runs_only_with_csrf_in_running_containers() {
    use futures_util::SinkExt;
    use tokio_tungstenite::tungstenite::Message;
    let a = app();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let served = a.clone();
    tokio::spawn(async move { axum::serve(listener, served).await.unwrap() });
    let (sid, csrf) = login(&a, "rt", false).await;
    let open = |csrf: &str, shell: &str| json!({ "csrf": csrf, "shell": shell, "cols": 100, "rows": 30 });

    // 断る場合は理由を返し、何も実行しない
    for (id, first, why) in [
        ("aaaa1111", open("wrong", "/bin/sh"), "CSRF"),
        ("aaaa1111", json!({ "cols": 80 }), "形式"),
        ("aaaa1111", open(&csrf, "rm"), "シェル"),
        ("bbbb2222", open(&csrf, "/bin/sh"), "停止しています"),
        ("none", open(&csrf, "/bin/sh"), "見つかりません"),
    ] {
        let mut ws = open_terminal(addr, &sid, id, first).await;
        let got = read_terminal(&mut ws, "").await;
        assert!(got.contains("error") && got.contains(why) && !got.contains("ready"), "{why}: {got}");
    }

    // 実行中なら、打った行の結果と終了コードが届く
    let mut ws = open_terminal(addr, &sid, "aaaa1111", open(&csrf, "/bin/bash")).await;
    read_terminal(&mut ws, "fake /bin/bash").await;
    ws.send(Message::binary("himitsu\r".as_bytes().to_vec())).await.unwrap();
    read_terminal(&mut ws, "exec: himitsu").await;
    ws.send(Message::text(json!({ "cols": 120, "rows": 40 }).to_string())).await.unwrap();
    ws.send(Message::binary("exit 7\r".as_bytes().to_vec())).await.unwrap();
    assert!(read_terminal(&mut ws, "").await.contains("{\"exit\":7}"));

    // 記録にはコマンドだけが残り、打った内容は残らない
    let log = call(&a, "GET", "/api/console", Some(&sid), None, None).await.body;
    let e = log["entries"].as_array().unwrap().iter().filter(|e| e["kind"] == "terminal").collect::<Vec<_>>();
    assert_eq!(e.len(), 1);
    assert_eq!(e[0]["command"], "wslc container exec --interactive --tty aaaa1111 /bin/bash");
    assert_eq!((&e[0]["exit_code"], &e[0]["screen"]), (&json!(7), &json!("containers")));
    assert_eq!(e[0]["outcome"], "failure");
    assert!(!log.to_string().contains("himitsu"));

    // 同時に開ける数には上限があり、一覧や操作は止まらない。閉じれば空く
    let mut held = vec![];
    for _ in 0..tsumikiwin_api::session::MAX_TERMINALS {
        let mut ws = open_terminal(addr, &sid, "aaaa1111", open(&csrf, "/bin/sh")).await;
        read_terminal(&mut ws, "fake /bin/sh").await;
        held.push(ws);
    }
    let mut over = open_terminal(addr, &sid, "aaaa1111", open(&csrf, "/bin/sh")).await;
    assert!(read_terminal(&mut over, "").await.contains("同時に"));
    assert_eq!(call(&a, "GET", "/api/containers", Some(&sid), None, None).await.status, StatusCode::OK);
    // 大量の入力も欠けずに届く（Windows のコンソールは 1 行の長さに上限があり、出力も折り返すため対象外）
    if cfg!(not(windows)) {
        let long = "x".repeat(200_000);
        held[0].send(Message::binary(format!("{long}END\r").into_bytes())).await.unwrap();
        read_terminal(&mut held[0], &format!("exec: {long}END")).await;
    }
    drop(held);
    tokio::time::sleep(Duration::from_millis(300)).await;

    // ログアウトすると閉じる
    let mut ws = open_terminal(addr, &sid, "aaaa1111", open(&csrf, "/bin/sh")).await;
    read_terminal(&mut ws, "fake /bin/sh").await;
    call(&a, "POST", "/api/auth/logout", Some(&sid), Some(&csrf), None).await;
    assert!(read_terminal(&mut ws, "").await.contains("ログアウトした"));
}

#[derive(Default)]
struct FakeUpdater {
    checks: std::sync::Mutex<Vec<bool>>,
    applied: std::sync::Mutex<Vec<String>>,
    unsupported: bool,
}
impl tsumikiwin_api::update::Updater for FakeUpdater {
    fn status(&self) -> tsumikiwin_api::update::UpdateStatus {
        let r = tsumikiwin_api::update::Release {
            version: "9.0.0".into(),
            notes: "- n".into(),
            published_at: "2026-01-01T00:00:00Z".into(),
            url: "https://example.invalid/".into(),
        };
        tsumikiwin_api::update::UpdateStatus {
            current: "0.1.0".into(),
            releases: if self.checks.lock().unwrap().is_empty() { vec![] } else { vec![r] },
            supported: !self.unsupported,
            reason: self.unsupported.then(|| "手動で".into()),
            ..Default::default()
        }
    }
    fn check(&self, force: bool) -> tsumikiwin_api::BoxFuture<'_, Result<(), String>> {
        self.checks.lock().unwrap().push(force);
        Box::pin(async { Ok(()) })
    }
    fn apply(&self, version: String) -> tsumikiwin_api::BoxFuture<'_, Result<String, String>> {
        self.applied.lock().unwrap().push(version);
        Box::pin(async { Ok("再起動します".into()) })
    }
}

fn update_app(up: Arc<FakeUpdater>, service_mode: bool, running: bool) -> axum::Router {
    let svc = FakeService { service_mode, state: std::sync::Mutex::new((running, running, None)) };
    router(AppState::new_with(
        ApiConfig { secure_cookie: false, ..Default::default() },
        Arc::new(DevAuthenticator),
        Arc::new(Runner::new(StdSpawner, env!("CARGO_BIN_EXE_fake-wslc"), 4)),
        Arc::new(Store::memory().unwrap()),
        Arc::new(TracingAudit),
        None,
        Some(Arc::new(svc)),
        None,
        None,
        Some(up),
    ))
}

#[tokio::test]
async fn update_check_and_apply() {
    let up = Arc::new(FakeUpdater::default());
    let a = update_app(up.clone(), false, false);
    assert_eq!(call(&a, "GET", "/api/update", None, None, None).await.status, StatusCode::UNAUTHORIZED);
    let (sid, csrf) = login(&a, "rt", false).await;
    let (s, c) = (Some(sid.as_str()), Some(csrf.as_str()));
    // 状態の取得だけでは確認（通信）しない
    let g = call(&a, "GET", "/api/update", s, None, None).await;
    assert_eq!((g.body["current"].as_str(), g.body["releases"].as_array().unwrap().len()), (Some("0.1.0"), 0));
    assert!(up.checks.lock().unwrap().is_empty());
    let apply = json!({"version": "9.0.0"});
    // CSRF なしと、確認していない版は拒否
    assert_eq!(call(&a, "POST", "/api/update/check", s, None, Some(json!({}))).await.status, StatusCode::FORBIDDEN);
    assert_eq!(call(&a, "POST", "/api/update/apply", s, None, Some(apply.clone())).await.status, StatusCode::FORBIDDEN);
    assert_eq!(call(&a, "POST", "/api/update/apply", s, c, Some(apply.clone())).await.status, StatusCode::CONFLICT);
    let r = call(&a, "POST", "/api/update/check", s, c, Some(json!({"force": true}))).await;
    assert_eq!(r.body["releases"][0]["version"], "9.0.0");
    assert_eq!(*up.checks.lock().unwrap(), [true]);
    assert_eq!(call(&a, "POST", "/api/update/apply", s, c, Some(json!({"version": "8.0.0"}))).await.status, StatusCode::CONFLICT);
    let r = call(&a, "POST", "/api/update/apply", s, c, Some(apply)).await;
    assert_eq!((r.status, r.body["message"].as_str()), (StatusCode::OK, Some("再起動します")));
    assert_eq!(*up.applied.lock().unwrap(), ["9.0.0"]);
}

#[tokio::test]
async fn update_needs_admin_and_consent_while_service_is_running() {
    let up = Arc::new(FakeUpdater::default());
    let a = update_app(up.clone(), true, true);
    let (sid, csrf) = login(&a, "rt", false).await;
    let r = call(&a, "POST", "/api/update/check", Some(&sid), Some(&csrf), Some(json!({}))).await;
    assert_eq!((r.body["needs_admin"].as_bool(), r.body["service_running"].as_bool()), (Some(true), Some(true)));
    let ok = json!({"version": "9.0.0", "stop_service": true});
    assert_eq!(call(&a, "POST", "/api/update/apply", Some(&sid), Some(&csrf), Some(ok.clone())).await.status, StatusCode::FORBIDDEN);
    let (asid, acsrf) = login(&a, "root-admin", true).await;
    // 停止を確認していなければ更新しない
    let r = call(&a, "POST", "/api/update/apply", Some(&asid), Some(&acsrf), Some(json!({"version": "9.0.0"}))).await;
    assert_eq!(r.status, StatusCode::CONFLICT);
    assert!(up.applied.lock().unwrap().is_empty());
    assert_eq!(call(&a, "POST", "/api/update/apply", Some(&asid), Some(&acsrf), Some(ok)).await.status, StatusCode::OK);

    let a = update_app(Arc::new(FakeUpdater { unsupported: true, ..Default::default() }), false, false);
    let (sid, csrf) = login(&a, "rt", false).await;
    let r = call(&a, "POST", "/api/update/apply", Some(&sid), Some(&csrf), Some(json!({"version": "9.0.0"}))).await;
    assert_eq!((r.status, r.body["error"].as_str()), (StatusCode::CONFLICT, Some("手動で")));
}

/// 「現在のユーザー」。`admin` はこの PC の管理者かどうか（`winauth::windows::session_user` と同じ組み立て）。
struct FakeLocal {
    admin: bool,
}
impl tsumikiwin_api::LocalUser for FakeLocal {
    fn logon(&self, _peer: std::net::SocketAddr) -> tsumikiwin_api::BoxFuture<'_, Result<winauth::UserContext, winauth::AuthError>> {
        let admin = self.admin;
        Box::pin(async move {
            let identity = wslc_runner::Identity { account: "rt".into(), token: 0, profile_dir: None, remote: None };
            let mut u = winauth::UserContext::new("S-1-rt".into(), "rt".into(), "rt", false, admin, identity, Box::new(()));
            u.can_manage = admin;
            Ok(u)
        })
    }
}

/// サービスの画面に「現在のユーザー」で接続する。戻り値は (画面, sid, CSRF トークン, 接続の応答)。
async fn service_as_current(admin: bool, allow_admin_mode: bool, up: Arc<FakeUpdater>) -> (axum::Router, String, String, Value) {
    let svc = FakeService { service_mode: true, state: std::sync::Mutex::new((true, true, Some(tsumikiwin_api::StartType::DelayedAuto))) };
    let st = AppState::new_with(
        ApiConfig { secure_cookie: false, allow_admin_mode, ..Default::default() },
        Arc::new(DevAuthenticator),
        Arc::new(Runner::new(StdSpawner, env!("CARGO_BIN_EXE_fake-wslc"), 4)),
        Arc::new(Store::memory().unwrap()),
        Arc::new(TracingAudit),
        None,
        Some(Arc::new(svc)),
        None,
        Some(Arc::new(FakeLocal { admin })),
        Some(up),
    );
    let peer = std::net::SocketAddr::from(([127, 0, 0, 1], 50000));
    let a = router(st).layer(axum::Extension(axum::extract::ConnectInfo(peer)));
    let r = connect_current(&a, None, true).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    let sid = first_cookie(&r).trim_start_matches("tsw_sid=").to_string();
    (a, sid, r.body["csrf_token"].as_str().unwrap().to_string(), r.body["user"].clone())
}

#[tokio::test]
async fn current_user_who_is_admin_manages_service_without_elevating_wslc() {
    let update = json!({"version": "9.0.0", "stop_service": true});
    let up = Arc::new(FakeUpdater::default());
    let (a, sid, csrf, user) = service_as_current(true, true, up.clone()).await;
    let (s, c) = (Some(sid.as_str()), Some(csrf.as_str()));
    // wslc は通常の権限のまま（管理者用の別セッションにしない）
    assert_eq!((user["elevated"].as_bool(), user["session"].as_str()), (Some(false), Some("wslc-cli-rt")));
    assert_eq!(call(&a, "GET", "/api/admin/sessions", s, None, None).await.status, StatusCode::FORBIDDEN);
    assert_eq!(call(&a, "GET", "/api/service/status", s, None, None).await.body["needs_admin"], false);
    assert_eq!(call(&a, "POST", "/api/service/unregister", s, None, None).await.status, StatusCode::FORBIDDEN, "CSRF なし");
    assert_eq!(call(&a, "POST", "/api/update/check", s, c, Some(json!({}))).await.body["needs_admin"], false);
    assert_eq!(call(&a, "POST", "/api/update/apply", s, c, Some(update.clone())).await.status, StatusCode::OK);
    assert_eq!(call(&a, "POST", "/api/service/unregister", s, c, None).await.status, StatusCode::OK);

    // 管理者でない人と、allow_admin_mode = false では操作できない
    for (admin, allow) in [(false, true), (true, false)] {
        let up = Arc::new(FakeUpdater::default());
        let (a, sid, csrf, _) = service_as_current(admin, allow, up.clone()).await;
        let (s, c) = (Some(sid.as_str()), Some(csrf.as_str()));
        assert_eq!(call(&a, "GET", "/api/service/status", s, None, None).await.body["needs_admin"], true);
        assert_eq!(call(&a, "POST", "/api/service/unregister", s, c, None).await.status, StatusCode::FORBIDDEN);
        call(&a, "POST", "/api/update/check", s, c, Some(json!({}))).await;
        assert_eq!(call(&a, "POST", "/api/update/apply", s, c, Some(update.clone())).await.status, StatusCode::FORBIDDEN);
        assert!(up.applied.lock().unwrap().is_empty());
    }
}

/// パスワードなしのトークン。`fail` のときは作れない。
#[derive(Default)]
struct FakeS4u {
    fail: std::sync::atomic::AtomicBool,
    calls: std::sync::atomic::AtomicUsize,
}
impl tsumikiwin_api::unattended::UnattendedLogon for FakeS4u {
    fn check(&self, sid: &str) -> Result<(), String> {
        if sid.contains("domain") {
            Err("ローカルアカウントだけ".into())
        } else {
            Ok(())
        }
    }
    fn logon(&self, sid: &str) -> tsumikiwin_api::BoxFuture<'_, Result<winauth::UserContext, String>> {
        use std::sync::atomic::Ordering::SeqCst;
        self.calls.fetch_add(1, SeqCst);
        let r = if self.fail.load(SeqCst) { Err("権利がありません".to_string()) } else { Ok(plain_user(sid, true)) };
        let sid = sid.to_string();
        Box::pin(async move {
            assert!(!sid.contains("panic"), "テスト用の内部エラー");
            if sid.contains("hang") {
                std::future::pending::<()>().await;
            }
            r
        })
    }
}
fn plain_user(sid: &str, s4u: bool) -> winauth::UserContext {
    let identity = wslc_runner::Identity { account: "rt".into(), token: 0, profile_dir: None, remote: None };
    let mut u = winauth::UserContext::new(sid.into(), "rt".into(), "rt", false, false, identity, Box::new(()));
    u.s4u = s4u;
    u
}

#[derive(Default)]
struct AuditLog(std::sync::Mutex<Vec<String>>);
impl tsumikiwin_api::AuditSink for AuditLog {
    fn record(&self, ev: tsumikiwin_api::AuditEvent) {
        self.0.lock().unwrap().push(ev.to_string());
    }
}
impl AuditLog {
    fn take(&self) -> Vec<String> {
        std::mem::take(&mut self.0.lock().unwrap())
    }
}

fn unattended_app(enabled: bool) -> (Arc<AppState>, axum::Router, Arc<FakeS4u>, Arc<AuditLog>) {
    let (s4u, audit) = (Arc::new(FakeS4u::default()), Arc::new(AuditLog::default()));
    let cfg = ApiConfig {
        secure_cookie: false,
        autostart_retry: vec![],
        unattended_enabled: enabled,
        autostart_when: Some("テスト".into()),
        schedule_when: Some("テスト".into()),
        ..Default::default()
    };
    let runner = Runner::new(StdSpawner, env!("CARGO_BIN_EXE_fake-wslc"), 4);
    let st = AppState::new(cfg, Arc::new(DevAuthenticator), Arc::new(runner), Arc::new(Store::memory().unwrap()), audit.clone(), None);
    st.unattended.provide(s4u.clone());
    (st.clone(), router(st), s4u, audit)
}

#[tokio::test]
async fn unattended_is_enabled_only_after_a_successful_trial() {
    use std::sync::atomic::Ordering::SeqCst;
    let (st, a, s4u, audit) = unattended_app(true);
    let (sid, csrf) = login(&a, "rt", false).await;
    let me = "S-1-5-21-dev-rt";
    let path = "/api/unattended";
    let on = || Some(json!({ "enabled": true }));
    let g = call(&a, "GET", path, Some(&sid), None, None).await.body;
    assert_eq!((&g["available"], &g["enabled"], &g["last"]), (&json!(true), &json!(false), &Value::Null), "初期値は無効");
    assert_eq!(call(&a, "PUT", path, Some(&sid), None, on()).await.status, StatusCode::FORBIDDEN);
    assert_eq!(s4u.calls.load(SeqCst), 0);

    // 試して失敗したら、登録しない
    s4u.fail.store(true, SeqCst);
    let r = call(&a, "PUT", path, Some(&sid), Some(&csrf), on()).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(r.body["error"].as_str().unwrap().contains("権利がありません"), "{:?}", r.body);
    assert!(!st.store.unattended(me));
    assert_eq!(call(&a, "GET", path, Some(&sid), None, None).await.body["last"]["ok"], false);

    s4u.fail.store(false, SeqCst);
    audit.take();
    assert_eq!(call(&a, "PUT", path, Some(&sid), Some(&csrf), on()).await.status, StatusCode::OK);
    assert_eq!(st.store.unattended_users(), [me]);
    // ほかの人の分は変わらない
    let (other, _) = login(&a, "other", false).await;
    assert_eq!(call(&a, "GET", path, Some(&other), None, None).await.body["enabled"], false);
    // 管理者モードでは変えられない
    let (asid, acsrf) = login(&a, "root-admin", true).await;
    assert_eq!(call(&a, "GET", path, Some(&asid), None, None).await.body["available"], false);
    assert_eq!(call(&a, "PUT", path, Some(&asid), Some(&acsrf), on()).await.status, StatusCode::CONFLICT);

    assert_eq!(call(&a, "PUT", path, Some(&sid), Some(&csrf), Some(json!({ "enabled": false }))).await.status, StatusCode::OK);
    assert!(st.store.unattended_users().is_empty());
    let log = audit.take().join("\n");
    assert!(log.contains("action=unattended enable") && log.contains("action=unattended disable"), "{log}");
}

#[tokio::test]
async fn unattended_is_refused_where_it_cannot_work() {
    let refused = |a: axum::Router, user: &'static str| async move {
        let (sid, csrf) = login(&a, user, false).await;
        let g = call(&a, "GET", "/api/unattended", Some(&sid), None, None).await.body;
        assert_eq!(g["available"], false);
        let r = call(&a, "PUT", "/api/unattended", Some(&sid), Some(&csrf), Some(json!({ "enabled": true }))).await;
        assert_eq!(r.status, StatusCode::CONFLICT);
        g["reason"].as_str().unwrap().to_string()
    };
    assert!(refused(app(), "rt").await.contains("サービス"));
    assert!(refused(unattended_app(true).1, "domain-user").await.contains("ローカルアカウント"));
    let (st, a, s4u, _) = unattended_app(false);
    assert!(refused(a, "rt").await.contains("config.toml"));
    // 有効にした後に、設定ファイルで止めたとき
    let me = "S-1-5-21-dev-rt";
    st.store.set_unattended(me, Some(1)).unwrap();
    assert!(!tsumikiwin_api::unattended::is_enabled(&st, me));
    assert!(tsumikiwin_api::unattended::user_for(&st, me, None).await.unwrap().is_none());
    assert_eq!(s4u.calls.load(std::sync::atomic::Ordering::SeqCst), 0);
}

#[tokio::test]
async fn unattended_autostart_picks_the_right_token() {
    use std::sync::atomic::Ordering::SeqCst;
    use tsumikiwin_api::{autostart::Trigger, unattended::autostart};
    let (st, _, s4u, audit) = unattended_app(true);
    let me = "S-1-rt";
    let signed_in = || Some(Arc::new(plain_user(me, false)));
    st.store.set_autostart(me, &["db".into()]).unwrap();

    // 無効の人：サインイン中だけ、そのトークン
    autostart(&st, me, None, Trigger::ServiceStart).await;
    assert!(audit.take().is_empty());
    autostart(&st, me, signed_in(), Trigger::Logon).await;
    let log = audit.take();
    assert_eq!(log[0], "user=rt action=container autostart target=db result=success");
    // 再起動の記録は最初の 1 回だけ。この後の自動起動では増えない
    assert!(log[1..].iter().all(|l| l.contains("action=container restarted")), "{log:?}");
    assert_eq!(s4u.calls.load(SeqCst), 0);

    // 有効の人：サインイン中でも、パスワードなしのトークン
    st.store.set_unattended(me, Some(1)).unwrap();
    for u in [None, signed_in()] {
        autostart(&st, me, u, Trigger::Logoff).await;
        assert_eq!(audit.take(), ["user=rt action=container autostart target=db result=success logon=s4u"]);
    }

    // 作れないとき：サインイン中なら続ける。していなければ失敗として残す
    s4u.fail.store(true, SeqCst);
    autostart(&st, me, signed_in(), Trigger::Logon).await;
    assert_eq!(audit.take(), ["user=rt action=container autostart target=db result=success"]);
    autostart(&st, me, None, Trigger::ServiceStart).await;
    assert_eq!(audit.take(), ["user=S-1-rt action=container autostart target= result=failure: 権利がありません logon=s4u"]);
}

#[tokio::test]
async fn unattended_schedule_runs_or_records_the_failure() {
    use std::sync::atomic::Ordering::SeqCst;
    use tsumikiwin_api::schedule::run_due;
    let (st, _, s4u, audit) = unattended_app(true);
    let me = "S-1-rt";
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64;
    let add = || st.store.add_schedule(me, &schedule("stop", &["web"], "").to_string(), Some(now - 5)).unwrap();
    let id = add();
    // 無効で、サインインもしていなければ、予定を残したまま何もしない
    run_due(&st, &[]).await;
    assert_eq!(st.store.schedule_due(now), [me]);

    st.store.set_unattended(me, Some(1)).unwrap();
    s4u.fail.store(true, SeqCst);
    run_due(&st, &[]).await;
    let runs = st.store.schedule_runs(me, id, 9);
    assert_eq!((runs.len(), runs[0].outcome.as_str(), runs[0].message.as_str()), (1, "failure", "権利がありません"));
    assert!(st.store.schedule_due(now).is_empty(), "同じ予定を繰り返さない");
    assert!(audit.take()[0].ends_with("logon=s4u"));

    s4u.fail.store(false, SeqCst);
    let id = add();
    run_due(&st, &[]).await;
    for _ in 0..200 {
        if st.store.schedule_runs(me, id, 9).iter().any(|r| r.outcome == "success") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert_eq!(st.store.schedule_runs(me, id, 9)[0].outcome, "success");
    assert!(audit.take().iter().any(|l| l.contains("action=schedule run") && l.ends_with("result=success logon=s4u")));
}

fn unix_now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64
}

#[tokio::test]
async fn worker_stops_and_starts_only_my_own_connection() {
    use tsumikiwin_api::{autostart::Trigger, schedule::run_due, worker::autostart};
    let (st, a, _, audit) = unattended_app(true);
    let (sid, csrf) = login(&a, "rt", false).await;
    let (other, _) = login(&a, "other", false).await;
    let (me, path) = ("S-1-5-21-dev-rt", "/api/worker");
    let signed_in = [Arc::new(plain_user(me, false))];
    st.store.set_autostart(me, &["db".into()]).unwrap();
    st.store.add_schedule(me, &schedule("stop", &["web"], "").to_string(), Some(unix_now() - 5)).unwrap();
    assert_eq!(call(&a, "GET", path, Some(&sid), None, None).await.body["state"], "running", "初期値は動作中");

    let set = |running: bool| json!({ "running": running });
    assert_eq!(call(&a, "PUT", path, Some(&sid), None, Some(set(false))).await.status, StatusCode::FORBIDDEN);
    audit.take();
    assert_eq!(call(&a, "PUT", path, Some(&sid), Some(&csrf), Some(set(false))).await.body["state"], "stopped");
    assert!(audit.take()[0].contains("action=worker stop"));
    assert_eq!(call(&a, "GET", "/api/schedules", Some(&sid), None, None).await.body["stopped"], true);
    assert_eq!(call(&a, "GET", path, Some(&other), None, None).await.body["state"], "running", "ほかの人は変わらない");

    // サインインしていない間の動作が有効でも、どのきっかけでも動かない
    st.store.set_unattended(me, Some(1)).unwrap();
    autostart(&st, me, Some(signed_in[0].clone()), Trigger::Logon).await;
    run_due(&st, &signed_in).await;
    assert!(audit.take().is_empty());
    assert_eq!(st.store.schedule_due(unix_now()), [me], "予定は残す");
    // 「今すぐ実行」は使える
    assert_eq!(call(&a, "POST", "/api/autostart/run", Some(&sid), Some(&csrf), None).await.status, StatusCode::OK);

    audit.take();
    assert_eq!(call(&a, "PUT", path, Some(&sid), Some(&csrf), Some(set(true))).await.body["state"], "running");
    assert_eq!(audit.take().len(), 1, "開始しただけでは、自動起動をしない");
    run_due(&st, &signed_in).await;
    assert!(st.store.schedule_due(unix_now()).is_empty());
    autostart(&st, me, Some(signed_in[0].clone()), Trigger::Logon).await;
    let g = call(&a, "GET", path, Some(&sid), None, None).await.body;
    assert_eq!((&g["tasks"][0]["last"]["ok"], &g["tasks"][1]["last"]["ok"]), (&json!(true), &json!(true)), "{g}");

    let (asid, acsrf) = login(&a, "root-admin", true).await;
    assert_eq!(call(&a, "GET", path, Some(&asid), None, None).await.body["available"], false);
    assert_eq!(call(&a, "PUT", path, Some(&asid), Some(&acsrf), Some(set(false))).await.status, StatusCode::CONFLICT);
}

/// 実行の途中で停止したら、まだ起動していないコンテナから後をやめる。
#[tokio::test]
async fn worker_stop_halts_a_running_autostart() {
    use tsumikiwin_api::{autostart::Trigger, worker};
    let (st, _, _, _) = unattended_app(true);
    let me = "S-1-rt";
    st.store.set_autostart(me, &["db".into()]).unwrap();
    st.store.set_autostart_delays(me, &[("db".to_string(), 1)].into()).unwrap();
    let st2 = st.clone();
    let h = tokio::spawn(async move { worker::autostart(&st2, me, Some(Arc::new(plain_user(me, false))), Trigger::AppStart).await });
    while !st.autostart.is_running(me) {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    st.store.set_worker_stopped(me, Some(1)).unwrap();
    h.await.unwrap();
    let r = st.autostart.last(me).unwrap();
    assert!(!r.items[0].ok && r.items[0].attempts == 0 && r.items[0].message.contains("停止した"), "{r:?}");
    assert!(!st.autostart.is_running(me) && !st.worker.is_busy(me, worker::Task::Autostart));
}

#[tokio::test]
async fn one_connection_does_not_block_or_break_the_others() {
    use tsumikiwin_api::{schedule::run_due, worker::Task};
    let (st, a, _, _) = unattended_app(true);
    let (sid, _) = login(&a, "panic", false).await;
    let (bad, slow, good) = ("S-1-5-21-dev-panic", "S-1-hang", "S-1-rt");
    let add = |who: &str| {
        st.store.set_unattended(who, Some(1)).unwrap();
        st.store.add_schedule(who, &schedule("stop", &["web"], "").to_string(), Some(unix_now() - 5)).unwrap();
    };
    for who in [bad, slow, good] {
        add(who);
    }
    // 1 回目も、終わらない接続が残っている 2 回目も、ほかの接続は動く
    for _ in 0..2 {
        let _ = tokio::time::timeout(Duration::from_millis(500), run_due(&st, &[])).await;
        for _ in 0..200 {
            if !st.store.schedule_due(unix_now()).contains(&good.to_string()) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert!(!st.store.schedule_due(unix_now()).contains(&good.to_string()));
        assert!(st.worker.is_busy(slow, Task::Schedule) && !st.worker.is_busy(bad, Task::Schedule));
        add(good);
    }
    let g = call(&a, "GET", "/api/worker", Some(&sid), None, None).await.body;
    assert_eq!(g["state"], "failed");
    assert!(g["tasks"][1]["last"]["message"].as_str().unwrap().contains("内部エラー"), "{g}");
}

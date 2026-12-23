use std::time::Duration;
use wslc_commands as c;
use wslc_commands::ContainerAction;
use wslc_runner::*;

fn runner() -> Runner<StdSpawner> {
    Runner::new(StdSpawner, env!("CARGO_BIN_EXE_fake-wslc"), 4)
}
fn ids(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}
fn id() -> Identity {
    Identity::default()
}

#[tokio::test]
async fn query_success_and_parse() {
    let r = runner().run(&id(), c::container_list(true), CancelToken::new()).await;
    assert_eq!(r.outcome, Outcome::Success);
    let list: Vec<wslc_model::ContainerSummary> = wslc_model::parse_list(&r.stdout).unwrap();
    assert_eq!(list.len(), 2);
    assert!(list[0].is_running());
}

#[tokio::test]
async fn partial_failure_per_target() {
    let cmd = c::container_action(ContainerAction::Remove, &ids(&["aaaa1111", "badbbbb2", "cccc3333"]), true, false, 0).unwrap();
    let r = runner().run(&id(), cmd, CancelToken::new()).await;
    assert_eq!(r.outcome, Outcome::PartialFailure);
    assert_eq!(r.exit_code, Some(1));
    let ok: Vec<bool> = r.per_target.iter().map(|t| t.ok).collect();
    assert_eq!(ok, [true, false, true]);
}

#[tokio::test]
async fn failure_classified() {
    // 偽 wslc の system info は、この環境変数があるときだけ失敗する
    std::env::set_var("FAKE_WSLC_FAIL_INFO", "1");
    let r = runner().run(&id(), c::system_info(), CancelToken::new()).await;
    assert_eq!(r.outcome, Outcome::Failure(ErrorClass::AccessDenied));
}

#[tokio::test]
async fn launch_error_when_missing() {
    let r = Runner::new(StdSpawner, "/nonexistent/wslc", 1).run(&id(), c::version(), CancelToken::new()).await;
    assert!(matches!(r.outcome, Outcome::LaunchError(_)));
    assert_eq!(r.exit_code, None);
}

#[tokio::test]
async fn timeout_works_while_stdin_is_not_read() {
    let mut cmd = c::container_inspect("hang").unwrap();
    cmd.stdin = Some(zeroize::Zeroizing::new(vec![b'x'; 1 << 20]));
    cmd.timeout = Some(Duration::from_millis(300));
    let r = tokio::time::timeout(Duration::from_secs(10), runner().run(&id(), cmd, CancelToken::new())).await.unwrap();
    assert_eq!(r.outcome, Outcome::Timeout);
}

#[tokio::test]
async fn timeout_kills() {
    let mut cmd = c::container_inspect("hang").unwrap();
    cmd.timeout = Some(Duration::from_millis(300));
    let t = std::time::Instant::now();
    let r = runner().run(&id(), cmd, CancelToken::new()).await;
    assert_eq!(r.outcome, Outcome::Timeout);
    assert!(t.elapsed() < Duration::from_secs(10));
}

#[tokio::test]
async fn cancel_kills() {
    let mut cmd = c::container_inspect("hang").unwrap();
    cmd.timeout = None;
    let tok = CancelToken::new();
    let t2 = tok.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(200)).await;
        t2.cancel();
    });
    let r = runner().run(&id(), cmd, tok).await;
    assert_eq!(r.outcome, Outcome::Cancelled);
}

#[tokio::test]
async fn utf16_output_decoded() {
    let cmd = c::container_inspect("utf16").unwrap();
    let r = runner().run(&id(), cmd, CancelToken::new()).await;
    assert_eq!(r.outcome, Outcome::Success);
    assert!(r.stdout.contains("\"Id\":\"utf16\""), "{:?}", r.stdout);
}

#[tokio::test]
async fn output_cap_aborts() {
    // 64MiB を超えるまで出し続ける偽 wslc を中断できること
    let mut cmd = c::container_inspect("big").unwrap();
    cmd.timeout = Some(Duration::from_secs(60));
    let r = runner().run(&id(), cmd, CancelToken::new()).await;
    assert!(matches!(r.outcome, Outcome::Failure(_)), "{:?}", r.outcome);
    assert!(r.stderr.contains("上限"));
}

#[tokio::test]
async fn password_via_stdin() {
    use zeroize::Zeroizing;
    let ok = c::registry_login("ghcr.io", "me", Zeroizing::new("right".into())).unwrap();
    assert_eq!(runner().run(&id(), ok, CancelToken::new()).await.outcome, Outcome::Success);
    let bad = c::registry_login("ghcr.io", "me", Zeroizing::new("wrong".into())).unwrap();
    assert!(matches!(runner().run(&id(), bad, CancelToken::new()).await.outcome, Outcome::Failure(_)));
}

#[tokio::test]
async fn stream_lines_and_exit() {
    let mut s = runner().stream(&id(), c::container_logs("a", true, 10, false).unwrap());
    let mut lines = vec![];
    let mut exit = None;
    while let Some(ev) = s.rx.recv().await {
        match ev {
            StreamEvent::Stdout(l) => lines.push(l),
            StreamEvent::Exit(c) => {
                exit = Some(c);
                break;
            }
            _ => {}
        }
    }
    assert_eq!(lines, ["line1", "line2", "line3"]);
    assert_eq!(exit, Some(Some(0)));
}

#[tokio::test]
async fn stream_cancel_on_drop() {
    let mut cmd = c::container_logs("hang", true, 10, false).unwrap();
    cmd.timeout = None;
    let s = runner().stream(&id(), cmd);
    tokio::time::sleep(Duration::from_millis(100)).await;
    drop(s); // 子プロセスがキルされスレッドが終了する（テストがハングしなければ合格）
}

//! SSH 接続先の docker・podman の実行（偽の SSH サーバー）。
#![cfg(unix)]

mod sshd;

use std::sync::Arc;
use wslc_commands as c;
use wslc_commands::ssh::{SshAuth, SshHost};
use wslc_commands::Engine;
use wslc_runner::*;

fn runner() -> Runner<StdSpawner> {
    Runner::new(StdSpawner, "/nonexistent/wslc", 4).with_pty_host(env!("CARGO_BIN_EXE_fake-wslc"))
}
fn at(host: &str, secret: Option<&str>) -> Identity {
    with(Engine::Docker, host, secret)
}
fn with(engine: Engine, host: &str, secret: Option<&str>) -> Identity {
    let auth = if secret.is_some() { SshAuth::Password } else { SshAuth::Key };
    let host = SshHost { host: host.into(), user: "me".into(), auth, ..Default::default() };
    let remote = Remote::new(host, secret.map(|s| c::SecretText::new(s.into())), engine);
    Identity { remote: Some(Arc::new(remote)), profile_dir: Some(sshd::start(env!("CARGO_BIN_EXE_fake-wslc"))), ..Default::default() }
}
async fn run(id: &Identity, cmd: WslcCommand) -> CommandResult {
    runner().run(id, cmd, CancelToken::new()).await
}

#[tokio::test]
async fn docker_runs_at_the_destination() {
    let r = run(&at("srv", None), c::container_list(true)).await;
    assert_eq!(r.outcome, Outcome::Success, "{}", r.stderr);
    assert_eq!(wslc_model::parse_list::<wslc_model::ContainerSummary>(&r.stdout).unwrap().len(), 2);
    let line = "echo \"it's\" $HOME \\ 'x'";
    let r = run(&at("srv", None), c::container_exec_line("aaaa1111", line).unwrap()).await;
    assert_eq!(r.stdout, format!("exec: {line}\n"));
}

#[tokio::test]
async fn podman_runs_at_the_destination() {
    let id = with(Engine::Podman, "podman", None);
    let r = run(&id, c::container_list(true)).await;
    assert_eq!(wslc_model::parse_list::<wslc_model::ContainerSummary>(&r.stdout).unwrap().len(), 2, "{}", r.stderr);
    let spec = serde_json::from_str(r#"{"context":"/src","secrets":[{"id":"a","type":"value","value":"v'x"}]}"#).unwrap();
    let r = run(&id, c::image_build(&spec).unwrap()).await;
    assert!(r.stdout.contains("a=v'x\n"), "{} {}", r.stdout, r.stderr);
    // docker は無い
    let r = run(&at("podman", None), c::version()).await;
    assert_eq!(r.exit_code, Some(127));
}

#[tokio::test]
async fn unsupported_and_misdirected_commands_do_not_start() {
    let r = run(&at("srv", None), c::session_list()).await;
    assert!(matches!(r.outcome, Outcome::LaunchError(_)) && r.stderr.contains("接続先では使えません"));
    let r = run(&Identity::default(), c::container_list(true).to_engine(Engine::Docker).unwrap()).await;
    assert!(matches!(r.outcome, Outcome::LaunchError(_)));
}

#[tokio::test]
async fn password_is_sent_and_failures_stop_further_attempts() {
    let ok = at("srv", Some("right"));
    assert_eq!(run(&ok, c::version()).await.outcome, Outcome::Success);
    let ng = at("srv", Some("wrong"));
    let r = run(&ng, c::version()).await;
    assert_eq!(r.outcome, Outcome::Failure(ErrorClass::Connection));
    assert!(!r.stderr.contains("wrong"));
    let r = run(&ng, c::version()).await;
    assert!(matches!(r.outcome, Outcome::LaunchError(_)) && r.stderr.contains("接続し直して"));
}

#[tokio::test]
async fn secrets_reach_docker_without_arguments() {
    let spec = serde_json::from_str(r#"{"context":"/src","secrets":[{"id":"a","type":"value","value":"hi'mi\\tsu $x"}]}"#).unwrap();
    let r = run(&at("srv", None), c::image_build(&spec).unwrap()).await;
    assert!(r.stdout.contains("a=hi'mi\\tsu $x\n"), "{} {}", r.stdout, r.stderr);
    let login = c::registry_login("reg.example", "me", zeroize::Zeroizing::new("right".into())).unwrap();
    assert_eq!(run(&at("srv", None), login).await.outcome, Outcome::Success);
}

#[tokio::test]
async fn stream_and_terminal_work() {
    let id = at("srv", Some("right"));
    let mut s = runner().stream(&id, c::container_logs("aaaa1111", true, 5, false).unwrap());
    assert_eq!(s.rx.recv().await, Some(StreamEvent::Stdout("line1".into())));
    // ストリームでも標準入力でシークレットを渡せる
    let spec = serde_json::from_str(r#"{"context":"/src","secrets":[{"id":"a","type":"value","value":"v"}]}"#).unwrap();
    let mut s = runner().stream(&id, c::image_build(&spec).unwrap());
    let mut text = String::new();
    while let Some(e) = s.rx.recv().await {
        text += &format!("{e:?}\n");
    }
    assert!(text.contains("a=v") && text.contains("Exit(Some(0))"), "{text}");
    let mut t = runner().terminal(&id, c::container_exec("aaaa1111", "/bin/sh").unwrap(), TerminalSize::new(80, 24));
    t.input.send(TerminalInput::Data(b"hi\rexit 3\r".to_vec())).await.unwrap();
    let mut text = String::new();
    let exit = loop {
        match t.rx.recv().await.unwrap() {
            TerminalEvent::Output(b) => text += &String::from_utf8_lossy(&b),
            TerminalEvent::Error(e) => panic!("{e}"),
            TerminalEvent::Exit(c) => break c,
        }
    };
    assert!(text.contains("exec: hi"), "{text}");
    assert_eq!(exit, Some(3));
}

fn failure(r: &CommandResult) -> &SshFailure {
    assert_eq!(r.outcome, Outcome::Failure(ErrorClass::Connection), "{}", r.stderr);
    match &r.ssh {
        Some(SshReport::Failed(f)) => f,
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn unknown_host_is_added_only_with_the_confirmed_fingerprint() {
    let home = sshd::start(env!("CARGO_BIN_EXE_fake-wslc"));
    let known = || std::fs::read_to_string(home.join(".ssh/known_hosts")).unwrap();
    let before = known();
    let connect = |accept: Option<String>| async {
        let mut remote = Remote::new(
            SshHost { host: "new".into(), user: "me".into(), auth: SshAuth::Password, ..Default::default() },
            Some(c::SecretText::new("right".into())),
            Engine::Docker,
        );
        remote.accept = accept;
        run(&Identity { remote: Some(Arc::new(remote)), profile_dir: Some(home.clone()), ..Default::default() }, c::version()).await
    };
    let r = connect(None).await;
    let f = failure(&r);
    assert_eq!(f.kind, SshFailKind::UnknownHost);
    let key = f.host_key.clone().unwrap();
    assert!(key.kind == "ssh-ed25519" && key.fingerprint.starts_with("SHA256:") && key.host.starts_with("127.0.0.1:"), "{key:?}");
    assert_eq!(failure(&connect(Some("SHA256:other".into())).await).kind, SshFailKind::UnknownHost);
    assert_eq!(known(), before);
    let r = connect(Some(key.fingerprint)).await;
    assert_eq!((&r.outcome, &r.ssh), (&Outcome::Success, &Some(SshReport::Connected { host: "127.0.0.1".into() })), "{}", r.stderr);
    assert_eq!(known().lines().count(), before.lines().count() + 1);
    assert_eq!(connect(None).await.outcome, Outcome::Success);
}

#[tokio::test]
async fn failures_have_a_kind_and_changed_keys_are_refused() {
    let r = run(&at("changed", Some("right")), c::version()).await;
    assert_eq!(failure(&r).kind, SshFailKind::HostKeyChanged);
    let r = run(&at("noauth", None), c::version()).await;
    assert_eq!(failure(&r).kind, SshFailKind::Auth);
    let r = run(&at("no such host", None), c::version()).await;
    assert!(matches!(r.outcome, Outcome::LaunchError(_)));
    let mut s = runner().stream(&at("noauth", None), c::container_logs("aaaa1111", true, 5, false).unwrap());
    assert!(matches!(s.rx.recv().await, Some(StreamEvent::Stderr(m)) if m.contains("認証が断られました")));
    assert_eq!(s.rx.recv().await, Some(StreamEvent::Exit(Some(255))));
}

#[tokio::test]
async fn keyboard_interactive_and_jump_hosts_work() {
    assert_eq!(run(&at("kbd", Some("right")), c::version()).await.outcome, Outcome::Success);
    assert_eq!(failure(&run(&at("kbd", Some("wrong")), c::version()).await).kind, SshFailKind::Auth);
    let r = run(&with(Engine::Podman, "jump", None), c::version()).await;
    // 踏み台を使うときは、登録したホスト名のまま
    assert_eq!((&r.outcome, &r.ssh), (&Outcome::Success, &Some(SshReport::Connected { host: "jump".into() })), "{}", r.stderr);
}

/// SSH のパケットとウィンドウより大きくても、欠けずに届く。
#[tokio::test]
async fn large_requests_and_output_are_kept() {
    let r = run(&at("srv", None), c::container_exec_line("aaaa1111", &"x".repeat(100_000)).unwrap()).await;
    assert_eq!(r.stdout.len(), 100_000 + "exec: \n".len(), "{}", r.stderr);
}

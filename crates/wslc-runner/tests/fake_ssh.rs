//! SSH 接続先の docker・podman の実行（偽の ssh）。
#![cfg(unix)]

use std::sync::Arc;
use wslc_commands as c;
use wslc_commands::ssh::{SshAuth, SshHost, SshMode};
use wslc_commands::Engine;
use wslc_runner::*;

fn runner() -> Runner<StdSpawner> {
    Runner::new(StdSpawner, "/nonexistent/wslc", 4).with_pty_host(env!("CARGO_BIN_EXE_fake-wslc")).with_ssh(env!("CARGO_BIN_EXE_fake-ssh"))
}
fn at(host: &str, secret: Option<&str>, mode: SshMode) -> Identity {
    with(Engine::Docker, host, secret, mode)
}
fn with(engine: Engine, host: &str, secret: Option<&str>, mode: SshMode) -> Identity {
    let auth = if secret.is_some() { SshAuth::Password } else { SshAuth::Key };
    let host = SshHost { host: host.into(), auth, ..Default::default() };
    let remote = Remote::new(host, secret.map(|s| c::SecretText::new(s.into())), mode, engine);
    Identity { remote: Some(Arc::new(remote)), ..Default::default() }
}
async fn run(id: &Identity, cmd: WslcCommand) -> CommandResult {
    runner().run(id, cmd, CancelToken::new()).await
}

#[tokio::test]
async fn docker_runs_at_the_destination() {
    let r = run(&at("srv", None, SshMode::Run), c::container_list(true)).await;
    assert_eq!(r.outcome, Outcome::Success, "{}", r.stderr);
    assert_eq!(wslc_model::parse_list::<wslc_model::ContainerSummary>(&r.stdout).unwrap().len(), 2);
    let line = "echo \"it's\" $HOME \\ 'x'";
    let r = run(&at("srv", None, SshMode::Run), c::container_exec_line("aaaa1111", line).unwrap()).await;
    assert_eq!(r.stdout, format!("exec: {line}\n"));
}

#[tokio::test]
async fn podman_runs_at_the_destination() {
    let id = with(Engine::Podman, "podman", None, SshMode::Run);
    let r = run(&id, c::container_list(true)).await;
    assert_eq!(wslc_model::parse_list::<wslc_model::ContainerSummary>(&r.stdout).unwrap().len(), 2, "{}", r.stderr);
    let spec = serde_json::from_str(r#"{"context":"/src","secrets":[{"id":"a","type":"value","value":"v'x"}]}"#).unwrap();
    let r = run(&id, c::image_build(&spec).unwrap()).await;
    assert!(r.stdout.contains("a=v'x\n"), "{} {}", r.stdout, r.stderr);
    // docker は無い
    let r = run(&at("podman", None, SshMode::Run), c::version()).await;
    assert_eq!(r.exit_code, Some(127));
}

#[tokio::test]
async fn unsupported_and_misdirected_commands_do_not_start() {
    let r = run(&at("srv", None, SshMode::Run), c::session_list()).await;
    assert!(matches!(r.outcome, Outcome::LaunchError(_)) && r.stderr.contains("接続先では使えません"));
    let r = run(&Identity::default(), c::container_list(true).to_engine(Engine::Docker).unwrap()).await;
    assert!(matches!(r.outcome, Outcome::LaunchError(_)));
}

#[tokio::test]
async fn password_goes_through_askpass_and_failures_stop_further_attempts() {
    let ok = at("srv", Some("right"), SshMode::Run);
    assert_eq!(run(&ok, c::version()).await.outcome, Outcome::Success);
    let ng = at("srv", Some("wrong"), SshMode::Run);
    let r = run(&ng, c::version()).await;
    assert_eq!(r.outcome, Outcome::Failure(ErrorClass::Connection));
    assert!(!r.stderr.contains("wrong"));
    let r = run(&ng, c::version()).await;
    assert!(matches!(r.outcome, Outcome::LaunchError(_)) && r.stderr.contains("接続し直して"));
}

#[tokio::test]
async fn secrets_reach_docker_without_arguments() {
    let spec = serde_json::from_str(r#"{"context":"/src","secrets":[{"id":"a","type":"value","value":"hi'mi\\tsu $x"}]}"#).unwrap();
    let r = run(&at("srv", None, SshMode::Run), c::image_build(&spec).unwrap()).await;
    assert!(r.stdout.contains("a=hi'mi\\tsu $x\n"), "{} {}", r.stdout, r.stderr);
    let login = c::registry_login("reg.example", "me", zeroize::Zeroizing::new("right".into())).unwrap();
    assert_eq!(run(&at("srv", None, SshMode::Run), login).await.outcome, Outcome::Success);
}

#[tokio::test]
async fn stream_and_terminal_work() {
    let id = at("srv", Some("right"), SshMode::Run);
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

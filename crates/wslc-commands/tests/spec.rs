//! `docs/COMMANDS.md` 3 章の表と、実際に組み立てる引数の照合。
//! 失敗したら、表示された正しい行で文書を直す（引数の変更が意図したものかを先に確かめる）。

use std::collections::BTreeSet;
use wslc_commands as c;
use wslc_commands::{ContainerAction as A, Engine, WslcCommand};
use zeroize::Zeroizing;

const DOC: &str = include_str!("../../../docs/COMMANDS.md");

/// 見本の入力で組み立てたコマンドと、違いの説明が要るか。
fn samples() -> Vec<(&'static str, WslcCommand)> {
    let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
    let act = |a, force| c::container_action(a, &s(&["ID"]), force, false, 10).unwrap();
    let run = c::RunSpec {
        image: "IMAGE".into(),
        name: Some("NAME".into()),
        ports: s(&["8080:80"]),
        volumes: s(&["VOL:/data"]),
        env: s(&["K=V"]),
        restart: Some("always".into()),
        rm: true,
        gpus: true,
        cpus: Some("1.5".into()),
        memory: Some("512m".into()),
        command: s(&["CMD"]),
        ..Default::default()
    };
    let build: c::BuildSpec = serde_json::from_str(
        r#"{"context":"/DIR","dockerfile":"Dockerfile","tags":["TAG"],"build_args":["K=V"],"target":"STAGE","no_cache":true,"pull":true,
            "secrets":[{"id":"ID","type":"value","value":"x"}]}"#,
    )
    .unwrap();
    vec![
        ("container_list", c::container_list(true)),
        ("container_stats", c::container_stats(&[]).unwrap()),
        ("container_inspect", c::container_inspect("ID").unwrap()),
        ("container_action", act(A::Start, false)),
        ("container_action", act(A::Stop, false)),
        ("container_action", act(A::Restart, false)),
        ("container_action", act(A::Kill, false)),
        ("container_action", act(A::Remove, true)),
        ("container_prune", c::container_prune()),
        ("container_logs", c::container_logs("ID", true, 1000, true).unwrap()),
        ("container_exec", c::container_exec("ID", "/bin/sh").unwrap()),
        ("container_exec_line", c::container_exec_line("ID", "LINE").unwrap()),
        ("container_sockets", c::container_sockets("ID").unwrap()),
        ("container_export", c::container_export("ID", "/FILE").unwrap()),
        ("container_cp", c::container_cp("SRC", "DST").unwrap()),
        ("container_run", c::container_run(&run, false).unwrap()),
        ("container_run", c::container_run(&c::RunSpec { image: "IMAGE".into(), ..Default::default() }, true).unwrap()),
        ("image_list", c::image_list()),
        ("image_inspect", c::image_inspect("IMAGE").unwrap()),
        ("image_pull", c::image_pull("IMAGE").unwrap()),
        ("image_push", c::image_push("IMAGE").unwrap()),
        ("image_tag", c::image_tag("SRC", "DST").unwrap()),
        ("image_remove", c::image_remove(&s(&["IMAGE"]), false).unwrap()),
        ("image_prune", c::image_prune(false)),
        ("image_save", c::image_save(&s(&["IMAGE"]), "/FILE").unwrap()),
        ("image_load", c::image_load("/FILE").unwrap()),
        ("image_import", c::image_import("/FILE", Some("IMAGE")).unwrap()),
        ("image_build", c::image_build(&build).unwrap()),
        ("volume_list", c::volume_list()),
        ("volume_inspect", c::volume_inspect("VOL").unwrap()),
        ("volume_create", c::volume_create("VOL").unwrap()),
        ("volume_remove", c::volume_remove(&s(&["VOL"])).unwrap()),
        ("volume_prune", c::volume_prune(false)),
        ("volume_export", c::volume_export("VOL", "/DIR/FILE", "HELPER").unwrap()),
        ("volume_import", c::volume_import("VOL", "/DIR/FILE", "HELPER").unwrap()),
        ("volume_backup", c::volume_backup("VOL", "/DIR", "STAMP", 3, "HELPER").unwrap().0),
        ("secret_write", c::secret_write("NAME", &c::SecretText::new("x".into()), "HELPER").unwrap()),
        ("network_list", c::network_list()),
        ("network_inspect", c::network_inspect("NET").unwrap()),
        ("network_create", c::network_create("NET").unwrap()),
        ("network_remove", c::network_remove(&s(&["NET"])).unwrap()),
        ("network_prune", c::network_prune()),
        ("network_connect", c::network_connect("NET", "ID", true).unwrap()),
        ("network_connect", c::network_connect("NET", "ID", false).unwrap()),
        ("registry_login", c::registry_login("SERVER", "USER", Zeroizing::new("x".into())).unwrap()),
        ("registry_logout", c::registry_logout("SERVER").unwrap()),
        ("system_info", c::system_info()),
        ("version", c::version()),
        ("system_events", c::system_events()),
        ("session_list", c::session_list()),
        ("session_terminate", c::session_terminate("NAME").unwrap()),
        ("settings_reset", c::settings_reset()),
    ]
}

fn show(cmd: &WslcCommand) -> String {
    let args = cmd.args.iter().map(|a| a.to_str().unwrap()).map(|a| match a {
        a if a.contains("; ") => "<スクリプト>",
        a if a.starts_with("{\"") => "<項目>",
        a => a,
    });
    std::iter::once(cmd.engine.name()).chain(args).collect::<Vec<_>>().join(" ")
}

#[test]
fn command_table_matches_the_code() {
    let want: Vec<String> = samples()
        .iter()
        .map(|(name, cmd)| {
            let to = |e| cmd.to_engine(e).map_or("—".to_string(), |d| format!("`{}`", show(&d)));
            format!("| `{name}` | `{}` | {} | {} |", show(cmd), to(Engine::Docker), to(Engine::Podman))
        })
        .collect();
    let table = DOC.split("<!-- spec:commands -->").nth(1).and_then(|t| t.split("<!-- /spec:commands -->").next()).expect("表の目印");
    let have: Vec<&str> = table.lines().filter(|l| l.starts_with("| `")).collect();
    // 最後の列（違いの説明）は人が書く
    let same = have.len() == want.len() && have.iter().zip(&want).all(|(h, w)| h.starts_with(w.as_str()));
    assert!(same, "docs/COMMANDS.md 3 章の表がコードと違います。正しい行（最後の列は説明）:\n{}", want.join("\n"));
}

/// 引数を組み立てる関数を足したら、見本（と文書の表）にも足す。
#[test]
fn every_builder_is_in_the_table() {
    let src = include_str!("../src/lib.rs");
    let builders: BTreeSet<&str> = src
        .split("\npub fn ")
        .skip(1)
        .filter_map(|f| {
            let head = &f[..f.find(" {\n")?];
            head.split_once("->").filter(|(_, ret)| ret.contains("WslcCommand"))?;
            head.split('(').next()
        })
        .collect();
    let listed: BTreeSet<&str> = samples().iter().map(|(n, _)| *n).collect();
    assert_eq!(builders, listed);
}

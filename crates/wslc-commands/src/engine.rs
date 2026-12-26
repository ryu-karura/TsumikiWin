//! `wslc` の引数 → SSH 接続先の `docker`・`podman` の引数。違いの一覧は `docs/COMMANDS.md`（3・4 章）。
//!
//! 引数ビルダーは `wslc` の形だけを作り、違うところをここで直す。直すのは、ビルダーが決まった位置に置く
//! オプションだけ（利用者の入力と同じ文字列を取り違えないため、全体を探して置き換えない）。

use crate::{CommandError, Engine, WslcCommand};
use std::ffi::OsString;

/// docker の版によらず 1 行 1 件の JSON を出す指定（`--format json` は 23.0 以降）。
const JSON: &str = "{{json .}}";

const CONTAINER: &[&str] = &["ID", "Names", "Image", "Command", "CreatedAt", "RunningFor", "State", "Status", "Ports", "Networks"];
const STATS: &[&str] = &["ID", "Name", "CPUPerc", "MemUsage", "MemPerc", "NetIO", "BlockIO", "PIDs"];
const IMAGE: &[&str] = &["ID", "Repository", "Tag", "Digest", "Size", "CreatedAt", "CreatedSince", "Containers"];
const NETWORK: &[&str] = &["ID", "Name", "Driver"];

impl WslcCommand {
    /// SSH 接続先で実行する形にする。すでにその形ならそのまま。
    pub fn to_engine(&self, engine: Engine) -> Result<WslcCommand, CommandError> {
        if self.engine == engine {
            return Ok(self.clone());
        }
        let args = match (self.engine, engine) {
            (Engine::Wslc, Engine::Docker) => docker(&self.args)?,
            (Engine::Wslc, Engine::Podman) => podman(docker(&self.args)?)?,
            _ => return Err(CommandError::Unsupported(format!("{} → {}", self.engine.name(), engine.name()))),
        };
        Ok(WslcCommand { engine, args, ..self.clone() })
    }
}

fn texts(args: &[OsString]) -> Vec<&str> {
    args.iter().map(|a| a.to_str().unwrap_or("")).collect()
}

fn docker(args: &[OsString]) -> Result<Vec<OsString>, CommandError> {
    let text = texts(args);
    let mut out = args.to_vec();
    match text.as_slice() {
        ["container", "stats", "--format", "json", ..] => {
            out[3] = JSON.into();
            out.insert(2, "--no-stream".into());
        }
        [_, "list", "--format", "json", ..] | ["system", "info" | "events", "--format", "json", ..] => out[3] = JSON.into(),
        ["version", "--format", "json"] => out[2] = JSON.into(),
        // 指定しなければ JSON の配列を出す
        [_, "inspect", "--format", "json", ..] => drop(out.drain(2..4)),
        // `--time` と `--timeout` は版によって違うが、`-t` はどの版にもある
        ["container", "stop", "--time", ..] | ["container", "restart", "--timeout", ..] => out[2] = "-t".into(),
        ["registry", "login" | "logout", ..] => drop(out.remove(0)),
        ["system", "session", ..] | ["settings", ..] => return Err(CommandError::Unsupported(text[..2].join(" "))),
        ["container" | "image" | "volume" | "network", ..] => {}
        _ => return Err(CommandError::Unsupported(text.first().unwrap_or(&"").to_string())),
    }
    Ok(out)
}

/// `{"ID":{{json .ID}},…}`。podman の `{{json .}}` は、項目の名前と形が docker と違う。
fn template(fields: &[&str]) -> OsString {
    let items: Vec<String> = fields.iter().map(|f| format!("\"{f}\":{{{{json .{f}}}}}")).collect();
    format!("{{{}}}", items.join(",")).into()
}

/// `docker` の引数を `podman` の引数にする。
fn podman(args: Vec<OsString>) -> Result<Vec<OsString>, CommandError> {
    let text = texts(&args);
    let mut out = args.clone();
    match text.as_slice() {
        ["container", "list", ..] => out[3] = template(CONTAINER),
        ["container", "stats", ..] => out[4] = template(STATS),
        ["image", "list", ..] => out[3] = template(IMAGE),
        ["network", "list", ..] => {
            out[1] = "ls".into();
            out[3] = template(NETWORK);
        }
        ["container" | "image", "remove", ..] => out[1] = "rm".into(),
        ["container", "run" | "create", ..] => {
            // `container_run` は、GPU の指定を利用者の入力より後ろ・イメージより前に、値と分けて置く
            if let Some(i) = gpus(&text) {
                out[i] = "--device".into();
                out[i + 1] = "nvidia.com/gpu=all".into();
            }
            // root 以外の既定（pasta・slirp4netns）では、後からネットワークに接続できない
            out.splice(2..2, ["--network".into(), "bridge".into()]);
        }
        // `--all` が無くても名前付きのボリュームを消すため、名前なしだけの片付けはできない
        ["volume", "prune", "--force", "--all"] => drop(out.pop()),
        ["volume", "prune", ..] => return Err(CommandError::Unsupported("volume prune（podman は名前付きのボリュームも消すため）".into())),
        _ => {}
    }
    Ok(out)
}

/// `container run` のオプションの並びにある `--gpus` の位置。値を取るオプションの値と、イメージより後ろは見ない。
fn gpus(text: &[&str]) -> Option<usize> {
    let mut i = 2;
    while i < text.len() && text[i].starts_with('-') {
        match text[i] {
            "--gpus" => return Some(i),
            "--detach" | "--rm" | "--interactive" => i += 1,
            _ => i += 2,
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate as c;

    fn podman_args(cmd: WslcCommand) -> Vec<String> {
        cmd.to_engine(Engine::Podman).unwrap().args.into_iter().map(|a| a.into_string().unwrap()).collect()
    }

    #[test]
    fn podman_lists_name_every_field() {
        let a = podman_args(c::network_list());
        assert_eq!(a, ["network", "ls", "--format", r#"{"ID":{{json .ID}},"Name":{{json .Name}},"Driver":{{json .Driver}}}"#]);
    }

    #[test]
    fn only_the_gpu_option_is_replaced() {
        let mut spec = c::RunSpec { image: "img".into(), env: vec!["A=--gpus".into()], ..Default::default() };
        spec.command = vec!["--gpus".into(), "x".into()];
        let a = podman_args(c::container_run(&spec, false).unwrap());
        assert_eq!(a, ["container", "run", "--network", "bridge", "--detach", "--env", "A=--gpus", "img", "--gpus", "x"]);
        spec.gpus = true;
        let a = podman_args(c::container_run(&spec, false).unwrap());
        assert_eq!(a.iter().filter(|x| *x == "nvidia.com/gpu=all").count(), 1);
        assert_eq!(&a[a.len() - 3..], ["img", "--gpus", "x"]);
    }

    #[test]
    fn podman_volume_prune_never_widens() {
        assert!(c::volume_prune(false).to_engine(Engine::Podman).is_err());
        assert_eq!(podman_args(c::volume_prune(true)), ["volume", "prune", "--force"]);
    }

    #[test]
    fn engines_are_not_mixed() {
        assert!(c::version().to_engine(Engine::Docker).unwrap().to_engine(Engine::Podman).is_err());
    }
}

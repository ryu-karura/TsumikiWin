//! `wslc` の引数 → `docker` の引数。違いの一覧は `docs/COMMANDS.md`（3・4 章）。
//!
//! 引数ビルダーは `wslc` の形だけを作り、違うところをここで直す。直すのは、ビルダーが決まった位置に置く
//! オプションだけ（利用者の入力と同じ文字列を取り違えないため、全体を探して置き換えない）。

use crate::{CommandError, Engine, WslcCommand};
use std::ffi::OsString;

/// docker の版によらず 1 行 1 件の JSON を出す指定（`--format json` は 23.0 以降）。
const JSON: &str = "{{json .}}";

impl WslcCommand {
    /// SSH 接続先で実行する `docker` の形にする。すでに `docker` ならそのまま。
    pub fn to_docker(&self) -> Result<WslcCommand, CommandError> {
        if self.engine == Engine::Docker {
            return Ok(self.clone());
        }
        let args = convert(&self.args)?;
        Ok(WslcCommand { engine: Engine::Docker, args, ..self.clone() })
    }
}

fn convert(args: &[OsString]) -> Result<Vec<OsString>, CommandError> {
    let text: Vec<&str> = args.iter().map(|a| a.to_str().unwrap_or("")).collect();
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

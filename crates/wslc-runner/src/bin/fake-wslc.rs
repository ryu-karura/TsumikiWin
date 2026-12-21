//! 結合テスト用の偽 wslc（設計書 14 章）。引数の内容だけで挙動を決める（環境変数に依存しない）。
//!
//! - ID が `bad` で始まる対象は失敗（stderr に理由、終了コード 1）。それ以外は ID を stdout に出す
//! - `hang` を含む引数があれば無期限に待つ
//! - `utf16` を含む引数があれば UTF-16LE（BOM 付き）で出力する
//! - `big` を含む引数があれば大量の出力を続ける

use std::io::{Read, Write};

fn out(args: &[String], s: &str) {
    let mut o = std::io::stdout().lock();
    if args.iter().any(|a| a == "utf16") {
        let mut v = vec![0xFF, 0xFE];
        v.extend(s.encode_utf16().flat_map(|u| u.to_le_bytes()));
        let _ = o.write_all(&v);
    } else {
        let _ = o.write_all(s.as_bytes());
    }
    let _ = o.flush();
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let a: Vec<&str> = args.iter().map(String::as_str).collect();
    if a.contains(&"hang") {
        std::thread::sleep(std::time::Duration::from_secs(600));
    }
    if a.contains(&"big") {
        let line = "x".repeat(1023) + "\n";
        let mut o = std::io::stdout().lock();
        loop {
            if o.write_all(line.as_bytes()).is_err() {
                return;
            }
        }
    }
    match a.as_slice() {
        ["version", ..] => out(&args, "{\"Client\":{\"Version\":\"3.0.5.0\"}}\n"),
        ["system", "info", ..] => {
            // 環境変数 FAKE_WSLC_FAIL_INFO があるときだけ失敗（エラー分類のテスト用）。通常は実機 3.0.5.0 の形式を返す。
            if std::env::var_os("FAKE_WSLC_FAIL_INFO").is_some() {
                eprintln!("Error code: E_ACCESSDENIED");
                std::process::exit(1);
            }
            out(
                &args,
                "{\"Client\":{\"SettingsFile\":\"C:\\\\Users\\\\dev\\\\AppData\\\\Local\\\\wslc\\\\settings.yaml\",\"Version\":\"3.0.5.0\"},\"Server\":{\"SessionManagerVersion\":\"3.0.5\",\"Sessions\":[{\"CreatorPid\":1,\"ID\":1,\"Name\":\"wslc-cli-dev\"}]}}\n",
            )
        }
        ["container", "stats", ..] => out(
            &args,
            "{\"BlockIO\":\"1.52MB / 0B\",\"CPUPerc\":\"3.25%\",\"ID\":\"aaaa1111\",\"MemPerc\":\"0.02%\",\"MemUsage\":\"2.492MiB / 14.02GiB\",\"Name\":\"web\",\"NetIO\":\"682B / 0B\",\"PIDs\":3}\n",
        ),
        ["container", "list", ..] => out(
            &args,
            concat!(
                "{\"ID\":\"aaaa1111\",\"Names\":\"web\",\"Image\":\"nginx\",\"State\":\"running\",\"Ports\":\"0.0.0.0:8080->80/tcp\"}\n",
                "{\"ID\":\"bbbb2222\",\"Names\":\"db\",\"Image\":\"postgres\",\"State\":\"exited\"}\n"
            ),
        ),
        ["image", "list", ..] => out(
            &args,
            "{\"ID\":\"sha256:1\",\"Repository\":\"nginx\",\"Tag\":\"latest\",\"Containers\":\"1\"}\n{\"ID\":\"sha256:2\",\"Repository\":\"<none>\",\"Tag\":\"<none>\",\"Containers\":\"0\"}\n",
        ),
        ["volume", "list", ..] => out(&args, "{\"Name\":\"data\",\"Driver\":\"local\"}\n"),
        ["network", "list", ..] => out(&args, "{\"Name\":\"bridge\",\"Driver\":\"bridge\"}\n"),
        ["container", "inspect", .., id] => out(&args, &format!("[{{\"Id\":\"{id}\",\"Name\":\"/web\",\"Config\":{{\"Image\":\"nginx\",\"Env\":[\"A=1\"]}},\"HostConfig\":{{\"PortBindings\":{{\"80/tcp\":[{{\"HostPort\":\"8080\"}}]}}}},\"Mounts\":[]}}]\n")),
        ["container", "logs", ..] => out(&args, "line1\nline2\nline3\n"),
        ["image", "pull", .., img] => out(&args, &format!("pulling {img}\ndone\n")),
        ["registry", "login", ..] => {
            let mut s = String::new();
            let _ = std::io::stdin().read_to_string(&mut s);
            if s == "right" {
                out(&args, "Login Succeeded\n");
            } else {
                eprintln!("unauthorized");
                std::process::exit(1);
            }
        }
        ["container", "run", ..] => out(&args, "cccc3333\n"),
        // start / stop / restart / kill / remove、image remove、volume/network remove：対象ごとに成否
        [_, _, rest @ ..] => {
            let ids: Vec<&&str> = rest.iter().filter(|x| !x.starts_with('-') && x.parse::<u32>().is_err()).collect();
            let mut failed = false;
            for id in ids {
                if id.starts_with("bad") {
                    eprintln!("Error: {id} not found");
                    failed = true;
                } else {
                    out(&args, &format!("{id}\n"));
                }
            }
            if failed {
                std::process::exit(1);
            }
        }
        _ => {
            eprintln!("unknown command");
            std::process::exit(1);
        }
    }
}

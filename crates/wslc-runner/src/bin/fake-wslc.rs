//! 結合テスト用の偽 wslc（設計書 14 章）。引数の内容だけで挙動を決める（環境変数に依存しない）。
//!
//! - ID が `bad` で始まる対象は失敗（stderr に理由、終了コード 1）。それ以外は ID を stdout に出す
//! - `hang` を含む引数があれば無期限に待つ
//! - `utf16` を含む引数があれば UTF-16LE（BOM 付き）で出力する
//! - コンテナは実行中の `web` と停止中の `db`（`on-failure:3` で 3 回再起動して中止した状態）。状態は持たない（操作しても変わらない）
//! - `container exec <ID> /bin/sh -c <行>` は行をそのまま出力する。行が `exit <n>` ならその終了コードで終わる。`now` なら毎回違う値を出す
//! - `container exec <ID> cat /proc/net/tcp …` は、80 番の待ち受けだけの一覧
//! - `container exec --interactive --tty <ID> <シェル>` は対話端末。打った行を `exec: <行>` と返す。`err <文字>` は標準エラーにも出す。`exit <n>` で終わり、`size` は端末の大きさを出す（Windows のみ）
//! - 最初の引数が `pty-host`・`ssh-client` なら、対話端末・SSH の補助プロセスとして動く（`wslc_runner::run_host_if_requested`）
//! - シークレットは `db_password` があり、`web` と `db` が使う。書き込みは標準入力の長さが合うときだけ成功する
//! - `image build` は、受け取ったシークレットを `id=値`（ファイルは `id=パス`）の形で出力する（伏せ字のテスト用）。変数が無ければ失敗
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

/// 停止中の `db`（ID `bbbb2222`）と、それ以外（実行中の `web`）。互いのポートを環境変数で指すが、つながってはいない。公開ポートの場所は実機 3.1.0.0 と同じ。
fn inspect(id: &str) -> String {
    if id == "bbbb2222" || id == "db" {
        format!(
            concat!(
                "[{{\"Id\":\"{}\",\"Name\":\"/db\",\"RestartCount\":3,\"State\":{{\"Running\":false,\"ExitCode\":1,\"StartedAt\":\"2026-01-01T00:00:00Z\"}},",
                "\"Config\":{{\"Image\":\"postgres\",\"Env\":[\"PATH=/usr/bin\",\"HOOK=http://web:80/hook\"],\"ExposedPorts\":{{\"5432/tcp\":{{}}}}}},",
                "\"HostConfig\":{{\"RestartPolicy\":{{\"Name\":\"on-failure\",\"MaximumRetryCount\":3}},\"Memory\":536870912}},",
                "\"Mounts\":[{{\"Type\":\"volume\",\"Name\":\"data\",\"Destination\":\"/var/lib/postgresql/data\",\"RW\":true}},{{\"Type\":\"volume\",\"Name\":\"tsw-secret-db_password\",\"Destination\":\"/run/secrets/db_password\",\"RW\":false}}],",
                "\"NetworkSettings\":{{\"Networks\":{{\"backend\":{{}}}}}}}}]\n"
            ),
            id
        )
    } else {
        format!(
            concat!(
                "[{{\"Id\":\"{}\",\"Name\":\"/web\",\"State\":{{\"Running\":true}},",
                "\"Config\":{{\"Image\":\"nginx\",\"Env\":[\"A=1\",\"DATABASE_URL=postgres://app:himitsu@db:5432/app\"]}},",
                "\"HostConfig\":{{}},\"Ports\":{{\"80/tcp\":[{{\"HostIp\":\"0.0.0.0\",\"HostPort\":\"8080\"}}]}},",
                "\"Mounts\":[{{\"Type\":\"bind\",\"Source\":\"C:\\\\work\\\\site\",\"Destination\":\"/usr/share/nginx/html\",\"RW\":false}},{{\"Type\":\"volume\",\"Name\":\"tsw-secret-db_password\",\"Destination\":\"/run/secrets/db_password\",\"RW\":false}}],",
                "\"NetworkSettings\":{{\"Networks\":{{\"backend\":{{\"IPAddress\":\"172.18.0.3\"}},\"bridge\":{{}}}}}}}}]\n"
            ),
            id
        )
    }
}

/// 対話端末のシェルのまね。入力が閉じたら終わる。
fn shell(name: &str) {
    let put = |s: &str| {
        let mut o = std::io::stdout().lock();
        let _ = o.write_all(s.as_bytes()).and_then(|_| o.flush());
    };
    put(&format!("fake {name}\r\n# "));
    let mut line = Vec::new();
    let mut byte = [0u8; 1];
    let mut stdin = std::io::stdin().lock();
    while matches!(stdin.read(&mut byte), Ok(1)) {
        match byte[0] {
            b'\r' | b'\n' if line.is_empty() => {}
            b'\r' | b'\n' => {
                let l = String::from_utf8_lossy(&std::mem::take(&mut line)).into_owned();
                if let Some(code) = l.strip_prefix("exit ").and_then(|n| n.parse().ok()) {
                    std::process::exit(code);
                }
                put(&format!("\r\nexec: {l}\r\n"));
                if cfg!(windows) && l == "size" {
                    let _ = std::process::Command::new("cmd").args(["/c", "mode", "con"]).stdin(std::process::Stdio::null()).status();
                }
                if let Some(m) = l.strip_prefix("err ") {
                    eprint!("stderr: {m}\r\n");
                }
                put("# ");
            }
            // 端末からの応答（ESC で始まる）は表示しない
            b if b >= 0x20 => {
                line.push(b);
                if cfg!(not(windows)) {
                    let _ = std::io::stdout().write_all(&byte).and_then(|_| std::io::stdout().flush());
                }
            }
            _ => {}
        }
    }
}

fn main() {
    wslc_runner::run_host_if_requested();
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
        // SSH 接続先の `docker`（テスト用の SSH サーバーが呼ぶ）
        ["version", "--format", "{{json .}}"] => out(&args, "{\"Client\":{\"Version\":\"29.0.0\"},\"Server\":{\"Version\":\"29.0.0\"}}\n"),
        ["version", ..] => out(&args, "{\"Client\":{\"Version\":\"3.0.5.0\"}}\n"),
        // SSH 接続先の `podman`
        ["system", "info", ..] if std::env::args().next().is_some_and(|n| n.ends_with("podman")) => {
            let v = std::env::var("FAKE_PODMAN_VERSION").unwrap_or("4.9.3".into());
            out(&args, &format!("{{\"host\":{{\"security\":{{\"rootless\":true}}}},\"version\":{{\"Version\":\"{v}\"}}}}\n"));
        }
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
                "{\"ID\":\"aaaa1111\",\"Names\":\"web\",\"Image\":\"nginx\",\"State\":\"running\",\"Ports\":\"0.0.0.0:8080->80/tcp, 0.0.0.0:2525->25/tcp\"}\n",
                "{\"ID\":\"bbbb2222\",\"Names\":\"db\",\"Image\":\"postgres\",\"State\":\"exited\"}\n"
            ),
        ),
        ["image", "list", ..] => out(
            &args,
            "{\"ID\":\"sha256:1\",\"Repository\":\"nginx\",\"Tag\":\"latest\",\"Containers\":\"1\"}\n{\"ID\":\"sha256:2\",\"Repository\":\"<none>\",\"Tag\":\"<none>\",\"Containers\":\"0\"}\n",
        ),
        ["volume", "list", ..] => out(&args, "{\"Name\":\"data\",\"Driver\":\"local\"}\n{\"Name\":\"tsw-secret-db_password\",\"Driver\":\"local\"}\n"),
        ["network", "list" | "ls", ..] => out(&args, "{\"Name\":\"bridge\",\"Driver\":\"bridge\"}\n{\"Name\":\"backend\",\"Driver\":\"bridge\"}\n"),
        ["container", "inspect", .., id] => out(&args, &inspect(id)),
        // 存在しないイメージ（missing で始まる）は、実物と同じく空の配列と終了コード 1
        ["image", "inspect", .., img] if img.starts_with("missing") => {
            out(&args, "[]\n");
            std::process::exit(1);
        }
        ["image", "inspect", .., img] => out(&args, &format!("[{{\"Id\":\"{img}\",\"Config\":{{\"Env\":[\"PATH=/usr/bin\"]}}}}]\n")),
        ["container", "create" | "run", ..] if a.contains(&"bad-image") => {
            eprintln!("Error: cannot create container");
            std::process::exit(1);
        }
        ["container", "create", ..] => out(&args, "cccc3333\n"),
        ["container", "logs", ..] => out(&args, "line1\nline2\nline3\n"),
        ["image", "pull", .., img] => out(&args, &format!("pulling {img}\ndone\n")),
        ["image", "build", .., dir] => {
            let mut o = format!("#1 building {dir}\n");
            for w in a.windows(2).filter(|w| w[0] == "--secret") {
                let field = |k: &str| w[1].split(',').find_map(|f| f.trim_matches('"').strip_prefix(k));
                let id = field("id=").unwrap_or_default();
                let value = match field("env=") {
                    Some(name) => std::env::var(name).unwrap_or_else(|_| {
                        eprintln!("environment variable '{name}' is not set");
                        std::process::exit(1);
                    }),
                    None => field("src=").unwrap_or_default().to_string(),
                };
                o += &format!("#2 0.1 {id}={value}\n");
            }
            out(&args, &(o + "#3 DONE\n"));
        }
        ["registry", "login", ..] | ["login", ..] => {
            let mut s = String::new();
            let _ = std::io::stdin().read_to_string(&mut s);
            if s == "right" {
                out(&args, "Login Succeeded\n");
            } else {
                eprintln!("unauthorized");
                std::process::exit(1);
            }
        }
        ["container", "exec", "--interactive", "--tty", _, sh] => shell(sh),
        // 80 番の待ち受けだけ
        ["container", "exec", _, "cat", "/proc/net/tcp", ..] => {
            out(&args, "  sl  local_address rem_address   st\n   0: 00000000:0050 00000000:0000 0A\n")
        }
        ["container", "exec", _, "/bin/sh", "-c", line] => {
            if *line == "now" {
                let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap();
                out(&args, &format!("{}\n", t.as_nanos()));
                return;
            }
            out(&args, &format!("exec: {line}\n"));
            if let Some(code) = line.strip_prefix("exit ").and_then(|n| n.parse().ok()) {
                std::process::exit(code);
            }
        }
        ["container", "run", ..] if a.iter().any(|v| v.ends_with(":/tsw-secret")) => {
            let mut s = String::new();
            let _ = std::io::stdin().read_to_string(&mut s);
            if !s.split_once('\n').is_some_and(|(n, v)| n.parse() == Ok(v.len())) {
                eprintln!("the secret was not fully received");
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

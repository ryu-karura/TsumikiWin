//! `container inspect` の結果から、作り直し用の実行設定を組み立てる。
//! inspect の項目のうち wslc で確認できていないものは、無ければ空にして利用者の確認に任せる。

use serde_json::Value;
use wslc_commands::RunSpec;

pub(crate) fn strings(v: &Value) -> Vec<String> {
    v.as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default()
}

fn ports(v: &Value) -> Vec<String> {
    let mut out = Vec::new();
    for (container, hosts) in v.as_object().into_iter().flatten() {
        for h in hosts.as_array().into_iter().flatten() {
            let port = h["HostPort"].as_str().unwrap_or("");
            if port.is_empty() {
                continue;
            }
            let ip = match h["HostIp"].as_str().unwrap_or("") {
                "" | "0.0.0.0" | "::" => String::new(),
                "::1" => "127.0.0.1:".to_string(),
                // 特定の IPv6 は指定できない。IP を外すとすべてのアドレスに公開されるため、公開しない
                v6 if v6.contains(':') => continue,
                v4 => format!("{v4}:"),
            };
            let p = format!("{ip}{port}:{container}");
            if !out.contains(&p) {
                out.push(p);
            }
        }
    }
    out
}

/// 公開ポートのある場所。`wslc` は最上位の `Ports`、`docker`・`podman` は `HostConfig`。
fn published(v: &Value) -> [&Value; 3] {
    [&v["HostConfig"]["PortBindings"], &v["NetworkSettings"]["Ports"], &v["Ports"]]
}

/// 作り直しで指定できない公開ポート（特定の IPv6 での待ち受け）があるか。
pub(crate) fn has_unsupported_publish(v: &Value) -> bool {
    published(v)
        .into_iter()
        .filter_map(Value::as_object)
        .flat_map(|o| o.values())
        .flat_map(|hosts| hosts.as_array().into_iter().flatten())
        .any(|h| h["HostIp"].as_str().is_some_and(|ip| ip.contains(':') && ip != "::" && ip != "::1"))
}

fn mounts(v: &Value) -> Vec<String> {
    v.as_array()
        .into_iter()
        .flatten()
        .filter_map(|m| {
            let from = match m["Type"].as_str() {
                Some("volume") => m["Name"].as_str(),
                _ => m["Source"].as_str(),
            }?;
            let to = m["Destination"].as_str()?;
            let ro = if m["RW"] == false { ":ro" } else { "" };
            Some(format!("{from}:{to}{ro}"))
        })
        .collect()
}

/// マウントのオプションから、podman が足すものを外す（`rbind` があるのは podman の `inspect` だけ）。
fn plain_bind(b: &str) -> String {
    match b.rsplit_once(':') {
        Some((head, opts)) if opts.split(',').any(|o| o == "rbind") => {
            let kept: Vec<&str> = opts.split(',').filter(|o| !matches!(*o, "rw" | "rprivate" | "nosuid" | "nodev" | "rbind")).collect();
            if kept.is_empty() {
                head.to_string()
            } else {
                format!("{head}:{}", kept.join(","))
            }
        }
        _ => b.to_string(),
    }
}

/// podman が足した環境変数か。利用者が `podman run` で指定したもの（`CreateCommand` にある）は違う。
fn added_by_podman(config: &Value, env: &str) -> bool {
    let Some(command) = config["CreateCommand"].as_array() else { return false };
    let name = env.split('=').next().unwrap_or("");
    let args: Vec<&str> = command.iter().filter_map(Value::as_str).collect();
    let given = args.iter().enumerate().any(|(i, a)| {
        let value = match a.strip_prefix("--env=") {
            Some(v) => v,
            None if i > 0 && matches!(args[i - 1], "--env" | "-e") => a,
            None => return false,
        };
        value.split('=').next() == Some(name)
    });
    matches!(name, "container" | "HOME" | "HOSTNAME" | "TERM") && !given
}

/// `(実行設定, 画面に出す注意)`。
pub fn from_inspect(v: &Value) -> (RunSpec, Vec<String>) {
    let config = &v["Config"];
    let host = &v["HostConfig"];
    let text = |v: &Value| v.as_str().filter(|s| !s.is_empty()).map(String::from);

    let mut volumes: Vec<String> = strings(&host["Binds"]).iter().map(|b| plain_bind(b)).collect();
    for m in mounts(&v["Mounts"]) {
        // Binds に同じマウント先があれば、指定した形のままの Binds を使う
        let dest = |s: &str| crate::map::split_volume(s).1;
        if !volumes.iter().any(|b| dest(b) == dest(&m)) {
            volumes.push(m);
        }
    }
    let spec = RunSpec {
        image: text(&config["Image"]).or_else(|| text(&v["Image"])).unwrap_or_default(),
        name: v["Name"].as_str().map(|n| n.trim_start_matches('/').to_string()).filter(|n| !n.is_empty()),
        ports: published(v).into_iter().map(ports).find(|p| !p.is_empty()).unwrap_or_default(),
        volumes,
        env: strings(&config["Env"]).into_iter().filter(|e| !added_by_podman(config, e)).collect(),
        restart: crate::restarts::policy(v),
        pull: None,
        rm: host["AutoRemove"] == true,
        gpus: false,
        cpus: host["NanoCpus"].as_u64().filter(|n| *n > 0).map(|n| (n as f64 / 1e9).to_string()),
        memory: host["Memory"].as_u64().filter(|n| *n > 0).map(|n| n.to_string()),
        command: strings(&config["Cmd"]),
    };

    let mut notes =
        vec!["読み取れない設定（GPU、ラベル、追加のネットワーク接続など）は引き継がれません。内容を確認してください".to_string()];
    if has_unsupported_publish(v) {
        notes.push("特定の IPv6 アドレスで待ち受けるポートは指定できないため、公開しません".into());
    }
    // 新しいコンテナがつながる既定のネットワーク
    let default_network = if config["CreateCommand"].is_array() { "podman" } else { "bridge" };
    let networks: Vec<&str> = v["NetworkSettings"]["Networks"]
        .as_object()
        .into_iter()
        .flatten()
        .map(|(k, _)| k.as_str())
        .filter(|k| *k != default_network)
        .collect();
    if !networks.is_empty() {
        notes.push(format!("接続中のネットワーク（{}）は、作成後に接続し直してください", networks.join(", ")));
    }
    // podman 4 系は、配列ではなく空白でつないだ文字列
    if !strings(&config["Entrypoint"]).is_empty() || text(&config["Entrypoint"]).is_some() {
        notes.push("ENTRYPOINT はイメージの設定が使われます".into());
    }
    if spec.env.iter().chain(&spec.command).any(|x| x.contains('\n')) {
        notes.push("改行を含む環境変数・コマンドは、1 行 1 件の入力欄では正しく扱えません".into());
    }
    (spec, notes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn inspect_to_spec() {
        let (s, notes) = from_inspect(&json!({
            "Name": "/web", "Image": "sha256:1",
            "Config": { "Image": "nginx:latest", "Env": ["A=1"], "Cmd": ["nginx", "-g", "daemon off;"] },
            "HostConfig": {
                "PortBindings": { "80/tcp": [{ "HostIp": "0.0.0.0", "HostPort": "8080" }, { "HostIp": "::", "HostPort": "8080" }] },
                "RestartPolicy": { "Name": "on-failure", "MaximumRetryCount": 3 },
                "NanoCpus": 1500000000u64, "Memory": 536870912u64
            },
            "Mounts": [{ "Type": "volume", "Name": "data", "Source": "/var/x", "Destination": "/data", "RW": false }],
            "NetworkSettings": { "Networks": { "bridge": {}, "back": {} } }
        }));
        assert_eq!(s.image, "nginx:latest");
        assert_eq!(s.name.as_deref(), Some("web"));
        assert_eq!(s.ports, ["8080:80/tcp"]);
        assert_eq!(s.volumes, ["data:/data:ro"]);
        assert_eq!(s.restart.as_deref(), Some("on-failure:3"));
        assert_eq!(s.cpus.as_deref(), Some("1.5"));
        assert_eq!(s.memory.as_deref(), Some("536870912"));
        assert_eq!(s.command.len(), 3);
        assert!(notes.iter().any(|n| n.contains("back")));
        assert!(wslc_commands::container_run(&s, false).is_ok());
    }

    /// Podman 4.9.3 の `inspect`
    #[test]
    fn podman_additions_are_not_carried_over() {
        let v = json!({
            "Name": "web", "Image": "8464",
            "Config": {
                "Image": "docker.io/library/nginx:latest", "Entrypoint": "",
                "Env": ["container=podman", "HOME=/data", "HOSTNAME=x", "TERM=xterm", "A=b"],
                "CreateCommand": ["podman", "container", "run", "--env", "A=b", "--env", "HOME=/data", "nginx"]
            },
            "HostConfig": { "NetworkMode": "bridge", "Binds": [
                "v1:/data:ro,rprivate,nosuid,nodev,rbind", "v2:/x:rw,rprivate,nosuid,nodev,rbind", "/srv:/y:z,rw,rprivate,rbind"
            ] },
            "Mounts": [
                { "Type": "volume", "Name": "v1", "Destination": "/data", "RW": false },
                { "Type": "volume", "Name": "v2", "Destination": "/x", "RW": true },
                { "Type": "bind", "Source": "/srv", "Destination": "/y", "RW": true }
            ],
            "NetworkSettings": { "Networks": { "podman": {} } }
        });
        let (s, notes) = from_inspect(&v);
        assert_eq!(s.volumes, ["v1:/data:ro", "v2:/x", "/srv:/y:z"]);
        assert_eq!(s.env, ["HOME=/data", "A=b"]);
        assert_eq!(notes.len(), 1, "{notes:?}");
    }

    #[test]
    fn specific_ipv6_is_not_widened() {
        let port = |ip: &str| json!({ "HostConfig": { "PortBindings": { "80/tcp": [{ "HostIp": ip, "HostPort": "8080" }] } } });
        assert_eq!(from_inspect(&port("::1")).0.ports, ["127.0.0.1:8080:80/tcp"]);
        let (s, notes) = from_inspect(&port("fd00::1"));
        assert!(s.ports.is_empty());
        assert!(notes.iter().any(|n| n.contains("IPv6")));
    }

    /// wslc 3.1.0.0 の `inspect`
    #[test]
    fn wslc_ports_are_at_the_top_level() {
        let port = |ip: &str| json!({ "HostConfig": {}, "Ports": { "3000/tcp": [{ "HostIp": ip, "HostPort": "3001" }] } });
        assert_eq!(from_inspect(&port("0.0.0.0")).0.ports, ["3001:3000/tcp"]);
        assert_eq!(from_inspect(&port("127.0.0.1")).0.ports, ["127.0.0.1:3001:3000/tcp"]);
        assert!(has_unsupported_publish(&port("fd00::1")));
    }

    #[test]
    fn missing_fields_are_empty() {
        let (s, _) = from_inspect(&json!({ "Id": "x" }));
        assert_eq!(s, RunSpec::default());
    }
}

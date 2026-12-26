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

/// 作り直しで指定できない公開ポート（特定の IPv6 での待ち受け）があるか。
pub(crate) fn has_unsupported_publish(v: &Value) -> bool {
    [&v["HostConfig"]["PortBindings"], &v["NetworkSettings"]["Ports"]]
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

/// `(実行設定, 画面に出す注意)`。
pub fn from_inspect(v: &Value) -> (RunSpec, Vec<String>) {
    let config = &v["Config"];
    let host = &v["HostConfig"];
    let text = |v: &Value| v.as_str().filter(|s| !s.is_empty()).map(String::from);

    let mut published = ports(&host["PortBindings"]);
    if published.is_empty() {
        published = ports(&v["NetworkSettings"]["Ports"]);
    }
    let mut volumes = strings(&host["Binds"]);
    for m in mounts(&v["Mounts"]) {
        // Binds に同じマウント先があれば、指定した形のままの Binds を使う
        let dest = m.trim_end_matches(":ro").rsplit(':').next().unwrap_or("").to_string();
        if !volumes.iter().any(|b| b.trim_end_matches(":ro").ends_with(&format!(":{dest}"))) {
            volumes.push(m);
        }
    }
    let restart = text(&host["RestartPolicy"]["Name"]).map(|n| match host["RestartPolicy"]["MaximumRetryCount"].as_u64() {
        Some(c) if n == "on-failure" && c > 0 => format!("{n}:{c}"),
        _ => n,
    });
    let spec = RunSpec {
        image: text(&config["Image"]).or_else(|| text(&v["Image"])).unwrap_or_default(),
        name: v["Name"].as_str().map(|n| n.trim_start_matches('/').to_string()).filter(|n| !n.is_empty()),
        ports: published,
        volumes,
        env: strings(&config["Env"]),
        restart: restart.filter(|r| r != "no"),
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
    let networks: Vec<&str> =
        v["NetworkSettings"]["Networks"].as_object().into_iter().flatten().map(|(k, _)| k.as_str()).filter(|k| *k != "bridge").collect();
    if !networks.is_empty() {
        notes.push(format!("接続中のネットワーク（{}）は、作成後に接続し直してください", networks.join(", ")));
    }
    if !strings(&config["Entrypoint"]).is_empty() {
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

    #[test]
    fn specific_ipv6_is_not_widened() {
        let port = |ip: &str| json!({ "HostConfig": { "PortBindings": { "80/tcp": [{ "HostIp": ip, "HostPort": "8080" }] } } });
        assert_eq!(from_inspect(&port("::1")).0.ports, ["127.0.0.1:8080:80/tcp"]);
        let (s, notes) = from_inspect(&port("fd00::1"));
        assert!(s.ports.is_empty());
        assert!(notes.iter().any(|n| n.contains("IPv6")));
    }

    #[test]
    fn missing_fields_are_empty() {
        let (s, _) = from_inspect(&json!({ "Id": "x" }));
        assert_eq!(s, RunSpec::default());
    }
}

//! 接続図のコンテナの設定変更と通信の登録。変更点と行うことを確かめてから反映する。

use super::form::{self, field, request, Field, Group, Kind, Request, Spec, Values};
use super::map_model::{changes, configure_body, problems, steps, Ct, Data, Env, Link, Mount, Port};
use super::{terminal, App};
use gpui_kit::*;
use serde_json::{json, Value};

const RESTARTS: [&str; 4] = ["no", "always", "on-failure", "unless-stopped"];

fn port_fields() -> Vec<Field> {
    vec![field("host", "この PC のポート（IP:ポート も可）", Kind::Text), field("to", "コンテナのポート（/udp も可）", Kind::Text)]
}

fn mount_fields() -> Vec<Field> {
    vec![
        field("src", "ボリューム名か、この PC のフォルダ", Kind::Text),
        field("dst", "コンテナ内のパス", Kind::Text),
        field("ro", "読取専用", Kind::Check),
    ]
}

fn env_fields() -> Vec<Field> {
    vec![field("name", "名前", Kind::Text), field("value", "値（今ある変数は、空のままなら変更しない）", Kind::Text)]
}

/// 入力欄の値から、変更後の設定を作る。
fn edited(a: &Ct, v: &Values) -> Ct {
    let inferred = a.links.iter().filter(|l| !l.by.is_empty()).cloned();
    let env: Vec<Env> = v
        .rows("env")
        .iter()
        .map(|r| {
            let name = r.get("name").to_string();
            let new = !a.env.iter().any(|e| e.name == name);
            let value = (!r.raw("value").is_empty()).then(|| r.raw("value").to_string());
            Env { name, value, new }
        })
        .collect();
    // 環境変数を外したら、そこから推定した通信も外れる
    let mut links: Vec<Link> = inferred.filter(|l| env.iter().any(|e| e.name == l.by)).collect();
    links.extend(v.rows("links").iter().map(|r| Link { to: r.get("to").into(), port: r.get("port").into(), by: String::new() }));
    let command: Vec<String> = v.lines("command");
    Ct {
        nets: v.lines("nets"),
        auto: v.on("auto"),
        links,
        ports: v.rows("ports").iter().map(|r| Port { host: r.get("host").into(), to: r.get("to").into() }).collect(),
        mounts: v.rows("mounts").iter().map(|r| Mount { src: r.get("src").into(), dst: r.get("dst").into(), ro: r.on("ro") }).collect(),
        env,
        image: v.get("image").into(),
        cpu: v.get("cpu").into(),
        mem: v.get("mem").into(),
        restart: v.get("restart").into(),
        // 画面の行に分けられない引数（改行を含むなど）は、触らなければ元のまま
        command: if command == a.command.iter().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect::<Vec<_>>() {
            a.command.clone()
        } else {
            command
        },
        ..a.clone()
    }
}

/// 変更点と行うことを、確認の文にする。
fn summary(a: &Ct, b: &Ct) -> String {
    let mut out: Vec<String> = changes(a, b)
        .iter()
        .map(|c| format!("{}: {} → {}（{}）", c.name, c.from, c.to, if c.now { "すぐ反映" } else { "作り直し" }))
        .collect();
    out.extend(steps(a, b).iter().enumerate().map(|(i, s)| format!("{}. {s}", i + 1)));
    if changes(a, b).iter().any(|c| !c.now) {
        out.push("コンテナを作り直します。作業中は停止します。コンテナの中だけにあるデータは失われます。ボリュームと PC のフォルダの中身は残ります。".into());
        if !a.lost.is_empty() {
            out.push(format!("引き継がれない設定: {}", a.lost.join("、")));
        }
        out.push("この画面に出ない設定（GPU、固定 IP など）は引き継がれません。".into());
    }
    out.join("\n")
}

fn build_requests(d: &Data, a: &Ct, autostart: &[String], v: &Values) -> Result<Vec<Request>, String> {
    let b = edited(a, v);
    let errors = problems(d, a, &b);
    if !errors.is_empty() {
        return Err(errors.join("\n"));
    }
    let changed = changes(a, &b);
    if changed.is_empty() {
        return Err("変更がありません".into());
    }
    let mut out = vec![];
    let done = "変更を反映しました";
    if let Some(body) = configure_body(a, &b) {
        out.push(request("POST", format!("/containers/{}/configure", a.name), body, done)?);
    }
    if a.auto != b.auto {
        let mut list: Vec<String> = autostart.iter().filter(|n| **n != a.name).cloned().collect();
        if b.auto {
            list.push(a.name.clone());
        }
        out.push(request("PUT", "/autostart", json!({ "containers": list }), done)?);
    }
    if changed.iter().any(|c| c.name == "接続先の表示") {
        let links: Vec<Value> =
            b.links.iter().filter(|l| l.by.is_empty()).map(|l| json!({ "to": l.to, "port": l.port.parse::<u16>().unwrap_or(0) })).collect();
        out.push(request("PUT", "/map/links", json!({ "container": a.name, "links": links }), done)?);
    }
    if let Some(first) = out.first_mut() {
        first.confirm = Some(summary(a, &b));
    }
    Ok(out)
}

pub fn open(app: WeakEntity<App>, name: String, window: &mut Window, cx: &mut Context<App>) {
    cx.spawn_in(window, async move |this, cx| {
        let Ok(client) = this.read_with(cx, |a, _| a.client.clone()) else { return };
        let map = client.call("GET", "/map", None).await;
        let auto = client.call("GET", "/autostart", None).await;
        let _ = cx.update(|window, cx| {
            let fail =
                |why: String, window: &mut Window, cx: &mut gpui_kit::App| terminal::open_text("設定を変更できません", why, window, cx);
            if map.status != 200 {
                return fail(map.message(), window, cx);
            }
            let mut data: Data = match serde_json::from_value(map.body) {
                Ok(d) => d,
                Err(e) => return fail(format!("接続図を読み取れません: {e}"), window, cx),
            };
            let list: Vec<String> = serde_json::from_value(auto.body["containers"].clone()).unwrap_or_default();
            data.containers.iter_mut().for_each(|c| c.auto = list.contains(&c.name));
            let Some(a) = data.get(&name).cloned() else { return fail("コンテナがありません".into(), window, cx) };
            if !a.editable {
                let why = "host・none・共有のネットワークを使うか、詳細を取得できないコンテナは、ここから変更できません";
                return fail(why.into(), window, cx);
            }
            form::open(app, spec(data, a, list, auto.status == 200), window, cx);
        });
    })
    .detach();
}

fn spec(data: Data, a: Ct, autostart: Vec<String>, can_auto: bool) -> Spec {
    let mut nets: Vec<String> = data.networks.iter().map(|n| n.id.clone()).filter(|n| !matches!(n.as_str(), "host" | "none")).collect();
    nets.extend(a.nets.iter().filter(|n| !nets.contains(n)).cloned().collect::<Vec<_>>());
    let others: Vec<(String, String)> =
        data.containers.iter().filter(|c| c.name != a.name).map(|c| (c.name.clone(), c.name.clone())).collect();
    let mut restarts: Vec<(String, String)> = RESTARTS.iter().map(|r| (r.to_string(), r.to_string())).collect();
    if !RESTARTS.contains(&a.restart.as_str()) {
        let label = if a.restart.is_empty() { "指定なし" } else { &a.restart };
        restarts.insert(0, (a.restart.clone(), label.to_string()));
    }
    let on = |b: bool| if b { "1" } else { "" }.to_string();

    let mut fields = vec![field("nets", "参加するネットワーク（すぐ反映）", Kind::Multiple(nets)).with(a.nets.join("\n"))];
    if can_auto {
        fields.push(field("auto", "自動で起動する", Kind::Check).with(on(a.auto)));
    } else {
        fields.push(field("auto", "", Kind::Hidden).with(on(a.auto)));
    }
    fields.extend([
        field("image", "イメージ（作り直し）", Kind::Text).with(a.image.clone()),
        field("cpu", "CPU の上限（作り直し）", Kind::Text).with(a.cpu.clone()),
        field("mem", "メモリの上限（作り直し。例: 512m）", Kind::Text).with(a.mem.clone()),
        field("restart", "再起動（作り直し）", Kind::Choice(restarts)).with(a.restart.clone()),
        field("command", "起動コマンド（作り直し。引数を 1 行に 1 つ。空ならイメージの既定）", Kind::Multi).with(a.command.join("\n")),
    ]);

    let links = a.links.iter().filter(|l| l.by.is_empty()).map(|l| vec![("to", l.to.clone()), ("port", l.port.clone())]).collect();
    let link_fields = move || vec![field("to", "相手のコンテナ", Kind::Choice(others.clone())), field("port", "ポート", Kind::Text)];
    let ports = a.ports.iter().map(|p| vec![("host", p.host.clone()), ("to", p.to.clone())]).collect();
    let mounts = a.mounts.iter().map(|m| vec![("src", m.src.clone()), ("dst", m.dst.clone()), ("ro", on(m.ro))]).collect();
    let env = a.env.iter().map(|e| vec![("name", e.name.clone())]).collect();

    let inferred: Vec<String> =
        a.links.iter().filter(|l| !l.by.is_empty()).map(|l| format!("{}:{}（{} から推定）", l.to, l.port, l.by)).collect();
    let mut message = "「すぐ反映」以外の項目を変えると、コンテナを作り直します。".to_string();
    if !inferred.is_empty() {
        message.push_str(&format!("\n推定した接続先: {}", inferred.join("、")));
    }
    let name = a.name.clone();
    Spec::many(format!("{name} の設定を変更"), "反映", move |v| build_requests(&data, &a, &autostart, v))
        .message(message)
        .fields(fields)
        .group(Group::new("links", "接続先のコンテナとポート（図の表示だけ）", "接続先", link_fields, links))
        .group(Group::new("ports", "この PC に公開するポート（作り直し）", "ポート", port_fields, ports))
        .group(Group::new("mounts", "保存先（作り直し）", "保存先", mount_fields, mounts))
        .group(Group::new("env", "環境変数（作り直し）", "環境変数", env_fields, env))
}

#[cfg(test)]
mod tests {
    use super::{summary, Ct, Port};

    #[test]
    fn summary_lists_changes_and_warns_on_recreate() {
        let a = Ct { name: "web".into(), running: true, ..Default::default() };
        let b = Ct { ports: vec![Port { host: "8080".into(), to: "80".into() }], ..a.clone() };
        let s = summary(&a, &b);
        assert!(s.contains("公開ポート: なし → 8080 → 80（作り直し）"), "{s}");
        assert!(s.contains("コンテナを作り直します"));
    }
}

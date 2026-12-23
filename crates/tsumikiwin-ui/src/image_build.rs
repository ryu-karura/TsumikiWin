//! イメージのビルド（`POST /images/build`）の入力。シークレットの値は保存せず、ダイアログを閉じると消える。

use crate::api::call;
use crate::pages::{lines, Notice};
use leptos::prelude::*;
use leptos::task::spawn_local;
use serde_json::{json, Value};

/// シークレット 1 件の入力欄。
#[derive(Clone, Copy)]
struct SecretRow {
    key: u32,
    id: RwSignal<String>,
    /// `file` / `value` / `env`
    kind: RwSignal<String>,
    /// ファイルのパス・値・環境変数の名前
    text: RwSignal<String>,
}

/// エクスプローラーの「パスのコピー」で付く引用符を外す。
fn path_of(s: &str) -> String {
    s.trim().trim_matches('"').to_string()
}

/// 名前から秘密と思われるビルド引数。値がイメージの履歴に残るため、シークレットを勧める。
fn suspicious_args(args: &[String]) -> Vec<String> {
    const WORDS: [&str; 6] = ["TOKEN", "PASSWORD", "PASSWD", "SECRET", "KEY", "CREDENTIAL"];
    args.iter()
        .map(|a| a.split('=').next().unwrap_or("").to_string())
        .filter(|n| WORDS.iter().any(|w| n.to_ascii_uppercase().contains(w)))
        .collect()
}

/// Dockerfile での受け取り方の例。ファイルはパスで、値と環境変数は環境変数で受け取る。
fn dockerfile_example(id: &str, kind: &str) -> String {
    let id = if id.is_empty() { "ID" } else { id };
    if kind == "file" {
        format!("RUN --mount=type=secret,id={id} \\\n    コマンド  # /run/secrets/{id} を読む")
    } else {
        let mut name: String = id.chars().map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_uppercase() } else { '_' }).collect();
        if name.starts_with(|c: char| c.is_ascii_digit()) {
            name.insert(0, '_');
        }
        format!("RUN --mount=type=secret,id={id},env={name} \\\n    コマンド  # 環境変数 {name} を読む")
    }
}

#[component]
pub(crate) fn BuildDialog(on_close: impl Fn() + 'static + Copy + Send + Sync, notice: RwSignal<Option<Notice>>) -> impl IntoView {
    let context = RwSignal::new(String::new());
    let dockerfile = RwSignal::new(String::new());
    let tags = RwSignal::new(String::new());
    let target = RwSignal::new(String::new());
    let build_args = RwSignal::new(String::new());
    let no_cache = RwSignal::new(false);
    let pull = RwSignal::new(false);
    let secrets = RwSignal::new(Vec::<SecretRow>::new());
    let next_key = StoredValue::new(0u32);
    let sending = RwSignal::new(false);
    let err = RwSignal::new(String::new());

    let add = move |_| {
        let key = next_key.get_value();
        next_key.set_value(key + 1);
        let row =
            SecretRow { key, id: RwSignal::new(String::new()), kind: RwSignal::new("file".into()), text: RwSignal::new(String::new()) };
        secrets.update(|v| v.push(row));
    };
    let run = move |_| {
        let list: Vec<Value> = secrets
            .get_untracked()
            .iter()
            .map(|r| {
                let (id, kind, text) = (r.id.get_untracked().trim().to_string(), r.kind.get_untracked(), r.text.get_untracked());
                match kind.as_str() {
                    // 値は前後の空白も含めてそのまま渡す
                    "value" => json!({ "id": id, "type": "value", "value": text }),
                    "env" => json!({ "id": id, "type": "env", "name": text.trim() }),
                    _ => json!({ "id": id, "type": "file", "path": path_of(&text) }),
                }
            })
            .collect();
        let body = json!({ "context": path_of(&context.get_untracked()), "dockerfile": path_of(&dockerfile.get_untracked()),
            "tags": lines(&tags.get_untracked()), "target": target.get_untracked().trim(), "build_args": lines(&build_args.get_untracked()),
            "no_cache": no_cache.get_untracked(), "pull": pull.get_untracked(), "secrets": list });
        err.set(String::new());
        sending.set(true);
        spawn_local(async move {
            let r = call("POST", "/images/build", Some(body)).await;
            sending.set(false);
            if r.status == 202 {
                notice.set(Some(Notice {
                    ok: true,
                    text: "ビルドを開始しました。進捗は「コンソール」、結果は「ジョブ・操作ログ」で確認できます。".into(),
                }));
                on_close();
            } else {
                err.set(r.message());
            }
        });
    };
    let risky = move || suspicious_args(&lines(&build_args.get()));
    let has = move |kind: &'static str| secrets.get().iter().any(|r| r.kind.get() == kind);
    let example =
        move || secrets.get().iter().map(|r| dockerfile_example(r.id.get().trim(), &r.kind.get())).collect::<Vec<_>>().join("\n\n");
    view! {
        <div class="dialog-bg"><div class="dialog" id="build-dialog">
            <h2>"イメージをビルド"</h2>
            <label>"フォルダ（必須。このPCの絶対パス）"
                <input id="build-context" placeholder="C:\\work\\app" prop:value=move || context.get() on:input=move |e| context.set(event_target_value(&e)) /></label>
            <label>"Dockerfile（フォルダからの相対パスか絶対パス。空なら既定）"
                <input id="build-file" placeholder="Dockerfile" prop:value=move || dockerfile.get() on:input=move |e| dockerfile.set(event_target_value(&e)) /></label>
            <label>"タグ（1 行 1 件。空なら名前の無いイメージになる）"
                <textarea id="build-tags" rows="2" placeholder="app:1.0" prop:value=move || tags.get() on:input=move |e| tags.set(event_target_value(&e))></textarea></label>
            <label>"ターゲット（途中のステージまでビルドするとき）"
                <input prop:value=move || target.get() on:input=move |e| target.set(event_target_value(&e)) /></label>
            <label>"ビルド引数（KEY=VALUE、1 行 1 件）"
                <textarea id="build-args" rows="2" prop:value=move || build_args.get() on:input=move |e| build_args.set(event_target_value(&e))></textarea></label>
            <Show when=move || !risky().is_empty()>
                <div class="msg ng" id="build-args-warn">{move || format!("ビルド引数（{}）の値はイメージの履歴に残り、イメージを入手した人が読めます。秘密の値はシークレットで渡してください。", risky().join(", "))}</div>
            </Show>
            <div class="panelhead secret-head"><span>"シークレット"<span class="sm muted">"　ビルド中だけ渡し、イメージに残さない"</span></span>
                <button id="secret-add" on:click=add>"＋ 追加"</button></div>
            <For each=move || secrets.get() key=|r| r.key let(r)>
                <div class="secret-row">
                    <input class="secret-id" aria-label="シークレットの ID" placeholder="ID（例: api_key）" prop:value=move || r.id.get() on:input=move |e| r.id.set(event_target_value(&e)) />
                    <select aria-label="渡し方" prop:value=move || r.kind.get() on:change=move |e| {
                        // 入力した値が、伏せ字でない欄に出ないようにする
                        r.text.set(String::new());
                        r.kind.set(event_target_value(&e));
                    }>
                        <option value="file">"ファイル"</option>
                        <option value="value">"値を入力"</option>
                        <option value="env">"PC の環境変数"</option>
                    </select>
                    <input class="secret-text" autocomplete="new-password"
                        type=move || if r.kind.get() == "value" { "password" } else { "text" }
                        aria-label=move || match r.kind.get().as_str() { "value" => "値", "env" => "環境変数の名前", _ => "ファイルのパス" }
                        placeholder=move || match r.kind.get().as_str() { "value" => "値", "env" => "名前（例: API_KEY）", _ => "C:\\keys\\token.txt" }
                        prop:value=move || r.text.get() on:input=move |e| r.text.set(event_target_value(&e)) />
                    <button aria-label="シークレットを外す" on:click=move |_| secrets.update(|v| v.retain(|x| x.key != r.key))>"×"</button>
                </div>
            </For>
            <Show when=move || !secrets.get().is_empty()>
                <div class="msg secret-note">
                    <Show when=move || has("file")><p>"ファイルのあるフォルダ全体が、ビルドの間だけ読み取り専用で使われます。秘密のファイルだけを置いたフォルダを勧めます。"</p></Show>
                    <Show when=move || has("value")><p>"入力した値は保存しません。複数行の値はファイルで渡してください。"</p></Show>
                    <Show when=move || has("env")><p>"環境変数が未設定なら、空の値が渡ります。"</p></Show>
                    <Show when=move || has("file") || has("env")><p>"ファイルと環境変数の中身は、Dockerfile の中で表示すると、ジョブの記録にそのまま残ります。"</p></Show>
                    <p>"Dockerfile では、使う RUN ごとに次のように受け取ります。"</p>
                    <code class="cmd" id="secret-example">{example}</code>
                </div>
            </Show>
            <div class="bar">
                <label class="check"><input type="checkbox" on:change=move |e| no_cache.set(event_target_checked(&e)) />" キャッシュを使わない"</label>
                <label class="check"><input type="checkbox" on:change=move |e| pull.set(event_target_checked(&e)) />" ベースイメージを取り直す"</label>
            </div>
            <Show when=move || !err.get().is_empty()><div class="msg ng" id="build-error">{move || err.get()}</div></Show>
            <div class="bar"><span class="spacer"></span>
                <button on:click=move |_| on_close()>"キャンセル"</button>
                <button id="build-submit" class="primary" disabled=move || sending.get() || context.get().trim().is_empty() on:click=run>"ビルド"</button></div>
        </div></div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn warns_only_on_secret_like_names() {
        let args = ["API_TOKEN=x", "VERSION=1", "npm_password=y", "MODE=SECRET"].map(String::from);
        assert_eq!(suspicious_args(&args), ["API_TOKEN", "npm_password"]);
    }

    #[test]
    fn examples_use_valid_variable_names() {
        assert!(dockerfile_example("api-key", "value").contains("id=api-key,env=API_KEY"));
        assert!(dockerfile_example("1a", "env").contains("env=_1A"));
        assert!(dockerfile_example("cred", "file").contains("/run/secrets/cred"));
    }
}

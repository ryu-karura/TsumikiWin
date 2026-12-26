//! 画面操作 → wslc 引数 への変換（引数ビルダー、設計書 7.1・7.6 節）。
//!
//! シェル文字列は組み立てず `Vec<OsString>` を作る。位置引数が `-` で始まるとオプション扱いに
//! なるため、識別子・参照は検証で拒否する（引数インジェクション対策）。
//! 正式な階層名（`container list` 等）だけを使い、短縮形や別名は使わない（4.2 節）。

mod engine;
pub mod ssh;

use std::ffi::OsString;
use std::time::Duration;
use zeroize::Zeroizing;

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum CommandError {
    #[error("{field} が空です")]
    Empty { field: &'static str },
    #[error("{field} の形式が正しくありません: {value}")]
    Invalid { field: &'static str, value: String },
    /// 値は載せない（画面やログに出るため）
    #[error("シークレット {id}: {reason}")]
    Secret { id: String, reason: &'static str },
    #[error("SSH 接続先では使えません: {0}")]
    Unsupported(String),
}

/// 実行するコマンド。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Engine {
    /// この PC の `wslc`
    #[default]
    Wslc,
    /// SSH 接続先の `docker`（[`WslcCommand::to_engine`] で作る）
    Docker,
    /// SSH 接続先の `podman`（同じ）
    Podman,
}

impl Engine {
    pub fn name(self) -> &'static str {
        match self {
            Engine::Wslc => "wslc",
            Engine::Docker => "docker",
            Engine::Podman => "podman",
        }
    }
}

/// 秘密の文字列。使い終わったら消去し、`{:?}` でも中身を出さない。
#[derive(Clone, Default)]
pub struct SecretText(Zeroizing<String>);

impl SecretText {
    pub fn new(v: String) -> Self {
        Self(Zeroizing::new(v))
    }
    /// 中身。`wslc` の起動と伏せ字の処理だけで使う。
    pub fn expose(&self) -> &str {
        &self.0
    }
}
impl std::fmt::Debug for SecretText {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("***")
    }
}
impl<'de> serde::Deserialize<'de> for SecretText {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        String::deserialize(d).map(Self::new)
    }
}

/// 実行の種別（タイムアウトと扱いを決める）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandKind {
    /// 一覧・inspect・info（30 秒）
    Query,
    /// start・stop・restart・remove など（120 秒）
    Mutation,
    /// pull・push・build・save・load など（長時間）
    Job { build: bool },
    /// logs・events（WebSocket 接続中のみ）
    Stream,
    /// exec など対話端末
    Interactive,
}

impl CommandKind {
    /// 設計書 7.3 節のタイムアウト。`None` は無期限。
    pub fn default_timeout(self) -> Option<Duration> {
        match self {
            CommandKind::Query => Some(Duration::from_secs(30)),
            CommandKind::Mutation => Some(Duration::from_secs(120)),
            CommandKind::Job { build: false } => Some(Duration::from_secs(60 * 60)),
            CommandKind::Job { build: true } => Some(Duration::from_secs(120 * 60)),
            CommandKind::Stream | CommandKind::Interactive => None,
        }
    }
}

/// wslc 実行要求。
#[derive(Debug, Clone)]
pub struct WslcCommand {
    /// `args` がどれの引数か
    pub engine: Engine,
    /// 例: `["container","stop","--time","10",id]`
    pub args: Vec<OsString>,
    /// 標準入力に渡す内容。`None` は `NUL`（閉じる）。パスワードは消去付き
    pub stdin: Option<Zeroizing<Vec<u8>>>,
    /// 子プロセスだけに渡す環境変数（名前と秘密の値）。引数やログには名前しか出ない
    pub secret_env: Vec<(String, SecretText)>,
    pub kind: CommandKind,
    /// 一部失敗判定用の対象 ID（stdout の成功 ID と突き合わせる）
    pub targets: Vec<String>,
    pub timeout: Option<Duration>,
}

impl WslcCommand {
    fn new(kind: CommandKind, args: Vec<OsString>) -> Self {
        Self { engine: Engine::Wslc, args, stdin: None, secret_env: vec![], kind, targets: vec![], timeout: kind.default_timeout() }
    }
    fn with_targets(mut self, t: &[String]) -> Self {
        self.targets = t.to_vec();
        self
    }
    /// 表示・コピー用の文字列（シェル引用つき）。実行には使わない。
    pub fn display(&self) -> String {
        let mut s = String::from(self.engine.name());
        for a in &self.args {
            s.push(' ');
            s.push_str(&shell_quote(&a.to_string_lossy()));
        }
        s
    }

    /// ログ用の文字列。`--env` / `--build-arg` の値（`KEY=` より後ろ）を `***` に伏せる。
    /// パスワードは標準入力、シークレットの値は環境変数で渡すため、引数には現れない。
    pub fn display_redacted(&self) -> String {
        const SECRET_VALUE_FLAGS: [&str; 3] = ["--env", "-e", "--build-arg"];
        let mut s = String::from(self.engine.name());
        let mut mask_next = false;
        for a in &self.args {
            let a = a.to_string_lossy();
            let shown = match (mask_next, a.split_once('=')) {
                (true, Some((k, _))) => format!("{k}=***"),
                _ => a.to_string(),
            };
            mask_next = SECRET_VALUE_FLAGS.contains(&a.as_ref());
            s.push(' ');
            s.push_str(&shell_quote(&shown));
        }
        s
    }
}

/// 出力に混ざった秘密の値を `***` に置き換える（ビルドの `RUN` が値を表示した場合に、画面や履歴に残さないため）。
#[derive(Debug, Clone, Default)]
pub struct Redactor(Vec<SecretText>);

impl Redactor {
    /// これより短い行は、関係のない文字まで伏せてしまうため置き換えない。
    const MIN_CHARS: usize = 4;

    pub fn new(cmd: &WslcCommand) -> Self {
        // 出力は行ごとに届くため、複数行の値は行に分けて探す
        let mut v: Vec<SecretText> = cmd
            .secret_env
            .iter()
            .flat_map(|(_, s)| s.expose().lines())
            .map(str::trim)
            .filter(|l| l.chars().count() >= Self::MIN_CHARS)
            .map(|l| SecretText::new(l.to_string()))
            .collect();
        // 一方が他方を含むときに、長いほうの残りが見えないようにする
        v.sort_by_key(|s| std::cmp::Reverse(s.expose().len()));
        Self(v)
    }

    pub fn apply(&self, line: String) -> String {
        self.0.iter().fold(line, |l, s| if l.contains(s.expose()) { l.replace(s.expose(), "***") } else { l })
    }
}

fn shell_quote(s: &str) -> String {
    if !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || "-_./:=@,+%".contains(c)) {
        s.to_string()
    } else {
        format!("\"{}\"", s.replace('"', "\\\""))
    }
}

struct Args(Vec<OsString>);
impl Args {
    fn of(parts: &[&str]) -> Self {
        Args(parts.iter().map(OsString::from).collect())
    }
    fn s(&mut self, v: impl Into<OsString>) -> &mut Self {
        self.0.push(v.into());
        self
    }
    fn opt(&mut self, name: &str, v: &str) -> &mut Self {
        self.0.push(name.into());
        self.0.push(v.into());
        self
    }
    fn flag(&mut self, on: bool, name: &str) -> &mut Self {
        if on {
            self.0.push(name.into());
        }
        self
    }
    fn many(&mut self, name: &str, v: &[String]) -> &mut Self {
        for x in v {
            self.opt(name, x);
        }
        self
    }
}

// ---------- 検証 ----------

fn no_ctrl(s: &str) -> bool {
    !s.chars().any(|c| c.is_control())
}

/// ID・名前・イメージ参照など位置引数に置く値。`-` 始まり・空白・制御文字を拒否。
pub fn check_ref(field: &'static str, v: &str) -> Result<(), CommandError> {
    if v.is_empty() {
        return Err(CommandError::Empty { field });
    }
    if v.starts_with('-') || v.chars().any(|c| c.is_whitespace()) || !no_ctrl(v) || v.len() > 512 {
        return Err(CommandError::Invalid { field, value: v.into() });
    }
    Ok(())
}

fn check_refs(field: &'static str, v: &[String]) -> Result<(), CommandError> {
    if v.is_empty() {
        return Err(CommandError::Empty { field });
    }
    v.iter().try_for_each(|x| check_ref(field, x))
}

/// コンテナ名・ボリューム名など（英数字と `_.-`、先頭は英数字）。
pub fn check_name(field: &'static str, v: &str) -> Result<(), CommandError> {
    let ok = !v.is_empty()
        && v.len() <= 128
        && v.chars().next().is_some_and(|c| c.is_ascii_alphanumeric())
        && v.chars().all(|c| c.is_ascii_alphanumeric() || "_.-".contains(c));
    if ok {
        Ok(())
    } else if v.is_empty() {
        Err(CommandError::Empty { field })
    } else {
        Err(CommandError::Invalid { field, value: v.into() })
    }
}

/// 自由形式の値（パス・環境変数など）。制御文字と `-` 始まりのパス引数を拒否しない（値は `--opt value` で渡す）。
fn check_free(field: &'static str, v: &str) -> Result<(), CommandError> {
    if v.is_empty() {
        return Err(CommandError::Empty { field });
    }
    if !no_ctrl(v) {
        return Err(CommandError::Invalid { field, value: v.into() });
    }
    Ok(())
}

/// `[host_ip:]host:container[/proto]` の簡易検証。
pub fn check_port(v: &str) -> Result<(), CommandError> {
    let bad = || CommandError::Invalid { field: "ポート", value: v.into() };
    let (spec, proto) = match v.split_once('/') {
        Some((s, p)) => (s, Some(p)),
        None => (v, None),
    };
    if let Some(p) = proto {
        if !["tcp", "udp"].contains(&p) {
            return Err(bad());
        }
    }
    let parts: Vec<&str> = spec.split(':').collect();
    let nums: &[&str] = match parts.len() {
        2 => &parts[..],
        3 => &parts[1..],
        _ => return Err(bad()),
    };
    for n in nums {
        match n.parse::<u32>() {
            Ok(1..=65535) => {}
            _ => return Err(bad()),
        }
    }
    if parts.len() == 3 && (parts[0].is_empty() || !parts[0].chars().all(|c| c.is_ascii_hexdigit() || ".:[]".contains(c))) {
        return Err(bad());
    }
    Ok(())
}

fn check_env(v: &str) -> Result<(), CommandError> {
    match v.split_once('=') {
        Some((k, _)) if !k.is_empty() && no_ctrl(v) => Ok(()),
        _ => Err(CommandError::Invalid { field: "環境変数", value: v.into() }),
    }
}

// ---------- コンテナ ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContainerAction {
    Start,
    Stop,
    Restart,
    Kill,
    Remove,
}

pub fn container_list(all: bool) -> WslcCommand {
    let mut a = Args::of(&["container", "list", "--format", "json", "--no-trunc"]);
    a.flag(all, "--all");
    WslcCommand::new(CommandKind::Query, a.0)
}

pub fn container_stats(ids: &[String]) -> Result<WslcCommand, CommandError> {
    ids.iter().try_for_each(|x| check_ref("コンテナ ID", x))?;
    let mut a = Args::of(&["container", "stats", "--format", "json", "--no-trunc"]);
    a.0.extend(ids.iter().map(OsString::from));
    Ok(WslcCommand::new(CommandKind::Query, a.0))
}

pub fn container_inspect(id: &str) -> Result<WslcCommand, CommandError> {
    check_ref("コンテナ ID", id)?;
    Ok(WslcCommand::new(CommandKind::Query, Args::of(&["container", "inspect", "--format", "json", id]).0))
}

/// start / stop / restart / kill / remove（複数 ID 可、確認プロンプトを避けるため remove は常に `--force`）。
pub fn container_action(
    action: ContainerAction,
    ids: &[String],
    force: bool,
    remove_volumes: bool,
    timeout_sec: u32,
) -> Result<WslcCommand, CommandError> {
    check_refs("コンテナ ID", ids)?;
    let mut a = match action {
        ContainerAction::Start => Args::of(&["container", "start"]),
        ContainerAction::Stop => {
            let mut a = Args::of(&["container", "stop"]);
            a.opt("--time", &timeout_sec.to_string());
            a
        }
        ContainerAction::Restart => {
            let mut a = Args::of(&["container", "restart"]);
            a.opt("--timeout", &timeout_sec.to_string());
            a
        }
        ContainerAction::Kill => Args::of(&["container", "kill"]),
        ContainerAction::Remove => {
            let mut a = Args::of(&["container", "remove"]);
            a.flag(force, "--force").flag(remove_volumes, "--volumes");
            a
        }
    };
    a.0.extend(ids.iter().map(OsString::from));
    Ok(WslcCommand::new(CommandKind::Mutation, a.0).with_targets(ids))
}

pub fn container_prune() -> WslcCommand {
    WslcCommand::new(CommandKind::Mutation, Args::of(&["container", "prune", "--force"]).0)
}

/// `container logs`。`follow` ならストリーム。
pub fn container_logs(id: &str, follow: bool, tail: u32, timestamps: bool) -> Result<WslcCommand, CommandError> {
    check_ref("コンテナ ID", id)?;
    let mut a = Args::of(&["container", "logs"]);
    a.flag(follow, "--follow").flag(timestamps, "--timestamps").opt("--tail", &tail.to_string()).s(id);
    let kind = if follow { CommandKind::Stream } else { CommandKind::Query };
    Ok(WslcCommand::new(kind, a.0))
}

pub fn container_exec(id: &str, shell: &str) -> Result<WslcCommand, CommandError> {
    check_ref("コンテナ ID", id)?;
    if !["/bin/sh", "/bin/bash", "sh", "bash"].contains(&shell) {
        return Err(CommandError::Invalid { field: "シェル", value: shell.into() });
    }
    Ok(WslcCommand::new(CommandKind::Interactive, Args::of(&["container", "exec", "--interactive", "--tty", id, shell]).0))
}

/// コンテナの中でコマンドを 1 行実行する（スケジュール実行）。コンテナの `/bin/sh -c` に 1 つの引数として渡し、Windows 側のシェルは通さない。
pub fn container_exec_line(id: &str, line: &str) -> Result<WslcCommand, CommandError> {
    check_ref("コンテナ ID", id)?;
    check_free("コマンド", line.trim())?;
    Ok(WslcCommand::new(CommandKind::Job { build: false }, Args::of(&["container", "exec", id, "/bin/sh", "-c", line.trim()]).0))
}

pub fn container_export(id: &str, output: &str) -> Result<WslcCommand, CommandError> {
    check_ref("コンテナ ID", id)?;
    check_free("出力先", output)?;
    let mut a = Args::of(&["container", "export"]);
    a.opt("--output", output).s(id);
    Ok(WslcCommand::new(CommandKind::Job { build: false }, a.0))
}

pub fn container_cp(src: &str, dst: &str) -> Result<WslcCommand, CommandError> {
    check_free("コピー元", src)?;
    check_free("コピー先", dst)?;
    // `--` で以降を位置引数に固定し、`-` 始まりのパスをオプション扱いにさせない
    let mut a = Args::of(&["container", "cp", "--"]);
    a.s(src).s(dst);
    Ok(WslcCommand::new(CommandKind::Job { build: false }, a.0))
}

/// コンテナ実行ダイアログ（SCR-12）の入力。
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct RunSpec {
    pub image: String,
    pub name: Option<String>,
    pub ports: Vec<String>,
    pub volumes: Vec<String>,
    pub env: Vec<String>,
    pub restart: Option<String>,
    pub pull: Option<String>,
    pub rm: bool,
    pub gpus: bool,
    pub cpus: Option<String>,
    pub memory: Option<String>,
    pub command: Vec<String>,
}

/// `container run --detach`（非 detach は戻り値がコンテナ内プロセスのものになるため使わない、7.4 節）。
/// `create_only` なら `container create`。
pub fn container_run(spec: &RunSpec, create_only: bool) -> Result<WslcCommand, CommandError> {
    check_ref("イメージ", &spec.image)?;
    let mut a = Args::of(&["container", if create_only { "create" } else { "run" }]);
    if !create_only {
        a.s("--detach");
    }
    if let Some(n) = spec.name.as_deref().filter(|n| !n.is_empty()) {
        check_name("コンテナ名", n)?;
        a.opt("--name", n);
    }
    spec.ports.iter().try_for_each(|p| check_port(p))?;
    a.many("--publish", &spec.ports);
    for v in &spec.volumes {
        check_free("ボリューム", v)?;
        // 前後の空白があると、シークレットのボリュームかどうかの判定をすり抜ける
        if v.trim() != v {
            return Err(CommandError::Invalid { field: "ボリューム", value: v.clone() });
        }
    }
    a.many("--volume", &spec.volumes);
    spec.env.iter().try_for_each(|e| check_env(e))?;
    a.many("--env", &spec.env);
    if let Some(r) = spec.restart.as_deref().filter(|r| !r.is_empty()) {
        let ok = matches!(r, "no" | "always" | "unless-stopped")
            || r.strip_prefix("on-failure").is_some_and(|t| t.is_empty() || t.strip_prefix(':').is_some_and(|n| n.parse::<u32>().is_ok()));
        if !ok {
            return Err(CommandError::Invalid { field: "再起動ポリシー", value: r.into() });
        }
        a.opt("--restart", r);
    }
    if let Some(p) = spec.pull.as_deref().filter(|p| !p.is_empty()) {
        if !["always", "missing", "never"].contains(&p) {
            return Err(CommandError::Invalid { field: "プル方針", value: p.into() });
        }
        a.opt("--pull", p);
    }
    a.flag(spec.rm, "--rm");
    if spec.gpus {
        a.opt("--gpus", "all");
    }
    for (name, v, flag) in [("CPU", &spec.cpus, "--cpus"), ("メモリ", &spec.memory, "--memory")] {
        if let Some(v) = v.as_deref().filter(|v| !v.is_empty()) {
            let ok = v.chars().all(|c| c.is_ascii_alphanumeric() || c == '.') && v.chars().next().is_some_and(|c| c.is_ascii_digit());
            if !ok {
                return Err(CommandError::Invalid { field: name, value: v.into() });
            }
            a.opt(flag, v);
        }
    }
    a.s(spec.image.as_str());
    for c in &spec.command {
        if !no_ctrl(c) {
            return Err(CommandError::Invalid { field: "コマンド", value: c.clone() });
        }
        a.s(c.as_str());
    }
    Ok(WslcCommand::new(CommandKind::Mutation, a.0))
}

// ---------- イメージ ----------

pub fn image_list() -> WslcCommand {
    WslcCommand::new(CommandKind::Query, Args::of(&["image", "list", "--format", "json", "--no-trunc"]).0)
}

pub fn image_inspect(image: &str) -> Result<WslcCommand, CommandError> {
    check_ref("イメージ", image)?;
    Ok(WslcCommand::new(CommandKind::Query, Args::of(&["image", "inspect", "--format", "json", image]).0))
}

pub fn image_pull(image: &str) -> Result<WslcCommand, CommandError> {
    check_ref("イメージ", image)?;
    Ok(WslcCommand::new(CommandKind::Job { build: false }, Args::of(&["image", "pull", image]).0))
}

pub fn image_push(image: &str) -> Result<WslcCommand, CommandError> {
    check_ref("イメージ", image)?;
    Ok(WslcCommand::new(CommandKind::Job { build: false }, Args::of(&["image", "push", image]).0))
}

pub fn image_tag(src: &str, target: &str) -> Result<WslcCommand, CommandError> {
    check_ref("元イメージ", src)?;
    check_ref("新タグ", target)?;
    Ok(WslcCommand::new(CommandKind::Mutation, Args::of(&["image", "tag", src, target]).0))
}

pub fn image_remove(images: &[String], force: bool) -> Result<WslcCommand, CommandError> {
    check_refs("イメージ", images)?;
    let mut a = Args::of(&["image", "remove"]);
    a.flag(force, "--force");
    a.0.extend(images.iter().map(OsString::from));
    Ok(WslcCommand::new(CommandKind::Mutation, a.0).with_targets(images))
}

pub fn image_prune(all: bool) -> WslcCommand {
    let mut a = Args::of(&["image", "prune", "--force"]);
    a.flag(all, "--all");
    WslcCommand::new(CommandKind::Mutation, a.0)
}

pub fn image_save(images: &[String], output: &str) -> Result<WslcCommand, CommandError> {
    check_refs("イメージ", images)?;
    check_free("出力先", output)?;
    let mut a = Args::of(&["image", "save"]);
    a.opt("--output", output);
    a.0.extend(images.iter().map(OsString::from));
    Ok(WslcCommand::new(CommandKind::Job { build: false }, a.0))
}

pub fn image_load(input: &str) -> Result<WslcCommand, CommandError> {
    check_free("入力元", input)?;
    Ok(WslcCommand::new(CommandKind::Job { build: false }, Args::of(&["image", "load", "--input", input]).0))
}

pub fn image_import(file: &str, name: Option<&str>) -> Result<WslcCommand, CommandError> {
    check_free("ファイル", file)?;
    let mut a = Args::of(&["image", "import", "--"]);
    a.s(file);
    if let Some(n) = name.filter(|n| !n.is_empty()) {
        check_ref("イメージ名", n)?;
        a.s(n);
    }
    Ok(WslcCommand::new(CommandKind::Job { build: false }, a.0))
}

/// ビルドに一時的に渡すシークレット。Dockerfile の `RUN --mount=type=secret,id=<id>` で受け取る。
#[derive(Debug, Clone, serde::Deserialize)]
pub struct BuildSecret {
    pub id: String,
    #[serde(flatten)]
    pub source: SecretSource,
}

#[derive(Debug, Clone, serde::Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SecretSource {
    /// この PC のファイル（絶対パス）
    File { path: String },
    /// 画面で入力した値
    Value { value: SecretText },
    /// 実行するユーザーの環境変数の名前
    Env { name: String },
}

/// 環境変数で渡す値の上限（UTF-16 の文字数）。Windows の上限 32,767 より少し小さくする。
const SECRET_MAX_UTF16: usize = 32_000;

/// `--secret` の値を作る。入力された値は `env` に積み、引数には変数名だけを書く。
fn secret_arg(s: &BuildSecret, index: usize, env: &mut Vec<(String, SecretText)>) -> Result<String, CommandError> {
    let id = &s.id;
    let bad = |reason| Err(CommandError::Secret { id: id.clone(), reason });
    match &s.source {
        SecretSource::File { path } => {
            check_file_path("シークレットのファイル", path)?;
            if path.contains('"') || path.rsplit(['\\', '/']).next().is_some_and(|f| f.contains(',')) {
                return bad("ファイル名に , と \" は使えません。名前を変えてください");
            }
            // `--secret` は CSV として解釈されるため、フォルダ名の `,` は項目ごと引用する
            let src = if path.contains(',') { format!("\"src={path}\"") } else { format!("src={path}") };
            Ok(format!("id={id},type=file,{src}"))
        }
        SecretSource::Value { value } => {
            let v = value.expose();
            if v.is_empty() {
                return bad("値を入力してください");
            }
            if v.contains('\0') {
                return bad("値に使えない文字（NUL）があります。ファイルで渡してください");
            }
            if v.encode_utf16().count() > SECRET_MAX_UTF16 {
                return bad("値が長すぎます。ファイルで渡してください");
            }
            let name = format!("{BUILD_SECRET_ENV_PREFIX}{index}");
            env.push((name.clone(), value.clone()));
            Ok(format!("id={id},type=env,env={name}"))
        }
        SecretSource::Env { name } => {
            let ok = name.chars().next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
                && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
            if !ok {
                return bad("環境変数の名前は英数字と _ で指定してください（値ではなく名前）");
            }
            // 入力した値を渡す変数と重なると、別のシークレットの値が渡る（Windows の変数名は大文字と小文字を区別しない）
            if name.to_ascii_uppercase().starts_with(BUILD_SECRET_ENV_PREFIX) {
                return bad("TSW_SECRET_ で始まる環境変数は TsumikiWin が使うため、指定できません");
            }
            Ok(format!("id={id},type=env,env={name}"))
        }
    }
}

fn check_secret_id(id: &str) -> Result<(), CommandError> {
    if id.is_empty() {
        return Err(CommandError::Empty { field: "シークレットの ID" });
    }
    let ok = id.len() <= 128 && !id.starts_with('-') && id.chars().all(|c| c.is_ascii_alphanumeric() || "_.-".contains(c));
    if ok {
        Ok(())
    } else {
        Err(CommandError::Invalid { field: "シークレットの ID", value: id.into() })
    }
}

#[derive(Debug, Clone, Default, serde::Deserialize)]
#[serde(default)]
pub struct BuildSpec {
    pub context: String,
    pub dockerfile: Option<String>,
    pub tags: Vec<String>,
    pub build_args: Vec<String>,
    pub target: Option<String>,
    pub no_cache: bool,
    pub pull: bool,
    pub secrets: Vec<BuildSecret>,
}

fn is_absolute(path: &str) -> bool {
    let b = path.as_bytes();
    let drive = b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && matches!(b[2], b'\\' | b'/');
    drive || path.starts_with("\\\\") || path.starts_with('/')
}

pub fn image_build(spec: &BuildSpec) -> Result<WslcCommand, CommandError> {
    check_free("フォルダ", &spec.context)?;
    if !is_absolute(&spec.context) {
        return Err(CommandError::Invalid { field: "フォルダ（絶対パスで指定）", value: spec.context.clone() });
    }
    let mut a = Args::of(&["image", "build", "--progress", "plain"]);
    for t in &spec.tags {
        check_ref("タグ", t)?;
        a.opt("-t", t);
    }
    if let Some(f) = spec.dockerfile.as_deref().filter(|f| !f.is_empty()) {
        check_free("Dockerfile", f)?;
        // wslc は相対パスを実行時のフォルダから探すため、ビルドするフォルダからの絶対パスにする
        if is_absolute(f) {
            a.opt("-f", f);
        } else {
            let sep = if spec.context.starts_with('/') { '/' } else { '\\' };
            a.opt("-f", &format!("{}{sep}{f}", spec.context.trim_end_matches(['\\', '/'])));
        }
    }
    spec.build_args.iter().try_for_each(|e| check_env(e))?;
    a.many("--build-arg", &spec.build_args);
    if let Some(t) = spec.target.as_deref().filter(|t| !t.is_empty()) {
        check_name("ターゲット", t)?;
        a.opt("--target", t);
    }
    a.flag(spec.no_cache, "--no-cache").flag(spec.pull, "--pull");
    let mut env = vec![];
    for (i, s) in spec.secrets.iter().enumerate() {
        check_secret_id(&s.id)?;
        if spec.secrets[..i].iter().any(|x| x.id == s.id) {
            return Err(CommandError::Secret { id: s.id.clone(), reason: "同じ ID が 2 つあります" });
        }
        a.opt("--secret", &secret_arg(s, i, &mut env)?);
    }
    // wslc は `--` を位置引数として扱うため付けない。フォルダは絶対パスなのでオプションと紛れない
    a.s(spec.context.as_str());
    let mut cmd = WslcCommand::new(CommandKind::Job { build: true }, a.0);
    cmd.secret_env = env;
    Ok(cmd)
}

// ---------- エクスポート先のパス・ボリュームの書き出しと取り込み ----------

/// ボリュームの tar 化に使う補助コンテナの既定イメージ。
pub const HELPER_IMAGE: &str = "alpine:latest";

/// エクスポート先・インポート元のファイル。絶対パス（`C:\…`、`\\server\…`、`/…`）のファイル名まで指定する。
pub fn check_file_path(field: &'static str, path: &str) -> Result<(), CommandError> {
    check_free(field, path)?;
    let b = path.as_bytes();
    let drive = b.len() > 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && matches!(b[2], b'\\' | b'/');
    let absolute = drive || path.starts_with("\\\\") || path.starts_with('/');
    if !absolute || path.ends_with(['\\', '/']) {
        return Err(CommandError::Invalid { field, value: path.into() });
    }
    Ok(())
}

/// `--volume` に渡すため、フォルダとファイル名に分ける（フォルダに `:` があると区切りと区別できない）。
fn split_file_path(field: &'static str, path: &str) -> Result<(String, String), CommandError> {
    check_file_path(field, path)?;
    let invalid = || CommandError::Invalid { field, value: path.into() };
    let i = path.rfind(['\\', '/']).ok_or_else(invalid)?;
    let (mut dir, file) = (path[..i].to_string(), path[i + 1..].to_string());
    // ドライブ直下・ルート直下は区切りを残す
    if dir.is_empty() || dir.ends_with(':') {
        dir.push_str(&path[i..=i]);
    }
    if dir.char_indices().any(|(i, c)| c == ':' && i != 1) || file.contains(':') {
        return Err(invalid());
    }
    Ok((dir, file))
}

/// ボリュームの中身を tar に書き出す。wslc に volume export はないため、補助コンテナで `tar` を実行する。
/// 非 detach なので終了コードは `tar` のものになる。
pub fn volume_export(name: &str, output: &str, image: &str) -> Result<WslcCommand, CommandError> {
    check_plain_volume(name)?;
    check_ref("補助イメージ", image)?;
    let (dir, file) = split_file_path("出力先", output)?;
    let mut a = Args::of(&["container", "run", "--rm"]);
    a.opt("--volume", &format!("{name}:/tsw-volume:ro")).opt("--volume", &format!("{dir}:/tsw-backup"));
    a.s(image).s("tar").s("-cf").s(format!("/tsw-backup/{file}")).s("-C").s("/tsw-volume").s(".");
    Ok(WslcCommand::new(CommandKind::Job { build: false }, a.0))
}

/// ボリュームのバックアップ（スケジュール実行）。`<フォルダ>/<ボリューム>-<日時>.tar` に書き出す。
///
/// - 途中のファイルは `.part` とし、`tar` が成功したときだけ名前を変える（不完全なものを残さない・世代に数えない）
/// - 同じ秒に同じ出力先へ重ねて実行されたら、後のほうを失敗にする（`.part` を排他的に作る。既にあるファイルは上書きしない）
/// - `keep` が 1 以上なら、書き出しに成功した後、同じボリュームのバックアップのうち新しい `keep` 個以外を消す。
///   消すのはこの関数が付ける名前と一致するファイルだけ。補助コンテナ（利用者本人の権限）の中で行う
/// - `stamp` は `YYYYMMDD-HHMMSS`。戻り値は（コマンド、書き出すファイルのパス）
pub fn volume_backup(name: &str, dir: &str, stamp: &str, keep: u32, image: &str) -> Result<(WslcCommand, String), CommandError> {
    check_plain_volume(name)?;
    check_name("日時", stamp)?;
    check_ref("補助イメージ", image)?;
    let sep = if dir.starts_with('/') { '/' } else { '\\' };
    let path = format!("{}{sep}{name}-{stamp}.tar", dir.trim_end_matches(['\\', '/']));
    let (dir, file) = split_file_path("出力先", &path)?;
    // name・stamp は英数字と `_.-` だけなので、シェルで特別な意味を持たない
    let mut script = format!(
        "f=/tsw-backup/{file}; (set -C; : > $f.part) || exit 1; \
         [ ! -e $f ] && tar -cf $f.part -C /tsw-volume . && mv $f.part $f || {{ rm -f $f.part; exit 1; }}; ls -l $f"
    );
    if keep > 0 {
        let re = format!("^{}-[0-9]{{8}}-[0-9]{{6}}[.]tar$", name.replace('.', "[.]"));
        script += &format!(
            "; cd /tsw-backup && ls | grep -E '{re}' | sort -r | tail -n +{} | while read o; do rm -- $o && echo removed $o; done",
            u64::from(keep) + 1
        );
    }
    let mut a = Args::of(&["container", "run", "--rm"]);
    a.opt("--volume", &format!("{name}:/tsw-volume:ro")).opt("--volume", &format!("{dir}:/tsw-backup"));
    a.s(image).s("/bin/sh").s("-c").s(script);
    Ok((WslcCommand::new(CommandKind::Job { build: false }, a.0), path))
}

/// tar をボリュームに展開する（同名のファイルは上書き）。
pub fn volume_import(name: &str, input: &str, image: &str) -> Result<WslcCommand, CommandError> {
    check_plain_volume(name)?;
    check_ref("補助イメージ", image)?;
    let (dir, file) = split_file_path("入力元", input)?;
    let mut a = Args::of(&["container", "run", "--rm"]);
    a.opt("--volume", &format!("{name}:/tsw-volume")).opt("--volume", &format!("{dir}:/tsw-backup:ro"));
    a.s(image).s("tar").s("-xf").s(format!("/tsw-backup/{file}")).s("-C").s("/tsw-volume");
    Ok(WslcCommand::new(CommandKind::Job { build: false }, a.0))
}

// ---------- コンテナで共有するシークレット ----------

/// ビルドのシークレットの、入力した値を渡す子プロセスの環境変数の先頭。
const BUILD_SECRET_ENV_PREFIX: &str = "TSW_SECRET_";
/// シークレット 1 件を入れるボリュームの名前の先頭。
pub const SECRET_VOLUME_PREFIX: &str = "tsw-secret-";
/// コンテナの中では `/run/secrets/<名前>/value` に置く。
pub const SECRET_DIR: &str = "/run/secrets";
/// 値の上限。
const SECRET_FILE_MAX: usize = 64 * 1024;

/// ボリュームとしての作成・書き出し・取り込みで使う名前。値が平文のファイルになるため、シークレットは断る。
fn check_plain_volume(name: &str) -> Result<(), CommandError> {
    check_name("ボリューム名", name)?;
    match name.strip_prefix(SECRET_VOLUME_PREFIX) {
        Some(id) => Err(CommandError::Secret {
            id: id.into(),
            reason: "シークレットはボリュームとしては扱えません。「シークレット」の画面を使ってください",
        }),
        None => Ok(()),
    }
}

/// シークレットの名前 → ボリューム名。
pub fn secret_volume(name: &str) -> Result<String, CommandError> {
    check_name("シークレットの名前", name)?;
    if name.len() > 64 {
        return Err(CommandError::Invalid { field: "シークレットの名前（64 文字まで）", value: name.into() });
    }
    Ok(format!("{SECRET_VOLUME_PREFIX}{name}"))
}

/// ボリューム名、または `--volume` の値（`元:先[:ro]`）→ シークレットの名前。シークレットでなければ `None`。
pub fn secret_name(volume: &str) -> Option<&str> {
    volume.strip_prefix(SECRET_VOLUME_PREFIX)?.split(':').next().filter(|n| !n.is_empty())
}

/// シークレットの `--volume` の値。ほかのコンテナから書き換えられないよう、必ず読み取り専用にする。
pub fn secret_mount(name: &str) -> Result<String, CommandError> {
    Ok(format!("{}:{SECRET_DIR}/{name}:ro", secret_volume(name)?))
}

/// シークレットの値をボリュームに書く（新規・変更とも）。補助コンテナに標準入力で渡すため、引数にもログにも値は出ない。
///
/// - 1 行目に長さを付け、最後まで届いたときだけ `mv` で置き換える（途中で切れた値を使わせない）
/// - コンテナはフォルダごとマウントするため、使用中のコンテナからも新しい値が見える
/// - root 以外で動くアプリも読めるように 0444 にする（Docker のシークレットと同じ）
pub fn secret_write(name: &str, value: &SecretText, image: &str) -> Result<WslcCommand, CommandError> {
    let volume = secret_volume(name)?;
    check_ref("補助イメージ", image)?;
    let bad = |reason| Err(CommandError::Secret { id: name.into(), reason });
    let v = value.expose().as_bytes();
    if v.is_empty() {
        return bad("値を入力してください");
    }
    if v.len() > SECRET_FILE_MAX {
        return bad("値は 64 KB までです");
    }
    const SCRIPT: &str = "cd /tsw-secret || exit 1; rm -f .new.*; f=$(mktemp .new.XXXXXX) || exit 1; \
         read -r n && cat > $f && [ \"$(wc -c < $f)\" -eq \"$n\" ] && chmod 444 $f && mv -f $f value || \
         { rm -f $f; echo 'the secret was not fully received' >&2; exit 1; }";
    let mut a = Args::of(&["container", "run", "--rm", "--interactive"]);
    a.opt("--volume", &format!("{volume}:/tsw-secret"));
    a.s(image).s("/bin/sh").s("-c").s(SCRIPT);
    let mut cmd = WslcCommand::new(CommandKind::Mutation, a.0);
    let head = format!("{}\n", v.len());
    let mut stdin = Zeroizing::new(Vec::with_capacity(head.len() + v.len()));
    stdin.extend_from_slice(head.as_bytes());
    stdin.extend_from_slice(v);
    cmd.stdin = Some(stdin);
    // 初回は補助イメージの取得を待つ
    cmd.timeout = Some(Duration::from_secs(300));
    Ok(cmd)
}

// ---------- ボリューム・ネットワーク ----------

pub fn volume_list() -> WslcCommand {
    WslcCommand::new(CommandKind::Query, Args::of(&["volume", "list", "--format", "json"]).0)
}
pub fn volume_inspect(name: &str) -> Result<WslcCommand, CommandError> {
    check_ref("ボリューム", name)?;
    Ok(WslcCommand::new(CommandKind::Query, Args::of(&["volume", "inspect", "--format", "json", name]).0))
}
pub fn volume_create(name: &str) -> Result<WslcCommand, CommandError> {
    check_name("ボリューム名", name)?;
    Ok(WslcCommand::new(CommandKind::Mutation, Args::of(&["volume", "create", name]).0))
}
pub fn volume_remove(names: &[String]) -> Result<WslcCommand, CommandError> {
    check_refs("ボリューム", names)?;
    let mut a = Args::of(&["volume", "remove"]);
    a.0.extend(names.iter().map(OsString::from));
    Ok(WslcCommand::new(CommandKind::Mutation, a.0).with_targets(names))
}
pub fn volume_prune(all: bool) -> WslcCommand {
    let mut a = Args::of(&["volume", "prune", "--force"]);
    a.flag(all, "--all");
    WslcCommand::new(CommandKind::Mutation, a.0)
}

pub fn network_list() -> WslcCommand {
    WslcCommand::new(CommandKind::Query, Args::of(&["network", "list", "--format", "json"]).0)
}
pub fn network_inspect(name: &str) -> Result<WslcCommand, CommandError> {
    check_ref("ネットワーク", name)?;
    Ok(WslcCommand::new(CommandKind::Query, Args::of(&["network", "inspect", "--format", "json", name]).0))
}
pub fn network_create(name: &str) -> Result<WslcCommand, CommandError> {
    check_name("ネットワーク名", name)?;
    Ok(WslcCommand::new(CommandKind::Mutation, Args::of(&["network", "create", name]).0))
}
pub fn network_remove(names: &[String]) -> Result<WslcCommand, CommandError> {
    check_refs("ネットワーク", names)?;
    let mut a = Args::of(&["network", "remove"]);
    a.0.extend(names.iter().map(OsString::from));
    Ok(WslcCommand::new(CommandKind::Mutation, a.0).with_targets(names))
}
pub fn network_prune() -> WslcCommand {
    WslcCommand::new(CommandKind::Mutation, Args::of(&["network", "prune", "--force"]).0)
}
pub fn network_connect(network: &str, container: &str, connect: bool) -> Result<WslcCommand, CommandError> {
    check_ref("ネットワーク", network)?;
    check_ref("コンテナ", container)?;
    let sub = if connect { "connect" } else { "disconnect" };
    Ok(WslcCommand::new(CommandKind::Mutation, Args::of(&["network", sub, network, container]).0))
}

// ---------- レジストリ・システム ----------

/// パスワードは標準入力で渡す（コマンドラインに載せない、6.9 節）。
pub fn registry_login(server: &str, username: &str, password: Zeroizing<String>) -> Result<WslcCommand, CommandError> {
    check_ref("サーバ", server)?;
    check_ref("ユーザー名", username)?;
    let mut a = Args::of(&["registry", "login", "--username"]);
    a.s(username).s("--password-stdin").s(server);
    let mut c = WslcCommand::new(CommandKind::Mutation, a.0);
    c.stdin = Some(Zeroizing::new(password.as_bytes().to_vec()));
    Ok(c)
}
pub fn registry_logout(server: &str) -> Result<WslcCommand, CommandError> {
    check_ref("サーバ", server)?;
    Ok(WslcCommand::new(CommandKind::Mutation, Args::of(&["registry", "logout", server]).0))
}

pub fn system_info() -> WslcCommand {
    WslcCommand::new(CommandKind::Query, Args::of(&["system", "info", "--format", "json"]).0)
}
pub fn version() -> WslcCommand {
    WslcCommand::new(CommandKind::Query, Args::of(&["version", "--format", "json"]).0)
}
pub fn system_events() -> WslcCommand {
    WslcCommand::new(CommandKind::Stream, Args::of(&["system", "events", "--format", "json"]).0)
}
pub fn session_list() -> WslcCommand {
    WslcCommand::new(CommandKind::Query, Args::of(&["system", "session", "list"]).0)
}
pub fn session_terminate(name: &str) -> Result<WslcCommand, CommandError> {
    check_ref("セッション", name)?;
    Ok(WslcCommand::new(CommandKind::Mutation, Args::of(&["system", "session", "terminate", name]).0))
}
pub fn settings_reset() -> WslcCommand {
    WslcCommand::new(CommandKind::Mutation, Args::of(&["settings", "reset"]).0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strs(c: &WslcCommand) -> Vec<String> {
        c.args.iter().map(|a| a.to_string_lossy().into_owned()).collect()
    }
    fn ids(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn volume_with_surrounding_space_is_rejected() {
        let spec = |v: &str| RunSpec { image: "a".into(), volumes: vec![v.into()], ..Default::default() };
        assert!(container_run(&spec("data:/data"), false).is_ok());
        assert!(container_run(&spec(" tsw-secret-a:/x"), false).is_err());
    }

    #[test]
    fn list_uses_canonical_names() {
        assert_eq!(strs(&container_list(true)), ["container", "list", "--format", "json", "--no-trunc", "--all"]);
        assert_eq!(strs(&container_list(false)).last().unwrap(), "--no-trunc");
        assert_eq!(strs(&image_list()), ["image", "list", "--format", "json", "--no-trunc"]);
    }

    #[test]
    fn stop_restart_remove() {
        let c = container_action(ContainerAction::Stop, &ids(&["a", "b"]), false, false, 10).unwrap();
        assert_eq!(strs(&c), ["container", "stop", "--time", "10", "a", "b"]);
        assert_eq!(c.targets, ["a", "b"]);
        assert_eq!(c.timeout, Some(Duration::from_secs(120)));
        let c = container_action(ContainerAction::Restart, &ids(&["a"]), false, false, 5).unwrap();
        assert_eq!(strs(&c), ["container", "restart", "--timeout", "5", "a"]);
        let c = container_action(ContainerAction::Remove, &ids(&["a"]), true, true, 0).unwrap();
        assert_eq!(strs(&c), ["container", "remove", "--force", "--volumes", "a"]);
    }

    #[test]
    fn rejects_injection_in_ids() {
        for bad in ["--all", "-f", "a b", "a\nb", ""] {
            assert!(container_inspect(bad).is_err(), "{bad:?}");
            assert!(container_action(ContainerAction::Start, &ids(&[bad]), false, false, 1).is_err());
            assert!(image_pull(bad).is_err());
        }
        // シェルメタ文字は引数として渡るだけで解釈されない（検証は通り得るが、起動側が引用する）
        assert!(container_inspect("a;b&c\"d").is_ok());
        assert!(container_action(ContainerAction::Start, &[], false, false, 1).is_err());
    }

    #[test]
    fn display_redacted_hides_env_values() {
        let spec = RunSpec { image: "nginx".into(), env: ids(&["TOKEN=abc", "B=2"]), ..Default::default() };
        let d = container_run(&spec, false).unwrap().display_redacted();
        assert!(d.contains("--env \"TOKEN=***\""), "{d}");
        assert!(d.contains("nginx"), "{d}");
        assert!(!d.contains("abc"), "{d}");
    }

    #[test]
    fn run_builds_detach_and_options() {
        let spec = RunSpec {
            image: "nginx".into(),
            name: Some("web".into()),
            ports: ids(&["8080:80/tcp"]),
            volumes: ids(&["data:/data"]),
            env: ids(&["A=1"]),
            restart: Some("on-failure:3".into()),
            pull: Some("missing".into()),
            rm: true,
            gpus: true,
            cpus: Some("1.5".into()),
            memory: Some("512m".into()),
            command: ids(&["sleep", "10"]),
        };
        let c = container_run(&spec, false).unwrap();
        assert_eq!(
            strs(&c),
            [
                "container",
                "run",
                "--detach",
                "--name",
                "web",
                "--publish",
                "8080:80/tcp",
                "--volume",
                "data:/data",
                "--env",
                "A=1",
                "--restart",
                "on-failure:3",
                "--pull",
                "missing",
                "--rm",
                "--gpus",
                "all",
                "--cpus",
                "1.5",
                "--memory",
                "512m",
                "nginx",
                "sleep",
                "10"
            ]
        );
        assert!(c.display().starts_with("wslc container run --detach"));
        assert_eq!(strs(&container_run(&spec, true).unwrap())[1], "create");
        assert!(!strs(&container_run(&spec, true).unwrap()).contains(&"--detach".to_string()));
    }

    #[test]
    fn run_validation() {
        let base = RunSpec { image: "nginx".into(), ..Default::default() };
        let mut s = base.clone();
        s.ports = ids(&["0:80"]);
        assert!(container_run(&s, false).is_err());
        s.ports = ids(&["80:70000"]);
        assert!(container_run(&s, false).is_err());
        s.ports = ids(&["127.0.0.1:80:80/udp"]);
        assert!(container_run(&s, false).is_ok());
        s.ports = ids(&["80"]);
        assert!(container_run(&s, false).is_err());
        let mut s = base.clone();
        s.env = ids(&["NOEQ"]);
        assert!(container_run(&s, false).is_err());
        let mut s = base.clone();
        s.name = Some("-bad".into());
        assert!(container_run(&s, false).is_err());
        let mut s = base.clone();
        s.restart = Some("sometimes".into());
        assert!(container_run(&s, false).is_err());
        let mut s = base;
        s.image = "--privileged".into();
        assert!(container_run(&s, false).is_err());
    }

    #[test]
    fn exec_shell_restricted() {
        assert_eq!(strs(&container_exec("a", "/bin/sh").unwrap()), ["container", "exec", "--interactive", "--tty", "a", "/bin/sh"]);
        assert!(container_exec("a", "rm -rf /").is_err());
    }

    #[test]
    fn exec_line_is_one_argument() {
        let c = container_exec_line("db", " pg_dump \"a b\" > /x; echo $? ").unwrap();
        assert_eq!(strs(&c), ["container", "exec", "db", "/bin/sh", "-c", "pg_dump \"a b\" > /x; echo $?"]);
        for (id, line) in [("--all", "ls"), ("", "ls"), ("db", " "), ("db", "a\nb")] {
            assert!(container_exec_line(id, line).is_err(), "{id:?} {line:?}");
        }
    }

    #[test]
    fn logs_follow_is_stream() {
        let c = container_logs("a", true, 1000, true).unwrap();
        assert_eq!(c.kind, CommandKind::Stream);
        assert_eq!(c.timeout, None);
        assert_eq!(strs(&c), ["container", "logs", "--follow", "--timestamps", "--tail", "1000", "a"]);
        assert_eq!(container_logs("a", false, 10, false).unwrap().kind, CommandKind::Query);
    }

    #[test]
    fn login_password_not_in_args() {
        let c = registry_login("ghcr.io", "me", Zeroizing::new("s3cret".into())).unwrap();
        assert!(!strs(&c).iter().any(|a| a.contains("s3cret")));
        assert_eq!(c.stdin.as_ref().unwrap().as_slice(), b"s3cret");
        assert!(strs(&c).contains(&"--password-stdin".to_string()));
    }

    #[test]
    fn build_args() {
        let spec = BuildSpec {
            context: r"C:\src\app".into(),
            dockerfile: Some("Dockerfile".into()),
            tags: ids(&["app:1", "app:latest"]),
            build_args: ids(&["K=V"]),
            target: Some("prod".into()),
            no_cache: true,
            pull: true,
            secrets: vec![],
        };
        let c = image_build(&spec).unwrap();
        let s = strs(&c);
        assert_eq!(&s[..4], ["image", "build", "--progress", "plain"]);
        // wslc は `--` を位置引数として扱うため、付けるとフォルダの指定が崩れる
        assert!(!s.contains(&"--".to_string()));
        assert_eq!(s.last().unwrap(), r"C:\src\app");
        assert!(s.windows(2).any(|w| w == ["-f", r"C:\src\app\Dockerfile"]));
        for bad in ["", "app", "--output=x", "-"] {
            assert!(image_build(&BuildSpec { context: bad.into(), ..Default::default() }).is_err(), "{bad:?}");
        }
        assert_eq!(c.kind, CommandKind::Job { build: true });
        assert_eq!(c.timeout, Some(Duration::from_secs(7200)));
    }

    fn build_with(secrets: serde_json::Value) -> Result<WslcCommand, CommandError> {
        image_build(&serde_json::from_value(serde_json::json!({ "context": r"C:\src", "secrets": secrets })).unwrap())
    }

    #[test]
    fn build_secrets_never_put_values_in_args_or_debug() {
        let c = build_with(serde_json::json!([
            { "id": "cred", "type": "file", "path": r"C:\a,b\cred.txt" },
            { "id": "key", "type": "value", "value": "himitsu\nline2" },
            { "id": "tok", "type": "env", "name": "MY_TOKEN" },
        ]))
        .unwrap();
        let s = strs(&c);
        let got: Vec<&str> = s.windows(2).filter(|w| w[0] == "--secret").map(|w| w[1].as_str()).collect();
        assert_eq!(got, [r#"id=cred,type=file,"src=C:\a,b\cred.txt""#, "id=key,type=env,env=TSW_SECRET_1", "id=tok,type=env,env=MY_TOKEN"]);
        assert_eq!(c.secret_env.len(), 1);
        assert_eq!((c.secret_env[0].0.as_str(), c.secret_env[0].1.expose()), ("TSW_SECRET_1", "himitsu\nline2"));
        for shown in [format!("{c:?}"), c.display(), c.display_redacted()] {
            assert!(!shown.contains("himitsu"), "{shown}");
        }
    }

    #[test]
    fn build_secret_env_prefix_is_reserved() {
        for name in ["TSW_SECRET_0", "tsw_secret_1"] {
            let v = serde_json::json!([{ "id": "a", "type": "value", "value": "x" }, { "id": "b", "type": "env", "name": name }]);
            assert!(build_with(v).is_err(), "{name}");
        }
        assert!(build_with(serde_json::json!([{ "id": "b", "type": "env", "name": "MY_TSW_SECRET_0" }])).is_ok());
    }

    #[test]
    fn build_secrets_reject_bad_input() {
        let value = |id: &str, v: &str| serde_json::json!([{ "id": id, "type": "value", "value": v }]);
        for id in ["", "-x", "a,src=/etc/passwd", "a=b", "a b"] {
            assert!(build_with(value(id, "secret")).is_err(), "{id:?}");
        }
        assert!(build_with(value("a", "")).is_err());
        let e = build_with(value("a", "himitsu\0")).unwrap_err().to_string();
        assert!(!e.contains("himitsu"), "{e}");
        assert!(build_with(value("a", &"x".repeat(SECRET_MAX_UTF16 + 1))).is_err());
        for path in ["cred.txt", r"C:\dir\", r"C:\dir\a,b.txt", "C:\\a\"b\\c"] {
            assert!(build_with(serde_json::json!([{ "id": "a", "type": "file", "path": path }])).is_err(), "{path:?}");
        }
        for name in ["", "A,id=x", "A=B", "1A"] {
            assert!(build_with(serde_json::json!([{ "id": "a", "type": "env", "name": name }])).is_err(), "{name:?}");
        }
        let twice = serde_json::json!([{ "id": "a", "type": "env", "name": "A" }, { "id": "a", "type": "env", "name": "B" }]);
        assert!(build_with(twice).is_err());
    }

    #[test]
    fn shared_secret_is_written_through_stdin() {
        let c = secret_write("db_password", &SecretText::new("値\nhimitsu".into()), HELPER_IMAGE).unwrap();
        assert!(strs(&c).windows(2).any(|w| w == ["--volume", "tsw-secret-db_password:/tsw-secret"]));
        assert!(!c.display().contains("himitsu"));
        assert_eq!(c.stdin.as_ref().unwrap().as_slice(), "11\n値\nhimitsu".as_bytes());
        for name in ["", "-x", "a:b", "a/b", &"x".repeat(65)] {
            assert!(secret_write(name, &SecretText::new("v".into()), HELPER_IMAGE).is_err(), "{name:?}");
        }
        assert!(secret_write("a", &SecretText::new(String::new()), HELPER_IMAGE).is_err());
        assert!(secret_write("a", &SecretText::new("x".repeat(SECRET_FILE_MAX + 1)), HELPER_IMAGE).is_err());
        assert!(volume_export("tsw-secret-a", "C:\\b\\a.tar", HELPER_IMAGE).is_err());
        assert!(volume_import("tsw-secret-a", "C:\\b\\a.tar", HELPER_IMAGE).is_err());
        assert!(volume_backup("tsw-secret-a", "C:\\b", "20261223-030000", 0, HELPER_IMAGE).is_err());
        assert_eq!(secret_name("tsw-secret-a:/run/secrets/a:ro"), Some("a"));
        assert_eq!((secret_name("tsw-secret-a"), secret_name("data:/x"), secret_name("tsw-secret-")), (Some("a"), None, None));
    }

    /// 補助コンテナのスクリプトを、手元の sh で実際に動かして確かめる。
    #[cfg(unix)]
    #[test]
    fn shared_secret_script_replaces_only_complete_values() {
        use std::io::Write;
        let dir = std::env::temp_dir().join(format!("tsw-secret-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let run = |stdin: &[u8]| {
            let c = secret_write("a", &SecretText::new("x".into()), HELPER_IMAGE).unwrap();
            let script = strs(&c).pop().unwrap().replace("/tsw-secret", dir.to_str().unwrap());
            let mut p = std::process::Command::new("sh")
                .args(["-c", &script])
                .stdin(std::process::Stdio::piped())
                .stderr(std::process::Stdio::null())
                .spawn()
                .unwrap();
            p.stdin.take().unwrap().write_all(stdin).unwrap();
            p.wait().unwrap().success()
        };
        let first = secret_write("a", &SecretText::new("一\n二\n".into()), HELPER_IMAGE).unwrap();
        assert!(run(first.stdin.as_ref().unwrap()));
        assert_eq!(std::fs::read_to_string(dir.join("value")).unwrap(), "一\n二\n");
        assert!(!run(b"10\nshort"), "途中で切れた値");
        assert_eq!(std::fs::read_to_string(dir.join("value")).unwrap(), "一\n二\n");
        assert!(run(b"3\nnew"));
        assert_eq!(std::fs::read_to_string(dir.join("value")).unwrap(), "new");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "一時ファイルを残さない");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn redactor_masks_values_per_line() {
        let c = build_with(serde_json::json!([
            { "id": "a", "type": "value", "value": "pass" },
            { "id": "b", "type": "value", "value": "password1\n  second-line \nabc" },
        ]))
        .unwrap();
        let r = Redactor::new(&c);
        assert_eq!(r.apply("#5 0.1 password1 pass".into()), "#5 0.1 *** ***");
        assert_eq!(r.apply("#5 second-line".into()), "#5 ***");
        assert_eq!(r.apply("abc は短いのでそのまま".into()), "abc は短いのでそのまま");
        assert!(!format!("{r:?}").contains("pass"));
    }

    #[test]
    fn misc_commands() {
        assert_eq!(strs(&image_prune(true)), ["image", "prune", "--force", "--all"]);
        assert_eq!(strs(&container_prune()), ["container", "prune", "--force"]);
        assert_eq!(strs(&version()), ["version", "--format", "json"]);
        assert_eq!(strs(&network_connect("n", "c", false).unwrap()), ["network", "disconnect", "n", "c"]);
        assert!(volume_create("bad name").is_err());
        assert_eq!(strs(&container_cp("-x", "c:/y").unwrap())[..3], ["container", "cp", "--"]);
    }

    #[test]
    fn volume_backup_args() {
        let (c, path) = volume_backup("db.data", "C:\\backup\\", "20261223-030000", 0, HELPER_IMAGE).unwrap();
        assert_eq!(path, "C:\\backup\\db.data-20261223-030000.tar");
        let s = strs(&c);
        assert_eq!(s[..7], ["container", "run", "--rm", "--volume", "db.data:/tsw-volume:ro", "--volume", "C:\\backup:/tsw-backup"]);
        assert_eq!(s[7..10], ["alpine:latest", "/bin/sh", "-c"]);
        assert!(!s[10].contains("removed"));
        assert_eq!(volume_backup("d", "C:\\", "1", 0, "a").unwrap().1, "C:\\d-1.tar");
        for (name, dir) in [("a b", "/x"), ("-a", "/x"), ("a;b", "/x"), ("a", "x"), ("a", ""), ("a", "/x\ny")] {
            assert!(volume_backup(name, dir, "1", 0, HELPER_IMAGE).is_err(), "{name:?} {dir:?}");
        }
    }

    /// 補助コンテナで動かすスクリプトを、実際のシェルで確かめる。
    #[cfg(unix)]
    #[test]
    fn volume_backup_script_keeps_generations() {
        let root = std::env::temp_dir().join(format!("tswgen-{}", std::process::id()));
        let (vol, out) = (root.join("vol"), root.join("out"));
        std::fs::create_dir_all(&vol).unwrap();
        std::fs::create_dir_all(&out).unwrap();
        std::fs::write(vol.join("a.txt"), "x").unwrap();
        let old = ["db-20260101-000000.tar", "db-20260102-000000.tar", "db-20260103-000000.tar"];
        for n in old.iter().chain(&["db-memo.tar", "dbx-20260101-000000.tar"]) {
            std::fs::write(out.join(n), "").unwrap();
        }
        let run = |vol: &std::path::Path, stamp: &str| {
            let (c, _) = volume_backup("db", "/x", stamp, 2, HELPER_IMAGE).unwrap();
            let script = strs(&c)[10].replace("/tsw-volume", vol.to_str().unwrap()).replace("/tsw-backup", out.to_str().unwrap());
            std::process::Command::new("sh").arg("-c").arg(script).output().unwrap().status.success()
        };
        let files = || {
            let mut v: Vec<_> = std::fs::read_dir(&out).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
            v.sort();
            v
        };
        // 失敗したときは、途中のファイルを残さず、古い世代も消さない
        assert!(!run(&root.join("none"), "20260104-000000"));
        assert_eq!(files().len(), 5);
        assert!(run(&vol, "20260104-000000"));
        assert_eq!(files(), ["db-20260103-000000.tar", "db-20260104-000000.tar", "db-memo.tar", "dbx-20260101-000000.tar"]);
        // 同じ名前のバックアップがある・書き出し中のときは失敗し、どちらのファイルにも触れない
        assert!(!run(&vol, "20260104-000000"));
        assert!(std::fs::metadata(out.join("db-20260104-000000.tar")).unwrap().len() > 0);
        std::fs::write(out.join("db-20260105-000000.tar.part"), "writing").unwrap();
        assert!(!run(&vol, "20260105-000000"));
        assert_eq!(std::fs::read(out.join("db-20260105-000000.tar.part")).unwrap(), b"writing");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn volume_export_import_args() {
        let e = volume_export("data", "C:\\backup\\data.tar", HELPER_IMAGE).unwrap();
        assert_eq!(
            e.args,
            [
                "container",
                "run",
                "--rm",
                "--volume",
                "data:/tsw-volume:ro",
                "--volume",
                "C:\\backup:/tsw-backup",
                "alpine:latest",
                "tar",
                "-cf",
                "/tsw-backup/data.tar",
                "-C",
                "/tsw-volume",
                "."
            ]
        );
        let i = volume_import("data", "C:\\data.tar", HELPER_IMAGE).unwrap();
        assert_eq!(
            i.args,
            [
                "container",
                "run",
                "--rm",
                "--volume",
                "data:/tsw-volume",
                "--volume",
                "C:\\:/tsw-backup:ro",
                "alpine:latest",
                "tar",
                "-xf",
                "/tsw-backup/data.tar",
                "-C",
                "/tsw-volume"
            ]
        );
        for bad in ["", "data.tar", "-o", "C:\\backup\\", "/a:b/x.tar", "/x\n.tar"] {
            assert!(volume_export("data", bad, HELPER_IMAGE).is_err(), "{bad}");
        }
        assert!(volume_export("/etc", "/x.tar", HELPER_IMAGE).is_err());
        assert!(volume_export("data", "/x.tar", "-v").is_err());
    }

    /// リポジトリの `templates/*.json` が、そのまま実行できる設定になっている。
    #[test]
    fn template_files_are_valid() {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../templates");
        let mut count = 0;
        for f in std::fs::read_dir(dir).unwrap().map(|f| f.unwrap().path()).filter(|p| p.extension().is_some_and(|e| e == "json")) {
            let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&f).unwrap()).unwrap();
            for k in v["spec"].as_object().unwrap().keys() {
                let known = ["image", "name", "ports", "volumes", "env", "restart", "command", "cpus", "memory", "gpus", "rm"]
                    .contains(&k.as_str());
                assert!(known, "{f:?}: {k}");
            }
            let spec: RunSpec = serde_json::from_value(v["spec"].clone()).unwrap();
            container_run(&spec, false).unwrap_or_else(|e| panic!("{f:?}: {e}"));
            assert_eq!(f.file_stem().unwrap().to_str(), v["name"].as_str());
            // 環境変数で指すシークレットのファイルは、マウントしておく
            for n in spec.env.iter().filter_map(|e| e.split_once("=/run/secrets/")?.1.strip_suffix("/value")) {
                assert!(spec.volumes.contains(&format!("{SECRET_VOLUME_PREFIX}{n}:/run/secrets/{n}:ro")), "{f:?}: {n}");
            }
            count += 1;
        }
        assert!(count > 0);
    }
}

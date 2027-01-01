//! TsumikiWin Web UI（Leptos CSR、設計書 6 章）。

mod api;
mod charts;
mod console;
mod data;
mod image_build;
mod map;
mod pages;
mod ports;
mod remote;
mod schedule;
mod secrets;
mod terminal;
mod unattended;
mod update;
mod worker;

use api::call;
use leptos::prelude::*;
use leptos::task::spawn_local;
use serde_json::{json, Value};
use tsumikiwin_shared::remote as remote_state;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Home,
    Map,
    Containers,
    Images,
    Volumes,
    Secrets,
    Networks,
    Schedule,
    Jobs,
    Remote,
    Service,
    Settings,
}

impl Page {
    /// 画面名（API の `X-TSW-Screen`。コンソールの表示名は `console::screen_label`）
    pub fn screen(self) -> &'static str {
        match self {
            Page::Home => "home",
            Page::Map => "map",
            Page::Containers => "containers",
            Page::Images => "images",
            Page::Volumes => "volumes",
            Page::Secrets => "secrets",
            Page::Networks => "networks",
            Page::Schedule => "schedule",
            Page::Jobs => "jobs",
            Page::Remote => "remote",
            Page::Service => "service",
            Page::Settings => "settings",
        }
    }
}

#[derive(Clone, Default)]
pub struct User {
    pub account: String,
    pub session: String,
    pub elevated: bool,
}

/// ログイン・接続先の切り替えの応答から、CSRF トークンと操作の対象を設定する。
pub(crate) fn enter(v: &Value) -> User {
    api::set_csrf(v["csrf_token"].as_str().unwrap_or(""));
    remote_state::set_current(remote_state::Target::from_user(&v["user"]));
    User {
        account: v["user"]["account"].as_str().unwrap_or("").into(),
        session: v["user"]["session"].as_str().unwrap_or("").into(),
        elevated: v["user"]["elevated"].as_bool().unwrap_or(false),
    }
}

#[component]
pub fn App() -> impl IntoView {
    let user = RwSignal::new(None::<User>);
    let checked = RwSignal::new(false);
    // 既存セッションの確認
    spawn_local(async move {
        let r = call("GET", "/auth/me", None).await;
        if r.status == 200 {
            user.set(Some(enter(&r.body)));
        }
        checked.set(true);
    });
    view! {
        <Show when=move || checked.get() fallback=|| view! { <p class="muted">"読み込み中…"</p> }>
            {move || match user.get() {
                Some(u) => view! { <Shell user=u on_logout=move || user.set(None) on_switch=move |u| user.set(Some(u)) /> }.into_any(),
                None => view! { <Login on_ok=move |u| user.set(Some(u)) /> }.into_any(),
            }}
        </Show>
    }
}

/// ログイン画面で選ぶ、操作する対象とユーザー。
#[derive(Clone, Copy, PartialEq, Eq)]
enum Entry {
    /// この PC の wslc を、現在のユーザーで
    Current,
    /// この PC の wslc を、別のユーザーで
    Other,
    /// SSH 接続先の docker・podman
    Remote,
}

#[component]
fn Login(on_ok: impl Fn(User) + 'static + Copy + Send + Sync) -> impl IntoView {
    let account = RwSignal::new(String::new());
    let password = RwSignal::new(String::new());
    let admin = RwSignal::new(false);
    let err = RwSignal::new(String::new());
    let busy = RwSignal::new(false);
    // 使えるかどうかはサーバーが返す
    let can_current = RwSignal::new(false);
    let can_other = RwSignal::new(false);
    let can_admin = RwSignal::new(false);
    let can_ssh = RwSignal::new(false);
    let entry = RwSignal::new(Entry::Current);
    let loaded = RwSignal::new(false);
    // この PC へのログインが済み、接続先を選んでいる
    let picking = RwSignal::new(false);
    spawn_local(async move {
        let r = call("GET", "/auth/options", None).await;
        if r.ok() {
            let flag = |k: &str| r.body[k].as_bool().unwrap_or(false);
            can_current.set(flag("current_user"));
            can_other.set(flag("other_user"));
            can_admin.set(flag("admin_mode"));
            can_ssh.set(flag("ssh"));
            if !flag("current_user") && flag("other_user") {
                entry.set(Entry::Other);
            }
            loaded.set(true);
        } else {
            err.set(r.message());
        }
    });
    // ユーザー名とパスワードを使うか（SSH 接続先も、現在のユーザーが使えなければ先にログインする）
    let with_password = move || match entry.get() {
        Entry::Current => false,
        Entry::Other => true,
        Entry::Remote => !can_current.get(),
    };
    let submit = move || {
        busy.set(true);
        err.set(String::new());
        let (chosen, login) = (entry.get_untracked(), untrack(with_password));
        let admin_mode = chosen == Entry::Other && admin.get_untracked();
        let body = json!({ "account": account.get_untracked(), "password": password.get_untracked(), "admin_mode": admin_mode });
        spawn_local(async move {
            let r = if login { call("POST", "/auth/login", Some(body)).await } else { api::connect_current().await };
            password.set(String::new());
            busy.set(false);
            if r.status != 200 {
                return err.set(r.message());
            }
            let user = enter(&r.body);
            if chosen == Entry::Remote {
                picking.set(true);
            } else {
                on_ok(user);
            }
        });
    };
    let back = move || {
        spawn_local(async move {
            let _ = call("POST", "/auth/logout", None).await;
            picking.set(false);
        });
    };
    let blocked = move || loaded.get() && !can_current.get() && !can_other.get();
    let can_remote = Signal::derive(move || can_ssh.get() && (can_current.get() || can_other.get()));
    // 選択肢。使えないときは、説明の代わりに理由を出す
    let choice = move |value: Entry,
                       id: &'static str,
                       icon: &'static str,
                       title: &'static str,
                       text: &'static str,
                       tag: &'static str,
                       enabled: Signal<bool>,
                       why: &'static str| {
        view! {
            <button type="button" class="target" id=id class:on=move || entry.get() == value class:remote=value == Entry::Remote
                aria-pressed=move || (entry.get() == value).to_string() disabled=move || !enabled.get()
                on:click=move |_| { entry.set(value); err.set(String::new()); }>
                <i aria-hidden="true">{icon}</i>
                <span class="what"><b>{title}</b><small>{move || if loaded.get() && !enabled.get() { why } else { text }}</small></span>
                <span class="tag">{tag}</span>
            </button>
        }
    };
    let form = move || {
        view! {
            <form class="login" on:submit=move |ev| { ev.prevent_default(); submit(); }>
                <div class="brand"><img class="brandmark" src="/icon.svg" alt="" /><span>"TsumikiWin"</span></div>
                <span class="muted">"操作する対象を選んでください"</span>
                <div class="targets">
                    <h2>"この PC（ローカル）"</h2>
                    {choice(Entry::Current, "connect-current", "▣", "現在のユーザー", "サインイン中のユーザーで操作。パスワード不要", "wslc",
                        can_current.into(), "この開き方では使えません")}
                    {choice(Entry::Other, "connect-other", "◫", "別のユーザー", "ユーザー名とパスワードでログイン", "wslc",
                        can_other.into(), "使うにはサービスの登録が必要です（接続後の「サービス」画面）")}
                    <h2>"ネットワーク越し（リモート）"</h2>
                    {choice(Entry::Remote, "connect-remote", "⇄", "別のパソコン", "SSH でつないで操作", "SSH・docker / podman",
                        can_remote, "SSH 接続が無効か、この PC に接続できません")}
                </div>
                <Show when=with_password>
                    <Show when=move || entry.get() == Entry::Remote>
                        <p class="fine">"先に、SSH の鍵と接続先の登録を使う、この PC のユーザーでログインします。"</p>
                    </Show>
                    <input placeholder="DOMAIN\\ユーザー名 / .\\ユーザー名" aria-label="ユーザー名" autocomplete="username"
                        prop:value=move || account.get() on:input=move |e| account.set(event_target_value(&e)) />
                    <input type="password" placeholder="パスワード" aria-label="パスワード" autocomplete="current-password"
                        prop:value=move || password.get() on:input=move |e| password.set(event_target_value(&e)) />
                    <Show when=move || can_admin.get() && entry.get() == Entry::Other>
                        <label class="check"><input type="checkbox" prop:checked=move || admin.get()
                            on:change=move |e| admin.set(event_target_checked(&e)) />" 管理者モード"</label>
                    </Show>
                </Show>
                <Show when=blocked><div class="msg ng">"接続できません。TsumikiWin アプリを開き直してください。"</div></Show>
                <Show when=move || !err.get().is_empty()><div class="msg ng">{move || err.get()}</div></Show>
                <button class="primary" type="submit"
                    disabled=move || busy.get() || !loaded.get() || blocked() || (with_password() && account.get().is_empty())>
                    {move || match entry.get() {
                        Entry::Current => "現在のユーザーで接続",
                        Entry::Other => "別のユーザーで接続",
                        Entry::Remote => "接続先を選ぶ",
                    }}
                </button>
            </form>
        }
    };
    view! {
        <div class="login-wrap">
            {move || if picking.get() {
                view! { <remote::Picker on_back=back on_switch=on_ok /> }.into_any()
            } else {
                form().into_any()
            }}
        </div>
    }
}

#[component]
fn Shell(
    user: User,
    on_logout: impl Fn() + 'static + Copy + Send + Sync,
    on_switch: impl Fn(User) + 'static + Copy + Send + Sync,
) -> impl IntoView {
    let page = RwSignal::new(Page::Home);
    api::set_screen(Page::Home.screen());
    let console_open = console::open_signal();
    let healthy = RwSignal::new(None::<bool>);
    let version = RwSignal::new(String::new());
    let update = update::Update::new();
    // 状態ランプ：`system info` の成否（6.2 節）
    let check = move || {
        spawn_local(async move {
            let token = api::csrf();
            let r = call("GET", "/system/info", None).await;
            // 待っている間に接続先を切り替えると、元のセッションは無くなる。その応答でログアウトさせない
            if token != api::csrf() {
                return;
            }
            healthy.set(Some(r.ok()));
            if r.status == 401 {
                on_logout();
            }
            let v = call("GET", "/system/version", None).await;
            if v.ok() && token == api::csrf() {
                version.set(v.body[0]["Client"]["Version"].as_str().unwrap_or("").to_string());
            }
        });
    };
    check();
    pages::every(std::time::Duration::from_secs(30), check);
    // 画面を切り替える。先に画面名を設定し、その画面が出す要求に付ける（コンソールのタブを画面ごとに分ける）
    let go = move |p: Page| {
        api::set_screen(p.screen());
        page.set(p);
    };
    let nav = move |p: Page, icon: &'static str, label: &'static str| {
        view! { <a class="navitem" class:on=move || page.get() == p on:click=move |_| go(p)><i>{icon}</i><span>{label}</span></a> }
    };
    let title = move || match page.get() {
        Page::Home => "ホーム",
        Page::Map => "接続図",
        Page::Containers => "コンテナ",
        Page::Images => "イメージ",
        Page::Volumes => "ボリューム",
        Page::Secrets => "シークレット",
        Page::Networks => "ネットワーク",
        Page::Schedule => "スケジュール",
        Page::Jobs => "ジョブ・操作ログ",
        Page::Remote => "接続先",
        Page::Service => "サービス",
        Page::Settings => "設定",
    };
    let logout = move |_| {
        spawn_local(async move {
            let _ = call("POST", "/auth/logout", None).await;
            on_logout();
        });
    };
    let (acct, sess) = (user.account.clone(), user.session.clone());
    let footer_sess = sess.clone();
    let (set_acct, set_sess) = (acct.clone(), sess.clone());
    let initial: String = acct.rsplit('\\').next().unwrap_or("?").chars().take(2).collect::<String>().to_lowercase();
    let elevated = user.elevated;
    view! {
        <div class="app">
            <nav class="side">
                <div class="brand"><img class="brandmark" src="/icon.svg" alt="" /><span>"TsumikiWin"</span></div>
                <div class="navlabel">"WORKSPACE"</div>
                {nav(Page::Home, "▦", "ホーム")}
                {nav(Page::Map, "❖", "接続図")}
                {nav(Page::Containers, "▣", "コンテナ")}
                {nav(Page::Images, "◈", "イメージ")}
                {nav(Page::Volumes, "▤", "ボリューム")}
                {nav(Page::Secrets, "⚿", "シークレット")}
                {nav(Page::Networks, "⌘", "ネットワーク")}
                <div class="navlabel">"OPERATIONS"</div>
                {nav(Page::Schedule, "◴", "スケジュール")}
                {nav(Page::Jobs, "◷", "ジョブ・操作ログ")}
                {nav(Page::Remote, "⇄", "接続先")}
                {nav(Page::Service, "⏻", "サービス")}
                {nav(Page::Settings, "⚙", "設定")}
                <div class="user">
                    <span class="avatar">{initial}</span>
                    <span>{acct}<br/><small>{format!("{sess}{}", if elevated { "（管理者）" } else { "" })}</small></span>
                </div>
            </nav>
            <div class="content">
                <header class="top">
                    <span>{move || format!("Workspace / {}", title())}</span>
                    {remote_state::current().map(|r| view! { <button class="ghost remote-mark" id="remote-mark" title="SSH 接続先を操作しています。クリックすると接続先の画面を開きます"
                        on:click=move |_| go(Page::Remote)>{format!("⇄ SSH: {}", r.label)}</button> })}
                    <span class="spacer"></span>
                    <span class="lamp" class:ok=move || healthy.get() == Some(true) class:ng=move || healthy.get() == Some(false)></span>
                    <span>{move || match healthy.get() { Some(true) => format!("{} 稼働中", remote_state::engine()), Some(false) => format!("{} 異常", remote_state::engine()), None => "確認中".into() }}</span>
                    <update::UpdateBadge update=update on_open=move || go(Page::Settings) />
                    <button class="ghost console-toggle" id="console-toggle" class:on=move || console_open.get()
                        aria-pressed=move || console_open.get().to_string() title=format!("実行した {} コマンドを画面の下に表示します", remote_state::engine())
                        on:click=move |_| console_open.update(|o| *o = !*o)>"⌨ コンソール"</button>
                    <button class="ghost" on:click=logout>"ログアウト"</button>
                </header>
                <main>
                    {move || match page.get() {
                        Page::Home => view! { <pages::Home healthy=healthy version=version session=footer_sess.clone() /> }.into_any(),
                        Page::Map => view! { <map::Map /> }.into_any(),
                        Page::Containers => view! { <pages::Containers /> }.into_any(),
                        Page::Images => view! { <pages::Images /> }.into_any(),
                        Page::Volumes => view! { <pages::Resources kind="volumes" title="ボリューム" /> }.into_any(),
                        Page::Secrets => view! { <secrets::Secrets /> }.into_any(),
                        Page::Networks => view! { <pages::Resources kind="networks" title="ネットワーク" /> }.into_any(),
                        Page::Schedule => view! { <schedule::Schedule /> }.into_any(),
                        Page::Jobs => view! { <pages::Jobs /> }.into_any(),
                        Page::Remote => view! { <remote::Remotes on_switch=on_switch /> }.into_any(),
                        Page::Service => view! { <pages::Service /> }.into_any(),
                        Page::Settings => view! { <pages::Settings account=set_acct.clone() session=set_sess.clone() elevated=elevated update=update on_open_service=move || go(Page::Service) /> }.into_any(),
                    }}
                </main>
                <console::Console open=console_open />
                <footer>{move || format!("{} {} | セッション: {}", remote_state::engine(), version.get(), sess)}</footer>
            </div>
        </div>
    }
}

#[wasm_bindgen::prelude::wasm_bindgen(start)]
pub fn start() {
    console_error_panic_hook::set_once();
    leptos::mount::mount_to_body(App);
}

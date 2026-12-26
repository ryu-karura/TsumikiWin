//! 画面（GPUI）。状態は `App` 1 つにまとめ、表示中のページに要る一覧を定期的に取り直す。
//!
//! - 配色・配置は `docs/DESIGN_FRONTEND.md`
//! - 入力のダイアログは `form`、コンテナなどの一覧は `pages`、各ダイアログの中身は `dialogs`

mod blocks;
mod dialogs;
mod form;
mod home;
mod map;
mod pages;
mod settings;
mod terminal;

pub use dialogs::close_all as close_dialogs;

use crate::client::{outcome_label, text, Client, Reply};
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{Disableable, Sizable, Theme, ThemeMode};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

pub const NAV: u32 = 0x172235;
pub const NAV2: u32 = 0x2b4161;
pub const BG: u32 = 0xf3f5f8;
pub const PANEL: u32 = 0xffffff;
pub const INK: u32 = 0x182235;
pub const MUTED: u32 = 0x68758a;
pub const LINE: u32 = 0xe3e8ef;
pub const ACCENT: u32 = 0x386bb5;
pub const ACCENT2: u32 = 0xeaf1fc;
pub const OK: u32 = 0x23845d;
pub const NG: u32 = 0xbd4b55;
pub const WARN: u32 = 0xb7791f;
pub const CON: u32 = 0x0f1a2b;
pub const CON2: u32 = 0x16243a;
pub const CONINK: u32 = 0xd8e4f4;
pub const CONMUTED: u32 = 0x7f93ad;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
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
    Service,
    Settings,
}

impl Page {
    const ALL: [Page; 11] = [
        Page::Home,
        Page::Map,
        Page::Containers,
        Page::Images,
        Page::Volumes,
        Page::Secrets,
        Page::Networks,
        Page::Schedule,
        Page::Jobs,
        Page::Service,
        Page::Settings,
    ];

    /// (画面名（`X-TSW-Screen`）, アイコン, 表示名)
    fn info(self) -> (&'static str, &'static str, &'static str) {
        match self {
            Page::Home => ("home", "▦", "ホーム"),
            Page::Map => ("map", "◇", "接続図"),
            Page::Containers => ("containers", "▣", "コンテナ"),
            Page::Images => ("images", "◈", "イメージ"),
            Page::Volumes => ("volumes", "◎", "ボリューム"),
            Page::Secrets => ("secrets", "※", "シークレット"),
            Page::Networks => ("networks", "⇄", "ネットワーク"),
            Page::Schedule => ("schedule", "◷", "スケジュール"),
            Page::Jobs => ("jobs", "≡", "ジョブ・操作ログ"),
            Page::Service => ("service", "⚙", "サービス"),
            Page::Settings => ("settings", "✦", "設定"),
        }
    }

    /// このページの表示に使う一覧。
    fn paths(self) -> &'static [&'static str] {
        match self {
            Page::Home => &["/containers?all=true", "/images", "/volumes", "/metrics"],
            Page::Map => &["/map"],
            Page::Containers => &["/containers?all=true", "/containers/stats", "/autostart", "/settings/user"],
            Page::Images => &["/images"],
            Page::Volumes => &["/volumes"],
            Page::Secrets => &["/secrets"],
            Page::Networks => &["/networks"],
            Page::Schedule => &["/schedules", "/containers?all=true"],
            Page::Jobs => &["/jobs"],
            Page::Service => &["/service/status"],
            Page::Settings => &["/containers?all=true", "/autostart", "/service/status", "/settings/user", "/update"],
        }
    }
}

#[derive(Clone, Default)]
pub struct User {
    pub account: String,
    pub session: String,
    pub elevated: bool,
}

struct Login {
    account: Entity<InputState>,
    password: Entity<InputState>,
    options: Value,
    other: bool,
    admin: bool,
    busy: bool,
    error: String,
}

pub struct App {
    client: Arc<Client>,
    user: Option<User>,
    login: Login,
    page: Page,
    data: HashMap<&'static str, Value>,
    errors: HashMap<&'static str, String>,
    notice: Option<(bool, String)>,
    selected: HashSet<String>,
    search: Entity<InputState>,
    only_running: bool,
    map_pick: Option<String>,
    /// 接続図を線の図で表示する（既定は積み木）。
    map_lines: bool,
    map_tab: usize,
    map_zoom: f32,
    console_open: bool,
    console: Vec<Value>,
    console_seq: u64,
    console_pick: Option<u64>,
    healthy: Option<bool>,
    version: String,
    _subs: Vec<Subscription>,
}

/// 明るい配色を合わせる。起動時に 1 回呼ぶ。
pub fn init_theme(cx: &mut gpui_kit::App) {
    Theme::change(ThemeMode::Light, None, cx);
    let t = Theme::global_mut(cx);
    t.primary = rgb(ACCENT).into();
    t.primary_hover = rgb(0x2f5c9d).into();
    t.primary_active = rgb(0x284f87).into();
    t.button_primary = t.primary;
    t.button_primary_hover = t.primary_hover;
    t.button_primary_active = t.primary_active;
    t.background = rgb(PANEL).into();
    t.foreground = rgb(INK).into();
    t.border = rgb(LINE).into();
    t.radius = px(8.);
    t.tokens = (&t.colors).into();
}

pub fn panel() -> Div {
    div().bg(rgb(PANEL)).border_1().border_color(rgb(LINE)).rounded(px(10.)).p_4()
}

pub fn muted(s: impl Into<SharedString>) -> Div {
    div().text_color(rgb(MUTED)).text_size(px(12.)).child(s.into())
}

pub fn badge(s: impl Into<SharedString>, color: u32) -> Div {
    div().px_2().py_0p5().rounded_full().bg(rgb(color)).text_color(rgb(PANEL)).text_size(px(11.)).child(s.into())
}

pub fn btn(id: impl Into<SharedString>, label: impl Into<SharedString>) -> Button {
    Button::new(ElementId::Name(id.into())).label(label).small()
}

impl App {
    pub fn new(client: Arc<Client>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let account = cx.new(|cx| InputState::new(window, cx).placeholder("DOMAIN\\ユーザー名 / .\\ユーザー名"));
        let password = cx.new(|cx| InputState::new(window, cx).placeholder("パスワード").masked(true));
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("名前・イメージで検索"));
        let subs = vec![cx.subscribe(&search, |_, _, e: &InputEvent, cx| {
            if matches!(e, InputEvent::Change) {
                cx.notify();
            }
        })];
        let login = Login { account, password, options: Value::Null, other: false, admin: false, busy: false, error: String::new() };
        let mut app = Self {
            client: client.clone(),
            user: None,
            login,
            page: Page::Home,
            data: HashMap::new(),
            errors: HashMap::new(),
            notice: None,
            selected: HashSet::new(),
            search,
            only_running: false,
            map_pick: None,
            map_lines: false,
            map_tab: 0,
            map_zoom: 0.8,
            console_open: false,
            console: vec![],
            console_seq: 0,
            console_pick: None,
            healthy: None,
            version: String::new(),
            _subs: subs,
        };
        app.connect(client, cx);
        cx.spawn(async move |this, cx| {
            let mut tick = 0u32;
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                tick = tick.wrapping_add(1);
                if this.update(cx, |app, cx| app.tick(tick, cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
        app
    }

    /// 接続先を替える（単体モードとサービス連携モードの切替、ログアウト後のやり直し）。
    pub fn connect(&mut self, client: Arc<Client>, cx: &mut Context<Self>) {
        self.client = client.clone();
        self.reset();
        cx.spawn(async move |this, cx| {
            let launched = client.launch().await;
            let options = client.call("GET", "/auth/options", None).await;
            let _ = this.update(cx, |app, cx| {
                if options.ok() {
                    let current = options.body["current_user"] == true;
                    app.login.other = !current && options.body["other_user"] == true;
                    app.login.options = options.body;
                } else {
                    app.login.error = if launched.ok() { options.message() } else { launched.message() };
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn reset(&mut self) {
        self.user = None;
        self.page = Page::Home;
        self.data.clear();
        self.errors.clear();
        self.notice = None;
        self.selected.clear();
        self.console.clear();
        self.console_seq = 0;
        self.healthy = None;
        self.login.options = Value::Null;
        self.login.busy = false;
        self.login.error.clear();
    }

    fn submit_login(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let client = self.client.clone();
        let body = self.login.other.then(|| {
            json!({ "account": self.login.account.read(cx).value().to_string(),
                    "password": self.login.password.read(cx).value().to_string(),
                    "admin_mode": self.login.admin })
        });
        self.login.password.update(cx, |p, cx| p.set_value("", window, cx));
        self.login.busy = true;
        self.login.error.clear();
        cx.spawn(async move |this, cx| {
            let r = match body {
                Some(b) => client.call("POST", "/auth/login", Some(b)).await,
                None => client.connect_current().await,
            };
            let _ = this.update(cx, |app, cx| {
                app.login.busy = false;
                if r.status == 200 {
                    app.client.set_csrf(r.body["csrf_token"].as_str().unwrap_or(""));
                    let u = &r.body["user"];
                    app.user = Some(User { account: text(u, "account"), session: text(u, "session"), elevated: u["elevated"] == true });
                    app.go(Page::Home, cx);
                    app.check(cx);
                } else {
                    app.login.error = r.message();
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn tick(&mut self, tick: u32, cx: &mut Context<Self>) {
        if self.user.is_none() {
            return;
        }
        let fast = matches!(self.page, Page::Jobs | Page::Service | Page::Schedule);
        if tick.is_multiple_of(if fast { 3 } else { 10 }) {
            self.refresh(cx);
        }
        if self.console_open {
            self.poll_console(cx);
        }
        if tick.is_multiple_of(30) {
            self.check(cx);
        }
    }

    /// 状態ランプと wslc の版。
    fn check(&mut self, cx: &mut Context<Self>) {
        let client = self.client.clone();
        cx.spawn(async move |this, cx| {
            let info = client.call("GET", "/system/info", None).await;
            let ver = client.call("GET", "/system/version", None).await;
            let _ = this.update(cx, |app, cx| {
                app.healthy = Some(info.ok());
                if ver.ok() {
                    app.version = text(&ver.body[0]["Client"], "Version");
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn go(&mut self, page: Page, cx: &mut Context<Self>) {
        self.page = page;
        self.client.set_screen(page.info().0);
        self.selected.clear();
        self.notice = None;
        self.map_pick = None;
        self.refresh(cx);
        cx.notify();
    }

    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        for &path in self.page.paths() {
            let client = self.client.clone();
            cx.spawn(async move |this, cx| {
                let r = client.call("GET", path, None).await;
                let _ = this.update(cx, |app, cx| {
                    app.loaded(path, r);
                    cx.notify();
                });
            })
            .detach();
        }
    }

    fn loaded(&mut self, path: &'static str, r: Reply) {
        if r.status == 401 {
            // 期限切れ。ログイン画面に戻す
            let options = std::mem::take(&mut self.login.options);
            self.reset();
            self.login.options = options;
            self.login.error = "ログインの期限が切れました。もう一度接続してください".into();
        } else if r.status == 200 {
            self.errors.remove(path);
            self.data.insert(path, r.body);
        } else {
            self.errors.insert(path, r.message());
        }
    }

    fn rows(&self, path: &str) -> &[Value] {
        self.data.get(path).and_then(Value::as_array).map_or(&[], Vec::as_slice)
    }

    fn value(&self, path: &str) -> &Value {
        self.data.get(path).unwrap_or(&Value::Null)
    }

    /// 状態を変える要求を送り、結果を画面の上に出して一覧を取り直す。
    pub fn act(&mut self, method: &'static str, path: impl Into<String>, body: Option<Value>, done: &'static str, cx: &mut Context<Self>) {
        let client = self.client.clone();
        let path = path.into();
        cx.spawn(async move |this, cx| {
            let r = client.call(method, &path, body).await;
            let _ = this.update(cx, |app, cx| {
                let msg = match r.body["message"].as_str() {
                    Some(m) if r.ok() => m.to_string(),
                    _ if r.ok() => done.to_string(),
                    _ => r.message(),
                };
                app.notice = Some((r.ok(), msg));
                app.selected.clear();
                app.refresh(cx);
                cx.notify();
            });
        })
        .detach();
    }

    pub fn logout(&mut self, cx: &mut Context<Self>) {
        let client = self.client.clone();
        cx.spawn(async move |this, cx| {
            client.call("POST", "/auth/logout", None).await;
            let _ = this.update(cx, |app, cx| app.connect(app.client.clone(), cx));
        })
        .detach();
    }

    fn poll_console(&mut self, cx: &mut Context<Self>) {
        let client = self.client.clone();
        let after = self.console_seq;
        cx.spawn(async move |this, cx| {
            let r = client.call("GET", &format!("/console?after={after}"), None).await;
            let _ = this.update(cx, |app, cx| {
                let Some(list) = r.body["entries"].as_array().filter(|l| !l.is_empty()) else { return };
                for e in list {
                    app.console_seq = app.console_seq.max(e["seq"].as_u64().unwrap_or(0));
                    match app.console.iter_mut().find(|x| x["id"] == e["id"]) {
                        Some(x) => *x = e.clone(),
                        None => app.console.push(e.clone()),
                    }
                }
                let extra = app.console.len().saturating_sub(50);
                app.console.drain(..extra);
                cx.notify();
            });
        })
        .detach();
    }

    // ---------- 描画 ----------

    fn login_view(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let o = &self.login.options;
        let loaded = !o.is_null();
        let (current, other_ok, admin_ok) = (o["current_user"] == true, o["other_user"] == true, o["admin_mode"] == true);
        let other = self.login.other;
        let choice = |id: &'static str, label: &'static str, value: bool, enabled: bool, cx: &mut Context<Self>| {
            let b = btn(id, label).disabled(!enabled).on_click(cx.listener(move |app, _, _, cx| {
                app.login.other = value;
                app.login.error.clear();
                cx.notify();
            }));
            if other == value {
                b.primary()
            } else {
                b
            }
        };
        let mut card = panel()
            .w(px(370.))
            .flex()
            .flex_col()
            .gap_3()
            .child(div().text_size(px(22.)).font_weight(FontWeight::BOLD).child("積  TsumikiWin"))
            .child(muted("接続するユーザーを選んでください"))
            .child(div().flex().gap_2().child(choice("connect-current", "現在のユーザー", false, current, cx)).child(choice(
                "connect-other",
                "別のユーザー",
                true,
                other_ok,
                cx,
            )));
        if loaded && !other_ok {
            card = card.child(muted("別のユーザーで接続するには、サービスの登録が必要です（接続後に「サービス」画面から登録できます）。"));
        }
        if other {
            card = card.child(Input::new(&self.login.account)).child(Input::new(&self.login.password));
            if admin_ok {
                let admin = self.login.admin;
                card = card.child(btn("admin", if admin { "☑ 管理者モード" } else { "☐ 管理者モード" }).ghost().on_click(cx.listener(
                    |app, _, _, cx| {
                        app.login.admin = !app.login.admin;
                        cx.notify();
                    },
                )));
            }
        }
        if !self.login.error.is_empty() {
            card = card.child(div().text_color(rgb(NG)).child(self.login.error.clone()));
        }
        card = card.child(
            btn("login", if other { "接続" } else { "現在のユーザーで接続" })
                .primary()
                .disabled(self.login.busy || !loaded || (!current && !other_ok))
                .on_click(cx.listener(|app, _, w, cx| app.submit_login(w, cx))),
        );
        if other_ok {
            card = card.child(muted("許可グループ TsumikiWinUsers のメンバーのみ利用できます。"));
        }
        div().size_full().flex().items_center().justify_center().bg(rgb(NAV)).child(card).into_any_element()
    }

    fn sidebar(&mut self, cx: &mut Context<Self>) -> Div {
        let user = self.user.clone().unwrap_or_default();
        let group = |title: &'static str| div().px_3().pt_4().pb_1().text_size(px(10.)).text_color(rgb(CONMUTED)).child(title);
        let mut side = div().w(px(224.)).h_full().flex_shrink_0().flex().flex_col().bg(rgb(NAV)).text_color(rgb(CONINK)).p_2();
        side = side.child(div().p_3().text_size(px(18.)).font_weight(FontWeight::BOLD).child("積  TsumikiWin")).child(group("WORKSPACE"));
        for p in Page::ALL {
            if p == Page::Schedule {
                side = side.child(group("OPERATIONS"));
            }
            let (_, icon, label) = p.info();
            let on = self.page == p;
            side = side.child(
                div()
                    .id(label)
                    .px_3()
                    .py_2()
                    .rounded(px(8.))
                    .cursor_pointer()
                    .when(on, |d| d.bg(rgb(NAV2)))
                    .hover(|d| d.bg(rgb(NAV2)))
                    .child(format!("{icon}  {label}"))
                    .on_click(cx.listener(move |app, _, _, cx| app.go(p, cx))),
            );
        }
        side.child(div().flex_1()).child(div().p_3().text_size(px(11.)).text_color(rgb(CONMUTED)).child(user.account).child(format!(
            "セッション {}{}",
            user.session,
            if user.elevated { "（管理者）" } else { "" }
        )))
    }

    fn topbar(&mut self, cx: &mut Context<Self>) -> Div {
        let (lamp, state) = match self.healthy {
            Some(true) => (OK, "wslc 正常"),
            Some(false) => (NG, "wslc が応答しません"),
            None => (MUTED, "確認中"),
        };
        let update = self.value("/update")["releases"][0].is_object();
        div()
            .flex()
            .items_center()
            .gap_3()
            .px_6()
            .py_2()
            .bg(rgb(PANEL))
            .border_b_1()
            .border_color(rgb(LINE))
            .child(div().font_weight(FontWeight::BOLD).child(self.page.info().2))
            .child(div().flex_1())
            .child(div().size(px(8.)).rounded_full().bg(rgb(lamp)))
            .child(muted(state))
            .when(update, |d| d.child(btn("update-chip", "更新あり").on_click(cx.listener(|app, _, _, cx| app.go(Page::Settings, cx)))))
            .child(btn("console-toggle", if self.console_open { "コンソールを隠す" } else { "コンソール" }).on_click(cx.listener(
                |app, _, _, cx| {
                    app.console_open = !app.console_open;
                    app.poll_console(cx);
                    cx.notify();
                },
            )))
            .child(btn("logout", "ログアウト").ghost().on_click(cx.listener(|app, _, _, cx| app.logout(cx))))
    }

    fn console_view(&mut self, cx: &mut Context<Self>) -> Div {
        let shown = self.console_pick.or_else(|| self.console.last().and_then(|e| e["id"].as_u64()));
        let mut tabs = div().id("con-tabs").flex().gap_1().overflow_x_scroll().p_1();
        for e in self.console.iter().rev().take(12) {
            let id = e["id"].as_u64().unwrap_or(0);
            let ng = !matches!(e["outcome"].as_str(), Some("success" | "running" | "stream_start"));
            tabs = tabs.child(
                div()
                    .id(("con", id as usize))
                    .flex_shrink_0()
                    .max_w(px(220.))
                    .truncate()
                    .px_2()
                    .py_1()
                    .rounded(px(6.))
                    .cursor_pointer()
                    .text_size(px(11.))
                    .when(Some(id) == shown, |d| d.bg(rgb(CON2)))
                    .when(ng, |d| d.text_color(rgb(0xff9aa2)))
                    .child(text(e, "command"))
                    .on_click(cx.listener(move |app, _, _, cx| {
                        app.console_pick = Some(id);
                        cx.notify();
                    })),
            );
        }
        let body = self.console.iter().find(|e| e["id"].as_u64() == shown);
        let out = body.map_or_else(
            || "まだ実行したコマンドはありません".to_string(),
            |e| format!("> {}\n[{} / {} ms]\n{}", text(e, "command"), outcome_label(&text(e, "outcome")), e["ms"], text(e, "output")),
        );
        div()
            .h(px(220.))
            .flex_shrink_0()
            .flex()
            .flex_col()
            .bg(rgb(CON))
            .text_color(rgb(CONINK))
            .child(tabs)
            .child(div().id("con-body").flex_1().overflow_y_scroll().px_3().text_size(px(12.)).font_family("Consolas").child(out))
    }

    fn main_view(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let page = match self.page {
            Page::Home => self.home(cx),
            Page::Map => self.map_view(cx),
            Page::Containers => self.containers(window, cx),
            Page::Images => self.images(cx),
            Page::Volumes => self.named("volumes", cx),
            Page::Networks => self.named("networks", cx),
            Page::Secrets => self.secrets(cx),
            Page::Schedule => self.schedules(cx),
            Page::Jobs => self.jobs(cx),
            Page::Service => self.service(cx),
            Page::Settings => self.settings(cx),
        };
        let mut body = div().id("page").flex_1().overflow_y_scroll().p_6().flex().flex_col().gap_3();
        if let Some((ok, msg)) = self.notice.clone() {
            body = body.child(
                div()
                    .id("notice")
                    .p_3()
                    .rounded(px(8.))
                    .cursor_pointer()
                    .bg(rgb(if ok { 0xe6f4ee } else { 0xfbecee }))
                    .text_color(rgb(if ok { OK } else { NG }))
                    .child(msg)
                    .on_click(cx.listener(|app, _, _, cx| {
                        app.notice = None;
                        cx.notify();
                    })),
            );
        }
        for path in self.page.paths() {
            if let Some(e) = self.errors.get(path) {
                body = body.child(div().text_color(rgb(NG)).child(e.clone()));
            }
        }
        let footer = format!("wslc {} / セッション {}", self.version, self.user.as_ref().map_or("", |u| &u.session));
        body = body.child(page).child(muted(footer));
        let mut col = div().flex_1().min_w_0().h_full().flex().flex_col().child(self.topbar(cx)).child(body);
        if self.console_open {
            col = col.child(self.console_view(cx));
        }
        div().size_full().flex().bg(rgb(BG)).child(self.sidebar(cx)).child(col).into_any_element()
    }
}

impl Render for App {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let view = if self.user.is_some() { self.main_view(window, cx) } else { self.login_view(cx) };
        div().size_full().text_color(rgb(INK)).text_size(px(14.)).child(view)
    }
}

//! 入力のダイアログ。項目の定義と、送る要求の組み立て方を渡して使う。項目の無いものは確認の画面になる。

use super::{btn, muted, App, NG, WARN};
use gpui_kit::component::button::ButtonVariants;
use gpui_kit::component::input::{Input, InputState, Textarea, TextareaState};
use gpui_kit::component::{Disableable, WindowExt};
use gpui_kit::*;
use serde_json::Value;
use std::collections::HashMap;
use std::rc::Rc;

pub enum Kind {
    Text,
    Password,
    Multi,
    Check,
    /// 画面に出さない値（プリセットで入れる）
    Hidden,
    /// (値, 表示名)
    Choice(Vec<(String, String)>),
}

pub struct Field {
    pub key: &'static str,
    pub label: String,
    pub kind: Kind,
    pub value: String,
}

pub fn field(key: &'static str, label: impl Into<String>, kind: Kind) -> Field {
    Field { key, label: label.into(), kind, value: String::new() }
}

impl Field {
    pub fn with(mut self, value: impl Into<String>) -> Self {
        self.value = value.into();
        self
    }
}

/// 入力した値。
pub struct Values(HashMap<&'static str, String>);

impl Values {
    pub fn get(&self, key: &str) -> &str {
        self.0.get(key).map_or("", |s| s.trim())
    }
    /// 前後の空白も値の一部になる項目（パスワード・シークレット）。
    pub fn raw(&self, key: &str) -> &str {
        self.0.get(key).map_or("", String::as_str)
    }
    pub fn on(&self, key: &str) -> bool {
        self.get(key) == "1"
    }
    /// 複数行の入力欄の、空でない行。
    pub fn lines(&self, key: &str) -> Vec<String> {
        self.get(key).lines().map(str::trim).filter(|l| !l.is_empty()).map(String::from).collect()
    }
}

pub struct Request {
    pub method: &'static str,
    pub path: String,
    pub body: Option<Value>,
    pub done: &'static str,
}

pub fn request(method: &'static str, path: impl Into<String>, body: Value, done: &'static str) -> Result<Request, String> {
    Ok(Request { method, path: path.into(), body: Some(body), done })
}

type Submit = Rc<dyn Fn(&Values) -> Result<Request, String>>;
/// 送る前に知らせること。（対象の要求のパス、入力値から作る文）
type Warn = (&'static str, fn(&Values) -> Option<String>);

pub struct Spec {
    pub title: String,
    pub message: String,
    pub fields: Vec<Field>,
    pub danger: bool,
    /// (ボタンの表示名, 要求)。最後のものが主操作
    pub actions: Vec<(&'static str, Submit)>,
    /// 選ぶと項目にまとめて値を入れる（履歴・テンプレート）
    pub presets: Vec<(String, Vec<(&'static str, String)>)>,
    /// 文があるあいだは画面に出し、そのパスへの送信はもう一度押されるまで止める
    pub warn: Option<Warn>,
}

impl Spec {
    pub fn new(title: impl Into<String>, ok: &'static str, submit: impl Fn(&Values) -> Result<Request, String> + 'static) -> Self {
        Self {
            title: title.into(),
            message: String::new(),
            fields: vec![],
            danger: false,
            actions: vec![(ok, Rc::new(submit))],
            presets: vec![],
            warn: None,
        }
    }
    pub fn fields(mut self, fields: Vec<Field>) -> Self {
        self.fields = fields;
        self
    }
    pub fn message(mut self, m: impl Into<String>) -> Self {
        self.message = m.into();
        self
    }
    /// 主操作の左に置く操作を足す。
    pub fn also(mut self, label: &'static str, submit: impl Fn(&Values) -> Result<Request, String> + 'static) -> Self {
        self.actions.insert(0, (label, Rc::new(submit)));
        self
    }
}

enum State {
    Line(Entity<InputState>),
    Area(Entity<TextareaState>),
    Value(String),
}

pub struct Form {
    spec: Spec,
    states: Vec<State>,
    app: WeakEntity<App>,
    error: String,
    busy: bool,
    /// 確認済みの注意
    accepted: Option<String>,
}

impl Form {
    fn values(&self, cx: &gpui_kit::App) -> Values {
        Values(
            self.spec
                .fields
                .iter()
                .zip(&self.states)
                .map(|(f, s)| {
                    let v = match s {
                        State::Line(e) => e.read(cx).value().to_string(),
                        State::Area(e) => e.read(cx).value().to_string(),
                        State::Value(v) => v.clone(),
                    };
                    (f.key, v)
                })
                .collect(),
        )
    }

    fn fill(&mut self, preset: usize, window: &mut Window, cx: &mut Context<Self>) {
        let values = self.spec.presets[preset].1.clone();
        for (key, value) in values {
            let Some(i) = self.spec.fields.iter().position(|f| f.key == key) else { continue };
            match &mut self.states[i] {
                State::Line(e) => e.update(cx, |s, cx| s.set_value(value, window, cx)),
                State::Area(e) => e.update(cx, |s, cx| s.set_value(value, window, cx)),
                State::Value(v) => *v = value,
            }
        }
        cx.notify();
    }

    fn submit(&mut self, action: usize, window: &mut Window, cx: &mut Context<Self>) {
        let values = self.values(cx);
        let req = match (self.spec.actions[action].1)(&values) {
            Ok(r) => r,
            Err(e) => {
                self.error = e;
                cx.notify();
                return;
            }
        };
        if let Some((_, warn)) = self.spec.warn.filter(|w| w.0 == req.path) {
            let message = warn(&values);
            if message.is_some() && message != self.accepted {
                self.accepted = message;
                self.error = "よろしければ、もう一度押してください。".into();
                cx.notify();
                return;
            }
        }
        let Ok(client) = self.app.read_with(cx, |a, _| a.client.clone()) else { return };
        self.busy = true;
        self.error.clear();
        cx.spawn_in(window, async move |this, cx| {
            let r = client.call(req.method, &req.path, req.body).await;
            let _ = this.update_in(cx, |form, window, cx| {
                form.busy = false;
                if r.ok() {
                    let msg = r.body["message"].as_str().unwrap_or(req.done).to_string();
                    let _ = form.app.update(cx, |app, cx| {
                        app.notice = Some((true, msg));
                        app.selected.clear();
                        app.refresh(cx);
                        cx.notify();
                    });
                    window.close_dialog(cx);
                } else {
                    form.error = r.message();
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}

impl Render for Form {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let height = window.viewport_size().height - px(260.);
        let mut body = div().id("form-body").max_h(height).overflow_y_scroll().flex().flex_col().gap_2();
        if !self.spec.message.is_empty() {
            body = body.child(div().child(self.spec.message.clone()));
        }
        if !self.spec.presets.is_empty() {
            let mut row = div().flex().flex_wrap().gap_1();
            for (i, (label, _)) in self.spec.presets.iter().enumerate() {
                row = row.child(btn(format!("preset-{i}"), label.clone()).on_click(cx.listener(move |f, _, w, cx| f.fill(i, w, cx))));
            }
            body = body.child(muted("履歴・テンプレートから入力")).child(row);
        }
        for (i, f) in self.spec.fields.iter().enumerate() {
            let group = div().flex().flex_col().gap_1();
            let group = match (&f.kind, &self.states[i]) {
                (Kind::Check, State::Value(v)) => {
                    let on = v == "1";
                    let mark = if on { "☑" } else { "☐" };
                    group.child(btn(f.key, format!("{mark} {}", f.label)).ghost().on_click(cx.listener(move |form, _, _, cx| {
                        form.states[i] = State::Value(if on { String::new() } else { "1".into() });
                        cx.notify();
                    })))
                }
                (Kind::Choice(options), State::Value(v)) => {
                    let mut row = div().flex().flex_wrap().gap_1();
                    for (j, (value, label)) in options.iter().enumerate() {
                        let value = value.clone();
                        let b = btn(format!("{}-{j}", f.key), label.clone());
                        let b = if *v == value { b.primary() } else { b };
                        row = row.child(b.on_click(cx.listener(move |form, _, _, cx| {
                            form.states[i] = State::Value(value.clone());
                            cx.notify();
                        })));
                    }
                    group.child(muted(f.label.clone())).child(row)
                }
                (_, State::Line(e)) => group.child(muted(f.label.clone())).child(Input::new(e)),
                (_, State::Area(e)) => group.child(muted(f.label.clone())).child(Textarea::new(e)),
                _ => group,
            };
            body = body.child(group);
        }
        // 注意は、入力欄のスクロールの外に出して常に見せる
        let note = self.spec.warn.and_then(|(_, warn)| warn(&self.values(cx)));
        let mut foot = div().flex().justify_end().gap_2().pt_2().child(btn("cancel", "キャンセル").on_click(|_, w, cx| w.close_dialog(cx)));
        let last = self.spec.actions.len() - 1;
        for (i, (label, _)) in self.spec.actions.iter().enumerate() {
            let b = btn(format!("action-{i}"), *label).disabled(self.busy);
            let b = match i == last {
                true if self.spec.danger => b.danger(),
                true => b.primary(),
                false => b,
            };
            foot = foot.child(b.on_click(cx.listener(move |f, _, w, cx| f.submit(i, w, cx))));
        }
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(body)
            .children(note.map(|n| div().text_color(rgb(WARN)).child(n)))
            .child(div().text_color(rgb(NG)).child(self.error.clone()))
            .child(foot)
    }
}

/// ダイアログを開く。
pub fn open(app: WeakEntity<App>, spec: Spec, window: &mut Window, cx: &mut gpui_kit::App) {
    let states = spec
        .fields
        .iter()
        .map(|f| {
            let value = f.value.clone();
            match f.kind {
                Kind::Text | Kind::Password => {
                    let masked = matches!(f.kind, Kind::Password);
                    State::Line(cx.new(|cx| InputState::new(window, cx).masked(masked).default_value(value)))
                }
                Kind::Multi => State::Area(cx.new(|cx| TextareaState::new(window, cx).rows(4).default_value(value))),
                Kind::Check | Kind::Choice(_) | Kind::Hidden => State::Value(value),
            }
        })
        .collect();
    let title = spec.title.clone();
    let form = cx.new(|_| Form { spec, states, app, error: String::new(), busy: false, accepted: None });
    window.open_dialog(cx, move |d, _, _| d.title(title.clone()).w(px(620.)).child(form.clone()));
}

/// 取り消せない操作の確認。
pub fn confirm(
    app: WeakEntity<App>,
    message: String,
    ok: &'static str,
    req: impl Fn() -> Request + 'static,
    window: &mut Window,
    cx: &mut gpui_kit::App,
) {
    let mut spec = Spec::new("確認", ok, move |_| Ok(req())).message(message);
    spec.danger = true;
    open(app, spec, window, cx);
}

//! 入力のダイアログ。項目の定義と、送る要求の組み立て方を渡して使う。項目の無いものは確認の画面になる。
//!
//! 行を足したり外したりする項目は `Group`（手順、公開ポートなど）。

use super::{btn, muted, App, NG, WARN};
use gpui_kit::component::button::ButtonVariants;
use gpui_kit::component::input::{Input, InputState, Textarea, TextareaState};
use gpui_kit::component::{Disableable, WindowExt};
use gpui_kit::*;
use serde_json::Value;
use std::collections::HashMap;
use std::rc::Rc;
use tsumikiwin_shared::remote::host_key_question;

pub enum Kind {
    Text,
    Password,
    Multi,
    Check,
    /// (値, 表示名)
    Choice(Vec<(String, String)>),
    /// 複数選べる。値は選んだものを改行でつないだ文字列
    Multiple(Vec<String>),
    /// 画面に出さない値
    Hidden,
}

pub struct Field {
    pub key: &'static str,
    pub label: String,
    pub kind: Kind,
    pub value: String,
    /// 出す条件（同じ行、または行の外の項目の値で決める）
    pub show: Option<fn(&Values) -> bool>,
}

pub fn field(key: &'static str, label: impl Into<String>, kind: Kind) -> Field {
    Field { key, label: label.into(), kind, value: String::new(), show: None }
}

impl Field {
    pub fn with(mut self, value: impl Into<String>) -> Self {
        self.value = value.into();
        self
    }
    pub fn when(mut self, show: fn(&Values) -> bool) -> Self {
        self.show = Some(show);
        self
    }
}

/// 行を足したり外したりできる項目のまとまり。
pub struct Group {
    pub key: &'static str,
    pub title: String,
    pub add: &'static str,
    pub template: Rc<dyn Fn() -> Vec<Field>>,
    pub rows: Vec<Vec<Field>>,
    /// 行の順番を入れ替えられる
    pub ordered: bool,
}

impl Group {
    /// 行を、テンプレートの項目に値を入れて作る。
    pub fn new(
        key: &'static str,
        title: impl Into<String>,
        add: &'static str,
        template: impl Fn() -> Vec<Field> + 'static,
        rows: Vec<Vec<(&'static str, String)>>,
    ) -> Self {
        let template: Rc<dyn Fn() -> Vec<Field>> = Rc::new(template);
        let rows = rows.into_iter().map(|values| filled(template(), &values)).collect();
        Self { key, title: title.into(), add, template, rows, ordered: false }
    }
    pub fn ordered(mut self) -> Self {
        self.ordered = true;
        self
    }
}

fn filled(mut fields: Vec<Field>, values: &[(&'static str, String)]) -> Vec<Field> {
    for f in &mut fields {
        if let Some((_, v)) = values.iter().find(|(k, _)| *k == f.key) {
            f.value = v.clone();
        }
    }
    fields
}

/// 入力した値。
#[derive(Default)]
pub struct Values {
    map: HashMap<&'static str, String>,
    groups: HashMap<&'static str, Vec<Values>>,
}

impl Values {
    pub fn get(&self, key: &str) -> &str {
        self.map.get(key).map_or("", |s| s.trim())
    }
    /// 前後の空白も値の一部になる項目（パスワード・シークレット）。
    pub fn raw(&self, key: &str) -> &str {
        self.map.get(key).map_or("", String::as_str)
    }
    pub fn on(&self, key: &str) -> bool {
        self.get(key) == "1"
    }
    /// 複数行の入力欄の、空でない行。
    pub fn lines(&self, key: &str) -> Vec<String> {
        self.get(key).lines().map(str::trim).filter(|l| !l.is_empty()).map(String::from).collect()
    }
    /// まとまりの行。
    pub fn rows(&self, key: &str) -> &[Values] {
        self.groups.get(key).map_or(&[], Vec::as_slice)
    }
}

pub struct Request {
    pub method: &'static str,
    pub path: String,
    pub body: Option<Value>,
    pub done: &'static str,
    /// 送る前に確かめる文。あれば、もう一度押されるまで送らない
    pub confirm: Option<String>,
}

pub fn request(method: &'static str, path: impl Into<String>, body: Value, done: &'static str) -> Result<Request, String> {
    Ok(Request { method, path: path.into(), body: Some(body), done, confirm: None })
}

type Submit = Rc<dyn Fn(&Values) -> Result<Vec<Request>, String>>;
/// 入力中に出し続ける注意。
type Note = Rc<dyn Fn(&Values) -> Option<String>>;
/// ダイアログの中身を書き換える操作（見本、ファイルの読み込みなど）。
type Tool = Rc<dyn Fn(&mut Form, &mut Window, &mut Context<Form>)>;

pub struct Spec {
    pub title: String,
    pub message: String,
    pub fields: Vec<Field>,
    pub groups: Vec<Group>,
    pub danger: bool,
    /// (ボタンの表示名, 要求)。最後のものが主操作
    pub actions: Vec<(&'static str, Submit)>,
    /// 選ぶと項目にまとめて値を入れる（履歴・テンプレート）
    pub presets: Vec<(String, Vec<(&'static str, String)>)>,
    pub tools: Vec<(&'static str, Tool)>,
    /// 入力の内容から作る注意（あるあいだは画面に出す）
    pub note: Option<Note>,
}

fn one(f: impl Fn(&Values) -> Result<Request, String> + 'static) -> Submit {
    Rc::new(move |v| f(v).map(|r| vec![r]))
}

impl Spec {
    fn empty(title: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            message: String::new(),
            fields: vec![],
            groups: vec![],
            danger: false,
            actions: vec![],
            presets: vec![],
            tools: vec![],
            note: None,
        }
    }
    pub fn new(title: impl Into<String>, ok: &'static str, submit: impl Fn(&Values) -> Result<Request, String> + 'static) -> Self {
        let mut s = Self::empty(title);
        s.actions.push((ok, one(submit)));
        s
    }
    /// 複数の要求を順に送る。
    pub fn many(title: impl Into<String>, ok: &'static str, submit: impl Fn(&Values) -> Result<Vec<Request>, String> + 'static) -> Self {
        let mut s = Self::empty(title);
        s.actions.push((ok, Rc::new(submit)));
        s
    }
    pub fn fields(mut self, fields: Vec<Field>) -> Self {
        self.fields = fields;
        self
    }
    pub fn group(mut self, group: Group) -> Self {
        self.groups.push(group);
        self
    }
    pub fn message(mut self, m: impl Into<String>) -> Self {
        self.message = m.into();
        self
    }
    /// 主操作の左に置く操作を足す。
    pub fn also(mut self, label: &'static str, submit: impl Fn(&Values) -> Result<Request, String> + 'static) -> Self {
        self.actions.insert(0, (label, one(submit)));
        self
    }
    pub fn tool(mut self, label: &'static str, run: impl Fn(&mut Form, &mut Window, &mut Context<Form>) + 'static) -> Self {
        self.tools.push((label, Rc::new(run)));
        self
    }
    pub fn note(mut self, note: impl Fn(&Values) -> Option<String> + 'static) -> Self {
        self.note = Some(Rc::new(note));
        self
    }
}

enum State {
    Line(Entity<InputState>),
    Area(Entity<TextareaState>),
    Value(String),
}

struct Item {
    field: Field,
    state: State,
}

fn item(field: Field, window: &mut Window, cx: &mut gpui_kit::App) -> Item {
    let value = field.value.clone();
    let state = match field.kind {
        Kind::Text | Kind::Password => {
            let masked = matches!(field.kind, Kind::Password);
            State::Line(cx.new(|cx| InputState::new(window, cx).masked(masked).default_value(value)))
        }
        Kind::Multi => State::Area(cx.new(|cx| TextareaState::new(window, cx).rows(3).default_value(value))),
        Kind::Check | Kind::Choice(_) | Kind::Multiple(_) | Kind::Hidden => State::Value(value),
    };
    Item { field, state }
}

fn items(fields: Vec<Field>, window: &mut Window, cx: &mut gpui_kit::App) -> Vec<Item> {
    fields.into_iter().map(|f| item(f, window, cx)).collect()
}

fn read(items: &[Item], cx: &gpui_kit::App) -> HashMap<&'static str, String> {
    items
        .iter()
        .map(|i| {
            let v = match &i.state {
                State::Line(e) => e.read(cx).value().to_string(),
                State::Area(e) => e.read(cx).value().to_string(),
                State::Value(v) => v.clone(),
            };
            (i.field.key, v)
        })
        .collect()
}

struct Rows {
    group: Group,
    rows: Vec<Vec<Item>>,
}

/// 項目の場所。`None` は行の外、`Some((まとまり, 行))` は行の中。
type At = (Option<(usize, usize)>, usize);

pub struct Form {
    title: String,
    message: String,
    items: Vec<Item>,
    groups: Vec<Rows>,
    danger: bool,
    actions: Vec<(&'static str, Submit)>,
    presets: Vec<(String, Vec<(&'static str, String)>)>,
    tools: Vec<(&'static str, Tool)>,
    note: Option<Note>,
    app: WeakEntity<App>,
    error: String,
    busy: bool,
    /// 確認済みの注意
    accepted: Option<String>,
}

impl Form {
    fn values(&self, cx: &gpui_kit::App) -> Values {
        let groups = self
            .groups
            .iter()
            .map(|g| (g.group.key, g.rows.iter().map(|r| Values { map: read(r, cx), groups: HashMap::new() }).collect()))
            .collect();
        Values { map: read(&self.items, cx), groups }
    }

    pub fn value(&self, key: &str, cx: &gpui_kit::App) -> String {
        self.values(cx).get(key).to_string()
    }

    pub fn set_error(&mut self, error: impl Into<String>, cx: &mut Context<Self>) {
        self.error = error.into();
        cx.notify();
    }

    fn put(item: &mut Item, value: String, window: &mut Window, cx: &mut Context<Self>) {
        match &mut item.state {
            State::Line(e) => e.update(cx, |s, cx| s.set_value(value, window, cx)),
            State::Area(e) => e.update(cx, |s, cx| s.set_value(value, window, cx)),
            State::Value(v) => *v = value,
        }
    }

    /// 行の外の項目に値を入れる。
    pub fn set(&mut self, values: &[(&'static str, String)], window: &mut Window, cx: &mut Context<Self>) {
        for (key, value) in values {
            if let Some(i) = self.items.iter_mut().find(|i| i.field.key == *key) {
                Self::put(i, value.clone(), window, cx);
            }
        }
        cx.notify();
    }

    /// まとまりの行を入れ替える。
    pub fn set_rows(&mut self, key: &str, rows: Vec<Vec<(&'static str, String)>>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(g) = self.groups.iter_mut().find(|g| g.group.key == key) else { return };
        g.rows = rows.iter().map(|values| items(filled((g.group.template)(), values), window, cx)).collect();
        cx.notify();
    }

    fn value_of(&mut self, at: At) -> Option<&mut String> {
        let item = match at.0 {
            Some((g, r)) => self.groups.get_mut(g)?.rows.get_mut(r)?.get_mut(at.1),
            None => self.items.get_mut(at.1),
        }?;
        match &mut item.state {
            State::Value(v) => Some(v),
            _ => None,
        }
    }

    fn submit(&mut self, action: usize, window: &mut Window, cx: &mut Context<Self>) {
        let values = self.values(cx);
        let requests = match (self.actions[action].1)(&values) {
            Ok(r) => r,
            Err(e) => return self.set_error(e, cx),
        };
        let confirm: Vec<String> = requests.iter().filter_map(|r| r.confirm.clone()).collect();
        let confirm = (!confirm.is_empty()).then(|| confirm.join("\n"));
        if confirm.is_some() && confirm != self.accepted {
            let message = format!("{}\nよろしければ、もう一度押してください。", confirm.as_deref().unwrap_or_default());
            self.accepted = confirm;
            return self.set_error(message, cx);
        }
        let Ok(client) = self.app.read_with(cx, |a, _| a.client.clone()) else { return };
        self.busy = true;
        self.error.clear();
        cx.spawn_in(window, async move |this, cx| {
            let (mut done, mut errors) = (String::new(), vec![]);
            let mut stopped = false;
            let mut removed_original = false;
            let mut host_key = Value::Null;
            let mut entered = None;
            for req in requests {
                let r = client.call(req.method, &req.path, req.body).await;
                if r.ok() {
                    done = r.body["message"].as_str().unwrap_or(req.done).to_string();
                    // 接続先を切り替えた
                    entered = r.body["user"].is_object().then_some(r.body);
                } else if r.body["host_key"].is_object() {
                    host_key = r.body["host_key"].clone();
                    stopped = true;
                    break;
                } else {
                    errors.push(r.message());
                    removed_original = r.body["data"]["removed_original"] == true;
                    // コンテナは変わっているのに後の処理が失敗した場合は、続きの要求も送る
                    if r.body["applied"] != true {
                        stopped = true;
                        break;
                    }
                }
            }
            let _ = this.update_in(cx, |form, window, cx| {
                form.busy = false;
                if removed_original {
                    let name = form.values(cx).get("replace_name").to_string();
                    form.set(&[("replace", String::new()), ("name", name)], window, cx);
                    errors.insert(0, "元のコンテナは削除しましたが、作成に失敗しました。内容を直して、もう一度実行してください。".into());
                }
                // 初めてのホストは、指紋を見せて、もう一度押されたら接続する
                if host_key.is_object() {
                    let label = form.value("label", cx);
                    form.set(&[("fingerprint", host_key["fingerprint"].as_str().unwrap_or("").to_string())], window, cx);
                    errors.push(format!("{}\n\n同じなら、もう一度「接続」を押してください。", host_key_question(&label, &host_key)));
                }
                if stopped {
                    form.error = errors.join("\n");
                } else {
                    let notice = if errors.is_empty() { (true, done) } else { (false, errors.join("\n")) };
                    let _ = form.app.update(cx, |app, cx| {
                        if let Some(body) = &entered {
                            app.entered(body, cx);
                        }
                        app.notice = Some(notice);
                        app.selected.clear();
                        app.refresh(cx);
                        cx.notify();
                    });
                    window.close_dialog(cx);
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn widget(&self, item: &Item, at: At, cx: &mut Context<Self>) -> Div {
        let group = div().flex().flex_col().gap_1().min_w(px(0.));
        let key = item.field.key;
        let id = match at.0 {
            Some((g, r)) => format!("{key}-{g}-{r}"),
            None => key.to_string(),
        };
        let label = item.field.label.clone();
        match (&item.field.kind, &item.state) {
            (Kind::Check, State::Value(v)) => {
                let on = v == "1";
                let mark = if on { "☑" } else { "☐" };
                group.child(btn(id, format!("{mark} {label}")).ghost().on_click(cx.listener(move |form, _, _, cx| {
                    if let Some(v) = form.value_of(at) {
                        *v = if on { String::new() } else { "1".into() };
                    }
                    cx.notify();
                })))
            }
            (Kind::Choice(options), State::Value(v)) => {
                let mut row = div().flex().flex_wrap().gap_1();
                for (j, (value, text)) in options.iter().enumerate() {
                    let value = value.clone();
                    let b = btn(format!("{id}-{j}"), text.clone());
                    let b = if *v == value { b.primary() } else { b };
                    row = row.child(b.on_click(cx.listener(move |form, _, _, cx| {
                        if let Some(v) = form.value_of(at) {
                            *v = value.clone();
                        }
                        cx.notify();
                    })));
                }
                group.child(muted(label)).child(row)
            }
            (Kind::Multiple(options), State::Value(v)) => {
                let mut row = div().flex().flex_wrap().gap_1();
                for (j, option) in options.iter().enumerate() {
                    let option = option.clone();
                    let on = v.lines().any(|l| l == option);
                    let mark = if on { "☑" } else { "☐" };
                    row = row.child(btn(format!("{id}-{j}"), format!("{mark} {option}")).on_click(cx.listener(move |form, _, _, cx| {
                        if let Some(v) = form.value_of(at) {
                            let mut list: Vec<&str> = v.lines().filter(|l| *l != option).collect();
                            if !on {
                                list.push(&option);
                            }
                            *v = list.join("\n");
                        }
                        cx.notify();
                    })));
                }
                group.child(muted(label)).child(row)
            }
            (_, State::Line(e)) => group.child(muted(label)).child(Input::new(e)),
            (_, State::Area(e)) => group.child(muted(label)).child(Textarea::new(e)),
            _ => group,
        }
    }

    /// 条件に合う項目を並べる。
    fn fields(&self, items: &[Item], row: Option<(usize, usize)>, values: &Values, cx: &mut Context<Self>) -> Vec<Div> {
        items
            .iter()
            .enumerate()
            .filter(|(_, i)| !matches!(i.field.kind, Kind::Hidden) && i.field.show.is_none_or(|show| show(values)))
            .map(|(n, i)| self.widget(i, (row, n), cx))
            .collect()
    }

    fn group_view(&self, g: usize, values: &Values, cx: &mut Context<Self>) -> Div {
        let rows = &self.groups[g];
        let ordered = rows.group.ordered;
        let mut out = div().flex().flex_col().gap_1().child(div().font_weight(FontWeight::BOLD).child(rows.group.title.clone()));
        let last = rows.rows.len().saturating_sub(1);
        for (r, row) in rows.rows.iter().enumerate() {
            let none = Values::default();
            let row_values = values.rows(rows.group.key).get(r).unwrap_or(&none);
            let mut tools = div().flex().justify_end().gap_1();
            if ordered {
                for (id, text, to) in [("up", "↑", r.checked_sub(1)), ("down", "↓", (r < last).then_some(r + 1))] {
                    tools = tools.child(btn(format!("{id}-{g}-{r}"), text).ghost().disabled(to.is_none()).on_click(cx.listener(
                        move |f, _, _, cx| {
                            if let Some(to) = to {
                                f.groups[g].rows.swap(r, to);
                                cx.notify();
                            }
                        },
                    )));
                }
            }
            tools = tools.child(btn(format!("remove-{g}-{r}"), "✕ 外す").ghost().on_click(cx.listener(move |f, _, _, cx| {
                f.groups[g].rows.remove(r);
                cx.notify();
            })));
            out = out.child(
                div()
                    .border_1()
                    .border_color(rgb(super::LINE))
                    .rounded(px(8.))
                    .p_2()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .children(self.fields(row, Some((g, r)), row_values, cx))
                    .child(tools),
            );
        }
        out.child(div().flex().child(btn(format!("add-{g}"), format!("＋ {}", rows.group.add)).on_click(cx.listener(
            move |f, _, w, cx| {
                let fields = (f.groups[g].group.template)();
                let row = items(fields, w, cx);
                f.groups[g].rows.push(row);
                cx.notify();
            },
        ))))
    }
}

impl Render for Form {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let height = window.viewport_size().height - px(300.);
        let values = self.values(cx);
        let mut body = div().id("form-body").max_h(height).overflow_y_scroll().flex().flex_col().gap_2();
        if !self.message.is_empty() {
            body = body.child(div().child(self.message.clone()));
        }
        if !self.presets.is_empty() {
            let mut row = div().id("presets").max_h(px(96.)).overflow_y_scroll().flex().flex_wrap().gap_1();
            for (i, (label, _)) in self.presets.iter().enumerate() {
                row = row.child(btn(format!("preset-{i}"), label.clone()).on_click(cx.listener(move |f, _, w, cx| {
                    let values = f.presets[i].1.clone();
                    f.set(&values, w, cx);
                })));
            }
            body = body.child(muted("履歴・テンプレートから入力")).child(row);
        }
        if !self.tools.is_empty() {
            let mut row = div().flex().flex_wrap().gap_1();
            for (i, (label, run)) in self.tools.iter().enumerate() {
                let run = run.clone();
                row = row.child(btn(format!("tool-{i}"), *label).on_click(cx.listener(move |f, _, w, cx| run(f, w, cx))));
            }
            body = body.child(row);
        }
        for child in self.fields(&self.items, None, &values, cx) {
            body = body.child(child);
        }
        for g in 0..self.groups.len() {
            body = body.child(self.group_view(g, &values, cx));
        }
        let mut foot = div()
            .flex()
            .flex_wrap()
            .justify_end()
            .gap_2()
            .pt_2()
            .child(btn("cancel", "キャンセル").on_click(|_, w, cx| w.close_dialog(cx)));
        let last = self.actions.len().saturating_sub(1);
        for (i, (label, _)) in self.actions.iter().enumerate() {
            let b = btn(format!("action-{i}"), *label).disabled(self.busy);
            let b = match i == last {
                true if self.danger => b.danger(),
                true => b.primary(),
                false => b,
            };
            foot = foot.child(b.on_click(cx.listener(move |f, _, w, cx| f.submit(i, w, cx))));
        }
        // 注意は、入力欄のスクロールの外に出して常に見せる
        let note = self.note.as_ref().and_then(|note| note(&values));
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(body)
            .children(note.map(|n| div().max_h(px(120.)).overflow_hidden().text_color(rgb(WARN)).child(n)))
            .child(div().id("form-error").max_h(px(250.)).overflow_y_scroll().text_color(rgb(NG)).child(self.error.clone()))
            .child(foot)
    }
}

/// ダイアログを開く。
pub fn open(app: WeakEntity<App>, spec: Spec, window: &mut Window, cx: &mut gpui_kit::App) {
    let fields = items(spec.fields, window, cx);
    let groups = spec
        .groups
        .into_iter()
        .map(|mut group| {
            let rows = std::mem::take(&mut group.rows).into_iter().map(|r| items(r, window, cx)).collect();
            Rows { group, rows }
        })
        .collect();
    let form = cx.new(|_| Form {
        title: spec.title,
        message: spec.message,
        items: fields,
        groups,
        danger: spec.danger,
        actions: spec.actions,
        presets: spec.presets,
        tools: spec.tools,
        note: spec.note,
        app,
        error: String::new(),
        busy: false,
        accepted: None,
    });
    window.open_dialog(cx, move |d, _, cx| d.title(form.read(cx).title.clone()).w(px(620.)).child(form.clone()));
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

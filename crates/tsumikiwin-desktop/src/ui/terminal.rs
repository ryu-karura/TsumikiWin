//! ログ・テキストの表示と、コンテナの対話端末（`alacritty_terminal` で画面の内容を作る）。

use super::{btn, muted, CON, CONINK, NG};
use crate::client::{Client, TermIn};
use alacritty_terminal::event::{Event, EventListener};
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line, Point as Cell, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::color::Colors;
use alacritty_terminal::term::{Config, Term, TermMode};
use alacritty_terminal::vte::ansi::{Color, CursorShape, Processor};
use gpui_kit::component::button::ButtonVariants;
use gpui_kit::component::WindowExt;
use gpui_kit::*;
use std::cell::Cell as StdCell;
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};

/// 保持するログの行数の上限。
const MAX_LINES: usize = 5000;

pub struct Lines {
    lines: Vec<SharedString>,
    scroll: UniformListScrollHandle,
    follow: bool,
}

impl Render for Lines {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let list = uniform_list(
            "lines",
            self.lines.len(),
            cx.processor(|this, range: std::ops::Range<usize>, _, _| {
                range.map(|i| div().whitespace_nowrap().child(this.lines[i].clone())).collect::<Vec<_>>()
            }),
        )
        .track_scroll(&self.scroll)
        .size_full();
        let text = self.lines.join("\n");
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .h(px(440.))
                    .p_2()
                    .rounded(px(8.))
                    .bg(rgb(CON))
                    .text_color(rgb(CONINK))
                    .font_family("Consolas")
                    .text_size(px(12.))
                    .child(list),
            )
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .child(btn("copy", "コピー").on_click(move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(text.clone()))))
                    .child(btn("close", "閉じる").on_click(|_, w, cx| w.close_dialog(cx))),
            )
    }
}

fn open_lines(
    title: &'static str,
    lines: Vec<SharedString>,
    rx: Option<UnboundedReceiver<String>>,
    window: &mut Window,
    cx: &mut gpui_kit::App,
) {
    let view = cx.new(|cx| {
        if let Some(mut rx) = rx {
            cx.spawn(async move |this, cx| {
                while let Some(first) = rx.recv().await {
                    let mut batch = vec![first];
                    while let Ok(more) = rx.try_recv() {
                        batch.push(more);
                    }
                    let ok = this.update(cx, |v: &mut Lines, cx| {
                        v.lines.extend(batch.iter().flat_map(|t| t.lines()).map(|l| SharedString::from(l.to_string())));
                        let extra = v.lines.len().saturating_sub(MAX_LINES);
                        v.lines.drain(..extra);
                        if v.follow && !v.lines.is_empty() {
                            v.scroll.scroll_to_item(v.lines.len() - 1, ScrollStrategy::Bottom);
                        }
                        cx.notify();
                    });
                    if ok.is_err() {
                        break;
                    }
                }
            })
            .detach();
        }
        Lines { lines, scroll: UniformListScrollHandle::new(), follow: true }
    });
    window.open_dialog(cx, move |d, _, _| d.title(title).w(px(900.)).child(view.clone()));
}

pub fn open_text(title: &'static str, text: String, window: &mut Window, cx: &mut gpui_kit::App) {
    open_lines(title, text.lines().map(|l| SharedString::from(l.to_string())).collect(), None, window, cx);
}

pub fn open_logs(client: Arc<Client>, id: &str, window: &mut Window, cx: &mut gpui_kit::App) {
    let rx = client.follow(&format!("/containers/{id}/logs"));
    open_lines("ログ", vec![], Some(rx), window, cx);
}

pub fn open_job(client: Arc<Client>, id: &str, window: &mut Window, cx: &mut gpui_kit::App) {
    let rx = client.follow(&format!("/jobs/{id}/stream"));
    open_lines("ジョブの進捗", vec![], Some(rx), window, cx);
}

/// 端末が返す応答（カーソル位置の問い合わせなど）をコンテナへ送る。
#[derive(Clone)]
struct Reply(UnboundedSender<TermIn>);

impl EventListener for Reply {
    fn send_event(&self, event: Event) {
        if let Event::PtyWrite(s) = event {
            let _ = self.0.send(TermIn::Data(s.into_bytes()));
        }
    }
}

const FONT_SIZE: f32 = 12.;
const LINE_HEIGHT: f32 = 16.;
/// ダイアログの幅と、端末の左右の余白の合計。
const WIDTH: f32 = 960.;
const PADDING: f32 = 56.;

/// 端末の桁と行。
#[derive(Clone, Copy, PartialEq, Debug)]
struct Size {
    cols: u16,
    rows: u16,
}

impl Default for Size {
    fn default() -> Self {
        Self { cols: 100, rows: 30 }
    }
}

impl Size {
    /// ウィンドウの大きさと文字の幅から決める。
    fn fit(width: f32, height: f32, char_width: f32) -> Self {
        let cols = ((WIDTH.min(width - 40.) - PADDING) / char_width.max(1.)) as u16;
        // 見出し・ボタン・説明と、ダイアログの余白の分を引く
        let rows = ((height - 280.) / LINE_HEIGHT) as u16;
        Self { cols: cols.clamp(20, 300), rows: rows.clamp(5, 100) }
    }
}

impl Dimensions for Size {
    fn total_lines(&self) -> usize {
        usize::from(self.rows)
    }
    fn screen_lines(&self) -> usize {
        usize::from(self.rows)
    }
    fn columns(&self) -> usize {
        usize::from(self.cols)
    }
}

pub struct Terminal {
    client: Arc<Client>,
    id: String,
    shell: &'static str,
    term: Term<Reply>,
    parser: Processor,
    input: UnboundedSender<TermIn>,
    ended: Option<String>,
    focus: FocusHandle,
    generation: u32,
    size: Size,
    char_width: f32,
    /// 画面に描いた端末の文字の左上
    origin: Rc<StdCell<gpui_kit::Point<Pixels>>>,
    dragging: bool,
}

impl Terminal {
    fn connect(&mut self, shell: &'static str, cx: &mut Context<Self>) {
        let (input, mut output) = self.client.terminal(&self.id, shell, self.size.cols, self.size.rows);
        self.shell = shell;
        self.term = Term::new(Config::default(), &self.size, Reply(input.clone()));
        self.parser = Processor::new();
        self.input = input;
        self.ended = None;
        self.generation += 1;
        let generation = self.generation;
        cx.spawn(async move |this, cx| {
            while let Some(m) = output.recv().await {
                let ok = this.update(cx, |t: &mut Terminal, cx| {
                    if t.generation != generation {
                        return false;
                    }
                    match m {
                        Ok(bytes) => t.parser.advance(&mut t.term, &bytes),
                        Err(reason) => t.ended = Some(reason),
                    }
                    cx.notify();
                    true
                });
                if !matches!(ok, Ok(true)) {
                    break;
                }
            }
        })
        .detach();
        cx.notify();
    }

    /// ウィンドウの大きさに合わせる。
    fn fit(&mut self, window: &Window, cx: &mut Context<Self>) {
        let text = window.text_system();
        let id = text.resolve_font(&font("Consolas"));
        self.char_width = text.advance(id, px(FONT_SIZE), 'm').map_or(FONT_SIZE * 0.6, |s| f32::from(s.width));
        let view = window.viewport_size();
        let size = Size::fit(f32::from(view.width), f32::from(view.height), self.char_width);
        if size != self.size {
            self.size = size;
            self.term.resize(size);
            let _ = self.input.send(TermIn::Resize(size.cols, size.rows));
            cx.notify();
        }
    }

    /// マウスの位置のセルと、その左右どちら側か。
    fn cell(&self, at: gpui_kit::Point<Pixels>) -> (Cell, Side) {
        let origin = self.origin.get();
        let x = f32::from(at.x - origin.x).max(0.) / self.char_width.max(1.);
        let y = f32::from(at.y - origin.y).max(0.) / LINE_HEIGHT;
        let column = (x as usize).min(usize::from(self.size.cols) - 1);
        let line = (y as i32).min(i32::from(self.size.rows) - 1) - self.term.grid().display_offset() as i32;
        let side = if x.fract() < 0.5 { Side::Left } else { Side::Right };
        (Cell::new(Line(line), Column(column)), side)
    }

    fn copy(&self, cx: &mut gpui_kit::App) -> bool {
        match self.term.selection_to_string().filter(|s| !s.is_empty()) {
            Some(s) => {
                cx.write_to_clipboard(ClipboardItem::new_string(s));
                true
            }
            None => false,
        }
    }

    fn key(&mut self, e: &KeyDownEvent, cx: &mut Context<Self>) {
        let k = &e.keystroke;
        let app_cursor = self.term.mode().contains(TermMode::APP_CURSOR);
        let arrow = |c: char| format!("\x1b{}{c}", if app_cursor { 'O' } else { '[' });
        // 範囲を選んでいるときの Ctrl+C はコピー。それ以外は中断を送る
        if k.modifiers.control && k.key == "c" && self.copy(cx) {
            self.term.selection = None;
            cx.stop_propagation();
            cx.notify();
            return;
        }
        let data: String = if k.modifiers.control && k.key == "v" {
            cx.read_from_clipboard().and_then(|c| c.text()).unwrap_or_default().replace("\r\n", "\r").replace('\n', "\r")
        } else if k.modifiers.control {
            match k.key.bytes().next() {
                Some(b) if k.key.len() == 1 && b.is_ascii_alphabetic() => ((b.to_ascii_lowercase() - b'a' + 1) as char).to_string(),
                _ => return,
            }
        } else {
            match k.key.as_str() {
                "enter" => "\r".into(),
                "backspace" => "\x7f".into(),
                "tab" => "\t".into(),
                "escape" => "\x1b".into(),
                "up" => arrow('A'),
                "down" => arrow('B'),
                "right" => arrow('C'),
                "left" => arrow('D'),
                "home" => arrow('H'),
                "end" => arrow('F'),
                "delete" => "\x1b[3~".into(),
                "pageup" => "\x1b[5~".into(),
                "pagedown" => "\x1b[6~".into(),
                "space" => " ".into(),
                _ => match &k.key_char {
                    Some(c) => c.clone(),
                    None => return,
                },
            }
        };
        self.term.selection = None;
        let _ = self.input.send(TermIn::Data(data.into_bytes()));
        cx.stop_propagation();
    }
}

/// 1 行の文字と、色などが既定と違う範囲。
#[derive(Default)]
struct Row {
    text: String,
    styles: Vec<(Range<usize>, Style)>,
}

#[derive(Clone, Copy, Default, PartialEq, Debug)]
struct Style {
    fg: Option<u32>,
    bg: Option<u32>,
    bold: bool,
    underline: bool,
    strike: bool,
}

impl From<Style> for HighlightStyle {
    fn from(s: Style) -> Self {
        HighlightStyle {
            color: s.fg.map(|c| rgb(c).into()),
            background_color: s.bg.map(|c| rgb(c).into()),
            font_weight: s.bold.then_some(FontWeight::BOLD),
            underline: s.underline.then(|| UnderlineStyle { thickness: px(1.), ..Default::default() }),
            strikethrough: s.strike.then(|| StrikethroughStyle { thickness: px(1.), ..Default::default() }),
            ..Default::default()
        }
    }
}

/// 基本の 16 色（暗い背景で読める値）。
const PALETTE: [u32; 16] = [
    0x3b4a63, 0xe06c75, 0x8ccf7e, 0xe5c07b, 0x6ca8f0, 0xc792ea, 0x56c8d8, 0xc8d3e6, 0x6b7d99, 0xff8a93, 0xaee89f, 0xffd98e, 0x8fc1ff,
    0xddb0ff, 0x7fe3f0, 0xffffff,
];

/// 256 色の番号を RGB にする。
fn indexed(i: u8) -> u32 {
    match i {
        0..=15 => PALETTE[usize::from(i)],
        16..=231 => {
            let n = u32::from(i) - 16;
            let level = |v: u32| if v == 0 { 0 } else { 55 + v * 40 };
            level(n / 36) << 16 | level(n / 6 % 6) << 8 | level(n % 6)
        }
        _ => (8 + (u32::from(i) - 232) * 10) * 0x01_01_01,
    }
}

/// セルの色を RGB にする。端末の既定の色なら `None`。コンテナが色の定義を変えていれば、それを使う。
fn resolve(color: Color, colors: &Colors) -> Option<u32> {
    let custom = |i: usize| colors[i].map(|c| u32::from(c.r) << 16 | u32::from(c.g) << 8 | u32::from(c.b));
    match color {
        Color::Spec(c) => Some(u32::from(c.r) << 16 | u32::from(c.g) << 8 | u32::from(c.b)),
        Color::Indexed(i) => custom(usize::from(i)).or_else(|| Some(indexed(i))),
        Color::Named(n) => {
            let i = n as usize;
            custom(i).or_else(|| PALETTE.get(i).copied())
        }
    }
}

/// 各色の明るさを 2/3 にする。
fn dim(c: u32) -> u32 {
    let part = |shift: u32| ((c >> shift & 0xff) * 2 / 3) << shift;
    part(16) | part(8) | part(0)
}

/// 端末の画面を、行ごとの文字と色にする。
fn screen<T: EventListener>(term: &Term<T>) -> Vec<Row> {
    let mut rows: Vec<Row> = (0..term.screen_lines()).map(|_| Row::default()).collect();
    let content = term.renderable_content();
    let cursor = (content.cursor.shape != CursorShape::Hidden).then_some(content.cursor.point);
    for c in content.display_iter {
        let line = c.point.line.0 + content.display_offset as i32;
        if c.flags.contains(Flags::WIDE_CHAR_SPACER) {
            continue;
        }
        let Some(row) = usize::try_from(line).ok().and_then(|l| rows.get_mut(l)) else { continue };
        let mut fg = resolve(c.fg, content.colors);
        let mut bg = resolve(c.bg, content.colors);
        if c.flags.contains(Flags::DIM) {
            fg = Some(dim(fg.unwrap_or(CONINK)));
        }
        // 反転・カーソル・選んだ範囲は、前景と背景を入れ替えて表す
        let selected = content.selection.is_some_and(|s| s.contains(c.point));
        if (c.flags.contains(Flags::INVERSE) != (cursor == Some(c.point))) != selected {
            (fg, bg) = (Some(bg.unwrap_or(CON)), Some(fg.unwrap_or(CONINK)));
        }
        let style = Style {
            fg,
            bg,
            bold: c.flags.contains(Flags::BOLD),
            underline: c.flags.intersects(Flags::ALL_UNDERLINES),
            strike: c.flags.contains(Flags::STRIKEOUT),
        };
        let start = row.text.len();
        // タブの位置は空白にする
        row.text.push(if c.flags.contains(Flags::HIDDEN) || c.c == '\t' { ' ' } else { c.c });
        if style == Style::default() {
            continue;
        }
        match row.styles.last_mut() {
            Some((range, last)) if range.end == start && *last == style => range.end = row.text.len(),
            _ => row.styles.push((start..row.text.len(), style)),
        }
    }
    rows
}

impl Render for Terminal {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.fit(window, cx);
        let mut shells = div().flex().gap_1();
        for shell in ["sh", "bash"] {
            let b = btn(shell, shell);
            let b = if self.shell == shell { b.primary() } else { b };
            shells = shells.child(b.on_click(cx.listener(move |t, _, w, cx| {
                t.connect(shell, cx);
                w.focus(&t.focus, cx);
            })));
        }
        let screen = div()
            .id("screen")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|t, e, _, cx| t.key(e, cx)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|t, e: &MouseDownEvent, w, cx| {
                    w.focus(&t.focus, cx);
                    let (point, side) = t.cell(e.position);
                    t.term.selection = Some(Selection::new(SelectionType::Simple, point, side));
                    t.dragging = true;
                    cx.notify();
                }),
            )
            .on_mouse_move(cx.listener(|t, e: &MouseMoveEvent, _, cx| {
                if t.dragging && e.pressed_button == Some(MouseButton::Left) {
                    let (point, side) = t.cell(e.position);
                    if let Some(s) = &mut t.term.selection {
                        s.update(point, side);
                    }
                    cx.notify();
                }
            }))
            .on_mouse_up(MouseButton::Left, cx.listener(|t, _, _, _| t.dragging = false))
            .p_2()
            .rounded(px(8.))
            .bg(rgb(CON))
            .text_color(rgb(CONINK))
            .font_family("Consolas")
            .text_size(px(FONT_SIZE))
            .child(div().relative().child(origin_probe(self.origin.clone())).children(screen(&self.term).into_iter().map(|r| {
                let styles = r.styles.into_iter().map(|(range, style)| (range, HighlightStyle::from(style)));
                div().h(px(LINE_HEIGHT)).whitespace_nowrap().child(StyledText::new(r.text).with_highlights(styles))
            })));
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(shells)
            .children(self.ended.clone().map(|r| div().text_color(rgb(NG)).child(r)))
            .child(screen)
            .child(muted("入力は端末をクリックしてから。ドラッグで範囲を選んで Ctrl+C でコピー、Ctrl+V で貼り付け。"))
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .child(btn("copy", "選んだ範囲をコピー").on_click(cx.listener(|t, _, _, cx| {
                        t.copy(cx);
                    })))
                    .child(btn("close", "閉じる").on_click(|_, w, cx| w.close_dialog(cx))),
            )
    }
}

/// 文字の描画位置を覚える（マウスの位置をセルに直すため）。
fn origin_probe(origin: Rc<StdCell<gpui_kit::Point<Pixels>>>) -> impl IntoElement {
    canvas(move |bounds, _, _| origin.set(bounds.origin), |_, _, _, _| {}).absolute().size_full()
}

pub fn open_terminal(client: Arc<Client>, id: &str, name: &str, window: &mut Window, cx: &mut gpui_kit::App) {
    let id = id.to_string();
    let view = cx.new(|cx| {
        let (input, _) = tokio::sync::mpsc::unbounded_channel();
        let size = Size::default();
        let term = Term::new(Config::default(), &size, Reply(input.clone()));
        let mut t = Terminal {
            client,
            id,
            shell: "sh",
            term,
            parser: Processor::new(),
            input,
            ended: None,
            focus: cx.focus_handle(),
            generation: 0,
            size,
            char_width: FONT_SIZE * 0.6,
            origin: Rc::default(),
            dragging: false,
        };
        t.connect("sh", cx);
        t
    });
    let focus = view.read(cx).focus.clone();
    let title = format!("ターミナル: {name}");
    // Esc はコンテナに送るので、ダイアログは閉じない
    window.open_dialog(cx, move |d, w, _| {
        d.title(title.clone()).w(px(WIDTH).min(w.viewport_size().width - px(40.))).keyboard(false).child(view.clone())
    });
    window.focus(&focus, cx);
}

#[cfg(test)]
mod tests {
    // `gpui_kit` の `test` マクロと重ならないように、使うものだけを読み込む
    use super::{indexed, screen, Reply, Size, Style, CON, CONINK, PALETTE};
    use alacritty_terminal::term::{Config, Term};
    use alacritty_terminal::vte::ansi::Processor;

    #[test]
    fn size_follows_window() {
        assert_eq!(Size::fit(1280., 800., 8.), Size { cols: 113, rows: 32 });
        assert_eq!(Size::fit(100., 100., 8.), Size { cols: 20, rows: 5 });
    }

    #[test]
    fn colors_of_escape_sequences() {
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let mut term = Term::new(Config::default(), &Size::default(), Reply(tx));
        let mut parser: Processor = Processor::new();
        parser.advance(&mut term, b"a\x1b[31;1mbc\x1b[0m\x1b[7md\x1b[0m\x1b[38;2;1;2;3;48;5;21me\x1b[0m");
        let row = &screen(&term)[0];
        assert!(row.text.starts_with("abcde"));
        let style = |at: usize| row.styles.iter().find(|(r, _)| r.contains(&at)).map(|(_, s)| *s);
        assert_eq!(style(0), None);
        assert_eq!(style(1), Some(Style { fg: Some(PALETTE[1]), bold: true, ..Default::default() }));
        assert_eq!(style(2), style(1));
        assert_eq!(style(3), Some(Style { fg: Some(CON), bg: Some(CONINK), ..Default::default() }));
        assert_eq!(style(4), Some(Style { fg: Some(0x010203), bg: Some(0x0000ff), ..Default::default() }));
        // 文字の次の位置はカーソル
        assert_eq!(style(5), Some(Style { fg: Some(CON), bg: Some(CONINK), ..Default::default() }));
        assert_eq!((indexed(232), indexed(255)), (0x080808, 0xeeeeee));
    }
}

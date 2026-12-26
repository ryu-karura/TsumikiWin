//! ログ・テキストの表示と、コンテナの対話端末（`alacritty_terminal` で画面の内容を作る）。

use super::{btn, muted, CON, CONINK, NG};
use crate::client::{Client, TermIn};
use alacritty_terminal::event::{Event, EventListener};
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::{Config, Term, TermMode};
use alacritty_terminal::vte::ansi::Processor;
use gpui_kit::component::button::ButtonVariants;
use gpui_kit::component::WindowExt;
use gpui_kit::*;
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

const COLS: u16 = 100;
const ROWS: u16 = 30;

struct Size;
impl Dimensions for Size {
    fn total_lines(&self) -> usize {
        ROWS as usize
    }
    fn screen_lines(&self) -> usize {
        ROWS as usize
    }
    fn columns(&self) -> usize {
        COLS as usize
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
}

impl Terminal {
    fn connect(&mut self, shell: &'static str, cx: &mut Context<Self>) {
        let (input, mut output) = self.client.terminal(&self.id, shell, COLS, ROWS);
        self.shell = shell;
        self.term = Term::new(Config::default(), &Size, Reply(input.clone()));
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

    fn key(&mut self, e: &KeyDownEvent, cx: &mut Context<Self>) {
        let k = &e.keystroke;
        let app_cursor = self.term.mode().contains(TermMode::APP_CURSOR);
        let arrow = |c: char| format!("\x1b{}{c}", if app_cursor { 'O' } else { '[' });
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
        let _ = self.input.send(TermIn::Data(data.into_bytes()));
        cx.stop_propagation();
    }

    /// 画面の行。色は使わず、文字とカーソルだけを表示する。
    fn screen(&self) -> Vec<String> {
        let mut rows = vec![String::new(); ROWS as usize];
        let content = self.term.renderable_content();
        let cursor = content.cursor.point;
        for c in content.display_iter {
            let line = c.point.line.0 + content.display_offset as i32;
            if c.flags.contains(Flags::WIDE_CHAR_SPACER) {
                continue;
            }
            if let Some(row) = usize::try_from(line).ok().and_then(|l| rows.get_mut(l)) {
                row.push(if c.point == cursor { '█' } else { c.c });
            }
        }
        rows
    }
}

impl Render for Terminal {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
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
            .on_click(cx.listener(|t, _, w, cx| w.focus(&t.focus, cx)))
            .p_2()
            .rounded(px(8.))
            .bg(rgb(CON))
            .text_color(rgb(CONINK))
            .font_family("Consolas")
            .text_size(px(12.))
            .children(self.screen().into_iter().map(|r| div().h(px(16.)).whitespace_nowrap().child(r)));
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(shells)
            .children(self.ended.clone().map(|r| div().text_color(rgb(NG)).child(r)))
            .child(screen)
            .child(muted("入力は端末をクリックしてから。Ctrl+V は貼り付け。"))
            .child(div().flex().justify_end().child(btn("close", "閉じる").on_click(|_, w, cx| w.close_dialog(cx))))
    }
}

pub fn open_terminal(client: Arc<Client>, id: &str, name: &str, window: &mut Window, cx: &mut gpui_kit::App) {
    let id = id.to_string();
    let view = cx.new(|cx| {
        let (input, _) = tokio::sync::mpsc::unbounded_channel();
        let term = Term::new(Config::default(), &Size, Reply(input.clone()));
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
        };
        t.connect("sh", cx);
        t
    });
    let focus = view.read(cx).focus.clone();
    let title = format!("ターミナル: {name}");
    // Esc はコンテナに送るので、ダイアログは閉じない
    window.open_dialog(cx, move |d, _, _| d.title(title.clone()).w(px(860.)).keyboard(false).child(view.clone()));
    window.focus(&focus, cx);
}

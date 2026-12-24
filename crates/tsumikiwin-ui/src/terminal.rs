//! コンテナのターミナル（`container exec --interactive --tty`）。表示は同梱の xterm.js（`vendor/`）。
//!
//! 通信の形式は `tsumikiwin-api` の `ws::container_exec`。文字は Binary、指示と状態は Text（JSON）。

use crate::api;
use leptos::ev;
use leptos::html;
use leptos::prelude::*;
use serde_json::{json, Value};
use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(js_name = Terminal)]
    #[derive(Clone)]
    type Xterm;
    #[wasm_bindgen(constructor, js_class = "Terminal")]
    fn new(options: &JsValue) -> Xterm;
    #[wasm_bindgen(method)]
    fn open(this: &Xterm, parent: &web_sys::HtmlElement);
    #[wasm_bindgen(method)]
    fn write(this: &Xterm, data: &JsValue);
    #[wasm_bindgen(method)]
    fn reset(this: &Xterm);
    #[wasm_bindgen(method)]
    fn focus(this: &Xterm);
    #[wasm_bindgen(method)]
    fn dispose(this: &Xterm);
    #[wasm_bindgen(method, js_name = loadAddon)]
    fn load_addon(this: &Xterm, addon: &Fit);
    #[wasm_bindgen(method, js_name = onData)]
    fn on_data(this: &Xterm, f: &JsValue) -> JsValue;
    #[wasm_bindgen(method, js_name = onResize)]
    fn on_resize(this: &Xterm, f: &JsValue) -> JsValue;
    #[wasm_bindgen(method, js_name = attachCustomKeyEventHandler)]
    fn attach_key_handler(this: &Xterm, f: &JsValue);
    #[wasm_bindgen(method, js_name = hasSelection)]
    fn has_selection(this: &Xterm) -> bool;
    #[wasm_bindgen(method, getter)]
    fn cols(this: &Xterm) -> u32;
    #[wasm_bindgen(method, getter)]
    fn rows(this: &Xterm) -> u32;

    #[wasm_bindgen(js_namespace = FitAddon, js_name = FitAddon)]
    type Fit;
    #[wasm_bindgen(constructor, js_namespace = FitAddon, js_class = "FitAddon")]
    fn new() -> Fit;
    #[wasm_bindgen(method)]
    fn fit(this: &Fit);
}

#[derive(Clone, PartialEq)]
enum State {
    Connecting,
    Open,
    Ended(String),
}

/// 1 回分の接続。drop で切断し、コールバックも外す。
struct Conn {
    ws: web_sys::WebSocket,
    _on_open: Closure<dyn FnMut()>,
    _on_message: Closure<dyn FnMut(web_sys::MessageEvent)>,
    _on_close: Closure<dyn FnMut()>,
}
impl Drop for Conn {
    fn drop(&mut self) {
        self.ws.set_onopen(None);
        self.ws.set_onmessage(None);
        self.ws.set_onclose(None);
        let _ = self.ws.close();
    }
}

/// 画面に出している端末。drop で片付ける。
struct Screen {
    term: Xterm,
    fit: Fit,
    _callbacks: Vec<Box<dyn std::any::Any>>,
}
impl Drop for Screen {
    fn drop(&mut self) {
        self.term.dispose();
    }
}

fn size_json(term: &Xterm) -> Value {
    json!({ "cols": term.cols(), "rows": term.rows() })
}

/// 終了の表示。シェルが無いイメージでは起動直後に終わるため、別のシェルを案内する。
fn exit_text(code: Option<u64>) -> String {
    match code {
        Some(0) => "終了しました".into(),
        Some(c @ (126 | 127)) => {
            format!("終了しました（終了コード {c}）。シェルが無いイメージの可能性があります。別のシェルを選んでください")
        }
        Some(c) => format!("終了しました（終了コード {c}）"),
        None => "ターミナルを起動できませんでした".into(),
    }
}

fn connect(id: &str, shell: &str, screen: StoredValue<Option<Screen>, LocalStorage>, state: RwSignal<State>) -> Option<Conn> {
    let ws = web_sys::WebSocket::new(&api::ws_url(&format!("/containers/{id}/exec"))).ok()?;
    ws.set_binary_type(web_sys::BinaryType::Arraybuffer);
    let (ws2, shell) = (ws.clone(), shell.to_string());
    let on_open = Closure::<dyn FnMut()>::new(move || {
        screen.with_value(|s| {
            let Some(s) = s else { return };
            // Origin だけでは別のポートのページと区別できないため、トークンを最初に送る
            let mut first = size_json(&s.term);
            first["csrf"] = json!(api::csrf());
            first["shell"] = json!(shell);
            let _ = ws2.send_with_str(&first.to_string());
        });
    });
    let on_message = Closure::<dyn FnMut(web_sys::MessageEvent)>::new(move |e: web_sys::MessageEvent| {
        if let Ok(b) = e.data().dyn_into::<js_sys::ArrayBuffer>() {
            screen.with_value(|s| {
                if let Some(s) = s {
                    s.term.write(&js_sys::Uint8Array::new(&b));
                }
            });
            return;
        }
        let v: Value = e.data().as_string().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
        if v["ready"] == true {
            state.set(State::Open);
        } else if let Some(m) = v["error"].as_str() {
            state.set(State::Ended(m.to_string()));
        } else if v.get("exit").is_some() && !matches!(state.get_untracked(), State::Ended(_)) {
            state.set(State::Ended(exit_text(v["exit"].as_u64())));
        }
    });
    let on_close = Closure::<dyn FnMut()>::new(move || {
        if !matches!(state.get_untracked(), State::Ended(_)) {
            state.set(State::Ended("接続が切れました".into()));
        }
    });
    ws.set_onopen(Some(on_open.as_ref().unchecked_ref()));
    ws.set_onmessage(Some(on_message.as_ref().unchecked_ref()));
    ws.set_onclose(Some(on_close.as_ref().unchecked_ref()));
    Some(Conn { ws, _on_open: on_open, _on_message: on_message, _on_close: on_close })
}

/// xterm.js を `el` に開く。入力と大きさの変更は、そのときの接続に送る。
fn open_screen(el: &web_sys::HtmlElement, conn: StoredValue<Option<Conn>, LocalStorage>) -> Screen {
    // 配色は app.css のコンソール（--con など）と同じ値
    let options = json!({
        "cursorBlink": true, "fontSize": 13, "scrollback": 5000,
        "fontFamily": "Consolas, 'Cascadia Mono', 'MS Gothic', monospace",
        "theme": { "background": "#0f1a2b", "foreground": "#d8e4f4", "cursor": "#d8e4f4", "selectionBackground": "#386bb5" },
    });
    let term = Xterm::new(&js_sys::JSON::parse(&options.to_string()).unwrap_or(JsValue::UNDEFINED));
    let fit = Fit::new();
    term.load_addon(&fit);
    term.open(el);
    fit.fit();
    let send = move |f: &dyn Fn(&web_sys::WebSocket)| {
        conn.with_value(|c| {
            if let Some(c) = c.as_ref().filter(|c| c.ws.ready_state() == web_sys::WebSocket::OPEN) {
                f(&c.ws);
            }
        });
    };
    let on_data = Closure::<dyn FnMut(String)>::new(move |s: String| {
        send(&|ws| {
            let _ = ws.send_with_u8_array(s.as_bytes());
        });
    });
    let on_resize = Closure::<dyn FnMut(JsValue)>::new(move |size: JsValue| {
        let get = |k: &str| js_sys::Reflect::get(&size, &k.into()).ok().and_then(|v| v.as_f64()).unwrap_or(0.0) as u32;
        let text = json!({ "cols": get("cols"), "rows": get("rows") }).to_string();
        send(&|ws| {
            let _ = ws.send_with_str(&text);
        });
    });
    // Ctrl+V の貼り付けと、文字を選んでいるときの Ctrl+C のコピーは、ブラウザーに任せる
    let selection = term.clone();
    let on_key = Closure::<dyn FnMut(web_sys::KeyboardEvent) -> bool>::new(move |e: web_sys::KeyboardEvent| {
        if !e.ctrl_key() || e.shift_key() || e.alt_key() {
            return true;
        }
        match e.key().to_lowercase().as_str() {
            "v" => false,
            "c" => !selection.has_selection(),
            _ => true,
        }
    });
    term.on_data(on_data.as_ref());
    term.on_resize(on_resize.as_ref());
    term.attach_key_handler(on_key.as_ref());
    Screen { term, fit, _callbacks: vec![Box::new(on_data), Box::new(on_resize), Box::new(on_key)] }
}

#[component]
pub(crate) fn TerminalDialog(id: String, name: String, on_close: impl Fn() + 'static + Copy + Send + Sync) -> impl IntoView {
    let el = NodeRef::<html::Div>::new();
    let shell = RwSignal::new("/bin/sh".to_string());
    let state = RwSignal::new(State::Connecting);
    let screen = StoredValue::new_local(None::<Screen>);
    let conn = StoredValue::new_local(None::<Conn>);
    let id = StoredValue::new(id);
    let start = move || {
        conn.set_value(None); // 前の接続を切ってから
        state.set(State::Connecting);
        screen.with_value(|s| {
            if let Some(s) = s {
                s.term.reset();
                s.term.focus();
            }
        });
        let c = id.with_value(|id| connect(id, &shell.get_untracked(), screen, state));
        if c.is_none() {
            state.set(State::Ended("接続できません".into()));
        }
        conn.set_value(c);
    };
    // 大きさを測れるように、画面に付いてから開く
    el.on_load(move |_| {
        request_animation_frame(move || {
            if let Some(el) = el.try_get_untracked().flatten() {
                screen.set_value(Some(open_screen(&el, conn)));
                start();
            }
        });
    });
    let resized = window_event_listener(ev::resize, move |_| {
        screen.with_value(|s| {
            if let Some(s) = s {
                s.fit.fit();
            }
        });
    });
    on_cleanup(move || {
        resized.remove();
        conn.set_value(None);
        screen.set_value(None);
    });
    view! {
        <div class="dialog-bg"><div class="dialog term-dialog" id="terminal-dialog" role="dialog" aria-modal="true" aria-labelledby="terminal-title">
            <div class="term-head">
                <h2 id="terminal-title">{format!("ターミナル: {name}")}</h2>
                <span class="badge" id="terminal-state" class:run=move || state.get() == State::Open>
                    {move || match state.get() { State::Connecting => "接続中", State::Open => "接続済み", State::Ended(_) => "終了" }}
                </span>
                <span class="spacer"></span>
                <label class="term-shell">"シェル"
                    <select id="terminal-shell" on:change=move |e| { shell.set(event_target_value(&e)); start(); }>
                        <option value="/bin/sh">"/bin/sh"</option>
                        <option value="/bin/bash">"/bin/bash"</option>
                    </select>
                </label>
            </div>
            {move || match state.get() {
                State::Ended(m) => Some(view! { <div class="msg" id="terminal-message">{m}</div> }),
                _ => None,
            }}
            <div class="term-screen" node_ref=el></div>
            <div class="bar">
                <span class="muted sm">"シェルを切り替えるか閉じると、実行中のコマンドも終わります"</span>
                <span class="spacer"></span>
                <Show when=move || matches!(state.get(), State::Ended(_))><button id="terminal-restart" on:click=move |_| start()>"開き直す"</button></Show>
                <button on:click=move |_| on_close()>"閉じる"</button>
            </div>
        </div></div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exit_text_suggests_another_shell_only_when_missing() {
        assert_eq!(exit_text(Some(0)), "終了しました");
        assert_eq!(exit_text(Some(130)), "終了しました（終了コード 130）");
        assert!(exit_text(Some(127)).contains("別のシェル"));
        assert!(exit_text(None).contains("起動できません"));
    }
}

//! WebSocket：ログ・イベント・ジョブ進捗・対話端末（設計書 7.7 節）。

use crate::handlers::{audit, exec};
use crate::http::{ApiError, Authed};
use crate::jobs::JobState;
use crate::secrets::listed;
use crate::session::{ct_eq, Session, MAX_TERMINALS};
use crate::AppState;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::Response;
use serde_json::json;
use std::sync::Arc;
use std::time::{Duration, Instant};
use wslc_commands as c;
use wslc_model::{parse_list, ContainerSummary};
use wslc_runner::{StreamEvent, TerminalEvent, TerminalInput, TerminalSize};

type St = State<Arc<AppState>>;

async fn pump(mut socket: WebSocket, mut stream: wslc_runner::Stream) {
    loop {
        tokio::select! {
            ev = stream.rx.recv() => match ev {
                Some(StreamEvent::Stdout(l)) => if socket.send(Message::Text(l.into())).await.is_err() { break },
                // 標準エラーもそのまま送る（画面は受け取った文字列を 1 行として出す。ジョブの出力と同じ形）
                Some(StreamEvent::Stderr(l)) => if socket.send(Message::Text(l.into())).await.is_err() { break },
                Some(StreamEvent::Exit(code)) => {
                    let m = code.map_or_else(|| "[終了] 不明".to_string(), |c| format!("[終了] {c}"));
                    let _ = socket.send(Message::Text(m.into())).await;
                    break;
                }
                None => break,
            },
            msg = socket.recv() => match msg {
                None | Some(Err(_)) | Some(Ok(Message::Close(_))) => break,
                _ => {}
            },
        }
    }
    // stream の drop で子プロセスを終了（Job Object を閉じる）
    let _ = socket.send(Message::Close(None)).await;
}

pub async fn container_logs(
    State(state): St,
    Authed(s): Authed,
    Path(id): Path<String>,
    ws: WebSocketUpgrade,
) -> Result<Response, ApiError> {
    let cmd = s.adapt(c::container_logs(&id, true, 1000, true)?);
    state.console.begin(&crate::console::key_of(&s), "stream", &cmd);
    let stream = state.exec.stream(&s.identity, cmd);
    Ok(ws.on_upgrade(move |sock| pump(sock, stream)))
}

pub async fn events(State(state): St, Authed(s): Authed, ws: WebSocketUpgrade) -> Response {
    let stream = state.exec.stream(&s.identity, c::system_events());
    ws.on_upgrade(move |sock| pump(sock, stream))
}

/// 対話端末を開く要求。接続後の最初のメッセージで受け取る。
///
/// WebSocket はヘッダーを付けられず、Origin 検査はポートを区別しない（同じ PC の別のポートで動くページからは
/// Cookie 付きで接続できてしまう）。端末は状態を変える操作なので、CSRF トークンが合うまで何も実行しない。
#[derive(serde::Deserialize)]
struct OpenTerminal {
    csrf: String,
    shell: String,
    cols: u16,
    rows: u16,
}

#[derive(serde::Deserialize)]
struct Resize {
    cols: u16,
    rows: u16,
}

/// 最初のメッセージを待つ時間。
const OPEN_TIMEOUT: Duration = Duration::from_secs(10);
/// ログアウト・期限切れを確かめる間隔。
const SESSION_CHECK: Duration = Duration::from_secs(3);

/// コンテナの対話端末。文字は Binary（両方向）、指示と状態は Text（JSON）で送る。
///
/// - 画面 → サーバー：最初に `OpenTerminal`、以後は `{"cols","rows"}`（大きさの変更）
/// - サーバー → 画面：`{"ready":true}`、`{"error":"…"}`、`{"exit":<終了コード>}`
pub async fn container_exec(State(state): St, Authed(s): Authed, Path(id): Path<String>, ws: WebSocketUpgrade) -> Response {
    let screen = crate::console::current_screen();
    ws.max_message_size(4 * 1024 * 1024)
        .on_upgrade(move |sock| crate::console::SCREEN.scope(screen, async move { terminal(state, s, id, sock).await }))
}

async fn send_json(socket: &mut WebSocket, v: serde_json::Value) -> bool {
    socket.send(Message::Text(v.to_string().into())).await.is_ok()
}

/// 最初のメッセージを確かめ、実行中のコンテナなら実行するコマンドを返す。
async fn open_terminal(
    state: &AppState,
    s: &Session,
    id: &str,
    socket: &mut WebSocket,
) -> Result<(wslc_runner::WslcCommand, TerminalSize), ApiError> {
    let first = tokio::time::timeout(OPEN_TIMEOUT, socket.recv()).await;
    let open: OpenTerminal = match first {
        Ok(Some(Ok(Message::Text(t)))) => serde_json::from_str(&t).map_err(|_| ApiError::bad("端末を開く要求の形式が正しくありません"))?,
        _ => return Err(ApiError::bad("端末を開く要求が届きませんでした")),
    };
    if !ct_eq(&open.csrf, &s.csrf) {
        return Err(ApiError::new(StatusCode::FORBIDDEN, "CSRF トークンが正しくありません"));
    }
    let cmd = c::container_exec(id, &open.shell)?;
    // 画面の一覧は最大 10 秒古いため、開く直前にも確かめる
    let list: Vec<ContainerSummary> = listed(&exec(state, s, c::container_list(true)).await?, parse_list)?;
    match list.iter().find(|x| x.id == id || x.has_name(id)) {
        None => Err(ApiError::new(StatusCode::NOT_FOUND, "コンテナが見つかりません。一覧を確認してください")),
        Some(x) if !x.is_running() => {
            Err(ApiError::new(StatusCode::CONFLICT, "コンテナが停止しています。起動してからターミナルを開いてください"))
        }
        Some(_) => Ok((cmd, TerminalSize::new(open.cols, open.rows))),
    }
}

async fn terminal(state: Arc<AppState>, s: Arc<Session>, id: String, mut socket: WebSocket) {
    let opened = open_terminal(&state, &s, &id, &mut socket).await.and_then(|(cmd, size)| {
        let slot = s.terminals.clone().try_acquire_owned().map_err(|_| {
            ApiError::new(
                StatusCode::TOO_MANY_REQUESTS,
                format!("ターミナルは同時に {MAX_TERMINALS} 個までです。使っていないものを閉じてください"),
            )
        })?;
        Ok((cmd, size, slot))
    });
    // `_slot` は端末が開いている間だけ持つ
    let (cmd, size, _slot) = match opened {
        Ok(x) => x,
        Err(e) => {
            audit(&state, &s, "container exec", &id, "refused");
            send_json(&mut socket, json!({ "error": e.1 })).await;
            let _ = socket.send(Message::Close(None)).await;
            return;
        }
    };
    let cmd = s.adapt(cmd);
    let key = crate::console::key_of(&s);
    // 記録するのは開いたことだけ。打った内容と出力は残さない（秘密を含み得るため）
    let seq = state.console.begin(&key, "terminal", &cmd);
    let start = Instant::now();
    audit(&state, &s, "container exec", &id, "open");
    let mut term = state.exec.terminal(&s.identity, cmd, size);
    let mut check = tokio::time::interval(SESSION_CHECK);
    let (mut outcome, mut exit) = ("success", None);
    let mut alive = send_json(&mut socket, json!({ "ready": true })).await;
    // まだ端末に渡せていない入力。ある間は次の入力を受け取らない（出力は流し続ける）
    let mut pending: Option<TerminalInput> = None;
    while alive {
        tokio::select! {
            ev = term.rx.recv() => match ev {
                Some(TerminalEvent::Output(b)) => alive = socket.send(Message::Binary(b.into())).await.is_ok(),
                Some(TerminalEvent::Error(e)) => alive = send_json(&mut socket, json!({ "error": e })).await,
                Some(TerminalEvent::Exit(code)) => {
                    exit = code;
                    outcome = match code {
                        Some(0) => "success",
                        Some(_) => "failure",
                        None => "launch_error",
                    };
                    send_json(&mut socket, json!({ "exit": code })).await;
                    break;
                }
                None => break,
            },
            slot = term.input.reserve(), if pending.is_some() => match (slot, pending.take()) {
                (Ok(slot), Some(i)) => slot.send(i),
                _ => alive = false,
            },
            msg = socket.recv(), if pending.is_none() => match msg {
                Some(Ok(Message::Binary(b))) => {
                    s.touch(); // 入力は操作とみなす
                    pending = Some(TerminalInput::Data(b.to_vec()));
                }
                Some(Ok(Message::Text(t))) => {
                    if let Ok(r) = serde_json::from_str::<Resize>(&t) {
                        pending = Some(TerminalInput::Resize(TerminalSize::new(r.cols, r.rows)));
                    }
                }
                Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
                None | Some(Err(_)) | Some(Ok(Message::Close(_))) => break,
            },
            // ログアウト・期限切れの後に端末だけが残らないようにする
            _ = check.tick() => {
                if state.sessions.peek(&s.id).is_none() {
                    send_json(&mut socket, json!({ "error": "ログアウトしたか、接続先を切り替えたため、ターミナルを閉じました" })).await;
                    break;
                }
                // 入力を受け取っていない間に画面が消えても気づけるようにする
                alive = socket.send(Message::Ping(Default::default())).await.is_ok();
            }
        }
    }
    drop(term); // 端末の中の wslc を終わらせる
    let _ = socket.send(Message::Close(None)).await;
    state.console.finish(&key, seq, outcome, exit, start.elapsed().as_millis() as u64, "");
    audit(&state, &s, "container exec", &id, "closed");
}

pub async fn job_stream(State(state): St, Authed(s): Authed, Path(id): Path<String>, ws: WebSocketUpgrade) -> Result<Response, ApiError> {
    let (backlog, mut rx, st) =
        state.jobs.subscribe(&id, &s.scope()).ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "ジョブが見つかりません"))?;
    Ok(ws.on_upgrade(move |mut socket| async move {
        for l in backlog {
            if socket.send(Message::Text(l.into())).await.is_err() {
                return;
            }
        }
        if st != JobState::Running {
            let _ = socket.send(Message::Close(None)).await;
            return;
        }
        loop {
            tokio::select! {
                r = rx.recv() => match r {
                    Ok(l) => {
                        let done = l.starts_with("[終了]");
                        if socket.send(Message::Text(l.into())).await.is_err() || done { break }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(_) => break,
                },
                m = socket.recv() => if matches!(m, None | Some(Err(_)) | Some(Ok(Message::Close(_)))) { break },
            }
        }
        let _ = socket.send(Message::Close(None)).await;
    }))
}

//! WebSocket：ログ・イベント・ジョブ進捗（設計書 7.7 節）。

use crate::http::{ApiError, Authed};
use crate::jobs::JobState;
use crate::AppState;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::Response;
use std::sync::Arc;
use wslc_commands as c;
use wslc_runner::StreamEvent;

type St = State<Arc<AppState>>;

async fn pump(mut socket: WebSocket, mut stream: wslc_runner::Stream) {
    loop {
        tokio::select! {
            ev = stream.rx.recv() => match ev {
                Some(StreamEvent::Stdout(l)) => if socket.send(Message::Text(l.into())).await.is_err() { break },
                Some(StreamEvent::Stderr(l)) => {
                    let m = serde_json::json!({ "stderr": l }).to_string();
                    if socket.send(Message::Text(m.into())).await.is_err() { break }
                }
                Some(StreamEvent::Exit(code)) => {
                    let m = serde_json::json!({ "exit": code }).to_string();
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
    let cmd = c::container_logs(&id, true, 1000, true)?;
    state.console.begin(&crate::console::key_of(&s), "stream", &cmd);
    let stream = state.exec.stream(&s.user.identity, cmd);
    Ok(ws.on_upgrade(move |sock| pump(sock, stream)))
}

pub async fn events(State(state): St, Authed(s): Authed, ws: WebSocketUpgrade) -> Response {
    let stream = state.exec.stream(&s.user.identity, c::system_events());
    ws.on_upgrade(move |sock| pump(sock, stream))
}

/// 対話端末は ConPTY（`CreatePseudoConsole`）実装が必要で未実装。
pub async fn container_exec(Authed(_s): Authed, Path(_id): Path<String>) -> ApiError {
    ApiError::new(StatusCode::NOT_IMPLEMENTED, "Exec タブ（ConPTY）は未実装です")
}

pub async fn job_stream(State(state): St, Authed(s): Authed, Path(id): Path<String>, ws: WebSocketUpgrade) -> Result<Response, ApiError> {
    let (backlog, mut rx, st) =
        state.jobs.subscribe(&id, &s.user.sid).ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "ジョブが見つかりません"))?;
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

//! SCM 連携（`windows-service`）。設計書 9.1・9.2 節。

use crate::{parse_args, run};
use anyhow::Result;
use std::ffi::OsString;
use std::sync::mpsc;
use std::time::Duration;
use windows_service::service::{
    ServiceControl, ServiceControlAccept, ServiceExitCode, ServiceState, ServiceStatus, ServiceType, SessionChangeReason,
};
use windows_service::service_control_handler::{self, ServiceControlHandlerResult};
use windows_service::{define_windows_service, service_dispatcher};

const NAME: &str = "TsumikiWinSvc";

define_windows_service!(ffi_service_main, service_main);

pub fn run_as_service() -> Result<()> {
    service_dispatcher::start(NAME, ffi_service_main)?;
    Ok(())
}

fn status(state: ServiceState, accept: ServiceControlAccept, code: u32, wait_hint: Duration) -> ServiceStatus {
    ServiceStatus {
        service_type: ServiceType::OWN_PROCESS,
        current_state: state,
        controls_accepted: accept,
        exit_code: if code == 0 { ServiceExitCode::Win32(0) } else { ServiceExitCode::ServiceSpecific(code) },
        checkpoint: 0,
        wait_hint,
        process_id: None,
    }
}

fn service_main(_args: Vec<OsString>) {
    // 失敗はイベントログ／ログファイルに残す。SCM には ServiceSpecific で通知する
    if let Err(e) = run_service() {
        eprintln!("サービスがエラー終了: {e:#}");
    }
}

fn run_service() -> Result<()> {
    let (stop_tx, stop_rx) = mpsc::channel::<()>();
    // Windows へのサインインとサインアウトをコンテナの自動起動に渡す
    let (logon_tx, logon_rx) = tokio::sync::mpsc::unbounded_channel::<crate::SessionEvent>();
    let handle = service_control_handler::register(NAME, move |c| match c {
        ServiceControl::Stop | ServiceControl::Shutdown => {
            let _ = stop_tx.send(());
            ServiceControlHandlerResult::NoError
        }
        ServiceControl::SessionChange(p) => {
            let id = p.notification.session_id;
            let _ = match p.reason {
                SessionChangeReason::SessionLogon => logon_tx.send(crate::SessionEvent::Logon(id)),
                SessionChangeReason::SessionLogoff => logon_tx.send(crate::SessionEvent::Logoff(id)),
                _ => Ok(()),
            };
            ServiceControlHandlerResult::NoError
        }
        ServiceControl::Interrogate => ServiceControlHandlerResult::NoError,
        _ => ServiceControlHandlerResult::NotImplemented,
    })?;
    handle.set_service_status(status(ServiceState::StartPending, ServiceControlAccept::empty(), 0, Duration::from_secs(30)))?;

    let result = (|| -> Result<()> {
        let o = parse_args()?;
        let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build()?;
        let (sd_tx, sd_rx) = tokio::sync::oneshot::channel::<()>();
        std::thread::spawn(move || {
            let _ = stop_rx.recv();
            let _ = sd_tx.send(());
        });
        rt.block_on(run(
            o,
            async move {
                let _ = sd_rx.await;
            },
            move || {
                let _ = handle.set_service_status(status(
                    ServiceState::Running,
                    ServiceControlAccept::STOP | ServiceControlAccept::SHUTDOWN | ServiceControlAccept::SESSION_CHANGE,
                    0,
                    Duration::ZERO,
                ));
            },
            Some(logon_rx),
        ))
    })();
    if let Err(e) = &result {
        tracing::error!("サービスがエラー終了: {e:#}");
    }
    handle.set_service_status(status(ServiceState::Stopped, ServiceControlAccept::empty(), u32::from(result.is_err()), Duration::ZERO))?;
    result
}

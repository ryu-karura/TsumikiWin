//! Windows イベントログ（Application／ソース `TsuminiWin`）への監査出力（設計書 S7）。
//! `eventlog` クレートは古い `windows` を引き込むため、`ReportEventW` を直接呼ぶ。

use tsuminiwin_api::{AuditEvent, AuditSink};
use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::HANDLE;
use windows::Win32::System::EventLog::{
    DeregisterEventSource, RegisterEventSourceW, ReportEventW, EVENTLOG_ERROR_TYPE, EVENTLOG_INFORMATION_TYPE, EVENTLOG_WARNING_TYPE,
};

pub struct EventLogSink {
    handle: HANDLE,
}
unsafe impl Send for EventLogSink {}
unsafe impl Sync for EventLogSink {}

impl EventLogSink {
    pub fn open() -> Option<Self> {
        let name: Vec<u16> = "TsuminiWin".encode_utf16().chain(Some(0)).collect();
        let h = unsafe { RegisterEventSourceW(PCWSTR::null(), PCWSTR(name.as_ptr())) }.ok()?;
        Some(Self { handle: h })
    }

    pub fn write(&self, kind: u16, event_id: u32, text: &str) {
        let mut w: Vec<u16> = text.encode_utf16().chain(Some(0)).collect();
        let strings = [PWSTR(w.as_mut_ptr())];
        unsafe {
            let _ = ReportEventW(
                self.handle,
                windows::Win32::System::EventLog::REPORT_EVENT_TYPE(kind),
                0,
                event_id,
                None,
                0,
                Some(&strings),
                None,
            );
        }
    }

    pub fn info(&self, id: u32, t: &str) {
        self.write(EVENTLOG_INFORMATION_TYPE.0, id, t);
    }
    pub fn warn(&self, id: u32, t: &str) {
        self.write(EVENTLOG_WARNING_TYPE.0, id, t);
    }
    pub fn error(&self, id: u32, t: &str) {
        self.write(EVENTLOG_ERROR_TYPE.0, id, t);
    }
}

impl Drop for EventLogSink {
    fn drop(&mut self) {
        unsafe {
            let _ = DeregisterEventSource(self.handle);
        }
    }
}

impl AuditSink for EventLogSink {
    fn record(&self, ev: AuditEvent) {
        let text = format!("user={} action={} target={} result={}", ev.user, ev.action, ev.target, ev.result);
        // 失敗系は警告として記録
        if ev.event_id == 1001 {
            self.warn(ev.event_id, &text);
        } else {
            self.info(ev.event_id, &text);
        }
    }
}

#![cfg_attr(not(windows), allow(dead_code))]

//! Shared application state snapshot, UI/worker message contracts, and
//! formatting helpers shared between the tray UI, config dialog, and tests.

use std::{
    sync::mpsc::{Receiver, RecvTimeoutError, TryRecvError},
    time::{Duration, Instant},
};

use chrono::{DateTime, Local, Utc};
use goforbuddy_core::usage::UsageSnapshot;

pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const DEFAULT_PORT: u16 = 8787;
pub const PROXY_TIMEOUT_SECS: u64 = 600;
pub const MAX_NOTIFY_TIP_UTF16: usize = 127;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProxyState {
    Checking,
    Running { port: u16 },
    Stopped { detail: String },
    WorkBuddyNotInstalled,
    ConfigError { message: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateStatus {
    Idle,
    Checking,
    Available { version: String },
    Downloading { percent: Option<u8> },
    Installing,
}

#[derive(Debug, Clone)]
pub struct AppSnapshot {
    pub port: u16,
    pub proxy_state: ProxyState,
    pub busy_label: Option<String>,
    pub last_check: Option<DateTime<Utc>>,
    pub usage: Option<UsageSnapshot>,
    pub usage_error: Option<String>,
    pub auto_write_enabled: bool,
    pub has_managed_entries: bool,
    pub workbuddy_installed: bool,
    pub active_provider_name: String,
    pub active_provider_id: String,
    pub last_notice: Option<String>,
    pub startup_enabled: bool,
    pub update: UpdateStatus,
}

impl AppSnapshot {
    pub fn initial(port: u16, auto_write_enabled: bool, startup_enabled: bool) -> Self {
        Self {
            port,
            proxy_state: ProxyState::Checking,
            busy_label: None,
            last_check: None,
            usage: None,
            usage_error: None,
            auto_write_enabled,
            has_managed_entries: false,
            workbuddy_installed: false,
            active_provider_name: "OpenCode Go".to_string(),
            active_provider_id: "opencode-go".to_string(),
            last_notice: None,
            startup_enabled,
            update: UpdateStatus::Idle,
        }
    }

    pub fn is_running(&self) -> bool {
        matches!(self.proxy_state, ProxyState::Running { .. })
    }

    pub fn is_busy(&self) -> bool {
        self.busy_label.is_some()
    }

    pub fn usage_menu_text(&self) -> String {
        let rolling = self
            .usage
            .as_ref()
            .map(|u| u.rolling.percent_text())
            .unwrap_or_else(|| "--".to_string());
        let weekly = self
            .usage
            .as_ref()
            .map(|u| u.weekly.percent_text())
            .unwrap_or_else(|| "--".to_string());
        let monthly = self
            .usage
            .as_ref()
            .map(|u| u.monthly.percent_text())
            .unwrap_or_else(|| "--".to_string());
        format!("用量   5 hours {rolling}   Weekly {weekly}   Monthly {monthly}")
    }

    /// Returns `(menu_line, tooltip_base)` from one unified state classification.
    fn status_summary(&self) -> (String, String) {
        if let Some(busy) = &self.busy_label {
            return (format!("代理：{busy}"), format!("Go for Buddy · {busy}"));
        }
        let stamp = format_time(self.last_check);
        match &self.proxy_state {
            ProxyState::Checking => (
                "代理：检测中…".to_string(),
                "Go for Buddy · 检测中".to_string(),
            ),
            ProxyState::Running { port } => (
                format!("代理：运行中 · 127.0.0.1:{port} · {stamp}"),
                format!("Go for Buddy · 运行中（127.0.0.1:{port}）· {stamp}"),
            ),
            ProxyState::Stopped { detail } => (
                format!("代理：未运行（{detail}）· {stamp}"),
                format!("Go for Buddy · 未运行（{detail}）· {stamp}"),
            ),
            ProxyState::WorkBuddyNotInstalled => (
                format!("代理：未启动（未安装 WorkBuddy）· {stamp}"),
                format!("Go for Buddy · 未安装 WorkBuddy · {stamp}"),
            ),
            ProxyState::ConfigError { message } => (
                format!("配置错误：{message}"),
                format!("Go for Buddy · 配置错误 · {stamp}"),
            ),
        }
    }

    pub fn status_menu_text(&self) -> String {
        self.status_summary().0
    }

    pub fn tooltip_text(&self) -> String {
        let base = self.status_summary().1;
        let full = match &self.last_notice {
            Some(notice) if !notice.is_empty() => format!("{base}\n{notice}"),
            _ => base,
        };
        truncate_utf16(&full, MAX_NOTIFY_TIP_UTF16)
    }

    pub fn update_menu_text(&self) -> String {
        match &self.update {
            UpdateStatus::Idle => "检查更新…".to_string(),
            UpdateStatus::Checking => "正在检查更新…".to_string(),
            UpdateStatus::Available { version } => format!("立即升级到 v{version}…"),
            UpdateStatus::Downloading { percent: Some(p) } => format!("下载更新 {p}%…"),
            UpdateStatus::Downloading { percent: None } => "下载更新…".to_string(),
            UpdateStatus::Installing => "正在安装更新…".to_string(),
        }
    }

    pub fn update_menu_enabled(&self) -> bool {
        matches!(
            self.update,
            UpdateStatus::Idle | UpdateStatus::Available { .. }
        )
    }
}

const UPDATE_NOTES_MAX_CHARS: usize = 600;
const UPDATE_NOTES_MAX_LINES: usize = 12;

pub fn update_prompt_text(version: &str, notes: &str) -> (String, String) {
    let title = format!("升级到 v{version}？");
    let intro = "升级会重启 Go for Buddy，代理会短暂中断；API Key、配置和缓存保留。";
    let footer = "点击「是」开始升级。";

    let trimmed = notes.trim();
    if trimmed.is_empty() {
        return (title, format!("{intro}\n\n{footer}"));
    }

    let lines: Vec<&str> = trimmed.lines().collect();
    let lines_truncated = lines.len() > UPDATE_NOTES_MAX_LINES;
    let joined = lines[..lines.len().min(UPDATE_NOTES_MAX_LINES)].join("\n");

    let mut clipped = if joined.chars().count() > UPDATE_NOTES_MAX_CHARS {
        let mut s: String = joined.chars().take(UPDATE_NOTES_MAX_CHARS).collect();
        s.push('…');
        s
    } else if lines_truncated {
        format!("{joined}…")
    } else {
        joined
    };
    if clipped.is_empty() {
        clipped.push('…');
    }

    (title, format!("{intro}\n\n{clipped}\n\n{footer}"))
}

#[derive(Debug)]
pub enum UiCmd {
    StartProxy,
    StopProxy,
    RefreshUsage { force: bool },
    RefreshStatus,
    ProbeModels,
    WriteWorkBuddy,
    RestoreWorkBuddy,
    ToggleAutoWrite,
    ToggleStartup,
    OpenModelsFile,
    OpenLogDir,
    LoadApiKey,
    SaveApiKey { key: String, test_after: bool },
    CheckUpdate { manual: bool },
    InstallUpdate,
    UpdatePromptDismissed,
    Shutdown,
}

#[derive(Debug)]
pub enum WorkerEvent {
    Snapshot(Box<AppSnapshot>),
    ApiKeyLoaded(Result<String, String>),
    DialogStatus {
        ok: bool,
        message: String,
        busy: bool,
    },
    WorkBuddyMissingAlert,
    Notice {
        title: String,
        message: String,
        is_error: bool,
    },
    UpdatePrompt {
        version: String,
        notes: String,
    },
    RestartForUpdate,
    ShutdownComplete,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModalKind {
    Info,
    Warning,
    Error,
    UpdateConfirm,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModalDialog {
    pub title: String,
    pub message: String,
    pub kind: ModalKind,
}

/// Non-blocking worker events that can be applied directly to `HostState`
/// while draining the event queue.
#[derive(Debug)]
pub enum HostUiUpdate {
    Snapshot(Box<AppSnapshot>),
    ApiKeyLoaded(Result<String, String>),
    DialogStatus {
        ok: bool,
        message: String,
        busy: bool,
    },
}

/// Control-flow outcome returned after draining worker events while holding
/// `&mut HostState`. Blocking modal dialogs and `WM_CLOSE` posts must happen
/// only after `&mut HostState` has been dropped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DrainOutcome {
    /// Queue drained (or draining was deferred while a modal or shutdown is active).
    Idle,
    /// A modal dialog must be presented after releasing `&mut HostState`.
    ShowModal(ModalDialog),
    /// The worker signaled shutdown; post `WM_CLOSE` after releasing `&mut HostState`
    /// rather than destroying the host window synchronously inside the drain loop.
    PostClose,
}

/// Platform-independent state machine guarding Win32 tray re-entrancy across
/// nested modal loops (`MessageBoxW` / `TrackPopupMenuEx`) and worker-driven shutdown.
#[derive(Debug, Default)]
pub struct HostLoopState {
    modal_open: bool,
    close_pending: bool,
    shutting_down: bool,
    worker_shutdown_complete: bool,
}

impl HostLoopState {
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns `true` when tray icon clicks or activation requests may be handled.
    pub fn can_handle_tray_input(&self) -> bool {
        !self.modal_open && !self.close_pending && !self.shutting_down
    }

    /// Marks the start of a modal Win32 interaction (such as `TrackPopupMenuEx`)
    /// before releasing `&mut HostState`. Returns `false` if another modal or
    /// shutdown is already active.
    pub fn begin_modal(&mut self) -> bool {
        if !self.can_handle_tray_input() {
            return false;
        }
        self.modal_open = true;
        true
    }

    /// Clears `modal_open` after a modal Win32 call returns.
    /// Returns `true` when the caller should re-post `WM_APP_WORKER_EVENT` to
    /// drain events queued before or during the modal loop.
    pub fn finish_modal(&mut self) -> bool {
        self.modal_open = false;
        !self.close_pending && !self.shutting_down
    }

    /// Transitions into shutdown (from `WM_CLOSE` or `MenuCommand::Quit`).
    /// Returns `None` if shutdown was already started; otherwise returns
    /// `Some(worker_already_done)` so the caller can skip waiting for
    /// `WorkerEvent::ShutdownComplete` when it was already received.
    pub fn begin_quit(&mut self) -> Option<bool> {
        if self.shutting_down {
            return None;
        }
        self.shutting_down = true;
        self.close_pending = true;
        Some(self.worker_shutdown_complete)
    }

    /// Drains queued `WorkerEvent`s from `event_rx`, forwarding non-blocking
    /// updates to `on_update` and returning immediately on the first modal dialog
    /// or worker shutdown event so `&mut HostState` can be released safely.
    pub fn drain_worker_events<F>(
        &mut self,
        event_rx: &Receiver<WorkerEvent>,
        mut on_update: F,
    ) -> DrainOutcome
    where
        F: FnMut(HostUiUpdate),
    {
        if self.modal_open || self.close_pending || self.shutting_down {
            return DrainOutcome::Idle;
        }

        while let Ok(event) = event_rx.try_recv() {
            match event {
                WorkerEvent::Snapshot(snap) => on_update(HostUiUpdate::Snapshot(snap)),
                WorkerEvent::ApiKeyLoaded(res) => on_update(HostUiUpdate::ApiKeyLoaded(res)),
                WorkerEvent::DialogStatus { ok, message, busy } => {
                    on_update(HostUiUpdate::DialogStatus { ok, message, busy });
                }
                WorkerEvent::WorkBuddyMissingAlert => {
                    self.modal_open = true;
                    return DrainOutcome::ShowModal(ModalDialog {
                        title: "未检测到 WorkBuddy".to_string(),
                        message: "请先安装 WorkBuddy，再启动代理。".to_string(),
                        kind: ModalKind::Warning,
                    });
                }
                WorkerEvent::Notice {
                    title,
                    message,
                    is_error,
                } => {
                    self.modal_open = true;
                    let kind = if is_error {
                        ModalKind::Error
                    } else {
                        ModalKind::Info
                    };
                    return DrainOutcome::ShowModal(ModalDialog {
                        title,
                        message,
                        kind,
                    });
                }
                WorkerEvent::UpdatePrompt { version, notes } => {
                    self.modal_open = true;
                    let (title, message) = update_prompt_text(&version, &notes);
                    return DrainOutcome::ShowModal(ModalDialog {
                        title,
                        message,
                        kind: ModalKind::UpdateConfirm,
                    });
                }
                WorkerEvent::RestartForUpdate => {
                    self.close_pending = true;
                    return DrainOutcome::PostClose;
                }
                WorkerEvent::ShutdownComplete => {
                    self.worker_shutdown_complete = true;
                    self.close_pending = true;
                    return DrainOutcome::PostClose;
                }
            }
        }

        DrainOutcome::Idle
    }
}

/// Drains worker events up to `timeout` waiting for `ShutdownComplete` or channel
/// disconnect. Returns `true` when the worker shut down cleanly before the deadline.
pub fn wait_for_worker_shutdown(event_rx: &Receiver<WorkerEvent>, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        match event_rx.try_recv() {
            Ok(WorkerEvent::ShutdownComplete) => return true,
            Ok(_) => continue,
            Err(TryRecvError::Disconnected) => return true,
            Err(TryRecvError::Empty) => {}
        }

        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return false;
        }
        let slice = remaining.min(Duration::from_millis(50));
        match event_rx.recv_timeout(slice) {
            Ok(WorkerEvent::ShutdownComplete) => return true,
            Ok(_) => continue,
            Err(RecvTimeoutError::Timeout) => continue,
            Err(RecvTimeoutError::Disconnected) => return true,
        }
    }
}

pub fn format_time(time: Option<DateTime<Utc>>) -> String {
    match time {
        Some(ts) => ts.with_timezone(&Local).format("%H:%M:%S").to_string(),
        None => "--:--:--".to_string(),
    }
}

/// Truncates `text` so its UTF-16 encoding uses at most `max_units` code units
/// without splitting surrogate pairs or multi-byte UTF-8 characters.
pub fn truncate_utf16(text: &str, max_units: usize) -> String {
    let mut units = 0usize;
    let mut out = String::new();
    for ch in text.chars() {
        let need = ch.len_utf16();
        if units + need > max_units {
            break;
        }
        units += need;
        out.push(ch);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use goforbuddy_core::usage::UsageWindow;

    #[test]
    fn truncate_utf16_respects_limit_and_surrogate_pairs() {
        assert_eq!(truncate_utf16("hello", 5), "hello");
        assert_eq!(truncate_utf16("hello world", 5), "hello");
        assert_eq!(truncate_utf16("a🚀b", 3), "a🚀");
        assert_eq!(truncate_utf16("a🚀b", 2), "a");
        let long = "测".repeat(200);
        let cut = truncate_utf16(&long, MAX_NOTIFY_TIP_UTF16);
        assert_eq!(cut.encode_utf16().count(), MAX_NOTIFY_TIP_UTF16);
    }

    #[test]
    fn usage_and_status_formatting_matches_macos_conventions() {
        let mut snap = AppSnapshot::initial(8787, true, false);
        assert_eq!(
            snap.usage_menu_text(),
            "用量   5 hours --   Weekly --   Monthly --"
        );
        snap.usage = Some(UsageSnapshot {
            rolling: UsageWindow {
                status: None,
                percent: Some(12.4),
                resets_at: None,
            },
            weekly: UsageWindow {
                status: None,
                percent: Some(45.6),
                resets_at: None,
            },
            monthly: UsageWindow {
                status: None,
                percent: Some(78.0),
                resets_at: None,
            },
            fetched_at: Utc::now(),
        });
        assert_eq!(
            snap.usage_menu_text(),
            "用量   5 hours 12%   Weekly 46%   Monthly 78%"
        );

        snap.proxy_state = ProxyState::Running { port: 8787 };
        assert!(snap.is_running());
        assert!(snap
            .status_menu_text()
            .contains("代理：运行中 · 127.0.0.1:8787"));
        assert!(snap.tooltip_text().encode_utf16().count() <= MAX_NOTIFY_TIP_UTF16);
    }

    #[test]
    fn modal_event_pauses_draining_blocks_tray_and_resumes_queued_events_after_close() {
        let (tx, rx) = std::sync::mpsc::channel();
        tx.send(WorkerEvent::Snapshot(Box::new(AppSnapshot::initial(
            8787, true, false,
        ))))
        .unwrap();
        tx.send(WorkerEvent::Notice {
            title: "模型探测".to_string(),
            message: "完成".to_string(),
            is_error: false,
        })
        .unwrap();
        tx.send(WorkerEvent::DialogStatus {
            ok: true,
            message: "已更新".to_string(),
            busy: false,
        })
        .unwrap();
        tx.send(WorkerEvent::WorkBuddyMissingAlert).unwrap();

        let mut loop_state = HostLoopState::new();
        assert!(loop_state.can_handle_tray_input());

        let mut applied = Vec::new();
        let outcome = loop_state.drain_worker_events(&rx, |update| match update {
            HostUiUpdate::Snapshot(_) => applied.push("snapshot"),
            HostUiUpdate::ApiKeyLoaded(_) => applied.push("api_key"),
            HostUiUpdate::DialogStatus { .. } => applied.push("dialog_status"),
        });

        assert_eq!(applied, vec!["snapshot"]);
        assert_eq!(
            outcome,
            DrainOutcome::ShowModal(ModalDialog {
                title: "模型探测".to_string(),
                message: "完成".to_string(),
                kind: ModalKind::Info,
            })
        );
        // While the modal is open, tray clicks and re-entrant worker drains are gated.
        assert!(!loop_state.can_handle_tray_input());
        assert!(!loop_state.begin_modal());
        assert_eq!(
            loop_state.drain_worker_events(&rx, |_| applied.push("unexpected")),
            DrainOutcome::Idle
        );
        assert_eq!(applied, vec!["snapshot"]);

        // An event arriving while the modal is open stays buffered in FIFO order.
        tx.send(WorkerEvent::ApiKeyLoaded(Ok("sk-test".to_string())))
            .unwrap();

        // After the modal closes, host requests re-draining and processes queued events.
        assert!(loop_state.finish_modal());
        assert!(loop_state.can_handle_tray_input());

        let outcome = loop_state.drain_worker_events(&rx, |update| match update {
            HostUiUpdate::Snapshot(_) => applied.push("snapshot"),
            HostUiUpdate::ApiKeyLoaded(_) => applied.push("api_key"),
            HostUiUpdate::DialogStatus { .. } => applied.push("dialog_status"),
        });
        assert_eq!(applied, vec!["snapshot", "dialog_status"]);
        assert_eq!(
            outcome,
            DrainOutcome::ShowModal(ModalDialog {
                title: "未检测到 WorkBuddy".to_string(),
                message: "请先安装 WorkBuddy，再启动代理。".to_string(),
                kind: ModalKind::Warning,
            })
        );

        assert!(loop_state.finish_modal());
        let outcome = loop_state.drain_worker_events(&rx, |update| match update {
            HostUiUpdate::Snapshot(_) => applied.push("snapshot"),
            HostUiUpdate::ApiKeyLoaded(_) => applied.push("api_key"),
            HostUiUpdate::DialogStatus { .. } => applied.push("dialog_status"),
        });
        assert_eq!(outcome, DrainOutcome::Idle);
        assert_eq!(applied, vec!["snapshot", "dialog_status", "api_key"]);
    }

    #[test]
    fn context_menu_modal_gates_reentrancy_and_defers_error_notice() {
        let (tx, rx) = std::sync::mpsc::channel();
        let mut loop_state = HostLoopState::new();

        assert!(loop_state.begin_modal());
        assert!(!loop_state.can_handle_tray_input());
        assert!(!loop_state.begin_modal());

        tx.send(WorkerEvent::Notice {
            title: "还原失败".to_string(),
            message: "权限不足".to_string(),
            is_error: true,
        })
        .unwrap();

        assert_eq!(
            loop_state.drain_worker_events(&rx, |_| {}),
            DrainOutcome::Idle
        );

        assert!(loop_state.finish_modal());
        assert!(loop_state.can_handle_tray_input());

        assert_eq!(
            loop_state.drain_worker_events(&rx, |_| {}),
            DrainOutcome::ShowModal(ModalDialog {
                title: "还原失败".to_string(),
                message: "权限不足".to_string(),
                kind: ModalKind::Error,
            })
        );
    }

    #[test]
    fn worker_shutdown_stops_draining_immediately_and_blocks_trailing_events() {
        let (tx, rx) = std::sync::mpsc::channel();
        tx.send(WorkerEvent::Snapshot(Box::new(AppSnapshot::initial(
            8787, true, false,
        ))))
        .unwrap();
        tx.send(WorkerEvent::ShutdownComplete).unwrap();
        tx.send(WorkerEvent::Notice {
            title: "不应弹出".to_string(),
            message: "退出后的事件必须被忽略".to_string(),
            is_error: true,
        })
        .unwrap();

        let mut loop_state = HostLoopState::new();
        let mut applied = 0usize;
        let outcome = loop_state.drain_worker_events(&rx, |_| applied += 1);

        assert_eq!(applied, 1);
        assert_eq!(outcome, DrainOutcome::PostClose);
        assert!(!loop_state.can_handle_tray_input());
        assert!(!loop_state.begin_modal());

        // Subsequent drain calls while WM_CLOSE is pending do not surface trailing modals.
        assert_eq!(
            loop_state.drain_worker_events(&rx, |_| applied += 1),
            DrainOutcome::Idle
        );
        assert_eq!(applied, 1);

        // WM_CLOSE sees that the worker already completed shutdown, and duplicate calls are no-ops.
        assert_eq!(loop_state.begin_quit(), Some(true));
        assert_eq!(loop_state.begin_quit(), None);
        assert!(!loop_state.finish_modal());
    }

    #[test]
    fn user_initiated_quit_requires_worker_wait_and_is_idempotent() {
        let mut loop_state = HostLoopState::new();
        assert_eq!(loop_state.begin_quit(), Some(false));
        assert_eq!(loop_state.begin_quit(), None);
        assert!(!loop_state.can_handle_tray_input());
        assert!(!loop_state.finish_modal());
    }

    #[test]
    fn wait_for_worker_shutdown_handles_complete_disconnect_and_timeout() {
        let (tx, rx) = std::sync::mpsc::channel();
        tx.send(WorkerEvent::Snapshot(Box::new(AppSnapshot::initial(
            8787, true, false,
        ))))
        .unwrap();
        tx.send(WorkerEvent::Notice {
            title: "忽略".to_string(),
            message: "退出中".to_string(),
            is_error: false,
        })
        .unwrap();
        tx.send(WorkerEvent::ShutdownComplete).unwrap();
        assert!(wait_for_worker_shutdown(&rx, Duration::from_millis(20)));

        let (tx_drop, rx_drop) = std::sync::mpsc::channel();
        drop(tx_drop);
        assert!(wait_for_worker_shutdown(
            &rx_drop,
            Duration::from_millis(20)
        ));

        let (_tx_hang, rx_hang) = std::sync::mpsc::channel();
        assert!(!wait_for_worker_shutdown(
            &rx_hang,
            Duration::from_millis(20)
        ));
    }

    #[test]
    fn update_menu_text_matches_spec() {
        let mut snap = AppSnapshot::initial(8787, true, false);
        assert_eq!(snap.update, UpdateStatus::Idle);
        assert_eq!(snap.update_menu_text(), "检查更新…");

        snap.update = UpdateStatus::Checking;
        assert_eq!(snap.update_menu_text(), "正在检查更新…");

        snap.update = UpdateStatus::Available {
            version: "0.5.0".to_string(),
        };
        assert_eq!(snap.update_menu_text(), "立即升级到 v0.5.0…");

        snap.update = UpdateStatus::Downloading { percent: Some(42) };
        assert_eq!(snap.update_menu_text(), "下载更新 42%…");

        snap.update = UpdateStatus::Downloading { percent: None };
        assert_eq!(snap.update_menu_text(), "下载更新…");

        snap.update = UpdateStatus::Installing;
        assert_eq!(snap.update_menu_text(), "正在安装更新…");
    }

    #[test]
    fn update_menu_enabled_only_when_idle_or_available() {
        let mut snap = AppSnapshot::initial(8787, true, false);
        assert!(snap.update_menu_enabled());

        snap.update = UpdateStatus::Checking;
        assert!(!snap.update_menu_enabled());

        snap.update = UpdateStatus::Available {
            version: "0.5.0".to_string(),
        };
        assert!(snap.update_menu_enabled());

        snap.update = UpdateStatus::Downloading { percent: Some(10) };
        assert!(!snap.update_menu_enabled());

        snap.update = UpdateStatus::Downloading { percent: None };
        assert!(!snap.update_menu_enabled());

        snap.update = UpdateStatus::Installing;
        assert!(!snap.update_menu_enabled());
    }

    #[test]
    fn update_prompt_text_truncates_chars_and_lines() {
        let long_chars = "测".repeat(700);
        let (title, body) = update_prompt_text("0.5.0", &long_chars);
        assert_eq!(title, "升级到 v0.5.0？");
        assert!(
            body.starts_with("升级会重启 Go for Buddy，代理会短暂中断；API Key、配置和缓存保留。")
        );
        assert!(body.ends_with("点击「是」开始升级。"));
        let expected_600 = format!("{}…", "测".repeat(600));
        assert!(body.contains(&expected_600));
        assert!(!body.contains(&"测".repeat(601)));

        let twenty_lines = (1..=20)
            .map(|i| format!("- 变更{i:02}"))
            .collect::<Vec<_>>()
            .join("\n");
        let (_, body_lines) = update_prompt_text("0.5.0", &twenty_lines);
        assert!(body_lines.contains("- 变更12…"));
        assert!(!body_lines.contains("- 变更13"));
        assert!(body_lines.ends_with("点击「是」开始升级。"));

        let (_, body_empty) = update_prompt_text("0.5.0", "   \n  ");
        assert_eq!(
            body_empty,
            "升级会重启 Go for Buddy，代理会短暂中断；API Key、配置和缓存保留。\n\n点击「是」开始升级。"
        );
    }

    #[test]
    fn update_prompt_shows_confirm_modal_and_blocks_reentrancy() {
        let (tx, rx) = std::sync::mpsc::channel();
        tx.send(WorkerEvent::UpdatePrompt {
            version: "0.5.0".to_string(),
            notes: "- 修复若干问题".to_string(),
        })
        .unwrap();
        tx.send(WorkerEvent::Notice {
            title: "后续提示".to_string(),
            message: "排队等待".to_string(),
            is_error: false,
        })
        .unwrap();

        let mut loop_state = HostLoopState::new();
        let outcome = loop_state.drain_worker_events(&rx, |_| {});
        let (expected_title, expected_message) = update_prompt_text("0.5.0", "- 修复若干问题");
        assert_eq!(
            outcome,
            DrainOutcome::ShowModal(ModalDialog {
                title: expected_title,
                message: expected_message,
                kind: ModalKind::UpdateConfirm,
            })
        );
        assert!(!loop_state.can_handle_tray_input());
        assert_eq!(
            loop_state.drain_worker_events(&rx, |_| {}),
            DrainOutcome::Idle
        );

        assert!(loop_state.finish_modal());
        assert_eq!(
            loop_state.drain_worker_events(&rx, |_| {}),
            DrainOutcome::ShowModal(ModalDialog {
                title: "后续提示".to_string(),
                message: "排队等待".to_string(),
                kind: ModalKind::Info,
            })
        );
    }

    #[test]
    fn restart_for_update_stops_draining_and_requires_worker_shutdown() {
        let (tx, rx) = std::sync::mpsc::channel();
        tx.send(WorkerEvent::Snapshot(Box::new(AppSnapshot::initial(
            8787, true, false,
        ))))
        .unwrap();
        tx.send(WorkerEvent::RestartForUpdate).unwrap();
        tx.send(WorkerEvent::Notice {
            title: "不应弹出".to_string(),
            message: "重启退出后必须忽略".to_string(),
            is_error: false,
        })
        .unwrap();

        let mut loop_state = HostLoopState::new();
        let mut applied = 0usize;
        let outcome = loop_state.drain_worker_events(&rx, |_| applied += 1);
        assert_eq!(applied, 1);
        assert_eq!(outcome, DrainOutcome::PostClose);
        assert!(!loop_state.can_handle_tray_input());
        assert_eq!(
            loop_state.drain_worker_events(&rx, |_| applied += 1),
            DrainOutcome::Idle
        );
        assert_eq!(applied, 1);

        // Unlike ShutdownComplete, RestartForUpdate has not yet stopped the worker/proxy,
        // so WM_CLOSE must still send UiCmd::Shutdown and wait for clean shutdown.
        assert_eq!(loop_state.begin_quit(), Some(false));
        assert_eq!(loop_state.begin_quit(), None);
    }
}

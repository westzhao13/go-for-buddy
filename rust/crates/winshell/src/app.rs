#![cfg_attr(not(windows), allow(dead_code))]

//! Shared application state snapshot, UI/worker message contracts, and
//! formatting helpers shared between the tray UI, config dialog, and tests.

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
    ShutdownComplete,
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
}

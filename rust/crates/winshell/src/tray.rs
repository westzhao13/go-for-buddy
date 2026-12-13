//! Native Win32 notification-area icon (`Shell_NotifyIconW`) and dynamically
//! constructed popup menu (`TrackPopupMenuEx`).
//!
//! Key invariants (see `docs/windows-shell-design.md` §3.4):
//! - Identify the tray icon by `hWnd + uID` only; never set `NIF_GUID`/`guidItem`
//!   so an unsigned portable exe can move directories without breaking `NIM_ADD`.
//! - Use `NOTIFYICON_VERSION_4` and handle right-click ONLY on `WM_CONTEXTMENU`
//!   (ignoring `WM_RBUTTONUP` to avoid double popups).
//! - Rebuild the icon when `TaskbarCreated` arrives after Explorer restarts.
//! - Build the popup menu on demand from the latest `AppSnapshot`, call
//!   `SetForegroundWindow(host)` before `TrackPopupMenuEx`, post `WM_NULL` after,
//!   and `DestroyMenu` immediately so handles never leak.

use std::mem::size_of;

use windows::{
    core::PCWSTR,
    Win32::{
        Foundation::{HINSTANCE, HWND, LPARAM, WPARAM},
        UI::{
            Controls::{LoadIconMetric, LIM_SMALL},
            Shell::{
                Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_SHOWTIP, NIF_TIP, NIM_ADD,
                NIM_DELETE, NIM_MODIFY, NIM_SETVERSION, NOTIFYICONDATAW, NOTIFYICONDATAW_0,
                NOTIFYICON_VERSION_4,
            },
            WindowsAndMessaging::{
                AppendMenuW, CreatePopupMenu, DestroyIcon, DestroyMenu, LoadIconW, PostMessageW,
                SetForegroundWindow, SetMenuItemInfoW, TrackPopupMenuEx, HICON, HMENU,
                MENUITEMINFOW, MFS_CHECKED, MFT_RADIOCHECK, MF_CHECKED, MF_GRAYED, MF_POPUP,
                MF_SEPARATOR, MF_STRING, MIIM_FTYPE, MIIM_STATE, TPM_NONOTIFY, TPM_RETURNCMD,
                TPM_RIGHTBUTTON, WM_APP, WM_NULL,
            },
        },
    },
};

use crate::{
    app::{AppSnapshot, APP_VERSION},
    platform::wide_null,
};

pub const IDI_APP: u16 = 101;
pub const IDI_TRAY_RUNNING: u16 = 102;
pub const IDI_TRAY_STOPPED: u16 = 103;

pub const TRAY_ICON_ID: u32 = 1;
pub const WM_TRAYICON: u32 = WM_APP + 1;

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuCommand {
    StartProxy = 1001,
    StopProxy = 1002,
    ProbeModels = 1003,
    WriteWorkBuddy = 1004,
    RestoreWorkBuddy = 1005,
    ToggleAutoWrite = 1006,
    OpenConfig = 1007,
    SelectOpenCodeGo = 1008,
    ToggleStartup = 1009,
    OpenModelsFile = 1010,
    OpenLogDir = 1011,
    Quit = 1012,
    CheckUpdate = 1013,
}

impl TryFrom<u32> for MenuCommand {
    type Error = ();

    fn try_from(value: u32) -> Result<Self, Self::Error> {
        match value {
            1001 => Ok(Self::StartProxy),
            1002 => Ok(Self::StopProxy),
            1003 => Ok(Self::ProbeModels),
            1004 => Ok(Self::WriteWorkBuddy),
            1005 => Ok(Self::RestoreWorkBuddy),
            1006 => Ok(Self::ToggleAutoWrite),
            1007 => Ok(Self::OpenConfig),
            1008 => Ok(Self::SelectOpenCodeGo),
            1009 => Ok(Self::ToggleStartup),
            1010 => Ok(Self::OpenModelsFile),
            1011 => Ok(Self::OpenLogDir),
            1012 => Ok(Self::Quit),
            1013 => Ok(Self::CheckUpdate),
            _ => Err(()),
        }
    }
}

pub struct TrayController {
    app_icon: HICON,
    running_icon: HICON,
    stopped_icon: HICON,
    installed: bool,
}

impl TrayController {
    pub fn new(hinstance: HINSTANCE) -> Self {
        let app_icon = load_resource_icon(hinstance, IDI_APP);
        let running_icon = load_small_icon(hinstance, IDI_TRAY_RUNNING);
        let stopped_icon = load_small_icon(hinstance, IDI_TRAY_STOPPED);
        Self {
            app_icon,
            running_icon,
            stopped_icon,
            installed: false,
        }
    }

    pub fn app_icon(&self) -> HICON {
        self.app_icon
    }

    pub fn add(&mut self, hwnd: HWND, snapshot: &AppSnapshot) {
        let mut nid = self.build_nid(hwnd, snapshot);
        unsafe {
            if Shell_NotifyIconW(NIM_ADD, &nid).as_bool() {
                nid.Anonymous = NOTIFYICONDATAW_0 {
                    uVersion: NOTIFYICON_VERSION_4,
                };
                let _ = Shell_NotifyIconW(NIM_SETVERSION, &nid);
                self.installed = true;
            }
        }
    }

    pub fn update(&mut self, hwnd: HWND, snapshot: &AppSnapshot) {
        if !self.installed {
            self.add(hwnd, snapshot);
            return;
        }
        let nid = self.build_nid(hwnd, snapshot);
        unsafe {
            if !Shell_NotifyIconW(NIM_MODIFY, &nid).as_bool() {
                // Explorer may have restarted before TaskbarCreated arrived.
                self.installed = false;
                self.add(hwnd, snapshot);
            }
        }
    }

    pub fn recreate(&mut self, hwnd: HWND, snapshot: &AppSnapshot) {
        self.installed = false;
        self.add(hwnd, snapshot);
    }

    pub fn remove(&mut self, hwnd: HWND) {
        if !self.installed {
            return;
        }
        let nid = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: TRAY_ICON_ID,
            ..Default::default()
        };
        unsafe {
            let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
        }
        self.installed = false;
    }

    pub fn show_context_menu(
        hwnd: HWND,
        x: i32,
        y: i32,
        snapshot: &AppSnapshot,
    ) -> Option<MenuCommand> {
        unsafe {
            let menu = CreatePopupMenu().ok()?;
            let config_sub = CreatePopupMenu().ok()?;
            let provider_sub = CreatePopupMenu().ok()?;

            // 1. Usage summary row (disabled).
            append_string(menu, MF_STRING | MF_GRAYED, 0, &snapshot.usage_menu_text());
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());

            // 2. Proxy status row (disabled).
            append_string(menu, MF_STRING | MF_GRAYED, 0, &snapshot.status_menu_text());

            let running = snapshot.is_running();
            let busy = snapshot.is_busy();

            append_string(
                menu,
                MF_STRING
                    | if running || busy {
                        MF_GRAYED
                    } else {
                        Default::default()
                    },
                MenuCommand::StartProxy as usize,
                "启动代理",
            );
            append_string(
                menu,
                MF_STRING
                    | if !running || busy {
                        MF_GRAYED
                    } else {
                        Default::default()
                    },
                MenuCommand::StopProxy as usize,
                "停止代理",
            );
            append_string(
                menu,
                MF_STRING
                    | if !running || busy {
                        MF_GRAYED
                    } else {
                        Default::default()
                    },
                MenuCommand::ProbeModels as usize,
                "拉取并测试模型",
            );

            // 3. Config management submenu.
            append_string(
                config_sub,
                MF_STRING
                    | if !running || busy {
                        MF_GRAYED
                    } else {
                        Default::default()
                    },
                MenuCommand::WriteWorkBuddy as usize,
                "手动写入 WorkBuddy 配置…",
            );
            append_string(
                config_sub,
                MF_STRING
                    | if !snapshot.has_managed_entries || busy {
                        MF_GRAYED
                    } else {
                        Default::default()
                    },
                MenuCommand::RestoreWorkBuddy as usize,
                "还原（移除 Go 模型）…",
            );
            let _ = AppendMenuW(config_sub, MF_SEPARATOR, 0, PCWSTR::null());
            append_string(
                config_sub,
                MF_STRING
                    | if snapshot.auto_write_enabled {
                        MF_CHECKED
                    } else {
                        Default::default()
                    },
                MenuCommand::ToggleAutoWrite as usize,
                "启动后自动写入",
            );
            append_submenu(menu, config_sub, "配置管理");

            append_string(
                menu,
                MF_STRING,
                MenuCommand::OpenConfig as usize,
                "配置 API…",
            );

            // 4. Provider submenu with radio check mark.
            append_string(
                provider_sub,
                MF_STRING,
                MenuCommand::SelectOpenCodeGo as usize,
                &snapshot.active_provider_name,
            );
            let mii = MENUITEMINFOW {
                cbSize: size_of::<MENUITEMINFOW>() as u32,
                fMask: MIIM_FTYPE | MIIM_STATE,
                fType: MFT_RADIOCHECK,
                fState: MFS_CHECKED,
                ..Default::default()
            };
            let _ = SetMenuItemInfoW(
                provider_sub,
                MenuCommand::SelectOpenCodeGo as u32,
                false,
                &mii,
            );
            append_submenu(menu, provider_sub, "供应商");

            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
            append_string(
                menu,
                MF_STRING
                    | if snapshot.startup_enabled {
                        MF_CHECKED
                    } else {
                        Default::default()
                    },
                MenuCommand::ToggleStartup as usize,
                "开机自启",
            );
            append_string(
                menu,
                MF_STRING,
                MenuCommand::OpenModelsFile as usize,
                "打开模型配置…",
            );
            append_string(
                menu,
                MF_STRING,
                MenuCommand::OpenLogDir as usize,
                "打开日志目录",
            );

            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
            append_string(
                menu,
                MF_STRING
                    | if snapshot.update_menu_enabled() {
                        Default::default()
                    } else {
                        MF_GRAYED
                    },
                MenuCommand::CheckUpdate as usize,
                &snapshot.update_menu_text(),
            );
            append_string(
                menu,
                MF_STRING | MF_GRAYED,
                0,
                &format!("Go for Buddy {APP_VERSION}"),
            );
            append_string(menu, MF_STRING, MenuCommand::Quit as usize, "退出");

            let _ = SetForegroundWindow(hwnd);
            let cmd = TrackPopupMenuEx(
                menu,
                (TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_NONOTIFY).0,
                x,
                y,
                hwnd,
                None,
            );
            let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));
            let _ = DestroyMenu(menu);

            MenuCommand::try_from(cmd.0 as u32).ok()
        }
    }

    fn build_nid(&self, hwnd: HWND, snapshot: &AppSnapshot) -> NOTIFYICONDATAW {
        let icon = if snapshot.is_running() {
            self.running_icon
        } else {
            self.stopped_icon
        };
        let mut sz_tip = [0u16; 128];
        let tip = snapshot.tooltip_text();
        for (dst, src) in sz_tip.iter_mut().take(127).zip(tip.encode_utf16()) {
            *dst = src;
        }
        NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: TRAY_ICON_ID,
            uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_SHOWTIP,
            uCallbackMessage: WM_TRAYICON,
            hIcon: icon,
            szTip: sz_tip,
            ..Default::default()
        }
    }
}

impl Drop for TrayController {
    fn drop(&mut self) {
        unsafe {
            for icon in [self.app_icon, self.running_icon, self.stopped_icon] {
                if !icon.is_invalid() {
                    let _ = DestroyIcon(icon);
                }
            }
        }
    }
}

fn load_small_icon(hinstance: HINSTANCE, id: u16) -> HICON {
    let res = PCWSTR(id as usize as *const u16);
    unsafe {
        LoadIconMetric(Some(hinstance), res, LIM_SMALL)
            .unwrap_or_else(|_| load_resource_icon(hinstance, id))
    }
}

fn load_resource_icon(hinstance: HINSTANCE, id: u16) -> HICON {
    let res = PCWSTR(id as usize as *const u16);
    unsafe { LoadIconW(Some(hinstance), res).unwrap_or_default() }
}

unsafe fn append_string(
    menu: HMENU,
    flags: windows::Win32::UI::WindowsAndMessaging::MENU_ITEM_FLAGS,
    id: usize,
    text: &str,
) {
    let wide = wide_null(text);
    let _ = AppendMenuW(menu, flags, id, PCWSTR(wide.as_ptr()));
}

unsafe fn append_submenu(menu: HMENU, sub: HMENU, text: &str) {
    let wide = wide_null(text);
    let _ = AppendMenuW(menu, MF_POPUP, sub.0 as usize, PCWSTR(wide.as_ptr()));
}

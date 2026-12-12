//! Windows light/dark theme detection, DWM dark title bar, control theming,
//! and cached GDI brushes for the native configuration window.

use std::mem::size_of;

use windows::{
    core::PCWSTR,
    Win32::{
        Foundation::{COLORREF, HWND, LRESULT, RECT},
        Graphics::{
            Dwm::{DwmSetWindowAttribute, DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWINDOWATTRIBUTE},
            Gdi::{
                CreateSolidBrush, DeleteObject, FillRect, SetBkColor, SetBkMode, SetTextColor,
                HBRUSH, HDC, TRANSPARENT,
            },
        },
        System::Registry::{
            RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ,
            REG_DWORD, REG_VALUE_TYPE,
        },
        UI::{Controls::SetWindowTheme, WindowsAndMessaging::GetClientRect},
    },
};

use crate::platform::wide_null;

const PERSONALIZE_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize";
const APPS_USE_LIGHT_THEME: &str = "AppsUseLightTheme";
const DWMWA_USE_IMMERSIVE_DARK_MODE_PRE_20H1: DWMWINDOWATTRIBUTE = DWMWINDOWATTRIBUTE(19);

const fn rgb(r: u8, g: u8, b: u8) -> COLORREF {
    COLORREF((r as u32) | ((g as u32) << 8) | ((b as u32) << 16))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StaticTextStyle {
    Normal,
    Muted,
    Error,
}

#[derive(Clone, Copy)]
pub struct Palette {
    pub bg: COLORREF,
    pub edit_bg: COLORREF,
    pub text: COLORREF,
    pub muted_text: COLORREF,
    pub error_text: COLORREF,
}

impl Palette {
    pub const LIGHT: Self = Self {
        bg: rgb(243, 243, 243),
        edit_bg: rgb(255, 255, 255),
        text: rgb(28, 28, 28),
        muted_text: rgb(96, 96, 96),
        error_text: rgb(196, 43, 28),
    };

    pub const DARK: Self = Self {
        bg: rgb(32, 32, 32),
        edit_bg: rgb(45, 45, 45),
        text: rgb(242, 242, 242),
        muted_text: rgb(176, 176, 176),
        error_text: rgb(255, 130, 130),
    };
}

/// Reads `HKCU\...\Personalize\AppsUseLightTheme` (`0` = dark mode).
pub fn is_dark_mode() -> bool {
    let key_path = wide_null(PERSONALIZE_KEY);
    let value_name = wide_null(APPS_USE_LIGHT_THEME);
    unsafe {
        let mut key = HKEY::default();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(key_path.as_ptr()),
            Some(0),
            KEY_READ,
            &mut key,
        )
        .is_err()
        {
            return false;
        }
        let mut value_type = REG_VALUE_TYPE::default();
        let mut data: u32 = 1;
        let mut len = size_of::<u32>() as u32;
        let ok = RegQueryValueExW(
            key,
            PCWSTR(value_name.as_ptr()),
            None,
            Some(&mut value_type),
            Some(&mut data as *mut u32 as *mut u8),
            Some(&mut len),
        )
        .is_ok();
        let _ = RegCloseKey(key);
        ok && value_type == REG_DWORD && data == 0
    }
}

pub fn apply_window_dark_mode(hwnd: HWND, dark: bool) {
    let value: i32 = if dark { 1 } else { 0 };
    unsafe {
        let res = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            &value as *const i32 as *const _,
            size_of::<i32>() as u32,
        );
        if res.is_err() {
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_USE_IMMERSIVE_DARK_MODE_PRE_20H1,
                &value as *const i32 as *const _,
                size_of::<i32>() as u32,
            );
        }
    }
}

pub fn apply_control_theme(hwnd: HWND, dark: bool) {
    let theme = wide_null(if dark {
        "DarkMode_Explorer"
    } else {
        "Explorer"
    });
    unsafe {
        let _ = SetWindowTheme(hwnd, PCWSTR(theme.as_ptr()), PCWSTR::null());
    }
}

pub struct ThemeBrushes {
    light_bg: HBRUSH,
    light_edit: HBRUSH,
    dark_bg: HBRUSH,
    dark_edit: HBRUSH,
}

impl ThemeBrushes {
    pub fn new() -> Self {
        unsafe {
            Self {
                light_bg: CreateSolidBrush(Palette::LIGHT.bg),
                light_edit: CreateSolidBrush(Palette::LIGHT.edit_bg),
                dark_bg: CreateSolidBrush(Palette::DARK.bg),
                dark_edit: CreateSolidBrush(Palette::DARK.edit_bg),
            }
        }
    }

    pub fn palette(&self, dark: bool) -> Palette {
        if dark {
            Palette::DARK
        } else {
            Palette::LIGHT
        }
    }

    pub fn bg_brush(&self, dark: bool) -> HBRUSH {
        if dark {
            self.dark_bg
        } else {
            self.light_bg
        }
    }

    pub fn edit_brush(&self, dark: bool) -> HBRUSH {
        if dark {
            self.dark_edit
        } else {
            self.light_edit
        }
    }

    pub fn erase_background(&self, hwnd: HWND, hdc: HDC, dark: bool) -> LRESULT {
        unsafe {
            let mut rect = RECT::default();
            if GetClientRect(hwnd, &mut rect).is_ok() {
                FillRect(hdc, &rect, self.bg_brush(dark));
            }
        }
        LRESULT(1)
    }

    pub fn ctlcolor_static(&self, hdc: HDC, dark: bool, style: StaticTextStyle) -> LRESULT {
        let p = self.palette(dark);
        let color = match style {
            StaticTextStyle::Normal => p.text,
            StaticTextStyle::Muted => p.muted_text,
            StaticTextStyle::Error => p.error_text,
        };
        unsafe {
            SetTextColor(hdc, color);
            SetBkColor(hdc, p.bg);
            SetBkMode(hdc, TRANSPARENT);
        }
        LRESULT(self.bg_brush(dark).0 as isize)
    }

    pub fn ctlcolor_edit(&self, hdc: HDC, dark: bool) -> LRESULT {
        let p = self.palette(dark);
        unsafe {
            SetTextColor(hdc, p.text);
            SetBkColor(hdc, p.edit_bg);
        }
        LRESULT(self.edit_brush(dark).0 as isize)
    }
}

impl Drop for ThemeBrushes {
    fn drop(&mut self) {
        unsafe {
            for brush in [self.light_bg, self.light_edit, self.dark_bg, self.dark_edit] {
                if !brush.is_invalid() {
                    let _ = DeleteObject(brush.into());
                }
            }
        }
    }
}

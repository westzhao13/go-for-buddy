//! Per-monitor DPI scaling and system message-font helpers.

use std::mem::size_of;

use windows::Win32::{
    Foundation::HWND,
    Graphics::Gdi::{CreateFontIndirectW, HFONT},
    UI::{
        HiDpi::{GetDpiForWindow, SystemParametersInfoForDpi},
        WindowsAndMessaging::{NONCLIENTMETRICSW, SPI_GETNONCLIENTMETRICS},
    },
};

pub const BASE_DPI: u32 = 96;

pub fn window_dpi(hwnd: HWND) -> u32 {
    let dpi = unsafe { GetDpiForWindow(hwnd) };
    if dpi == 0 {
        BASE_DPI
    } else {
        dpi
    }
}

pub fn scale(px: i32, dpi: u32) -> i32 {
    let numerator = i64::from(px) * i64::from(dpi);
    let rounded = if numerator >= 0 {
        (numerator + i64::from(BASE_DPI / 2)) / i64::from(BASE_DPI)
    } else {
        (numerator - i64::from(BASE_DPI / 2)) / i64::from(BASE_DPI)
    };
    rounded as i32
}

/// Creates a GDI font matching the Windows system UI message font (`Segoe UI`)
/// scaled for the given monitor DPI.
pub fn create_message_font(dpi: u32) -> Option<HFONT> {
    let mut metrics = NONCLIENTMETRICSW {
        cbSize: size_of::<NONCLIENTMETRICSW>() as u32,
        ..Default::default()
    };
    let ok = unsafe {
        SystemParametersInfoForDpi(
            SPI_GETNONCLIENTMETRICS.0,
            metrics.cbSize,
            Some(&mut metrics as *mut _ as *mut _),
            0,
            dpi,
        )
    };
    if ok.is_err() {
        return None;
    }
    let font = unsafe { CreateFontIndirectW(&metrics.lfMessageFont) };
    if font.is_invalid() {
        None
    } else {
        Some(font)
    }
}

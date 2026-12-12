//! Native Win32 configuration dialog for OpenCode Go API Key.
//!
//! Features:
//! - Masked `EDIT` (`ES_PASSWORD`) with live show/hide toggle (`EM_SETPASSWORDCHAR`)
//! - "测试连接" and "保存并重启代理" actions routed to the background worker
//! - Light/Dark mode via `AppsUseLightTheme` + DWM dark title bar + `WM_CTLCOLOR*`
//! - Per-Monitor V2 HiDPI layout + `WM_DPICHANGED` live font & geometry update
//! - Clears edit control buffer and drops temporary key strings on close

use std::{ffi::c_void, sync::Once};

use windows::{
    core::PCWSTR,
    Win32::{
        Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM},
        Graphics::Gdi::{
            DeleteObject, InvalidateRect, RedrawWindow, HDC, HFONT, RDW_ALLCHILDREN, RDW_ERASE,
            RDW_INVALIDATE,
        },
        UI::{
            Controls::EM_SETPASSWORDCHAR,
            HiDpi::{AdjustWindowRectExForDpi, GetSystemMetricsForDpi},
            Input::KeyboardAndMouse::{EnableWindow, SetFocus},
            WindowsAndMessaging::{
                CreateWindowExW, DefWindowProcW, DestroyWindow, GetWindowLongPtrW,
                GetWindowTextLengthW, GetWindowTextW, LoadCursorW, MoveWindow, RegisterClassExW,
                SendMessageW, SetForegroundWindow, SetWindowLongPtrW, SetWindowPos, SetWindowTextW,
                ShowWindow, BS_DEFPUSHBUTTON, BS_PUSHBUTTON, CS_HREDRAW, CS_VREDRAW, CW_USEDEFAULT,
                ES_AUTOHSCROLL, ES_PASSWORD, GWLP_USERDATA, HICON, HMENU, IDCANCEL, IDC_ARROW,
                IDOK, SM_CXSCREEN, SM_CYSCREEN, SWP_NOACTIVATE, SWP_NOZORDER, SW_RESTORE, SW_SHOW,
                WM_CLOSE, WM_COMMAND, WM_CREATE, WM_CTLCOLORDLG, WM_CTLCOLOREDIT,
                WM_CTLCOLORSTATIC, WM_DESTROY, WM_DPICHANGED, WM_ERASEBKGND, WM_NCDESTROY,
                WM_SETFONT, WM_SETTINGCHANGE, WNDCLASSEXW, WS_BORDER, WS_CAPTION, WS_CHILD,
                WS_CLIPCHILDREN, WS_EX_LEFT, WS_OVERLAPPED, WS_SYSMENU, WS_TABSTOP, WS_VISIBLE,
            },
        },
    },
};

use crate::{
    app::UiCmd,
    dpi::{self, scale},
    platform::{from_wide_null, wide_null},
    theme::{self, StaticTextStyle, ThemeBrushes},
};

const DIALOG_CLASS: &str = "GoForBuddy.ConfigDialog";
const PASSWORD_CHAR: usize = 0x25CF; // Black Circle '●'

const CLIENT_W: i32 = 480;
const CLIENT_H: i32 = 248;

const IDC_HINT: i32 = 101;
const IDC_KEY_LABEL: i32 = 102;
const IDC_KEY_EDIT: i32 = 103;
const IDC_TOGGLE_VIS: i32 = 104;
const IDC_ENDPOINT: i32 = 105;
const IDC_STATUS: i32 = 106;
const IDC_TEST_BTN: i32 = 107;
const IDC_CANCEL_BTN: i32 = IDCANCEL.0;
const IDC_SAVE_BTN: i32 = IDOK.0;

static REGISTER_CLASS: Once = Once::new();

pub type DialogCommandCallback = Box<dyn Fn(UiCmd)>;
pub type DialogClosedCallback = Box<dyn Fn()>;

struct DialogInit {
    port: u16,
    on_cmd: DialogCommandCallback,
    on_closed: DialogClosedCallback,
}

struct DialogState {
    dpi: u32,
    dark: bool,
    password_visible: bool,
    status_is_error: bool,
    busy: bool,
    font: Option<HFONT>,
    brushes: ThemeBrushes,
    hint_hwnd: HWND,
    key_label_hwnd: HWND,
    key_edit_hwnd: HWND,
    toggle_hwnd: HWND,
    endpoint_hwnd: HWND,
    status_hwnd: HWND,
    test_btn_hwnd: HWND,
    cancel_btn_hwnd: HWND,
    save_btn_hwnd: HWND,
    on_cmd: DialogCommandCallback,
    on_closed: DialogClosedCallback,
}

impl DialogState {
    fn all_controls(&self) -> [HWND; 9] {
        [
            self.hint_hwnd,
            self.key_label_hwnd,
            self.key_edit_hwnd,
            self.toggle_hwnd,
            self.endpoint_hwnd,
            self.status_hwnd,
            self.test_btn_hwnd,
            self.cancel_btn_hwnd,
            self.save_btn_hwnd,
        ]
    }

    fn apply_font(&mut self, dpi: u32) {
        if let Some(old) = self.font.take() {
            unsafe {
                let _ = DeleteObject(old.into());
            }
        }
        self.font = dpi::create_message_font(dpi);
        if let Some(font) = self.font {
            for ctrl in self.all_controls() {
                if !ctrl.is_invalid() {
                    unsafe {
                        SendMessageW(
                            ctrl,
                            WM_SETFONT,
                            Some(WPARAM(font.0 as usize)),
                            Some(LPARAM(1)),
                        );
                    }
                }
            }
        }
    }

    fn apply_theme(&mut self, hwnd: HWND) {
        self.dark = theme::is_dark_mode();
        theme::apply_window_dark_mode(hwnd, self.dark);
        for ctrl in [
            self.key_edit_hwnd,
            self.toggle_hwnd,
            self.test_btn_hwnd,
            self.cancel_btn_hwnd,
            self.save_btn_hwnd,
        ] {
            if !ctrl.is_invalid() {
                theme::apply_control_theme(ctrl, self.dark);
            }
        }
        unsafe {
            let _ = RedrawWindow(
                Some(hwnd),
                None,
                None,
                RDW_ERASE | RDW_INVALIDATE | RDW_ALLCHILDREN,
            );
        }
    }

    fn layout(&self, dpi: u32) {
        let pad = scale(20, dpi);
        let gap = scale(10, dpi);
        let w = scale(CLIENT_W, dpi);
        let content_w = w - pad * 2;

        // Row 1: hint text
        let hint_y = pad;
        let hint_h = scale(36, dpi);
        move_ctrl(self.hint_hwnd, pad, hint_y, content_w, hint_h);

        // Row 2: API Key label + edit + show/hide button
        let row2_y = hint_y + hint_h + scale(10, dpi);
        let label_w = scale(64, dpi);
        let toggle_w = scale(60, dpi);
        let edit_h = scale(26, dpi);
        let edit_w = content_w - label_w - toggle_w - gap * 2;
        move_ctrl(
            self.key_label_hwnd,
            pad,
            row2_y + scale(4, dpi),
            label_w,
            scale(20, dpi),
        );
        move_ctrl(
            self.key_edit_hwnd,
            pad + label_w + gap,
            row2_y,
            edit_w,
            edit_h,
        );
        move_ctrl(
            self.toggle_hwnd,
            pad + label_w + gap + edit_w + gap,
            row2_y,
            toggle_w,
            edit_h,
        );

        // Row 3: local endpoint label
        let row3_y = row2_y + edit_h + scale(12, dpi);
        let ep_h = scale(20, dpi);
        move_ctrl(self.endpoint_hwnd, pad, row3_y, content_w, ep_h);

        // Row 4: status text (2 lines)
        let row4_y = row3_y + ep_h + scale(12, dpi);
        let status_h = scale(38, dpi);
        move_ctrl(self.status_hwnd, pad, row4_y, content_w, status_h);

        // Row 5: bottom action buttons
        let btn_h = scale(30, dpi);
        let btn_y = scale(CLIENT_H, dpi) - pad - btn_h;
        let test_w = scale(92, dpi);
        let cancel_w = scale(76, dpi);
        let save_w = scale(128, dpi);
        move_ctrl(self.test_btn_hwnd, pad, btn_y, test_w, btn_h);
        let save_x = w - pad - save_w;
        let cancel_x = save_x - gap - cancel_w;
        move_ctrl(self.cancel_btn_hwnd, cancel_x, btn_y, cancel_w, btn_h);
        move_ctrl(self.save_btn_hwnd, save_x, btn_y, save_w, btn_h);
    }

    fn toggle_password_visibility(&mut self) {
        self.password_visible = !self.password_visible;
        let mask = if self.password_visible {
            0
        } else {
            PASSWORD_CHAR
        };
        let label = wide_null(if self.password_visible {
            "隐藏"
        } else {
            "显示"
        });
        unsafe {
            SendMessageW(
                self.key_edit_hwnd,
                EM_SETPASSWORDCHAR,
                Some(WPARAM(mask)),
                Some(LPARAM(0)),
            );
            let _ = SetWindowTextW(self.toggle_hwnd, PCWSTR(label.as_ptr()));
            let _ = InvalidateRect(Some(self.key_edit_hwnd), None, true);
            let _ = SetFocus(Some(self.key_edit_hwnd));
        }
    }

    fn read_key(&self) -> String {
        unsafe {
            let len = GetWindowTextLengthW(self.key_edit_hwnd);
            if len <= 0 {
                return String::new();
            }
            let mut buf = vec![0u16; (len + 1) as usize];
            let copied = GetWindowTextW(self.key_edit_hwnd, &mut buf);
            if copied <= 0 {
                return String::new();
            }
            from_wide_null(&buf[..copied as usize])
        }
    }

    fn clear_key_field(&self) {
        let empty = wide_null("");
        unsafe {
            if !self.key_edit_hwnd.is_invalid() {
                let _ = SetWindowTextW(self.key_edit_hwnd, PCWSTR(empty.as_ptr()));
            }
        }
    }

    fn set_busy(&mut self, busy: bool) {
        self.busy = busy;
        unsafe {
            let _ = EnableWindow(self.test_btn_hwnd, !busy);
            let _ = EnableWindow(self.save_btn_hwnd, !busy);
            let _ = EnableWindow(self.key_edit_hwnd, !busy);
        }
    }

    fn set_status(&mut self, ok: bool, message: &str, busy: bool) {
        self.status_is_error = !ok;
        self.set_busy(busy);
        let text = wide_null(message);
        unsafe {
            let _ = SetWindowTextW(self.status_hwnd, PCWSTR(text.as_ptr()));
            let _ = InvalidateRect(Some(self.status_hwnd), None, true);
        }
    }

    fn set_api_key(&mut self, key: &str) {
        let text = wide_null(key);
        unsafe {
            let _ = SetWindowTextW(self.key_edit_hwnd, PCWSTR(text.as_ptr()));
        }
    }
}

impl Drop for DialogState {
    fn drop(&mut self) {
        self.clear_key_field();
        if let Some(font) = self.font.take() {
            unsafe {
                let _ = DeleteObject(font.into());
            }
        }
    }
}

pub fn open_or_focus(
    existing: &mut Option<HWND>,
    hinstance: HINSTANCE,
    owner: HWND,
    app_icon: HICON,
    port: u16,
    on_cmd: DialogCommandCallback,
    on_closed: DialogClosedCallback,
) {
    if let Some(hwnd) = *existing {
        if !hwnd.is_invalid() {
            unsafe {
                let _ = ShowWindow(hwnd, SW_RESTORE);
                let _ = SetForegroundWindow(hwnd);
            }
            return;
        }
    }

    register_dialog_class(hinstance, app_icon);

    let init = Box::new(DialogInit {
        port,
        on_cmd,
        on_closed,
    });
    let class_name = wide_null(DIALOG_CLASS);
    let title = wide_null("配置 OpenCode Go");
    let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_CLIPCHILDREN;

    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_LEFT,
            PCWSTR(class_name.as_ptr()),
            PCWSTR(title.as_ptr()),
            style,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            CLIENT_W,
            CLIENT_H,
            Some(owner),
            None,
            Some(hinstance),
            Some(Box::into_raw(init) as *const c_void),
        )
    };

    let Ok(hwnd) = hwnd else {
        return;
    };

    let dpi = dpi::window_dpi(hwnd);
    let mut rect = RECT {
        left: 0,
        top: 0,
        right: scale(CLIENT_W, dpi),
        bottom: scale(CLIENT_H, dpi),
    };
    unsafe {
        let _ = AdjustWindowRectExForDpi(&mut rect, style, false, WS_EX_LEFT, dpi);
        let win_w = rect.right - rect.left;
        let win_h = rect.bottom - rect.top;
        let screen_w = GetSystemMetricsForDpi(SM_CXSCREEN, dpi);
        let screen_h = GetSystemMetricsForDpi(SM_CYSCREEN, dpi);
        let x = ((screen_w - win_w) / 2).max(0);
        let y = ((screen_h - win_h) / 2).max(0);
        let _ = SetWindowPos(hwnd, None, x, y, win_w, win_h, SWP_NOZORDER);
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
    }

    *existing = Some(hwnd);
}

pub fn update_api_key(hwnd: Option<HWND>, result: Result<&str, &str>) {
    let Some(hwnd) = hwnd else { return };
    if let Some(state) = dialog_state_mut(hwnd) {
        match result {
            Ok(key) => {
                state.set_api_key(key);
                if key.is_empty() {
                    state.set_status(true, "请输入 OpenCode Go API Key", false);
                } else {
                    state.set_status(true, "已加载当前保存的 API Key", false);
                }
            }
            Err(error) => {
                state.set_status(false, &format!("✕ 读取凭据失败：{error}"), false);
            }
        }
    }
}

pub fn update_status(hwnd: Option<HWND>, ok: bool, message: &str, busy: bool) {
    let Some(hwnd) = hwnd else { return };
    if let Some(state) = dialog_state_mut(hwnd) {
        state.set_status(ok, message, busy);
    }
}

pub fn close_if_open(existing: &mut Option<HWND>) {
    if let Some(hwnd) = existing.take() {
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
    }
}

fn register_dialog_class(hinstance: HINSTANCE, app_icon: HICON) {
    REGISTER_CLASS.call_once(|| {
        let class_name = wide_null(DIALOG_CLASS);
        let cursor = unsafe { LoadCursorW(None, IDC_ARROW).unwrap_or_default() };
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(dialog_wnd_proc),
            hInstance: hinstance,
            hIcon: app_icon,
            hIconSm: app_icon,
            hCursor: cursor,
            lpszClassName: PCWSTR(class_name.as_ptr()),
            ..Default::default()
        };
        unsafe {
            RegisterClassExW(&wc);
        }
    });
}

fn dialog_state_mut<'a>(hwnd: HWND) -> Option<&'a mut DialogState> {
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut DialogState };
    if ptr.is_null() {
        None
    } else {
        Some(unsafe { &mut *ptr })
    }
}

unsafe fn create_child(
    parent: HWND,
    class: &str,
    text: &str,
    style: windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE,
    id: i32,
) -> HWND {
    let cls = wide_null(class);
    let txt = wide_null(text);
    CreateWindowExW(
        WS_EX_LEFT,
        PCWSTR(cls.as_ptr()),
        PCWSTR(txt.as_ptr()),
        style,
        0,
        0,
        10,
        10,
        Some(parent),
        Some(HMENU(id as isize as *mut c_void)),
        None,
        None,
    )
    .unwrap_or_default()
}

fn move_ctrl(hwnd: HWND, x: i32, y: i32, w: i32, h: i32) {
    if !hwnd.is_invalid() {
        unsafe {
            let _ = MoveWindow(hwnd, x, y, w, h, true);
        }
    }
}

unsafe fn is_immersive_color_set(lparam: LPARAM) -> bool {
    if lparam.0 == 0 {
        return false;
    }
    PCWSTR(lparam.0 as *const u16)
        .to_string()
        .is_ok_and(|s| s.eq_ignore_ascii_case("ImmersiveColorSet"))
}

unsafe extern "system" fn dialog_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_CREATE => {
            let cs = &*(lparam.0 as *const windows::Win32::UI::WindowsAndMessaging::CREATESTRUCTW);
            let init = Box::from_raw(cs.lpCreateParams as *mut DialogInit);
            let dpi = dpi::window_dpi(hwnd);

            let hint_hwnd = create_child(
                hwnd,
                "STATIC",
                "只需填写 OpenCode Go API Key。代理会自动使用固定上游、User-Agent 和会话头。",
                WS_CHILD | WS_VISIBLE,
                IDC_HINT,
            );
            let key_label_hwnd = create_child(
                hwnd,
                "STATIC",
                "API Key",
                WS_CHILD | WS_VISIBLE,
                IDC_KEY_LABEL,
            );
            let key_edit_hwnd = create_child(
                hwnd,
                "EDIT",
                "",
                WS_CHILD
                    | WS_VISIBLE
                    | WS_TABSTOP
                    | WS_BORDER
                    | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(
                        (ES_AUTOHSCROLL | ES_PASSWORD) as u32,
                    ),
                IDC_KEY_EDIT,
            );
            SendMessageW(
                key_edit_hwnd,
                EM_SETPASSWORDCHAR,
                Some(WPARAM(PASSWORD_CHAR)),
                Some(LPARAM(0)),
            );
            let toggle_hwnd = create_child(
                hwnd,
                "BUTTON",
                "显示",
                WS_CHILD
                    | WS_VISIBLE
                    | WS_TABSTOP
                    | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(BS_PUSHBUTTON as u32),
                IDC_TOGGLE_VIS,
            );
            let endpoint_text = format!("客户端地址：http://127.0.0.1:{}/v1", init.port);
            let endpoint_hwnd = create_child(
                hwnd,
                "STATIC",
                &endpoint_text,
                WS_CHILD | WS_VISIBLE,
                IDC_ENDPOINT,
            );
            let status_hwnd = create_child(
                hwnd,
                "STATIC",
                "正在读取凭据…",
                WS_CHILD | WS_VISIBLE,
                IDC_STATUS,
            );
            let test_btn_hwnd = create_child(
                hwnd,
                "BUTTON",
                "测试连接",
                WS_CHILD
                    | WS_VISIBLE
                    | WS_TABSTOP
                    | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(BS_PUSHBUTTON as u32),
                IDC_TEST_BTN,
            );
            let cancel_btn_hwnd = create_child(
                hwnd,
                "BUTTON",
                "取消",
                WS_CHILD
                    | WS_VISIBLE
                    | WS_TABSTOP
                    | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(BS_PUSHBUTTON as u32),
                IDC_CANCEL_BTN,
            );
            let save_btn_hwnd = create_child(
                hwnd,
                "BUTTON",
                "保存并重启代理",
                WS_CHILD
                    | WS_VISIBLE
                    | WS_TABSTOP
                    | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(
                        BS_DEFPUSHBUTTON as u32,
                    ),
                IDC_SAVE_BTN,
            );

            let mut state = Box::new(DialogState {
                dpi,
                dark: false,
                password_visible: false,
                status_is_error: false,
                busy: false,
                font: None,
                brushes: ThemeBrushes::new(),
                hint_hwnd,
                key_label_hwnd,
                key_edit_hwnd,
                toggle_hwnd,
                endpoint_hwnd,
                status_hwnd,
                test_btn_hwnd,
                cancel_btn_hwnd,
                save_btn_hwnd,
                on_cmd: init.on_cmd,
                on_closed: init.on_closed,
            });
            state.apply_font(dpi);
            state.layout(dpi);
            state.apply_theme(hwnd);
            let _ = SetFocus(Some(state.key_edit_hwnd));

            SetWindowLongPtrW(hwnd, GWLP_USERDATA, Box::into_raw(state) as isize);
            LRESULT(0)
        }
        WM_ERASEBKGND => {
            if let Some(state) = dialog_state_mut(hwnd) {
                return state.brushes.erase_background(
                    hwnd,
                    HDC(wparam.0 as *mut c_void),
                    state.dark,
                );
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_CTLCOLORDLG => {
            if let Some(state) = dialog_state_mut(hwnd) {
                return LRESULT(state.brushes.bg_brush(state.dark).0 as isize);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_CTLCOLORSTATIC => {
            if let Some(state) = dialog_state_mut(hwnd) {
                let ctrl = HWND(lparam.0 as *mut c_void);
                let style = if ctrl == state.status_hwnd {
                    if state.status_is_error {
                        StaticTextStyle::Error
                    } else {
                        StaticTextStyle::Muted
                    }
                } else if ctrl == state.hint_hwnd || ctrl == state.endpoint_hwnd {
                    StaticTextStyle::Muted
                } else {
                    StaticTextStyle::Normal
                };
                return state.brushes.ctlcolor_static(
                    HDC(wparam.0 as *mut c_void),
                    state.dark,
                    style,
                );
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_CTLCOLOREDIT => {
            if let Some(state) = dialog_state_mut(hwnd) {
                return state
                    .brushes
                    .ctlcolor_edit(HDC(wparam.0 as *mut c_void), state.dark);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_COMMAND => {
            let id = (wparam.0 & 0xFFFF) as i32;
            if let Some(state) = dialog_state_mut(hwnd) {
                match id {
                    IDC_TOGGLE_VIS => {
                        state.toggle_password_visibility();
                        return LRESULT(0);
                    }
                    IDC_TEST_BTN => {
                        if !state.busy {
                            let key = state.read_key();
                            (state.on_cmd)(UiCmd::SaveApiKey {
                                key,
                                test_after: true,
                            });
                        }
                        return LRESULT(0);
                    }
                    IDC_SAVE_BTN => {
                        if !state.busy {
                            let key = state.read_key();
                            (state.on_cmd)(UiCmd::SaveApiKey {
                                key,
                                test_after: false,
                            });
                        }
                        return LRESULT(0);
                    }
                    IDC_CANCEL_BTN => {
                        state.clear_key_field();
                        let _ = DestroyWindow(hwnd);
                        return LRESULT(0);
                    }
                    _ => {}
                }
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_DPICHANGED => {
            if let Some(state) = dialog_state_mut(hwnd) {
                let new_dpi = (wparam.0 & 0xFFFF) as u32;
                let suggested = &*(lparam.0 as *const RECT);
                state.dpi = if new_dpi == 0 { dpi::BASE_DPI } else { new_dpi };
                let _ = SetWindowPos(
                    hwnd,
                    None,
                    suggested.left,
                    suggested.top,
                    suggested.right - suggested.left,
                    suggested.bottom - suggested.top,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
                state.apply_font(state.dpi);
                state.layout(state.dpi);
            }
            LRESULT(0)
        }
        WM_SETTINGCHANGE => {
            if is_immersive_color_set(lparam) {
                if let Some(state) = dialog_state_mut(hwnd) {
                    state.apply_theme(hwnd);
                }
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            if let Some(state) = dialog_state_mut(hwnd) {
                state.clear_key_field();
            }
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            if let Some(state) = dialog_state_mut(hwnd) {
                state.clear_key_field();
            }
            LRESULT(0)
        }
        WM_NCDESTROY => {
            let ptr = SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0) as *mut DialogState;
            if !ptr.is_null() {
                let state = Box::from_raw(ptr);
                (state.on_closed)();
                drop(state);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

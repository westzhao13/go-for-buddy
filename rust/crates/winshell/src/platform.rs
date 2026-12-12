#![cfg_attr(not(windows), allow(dead_code))]

//! Platform integration: environment collection & portable mode, WorkBuddy
//! installation discovery, single-instance mutex/activation, HKCU Run startup,
//! ShellExecuteW path opening, and optional console attachment for CLI mode.

use std::{
    collections::BTreeMap,
    env,
    path::{Path, PathBuf},
};

use goforbuddy_core::paths::{
    self, PathsError, ResolvedPaths, DATA_DIR_OVERRIDE, LOG_DIR_OVERRIDE,
};

use crate::app::DEFAULT_PORT;

pub const PORTABLE_MARKER: &str = "GoForBuddy.portable";
pub const HOST_WINDOW_CLASS: &str = "GoForBuddy.TrayHostWindow";
pub const SINGLE_INSTANCE_MUTEX: &str = "Local\\GoForBuddy.SingleInstance";
pub const ACTIVATE_MESSAGE_NAME: &str = "GoForBuddy.Activate";

/// Collects process environment variables and applies portable mode overrides
/// when a `GoForBuddy.portable` marker file sits next to the executable.
pub fn collect_environment() -> BTreeMap<String, String> {
    let env_map: BTreeMap<String, String> = env::vars().collect();
    let exe_dir = env::current_exe()
        .ok()
        .and_then(|path| path.parent().map(Path::to_path_buf));
    apply_portable_override(env_map, exe_dir.as_deref())
}

pub fn apply_portable_override(
    mut env_map: BTreeMap<String, String>,
    exe_dir: Option<&Path>,
) -> BTreeMap<String, String> {
    if let Some(dir) = exe_dir {
        if dir.join(PORTABLE_MARKER).exists() {
            if !has_non_empty(&env_map, DATA_DIR_OVERRIDE) {
                env_map.insert(
                    DATA_DIR_OVERRIDE.to_string(),
                    dir.join("data").to_string_lossy().into_owned(),
                );
            }
            if !has_non_empty(&env_map, LOG_DIR_OVERRIDE) {
                env_map.insert(
                    LOG_DIR_OVERRIDE.to_string(),
                    dir.join("logs").to_string_lossy().into_owned(),
                );
            }
        }
    }
    env_map
}

fn has_non_empty(map: &BTreeMap<String, String>, key: &str) -> bool {
    map.get(key).is_some_and(|value| !value.trim().is_empty())
}

pub fn resolve_paths(env_map: &BTreeMap<String, String>) -> Result<ResolvedPaths, PathsError> {
    paths::resolve(cfg!(windows), env_map)
}

pub fn configured_port(env_map: &BTreeMap<String, String>) -> u16 {
    env_map
        .get("GOFORBUDDY_PORT")
        .and_then(|value| value.trim().parse::<u16>().ok())
        .filter(|port| *port > 0)
        .unwrap_or(DEFAULT_PORT)
}

/// Extracts a clean filesystem path from a Windows Uninstall registry value
/// such as `DisplayIcon` (`"D:\Program Files\workbuddy\WorkBuddy.exe",0`),
/// `UninstallString` (`"D:\Program Files\workbuddy\Uninstall WorkBuddy.exe" /S`),
/// or `InstallLocation` (`D:\Program Files\workbuddy`).
pub fn extract_uninstall_path(raw: &str) -> Option<PathBuf> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }

    let path_str = if let Some(rest) = trimmed.strip_prefix('"') {
        let end = rest.find('"')?;
        rest[..end].trim()
    } else {
        // Strip trailing icon index (`,0`, `,-1`) or command-line switches (` /S`, ` --...`).
        let without_icon = match trimmed.rsplit_once(',') {
            Some((head, tail))
                if !tail.trim().is_empty()
                    && tail.trim().chars().all(|c| c.is_ascii_digit() || c == '-') =>
            {
                head.trim()
            }
            _ => trimmed,
        };
        if let Some(exe_idx) = without_icon.to_ascii_lowercase().find(".exe") {
            without_icon[..exe_idx + 4].trim()
        } else {
            without_icon.trim()
        }
    };

    if path_str.is_empty() {
        return None;
    }

    // If UninstallString points to an uninstaller inside the install directory,
    // or InstallLocation points to the install directory itself, resolve to
    // `WorkBuddy.exe` using string splitting so Windows backslash paths behave
    // identically in cross-platform tests.
    let sep = if path_str.contains('\\') { '\\' } else { '/' };
    let cleaned = path_str.trim_end_matches(['\\', '/']);
    let (dir_part, file_name) = match cleaned.rsplit_once(['\\', '/']) {
        Some((dir, file)) => (Some(dir), file),
        None => (None, cleaned),
    };
    let lower_file = file_name.to_ascii_lowercase();
    if lower_file.contains("uninstall") {
        if let Some(dir) = dir_part {
            return Some(PathBuf::from(format!("{dir}{sep}WorkBuddy.exe")));
        }
    }
    if !lower_file.ends_with(".exe") {
        return Some(PathBuf::from(format!("{cleaned}{sep}WorkBuddy.exe")));
    }
    Some(PathBuf::from(cleaned))
}

/// Returns candidate paths used to check whether WorkBuddy is installed.
pub fn workbuddy_install_candidates(models_path: &Path) -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    #[cfg(windows)]
    {
        candidates.extend(scan_windows_uninstall_workbuddy());
    }
    if let Some(config_dir) = models_path.parent() {
        candidates.push(config_dir.to_path_buf());
    }
    candidates.push(models_path.to_path_buf());
    candidates
}

#[cfg(windows)]
pub fn wide_null(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(windows)]
pub fn from_wide_null(slice: &[u16]) -> String {
    let len = slice.iter().position(|&ch| ch == 0).unwrap_or(slice.len());
    String::from_utf16_lossy(&slice[..len])
}

#[cfg(windows)]
mod win {
    use std::{
        ffi::OsString,
        os::windows::ffi::OsStringExt,
        path::{Path, PathBuf},
    };

    use windows::{
        core::{PCWSTR, PWSTR},
        Win32::{
            Foundation::{
                CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HANDLE, HWND, LPARAM, WPARAM,
            },
            Storage::FileSystem::{GetFileType, FILE_TYPE_UNKNOWN},
            System::{
                Console::{AttachConsole, GetStdHandle, ATTACH_PARENT_PROCESS, STD_OUTPUT_HANDLE},
                Registry::{
                    RegCloseKey, RegDeleteValueW, RegEnumKeyExW, RegOpenKeyExW, RegQueryValueExW,
                    RegSetValueExW, HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ,
                    KEY_SET_VALUE, KEY_WOW64_32KEY, KEY_WOW64_64KEY, REG_SZ, REG_VALUE_TYPE,
                },
                Threading::CreateMutexW,
            },
            UI::{
                Shell::ShellExecuteW,
                WindowsAndMessaging::{
                    FindWindowW, PostMessageW, RegisterWindowMessageW, SW_SHOWNORMAL,
                },
            },
        },
    };

    use super::{
        extract_uninstall_path, wide_null, ACTIVATE_MESSAGE_NAME, HOST_WINDOW_CLASS,
        SINGLE_INSTANCE_MUTEX,
    };

    const RUN_KEY_PATH: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
    const RUN_VALUE_NAME: &str = "GoForBuddy";

    pub struct SingleInstanceGuard {
        handle: HANDLE,
    }

    impl SingleInstanceGuard {
        pub fn acquire() -> Result<Option<Self>, String> {
            let name = wide_null(SINGLE_INSTANCE_MUTEX);
            unsafe {
                let handle = CreateMutexW(None, false, PCWSTR(name.as_ptr()))
                    .map_err(|error| format!("CreateMutexW failed: {error}"))?;
                if GetLastError() == ERROR_ALREADY_EXISTS {
                    let _ = CloseHandle(handle);
                    return Ok(None);
                }
                Ok(Some(Self { handle }))
            }
        }
    }

    impl Drop for SingleInstanceGuard {
        fn drop(&mut self) {
            if !self.handle.is_invalid() {
                unsafe {
                    let _ = CloseHandle(self.handle);
                }
            }
        }
    }

    pub fn activate_message_id() -> u32 {
        let name = wide_null(ACTIVATE_MESSAGE_NAME);
        unsafe { RegisterWindowMessageW(PCWSTR(name.as_ptr())) }
    }

    /// Finds the first instance's hidden host window and posts the registered
    /// activation message directly to it (never `HWND_BROADCAST`).
    pub fn post_activate_existing() {
        let class_name = wide_null(HOST_WINDOW_CLASS);
        let msg = activate_message_id();
        if msg == 0 {
            return;
        }
        unsafe {
            if let Ok(hwnd) = FindWindowW(PCWSTR(class_name.as_ptr()), PCWSTR::null()) {
                if !hwnd.is_invalid() {
                    let _ = PostMessageW(Some(hwnd), msg, WPARAM(0), LPARAM(0));
                }
            }
        }
    }

    /// Attaches to the parent console in CLI mode only when stdout is not
    /// already redirected to a file or pipe.
    pub fn attach_parent_console_if_needed() {
        unsafe {
            let redirected = GetStdHandle(STD_OUTPUT_HANDLE)
                .ok()
                .filter(|h| !h.is_invalid() && !h.0.is_null())
                .is_some_and(|h| GetFileType(h) != FILE_TYPE_UNKNOWN);
            if !redirected {
                let _ = AttachConsole(ATTACH_PARENT_PROCESS);
            }
        }
    }

    pub fn open_path_in_shell(path: &Path) -> Result<(), String> {
        let verb = wide_null("open");
        let target = wide_null(&path.to_string_lossy());
        let result = unsafe {
            ShellExecuteW(
                Some(HWND::default()),
                PCWSTR(verb.as_ptr()),
                PCWSTR(target.as_ptr()),
                PCWSTR::null(),
                PCWSTR::null(),
                SW_SHOWNORMAL,
            )
        };
        if (result.0 as isize) <= 32 {
            Err(format!(
                "无法打开 {} (code {})",
                path.display(),
                result.0 as isize
            ))
        } else {
            Ok(())
        }
    }

    pub fn is_startup_enabled() -> bool {
        let key_path = wide_null(RUN_KEY_PATH);
        let value_name = wide_null(RUN_VALUE_NAME);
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
            let exists = read_reg_string(key, &value_name).is_some();
            let _ = RegCloseKey(key);
            exists
        }
    }

    pub fn set_startup_enabled(enabled: bool) -> Result<(), String> {
        let key_path = wide_null(RUN_KEY_PATH);
        let value_name = wide_null(RUN_VALUE_NAME);
        unsafe {
            let mut key = HKEY::default();
            RegOpenKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR(key_path.as_ptr()),
                Some(0),
                KEY_SET_VALUE,
                &mut key,
            )
            .ok()
            .map_err(|error| format!("无法打开自启注册表项：{error}"))?;

            let result = if enabled {
                let exe = std::env::current_exe()
                    .map_err(|error| format!("无法获取程序路径：{error}"))?;
                let quoted = format!("\"{}\"", exe.display());
                let wide = wide_null(&quoted);
                let bytes = std::slice::from_raw_parts(
                    wide.as_ptr() as *const u8,
                    wide.len() * std::mem::size_of::<u16>(),
                );
                RegSetValueExW(
                    key,
                    PCWSTR(value_name.as_ptr()),
                    Some(0),
                    REG_SZ,
                    Some(bytes),
                )
                .ok()
                .map_err(|error| format!("写入开机自启失败：{error}"))
            } else {
                match RegDeleteValueW(key, PCWSTR(value_name.as_ptr())).ok() {
                    Ok(()) => Ok(()),
                    Err(error) if error.code().0 as u32 == 0x8007_0002 => Ok(()),
                    Err(error) => Err(format!("取消开机自启失败：{error}")),
                }
            };
            let _ = RegCloseKey(key);
            result
        }
    }

    pub fn scan_windows_uninstall_workbuddy() -> Vec<PathBuf> {
        let roots = [
            (
                HKEY_CURRENT_USER,
                "Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall",
                KEY_READ,
            ),
            (
                HKEY_LOCAL_MACHINE,
                "Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall",
                KEY_READ | KEY_WOW64_64KEY,
            ),
            (
                HKEY_LOCAL_MACHINE,
                "Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall",
                KEY_READ | KEY_WOW64_32KEY,
            ),
        ];

        let mut results = Vec::new();
        for (root, subkey, access) in roots {
            scan_uninstall_hive(root, subkey, access, &mut results);
        }
        results
    }

    fn scan_uninstall_hive(
        root: HKEY,
        subkey: &str,
        access: windows::Win32::System::Registry::REG_SAM_FLAGS,
        out: &mut Vec<PathBuf>,
    ) {
        let subkey_wide = wide_null(subkey);
        let mut parent = HKEY::default();
        if unsafe {
            RegOpenKeyExW(
                root,
                PCWSTR(subkey_wide.as_ptr()),
                Some(0),
                access,
                &mut parent,
            )
            .is_err()
        } {
            return;
        }

        let display_name_val = wide_null("DisplayName");
        let install_loc_val = wide_null("InstallLocation");
        let display_icon_val = wide_null("DisplayIcon");
        let uninstall_str_val = wide_null("UninstallString");

        let mut index = 0u32;
        let mut name_buf = [0u16; 256];
        loop {
            let mut name_len = name_buf.len() as u32;
            let status = unsafe {
                RegEnumKeyExW(
                    parent,
                    index,
                    Some(PWSTR(name_buf.as_mut_ptr())),
                    &mut name_len,
                    None,
                    None,
                    None,
                    None,
                )
            };
            if status.is_err() {
                break;
            }
            index += 1;

            let child_name = OsString::from_wide(&name_buf[..name_len as usize]);
            let child_wide: Vec<u16> = child_name
                .to_string_lossy()
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();

            let mut child = HKEY::default();
            if unsafe {
                RegOpenKeyExW(
                    parent,
                    PCWSTR(child_wide.as_ptr()),
                    Some(0),
                    access,
                    &mut child,
                )
                .is_err()
            } {
                continue;
            }

            if let Some(display_name) = read_reg_string(child, &display_name_val) {
                if display_name.to_ascii_lowercase().contains("workbuddy") {
                    for val_name in [&display_icon_val, &uninstall_str_val, &install_loc_val] {
                        if let Some(raw) = read_reg_string(child, val_name) {
                            if let Some(path) = extract_uninstall_path(&raw) {
                                if !out.contains(&path) {
                                    out.push(path);
                                }
                            }
                        }
                    }
                }
            }

            unsafe {
                let _ = RegCloseKey(child);
            }
        }

        unsafe {
            let _ = RegCloseKey(parent);
        }
    }

    fn read_reg_string(key: HKEY, value_name: &[u16]) -> Option<String> {
        let mut value_type = REG_VALUE_TYPE::default();
        let mut byte_len = 0u32;
        unsafe {
            if RegQueryValueExW(
                key,
                PCWSTR(value_name.as_ptr()),
                None,
                Some(&mut value_type),
                None,
                Some(&mut byte_len),
            )
            .is_err()
                || byte_len == 0
            {
                return None;
            }

            let mut buf = vec![0u8; byte_len as usize];
            if RegQueryValueExW(
                key,
                PCWSTR(value_name.as_ptr()),
                None,
                Some(&mut value_type),
                Some(buf.as_mut_ptr()),
                Some(&mut byte_len),
            )
            .is_err()
            {
                return None;
            }

            let u16_len = (byte_len as usize) / 2;
            let mut wide = Vec::with_capacity(u16_len);
            for &[lo, hi] in buf[..u16_len * 2].as_chunks::<2>().0 {
                wide.push(u16::from_le_bytes([lo, hi]));
            }
            while wide.last() == Some(&0) {
                wide.pop();
            }
            Some(String::from_utf16_lossy(&wide))
        }
    }
}

#[cfg(windows)]
pub use win::*;

#[cfg(not(windows))]
pub fn is_startup_enabled() -> bool {
    false
}

#[cfg(not(windows))]
pub fn set_startup_enabled(_enabled: bool) -> Result<(), String> {
    Err("startup toggle is only supported on Windows".to_string())
}

#[cfg(not(windows))]
pub fn open_path_in_shell(_path: &Path) -> Result<(), String> {
    Err("shell open is only supported on Windows".to_string())
}

#[cfg(not(windows))]
pub fn attach_parent_console_if_needed() {}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    #[test]
    fn extract_uninstall_path_parses_display_icon_and_uninstall_string() {
        assert_eq!(
            extract_uninstall_path(r#""D:\Program Files\workbuddy\WorkBuddy.exe",0"#),
            Some(PathBuf::from(r"D:\Program Files\workbuddy\WorkBuddy.exe"))
        );
        assert_eq!(
            extract_uninstall_path(r"D:\Program Files\workbuddy\WorkBuddy.exe,0"),
            Some(PathBuf::from(r"D:\Program Files\workbuddy\WorkBuddy.exe"))
        );
        assert_eq!(
            extract_uninstall_path(r#""D:\Program Files\workbuddy\Uninstall WorkBuddy.exe" /S"#),
            Some(PathBuf::from(r"D:\Program Files\workbuddy\WorkBuddy.exe"))
        );
        assert_eq!(
            extract_uninstall_path(r"D:\Program Files\workbuddy\"),
            Some(PathBuf::from(r"D:\Program Files\workbuddy\WorkBuddy.exe"))
        );
        assert_eq!(
            extract_uninstall_path(r"D:\Program Files\workbuddy"),
            Some(PathBuf::from(r"D:\Program Files\workbuddy\WorkBuddy.exe"))
        );
        assert_eq!(extract_uninstall_path("   "), None);
    }

    #[test]
    fn portable_override_applies_when_marker_exists_without_explicit_env() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join(PORTABLE_MARKER), b"").unwrap();

        let env_map = apply_portable_override(BTreeMap::new(), Some(dir.path()));
        assert_eq!(
            env_map.get(DATA_DIR_OVERRIDE).map(PathBuf::from),
            Some(dir.path().join("data"))
        );
        assert_eq!(
            env_map.get(LOG_DIR_OVERRIDE).map(PathBuf::from),
            Some(dir.path().join("logs"))
        );

        let mut explicit = BTreeMap::new();
        explicit.insert(DATA_DIR_OVERRIDE.to_string(), "/custom/data".to_string());
        let preserved = apply_portable_override(explicit, Some(dir.path()));
        assert_eq!(
            preserved.get(DATA_DIR_OVERRIDE).map(String::as_str),
            Some("/custom/data")
        );
    }
}

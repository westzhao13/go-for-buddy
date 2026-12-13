#![cfg_attr(not(windows), allow(dead_code))]

//! Windows in-place executable extraction, same-volume swap/rollback,
//! leftover cleanup, and `--after-update` relaunch coordination.

use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    thread,
    time::Duration,
};

use zip::ZipArchive;

pub const EXE_NAME: &str = "GoForBuddy.exe";
pub const MAX_EXE_BYTES: u64 = 100 * 1024 * 1024;

static PROBE_COUNTER: AtomicU64 = AtomicU64::new(0);

pub fn new_path(current_exe: &Path) -> PathBuf {
    let mut os = current_exe.as_os_str().to_os_string();
    os.push(".new");
    PathBuf::from(os)
}

pub fn old_path(current_exe: &Path) -> PathBuf {
    let mut os = current_exe.as_os_str().to_os_string();
    os.push(".old");
    PathBuf::from(os)
}

pub fn check_writable(dir: &Path) -> Result<(), String> {
    let seq = PROBE_COUNTER.fetch_add(1, Ordering::Relaxed);
    let probe = dir.join(format!(
        ".goforbuddy-write-probe-{}-{seq}",
        std::process::id()
    ));
    let created = OpenOptions::new().write(true).create_new(true).open(&probe);
    match created {
        Ok(file) => {
            drop(file);
            let _ = fs::remove_file(&probe);
            Ok(())
        }
        Err(_) => Err("程序所在目录不可写，请手动下载新版本".to_string()),
    }
}

pub fn extract_exe_from_zip(zip_path: &Path, dest: &Path) -> Result<(), String> {
    let file = File::open(zip_path).map_err(|error| format!("无法打开安装包：{error}"))?;
    let mut archive = ZipArchive::new(file).map_err(|error| format!("安装包格式无效：{error}"))?;

    let mut target_index = None;
    for index in 0..archive.len() {
        let entry = archive
            .by_index(index)
            .map_err(|error| format!("读取安装包条目失败：{error}"))?;
        if entry.name() == EXE_NAME && !entry.is_dir() {
            target_index = Some(index);
            break;
        }
    }

    let Some(index) = target_index else {
        return Err(format!("安装包内未找到 {EXE_NAME}"));
    };

    let mut entry = archive
        .by_index(index)
        .map_err(|error| format!("读取安装包主程序失败：{error}"))?;

    if entry.size() > MAX_EXE_BYTES {
        return Err("安装包中的可执行文件大小超出限制".to_string());
    }

    let copy_result: Result<u64, String> = (|| {
        let mut out =
            File::create(dest).map_err(|error| format!("创建临时可执行文件失败：{error}"))?;
        let mut limited = (&mut entry).take(MAX_EXE_BYTES + 1);
        let copied =
            io::copy(&mut limited, &mut out).map_err(|error| format!("解压主程序失败：{error}"))?;
        out.flush()
            .map_err(|error| format!("写入临时可执行文件失败：{error}"))?;
        Ok(copied)
    })();

    match copy_result {
        Ok(copied) if copied <= MAX_EXE_BYTES => Ok(()),
        Ok(_) => {
            let _ = fs::remove_file(dest);
            Err("安装包中的可执行文件大小超出限制".to_string())
        }
        Err(err) => {
            let _ = fs::remove_file(dest);
            Err(err)
        }
    }
}

pub fn swap_executable(current_exe: &Path) -> Result<(), String> {
    let new = new_path(current_exe);
    let old = old_path(current_exe);

    if old.exists() {
        let _ = fs::remove_file(&old);
    }

    fs::rename(current_exe, &old).map_err(|error| format!("移动旧版本失败：{error}"))?;
    if let Err(error) = fs::rename(&new, current_exe) {
        let _ = fs::rename(&old, current_exe);
        return Err(format!("替换新版本失败：{error}"));
    }
    Ok(())
}

pub fn rollback_swap(current_exe: &Path) -> Result<(), String> {
    let old = old_path(current_exe);
    if !old.exists() {
        return Err("未找到旧版本备份，无法回滚".to_string());
    }
    if current_exe.exists() {
        let _ = fs::remove_file(current_exe);
    }
    fs::rename(&old, current_exe).map_err(|error| format!("回滚旧版本失败：{error}"))
}

pub fn cleanup_stale(current_exe: &Path) {
    let _ = fs::remove_file(old_path(current_exe));
    let _ = fs::remove_file(new_path(current_exe));
}

pub fn cleanup_stale_with_retry(current_exe: &Path, attempts: usize, delay: Duration) {
    let old = old_path(current_exe);
    let new = new_path(current_exe);
    let total = attempts.max(1);
    for attempt in 0..total {
        let _ = fs::remove_file(&old);
        let _ = fs::remove_file(&new);
        if !old.exists() && !new.exists() {
            break;
        }
        if attempt + 1 < total {
            thread::sleep(delay);
        }
    }
}

pub fn parse_after_update(args: &[String]) -> Option<u32> {
    if args.len() == 2 && args[0] == "--after-update" {
        args[1].parse::<u32>().ok().filter(|&pid| pid > 0)
    } else {
        None
    }
}

#[cfg(windows)]
pub fn wait_for_pid_exit(pid: u32, timeout: Duration) -> bool {
    use windows::Win32::{
        Foundation::{CloseHandle, WAIT_OBJECT_0},
        System::Threading::{OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE},
    };

    let handle = match unsafe { OpenProcess(PROCESS_SYNCHRONIZE, false, pid) } {
        Ok(handle) if !handle.is_invalid() => handle,
        _ => return true,
    };
    let millis = timeout.as_millis().min(u32::MAX as u128) as u32;
    let wait = unsafe { WaitForSingleObject(handle, millis) };
    unsafe {
        let _ = CloseHandle(handle);
    }
    wait == WAIT_OBJECT_0
}

#[cfg(not(windows))]
pub fn wait_for_pid_exit(_pid: u32, _timeout: Duration) -> bool {
    true
}

#[cfg(windows)]
pub fn spawn_after_update(current_exe: &Path, old_pid: u32) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    use std::process::Command;

    use windows::Win32::System::Threading::{CREATE_NEW_PROCESS_GROUP, DETACHED_PROCESS};

    Command::new(current_exe)
        .args(["--after-update", &old_pid.to_string()])
        .creation_flags((CREATE_NEW_PROCESS_GROUP | DETACHED_PROCESS).0)
        .spawn()
        .map(|_| ())
        .map_err(|error| format!("启动新版本失败：{error}"))
}

#[cfg(not(windows))]
pub fn spawn_after_update(_current_exe: &Path, _old_pid: u32) -> Result<(), String> {
    Err("仅支持在 Windows 上自动重启升级".to_string())
}

#[cfg(test)]
mod tests {
    use std::{
        fs::{self, File},
        io::Write,
    };

    use zip::{write::SimpleFileOptions, CompressionMethod, ZipWriter};

    use super::*;

    fn write_zip(path: &Path, entries: &[(&str, &[u8])]) {
        let file = File::create(path).unwrap();
        let mut writer = ZipWriter::new(file);
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        for (name, bytes) in entries {
            writer.start_file(*name, options).unwrap();
            writer.write_all(bytes).unwrap();
        }
        writer.finish().unwrap();
    }

    #[test]
    fn extract_picks_root_exe_only() {
        let dir = tempfile::tempdir().unwrap();
        let zip_path = dir.path().join("release.zip");
        write_zip(
            &zip_path,
            &[
                ("nested/GoForBuddy.exe", b"nested-exe"),
                ("GoForBuddy.portable", b"portable-marker"),
                ("GoForBuddy.exe", b"root-exe-bytes"),
            ],
        );

        let dest = dir.path().join("GoForBuddy.exe.new");
        extract_exe_from_zip(&zip_path, &dest).expect("root exe must extract cleanly");

        assert_eq!(fs::read(&dest).unwrap(), b"root-exe-bytes");
        assert!(
            !dir.path().join("GoForBuddy.portable").exists(),
            "extract must not copy non-exe files such as GoForBuddy.portable"
        );
    }

    #[test]
    fn extract_errors_when_exe_missing() {
        let dir = tempfile::tempdir().unwrap();
        let zip_path = dir.path().join("missing.zip");
        write_zip(
            &zip_path,
            &[
                ("nested/GoForBuddy.exe", b"nested-only"),
                ("README.txt", b"hello"),
            ],
        );

        let dest = dir.path().join("GoForBuddy.exe.new");
        let err = extract_exe_from_zip(&zip_path, &dest)
            .expect_err("zip without root GoForBuddy.exe must fail");
        assert!(err.contains(EXE_NAME), "unexpected error: {err}");
        assert!(!dest.exists());
    }

    #[test]
    fn extract_rejects_oversized_entry() {
        let dir = tempfile::tempdir().unwrap();
        let zip_path = dir.path().join("bomb.zip");
        {
            let file = File::create(&zip_path).unwrap();
            let mut writer = ZipWriter::new(file);
            let options = SimpleFileOptions::default()
                .compression_method(CompressionMethod::Deflated)
                .compression_level(Some(1));
            writer.start_file(EXE_NAME, options).unwrap();
            let chunk = vec![0u8; 1024 * 1024];
            let total_chunks = (MAX_EXE_BYTES / (chunk.len() as u64)) as usize;
            for _ in 0..total_chunks {
                writer.write_all(&chunk).unwrap();
            }
            writer.write_all(&[0u8; 1]).unwrap();
            writer.finish().unwrap();
        }

        let dest = dir.path().join("GoForBuddy.exe.new");
        let err = extract_exe_from_zip(&zip_path, &dest)
            .expect_err("entry exceeding MAX_EXE_BYTES must be rejected");
        assert!(err.contains("超出限制"), "unexpected error: {err}");
        assert!(!dest.exists(), "oversized dest file must be deleted");
    }

    #[test]
    fn swap_replaces_and_keeps_old() {
        let dir = tempfile::tempdir().unwrap();
        let current = dir.path().join(EXE_NAME);
        fs::write(&current, b"old").unwrap();
        fs::write(new_path(&current), b"new").unwrap();

        swap_executable(&current).expect("swap must succeed");

        assert_eq!(fs::read(&current).unwrap(), b"new");
        assert_eq!(fs::read(old_path(&current)).unwrap(), b"old");
        assert!(!new_path(&current).exists());
    }

    #[test]
    fn swap_rolls_back_when_new_missing() {
        let dir = tempfile::tempdir().unwrap();
        let current = dir.path().join(EXE_NAME);
        fs::write(&current, b"old").unwrap();

        let err = swap_executable(&current).expect_err("swap without .new must fail");
        assert!(!err.is_empty());
        assert_eq!(fs::read(&current).unwrap(), b"old");
        assert!(!old_path(&current).exists());
    }

    #[test]
    fn rollback_restores_old() {
        let dir = tempfile::tempdir().unwrap();
        let current = dir.path().join(EXE_NAME);
        fs::write(&current, b"old").unwrap();
        fs::write(new_path(&current), b"new").unwrap();

        swap_executable(&current).unwrap();
        assert_eq!(fs::read(&current).unwrap(), b"new");

        rollback_swap(&current).expect("rollback must restore old executable");
        assert_eq!(fs::read(&current).unwrap(), b"old");
        assert!(!old_path(&current).exists());
    }

    #[test]
    fn cleanup_removes_leftovers() {
        let dir = tempfile::tempdir().unwrap();
        let current = dir.path().join(EXE_NAME);
        fs::write(&current, b"cur").unwrap();
        fs::write(old_path(&current), b"old").unwrap();
        fs::write(new_path(&current), b"new").unwrap();

        cleanup_stale(&current);

        assert!(current.exists());
        assert!(!old_path(&current).exists());
        assert!(!new_path(&current).exists());
    }

    #[test]
    fn cleanup_is_noop_without_leftovers() {
        let dir = tempfile::tempdir().unwrap();
        let current = dir.path().join(EXE_NAME);
        fs::write(&current, b"cur").unwrap();

        cleanup_stale(&current);
        cleanup_stale_with_retry(&current, 3, Duration::from_millis(1));

        assert_eq!(fs::read(&current).unwrap(), b"cur");
    }

    #[test]
    fn portable_marker_untouched() {
        let dir = tempfile::tempdir().unwrap();
        let current = dir.path().join(EXE_NAME);
        let marker = dir.path().join("GoForBuddy.portable");
        fs::write(&current, b"old").unwrap();
        fs::write(&marker, b"keep-me").unwrap();

        let zip_path = dir.path().join("release.zip");
        write_zip(
            &zip_path,
            &[
                (EXE_NAME, b"new"),
                ("GoForBuddy.portable", b"overwrite-attempt"),
            ],
        );

        extract_exe_from_zip(&zip_path, &new_path(&current)).unwrap();
        swap_executable(&current).unwrap();
        cleanup_stale(&current);

        assert_eq!(fs::read(&current).unwrap(), b"new");
        assert_eq!(fs::read(&marker).unwrap(), b"keep-me");
    }

    #[test]
    fn check_writable_ok_for_tempdir() {
        let dir = tempfile::tempdir().unwrap();
        assert!(check_writable(dir.path()).is_ok());
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[cfg(unix)]
    #[test]
    fn check_writable_fails_for_readonly_dir() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let ro_dir = dir.path().join("readonly");
        fs::create_dir(&ro_dir).unwrap();
        fs::set_permissions(&ro_dir, fs::Permissions::from_mode(0o555)).unwrap();

        let result = check_writable(&ro_dir);

        // Restore write bit before tempdir drops so cleanup succeeds.
        let _ = fs::set_permissions(&ro_dir, fs::Permissions::from_mode(0o755));

        assert_eq!(
            result,
            Err("程序所在目录不可写，请手动下载新版本".to_string())
        );
    }

    #[test]
    fn parse_after_update_cases() {
        let s = |items: &[&str]| items.iter().map(|v| (*v).to_string()).collect::<Vec<_>>();
        assert_eq!(
            parse_after_update(&s(&["--after-update", "1234"])),
            Some(1234)
        );
        assert_eq!(parse_after_update(&s(&["--after-update"])), None);
        assert_eq!(parse_after_update(&s(&["--after-update", "abc"])), None);
        assert_eq!(parse_after_update(&s(&["--after-update", "0"])), None);
        assert_eq!(
            parse_after_update(&s(&["--after-update", "1234", "extra"])),
            None
        );
        assert_eq!(parse_after_update(&s(&["--version"])), None);
        assert_eq!(parse_after_update(&[]), None);
    }
}

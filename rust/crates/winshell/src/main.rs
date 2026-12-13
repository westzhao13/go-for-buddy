//! Go for Buddy — lightweight native Win32 tray shell & headless CLI.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod cli;
mod client;
#[cfg(windows)]
mod dialog;
#[cfg(windows)]
mod dpi;
mod log_sink;
mod platform;
#[cfg(windows)]
mod theme;
#[cfg(windows)]
mod tray;
mod updater;
mod worker;

use std::{env, process, time::Duration};

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    let env_map = if let Some(old_pid) = updater::parse_after_update(&args) {
        let _ = updater::wait_for_pid_exit(old_pid, Duration::from_secs(15));
        platform::collect_environment()
    } else if let Some(first) = args.first() {
        let env_map = platform::collect_environment();
        let code = cli::run_cli(first, &env_map);
        process::exit(code);
    } else {
        platform::collect_environment()
    };

    #[cfg(windows)]
    {
        let code = gui::run_gui(&env_map);
        process::exit(code);
    }

    #[cfg(not(windows))]
    {
        let _ = env_map;
        eprintln!("GoForBuddy GUI tray shell is only available on Windows. Use CLI flags such as --version or --serve.");
        process::exit(2);
    }
}

#[cfg(windows)]
mod gui {
    use std::{
        cell::RefCell,
        collections::BTreeMap,
        ffi::c_void,
        rc::Rc,
        sync::{mpsc as std_mpsc, Arc},
        time::Duration,
    };

    use windows::{
        core::PCWSTR,
        Win32::{
            Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM},
            System::LibraryLoader::GetModuleHandleW,
            UI::{
                Shell::{NINF_KEY, NIN_SELECT},
                WindowsAndMessaging::{
                    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW,
                    GetWindowLongPtrW, IsDialogMessageW, MessageBoxW, PostMessageW,
                    PostQuitMessage, RegisterClassExW, RegisterWindowMessageW, SetWindowLongPtrW,
                    TranslateMessage, GWLP_USERDATA, IDYES, MB_ICONERROR, MB_ICONINFORMATION,
                    MB_ICONWARNING, MB_OK, MB_YESNO, MESSAGEBOX_RESULT, MSG, WM_APP, WM_CLOSE,
                    WM_CONTEXTMENU, WM_DESTROY, WM_NCCREATE, WM_NCDESTROY, WNDCLASSEXW, WS_EX_LEFT,
                    WS_OVERLAPPED,
                },
            },
        },
    };

    use crate::{
        app::{
            wait_for_worker_shutdown, AppSnapshot, DrainOutcome, HostLoopState, HostUiUpdate,
            ModalDialog, ModalKind, UiCmd, WorkerEvent,
        },
        dialog,
        log_sink::LogSink,
        platform::{self, SingleInstanceGuard, HOST_WINDOW_CLASS},
        tray::{MenuCommand, TrayController, WM_TRAYICON},
        updater,
        worker::WorkerHandle,
    };

    const WM_APP_WORKER_EVENT: u32 = WM_APP + 2;
    const NIN_KEYSELECT_MSG: u32 = NIN_SELECT | NINF_KEY;

    struct HostState {
        hinstance: HINSTANCE,
        hwnd: HWND,
        taskbar_created_msg: u32,
        activate_msg: u32,
        snapshot: AppSnapshot,
        tray: TrayController,
        dialog_hwnd: Rc<RefCell<Option<HWND>>>,
        event_rx: std_mpsc::Receiver<WorkerEvent>,
        worker: WorkerHandle,
        loop_state: HostLoopState,
    }

    impl HostState {
        fn open_config_dialog(&mut self) {
            let dialog_slot = Rc::clone(&self.dialog_hwnd);
            let mut existing = self.dialog_hwnd.borrow_mut();
            let was_open = existing.is_some();

            dialog::open_or_focus(
                &mut existing,
                self.hinstance,
                self.hwnd,
                self.tray.app_icon(),
                self.snapshot.port,
                Box::new(self.worker.cmd_sender_fn()),
                Box::new(move || {
                    *dialog_slot.borrow_mut() = None;
                }),
            );
            drop(existing);
            if !was_open {
                self.worker.send(UiCmd::LoadApiKey);
            }
        }

        fn close_config_dialog(&self) {
            // Release the `RefCell` borrow before `DestroyWindow` triggers `on_closed`.
            let mut existing = self.dialog_hwnd.borrow_mut().take();
            dialog::close_if_open(&mut existing);
        }

        fn handle_worker_events(&mut self) -> DrainOutcome {
            let hwnd = self.hwnd;
            let snapshot = &mut self.snapshot;
            let tray = &mut self.tray;
            let dialog_hwnd = &self.dialog_hwnd;
            self.loop_state
                .drain_worker_events(&self.event_rx, |update| match update {
                    HostUiUpdate::Snapshot(snap) => {
                        *snapshot = *snap;
                        tray.update(hwnd, snapshot);
                    }
                    HostUiUpdate::ApiKeyLoaded(res) => {
                        let dlg = *dialog_hwnd.borrow();
                        match res {
                            Ok(key) => dialog::update_api_key(dlg, Ok(&key)),
                            Err(err) => dialog::update_api_key(dlg, Err(&err)),
                        }
                    }
                    HostUiUpdate::DialogStatus { ok, message, busy } => {
                        let dlg = *dialog_hwnd.borrow();
                        dialog::update_status(dlg, ok, &message, busy);
                    }
                })
        }

        /// Dispatches a tray menu command. Returns `true` when the caller should
        /// initiate shutdown after releasing `&mut HostState`.
        fn handle_menu_command(&mut self, cmd: MenuCommand) -> bool {
            match cmd {
                MenuCommand::StartProxy => self.worker.send(UiCmd::StartProxy),
                MenuCommand::StopProxy => self.worker.send(UiCmd::StopProxy),
                MenuCommand::ProbeModels => self.worker.send(UiCmd::ProbeModels),
                MenuCommand::WriteWorkBuddy => self.worker.send(UiCmd::WriteWorkBuddy),
                MenuCommand::RestoreWorkBuddy => self.worker.send(UiCmd::RestoreWorkBuddy),
                MenuCommand::ToggleAutoWrite => self.worker.send(UiCmd::ToggleAutoWrite),
                MenuCommand::OpenConfig => self.open_config_dialog(),
                MenuCommand::SelectOpenCodeGo => {}
                MenuCommand::ToggleStartup => self.worker.send(UiCmd::ToggleStartup),
                MenuCommand::OpenModelsFile => self.worker.send(UiCmd::OpenModelsFile),
                MenuCommand::OpenLogDir => self.worker.send(UiCmd::OpenLogDir),
                MenuCommand::CheckUpdate => self.worker.send(UiCmd::CheckUpdate { manual: true }),
                MenuCommand::Quit => return true,
            }
            false
        }

        /// Stops the config dialog, worker, and tray icon without calling
        /// `DestroyWindow` while `&mut HostState` is borrowed. Returns `true`
        /// when the caller should destroy the host window after releasing the borrow.
        fn prepare_quit(&mut self) -> bool {
            let Some(worker_already_done) = self.loop_state.begin_quit() else {
                return false;
            };
            self.close_config_dialog();

            let clean = if worker_already_done {
                true
            } else {
                self.worker.send(UiCmd::Shutdown);
                // Wait at most 2 seconds for proxy abort + worker exit, then exit promptly.
                wait_for_worker_shutdown(&self.event_rx, Duration::from_secs(2))
            };

            self.tray.remove(self.hwnd);
            self.worker.finish(clean);
            true
        }
    }

    pub fn run_gui(env_map: &BTreeMap<String, String>) -> i32 {
        let _guard = match SingleInstanceGuard::acquire() {
            Ok(Some(guard)) => guard,
            Ok(None) => {
                platform::post_activate_existing();
                return 0;
            }
            Err(error) => {
                let _ = show_message_box(HWND::default(), "启动失败", &error, MB_OK | MB_ICONERROR);
                return 1;
            }
        };

        if let Ok(current_exe) = std::env::current_exe() {
            let _ = std::thread::Builder::new()
                .name("gfb-update-cleanup".to_string())
                .spawn(move || {
                    updater::cleanup_stale_with_retry(&current_exe, 5, Duration::from_millis(200));
                });
        }

        let paths = match platform::resolve_paths(env_map) {
            Ok(paths) => paths,
            Err(error) => {
                let _ = show_message_box(
                    HWND::default(),
                    "路径初始化失败",
                    &error.to_string(),
                    MB_OK | MB_ICONERROR,
                );
                return 1;
            }
        };
        let port = platform::configured_port(env_map);

        let mut log_sink = LogSink::spawn(paths.log_dir.join("goforbuddy.log"), Vec::new());
        let log_handle = log_sink.handle();

        let hinstance: HINSTANCE =
            unsafe { GetModuleHandleW(None).map(Into::into).unwrap_or_default() };

        let class_name = platform::wide_null(HOST_WINDOW_CLASS);
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(host_wnd_proc),
            hInstance: hinstance,
            lpszClassName: PCWSTR(class_name.as_ptr()),
            ..Default::default()
        };
        unsafe {
            RegisterClassExW(&wc);
        }

        let title = platform::wide_null("Go for Buddy");
        let hwnd = match unsafe {
            CreateWindowExW(
                WS_EX_LEFT,
                PCWSTR(class_name.as_ptr()),
                PCWSTR(title.as_ptr()),
                WS_OVERLAPPED,
                0,
                0,
                0,
                0,
                None,
                None,
                Some(hinstance),
                None,
            )
        } {
            Ok(hwnd) => hwnd,
            Err(error) => {
                let _ = show_message_box(
                    HWND::default(),
                    "创建宿主窗口失败",
                    &error.to_string(),
                    MB_OK | MB_ICONERROR,
                );
                return 1;
            }
        };

        let (event_tx, event_rx) = std_mpsc::channel();
        let hwnd_raw = hwnd.0 as usize;
        let wake_ui: Arc<dyn Fn() + Send + Sync> = Arc::new(move || unsafe {
            let target = HWND(hwnd_raw as *mut c_void);
            let _ = PostMessageW(Some(target), WM_APP_WORKER_EVENT, WPARAM(0), LPARAM(0));
        });

        // Keep UI thread free of registry/disk reads; worker sends real flags on first snapshot.
        let snapshot = AppSnapshot::initial(port, true, false);
        let mut tray = TrayController::new(hinstance);
        tray.add(hwnd, &snapshot);

        let worker =
            WorkerHandle::spawn(paths, port, env_map.clone(), log_handle, event_tx, wake_ui);

        let taskbar_name = platform::wide_null("TaskbarCreated");
        let taskbar_created_msg = unsafe { RegisterWindowMessageW(PCWSTR(taskbar_name.as_ptr())) };
        let activate_msg = platform::activate_message_id();
        let dialog_hwnd = Rc::new(RefCell::new(None));

        let host_state = Box::new(HostState {
            hinstance,
            hwnd,
            taskbar_created_msg,
            activate_msg,
            snapshot,
            tray,
            dialog_hwnd: Rc::clone(&dialog_hwnd),
            event_rx,
            worker,
            loop_state: HostLoopState::new(),
        });
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, Box::into_raw(host_state) as isize);
        }

        // Standard Win32 message pump with `IsDialogMessageW` for Tab/Enter/Esc.
        let mut msg = MSG::default();
        loop {
            let res = unsafe { GetMessageW(&mut msg, None, 0, 0) };
            if res.0 <= 0 {
                break;
            }
            let dlg = *dialog_hwnd.borrow();
            if let Some(dlg_hwnd) = dlg {
                if unsafe { IsDialogMessageW(dlg_hwnd, &msg).as_bool() } {
                    continue;
                }
            }
            unsafe {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }

        log_sink.shutdown();
        0
    }

    fn host_state_mut<'a>(hwnd: HWND) -> Option<&'a mut HostState> {
        let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut HostState };
        if ptr.is_null() {
            None
        } else {
            Some(unsafe { &mut *ptr })
        }
    }

    fn perform_quit(hwnd: HWND) {
        let should_destroy = host_state_mut(hwnd).is_some_and(HostState::prepare_quit);
        // `&mut HostState` borrow is released before `DestroyWindow` synchronously
        // dispatches `WM_DESTROY` and `WM_NCDESTROY` (which frees `HostState`).
        if should_destroy {
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
        }
    }

    fn show_modal_dialog(owner: HWND, modal: &ModalDialog) -> bool {
        let flags = match modal.kind {
            ModalKind::Info => MB_OK | MB_ICONINFORMATION,
            ModalKind::Warning => MB_OK | MB_ICONWARNING,
            ModalKind::Error => MB_OK | MB_ICONERROR,
            ModalKind::UpdateConfirm => MB_YESNO | MB_ICONINFORMATION,
        };
        let result = show_message_box(owner, &modal.title, &modal.message, flags);
        modal.kind == ModalKind::UpdateConfirm && result == IDYES
    }

    fn show_message_box(
        owner: HWND,
        title: &str,
        message: &str,
        flags: windows::Win32::UI::WindowsAndMessaging::MESSAGEBOX_STYLE,
    ) -> MESSAGEBOX_RESULT {
        let t = platform::wide_null(title);
        let m = platform::wide_null(message);
        unsafe { MessageBoxW(Some(owner), PCWSTR(m.as_ptr()), PCWSTR(t.as_ptr()), flags) }
    }

    unsafe extern "system" fn host_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if let Some(state) = host_state_mut(hwnd) {
            if state.taskbar_created_msg != 0 && msg == state.taskbar_created_msg {
                state.tray.recreate(hwnd, &state.snapshot);
                return LRESULT(0);
            }
            if state.activate_msg != 0 && msg == state.activate_msg {
                if state.loop_state.can_handle_tray_input() {
                    state.open_config_dialog();
                }
                return LRESULT(0);
            }
        }

        match msg {
            WM_NCCREATE => DefWindowProcW(hwnd, msg, wparam, lparam),
            WM_APP_WORKER_EVENT => {
                let outcome = host_state_mut(hwnd)
                    .map_or(DrainOutcome::Idle, HostState::handle_worker_events);
                // `&mut HostState` borrow is fully released before any blocking
                // modal call or posting `WM_CLOSE`.
                match outcome {
                    DrainOutcome::Idle => {}
                    DrainOutcome::ShowModal(modal) => {
                        let confirmed_update = show_modal_dialog(hwnd, &modal);
                        let is_update_confirm = modal.kind == ModalKind::UpdateConfirm;
                        let should_redrain = host_state_mut(hwnd).is_some_and(|state| {
                            let redrain = state.loop_state.finish_modal();
                            if is_update_confirm {
                                if confirmed_update {
                                    state.worker.send(UiCmd::InstallUpdate);
                                } else {
                                    state.worker.send(UiCmd::UpdatePromptDismissed);
                                }
                            }
                            redrain
                        });
                        if should_redrain {
                            let _ =
                                PostMessageW(Some(hwnd), WM_APP_WORKER_EVENT, WPARAM(0), LPARAM(0));
                        }
                    }
                    DrainOutcome::PostClose => {
                        let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
                    }
                }
                LRESULT(0)
            }
            WM_TRAYICON => {
                // NOTIFYICON_VERSION_4 semantics:
                // - LOWORD(lParam) is the notification event.
                // - wParam packs the anchor (x, y) coordinates.
                // - Handle ONLY WM_CONTEXTMENU for right-click (ignore WM_RBUTTONUP).
                let event = (lparam.0 & 0xFFFF) as u32;
                let x = (wparam.0 & 0xFFFF) as i16 as i32;
                let y = ((wparam.0 >> 16) & 0xFFFF) as i16 as i32;

                if event == WM_CONTEXTMENU {
                    let snapshot = host_state_mut(hwnd).and_then(|state| {
                        if !state.loop_state.begin_modal() {
                            return None;
                        }
                        // Align with macOS `menuWillOpen`: 30s-throttled usage refresh.
                        state.worker.send(UiCmd::RefreshUsage { force: false });
                        state.worker.send(UiCmd::RefreshStatus);
                        Some(state.snapshot.clone())
                    });

                    if let Some(snapshot) = snapshot {
                        // `&mut HostState` borrow is released across `TrackPopupMenuEx`.
                        let selected = TrayController::show_context_menu(hwnd, x, y, &snapshot);
                        let (should_quit, should_redrain) =
                            if let Some(state) = host_state_mut(hwnd) {
                                let redrain = state.loop_state.finish_modal();
                                if selected.is_some_and(|cmd| state.handle_menu_command(cmd)) {
                                    (true, false)
                                } else {
                                    (false, redrain)
                                }
                            } else {
                                (false, false)
                            };
                        if should_quit {
                            perform_quit(hwnd);
                        } else if should_redrain {
                            let _ =
                                PostMessageW(Some(hwnd), WM_APP_WORKER_EVENT, WPARAM(0), LPARAM(0));
                        }
                    }
                } else if event == NIN_SELECT || event == NIN_KEYSELECT_MSG {
                    if let Some(state) = host_state_mut(hwnd) {
                        if state.loop_state.can_handle_tray_input() {
                            state.open_config_dialog();
                        }
                    }
                }
                LRESULT(0)
            }
            WM_CLOSE => {
                perform_quit(hwnd);
                LRESULT(0)
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                LRESULT(0)
            }
            WM_NCDESTROY => {
                let ptr = SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0) as *mut HostState;
                if !ptr.is_null() {
                    let mut state = Box::from_raw(ptr);
                    state.tray.remove(hwnd);
                    state.worker.finish(false);
                    drop(state);
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }
}

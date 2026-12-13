#![cfg_attr(not(windows), allow(dead_code))]

//! Background `tokio::runtime::Builder::new_current_thread` worker owning:
//! - in-process HTTP proxy lifecycle (`abort` + bounded `await` shutdown),
//! - OpenCode Go usage polling (5-minute periodic + 30-second throttled menu refresh),
//! - concurrent probe/write/test-connection tasks that never block `UiCmd::Shutdown`,
//! - blocking registry/shell/credential operations inside `spawn_blocking`.

use std::{
    collections::BTreeMap,
    io::ErrorKind,
    net::SocketAddr,
    sync::{mpsc as std_mpsc, Arc},
    thread::{self, JoinHandle as ThreadJoinHandle},
    time::{Duration, Instant},
};

use chrono::Utc;
use goforbuddy_core::{
    config::ConfigStore,
    credentials::OPENCODE_GO_ACCOUNT,
    paths::ResolvedPaths,
    provider::{ProviderKind, ProviderProfile},
    settings::Settings,
    update::{CheckOutcome, Platform, UpdateError, UpdatePlan, Version},
    update_client::UpdateClient,
    usage::UsageSnapshot,
    usage_client::{UsageClient, UsageError},
    workbuddy::{auto_write_after_proxy_start, is_installed, require_installed, WorkBuddyConfig},
};
use goforbuddy_proxy::server::{serve, ProxyConfig, ServeError};
use tokio::{
    net::TcpListener,
    sync::mpsc as tokio_mpsc,
    task::{JoinHandle, JoinSet},
    time::{interval, interval_at, timeout, Instant as TokioInstant, MissedTickBehavior},
};
use url::Url;

use crate::{
    app::{
        AppSnapshot, ProxyState, UiCmd, UpdateStatus, WorkerEvent, APP_VERSION, PROXY_TIMEOUT_SECS,
    },
    client::{
        check_local_health, fetch_models_via_proxy, loopback_client, probe_active_provider,
        read_credential, write_credential,
    },
    log_sink::LogHandle,
    platform,
};

const USAGE_POLL_INTERVAL: Duration = Duration::from_secs(300);
const USAGE_THROTTLE: Duration = Duration::from_secs(30);
const SHUTDOWN_WAIT: Duration = Duration::from_secs(2);
pub const UPDATE_INITIAL_DELAY: Duration = Duration::from_secs(20);
pub const UPDATE_INTERVAL: Duration = Duration::from_secs(12 * 3600);

pub type WakeUi = Arc<dyn Fn() + Send + Sync>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ProbeMode {
    ProbeOnly,
    WriteManual,
    WriteAuto { update_dialog: bool },
}

enum InternalEvent {
    UsageFinished(Result<UsageSnapshot, UsageError>),
    ProbeFinished {
        mode: ProbeMode,
        result: Result<String, String>,
    },
    TestConnectionFinished(Result<usize, String>),
    ProxyExited(Result<(), ServeError>),
    UpdateChecked {
        manual: bool,
        result: Result<CheckOutcome, UpdateError>,
    },
}

/// External clients and environment-derived dependencies injected into the
/// background worker.
pub struct WorkerDeps {
    pub usage_client: UsageClient,
    pub update_client: UpdateClient,
}

impl WorkerDeps {
    pub fn from_env(env_map: &BTreeMap<String, String>) -> Self {
        let current = Version::parse(APP_VERSION).expect("APP_VERSION must be valid semver");
        Self {
            usage_client: UsageClient::new(),
            update_client: UpdateClient::from_env(env_map, current),
        }
    }
}

pub struct WorkerHandle {
    cmd_tx: tokio_mpsc::UnboundedSender<UiCmd>,
    thread: Option<ThreadJoinHandle<()>>,
}

impl WorkerHandle {
    pub fn spawn(
        paths: ResolvedPaths,
        port: u16,
        env_map: BTreeMap<String, String>,
        log: LogHandle,
        event_tx: std_mpsc::Sender<WorkerEvent>,
        wake_ui: WakeUi,
    ) -> Self {
        let (cmd_tx, cmd_rx) = tokio_mpsc::unbounded_channel();
        let thread = thread::Builder::new()
            .name("gfb-worker".to_string())
            .spawn(move || {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .expect("failed to build tokio current_thread runtime");
                let fut = run_worker(paths, port, env_map, log, cmd_rx, event_tx, wake_ui);
                runtime.block_on(fut);
            })
            .expect("failed to spawn worker thread");

        Self {
            cmd_tx,
            thread: Some(thread),
        }
    }

    pub fn send(&self, cmd: UiCmd) {
        let _ = self.cmd_tx.send(cmd);
    }

    pub fn cmd_sender_fn(&self) -> impl Fn(UiCmd) + 'static {
        let tx = self.cmd_tx.clone();
        move |cmd: UiCmd| {
            let _ = tx.send(cmd);
        }
    }

    /// Joins the worker thread only if it has already signaled completion;
    /// otherwise detaches so UI shutdown can never hang beyond the 2-second cap.
    pub fn finish(&mut self, clean_shutdown: bool) {
        let _ = self.cmd_tx.send(UiCmd::Shutdown);
        if let Some(thread) = self.thread.take() {
            if clean_shutdown {
                let _ = thread.join();
            }
        }
    }
}

/// Inserts or updates the preset OpenCode Go profile at index 0 while
/// preserving all previously saved custom providers (matching `docs/USAGE.md`).
pub fn upsert_preset_provider(existing: Vec<ProviderProfile>) -> Vec<ProviderProfile> {
    let preset = ProviderProfile::opencode_go();
    let mut updated = Vec::with_capacity(existing.len() + 1);
    updated.push(preset.clone());
    for profile in existing {
        if profile.id != preset.id {
            updated.push(profile);
        }
    }
    updated
}

struct WorkerState {
    paths: ResolvedPaths,
    port: u16,
    log: LogHandle,
    event_tx: std_mpsc::Sender<WorkerEvent>,
    wake_ui: WakeUi,
    internal_tx: tokio_mpsc::UnboundedSender<InternalEvent>,
    loopback: reqwest::Client,
    usage_client: UsageClient,
    update_client: UpdateClient,
    config_store: ConfigStore,
    settings: Settings,
    snapshot: AppSnapshot,
    proxy_task: Option<JoinHandle<()>>,
    bg_tasks: JoinSet<()>,
    last_usage_attempt: Option<Instant>,
    usage_in_flight: bool,
    probe_in_flight: bool,
    update_plan: Option<UpdatePlan>,
    update_in_flight: bool,
}

impl WorkerState {
    fn emit(&self, event: WorkerEvent) {
        let _ = self.event_tx.send(event);
        (self.wake_ui)();
    }

    fn emit_snapshot(&self) {
        self.emit(WorkerEvent::Snapshot(Box::new(self.snapshot.clone())));
    }

    fn providers_and_active(&self) -> Result<(Vec<ProviderProfile>, ProviderProfile), String> {
        let providers = self
            .config_store
            .load()
            .map_err(|error| error.to_string())?;
        let active = self
            .config_store
            .active()
            .map_err(|error| error.to_string())?;
        Ok((providers, active))
    }

    fn workbuddy_config(&self, providers: Vec<ProviderProfile>) -> WorkBuddyConfig {
        WorkBuddyConfig::new(self.paths.workbuddy_models_path.clone(), providers)
    }

    fn refresh_workbuddy_flags(&mut self) {
        let candidates = platform::workbuddy_install_candidates(&self.paths.workbuddy_models_path);
        self.snapshot.workbuddy_installed = is_installed(&candidates);
        if let Ok((providers, active)) = self.providers_and_active() {
            self.snapshot.active_provider_id = active.id.clone();
            self.snapshot.active_provider_name = active.name.clone();
            self.snapshot.has_managed_entries =
                self.workbuddy_config(providers).has_managed_entries();
        }
        self.snapshot.startup_enabled = platform::is_startup_enabled();
    }

    async fn refresh_status(&mut self) {
        self.refresh_workbuddy_flags();
        self.snapshot.last_check = Some(Utc::now());

        if let Err(error) = self.providers_and_active() {
            self.snapshot.proxy_state = ProxyState::ConfigError { message: error };
            self.emit_snapshot();
            return;
        }

        match check_local_health(&self.loopback, self.port).await {
            Ok(_) => {
                self.snapshot.proxy_state = ProxyState::Running { port: self.port };
            }
            Err(detail) => {
                if self.snapshot.workbuddy_installed {
                    self.snapshot.proxy_state = ProxyState::Stopped { detail };
                } else {
                    self.snapshot.proxy_state = ProxyState::WorkBuddyNotInstalled;
                }
            }
        }
        self.emit_snapshot();
    }

    async fn start_proxy(&mut self, notify_missing_workbuddy: bool) -> Result<(), String> {
        let candidates = platform::workbuddy_install_candidates(&self.paths.workbuddy_models_path);
        if let Err(error) = require_installed(&candidates) {
            self.snapshot.workbuddy_installed = false;
            self.snapshot.proxy_state = ProxyState::WorkBuddyNotInstalled;
            self.snapshot.last_check = Some(Utc::now());
            self.log.write(&format!("启动代理被拒绝：{error}"));
            self.emit_snapshot();
            if notify_missing_workbuddy {
                self.emit(WorkerEvent::WorkBuddyMissingAlert);
            }
            return Err(error.to_string());
        }

        if self.proxy_task.as_ref().is_some_and(|h| !h.is_finished())
            && check_local_health(&self.loopback, self.port).await.is_ok()
        {
            self.snapshot.proxy_state = ProxyState::Running { port: self.port };
            self.emit_snapshot();
            return Ok(());
        }

        let (_, profile) = self.providers_and_active()?;
        let api_key = read_credential(profile.id.clone())
            .await?
            .unwrap_or_default()
            .trim()
            .to_string();
        if api_key.is_empty() {
            let msg = "未配置 OpenCode Go API Key，请先打开「配置 API…」".to_string();
            self.snapshot.proxy_state = ProxyState::Stopped {
                detail: "未配置 API Key".to_string(),
            };
            self.snapshot.last_notice = Some(msg.clone());
            self.log.write(&format!("启动代理跳过：{msg}"));
            self.emit_snapshot();
            return Err(msg);
        }

        self.log.update_secrets(vec![api_key.clone()]);

        let upstream_base = Url::parse(&profile.upstream_base_url)
            .map_err(|error| format!("上游地址无效：{error}"))?;
        let config = ProxyConfig::new(
            self.port,
            upstream_base,
            profile.user_agent.clone(),
            profile.inject_session_header,
            Duration::from_secs(PROXY_TIMEOUT_SECS),
            api_key,
        )
        .with_log(self.log.proxy_hook());

        let address = SocketAddr::from(([127, 0, 0, 1], self.port));
        let listener = TcpListener::bind(address).await.map_err(|error| {
            let serve_error = if error.kind() == ErrorKind::AddrInUse {
                ServeError::PortInUse { port: self.port }
            } else {
                ServeError::Io(error)
            };
            let msg = serve_error.to_string();
            self.log.write(&format!("代理启动失败：{msg}"));
            self.snapshot.proxy_state = ProxyState::Stopped {
                detail: msg.clone(),
            };
            self.snapshot.last_notice = Some(msg.clone());
            self.emit_snapshot();
            msg
        })?;

        let internal_tx = self.internal_tx.clone();
        let handle = tokio::spawn(async move {
            let result = serve(listener, config).await;
            let _ = internal_tx.send(InternalEvent::ProxyExited(result));
        });
        self.proxy_task = Some(handle);
        self.snapshot.proxy_state = ProxyState::Running { port: self.port };
        self.snapshot.last_check = Some(Utc::now());
        self.snapshot.last_notice = None;
        self.log
            .write(&format!("代理已启动：http://127.0.0.1:{}/v1", self.port));
        self.emit_snapshot();
        Ok(())
    }

    async fn stop_proxy(&mut self) {
        if let Some(handle) = self.proxy_task.take() {
            handle.abort();
            let _ = timeout(SHUTDOWN_WAIT, handle).await;
            self.log.write("代理已停止");
        }
        self.snapshot.proxy_state = ProxyState::Stopped {
            detail: "已停止".to_string(),
        };
        self.snapshot.last_check = Some(Utc::now());
        self.emit_snapshot();
    }

    fn spawn_auto_write_if_needed(&mut self, update_dialog: bool) {
        if !self.settings.auto_write_work_buddy_config() {
            if update_dialog {
                self.emit(WorkerEvent::DialogStatus {
                    ok: true,
                    message: "✓ 已保存并重启代理".to_string(),
                    busy: false,
                });
            }
            return;
        }
        let candidates = platform::workbuddy_install_candidates(&self.paths.workbuddy_models_path);
        if !is_installed(&candidates) {
            if update_dialog {
                self.emit(WorkerEvent::DialogStatus {
                    ok: true,
                    message: "✓ 已保存并重启代理".to_string(),
                    busy: false,
                });
            }
            return;
        }
        self.spawn_probe(ProbeMode::WriteAuto { update_dialog });
    }

    fn spawn_probe(&mut self, mode: ProbeMode) {
        if self.probe_in_flight {
            if matches!(mode, ProbeMode::ProbeOnly | ProbeMode::WriteManual) {
                self.emit(WorkerEvent::Notice {
                    title: "模型任务".to_string(),
                    message: "已有模型任务正在执行，请稍候".to_string(),
                    is_error: false,
                });
            }
            return;
        }

        let label = match mode {
            ProbeMode::ProbeOnly => "正在拉取并测试模型…",
            ProbeMode::WriteManual => "正在探活并写入 WorkBuddy…",
            ProbeMode::WriteAuto { .. } => "自动探活并写入 WorkBuddy…",
        };
        self.probe_in_flight = true;
        self.snapshot.busy_label = Some(label.to_string());
        self.emit_snapshot();

        let client = self.loopback.clone();
        let paths = ResolvedPaths {
            config_dir: self.paths.config_dir.clone(),
            log_dir: self.paths.log_dir.clone(),
            workbuddy_models_path: self.paths.workbuddy_models_path.clone(),
        };
        let port = self.port;
        let settings = self.settings.clone();
        let internal_tx = self.internal_tx.clone();

        self.bg_tasks.spawn(async move {
            let force_refresh = !matches!(mode, ProbeMode::WriteAuto { .. });
            let result = match probe_active_provider(&client, &paths, port, force_refresh).await {
                Ok(outcome) => match mode {
                    ProbeMode::ProbeOnly => Ok(format!(
                        "模型探测完成：{}/{} 个对话模型可用",
                        outcome.available.len(),
                        outcome.total_chat
                    )),
                    ProbeMode::WriteManual => {
                        let wb = WorkBuddyConfig::new(
                            paths.workbuddy_models_path.clone(),
                            outcome.providers,
                        );
                        wb.write(&outcome.available, &outcome.profile, port)
                            .map(|report| {
                                format!(
                                    "已写入 {} 个模型到 WorkBuddy（保留 {} 个原有条目）",
                                    report.written, report.preserved
                                )
                            })
                            .map_err(|error| error.to_string())
                    }
                    ProbeMode::WriteAuto { .. } => {
                        let wb = WorkBuddyConfig::new(
                            paths.workbuddy_models_path.clone(),
                            outcome.providers,
                        );
                        match auto_write_after_proxy_start(
                            &settings,
                            &wb,
                            &outcome.available,
                            &outcome.profile,
                            port,
                        ) {
                            Ok(Some(report)) => Ok(format!(
                                "已写入 {} 个模型到 WorkBuddy（保留 {} 个原有条目）",
                                report.written, report.preserved
                            )),
                            Ok(None) => Ok("自动写入已关闭，跳过写入".to_string()),
                            Err(error) => Err(error.to_string()),
                        }
                    }
                },
                Err(error) => Err(error),
            };
            let _ = internal_tx.send(InternalEvent::ProbeFinished { mode, result });
        });
    }

    fn handle_probe_finished(&mut self, mode: ProbeMode, result: Result<String, String>) {
        self.probe_in_flight = false;
        self.snapshot.busy_label = None;
        self.refresh_workbuddy_flags();

        match &result {
            Ok(msg) => {
                self.snapshot.last_notice = Some(msg.clone());
                self.log.write(msg);
            }
            Err(error) => {
                self.snapshot.last_notice = Some(error.clone());
                self.log.write(&format!("模型任务失败：{error}"));
            }
        }
        self.emit_snapshot();

        match mode {
            ProbeMode::ProbeOnly => match result {
                Ok(msg) => self.emit(WorkerEvent::Notice {
                    title: "模型探测".to_string(),
                    message: msg,
                    is_error: false,
                }),
                Err(error) => self.emit(WorkerEvent::Notice {
                    title: "模型探测失败".to_string(),
                    message: error,
                    is_error: true,
                }),
            },
            ProbeMode::WriteManual => match result {
                Ok(msg) => self.emit(WorkerEvent::Notice {
                    title: "写入 WorkBuddy 配置".to_string(),
                    message: msg,
                    is_error: false,
                }),
                Err(error) => self.emit(WorkerEvent::Notice {
                    title: "写入 WorkBuddy 失败".to_string(),
                    message: error,
                    is_error: true,
                }),
            },
            ProbeMode::WriteAuto { update_dialog } => {
                if update_dialog {
                    let message = match result {
                        Ok(summary) => format!("✓ 已保存并重启代理；{summary}"),
                        Err(error) => format!("✓ 已保存并重启代理（自动写入未完成：{error}）"),
                    };
                    self.emit(WorkerEvent::DialogStatus {
                        ok: true,
                        message,
                        busy: false,
                    });
                }
            }
        }
    }

    async fn restore_workbuddy(&mut self) -> Result<String, String> {
        let (providers, _) = self.providers_and_active()?;
        let wb = self.workbuddy_config(providers);
        let removed = wb.restore().map_err(|error| error.to_string())?;
        self.refresh_workbuddy_flags();
        let msg = format!("已从 WorkBuddy 移除 {removed} 个 Go 模型条目");
        self.snapshot.last_notice = Some(msg.clone());
        self.log.write(&msg);
        self.emit_snapshot();
        Ok(msg)
    }

    async fn spawn_usage_refresh(&mut self, force: bool) {
        if self.usage_in_flight {
            return;
        }
        if !force {
            if let Some(last) = self.last_usage_attempt {
                if last.elapsed() < USAGE_THROTTLE {
                    return;
                }
            }
        }

        let Ok((_, profile)) = self.providers_and_active() else {
            return;
        };
        if profile.kind != ProviderKind::Preset || profile.id != OPENCODE_GO_ACCOUNT {
            return;
        }

        let key = match read_credential(profile.id.clone()).await {
            Ok(Some(key)) if !key.trim().is_empty() => key,
            _ => {
                self.snapshot.usage = None;
                self.snapshot.usage_error = Some("未配置 OpenCode Go API Key".to_string());
                self.emit_snapshot();
                return;
            }
        };

        self.usage_in_flight = true;
        self.last_usage_attempt = Some(Instant::now());
        let usage_client = self.usage_client.clone();
        let internal_tx = self.internal_tx.clone();
        self.bg_tasks.spawn(async move {
            let result = usage_client.fetch(&key).await;
            let _ = internal_tx.send(InternalEvent::UsageFinished(result));
        });
    }

    async fn handle_save_api_key(&mut self, key: String, test_after: bool) {
        let trimmed = key.trim().to_string();
        self.emit(WorkerEvent::DialogStatus {
            ok: true,
            message: "正在保存凭据…".to_string(),
            busy: true,
        });

        let existing = match self.config_store.load() {
            Ok(list) => list,
            Err(error) => {
                self.emit(WorkerEvent::DialogStatus {
                    ok: false,
                    message: format!("✕ 读取供应商配置失败：{error}"),
                    busy: false,
                });
                return;
            }
        };
        let providers = upsert_preset_provider(existing);
        let preset_id = ProviderProfile::opencode_go().id;
        if let Err(error) = self.config_store.save(&providers) {
            self.emit(WorkerEvent::DialogStatus {
                ok: false,
                message: format!("✕ 保存供应商配置失败：{error}"),
                busy: false,
            });
            return;
        }
        let _ = self.config_store.set_active(&preset_id);

        if let Err(error) = write_credential(preset_id, trimmed.clone()).await {
            self.emit(WorkerEvent::DialogStatus {
                ok: false,
                message: format!("✕ 保存凭据失败：{error}"),
                busy: false,
            });
            return;
        }

        self.log.update_secrets(if trimmed.is_empty() {
            Vec::new()
        } else {
            vec![trimmed.clone()]
        });

        self.stop_proxy().await;

        if trimmed.is_empty() {
            self.snapshot.usage = None;
            self.emit_snapshot();
            self.emit(WorkerEvent::DialogStatus {
                ok: true,
                message: "已清除 API Key 并停止代理".to_string(),
                busy: false,
            });
            return;
        }

        if let Err(error) = self.start_proxy(false).await {
            self.emit(WorkerEvent::DialogStatus {
                ok: false,
                message: format!("✕ 已保存 Key，但代理启动失败：{error}"),
                busy: false,
            });
            return;
        }

        if test_after {
            self.emit(WorkerEvent::DialogStatus {
                ok: true,
                message: "正在通过本地代理测试连接…".to_string(),
                busy: true,
            });
            let client = self.loopback.clone();
            let port = self.port;
            let internal_tx = self.internal_tx.clone();
            self.bg_tasks.spawn(async move {
                let res = fetch_models_via_proxy(&client, port)
                    .await
                    .map(|models| models.len());
                let _ = internal_tx.send(InternalEvent::TestConnectionFinished(res));
            });
            self.spawn_usage_refresh(true).await;
            return;
        }

        self.spawn_auto_write_if_needed(true);
        self.spawn_usage_refresh(true).await;
    }

    async fn handle_open_models_file(&self) {
        let path = self.paths.workbuddy_models_path.clone();
        let res = tokio::task::spawn_blocking(move || {
            let target = if path.exists() {
                path
            } else if let Some(parent) = path.parent() {
                let _ = std::fs::create_dir_all(parent);
                parent.to_path_buf()
            } else {
                path
            };
            platform::open_path_in_shell(&target)
        })
        .await;

        if let Ok(Err(err)) = res {
            self.emit(WorkerEvent::Notice {
                title: "无法打开模型配置".to_string(),
                message: err,
                is_error: true,
            });
        }
    }

    async fn handle_open_log_dir(&self) {
        let dir = self.paths.log_dir.clone();
        let res = tokio::task::spawn_blocking(move || {
            let _ = std::fs::create_dir_all(&dir);
            platform::open_path_in_shell(&dir)
        })
        .await;

        if let Ok(Err(err)) = res {
            self.emit(WorkerEvent::Notice {
                title: "无法打开日志目录".to_string(),
                message: err,
                is_error: true,
            });
        }
    }

    fn spawn_update_check(&mut self, manual: bool) {
        if self.update_in_flight {
            return;
        }
        if manual && matches!(self.snapshot.update, UpdateStatus::Available { .. }) {
            if let Some(plan) = self.update_plan.as_ref() {
                self.emit(WorkerEvent::Notice {
                    title: "检查更新".to_string(),
                    message: format!(
                        "发现新版本 v{}（{}）",
                        plan.release.version, plan.asset.name
                    ),
                    is_error: false,
                });
                return;
            }
        }

        self.update_in_flight = true;
        self.snapshot.update = UpdateStatus::Checking;
        self.emit_snapshot();

        let client = self.update_client.clone();
        let internal_tx = self.internal_tx.clone();
        self.bg_tasks.spawn(async move {
            let result = client.check(&Platform::WindowsX64).await;
            let _ = internal_tx.send(InternalEvent::UpdateChecked { manual, result });
        });
    }

    fn handle_update_checked(&mut self, manual: bool, result: Result<CheckOutcome, UpdateError>) {
        self.update_in_flight = false;
        match result {
            Ok(CheckOutcome::Available(plan)) => {
                let version = plan.release.version.to_string();
                let asset_name = plan.asset.name.clone();
                self.update_plan = Some(*plan);
                self.snapshot.update = UpdateStatus::Available {
                    version: version.clone(),
                };
                self.log.write(&format!("发现新版本：v{version}"));
                self.emit_snapshot();
                if manual {
                    self.emit(WorkerEvent::Notice {
                        title: "检查更新".to_string(),
                        message: format!("发现新版本 v{version}（{asset_name}）"),
                        is_error: false,
                    });
                }
            }
            Ok(CheckOutcome::UpToDate { .. }) => {
                self.update_plan = None;
                self.snapshot.update = UpdateStatus::Idle;
                self.emit_snapshot();
                if manual {
                    self.emit(WorkerEvent::Notice {
                        title: "检查更新".to_string(),
                        message: format!("已是最新版本（v{APP_VERSION}）"),
                        is_error: false,
                    });
                }
            }
            Err(error) => {
                self.update_plan = None;
                self.snapshot.update = UpdateStatus::Idle;
                self.log.write(&format!("检查更新失败：{error}"));
                self.emit_snapshot();
                if manual {
                    self.emit(WorkerEvent::Notice {
                        title: "检查更新失败".to_string(),
                        message: error.to_string(),
                        is_error: true,
                    });
                }
            }
        }
    }

    async fn shutdown(&mut self) {
        self.bg_tasks.abort_all();
        self.stop_proxy().await;
        self.emit(WorkerEvent::ShutdownComplete);
    }
}

async fn run_worker(
    paths: ResolvedPaths,
    port: u16,
    env_map: BTreeMap<String, String>,
    log: LogHandle,
    mut cmd_rx: tokio_mpsc::UnboundedReceiver<UiCmd>,
    event_tx: std_mpsc::Sender<WorkerEvent>,
    wake_ui: WakeUi,
) {
    let deps = WorkerDeps::from_env(&env_map);
    let settings = Settings::load(paths.settings_path()).unwrap_or_default();
    let config_store = ConfigStore::new(paths.config_dir.clone(), port);
    let startup_enabled = platform::is_startup_enabled();
    let snapshot = AppSnapshot::initial(
        port,
        settings.auto_write_work_buddy_config(),
        startup_enabled,
    );
    let (internal_tx, mut internal_rx) = tokio_mpsc::unbounded_channel();

    let mut state = WorkerState {
        paths,
        port,
        log,
        event_tx,
        wake_ui,
        internal_tx,
        loopback: loopback_client(),
        usage_client: deps.usage_client,
        update_client: deps.update_client,
        config_store,
        settings,
        snapshot,
        proxy_task: None,
        bg_tasks: JoinSet::new(),
        last_usage_attempt: None,
        usage_in_flight: false,
        probe_in_flight: false,
        update_plan: None,
        update_in_flight: false,
    };

    state.log.write(&format!("Go for Buddy 启动 {APP_VERSION}"));
    state.refresh_status().await;

    if state.start_proxy(false).await.is_ok() {
        state.spawn_auto_write_if_needed(false);
    }
    state.spawn_usage_refresh(true).await;

    let mut usage_tick = interval(USAGE_POLL_INTERVAL);
    usage_tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
    usage_tick.tick().await;

    let mut update_tick = interval_at(TokioInstant::now() + UPDATE_INITIAL_DELAY, UPDATE_INTERVAL);
    update_tick.set_missed_tick_behavior(MissedTickBehavior::Delay);

    loop {
        tokio::select! {
            cmd = cmd_rx.recv() => {
                let Some(cmd) = cmd else { break; };
                match cmd {
                    UiCmd::StartProxy => {
                        if state.start_proxy(true).await.is_ok() {
                            state.spawn_auto_write_if_needed(false);
                        }
                    }
                    UiCmd::StopProxy => {
                        state.stop_proxy().await;
                    }
                    UiCmd::RefreshUsage { force } => {
                        state.spawn_usage_refresh(force).await;
                    }
                    UiCmd::RefreshStatus => {
                        state.refresh_status().await;
                    }
                    UiCmd::ProbeModels => {
                        state.spawn_probe(ProbeMode::ProbeOnly);
                    }
                    UiCmd::WriteWorkBuddy => {
                        state.spawn_probe(ProbeMode::WriteManual);
                    }
                    UiCmd::RestoreWorkBuddy => {
                        match state.restore_workbuddy().await {
                            Ok(msg) => state.emit(WorkerEvent::Notice {
                                title: "还原 WorkBuddy 配置".to_string(),
                                message: msg,
                                is_error: false,
                            }),
                            Err(error) => state.emit(WorkerEvent::Notice {
                                title: "还原失败".to_string(),
                                message: error,
                                is_error: true,
                            }),
                        }
                    }
                    UiCmd::ToggleAutoWrite => {
                        let path = state.paths.settings_path();
                        match state.settings.toggle_auto_write_work_buddy_config(&path) {
                            Ok(()) => {
                                state.snapshot.auto_write_enabled =
                                    state.settings.auto_write_work_buddy_config();
                                state.log.write(&format!(
                                    "启动后自动写入：{}",
                                    if state.snapshot.auto_write_enabled { "开启" } else { "关闭" }
                                ));
                                state.emit_snapshot();
                            }
                            Err(error) => {
                                state.log.write(&format!("保存设置失败：{error}"));
                                state.emit(WorkerEvent::Notice {
                                    title: "设置保存失败".to_string(),
                                    message: error.to_string(),
                                    is_error: true,
                                });
                            }
                        }
                    }
                    UiCmd::ToggleStartup => {
                        let target = !platform::is_startup_enabled();
                        match platform::set_startup_enabled(target) {
                            Ok(()) => {
                                state.snapshot.startup_enabled = target;
                                state.log.write(&format!(
                                    "开机自启：{}",
                                    if target { "开启" } else { "关闭" }
                                ));
                                state.emit_snapshot();
                            }
                            Err(error) => {
                                state.log.write(&format!("切换开机自启失败：{error}"));
                                state.emit(WorkerEvent::Notice {
                                    title: "开机自启设置失败".to_string(),
                                    message: error,
                                    is_error: true,
                                });
                            }
                        }
                    }
                    UiCmd::OpenModelsFile => {
                        state.handle_open_models_file().await;
                    }
                    UiCmd::OpenLogDir => {
                        state.handle_open_log_dir().await;
                    }
                    UiCmd::LoadApiKey => {
                        let result = read_credential(OPENCODE_GO_ACCOUNT.to_string())
                            .await
                            .map(|opt| opt.unwrap_or_default());
                        state.emit(WorkerEvent::ApiKeyLoaded(result));
                    }
                    UiCmd::SaveApiKey { key, test_after } => {
                        state.handle_save_api_key(key, test_after).await;
                    }
                    UiCmd::CheckUpdate { manual } => {
                        state.spawn_update_check(manual);
                    }
                    UiCmd::Shutdown => {
                        state.shutdown().await;
                        break;
                    }
                }
            }
            Some(internal) = internal_rx.recv() => {
                match internal {
                    InternalEvent::UsageFinished(res) => {
                        state.usage_in_flight = false;
                        match res {
                            Ok(snapshot) => {
                                state.snapshot.usage = Some(snapshot);
                                state.snapshot.usage_error = None;
                            }
                            Err(error) => {
                                state.snapshot.usage_error = Some(error.to_string());
                                state.log.write(&format!("用量刷新失败：{error}"));
                            }
                        }
                        state.emit_snapshot();
                    }
                    InternalEvent::ProbeFinished { mode, result } => {
                        state.handle_probe_finished(mode, result);
                    }
                    InternalEvent::TestConnectionFinished(res) => {
                        match res {
                            Ok(count) => state.emit(WorkerEvent::DialogStatus {
                                ok: true,
                                message: format!("✓ 连接成功：{count} 个模型"),
                                busy: false,
                            }),
                            Err(error) => state.emit(WorkerEvent::DialogStatus {
                                ok: false,
                                message: format!("✕ 连接失败：{error}"),
                                busy: false,
                            }),
                        }
                    }
                    InternalEvent::ProxyExited(res) => {
                        state.proxy_task = None;
                        let detail = match res {
                            Ok(()) => "已退出".to_string(),
                            Err(error) => {
                                state.log.write(&format!("代理异常退出：{error}"));
                                error.to_string()
                            }
                        };
                        state.snapshot.proxy_state = ProxyState::Stopped { detail };
                        state.snapshot.last_check = Some(Utc::now());
                        state.emit_snapshot();
                    }
                    InternalEvent::UpdateChecked { manual, result } => {
                        state.handle_update_checked(manual, result);
                    }
                }
            }
            Some(_) = state.bg_tasks.join_next(), if !state.bg_tasks.is_empty() => {}
            _ = usage_tick.tick() => {
                state.spawn_usage_refresh(true).await;
            }
            _ = update_tick.tick() => {
                state.spawn_update_check(false);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upsert_preset_provider_preserves_existing_custom_providers() {
        let custom = ProviderProfile {
            id: "custom-1".to_string(),
            kind: ProviderKind::Custom,
            name: "My Custom".to_string(),
            vendor: "My Custom".to_string(),
            upstream_base_url: "https://api.example.com/v1".to_string(),
            inject_session_header: false,
            user_agent: "GoForBuddy/0.3.1".to_string(),
            client_api_key: "bridge".to_string(),
            custom_models: None,
        };

        let result = upsert_preset_provider(vec![custom.clone(), ProviderProfile::opencode_go()]);
        assert_eq!(result.len(), 2);
        assert_eq!(result[0].id, "opencode-go");
        assert_eq!(result[1], custom);
    }

    #[test]
    fn worker_deps_can_be_constructed_from_environment_map() {
        let mut env_map = BTreeMap::new();
        env_map.insert(
            "GOFORBUDDY_UPDATE_API".to_string(),
            "http://127.0.0.1:18080/releases/latest".to_string(),
        );
        let deps = WorkerDeps::from_env(&env_map);
        let _client = deps.update_client;
        assert_eq!(UPDATE_INITIAL_DELAY, Duration::from_secs(20));
        assert_eq!(UPDATE_INTERVAL, Duration::from_secs(12 * 3600));
    }

    #[tokio::test]
    async fn update_check_state_transitions_and_single_flight() {
        let dir = tempfile::tempdir().unwrap();
        let paths = ResolvedPaths {
            config_dir: dir.path().join("config"),
            log_dir: dir.path().join("logs"),
            workbuddy_models_path: dir.path().join("workbuddy/models.json"),
        };
        let mut log_sink =
            crate::log_sink::LogSink::spawn(paths.log_dir.join("test.log"), Vec::new());
        let log = log_sink.handle();
        let (event_tx, event_rx) = std_mpsc::channel();
        let (internal_tx, _internal_rx) = tokio_mpsc::unbounded_channel();
        let wake_ui: WakeUi = Arc::new(|| {});

        let mut env_map = BTreeMap::new();
        env_map.insert(
            "GOFORBUDDY_UPDATE_API".to_string(),
            "http://example.com/blocked".to_string(),
        );
        let deps = WorkerDeps::from_env(&env_map);

        let mut state = WorkerState {
            config_store: ConfigStore::new(paths.config_dir.clone(), 8787),
            paths,
            port: 8787,
            log,
            event_tx,
            wake_ui,
            internal_tx,
            loopback: loopback_client(),
            usage_client: deps.usage_client,
            update_client: deps.update_client,
            settings: Settings::default(),
            snapshot: AppSnapshot::initial(8787, true, false),
            proxy_task: None,
            bg_tasks: JoinSet::new(),
            last_usage_attempt: None,
            usage_in_flight: false,
            probe_in_flight: false,
            update_plan: None,
            update_in_flight: false,
        };

        let sample_plan = goforbuddy_core::update::UpdatePlan {
            release: goforbuddy_core::update::ReleaseInfo {
                tag: "v0.5.0".to_string(),
                version: goforbuddy_core::update::Version::parse("0.5.0").unwrap(),
                notes: "bug fixes".to_string(),
                html_url: "https://github.com/westzhao13/go-for-buddy/releases/tag/v0.5.0"
                    .to_string(),
                assets: vec![],
            },
            asset: goforbuddy_core::update::ReleaseAsset {
                name: "GoForBuddy-0.5.0-windows-x64-portable.zip".to_string(),
                download_url: "https://github.com/a.zip".to_string(),
                size: 100,
            },
            checksums: goforbuddy_core::update::ReleaseAsset {
                name: "SHA256SUMS.txt".to_string(),
                download_url: "https://github.com/SHA256SUMS.txt".to_string(),
                size: 64,
            },
        };

        // 1. Automatic check finds an available update: updates snapshot silently (no Notice).
        state.update_in_flight = true;
        state.handle_update_checked(
            false,
            Ok(goforbuddy_core::update::CheckOutcome::Available(Box::new(
                sample_plan.clone(),
            ))),
        );
        assert!(!state.update_in_flight);
        assert_eq!(
            state.snapshot.update,
            crate::app::UpdateStatus::Available {
                version: "0.5.0".to_string()
            }
        );
        let events: Vec<_> = event_rx.try_iter().collect();
        assert!(events
            .iter()
            .all(|e| !matches!(e, WorkerEvent::Notice { .. })));

        // 2. Manual click when already Available emits Notice without re-fetching.
        state.spawn_update_check(true);
        assert!(!state.update_in_flight);
        assert!(state.bg_tasks.is_empty());
        let events: Vec<_> = event_rx.try_iter().collect();
        assert!(events.iter().any(|e| matches!(
            e,
            WorkerEvent::Notice { message, is_error: false, .. } if message.contains("v0.5.0")
        )));

        // 3. Single-flight: while update_in_flight is true, spawn_update_check does nothing.
        state.update_in_flight = true;
        state.spawn_update_check(true);
        assert!(state.bg_tasks.is_empty());

        // 4. UpToDate manual emits exact Notice and resets to Idle.
        state.handle_update_checked(
            true,
            Ok(goforbuddy_core::update::CheckOutcome::UpToDate {
                latest: goforbuddy_core::update::Version::parse(APP_VERSION).unwrap(),
            }),
        );
        assert_eq!(state.snapshot.update, crate::app::UpdateStatus::Idle);
        let events: Vec<_> = event_rx.try_iter().collect();
        let expected_msg = format!("已是最新版本（v{APP_VERSION}）");
        assert!(events.iter().any(|e| matches!(
            e,
            WorkerEvent::Notice { message, is_error: false, .. } if message == &expected_msg
        )));

        // 5. Automatic error logs silently without Notice; manual error emits error Notice.
        state.update_in_flight = true;
        state.handle_update_checked(
            false,
            Err(goforbuddy_core::update::UpdateError::RateLimited),
        );
        assert_eq!(state.snapshot.update, crate::app::UpdateStatus::Idle);
        let events: Vec<_> = event_rx.try_iter().collect();
        assert!(events
            .iter()
            .all(|e| !matches!(e, WorkerEvent::Notice { .. })));

        state.update_in_flight = true;
        state.handle_update_checked(true, Err(goforbuddy_core::update::UpdateError::RateLimited));
        let events: Vec<_> = event_rx.try_iter().collect();
        assert!(events.iter().any(|e| matches!(
            e,
            WorkerEvent::Notice { message, is_error: true, .. } if message == "GitHub 接口限流，请稍后再试"
        )));

        log_sink.shutdown();
    }
}

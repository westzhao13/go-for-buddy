//! Headless CLI subcommands (`--version`, `--status`, `--health`, `--models`,
//! `--probe`, `--write-workbuddy`, `--serve`).
//!
//! Runs on a `current_thread` tokio runtime without initializing any Win32 GUI.

use std::{collections::BTreeMap, time::Duration};

use goforbuddy_core::{config::ConfigStore, paths::ResolvedPaths, workbuddy::WorkBuddyConfig};
use goforbuddy_proxy::server::{bind_and_serve, ProxyConfig};
use url::Url;

use crate::{
    app::{APP_VERSION, PROXY_TIMEOUT_SECS},
    client::{
        check_local_health, fetch_models_via_proxy, loopback_client, probe_active_provider,
        read_credential,
    },
    log_sink::LogSink,
    platform,
};

pub fn run_cli(command: &str, env_map: &BTreeMap<String, String>) -> i32 {
    platform::attach_parent_console_if_needed();

    if command == "--version" {
        println!("Go for Buddy {APP_VERSION}");
        return 0;
    }

    let paths = match platform::resolve_paths(env_map) {
        Ok(paths) => paths,
        Err(error) => {
            eprintln!("路径解析失败：{error}");
            return 1;
        }
    };
    let port = platform::configured_port(env_map);

    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(error) => {
            eprintln!("初始化运行时失败：{error}");
            return 1;
        }
    };

    runtime.block_on(async move {
        match command {
            "--health" => cmd_health(port).await,
            "--status" => cmd_status(port).await,
            "--models" => cmd_models(port).await,
            "--probe" => cmd_probe(&paths, port, false).await,
            "--write-workbuddy" => cmd_probe(&paths, port, true).await,
            "--serve" => cmd_serve(&paths, port).await,
            other => {
                eprintln!("未知参数：{other}");
                eprintln!("支持的参数：--version | --status | --health | --models | --probe | --write-workbuddy | --serve");
                2
            }
        }
    })
}

async fn cmd_health(port: u16) -> i32 {
    let client = loopback_client();
    match check_local_health(&client, port).await {
        Ok(detail) => {
            println!("UP {detail}");
            0
        }
        Err(detail) => {
            println!("DOWN {detail}");
            1
        }
    }
}

async fn cmd_status(port: u16) -> i32 {
    let client = loopback_client();
    match check_local_health(&client, port).await {
        Ok(_) => {
            println!("运行中 · 127.0.0.1:{port}");
            0
        }
        Err(detail) => {
            println!("未运行（{detail}）");
            0
        }
    }
}

async fn cmd_models(port: u16) -> i32 {
    let client = loopback_client();
    match fetch_models_via_proxy(&client, port).await {
        Ok(models) => {
            println!("共 {} 个模型：", models.len());
            for model in models {
                let kind = model.r#type.as_deref().unwrap_or("unknown");
                println!(
                    "- {}\t{}\ttype={}\tvision={}\ttools={}",
                    model.id, model.name, kind, model.vision, model.tools
                );
            }
            0
        }
        Err(error) => {
            eprintln!("获取模型列表失败：{error}");
            1
        }
    }
}

async fn cmd_probe(paths: &ResolvedPaths, port: u16, write: bool) -> i32 {
    let client = loopback_client();
    let outcome = match probe_active_provider(&client, paths, port, true).await {
        Ok(outcome) => outcome,
        Err(error) => {
            eprintln!("探活失败：{error}");
            return 1;
        }
    };

    for (model_id, result) in &outcome.results {
        if result.available {
            println!("✓ {model_id}\t{:.2}s", result.latency.unwrap_or_default());
        } else {
            let reason = result.reason.as_deref().unwrap_or("不可用");
            println!("✕ {model_id}\t{reason}");
        }
    }
    println!(
        "可用对话模型：{}/{}",
        outcome.available.len(),
        outcome.total_chat
    );

    if !write {
        return 0;
    }

    let wb = WorkBuddyConfig::new(paths.workbuddy_models_path.clone(), outcome.providers);
    match wb.write(&outcome.available, &outcome.profile, port) {
        Ok(report) => {
            println!(
                "已写入 {} 个模型到 {}（保留 {} 个原有条目）",
                report.written,
                report.path.display(),
                report.preserved
            );
            0
        }
        Err(error) => {
            eprintln!("写入 WorkBuddy 失败：{error}");
            1
        }
    }
}

async fn cmd_serve(paths: &ResolvedPaths, port: u16) -> i32 {
    let store = ConfigStore::new(paths.config_dir.clone(), port);
    let profile = match store.active() {
        Ok(active) => active,
        Err(error) => {
            eprintln!("配置错误：{error}");
            return 1;
        }
    };
    let api_key = match read_credential(profile.id.clone()).await {
        Ok(Some(key)) if !key.trim().is_empty() => key,
        Ok(_) => {
            eprintln!("未配置 OpenCode Go API Key");
            return 1;
        }
        Err(error) => {
            eprintln!("读取 API Key 失败：{error}");
            return 1;
        }
    };
    let upstream_base = match Url::parse(&profile.upstream_base_url) {
        Ok(url) => url,
        Err(error) => {
            eprintln!("上游地址无效：{error}");
            return 1;
        }
    };

    let mut log_sink = LogSink::spawn(paths.log_dir.join("goforbuddy.log"), vec![api_key.clone()]);
    let log_handle = log_sink.handle();
    let config = ProxyConfig::new(
        port,
        upstream_base,
        profile.user_agent,
        profile.inject_session_header,
        Duration::from_secs(PROXY_TIMEOUT_SECS),
        api_key,
    )
    .with_log(log_handle.proxy_hook());

    println!("Go for Buddy 代理已启动：http://127.0.0.1:{port}/v1");
    let exit_code = tokio::select! {
        result = bind_and_serve(config) => {
            match result {
                Ok(()) => 0,
                Err(error) => {
                    eprintln!("代理启动失败：{error}");
                    1
                }
            }
        }
        _ = tokio::signal::ctrl_c() => {
            println!("正在停止代理…");
            0
        }
    };
    log_sink.shutdown();
    exit_code
}

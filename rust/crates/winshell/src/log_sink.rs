#![cfg_attr(not(windows), allow(dead_code))]

//! Single-writer bounded log sink wrapping `goforbuddy_core::logging::LogFile`.
//!
//! `LogFile` is intentionally unsynchronized and performs blocking filesystem
//! I/O. The proxy's `with_log` hook runs on an async worker and must never
//! block, so all producers enqueue lines into a bounded `sync_channel` drained
//! by one dedicated OS thread. When the queue is full, new lines are dropped
//! and counted rather than stalling the proxy or UI thread.

use std::{
    path::PathBuf,
    sync::{
        atomic::{AtomicU64, Ordering},
        mpsc::{self, SyncSender, TrySendError},
        Arc,
    },
    thread::{self, JoinHandle},
};

use chrono::Local;
use goforbuddy_core::{logging::LogFile, redact::Redactor};

const LOG_CHANNEL_CAPACITY: usize = 512;

enum LogMsg {
    Line(String),
    UpdateSecrets(Vec<String>),
    #[cfg(test)]
    Flush(mpsc::Sender<()>),
    Shutdown,
}

#[derive(Clone)]
pub struct LogHandle {
    tx: SyncSender<LogMsg>,
    dropped: Arc<AtomicU64>,
}

impl LogHandle {
    pub fn write(&self, message: &str) {
        let stamp = Local::now().format("%Y-%m-%d %H:%M:%S");
        let line = format!("[{stamp}] {message}");
        self.enqueue(LogMsg::Line(line));
    }

    pub fn update_secrets(&self, secrets: Vec<String>) {
        // Best-effort non-blocking update; if the queue is full we still prefer
        // not blocking the caller, though updates are rare.
        let _ = self.tx.try_send(LogMsg::UpdateSecrets(secrets));
    }

    pub fn proxy_hook(&self) -> Arc<dyn Fn(&str) + Send + Sync> {
        let handle = self.clone();
        Arc::new(move |line: &str| {
            handle.write(&format!("[proxy] {line}"));
        })
    }

    #[cfg(test)]
    pub fn dropped_count(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }

    #[cfg(test)]
    pub fn flush(&self) {
        let (done_tx, done_rx) = mpsc::channel();
        if self.tx.send(LogMsg::Flush(done_tx)).is_ok() {
            let _ = done_rx.recv();
        }
    }

    fn enqueue(&self, msg: LogMsg) {
        match self.tx.try_send(msg) {
            Ok(()) => {}
            Err(TrySendError::Full(_)) => {
                self.dropped.fetch_add(1, Ordering::Relaxed);
            }
            Err(TrySendError::Disconnected(_)) => {}
        }
    }
}

pub struct LogSink {
    handle: LogHandle,
    thread: Option<JoinHandle<()>>,
}

impl LogSink {
    pub fn spawn(path: PathBuf, initial_secrets: Vec<String>) -> Self {
        let (tx, rx) = mpsc::sync_channel::<LogMsg>(LOG_CHANNEL_CAPACITY);
        let dropped = Arc::new(AtomicU64::new(0));
        let dropped_worker = Arc::clone(&dropped);

        let thread = thread::Builder::new()
            .name("gfb-logger".to_string())
            .spawn(move || {
                let mut log_file = LogFile::new(path.clone(), Redactor::new(initial_secrets));
                let mut reported_dropped: u64 = 0;

                while let Ok(msg) = rx.recv() {
                    let current_dropped = dropped_worker.load(Ordering::Relaxed);
                    if current_dropped > reported_dropped {
                        let delta = current_dropped - reported_dropped;
                        reported_dropped = current_dropped;
                        let stamp = Local::now().format("%Y-%m-%d %H:%M:%S");
                        let _ = log_file.write_line(&format!(
                            "[{stamp}] [logger] dropped {delta} log line(s) due to full queue"
                        ));
                    }

                    match msg {
                        LogMsg::Line(line) => {
                            let _ = log_file.write_line(&line);
                        }
                        LogMsg::UpdateSecrets(secrets) => {
                            log_file = LogFile::new(path.clone(), Redactor::new(secrets));
                        }
                        #[cfg(test)]
                        LogMsg::Flush(done) => {
                            let _ = done.send(());
                        }
                        LogMsg::Shutdown => break,
                    }
                }
            })
            .expect("failed to spawn logger thread");

        Self {
            handle: LogHandle { tx, dropped },
            thread: Some(thread),
        }
    }

    pub fn handle(&self) -> LogHandle {
        self.handle.clone()
    }

    pub fn shutdown(&mut self) {
        let _ = self.handle.tx.try_send(LogMsg::Shutdown);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for LogSink {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    #[test]
    fn writes_and_redacts_lines_via_single_writer_thread() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("goforbuddy.log");
        let mut sink = LogSink::spawn(path.clone(), vec!["secret-token-123456".to_string()]);
        let handle = sink.handle();

        handle.write("starting with key=secret-token-123456");
        handle.proxy_hook()("request method=GET path=/health status=200");
        handle.flush();
        sink.shutdown();

        let content = fs::read_to_string(&path).unwrap();
        assert!(!content.contains("secret-token-123456"));
        assert!(content.contains("<redacted>"));
        assert!(content.contains("[proxy] request method=GET path=/health status=200"));
        assert_eq!(handle.dropped_count(), 0);
    }
}

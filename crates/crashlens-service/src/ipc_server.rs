//! Named-pipe request handling (Phase 9).
//!
//! One client at a time; each connection carries one request and one
//! response (`crashlens_ipc::serve_one`). Read-only requests are open to
//! interactive users; privileged requests (pause, configuration, analysis)
//! need an elevated administrator caller, checked per request from the
//! caller's token. See `docs/SECURITY.md`.

use crate::detect;
use crashlens_core::config::Config;
use crashlens_core::time::UtcMillis;
use crashlens_ipc::{ErrorCode, LatestMetrics, Performance, Request, Response, ServiceStatus, PIPE_NAME};
use crashlens_platform_windows::eventlog::{wait_any, Wake};
use crashlens_platform_windows::pipe::{Accepted, PipeConnection, PipeServer};
use crashlens_platform_windows::service::StopSignal;
use crashlens_storage::{Database, WriterHandle};
use std::cell::RefCell;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// File name of the configuration written by `ApplyConfig`, in the data
/// directory. Read at the next service start.
pub const CONFIG_FILE_NAME: &str = "config.toml";

/// State shared between the scheduler and the pipe server.
pub struct Shared {
    pub latest: Mutex<LatestMetrics>,
    pub performance: Mutex<Performance>,
    pub paused: AtomicBool,
    pub started: Instant,
    pub schema_version: i64,
    pub data_dir: PathBuf,
    pub pre_incident_minutes: u32,
    pub post_incident_minutes: u32,
}

impl Shared {
    pub fn new(schema_version: i64, data_dir: PathBuf, config: &Config) -> Self {
        Self {
            latest: Mutex::new(LatestMetrics::default()),
            performance: Mutex::new(Performance::default()),
            paused: AtomicBool::new(false),
            started: Instant::now(),
            schema_version,
            data_dir,
            pre_incident_minutes: config.analysis.pre_incident_minutes,
            post_incident_minutes: config.analysis.post_incident_minutes,
        }
    }

    pub fn is_paused(&self) -> bool {
        self.paused.load(Ordering::Relaxed)
    }
}

fn error(code: ErrorCode, message: impl Into<String>) -> Response {
    Response::Error { code, message: message.into() }
}

/// Validates the TOML and writes it to the data directory (temporary file,
/// then rename). It takes effect when the service next starts.
pub fn save_config(data_dir: &std::path::Path, toml: &str) -> Result<(), String> {
    Config::from_toml_str(toml).map_err(|e| format!("configuration rejected: {e}"))?;
    let target = data_dir.join(CONFIG_FILE_NAME);
    let tmp = data_dir.join(format!("{CONFIG_FILE_NAME}.tmp"));
    std::fs::write(&tmp, toml).map_err(|e| format!("cannot write configuration: {e}"))?;
    std::fs::rename(&tmp, &target).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("cannot replace configuration: {e}")
    })
}

/// Answers one request.
pub fn handle(shared: &Shared, writer: &WriterHandle, request: Request) -> Response {
    match request {
        Request::GetStatus => Response::Status(ServiceStatus {
            app_version: crashlens_core::VERSION.to_owned(),
            schema_version: shared.schema_version,
            monitoring_paused: shared.is_paused(),
            service_uptime_s: shared.started.elapsed().as_secs(),
        }),
        Request::GetLatestMetrics => match shared.latest.lock() {
            Ok(m) => Response::Metrics(m.clone()),
            Err(_) => error(ErrorCode::Internal, "metrics state unavailable"),
        },
        Request::GetPerformance => match shared.performance.lock() {
            Ok(p) => Response::Performance(p.clone()),
            Err(_) => error(ErrorCode::Internal, "performance state unavailable"),
        },
        Request::SetMonitoringPaused { paused } => {
            shared.paused.store(paused, Ordering::Relaxed);
            tracing::info!(paused, "monitoring pause changed by an administrator");
            Response::Ack
        }
        Request::ApplyConfig { toml } => match save_config(&shared.data_dir, &toml) {
            Ok(()) => {
                tracing::info!("new configuration saved; it applies at the next service start");
                Response::Ack
            }
            Err(e) => error(ErrorCode::BadRequest, e),
        },
        Request::RequestAnalysis { incident_id } => {
            let (pre, post) = (shared.pre_incident_minutes, shared.post_incident_minutes);
            let queued = writer.run_job(Box::new(move |db: &mut Database| {
                match detect::analyze_incident(db.connection_mut(), incident_id, pre, post, UtcMillis::now()) {
                    Ok(true) => tracing::info!(incident_id, "incident analyzed on request"),
                    Ok(false) => tracing::warn!(incident_id, "requested incident does not exist"),
                    Err(e) => tracing::warn!(incident_id, error = %e, "requested analysis failed"),
                }
            }));
            if queued {
                Response::Ack
            } else {
                error(ErrorCode::Internal, "the service is busy; try again")
            }
        }
    }
}

/// Lets `serve_one` read and write the connection while the authorization
/// check (which needs the same connection) runs in between.
struct ConnStream<'a>(&'a RefCell<PipeConnection>);

impl Read for ConnStream<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.0.borrow_mut().read(buf)
    }
}

impl Write for ConnStream<'_> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.borrow_mut().write(buf)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.0.borrow_mut().flush()
    }
}

/// Serves the pipe until `stop` is set.
pub fn run(shared: Arc<Shared>, writer: WriterHandle, stop: Arc<StopSignal>) {
    let mut server = PipeServer::new(PIPE_NAME);
    loop {
        match server.accept(stop.event()) {
            Ok(Accepted::Stopped) => break,
            Ok(Accepted::Client(mut conn)) => {
                conn.set_timeout(Duration::from_secs(5));
                let cell = RefCell::new(conn);
                let mut stream = ConnStream(&cell);
                // The token check runs after the request was read (a pipe
                // client can only be impersonated once it has written).
                let result = crashlens_ipc::serve_one(
                    &mut stream,
                    || cell.borrow().client_is_admin(),
                    |req| handle(&shared, &writer, req),
                );
                if let Err(e) = result {
                    tracing::debug!(error = %e, "pipe client request failed");
                }
            }
            Err(e) => {
                tracing::warn!(error = %e, "pipe server error; retrying in 5 s");
                if let Ok(Wake::Signaled(0)) = wait_any(&[stop.event()], Some(Duration::from_secs(5))) {
                    break;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn apply_config_validates_before_writing() {
        let dir = tempfile::tempdir().unwrap();
        assert!(save_config(dir.path(), "[sampling]\ncpu_secs = 0\nunknown = 1\n").is_err());
        assert!(!dir.path().join(CONFIG_FILE_NAME).exists());
        save_config(dir.path(), "[events]\nbackfill_days = 7\n").unwrap();
        let loaded = Config::load(&dir.path().join(CONFIG_FILE_NAME)).unwrap();
        assert_eq!(loaded.events.backfill_days, 7);
    }
}

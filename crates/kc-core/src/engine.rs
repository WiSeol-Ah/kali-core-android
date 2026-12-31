//! Job engine: admission, bounded concurrency, timeouts, cancellation.
//!
//! Author: WeSeol-Ah

pub mod config;
pub mod event;

use std::collections::{BTreeMap, HashMap};
use std::ffi::OsString;
use std::sync::{Arc, Mutex};

use kc_compat::sandbox::SandboxMode;
use kc_db::{Db, DbError, JobStatus, NewJob, RunOutcome};
use kc_tools::spawn::{self, SpawnRequest};
use kc_tools::{ArgError, ArgPart, Registry};
use tokio::sync::{broadcast, mpsc, Semaphore};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use tracing::{error, info, instrument, warn};

pub use config::EngineConfig;
pub use event::Event;

const EVENT_BUFFER: usize = 1024;

#[derive(Debug, thiserror::Error)]
pub enum CoreError {
    #[error("unknown tool `{0}`")]
    UnknownTool(String),
    #[error("invalid arguments: {0}")]
    Args(#[from] ArgError),
    #[error("database error: {0}")]
    Db(#[from] DbError),
    #[error("queue is full")]
    QueueFull,
    #[error("tool `{0}` needs root and the host is not rooted")]
    NeedsRoot(String),
    #[error("engine is shutting down")]
    Shutdown,
    #[error("job `{0}` not found")]
    NotFound(String),
}

struct Inner {
    db: Db,
    registry: Registry,
    config: EngineConfig,
    queue: Mutex<Option<mpsc::Sender<String>>>,
    permits: Arc<Semaphore>,
    events: broadcast::Sender<Event>,
    cancels: Mutex<HashMap<String, CancellationToken>>,
    tasks: Mutex<Vec<JoinHandle<()>>>,
    closing: Mutex<bool>,
}

#[derive(Clone)]
pub struct Engine {
    inner: Arc<Inner>,
}

impl Engine {
    /// Starts the dispatcher and returns a handle. Workers are spawned on demand
    /// up to `max_concurrency`.
    pub fn start(db: Db, registry: Registry, config: EngineConfig) -> Result<Self, CoreError> {
        let config = config.sanitized();
        let (tx, rx) = mpsc::channel(config.queue_capacity);
        let (events, _) = broadcast::channel(EVENT_BUFFER);

        let inner = Arc::new(Inner {
            db,
            registry,
            permits: Arc::new(Semaphore::new(config.max_concurrency)),
            config,
            queue: Mutex::new(Some(tx)),
            events,
            cancels: Mutex::new(HashMap::new()),
            tasks: Mutex::new(Vec::new()),
            closing: Mutex::new(false),
        });

        let dispatcher = tokio::spawn(dispatch(Arc::clone(&inner), rx));
        inner.tasks.lock().expect("tasks lock").push(dispatcher);
        Ok(Self { inner })
    }

    pub fn events(&self) -> broadcast::Receiver<Event> {
        self.inner.events.subscribe()
    }

    pub async fn submit(
        &self,
        tool: &str,
        params: BTreeMap<String, String>,
        timeout_secs: Option<u64>,
    ) -> Result<String, CoreError> {
        if *self.inner.closing.lock().expect("closing") {
            return Err(CoreError::Shutdown);
        }

        let spec = self
            .inner
            .registry
            .find(tool)
            .ok_or_else(|| CoreError::UnknownTool(tool.into()))?;
        if spec.needs_root && !self.inner.config.host_root {
            return Err(CoreError::NeedsRoot(tool.into()));
        }

        let prepend: Vec<ArgPart> =
            if spec.needs_raw_socket && !self.inner.config.sandbox.allows_raw_sockets() {
                spec.unprivileged_args.clone()
            } else {
                Vec::new()
            };

        let argv = kc_tools::build(spec, &params, &prepend)?;
        let argv_text: Vec<String> = argv
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        let timeout = self.inner.config.timeout(timeout_secs).as_secs();

        let sandbox_label = match self.inner.config.sandbox {
            SandboxMode::TermuxProot => "termux-proot",
            SandboxMode::RootedChroot => "rooted-chroot",
            SandboxMode::QemuGuest => "qemu-guest",
            SandboxMode::Unknown => "unknown",
        };

        let id = self
            .inner
            .db
            .create_job(&NewJob {
                tool: tool.into(),
                argv: argv_text,
                sandbox: sandbox_label.to_string(),
                timeout_secs: timeout,
            })
            .await?;

        let token = CancellationToken::new();
        self.inner
            .cancels
            .lock()
            .expect("cancels")
            .insert(id.clone(), token);

        let sender = self.inner.queue.lock().expect("queue").clone();
        let Some(sender) = sender else {
            self.inner.cancels.lock().expect("cancels").remove(&id);
            return Err(CoreError::Shutdown);
        };

        match sender.try_send(id.clone()) {
            Ok(()) => {
                let _ = self.inner.events.send(Event::Queued { job: id.clone() });
                info!(job = %id, tool, "job queued");
                Ok(id)
            }
            Err(mpsc::error::TrySendError::Full(_)) => {
                self.inner.cancels.lock().expect("cancels").remove(&id);
                self.inner.db.reject_job(&id, "queue full").await?;
                let _ = self.inner.events.send(Event::Rejected {
                    job: id.clone(),
                    reason: "queue full".into(),
                });
                warn!(job = %id, tool, "job rejected, queue full");
                Err(CoreError::QueueFull)
            }
            Err(mpsc::error::TrySendError::Closed(_)) => {
                self.inner.cancels.lock().expect("cancels").remove(&id);
                Err(CoreError::Shutdown)
            }
        }
    }

    /// Cancels a queued or running job. Returns false when nothing was queued/running.
    pub fn cancel(&self, id: &str) -> bool {
        match self.inner.cancels.lock().expect("cancels").get(id) {
            Some(token) => {
                token.cancel();
                true
            }
            None => false,
        }
    }

    pub fn running(&self) -> Vec<String> {
        self.inner
            .cancels
            .lock()
            .expect("cancels")
            .keys()
            .cloned()
            .collect()
    }

    /// Stops admission, cancels everything in flight and waits for workers.
    pub async fn shutdown(self) {
        *self.inner.closing.lock().expect("closing") = true;
        self.inner.queue.lock().expect("queue").take();

        for token in self.inner.cancels.lock().expect("cancels").values() {
            token.cancel();
        }

        let tasks = std::mem::take(&mut *self.inner.tasks.lock().expect("tasks"));
        for task in tasks {
            let _ = task.await;
        }
        info!("engine stopped");
    }
}

async fn dispatch(inner: Arc<Inner>, mut rx: mpsc::Receiver<String>) {
    while let Some(id) = rx.recv().await {
        let Ok(permit) = Arc::clone(&inner.permits).acquire_owned().await else {
            break;
        };
        let worker = tokio::spawn(run_job(Arc::clone(&inner), id, permit));
        inner.tasks.lock().expect("tasks").push(worker);
    }
}

#[instrument(skip_all, fields(job = %id))]
async fn run_job(inner: Arc<Inner>, id: String, _permit: tokio::sync::OwnedSemaphorePermit) {
    let token = inner
        .cancels
        .lock()
        .expect("cancels")
        .get(&id)
        .cloned()
        .unwrap_or_default();

    let job = match inner.db.get_job(&id).await {
        Ok(job) => job,
        Err(err) => {
            inner.cancels.lock().expect("cancels").remove(&id);
            error!(%err, "job vanished before it ran");
            return;
        }
    };

    if token.is_cancelled() {
        inner.cancels.lock().expect("cancels").remove(&id);
        let _ = inner.db.reject_job(&id, "cancelled while queued").await;
        let _ = inner.events.send(Event::Rejected {
            job: id,
            reason: "cancelled while queued".into(),
        });
        return;
    }

    let Some(spec) = inner.registry.find(&job.tool) else {
        inner.cancels.lock().expect("cancels").remove(&id);
        let _ = inner.db.reject_job(&id, "tool left the registry").await;
        return;
    };

    let binary = match spawn::resolve(&spec.binary, &inner.config.path_env) {
        Ok(path) => path,
        Err(err) => {
            inner.cancels.lock().expect("cancels").remove(&id);
            let _ = inner.db.reject_job(&id, &err.to_string()).await;
            let _ = inner.events.send(Event::Rejected {
                job: id.clone(),
                reason: err.to_string(),
            });
            warn!(%err, "binary missing");
            return;
        }
    };

    let run_id = match inner.db.start_job(&id).await {
        Ok(run) => run,
        Err(err) => {
            inner.cancels.lock().expect("cancels").remove(&id);
            error!(%err, "could not start job");
            return;
        }
    };

    let _ = inner.events.send(Event::Started { job: id.clone() });

    let args: Vec<OsString> = job.argv_vec().into_iter().map(OsString::from).collect();
    let request = SpawnRequest {
        binary,
        args,
        env: inner.config.env.clone(),
        timeout: std::time::Duration::from_secs(job.timeout_secs.max(1) as u64),
    };

    let outcome = match spawn::spawn(request, token.clone()) {
        Ok((mut lines, mut handle)) => {
            let lines_task = {
                let events = inner.events.clone();
                let job_id = id.clone();
                tokio::spawn(async move {
                    loop {
                        match lines.recv().await {
                            Ok(line) => {
                                let _ = events.send(Event::Output {
                                    job: job_id.clone(),
                                    stream: line.stream,
                                    text: line.text,
                                });
                            }
                            Err(broadcast::error::RecvError::Lagged(_)) => continue,
                            Err(broadcast::error::RecvError::Closed) => break,
                        }
                    }
                })
            };

            let result = (&mut handle).await;
            lines_task.abort();
            result.unwrap_or_else(|err| RunOutcome {
                stderr: format!("worker panicked: {err}"),
                ..Default::default()
            })
        }
        Err(err) => RunOutcome {
            stderr: err.to_string(),
            ..Default::default()
        },
    };

    inner.cancels.lock().expect("cancels").remove(&id);

    match inner.db.finish_run(&run_id, &outcome).await {
        Ok(status) => {
            let _ = inner.events.send(Event::Finished {
                job: id.clone(),
                status,
            });
            info!(status = status.as_str(), "job finished");
        }
        Err(err) => error!(%err, "could not record outcome"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    const MANIFEST: &str = r#"
version = 1

[[tool]]
name = "echoer"
display = "Echo"
binary = "sh"
category = "runtime"
run_mode = "oneshot"
template = ["-c", { kind = "value", param = "script" }]

[[tool.params]]
key = "script"
label = "Script"
kind = "text"
required = true
allow_space = true

[[tool]]
name = "sleeper"
display = "Sleeper"
binary = "sh"
category = "runtime"
run_mode = "oneshot"
template = ["-c", { kind = "value", param = "script" }]

[[tool.params]]
key = "script"
label = "Script"
kind = "text"
required = true
allow_space = true
default = "sleep 30"

[[tool]]
name = "needs-root"
display = "Root tool"
binary = "sh"
category = "runtime"
run_mode = "oneshot"
needs_root = true
template = ["-c", "true"]

[[tool]]
name = "raw-tool"
display = "Raw tool"
binary = "sh"
category = "scan"
run_mode = "oneshot"
needs_raw_socket = true
unprivileged_args = ["-sT"]
template = ["-c", "true"]
"#;

    fn params(script: &str) -> BTreeMap<String, String> {
        BTreeMap::from([("script".to_string(), script.to_string())])
    }

    async fn engine(config: EngineConfig) -> (Engine, Db) {
        let db = Db::memory().await.expect("db");
        let registry = Registry::parse(MANIFEST).expect("manifest");
        let engine = Engine::start(db.clone(), registry, config).expect("engine");
        (engine, db)
    }

    fn config() -> EngineConfig {
        let mut cfg = EngineConfig {
            sandbox: SandboxMode::TermuxProot,
            ..Default::default()
        };
        cfg.path_env.push_str(":/system/bin");
        cfg
    }

    async fn wait_terminal(engine: &Engine, id: &str) -> JobStatus {
        let mut events = engine.events();
        loop {
            match tokio::time::timeout(Duration::from_secs(10), events.recv()).await {
                Ok(Ok(Event::Finished { job, status })) if job == id => return status,
                Ok(Ok(_)) | Ok(Err(_)) => continue,
                Err(_) => panic!("no finish event"),
            }
        }
    }

    #[tokio::test]
    async fn runs_and_captures_output() {
        let (engine, db) = engine(config()).await;
        let id = engine
            .submit("echoer", params("echo hello"), Some(5))
            .await
            .expect("submit");
        assert_eq!(wait_terminal(&engine, &id).await, JobStatus::Done);
        let run = &db.runs_for(&id).await.expect("runs")[0];
        assert!(run.stdout_tail.contains("hello"));
        engine.shutdown().await;
    }

    #[tokio::test]
    async fn unknown_tool_rejected() {
        let (engine, _db) = engine(config()).await;
        assert!(matches!(
            engine.submit("nope", BTreeMap::new(), None).await,
            Err(CoreError::UnknownTool(_))
        ));
        engine.shutdown().await;
    }

    #[tokio::test]
    async fn missing_param_rejected() {
        let (engine, _db) = engine(config()).await;
        assert!(matches!(
            engine.submit("echoer", BTreeMap::new(), None).await,
            Err(CoreError::Args(_))
        ));
        engine.shutdown().await;
    }

    #[tokio::test]
    async fn root_requirement_enforced() {
        let (engine, _db) = engine(config()).await;
        assert!(matches!(
            engine.submit("needs-root", BTreeMap::new(), None).await,
            Err(CoreError::NeedsRoot(_))
        ));
        engine.shutdown().await;
    }

    #[tokio::test]
    async fn unprivileged_args_prepended_in_proot() {
        let (engine, db) = engine(config()).await;
        let id = engine
            .submit("raw-tool", BTreeMap::new(), Some(5))
            .await
            .expect("submit");
        let _ = wait_terminal(&engine, &id).await;
        assert_eq!(db.get_job(&id).await.expect("job").argv_vec()[0], "-sT");
        engine.shutdown().await;
    }

    #[tokio::test]
    async fn cancel_marks_cancelled() {
        let (engine, _db) = engine(config()).await;
        let id = engine
            .submit("sleeper", BTreeMap::new(), Some(30))
            .await
            .expect("submit");
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(engine.cancel(&id));
        assert_eq!(wait_terminal(&engine, &id).await, JobStatus::Cancelled);
        engine.shutdown().await;
    }

    #[tokio::test]
    async fn timeout_marks_timed_out() {
        let (engine, _db) = engine(config()).await;
        let id = engine
            .submit("sleeper", BTreeMap::new(), Some(1))
            .await
            .expect("submit");
        assert_eq!(wait_terminal(&engine, &id).await, JobStatus::TimedOut);
        engine.shutdown().await;
    }

    #[tokio::test]
    async fn concurrency_limit_is_one_at_a_time() {
        let (engine, _db) = engine(EngineConfig {
            max_concurrency: 1,
            ..config()
        })
        .await;
        let mut events = engine.events();
        for _ in 0..3 {
            engine
                .submit(
                    "sleeper",
                    BTreeMap::from([("script".into(), "sleep 0.2".into())]),
                    Some(10),
                )
                .await
                .expect("submit");
        }

        let mut running = 0;
        let mut peak = 0;
        while peak < 1 || running > 0 {
            if let Ok(Ok(event)) = tokio::time::timeout(Duration::from_secs(10), events.recv()).await
            {
                match event {
                    Event::Started { .. } => {
                        running += 1;
                        peak = peak.max(running);
                    }
                    Event::Finished { .. } => running -= 1,
                    _ => {}
                }
            }
            if running == 0 && peak > 0 {
                tokio::time::sleep(Duration::from_millis(300)).await;
                if running == 0 {
                    break;
                }
            }
        }
        assert_eq!(peak, 1);
        engine.shutdown().await;
    }

    #[tokio::test]
    async fn full_queue_rejects() {
        let (engine, db) = engine(EngineConfig {
            max_concurrency: 1,
            queue_capacity: 1,
            ..config()
        })
        .await;
        let mut rejected = 0;
        for _ in 0..4 {
            if engine
                .submit("sleeper", BTreeMap::new(), Some(30))
                .await
                .is_err()
            {
                rejected += 1;
            }
        }
        assert!(rejected >= 1);
        assert!(db.stats().await.expect("stats").rejected >= 1);
        engine.shutdown().await;
    }

    #[tokio::test]
    async fn shutdown_after_admission_fails_submit() {
        let (engine, _db) = engine(config()).await;
        engine.clone().shutdown().await;
        assert!(matches!(
            engine.submit("echoer", params("echo x"), None).await,
            Err(CoreError::Shutdown)
        ));
    }
}

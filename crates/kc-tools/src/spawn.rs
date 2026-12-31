//! Process spawning, streaming and termination.
//!
//! Author: WeSeol-Ah

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;

use crate::ring::Ring;

pub const RING_BYTES: usize = 1024 * 1024;
pub const LINE_BYTES: usize = 8 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stream {
    Stdout,
    Stderr,
}

#[derive(Debug, Clone)]
pub struct OutputLine {
    pub stream: Stream,
    pub text: String,
}

#[derive(Debug, Clone)]
pub struct SpawnRequest {
    pub binary: PathBuf,
    pub args: Vec<OsString>,
    pub env: Vec<(String, String)>,
    pub timeout: Duration,
}

#[derive(Debug, Clone, Default)]
pub struct RunOutcome {
    pub code: Option<i32>,
    pub timed_out: bool,
    pub cancelled: bool,
    pub stdout: String,
    pub stderr: String,
    pub truncated: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum SpawnError {
    #[error("binary `{0}` not found on PATH")]
    NotFound(String),
    #[error("binary `{0}` is not executable")]
    NotExecutable(String),
    #[error("spawn failed: {0}")]
    Io(#[from] std::io::Error),
}

/// Resolves a bare binary name against `PATH`. Rejects paths with separators.
pub fn resolve(binary: &str, path_var: &str) -> Result<PathBuf, SpawnError> {
    if binary.contains('/') {
        return Err(SpawnError::NotFound(binary.to_string()));
    }
    for dir in path_var.split(':').filter(|d| !d.is_empty()) {
        let candidate = Path::new(dir).join(binary);
        if candidate.is_file() && is_executable(&candidate) {
            return Ok(candidate);
        }
    }
    Err(SpawnError::NotFound(binary.to_string()))
}

fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    path.metadata()
        .map(|m| m.permissions().mode() & 0o111 != 0)
        .unwrap_or(false)
}

/// Starts a process. Returns a live line receiver and a task that resolves to
/// the outcome once the process ends, times out, or is cancelled.
pub fn spawn(
    request: SpawnRequest,
    cancel: CancellationToken,
) -> Result<(broadcast::Receiver<OutputLine>, tokio::task::JoinHandle<RunOutcome>), SpawnError> {
    if !is_executable(&request.binary) {
        return Err(SpawnError::NotExecutable(
            request.binary.display().to_string(),
        ));
    }

    let mut cmd = Command::new(&request.binary);
    cmd.args(&request.args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .env_clear()
        .envs(request.env.iter().map(|(k, v)| (k, v)))
        .env("TERM", "xterm-256color");

    let mut child = cmd.spawn()?;
    let (tx, rx) = broadcast::channel::<OutputLine>(512);

    let stdout = child.stdout.take();
    let stderr = child.stderr.take();

    let handle = tokio::spawn(async move {
        let mut out_ring = Ring::new(RING_BYTES);
        let mut err_ring = Ring::new(RING_BYTES);

        let pump_out =
            stdout.map(|s| tokio::spawn(pump(s, Stream::Stdout, tx.clone(), RING_BYTES)));
        let pump_err =
            stderr.map(|s| tokio::spawn(pump(s, Stream::Stderr, tx.clone(), RING_BYTES)));

        let mut outcome = RunOutcome::default();

        tokio::select! {
            status = child.wait() => {
                outcome.code = status.ok().and_then(|s| s.code());
            }
            _ = cancel.cancelled() => {
                let _ = child.start_kill();
                let _ = child.wait().await;
                outcome.cancelled = true;
            }
            _ = tokio::time::sleep(request.timeout) => {
                let _ = child.start_kill();
                let _ = child.wait().await;
                outcome.timed_out = true;
            }
        }

        if let Some(p) = pump_out {
            if let Ok((out, trunc)) = p.await.unwrap_or(Ok((Ring::new(0), false))) {
                out_ring = out;
                outcome.truncated |= trunc;
            }
        }
        if let Some(p) = pump_err {
            if let Ok((err, trunc)) = p.await.unwrap_or(Ok((Ring::new(0), false))) {
                err_ring = err;
                outcome.truncated |= trunc;
            }
        }

        outcome.stdout = out_ring.snapshot();
        outcome.stderr = err_ring.snapshot();
        outcome
    });

    Ok((rx, handle))
}

async fn pump<R>(
    mut reader: R,
    stream: Stream,
    tx: broadcast::Sender<OutputLine>,
    cap: usize,
) -> std::io::Result<(Ring, bool)>
where
    R: AsyncReadExt + Unpin,
{
    let mut ring = Ring::new(cap);
    let mut chunk = [0u8; 4096];
    let mut pending = Vec::new();

    loop {
        let read = reader.read(&mut chunk).await?;
        if read == 0 {
            break;
        }
        ring.push(&chunk[..read]);
        pending.extend_from_slice(&chunk[..read]);

        while let Some(pos) = pending.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = pending.drain(..=pos).collect();
            emit(&tx, stream, &line);
        }
        if pending.len() > LINE_BYTES {
            emit(&tx, stream, &pending);
            pending.clear();
        }
    }

    if !pending.is_empty() {
        emit(&tx, stream, &pending);
    }
    Ok((ring, ring.truncated()))
}

fn emit(tx: &broadcast::Sender<OutputLine>, stream: Stream, bytes: &[u8]) {
    let text = String::from_utf8_lossy(bytes).trim_end().to_string();
    if text.is_empty() {
        return;
    }
    let _ = tx.send(OutputLine { stream, text });
}

/// Writes a one-shot stdin payload then closes the pipe.
pub async fn feed(mut stdin: tokio::process::ChildStdin, payload: Vec<u8>) -> std::io::Result<()> {
    stdin.write_all(&payload).await?;
    stdin.shutdown().await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_path() -> String {
        let base = std::env::var("PATH").unwrap_or_else(|_| "/bin:/usr/bin".into());
        format!("{base}:/system/bin")
    }

    fn sh_bin() -> PathBuf {
        resolve("sh", &test_path()).expect("sh binary available")
    }

    #[test]
    fn resolve_finds_sh() {
        assert!(resolve("sh", &test_path()).is_ok());
    }

    #[test]
    fn resolve_rejects_absolute() {
        assert!(matches!(
            resolve("/bin/sh", "/bin"),
            Err(SpawnError::NotFound(_))
        ));
    }

    #[test]
    fn resolve_missing() {
        assert!(matches!(
            resolve("definitely-not-a-binary", "/bin:/usr/bin"),
            Err(SpawnError::NotFound(_))
        ));
    }

    #[tokio::test]
    async fn captures_stdout_and_exit_code() {
        let req = SpawnRequest {
            binary: sh_bin(),
            args: vec!["-c".into(), "echo hello; exit 3".into()],
            env: vec![("PATH".into(), test_path())],
            timeout: Duration::from_secs(5),
        };
        let (_rx, handle) = spawn(req, CancellationToken::new()).expect("spawn");
        let outcome = handle.await.expect("join");
        assert_eq!(outcome.code, Some(3));
        assert!(outcome.stdout.contains("hello"));
        assert!(!outcome.timed_out);
    }

    #[tokio::test]
    async fn timeout_kills_process() {
        let req = SpawnRequest {
            binary: sh_bin(),
            args: vec!["-c".into(), "sleep 30".into()],
            env: vec![("PATH".into(), test_path())],
            timeout: Duration::from_millis(200),
        };
        let (_rx, handle) = spawn(req, CancellationToken::new()).expect("spawn");
        assert!(handle.await.expect("join").timed_out);
    }

    #[tokio::test]
    async fn cancel_kills_process() {
        let token = CancellationToken::new();
        let req = SpawnRequest {
            binary: sh_bin(),
            args: vec!["-c".into(), "sleep 30".into()],
            env: vec![("PATH".into(), test_path())],
            timeout: Duration::from_secs(30),
        };
        let (_rx, handle) = spawn(req, token.clone()).expect("spawn");
        token.cancel();
        assert!(handle.await.expect("join").cancelled);
    }
}

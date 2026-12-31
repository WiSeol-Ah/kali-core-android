//! Download, resume and checksum verification. Uses curl so the binary carries
//! no TLS stack.
//!
//! Author: WeSeol-Ah

use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use tokio::process::Command;
use tokio::sync::broadcast;

const POLL: Duration = Duration::from_millis(500);
const CURL_TIMEOUT_SECS: &str = "7200";

#[derive(Debug, thiserror::Error)]
pub enum FetchError {
    #[error("no downloader available (need curl)")]
    NoDownloader,
    #[error("no checksum tool available (need sha256sum)")]
    NoChecksumTool,
    #[error("download failed: {0}")]
    Failed(String),
    #[error("not enough free space: need {need} MiB, have {have} MiB")]
    NoSpace { need: u64, have: u64 },
    #[error("checksum mismatch: expected {expected}, got {actual}")]
    Checksum { expected: String, actual: String },
    #[error("checksum manifest has no entry for {0}")]
    NoEntry(String),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
}

#[derive(Debug, Clone)]
pub enum Progress {
    Bytes(u64),
    Verifying,
}

pub async fn free_mib(path: &Path) -> Result<u64, FetchError> {
    let out = Command::new("df")
        .args(["-k", "-P"])
        .arg(path)
        .output()
        .await?;
    let text = String::from_utf8_lossy(&out.stdout);
    let kb: u64 = text
        .lines()
        .last()
        .and_then(|line| line.split_whitespace().nth(3))
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    Ok(kb / 1024)
}

pub async fn require_space(path: &Path, need_mib: u64) -> Result<(), FetchError> {
    let have = free_mib(path).await?;
    if have < need_mib {
        return Err(FetchError::NoSpace {
            need: need_mib,
            have,
        });
    }
    Ok(())
}

async fn curl(url: &str, args: &[&str]) -> Result<(), FetchError> {
    let mut cmd = Command::new("curl");
    cmd.arg("--fail")
        .arg("--silent")
        .arg("--show-error")
        .arg("--location")
        .arg("--retry")
        .arg("2");
    cmd.args(args).arg(url).kill_on_drop(true);
    let out = cmd.output().await.map_err(|_| FetchError::NoDownloader)?;
    if out.status.success() {
        Ok(())
    } else {
        Err(FetchError::Failed(
            String::from_utf8_lossy(&out.stderr).trim().to_string(),
        ))
    }
}

/// Downloads `url` to `dest`, resuming a partial file, then checks it against
/// the entry for `dest`'s filename in `sha_url`.
pub async fn download_verified(
    url: &str,
    sha_url: &str,
    dest: &Path,
    progress: &broadcast::Sender<Progress>,
) -> Result<(), FetchError> {
    let expected = expected_hash(sha_url, dest).await?;

    if dest.exists() {
        if let Some(actual) = sha256(dest).await? {
            if actual.eq_ignore_ascii_case(&expected) {
                return Ok(());
            }
        }
    }

    let dest_str = dest.to_string_lossy().to_string();
    let resume_res = curl(
        url,
        &[
            "--continue-at",
            "-",
            "--output",
            &dest_str,
            "--max-time",
            CURL_TIMEOUT_SECS,
            "--create-dirs",
        ],
    )
    .await;

    // If resuming fails (e.g., stale/oversized partial file causing HTTP 416),
    // remove the partial file and perform a clean download.
    if resume_res.is_err() && dest.exists() {
        let _ = tokio::fs::remove_file(dest).await;
        curl(
            url,
            &[
                "--output",
                &dest_str,
                "--max-time",
                CURL_TIMEOUT_SECS,
                "--create-dirs",
            ],
        )
        .await?;
    } else {
        resume_res?;
    }

    let _ = progress.send(Progress::Verifying);
    let actual = sha256(dest).await?.ok_or(FetchError::NoChecksumTool)?;
    if !actual.eq_ignore_ascii_case(&expected) {
        return Err(FetchError::Checksum { expected, actual });
    }
    Ok(())
}

async fn expected_hash(sha_url: &str, dest: &Path) -> Result<String, FetchError> {
    let mut cmd = Command::new("curl");
    cmd.args([
        "--fail",
        "--silent",
        "--show-error",
        "--location",
        "--max-time",
        "60",
    ])
    .arg(sha_url)
    .kill_on_drop(true);
    let out = cmd.output().await.map_err(|_| FetchError::NoDownloader)?;
    if !out.status.success() {
        return Err(FetchError::Failed(
            String::from_utf8_lossy(&out.stderr).trim().to_string(),
        ));
    }

    let name = dest
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .to_string();
    let text = String::from_utf8_lossy(&out.stdout);
    for line in text.lines() {
        let mut parts = line.split_whitespace();
        let (Some(hash), Some(file)) = (parts.next(), parts.next()) else {
            continue;
        };
        if file.trim_start_matches('*') == name {
            return Ok(hash.to_string());
        }
    }
    Err(FetchError::NoEntry(name))
}

async fn sha256(path: &Path) -> Result<Option<String>, FetchError> {
    let out = Command::new("sha256sum")
        .arg(path)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .output()
        .await;
    let Ok(out) = out else {
        return Ok(None);
    };
    if !out.status.success() {
        return Ok(None);
    }
    Ok(String::from_utf8_lossy(&out.stdout)
        .split_whitespace()
        .next()
        .map(str::to_string))
}

/// Reports growing file size while a download is in flight.
pub async fn watch_size(
    path: &Path,
    progress: broadcast::Sender<Progress>,
    mut stop: broadcast::Receiver<()>,
) {
    loop {
        tokio::select! {
            _ = stop.recv() => return,
            _ = tokio::time::sleep(POLL) => {
                if let Ok(meta) = tokio::fs::metadata(path).await {
                    if progress.send(Progress::Bytes(meta.len())).is_err() {
                        return;
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn free_space_probe_works() {
        let dir = tempfile::tempdir().expect("tmp");
        assert!(free_mib(dir.path()).await.is_ok());
    }

    #[tokio::test]
    async fn absurd_space_requirement_fails() {
        let dir = tempfile::tempdir().expect("tmp");
        assert!(matches!(
            require_space(dir.path(), u64::MAX / 1024).await,
            Err(FetchError::NoSpace { .. })
        ));
    }
}

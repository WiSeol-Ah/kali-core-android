//! Tarball listing and member-path validation.
//!
//! Author: WeSeol-Ah

use std::path::Path;
use std::process::Stdio;

use tokio::process::Command;

#[derive(Debug, thiserror::Error)]
pub enum TarError {
    #[error("tar failed: {0}")]
    Failed(String),
    #[error("archive member escapes the root: `{0}`")]
    Escape(String),
    #[error("archive is empty")]
    Empty,
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
}

/// Lists members without extracting.
pub async fn list(archive: &Path) -> Result<Vec<String>, TarError> {
    let out = Command::new("tar")
        .args(["-tf"])
        .arg(archive)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .output()
        .await?;

    if !out.status.success() {
        return Err(TarError::Failed(
            String::from_utf8_lossy(&out.stderr).trim().to_string(),
        ));
    }

    let members: Vec<String> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_string)
        .collect();

    if members.is_empty() {
        return Err(TarError::Empty);
    }
    Ok(members)
}

/// True when the member stays inside the extraction root.
pub fn is_safe(member: &str) -> bool {
    if member.starts_with('/') || member.is_empty() || member.contains('\0') {
        return false;
    }
    let mut depth: i32 = 0;
    for part in member.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                depth -= 1;
                if depth < 0 {
                    return false;
                }
            }
            _ => depth += 1,
        }
    }
    true
}

pub async fn validate(archive: &Path) -> Result<usize, TarError> {
    let members = list(archive).await?;
    for member in &members {
        if !is_safe(member) {
            return Err(TarError::Escape(member.clone()));
        }
    }
    Ok(members.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_plain_paths() {
        assert!(is_safe("etc/passwd"));
        assert!(is_safe("./etc/passwd"));
        assert!(is_safe("a/b/c/../../d"));
    }

    #[test]
    fn rejects_absolute() {
        assert!(!is_safe("/etc/passwd"));
        assert!(!is_safe(""));
        assert!(!is_safe("etc/passwd\0"));
    }

    #[test]
    fn rejects_escape() {
        assert!(!is_safe("../outside"));
        assert!(!is_safe("a/../../outside"));
    }
}

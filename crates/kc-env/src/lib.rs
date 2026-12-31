//! Rootfs lifecycle: provision, verify, extract, configure, repair, remove.
//!
//! Author: WeSeol-Ah

pub mod env;
pub mod fetch;
pub mod paths;
pub mod tar;

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use serde::Serialize;
use tokio::process::Command;
use tokio::sync::broadcast;

pub use fetch::Progress;

pub const ROOTFS_URL: &str =
    "https://kali.download/nethunter-images/current/rootfs/kali-nethunter-rootfs-minimal-arm64.tar.xz";
pub const SHA_URL: &str = "https://kali.download/nethunter-images/current/rootfs/SHA256SUMS";
pub const MIN_FREE_MIB: u64 = 8192;
pub const APT_SOURCES: &str =
    "deb http://http.kali.org/kali kali-rolling main contrib non-free non-free-firmware\n";

const EXTRACT_TIMEOUT: Duration = Duration::from_secs(3600);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum RootfsState {
    NotInstalled,
    Downloaded,
    Extracted,
    Ready,
    Broken,
}

#[derive(Debug, Clone)]
pub enum EnvEvent {
    Phase(&'static str),
    Progress(Progress),
    Done,
    Failed(String),
}

#[derive(Debug, thiserror::Error)]
pub enum EnvError {
    #[error("paths: {0}")]
    Paths(#[from] paths::PathError),
    #[error("fetch: {0}")]
    Fetch(#[from] fetch::FetchError),
    #[error("tar: {0}")]
    Tar(#[from] tar::TarError),
    #[error("rootfs is not installed")]
    NotInstalled,
    #[error("proot missing from PATH")]
    NoProot,
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
}

pub struct Rootfs {
    prefix: PathBuf,
    events: broadcast::Sender<EnvEvent>,
}

impl Rootfs {
    pub fn new() -> Result<Self, EnvError> {
        let prefix = paths::prefix()?;
        let (events, _) = broadcast::channel(64);
        Ok(Self { prefix, events })
    }

    pub fn with_prefix(prefix: PathBuf) -> Self {
        let (events, _) = broadcast::channel(64);
        Self { prefix, events }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<EnvEvent> {
        self.events.subscribe()
    }

    pub fn path(&self) -> PathBuf {
        paths::rootfs(&self.prefix)
    }

    pub fn state(&self) -> RootfsState {
        let rootfs = self.path();
        if paths::marker(&self.prefix).exists() {
            return RootfsState::Ready;
        }
        if rootfs.join("etc/os-release").exists() {
            return RootfsState::Extracted;
        }
        if paths::tarball_path(&self.prefix).exists() {
            return RootfsState::Downloaded;
        }
        RootfsState::NotInstalled
    }

    /// Full provision. Idempotent: each step is skipped when already satisfied.
    pub async fn provision(&self) -> Result<(), EnvError> {
        tokio::fs::create_dir_all(paths::staging(&self.prefix)).await?;
        fetch::require_space(&paths::var_dir(&self.prefix), MIN_FREE_MIB).await?;

        self.phase("download").await;
        let tarball = paths::tarball_path(&self.prefix);
        let (prog_tx, mut prog_rx) = broadcast::channel::<Progress>(32);
        let (stop_tx, stop_rx) = broadcast::channel::<()>(1);

        let forward_events = self.events.clone();
        let forward_task = tokio::spawn(async move {
            while let Ok(p) = prog_rx.recv().await {
                let _ = forward_events.send(EnvEvent::Progress(p));
            }
        });
        let watch_task = tokio::spawn(fetch::watch_size(
            tarball.clone(),
            prog_tx.clone(),
            stop_rx,
        ));

        let dl_res = fetch::download_verified(ROOTFS_URL, SHA_URL, &tarball, &prog_tx).await;
        let _ = stop_tx.send(());
        drop(prog_tx);
        let _ = watch_task.await;
        let _ = forward_task.await;

        if let Err(err) = dl_res {
            self.fail(&err).await;
            return Err(err.into());
        }

        self.phase("validate").await;
        if let Err(err) = tar::validate(&tarball).await {
            self.fail(&err).await;
            return Err(err.into());
        }

        self.phase("extract").await;
        if let Err(err) = self.extract(&tarball).await {
            self.fail(&err).await;
            return Err(err.into());
        }

        self.phase("configure").await;
        if let Err(err) = self.configure().await {
            self.fail(&err).await;
            return Err(err.into());
        }

        tokio::fs::write(paths::marker(&self.prefix), b"ready\n").await?;
        let _ = tokio::fs::remove_file(&tarball).await;
        let _ = self.events.send(EnvEvent::Done);
        Ok(())
    }

    async fn phase(&self, name: &'static str) {
        tracing::info!(phase = name, "rootfs step");
        let _ = self.events.send(EnvEvent::Phase(name));
    }

    async fn fail(&self, err: &dyn std::fmt::Display) {
        let _ = self.events.send(EnvEvent::Failed(err.to_string()));
    }

    async fn extract(&self, tarball: &Path) -> Result<(), EnvError> {
        let rootfs = self.path();
        tokio::fs::create_dir_all(&rootfs).await?;

        let proot = which("proot").ok_or(EnvError::NoProot)?;
        let mut cmd = Command::new(proot);
        // Run host `tar` under `proot --link2symlink -0` (without `-r`) so host tar
        // can read `tarball` from `.staging/` and extract it into `rootfs`.
        cmd.arg("--link2symlink")
            .arg("--kill-on-exit")
            .arg("-0")
            .arg("tar")
            .arg("-xf")
            .arg(tarball)
            .arg("-C")
            .arg(&rootfs)
            .env("PROOT_TMP_DIR", self.prefix.join("tmp"))
            .env("PROOT_NO_SECCOMP", "1")
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        let out = tokio::time::timeout(EXTRACT_TIMEOUT, cmd.output())
            .await
            .map_err(|_| EnvError::Io(std::io::Error::other("extract timed out")))??;

        if !out.status.success() {
            return Err(EnvError::Io(std::io::Error::other(
                String::from_utf8_lossy(&out.stderr).trim().to_string(),
            )));
        }
        Ok(())
    }

    /// Writes resolver, hosts and apt sources into the rootfs.
    pub async fn configure(&self) -> Result<(), EnvError> {
        let rootfs = self.path();
        if !rootfs.is_dir() {
            return Err(EnvError::NotInstalled);
        }

        tokio::fs::create_dir_all(rootfs.join("etc/apt/sources.list.d")).await?;
        tokio::fs::write(
            rootfs.join("etc/resolv.conf"),
            b"nameserver 1.1.1.1\nnameserver 8.8.8.8\n",
        )
        .await?;
        tokio::fs::write(
            rootfs.join("etc/hosts"),
            b"127.0.0.1 localhost\n::1 localhost\n",
        )
        .await?;
        tokio::fs::write(
            rootfs.join("etc/apt/sources.list.d/kali.list"),
            APT_SOURCES.as_bytes(),
        )
        .await?;
        tokio::fs::write(rootfs.join("etc/apt/sources.list"), b"").await?;
        Ok(())
    }

    /// Re-applies config to an extracted rootfs whose marker was lost.
    pub async fn repair(&self) -> Result<(), EnvError> {
        match self.state() {
            RootfsState::Extracted => {
                self.configure().await?;
                tokio::fs::write(paths::marker(&self.prefix), b"ready\n").await?;
                Ok(())
            }
            RootfsState::Ready => Ok(()),
            _ => self.provision().await,
        }
    }

    pub async fn remove(&self) -> Result<(), EnvError> {
        let _ = tokio::fs::remove_file(paths::marker(&self.prefix)).await;
        for target in [self.path(), paths::staging(&self.prefix)] {
            if target.exists() {
                tokio::fs::remove_dir_all(&target).await?;
            }
        }
        Ok(())
    }
}

fn which(binary: &str) -> Option<PathBuf> {
    let path = std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin".into());
    path.split(':')
        .filter(|dir| !dir.is_empty())
        .map(|dir| Path::new(dir).join(binary))
        .find(|candidate| candidate.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> (tempfile::TempDir, Rootfs) {
        let dir = tempfile::tempdir().expect("tmp");
        let rootfs = Rootfs::with_prefix(dir.path().to_path_buf());
        (dir, rootfs)
    }

    #[test]
    fn fresh_prefix_is_not_installed() {
        let (_dir, rootfs) = fixture();
        assert_eq!(rootfs.state(), RootfsState::NotInstalled);
    }

    #[tokio::test]
    async fn extracted_rootfs_reports_extracted() {
        let (_dir, rootfs) = fixture();
        tokio::fs::create_dir_all(rootfs.path().join("etc"))
            .await
            .expect("mkdir");
        tokio::fs::write(rootfs.path().join("etc/os-release"), b"ID=kali\n")
            .await
            .expect("write");
        assert_eq!(rootfs.state(), RootfsState::Extracted);
    }

    #[tokio::test]
    async fn marker_means_ready() {
        let (_dir, rootfs) = fixture();
        tokio::fs::create_dir_all(rootfs.path().join("etc"))
            .await
            .expect("mkdir");
        tokio::fs::write(rootfs.path().join("etc/os-release"), b"ID=kali\n")
            .await
            .expect("write");
        tokio::fs::create_dir_all(paths::var_dir(&rootfs.prefix))
            .await
            .expect("var");
        tokio::fs::write(paths::marker(&rootfs.prefix), b"ready\n")
            .await
            .expect("marker");
        assert_eq!(rootfs.state(), RootfsState::Ready);
    }

    #[tokio::test]
    async fn configure_writes_sources_and_resolver() {
        let (_dir, rootfs) = fixture();
        tokio::fs::create_dir_all(rootfs.path().join("etc"))
            .await
            .expect("mkdir");
        rootfs.configure().await.expect("configure");
        let sources =
            tokio::fs::read_to_string(rootfs.path().join("etc/apt/sources.list.d/kali.list"))
                .await
                .expect("read");
        assert!(sources.contains("kali-rolling main contrib non-free non-free-firmware"));
        let resolver = tokio::fs::read_to_string(rootfs.path().join("etc/resolv.conf"))
            .await
            .expect("read");
        assert!(resolver.contains("nameserver"));
    }

    #[tokio::test]
    async fn repair_from_extracted_completes() {
        let (_dir, rootfs) = fixture();
        tokio::fs::create_dir_all(rootfs.path().join("etc"))
            .await
            .expect("mkdir");
        tokio::fs::write(rootfs.path().join("etc/os-release"), b"ID=kali\n")
            .await
            .expect("write");
        rootfs.repair().await.expect("repair");
        assert_eq!(rootfs.state(), RootfsState::Ready);
    }

    #[tokio::test]
    async fn remove_clears_everything() {
        let (_dir, rootfs) = fixture();
        tokio::fs::create_dir_all(rootfs.path().join("etc"))
            .await
            .expect("mkdir");
        tokio::fs::create_dir_all(paths::staging(&rootfs.prefix))
            .await
            .expect("stage");
        rootfs.remove().await.expect("remove");
        assert!(!rootfs.path().exists());
        assert_eq!(rootfs.state(), RootfsState::NotInstalled);
    }
}

//! Filesystem layout. Everything is derived from the Termux prefix so the crate
//! works under any install location and under the APK's private prefix.
//!
//! Author: WeSeol-Ah

use std::path::{Path, PathBuf};

pub const ROOTFS_NAME: &str = "kali";
pub const TARBALL: &str = "kali-nethunter-rootfs-minimal-arm64.tar.xz";

#[derive(Debug, thiserror::Error)]
pub enum PathError {
    #[error("cannot determine the Termux prefix")]
    NoPrefix,
    #[error("prefix `{0}` does not exist")]
    BadPrefix(String),
}

/// `$TERMUX__PREFIX`, then `$PREFIX`, then the stock Termux location.
pub fn prefix() -> Result<PathBuf, PathError> {
    for key in ["TERMUX__PREFIX", "PREFIX"] {
        if let Some(value) = std::env::var_os(key) {
            let path = PathBuf::from(value);
            if path.is_dir() {
                return Ok(path);
            }
        }
    }
    let stock = PathBuf::from("/data/data/com.termux/files/usr");
    if stock.is_dir() {
        return Ok(stock);
    }
    Err(PathError::NoPrefix)
}

pub fn var_dir(prefix: &Path) -> PathBuf {
    prefix.join("var/lib/proot-distro")
}

pub fn rootfs(prefix: &Path) -> PathBuf {
    var_dir(prefix).join(ROOTFS_NAME)
}

pub fn staging(prefix: &Path) -> PathBuf {
    var_dir(prefix).join(".staging")
}

pub fn tarball_path(prefix: &Path) -> PathBuf {
    staging(prefix).join(TARBALL)
}

pub fn marker(prefix: &Path) -> PathBuf {
    var_dir(prefix).join(".kc-ready")
}

pub fn log(prefix: &Path) -> PathBuf {
    var_dir(prefix).join(".kc-env.log")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_is_under_prefix() {
        let prefix = Path::new("/data/data/com.termux/files/usr");
        assert!(rootfs(prefix).starts_with(prefix));
        assert!(tarball_path(prefix).starts_with(prefix));
        assert_eq!(rootfs(prefix).file_name().unwrap(), "kali");
    }

    #[test]
    fn staging_is_hidden() {
        let prefix = Path::new("/p");
        assert!(staging(prefix)
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with('.'));
    }
}

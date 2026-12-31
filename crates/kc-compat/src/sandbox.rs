//! Distinguishes a genuinely rooted device from proot's faked `uid 0`.
//!
//! Author: WeSeol-Ah

use std::env;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::caps::{Capabilities, CAP_NET_RAW, CAP_SYS_ADMIN};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SandboxMode {
    /// Termux + proot, unprivileged. `uid` inside the guest is 0 by design.
    TermuxProot,
    /// Rooted host, `chroot` into the rootfs as real uid 0.
    RootedChroot,
    /// QEMU guest core, the guest is real root over a virtual NIC.
    QemuGuest,
    /// Nothing detected yet.
    Unknown,
}

impl SandboxMode {
    /// Raw-socket capable only when the kernel hands us the capability for real.
    pub fn allows_raw_sockets(self) -> bool {
        matches!(self, Self::RootedChroot | Self::QemuGuest)
    }

    pub fn is_privileged(self) -> bool {
        matches!(self, Self::RootedChroot | Self::QemuGuest)
    }
}

/// Detects the mode from environment and process lineage, never from `uid`.
pub fn detect() -> SandboxMode {
    let proot_marker = env::var_os("PROOT_TMP_DIR").is_some()
        || env::var_os("PROOT_LOADER").is_some()
        || env::var_os("PROOT_NO_SECCOMP").is_some();
    if proot_marker {
        return SandboxMode::TermuxProot;
    }

    let cmdline = read_cmdline();
    if let Some(ref cmd) = cmdline {
        if cmd.contains("proot") {
            return SandboxMode::TermuxProot;
        }
        if cmd.contains("qemu-system-aarch64") || cmd.contains("virtio") {
            return SandboxMode::QemuGuest;
        }
    }

    if Path::new("/.dockerenv").exists() {
        return SandboxMode::RootedChroot;
    }

    if let Some(ref cmd) = cmdline {
        if cmd.contains("chroot") {
            return SandboxMode::RootedChroot;
        }
    }

    if Path::new("/data/data/com.termux").exists() {
        if has_real_root_caps() {
            return SandboxMode::RootedChroot;
        }
        return SandboxMode::TermuxProot;
    }

    SandboxMode::Unknown
}

fn read_cmdline() -> Option<String> {
    let raw = std::fs::read("/proc/1/cmdline").ok()?;
    Some(raw.iter().map(|b| if *b == 0 { ' ' } else { *b as char }).collect())
}

fn has_real_root_caps() -> bool {
    let Ok(status) = std::fs::read_to_string("/proc/self/status") else {
        return false;
    };
    for line in status.lines() {
        if let Some(hex) = line.strip_prefix("CapEff:") {
            if let Some(caps) = Capabilities::parse_hex(hex) {
                return caps.any(&[CAP_NET_RAW, CAP_SYS_ADMIN]);
            }
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proot_cannot_raw_socket() {
        assert!(!SandboxMode::TermuxProot.allows_raw_sockets());
        assert!(!SandboxMode::TermuxProot.is_privileged());
    }

    #[test]
    fn chroot_is_privileged() {
        assert!(SandboxMode::RootedChroot.allows_raw_sockets());
        assert!(SandboxMode::QemuGuest.is_privileged());
    }
}

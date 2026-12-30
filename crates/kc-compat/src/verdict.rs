//! Per-tool verdict computation. Pure functions over a probe snapshot.
//!
//! Author: WeSeol-Ah

use serde::{Deserialize, Serialize};

use crate::sandbox::SandboxMode;
use kc_tools::registry::ToolSpec;

pub const MIN_API: u32 = 29;
pub const MAX_API: u32 = 37;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Verdict {
    Supported,
    NeedsRoot,
    NeedsMonitorMode,
    UnsupportedHw,
    BlockedBySandbox,
    Unavailable,
}

#[derive(Debug, Clone, Serialize)]
pub struct VerdictEntry {
    pub tool: String,
    pub verdict: Verdict,
    pub reasons: Vec<String>,
}

pub struct Snapshot<'a> {
    pub api: u32,
    pub arch: &'a str,
    pub sandbox: SandboxMode,
    pub host_root: bool,
    pub has_net_raw: bool,
    pub monitor_capable: bool,
    pub installed: bool,
}

pub fn evaluate(spec: &ToolSpec, snap: &Snapshot<'_>) -> VerdictEntry {
    let mut reasons = Vec::new();
    let mut verdict = Verdict::Supported;

    if !snap.arch.contains("aarch64") {
        reasons.push(format!("arch {} is not aarch64", snap.arch));
        verdict = Verdict::UnsupportedHw;
    }

    let required_api = spec.min_api.max(MIN_API);
    if snap.api < required_api {
        reasons.push(format!("Android API {} below required {}", snap.api, required_api));
        verdict = Verdict::UnsupportedHw;
    } else if snap.api > MAX_API {
        reasons.push(format!("Android API {} newer than tested {}", snap.api, MAX_API));
    }

    if spec.needs_root && !snap.host_root {
        reasons.push("needs host root (su)".into());
        verdict = worse(verdict, Verdict::NeedsRoot);
    }

    if spec.needs_monitor_mode && !snap.monitor_capable {
        reasons.push("needs a monitor-mode capable adapter".into());
        verdict = worse(verdict, Verdict::NeedsMonitorMode);
    }

    if spec.needs_raw_socket && !snap.has_net_raw {
        let mode_label = match snap.sandbox {
            SandboxMode::TermuxProot => "termux-proot",
            SandboxMode::RootedChroot => "rooted-chroot",
            SandboxMode::QemuGuest => "qemu-guest",
            SandboxMode::Unknown => "unknown",
        };
        if snap.sandbox.allows_raw_sockets() {
            reasons.push("raw sockets unavailable in this namespace".into());
        } else if spec.unprivileged_args.is_empty() {
            reasons.push(format!("raw sockets impossible under {mode_label}"));
        } else {
            reasons.push(format!(
                "raw sockets impossible under {mode_label}, use unprivileged flags: {}",
                spec.unprivileged_args.join(" ")
            ));
        }
        verdict = worse(verdict, Verdict::BlockedBySandbox);
    }

    if !snap.installed {
        reasons.push("package not installed".into());
        if verdict == Verdict::Supported {
            verdict = Verdict::Unavailable;
        }
    }

    VerdictEntry { tool: spec.name.clone(), verdict, reasons }
}

/// Severity ordering, highest wins.
fn worse(a: Verdict, b: Verdict) -> Verdict {
    let rank = |v: Verdict| match v {
        Verdict::Supported => 0,
        Verdict::Unavailable => 1,
        Verdict::NeedsRoot => 2,
        Verdict::NeedsMonitorMode => 3,
        Verdict::BlockedBySandbox => 4,
        Verdict::UnsupportedHw => 5,
    };
    if rank(b) > rank(a) { b } else { a }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(raw_socket: bool, root: bool) -> ToolSpec {
        ToolSpec {
            name: "t".into(),
            display: "t".into(),
            binary: "t".into(),
            packages: vec![],
            category: kc_tools::registry::Category::Scan,
            run_mode: kc_tools::registry::RunMode::Oneshot,
            min_api: MIN_API,
            needs_root: root,
            needs_monitor_mode: false,
            needs_raw_socket: raw_socket,
            unprivileged_args: vec![],
        }
    }

    fn snap(sandbox: SandboxMode) -> Snapshot<'static> {
        Snapshot {
            api: 34,
            arch: "aarch64",
            sandbox,
            host_root: false,
            has_net_raw: false,
            monitor_capable: false,
            installed: true,
        }
    }

    #[test]
    fn raw_socket_blocked_in_proot() {
        let e = evaluate(&spec(true, false), &snap(SandboxMode::TermuxProot));
        assert_eq!(e.verdict, Verdict::BlockedBySandbox);
    }

    #[test]
    fn raw_socket_ok_when_granted() {
        let mut s = snap(SandboxMode::RootedChroot);
        s.has_net_raw = true;
        assert_eq!(evaluate(&spec(true, false), &s).verdict, Verdict::Supported);
    }

    #[test]
    fn old_api_rejected() {
        let mut s = snap(SandboxMode::TermuxProot);
        s.api = 28;
        assert_eq!(evaluate(&spec(false, false), &s).verdict, Verdict::UnsupportedHw);
    }

    #[test]
    fn root_required_without_root() {
        assert_eq!(evaluate(&spec(false, true), &snap(SandboxMode::TermuxProot)).verdict, Verdict::NeedsRoot);
    }

    #[test]
    fn missing_package_is_unavailable() {
        let mut s = snap(SandboxMode::TermuxProot);
        s.installed = false;
        assert_eq!(evaluate(&spec(false, false), &s).verdict, Verdict::Unavailable);
    }
}

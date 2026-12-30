//! Hardware and OS compatibility scanning.
//!
//! Author: WeSeol-Ah

pub mod caps;
pub mod probe;
pub mod report;
pub mod sandbox;
pub mod verdict;

use std::path::Path;

use chrono::Utc;
use kc_tools::registry::Registry;

use crate::caps::Capabilities;
use crate::report::{CompatibilityReport, DeviceInfo, Recommendation};
use crate::sandbox::SandboxMode;
use crate::verdict::{evaluate, Snapshot, MAX_API, MIN_API};

const ROOTFS_PATH: &str = "/data/data/com.termux/files/usr/var/lib/proot-distro/kali";

/// Runs the full probe sweep and evaluates every registry entry.
pub async fn scan(registry: &Registry, installed: &[String]) -> CompatibilityReport {
    let arch = probe::uname("-m").await.unwrap_or_else(|| "unknown".into());
    let api = probe::getprop("ro.build.version.sdk")
        .await
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    let (ram_total, ram_avail) = probe::meminfo_kb().await.unwrap_or((0, 0));
    let caps = probe::cap_eff()
        .await
        .and_then(|h| Capabilities::parse_hex(&h))
        .unwrap_or_default();
    let sandbox = sandbox::detect();
    let host_root = probe::su_uid().await == Some(0) || sandbox.is_privileged();

    let storage_target = if Path::new(ROOTFS_PATH).exists() {
        ROOTFS_PATH
    } else if Path::new("/data").exists() {
        "/data"
    } else {
        "/"
    };

    let sandbox_label = match sandbox {
        SandboxMode::TermuxProot => "termux-proot",
        SandboxMode::RootedChroot => "rooted-chroot",
        SandboxMode::QemuGuest => "qemu-guest",
        SandboxMode::Unknown => "unknown",
    };

    let device = DeviceInfo {
        arch,
        android_release: probe::getprop("ro.build.version.release")
            .await
            .unwrap_or_else(|| "unknown".into()),
        android_api: api,
        kernel: probe::uname("-r").await.unwrap_or_else(|| "unknown".into()),
        model: probe::getprop("ro.product.model")
            .await
            .unwrap_or_else(|| "unknown".into()),
        sandbox: sandbox_label.to_string(),
        host_root,
        selinux: probe::selinux().await.unwrap_or_else(|| "unknown".into()),
        capabilities: caps.granted(),
        kvm: probe::kvm_present().await,
        usb_wifi: probe::usb_wifi_present().await,
        ram_total_mb: ram_total / 1024,
        ram_available_mb: ram_avail / 1024,
        storage_free_mb: probe::free_bytes(storage_target).await.unwrap_or(0) / 1024 / 1024,
    };

    let base_snap = Snapshot {
        api: device.android_api,
        arch: &device.arch,
        sandbox,
        host_root,
        has_net_raw: caps.has(caps::CAP_NET_RAW),
        monitor_capable: device.usb_wifi && (host_root || sandbox == SandboxMode::QemuGuest),
        installed: false,
    };

    let verdicts = registry
        .tools
        .iter()
        .map(|spec| {
            let snap = Snapshot {
                installed: installed.iter().any(|n| n == &spec.name),
                ..base_snap
            };
            evaluate(spec, &snap)
        })
        .collect();

    CompatibilityReport {
        generated_at: Utc::now(),
        device,
        verdicts,
        recommendation: Recommendation {
            min_android_api: MIN_API,
            max_tested_android_api: MAX_API,
            min_ram_mb: 2048,
            min_storage_mb: 6144,
            notes: vec![],
        },
        blockers: vec![],
    }
    .finish(&base_snap)
}

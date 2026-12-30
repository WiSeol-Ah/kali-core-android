//! Structured compatibility report and hardware/sandbox blocker evaluation.
//!
//! Author: WeSeol-Ah

use chrono::{DateTime, Utc};
use serde::Serialize;

use crate::verdict::{Snapshot, Verdict, VerdictEntry, MAX_API, MIN_API};

#[derive(Debug, Clone, Serialize)]
pub struct DeviceInfo {
    pub arch: String,
    pub android_release: String,
    pub android_api: u32,
    pub kernel: String,
    pub model: String,
    pub sandbox: String,
    pub host_root: bool,
    pub selinux: String,
    pub capabilities: Vec<String>,
    pub kvm: bool,
    pub usb_wifi: bool,
    pub ram_total_mb: u64,
    pub ram_available_mb: u64,
    pub storage_free_mb: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct Recommendation {
    pub min_android_api: u32,
    pub max_tested_android_api: u32,
    pub min_ram_mb: u64,
    pub min_storage_mb: u64,
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CompatibilityReport {
    pub generated_at: DateTime<Utc>,
    pub device: DeviceInfo,
    pub verdicts: Vec<VerdictEntry>,
    pub recommendation: Recommendation,
    pub blockers: Vec<String>,
}

impl CompatibilityReport {
    pub fn count(&self, verdict: Verdict) -> usize {
        self.verdicts.iter().filter(|v| v.verdict == verdict).count()
    }

    pub fn is_usable(&self) -> bool {
        self.blockers.is_empty()
            && self.device.arch.contains("aarch64")
            && (MIN_API..=MAX_API).contains(&self.device.android_api)
            && self.device.ram_total_mb >= 2048
            && self.device.storage_free_mb >= 4096
    }

    /// Builds the recommendation block, including hard blockers.
    pub fn finish(mut self, snap: &Snapshot<'_>) -> Self {
        self.blockers.clear();
        self.recommendation.notes.clear();

        if !self.device.arch.contains("aarch64") {
            self.blockers.push("device is not arm64".into());
        }
        if self.device.android_api < MIN_API {
            self.blockers.push(format!("Android API {} < {}", self.device.android_api, MIN_API));
        }
        if self.device.android_api > MAX_API {
            self.blockers.push(format!(
                "Android API {} is above the tested ceiling {} — expect breakage",
                self.device.android_api, MAX_API
            ));
        }
        if self.device.ram_total_mb < 2048 {
            self.blockers.push("less than 2 GB RAM; hashcat and bloodhound will thrash".into());
        }
        if self.device.storage_free_mb < 4096 {
            self.blockers.push("less than 4 GB free; rootfs plus toolset needs ~6 GB".into());
        }

        if snap.sandbox.allows_raw_sockets() {
            self.recommendation
                .notes
                .push("privileged mode: raw scans and injection available".into());
        } else {
            self.recommendation
                .notes
                .push("proot mode: force unprivileged profiles (nmap -sT, no arp-scan injection)".into());
        }

        if self.device.kvm {
            self.recommendation
                .notes
                .push("/dev/kvm detected: QEMU hardware virtualization available".into());
        }
        if self.device.usb_wifi {
            self.recommendation
                .notes
                .push("USB wireless interface detected: external monitor/injection supported".into());
        }

        self
    }
}

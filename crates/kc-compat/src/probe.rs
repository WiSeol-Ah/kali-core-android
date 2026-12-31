//! Low-level probes. Every external call is an explicit `Command`, never a shell.
//!
//! Author: WeSeol-Ah

use std::time::Duration;

use tokio::process::Command;

const PROBE_TIMEOUT: Duration = Duration::from_secs(4);

/// Runs a program and returns trimmed stdout, or `None` on spawn failure,
/// non-zero exit, or timeout.
pub async fn run(program: &str, args: &[&str]) -> Option<String> {
    let mut cmd = Command::new(program);
    cmd.args(args)
        .kill_on_drop(true)
        .env("LC_ALL", "C");

    let out = tokio::time::timeout(PROBE_TIMEOUT, cmd.output()).await.ok()?.ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (!text.is_empty()).then_some(text)
}

pub async fn getprop(key: &str) -> Option<String> {
    run("getprop", &[key]).await
}

pub async fn uname(flag: &str) -> Option<String> {
    run("uname", &[flag]).await
}

pub async fn selinux() -> Option<String> {
    run("getenforce", &[]).await
}

pub async fn uid() -> Option<u32> {
    run("id", &["-u"]).await?.parse().ok()
}

/// `su -c id -u` — succeeds only when a root manager grants a shell.
pub async fn su_uid() -> Option<u32> {
    run("su", &["-c", "id -u"]).await?.parse().ok()
}

pub async fn meminfo_kb() -> Option<(u64, u64)> {
    let raw = tokio::fs::read_to_string("/proc/meminfo").await.ok()?;
    let total = field_kb(&raw, "MemTotal:")?;
    let avail = field_kb(&raw, "MemAvailable:").unwrap_or(0);
    Some((total, avail))
}

fn field_kb(raw: &str, key: &str) -> Option<u64> {
    raw.lines()
        .find_map(|line| line.strip_prefix(key))
        .and_then(|rest| rest.split_whitespace().next())
        .and_then(|n| n.parse().ok())
}

pub async fn free_bytes(path: &str) -> Option<u64> {
    // `-P` enforces POSIX single-line output even on long Android block paths.
    let out = run("df", &["-k", "-P", path]).await?;
    let line = out.lines().last()?;
    let kb: u64 = line.split_whitespace().nth(3)?.parse().ok()?;
    Some(kb.saturating_mul(1024))
}

pub async fn cap_eff() -> Option<String> {
    let raw = tokio::fs::read_to_string("/proc/self/status").await.ok()?;
    raw.lines()
        .find_map(|line| line.strip_prefix("CapEff:"))
        .map(|v| v.trim().to_string())
}

pub async fn wifi_interfaces() -> Vec<String> {
    let Some(out) = run("iw", &["dev"]).await else {
        return Vec::new();
    };
    out.lines()
        .filter_map(|line| line.trim().strip_prefix("Interface "))
        .map(|name| name.trim().to_string())
        .collect()
}

pub async fn kvm_present() -> bool {
    tokio::fs::metadata("/dev/kvm").await.is_ok()
}

pub async fn usb_wifi_present() -> bool {
    let Ok(mut dir) = tokio::fs::read_dir("/sys/class/net").await else {
        return false;
    };
    while let Ok(Some(entry)) = dir.next_entry().await {
        let iface_path = entry.path();
        if !iface_path.join("wireless").exists() {
            continue;
        }
        // Check if the underlying device subsystem or canonical sysfs path is USB
        // (covers both `wlan1` and `wlx...` naming on Android OTG adapters).
        if let Ok(dev_target) = tokio::fs::canonicalize(iface_path.join("device")).await {
            if dev_target.to_string_lossy().contains("/usb") {
                return true;
            }
        }
        if let Ok(uevent) = tokio::fs::read_to_string(iface_path.join("device/uevent")).await {
            if uevent.contains("DEVTYPE=usb_interface") || uevent.contains("usb") {
                return true;
            }
        }
    }
    false
}

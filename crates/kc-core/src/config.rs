//! Engine execution limits, timeouts, and runtime environment configuration.
//!
//! Author: WeSeol-Ah

use std::time::Duration;

use kc_compat::sandbox::SandboxMode;

#[derive(Debug, Clone)]
pub struct EngineConfig {
    /// Jobs allowed to run at once.
    pub max_concurrency: usize,
    /// Jobs allowed to wait before submissions are rejected.
    pub queue_capacity: usize,
    /// Used when the request omits a timeout.
    pub default_timeout_secs: u64,
    /// Hard ceiling; requests above it are clamped, not rejected.
    pub max_timeout_secs: u64,
    /// `PATH` used to resolve tool binaries.
    pub path_env: String,
    pub sandbox: SandboxMode,
    /// True when `su` yields a real uid 0.
    pub host_root: bool,
    /// Extra environment passed to every child.
    pub env: Vec<(String, String)>,
}

impl Default for EngineConfig {
    fn default() -> Self {
        Self {
            max_concurrency: 2,
            queue_capacity: 16,
            default_timeout_secs: 600,
            max_timeout_secs: 3600,
            path_env: "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin:/data/data/com.termux/files/usr/bin".into(),
            sandbox: SandboxMode::Unknown,
            host_root: false,
            env: Vec::new(),
        }
    }
}

impl EngineConfig {
    pub fn sanitized(mut self) -> Self {
        self.max_concurrency = self.max_concurrency.clamp(1, 8);
        self.queue_capacity = self.queue_capacity.clamp(1, 256);
        self.max_timeout_secs = self.max_timeout_secs.clamp(1, 86_400);
        self.default_timeout_secs = self.default_timeout_secs.clamp(1, self.max_timeout_secs);
        self
    }

    /// Clamps a requested timeout into the configured window.
    pub fn timeout(&self, requested: Option<u64>) -> Duration {
        let secs = requested
            .unwrap_or(self.default_timeout_secs)
            .clamp(1, self.max_timeout_secs);
        Duration::from_secs(secs)
    }
}

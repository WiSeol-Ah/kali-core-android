//! Database row models, job lifecycle statuses, and query filters.
//!
//! Author: WeSeol-Ah

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::FromRow;

use crate::DbError;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum JobStatus {
    Queued,
    Running,
    Done,
    Failed,
    TimedOut,
    Cancelled,
    Rejected,
}

impl JobStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Running => "running",
            Self::Done => "done",
            Self::Failed => "failed",
            Self::TimedOut => "timed-out",
            Self::Cancelled => "cancelled",
            Self::Rejected => "rejected",
        }
    }

    pub fn is_terminal(self) -> bool {
        matches!(
            self,
            Self::Done | Self::Failed | Self::TimedOut | Self::Cancelled | Self::Rejected
        )
    }
}

impl std::str::FromStr for JobStatus {
    type Err = DbError;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        match raw {
            "queued" => Ok(Self::Queued),
            "running" => Ok(Self::Running),
            "done" => Ok(Self::Done),
            "failed" => Ok(Self::Failed),
            "timed-out" => Ok(Self::TimedOut),
            "cancelled" => Ok(Self::Cancelled),
            "rejected" => Ok(Self::Rejected),
            other => Err(DbError::BadStatus(other.to_string())),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NewJob {
    pub tool: String,
    pub argv: Vec<String>,
    pub sandbox: String,
    pub timeout_secs: u64,
}

#[derive(Debug, Clone, FromRow, Serialize)]
pub struct Job {
    pub id: String,
    pub tool: String,
    pub argv: String,
    pub sandbox: String,
    pub status: String,
    pub timeout_secs: i64,
    pub created_at: DateTime<Utc>,
    pub started_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
    pub exit_code: Option<i64>,
    pub attempt: i64,
    pub error: Option<String>,
}

impl Job {
    pub fn status(&self) -> Result<JobStatus, DbError> {
        self.status.parse()
    }

    pub fn argv_vec(&self) -> Vec<String> {
        serde_json::from_str(&self.argv).unwrap_or_default()
    }
}

#[derive(Debug, Clone, FromRow, Serialize)]
pub struct Run {
    pub id: String,
    pub job_id: String,
    pub attempt: i64,
    pub started_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
    pub exit_code: Option<i64>,
    pub timed_out: bool,
    pub cancelled: bool,
    pub truncated: bool,
    pub stdout_tail: String,
    pub stderr_tail: String,
}

#[derive(Debug, Clone, Default)]
pub struct RunOutcome {
    pub exit_code: Option<i32>,
    pub timed_out: bool,
    pub cancelled: bool,
    pub stdout: String,
    pub stderr: String,
    pub truncated: bool,
}

#[derive(Debug, Clone, FromRow, Serialize)]
pub struct ToolState {
    pub tool: String,
    pub installed: bool,
    pub version: Option<String>,
    pub packages: String,
    pub checked_at: DateTime<Utc>,
    pub installed_at: Option<DateTime<Utc>>,
}

impl ToolState {
    pub fn packages_vec(&self) -> Vec<String> {
        serde_json::from_str(&self.packages).unwrap_or_default()
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct JobFilter {
    pub tool: Option<String>,
    pub status: Option<JobStatus>,
    pub limit: u32,
    pub offset: u32,
}

impl Default for JobFilter {
    fn default() -> Self {
        Self {
            tool: None,
            status: None,
            limit: 50,
            offset: 0,
        }
    }
}

#[derive(Debug, Clone, Copy, FromRow, Serialize)]
pub struct Stats {
    pub queued: i64,
    pub running: i64,
    pub done: i64,
    pub failed: i64,
    pub timed_out: i64,
    pub cancelled: i64,
    pub rejected: i64,
}

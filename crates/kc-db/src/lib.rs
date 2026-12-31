//! SQLite persistence: jobs, runs, tool state.
//!
//! Author: WeSeol-Ah

pub mod model;
pub mod tail;

use std::path::Path;
use std::time::Duration;

use chrono::Utc;
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous};
use sqlx::SqlitePool;
use uuid::Uuid;

pub use model::{Job, JobFilter, JobStatus, NewJob, Run, RunOutcome, Stats, ToolState};
pub use tail::MAX_TAIL_BYTES;

#[derive(Debug, thiserror::Error)]
pub enum DbError {
    #[error("database error: {0}")]
    Sqlx(#[from] sqlx::Error),
    #[error("migration error: {0}")]
    Migrate(#[from] sqlx::migrate::MigrateError),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("unknown job status `{0}`")]
    BadStatus(String),
    #[error("job `{0}` not found")]
    NotFound(String),
    #[error("job `{0}` is already in a terminal state")]
    Finished(String),
    #[error("timeout must be greater than zero")]
    BadTimeout,
}

pub type Result<T> = std::result::Result<T, DbError>;

const BUSY_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Clone)]
pub struct Db {
    pool: SqlitePool,
}

impl Db {
    pub async fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                tokio::fs::create_dir_all(parent).await?;
            }
        }
        let options = SqliteConnectOptions::new()
            .filename(path)
            .create_if_missing(true)
            .journal_mode(SqliteJournalMode::Wal)
            .synchronous(SqliteSynchronous::Normal)
            .foreign_keys(true)
            .busy_timeout(BUSY_TIMEOUT);
        Self::from_options(options).await
    }

    pub async fn memory() -> Result<Self> {
        let options = SqliteConnectOptions::new()
            .in_memory(true)
            .foreign_keys(true)
            .busy_timeout(BUSY_TIMEOUT);
        Self::from_options(options).await
    }

    async fn from_options(options: SqliteConnectOptions) -> Result<Self> {
        let pool = SqlitePoolOptions::new()
            .max_connections(4)
            .acquire_timeout(BUSY_TIMEOUT)
            .connect_with(options)
            .await?;
        let db = Self { pool };
        db.migrate().await?;
        Ok(db)
    }

    pub async fn migrate(&self) -> Result<()> {
        sqlx::migrate!("./migrations").run(&self.pool).await?;
        Ok(())
    }

    pub async fn close(self) {
        self.pool.close().await;
    }

    // ---- jobs ----

    pub async fn create_job(&self, job: &NewJob) -> Result<String> {
        if job.timeout_secs == 0 {
            return Err(DbError::BadTimeout);
        }
        let id = Uuid::new_v4().to_string();
        let argv = serde_json::to_string(&job.argv).unwrap_or_else(|_| "[]".into());
        sqlx::query(
            "INSERT INTO jobs (id, tool, argv, sandbox, status, timeout_secs, created_at)
             VALUES (?, ?, ?, ?, 'queued', ?, ?)",
        )
        .bind(&id)
        .bind(&job.tool)
        .bind(argv)
        .bind(&job.sandbox)
        .bind(job.timeout_secs as i64)
        .bind(Utc::now())
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    pub async fn get_job(&self, id: &str) -> Result<Job> {
        sqlx::query_as::<_, Job>("SELECT * FROM jobs WHERE id = ?")
            .bind(id)
            .fetch_optional(&self.pool)
            .await?
            .ok_or_else(|| DbError::NotFound(id.to_string()))
    }

    pub async fn list_jobs(&self, filter: &JobFilter) -> Result<Vec<Job>> {
        let limit = filter.limit.clamp(1, 500) as i64;
        let offset = filter.offset as i64;
        let status = filter.status.map(|s| s.as_str());

        sqlx::query_as::<_, Job>(
            "SELECT * FROM jobs
             WHERE (?1 IS NULL OR tool = ?1)
               AND (?2 IS NULL OR status = ?2)
             ORDER BY created_at DESC
             LIMIT ?3 OFFSET ?4",
        )
        .bind(filter.tool.as_deref())
        .bind(status)
        .bind(limit)
        .bind(offset)
        .fetch_all(&self.pool)
        .await
        .map_err(Into::into)
    }

    pub async fn count_jobs(&self) -> Result<i64> {
        let row: (i64,) = sqlx::query_as("SELECT COUNT(*) FROM jobs")
            .fetch_one(&self.pool)
            .await?;
        Ok(row.0)
    }

    /// Moves a queued job to running and opens its next run row.
    pub async fn start_job(&self, id: &str) -> Result<String> {
        let job = self.get_job(id).await?;
        if job.status()?.is_terminal() {
            return Err(DbError::Finished(id.to_string()));
        }

        let mut tx = self.pool.begin().await?;
        let attempt = job.attempt + 1;
        sqlx::query(
            "UPDATE jobs SET status = 'running', started_at = COALESCE(started_at, ?), attempt = ?
             WHERE id = ?",
        )
        .bind(Utc::now())
        .bind(attempt)
        .bind(id)
        .execute(&mut *tx)
        .await?;

        let run_id = Uuid::new_v4().to_string();
        sqlx::query("INSERT INTO runs (id, job_id, attempt, started_at) VALUES (?, ?, ?, ?)")
            .bind(&run_id)
            .bind(id)
            .bind(attempt)
            .bind(Utc::now())
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(run_id)
    }

    pub async fn finish_run(&self, run_id: &str, outcome: &RunOutcome) -> Result<JobStatus> {
        let (stdout, cut_out) = tail::cap(&outcome.stdout, MAX_TAIL_BYTES);
        let (stderr, cut_err) = tail::cap(&outcome.stderr, MAX_TAIL_BYTES);
        let truncated = outcome.truncated || cut_out || cut_err;

        let status = if outcome.cancelled {
            JobStatus::Cancelled
        } else if outcome.timed_out {
            JobStatus::TimedOut
        } else if outcome.exit_code == Some(0) {
            JobStatus::Done
        } else {
            JobStatus::Failed
        };

        let mut tx = self.pool.begin().await?;
        let job_id: (String,) = sqlx::query_as("SELECT job_id FROM runs WHERE id = ?")
            .bind(run_id)
            .fetch_one(&mut *tx)
            .await?;

        sqlx::query(
            "UPDATE runs SET finished_at = ?, exit_code = ?, timed_out = ?, cancelled = ?,
                             truncated = ?, stdout_tail = ?, stderr_tail = ?
             WHERE id = ?",
        )
        .bind(Utc::now())
        .bind(outcome.exit_code)
        .bind(outcome.timed_out)
        .bind(outcome.cancelled)
        .bind(truncated)
        .bind(&stdout)
        .bind(&stderr)
        .bind(run_id)
        .execute(&mut *tx)
        .await?;

        sqlx::query("UPDATE jobs SET status = ?, finished_at = ?, exit_code = ? WHERE id = ?")
            .bind(status.as_str())
            .bind(Utc::now())
            .bind(outcome.exit_code)
            .bind(&job_id.0)
            .execute(&mut *tx)
            .await?;

        tx.commit().await?;
        Ok(status)
    }

    pub async fn reject_job(&self, id: &str, reason: &str) -> Result<()> {
        let done = sqlx::query(
            "UPDATE jobs SET status = 'rejected', finished_at = ?, error = ?
             WHERE id = ? AND status = 'queued'",
        )
        .bind(Utc::now())
        .bind(reason)
        .bind(id)
        .execute(&self.pool)
        .await?;
        if done.rows_affected() == 0 {
            return Err(DbError::NotFound(id.to_string()));
        }
        Ok(())
    }

    pub async fn get_run(&self, run_id: &str) -> Result<Run> {
        sqlx::query_as::<_, Run>("SELECT * FROM runs WHERE id = ?")
            .bind(run_id)
            .fetch_optional(&self.pool)
            .await?
            .ok_or_else(|| DbError::NotFound(run_id.to_string()))
    }

    pub async fn runs_for(&self, job_id: &str) -> Result<Vec<Run>> {
        sqlx::query_as::<_, Run>("SELECT * FROM runs WHERE job_id = ? ORDER BY attempt")
            .bind(job_id)
            .fetch_all(&self.pool)
            .await
            .map_err(Into::into)
    }

    /// Deletes terminal jobs older than `keep_days`; cascades to their runs.
    pub async fn prune(&self, keep_days: u32) -> Result<u64> {
        let cutoff = Utc::now() - chrono::Duration::days(keep_days as i64);
        let done = sqlx::query(
            "DELETE FROM jobs
             WHERE finished_at IS NOT NULL AND finished_at < ?
               AND status IN ('done','failed','timed-out','cancelled','rejected')",
        )
        .bind(cutoff)
        .execute(&self.pool)
        .await?;
        Ok(done.rows_affected())
    }

    // ---- tool state ----

    pub async fn set_tool_state(
        &self,
        tool: &str,
        installed: bool,
        version: Option<&str>,
        packages: &[String],
    ) -> Result<()> {
        let pkgs = serde_json::to_string(packages).unwrap_or_else(|_| "[]".into());
        sqlx::query(
            "INSERT INTO tool_state (tool, installed, version, packages, checked_at, installed_at)
             VALUES (?, ?, ?, ?, ?, ?)
             ON CONFLICT (tool) DO UPDATE SET
               installed = excluded.installed,
               version = excluded.version,
               packages = excluded.packages,
               checked_at = excluded.checked_at,
               installed_at = COALESCE(tool_state.installed_at, excluded.installed_at)",
        )
        .bind(tool)
        .bind(installed)
        .bind(version)
        .bind(pkgs)
        .bind(Utc::now())
        .bind(if installed { Some(Utc::now()) } else { None })
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn tool_states(&self) -> Result<Vec<ToolState>> {
        sqlx::query_as::<_, ToolState>("SELECT * FROM tool_state ORDER BY tool")
            .fetch_all(&self.pool)
            .await
            .map_err(Into::into)
    }

    pub async fn installed_tools(&self) -> Result<Vec<String>> {
        let rows: Vec<(String,)> =
            sqlx::query_as("SELECT tool FROM tool_state WHERE installed = 1")
                .fetch_all(&self.pool)
                .await?;
        Ok(rows.into_iter().map(|r| r.0).collect())
    }

    // ---- stats ----

    pub async fn stats(&self) -> Result<Stats> {
        sqlx::query_as::<_, Stats>(
            "SELECT
               COALESCE(SUM(status = 'queued'), 0)    AS queued,
               COALESCE(SUM(status = 'running'), 0)   AS running,
               COALESCE(SUM(status = 'done'), 0)      AS done,
               COALESCE(SUM(status = 'failed'), 0)    AS failed,
               COALESCE(SUM(status = 'timed-out'), 0) AS timed_out,
               COALESCE(SUM(status = 'cancelled'), 0) AS cancelled,
               COALESCE(SUM(status = 'rejected'), 0)  AS rejected
             FROM jobs",
        )
        .fetch_one(&self.pool)
        .await
        .map_err(Into::into)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn job(tool: &str) -> NewJob {
        NewJob {
            tool: tool.into(),
            argv: vec!["-sT".into(), "10.0.0.1".into()],
            sandbox: "termux-proot".into(),
            timeout_secs: 60,
        }
    }

    fn ok_run() -> RunOutcome {
        RunOutcome {
            exit_code: Some(0),
            stdout: "fine".into(),
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn creates_and_reads_job() {
        let db = Db::memory().await.expect("db");
        let id = db.create_job(&job("nmap")).await.expect("create");
        let row = db.get_job(&id).await.expect("get");
        assert_eq!(row.tool, "nmap");
        assert_eq!(row.status, "queued");
        assert_eq!(row.argv_vec(), vec!["-sT", "10.0.0.1"]);
    }

    #[tokio::test]
    async fn zero_timeout_rejected() {
        let db = Db::memory().await.expect("db");
        let mut j = job("nmap");
        j.timeout_secs = 0;
        assert!(matches!(db.create_job(&j).await, Err(DbError::BadTimeout)));
    }

    #[tokio::test]
    async fn run_lifecycle_sets_status() {
        let db = Db::memory().await.expect("db");
        let id = db.create_job(&job("nmap")).await.expect("create");
        let run = db.start_job(&id).await.expect("start");
        assert_eq!(
            db.finish_run(&run, &ok_run()).await.expect("finish"),
            JobStatus::Done
        );
        let row = db.get_job(&id).await.expect("get");
        assert_eq!(row.status, "done");
        assert_eq!(row.exit_code, Some(0));
        assert_eq!(row.attempt, 1);
    }

    #[tokio::test]
    async fn nonzero_exit_is_failure() {
        let db = Db::memory().await.expect("db");
        let id = db.create_job(&job("nmap")).await.expect("create");
        let run = db.start_job(&id).await.expect("start");
        let outcome = RunOutcome {
            exit_code: Some(2),
            ..Default::default()
        };
        assert_eq!(
            db.finish_run(&run, &outcome).await.expect("finish"),
            JobStatus::Failed
        );
    }

    #[tokio::test]
    async fn timeout_beats_exit_code() {
        let db = Db::memory().await.expect("db");
        let id = db.create_job(&job("nmap")).await.expect("create");
        let run = db.start_job(&id).await.expect("start");
        let outcome = RunOutcome {
            timed_out: true,
            exit_code: Some(137),
            ..Default::default()
        };
        assert_eq!(
            db.finish_run(&run, &outcome).await.expect("finish"),
            JobStatus::TimedOut
        );
    }

    #[tokio::test]
    async fn output_is_capped() {
        let db = Db::memory().await.expect("db");
        let id = db.create_job(&job("nmap")).await.expect("create");
        let run = db.start_job(&id).await.expect("start");
        let big = "x".repeat(MAX_TAIL_BYTES + 5000);
        let outcome = RunOutcome {
            exit_code: Some(0),
            stdout: big,
            ..Default::default()
        };
        db.finish_run(&run, &outcome).await.expect("finish");
        let stored = db.get_run(&run).await.expect("run");
        assert_eq!(stored.stdout_tail.len(), MAX_TAIL_BYTES);
        assert!(stored.truncated);
    }

    #[tokio::test]
    async fn cannot_start_finished_job() {
        let db = Db::memory().await.expect("db");
        let id = db.create_job(&job("nmap")).await.expect("create");
        let run = db.start_job(&id).await.expect("start");
        db.finish_run(&run, &ok_run()).await.expect("finish");
        assert!(matches!(db.start_job(&id).await, Err(DbError::Finished(_))));
    }

    #[tokio::test]
    async fn reject_only_from_queued() {
        let db = Db::memory().await.expect("db");
        let id = db.create_job(&job("nmap")).await.expect("create");
        db.reject_job(&id, "tool not installed")
            .await
            .expect("reject");
        assert_eq!(db.get_job(&id).await.expect("get").status, "rejected");
        assert!(db.reject_job(&id, "again").await.is_err());
    }

    #[tokio::test]
    async fn runs_cascade_on_delete() {
        let db = Db::memory().await.expect("db");
        let id = db.create_job(&job("nmap")).await.expect("create");
        db.start_job(&id).await.expect("start");
        assert_eq!(db.runs_for(&id).await.expect("runs").len(), 1);
        sqlx::query("DELETE FROM jobs WHERE id = ?")
            .bind(&id)
            .execute(&db.pool)
            .await
            .expect("del");
        assert!(db.runs_for(&id).await.expect("runs").is_empty());
    }

    #[tokio::test]
    async fn filter_and_count() {
        let db = Db::memory().await.expect("db");
        db.create_job(&job("nmap")).await.expect("a");
        db.create_job(&job("sqlmap")).await.expect("b");
        let mut filter = JobFilter::default();
        filter.tool = Some("sqlmap".into());
        assert_eq!(db.list_jobs(&filter).await.expect("list").len(), 1);
        assert_eq!(db.count_jobs().await.expect("count"), 2);
    }

    #[tokio::test]
    async fn prune_drops_old_terminal_jobs() {
        let db = Db::memory().await.expect("db");
        let id = db.create_job(&job("nmap")).await.expect("create");
        let run = db.start_job(&id).await.expect("start");
        db.finish_run(&run, &ok_run()).await.expect("finish");
        assert_eq!(db.prune(0).await.expect("prune"), 1);
        assert_eq!(db.count_jobs().await.expect("count"), 0);
    }

    #[tokio::test]
    async fn tool_state_upserts() {
        let db = Db::memory().await.expect("db");
        db.set_tool_state("nmap", true, Some("7.99"), &["nmap".into()])
            .await
            .expect("set");
        db.set_tool_state("nmap", true, Some("7.99"), &["nmap".into()])
            .await
            .expect("again");
        let states = db.tool_states().await.expect("list");
        assert_eq!(states.len(), 1);
        assert_eq!(states[0].version.as_deref(), Some("7.99"));
        assert!(states[0].installed_at.is_some());
        assert_eq!(
            db.installed_tools().await.expect("installed"),
            vec!["nmap"]
        );
    }

    #[tokio::test]
    async fn stats_aggregates() {
        let db = Db::memory().await.expect("db");
        let empty = db.stats().await.expect("empty stats");
        assert_eq!((empty.done, empty.queued), (0, 0));

        let id = db.create_job(&job("nmap")).await.expect("create");
        db.create_job(&job("sqlmap")).await.expect("queued");
        let run = db.start_job(&id).await.expect("start");
        db.finish_run(&run, &ok_run()).await.expect("finish");
        let s = db.stats().await.expect("stats");
        assert_eq!((s.done, s.queued), (1, 1));
    }

    #[test]
    fn status_roundtrip() {
        for status in [JobStatus::Queued, JobStatus::TimedOut, JobStatus::Rejected] {
            assert_eq!(status.as_str().parse::<JobStatus>().expect("parse"), status);
        }
        assert!("bogus".parse::<JobStatus>().is_err());
    }
}

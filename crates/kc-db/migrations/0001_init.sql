-- Initial SQLite schema for kali-core-android
-- Author: WeSeol-Ah

CREATE TABLE jobs (
    id           TEXT PRIMARY KEY,
    tool         TEXT NOT NULL,
    argv         TEXT NOT NULL,
    sandbox      TEXT NOT NULL,
    status       TEXT NOT NULL CHECK (status IN (
                     'queued', 'running', 'done', 'failed',
                     'timed-out', 'cancelled', 'rejected')),
    timeout_secs INTEGER NOT NULL CHECK (timeout_secs > 0),
    created_at   TEXT NOT NULL,
    started_at   TEXT,
    finished_at  TEXT,
    exit_code    INTEGER,
    attempt      INTEGER NOT NULL DEFAULT 0,
    error        TEXT
);

CREATE INDEX jobs_status_created ON jobs (status, created_at DESC);
CREATE INDEX jobs_tool ON jobs (tool);

CREATE TABLE runs (
    id          TEXT PRIMARY KEY,
    job_id      TEXT NOT NULL REFERENCES jobs (id) ON DELETE CASCADE,
    attempt     INTEGER NOT NULL,
    started_at  TEXT NOT NULL,
    finished_at TEXT,
    exit_code   INTEGER,
    timed_out   INTEGER NOT NULL DEFAULT 0,
    cancelled   INTEGER NOT NULL DEFAULT 0,
    truncated   INTEGER NOT NULL DEFAULT 0,
    stdout_tail TEXT NOT NULL DEFAULT '',
    stderr_tail TEXT NOT NULL DEFAULT '',
    UNIQUE (job_id, attempt)
);

CREATE INDEX runs_job ON runs (job_id, attempt);

CREATE TABLE tool_state (
    tool         TEXT PRIMARY KEY,
    installed    INTEGER NOT NULL DEFAULT 0,
    version      TEXT,
    packages     TEXT NOT NULL DEFAULT '[]',
    checked_at   TEXT NOT NULL,
    installed_at TEXT
);

CREATE TABLE schema_meta (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);

INSERT OR IGNORE INTO schema_meta (key, value) VALUES
    ('created_by', 'kali-core-android'),
    ('author', 'WeSeol-Ah');

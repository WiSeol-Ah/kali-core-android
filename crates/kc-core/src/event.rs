//! Real-time engine lifecycle and process output events.
//!
//! Author: WeSeol-Ah

use serde::Serialize;

use kc_db::JobStatus;
use kc_tools::spawn::Stream;

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum Event {
    Queued {
        job: String,
    },
    Started {
        job: String,
    },
    Output {
        job: String,
        stream: Stream,
        text: String,
    },
    Finished {
        job: String,
        status: JobStatus,
    },
    Rejected {
        job: String,
        reason: String,
    },
}

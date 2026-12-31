//! Tool registry, argv construction and process control.
//!
//! Author: WeSeol-Ah

pub mod args;
pub mod registry;
pub mod ring;
pub mod spawn;

pub use args::{build, ArgError};
pub use registry::{Category, ParamKind, ParamSpec, Registry, RegistryError, RunMode, ToolSpec};
pub use ring::Ring;
pub use spawn::{OutputLine, RunOutcome, SpawnError, SpawnRequest, Stream};

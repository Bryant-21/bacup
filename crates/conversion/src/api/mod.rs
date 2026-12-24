//! Typed Rust entry points: arguments and results are Rust values.

use crate::run::{OwnedRun, RunError};
use esp_authoring_core::error::EspError;

pub mod anim_text;
pub mod run;
pub mod sinks;
pub mod tools;

pub use anim_text::*;
pub use run::*;
pub use sinks::*;
pub use tools::*;

/// Error of a plain entry point: `Value` for bad arguments, `Runtime` for failures, `Esp`
/// keeps the ESP layer's own kind.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ApiError {
    #[error("{0}")]
    Value(String),
    #[error("{0}")]
    Runtime(String),
    #[error(transparent)]
    Esp(#[from] EspError),
}

pub type ApiResult<T> = Result<T, ApiError>;

impl ApiError {
    pub fn value(message: impl Into<String>) -> Self {
        Self::Value(message.into())
    }

    pub fn runtime(message: impl Into<String>) -> Self {
        Self::Runtime(message.into())
    }
}

impl From<RunError> for ApiError {
    fn from(error: RunError) -> Self {
        Self::Runtime(format!("{error}"))
    }
}

fn conversion_worker_count(owned: &OwnedRun) -> Result<usize, RunError> {
    owned.with(|run| {
        Ok::<usize, RunError>(crate::worker_pool::normalized_worker_count(
            run.config.conversion_workers,
        ))
    })
}

fn with_conversion_worker_pool<R: Send>(
    owned: &OwnedRun,
    label: &'static str,
    operation: impl FnOnce() -> Result<R, RunError> + Send,
) -> Result<R, RunError> {
    let workers = conversion_worker_count(owned)?;
    crate::worker_pool::install(Some(workers), operation)
        .map_err(|err| RunError::InvalidConfig(format!("{label}: rayon pool error: {err}")))?
}

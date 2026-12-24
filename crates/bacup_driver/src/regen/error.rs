use std::io;

use crate::unified::UnifiedError;

/// `Cancelled` is the cooperative stop from the run's cancel flag.
#[derive(Debug, thiserror::Error)]
pub enum RegenError {
    #[error("io: {0}")]
    Io(#[from] io::Error),
    #[error("invalid: {0}")]
    Invalid(String),
    #[error("not found: {0}")]
    NotFound(String),
    #[error(transparent)]
    Unified(#[from] UnifiedError),
    #[error(transparent)]
    Build(#[from] mk_build::BuildError),
    #[error("native: {0}")]
    Native(String),
    #[error("cancelled")]
    Cancelled,
}

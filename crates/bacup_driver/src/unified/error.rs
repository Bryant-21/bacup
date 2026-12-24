use std::io;

#[derive(Debug, thiserror::Error)]
pub enum UnifiedError {
    #[error("cancelled: {0}")]
    Cancelled(String),
    #[error("phase {label} failed: {msg}")]
    Phase { label: String, msg: String },
    #[error("native: {0}")]
    Native(String),
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error("invalid: {0}")]
    Invalid(String),
    #[error("asset track: {0}")]
    AssetTrack(String),
    /// A stage-graph failure that is not a body's own error (an undeclared input, a bad graph).
    #[error(transparent)]
    Stage(#[from] regen_core::StageError),
}

pub type UnifiedResult<T> = Result<T, UnifiedError>;

impl UnifiedError {
    pub fn message(&self) -> String {
        match self {
            Self::Cancelled(msg) | Self::Native(msg) | Self::Invalid(msg) | Self::AssetTrack(msg) => msg.clone(),
            Self::Phase { msg, .. } => msg.clone(),
            Self::Io(err) => err.to_string(),
            Self::Stage(err) => err.to_string(),
        }
    }
}

use conversion_native::phase::PhaseError;

#[derive(Debug, thiserror::Error)]
pub enum AssetPhaseError {
    #[error("bad input: {0}")]
    BadInput(String),
    #[error("missing target: {0}")]
    MissingTarget(&'static str),
    #[error(transparent)]
    Phase(#[from] PhaseError),
    #[error("native run: {0}")]
    Run(String),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error("cancelled")]
    Cancelled,
}

use thiserror::Error;

#[derive(Debug, Error)]
pub enum RenderError {
    #[error("no wgpu adapter found")]
    NoAdapter,
    #[error("wgpu device request failed: {0}")]
    Device(String),
    #[error("{0}")]
    Asset(String),
}

pub type Result<T> = std::result::Result<T, RenderError>;

type Source = Box<dyn std::error::Error + Send + Sync>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0}")]
    InvalidData(String),
    #[error("{0}")]
    Missing(String),
    #[error("{0}")]
    Poisoned(String),
    #[error("{0}")]
    External(Source),
}

impl Error {
    pub fn external(source: impl Into<Source>) -> Self {
        Self::External(source.into())
    }
}

impl From<String> for Error {
    fn from(message: String) -> Self {
        Self::InvalidData(message)
    }
}

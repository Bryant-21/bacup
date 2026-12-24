use std::error::Error;

type Source = std::sync::Arc<dyn Error + Send + Sync>;
type BoxSource = Box<dyn Error + Send + Sync>;

#[derive(Clone, Debug)]
pub enum ConversionError {
    InvalidData(String),
    Missing(String),
    Unsupported(String),
    Conflict(String),
    // A PoisonError owns a guard that cannot cross a worker boundary.
    Poisoned(String),
    MissingHost,
    Cancelled,
    CompileTimeout,
    ShortHavokInput { path: std::path::PathBuf },
    Io(std::sync::Arc<std::io::Error>),
    Json(std::sync::Arc<serde_json::Error>),
    Esp(esp_authoring_core::error::EspError),
    Context { message: String, source: Source },
    External(Source),
}

impl std::fmt::Display for ConversionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidData(message)
            | Self::Missing(message)
            | Self::Unsupported(message)
            | Self::Conflict(message)
            | Self::Poisoned(message)
            | Self::Context { message, .. } => f.write_str(message),
            Self::MissingHost => f.write_str("this world has no host"),
            Self::Cancelled => f.write_str("cancelled"),
            Self::CompileTimeout => f.write_str("compile_timeout"),
            Self::ShortHavokInput { path } => write!(
                f,
                "{}: invalid input: Havok data must contain at least 64 bytes",
                path.display()
            ),
            Self::Io(error) => write!(f, "{error}"),
            Self::Json(error) => write!(f, "{error}"),
            Self::Esp(error) => write!(f, "{error}"),
            Self::External(error) => write!(f, "{error}"),
        }
    }
}

impl Error for ConversionError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Io(error) => Some(error.as_ref()),
            Self::Json(error) => Some(error.as_ref()),
            Self::Esp(error) => Some(error),
            Self::Context { source, .. } | Self::External(source) => Some(source.as_ref()),
            _ => None,
        }
    }
}

impl ConversionError {
    pub fn context(message: String, source: impl Into<BoxSource>) -> Self {
        Self::Context {
            message,
            source: source.into().into(),
        }
    }

    pub fn external(source: impl Into<BoxSource>) -> Self {
        let source = match source.into().downcast::<Self>() {
            Ok(error) => return *error,
            Err(source) => source,
        };
        let source = match source.downcast::<std::io::Error>() {
            Ok(error) => return Self::from(*error),
            Err(source) => source,
        };
        let source = match source.downcast::<serde_json::Error>() {
            Ok(error) => return Self::from(*error),
            Err(source) => source,
        };
        match source.downcast::<esp_authoring_core::error::EspError>() {
            Ok(error) => Self::from(*error),
            Err(source) => Self::External(source.into()),
        }
    }
}

impl serde::Serialize for ConversionError {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_string())
    }
}

impl From<std::io::Error> for ConversionError {
    fn from(error: std::io::Error) -> Self {
        Self::Io(std::sync::Arc::new(error))
    }
}

impl From<serde_json::Error> for ConversionError {
    fn from(error: serde_json::Error) -> Self {
        Self::Json(std::sync::Arc::new(error))
    }
}

impl From<esp_authoring_core::error::EspError> for ConversionError {
    fn from(error: esp_authoring_core::error::EspError) -> Self {
        Self::Esp(error)
    }
}

// Service APIs outside conversion still return strings.
impl From<String> for ConversionError {
    fn from(message: String) -> Self {
        Self::external(message)
    }
}

impl From<&str> for ConversionError {
    fn from(message: &str) -> Self {
        Self::InvalidData(message.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn external_errors_keep_their_kind_and_serialize_as_diagnostics() {
        let error =
            ConversionError::external(std::io::Error::from(std::io::ErrorKind::UnexpectedEof));
        assert!(matches!(error, ConversionError::Io(_)));
        assert_eq!(
            error
                .source()
                .unwrap()
                .downcast_ref::<std::io::Error>()
                .unwrap()
                .kind(),
            std::io::ErrorKind::UnexpectedEof
        );
        let diagnostic = error.to_string();
        assert_eq!(
            serde_json::to_string(&error).unwrap(),
            serde_json::to_string(&diagnostic).unwrap()
        );
        let forwarded = ConversionError::external(error);
        assert!(matches!(forwarded, ConversionError::Io(_)));
        let parse = ConversionError::external("invalid".parse::<u32>().unwrap_err());
        assert!(parse.source().unwrap().is::<std::num::ParseIntError>());
    }
}

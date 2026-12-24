use crate::ids::SigCode;

#[derive(Debug)]
pub enum RecordReadError {
    InvalidFormKey(String),
    NotFound(String),
    UnknownSignature(SigCode),
    SchemaMismatch {
        sig: SigCode,
        subrec: String,
        reason: String,
    },
    Decode(DecodeError),
}

impl std::fmt::Display for RecordReadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidFormKey(s) => write!(f, "invalid form key: {s}"),
            Self::NotFound(s) => write!(f, "record not found: {s}"),
            Self::UnknownSignature(sig) => write!(f, "unknown record signature: {}", sig.as_str()),
            Self::SchemaMismatch {
                sig,
                subrec,
                reason,
            } => {
                write!(f, "schema mismatch for {}/{subrec}: {reason}", sig.as_str())
            }
            Self::Decode(e) => write!(f, "decode error: {e}"),
        }
    }
}

impl std::error::Error for RecordReadError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Decode(e) => Some(e),
            _ => None,
        }
    }
}

#[derive(Debug)]
pub enum DecodeError {
    UnknownCodec(String),
    Truncated { expected: usize, got: usize },
    MalformedString(String),
    UnresolvableFormId(u32),
}

impl std::fmt::Display for DecodeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnknownCodec(name) => write!(f, "unknown codec: {name:?}"),
            Self::Truncated { expected, got } => {
                write!(f, "truncated: expected {expected} bytes, got {got}")
            }
            Self::MalformedString(s) => write!(f, "malformed string: {s}"),
            Self::UnresolvableFormId(id) => write!(f, "unresolvable form_id: 0x{id:08X}"),
        }
    }
}

impl std::error::Error for DecodeError {}

#[derive(Debug)]
pub enum ConfigError {
    MapFileMissing(std::path::PathBuf),
    MapFileMalformed {
        path: std::path::PathBuf,
        source: String,
    },
    UnknownTransform(String),
}

impl std::fmt::Display for ConfigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::MapFileMissing(p) => write!(f, "translation map file missing: {}", p.display()),
            Self::MapFileMalformed { path, source } => {
                write!(
                    f,
                    "translation map malformed at {}: {source}",
                    path.display()
                )
            }
            Self::UnknownTransform(name) => write!(f, "unknown transform: {name:?}"),
        }
    }
}

impl std::error::Error for ConfigError {}

#[derive(Debug)]
pub enum WriteError {
    InvalidHandle(u64),
    UnknownSignature(SigCode),
    UnknownSubrecord {
        record_sig: SigCode,
        subrec_sig: String,
    },
    TypeMismatch {
        field: String,
        expected: String,
        got: String,
    },
    EncodeFailure(String),
    InsertFailure(String),
}

impl std::fmt::Display for WriteError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidHandle(id) => write!(f, "invalid plugin handle: {id}"),
            Self::UnknownSignature(sig) => {
                write!(f, "unknown record signature: {}", sig.as_str())
            }
            Self::UnknownSubrecord {
                record_sig,
                subrec_sig,
            } => {
                write!(
                    f,
                    "unknown subrecord {subrec_sig:?} in record {}",
                    record_sig.as_str()
                )
            }
            Self::TypeMismatch {
                field,
                expected,
                got,
            } => {
                write!(
                    f,
                    "type mismatch for field {field:?}: expected {expected}, got {got}"
                )
            }
            Self::EncodeFailure(msg) => write!(f, "encode failure: {msg}"),
            Self::InsertFailure(msg) => write!(f, "insert failure: {msg}"),
        }
    }
}

impl std::error::Error for WriteError {}

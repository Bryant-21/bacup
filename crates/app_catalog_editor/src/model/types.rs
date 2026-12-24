use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

use crate::schema::{SchemaError, SchemaRegistry, load_envelope, load_schemas, resolve_ref};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MasterInfo {
    pub name: String,
    pub path: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    pub feature: String,
    pub section: Option<String>,
    pub key: Option<String>,
    pub message: String,
    /// False: a master's file is unreadable or a FormKey is unknown; the author's save is unaffected.
    pub blocking: bool,
}

impl Problem {
    pub(crate) fn new(feature: &str, section: Option<&str>, key: Option<&str>, message: String, blocking: bool) -> Self {
        Self { feature: feature.to_owned(), section: section.map(str::to_owned), key: key.map(str::to_owned), message, blocking }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Inherited,
    Added,
    Overridden,
    Removed,
}

impl Status {
    pub fn as_str(self) -> &'static str {
        match self {
            Status::Inherited => "inherited",
            Status::Added => "added",
            Status::Overridden => "overridden",
            Status::Removed => "removed",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub key: String,
    pub entry: Value,
    pub source: String,
    pub status: Status,
    pub inherited: Option<Value>,
    /// The master plugin the inherited entry comes from; empty when the author added it.
    pub origin: String,
}

/// One schema-declared (or otherwise present) setting: `source` is the plugin it comes from, empty when unset.
#[derive(Debug, Clone, PartialEq)]
pub struct Setting {
    pub name: String,
    pub value: Value,
    pub source: String,
    pub yours: bool,
}

#[derive(Debug, Clone)]
pub struct Layer {
    pub plugin: String,
    pub path: PathBuf,
    pub doc: Map<String, Value>,
}

#[derive(Debug, Clone, thiserror::Error)]
#[error("{message}")]
pub struct CatalogSaveError {
    pub message: String,
    pub problems: Vec<Problem>,
}

impl CatalogSaveError {
    pub(crate) fn new(message: String) -> Self {
        Self { message, problems: Vec::new() }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ModelError {
    #[error("{0} has no such section or feature")]
    NoSuchName(String),
    #[error("{0} is read-only")]
    ReadOnly(String),
    #[error("{0} is a map: map_key is required")]
    MapKeyRequired(String),
    #[error("{section} entry needs one of its key fields {fields:?}")]
    NeedsKey { section: String, fields: Vec<String> },
    #[error("{section}: no entry {key:?}")]
    NoEntry { section: String, key: String },
    #[error("{0} is not a plugin")]
    NotAPlugin(String),
    #[error(transparent)]
    Schema(#[from] SchemaError),
    #[error("{0}")]
    Io(String),
}

pub struct Schemas {
    pub by_feature: BTreeMap<String, Value>,
    pub envelope: Value,
    pub registry: SchemaRegistry,
}

impl Schemas {
    pub fn new(by_feature: BTreeMap<String, Value>, envelope: Value) -> Result<Self, SchemaError> {
        let registry = SchemaRegistry::new(&by_feature, &envelope)?;
        Ok(Self { by_feature, envelope, registry })
    }

    pub fn load(directory: &Path) -> Result<Self, SchemaError> {
        Self::new(load_schemas(directory)?, load_envelope(directory)?)
    }

    /// `resolve_ref`, falling back to the node itself when the reference is broken.
    pub(crate) fn resolve(&self, schema: &Value, node: &Value) -> Value {
        resolve_ref(schema, &self.envelope, node).unwrap_or_else(|_| node.clone())
    }
}

//! The legacy PACK preflight's run options. The preflight itself is `conv_rules_legacy::translate::preflight`.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LegacyPackOriginRow {
    pub merged_form_key: String,
    pub source_game: String,
    pub source_plugin: String,
    pub source_form_key: String,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LegacyPackExpectedCounts {
    pub fnv: usize,
    pub fo3: usize,
}

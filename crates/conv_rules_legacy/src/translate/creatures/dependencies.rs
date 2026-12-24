//! Every `CREA` winner's runtime-record closure, each record's lowering readiness, and the registry the run turns into lane
//! C's admissions.

pub use conv_rigs::{CreatureDegradationReceipt, CreatureFallbackDisposition};
use serde::{Deserialize, Serialize};

use super::catalog::{CreatureProvenance, LegacyCreatureGame, StableFormKey};

pub const FNV_FO3_CREATURE_DEPENDENCY_SCHEMA_VERSION: u32 = 4;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "disposition", rename_all = "snake_case")]
pub enum PairRecordLoweringDisposition {
    Ready { mechanism: String },
    Consumed { mechanism: String },
    Blocked { reason_codes: Vec<String> },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "resolution", rename_all = "snake_case")]
pub enum DependencyReferenceResolution {
    Followed { signature: String },
    OutOfRuntimeScope { signature: String },
    TargetIntrinsic { signature: String, mapped_target: StableFormKey },
    MissingSourceRecord,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DependencyReferenceReceipt {
    pub target: StableFormKey,
    pub source_locators: Vec<String>,
    pub resolution: DependencyReferenceResolution,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeDependencyRecordReceipt {
    pub source: StableFormKey,
    pub signature: String,
    pub provenance: CreatureProvenance,
    pub lowering: PairRecordLoweringDisposition,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub degradations: Vec<CreatureDegradationReceipt>,
    pub references: Vec<DependencyReferenceReceipt>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AmmoEffectFoldChannel {
    Damage,
    Spread,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AmmoEffectFoldOperation {
    Add,
    Multiply,
    Subtract,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct AmmoEffectOwnerFoldReceipt {
    pub source_effect: StableFormKey,
    pub source_ammo: StableFormKey,
    pub consuming_weapon: StableFormKey,
    pub rcil_locator: String,
    pub ammo_locator: String,
    pub channel: AmmoEffectFoldChannel,
    pub operation: AmmoEffectFoldOperation,
    pub value_bits: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(tag = "reason", rename_all = "snake_case")]
pub enum CreatureDependencyBlocker {
    MissingSourceRecord { source: StableFormKey },
    LoweringUnavailable { source: StableFormKey, signature: String, reason_code: String },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreatureDependencyCandidateReceipt {
    pub source: StableFormKey,
    pub provenance: CreatureProvenance,
    pub dependency_seed_form_keys: Vec<StableFormKey>,
    pub closure_form_keys: Vec<StableFormKey>,
    pub ammo_effect_folds: Vec<AmmoEffectOwnerFoldReceipt>,
    pub blockers: Vec<CreatureDependencyBlocker>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FnvFo3CreatureDependencyRegistry {
    pub schema_version: u32,
    pub candidates: Vec<CreatureDependencyCandidateReceipt>,
    pub records: Vec<RuntimeDependencyRecordReceipt>,
    pub winning_creatures: usize,
    pub ready_candidates: usize,
    pub blocked_candidates: usize,
    pub content_hash_blake3: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LegacyPluginLoadOrder {
    pub game: LegacyCreatureGame,
    pub source_plugin: String,
    pub source_master_names: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CreatureDependencyError {
    UnresolvedPlugin,
    WinnerCollision { record: StableFormKey, precedence: u32, first_plugin: String, second_plugin: String },
    InvalidRegistry(String),
    HashMismatch { expected: String, actual: String },
    Serialization(String),
    DuplicateSourceLoadOrder { game: LegacyCreatureGame, source_plugin: String },
}

impl std::fmt::Display for CreatureDependencyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnresolvedPlugin => write!(f, "record FormKey uses an unresolved plugin symbol"),
            Self::WinnerCollision { record, precedence, first_plugin, second_plugin } => {
                write!(f, "winning-record collision for {record} at precedence {precedence}: {first_plugin} and {second_plugin}")
            }
            Self::InvalidRegistry(d) => write!(f, "creature dependency registry is invalid: {d}"),
            Self::HashMismatch { expected, actual } => write!(f, "creature dependency content hash mismatch: expected {expected}, actual {actual}"),
            Self::Serialization(d) => write!(f, "creature dependency evidence is not JSON-serializable: {d}"),
            Self::DuplicateSourceLoadOrder { game, source_plugin } => write!(f, "duplicate source load-order evidence for {source_plugin} ({game:?})"),
        }
    }
}

impl std::error::Error for CreatureDependencyError {}

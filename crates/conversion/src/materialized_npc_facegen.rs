use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// The record-stage decision naming a vanilla Starfield face a converted FO4 NPC wears (a JSON [`FacegenAlias`]).
pub use conv_rules_starfield::fo4_starfield::npc::FACEGEN_ALIAS as STARFIELD_FACEGEN_ALIAS;

pub const MATERIALIZED_NPC_FACEGEN_MANIFEST: &str = ".bacup/materialized_npc_facegen.json";

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct FacegenAlias {
    pub source_plugin: String,
    pub source_local: u32,
    pub target_plugin: String,
    pub target_local: u32,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct FacegenAliasManifest {
    pub aliases: Vec<FacegenAlias>,
    #[serde(default)]
    pub materializations: Vec<MaterializedNpcEntry>,
    #[serde(default)]
    pub template_lists: BTreeMap<String, String>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct MaterializedNpcEntry {
    pub source_actor_plugin: String,
    pub source_actor_local: u32,
    pub traits_source_plugin: String,
    pub traits_source_local: u32,
    pub clone_local: u32,
}

pub fn manifest_path(mod_path: &Path) -> PathBuf {
    mod_path.join(MATERIALIZED_NPC_FACEGEN_MANIFEST)
}

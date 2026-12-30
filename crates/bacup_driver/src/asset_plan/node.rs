//! Plan nodes: one asset stage each, carrying the typed params its phase reads. JSON exists only
//! where a node becomes the phase's [`PlanStage`].

use conversion_native::phase::PhaseId;
use conversion_native::phase::asset_stage::PlanStage;
use conversion_native::terrain_textures::manifest::TerrainTextureJob;
use serde::Serialize;
use serde_json::Value;

use crate::asset_phases::params::havok::HavokParams;
use crate::asset_phases::params::materials::MaterialsParams;
use crate::asset_phases::params::nifs::{NifEntry, NifParams};
use crate::asset_phases::params::postprocess::PostprocessParams;
use crate::asset_phases::params::textures::TextureParams;
use crate::asset_phases::nif_options::NifSkinOptions;

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct SourceFile {
    pub source_path: String,
    pub resolved_path: String,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct SoundParams {
    pub sound_paths: Vec<SourceFile>,
}

/// `convert_nifs_v2`.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct NifStageParams {
    #[serde(flatten)]
    pub nifs: NifParams,
    /// Skyrim sources write their generated BGSMs here.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bgsm_output_dir: Option<String>,
}

/// `convert_gamebryo_nifs`.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct GamebryoNifParams {
    pub nif_paths: Vec<NifEntry>,
    pub material_out_rel: String,
    pub capture_source_texture_refs: bool,
    /// Source ADDN index -> converted index; NIF `AddOnNode<n>` names otherwise hit FO4's own nodes.
    pub addon_index_map: std::collections::BTreeMap<String, i64>,
    #[serde(flatten)]
    pub skin: Option<NifSkinOptions>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct StarfieldMeshEntry {
    pub nif_rel: String,
    pub resolved_path: String,
    /// Weapon default-build part NIFs attached to `resolved_path` before conversion.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub parts: Vec<String>,
    /// Weapon magazine node the grip's reload moves.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub magazine: Option<String>,
    /// A DOOR model: `starfield_meshes` also writes its rig and `Open`/`Close` clips.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub door: bool,
    /// `[key, override]` `.mat` paths (no `materials\` root) baked into the shapes' materials.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub material_swaps: Vec<(String, String)>,
}

/// FO4 actor folders (`meshes/actors/<dir>`) whose creature rig and clips `starfield_animations` writes.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct StarfieldAnimationParams {
    pub creatures: Vec<String>,
}

/// starfield:fo4 native creature families (`{actor_dir, attack_events}`) `starfield_creatures` converts.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct StarfieldCreatureParams {
    pub creatures: Vec<Value>,
}

/// starfield:fo4 baked faces and head parts (`starfield_facegen`), with the NIF stage's skin options.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct StarfieldFacegenParams {
    pub faces: Vec<Value>,
    pub parts: Vec<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_skeleton: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub translation_maps_dir: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct StarfieldMeshParams {
    pub nifs: Vec<StarfieldMeshEntry>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct StarfieldMaterialEntry {
    /// Keeps its `materials/` prefix (the MaterialID CRC input).
    pub bgsm_rel: String,
    pub resolved_path: String,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct StarfieldMaterialParams {
    pub materials: Vec<StarfieldMaterialEntry>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct StarfieldTextureParams {
    pub texture_sets: Vec<Value>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct TextureStageParams {
    #[serde(flatten)]
    pub textures: TextureParams,
    pub convert_all: bool,
    /// Listed (legacy-source) mode: the NIFs whose texture references the phase follows.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub nif_paths: Option<Vec<SourceFile>>,
    /// FNV/FO3: textures the records name that the source does not have; the phase puts something in their place.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub missing: Vec<String>,
    /// Convert-all mode: the terrain texture bundles.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub terrain_jobs: Option<Vec<TerrainTextureJob>>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct MaterialStageParams {
    #[serde(flatten)]
    pub materials: MaterialsParams,
    pub convert_all: bool,
    /// The texture stage copies every source texture, so materials ship none of their own.
    pub textures_copied: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct HavokStageParams {
    #[serde(flatten)]
    pub havok: HavokParams,
    pub convert_all: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct NoParams {}

/// FaceGen copies `copy_materialized_facegen` makes beside its manifest's.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct FacegenParams {
    pub aliases: Vec<conversion_native::materialized_npc_facegen::FacegenAlias>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(untagged)]
pub enum NodeParams {
    Sounds(SoundParams),
    Nifs(NifStageParams),
    GamebryoNifs(GamebryoNifParams),
    StarfieldAnimations(StarfieldAnimationParams),
    StarfieldCreatures(StarfieldCreatureParams),
    StarfieldFacegen(StarfieldFacegenParams),
    StarfieldMeshes(StarfieldMeshParams),
    Textures(TextureStageParams),
    Materials(MaterialStageParams),
    StarfieldMaterials(StarfieldMaterialParams),
    StarfieldTextures(StarfieldTextureParams),
    Havok(HavokStageParams),
    Postprocess(PostprocessParams),
    Facegen(FacegenParams),
    None(NoParams),
}

#[derive(Clone, Debug, PartialEq)]
pub struct PlanNode {
    pub phase: PhaseId,
    pub run_id: u64,
    pub source_extracted_dir: String,
    pub target_extracted_dir: Option<String>,
    pub target_data_dir: Option<String>,
    pub params: NodeParams,
    pub after: Vec<PhaseId>,
}

impl PlanNode {
    pub fn new(phase: PhaseId, run_id: u64, source_extracted_dir: &str, params: NodeParams) -> Self {
        Self {
            phase,
            run_id,
            source_extracted_dir: source_extracted_dir.into(),
            target_extracted_dir: None,
            target_data_dir: None,
            params,
            after: Vec::new(),
        }
    }

    pub fn after(mut self, phases: &[PhaseId]) -> Self {
        self.after = phases.to_vec();
        self
    }

    pub fn with_target_dirs(mut self, target_extracted_dir: Option<String>, target_data_dir: Option<String>) -> Self {
        self.target_extracted_dir = target_extracted_dir;
        self.target_data_dir = target_data_dir;
        self
    }
}

/// The wave's stages, each chained behind the previous one (waves run serially).
pub fn plan_stages(nodes: &[PlanNode], mod_path: &str) -> Vec<PlanStage> {
    let mut previous: Option<PhaseId> = None;
    nodes
        .iter()
        .map(|node| {
            let mut after: Vec<String> = node.after.iter().map(|a| a.name().to_string()).collect();
            if let Some(prev) = previous.filter(|prev| !node.after.contains(prev)) {
                after.push(prev.name().to_string());
            }
            previous = Some(node.phase);
            PlanStage {
                phase: node.phase.name().to_string(),
                run_id: node.run_id,
                mod_path: mod_path.to_string(),
                source_extracted_dir: node.source_extracted_dir.clone(),
                target_extracted_dir: node.target_extracted_dir.clone(),
                target_data_dir: node.target_data_dir.clone(),
                params: serde_json::to_value(&node.params).expect("plan params serialize"),
                after,
            }
        })
        .collect()
}

use std::path::{Path, PathBuf};

use serde::Serialize;

use super::namespace::AssetEnv;

const TARGET_SKELETON: &str = "meshes/actors/character/characterassets/skeleton.nif";
pub(crate) const FIRST_PERSON_SKELETON: &str = "meshes/actors/character/_1stperson/characterassets/skeleton.nif";
const AUTO_SKIN_REFERENCE_BODY: &str = "meshes/actors/character/characterassets/malebody.nif";
const FIRST_PERSON_REFERENCE: &str = "meshes/actors/character/characterassets/1stpersonmalebody.nif";

/// `default_translation_maps_dir` is `native_translation_maps_dir()`, supplied by the caller.
#[derive(Clone, Debug)]
pub struct NifSkinInputs {
    pub translation_maps_dir: Option<PathBuf>,
    pub target_skeleton: Option<PathBuf>,
    pub auto_skin_reference_body: Option<PathBuf>,
    pub first_person_reference: Option<PathBuf>,
    pub emit_first_person: bool,
    pub morph_weight_cap: f64,
    pub default_translation_maps_dir: PathBuf,
}

impl NifSkinInputs {
    pub fn new(default_translation_maps_dir: PathBuf) -> Self {
        Self {
            translation_maps_dir: None,
            target_skeleton: None,
            auto_skin_reference_body: None,
            first_person_reference: None,
            emit_first_person: false,
            morph_weight_cap: 0.5,
            default_translation_maps_dir,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct NifSkinOptions {
    pub translation_maps_dir: String,
    pub emit_first_person: bool,
    pub morph_weight_cap: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_skeleton: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auto_skin_reference_body: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub first_person_reference: Option<String>,
}

fn path_text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// The target store first (a miss is not proof of absence),
/// then the extracted directory on disk.
pub(crate) fn resolve_target_extract_nif(env: &AssetEnv, relative_path: &str) -> Option<PathBuf> {
    if let Some(found) = env.target_store.and_then(|store| store.resolve(relative_path)) {
        return Some(found);
    }
    let dir = env.ctx.target_extracted_dir.as_deref().filter(|dir| !dir.as_os_str().is_empty())?;
    let candidate = dir.join(relative_path);
    source_vfs::is_file(&candidate).then_some(candidate)
}

/// `None` means no options apply.
pub fn resolve_nif_conversion_options(env: &AssetEnv, inputs: &NifSkinInputs) -> Option<NifSkinOptions> {
    let source_game = env.ctx.source_game.as_str();
    let target_game = env.ctx.target_game.as_str();
    let skin_options_requested = inputs.translation_maps_dir.is_some()
        || inputs.auto_skin_reference_body.is_some()
        || inputs.first_person_reference.is_some()
        || inputs.emit_first_person
        || inputs.morph_weight_cap != 0.5;
    let default_skin_conversion = target_game == "fo4" && matches!(source_game, "fnv" | "fo3" | "oblivion" | "skyrimse" | "starfield");
    if !skin_options_requested && !default_skin_conversion {
        return None;
    }

    let translation_maps_dir =
        inputs.translation_maps_dir.clone().unwrap_or_else(|| inputs.default_translation_maps_dir.clone());
    let mut target_skeleton = inputs.target_skeleton.clone();
    let mut auto_skin_reference_body = inputs.auto_skin_reference_body.clone();
    let mut first_person_reference = inputs.first_person_reference.clone();
    // Not gated on skin_options_requested: a default legacy regen needs its translated binds
    // reposed onto the FO4 rest pose.
    if target_game == "fo4" && target_skeleton.is_none() {
        // The retarget reads the body, heads, hands and Pip-Boy beside it from the same archive mount.
        target_skeleton = resolve_target_extract_nif(env, TARGET_SKELETON);
    }
    if target_game == "fo4" && skin_options_requested {
        if auto_skin_reference_body.is_none() {
            auto_skin_reference_body = resolve_target_extract_nif(env, AUTO_SKIN_REFERENCE_BODY);
        }
        if first_person_reference.is_none() {
            first_person_reference = resolve_target_extract_nif(env, FIRST_PERSON_REFERENCE);
        }
    }
    // FNV/FO3 armour has no 1st-person meshes; FO4 ARMAs need one (`MOD4`), cut from the 3rd-person
    // outfit by `convert_gamebryo_nifs`. Not a "requested" option: it must not pull in auto-skin.
    let legacy_first_person = target_game == "fo4" && matches!(source_game, "fnv" | "fo3" | "oblivion");
    Some(NifSkinOptions {
        translation_maps_dir: path_text(&translation_maps_dir),
        emit_first_person: inputs.emit_first_person || legacy_first_person,
        morph_weight_cap: inputs.morph_weight_cap,
        target_skeleton: target_skeleton.as_deref().map(path_text),
        auto_skin_reference_body: auto_skin_reference_body.as_deref().map(path_text),
        first_person_reference: first_person_reference.as_deref().map(path_text),
    })
}

use std::collections::BTreeMap;

use serde::Serialize;
use serde_json::Value;

use crate::assets::normalize_asset_source_path;
use crate::assets::weapon_attachment_surgery::is_fnv_source;
use crate::assets::weapon_report::MetadataRow;
use crate::model::models::AssetRef;

use crate::asset_phases::error::AssetPhaseError;
use crate::asset_phases::namespace::{AssetEnv, nif_material_namespace};
use crate::asset_phases::nif_options::{FIRST_PERSON_SKELETON, NifSkinInputs, NifSkinOptions, resolve_nif_conversion_options, resolve_target_extract_nif};
use crate::asset_phases::nif_params::{
    WeaponRoles, armor_cloth_companions, armor_model_roles, first_person_model_path, weapon_model_key,
};

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct NifEntry {
    pub source_path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub movable_world_model: Option<bool>,
    pub resolved_path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output_subpath: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub asset_namespace: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub material_namespace: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workshop_wire_point: Option<[f64; 3]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub weapon_role: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub cloth_companions: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_skeleton: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub strip_cloth: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub oblivion_ground_model: Option<bool>,
    /// starfield:fo4: the base record's animation graph, `{"rig", "animations"}` under `Data\Meshes`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub starfield_animation: Option<Value>,
    /// starfield:fo4: the weapon animation subfolder whose clips play on this receiver (from its WEAP).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub starfield_weapon_animation: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct NifParams {
    pub source_game: String,
    pub target_game: String,
    pub asset_prefix: String,
    pub nif_paths: Vec<NifEntry>,
    pub skip_existing: bool,
    pub addon_index_map: BTreeMap<String, i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub conversion_workers: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub disable_collision_memo: Option<bool>,
    #[serde(flatten)]
    pub skin: Option<NifSkinOptions>,
}

/// A `fo76_misc_static_model_variant` conversion decision (`kind` and the JSON `message`).
#[derive(Clone, Copy, Debug)]
pub struct DecisionView<'a> {
    pub kind: &'a str,
    pub message: &'a str,
}

/// Orchestrator state the params read beyond `AssetEnv`.
pub struct NifBuildInputs<'a> {
    pub decisions: &'a [DecisionView<'a>],
    pub weapon_metadata_rows: &'a [MetadataRow],
    pub skin: &'a NifSkinInputs,
}

/// source key -> output subpath of the static (cloth-stripped) variant.
pub fn fo76_misc_static_model_variants(env: &AssetEnv, decisions: &[DecisionView]) -> BTreeMap<String, String> {
    let pair = (env.ctx.source_game.to_lowercase(), env.ctx.target_game.to_lowercase());
    let mut variants = BTreeMap::new();
    if pair != ("fo76".to_string(), "fo4".to_string()) {
        return variants;
    }
    for decision in decisions.iter().filter(|d| d.kind == "fo76_misc_static_model_variant") {
        let Ok(Value::Object(payload)) = serde_json::from_str::<Value>(decision.message) else { continue };
        let (Some(source), Some(output)) = (payload.get("source_path"), payload.get("output_subpath")) else { continue };
        let source_path = normalize_asset_source_path(&crate::model::py_str(source));
        let output_subpath = normalize_asset_source_path(&crate::model::py_str(output));
        if !source_path.is_empty() && !output_subpath.is_empty() {
            variants.insert(weapon_model_key(&source_path), output_subpath);
        }
    }
    variants
}

/// starfield:fo4 native creature families the records announced: actor dir (lowercase) -> its races'
/// attack events, first seen first.
pub fn starfield_native_creatures(decisions: &[DecisionView]) -> BTreeMap<String, Vec<String>> {
    let mut families: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for decision in decisions.iter().filter(|d| d.kind == conversion_native::starfield_creatures::NATIVE_CREATURE) {
        let Ok(payload) = serde_json::from_str::<Value>(decision.message) else { continue };
        let Some(dir) = payload.get("actor_dir").and_then(Value::as_str) else { continue };
        let events = families.entry(dir.to_ascii_lowercase()).or_default();
        for event in payload.get("attack_events").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str) {
            if !events.iter().any(|e| e.eq_ignore_ascii_case(event)) {
                events.push(event.to_string());
            }
        }
    }
    families
}

/// starfield:fo4 weapon meshes (base, receivers and every OMOD part under `meshes\weapons\`) convert as
/// FO4 modular weapon NIFs: node tree and connect points kept, animated parts renamed to FO4's weapon
/// bones (`nif_core_native::sf_weapon_nodes`) so the converted character clips drive them.
fn starfield_weapon_role(source_path: &str) -> Option<String> {
    let path = source_path.replace('\\', "/").to_ascii_lowercase();
    path.strip_prefix("meshes/").unwrap_or(&path).starts_with("weapons/").then(|| "gun".to_string())
}

/// The converted skeleton a native creature family's mesh skins onto (`starfield_creatures` writes it).
fn native_creature_skeleton(env: &AssetEnv, families: &BTreeMap<String, Vec<String>>, source_path: &str) -> Option<String> {
    let path = source_path.replace('\\', "/").to_ascii_lowercase();
    let path = path.strip_prefix("meshes/").unwrap_or(&path);
    let (dir, rest) = path.strip_prefix("actors/")?.split_once('/')?;
    if !families.contains_key(dir) || rest.starts_with("characterassets/") {
        return None;
    }
    let folder = conversion_native::starfield_creatures::fo4_folder(dir);
    Some(env.ctx.mod_path.join("data/meshes/Actors").join(folder).join("CharacterAssets/skeleton.nif").to_string_lossy().into_owned())
}

pub fn build_nif_params(
    env: &AssetEnv,
    inputs: &NifBuildInputs,
    nif_assets: &[AssetRef],
) -> Result<NifParams, AssetPhaseError> {
    let ctx = env.ctx;
    let asset_prefix = env.source_profile.map(|p| p.asset_prefix.to_string()).unwrap_or_default();
    let is_fnv = is_fnv_source(env.source_profile.map(|p| p.id));
    let source_game = ctx.source_game.to_lowercase();
    let target_game = ctx.target_game.to_lowercase();
    let has_weapon_role_metadata =
        is_fnv || (target_game == "fo4" && matches!(source_game.as_str(), "fo3" | "fnv" | "skyrim" | "skyrimse"));
    let mut static_cloth_variants = fo76_misc_static_model_variants(env, inputs.decisions);
    let oblivion_models = |kind: &str| -> std::collections::BTreeSet<_> {
        inputs.decisions.iter()
            .filter(|d| source_game == "oblivion" && target_game == "fo4" && d.kind == kind)
            .filter_map(|d| serde_json::from_str::<Value>(d.message).ok())
            .filter_map(|v| v.get("source_path").and_then(Value::as_str).map(weapon_model_key)).collect()
    };
    let ground_variants = oblivion_models("oblivion_wearable_ground_variant");
    // `convert_file` seats these on FO4's Weapon node under the melee basis even without a sheath node.
    let melee_models = oblivion_models("oblivion_melee_model");

    // The first record announcing a model decides its graph (vanilla variants share rig and clips).
    let mut animated_models: BTreeMap<String, Value> = BTreeMap::new();
    let native_creatures =
        if source_game == "starfield" && target_game == "fo4" { starfield_native_creatures(inputs.decisions) } else { BTreeMap::new() };
    if source_game == "starfield" && target_game == "fo4" {
        for decision in inputs.decisions.iter().filter(|d| d.kind == "starfield_animated_model") {
            let Ok(Value::Object(payload)) = serde_json::from_str::<Value>(decision.message) else { continue };
            let (Some(model), Some(rig), Some(animations)) = (payload.get("model").and_then(Value::as_str), payload.get("rig"), payload.get("animations")) else { continue };
            animated_models.entry(weapon_model_key(model)).or_insert_with(|| serde_json::json!({"rig": rig, "animations": animations, "open_close": payload.get("open_close")}));
        }
    }
    // The first weapon announcing a receiver decides its animation subfolder.
    let mut receiver_animations: BTreeMap<String, String> = BTreeMap::new();
    for decision in inputs.decisions.iter().filter(|d| d.kind == "starfield_weapon_receiver") {
        let Ok(payload) = serde_json::from_str::<Value>(decision.message) else { continue };
        let (Some(receiver), Some(animation)) = (payload.get("receiver").and_then(Value::as_str), payload.get("animation").and_then(Value::as_str)) else { continue };
        receiver_animations.entry(weapon_model_key(receiver)).or_insert_with(|| animation.to_string());
    }

    let graph_assets: &[AssetRef] = env.graph.map_or(&[], |graph| graph.all_assets.as_slice());
    let armor_roles = if target_game == "fo4" && matches!(source_game.as_str(), "starfield" | "skyrimse") {
        let mut every: Vec<&AssetRef> = graph_assets.iter().collect();
        if let Some(graph) = env.graph {
            every.extend(graph.all_records.iter().flat_map(|record| record.assets.iter()));
        }
        armor_model_roles(&every)
    } else {
        Default::default()
    };
    let weapon_roles = has_weapon_role_metadata
        .then(|| WeaponRoles::build(graph_assets, inputs.weapon_metadata_rows, is_fnv));

    let mut world_model_roles = std::collections::HashMap::<String, bool>::new();
    if source_game == "fo76" && target_game == "fo4" {
        for asset in nif_assets {
            let Some(movable) = esp_authoring_core::plugin_runtime::fo76_movable_world_model_owner(
                asset.owner_claims.iter().filter_map(|claim| Some((
                    claim.get("source_record_signature")?.as_str()?,
                    claim.get("source_subrecord_sig")?.as_str()?,
                )))
            ) else { continue };
            world_model_roles.entry(weapon_model_key(&asset.source_path))
                .and_modify(|role| *role |= movable)
                .or_insert(movable);
        }
    }

    let mut nif_entries = Vec::new();
    // A source shared with FO4 can have a target-owned primary and a converter-owned static variant.
    for (asset, variant_only) in nif_assets.iter().map(|a| (a, false)).chain(graph_assets.iter().map(|a| (a, true))) {
        if variant_only && static_cloth_variants.is_empty() {
            break;
        }
        if variant_only && (asset.asset_type != "nif" || asset.resolved_path.as_deref().is_none_or(str::is_empty)) {
            continue;
        }
        let static_output = (!static_cloth_variants.is_empty())
            .then(|| static_cloth_variants.remove(&weapon_model_key(&asset.source_path))).flatten();
        if variant_only && static_output.is_none() {
            continue;
        }
        let mut entry = NifEntry {
            source_path: asset.source_path.clone(),
            movable_world_model: (!world_model_roles.is_empty())
                .then(|| world_model_roles.get(&weapon_model_key(&asset.source_path)).copied()).flatten(),
            resolved_path: asset.resolved_path.clone().unwrap_or_default(),
            ..NifEntry::default()
        };
        let output_subpath = env.explicit_output_subpath(asset);
        let mut material_namespace = nif_material_namespace(env, asset);
        if let Some(output) = output_subpath {
            entry.output_subpath = Some(output.replace('\\', "/"));
            entry.asset_namespace = Some(ctx.base_asset_namespace.clone());
            if material_namespace.is_empty() {
                material_namespace = ctx.base_asset_namespace.clone();
            }
        }
        if !material_namespace.is_empty() {
            entry.material_namespace = Some(material_namespace);
        }
        entry.workshop_wire_point = asset.workshop_wire_point.map(|(x, y, z)| [x, y, z]);
        entry.starfield_animation = animated_models.get(&weapon_model_key(&asset.source_path)).cloned();
        entry.starfield_weapon_animation = receiver_animations.get(&weapon_model_key(&asset.source_path)).cloned();
        entry.target_skeleton = native_creature_skeleton(env, &native_creatures, &asset.source_path);
        entry.weapon_role = weapon_roles.as_ref().and_then(|roles| roles.role_for(&asset.source_path)).map(String::from);
        if source_game == "starfield" && target_game == "fo4" && entry.weapon_role.is_none() {
            entry.weapon_role = starfield_weapon_role(&asset.source_path);
        }
        if melee_models.contains(&weapon_model_key(&asset.source_path)) {
            entry.weapon_role = Some("oblivion_melee".into());
        }
        if ground_variants.contains(&weapon_model_key(&asset.source_path)) {
            let mut ground = entry.clone();
            ground.oblivion_ground_model = Some(true);
            nif_entries.push(ground);
        }

        let perspectives = armor_roles.get(&weapon_model_key(&asset.source_path));
        let first_person_only = perspectives.is_some_and(|set| set.len() == 1 && set.contains("first_person"));
        if !variant_only && !first_person_only {
            entry.cloth_companions = armor_cloth_companions(asset, false);
            nif_entries.push(entry.clone());
        }
        if perspectives.is_some_and(|set| set.contains("first_person")) {
            let skeleton = resolve_target_extract_nif(env, FIRST_PERSON_SKELETON).ok_or_else(|| {
                AssetPhaseError::BadInput(format!("{} first-person armor requires the Fallout 4 first-person skeleton", source_game))
            })?;
            let mut first_person_entry = entry.clone();
            let relative = first_person_model_path(&asset.source_path, &source_game);
            let namespace = entry.asset_namespace.as_deref().unwrap_or("").trim_matches(['/', '\\']).to_string();
            first_person_entry.output_subpath = Some(
                ["Meshes", namespace.as_str(), relative.as_str()].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join("/"),
            );
            first_person_entry.target_skeleton = Some(skeleton.to_string_lossy().into_owned());
            first_person_entry.cloth_companions = armor_cloth_companions(asset, true);
            nif_entries.push(first_person_entry);
        }
        if let Some(static_output) = static_output {
            entry.output_subpath = Some(static_output);
            entry.strip_cloth = Some(true);
            entry.movable_world_model = Some(false);
            nif_entries.push(entry);
        }
    }

    Ok(NifParams {
        source_game: ctx.source_game.clone(),
        target_game: ctx.target_game.clone(),
        asset_prefix,
        nif_paths: nif_entries,
        skip_existing: !ctx.overwrite_existing,
        addon_index_map: ctx.addon_index_map.iter().map(|(k, v)| (k.to_string(), *v)).collect(),
        conversion_workers: ctx.conversion_workers.map(|n| n as u64),
        disable_collision_memo: ctx.disable_nif_collision_memo.then_some(true),
        skin: resolve_nif_conversion_options(env, inputs.skin),
    })
}

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use conv_anims::unreal::{UnrealAnimation, read_export};
use conv_rigs::unreal::{
    UnrealSkeleton, UnrealSkinMaterial, bind_skeleton, build_skeleton, build_skinned_nif,
};
use havok_native::animation::bridge::b21clip;
use mk_core::unreal_source::UnrealSource;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::unreal_materials::validate_prefix;
use crate::phase::{Phase, PhaseCtx, PhaseError, PhaseReport};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UnrealClipImport {
    pub package: String,
    pub file: String,
    pub role: String,
    pub set: String,
    pub variant: String,
    #[serde(default)]
    pub attack_event: String,
    #[serde(default)]
    pub event_bindings: BTreeMap<String, String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UnrealActorMesh {
    pub package: String,
    pub prefix: String,
    pub materials: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UnrealActorFamily {
    pub race: String,
    pub playback: String,
    pub skeleton: String,
    pub prefix: String,
    pub head_bone: String,
    pub reach: f32,
    pub saddle_alias: Option<String>,
    pub clips: Vec<UnrealClipImport>,
    pub meshes: Vec<UnrealActorMesh>,
    #[serde(default)]
    pub sounds: BTreeMap<String, Vec<String>>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UnrealAnimationParams {
    pub source: UnrealSource,
    pub plugin: String,
    pub unit_scale: f32,
    pub max_skin_error: f32,
    pub families: Vec<UnrealActorFamily>,
    #[serde(default)]
    pub sounds: BTreeMap<String, String>,
    #[serde(default)]
    pub exports: BTreeMap<String, PathBuf>,
}

pub struct UnrealAnimationsPhase;

impl Phase for UnrealAnimationsPhase {
    fn name(&self) -> &'static str {
        "convert_unreal_animations"
    }
    fn requires_source_plugin(&self) -> bool {
        false
    }
    fn run(&self, ctx: &mut PhaseCtx<'_>) -> Result<PhaseReport, PhaseError> {
        let params = serde_json::from_value(ctx.params.clone())
            .map_err(|e| PhaseError::BadParams(e.to_string()))?;
        import_animations(&params, ctx.mod_path, ctx.cancel).map_err(|e| {
            if ctx.cancel.load(Ordering::Relaxed) {
                PhaseError::Cancelled
            } else {
                PhaseError::Internal(e)
            }
        })
    }
}

const ROLES: &[&str] = &[
    "idle",
    "walk",
    "run",
    "backward",
    "strafe_left",
    "strafe_right",
    "turn_left",
    "turn_right",
    "attack",
    "power_attack",
    "attack_ranged",
    "block",
    "recoil",
    "stagger",
    "hit_react",
    "death",
    "knockdown",
    "getup",
    "special_idle",
    "equip",
    "unequip",
    "jump",
    "land",
    "takeoff",
    "hover",
    "cast",
    "shout",
    "aim",
    "reload",
    "dodge",
    "sprint",
    "mount",
    "dismount",
];
const SETS: &[&str] = &[
    "mt", "h2h", "1hp", "1hm", "1gt", "2ha", "2hh", "2hl", "2hm", "2hr", "swimmt", "default",
];
const SOUND_SLOTS: &[&str] = &[
    "Left",
    "Right",
    "BackLeft",
    "BackRight",
    "Front",
    "Back",
    "Idle",
    "Aware",
    "Attack",
    "Hit",
    "Death",
    "Weapon",
    "MovementLoop",
    "ConsciousLoop",
    "Voice",
    "Cast",
    "Auxiliary1",
    "Auxiliary2",
    "Auxiliary3",
    "Auxiliary4",
    "Auxiliary5",
    "Auxiliary6",
    "Auxiliary7",
    "Auxiliary8",
];

fn form_key(value: &str) -> Result<(), String> {
    let (id, plugin) = value
        .split_once(':')
        .ok_or("Expected target FormKey ObjectID:Plugin")?;
    let number = u32::from_str_radix(id, 16).map_err(|e| e.to_string())?;
    if number == 0
        || number > 0xFFFFFF
        || id.len() > 8
        || plugin.is_empty()
        || plugin.contains(['/', '\\', ':', '\0'])
    {
        return Err(format!("Invalid target FormKey: {value}"));
    }
    Ok(())
}

fn event_binding(
    event: &str,
    family: &UnrealActorFamily,
    sounds: &BTreeMap<String, String>,
) -> bool {
    if [
        "Hit",
        "Fire",
        "Eject",
        "Hold",
        "Release",
        "Attach",
        "Detach",
        "DeathStop",
    ]
    .iter()
    .any(|s| s.eq_ignore_ascii_case(event))
    {
        return true;
    }
    if let Some(foot) = event.strip_prefix("Foot") {
        return ["Left", "Right", "Front", "Back"].contains(&foot)
            && family.sounds.contains_key(foot);
    }
    if let Some(sound) = event.strip_prefix("Sound:") {
        return sounds.contains_key(sound.trim());
    }
    if let Some(slot) = event.strip_prefix("Enum:") {
        return family.sounds.contains_key(slot.trim());
    }
    false
}

pub fn validate_params(params: &UnrealAnimationParams) -> Result<(), String> {
    validate_prefix(&params.plugin)?;
    if params.plugin.contains('/')
        || !params.unit_scale.is_finite()
        || params.unit_scale <= 0.0
        || !params.max_skin_error.is_finite()
        || params.max_skin_error < 0.0
        || params.families.is_empty()
    {
        return Err("Animation import requires a plugin, calibrated scale, finite skin tolerance and actor families".into());
    }
    for form in params.sounds.values() {
        form_key(form)?;
    }
    let mut races = HashSet::new();
    let mut outputs = HashSet::new();
    for family in &params.families {
        form_key(&family.race)?;
        validate_prefix(&family.prefix)?;
        if family.playback != "graphless_creature" {
            return Err("Player/first-person animation needs verified FO4 retargeting; only graphless source-rig creatures are supported".into());
        }
        if !races.insert(family.race.to_lowercase())
            || !outputs.insert(format!("{}/skeleton", family.prefix.to_lowercase()))
            || !family.reach.is_finite()
            || family.reach <= 0.0
            || family.head_bone.is_empty()
            || family.clips.is_empty()
            || family.meshes.is_empty()
        {
            return Err("Actor families need unique races/outputs, a head bone, positive reach, clips and skinned meshes".into());
        }
        for (slot, forms) in &family.sounds {
            if !SOUND_SLOTS.contains(&slot.as_str()) || forms.is_empty() {
                return Err(format!("Invalid bridge sound slot: {slot}"));
            }
            for form in forms {
                form_key(form)?;
            }
        }
        let mut clips = HashSet::new();
        for clip in &family.clips {
            validate_prefix(&clip.file)?;
            if !clip.file.ends_with(".b21clip")
                || !clips.insert(clip.file.to_lowercase())
                || !ROLES.contains(&clip.role.as_str())
                || !SETS.contains(&clip.set.as_str())
                || !["normal", "hurt", "swim", "fly"].contains(&clip.variant.as_str())
            {
                return Err(format!("Invalid bridge clip entry: {}", clip.file));
            }
            for binding in clip.event_bindings.values() {
                if !event_binding(binding, family, &params.sounds) {
                    return Err(format!("Unbound or unsupported bridge event: {binding}"));
                }
            }
        }
        for mesh in &family.meshes {
            validate_prefix(&mesh.prefix)?;
            if !outputs.insert(mesh.prefix.to_lowercase()) || mesh.materials.is_empty() {
                return Err("Duplicate actor output or missing skin material bindings".into());
            }
            for material in &mesh.materials {
                validate_prefix(material)?;
            }
        }
    }
    Ok(())
}

fn export(
    params: &UnrealAnimationParams,
    operation: &str,
    package: &str,
    output: &Path,
    cancel: &AtomicBool,
) -> Result<Value, String> {
    if let Some(cached) = params.exports.get(&package.to_lowercase()) {
        params.source.read_export(operation, package, cached)
    } else {
        params.source.export(operation, package, output, cancel)
    }
}

fn stage_bytes(
    stage: &Path,
    relative: &str,
    bytes: &[u8],
    files: &mut Vec<String>,
) -> Result<(), String> {
    let path = stage.join(relative);
    std::fs::create_dir_all(path.parent().ok_or("Invalid animation output")?)
        .map_err(|e| e.to_string())?;
    std::fs::write(path, bytes).map_err(|e| e.to_string())?;
    files.push(relative.into());
    Ok(())
}

pub fn import_animations(
    params: &UnrealAnimationParams,
    mod_path: &Path,
    cancel: &AtomicBool,
) -> Result<PhaseReport, String> {
    validate_params(params)?;
    let debug = mod_path.join("debug/unreal_animations");
    std::fs::create_dir_all(&debug).map_err(|e| e.to_string())?;
    let stage = tempfile::tempdir_in(&debug).map_err(|e| e.to_string())?;
    let mut files = Vec::new();
    let mut creatures = Vec::new();
    let mut receipts = Vec::new();
    for (family_index, family) in params.families.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            return Err("cancelled".into());
        }
        let raw = stage.path().join(format!("raw_{family_index}"));
        std::fs::create_dir(&raw).map_err(|e| e.to_string())?;
        let skeleton_export = export(
            params,
            "skeleton",
            &family.skeleton,
            &raw.join("skeleton"),
            cancel,
        )?;
        let source_skeleton: UnrealSkeleton =
            serde_json::from_value(skeleton_export["payload"].clone())
                .map_err(|e| e.to_string())?;
        let mesh_exports = family
            .meshes
            .iter()
            .enumerate()
            .map(|(index, mesh)| {
                export(
                    params,
                    "skeletal-mesh",
                    &mesh.package,
                    &raw.join(format!("mesh_{index}")),
                    cancel,
                )
            })
            .collect::<Result<Vec<_>, _>>()?;
        let skeleton = bind_skeleton(&mesh_exports[0], &source_skeleton)?;
        if !skeleton.bones.iter().any(|b| b.name == family.head_bone) {
            return Err(format!("Missing head bone: {}", family.head_bone));
        }
        let skeleton_bytes =
            build_skeleton(&skeleton, params.unit_scale, family.saddle_alias.as_deref())?
                .to_bytes()
                .map_err(|e| e.to_string())?;
        stage_bytes(
            stage.path(),
            &format!("Meshes/{}/skeleton.nif", family.prefix),
            &skeleton_bytes,
            &mut files,
        )?;
        let clip_root = format!(
            "F4SE/Plugins/FusionFramework/AnimationBridge/{}/{}",
            params.plugin, family.prefix
        );
        let mut poses = Vec::new();
        let mut clips = Vec::new();
        for (clip_index, request) in family.clips.iter().enumerate() {
            let source = export(
                params,
                "animation",
                &request.package,
                &raw.join(format!("clip_{clip_index}")),
                cancel,
            )?;
            let mut animation: UnrealAnimation = read_export(&source)?;
            if serde_json::to_value(&animation.skeleton).map_err(|e| e.to_string())?
                != serde_json::to_value(&source_skeleton).map_err(|e| e.to_string())?
            {
                return Err(format!(
                    "Animation reference skeleton differs: {}",
                    request.package
                ));
            }
            animation.bind_to_mesh_skeleton(&skeleton)?;
            let converted = animation.convert(params.unit_scale, &request.event_bindings)?;
            let receipt = json!({"source":request.package,"race":family.race,"role":request.role,"set":request.set,"variant":request.variant,
                "frames":animation.frame_count,"duration":animation.duration,"events":animation.events,"root_motion":animation.root_motion,
                "unresolved_events":converted.unresolved_events,"unsupported_features":converted.unsupported_features});
            let evidence = debug.join(format!("family_{family_index}_clip_{clip_index}.json"));
            std::fs::write(
                evidence,
                serde_json::to_vec_pretty(&receipt).map_err(|e| e.to_string())?,
            )
            .map_err(|e| e.to_string())?;
            if !converted.unresolved_events.is_empty() || !converted.unsupported_features.is_empty()
            {
                return Err(format!(
                    "{} requires notify/curve/root-motion bindings; see debug/unreal_animations",
                    request.package
                ));
            }
            poses.extend(animation.poses()?);
            stage_bytes(
                stage.path(),
                &format!("{clip_root}/{}", request.file),
                &b21clip::write(&converted.clip),
                &mut files,
            )?;
            clips.push(json!({"file":request.file,"role":request.role,"set":request.set,"variant":request.variant,"attack_event":request.attack_event}));
            receipts.push(receipt);
        }
        for (mesh_index, request) in family.meshes.iter().enumerate() {
            let source = &mesh_exports[mesh_index];
            let mut materials = Vec::new();
            for prefix in &request.materials {
                for file in [
                    format!("Materials/{prefix}.bgsm"),
                    format!("Materials/{prefix}.pbrm"),
                    format!("Textures/{prefix}_d.dds"),
                    format!("Textures/{prefix}_n.dds"),
                    format!("Textures/{prefix}_rmaos.dds"),
                ] {
                    if !source_vfs::is_file(&mod_path.join("data").join(&file)) {
                        return Err(format!("Unconverted actor material: {file}"));
                    }
                }
                let path = format!("Materials/{prefix}.bgsm");
                let bgsm = materials_native::bgsm::parse(
                    &source_vfs::read(mod_path.join("data").join(&path)).map_err(|e| e.to_string())?,
                )
                .map_err(|e| e.to_string())?;
                let requires_unreal_surface = super::unreal_meshes::requires_unreal_surface(
                    &mod_path.join("data").join(&path).with_extension("pbrm"),
                )?;
                materials.push(UnrealSkinMaterial {
                    path,
                    diffuse: bgsm.DiffuseTexture,
                    normal: bgsm.NormalTexture,
                    requires_unreal_surface,
                    two_sided: bgsm.header.two_sided,
                    alpha_test: bgsm.header.alpha_test.then_some(bgsm.header.alpha_test_ref),
                });
            }
            let skin = build_skinned_nif(
                source,
                &skeleton,
                &materials,
                params.unit_scale,
                family.saddle_alias.as_deref(),
                &poses,
                params.max_skin_error,
            )?;
            stage_bytes(
                stage.path(),
                &format!("Meshes/{}.nif", request.prefix),
                &skin.bytes,
                &mut files,
            )?;
            receipts.push(serde_json::to_value(skin.receipt).map_err(|e| e.to_string())?);
        }
        creatures.push(json!({"race":family.race,"clip_root":clip_root,"format":"b21clip","reach":family.reach,"head_bone":family.head_bone,"clips":clips,"sounds":family.sounds}));
    }
    let catalog = format!("F4SE/Plugins/FusionFramework/AnimationBridge/{}.json", params.plugin);
    stage_bytes(
        stage.path(),
        &catalog,
        &serde_json::to_vec_pretty(
            &json!({"plugin":params.plugin,"creatures":creatures,"sounds":params.sounds}),
        )
        .map_err(|e| e.to_string())?,
        &mut files,
    )?;
    let receipt = json!({"schema":1,"scope":"graphless_source_rig_assets","player_retarget_supported":false,"families":params.families.len(),"evidence":receipts,"files":files});
    for relative in &files {
        if cancel.load(Ordering::Relaxed) {
            return Err("cancelled".into());
        }
        let destination = mod_path.join("data").join(relative);
        std::fs::create_dir_all(
            destination
                .parent()
                .ok_or("Invalid animation destination")?,
        )
        .map_err(|e| e.to_string())?;
        source_vfs::copy(stage.path().join(relative), destination).map_err(|e| e.to_string())?;
    }
    std::fs::write(
        debug.join("conversion.json"),
        serde_json::to_vec_pretty(&receipt).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    Ok(PhaseReport {
        assets_written: files.len() as u32,
        ..Default::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_player_retarget_and_output_escape_before_export() {
        let mut params: UnrealAnimationParams = serde_json::from_value(json!({"source":{"game_id":"test","paks":"missing","usmap":"missing","engine":"GAME_UE5_3","exporter":"missing"},
            "plugin":"ImperialCity.esm","unit_scale":0.6999125,"max_skin_error":0.1,"families":[{"race":"123:ImperialCity.esm","playback":"player_first_person",
                "skeleton":"/Game/rig","prefix":"Actors/Horse","head_bone":"Head","reach":100,"saddle_alias":null,"clips":[],"meshes":[]}]})).unwrap();
        assert!(
            validate_params(&params)
                .unwrap_err()
                .contains("retargeting")
        );
        params.families[0].playback = "graphless_creature".into();
        params.families[0].prefix = "../escape".into();
        assert!(
            validate_params(&params)
                .unwrap_err()
                .contains("Invalid material")
        );
    }
}

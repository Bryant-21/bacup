//! Starfield vehicle drivers: each vehicle's furniture clips become a FO4 3P furniture set under the names `FurnitureNoMirrorBehavior` plays them by (each side's enter
//! and exit, the `PoseA_Idle1` loop and its flavours, the seated death). Starfield moves the actor through enters and exits by the COM, FO4 by extracted root motion.
//! `register_furniture_profile` gates the set on its own keyword, which replaces FO4's chair sit on the vehicle FURN. Additive clips have no FO4 slot.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use conv_core::error::ConversionError;
use conv_legacy_model::formkey_mapper::FormKeyMapper;
use conv_legacy_model::ids::{FormKey, SigCode};
use conv_legacy_model::record::{FieldValue, Record};
use havok_native::animation::pose::quat_rotate;
use havok_native::starfield_anim::afx::parse_afx_str;
use rayon::prelude::*;

use super::{AnimationClip, AnimationEvent, AnimationKeyframe, Interpolation};
use super::starfield_weapons::{Rigs, convert_stem, load_rigs, name_clip, pack};
use super::starfield_weapons_phase::graph_clip_names;
use crate::fixups::face::legacy_weapon_profiles::register_furniture_profile;
use crate::fixups::{FixupConfig, FixupReport};
use crate::session::PluginSession;

const GRAPH: &str = "Actors/Character/Behaviors/FurnitureNoMirrorBehavior.hkx";

/// A driver clip set: the Starfield furniture folder it converts, the FO4 folder, keyword and additive race it plays
/// through, and the source vehicle FURN (EditorID) it serves; `None` serves every vehicle no other set names.
struct RiderSet {
    sf_folder: &'static str,
    folder: &'static str,
    keyword: &'static str,
    race: &'static str,
    vehicle: Option<&'static str>,
}

const SETS: [RiderSet; 2] = [
    RiderSet {
        sf_folder: "actors/sfbgs047/human/animations/furniture/moonjumper",
        folder: "Actors/Character/Animations/B21_SF/MoonJumper",
        keyword: "B21_SF_AnimFurnMoonJumperDriver",
        race: "B21_SF_MoonJumperDriverHumanRaceAdditive",
        vehicle: Some("MoonJumper"),
    },
    RiderSet {
        sf_folder: "actors/sfbgs004/human/animations/furniture/rover",
        folder: "Actors/Character/Animations/B21_SF/Rover",
        keyword: "B21_SF_AnimFurnRoverDriver",
        race: "B21_SF_RoverDriverHumanRaceAdditive",
        vehicle: None,
    },
];
/// `Fallout4.esm` `AnimFurnChairSitAnims`, which the vehicle FURN plays until its own set is written.
const FO4_CHAIR_SIT: u32 = 0x03_0BB2;
const FPS: f64 = 30.0;
/// FO4 plays a furniture's loop and flavours by name, not through a graph clip: the loop through the
/// graph's `DynamicAnimationTaggingGenerator`, the flavours through IDLEs naming `$(Subgraph)\PoseA_IdleFlavor*`.
const POSE_CLIPS: [&str; 4] = ["PoseA_Idle1", "PoseA_IdleFlavor1", "PoseA_IdleFlavor2", "PoseA_IdleFlavor3"];

#[derive(Debug, Default, PartialEq)]
pub(crate) struct StagedRover {
    pub folder: &'static str,
    /// Meshes-relative runtime paths, sorted.
    pub clips: Vec<String>,
    pub routes: BTreeMap<String, String>,
}

/// `stem -> .af`: the set folder's clips over its `player/` set (Starfield's player-only `FurnitureDeath`).
fn stems(sf_meshes: &Path, sf_folder: &str) -> BTreeMap<String, PathBuf> {
    let folder = sf_meshes.join(sf_folder);
    let mut stems = BTreeMap::new();
    for dir in [folder.join("player"), folder] {
        let Ok(entries) = source_vfs::read_dir(&dir) else { continue };
        for path in entries {
            if path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("af"))
                && let Some(stem) = path.file_stem().and_then(|s| s.to_str())
            {
                stems.insert(stem.to_ascii_lowercase(), path);
            }
        }
    }
    stems
}

/// The Starfield rover clip FO4 furniture clip `fo4_clip` is converted from: enters and exits by side (unsided, front and rear ones take the driver's),
/// the loop and its flavours, the seated death.
fn rover_stem(fo4_clip: &str) -> Option<String> {
    let n = fo4_clip.to_ascii_lowercase();
    if n == "posea_idle1" {
        return Some("idle".into());
    }
    if let Some(flavor) = n.strip_prefix("posea_idleflavor") {
        return Some(format!("idle_flavor{flavor:0>2}"));
    }
    if n == "furnituredeath" {
        return Some(n);
    }
    let side = if n.contains("right") { "right" } else { "left" };
    if n.contains("enter") {
        Some(format!("{side}enterfromstand"))
    } else if n.contains("exit") {
        Some(format!("{side}exittostand"))
    } else {
        None
    }
}

/// FO4 clip -> Starfield stem for each of `fo4_clips` (first spelling of a name) the rover has a clip for.
fn plan(fo4_clips: impl IntoIterator<Item = String>, stems: &BTreeMap<String, PathBuf>) -> BTreeMap<String, String> {
    let mut seen = BTreeSet::new();
    fo4_clips
        .into_iter()
        .filter(|clip| seen.insert(clip.to_ascii_lowercase()))
        .filter_map(|clip| rover_stem(&clip).filter(|stem| stems.contains_key(stem)).map(|stem| (clip, stem)))
        .collect()
}

/// What FO4 needs of a rover clip's `.afx`: whether Starfield drives the actor by the clip ("Animation Driven"),
/// and when its `SetPosEnd` closes the slide onto the marker (FO4's `PathTweenerEnd`), in seconds.
fn afx_cues(af: &Path) -> (bool, Option<f64>) {
    let Some(afx) = source_vfs::read_to_string(af.with_extension("afx")).ok().and_then(|text| parse_afx_str(&text).ok()) else { return (false, None) };
    let driven = afx.flags.iter().any(|flag| flag.eq_ignore_ascii_case("Animation Driven"));
    (driven, afx.events.iter().find(|event| event.name == "SetPosEnd").map(|event| f64::from(event.frame.max(0)) / FPS))
}

/// Starfield moves the actor through an animation-driven enter or exit by the COM, the root held on the marker; FO4 moves it only by the root's planar motion.
/// The COM's planar travel from the seated end moves onto the root; the body stays where Starfield puts it.
fn drive_root_from_com(clip: &mut AnimationClip, seated_at_end: bool) {
    let find = |name: &str| clip.channels.iter().position(|channel| channel.bone_name == name);
    let (Some(root), Some(com)) = (find("Root"), find("COM")) else { return };
    let keys = &clip.channels[com].translations;
    let Some(seated) = (if seated_at_end { keys.last() } else { keys.first() }).map(|key| [key.value[0], key.value[1]]) else { return };
    let rotation = clip.channels[root].rotations.first().map_or([0.0, 0.0, 0.0, 1.0], |key| std::array::from_fn(|i| key.value[i] as f32));
    let base = clip.channels[root].translations.first().map_or(vec![0.0; 3], |key| key.value.clone());
    let mut root_keys = Vec::with_capacity(keys.len());
    for key in &mut clip.channels[com].translations {
        let travel = quat_rotate(&rotation, &[(key.value[0] - seated[0]) as f32, (key.value[1] - seated[1]) as f32, 0.0]);
        key.value[0] = seated[0];
        key.value[1] = seated[1];
        let value = (0..3).map(|axis| base[axis] + f64::from(travel[axis])).collect();
        root_keys.push(AnimationKeyframe { time: key.time, value, interpolation: Interpolation::Linear });
    }
    clip.channels[root].translations = root_keys;
}

/// Converts every clip of `set` FO4's furniture graph plays into `out_meshes/<set folder>`, replacing earlier
/// runs' clips. On error the folder is left empty.
fn stage(set: &RiderSet, sf_meshes: &Path, fo4_meshes: &Path, out_meshes: &Path, rigs: &Rigs) -> Result<StagedRover, ConversionError> {
    let stems = stems(sf_meshes, set.sf_folder);
    let mut names = BTreeSet::new();
    graph_clip_names(GRAPH, fo4_meshes, &mut BTreeSet::new(), &mut names)?;
    let graph_clips = names.iter().filter_map(|name| Path::new(&name.replace('\\', "/")).file_stem().and_then(|s| s.to_str()).map(str::to_string));
    let routes = plan(graph_clips.chain(POSE_CLIPS.map(String::from)), &stems);
    let folder = out_meshes.join(set.folder);
    match std::fs::remove_dir_all(&folder) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(ConversionError::external(error)),
        _ => {}
    }
    if !routes.values().any(|stem| stem == "idle") {
        return Err(ConversionError::InvalidData(format!("no Starfield driver idle under {}", set.sf_folder)));
    }
    std::fs::create_dir_all(&folder).map_err(ConversionError::external)?;
    let mut by_stem: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for (fo4, stem) in &routes {
        by_stem.entry(stem).or_default().push(fo4);
    }
    let converted: Vec<Result<Vec<String>, ConversionError>> = by_stem
        .into_par_iter()
        .map(|(stem, clips)| {
            let mut body = convert_stem(rigs, &stems, stem, &[])?;
            let (driven, tweener_end) = afx_cues(&stems[stem]);
            if driven {
                drive_root_from_com(&mut body, stem.contains("enter"));
            }
            if let Some(time) = tweener_end {
                body.events.push(AnimationEvent { time: time.min(body.duration), source_time: time, text: "PathTweenerEnd".into() });
            }
            clips
                .into_iter()
                .map(|fo4| {
                    let named = |error: ConversionError| ConversionError::InvalidData(format!("rover {fo4} <- {stem}: {error}"));
                    let runtime = format!("{}/{fo4}.hkx", set.folder);
                    let clip = name_clip(body.clone(), fo4, None).map_err(named)?;
                    let bytes = pack(&clip, rigs, &runtime.replace('/', "\\")).map_err(named)?;
                    std::fs::write(out_meshes.join(&runtime), bytes).map_err(ConversionError::external)?;
                    Ok(runtime)
                })
                .collect()
        })
        .collect();
    let mut clips = Vec::new();
    for result in converted {
        match result {
            Ok(written) => clips.extend(written),
            Err(error) => {
                let _ = std::fs::remove_dir_all(&folder);
                return Err(error);
            }
        }
    }
    clips.sort();
    Ok(StagedRover { folder: set.folder, clips, routes })
}

/// The output's vehicle FURNs, with their source EditorIDs: source FURNs carrying a `VCCD` vehicle config.
fn vehicle_furniture(session: &mut PluginSession, mapper: &mut FormKeyMapper, source_handle: u64) -> Result<Vec<(FormKey, String)>, ConversionError> {
    let scan = session.handle_raw_scan(source_handle).map_err(ConversionError::external)?;
    let output = mapper.output_plugin_sym();
    let mut found = Vec::new();
    for raw in scan.raw_form_ids_of_sig(SigCode(*b"FURN")) {
        let owner = scan.with_record_context(raw, |record, masters, plugin| {
            let field = |signature: &str| record.subrecords.iter().find(|subrecord| subrecord.signature.as_str() == signature);
            field("VCCD").map(|_| {
                let editor_id = field("EDID").map(|edid| String::from_utf8_lossy(edid.data.split(|&b| b == 0).next().unwrap_or_default()).into_owned());
                (masters.get((raw >> 24) as usize).map_or(plugin, String::as_str).to_string(), editor_id.unwrap_or_default())
            })
        });
        let Some((owner, editor_id)) = owner.flatten() else { continue };
        let Some(owner) = mapper.interner.get(&owner) else { continue };
        if let Some(target) = mapper.lookup(FormKey { local: raw & 0x00FF_FFFF, plugin: owner }).filter(|key| key.plugin == output) {
            found.push((target, editor_id));
        }
    }
    Ok(found)
}

/// Starfield centres a vehicle's bounds on its middle; its origin is on the ground, where Fusion Vehicles parks it by the bounds' bottom.
fn stand_bounds_on_origin(record: &mut Record) {
    let Some(FieldValue::Bytes(bounds)) = record.fields.iter_mut().find(|field| field.sig.0 == *b"OBND").map(|field| &mut field.value) else { return };
    let Some(bottom) = bounds.get(4..6).map(|z| i16::from_le_bytes([z[0], z[1]])) else { return };
    for corner in [4, 10] {
        if let Some(z) = bounds.get_mut(corner..corner + 2) {
            let raised = i16::from_le_bytes([z[0], z[1]]).saturating_sub(bottom);
            z.copy_from_slice(&raised.to_le_bytes());
        }
    }
}

fn set_furniture(set: &RiderSet, furniture: &[(FormKey, String)]) -> Vec<FormKey> {
    let named = |editor_id: &str| SETS.iter().any(|other| other.vehicle.is_some_and(|vehicle| vehicle.eq_ignore_ascii_case(editor_id)));
    furniture
        .iter()
        .filter(|(_, editor_id)| set.vehicle.map_or(!named(editor_id), |vehicle| vehicle.eq_ignore_ascii_case(editor_id)))
        .map(|(key, _)| *key)
        .collect()
}

/// Stages each driver set the output's vehicle FURNs use and puts it on them, one result per such set (none when the
/// output has no vehicle). A set that fails stages nothing and its FURNs keep FO4's chair sit.
#[allow(clippy::too_many_arguments)]
pub(crate) fn convert(
    session: &mut PluginSession,
    mapper: &mut FormKeyMapper,
    config: &FixupConfig,
    source_handle: u64,
    sf_meshes: &Path,
    fo4_meshes: &Path,
    out_meshes: &Path,
    workers: Option<usize>,
) -> Result<Vec<Result<(StagedRover, FixupReport), ConversionError>>, ConversionError> {
    let furniture = vehicle_furniture(session, mapper, source_handle)?;
    if !furniture.is_empty() {
        let schema = session.schema().map_err(ConversionError::external)?;
        for (key, _) in &furniture {
            let mut record = session.record_decoded(key, &schema, mapper.interner).map_err(ConversionError::external)?;
            stand_bounds_on_origin(&mut record);
            session.replace_record_contents(record, &schema, mapper.interner).map_err(ConversionError::external)?;
        }
    }
    let sets: Vec<(&RiderSet, Vec<FormKey>)> =
        SETS.iter().map(|set| (set, set_furniture(set, &furniture))).filter(|(_, furniture)| !furniture.is_empty()).collect();
    if sets.is_empty() {
        return Ok(Vec::new());
    }
    let rigs = load_rigs(sf_meshes, fo4_meshes, false)?;
    let chair = FormKey { local: FO4_CHAIR_SIT, plugin: mapper.interner.intern("Fallout4.esm") };
    let graph = GRAPH.replace('/', "\\");
    let mut results = Vec::new();
    for (set, furniture) in sets {
        let named = |error: ConversionError| ConversionError::InvalidData(format!("{}: {error}", set.folder));
        let staged = match crate::worker_pool::install(workers, || stage(set, sf_meshes, fo4_meshes, out_meshes, &rigs)) {
            Ok(Ok(staged)) => staged,
            Ok(Err(error)) => {
                results.push(Err(named(error)));
                continue;
            }
            Err(error) => {
                results.push(Err(named(ConversionError::external(error))));
                continue;
            }
        };
        let folder = set.folder.replace('/', "\\");
        results.push(match register_furniture_profile(session, mapper, config, &furniture, chair, set.keyword, set.race, &graph, &folder) {
            Ok(report) => Ok((staged, report)),
            Err(error) => {
                let _ = std::fs::remove_dir_all(out_meshes.join(set.folder));
                Err(named(ConversionError::external(error)))
            }
        });
    }
    Ok(results)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stems(names: &[&str]) -> BTreeMap<String, PathBuf> {
        names.iter().map(|name| (name.to_string(), PathBuf::from(format!("{name}.af")))).collect()
    }

    #[test]
    fn fo4_furniture_clips_take_the_rover_clip_of_their_side() {
        let rover = stems(&[
            "idle", "idle_flavor01", "idle_flavor02", "idle_flavor03", "leftenterfromstand", "rightenterfromstand", "leftexittostand", "rightexittostand",
            "furnituredeath", "jigglepitchup", "enterinstant",
        ]);
        let fo4 = [
            "LeftEnterFromStand", "RightEnterFromStand", "EnterFromStand", "FrontEnterFromWalk", "RightEnterFromWalk", "LeftExitToStand", "RightExitToStand",
            "RightQuickExitToStand", "ExitToStand", "RearExitToRun", "ExitToStandCombat", "FurnitureDeath", "Idle", "1HM\\Idle", "PoseA_Idle1",
            "PoseA_IdleFlavor1", "PoseA_IdleFlavor3", "PoseA_IdleFlavor4", "enterfromstand",
        ];
        let routes = plan(fo4.map(String::from), &rover);
        let expect = [
            ("EnterFromStand", "leftenterfromstand"),
            ("ExitToStand", "leftexittostand"),
            ("ExitToStandCombat", "leftexittostand"),
            ("FrontEnterFromWalk", "leftenterfromstand"),
            ("FurnitureDeath", "furnituredeath"),
            ("LeftEnterFromStand", "leftenterfromstand"),
            ("LeftExitToStand", "leftexittostand"),
            ("PoseA_Idle1", "idle"),
            ("PoseA_IdleFlavor1", "idle_flavor01"),
            ("PoseA_IdleFlavor3", "idle_flavor03"),
            ("RearExitToRun", "leftexittostand"),
            ("RightEnterFromStand", "rightenterfromstand"),
            ("RightEnterFromWalk", "rightenterfromstand"),
            ("RightExitToStand", "rightexittostand"),
            ("RightQuickExitToStand", "rightexittostand"),
        ];
        assert_eq!(routes, expect.iter().map(|(fo4, stem)| (fo4.to_string(), stem.to_string())).collect::<BTreeMap<_, _>>());
    }

    /// The root ends on the marker, the COM keeps its seated planar place and height; an exit's travel starts from the seated first frame.
    #[test]
    fn com_travel_moves_onto_the_root_from_the_seated_end() {
        let keys = |values: &[[f64; 3]]| -> Vec<AnimationKeyframe> {
            values.iter().enumerate().map(|(i, v)| AnimationKeyframe { time: i as f64, value: v.to_vec(), interpolation: Interpolation::Linear }).collect()
        };
        let channel = |bone: &str, translations: &[[f64; 3]]| super::super::BoneChannel {
            bone_name: bone.into(),
            rotations: vec![AnimationKeyframe { time: 0.0, value: vec![0.0, 0.0, 0.0, 1.0], interpolation: Interpolation::Linear }],
            translations: keys(translations),
            scales: Vec::new(),
        };
        let com = [[-60.0, 0.0, 68.0], [-30.0, -4.0, 50.0], [0.0, -8.0, 37.0]];
        let travel = |clip: &AnimationClip, bone: &str| -> Vec<Vec<f64>> {
            clip.channels.iter().find(|c| c.bone_name == bone).unwrap().translations.iter().map(|k| k.value.iter().map(|v| v.round()).collect()).collect()
        };
        for (seated_at_end, root, com_after) in [
            (true, [[-60.0, 8.0, 0.0], [-30.0, 4.0, 0.0], [0.0, 0.0, 0.0]], [[0.0, -8.0, 68.0], [0.0, -8.0, 50.0], [0.0, -8.0, 37.0]]),
            (false, [[0.0, 0.0, 0.0], [30.0, -4.0, 0.0], [60.0, -8.0, 0.0]], [[-60.0, 0.0, 68.0], [-60.0, 0.0, 50.0], [-60.0, 0.0, 37.0]]),
        ] {
            let mut clip = AnimationClip { channels: vec![channel("Root", &[[0.0; 3]]), channel("COM", &com)], ..AnimationClip::default() };
            drive_root_from_com(&mut clip, seated_at_end);
            assert_eq!(travel(&clip, "Root"), root.map(|v| v.to_vec()));
            assert_eq!(travel(&clip, "COM"), com_after.map(|v| v.to_vec()));
        }
    }

    #[test]
    fn vehicle_bounds_stand_on_the_origin() {
        use conv_legacy_model::sym::StringInterner;
        use esp_authoring_core::plugin_runtime::{ParsedRecord, ParsedSubrecord, plugin_handle_close_native, plugin_handle_new_native};
        use smol_str::SmolStr;
        let row = |values: [i16; 6]| values.iter().flat_map(|value| value.to_le_bytes()).collect::<Vec<u8>>();
        let field = |signature: &str, data: Vec<u8>| ParsedSubrecord { signature: SmolStr::new(signature), data: data.into(), semantic_type: None };
        let target = plugin_handle_new_native("B21_RoverBounds.esm", Some("fo4")).unwrap();
        let mut session = crate::session::open_session(target, None).unwrap();
        session.add_target_parsed_records(vec![ParsedRecord {
            signature: SmolStr::new("FURN"),
            form_id: 0x800,
            flags: 0,
            version_control: 0,
            form_version: Some(131),
            version2: Some(0),
            subrecords: vec![field("EDID", b"Rover\0".to_vec()), field("OBND", row([-139, -209, -116, 139, 176, 112]))],
            raw_payload: None,
            parse_error: None,
        }]);
        let mut interner = StringInterner::new();
        let key = FormKey { local: 0x800, plugin: interner.intern("B21_RoverBounds.esm") };
        let schema = session.schema().unwrap();
        let mut record = session.record_decoded(&key, &schema, &interner).unwrap();
        stand_bounds_on_origin(&mut record);
        session.replace_record_contents(record, &schema, &interner).unwrap();
        let scan = session.handle_raw_scan(target).unwrap();
        let bounds = scan.with_record_context(0x800, |record, _, _| record.subrecords.iter().find(|s| s.signature == "OBND").map(|s| s.data.to_vec()));
        assert_eq!(bounds.flatten(), Some(row([-139, -209, 0, 139, 176, 228])));
        drop(scan);
        drop(session);
        plugin_handle_close_native(target);
    }

    #[test]
    fn vehicle_furniture_is_the_converted_furns_with_a_vehicle_config() {
        use conv_legacy_model::formkey_mapper::MapperOptions;
        use conv_legacy_model::sym::StringInterner;
        use esp_authoring_core::plugin_runtime::{ParsedRecord, ParsedSubrecord, plugin_handle_close_native, plugin_handle_new_native};
        use smol_str::SmolStr;
        let furniture = |form_id: u32, signatures: &[&str]| ParsedRecord {
            signature: SmolStr::new("FURN"),
            form_id,
            flags: 0,
            version_control: 0,
            form_version: Some(0),
            version2: Some(0),
            subrecords: signatures
                .iter()
                .map(|signature| ParsedSubrecord { signature: SmolStr::new(*signature), data: bytes::Bytes::from_static(&[0; 4]), semantic_type: None })
                .collect(),
            raw_payload: None,
            parse_error: None,
        };
        let source = plugin_handle_new_native("RoverSource.esm", Some("fo4")).unwrap();
        let target = plugin_handle_new_native("B21_RoverTest.esm", Some("fo4")).unwrap();
        crate::session::open_session(source, None).unwrap().add_target_parsed_records(vec![
            furniture(0x33, &["EDID", "VCCD"]),
            furniture(0x34, &["EDID", "KWDA"]),
            furniture(0x35, &["EDID", "VCCD"]),
        ]);
        let mut interner = StringInterner::new();
        {
            let mut mapper = FormKeyMapper::new([], MapperOptions { output_plugin_name: "B21_RoverTest.esm".into(), ..MapperOptions::default() }, &mut interner);
            let plugin = mapper.interner.intern("RoverSource.esm");
            let output = mapper.output_plugin_sym();
            for local in [0x33, 0x34] {
                mapper.add_mapping(FormKey { local, plugin }, FormKey { local: 0x800 + local, plugin: output });
            }
            let mut session = crate::session::open_session(target, Some(source)).unwrap();
            assert_eq!(vehicle_furniture(&mut session, &mut mapper, source).unwrap(), [(FormKey { local: 0x833, plugin: output }, String::new())]);
        }
        plugin_handle_close_native(target);
        plugin_handle_close_native(source);
    }
}

#[cfg(test)]
mod real_data {
    use super::*;

    fn extracted() -> (PathBuf, PathBuf) {
        let main = std::env::var("MODKIT_MAIN_CHECKOUT").map(PathBuf::from).unwrap_or_else(|_| Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."));
        (main.join("extracted/starfield/meshes"), main.join("extracted/fo4/meshes"))
    }

    fn extracted_travel(xml: &str) -> Option<[f64; 2]> {
        let at = xml.find("name=\"referenceFrameSamples\"")?;
        let samples = &xml[at..at + xml[at..].find("</hkparam>")?];
        let last = samples.rsplit('(').next()?;
        let values: Vec<f64> = last.trim_end_matches(|c: char| c == ')' || c.is_whitespace()).split_whitespace().filter_map(|v| v.parse().ok()).collect();
        Some([values[0], values[1]])
    }

    /// Every planned clip converts, packs and is written; enters carry `PathTweenerEnd`; enters and exits move the actor by extracted motion, the seated loop does not.
    #[test]
    #[ignore = "requires extracted Starfield and FO4 assets"]
    fn rover_clips_convert_under_fo4_furniture_names() {
        let (sf, fo4) = extracted();
        let rigs = load_rigs(&sf, &fo4, false).unwrap();
        let out = tempfile::tempdir().unwrap();
        let staged = stage(&SETS[1], &sf, &fo4, out.path(), &rigs).unwrap();
        for (clip, stem) in &staged.routes {
            eprintln!("{clip} <- {stem}");
        }
        assert_eq!(staged.clips.len(), staged.routes.len());
        for stem in ["idle", "leftenterfromstand", "rightenterfromstand", "leftexittostand", "rightexittostand"] {
            assert!(staged.routes.values().any(|s| s == stem), "{stem} unused");
        }
        for clip in &staged.clips {
            let bytes = source_vfs::read(out.path().join(clip)).unwrap();
            super::super::validate_staged_fo4_animation(&bytes).unwrap();
        }
        let xml = |clip: &str| havok_native::api::havok_hkx_to_xml(&source_vfs::read(out.path().join(SETS[1].folder).join(format!("{clip}.hkx"))).unwrap()).unwrap();
        assert!(xml("LeftEnterFromStand").contains("PathTweenerEnd"));
        assert_eq!(extracted_travel(&xml("PoseA_Idle1")), None);
        for (clip, side) in [("LeftEnterFromStand", 1.0), ("RightEnterFromStand", -1.0), ("LeftExitToStand", -1.0), ("RightExitToStand", 1.0)] {
            let [x, y] = extracted_travel(&xml(clip)).unwrap_or_else(|| panic!("{clip} has no extracted motion"));
            eprintln!("{clip}: travel ({x:.1}, {y:.1})");
            assert!(x * side > 40.0, "{clip}: ({x:.1}, {y:.1})");
        }
    }
}

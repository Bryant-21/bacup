//! AnimationBridge staging for bridged Skyrim creature families: their clips as `.b21clip` plus one catalog
//! entry per converted RACE. The post phase publishes them under `F4SE/Plugins/FusionFramework/AnimationBridge/`.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use havok_native::animation::bridge::{FamilySource, b21clip, behavior_closure, bridge_family};
use serde::{Deserialize, Serialize};

use super::creature_recipe::SkyrimCreatureFamilyJob;
use conv_core::error::ConversionError;

pub const STAGE_DIR: &str = "animation_bridge";
pub const STAGE_CATALOG: &str = "catalog.json";
pub const PUBLISHED_STAGE: &str = "debug/creature_corpus/live_prepared/animation_bridge";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BridgeClipEntry {
    pub file: String,
    pub role: String,
    pub set: String,
    pub variant: String,
    /// The graph or Northern Fables event that picks this clip.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub attack_event: String,
    /// The IDLE `AnimationEvent`s that start this special idle; the post phase tags the clip with a converted IDLE's.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub idle_events: Vec<String>,
}

/// The dragon graph releases both its shouts with `shoutRelease` and remembers which one started; the bridge does not.
pub(crate) const FIREBALL_RELEASE: &str = "shoutReleaseFireball";

/// Families whose generic graph/name roles don't fit: `(stem, role, variant, attack_event)`, the whole clip list. The
/// dragon's flight clips are walk/land, its ground idle a special_idle, and its breath a Northern Fables shout.
const FAMILY_CLIPS: &[(&str, &[(&str, &str, &str, &str)])] = &[(
    "dragon",
    &[
        ("ground_combatidle", "idle", "normal", ""),
        ("mtforwardground", "walk", "normal", ""),
        ("mtforwardground", "run", "normal", ""),
        ("mtbackwardground", "backward", "normal", ""),
        ("mtturnleftground45", "turn_left", "normal", ""),
        ("mtturnrightground45", "turn_right", "normal", ""),
        ("ground_bite", "attack", "normal", "attackStartBite"),
        ("ground_biteleft", "attack", "normal", "attackStartBiteLeft"),
        ("ground_biteright", "attack", "normal", "attackStartBiteRight"),
        ("ground_tailwhip", "attack", "normal", "attackStartTail"),
        ("ground_tailwhipleft", "attack", "normal", "attackStartTailLeft"),
        ("ground_tailwhipright", "attack", "normal", "attackStartTailRight"),
        ("ground_wingswipeleft", "attack", "normal", "attackStartWingLeft"),
        ("ground_wingswiperight", "attack", "normal", "attackStartWingRight"),
        ("ground_inhale", "shout", "normal", "shoutStart"),
        ("ground_exhalefirebreath", "shout", "normal", "shoutRelease"),
        ("ground_inhale", "shout", "normal", "shoutStartFireball"),
        ("ground_exhalefireball", "shout", "normal", FIREBALL_RELEASE),
        ("mtland_staggerheavy", "stagger", "normal", ""),
        ("mtdeathintro", "death", "normal", ""),
        ("mttakeoffvertical", "takeoff", "normal", ""),
        ("mtidle_hover", "hover", "fly", ""),
        ("mtidle_hover", "idle", "fly", ""),
        ("mtforward_glide", "walk", "fly", ""),
        ("mtfastforward_flap", "run", "fly", ""),
        ("mtflighthoverturnleft90", "turn_left", "fly", ""),
        ("mtflighthoverturnright90", "turn_right", "fly", ""),
        ("shout_hoverinhale", "shout", "fly", "shoutStart"),
        ("shout_hoverexhaleflame", "shout", "fly", "shoutRelease"),
        ("shout_hoverinhale", "shout", "fly", "shoutStartFireball"),
        ("shout_hoverexhalefireball", "shout", "fly", FIREBALL_RELEASE),
        ("mtidle_hover_staggerlight", "stagger", "fly", ""),
        // Airborne race attacks play the flight pounce (the fly variant outranks the ground bite). This table adds no Hit
        // key, so in a regen the pounce strikes without damage.
        ("mtattack_flightpounce", "attack", "fly", ""),
        // The bridge's landing descent plays the run-in once before the land clip.
        ("mtlandverticalapproach", "land", "fly", "approach"),
        ("mtlandvertical", "land", "fly", "land"),
        ("mtland_crashshort", "land", "fly", "crash"),
    ],
)];

/// A creature lying, sitting or standing in its furniture until it wakes; the FURN ids are Skyrim.esm's.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BridgeRestEntry {
    pub furniture: u32,
    pub idle: String,
    pub exit: String,
}

/// `(families, (FURN, idle stem, exit stem))`: the pairs the family's IDLE tree picks by furniture form.
const FAMILY_RESTS: &[(&[&str], &[(u32, &str, &str)])] = &[(
    &["draugr", "draugr_skeleton"],
    &[
        (0x038A49, "alcove_idle", "alcove_wake"),
        (0x046B81, "specialidle_alcovelayingidle", "specialidle_alcovelayingexit"),
        (0x07DD71, "specialidle_sitidle", "specialidle_sitexit"),
        (0x08CDDE, "specialidle_sitslouchedidle", "specialidle_sitslouchedexit"),
        (0x08CDE7, "specialidle_sitslouched2idle", "specialidle_sitslouched2exit"),
    ],
)];

/// Its source travel is stored a quarter turn off its pose: the draugr would leave its niche along the wall, feet sliding.
const SIDEWAYS_TRAVEL_CLIP: &str = "specialidle_alcovelayingexit";

fn turn_travel_forward(clip: &mut b21clip::Clip) {
    for track in clip.tracks.iter_mut().filter(|track| track.bone == clip.accumulation_root) {
        if let b21clip::Channel::Sampled(values) = &mut track.translation {
            values.iter_mut().for_each(|value| *value = [-value[1], value[0], value[2]]);
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BridgeLookBone {
    pub bone: String,
    pub forward: [f32; 3],
    pub limit: f32,
    pub on_gain: f32,
    pub off_gain: f32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BridgeCreatureEntry {
    pub family_id: String,
    pub race: String,
    /// Clip folder under `<STAGE_DIR>/` here and under `<plugin>/creatures/` once published.
    pub family_dir: String,
    pub reach: f32,
    pub head_bone: String,
    pub look_at: Vec<BridgeLookBone>,
    pub look_limit: Option<f32>,
    pub look_threshold: Option<f32>,
    pub clips: Vec<BridgeClipEntry>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rests: Vec<BridgeRestEntry>,
    /// `ObjectID:Plugin` of the flyer's ground-only twin RACE; written only while [`CATALOG_GROUND_RACE`] is on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ground_race: Option<String>,
}

/// Switch for the catalog `ground_race` field. Off: the twin RACE is still emitted but the bridge is not told to swap to
/// it, so landed flyers keep their flying race until the host's ground-swap path is validated in game.
pub const CATALOG_GROUND_RACE: bool = false;

pub fn family_dir(family_id: &str) -> String {
    family_id.chars().map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '_' }).collect()
}

/// One staged clip as [`super::creature_casting::bridge_casts`] sees it (families with a hand table give none).
pub(crate) struct StagedClip {
    pub stem: String,
    pub role: String,
    pub set: String,
    pub variant: String,
    pub graph_events: BTreeSet<String>,
    pub clip: b21clip::Clip,
}

/// The first `CastFire:` cue: casting source (0 left, 1 right, 2 voice) and time.
pub(crate) fn cast_cue(clip: &b21clip::Clip) -> Option<(u32, f32)> {
    clip.events.iter().find_map(|event| match event.text.as_str() {
        "CastFire:Left" => Some((0, event.time)),
        "CastFire:Right" => Some((1, event.time)),
        "CastFire:Voice" => Some((2, event.time)),
        _ => None,
    })
}

pub(crate) fn cast_event(stem: &str) -> String {
    format!("B21Cast_{stem}")
}

/// Writes `<stem>_cast.b21clip`: the clip plus a synthesized `CastFire:` cue, so its attack row keeps no cast cue.
pub(crate) fn write_cue_copy(clip_dir: &Path, clip: &StagedClip, source: u32, time: f32) -> Result<String, ConversionError> {
    let mut copy = clip.clip.clone();
    let hand = ["Left", "Right", "Voice"][source as usize];
    // The bridge fires the events a step passes: one at the clip's very start never fired, and no stream was let go.
    let time = time.max(1.0 / 30.0);
    copy.events.push(b21clip::Event { time, text: format!("CastFire:{hand}") });
    copy.events.sort_by(|a, b| a.time.total_cmp(&b.time));
    let stem = format!("{}_cast", clip.stem);
    fs::write(clip_dir.join(format!("{stem}.b21clip")), b21clip::write(&copy)).map_err(ConversionError::external)?;
    Ok(stem)
}

pub(crate) fn add_cast_row(entries: &mut [BridgeCreatureEntry], stem: &str, set: &str, variant: &str, voice: bool, event: &str) {
    let file = format!("{stem}.b21clip");
    for entry in entries {
        if !entry.clips.iter().any(|clip| clip.file == file && clip.attack_event == event) {
            entry.clips.push(BridgeClipEntry { file: file.clone(), role: if voice { "shout" } else { "cast" }.into(), set: set.into(), variant: variant.into(), attack_event: event.into(), idle_events: Vec::new() });
        }
    }
}

/// Stages one family's clips under `stage_root/<family_dir>/` and returns an entry per race (`(race key, reach)`).
pub(crate) fn stage_family(
    family: &SkyrimCreatureFamilyJob,
    source_data_root: &Path,
    stage_root: &Path,
    races: &[(String, f32)],
) -> Result<(Vec<BridgeCreatureEntry>, Vec<StagedClip>), ConversionError> {
    let family_id = &family.family_id;
    let [variant] = family.graph_variants.as_slice() else {
        return Err(ConversionError::InvalidData(format!("bridged family {family_id} needs exactly one graph variant")));
    };
    let [skeleton_path] = family.inventory.animation_skeleton_paths.as_slice() else {
        return Err(ConversionError::InvalidData(format!("bridged family {family_id} needs exactly one animation skeleton")));
    };
    stage_files(family_id, &variant.project_path, &variant.character_path, skeleton_path, source_data_root, stage_root, races)
}

fn stage_files(
    family_id: &str,
    project_path: &str,
    character_path: &str,
    skeleton_path: &str,
    source_data_root: &Path,
    stage_root: &Path,
    races: &[(String, f32)],
) -> Result<(Vec<BridgeCreatureEntry>, Vec<StagedClip>), ConversionError> {
    let asset =|path: &str| super::creature_live::asset_path(source_data_root, path);
    let read_file = |path: &Path| source_vfs::read(path).map_err(|error| format!("{}: {error}", path.display()));
    let project_file = asset(project_path);
    let project_dir = project_file.parent().ok_or_else(|| ConversionError::InvalidData("project path has no folder".into()))?;
    let read = |relative: &str| read_file(&project_dir.join(relative.replace('\\', "/")));
    let character = read_file(&asset(character_path)).map_err(ConversionError::InvalidData)?;
    let skeleton = read_file(&asset(skeleton_path)).map_err(ConversionError::InvalidData)?;
    let behaviors = behavior_closure(&character, read).map_err(ConversionError::InvalidData)?;
    let project_stem = project_file.file_stem().and_then(|stem| stem.to_str()).unwrap_or_default().to_ascii_lowercase();
    let bound = source_vfs::read_to_string(asset(&format!("animationdata/boundanims/anims_{project_stem}.txt"))).ok();
    let rest_table = FAMILY_RESTS.iter().find(|(families, _)| families.contains(&family_id)).map_or(&[][..], |(_, table)| *table);
    let scene_clips: Vec<&str> = rest_table.iter().flat_map(|(_, idle, exit)| [*idle, *exit]).collect();
    let staged = bridge_family(
        &FamilySource { skeleton_hkx: &skeleton, character_hkx: &character, behavior_hkx: &behaviors, bound_anims: bound.as_deref(), scene_clips: &scene_clips },
        read,
    )
    .map_err(|error| ConversionError::InvalidData(format!("stage bridge clips for {}: {error}", family_id)))?;
    if staged.clips.is_empty() {
        return Err(ConversionError::InvalidData(format!("bridged family {} has no clip with a bridge role", family_id)));
    }

    let dir = family_dir(family_id);
    let clip_dir = stage_root.join(&dir);
    fs::create_dir_all(&clip_dir).map_err(ConversionError::external)?;
    let mut clips = Vec::with_capacity(staged.clips.len());
    let mut cast_clips = Vec::new();
    if let Some((_, table)) = FAMILY_CLIPS.iter().find(|(family, _)| *family == family_id) {
        for (stem, role, variant, event) in table.iter() {
            let clip = staged.clips.iter().find(|clip| clip.stem == *stem)
                .ok_or_else(|| ConversionError::InvalidData(format!("bridged family {family_id} has no clip {stem}")))?;
            let file = format!("{stem}.b21clip");
            fs::write(clip_dir.join(&file), &clip.bytes).map_err(ConversionError::external)?;
            clips.push(BridgeClipEntry { file, role: role.to_string(), set: "default".into(), variant: variant.to_string(), attack_event: event.to_string(), idle_events: Vec::new() });
        }
    } else {
        for clip in &staged.clips {
            let file = format!("{}.b21clip", clip.stem);
            fs::write(clip_dir.join(&file), &clip.bytes).map_err(ConversionError::external)?;
            clips.push(BridgeClipEntry {
                file,
                role: clip.role.role.into(),
                set: clip.role.set.into(),
                variant: clip.role.variant.into(),
                attack_event: clip.attack_event.clone().unwrap_or_default(),
                idle_events: clip.idle_events.iter().cloned().collect(),
            });
            cast_clips.push(StagedClip { stem: clip.stem.clone(), role: clip.role.role.into(), set: clip.role.set.into(), variant: clip.role.variant.into(), graph_events: clip.graph_events.clone(), clip: clip.clip.clone() });
        }
    }
    if family_id == "horse" {
        // The bridge picks the horse jump by state (ActionJump carries none): standing rears, moving jumps, sprinting leaps.
        for (stem, event) in [("idle_rearup", "jumpStanding"), ("jumpstart", "jumpForward"), ("jumpstart_sprint", "jumpSprint")] {
            let file = format!("{stem}.b21clip");
            if let Some(clip) = clips.iter_mut().find(|clip| clip.role == "jump" && clip.file == file) {
                clip.attack_event = event.into();
            } else if clips.iter().any(|clip| clip.file == file) {
                // The graph enters idle_rearup as a special idle; the standing jump reuses it.
                clips.push(BridgeClipEntry { file, role: "jump".into(), set: "default".into(), variant: "normal".into(), attack_event: event.into(), idle_events: Vec::new() });
            }
        }
        // The engine sends ActionInteractionEnter / Exit to the mount; the bridge plays the horse half of the paired clips.
        let skeleton = havok_native::animation::bridge::skyrim::skeleton(&skeleton).map_err(ConversionError::InvalidData)?;
        for (role, source) in [("mount", "paired_mount"), ("dismount", "paired_dismount")] {
            let bytes = read_file(&asset(&format!("actors/sharedkillmoves/human&horse/{source}.hkx"))).map_err(ConversionError::InvalidData)?;
            let clip = paired_horse_clip(&bytes, &skeleton).map_err(|error| ConversionError::InvalidData(format!("{source}: {error}")))?;
            let file = format!("{source}.b21clip");
            fs::write(clip_dir.join(&file), b21clip::write(&clip)).map_err(ConversionError::external)?;
            clips.push(BridgeClipEntry { file, role: role.into(), set: "default".into(), variant: "normal".into(), attack_event: String::new(), idle_events: Vec::new() });
        }
    }
    let mut rests = Vec::with_capacity(rest_table.len());
    for (furniture, idle, exit) in rest_table {
        let file = |stem: &str| {
            let clip = staged.scene_clips.get(stem).ok_or_else(|| ConversionError::InvalidData(format!("bridged family {family_id} has no clip {stem}")))?;
            let file = format!("{stem}.b21clip");
            let mut clip = clip.clone();
            if stem == SIDEWAYS_TRAVEL_CLIP {
                turn_travel_forward(&mut clip);
            }
            fs::write(clip_dir.join(&file), b21clip::write(&clip)).map_err(ConversionError::external)?;
            Ok::<_, ConversionError>(file)
        };
        rests.push(BridgeRestEntry { furniture: *furniture, idle: file(idle)?, exit: file(exit)? });
    }
    let look = staged.look_at.as_ref();
    let look_at: Vec<BridgeLookBone> = look
        .map(|look| look.bones.iter().map(|b| BridgeLookBone { bone: b.bone.clone(), forward: b.forward, limit: b.limit, on_gain: b.on_gain, off_gain: b.off_gain }).collect())
        .unwrap_or_default();
    // Headless creatures get "": the DLL matches no bone and skips head tracking.
    let head_bone = staged.head_bone.clone().unwrap_or_default();
    let entries = races
        .iter()
        .map(|(race, reach)| BridgeCreatureEntry {
            family_id: family_id.to_string(),
            race: race.clone(),
            family_dir: dir.clone(),
            reach: *reach,
            head_bone: head_bone.clone(),
            look_at: look_at.clone(),
            look_limit: look.map(|look| look.limit),
            look_threshold: look.map(|look| look.threshold),
            clips: clips.clone(),
            rests: rests.clone(),
            ground_race: None,
        })
        .collect();
    Ok((entries, cast_clips))
}

/// The horse half of a Skyrim human&horse paired clip as a bridge clip on the horse skeleton: tracks `2_<bone>` (and the
/// unprefixed `SaddleBone`), the `2_` track as the skeleton root (the paired root is the rider's), `2_` events.
pub(crate) fn paired_horse_clip(bytes: &[u8], skeleton: &havok_native::animation::parsers::SkeletonRecord) -> Result<b21clip::Clip, String> {
    use havok_native::animation::bridge::skyrim::{normalize, slerp, tagxml, translate_annotation};
    use havok_native::animation::clip::AnimationKeyframe;
    let xml = tagxml(bytes)?;
    let decoded = havok_native::animation::clip::extract_clip(&xml, None).map_err(|error| error.to_string())?;
    if decoded.original_skeleton_name.as_deref() != Some("PairedRoot") || decoded.is_additive {
        return Err("not a non-additive PairedRoot clip".into());
    }
    let doc = roxmltree::Document::parse(&xml).map_err(|error| error.to_string())?;
    let names = doc
        .descendants()
        .find(|node| node.attribute("name") == Some("annotationTracks"))
        .ok_or("paired clip has no named tracks")?
        .children()
        .filter(roxmltree::Node::is_element)
        .map(|node| node.children().find(|child| child.attribute("name") == Some("trackName")).and_then(|child| child.text()).unwrap_or(""))
        .collect::<Vec<_>>();
    if names.len() != decoded.channels.len() {
        return Err("paired track names do not match the channel count".into());
    }
    let root = skeleton.bone_names.first().ok_or("horse skeleton has no bones")?.clone();
    let fps = if decoded.native_fps > 0.0 { decoded.native_fps } else { 30.0 };
    let frame_count = ((decoded.duration * fps).round() as u32 + 1).max(2);
    let times = (0..frame_count).map(|i| decoded.duration * i as f32 / (frame_count - 1) as f32).collect::<Vec<_>>();
    let around = |count: usize, time: f32, key_time: &dyn Fn(usize) -> f32| {
        let next = (0..count).position(|i| key_time(i) > time).unwrap_or(count);
        let left = next.saturating_sub(1);
        let right = next.min(count - 1);
        let span = key_time(right) - key_time(left);
        (left, right, if span > 0.0 { (time - key_time(left)) / span } else { 0.0 })
    };
    let mut tracks = Vec::new();
    for (name, source) in names.iter().zip(&decoded.channels) {
        let bone = match *name {
            "2_" => root.clone(),
            "SaddleBone" => "SaddleBone".to_string(),
            other => match other.strip_prefix("2_") {
                Some(bone) if bone != "Horse" => bone.to_string(),
                _ => continue,
            },
        };
        if !skeleton.bone_names.contains(&bone) {
            continue;
        }
        let translations: &[AnimationKeyframe<[f32; 3]>] = &source.translations;
        let rotations: &[AnimationKeyframe<[f32; 4]>] = &source.rotations;
        let translation = if translations.is_empty() {
            b21clip::Channel::Absent
        } else {
            collapse(times.iter().map(|&t| {
                let (l, r, f) = around(translations.len(), t, &|i| translations[i].time);
                std::array::from_fn(|axis| translations[l].value[axis] + (translations[r].value[axis] - translations[l].value[axis]) * f)
            }).collect())
        };
        let rotation = if rotations.is_empty() {
            b21clip::Channel::Absent
        } else {
            let mut samples = times.iter().map(|&t| {
                let (l, r, f) = around(rotations.len(), t, &|i| rotations[i].time);
                let [x, y, z, w] = normalize(slerp(rotations[l].value, rotations[r].value, f));
                [w, x, y, z]
            }).collect::<Vec<[f32; 4]>>();
            for index in 1..samples.len() {
                if samples[index - 1].iter().zip(samples[index]).map(|(a, b)| a * b).sum::<f32>() < 0.0 {
                    samples[index] = samples[index].map(|v| -v);
                }
            }
            collapse(samples)
        };
        tracks.push(b21clip::Track { bone, translation, rotation, scale: b21clip::Channel::Absent });
    }
    if !tracks.iter().any(|track| track.bone == "SaddleBone") || !tracks.iter().any(|track| track.bone == root) {
        return Err("paired clip has no horse root or SaddleBone track".into());
    }
    let mut events = decoded
        .events
        .iter()
        .filter_map(|event| event.text.strip_prefix("2_").and_then(translate_annotation).map(|text| b21clip::Event { time: event.time, text }))
        .collect::<Vec<_>>();
    events.sort_by(|a, b| a.time.total_cmp(&b.time));
    Ok(b21clip::Clip { duration: decoded.duration, frame_count, accumulation_root: root, tracks, events })
}

fn collapse<const N: usize>(samples: Vec<[f32; N]>) -> b21clip::Channel<N> {
    let first = samples[0];
    if samples.iter().all(|sample| sample.iter().zip(first).all(|(a, b)| (a - b).abs() <= 1e-6)) {
        b21clip::Channel::Constant(first)
    } else {
        b21clip::Channel::Sampled(samples)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SKYRIM: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../extracted/skyrimse");

    #[test]
    fn horse_stages_mount_and_dismount_from_the_paired_clips() {
        if !source_vfs::is_dir(&Path::new(SKYRIM).join("meshes/actors/horse")) {
            eprintln!("skipped: no extracted Skyrim data");
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let races = [("0131FD:Skyrim.esm".to_string(), 96.0)];
        let (horse, _) = stage_files("horse", r"Actors\Horse\HorseProject.hkx", r"Actors\Horse\Characters\Horse.hkx", r"Actors\Horse\Character Assets\skeleton.hkx", Path::new(SKYRIM), temp.path(), &races).unwrap();
        for (role, file) in [("mount", "paired_mount.b21clip"), ("dismount", "paired_dismount.b21clip")] {
            assert!(horse[0].clips.iter().any(|clip| clip.role == role && clip.file == file), "{role}");
            let clip = b21clip::read(&source_vfs::read(temp.path().join("horse").join(file)).unwrap()).unwrap();
            assert!(clip.duration > 0.5 && clip.tracks.len() > 20, "{file}: {} s, {} tracks", clip.duration, clip.tracks.len());
            assert_eq!(clip.accumulation_root, "NPC Root [Root]");
            assert!(clip.tracks.iter().any(|track| track.bone == "SaddleBone"));
        }
        assert!(horse[0].clips.iter().any(|clip| clip.role == "sprint"));
        for event in ["jumpStanding", "jumpForward", "jumpSprint"] {
            assert!(horse[0].clips.iter().any(|clip| clip.role == "jump" && clip.attack_event == event), "{event}");
        }
    }

    #[test]
    fn draugr_stage_a_pose_and_a_way_out_for_every_resting_place() {
        if !source_vfs::is_dir(&Path::new(SKYRIM).join("meshes/actors/draugr")) {
            eprintln!("skipped: no extracted Skyrim data");
            return;
        }
        for (family, project, character, skeleton) in [
            ("draugr", r"Actors\Draugr\DraugrProject.hkx", r"Actors\Draugr\Characters\Draugr.hkx", r"Actors\Draugr\Character Assets\skeleton.hkx"),
            ("draugr_skeleton", r"Actors\Draugr\DraugrSkeletonProject.hkx", r"Actors\Draugr\CharacterSkeleton\Draugr_Skeleton.hkx", r"Actors\Draugr\Character Assets\skeleton.hkx"),
        ] {
            let temp = tempfile::tempdir().unwrap();
            let (staged, _) = stage_files(family, project, character, skeleton, Path::new(SKYRIM), temp.path(), &[("000D53:Skyrim.esm".to_string(), 96.0)]).unwrap();
            assert_eq!(staged[0].rests.len(), 5, "{family}");
            let read = |file: &str| b21clip::read(&fs::read(temp.path().join(family).join(file)).unwrap()).unwrap();
            for rest in &staged[0].rests {
                let (idle, exit) = (read(&rest.idle), read(&rest.exit));
                assert!(idle.tracks.len() > 20 && exit.tracks.len() > 20, "{family} {rest:?}");
                let b21clip::Channel::Sampled(travel) = &exit.tracks[0].translation else { panic!("{family} {rest:?}") };
                let [side, ..] = *travel.last().unwrap();
                assert!(side.abs() < 20.0, "{family} {rest:?} leaves to the side: {side}");
                // Older frameworks pick special idles at random: a pose listed there would lay standing draugr down.
                assert!(staged[0].clips.iter().all(|clip| clip.file != rest.idle && clip.file != rest.exit), "{family} {rest:?}");
            }
        }
    }

    #[test]
    fn dragon_stages_the_hand_table_with_its_shout_events() {
        if !source_vfs::is_dir(&Path::new(SKYRIM).join("meshes/actors/dragon")) {
            eprintln!("skipped: no extracted Skyrim data");
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let (dragon, _) = stage_files("dragon", r"Actors\Dragon\DragonProject.hkx", r"Actors\Dragon\Characters\DragonTest.hkx",
            r"Actors\Dragon\Character Assets\skeleton.hkx", Path::new(SKYRIM), temp.path(), &[("00089D:Skyrim.esm".to_string(), 256.0)]).unwrap();
        let clips = &dragon[0].clips;
        assert_eq!(clips.len(), FAMILY_CLIPS[0].1.len());
        let exhale = clips.iter().find(|clip| clip.file == "shout_hoverexhaleflame.b21clip").unwrap();
        assert_eq!((exhale.role.as_str(), exhale.variant.as_str(), exhale.attack_event.as_str()), ("shout", "fly", "shoutRelease"));
        for file in ["ground_exhalefireball.b21clip", "shout_hoverexhalefireball.b21clip"] {
            assert!(clips.iter().any(|clip| clip.file == file && clip.attack_event == FIREBALL_RELEASE), "{file}");
            let clip = b21clip::read(&fs::read(temp.path().join("dragon").join(file)).unwrap()).unwrap();
            assert!(matches!(cast_cue(&clip), Some((2, _))), "{file} never releases its spell");
        }
        let approach = clips.iter().find(|clip| clip.file == "mtlandverticalapproach.b21clip").unwrap();
        assert_eq!((approach.role.as_str(), approach.attack_event.as_str()), ("land", "approach"));
        assert_eq!(fs::read_dir(temp.path().join("dragon")).unwrap().count(), 32);  // four stems serve two rows
    }
}

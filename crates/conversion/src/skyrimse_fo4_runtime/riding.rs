use conv_core::error::ConversionError;
use std::path::Path;

use nif_core_native::model::{NifFile, NifValue};
use serde::Serialize;

use super::raw::{self, RawRecord, f32_at};
use conv_legacy_model::ids::FormKey;
use crate::run::ConversionRun;
use conv_legacy_model::sym::StringInterner;
use crate::game::Game;

#[derive(Clone, Debug, PartialEq, Serialize)]
pub(crate) struct RidingRace {
    race: String,
    source_race: String,
    source_body_part_data: String,
    source_skeleton: String,
    target_skeleton: String,
    saddle_node: String,
    mount_offset: [f32; 3],
    dismount_offset: [f32; 3],
    camera_offset: [f32; 3],
}

#[derive(Serialize)]
pub(crate) struct RidingRuntimeOutput {
    version: u32,
    rider_enter_idle: String,
    rider_exit_idle: String,
    mount_keyword: String,
    rider_mount_heading_radians: f32,
    races: Vec<RidingRace>,
    /// Bridged horse: AnimationBridge base role -> rider `SyncLocomotionState` (Northern Fables sets it each update).
    #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub(crate) sync_states: std::collections::BTreeMap<String, i32>,
    #[serde(skip)]
    plugin: String,
}

impl RidingRuntimeOutput {
    pub(crate) fn write(&self, mod_path: &Path) -> Result<(), ConversionError> {
        write_catalog(self, mod_path, "Riding", &self.plugin)
    }
}

fn write_catalog(catalog: &impl Serialize, mod_path: &Path, folder: &str, plugin: &str) -> Result<(), ConversionError> {
    let directory = mod_path.join(crate::game::NORTHERN_FABLES_RUNTIME_DIR).join(folder);
    std::fs::create_dir_all(&directory).map_err(ConversionError::external)?;
    let bytes = serde_json::to_vec_pretty(catalog).map_err(ConversionError::external)?;
    std::fs::write(directory.join(format!("{plugin}.json")), bytes).map_err(ConversionError::external)
}

/// The races the player can ride, by source EditorID: merging the DLC plugins moves their object ids.
const DRAGON_RACES: [&str; 3] = ["DragonRace", "DragonBlackRace", "DLC2DragonBlackRace"];
/// Bend Will's third word, the one that tames a dragon.
const TAME_SPELL: &str = "DLC2VoiceBendWill3";

#[derive(Debug, Serialize)]
struct DragonRidingRace {
    race: String,
    source_race: String,
    saddle_node: &'static str,
    mount_offset: [f32; 3],
    dismount_offset: [f32; 3],
    camera_offset: [f32; 3],
}

#[derive(Debug, Serialize)]
pub(crate) struct DragonRidingOutput {
    version: u32,
    rider_enter_idle: String,
    rider_exit_idle: String,
    mount_keyword: String,
    rider_mount_heading_radians: f32,
    tame_spell: String,
    races: Vec<DragonRidingRace>,
    #[serde(skip)]
    pub(crate) missing: Vec<&'static str>,
    #[serde(skip)]
    plugin: String,
}

impl DragonRidingOutput {
    pub(crate) fn write(&self, mod_path: &Path) -> Result<(), ConversionError> {
        write_catalog(self, mod_path, "DragonRiding", &self.plugin)
    }
}

/// The dragon riding catalog; the rider idles, keyword and heading are the horse's.
pub(crate) fn prepare_dragon_riding_output(
    run: &ConversionRun,
    horse: &RidingRuntimeOutput,
) -> Result<Option<DragonRidingOutput>, ConversionError> {
    let mapper = run
        .mapper_state
        .as_ref()
        .ok_or(ConversionError::InvalidData("Riding mapper is unavailable".into()))?;
    let output_plugin = run.interner.intern(&run.config.output_plugin_name);
    raw::read(run, |reader| {
        let records = |sig: [u8; 4]| reader.source_keys(sig).into_iter().map(|key| reader.source(key)).collect::<Result<Vec<_>, _>>();
        Ok(dragon_riding(horse, &records(*b"RACE")?, &records(*b"SPEL")?, &run.interner, |source| {
            mapper
                .source_to_target
                .get(&source.key)
                .copied()
                .filter(|target| target.plugin == output_plugin && reader.target_sig(*target) == Some(source.sig))
        }))
    })
}

fn dragon_riding(
    horse: &RidingRuntimeOutput,
    races: &[RawRecord],
    spells: &[RawRecord],
    interner: &StringInterner,
    target: impl Fn(&RawRecord) -> Option<FormKey>,
) -> Option<DragonRidingOutput> {
    let converted = |records: &[RawRecord], editor_id: &str| {
        let source = records.iter().find(|record| !record.deleted() && record.eid().as_deref() == Some(editor_id))?;
        Some((runtime_key(target(source)?, interner), runtime_key(source.key, interner)))
    };
    let (tame_spell, _) = converted(spells, TAME_SPELL)?;
    let mut missing = Vec::new();
    let mut rows = Vec::new();
    for editor_id in DRAGON_RACES {
        let Some((race, source_race)) = converted(races, editor_id) else {
            missing.push(editor_id);
            continue;
        };
        // Tuned for the FO4 rider; the source RACE.DATA offsets are for Skyrim's own mounting.
        rows.push(DragonRidingRace {
            race,
            source_race,
            saddle_node: "NPC Saddlebone",
            mount_offset: [-250.0, 0.0, 0.0],
            dismount_offset: [-100.0, 0.0, 65.0],
            camera_offset: [0.0; 3],
        });
    }
    (!rows.is_empty()).then(|| DragonRidingOutput {
        version: 1,
        rider_enter_idle: horse.rider_enter_idle.clone(),
        rider_exit_idle: horse.rider_exit_idle.clone(),
        mount_keyword: horse.mount_keyword.clone(),
        rider_mount_heading_radians: horse.rider_mount_heading_radians,
        tame_spell,
        races: rows,
        missing,
        plugin: horse.plugin.clone(),
    })
}

pub(crate) fn prepare_riding_runtime_output(
    run: &ConversionRun,
    source_data_root: &Path,
    target_data_root: &Path,
    rider_enter_idle: FormKey,
    rider_exit_idle: FormKey,
    mount_keyword: FormKey,
    rider_mount_heading_radians: f32,
) -> Result<Option<RidingRuntimeOutput>, ConversionError> {
    if run.source != Game::SkyrimSe || run.target != Game::Fo4 {
        return Ok(None);
    }
    if !rider_mount_heading_radians.is_finite() {
        return Err(ConversionError::InvalidData("Source rider entry heading must be finite".into()));
    }
    let mapper = run
        .mapper_state
        .as_ref()
        .ok_or(ConversionError::InvalidData("Riding mapper is unavailable".into()))?;
    let output_plugin = run.interner.intern(&run.config.output_plugin_name);
    raw::read(run, |reader| {
        let mut races = Vec::new();
        for source_key in reader.source_keys(*b"RACE") {
            let source = reader.source(source_key)?;
            if !is_horse_skeleton(&source) {
                continue;
            }
            let Some(target_key) = mapper
                .source_to_target
                .get(&source_key)
                .filter(|target| target.plugin == output_plugin)
            else {
                continue;
            };
            let Some(target) = reader.target(*target_key) else {
                continue;
            };
            if target.sig != *b"RACE" {
                return Err(ConversionError::InvalidData(format!(
                    "Horse RACE {} mapped to a non-RACE",
                    source_key.format(&run.interner)
                )));
            }
            let Some(body_key) = source.form_of(b"GNAM") else {
                return Err(ConversionError::InvalidData(format!(
                    "Horse {} has no source BPTD",
                    source_key.format(&run.interner)
                )));
            };
            let source_skeleton = skeleton_path(&source)?;
            let target_skeleton = skeleton_path(&target)?;
            let source_nif = NifFile::load(mesh_path(source_data_root, &source_skeleton)).map_err(ConversionError::external)?;
            let target_nif = NifFile::load(mesh_path(target_data_root, &target_skeleton)).map_err(ConversionError::external)?;
            validate_saddle_conversion(&source_nif, &target_nif)?;
            races.push(project_riding_race(
                &source,
                body_key,
                *target_key,
                source_skeleton,
                target_skeleton,
                &run.interner,
            )?);
        }
        if races.is_empty() {
            return Ok(None);
        }
        for idle in [rider_enter_idle, rider_exit_idle] {
            if idle.plugin != output_plugin
                || reader.target(idle).is_none_or(|record| record.sig != *b"IDLE")
            {
                return Err(ConversionError::InvalidData(format!(
                    "Converted riding interaction IDLE {} is unavailable",
                    idle.format(&run.interner)
                )));
            }
        }
        if mount_keyword.plugin != output_plugin
            || reader
                .target(mount_keyword)
                .is_none_or(|record| record.sig != *b"KYWD")
        {
            return Err(ConversionError::InvalidData("Converted riding target keyword is unavailable".into()));
        }
        races.sort_by(|left, right| left.race.cmp(&right.race));
        Ok(Some(RidingRuntimeOutput {
            version: 1,
            rider_enter_idle: runtime_key(rider_enter_idle, &run.interner),
            rider_exit_idle: runtime_key(rider_exit_idle, &run.interner),
            mount_keyword: runtime_key(mount_keyword, &run.interner),
            rider_mount_heading_radians,
            races,
            sync_states: Default::default(),
            plugin: run.config.output_plugin_name.clone(),
        }))
    })
}

/// The race's one skeleton (`ANAM` zstrings), as a data-relative mesh path.
fn skeleton_path(record: &RawRecord) -> Result<String, ConversionError> {
    let mut paths = record
        .all(b"ANAM")
        .map(|data| crate::session::zstring(data).replace('\\', "/"))
        .collect::<Vec<_>>();
    paths.sort();
    paths.dedup_by(|left, right| left.eq_ignore_ascii_case(right));
    let [path] = paths.as_slice() else {
        return Err(ConversionError::InvalidData("Riding requires one exact source-owned skeleton per race".into()));
    };
    if path.starts_with('/') || path.contains(':') || path.split('/').any(|part| part == "..") {
        return Err(ConversionError::InvalidData("Riding skeleton is not a data-relative mesh path".into()));
    }
    Ok(path.clone())
}

fn mesh_path(data_root: &Path, path: &str) -> std::path::PathBuf {
    data_root
        .join("meshes")
        .join(path.replace('/', std::path::MAIN_SEPARATOR_STR))
}

fn saddle_signature(nif: &NifFile) -> Result<Vec<(String, [NifValue; 3])>, ConversionError> {
    let nodes = nif.blocks.iter().filter(|block| {
        matches!(block.get_field("Name"), Some(NifValue::String(name)) if name == "SaddleBone")
    }).collect::<Vec<_>>();
    let [node] = nodes.as_slice() else {
        return Err(ConversionError::InvalidData("Horse skeleton requires one SaddleBone".into()));
    };
    let mut node = *node;
    let mut chain = Vec::new();
    let mut seen = std::collections::HashSet::new();
    loop {
        if !seen.insert(node.block_id) {
            return Err(ConversionError::InvalidData("Saddle parent chain is cyclic".into()));
        }
        let Some(NifValue::String(name)) = node.get_field("Name") else {
            return Err(ConversionError::InvalidData("Saddle parent chain has an unnamed node".into()));
        };
        let mut transform = [NifValue::Null, NifValue::Null, NifValue::Null];
        for (index, field) in ["Translation", "Rotation", "Scale"].iter().enumerate() {
            transform[index] = node
                .get_field(field)
                .ok_or_else(|| ConversionError::InvalidData(format!("{name} lacks {field}")))?
                .clone();
        }
        chain.push((name.clone(), transform));
        let parents = nif
            .blocks
            .iter()
            .filter(|block| match block.get_field("Children") {
                Some(NifValue::Array(children)) => children
                    .iter()
                    .any(|child| matches!(child, NifValue::Ref(id) if *id == node.block_id as i32)),
                _ => false,
            })
            .collect::<Vec<_>>();
        match parents.as_slice() {
            [] if chain.len() > 1 => return Ok(chain),
            [parent] => node = parent,
            _ => return Err(ConversionError::InvalidData("Horse SaddleBone requires one complete scene parent chain".into())),
        }
    }
}

fn validate_saddle_conversion(source: &NifFile, target: &NifFile) -> Result<(), ConversionError> {
    if target.header.bs_version != 130 || saddle_signature(source)? != saddle_signature(target)? {
        return Err(ConversionError::InvalidData("Converted horse changed the source saddle attachment or is not FO4".into()));
    }
    Ok(())
}

fn is_horse_skeleton(record: &RawRecord) -> bool {
    record.all(b"ANAM").any(|data| {
        crate::session::zstring(data)
            .replace('\\', "/")
            .split('/')
            .any(|part| part.eq_ignore_ascii_case("horse"))
    })
}

/// Skyrim RACE `DATA` (164 bytes): the nine mount floats (mount, dismount, camera offset) at 128.
fn project_riding_race(
    source: &RawRecord,
    body: FormKey,
    target: FormKey,
    source_skeleton: String,
    target_skeleton: String,
    interner: &StringInterner,
) -> Result<RidingRace, ConversionError> {
    let data = source.first(b"DATA").ok_or(ConversionError::InvalidData("Horse RACE has no DATA".into()))?;
    if data.len() != 164 {
        return Err(ConversionError::Unsupported("Horse RACE.DATA has an unsupported source layout".into()));
    }
    let vector = |prefix: &str, byte_offset: usize| -> Result<[f32; 3], ConversionError> {
        let mut result = [0.0; 3];
        for (index, axis) in ["x", "y", "z"].into_iter().enumerate() {
            let value = f32_at(data, byte_offset + index * 4).unwrap();
            if !value.is_finite() {
                return Err(ConversionError::InvalidData(format!("Horse RACE.DATA has non-finite mount_data_{prefix}_{axis}")));
            }
            result[index] = value;
        }
        Ok(result)
    };
    Ok(RidingRace {
        race: runtime_key(target, interner),
        source_race: runtime_key(source.key, interner),
        source_body_part_data: runtime_key(body, interner),
        source_skeleton,
        target_skeleton,
        saddle_node: "SaddleBone".into(),
        mount_offset: vector("mount_offset", 128)?,
        dismount_offset: vector("dismount_offset", 140)?,
        camera_offset: vector("mount_camera_offset", 152)?,
    })
}

fn runtime_key(key: FormKey, interner: &StringInterner) -> String {
    format!(
        "{:06X}:{}",
        key.local,
        interner.resolve(key.plugin).unwrap()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const HORSE_DATA: &str = "FF00FF00FF00FF00FF00FF00FF0000000000803F0000803F0000803F0000803F0889500000007A43000000000000C84200C07944000060400000803F0000803F01000000FFFFFFFFFFFFFFFF00000000FFFFFFFF0000803F0000000000002041000020410000C0420000000000000000000000000000803E0000A040000000007FEA7DC20000000000000000000048C2000000000000824200000000000096C300000000";

    fn fixture(interner: &StringInterner, data: Vec<u8>) -> (RawRecord, FormKey, FormKey) {
        let files = [interner.intern("Skyrim.esm")];
        let race = RawRecord::new(
            b"RACE",
            FormKey { local: 0x131FD, plugin: files[0] },
            vec![(b"DATA", data), (b"ANAM", b"Actors\\Horse\\Character Assets\\skeleton.nif\0".to_vec())],
            &files,
        );
        let key = |local, plugin: &str| FormKey { local, plugin: interner.intern(plugin) };
        (race, key(0x60716, "Skyrim.esm"), key(0x10123, "Converted.esm"))
    }

    fn horse_data() -> Vec<u8> {
        HORSE_DATA
            .as_bytes()
            .chunks_exact(2)
            .map(|chunk| u8::from_str_radix(std::str::from_utf8(chunk).unwrap(), 16).unwrap())
            .collect()
    }

    #[test]
    fn riding_projection_reads_official_horse_raw_data() {
        let interner = StringInterner::new();
        let (race, body, target) = fixture(&interner, horse_data());
        assert!(is_horse_skeleton(&race));
        assert_eq!(skeleton_path(&race).unwrap(), "Actors/Horse/Character Assets/skeleton.nif");
        let value =
            project_riding_race(&race, body, target, "source.nif".into(), "target.nif".into(), &interner).unwrap();
        assert_eq!(value.mount_offset, [-63.479, 0.0, 0.0]);
        assert_eq!(value.dismount_offset, [-50.0, 0.0, 65.0]);
        assert_eq!(value.camera_offset, [0.0, -300.0, 0.0]);
        assert_eq!(value.race, "010123:Converted.esm");
        assert_eq!(value.saddle_node, "SaddleBone");
        let mut short = horse_data();
        short.pop();
        let (race, body, target) = fixture(&interner, short);
        assert!(
            project_riding_race(&race, body, target, "source.nif".into(), "target.nif".into(), &interner).is_err()
        );
    }

    #[test]
    fn dragon_catalog_resolves_races_and_tame_spell_by_editor_id() {
        let interner = StringInterner::new();
        let files = [interner.intern("Skyrim.esm")];
        let output = interner.intern("Out.esm");
        let record = |sig: &[u8; 4], local: u32, editor_id: &str| {
            RawRecord::new(sig, FormKey { local, plugin: files[0] }, vec![(b"EDID", format!("{editor_id}\0").into_bytes())], &files)
        };
        let races = [
            record(b"RACE", 0x012E82, "DragonRace"),
            record(b"RACE", 0x1052A3, "UndeadDragonRace"),
            record(b"RACE", 0x44388B, "DragonBlackRace"),
            record(b"RACE", 0x44388C, "DLC2DragonBlackRace"),
        ];
        let spells = [record(b"SPEL", 0x4509DC, "DLC2VoiceBendWill1"), record(b"SPEL", 0x4509E1, "DLC2VoiceBendWill3")];
        let horse = RidingRuntimeOutput {
            version: 1,
            rider_enter_idle: "FF0001:Out.esm".into(),
            rider_exit_idle: "FF0002:Out.esm".into(),
            mount_keyword: "FF0003:Out.esm".into(),
            rider_mount_heading_radians: 1.5,
            races: Vec::new(),
            sync_states: Default::default(),
            plugin: "Out.esm".into(),
        };
        // The black dragon was not converted.
        let target = |source: &RawRecord| {
            (source.key.local != 0x44388B).then_some(FormKey { local: source.key.local + 1, plugin: output })
        };
        let catalog = dragon_riding(&horse, &races, &spells, &interner, target).unwrap();
        assert_eq!(catalog.missing, ["DragonBlackRace"]);

        let dir = tempfile::tempdir().unwrap();
        catalog.write(dir.path()).unwrap();
        let path = dir.path().join(crate::game::NORTHERN_FABLES_RUNTIME_DIR).join("DragonRiding/Out.esm.json");
        let written: serde_json::Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        let row = |race: &str, source: &str| {
            serde_json::json!({
                "race": race, "source_race": source, "saddle_node": "NPC Saddlebone",
                "mount_offset": [-250.0, 0.0, 0.0], "dismount_offset": [-100.0, 0.0, 65.0], "camera_offset": [0.0, 0.0, 0.0],
            })
        };
        assert_eq!(
            written,
            serde_json::json!({
                "version": 1,
                "rider_enter_idle": "FF0001:Out.esm",
                "rider_exit_idle": "FF0002:Out.esm",
                "mount_keyword": "FF0003:Out.esm",
                "rider_mount_heading_radians": 1.5,
                "tame_spell": "4509E2:Out.esm",
                "races": [row("012E83:Out.esm", "012E82:Skyrim.esm"), row("44388D:Out.esm", "44388C:Skyrim.esm")],
            })
        );
        assert!(dragon_riding(&horse, &races, &spells[..1], &interner, target).is_none(), "no tame spell");
        assert!(dragon_riding(&horse, &races, &spells, &interner, |source| (source.sig == *b"SPEL").then_some(source.key)).is_none(), "no race");
    }

    #[test]
    fn riding_saddle_requires_preserved_source_parent_and_transform() {
        use nif_core_native::model::NifBlock;
        let mut source = NifFile::new("skyrimse");
        source.blocks.clear();
        let mut parent = NifBlock::new(0, "NiNode");
        parent.set_field("Name", NifValue::String("HorseSpine2".into()));
        parent.set_field("Children", NifValue::Array(vec![NifValue::Ref(1)]));
        parent.set_field("Translation", NifValue::Vec3([0.0; 3]));
        parent.set_field(
            "Rotation",
            NifValue::Matrix33([[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]]),
        );
        parent.set_field("Scale", NifValue::Float(1.0));
        let mut saddle = NifBlock::new(1, "NiNode");
        saddle.set_field("Name", NifValue::String("SaddleBone".into()));
        saddle.set_field("Translation", NifValue::Vec3([0.0, 2.0, 4.0]));
        saddle.set_field(
            "Rotation",
            NifValue::Matrix33([[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]]),
        );
        saddle.set_field("Scale", NifValue::Float(1.0));
        source.blocks.extend([parent, saddle]);
        let mut target = NifFile::new("fo4");
        target.blocks = source.blocks.clone();
        validate_saddle_conversion(&source, &target).unwrap();
        target.blocks[1].set_field("Translation", NifValue::Vec3([0.0, 0.0, 0.0]));
        assert!(validate_saddle_conversion(&source, &target).is_err());
        target.blocks = source.blocks.clone();
        target.blocks[0].set_field("Name", NifValue::String("Root".into()));
        assert!(validate_saddle_conversion(&source, &target).is_err());
        target.blocks = source.blocks.clone();
        target.blocks[0].set_field("Translation", NifValue::Vec3([0.0, 0.0, 10.0]));
        assert!(validate_saddle_conversion(&source, &target).is_err());
        target.blocks.clear();
        assert!(validate_saddle_conversion(&source, &target).is_err());
    }
}

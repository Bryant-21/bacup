use conv_core::error::ConversionError;
#[cfg(test)]
use std::collections::HashSet;

use nif_core_native::model::{NifFile, NifValue};
use super::NifBlockExt;
#[cfg(test)]
use indexmap::IndexMap;

pub use conv_anims::weapon_parts::*;

#[path = "weapon_parts_graph.rs"]
mod graph;
#[path = "legacy_weapon_parts.rs"]
mod phase;
pub use phase::ConvertLegacyWeaponPartsPhase;
#[cfg(test)]
#[path = "creature_properties_tests.rs"]
mod creature_properties_tests;
pub use phase::stage_model_parts;

pub(super) fn attach_empty_idle(weapon: &mut NifFile) -> Result<(), ConversionError> {
    let (manager, _, _) = ensure_controller_manager(weapon)?;
    let sequence = weapon.add_block("NiControllerSequence", None);
    for (field, value) in [
        ("Name", NifValue::String("LegacyIdle".into())),
        ("Manager", NifValue::Ref(manager as i32)),
        ("Frequency", NifValue::Float(1.0)),
        ("Weight", NifValue::Float(1.0)),
        ("Start Time", NifValue::Float(0.0)),
        ("Stop Time", NifValue::Float(0.0333333)),
        ("Cycle Type", NifValue::UInt(0)),
    ] {
        weapon.blocks[sequence].set_field(field, value);
    }
    let mut sequences = array(weapon.blocks[manager].get_field("Controller Sequences")).to_vec();
    sequences.push(NifValue::Ref(sequence as i32));
    set_array(
        weapon,
        manager,
        "Num Controller Sequences",
        "Controller Sequences",
        sequences,
    );
    Ok(())
}

/// On the ground, in the Pip-Boy and on the inspect screen the game has no graph to run: it freezes a weapon at the start of
/// its first sequence, which left the slide back and the trigger pulled when that was the shot.
pub(super) fn put_idle_first(weapon: &mut NifFile) {
    let Some(manager) = weapon.blocks.iter().position(|block| block.type_name == "NiControllerManager") else { return };
    let mut sequences = array(weapon.blocks[manager].get_field("Controller Sequences")).to_vec();
    sequences.sort_by_key(|sequence| {
        reference(Some(sequence)).and_then(|id| weapon.blocks[id].string_field("Name")).as_deref() != Some("LegacyIdle")
    });
    set_array(weapon, manager, "Num Controller Sequences", "Controller Sequences", sequences);
}

pub(super) fn attach_behavior(weapon: &mut NifFile, project: &str) -> Result<(), ConversionError> {
    let root = weapon
        .header
        .footer_roots
        .first()
        .copied()
        .filter(|id| *id >= 0)
        .ok_or(ConversionError::InvalidData("weapon NIF has no root".into()))? as usize;
    if weapon
        .blocks
        .iter()
        .any(|block| block.type_name == "BSBehaviorGraphExtraData")
    {
        return Err(
            ConversionError::InvalidData("weapon already has an FX behavior; merging its moving-part graph is required".into()),
        );
    }
    let bged = weapon.add_block("BSBehaviorGraphExtraData", None);
    weapon.blocks[bged].set_field("Name", NifValue::String("BGED".into()));
    weapon.blocks[bged].set_field(
        "Behaviour Graph File",
        NifValue::String(project.replace('/', "\\")),
    );
    weapon.blocks[bged].set_field("Controls Base Skeleton", NifValue::Bool(false));
    let mut extras = array(weapon.blocks[root].get_field("Extra Data List")).to_vec();
    extras.push(NifValue::Ref(bged as i32));
    set_array(
        weapon,
        root,
        "Num Extra Data List",
        "Extra Data List",
        extras,
    );
    if let Some(block) = weapon
        .blocks
        .iter_mut()
        .find(|block| block.type_name == "BSXFlags")
    {
        let flags = match block.get_field("Integer Data") {
            Some(NifValue::UInt(value)) => *value,
            Some(NifValue::Int(value)) => *value as u64,
            _ => 0,
        };
        block.set_field("Integer Data", NifValue::UInt(flags | 1));
    }
    Ok(())
}

pub(super) fn attach_rigged_weapon_part_sequence(
    weapon: &mut NifFile,
    kf: &NifFile,
    sequence_index: usize,
    output_name: &str,
    start_seconds: f64,
    end_seconds: Option<f64>,
    playback_speed: f64,
    looping: bool,
    morphs: &[MorphRig],
) -> Result<WeaponPartSequenceReceipt, ConversionError> {
    attach_controller_sequence(weapon, kf, sequence_index, output_name, start_seconds, end_seconds, playback_speed, looping, false, None, morphs)
}

#[cfg(test)]
pub(crate) fn attach_weapon_part_sequence(
    weapon: &mut NifFile,
    kf: &NifFile,
    sequence_index: usize,
    output_name: &str,
    start_seconds: f64,
    end_seconds: Option<f64>,
    playback_speed: f64,
    looping: bool,
) -> Result<WeaponPartSequenceReceipt, ConversionError> {
    attach_rigged_weapon_part_sequence(weapon, kf, sequence_index, output_name, start_seconds, end_seconds, playback_speed, looping, &[])
}

#[cfg(test)]
pub(crate) fn attach_named_weapon_part_sequence(
    weapon: &mut NifFile,
    kf: &NifFile,
    output_name: &str,
    playback_speed: f64,
    names: &HashSet<String>,
) -> Result<WeaponPartSequenceReceipt, ConversionError> {
    attach_controller_sequence(weapon, kf, 0, output_name, 0.0, None, playback_speed, false, false, Some(names), &[])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn zero_interpolator(nif: &mut NifFile) -> usize {
        let data = nif.add_block("NiFloatData", None);
        nif.blocks[data].set_field(
            "Data",
            NifValue::Struct(IndexMap::from([
                ("Num Keys".into(), NifValue::UInt(2)),
                ("Interpolation".into(), NifValue::UInt(2)),
                (
                    "Keys".into(),
                    NifValue::Array(
                        [0.0, 1.0]
                            .into_iter()
                            .map(|time| {
                                NifValue::Struct(IndexMap::from([
                                    ("Time".into(), NifValue::Float(time)),
                                    ("Value".into(), NifValue::Float(0.0)),
                                    ("Forward".into(), NifValue::Float(0.0)),
                                    ("Backward".into(), NifValue::Float(0.0)),
                                ]))
                            })
                            .collect(),
                    ),
                ),
            ])),
        );
        let interpolator = nif.add_block("NiFloatInterpolator", None);
        nif.blocks[interpolator].set_field("Data", NifValue::Ref(data as i32));
        interpolator
    }

    #[test]
    fn neutral_legacy_shader_channels_have_explicit_receipts_and_require_zero_baselines() {
        let mut weapon = NifFile::new("fo4");
        let shape = weapon.add_block("BSTriShape", None);
        weapon.blocks[shape].set_field("Name", NifValue::String("##Display:0".into()));
        let shader = weapon.add_block("BSLightingShaderProperty", None);
        weapon.blocks[shader].set_field("Refraction Strength", NifValue::Float(0.0));
        weapon.blocks[shape].set_field("Shader Property", NifValue::Ref(shader as i32));
        set_array(
            &mut weapon,
            0,
            "Num Children",
            "Children",
            vec![NifValue::Ref(shape as i32)],
        );
        let mut source = kf();
        let mut links = Vec::new();
        for (kind, identifier) in [
            ("NiTextureTransformController", "0-0-TT_ROTATE"),
            ("BSRefractionFirePeriodController", ""),
            ("BSRefractionStrengthController", ""),
        ] {
            let interpolator = zero_interpolator(&mut source);
            links.push(NifValue::Struct(IndexMap::from([
                ("Node Name".into(), NifValue::String("##Display:0".into())),
                ("Controller Type".into(), NifValue::String(kind.into())),
                ("Controller ID".into(), NifValue::String(identifier.into())),
                ("Interpolator".into(), NifValue::Ref(interpolator as i32)),
            ])));
        }
        let sequence = source
            .blocks
            .iter()
            .position(|block| block.type_name == "NiControllerSequence")
            .unwrap();
        set_array(
            &mut source,
            sequence,
            "Num Controlled Blocks",
            "Controlled Blocks",
            links,
        );
        let receipt = attach_weapon_part_sequence(
            &mut weapon,
            &source,
            0,
            "LegacyReload",
            0.0,
            None,
            1.0,
            false,
        )
        .unwrap();
        assert_eq!(receipt.neutral_shader_tracks.len(), 2);
        assert_eq!(receipt.matched_tracks.len(), 1);
        assert!(weapon.blocks.iter().any(|block| block.type_name
            == "BSLightingShaderPropertyFloatController"
            && block.get_field("Controlled Variable") == Some(&NifValue::UInt(0))));
        let mut missing_strength = source.clone();
        let links = array(source.blocks[sequence].get_field("Controlled Blocks"));
        set_array(
            &mut missing_strength,
            sequence,
            "Num Controlled Blocks",
            "Controlled Blocks",
            links[..2].to_vec(),
        );
        assert!(
            attach_weapon_part_sequence(
                &mut weapon,
                &missing_strength,
                0,
                "MissingStrength",
                0.0,
                None,
                1.0,
                false,
            )
            .is_err()
        );
        let mut nonzero_strength = source.clone();
        let NifValue::Struct(strength_link) = &links[2] else {
            panic!();
        };
        let strength = reference(strength_link.get("Interpolator")).unwrap();
        nonzero_strength.blocks[strength].set_field("Data", NifValue::Ref(-1));
        nonzero_strength.blocks[strength].set_field("Value", NifValue::Float(0.1));
        assert!(
            attach_weapon_part_sequence(
                &mut weapon,
                &nonzero_strength,
                0,
                "NonzeroStrength",
                0.0,
                None,
                1.0,
                false,
            )
            .is_err()
        );
        weapon.blocks[shader].set_field("Refraction Strength", NifValue::Float(0.5));
        assert!(
            attach_weapon_part_sequence(
                &mut weapon,
                &source,
                0,
                "NonNeutral",
                0.0,
                None,
                1.0,
                false
            )
            .is_err()
        );
    }

    #[test]
    fn source_shader_tracks_bind_converted_properties_and_roundtrip_native_controllers() {
        for shader_kind in ["BSLightingShaderProperty", "BSEffectShaderProperty"] {
            let mut weapon = NifFile::new("fo4");
            let shape = weapon.add_block("BSTriShape", None);
            weapon.blocks[shape].set_field("Name", NifValue::String("##Display:0".into()));
            let shader = weapon.add_block(shader_kind, None);
            weapon.blocks[shape].set_field("Shader Property", NifValue::Ref(shader as i32));
            let color = IndexMap::from([("Controller Type".into(), NifValue::String("NiMaterialColorController".into())), ("Controller ID".into(), NifValue::String("SELF_ILLUM".into()))]);
            let (kind, field, variable, blend) = shader_controller_binding(&color, shader_kind).unwrap();
            ensure_shader_controller(&mut weapon, shader, kind, field, variable, blend);
            set_array(
                &mut weapon,
                0,
                "Num Children",
                "Children",
                vec![NifValue::Ref(shape as i32)],
            );
            let mut source = kf();
            let mut links = Vec::new();
            for (kind, identifier, point3) in [
                ("NiMaterialColorController", "SELF_ILLUM", true),
                ("BSMaterialEmittanceMultController", "", false),
                ("NiTextureTransformController", "0-0-TT_TRANSLATE_U", false),
                ("NiTextureTransformController", "0-0-TT_SCALE_V", false),
                ("NiAlphaController", "", false),
            ] {
                let interpolator = source.add_block(
                    if point3 {
                        "NiPoint3Interpolator"
                    } else {
                        "NiFloatInterpolator"
                    },
                    None,
                );
                let data = source.add_block(if point3 { "NiPosData" } else { "NiFloatData" }, None);
                source.blocks[interpolator].set_field("Data", NifValue::Ref(data as i32));
                links.push(NifValue::Struct(IndexMap::from([
                    ("Node Name".into(), NifValue::String("##Display:0".into())),
                    (
                        "Property Type".into(),
                        NifValue::String("NiMaterialProperty".into()),
                    ),
                    ("Controller Type".into(), NifValue::String(kind.into())),
                    ("Controller ID".into(), NifValue::String(identifier.into())),
                    ("Interpolator".into(), NifValue::Ref(interpolator as i32)),
                    ("Controller".into(), NifValue::Ref(-1)),
                ])));
            }
            let sequence = source
                .blocks
                .iter()
                .position(|block| block.type_name == "NiControllerSequence")
                .unwrap();
            set_array(
                &mut source,
                sequence,
                "Num Controlled Blocks",
                "Controlled Blocks",
                links,
            );
            let receipt = attach_weapon_part_sequence(
                &mut weapon,
                &source,
                0,
                "LegacyReload",
                0.0,
                None,
                1.25,
                false,
            )
            .unwrap();
            assert_eq!(receipt.matched_tracks.len(), 5);
            let bytes = weapon.to_bytes().unwrap();
            let reloaded = NifFile::from_bytes(&bytes, None).unwrap();
            let sequence = reloaded
                .blocks
                .iter()
                .find(|block| block.type_name == "NiControllerSequence")
                .unwrap();
            for link in array(sequence.get_field("Controlled Blocks")) {
                let NifValue::Struct(link) = link else {
                    panic!();
                };
                assert_eq!(link["Property Type"], NifValue::String(shader_kind.into()));
                let controller = reference(link.get("Controller")).unwrap();
                assert_eq!(
                    reference(reloaded.blocks[controller].get_field("Target")),
                    Some(shader)
                );
                assert_eq!(
                    reloaded.blocks[controller].f64_field("Start Time"),
                    Some(0.0)
                );
                assert_eq!(
                    reloaded.blocks[controller].f64_field("Stop Time"),
                    Some(1.0)
                );
                let interpolator = reference(link.get("Interpolator")).unwrap();
                assert!(reference(reloaded.blocks[interpolator].get_field("Data")).is_some());
            }
            let chain = controller_chain(
                &reloaded,
                reference(reloaded.blocks[shader].get_field("Controller")),
            );
            assert_eq!(chain.len(), 5);
            assert!(
                chain
                    .iter()
                    .all(|id| nif_core_native::fo4_block_types::is_fo4_block_type(
                        &reloaded.blocks[*id].type_name
                    ))
            );
            assert!(!reloaded.blocks.iter().any(|block| matches!(
                block.type_name.as_str(),
                "NiMaterialColorController"
                    | "BSMaterialEmittanceMultController"
                    | "NiTextureTransformController"
                    | "NiAlphaController"
            )));
        }
    }

    #[test]
    fn shared_glow_tracks_bind_only_to_shapes_that_own_a_colour_controller() {
        let mut weapon = NifFile::new("fo4");
        let shaders = ["##Bulbs:0", "##GatlingLaserGun:0"].map(|name| {
            let shape = node(&mut weapon, name);
            weapon.blocks[shape].type_name = "BSTriShape".into();
            weapon.blocks[shape].set_field("Translation", NifValue::Vec3([0.0; 3]));
            let shader = weapon.add_block("BSLightingShaderProperty", None);
            weapon.blocks[shape].set_field("Shader Property", NifValue::Ref(shader as i32));
            shader
        });
        let own = ensure_shader_controller(&mut weapon, shaders[0], "BSLightingShaderPropertyColorController", "Controlled Color", 1, "NiBlendPoint3Interpolator");
        let mut source = NifFile::new("fo4");
        let white = source.add_block("NiPoint3Interpolator", None);
        source.blocks[white].set_field("Value", NifValue::Vec3([1.0; 3]));
        let glow = |name| track(name, "NiMaterialColorController", "SELF_ILLUM", "", white);
        sequence_with_links(vec![glow("##Bulbs:0"), glow("##GatlingLaserGun:0")], &mut source);
        let receipt = attach_weapon_part_sequence(&mut weapon, &source, 0, "LegacyIdle", 0.0, None, 1.0, true).unwrap();
        assert_eq!(receipt.matched_tracks, ["##Bulbs:0:NiMaterialColorController"]);
        assert_eq!(receipt.unmatched_part_tracks, ["##GatlingLaserGun:0"]);
        assert_eq!(controller_chain(&weapon, reference(weapon.blocks[shaders[0]].get_field("Controller"))), [own]);
        assert!(reference(weapon.blocks[shaders[1]].get_field("Controller")).is_none());
    }

    fn node(nif: &mut NifFile, name: &str) -> usize {
        let id = nif.add_block("NiNode", None);
        nif.blocks[id].set_field("Name", NifValue::String(name.into()));
        let mut children = array(nif.blocks[0].get_field("Children")).to_vec();
        children.push(NifValue::Ref(id as i32));
        set_array(nif, 0, "Num Children", "Children", children);
        id
    }

    fn kf() -> NifFile {
        let mut nif = NifFile::new("fo4");
        let sequence = nif.add_block("NiControllerSequence", None);
        nif.blocks[sequence].set_field("Start Time", NifValue::Float(0.0));
        nif.blocks[sequence].set_field("Stop Time", NifValue::Float(1.0));
        nif.blocks[sequence].set_field("Frequency", NifValue::Float(1.0));
        let mut links = Vec::new();
        for (name, controller, interpolator_type) in [
            (
                "Bip01 R Hand",
                "NiTransformController",
                "NiTransformInterpolator",
            ),
            (
                "##Slide",
                "NiTransformController",
                "NiTransformInterpolator",
            ),
            ("##Magazine", "NiVisController", "NiBoolInterpolator"),
            (
                "##OtherGun",
                "NiTransformController",
                "NiTransformInterpolator",
            ),
        ] {
            let interpolator = nif.add_block(interpolator_type, None);
            let data = nif.add_block(
                if interpolator_type == "NiBoolInterpolator" {
                    "NiBoolData"
                } else {
                    "NiTransformData"
                },
                None,
            );
            nif.blocks[interpolator].set_field("Data", NifValue::Ref(data as i32));
            links.push(NifValue::Struct(IndexMap::from([
                ("Node Name".into(), NifValue::String(name.into())),
                (
                    "Controller Type".into(),
                    NifValue::String(controller.into()),
                ),
                ("Interpolator".into(), NifValue::Ref(interpolator as i32)),
                ("Controller".into(), NifValue::Ref(-1)),
            ])));
        }
        set_array(
            &mut nif,
            sequence,
            "Num Controlled Blocks",
            "Controlled Blocks",
            links,
        );
        nif
    }

    fn float_track(nif: &mut NifFile, keys: &[(f64, f64)]) -> usize {
        let data = nif.add_block("NiFloatData", None);
        nif.blocks[data].set_field(
            "Data",
            NifValue::Struct(IndexMap::from([
                ("Num Keys".into(), NifValue::UInt(keys.len() as u64)),
                ("Interpolation".into(), NifValue::UInt(1)),
                (
                    "Keys".into(),
                    NifValue::Array(
                        keys.iter()
                            .map(|(time, value)| {
                                NifValue::Struct(IndexMap::from([
                                    ("Time".into(), NifValue::Float(*time)),
                                    ("Value".into(), NifValue::Float(*value)),
                                ]))
                            })
                            .collect(),
                    ),
                ),
            ])),
        );
        let interpolator = nif.add_block("NiFloatInterpolator", None);
        nif.blocks[interpolator].set_field("Data", NifValue::Ref(data as i32));
        interpolator
    }

    fn sequence_with_links(links: Vec<NifValue>, kf: &mut NifFile) {
        let sequence = kf.add_block("NiControllerSequence", None);
        for (field, value) in [("Start Time", 0.0), ("Stop Time", 1.0), ("Frequency", 1.0)] {
            kf.blocks[sequence].set_field(field, NifValue::Float(value));
        }
        set_array(kf, sequence, "Num Controlled Blocks", "Controlled Blocks", links);
    }

    fn track(name: &str, controller: &str, id: &str, interpolator_id: &str, interpolator: usize) -> NifValue {
        NifValue::Struct(IndexMap::from([
            ("Node Name".into(), NifValue::String(name.into())),
            ("Controller Type".into(), NifValue::String(controller.into())),
            ("Controller ID".into(), NifValue::String(id.into())),
            ("Interpolator ID".into(), NifValue::String(interpolator_id.into())),
            ("Interpolator".into(), NifValue::Ref(interpolator as i32)),
            ("Controller".into(), NifValue::Ref(-1)),
        ]))
    }

    #[test]
    fn emitter_tracks_bind_to_the_vanilla_manager_controlled_layout() {
        let mut weapon = NifFile::new("fo4");
        let system = node(&mut weapon, "##Smoke");
        weapon.blocks[system].type_name = "NiParticleSystem".into();
        let controller = weapon.add_block("NiPSysEmitterCtlr", None);
        weapon.blocks[controller].set_field("Modifier Name", NifValue::String("NiPSysBoxEmitter:0".into()));
        weapon.blocks[controller].set_field("Flags", NifValue::UInt(72));
        weapon.blocks[controller].set_field("Phase", NifValue::Float(0.125));
        weapon.blocks[system].set_field("Controller", NifValue::Ref(controller as i32));
        weapon.blocks[system].set_field("Translation", NifValue::Vec3([0.0; 3]));
        let mut source = NifFile::new("fo4");
        let birth = float_track(&mut source, &[(0.0, 360.0), (1.0, 120.0)]);
        let active = float_track(&mut source, &[(0.0, 1.0), (1.0, 0.0)]);
        sequence_with_links(
            vec![
                track("##Smoke", "NiPSysEmitterCtlr", "NiPSysBoxEmitter:0", "BirthRate", birth),
                track("##Smoke", "NiPSysEmitterCtlr", "NiPSysBoxEmitter:0", "EmitterActive", active),
            ],
            &mut source,
        );
        let receipt = attach_weapon_part_sequence(&mut weapon, &source, 0, "LegacyFire", 0.0, None, 1.0, false).unwrap();
        assert_eq!(receipt.matched_tracks.len(), 2);
        assert!(receipt.unmatched_part_tracks.is_empty());
        let emitter = &weapon.blocks[controller];
        assert_eq!(emitter.get_field("Flags"), Some(&NifValue::UInt(108)));
        assert_eq!(emitter.f64_field("Phase"), Some(0.0));
        assert_eq!(weapon.blocks[reference(emitter.get_field("Interpolator")).unwrap()].type_name, "NiBlendFloatInterpolator");
        assert_eq!(weapon.blocks[reference(emitter.get_field("Visibility Interpolator")).unwrap()].type_name, "NiBlendBoolInterpolator");
        let sequence = weapon.blocks.iter().find(|block| block.type_name == "NiControllerSequence").unwrap();
        for link in array(sequence.get_field("Controlled Blocks")) {
            let NifValue::Struct(fields) = link else { panic!() };
            assert_eq!(fields.get("Controller"), Some(&NifValue::Ref(controller as i32)));
            assert_eq!(fields.get("Controller ID"), Some(&NifValue::String("NiPSysBoxEmitter:0".into())));
        }
    }

    #[test]
    fn morph_target_rigs_one_bone_per_delta_and_keys_the_curve() {
        let mut source = NifFile::new("fnv");
        let strip = source.add_block("NiTriStrips", None);
        source.blocks[strip].set_field("Name", NifValue::String("##Band:0".into()));
        let vectors = |values: [[f32; 3]; 3]| NifValue::Array(values.map(NifValue::Vec3).to_vec());
        let data = source.add_block("NiMorphData", None);
        let frame = |name: &str, values| NifValue::Struct(IndexMap::from([("Frame Name".to_string(), NifValue::String(name.into())), ("Vectors".to_string(), values)]));
        source.blocks[data].set_field("Relative Targets", NifValue::UInt(1));
        source.blocks[data].set_field(
            "Morphs",
            NifValue::Array(vec![
                frame("Base", vectors([[0.0; 3], [1.0, 0.0, 0.0], [2.0, 0.0, 0.0]])),
                frame("Stretch", vectors([[0.0; 3], [2.0, 0.0, 0.0], [2.0, 0.0, 0.0]])),
            ]),
        );
        let morpher = source.add_block("NiGeomMorpherController", None);
        source.blocks[morpher].set_field("Target", NifValue::Ref(strip as i32));
        source.blocks[morpher].set_field("Data", NifValue::Ref(data as i32));

        let mut weapon = NifFile::new("fo4");
        let parent = node(&mut weapon, "##Band");
        let shape = weapon.add_block("BSTriShape", None);
        weapon.blocks[shape].set_field("Name", NifValue::String("##Band:0".into()));
        weapon.blocks[shape].set_field("Translation", NifValue::Vec3([1.0, 0.0, 0.0]));
        weapon.blocks[shape].set_field("Scale", NifValue::Float(2.0));
        set_array(&mut weapon, parent, "Num Children", "Children", vec![NifValue::Ref(shape as i32)]);
        let vertex = |value: [f32; 3]| NifValue::Struct(IndexMap::from([("Vertex".to_string(), NifValue::Vec3(value))]));
        weapon.blocks[shape].set_field("Num Vertices", NifValue::UInt(3));
        weapon.blocks[shape].set_field(
            "Vertex Data",
            NifValue::Array(vec![vertex([0.0; 3]), vertex([1.0, 0.0, 0.0]), vertex([2.0, 0.0, 0.0])]),
        );

        let mut kf = NifFile::new("fnv");
        let curve = float_track(&mut kf, &[(0.0, 0.0), (1.0, 1.0)]);
        let ignored = float_track(&mut kf, &[(0.0, 0.0), (1.0, 0.0)]);
        sequence_with_links(
            vec![
                track("##Band:0", "NiGeomMorpherController", "", "Base", ignored),
                track("##Band:0", "NiGeomMorpherController", "", "Stretch", curve),
            ],
            &mut kf,
        );

        let rigs = rig_weapon_morphs(&mut weapon, &source).unwrap();
        let receipt = attach_controller_sequence(&mut weapon, &kf, 0, "LegacyReload", 0.0, None, 1.0, false, false, None, &rigs).unwrap();
        assert_eq!(receipt.matched_tracks, vec!["##Band:0:NiGeomMorpherController"]);

        let skin = reference(weapon.blocks[shape].get_field("Skin")).unwrap();
        assert_eq!(weapon.blocks[skin].type_name, "BSSkin::Instance");
        let bones = array(weapon.blocks[skin].get_field("Bones"));
        assert_eq!(bones.len(), 2, "one static bone and one moving bone for the two distinct deltas");
        let indices: Vec<i64> = array(weapon.blocks[shape].get_field("Vertex Data"))
            .iter()
            .map(|vertex| match vertex {
                NifValue::Struct(fields) => array(fields.get("Bone Indices"))[0].as_i64(),
                _ => panic!(),
            })
            .collect();
        assert_eq!(indices, vec![0, 1, 1]);
        for id in bones {
            let bone = &weapon.blocks[reference(Some(id)).unwrap()];
            assert_eq!(bone.get_field("Translation"), Some(&NifValue::Vec3([1.0, 0.0, 0.0])));
            assert_eq!(bone.f64_field("Scale"), Some(2.0));
        }
        assert_eq!(weapon.blocks[shape].get_field("Translation"), Some(&NifValue::Vec3([0.0; 3])));

        let sequence = weapon.blocks.iter().find(|block| block.type_name == "NiControllerSequence").unwrap();
        let links = array(sequence.get_field("Controlled Blocks"));
        assert_eq!(links.len(), 1, "only the moving bone is keyed and the Base weight has no track");
        let NifValue::Struct(link) = &links[0] else { panic!() };
        assert_eq!(link.get("Node Name"), Some(&NifValue::String("##Band:0_Morph1".into())));
        assert_eq!(link.get("Controller Type"), Some(&NifValue::String("NiTransformController".into())));
        let interpolator = reference(link.get("Interpolator")).unwrap();
        let data = reference(weapon.blocks[interpolator].get_field("Data")).unwrap();
        let Some(NifValue::Struct(group)) = weapon.blocks[data].get_field("Translations") else { panic!() };
        let keys = array(group.get("Keys"));
        let NifValue::Struct(last) = &keys[1] else { panic!() };
        assert_eq!(last.get("Value"), Some(&NifValue::Vec3([5.0, 0.0, 0.0])), "rest 1 + delta 2 x scale 2 x weight 1");
        NifFile::from_bytes(&weapon.to_bytes().unwrap(), None).unwrap();
    }

    #[test]
    fn exact_named_parts_reject_case_fold_collisions_before_palette_mutation() {
        let mut weapon = NifFile::new("fo4");
        node(&mut weapon,"Magazine");
        node(&mut weapon,"magazine");
        let source = kf();
        let before = weapon.blocks.len();
        let error = attach_named_weapon_part_sequence(&mut weapon,&source,"Reload",1.,&HashSet::from(["Magazine".into(),"magazine".into()])).unwrap_err();
        assert!(error.to_string().contains("case-fold"));
        assert_eq!(weapon.blocks.len(),before);
    }

    #[test]
    fn matched_part_tracks_are_preserved_with_manager_and_visibility_binding() {
        let mut weapon = NifFile::new("fo4");
        let slide = node(&mut weapon, "##Slide");
        node(&mut weapon, "##Magazine");
        let receipt = attach_weapon_part_sequence(
            &mut weapon,
            &kf(),
            0,
            "LegacyFire",
            0.1,
            None,
            1.25,
            false,
        )
        .unwrap();
        assert_eq!(receipt.matched_tracks.len(), 2);
        assert_eq!(receipt.unmatched_part_tracks, vec!["##OtherGun"]);
        assert!(
            !weapon
                .blocks
                .iter()
                .any(|block| block.get_field("Name")
                    == Some(&NifValue::String("Bip01 R Hand".into())))
        );
        let multi = weapon
            .blocks
            .iter()
            .find(|block| block.type_name == "NiMultiTargetTransformController")
            .unwrap();
        assert_eq!(
            array(multi.get_field("Extra Targets")),
            &[NifValue::Ref(slide as i32)]
        );
        let sequence = weapon
            .blocks
            .iter()
            .find(|block| block.type_name == "NiControllerSequence")
            .unwrap();
        assert_eq!(sequence.f64_field("Start Time"), Some(0.1));
        assert_eq!(sequence.f64_field("Frequency"), Some(1.25));
        let bytes = weapon.to_bytes().unwrap();
        let reloaded = NifFile::from_bytes(&bytes, None).unwrap();
        assert!(
            reloaded
                .blocks
                .iter()
                .any(|block| block.type_name == "NiBlendBoolInterpolator")
        );
        assert_eq!(
            reloaded
                .blocks
                .iter()
                .filter(|block| block.type_name == "NiControllerSequence")
                .count(),
            1
        );
    }

    #[test]
    fn the_idle_sequence_comes_first_and_the_others_keep_their_order() {
        let mut weapon = NifFile::new("fo4");
        node(&mut weapon, "##Slide");
        let source = kf();
        for name in ["LegacyFire", "LegacyReload"] {
            attach_weapon_part_sequence(&mut weapon, &source, 0, name, 0.0, Some(0.5), 1.0, false).unwrap();
        }
        attach_empty_idle(&mut weapon).unwrap();
        put_idle_first(&mut weapon);
        let manager = weapon.blocks.iter().find(|block| block.type_name == "NiControllerManager").unwrap();
        let names: Vec<_> = array(manager.get_field("Controller Sequences"))
            .iter()
            .map(|sequence| weapon.blocks[reference(Some(sequence)).unwrap()].string_field("Name").unwrap())
            .collect();
        assert_eq!(names, ["LegacyIdle", "LegacyFire", "LegacyReload"]);
    }

    #[test]
    fn additional_actions_reuse_manager_palette_and_interpolator_targets() {
        let mut weapon = NifFile::new("fo4");
        node(&mut weapon, "##Slide");
        node(&mut weapon, "##Magazine");
        let source = kf();
        for name in ["LegacyFire", "LegacyReload"] {
            attach_weapon_part_sequence(&mut weapon, &source, 0, name, 0.0, Some(0.5), 1.0, false)
                .unwrap();
        }
        for kind in [
            "NiControllerManager",
            "NiMultiTargetTransformController",
            "NiDefaultAVObjectPalette",
            "NiVisController",
            "NiBlendBoolInterpolator",
        ] {
            assert_eq!(
                weapon
                    .blocks
                    .iter()
                    .filter(|block| block.type_name == kind)
                    .count(),
                1,
                "{kind}"
            );
        }
        let palette = weapon
            .blocks
            .iter()
            .find(|block| block.type_name == "NiDefaultAVObjectPalette")
            .unwrap();
        assert_eq!(array(palette.get_field("Objs")).len(), 2);
        assert!(
            attach_weapon_part_sequence(
                &mut weapon,
                &source,
                0,
                "Invalid",
                0.6,
                Some(0.5),
                1.0,
                false
            )
            .is_err()
        );
    }

    #[test]
    fn constant_part_interpolator_survives_without_data_and_broken_dependencies_fail() {
        let mut weapon = NifFile::new("fo4");
        node(&mut weapon, "##Slide");
        let mut source = kf();
        let sequence = source
            .blocks
            .iter()
            .find(|block| block.type_name == "NiControllerSequence")
            .unwrap();
        let link=array(sequence.get_field("Controlled Blocks")).iter().find(|link|matches!(link,NifValue::Struct(fields) if fields.get("Node Name")==Some(&NifValue::String("##Slide".into())))).unwrap();
        let NifValue::Struct(fields) = link else {
            panic!()
        };
        let interpolator = reference(fields.get("Interpolator")).unwrap();
        source.blocks[interpolator].set_field("Data", NifValue::Ref(-1));
        attach_weapon_part_sequence(&mut weapon, &source, 0, "Constant", 0.0, None, 1.0, false)
            .unwrap();
        let bytes = weapon.to_bytes().unwrap();
        let reloaded = NifFile::from_bytes(&bytes, None).unwrap();
        assert!(
            reloaded
                .blocks
                .iter()
                .any(|block| block.type_name == "NiTransformInterpolator"
                    && block.get_field("Data") == Some(&NifValue::Ref(-1)))
        );
        source.blocks[interpolator].set_field("Data", NifValue::Ref(100_000));
        assert!(
            attach_weapon_part_sequence(&mut weapon, &source, 0, "Broken", 0.0, None, 1.0, false)
                .unwrap_err()
                .to_string().contains("dependency is missing")
        );
    }
}

//! NIF controller-sequence plumbing for creature property sequences.

use conv_core::error::ConversionError;
use std::collections::{HashMap, HashSet};

use crate::NifBlockExt;
use indexmap::IndexMap;
use nif_core_native::model::{NifFile, NifValue};
use serde::Serialize;

#[derive(Debug, Clone, Serialize)]
pub struct WeaponPartSequenceReceipt {
    pub sequence_name: String,
    pub matched_tracks: Vec<String>,
    pub neutral_shader_tracks: Vec<String>,
    pub unmatched_part_tracks: Vec<String>,
    pub duplicate_target_names: Vec<String>,
    pub start_seconds: f64,
    pub end_seconds: f64,
    pub playback_speed: f64,
    pub looping: bool,
}

pub fn attach_creature_property_sequence(
    target: &mut NifFile,
    kf: &NifFile,
    sequence_index: usize,
    output_name: &str,
    start_seconds: f64,
    end_seconds: Option<f64>,
    playback_speed: f64,
    looping: bool,
) -> Result<WeaponPartSequenceReceipt, ConversionError> {
    attach_controller_sequence(target, kf, sequence_index, output_name, start_seconds, end_seconds, playback_speed, looping, true, None, &[])
}

pub fn instantiate_creature_property_sequence(
    target: &mut NifFile,
    source_name: &str,
    output_names: &[String],
) -> Result<(), ConversionError> {
    if output_names.is_empty() || output_names.iter().collect::<HashSet<_>>().len() != output_names.len() {
        return Err(ConversionError::InvalidData("creature property sequence instances must have unique nonempty names".into()));
    }
    let source = target.clone();
    let source_index = source.blocks.iter().position(|block| block.type_name == "NiControllerSequence" && block.string_field("Name").as_deref() == Some(source_name))
        .ok_or_else(|| ConversionError::InvalidData(format!("creature property sequence is absent: {source_name}")))?;
    if output_names.iter().any(|name| name.is_empty() || target.blocks.iter().enumerate().any(|(index, block)| index != source_index && block.type_name == "NiControllerSequence" && block.string_field("Name").as_deref() == Some(name))) {
        return Err(ConversionError::Conflict("creature property sequence instance name already exists".into()));
    }
    let sequence = &source.blocks[source_index];
    let manager = reference(sequence.get_field("Manager")).ok_or(ConversionError::InvalidData("creature property sequence has no manager".into()))?;
    target.blocks[source_index].set_field("Name", NifValue::String(output_names[0].clone()));
    let mut sequences = array(target.blocks[manager].get_field("Controller Sequences")).to_vec();
    for output_name in &output_names[1..] {
        let mut copied = HashMap::new();
        let mut links = array(sequence.get_field("Controlled Blocks")).to_vec();
        for link in &mut links {
            let NifValue::Struct(fields) = link else { return Err(ConversionError::InvalidData("invalid creature controlled block".into())) };
            let interpolator = reference(fields.get("Interpolator")).ok_or(ConversionError::InvalidData("creature controlled block has no interpolator".into()))?;
            let copied_interpolator = copy_interpolator(&source, target, interpolator, &mut copied)?;
            fields.insert("Interpolator".into(), NifValue::Ref(copied_interpolator as i32));
        }
        let output = target.add_block("NiControllerSequence", Some(sequence.fields.clone()));
        target.blocks[output].remainder = sequence.remainder.clone();
        target.blocks[output].set_field("Name", NifValue::String(output_name.clone()));
        set_array(target, output, "Num Controlled Blocks", "Controlled Blocks", links);
        sequences.push(NifValue::Ref(output as i32));
    }
    set_array(target, manager, "Num Controller Sequences", "Controller Sequences", sequences);
    Ok(())
}

pub fn attach_controller_sequence(
    weapon: &mut NifFile,
    kf: &NifFile,
    sequence_index: usize,
    output_name: &str,
    start_seconds: f64,
    end_seconds: Option<f64>,
    playback_speed: f64,
    looping: bool,
    creature_properties: bool,
    named_parts: Option<&HashSet<String>>,
    morphs: &[MorphRig],
) -> Result<WeaponPartSequenceReceipt, ConversionError> {
    let source = kf
        .blocks
        .iter()
        .filter(|block| block.type_name == "NiControllerSequence")
        .nth(sequence_index)
        .ok_or(ConversionError::Missing("weapon KF sequence index is missing".into()))?;
    let source_start = source.f64_field("Start Time").unwrap_or(0.0);
    let source_stop = source
        .f64_field("Stop Time")
        .ok_or(ConversionError::Missing("weapon KF is missing Stop Time".into()))?;
    let frequency = source.f64_field("Frequency").unwrap_or(1.0);
    let end_seconds = end_seconds.unwrap_or((source_stop - source_start) / frequency);
    if !frequency.is_finite()
        || frequency <= 0.0
        || !playback_speed.is_finite()
        || playback_speed <= 0.0
        || !start_seconds.is_finite()
        || !end_seconds.is_finite()
        || start_seconds < 0.0
        || end_seconds <= start_seconds
        || source_start + end_seconds * frequency > source_stop + 0.001
    {
        return Err(ConversionError::InvalidData("weapon part sequence has invalid timing".into()));
    }
    let mut receipt = WeaponPartSequenceReceipt {
        sequence_name: output_name.into(),
        matched_tracks: vec![],
        neutral_shader_tracks: vec![],
        unmatched_part_tracks: vec![],
        duplicate_target_names: vec![],
        start_seconds,
        end_seconds,
        playback_speed,
        looping,
    };
    let mut targets = HashMap::<String, Vec<usize>>::new();
    for (id, block) in weapon.blocks.iter().enumerate() {
        if let Some(NifValue::String(name)) = block.get_field("Name") {
            if named_parts.map_or(creature_properties || name.starts_with("##"), |names| names.contains(name)) && block.get_field("Translation").is_some() {
                targets
                    .entry(if creature_properties || named_parts.is_some() { name.clone() } else { name.to_ascii_lowercase() })
                    .or_default()
                    .push(id);
            }
        }
    }
    let mut selected = Vec::new();
    let mut morph_tracks = Vec::new();
    if let Some(names) = named_parts {
        for name in names {
            let count = weapon.blocks.iter().filter(|block| block.get_field("Translation").is_some() && matches!(block.get_field("Name"), Some(NifValue::String(candidate)) if candidate.eq_ignore_ascii_case(name))).count();
            if count != 1 {
                return Err(ConversionError::Missing(format!("named weapon part {name:?} has missing or case-fold-colliding model targets")));
            }
        }
    }
    let mut source_identities = HashSet::new();
    for link in array(source.get_field("Controlled Blocks")) {
        let NifValue::Struct(fields) = link else {
            continue;
        };
        let Some(NifValue::String(name)) = fields.get("Node Name") else {
            continue;
        };
        // Bone transforms ride the clip; an animated NiFloatExtraData on a bone (FNV deathclaw Bip01 Head) has no FO4 reader.
        if creature_properties && matches!(fields.get("Controller Type"), Some(NifValue::String(kind)) if matches!(kind.as_str(), "NiTransformController" | "NiFloatExtraDataController")) {
            continue;
        }
        if named_parts.is_some_and(|names| !names.contains(name)) || (named_parts.is_none() && !creature_properties && !name.starts_with("##")) {
            continue;
        }
        if named_parts.is_some() && !matches!(fields.get("Controller Type"), Some(NifValue::String(kind)) if matches!(kind.as_str(), "NiTransformController" | "NiVisController")) {
            return Err(ConversionError::InvalidData(format!("named weapon part {name} requires a transform or visibility controller")));
        }
        let target_name = if creature_properties || named_parts.is_some() { name.clone() } else { name.to_ascii_lowercase() };
        let Some(ids) = targets.get(&target_name) else {
            receipt.unmatched_part_tracks.push(name.clone());
            continue;
        };
        if (creature_properties || named_parts.is_some()) && ids.len() != 1 {
            let kind = if creature_properties { "creature property sequence" } else { "named weapon part sequence" };
            return Err(ConversionError::InvalidData(format!("{kind} target {name:?} is ambiguous: {ids:?}")));
        }
        if creature_properties {
            let identity = ["Node Name", "Property Type", "Controller Type", "Controller ID", "Interpolator ID"].map(|field| match fields.get(field) {
                Some(NifValue::String(value)) => value.clone(),
                _ => String::new(),
            });
            if !source_identities.insert(identity.clone()) {
                return Err(ConversionError::Conflict(format!("duplicate creature property controller identity: {identity:?}")));
            }
        }
        let controller = match fields.get("Controller Type") {
            Some(NifValue::String(kind))
                if matches!(
                    kind.as_str(),
                    "NiTransformController"
                        | "NiVisController"
                        | "NiMaterialColorController"
                        | "BSMaterialEmittanceMultController"
                        | "NiTextureTransformController"
                        | "NiAlphaController"
                        | "BSRefractionFirePeriodController"
                        | "BSRefractionStrengthController"
                ) =>
            {
                kind.as_str()
            }
            Some(NifValue::String(kind)) if !creature_properties && kind == "NiPSysEmitterCtlr" => kind.as_str(),
            Some(NifValue::String(kind)) if !creature_properties && kind == "NiGeomMorpherController" => {
                let identifier = match fields.get("Interpolator ID") {
                    Some(NifValue::String(value)) => value.as_str(),
                    _ => "",
                };
                let rig = morphs.iter().find(|rig| rig.shape == *name && (rig.base == identifier || rig.target == identifier)).ok_or_else(|| {
                    ConversionError::Unsupported(format!("no rigged morph target for weapon part {name}:{identifier}"))
                })?;
                if rig.target == identifier {
                    let mut curve = float_curve(kf, reference(fields.get("Interpolator")).ok_or_else(|| ConversionError::InvalidData(format!("weapon part {name} has no interpolator")))?)?;
                    if let [(time, weight)] = curve[..] {
                        curve.push((source_stop.max(time), weight));
                    }
                    morph_tracks.push((fields.clone(), name.clone(), rig, curve));
                }
                continue;
            }
            value => {
                return Err(ConversionError::Unsupported(format!(
                    "unsupported weapon part controller {name}: {value:?}"
                )));
            }
        };
        let target = *ids
            .iter()
            .max_by_key(|id| array(weapon.blocks[**id].get_field("Children")).len())
            .unwrap();
        // A property track bound to a node without that property is a no-op in the source engine (FO3's third-person
        // pistol KFs drive ##Gun, the node, where FNV's drive the ##Gun:0 shape).
        if !creature_properties
            && named_parts.is_none()
            && !matches!(controller, "NiTransformController" | "NiVisController" | "NiPSysEmitterCtlr")
            && weapon.blocks[target].get_field("Shader Property").is_none()
        {
            receipt.unmatched_part_tracks.push(name.clone());
            continue;
        }
        // The source engine drives only a controller its target already has. Weapons share KFs and part names, so the plasma
        // caster's body would take the Gatling Laser's glow, which FO4 draws flat white on a shape without a glow map.
        if !creature_properties
            && controller == "NiMaterialColorController"
            && let Some(shader) = reference(weapon.blocks[target].get_field("Shader Property"))
        {
            let (kind, variable_field, variable, _) = shader_controller_binding(fields, &weapon.blocks[shader].type_name)?;
            if find_shader_controller(weapon, shader, kind, variable_field, variable).is_none() {
                receipt.unmatched_part_tracks.push(name.clone());
                continue;
            }
        }
        if ids.len() > 1 && !receipt.duplicate_target_names.contains(name) {
            // FNV 9mm has an empty magazine attachment and its visible mesh sharing ##nmClip.
            receipt.duplicate_target_names.push(name.clone());
        }
        let source_interpolator = reference(fields.get("Interpolator"))
            .ok_or_else(|| ConversionError::InvalidData(format!("weapon part {name} has no interpolator")))?;
        let identity_rotation = controller == "NiTextureTransformController"
            && fields.get("Controller ID") == Some(&NifValue::String("0-0-TT_ROTATE".into()));
        if identity_rotation || controller == "BSRefractionFirePeriodController" {
            let shader =
                reference(weapon.blocks[target].get_field("Shader Property")).ok_or_else(|| {
                    ConversionError::InvalidData(format!("weapon neutral shader track {name} has no converted shader"))
                })?;
            let strength_curves: Vec<_> = array(source.get_field("Controlled Blocks"))
                .iter()
                .filter_map(|link| match link {
                    NifValue::Struct(link)
                        if link.get("Node Name") == Some(&NifValue::String(name.clone()))
                            && link.get("Controller Type")
                                == Some(&NifValue::String(
                                    "BSRefractionStrengthController".into(),
                                )) =>
                    {
                        Some(reference(link.get("Interpolator")))
                    }
                    _ => None,
                })
                .collect();
            let zero_strength = !strength_curves.is_empty()
                && strength_curves
                    .iter()
                    .all(|id| id.is_some_and(|id| zero_float_curve(kf, id)));
            let baseline_neutral = if identity_rotation {
                matches!(
                    weapon.blocks[shader].type_name.as_str(),
                    "BSLightingShaderProperty" | "BSEffectShaderProperty"
                )
            } else {
                zero_strength && weapon.blocks[shader].f64_field("Refraction Strength") == Some(0.0)
            };
            if !baseline_neutral || !zero_float_curve(kf, source_interpolator) {
                return Err(ConversionError::InvalidData(format!(
                    "weapon shader track {name}:{controller} has no proven neutral FO4 lowering"
                )));
            }
            receipt
                .neutral_shader_tracks
                .push(format!("{name}:{controller}:verified_zero_curve"));
            continue;
        }
        selected.push((
            fields.clone(),
            name.clone(),
            controller.to_string(),
            target,
            source_interpolator,
        ));
    }
    if selected.is_empty() && morph_tracks.is_empty() {
        return Ok(receipt);
    }
    if (creature_properties || named_parts.is_some()) && weapon.blocks.iter().any(|block| block.type_name == "NiControllerSequence" && block.string_field("Name").as_deref() == Some(output_name)) {
        let kind = if creature_properties { "creature property" } else { "named weapon part" };
        return Err(ConversionError::Conflict(format!("duplicate {kind} sequence name: {output_name}")));
    }
    let (manager, multi, palette) = ensure_controller_manager(weapon)?;
    let mut copied = HashMap::new();
    let mut links = Vec::new();
    let mut extra_targets = array(weapon.blocks[multi].get_field("Extra Targets")).to_vec();
    let mut objects = array(weapon.blocks[palette].get_field("Objs")).to_vec();
    for (mut fields, name, controller, target, interpolator) in selected {
        let interpolator = copy_interpolator(kf, weapon, interpolator, &mut copied)?;
        let controller_id = if controller == "NiTransformController" {
            if !extra_targets
                .iter()
                .any(|value| reference(Some(value)) == Some(target))
            {
                extra_targets.push(NifValue::Ref(target as i32));
            }
            multi
        } else if controller == "NiVisController" {
            ensure_visibility_controller(weapon, target)
        } else if controller == "NiPSysEmitterCtlr" {
            let modifier = match fields.get("Controller ID") {
                Some(NifValue::String(value)) => value.clone(),
                _ => String::new(),
            };
            ensure_emitter_controller(weapon, target, &modifier)?
        } else {
            let shader =
                reference(weapon.blocks[target].get_field("Shader Property")).ok_or_else(|| {
                    ConversionError::InvalidData(format!("weapon shader track {name} has no converted shader property"))
                })?;
            let (kind, variable_field, variable, blend) =
                shader_controller_binding(&fields, &weapon.blocks[shader].type_name)?;
            fields.insert(
                "Property Type".into(),
                NifValue::String(weapon.blocks[shader].type_name.clone()),
            );
            fields.insert("Controller Type".into(), NifValue::String(kind.into()));
            fields.insert(
                "Controller ID".into(),
                NifValue::String(variable.to_string()),
            );
            ensure_shader_controller(weapon, shader, kind, variable_field, variable, blend)
        };
        if controller != "NiTransformController" {
            let begin = weapon.blocks[controller_id]
                .f64_field("Start Time")
                .unwrap_or(source_start);
            let end = weapon.blocks[controller_id]
                .f64_field("Stop Time")
                .unwrap_or(source_stop);
            weapon.blocks[controller_id]
                .set_field("Start Time", NifValue::Float(begin.min(source_start)));
            weapon.blocks[controller_id]
                .set_field("Stop Time", NifValue::Float(end.max(source_stop)));
        }
        fields.insert("Interpolator".into(), NifValue::Ref(interpolator as i32));
        fields.insert("Controller".into(), NifValue::Ref(controller_id as i32));
        links.push(NifValue::Struct(fields));
        if !objects.iter().any(|value| matches!(value, NifValue::Struct(fields) if matches!(fields.get("Name"),Some(NifValue::String(existing)) if existing.eq_ignore_ascii_case(&name)))) {
            objects.push(NifValue::Struct(IndexMap::from([
                ("Name".into(), NifValue::String(name.clone())),
                ("AV Object".into(), NifValue::Ref(target as i32)),
            ])));
        }
        receipt.matched_tracks.push(format!("{name}:{controller}"));
    }
    for (fields, name, rig, curve) in morph_tracks {
        for bone in rig.bones.iter().filter(|bone| bone.delta != [0.0; 3]) {
            let interpolator = morph_bone_interpolator(weapon, rig.rest, bone.delta, &curve);
            let mut link = fields.clone();
            link.insert("Interpolator".into(), NifValue::Ref(interpolator as i32));
            link.insert("Controller".into(), NifValue::Ref(multi as i32));
            link.insert("Node Name".into(), NifValue::String(bone.name.clone()));
            link.insert("Controller Type".into(), NifValue::String("NiTransformController".into()));
            link.insert("Interpolator ID".into(), NifValue::Null);
            links.push(NifValue::Struct(link));
            if !extra_targets.iter().any(|value| reference(Some(value)) == Some(bone.node)) {
                extra_targets.push(NifValue::Ref(bone.node as i32));
            }
            if !objects.iter().any(|value| matches!(value, NifValue::Struct(fields) if matches!(fields.get("Name"),Some(NifValue::String(existing)) if existing.eq_ignore_ascii_case(&bone.name)))) {
                objects.push(NifValue::Struct(IndexMap::from([
                    ("Name".into(), NifValue::String(bone.name.clone())),
                    ("AV Object".into(), NifValue::Ref(bone.node as i32)),
                ])));
            }
        }
        receipt.matched_tracks.push(format!("{name}:NiGeomMorpherController"));
    }
    // The engine replaces the root on load, so neither list may point at it.
    for target in &mut extra_targets {
        if reference(Some(target)) == Some(0) {
            *target = NifValue::Ref(-1);
        }
    }
    objects.retain(|value| !matches!(value, NifValue::Struct(fields) if reference(fields.get("AV Object")) == Some(0)));
    set_array(
        weapon,
        multi,
        "Num Extra Targets",
        "Extra Targets",
        extra_targets,
    );
    set_array(weapon, palette, "Num Objs", "Objs", objects);
    let start = source_start + start_seconds * frequency;
    let stop = (source_start + end_seconds * frequency).min(source_stop);
    let text = weapon.add_block("NiTextKeyExtraData", None);
    set_array(
        weapon,
        text,
        "Num Text Keys",
        "Text Keys",
        [(start, "start"), (stop, "end")]
            .into_iter()
            .filter(|_| !creature_properties)
            .map(|(time, value)| {
                NifValue::Struct(IndexMap::from([
                    ("Time".into(), NifValue::Float(time)),
                    ("Value".into(), NifValue::String(value.into())),
                ]))
            })
            .collect(),
    );
    let sequence = weapon.add_block("NiControllerSequence", None);
    for (field, value) in [
        ("Name", NifValue::String(output_name.into())),
        ("Array Grow By", NifValue::UInt(1)),
        ("Weight", NifValue::Float(1.0)),
        ("Text Keys", NifValue::Ref(text as i32)),
        ("Cycle Type", NifValue::UInt(if looping { 0 } else { 2 })),
        ("Frequency", NifValue::Float(frequency * playback_speed)),
        ("Start Time", NifValue::Float(start)),
        ("Stop Time", NifValue::Float(stop)),
        ("Manager", NifValue::Ref(manager as i32)),
        ("Accum Root Name", NifValue::String(if creature_properties || named_parts.is_some() { "" } else { "Weapon" }.into())),
    ] {
        weapon.blocks[sequence].set_field(field, value);
    }
    set_array(
        weapon,
        sequence,
        "Num Controlled Blocks",
        "Controlled Blocks",
        links,
    );
    let mut sequences = array(weapon.blocks[manager].get_field("Controller Sequences")).to_vec();
    sequences.push(NifValue::Ref(sequence as i32));
    set_array(
        weapon,
        manager,
        "Num Controller Sequences",
        "Controller Sequences",
        sequences,
    );
    Ok(receipt)
}

pub fn shader_controller_binding(
    fields: &IndexMap<String, NifValue>,
    shader_type: &str,
) -> Result<(&'static str, &'static str, u64, &'static str), ConversionError> {
    let lighting = match shader_type {
        "BSLightingShaderProperty" => true,
        "BSEffectShaderProperty" => false,
        _ => return Err(ConversionError::Unsupported(format!("unsupported converted weapon shader {shader_type}"))),
    };
    let string = |name| match fields.get(name) {
        Some(NifValue::String(value)) => value.as_str(),
        _ => "",
    };
    let controller = string("Controller Type");
    let identifier = string("Controller ID");
    if controller == "NiMaterialColorController" {
        let variable = match identifier {
            "SELF_ILLUM" => u64::from(lighting),
            "SPEC" if lighting => 0,
            _ => {
                return Err(ConversionError::Unsupported(format!(
                    "unsupported source weapon material color {identifier}"
                )));
            }
        };
        return Ok((
            if lighting {
                "BSLightingShaderPropertyColorController"
            } else {
                "BSEffectShaderPropertyColorController"
            },
            "Controlled Color",
            variable,
            "NiBlendPoint3Interpolator",
        ));
    }
    let variable = match controller {
        "BSMaterialEmittanceMultController" => {
            if lighting {
                11
            } else {
                0
            }
        }
        "NiAlphaController" => {
            if lighting {
                12
            } else {
                5
            }
        }
        "BSRefractionStrengthController" if lighting => 0,
        "NiTextureTransformController" => match identifier {
            "0-0-TT_TRANSLATE_U" => {
                if lighting {
                    20
                } else {
                    6
                }
            }
            "0-0-TT_TRANSLATE_V" => {
                if lighting {
                    22
                } else {
                    8
                }
            }
            "0-0-TT_SCALE_U" => {
                if lighting {
                    21
                } else {
                    7
                }
            }
            "0-0-TT_SCALE_V" => {
                if lighting {
                    23
                } else {
                    9
                }
            }
            _ => {
                return Err(ConversionError::Unsupported(format!(
                    "unsupported source weapon texture transform {identifier}"
                )));
            }
        },
        _ => {
            return Err(ConversionError::Unsupported(format!(
                "unsupported source weapon shader controller {controller}"
            )));
        }
    };
    Ok((
        if lighting {
            "BSLightingShaderPropertyFloatController"
        } else {
            "BSEffectShaderPropertyFloatController"
        },
        "Controlled Variable",
        variable,
        "NiBlendFloatInterpolator",
    ))
}

pub fn zero_float_curve(source: &NifFile, interpolator: usize) -> bool {
    let Some(interpolator) = source
        .blocks
        .get(interpolator)
        .filter(|block| block.type_name == "NiFloatInterpolator")
    else {
        return false;
    };
    let data = match interpolator.get_field("Data") {
        Some(NifValue::Ref(data)) if *data >= 0 => *data as usize,
        None | Some(NifValue::Ref(-1)) => return interpolator.f64_field("Value") == Some(0.0),
        _ => return false,
    };
    let Some(data) = source
        .blocks
        .get(data)
        .filter(|block| block.type_name == "NiFloatData")
    else {
        return false;
    };
    let Some(NifValue::Struct(group)) = data.get_field("Data") else {
        return false;
    };
    let interpolation = match group.get("Interpolation") {
        Some(NifValue::UInt(value)) if matches!(*value, 1 | 2 | 5) => *value,
        _ => return false,
    };
    let keys = array(group.get("Keys"));
    if keys.is_empty() || group.get("Num Keys") != Some(&NifValue::UInt(keys.len() as u64)) {
        return false;
    }
    let times: Vec<_> = keys
        .iter()
        .filter_map(|key| match key {
            NifValue::Struct(key) => match key.get("Time") {
                Some(NifValue::Float(time)) => Some(*time),
                _ => None,
            },
            _ => None,
        })
        .collect();
    if times.len() != keys.len() || !times.windows(2).all(|pair| pair[0] < pair[1]) {
        return false;
    }
    keys.iter().all(|key| {
        matches!(key, NifValue::Struct(key)
        if matches!(key.get("Time"), Some(NifValue::Float(time)) if time.is_finite())
        && key.get("Value") == Some(&NifValue::Float(0.0))
        && (interpolation != 2 || ["Forward", "Backward"].iter()
            .all(|name| key.get(*name) == Some(&NifValue::Float(0.0)))))
    })
}

fn find_shader_controller(weapon: &NifFile, shader: usize, kind: &str, variable_field: &str, variable: u64) -> Option<usize> {
    controller_chain(weapon, reference(weapon.blocks[shader].get_field("Controller"))).into_iter().find(|id| {
        weapon.blocks[*id].type_name == kind
            && weapon.blocks[*id].get_field(variable_field) == Some(&NifValue::UInt(variable))
    })
}

pub fn ensure_shader_controller(
    weapon: &mut NifFile,
    target: usize,
    kind: &str,
    variable_field: &str,
    variable: u64,
    blend_kind: &str,
) -> usize {
    let controller = find_shader_controller(weapon, target, kind, variable_field, variable).unwrap_or_else(|| {
        let previous = weapon.blocks[target]
            .get_field("Controller")
            .cloned()
            .unwrap_or(NifValue::Ref(-1));
        let id = weapon.add_block(kind, None);
        for (field, value) in [
            ("Next Controller", previous),
            ("Target", NifValue::Ref(target as i32)),
            ("Flags", NifValue::UInt(108)),
            ("Frequency", NifValue::Float(1.0)),
            (variable_field, NifValue::UInt(variable)),
        ] {
            weapon.blocks[id].set_field(field, value);
        }
        weapon.blocks[target].set_field("Controller", NifValue::Ref(id as i32));
        id
    });
    let flags = match weapon.blocks[controller].get_field("Flags") {
        Some(NifValue::UInt(flags)) => *flags,
        _ => 76,
    };
    weapon.blocks[controller].set_field("Flags", NifValue::UInt(flags | 0x20));
    if reference(weapon.blocks[controller].get_field("Interpolator"))
        .is_none_or(|id| weapon.blocks[id].type_name != blend_kind)
    {
        let blend = weapon.add_block(blend_kind, None);
        weapon.blocks[blend].set_field("Flags", NifValue::UInt(1));
        weapon.blocks[blend].set_field("Array Size", NifValue::UInt(2));
        weapon.blocks[controller].set_field("Interpolator", NifValue::Ref(blend as i32));
    }
    controller
}

pub fn ensure_controller_manager(weapon: &mut NifFile) -> Result<(usize, usize, usize), ConversionError> {
    let root = weapon
        .header
        .footer_roots
        .first()
        .copied()
        .filter(|id| *id >= 0)
        .ok_or(ConversionError::InvalidData("weapon NIF has no root".into()))? as usize;
    let manager = controller_chain(
        weapon,
        reference(weapon.blocks[root].get_field("Controller")),
    )
    .into_iter()
    .find(|id| weapon.blocks[*id].type_name == "NiControllerManager");
    let manager = manager.unwrap_or_else(|| {
        let previous = weapon.blocks[root]
            .get_field("Controller")
            .cloned()
            .unwrap_or(NifValue::Ref(-1));
        let manager = weapon.add_block("NiControllerManager", None);
        weapon.blocks[manager].set_field("Next Controller", previous);
        weapon.blocks[manager].set_field("Target", NifValue::Ref(root as i32));
        weapon.blocks[manager].set_field("Flags", NifValue::UInt(76));
        weapon.blocks[manager].set_field("Frequency", NifValue::Float(1.0));
        weapon.blocks[manager].set_field("Start Time", NifValue::Float(f32::MAX as f64));
        weapon.blocks[manager].set_field("Stop Time", NifValue::Float(-(f32::MAX as f64)));
        weapon.blocks[root].set_field("Controller", NifValue::Ref(manager as i32));
        manager
    });
    let multi = controller_chain(
        weapon,
        reference(weapon.blocks[manager].get_field("Next Controller")),
    )
    .into_iter()
    .find(|id| weapon.blocks[*id].type_name == "NiMultiTargetTransformController");
    let multi = multi.unwrap_or_else(|| {
        let previous = weapon.blocks[manager]
            .get_field("Next Controller")
            .cloned()
            .unwrap_or(NifValue::Ref(-1));
        let multi = weapon.add_block("NiMultiTargetTransformController", None);
        weapon.blocks[multi].set_field("Next Controller", previous);
        weapon.blocks[multi].set_field("Target", NifValue::Ref(root as i32));
        weapon.blocks[multi].set_field("Flags", NifValue::UInt(108));
        weapon.blocks[multi].set_field("Frequency", NifValue::Float(1.0));
        weapon.blocks[multi].set_field("Start Time", NifValue::Float(f32::MAX as f64));
        weapon.blocks[multi].set_field("Stop Time", NifValue::Float(-(f32::MAX as f64)));
        weapon.blocks[manager].set_field("Next Controller", NifValue::Ref(multi as i32));
        multi
    });
    let palette =
        reference(weapon.blocks[manager].get_field("Object Palette")).unwrap_or_else(|| {
            let palette = weapon.add_block("NiDefaultAVObjectPalette", None);
            weapon.blocks[palette].set_field("Scene", NifValue::Ref(root as i32));
            weapon.blocks[manager].set_field("Object Palette", NifValue::Ref(palette as i32));
            palette
        });
    Ok((manager, multi, palette))
}

pub fn ensure_visibility_controller(weapon: &mut NifFile, target: usize) -> usize {
    let existing = controller_chain(
        weapon,
        reference(weapon.blocks[target].get_field("Controller")),
    )
    .into_iter()
    .find(|id| weapon.blocks[*id].type_name == "NiVisController");
    let controller = existing.unwrap_or_else(|| {
        let previous = weapon.blocks[target]
            .get_field("Controller")
            .cloned()
            .unwrap_or(NifValue::Ref(-1));
        let id = weapon.add_block("NiVisController", None);
        weapon.blocks[id].set_field("Next Controller", previous);
        weapon.blocks[id].set_field("Target", NifValue::Ref(target as i32));
        weapon.blocks[id].set_field("Flags", NifValue::UInt(108));
        weapon.blocks[id].set_field("Frequency", NifValue::Float(1.0));
        weapon.blocks[target].set_field("Controller", NifValue::Ref(id as i32));
        id
    });
    let flags = match weapon.blocks[controller].get_field("Flags") {
        Some(NifValue::UInt(flags)) => *flags,
        _ => 76,
    };
    weapon.blocks[controller].set_field("Flags", NifValue::UInt(flags | 0x20));
    if reference(weapon.blocks[controller].get_field("Interpolator"))
        .is_none_or(|id| weapon.blocks[id].type_name != "NiBlendBoolInterpolator")
    {
        let blend = weapon.add_block("NiBlendBoolInterpolator", None);
        weapon.blocks[blend].set_field("Flags", NifValue::UInt(1));
        weapon.blocks[blend].set_field("Array Size", NifValue::UInt(2));
        weapon.blocks[controller].set_field("Interpolator", NifValue::Ref(blend as i32));
    }
    controller
}

/// A vanilla FO4 emitter (weapons/gammagun/gammagun.nif) is manager controlled with blend
/// interpolators, flags 108 and phase 0; the sequence's own BirthRate and EmitterActive tracks
/// drive them through the blend.
fn ensure_emitter_controller(weapon: &mut NifFile, target: usize, modifier: &str) -> Result<usize, ConversionError> {
    let controller = controller_chain(weapon, reference(weapon.blocks[target].get_field("Controller")))
        .into_iter()
        .find(|id| weapon.blocks[*id].type_name == "NiPSysEmitterCtlr" && weapon.blocks[*id].string_field("Modifier Name").as_deref() == Some(modifier))
        .ok_or_else(|| ConversionError::Missing(format!("converted weapon particle system has no emitter controller for {modifier:?}")))?;
    weapon.blocks[controller].set_field("Flags", NifValue::UInt(108));
    weapon.blocks[controller].set_field("Phase", NifValue::Float(0.0));
    for (field, kind) in [("Interpolator", "NiBlendFloatInterpolator"), ("Visibility Interpolator", "NiBlendBoolInterpolator")] {
        if reference(weapon.blocks[controller].get_field(field)).is_none_or(|id| weapon.blocks[id].type_name != kind) {
            let blend = weapon.add_block(kind, None);
            weapon.blocks[blend].set_field("Flags", NifValue::UInt(1));
            weapon.blocks[blend].set_field("Array Size", NifValue::UInt(2));
            weapon.blocks[controller].set_field(field, NifValue::Ref(blend as i32));
        }
    }
    Ok(controller)
}

fn float_curve(kf: &NifFile, interpolator: usize) -> Result<Vec<(f64, f64)>, ConversionError> {
    let block = kf.blocks.get(interpolator).ok_or(ConversionError::Missing("weapon KF morph interpolator is missing".into()))?;
    let channel = match block.type_name.as_str() {
        "NiBSplineCompFloatInterpolator" => crate::read_compact_spline_float_channel(kf, block, "", "", "", ""),
        "NiFloatInterpolator" => crate::read_float_channel(kf, block, "", "", "", ""),
        kind => return Err(ConversionError::Unsupported(format!("unsupported weapon morph weight interpolator {kind}"))),
    }
    .map_err(ConversionError::external)?;
    Ok(channel.keyframes.iter().map(|key| (key.time, key.value[0])).collect())
}

/// Translation keys only: the unset rotation and scale sentinels leave the bone's own in place.
/// shortcut: the source's quadratic weight keys become linear, invisible on these short curves.
fn morph_bone_interpolator(weapon: &mut NifFile, rest: [f32; 3], delta: [f32; 3], curve: &[(f64, f64)]) -> usize {
    let keys = curve
        .iter()
        .map(|(time, weight)| {
            NifValue::Struct(IndexMap::from([
                ("Time".into(), NifValue::Float(*time)),
                ("Value".into(), NifValue::Vec3(std::array::from_fn(|axis| rest[axis] + delta[axis] * *weight as f32))),
            ]))
        })
        .collect::<Vec<_>>();
    let data = weapon.add_block("NiTransformData", None);
    weapon.blocks[data].set_field(
        "Translations",
        NifValue::Struct(IndexMap::from([
            ("Num Keys".into(), NifValue::UInt(keys.len() as u64)),
            ("Interpolation".into(), NifValue::UInt(1)),
            ("Keys".into(), NifValue::Array(keys)),
        ])),
    );
    let interpolator = weapon.add_block("NiTransformInterpolator", None);
    weapon.blocks[interpolator].set_field(
        "Transform",
        NifValue::Struct(IndexMap::from([
            ("Translation".into(), NifValue::Vec3(rest)),
            ("Rotation".into(), NifValue::Quaternion([f32::MIN; 4])),
            ("Scale".into(), NifValue::Float(f32::MIN as f64)),
        ])),
    );
    weapon.blocks[interpolator].set_field("Data", NifValue::Ref(data as i32));
    interpolator
}

pub struct MorphRig {
    shape: String,
    base: String,
    target: String,
    rest: [f32; 3],
    bones: Vec<MorphBone>,
}

struct MorphBone {
    name: String,
    node: usize,
    delta: [f32; 3],
}

const MAX_FO4_SKIN_BONES: usize = 80;

fn morph_vector(value: &NifValue) -> Option<[f32; 3]> {
    match value {
        NifValue::Vec3(value) => Some(*value),
        NifValue::Struct(fields) => {
            let component = |name| match fields.get(name) {
                Some(NifValue::Float(value)) => Some(*value as f32),
                _ => None,
            };
            Some([component("x")?, component("y")?, component("z")?])
        }
        _ => None,
    }
}

/// Fallout4.exe has no NiGeomMorpherController (BSUtilities::HasMorpherController is `return 0`) and no vanilla NIF
/// carries one. So each `##` morph becomes a skinned shape on bones the existing NiMultiTargetTransformController can
/// drive (the setup of weapons/ripper/blade1.nif), one bone per distinct vertex delta. Moving a bone by weight x delta
/// is exactly the source's relative morph and leaves normals unchanged, as the source's UPDATE_NORMALS_DISABLED does.
pub fn rig_weapon_morphs(weapon: &mut NifFile, source: &NifFile) -> Result<Vec<MorphRig>, ConversionError> {
    use nif_core_native::operations::skinning::{add_bone_node, make_shape_skinned, set_vertex_weights};
    let mut rigs = Vec::new();
    for morpher in source.blocks.iter().filter(|block| block.type_name == "NiGeomMorpherController") {
        let name_of = |id| source.blocks.get(id).and_then(|block: &nif_core_native::model::NifBlock| block.string_field("Name"));
        let Some(shape_name) = reference(morpher.get_field("Target")).and_then(name_of).filter(|name| name.starts_with("##")) else {
            continue;
        };
        let invalid = |what: &str| ConversionError::InvalidData(format!("weapon morph {shape_name}: {what}"));
        let data = reference(morpher.get_field("Data")).and_then(|id| source.blocks.get(id)).ok_or_else(|| invalid("no NiMorphData"))?;
        if data.get_field("Relative Targets") != Some(&NifValue::UInt(1)) {
            return Err(ConversionError::Unsupported(format!("weapon morph {shape_name}: only relative targets can be rigged")));
        }
        let frames = array(data.get_field("Morphs"))
            .iter()
            .map(|morph| {
                let NifValue::Struct(fields) = morph else { return Err(invalid("malformed morph")) };
                let frame = match fields.get("Frame Name") {
                    Some(NifValue::String(frame)) => frame.clone(),
                    _ => return Err(invalid("morph has no frame name")),
                };
                let vectors = array(fields.get("Vectors")).iter().map(morph_vector).collect::<Option<Vec<_>>>().ok_or_else(|| invalid("malformed morph vectors"))?;
                Ok((frame, vectors))
            })
            .collect::<Result<Vec<_>, _>>()?;
        let (base, targets) = frames.split_first().ok_or_else(|| invalid("no morph frames"))?;
        let moving: Vec<_> = targets.iter().filter(|(_, vectors)| vectors.iter().any(|vector| vector.iter().any(|component| component.abs() > 1e-5))).collect();
        let [(target, deltas)] = moving.as_slice() else {
            return Err(ConversionError::Unsupported(format!("weapon morph {shape_name}: {} moving targets, only one can be rigged", moving.len())));
        };
        let shape = weapon.blocks.iter().position(|block| block.type_name == "BSTriShape" && block.string_field("Name").as_deref() == Some(shape_name.as_str())).ok_or_else(|| invalid("no converted shape"))?;
        let positions = array(weapon.blocks[shape].get_field("Vertex Data"))
            .iter()
            .map(|vertex| match vertex {
                NifValue::Struct(fields) => fields.get("Vertex").and_then(morph_vector),
                _ => None,
            })
            .collect::<Option<Vec<_>>>()
            .ok_or_else(|| invalid("malformed converted vertices"))?;
        if positions.len() != base.1.len() || deltas.len() != positions.len() || positions.iter().zip(&base.1).any(|(a, b)| (0..3).any(|axis| (a[axis] - b[axis]).abs() > 0.05)) {
            return Err(ConversionError::Conflict(format!("weapon morph {shape_name}: converted vertices do not match the source morph base")));
        }
        let mut clusters: Vec<([f32; 3], Vec<usize>)> = Vec::new();
        let mut cluster_of = HashMap::new();
        for (vertex, delta) in deltas.iter().enumerate() {
            let cluster = *cluster_of.entry(delta.map(|component| (component * 1000.0).round() as i64)).or_insert_with(|| {
                clusters.push((*delta, Vec::new()));
                clusters.len() - 1
            });
            clusters[cluster].1.push(vertex);
        }
        if clusters.len() > MAX_FO4_SKIN_BONES {
            return Err(ConversionError::Unsupported(format!("weapon morph {shape_name}: {} distinct vertex deltas exceed the FO4 bone limit", clusters.len())));
        }
        let parent = weapon.blocks.iter().position(|block| array(block.get_field("Children")).iter().any(|child| reference(Some(child)) == Some(shape))).ok_or_else(|| invalid("converted shape has no parent"))?;
        let root = weapon.header.footer_roots.first().and_then(|id| usize::try_from(*id).ok()).ok_or_else(|| invalid("weapon NIF has no root"))?;
        let rotation = crate::skeleton::extract_rotation(&weapon.blocks[shape]);
        let scale = weapon.blocks[shape].f64_field("Scale").unwrap_or(1.0) as f32;
        let rest = crate::skeleton::extract_translation(&weapon.blocks[shape]);
        let mut bones = Vec::with_capacity(clusters.len());
        for (index, (delta, _)) in clusters.iter().enumerate() {
            let name = format!("{shape_name}_Morph{index}");
            let node = add_bone_node(weapon, &name, [0.0; 3], None, 1.0, parent).map_err(ConversionError::InvalidData)?;
            for field in ["Translation", "Rotation", "Scale"] {
                if let Some(value) = weapon.blocks[shape].get_field(field).cloned() {
                    weapon.blocks[node].set_field(field, value);
                }
            }
            let delta = havok_native::animation::pose::quat_rotate(&rotation, &delta.map(|component| component * scale));
            bones.push(MorphBone { name, node, delta });
        }
        // The shader's Skinned flag must not leak to any static shape sharing the block.
        if let Some(shader) = reference(weapon.blocks[shape].get_field("Shader Property")) {
            if weapon.blocks.iter().enumerate().any(|(id, block)| id != shape && reference(block.get_field("Shader Property")) == Some(shader)) {
                let copy = weapon.add_block(weapon.blocks[shader].type_name.clone(), Some(weapon.blocks[shader].fields.clone()));
                weapon.blocks[copy].remainder = weapon.blocks[shader].remainder.clone();
                weapon.blocks[shape].set_field("Shader Property", NifValue::Ref(copy as i32));
            }
        }
        let nodes: Vec<_> = bones.iter().map(|bone| bone.node).collect();
        let skin = make_shape_skinned(weapon, shape, &nodes, root, None).map_err(ConversionError::InvalidData)?;
        let bone_of = {
            let mut bone_of = vec![0; positions.len()];
            for (bone, (_, vertices)) in clusters.iter().enumerate() {
                for vertex in vertices {
                    bone_of[*vertex] = bone as i32;
                }
            }
            bone_of
        };
        let weights = vec![[1.0, 0.0, 0.0, 0.0]; positions.len()];
        let indices: Vec<[i32; 4]> = bone_of.iter().map(|bone| [*bone, 0, 0, 0]).collect();
        set_vertex_weights(weapon, shape, &weights, &indices).map_err(ConversionError::InvalidData)?;
        let bone_data = reference(weapon.blocks[skin].get_field("Data")).ok_or_else(|| invalid("skin has no bone data"))?;
        let mut bone_list = array(weapon.blocks[bone_data].get_field("Bone List")).to_vec();
        for (entry, (_, vertices)) in bone_list.iter_mut().zip(&clusters) {
            let center: [f32; 3] = std::array::from_fn(|axis| vertices.iter().map(|vertex| positions[*vertex][axis]).sum::<f32>() / vertices.len() as f32);
            let radius = vertices.iter().map(|vertex| (0..3).map(|axis| (positions[*vertex][axis] - center[axis]).powi(2)).sum::<f32>().sqrt()).fold(0.0, f32::max);
            if let NifValue::Struct(fields) = entry {
                fields.insert(
                    "Bounding Sphere".into(),
                    NifValue::Struct(IndexMap::from([
                        ("Center".into(), NifValue::Vec3(center)),
                        ("Radius".into(), NifValue::Float(radius as f64)),
                    ])),
                );
            }
        }
        weapon.blocks[bone_data].set_field("Bone List", NifValue::Array(bone_list));
        // The bones carry the shape's old local transform; a skinned shape stays at identity like vanilla.
        weapon.blocks[shape].set_field("Translation", NifValue::Vec3([0.0; 3]));
        weapon.blocks[shape].set_field("Rotation", NifValue::Matrix33([[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]]));
        weapon.blocks[shape].set_field("Scale", NifValue::Float(1.0));
        rigs.push(MorphRig { shape: shape_name, base: base.0.clone(), target: target.clone(), rest, bones });
    }
    Ok(rigs)
}

pub fn copy_interpolator(
    source: &NifFile,
    target: &mut NifFile,
    id: usize,
    copied: &mut HashMap<usize, usize>,
) -> Result<usize, ConversionError> {
    if let Some(id) = copied.get(&id) {
        return Ok(*id);
    }
    let block = source
        .blocks
        .get(id)
        .ok_or(ConversionError::Missing("weapon KF interpolator dependency is missing".into()))?;
    let output = target.add_block(block.type_name.clone(), Some(block.fields.clone()));
    target.blocks[output].remainder = block.remainder.clone();
    copied.insert(id, output);
    for reference in block
        .get_refs(&nif_core_native::schema::SCHEMA)
        .into_iter()
        .filter(|id| *id >= 0)
    {
        copy_interpolator(source, target, reference as usize, copied)?;
    }
    for value in target.blocks[output].fields.values_mut() {
        remap_refs(value, copied);
    }
    Ok(output)
}

pub fn remap_refs(value: &mut NifValue, map: &HashMap<usize, usize>) {
    match value {
        NifValue::Ref(id) if *id >= 0 => {
            if let Some(mapped) = map.get(&(*id as usize)) {
                *id = *mapped as i32;
            }
        }
        NifValue::Array(values) => {
            for value in values {
                remap_refs(value, map);
            }
        }
        NifValue::Struct(fields) => {
            for value in fields.values_mut() {
                remap_refs(value, map);
            }
        }
        _ => {}
    }
}

pub fn controller_chain(nif: &NifFile, mut id: Option<usize>) -> Vec<usize> {
    let mut seen = HashSet::new();
    let mut result = Vec::new();
    while let Some(current) = id.filter(|id| *id < nif.blocks.len()) {
        if !seen.insert(current) {
            break;
        }
        result.push(current);
        id = reference(nif.blocks[current].get_field("Next Controller"));
    }
    result
}

pub fn reference(value: Option<&NifValue>) -> Option<usize> {
    match value {
        Some(NifValue::Ref(id)) if *id >= 0 => Some(*id as usize),
        _ => None,
    }
}

pub fn array(value: Option<&NifValue>) -> &[NifValue] {
    match value {
        Some(NifValue::Array(values)) => values,
        _ => &[],
    }
}

pub fn set_array(nif: &mut NifFile, block: usize, count: &str, field: &str, values: Vec<NifValue>) {
    nif.blocks[block].set_field(count, NifValue::UInt(values.len() as u64));
    nif.blocks[block].set_field(field, NifValue::Array(values));
}

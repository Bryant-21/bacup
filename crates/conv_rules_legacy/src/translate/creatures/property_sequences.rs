use conv_core::error::ConversionError;
use super::*;
use conv_anims::{
    FnvKfStageRequest, weapon_parts::attach_creature_property_sequence,
};
use conv_rigs::CreaturePropertySequence;
use nif_core_native::model::NifValue;

pub struct PropertyClip {
    source: NifFile,
    source_path: String,
    sequence_index: usize,
    playback_speed: f64,
    windows: Vec<PropertyWindow>,
    clip_name: String,
    source_float_slots: Vec<String>,
}

struct PropertyWindow {
    crop_start: f32,
    crop_end: f32,
    source_start: f64,
    source_end: f64,
    looping: bool,
}

pub fn capture(
    requests: &mut Vec<PropertyClip>,
    source: &[u8],
    request: &FnvKfStageRequest<'_>,
    candidate: &MotionCandidate,
    clip_name: &str,
    looping: bool,
    source_idle: Option<&CapabilityRoleGenerator>,
) -> Result<(), ConversionError> {
    if candidate.binding.required_float_slots.is_empty() {
        return Ok(());
    }
    let source = NifFile::from_bytes(source, None).map_err(ConversionError::external)?;
    let sequence_index = candidate.sequence_index;
    let sequence = source
        .blocks
        .iter()
        .filter(|block| block.type_name == "NiControllerSequence")
        .nth(sequence_index)
        .ok_or(ConversionError::InvalidData("property KF has no selected sequence".into()))?;
    let number = |field| match sequence.get_field(field) {
        Some(NifValue::Float(value)) => Ok(*value),
        _ => Err(ConversionError::Missing(format!("property KF missing {field}"))),
    };
    let duration = (number("Stop Time")? - number("Start Time")?) / number("Frequency")?;
    let playback_speed = request
        .automatic_attack
        .map(|segment| segment.playback_speed)
        .or(request.attack_playback_speed)
        .unwrap_or(1.0);
    let (start, end) = request
        .automatic_attack
        .map(|segment| {
            (
                segment.start_seconds * playback_speed,
                segment.end_seconds * playback_speed,
            )
        })
        .unwrap_or((0.0, duration));
    let mut windows = if source_idle.is_some() {
        Vec::new()
    } else {
        vec![PropertyWindow {
            crop_start: 0.0,
            crop_end: 0.0,
            source_start: start,
            source_end: end,
            looping,
        }]
    };
    if let Some(CapabilityRoleGenerator::SourceIdle {
        duration_bits,
        loop_start_bits,
        loop_end_bits,
        has_loop_markers,
        looping_min,
        looping_max,
        ..
    }) = source_idle
    {
        let duration = f32::from_bits(*duration_bits);
        let from = f32::from_bits(*loop_start_bits);
        let to = f32::from_bits(*loop_end_bits);
        let inner_loop = if *has_loop_markers {
            *looping_min == 255 && *looping_max != 0
        } else {
            looping
        };
        let mut add = |begin: f32, end: f32, loops| {
            let crop_end = duration - end;
            if begin < end
                && !windows.iter().any(|window| {
                    window.crop_start == begin
                        && window.crop_end == crop_end
                        && window.looping == loops
                })
            {
                windows.push(PropertyWindow {
                    crop_start: begin,
                    crop_end,
                    source_start: f64::from(begin),
                    source_end: f64::from(end),
                    looping: loops,
                });
            }
        };
        add(0.0, from, false);
        add(from, to, inner_loop);
        add(to, duration, false);
    }
    requests.push(PropertyClip {
        source,
        source_path: candidate.source_kf.clone(),
        sequence_index,
        playback_speed,
        windows,
        clip_name: clip_name.into(),
        source_float_slots: candidate.binding.required_float_slots.clone(),
    });
    Ok(())
}

pub fn attach(
    requests: &[PropertyClip],
    closure: &mut CreatureClosureReceipt,
    staged_root: &Path,
) -> Result<Vec<CreaturePropertySequence>, ConversionError> {
    let mut result = Vec::new();
    let mut targets = closure
        .inputs
        .iter()
        .filter(|input| {
            matches!(
                input.role,
                CreatureNifRole::Skeleton | CreatureNifRole::Body
            )
        })
        .map(|input| input.target_data_relative_path.clone())
        .collect::<Vec<_>>();
    targets.sort();
    targets.dedup();
    let mut loaded = targets
        .iter()
        .map(|target| {
            let path = staged_root.join(target.replace('/', std::path::MAIN_SEPARATOR_STR));
            NifFile::load(&path)
                .map(|nif| (target.clone(), path, nif, false)).map_err(ConversionError::external)
        })
        .collect::<Result<Vec<_>, _>>()?;
    for request in requests {
        for window in &request.windows {
            let mut sequence_names = Vec::new();
            let mut unmatched = BTreeSet::new();
            let mut matched = BTreeSet::new();
            for (target, _, nif, changed) in &mut loaded {
                let key = format!(
                    "{}|{}|{}|{}|{}|{}",
                    request.source_path,
                    request.clip_name,
                    window.crop_start.to_bits(),
                    window.crop_end.to_bits(),
                    window.looping,
                    target
                );
                let name = format!("B21CP_{}", blake3::hash(key.as_bytes()).to_hex());
                let receipt = attach_creature_property_sequence(
                    nif,
                    &request.source,
                    request.sequence_index,
                    &name,
                    window.source_start,
                    Some(window.source_end),
                    request.playback_speed,
                    window.looping,
                )?;
                unmatched.extend(receipt.unmatched_part_tracks);
                matched.extend(
                    receipt.matched_tracks.iter().filter_map(|track| {
                        track.rsplit_once(':').map(|(name, _)| name.to_string())
                    }),
                );
                matched.extend(receipt.neutral_shader_tracks.iter().filter_map(|track| {
                    track
                        .strip_suffix(":verified_zero_curve")
                        .and_then(|track| track.rsplit_once(':'))
                        .map(|(name, _)| name.to_string())
                }));
                if !receipt.matched_tracks.is_empty() {
                    *changed = true;
                    sequence_names.push(name);
                }
            }
            unmatched.retain(|target| !matched.contains(target));
            if !unmatched.is_empty() {
                return Err(ConversionError::InvalidData(format!(
                    "{} property targets absent from source-owned creature NIFs: {unmatched:?}",
                    request.source_path
                )));
            }
            result.push(CreaturePropertySequence {
                clip_name: request.clip_name.clone(),
                crop_start_bits: window.crop_start.to_bits(),
                crop_end_bits: window.crop_end.to_bits(),
                looping: window.looping,
                sequence_names,
                source_float_slots: request.source_float_slots.clone(),
            });
        }
    }
    for (target, path, mut nif, changed) in loaded {
        if changed {
            nif.save(Some(path)).map_err(ConversionError::external)?;
            refresh_staged_creature_nif_artifact(closure, staged_root, &target).map_err(ConversionError::external)?;
        }
    }
    Ok(result)
}

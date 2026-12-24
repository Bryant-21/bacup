use conv_core::error::ConversionError;
use super::*;
use conv_rigs::{SourceMovementClip, SourceMovementKey};

pub fn attach(
    family: &CreatureFamilyRecipeJob,
    clips: &mut [SelectedClip],
) -> Result<(), ConversionError> {
    if !clips.iter().any(|clip| clip.source_attack.as_ref().is_some_and(|attack| attack.opening_variable.is_some())) {
        return Ok(());
    }
    let Some(motion) = &family.indexed_motion_evidence else { return Ok(()); };
    for clip in clips {
        if !super::super::weapon_attacks::is_source_movement_sequence(&clip.candidate.source_kf) {
            continue;
        }
        let (source_order, sequence) = motion.kf_evidence.iter().enumerate().find_map(|(index, entry)| {
            match &entry.sequence {
                KfParseEvidence::Parsed(sequence)
                    if canonical_mesh_path(&entry.source_kf) == canonical_mesh_path(&clip.candidate.source_kf)
                        && sequence.sequence_index == clip.candidate.sequence_index => Some((index, sequence)),
                _ => None,
            }
        }).ok_or_else(|| ConversionError::InvalidData(format!("{} has no exact source movement sequence", clip.candidate.source_kf)))?;
        if !sequence.start_time.is_finite() || !sequence.frequency.is_finite() || sequence.frequency <= 0.0 {
            return Err(ConversionError::InvalidData(format!("{} has an invalid movement clock", clip.candidate.source_kf)));
        }
        let keys = movement_keys(&sequence.text_keys, sequence.start_time, sequence.frequency)?;
        clip.source_movement = Some(SourceMovementClip {
            clip_name: clip.name.clone(),
            source_order: u32::try_from(source_order).map_err(|_| ConversionError::InvalidData("source movement order exceeds u32".into()))?,
            keys,
        });
    }
    Ok(())
}

fn movement_keys(
    keys: &[super::super::motion::TextKeyEvidence],
    start: f64,
    frequency: f64,
) -> Result<Vec<SourceMovementKey>, ConversionError> {
    keys.iter().filter(|key| key.text.as_bytes().get(..2).is_some_and(|prefix| prefix.eq_ignore_ascii_case(b"m:")))
        .map(|key| {
            let time = ((key.time - start) / frequency) as f32;
            if !time.is_finite() { return Err(ConversionError::InvalidData("source movement key has nonfinite local time".to_string())); }
            Ok(SourceMovementKey {
                time_bits: time.to_bits(),
                group: if key.text.as_bytes().get(2).is_some_and(|suffix| suffix.eq_ignore_ascii_case(&b'l')) { 26 } else { 32 },
            })
        }).collect()
}

pub fn wrap(selected: &SelectedGraph, clip: &SelectedClip, generator: CapabilityRoleGenerator) -> CapabilityRoleGenerator {
    let names = generator.clip_names(&clip.name);
    let clips = selected.clips.iter().filter_map(|sample| sample.source_movement.as_ref())
        .filter(|sample| names.contains(&sample.clip_name.as_str())).cloned().collect::<Vec<_>>();
    if clips.is_empty() { generator } else { CapabilityRoleGenerator::SourceMovement { clips, generator:Box::new(generator) } }
}

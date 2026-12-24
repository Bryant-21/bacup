use conv_core::error::ConversionError;
use super::*;
use conv_rigs::{CapabilityBlenderChild, CapabilityLocomotionDirection};


pub fn configure_attack_request(
    family: &CreatureFamilyRecipeJob,
    selection: &SelectedClip,
    request: &mut conv_anims::FnvKfStageRequest<'_>,
) -> Result<(), ConversionError> {
    use conv_anims::fnv_creature_events::FnvCreatureAttackKind;
    request.attack_kind = match selection.role {
        CreatureClipRole::MeleeAttack => Some(FnvCreatureAttackKind::Melee),
        CreatureClipRole::ProjectileAttack
        | CreatureClipRole::ContinuousAttackStart
        | CreatureClipRole::ContinuousAttackLoop
        | CreatureClipRole::ContinuousAttackStop => Some(FnvCreatureAttackKind::Ranged),
        _ => None,
    };
    request.automatic_attack = selection
        .automatic_attack
        .as_ref()
        .map(|attack| attack.segment);
    request.equipment_index = selection.equipment_index;
    if let Some(segment) = &mut request.automatic_attack {
        segment.equip_index = selection.equipment_index.map(u32::from);
    }
    if request.automatic_attack.is_none()
        && let Some(source) = &selection.source_weapon
        && let Some(motion) = family.indexed_motion_evidence.as_ref()
    {
        let weapon = motion
            .weapon_attacks
            .iter()
            .find(|weapon| &weapon.source == source)
            .ok_or_else(|| ConversionError::InvalidData(format!("selected attack weapon {source} has no source timing")))?;
        if selection.role == CreatureClipRole::ProjectileAttack
            && matches!(weapon.animation.animation_type, 10 | 13)
        {
            if selection.equipment_index.is_none() {
                return Err(ConversionError::InvalidData(format!(
                    "selected thrown weapon {source} has no equipment index"
                )));
            }
            request.attack_kind = Some(FnvCreatureAttackKind::Thrown);
        }
        if selection.role == CreatureClipRole::ProjectileAttack {
            match weapon.oblivion_kind {
                Some(super::super::weapon_attacks::OBLIVION_BOW) => request.attack_kind = Some(FnvCreatureAttackKind::Bow),
                Some(super::super::weapon_attacks::OBLIVION_STAFF) => request.attack_kind = Some(FnvCreatureAttackKind::Staff),
                _ => {}
            }
        }
        request.attack_playback_speed =
            Some(weapon.animation.animation_multiplier * weapon.animation.attack_multiplier);
    }
    Ok(())
}

fn leaf(candidate: &MotionCandidate) -> String {
    candidate
        .source_kf
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(&candidate.source_kf)
        .to_ascii_lowercase()
}

fn ordinary_motion_rank(candidate: &MotionCandidate) -> (bool, bool, String) {
    let leaf = leaf(candidate);
    (leaf.contains("hurt"), !leaf.starts_with("mt"), leaf)
}

fn direction(candidate: &MotionCandidate) -> Option<u8> {
    let name = candidate.sequence_name.to_ascii_lowercase();
    if name.contains("forward") {
        Some(0)
    } else if name.contains("backward") {
        Some(2)
    } else if name.contains("left") {
        Some(3)
    } else if name.contains("right") {
        Some(1)
    } else {
        None
    }
}

fn source_speed(family: &CreatureFamilyRecipeJob, candidate: &MotionCandidate) -> Option<f32> {
    let RootMotionEvidence::Planar { distance, .. } = candidate.root_motion else {
        return None;
    };
    let sequence = family
        .indexed_motion_evidence
        .as_ref()?
        .kf_evidence
        .iter()
        .find_map(|evidence| {
            if evidence
                .source_kf
                .replace('\\', "/")
                .eq_ignore_ascii_case(&candidate.source_kf.replace('\\', "/"))
            {
                if let KfParseEvidence::Parsed(sequence) = &evidence.sequence {
                    if sequence.sequence_index == candidate.sequence_index {
                        return Some(sequence);
                    }
                }
            }
            None
        })?;
    let duration = (sequence.stop_time - sequence.start_time) / sequence.frequency;
    let speed = distance.abs() / duration;
    (duration > 0.0 && speed.is_finite() && speed > 0.0).then_some(speed as f32)
}

pub fn add_locomotion_clips(
    family: &CreatureFamilyRecipeJob,
    clips: &mut Vec<SelectedClip>,
    used_events: &mut BTreeSet<String>,
    name: &str,
    state_name: &str,
) -> Result<(), ConversionError> {
    let mut candidates = motion_candidates(family, MotionRole::GroundLocomotion)?
        .iter()
        .filter(|candidate| candidate.looping && !leaf(candidate).contains("swim"))
        .collect::<Vec<_>>();
    candidates.sort_by_key(|candidate| ordinary_motion_rank(candidate));
    let mut samples = BTreeMap::new();
    for candidate in candidates.iter().copied() {
        let Some(direction) = direction(candidate) else {
            continue;
        };
        let Some(speed) = source_speed(family, candidate) else {
            continue;
        };
        let fast = candidate
            .sequence_name
            .to_ascii_lowercase()
            .contains("fast")
            || leaf(candidate).contains("run");
        samples
            .entry((direction, fast))
            .or_insert((candidate.clone(), speed));
    }
    if !samples.keys().any(|(direction, _)| *direction == 0) {
        let candidate = candidates
            .iter()
            .find(|candidate| direction(candidate) == Some(0))
            .or_else(|| candidates.first())
            .ok_or_else(|| ConversionError::InvalidData("ground locomotion has no looping source sequence".to_string()))?;
        return add_selected_clip(
            clips,
            used_events,
            (**candidate).clone(),
            CreatureClipRole::GroundForward,
            name,
            state_name,
            true,
            false,
        );
    }
    let mut ordered = samples.into_iter().collect::<Vec<_>>();
    ordered.sort_by(|left, right| {
        left.0
            .0
            .cmp(&right.0.0)
            .then_with(|| left.1.1.total_cmp(&right.1.1))
    });
    ordered.dedup_by(|right, left| left.0.0 == right.0.0 && (left.1.1 - right.1.1).abs() < 0.001);
    for (index, ((direction, fast), (candidate, speed))) in ordered.into_iter().enumerate() {
        let clip_name = if index == 0 {
            name.to_string()
        } else {
            format!(
                "{name}_direction{direction}_{}",
                if fast { "run" } else { "walk" }
            )
        };
        add_selected_clip(
            clips,
            used_events,
            candidate,
            CreatureClipRole::GroundForward,
            &clip_name,
            state_name,
            index == 0,
            false,
        )?;
        clips.last_mut().unwrap().locomotion_sample = Some((direction as f32 * 0.25, speed));
    }
    Ok(())
}

pub fn add_lifecycle_clips(
    family: &CreatureFamilyRecipeJob,
    clips: &mut Vec<SelectedClip>,
    used_events: &mut BTreeSet<String>,
) -> Result<(), ConversionError> {
    for (motion_role, role, token, name, state_name) in [
        (
            MotionRole::Turn,
            CreatureClipRole::TurnLeft,
            "left",
            "turn_left",
            "TurnLeft",
        ),
        (
            MotionRole::Turn,
            CreatureClipRole::TurnRight,
            "right",
            "turn_right",
            "TurnRight",
        ),
        (MotionRole::Hurt, CreatureClipRole::Hurt, "", "hurt", "Hurt"),
        (
            MotionRole::Death,
            CreatureClipRole::Death,
            "",
            "death",
            "Death",
        ),
    ] {
        let Ok(candidates) = motion_candidates(family, motion_role) else {
            continue;
        };
        let selected = candidates
            .iter()
            .filter(|candidate| {
                candidate.looping == clip_role_expects_looping(role)
                    && candidate.sequence_name.to_ascii_lowercase().contains(token)
                    && !leaf(candidate).contains("swim")
            })
            .min_by_key(|candidate| ordinary_motion_rank(candidate));
        if let Some(candidate) = selected {
            add_selected_clip(
                clips,
                used_events,
                candidate.clone(),
                role,
                name,
                state_name,
                true,
                false,
            )?;
        }
    }
    Ok(())
}

pub fn role_generator(
    selected: &SelectedGraph,
    clip: &SelectedClip,
) -> CapabilityRoleGenerator {
    if let Some(generator) = &clip.source_idle {
        return generator.clone();
    }
    if clip.locomotion_sample.is_none() {
        return CapabilityRoleGenerator::Single;
    }
    let mut directions = BTreeMap::<u32, Vec<CapabilityBlenderChild>>::new();
    for sample in &selected.clips {
        if let Some((direction, speed)) = sample.locomotion_sample {
            directions
                .entry(direction.to_bits())
                .or_default()
                .push(CapabilityBlenderChild {
                    clip_name: sample.name.clone(),
                    weight_bits: speed.to_bits(),
                    world_from_model_weight_bits: 1.0_f32.to_bits(),
                });
        }
    }
    CapabilityRoleGenerator::Locomotion {
        directions: directions
            .into_iter()
            .map(|(direction_bits, speeds)| CapabilityLocomotionDirection {
                direction_bits,
                speeds,
            })
            .collect(),
    }
}

/// A KF that only toggles node visibility (a NiVisController on ##Beam) moves no bone, and a Havok clip needs one. Its IDLE
/// still converts and fires an event no clip answers, so the light stops toggling but the creature converts.
fn drives_bones(candidate: &MotionCandidate) -> bool {
    candidate.binding.transform_track_count != 0
}

pub fn add_source_idle_clips(
    family: &CreatureFamilyRecipeJob,
    clips: &mut Vec<SelectedClip>,
    used_events: &mut BTreeSet<String>,
) -> Result<(), ConversionError> {
    let Ok(candidates) = motion_candidates(family, MotionRole::ScriptedIdle) else {
        return Ok(());
    };
    let mut bindings = BTreeMap::new();
    for candidate in candidates.iter().filter(|candidate| drives_bones(candidate)) {
        for claim in &candidate.idle_claims {
            if let Some((previous, _)) =
                bindings.insert(claim.source_idle.clone(), (candidate, claim))
            {
                if motion_candidate_hash(previous) != motion_candidate_hash(candidate) {
                    return Err(ConversionError::InvalidData(format!(
                        "source IDLE {} binds more than one KF in its family",
                        claim.source_idle
                    )));
                }
            }
        }
    }
    for (source_idle, (candidate, claim)) in bindings {
        let event =
            super::super::source_idles::source_idle_event(family.rig.game, &source_idle);
        if !used_events.insert(event.to_ascii_lowercase()) {
            return Err(ConversionError::InvalidData(format!(
                "source IDLE {} repeats graph event {event}",
                source_idle
            )));
        }
        let name = format!(
            "source_idle_{}",
            event.strip_prefix("B21_SourceIdle_").unwrap()
        );
        add_selected_clip(
            clips,
            used_events,
            candidate.clone(),
            if candidate.looping {
                CreatureClipRole::ScriptedLoop
            } else {
                CreatureClipRole::ScriptedAction
            },
            &name,
            &name,
            false,
            false,
        )?;
        let generator =
            source_idle_generator(family, candidate, claim, format!("{event}_Complete"))?;
        let selected = clips.last_mut().unwrap();
        selected.trigger_event = Some(event);
        selected.source_idle = Some(generator);
    }
    Ok(())
}

fn source_idle_generator(
    family: &CreatureFamilyRecipeJob,
    candidate: &MotionCandidate,
    claim: &super::super::motion::IdleClaimEvidence,
    complete_event: String,
) -> Result<CapabilityRoleGenerator, ConversionError> {
    let sequence = family
        .indexed_motion_evidence
        .as_ref()
        .into_iter()
        .flat_map(|motion| &motion.kf_evidence)
        .find_map(|evidence| match &evidence.sequence {
            KfParseEvidence::Parsed(sequence)
                if evidence
                    .source_kf
                    .replace('\\', "/")
                    .eq_ignore_ascii_case(&candidate.source_kf.replace('\\', "/"))
                    && sequence.sequence_index == candidate.sequence_index =>
            {
                Some(sequence)
            }
            _ => None,
        })
        .ok_or_else(|| ConversionError::InvalidData(format!("source IDLE {} has no indexed KF timing", claim.source_idle)))?;
    let seconds = |time| ((time - sequence.start_time) / sequence.frequency) as f32;
    let marker = |name: &str| {
        sequence
            .text_keys
            .iter()
            .find(|event| event.text.trim().eq_ignore_ascii_case(name))
            .map(|event| seconds(event.time))
    };
    let duration = seconds(sequence.stop_time);
    let (start, end, has_loop_markers) = match (marker("StartLoop"), marker("EndLoop")) {
        (Some(start), Some(end)) => (start, end, true),
        (None, None) => (0.0, duration, false),
        // A lone marker bounds one side of the loop; the clip edge bounds the other.
        (Some(start), None) => (start, duration, true),
        (None, Some(end)) => (0.0, end, true),
    };
    if !(duration.is_finite()
        && start.is_finite()
        && end.is_finite()
        && 0.0 <= start
        && start < end
        && end <= duration)
    {
        return Err(ConversionError::InvalidData(format!(
            "source IDLE {} has invalid loop timing",
            claim.source_idle
        )));
    }
    Ok(CapabilityRoleGenerator::SourceIdle {
        source_group: claim.source_group,
        overlay: None,
        duration_bits: duration.to_bits(),
        loop_start_bits: start.to_bits(),
        loop_end_bits: end.to_bits(),
        has_loop_markers,
        looping_min: claim.looping_min,
        looping_max: claim.looping_max,
        complete_event,
    })
}

#[cfg(test)]
mod source_idle_tests {
    #[test]
    fn a_visibility_only_idle_moves_no_bone() {
        let light: super::MotionCandidate = serde_json::from_str(r###"{"source_game":"fnv","source_kf":"thefrontier/creatures/sherman/idleanims/rtanklighton.kf","sequence_index":0,"sequence_name":"SpecialIdle_rTankLightOn","cycle":"clamp","looping":false,"events":[],"idle_claims":[{"source_idle":{"local":7568651,"plugin":"the frontier.esm"},"source_group":7,"looping_min":0,"looping_max":0,"ancestry":[]}],"binding":{"source_skeleton_path":"thefrontier/creatures/sherman/skeleton.nif","transform_track_count":0,"ordered_transform_targets":[],"float_track_count":1,"controller_types":["NiVisController"],"interpolator_types":["NiBoolInterpolator"],"overlay_targets":["##Beam"],"required_float_slots":[],"compatibility":"verified","compatibility_detail":null},"root_motion":{"Stationary":{"accum_root":"NiVisController"}},"confidence":"high","evidence":[],"ambiguous_with":[]}"###).unwrap();
        assert!(!super::drives_bones(&light));
        let mut turret = light;
        turret.binding.transform_track_count = 3;
        assert!(super::drives_bones(&turret));
    }
}

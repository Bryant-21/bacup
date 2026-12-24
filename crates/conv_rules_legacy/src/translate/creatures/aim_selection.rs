use conv_core::error::ConversionError;
use super::super::motion::{
    CandidateConfidence, CreatureKfEvidence, NiControllerSequenceEvidence, RoleSignalProvenance,
    RoleSignalSource, binding_summary, event_provenance,
};
use super::*;
use conv_rigs::CapabilityBlenderChild;

const BANKS: [&str; 11] = [
    "h2h", "1hm", "2hm", "1hp", "2hr", "2ha", "2hh", "2hl", "1gt", "1md", "1lm",
];

fn weapon_bank(animation_type: u32) -> Option<i32> {
    Some(match animation_type {
        0 => 1,
        1 => 2,
        2 => 3,
        3 | 4 => 4,
        5 | 7 => 5,
        6 => 6,
        8 => 7,
        9 => 8,
        10 | 13 => 9,
        12 => 10,
        11 => 11,
        _ => return None,
    })
}

fn aim_identity(path: &str, sequence: &str) -> Option<(i32, u8)> {
    let leaf = path.rsplit(['/', '\\']).next()?.to_ascii_lowercase();
    let stem = leaf.strip_suffix(".kf")?;
    let (bank, name) = BANKS
        .iter()
        .enumerate()
        .find_map(|(index, prefix)| {
            stem.strip_prefix(prefix)
                .map(|name| (index as i32 + 1, name))
        })
        .unwrap_or((1, stem));
    let channel = match name {
        "aim" => 4,
        "aimup" => 5,
        "aimdown" => 6,
        _ => return None,
    };
    sequence
        .eq_ignore_ascii_case(name)
        .then_some((bank, channel))
}

fn candidate(
    entry: &CreatureKfEvidence,
    sequence: &NiControllerSequenceEvidence,
) -> MotionCandidate {
    MotionCandidate {
        source_game: entry.source_game,
        source_kf: entry.source_kf.clone(),
        sequence_index: sequence.sequence_index,
        sequence_name: sequence.name.clone(),
        cycle: sequence.cycle,
        looping: sequence.cycle.loops(),
        events: event_provenance(&sequence.text_keys),
        idle_claims: entry.idle_claims.clone(),
        binding: binding_summary(&sequence.binding),
        root_motion: sequence.root_motion.clone(),
        confidence: CandidateConfidence::High,
        evidence: vec![RoleSignalProvenance {
            source: RoleSignalSource::SequenceName,
            detail: "exact source Aim group and weapon hand bank".into(),
            event_time: None,
        }],
        ambiguous_with: Vec::new(),
    }
}

pub fn candidates(family: &CreatureFamilyRecipeJob, bank: i32) -> Vec<MotionCandidate> {
    family
        .indexed_motion_evidence
        .iter()
        .flat_map(|motion| &motion.kf_evidence)
        .filter_map(|entry| {
            let KfParseEvidence::Parsed(sequence) = &entry.sequence else {
                return None;
            };
            aim_identity(&entry.source_kf, &sequence.name)
                .filter(|(source_bank, _)| *source_bank == bank)
                .map(|_| candidate(entry, sequence))
        })
        .collect()
}

pub fn attach(
    family: &CreatureFamilyRecipeJob,
    clips: &mut Vec<SelectedClip>,
    bridge_omissions: &mut Vec<String>,
) -> Result<(), ConversionError> {
    let Some(motion) = &family.indexed_motion_evidence else {
        return Ok(());
    };
    let mut events = BTreeMap::<i32, BTreeSet<String>>::new();
    for clip in clips
        .iter()
        .filter(|clip| !clip.attack_blend_only && clip.source_attack.is_some())
    {
        let bank = if let Some(source) = &clip.source_weapon {
            motion
                .weapon_attacks
                .iter()
                .find(|weapon| &weapon.source == source)
                .and_then(|weapon| weapon_bank(weapon.animation.animation_type))
        } else {
            Some(1)
        };
        if let (Some(bank), Some(event)) = (bank, &clip.trigger_event) {
            events.entry(bank).or_default().insert(event.clone());
        }
    }
    let mut sequences = BTreeMap::new();
    let mut ambiguous = BTreeSet::new();
    for entry in &motion.kf_evidence {
        let KfParseEvidence::Parsed(sequence) = &entry.sequence else {
            continue;
        };
        let Some(identity) = aim_identity(&entry.source_kf, &sequence.name) else {
            continue;
        };
        if !events.contains_key(&identity.0) {
            continue;
        }
        if let Some((previous, _)) = sequences.insert(identity, (entry, sequence)) {
            if canonical_mesh_path(&previous.source_kf) != canonical_mesh_path(&entry.source_kf) {
                let detail = format!("source aim bank {} channel {} has ambiguous owned sequences", identity.0, identity.1);
                // The bridge picks its aim clip by role from the KF folder; an ambiguous bank is dropped.
                ambiguous.insert(identity.0);
                bridge_omissions.push(detail);
            }
        }
    }
    for (bank, events) in events {
        if ambiguous.contains(&bank) {
            continue;
        }
        let Some(&(center, sequence)) = sequences.get(&(bank, 4)) else {
            continue;
        };
        let mut samples = Vec::new();
        let mut additions = Vec::new();
        for (channel, pitch) in [
            (5, -std::f32::consts::FRAC_PI_2),
            (4, 0.0),
            (6, std::f32::consts::FRAC_PI_2),
        ] {
            let Some(&(entry, sequence)) = sequences.get(&(bank, channel)) else {
                continue;
            };
            let name = format!("source_aim_{bank}_{channel}");
            let mut used_events = BTreeSet::new();
            add_selected_clip(
                &mut additions,
                &mut used_events,
                candidate(entry, sequence),
                CreatureClipRole::WeaponAim,
                &name,
                &format!("SourceAim{bank}"),
                false,
                false,
            )?;
            additions.last_mut().unwrap().attack_blend_only = channel != 4;
            samples.push(CapabilityBlenderChild {
                clip_name: name,
                weight_bits: pitch.to_bits(),
                world_from_model_weight_bits: 1.0_f32.to_bits(),
            });
        }
        if !sequence.cycle.loops() {
            return Err(ConversionError::InvalidData(format!(
                "source aim {} must retain its source looping cycle",
                center.source_kf
            )));
        }
        additions
            .iter_mut()
            .find(|clip| !clip.attack_blend_only)
            .unwrap()
            .source_aim = Some(CapabilityRoleGenerator::SourceAim {
            bank_index: bank,
            attack_events: events.into_iter().collect(),
            aim_children: samples,
        });
        clips.extend(additions);
    }
    Ok(())
}

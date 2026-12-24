use super::{AnimationClip, AnimationEvent};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FnvCreatureAttackKind {
    Melee,
    Ranged,
    Thrown,
    /// An Oblivion bow: FusionFramework's bow runtime looses the arrow on `arrowRelease`, as for Skyrim's bows.
    Bow,
    /// An Oblivion staff: the staff's spell leaves on `staffRelease`.
    Staff,
}

pub fn lower(clip: &mut AnimationClip, kind: FnvCreatureAttackKind) {
    let mut lowered = Vec::new();
    for event in &clip.events {
        for text in event
            .text
            .lines()
            .map(str::trim)
            .filter(|text| !text.is_empty())
        {
            let mut emit = |text: &str| {
                lowered.push(AnimationEvent {
                    time: event.time,
                    source_time: event.source_time,
                    text: text.to_string(),
                });
            };
            match (kind, text.to_ascii_lowercase().as_str()) {
                (FnvCreatureAttackKind::Melee, "start") => emit("preHitFrame"),
                (FnvCreatureAttackKind::Melee, "hit" | "fire") => {
                    // FO4 requires attack state 2 before HitFrame; each source contact is a swing.
                    emit("weaponSwing");
                    emit("HitFrame");
                }
                (FnvCreatureAttackKind::Melee, "end") => emit("attackStop"),
                (FnvCreatureAttackKind::Melee, key) if key.starts_with("a:") => {
                    emit("attackWinStart");
                }
                (FnvCreatureAttackKind::Ranged, "hit" | "fire") => emit("weaponFire"),
                (FnvCreatureAttackKind::Thrown, "release") => emit("weaponFire"),
                (FnvCreatureAttackKind::Thrown, "attach") => emit("weaponAttach"),
                (FnvCreatureAttackKind::Thrown, "detach") => emit("weaponDetach"),
                (FnvCreatureAttackKind::Bow, "release") => emit("arrowRelease"),
                (FnvCreatureAttackKind::Staff, "hit") => emit("staffRelease"),
                _ => emit(text),
            }
        }
    }
    lowered.sort_by(|left, right| left.time.total_cmp(&right.time));
    clip.events = lowered;
}

pub fn set_equipment_index(clip: &mut AnimationClip, index: u8) {
    for event in &mut clip.events {
        let name = event.text.split('.').next().unwrap_or(&event.text);
        if matches!(name, "weaponFire" | "weaponAttach" | "weaponDetach" | "weaponSwing" | "HitFrame") {
            event.text = format!("{name}.{index}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clip(keys: &[(f64, &str)]) -> AnimationClip {
        AnimationClip {
            events: keys
                .iter()
                .map(|(time, text)| AnimationEvent {
                    time: *time,
                    source_time: *time + 3.0,
                    text: (*text).to_string(),
                })
                .collect(),
            ..Default::default()
        }
    }

    #[test]
    fn melee_and_ranged_contacts_lower_by_attack_kind() {
        {
            let mut clip = clip(&[
                (0.0, "start"),
                (0.3, "Hit"),
                (0.7, "Hit"),
                (0.9, "a:R"),
                (1.0, "end"),
            ]);
            lower(&mut clip, FnvCreatureAttackKind::Melee);
            assert_eq!(
                clip.events
                    .iter()
                    .map(|event| (event.time, event.text.as_str()))
                    .collect::<Vec<_>>(),
                vec![
                    (0.0, "preHitFrame"),
                    (0.3, "weaponSwing"),
                    (0.3, "HitFrame"),
                    (0.7, "weaponSwing"),
                    (0.7, "HitFrame"),
                    (0.9, "attackWinStart"),
                    (1.0, "attackStop"),
                ]
            );
            assert_eq!(clip.events[2].source_time, 3.3);
        }
        {
            let mut clip = clip(&[
                (0.2, "Hit\r\nSound: Spit"),
                (0.8, "Fire"),
                (0.9, "a:R"),
                (1.0, "end"),
            ]);
            lower(&mut clip, FnvCreatureAttackKind::Ranged);
            assert_eq!(
                clip.events
                    .iter()
                    .filter(|event| event.text == "weaponFire")
                    .map(|event| event.time)
                    .collect::<Vec<_>>(),
                vec![0.2, 0.8]
            );
            assert!(clip.events.iter().any(|event| event.text == "Sound: Spit"));
            assert!(!clip.events.iter().any(|event| matches!(
                event.text.as_str(),
                "weaponSwing" | "HitFrame" | "attackWinStart" | "attackStop"
            )));
        }
    }

    #[test]
    fn oblivion_bows_and_staffs_release_on_their_source_keys() {
        // Oblivion's bow text keys end in a line break.
        let mut bow = clip(&[(0.4, "Attach"), (1.37, "Hold\r\n"), (1.43, "Release\r\n"), (1.4, "Sound: bowShoot")]);
        lower(&mut bow, FnvCreatureAttackKind::Bow);
        set_equipment_index(&mut bow, 0);
        let texts = |clip: &AnimationClip| clip.events.iter().map(|event| (event.time, event.text.clone())).collect::<Vec<_>>();
        assert_eq!(texts(&bow), [(0.4, "Attach".into()), (1.37, "Hold".into()), (1.4, "Sound: bowShoot".into()), (1.43, "arrowRelease".into())]);
        let mut staff = clip(&[(0.0, "Enum: Attack"), (0.47, "Hit"), (1.9, "a:L")]);
        lower(&mut staff, FnvCreatureAttackKind::Staff);
        assert_eq!(texts(&staff), [(0.0, "Enum: Attack".into()), (0.47, "staffRelease".into()), (1.9, "a:L".into())]);
    }

    #[test]
    fn thrown_actions_use_source_times_and_never_fire_from_gun_or_melee_keys() {
        {
            let mut clip = clip(&[
                (0.0, "start"),
                (1.333333, "Hold"),
                (1.6, "Release\r\nSound: Throw"),
                (2.333333, "Attach"),
                (2.5, "end"),
            ]);
            lower(&mut clip, FnvCreatureAttackKind::Thrown);
            set_equipment_index(&mut clip, 3);
            assert_eq!(
                clip.events.iter().map(|event| (event.time, event.text.as_str())).collect::<Vec<_>>(),
                vec![(0.0, "start"), (1.333333, "Hold"), (1.6, "weaponFire.3"),
                    (1.6, "Sound: Throw"), (2.333333, "weaponAttach.3"), (2.5, "end")]
            );
            assert_eq!(clip.events[2].source_time, 4.6);
            assert_eq!(clip.events[4].source_time, 2.333333 + 3.0);
        }
        {
            let mut clip = clip(&[(0.1, "Hit\nFire"), (0.2, "Detach"), (0.3, "Release")]);
            lower(&mut clip, FnvCreatureAttackKind::Thrown);
            set_equipment_index(&mut clip, 2);
            assert_eq!(clip.events.iter().map(|event| event.text.as_str()).collect::<Vec<_>>(),
                vec!["Hit", "Fire", "weaponDetach.2", "weaponFire.2"]);
        }
    }

    #[test]
    fn equipment_index_retargets_only_native_weapon_events() {
        let mut clip = clip(&[(0.1, "weaponFire.2"), (0.2, "weaponAttach.2"),
            (0.3, "weaponDetach.2"), (0.4, "SoundPlay.weaponFire"), (0.5, "weaponSwing"), (0.5, "HitFrame")]);
        set_equipment_index(&mut clip, 4);
        assert_eq!(clip.events.iter().map(|event| event.text.as_str()).collect::<Vec<_>>(),
            vec!["weaponFire.4", "weaponAttach.4", "weaponDetach.4", "SoundPlay.weaponFire", "weaponSwing.4", "HitFrame.4"]);
    }
}

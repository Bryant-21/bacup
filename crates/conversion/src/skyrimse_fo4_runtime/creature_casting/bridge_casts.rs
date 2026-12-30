//! Bridged families: cue the spells and shouts no source graph role casts on the family's staged bridge clips. The
//! cast row's event tags a `cast`/`shout` bridge row, so Northern Fables' `PlayEvent` plays that clip, and its
//! `CastFire:` cue (or one synthesized at the source release) releases the spell.

use std::path::Path;

use super::super::animation_bridge::{self as bridge, BridgeCreatureEntry, StagedClip};
use super::*;

const RELEASE: [&str; 3] = ["MLh_SpellFire_Event", "MRh_SpellFire_Event", "Voice_SpellFire_Event"];

struct Cue {
    clip: usize,
    source: u32,
    time: f32,
    synthesized: bool,
}

/// Casting sources the source casts `spell` from, and the IDLE events that start it: the IDLE tree under
/// ActionLeft/RightAttack for the family's graphs (narrowed to the spell's equip slot when both hands have one), else the equip slot.
fn hands(spell: &Record, actions: &[spell_actions::SpellAction], records: &HashMap<FormKey, &Record>, interner: &StringInterner) -> (BTreeSet<u32>, BTreeSet<String>) {
    let slot = field(spell, b"ETYP").and_then(form_key)
        .filter(|key| interner.resolve(key.plugin).is_some_and(|plugin| plugin.eq_ignore_ascii_case("Skyrim.esm")))
        .map(|key| key.local);
    // Skyrim.esm equip slots: RightHand 0x013F42 (source 1), LeftHand 0x013F43 (source 0); EitherHand 0x013F44, BothHands
    // and the voice leave both hands open. A spell (not a shout) is cast from a hand even when its slot is the voice.
    let slot_sources = match slot { Some(0x013F43) => BTreeSet::from([0]), Some(0x013F42) => BTreeSet::from([1]), _ => BTreeSet::from([0, 1]) };
    let matching = actions.iter().filter(|action| action.stage == "Attack" && action.matches(spell, records, interner)).collect::<Vec<_>>();
    if matching.is_empty() {
        return (slot_sources, BTreeSet::new());
    }
    let idle_sources = matching.iter().map(|action| action.casting_source).collect::<BTreeSet<_>>();
    let sources = idle_sources.intersection(&slot_sources).copied().collect::<BTreeSet<_>>();
    let sources = if sources.is_empty() { idle_sources } else { sources };
    (sources.clone(), matching.iter().filter(|action| sources.contains(&action.casting_source)).map(|action| action.event.clone()).collect())
}

fn cue(ability: &CreatureCastAbility, clips: &[StagedClip], actions: &[spell_actions::SpellAction], records: &HashMap<FormKey, &Record>, interner: &StringInterner) -> Option<Cue> {
    let (sources, events) = if ability.shout {
        (BTreeSet::from([2]), BTreeSet::new())
    } else {
        let mut sources = BTreeSet::new();
        let mut events = BTreeSet::new();
        for word in &ability.words {
            let spell = FormKey::parse(&word.source_spell, interner).ok().and_then(|key| records.get(&key))?;
            let (hand, started) = hands(spell, actions, records, interner);
            sources.extend(hand);
            events.extend(started);
        }
        (sources, events)
    };
    let linked = |clip: &StagedClip| !clip.graph_events.is_disjoint(&events);
    // Magic sets name self-delivered releases `_s_` / `self`.
    let self_cast = ability.words.first().is_some_and(|word| word.delivery == 0);
    let misdelivered = |clip: &StagedClip| self_cast != (clip.stem.contains("self") || clip.stem.contains("_s_"));
    let key = |clip: &StagedClip, time: f32| (!linked(clip), misdelivered(clip), time, clip.stem.len(), clip.stem.clone());
    let cued = clips.iter().enumerate()
        .filter_map(|(index, clip)| bridge::cast_cue(&clip.clip).filter(|(source, _)| sources.contains(source)).map(|(source, time)| (index, clip, source, time)))
        .min_by(|a, b| key(a.1, a.3).partial_cmp(&key(b.1, b.3)).unwrap_or(std::cmp::Ordering::Equal));
    if let Some((clip, _, source, time)) = cued {
        return Some(Cue { clip, source, time, synthesized: false });
    }
    // No clip cues this hand: the clip the source starts the cast with (else the family's cast/attack clip) releases at
    // its strike, else its first sound. Ranged roles come last: they are the draw and aim loops.
    let rank = |role: &str| ["cast", "shout", "attack", "power_attack", "attack_ranged"].iter().position(|candidate| *candidate == role);
    let source = *sources.first()?;
    clips.iter().enumerate()
        .filter(|(_, clip)| (linked(clip) || events.is_empty()) && rank(&clip.role).is_some() && (source == 2) == (clip.role == "shout"))
        .filter_map(|(index, clip)| {
            let hit = clip.clip.events.iter().find(|event| event.text == "Hit");
            hit.or_else(|| clip.clip.events.iter().find(|event| event.text.starts_with("Sound:")))
                .filter(|event| event.time < clip.clip.duration).map(|event| (index, clip, event.time, hit.is_none()))
        })
        .min_by_key(|(_, clip, _, no_hit)| (!linked(clip), rank(&clip.role), *no_hit, clip.stem.clone()))
        .map(|(clip, _, time, _)| Cue { clip, source, time, synthesized: true })
}

type CueCopies = HashMap<(usize, u32), String>;

/// The stem of the clip that releases the cast at `time` from `source`: the clip itself, or a copy with that cue.
fn cued_stem(clips: &[StagedClip], clip: usize, source: u32, time: f32, synthesized: bool, clip_dir: &Path, copies: &mut CueCopies) -> Result<String, ConversionError> {
    if !synthesized {
        return Ok(clips[clip].stem.clone());
    }
    if let Some(stem) = copies.get(&(clip, source)) {
        return Ok(stem.clone());
    }
    let stem = bridge::write_cue_copy(clip_dir, &clips[clip], source, time)?;
    copies.insert((clip, source), stem.clone());
    Ok(stem)
}

/// The source graph's cast rows start with a graph event. The bridge has no graph: it refused the event, and the creature
/// never cast (atronachs, draugr, hagravens). Such a row plays its release clip and ends with it, as the uncued ones do.
fn rebind_graph_casts(actor: &mut CreatureCastActor, clips: &[StagedClip], entries: &mut [BridgeCreatureEntry], clip_dir: &Path, copies: &mut CueCopies) -> Result<(), ConversionError> {
    for animation in &mut actor.animations {
        let tagged = |entry: &BridgeCreatureEntry| entry.clips.iter().any(|clip| matches!(clip.role.as_str(), "cast" | "shout") && clip.attack_event == animation.event);
        // A row without a spell of its own is a graph role this actor never casts with.
        if animation.allowed_spells.is_empty() || entries.iter().any(tagged) || actor.abilities.iter().any(|ability| ability.action.as_ref().is_some_and(|action| action.event == animation.event)) {
            continue;
        }
        let source_stem = Path::new(&animation.source_clip.replace('\\', "/")).file_stem().map(|stem| stem.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
        let Some(index) = clips.iter().position(|clip| clip.stem.eq_ignore_ascii_case(&source_stem)) else {
            continue;
        };
        let clip = &clips[index];
        let cue = bridge::cast_cue(&clip.clip).filter(|(source, _)| *source == animation.casting_source);
        let time = cue.map_or(animation.release_time, |(_, time)| time);
        let stem = cued_stem(clips, index, animation.casting_source, time, cue.is_none(), clip_dir, copies)?;
        let concentration = actor.abilities.iter().flat_map(|ability| &ability.words)
            .any(|word| word.cast_type == 2 && animation.allowed_spells.contains(&word.source_spell));
        animation.event = bridge::cast_event(&stem);
        bridge::add_cast_row(entries, &stem, &clip.set, &clip.variant, animation.voice, &animation.event);
        animation.prepare = None;
        animation.ready = None;
        animation.interrupt = None;
        animation.event_driven = false;
        animation.stop_events.clear();
        animation.observation_events.clear();
        animation.finish_event.clear();
        animation.source_clip = format!("{stem}.b21clip");
        animation.clip = stem;
        animation.release = RELEASE[animation.casting_source as usize].into();
        animation.release_time = time;
        animation.clip_duration = clip.clip.duration;
        // A stream lasts until the AI ends it, not one pass of its loop clip.
        animation.looping = concentration;
        animation.stop = None;
        animation.stop_time = None;
    }
    Ok(())
}

pub(crate) fn bind(
    actors: &mut [CreatureCastActor],
    family: &SkyrimCreatureFamilyJob,
    clips: &[StagedClip],
    entries: &mut [BridgeCreatureEntry],
    clip_dir: &Path,
    records: &HashMap<FormKey, &Record>,
    interner: &StringInterner,
) -> Result<(), ConversionError> {
    for animation in actors.iter_mut().flat_map(|actor| &mut actor.animations).filter(|animation| animation.event == "shoutStartFireball") {
        if entries.iter().any(|entry| entry.clips.iter().any(|clip| clip.attack_event == bridge::FIREBALL_RELEASE)) {
            animation.prepare = Some(bridge::FIREBALL_RELEASE.into());
        }
    }
    if clips.is_empty() {
        return Ok(());
    }
    let paths = family.inventory.behavior_paths.iter().map(|path| normalize(path)).collect::<Vec<_>>();
    let events = clips.iter().flat_map(|clip| clip.graph_events.iter().cloned()).collect::<BTreeSet<_>>();
    // An IDLE tree the lenient reader still cannot parse leaves the equip slot to pick the hand.
    let actions = spell_actions::collect(&paths, &events, records, interner, &mut Vec::new(), true).unwrap_or_default();
    let mut copies = CueCopies::new();
    for actor in actors.iter_mut() {
        rebind_graph_casts(actor, clips, entries, clip_dir, &mut copies)?;
        for ability in std::mem::take(&mut actor.uncued) {
            let Some(cue) = cue(&ability, clips, &actions, records, interner) else {
                actor.uncued.push(ability);
                continue;
            };
            let clip = &clips[cue.clip];
            let stem = cued_stem(clips, cue.clip, cue.source, cue.time, cue.synthesized, clip_dir, &mut copies)?;
            let event = bridge::cast_event(&stem);
            let voice = cue.source == 2;
            bridge::add_cast_row(entries, &stem, &clip.set, &clip.variant, voice, &event);
            let spells = ability.words.iter().map(|word| word.source_spell.clone()).collect::<Vec<_>>();
            actor.uncued_spells.retain(|line| !line.starts_with(&format!("{}:", ability.source)));
            if let Some(animation) = actor.animations.iter_mut().find(|animation| animation.event == event && !animation.looping) {
                animation.allowed_spells.extend(spells);
            } else {
                actor.animations.push(CreatureCastAnimation {
                    event,
                    prepare: None,
                    ready: None,
                    interrupt: None,
                    allowed_spells: spells,
                    event_driven: false,
                    stop_events: Vec::new(),
                    observation_events: Vec::new(),
                    finish_event: String::new(),
                    clip: stem.clone(),
                    source_clip: format!("{stem}.b21clip"),
                    voice,
                    casting_source: cue.source,
                    release: RELEASE[cue.source as usize].into(),
                    release_time: cue.time,
                    clip_duration: clip.clip.duration,
                    looping: false,
                    stop: None,
                    stop_time: None,
                });
            }
            actor.abilities.push(ability);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use havok_native::animation::bridge::b21clip;

    fn clip(stem: &str, role: &str, events: &[(f32, &str)]) -> StagedClip {
        StagedClip {
            stem: stem.into(),
            role: role.into(),
            set: "default".into(),
            variant: "normal".into(),
            graph_events: BTreeSet::new(),
            clip: b21clip::Clip {
                duration: 1.5,
                frame_count: 2,
                accumulation_root: String::new(),
                tracks: Vec::new(),
                events: events.iter().map(|(time, text)| b21clip::Event { time: *time, text: (*text).into() }).collect(),
            },
        }
    }

    fn ability(source_spell: &str, delivery: u32) -> CreatureCastAbility {
        CreatureCastAbility {
            source: source_spell.into(),
            shout: false,
            action: None,
            words: vec![CreatureCastWord {
                spell: TargetFormKey::new(0x800, "Out.esm"),
                source_spell: source_spell.into(),
                once_per_day: false,
                power_uses: Vec::new(),
                ordinal: 0,
                word_present: false,
                recovery: 0.0,
                prepare_setting: None,
                timeout_setting: None,
                cast_type: 1,
                delivery,
                duration: 0.0,
                range: 0.0,
            }],
        }
    }

    #[test]
    fn spells_pick_the_slot_hand_and_delivery_clip_or_a_synthesized_release() {
        use conv_legacy_model::ids::{SigCode, SubrecordSig};
        use conv_legacy_model::record::FieldEntry;
        let interner = StringInterner::new();
        let key = |local| FormKey { local, plugin: interner.intern("Skyrim.esm") };
        let mut spell = Record::new(SigCode(*b"SPEL"), key(0x072318));
        spell.fields.push(FieldEntry { sig: SubrecordSig(*b"ETYP"), value: FieldValue::FormKey(key(0x013F43)) });
        let records = HashMap::from([(spell.form_key, &spell)]);
        let source = spell.form_key.format(&interner);
        let clips = [
            clip("mag_rh_ff_r_release", "cast", &[(0.1, "CastFire:Right")]),
            clip("mag_lh_ff_r_release", "cast", &[(0.167, "CastFire:Left")]),
            clip("mag_lh_ff_s_release", "cast", &[(0.5, "CastFire:Left")]),
        ];
        let pick = |delivery| cue(&ability(&source, delivery), &clips, &[], &records, &interner).map(|cue| (clips[cue.clip].stem.as_str(), cue.source, cue.synthesized));
        assert_eq!(pick(0), Some(("mag_lh_ff_s_release", 0, false)));
        assert_eq!(pick(2), Some(("mag_lh_ff_r_release", 0, false)));
        let uncued = [clip("ranged_draw", "attack_ranged", &[(0.0, "Sound: Draw")]), clip("ranged_release", "attack", &[(0.0, "Sound: Release")])];
        let cue = cue(&ability(&source, 2), &uncued, &[], &records, &interner).unwrap();
        assert_eq!((uncued[cue.clip].stem.as_str(), cue.source, cue.time, cue.synthesized), ("ranged_release", 0, 0.0, true));
    }

    fn graph_cast(event: &str, stem: &str, spell: &str, release_time: f32) -> CreatureCastAnimation {
        CreatureCastAnimation {
            event: event.into(),
            prepare: Some("Spell_Release".into()),
            ready: Some("Spell_Ready".into()),
            interrupt: Some("Spell_Interrupt".into()),
            allowed_spells: vec![spell.into()],
            event_driven: true,
            stop_events: vec!["Spell_Stop".into()],
            observation_events: vec!["B21_CastBranch".into()],
            finish_event: "Idle".into(),
            clip: format!("clip_{stem}"),
            source_clip: format!("actors\\atronachflame\\animations\\{stem}.hkx"),
            voice: false,
            casting_source: 0,
            release: "MLh_SpellFire_Event".into(),
            release_time,
            clip_duration: 1.0,
            looping: false,
            stop: None,
            stop_time: None,
        }
    }

    #[test]
    fn graph_casts_play_and_end_with_a_tagged_bridge_clip() {
        let (bolt, stream) = ("07E882@Skyrim.esm", "012FCD@Skyrim.esm");
        let mut flames = ability(stream, 2);
        flames.words[0].cast_type = 2;
        let mut actor = CreatureCastActor {
            npc: TargetFormKey::new(0xFFFE28, "Out.esm"),
            race: TargetFormKey::new(0xFFFFB0, "Out.esm"),
            source_race: "0131F5@Skyrim.esm".into(),
            abilities: vec![ability(bolt, 2), flames],
            animations: vec![graph_cast("Spell_FireForget_LH", "mag_ff_lh_out", bolt, 0.2), graph_cast("Spell_Concentration_LH", "mag_con_lh_loop", stream, 0.0)],
            dropped_source_actions: Vec::new(),
            uncued_spells: Vec::new(),
            carried_spell: None,
            uncued: Vec::new(),
        };
        let clips = [clip("mag_ff_lh_out", "cast", &[(0.25, "CastFire:Left")]), clip("mag_con_lh_loop", "cast", &[])];
        let mut entries = [BridgeCreatureEntry {
            family_id: "atronach_flame".into(),
            race: "FFFFB0:Out.esm".into(),
            family_dir: "atronach_flame".into(),
            reach: 1.0,
            head_bone: String::new(),
            look_at: Vec::new(),
            look_limit: None,
            look_threshold: None,
            clips: Vec::new(),
            rests: Vec::new(),
            ground_race: None,
        }];
        let dir = tempfile::tempdir().unwrap();
        rebind_graph_casts(&mut actor, &clips, &mut entries, dir.path(), &mut CueCopies::new()).unwrap();

        let rows = entries[0].clips.iter().map(|clip| (clip.file.as_str(), clip.attack_event.as_str())).collect::<Vec<_>>();
        assert_eq!(rows, [("mag_ff_lh_out.b21clip", "B21Cast_mag_ff_lh_out"), ("mag_con_lh_loop_cast.b21clip", "B21Cast_mag_con_lh_loop_cast")]);
        let casts = actor.animations.iter().map(|a| (a.event.as_str(), a.release_time, a.clip_duration, a.looping)).collect::<Vec<_>>();
        assert_eq!(casts, [("B21Cast_mag_ff_lh_out", 0.25, 1.5, false), ("B21Cast_mag_con_lh_loop_cast", 0.0, 1.5, true)]);
        // The bridge ends a cast on any other event, and no graph is there to report the end.
        assert!(actor.animations.iter().all(|a| a.prepare.is_none() && !a.event_driven && a.finish_event.is_empty()));
        let copy = b21clip::read(&std::fs::read(dir.path().join("mag_con_lh_loop_cast.b21clip")).unwrap()).unwrap();
        assert!(bridge::cast_cue(&copy).is_some_and(|(source, time)| source == 0 && time > 0.0));
    }
}

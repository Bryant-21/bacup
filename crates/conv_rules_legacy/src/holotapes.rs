//! FNV/FO3 notes as FO4 holotapes. A `NOTE` carries its type in `DATA` (0 sound, 1 text, 2 image, 3 voice), the text or the voice
//! topic in `TNAM`, and the sound or speaker in `SNAM`. FO4 needs a `DNAM` type and an `SNAM` link to what plays:
//!
//! - Voice: a `SCEN` built like `Fallout4.esm` `DN109_GunnerHolotapeBakerSc`, on an always-running quest as `HolotapesQuest` is:
//!   one actorless `Radio` phase per source response set. FO4 plays a scene action from its `INFO`'s `ANAM` speaker, so each phase
//!   gets a topic holding one `INFO` that shares (`DNAM`) the converted line. The speaker is the line's `GetIsID` NPC, else any
//!   converted NPC with the source actor's voice type; the `GetIsID` rows are dropped.
//! - Text and image: a `TERM` built like `DrinkingBuddyRecipe_GwinnettAleTerm`, its body the note text (an image note has none in
//!   FO4, so its name). A voice note with no lines or no speaker takes this too.
//! - Sound: `SNAM` is the converted sound (`SNDR`), else a terminal page.
//!
//! Every note gets vanilla's holotape furniture (preview transform, pick-up/put-down sounds, and a model only when the source
//! note has none). `ONAM` has no FO4 field and is dropped; `XNAM` is the image note's texture.

use std::collections::BTreeMap;

use conv_core::engine::{Report, RuleFactory, RuleSet, RunContext};
use conv_core::error::ConversionError;
use conv_core::plugin::{Plugin, Rec};
use conv_core::world::{GroupKey, World};
use rustc_hash::FxHashMap;

use crate::Sig;
use crate::radio::{GET_IS_ID, INFO_AFTER_DNAM, INFO_RESPONSE, Phase, TOPIC_CHILDREN, editor_id_of, first_u32, make_scene_topic, quest_children, radio_scene, u32_at, zstring};
use crate::speech::{fo4_form, new_rec};

pub const WIRE_HOLOTAPES: RuleFactory = RuleFactory { name: "wire_legacy_holotapes", build };

const SOURCE_SOUND: u8 = 0;
const SOURCE_TEXT: u8 = 1;
const SOURCE_IMAGE: u8 = 2;
const SOURCE_VOICE: u8 = 3;
const LEGACY_GREETING_TOPIC: u32 = 0xC8;
const TYPE_SOUND: u8 = 0;
const TYPE_VOICE: u8 = 1;
const TYPE_TERMINAL: u8 = 3;

const HOLOTAPE_QUEST: &str = "B21_LotW_HolotapesQuest";
/// `HolotapesQuest`: Start Game Enabled, Starts Enabled, Run Once.
pub(crate) const ALWAYS_RUNNING_QUEST_DNAM: [u8; 12] = [0x11, 0x01, 0x00, 0x80, 0, 0, 0, 0, 0, 0, 0, 0];
const SCENE_SHOW_ALL_TEXT: u32 = 0x4;
const NO_ACTOR_ALIAS: i32 = -2;
/// `DN109_GunnerHolotapeBakerSc`'s actor behaviour flags (Death End, Combat End, Dialogue Pause).
const SCENE_ACTOR_FLAGS: u32 = 0x1A;
const TOPIC_PRIORITY: f32 = 50.0;
const INFO_AFTER_ANAM: &[Sig] = &[*b"TSCE", *b"INTV", *b"ALFA", *b"ONAM", *b"GREE", *b"TIQS", *b"NAM0", *b"INCC", *b"MODQ", *b"INAM"];

const SOM_DIALOGUE_2D_HOLOTAPE: u32 = 0x07_3265;
const PREVIEW_TRANSFORM: u32 = 0x09_95A5;
const SOUND_PICK_UP: u32 = 0x0B_BFA8;
const SOUND_PUT_DOWN: u32 = 0x0B_BFA9;
const HOLOTAPE_MODEL: &str = "Props\\Holotape_Prop.nif";
const HOLOTAPE_BOUNDS: [i16; 6] = [-3, -3, 0, 3, 3, 1];
const NOTE_ORDER: &[Sig] = &[*b"EDID", *b"VMAD", *b"OBND", *b"PTRN", *b"FULL", *b"MODL", *b"MODT", *b"MODC", *b"MODS", *b"MODF", *b"ICON", *b"YNAM", *b"ZNAM", *b"DNAM", *b"DATA", *b"SNAM", *b"PNAM"];

const TERM_BOUNDS: [i16; 6] = [-18, -52, 86, 21, 0, 135];
const TERM_MODEL: &str = "Furniture\\Terminals\\TerminalWall01.nif";
const TERM_MARKER: &str = "Markers\\MarkerWallTerminal3rdP.nif";
const TERM_KEYWORDS: [u32; 3] = [0x0A_56D7, 0x06_D5BB, 0x0C_2022];
const TERM_MARKER_PARAMS: [u8; 24] = [0, 0, 0, 0, 0, 0, 0xAC, 0xC2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xFF, 0xFF, 0xFF, 0xFF];
const TERM_ROW_DISPLAY_TEXT: u32 = 8;
const TERM_BACK_ROW: &str = "Back";

fn build(run: &RunContext<'_>) -> Result<Option<Box<dyn RuleSet>>, ConversionError> {
    let legacy = run.source_game.eq_ignore_ascii_case("fnv") || run.source_game.eq_ignore_ascii_case("fo3");
    Ok((legacy && run.target_game.eq_ignore_ascii_case("fo4")).then(|| Box::new(Rules) as Box<dyn RuleSet>))
}

struct Rules;

enum Link {
    Scene(u32),
    Terminal(u32),
    Sound(u32),
}

fn to_target(world: &World<'_>, raw: u32) -> Option<u32> {
    let own = world.target.own_index();
    world.map_source(world.source_key(raw)).filter(|fk| world.is_target_plugin(*fk)).map(|fk| (own << 24) | fk.local)
}

struct Line {
    target: Rec,
    speaker: u32,
}

fn get_is_id(rec: &Rec) -> Option<u32> {
    rec.subs.iter().find(|s| s.sig == *b"CTDA" && s.data.len() >= 16 && u16::from_le_bytes([s.data[8], s.data[9]]) == GET_IS_ID).map(|s| u32_at(&s.data, 12))
}

struct Sources<'a> {
    source: &'a Plugin,
    in_source: &'a dyn Fn(u32) -> u32,
    infos_of: FxHashMap<u32, Vec<u32>>,
    npc_for_voice: FxHashMap<u32, u32>,
}

impl Sources<'_> {
    fn voice_of(&self, world: &World<'_>, actor: u32) -> Option<u32> {
        let actor = (self.in_source)(actor);
        let rec = self.source.read(actor)?;
        let voice = if rec.sig == *b"VTYP" { actor } else { (self.in_source)(first_u32(&rec, b"VTCK")?) };
        to_target(world, voice)
    }

    /// The speaker of a line: its converted `GetIsID` NPC, else a converted NPC with the voice type of the source
    /// actor (the line's `GetIsID`, then the note's `SNAM`), so the line finds the voice folder it was written to.
    fn speaker(&self, world: &World<'_>, source_info: &Rec, target_info: &Rec, note: &Rec) -> Option<u32> {
        if let Some(npc) = get_is_id(target_info).filter(|raw| world.target_record(*raw).is_some_and(|r| r.sig == *b"NPC_")) {
            return Some(npc);
        }
        get_is_id(source_info)
            .and_then(|actor| self.voice_of(world, actor))
            .or_else(|| first_u32(note, b"SNAM").and_then(|actor| self.voice_of(world, actor)))
            .and_then(|voice| self.npc_for_voice.get(&voice).copied())
    }

    fn lines(&self, world: &World<'_>, note: &Rec) -> Vec<Line> {
        let topic = match note.first(b"TNAM") {
            Some(tnam) if tnam.len() == 4 => (self.in_source)(u32_at(tnam, 0)),
            _ => return Vec::new(),
        };
        // Every character's greetings share the GREETING topic: a tape on it plays only its speaker's.
        let only = (topic == LEGACY_GREETING_TOPIC).then(|| (self.in_source)(first_u32(note, b"SNAM").unwrap_or_default()));
        self.infos_of
            .get(&topic)
            .into_iter()
            .flatten()
            .filter_map(|&raw| {
                let source_info = self.source.read(raw)?;
                if only.is_some_and(|speaker| get_is_id(&source_info).map(self.in_source) != Some(speaker)) {
                    return None;
                }
                let target = world.target_record(to_target(world, raw)?)?;
                let speaker = self.speaker(world, &source_info, &target, note)?;
                Some(Line { target, speaker })
            })
            .collect()
    }
}

fn line_text(lines: &[Rec]) -> Vec<u8> {
    lines
        .iter()
        .flat_map(|info| info.subs.iter().filter(|s| s.sig == *b"NAM1"))
        .map(|s| s.data.split(|b| *b == 0).next().unwrap_or_default().to_vec())
        .collect::<Vec<_>>()
        .join(&b"\r\n"[..])
}

fn text_or_name(body: Vec<u8>, name: &[u8]) -> Vec<u8> {
    if body.is_empty() { name.split(|b| *b == 0).next().unwrap_or_default().to_vec() } else { body }
}

impl RuleSet for Rules {
    fn run(&self, world: &mut World<'_>) -> Report {
        let name = WIRE_HOLOTAPES.name;
        let mut report = Report::default();
        let Some(source) = world.source.clone() else {
            report.fail(name, "missing source".into());
            return report;
        };
        let Some(fallout4) = fo4_form(world, 0) else {
            report.fail(name, "target does not master Fallout4.esm".into());
            return report;
        };
        let own = source.own_index();
        let in_source = |raw: u32| ((raw >> 24).min(own) << 24) | (raw & 0x00FF_FFFF);
        let mut infos_of: FxHashMap<u32, Vec<u32>> = FxHashMap::default();
        for &raw in source.form_ids(b"INFO") {
            if let Some(topic) = source.group_path(raw).last().filter(|g| g.kind == TOPIC_CHILDREN) {
                infos_of.entry(in_source(u32::from_le_bytes(topic.label))).or_default().push(raw);
            }
        }
        let mut npc_for_voice: FxHashMap<u32, u32> = FxHashMap::default();
        let mut npcs = world.target_form_ids(b"NPC_");
        npcs.sort_unstable();
        for raw in npcs {
            if let Some(voice) = world.target_record(raw).and_then(|rec| first_u32(&rec, b"VTCK")) {
                npc_for_voice.entry(voice).or_insert(raw);
            }
        }
        let lookups = Sources { source: &source, in_source: &in_source, infos_of, npc_for_voice };

        let mut quest = None;
        let mut new_records = Vec::new();
        let mut changed = Vec::new();
        let mut counts: BTreeMap<&'static str, usize> = BTreeMap::new();
        for &raw in source.form_ids(b"NOTE") {
            let Some(mut note) = to_target(world, raw).and_then(|t| world.target_record(t)) else {
                *counts.entry("note not converted").or_default() += 1;
                continue;
            };
            let Some(source_note) = source.read(raw) else { continue };
            let note_type = source_note.first(b"DATA").and_then(|d| d.first().copied());
            let note_id = crate::source_form(world, raw);
            let label = note.first(b"EDID").map_or_else(|| format!("{raw:08X}"), editor_id_of);
            let display_name = note.first(b"FULL").or(note.first(b"EDID")).unwrap_or(&[]).to_vec();
            let text = source_note.first(b"TNAM").map(|t| t.split(|b| *b == 0).next().unwrap_or_default().to_vec()).unwrap_or_default();
            let link = match note_type {
                Some(SOURCE_VOICE) => {
                    let lines = lookups.lines(world, &source_note);
                    if lines.is_empty() {
                        *counts.entry("voice note fell back to a terminal page").or_default() += 1;
                        report.warn(name, format!("{label}: no playable lines, kept as a terminal page"));
                        let targets = lookups.infos_of.get(&(in_source)(u32_at(source_note.first(b"TNAM").filter(|t| t.len() == 4).unwrap_or(&[0; 4]), 0)));
                        let spoken: Vec<Rec> = targets.into_iter().flatten().filter_map(|&r| to_target(world, r).and_then(|t| world.target_record(t))).collect();
                        Link::Terminal(add_terminal(world, fallout4, &note_id, &label, &display_name, &text_or_name(line_text(&spoken), &display_name), &mut new_records))
                    } else {
                        let quest = *quest.get_or_insert_with(|| {
                            let id = crate::keyed_id(world, "QUST.singleton", HOLOTAPE_QUEST);
                            world.add(new_rec(b"QUST", id, vec![(b"EDID", zstring(HOLOTAPE_QUEST)), (b"DNAM", ALWAYS_RUNNING_QUEST_DNAM.to_vec()), (b"FLTR", zstring("Holotapes\\")), (b"NEXT", Vec::new()), (b"ANAM", 0u32.to_le_bytes().to_vec())]));
                            id
                        });
                        Link::Scene(add_voice_scene(world, fallout4, quest, &note_id, &label, &lines, &mut new_records))
                    }
                }
                Some(SOURCE_SOUND) => match first_u32(&source_note, b"SNAM").and_then(|s| to_target(world, in_source(s))).filter(|s| world.target_record(*s).is_some_and(|r| r.sig == *b"SNDR")) {
                    Some(sound) => Link::Sound(sound),
                    None => {
                        *counts.entry("sound note kept as a terminal page (no converted sound)").or_default() += 1;
                        Link::Terminal(add_terminal(world, fallout4, &note_id, &label, &display_name, &text_or_name(text, &display_name), &mut new_records))
                    }
                },
                Some(SOURCE_TEXT) | Some(SOURCE_IMAGE) => Link::Terminal(add_terminal(world, fallout4, &note_id, &label, &display_name, &text_or_name(text, &display_name), &mut new_records)),
                _ => {
                    *counts.entry("note type unreadable, kept as a terminal page").or_default() += 1;
                    Link::Terminal(add_terminal(world, fallout4, &note_id, &label, &display_name, &text_or_name(text, &display_name), &mut new_records))
                }
            };
            *counts
                .entry(match link {
                    Link::Scene(_) => "voice",
                    Link::Sound(_) => "sound",
                    Link::Terminal(_) => "terminal",
                })
                .or_default() += 1;
            apply_holotape(&mut note, fallout4, link);
            changed.push(note);
        }
        let added = new_records.len();
        for (record, group) in new_records {
            match group {
                Some(path) => world.add_in_group(record, path),
                None => world.add(record),
            }
        }
        report.changed(name, changed.len());
        world.commit(changed);
        report.warn(name, format!("{counts:?}"));
        if let Some(entry) = report.rules.iter_mut().find(|r| r.rule == name) {
            entry.added = added;
        }
        report
    }
}

fn set_note_field(note: &mut Rec, sig: Sig, data: &[u8]) {
    let later = NOTE_ORDER.iter().position(|s| *s == sig).map_or(&[][..], |at| &NOTE_ORDER[at + 1..]);
    note.set_or_insert_before(sig, data, later);
}

fn apply_holotape(note: &mut Rec, fallout4: u32, link: Link) {
    let (note_type, target) = match link {
        Link::Scene(raw) => (TYPE_VOICE, raw),
        Link::Terminal(raw) => (TYPE_TERMINAL, raw),
        Link::Sound(raw) => (TYPE_SOUND, raw),
    };
    set_note_field(note, *b"DNAM", &[note_type]);
    set_note_field(note, *b"SNAM", &target.to_le_bytes());
    set_note_field(note, *b"PTRN", &(fallout4 | PREVIEW_TRANSFORM).to_le_bytes());
    set_note_field(note, *b"YNAM", &(fallout4 | SOUND_PICK_UP).to_le_bytes());
    set_note_field(note, *b"ZNAM", &(fallout4 | SOUND_PUT_DOWN).to_le_bytes());
    if !note.has(b"MODL") {
        set_note_field(note, *b"MODL", &zstring(HOLOTAPE_MODEL));
        let bounds: Vec<u8> = HOLOTAPE_BOUNDS.iter().flat_map(|v| v.to_le_bytes()).collect();
        set_note_field(note, *b"OBND", &bounds);
    }
}

fn add_terminal(world: &mut World<'_>, fallout4: u32, note_id: &str, label: &str, name: &[u8], body: &[u8], added: &mut Vec<(Rec, Option<Vec<GroupKey>>)>) -> u32 {
    let raw = crate::keyed_id(world, "TERM.holotape", note_id);
    let bounds: Vec<u8> = TERM_BOUNDS.iter().flat_map(|v| v.to_le_bytes()).collect();
    let keywords: Vec<u8> = TERM_KEYWORDS.iter().flat_map(|k| (fallout4 | k).to_le_bytes()).collect();
    let mut name = name.to_vec();
    if name.last() != Some(&0) {
        name.push(0);
    }
    let mut body = body.to_vec();
    if body.last() != Some(&0) {
        body.push(0);
    }
    added.push((
        new_rec(
            b"TERM",
            raw,
            vec![
                (b"EDID", zstring(&format!("{label}_Term"))),
                (b"OBND", bounds),
                (b"WNAM", name.clone()),
                (b"FULL", name),
                (b"MODL", zstring(TERM_MODEL)),
                (b"KSIZ", (TERM_KEYWORDS.len() as u32).to_le_bytes().to_vec()),
                (b"KWDA", keywords),
                (b"PNAM", vec![0xCC, 0x4C, 0x33, 0x00]),
                (b"FNAM", vec![0, 0]),
                (b"MNAM", 0x4000_0001u32.to_le_bytes().to_vec()),
                (b"WBDT", vec![0]),
                (b"XMRK", zstring(TERM_MARKER)),
                (b"SNAM", TERM_MARKER_PARAMS.to_vec()),
                (b"BSIZ", 1u32.to_le_bytes().to_vec()),
                (b"BTXT", body),
                (b"ISIZ", 1u32.to_le_bytes().to_vec()),
                (b"ITXT", zstring(TERM_BACK_ROW)),
                (b"ANAM", (TERM_ROW_DISPLAY_TEXT as u8).to_le_bytes().to_vec()),
                (b"ITID", 1u16.to_le_bytes().to_vec()),
            ],
        ),
        None,
    ));
    raw
}

fn add_voice_scene(world: &mut World<'_>, fallout4: u32, quest: u32, note_id: &str, label: &str, lines: &[Line], added: &mut Vec<(Rec, Option<Vec<GroupKey>>)>) -> u32 {
    let mut phases = Vec::with_capacity(lines.len());
    for (index, line) in lines.iter().enumerate() {
        let topic = crate::keyed_id(world, "DIAL.holotape_line", format_args!("{note_id}|{index}"));
        let mut dial = new_rec(
            b"DIAL",
            topic,
            vec![
                (b"EDID", zstring(&format!("{label}_Line{index}"))),
                (b"PNAM", TOPIC_PRIORITY.to_le_bytes().to_vec()),
                (b"QNAM", quest.to_le_bytes().to_vec()),
                (b"DATA", vec![0; 4]),
                (b"TIFC", 1u32.to_le_bytes().to_vec()),
            ],
        );
        make_scene_topic(&mut dial);
        added.push((dial, Some(quest_children(quest))));
        let children = [quest_children(quest), vec![GroupKey { label: topic.to_le_bytes(), kind: TOPIC_CHILDREN }]].concat();
        let shares = first_u32(&line.target, b"DNAM").unwrap_or(line.target.form_id);
        let mut info = line.target.clone();
        info.form_id = crate::keyed_id(world, "INFO.holotape_line", format_args!("{note_id}|{index}"));
        info.subs.retain(|s| !INFO_RESPONSE.contains(&s.sig) && ![*b"EDID", *b"PNAM", *b"DNAM"].contains(&s.sig));
        info.subs.retain(|s| !(s.sig == *b"CTDA" && s.data.len() >= 10 && u16::from_le_bytes([s.data[8], s.data[9]]) == GET_IS_ID));
        info.set_or_insert_before(*b"DNAM", &shares.to_le_bytes(), INFO_AFTER_DNAM);
        info.set_or_insert_before(*b"ANAM", &line.speaker.to_le_bytes(), INFO_AFTER_ANAM);
        added.push((info, Some(children)));
        phases.push(Phase::Topic(topic));
    }
    let scene = crate::keyed_id(world, "SCEN.holotape", note_id);
    added.push((radio_scene(scene, &format!("{label}_Sc"), quest, NO_ACTOR_ALIAS as u32, &phases, SCENE_SHOW_ALL_TEXT, None, fallout4 | SOM_DIALOGUE_2D_HOLOTAPE, SCENE_ACTOR_FLAGS), Some(quest_children(quest))));
    scene
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use conv_core::mapper::MapperTable;
    use conv_core::plugin::Plugin;
    use std::sync::Arc;

    const OUT: &str = "FalloutNV_Out.esm";
    const OWN: u32 = 0x0100_0000;

    fn rec(sig: &Sig, form_id: u32, subs: Vec<(&Sig, Vec<u8>)>) -> Rec {
        Rec { form_version: 0, ..new_rec(sig, form_id, subs) }
    }

    fn id(raw: u32) -> Vec<u8> {
        raw.to_le_bytes().to_vec()
    }

    fn z(text: &str) -> Vec<u8> {
        zstring(text)
    }

    fn is_id_row(form: u32) -> Vec<u8> {
        let mut ctda = vec![0u8; 32];
        ctda[4..8].copy_from_slice(&1f32.to_le_bytes());
        ctda[8..10].copy_from_slice(&GET_IS_ID.to_le_bytes());
        ctda[12..16].copy_from_slice(&form.to_le_bytes());
        ctda
    }

    fn sigs(rec: &Rec) -> Vec<String> {
        rec.subs.iter().map(|s| String::from_utf8_lossy(&s.sig).into_owned()).collect()
    }

    pub(crate) fn source_plugin(records: &[Rec], topics: &[(Rec, Vec<Rec>)]) -> Plugin {
        let base = Plugin::from_records("FalloutNV.esm", &[], records).unwrap();
        let record_bytes = |rec: &Rec| {
            let payload: Vec<u8> = rec.subs.iter().flat_map(|sub| [&sub.sig[..], &(sub.data.len() as u16).to_le_bytes(), &sub.data].concat()).collect();
            [&rec.sig[..], &(payload.len() as u32).to_le_bytes(), &0u32.to_le_bytes(), &rec.form_id.to_le_bytes(), &[0; 8], &payload].concat()
        };
        let group = |label: [u8; 4], kind: u32, body: Vec<u8>| [&b"GRUP"[..], &((body.len() + 24) as u32).to_le_bytes(), &label, &kind.to_le_bytes(), &[0; 8], &body].concat();
        let dials: Vec<u8> = topics
            .iter()
            .flat_map(|(dial, infos)| [record_bytes(dial), group(dial.form_id.to_le_bytes(), TOPIC_CHILDREN as u32, infos.iter().flat_map(&record_bytes).collect())].concat())
            .collect();
        Plugin::from_bytes("FalloutNV.esm", [base.bytes().to_vec(), group(*b"DIAL", 0, dials)].concat()).unwrap()
    }

    fn world_for(source: Plugin, target: &[Rec], locals: &[u32]) -> World<'static> {
        let target = Plugin::from_records(OUT, &["Fallout4.esm"], target).unwrap();
        let map = locals.iter().map(|&local| (("FalloutNV.esm".to_string(), local), (OUT.to_string(), local))).collect();
        World::new(target, vec![], Some(Arc::new(source))).with_mapper(&MapperTable { map, ..Default::default() })
    }

    fn run(world: &mut World<'_>) -> Report {
        let run = RunContext { source_game: "fnv", target_game: "fo4", ..Default::default() };
        (WIRE_HOLOTAPES.build)(&run).unwrap().unwrap().run(world)
    }

    fn assert_holotape_furniture(note: &Rec) {
        assert_eq!(note.first(b"PTRN").unwrap(), id(PREVIEW_TRANSFORM));
        assert_eq!(note.first(b"YNAM").unwrap(), id(SOUND_PICK_UP));
        assert_eq!(note.first(b"ZNAM").unwrap(), id(SOUND_PUT_DOWN));
    }

    /// NVDLC01DogCommandNote `00DFCF`: voice, topic `00DFBB`, speaker NVDLC01Dog `001301`. Its INFO conditions on the reserved
    /// converted Dog (`51CCCF`), which no NPC_ fills, so the speaker comes from Dog's voice type.
    #[test]
    fn voice_tape_gets_a_vanilla_shaped_radio_scene_and_keeps_its_id() {
        let source_info = rec(b"INFO", 0xDFC7, vec![(b"TRDT", vec![0; 24]), (b"NAM1", z("Line spoken by the dog handler.")), (b"CTDA", is_id_row(0x1301))]);
        let source = source_plugin(
            &[
                rec(b"VTYP", 0x3572, vec![(b"EDID", z("NVDLC01CreatureUniqueGod"))]),
                rec(b"NPC_", 0x1301, vec![(b"EDID", z("NVDLC01Dog")), (b"VTCK", id(0x3572))]),
                rec(b"NOTE", 0xDFCF, vec![(b"EDID", z("NVDLC01DogCommandNote")), (b"FULL", z("Dog Command Tape")), (b"MODL", z("clutter\\holodisk\\holodisk01.nif")), (b"DATA", vec![SOURCE_VOICE]), (b"ONAM", id(0x1304)), (b"TNAM", id(0xDFBB)), (b"SNAM", id(0x1301))]),
            ],
            &[(rec(b"DIAL", 0xDFBB, vec![(b"EDID", z("NVDLC01DogDialogueBackInYourCage")), (b"DATA", vec![0, 0])]), vec![source_info])],
        );
        let target_note = rec(b"NOTE", OWN | 0xDFCF, vec![(b"EDID", z("NVDLC01DogCommandNote")), (b"OBND", vec![0; 12]), (b"FULL", z("Dog Command Tape")), (b"MODL", z("clutter\\holodisk\\holodisk01.nif")), (b"DATA", vec![0; 8]), (b"SNAM", id(OWN | 0x51CCCF))]);
        let mut world = world_for(
            source,
            &[target_note, rec(b"VTYP", OWN | 0x3572, vec![(b"EDID", z("NVDLC01CreatureUniqueGod"))]), rec(b"NPC_", OWN | 0x1111, vec![(b"EDID", z("NVDLC01God")), (b"VTCK", id(OWN | 0x3572))])],
            &[0xDFCF, 0xDFC7, 0x3572, 0x1301],
        );
        world.add_in_group(
            rec(b"INFO", OWN | 0xDFC7, vec![(b"VMAD", vec![1, 2]), (b"ENAM", vec![0; 4]), (b"TRDA", vec![0; 24]), (b"NAM1", z("Line spoken by the dog handler.")), (b"CTDA", is_id_row(OWN | 0x51CCCF))]),
            vec![GroupKey { label: *b"DIAL", kind: 0 }, GroupKey { label: (OWN | 0xDFBB).to_le_bytes(), kind: TOPIC_CHILDREN }],
        );

        let report = run(&mut world);
        assert!(report.rules.iter().all(|r| r.error.is_none()), "{report:?}");

        let note = world.target_record(OWN | 0xDFCF).unwrap();
        assert_eq!(note.first(b"DNAM").unwrap(), [TYPE_VOICE]);
        assert_eq!(note.first(b"DATA").unwrap(), [0; 8], "attributes stay value 0, weight 0");
        assert_holotape_furniture(&note);
        assert_eq!(note.first(b"MODL").unwrap(), z("clutter\\holodisk\\holodisk01.nif"), "a source model stays");
        let scene = world.target_record(first_u32(&note, b"SNAM").unwrap()).expect("SCEN");
        assert_eq!(scene.sig, *b"SCEN");
        assert_eq!(sigs(&scene), ["EDID", "FNAM", "HNAM", "NAM0", "NEXT", "NEXT", "WNAM", "HNAM", "ALID", "LNAM", "DNAM", "ANAM", "NAM0", "ALID", "INAM", "SNAM", "ENAM", "DATA", "HTID", "DMAX", "ANAM", "PNAM", "INAM", "VNAM", "XNAM"]);
        assert_eq!(scene.first(b"FNAM").unwrap(), id(SCENE_SHOW_ALL_TEXT));
        assert_eq!(scene.subs[8].data, id(NO_ACTOR_ALIAS as u32), "ALID -2");
        assert_eq!(scene.subs[10].data, id(0x1A), "actor behaviour flags");
        assert_eq!(scene.subs[11].data, 6u16.to_le_bytes(), "Radio action");
        assert_eq!(scene.first(b"DMAX").unwrap(), id(SOM_DIALOGUE_2D_HOLOTAPE));
        let topic = first_u32(&scene, b"DATA").unwrap();
        let dial = world.target_record(topic).unwrap();
        assert_eq!(sigs(&dial), ["EDID", "PNAM", "QNAM", "DATA", "SNAM", "TIFC"]);
        assert_eq!(dial.first(b"QNAM").unwrap(), scene.first(b"PNAM").unwrap(), "topic and scene share the quest");
        assert_eq!(dial.first(b"SNAM").unwrap(), b"SCEN");
        assert_eq!(dial.first(b"TIFC").unwrap(), id(1));
        let quest = world.target_record(first_u32(&scene, b"PNAM").unwrap()).unwrap();
        assert_eq!(quest.first(b"EDID").unwrap(), z(HOLOTAPE_QUEST));
        assert_eq!(sigs(&quest), ["EDID", "DNAM", "FLTR", "NEXT", "ANAM"]);
        assert_eq!(quest.first(b"DNAM").unwrap(), ALWAYS_RUNNING_QUEST_DNAM, "vanilla HolotapesQuest flags");
        let infos: Vec<Rec> = world.target_form_ids(b"INFO").into_iter().map(|raw| world.target_record(raw).unwrap()).filter(|r| r.has(b"DNAM")).collect();
        let [info] = &infos[..] else { panic!("one shared response") };
        assert_eq!(first_u32(info, b"DNAM"), Some(OWN | 0xDFC7), "shares the converted response, whose FUZ keeps the original id");
        assert_eq!(first_u32(info, b"ANAM"), Some(OWN | 0x1111), "spoken by the converted NPC with God's voice");
        assert_eq!(sigs(info), ["VMAD", "ENAM", "DNAM", "ANAM"], "no response data, no EditorID, no GetIsID row");
    }

    #[test]
    fn voice_lines_keep_each_response_speaker_and_order() {
        let line = |raw, speaker| rec(b"INFO", raw, vec![(b"TRDT", vec![0; 24]), (b"CTDA", is_id_row(speaker))]);
        let source = source_plugin(
            &[rec(b"NOTE", 0x900, vec![(b"EDID", z("Tape")), (b"DATA", vec![SOURCE_VOICE]), (b"TNAM", id(0x901))]), rec(b"NPC_", 0x902, vec![]), rec(b"NPC_", 0x903, vec![])],
            &[(rec(b"DIAL", 0x901, vec![(b"EDID", z("T"))]), vec![line(0x905, 0x903), line(0x904, 0x902)])],
        );
        let mut world = world_for(
            source,
            &[rec(b"NOTE", OWN | 0x900, vec![(b"EDID", z("Tape"))]), rec(b"NPC_", OWN | 0x902, vec![]), rec(b"NPC_", OWN | 0x903, vec![])],
            &[0x900, 0x902, 0x903, 0x904, 0x905],
        );
        for (raw, speaker) in [(0x905, 0x903), (0x904, 0x902)] {
            world.add_in_group(rec(b"INFO", OWN | raw, vec![(b"TRDA", vec![0; 24]), (b"CTDA", is_id_row(OWN | speaker))]), vec![GroupKey { label: *b"DIAL", kind: 0 }, GroupKey { label: (OWN | 0x901).to_le_bytes(), kind: TOPIC_CHILDREN }]);
        }
        run(&mut world);
        let note = world.target_record(OWN | 0x900).unwrap();
        let scene = world.target_record(first_u32(&note, b"SNAM").unwrap()).unwrap();
        assert_eq!(scene.subs.iter().filter(|s| s.sig == *b"HNAM").count(), 4, "two phases");
        let topics: Vec<u32> = scene.subs.iter().filter(|s| s.sig == *b"DATA").map(|s| u32_at(&s.data, 0)).collect();
        assert_eq!(topics.len(), 2);
        let infos: Vec<Rec> = world.target_form_ids(b"INFO").into_iter().map(|raw| world.target_record(raw).unwrap()).filter(|r| r.has(b"DNAM")).collect();
        assert_eq!(infos.len(), 2);
        assert_eq!(first_u32(&infos[0], b"DNAM"), Some(OWN | 0x905), "file order");
        assert_eq!(first_u32(&infos[0], b"ANAM"), Some(OWN | 0x903));
        assert_eq!(first_u32(&infos[1], b"ANAM"), Some(OWN | 0x902));
    }

    /// JacobstownAudioLog01 `13DBEB` plays GREETING, which holds every character's greetings.
    #[test]
    fn a_tape_on_the_greeting_topic_plays_only_its_speaker() {
        let greeting = |raw, conditions: Vec<(&Sig, Vec<u8>)>| rec(b"INFO", raw, [vec![(b"TRDT", vec![0; 24])], conditions].concat());
        let source = source_plugin(
            &[rec(b"NOTE", 0x900, vec![(b"EDID", z("Tape")), (b"DATA", vec![SOURCE_VOICE]), (b"TNAM", id(LEGACY_GREETING_TOPIC)), (b"SNAM", id(0x902))]), rec(b"NPC_", 0x902, vec![]), rec(b"NPC_", 0x903, vec![])],
            &[(rec(b"DIAL", LEGACY_GREETING_TOPIC, vec![(b"EDID", z("GREETING"))]), vec![greeting(0x904, vec![(b"CTDA", is_id_row(0x903))]), greeting(0x905, vec![(b"CTDA", is_id_row(0x902))]), greeting(0x906, vec![])])],
        );
        let mut world = world_for(
            source,
            &[rec(b"NOTE", OWN | 0x900, vec![(b"EDID", z("Tape"))]), rec(b"NPC_", OWN | 0x902, vec![]), rec(b"NPC_", OWN | 0x903, vec![])],
            &[0x900, 0x902, 0x903, 0x904, 0x905, 0x906],
        );
        for (raw, conditions) in [(0x904, vec![(b"CTDA", is_id_row(OWN | 0x903))]), (0x905, vec![(b"CTDA", is_id_row(OWN | 0x902))]), (0x906, vec![])] {
            world.add_in_group(rec(b"INFO", OWN | raw, conditions), vec![GroupKey { label: *b"DIAL", kind: 0 }, GroupKey { label: (OWN | LEGACY_GREETING_TOPIC).to_le_bytes(), kind: TOPIC_CHILDREN }]);
        }
        run(&mut world);
        let said: Vec<u32> = world.target_form_ids(b"INFO").into_iter().filter_map(|raw| first_u32(&world.target_record(raw)?, b"DNAM")).collect();
        assert_eq!(said, [OWN | 0x905]);
    }

    /// NVDLC01CasinoSecurityMemo `006371` (text): FO4 shows it as a terminal page, as `DrinkingBuddyRecipe_GwinnettAleTerm`.
    #[test]
    fn text_note_becomes_a_vanilla_shaped_terminal_page() {
        let text = "Signal unstable.\r\n\r\nAll staff stay away.\0";
        let source = source_plugin(&[rec(b"NOTE", 0x6371, vec![(b"EDID", z("NVDLC01CasinoSecurityMemo")), (b"DATA", vec![SOURCE_TEXT]), (b"TNAM", text.as_bytes().to_vec())])], &[]);
        let mut world = world_for(source, &[rec(b"NOTE", OWN | 0x6371, vec![(b"EDID", z("NVDLC01CasinoSecurityMemo")), (b"OBND", vec![0; 12]), (b"FULL", z("NVDLC01CasinoSecurityMemo")), (b"DATA", vec![0; 8])])], &[0x6371]);
        run(&mut world);
        let note = world.target_record(OWN | 0x6371).unwrap();
        assert_eq!(note.first(b"DNAM").unwrap(), [TYPE_TERMINAL]);
        assert_holotape_furniture(&note);
        assert_eq!(note.first(b"MODL").unwrap(), z(HOLOTAPE_MODEL), "a note with no model gets the holotape");
        assert_eq!(note.first(b"OBND").unwrap(), HOLOTAPE_BOUNDS.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<_>>());
        assert_eq!(sigs(&note), ["EDID", "OBND", "PTRN", "FULL", "MODL", "YNAM", "ZNAM", "DNAM", "DATA", "SNAM"], "FO4 order");
        let term = world.target_record(first_u32(&note, b"SNAM").unwrap()).expect("TERM");
        assert_eq!(term.sig, *b"TERM");
        assert_eq!(sigs(&term), ["EDID", "OBND", "WNAM", "FULL", "MODL", "KSIZ", "KWDA", "PNAM", "FNAM", "MNAM", "WBDT", "XMRK", "SNAM", "BSIZ", "BTXT", "ISIZ", "ITXT", "ANAM", "ITID"]);
        assert_eq!(term.first(b"BTXT").unwrap(), text.as_bytes());
        assert_eq!(term.first(b"WNAM").unwrap(), z("NVDLC01CasinoSecurityMemo"));
        assert_eq!(term.first(b"BSIZ").unwrap(), id(1));
        assert_eq!(term.first(b"ANAM").unwrap(), [TERM_ROW_DISPLAY_TEXT as u8]);
        assert_eq!(term.first(b"KWDA").unwrap(), TERM_KEYWORDS.iter().flat_map(|k| k.to_le_bytes()).collect::<Vec<_>>());
        {
            let source = source_plugin(
                &[rec(b"SOUN", 0x905, vec![]), rec(b"NOTE", 0x901, vec![(b"EDID", z("Heard")), (b"DATA", vec![SOURCE_SOUND]), (b"SNAM", id(0x905))]), rec(b"NOTE", 0x902, vec![(b"EDID", z("Silent")), (b"DATA", vec![SOURCE_SOUND])])],
                &[],
            );
            let mut world = world_for(source, &[rec(b"NOTE", OWN | 0x901, vec![(b"EDID", z("Heard"))]), rec(b"NOTE", OWN | 0x902, vec![(b"EDID", z("Silent"))]), rec(b"SNDR", OWN | 0x905, vec![])], &[0x901, 0x902, 0x905]);
            run(&mut world);
            let heard = world.target_record(OWN | 0x901).unwrap();
            assert_eq!((heard.first(b"DNAM").unwrap(), first_u32(&heard, b"SNAM")), (&[TYPE_SOUND][..], Some(OWN | 0x905)));
            let silent = world.target_record(OWN | 0x902).unwrap();
            assert_eq!(silent.first(b"DNAM").unwrap(), [TYPE_TERMINAL]);
        }
    }

    #[test]
    fn voice_note_without_a_playable_line_becomes_a_page_of_its_text() {
        let source = source_plugin(
            &[rec(b"NOTE", 0x900, vec![(b"EDID", z("Tape")), (b"DATA", vec![SOURCE_VOICE]), (b"TNAM", id(0x901))])],
            &[(rec(b"DIAL", 0x901, vec![(b"EDID", z("T"))]), vec![rec(b"INFO", 0x904, vec![(b"CTDA", is_id_row(0x999))])])],
        );
        let mut world = world_for(source, &[rec(b"NOTE", OWN | 0x900, vec![(b"EDID", z("Tape"))])], &[0x900, 0x904]);
        world.add_in_group(rec(b"INFO", OWN | 0x904, vec![(b"NAM1", z("Nobody hears this."))]), vec![GroupKey { label: *b"DIAL", kind: 0 }, GroupKey { label: (OWN | 0x901).to_le_bytes(), kind: TOPIC_CHILDREN }]);
        let report = run(&mut world);
        assert!(report.rules.iter().flat_map(|r| &r.warnings).any(|w| w.contains("Tape")), "{report:?}");
        let note = world.target_record(OWN | 0x900).unwrap();
        assert_eq!(note.first(b"DNAM").unwrap(), [TYPE_TERMINAL]);
        let term = world.target_record(first_u32(&note, b"SNAM").unwrap()).unwrap();
        assert_eq!(term.first(b"BTXT").unwrap(), z("Nobody hears this."));
    }
}

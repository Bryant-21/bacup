//! INFO and SCEN rules over raw subrecords. The XDI topic tail (splits, plan, DIAL counts) belongs to
//! `conv_translate::tail`.

use conv_codecs::vmad::{Object, Tail, Value, Vmad};
use conv_codecs::{Codec, Game};
use conv_translate::default::Kind;
use conv_translate::driver::Cand;
use conv_translate::site::FormKey;
use conv_translate::world::{Outcome, World};

use crate::encounter::vmad::{property, script, OBJECT_FORMAT, VERSION};
use super::conditions::{self, set_function, set_parameter_1, FO76_GET_NUM_TIMES_COMPLETED_QUEST};
use super::fields::{edit, from_fo76, key, Entry, FO76_MASTER, V};

pub const FO76_INFO_UNKNOWN_17: u32 = 1 << 17;
// FO76 ENAM is two flag words, not FO4's flags + reset hours. Bit 18 marks a one-time SPECIAL check
// ("[Charisma 3+]"-style prompts); read as FO4 reset hours, the check repeats.
pub const FO76_INFO_ONE_TIME_STAT_CHECK: u32 = 1 << 18;
const FO76_INFO_SAY_ONCE_FLAGS: u32 = FO76_INFO_UNKNOWN_17 | FO76_INFO_ONE_TIME_STAT_CHECK;
pub const FO4_INFO_SAY_ONCE: u32 = 1 << 2;
pub const SCEN_ACTION_IGNORE_FOR_COMPLETION: u32 = 1 << 19;
const SCEN_PACKAGE_ACTION_TYPE: u16 = 1;
const SCEN_RADIO_ACTION_TYPE: u16 = 6;
pub const WAYWARD_THE_PLAN_SCENE: u32 = 0x53_C89D;
pub const WAYWARD_BLUEPRINT_PACKAGE: u32 = 0x59_1664;
pub const WAYWARD_BLUEPRINT_ENTRY_ACTION: u32 = 36;
pub const SCEN_PLAYER_RESPONSE_SIGS: [[u8; 4]; 4] = [*b"PTOP", *b"NTOP", *b"NETO", *b"QTOP"];
pub const SCEN_NPC_RESPONSE_SIGS: [[u8; 4]; 4] = [*b"NPOT", *b"NNGT", *b"NNUT", *b"NQUT"];
pub const XDI_MASTER_NAME: &str = "XDI.esm";
pub const XDI_SCENE_KEYWORD_FORM_ID: u32 = 0x000800;

/// FO76 flags (a full `u32`) to FO4 flags + reset hours: FO4 reads the upper half as `ResetHours`, so a
/// leftover FO76 bit 16 became a one-hour lockout (EN05's 182051 skipped for an hour after first heard).
/// FO76's bytes 4..8 are bit masks, not hours; FO4 gets `ResetHours` 0.
fn fo4_info_flags(fo76: u32) -> u32 {
    let say_once = if fo76 & FO76_INFO_SAY_ONCE_FLAGS != 0 { FO4_INFO_SAY_ONCE } else { 0 };
    (fo76 & 0xFFFF) | say_once
}

fn translate_fo76_info_say_once_flags(e: &mut Entry) {
    let flags = match e.v() {
        V::Uint(f) => f as u32,
        V::Int(f) if f >= 0 => f as u32,
        V::Bytes(b) if b.len() >= 4 => u32::from_le_bytes(b[..4].try_into().unwrap()),
        _ => return,
    };
    let width = e.data.len().min(4);
    e.data[..width].copy_from_slice(&fo4_info_flags(flags).to_le_bytes()[..width]);
}

pub fn normalize_info_response_flags(world: &World, c: &mut Cand) -> Outcome {
    if c.rec.sig != *b"INFO" {
        return Outcome::KEEP;
    }
    let fo76 = from_fo76(world, c);
    let local = c.rec.key.local;
    edit(c, |fields| {
        gate_lc129_repeat_turnin(fo76, local, fields);
        bind_pennington_camp_direction(fo76, local, fields);
        repair_jersey_devil_hit_voice(fo76, local, fields);
        for e in fields.iter_mut().filter(|e| e.is(b"ENAM")) {
            translate_fo76_info_say_once_flags(e);
        }
    });
    Outcome::KEEP
}

// The only Jersey Devil HIT_ response requires CrDeathclaw, excluding the voice required by its owner.
fn repair_jersey_devil_hit_voice(fo76: bool, local: u32, fields: &mut [Entry]) {
    if !fo76 || local != 0x6DC8A5 {
        return;
    }
    for b in fields.iter_mut().filter(|e| e.is(b"CTDA")).filter_map(Entry::raw_mut) {
        if conditions::function(b) == Some(426)
            && conditions::parameter_1(b) == Some(0x0219CA)
            && conditions::run_on(b) == Some(conditions::RUN_ON_SUBJECT)
            && conditions::operator(b) == Some(0)
            && conditions::comparison_value(b) == Some(1.0)
        {
            set_parameter_1(b, 0x6DC8B5);
        }
    }
}

// RS01A stage 160 belongs at the end of Pennington's reply. With the Vault 76 tape already
// collected, W05 loops back to the menu without either the grant at 150 or the old scene's end.
fn bind_pennington_camp_direction(fo76: bool, local: u32, fields: &mut Vec<Entry>) {
    if local != 0x5852B6 || !fo76 || fields.iter().any(|e| e.is(b"VMAD")) {
        return;
    }
    let already_collected = fields.iter().filter(|e| e.is(b"CTDA")).filter_map(Entry::raw).any(|b| {
        conditions::function(b) == Some(14)
            && conditions::parameter_1(b) == Some(0x4E62C6)
            && conditions::run_on(b) == Some(conditions::RUN_ON_TARGET)
            && conditions::operator(b) == Some(3)
            && conditions::comparison_value(b) == Some(1.0)
    });
    if !already_collected {
        return;
    }
    let properties = vec![
        property("MyQuest", Value::Object(Object { form_id: 0x3C4C22, alias: -1, unused: 0 })),
        property("PrereqStage", Value::Int(10)),
        property("StageToSet", Value::Int(160)),
        property("TurnOffStage", Value::Int(160)),
        property("SetStageOnEnd", Value::Bool(1)),
    ];
    let binding = script("DefaultTopicInfoSetStage", properties);
    let vmad = Vmad { game: Game::Fo76, version: VERSION, object_format: OBJECT_FORMAT, scripts: vec![binding], tail: Tail::None };
    fields.insert(0, Entry::bytes(b"VMAD", &vmad.encode()));
}

fn gate_lc129_repeat_turnin(fo76: bool, local: u32, fields: &mut Vec<Entry>) {
    const FRAGMENT: &str = "Fragments:TopicInfos:TIF_LC129_TrickOrTreat_0052B653";
    if local != 0x52B653
        || !fo76
        || fields.iter().any(|e| matches!(&e.sig, b"CTDA" | b"CTDT" | b"CIS1" | b"CIS2" | b"GNAM"))
        || !fields.iter().any(|e| e.is(b"RNAM"))
        || !fields.iter().any(|e| e.is(b"ESDT") && matches!(e.v(), V::Bytes(b) if b == [255, 255, 232, 3]))
    {
        return;
    }
    let Some(payload) = fields.iter().find_map(|e| {
        if !e.is(b"VMAD") {
            return None;
        }
        let V::Bytes(bytes) = e.v() else { return None };
        esp_authoring_core::plugin_runtime::authoring::authoring_serialize::compact_vmad_payload_json(bytes, &[], FO76_MASTER, Some("INFO"))
    }) else {
        return;
    };
    let fragments = &payload["Script Fragments"];
    if fragments["Flags"].as_u64() != Some(1)
        || fragments["Script"]["ScriptName"].as_str() != Some(FRAGMENT)
        || !fragments["Fragments"].as_array().is_some_and(|entries| {
            entries.len() == 1 && entries[0]["ScriptName"].as_str() == Some(FRAGMENT) && entries[0]["FragmentName"].as_str() == Some("Fragment_Begin")
        })
    {
        return;
    }
    let mut condition = [0u8; 32];
    condition[0] = 0x20;
    set_function(&mut condition, FO76_GET_NUM_TIMES_COMPLETED_QUEST);
    set_parameter_1(&mut condition, 0x137931);
    condition[28..32].copy_from_slice(&u32::MAX.to_le_bytes());
    let insert_at = fields.iter().position(|e| e.is(b"ESDT")).unwrap();
    fields.insert(insert_at, Entry::bytes(b"CTDA", &condition));
}

pub fn strip_info_editor_id(_: &World, c: &mut Cand) -> Outcome {
    if c.rec.sig == *b"INFO" {
        edit(c, |fields| fields.retain(|e| !e.is(b"EDID")));
    }
    Outcome::KEEP
}

/// SCEN `HTID` outside a dialogue action without `DMAX` is an alias id, not a FormID; a Radio action's `HTID`
/// is its Play Sound.
pub fn normalize_scen_headtracking_aliases(_: &World, c: &mut Cand) -> Outcome {
    if c.rec.sig != *b"SCEN" {
        return Outcome::KEEP;
    }
    edit(c, |fields| headtracking_aliases_to_ids(fields));
    Outcome::KEEP
}

fn headtracking_aliases_to_ids(fields: &mut [Entry]) {
    let mut saw_topic = false;
    let mut saw_looping_max = false;
    let mut radio = false;
    for e in fields.iter_mut() {
        match &e.sig {
            b"ANAM" => {
                saw_topic = false;
                saw_looping_max = false;
                radio = e.u16() == Some(SCEN_RADIO_ACTION_TYPE);
            }
            b"DATA" => saw_topic = true,
            b"DMAX" => saw_looping_max = true,
            b"HTID" if !radio && !(saw_topic && !saw_looping_max) => {
                if let V::Fk(k) = e.v() {
                    *e = Entry::bytes(b"HTID", &(k.local & 0x00FF_FFFF).to_le_bytes());
                }
            }
            _ => {}
        }
    }
}

const SCEN_SPEAKING_ACTION_TYPES: [u16; 3] = [0, 3, 5];
const SCEN_ACTOR_OPTIONAL: u32 = 2;

/// FO76 per-player scenes cast the player alias and name the NPC who speaks in the action's `ALSO` (e.g.
/// Pennington in RS01A's 4EA1F2: `ALID` 0 = player, `ALSO` 2 = Pennington). FO4 has no override, so the
/// action's `ALID` speaks: the player is asked to say the NPC's lines and the action plays nothing.
pub fn apply_scen_speaker_overrides(world: &World, c: &mut Cand) -> Outcome {
    if c.rec.sig != *b"SCEN" || !from_fo76(world, c) {
        return Outcome::KEEP;
    }
    edit(c, |fields| speaker_overrides_to_actors(fields));
    Outcome::KEEP
}

fn speaker_overrides_to_actors(fields: &mut Vec<Entry>) {
    let (mut head, mut rows) = action_rows(std::mem::take(fields));
    let mut added = Vec::new();
    for row in &mut rows {
        let speaking = row.iter().any(|e| e.is(b"ANAM") && e.u16().is_some_and(|t| SCEN_SPEAKING_ACTION_TYPES.contains(&t)));
        let Some(speaker) = row.iter().find(|e| e.is(b"ALSO")).and_then(|e| e.raw()).filter(|b| b.len() == 4) else { continue };
        let speaker = i32::from_le_bytes(speaker.try_into().unwrap());
        let Some(actor) = row.iter_mut().find(|e| e.is(b"ALID")) else { continue };
        if !speaking || speaker < 0 || actor.u32() == Some(speaker as u32) {
            continue;
        }
        actor.write_u32(speaker as u32);
        if !added.contains(&speaker) {
            added.push(speaker);
        }
    }
    for speaker in added {
        add_scene_actor(&mut head, speaker as u32);
    }
    *fields = head;
    fields.extend(rows.into_iter().flatten());
}

fn add_scene_actor(head: &mut Vec<Entry>, alias: u32) {
    if head.iter().any(|e| e.is(b"ALID") && e.u32() == Some(alias)) {
        return;
    }
    let Some(first) = head.iter().position(|e| e.is(b"ALID")) else { return };
    let row_len = head[first + 1..].iter().take_while(|e| matches!(&e.sig, b"LNAM" | b"DNAM")).count() + 1;
    let mut row: Vec<Entry> = head[first..first + row_len].to_vec();
    row[0].write_u32(alias);
    match row.iter_mut().find(|e| e.is(b"LNAM")) {
        Some(flags) => flags.set_u32_bits(SCEN_ACTOR_OPTIONAL),
        None => row.insert(1, Entry::uint(b"LNAM", SCEN_ACTOR_OPTIONAL)),
    }
    let last = head.iter().rposition(|e| e.is(b"ALID")).unwrap();
    let at = last + 1 + head[last + 1..].iter().take_while(|e| matches!(&e.sig, b"LNAM" | b"DNAM")).count();
    head.splice(at..at, row);
}

fn action_rows(fields: Vec<Entry>) -> (Vec<Entry>, Vec<Vec<Entry>>) {
    let mut head = Vec::new();
    let mut rows: Vec<Vec<Entry>> = Vec::new();
    for e in fields {
        if e.is(b"ANAM") {
            rows.push(Vec::new());
        }
        match rows.last_mut() {
            Some(row) => row.push(e),
            None => head.push(e),
        }
    }
    (head, rows)
}

pub fn normalize_wayward_blueprint_package_completion(_: &World, c: &mut Cand) -> Outcome {
    if c.rec.sig != *b"SCEN" || c.rec.key.local != WAYWARD_THE_PLAN_SCENE {
        return Outcome::KEEP;
    }
    edit(c, |fields| {
        let (mut retained, rows) = action_rows(std::mem::take(fields));
        for row in rows {
            push_wayward_blueprint_action(row, &mut retained);
        }
        *fields = retained;
    });
    Outcome::KEEP
}

fn push_wayward_blueprint_action(mut row: Vec<Entry>, retained: &mut Vec<Entry>) {
    let is_blueprint_entry = row.iter().any(|e| e.is(b"ANAM") && e.u16() == Some(SCEN_PACKAGE_ACTION_TYPE))
        && row.iter().any(|e| e.is(b"INAM") && e.u32() == Some(WAYWARD_BLUEPRINT_ENTRY_ACTION))
        && row.iter().any(|e| e.is(b"PNAM") && e.fk_key().is_some_and(|k| k.local == WAYWARD_BLUEPRINT_PACKAGE));
    if !is_blueprint_entry {
        retained.extend(row);
        return;
    }
    if let Some(flags) = row.iter_mut().find(|e| e.is(b"FNAM")) {
        let value = flags.u32().unwrap_or(0);
        flags.write_u32(value | SCEN_ACTION_IGNORE_FOR_COMPLETION);
    } else {
        let at = row.iter().position(|e| e.is(b"SNAM")).unwrap_or(row.len());
        row.insert(at, Entry::uint(b"FNAM", SCEN_ACTION_IGNORE_FOR_COMPLETION));
    }
    retained.extend(row);
}

fn source_form_key(e: &Entry, source_plugin: u16) -> Option<Entry> {
    let raw = match e.v() {
        V::Fk(_) => return Some(e.clone()),
        V::Uint(v) => u32::try_from(v).ok()?,
        V::Int(v) => u32::try_from(v).ok()?,
        V::Bytes(b) if b.len() == 4 => u32::from_le_bytes(b.try_into().unwrap()),
        _ => return None,
    };
    Some(Entry::fk(&e.sig, FormKey { plugin: source_plugin, local: raw & 0x00FF_FFFF }))
}

fn push_scen_action_with_fo4_choices(source_plugin: u16, row: Vec<Entry>, retained: &mut Vec<Entry>) {
    let mut stripped = Vec::with_capacity(row.len());
    let mut player_topics = Vec::new();
    let mut npc_topics = Vec::new();
    for e in row {
        match &e.sig {
            b"ESCS" => player_topics.extend(source_form_key(&e, source_plugin)),
            b"ESCE" => npc_topics.extend(source_form_key(&e, source_plugin)),
            _ => stripped.push(e),
        }
    }
    if player_topics.is_empty() {
        retained.extend(stripped);
        return;
    }
    player_topics.truncate(SCEN_PLAYER_RESPONSE_SIGS.len());
    npc_topics.truncate(SCEN_NPC_RESPONSE_SIGS.len());
    let insert_at = stripped.iter().position(|e| e.is(b"DTGT")).unwrap_or(stripped.len());
    let tail = stripped.split_off(insert_at);
    retained.extend(stripped);
    for (sig, mut e) in SCEN_PLAYER_RESPONSE_SIGS.iter().zip(player_topics).chain(SCEN_NPC_RESPONSE_SIGS.iter().zip(npc_topics)) {
        e.sig = *sig;
        retained.push(e);
    }
    retained.extend(tail);
}

pub fn ensure_xdi_scene_keyword(xdi_keyword: FormKey, fields: &mut Vec<Entry>) {
    if fields.iter().any(|e| e.is(b"KWDA") && e.kind == Kind::FormId && e.fk_key() == Some(xdi_keyword)) {
        return;
    }
    fields.push(Entry::fk(b"KWDA", xdi_keyword));
    let count = fields.iter().filter(|e| e.is(b"KWDA")).count() as u32;
    if let Some(ksiz) = fields.iter_mut().find(|e| e.is(b"KSIZ")) {
        ksiz.write_u32(count);
    } else {
        let at = fields.iter().position(|e| e.is(b"KWDA")).expect("XDI KWDA was just inserted");
        fields.insert(at, Entry::uint(b"KSIZ", count));
    }
}

/// SCEN player choices: FO76's `ESCS`/`ESCE` topic lists become FO4's fixed response slots, and a scene with
/// any player choice gains the XDI scene keyword.
pub fn normalize_scen_player_dialogue_choices(world: &World, c: &mut Cand) -> Outcome {
    if c.rec.sig != *b"SCEN" {
        return Outcome::KEEP;
    }
    let source_plugin = c.rec.key.plugin;
    let xdi_keyword = key(world, XDI_MASTER_NAME, XDI_SCENE_KEYWORD_FORM_ID);
    edit(c, |fields| {
        let (mut retained, rows) = action_rows(std::mem::take(fields));
        let xdi_enabled = rows.iter().any(|row| row.iter().any(|e| e.is(b"ESCS") && source_form_key(e, source_plugin).is_some()));
        for row in rows {
            push_scen_action_with_fo4_choices(source_plugin, row, &mut retained);
        }
        *fields = retained;
        if xdi_enabled {
            ensure_xdi_scene_keyword(xdi_keyword, fields);
        }
    });
    Outcome::KEEP
}

#[cfg(test)]
mod tests {
    use super::*;

    use conv_core::plugin::Sig;

    fn alid(value: i32) -> Entry {
        Entry { sig: *b"ALID", data: value.to_le_bytes().to_vec(), kind: Kind::Int(4), sites: Vec::new() }
    }

    #[test]
    fn speaker_override_alias_speaks_and_joins_the_cast() {
        let action = |index: u32| {
            vec![Entry::bytes(b"ANAM", &[0, 0]), Entry::str(b"NAM0", ""), alid(0), Entry::bytes(b"ALSO", &2i32.to_le_bytes()), Entry::uint(b"INAM", index)]
        };
        let timer = vec![Entry::bytes(b"ANAM", &[2, 0]), alid(0), Entry::bytes(b"ALSO", &5i32.to_le_bytes())];
        let mut fields = vec![Entry::uint(b"FNAM", 0), alid(0), Entry::uint(b"LNAM", 0), Entry::uint(b"DNAM", 0)];
        fields.extend(action(1));
        fields.extend(action(2));
        fields.extend(timer);
        speaker_overrides_to_actors(&mut fields);
        let ids: Vec<(Sig, Option<u32>)> =
            fields.iter().filter(|e| matches!(&e.sig, b"ALID" | b"LNAM" | b"ANAM")).map(|e| (e.sig, e.u32().or(e.u16().map(u32::from)))).collect();
        let sig = |s: &[u8; 4]| *s;
        assert_eq!(
            ids,
            vec![
                (sig(b"ALID"), Some(0)),
                (sig(b"LNAM"), Some(0)),
                (sig(b"ALID"), Some(2)),
                (sig(b"LNAM"), Some(SCEN_ACTOR_OPTIONAL)),
                (sig(b"ANAM"), Some(0)),
                (sig(b"ALID"), Some(2)),
                (sig(b"ANAM"), Some(0)),
                (sig(b"ALID"), Some(2)),
                (sig(b"ANAM"), Some(2)),
                (sig(b"ALID"), Some(0)),
            ]
        );
        assert_eq!(fields.iter().filter(|e| e.is(b"DNAM")).count(), 2);
    }

    #[test]
    fn fo76_upper_flag_bits_never_become_fo4_reset_hours() {
        let mut e = Entry::bytes(b"ENAM", &[0x09, 0x00, 0x01, 0x00, 0, 0, 0, 0]);
        translate_fo76_info_say_once_flags(&mut e);
        assert_eq!(e.data[..4], 0x0009u32.to_le_bytes());
        let mut e = Entry::bytes(b"ENAM", &(FO76_INFO_ONE_TIME_STAT_CHECK | 1).to_le_bytes());
        translate_fo76_info_say_once_flags(&mut e);
        assert_eq!(e.data, (FO4_INFO_SAY_ONCE | 1).to_le_bytes());
    }
}

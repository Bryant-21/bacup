//! FO76 Papyrus `VMAD` rewrites (quest, alias, perk-fragment and placed-ref script bindings) and the quest
//! alias event-fill proofs built on them.

use conv_codecs::vmad::{Member, Value, Vmad};
use conv_codecs::{Codec, Game};
use conv_translate::driver::Cand;
use conv_translate::world::{Outcome, Warning, World};

use super::fields::{from_fo76, Entry, V};
use super::quests::{Rq, FO76_QUST_FRAGMENT_VERSION, QUST_ALIAS_ANCHOR_SIGS};

pub const FO76_QUEST_EVENT_SCPT: u32 = 0x5450_4353;
/// FO76's player-connect event, fired when a player joins a world. FO4 has no
/// equivalent; `B21:B21_TFA_PlayerConnectBridge` supplies it on new game and
/// every load, and the converted `B21_SMEvent_PCON` keyword carries it.
pub const FO76_QUEST_EVENT_PCON: u32 = u32::from_le_bytes(*b"PCON");
pub const FO4_QUEST_EVENT_LOCATION1: u32 = 12_620;
/// Alias event-data slots are two-character ASCII codes: `L1` 12620,
/// `P1` 12624, `R1` 12626, `R2` 12882, `R3` 13138.
pub const FO76_QUEST_EVENT_PLAYER1: u32 = 12_624;
pub const FO4_QUEST_EVENT_REFERENCE1: u32 = 12_626;
pub const FO4_QUEST_EVENT_REFERENCE2: u32 = 12_882;
pub const FO76_QUEST_EVENT_REFERENCE3: u32 = 13_138;
pub const FO4_PLAYER_REF_FORM_ID: u32 = 0x0000_14;
pub const FO76_CB00_MINE_REPAIR_FORM_ID: u32 = 0x0009_8969;
pub const FO76_VMAD_VERSION: u16 = 6;
pub const FO76_VMAD_OBJECT_FORMAT: u16 = 2;
pub const FO76_VMAD_ALIAS_VERSION: u16 = 6;
// FO4's vanilla DefaultQuestShutdownScript stops the quest 0.2 game hours after stage 10.
// FO76's same-named script is a server QuestInstance script, and none of the quests that bind
// it wants that stop (Reclamation Day, misc pointers, W05 mains died mid-quest), so strip it from all.
const FO76_DEFAULT_QUEST_SHUTDOWN_SCRIPT: &[u8] = b"DefaultQuestShutdownScript";
pub const FO76_RD01_ENC02_FORM_ID: u32 = 0x0078_F7A1;
const FO76_RD01_ENC02_SCRIPT: &[u8] = b"Raids:RD01:Enc02:QuestScript";
pub const FO76_EN07_NUKE_MASTER_FORM_ID: u32 = 0x002D_0F67;
const FO76_RD01_ENC02_DEAD_TOPIC_PROPERTIES: &[&[u8]] = &[
    b"kDifficultyMaxedTopic",
    b"kDifficultyIncreasedTopic",
    b"kEncounterStartTopic",
];

#[derive(Default)]
struct QustVmadFragmentPlayerAliases {
    player_alias_ids: Vec<u32>,
    owning_player_alias_ids: Vec<u32>,
}

struct QustVmadProperty<'a> {
    name: &'a [u8],
    property_type: u8,
    flags: u8,
    value: &'a [u8],
    raw: &'a [u8],
}

pub fn strip_fo4_shutdown_script_bindings(q: &Rq, fields: &mut [Entry]) {
    if q.fo76 {
        vmad_entries(fields, |b| strip_root_script_binding(b, FO76_DEFAULT_QUEST_SHUTDOWN_SCRIPT));
    }
}

fn vmad_entries(fields: &mut [Entry], f: impl Fn(&[u8]) -> Option<Vec<u8>>) {
    for e in fields.iter_mut().filter(|e| e.is(b"VMAD")) {
        if let Some(new) = e.raw().and_then(&f) {
            e.data = new;
        }
    }
}

fn vmad_subs(c: &mut Cand, mut f: impl FnMut(&[u8]) -> Option<Vec<u8>>) {
    for j in 0..c.rec.subs.len() {
        if c.rec.subs[j].sig == *b"VMAD" && c.kinds[j].is_bytes() && let Some(new) = f(&c.rec.subs[j].data) {
            c.rec.replace_data(j, new);
        }
    }
}

pub fn strip_rd01_enc02_dead_topic_bindings(q: &Rq, fields: &mut [Entry]) {
    if q.local & 0x00FF_FFFF == FO76_RD01_ENC02_FORM_ID && q.fo76 {
        vmad_entries(fields, |b| strip_root_script_properties(b, FO76_RD01_ENC02_SCRIPT, FO76_RD01_ENC02_DEAD_TOPIC_PROPERTIES));
    }
}

pub fn strip_en07_invalid_code_topic_bindings(q: &Rq, fields: &mut [Entry]) {
    if q.local & 0x00FF_FFFF == FO76_EN07_NUKE_MASTER_FORM_ID && q.fo76 {
        vmad_entries(fields, strip_en07_invalid_code_topics);
    }
}

pub fn strip_unpicked_struct_aliases(q: &Rq, fields: &mut [Entry]) {
    if q.fo76 {
        vmad_entries(fields, |b| drop_unpicked_struct_aliases(b, q.local & 0x00FF_FFFF));
    }
}

/// An alias nobody picked is saved as the quest itself with alias -1. FO4 reads that as a Quest, which is no
/// alias, and rejects the entire struct array: a mission lost all its enemy waves to a few unused ones.
fn drop_unpicked_struct_aliases(data: &[u8], quest: u32) -> Option<Vec<u8>> {
    let mut vmad = Vmad::parse(data, (Game::Fo76, *b"QUST"))?;
    let unpicked = |member: &Member| matches!(member.value, Value::Object(o) if o.alias == -1 && o.form_id & 0x00FF_FFFF == quest);
    let mut changed = false;
    for script in vmad.scripts_mut() {
        for property in &mut script.properties {
            let Value::StructArray(rows) = &mut property.value else { continue };
            for row in rows {
                let members = row.len();
                row.retain(|member| !unpicked(member));
                changed |= row.len() != members;
            }
        }
    }
    changed.then(|| vmad.encode())
}

fn strip_en07_invalid_code_topics(data: &[u8]) -> Option<Vec<u8>> {
    if qust_vmad_read_u16(data, 0)? != FO76_VMAD_VERSION
        || qust_vmad_read_u16(data, 2)? != FO76_VMAD_OBJECT_FORMAT
    {
        return None;
    }
    let script_count = qust_vmad_read_u16(data, 4)?;
    let mut offset = 6;
    let mut edits = Vec::new();
    for _ in 0..script_count {
        let is_master = qust_vmad_read_string(data, &mut offset)?
            .eq_ignore_ascii_case(b"EN07_NukeMasterScript");
        qust_vmad_advance(&mut offset, 1, data.len())?;
        let property_count = qust_vmad_read_u16_advance(data, &mut offset)?;
        for _ in 0..property_count {
            let is_code_data =
                qust_vmad_read_string(data, &mut offset)?.eq_ignore_ascii_case(b"CodeData");
            let property_type = qust_vmad_read_u8_advance(data, &mut offset)?;
            qust_vmad_advance(&mut offset, 1, data.len())?;
            if !is_master || !is_code_data || property_type != 17 {
                qust_vmad_skip_property_value(data, &mut offset, property_type, 2)?;
                continue;
            }
            let struct_count = qust_vmad_read_nonnegative_count(data, &mut offset)?;
            for _ in 0..struct_count {
                let count_offset = offset;
                let member_count = qust_vmad_read_nonnegative_count(data, &mut offset)?;
                let mut removed = 0;
                for _ in 0..member_count {
                    let member_start = offset;
                    let is_invalid_topic = qust_vmad_read_string(data, &mut offset)?
                        .eq_ignore_ascii_case(b"InvalidCodeTopic");
                    let member_type = qust_vmad_read_u8_advance(data, &mut offset)?;
                    qust_vmad_advance(&mut offset, 1, data.len())?;
                    qust_vmad_skip_property_value(data, &mut offset, member_type, 2)?;
                    // FO4 rejects the entire array when these unused Topics fail to bind.
                    if is_invalid_topic && member_type == 1 {
                        edits.push((member_start, offset, Vec::new()));
                        removed += 1;
                    }
                }
                if removed > 0 {
                    edits.push((
                        count_offset,
                        count_offset + 4,
                        ((member_count - removed) as u32).to_le_bytes().to_vec(),
                    ));
                }
            }
        }
    }
    if edits.is_empty() {
        return None;
    }
    edits.sort_by_key(|edit| edit.0);
    let mut repaired = data.to_vec();
    for (start, end, replacement) in edits.into_iter().rev() {
        repaired.splice(start..end, replacement);
    }
    Some(repaired)
}

fn strip_root_script_properties(
    data: &[u8],
    target_script: &[u8],
    property_names: &[&[u8]],
) -> Option<Vec<u8>> {
    let version = qust_vmad_read_u16(data, 0)?;
    let object_format = qust_vmad_read_u16(data, 2)?;
    let script_count = qust_vmad_read_u16(data, 4)? as usize;
    if version != FO76_VMAD_VERSION || object_format != FO76_VMAD_OBJECT_FORMAT {
        return None;
    }

    let mut offset = 6;
    let mut changed = false;
    let mut scripts = Vec::with_capacity(script_count);
    for _ in 0..script_count {
        let script_start = offset;
        let script_name = qust_vmad_read_string(data, &mut offset)?;
        qust_vmad_advance(&mut offset, 1, data.len())?;
        let property_count_offset = offset;
        let property_count = qust_vmad_read_u16_advance(data, &mut offset)? as usize;
        let mut retained_properties = Vec::with_capacity(property_count);
        for _ in 0..property_count {
            let property_start = offset;
            let property_name = qust_vmad_read_string(data, &mut offset)?;
            let property_type = qust_vmad_read_u8_advance(data, &mut offset)?;
            qust_vmad_advance(&mut offset, 1, data.len())?;
            qust_vmad_skip_property_value(data, &mut offset, property_type, object_format)?;
            let should_drop = script_name.eq_ignore_ascii_case(target_script)
                && property_names
                    .iter()
                    .any(|candidate| property_name.eq_ignore_ascii_case(candidate));
            if should_drop {
                changed = true;
            } else {
                retained_properties.push(&data[property_start..offset]);
            }
        }

        if retained_properties.len() == property_count {
            scripts.push(data[script_start..offset].to_vec());
            continue;
        }
        let retained_count: u16 = retained_properties.len().try_into().ok()?;
        let mut script = data[script_start..property_count_offset].to_vec();
        script.extend_from_slice(&retained_count.to_le_bytes());
        for property in retained_properties {
            script.extend_from_slice(property);
        }
        scripts.push(script);
    }
    if !changed {
        return None;
    }

    let mut stripped = data[..6].to_vec();
    for script in scripts {
        stripped.extend_from_slice(&script);
    }
    stripped.extend_from_slice(&data[offset..]);
    Some(stripped)
}

fn strip_root_script_binding(data: &[u8], script_name_to_strip: &[u8]) -> Option<Vec<u8>> {
    let version = qust_vmad_read_u16(data, 0)?;
    let object_format = qust_vmad_read_u16(data, 2)?;
    let script_count = qust_vmad_read_u16(data, 4)? as usize;
    if version != FO76_VMAD_VERSION || object_format != FO76_VMAD_OBJECT_FORMAT {
        return None;
    }

    let mut offset = 6;
    let mut retained_scripts = Vec::with_capacity(script_count);
    for _ in 0..script_count {
        let script_start = offset;
        let script_name = qust_vmad_read_script(data, &mut offset, object_format)?;
        if !script_name.eq_ignore_ascii_case(script_name_to_strip) {
            retained_scripts.push(&data[script_start..offset]);
        }
    }
    if retained_scripts.len() == script_count {
        return None;
    }

    let retained_count: u16 = retained_scripts.len().try_into().ok()?;
    let mut stripped = Vec::with_capacity(data.len());
    stripped.extend_from_slice(&data[..4]);
    stripped.extend_from_slice(&retained_count.to_le_bytes());
    for script in retained_scripts {
        stripped.extend_from_slice(script);
    }
    stripped.extend_from_slice(&data[offset..]);
    Some(stripped)
}

pub fn normalize_re_alias_vmad_properties(world: &World, c: &mut Cand) -> Outcome {
    if c.rec.sig == *b"QUST" {
        let source_quest = from_fo76(world, c).then_some(c.rec.key.local & 0x00FF_FFFF);
        vmad_subs(c, |b| normalize_re_alias_vmad_bytes(b, source_quest).filter(|n| n.as_slice() != b));
    }
    Outcome::KEEP
}

pub fn normalize_w05_quest_distance_script(world: &World, c: &mut Cand) -> Outcome {
    if c.rec.sig == *b"QUST" && matches!(c.rec.key.local & 0x00FF_FFFF, 0x40D28D | 0x54EDB9 | 0x53AF40) && from_fo76(world, c) {
        vmad_subs(c, normalize_w05_quest_distance_bytes);
    }
    Outcome::KEEP
}

fn normalize_w05_quest_distance_bytes(data: &[u8]) -> Option<Vec<u8>> {
    const SOURCE: &[u8] = b"DefaultQuestDistanceCheckScript";
    const TARGET: &[u8] = b"B21_W05QuestDistanceCheckScript";
    if qust_vmad_read_u16(data, 0)? != 6 || qust_vmad_read_u16(data, 2)? != 2 {
        return None;
    }
    let script_count = qust_vmad_read_u16(data, 4)?;
    let mut offset = 6;
    let mut replacement = None;
    for _ in 0..script_count {
        let start = offset;
        let name = qust_vmad_read_script(data, &mut offset, 2)?;
        if name.eq_ignore_ascii_case(SOURCE) {
            if replacement.is_some() {
                return None;
            }
            replacement = Some(start..start + 2 + name.len());
        }
    }
    let span = replacement?;
    let mut output = data[..span.start].to_vec();
    output.extend_from_slice(&(TARGET.len() as u16).to_le_bytes());
    output.extend_from_slice(TARGET);
    output.extend_from_slice(&data[span.end..]);
    Some(output)
}

pub fn normalize_w05_perk_fragment_vmad(world: &World, c: &mut Cand) -> Outcome {
    let local_id = c.rec.key.local & 0x00FF_FFFF;
    if c.rec.sig == *b"PERK" && matches!(local_id, 0x41B765 | 0x40483A | 0x40483B) && from_fo76(world, c) {
        vmad_subs(c, |b| normalize_w05_perk_fragment_bytes(b, local_id));
    }
    Outcome::KEEP
}

fn normalize_w05_perk_fragment_bytes(data: &[u8], local_id: u32) -> Option<Vec<u8>> {
    if qust_vmad_read_u16(data, 0)? != 6 || qust_vmad_read_u16(data, 2)? != 2 {
        return None;
    }
    let script_count = qust_vmad_read_u16(data, 4)?;
    let mut offset = 6;
    for _ in 0..script_count {
        qust_vmad_read_script(data, &mut offset, 2)?;
    }
    let version_offset = offset;
    if qust_vmad_read_u8_advance(data, &mut offset)? != 4 {
        return None;
    }
    let script = qust_vmad_read_script(data, &mut offset, 2)?;
    let script_name = std::str::from_utf8(script).ok()?.to_ascii_lowercase();
    let indices: &[u32] = match local_id {
        0x40483A | 0x40483B => &[1],
        _ => &[0],
    };
    if !script_name.starts_with("fragments:perks:prkf_w05_")
        || !script_name.ends_with(&format!("_{local_id:08x}"))
        || qust_vmad_read_u16_advance(data, &mut offset)? as usize != indices.len()
    {
        return None;
    }
    for index in indices {
        if qust_vmad_read_u32_advance(data, &mut offset)? != *index
            || qust_vmad_read_u8_advance(data, &mut offset)? != 1
            || !qust_vmad_read_string(data, &mut offset)?.eq_ignore_ascii_case(script)
            || !qust_vmad_read_string(data, &mut offset)?
                .eq_ignore_ascii_case(format!("Fragment_Entry_{index:02}").as_bytes())
        {
            return None;
        }
    }
    if data.get(offset..)? != [3, 0] {
        return None;
    }
    let mut normalized = data[..offset].to_vec();
    normalized[version_offset] = 3;
    Some(normalized)
}

fn normalize_change_location_stages(roots: &[u8], script_index: usize) -> Option<Vec<u8>> {
    use conv_codecs::{Codec, vmad::Value};

    let mut vmad = crate::encounter::vmad::parse_exact(roots, *b"QUST")?;
    let mut stages = vmad.scripts.get_mut(script_index)?.properties.iter_mut()
        .filter(|p| p.name.eq_ignore_ascii_case(b"changeLocationStages"));
    let Some(property) = stages.next() else { return Some(roots.to_vec()) };
    if stages.next().is_some() {
        return None;
    }
    let Value::StructArray(rows) = &mut property.value else { return None };
    let player_flag = |name: &[u8]| {
        name.eq_ignore_ascii_case(b"activePlayersOnly") || name.eq_ignore_ascii_case(b"AddPlayerWhenTriggered")
    };
    for row in rows {
        for member in row.iter_mut() {
            // FO4 defaults to entry, so a missed false value waits for re-entry instead of leaving the room.
            if member.name.eq_ignore_ascii_case(b"triggerOnEnterLocation") {
                member.name = b"setStageOnEnterLocation".to_vec();
            }
            if (member.name.eq_ignore_ascii_case(b"setStageOnEnterLocation") || player_flag(&member.name))
                && !matches!(member.value, Value::Bool(_))
            {
                return None;
            }
        }
        for (index, member) in row.iter().enumerate() {
            if row[..index].iter().any(|prev| prev.name.eq_ignore_ascii_case(&member.name)) {
                return None;
            }
        }
        row.retain(|member| !player_flag(&member.name));
    }
    Some(vmad.encode())
}

fn normalize_re_alias_vmad_bytes(data: &[u8], source_quest: Option<u32>) -> Option<Vec<u8>> {
    let version = qust_vmad_read_u16(data, 0)?;
    let object_format = qust_vmad_read_u16(data, 2)?;
    let script_count = qust_vmad_read_u16(data, 4)? as usize;
    if version != FO76_VMAD_VERSION || object_format != FO76_VMAD_OBJECT_FORMAT {
        return None;
    }

    let mut offset = 6;
    let mut location_script = None;
    for index in 0..script_count {
        let name = qust_vmad_read_script(data, &mut offset, object_format)?;
        if source_quest.is_some() && name.eq_ignore_ascii_case(b"DefaultQuestChangeLocationScript") {
            if location_script.is_some() {
                return None;
            }
            location_script = Some(index);
        }
    }
    let mut normalized = Vec::new();
    let mut copy_from = 0;
    if let Some(index) = location_script {
        normalized = normalize_change_location_stages(&data[..offset], index)?;
        if offset == data.len() {
            return Some(normalized);
        }
        copy_from = offset;
    }
    let fragment_version = qust_vmad_read_u8_advance(data, &mut offset)?;
    if fragment_version != FO76_QUST_FRAGMENT_VERSION {
        return None;
    }
    let fragment_count = qust_vmad_read_u16_advance(data, &mut offset)? as usize;
    let fragment_script_name = qust_vmad_read_string(data, &mut offset)?;
    if !fragment_script_name.is_empty() {
        qust_vmad_advance(&mut offset, 1, data.len())?;
        let property_count = qust_vmad_read_u16_advance(data, &mut offset)? as usize;
        for _ in 0..property_count {
            qust_vmad_skip_property(data, &mut offset, object_format)?;
        }
    }
    for _ in 0..fragment_count {
        qust_vmad_advance(&mut offset, 9, data.len())?;
        qust_vmad_read_string(data, &mut offset)?;
        qust_vmad_read_string(data, &mut offset)?;
    }

    let alias_count = qust_vmad_read_u16_advance(data, &mut offset)? as usize;
    normalized.extend_from_slice(&data[copy_from..offset]);
    for _ in 0..alias_count {
        let alias_header_start = offset;
        let alias_id = qust_vmad_read_u16(data, offset.checked_add(2)?)?;
        qust_vmad_advance(&mut offset, 8, data.len())?;
        let alias_version = qust_vmad_read_u16_advance(data, &mut offset)?;
        let alias_object_format = qust_vmad_read_u16_advance(data, &mut offset)?;
        if alias_version != FO76_VMAD_ALIAS_VERSION
            || alias_object_format != FO76_VMAD_OBJECT_FORMAT
        {
            return None;
        }
        let alias_script_count = qust_vmad_read_u16_advance(data, &mut offset)? as usize;
        normalized.extend_from_slice(&data[alias_header_start..offset]);
        for _ in 0..alias_script_count {
            normalized.extend_from_slice(&normalize_re_alias_script(
                data,
                &mut offset,
                alias_object_format,
                source_quest.map(|quest| (quest, alias_id)),
            )?);
        }
    }

    if offset != data.len() {
        return None;
    }
    if let Some(owner) = source_quest {
        repair_encounter_registration(owner, &mut normalized);
        order_mischief_pyres(owner, &mut normalized);
    }
    Some(normalized)
}

/// Mischief Night's later pyres hang on an enable parent, so FO4 refuses to disable them and the player could light the
/// next one before the current area was done.
fn order_mischief_pyres(owner: u32, data: &mut Vec<u8>) {
    use conv_codecs::vmad::{Fragments, Tail, Value};
    use conv_codecs::Codec;

    if owner != 0x77FA14 {
        return;
    }
    let Some(mut vmad) = crate::encounter::vmad::parse_exact(data, *b"QUST") else { return };
    let Tail::Fragments(Fragments::Quest(block)) = &mut vmad.tail else { return };
    for alias in &mut block.aliases {
        let area_done = match alias.object.alias {
            16 => 290,
            17 => 390,
            18 => 490,
            _ => continue,
        };
        for script in alias.scripts.iter_mut().filter(|s| s.name.eq_ignore_ascii_case(b"DefaultAliasOnActivate")) {
            script.properties.push(crate::encounter::vmad::property("PrereqStage", Value::Int(area_done)));
        }
    }
    *data = vmad.encode();
}

fn repair_encounter_registration(owner: u32, data: &mut Vec<u8>) {
    use conv_codecs::vmad::{Fragments, Tail, Value};
    use conv_codecs::Codec;

    if !matches!(owner, 0x3337E7 | 0x333853 | 0x35EBED | 0x37E132 | 0x38EB1C | 0x48F8C1..=0x48F8C6
        | 0x58CEA8 | 0x58CEB0 | 0x5C5497 | 0x5C7186 | 0x5C751B)
    {
        return;
    }
    let Some(mut vmad) = crate::encounter::vmad::parse_exact(data, *b"QUST") else { return };
    let Tail::Fragments(Fragments::Quest(block)) = &mut vmad.tail else { return };
    let Some(root) = vmad.scripts.iter_mut().find(|s| s.name.eq_ignore_ascii_case(b"REScript")) else { return };
    let has_groups = root.properties.iter().any(|p| p.name.eq_ignore_ascii_case(b"DeadCountGroups"));
    root.properties.retain(|p| match owner {
        // Kora's corpse and bag have no independent stop event.
        0x3337E7 => !(p.name.eq_ignore_ascii_case(b"StopQuestWhenAliasesUnloaded") && p.value == Value::Bool(0)),
        // A one-slot array skips REScript's allocation even though both collections register.
        0x35EBED => !(p.name.eq_ignore_ascii_case(b"RegisteredCollectionAliases")
            && matches!(&p.value, Value::ObjectArray(a) if a.len() == 1 && a[0].alias == 16)),
        _ => true,
    });
    for alias in &mut block.aliases {
        let key = (owner, alias.object.alias);
        let prop = match key {
            (0x38EB1C, 16) => {
                // RE_ObjectCMB02's corpse is an ALCS collection even with a maximum fill of one.
                if let [script] = alias.scripts.as_mut_slice() && script.name.eq_ignore_ascii_case(b"REAliasScript") {
                    script.name = b"RECollectionAliasScript".to_vec();
                }
                continue;
            }
            (0x35EBED, 14 | 21) | (0x58CEA8 | 0x58CEB0, 59) => b"StartsDead".as_slice(),
            (0x333853, 16) | (0x37E132, 16 | 18 | 19) | (0x48F8C1..=0x48F8C6, 14)
            | (0x5C5497 | 0x5C7186 | 0x5C751B, 20..=22) if !has_groups => b"TrackDeath".as_slice(),
            _ => continue,
        };
        for script in &mut alias.scripts {
            if is_re_alias_script_name(&script.name) {
                // OnLoad kills actors only. OnDeath indexes the optional group array without a bounds check.
                script.properties.retain(|p| !(p.name.eq_ignore_ascii_case(prop) && p.value == Value::Bool(1)));
            }
        }
    }
    *data = vmad.encode();
}

#[test]
fn encounter_registration_preserves_actor_deaths_and_bound_groups() {
    use crate::encounter::vmad::{property, script};
    use conv_codecs::vmad::{Fragments, Object, QuestAlias, QuestFragments, Tail, Value, Vmad};
    use conv_codecs::{Codec, Game};

    let reference = |alias| Object { form_id: 0x35EBED, alias, unused: 0 };
    let binding = |root, alias, properties| {
        let entry = QuestAlias {
            object: reference(alias), version: 6, object_format: 2,
            scripts: vec![script("REAliasScript", properties)],
        };
        let block = QuestFragments {
            version: 4, script: script("", vec![]), fragments: vec![], aliases: vec![entry],
        };
        Vmad {
            game: Game::Fo4, version: 6, object_format: 2, scripts: vec![script("rescript", root)],
            tail: Tail::Fragments(Fragments::Quest(block)),
        }.encode()
    };
    let apply = |source: &[u8], owner| normalize_re_alias_vmad_bytes(source, Some(owner)).unwrap();
    let slot = property("RegisteredCollectionAliases", Value::ObjectArray(vec![reference(16)]));
    let dead = property("StartsDead", Value::Bool(1));
    let egg = binding(vec![slot], 14, vec![dead.clone()]);
    assert_eq!(apply(&egg, 0x35EBED), binding(vec![], 14, vec![]));
    let corpse = binding(vec![], 18, vec![dead]);
    assert_eq!(apply(&corpse, 0x35EBED), corpse);
    let track = property("TrackDeath", Value::Bool(1));
    let unbound = binding(vec![], 18, vec![track.clone()]);
    assert_eq!(apply(&unbound, 0x37E132), binding(vec![], 18, vec![]));
    let groups = property("DeadCountGroups", Value::StructArray(vec![vec![]]));
    let bound = binding(vec![groups], 18, vec![track]);
    assert_eq!(apply(&bound, 0x37E132), bound);
    let pyre = |properties| {
        let mut quest = Vmad::parse(&binding(vec![], 17, vec![]), (Game::Fo4, *b"QUST")).unwrap();
        let Tail::Fragments(Fragments::Quest(block)) = &mut quest.tail else { unreachable!() };
        block.aliases[0].scripts = vec![script("DefaultAliasOnActivate", properties)];
        quest.encode()
    };
    let stage = property("StageToSet", Value::Int(400));
    assert_eq!(apply(&pyre(vec![stage.clone()]), 0x77FA14), pyre(vec![stage, property("PrereqStage", Value::Int(390))]));
    let kora = binding(vec![property("StopQuestWhenAliasesUnloaded", Value::Bool(0))], 17, vec![]);
    assert_eq!(apply(&kora, 0x3337E7), binding(vec![], 17, vec![]));
    assert_eq!(apply(&kora, 0x4F946F), kora);
}

fn normalize_re_alias_script(
    data: &[u8],
    offset: &mut usize,
    object_format: u16,
    source_alias: Option<(u32, u16)>,
) -> Option<Vec<u8>> {
    let script_start = *offset;
    let script_name = qust_vmad_read_string(data, offset)?;
    qust_vmad_advance(offset, 1, data.len())?;
    let property_count_offset = *offset;
    let property_count = qust_vmad_read_u16_advance(data, offset)? as usize;

    let mut properties = Vec::with_capacity(property_count);
    for _ in 0..property_count {
        let property_start = *offset;
        let property_name = qust_vmad_read_string(data, offset)?;
        let property_type = qust_vmad_read_u8_advance(data, offset)?;
        let flags = qust_vmad_read_u8_advance(data, offset)?;
        let value_start = *offset;
        qust_vmad_skip_property_value(data, offset, property_type, object_format)?;
        properties.push(QustVmadProperty {
            name: property_name,
            property_type,
            flags,
            value: &data[value_start..*offset],
            raw: &data[property_start..*offset],
        });
    }

    if script_name.eq_ignore_ascii_case(b"DefaultShowMessageOnActivateAlias") {
        let mut normalized = Vec::new();
        qust_vmad_write_string(&mut normalized, b"B21_ShowMessageOnActivateAlias")?;
        normalized.extend_from_slice(&data[property_count_offset - 1..*offset]);
        return Some(normalized);
    }

    let repair_clue_cutoff = match source_alias {
        Some((0x003F_28C3, 22..=24)) => script_name.eq_ignore_ascii_case(b"DefaultAliasOnRead"),
        Some((0x003F_28C3, 0)) => [
            b"DefaultAliasInventoryManagementC".as_slice(),
            b"DefaultAliasInventoryManagementD".as_slice(),
            b"DefaultAliasInventoryManagementE".as_slice(),
        ]
        .iter()
        .any(|name| script_name.eq_ignore_ascii_case(name)),
        _ => false,
    };
    if repair_clue_cutoff {
        let mut normalized = data[script_start..property_count_offset + 2].to_vec();
        for property in &properties {
            normalized.extend_from_slice(property.raw);
            if property.name.eq_ignore_ascii_case(b"TurnOffStage")
                && property.property_type == 3
                && property.value == 430_i32.to_le_bytes()
            {
                // Wrong-password stages 431/432 must not disable unread clues.
                let value_start = normalized.len() - 4;
                normalized[value_start..].copy_from_slice(&449_i32.to_le_bytes());
            }
        }
        return Some(normalized);
    }

    if !is_re_alias_script_name(script_name) {
        if let Some((source_name, target_name)) = default_alias_player_filter(script_name) {
            let has_target = properties
                .iter()
                .any(|property| property.name.eq_ignore_ascii_case(target_name));
            let requires_item = script_name.eq_ignore_ascii_case(b"DefaultAliasOnActivate")
                && properties.iter().any(|property| {
                    property.name.eq_ignore_ascii_case(b"ItemRequired")
                        && property.property_type == 1
                });
            let mut normalized = if requires_item {
                let mut header = Vec::new();
                qust_vmad_write_string(&mut header, b"B21_ActivateAliasWithRequiredItem")?;
                header.push(data[property_count_offset - 1]);
                header
            } else {
                data[script_start..property_count_offset].to_vec()
            };
            let mut output_properties = Vec::new();
            let mut output_count = 0_u16;
            for property in &properties {
                if property.name.eq_ignore_ascii_case(source_name) && property.property_type == 3 {
                    let mode = i32::from_le_bytes(property.value.try_into().ok()?);
                    // Source modes: 0 any, 1 player, 2 active player and team, 3 active
                    // player. Every -1 in the master pairs with an alias allow-list,
                    // which FO4 ignores while the player filter is on.
                    if (-1..=3).contains(&mode) {
                        if !has_target {
                            qust_vmad_write_string(&mut output_properties, target_name)?;
                            output_properties.extend_from_slice(&[
                                5,
                                property.flags,
                                u8::from(mode > 0),
                            ]);
                            output_count += 1;
                        }
                        continue;
                    }
                }
                output_properties.extend_from_slice(property.raw);
                output_count += 1;
            }
            if source_alias == Some((0x0047_8DD3, 111))
                && script_name.eq_ignore_ascii_case(b"DefaultAliasOnActivate")
                && !requires_item
                && properties.iter().any(|property| {
                    property.name.eq_ignore_ascii_case(b"StageToSet")
                        && property.property_type == 3
                        && property.value == 700_i32.to_le_bytes()
                })
                && !properties.iter().any(|property| property.name.eq_ignore_ascii_case(b"PrereqStage"))
            {
                // The wolf head requires the Strange Bone. TurnOffStage 750 would also reject stage 5005.
                qust_vmad_write_string(&mut output_properties, b"PrereqStage")?;
                output_properties.extend_from_slice(&[3, 1]);
                output_properties.extend_from_slice(&5005_i32.to_le_bytes());
                output_count += 1;
            }
            if source_alias == Some((0x0042_F31B, 40))
                && script_name.eq_ignore_ascii_case(b"DefaultAliasOnContainerChangedTo")
                && properties.iter().any(|property| {
                    property.name.eq_ignore_ascii_case(b"StageToSet")
                        && property.property_type == 3
                        && property.value == 5200_i32.to_le_bytes()
                })
                && properties.iter().any(|property| {
                    property.name.eq_ignore_ascii_case(b"PrereqStage")
                        && property.property_type == 3
                        && property.value == 5100_i32.to_le_bytes()
                })
                && !properties
                    .iter()
                    .any(|property| property.name.eq_ignore_ascii_case(b"TurnOffStage"))
            {
                // A chem pickup after the deadline must not turn failure into success.
                qust_vmad_write_string(&mut output_properties, b"TurnOffStage")?;
                output_properties.extend_from_slice(&[3, 1]);
                output_properties.extend_from_slice(&5300_i32.to_le_bytes());
                output_count += 1;
            }
            normalized.extend_from_slice(&output_count.to_le_bytes());
            normalized.extend_from_slice(&output_properties);
            return Some(normalized);
        }
        return Some(data[script_start..*offset].to_vec());
    }

    let mut track_death_value = false;
    let mut track_death_flags = None;
    let mut track_death_count = 0;
    let mut has_track_on_dying = false;
    for property in &properties {
        let is_track_death = property.name.eq_ignore_ascii_case(b"TrackDeath");
        let is_track_on_dying = property.name.eq_ignore_ascii_case(b"TrackOnDying");
        if property.property_type == 5 && (is_track_death || is_track_on_dying) {
            track_death_value |= property.value.first().copied().unwrap_or(0) != 0;
            track_death_flags.get_or_insert(property.flags);
            track_death_count += 1;
            has_track_on_dying |= is_track_on_dying;
        }
    }

    let mut retained = Vec::with_capacity(properties.len());
    let mut emitted_track_death = false;
    for property in &properties {
        let is_track_death = property.name.eq_ignore_ascii_case(b"TrackDeath");
        let is_track_on_dying = property.name.eq_ignore_ascii_case(b"TrackOnDying");
        if property.property_type == 5 && (is_track_death || is_track_on_dying) {
            if emitted_track_death {
                continue;
            }
            emitted_track_death = true;
            if !has_track_on_dying && track_death_count == 1 {
                retained.push(property.raw.to_vec());
            } else {
                let mut translated = Vec::new();
                qust_vmad_write_string(&mut translated, b"TrackDeath")?;
                translated.push(5);
                translated.push(track_death_flags?);
                translated.push(u8::from(track_death_value));
                retained.push(translated);
            }
            continue;
        }

        if re_alias_fo4_property_type(property.name) == Some(property.property_type) {
            retained.push(property.raw.to_vec());
        }
    }

    let retained_count: u16 = retained.len().try_into().ok()?;
    let mut normalized = data[script_start..property_count_offset].to_vec();
    normalized.extend_from_slice(&retained_count.to_le_bytes());
    for property in retained {
        normalized.extend_from_slice(&property);
    }
    Some(normalized)
}

fn default_alias_player_filter(script_name: &[u8]) -> Option<(&'static [u8], &'static [u8])> {
    if script_name.eq_ignore_ascii_case(b"DefaultAliasOnHit") {
        Some((b"PlayerHitType", b"PlayerHitOnly"))
    } else if script_name.eq_ignore_ascii_case(b"DefaultAliasOnOpen") {
        Some((b"PlayerActivateType", b"PlayerTriggerOnly"))
    } else if script_name.eq_ignore_ascii_case(b"DefaultAliasOnActivate") {
        Some((b"PlayerActivateType", b"PlayerActivateOnly"))
    } else if script_name.eq_ignore_ascii_case(b"DefaultAliasOnContainerChangedTo") {
        Some((b"PlayerPickupType", b"PlayerPickupOnly"))
    } else if script_name.eq_ignore_ascii_case(b"DefaultAliasOnTriggerEnter")
        // Declaration-only FO76 children of FO4's stock trigger script.
        || script_name.eq_ignore_ascii_case(b"DefaultAliasOnTriggerEnterA")
        || script_name.eq_ignore_ascii_case(b"DefaultAliasOnTriggerEnterB")
        || script_name.eq_ignore_ascii_case(b"DefaultAliasOnTriggerLeave")
    {
        Some((b"PlayerTriggerType", b"PlayerTriggerOnly"))
    } else {
        None
    }
}

fn is_re_alias_script_name(script_name: &[u8]) -> bool {
    script_name.eq_ignore_ascii_case(b"REAliasScript")
        || script_name.eq_ignore_ascii_case(b"RECollectionAliasScript")
}

fn re_alias_fo4_property_type(property_name: &[u8]) -> Option<u8> {
    if property_name.eq_ignore_ascii_case(b"OnHitFaction") {
        Some(1)
    } else if property_name.eq_ignore_ascii_case(b"GroupIndex")
        || property_name.eq_ignore_ascii_case(b"OnHitStage")
    {
        Some(3)
    } else if property_name.eq_ignore_ascii_case(b"IgnoreForCleanup")
        || property_name.eq_ignore_ascii_case(b"RegisterAlias")
        || property_name.eq_ignore_ascii_case(b"StartsDead")
    {
        Some(5)
    } else {
        None
    }
}

fn qust_vmad_write_string(output: &mut Vec<u8>, value: &[u8]) -> Option<()> {
    let len: u16 = value.len().try_into().ok()?;
    output.extend_from_slice(&len.to_le_bytes());
    output.extend_from_slice(value);
    Some(())
}

/// Script-event `Reference3` is FO76's triggering player: 762 of the 764 aliases that fill from it
/// are player aliases. The other two (`Attacker`, `MTNS02_WendigoAlias`) are why the alias name, not
/// the slot alone, is the proof.
fn qust_player_named_reference3_alias_ids(fields: &[Entry]) -> Vec<u32> {
    let mut alias_ids = Vec::new();
    let (mut current_alias_id, mut player_named) = (None, false);
    for (index, entry) in fields.iter().enumerate() {
        if QUST_ALIAS_ANCHOR_SIGS.contains(&entry.sig) {
            current_alias_id = entry.is(b"ALST").then(|| entry.u32()).flatten();
            player_named = false;
        } else if entry.is(b"ALID") {
            player_named = alias_name_is_player(entry);
        } else if let Some(alias_id) = current_alias_id
            && player_named
            && entry.is(b"ALFE")
            && entry.u32() == Some(FO76_QUEST_EVENT_SCPT)
            && fields.get(index + 1).is_some_and(|next| next.is(b"ALFD") && next.u32() == Some(FO76_QUEST_EVENT_REFERENCE3))
            && !alias_ids.contains(&alias_id)
        {
            alias_ids.push(alias_id);
        }
    }
    alias_ids
}

fn alias_name_is_player(entry: &Entry) -> bool {
    let (V::Str(name) | V::Bytes(name)) = entry.v() else { return false };
    let compact: Vec<u8> = name.iter().filter(|c| !matches!(c, b'_' | b' ' | b'-' | 0)).map(u8::to_ascii_lowercase).collect();
    compact.ends_with(b"player") || compact.ends_with(b"players") || compact == b"playeralias" || compact == b"playerref"
}

pub fn qust_vmad_player_event_consumer_alias_ids(fields: &[Entry]) -> Vec<u32> {
    let mut alias_ids = qust_player_named_reference3_alias_ids(fields);
    let Some(bytes) = single_raw_vmad(fields) else {
        return alias_ids;
    };
    for alias_id in parse_qust_vmad_player_event_consumer_alias_ids(bytes).unwrap_or_default() {
        if !alias_ids.contains(&alias_id) {
            alias_ids.push(alias_id);
        }
    }
    alias_ids
}

fn single_raw_vmad(fields: &[Entry]) -> Option<&[u8]> {
    let mut vmads = fields.iter().filter(|e| e.is(b"VMAD"));
    let vmad = vmads.next()?;
    if vmads.next().is_some() {
        return None;
    }
    vmad.raw()
}

pub fn qust_vmad_remove_players_alias_ids(q: &Rq, fields: &[Entry]) -> Vec<u32> {
    let Some(bytes) = single_raw_vmad(fields) else {
        return Vec::new();
    };
    let mut alias_ids = parse_qust_vmad_remove_players_alias_ids(bytes).unwrap_or_default();
    let fragment_aliases = parse_qust_vmad_fragment_player_alias_ids(bytes, q.local).unwrap_or_default();
    for alias_id in fragment_aliases.player_alias_ids {
        if !alias_ids.contains(&alias_id) {
            alias_ids.push(alias_id);
        }
    }
    for alias_id in fragment_aliases.owning_player_alias_ids {
        if qust_alias_is_owning_player_scpt_reference3(fields, alias_id) && !alias_ids.contains(&alias_id) {
            alias_ids.push(alias_id);
        }
    }
    alias_ids
}

fn parse_qust_vmad_fragment_player_alias_ids(
    data: &[u8],
    quest_form_id: u32,
) -> Option<QustVmadFragmentPlayerAliases> {
    let version = qust_vmad_read_u16(data, 0)?;
    let object_format = qust_vmad_read_u16(data, 2)?;
    let script_count = qust_vmad_read_u16(data, 4)? as usize;
    if version != FO76_VMAD_VERSION || object_format != FO76_VMAD_OBJECT_FORMAT {
        return None;
    }

    let mut offset = 6;
    for _ in 0..script_count {
        qust_vmad_read_script(data, &mut offset, object_format)?;
    }

    let fragment_version = qust_vmad_read_u8_advance(data, &mut offset)?;
    if fragment_version != FO76_QUST_FRAGMENT_VERSION {
        return None;
    }
    let _fragment_count = qust_vmad_read_u16_advance(data, &mut offset)?;
    let fragment_script_name = qust_vmad_read_string(data, &mut offset)?;
    if fragment_script_name.is_empty() {
        return Some(QustVmadFragmentPlayerAliases::default());
    }

    qust_vmad_advance(&mut offset, 1, data.len())?;
    let property_count = qust_vmad_read_u16_advance(data, &mut offset)? as usize;
    let mut aliases = QustVmadFragmentPlayerAliases::default();
    for _ in 0..property_count {
        let property_name = qust_vmad_read_string(data, &mut offset)?;
        let property_type = qust_vmad_read_u8_advance(data, &mut offset)?;
        qust_vmad_advance(&mut offset, 1, data.len())?;
        let is_player_alias = property_name.eq_ignore_ascii_case(b"Alias_Player")
            || property_name.eq_ignore_ascii_case(b"Alias_currentPlayer");
        let is_owning_player_alias = property_name.eq_ignore_ascii_case(b"Alias_owningPlayer");
        if property_type == 1 && (is_player_alias || is_owning_player_alias) {
            let alias_offset = offset.checked_add(2)?;
            let alias_id = i16::from_le_bytes(
                data.get(alias_offset..alias_offset.checked_add(2)?)?
                    .try_into()
                    .ok()?,
            );
            let form_id_offset = offset.checked_add(4)?;
            let form_id = u32::from_le_bytes(
                data.get(form_id_offset..form_id_offset.checked_add(4)?)?
                    .try_into()
                    .ok()?,
            );
            qust_vmad_advance(&mut offset, 8, data.len())?;
            if alias_id >= 0 {
                let alias_id = alias_id as u32;
                if is_player_alias {
                    aliases.player_alias_ids.push(alias_id);
                } else if form_id == quest_form_id {
                    aliases.owning_player_alias_ids.push(alias_id);
                }
            }
        } else {
            qust_vmad_skip_property_value(data, &mut offset, property_type, object_format)?;
        }
    }
    Some(aliases)
}

fn qust_alias_is_owning_player_scpt_reference3(fields: &[Entry], alias_id: u32) -> bool {
    let mut current_alias_id = None;
    let mut has_owning_player_name = false;
    let mut has_scpt_reference3_fill = false;
    for (index, entry) in fields.iter().enumerate() {
        if QUST_ALIAS_ANCHOR_SIGS.contains(&entry.sig) {
            if current_alias_id == Some(alias_id) && has_owning_player_name && has_scpt_reference3_fill {
                return true;
            }
            current_alias_id = entry.is(b"ALST").then(|| entry.u32()).flatten();
            has_owning_player_name = false;
            has_scpt_reference3_fill = false;
        } else if current_alias_id == Some(alias_id) {
            if entry.is(b"ALID") {
                has_owning_player_name = entry.zstr_is_ci("owningPlayer");
            } else if entry.is(b"ALFE") {
                has_scpt_reference3_fill = entry.u32() == Some(FO76_QUEST_EVENT_SCPT)
                    && fields.get(index + 1).is_some_and(|next| next.is(b"ALFD") && next.u32() == Some(FO76_QUEST_EVENT_REFERENCE3));
            }
        }
    }
    current_alias_id == Some(alias_id) && has_owning_player_name && has_scpt_reference3_fill
}

pub fn qust_reference1_event_alias_ids(q: &Rq, fields: &[Entry]) -> Vec<u32> {
    if qust_is_cb00_mine_repair(q, fields) { vec![0] } else { Vec::new() }
}

pub fn qust_event_alias_rewrites_to_reference1(
    alias_id: u32,
    event: u32,
    event_data: u32,
    reference1_alias_ids: &[u32],
) -> bool {
    event == FO76_QUEST_EVENT_SCPT
        && event_data == FO76_QUEST_EVENT_REFERENCE3
        && reference1_alias_ids.contains(&alias_id)
}

/// FO4's Script Event carries the same `Reference1`/`Reference2` slots, and the ported `SendStoryEvent(akLoc,
/// akRef1, akRef2, ...)` calls keep FO76's argument order.
pub fn qust_event_alias_is_proven(event: u32, event_data: u32) -> bool {
    event == FO76_QUEST_EVENT_SCPT && matches!(event_data, FO4_QUEST_EVENT_REFERENCE1 | FO4_QUEST_EVENT_REFERENCE2)
}

pub fn qust_location_event_alias_is_proven(event: u32, event_data: u32) -> bool {
    event == FO76_QUEST_EVENT_SCPT && event_data == FO4_QUEST_EVENT_LOCATION1
}

fn qust_alias_has_name(fields: &[Entry], alias_id: u32, expected: &str) -> bool {
    let mut current_alias_id = None;
    for entry in fields {
        if QUST_ALIAS_ANCHOR_SIGS.contains(&entry.sig) {
            current_alias_id = entry.is(b"ALST").then(|| entry.u32()).flatten();
        } else if current_alias_id == Some(alias_id) && entry.is(b"ALID") {
            return entry.zstr_is_ci(expected);
        }
    }
    false
}

fn qust_is_cb00_mine_repair(q: &Rq, fields: &[Entry]) -> bool {
    q.local == FO76_CB00_MINE_REPAIR_FORM_ID && qust_alias_has_name(fields, 0, "Player") && qust_alias_has_name(fields, 1, "MINE")
}

// FO76 fills this script's multiplayer participant aliases from Story Manager
// event data. In single-player FO4, its playerAliases property is the proof that
// those aliases should resolve to PlayerRef instead.
pub fn parse_qust_vmad_remove_players_alias_ids(data: &[u8]) -> Option<Vec<u32>> {
    let version = qust_vmad_read_u16(data, 0)?;
    let object_format = qust_vmad_read_u16(data, 2)?;
    let script_count = qust_vmad_read_u16(data, 4)? as usize;
    if version != FO76_VMAD_VERSION || object_format != FO76_VMAD_OBJECT_FORMAT {
        return None;
    }

    let mut offset = 6;
    let mut alias_ids = Vec::new();
    for _ in 0..script_count {
        let script_name = qust_vmad_read_string(data, &mut offset)?;
        qust_vmad_advance(&mut offset, 1, data.len())?;
        let property_count = qust_vmad_read_u16_advance(data, &mut offset)? as usize;
        for _ in 0..property_count {
            let property_name = qust_vmad_read_string(data, &mut offset)?;
            let property_type = qust_vmad_read_u8_advance(data, &mut offset)?;
            qust_vmad_advance(&mut offset, 1, data.len())?;
            if script_name.eq_ignore_ascii_case(b"DefaultQuestRemovePlayersScript")
                && property_name.eq_ignore_ascii_case(b"playerAliases")
                && property_type == 11
            {
                let count = qust_vmad_read_nonnegative_count(data, &mut offset)?;
                for _ in 0..count {
                    let alias_offset = offset.checked_add(2)?;
                    let alias_id = i16::from_le_bytes(
                        data.get(alias_offset..alias_offset.checked_add(2)?)?
                            .try_into()
                            .ok()?,
                    );
                    qust_vmad_advance(&mut offset, 8, data.len())?;
                    if alias_id >= 0 {
                        let alias_id = alias_id as u32;
                        if !alias_ids.contains(&alias_id) {
                            alias_ids.push(alias_id);
                        }
                    }
                }
            } else {
                qust_vmad_skip_property_value(data, &mut offset, property_type, object_format)?;
            }
        }
    }
    Some(alias_ids)
}

pub fn qust_event_alias_rewrites_to_player(
    alias_id: u32,
    event: u32,
    event_data: u32,
    player_event_consumer_alias_ids: &[u32],
    remove_players_alias_ids: &[u32],
) -> bool {
    remove_players_alias_ids.contains(&alias_id)
        || (event == FO76_QUEST_EVENT_SCPT
            && event_data == FO76_QUEST_EVENT_REFERENCE3
            && player_event_consumer_alias_ids.contains(&alias_id))
        || qust_event_alias_is_player_connect_subject(event, event_data)
}

/// The player-connect event's subject is the connecting player, so a `P1` fill on it names exactly one actor
/// in a single-player game. 58 aliases in the FO76 master fill from `PCON`, 57 of them on `P1`, and every one
/// of those is named `Player`, `Alias_Player`, `currentPlayer` or `PlayerAlias` (the 58th fills `R1` and is
/// left to the Reference1 path). Without this, `classify_quest` rejects the owning quest as
/// `unsupported_quest` because the fill is unproven and the alias is not Optional, and an event-scoped quest
/// whose `SMQN` was never emitted can never start (29 of the 32 `DefaultQuestlineRestartScript` quests).
pub fn qust_event_alias_is_player_connect_subject(event: u32, event_data: u32) -> bool {
    event == FO76_QUEST_EVENT_PCON && event_data == FO76_QUEST_EVENT_PLAYER1
}

/// `FNAM` bit `0x2` is the alias flag xEdit and FO4 call Optional. The FO4 authoring schema names the same
/// bit `NoStatsTracking`, which makes decoded output read misleadingly.
const QUST_ALIAS_FLAG_OPTIONAL: u32 = 0x0000_0002;

fn qust_alias_flags_are_optional(entry: &Entry) -> bool {
    entry.u32().is_some_and(|flags| flags & QUST_ALIAS_FLAG_OPTIONAL != 0)
}


pub fn qust_has_untranslatable_event_alias_for_source(q: &Rq, fields: &[Entry]) -> bool {
    let player_event_consumer_alias_ids = qust_vmad_player_event_consumer_alias_ids(fields);
    let remove_players_alias_ids = qust_vmad_remove_players_alias_ids(q, fields);
    let reference1_event_alias_ids = qust_reference1_event_alias_ids(q, fields);
    let mut current_alias_id = None;
    let mut current_alias_is_location = false;
    let mut current_alias_optional = false;
    let mut index = 0;
    while index < fields.len() {
        let entry = &fields[index];
        if QUST_ALIAS_ANCHOR_SIGS.contains(&entry.sig) {
            current_alias_is_location = entry.is(b"ALLS");
            current_alias_id = entry.is(b"ALST").then(|| entry.u32()).flatten();
            current_alias_optional = false;
        } else if entry.is(b"FNAM") {
            current_alias_optional = qust_alias_flags_are_optional(entry);
        } else if entry.is(b"ALFE") {
            let Some(next) = fields.get(index + 1) else {
                return true;
            };
            let safe = next.is(b"ALFD") && {
                let (event, event_data) = (entry.u32(), next.u32());
                (current_alias_is_location && event.zip(event_data).is_some_and(|(e, d)| qust_location_event_alias_is_proven(e, d)))
                    || current_alias_id.zip(event).zip(event_data).is_some_and(|((alias_id, event), event_data)| {
                        qust_event_alias_rewrites_to_reference1(alias_id, event, event_data, &reference1_event_alias_ids)
                            || qust_event_alias_is_proven(event, event_data)
                            || qust_event_alias_rewrites_to_player(alias_id, event, event_data, &player_event_consumer_alias_ids, &remove_players_alias_ids)
                    })
            };
            if !safe && !current_alias_optional {
                return true;
            }
            index += 2;
            continue;
        } else if entry.is(b"ALFD") && !current_alias_optional {
            return true;
        }
        index += 1;
    }
    false
}

pub fn parse_qust_vmad_player_event_consumer_alias_ids(
    data: &[u8],
) -> Option<Vec<u32>> {
    let version = qust_vmad_read_u16(data, 0)?;
    let object_format = qust_vmad_read_u16(data, 2)?;
    let script_count = qust_vmad_read_u16(data, 4)? as usize;
    if version != FO76_VMAD_VERSION || object_format != FO76_VMAD_OBJECT_FORMAT {
        return None;
    }

    let mut offset = 6;
    for _ in 0..script_count {
        qust_vmad_read_script(data, &mut offset, object_format)?;
    }
    let fragment_version = qust_vmad_read_u8_advance(data, &mut offset)?;
    if fragment_version != FO76_QUST_FRAGMENT_VERSION {
        return None;
    }
    let fragment_count = qust_vmad_read_u16_advance(data, &mut offset)? as usize;
    let fragment_script_name = qust_vmad_read_string(data, &mut offset)?;
    if !fragment_script_name.is_empty() {
        qust_vmad_advance(&mut offset, 1, data.len())?;
        let property_count = qust_vmad_read_u16_advance(data, &mut offset)? as usize;
        for _ in 0..property_count {
            qust_vmad_skip_property(data, &mut offset, object_format)?;
        }
    }
    for _ in 0..fragment_count {
        qust_vmad_advance(&mut offset, 9, data.len())?;
        qust_vmad_read_string(data, &mut offset)?;
        qust_vmad_read_string(data, &mut offset)?;
    }

    let alias_count = qust_vmad_read_u16_advance(data, &mut offset)? as usize;
    let mut player_event_consumer_alias_ids = Vec::new();
    for _ in 0..alias_count {
        let alias_offset = offset.checked_add(2)?;
        let alias_id = i16::from_le_bytes(
            data.get(alias_offset..alias_offset.checked_add(2)?)?
                .try_into()
                .ok()?,
        );
        qust_vmad_advance(&mut offset, 8, data.len())?;
        let alias_version = qust_vmad_read_u16_advance(data, &mut offset)?;
        let alias_object_format = qust_vmad_read_u16_advance(data, &mut offset)?;
        if alias_version != FO76_VMAD_ALIAS_VERSION
            || alias_object_format != FO76_VMAD_OBJECT_FORMAT
        {
            return None;
        }
        let alias_script_count = qust_vmad_read_u16_advance(data, &mut offset)? as usize;
        let mut is_player_event_consumer_alias = false;
        for _ in 0..alias_script_count {
            let script_name = qust_vmad_read_script(data, &mut offset, alias_object_format)?;
            is_player_event_consumer_alias |= is_player_event_consumer_script_name(script_name);
        }
        if is_player_event_consumer_alias && alias_id >= 0 {
            let alias_id = alias_id as u32;
            if !player_event_consumer_alias_ids.contains(&alias_id) {
                player_event_consumer_alias_ids.push(alias_id);
            }
        }
    }
    (offset == data.len()).then_some(player_event_consumer_alias_ids)
}

pub fn is_player_event_consumer_script_name(script_name: &[u8]) -> bool {
    is_daim_script_name(script_name)
        || script_name.eq_ignore_ascii_case(b"W05_MQR_202P_PlayerScript")
        || script_name.eq_ignore_ascii_case(b"W05_MQR_PlayerVault79KeypadObjective")
}

pub fn is_daim_script_name(script_name: &[u8]) -> bool {
    const PREFIX: &[u8] = b"DefaultAliasInventoryManagement";
    if script_name.len() < PREFIX.len() || !script_name[..PREFIX.len()].eq_ignore_ascii_case(PREFIX)
    {
        return false;
    }
    script_name.len() == PREFIX.len()
        || (script_name.len() == PREFIX.len() + 1
            && matches!(script_name[PREFIX.len()].to_ascii_uppercase(), b'A'..=b'M'))
}

pub fn qust_vmad_read_script<'a>(
    data: &'a [u8],
    offset: &mut usize,
    object_format: u16,
) -> Option<&'a [u8]> {
    let script_name = qust_vmad_read_string(data, offset)?;
    qust_vmad_advance(offset, 1, data.len())?;
    let property_count = qust_vmad_read_u16_advance(data, offset)? as usize;
    for _ in 0..property_count {
        qust_vmad_skip_property(data, offset, object_format)?;
    }
    Some(script_name)
}

pub fn qust_vmad_skip_property(
    data: &[u8],
    offset: &mut usize,
    object_format: u16,
) -> Option<()> {
    qust_vmad_read_string(data, offset)?;
    let property_type = qust_vmad_read_u8_advance(data, offset)?;
    qust_vmad_advance(offset, 1, data.len())?;
    qust_vmad_skip_property_value(data, offset, property_type, object_format)
}

pub fn qust_vmad_skip_property_value(
    data: &[u8],
    offset: &mut usize,
    property_type: u8,
    object_format: u16,
) -> Option<()> {
    match property_type {
        0 | 6 => Some(()),
        1 => {
            if !matches!(object_format, 1 | 2) {
                return None;
            }
            qust_vmad_advance(offset, 8, data.len())
        }
        2 => qust_vmad_read_string(data, offset).map(|_| ()),
        3 | 4 => qust_vmad_advance(offset, 4, data.len()),
        5 => qust_vmad_advance(offset, 1, data.len()),
        7 => qust_vmad_skip_struct(data, offset, object_format),
        11 => {
            let count = qust_vmad_read_nonnegative_count(data, offset)?;
            qust_vmad_advance(offset, count.checked_mul(8)?, data.len())
        }
        12 => {
            let count = qust_vmad_read_nonnegative_count(data, offset)?;
            for _ in 0..count {
                qust_vmad_read_string(data, offset)?;
            }
            Some(())
        }
        13 | 14 => {
            let count = qust_vmad_read_nonnegative_count(data, offset)?;
            qust_vmad_advance(offset, count.checked_mul(4)?, data.len())
        }
        15 => {
            let count = qust_vmad_read_nonnegative_count(data, offset)?;
            qust_vmad_advance(offset, count, data.len())
        }
        16 => qust_vmad_advance(offset, 4, data.len()),
        17 => {
            let count = qust_vmad_read_nonnegative_count(data, offset)?;
            for _ in 0..count {
                qust_vmad_skip_struct(data, offset, object_format)?;
            }
            Some(())
        }
        _ => None,
    }
}

pub fn qust_vmad_skip_struct(
    data: &[u8],
    offset: &mut usize,
    object_format: u16,
) -> Option<()> {
    let count = qust_vmad_read_nonnegative_count(data, offset)?;
    for _ in 0..count {
        qust_vmad_read_string(data, offset)?;
        let member_type = qust_vmad_read_u8_advance(data, offset)?;
        qust_vmad_advance(offset, 1, data.len())?;
        qust_vmad_skip_property_value(data, offset, member_type, object_format)?;
    }
    Some(())
}

pub fn qust_vmad_read_nonnegative_count(data: &[u8], offset: &mut usize) -> Option<usize> {
    let count = qust_vmad_read_u32_advance(data, offset)? as i32;
    usize::try_from(count).ok()
}

pub fn qust_vmad_read_string<'a>(data: &'a [u8], offset: &mut usize) -> Option<&'a [u8]> {
    let len = qust_vmad_read_u16_advance(data, offset)? as usize;
    let end = offset.checked_add(len)?;
    let value = data.get(*offset..end)?;
    *offset = end;
    Some(value)
}

pub fn qust_vmad_read_u8_advance(data: &[u8], offset: &mut usize) -> Option<u8> {
    let value = *data.get(*offset)?;
    *offset = offset.checked_add(1)?;
    Some(value)
}

pub fn qust_vmad_read_u16(data: &[u8], offset: usize) -> Option<u16> {
    Some(u16::from_le_bytes(
        data.get(offset..offset.checked_add(2)?)?.try_into().ok()?,
    ))
}

pub fn qust_vmad_read_u16_advance(data: &[u8], offset: &mut usize) -> Option<u16> {
    let value = qust_vmad_read_u16(data, *offset)?;
    *offset = offset.checked_add(2)?;
    Some(value)
}

pub fn qust_vmad_read_u32_advance(data: &[u8], offset: &mut usize) -> Option<u32> {
    let value = u32::from_le_bytes(data.get(*offset..offset.checked_add(4)?)?.try_into().ok()?);
    *offset = offset.checked_add(4)?;
    Some(value)
}

pub fn qust_vmad_advance(offset: &mut usize, amount: usize, len: usize) -> Option<()> {
    let next = offset.checked_add(amount)?;
    if next > len {
        return None;
    }
    *offset = next;
    Some(())
}

/// FO4's stock `DefaultRef` scripts name the quest `MyQuest` and the actor filters `Player*Only` (Bool);
/// FO76's twins use `MyUniqueQuest` and a `Player*Type` mode. Placed references carry them through unchanged,
/// so each is renamed.
pub fn normalize_placed_default_ref_properties(_: &World, c: &mut Cand) -> Outcome {
    let local = c.rec.key.local;
    let mut diagnostics = Vec::new();
    vmad_subs(c, |bytes| {
        let carries_fo76_name = placed_default_ref_fo76_property_present(bytes);
        let Some(normalized) = normalize_placed_default_ref_bytes(bytes) else {
            if carries_fo76_name {
                diagnostics.push(format!("{local:06X}:walker_rejected:len={}", bytes.len()));
            }
            return None;
        };
        let changed = normalized.as_slice() != bytes;
        if carries_fo76_name {
            diagnostics.push(format!("{local:06X}:renamed={changed}"));
        }
        changed.then_some(normalized)
    });
    c.rec.warnings.extend(diagnostics.into_iter().map(|d| Warning::new("placed_default_ref", d)));
    Outcome::KEEP
}

fn placed_default_ref_fo76_property_present(data: &[u8]) -> bool {
    [
        b"MyUniqueQuest".as_slice(),
        b"PlayerTriggerType".as_slice(),
        b"PlayerActivateType".as_slice(),
    ]
    .iter()
    .any(|name| {
        data.windows(name.len())
            .any(|window| window.eq_ignore_ascii_case(name))
    })
}

fn placed_default_ref_rename(
    script_name: &[u8],
    property_name: &[u8],
    property_type: u8,
) -> Option<&'static [u8]> {
    // FO76's ToggleButtonScript is a two-state activator whose `isOpen` is "starts on"; FO4's
    // same-named script reads `startsActive` and otherwise blocks the button (P01B_Lying display case).
    if property_type == 5
        && script_name.eq_ignore_ascii_case(b"ToggleButtonScript")
        && property_name.eq_ignore_ascii_case(b"isOpen")
    {
        return Some(b"startsActive");
    }
    // FO76's IDCardReaderScript names its door keyword `LinkedRefToActivate`; FO4's same-named script
    // reads `myLinkedRefToActivate`, so the swipe animates but never opens the linked door (Whitespring Bunker).
    if script_name.eq_ignore_ascii_case(b"IDCardReaderScript") {
        return match property_type {
            1 if property_name.eq_ignore_ascii_case(b"LinkedRefToActivate") => Some(b"myLinkedRefToActivate"),
            5 if property_name.eq_ignore_ascii_case(b"shouldActivateAsActivatingPlayer") => Some(b"shouldActivateAsPlayer"),
            _ => None,
        };
    }
    if script_name.len() < 10 || !script_name[..10].eq_ignore_ascii_case(b"DefaultRef") {
        return None;
    }
    if property_type == 1 && property_name.eq_ignore_ascii_case(b"MyUniqueQuest") {
        return Some(b"MyQuest");
    }
    if property_type != 3 {
        return None;
    }
    if property_name.eq_ignore_ascii_case(b"PlayerTriggerType") {
        Some(b"PlayerTriggerOnly")
    } else if property_name.eq_ignore_ascii_case(b"PlayerActivateType") {
        Some(b"PlayerActivateOnly")
    } else if property_name.eq_ignore_ascii_case(b"PlayerHitType") {
        Some(b"PlayerHitOnly")
    } else if property_name.eq_ignore_ascii_case(b"PlayerPickupType") {
        Some(b"PlayerPickupOnly")
    } else {
        None
    }
}

pub fn normalize_placed_default_ref_bytes(data: &[u8]) -> Option<Vec<u8>> {
    let version = qust_vmad_read_u16(data, 0)?;
    let object_format = qust_vmad_read_u16(data, 2)?;
    let script_count = qust_vmad_read_u16(data, 4)? as usize;
    if version != FO76_VMAD_VERSION || object_format != FO76_VMAD_OBJECT_FORMAT {
        return None;
    }

    let mut offset = 6;
    let mut changed = false;
    let mut scripts = Vec::with_capacity(script_count);
    for _ in 0..script_count {
        let script_start = offset;
        let script_name = qust_vmad_read_string(data, &mut offset)?;
        qust_vmad_advance(&mut offset, 1, data.len())?;
        let property_count_offset = offset;
        let property_count = qust_vmad_read_u16_advance(data, &mut offset)? as usize;

        let mut properties = Vec::with_capacity(property_count);
        for _ in 0..property_count {
            let property_start = offset;
            let property_name = qust_vmad_read_string(data, &mut offset)?;
            let property_type = qust_vmad_read_u8_advance(data, &mut offset)?;
            let flags = qust_vmad_read_u8_advance(data, &mut offset)?;
            let value_start = offset;
            qust_vmad_skip_property_value(data, &mut offset, property_type, object_format)?;
            properties.push(QustVmadProperty {
                name: property_name,
                property_type,
                flags,
                value: &data[value_start..offset],
                raw: &data[property_start..offset],
            });
        }

        let mut rebuilt = Vec::new();
        let mut script_changed = false;
        for property in &properties {
            let Some(target_name) =
                placed_default_ref_rename(script_name, property.name, property.property_type)
            else {
                rebuilt.extend_from_slice(property.raw);
                continue;
            };
            // An FO76 record that already carries FO4's name keeps it; renaming
            // would duplicate the property and the second copy wins at load.
            if properties
                .iter()
                .any(|other| other.name.eq_ignore_ascii_case(target_name))
            {
                rebuilt.extend_from_slice(property.raw);
                continue;
            }
            if matches!(property.property_type, 1 | 5) {
                qust_vmad_write_string(&mut rebuilt, target_name)?;
                rebuilt.extend_from_slice(&[property.property_type, property.flags]);
                rebuilt.extend_from_slice(property.value);
                script_changed = true;
                continue;
            }
            // Modes: 0 any, 1 player, 2 active player and team, 3 active player.
            // FO4 keeps only "player or anyone", matching FO76's own default.
            let mode = i32::from_le_bytes(property.value.try_into().ok()?);
            if !(-1..=3).contains(&mode) {
                rebuilt.extend_from_slice(property.raw);
                continue;
            }
            qust_vmad_write_string(&mut rebuilt, target_name)?;
            rebuilt.extend_from_slice(&[5, property.flags, u8::from(mode > 0)]);
            script_changed = true;
        }

        if !script_changed {
            scripts.push(data[script_start..offset].to_vec());
            continue;
        }
        changed = true;
        let mut script = data[script_start..property_count_offset].to_vec();
        script.extend_from_slice(&(properties.len() as u16).to_le_bytes());
        script.extend_from_slice(&rebuilt);
        scripts.push(script);
    }
    if !changed {
        return None;
    }

    let mut normalized = data[..6].to_vec();
    for script in scripts {
        normalized.extend_from_slice(&script);
    }
    normalized.extend_from_slice(&data[offset..]);
    Some(normalized)
}

#[cfg(test)]
mod change_location_tests {
    use super::*;
    use crate::encounter::vmad::{property, script};
    use conv_codecs::vmad::{Member, Object, Tail, Value, Vmad};
    use conv_codecs::{Codec, Game};

    const SCRIPT: &str = "DefaultQuestChangeLocationScript";

    fn member(name: &str, value: Value) -> Member {
        Member { name: name.as_bytes().to_vec(), flags: 1, value }
    }

    fn binding(name: &str, rows: Vec<Vec<Member>>) -> Vec<u8> {
        let stages = property("changeLocationStages", Value::StructArray(rows));
        let mut data = Vmad {
            game: Game::Fo4,
            version: FO76_VMAD_VERSION,
            object_format: FO76_VMAD_OBJECT_FORMAT,
            scripts: vec![script("Unrelated", vec![]), script(name, vec![stages])],
            tail: Tail::None,
        }.encode();
        data.extend_from_slice(&[FO76_QUST_FRAGMENT_VERSION, 0, 0, 0, 0, 0, 0]);
        data
    }

    #[test]
    fn a_wave_without_a_picked_spawn_area_keeps_its_other_settings() {
        let alias = |name, alias| member(name, Value::Object(Object { form_id: 0x0062_74EC, alias, unused: 0 }));
        let id = || member("IDString", Value::String(b"Trogs".to_vec()));
        let unused = binding(SCRIPT, vec![vec![alias("SpawnArea", -1), id()], vec![alias("SpawnArea", 277)]]);
        let clean = binding(SCRIPT, vec![vec![id()], vec![alias("SpawnArea", 277)]]);
        assert_eq!(drop_unpicked_struct_aliases(&unused, 0x62_74EC), Some(clean.clone()));
        assert_eq!(drop_unpicked_struct_aliases(&clean, 0x62_74EC), None);
    }

    #[test]
    fn storm_weather_station_exit_preserves_the_atrium_entry() {
        let row = |stage, alias| vec![
            member("StageToSet", Value::Int(stage)),
            member("preReqStage", Value::Int(750)),
            member("TargetLocationAlias", Value::Object(Object { form_id: 0x0875_A8F1, alias, unused: 0 })),
        ];
        let mut exit = row(800, 3);
        exit.push(member("activePlayersOnly", Value::Bool(1)));
        exit.push(member("triggerOnEnterLocation", Value::Bool(0)));
        let mut enter = row(900, 29);
        enter.push(member("activePlayersOnly", Value::Bool(1)));
        let source = binding(SCRIPT, vec![exit, enter]);
        let mut expected_exit = row(800, 3);
        expected_exit.push(member("setStageOnEnterLocation", Value::Bool(0)));
        let expected = binding(SCRIPT, vec![expected_exit, row(900, 29)]);
        let normalize = |data: &[u8]| normalize_re_alias_vmad_bytes(data, Some(0x75_A8F1));
        assert_eq!(normalize(&source), Some(expected.clone()));
        assert_eq!(normalize(&expected), Some(expected));
        assert_eq!(normalize_re_alias_vmad_bytes(&source, None), Some(source));
    }

    #[test]
    fn explicit_entry_is_scoped_to_the_location_script_and_accepts_no_fragment_block() {
        let row = vec![
            member("TriggerOnEnterLocation", Value::Bool(1)),
            member("AddPlayerWhenTriggered", Value::Bool(0)),
        ];
        let unrelated = binding("OtherScript", vec![row.clone()]);
        assert_eq!(normalize_re_alias_vmad_bytes(&unrelated, Some(1)), Some(unrelated));
        let mut source = binding(SCRIPT, vec![row]);
        let mut expected = binding(SCRIPT, vec![vec![member("setStageOnEnterLocation", Value::Bool(1))]]);
        source.truncate(source.len() - 7);
        expected.truncate(expected.len() - 7);
        assert_eq!(normalize_re_alias_vmad_bytes(&source, Some(1)), Some(expected));
    }
}

#[cfg(test)]
mod placed_default_ref_tests {
    use super::*;

    fn vmad(script: &str, properties: &[(&str, u8, &[u8])]) -> Vec<u8> {
        fn string(out: &mut Vec<u8>, s: &str) {
            out.extend_from_slice(&(s.len() as u16).to_le_bytes());
            out.extend_from_slice(s.as_bytes());
        }
        let mut out = Vec::new();
        for v in [FO76_VMAD_VERSION, FO76_VMAD_OBJECT_FORMAT, 1] {
            out.extend_from_slice(&v.to_le_bytes());
        }
        string(&mut out, script);
        out.push(0);
        out.extend_from_slice(&(properties.len() as u16).to_le_bytes());
        for (name, kind, value) in properties {
            string(&mut out, name);
            out.extend_from_slice(&[*kind, 1]);
            out.extend_from_slice(value);
        }
        out
    }

    #[test]
    fn fo76_toggle_button_starts_on_becomes_fo4_starts_active() {
        let anim: &[u8] = b"\x08\x00TurnOn01";
        let source = vmad("ToggleButtonScript", &[("openAnim", 2, anim), ("isOpen", 5, &[1])]);
        let expected = vmad("ToggleButtonScript", &[("openAnim", 2, anim), ("startsActive", 5, &[1])]);
        assert_eq!(normalize_placed_default_ref_bytes(&source), Some(expected));
        let fo4 = vmad("ToggleButtonScript", &[("startsActive", 5, &[1]), ("isOpen", 5, &[1])]);
        assert_eq!(normalize_placed_default_ref_bytes(&fo4), None);
        assert_eq!(normalize_placed_default_ref_bytes(&vmad("Default2StateActivator", &[("isOpen", 5, &[1])])), None);
    }
}

//! Helpers shared by the quest reward rules.

use conv_codecs::vmad::{Object, Property, Script, Value, Vmad};
use conv_codecs::{Codec, Game};
use rustc_hash::{FxHashMap, FxHashSet};

use conv_core::plugin::Sig;
use conv_core::world::{FormKey, World};

use super::{OBJECT_ID, u32_at};

pub(super) const COMPLETE_QUEST_FLAG: u8 = 0x01;
pub(super) const FO76_XP_NONE: u32 = 0x098952;

pub(super) fn quests_with_source(world: &World) -> Vec<(u32, FormKey)> {
    records_with_source(world, b"QUST")
}

pub(super) fn records_with_source(world: &World, sig: &Sig) -> Vec<(u32, FormKey)> {
    let records = world.target_form_ids(sig);
    let set: FxHashSet<u32> = records.iter().copied().collect();
    let mut source_by_target: FxHashMap<u32, FormKey> = FxHashMap::default();
    for (source, target) in world.mappings() {
        if let Some(raw) = world.target_raw(target).filter(|raw| set.contains(raw)) {
            let entry = source_by_target.entry(raw).or_insert(source);
            *entry = (*entry).max(source);
        }
    }
    records.into_iter().filter_map(|raw| Some((raw, *source_by_target.get(&raw)?))).collect()
}

pub(super) fn form_field(world: &World, data: &[u8]) -> Option<FormKey> {
    let raw = u32::from_le_bytes(data.get(..4)?.try_into().ok()?);
    (raw & OBJECT_ID != 0).then(|| world.source_key(raw))
}

pub(super) fn raw_form(world: &World, raw: u32) -> Option<FormKey> {
    (raw != 0).then(|| world.source_key(raw))
}

pub(super) fn raw_form_at0(world: &World, data: &[u8]) -> Option<FormKey> {
    raw_form(world, u32_at(data.get(..4)?, 0))
}

pub(super) fn stage_index(data: &[u8]) -> Option<i32> {
    Some(u16::from_le_bytes(data.get(..2)?.try_into().ok()?) as i32)
}

pub(super) fn complete_flag(data: &[u8]) -> bool {
    data.first().is_some_and(|flags| flags & COMPLETE_QUEST_FLAG != 0)
}

pub(super) fn editor_id(data: &[u8]) -> &[u8] {
    data.split(|b| *b == 0).next().unwrap_or(data)
}

pub(super) fn object(world: &World, fk: FormKey) -> Option<Object> {
    Some(Object { form_id: world.target_raw(fk)?, alias: -1, unused: 0 })
}

pub(super) fn objects(world: &World, forms: impl IntoIterator<Item = FormKey>) -> Option<Value> {
    Some(Value::ObjectArray(forms.into_iter().map(|fk| object(world, fk)).collect::<Option<_>>()?))
}

pub(super) fn property(name: &str, value: Value) -> Property {
    Property { name: name.as_bytes().to_vec(), flags: 1, value }
}

pub(super) fn script(name: &str, properties: Vec<Property>) -> Script {
    Script { name: name.as_bytes().to_vec(), flags: 0, properties }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Attach {
    Changed,
    AlreadyPresent,
    Conflict(&'static str),
}

fn encode_script(script: &Script) -> Vec<u8> {
    let vmad = Vmad { game: Game::Fo4, version: 6, object_format: 2, scripts: vec![script.clone()], tail: conv_codecs::vmad::Tail::None };
    vmad.encode().split_off(6)
}

/// Appends `script` to the top-level scripts of a v6/format-2 VMAD unless one with its name is already there
/// (identical: present; different: conflict).
pub(super) fn attach_script(existing: &mut Vec<u8>, script: &Script) -> Attach {
    let Some(vmad) = Vmad::parse(existing, (Game::Fo4, *b"QUST")).filter(|v| v.version == 6 && v.object_format == 2) else {
        return Attach::Conflict("unsupported_or_malformed_vmad");
    };
    let entry = encode_script(script);
    let mut insert_at = 6;
    let mut matching = Vec::new();
    for existing_script in &vmad.scripts {
        let bytes = encode_script(existing_script);
        insert_at += bytes.len();
        if existing_script.name == script.name {
            matching.push(bytes);
        }
    }
    match matching.as_slice() {
        [] => {}
        [one] if *one == entry => return Attach::AlreadyPresent,
        [_] => return Attach::Conflict("same_script_different_binding"),
        _ => return Attach::Conflict("duplicate_script_binding"),
    }
    let Some(count) = (vmad.scripts.len() as u16).checked_add(1) else {
        return Attach::Conflict("script_count_overflow");
    };
    existing[4..6].copy_from_slice(&count.to_le_bytes());
    existing.splice(insert_at..insert_at, entry);
    Attach::Changed
}

/// Sets the first XNAM to `raw`, or inserts one where FO4's QUST layout puts it (after the
/// EDID/VMAD/FULL/DNAM/ENAM/LNAM head).
pub(super) fn set_xnam(rec: &mut conv_core::plugin::Rec, raw: u32) -> bool {
    let data = raw.to_le_bytes();
    if let Some(sub) = rec.subs.iter_mut().find(|s| s.sig == *b"XNAM") {
        let changed = sub.data != data;
        sub.data = data.to_vec();
        return changed;
    }
    let at = rec.subs.iter().position(|s| !matches!(&s.sig, b"EDID" | b"VMAD" | b"FULL" | b"DNAM" | b"ENAM" | b"LNAM")).unwrap_or(rec.subs.len());
    rec.subs.insert(at, conv_core::plugin::Sub { sig: *b"XNAM", data: data.to_vec() });
    true
}

//! Binds a B21 addition script to a converted quest's VMAD.

use conv_codecs::vmad::{Object, Property, Script, Value, Vmad};
use conv_codecs::{Blob, Game};

use conv_core::engine::Report;
use conv_core::plugin::Rec;
use conv_core::world::{FormKey, World};

const PROPERTY_FLAG_EDITED: u8 = 1;

pub(super) enum Attach {
    Changed,
    AlreadyPresent,
    Conflict(&'static str),
}

pub(super) fn own_source_ids(world: &World, sig: &[u8; 4]) -> Vec<u32> {
    let Some(source) = world.source.as_ref() else { return Vec::new() };
    let own = source.own_index();
    let mut ids: Vec<u32> = source.form_ids(sig).iter().copied().filter(|raw| raw >> 24 >= own).collect();
    ids.sort_unstable_by_key(|raw| raw & 0x00FF_FFFF);
    ids
}

pub(super) fn source_key_at(world: &World, data: &[u8], at: usize) -> Option<FormKey> {
    let raw = u32::from_le_bytes(data.get(at..at + 4)?.try_into().ok()?);
    (raw != 0).then(|| world.source_key(raw))
}

pub(super) fn target_quest(world: &World, source: FormKey) -> Option<Rec> {
    let raw = world.target_raw(world.map_source(source)?)?;
    world.target_record(raw).filter(|rec| rec.sig == *b"QUST")
}

/// The form a source form translated to, when it exists: a record in the target, or any form in one of its
/// masters (masters are not checked).
pub(super) fn emitted_target_form(world: &World, source: FormKey) -> Option<FormKey> {
    let target = world.map_source(source)?;
    if world.is_target_plugin(target) {
        return world.exists(target).unwrap_or(false).then_some(target);
    }
    let name = world.name(target);
    world.target.masters.iter().any(|m| m.eq_ignore_ascii_case(name)).then_some(target)
}

pub(super) fn object(world: &World, form: Option<FormKey>) -> Option<Object> {
    let form_id = match form {
        Some(fk) => world.target_raw(fk)?,
        None => 0,
    };
    Some(Object { form_id, alias: -1, unused: 0 })
}

pub(super) fn property(name: &str, value: Value) -> Property {
    Property { name: name.as_bytes().to_vec(), flags: PROPERTY_FLAG_EDITED, value }
}

pub(super) fn script(name: &str, properties: Vec<Property>) -> Script {
    Script { name: name.as_bytes().to_vec(), flags: 0, properties }
}

pub(super) fn attach(quest: &mut Rec, script: Script) -> Option<Attach> {
    let mut vmads = quest.subs.iter_mut().filter(|s| s.sig == *b"VMAD");
    let vmad = vmads.next()?;
    if vmads.next().is_some() {
        return Some(Attach::Conflict("multiple_vmad_subrecords"));
    }
    Some(attach_to(&mut vmad.data, script))
}

fn attach_to(bytes: &mut Vec<u8>, script: Script) -> Attach {
    let mut blob = Blob::<Vmad>::decode(bytes, (Game::Fo4, *b"QUST"));
    let Some(vmad) = blob.typed_mut().filter(|v| v.version == 6 && v.object_format == 2) else {
        return Attach::Conflict("unsupported_or_malformed_vmad");
    };
    let matching: Vec<&Script> = vmad.scripts.iter().filter(|s| s.name == script.name).collect();
    match matching.as_slice() {
        [] => {}
        [existing] if **existing == script => return Attach::AlreadyPresent,
        [_] => return Attach::Conflict("same_script_different_binding"),
        _ => return Attach::Conflict("duplicate_script_binding"),
    }
    if vmad.scripts.len() == u16::MAX as usize {
        return Attach::Conflict("script_count_overflow");
    }
    vmad.scripts.push(script);
    *bytes = blob.encode();
    Attach::Changed
}

pub(super) fn warn(report: &mut Report, rule: &'static str, quest_local: u32, reason: &str) {
    report.warn(rule, format!("{rule}:{quest_local:06X}:{reason}"));
}

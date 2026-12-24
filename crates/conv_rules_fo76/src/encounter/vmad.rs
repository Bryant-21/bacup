use conv_codecs::{Codec, Game};
use conv_codecs::vmad::{Object, Property, Script, Value, Vmad};

use conv_core::plugin::Rec;
use conv_core::world::{FormKey, World};

pub const VERSION: u16 = 6;
pub const OBJECT_FORMAT: u16 = 2;
const PROPERTY_FLAG_EDITED: u8 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AttachResult {
    Changed,
    AlreadyPresent,
    Conflict(&'static str),
}

pub fn parse_exact(data: &[u8], host: [u8; 4]) -> Option<Vmad> {
    let vmad = Vmad::parse(data, (Game::Fo4, host))?;
    (vmad.version == VERSION && vmad.object_format == OBJECT_FORMAT && vmad.encode() == data).then_some(vmad)
}

pub fn object(world: &World, form: Option<FormKey>, alias: i16) -> Option<Object> {
    let form_id = match form {
        Some(form) => world.target_raw(form)?,
        None => 0,
    };
    Some(Object { form_id, alias, unused: 0 })
}

pub fn property(name: &str, value: Value) -> Property {
    Property { name: name.as_bytes().to_vec(), flags: PROPERTY_FLAG_EDITED, value }
}

pub fn script(name: &str, properties: Vec<Property>) -> Script {
    Script { name: name.as_bytes().to_vec(), flags: 0, properties }
}

fn encode_script(script: &Script) -> Vec<u8> {
    let vmad = Vmad { game: Game::Fo4, version: VERSION, object_format: OBJECT_FORMAT, scripts: vec![script.clone()], tail: conv_codecs::vmad::Tail::None };
    vmad.encode()[6..].to_vec()
}

/// Appends `script` after the top-level scripts of `vmad` unless one with the same name is there: identical
/// bytes give `AlreadyPresent`, different bytes `Conflict`.
pub fn attach_to(vmad: &mut Vmad, script: &Script) -> AttachResult {
    let matching: Vec<&Script> = vmad.scripts.iter().filter(|s| s.name == script.name).collect();
    match matching.as_slice() {
        [] => {}
        [existing] if encode_script(existing) == encode_script(script) => return AttachResult::AlreadyPresent,
        [_] => return AttachResult::Conflict("same_script_different_binding"),
        _ => return AttachResult::Conflict("duplicate_script_binding"),
    }
    if vmad.scripts.len() == u16::MAX as usize {
        return AttachResult::Conflict("script_count_overflow");
    }
    vmad.scripts.push(script.clone());
    AttachResult::Changed
}

pub fn attach_bytes(data: &mut Vec<u8>, host: [u8; 4], script: &Script) -> AttachResult {
    let Some(mut vmad) = parse_exact(data, host) else {
        return AttachResult::Conflict("unsupported_or_malformed_vmad");
    };
    let result = attach_to(&mut vmad, script);
    if result == AttachResult::Changed {
        *data = vmad.encode();
    }
    result
}

/// Attaches `script` to the first VMAD subrecord of the quest record; a second VMAD makes the outcome a
/// conflict (the first edit stays).
pub fn attach_to_record(rec: &mut Rec, script: &Script) -> Option<AttachResult> {
    let mut outcome = None;
    for sub in rec.subs.iter_mut().filter(|s| s.sig == *b"VMAD") {
        if outcome.is_some() {
            outcome = Some(AttachResult::Conflict("multiple_vmad_subrecords"));
            break;
        }
        outcome = Some(attach_bytes(&mut sub.data, rec.sig, script));
    }
    outcome
}

#[cfg(test)]
mod tests {
    use super::*;

    fn empty_quest_vmad() -> Vec<u8> {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&VERSION.to_le_bytes());
        bytes.extend_from_slice(&OBJECT_FORMAT.to_le_bytes());
        bytes.extend_from_slice(&0u16.to_le_bytes());
        bytes
    }

    #[test]
    fn attach_is_idempotent_and_detects_conflicts() {
        let catalog = script("B21:Test", vec![property("Values", Value::IntArray(vec![1, -1]))]);
        let mut bytes = empty_quest_vmad();
        assert_eq!(attach_bytes(&mut bytes, *b"QUST", &catalog), AttachResult::Changed);
        let once = bytes.clone();
        assert_eq!(attach_bytes(&mut bytes, *b"QUST", &catalog), AttachResult::AlreadyPresent);
        assert_eq!(bytes, once);
        assert_eq!(u16::from_le_bytes([bytes[4], bytes[5]]), 1);

        let other = script("B21:Test", vec![property("Values", Value::IntArray(vec![2]))]);
        assert_eq!(attach_bytes(&mut bytes, *b"QUST", &other), AttachResult::Conflict("same_script_different_binding"));
        assert_eq!(bytes, once);

        let mut v5 = once.clone();
        v5[0] = 5;
        assert_eq!(attach_bytes(&mut v5, *b"QUST", &catalog), AttachResult::Conflict("unsupported_or_malformed_vmad"));
    }
}

use conv_codecs::Codec;
use conv_codecs::ctda::Ctda;

use conv_core::plugin::{Plugin, Rec, Sub};
use conv_core::strings::Kind;
use conv_core::world::{FormKey, World};

pub(super) fn editor_id(rec: &Rec) -> Option<&[u8]> {
    let data = rec.first(b"EDID")?;
    Some(&data[..data.iter().position(|b| *b == 0).unwrap_or(data.len())])
}

pub(super) fn key_in(world: &World, plugin: &Plugin, raw: u32) -> Option<FormKey> {
    let name = plugin.masters.get((raw >> 24) as usize).unwrap_or(&plugin.name);
    Some(FormKey { plugin: world.plugin_id(name)?, local: raw & super::OBJECT_ID })
}

pub(super) fn ctda_sub(function: u16, param1: u32, run_on: u32, param3: i32) -> Sub {
    let ctda = Ctda {
        type_flags: 0,
        unused: [0; 3],
        comparison: 1.0f32.to_bits(),
        function,
        unused2: [0; 2],
        param1,
        param2: 0,
        run_on,
        reference: 0,
        param3,
        size: 32,
    };
    Sub { sig: *b"CTDA", data: ctda.encode() }
}

pub(super) fn has_condition(rec: &Rec, function: u16, param1: u32) -> bool {
    rec.subs.iter().any(|s| {
        s.sig == *b"CTDA" && s.data.len() >= 16 && super::u16_at(&s.data, 8) == function && super::u32_at(&s.data, 12) == param1
    })
}

const INFO_AFTER_CONDITIONS: &[[u8; 4]] =
    &[*b"RNAM", *b"ANAM", *b"TSCE", *b"INTV", *b"ALFA", *b"ONAM", *b"GREE", *b"TIQS", *b"NAM0", *b"INCC", *b"MODQ", *b"INAM"];

/// Where leading conditions go in an INFO: before its first CTDA, else where FO4's schema puts the condition
/// block (after the responses).
pub(super) fn info_condition_position(rec: &Rec) -> usize {
    rec.subs
        .iter()
        .position(|s| s.sig == *b"CTDA")
        .or_else(|| rec.subs.iter().position(|s| INFO_AFTER_CONDITIONS.contains(&s.sig)))
        .unwrap_or(rec.subs.len())
}

pub(super) const INFO_OPTIONAL_FORMIDS: &[[u8; 4]] = &[*b"TPIC", *b"PNAM", *b"DNAM", *b"GNAM", *b"ANAM", *b"TSCE", *b"ONAM", *b"MODQ"];

pub(super) fn drop_null_formids(rec: &mut Rec, optional: &[[u8; 4]]) {
    rec.subs.retain(|s| !(optional.contains(&s.sig) && s.data == [0; 4]));
}

pub(super) fn sync_condition_counts(rec: &mut Rec) {
    for i in 0..rec.subs.len() {
        if rec.subs[i].sig != *b"CITC" {
            continue;
        }
        let count = rec.subs[i + 1..]
            .iter()
            .map(|s| s.sig)
            .take_while(|sig| matches!(sig, b"CTDA" | b"CTDT" | b"CIS1" | b"CIS2"))
            .filter(|sig| matches!(sig, b"CTDA" | b"CTDT"))
            .count() as u32;
        let data = &mut rec.subs[i].data;
        if data.len() >= 4 {
            data[..4].copy_from_slice(&count.to_le_bytes());
        } else {
            *data = count.to_le_bytes().to_vec();
        }
    }
}

/// A Fallout4.esm record as a new record: its encoder writes form version 131 and no version-control info,
/// and re-interns each localized field into the target's tables (in add order).
pub(super) fn as_new(world: &mut World, mut rec: Rec, lstring_fields: &[(&[u8; 4], &[u8; 4])]) -> Rec {
    reintern_lstrings(world, &mut rec, lstring_fields);
    Rec { version_control: 0, form_version: 131, version2: 0, ..rec }
}

/// A master lstring: the id decodes to Fallout4.esm's text (0 = ""), which the target encoder maps to the
/// lowest target id with that text (same table preferred) or a newly allocated one.
pub(crate) fn reintern_lstrings(world: &mut World, rec: &mut Rec, lstring_fields: &[(&[u8; 4], &[u8; 4])]) {
    if world.strings().is_none() {
        return;
    }
    let fields: Vec<(usize, Kind, u32, Option<String>)> = rec
        .subs
        .iter()
        .enumerate()
        .filter(|(_, s)| s.data.len() == 4 && lstring_fields.contains(&(&rec.sig, &s.sig)))
        .map(|(i, s)| {
            let id = super::u32_at(&s.data, 0);
            let text = if id == 0 { Some(String::new()) } else { world.master_strings(0).and_then(|t| t.resolve(id)).map(str::to_string) };
            (i, Kind::for_field(&rec.sig, &s.sig), id, text)
        })
        .collect();
    let strings = world.strings_mut().expect("checked above");
    for (i, kind, id, text) in fields {
        rec.subs[i].data = strings.intern_master_text(id, text.as_deref(), kind).to_le_bytes().to_vec();
    }
}

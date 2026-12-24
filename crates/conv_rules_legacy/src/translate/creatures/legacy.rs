//! The seam between decoded raw records and the legacy record model the live creature cluster runs on. `conv_rigs` and
//! `conv_anims` take and emit `conv_legacy_model` records (`FieldValue` trees keyed by interned plugin names), so the
//! cluster reads its source records in that model too. [`record`] builds one from a [`Cand`]: the decoder's [`Kind`] names
//! the `FieldValue` variant, a hand-decoded struct takes its [`hand::shape`] field names. This module goes when `conv_rigs`'
//! record projection moves to `conv_core` records.

use conv_legacy_model::ids::{FormKey as OldKey, SigCode, SubrecordSig};
use conv_legacy_model::record::{FieldEntry, FieldValue, Record, RecordFlags};
use conv_legacy_model::sym::StringInterner;
use conv_translate::default::hand::{self, Leaf, Shape};
use conv_translate::default::{zstring, Kind};
use conv_translate::driver::Cand;
use conv_translate::site::{FormKey, SiteKind};
use conv_translate::world::World;

use super::catalog::CreatureProvenance;

/// One source record in the legacy model, with the plugin it came from.
#[derive(Clone)]
pub struct LegacyRecordSource<'a> {
    pub record: &'a Record,
    pub provenance: CreatureProvenance,
}

pub fn old_key(world: &World, key: FormKey, interner: &StringInterner) -> OldKey {
    OldKey { local: key.local, plugin: interner.intern(world.names.name(key.plugin)) }
}

fn site_key(sites: &[(u32, SiteKind)], off: usize) -> Option<FormKey> {
    sites.iter().find_map(|(o, s)| match s {
        SiteKind::FormRef(k) if *o as usize == off => Some(*k),
        _ => None,
    })
}

fn le(d: &[u8]) -> u64 {
    d.iter().rev().fold(0u64, |acc, &x| acc << 8 | u64::from(x))
}

fn leaf(world: &World, interner: &StringInterner, field: &hand::Field, data: &[u8], sites: &[(u32, SiteKind)]) -> FieldValue {
    let d = &data[field.off..field.off + field.width];
    match field.leaf {
        Leaf::Uint => FieldValue::Uint(le(d)),
        Leaf::Int => {
            let shift = 64 - 8 * field.width as u32;
            FieldValue::Int(((le(d) << shift) as i64) >> shift)
        }
        Leaf::Float => FieldValue::Float(f32::from_le_bytes(d.try_into().expect("4-byte float leaf"))),
        Leaf::Ref => match site_key(sites, field.off) {
            Some(k) => FieldValue::FormKey(old_key(world, k, interner)),
            None => FieldValue::Uint(0),
        },
        Leaf::Raw => FieldValue::Bytes(d.iter().copied().collect()),
        Leaf::Zero => FieldValue::Bytes(vec![0; field.width].into_iter().collect()),
    }
}

fn shaped(world: &World, interner: &StringInterner, shape: &Shape, data: &[u8], sites: &[(u32, SiteKind)]) -> FieldValue {
    let row = |fields: &[hand::Field]| FieldValue::Struct(fields.iter().map(|f| (interner.intern(&f.name), leaf(world, interner, f, data, sites))).collect());
    match shape {
        Shape::One(field) => leaf(world, interner, field, data, sites),
        Shape::List(fields) => FieldValue::List(fields.iter().map(|f| leaf(world, interner, f, data, sites)).collect()),
        Shape::Struct(fields) => row(fields),
        Shape::Rows(rows) => FieldValue::List(rows.iter().map(|r| row(r)).collect()),
        Shape::Rdot { objects, trailing } => FieldValue::Struct(vec![
            (interner.intern("objects"), FieldValue::List(objects.iter().map(|r| row(r)).collect())),
            (interner.intern("trailing_unknowns"), FieldValue::List(trailing.iter().map(|f| leaf(world, interner, f, data, sites)).collect())),
        ]),
    }
}

pub fn value(world: &World, interner: &StringInterner, rec_sig: &[u8; 4], sig: &[u8; 4], kind: Kind, data: &[u8], sites: &[(u32, SiteKind)]) -> FieldValue {
    match kind {
        Kind::Bytes | Kind::Relaid | Kind::Fitted => FieldValue::Bytes(data.iter().copied().collect()),
        Kind::None => FieldValue::None,
        Kind::Uint(_) => FieldValue::Uint(le(data)),
        Kind::Int(w) => {
            let shift = 64 - 8 * u32::from(w);
            FieldValue::Int(((le(data) << shift) as i64) >> shift)
        }
        Kind::Float => FieldValue::Float(f32::from_le_bytes(data[..4].try_into().expect("4-byte float"))),
        Kind::Bool => FieldValue::Bool(data.first().is_some_and(|&b| b != 0)),
        Kind::Str => FieldValue::String(interner.intern(&zstring(data))),
        Kind::LStr => {
            let text = sites.iter().find_map(|(_, s)| match s {
                SiteKind::LStr(conv_translate::site::LStr::Text(t)) => Some(t.clone()),
                _ => None,
            });
            FieldValue::String(interner.intern(&text.unwrap_or_default()))
        }
        Kind::FormId => match site_key(sites, 0) {
            Some(k) => FieldValue::FormKey(old_key(world, k, interner)),
            None => FieldValue::None,
        },
        Kind::FormIds => FieldValue::List(
            (0..data.len() / 4)
                .map(|i| match site_key(sites, i * 4) {
                    Some(k) => FieldValue::FormKey(old_key(world, k, interner)),
                    None => FieldValue::None,
                })
                .collect(),
        ),
        Kind::Hand(h) => match hand::shape(&world.source_defs, rec_sig, sig, h, data) {
            Some(shape) => shaped(world, interner, &shape, data, sites),
            None => FieldValue::Bytes(data.iter().copied().collect()),
        },
    }
}

/// The legacy-model record of `c` (its source key, `EDID` as `eid` and as a field, every subrecord).
pub fn record(world: &World, c: &Cand, interner: &StringInterner) -> Record {
    let mut record = Record::new(SigCode(c.rec.sig), old_key(world, c.source, interner));
    record.flags = RecordFlags::from_bits_retain(c.rec.flags);
    let mut sites: Vec<Vec<(u32, SiteKind)>> = vec![Vec::new(); c.rec.subs.len()];
    for site in &c.rec.sites {
        sites[site.sub as usize].push((site.off, site.kind.clone()));
    }
    for (i, sub) in c.rec.subs.iter().enumerate() {
        if &sub.sig == b"EDID" {
            record.eid = Some(interner.intern(&zstring(&sub.data)));
        }
        let kind = c.kinds.get(i).copied().unwrap_or(Kind::Bytes);
        record.fields.push(FieldEntry { sig: SubrecordSig(sub.sig), value: value(world, interner, &c.rec.sig, &sub.sig, kind, &sub.data, &sites[i]) });
    }
    record.warnings.extend(c.rec.warnings.iter().map(|w| interner.intern(&w.to_string())));
    record
}

fn render_key(key: OldKey, interner: &StringInterner) -> String {
    format!("{:06X}@{}", key.local, interner.resolve(key.plugin).unwrap_or(""))
}

/// A record as text with every interned name resolved (the gates compare these across runs).
pub fn render_value(value: &FieldValue, interner: &StringInterner, out: &mut String) {
    use std::fmt::Write;
    match value {
        FieldValue::None => out.push_str("None"),
        FieldValue::Bool(v) => write!(out, "Bool({v})").unwrap(),
        FieldValue::Int(v) => write!(out, "Int({v})").unwrap(),
        FieldValue::Uint(v) => write!(out, "Uint({v})").unwrap(),
        FieldValue::Float(v) => write!(out, "Float({:08X})", v.to_bits()).unwrap(),
        FieldValue::String(s) => write!(out, "String({:?})", interner.resolve(*s).unwrap_or("")).unwrap(),
        FieldValue::Bytes(b) => {
            out.push_str("Bytes(");
            for byte in b.iter() {
                write!(out, "{byte:02X}").unwrap();
            }
            out.push(')');
        }
        FieldValue::FormKey(k) => write!(out, "FormKey({})", render_key(*k, interner)).unwrap(),
        FieldValue::List(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                render_value(item, interner, out);
            }
            out.push(']');
        }
        FieldValue::Struct(fields) => {
            out.push('{');
            for (i, (name, item)) in fields.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                write!(out, "{}: ", interner.resolve(*name).unwrap_or("")).unwrap();
                render_value(item, interner, out);
            }
            out.push('}');
        }
    }
}

pub fn render_record(record: &Record, interner: &StringInterner) -> String {
    use std::fmt::Write;
    let mut out = format!(
        "{} {} eid={:?} flags={:08X}\n",
        record.sig.as_str(),
        render_key(record.form_key, interner),
        record.eid.and_then(|e| interner.resolve(e)),
        record.flags.bits()
    );
    for field in &record.fields {
        write!(out, "  {} = ", field.sig.as_str()).unwrap();
        render_value(&field.value, interner, &mut out);
        out.push('\n');
    }
    for warning in &record.warnings {
        writeln!(out, "  warning {:?}", interner.resolve(*warning).unwrap_or("")).unwrap();
    }
    out
}

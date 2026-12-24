//! The generic value normaliser: one subrecord's value against the target definition the order walk chose,
//! with the source definition of the same signature.
//!
//! - raw bytes: variable tails pass, `array_struct` rows are projected to the target row, mixed-size
//!   unions pass up to the widest variant, anything longer than the fixed size is truncated (never
//!   padded: emit pads);
//! - scalars are re-encoded at the target's fixed codec (sign-extended);
//! - FormID arrays collapse to their first entry when the target is fixed-size;
//! - hand-decoded structs map field by field onto the target fields by (canonical) name, each scalar at
//!   its target width, in target field order; a field the target lacks is dropped and a fixed-size
//!   target field the source lacks is zero-filled (delta: left out, Skyrim LVLN LVLO would be 11 bytes);
//!   Skyrim IDLE CTDA keeps its 32 source bytes (delta: its hand fields `raw`/`keyword`/`shout` name no
//!   FO4 CTDA field, so it would be 0 bytes).

use crate::plan::{Def, Defs, FieldDef};
use crate::site::Site;

use super::hand::{self, Field, Leaf, Shape};
use super::Kind;

#[derive(Clone, Debug, PartialEq)]
pub struct Value {
    pub kind: Kind,
    pub data: Vec<u8>,
    pub sites: Vec<Site>,
}

/// `None` when the value has a shape this normaliser does not model (FO76 `RDOT` with a target field
/// named like one of its parts; the pair hook rewrites RDOT before normalise).
pub fn normalize(source_defs: &Defs, rec: &[u8; 4], sub: &[u8; 4], v: &Value, src: Option<&Def>, tgt: &Def) -> Option<Value> {
    let bytes = |data: Vec<u8>| Value { kind: Kind::Bytes, data, sites: Vec::new() };
    Some(match v.kind {
        Kind::Bytes | Kind::Relaid => bytes(raw_bytes(&v.data, src, tgt)),
        Kind::None => match fixed_codec(src, tgt) {
            Some(c) if fixed_size(c) == Some(0) => bytes(Vec::new()),
            _ => v.clone(),
        },
        Kind::Int(_) | Kind::Uint(_) | Kind::Float | Kind::Bool => {
            match fixed_codec(src, tgt).and_then(|c| encode_scalar(&scalar(v.kind, &v.data), c)) {
                Some(data) => bytes(data),
                None => v.clone(),
            }
        }
        Kind::Str | Kind::LStr | Kind::FormId | Kind::Fitted => v.clone(),
        Kind::FormIds if v.data.is_empty() || !collapse_list(src, tgt) => v.clone(),
        Kind::FormIds => match v.sites.iter().find(|s| s.off == 0) {
            Some(site) => Value { kind: Kind::FormId, data: v.data[..4].to_vec(), sites: vec![site.clone()] },
            None => normalize(source_defs, rec, sub, &Value { kind: Kind::None, data: vec![0; 4], sites: Vec::new() }, src, tgt)?,
        },
        Kind::Hand(crate::slots::Hand::IdleCtda) => Value { kind: Kind::Fitted, ..v.clone() },
        Kind::Hand(h) => {
            let shape = hand::shape(source_defs, rec, sub, h, &v.data).expect("a Hand kind has a shape");
            return hand_value(&shape, v, src, tgt);
        }
    })
}

#[derive(Clone, Debug)]
enum Lv {
    Uint(u64),
    Int(i64),
    Float(f32),
    Fk(Site),
    Bytes(Vec<u8>),
}

fn leaf(field: &Field, v: &Value) -> Lv {
    let d = &v.data[field.off..(field.off + field.width).min(v.data.len())];
    let u = || d.iter().rev().fold(0u64, |acc, &b| acc << 8 | u64::from(b));
    match field.leaf {
        Leaf::Uint => Lv::Uint(u()),
        Leaf::Int => Lv::Int(i64::from(i32::from_le_bytes(d.try_into().unwrap()))),
        Leaf::Float => Lv::Float(f32::from_le_bytes(d.try_into().unwrap())),
        Leaf::Ref => v.sites.iter().find(|s| s.off as usize == field.off).map_or(Lv::Uint(0), |s| Lv::Fk(s.clone())),
        Leaf::Raw => Lv::Bytes(d.to_vec()),
        Leaf::Zero => Lv::Bytes(vec![0; field.width]),
    }
}

fn write(lv: &Lv, out: &mut Value) {
    match lv {
        Lv::Uint(n) => out.data.extend_from_slice(&(*n as u32).to_le_bytes()),
        Lv::Int(n) => out.data.extend_from_slice(&(*n as i32).to_le_bytes()),
        Lv::Float(x) => out.data.extend_from_slice(&x.to_le_bytes()),
        Lv::Fk(site) => {
            out.sites.push(Site { off: out.data.len() as u32, ..site.clone() });
            out.data.extend_from_slice(&site.placeholder());
        }
        Lv::Bytes(b) => out.data.extend_from_slice(b),
    }
}

fn hand_value(shape: &Shape, v: &Value, src: Option<&Def>, tgt: &Def) -> Option<Value> {
    let mut out = Value { kind: Kind::Fitted, data: Vec::new(), sites: Vec::new() };
    let sub = v.sites.first().map_or(0, |s| s.sub);
    let src_fields = src.map(|d| d.field_defs.as_slice());
    match shape {
        Shape::One(field) => top_scalar(leaf(field, v), src, tgt, &mut out),
        // A mixed-size union only looks fixed: PERK `DATA` of a quest-stage effect needs its tail.
        Shape::List(fields) if collapse_list(src, tgt) && mixed_union_width(tgt).is_none() => top_scalar(leaf(&fields[0], v), src, tgt, &mut out),
        Shape::List(fields) => {
            fields.iter().for_each(|f| write(&leaf(f, v), &mut out));
            if let Some(widest) = mixed_union_width(tgt) {
                out.data.truncate(widest);
            }
        }
        Shape::Struct(fields) => {
            let target = selected_variant(tgt).map_or(tgt.field_defs.as_slice(), |var| var.fields.as_slice());
            if target.is_empty() {
                return Some(v.clone());
            }
            struct_pairs(fields, v, src_fields, target, true, &mut out);
        }
        Shape::Rows(rows) if !rows.is_empty() && collapse_list(src, tgt) => {
            let target = selected_variant(tgt).map_or(tgt.field_defs.as_slice(), |var| var.fields.as_slice());
            if target.is_empty() {
                rows[0].iter().for_each(|f| write(&leaf(f, v), &mut out));
            } else {
                struct_pairs(&rows[0], v, src_fields, target, true, &mut out);
            }
        }
        Shape::Rows(rows) => {
            for row in rows {
                if tgt.field_defs.is_empty() {
                    row.iter().for_each(|f| write(&leaf(f, v), &mut out));
                } else {
                    struct_pairs(row, v, src_fields, &tgt.field_defs, true, &mut out);
                }
            }
        }
        Shape::Rdot { .. } => {
            let target = selected_variant(tgt).map_or(tgt.field_defs.as_slice(), |var| var.fields.as_slice());
            if target.is_empty() || ["objects", "trailing_unknowns"].iter().any(|n| find_field(target, n).is_some()) {
                return None;
            }
        }
    }
    for site in &mut out.sites {
        site.sub = sub;
    }
    Some(out)
}

/// A rule-built named struct (its leaves in `v` at `fields`) laid out at `tgt`: matched by (canonical) name in
/// target order, scalars at the target widths, and (unlike a decoded hand struct) no zero fill for target
/// fields it does not name.
pub fn fit_named(fields: &[Field], v: &Value, src: Option<&Def>, tgt: &Def) -> Value {
    let target = selected_variant(tgt).map_or(tgt.field_defs.as_slice(), |var| var.fields.as_slice());
    let mut out = Value { kind: Kind::Fitted, data: Vec::new(), sites: Vec::new() };
    if target.is_empty() {
        fields.iter().for_each(|f| write(&leaf(f, v), &mut out));
    } else {
        struct_pairs(fields, v, src.map(|d| d.field_defs.as_slice()), target, false, &mut out);
    }
    out
}

fn top_scalar(lv: Lv, src: Option<&Def>, tgt: &Def, out: &mut Value) {
    if let Some(data) = fixed_codec(src, tgt).and_then(|c| encode_scalar(&lv, c)) {
        out.data = data;
    } else {
        write(&lv, out);
    }
}

fn struct_pairs(fields: &[Field], v: &Value, src_fields: Option<&[FieldDef]>, target: &[FieldDef], zero_fill: bool, out: &mut Value) {
    let mut seen = Vec::new();
    let mut ordered = Vec::new();
    for (i, field) in fields.iter().enumerate() {
        let Some((t, tf)) = find_field(target, &field.name) else { continue };
        if seen.contains(&t) {
            continue;
        }
        seen.push(t);
        let sf = src_fields.and_then(|s| find_field(s, &field.name)).map(|(_, f)| f);
        let lv = match leaf(field, v) {
            Lv::Bytes(raw) => Lv::Bytes(field_bytes(&raw, sf, tf)),
            other => match field_fixed_codec(sf, tf).and_then(|c| encode_scalar(&other, c)) {
                Some(data) => Lv::Bytes(data),
                None => other,
            },
        };
        ordered.push((t, i, lv));
    }
    if zero_fill && !ordered.is_empty() {
        for (t, tf) in target.iter().enumerate().filter(|(t, _)| !seen.contains(t)) {
            if let Some(n) = tf.codec().and_then(fixed_size) {
                ordered.push((t, usize::MAX, Lv::Bytes(vec![0; n])));
            }
        }
    }
    ordered.sort_by_key(|(t, i, _)| (*t, *i));
    for (_, _, lv) in &ordered {
        write(lv, out);
    }
}

fn canonical(name: &str) -> String {
    name.chars().filter(char::is_ascii_alphanumeric).flat_map(|c| c.to_lowercase()).collect()
}

fn find_field<'a>(fields: &'a [FieldDef], name: &str) -> Option<(usize, &'a FieldDef)> {
    let key = canonical(name);
    fields.iter().enumerate().find(|(_, f)| {
        f.id == name || f.display_label.as_deref() == Some(name) || canonical(&f.id) == key || f.display_label.as_deref().is_some_and(|l| canonical(l) == key)
    })
}

pub fn fixed_size(codec: &str) -> Option<usize> {
    match codec {
        "bool" => Some(1),
        "zstring" | "lstring" | "bytes" | "raw" | "string" | "lenstring16" | "omod_data" | "formid_array" => None,
        other => crate::plan::fixed_size_for_codec(other),
    }
}

fn row_size(codec: &str) -> Option<usize> {
    codec.strip_prefix("array_struct:").and_then(|body| fixed_size(&format!("struct:{body}")))
}

fn token_count(codec: &str) -> Option<usize> {
    let body = codec.strip_prefix("struct:").or_else(|| codec.strip_prefix("array_struct:"))?;
    Some(body.split(',').map(str::trim).filter(|t| !t.is_empty()).count())
}

fn var_tail(tgt: &Def) -> bool {
    matches!(&tgt.sig, b"NVNM" | b"VMAD") || tgt.codec.as_deref().and_then(token_count).is_some_and(|n| n != tgt.field_defs.len())
}

fn selected_variant(tgt: &Def) -> Option<&FieldDef> {
    tgt.variants.iter().rev().find(|v| v.codec().and_then(fixed_size).is_some() || !v.fields.is_empty())
}

fn source_codec_for_raw_target<'a>(src: Option<&'a Def>, tgt: &Def) -> Option<&'a str> {
    if tgt.kind != "raw" && tgt.codec.is_some() {
        return None;
    }
    src?.codec.as_deref().filter(|c| fixed_size(c).is_some())
}

fn fixed_codec<'a>(src: Option<&'a Def>, tgt: &'a Def) -> Option<&'a str> {
    tgt.codec.as_deref().filter(|c| fixed_size(c).is_some()).or_else(|| source_codec_for_raw_target(src, tgt))
}

pub(crate) fn fixed_size_hint(src: Option<&Def>, tgt: &Def) -> Option<usize> {
    tgt.codec
        .as_deref()
        .and_then(fixed_size)
        .or_else(|| selected_variant(tgt).and_then(FieldDef::codec).and_then(fixed_size))
        .or_else(|| source_codec_for_raw_target(src, tgt).and_then(fixed_size))
}

fn mixed_union_width(tgt: &Def) -> Option<usize> {
    let sizes: Vec<usize> = tgt.variants.iter().filter_map(|v| v.codec().and_then(fixed_size)).collect();
    (sizes.len() > 1 && sizes.iter().any(|&n| n != sizes[0])).then(|| sizes.iter().copied().max().unwrap_or(0))
}

fn collapse_list(src: Option<&Def>, tgt: &Def) -> bool {
    !(tgt.codec.is_some() && var_tail(tgt)) && fixed_size_hint(src, tgt).is_some()
}

pub fn raw_bytes(raw: &[u8], src: Option<&Def>, tgt: &Def) -> Vec<u8> {
    if let Some(codec) = tgt.codec.as_deref() {
        if var_tail(tgt) {
            return raw.to_vec();
        }
        if let Some(row) = row_size(codec) {
            return rows(raw, src.and_then(|s| s.codec.as_deref()).and_then(row_size), row);
        }
    }
    if let Some(widest) = mixed_union_width(tgt) {
        return raw[..raw.len().min(widest)].to_vec();
    }
    match fixed_size_hint(src, tgt) {
        Some(n) if raw.len() > n => raw[..n].to_vec(),
        _ => raw.to_vec(),
    }
}

fn rows(raw: &[u8], source_row: Option<usize>, target_row: usize) -> Vec<u8> {
    if target_row == 0 || raw.is_empty() {
        return raw.to_vec();
    }
    if let Some(s) = source_row
        && s > target_row
        && raw.len().is_multiple_of(s)
    {
        if s == 12 && target_row == 8 && formid_float_rows(raw) {
            return raw.to_vec();
        }
        return raw.chunks_exact(s).flat_map(|r| &r[..target_row]).copied().collect();
    }
    raw[..raw.len() - raw.len() % target_row].to_vec()
}

fn formid_float_rows(raw: &[u8]) -> bool {
    !raw.is_empty()
        && raw.len().is_multiple_of(8)
        && raw.chunks_exact(8).all(|r| {
            let x = f32::from_le_bytes(r[4..8].try_into().unwrap());
            x.is_finite() && (x == 0.0 || (x.abs() >= 0.000_001 && x.abs() <= 1_000_000.0))
        })
}

fn field_bytes(raw: &[u8], sf: Option<&FieldDef>, tf: &FieldDef) -> Vec<u8> {
    if let Some(codec) = tf.codec() {
        if token_count(codec).is_some_and(|n| !tf.fields.is_empty() && tf.fields.len() != n) {
            return raw.to_vec();
        }
        if let Some(row) = row_size(codec) {
            return rows(raw, sf.and_then(FieldDef::codec).and_then(row_size), row);
        }
    }
    let unions: Vec<usize> = tf.union_variants.iter().filter_map(|v| v.codec().and_then(fixed_size)).collect();
    if unions.len() > 1 && unions.iter().any(|&n| n != unions[0]) {
        return raw[..raw.len().min(*unions.iter().max().unwrap())].to_vec();
    }
    match field_fixed_codec(sf, tf).and_then(fixed_size) {
        Some(n) if raw.len() > n => raw[..n].to_vec(),
        _ => raw.to_vec(),
    }
}

fn field_fixed_codec<'a>(sf: Option<&'a FieldDef>, tf: &'a FieldDef) -> Option<&'a str> {
    tf.codec().filter(|c| fixed_size(c).is_some()).or_else(|| {
        if tf.kind != "raw" && tf.codec.is_some() {
            return None;
        }
        sf?.codec().filter(|c| fixed_size(c).is_some())
    })
}

fn scalar(kind: Kind, d: &[u8]) -> Lv {
    let u = d.iter().rev().fold(0u64, |acc, &b| acc << 8 | u64::from(b));
    match kind {
        Kind::Int(w) => {
            let shift = 64 - 8 * u32::from(w);
            Lv::Int(((u << shift) as i64) >> shift)
        }
        Kind::Float => Lv::Float(f32::from_le_bytes(d[..4].try_into().unwrap())),
        _ => Lv::Uint(u),
    }
}

fn encode_scalar(lv: &Lv, codec: &str) -> Option<Vec<u8>> {
    let int = |n: i64| -> Option<Vec<u8>> {
        Some(match codec {
            "i8" | "int8" | "u8" | "uint8" => vec![n as u8],
            "i16" | "int16" | "u16" | "uint16" => (n as i16).to_le_bytes().to_vec(),
            "i32" | "int32" | "u32" | "uint32" | "formid" | "form_id" => (n as i32).to_le_bytes().to_vec(),
            "i64" | "int64" | "u64" | "uint64" => n.to_le_bytes().to_vec(),
            _ => return None,
        })
    };
    match lv {
        Lv::Int(n) => int(*n),
        Lv::Uint(n) => int(*n as i64),
        Lv::Float(x) => match codec {
            "f32" | "float" | "float32" => Some(x.to_le_bytes().to_vec()),
            "f64" | "double" => Some(f64::from(*x).to_le_bytes().to_vec()),
            _ => None,
        },
        Lv::Fk(_) | Lv::Bytes(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plan::Defs;
    use crate::site::{FormKey, SiteKind};

    fn def<'a>(defs: &'a Defs, rec: &[u8; 4], sub: &[u8; 4]) -> &'a Def {
        let r = defs.rec(rec).unwrap();
        r.def(r.first(sub).unwrap())
    }

    #[test]
    fn perk_quest_stage_data_keeps_its_stage() {
        let (sf, fo4) = (Defs::for_game("starfield").unwrap(), Defs::for_game("fo4").unwrap());
        let target = fo4.rec(b"PERK").unwrap();
        let effect_data = target.def(target.find(b"DATA", Some("effects"), None).unwrap());
        // MagPerk_CyberRunnersHandbook: quest 2A78ED, stage 50, then Starfield's padding.
        let site = Site { sub: 1, off: 0, kind: SiteKind::FormRef(FormKey { plugin: 0, local: 0x2A78ED }) };
        let v = Value { kind: Kind::Hand(crate::slots::Hand::PerkDataRef), data: vec![0xED, 0x78, 0x2A, 0, 50, 0, 0, 0], sites: vec![site] };
        let out = normalize(&sf, b"PERK", b"DATA", &v, Some(def(&sf, b"PERK", b"DATA")), effect_data).unwrap();
        assert_eq!(out.data, [0xED, 0x78, 0x2A, 0, 50, 0], "FO4 quest + int16 stage");
        assert_eq!((out.sites.len(), out.sites[0].off), (1, 0));
    }

    #[test]
    fn lvln_lvlo_maps_by_name_and_zero_fills_chance_none_from_every_source() {
        let (sky, fo4) = (Defs::for_game("skyrimse").unwrap(), Defs::for_game("fo4").unwrap());
        let site = Site { sub: 3, off: 4, kind: SiteKind::FormRef(FormKey { plugin: 0, local: 0x10F9B9 }) };
        let v = Value { kind: Kind::Hand(crate::slots::Hand::LvlnLvlo), data: vec![1, 0, 0, 0, 0xB9, 0xF9, 0x10, 0, 1, 0, 0x55, 0], sites: vec![site] };
        let out = normalize(&sky, b"LVLN", b"LVLO", &v, Some(def(&sky, b"LVLN", b"LVLO")), def(&fo4, b"LVLN", b"LVLO")).unwrap();
        // chance_none has no Skyrim source field (`unknown_u8_5`): zero-filled (the baseline wrote 11 bytes).
        assert_eq!(hex::encode(&out.data), "01000000b9f9100001000000");
        assert_eq!((out.sites[0].sub, out.sites[0].off), (3, 4));
        for game in ["fo3", "fnv"] {
            let src = Defs::for_game(game).unwrap();
            let site = Site { sub: 3, off: 4, kind: SiteKind::FormRef(FormKey { plugin: 0, local: 0x10F9B9 }) };
            let v = Value { kind: Kind::Hand(crate::slots::Hand::LvlnLvlo), data: vec![1, 0, 93, 8, 0xB9, 0xF9, 0x10, 0, 1, 0, 93, 8], sites: vec![site] };
            let out = normalize(&src, b"LVLN", b"LVLO", &v, Some(def(&src, b"LVLN", b"LVLO")), def(&fo4, b"LVLN", b"LVLO")).unwrap();
            assert_eq!(out.data[10], 0, "{game}: source padding leaked into ChanceNone");
        }
    }

    #[test]
    fn scalars_widen_with_sign_and_bytes_only_truncate() {
        assert_eq!(encode_scalar(&scalar(Kind::Int(1), &[0xFF]), "int32"), Some(vec![0xFF; 4]));
        assert_eq!(encode_scalar(&scalar(Kind::Uint(1), &[0xFF]), "uint32"), Some(vec![0xFF, 0, 0, 0]));
        assert_eq!(rows(&[1; 24], Some(12), 8).len(), 16);
        assert_eq!(rows(&[1; 10], None, 4).len(), 8);
    }
}

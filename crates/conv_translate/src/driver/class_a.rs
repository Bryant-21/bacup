//! Class A (`*:fo4`, pass F after the target hook): header flags stripped to the target's valid mask, flag
//! fields masked and out-of-range enum values clamped, through the target schema's enum refs and struct field
//! offsets. The subrecord's [`Kind`] chooses the path: raw struct bytes by field offset, scalars by value,
//! hand-decoded structs by their named fields.

use conv_core::error::ConversionError;
use std::sync::Arc;

use esp_authoring_core::plugin_runtime::{compiled_schema_for_game_str, CompiledSchema, SchemaEnumJson, SchemaFieldJson, SchemaSubrecordJson};

use crate::default::hand::{self, Field, Leaf, Shape};
use crate::default::Kind;
use conv_core::plugin::Sig;
use crate::plan::Defs;
use crate::rec::TRec;
use crate::slots::{self, Enc, SchemaFlags};
use crate::world::Warning;

const FLOR_DENIED_FLAGS: u32 = 0x0000_8000;
const QUST_ALIAS_FLAG_MASK_FALLBACK: u32 = 0x017F_FFFF;
/// FO4's form version (struct layouts are read for it).
const TARGET_FORM_VERSION: u16 = 131;

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Report {
    pub decisions: Vec<String>,
    pub warnings: Vec<Warning>,
}

pub struct ClassA {
    schema: Arc<CompiledSchema>,
    /// The source game's definitions: hand-decoded shapes are still in source layout here.
    source_defs: Arc<Defs>,
    target_defs: Arc<Defs>,
    tflags: SchemaFlags,
    alias_mask: u32,
    header_only: bool,
}

impl ClassA {
    pub fn new(target_defs: Arc<Defs>, source_defs: Arc<Defs>) -> Result<Self, ConversionError> {
        let schema = compiled_schema_for_game_str(&target_defs.game)?;
        let alias_mask = schema
            .enum_def_at_in_scope("QUST", "FNAM", Some("aliases"))
            .filter(|e| e.is_flags())
            .map(|e| e.valid_flag_mask() as u32)
            .filter(|m| *m != 0)
            .unwrap_or(QUST_ALIAS_FLAG_MASK_FALLBACK);
        Ok(ClassA { schema, source_defs, tflags: SchemaFlags::of(&target_defs), target_defs, alias_mask, header_only: false })
    }

    /// Every non-FO76 `*:fo4` pair: header flags stripped to the target mask (source bits such as FNV's
    /// 0x400 quest item mean nothing on FO4 base records). Their struct bytes are still in source layout
    /// here, so flag fields and enums are checked at save time (`conversion::target_write::enum_gate`). The
    /// header stays here: at save time it also carries writer-owned bits (compression) no record mask names.
    pub fn cross_game(target_defs: Arc<Defs>, source_defs: Arc<Defs>) -> Result<Self, ConversionError> {
        Ok(ClassA { header_only: true, ..Self::new(target_defs, source_defs)? })
    }

    /// `shape_rec`: the signature hand-decoded kinds were read under (the source record's).
    pub fn apply(&self, shape_rec: &Sig, rec: &mut TRec, kinds: &mut [Kind]) -> Report {
        let mut report = Report::default();
        let sig = String::from_utf8_lossy(&rec.sig).into_owned();
        let Some(def) = self.schema.record_def(&sig) else { return report };
        if let Some(rf) = def.record_flags() {
            let raw = rec.flags;
            let deny = if sig == "FLOR" { FLOR_DENIED_FLAGS } else { 0 };
            let stripped = rf.strip(raw) & !deny;
            let cleared = raw & !stripped;
            if cleared != 0 {
                rec.flags = stripped;
                report.decisions.push(format!("class_a:{sig}:header_flags cleared {cleared:#x}"));
            }
        }
        if self.header_only {
            return report;
        }
        let (mut in_aliases, mut in_phases, mut in_actions, mut in_perk_effect) = (false, false, false, false);
        // PACK procedure names and data types are strings, never struct bytes.
        let named = slots::walk(&self.target_defs, &self.tflags, &rec.sig, &rec.subs);
        for k in 0..rec.subs.len() {
            if matches!(named[k].enc, Enc::PackPnam | Enc::PackCnam) {
                continue;
            }
            let sub = String::from_utf8_lossy(&rec.subs[k].sig).into_owned();
            if sig == "PERK" {
                match sub.as_str() {
                    "PRKE" => in_perk_effect = true,
                    "PRKF" => in_perk_effect = false,
                    "DATA" if in_perk_effect => continue,
                    _ => {}
                }
            }
            if sig == "QUST" && sub == "ANAM" {
                in_aliases = true;
            }
            if in_aliases && sub == "FNAM" {
                self.alias_flags(rec, kinds, k, &sig, &mut report);
                continue;
            }
            if sig == "SCEN" {
                if sub == "HNAM" && !in_actions {
                    in_phases = true;
                } else if sub == "ANAM" {
                    in_phases = false;
                    in_actions = true;
                }
                if sub == "FNAM" && (in_actions || in_phases) {
                    let (scope, width) = if in_actions { ("actions", 4) } else { ("phases", 2) };
                    self.scen_flags(rec, kinds, k, &sig, scope, width, &mut report);
                    continue;
                }
            }
            let Some(sub_def) = def.subrecords.iter().find(|s| s.id == sub) else { continue };
            self.subrecord(shape_rec, rec, kinds, k, sub_def, &sig, &sub, &mut report);
        }
        report
    }

    fn scalar_prefix(rec: &TRec, kind: Kind, k: usize, width: usize) -> Option<(u32, usize)> {
        let d = &rec.subs[k].data;
        match kind {
            Kind::Bytes | Kind::Relaid if d.len() >= width => Some((le(&d[..width]) as u32, width)),
            Kind::Uint(w) | Kind::Int(w) => Some((le(d) as u32, usize::from(w).min(d.len()))),
            _ => None,
        }
    }

    fn alias_flags(&self, rec: &mut TRec, kinds: &[Kind], k: usize, sig: &str, report: &mut Report) {
        let Some((raw, width)) = Self::scalar_prefix(rec, kinds[k], k, 4) else { return };
        let masked = raw & self.alias_mask;
        if masked != raw {
            put(&mut rec.subs[k].data[..width], u128::from(masked));
            report.decisions.push(format!("class_a:{sig}.FNAM:alias_flags {raw:#x}->{masked:#x}"));
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn scen_flags(&self, rec: &mut TRec, kinds: &[Kind], k: usize, sig: &str, scope: &str, width: usize, report: &mut Report) {
        let Some(mask) = self.schema.enum_def_at_in_scope("SCEN", "FNAM", Some(scope)).filter(|e| e.is_flags()).map(|e| e.valid_flag_mask() as u32).filter(|m| *m != 0) else {
            return;
        };
        let Some((raw, width)) = Self::scalar_prefix(rec, kinds[k], k, width) else { return };
        let masked = raw & mask;
        if masked != raw {
            put(&mut rec.subs[k].data[..width], u128::from(masked));
            report.decisions.push(format!("class_a:{sig}.FNAM:{scope}_flags {raw:#x}->{masked:#x}"));
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn subrecord(&self, shape_rec: &Sig, rec: &mut TRec, kinds: &mut [Kind], k: usize, def: &SchemaSubrecordJson, sig: &str, sub: &str, report: &mut Report) {
        match kinds[k] {
            // Raw bytes (and target-laid rule structs): masked by field offset.
            Kind::Bytes | Kind::Relaid | Kind::Fitted => {
                if def.fields.iter().any(|f| f.enum_ref.is_some()) || def.union_variants.iter().any(|v| v.fields.iter().any(|f| f.enum_ref.is_some())) {
                    // Fields past the target's struct size are not read: the encoder clamps the bytes later.
                    let size = def.codec.as_deref().filter(|c| c.starts_with("struct:")).and_then(crate::default::value::fixed_size);
                    let data = &mut rec.subs[k].data;
                    let end = size.map_or(data.len(), |n| n.min(data.len()));
                    self.mask_struct_bytes(&mut data[..end], sig, sub, report);
                }
            }
            Kind::Hand(h) => {
                if !def.fields.is_empty() {
                    let shape = hand::shape(&self.source_defs, shape_rec, &rec.subs[k].sig, h, &rec.subs[k].data);
                    if let Some(shape) = shape {
                        self.shape_fields(&mut rec.subs[k].data, &shape, &def.fields, sig, sub, report);
                    }
                }
            }
            kind => {
                if let Some(edef) = def.enum_ref.as_deref().and_then(|r| self.schema.enum_def(r)) {
                    scalar(&mut rec.subs[k].data, &mut kinds[k], kind, edef, sig, sub, report);
                }
            }
        }
    }

    fn mask_struct_bytes(&self, buf: &mut [u8], sig: &str, sub: &str, report: &mut Report) {
        let layout = self.schema.struct_field_layout_versioned(sig, sub, Some(TARGET_FORM_VERSION));
        if layout.is_empty() {
            return;
        }
        let single_full = layout.len() == 1 && layout[0].offset == 0;
        for field in &layout {
            let Some(edef) = field.enum_ref.and_then(|r| self.schema.enum_def(r)) else { continue };
            let off = field.offset;
            let width = if single_full { buf.len().min(8) } else { field.width };
            if width == 0 || width > 8 || off.saturating_add(width) > buf.len() {
                continue;
            }
            let cur = le(&buf[off..off + width]) as i128;
            let new = if edef.is_flags() {
                cur & edef.valid_flag_mask()
            } else if let Some(truth) = bool_value(edef, cur) {
                truth
            } else if edef.contains_value(cur) || unset_sentinel(cur, width) {
                cur
            } else {
                edef.fallback_value().unwrap_or(0)
            };
            if new != cur {
                put(&mut buf[off..off + width], new as u128);
                report.decisions.push(format!("class_a:{sig}.{}:{} {cur:#x}->{new:#x}", field.field_path, if edef.is_flags() { "flags" } else { "enum" }));
            }
        }
    }

    /// Structs by field name, lists item by item; a leaf with an enum ref is masked or clamped in place.
    fn shape_fields(&self, data: &mut [u8], shape: &Shape, defs: &[SchemaFieldJson], sig: &str, path: &str, report: &mut Report) {
        let structs: Vec<&[Field]> = match shape {
            Shape::Struct(fields) => vec![fields],
            Shape::Rows(rows) => rows.iter().map(Vec::as_slice).collect(),
            Shape::Rdot { .. } | Shape::One(_) | Shape::List(_) => return,
        };
        for fields in structs {
            for field in fields {
                let Some(fd) = defs.iter().find(|d| d.id == field.name || d.display_label.as_deref() == Some(&*field.name)) else { continue };
                let child = format!("{path}.{}", field.name);
                if let Some(edef) = fd.enum_ref.as_deref().and_then(|r| self.schema.enum_def(r)) {
                    leaf(data, field, edef, sig, &child, report);
                }
            }
        }
    }
}

fn leaf(data: &mut [u8], field: &Field, edef: &SchemaEnumJson, sig: &str, path: &str, report: &mut Report) {
    let bytes = &mut data[field.off..field.off + field.width];
    let cur: i128 = match field.leaf {
        Leaf::Uint => le(bytes) as i128,
        Leaf::Int => sign_extend(le(bytes), field.width) as i128,
        Leaf::Float if field.width == 4 => f32::from_le_bytes(bytes[..4].try_into().unwrap()) as i128,
        _ => return,
    };
    let Some((new, what)) = check(edef, cur) else { return };
    put(bytes, new as u128);
    report.decisions.push(format!("class_a:{sig}.{path}:{what}"));
}

fn check(edef: &SchemaEnumJson, cur: i128) -> Option<(i128, String)> {
    if edef.is_flags() {
        let masked = cur & edef.valid_flag_mask();
        (masked != cur).then(|| (masked, format!("flags {cur:#x}->{masked:#x}")))
    } else if let Some(truth) = bool_value(edef, cur) {
        (truth != cur).then(|| (truth, format!("bool {cur}->{truth}")))
    } else if !edef.contains_value(cur) && !unset_sentinel(cur, 0) {
        let fb = edef.fallback_value().unwrap_or(0);
        Some((fb, format!("enum {cur}->{fb}")))
    } else {
        None
    }
}

fn scalar(data: &mut Vec<u8>, kind_slot: &mut Kind, kind: Kind, edef: &SchemaEnumJson, sig: &str, sub: &str, report: &mut Report) {
    let cur: i128 = match kind {
        Kind::Uint(_) => le(data) as i128,
        Kind::Int(w) => sign_extend(le(data), usize::from(w)) as i128,
        Kind::Float if data.len() == 4 => f32::from_le_bytes(data[..4].try_into().unwrap()) as i128,
        Kind::Str => {
            let text = crate::default::zstring(data);
            match edef.value_for_token_or_label(&text) {
                Some(v) => v,
                None => {
                    if !edef.is_flags() {
                        let fb = edef.fallback_value().unwrap_or(0);
                        *data = (fb as i64).to_le_bytes().to_vec();
                        *kind_slot = Kind::Int(8);
                        report.decisions.push(format!("class_a:{sig}.{sub}:enum_label_unresolved->{fb}"));
                    }
                    return;
                }
            }
        }
        _ => return,
    };
    let Some((new, what)) = check(edef, cur) else { return };
    match kind {
        Kind::Uint(_) | Kind::Int(_) => put(data, new as u128),
        _ => {
            *data = (new as i64).to_le_bytes().to_vec();
            *kind_slot = Kind::Int(8);
        }
    }
    report.decisions.push(format!("class_a:{sig}.{sub}:{what}"));
}

/// A bool has no unset value: FO76 stores true as any nonzero (0xFF, 0xF7 in AIDT/XBSD bytes).
fn bool_value(edef: &SchemaEnumJson, value: i128) -> Option<i128> {
    (edef.id == "bool_enum").then_some(i128::from(value != 0))
}

fn unset_sentinel(value: i128, width: usize) -> bool {
    if value == -1 {
        return true;
    }
    match width {
        1 => value == 0xFF,
        2 => value == 0xFFFF,
        4 => value == 0xFFFF_FFFF,
        8 => value == u64::MAX as i128,
        _ => matches!(value, 0xFF | 0xFFFF | 0xFFFF_FFFF) || value == u64::MAX as i128,
    }
}

fn le(bytes: &[u8]) -> u64 {
    bytes.iter().take(8).enumerate().fold(0, |v, (i, &b)| v | u64::from(b) << (8 * i))
}

fn sign_extend(v: u64, width: usize) -> i64 {
    if width == 0 || width >= 8 {
        return v as i64;
    }
    let shift = 64 - 8 * width as u32;
    ((v << shift) as i64) >> shift
}

fn put(bytes: &mut [u8], value: u128) {
    for (i, b) in bytes.iter_mut().enumerate() {
        *b = (value >> (8 * i)) as u8;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cross_game_masks_header_flags_only() {
        use conv_core::plugin::Sub;
        for source in ["fnv", "fo3", "skyrimse", "oblivion", "starfield"] {
            let (fo4, src) = (Arc::new(Defs::for_game("fo4").unwrap()), Arc::new(Defs::for_game(source).unwrap()));
            let class_a = ClassA::cross_game(fo4, src).unwrap();
            let mut dest = 50i32.to_le_bytes().to_vec();
            dest.extend([1, 0x41, 0, 0]);
            let mut rec = TRec {
                sig: *b"PROJ",
                key: crate::site::FormKey { plugin: 0, local: 0x800 },
                flags: 1 << 27 | 1 << 5,
                version_control: 0,
                form_version: 131,
                version2: 0,
                subs: vec![Sub { sig: *b"DEST", data: dest }, Sub { sig: *b"DATA", data: vec![0xFF; 4] }],
                sites: Vec::new(),
                warnings: Vec::new(),
            };
            let mut kinds = vec![Kind::Bytes, Kind::Bytes];
            class_a.apply(b"PROJ", &mut rec, &mut kinds);
            assert_eq!(rec.flags, 1 << 5, "{source}: bit 27 has no FO4 PROJ meaning; deleted stays");
            assert_eq!(rec.subs[0].data[5], 0x41, "{source}: subrecords are left in source layout");
            assert_eq!(rec.subs[1].data, [0xFF; 4], "{source}: subrecords are left in source layout");
        }
    }
}

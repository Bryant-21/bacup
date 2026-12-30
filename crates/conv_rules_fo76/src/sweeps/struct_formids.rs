//! Remaps struct-internal FormIDs the translate-time FormKey remap never reached: raw `struct:` bytes
//! (LCEP/ACEP/LCUN actor/ref, RACE DATA, MGEF DATA, ...) kept their FO76 master byte 0.
//! - Byte rows: every width-4 formlink field of the subrecord's FO4 (form version 131) layout, row by row, is
//!   rewritten source object id -> target FormID through the mapper. Index 0 is ambiguous after encoding: an
//!   object id the first target master owns with a signature the field accepts is kept. A quest alias's links
//!   (`ALLA`) hold only what the source wrote, so there it is kept only when a source form maps to it.
//! - Decoded rows (formid arrays and the rows the decoder split out): each FormKey leaf that is a mapper
//!   source key is replaced by its target.
//! - PACK/FACT value-selected unions (`PTDA`/`PLDT`/`PLVD`/`PDTO`): the value is remapped when the union's
//!   type holds a FormID.
//!
//! Only records whose schema can hold such FormIDs are visited: a formid array is remapped in those records
//! only.

use conv_core::error::ConversionError;
use std::sync::Arc;

use rustc_hash::FxHashMap;
use serde::Deserialize;

use conv_core::plugin::{Rec, Sig};
use conv_core::world::{FormKey, World};
use esp_authoring_core::plugin_runtime::CompiledSchema;

use crate::decoded::{Decoder, Shape};
use crate::family::{Ctx, Tally, target_sigs, u32_at, zstring};
use crate::sweeps::faction_relations::encoded_targets_by_source_object_id;

pub fn run(world: &mut World<'_>, ctx: &Ctx) -> Result<Tally, ConversionError> {
    let mut tally = Tally::default();
    let encoded = encoded_targets_by_source_object_id(world);
    let by_source: FxHashMap<FormKey, FormKey> = world.mappings().collect();
    if encoded.is_empty() && by_source.is_empty() {
        return Ok(tally);
    }
    let decoder = Decoder::for_game(&ctx.target_game)?;
    let compiled = esp_authoring_core::plugin_runtime::compiled_schema_for_game_str(&ctx.target_game)?;
    let candidates = candidate_sigs(&ctx.target_game, &compiled)?;
    let first_master_sigs = world.masters.first().map(|master| {
        let own = master.own_index();
        target_sigs(&decoder.defs)
            .into_iter()
            .flat_map(|sig| master.form_ids(&sig).iter().filter(move |raw| *raw >> 24 == own).map(move |raw| (raw & 0x00FF_FFFF, sig)))
            .filter(|(id, _)| *id != 0)
            .collect::<FxHashMap<u32, Sig>>()
    });
    let remap = Remap { compiled: &compiled, form_version: crate::family::target_form_version(&ctx.target_game), first_master_sigs: first_master_sigs.as_ref(), encoded: &encoded };
    for sig in target_sigs(&decoder.defs).into_iter().filter(|s| candidates.contains(s)) {
        for raw in world.target_form_ids(&sig) {
            let Some(mut rec) = world.target_record(raw) else { continue };
            let mut changed = remap.bytes(&decoder, &mut rec);
            changed |= remap_leaves(world, &decoder, &mut rec, &by_source);
            if matches!(&rec.sig, b"PACK" | b"FACT") {
                changed |= remap_union_values(&mut rec, &encoded);
            }
            if changed {
                tally.upserts.push(world.encode_target_record(rec)?);
                tally.changed += 1;
            }
        }
    }
    Ok(tally)
}

struct Remap<'a> {
    compiled: &'a Arc<CompiledSchema>,
    form_version: u16,
    first_master_sigs: Option<&'a FxHashMap<u32, Sig>>,
    encoded: &'a FxHashMap<u32, u32>,
}

impl Remap<'_> {
    fn bytes(&self, decoder: &Decoder, rec: &mut Rec) -> bool {
        if self.encoded.is_empty() {
            return false;
        }
        let record_sig = String::from_utf8_lossy(&rec.sig).into_owned();
        let shapes = decoder.shapes(rec);
        let mut changed = false;
        let mut package_inputs = false;
        let mut numeric_input = false;
        for (sub, shape) in rec.subs.iter_mut().zip(shapes) {
            if rec.sig == *b"PACK" {
                match &sub.sig {
                    b"PKCU" => (package_inputs, numeric_input) = (true, false),
                    b"XNAM" => (package_inputs, numeric_input) = (false, false),
                    b"ANAM" if package_inputs => numeric_input = matches!(zstring(&sub.data).as_str(), "Bool" | "Int" | "Float"),
                    b"CNAM" if package_inputs && numeric_input => continue,
                    _ => {}
                }
            }
            if shape != Shape::Bytes {
                continue;
            }
            let sub_sig = String::from_utf8_lossy(&sub.sig).into_owned();
            let layout = self.compiled.struct_field_layout_versioned(&record_sig, &sub_sig, Some(self.form_version));
            let (row, fields): (usize, Vec<(usize, Vec<Sig>)>) = if layout.is_empty() {
                match crate::family::formid_layout(self.compiled, &record_sig, &sub_sig, self.form_version) {
                    Some(l) if l.stride > 4 => (l.stride, l.slots.into_iter().map(|s| (s.offset, s.targets)).collect()),
                    _ => continue,
                }
            } else {
                let row = layout.iter().map(|f| f.offset + f.width).max().unwrap_or(0);
                let sigs = |t: &[String]| t.iter().filter_map(|t| <Sig>::try_from(t.as_bytes()).ok()).collect();
                (row, layout.iter().filter(|f| f.width == 4 && !f.formlink_targets.is_empty()).map(|f| (f.offset, sigs(f.formlink_targets))).collect())
            };
            if row == 0 || sub.data.len() % row != 0 {
                continue;
            }
            for base in (0..sub.data.len()).step_by(row) {
                for (offset, targets) in &fields {
                    let at = base + offset;
                    let Some(raw) = u32_at(&sub.data, at) else { continue };
                    if raw >> 24 == 0 {
                        let preserve = self.first_master_sigs.is_none_or(|sigs| {
                            sigs.get(&(raw & 0x00FF_FFFF)).is_some_and(|sig| targets.iter().any(|t| t.eq_ignore_ascii_case(sig)))
                        });
                        if preserve && (sub.sig != *b"ALLA" || self.encoded.values().any(|target| *target == raw)) {
                            continue;
                        }
                    }
                    changed |= rewrite_formid_at(&mut sub.data, at, self.encoded);
                }
            }
        }
        changed
    }
}

fn rewrite_formid_at(data: &mut [u8], at: usize, encoded: &FxHashMap<u32, u32>) -> bool {
    let Some(raw) = u32_at(data, at) else { return false };
    if raw == 0 || raw >> 24 != 0 {
        return false;
    }
    match encoded.get(&raw) {
        Some(target) if *target != raw => {
            data[at..at + 4].copy_from_slice(&target.to_le_bytes());
            true
        }
        _ => false,
    }
}

fn remap_leaves(world: &World<'_>, decoder: &Decoder, rec: &mut Rec, by_source: &FxHashMap<FormKey, FormKey>) -> bool {
    if by_source.is_empty() {
        return false;
    }
    let shapes = decoder.shapes(rec);
    let mut changed = false;
    for site in decoder.sites(rec) {
        if shapes[site.sub] != Shape::Leaves {
            continue;
        }
        let data = &mut rec.subs[site.sub].data;
        let Some(raw) = u32_at(data, site.offset).filter(|raw| *raw & 0x00FF_FFFF != 0) else { continue };
        let leaf = world.target_key(raw);
        let Some(target) = by_source.get(&leaf).filter(|t| **t != leaf) else { continue };
        let Some(encoded) = world.target_raw(*target) else { continue };
        data[site.offset..site.offset + 4].copy_from_slice(&encoded.to_le_bytes());
        changed = true;
    }
    changed
}

fn union_type_holds_formid(sub: &Sig, kind: i32) -> bool {
    match sub {
        b"PTDA" => matches!(kind, 0 | 1 | 3 | 7),
        b"PLDT" | b"PLVD" => matches!(kind, 0 | 1 | 4 | 6),
        b"PDTO" => kind == 0,
        _ => false,
    }
}

fn remap_union_values(rec: &mut Rec, encoded: &FxHashMap<u32, u32>) -> bool {
    let mut changed = false;
    for sub in &mut rec.subs {
        if !matches!(&sub.sig, b"PTDA" | b"PLDT" | b"PLVD" | b"PDTO") || sub.data.len() < 8 {
            continue;
        }
        let kind = i32::from_le_bytes(sub.data[..4].try_into().unwrap());
        if union_type_holds_formid(&sub.sig, kind) {
            changed |= rewrite_formid_at(&mut sub.data, 4, encoded);
        }
    }
    changed
}

#[derive(Deserialize)]
struct SchemaJson {
    #[serde(default)]
    records: Vec<RecordJson>,
}

#[derive(Deserialize)]
struct RecordJson {
    id: String,
    #[serde(default)]
    subrecords: Vec<SubrecordJson>,
}

#[derive(Deserialize)]
struct SubrecordJson {
    id: String,
    #[serde(default)]
    codec: Option<String>,
    #[serde(default)]
    fields: Vec<FieldJson>,
    #[serde(default)]
    union_variants: Vec<FieldJson>,
}

#[derive(Deserialize)]
struct FieldJson {
    #[serde(default)]
    kind: String,
    #[serde(default)]
    codec: Option<String>,
    #[serde(default)]
    fields: Vec<FieldJson>,
    #[serde(default)]
    union_variants: Vec<FieldJson>,
}

fn field_may_hold_formids(field: &FieldJson) -> bool {
    field.kind.to_ascii_lowercase().contains("formid")
        || field.codec.as_deref().is_some_and(|c| c.to_ascii_lowercase().contains("formid"))
        || field.fields.iter().chain(&field.union_variants).any(field_may_hold_formids)
}

/// Record signatures that may hold struct-internal FormIDs: PACK, FACT, and any record with a width-4
/// formlink in an FO4 struct layout or a struct-like subrecord with FormID fields.
fn candidate_sigs(game: &str, compiled: &CompiledSchema) -> Result<Vec<Sig>, ConversionError> {
    let json = esp_authoring_core::schema_registry::schema_json_for_game(game).ok_or_else(|| ConversionError::InvalidData(format!("no schema for {game}")))?;
    let schema: SchemaJson = serde_json::from_str(json).map_err(|e| ConversionError::context(format!("{game} schema: {e}"), e))?;
    let mut sigs = Vec::new();
    for record in &schema.records {
        let Ok(sig) = <Sig>::try_from(record.id.as_bytes()) else { continue };
        let candidate = matches!(&sig, b"PACK" | b"FACT")
            || record.subrecords.iter().any(|sub| {
                let layout = compiled.struct_field_layout_versioned(&record.id, &sub.id, Some(crate::family::target_form_version(game)));
                let codec = sub.codec.as_deref().unwrap_or("");
                let structish = codec.starts_with("struct:") || codec.starts_with("array_struct:") || !sub.fields.is_empty() || !sub.union_variants.is_empty();
                layout.iter().any(|f| f.width == 4 && !f.formlink_targets.is_empty())
                    || (structish && sub.fields.iter().chain(&sub.union_variants).any(field_may_hold_formids))
            });
        if candidate {
            sigs.push(sig);
        }
    }
    Ok(sigs)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn union_values_remap_only_formid_variants() {
        let union = |sig: &[u8; 4], kind: i32, raw: u32| {
            let mut data = kind.to_le_bytes().to_vec();
            data.extend(raw.to_le_bytes());
            data.extend(0u32.to_le_bytes());
            conv_core::plugin::Sub { sig: *sig, data }
        };
        let mut rec = Rec { sig: *b"PACK", form_id: 1, flags: 0, version_control: 0, form_version: 131, version2: 0, subs: vec![union(b"PTDA", 0, 0x8A483A), union(b"PTDA", 2, 0xF)] };
        let encoded = FxHashMap::from_iter([(0x8A483A, 0x078A483A), (0xF, 0x0700000F)]);
        assert!(remap_union_values(&mut rec, &encoded));
        assert_eq!(u32_at(&rec.subs[0].data, 4), Some(0x078A483A));
        assert_eq!(u32_at(&rec.subs[1].data, 4), Some(0xF));
    }

    #[test]
    fn a_slot_link_takes_the_converted_keyword_over_a_master_keyword_of_the_same_number() {
        let compiled = esp_authoring_core::plugin_runtime::compiled_schema_for_game_str("fo4").unwrap();
        let decoder = Decoder::for_game("fo4").unwrap();
        let first_master_sigs = FxHashMap::from_iter([(0x1090F5, *b"KYWD"), (0x02FD66, *b"KYWD")]);
        let encoded = FxHashMap::from_iter([(0x1090F5, 0x081090F5), (0x02FD66, 0x02FD66)]);
        let remap = Remap { compiled: &compiled, form_version: 131, first_master_sigs: Some(&first_master_sigs), encoded: &encoded };
        let links: Vec<u8> = [0x1090F5u32, 0, 0x02FD66, 4].iter().flat_map(|v| v.to_le_bytes()).collect();
        let mut rec = Rec { sig: *b"QUST", form_id: 0x0824_5337, flags: 0, version_control: 0, form_version: 131, version2: 0, subs: vec![conv_core::plugin::Sub { sig: *b"ALLA", data: links }] };
        assert!(remap.bytes(&decoder, &mut rec));
        assert_eq!((u32_at(&rec.subs[0].data, 0), u32_at(&rec.subs[0].data, 8)), (Some(0x081090F5), Some(0x02FD66)));
    }

    #[test]
    fn regn_rdot_rows_remap_source_ids_a_master_holds_with_another_type() {
        let compiled = esp_authoring_core::plugin_runtime::compiled_schema_for_game_str("fo4").unwrap();
        let decoder = Decoder::for_game("fo4").unwrap();
        let first_master_sigs = FxHashMap::from_iter([(0x0155A9, *b"LAND"), (0x1234, *b"STAT")]);
        let encoded = FxHashMap::from_iter([(0x0155A9, 0x070155A9), (0x1234, 0x07001234)]);
        let remap = Remap { compiled: &compiled, form_version: 131, first_master_sigs: Some(&first_master_sigs), encoded: &encoded };
        let mut rdot = vec![0u8; 104];
        rdot[..4].copy_from_slice(&0x0155A9u32.to_le_bytes());
        rdot[52..56].copy_from_slice(&0x1234u32.to_le_bytes());
        let mut rec = Rec { sig: *b"REGN", form_id: 0x0700_0800, flags: 0, version_control: 0, form_version: 131, version2: 0, subs: vec![conv_core::plugin::Sub { sig: *b"RDOT", data: rdot }] };
        assert!(remap.bytes(&decoder, &mut rec));
        assert_eq!(u32_at(&rec.subs[0].data, 0), Some(0x070155A9));
        assert_eq!(u32_at(&rec.subs[0].data, 52), Some(0x1234));
    }
}

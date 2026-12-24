//! Flattens FO76/Starfield parent includes into the mod that includes them. In FO4, only a mod collection
//! (record flag 0x80, DATA form type `NONE`) has includes, and the game attaches one of them at random. FO76
//! also lets an ordinary mod include parents (`_PARENT_mod_WEAPON_GENERIC_*`) and inherit their properties.
//! The FO4 CK shows such a mod as a collection, and the game never applies the parents' properties. For each
//! non-collection OMOD with includes, the included OMODs' DATA properties are appended recursively
//! (cycle-safe) and the includes zeroed.

use conv_core::error::ConversionError;
use rustc_hash::{FxHashMap, FxHashSet};

use conv_core::engine::RunContext;
use conv_core::world::World;

use super::omod_data::{DataLayout, INCLUDE_ROW_LEN, PROPERTY_ROW_LEN, form_type, layout};
use super::templates::property_rows_span;
use super::{Ctx, Tally, records_of_sig, u32_at};

const RECORD_FLAG_MOD_COLLECTION: u32 = 0x80;
const VALUE_TYPE_FORMID_INT: u8 = 4;
const VALUE_TYPE_FORMID_FLOAT: u8 = 6;
const KEYWORD_TYPE_MOD_ASSOCIATION: u32 = 5;

fn is_mod_collection(flags: u32, data: &[u8]) -> bool {
    flags & RECORD_FLAG_MOD_COLLECTION != 0 || form_type(data) == Some(u32::from_le_bytes(*b"NONE"))
}

pub fn applies(run: &RunContext<'_>) -> bool {
    run.is_pair("fo76", "fo4") || run.is_pair("starfield", "fo4")
}

pub fn run(world: &mut World<'_>, _: &Ctx) -> Result<Tally, ConversionError> {
    let mut report = Tally::default();
    let world = &*world;
    let mut omods = records_of_sig(world, b"OMOD");
    let encoded = |form_id: u32| world.target_raw(world.target_key(form_id));

    let mut data_by_form_id: FxHashMap<u32, Vec<u8>> = FxHashMap::default();
    let mut collections = FxHashSet::default();
    for record in &omods {
        let Some(data) = record.first(b"DATA") else { continue };
        let Some(id) = encoded(record.form_id).filter(|_| layout(data).is_some()) else { continue };
        if is_mod_collection(record.flags, data) {
            collections.insert(id);
        }
        data_by_form_id.insert(id, data.to_vec());
    }

    let mut touched = FxHashSet::default();
    for record in omods.iter_mut() {
        let (form_id, flags) = (record.form_id, record.flags);
        let Some(data) = record.first_mut(b"DATA") else { continue };
        let Some(layout) = layout(data) else { continue };
        let Some(id) = encoded(form_id) else { continue };
        if layout.include_count == 0 || is_mod_collection(flags, data) {
            continue;
        }
        let mut visited = FxHashSet::from_iter([id]);
        let mut inlined = Vec::new();
        for include in include_ids(data, &layout) {
            collect_properties(include, &data_by_form_id, &collections, &mut visited, &mut inlined);
        }
        *data = rebuild(data, &layout, &inlined);
        touched.insert(form_id);
        report.changed += 1;
    }

    let mut mod_association = ModAssociation { world, cache: FxHashMap::default() };
    for record in omods.iter_mut() {
        let form_id = record.form_id;
        let Some(data) = record.first_mut(b"DATA") else { continue };
        let Some(layout) = layout(data) else { continue };
        if strip_mod_association_rows(data, 4, layout.properties_start, layout.property_count, &mut |id| {
            mod_association.is(id)
        }) {
            touched.insert(form_id);
            report.changed += 1;
        }
    }
    report.upserts = omods.into_iter().filter(|r| touched.contains(&r.form_id)).collect();

    for sig in [*b"WEAP", *b"ARMO", *b"NPC_"] {
        for mut record in records_of_sig(world, &sig) {
            let mut changed = false;
            for sub in record.subs.iter_mut().filter(|s| s.sig == *b"OBTS") {
                let Some((start, count)) = property_rows_span(&sub.data) else { continue };
                changed |= strip_mod_association_rows(&mut sub.data, 4, start, count, &mut |id| mod_association.is(id));
            }
            if changed {
                report.upserts.push(record);
                report.changed += 1;
            }
        }
    }
    Ok(report)
}

fn include_ids(data: &[u8], layout: &DataLayout) -> Vec<u32> {
    (0..layout.include_count).filter_map(|i| u32_at(data, layout.includes_start + i * INCLUDE_ROW_LEN)).collect()
}

fn collect_properties(
    head: u32,
    data_by_form_id: &FxHashMap<u32, Vec<u8>>,
    collections: &FxHashSet<u32>,
    visited: &mut FxHashSet<u32>,
    out: &mut Vec<u8>,
) {
    // A collection picks one member at random; inlining it would apply every member at once.
    if collections.contains(&head) || !visited.insert(head) {
        return;
    }
    let Some(bytes) = data_by_form_id.get(&head) else { return };
    let Some(layout) = layout(bytes) else { return };
    out.extend_from_slice(&bytes[layout.properties_start..layout.properties_end]);
    for include in include_ids(bytes, &layout) {
        collect_properties(include, data_by_form_id, collections, visited, out);
    }
}

fn rebuild(original: &[u8], layout: &DataLayout, inlined: &[u8]) -> Vec<u8> {
    let mut out = original[..layout.includes_start].to_vec();
    out.extend_from_slice(&original[layout.properties_start..layout.properties_end]);
    out.extend_from_slice(inlined);
    out[0..4].copy_from_slice(&0u32.to_le_bytes());
    out[4..8].copy_from_slice(&((layout.property_count + inlined.len() / PROPERTY_ROW_LEN) as u32).to_le_bytes());
    out
}

fn strip_mod_association_rows(
    bytes: &mut Vec<u8>,
    count_offset: usize,
    start: usize,
    count: usize,
    is_mod_association: &mut dyn FnMut(u32) -> bool,
) -> bool {
    let Some(end) = count.checked_mul(PROPERTY_ROW_LEN).and_then(|l| start.checked_add(l)) else { return false };
    if end > bytes.len() {
        return false;
    }
    let mut kept = Vec::with_capacity(end - start);
    for row in bytes[start..end].chunks_exact(PROPERTY_ROW_LEN) {
        let form_id = u32::from_le_bytes(row[12..16].try_into().unwrap());
        let formid_valued = matches!(row[0], VALUE_TYPE_FORMID_INT | VALUE_TYPE_FORMID_FLOAT);
        if !(formid_valued && form_id != 0 && is_mod_association(form_id)) {
            kept.extend_from_slice(row);
        }
    }
    let kept_count = kept.len() / PROPERTY_ROW_LEN;
    if kept_count == count {
        return false;
    }
    bytes.splice(start..end, kept);
    bytes[count_offset..count_offset + 4].copy_from_slice(&(kept_count as u32).to_le_bytes());
    true
}

/// Whether a FormID in the output's numbering is a KYWD with TNAM == ModAssociation; one that does not
/// resolve to a KYWD is never treated as one.
struct ModAssociation<'w, 'h> {
    world: &'w World<'h>,
    cache: FxHashMap<u32, bool>,
}

impl ModAssociation<'_, '_> {
    fn is(&mut self, form_id: u32) -> bool {
        let world = self.world;
        *self.cache.entry(form_id).or_insert_with(|| {
            let fk = world.target_key(form_id);
            let record = if world.is_target_plugin(fk) {
                world.target.read(form_id)
            } else {
                world.masters.iter().find(|m| m.name.eq_ignore_ascii_case(world.name(fk))).and_then(|m| m.read((m.own_index() << 24) | fk.local))
            };
            record.is_some_and(|r| {
                r.sig == *b"KYWD" && r.first(b"TNAM").and_then(|t| u32_at(t, 0)) == Some(KEYWORD_TYPE_MOD_ASSOCIATION)
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn data(includes: &[u32], properties: &[[u8; PROPERTY_ROW_LEN]]) -> Vec<u8> {
        let mut out = vec![0u8; 28];
        out[0..4].copy_from_slice(&(includes.len() as u32).to_le_bytes());
        out[4..8].copy_from_slice(&(properties.len() as u32).to_le_bytes());
        out[10..14].copy_from_slice(b"WEAP");
        for id in includes {
            out.extend_from_slice(&id.to_le_bytes());
            out.extend_from_slice(&[0, 0, 1]);
        }
        properties.iter().for_each(|p| out.extend_from_slice(p));
        out
    }

    fn row(value_type: u8, property: u16, value1: u32) -> [u8; PROPERTY_ROW_LEN] {
        let mut row = [0u8; PROPERTY_ROW_LEN];
        row[0] = value_type;
        row[8..10].copy_from_slice(&property.to_le_bytes());
        row[12..16].copy_from_slice(&value1.to_le_bytes());
        row
    }

    #[test]
    fn includes_inline_depth_first_once_and_skip_collections() {
        let (a, b, c, collection) = (0x0800_0001, 0x0800_0002, 0x0800_0003, 0x0800_0004);
        let by_id = FxHashMap::from_iter([
            (a, data(&[b, a, collection], &[row(1, 10, 0)])),
            (b, data(&[c], &[row(1, 11, 0)])),
            (c, data(&[b], &[row(1, 12, 0)])),
            (collection, data(&[], &[row(1, 13, 0)])),
        ]);
        let collections = FxHashSet::from_iter([collection]);
        let mut out = Vec::new();
        collect_properties(a, &by_id, &collections, &mut FxHashSet::default(), &mut out);
        let ids: Vec<u16> = out.chunks_exact(PROPERTY_ROW_LEN).map(|r| u16::from_le_bytes([r[8], r[9]])).collect();
        assert_eq!(ids, vec![10, 11, 12]);

        let original = data(&[a], &[row(1, 9, 0)]);
        let rebuilt = rebuild(&original, &layout(&original).unwrap(), &out);
        let new = layout(&rebuilt).unwrap();
        assert_eq!((new.include_count, new.property_count), (0, 4));
    }

    #[test]
    fn only_formid_rows_naming_a_mod_association_are_stripped() {
        let mut bytes = data(&[], &[row(4, 31, 0x10), row(1, 32, 0x10), row(6, 33, 0x20), row(4, 34, 0x10)]);
        let start = layout(&bytes).unwrap().properties_start;
        assert!(strip_mod_association_rows(&mut bytes, 4, start, 4, &mut |id| id == 0x10));
        let ids: Vec<u16> = bytes[start..].chunks_exact(PROPERTY_ROW_LEN).map(|r| u16::from_le_bytes([r[8], r[9]])).collect();
        assert_eq!(ids, vec![32, 33]);
        assert_eq!(u32_at(&bytes, 4), Some(2));
        assert!(!strip_mod_association_rows(&mut bytes, 4, start, 2, &mut |id| id == 0x10));
    }
}

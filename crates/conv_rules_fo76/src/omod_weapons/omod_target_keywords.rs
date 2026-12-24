//! Restores the FO76 target keywords (`MNAM`) the translator dropped on OMODs, and isolates the mods no
//! object template reaches. Each target OMOD gets back every source `MNAM` keyword that maps to a keyword in
//! the output or its masters. An OMOD left without a target keyword that no weapon/armor/actor template
//! includes (directly or through OMOD includes), or whose EditorID starts with `zzz`, gets the dummy
//! ModAssociation keyword `B21_ma_none` as its only target, so the workbench never offers it on unrelated
//! items.

use conv_core::error::ConversionError;
use rustc_hash::{FxHashMap, FxHashSet};

use conv_core::plugin::{Rec, Sub};
use conv_core::world::{FormKey, World};

use super::omod_data::INCLUDE_ROW_LEN;
use super::{Ctx, Tally, editor_id, encode_target, records_of_sig, u32_at};

const DUMMY_KEYWORD_EDITOR_ID: &str = "B21_ma_none";
const DUMMY_KEYWORD_SOURCE_PLUGIN: &str = "__synth_omod_none__";
const KEYWORD_TYPE_MOD_ASSOCIATION: u32 = 5;

fn form_key(world: &World<'_>, masters: &[String], name: &str, raw: u32) -> Option<FormKey> {
    let index = (raw >> 24) as usize;
    if raw == 0 || index > masters.len() {
        return None;
    }
    let plugin = world.plugin_id(masters.get(index).map_or(name, String::as_str))?;
    Some(FormKey { plugin, local: raw & 0x00FF_FFFF })
}

fn target_form_key(world: &World<'_>, raw: u32) -> Option<FormKey> {
    form_key(world, &world.target.masters, &world.target.name, raw)
}

fn object_template_closure(world: &World<'_>, target_omods: &FxHashSet<FormKey>) -> FxHashSet<FormKey> {
    let mut referenced = FxHashSet::default();
    for sig in [*b"WEAP", *b"ARMO", *b"NPC_"] {
        for record in records_of_sig(world, &sig) {
            for bytes in record.subs.iter().filter(|s| s.sig == *b"OBTS" && s.data.len() >= 18).map(|s| &s.data) {
                let include_count = u32_at(bytes, 0).unwrap() as usize;
                let includes_start = 18 + bytes[15] as usize * 4;
                for index in 0..include_count {
                    let Some(raw) = u32_at(bytes, includes_start + index * 7) else { break };
                    referenced.extend(target_form_key(world, raw));
                }
            }
        }
    }
    referenced.retain(|fk| target_omods.contains(fk));

    let mut includes_by_omod: FxHashMap<FormKey, FxHashSet<FormKey>> = FxHashMap::default();
    for omod in target_omods {
        let Some(record) = world.target_raw(*omod).and_then(|raw| world.target_record(raw)) else { continue };
        let mut includes = FxHashSet::default();
        for data in record.subs.iter().filter(|s| s.sig == *b"DATA").map(|s| &s.data) {
            let Some(layout) = layout_includes(data) else { continue };
            for index in 0..layout.0 {
                includes.extend(u32_at(data, layout.1 + index * INCLUDE_ROW_LEN).and_then(|raw| target_form_key(world, raw)));
            }
        }
        includes.retain(|include| target_omods.contains(include));
        if !includes.is_empty() {
            includes_by_omod.insert(*omod, includes);
        }
    }
    let mut pending: Vec<FormKey> = referenced.iter().copied().collect();
    while let Some(omod) = pending.pop() {
        for include in includes_by_omod.get(&omod).into_iter().flatten() {
            if referenced.insert(*include) {
                pending.push(*include);
            }
        }
    }
    referenced
}

fn layout_includes(data: &[u8]) -> Option<(usize, usize)> {
    let include_count = u32_at(data, 0)? as usize;
    let item_count_offset = 24usize.checked_add((u32_at(data, 20)? as usize).checked_mul(4)?)?;
    let includes_start = item_count_offset.checked_add(4)?.checked_add((u32_at(data, item_count_offset)? as usize).checked_mul(8)?)?;
    (includes_start.checked_add(include_count.checked_mul(INCLUDE_ROW_LEN)?)? <= data.len()).then_some((include_count, includes_start))
}

fn source_omod_keywords(world: &World<'_>, target_omods: &FxHashSet<FormKey>) -> FxHashMap<FormKey, Vec<FormKey>> {
    let mut out: FxHashMap<FormKey, Vec<FormKey>> = FxHashMap::default();
    let Some(source) = world.source.as_ref() else { return out };
    let source_key = |raw: u32| form_key(world, &source.masters, &source.name, raw);
    for &raw in source.form_ids(b"OMOD") {
        let Some(source_omod) = source_key(raw) else { continue };
        let Some(target_omod) = world.map_source(source_omod).filter(|t| target_omods.contains(t)) else { continue };
        let Some(record) = source.read(raw) else { continue };
        let keywords: Vec<FormKey> = record
            .subs
            .iter()
            .filter(|s| s.sig == *b"MNAM")
            .flat_map(|s| s.data.chunks_exact(4))
            .filter_map(|c| source_key(u32::from_le_bytes(c.try_into().unwrap())))
            .collect();
        if !keywords.is_empty() {
            out.entry(target_omod).or_default().extend(keywords);
        }
    }
    for keywords in out.values_mut() {
        let mut seen = FxHashSet::default();
        keywords.retain(|fk| seen.insert(*fk));
    }
    out
}

fn is_keyword(world: &World<'_>, target_keywords: &FxHashSet<FormKey>, cache: &mut FxHashMap<FormKey, bool>, fk: FormKey) -> bool {
    if target_keywords.contains(&fk) {
        return true;
    }
    *cache.entry(fk).or_insert_with(|| {
        world
            .masters
            .iter()
            .find(|m| m.name.eq_ignore_ascii_case(world.name(fk)))
            .and_then(|m| m.read((m.own_index() << 24) | fk.local))
            .is_some_and(|r| r.sig == *b"KYWD")
    })
}

fn keyword_ids(world: &World<'_>, record: &Rec) -> Vec<u32> {
    record
        .first(b"MNAM")
        .map(|d| {
            d.chunks_exact(4)
                .map(|c| u32::from_le_bytes(c.try_into().unwrap()))
                .filter(|raw| target_form_key(world, *raw).is_some_and(|k| k.local != 0))
                .collect()
        })
        .unwrap_or_default()
}

fn set_keywords(record: &mut Rec, ids: &[u32]) {
    let bytes: Vec<u8> = ids.iter().flat_map(|id| id.to_le_bytes()).collect();
    if let Some(data) = record.first_mut(b"MNAM") {
        *data = bytes;
        return;
    }
    let at = record.subs.iter().position(|s| matches!(&s.sig, b"FNAM" | b"LNAM" | b"NAM1" | b"FLTR")).unwrap_or(record.subs.len());
    record.subs.insert(at, Sub { sig: *b"MNAM", data: bytes });
}

pub fn run(world: &mut World<'_>, ctx: &Ctx) -> Result<Tally, ConversionError> {
    let mut report = Tally::default();
    if !ctx.fo76_to_fo4 {
        return Ok(report);
    }
    let omod_ids: Vec<u32> = world.target_form_ids(b"OMOD");
    if omod_ids.is_empty() {
        return Ok(report);
    }
    let target_omods: FxHashSet<FormKey> = omod_ids.iter().map(|id| world.target_key(*id)).collect();
    let closure = object_template_closure(world, &target_omods);
    let mut target_keywords: FxHashSet<FormKey> = world.target_form_ids(b"KYWD").into_iter().map(|id| world.target_key(id)).collect();
    let mut cache = FxHashMap::default();
    let mut repairs: FxHashMap<FormKey, Vec<FormKey>> = FxHashMap::default();
    for (target_omod, source_keywords) in source_omod_keywords(world, &target_omods) {
        let mut mapped: Vec<FormKey> = Vec::new();
        for source_keyword in source_keywords {
            let Some(keyword) = world.map_source(source_keyword) else { continue };
            if is_keyword(world, &target_keywords, &mut cache, keyword) && !mapped.contains(&keyword) {
                mapped.push(keyword);
            }
        }
        if !mapped.is_empty() {
            repairs.insert(target_omod, mapped);
        }
    }

    let mut pending = Vec::new();
    let mut needs_dummy = false;
    for id in omod_ids {
        let Some(mut record) = world.target_record(id) else { continue };
        let fk = world.target_key(id);
        let mut restored = false;
        if let Some(keywords) = repairs.get(&fk) {
            let mut present = keyword_ids(world, &record);
            let mut ids: Vec<u32> = record
                .first(b"MNAM")
                .map(|d| d.chunks_exact(4).map(|c| u32::from_le_bytes(c.try_into().unwrap())).collect())
                .unwrap_or_default();
            for keyword in keywords {
                let raw = encode_target(world, *keyword).ok_or(ConversionError::InvalidData("cannot encode a restored OMOD keyword".into()))?;
                if !present.contains(&raw) {
                    present.push(raw);
                    ids.push(raw);
                    restored = true;
                }
            }
            if restored {
                set_keywords(&mut record, &ids);
            }
        }
        let zzz = editor_id(&record).and_then(|e| e.get(..3).map(|p| p.eq_ignore_ascii_case("zzz"))).unwrap_or(false);
        let record_needs_dummy = keyword_ids(world, &record).is_empty() && (zzz || !closure.contains(&fk));
        needs_dummy |= record_needs_dummy;
        if restored || record_needs_dummy {
            pending.push((record, restored, record_needs_dummy));
        }
    }

    let dummy = if needs_dummy {
        let synthetic = FormKey { plugin: world.intern(DUMMY_KEYWORD_SOURCE_PLUGIN), local: 1 };
        let keyword = match world.map_source(synthetic) {
            Some(keyword) => keyword,
            None => world.allocate_keyed(synthetic, &conv_core::converter_ids::ConverterKey::new("KYWD.singleton", DUMMY_KEYWORD_EDITOR_ID))?,
        };
        if !target_keywords.contains(&keyword) {
            let record = Rec {
                sig: *b"KYWD",
                form_id: encode_target(world, keyword).ok_or(ConversionError::InvalidData("cannot encode the dummy keyword".into()))?,
                flags: 0,
                version_control: 0,
                form_version: 0,
                version2: 0,
                subs: vec![
                    Sub { sig: *b"EDID", data: DUMMY_KEYWORD_EDITOR_ID.bytes().chain([0]).collect() },
                    Sub { sig: *b"TNAM", data: KEYWORD_TYPE_MOD_ASSOCIATION.to_le_bytes().to_vec() },
                ],
            };
            report.upserts.push(world.encode_target_record(record)?);
            report.added = 1;
            target_keywords.insert(keyword);
        }
        encode_target(world, keyword)
    } else {
        None
    };

    for (mut record, restored, record_needs_dummy) in pending {
        let isolated = record_needs_dummy
            && dummy.is_some_and(|keyword| {
                set_keywords(&mut record, &[keyword]);
                true
            });
        if restored || isolated {
            report.upserts.push(record);
            report.changed += 1;
        }
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_mnam_goes_before_the_first_trailing_field() {
        let sub = |sig: &[u8; 4], data: Vec<u8>| Sub { sig: *sig, data };
        let mut record = Rec {
            sig: *b"OMOD",
            form_id: 0x0800_0001,
            flags: 0,
            version_control: 0,
            form_version: 131,
            version2: 0,
            subs: vec![sub(b"EDID", b"x\0".to_vec()), sub(b"DATA", vec![0; 28]), sub(b"LNAM", vec![0; 4])],
        };
        set_keywords(&mut record, &[0x0800_0002]);
        assert_eq!(record.subs[2], sub(b"MNAM", 0x0800_0002u32.to_le_bytes().to_vec()));
        set_keywords(&mut record, &[0x0800_0003]);
        assert_eq!(record.subs.len(), 4);
        assert_eq!(record.subs[2].data, 0x0800_0003u32.to_le_bytes().to_vec());
    }
}

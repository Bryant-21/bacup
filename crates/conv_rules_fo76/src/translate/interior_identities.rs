//! FO76 interior cells and their placed refs reach the target only in `convert_interior_cells`, after the
//! fixups. [`register`] maps them at the end of the translate stage, in that phase's allocation order, so the
//! fixups' raw-FormID passes and the unmapped-FormKey sweep keep references to them instead of dropping them.
//! A placed ref whose base did not convert stays unmapped, so a reference to it is dropped.

use conv_core::plugin::Sig;
use conv_translate::driver::mapper::{Mapper, MapperState};
use conv_translate::site::FormKey;
use conv_translate::world::World;
use rayon::prelude::*;
use rustc_hash::{FxHashMap, FxHashSet};

const PLACED: [Sig; 4] = [*b"REFR", *b"ACHR", *b"PGRE", *b"PHZD"];
const PERSISTENT: i32 = 8;
const TEMPORARY: i32 = 9;
const CELL_CHILDREN: i32 = 6;
const IS_INTERIOR: u8 = 0x01;

fn interiors(world: &World) -> Vec<(u32, Vec<(Sig, u32)>)> {
    let source = &world.source;
    let cells: Vec<u32> = source
        .form_ids(b"CELL")
        .iter()
        .copied()
        .filter(|id| source.read(*id).and_then(|rec| rec.first(b"DATA").and_then(|d| d.first().copied())).is_some_and(|flags| flags & IS_INTERIOR != 0))
        .collect();
    let objects: FxHashSet<u32> = cells.iter().map(|id| id & 0x00FF_FFFF).collect();
    let mut children: FxHashMap<u32, [Vec<(Sig, u32)>; 2]> = FxHashMap::default();
    for (id, path) in source.file_order() {
        let [.., cell, section] = path else { continue };
        let cell_obj = u32::from_le_bytes(cell.label) & 0x00FF_FFFF;
        let slot = match section.kind {
            PERSISTENT => 0,
            TEMPORARY => 1,
            _ => continue,
        };
        if cell.kind != CELL_CHILDREN || !objects.contains(&cell_obj) {
            continue;
        }
        if let Some(sig) = source.sig(id).filter(|sig| PLACED.contains(sig)) {
            children.entry(cell_obj).or_default()[slot].push((sig, id));
        }
    }
    cells
        .into_iter()
        .map(|cell| {
            let [persistent, temporary] = children.remove(&(cell & 0x00FF_FFFF)).unwrap_or_default();
            (cell, persistent.into_iter().chain(temporary).collect())
        })
        .collect()
}

/// Returns the keys mapped: references to them are no longer unresolved (the unmapped-FormKey sweep would
/// null a reference to a record that keeps its id but is not written yet).
pub fn register(world: &mut World, state: &mut MapperState) -> Vec<FormKey> {
    let order: Vec<(Sig, u32)> = interiors(world).into_iter().flat_map(|(cell, kids)| std::iter::once((*b"CELL", cell)).chain(kids)).collect();
    let w = &*world;
    let wanted: Vec<(Sig, FormKey, Option<String>)> = order
        .par_iter()
        .filter_map(|&(sig, raw)| {
            let rec = w.source.read(raw)?;
            if sig != *b"CELL" {
                let base = rec.first(b"NAME").and_then(|d| d.get(..4)).map(|d| u32::from_le_bytes(d.try_into().unwrap()));
                if !base.and_then(|b| w.source_key(b)).is_some_and(|key| w.mapper.contains_key(&key)) {
                    return None;
                }
            }
            Some((sig, w.source_key(raw)?, rec.first(b"EDID").map(conv_translate::default::zstring)))
        })
        .collect();
    let mut map = std::mem::take(&mut world.mapper);
    let mut mapper = Mapper { state, map: &mut map };
    for (sig, key, editor_id) in &wanted {
        mapper.allocate_or_resolve(*key, editor_id.as_deref(), *sig);
    }
    world.mapper = map;
    wanted.into_iter().map(|(_, key, _)| key).collect()
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use conv_core::plugin::Plugin;
    use conv_translate::driver::mapper::EidIndex;
    use conv_translate::driver::mapper_options;
    use conv_translate::world::RunConfig;

    fn record(sig: &[u8; 4], form_id: u32, subs: &[(&[u8; 4], Vec<u8>)]) -> Vec<u8> {
        let payload: Vec<u8> = subs.iter().flat_map(|(s, d)| [s.as_slice(), &(d.len() as u16).to_le_bytes(), d].concat()).collect();
        [sig.as_slice(), &(payload.len() as u32).to_le_bytes(), &0u32.to_le_bytes(), &form_id.to_le_bytes(), &[0; 8], &payload].concat()
    }

    fn group(label: [u8; 4], kind: i32, body: Vec<u8>) -> Vec<u8> {
        [b"GRUP".as_slice(), &((body.len() + 24) as u32).to_le_bytes(), &label, &kind.to_le_bytes(), &[0; 8], &body].concat()
    }

    fn cell(form_id: u32, flags: u8, refs: &[(u32, u32)]) -> Vec<u8> {
        let refs: Vec<u8> = refs.iter().flat_map(|(id, base)| record(b"REFR", *id, &[(b"NAME", base.to_le_bytes().to_vec())])).collect();
        [record(b"CELL", form_id, &[(b"DATA", vec![flags, 0])]), group(form_id.to_le_bytes(), CELL_CHILDREN, group(form_id.to_le_bytes(), TEMPORARY, refs))].concat()
    }

    #[test]
    fn interior_cells_and_their_converted_placed_refs_are_mapped_before_the_fixups() {
        let header = record(b"TES4", 0, &[(b"HEDR", vec![0, 0, 0x80, 0x3F, 0, 0, 0, 0, 0, 8, 0, 0])]);
        let stats = group(*b"STAT", 0, [record(b"STAT", 0x900, &[]), record(b"STAT", 0x901, &[])].concat());
        let cells = group(*b"CELL", 0, [cell(0x1000, IS_INTERIOR, &[(0x1001, 0x900), (0x1002, 0x901)]), cell(0x2000, 0x02, &[(0x2001, 0x900)])].concat());
        let plugin = Plugin::from_bytes("SeventySix.esm", [header, stats, cells].concat()).unwrap();
        let config = RunConfig { source_game: "fo76".into(), target_game: "fo4".into(), output_plugin: "SeventySix.esm".into(), target_localized: true };
        let mut world = World::new(config, Arc::new(plugin), false, Default::default(), Vec::new(), Vec::new()).unwrap();
        let mut options = mapper_options(&world);
        options.preserve_source_ids = true;
        let mut state = MapperState::new(options, Arc::new(EidIndex::default()));
        let base = world.source_key(0x900).unwrap();
        world.mapper.insert(base, base);
        assert_eq!(register(&mut world, &mut state).len(), 2);
        let get = |raw| world.mapper.get(&world.source_key(raw).unwrap()).map(|k| k.local);
        assert_eq!((get(0x1000), get(0x1001)), (Some(0x1000), Some(0x1001)), "the cell and its ref keep their ids");
        assert_eq!((get(0x1002), get(0x2000), get(0x2001)), (None, None, None), "a dropped base and the exterior stay unmapped");
    }
}

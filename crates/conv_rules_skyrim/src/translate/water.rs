//! Skyrim cell water without flowmaps.

use std::path::Path;

use conv_core::plugin::Plugin;
use conv_rules_fo76::translate::fields::edit;
use conv_translate::driver::Cand;
use conv_translate::world::World;
use rustc_hash::FxHashMap;

pub const CELL_WATER: &str = "skyrim/cell-water";

/// `WATR.FNAM` bit: the water moves by Skyrim SE's per-cell flowmaps (`textures/water/skyrim.esm/flow.X.Y.dds`).
const ENABLE_FLOWMAP: u8 = 0x08;

/// Each Skyrim.esm `CELL`'s own `XCWT` water (`None`: the worldspace's), by object id, before Update.esm's overrides.
pub struct CellWater(pub FxHashMap<u32, Option<u32>>);

pub fn read_cell_water(roots: &[&Path]) -> Option<CellWater> {
    let plugin = roots.iter().find_map(|root| Plugin::open(&root.join("Skyrim.esm")).ok())?;
    let water = plugin
        .form_ids(b"CELL")
        .iter()
        .filter_map(|&raw| {
            let xcwt = plugin.read(raw)?.first(b"XCWT").filter(|d| d.len() == 4).map(|d| u32::from_le_bytes(d.try_into().unwrap()) & 0x00FF_FFFF);
            Some((raw & 0x00FF_FFFF, xcwt))
        })
        .collect();
    Some(CellWater(water))
}

/// Update.esm moves 612 Tamriel water cells (rivers, creeks, ponds, lakes) onto flowmap water (`RiverWaterFlow`,
/// `DefaultWaterFlowBlend`): close up it moves as the cell's flowmap says, and its river-speed noise layers show
/// only far away. FO4 has no flowmap and scrolls those layers everywhere, so every pond raced one way. Such a
/// cell keeps the water Skyrim.esm gave it for an engine without flowmaps (none: the worldspace's), whose
/// direction and speed are that cell's.
pub fn unflowed_cell_water(world: &World, c: &mut Cand) {
    let Some(CellWater(own)) = world.registries.try_get::<CellWater>(CELL_WATER).and_then(|l| l.first()) else { return };
    if !world.names.name(c.source.plugin).eq_ignore_ascii_case("Skyrim.esm") {
        return;
    }
    let Some(&original) = own.get(&c.source.local) else { return };
    let flowmap = |raw: u32| world.source.read(raw).is_some_and(|w| w.sig == *b"WATR" && w.first(b"FNAM").and_then(|f| f.first()).is_some_and(|f| f & ENABLE_FLOWMAP != 0));
    edit(c, |es| {
        let Some(i) = es.iter().position(|e| e.sig == *b"XCWT" && e.data.len() == 4) else { return };
        if !flowmap(u32::from_le_bytes(es[i].data[..4].try_into().unwrap())) {
            return;
        }
        match original.map(|local| world.source.own_index() << 24 | local) {
            None => {
                es.remove(i);
            }
            Some(raw) if world.source.sig(raw) == Some(*b"WATR") => es[i].data = raw.to_le_bytes().to_vec(),
            Some(_) => {}
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Riverwood's tundra pond (cell 009567): Skyrim.esm gave it CreekWaterFlowSW, Update.esm RiverWaterFlow.
    #[test]
    fn flowmap_cells_keep_skyrim_esm_water() {
        use conv_core::plugin::{Rec, Sub};
        use conv_translate::{default::Decoder, world::RunConfig};
        use std::sync::Arc;
        let rec = |sig: &[u8; 4], form_id: u32, subs: Vec<Sub>| Rec { sig: *sig, form_id, flags: 0, version_control: 0, form_version: 44, version2: 0, subs };
        let watr = |form_id: u32, flags: u8| rec(b"WATR", form_id, vec![Sub { sig: *b"FNAM", data: vec![flags] }]);
        let cell = |form_id: u32, water: u32| rec(b"CELL", form_id, vec![Sub { sig: *b"DATA", data: vec![2, 0] }, Sub { sig: *b"XCWT", data: water.to_le_bytes().to_vec() }]);
        let (creek, river_flow, flow_blend) = (0x10_6A24, 0x1232, 0x1235);
        let cells = [cell(0x9567, river_flow), cell(0x9568, flow_blend), cell(0x9569, creek), cell(0x956A, river_flow), cell(0x956B, river_flow)];
        let records: Vec<Rec> = [watr(creek, 0), watr(river_flow, 0x08), watr(flow_blend, 0x18)].into_iter().chain(cells.iter().cloned()).collect();
        let source = Plugin::from_records("Skyrim.esm", &[], &records).unwrap();
        let mut world = World::new(RunConfig { source_game: "skyrimse".into(), target_game: "fo4".into(), output_plugin: "Out.esm".into(), target_localized: false },
            Arc::new(source), false, Default::default(), vec![], vec![]).unwrap();
        // 0x956A's own water is gone from the merged source; 0x956B is no Skyrim.esm cell.
        let own = [(0x9567, Some(creek)), (0x9568, None), (0x9569, None), (0x956A, Some(0x10_6A25))];
        world.registries.insert(CELL_WATER, vec![CellWater(own.into_iter().collect())]);
        let water = |c: &Rec| {
            let decoded = Decoder::new(&world).decode(&world, c);
            let mut cand = Cand::new(decoded.trec.key, decoded.trec, decoded.kinds);
            unflowed_cell_water(&world, &mut cand);
            cand.rec.subs.iter().find(|s| s.sig == *b"XCWT").map(|s| u32::from_le_bytes(s.data[..4].try_into().unwrap()))
        };
        let got: Vec<Option<u32>> = cells.iter().map(water).collect();
        assert_eq!(got, [Some(creek), None, Some(creek), Some(river_flow), Some(river_flow)]);
    }
}

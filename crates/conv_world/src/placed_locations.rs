//! "Repair Placed-Child Refs" sub-pass `placed_actor_fo76_locations` (FO76 → FO4): the FO76
//! `EditorLocationHasKeyword` location of each placed actor, handed to the leveled catalog as
//! `World::state.placed_actor_locations` (output ref object id → source LCTN object id). An actor's own
//! source `XEZN` when it names an LCTN, else its cell's location: the cell's `XLCN` (through the mapper),
//! else the deepest source LCTN whose `LCEC` footprint covers the cell, else the source cell's `XLCN`.
//! Changes no record; reserves every target object id.

use conv_core::error::ConversionError;
use conv_core::engine::{Report, RuleFactory, RuleSet, RunContext};
use conv_core::world::World;
use rayon::prelude::*;
use rustc_hash::{FxHashMap, FxHashSet};

use crate::encounter_zones::{Location, TargetIndex, depth};

pub const FACTORY: RuleFactory = RuleFactory { name: "placed_actor_fo76_locations", build };

const OBJECT_ID: u32 = 0x00FF_FFFF;
const CELL_CHILDREN: i32 = 6;

fn build(run: &RunContext<'_>) -> Result<Option<Box<dyn RuleSet>>, ConversionError> {
    Ok(crate::fo76_to_fo4(run).then(|| Box::new(Rules) as Box<dyn RuleSet>))
}

struct Rules;

fn u32_at(data: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(data.get(at..at + 4)?.try_into().ok()?))
}

/// Output object id → source object id, from the mapper. Where several sources map to one output id the
/// source plugin's own key wins, then the lowest.
fn output_to_source(world: &World<'_>, source_name: &str) -> FxHashMap<u32, u32> {
    let mut out: FxHashMap<u32, (bool, u32)> = FxHashMap::default();
    for (source, target) in world.mappings() {
        if !world.is_target_plugin(target) {
            continue;
        }
        let candidate = (!world.name(source).eq_ignore_ascii_case(source_name), source.local & OBJECT_ID);
        let entry = out.entry(target.local & OBJECT_ID).or_insert(candidate);
        *entry = (*entry).min(candidate);
    }
    out.into_iter().map(|(target, (_, source))| (target, source)).collect()
}

impl RuleSet for Rules {
    fn run(&self, world: &mut World<'_>) -> Report {
        let name = FACTORY.name;
        let mut report = Report::default();
        // (ref object id, cell object id) of each ACHR in a cell's children, in file order.
        let actors: Vec<(u32, u32)> = world
            .target_form_ids(b"ACHR")
            .into_iter()
            .filter_map(|raw| {
                let cell = world.group_path(raw).iter().rev().find(|g| g.kind == CELL_CHILDREN)?;
                Some((raw & OBJECT_ID, u32::from_le_bytes(cell.label) & OBJECT_ID))
            })
            .collect();
        if actors.is_empty() {
            return report;
        }
        let mut all_ids: Vec<u32> = world.target.all_form_ids().map(|raw| raw & OBJECT_ID).collect();
        all_ids.sort_unstable();
        world.reserve(all_ids);
        let Some(source) = world.source.clone() else {
            report.fail(name, "the source plugin is not open".into());
            return report;
        };
        let to_source = output_to_source(world, &source.name);
        let preserve = world.preserve_source_ids();
        let actor_cells: FxHashSet<u32> = actors.iter().map(|(_, cell)| *cell).collect();

        let index = TargetIndex::build(world);
        let locations: Vec<Location> =
            source.form_ids(b"LCTN").par_iter().filter_map(|raw| source.read(*raw)).map(|rec| Location::read(world, &rec)).collect();
        let parents: FxHashMap<u32, Option<u32>> = locations.iter().map(|l| (l.object_id, l.parent)).collect();
        // Cell → (precedence, source LCTN); footprints by depth, then the cell's own XLCN.
        let mut cell_location: FxHashMap<u32, (u32, u32)> = FxHashMap::default();
        for location in locations.iter().filter(|l| !l.footprint.is_empty()) {
            let depth = depth(&parents, location.object_id);
            for (world_key, x, y) in &location.footprint {
                let world_id = world.map_source(*world_key).map_or(world_key.local, |k| k.local) & OBJECT_ID;
                let Some(cell) = index.grid.get(&(world_id, *x, *y)).filter(|c| actor_cells.contains(c)) else { continue };
                let entry = cell_location.entry(*cell).or_insert((u32::MIN, location.object_id));
                if depth >= entry.0 {
                    *entry = (depth, location.object_id);
                }
            }
        }
        for raw in world.target_form_ids(b"CELL") {
            let cell = raw & OBJECT_ID;
            if !actor_cells.contains(&cell) {
                continue;
            }
            let Some(xlcn) = world.target_record(raw).and_then(|r| u32_at(r.first(b"XLCN")?, 0)).map(|v| v & OBJECT_ID).filter(|v| *v != 0) else {
                continue;
            };
            if let Some(source_location) = to_source.get(&xlcn).copied().or(preserve.then_some(xlcn)) {
                cell_location.insert(cell, (u32::MAX, source_location));
            }
        }
        let source_own = source.own_index() << 24;
        for cell in &actor_cells {
            if cell_location.contains_key(cell) {
                continue;
            }
            let xlcn = source
                .read(source_own | cell)
                .filter(|r| r.sig == *b"CELL")
                .and_then(|r| u32_at(r.first(b"XLCN")?, 0))
                .map(|v| v & OBJECT_ID)
                .filter(|v| *v != 0);
            if let Some(xlcn) = xlcn {
                cell_location.insert(*cell, (u32::MAX - 1, xlcn));
            }
        }

        let source_locations: FxHashSet<u32> = source.form_ids(b"LCTN").iter().copied().collect();
        let placed: Vec<(u32, u32)> = actors
            .par_iter()
            .filter_map(|(actor, cell)| {
                let own_zone = to_source
                    .get(actor)
                    .and_then(|s| u32_at(source.read(source_own | s)?.first(b"XEZN")?, 0))
                    .filter(|zone| source_locations.contains(zone))
                    .map(|zone| zone & OBJECT_ID);
                Some((*actor, own_zone.or_else(|| cell_location.get(cell).map(|(_, l)| *l))?))
            })
            .collect();
        report.message(name, format!("placed_actor_locations={}", placed.len()));
        world.state.placed_actor_locations = placed;
        report
    }
}

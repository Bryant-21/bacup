//! "Copy Projected Placed Children" (FO76 → FO4). For each projected worldspace, every placed child of
//! the source's grid cells is converted ([`super::Kernel`]) and put into the target
//! cell at its position's grid (the source cell's match when the position has none), persistent and
//! temporary as in the source. Then each target grid cell's `XCLR` takes the source cell's regions.

use conv_core::error::ConversionError;
use std::collections::BTreeMap;

use conv_core::engine::{Report, RuleFactory, RuleSet, RunContext};
use conv_core::plugin::{Plugin, Rec, Sub};
use conv_core::world::{GroupKey, World};
use conv_core::world_state::ProjectedWorld;
use rustc_hash::{FxHashMap, FxHashSet};

use super::{CELL_CHILDREN, Counts, Kernel, PERSISTENT, TEMPORARY, cell_children, cell_grid, direct_persistent_cell, find_world, has_group, render};

pub const FACTORY: RuleFactory = RuleFactory { name: "copy_projected_placed_children", build };

const EXTERIOR_CELL_SIZE: f32 = 4096.0;
const SKIPPED_LISTED: usize = 200;

fn build(run: &RunContext<'_>) -> Result<Option<Box<dyn RuleSet>>, ConversionError> {
    Ok(crate::fo76_to_fo4(run).then(|| Box::new(Rules { target_game: run.target_game.to_string() }) as Box<dyn RuleSet>))
}

struct Rules {
    target_game: String,
}

impl RuleSet for Rules {
    fn run(&self, world: &mut World<'_>) -> Report {
        let mut report = Report::default();
        let Some(source) = world.source.clone() else {
            report.fail(FACTORY.name, "no source plugin".to_string());
            return report;
        };
        for projected in world.state.projected_worlds.clone() {
            if copy(world, &source, &projected, &self.target_game, &mut report) {
                sync_regions(world, &source, &projected, &mut report);
            }
        }
        report
    }
}

/// The source world's grid cells with their placed children, keyed and ordered by the cell's rendered
/// FormKey: (grid, persistent, temporary).
#[allow(clippy::type_complexity)]
fn source_cells(source: &Plugin, projected: &ProjectedWorld, report: &mut Report) -> BTreeMap<String, ((i32, i32), Vec<u32>, Vec<u32>)> {
    let mut out = BTreeMap::new();
    let Some((_, children_path)) = find_world(source, &projected.source) else {
        report.warn(FACTORY.name, format!("worldspace not found: {}", projected.source));
        return out;
    };
    if !has_group(source, &children_path) {
        report.warn(FACTORY.name, format!("world children group not found: {}", projected.source));
        return out;
    }
    let persistent_cell = direct_persistent_cell(source, &children_path);
    let mut children = cell_children(source, &children_path);
    for cell_id in source.form_ids(b"CELL") {
        if !source.group_path(*cell_id).starts_with(&children_path) || persistent_cell == Some(*cell_id) {
            continue;
        }
        let Some(cell) = source.read(*cell_id) else { continue };
        let key = render(*cell_id, &source.masters, &source.name).unwrap_or_default();
        let Some((x, y)) = cell_grid(&cell) else {
            report.warn(FACTORY.name, format!("CELL without XCLC skipped: {key}"));
            continue;
        };
        let (persistent, temporary) = children.remove(cell_id).unwrap_or_default();
        out.insert(key, ((x, y), persistent, temporary));
    }
    out
}

/// Target CELLs by grid (the first in file order), as FormIDs.
fn target_cells_by_grid(world: &World<'_>) -> BTreeMap<(i32, i32), u32> {
    let mut out = BTreeMap::new();
    for id in world.target_form_ids(b"CELL") {
        if let Some(grid) = world.target_record(id).as_ref().and_then(cell_grid) {
            out.entry(grid).or_insert(id);
        }
    }
    out
}

fn placed_grid(rec: &Rec) -> Option<(i32, i32)> {
    let data = rec.first(b"DATA").filter(|d| d.len() >= 8)?;
    let (x, y) = (f32::from_le_bytes(data[0..4].try_into().unwrap()), f32::from_le_bytes(data[4..8].try_into().unwrap()));
    if !x.is_finite() || !y.is_finite() {
        return None;
    }
    let (cx, cy) = ((x / EXTERIOR_CELL_SIZE).floor(), (y / EXTERIOR_CELL_SIZE).floor());
    if cx < i32::MIN as f32 || cx > i32::MAX as f32 || cy < i32::MIN as f32 || cy > i32::MAX as f32 {
        return None;
    }
    Some((cx as i32, cy as i32))
}

/// Points every target CELL's `XCLR` entry naming a region the target defines at the target's own copy.
fn rewrite_cell_region_refs(world: &mut World<'_>) -> usize {
    let local: FxHashSet<u32> = world.target_form_ids(b"REGN").into_iter().map(|id| id & 0x00FF_FFFF).collect();
    if local.is_empty() {
        return 0;
    }
    let own_prefix = world.target.own_index() << 24;
    let mut changed_refs = 0;
    let mut changed = Vec::new();
    for id in world.target_form_ids(b"CELL") {
        let Some(mut cell) = world.target_record(id) else { continue };
        let mut cell_changed = 0;
        for sub in cell.subs.iter_mut().filter(|s| &s.sig == b"XCLR" && !s.data.is_empty() && s.data.len() % 4 == 0) {
            for chunk in sub.data.chunks_exact_mut(4) {
                let raw = u32::from_le_bytes(chunk[..4].try_into().unwrap());
                let local_id = own_prefix | (raw & 0x00FF_FFFF);
                if raw != 0 && local.contains(&(raw & 0x00FF_FFFF)) && local_id != raw {
                    chunk.copy_from_slice(&local_id.to_le_bytes());
                    cell_changed += 1;
                }
            }
        }
        if cell_changed > 0 {
            changed_refs += cell_changed;
            changed.push(cell);
        }
    }
    world.commit(changed);
    changed_refs
}

#[derive(Default)]
struct Prepared {
    persistent: Vec<u32>,
    temporary: Vec<u32>,
}

struct Duplicate {
    filed: bool,
    alternative: Option<((u32, i32, usize), u32)>,
}

/// Copies one worldspace's placed children; `false` when there were none (the region sync is skipped then).
fn copy(world: &mut World<'_>, source: &Plugin, projected: &ProjectedWorld, target_game: &str, report: &mut Report) -> bool {
    let name = format!("{}->{}", projected.source, projected.target);
    let cells = source_cells(source, projected, report);
    let target_name = world.target.name.clone();
    let target_masters = world.target.masters.clone();
    let by_grid = target_cells_by_grid(world);
    let target_keys: FxHashMap<(i32, i32), String> =
        by_grid.iter().filter_map(|(grid, id)| Some((*grid, render(*id, &target_masters, &target_name)?))).collect();

    // Source cells regrouped under the target cell keys, ordered by key.
    let mut by_target_cell: BTreeMap<String, (Vec<u32>, Vec<u32>)> = BTreeMap::new();
    let (mut source_cell_count, mut matched, mut placed) = (0usize, 0usize, 0usize);
    for (cell_key, (grid, persistent, temporary)) in cells {
        if persistent.is_empty() && temporary.is_empty() {
            continue;
        }
        source_cell_count += 1;
        placed += persistent.len() + temporary.len();
        let target_key = match target_keys.get(&grid) {
            Some(key) => {
                matched += 1;
                key.clone()
            }
            None => {
                let object_id = cell_key.rsplit_once(':').and_then(|(_, hex)| u32::from_str_radix(hex, 16).ok()).unwrap_or(0);
                format!("{target_name}:{:06X}", object_id & 0x00FF_FFFF)
            }
        };
        let entry = by_target_cell.entry(target_key).or_default();
        entry.0.extend(persistent);
        entry.1.extend(temporary);
    }
    if by_target_cell.is_empty() {
        report.diagnostic(FACTORY.name, format!("projected placed children copy: no placed children found in {}", projected.source));
        return false;
    }

    let region_refs_rewritten = rewrite_cell_region_refs(world);
    let mut kernel = Kernel::new(world, source, target_game, true, projected.offset);
    let colliding = kernel.reserve_children(by_target_cell.values().flat_map(|(p, t)| p.iter().chain(t).copied()));
    let state = kernel.into_state();
    let (relocated, failure) = super::allocate_relocated(world, &source.name, &colliding);
    if let Some(error) = failure {
        report.fail(FACTORY.name, format!("projected placed children: {error}"));
        return false;
    }
    let mut kernel = Kernel::from_state(world, source, target_game, true, projected.offset, state);
    for (object_id, local) in &relocated {
        kernel.relocate(*object_id, *local);
    }
    let reallocated = relocated.len();

    let own_prefix = kernel.own_prefix;
    let mut state = kernel.into_state();
    let items = by_target_cell.into_iter().flat_map(|(key, (persistent, temporary))| {
        let local = key.rsplit_once(':').and_then(|(_, hex)| u32::from_str_radix(hex, 16).ok()).unwrap_or(0) & 0x00FF_FFFF;
        persistent.into_iter().map(move |id| (PERSISTENT, own_prefix | local, id))
            .chain(temporary.into_iter().map(move |id| (TEMPORARY, own_prefix | local, id)))
    });
    let mut children_groups: FxHashMap<u32, Vec<GroupKey>> = FxHashMap::default();
    for path in world.target.group_paths() {
        if let Some(last) = path.last().filter(|k| k.kind == CELL_CHILDREN) {
            children_groups.entry(u32::from_le_bytes(last.label)).or_insert_with(|| path.clone());
        }
    }
    let mut prepared: BTreeMap<u32, Prepared> = BTreeMap::new();
    // A later source occurrence can win by landing in an earlier destination or section.
    let mut duplicates = FxHashMap::default();
    let mut totals = Counts::default();
    let (mut rebucketed, mut missing_bases, mut skipped_count, mut skipped) = (0usize, 0usize, 0usize, Vec::new());
    let workers = rayon::current_num_threads();
    let batch_size = workers.max(1) * super::ITEMS_PER_WORKER;
    let mut items = items.peekable();
    while items.peek().is_some() {
        let batch: Vec<_> = items.by_ref().take(batch_size).collect();
        let ids: Vec<_> = batch.iter().map(|(_, _, id)| *id).collect();
        let kernel = Kernel::from_state(world, source, target_game, true, projected.offset, state);
        let results = kernel.convert_batch(&ids, workers);
        state = kernel.into_state();
        for ((section, fallback, object_id), result) in batch.into_iter().zip(results) {
            let (rec, counts) = match result {
                Ok(converted) => converted,
                Err(reason) => {
                    missing_bases += matches!(reason, "missing_base" | "unresolved_lvli_base") as usize;
                    skipped_count += 1;
                    if skipped.len() < SKIPPED_LISTED {
                        skipped.push(format!("{target_name}:{object_id:06X}"));
                    }
                    continue;
                }
            };
            totals.add(&counts);
            let destination = placed_grid(&rec).and_then(|g| by_grid.get(&g).copied()).unwrap_or(fallback);
            rebucketed += (destination != fallback) as usize;
            let bucket = prepared.entry(destination).or_default();
            if !children_groups.contains_key(&destination) {
                continue;
            }
            let ids = if section == PERSISTENT { &mut bucket.persistent } else { &mut bucket.temporary };
            let id = rec.form_id;
            if world.contains(id) {
                let duplicate = duplicates.entry(id).or_insert_with(|| Duplicate {
                    filed: state.added_sigs.contains_key(&id) || world.target.contains(id),
                    alternative: None,
                });
                let rank = (destination, section, ids.len());
                if !duplicate.filed && duplicate.alternative.is_none_or(|(previous, _)| rank < previous) {
                    duplicate.alternative = Some((rank, object_id));
                }
            } else {
                // Deleted target IDs are still occupied for add_in_group.
                assert!(!world.target.contains(id), "{id:08X} already exists");
                assert!(world.stage_projected_child(rec).is_none());
            }
            ids.push(id);
        }
    }
    let mut state = duplicates.values().any(|d| d.alternative.is_some()).then_some(state);

    let (mut inserted, mut cells_touched) = (0usize, 0usize);
    for (cell, Prepared { persistent, temporary }) in prepared {
        let Some(group) = children_groups.get(&cell) else {
            report.warn(FACTORY.name, format!("projected placed children copy: target cell not found: {cell:08X}"));
            continue;
        };
        let before = inserted;
        for (section, ids) in [(PERSISTENT, persistent), (TEMPORARY, temporary)] {
            let mut path = group.clone();
            path.push(GroupKey { label: cell.to_le_bytes(), kind: section });
            world.ensure_group(path.clone());
            for (index, id) in ids.into_iter().enumerate() {
                if let Some(duplicate) = duplicates.get_mut(&id) {
                    if duplicate.filed {
                        report.warn(FACTORY.name, format!("projected placed children copy: {id:08X} copied twice; kept the first"));
                        continue;
                    }
                    if let Some((rank, winner)) = duplicate.alternative.take()
                        && rank == (cell, section, index)
                    {
                        let kernel = Kernel::from_state(world, source, target_game, true, projected.offset, state.take().unwrap());
                        let (rec, _) = kernel.convert(winner).expect("previously converted from the same frozen inputs");
                        state = Some(kernel.into_state());
                        world.stage_projected_child(rec);
                    }
                    duplicate.filed = true;
                }
                world.append_staged_in_group(id, path.clone());
                inserted += 1;
            }
        }
        cells_touched += (inserted > before) as usize;
    }
    report.added(FACTORY.name, inserted);
    for key in &skipped {
        report.diagnostic(FACTORY.name, format!("projected placed children skipped: {key}"));
    }
    report.diagnostic(
        FACTORY.name,
        format!(
            "projected placed children copy done: worldspace={name} source_cells={source_cell_count} matched_cells={matched} placed={placed} cells={cells_touched} inserted={inserted} skipped={} rebucketed={rebucketed} mapped_refs={} reallocated_children={reallocated} leveled_bases={} dropped_subrecords={} missing_bases={missing_bases} region_refs_rewritten={region_refs_rewritten}",
            skipped_count,
            totals.mapped_form_refs,
            totals.leveled_bases_resolved,
            totals.schema_subrecords_dropped,
        ),
    );
    true
}

/// Each source grid cell's regions (source-own REGN object ids, deduplicated, in order) by grid.
fn source_regions_by_grid(source: &Plugin, world_name: &str, report: &mut Report) -> BTreeMap<(i32, i32), Vec<u32>> {
    let mut out = BTreeMap::new();
    let regions: FxHashSet<u32> = source.form_ids(b"REGN").iter().map(|id| id & 0x00FF_FFFF).collect();
    if regions.is_empty() {
        report.warn(FACTORY.name, "source has no REGN records for CELL.XCLR sync".to_string());
        return out;
    }
    let Some((_, children_path)) = find_world(source, world_name) else {
        report.warn(FACTORY.name, format!("worldspace not found: {world_name}"));
        return out;
    };
    if !has_group(source, &children_path) {
        report.warn(FACTORY.name, format!("source world children group not found: {world_name}"));
        return out;
    }
    let persistent_cell = direct_persistent_cell(source, &children_path);
    for cell_id in source.form_ids(b"CELL") {
        if !source.group_path(*cell_id).starts_with(&children_path) || persistent_cell == Some(*cell_id) {
            continue;
        }
        let Some(cell) = source.read(*cell_id) else { continue };
        let Some(grid) = cell_grid(&cell) else { continue };
        let Some(data) = cell.first(b"XCLR").filter(|d| !d.is_empty() && d.len() % 4 == 0) else { continue };
        let mut ids: Vec<u32> = Vec::new();
        for chunk in data.chunks_exact(4) {
            let raw = u32::from_le_bytes(chunk.try_into().unwrap());
            if raw == 0 || raw >> 24 != 0 || !regions.contains(&(raw & 0x00FF_FFFF)) || ids.contains(&(raw & 0x00FF_FFFF)) {
                continue;
            }
            ids.push(raw & 0x00FF_FFFF);
        }
        if !ids.is_empty() {
            out.insert(grid, ids);
        }
    }
    out
}

/// `XCLR` = `regions`, replacing any (the first one's place is not kept): before `XLCN`, else after the
/// last of `XCLW`/`LTMP`/`XCLC`, else at the end. `None` when it already held exactly that.
fn set_regions(cell: &mut Rec, regions: &[u32]) -> Option<bool> {
    let data: Vec<u8> = regions.iter().flat_map(|r| r.to_le_bytes()).collect();
    let original_len = cell.subs.len();
    let old = cell.first(b"XCLR").map(<[u8]>::to_vec);
    cell.subs.retain(|s| &s.sig != b"XCLR");
    let at = cell
        .subs
        .iter()
        .position(|s| &s.sig == b"XLCN")
        .or_else(|| cell.subs.iter().rposition(|s| matches!(&s.sig, b"XCLW" | b"LTMP" | b"XCLC")).map(|i| i + 1))
        .unwrap_or(cell.subs.len());
    cell.subs.insert(at, Sub { sig: *b"XCLR", data: data.clone() });
    if original_len == cell.subs.len() && old.as_deref() == Some(data.as_slice()) {
        return None;
    }
    Some(old.is_some())
}

fn sync_regions(world: &mut World<'_>, source: &Plugin, projected: &ProjectedWorld, report: &mut Report) {
    let source_regions = source_regions_by_grid(source, &projected.source, report);
    if source_regions.is_empty() {
        return;
    }
    let local: FxHashSet<u32> = world.target_form_ids(b"REGN").into_iter().map(|id| id & 0x00FF_FFFF).collect();
    if local.is_empty() {
        report.warn(FACTORY.name, "target has no converted REGN records for CELL.XCLR sync".to_string());
        return;
    }
    let Some((_, children_path)) = find_world(&world.target, &projected.target) else {
        report.warn(FACTORY.name, format!("worldspace not found: {}", projected.target));
        return;
    };
    let own_prefix = world.target.own_index() << 24;
    let (mut cells_changed, mut refs_written, mut missing) = (0usize, 0usize, 0usize);
    let mut changed = Vec::new();
    for id in world.target_form_ids(b"CELL") {
        if !world.group_path(id).starts_with(&children_path) {
            continue;
        }
        let Some(mut cell) = world.target_record(id) else { continue };
        let Some(regions) = cell_grid(&cell).and_then(|g| source_regions.get(&g)) else { continue };
        let refs: Vec<u32> = regions
            .iter()
            .filter(|r| {
                let present = local.contains(r);
                missing += !present as usize;
                present
            })
            .map(|r| own_prefix | r)
            .collect();
        if refs.is_empty() {
            continue;
        }
        if set_regions(&mut cell, &refs).is_some() {
            cells_changed += 1;
            refs_written += refs.len();
            changed.push(cell);
        }
    }
    report.changed(FACTORY.name, changed.len());
    world.commit(changed);
    report.diagnostic(
        FACTORY.name,
        format!(
            "projected cell region sync done: worldspace={}->{} cells_changed={cells_changed} region_refs_written={refs_written} missing_target_regions={missing}",
            projected.source, projected.target
        ),
    );
}


#[cfg(test)]
mod tests {
    use super::*;

    fn cell(sigs: &[&[u8; 4]]) -> Rec {
        let subs = sigs.iter().map(|s| Sub { sig: **s, data: vec![0; 4] }).collect();
        Rec { sig: *b"CELL", form_id: 1, flags: 0, version_control: 0, form_version: 131, version2: 0, subs }
    }

    #[test]
    fn regions_go_before_xlcn_else_after_the_water_and_grid_fields() {
        let mut with_location = cell(&[b"DATA", b"XCLC", b"XLCN", b"XCLR"]);
        assert_eq!(set_regions(&mut with_location, &[7]), Some(true));
        assert_eq!(with_location.subs.iter().map(|s| &s.sig).collect::<Vec<_>>(), [b"DATA", b"XCLC", b"XCLR", b"XLCN"]);
        let mut plain = cell(&[b"DATA", b"XCLC", b"LTMP", b"XCWT"]);
        assert_eq!(set_regions(&mut plain, &[7]), Some(false));
        assert_eq!(plain.subs[3].sig, *b"XCLR");
        assert_eq!(set_regions(&mut plain, &[7]), None, "already tagged");
    }
}

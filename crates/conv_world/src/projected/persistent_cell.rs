//! "Synthesize Worldspace Persistent Cell" (FO76 → FO4). For each projected worldspace, the source's
//! worldspace persistent CELL becomes the target world's first record (FO4 layout: before the exterior
//! blocks), with its persistent refs converted into its Cell-Persistent group. The translator skips
//! CELL/REFR/ACHR and the terrain phase makes only grid cells, so without this every persistent ref
//! (and every quest alias or location marker naming one) would be missing. A world with no source
//! persistent cell gets an empty one under a fresh id, modelled on its (0, 0) cell.

use conv_core::error::ConversionError;
use conv_core::engine::{Report, RuleFactory, RuleSet, RunContext};
use conv_core::plugin::{Rec, Sub};
use conv_core::converter_ids::ConverterKey;
use conv_core::world::{FormKey, GroupKey, World};
use conv_core::world_state::ProjectedWorld;

use super::{CELL_CHILDREN, Counts, Kernel, PERSISTENT, cell_children_groups, cell_grid, direct_persistent_cell, find_world, has_group};

pub const FACTORY: RuleFactory = RuleFactory { name: "synthesize_worldspace_persistent_cell", build };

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
            synthesize(world, &source, &projected, &self.target_game, &mut report);
        }
        report
    }
}

fn sub(sig: &[u8; 4], data: Vec<u8>) -> Sub {
    Sub { sig: *sig, data }
}

/// The FO4 persistent CELL from the FO76 one: same object id under the target, persistent, subrecords
/// the FO4 schema rejects dropped (FO76's 4-byte `DATA` among them) and a 2-byte `DATA` with the same
/// flags put back after `EDID`/`FULL`.
fn target_cell_from_source(kernel: &Kernel<'_>, source_cell: &Rec) -> Rec {
    let mut cell = source_cell.clone();
    cell.form_id = kernel.own_prefix | (source_cell.form_id & 0x00FF_FFFF);
    cell.flags |= 0x0000_0400;
    let flags = cell.first(b"DATA").map(|d| u16::from_le_bytes([d.first().copied().unwrap_or(0), d.get(1).copied().unwrap_or(0)]));
    kernel.filter_to_schema(&mut cell);
    if kernel.target_fo4 {
        cell.form_version = 131;
        cell.version_control = 0;
    }
    if let Some(flags) = flags {
        let at = cell.subs.iter().position(|s| !matches!(&s.sig, b"EDID" | b"FULL")).unwrap_or(cell.subs.len());
        cell.subs.insert(at, sub(b"DATA", flags.to_le_bytes().to_vec()));
    }
    cell
}

/// An empty persistent cell modelled on the target world's (0, 0) cell (its water and grid data), without
/// its identity.
fn empty_target_cell(template: Option<Rec>, form_id: u32) -> Rec {
    let mut cell = template.unwrap_or_else(|| Rec {
        sig: *b"CELL",
        form_id,
        flags: 0,
        version_control: 0,
        form_version: 131,
        version2: 1,
        subs: vec![sub(b"DATA", 0u16.to_le_bytes().to_vec()), sub(b"XCLC", vec![0; 12])],
    });
    cell.sig = *b"CELL";
    cell.form_id = form_id;
    cell.flags = 0x0004_0400;
    cell.subs.retain(|s| !matches!(&s.sig, b"EDID" | b"FULL"));
    if !cell.has(b"DATA") {
        cell.subs.insert(0, sub(b"DATA", 0u16.to_le_bytes().to_vec()));
    }
    if !cell.has(b"XCLC") {
        cell.subs.push(sub(b"XCLC", vec![0; 12]));
    }
    cell
}

/// The first CELL with grid (0, 0) under `world_children`, in file order.
fn origin_cell(world: &World<'_>, world_children: &[GroupKey]) -> Option<Rec> {
    world
        .target_form_ids(b"CELL")
        .into_iter()
        .filter(|id| world.group_path(*id).starts_with(world_children))
        .filter_map(|id| world.target_record(id))
        .find(|cell| cell_grid(cell) == Some((0, 0)))
}

fn synthesize(world: &mut World<'_>, source: &conv_core::plugin::Plugin, projected: &ProjectedWorld, target_game: &str, report: &mut Report) {
    let name = &projected.source;
    let warn = |report: &mut Report, message: String| report.warn(FACTORY.name, message);
    let Some((_, source_children)) = find_world(source, name) else {
        warn(report, format!("worldspace persistent cell synthesis: worldspace not found: {name}"));
        return;
    };
    let (source_cell, persistent_keys) = if !has_group(source, &source_children) {
        warn(report, format!("source world children group not found: {name}; synthesizing empty target persistent cell"));
        (None, Vec::new())
    } else {
        match direct_persistent_cell(source, &source_children) {
            None => {
                warn(report, format!("source worldspace has no persistent cell: {name}; synthesizing empty target persistent cell"));
                (None, Vec::new())
            }
            Some(cell_id) => {
                let groups = cell_children_groups(source, &source_children);
                let keys = groups
                    .get(&cell_id)
                    .map(|group| {
                        source
                            .file_order()
                            .filter(|(_, path)| path.len() == group.len() + 1 && path.starts_with(group) && path[group.len()].kind == PERSISTENT)
                            .filter(|(id, _)| source.sig(*id).is_some_and(|s| super::is_placed(&s)))
                            .map(|(id, _)| id & 0x00FF_FFFF)
                            .collect()
                    })
                    .unwrap_or_default();
                (source.read(cell_id), keys)
            }
        }
    };

    let Some((_, target_children)) = find_world(&world.target, name) else {
        warn(report, format!("target worldspace not found: {name}"));
        return;
    };
    if let Some(existing) = direct_persistent_cell(&world.target, &target_children) {
        warn(report, format!("target worldspace already has a persistent cell ({existing:08X}); skipping synthesis"));
        return;
    }

    // One synthetic source per world: the world's mapper keeps the first id a source key took.
    let empty_cell_local = if source_cell.is_none() {
        let synthetic = world.intern(&format!("__projected_persistent_cell__{}", name.to_ascii_lowercase()));
        let key = ConverterKey::new("CELL.persistent", name.to_ascii_lowercase());
        match world.allocate_keyed(FormKey { plugin: synthetic, local: 1 }, &key) {
            Ok(target) => Some(target.local),
            Err(error) => {
                warn(report, format!("no owned FormID is available for target persistent cell: {name}: {error}"));
                return;
            }
        }
    } else {
        None
    };
    let mut kernel = Kernel::new(world, source, target_game, true, projected.offset);
    let target_cell = match &source_cell {
        Some(source_cell) => target_cell_from_source(&kernel, source_cell),
        None => {
            let form_id = kernel.own_prefix | empty_cell_local.expect("allocated above");
            kernel.existing.insert(form_id);
            empty_target_cell(origin_cell(world, &target_children), form_id)
        }
    };
    let cell_id = target_cell.form_id;
    if source_cell.is_some() && kernel.existing.contains(&cell_id) {
        warn(report, format!("persistent cell object id collision (refusing to synthesize): {cell_id:08X}"));
        return;
    }
    kernel.existing.insert(cell_id);
    let colliding = kernel.reserve_children(persistent_keys.iter().copied());
    let state = kernel.into_state();
    let (relocated, failure) = super::allocate_relocated(world, &source.name, &colliding);
    if let Some(error) = failure {
        report.fail(FACTORY.name, format!("worldspace persistent cell: {error}"));
        return;
    }
    let mut kernel = Kernel::from_state(world, source, target_game, true, projected.offset, state);
    for (object_id, local) in &relocated {
        kernel.relocate(*object_id, *local);
    }
    let reallocated = relocated.len();

    let mut state = kernel.into_state();
    let cell_children = [target_children.clone(), vec![GroupKey { label: cell_id.to_le_bytes(), kind: CELL_CHILDREN }]].concat();
    let persistent = [cell_children.clone(), vec![GroupKey { label: cell_id.to_le_bytes(), kind: PERSISTENT }]].concat();
    world.add_first_in_group(target_cell, target_children);
    world.ensure_group(cell_children);
    world.ensure_group(persistent.clone());
    let workers = rayon::current_num_threads();
    let mut totals = Counts::default();
    let (mut skipped, mut converted_count) = (0usize, 0usize);
    for ids in persistent_keys.chunks(workers.max(1) * super::ITEMS_PER_WORKER) {
        let kernel = Kernel::from_state(world, source, target_game, true, projected.offset, state);
        let results = kernel.convert_batch(ids, workers);
        state = kernel.into_state();
        for (object_id, result) in ids.iter().zip(results) {
            match result {
                Ok((rec, counts)) => {
                    totals.add(&counts);
                    world.add_in_group(rec, persistent.clone());
                    converted_count += 1;
                }
                Err(reason) => {
                    skipped += 1;
                    if skipped <= 200 {
                        let base = source.read((source.own_index() << 24) | object_id)
                            .and_then(|rec| super::base_form_id(&rec))
                            .and_then(|raw| super::render(raw, &source.masters, &source.name))
                            .unwrap_or_else(|| "<no-name>".to_string());
                        report.diagnostic(FACTORY.name, format!("worldspace persistent cell skipped-ref: {object_id:06X} base={base} reason={reason}"));
                    }
                }
            }
        }
    }
    report.added(FACTORY.name, 1 + converted_count);
    report.diagnostic(
        FACTORY.name,
        format!(
            "worldspace persistent cell synthesis: worldspace={name} cell={cell_id:08X} converted={converted_count} skipped={skipped} mapped_refs={} reallocated={reallocated} dropped_subrecords={}",
            totals.mapped_form_refs, totals.schema_subrecords_dropped
        ),
    );
}

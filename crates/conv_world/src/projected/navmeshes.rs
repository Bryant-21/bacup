//! "Emit Projected NavMeshes" placement. The run translates and encodes the source NAVMs and hands them
//! over in [`WorldState::projected_navmeshes`]; this files each one at the end of its parent cell's
//! temporary children, the parent read from the NVNM header: an exterior cell by worldspace and grid (the
//! first exterior-block CELL with that `XCLC`), an interior cell by FormID. An interior cell without a
//! children group is first moved under its interior block and sub-block. A NAVM whose parent the target
//! lacks is left out.
//!
//! [`WorldState::projected_navmeshes`]: conv_core::world_state::WorldState::projected_navmeshes

use conv_core::error::ConversionError;
use conv_core::engine::{Report, RuleFactory, RuleSet, RunContext};
use conv_core::plugin::Rec;
use conv_core::world::{GroupKey, World};
use conv_core::world_state::NavmeshPlacementError;
use rustc_hash::{FxHashMap, FxHashSet};

use super::{CELL_CHILDREN, TEMPORARY, WORLD_CHILDREN};

pub const FACTORY: RuleFactory = RuleFactory { name: "emit_projected_navmeshes", build };

const EXTERIOR_BLOCK: i32 = 4;
const EXTERIOR_SUBBLOCK: i32 = 5;
const WRLD_TOP: GroupKey = GroupKey { label: *b"WRLD", kind: 0 };

fn build(_run: &RunContext<'_>) -> Result<Option<Box<dyn RuleSet>>, ConversionError> {
    Ok(Some(Box::new(Navmeshes)))
}

struct Navmeshes;

#[derive(Debug, PartialEq)]
enum Parent {
    Interior(u32),
    Exterior { world: u32, grid: (i16, i16) },
}

/// The NVNM header's parent: a worldspace and grid (Y before X), or an interior cell when the worldspace is 0.
fn parent(rec: &Rec) -> Result<Option<Parent>, NavmeshPlacementError> {
    if rec.sig != *b"NAVM" {
        return Ok(None);
    }
    let Some(nvnm) = rec.first(b"NVNM").filter(|d| !d.is_empty()) else { return Ok(None) };
    if nvnm.len() < 16 {
        return Err(NavmeshPlacementError::TruncatedParent { form_id: rec.form_id, length: nvnm.len() });
    }
    let u32_at = |at: usize| u32::from_le_bytes(nvnm[at..at + 4].try_into().unwrap());
    let world = u32_at(8);
    if world == 0 {
        let cell = u32_at(12);
        return Ok((cell != 0).then_some(Parent::Interior(cell)));
    }
    let i16_at = |at: usize| i16::from_le_bytes(nvnm[at..at + 2].try_into().unwrap());
    Ok(Some(Parent::Exterior { world, grid: (i16_at(14), i16_at(12)) }))
}

/// A CELL's `XCLC` grid, when it fits in i16.
fn grid(rec: &Rec) -> Option<(i16, i16)> {
    let xclc = rec.first(b"XCLC").filter(|d| d.len() >= 8)?;
    let at = |i: usize| i32::from_le_bytes(xclc[i..i + 4].try_into().unwrap());
    Some((i16::try_from(at(0)).ok()?, i16::try_from(at(4)).ok()?))
}

struct Targets {
    /// Cell-children group paths by label, in file order.
    cell_children: FxHashMap<[u8; 4], Vec<Vec<GroupKey>>>,
    /// Worldspaces with a children group under the top WRLD group.
    worlds: FxHashSet<u32>,
    /// Per worldspace, the first exterior-block CELL of each grid.
    grids: FxHashMap<u32, FxHashMap<(i16, i16), u32>>,
}

impl Targets {
    fn new(world: &World<'_>) -> Self {
        let mut targets = Targets { cell_children: FxHashMap::default(), worlds: FxHashSet::default(), grids: FxHashMap::default() };
        for path in world.target.group_paths() {
            match path.as_slice() {
                [top, children] if *top == WRLD_TOP && children.kind == WORLD_CHILDREN => {
                    targets.worlds.insert(u32::from_le_bytes(children.label));
                }
                [.., last] if last.kind == CELL_CHILDREN => targets.cell_children.entry(last.label).or_default().push(path.clone()),
                _ => {}
            }
        }
        targets
    }

    fn grid_cell(&mut self, world: &World<'_>, world_id: u32, cell_grid: (i16, i16)) -> Option<u32> {
        let index = self.grids.entry(world_id).or_insert_with(|| {
            let children = GroupKey { label: world_id.to_le_bytes(), kind: WORLD_CHILDREN };
            let mut index = FxHashMap::default();
            for id in world.target_form_ids(b"CELL") {
                let path = world.group_path(id);
                let exterior = path.len() > 2
                    && path[..2] == [WRLD_TOP, children]
                    && path[2..].iter().all(|g| matches!(g.kind, EXTERIOR_BLOCK | EXTERIOR_SUBBLOCK));
                if let Some(cell_grid) = exterior.then(|| world.target_record(id)).flatten().as_ref().and_then(grid) {
                    index.entry(cell_grid).or_insert(id);
                }
            }
            index
        });
        index.get(&cell_grid).copied()
    }
}

fn temporary_path(cell_children: &[GroupKey], cell: u32) -> Vec<GroupKey> {
    let mut path = cell_children.to_vec();
    path.push(GroupKey { label: cell.to_le_bytes(), kind: TEMPORARY });
    path
}

fn place(world: &mut World<'_>, targets: &mut Targets, rec: Rec) -> Result<bool, NavmeshPlacementError> {
    let (cell, children) = match parent(&rec)? {
        None => return Ok(false),
        Some(Parent::Interior(cell)) => {
            let label = cell.to_le_bytes();
            let children = match targets.cell_children.get(&label).and_then(|paths| paths.first()) {
                Some(path) => path.clone(),
                None => {
                    let Some(cell_rec) = world.target_record(cell).filter(|r| r.sig == *b"CELL") else { return Ok(false) };
                    let mut path = crate::interior_cells::subblock_path(cell);
                    world.place_in_group(cell_rec, path.clone());
                    path.push(GroupKey { label, kind: CELL_CHILDREN });
                    targets.cell_children.insert(label, vec![path.clone()]);
                    path
                }
            };
            (cell, children)
        }
        Some(Parent::Exterior { world: world_id, grid }) => {
            if !targets.worlds.contains(&world_id) {
                return Ok(false);
            }
            let Some(cell) = targets.grid_cell(world, world_id, grid) else { return Ok(false) };
            let prefix = [WRLD_TOP, GroupKey { label: world_id.to_le_bytes(), kind: WORLD_CHILDREN }];
            let label = cell.to_le_bytes();
            let found = targets.cell_children.get(&label).and_then(|paths| paths.iter().find(|p| p.starts_with(&prefix)));
            let children = match found {
                Some(path) => path.clone(),
                // A cell whose only source children were navmeshes has no children group yet.
                None => {
                    let mut path = world.group_path(cell).to_vec();
                    path.push(GroupKey { label, kind: CELL_CHILDREN });
                    world.ensure_group(path.clone());
                    targets.cell_children.entry(label).or_default().push(path.clone());
                    path
                }
            };
            (cell, children)
        }
    };
    world.place_in_group(rec, temporary_path(&children, cell));
    Ok(true)
}

impl RuleSet for Navmeshes {
    fn run(&self, world: &mut World<'_>) -> Report {
        let mut report = Report::default();
        let Some(mut emit) = world.state.projected_navmeshes.take() else { return report };
        let mut targets = Targets::new(world);
        emit.outcomes = std::mem::take(&mut emit.records).into_iter().map(|rec| place(world, &mut targets, rec)).collect();
        report.added(FACTORY.name, emit.outcomes.iter().filter(|o| matches!(o, Ok(true))).count());
        world.state.projected_navmeshes = Some(emit);
        report
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use conv_core::plugin::{Plugin, Sub};
    use conv_core::world_state::ProjectedNavmeshes;

    fn rec(sig: &[u8; 4], form_id: u32, subs: Vec<(&[u8; 4], Vec<u8>)>) -> Rec {
        let subs = subs.into_iter().map(|(sig, data)| Sub { sig: *sig, data }).collect();
        Rec { sig: *sig, form_id, flags: 0, version_control: 0, form_version: 131, version2: 0, subs }
    }

    fn navm(form_id: u32, world: u32, cell_or_grid: u32) -> Rec {
        let nvnm = [15u32, 0, world, cell_or_grid].iter().flat_map(|v| v.to_le_bytes()).collect();
        rec(b"NAVM", form_id, vec![(b"NVNM", nvnm)])
    }

    #[test]
    fn nvnm_parent_reads_world_grid_or_interior_cell() {
        let grid = u32::from_le_bytes([0xFE, 0xFF, 0x03, 0x00]); // y = -2, x = 3
        assert_eq!(parent(&navm(1, 0x3C, grid)), Ok(Some(Parent::Exterior { world: 0x3C, grid: (3, -2) })));
        assert_eq!(parent(&navm(1, 0, 0x0100_0800)), Ok(Some(Parent::Interior(0x0100_0800))));
        assert_eq!(parent(&navm(1, 0, 0)), Ok(None));
        let error = parent(&rec(b"NAVM", 1, vec![(b"NVNM", vec![0; 8])])).unwrap_err();
        assert_eq!(error, NavmeshPlacementError::TruncatedParent { form_id: 1, length: 8 });
        assert_eq!(error.to_string(), "NAVM 00000001 NVNM payload is 8 bytes; expected at least 16");
    }

    #[test]
    fn exterior_parent_without_children_group_gets_one() {
        fn record(sig: &[u8; 4], id: u32, subs: &[(&[u8; 4], &[u8])]) -> Vec<u8> {
            let mut payload = Vec::new();
            for (sig, data) in subs {
                payload.extend_from_slice(*sig);
                payload.extend_from_slice(&(data.len() as u16).to_le_bytes());
                payload.extend_from_slice(data);
            }
            let mut out = sig.to_vec();
            out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
            out.extend_from_slice(&0u32.to_le_bytes());
            out.extend_from_slice(&id.to_le_bytes());
            out.extend_from_slice(&[0, 0, 0, 0, 131, 0, 0, 0]);
            out.extend(payload);
            out
        }
        fn group(label: [u8; 4], kind: i32, children: Vec<u8>) -> Vec<u8> {
            let mut out = b"GRUP".to_vec();
            out.extend_from_slice(&((children.len() + 24) as u32).to_le_bytes());
            out.extend_from_slice(&label);
            out.extend_from_slice(&kind.to_le_bytes());
            out.extend_from_slice(&[0; 8]);
            out.extend(children);
            out
        }
        let (world_id, cell) = (0x0100_0A00u32, 0x0100_0B00u32);
        let grid = [3i32, -2].iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>();
        let cell_rec = record(b"CELL", cell, &[(b"DATA", &[0, 0]), (b"XCLC", &[grid.as_slice(), &[0; 4]].concat())]);
        let block = group([0xFF, 0xFF, 0, 0], EXTERIOR_BLOCK, group([0xFE, 0xFF, 0, 0], EXTERIOR_SUBBLOCK, cell_rec));
        let world_children = group(world_id.to_le_bytes(), WORLD_CHILDREN, block);
        let mut bytes = record(b"TES4", 0, &[(b"HEDR", &[0, 0, 0x80, 0x3F, 0, 0, 0, 0, 0, 8, 0, 0]), (b"MAST", b"Fallout4.esm\0"), (b"DATA", &[0; 8])]);
        bytes.extend(group(*b"WRLD", 0, [record(b"WRLD", world_id, &[]), world_children].concat()));
        let mut world = World::new(Plugin::from_bytes("Out.esm", bytes).unwrap(), Vec::new(), None);
        let grid_word = u32::from_le_bytes([0xFE, 0xFF, 0x03, 0x00]);
        world.state.projected_navmeshes = Some(ProjectedNavmeshes { records: vec![navm(0x0100_0900, world_id, grid_word)], outcomes: Vec::new() });
        Navmeshes.run(&mut world);
        assert_eq!(world.state.projected_navmeshes.take().unwrap().outcomes, [Ok(true)]);
        let children = [world.group_path(cell).to_vec(), vec![GroupKey { label: cell.to_le_bytes(), kind: CELL_CHILDREN }]].concat();
        let output = world.into_output();
        assert_eq!(output.ensure_groups, [children.clone()]);
        assert_eq!(output.placement[&0x0100_0900], [children, vec![GroupKey { label: cell.to_le_bytes(), kind: TEMPORARY }]].concat());
    }

    #[test]
    fn interior_parent_without_children_group_is_moved_under_its_subblock() {
        let cell = rec(b"CELL", 0x0100_0815, vec![(b"DATA", vec![1, 0])]);
        let target = Plugin::from_records("Out.esm", &["Fallout4.esm"], &[cell]).unwrap();
        let mut world = World::new(target, Vec::new(), None);
        world.state.projected_navmeshes = Some(ProjectedNavmeshes {
            records: vec![navm(0x0100_0900, 0, 0x0100_0815), navm(0x0100_0901, 0, 0x0100_0815), navm(0x0100_0902, 0, 0x0100_0999)],
            outcomes: Vec::new(),
        });
        Navmeshes.run(&mut world);
        let outcomes = world.state.projected_navmeshes.take().unwrap().outcomes;
        assert_eq!(outcomes, [Ok(true), Ok(true), Ok(false)]);
        let output = world.into_output();
        assert_eq!(output.deletes, [0x0100_0815], "the cell moves");
        let subblock = crate::interior_cells::subblock_path(0x0100_0815);
        assert_eq!(output.placement[&0x0100_0815], subblock);
        let label = 0x0100_0815u32.to_le_bytes();
        let expected = [subblock, vec![GroupKey { label, kind: 6 }, GroupKey { label, kind: 9 }]].concat();
        assert_eq!(output.placement[&0x0100_0901], expected);
    }
}

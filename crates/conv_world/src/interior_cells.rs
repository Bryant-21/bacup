//! "Convert Interior Cells" placement. The run translates the FO76 interior cells and their placed
//! children and hands them over in [`WorldState::interior_cells`]; this rule set drops the PKIN
//! storage-cell stubs they supersede (with their children), moves interiors that cross FO4's coordinate
//! limit back inside it, files each cell under its interior block and sub-block with its persistent and
//! temporary children, and clears the FO76 `Hand Changed` bit from interiors.
//!
//! # Recentre
//! When an interior loads, FO4 moves each placed ref lying more than 30,000 units from the origin onto the
//! cell's arrival point. FO76 places some interiors far out (the three missile silos span Y
//! -37,728..-22,594), so thousands of refs stack on the COC marker and the load stalls. Each crossing axis
//! is centred, moving every placed child's `DATA` position and the cell's NAVM geometry by one offset. The
//! offsets of own records go to [`WorldState::recentre_offsets`] / [`WorldState::navmesh_offsets`] so
//! positions stored outside the cell follow (`navi`, `xtel_recentre`). A cell too wide to fit, or one whose
//! previs is carried (baked in cell coordinates), stays where it is and is reported.
//!
//! [`WorldState::interior_cells`]: conv_core::world_state::WorldState::interior_cells
//! [`WorldState::recentre_offsets`]: conv_core::world_state::WorldState::recentre_offsets
//! [`WorldState::navmesh_offsets`]: conv_core::world_state::WorldState::navmesh_offsets

use conv_core::error::ConversionError;
use conv_core::engine::{Report, RuleFactory, RuleSet, RunContext};
use conv_core::plugin::Rec;
use conv_core::world::{GroupKey, World};
use conv_core::world_state::InteriorCell;
use esp_authoring_core::nvnm::{parse_nvnm, write_nvnm};
use rustc_hash::FxHashSet;

pub const FACTORY: RuleFactory = RuleFactory { name: "convert_interior_cells", build };

/// FO4 relocates an interior's placed refs beyond this distance from the origin.
pub const INTERIOR_COORDINATE_LIMIT: f32 = 30_000.0;
/// Headroom inside the limit for actors and physics objects that move after load.
const RECENTRED_EXTENT_LIMIT: f32 = 29_000.0;
const OBJECT_ID: u32 = 0x00FF_FFFF;

fn build(run: &RunContext<'_>) -> Result<Option<Box<dyn RuleSet>>, ConversionError> {
    if !crate::fo76_to_fo4(run) {
        return Ok(None);
    }
    let hand_changed = (conv_rules_fo76::placed_world::CLEAR_INTERIOR_HAND_CHANGED.build)(run)?
        .ok_or(ConversionError::InvalidData("clear_interior_hand_changed does not apply".into()))?;
    Ok(Some(Box::new(InteriorCells { hand_changed })))
}

struct InteriorCells {
    hand_changed: Box<dyn RuleSet>,
}

impl RuleSet for InteriorCells {
    fn run(&self, world: &mut World<'_>) -> Report {
        let mut report = Report::default();
        let Some(emit) = world.state.interior_cells.take() else { return report };
        let stubs: FxHashSet<u32> = emit.stub_object_ids.iter().map(|id| id & OBJECT_ID).collect();
        remove_stubs(world, &stubs);
        for cell in emit.cells {
            place_translated(cell, emit.carry_previs, world, &mut report);
        }
        report.rules.extend(self.hand_changed.run(world).rules);
        report
    }
}

pub fn remove_stubs(world: &mut World<'_>, stubs: &FxHashSet<u32>) {
    for id in world.target_form_ids(b"CELL") {
        if stubs.contains(&(id & OBJECT_ID)) {
            world.delete(id);
        }
    }
    world.delete_cell_children(stubs);
}

pub fn place_translated(mut cell: InteriorCell, carry_previs: bool, world: &mut World<'_>, report: &mut Report) {
    if let Some(warning) = recentre(&mut cell, !carry_previs, world) {
        report.warn(FACTORY.name, warning);
    }
    place(cell, world);
}

/// The interior block / sub-block path of a cell (the CK buckets by the last two decimal digits).
pub(crate) fn subblock_path(cell_form_id: u32) -> Vec<GroupKey> {
    let object_id = (cell_form_id & OBJECT_ID) as i32;
    vec![
        GroupKey { label: *b"CELL", kind: 0 },
        GroupKey { label: (object_id % 10).to_le_bytes(), kind: 2 },
        GroupKey { label: ((object_id / 10) % 10).to_le_bytes(), kind: 3 },
    ]
}

fn place(cell: InteriorCell, world: &mut World<'_>) {
    let id = cell.cell.form_id;
    let subblock = subblock_path(id);
    world.place_in_group(cell.cell, subblock.clone());
    for (kind, children) in [(8, cell.persistent), (9, cell.temporary)] {
        if children.is_empty() {
            continue;
        }
        let mut path = subblock.clone();
        path.push(GroupKey { label: id.to_le_bytes(), kind: 6 });
        path.push(GroupKey { label: id.to_le_bytes(), kind });
        for child in children {
            world.place_in_group(child, path.clone());
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum RecentrePlan {
    Unchanged,
    Shift([f32; 3]),
    TooWide { span: [f32; 2] },
}

fn plan_interior_offset(positions: &[[f32; 3]]) -> RecentrePlan {
    let bounds = [0, 1].map(|axis| {
        positions
            .iter()
            .fold((f32::INFINITY, f32::NEG_INFINITY), |(min, max), position| (min.min(position[axis]), max.max(position[axis])))
    });
    let crossing = bounds.map(|(min, max)| min < -INTERIOR_COORDINATE_LIMIT || max > INTERIOR_COORDINATE_LIMIT);
    if !crossing.contains(&true) {
        return RecentrePlan::Unchanged;
    }
    let span = bounds.map(|(min, max)| max - min);
    if (0..2).any(|axis| crossing[axis] && span[axis] > 2.0 * RECENTRED_EXTENT_LIMIT) {
        return RecentrePlan::TooWide { span };
    }
    let [dx, dy] = [0, 1].map(|axis| {
        let (min, max) = bounds[axis];
        if crossing[axis] { (-(min + max) / 2.0).round() } else { 0.0 }
    });
    RecentrePlan::Shift([dx, dy, 0.0])
}

/// A placed child's `DATA` position (the first 12 bytes of its 24-byte position/rotation).
fn data_position(rec: &Rec) -> Option<[f32; 3]> {
    let data = rec.subs.iter().find(|s| s.sig == *b"DATA").filter(|s| s.data.len() == 24)?;
    Some([0, 4, 8].map(|at| f32::from_le_bytes(data.data[at..at + 4].try_into().unwrap())))
}

fn add_f32x3(bytes: &mut [u8], offset: [f32; 3]) {
    for (axis, delta) in offset.into_iter().enumerate() {
        let at = axis * 4;
        let shifted = f32::from_le_bytes(bytes[at..at + 4].try_into().unwrap()) + delta;
        bytes[at..at + 4].copy_from_slice(&shifted.to_le_bytes());
    }
}

/// Translates every NVNM vertex, grid bound and waypoint by `offset`; the number of NVNMs shifted.
fn shift_nvnm(rec: &mut Rec, [dx, dy, dz]: [f32; 3]) -> Result<u32, ConversionError> {
    let mut shifted = 0;
    for sub in rec.subs.iter_mut().filter(|s| s.sig == *b"NVNM" && !s.data.is_empty()) {
        let mut payload = parse_nvnm(&sub.data).map_err(|e| ConversionError::context(format!("NVNM parse for offset: {e}"), e))?;
        for v in &mut payload.vertices {
            (v.x, v.y, v.z) = (v.x + dx, v.y + dy, v.z + dz);
        }
        if payload.grid.divisor > 0 {
            let grid = &mut payload.grid;
            (grid.bounds_min_x, grid.bounds_max_x) = (grid.bounds_min_x + dx, grid.bounds_max_x + dx);
            (grid.bounds_min_y, grid.bounds_max_y) = (grid.bounds_min_y + dy, grid.bounds_max_y + dy);
            (grid.bounds_min_z, grid.bounds_max_z) = (grid.bounds_min_z + dz, grid.bounds_max_z + dz);
        }
        for w in &mut payload.waypoints {
            (w.x, w.y, w.z) = (w.x + dx, w.y + dy, w.z + dz);
        }
        sub.data = write_nvnm(&payload);
        shifted += 1;
    }
    Ok(shifted)
}

/// Shifts one interior's children when they cross the engine limit, recording the offsets of own
/// records; the warning for a cell left in place.
fn recentre(cell: &mut InteriorCell, allow_shift: bool, world: &mut World<'_>) -> Option<String> {
    let label = &cell.label;
    let positions: Vec<[f32; 3]> = cell.persistent.iter().chain(&cell.temporary).filter_map(data_position).collect();
    let offset = match plan_interior_offset(&positions) {
        RecentrePlan::Unchanged => return None,
        RecentrePlan::TooWide { span: [width, height] } => {
            return Some(format!("interior_recentre_too_wide:{label} span=({width:.0},{height:.0})"));
        }
        RecentrePlan::Shift([dx, dy, _]) if !allow_shift => {
            return Some(format!("interior_recentre_skipped_for_carried_previs:{label} offset=({dx:.0},{dy:.0})"));
        }
        RecentrePlan::Shift(offset) => offset,
    };
    let own_index = cell.cell.form_id >> 24;
    // A navmesh that fails to parse is left behind; aborting midway would leave the cell half moved.
    let mut navmesh_errors = Vec::new();
    for rec in cell.persistent.iter_mut().chain(cell.temporary.iter_mut()) {
        let shifted = if rec.sig == *b"NAVM" {
            match shift_nvnm(rec, offset) {
                Ok(shifted) => (shifted > 0).then_some(&mut world.state.navmesh_offsets),
                Err(e) => {
                    navmesh_errors.push(format!("{:06X}:{e}", rec.form_id & OBJECT_ID));
                    None
                }
            }
        } else {
            match rec.subs.iter_mut().find(|s| s.sig == *b"DATA").filter(|s| s.data.len() == 24) {
                Some(data) => {
                    add_f32x3(&mut data.data, offset);
                    Some(&mut world.state.recentre_offsets)
                }
                None => None,
            }
        };
        if let Some(offsets) = shifted.filter(|_| rec.form_id >> 24 == own_index) {
            offsets.insert(rec.form_id & OBJECT_ID, offset);
        }
    }
    if !navmesh_errors.is_empty() {
        return Some(format!("interior_recentre:{label}:navmeshes left in place: {}", navmesh_errors.join(", ")));
    }
    let [dx, dy, _] = offset;
    eprintln!("[interior_recentre] cell={label} offset=({dx:.0},{dy:.0})");
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use conv_core::plugin::{Plugin, Sub};
    use conv_core::world_state::InteriorCells as Emit;

    const SILO_OFFSET: [f32; 3] = [0.0, 30_161.0, 0.0];

    #[test]
    fn interior_offset_plan_by_extent() {
        for (name, extents, expected) in [
            ("inside the limit", vec![[-24_276.0, 16_668.0, 0.0], [100.0, -29_999.0, 0.0]], RecentrePlan::Unchanged),
            ("no extents", vec![], RecentrePlan::Unchanged),
            ("silo crosses one axis", vec![[-15_252.0, -37_728.0, 1792.0], [-1216.0, -22_594.0, 6080.0]], RecentrePlan::Shift(SILO_OFFSET)),
            (
                "wider than the limit is reported",
                vec![[-216_060.0, -172_548.0, 0.0], [195_323.0, 223_090.0, 0.0]],
                RecentrePlan::TooWide { span: [411_383.0, 395_638.0] },
            ),
        ] {
            assert_eq!(plan_interior_offset(&extents), expected, "{name}");
        }
    }

    fn rec(sig: &[u8; 4], form_id: u32, subs: Vec<Sub>) -> Rec {
        Rec { sig: *sig, form_id, flags: 0, version_control: 0, form_version: 131, version2: 0, subs }
    }

    fn placed(form_id: u32, position: [f32; 3]) -> Rec {
        let data = position.iter().chain(&[0.1, 0.2, 0.3]).flat_map(|v| v.to_le_bytes()).collect();
        rec(b"REFR", form_id, vec![Sub { sig: *b"DATA", data }])
    }

    #[test]
    fn stubs_go_and_cells_are_filed_under_their_subblock_with_recentred_children() {
        let stub = rec(b"CELL", 0x0100_0123, Vec::new());
        let target = Plugin::from_records("Out.esm", &["Fallout4.esm"], &[stub]).unwrap();
        let mut world = World::new(target, Vec::new(), None);
        let far = placed(0x0100_0900, [-10_000.0, -35_000.0, 50.0]);
        let near = placed(0x0100_0901, [0.0, -25_000.0, 0.0]);
        world.state.interior_cells = Some(Emit {
            stub_object_ids: vec![0x123],
            carry_previs: false,
            cells: vec![InteriorCell { label: "Silo".into(), cell: rec(b"CELL", 0x0100_0123, Vec::new()), persistent: vec![far], temporary: vec![near] }],
        });
        let report = InteriorCells { hand_changed: Box::new(NoRules) }.run(&mut world);
        assert!(report.rules.iter().all(|r| r.warnings.is_empty()));
        assert!(world.state.interior_cells.is_none());
        assert_eq!(world.state.recentre_offsets.get(&0x900), Some(&[0.0, 30_000.0, 0.0]));
        let output = world.into_output();
        assert_eq!(output.deletes, [0x0100_0123], "the stub goes and the cell takes its FormID");
        assert_eq!(output.placement[&0x0100_0123], subblock_path(0x0100_0123));
        assert_eq!(subblock_path(0x0100_0123)[1..], [GroupKey { label: 1i32.to_le_bytes(), kind: 2 }, GroupKey { label: 9i32.to_le_bytes(), kind: 3 }], "0x123 is 291");
        let temporary = &output.placement[&0x0100_0901];
        assert_eq!(temporary[3..], [GroupKey { label: 0x0100_0123u32.to_le_bytes(), kind: 6 }, GroupKey { label: 0x0100_0123u32.to_le_bytes(), kind: 9 }]);
        assert_eq!(data_position(&output.added[2]), Some([0.0, 5_000.0, 0.0]));
        assert!(output.dropped_cell_children.contains(&0x123));
    }

    struct NoRules;

    impl RuleSet for NoRules {
        fn run(&self, _: &mut World<'_>) -> Report {
            Report::default()
        }
    }
}

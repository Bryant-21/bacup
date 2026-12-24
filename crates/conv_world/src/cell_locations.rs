//! "Sync Projected Cell Locations" (FO76 → FO4, post-copy). Every exterior CELL that an `LCTN`'s
//! `LCEC`/`ACEC` footprint claims gets `XLCN` = that location. A grid cell two locations claim is left
//! alone. Runs before encounter-zone synthesis, which links interior cells through `XLCN`.

use conv_core::error::ConversionError;
use conv_core::engine::{Report, RuleFactory, RuleSet, RunContext};
use conv_core::plugin::{Rec, Sub};
use conv_core::world::{GroupKey, World};
use rustc_hash::{FxHashMap, FxHashSet};

pub const FACTORY: RuleFactory = RuleFactory { name: "sync_cell_locations_from_lctn", build };

const WORLD_CHILDREN: i32 = 1;

fn build(run: &RunContext<'_>) -> Result<Option<Box<dyn RuleSet>>, ConversionError> {
    Ok(crate::fo76_to_fo4(run).then(|| Box::new(Rules) as Box<dyn RuleSet>))
}

struct Rules;

fn u32_at(data: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(data.get(at..at + 4)?.try_into().ok()?))
}

/// `(world, x, y)` (raw world FormID as the footprint stores it) → claiming LCTN, without contested cells.
fn claims(world: &World<'_>) -> (FxHashMap<(u32, i16, i16), u32>, usize) {
    let mut claims: FxHashMap<(u32, i16, i16), u32> = FxHashMap::default();
    let mut contested = FxHashSet::default();
    for raw in world.target_form_ids(b"LCTN") {
        let Some(rec) = world.target_record(raw) else { continue };
        for sub in rec.subs.iter().filter(|s| matches!(&s.sig, b"ACEC" | b"LCEC")) {
            let data = &sub.data;
            if data.len() < 8 || (data.len() - 4) % 4 != 0 || u32_at(data, 0) == Some(0) {
                continue;
            }
            let world_id = u32_at(data, 0).unwrap();
            for row in data[4..].chunks_exact(4) {
                let key = (world_id, i16::from_le_bytes([row[2], row[3]]), i16::from_le_bytes([row[0], row[1]]));
                match claims.get(&key) {
                    Some(existing) if *existing != raw => {
                        contested.insert(key);
                    }
                    Some(_) => {}
                    None => {
                        claims.insert(key, raw);
                    }
                }
            }
        }
    }
    let conflicts = contested.len();
    for key in contested {
        claims.remove(&key);
    }
    (claims, conflicts)
}

/// FO4 order is `XCLW XCLR XLCN`: after the last of those or `LTMP`/`XCLC`, else at the end.
fn insert_xlcn(cell: &mut Rec, data: Vec<u8>) {
    let at = cell.subs.iter().rposition(|s| matches!(&s.sig, b"XCLR" | b"XCLW" | b"LTMP" | b"XCLC")).map_or(cell.subs.len(), |i| i + 1);
    cell.subs.insert(at, Sub { sig: *b"XLCN", data });
}

/// The world label of a grid cell. `None` for the world's persistent cell, a direct child of the world
/// children group: its XCLC is (0, 0) but it holds refs from the whole world, and tagged to the (0, 0)
/// location the CK wants every one of its special refs in that location's list.
pub(crate) fn grid_cell_world(path: &[GroupKey]) -> Option<u32> {
    if path.last()?.kind == WORLD_CHILDREN {
        return None;
    }
    path.iter().rev().find(|g| g.kind == WORLD_CHILDREN).map(|g| u32::from_le_bytes(g.label))
}

fn grid(cell: &Rec) -> Option<(i16, i16)> {
    let xclc = cell.first(b"XCLC")?;
    let (x, y) = (u32_at(xclc, 0)? as i32, u32_at(xclc, 4)? as i32);
    Some((i16::try_from(x).ok()?, i16::try_from(y).ok()?))
}

impl RuleSet for Rules {
    fn run(&self, world: &mut World<'_>) -> Report {
        let mut report = Report::default();
        let (claims, conflicts) = claims(world);
        let (mut retagged, mut already) = (0, 0);
        let mut changed: Vec<Rec> = Vec::new();
        if !claims.is_empty() {
            for raw in world.target_form_ids(b"CELL") {
                let Some(world_id) = grid_cell_world(world.group_path(raw)) else { continue };
                let Some(mut cell) = world.target_record(raw) else { continue };
                let Some(location) = grid(&cell).and_then(|(x, y)| claims.get(&(world_id, x, y))) else { continue };
                let data = location.to_le_bytes().to_vec();
                match cell.subs.iter_mut().find(|s| s.sig == *b"XLCN") {
                    Some(xlcn) if u32_at(&xlcn.data, 0) == Some(*location) => {
                        already += 1;
                        continue;
                    }
                    Some(xlcn) => {
                        xlcn.data = data;
                        retagged += 1;
                    }
                    None => insert_xlcn(&mut cell, data),
                }
                changed.push(cell);
            }
        }
        report.changed(FACTORY.name, changed.len());
        report.message(
            FACTORY.name,
            format!(
                "locations={} conflicts={conflicts} changed={} retagged={retagged} already_tagged={already}",
                claims.len(),
                changed.len()
            ),
        );
        world.commit(changed);
        report
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use conv_core::plugin::Plugin;

    fn rec(sig: &[u8; 4], form_id: u32, subs: Vec<Sub>) -> Rec {
        Rec { sig: *sig, form_id, flags: 0, version_control: 0, form_version: 131, version2: 0, subs }
    }

    fn lcec(world: u32, cells: &[(i16, i16)]) -> Sub {
        let mut data = world.to_le_bytes().to_vec();
        for (x, y) in cells {
            data.extend(y.to_le_bytes());
            data.extend(x.to_le_bytes());
        }
        Sub { sig: *b"LCEC", data }
    }

    #[test]
    fn xlcn_goes_after_regions() {
        let sub = |sig: &[u8; 4]| Sub { sig: *sig, data: vec![0; 4] };
        let mut cell = rec(b"CELL", 1, vec![sub(b"DATA"), sub(b"XCLC"), sub(b"LTMP"), sub(b"XCLW"), sub(b"XCLR"), sub(b"XPRI")]);
        insert_xlcn(&mut cell, vec![1, 0, 0, 0]);
        assert_eq!(cell.subs.iter().map(|s| &s.sig).collect::<Vec<_>>(), [b"DATA", b"XCLC", b"LTMP", b"XCLW", b"XCLR", b"XLCN", b"XPRI"]);
    }

    #[test]
    fn claims_drop_contested_cells_and_read_x_after_y() {
        let target = Plugin::from_records(
            "Out.esm",
            &[],
            &[rec(b"LCTN", 0x0000_0900, vec![lcec(0x25DA15, &[(1, 2), (3, 4)])]), rec(b"LCTN", 0x0000_0901, vec![lcec(0x25DA15, &[(3, 4)])])],
        )
        .unwrap();
        let world = World::new(target, Vec::new(), None);
        let (claims, conflicts) = claims(&world);
        assert_eq!(conflicts, 1);
        assert_eq!(claims.into_iter().collect::<Vec<_>>(), [((0x25DA15, 1, 2), 0x0000_0900)]);
    }
}

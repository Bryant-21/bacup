//! "Repair Placed-Child Refs" sub-pass `repair_vault79_reactor_door_topology` (FO76 → FO4): restores the
//! klaxon-sound edge of the Vault 79 reactor-door encounter. The two-state adapter does not consume FO76's
//! `LinkKlaxonSound`, so a `LinkCustom01` chain (klaxon dummy → sound marker → sound marker) lets the
//! recovered controller enable both markers. Applies only when the three refs are exactly as expected
//! (persistent in the main cell, base and flags); otherwise it warns and changes nothing.

use conv_core::error::ConversionError;
use conv_core::engine::{Report, RuleFactory, RuleSet, RunContext};
use conv_core::plugin::{Rec, Sub};
use conv_core::world::World;

pub const FACTORY: RuleFactory = RuleFactory { name: "repair_vault79_reactor_door_topology", build };

const VAULT79_MAIN_CELL: u32 = 0x401116;
const REACTOR_KLAXON_DUMMY: u32 = 0x539BAE;
const REACTOR_KLAXON_SOUND_REFS: [u32; 2] = [0x539B8C, 0x539B8F];
const DEFAULT_DUMMY_BASE: u32 = 0x03B695;
const KLAXON_SOUND_BASE: u32 = 0x193B93;
const LINK_CUSTOM_01: u32 = 0x05D5E6;
const CELL_CHILDREN: i32 = 6;
const CELL_PERSISTENT: i32 = 8;

pub fn reads_target_id(raw: u32) -> bool {
    let local = raw & 0x00FF_FFFF;
    matches!(local, VAULT79_MAIN_CELL | REACTOR_KLAXON_DUMMY | KLAXON_SOUND_BASE) || REACTOR_KLAXON_SOUND_REFS.contains(&local)
}

fn build(run: &RunContext<'_>) -> Result<Option<Box<dyn RuleSet>>, ConversionError> {
    Ok(crate::fo76_to_fo4(run).then(|| Box::new(Rules) as Box<dyn RuleSet>))
}

struct Rules;

fn form_id(data: &[u8]) -> Option<u32> {
    Some(u32::from_le_bytes(data.get(..4)?.try_into().ok()?))
}

/// `None`: no `XLKR` with `keyword`; `Some(true)`: exactly one, linking `target`; `Some(false)`: conflict.
fn existing_link(rec: &Rec, keyword: u32, target: u32) -> Option<bool> {
    let mut links = rec.subs.iter().filter(|s| s.sig == *b"XLKR" && form_id(&s.data) == Some(keyword));
    let first = links.next()?;
    Some(first.data.len() == 8 && form_id(&first.data[4..]) == Some(target) && links.next().is_none())
}

fn exact_base(rec: &Rec, base: u32, flags: u32) -> bool {
    let mut names = rec.subs.iter().filter(|s| s.sig == *b"NAME");
    rec.sig == *b"REFR"
        && rec.flags == flags
        && names.next().is_some_and(|s| s.data.len() == 4 && form_id(&s.data) == Some(base))
        && names.next().is_none()
}

/// A REFR stored in `cell`'s persistent children, with `cell` itself present as a CELL.
fn persistent_in(world: &World<'_>, raw: u32, cell: u32) -> bool {
    let path = world.group_path(raw);
    let innermost_cell = path.iter().rev().find(|g| g.kind == CELL_CHILDREN).map(|g| u32::from_le_bytes(g.label));
    let after_cell = path.iter().rposition(|g| g.kind == CELL_CHILDREN).map_or(path, |i| &path[i + 1..]);
    let persistent = after_cell.iter().rev().find(|g| g.kind == CELL_PERSISTENT).map(|g| u32::from_le_bytes(g.label));
    world.target_record(cell).is_some_and(|c| c.sig == *b"CELL") && innermost_cell == Some(cell) && persistent == Some(cell)
}

impl RuleSet for Rules {
    fn run(&self, world: &mut World<'_>) -> Report {
        let name = FACTORY.name;
        let mut report = Report::default();
        let own_index = world.target.own_index();
        if own_index > u32::from(u8::MAX) {
            return report;
        }
        let Some(fallout4) = world.target.masters.iter().position(|m| m.eq_ignore_ascii_case("Fallout4.esm")) else {
            return report;
        };
        let fallout4 = (fallout4 as u32) << 24;
        let own = own_index << 24;
        let keyword = fallout4 | LINK_CUSTOM_01;
        if world.target_record(own | REACTOR_KLAXON_DUMMY).is_none() {
            return report;
        }
        let sound_base = own | KLAXON_SOUND_BASE;
        if !world.target_record(sound_base).is_some_and(|r| r.sig == *b"SOUN") {
            report.warn(name, format!("{name}:193B93:sound_base_missing_or_wrong_signature"));
            return report;
        }
        for (local, base, flags) in [
            (REACTOR_KLAXON_DUMMY, fallout4 | DEFAULT_DUMMY_BASE, 0x400),
            (REACTOR_KLAXON_SOUND_REFS[0], sound_base, 0xC00),
            (REACTOR_KLAXON_SOUND_REFS[1], sound_base, 0xC00),
        ] {
            let raw = own | local;
            if !persistent_in(world, raw, own | VAULT79_MAIN_CELL) {
                report.warn(name, format!("{name}:{local:06X}:persistent_topology_mismatch"));
                return report;
            }
            if !world.target_record(raw).is_some_and(|r| exact_base(&r, base, flags)) {
                report.warn(name, format!("{name}:{local:06X}:signature_base_or_flags_mismatch"));
                return report;
            }
        }
        let edges = [
            (REACTOR_KLAXON_DUMMY, REACTOR_KLAXON_SOUND_REFS[0]),
            (REACTOR_KLAXON_SOUND_REFS[0], REACTOR_KLAXON_SOUND_REFS[1]),
        ];
        let mut changed = Vec::new();
        for (owner, target) in edges {
            let rec = world.target_record(own | owner).expect("checked above");
            match existing_link(&rec, keyword, own | target) {
                Some(false) => {
                    report.warn(name, format!("{name}:{owner:06X}:link_custom_01_conflict"));
                    return report;
                }
                Some(true) => {}
                None => changed.push((rec, own | target)),
            }
        }
        let changed: Vec<Rec> = changed
            .into_iter()
            .map(|(mut rec, target)| {
                let at = rec.subs.iter().position(|s| s.sig == *b"DATA").unwrap_or(rec.subs.len());
                let mut data = keyword.to_le_bytes().to_vec();
                data.extend_from_slice(&target.to_le_bytes());
                rec.subs.insert(at, Sub { sig: *b"XLKR", data });
                rec
            })
            .collect();
        report.changed(name, changed.len());
        world.commit(changed);
        report
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn link(keyword: u32, target: u32) -> Sub {
        let mut data = keyword.to_le_bytes().to_vec();
        data.extend(target.to_le_bytes());
        Sub { sig: *b"XLKR", data }
    }

    #[test]
    fn existing_links_are_kept_or_flagged_as_conflicts() {
        let rec = |subs| Rec { sig: *b"REFR", form_id: 1, flags: 0, version_control: 0, form_version: 131, version2: 0, subs };
        assert_eq!(existing_link(&rec(vec![]), 7, 9), None);
        assert_eq!(existing_link(&rec(vec![link(7, 9)]), 7, 9), Some(true));
        assert_eq!(existing_link(&rec(vec![link(7, 8)]), 7, 9), Some(false));
        assert_eq!(existing_link(&rec(vec![link(7, 9), link(7, 9)]), 7, 9), Some(false));
    }
}

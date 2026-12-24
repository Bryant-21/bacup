//! "Repair Placed-Child Refs" sub-pass `repair_placed_teleport_doors` (every `*:fo4` pair): final targets of own
//! placed `REFR`s' `XTEL` / `XASP` / `XCZR` / `XOWN`, once every placed child exists. Interior cells skip
//! the cell-slice remap, so `XTEL` can still carry FO76's masterless `0x00` index, which FO4 reads as
//! `Fallout4.esm` (dead exit doors, e.g. `coc WhitespringMall01`).
//!
//! A FormID naming a master keeps it when the master has a record of the right kind at that object id;
//! else it moves to the output when the output has one; else it dangles. `XTEL`'s door (persistent REFR)
//! and transition cell prefer the output (FO76 ids are preserved and masterless). A dangling `XTEL` door
//! or transition cell drops the whole `XTEL`; a dangling `XASP`/`XCZR`/`XOWN` is dropped (`XOWN` with its
//! `XRNK`/`XGLB`). Raw bytes, no re-encode.
//!
//! Other sources keep or drop, never repair to the output (the output's namesake id is an unrelated
//! record there). Their writers run [`PERSIST_PARTNERS`] first, so the persistence test holds for them too.

use conv_core::error::ConversionError;
use conv_core::engine::{Report, RuleFactory, RuleSet, RunContext, per_record};
use conv_core::plugin::{Plugin, Rec, Sig, Sub};
use conv_core::world::{GroupKey, World};
use rayon::prelude::*;
use rustc_hash::{FxHashMap, FxHashSet};

pub const FACTORY: RuleFactory = RuleFactory { name: "repair_placed_teleport_doors", build };

/// `persist_teleport_partners` (every `*:fo4` pair but FO76, whose source doors are already filed
/// persistent): FO4 loads a teleport door's partner from another cell, so it must be persistent ("Target is
/// not persistent"). Each own REFR an own `XTEL` names gets the persistent flag and, when it sits in a
/// Temporary group, moves to its cell's Persistent group (interior) or to its worldspace persistent
/// cell's (exterior: FO4 keeps every persistent exterior ref there).
pub const PERSIST_PARTNERS: RuleFactory = RuleFactory { name: "persist_teleport_partners", build: build_persist };

fn build_persist(run: &RunContext<'_>) -> Result<Option<Box<dyn RuleSet>>, ConversionError> {
    Ok((crate::targets_fo4(run) && !crate::fo76_to_fo4(run)).then(|| Box::new(PersistPartners) as Box<dyn RuleSet>))
}

const CELL_CHILDREN: i32 = 6;
const PERSISTENT_GROUP: i32 = 8;
const TEMPORARY_GROUP: i32 = 9;
const WORLD_CHILDREN: i32 = 1;

struct PersistPartners;

/// The persistent group for a ref filed in the Temporary group `path`; `None` for an exterior ref whose
/// worldspace has no persistent cell. `persistent_cells` caches each worldspace's persistent cell.
fn persistent_path(world: &World<'_>, path: &[GroupKey], persistent_cells: &mut FxHashMap<Vec<GroupKey>, Option<u32>>) -> Option<Vec<GroupKey>> {
    let (last, parent) = path.split_last()?;
    let Some(world_at) = path.iter().position(|g| g.kind == WORLD_CHILDREN) else {
        return Some([parent, &[GroupKey { label: last.label, kind: PERSISTENT_GROUP }]].concat());
    };
    let world_children = &path[..=world_at];
    let cell = (*persistent_cells
        .entry(world_children.to_vec())
        .or_insert_with(|| world.target_form_ids(b"CELL").into_iter().find(|id| world.group_path(*id) == world_children)))?;
    let label = cell.to_le_bytes();
    Some([world_children, &[GroupKey { label, kind: CELL_CHILDREN }, GroupKey { label, kind: PERSISTENT_GROUP }]].concat())
}

impl RuleSet for PersistPartners {
    fn run(&self, world: &mut World<'_>) -> Report {
        let mut report = Report::default();
        let own_index = world.target.own_index();
        let partners: FxHashSet<u32> = world
            .target_form_ids(b"REFR")
            .into_par_iter()
            .filter(|raw| raw >> 24 == own_index)
            .filter_map(|raw| world.target_record(raw))
            .flat_map_iter(|rec| rec.subs.into_iter().filter(|s| s.sig == *b"XTEL").filter_map(|s| u32_at(&s.data, XTEL_DOOR)).collect::<Vec<_>>())
            .filter(|raw| raw >> 24 == own_index && raw & OBJECT_ID != 0)
            .collect();
        let mut partners: Vec<u32> = partners.into_iter().collect();
        partners.sort_unstable();
        let mut changed = 0;
        let mut persistent_cells = FxHashMap::default();
        for raw in partners {
            let Some(mut rec) = world.target_record(raw).filter(|r| r.sig == *b"REFR") else { continue };
            let temporary = world.group_path(raw).last().is_some_and(|g| g.kind == TEMPORARY_GROUP);
            if !temporary {
                if rec.flags & PERSISTENT == 0 {
                    rec.flags |= PERSISTENT;
                    world.commit(vec![rec]);
                    changed += 1;
                }
                continue;
            }
            let path = world.group_path(raw).to_vec();
            // shortcut: an exterior partner in a worldspace without a persistent cell stays temporary, and the door repair drops its XTEL.
            let Some(path) = persistent_path(world, &path, &mut persistent_cells) else { continue };
            rec.flags |= PERSISTENT;
            world.ensure_group(path.clone());
            world.place_in_group(rec, path);
            changed += 1;
        }
        report.changed(PERSIST_PARTNERS.name, changed);
        report
    }
}

const OBJECT_ID: u32 = 0x00FF_FFFF;
const PERSISTENT: u32 = 0x400;
const XTEL_DOOR: usize = 0;
/// Offset 28 is a flags word; 32 is the transition-interior CELL.
const XTEL_TRANSITION: usize = 32;
const XCZR_TARGETS: &[Sig] = &[*b"PLYR", *b"ACHR", *b"REFR", *b"PGRE", *b"PHZD", *b"PMIS", *b"PARW", *b"PBAR", *b"PBEA", *b"PCON", *b"PFLA"];
const XOWN_TARGETS: &[Sig] = &[*b"FACT", *b"NPC_"];
const REPAIRED: [Sig; 4] = [*b"XTEL", *b"XASP", *b"XCZR", *b"XOWN"];

fn build(run: &RunContext<'_>) -> Result<Option<Box<dyn RuleSet>>, ConversionError> {
    Ok(crate::targets_fo4(run).then(|| Box::new(Rules { fo76: crate::fo76_to_fo4(run) }) as Box<dyn RuleSet>))
}

struct Rules {
    /// FO76 → FO4: repairs to the output.
    fo76: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Resolution {
    Keep,
    Repair(u32),
    Dangling,
}

/// Object ids of one record kind: the output's, and each master's (by master index).
struct Resolver {
    output: FxHashSet<u32>,
    masters: Vec<FxHashSet<u32>>,
    own_index: u32,
    repair: bool,
}

impl Resolver {
    fn resolve(&self, raw: u32) -> Resolution {
        let object_id = raw & OBJECT_ID;
        if object_id == 0 {
            return Resolution::Dangling;
        }
        let index = raw >> 24;
        if index < self.own_index {
            let Some(master) = self.masters.get(index as usize) else { return Resolution::Keep };
            if master.contains(&object_id) {
                return Resolution::Keep;
            }
            if self.repair && self.output.contains(&object_id) {
                return Resolution::Repair((self.own_index << 24) | object_id);
            }
            return Resolution::Dangling;
        }
        if index == self.own_index && self.output.contains(&object_id) { Resolution::Keep } else { Resolution::Dangling }
    }

    /// The output first: FO76 object ids are preserved and FO76 has no masters.
    fn resolve_source_own(&self, raw: u32) -> Resolution {
        let object_id = raw & OBJECT_ID;
        if self.repair && object_id != 0 && raw >> 24 < self.own_index && self.output.contains(&object_id) {
            return Resolution::Repair((self.own_index << 24) | object_id);
        }
        self.resolve(raw)
    }
}

fn u32_at(data: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(data.get(at..at + 4)?.try_into().ok()?))
}

fn object_ids(plugin: &Plugin, sigs: &[Sig], wanted: &FxHashSet<u32>, own_only: bool, persistent: bool) -> FxHashSet<u32> {
    let own = plugin.own_index();
    sigs.iter()
        .flat_map(|sig| plugin.form_ids(sig))
        .copied()
        .filter(|raw| wanted.contains(&(raw & OBJECT_ID)) && (!own_only || raw >> 24 == own))
        .collect::<Vec<_>>()
        .into_par_iter()
        .filter(|raw| !persistent || plugin.read(*raw).is_some_and(|r| r.flags & PERSISTENT != 0))
        .map(|raw| raw & OBJECT_ID)
        .collect()
}

struct Resolvers {
    refr: Resolver,
    door: Resolver,
    cell: Resolver,
    xczr: Resolver,
    xown: Resolver,
}

/// The ref with its targets resolved; `None` when nothing changes.
fn repaired(rec: &Rec, r: &Resolvers) -> Option<Rec> {
    let mut subs: Vec<Sub> = Vec::with_capacity(rec.subs.len());
    let mut changed = false;
    let mut iter = rec.subs.iter().peekable();
    while let Some(sub) = iter.next() {
        let resolution = match &sub.sig {
            b"XTEL" => {
                let door = u32_at(&sub.data, XTEL_DOOR).map_or(Resolution::Dangling, |raw| r.door.resolve_source_own(raw));
                let transition = u32_at(&sub.data, XTEL_TRANSITION).filter(|raw| *raw != 0).map_or(Resolution::Keep, |raw| r.cell.resolve_source_own(raw));
                if door == Resolution::Dangling || transition == Resolution::Dangling {
                    changed = true;
                    continue;
                }
                let mut data = sub.data.clone();
                for (at, resolution) in [(XTEL_DOOR, door), (XTEL_TRANSITION, transition)] {
                    if let Resolution::Repair(raw) = resolution {
                        data[at..at + 4].copy_from_slice(&raw.to_le_bytes());
                        changed = true;
                    }
                }
                subs.push(Sub { sig: sub.sig, data });
                continue;
            }
            b"XASP" => u32_at(&sub.data, 0).map_or(Resolution::Dangling, |raw| r.refr.resolve(raw)),
            b"XCZR" => u32_at(&sub.data, 0).map_or(Resolution::Dangling, |raw| r.xczr.resolve(raw)),
            b"XOWN" => u32_at(&sub.data, 0).map_or(Resolution::Dangling, |raw| r.xown.resolve(raw)),
            _ => Resolution::Keep,
        };
        match resolution {
            Resolution::Keep => subs.push(sub.clone()),
            Resolution::Repair(raw) => {
                let mut data = sub.data.clone();
                data[..4].copy_from_slice(&raw.to_le_bytes());
                subs.push(Sub { sig: sub.sig, data });
                changed = true;
            }
            Resolution::Dangling => {
                changed = true;
                if sub.sig == *b"XOWN" {
                    while iter.next_if(|next| matches!(&next.sig, b"XRNK" | b"XGLB")).is_some() {}
                }
            }
        }
    }
    changed.then(|| Rec { subs, ..rec.clone() })
}

impl RuleSet for Rules {
    fn run(&self, world: &mut World<'_>) -> Report {
        let mut report = Report::default();
        let own_index = world.target.own_index();
        if own_index > 0xFF {
            return report;
        }
        // The object ids the candidates name, so the indexes below stay small.
        let wanted: FxHashSet<u32> = world
            .target_form_ids(b"REFR")
            .into_par_iter()
            .filter(|raw| raw >> 24 == own_index)
            .filter_map(|raw| world.target_record(raw))
            .flat_map_iter(|rec| {
                rec.subs
                    .iter()
                    .filter(|s| REPAIRED.contains(&s.sig))
                    .flat_map(|s| {
                        let transition = (s.sig == *b"XTEL").then(|| u32_at(&s.data, XTEL_TRANSITION)).flatten();
                        [u32_at(&s.data, 0), transition]
                    })
                    .flatten()
                    .map(|raw| raw & OBJECT_ID)
                    .collect::<Vec<_>>()
            })
            .collect();
        let target = &world.target;
        let resolver = |sigs: &[Sig], own_only: bool, persistent: bool| Resolver {
            output: object_ids(target, sigs, &wanted, own_only, persistent),
            masters: world.masters.iter().map(|m| object_ids(m, sigs, &wanted, false, persistent)).collect(),
            own_index,
            repair: self.fo76,
        };
        let resolvers = Resolvers {
            refr: resolver(&[*b"REFR"], true, false),
            door: resolver(&[*b"REFR"], false, true),
            cell: resolver(&[*b"CELL"], true, false),
            xczr: resolver(XCZR_TARGETS, false, false),
            xown: resolver(XOWN_TARGETS, false, false),
        };
        let changed = per_record(world, &[*b"REFR"], |_, rec| {
            if rec.form_id >> 24 != own_index || !rec.subs.iter().any(|s| REPAIRED.contains(&s.sig)) {
                return None;
            }
            repaired(&rec, &resolvers)
        });
        report.changed(FACTORY.name, changed);
        report
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(sig: &[u8; 4], id: u32, flags: u32, subs: &[(&[u8; 4], Vec<u8>)]) -> Vec<u8> {
        let mut payload = Vec::new();
        for (sig, data) in subs {
            payload.extend_from_slice(*sig);
            payload.extend_from_slice(&(data.len() as u16).to_le_bytes());
            payload.extend_from_slice(data);
        }
        let mut out = sig.to_vec();
        out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        out.extend_from_slice(&flags.to_le_bytes());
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

    fn door(id: u32, flags: u32, partner: u32) -> Vec<u8> {
        let mut xtel = vec![0u8; 36];
        xtel[..4].copy_from_slice(&partner.to_le_bytes());
        record(b"REFR", id, flags, &[(b"XTEL", xtel)])
    }

    /// FNV/Skyrim/Oblivion: an interior partner moves to its cell's Persistent group, an exterior one to the
    /// worldspace persistent cell's, each with the persistent flag; FO76 does not run it.
    #[test]
    fn temporary_teleport_partners_are_filed_persistent() {
        let (wrld, pcell, gcell, icell) = (0x0100_0A00u32, 0x0100_0B00u32, 0x0100_0B01u32, 0x0100_0C00u32);
        let (ext_a, ext_b, int_a) = (0x0100_0D00u32, 0x0100_0D01u32, 0x0100_0D02u32);
        let grid = group(
            [0, 0, 0, 0],
            4,
            group([0, 0, 0, 0], 5, [record(b"CELL", gcell, 0, &[]), group(gcell.to_le_bytes(), CELL_CHILDREN, group(gcell.to_le_bytes(), TEMPORARY_GROUP, door(ext_b, 0, ext_a)))].concat()),
        );
        let world_children = group(
            wrld.to_le_bytes(),
            WORLD_CHILDREN,
            [record(b"CELL", pcell, 0x400, &[]), group(pcell.to_le_bytes(), CELL_CHILDREN, group(pcell.to_le_bytes(), PERSISTENT_GROUP, door(ext_a, 0x400, ext_b))), grid].concat(),
        );
        let interior = group(
            [0, 0, 0, 0],
            2,
            group([0, 0, 0, 0], 3, [record(b"CELL", icell, 0, &[]), group(icell.to_le_bytes(), CELL_CHILDREN, group(icell.to_le_bytes(), TEMPORARY_GROUP, door(int_a, 0, ext_a)))].concat()),
        );
        let mut bytes = record(b"TES4", 0, 0, &[(b"HEDR", vec![0, 0, 0x80, 0x3F, 0, 0, 0, 0, 0, 8, 0, 0]), (b"MAST", b"Fallout4.esm\0".to_vec()), (b"DATA", vec![0; 8])]);
        bytes.extend(group(*b"WRLD", 0, [record(b"WRLD", wrld, 0, &[]), world_children].concat()));
        bytes.extend(group(*b"CELL", 0, interior));
        let plugin = || Plugin::from_bytes("Out.esm", bytes.clone()).unwrap();

        // ext_a names ext_b; int_a names ext_a (already persistent, untouched).
        let mut world = World::new(plugin(), Vec::new(), None);
        for source_game in ["fnv", "skyrimse", "oblivion"] {
            assert!(build_persist(&RunContext { source_game, target_game: "fo4", ..RunContext::default() }).unwrap().is_some(), "{source_game}");
        }
        assert!(build_persist(&RunContext { source_game: "fo76", target_game: "fo4", ..RunContext::default() }).unwrap().is_none());
        let pcell_path = [world.group_path(pcell).to_vec(), vec![GroupKey { label: pcell.to_le_bytes(), kind: CELL_CHILDREN }, GroupKey { label: pcell.to_le_bytes(), kind: PERSISTENT_GROUP }]].concat();
        let int_path = [world.group_path(int_a).split_last().unwrap().1.to_vec(), vec![GroupKey { label: icell.to_le_bytes(), kind: PERSISTENT_GROUP }]].concat();
        PersistPartners.run(&mut world);
        assert_eq!(world.target_record(ext_b).unwrap().flags & PERSISTENT, PERSISTENT);
        assert_eq!(world.group_path(ext_b), pcell_path.as_slice());
        assert!(world.edits().get(&int_a).is_none(), "int_a is no partner");
        assert!(world.edits().get(&ext_a).is_none(), "already persistent");

        let mut world = World::new(plugin(), Vec::new(), None);
        let mut rec = world.target_record(ext_a).unwrap();
        rec.subs[0].data[..4].copy_from_slice(&int_a.to_le_bytes());
        world.commit(vec![rec]);
        PersistPartners.run(&mut world);
        assert_eq!(world.target_record(int_a).unwrap().flags & PERSISTENT, PERSISTENT);
        assert_eq!(world.group_path(int_a), int_path.as_slice());
    }

    fn resolver(output: &[u32], master: &[u32]) -> Resolver {
        Resolver { output: output.iter().copied().collect(), masters: vec![master.iter().copied().collect()], own_index: 1, repair: true }
    }

    #[test]
    fn rebinds_masterless_doors_and_drops_dangling_targets() {
        let r = Resolvers {
            refr: resolver(&[], &[]),
            door: resolver(&[0x801], &[0x801]),
            cell: resolver(&[0x900], &[]),
            xczr: resolver(&[], &[]),
            xown: resolver(&[], &[0x10]),
        };
        let mut xtel = vec![0u8; 36];
        xtel[..4].copy_from_slice(&0x0000_0801u32.to_le_bytes());
        xtel[32..].copy_from_slice(&0x0000_0900u32.to_le_bytes());
        let sub = |sig: &[u8; 4], data: Vec<u8>| Sub { sig: *sig, data };
        let rec = Rec {
            sig: *b"REFR",
            form_id: 0x0100_0A00,
            flags: 0,
            version_control: 0,
            form_version: 131,
            version2: 0,
            subs: vec![sub(b"XTEL", xtel), sub(b"XOWN", 0x0000_0011u32.to_le_bytes().to_vec()), sub(b"XRNK", vec![0; 4]), sub(b"XASP", vec![0; 4])],
        };
        let out = repaired(&rec, &r).unwrap();
        assert_eq!(out.subs.len(), 1);
        assert_eq!(u32_at(&out.subs[0].data, 0), Some(0x0100_0801));
        assert_eq!(u32_at(&out.subs[0].data, 32), Some(0x0100_0900));

        // FNV/Skyrim: a door Fallout4.esm holds keeps its master id; the transition cell only the output
        // has at that object id is not the one meant, so the XTEL goes.
        let keep_only = |r: Resolver| Resolver { repair: false, ..r };
        let r = Resolvers { refr: keep_only(r.refr), door: keep_only(r.door), cell: keep_only(r.cell), xczr: keep_only(r.xczr), xown: keep_only(r.xown) };
        let out = repaired(&rec, &r).unwrap();
        assert!(out.subs.is_empty(), "{:?}", out.subs);
    }
}

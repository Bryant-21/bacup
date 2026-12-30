//! "Repair Placed-Child Refs" sub-pass `repair_placed_linked_refs` (every `*:fo4` pair): placed-only
//! FormID slots (`XLKR`, `XPLK`, `XESP`, `XAPR`, `XATR`, `XLOC`, `XNDP`) of own placed refs that skipped the
//! cell-slice remap still carry the source's `0x00` index, which FO4 reads as `Fallout4.esm`. A slot
//! naming a master record of an allowed kind stays; else (FO76 only) it moves to the output when the output
//! has an allowed record at that object id; else a nullable slot is nulled and an `XPLK` / `XATR` / `XNDP` row is
//! dropped. Raw bytes, no re-encode.
//!
//! Only FO76 repairs to the output: its ids are masterless and preserved, so the output's record at that
//! object id is the one meant. For other sources the output's namesake id is an unrelated record.

use conv_core::error::ConversionError;
use conv_core::engine::{Report, RuleFactory, RuleSet, RunContext, per_record};
use conv_core::plugin::{Rec, Sig};
use conv_core::world::World;
use rustc_hash::FxHashSet;

pub const FACTORY: RuleFactory = RuleFactory { name: "repair_placed_linked_refs", build };

const OBJECT_ID: u32 = 0x00FF_FFFF;
const OWNERS: [Sig; 4] = [*b"REFR", *b"ACHR", *b"PGRE", *b"PHZD"];
const REPAIRED: [Sig; 7] = [*b"XLKR", *b"XPLK", *b"XESP", *b"XAPR", *b"XATR", *b"XLOC", *b"XNDP"];
const LINKED_REF: &[Sig] = &[*b"PLYR", *b"ACHR", *b"REFR", *b"PGRE", *b"PHZD", *b"PMIS", *b"PARW", *b"PBAR", *b"PBEA", *b"PCON", *b"PFLA"];
const LINKED_KEYWORD_OR_REF: &[Sig] =
    &[*b"KYWD", *b"PLYR", *b"ACHR", *b"REFR", *b"PGRE", *b"PHZD", *b"PMIS", *b"PARW", *b"PBAR", *b"PBEA", *b"PCON", *b"PFLA"];
const SPLINE_TARGET: &[Sig] = &[*b"REFR", *b"ACHR"];
const KEY: &[Sig] = &[*b"KEYM"];
const NAVMESH: &[Sig] = &[*b"NAVM"];

fn build(run: &RunContext<'_>) -> Result<Option<Box<dyn RuleSet>>, ConversionError> {
    Ok(crate::targets_fo4(run).then(|| Box::new(Rules { repair: crate::fo76_to_fo4(run) }) as Box<dyn RuleSet>))
}

struct Rules {
    /// Rebind a slot to the output's record at the same object id.
    repair: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Slot {
    Keep,
    Rewrite(u32),
    Invalid,
}

/// One slot kind: the record kinds it may name and the output's own object ids of those kinds.
struct Kind<'a> {
    allowed: &'a [Sig],
    own: FxHashSet<u32>,
}

struct Ctx<'w, 'h> {
    world: &'w World<'h>,
    own_index: u32,
    repair: bool,
}

impl Ctx<'_, '_> {
    fn master_sig(&self, raw: u32) -> Option<Sig> {
        let master = self.world.masters.get((raw >> 24) as usize)?;
        master.read((master.own_index() << 24) | (raw & OBJECT_ID)).map(|r| r.sig)
    }

    fn slot(&self, raw: u32, kind: &Kind<'_>) -> Slot {
        let object_id = raw & OBJECT_ID;
        if object_id == 0 {
            return Slot::Keep;
        }
        let index = raw >> 24;
        if index == self.own_index {
            return if kind.own.contains(&object_id) { Slot::Keep } else { Slot::Invalid };
        }
        if index > self.own_index {
            return Slot::Keep;
        }
        if self.master_sig(raw).is_some_and(|sig| kind.allowed.contains(&sig)) {
            return Slot::Keep;
        }
        if self.repair && kind.own.contains(&object_id) { Slot::Rewrite((self.own_index << 24) | object_id) } else { Slot::Invalid }
    }

    fn repair_nullable(&self, data: &mut [u8], at: usize, kind: &Kind<'_>) -> bool {
        let Some(raw) = data.get(at..at + 4).map(|b| u32::from_le_bytes(b.try_into().unwrap())) else { return false };
        let value = match self.slot(raw, kind) {
            Slot::Keep => return false,
            Slot::Rewrite(raw) => raw,
            Slot::Invalid => 0,
        };
        data[at..at + 4].copy_from_slice(&value.to_le_bytes());
        true
    }
}

struct Kinds<'a> {
    keyword_or_ref: Kind<'a>,
    linked_ref: Kind<'a>,
    spline_target: Kind<'a>,
    key: Kind<'a>,
    navmesh: Kind<'a>,
}

/// The ref with its slots repaired; `None` when nothing changes.
fn repaired(ctx: &Ctx<'_, '_>, kinds: &Kinds<'_>, mut rec: Rec) -> Option<Rec> {
    let mut changed = false;
    let own_index = ctx.own_index;
    rec.subs.retain_mut(|sub| {
        let raw = sub.data.get(..4).map(|b| u32::from_le_bytes(b.try_into().unwrap()));
        match &sub.sig {
            b"XLKR" => {
                changed |= ctx.repair_nullable(&mut sub.data, 0, &kinds.keyword_or_ref);
                let ref_was_set = sub.data.get(4..8).is_some_and(|b| u32::from_le_bytes(b.try_into().unwrap()) & OBJECT_ID != 0);
                changed |= ctx.repair_nullable(&mut sub.data, 4, &kinds.linked_ref);
                // A link whose ref target did not convert links nothing: drop the row, not leave a NULL link.
                !(ref_was_set && sub.data[4..8] == [0; 4])
            }
            b"XESP" | b"XAPR" => {
                changed |= ctx.repair_nullable(&mut sub.data, 0, &kinds.linked_ref);
                true
            }
            b"XLOC" => {
                changed |= ctx.repair_nullable(&mut sub.data, 4, &kinds.key);
                true
            }
            b"XPLK" | b"XATR" => {
                let Some(raw) = raw else { return true };
                let kind = if &sub.sig == b"XATR" { &kinds.linked_ref } else { &kinds.spline_target };
                match ctx.slot(raw, kind) {
                    Slot::Keep => true,
                    Slot::Rewrite(repaired) => {
                        sub.data[..4].copy_from_slice(&repaired.to_le_bytes());
                        changed = true;
                        true
                    }
                    Slot::Invalid => {
                        changed = true;
                        false
                    }
                }
            }
            b"XNDP" => {
                let Some(raw) = raw.filter(|raw| raw & OBJECT_ID != 0 && raw >> 24 <= own_index) else {
                    changed = true;
                    return false;
                };
                let object_id = raw & OBJECT_ID;
                let slot = if ctx.repair && raw >> 24 < own_index && kinds.navmesh.own.contains(&object_id) {
                    Slot::Rewrite((own_index << 24) | object_id)
                } else {
                    ctx.slot(raw, &kinds.navmesh)
                };
                match slot {
                    Slot::Keep => true,
                    Slot::Rewrite(repaired) => {
                        sub.data[..4].copy_from_slice(&repaired.to_le_bytes());
                        changed = true;
                        true
                    }
                    Slot::Invalid => {
                        changed = true;
                        false
                    }
                }
            }
            _ => true,
        }
    });
    changed.then_some(rec)
}

impl RuleSet for Rules {
    fn run(&self, world: &mut World<'_>) -> Report {
        let mut report = Report::default();
        let own_index = world.target.own_index();
        if own_index > 0xFF {
            return report;
        }
        let own_ids = |sigs: &[Sig]| -> FxHashSet<u32> {
            sigs.iter().flat_map(|sig| world.target_form_ids(sig)).filter(|raw| raw >> 24 == own_index).map(|raw| raw & OBJECT_ID).collect()
        };
        let kinds = Kinds {
            keyword_or_ref: Kind { allowed: LINKED_KEYWORD_OR_REF, own: own_ids(LINKED_KEYWORD_OR_REF) },
            linked_ref: Kind { allowed: LINKED_REF, own: own_ids(LINKED_REF) },
            spline_target: Kind { allowed: SPLINE_TARGET, own: own_ids(SPLINE_TARGET) },
            key: Kind { allowed: KEY, own: own_ids(KEY) },
            navmesh: Kind { allowed: NAVMESH, own: own_ids(NAVMESH) },
        };
        let changed = per_record(world, &OWNERS, |world, rec| {
            if rec.form_id >> 24 != own_index || !rec.subs.iter().any(|s| REPAIRED.contains(&s.sig)) {
                return None;
            }
            repaired(&Ctx { world, own_index, repair: self.repair }, &kinds, rec)
        });
        report.changed(FACTORY.name, changed);
        report
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use conv_core::plugin::{Plugin, Sub};

    #[test]
    fn rebinds_zero_index_slots_and_drops_dangling_rows() {
        let target = Plugin::from_records("Out.esm", &["Fallout4.esm"], &[]).unwrap();
        let world = World::new(target, Vec::new(), None);
        let ctx = Ctx { world: &world, own_index: 1, repair: true };
        let kind = |allowed, own: &[u32]| Kind { allowed, own: own.iter().copied().collect() };
        let kinds = Kinds {
            keyword_or_ref: kind(LINKED_KEYWORD_OR_REF, &[0x10]),
            linked_ref: kind(LINKED_REF, &[0x20]),
            spline_target: kind(SPLINE_TARGET, &[]),
            key: kind(KEY, &[]),
            navmesh: kind(NAVMESH, &[0x30]),
        };
        let pair = |a: u32, b: u32| [a.to_le_bytes(), b.to_le_bytes()].concat();
        let sub = |sig: &[u8; 4], data: Vec<u8>| Sub { sig: *sig, data };
        let rec = Rec {
            sig: *b"REFR",
            form_id: 0x0100_0800,
            flags: 0,
            version_control: 0,
            form_version: 131,
            version2: 0,
            subs: vec![
                sub(b"XLKR", pair(0x10, 0x20)),
                sub(b"XLKR", pair(0, 0x21)),
                sub(b"XLKR", pair(0x10, 0)),
                sub(b"XPLK", 0x40u32.to_le_bytes().to_vec()),
                sub(b"XATR", 0x0100_0020u32.to_le_bytes().to_vec()),
                sub(b"XATR", 0x0100_0021u32.to_le_bytes().to_vec()),
                sub(b"XNDP", pair(0x30, 0)),
            ],
        };
        let out = repaired(&ctx, &kinds, rec.clone()).unwrap();
        let data: Vec<_> = out.subs.iter().map(|s| (s.sig, s.data.clone())).collect();
        assert_eq!(data, [(*b"XLKR", pair(0x0100_0010, 0x0100_0020)), (*b"XLKR", pair(0x0100_0010, 0)), (*b"XATR", 0x0100_0020u32.to_le_bytes().to_vec()), (*b"XNDP", pair(0x0100_0030, 0))]);

        // FNV/Skyrim: the output's namesake ids are not the record meant; links to them drop, a keyword nulls.
        let out = repaired(&Ctx { repair: false, ..ctx }, &kinds, rec).unwrap();
        let data: Vec<_> = out.subs.iter().map(|s| (s.sig, s.data.clone())).collect();
        assert_eq!(data, [(*b"XLKR", pair(0, 0)), (*b"XATR", 0x0100_0020u32.to_le_bytes().to_vec())]);
    }

    #[test]
    fn own_links_to_refs_that_did_not_convert_drop() {
        let target = Plugin::from_records("Out.esm", &["Fallout4.esm"], &[]).unwrap();
        let world = World::new(target, Vec::new(), None);
        let ctx = Ctx { world: &world, own_index: 1, repair: false };
        let kind = |allowed, own: &[u32]| Kind { allowed, own: own.iter().copied().collect() };
        let kinds = Kinds {
            keyword_or_ref: kind(LINKED_KEYWORD_OR_REF, &[]),
            linked_ref: kind(LINKED_REF, &[0x0B_E7AD]),
            spline_target: kind(SPLINE_TARGET, &[]),
            key: kind(KEY, &[]),
            navmesh: kind(NAVMESH, &[]),
        };
        let link = |to: u32| Sub { sig: *b"XLKR", data: [0u32.to_le_bytes(), to.to_le_bytes()].concat() };
        let rec = Rec { sig: *b"REFR", form_id: 0x0100_0900, flags: 0, version_control: 0, form_version: 131, version2: 0, subs: vec![link(0x010B_E7AD), link(0x010B_E7AC)] };
        let out = repaired(&ctx, &kinds, rec).unwrap();
        assert_eq!(out.subs.len(), 1);
        assert_eq!(out.subs[0].data[4..], 0x010B_E7ADu32.to_le_bytes());
    }
}

//! "Repair Placed-Child Refs" sub-pass `strip_refr_placed_child_subrecords`: placed REFRs skip the record-phase
//! reference-type sweep (the cell-slice copy re-inserts them later), so their wrong-typed `XRFG` (→ RFGP),
//! `XLYR` (→ LAYR) and `XASP` (→ REFR) survive to here. The action comes from the target schema: a
//! NULL-allowed slot is nulled, an optional one is stripped; a null slot under strip goes too, and a
//! dangling `XRFG` / `XLYR` is stripped since their target kinds are never carried. A slot resolves through
//! the output first, then the master its index names.

use conv_core::error::ConversionError;
use conv_core::engine::{Report, RuleFactory, RuleSet, RunContext};
use conv_core::plugin::{Rec, Sig};
use conv_core::schema::Schema;
use conv_core::world::World;
use esp_authoring_core::plugin_runtime::compiled_schema_for_game_str;
use esp_authoring_core::plugin_runtime::CompiledSchema;
use std::sync::Arc;
use rayon::prelude::*;

pub const FACTORY: RuleFactory = RuleFactory { name: "strip_refr_placed_child_subrecords", build };

const OBJECT_ID: u32 = 0x00FF_FFFF;
const SUBS: [(Sig, bool); 3] = [(*b"XRFG", true), (*b"XLYR", true), (*b"XASP", false)];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Action {
    Null,
    Strip,
}

struct Slot {
    sub: Sig,
    action: Action,
    strip_dangling: bool,
}

fn build(run: &RunContext<'_>) -> Result<Option<Box<dyn RuleSet>>, ConversionError> {
    let compiled = compiled_schema_for_game_str(run.target_game)?;
    let schema = Schema::for_game(run.target_game)?;
    let slots: Vec<Slot> = SUBS
        .iter()
        .filter_map(|(sub, dangling)| {
            let name = std::str::from_utf8(sub).ok()?;
            let spec = compiled.allowed_targets("REFR", name)?;
            let required = compiled.record_def("REFR").and_then(|d| d.subrecords.iter().find(|s| s.id == name)).is_some_and(|s| s.required());
            let action = if spec.null_allowed {
                Action::Null
            } else if !required {
                Action::Strip
            } else {
                return None;
            };
            Some(Slot { sub: *sub, action, strip_dangling: action == Action::Strip && *dangling })
        })
        .collect();
    Ok((!slots.is_empty()).then(|| Box::new(Rules { schema, compiled: compiled.clone(), slots }) as Box<dyn RuleSet>))
}

struct Rules {
    schema: Schema,
    compiled: Arc<CompiledSchema>,
    slots: Vec<Slot>,
}

/// The signature `raw` names: the output's record, else the record of the master its index names.
fn resolve(world: &World<'_>, raw: u32) -> Option<Sig> {
    if let Some(rec) = world.target_record(raw) {
        return Some(rec.sig);
    }
    let master = world.masters.get((raw >> 24) as usize)?;
    master.read((master.own_index() << 24) | (raw & OBJECT_ID)).map(|r| r.sig)
}

fn apply(world: &World<'_>, compiled: &CompiledSchema, slot: &Slot, rec: &mut Rec) -> bool {
    let sub_name = std::str::from_utf8(&slot.sub).unwrap_or("");
    let mut changed = false;
    rec.subs.retain_mut(|sub| {
        if sub.sig != slot.sub {
            return true;
        }
        let raw = sub.data.get(..4).map(|b| u32::from_le_bytes(b.try_into().unwrap()));
        let Some(raw) = raw.filter(|raw| raw & OBJECT_ID != 0) else {
            changed |= slot.action == Action::Strip;
            return slot.action != Action::Strip;
        };
        let Some(sig) = resolve(world, raw) else {
            changed |= slot.strip_dangling;
            return !slot.strip_dangling;
        };
        if compiled.allowed_targets("REFR", sub_name).is_none_or(|spec| spec.allows_target(std::str::from_utf8(&sig).unwrap_or(""))) {
            return true;
        }
        changed = true;
        match slot.action {
            Action::Null => {
                sub.data[..4].copy_from_slice(&0u32.to_le_bytes());
                true
            }
            Action::Strip => false,
        }
    });
    changed
}

/// `XRMR` counts the `XLRM` chunks after it and the loader takes that many, so a row dropped earlier made it read
/// `DATA` as a room reference and lose the marker's position.
fn sync_room_count(rec: &mut Rec) -> bool {
    let rows = rec.subs.iter().filter(|sub| sub.sig == *b"XLRM").count() as u8;
    match rec.subs.iter_mut().find(|sub| sub.sig == *b"XRMR") {
        Some(count) if count.data.first().is_some_and(|n| *n != rows) => {
            count.data[0] = rows;
            true
        }
        _ => false,
    }
}

impl RuleSet for Rules {
    fn run(&self, world: &mut World<'_>) -> Report {
        let mut report = Report::default();
        let ids = world.target_form_ids(b"REFR");
        let frozen = &*world;
        let changed: Vec<Rec> = ids
            .par_iter()
            .filter_map(|raw| {
                let mut rec = frozen.target_record(*raw)?;
                let mut changed = sync_room_count(&mut rec);
                for slot in &self.slots {
                    changed |= apply(frozen, &self.compiled, slot, &mut rec);
                }
                changed.then(|| crate::reencoded(&self.schema, rec))
            })
            .collect();
        let mut out = Vec::with_capacity(changed.len());
        for mut rec in changed {
            crate::reintern_lstrings(&self.schema, world, &mut rec);
            out.push(rec);
        }
        report.changed(FACTORY.name, out.len());
        world.commit(out);
        report
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use conv_core::plugin::Sub;

    #[test]
    fn room_count_follows_the_surviving_rows() {
        let mut rec = Rec { sig: *b"REFR", form_id: 1, flags: 0, version_control: 0, form_version: 131, version2: 0, subs: vec![
            Sub { sig: *b"XRMR", data: vec![2, 0, 1, 0] },
            Sub { sig: *b"XLRM", data: vec![0; 4] },
        ] };
        assert!(sync_room_count(&mut rec));
        assert_eq!(rec.subs[0].data, [1, 0, 1, 0]);
        assert!(!sync_room_count(&mut rec));
    }
}

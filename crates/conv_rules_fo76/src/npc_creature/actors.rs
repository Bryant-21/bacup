//! Small per-record NPC_/RACE rules.
//! - `clear_protected_on_hostile_actors`: FO76 sets ACBS `Protected` (0x800) on hostile creatures; in FO4 it
//!   makes them unkillable by anyone but the player, so it is cleared when AIDT aggression is Very Aggressive
//!   or Frenzied.
//! - `clear_orphaned_npc_template_flags`: an NPC whose ACBS template flags point at no TPLT, or at an own
//!   LVLN that lost every entry, has no race at load and crashes cell streaming. A TPLT that is not one of
//!   the target's NPC_/LVLN records is a master template and is trusted. An NPC with Use Traits and no RNAM
//!   keeps its flags with a warning: clearing them leaves a null race, which crashes `Actor::InitItemImpl`.
//! - `strip_orphan_race_properties`: drops RACE PRPS rows whose actor value is null; a payload that is not
//!   whole rows is left alone, an emptied PRPS is kept.

use conv_core::error::ConversionError;
use conv_core::plugin::Rec;
use conv_core::schema::Schema;
use conv_core::world::World;
use rustc_hash::FxHashMap;
use std::sync::Mutex;

use super::{LVLN, NPC_, RACE, u16_at, u32_at};
use super::{BuildCtx, Outcome, Rules, per_record};
use conv_core::engine::RuleFactory;

pub const CLEAR_PROTECTED: RuleFactory =
    RuleFactory { name: "clear_protected_on_hostile_actors", build: |c| super::rule_set(build(c, Kind::ClearProtected)) };
pub const CLEAR_ORPHANED_TEMPLATE_FLAGS: RuleFactory =
    RuleFactory { name: "clear_orphaned_npc_template_flags", build: |c| super::rule_set(build(c, Kind::ClearOrphaned)) };
pub const STRIP_ORPHAN_RACE_PROPERTIES: RuleFactory =
    RuleFactory { name: "strip_orphan_race_properties", build: |c| super::rule_set(build(c, Kind::StripRaceProperties)) };

const ACBS_PROTECTED: u32 = 0x800;
const TEMPLATE_USE_TRAITS: u16 = 0x0001;
const AGGRESSION_VERY_AGGRESSIVE: u8 = 2;

#[derive(Clone, Copy)]
enum Kind {
    ClearProtected,
    ClearOrphaned,
    StripRaceProperties,
}

struct Actors {
    kind: Kind,
    acbs_flags: usize,
    acbs_template_flags: usize,
    aidt_aggression: usize,
    tplt: usize,
    prps_row: usize,
    prps_value: usize,
}

fn build(ctx: &BuildCtx<'_>, kind: Kind) -> Result<Option<Box<dyn Rules>>, ConversionError> {
    if ctx.target_game != "fo4" {
        return Ok(None);
    }
    let schema = Schema::for_game(ctx.target_game)?;
    let acbs = schema.layout(&NPC_, b"ACBS");
    let prps = schema.layout(&RACE, b"PRPS");
    Ok(Some(Box::new(Actors {
        kind,
        acbs_flags: acbs.offset("flags"),
        acbs_template_flags: acbs.offset("template_flags"),
        aidt_aggression: schema.layout(&NPC_, b"AIDT").offset("aggression"),
        tplt: schema.layout(&NPC_, b"TPLT").offset("default_template"),
        prps_row: prps.row_size,
        prps_value: prps.offset("properties_actor_value"),
    })))
}

impl Rules for Actors {
    fn needs_mapper(&self) -> bool {
        match self.kind {
            Kind::ClearProtected | Kind::ClearOrphaned | Kind::StripRaceProperties => false,
        }
    }

    fn run(&self, world: &mut World<'_>) -> Outcome {
        let mut out = Outcome::default();
        match self.kind {
            Kind::ClearProtected => {
                let ids = per_record(world, &[NPC_], |_, rec| self.clear_protected(rec));
                out.report.changed(CLEAR_PROTECTED.name, ids.len());
            }
            Kind::ClearOrphaned => {
                let targets = template_targets(world);
                let raceless = Mutex::new(Vec::new());
                let ids = per_record(world, &[NPC_], |_, rec| self.clear_orphaned(&targets, &raceless, rec));
                out.report.changed(CLEAR_ORPHANED_TEMPLATE_FLAGS.name, ids.len());
                let mut raceless = raceless.into_inner().unwrap_or_default();
                raceless.sort_unstable();
                for id in raceless {
                    out.report.warn(
                        CLEAR_ORPHANED_TEMPLATE_FLAGS.name,
                        format!("NPC_ {id:08X}: template is orphaned but flags kept, it has Use Traits and no RNAM race"),
                    );
                }
            }
            Kind::StripRaceProperties => {
                out.moved = per_record(world, &[RACE], |_, rec| self.strip_race_properties(rec));
                out.report.changed(STRIP_ORPHAN_RACE_PROPERTIES.name, out.moved.len());
            }
        }
        out
    }
}

impl Actors {
    fn clear_protected(&self, mut rec: Rec) -> Option<Rec> {
        let aggression = rec.first(b"AIDT").and_then(|d| d.get(self.aidt_aggression).copied())?;
        if aggression < AGGRESSION_VERY_AGGRESSIVE {
            return None;
        }
        let acbs = rec.subs.iter_mut().find(|s| s.sig == *b"ACBS" && s.data.len() >= 4)?;
        let flags = u32_at(&acbs.data, self.acbs_flags)?;
        if flags & ACBS_PROTECTED == 0 {
            return None;
        }
        acbs.data[self.acbs_flags..self.acbs_flags + 4].copy_from_slice(&(flags & !ACBS_PROTECTED).to_le_bytes());
        Some(rec)
    }

    fn clear_orphaned(&self, targets: &FxHashMap<u32, bool>, raceless: &Mutex<Vec<u32>>, mut rec: Rec) -> Option<Rec> {
        let template = rec.subs.iter().find(|s| s.sig == *b"TPLT").and_then(|s| u32_at(&s.data, self.tplt));
        if template.is_some_and(|t| targets.get(&t) != Some(&false)) {
            return None;
        }
        let at = self.acbs_template_flags;
        let has_race = rec.first(b"RNAM").and_then(|d| u32_at(d, 0)).is_some_and(|race| race != 0);
        let form_id = rec.form_id;
        let acbs = rec.subs.iter_mut().find(|s| s.sig == *b"ACBS" && s.data.len() >= at + 2)?;
        let flags = u16_at(&acbs.data, at)?;
        if flags == 0 {
            return None;
        }
        if flags & TEMPLATE_USE_TRAITS != 0 && !has_race {
            raceless.lock().unwrap_or_else(|e| e.into_inner()).push(form_id);
            return None;
        }
        acbs.data[at..at + 2].fill(0);
        Some(rec)
    }

    fn strip_race_properties(&self, mut rec: Rec) -> Option<Rec> {
        let mut changed = false;
        for sub in rec.subs.iter_mut().filter(|s| s.sig == *b"PRPS") {
            if sub.data.len() % self.prps_row != 0 {
                continue;
            }
            let kept: Vec<u8> = sub
                .data
                .chunks_exact(self.prps_row)
                .filter(|row| u32_at(row, self.prps_value) != Some(0))
                .flatten()
                .copied()
                .collect();
            if kept.len() != sub.data.len() {
                sub.data = kept;
                changed = true;
            }
        }
        changed.then_some(rec)
    }
}

/// Own NPC_ and LVLN records an NPC may template off: `true` when usable, `false` for an LVLN with no entries
/// left.
fn template_targets(world: &World) -> FxHashMap<u32, bool> {
    let mut targets = FxHashMap::default();
    for id in world.target_form_ids(&NPC_) {
        targets.insert(id, true);
    }
    for id in world.target_form_ids(&LVLN) {
        let usable = world.target_record(id).is_some_and(|r| r.has(b"LVLO"));
        targets.insert(id, usable);
    }
    targets
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn orphaned_template_flags_are_kept_when_clearing_would_leave_no_race() {
        use conv_core::plugin::Sub;
        let schema = Schema::for_game("fo4").unwrap();
        let acbs = schema.layout(&NPC_, b"ACBS");
        let rules = Actors {
            kind: Kind::ClearOrphaned,
            acbs_flags: acbs.offset("flags"),
            acbs_template_flags: acbs.offset("template_flags"),
            aidt_aggression: 0,
            tplt: schema.layout(&NPC_, b"TPLT").offset("default_template"),
            prps_row: 1,
            prps_value: 0,
        };
        let empty_list: u32 = 0x0100_0800;
        let targets = FxHashMap::from_iter([(empty_list, false)]);
        let npc = |race: bool| {
            let mut acbs = vec![0; 24];
            acbs[rules.acbs_template_flags] = (TEMPLATE_USE_TRAITS | 0x0002) as u8;
            let mut subs = vec![Sub { sig: *b"ACBS", data: acbs }, Sub { sig: *b"TPLT", data: empty_list.to_le_bytes().to_vec() }];
            if race {
                subs.push(Sub { sig: *b"RNAM", data: 0x0001_3746_u32.to_le_bytes().to_vec() });
            }
            Rec { sig: NPC_, form_id: 0x0151_B82A, flags: 0, version_control: 0, form_version: 131, version2: 0, subs }
        };
        let raceless = Mutex::new(Vec::new());

        assert!(rules.clear_orphaned(&targets, &raceless, npc(false)).is_none());
        assert_eq!(*raceless.lock().unwrap(), vec![0x0151_B82A]);

        let cleared = rules.clear_orphaned(&targets, &raceless, npc(true)).expect("an NPC with a race still clears");
        assert_eq!(u16_at(cleared.first(b"ACBS").unwrap(), rules.acbs_template_flags), Some(0));
        assert_eq!(raceless.lock().unwrap().len(), 1);
    }
}

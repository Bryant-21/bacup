//! Small per-record NPC_/RACE rules.
//! - `clear_protected_on_hostile_actors`: FO76 sets ACBS `Protected` (0x800) on hostile creatures; in FO4 it
//!   makes them unkillable by anyone but the player, so it is cleared when AIDT aggression is Very Aggressive
//!   or Frenzied.
//! - `calm_prey_animals`: FO76 prey is Aggressive, Cowardly and `Disable Combat`. FO4 lets a Non-Hostile race run
//!   from the player only at aggression 0 and confidence 0 (`Actor::StartCombat`), so aggressive prey is hostile
//!   to the player, never attacks and never leaves. It becomes Unaggressive, as FO4's own rabbits are.
//! - `clear_orphaned_npc_template_flags`: an NPC whose ACBS template flags point at no TPLT, or at an own
//!   LVLN that lost every entry, has no race at load and crashes cell streaming. A TPLT that is not one of
//!   the target's NPC_/LVLN records is a master template and is trusted. An NPC with Use Traits and no RNAM
//!   keeps its flags with a warning: clearing them leaves a null race, which crashes `Actor::InitItemImpl`.
//! - `crater_raiders_keep_their_faction`: `LCharRaider` and `EncRaider01Template` are the Crater's raiders in FO76, who
//!   leave a stranger alone, and hostile ones under the same ids in FO4. Actors of the Crater that take faction or AI
//!   data from there use their own instead. So do, with the AI data, the guard dogs of settlers and the raiders of two
//!   quests who belong to no side: the player walks among them until the quest starts a fight.
//! - `script_mannequins`: FO76 runs its mannequins in the game itself. In FO4 the script and keywords of its armor racks make one
//!   stand still and open its inventory; without them it is a person who says "Hi". A mannequin takes both from FO4's rack.
//! - `strip_orphan_race_properties`: drops RACE PRPS rows whose actor value is null; a payload that is not
//!   whole rows is left alone, an emptied PRPS is kept.

use conv_core::error::ConversionError;
use conv_core::plugin::{Rec, Sub};
use conv_core::schema::Schema;
use conv_core::world::{FormKey, World};
use rustc_hash::FxHashMap;
use std::sync::Mutex;

use super::{LVLN, NPC_, RACE, u16_at, u32_at};
use super::{BuildCtx, Outcome, Rules, per_record};
use conv_core::engine::RuleFactory;

pub const CLEAR_PROTECTED: RuleFactory =
    RuleFactory { name: "clear_protected_on_hostile_actors", build: |c| super::rule_set(build(c, Kind::ClearProtected)) };
pub const CALM_PREY: RuleFactory = RuleFactory { name: "calm_prey_animals", build: |c| super::rule_set(build(c, Kind::CalmPrey)) };
pub const SCRIPT_MANNEQUINS: RuleFactory =
    RuleFactory { name: "script_mannequins", build: |c| super::rule_set(build(c, Kind::ScriptMannequins)) };
pub const CLEAR_ORPHANED_TEMPLATE_FLAGS: RuleFactory =
    RuleFactory { name: "clear_orphaned_npc_template_flags", build: |c| super::rule_set(build(c, Kind::ClearOrphaned)) };
pub const CRATER_RAIDERS_KEEP_THEIR_FACTION: RuleFactory =
    RuleFactory { name: "crater_raiders_keep_their_faction", build: |c| super::rule_set(build(c, Kind::CraterRaiders)) };
pub const STRIP_ORPHAN_RACE_PROPERTIES: RuleFactory =
    RuleFactory { name: "strip_orphan_race_properties", build: |c| super::rule_set(build(c, Kind::StripRaceProperties)) };

const ACBS_PROTECTED: u32 = 0x800;
const ACBS_DISABLE_COMBAT: u32 = 0x0200_0000;
const TEMPLATE_USE_TRAITS: u16 = 0x0001;
/// TPTA slot; the template flag is `1 << slot`.
const TEMPLATE_FACTIONS: usize = 2;
const TEMPLATE_AI_DATA: usize = 4;
const TEMPLATE_SCRIPT: usize = 9;
const TEMPLATE_KEYWORDS: usize = 12;
const TEMPLATE_SLOTS: usize = 13;
const ARMOR_RACK_PLUGIN: &str = "DLCworkshop02.esm";
const ARMOR_RACK_RACE: u32 = 0x0008AB;
const ARMOR_RACK_NPC: u32 = 0x0008B3;
const AGGRESSION_UNAGGRESSIVE: u8 = 0;
const AGGRESSION_AGGRESSIVE: u8 = 1;
const AGGRESSION_VERY_AGGRESSIVE: u8 = 2;
const CONFIDENCE_COWARDLY: u8 = 0;

/// `RaiderFaction` of Fallout4.esm.
const FO4_RAIDER_FACTION: u32 = 0x0001_CBED;
const SETTLER_FACTIONS: [&[u8]; 2] = [b"W05_SettlerFaction\0", b"Burn_HTSettlerFaction\0"];
const QUEST_RAIDERS: [&[u8]; 2] = [b"W05_MQR_203P_LvlRaiderGuard\0", b"WL026_LvlRaider\0"];

#[derive(Clone, Copy)]
enum Kind {
    ClearProtected,
    CalmPrey,
    ScriptMannequins,
    ClearOrphaned,
    CraterRaiders,
    StripRaceProperties,
}

struct Actors {
    kind: Kind,
    acbs_flags: usize,
    acbs_template_flags: usize,
    aidt_aggression: usize,
    aidt_confidence: usize,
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
    let aidt = schema.layout(&NPC_, b"AIDT");
    let prps = schema.layout(&RACE, b"PRPS");
    Ok(Some(Box::new(Actors {
        kind,
        acbs_flags: acbs.offset("flags"),
        acbs_template_flags: acbs.offset("template_flags"),
        aidt_aggression: aidt.offset("aggression"),
        aidt_confidence: aidt.offset("confidence"),
        tplt: schema.layout(&NPC_, b"TPLT").offset("default_template"),
        prps_row: prps.row_size,
        prps_value: prps.offset("properties_actor_value"),
    })))
}

impl Rules for Actors {
    fn needs_mapper(&self) -> bool {
        match self.kind {
            Kind::ClearProtected | Kind::CalmPrey | Kind::ScriptMannequins | Kind::ClearOrphaned | Kind::CraterRaiders | Kind::StripRaceProperties => false,
        }
    }

    fn run(&self, world: &mut World<'_>) -> Outcome {
        let mut out = Outcome::default();
        match self.kind {
            Kind::ClearProtected => {
                let ids = per_record(world, &[NPC_], |_, rec| self.clear_protected(rec));
                out.report.changed(CLEAR_PROTECTED.name, ids.len());
            }
            Kind::CalmPrey => {
                let ids = per_record(world, &[NPC_], |_, rec| self.calm_prey(rec));
                out.report.changed(CALM_PREY.name, ids.len());
            }
            Kind::ScriptMannequins => {
                let rack = |local| world.plugin_id(ARMOR_RACK_PLUGIN).and_then(|plugin| world.target_raw(FormKey { plugin, local }));
                let (Some(race), Some(npc)) = (rack(ARMOR_RACK_RACE), rack(ARMOR_RACK_NPC)) else { return out };
                let mut races = vec![race];
                // The posed mannequins' races name the rack's as the one whose armor they wear.
                races.extend(world.target_form_ids(&RACE).into_iter().filter(|&id| {
                    world.target_record(id).and_then(|r| r.first(b"RNAM").and_then(|d| u32_at(d, 0))) == Some(race)
                }));
                let ids = per_record(world, &[NPC_], |_, rec| self.script_mannequin(&races, npc, rec));
                out.report.changed(SCRIPT_MANNEQUINS.name, ids.len());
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
            Kind::CraterRaiders => {
                let named = |names: &[&[u8]]| -> Vec<u32> {
                    let is = |id: &u32| {
                        let rec = world.target_record(*id);
                        rec.as_ref().and_then(|r| r.first(b"EDID")).is_some_and(|d| names.iter().any(|name| d.eq_ignore_ascii_case(name)))
                    };
                    world.target_form_ids(b"FACT").into_iter().filter(is).collect()
                };
                let Some(crater) = named(&[b"W05_CraterRaiderFaction\0"]).first().copied() else { return out };
                let settlers = named(&SETTLER_FACTIONS);
                let ids = per_record(world, &[NPC_], |world, rec| self.keep_own_faction(world, crater, &settlers, rec));
                out.report.changed(CRATER_RAIDERS_KEEP_THEIR_FACTION.name, ids.len());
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

    fn calm_prey(&self, mut rec: Rec) -> Option<Rec> {
        if rec.first(b"ACBS").and_then(|d| u32_at(d, self.acbs_flags))? & ACBS_DISABLE_COMBAT == 0 {
            return None;
        }
        let aidt = rec.subs.iter_mut().find(|s| s.sig == *b"AIDT")?;
        let cowardly = aidt.data.get(self.aidt_confidence) == Some(&CONFIDENCE_COWARDLY);
        let aggression = aidt.data.get_mut(self.aidt_aggression)?;
        if !cowardly || *aggression == AGGRESSION_UNAGGRESSIVE {
            return None;
        }
        *aggression = AGGRESSION_UNAGGRESSIVE;
        Some(rec)
    }

    fn script_mannequin(&self, races: &[u32], rack: u32, mut rec: Rec) -> Option<Rec> {
        let race_at = rec.subs.iter().position(|s| s.sig == *b"RNAM")?;
        if !races.contains(&u32_at(&rec.subs[race_at].data, 0)?) {
            return None;
        }
        if !rec.has(b"TPTA") {
            rec.subs.insert(race_at, Sub { sig: *b"TPTA", data: vec![0; TEMPLATE_SLOTS * 4] });
        }
        if !rec.has(b"TPLT") {
            let at = rec.subs.iter().position(|s| s.sig == *b"TPTA")?;
            rec.subs.insert(at, Sub { sig: *b"TPLT", data: rack.to_le_bytes().to_vec() });
        }
        let slots = rec.subs.iter_mut().find(|s| s.sig == *b"TPTA" && s.data.len() == TEMPLATE_SLOTS * 4)?;
        for slot in [TEMPLATE_SCRIPT, TEMPLATE_KEYWORDS] {
            slots.data[slot * 4..slot * 4 + 4].copy_from_slice(&rack.to_le_bytes());
        }
        let at = self.acbs_template_flags;
        let acbs = rec.subs.iter_mut().find(|s| s.sig == *b"ACBS" && s.data.len() >= at + 2)?;
        let flags = u16_at(&acbs.data, at)? | 1 << TEMPLATE_SCRIPT | 1 << TEMPLATE_KEYWORDS;
        acbs.data[at..at + 2].copy_from_slice(&flags.to_le_bytes());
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

    fn keep_own_faction(&self, world: &World<'_>, crater: u32, settlers: &[u32], mut rec: Rec) -> Option<Rec> {
        let mut factions = rec.subs.iter().filter(|s| s.sig == *b"SNAM").filter_map(|s| u32_at(&s.data, 0));
        let of_the_crater = factions.clone().any(|f| f == crater);
        let quest_raider = rec.first(b"EDID").is_some_and(|d| QUEST_RAIDERS.iter().any(|name| d.eq_ignore_ascii_case(name)));
        if !of_the_crater && !quest_raider && !factions.any(|f| settlers.contains(&f)) {
            return None;
        }
        let at = self.acbs_template_flags;
        let flags = u16_at(rec.first(b"ACBS")?, at)?;
        let mut foreign = 0u16;
        if of_the_crater && self.template(&rec, TEMPLATE_FACTIONS).is_some_and(|from| names_fo4_actor(world, from)) {
            foreign |= 1 << TEMPLATE_FACTIONS;
        }
        if self.template(&rec, TEMPLATE_AI_DATA).is_some_and(|from| self.has_fo4_temper(world, from)) {
            foreign |= 1 << TEMPLATE_AI_DATA;
        }
        if foreign == 0 {
            return None;
        }
        for sub in &mut rec.subs {
            match &sub.sig {
                b"ACBS" => sub.data[at..at + 2].copy_from_slice(&(flags & !foreign).to_le_bytes()),
                // The own value was never in use and can be stale.
                b"AIDT" if foreign & 1 << TEMPLATE_AI_DATA != 0 => *sub.data.get_mut(self.aidt_aggression)? = AGGRESSION_AGGRESSIVE,
                _ => {}
            }
        }
        Some(rec)
    }

    /// Where an actor takes this kind of data from, if it does.
    fn template(&self, rec: &Rec, slot: usize) -> Option<u32> {
        let flags = rec.first(b"ACBS").and_then(|d| u16_at(d, self.acbs_template_flags))?;
        let own = rec.first(b"TPTA").and_then(|d| u32_at(d, slot * 4)).filter(|from| *from != 0);
        own.or_else(|| rec.first(b"TPLT").and_then(|d| u32_at(d, self.tplt))).filter(|_| flags & 1 << slot != 0)
    }

    /// Whether AI data taken from here ends at an actor of Fallout4.esm, or at an own one made from its raiders.
    fn has_fo4_temper(&self, world: &World<'_>, mut raw: u32) -> bool {
        for _ in 0..8 {
            if names_fo4_actor(world, raw) {
                return true;
            }
            let Some(rec) = world.target_record(raw) else { return false };
            let next = match rec.sig {
                LVLN => rec.first(b"LVLO").and_then(|d| u32_at(d, 4)),
                _ => self.template(&rec, TEMPLATE_AI_DATA),
            };
            let Some(next) = next else {
                return rec.subs.iter().any(|s| s.sig == *b"SNAM" && u32_at(&s.data, 0) == Some(FO4_RAIDER_FACTION));
            };
            raw = next;
        }
        false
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

/// Whether a template is an actor or list of Fallout4.esm, or an own list that begins with one.
fn names_fo4_actor(world: &World<'_>, raw: u32) -> bool {
    match world.target.masters.get((raw >> 24) as usize) {
        Some(master) => master.eq_ignore_ascii_case("Fallout4.esm"),
        None => world
            .target_record(raw)
            .filter(|r| r.sig == LVLN)
            .and_then(|r| r.first(b"LVLO").and_then(|d| u32_at(d, 4)))
            .is_some_and(|first| first != raw && names_fo4_actor(world, first)),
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
            aidt_confidence: 1,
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

    #[test]
    fn mannequins_take_script_and_keywords_from_the_armor_rack() {
        let schema = Schema::for_game("fo4").unwrap();
        let rules = Actors {
            kind: Kind::ScriptMannequins,
            acbs_flags: 0,
            acbs_template_flags: schema.layout(&NPC_, b"ACBS").offset("template_flags"),
            aidt_aggression: 0,
            aidt_confidence: 0,
            tplt: 0,
            prps_row: 1,
            prps_value: 0,
        };
        let (rack_race, posed_race, rack, own) = (0x0400_08AB_u32, 0x0881_5EE0_u32, 0x0400_08B3_u32, 0x0811_1C0B_u32);
        let sub = |sig: &[u8; 4], data: Vec<u8>| Sub { sig: *sig, data };
        let scripted = |race: u32, templates: Vec<Sub>| {
            let mut subs = vec![sub(b"ACBS", vec![0; 20])];
            subs.extend(templates);
            subs.push(sub(b"RNAM", race.to_le_bytes().to_vec()));
            let npc = Rec { sig: NPC_, form_id: own, flags: 0, version_control: 0, form_version: 131, version2: 0, subs };
            rules.script_mannequin(&[rack_race, posed_race], rack, npc)
        };
        let slot = |rec: &Rec, slot: usize| u32_at(rec.first(b"TPTA").unwrap(), slot * 4);

        let plain = scripted(posed_race, vec![]).unwrap();
        assert_eq!(plain.subs.iter().map(|s| s.sig).collect::<Vec<_>>(), [*b"ACBS", *b"TPLT", *b"TPTA", *b"RNAM"]);
        assert_eq!((slot(&plain, 1), slot(&plain, 9), slot(&plain, 12)), (Some(0), Some(rack), Some(rack)));
        assert_eq!(u16_at(plain.first(b"ACBS").unwrap(), rules.acbs_template_flags), Some(0x1200));

        let templated = scripted(rack_race, vec![sub(b"TPLT", own.to_le_bytes().to_vec()), sub(b"TPTA", own.to_le_bytes().repeat(13))]).unwrap();
        assert_eq!(templated.first(b"TPLT"), Some(&own.to_le_bytes()[..]));
        assert_eq!((slot(&templated, 1), slot(&templated, 9), slot(&templated, 12)), (Some(own), Some(rack), Some(rack)));

        assert!(scripted(0x0001_3746, vec![]).is_none(), "a person");
    }

    #[test]
    fn only_cowardly_actors_that_cannot_fight_become_unaggressive() {
        use conv_core::plugin::Sub;
        let schema = Schema::for_game("fo4").unwrap();
        let (acbs, aidt) = (schema.layout(&NPC_, b"ACBS"), schema.layout(&NPC_, b"AIDT"));
        let rules = Actors {
            kind: Kind::CalmPrey,
            acbs_flags: acbs.offset("flags"),
            acbs_template_flags: 0,
            aidt_aggression: aidt.offset("aggression"),
            aidt_confidence: aidt.offset("confidence"),
            tplt: 0,
            prps_row: 1,
            prps_value: 0,
        };
        let calmed = |flags: u32, aggression: u8, confidence: u8| {
            let mut data = vec![0; 24];
            data[rules.aidt_aggression] = aggression;
            data[rules.aidt_confidence] = confidence;
            let mut config = vec![0; 24];
            config[rules.acbs_flags..rules.acbs_flags + 4].copy_from_slice(&flags.to_le_bytes());
            let subs = vec![Sub { sig: *b"ACBS", data: config }, Sub { sig: *b"AIDT", data }];
            let npc = Rec { sig: NPC_, form_id: 0x011C_9FA5, flags: 0, version_control: 0, form_version: 131, version2: 0, subs };
            rules.calm_prey(npc).map(|rec| rec.first(b"AIDT").unwrap()[rules.aidt_aggression])
        };
        assert_eq!(calmed(ACBS_DISABLE_COMBAT, 1, 0), Some(0), "opossum");
        assert_eq!(calmed(ACBS_DISABLE_COMBAT, 1, 4), None, "a crowd member that stands its ground");
        assert_eq!(calmed(0, 1, 0), None, "a coward that can fight");
        assert_eq!(calmed(ACBS_DISABLE_COMBAT, 0, 0), None, "already calm");
    }

    #[test]
    fn crater_raiders_take_faction_and_temper_from_no_fallout_4_raider() {
        use conv_core::plugin::{Plugin, Sub};
        let schema = Schema::for_game("fo4").unwrap();
        let rules = Actors {
            kind: Kind::CraterRaiders,
            acbs_flags: 0,
            acbs_template_flags: schema.layout(&NPC_, b"ACBS").offset("template_flags"),
            aidt_aggression: 0,
            aidt_confidence: 1,
            tplt: 0,
            prps_row: 1,
            prps_value: 0,
        };
        let sub = |sig: &[u8; 4], data: Vec<u8>| Sub { sig: *sig, data };
        let rec = |sig, form_id, subs| Rec { sig, form_id, flags: 0, version_control: 0, form_version: 131, version2: 0, subs };
        let (crater, fo4_list, own_list) = (0x013F_E94A_u32, 0x0002_2E48_u32, 0x0156_41D8_u32);
        let entry = |of: u32| sub(b"LVLO", [&[1, 0, 0, 0][..], &of.to_le_bytes(), &[1, 0, 0, 0]].concat());
        let (settlers, made_dog, dog_list) = (0x013F_C008_u32, 0x01FF_A179_u32, 0x0151_968B_u32);
        let raider = |faction: u32| vec![sub(b"ACBS", vec![0; 20]), sub(b"SNAM", [&faction.to_le_bytes()[..], &[0]].concat())];
        let own_dog = 0x010B_2BF2_u32;
        let records = [
            rec(LVLN, own_list, vec![entry(fo4_list)]),
            rec(LVLN, dog_list, vec![entry(made_dog)]),
            rec(NPC_, made_dog, raider(FO4_RAIDER_FACTION)),
            rec(NPC_, own_dog, raider(settlers)),
        ];
        let world = World::new(Plugin::from_records("Out.esm", &["Fallout4.esm"], &records).unwrap(), Vec::new(), None);
        let flags = |faction: u32, template: u32, slots: Option<[u32; 13]>| {
            let mut acbs = vec![0; 20];
            acbs[rules.acbs_template_flags..rules.acbs_template_flags + 2].copy_from_slice(&0x1FFF_u16.to_le_bytes());
            let mut subs = vec![sub(b"AIDT", vec![0; 20]), sub(b"ACBS", acbs), sub(b"SNAM", [&faction.to_le_bytes()[..], &[0]].concat()), sub(b"TPLT", template.to_le_bytes().to_vec())];
            subs.extend(slots.map(|s| sub(b"TPTA", s.iter().flat_map(|v| v.to_le_bytes()).collect())));
            let changed = rules.keep_own_faction(&world, crater, &[settlers], rec(NPC_, 0x0156_47AD, subs));
            changed.map(|r| u16_at(r.first(b"ACBS").unwrap(), rules.acbs_template_flags).unwrap())
        };
        assert_eq!(flags(crater, fo4_list, None), Some(0x1FEB));
        assert_eq!(flags(crater, own_list, None), Some(0x1FEB), "through an own list");
        let mut own_ai = [0; 13];
        own_ai[TEMPLATE_AI_DATA] = 0x013F_0000;
        assert_eq!(flags(crater, fo4_list, Some(own_ai)), Some(0x1FFB), "AI data from an own actor stays");
        assert_eq!(flags(crater, 0x013F_0000, None), None);
        assert_eq!(flags(0x0001_CBED, fo4_list, None), None, "another faction");
        assert_eq!(flags(settlers, dog_list, None), Some(0x1FEF), "a guard dog takes no temper from a raider's dog");
        assert_eq!(flags(settlers, own_dog, None), None, "a peaceful template");
    }
}

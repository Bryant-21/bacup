//! FO76 recipes no player can ever learn.
//!
//! FO76 keeps cut recipes in the plugin and hides them through per-player server knowledge; FO4 shows every
//! recipe whose conditions pass. A recipe with no components, or one that creates a `CUT_`/`zzz` item, loses
//! its workbench keyword (`BNAM`) unless something still gates it: a condition (including the plan gate
//! `restore_fo76_plan_learning` adds, so this runs after it) or FO76 `LRNM` LearnedFromPlan. Component-free
//! OMOD recipes and Atom Shop / Scoreboard rewards are free in FO76 too and stay.

use conv_core::error::ConversionError;
use rustc_hash::FxHashSet;

use conv_core::engine::{RunContext, Report, RuleFactory, RuleSet};
use conv_core::plugin::Rec;
use conv_core::world::World;

use super::{eid_of, form_key_at};

pub const RULE: RuleFactory = RuleFactory { name: NAME, build };
const NAME: &str = "strip_unteachable_fo76_recipes";

const LEARNED_FROM_PLAN: u8 = 4;

fn build(ctx: &RunContext<'_>) -> Result<Option<Box<dyn RuleSet>>, ConversionError> {
    Ok((ctx.source_game == "fo76" && ctx.target_game == "fo4").then(|| Box::new(Unteachable) as Box<dyn RuleSet>))
}

struct Unteachable;

impl RuleSet for Unteachable {
    fn run(&self, world: &mut World<'_>) -> Report {
        let mut report = Report::default();
        let Some(source) = world.source.as_ref() else { return report };
        let mut plan_recipes = FxHashSet::default();
        let mut plan_locals = FxHashSet::default();
        for &id in source.form_ids(b"COBJ") {
            if source.read(id).is_some_and(|rec| rec.first(b"LRNM").and_then(|d| d.first()) == Some(&LEARNED_FROM_PLAN)) {
                let fk = world.source_key(id);
                plan_locals.insert(fk.local);
                plan_recipes.extend(world.map_source(fk));
            }
        }

        let mut changed = Vec::new();
        for id in world.target_form_ids(b"COBJ") {
            let Some(mut rec) = world.target_record(id) else { continue };
            let fk = world.target_key(id);
            let expanded_from_plan = eid_of(&rec).and_then(super::plans::expanded_parent).is_some_and(|p| plan_locals.contains(&p));
            if plan_recipes.contains(&fk) || expanded_from_plan || !is_unteachable(world, &rec) {
                continue;
            }
            rec.subs.retain(|s| s.sig != *b"BNAM");
            report.warn(NAME, format!("{NAME}:{:06X}:{}", fk.local, String::from_utf8_lossy(eid_of(&rec).unwrap_or_default())));
            changed.push(rec);
        }
        report.changed(NAME, changed.len());
        world.commit(changed);
        report
    }
}

fn is_unteachable(world: &World, rec: &Rec) -> bool {
    if rec.first(b"BNAM").is_none() || rec.first(b"CTDA").is_some() {
        return false;
    }
    let created = form_key_at(world, rec, b"CNAM").and_then(|fk| world.record(fk));
    if created.as_ref().and_then(eid_of).is_some_and(is_cut_editor_id) {
        return true;
    }
    // Free by design in FO76: mod removal / wallpaper OMODs and Atom Shop or Scoreboard rewards.
    let free_by_design = created.as_ref().is_some_and(|item| item.sig == *b"OMOD") || eid_of(rec).is_some_and(is_store_reward);
    rec.first(b"FVPA").is_none_or(<[u8]>::is_empty) && !free_by_design
}

fn is_store_reward(eid: &[u8]) -> bool {
    let upper = eid.to_ascii_uppercase();
    [b"ATX".as_slice(), b"SCORE"].iter().any(|tag| upper.windows(tag.len()).any(|w| w == *tag))
}

pub(super) fn is_cut_editor_id(eid: &[u8]) -> bool {
    let lower = eid.to_ascii_lowercase();
    lower.starts_with(b"cut_") || lower.starts_with(b"zzz")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cut_editor_ids() {
        assert!(is_cut_editor_id(b"CUT_P01E_HeartNougatCandyTarberry"));
        assert!(is_cut_editor_id(b"zzzBurn_Food_SlipperCactusMeat_1"));
        assert!(!is_cut_editor_id(b"Food_SlipperCactusMeat"));
        assert!(!is_cut_editor_id(b"co_cut_thing"));
    }
}

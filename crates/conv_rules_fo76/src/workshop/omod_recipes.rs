//! FO76 OMOD recipes shipped without their created object.
//!
//! FO76 fills some recipes' `CNAM` server-side (backpack flair, T-65 headlamps, a few base parts), so the
//! plugin's copy builds nothing and FO4's workbench never lists the mod. A recipe `[<prefix>_]co_<omod
//! EditorID>` without a `CNAM` gets that OMOD back. Cut recipes (`zzz`/`CUT_`/`DEL_`) and legendary-star
//! recipes stay empty: wiring the latter would make legendary stars buildable at a bench.

use conv_core::error::ConversionError;
use rustc_hash::FxHashMap;

use conv_core::engine::{RunContext, Report, RuleFactory, RuleSet};
use conv_core::world::World;

use super::{eid_of, form_key_at, SchemaOrder};

pub const RULE: RuleFactory = RuleFactory { name: NAME, build };
const NAME: &str = "restore_fo76_omod_recipe_targets";

fn build(ctx: &RunContext<'_>) -> Result<Option<Box<dyn RuleSet>>, ConversionError> {
    if ctx.source_game != "fo76" || ctx.target_game != "fo4" {
        return Ok(None);
    }
    Ok(Some(Box::new(OmodRecipes { order: SchemaOrder::new(ctx.target_game)? })))
}

struct OmodRecipes {
    order: SchemaOrder,
}

impl RuleSet for OmodRecipes {
    fn run(&self, world: &mut World<'_>) -> Report {
        let mut report = Report::default();
        let omods: FxHashMap<Vec<u8>, u32> = world
            .target_form_ids(b"OMOD")
            .into_iter()
            .filter_map(|id| Some((eid_of(&world.target_record(id)?)?.to_ascii_lowercase(), id)))
            .collect();
        let mut changed = Vec::new();
        for id in world.target_form_ids(b"COBJ") {
            let Some(mut rec) = world.target_record(id) else { continue };
            if form_key_at(world, &rec, b"CNAM").is_some() {
                continue;
            }
            let Some(&omod) = eid_of(&rec).and_then(created_omod_eid).and_then(|eid| omods.get(&eid)) else { continue };
            let data = omod.to_le_bytes().to_vec();
            match rec.subs.iter_mut().find(|s| s.sig == *b"CNAM") {
                Some(sub) => sub.data = data,
                None => self.order.insert(&mut rec, *b"CNAM", data),
            }
            changed.push(rec);
        }
        report.changed(NAME, changed.len());
        world.commit(changed);
        report
    }
}

fn created_omod_eid(recipe: &[u8]) -> Option<Vec<u8>> {
    let lower = recipe.to_ascii_lowercase();
    if [b"zzz".as_slice(), b"cut_", b"del_", b"deprecated"].iter().any(|p| lower.starts_with(p)) || lower.windows(9).any(|w| w == b"legendary") {
        return None;
    }
    let at = lower.windows(3).enumerate().find(|&(i, w)| w == b"co_" && (i == 0 || lower[i - 1] == b'_'))?.0;
    Some(lower[at + 3..].to_vec()).filter(|name| !name.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_empty_recipe_gets_its_omod_once() {
        use crate::npc_creature::test_plugin::{plugin, rec, sub};
        let target = plugin("Out.esm", &[], &[
            rec(b"COBJ", 0x800, vec![sub(b"EDID", *b"co_mod_Flair_Skull\0"), sub(b"INTV", [1, 0, 0, 0])]),
            rec(b"COBJ", 0x801, vec![sub(b"EDID", *b"co_mod_Flair_Bear\0"), sub(b"CNAM", 0x803u32.to_le_bytes())]),
            rec(b"OMOD", 0x802, vec![sub(b"EDID", *b"mod_Flair_Skull\0")]),
            rec(b"OMOD", 0x803, vec![sub(b"EDID", *b"mod_Flair_Bear\0")]),
        ]);
        let mut world = World::new(target, vec![], None);
        let rules = build(&RunContext { source_game: "fo76", target_game: "fo4", ..Default::default() }).unwrap().unwrap();
        assert_eq!(rules.run(&mut world).total_changed(), 1);

        let recipe = world.target_record(0x800).unwrap();
        assert_eq!(recipe.first(b"CNAM"), Some(0x802u32.to_le_bytes().as_slice()));
        assert!(recipe.subs.iter().position(|s| s.sig == *b"CNAM") < recipe.subs.iter().position(|s| s.sig == *b"INTV"));
        assert_eq!(world.target_record(0x801).unwrap().first(b"CNAM"), Some(0x803u32.to_le_bytes().as_slice()));
        assert_eq!(rules.run(&mut world).total_changed(), 0);
    }
}

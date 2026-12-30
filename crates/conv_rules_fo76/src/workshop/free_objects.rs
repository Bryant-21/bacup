//! FO76 workshop objects that cost nothing, such as the ones allies and pets come with.
//!
//! FO4 works out how many of an object the player can build from its materials and reads a recipe without any
//! as "none", so a free object could never be placed. Each gets one steel. Component-free OMOD recipes are not
//! built this way and stay free.

use conv_core::error::ConversionError;

use conv_core::engine::{RunContext, Report, RuleFactory, RuleSet};
use conv_core::world::World;

use super::{FALLOUT4, FO4_WORKSHOP_WORKBENCHES, SchemaOrder, fo4_key, form_key_at};

pub const RULE: RuleFactory = RuleFactory { name: NAME, build };
const NAME: &str = "price_free_fo76_workshop_objects";

const STEEL_COMPONENT: u32 = 0x01FABD;

fn build(ctx: &RunContext<'_>) -> Result<Option<Box<dyn RuleSet>>, ConversionError> {
    if ctx.source_game != "fo76" || ctx.target_game != "fo4" {
        return Ok(None);
    }
    Ok(Some(Box::new(FreeObjects { order: SchemaOrder::new(ctx.target_game)? })))
}

struct FreeObjects {
    order: SchemaOrder,
}

impl RuleSet for FreeObjects {
    fn run(&self, world: &mut World<'_>) -> Report {
        let mut report = Report::default();
        let (Some(fallout4), Some(steel)) =
            (world.plugin_id(FALLOUT4), fo4_key(world, STEEL_COMPONENT).and_then(|fk| world.target_raw(fk)))
        else {
            return report;
        };
        let mut changed = Vec::new();
        for id in world.target_form_ids(b"COBJ") {
            let Some(mut rec) = world.target_record(id) else { continue };
            let at_workshop = form_key_at(world, &rec, b"BNAM")
                .is_some_and(|bench| bench.plugin == fallout4 && FO4_WORKSHOP_WORKBENCHES.contains(&bench.local));
            let priced = rec.first(b"FVPA").is_some_and(|rows| !rows.is_empty());
            let created = form_key_at(world, &rec, b"CNAM").and_then(|fk| world.record(fk));
            if !at_workshop || priced || created.is_none_or(|item| item.sig == *b"OMOD") {
                continue;
            }
            rec.subs.retain(|s| s.sig != *b"FVPA");
            self.order.insert(&mut rec, *b"FVPA", [steel, 1].into_iter().flat_map(u32::to_le_bytes).collect());
            changed.push(rec);
        }
        report.changed(NAME, changed.len());
        world.commit(changed);
        report
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::npc_creature::test_plugin::{plugin, rec, sub};
    use std::sync::Arc;

    #[test]
    fn only_free_objects_at_a_workshop_bench_get_a_price() {
        let recipe = |id: u32, bench: u32, created: u32, rows: &[u8]| {
            rec(b"COBJ", id, vec![sub(b"BNAM", bench.to_le_bytes()), sub(b"FVPA", rows.to_vec()), sub(b"CNAM", created.to_le_bytes())])
        };
        let (object, wallpaper, paid) = (0x0100_0900, 0x0100_0901, [9u8, 0, 0, 0, 5, 0, 0, 0]);
        let fo4 = plugin("Fallout4.esm", &[], &[rec(b"KYWD", 0x246F85, vec![]), rec(b"KYWD", 0x800, vec![]), rec(b"CMPO", STEEL_COMPONENT, vec![])]);
        let target = plugin("Out.esm", &["Fallout4.esm"], &[
            recipe(0x0100_0800, 0x246F85, object, &[]),
            recipe(0x0100_0801, 0x246F85, object, &paid),
            recipe(0x0100_0802, 0x246F85, wallpaper, &[]),
            recipe(0x0100_0803, 0x800, object, &[]),
            rec(b"FURN", object, vec![]),
            rec(b"OMOD", wallpaper, vec![]),
        ]);
        let mut world = World::new(target, vec![Arc::new(fo4)], None);
        let rules = build(&RunContext { source_game: "fo76", target_game: "fo4", ..Default::default() }).unwrap().unwrap();
        assert_eq!(rules.run(&mut world).total_changed(), 1);

        let rows = |world: &World, id: u32| world.target_record(id).unwrap().first(b"FVPA").unwrap().to_vec();
        assert_eq!(rows(&world, 0x0100_0800), [0xBD, 0xFA, 0x01, 0, 1, 0, 0, 0]);
        assert_eq!(rows(&world, 0x0100_0801), paid);
        assert!(rows(&world, 0x0100_0802).is_empty() && rows(&world, 0x0100_0803).is_empty());
        assert_eq!(rules.run(&mut world).total_changed(), 0);
    }
}

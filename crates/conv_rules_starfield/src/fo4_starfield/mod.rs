//! FO4->Starfield translator rules as the driver's `admit`, `pre` and `post` slots; the pair map is
//! `fo4_to_starfield.yaml`.
//!
//! - `pre`: the struct relayouts the map cannot express (`LIGH.DATA`->`DAT2`, `SCOL.ONAM`, `WATR.DNAM`,
//!   `LGTM.DATA`/`DALC`) and the unit rescales (`SCOL.DATA` placements, `OBND`), before the map so it
//!   carries Starfield-shaped payloads; `SCOL.ONAM` keeps its part reference as a site for the mapper.
//!   Last, raw `CTDA` rows get Starfield function ids and FormID sites (`conditions::raise_conditions`).
//! - `post`: `WRLD.CNAM` / `REGN.RDWT` pointed at vanilla Starfield weather (after the mapper).
//!
//! No baseline dump covers this direction; unit tests cover its rules.

pub mod actor;
mod armor_mods;
pub mod behaviour;
pub mod conditions;
pub mod crafting;
pub mod creature;
pub mod decals;
mod effects;
pub mod grass;
pub mod location;
pub mod magic;
pub mod material_swap;
pub mod npc;
pub mod objects;
pub mod power_armor;
pub mod quests;
mod relayout;
pub mod scripts;
pub mod vmad;
pub mod voices;
pub mod omod;
pub mod weapon;
mod weather;
pub mod world;

use conv_translate::driver::{Cand, Hooks, Step};
use conv_translate::world::{Outcome, World};

/// The `pre` steps, in call order.
pub const PRE_ORDER: &[&str] = &[
    "relayout_ligh_data_to_dat2",
    "relayout_scol_onam",
    "rescale_scol_placements",
    "rescale_object_bounds",
    "relayout_watr_dnam",
    "relayout_lgtm_data",
    "relayout_lgtm_dalc",
    "relayout_cell_xcll",
    "destruction_stages",
    "effects::effect_data",
    "grass::grass_data",
    "weather::region_weather",
    "world::worldspace",
    "world::map_marker",
    "world::placed_light",
    "decals::material_users",
    "decals::placed",
    "objects::lock_data",
    "material_swap::to_layered_swap",
    "material_swap::model_swap_list",
    "location::encounter_zones",
    "behaviour::steps package",
    "behaviour::steps faction",
    "relayout::class_values",
    "magic::payloads",
    "weapon::naming_target",
    "conditions::raise_conditions",
    "quests::quest_records",
];

fn step(f: fn(&mut Cand)) -> Step {
    Box::new(move |_: &World, c: &mut Cand| {
        f(c);
        Outcome::KEEP
    })
}

pub fn hooks(world: &World) -> Hooks {
    let pre = [
        relayout::relayout_ligh_data_to_dat2,
        relayout::relayout_scol_onam,
        relayout::rescale_scol_placements,
        relayout::rescale_object_bounds,
        relayout::relayout_watr_dnam,
        relayout::relayout_lgtm_data,
        relayout::relayout_lgtm_dalc,
        relayout::relayout_cell_xcll,
        relayout::destruction_stages,
    ];
    let mut pre: Vec<Step> = pre.into_iter().map(step).collect();
    for f in [effects::effect_data, grass::grass_data, weather::region_weather, world::worldspace, world::map_marker, world::placed_light, decals::material_users, decals::placed] {
        pre.push(Box::new(f));
    }
    pre.push(Box::new(objects::lock_data));
    pre.push(Box::new(material_swap::to_layered_swap));
    pre.push(Box::new(material_swap::model_swap_list));
    pre.push(Box::new(location::encounter_zones));
    pre.extend(behaviour::steps(world));
    pre.push(Box::new(relayout::class_values));
    pre.push(Box::new(magic::payloads));
    pre.push(Box::new(weapon::naming_target));
    // In `pre`, not `post`: the mapper resolves FormID sites between the two.
    pre.push(Box::new(conditions::raise_conditions));
    pre.push(Box::new(quests::quest_records(quests::type_keywords(world), quests::holotape_scenes(world))));
    let mut hooks = Hooks { pre, post: vec![Box::new(weather::climates), Box::new(world::default_lod_water), Box::new(grass::world_biome), Box::new(decals::link_material_forms)], ..Hooks::default() };
    hooks.admit.push(Box::new(vmad::take_scripts));
    hooks.admit.push(Box::new(objects::take_native_terminal));
    for (admit, rebuild) in [creature::hooks(world), weapon::hooks(world)].into_iter().flatten() {
        hooks.admit.push(admit);
        hooks.post.push(rebuild);
    }
    // `objects` last: it leaves the item lists `npc` admitted to `npc`.
    for (admit, rebuild) in [npc::hooks(world), crafting::hooks(world), actor::hooks(world), objects::hooks(world)].into_iter().flatten() {
        hooks.admit.push(admit);
        hooks.post.push(rebuild);
    }
    hooks.post.push(Box::new(behaviour::actor));
    hooks.post.push(Box::new(magic::carriers));
    hooks.post.push(Box::new(magic::arrange));
    hooks.post.push(Box::new(quests::line_voices));
    hooks.post.push(Box::new(quests::story_nodes(quests::last_children(world))));
    hooks.post.push(Box::new(objects::activator_terminal));
    hooks.post.push(step(relayout::vanilla_constants));
    hooks.post.push(Box::new(vmad::put_scripts));
    hooks.post.push(Box::new(creature::refresh_rebuilt));
    hooks
}

#[cfg(test)]
pub(crate) mod tests {
    use std::sync::Arc;

    use conv_core::plugin::Plugin;
    use conv_rules_fo76::translate::fields::Entry;
    use conv_translate::world::{RunConfig, World};

    use super::*;
    use crate::translate::records::tests::cand;

    /// An FO4→Starfield world over an empty FO4 plugin, with `Starfield.esm` as the target master.
    pub fn world() -> World {
        over(Plugin::from_records("Mod.esp", &["Fallout4.esm"], &[]).unwrap())
    }

    /// The same over `Fallout4.esm` with these records.
    pub fn world_of(records: &[conv_core::plugin::Rec]) -> World {
        over(Plugin::from_records("Fallout4.esm", &[], records).unwrap())
    }

    pub fn over(source: Plugin) -> World {
        let starfield = Plugin::from_records("Starfield.esm", &[], &[]).unwrap();
        let config = RunConfig { source_game: "fo4".into(), target_game: "starfield".into(), output_plugin: "Mod.esp".into(), target_localized: true };
        World::new(config, Arc::new(source), false, Default::default(), Vec::new(), vec![Arc::new(starfield)]).unwrap()
    }

    #[test]
    fn every_pre_hook_is_in_the_order_list() {
        assert_eq!(hooks(&world()).pre.len(), PRE_ORDER.len());
    }

    /// Each relayout reaches the output only while the map stops dropping its subrecord, so `pre` ->
    /// `fo4_to_starfield.yaml` -> `post` runs end to end.
    #[test]
    fn relayouts_survive_the_pair_map() {
        let w = world();
        let h = hooks(&w);
        let map = conv_translate::maps::PairMap::for_pair("fo4", "starfield").unwrap();
        assert!(map.skip.contains(b"WTHR"), "a climate names vanilla weathers");
        assert!(map.skip.contains(b"GMST"), "FO4 game settings never reach Starfield");
        let run = |c: &mut Cand| {
            for s in &h.pre {
                let outcome = s(&w, c);
                c.apply(outcome);
            }
            let outcome = map.apply(&w, c);
            c.apply(outcome);
            for s in &h.post {
                let outcome = s(&w, c);
                c.apply(outcome);
            }
        };
        let lens = |c: &Cand| c.rec.subs.iter().map(|s| (s.sig, s.data.len())).collect::<Vec<_>>();
        let mut c = cand(b"LIGH", vec![Entry::bytes(b"DATA", &[0; 64])]);
        run(&mut c);
        assert_eq!(lens(&c)[..2], [(*b"DAT2", 76), (*b"FLLD", 4)]);
        let mut c = cand(b"WATR", vec![Entry::bytes(b"DNAM", &[0; 201])]);
        run(&mut c);
        assert_eq!(lens(&c), vec![(*b"DNAM", 152)]);
        let mut c = cand(b"LGTM", vec![Entry::bytes(b"DATA", &[0; 136]), Entry::bytes(b"DALC", &[0; 32])]);
        run(&mut c);
        assert_eq!(lens(&c), vec![(*b"DATA", 108), (*b"DALC", 24)]);
        let mut c = cand(b"STAT", vec![Entry::bytes(b"OBND", &[0; 12])]);
        run(&mut c);
        assert_eq!(lens(&c), vec![(*b"OBND", 24), (*b"ODTY", 4), (*b"FLLD", 4), (*b"DNAM", 8)], "OBND survives the map as 6 x f32");
        let part = conv_translate::site::FormKey { plugin: w.names.get("Fallout4.esm").unwrap(), local: 0x0247C1 };
        let mut c = cand(b"SCOL", vec![Entry::fk(b"ONAM", part), Entry::bytes(b"DATA", &[0; 28])]);
        run(&mut c);
        assert_eq!(lens(&c), vec![(*b"ONAM", 8), (*b"DATA", 28), (*b"FLLD", 4)], "SCOL parts and placements survive");
    }
}

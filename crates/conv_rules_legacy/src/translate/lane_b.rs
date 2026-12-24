//! Lane B's steps: the generic legacy PACK lowering (`pre`), the admit-time creature idle lowering and quest-slice MGEF
//! selection, and the pass-A serial normaliser.

use std::sync::{Arc, OnceLock};

use super::{fallible, h, idles, packages, serial};
use super::{Family, LaneSteps};
use conv_translate::world::World;

pub fn steps(world: &World, family: Family) -> LaneSteps {
    let state = Arc::new(serial::State::default());
    let placed = Arc::new(OnceLock::new());
    let lists = Arc::new(super::idle_lists::IdleLists::of_run(world, &super::lane_c::run_of(world), family));
    let pack_lists = lists.clone();
    LaneSteps {
        admit: vec![("lower_admitted_creature_idle", h(move |w, c| idles::lower_admitted_idle(w, c, family, &lists)))],
        pre: vec![("lower_generic_legacy_package", fallible(move |w, c| packages::lower_generic_legacy_package(w, c, family, placed.get_or_init(|| packages::placed_runners(w)), &pack_lists.packages)))],
        on_allocate: vec![("normalize_legacy_serial_record_once", Box::new(move |w, m, c| serial::step(w, m, c, family, &state)))],
        ..LaneSteps::default()
    }
}

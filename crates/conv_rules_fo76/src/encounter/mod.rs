//! FO76 encounter waves and random encounters as FO4 quest bindings.

use conv_core::error::ConversionError;
mod local_waves;
mod location_chances;
mod random_encounters;
pub(crate) mod vmad;
mod wave_catalog;

use conv_core::engine::{Report as RunReport, RuleFactory, RuleReport as Report, RuleSet, RunContext};
use conv_core::plugin::Rec;
use conv_core::world::{FormKey, World};

fn new_report(rule: &'static str) -> Report {
    Report { rule, ..Report::default() }
}

struct Rules(fn(&mut World<'_>) -> Report);

impl RuleSet for Rules {
    fn run(&self, world: &mut World<'_>) -> RunReport {
        RunReport { rules: vec![(self.0)(world)] }
    }
}

fn build_for(applies: bool, rule: fn(&mut World<'_>) -> Report) -> Result<Option<Box<dyn RuleSet>>, ConversionError> {
    Ok(applies.then(|| Box::new(Rules(rule)) as Box<dyn RuleSet>))
}

fn fo76_to_fo4(run: &RunContext<'_>) -> bool {
    run.source_game == "fo76" && run.target_game == "fo4"
}

pub const LOCAL_WAVES: RuleFactory = RuleFactory {
    name: "materialize_fo76_local_encounter_waves",
    build: |run| build_for(run.source_game == "fo76", local_waves::run),
};
pub const WAVE_CATALOG: RuleFactory =
    RuleFactory { name: "attach_fo76_encounter_wave_catalog", build: |run| build_for(fo76_to_fo4(run), wave_catalog::run) };
pub const RANDOM_ENCOUNTERS: RuleFactory =
    RuleFactory { name: "separate_fo76_random_encounters", build: |run| build_for(fo76_to_fo4(run), random_encounters::run) };

pub const LOCATION_CHANCES: RuleFactory =
    RuleFactory { name: "gate_fo76_encounters_on_location_chances", build: |run| build_for(fo76_to_fo4(run), location_chances::run) };

pub const FACTORIES: &[RuleFactory] = &[LOCAL_WAVES, WAVE_CATALOG, RANDOM_ENCOUNTERS, LOCATION_CHANCES];

fn editor_id(rec: &Rec) -> Option<&[u8]> {
    let data = rec.first(b"EDID")?;
    Some(data.split(|b| *b == 0).next().unwrap_or(data))
}

/// The target form a source form translated to, when that form exists: a record in the target, or any form of
/// one of its masters.
fn emitted_target_form(world: &World, source: FormKey) -> Option<FormKey> {
    let target = world.map_source(source)?;
    let plugin = world.name(target);
    if plugin.eq_ignore_ascii_case(&world.target.name) {
        let raw = (world.target.own_index() << 24) | target.local;
        return world.target.contains(raw).then_some(target);
    }
    world.target.masters.iter().any(|master| master.eq_ignore_ascii_case(plugin)).then_some(target)
}

fn target_quests(world: &World) -> rustc_hash::FxHashSet<FormKey> {
    world.target_form_ids(b"QUST").iter().map(|raw| world.target_key(*raw)).collect()
}

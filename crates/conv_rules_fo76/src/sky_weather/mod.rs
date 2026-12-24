//! Sky, weather and water rules.

use conv_core::error::ConversionError;
mod water;
mod weather;

use conv_core::engine::{Report, RuleFactory, RuleSet, RunContext, per_record};
use conv_core::plugin::{Rec, Sub};
use conv_core::world::World;

use crate::Sig;

pub const NORMALIZE_FO76_WEATHER: RuleFactory = RuleFactory { name: "normalize_fo76_weather", build: build_weather };
pub const FIX_WATER_SPELL_REFS: RuleFactory = RuleFactory { name: "fix_water_spell_refs", build: build_water };

pub const FACTORIES: &[RuleFactory] = &[NORMALIZE_FO76_WEATHER, FIX_WATER_SPELL_REFS];

fn pairs(rec: &Rec) -> Vec<(Sig, Vec<u8>)> {
    rec.subs.iter().map(|s| (s.sig, s.data.clone())).collect()
}

fn subs(pairs: Vec<(Sig, Vec<u8>)>) -> Vec<Sub> {
    pairs.into_iter().map(|(sig, data)| Sub { sig, data }).collect()
}

fn build_weather(run: &RunContext<'_>) -> Result<Option<Box<dyn RuleSet>>, ConversionError> {
    Ok(run.is_pair("fo76", "fo4").then(|| Box::new(Weather) as Box<dyn RuleSet>))
}

struct Weather;

impl RuleSet for Weather {
    fn run(&self, world: &mut World<'_>) -> Report {
        let changed = per_record(world, &[*b"WTHR"], |_, rec| {
            let mut subrecords = pairs(&rec);
            weather::normalize_fo76_weather(&mut subrecords).then(|| Rec { subs: subs(subrecords), ..rec })
        });
        let mut report = Report::default();
        report.changed(NORMALIZE_FO76_WEATHER.name, changed);
        report
    }
}

fn build_water(run: &RunContext<'_>) -> Result<Option<Box<dyn RuleSet>>, ConversionError> {
    Ok(run.target_game.eq_ignore_ascii_case("fo4").then(|| Box::new(Water) as Box<dyn RuleSet>))
}

struct Water;

impl RuleSet for Water {
    fn needs_mapper(&self) -> bool { false }

    fn run(&self, world: &mut World<'_>) -> Report {
        let name = FIX_WATER_SPELL_REFS.name;
        let mut report = Report::default();
        let masters = world.target.masters.clone();
        let mut edits = Vec::new();
        let mut stripped = 0;
        for id in world.target_form_ids(b"WATR") {
            let Some(rec) = world.target_record(id) else { continue };
            let mut subrecords = pairs(&rec);
            let mut signature_of = |raw: u32| world.record(world.target_key(raw)).map(|r| r.sig);
            match water::repair_water_spell_refs(&mut subrecords, &masters, &mut signature_of) {
                Ok(0) => {}
                Ok(changed) => {
                    stripped += changed as usize;
                    edits.push(Rec { subs: subs(subrecords), ..rec });
                }
                Err(error) => {
                    report.fail(name, error.to_string());
                    return report;
                }
            }
        }
        report.changed(name, edits.len());
        report.deleted(name, stripped);
        world.commit(edits);
        report
    }
}

//! `disable_starter_quest_autostart`: a converted game's tutorial and opening quests never auto-start.
//!
//! FO4 starts a `StartGameEnabled` quest on a new game and also when its plugin is added to an existing save, so a
//! converted opening would run on a loaded save. Only the game's new-game alternate start
//! (`FusionFramework:SourceGameStartQuest`; Tales for FO76, whose `76CharGenMasterQuest` keeps its flag) starts or
//! finishes these quests. Generic dialogue, radio and achievement quests are not listed and keep auto-running.
//!
//! The source games save the global the opening's start-up stage picks its intro entry by as a constant, and Papyrus
//! cannot set a constant global, so `RunOpeningOnce` could not set it to -1 and the intro ran (Skyrim's MQ101 emptied
//! the player's inventory and moved them to the Helgen cart). Those globals lose their constant flag.
//!
//! FO76 globals that our scripts set lose it too: the forest event selector (seven forest events never started) and
//! the countdowns of W05_MQR_203P's shooting rounds (the shown time never moved).

use crate::engine::{Report, RuleFactory, RuleSet, RunContext};
use crate::error::ConversionError;
use crate::plugin::Rec;
use crate::world::World;

pub const DISABLE_STARTER_AUTOSTART: RuleFactory = RuleFactory { name: "disable_starter_quest_autostart", build };

const START_GAME_ENABLED: u8 = 0x01;
/// What FO4 actually starts a quest by at game start (`StartUpStartUpQuestsFunctor`).
const STARTS_ENABLED: u8 = 0x10;
const CONSTANT_GLOBAL: u32 = 0x40;

const SKYRIM_QUICKSTART_GLOBALS: &[&str] = &["MQQuickstart"];

const FO76_SCRIPT_SET_GLOBALS: &[&str] = &[
    "ForestEventDebugGlobal",
    "W05_MQR_203P_Round01ObjectiveTimer",
    "W05_MQR_203P_Round02ObjectiveTimer",
    "W05_MQR_203P_Round03ObjectiveTimer",
    "W05_MQR_203P_Round03CheatObjectiveTimer",
];

fn script_set_globals_of(source_game: &str) -> &'static [&'static str] {
    match source_game.to_ascii_lowercase().as_str() {
        "skyrimse" => SKYRIM_QUICKSTART_GLOBALS,
        "fo76" => FO76_SCRIPT_SET_GLOBALS,
        _ => &[],
    }
}

/// FNV and FO3 convert to separate plugins, each with its own `CGTutorial`.
const LEGACY_STARTERS: &[&str] = &["VCG01", "VCG01Test", "CGTutorial"];
const SKYRIM_STARTERS: &[&str] = &["TutorialAlchemy", "TutorialBlacksmithing", "TutorialEnchanting"];
const OBLIVION_STARTERS: &[&str] = &["Tutorials"];
const STARFIELD_STARTERS: &[&str] = &["SQ_ENV_Tutorial", "OutpostTutorial"];

fn starters_of(source_game: &str) -> &'static [&'static str] {
    match source_game.to_ascii_lowercase().as_str() {
        "fnv" | "fo3" => LEGACY_STARTERS,
        "skyrimse" => SKYRIM_STARTERS,
        "oblivion" => OBLIVION_STARTERS,
        "starfield" => STARFIELD_STARTERS,
        _ => &[],
    }
}

fn build(run: &RunContext<'_>) -> Result<Option<Box<dyn RuleSet>>, ConversionError> {
    let starters = starters_of(run.source_game);
    let rules = Rules { quests: starters, globals: script_set_globals_of(run.source_game) };
    Ok((run.target_game == "fo4" && !(starters.is_empty() && rules.globals.is_empty())).then(|| Box::new(rules) as Box<dyn RuleSet>))
}

struct Rules {
    quests: &'static [&'static str],
    globals: &'static [&'static str],
}

fn named(rec: &Rec, names: &[&str]) -> bool {
    let Some(eid) = rec.first(b"EDID") else { return false };
    let eid = &eid[..eid.iter().position(|b| *b == 0).unwrap_or(eid.len())];
    names.iter().any(|name| name.as_bytes().eq_ignore_ascii_case(eid))
}

impl RuleSet for Rules {
    fn run(&self, world: &mut World<'_>) -> Report {
        let mut changed = Vec::new();
        for quest in world.target_form_ids(b"QUST") {
            let Some(mut rec) = world.target_record(quest).filter(|rec| named(rec, self.quests)) else { continue };
            let autostart = START_GAME_ENABLED | STARTS_ENABLED;
            let Some(dnam) = rec.first_mut(b"DNAM").filter(|d| d.first().is_some_and(|f| f & autostart != 0)) else {
                continue;
            };
            dnam[0] &= !autostart;
            changed.push(rec);
        }
        for global in world.target_form_ids(b"GLOB") {
            let Some(mut rec) = world.target_record(global).filter(|rec| rec.flags & CONSTANT_GLOBAL != 0 && named(rec, self.globals))
            else {
                continue;
            };
            rec.flags &= !CONSTANT_GLOBAL;
            changed.push(rec);
        }
        let mut report = Report::default();
        report.changed(DISABLE_STARTER_AUTOSTART.name, changed.len());
        world.commit(changed);
        report
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugin::{Plugin, Rec, Sub};

    fn quest(form_id: u32, eid: &str, flags: u8) -> Rec {
        let mut edid = eid.as_bytes().to_vec();
        edid.push(0);
        Rec {
            sig: *b"QUST",
            form_id,
            flags: 0,
            version_control: 0,
            form_version: 131,
            version2: 0,
            subs: vec![Sub { sig: *b"EDID", data: edid }, Sub { sig: *b"DNAM", data: vec![flags, 0x01, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0] }],
        }
    }

    fn run(source_game: &str) -> Vec<Rec> {
        run_on(source_game, &[quest(0x0100_0001, "VCG01", 0x19), quest(0x0100_0002, "cgtutorial", 0x10), quest(0x0100_0003, "RadioNewVegas", 0x11)])
    }

    fn run_on(source_game: &str, records: &[Rec]) -> Vec<Rec> {
        let target = Plugin::from_records("FalloutNV.esm", &["Fallout4.esm"], records).unwrap();
        let mut world = World::new(target, Vec::new(), None);
        let run = RunContext { source_game, target_game: "fo4", ..RunContext::default() };
        match (DISABLE_STARTER_AUTOSTART.build)(&run).unwrap() {
            Some(rules) => {
                rules.run(&mut world);
                world.into_output().changed
            }
            None => Vec::new(),
        }
    }

    #[test]
    fn clears_only_the_starter_quests_with_the_flag_set() {
        for game in ["fnv", "fo3"] {
            let changed = run(game);
            assert_eq!(changed.iter().map(|r| r.form_id).collect::<Vec<_>>(), [0x0100_0001, 0x0100_0002], "{game}");
            assert_eq!(changed[0].first(b"DNAM").unwrap()[..2], [0x08, 0x01], "Starts Enabled goes too, other flag bits stay");
            assert_eq!(changed[1].first(b"DNAM").unwrap()[..2], [0x00, 0x01]);
        }
    }

    fn global(form_id: u32, eid: &str, value: f32) -> Rec {
        let mut edid = eid.as_bytes().to_vec();
        edid.push(0);
        let subs = vec![Sub { sig: *b"EDID", data: edid }, Sub { sig: *b"FNAM", data: b"s".to_vec() }, Sub { sig: *b"FLTV", data: value.to_le_bytes().to_vec() }];
        Rec { sig: *b"GLOB", form_id, flags: CONSTANT_GLOBAL, version_control: 0, form_version: 131, version2: 0, subs }
    }

    #[test]
    fn skyrims_quickstart_global_can_be_set() {
        let records = [global(0x0104_679E, "MQQuickstart", 0.0), global(0x0110_7702, "CarriageCostSmall", 50.0)];
        let changed = run_on("skyrimse", &records);
        assert_eq!(changed.iter().map(|r| (r.form_id, r.flags)).collect::<Vec<_>>(), [(0x0104_679E, 0)], "other constants stay");
        assert!(run_on("fnv", &records).is_empty());
    }

    #[test]
    fn fo76_globals_our_scripts_set_can_be_set() {
        let records = [
            global(0x0139_1164, "ForestEventDebugGlobal", 0.0),
            global(0x0142_F5AA, "W05_MQR_203P_Round01ObjectiveTimer", 293.0),
            global(0x015D_D1A5, "BS01_MQ06_Settlers_ValuablesMax", 3.0),
            quest(0x0100_0001, "VCG01", 0x19),
        ];
        let changed = run_on("fo76", &records);
        assert_eq!(changed.iter().map(|r| (r.form_id, r.flags)).collect::<Vec<_>>(), [(0x0139_1164, 0), (0x0142_F5AA, 0)]);
    }
}

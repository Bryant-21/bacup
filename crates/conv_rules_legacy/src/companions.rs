//! FO3/FNV companions on FO4's follower system. A companion is an NPC or creature whose GECK script declares the follower
//! variables `waiting` and `isfollowingdefault`; temporary followers (bodyguards, quest escorts) have `waiting` only.
//! Dialogue hires it with `SetPlayerTeammate 1` and sets `waiting` for wait / follow. This writes the `B21_LotW_Companions`
//! quest (`ExtraFollower`/`ExtraDog` aliases running `Fallout4.esm`'s follower packages, and their `...Wait` twins
//! sandboxing) and gives each companion `B21_LotW_Companion` (its converted script, which follow-distance variables it has,
//! whether it is a dog) and, unless it is a dog, `CompanionActorScript`, which `FollowersScript.SetCompanion` requires. GECK
//! `SetPlayerTeammate` lowers to `B21_LotW_Companions.SetPlayerTeammate`, which puts the companion in `Followers`'
//! Companion slot, or a dog / second follower in the extra aliases. Runs after the creature corpus, which gives a creature
//! companion its NPC_.

use conv_codecs::Codec;
use conv_codecs::vmad::{Object, Script, Value, Vmad};
use conv_core::engine::{Report, RuleFactory, RuleSet, RunContext};
use conv_core::error::ConversionError;
use conv_core::plugin::{Plugin, Rec};
use conv_core::world::World;
use rustc_hash::FxHashMap;

use crate::Sig;
use crate::radio::{editor_id_of, first_u32, zstring};
use crate::speech::{add_global, attach_script, fo4_form, object, property, quest_record, script};

pub const WIRE_COMPANIONS: RuleFactory = RuleFactory { name: "wire_legacy_companions", build };

const QUEST_SCRIPT: &str = "B21_LotW_Companions";
const ACTOR_SCRIPT: &str = "B21_LotW_Companion";
const FO4_COMPANION_SCRIPT: &str = "CompanionActorScript";
/// FO3/FNV `CREA` `DATA` creature types that follow as dogs: Animal, Mutated Animal.
const DOG_TYPES: [u8; 2] = [0, 1];
/// Optional, Allow Reuse in Quest, Allow Reserved: filled by `ForceRefTo` only.
const ALIAS_FLAGS: u32 = 0x20A;

const FOLLOWERS: u32 = 0x02_89E4;
const FOLLOWERS_COMPANION_PACKAGE: u32 = 0x02_A101;
const FOLLOWERS_DOGMEAT_PACKAGE: u32 = 0x06_04C5;
const DEFAULT_SANDBOX_CURRENT_LOCATION: u32 = 0x08_9605;
const PLAYER_CAN_STIMPAK: u32 = 0x0A_D52A;
/// `CompanionActorScript` properties: the affinity thresholds, murder toggle (always off, as FO3/FNV companions have
/// no affinity), and the forms its events read.
const COMPANION_PROPERTIES: [(&str, u32); 9] = [
    ("StartingThreshold", 0x04_B1C6),   // CA_T3_Neutral
    ("InfatuationThreshold", 0x04_B1C4), // CA_T1_Infatuation
    ("MurderToggle", 0x24_997D),        // CommonMurderToggle_AlwaysOff
    ("HasItemForPlayer", 0x16_FBC6),
    ("TemporaryAngerLevel", 0x02_DA12),
    ("CA_Event_Murder", 0x04_D8AB),
    ("Tutorial", 0x16_0147),
    ("Experience", 0x00_02C9),
    ("MQComplete", 0x17_D5B2),
];
const ALIASES: [(u32, &str, u32); 4] = [
    (0, "ExtraFollower", FOLLOWERS_COMPANION_PACKAGE),
    (1, "ExtraFollowerWait", DEFAULT_SANDBOX_CURRENT_LOCATION),
    (2, "ExtraDog", FOLLOWERS_DOGMEAT_PACKAGE),
    (3, "ExtraDogWait", DEFAULT_SANDBOX_CURRENT_LOCATION),
];

fn build(run: &RunContext<'_>) -> Result<Option<Box<dyn RuleSet>>, ConversionError> {
    let legacy = run.source_game.eq_ignore_ascii_case("fnv") || run.source_game.eq_ignore_ascii_case("fo3");
    Ok((legacy && run.target_game.eq_ignore_ascii_case("fo4")).then(|| Box::new(Rules) as Box<dyn RuleSet>))
}

struct Rules;

#[derive(Debug, PartialEq)]
struct Companion {
    actor: u32,
    script: u32,
    creature: bool,
    dog: bool,
    short: bool,
    long: bool,
}

fn source_companions(source: &Plugin) -> Vec<Companion> {
    let own = source.own_index();
    let in_source = |raw: u32| ((raw >> 24).min(own) << 24) | (raw & 0x00FF_FFFF);
    let mut scripts: FxHashMap<u32, (bool, bool)> = FxHashMap::default();
    for &raw in source.form_ids(b"SCPT") {
        let Some(rec) = source.read(raw) else { continue };
        let vars: Vec<String> = rec.subs.iter().filter(|s| s.sig == *b"SCVR").map(|s| editor_id_of(&s.data).to_ascii_lowercase()).collect();
        let has = |name: &str| vars.iter().any(|v| v == name);
        if has("waiting") && has("isfollowingdefault") {
            scripts.insert(raw, (has("isfollowingshort"), has("isfollowinglong")));
        }
    }
    let mut out = Vec::new();
    for sig in [b"NPC_", b"CREA"] {
        for &raw in source.form_ids(sig) {
            let Some(rec) = source.read(raw) else { continue };
            let Some(script) = first_u32(&rec, b"SCRI").map(in_source) else { continue };
            let Some(&(short, long)) = scripts.get(&script) else { continue };
            let creature = sig == b"CREA";
            let dog = creature && rec.first(b"DATA").and_then(|d| d.first()).is_some_and(|t| DOG_TYPES.contains(t));
            out.push(Companion { actor: raw, script, creature, dog, short, long });
        }
    }
    out
}

/// The converted GECK script on the actor: BACUP names it `<prefix>_S_<source script id>`.
fn converted_script(npc: &Rec, script: u32) -> Option<String> {
    let suffix = format!("_S_{:06X}", script & 0x00FF_FFFF);
    let vmad = Vmad::parse(npc.first(b"VMAD")?, (conv_codecs::Game::Fo4, *b"NPC_"))?;
    vmad.scripts.iter().map(|s| String::from_utf8_lossy(&s.name).into_owned()).find(|name| name.to_ascii_uppercase().ends_with(&suffix))
}

fn alias_block(id: u32, name: &str, package: Option<u32>) -> Vec<(&'static Sig, Vec<u8>)> {
    let mut block = vec![(b"ALST", id.to_le_bytes().to_vec()), (b"ALID", zstring(name)), (b"FNAM", ALIAS_FLAGS.to_le_bytes().to_vec())];
    block.extend(package.map(|p| (b"ALPC", p.to_le_bytes().to_vec())));
    block.push((b"ALED", Vec::new()));
    block
}

impl RuleSet for Rules {
    fn run(&self, world: &mut World<'_>) -> Report {
        let name = WIRE_COMPANIONS.name;
        let mut report = Report::default();
        let Some(source) = world.source.clone() else {
            report.fail(name, "missing source".into());
            return report;
        };
        let own = world.target.own_index();
        let companions: Vec<(Companion, u32)> = source_companions(&source)
            .into_iter()
            .filter_map(|c| {
                let target = world.map_source(world.source_key(c.actor)).filter(|fk| world.is_target_plugin(*fk)).map(|fk| (own << 24) | fk.local)?;
                (world.target_record(target)?.sig == *b"NPC_").then_some((c, target))
            })
            .collect();
        if companions.is_empty() {
            return report;
        }
        let Some(followers) = fo4_form(world, FOLLOWERS) else {
            report.warn(name, "output does not master Fallout4.esm".into());
            return report;
        };

        let dismiss_to_settlements = add_global(world, "B21_LotW_CompanionDismissToSettlements");
        let quest = match crate::try_keyed_id(world, "QUST.singleton", QUEST_SCRIPT) {
            Ok(id) => id,
            Err(error) => return crate::failed(report, name, error),
        };
        let mut properties = vec![property("Followers", object(followers))];
        let mut aliases = Vec::new();
        for (id, alias, package) in ALIASES {
            properties.push(property(alias, Value::Object(Object { form_id: quest, alias: id as i16, unused: 0 })));
            aliases.extend(alias_block(id, alias, fo4_form(world, package)));
        }
        world.add(quest_record(quest, QUEST_SCRIPT, script(QUEST_SCRIPT, properties), aliases, ALIASES.len() as u32));

        let mut changed = Vec::new();
        for (companion, target) in &companions {
            let mut npc = world.target_record(*target).unwrap();
            let source_script = converted_script(&npc, companion.script).unwrap_or_default();
            if source_script.is_empty() {
                report.warn(name, format!("companion {target:08X}: no converted script, its waiting variable is not synced"));
            }
            let mut attached = attach_script(
                &mut npc,
                script(
                    ACTOR_SCRIPT,
                    vec![
                        property("Companions", object(quest)),
                        property("IsDog", Value::Bool(u8::from(companion.dog))),
                        property("SourceScript", Value::String(source_script.into_bytes())),
                        property("HasShort", Value::Bool(u8::from(companion.short))),
                        property("HasLong", Value::Bool(u8::from(companion.long))),
                    ],
                ),
            );
            if !companion.dog {
                attached &= attach_script(&mut npc, companion_actor_script(world, companion.creature, dismiss_to_settlements));
            }
            if !attached {
                report.warn(name, format!("companion {target:08X}: VMAD does not parse"));
                continue;
            }
            changed.push(npc);
        }
        report.changed(name, changed.len());
        world.commit(changed);
        if let Some(entry) = report.rules.iter_mut().find(|r| r.rule == name) {
            entry.added = 2;
        }
        report
    }
}

fn companion_actor_script(world: &World<'_>, creature: bool, dismiss_to_settlements: u32) -> Script {
    let mut properties: Vec<_> = COMPANION_PROPERTIES.iter().filter_map(|(name, local)| Some(property(name, object(fo4_form(world, *local)?)))).collect();
    properties.push(property("AllowDismissToSettlements", object(dismiss_to_settlements)));
    // FO4 lets the player use stimpaks on human companions (Followers adds the keyword while hired).
    if !creature && let Some(stimpak) = fo4_form(world, PLAYER_CAN_STIMPAK) {
        properties.push(property("KeywordsToAddWhileCurrentCompanion", Value::ObjectArray(vec![Object { form_id: stimpak, alias: -1, unused: 0 }])));
    }
    script(FO4_COMPANION_SCRIPT, properties)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::speech::{new_rec, vmad};
    use conv_codecs::vmad::Tail;
    use conv_core::mapper::MapperTable;
    use std::sync::Arc;

    fn scvr(name: &str) -> (&'static Sig, Vec<u8>) {
        (b"SCVR", zstring(name))
    }

    /// FO3: Charon, Dogmeat (a CREA, Animal) and a bodyguard whose script has `waiting` only.
    #[test]
    fn companions_get_the_follower_scripts_and_the_quest_its_aliases() {
        let follower_vars = |extra: &str| vec![scvr("hasbeenhired"), scvr("IsFollowingDefault"), scvr("isfollowinglong"), scvr("Waiting"), scvr(extra)];
        let source = Plugin::from_records(
            "Fallout3.esm",
            &[],
            &[
                new_rec(b"SCPT", 0x910, follower_vars("isfollowingshort")),
                new_rec(b"SCPT", 0x911, follower_vars("combatstyleranged")),
                new_rec(b"SCPT", 0x912, vec![scvr("waiting"), scvr("hired")]),
                new_rec(b"NPC_", 0x900, vec![(b"SCRI", 0x910u32.to_le_bytes().to_vec())]),
                new_rec(b"CREA", 0x901, vec![(b"SCRI", 0x911u32.to_le_bytes().to_vec()), (b"DATA", vec![0; 8])]),
                new_rec(b"NPC_", 0x902, vec![(b"SCRI", 0x912u32.to_le_bytes().to_vec())]),
            ],
        )
        .unwrap();
        let converted = |raw: u32, script_id: u32| {
            let data = vmad(vec![script(&format!("B21_FO3_S_{script_id:06X}"), Vec::new())], Tail::None);
            new_rec(b"NPC_", raw, vec![(b"EDID", zstring("Companion")), (b"VMAD", data)])
        };
        let target = Plugin::from_records("Out.esm", &["Fallout4.esm"], &[converted(0x0100_0900, 0x910), converted(0x0100_0901, 0x911), converted(0x0100_0902, 0x912)]).unwrap();
        let map = [0x900, 0x901, 0x902].map(|local| (("Fallout3.esm".to_string(), local), ("Out.esm".to_string(), local))).to_vec();
        let mut world = World::new(target, vec![], Some(Arc::new(source))).with_mapper(&MapperTable { map, ..Default::default() });
        let run = RunContext { source_game: "fo3", target_game: "fo4", ..Default::default() };
        let report = (WIRE_COMPANIONS.build)(&run).unwrap().unwrap().run(&mut world);
        assert!(report.rules.iter().all(|r| r.error.is_none() && r.warnings.is_empty()), "{report:?}");

        let scripts = |raw: u32| Vmad::parse(world.target_record(raw).unwrap().first(b"VMAD").unwrap(), (conv_codecs::Game::Fo4, *b"NPC_")).unwrap().scripts;
        let charon = scripts(0x0100_0900);
        let names: Vec<&[u8]> = charon.iter().map(|s| s.name.as_slice()).collect();
        assert_eq!(names, [b"B21_FO3_S_000910".as_slice(), ACTOR_SCRIPT.as_bytes(), FO4_COMPANION_SCRIPT.as_bytes()]);
        let props = |s: &Script| s.properties.iter().map(|p| (String::from_utf8_lossy(&p.name).into_owned(), p.value.clone())).collect::<FxHashMap<_, _>>();
        let charon_props = props(&charon[1]);
        assert_eq!(charon_props["SourceScript"], Value::String(b"B21_FO3_S_000910".to_vec()));
        assert_eq!((charon_props["IsDog"].clone(), charon_props["HasShort"].clone()), (Value::Bool(0), Value::Bool(1)));
        assert!(props(&charon[2]).contains_key("KeywordsToAddWhileCurrentCompanion"));

        let dogmeat = scripts(0x0100_0901);
        assert_eq!(dogmeat.len(), 2, "a dog follows in the dog alias, without CompanionActorScript");
        assert_eq!(props(&dogmeat[1])["IsDog"], Value::Bool(1));
        assert_eq!(scripts(0x0100_0902).len(), 1, "a temporary follower keeps its own scripts");

        let quest = world.target_form_ids(b"QUST").into_iter().map(|raw| world.target_record(raw).unwrap()).next().unwrap();
        let packages: Vec<u32> = quest.subs.iter().filter(|s| s.sig == *b"ALPC").map(|s| u32::from_le_bytes(s.data[..4].try_into().unwrap())).collect();
        assert_eq!(packages, [FOLLOWERS_COMPANION_PACKAGE, DEFAULT_SANDBOX_CURRENT_LOCATION, FOLLOWERS_DOGMEAT_PACKAGE, DEFAULT_SANDBOX_CURRENT_LOCATION]);
        let quest_vmad = Vmad::parse(quest.first(b"VMAD").unwrap(), (conv_codecs::Game::Fo4, *b"QUST")).unwrap();
        assert_eq!(quest_vmad.scripts[0].properties[3].value, Value::Object(Object { form_id: quest.form_id, alias: 2, unused: 0 }));
    }
}

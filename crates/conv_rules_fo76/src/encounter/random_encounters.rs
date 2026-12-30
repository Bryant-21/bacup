//! Makes FO76's random encounters run in Appalachia, and only there. FO76 inherited Fallout 4's
//! random-encounter skeleton (`REMainBranch`, the `REEncounterType*` keywords, `REScript`) at the same object
//! ids and script names, so the converted plugin reuses the stock scripts. Eight repairs remain:
//! 1. Worldspace: the remap block keeps FO76's `REMainBranch` source-owned, so this rule adds
//!    `GetInWorldspace(APPALACHIA) == 1` on the event's Reference1 so a Commonwealth trigger cannot walk into
//!    it.
//! 2. `REParent`: FO76 spells the property `RE_Parent`; FO4's `REScript` declares `REParent`, mandatory, and
//!    every cleanup path dereferences it.
//! 3. `Startup()`: FO4 calls it from each encounter's stage-10 fragment; FO76's fragments were stripped, so
//!    without it a converted encounter never stops, the running-encounter budget fills and
//!    `SendStoryEventAndWait` fails for every later one. `B21:RandomEncounterStartup` calls it from
//!    `OnQuestInit`.
//! 4. RunOnce: FO4 refuses to restart a RunOnce quest, so the bit is cleared.
//! 5. Bodies: FO4 knows "spawns dead" only on a placed reference, so created ones get `StartsDead`.
//! 6. The vertibird flyover: its birds start at the encounter, because FO4 cannot search a whole world for the edge
//!    marker they were created at.
//! 7. Two encounters switch both of `REScript`'s stop checks off and have no `Stop()` of their own.
//! 8. Regions: FO4 has no region test, so the branches of Skyline Valley, Burning Springs and the rest of Appalachia ask
//!    for the keywords that their triggers carry.

use super::vmad::{self, AttachResult};
use super::{Report, new_report, editor_id};
use conv_core::plugin::{Rec, Sub};
use conv_core::world::{FormKey, World};

const RULE: &str = "separate_fo76_random_encounters";
const SOURCE_PLUGIN: &str = "SeventySix.esm";
const STARTUP_SCRIPT_NAME: &str = "B21:RandomEncounterStartup";

/// Fallout 4's `REScript`, which FO76's quests bind by the same name.
const RE_QUEST_SCRIPT_NAME: &str = "rescript";
const FO76_RE_PARENT_PROPERTY: &str = "RE_Parent";
const FO4_RE_PARENT_PROPERTY: &str = "REParent";

const FO76_RE_MAIN_BRANCH_EDITOR_ID: &str = "REMainBranch";
const FO76_RE_MAIN_BRANCH_RENAMED: &str = "REMainBranchfo76";
const FO76_APPALACHIA_WORLDSPACE_LOCAL: u32 = 0x0025_DA15;

const CTDA_LEN: usize = 32;
const CTDA_OPERATOR_EQUAL_TO_AND: u8 = 0x00;
const GET_IN_WORLDSPACE_FUNCTION_ID: u16 = 310;
const HAS_KEYWORD_FUNCTION_ID: u16 = 560;
const CTDA_RUN_ON_EVENT_DATA: u32 = 7;
/// Event-data selector `R1` (Reference1) in the trailing parameter slot, where `RETriggerScript` puts the
/// trigger.
const CTDA_EVENT_DATA_REFERENCE_1: u32 = 12626;

const QUST_DNAM_FLAG_RUN_ONCE: u16 = 0x0100;

pub fn run(world: &mut World<'_>) -> Report {
    let mut report = new_report(RULE);
    gate_main_branch_on_appalachia(world, &mut report);
    gate_region_branches(world, &mut report);
    repair_encounter_quests(world, &mut report);
    report
}

fn gate_main_branch_on_appalachia(world: &mut World, report: &mut Report) {
    let worldspace = world
        .plugin_id(SOURCE_PLUGIN)
        .and_then(|plugin| world.map_source(FormKey { local: FO76_APPALACHIA_WORLDSPACE_LOCAL, plugin }));
    let Some(worldspace) = worldspace else {
        warn(report, "appalachia_worldspace_unmapped");
        return;
    };
    let Some(encoded_worldspace) = world.target_raw(worldspace).filter(|_| worldspace.local != 0) else {
        warn(report, "appalachia_worldspace_unencodable");
        return;
    };

    let mut branches: Vec<Rec> = world
        .target_form_ids(b"SMBN")
        .iter()
        .filter_map(|raw| world.target_record(*raw))
        .filter(is_fo76_re_main_branch)
        .collect();
    match branches.len() {
        0 => {
            warn(report, "re_main_branch_missing");
            return;
        }
        1 => {}
        found => {
            report.warnings.push(format!("{RULE}:re_main_branch_ambiguous:{found}"));
            return;
        }
    }

    let mut branch = branches.pop().expect("one branch");
    if !prepend_trigger_condition(&mut branch, GET_IN_WORLDSPACE_FUNCTION_ID, encoded_worldspace, 1.0) {
        report.diagnostics.push(format!("{RULE}:re_main_branch_already_gated"));
        return;
    }
    world.commit(vec![branch]);
    report.changed += 1;
    report.diagnostics.push(format!("{RULE}:re_main_branch_gated:worldspace={encoded_worldspace:08X}"));
}

fn gate_region_branches(world: &mut World, report: &mut Report) {
    const ANY_OTHER_REGION: u32 = 0x7444F0;
    const SKYLINE_VALLEY: u32 = 0x7444EF;
    const GATES: [(u32, &[(u32, f32)]); 4] = [
        (0x52540C, &[(ANY_OTHER_REGION, 1.0)]),
        (0x52540D, &[(ANY_OTHER_REGION, 1.0)]),
        (0x6EAD60, &[(SKYLINE_VALLEY, 1.0)]),
        (0x7AE5C2, &[(SKYLINE_VALLEY, 0.0), (ANY_OTHER_REGION, 0.0)]),
    ];
    let raw = |local| {
        let plugin = world.plugin_id(SOURCE_PLUGIN)?;
        world.map_source(FormKey { local, plugin }).and_then(|key| world.target_raw(key))
    };
    let gates: Vec<_> = GATES
        .iter()
        .filter_map(|(branch, tests)| Some((raw(*branch)?, tests.iter().map(|(keyword, value)| Some((raw(*keyword)?, *value))).collect::<Option<Vec<_>>>()?)))
        .collect();
    for (branch, tests) in gates {
        let Some(mut rec) = world.target_record(branch) else { continue };
        let mut changed = false;
        for (keyword, value) in tests {
            changed |= prepend_trigger_condition(&mut rec, HAS_KEYWORD_FUNCTION_ID, keyword, value);
        }
        if changed {
            world.commit(vec![rec]);
            report.changed += 1;
            report.diagnostics.push(format!("{RULE}:region_branch_gated:{branch:08X}"));
        }
    }
}

fn is_fo76_re_main_branch(rec: &Rec) -> bool {
    editor_id(rec).is_some_and(|eid| {
        eid.eq_ignore_ascii_case(FO76_RE_MAIN_BRANCH_EDITOR_ID.as_bytes())
            || eid.eq_ignore_ascii_case(FO76_RE_MAIN_BRANCH_RENAMED.as_bytes())
    })
}

/// The row goes first, never last. FO76's `REMainBranch` ends on ten `GetEventData(K1, <encounter type>)`
/// rows that all carry the OR flag, the last one included, so an appended row would join that group and gate
/// nothing.
fn prepend_trigger_condition(rec: &mut Rec, function: u16, form: u32, value: f32) -> bool {
    if already_gated(rec, function, form) {
        return false;
    }
    let at = condition_insert_position(rec);
    rec.subs.insert(at, Sub { sig: *b"CTDA", data: trigger_condition(function, form, value) });
    // A stale condition count crashes FO4's condition evaluation.
    sync_condition_counts(rec);
    true
}

fn condition_insert_position(rec: &Rec) -> usize {
    if let Some(index) = rec.subs.iter().position(|sub| sub.sig == *b"CTDA") {
        return index;
    }
    rec.subs.iter().position(|sub| sub.sig == *b"CITC").map_or(rec.subs.len(), |index| index + 1)
}

fn sync_condition_counts(rec: &mut Rec) {
    for i in 0..rec.subs.len() {
        if rec.subs[i].sig != *b"CITC" {
            continue;
        }
        let count = rec.subs[i + 1..]
            .iter()
            .take_while(|sub| matches!(&sub.sig, b"CTDA" | b"CTDT" | b"CIS1" | b"CIS2"))
            .filter(|sub| matches!(&sub.sig, b"CTDA" | b"CTDT"))
            .count() as u32;
        rec.subs[i].data = count.to_le_bytes().to_vec();
    }
}

fn trigger_condition(function: u16, form: u32, value: f32) -> Vec<u8> {
    let mut bytes = vec![0u8; CTDA_LEN];
    bytes[0] = CTDA_OPERATOR_EQUAL_TO_AND;
    bytes[4..8].copy_from_slice(&value.to_le_bytes());
    bytes[8..10].copy_from_slice(&function.to_le_bytes());
    bytes[12..16].copy_from_slice(&form.to_le_bytes());
    bytes[20..24].copy_from_slice(&CTDA_RUN_ON_EVENT_DATA.to_le_bytes());
    bytes[28..32].copy_from_slice(&CTDA_EVENT_DATA_REFERENCE_1.to_le_bytes());
    bytes
}

fn already_gated(rec: &Rec, function: u16, form: u32) -> bool {
    rec.subs.iter().any(|sub| {
        sub.sig == *b"CTDA"
            && sub.data.len() >= 16
            && u16::from_le_bytes([sub.data[8], sub.data[9]]) == function
            && u32::from_le_bytes(sub.data[12..16].try_into().unwrap()) == form
    })
}

#[derive(Default)]
struct QuestStats {
    encounter_quests: usize,
    re_parent_renamed: usize,
    startup_attached: usize,
    startup_already_present: usize,
    run_once_cleared: usize,
    bodies: usize,
}

fn repair_encounter_quests(world: &mut World, report: &mut Report) {
    let startup = vmad::script(STARTUP_SCRIPT_NAME, Vec::new());
    let mut stats = QuestStats::default();
    let mut changed = Vec::new();
    let mut conflicts: Vec<&'static str> = Vec::new();
    let dead_bases = crate::placed_world::normalize_copied::spawns_dead_bases(world);
    for raw in world.target_form_ids(b"QUST") {
        let Some(mut rec) = world.target_record(raw) else { continue };
        let Some(at) = rec.subs.iter().position(|sub| sub.sig == *b"VMAD") else { continue };
        let original = &rec.subs[at].data;
        let Some(mut parsed) = vmad::parse_exact(original, rec.sig) else { continue };
        if !parsed.scripts.iter().any(|script| script_is_encounter_script(&script.name)) {
            continue;
        }
        stats.encounter_quests += 1;

        for script in parsed.scripts.iter_mut().filter(|script| script_is_encounter_script(&script.name)) {
            for property in &mut script.properties {
                if property.name.eq_ignore_ascii_case(FO76_RE_PARENT_PROPERTY.as_bytes()) {
                    property.name = FO4_RE_PARENT_PROPERTY.as_bytes().to_vec();
                    stats.re_parent_renamed += 1;
                }
            }
        }
        match vmad::attach_to(&mut parsed, &startup) {
            AttachResult::Changed => stats.startup_attached += 1,
            AttachResult::AlreadyPresent => stats.startup_already_present += 1,
            AttachResult::Conflict(reason) => {
                conflicts.push(reason);
                continue;
            }
        }
        bind_responder_cleanup(&rec, &mut parsed);
        stats.bodies += kill_created_bodies(&rec, &mut parsed, &dead_bases);
        remove_missing_scorchbeast_stage(&rec, &mut parsed);
        stop_when_unloaded(&rec, &mut parsed);
        let patched = conv_codecs::Codec::encode(&parsed);
        let vmad_changed = patched != *original;
        if vmad_changed {
            rec.subs[at].data = patched;
        }
        let flyover_opened = start_flyover_at_center(&mut rec);
        let run_once_cleared = clear_run_once(&mut rec);
        if run_once_cleared {
            stats.run_once_cleared += 1;
        }
        if vmad_changed || run_once_cleared || flyover_opened {
            changed.push(rec);
        }
    }
    report.changed += changed.len();
    world.commit(changed);

    report.diagnostics.push(format!(
        "{RULE}: encounter_quests={} re_parent_renamed={} startup_attached={} startup_already_present={} run_once_cleared={} bodies={} conflicts={}",
        stats.encounter_quests,
        stats.re_parent_renamed,
        stats.startup_attached,
        stats.startup_already_present,
        stats.run_once_cleared,
        stats.bodies,
        conflicts.len(),
    ));
    for reason in dedup_conflicts(conflicts) {
        warn(report, &reason);
    }
}

// The shared master script defaults to -1. RE_SceneKMK05 has a real stage 500, but four other encounters bind
// the same failure stage without defining it.
fn remove_missing_scorchbeast_stage(rec: &Rec, parsed: &mut conv_codecs::vmad::Vmad) {
    use conv_codecs::vmad::Value;
    if !matches!(rec.form_id & 0x00FF_FFFF, 0x4331C9 | 0x4344AF | 0x52540E | 0x112356)
        || rec.subs.iter().any(|s| s.sig == *b"INDX" && s.data.starts_with(&500u16.to_le_bytes()))
    {
        return;
    }
    for script in &mut parsed.scripts {
        if script.name.eq_ignore_ascii_case(b"SQ_ScorchbeastMasterScript") {
            script.properties.retain(|p| !p.name.eq_ignore_ascii_case(b"NoScorchbeastStage") || p.value != Value::Int(500));
        }
    }
}

fn stop_when_unloaded(rec: &Rec, parsed: &mut conv_codecs::vmad::Vmad) {
    let known = match rec.form_id & 0x00FF_FFFF {
        0x3D53D0 => b"RE_SceneKMK09".as_slice(),
        0x4F946F => b"RE_ObjectSC01_MoM",
        _ => return,
    };
    if editor_id(rec) != Some(known) {
        return;
    }
    for script in parsed.scripts.iter_mut().filter(|script| script_is_encounter_script(&script.name)) {
        script.properties.retain(|p| !p.name.eq_ignore_ascii_case(b"StopQuestWhenAliasesUnloaded"));
    }
}

/// `RE_sceneKMK06Script` lifts the birds above the centre marker and gives them an edge marker to leave for.
fn start_flyover_at_center(rec: &mut Rec) -> bool {
    const CENTER: u16 = 1;
    const START: u16 = 23;
    const END: u16 = 29;
    const OPTIONAL: u8 = 0x02;

    if rec.form_id & 0x00FF_FFFF != 0x33A7E2 || editor_id(rec) != Some(b"RE_SceneKMK06") {
        return false;
    }
    let (mut alias, mut changed) = (0, false);
    for sub in &mut rec.subs {
        match &sub.sig {
            b"ALST" => alias = u16::from_le_bytes([sub.data[0], sub.data[1]]),
            b"FNAM" if matches!(alias, START | END) && sub.data[0] & OPTIONAL == 0 => {
                sub.data[0] |= OPTIONAL;
                changed = true;
            }
            b"ALCA" if sub.data[..2] == START.to_le_bytes() => {
                sub.data[..2].copy_from_slice(&CENTER.to_le_bytes());
                changed = true;
            }
            _ => {}
        }
    }
    changed
}

// FO4 compares dead and unloaded counts against the number of registered refs.
// These traveling Responders otherwise stop on the first cleanup even with every actor in view.
fn bind_responder_cleanup(rec: &Rec, parsed: &mut conv_codecs::vmad::Vmad) {
    use conv_codecs::vmad::{Fragments, Object, QuestAlias, Tail};

    let actors: &[u32] = match rec.form_id & 0x00FF_FFFF {
        0x52E45D if editor_id(rec) == Some(b"RE_TravelMD03") => &[0x368F92],
        0x4E0EB9 if editor_id(rec) == Some(b"RE_TravelMD01") => &[0x4E0EC4],
        0x37E1C2 if editor_id(rec) == Some(b"RE_TravelTS01") => &[0x37E1D2, 0x37E1D1, 0x37E1D1, 0x5A2D0D],
        _ => return,
    };
    let Tail::Fragments(Fragments::Quest(block)) = &mut parsed.tail else { return };
    if !block.aliases.is_empty() {
        return;
    }
    let owner = rec.form_id & 0xFF00_0000;
    for (id, actor) in (20u32..).zip(actors) {
        let Some(start) = rec.subs.iter().position(|s| s.sig == *b"ALST" && s.data == id.to_le_bytes()) else { return };
        let mut alias = rec.subs[start + 1..].iter().take_while(|s| s.sig != *b"ALED");
        if !alias.any(|s| s.sig == *b"ALCO" && s.data == (owner | *actor).to_le_bytes()) {
            return;
        }
    }
    for id in 20..20 + actors.len() as i16 {
        block.aliases.push(QuestAlias {
            object: Object { form_id: rec.form_id, alias: id, unused: 0 },
            version: vmad::VERSION as i16,
            object_format: vmad::OBJECT_FORMAT as i16,
            scripts: vec![vmad::script("REAliasScript", Vec::new())],
        });
    }
}

/// `REAliasScript` kills on load when `StartsDead` is set; FO76 set it on a third of the bodies only.
fn kill_created_bodies(rec: &Rec, parsed: &mut conv_codecs::vmad::Vmad, dead_bases: &rustc_hash::FxHashSet<u32>) -> usize {
    use conv_codecs::vmad::{Fragments, Object, QuestAlias, Tail, Value};

    let Tail::Fragments(Fragments::Quest(block)) = &mut parsed.tail else { return 0 };
    let word = |sub: &Sub| sub.data.get(..4).map(|d| u32::from_le_bytes(d.try_into().unwrap()));
    let (mut alias, mut bodies) = (None, 0);
    for sub in &rec.subs {
        match &sub.sig {
            b"ALST" | b"ALCS" => alias = word(sub).map(|id| id as i16),
            b"ALCO" if word(sub).is_some_and(|base| dead_bases.contains(&base)) => {
                let Some(id) = alias else { continue };
                let at = block.aliases.iter().position(|a| a.object.alias == id).unwrap_or_else(|| {
                    block.aliases.push(QuestAlias {
                        object: Object { form_id: rec.form_id, alias: id, unused: 0 },
                        version: vmad::VERSION as i16,
                        object_format: vmad::OBJECT_FORMAT as i16,
                        scripts: Vec::new(),
                    });
                    block.aliases.len() - 1
                });
                let scripts = &mut block.aliases[at].scripts;
                let is_re = |name: &[u8]| name.eq_ignore_ascii_case(b"REAliasScript") || name.eq_ignore_ascii_case(b"RECollectionAliasScript");
                let script = scripts.iter().position(|s| is_re(&s.name)).unwrap_or_else(|| {
                    scripts.push(vmad::script("REAliasScript", Vec::new()));
                    scripts.len() - 1
                });
                let properties = &mut scripts[script].properties;
                if !properties.iter().any(|p| p.name.eq_ignore_ascii_case(b"StartsDead")) {
                    properties.push(vmad::property("StartsDead", Value::Bool(1)));
                    bodies += 1;
                }
            }
            _ => {}
        }
    }
    bodies
}

/// FO76's RunOnce bit never limited play, since its server re-instanced each encounter; in FO4 it lets each
/// encounter run once per save. Only the quest-level `DNAM` (the first one) holds flags.
fn clear_run_once(rec: &mut Rec) -> bool {
    let Some(dnam) = rec.subs.iter_mut().find(|sub| sub.sig == *b"DNAM") else { return false };
    if dnam.data.len() < 2 {
        return false;
    }
    let old = u16::from_le_bytes([dnam.data[0], dnam.data[1]]);
    let new = old & !QUST_DNAM_FLAG_RUN_ONCE;
    dnam.data[0..2].copy_from_slice(&new.to_le_bytes());
    old != new
}

fn script_is_encounter_script(script_name: &[u8]) -> bool {
    let Ok(name) = std::str::from_utf8(script_name) else { return false };
    name.rsplit(':').next().is_some_and(|leaf| leaf.eq_ignore_ascii_case(RE_QUEST_SCRIPT_NAME))
}

fn dedup_conflicts(conflicts: Vec<&'static str>) -> Vec<String> {
    let mut counts: Vec<(&'static str, usize)> = Vec::new();
    for reason in conflicts {
        match counts.iter_mut().find(|(name, _)| *name == reason) {
            Some((_, count)) => *count += 1,
            None => counts.push((reason, 1)),
        }
    }
    counts.into_iter().map(|(reason, count)| format!("{reason}:{count}")).collect()
}

fn warn(report: &mut Report, reason: &str) {
    report.warnings.push(format!("{RULE}:{reason}"));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(sig: &[u8; 4], subs: Vec<(&[u8; 4], Vec<u8>)>) -> Rec {
        Rec {
            sig: *sig,
            form_id: 0x0102_7DE0,
            flags: 0,
            version_control: 0,
            form_version: 131,
            version2: 0,
            subs: subs.into_iter().map(|(sig, data)| Sub { sig: *sig, data }).collect(),
        }
    }

    fn sigs(rec: &Rec) -> Vec<String> {
        rec.subs.iter().map(|sub| String::from_utf8_lossy(&sub.sig).into_owned()).collect()
    }

    #[test]
    fn the_vertibird_flyover_starts_at_its_center() {
        let word = |v: u32| v.to_le_bytes().to_vec();
        let flyover = |marker: u32, at: u32| {
            rec(
                b"QUST",
                vec![
                    (b"EDID", b"RE_SceneKMK06\0".to_vec()),
                    (b"ALST", word(23)), (b"FNAM", word(marker)),
                    (b"ALST", word(29)), (b"FNAM", word(marker)),
                    (b"ALST", word(30)), (b"FNAM", word(0x80000)), (b"ALCA", word(at)),
                ],
            )
        };
        let mut quest = flyover(0x200, 0x0001_0017);
        quest.form_id = 0x0133_A7E2;
        assert!(start_flyover_at_center(&mut quest));
        let data = |r: &Rec| r.subs.iter().map(|s| s.data.clone()).collect::<Vec<_>>();
        assert_eq!(data(&quest), data(&flyover(0x202, 0x0001_0001)));
        assert!(!start_flyover_at_center(&mut quest));
    }

    #[test]
    fn bodies_an_encounter_creates_start_dead() {
        use conv_codecs::vmad::{Fragments, Object, QuestAlias, QuestFragments, Tail, Value, Vmad};
        use conv_codecs::Game;

        let entry = |alias, name: &str, properties| QuestAlias {
            object: Object { form_id: 0x0102_7DE0, alias, unused: 0 },
            version: 6,
            object_format: 2,
            scripts: vec![vmad::script(name, properties)],
        };
        let dead = || vmad::property("StartsDead", Value::Bool(1));
        let with = |aliases| Vmad {
            game: Game::Fo4,
            version: 6,
            object_format: 2,
            scripts: Vec::new(),
            tail: Tail::Fragments(Fragments::Quest(QuestFragments { version: 4, script: vmad::script("QF_Example", vec![]), fragments: vec![], aliases })),
        };
        let mut parsed = with(vec![entry(14, "realiasscript", vec![]), entry(15, "RECollectionAliasScript", vec![dead()]), entry(16, "REAliasScript", vec![])]);
        let word = |v: u32| v.to_le_bytes().to_vec();
        let quest = rec(
            b"QUST",
            vec![
                (b"ALST", word(14)), (b"ALCO", word(0x0152_E465)),
                (b"ALCS", word(15)), (b"ALCO", word(0x0152_E465)),
                (b"ALST", word(16)), (b"ALCO", word(0x0100_0001)),
                (b"ALST", word(17)), (b"ALCO", word(0x0152_E465)),
            ],
        );
        let bases = [0x0152_E465].into_iter().collect();
        assert_eq!(kill_created_bodies(&quest, &mut parsed, &bases), 2);
        assert_eq!(parsed.tail, with(vec![
            entry(14, "realiasscript", vec![dead()]), entry(15, "RECollectionAliasScript", vec![dead()]), entry(16, "REAliasScript", vec![]),
            entry(17, "REAliasScript", vec![dead()]),
        ]).tail);
        assert_eq!(kill_created_bodies(&quest, &mut parsed, &bases), 0);
    }

    #[test]
    fn missing_scorchbeast_failure_stage_is_unbound_only_on_known_owners() {
        use conv_codecs::vmad::{Tail, Value, Vmad};
        use conv_codecs::Game;
        let binding = vmad::script("SQ_ScorchbeastMasterScript", vec![vmad::property("NoScorchbeastStage", Value::Int(500))]);
        let mut parsed = Vmad {
            game: Game::Fo4,
            version: vmad::VERSION,
            object_format: vmad::OBJECT_FORMAT,
            scripts: vec![binding.clone()],
            tail: Tail::None,
        };
        let mut quest = rec(b"QUST", vec![]);
        quest.form_id = 0x0801_A64F;
        remove_missing_scorchbeast_stage(&quest, &mut parsed);
        assert_eq!(parsed.scripts, [binding.clone()]);
        quest.form_id = 0x0852_540E;
        quest.subs.push(Sub { sig: *b"INDX", data: 500u16.to_le_bytes().to_vec() });
        remove_missing_scorchbeast_stage(&quest, &mut parsed);
        assert_eq!(parsed.scripts, [binding]);
        quest.subs.clear();
        remove_missing_scorchbeast_stage(&quest, &mut parsed);
        assert!(parsed.scripts[0].properties.is_empty());
    }

    #[test]
    fn responder_cleanup_tracks_only_the_reviewed_actors() {
        use conv_codecs::vmad::{Fragments, QuestFragments, Tail, Vmad};
        use conv_codecs::{Codec, Game};

        for (eid, form, actors) in [
            ("RE_TravelMD03", 0x52E45D, &[0x368F92u32][..]),
            ("RE_TravelMD01", 0x4E0EB9, &[0x4E0EC4][..]),
            ("RE_TravelTS01", 0x37E1C2, &[0x37E1D2, 0x37E1D1, 0x37E1D1, 0x5A2D0D][..]),
        ] {
            let mut quest = rec(b"QUST", vec![(b"EDID", eid.as_bytes().to_vec())]);
            quest.form_id = 0x0800_0000 | form;
            let mut parsed = Vmad {
                game: Game::Fo4,
                version: vmad::VERSION,
                object_format: vmad::OBJECT_FORMAT,
                scripts: vec![vmad::script("REScript", vec![])],
                tail: Tail::Fragments(Fragments::Quest(QuestFragments {
                    version: 4,
                    script: vmad::script("QF_Example", vec![]),
                    fragments: vec![],
                    aliases: vec![],
                })),
            };
            let empty = parsed.clone();
            for (id, actor) in (20u32..).zip(actors) {
                quest.subs.push(Sub { sig: *b"ALST", data: id.to_le_bytes().to_vec() });
                quest.subs.push(Sub { sig: *b"ALCO", data: (0x0800_0000 | *actor).to_le_bytes().to_vec() });
                quest.subs.push(Sub { sig: *b"ALED", data: vec![] });
            }
            bind_responder_cleanup(&quest, &mut parsed);
            let Tail::Fragments(Fragments::Quest(block)) = &parsed.tail else { panic!() };
            assert_eq!(block.aliases.len(), actors.len());
            for (id, alias) in (20i16..).zip(&block.aliases) {
                assert_eq!((alias.object.alias, alias.object.form_id), (id, quest.form_id));
                assert_eq!(alias.scripts, [vmad::script("REAliasScript", vec![])]);
            }
            let once = parsed.encode();
            bind_responder_cleanup(&quest, &mut parsed);
            assert_eq!(vmad::parse_exact(&once, *b"QUST"), Some(parsed));
            let mut changed = empty.clone();
            quest.subs.pop();
            quest.subs.pop();
            bind_responder_cleanup(&quest, &mut changed);
            assert_eq!(changed, empty);
        }
    }

    #[test]
    fn run_once_cleared_on_quest_dnam_only() {
        let mut quest = rec(b"QUST", vec![(b"DNAM", vec![0x01, 0x11, 40, 0, 0, 0, 0, 0, 0, 0, 0, 0]), (b"DNAM", vec![0x00, 0x01, 0, 0])]);
        assert!(clear_run_once(&mut quest));
        assert_eq!(u16::from_le_bytes([quest.subs[0].data[0], quest.subs[0].data[1]]), 0x1001);
        assert_eq!(quest.subs[0].data[2], 40);
        assert_eq!(quest.subs[1].data, vec![0x00, 0x01, 0, 0]);
        assert!(!clear_run_once(&mut quest), "idempotent");
    }

    /// `RETriggerScript` and `REAliasScript` already spell `REParent` correctly and must not get `Startup()`,
    /// which only exists on `REScript`.
    #[test]
    fn encounter_script_and_main_branch_name_matching() {
        for name in ["rescript", "REScript", "Quests:Storm:Encounters:rescript", "Quests:Burn:Encounters:REScript"] {
            assert!(script_is_encounter_script(name.as_bytes()), "expected {name} in the family");
        }
        for name in ["retriggerscript", "realiasscript", "reparentscript", "RE_SceneSM04Script", "DefaultQuestRemovePlayersScript"] {
            assert!(!script_is_encounter_script(name.as_bytes()), "expected {name} outside the family");
        }
        let edid = |eid: &str| rec(b"SMBN", vec![(b"EDID", [eid.as_bytes(), &[0]].concat())]);
        for eid in ["REMainBranch", "REMainBranchfo76", "remainbranchFO76"] {
            assert!(is_fo76_re_main_branch(&edid(eid)), "expected {eid} to match");
        }
        for eid in ["REMainBranchNukaWorld", "DLC03REMainBranch", "RENormalBranch"] {
            assert!(!is_fo76_re_main_branch(&edid(eid)), "expected {eid} not to match");
        }
        assert!(!is_fo76_re_main_branch(&rec(b"SMBN", Vec::new())));
    }

    #[test]
    fn appalachia_gate_row_shape_and_placement() {
        let or_row = |function_id: u16| {
            let mut bytes = vec![0u8; CTDA_LEN];
            bytes[0] = 0x01;
            bytes[8..10].copy_from_slice(&function_id.to_le_bytes());
            bytes
        };
        let mut branch =
            rec(b"SMBN", vec![(b"CITC", 2u32.to_le_bytes().to_vec()), (b"CTDA", or_row(576)), (b"CTDA", or_row(576)), (b"DNAM", Vec::new())]);
        assert!(prepend_trigger_condition(&mut branch, GET_IN_WORLDSPACE_FUNCTION_ID, 0x0825_DA15, 1.0));
        assert_eq!(sigs(&branch), ["CITC", "CTDA", "CTDA", "CTDA", "DNAM"]);
        let first = &branch.subs[1].data;
        assert_eq!(u16::from_le_bytes([first[8], first[9]]), GET_IN_WORLDSPACE_FUNCTION_ID, "the gate comes first");
        assert_eq!(first[0] & 0x01, 0, "the gate ANDs with the group after it");
        assert_eq!(branch.subs[0].data, 3u32.to_le_bytes());
        let before = branch.clone();
        assert!(!prepend_trigger_condition(&mut branch, GET_IN_WORLDSPACE_FUNCTION_ID, 0x0825_DA15, 1.0), "second pass is a no-op");
        assert_eq!(branch, before);

        let mut branch = rec(b"SMBN", vec![(b"SNAM", vec![0; 4]), (b"CITC", 0u32.to_le_bytes().to_vec()), (b"DNAM", Vec::new())]);
        assert!(prepend_trigger_condition(&mut branch, GET_IN_WORLDSPACE_FUNCTION_ID, 0x0825_DA15, 1.0));
        assert_eq!(sigs(&branch), ["SNAM", "CITC", "CTDA", "DNAM"]);

        let bytes = trigger_condition(GET_IN_WORLDSPACE_FUNCTION_ID, 0x0825_DA15, 1.0);
        assert_eq!(bytes.len(), CTDA_LEN);
        assert_eq!(f32::from_le_bytes(bytes[4..8].try_into().unwrap()), 1.0);
        assert_eq!(u32::from_le_bytes(bytes[12..16].try_into().unwrap()), 0x0825_DA15);
        assert_eq!(u32::from_le_bytes(bytes[20..24].try_into().unwrap()), CTDA_RUN_ON_EVENT_DATA);
        assert_eq!(&bytes[28..32], &[0x52, 0x31, 0x00, 0x00]);
    }
}

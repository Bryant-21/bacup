//! Backs FO76 quest variables in quest text with globals. FO76 objective and log text substitutes
//! `<Variable=Name>` from per-quest variables, which FO4 does not have. Each variable becomes a `GLOB`
//! (`B21_QuestVar_<quest>_<Name>`, short, 0) listed in the quest's `QTGL`, the tag becomes
//! `<Global=EditorID>` in every language, and `B21:QuestVariables` maps the FO76 names to those globals so
//! event scripts can update the displayed value.

use conv_core::error::ConversionError;
use std::collections::BTreeMap;

use conv_codecs::vmad::Value;
use rustc_hash::{FxHashMap, FxHashSet};

use conv_core::converter_ids::{ConverterKey, form};
use conv_core::engine::{Report, RuleFactory, RuleReport, RuleSet};
use conv_core::plugin::{Rec, Sub};
use conv_core::strings::StringTables;
use conv_core::world::{FormKey, World};

use super::quest_script::{Attach, attach, object, property, script, warn};

pub const FACTORY: RuleFactory = RuleFactory { name: "attach_fo76_quest_variables", build };

const SCRIPT: &str = "B21:QuestVariables";
const GLOBAL_EDITOR_ID_PREFIX: &str = "B21_QuestVar_";
const VARIABLE_TAG: &[u8] = b"<Variable=";
const GLOBAL_TAG: &[u8] = b"<Global=";
const TEXT_SIGS: &[[u8; 4]] = &[*b"NNAM", *b"CNAM"];
const QTGL_SUCCESSOR_SIGS: &[[u8; 4]] = &[*b"FLTR", *b"CTDA", *b"NEXT", *b"INDX", *b"QOBJ", *b"ANAM", *b"ALST", *b"ALLS", *b"ALCS"];
const GLOBAL_TYPE_SHORT: u8 = b's';
const GLOB_FORM_VERSION: u16 = 131;

type Texts = Vec<(String, String)>;

struct QuestPlan {
    raw: u32,
    names: Vec<Vec<u8>>,
    moves: Vec<(usize, u32, Texts)>,
}

fn build(run: &conv_core::engine::RunContext<'_>) -> Result<Option<Box<dyn RuleSet>>, ConversionError> {
    let (source_game, target_game) = (run.source_game, run.target_game);
    Ok((source_game == "fo76" && target_game == "fo4").then(|| Box::new(Rules) as Box<dyn RuleSet>))
}

struct Rules;

impl RuleSet for Rules {
    fn run(&self, world: &mut World) -> Report {
        run(world)
    }
}

fn run(world: &mut World) -> Report {
    let name = FACTORY.name;
    let mut report = Report::default();
    let Some(strings) = world.strings() else {
        report.warn(name, format!("{name}:skipped=target_not_localized"));
        return report;
    };
    let languages = strings.language_order();
    let own = world.target.own_index();
    let mut quest_ids: Vec<u32> = world.target_form_ids(b"QUST").into_iter().filter(|raw| raw >> 24 >= own).collect();
    quest_ids.sort_unstable();

    let mut quests = Vec::new();
    let mut in_place = BTreeMap::<u32, Texts>::new();
    let mut claims = FxHashMap::<u32, u32>::default();
    for raw in quest_ids {
        let Some(rec) = world.target_record(raw) else { continue };
        let local = raw & 0x00FF_FFFF;
        let texts: Vec<(usize, u32, Texts)> = rec
            .subs
            .iter()
            .enumerate()
            .filter(|(_, s)| TEXT_SIGS.contains(&s.sig))
            .filter_map(|(index, s)| {
                let id = u32::from_le_bytes(s.data.as_slice().try_into().ok()?);
                (id != 0).then_some((index, id))
            })
            .map(|(index, id)| {
                let texts = languages.iter().filter_map(|l| Some((l.clone(), strings.get(l, id)?.to_string()))).collect();
                (index, id, texts)
            })
            .collect();
        let (names, invalid) = referenced_variables(texts.iter().flat_map(|(_, _, t)| t.iter().map(|(_, text)| text.as_bytes())), local);
        for bad in invalid {
            warn(&mut report, name, local, &format!("invalid_variable_name={}", String::from_utf8_lossy(&bad)));
        }
        if names.is_empty() {
            continue;
        }
        let mut moves = Vec::new();
        for (index, id, texts) in texts {
            let mut changed = false;
            let rewritten: Texts = texts
                .into_iter()
                .map(|(l, text)| match rewrite_variable_tags(text.as_bytes(), local, &names) {
                    Some(new) => {
                        changed = true;
                        (l, String::from_utf8(new).expect("ASCII tags spliced at ASCII boundaries"))
                    }
                    None => (l, text),
                })
                .collect();
            if !changed {
                continue;
            }
            if *claims.entry(id).or_insert(local) != local {
                moves.push((index, id, rewritten));
            } else {
                in_place.insert(id, rewritten);
            }
        }
        quests.push(QuestPlan { raw, names, moves });
    }

    let quest_raws: FxHashSet<u32> = quests.iter().map(|q| q.raw).collect();
    let quest_sources = crate::lowest_sources(world, &quest_raws);

    let mut quest_globals = Vec::with_capacity(quests.len());
    let mut added = 0;
    for quest in &quests {
        let local = quest.raw & 0x00FF_FFFF;
        let quest_identity = match quest_sources.get(&quest.raw) {
            Some(source) => form(world.name(*source), source.local).to_string(),
            None => match world.target_record(quest.raw).and_then(|rec| rec.first(b"EDID").map(|d| String::from_utf8_lossy(d).trim_end_matches(char::from(0)).to_string()).filter(|eid| !eid.is_empty())) {
                Some(eid) => format!("edid:{eid}"),
                None => {
                    report.fail(name, format!("{name}: quest {local:06X} has no source record and no EditorID to key its variable globals by"));
                    return report;
                }
            },
        };
        let mut globals = Vec::with_capacity(quest.names.len());
        for variable in &quest.names {
            let editor_id = global_editor_id(local, variable);
            let synthetic = FormKey { plugin: world.intern(&String::from_utf8_lossy(&editor_id)), local: 1 };
            let identity = format!("{quest_identity}|{}", String::from_utf8_lossy(variable).to_ascii_lowercase());
            let global = match world.allocate_keyed(synthetic, &ConverterKey::new("GLOB.quest_var", identity)) {
                Ok(global) => global,
                Err(error) => {
                    report.fail(name, error.to_string());
                    return report;
                }
            };
            if !world.exists(global).unwrap_or(false) {
                let form_id = world.target_raw(global).expect("allocated in the target");
                world.add(variable_global(form_id, &editor_id));
                added += 1;
            }
            globals.push(global);
        }
        quest_globals.push(globals);
    }

    let moved = if in_place.is_empty() && quests.iter().all(|q| q.moves.is_empty()) {
        vec![Vec::new(); quests.len()]
    } else {
        apply_string_rewrites(world.strings_mut().expect("loaded above"), &in_place, &quests)
    };

    let mut changed = FxHashSet::default();
    for ((quest, globals), moves) in quests.iter().zip(&quest_globals).zip(&moved) {
        let local = quest.raw & 0x00FF_FFFF;
        let Some(mut rec) = world.target_record(quest.raw) else { continue };
        let raw_globals: Vec<u32> = globals.iter().map(|g| world.target_raw(*g).expect("target global")).collect();
        match patch_quest_record(&mut rec, moves, &raw_globals) {
            Ok(true) => {
                changed.insert(quest.raw);
            }
            Ok(false) => {}
            Err(reason) => {
                warn(&mut report, name, local, reason);
                continue;
            }
        }
        let objects = globals.iter().map(|g| object(world, Some(*g))).collect::<Option<Vec<_>>>();
        let Some(objects) = objects else {
            warn(&mut report, name, local, "vmad_encode_failed");
            world.commit(vec![rec]);
            continue;
        };
        let binding = script(
            SCRIPT,
            vec![property("VariableNames", Value::StringArray(quest.names.clone())), property("VariableGlobals", Value::ObjectArray(objects))],
        );
        match attach(&mut rec, binding) {
            Some(Attach::Changed) => {
                changed.insert(quest.raw);
            }
            Some(Attach::AlreadyPresent) => {}
            Some(Attach::Conflict(reason)) => warn(&mut report, name, local, reason),
            None => warn(&mut report, name, local, "quest_vmad_missing"),
        }
        world.commit(vec![rec]);
    }
    let warnings = report.rules.pop().map(|r| r.warnings).unwrap_or_default();
    report.rules.push(RuleReport { rule: name, changed: changed.len(), added, warnings, ..Default::default() });
    report
}

fn apply_string_rewrites(strings: &mut StringTables, in_place: &BTreeMap<u32, Texts>, quests: &[QuestPlan]) -> Vec<Vec<(usize, u32, u32)>> {
    for (id, texts) in in_place {
        write_texts(strings, *id, texts);
    }
    let mut next_id = strings.next_after_max();
    quests
        .iter()
        .map(|quest| {
            let mut moved = FxHashMap::<u32, u32>::default();
            quest
                .moves
                .iter()
                .map(|(index, id, texts)| {
                    let new_id = *moved.entry(*id).or_insert_with(|| {
                        let new_id = next_id;
                        next_id = next_id.saturating_add(1);
                        write_texts(strings, new_id, texts);
                        if let Some(kind) = strings.kind(*id) {
                            strings.set_kind(new_id, kind);
                        }
                        new_id
                    });
                    (*index, *id, new_id)
                })
                .collect()
        })
        .collect()
}

fn write_texts(strings: &mut StringTables, id: u32, texts: &Texts) {
    for (language, text) in texts {
        strings.set(language, id, text.clone());
    }
}

fn patch_quest_record(rec: &mut Rec, moves: &[(usize, u32, u32)], globals: &[u32]) -> Result<bool, &'static str> {
    if rec.subs.is_empty() {
        return Err("quest_subrecords_unavailable");
    }
    let valid = moves.iter().all(|(index, old, _)| {
        rec.subs.get(*index).is_some_and(|s| TEXT_SIGS.contains(&s.sig) && s.data == old.to_le_bytes())
    });
    if !valid {
        return Err("quest_text_subrecord_changed");
    }
    for (index, _, new_id) in moves {
        rec.subs[*index].data = new_id.to_le_bytes().to_vec();
    }
    let listed: FxHashSet<u32> =
        rec.subs.iter().filter(|s| s.sig == *b"QTGL").filter_map(|s| Some(u32::from_le_bytes(s.data.as_slice().try_into().ok()?))).collect();
    let missing: Vec<Sub> =
        globals.iter().filter(|g| !listed.contains(g)).map(|g| Sub { sig: *b"QTGL", data: g.to_le_bytes().to_vec() }).collect();
    let changed = !moves.is_empty() || !missing.is_empty();
    if !missing.is_empty() {
        let at = rec
            .subs
            .iter()
            .rposition(|s| s.sig == *b"QTGL")
            .map(|last| last + 1)
            .or_else(|| rec.subs.iter().position(|s| QTGL_SUCCESSOR_SIGS.contains(&s.sig)))
            .unwrap_or(rec.subs.len());
        rec.subs.splice(at..at, missing);
    }
    Ok(changed)
}

fn tags<'a>(text: &'a [u8], open: &[u8]) -> Vec<(usize, usize, &'a [u8])> {
    let mut found = Vec::new();
    let mut cursor = 0;
    while let Some(start) = text[cursor..].windows(open.len()).position(|w| w.eq_ignore_ascii_case(open)).map(|at| cursor + at) {
        let name_start = start + open.len();
        let Some(length) = text[name_start..].iter().position(|b| *b == b'>') else { break };
        let end = name_start + length + 1;
        found.push((start, end, &text[name_start..end - 1]));
        cursor = end;
    }
    found
}

fn is_valid_variable_name(name: &[u8]) -> bool {
    !name.is_empty() && name.iter().all(|b| b.is_ascii_alphanumeric() || *b == b'_')
}

fn global_editor_id(quest_local: u32, name: &[u8]) -> Vec<u8> {
    let mut id = format!("{GLOBAL_EDITOR_ID_PREFIX}{quest_local:06X}_").into_bytes();
    id.extend_from_slice(name);
    id
}

/// Variable names a quest's text references, sorted case-insensitively (first spelling wins), and the
/// malformed ones.
fn referenced_variables<'a>(texts: impl IntoIterator<Item = &'a [u8]>, quest_local: u32) -> (Vec<Vec<u8>>, Vec<Vec<u8>>) {
    let own_prefix = global_editor_id(quest_local, b"");
    let mut names = BTreeMap::<Vec<u8>, Vec<u8>>::new();
    let mut invalid = BTreeMap::<Vec<u8>, Vec<u8>>::new();
    for text in texts {
        let variables = tags(text, VARIABLE_TAG).into_iter().map(|(_, _, name)| name);
        let own_globals = tags(text, GLOBAL_TAG)
            .into_iter()
            .filter(|(_, _, editor_id)| editor_id.get(..own_prefix.len()).is_some_and(|p| p.eq_ignore_ascii_case(&own_prefix)))
            .map(|(_, _, editor_id)| &editor_id[own_prefix.len()..]);
        for name in variables.chain(own_globals) {
            let target = if is_valid_variable_name(name) { &mut names } else { &mut invalid };
            target.entry(name.to_ascii_lowercase()).or_insert_with(|| name.to_vec());
        }
    }
    (names.into_values().collect(), invalid.into_values().collect())
}

fn rewrite_variable_tags(text: &[u8], quest_local: u32, names: &[Vec<u8>]) -> Option<Vec<u8>> {
    let mut rewritten = Vec::with_capacity(text.len() + 32);
    let mut cursor = 0;
    for (start, end, name) in tags(text, VARIABLE_TAG) {
        let Some(name) = names.iter().find(|known| known.eq_ignore_ascii_case(name)) else { continue };
        rewritten.extend_from_slice(&text[cursor..start]);
        rewritten.extend_from_slice(GLOBAL_TAG);
        rewritten.extend_from_slice(&global_editor_id(quest_local, name));
        rewritten.push(b'>');
        cursor = end;
    }
    (cursor > 0).then(|| {
        rewritten.extend_from_slice(&text[cursor..]);
        rewritten
    })
}

fn variable_global(form_id: u32, editor_id: &[u8]) -> Rec {
    let mut edid = editor_id.to_vec();
    edid.push(0);
    Rec {
        sig: *b"GLOB",
        form_id,
        flags: 0,
        version_control: 0,
        form_version: GLOB_FORM_VERSION,
        version2: 0,
        subs: vec![
            Sub { sig: *b"EDID", data: edid },
            Sub { sig: *b"FNAM", data: vec![GLOBAL_TYPE_SHORT] },
            Sub { sig: *b"FLTV", data: 0f32.to_le_bytes().to_vec() },
        ],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rewrites_known_variables_and_keeps_first_spelling() {
        let (names, invalid) = referenced_variables([&b"<variable=Count> of <Variable=count> <Variable=a b>"[..]], 0x12);
        assert_eq!(names, vec![b"Count".to_vec()]);
        assert_eq!(invalid, vec![b"a b".to_vec()]);
        let out = rewrite_variable_tags(b"x <VARIABLE=count> y", 0x12, &names).unwrap();
        assert_eq!(out, b"x <Global=B21_QuestVar_000012_Count> y");
        let (again, _) = referenced_variables([out.as_slice()], 0x12);
        assert_eq!(again, names);
    }
}

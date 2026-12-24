//! FO76 plan learning.
//!
//! FO76 recipes learned from a plan (`LRNM` LearnedFromPlan, `GNAM` the plan BOOK) are known per player on
//! the server; FO4 has no such state. Each converted recipe plan gets `B21:PlanLearnOnRead`, which sets a
//! `B21_PlanLearned_<book>` global when read, and every recipe it teaches (including the workshop catalog's
//! expanded variants, and condition-only proxies that name the recipe through FO76 condition 853) gains a
//! first `GetGlobalValue(global) == 1` condition. Plan globals start learned (1); a note's global starts
//! learned only when its recipes all stayed vanilla. The Crane radio plan also needs its quest stage. Plans
//! get a readable description.
//!
//! A recipe's `GNAM` can name a note without the IsRecipe flag instead; FO76 teaches it from the note's
//! `DefaultTeachRecipeOnRead` and keeps the note. Its recipes get the same gate on a
//! `B21_RecipeLearned_<note>` global, bound as that script's `Learned` property, and no plan reader.

use conv_core::error::ConversionError;
use rustc_hash::{FxHashMap, FxHashSet};

use conv_codecs::vmad::Script;

use conv_core::converter_ids::{ConverterKey, form};
use conv_core::engine::{RunContext, Report, RuleFactory, RuleSet};
use conv_core::plugin::{Rec, Sub};
use conv_core::strings::Kind;
use conv_core::world::{FormKey, World};

use super::*;

pub const RULE: RuleFactory = RuleFactory { name: NAME, build };
const NAME: &str = "restore_fo76_plan_learning";

const SCRIPT: &str = "B21:PlanLearnOnRead";
const GLOBAL_PREFIX: &str = "B21_PlanLearned_";
const NOTE_SCRIPT: &str = "DefaultTeachRecipeOnRead";
/// Not `GLOBAL_PREFIX`: Tales indexes those globals as plans and reads them without opening the book.
const NOTE_GLOBAL_PREFIX: &str = "B21_RecipeLearned_";
const LEARNED_FROM_PLAN: u32 = 4;
const FO76_BOOK_IS_RECIPE_FLAG: u8 = 0x20;
const FO76_LEARNED_RECIPE_CONDITION: u16 = 853;
const GET_GLOBAL_VALUE: u32 = 74;
const CRANE_PLAN: &[u8] = b"W05_MQ_002P_Radical_Recipe_Workshop_CraneRadioTransmitter";
const CRANE_QUEST: u32 = 0x40F5BE;
const READABLE_TEXT: &str = "Study these plans to learn their recipes.";

fn build(ctx: &RunContext<'_>) -> Result<Option<Box<dyn RuleSet>>, ConversionError> {
    if ctx.source_game != "fo76" || ctx.target_game != "fo4" {
        return Ok(None);
    }
    Ok(Some(Box::new(Plans { order: SchemaOrder::new(ctx.target_game)? })))
}

struct Plans {
    order: SchemaOrder,
}

impl RuleSet for Plans {
    fn run(&self, world: &mut World<'_>) -> Report {
        let mut report = Report::default();
        let Some(source) = world.source.as_ref() else { return report };
        let own = world.plugin_id(&world.target.name).expect("target plugin interned");

        let mut recipes: FxHashMap<FormKey, Rec> = FxHashMap::default();
        let mut expanded: FxHashMap<u32, Vec<FormKey>> = FxHashMap::default();
        for id in world.target_form_ids(b"COBJ") {
            let Some(rec) = world.target_record(id) else { continue };
            if form_key_at(world, &rec, b"CNAM").is_none() {
                continue;
            }
            let fk = world.target_key(id);
            if let Some(parent) = eid_of(&rec).and_then(expanded_parent) {
                expanded.entry(parent).or_default().push(fk);
            }
            recipes.insert(fk, rec);
        }

        let mut by_book: FxHashMap<FormKey, Vec<FormKey>> = FxHashMap::default();
        let mut vanilla_books = FxHashSet::default();
        let mut plan_books: FxHashMap<FormKey, FormKey> = FxHashMap::default();
        let mut condition_links = Vec::new();
        let link = |by_book: &mut FxHashMap<FormKey, Vec<FormKey>>, vanilla: &mut FxHashSet<FormKey>, recipe: FormKey, book: FormKey| {
            if let Some(target) = world.map_source(recipe) {
                if recipes.contains_key(&target) {
                    by_book.entry(book).or_default().push(target);
                } else if target.plugin != own {
                    vanilla.insert(book);
                }
            }
            if let Some(children) = expanded.get(&recipe.local) {
                by_book.entry(book).or_default().extend(children);
            }
        };
        for &id in source.form_ids(b"COBJ") {
            let Some(rec) = source.read(id) else { continue };
            let fk = world.source_key(id);
            let Some(book) = plan_book(world, &rec) else {
                let references: Vec<FormKey> = rec.subs.iter().filter_map(|s| learned_recipe_reference(world, s)).collect();
                if !references.is_empty() {
                    condition_links.push((fk, references));
                }
                continue;
            };
            plan_books.insert(fk, book);
            link(&mut by_book, &mut vanilla_books, fk, book);
        }
        // Condition-only proxy recipes have GNAM but no CNAM; their consumers create the item.
        for (recipe, references) in condition_links {
            let books: FxHashSet<FormKey> = references.iter().filter_map(|fk| plan_books.get(fk).copied()).collect();
            if books.len() > 1 {
                // Multiple plan alternatives need their OR structure, not separate AND gates.
                report.warn(NAME, format!("restore_fo76_plan_learning:{:06X}:multiple_condition_plans", recipe.local));
                continue;
            }
            if let Some(book) = books.into_iter().next() {
                link(&mut by_book, &mut vanilla_books, recipe, book);
            }
        }

        let mut globals: FxHashMap<Vec<u8>, FormKey> = world
            .target_form_ids(b"GLOB")
            .into_iter()
            .filter_map(|id| Some((eid_of(&world.target_record(id)?)?.to_vec(), world.target_key(id))))
            .collect();
        let keys_of = |sig| -> FxHashSet<FormKey> { world.target_form_ids(sig).into_iter().map(|id| world.target_key(id)).collect() };
        let (target_books, target_quests) = (keys_of(b"BOOK"), keys_of(b"QUST"));
        let mut book_ids: Vec<u32> = source.form_ids(b"BOOK").to_vec();
        book_ids.sort_unstable_by_key(|id| id & 0x00FF_FFFF);
        let books: Vec<(FormKey, Option<Rec>)> = book_ids.into_iter().map(|id| (world.source_key(id), source.read(id))).collect();

        let mut changed: Vec<Rec> = Vec::new();
        let mut changed_recipes = FxHashSet::default();
        let mut added: Vec<Rec> = Vec::new();
        let mut unavailable = 0;
        for (source_fk, source_book) in books {
            let Some(target_fk) = world.map_source(source_fk).filter(|fk| target_books.contains(fk)) else { continue };
            let Some(source_book) = source_book else { continue };
            let plan = source_book.first(b"DNAM").and_then(|d| d.first()).is_some_and(|flags| flags & FO76_BOOK_IS_RECIPE_FLAG != 0);
            if !plan && !by_book.contains_key(&source_fk) && !vanilla_books.contains(&source_fk) {
                continue;
            }
            let Some(mut book) = world.target_raw(target_fk).and_then(|id| world.target_record(id)) else { continue };
            if !plan && !teaches_on_read(&book) {
                continue;
            }
            let mut linked = by_book.remove(&source_fk).unwrap_or_default();
            linked.sort_unstable_by_key(|fk| fk.local);
            linked.dedup();
            let crane = eid_of(&source_book) == Some(CRANE_PLAN);
            let read_quest = crane
                .then(|| world.map_source(FormKey { plugin: source_fk.plugin, local: CRANE_QUEST }))
                .flatten()
                .filter(|fk| target_quests.contains(fk));
            let available = (!linked.is_empty() || vanilla_books.contains(&source_fk)) && (!crane || read_quest.is_some());
            let global = if available {
                let eid = format!("{}{:06X}", if plan { GLOBAL_PREFIX } else { NOTE_GLOBAL_PREFIX }, target_fk.local);
                Some(match globals.get(eid.as_bytes()) {
                    Some(fk) => *fk,
                    None => {
                        let synthetic = FormKey { plugin: world.intern(&format!("B21_PlanLearning_{:06X}", source_fk.local)), local: 1 };
                        let stable = ConverterKey::new("GLOB.plan_learned", form(world.name(source_fk), source_fk.local));
                        let key = match world.allocate_keyed(synthetic, &stable) {
                            Ok(key) => key,
                            Err(error) => {
                                report.fail(NAME, error.to_string());
                                return report;
                            }
                        };
                        let id = world.target_raw(key).expect("allocated in the target");
                        let rec = learned_global(id, &eid, plan || linked.is_empty());
                        world.add(rec.clone());
                        added.push(rec);
                        let fk = world.target_key(id);
                        globals.insert(eid.into_bytes(), fk);
                        fk
                    }
                })
            } else {
                unavailable += 1;
                report.warn(NAME, format!("restore_fo76_plan_learning:{:06X}:no_supported_recipe_or_quest", source_fk.local));
                None
            };
            let raw = |fk: FormKey| world.target_raw(fk).expect("plan property resolves in the target");
            let global_raw = global.map(raw);
            let mut properties = Vec::new();
            if let Some(global) = global_raw {
                properties.push(object_property("Learned", global));
            }
            if let Some(quest) = read_quest {
                properties.push(object_property("ReadQuest", raw(quest)));
                properties.push(int_property("PrereqStage", 110));
                properties.push(int_property("StageToSet", 200));
            }
            let script = Script { name: SCRIPT.as_bytes().to_vec(), flags: 0, properties };
            let attached = match global_raw {
                Some(global) if !plan => bind_note_global(&mut book, global),
                _ => attach_script(&mut book, &script, &self.order),
            };
            let mut edited = match attached {
                Attach::Changed => true,
                Attach::AlreadyPresent => false,
                Attach::Conflict => {
                    report.warn(NAME, format!("plan {:06X}: cannot attach {SCRIPT}", target_fk.local));
                    false
                }
            };
            edited |= plan && self.ensure_readable(world, &mut book);
            if edited {
                changed.push(book);
            }
            if let Some(global) = global_raw {
                let condition = learning_condition(global);
                for fk in linked {
                    let recipe = recipes.get_mut(&fk).expect("indexed recipe");
                    if add_learning_condition(recipe, &condition) {
                        changed_recipes.insert(fk);
                    }
                }
            }
        }
        changed.extend(recipes.into_iter().filter(|(fk, _)| changed_recipes.contains(fk)).map(|(_, rec)| rec));
        for rec in &mut changed {
            self.order.reencode(rec);
        }
        report.changed(NAME, changed.len());
        report.added(NAME, added.len());
        world.commit(changed);
        let _ = unavailable;
        report
    }
}

impl Plans {
    fn ensure_readable(&self, world: &mut World, book: &mut Rec) -> bool {
        let Some(strings) = world.strings_mut() else { return false };
        let has_text = book.first(b"DESC").and_then(|d| u32_at(d, 0)).and_then(|id| strings.resolve(id)).is_some_and(|t| !t.trim().is_empty());
        if has_text {
            return false;
        }
        let kind = Kind::for_field(&book.sig, b"DESC");
        let id = strings.id_for_text(READABLE_TEXT, kind).unwrap_or_else(|| strings.allocate(READABLE_TEXT, kind)).to_le_bytes().to_vec();
        match book.subs.iter_mut().find(|s| s.sig == *b"DESC") {
            Some(sub) => sub.data = id,
            None => self.order.insert(book, *b"DESC", id),
        }
        true
    }
}

fn plan_book(world: &World, rec: &Rec) -> Option<FormKey> {
    let learned = rec.first(b"LRNM").filter(|d| (1..=4).contains(&d.len()))?;
    let value = learned.iter().rev().fold(0u32, |acc, b| (acc << 8) | u32::from(*b));
    if value != LEARNED_FROM_PLAN {
        return None;
    }
    rec.first(b"GNAM").and_then(|d| u32_at(d, 0)).map(|raw| world.source_key(raw)).filter(|fk| fk.local != 0)
}

fn teaches_on_read(book: &Rec) -> bool {
    let vmad = book.first(b"VMAD").and_then(|data| fo4_vmad(data, book.sig));
    vmad.is_some_and(|vmad| vmad.scripts.iter().any(|s| s.name.eq_ignore_ascii_case(NOTE_SCRIPT.as_bytes())))
}

fn bind_note_global(book: &mut Rec, global: u32) -> Attach {
    use conv_codecs::Codec;
    let sig = book.sig;
    let Some(sub) = book.subs.iter_mut().find(|s| s.sig == *b"VMAD") else { return Attach::Conflict };
    let Some(mut vmad) = fo4_vmad(&sub.data, sig) else { return Attach::Conflict };
    let Some(script) = vmad.scripts.iter_mut().find(|s| s.name.eq_ignore_ascii_case(NOTE_SCRIPT.as_bytes())) else { return Attach::Conflict };
    let learned = object_property("Learned", global);
    match script.properties.iter_mut().find(|p| p.name == learned.name) {
        Some(existing) if *existing == learned => return Attach::AlreadyPresent,
        Some(existing) => *existing = learned,
        None => script.properties.push(learned),
    }
    sub.data = vmad.encode();
    Attach::Changed
}

fn learned_recipe_reference(world: &World, sub: &Sub) -> Option<FormKey> {
    let data = &sub.data;
    if sub.sig != *b"CTDA"
        || data.len() != 32
        || data[0] & !1 != 0
        || f32::from_le_bytes(data[4..8].try_into().ok()?) != 1.0
        || u16::from_le_bytes(data[8..10].try_into().ok()?) != FO76_LEARNED_RECIPE_CONDITION
    {
        return None;
    }
    let raw = u32_at(data, 12)?;
    let source = world.source.as_ref()?;
    if (raw >> 24) as usize > source.masters.len() {
        return None;
    }
    Some(world.source_key(raw)).filter(|fk| fk.local != 0)
}

pub(super) fn expanded_parent(eid: &[u8]) -> Option<u32> {
    let suffix = std::str::from_utf8(eid.strip_prefix(b"B21_FO76Workshop_")?).ok()?;
    u32::from_str_radix(suffix.split('_').next()?, 16).ok()
}

fn learned_global(form_id: u32, eid: &str, already_available: bool) -> Rec {
    let mut edid = eid.as_bytes().to_vec();
    edid.push(0);
    Rec {
        sig: *b"GLOB",
        form_id,
        flags: 0,
        version_control: 0,
        form_version: 131,
        version2: 0,
        subs: vec![
            Sub { sig: *b"EDID", data: edid },
            Sub { sig: *b"FNAM", data: vec![b'f'] },
            Sub { sig: *b"FLTV", data: (if already_available { 1.0f32 } else { 0.0 }).to_le_bytes().to_vec() },
        ],
    }
}

fn learning_condition(raw_global: u32) -> Sub {
    let mut data = vec![0u8; 32];
    data[4..8].copy_from_slice(&1.0f32.to_le_bytes());
    data[8..12].copy_from_slice(&GET_GLOBAL_VALUE.to_le_bytes());
    data[12..16].copy_from_slice(&raw_global.to_le_bytes());
    data[28..32].copy_from_slice(&(-1i32).to_le_bytes());
    Sub { sig: *b"CTDA", data }
}

/// A separate first AND term cannot become part of an existing OR chain.
fn add_learning_condition(recipe: &mut Rec, condition: &Sub) -> bool {
    if recipe.subs.contains(condition) {
        return false;
    }
    let at = recipe.subs.iter().position(|s| matches!(&s.sig, b"CTDA" | b"CNAM" | b"BNAM" | b"FNAM" | b"INTV")).unwrap_or(recipe.subs.len());
    recipe.subs.insert(at, condition.clone());
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn learning_condition_goes_first_once() {
        let condition = learning_condition(0x0800_0871);
        let mut recipe = Rec {
            sig: *b"COBJ",
            form_id: 1,
            flags: 0,
            version_control: 0,
            form_version: 131,
            version2: 0,
            subs: vec![Sub { sig: *b"EDID", data: b"x\0".to_vec() }, Sub { sig: *b"CNAM", data: vec![1, 0, 0, 0] }],
        };
        assert!(add_learning_condition(&mut recipe, &condition));
        assert_eq!(recipe.subs[1], condition);
        assert!(!add_learning_condition(&mut recipe, &condition));
    }

    #[test]
    fn a_recipe_note_gates_its_recipe_through_its_own_script() {
        use crate::npc_creature::test_plugin::{plugin, rec, sub};
        use conv_codecs::Codec;
        use conv_core::mapper::MapperTable;
        use std::sync::Arc;

        let teach = |recipe: u32| Script { name: NOTE_SCRIPT.as_bytes().to_vec(), flags: 0, properties: vec![object_property("RecipeToTeach", recipe)] };
        let note = || rec(b"BOOK", 0x801, vec![sub(b"VMAD", script_vmad(teach(0x800)).encode())]);
        let source = plugin("SeventySix.esm", &[], &[
            rec(b"COBJ", 0x800, vec![sub(b"LRNM", [4]), sub(b"GNAM", 0x801u32.to_le_bytes())]),
            rec(b"BOOK", 0x801, vec![sub(b"DNAM", [0; 14])]),
        ]);
        let target = plugin("Out.esm", &[], &[rec(b"COBJ", 0x800, vec![sub(b"CNAM", 0x802u32.to_le_bytes())]), note()]);
        let map = [0x800, 0x801].map(|id| (("SeventySix.esm".to_string(), id), ("Out.esm".to_string(), id))).to_vec();
        let mut world = World::new(target, vec![], Some(Arc::new(source))).with_mapper(&MapperTable { map, ..Default::default() });
        let rules = build(&RunContext { source_game: "fo76", target_game: "fo4", ..Default::default() }).unwrap().unwrap();
        rules.run(&mut world);

        let global = world.target_form_ids(b"GLOB")[0];
        assert_eq!(eid_of(&world.target_record(global).unwrap()), Some(b"B21_RecipeLearned_000801".as_slice()));
        assert!(world.target_record(0x800).unwrap().subs.contains(&learning_condition(global)));
        let book = world.target_record(0x801).unwrap();
        let mut learned = teach(0x800);
        learned.properties.push(object_property("Learned", global));
        assert_eq!(fo4_vmad(book.first(b"VMAD").unwrap(), book.sig).unwrap().scripts, [learned]);
        assert_eq!(rules.run(&mut world).total_changed(), 0);
    }
}

//! FO76 world-object scrapping for Tales (`CampScrap/<plugin>.json`).
//!
//! FO76 marks a base deletable with the PRPS actor value WorkshopCanBeDeleted_NEW (4EE05C),
//! falling back to the older WorkshopCanBeDeleted_OLD (017AAC); NEW wins when present. Each
//! deletable base borrows an FO4 scrap recipe, best evidence first: the FO4 base with the same
//! object id and type whose EditorID or model agrees, the same EditorID, the same model, a close
//! name, a class rule, and finally a generic junk recipe.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

use indexmap::IndexMap;
use serde_json::{Map, Value, json};

use super::source::*;
use crate::system::target_masters::{MasterSearch, resolve_official_target_master_paths};

pub const FEATURE: &str = "CampScrap";
const VERSION: i64 = 1;

const CAN_BE_DELETED_NEW: u32 = 0x4EE05C;
const CAN_BE_DELETED_OLD: u32 = 0x017AAC;
const SCRAP_FILTER: (&str, u32) = ("fallout4.esm", 0x106D8F); // WorkshopRecipeFilterScrap

/// A name match must cover this share of both names' token weight; the higher bar outranks the class rules.
const CONFIDENT_SIMILARITY: f64 = 0.45;
const LOOSE_SIMILARITY: f64 = 0.25;

/// FO76 kit, location and condition words that say nothing about what an object is made of.
const STOP_WORDS: &str = "
dlc fo76 static stat burn score cheap dirty dirt postwar prewar copy clean intact
damaged destroyed rusty rusted weathered nocollision nocol small large med default temp test zzz zzzz zzzzz nophys
havok phys ash toxic player house playerhouse ruin pitt mtn rem mtnrem crater swamp mud sand dry scum storm xpd
xpdac atx moon wendigo colossus gorge junkyard workshop scrap scrappable scrapable obstacle clutter assorted group
alt nochunks chunks kit dckit green blue red white black yellow brkn broke broken open closed empty full filled set
light sit lay npc the and with bare
";

/// Class rules, first hit wins: FO4 recipe EditorID -> words in the FO76 EditorID or model name.
const CLASS_RULES: [(&str, &str); 15] = [
    ("workshop_co_ScrapCars", "car cars sedan coupe wagon stationwagon pickup truck van bus limousine apc jeep vehicle carframe firetruck taxi ambulance towtruck loader tractor"),
    ("workshop_co_ScrapRowboat01", "boat rowboat jetboat canoe"),
    ("workshop_co_ScrapTricycle01", "bicycle unicycle tricycle bike"),
    ("workshop_co_ScrapCartWheeled", "cart trolley wheelbarrow"),
    ("workshop_co_ScrapTirePile", "tire tires"),
    ("workshop_co_ScrapMattress", "mattress sleeping bedroll"),
    ("workshop_co_ScrapRadio", "television radio"),
    ("workshop_co_ScrapMetal02", "fence fencing railing guardrail rail"),
    ("workshop_co_ScrapWoodCrates", "crate crates"),
    ("workshop_co_ScrapFurnitureWood", "table desk counter bench shelf"),
    ("workshop_co_ScrapWood04", "plywood wood wooden shack plank planks pallet lumber board boards"),
    ("workshop_co_ScrapCastleRubble", "rubble concrete cinder cinderblock brick column pillar"),
    ("workshop_co_ScrapMetal08", "girder girders beam beams"),
    ("workshop_co_ScrapBush", "flora plant bush shrub"),
    ("workshop_co_ScrapMetalVerySmall", "trash trashbin trashcan junk debris garbage pile"),
];
const FALLBACK_RECIPE: &str = "workshop_co_ScrapMetalVerySmall";

type Key = (String, u32); // (lowercased plugin, object id)

#[derive(Clone, Debug)]
pub struct SourceObject {
    pub raw: u32,
    pub editor_id: String,
    pub model: String,
}

#[derive(Clone, Debug)]
pub struct TargetBase {
    pub key: Key,
    pub signature: String,
    pub editor_id: String,
    pub model: String,
}

/// FO4 bases a scrap recipe creates, and every scrap recipe by EditorID (lowercased).
pub struct ScrapTargets {
    pub recipe_of: IndexMap<Key, Key>,
    pub bases: HashMap<Key, TargetBase>,
    pub recipes_by_editor_id: HashMap<String, Key>,
    /// lowercased -> as the load order spells it
    pub plugin_names: HashMap<String, String>,
}

/// FO76 PRPS rows are (actor value, value, curve table), 12 bytes each.
pub fn can_be_deleted(prps: &[u8]) -> bool {
    let mut values: HashMap<u32, f32> = HashMap::new();
    for row in prps.chunks_exact(12) {
        values.insert(try_u32_at(row, 0).unwrap(), try_f32_at(row, 4).unwrap());
    }
    values.get(&CAN_BE_DELETED_NEW).or_else(|| values.get(&CAN_BE_DELETED_OLD)).is_some_and(|&value| value > 0.0)
}

/// `re.findall(r"[A-Z]+(?![a-z])|[A-Z]?[a-z]+|[0-9]+", stem)` without lookahead.
fn camel_parts(stem: &str) -> Vec<String> {
    let bytes: Vec<char> = stem.chars().collect();
    let upper = |c: char| c.is_ascii_uppercase();
    let lower = |c: char| c.is_ascii_lowercase();
    let mut parts = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        let mut end = None;
        if upper(bytes[at]) {
            let mut run = at;
            while run < bytes.len() && upper(bytes[run]) {
                run += 1;
            }
            if run == bytes.len() || !lower(bytes[run]) {
                end = Some(run);
            } else if run - at >= 2 {
                end = Some(run - 1);
            }
        }
        if end.is_none() {
            let mut cursor = at;
            if upper(bytes[cursor]) {
                cursor += 1;
            }
            if cursor < bytes.len() && lower(bytes[cursor]) {
                while cursor < bytes.len() && lower(bytes[cursor]) {
                    cursor += 1;
                }
                end = Some(cursor);
            }
        }
        if end.is_none() && bytes[at].is_ascii_digit() {
            let mut cursor = at;
            while cursor < bytes.len() && bytes[cursor].is_ascii_digit() {
                cursor += 1;
            }
            end = Some(cursor);
        }
        match end {
            Some(end) => {
                parts.push(bytes[at..end].iter().collect());
                at = end;
            }
            None => at += 1,
        }
    }
    parts
}

pub fn tokens(names: &[&str], stop_words: &HashSet<&str>) -> std::collections::BTreeSet<String> {
    let mut out = std::collections::BTreeSet::new();
    for name in names {
        let slashed = name.replace('\\', "/");
        let file = slashed.rsplit('/').next().unwrap_or("");
        let stem = file.rsplit_once('.').map_or(file, |(head, _)| head);
        for part in camel_parts(stem) {
            let word = part.to_lowercase();
            if !word.bytes().all(|b| b.is_ascii_digit()) && word.chars().count() >= 3 && !stop_words.contains(word.as_str()) {
                out.insert(word);
            }
        }
    }
    out
}

fn editor_id_key(text: &str) -> String {
    let lowered = text.to_lowercase();
    lowered.strip_suffix("fo76").unwrap_or(&lowered).to_string()
}

fn model_key(text: &str) -> String {
    text.to_lowercase().replace('/', "\\")
}

pub struct RecipeMatcher<'a> {
    targets: &'a ScrapTargets,
    by_editor_id: HashMap<String, &'a TargetBase>,
    by_model: HashMap<String, &'a TargetBase>,
    words: IndexMap<Key, std::collections::BTreeSet<String>>,
    unseen_weight: f64,
    weight: HashMap<String, f64>,
    rules: Vec<(Option<Key>, HashSet<&'static str>)>,
    fallback: Option<Key>,
    stop_words: HashSet<&'static str>,
}

impl<'a> RecipeMatcher<'a> {
    pub fn new(targets: &'a ScrapTargets) -> Self {
        let stop_words: HashSet<&'static str> = STOP_WORDS.split_whitespace().collect();
        let scrappable: Vec<&TargetBase> = targets.recipe_of.keys().filter_map(|key| targets.bases.get(key)).collect();
        let mut by_editor_id = HashMap::new();
        let mut by_model = HashMap::new();
        for base in &scrappable {
            by_editor_id.entry(editor_id_key(&base.editor_id)).or_insert(*base);
            by_model.entry(model_key(&base.model)).or_insert(*base);
        }
        let words: IndexMap<Key, _> =
            scrappable.iter().map(|base| (base.key.clone(), tokens(&[&base.editor_id, &base.model], &stop_words))).collect();
        let mut counts: HashMap<&str, usize> = HashMap::new();
        for set in words.values() {
            for word in set {
                *counts.entry(word).or_default() += 1;
            }
        }
        let total = words.len();
        let unseen_weight = (total.max(1) as f64).ln();
        let weight = counts.iter().map(|(word, &count)| (word.to_string(), (total as f64 / count as f64).ln())).collect();
        let rules = CLASS_RULES
            .iter()
            .map(|(recipe, class_words)| {
                (targets.recipes_by_editor_id.get(&recipe.to_lowercase()).cloned(), class_words.split_whitespace().collect())
            })
            .collect();
        let fallback = targets.recipes_by_editor_id.get(&FALLBACK_RECIPE.to_lowercase()).cloned();
        Self { targets, by_editor_id, by_model, words, unseen_weight, weight, rules, fallback, stop_words }
    }

    /// (recipe key, how it was found), or None when no recipe is available at all.
    pub fn matches(&self, item: &SourceObject, signature: &str) -> Option<(Key, &'static str)> {
        let recipe_of = &self.targets.recipe_of;
        let same = self.targets.bases.get(&("fallout4.esm".to_string(), item.raw & 0xFF_FFFF));
        if let Some(same) = same
            && recipe_of.contains_key(&same.key)
            && same.signature == signature
            && (editor_id_key(&same.editor_id) == editor_id_key(&item.editor_id) || model_key(&same.model) == model_key(&item.model))
        {
            return Some((recipe_of[&same.key].clone(), "id"));
        }
        if let Some(base) = self.by_editor_id.get(&editor_id_key(&item.editor_id)) {
            return Some((recipe_of[&base.key].clone(), "editor_id"));
        }
        if !item.model.is_empty()
            && let Some(base) = self.by_model.get(&model_key(&item.model))
        {
            return Some((recipe_of[&base.key].clone(), "model"));
        }
        let words = tokens(&[&item.editor_id, &item.model], &self.stop_words);
        let (best, score) = self.closest(&words);
        if score >= CONFIDENT_SIMILARITY {
            return Some((recipe_of[best.unwrap()].clone(), "similar"));
        }
        for (recipe, rule_words) in &self.rules {
            if let Some(recipe) = recipe
                && words.iter().any(|word| rule_words.contains(word.as_str()))
            {
                return Some((recipe.clone(), "class"));
            }
        }
        if score >= LOOSE_SIMILARITY {
            return Some((recipe_of[best.unwrap()].clone(), "similar"));
        }
        self.fallback.clone().map(|recipe| (recipe, "fallback"))
    }

    fn closest(&self, words: &std::collections::BTreeSet<String>) -> (Option<&Key>, f64) {
        let (mut best, mut score) = (None, 0.0);
        for (key, other) in &self.words {
            let mut shared = words.intersection(other).peekable();
            if shared.peek().is_none() {
                continue;
            }
            let total: f64 = words.union(other).map(|word| self.weight.get(word).copied().unwrap_or(self.unseen_weight)).sum();
            let value: f64 = shared.map(|word| self.weight[word]).sum::<f64>() / total;
            if value > score {
                best = Some(key);
                score = value;
            }
        }
        (best, score)
    }
}

fn text(subrecords: &[(String, Vec<u8>)], signature: &str) -> String {
    subrecords
        .iter()
        .find(|(name, _)| name == signature)
        .map(|(_, data)| {
            let end = data.iter().rposition(|&byte| byte != 0).map_or(0, |at| at + 1);
            data[..end].iter().map(|&byte| byte as char).collect()
        })
        .unwrap_or_default()
}

pub fn read_source(handle: &Plugin) -> Result<Vec<(SourceObject, String)>> {
    let mut objects = Vec::new();
    for raw in handle.ids_with_subrecords(&["PRPS"])? {
        let subrecords = handle.subrecords(raw)?;
        let prps = subrecords.iter().find(|(name, _)| name == "PRPS").map(|(_, data)| data.as_slice()).unwrap_or(&[]);
        if can_be_deleted(prps) {
            let object = SourceObject { raw, editor_id: text(&subrecords, "EDID"), model: text(&subrecords, "MODL") };
            objects.push(object);
        }
    }
    let ids: Vec<_> = objects.iter().map(|object| object.raw).collect();
    let signatures = handle.record_signatures(&ids)?;
    handle.release_index();
    Ok(objects.into_iter().map(|object| {
        let signature = signatures.get(&object.raw).cloned().unwrap_or_default();
        (object, signature)
    }).collect())
}

pub fn read_targets(plugins: &[PathBuf], open_target: OpenTarget) -> Result<ScrapTargets> {
    let mut bases: HashMap<Key, TargetBase> = HashMap::new();
    let mut lists: HashMap<Key, Vec<Key>> = HashMap::new();
    let mut recipes: Vec<(Key, String, Key)> = Vec::new();
    for path in plugins {
        let handle = open_target(path)?;
        let masters = handle.masters()?;
        let plugin_name = file_name(path);
        let key = |raw: u32| -> Key {
            let owner = masters.get((raw >> 24) as usize).unwrap_or(&plugin_name);
            (owner.to_lowercase(), raw & 0xFF_FFFF)
        };
        let mut signatures: HashMap<u32, String> = HashMap::new();
        for (_, row_editor_id, row_signature, _, row_raw) in handle.index_rows_of(None)? {
            signatures.insert(row_raw, row_signature.clone());
            if row_signature != "FLST" && row_signature != "COBJ" {
                continue;
            }
            let rows = handle.subrecords(row_raw)?;
            if row_signature == "FLST" {
                let members = rows.iter().filter(|(name, _)| name == "LNAM").filter_map(|(_, data)| try_u32_at(data, 0)).map(key).collect();
                lists.insert(key(row_raw), members);
                continue;
            }
            let filters = rows.iter().find(|(name, _)| name == "FNAM").map(|(_, data)| data.as_slice()).unwrap_or(&[]);
            let created = rows.iter().find(|(name, data)| name == "CNAM" && data.len() == 4).map(|(_, data)| try_u32_at(data, 0).unwrap());
            if let Some(created) = created {
                let scrap_filter = (SCRAP_FILTER.0.to_string(), SCRAP_FILTER.1);
                if filters.chunks_exact(4).any(|chunk| key(try_u32_at(chunk, 0).unwrap()) == scrap_filter) {
                    recipes.push((key(row_raw), row_editor_id.clone(), key(created)));
                }
            }
        }
        for raw in handle.ids_with_subrecords(&["MODL"])? {
            let rows = handle.subrecords(raw)?;
            let base_key = key(raw);
            bases.insert(
                base_key.clone(),
                TargetBase {
                    key: base_key,
                    signature: signatures.get(&raw).cloned().unwrap_or_default(),
                    editor_id: text(&rows, "EDID"),
                    model: text(&rows, "MODL"),
                },
            );
        }
        handle.release_index();
    }
    let mut recipe_of: IndexMap<Key, Key> = IndexMap::new();
    for (recipe, _, created) in &recipes {
        let members = lists.get(created).cloned().unwrap_or_else(|| vec![created.clone()]);
        for base in members {
            recipe_of.entry(base).or_insert_with(|| recipe.clone());
        }
    }
    let recipes_by_editor_id = recipes.iter().map(|(recipe, editor_id, _)| (editor_id.to_lowercase(), recipe.clone())).collect();
    let plugin_names = plugins.iter().map(|path| (file_name(path).to_lowercase(), file_name(path))).collect();
    Ok(ScrapTargets { recipe_of, bases, recipes_by_editor_id, plugin_names })
}

pub fn build_document(
    source_plugin: &str,
    masters: &[String],
    objects: &[(SourceObject, String)],
    targets: &ScrapTargets,
) -> (Value, BTreeMap<&'static str, usize>) {
    let matcher = RecipeMatcher::new(targets);
    let mut entries = Map::new();
    let mut tiers: BTreeMap<&'static str, usize> = BTreeMap::new();
    let mut ordered: Vec<&(SourceObject, String)> = objects.iter().collect();
    ordered.sort_by_key(|pair| pair.0.raw);
    for (item, signature) in ordered {
        let Some(((plugin, object_id), tier)) = matcher.matches(item, signature) else {
            *tiers.entry("unmatched").or_default() += 1;
            continue;
        };
        let owner = masters.get((item.raw >> 24) as usize).map_or(source_plugin, String::as_str);
        let recipe_plugin = targets.plugin_names.get(&plugin).unwrap_or(&plugin);
        entries.insert(
            form_key(owner, item.raw & 0xFF_FFFF),
            json!({"recipe": form_key(recipe_plugin, object_id), "match": tier}),
        );
        *tiers.entry(tier).or_default() += 1;
    }
    (json!({"version": VERSION, "settings": {}, "objects": entries}), tiers)
}

pub struct ScrapSummary {
    pub path: PathBuf,
    pub objects: usize,
    pub tiers: BTreeMap<&'static str, usize>,
    pub missing_masters: Vec<String>,
}

pub fn emit_camp_scrap(handle: &Plugin, target_data_dir: &Path, output_mod: &Path, open_target: OpenTarget) -> Result<ScrapSummary> {
    let search = MasterSearch { target_data_dir: Some(target_data_dir), ..Default::default() };
    let (paths, missing_masters) = resolve_official_target_master_paths("fo4", &search);
    let targets = read_targets(&paths, open_target)?;
    let objects = read_source(handle)?;
    let masters = handle.masters()?;
    let name = handle.file_name.clone();
    let (document, tiers) = build_document(&name, &masters, &objects, &targets);
    let path = write_document(FEATURE, &name, &object(document.clone()), output_mod)?;
    Ok(ScrapSummary { path, objects: document["objects"].as_object().map_or(0, Map::len), tiers, missing_masters })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalogs::golden;

    fn stop() -> HashSet<&'static str> {
        STOP_WORDS.split_whitespace().collect()
    }

    #[test]
    fn tokens_drop_digits_short_words_and_stop_words() {
        let words: Vec<_> = tokens(&["Meshes/Props/DirtyCarWreck01.nif", "ab"], &stop()).into_iter().collect();
        assert_eq!(words, ["car", "wreck"]);
    }

    #[test]
    fn deleted_flag_prefers_new_actor_value() {
        let row = |actor_value: u32, value: f32| [actor_value.to_le_bytes(), value.to_le_bytes(), 0u32.to_le_bytes()].concat();
        assert!(can_be_deleted(&row(CAN_BE_DELETED_OLD, 1.0)));
        assert!(!can_be_deleted(&[row(CAN_BE_DELETED_OLD, 1.0), row(CAN_BE_DELETED_NEW, 0.0)].concat()));
        assert!(!can_be_deleted(&[]));
    }

    #[test]
    fn matches_baseline_on_fo76_source() {
        let Some(inputs) = golden::inputs() else { return };
        let out = tempfile::tempdir().unwrap();
        emit_camp_scrap(&Plugin::load(&inputs.source, "fo76").unwrap(), &inputs.fo4_data, out.path(), &open_target).unwrap();
        golden::assert_matches("camp_scrap", out.path(), FEATURE, "SeventySix.esm");
    }
}

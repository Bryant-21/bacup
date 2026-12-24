//! FO76 workshop build menu.
//!
//! The FO76 workshop catalog (`misc/workshop/workshop.json` in the extracted FO76 data) places every
//! buildable recipe in a main category and one or more sub-categories. FO4 builds the menu from the recipe's
//! workbench keyword (`BNAM`), its category keywords (`FNAM`, which must be recipe-filter keywords, `TNAM` 9)
//! and its priority (`INTV`). Each catalogued recipe gets the FO4 bench of its main category, its catalog
//! categories and its catalog position.
//!
//! A recipe that creates a leveled list or form list of buildables becomes one recipe per member (the first
//! keeps the original record, the rest are new COBJs). One that creates a pack-in builds its main piece (see
//! [`packins`](super::packins)). A recipe whose created object FO4 cannot build is hidden: its `BNAM`/`FNAM` go, its created object stays.

use conv_core::error::ConversionError;
use std::path::Path;

use rustc_hash::{FxHashMap, FxHashSet};
use serde::Deserialize;

use conv_core::engine::{RunContext, Report, RuleFactory, RuleSet};
use conv_core::plugin::{Rec, Sig, Sub};
use conv_core::converter_ids::{ConverterKey, form};
use conv_core::world::{FormKey, World};

use super::packins::{PKIN, Packin, StorageCells};
use super::*;

pub const RULE: RuleFactory = RuleFactory { name: NAME, build };
const NAME: &str = "apply_fo76_workshop_catalog";

const WORKSHOP_CATALOG_PATH: &str = "misc/workshop/workshop.json";
const RECIPE_FILTER_KEYWORD_TYPE: u32 = 9;
const SYNTHETIC_RECIPE_PLUGIN: &str = "B21_FO76WorkshopSynthetic";
pub(super) const VARIANT_RECIPE_EDITOR_ID_PREFIX: &str = "B21_FO76Workshop_";
const RECIPE_PRIORITY_STRIDE: u32 = 192;
const FO4_WORKSHOP_CRAFTING_CHEMS_RECIPE: u32 = 0x134438;
const FO4_WORKSHOP_CRAFTING_POWER_ARMOR_RECIPE: u32 = 0x1649A7;

const COBJ: Sig = *b"COBJ";
const KYWD: Sig = *b"KYWD";

fn build(ctx: &RunContext<'_>) -> Result<Option<Box<dyn RuleSet>>, ConversionError> {
    if !ctx.whole_plugin || ctx.source_game != "fo76" || ctx.target_game != "fo4" {
        return Ok(None);
    }
    let catalog = match ctx.source_extracted_dir.map(|dir| dir.join(WORKSHOP_CATALOG_PATH)) {
        None => Err(ConversionError::InvalidData("source_extracted_dir is not configured".to_string())),
        Some(path) if !source_vfs::is_file(&path) => Err(ConversionError::Missing(format!("{} does not exist", path.display()))),
        Some(path) => Ok(load_catalog(&path)?),
    };
    let created_object_targets = formlink_targets(ctx.target_game, &COBJ, b"CNAM")?;
    Ok(Some(Box::new(Catalog { catalog, created_object_targets, order: SchemaOrder::new(ctx.target_game)? })))
}

struct Catalog {
    catalog: Result<WorkshopCatalog, ConversionError>,
    created_object_targets: Vec<String>,
    order: SchemaOrder,
}

#[derive(Deserialize)]
struct CatalogCategory {
    #[serde(rename = "CategoryKeyword")]
    category_keyword: CatalogForm,
    #[serde(rename = "SubCategories")]
    subcategories: Vec<CatalogSubcategory>,
}

#[derive(Deserialize)]
struct CatalogSubcategory {
    #[serde(rename = "CategoryKeyword")]
    category_keyword: CatalogForm,
    #[serde(rename = "Recipes")]
    recipes: Vec<CatalogForm>,
}

#[derive(Deserialize)]
struct CatalogForm {
    #[serde(rename = "FormEditorID")]
    editor_id: String,
    #[serde(rename = "FormID")]
    form_id: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct RecipePlacement {
    category_ids: Vec<u32>,
    workbench_id: u32,
    priority: u16,
}

#[derive(Default)]
struct WorkshopCatalog {
    category_ids: FxHashSet<u32>,
    recipes: FxHashMap<u32, RecipePlacement>,
}

pub(super) fn catalogued_recipes(ctx: &RunContext<'_>) -> FxHashSet<u32> {
    if !ctx.whole_plugin || ctx.source_game != "fo76" || ctx.target_game != "fo4" {
        return FxHashSet::default();
    }
    ctx.source_extracted_dir
        .map(|dir| dir.join(WORKSHOP_CATALOG_PATH))
        .filter(|path| source_vfs::is_file(path))
        .and_then(|path| load_catalog(&path).ok())
        .map(|catalog| catalog.recipes.into_keys().collect())
        .unwrap_or_default()
}

fn load_catalog(path: &Path) -> Result<WorkshopCatalog, ConversionError> {
    let bytes = source_vfs::read(path).map_err(|e| ConversionError::context(format!("failed to read workshop catalog {}: {e}", path.display()), e))?;
    parse_catalog(&bytes)
}

fn parse_catalog(bytes: &[u8]) -> Result<WorkshopCatalog, ConversionError> {
    let categories: Vec<CatalogCategory> =
        serde_json::from_slice(bytes).map_err(|e| ConversionError::context(format!("invalid workshop catalog: {e}"), e))?;
    let mut catalog = WorkshopCatalog::default();
    for main in categories {
        let Some(workbench_id) = workbench_for_main_category(&main.category_keyword.editor_id) else {
            continue;
        };
        catalog.category_ids.insert(main.category_keyword.form_id);
        for subcategory in main.subcategories {
            let category_id = subcategory.category_keyword.form_id;
            catalog.category_ids.insert(category_id);
            for (index, recipe) in subcategory.recipes.into_iter().enumerate() {
                let priority = u16::try_from(index + 1).unwrap_or(u16::MAX);
                let recipe_workbench_id = match recipe.form_id {
                    FO4_WORKSHOP_CRAFTING_CHEMS_RECIPE | FO4_WORKSHOP_CRAFTING_POWER_ARMOR_RECIPE => {
                        FO4_WORKSHOP_WORKBENCH_CRAFTING
                    }
                    _ => workbench_id,
                };
                let placement = catalog.recipes.entry(recipe.form_id).or_insert_with(|| RecipePlacement {
                    category_ids: Vec::new(),
                    workbench_id: recipe_workbench_id,
                    priority,
                });
                if !placement.category_ids.contains(&category_id) {
                    placement.category_ids.push(category_id);
                }
                placement.priority = placement.priority.min(priority);
            }
        }
    }
    Ok(catalog)
}

fn workbench_for_main_category(editor_id: &str) -> Option<u32> {
    match editor_id {
        "Workshop2_MainCategory_Quest"
        | "Workshop2_MainCategory_CAMP"
        | "Workshop2_MainCategory_Defense"
        | "Workshop2_MainCategory_Resources"
        | "Workshop2_MainCategory_Structure"
        | "Workshop2_MainCategory_Wallpapers" => Some(FO4_WORKSHOP_WORKBENCH_EXTERIOR),
        "Workshop2_MainCategory_Power" | "Workshop2_MainCategory_Lights" => Some(FO4_WORKSHOP_WORKBENCH_POWER),
        "Workshop2_MainCategory_Utility" => Some(FO4_WORKSHOP_WORKBENCH_CRAFTING),
        "Workshop2_MainCategory_Furniture" | "Workshop2_MainCategory_Storage" => Some(FO4_WORKSHOP_WORKBENCH_FURNITURE),
        "Workshop2_MainCategory_Decorations" | "Workshop2_MainCategory_WallDecor" => {
            Some(FO4_WORKSHOP_WORKBENCH_DECORATIONS)
        }
        "Workshop2_MainCategory_Dwellers" => Some(FO4_WORKSHOP_WORKBENCH_SETTLEMENT),
        _ => None,
    }
}

enum Resolution {
    Direct(FormKey),
    Variants(Vec<FormKey>),
    Unsupported,
}

#[derive(Default)]
struct Tally {
    decode_errors: u32,
    unsupported_types: FxHashMap<Sig, u32>,
    /// Pack-ins the build menu creates, by the main piece that carries their script.
    packins: FxHashMap<FormKey, Packin>,
}

impl RuleSet for Catalog {
    fn run(&self, world: &mut World<'_>) -> Report {
        let mut report = Report::default();
        let catalog = match &self.catalog {
            Ok(catalog) => catalog,
            Err(reason) => {
                report.warn(NAME, format!("apply_fo76_workshop_catalog:catalog_unavailable:{reason}"));
                return report;
            }
        };

        let by_local = |sig: &Sig| -> FxHashMap<u32, u32> {
            world.target_form_ids(sig).into_iter().map(|raw| (raw & 0x00FF_FFFF, raw)).collect()
        };
        let category_raw: FxHashMap<u32, u32> =
            by_local(&KYWD).into_iter().filter(|(local, _)| catalog.category_ids.contains(local)).collect();
        let cobj_raw: FxHashMap<u32, u32> =
            by_local(&COBJ).into_iter().filter(|(local, _)| catalog.recipes.contains_key(local)).collect();

        let mut changed: Vec<Rec> = Vec::new();
        let mut tally = Tally::default();
        for &raw in category_raw.values() {
            match world.target_record(raw) {
                Some(mut rec) => {
                    if set_scalar(&mut rec, *b"TNAM", RECIPE_FILTER_KEYWORD_TYPE) {
                        changed.push(rec);
                    }
                }
                None => tally.decode_errors += 1,
            }
        }

        let cells = world.source.as_ref().map(|source| StorageCells::read(source));
        let own = world.plugin_id(&world.target.name).expect("target plugin interned");
        let mut added: Vec<Rec> = Vec::new();
        let mut expansions: FxHashMap<FormKey, Vec<FormKey>> = FxHashMap::default();
        let (mut expanded_recipes, mut hidden_recipes) = (0u32, 0u32);
        let mut recipe_ids: Vec<u32> = catalog.recipes.keys().copied().collect();
        recipe_ids.sort_unstable();
        for recipe_id in recipe_ids {
            let placement = &catalog.recipes[&recipe_id];
            let Some(&recipe_raw) = cobj_raw.get(&recipe_id) else { continue };
            let categories: Vec<u32> =
                placement.category_ids.iter().filter_map(|id| category_raw.get(id).copied()).collect();
            if categories.is_empty() {
                continue;
            }
            let Some(mut record) = world.target_record(recipe_raw) else {
                tally.decode_errors += 1;
                continue;
            };
            let workbench = fo4_key(world, placement.workbench_id).and_then(|fk| world.target_raw(fk));
            let Some(created) = form_key_at(world, &record, b"CNAM") else { continue };
            let mut visiting = FxHashSet::default();
            let variants = match self.resolve(world, cells.as_ref(), created, own, &mut expansions, &mut visiting, &mut tally) {
                Resolution::Direct(fk) => vec![fk],
                Resolution::Variants(variants) => {
                    if !variants.is_empty() {
                        expanded_recipes += 1;
                    }
                    variants
                }
                Resolution::Unsupported => Vec::new(),
            };
            if variants.is_empty() {
                if disable_recipe(&mut record) {
                    changed.push(record);
                }
                hidden_recipes += 1;
                continue;
            }

            let base = record.clone();
            for (variant_index, variant) in variants.into_iter().enumerate() {
                let priority = expanded_recipe_priority(placement.priority, variant_index);
                let variant_raw = world.target_raw(variant).expect("variant resolves in the target");
                if variant_index == 0 {
                    let mut edited = set_form_id(&mut record, *b"CNAM", variant_raw);
                    edited |= normalize_recipe(&mut record, workbench, &categories, priority);
                    if edited {
                        changed.push(record.clone());
                    }
                    continue;
                }
                let mut child = base.clone();
                let synthetic = format!("{SYNTHETIC_RECIPE_PLUGIN}_{recipe_id:06X}_{:06X}_{variant_index:03}", variant.local);
                let synthetic = FormKey { plugin: world.intern(&synthetic), local: 1 };
                // The recipe COBJ keeps its FO76 id; the variant is the record the recipe builds.
                let stable = ConverterKey::new(
                    "COBJ.workshop_variant",
                    format_args!("{}|{}", form(&world.target.name, recipe_id), form(world.name(variant), variant.local)),
                );
                let key = match world.allocate_keyed(synthetic, &stable) {
                    Ok(key) => key,
                    Err(error) => {
                        report.fail(NAME, error.to_string());
                        return report;
                    }
                };
                child.form_id = world.target_raw(key).expect("allocated in the target");
                set_editor_id(
                    &mut child,
                    &format!("{VARIANT_RECIPE_EDITOR_ID_PREFIX}{recipe_id:06X}_{:06X}_{variant_index:03}", variant.local),
                );
                set_form_id(&mut child, *b"CNAM", variant_raw);
                normalize_recipe(&mut child, workbench, &categories, priority);
                self.order.reencode(&mut child);
                world.add(child.clone());
                added.push(child);
            }
        }
        let mut packins: Vec<(FormKey, Packin)> = tally.packins.drain().collect();
        packins.sort_by_key(|(main, _)| main.local);
        for (main, packin) in packins {
            let attached = world.target_raw(main).and_then(|raw| world.target_record(raw)).zip(packin.script(world)).and_then(|(mut rec, script)| {
                (attach_script(&mut rec, &script, &self.order) == Attach::Changed).then_some(rec)
            });
            match attached {
                Some(rec) => changed.push(rec),
                None => report.warn(NAME, format!("apply_fo76_workshop_catalog:packin_script:{:06X}", main.local)),
            }
        }
        for rec in &mut changed {
            self.order.reencode(rec);
        }
        let changed_count = changed.len();
        world.commit(changed);
        report.changed(NAME, changed_count);
        report.added(NAME, added.len());
        let missing_categories = catalog.category_ids.len().saturating_sub(category_raw.len());
        let missing_recipes = catalog.recipes.len().saturating_sub(cobj_raw.len());
        if missing_categories > 0 || missing_recipes > 0 || tally.decode_errors > 0 {
            report.warn(
                NAME,
                format!(
                    "apply_fo76_workshop_catalog:missing_categories={missing_categories}:missing_recipes={missing_recipes}:decode_errors={}",
                    tally.decode_errors
                ),
            );
        }
        if hidden_recipes > 0 || !tally.unsupported_types.is_empty() {
            let mut unsupported: Vec<String> = tally
                .unsupported_types
                .iter()
                .map(|(sig, count)| format!("{}={count}", String::from_utf8_lossy(sig)))
                .collect();
            unsupported.sort();
            report.warn(
                NAME,
                format!(
                    "apply_fo76_workshop_catalog:expanded_recipes={expanded_recipes}:synthetic_recipes={}:hidden_recipes={hidden_recipes}:unsupported_created_types={}",
                    added.len(),
                    unsupported.join(",")
                ),
            );
        }
        report
    }
}

impl Catalog {
    fn resolve(
        &self,
        world: &World,
        cells: Option<&StorageCells>,
        created: FormKey,
        own: u32,
        expansions: &mut FxHashMap<FormKey, Vec<FormKey>>,
        visiting: &mut FxHashSet<FormKey>,
        tally: &mut Tally,
    ) -> Resolution {
        if created.plugin != own {
            return Resolution::Direct(created);
        }
        if let Some(variants) = expansions.get(&created) {
            return Resolution::Variants(variants.clone());
        }
        if !visiting.insert(created) {
            tally.decode_errors += 1;
            return Resolution::Unsupported;
        }
        let Some(record) = world.target_raw(created).and_then(|raw| world.target_record(raw)) else {
            visiting.remove(&created);
            tally.decode_errors += 1;
            return Resolution::Unsupported;
        };
        if record.sig == PKIN
            && let Some(packin) = cells.and_then(|cells| cells.packin(world, created.local))
        {
            let main = self.resolve(world, cells, packin.main, own, expansions, visiting, tally);
            visiting.remove(&created);
            if let Resolution::Direct(main) = main
                && packin.has_parts()
            {
                tally.packins.insert(main, packin);
            }
            return main;
        }
        if !matches!(&record.sig, b"LVLI" | b"LVLN" | b"FLST") {
            visiting.remove(&created);
            let sig = String::from_utf8_lossy(&record.sig);
            if self.created_object_targets.is_empty() || self.created_object_targets.iter().any(|t| *t == sig) {
                return Resolution::Direct(created);
            }
            *tally.unsupported_types.entry(record.sig).or_default() += 1;
            return Resolution::Unsupported;
        }

        let mut variants = Vec::new();
        for member in group_members(world, &record) {
            match self.resolve(world, cells, member, own, expansions, visiting, tally) {
                Resolution::Direct(member) => variants.push(member),
                Resolution::Variants(members) => variants.extend(members),
                Resolution::Unsupported => {}
            }
        }
        visiting.remove(&created);
        let mut seen = FxHashSet::default();
        variants.retain(|member| seen.insert(*member));
        expansions.insert(created, variants.clone());
        Resolution::Variants(variants)
    }
}

fn group_members(world: &World, record: &Rec) -> Vec<FormKey> {
    let (member_sig, at) = if record.sig == *b"FLST" { (*b"LNAM", 0) } else { (*b"LVLO", 4) };
    record
        .subs
        .iter()
        .filter(|sub| sub.sig == member_sig)
        .filter_map(|sub| u32_at(&sub.data, at))
        .map(|raw| world.target_key(raw))
        .filter(|member| member.local != 0)
        .collect()
}

fn disable_recipe(record: &mut Rec) -> bool {
    let before = record.subs.len();
    record.subs.retain(|sub| !matches!(&sub.sig, b"BNAM" | b"FNAM"));
    record.subs.len() != before
}

fn expanded_recipe_priority(priority: u16, variant_index: usize) -> u16 {
    let parent_offset = u32::from(priority.saturating_sub(1)) * RECIPE_PRIORITY_STRIDE;
    parent_offset.saturating_add(u32::try_from(variant_index).unwrap_or(u32::MAX)).saturating_add(1).min(u32::from(u16::MAX))
        as u16
}

fn set_editor_id(record: &mut Rec, editor_id: &str) {
    let mut data = editor_id.as_bytes().to_vec();
    data.push(0);
    match record.subs.iter_mut().find(|sub| sub.sig == *b"EDID") {
        Some(sub) => sub.data = data,
        None => record.subs.insert(0, Sub { sig: *b"EDID", data }),
    }
}

fn normalize_recipe(record: &mut Rec, workbench: Option<u32>, categories: &[u32], priority: u16) -> bool {
    if form_id_of(record, b"CNAM").is_none_or(|raw| raw & 0x00FF_FFFF == 0) {
        return false;
    }
    let mut changed = workbench.is_some_and(|bench| set_form_id(record, *b"BNAM", bench));
    let list: Vec<u8> = categories.iter().flat_map(|raw| raw.to_le_bytes()).collect();
    changed |= match record.subs.iter_mut().find(|sub| sub.sig == *b"FNAM") {
        Some(sub) if sub.data == list => false,
        Some(sub) => {
            sub.data = list;
            true
        }
        None => {
            let at = record.subs.iter().position(|sub| sub.sig == *b"INTV").unwrap_or(record.subs.len());
            record.subs.insert(at, Sub { sig: *b"FNAM", data: list });
            true
        }
    };
    if let Some(sub) = record.subs.iter_mut().find(|sub| sub.sig == *b"INTV").filter(|sub| sub.data.len() >= 4) {
        if sub.data[2..4] != priority.to_le_bytes() {
            sub.data[2..4].copy_from_slice(&priority.to_le_bytes());
            changed = true;
        }
    }
    changed
}

fn form_id_of(record: &Rec, sig: &Sig) -> Option<u32> {
    record.first(sig).and_then(|data| u32_at(data, 0))
}

fn set_form_id(record: &mut Rec, sig: Sig, raw: u32) -> bool {
    let data = raw.to_le_bytes().to_vec();
    if let Some(sub) = record.subs.iter_mut().find(|sub| sub.sig == sig) {
        if sub.data == data {
            return false;
        }
        sub.data = data;
        return true;
    }
    let at = record.subs.iter().rposition(|sub| sub.sig == *b"CNAM").map_or(record.subs.len(), |i| i + 1);
    record.subs.insert(at, Sub { sig, data });
    true
}

fn set_scalar(record: &mut Rec, sig: Sig, value: u32) -> bool {
    match record.subs.iter_mut().find(|sub| sub.sig == sig) {
        Some(sub) if sub.data.len() >= 4 => {
            let changed = sub.data[..4] != value.to_le_bytes();
            sub.data[..4].copy_from_slice(&value.to_le_bytes());
            changed
        }
        Some(sub) => {
            sub.data = value.to_le_bytes().to_vec();
            true
        }
        None => {
            record.subs.push(Sub { sig, data: value.to_le_bytes().to_vec() });
            true
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_exact_membership_order_and_omits_non_build_categories() {
        let json = br#"[
          {"CategoryKeyword":{"FormEditorID":"Workshop2_MainCategory_CAMP","FormID":8530398},"SubCategories":[
            {"CategoryKeyword":{"FormEditorID":"Workshop2_SubCategory_Building_Fences","FormID":8530421},"Recipes":[
              {"FormEditorID":"workshop_co_A","FormID":100},{"FormEditorID":"workshop_co_B","FormID":101}
            ]},
            {"CategoryKeyword":{"FormEditorID":"Workshop2_SubCategory_Building_Walls","FormID":8530413},"Recipes":[
              {"FormEditorID":"workshop_co_A","FormID":100}
            ]}
          ]},
          {"CategoryKeyword":{"FormEditorID":"Workshop2_MainCategory_Testing","FormID":8647521},"SubCategories":[
            {"CategoryKeyword":{"FormEditorID":"Workshop2_SubCategory_Testing_Nothing","FormID":8647522},"Recipes":[
              {"FormEditorID":"workshop_co_Test","FormID":102}
            ]}
          ]},
          {"CategoryKeyword":{"FormEditorID":"Workshop2_MainCategory_Utility","FormID":8653989},"SubCategories":[
            {"CategoryKeyword":{"FormEditorID":"Workshop2_SubCategory_Crafting","FormID":8676101},"Recipes":[
              {"FormEditorID":"workshop_co_CraftingChems","FormID":1262648}
            ]}
          ]}
        ]"#;
        let catalog = parse_catalog(json).unwrap();
        assert_eq!(catalog.recipes.len(), 3);
        assert_eq!(
            catalog.recipes[&100],
            RecipePlacement {
                category_ids: vec![8_530_421, 8_530_413],
                workbench_id: FO4_WORKSHOP_WORKBENCH_EXTERIOR,
                priority: 1
            }
        );
        assert_eq!(catalog.recipes[&101].priority, 2);
        assert!(!catalog.recipes.contains_key(&102));
        assert!(!catalog.category_ids.contains(&8_647_521));
        assert_eq!(catalog.recipes[&FO4_WORKSHOP_CRAFTING_CHEMS_RECIPE].workbench_id, FO4_WORKSHOP_WORKBENCH_CRAFTING);
    }
}

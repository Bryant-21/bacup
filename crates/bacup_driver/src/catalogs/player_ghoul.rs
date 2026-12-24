//! Source-derived rules for Tales' playable-ghoul controller; no asset redistribution.
//! The post phase calls the other emitters itself.

use std::path::Path;

use mk_core::plugin_catalog::write_document;
use serde_json::{Map, Value, json};

use super::food_spoilage;
use super::player_ghoul_native::build_native_rules;
use super::source::{
    CatalogError, Fields, OpenTarget, Plugin, Reader, Resolver, Result, first, invalid, number, raw_hex, reference_id,
    source_form, u32_at, f32_at,
};

pub const FEATURE: &str = "PlayerGhoul";
const SECTION_KEYS: [&str; 3] = ["cards", "chems", "appearance"];
const THRESHOLDS: [&str; 4] = [
    "GHL_SURV_FeralThreshold_1_Fed",
    "GHL_SURV_FeralThreshold_2_Hungry",
    "GHL_SURV_FeralThreshold_3_Famished",
    "GHL_SURV_FeralThreshold_4_Starving",
];
const FORMS: [(&str, &str, &str); 7] = [
    ("keyword", "KYWD", "GHL_ActorTypePlayerGhoul"),
    ("disguise", "KYWD", "GHL_PlayerGhoulDisguiseKeyword"),
    ("feral", "AVIF", "GHL_SURV_Feral"),
    ("tier", "AVIF", "GHL_FeralTier"),
    ("glow", "AVIF", "B21_TFA_GhoulGlow"),
    ("feral_perk", "PERK", "GHL_SURV_FeralPerk"),
    ("quest", "QUST", "GHL00_Quest_TransformPlayer"),
];
const ENGINE_CARDS: [&str; 12] = [
    "GHL_ArmsOfSteel", "GHL_ThickSkin", "GHL_GlowingGut", "GHL_GlowingHunter", "GHL_GlowingCriticals",
    "GHL_BrickWall", "GHL_ActionGhoul", "GHL_BattleGenes", "GHL_BreatheItIn", "GHL_GunTricks",
    "GHL_JaguarSpeed", "GHL_BoneShatterer",
];
/// Modifier effect editor id to (slot, sign).
const MODIFIERS: [(&str, usize, f64); 9] = [
    ("AbFortifyStrength", 0, 1.0),
    ("AbFortifyEndurance", 1, 1.0),
    ("abReduceEndurance", 1, -1.0),
    ("AbFortifyHealth", 2, 1.0),
    ("abReduceHealth", 2, -1.0),
    ("AbReduceActionPoints", 3, -1.0),
    ("abReduceCharisma", 4, -1.0),
    ("abFortifyDamageMeleeAll", 5, 1.0),
    ("GHL_AbPerkFortifyRadiationExpose", 6, -1.0),
];

fn modifier(editor_id: &str) -> Option<(usize, f64)> {
    MODIFIERS.iter().find(|(name, ..)| *name == editor_id).map(|(_, slot, sign)| (*slot, *sign))
}

fn english(value: &Value) -> String {
    if let Some(text) = value.as_str() {
        return text.to_owned();
    }
    value
        .get("Values")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .find(|row| row["Language"] == "English")
        .and_then(|row| row["String"].as_str())
        .unwrap_or("")
        .to_owned()
}

pub struct Effect {
    pub base: Option<u32>,
    pub magnitude: Option<f64>,
    pub global: Option<u32>,
    pub conditions: Vec<Value>,
}

fn effects(record: &Value) -> Result<Vec<Effect>> {
    let mut result: Vec<Effect> = Vec::new();
    for field in record["fields"].as_array().into_iter().flatten() {
        if let Some(base) = field.get("BaseEffect") {
            result.push(Effect { base: reference_id(base), magnitude: None, global: None, conditions: Vec::new() });
        } else if let Some(current) = result.last_mut() {
            if let Some(data) = field.get("EFIT") {
                current.magnitude = Some(number(data.get("Magnitude").unwrap_or(&json!(0)))?);
            }
            if let Some(global) = field.get("Magnitude") {
                current.global = reference_id(global);
            }
            if let Some(condition) = field.get("CTDA") {
                current.conditions.push(condition.clone());
            }
        }
    }
    Ok(result)
}

impl Effect {
    fn magnitude(&self) -> Result<f64> {
        self.magnitude.map_or_else(|| invalid("Effect has no magnitude"), Ok)
    }

    fn base(&self) -> Result<u32> {
        self.base.map_or_else(|| invalid("Effect has no base effect"), Ok)
    }
}

#[derive(Default)]
struct PerkEntry {
    entry: Option<u8>,
    function: Option<u8>,
    value: Option<f64>,
    conditions: Vec<Value>,
}

fn perk_floats(record: &Value) -> Result<Vec<PerkEntry>> {
    let mut entries = Vec::new();
    let mut current: Option<PerkEntry> = None;
    for field in record["fields"].as_array().into_iter().flatten() {
        if field.get("PRKE").is_some() {
            current = Some(PerkEntry::default());
        } else if let Some(entry) = current.as_mut() {
            if let Some(effect_data) = field.get("EffectData") {
                let data = raw_hex(effect_data);
                if data.len() == 4 {
                    entry.entry = Some(data[0]);
                    entry.function = Some(data[1]);
                }
            }
            if let Some(epfd) = field.get("EPFD") {
                let data = raw_hex(epfd);
                if data.len() == 4 {
                    entry.value = Some(number(&json!(f64::from(f32_at(&data, 0))))?);
                }
            }
            if let Some(condition) = field.get("CTDA") {
                entry.conditions.push(condition.clone());
            }
            if field.get("EndMarker").is_some() {
                entries.push(current.take().expect("entry is open"));
            }
        }
    }
    Ok(entries)
}

pub struct Condition {
    pub function: Value,
    pub comparison: Value,
    pub kind: Value,
    pub parameter: Option<i64>,
}

pub fn condition_data(condition: &Value) -> Condition {
    let data = raw_hex(condition);
    if data.len() == 32 {
        return Condition {
            function: json!(u16::from_le_bytes([data[8], data[9]])),
            comparison: json!(f64::from(f32_at(&data, 4))),
            kind: json!(data[0]),
            parameter: Some(i64::from(u32_at(&data, 12))),
        };
    }
    let mut parameter = condition.get("Parameter1").unwrap_or(&Value::Null);
    while parameter.is_object() {
        if let Some(inner) = parameter.get("value") {
            parameter = inner;
        } else if let Some(inner) = parameter.get("ActorValueActorValue") {
            parameter = inner;
        } else {
            break;
        }
    }
    let parameter = match parameter.as_i64() {
        Some(value) => Some(value),
        None => reference_id(parameter).map(i64::from),
    };
    Condition {
        function: condition.get("Function").cloned().unwrap_or(Value::Null),
        comparison: condition.get("ComparisonValue").and_then(|value| value.get("value")).cloned().unwrap_or_else(|| json!(0)),
        kind: condition.get("Type").cloned().unwrap_or_else(|| json!(0)),
        parameter,
    }
}

fn numeric_eq(value: &Value, expected: f64) -> bool {
    value.as_f64() == Some(expected)
}

/// `(function, operation, comparison, parameter editor id)`: the eligibility tuples.
type Signature = (Option<i64>, f64, f64, Option<String>);

fn same_set(actual: &[Signature], expected: &[Signature]) -> bool {
    actual.iter().all(|row| expected.contains(row)) && expected.iter().all(|row| actual.contains(row))
}

fn global_value(source: &mut Reader, editor_id: &str) -> Result<f64> {
    let fields = source.lookup("GLOB", editor_id)?.1;
    number(first(&fields, "Value"))
}

pub struct Digest<'a> {
    pub source_name: &'a str,
    pub sha256: &'a str,
}

pub fn build_catalog(
    source: &mut Reader,
    resolver: &Resolver,
    digest: &Digest,
    base: Option<&Resolver>,
) -> Result<Value> {
    let source_name = digest.source_name;
    let player_perk = source.lookup("PERK", "GHL_PlayerPerk")?.0;
    let player_perk_record = source.record(player_perk)?;
    let perk_entries = perk_floats(&player_perk_record)?;
    let fractions: Vec<f64> = perk_entries
        .iter()
        .filter(|entry| matches!(entry.entry, Some(202 | 203)) && matches!(entry.function, Some(1 | 3)))
        .filter_map(|entry| entry.value)
        .collect();
    if fractions.is_empty()
        || fractions.iter().any(|value| (value - fractions[0]).abs() > 0.00001)
        || !(0.0 < fractions[0] && fractions[0] <= 1.0)
    {
        return invalid("GHL_PlayerPerk radiation conversion is unsupported; refuse an assumed patch-era value");
    }
    let mut radiation_conditions = Vec::new();
    for entry in perk_entries.iter().filter(|entry| matches!(entry.entry, Some(202 | 203))) {
        for condition in &entry.conditions {
            let Condition { function, comparison, kind, parameter } = condition_data(condition);
            let function_id = function.as_i64();
            let parameter = parameter.filter(|parameter| *parameter != 0);
            if !matches!(function_id, Some(854 | 699 | 10019))
                || !numeric_eq(&kind, 0.0)
                || !numeric_eq(&comparison, 0.0)
                || (function_id != Some(10019) && parameter.is_none())
            {
                return invalid(format!("Unsupported radiation condition {function}"));
            }
            let parameter_editor_id = match parameter {
                Some(raw) => json!(source.fields(raw as u32)?.1),
                None => Value::Null,
            };
            radiation_conditions.push(json!({
                "entry": entry.entry, "function": function, "comparison": comparison, "type": kind,
                "parameter_editor_id": parameter_editor_id,
            }));
        }
    }
    let feral_fields = source.lookup("AVIF", "GHL_SURV_Feral")?.1;
    let maximum = number(first(&feral_fields, "MaximumValue"))?;
    let mut thresholds = Vec::new();
    for editor_id in THRESHOLDS {
        thresholds.push(global_value(source, editor_id)?);
    }
    if !(0.0 < thresholds[0] && thresholds[0] < thresholds[1] && thresholds[1] < thresholds[2] && thresholds[2] < thresholds[3] && thresholds[3] == maximum)
    {
        return invalid("Unsupported Feral thresholds");
    }
    let feral_ability = source.lookup("SPEL", "GHL_SURV_Feral_Ability")?.0;
    let feral_effects = effects(&source.record(feral_ability)?)?;
    let feral_id = source.lookup("MGEF", "GHL_SURV_Feral_Effect")?.0;
    let mut rates = Vec::new();
    for row in &feral_effects {
        if row.base == Some(feral_id) {
            rates.push(row.magnitude()?);
        }
    }
    if rates.len() != 2 || !(0.0 < rates[1] && rates[1] <= rates[0]) {
        return invalid("Unsupported Feral decay/Moral Support records");
    }

    let mut tiers = vec![[0.0f64; 8]; 5];
    for row in &feral_effects {
        let (_, effect_eid, _) = source.fields(row.base()?)?;
        let Some((slot, sign)) = modifier(&effect_eid) else { continue };
        let mut lower = 0.0;
        for condition in &row.conditions {
            let data = raw_hex(condition);
            let kind = condition.get("Type").and_then(Value::as_i64).unwrap_or(0);
            if data.len() >= 16 && data[0] & 4 != 0 && data[0] >> 5 == 3 {
                let reference = u32_at(&data, 4);
                lower = number(first(&source.fields(reference)?.2, "Value"))?;
            } else if kind & 4 != 0 && kind >> 5 == 3 {
                let Some(reference) = reference_id(&condition["ComparisonValue"]["value"]) else {
                    return invalid("Feral condition has no comparison global");
                };
                lower = number(first(&source.fields(reference)?.2, "Value"))?;
            }
        }
        let tier = thresholds.iter().filter(|threshold| lower >= **threshold).count();
        tiers[tier][slot] += sign * row.magnitude()?;
    }

    for ability in ["GHL_SURV_AbGhoulCharisma", "GHL_abPerkBaseRadResist"] {
        for found in source.rows("SPEL", ability)? {
            if found.editor_id != ability {
                continue;
            }
            for row in effects(&source.record(found.raw_id)?)? {
                let effect_eid = source.fields(row.base()?)?.1;
                let Some((slot, sign)) = modifier(&effect_eid) else {
                    return invalid(format!("Unsupported baseline ghoul effect {effect_eid}"));
                };
                for tier in &mut tiers {
                    tier[slot] += sign * row.magnitude()?;
                }
            }
        }
    }

    let chem_effect = source.lookup("MGEF", "GHL_SURV_Chem_Effect")?.0;
    let mut chems = Vec::new();
    for found in source.rows("ALCH", "*")? {
        let relevant: Vec<Effect> = effects(&source.record(found.raw_id)?)?
            .into_iter()
            .filter(|row| row.base == Some(chem_effect))
            .collect();
        if relevant.is_empty() {
            continue;
        }
        if relevant.len() != 1 {
            return invalid(format!("Ambiguous Feral chem effects on {}", found.editor_id));
        }
        let row = &relevant[0];
        let recovery = match row.global.filter(|global| *global != 0) {
            Some(global) => number(first(&source.fields(global)?.2, "Value"))?,
            None => row.magnitude()?,
        };
        let binding = resolver.resolve_or(base, "ALCH", &found.editor_id)?;
        if let Some(form) = binding.filter(|form| !form.is_empty()).filter(|_| recovery > 0.0) {
            chems.push(json!({"form": form, "recovery": recovery, "editor_id": found.editor_id}));
        }
    }

    let mut diet = Vec::new();
    for editor_id in ["GHL_ChemDiet01", "GHL_ChemDiet02", "GHL_ChemDiet03"] {
        let raw = source.lookup("PERK", editor_id)?.0;
        let values: Vec<f64> = perk_floats(&source.record(raw)?)?.iter().filter_map(|row| row.value).collect();
        if values.len() != 1 || !(1.0 <= values[0] && values[0] <= 10.0) {
            return invalid(format!("Unsupported {editor_id} multiplier"));
        }
        diet.push(json!({"form": resolver.resolve("PERK", editor_id)?, "multiplier": values[0]}));
    }

    let hyper_spell = source.lookup("SPEL", "GHL_AbPerkHyperReflexes")?.0;
    let hyper = effects(&source.record(hyper_spell)?)?;
    let mut hyper_ok = hyper.len() == 3;
    if hyper_ok {
        for row in &hyper {
            hyper_ok &= source.fields(row.base()?)?.1 == "AbPerkFortifyEvadeChance";
        }
    }
    if !hyper_ok {
        return invalid("Hyper Reflexes effect changed");
    }
    let chances: Vec<f64> = hyper.iter().map(|row| row.magnitude().map(|value| value / 100.0)).collect::<Result<_>>()?;
    let mut glow_thresholds: Vec<f64> = Vec::new();
    for (index, row) in hyper.iter().enumerate() {
        let mut signatures: Vec<Signature> = Vec::new();
        let mut for_rank = Vec::new();
        for condition in &row.conditions {
            let Condition { function, comparison, kind, parameter } = condition_data(condition);
            let parameter_eid = match parameter.filter(|parameter| *parameter != 0) {
                Some(raw) => Some(source.fields(raw as u32)?.1),
                None => None,
            };
            if function.as_i64() == Some(14) && numeric_eq(&kind, f64::from(0x60)) {
                let raw = parameter.ok_or_else(|| CatalogError::Invalid("Hyper Reflexes Rads condition has no actor value".into()))?;
                if source.fields(raw as u32)?.1 == "Rads" {
                    for_rank.push(comparison.clone());
                }
            }
            signatures.push((function.as_i64(), kind.as_f64().unwrap_or(f64::NAN), comparison.as_f64().unwrap_or(f64::NAN), parameter_eid));
        }
        if for_rank.len() != 1 {
            return invalid("Hyper Reflexes Glow condition changed");
        }
        let glow = number(&for_rank[0])?;
        glow_thresholds.push(glow);
        let mut expected: Vec<Signature> = vec![
            (Some(10017), 0.0, 1.0, None),
            (Some(14), f64::from(0x60), glow, Some("Rads".into())),
            (Some(682), 0.0, 0.0, Some("ArmorTypePower".into())),
        ];
        if index < 2 {
            expected.push((Some(448), 0.0, 0.0, Some(format!("GHL_HyperReflexes0{}", index + 2))));
        }
        if index > 0 {
            expected.push((Some(448), 0.0, 1.0, Some(format!("GHL_HyperReflexes0{}", index + 1))));
        }
        if !same_set(&signatures, &expected) {
            return invalid("Hyper Reflexes eligibility changed");
        }
    }
    if !chances.iter().all(|chance| 0.0 < *chance && *chance <= 1.0)
        || glow_thresholds[0].partial_cmp(&0.0) != Some(std::cmp::Ordering::Greater)
        || glow_thresholds.iter().any(|value| *value != glow_thresholds[0])
    {
        return invalid("Unsupported Hyper Reflexes rules");
    }

    let mut cards: Vec<Value> = Vec::new();
    let mut appearance = Vec::new();
    for found in source.rows("PCRD", "GHL_*")? {
        let fields: Fields = source.fields(found.raw_id)?.2;
        let restriction = first(&fields, "Unknown");
        if restriction.get("RaceRestriction").and_then(Value::as_str) != Some("Ghoul") {
            continue;
        }
        let mut ranks = Vec::new();
        for value in fields.get("MalePerk").and_then(Value::as_array).into_iter().flatten() {
            let Some(perk_id) = reference_id(value) else { return invalid("Ghoul card rank has no perk") };
            let (_, perk_eid, perk_fields) = source.fields(perk_id)?;
            let status = if perk_eid.starts_with("GHL_ChemDiet")
                || perk_eid.starts_with("GHL_HyperReflexes")
                || perk_eid == "GHL_MoralSupport01"
            {
                "native-adapter"
            } else if ENGINE_CARDS.iter().any(|prefix| perk_eid.starts_with(prefix)) {
                "engine-ready"
            } else {
                "blocked-effect-review"
            };
            ranks.push(json!({
                "source": source_form(source_name, perk_id), "editor_id": perk_eid,
                "form": resolver.resolve("PERK", &perk_eid)?,
                "name": english(first(&perk_fields, "Name")),
                "description": english(first(&perk_fields, "Description")),
                "status": status,
            }));
        }
        cards.push(json!({
            "source": source_form(source_name, found.raw_id & 0xFF_FFFF), "editor_id": found.editor_id,
            "special": restriction.get("Special").cloned().unwrap_or_else(|| json!("Strength")),
            "min_level": restriction.get("MinLevel").cloned().unwrap_or_else(|| json!(0)),
            "art": first(&fields, "MaleName"),
            "costs": fields.get("CardRankCost").cloned().unwrap_or_else(|| json!([])),
            "ranks": ranks,
        }));
    }
    for signature in ["RACE", "ARMO", "ARMA", "HDPT", "TXST"] {
        for found in source.rows(signature, "GHL_*")? {
            appearance.push(json!({
                "source": source_form(source_name, found.raw_id & 0xFF_FFFF), "signature": signature,
                "editor_id": found.editor_id, "converted": resolver.resolve(signature, &found.editor_id)?,
            }));
        }
    }
    let mut bindings = Map::new();
    for (key, signature, editor_id) in FORMS {
        bindings.insert(key.into(), json!(resolver.resolve(signature, editor_id)?));
    }
    let available = bindings.values().all(|value| value.as_str().is_some_and(|form| !form.is_empty()));
    let native_rules = build_native_rules(source, resolver, &cards, &[])?;
    Ok(json!({
        "schema_version": 1, "source": {"plugin": source_name, "sha256": digest.sha256},
        "forms": bindings, "available": available,
        "source_radiation_conditions": radiation_conditions,
        "rules": {"radiation_fraction": fractions[0], "feral_maximum": maximum,
                  "feral_rate": rates[0], "team_feral_rate": rates[1], "thresholds": thresholds},
        "modifiers": tiers, "chems": chems, "chem_diet": diet,
        "hyper_reflexes": {"chances": chances, "glow_threshold": glow_thresholds[0]},
        "moral_support": resolver.resolve("PERK", "GHL_MoralSupport01")?,
        "cards": cards, "native_rules": native_rules, "appearance": appearance,
        "appearance_status": "human-race-head-and-skin-profile-with-asset-preflight",
        "glow_capacity_policy": "Tales: one current maximum-health bar; FO76 executable cap not established",
        "radiation_context_policy": "Tales applies the installed fraction to all post-resistance radiation; source effect-context conditions are inventoried, not reinterpreted as actor immunity.",
        "quest": {"required_level": 50, "completion_stage": 9000},
        "limitations": [
            "No player race swap; two converted head/skin profiles and source eyes; original appearance is the asset fallback.",
            "Ordinary ghoul cards use native consumers, including translated engine entry points and source limb/glow effects; legendary cards use the separate legendary system.",
            "Native readiness requires the complete source rules and their converted form bindings; missing dependencies remain unavailable.",
            "Server team checks use a recruited FO4 companion.",
            "Disguise condition is adapted to wearing its source keyword; server outfit/character services are not reproduced.",
        ],
    }))
}

/// Tales layout: cards (key source), chems (key form) and appearance (key source) are sections, the rest settings.
pub fn to_document(catalog: &Value) -> Value {
    let Value::Object(catalog) = catalog else { unreachable!("catalog is an object") };
    let settings: Map<String, Value> = catalog
        .iter()
        .filter(|(key, _)| !SECTION_KEYS.contains(&key.as_str()) && *key != "schema_version")
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect();
    let mut document = Map::new();
    document.insert("version".into(), catalog["schema_version"].clone());
    document.insert("settings".into(), Value::Object(settings));
    for key in SECTION_KEYS {
        document.insert(key.into(), catalog[key].clone());
    }
    Value::Object(document)
}

/// Writes PlayerGhoul and (when readable) FoodSpoilage; returns the ghoul catalog.
#[allow(clippy::too_many_arguments)] // the plugins and their digest come in opened, once per run
pub fn emit_player_ghoul(
    source: &Plugin,
    converted: &Plugin,
    source_sha256: &str,
    output_mod: &Path,
    target_data_dir: Option<&Path>,
    source_root: Option<&Path>,
    open_target: OpenTarget,
) -> Result<Value> {
    let base_path = target_data_dir
        .or_else(|| converted.path.parent())
        .map(|dir| dir.join("Fallout4.esm"))
        .filter(|path| source_vfs::is_file(&path));
    let base_plugin = base_path.as_deref().map(open_target).transpose()?;
    let base = base_plugin.as_deref().map(Resolver::new).transpose()?;
    let resolver = Resolver::new(converted)?;
    let source_name = source.file_name.clone();
    let mut reader = Reader::new(source);
    let catalog = build_catalog(&mut reader, &resolver, &Digest { source_name: &source_name, sha256: source_sha256 }, base.as_ref())?;
    let source_root = source_root.or_else(|| source.path.parent()).unwrap_or(Path::new("."));
    // Spoilage is optional for Tales; a source change it can't read must not cost the ghoul catalog.
    if let Err(error) = food_spoilage::emit_catalog(&mut reader, &resolver, output_mod, source_root, base.as_ref()) {
        log::warn!("FoodSpoilage.json not written: {error}");
    }
    let Value::Object(document) = to_document(&catalog) else { unreachable!("to_document builds an object") };
    write_document(FEATURE, &resolver.plugin_name, &document, output_mod)?;
    Ok(catalog)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::catalogs::source::{open_target, sha256_file};

    #[test]
    fn matches_baseline_on_fo76_source() {
        let dir = parity::skip_unless_parity!();
        let source = PathBuf::from(std::env::var_os("MK_CATALOG_FO76_ESM").unwrap_or_else(|| r"C:\Games\Fallout76\Data\SeventySix.esm".into()));
        let converted = PathBuf::from(std::env::var_os("MK_REPO_ROOT").unwrap_or_default()).join("mods/SeventySix/SeventySix.esm");
        let fo4_data = PathBuf::from(std::env::var_os("MK_CATALOG_FO4_DATA").unwrap_or_else(|| r"C:\Games\Fallout 4\Data".into()));
        let extracted = PathBuf::from(std::env::var_os("FO76_EXTRACTED_DIR").unwrap_or_default());
        let ghoul_golden = dir.join("b2").join("player_ghoul.json");
        let food_golden = dir.join("b2").join("food_spoilage.json");
        if ![&source, &converted, &ghoul_golden, &food_golden].iter().all(|path| source_vfs::is_file(&path)) || !source_vfs::is_dir(&extracted) {
            eprintln!("skipped: FO76 data or goldens not available");
            return;
        }
        let work = tempfile::tempdir().unwrap();
        let (source_plugin, converted_plugin) = (Plugin::load(&source, "fo76").unwrap(), Plugin::load(&converted, "fo4").unwrap());
        let digest = sha256_file(&source).unwrap();
        let catalog = emit_player_ghoul(&source_plugin, &converted_plugin, &digest, work.path(), Some(&fo4_data), Some(&extracted), &open_target)
            .unwrap();
        let load = |path: &Path| -> Value { serde_json::from_str(&source_vfs::read_to_string(path).unwrap()).unwrap() };
        let written = |feature: &str| -> Value {
            load(&work.path().join(mk_core::plugin_catalog::catalog_path(feature, "SeventySix.esm")))
        };
        let golden = load(&ghoul_golden);
        let first_diffs = |diff: Vec<String>| diff.into_iter().take(20).collect::<Vec<_>>();
        assert_eq!(first_diffs(parity::json_diff(&golden["catalog"], &catalog)), Vec::<String>::new());
        assert_eq!(first_diffs(parity::json_diff(&golden["document"], &written(FEATURE))), Vec::<String>::new());
        let food = load(&food_golden);
        let food_written = load(&work.path().join(mk_core::plugin_catalog::owned_catalog_path(
            food_spoilage::OWNER,
            food_spoilage::FEATURE,
            "SeventySix.esm",
        )));
        assert_eq!(first_diffs(parity::json_diff(&food["document"], &food_written)), Vec::<String>::new());
    }
}

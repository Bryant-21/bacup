//! FNV -> FO4 weapon mods. An FNV WEAP names up to three item mods (WMI1-3, IMOD records) and DNAM gives each slot an
//! effect and a value. The IMOD is an inventory item, translated to a MISC at the same FormID so leveled lists,
//! containers and scripts keep pointing at it.
//!
//! Each mod becomes an OMOD (the MISC is its loose mod) on FO4's own `ap_gun_Mag` / `ap_gun_Muzzle` / `ap_gun_Scope`
//! attach parent where the effect matches, else a shared FNV attach point named after the effect. Every slot also gets
//! a free "Standard" OMOD to go back to and a collection of Standard + mod; the WEAP's "Random" object template
//! (vanilla's `if_tmp_Random`) takes one collection per slot, so spawned copies roll each slot. FO3 weapons have no mod
//! slots; FO3 uses FNV.esm's modded weapons.
//!
//! Meshes: `convert_legacy_weapon_parts` splits each FNV single-mod variant mesh against the base
//! (`nif_core::weapon_mod_split`) into the mod's part and, where the mod replaces base geometry (the stock magazine), a
//! default part the base loses (`debug/fnv_weapon_mod_parts.json` names them). The mod OMOD carries its part; a default
//! part goes on the slot's Standard OMOD, so the unmodded weapon looks as before.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;

use conv_core::converter_ids::{ConverterIds, ConverterKey, form};
use conversion_native::game::Game;
use conversion_native::window_ids::WindowIds;
use esp_authoring_core::plugin_api::{LoadOptions, Plugin, SearchOptions};
use serde_json::{Value, json};

use super::catalogs::{log, native};
use super::legacy_pipboy::{edit_written_plugin, reference, tag, upsert};
use super::table::PostEnv;
use crate::api::LogLevel;
use crate::model::omod_property_codec::{self as codec, VT_BOOL, VT_ENUM, VT_FLOAT, VT_FORMID_INT};
use crate::unified::error::UnifiedResult;

const WEAP_FORM_TYPE: u32 = u32::from_le_bytes(*b"WEAP");
const AP_GUN_MAG: u32 = 0x05D4D7;
const AP_GUN_MUZZLE: u32 = 0x02249C;
const AP_GUN_SCOPE: u32 = 0x022499;
const OBJECT_TYPE_LOOSE_MOD: u32 = 0x135C17;
const HAS_SILENCER: u32 = 0x1E05D6;
const S_20_SILENCED: u32 = 0x054A67;
/// `ZM_Standard_Scope_x2/x4/x6/x10`.
const STANDARD_SCOPES: [(f64, u32); 4] = [(2.0, 0x19E105), (4.0, 0x0AF2A9), (6.0, 0x0AF2AA), (10.0, 0x0AF2AC)];
/// FNV's `fDefaultWorldFOV`; a scope mod's value is the sighted FOV.
const FNV_WORLD_FOV: f64 = 75.0;
const SOUND_LEVEL_SILENT: i64 = 2;
const FUNCTION_SET: u32 = 0;
const FUNCTION_MUL_ADD: u32 = 1;
const FUNCTION_ADD: u32 = 2;
const IF_TMP_RANDOM: u32 = 0x1642A6;
const MOD_COLLECTION_FLAGS: &str = "00000080";
const MOD_COLLECTION_FORM_TYPE: u32 = u32::from_le_bytes(*b"NONE");
/// FO4 picks one include at random, all equally likely: this many Standards beside the mod leave it on one spawned copy in ten.
const STANDARDS_PER_MOD: usize = 9;
const HAS_PERK: u32 = 448;
/// `GunNut01/02` and `Science01/02`, the ranks vanilla weapon recipes ask from their second tier.
const GUN_NUT: [u32; 2] = [0x04A0DA, 0x04A0DB];
const SCIENCE: [u32; 2] = [0x0264D9, 0x0264DA];
const C_ADHESIVE: u32 = 0x01FAA5;
const C_ALUMINUM: u32 = 0x01FA91;
const C_CIRCUITRY: u32 = 0x01FA9B;
const C_CRYSTAL: u32 = 0x01FA9F;
const C_FIBER_OPTICS: u32 = 0x01FAA0;
const C_GEARS: u32 = 0x01FAB0;
const C_GLASS: u32 = 0x01FAA4;
const C_NUCLEAR_MATERIAL: u32 = 0x01FAB3;
const C_OIL: u32 = 0x01FAB4;
const C_PLASTIC: u32 = 0x01FAB7;
const C_SCREWS: u32 = 0x03D294;
const C_SILVER: u32 = 0x01FABB;
const C_SPRINGS: u32 = 0x01FABC;
const C_STEEL: u32 = 0x01FABD;
const C_WOOD: u32 = 0x01FAC2;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct WeaponBase {
    pub damage: f64,
    pub clip: f64,
    pub weight: f64,
    /// `MinSpread + Spread`: a spread mod lowers `Spread`, the cone is both.
    pub spread: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SourceMod {
    pub slot: u8,
    pub imod: u32,
    pub effect: String,
    pub value_a: f64,
    pub value_b: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SourceWeapon {
    pub object_id: u32,
    pub editor_id: String,
    pub base: WeaponBase,
    /// Energy Weapons skill: its mod recipes take the laser gun's components and Science!.
    pub energy: bool,
    pub mods: Vec<SourceMod>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum AttachPoint {
    Vanilla(u32),
    Effect(&'static str),
    /// Two mods of one weapon on the same point: the later gets its own slot.
    Slot(u8),
}

/// FO4 OMOD properties for an FNV mod effect, or why it has no FO4 analog (the mod is still built, without properties).
pub fn mod_properties(effect: &str, value_a: f64, base: &WeaponBase) -> (AttachPoint, Result<Vec<Value>, &'static str>) {
    let ratio = |delta: f64, of: f64| if of > 0.0 { delta / of } else { 0.0 };
    let float = |name: &str, function: u32, value: f64| property(name, VT_FLOAT, codec::Value::Float(value), codec::Value::Float(0.0), function);
    let form = |name: &str, function: u32, id: u32| property(name, VT_FORMID_INT, codec::Value::Int(i64::from(id)), codec::Value::Int(0), function);
    match effect {
        "IncreaseWeaponDamage" => (AttachPoint::Effect("Damage"), Ok(vec![float("AttackDamage", FUNCTION_MUL_ADD, ratio(value_a, base.damage))])),
        // shortcut: ammo capacity is an int scaled by MUL+ADD as vanilla does; a tiny bias keeps the rounding on the FNV count.
        "IncreaseClipCapacity" => (AttachPoint::Vanilla(AP_GUN_MAG), Ok(vec![float("AmmoCapacity", FUNCTION_MUL_ADD, ratio(value_a, base.clip) + 1e-4)])),
        "DecreaseSpread" => {
            let cone = -ratio(value_a, base.spread).clamp(0.0, 0.9);
            (AttachPoint::Effect("Accuracy"), Ok(vec![
                float("AimModelMinConeDegrees", FUNCTION_MUL_ADD, cone),
                float("AimModelMaxConeDegrees", FUNCTION_MUL_ADD, cone),
            ]))
        }
        "DecreaseWeight" => (AttachPoint::Effect("Weight"), Ok(vec![float("Weight", FUNCTION_MUL_ADD, -ratio(value_a, base.weight).clamp(0.0, 0.9))])),
        "IncreaseRateOfFire" => (AttachPoint::Effect("Rate of Fire"), Ok(vec![float("Speed", FUNCTION_MUL_ADD, value_a)])),
        "Silence" | "Suppressor" => (AttachPoint::Vanilla(AP_GUN_MUZZLE), Ok(vec![
            property("SoundLevel", VT_ENUM, codec::Value::Int(SOUND_LEVEL_SILENT), codec::Value::Int(0), FUNCTION_SET),
            form("Keywords", FUNCTION_ADD, HAS_SILENCER),
            form("Keywords", FUNCTION_ADD, S_20_SILENCED),
        ])),
        "IncreaseZoom" => (AttachPoint::Vanilla(AP_GUN_SCOPE), Ok(vec![
            property("HasScope", VT_BOOL, codec::Value::Bool(true), codec::Value::Bool(true), FUNCTION_SET),
            form("ZoomData", FUNCTION_SET, scope_for_fov(value_a)),
        ])),
        "DecreaseEquipTime" => (AttachPoint::Effect("Equip Time"), Err("FO4 has no weapon equip-time property")),
        "IncreaseProjectileSpeed" => (AttachPoint::Effect("Projectile Speed"), Err("projectile speed lives on the PROJ in FO4")),
        "IncreaseMaxCondition" => (AttachPoint::Effect("Condition"), Err("FO4 weapons have no condition")),
        "RegenerateAmmoShots" | "RegenerateAmmoSeconds" => (AttachPoint::Effect("Ammo Regeneration"), Err("FO4 has no ammo regeneration")),
        "SplitBeam" => (AttachPoint::Effect("Beam"), Err("split beam is not a FO4 weapon property")),
        "VatsBonus" => (AttachPoint::Effect("V.A.T.S."), Err("FNV's VATS bonus has no FO4 weapon property")),
        _ => (AttachPoint::Effect("Modification"), Err("unknown FNV mod effect")),
    }
}

fn property(name: &str, value_type: u32, value1: codec::Value, value2: codec::Value, function: u32) -> Value {
    let encoded = codec::encode_property(WEAP_FORM_TYPE, name, value_type, value1, value2, function).expect("FO4 WEAP property");
    json!({"ValueType": encoded.value_type, "FunctionType": encoded.function_type, "Property": encoded.property,
        "Value1": encoded.value1, "Value2": encoded.value2, "Step": 0.0})
}

/// The vanilla scope whose magnification is nearest (in log scale) to the FNV sighted FOV's.
fn scope_for_fov(fov: f64) -> u32 {
    let half = |degrees: f64| (degrees.to_radians() / 2.0).tan();
    let magnification = if fov > 0.0 && fov < FNV_WORLD_FOV { half(FNV_WORLD_FOV) / half(fov) } else { 2.0 };
    let distance = |(mag, _): &(f64, u32)| (mag.ln() - magnification.ln()).abs();
    STANDARD_SCOPES.iter().min_by(|a, b| distance(a).total_cmp(&distance(b))).map_or(STANDARD_SCOPES[0].1, |(_, id)| *id)
}

fn field<'a>(record: &'a Value, key: &str) -> Option<&'a Value> {
    record["fields"].as_array()?.iter().find_map(|entry| entry.get(key))
}

fn object_id(value: &Value) -> Option<u32> {
    u32::from_str_radix(value["reference"]["object_id"].as_str()?, 16).ok().filter(|id| *id != 0)
}

pub fn source_weapon(object_id_value: u32, record: &Value) -> Option<SourceWeapon> {
    let dnam = field(record, "DNAM")?;
    let mods: Vec<SourceMod> = (1u8..=3)
        .filter_map(|slot| {
            let imod = object_id(field(record, &format!("WeaponMod{slot}"))?)?;
            Some(SourceMod {
                slot,
                imod,
                effect: dnam[format!("EffectMod{slot}")].as_str().unwrap_or("None").to_string(),
                value_a: dnam[format!("ValueAMod{slot}")].as_f64().unwrap_or(0.0),
                value_b: dnam[format!("ValueBMod{slot}")].as_f64().unwrap_or(0.0),
            })
        })
        .collect();
    if mods.is_empty() {
        return None;
    }
    let data = field(record, "DATA").cloned().unwrap_or_default();
    let number = |value: &Value, key: &str| value[key].as_f64().unwrap_or(0.0);
    Some(SourceWeapon {
        object_id: object_id_value,
        editor_id: record["eid"].as_str().unwrap_or_default().to_string(),
        base: WeaponBase {
            damage: number(&data, "BaseDamage"),
            clip: number(&data, "ClipSize"),
            weight: number(&data, "Weight"),
            spread: number(dnam, "MinSpread") + number(dnam, "Spread"),
        },
        energy: dnam["Skill"] == "EnergyWeapons",
        mods,
    })
}

/// The vanilla recipe nearest an FNV mod effect: the 10mm pistol's for guns, the laser gun's for energy weapons.
fn analog_components(effect: &str, energy: bool) -> &'static [(u32, u32)] {
    match (energy, effect) {
        // co_mod_10mm_Mag_Large
        (false, "IncreaseClipCapacity") => &[(C_SPRINGS, 4), (C_SCREWS, 2), (C_ADHESIVE, 3), (C_STEEL, 4)],
        // co_mod_10mm_Muzzle_Suppressor
        (false, "Silence" | "Suppressor") => &[(C_SCREWS, 3), (C_ALUMINUM, 6), (C_ADHESIVE, 5), (C_PLASTIC, 4)],
        // co_mod_LaserGun_Scope_ScopeShort: the 10mm has only the recon scope, whose crystal and nuclear material
        // a plain FNV scope does not warrant.
        (_, "IncreaseZoom") => &[(C_GLASS, 2), (C_PLASTIC, 4), (C_ADHESIVE, 2), (C_SCREWS, 2)],
        // co_mod_10mm_Receiver_Lighter
        (false, "DecreaseWeight") => &[(C_SCREWS, 1), (C_OIL, 2), (C_ALUMINUM, 2), (C_ADHESIVE, 1), (C_GEARS, 1)],
        // co_mod_10mm_Grip_Better1
        (false, "DecreaseSpread") => &[(C_SCREWS, 2), (C_ADHESIVE, 1), (C_WOOD, 3)],
        // co_mod_10mm_Receiver_FastTrigger
        (false, "IncreaseRateOfFire") => &[(C_SPRINGS, 6), (C_SCREWS, 5), (C_OIL, 5), (C_ADHESIVE, 5), (C_STEEL, 7)],
        // co_mod_10mm_Receiver_MoreDamage1
        (false, _) => &[(C_STEEL, 6), (C_SCREWS, 4), (C_OIL, 3), (C_ADHESIVE, 3), (C_GEARS, 4)],
        // co_mod_LaserGun_Grip_StockShort
        (true, "DecreaseWeight") => &[(C_ADHESIVE, 2), (C_PLASTIC, 7), (C_SCREWS, 5)],
        // co_mod_LaserGun_BarrelLaser_Long_A
        (true, "DecreaseSpread") => &[(C_GLASS, 2), (C_ADHESIVE, 1), (C_PLASTIC, 5), (C_FIBER_OPTICS, 3), (C_SCREWS, 3), (C_CIRCUITRY, 2)],
        // co_mod_LaserGun_Muzzle_Focuser_A
        (true, "SplitBeam" | "Silence" | "Suppressor") => &[(C_ADHESIVE, 3), (C_PLASTIC, 4), (C_GLASS, 2), (C_SILVER, 2), (C_SCREWS, 2)],
        // co_mod_LaserGun_Receiver_MoreDamage1
        (true, _) => &[(C_PLASTIC, 7), (C_ADHESIVE, 2), (C_SILVER, 1), (C_NUCLEAR_MATERIAL, 4), (C_CRYSTAL, 4), (C_SCREWS, 3), (C_CIRCUITRY, 5)],
    }
}

/// An FNV mod's price tier: FalloutNV.esm's loose mods split in thirds at 800 and 1900 caps.
fn price_tier(value: f64) -> u32 {
    if value <= 800.0 {
        0
    } else if value <= 1900.0 {
        1
    } else {
        2
    }
}

/// A mod recipe's components and conditions: the analog recipe 1x / 1.5x / 2x by price tier and, with `perks`,
/// the Gun Nut (Science! for energy weapons) rank of tier 2 and 3, as vanilla gates its better mods.
pub fn recipe_fields(effect: &str, energy: bool, value: f64, perks: bool) -> Vec<Value> {
    let tier = price_tier(value);
    let components: Vec<Value> = analog_components(effect, energy)
        .iter()
        .map(|&(component, count)| json!({"ComponentsComponent": reference("Fallout4.esm", component), "ComponentsCount": (count * (2 + tier)).div_ceil(2)}))
        .collect();
    let mut fields = vec![json!({"Components": components}), json!({"Description": ""})];
    if perks && tier > 0 {
        let perk = if energy { SCIENCE } else { GUN_NUT }[tier as usize - 1];
        fields.push(json!({"CTDA": {"Type": 0, "UnknownByte2": 0, "UnknownByte3": 0, "UnknownByte4": 0,
            "ComparisonValue": {"variant": "comparison_value_float", "value": 1.0}, "Function": HAS_PERK, "UnknownByte7": 0, "UnknownByte8": 0,
            "Parameter1": {"variant": "perk", "value": reference("Fallout4.esm", perk)},
            "Parameter2": {"variant": "none", "value": {"NoneByte1": 0, "NoneByte2": 0, "NoneByte3": 0, "NoneByte4": 0}},
            "RunOn": "Subject", "Reference": {"variant": "unused", "value": 0}, "Parameter3": -1}}));
    }
    fields
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ItemModText {
    pub name: String,
    pub description: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct SlotParts {
    pub model: Option<String>,
    pub default_model: Option<String>,
}

pub struct SourceMods {
    /// The source plugin the WEAP and IMOD object ids belong to (the records' keys name it).
    pub plugin: String,
    pub weapons: Vec<SourceWeapon>,
    pub item_mods: HashMap<u32, ItemModText>,
    /// `(weapon object id, slot)`.
    pub parts: HashMap<(u32, u8), SlotParts>,
}

/// `debug/fnv_weapon_mod_parts.json` of `convert_legacy_weapon_parts`.
pub fn read_part_receipt(receipt: &Value) -> HashMap<(u32, u8), SlotParts> {
    let mut parts = HashMap::new();
    for weapon in receipt["weapons"].as_array().into_iter().flatten() {
        let Some(local) = weapon["source_local"].as_u64() else { continue };
        for slot in weapon["slots"].as_array().into_iter().flatten() {
            let text = |key: &str| slot[key].as_str().map(str::to_string);
            parts.insert((local as u32, slot["slot"].as_u64().unwrap_or_default() as u8), SlotParts { model: text("model"), default_model: text("default_model") });
        }
    }
    parts
}

pub fn read_source_mods(source: &Plugin) -> Result<SourceMods, String> {
    let error = |error: esp_authoring_core::error::EspError| error.to_string();
    let own = (source.masters().map_err(error)?.len() as u32) << 24;
    let search = SearchOptions { signatures: vec!["WEAP".into()], ..Default::default() };
    let mut weapons = Vec::new();
    for hit in source.search_records("*", &search).map_err(error)? {
        if hit.form_id & 0xFF00_0000 != own {
            continue;
        }
        let Some(record) = source.read_authoring_record(hit.form_id, false).map_err(error)? else { continue };
        weapons.extend(source_weapon(hit.form_id & 0x00FF_FFFF, &record));
    }
    let mut item_mods = HashMap::new();
    for imod in weapons.iter().flat_map(|weapon| weapon.mods.iter().map(|m| m.imod)) {
        if item_mods.contains_key(&imod) {
            continue;
        }
        let Some(record) = source.read_authoring_record(own | imod, false).map_err(error)? else { continue };
        let text = |key: &str| field(&record, key).and_then(Value::as_str).unwrap_or_default().to_string();
        item_mods.insert(imod, ItemModText { name: text("Name"), description: text("Description") });
    }
    Ok(SourceMods { plugin: source.name().to_owned(), weapons, item_mods, parts: HashMap::new() })
}

#[derive(Debug, Default, PartialEq)]
pub struct WeaponModReport {
    pub weapons: usize,
    pub mods: usize,
    /// Mods built without properties: their FNV effect has no FO4 analog.
    pub without_properties: BTreeMap<String, usize>,
    pub missing_loose_mods: usize,
    /// Mods with a split part mesh, and slot Standards carrying a stock part (every slot has a Standard).
    pub with_model: usize,
    pub default_parts: usize,
    pub perk_gated: usize,
}

fn add_keyword(record: &mut Value, keyword: Value) {
    let fields = record["fields"].as_array_mut().expect("record fields");
    match fields.iter().position(|entry| entry.get("Keywords").is_some()) {
        Some(at) => {
            let keywords = fields[at]["Keywords"].as_array_mut().expect("keyword list");
            if !keywords.contains(&keyword) {
                keywords.push(keyword);
            }
            let count = keywords.len();
            if let Some(entry) = fields.iter_mut().find(|entry| entry.get("KeywordCount").is_some()) {
                entry["KeywordCount"] = json!(count);
            }
        }
        None => {
            // MISC order: ... DEST, YNAM, ZNAM, KSIZ, KWDA, DATA.
            let at = fields.iter().position(|entry| entry.get("Data").is_some()).unwrap_or(fields.len());
            fields.splice(at..at, [json!({"KeywordCount": 1}), json!({"Keywords": [keyword]})]);
        }
    }
}

fn set_attach_parent_slots(record: &mut Value, slots: Vec<Value>) {
    let fields = record["fields"].as_array_mut().expect("record fields");
    fields.retain(|entry| entry.get("AttachParentSlots").is_none());
    // FO4 WEAP order: KWDA, DESC, INRD, APPR.
    let after = ["InstanceNaming", "Description", "Keywords"].iter().find_map(|key| fields.iter().position(|entry| entry.get(*key).is_some()));
    let at = after.map_or(fields.len(), |at| at + 1);
    fields.insert(at, json!({"AttachParentSlots": slots}));
}

/// Vanilla's two kinds: "Default" (the workbench and forced-default copies) of every slot's Standard, and "Random"
/// of every slot's collection. FO4 gives a spawned copy a non-default template its leveled list's filter allows;
/// `if_tmp_Random` is unrestricted, so unfiltered FNV/FO3 lists roll it.
fn set_object_templates(record: &mut Value, standards: Vec<Value>, collections: Vec<Value>) {
    let fields = record["fields"].as_array_mut().expect("record fields");
    fields.retain(|entry| entry.get("ObjectTemplates").is_none());
    let template = |name: &str, default: bool, keywords: Value, mods: Vec<Value>| {
        let includes: Vec<Value> = mods.into_iter().map(|m| json!({"Mod": m, "AttachPointIndex": 0, "Optional": false, "DontUseAll": true})).collect();
        json!({"LevelMin": 0, "UnknownByte4": 0, "LevelMax": 0, "UnknownByte6": 0, "ParentCombinationIndex": -1, "Default": default,
            "Keywords": keywords, "MinLevelForRanks": 0, "AltLevelsPerTier": 0, "Includes": includes, "Properties": [], "IsEditorOnly": true, "Name": name})
    };
    let templates = [
        template("Default", true, json!([]), standards),
        template("Random", false, json!([reference("Fallout4.esm", IF_TMP_RANDOM)]), collections),
    ];
    let at = fields.iter().position(|entry| entry.get("AttachParentSlots").is_some()).map_or(fields.len(), |at| at + 1);
    fields.insert(at, json!({"ObjectTemplates": templates}));
}

fn point_label(point: AttachPoint) -> String {
    match point {
        AttachPoint::Vanilla(AP_GUN_MAG) => "Magazine".into(),
        AttachPoint::Vanilla(AP_GUN_MUZZLE) => "Muzzle".into(),
        AttachPoint::Vanilla(_) => "Sights".into(),
        AttachPoint::Effect(label) => label.into(),
        AttachPoint::Slot(slot) => format!("Mod {slot}"),
    }
}

fn upsert_record(plugin: &Plugin, signature: &str, mut record: Value) -> Result<(), String> {
    record["signature"] = json!(signature);
    plugin.upsert_authoring_record(&record).map(drop).map_err(|error| format!("{}: {error}", record["eid"]))
}

/// New records take their ids by key (source WEAP, IMOD or slot) from `converter_ids` (the record run's). `perks` gates
/// the better recipes on Gun Nut / Science! (off for a user's own mod).
pub fn add_records(plugin: &Plugin, game: Game, source: &SourceMods, perks: bool, converter_ids: &mut ConverterIds) -> Result<WeaponModReport, String> {
    let name = plugin.name().to_owned();
    let prefix = tag(game).to_ascii_uppercase();
    let error = |error: esp_authoring_core::error::EspError| error.to_string();
    let own = (plugin.masters().map_err(error)?.len() as u32) << 24;
    // A re-run updates the records an earlier run added, matched by EditorID.
    let search = SearchOptions { signatures: ["KYWD", "OMOD", "COBJ"].map(String::from).to_vec(), ..Default::default() };
    let existing: HashMap<String, u32> = plugin
        .search_records(&format!("{prefix}_*"), &search)
        .map_err(error)?
        .into_iter()
        .filter(|hit| hit.form_id & 0xFF00_0000 == own)
        .filter_map(|hit| Some((hit.editor_id?, hit.form_id & 0x00FF_FFFF)))
        .collect();
    let mut ids = WindowIds::after_run(plugin.handle(), converter_ids, &name)?;
    let mut id = |eid: &str, key: ConverterKey| match existing.get(eid) {
        Some(&object_id) => Ok(object_id),
        None => ids.take_keyed(converter_ids, &key),
    };
    let src = |object_id: u32| form(&source.plugin, object_id);
    let fo4 = |object_id: u32| reference("Fallout4.esm", object_id);
    let mine = |object_id: u32| reference(&name, object_id);
    let white = json!({"ColorRed": 255, "ColorGreen": 255, "ColorBlue": 255});
    let signature = |object_id: u32| plugin.record_summary(own | object_id).ok().flatten().map(|summary| summary.signature);
    let mut report = WeaponModReport::default();
    let mut effect_points: BTreeMap<&'static str, u32> = BTreeMap::new();
    let mut loose_mod_values: HashMap<u32, f64> = HashMap::new();
    for weapon in &source.weapons {
        if signature(weapon.object_id).as_deref() != Some("WEAP") {
            continue;
        }
        let mut points: Vec<(AttachPoint, &SourceMod)> = Vec::new();
        for item_mod in &weapon.mods {
            if signature(item_mod.imod).as_deref() != Some("MISC") {
                report.missing_loose_mods += 1;
                continue;
            }
            let (mut point, _) = mod_properties(&item_mod.effect, item_mod.value_a, &weapon.base);
            if points.iter().any(|(taken, _)| *taken == point) {
                point = AttachPoint::Slot(item_mod.slot);
            }
            points.push((point, item_mod));
        }
        if points.is_empty() {
            continue;
        }
        let association = id(&format!("{prefix}_ma_{}", weapon.editor_id), ConverterKey::new("KYWD.legacy_ma", src(weapon.object_id)))?;
        upsert(plugin, "KYWD", association, &format!("{prefix}_ma_{}", weapon.editor_id), json!([{"CNAM": white}, {"Type": "ModAssociation"}]))?;
        let mut slots = Vec::new();
        let (mut standards, mut collections) = (Vec::new(), Vec::new());
        for (point, item_mod) in points {
            let attach_point = match point {
                AttachPoint::Vanilla(object_id) => fo4(object_id),
                AttachPoint::Effect(_) | AttachPoint::Slot(_) => {
                    let (eid, label, key) = match point {
                        AttachPoint::Effect(label) => {
                            (format!("{prefix}_ap_{}", label.replace(['.', ' '], "")), label.to_string(), ConverterKey::new("KYWD.legacy_ap", label))
                        }
                        _ => (
                            format!("{prefix}_ap_{}_Mod{}", weapon.editor_id, item_mod.slot),
                            format!("Mod {}", item_mod.slot),
                            ConverterKey::new("KYWD.legacy_ap", format_args!("{}|{}", src(weapon.object_id), item_mod.slot)),
                        ),
                    };
                    let object_id = match (point, effect_points.get(label.as_str())) {
                        (AttachPoint::Effect(_), Some(&object_id)) => object_id,
                        _ => {
                            let object_id = id(&eid, key)?;
                            upsert(plugin, "KYWD", object_id, &eid, json!([{"CNAM": white}, {"Type": "AttachPoint"}, {"Name": label}]))?;
                            if let AttachPoint::Effect(label) = point {
                                effect_points.insert(label, object_id);
                            }
                            object_id
                        }
                    };
                    mine(object_id)
                }
            };
            slots.push(attach_point.clone());
            let text = source.item_mods.get(&item_mod.imod).cloned().unwrap_or_default();
            let (_, properties) = mod_properties(&item_mod.effect, item_mod.value_a, &weapon.base);
            let properties = properties.unwrap_or_else(|_| {
                *report.without_properties.entry(item_mod.effect.clone()).or_default() += 1;
                Vec::new()
            });
            let imod_eid = plugin
                .record_summary(own | item_mod.imod)
                .ok()
                .flatten()
                .and_then(|summary| summary.editor_id)
                .unwrap_or_else(|| format!("Mod{}", item_mod.slot));
            let by_imod = format!("{}|{}", src(weapon.object_id), src(item_mod.imod));
            let by_slot = format!("{}|{}", src(weapon.object_id), item_mod.slot);
            let omod_eid = format!("{prefix}_mod_{}_{imod_eid}", weapon.editor_id);
            let omod = id(&omod_eid, ConverterKey::new("OMOD.legacy_weapon", &by_imod))?;
            let parts = source.parts.get(&(weapon.object_id, item_mod.slot)).cloned().unwrap_or_default();
            let mut fields = vec![json!({"Name": text.name})];
            if !text.description.is_empty() {
                fields.push(json!({"Description": text.description}));
            }
            if let Some(model) = &parts.model {
                fields.push(json!({"ModelFileName": model}));
            }
            fields.extend([
                json!({"Data": {"UnknownBool1": 0, "UnknownBool2": 0, "FormType": WEAP_FORM_TYPE, "MaxRank": 0, "LevelTierScaledOffset": 0,
                    "AttachPoint": attach_point, "AttachParentSlots": [], "Items": [{"Value1": 0}], "Includes": [], "Properties": properties}}),
                json!({"TargetOMODKeywords": [mine(association)]}),
                json!({"LooseMod": mine(item_mod.imod)}),
            ]);
            upsert(plugin, "OMOD", omod, &omod_eid, Value::Array(fields))?;
            // Every slot's way back to the stock weapon: the part the mod replaced, or nothing (vanilla's "No Muzzle").
            let standard_eid = format!("{prefix}_mod_{}_Mod{}_Standard", weapon.editor_id, item_mod.slot);
            let standard = id(&standard_eid, ConverterKey::new("OMOD.legacy_weapon", &by_slot))?;
            let mut fields = vec![json!({"Name": format!("Standard {}", point_label(point))})];
            if let Some(model) = &parts.default_model {
                fields.push(json!({"ModelFileName": model}));
                report.default_parts += 1;
            }
            fields.extend([
                json!({"Data": {"UnknownBool1": 0, "UnknownBool2": 0, "FormType": WEAP_FORM_TYPE, "MaxRank": 0, "LevelTierScaledOffset": 0,
                    "AttachPoint": attach_point, "AttachParentSlots": [], "Items": [{"Value1": 0}], "Includes": [], "Properties": []}}),
                json!({"TargetOMODKeywords": [mine(association)]}),
            ]);
            upsert(plugin, "OMOD", standard, &standard_eid, Value::Array(fields))?;
            // Free, like vanilla's co_Null_Muzzle.
            let recipe_eid = format!("{prefix}_co_{}_Mod{}_Standard", weapon.editor_id, item_mod.slot);
            upsert(plugin, "COBJ", id(&recipe_eid, ConverterKey::new("COBJ.legacy_weapon", &by_slot))?, &recipe_eid, json!([
                {"Description": ""},
                {"CreatedObject": mine(standard)},
                {"Data": {"CreatedObjectCount": 1, "Priority": 0}},
            ]))?;
            standards.push(mine(standard));
            let collection_eid = format!("{prefix}_modcol_{}_Mod{}", weapon.editor_id, item_mod.slot);
            let collection = id(&collection_eid, ConverterKey::new("OMOD.legacy_modcol", &by_slot))?;
            let include = |object_id: u32| json!({"Mod": mine(object_id), "MinimumLevel": 0, "Optional": 0, "DontUseAll": 1});
            let mut includes = vec![include(standard); STANDARDS_PER_MOD];
            includes.push(include(omod));
            upsert_record(plugin, "OMOD", json!({"form_id": format!("{collection:06X}"), "form_version": 131, "flags": MOD_COLLECTION_FLAGS,
                "eid": collection_eid, "fields": [
                    {"Description": ""},
                    {"Data": {"UnknownBool1": 0, "UnknownBool2": 0, "FormType": MOD_COLLECTION_FORM_TYPE, "MaxRank": 0, "LevelTierScaledOffset": 0,
                        "AttachPoint": attach_point, "AttachParentSlots": [], "Items": [{"Value1": 0}], "Includes": includes, "Properties": []}},
                ]}))?;
            collections.push(mine(collection));
            if parts.model.is_some() {
                report.with_model += 1;
            }
            let value = match loose_mod_values.get(&item_mod.imod) {
                Some(&value) => value,
                None => {
                    let mut misc = plugin.read_authoring_record(own | item_mod.imod, false).map_err(error)?.ok_or("loose mod MISC vanished")?;
                    let value = field(&misc, "Data").and_then(|data| data["Value"].as_f64()).unwrap_or_default();
                    add_keyword(&mut misc, fo4(OBJECT_TYPE_LOOSE_MOD));
                    upsert_record(plugin, "MISC", misc)?;
                    loose_mod_values.insert(item_mod.imod, value);
                    value
                }
            };
            let mut recipe = recipe_fields(&item_mod.effect, weapon.energy, value, perks);
            report.perk_gated += usize::from(recipe.iter().any(|entry| entry.get("CTDA").is_some()));
            recipe.extend([json!({"CreatedObject": mine(omod)}), json!({"Data": {"CreatedObjectCount": 1, "Priority": 0}})]);
            let recipe_eid = format!("{prefix}_co_{}_{imod_eid}", weapon.editor_id);
            upsert(plugin, "COBJ", id(&recipe_eid, ConverterKey::new("COBJ.legacy_weapon", &by_imod))?, &recipe_eid, Value::Array(recipe))?;
            report.mods += 1;
        }
        let mut record = plugin.read_authoring_record(own | weapon.object_id, false).map_err(error)?.ok_or("WEAP vanished")?;
        add_keyword(&mut record, mine(association));
        set_attach_parent_slots(&mut record, slots);
        set_object_templates(&mut record, standards, collections);
        upsert_record(plugin, "WEAP", record)?;
        report.weapons += 1;
    }
    Ok(report)
}

pub fn convert_legacy_weapon_mods(env: &PostEnv) -> UnifiedResult<usize> {
    let game = env.request.source_game;
    if !matches!(game, Game::Fnv | Game::Fo3) || env.request.target_game != Game::Fo4 {
        return Ok(0);
    }
    let Some(source_path) = env.request.source_plugins.first() else {
        log(env, LogLevel::Warn, "Legacy weapon mods skipped: no source plugin");
        return Ok(0);
    };
    let source = load_source(source_path).map_err(native)?;
    let mut mods = read_source_mods(&source).map_err(native)?;
    drop(source);
    let receipt = env.ctx.mod_path.join("debug/fnv_weapon_mod_parts.json");
    if let Some(value) = source_vfs::read(&receipt).ok().and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok()) {
        mods.parts = read_part_receipt(&value);
    }
    if mods.weapons.is_empty() {
        return Ok(0);
    }
    let path = env.ctx.mod_path.join(&env.ctx.output_plugin_name);
    let perks = !env.request.user_mod;
    let report = env.with_converter_ids(|ids| edit_written_plugin(&path, |plugin| add_records(plugin, game, &mods, perks, ids)))?;
    log(env, LogLevel::Info, &format!(
        "Legacy weapon mods: {} mod(s) on {} weapon(s), {} with a part mesh, {} standard part(s), {} perk-gated recipe(s); without FO4 properties {:?}; {} skipped without a loose-mod MISC",
        report.mods, report.weapons, report.with_model, report.default_parts, report.perk_gated, report.without_properties, report.missing_loose_mods
    ));
    Ok(report.mods)
}

fn load_source(path: &Path) -> Result<Plugin, String> {
    let options = LoadOptions { game: Some("fnv".into()), lazy_index: true, lazy_compressed: true, ..Default::default() };
    Plugin::load(path, &options).map_err(|error| format!("{}: {error}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use conv_core::converter_ids::{Registry, RegistryEntry};
    use std::path::PathBuf;

    const FNV_ESM: &str = "C:/Games/Fallout New Vegas/Data/FalloutNV.esm";

    fn fnv_source() -> Option<Plugin> {
        let path = std::env::var_os("FNV_ESM").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(FNV_ESM));
        source_vfs::is_file(&path).then(|| load_source(&path).unwrap())
    }

    fn read_weapon(source: &Plugin, object_id: u32) -> SourceWeapon {
        source_weapon(object_id, &source.read_authoring_record(object_id, false).unwrap().unwrap()).unwrap()
    }

    fn by_id(properties: &[Value], id: u16) -> Vec<&Value> {
        properties.iter().filter(|p| p["Property"] == id).collect()
    }

    #[test]
    fn fnv_10mm_and_scoped_9mm_mods_map_to_fo4_properties() {
        let Some(source) = fnv_source() else { return };
        let pistol = read_weapon(&source, 0x00434F);
        assert_eq!(pistol.editor_id, "Weap10mmPistol");
        assert_eq!(pistol.base, WeaponBase { damage: 22.0, clip: 12.0, weight: 3.0, spread: 1.3000000119209290 });
        let effects: Vec<_> = pistol.mods.iter().map(|m| (m.slot, m.imod, m.effect.as_str())).collect();
        assert_eq!(effects, [(1, 0x10C858, "IncreaseClipCapacity"), (2, 0x10C859, "DecreaseSpread"), (3, 0x129878, "Silence")]);

        let (point, mag) = mod_properties("IncreaseClipCapacity", 4.0, &pistol.base);
        assert_eq!(point, AttachPoint::Vanilla(AP_GUN_MAG));
        let mag = mag.unwrap();
        let ratio = f32::from_bits(mag[0]["Value1"].as_u64().unwrap() as u32);
        assert_eq!((12.0 * (1.0 + ratio)) as i32, 16, "12 + 4 rounds");
        let (point, silencer) = mod_properties("Silence", 0.0, &pistol.base);
        assert_eq!(point, AttachPoint::Vanilla(AP_GUN_MUZZLE));
        let silencer = silencer.unwrap();
        assert_eq!(by_id(&silencer, 59)[0]["Value1"], SOUND_LEVEL_SILENT);
        assert!(by_id(&silencer, 31).iter().any(|p| p["Value1"] == HAS_SILENCER));

        let scoped = read_weapon(&source, 0x0E3778);
        assert_eq!(scoped.editor_id, "WeapNV9mmPistol");
        let scope = scoped.mods.iter().find(|m| m.effect == "IncreaseZoom").expect("9mm scope mod");
        let (point, zoom) = mod_properties(&scope.effect, scope.value_a, &scoped.base);
        assert_eq!(point, AttachPoint::Vanilla(AP_GUN_SCOPE));
        let zoom = zoom.unwrap();
        assert_eq!(by_id(&zoom, 48)[0]["Value1"], 1);
        // FOV 15 against FNV's 75: about 5.8x, the vanilla x6 scope.
        assert_eq!(by_id(&zoom, 67)[0]["Value1"], 0x0AF2AA);

        assert!(!pistol.energy);
        let laser = read_weapon(&source, 0x004336);
        assert_eq!((laser.editor_id.as_str(), laser.energy), ("WeapLaserRifle", true));
    }

    #[test]
    fn recipes_scale_by_price_and_gate_on_the_skill_perk() {
        let counts = |fields: &[Value]| -> Vec<(String, u64)> {
            fields[0]["Components"].as_array().unwrap().iter()
                .map(|c| (c["ComponentsComponent"]["reference"]["object_id"].as_str().unwrap().to_string(), c["ComponentsCount"].as_u64().unwrap()))
                .collect()
        };
        let perk = |fields: &[Value]| fields.iter().find_map(|f| f.get("CTDA")).map(|c| c["Parameter1"]["value"]["reference"]["object_id"].as_str().unwrap().to_string());
        let cheap = recipe_fields("IncreaseClipCapacity", false, 75.0, true);
        assert_eq!(counts(&cheap), [("01FABC".into(), 4), ("03D294".into(), 2), ("01FAA5".into(), 3), ("01FABD".into(), 4)], "co_mod_10mm_Mag_Large");
        assert_eq!(perk(&cheap), None);
        let mid = recipe_fields("IncreaseClipCapacity", false, 1200.0, true);
        assert_eq!(counts(&mid), [("01FABC".into(), 6), ("03D294".into(), 3), ("01FAA5".into(), 5), ("01FABD".into(), 6)], "1.5x, rounded up");
        assert_eq!(perk(&mid).as_deref(), Some("04A0DA"), "Gun Nut 1");
        assert_eq!(perk(&recipe_fields("SplitBeam", true, 2200.0, true)).as_deref(), Some("0264DA"), "Science! 2");
        let own_mod = recipe_fields("IncreaseClipCapacity", false, 2200.0, false);
        assert_eq!(counts(&own_mod)[0].1, 8, "2x");
        assert_eq!(perk(&own_mod), None, "a user's own mod needs no perk");
    }

    #[test]
    fn stages_the_10mm_and_9mm_weapon_mods() {
        let Some(source) = fnv_source() else { return };
        let weapons = vec![read_weapon(&source, 0x00434F), read_weapon(&source, 0x0E3778)];
        let mut item_mods = HashMap::new();
        for imod in weapons.iter().flat_map(|w| w.mods.iter().map(|m| m.imod)) {
            item_mods.insert(imod, ItemModText { name: format!("Mod {imod:06X}"), description: "desc".into() });
        }
        let receipt = json!({"weapons": [{"source_local": 0x00434F, "slots": [
            {"slot": 1, "model": "Weapons\\B21_FNV\\Weap10mmPistol_00434F\\Mod1.nif", "default_model": "Weapons\\B21_FNV\\Weap10mmPistol_00434F\\Mod1Default.nif"},
            {"slot": 3, "model": "Weapons\\B21_FNV\\Weap10mmPistol_00434F\\Mod3.nif"},
        ]}]});
        let mods = SourceMods { plugin: source.name().to_owned(), weapons, item_mods, parts: read_part_receipt(&receipt) };
        let keep = std::env::var_os("WEAPON_MODS_STAGE_DIR").map(PathBuf::from);
        let temp = tempfile::tempdir().unwrap();
        let root = keep.unwrap_or_else(|| temp.path().to_path_buf());
        let stage = |dir: &Path| {
            let mut plugin = Plugin::new("WeaponModStage.esp", "fo4").unwrap();
            plugin.add_master("Fallout4.esm", 0).unwrap();
            for weapon in &mods.weapons {
                upsert(&plugin, "WEAP", weapon.object_id, &weapon.editor_id, json!([
                    {"FULL": weapon.editor_id},
                    {"KeywordCount": 1},
                    {"Keywords": [reference("Fallout4.esm", 0x03ADB3)]},
                    {"Data": {"Value": 10, "Weight": 1.0, "DamageBase": 10, "Capacity": 12}},
                ])).unwrap();
                for item_mod in &weapon.mods {
                    let value = if item_mod.imod == 0x10C858 { 2200 } else { 750 };
                    upsert(&plugin, "MISC", item_mod.imod, &format!("Imod{:06X}", item_mod.imod), json!([{"FULL": "mod"}, {"Data": {"Value": value, "Weight": 0.0}}])).unwrap();
                }
            }
            std::fs::create_dir_all(dir).unwrap();
            plugin.save(Some(&dir.join("WeaponModStage.esp"))).unwrap()
        };
        let path = stage(&root);
        let shipped = ConverterKey::new("OMOD.legacy_weapon", "falloutnv.esm:00434F|falloutnv.esm:10C858");
        let registry = std::sync::Arc::new(Registry::from_entries(vec![RegistryEntry { key: shipped.clone(), plugin: "WeaponModStage.esp".into(), object_id: 0xFF_F000 }]).unwrap());
        let mut ids = ConverterIds::new(registry.clone());
        let report = edit_written_plugin(&path, |plugin| add_records(plugin, Game::Fnv, &mods, true, &mut ids)).unwrap();
        assert_eq!((report.weapons, report.mods, report.missing_loose_mods, report.with_model, report.default_parts, report.perk_gated), (2, 5, 0, 2, 1, 1));
        assert_eq!(ids.get(&shipped).map(|e| e.object_id), Some(0xFF_F000));
        assert!(ids.resolved().iter().all(|e| e.object_id <= 0xFF_F000), "new keys go below the registry");
        let again = edit_written_plugin(&path, |plugin| add_records(plugin, Game::Fnv, &mods, true, &mut ids)).unwrap();
        assert_eq!(again, report);
        let mut second = ConverterIds::new(registry);
        edit_written_plugin(&stage(&root.join("second")), |plugin| add_records(plugin, Game::Fnv, &mods, true, &mut second)).unwrap();
        assert_eq!(second.run_text(), ids.run_text(), "a second run takes the same ids");

        let plugin = Plugin::load(&path, &LoadOptions { game: Some("fo4".into()), ..Default::default() }).unwrap();
        let counts = plugin.group_signatures().unwrap().into_iter().collect::<HashMap<_, _>>();
        // Per slot (5): mod, Standard and collection OMODs, mod and Standard recipes. 2 ma + the shared Accuracy point
        // (mag, muzzle, scope are FO4's).
        assert_eq!((counts["OMOD"], counts["COBJ"], counts["KYWD"]), (15, 10, 3));
        let own = 1 << 24;
        let by_eid = |eid: &str| {
            let hit = plugin.search_records(eid, &SearchOptions::default()).unwrap().into_iter().next().unwrap_or_else(|| panic!("{eid}"));
            (hit.form_id & 0x00FF_FFFF, plugin.read_authoring_record(hit.form_id, false).unwrap().unwrap())
        };
        let local = |value: &Value| u32::from_str_radix(value["reference"]["object_id"].as_str().unwrap(), 16).unwrap();
        let weapon = plugin.read_authoring_record(own | 0x00434F, false).unwrap().unwrap();
        let slots = field(&weapon, "AttachParentSlots").unwrap().as_array().unwrap();
        assert_eq!(slots.len(), 3);
        assert_eq!(field(&weapon, "Keywords").unwrap().as_array().unwrap().len(), 2);
        let templates = field(&weapon, "ObjectTemplates").unwrap();
        // The read drops default values: a non-default template has no "Default".
        assert_eq!((&templates[0]["Default"], templates[1].get("Default")), (&json!(true), None));
        assert_eq!(templates[0]["Includes"].as_array().unwrap().len(), 3, "every slot's Standard");
        assert_eq!(local(&templates[1]["Keywords"][0]), IF_TMP_RANDOM);
        let (standard_mag, standard) = by_eid("FNV_mod_Weap10mmPistol_Mod1_Standard");
        assert_eq!(local(&templates[0]["Includes"][0]["Mod"]), standard_mag);
        assert_eq!(field(&standard, "ModelFileName").unwrap(), "Weapons\\B21_FNV\\Weap10mmPistol_00434F\\Mod1Default.nif");
        assert!(field(&by_eid("FNV_mod_Weap10mmPistol_Mod3_Standard").1, "ModelFileName").is_none(), "no stock suppressor");
        let (collection_id, collection) = by_eid("FNV_modcol_Weap10mmPistol_Mod1");
        assert_eq!(local(&templates[1]["Includes"][0]["Mod"]), collection_id);
        assert_eq!(collection["flags"], MOD_COLLECTION_FLAGS);
        let data = field(&collection, "Data").unwrap();
        assert_eq!((data["FormType"].as_u64(), local(&data["AttachPoint"])), (Some(u64::from(MOD_COLLECTION_FORM_TYPE)), AP_GUN_MAG));
        let picks: Vec<_> = data["Includes"].as_array().unwrap().iter().map(|i| (local(&i["Mod"]), i["DontUseAll"].as_u64())).collect();
        assert_eq!(picks[..STANDARDS_PER_MOD], [(standard_mag, Some(1)); STANDARDS_PER_MOD]);
        assert_eq!(picks[STANDARDS_PER_MOD..], [(0xFF_F000, Some(1))]);
        let misc = plugin.read_authoring_record(own | 0x10C858, false).unwrap().unwrap();
        assert_eq!(field(&misc, "Keywords").unwrap()[0]["reference"]["object_id"], "135C17");
        let (omod_id, omod) = by_eid("FNV_mod_Weap10mmPistol_Imod10C858");
        assert_eq!(omod_id, 0xFF_F000);
        assert_eq!(field(&omod, "LooseMod").unwrap()["reference"]["object_id"], "10C858");
        assert_eq!(field(&omod, "Data").unwrap()["AttachPoint"]["reference"]["object_id"], "05D4D7");
        assert_eq!(field(&omod, "Data").unwrap()["Properties"][0]["Property"], 12);
        assert_eq!(field(&omod, "ModelFileName").unwrap(), "Weapons\\B21_FNV\\Weap10mmPistol_00434F\\Mod1.nif");
        let (_, recipe) = by_eid("FNV_co_Weap10mmPistol_Imod10C858");
        assert_eq!(field(&recipe, "Components").unwrap()[0]["ComponentsComponent"]["reference"]["object_id"], "01FABC", "springs, not the loose mod");
        assert_eq!(field(&recipe, "CTDA").unwrap()["Parameter1"]["value"]["reference"]["object_id"], "04A0DB", "Gun Nut 2 at 2200 caps");
        assert_eq!(local(field(&recipe, "CreatedObject").unwrap()), 0xFF_F000);
    }

    /// Rollout audit over every modded FalloutNV.esm weapon, on the meshes a regen converted (`FNV_CONVERTED_MESHES`,
    /// default the FNV mod): each single-mod part must rebuild its variant and the parts together each combination mesh
    /// (MWD3/5/6/7).
    #[test]
    #[ignore]
    fn audit_every_fnv_weapon_mod_split() {
        use nif_core_native::model::NifFile;
        use nif_core_native::weapon_mod_split::{rebuilds, select_mountable, split_mod};
        let Some(source) = fnv_source() else { return };
        let meshes = std::env::var_os("FNV_CONVERTED_MESHES").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../../mods/FNV/data/meshes")));
        let load = |path: &str| NifFile::load(meshes.join(path.replace('\\', "/"))).ok();
        let mods = read_source_mods(&source).unwrap();
        let (mut slots, mut verified, mut combos, mut combos_ok, mut missing) = (0, 0, 0, 0, Vec::new());
        for weapon in &mods.weapons {
            let record = source.read_authoring_record(weapon.object_id, false).unwrap().unwrap();
            let path = |key: &str| field(&record, key).and_then(Value::as_str).map(str::to_string);
            let Some(base) = path("MODL").and_then(|p| load(&p)) else {
                missing.push(format!("{} base", weapon.editor_id));
                continue;
            };
            let mut candidates = Vec::new();
            for (slot, key) in [(1u8, "ModelMod1"), (2, "ModelMod2"), (3, "ModelMod3")] {
                let Some(variant) = path(key).and_then(|p| load(&p)) else { continue };
                candidates.push((split_mod(&base, &variant, slot, &format!("FNVMod{slot}")), variant));
            }
            slots += candidates.len();
            let (splits, rejected) = select_mountable(&base, candidates);
            verified += splits.len();
            for (slot, reason) in rejected {
                missing.push(format!("{} slot {slot}: {reason}", weapon.editor_id));
            }
            for (key, slots_on) in [("ModelMod1And2", &[1u8, 2][..]), ("ModelMod1And3", &[1, 3]), ("ModelMod2And3", &[2, 3]), ("ModelMod12And3", &[1, 2, 3])] {
                if !slots_on.iter().all(|slot| splits.iter().any(|split| split.slot == *slot)) {
                    continue;
                }
                let Some(combo) = path(key).and_then(|p| load(&p)) else { continue };
                combos += 1;
                if rebuilds(&base, &splits, slots_on, &combo) {
                    combos_ok += 1;
                } else {
                    missing.push(format!("{} combo {key} does not rebuild", weapon.editor_id));
                }
            }
        }
        println!("{} weapons, {verified}/{slots} slots mount and rebuild their variant, {combos_ok}/{combos} combinations of mounted slots rebuild", mods.weapons.len());
        for line in &missing {
            println!("  {line}");
        }
    }
}

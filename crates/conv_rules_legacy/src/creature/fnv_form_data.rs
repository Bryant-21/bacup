//! `F4SE/Plugins/FusionPapyrus/FNVFormData/<plugin>.json`: the FNV record values Fallout 4 records have no field for, read by
//! FusionPapyrus (`TitansPure.h` is the format): a weapon's reload and attack animation bytes and flag words, a weapon or
//! armor's equipment type, an armor's rating and an armor or addon's biped slot mask and flags, a weapon or armor's repair
//! list (`RepairList`), sight FOV, scope model and the world model of each mod combination, a creature's type and a
//! package's type (`GetCurrentAIPackage`: every converted package is a Fallout 4 template package). Keys are `Plugin.esm:HEX`
//! of the converted record. Model paths keep the FNV spelling relative to `Meshes` (what `GetWeaponModel` hands scripts that
//! compare it with their own literals; the library resolves it to the converted `fnv\` mesh).

use std::path::{Path, PathBuf};

use conv_core::error::ConversionError;
use conv_core::plugin::Rec;
use conv_core::world::World as Out;
use conv_translate::default::zstring;
use serde_json::{json, Map, Value};

pub const FNV_FORM_DATA_DIR: &str = "F4SE/Plugins/FusionPapyrus/FNVFormData";

const RELOAD_ANIM_AT: usize = 15;
const SIGHT_FOV_AT: usize = 28;
const ATTACK_ANIM_AT: usize = 41;
const WEAPON_FLAGS1_AT: usize = 12;
const WEAPON_FLAGS2_AT: usize = 56;
/// MODL (mod combination 0) then MWD1..MWD7, in the library's index order.
const MODEL_SIGS: [&[u8; 4]; 8] = [b"MODL", b"MWD1", b"MWD2", b"MWD3", b"MWD4", b"MWD5", b"MWD6", b"MWD7"];

pub struct FnvFormDataOutput {
    pub catalog: Value,
    plugin: String,
}

impl FnvFormDataOutput {
    pub fn path(mod_path: &Path, plugin: &str) -> PathBuf {
        mod_path.join(FNV_FORM_DATA_DIR).join(format!("{plugin}.json"))
    }

    pub fn write(&self, mod_path: &Path) -> Result<(), ConversionError> {
        let path = Self::path(mod_path, &self.plugin);
        std::fs::create_dir_all(path.parent().unwrap()).map_err(ConversionError::external)?;
        std::fs::write(path, serde_json::to_vec_pretty(&self.catalog).map_err(ConversionError::external)?).map_err(ConversionError::external)
    }
}

fn mesh_relative(path: &str) -> String {
    let mut rest = path.trim().replace('/', "\\");
    for prefix in ["data\\", "meshes\\"] {
        if rest.to_ascii_lowercase().starts_with(prefix) {
            rest.drain(..prefix.len());
        }
    }
    rest
}

/// ETYP as FNV's equipment type code (-1 none .. 13).
fn insert_equip_type(entry: &mut Map<String, Value>, rec: &Rec) {
    if let Some(code) = rec.first(b"ETYP").and_then(|data| data.get(..4)) {
        entry.insert("EquipType".into(), json!(i32::from_le_bytes(code.try_into().unwrap())));
    }
}

/// The catalog entry of a source WEAP; `None` when it has no DNAM and no model.
pub fn weapon_entry(rec: &Rec) -> Option<Value> {
    let mut entry = Map::new();
    insert_equip_type(&mut entry, rec);
    if let Some(dnam) = rec.first(b"DNAM") {
        if let Some(&flags) = dnam.get(WEAPON_FLAGS1_AT) {
            entry.insert("WeaponFlags1".into(), json!(flags));
        }
        if let Some(flags) = dnam.get(WEAPON_FLAGS2_AT..WEAPON_FLAGS2_AT + 4) {
            entry.insert("WeaponFlags2".into(), json!(u32::from_le_bytes(flags.try_into().unwrap())));
        }
        if let Some(&byte) = dnam.get(RELOAD_ANIM_AT) {
            entry.insert("ReloadAnim".into(), json!(byte));
        }
        if let Some(&byte) = dnam.get(ATTACK_ANIM_AT) {
            entry.insert("AttackAnim".into(), json!(byte));
        }
        if let Some(fov) = dnam.get(SIGHT_FOV_AT..SIGHT_FOV_AT + 4) {
            let fov = f32::from_le_bytes(fov.try_into().unwrap());
            if fov.is_finite() {
                entry.insert("SightFOV".into(), json!(fov));
            }
        }
    }
    if let Some(scope) = rec.first(b"MOD3").map(zstring).filter(|path| !path.is_empty()) {
        entry.insert("ScopeModel".into(), json!(mesh_relative(&scope)));
    }
    let models: Vec<String> = MODEL_SIGS.iter().map(|sig| rec.first(sig).map(zstring).map(|path| mesh_relative(&path)).unwrap_or_default()).collect();
    if models.iter().any(|model| !model.is_empty()) {
        entry.insert("Models".into(), json!(models));
    }
    (!entry.is_empty()).then(|| Value::Object(entry))
}

pub fn creature_entry(rec: &Rec) -> Option<Value> {
    let kind = *rec.first(b"DATA")?.first()?;
    Some(json!({ "CreatureType": kind }))
}

/// The catalog entry of a source PACK: its PKDT type byte (FO3/FNV PKDT is 8 or 12 bytes, the type at 4).
pub fn package_entry(rec: &Rec) -> Option<Value> {
    let kind = *rec.first(b"PKDT").filter(|data| data.len() >= 8)?.get(4)?;
    Some(json!({ "PackageType": kind }))
}

/// The BMDT slot mask (`SlotsMask`) and general flags byte (`BipedMask`) of an ARMO or ARMA.
fn insert_biped_data(entry: &mut Map<String, Value>, rec: &Rec) {
    if let Some(bmdt) = rec.first(b"BMDT") {
        if let Some(slots) = bmdt.get(..4) {
            entry.insert("SlotsMask".into(), json!(u32::from_le_bytes(slots.try_into().unwrap())));
        }
        if let Some(&flags) = bmdt.get(4) {
            entry.insert("BipedMask".into(), json!(flags));
        }
    }
}

pub fn armor_entry(rec: &Rec) -> Option<Value> {
    let mut entry = Map::new();
    insert_equip_type(&mut entry, rec);
    insert_biped_data(&mut entry, rec);
    if let Some(rating) = rec.first(b"DNAM").and_then(|data| data.get(..2)) {
        entry.insert("ArmorRating".into(), json!(i16::from_le_bytes(rating.try_into().unwrap())));
    }
    Some(Value::Object(entry))
}

pub fn addon_entry(rec: &Rec) -> Option<Value> {
    let mut entry = Map::new();
    insert_biped_data(&mut entry, rec);
    Some(Value::Object(entry))
}

pub fn list_members(rec: &Rec) -> Vec<u32> {
    rec.subs.iter().filter(|sub| &sub.sig == b"LNAM" && sub.data.len() >= 4).map(|sub| u32::from_le_bytes(sub.data[..4].try_into().unwrap())).collect()
}

/// The catalog of the emitted weapons, armors and creatures; `None` when it has none. A weapon or armor with a repair
/// list (REPL) gets `RepairList`: the list's forms as converted keys.
pub fn prepare(out: &Out) -> Option<FnvFormDataOutput> {
    let source = out.source.as_ref()?;
    let mut forms = Map::new();
    let converted = |raw: u32| out.map_source(out.source_key(raw)).map(|key| format!("{}:{:06X}", out.name(key), key.local));
    for (sig, target_sig, entry) in [
        (b"WEAP", b"WEAP", weapon_entry as fn(&Rec) -> Option<Value>),
        (b"ARMO", b"ARMO", armor_entry),
        (b"ARMA", b"ARMA", addon_entry),
        (b"CREA", b"NPC_", creature_entry),
        (b"PACK", b"PACK", package_entry),
    ] {
        for &raw in source.form_ids(sig) {
            let Some(rec) = source.read(raw) else { continue };
            let Some(mut entry) = entry(&rec) else { continue };
            let repair: Vec<String> = rec
                .first(b"REPL")
                .and_then(|data| data.get(..4))
                .map(|data| u32::from_le_bytes(data.try_into().unwrap()))
                .and_then(|list| source.read(list))
                .map(|list| list_members(&list).into_iter().filter_map(converted).collect())
                .unwrap_or_default();
            if !repair.is_empty() {
                entry["RepairList"] = json!(repair);
            }
            if entry.as_object().is_some_and(|object| object.is_empty()) {
                continue;
            }
            let Some(key) = out
                .map_source(out.source_key(raw))
                .filter(|&k| out.is_target_plugin(k) && out.target_raw(k).and_then(|r| out.target_record(r)).is_some_and(|r| r.sig == *target_sig))
            else {
                continue;
            };
            forms.insert(format!("{}:{:06X}", out.name(key), key.local), entry);
        }
    }
    (!forms.is_empty()).then(|| FnvFormDataOutput { catalog: json!({ "forms": forms }), plugin: out.target.name.clone() })
}

#[cfg(test)]
mod tests {
    use super::*;
    use conv_core::plugin::Sub;

    fn rec(sig: &[u8; 4], subs: Vec<Sub>) -> Rec {
        Rec { sig: *sig, form_id: 0x800, flags: 0, version_control: 0, form_version: 15, version2: 0, subs }
    }

    fn sub(sig: &[u8; 4], data: Vec<u8>) -> Sub {
        Sub { sig: *sig, data }
    }

    fn text(sig: &[u8; 4], value: &str) -> Sub {
        sub(sig, [value.as_bytes(), &[0]].concat())
    }

    #[test]
    fn weapon_entry_reads_the_dnam_bytes_scope_and_the_eight_models() {
        let mut dnam = vec![0u8; 80];
        dnam[RELOAD_ANIM_AT] = 7;
        dnam[ATTACK_ANIM_AT] = 38;
        dnam[SIGHT_FOV_AT..SIGHT_FOV_AT + 4].copy_from_slice(&55.0f32.to_le_bytes());
        let weapon = rec(
            b"WEAP",
            vec![
                text(b"MODL", r"Weapons\Rifle\Rifle.nif"),
                sub(b"DNAM", dnam),
                text(b"MOD3", "Meshes/Weapons/Scope.nif"),
                text(b"MWD3", r"weapons\rifle\rifle_12.nif"),
            ],
        );
        let entry = weapon_entry(&weapon).unwrap();
        assert_eq!(entry["ReloadAnim"], 7);
        assert_eq!(entry["AttackAnim"], 38);
        assert_eq!(entry["SightFOV"], 55.0);
        assert_eq!(entry["ScopeModel"], r"Weapons\Scope.nif");
        assert_eq!(entry["Models"], json!([r"Weapons\Rifle\Rifle.nif", "", "", r"weapons\rifle\rifle_12.nif", "", "", "", ""]));
    }

    #[test]
    fn weapon_and_armor_entries_keep_equip_type_flags_rating_and_biped_data() {
        let mut dnam = vec![0u8; 64];
        dnam[WEAPON_FLAGS1_AT] = 0x44;
        dnam[WEAPON_FLAGS2_AT..WEAPON_FLAGS2_AT + 4].copy_from_slice(&0x3000u32.to_le_bytes());
        let weapon = weapon_entry(&rec(b"WEAP", vec![sub(b"ETYP", 2i32.to_le_bytes().to_vec()), sub(b"DNAM", dnam)])).unwrap();
        assert_eq!((weapon["EquipType"].as_i64(), weapon["WeaponFlags1"].as_i64(), weapon["WeaponFlags2"].as_i64()), (Some(2), Some(0x44), Some(0x3000)));

        let mut bmdt = 0x4_0004u32.to_le_bytes().to_vec();
        bmdt.extend([0x24, 0, 0, 0]);
        let mut armor_dnam = 1500i16.to_le_bytes().to_vec();
        armor_dnam.extend([0; 12]);
        let armor = armor_entry(&rec(b"ARMO", vec![sub(b"ETYP", (-1i32).to_le_bytes().to_vec()), sub(b"BMDT", bmdt.clone()), sub(b"DNAM", armor_dnam)])).unwrap();
        assert_eq!(armor, json!({ "EquipType": -1, "SlotsMask": 0x4_0004, "BipedMask": 0x24, "ArmorRating": 1500 }));
        assert_eq!(addon_entry(&rec(b"ARMA", vec![sub(b"BMDT", bmdt)])).unwrap(), json!({ "SlotsMask": 0x4_0004, "BipedMask": 0x24 }));
        assert_eq!(armor_entry(&rec(b"ARMO", vec![])).unwrap(), json!({}));
    }

    #[test]
    fn a_repair_list_is_its_lnam_members() {
        let list = rec(b"FLST", vec![sub(b"LNAM", 0x800u32.to_le_bytes().to_vec()), sub(b"EDID", vec![0]), sub(b"LNAM", 0x801u32.to_le_bytes().to_vec())]);
        assert_eq!(list_members(&list), [0x800, 0x801]);
    }

    #[test]
    fn package_entry_is_the_pkdt_type_byte() {
        let entry = package_entry(&rec(b"PACK", vec![sub(b"PKDT", vec![0, 0, 0, 0, 6, 0, 0, 0, 0, 0, 0, 0])])).unwrap();
        assert_eq!(entry, json!({ "PackageType": 6 }));
        assert_eq!(package_entry(&rec(b"PACK", vec![sub(b"PKDT", vec![0, 0, 0, 0, 4, 0, 0, 0])])).unwrap(), json!({ "PackageType": 4 }));
        assert!(package_entry(&rec(b"PACK", vec![sub(b"PKDT", vec![0, 0, 4, 0])])).is_none());
    }
}

//! Weapon attachment surgery against the goldens (`data/parity/b6/surgery.json`), with fake
//! NIF natives on both sides. Skipped unless `MK_PARITY_DIR` names the `data/parity` directory.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use base64::Engine as _;
use bacup_driver::assets::weapon_attachment_surgery::{
    AttachmentNifOps, SlotRecords, SurgeryInputs, SurgeryWeapon, run_weapon_attachment_surgery,
};
use bacup_driver::assets::weapon_report::{MetadataRow, WeaponDiagnosticStore};
use bacup_driver::model::models::AssetRef;
use serde_json::{Map, Value, json};

fn golden(name: &str) -> Option<Value> {
    let Some(dir) = std::env::var_os("MK_PARITY_DIR") else {
        eprintln!("skipped: MK_PARITY_DIR is not set");
        return None;
    };
    let path = PathBuf::from(dir).join("b6").join(name);
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    Some(serde_json::from_str(&text).expect("golden is JSON"))
}

fn text(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_string()
}

struct FakeOps {
    calls: RefCell<Vec<Value>>,
}

fn file_name(path: &Path) -> String {
    path.file_name().unwrap().to_string_lossy().into_owned()
}

impl AttachmentNifOps for FakeOps {
    fn root_name(&self, path: &Path) -> Result<String, String> {
        let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
        if text == "BAD" {
            return Err("cannot parse".into());
        }
        Ok(text.strip_prefix("ROOT=").unwrap_or(&text).to_string())
    }

    fn convert_sibling(&self, source: &Path, destination: &Path, weapon_role: &str, asset_prefix: &str, addon_index_map: &HashMap<i64, i64>) -> Result<(), String> {
        let name = file_name(source);
        let addon: Map<String, Value> = addon_index_map.iter().map(|(k, v)| (k.to_string(), json!(v))).collect();
        let role = (!weapon_role.is_empty()).then_some(weapon_role);
        self.calls.borrow_mut().push(json!(["convert", name, "fnv", "fo4", role, asset_prefix, addon]));
        if name.contains("raises") {
            return Err("explode".into());
        }
        if name.contains("unsupported") {
            return Err("boom; bang".into());
        }
        std::fs::write(destination, name).map_err(|e| e.to_string())
    }

    fn extract_attachment(&self, base: &Path, sibling: &Path, slot: u8, attachment: &Path) -> Result<usize, String> {
        let sibling_name = file_name(sibling);
        let suffix = sibling_name.split("_slot").nth(1).unwrap().to_string();
        self.calls.borrow_mut().push(json!(["extract", file_name(base), suffix, slot, file_name(attachment), "Weapon"]));
        std::fs::create_dir_all(attachment.parent().unwrap()).map_err(|e| e.to_string())?;
        std::fs::write(attachment, b"attachment").map_err(|e| e.to_string())?;
        let content = std::fs::read(sibling).map_err(|e| e.to_string())?;
        Ok(if content.windows(5).any(|w| w == b"empty") { 0 } else { 3 })
    }
}

#[test]
fn surgery_matches_baseline() {
    let Some(g) = golden("surgery.json") else { return };
    for profile in ["fnv", "fo3", "skyrim"] {
        let want = &g[profile];
        let tmp = tempfile::tempdir().unwrap();
        let mod_path = tmp.path().join("mod");
        for (rel, data) in g["bases"].as_object().unwrap() {
            let path = mod_path.join("data").join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, base64::engine::general_purpose::STANDARD.decode(data.as_str().unwrap()).unwrap()).unwrap();
        }
        let prefix = g["prefix"].as_str().unwrap();
        let weapons: Vec<SurgeryWeapon> = g["weapons"].as_array().unwrap().iter().map(|w| SurgeryWeapon { form_key: text(&w["form_key"]), editor_id: text(&w["editor_id"]) }).collect();
        let mut slot_records: SlotRecords = BTreeMap::new();
        for w in g["weapons"].as_array().unwrap() {
            for slot in w["slots"].as_array().unwrap() {
                let slot = slot.as_u64().unwrap() as u8;
                let eid = text(&w["editor_id"]);
                slot_records.insert((eid.clone(), slot), vec![format!("{prefix}_OMOD_{eid}_Mod{slot}"), format!("{prefix}_COBJ_{eid}_Mod{slot}")]);
            }
        }
        let metadata: Vec<(String, MetadataRow)> = g["weapons"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|w| !w["meta"].is_null())
            .map(|w| (text(&w["form_key"]), w["meta"].as_object().unwrap().clone()))
            .collect();
        let index: HashMap<String, &MetadataRow> = metadata.iter().map(|(key, row)| (key.clone(), row)).collect();
        let mut nif_assets: Vec<AssetRef> = g["nif_assets"]
            .as_array()
            .unwrap()
            .iter()
            .map(|a| AssetRef { asset_type: "nif".into(), source_path: text(&a[0]), resolved_path: a[1].as_str().map(str::to_string), ..Default::default() })
            .collect();
        nif_assets.push(AssetRef { asset_type: "texture".into(), source_path: "weapons/gun/combo1.nif".into(), resolved_path: Some("C:/x".into()), ..Default::default() });
        let addon: HashMap<i64, i64> = g["addon"].as_object().unwrap().iter().map(|(k, v)| (k.parse().unwrap(), v.as_i64().unwrap())).collect();
        let profile_id = if profile == "skyrim" { "skyrimse" } else { profile };
        let inputs = SurgeryInputs {
            mod_path: &mod_path,
            mod_prefix: prefix,
            source_profile_id: Some(profile_id),
            asset_prefix: "fnv",
            weapons: &weapons,
            nif_assets: &nif_assets,
            metadata_index: &index,
            addon_index_map: &addon,
        };
        let mut diagnostics = WeaponDiagnosticStore::default();
        let ops = FakeOps { calls: RefCell::new(Vec::new()) };
        let result = run_weapon_attachment_surgery(&inputs, &mut slot_records, &mut diagnostics, &ops);

        assert_eq!(json!(result.attachments_written), want["attachments_written"], "{profile}");
        assert_eq!(json!(result.slots_retracted), want["slots_retracted"], "{profile}");
        let logs: Vec<Value> = result.logs.iter().map(|(level, message)| json!([level, message])).collect();
        assert_eq!(Value::Array(logs), want["logs"], "{profile} logs");
        let mut remaining: Vec<Value> = slot_records.iter().map(|((eid, slot), records)| json!([eid, slot, records])).collect();
        remaining.sort_by_key(|row| row.to_string());
        let mut want_remaining: Vec<Value> = want["remaining_records"].as_array().unwrap().clone();
        want_remaining.sort_by_key(|row| row.to_string());
        assert_eq!(remaining, want_remaining, "{profile} records");
        let mut diag = Map::new();
        for (name, weapon) in &diagnostics.weapons {
            let slots: Map<String, Value> = weapon.slots.iter().map(|(slot, entry)| (slot.to_string(), serde_json::to_value(entry).unwrap())).collect();
            diag.insert(name.clone(), json!({"ammo_decision": weapon.ammo_decision, "slots": slots}));
        }
        assert_eq!(Value::Object(diag), want["diagnostics"], "{profile} diagnostics");
        // the golden also logs the combo source path, which the trait does not carry
        let calls: Vec<Value> = ops.calls.into_inner();
        let want_calls: Vec<Value> = want["calls"]
            .as_array()
            .unwrap()
            .iter()
            .map(|call| {
                let mut call = call.as_array().unwrap().clone();
                if call[0] == "convert" {
                    call.truncate(7);
                }
                Value::Array(call)
            })
            .collect();
        assert_eq!(calls, want_calls, "{profile} calls");
        let mut written: Vec<String> = walkdir::WalkDir::new(&mod_path)
            .into_iter()
            .filter_map(Result::ok)
            .filter(|e| e.file_type().is_file())
            .map(|e| e.path().strip_prefix(&mod_path).unwrap().to_string_lossy().replace(std::path::MAIN_SEPARATOR, "/"))
            .collect();
        written.sort();
        assert_eq!(json!(written), want["written"], "{profile} written");
    }
}

//! Post-phase weapon attachment surgery for FNV/FO3 weapon conversions. The NIF work goes through
//! [`AttachmentNifOps`] ([`NativeNifOps`] is the `nif_core` implementation).

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use super::weapon_report::{MetadataRow, WeaponDiagnosticStore};
use crate::api::LogLevel;
use crate::model::models::AssetRef;
use crate::util::paths::apply_asset_prefix_for_root;

const FNV_LIKE_IDS: [&str; 2] = ["fnv", "fo3"];

pub fn is_fnv_source(profile_id: Option<&str>) -> bool {
    profile_id.is_some_and(|id| FNV_LIKE_IDS.contains(&id))
}

#[derive(Debug, Default)]
pub struct SurgeryResult {
    pub attachments_written: usize,
    pub slots_retracted: usize,
    pub logs: Vec<(LogLevel, String)>,
}

pub trait AttachmentNifOps {
    /// Name of the first root block of the NIF at `path`.
    fn root_name(&self, path: &Path) -> Result<String, String>;
    /// Converts a source combo NIF for the weapon role; `Err` when unsupported or failed.
    fn convert_sibling(&self, source: &Path, destination: &Path, weapon_role: &str, asset_prefix: &str, addon_index_map: &HashMap<i64, i64>) -> Result<(), String>;
    /// Writes the attachment NIF for `slot` and patches the base; returns the copied block count.
    fn extract_attachment(&self, base: &Path, sibling: &Path, slot: u8, attachment: &Path) -> Result<usize, String>;
}

pub struct NativeNifOps {
    pub source_game: String,
    pub target_game: String,
}

impl AttachmentNifOps for NativeNifOps {
    fn root_name(&self, path: &Path) -> Result<String, String> {
        use nif_core_native::model::{NifFile, NifValue};
        let nif = NifFile::load(path).map_err(|e| e.to_string())?;
        let root_id = nif.header.footer_roots.iter().find(|id| **id >= 0).map_or(0, |id| *id as usize);
        Ok(match nif.blocks.get(root_id).and_then(|block| block.get_field("Name")) {
            Some(NifValue::String(name)) => name.clone(),
            _ => String::new(),
        })
    }

    fn convert_sibling(&self, source: &Path, destination: &Path, weapon_role: &str, asset_prefix: &str, addon_index_map: &HashMap<i64, i64>) -> Result<(), String> {
        let options = nif_core_native::convert_file::ConvertFileOptions {
            asset_prefix: Some(asset_prefix.to_string()),
            addon_index_map: addon_index_map.clone(),
            weapon_role: (!weapon_role.is_empty()).then(|| weapon_role.to_string()),
            ..Default::default()
        };
        let report = nif_core_native::convert_file::convert_nif_file(source, destination, &self.source_game, &self.target_game, None, &options)
            .map_err(|e| e.to_string())?;
        if report.supported {
            return Ok(());
        }
        Err(if report.errors.is_empty() { "unsupported".into() } else { report.errors.join("; ") })
    }

    fn extract_attachment(&self, base: &Path, sibling: &Path, slot: u8, attachment: &Path) -> Result<usize, String> {
        nif_core_native::weapon_attachment::extract_attachment(base, sibling, slot, attachment, "Weapon")
            .map(|report| report.blocks_copied)
            .map_err(|e| e.to_string())
    }
}

pub struct SurgeryWeapon {
    pub form_key: String,
    pub editor_id: String,
}

pub struct SurgeryInputs<'a> {
    pub mod_path: &'a Path,
    pub mod_prefix: &'a str,
    pub source_profile_id: Option<&'a str>,
    pub asset_prefix: &'a str,
    pub weapons: &'a [SurgeryWeapon],
    pub nif_assets: &'a [AssetRef],
    pub metadata_index: &'a HashMap<String, &'a MetadataRow>,
    pub addon_index_map: &'a HashMap<i64, i64>,
}

/// `weapon_slot_records`: `(weapon EditorID, slot) -> record EditorIDs`.
pub type SlotRecords = BTreeMap<(String, u8), Vec<String>>;

fn normalize_asset_key(path: &str) -> String {
    path.replace('\\', "/").to_lowercase()
}

fn association_keyword_eid(prefix: &str, weap_edid: &str) -> String {
    format!("{prefix}_KW_{weap_edid}Association")
}

fn attachment_nif_relpath(prefix: &str, weap_edid: &str, slot: u8) -> String {
    format!("weapons/{prefix}_{weap_edid}_Mod{slot}.nif")
}

fn metadata_string(metadata: Option<&&MetadataRow>, key: &str) -> Option<String> {
    metadata?.get(key)?.as_str().map(str::to_string)
}

/// Drops the slot's records and returns the EditorIDs to retract. Callers may discard
/// the return value.
fn retract_slot(slot_records: &mut SlotRecords, diagnostics: &mut WeaponDiagnosticStore, mod_prefix: &str, weap_eid: &str, slot: u8) -> Vec<String> {
    diagnostics.update_slot(weap_eid, slot, "retracted", false, 0);
    let mut retract: Vec<String> = slot_records.remove(&(weap_eid.to_string(), slot)).unwrap_or_default();
    if !slot_records.keys().any(|(owner, _)| owner == weap_eid) {
        retract.push(association_keyword_eid(mod_prefix, weap_eid));
    }
    retract.sort();
    retract.dedup();
    retract
}

pub fn run_weapon_attachment_surgery(
    inputs: &SurgeryInputs<'_>,
    slot_records: &mut SlotRecords,
    diagnostics: &mut WeaponDiagnosticStore,
    ops: &dyn AttachmentNifOps,
) -> SurgeryResult {
    let mut result = SurgeryResult::default();
    if !is_fnv_source(inputs.source_profile_id) {
        return result;
    }

    let asset_lookup: HashMap<String, &AssetRef> = inputs
        .nif_assets
        .iter()
        .filter(|asset| asset.asset_type == "nif")
        .map(|asset| (normalize_asset_key(&asset.source_path), asset))
        .collect();

    for weapon in inputs.weapons {
        let editor_id = &weapon.editor_id;
        let metadata = inputs
            .metadata_index
            .get(weapon.form_key.as_str())
            .or_else(|| inputs.metadata_index.get(format!("eid:{}", editor_id.to_lowercase()).as_str()));
        let base_source = match metadata_string(metadata, "base_model") {
            Some(source) if !source.trim().is_empty() => source,
            _ => continue,
        };

        let slot_numbers: Vec<u8> = [1u8, 2, 3].into_iter().filter(|slot| slot_records.contains_key(&(editor_id.clone(), *slot))).collect();
        if slot_numbers.is_empty() {
            continue;
        }

        let base_output_rel = apply_asset_prefix_for_root(&base_source, "Meshes");
        let base_output_path: PathBuf = inputs.mod_path.join("data").join(&base_output_rel);
        let retract_all = |slot_records: &mut SlotRecords, diagnostics: &mut WeaponDiagnosticStore, result: &mut SurgeryResult| {
            for slot in &slot_numbers {
                retract_slot(slot_records, diagnostics, inputs.mod_prefix, editor_id, *slot);
                result.slots_retracted += 1;
            }
        };
        if !source_vfs::is_file(&base_output_path) {
            retract_all(slot_records, diagnostics, &mut result);
            result.logs.push((LogLevel::Error, format!("{editor_id}: base NIF missing for surgery: {base_output_rel}")));
            continue;
        }

        let base_role = metadata_string(metadata, "weapon_role").unwrap_or_default();
        if base_role == "gun" {
            match ops.root_name(&base_output_path) {
                Err(error) => {
                    retract_all(slot_records, diagnostics, &mut result);
                    result.logs.push((LogLevel::Error, format!("{editor_id}: failed to read converted base NIF: {error}")));
                    continue;
                }
                Ok(name) if name != "Weapon" => {
                    retract_all(slot_records, diagnostics, &mut result);
                    result.logs.push((LogLevel::Error, format!("{editor_id}: converted base root is not named Weapon")));
                    continue;
                }
                Ok(_) => {}
            }
        }

        for slot in slot_numbers {
            let Some(sibling_source) = metadata_string(metadata, &format!("model_mod{slot}")).filter(|s| !s.trim().is_empty()) else {
                continue;
            };
            let sibling = asset_lookup.get(&normalize_asset_key(&sibling_source)).filter(|asset| asset.resolved_path.as_deref().is_some_and(|p| !p.is_empty()));
            let Some(sibling) = sibling else {
                retract_slot(slot_records, diagnostics, inputs.mod_prefix, editor_id, slot);
                result.slots_retracted += 1;
                result.logs.push((LogLevel::Error, format!("{editor_id} slot {slot}: source combo NIF missing")));
                continue;
            };

            let attachment_rel = apply_asset_prefix_for_root(&attachment_nif_relpath(inputs.mod_prefix, editor_id, slot), "Meshes");
            let attachment_path = inputs.mod_path.join("data").join(&attachment_rel);

            let attempt = tempfile::Builder::new().prefix("weapon_combo_").tempdir().map_err(|e| e.to_string()).and_then(|temp_dir| {
                let temp_sibling = temp_dir.path().join(format!("{editor_id}_slot{slot}.nif"));
                ops.convert_sibling(Path::new(sibling.resolved_path.as_deref().unwrap_or_default()), &temp_sibling, &base_role, inputs.asset_prefix, inputs.addon_index_map)?;
                ops.extract_attachment(&base_output_path, &temp_sibling, slot, &attachment_path)
            });
            let blocks_copied = match attempt {
                Ok(blocks) => blocks,
                Err(error) => {
                    retract_slot(slot_records, diagnostics, inputs.mod_prefix, editor_id, slot);
                    result.slots_retracted += 1;
                    result.logs.push((LogLevel::Error, format!("{editor_id} slot {slot}: attachment surgery failed: {error}")));
                    continue;
                }
            };
            if blocks_copied == 0 {
                retract_slot(slot_records, diagnostics, inputs.mod_prefix, editor_id, slot);
                result.slots_retracted += 1;
                result.logs.push((LogLevel::Warn, format!("{editor_id} slot {slot}: empty diff; retracting slot records")));
                continue;
            }

            diagnostics.update_slot(editor_id, slot, "ok", true, blocks_copied as i64);
            result.attachments_written += 1;
            result.logs.push((LogLevel::Info, format!("{editor_id} slot {slot}: wrote attachment {attachment_rel}")));
        }
    }
    result
}

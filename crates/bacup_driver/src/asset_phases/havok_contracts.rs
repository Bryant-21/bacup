use std::path::{Path, PathBuf};

use super::error::AssetPhaseError;
use crate::api::LogLevel;
use crate::system::target_assets::TargetAssetStore;

const WEAPON_BEHAVIOR_CONTRACT: &str = "meshes/actors/character/behaviors/weaponbehavior.hkx";

pub type PhaseLog<'a> = &'a mut dyn FnMut(LogLevel, &str);

pub fn is_fo4_havok_contract(path: &str) -> bool {
    let lower = path.to_lowercase();
    ["/behaviors/", "/characters/", "/characterassets/", "/uniquebehaviors/broadsiderfx/"].iter().any(|dir| lower.contains(dir))
        || (lower.starts_with("meshes/actors/") && lower.contains("/animations/"))
}

fn stage_fo4_havok_tree(store: &dyn TargetAssetStore, log: PhaseLog) -> Result<PathBuf, AssetPhaseError> {
    let contracts: Vec<String> =
        store.list_assets("meshes/", ".hkx").into_iter().filter(|path| is_fo4_havok_contract(path)).collect();
    if !contracts.iter().any(|path| path == WEAPON_BEHAVIOR_CONTRACT) {
        return Err(AssetPhaseError::MissingTarget("FO4 target asset index is missing the WeaponBehavior contract"));
    }
    log(LogLevel::Info, &format!("[HKX] resolved {} FO4 behavior contract files from the target archives", contracts.len()));
    Ok(store.data_root())
}

/// The extracted FO4 root when there is one, else the store's archive mount (checked for the Havok contracts).
pub fn fo4_behavior_contracts_root(
    target_extracted_dir: Option<&Path>,
    store: Option<&dyn TargetAssetStore>,
    log: PhaseLog,
) -> Result<Option<PathBuf>, AssetPhaseError> {
    if let Some(dir) = target_extracted_dir.filter(|d| !d.as_os_str().is_empty() && source_vfs::is_dir(&d)) {
        return Ok(Some(dir.to_path_buf()));
    }
    store.map(|store| stage_fo4_havok_tree(store, log)).transpose()
}

pub fn target_havok_contract_root(
    source_game: &str,
    target_game: &str,
    mod_path: &Path,
    target_extracted_dir: Option<&Path>,
    store: Option<&dyn TargetAssetStore>,
    log: PhaseLog,
) -> Result<Option<PathBuf>, AssetPhaseError> {
    let fo76_to_fo4 = source_game.eq_ignore_ascii_case("fo76") && target_game.eq_ignore_ascii_case("fo4");
    let has_plan = source_vfs::is_file(&mod_path.join("debug/fo76_behaviors/plan.json"));
    if fo76_to_fo4 && !has_plan {
        log(
            LogLevel::Warn,
            "[HKX] FO76 behavior ports skipped: debug/fo76_behaviors/plan.json is missing; run from Translate Records to rebuild it",
        );
    }
    match store {
        Some(store) if fo76_to_fo4 && has_plan => stage_fo4_havok_tree(store, log).map(Some),
        _ => fo4_behavior_contracts_root(target_extracted_dir, store, log),
    }
}

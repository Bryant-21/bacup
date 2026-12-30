use std::fs;
use std::path::{Path, PathBuf};

use conv_translate::maps::layouts::SKYRIM_PRECIPITATION_MATERIALS;
use conversion_native::game::Game;
use materials_native::bgem::{self, BgemData};
use materials_native::base::BaseHeader;
use serde_json::Value;

use crate::api::LogLevel;
use crate::assets::source_reextract;
use crate::catalogs::source::{CatalogError, Plugin};
use crate::catalogs::{
    animation_bridge, battle_music, camp_scrap, camp_snap, camp_wallpapers, diseases, infestations, perk_card_extras,
    pets, pipboy_quest, player_ghoul, realtime_vats,
};
use crate::tales_ui::pet_progression;
use crate::unified::error::{UnifiedError, UnifiedResult};
use crate::unified::post::table::PostEnv;

const VAULTBOY_SWF_TREES: [(&str, &str); 2] = [
    ("interface/components/vaultboys", "Interface/Components/VaultBoys"),
    ("interface/components/quest vault boys", "Interface/Components/Quest Vault Boys"),
];

const TALES_ROOT: &str = "F4SE/Plugins/B21_TalesFromAppalachia";

// CampWallpapers.json is deliberately absent: Tales still reads it until that catalog migrates.
const LEGACY_TALES_CATALOGS: [&str; 30] = [
    "respawn.json",
    "WeaponModelSwaps.json",
    "FoodSpoilage.json",
    "perk_card_extras.json",
    "Diseases.json",
    "challenges.json",
    "exploration_challenges.json",
    "combat_perks.json",
    "contextual_loot.json",
    "daily_ops_refs.json",
    "daily_ops_entrances.json",
    "daily_ops_voice.json",
    "emotes.json",
    "EquipmentBonusCurves.json",
    "PerkCards.json",
    "GoldBullion.json",
    "Stamps.json",
    "TadpoleBadges.json",
    "PossumBadges.json",
    "infestations.json",
    "LegendaryPerks.json",
    "player_ghoul.json",
    "player_mutations.json",
    "pets.json",
    "quest_categories.json",
    "realtime_vats.json",
    "reputation.json",
    "LeveledLists/SeventySix.json",
    "NpcStats/SeventySix.json",
    "ObjectiveAreas/B21_DailyOps.json",
];

// Catalog folders that moved from Tales to the standalone B21 mods: (Tales folder, owner, owner folder).
const SPLIT_CATALOG_DIRS: [(&str, &str, &str); 3] = [
    ("Condition", "B21_CND", "Condition"),
    ("Challenges", "B21_Challenges", "Challenges"),
    ("FoodSpoilage", "B21_FoodSpoilage", "FoodSpoilage"),
];

pub(super) fn native(error: impl std::fmt::Display) -> UnifiedError {
    UnifiedError::Native(error.to_string())
}

pub(super) fn log(env: &PostEnv, level: LogLevel, message: &str) {
    env.runner.emit_log(level, message);
}

pub(super) fn is_fo76_fo4(env: &PostEnv) -> bool {
    (env.request.source_game, env.request.target_game) == (Game::Fo76, Game::Fo4)
}

pub(super) fn source_plugin<'a>(env: &'a PostEnv) -> UnifiedResult<&'a Plugin> {
    env.inputs.source().map_err(native)
}

pub(super) fn source_sha256<'a>(env: &'a PostEnv) -> UnifiedResult<&'a str> {
    env.inputs.source_sha256().map_err(native)
}

pub(super) fn converted_plugin<'a>(env: &'a PostEnv) -> UnifiedResult<&'a Plugin> {
    env.inputs.converted().map_err(native)
}

pub(super) fn source_data<'a>(env: &'a PostEnv) -> UnifiedResult<&'a Path> {
    env.ctx
        .source_data_dir
        .as_deref()
        .ok_or_else(|| UnifiedError::Invalid("source_data_dir is not set".into()))
}

pub(super) fn target_data<'a>(env: &'a PostEnv) -> Option<&'a Path> {
    env.ctx.target_data_dir.as_deref().or(env.request.target_data_dir.as_deref())
}

pub(super) fn count(catalog: &Value, key: &str) -> usize {
    catalog[key].as_array().map_or(0, Vec::len)
}

pub(super) fn names(catalog: &Value, key: &str) -> Vec<String> {
    catalog[key].as_array().into_iter().flatten().filter_map(|v| v.as_str().map(str::to_owned)).collect()
}

pub fn remove_legacy_tales_catalogs(root: &Path) -> Vec<PathBuf> {
    let mut removed = relocate_split_catalogs(root);
    for name in LEGACY_TALES_CATALOGS {
        let path = root.join(TALES_ROOT).join(name);
        if source_vfs::is_file(&path) && fs::remove_file(&path).is_ok() {
            removed.push(path);
        }
    }
    if !removed.is_empty() {
        log::info!("removed {} legacy Tales catalog(s) under {}", removed.len(), root.display());
    }
    removed
}

/// Moves converted catalogs from the Tales folder to the split mod that reads them now; a newer catalog already there wins.
fn relocate_split_catalogs(root: &Path) -> Vec<PathBuf> {
    let mut moved = Vec::new();
    for (feature, owner, owner_feature) in SPLIT_CATALOG_DIRS {
        let old_dir = root.join(TALES_ROOT).join(feature);
        let Ok(entries) = fs::read_dir(&old_dir) else { continue };
        let new_dir = root.join("F4SE/Plugins").join(owner).join(owner_feature);
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().is_none_or(|ext| !ext.eq_ignore_ascii_case("json")) {
                continue;
            }
            let destination = new_dir.join(entry.file_name());
            let done = if source_vfs::exists(&destination) {
                fs::remove_file(&path).is_ok()
            } else {
                fs::create_dir_all(&new_dir).is_ok() && fs::rename(&path, &destination).is_ok()
            };
            if done {
                moved.push(path);
            }
        }
        let _ = fs::remove_dir(&old_dir);
    }
    moved
}

pub fn restore_ui_sources(env: &PostEnv) -> UnifiedResult<usize> {
    if !is_fo76_fo4(env) {
        return Ok(0);
    }
    let Some(root) = env.ctx.source_data_dir.as_deref() else { return Ok(0) };
    let dirs = if env.ctx.source_archive_dirs.is_empty() {
        &env.request.source_archive_dirs
    } else {
        &env.ctx.source_archive_dirs
    };
    let result = source_reextract::restore_missing_ui_sources(root, dirs);
    if !result.restored.is_empty() {
        let shown = result.restored.iter().take(10).cloned().collect::<Vec<_>>().join(", ");
        let more = if result.restored.len() > 10 { format!(" (+{} more)", result.restored.len() - 10) } else { String::new() };
        log(
            env,
            LogLevel::Warn,
            &format!(
                "Re-extracted {} missing FO76 UI source file(s) from the game archives: {shown}{more}",
                result.restored.len()
            ),
        );
    }
    for (rel, reason) in &result.failed {
        log(env, LogLevel::Error, &format!("Could not re-extract {rel}: {reason}"));
    }
    if !result.failed.is_empty() {
        let first: Vec<&str> = result.failed.iter().take(5).map(|(rel, _)| rel.as_str()).collect();
        return Err(UnifiedError::Invalid(format!(
            "{} FO76 UI source file(s) could not be re-extracted: {}",
            result.failed.len(),
            first.join(", ")
        )));
    }
    Ok(result.restored.len())
}

pub fn copy_vaultboy_swfs(env: &PostEnv) -> UnifiedResult<usize> {
    if !is_fo76_fo4(env) {
        return Ok(0);
    }
    let source_root = source_data(env)?;
    let output_root = env.ctx.mod_path.join("data");
    let mut copied = 0;
    for (source_relative, output_relative) in VAULTBOY_SWF_TREES {
        let tree = source_root.join(source_relative);
        if !source_vfs::is_dir(&tree) {
            log(env, LogLevel::Warn, &format!("FO76 VaultBoy SWF tree not found: {}", tree.display()));
            continue;
        }
        let mut files: Vec<PathBuf> = source_vfs::walk_files(&tree)
            .into_iter()
            .filter(|path| path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("swf")))
            .collect();
        files.sort();
        for file in files {
            let relative = file.strip_prefix(&tree).map_err(native)?;
            let destination = output_root.join(output_relative).join(relative);
            if let Some(parent) = destination.parent() {
                crate::util::named_fs::create_dir_all(parent)?;
            }
            crate::util::named_fs::write(&destination, crate::util::named_fs::source::read(&file)?)?;
            copied += 1;
        }
    }
    log(env, LogLevel::Info, &format!("Copied {copied} FO76 VaultBoy SWF asset(s)"));
    Ok(copied)
}

pub fn convert_pets(env: &PostEnv) -> UnifiedResult<usize> {
    if !is_fo76_fo4(env) {
        return Ok(0);
    }
    let catalog = pets::emit_pet_catalog(
        source_plugin(env)?,
        converted_plugin(env)?,
        source_sha256(env)?,
        &env.ctx.mod_path,
        Some(source_data(env)?),
        &|source: &Path, output: &Path| {
            pet_progression::convert(source, output)
                .unwrap_or_else(|error| serde_json::json!({"available": false, "reason": error.to_string()}))
        },
    )
    .map_err(native)?;
    log(
        env,
        LogLevel::Info,
        &format!("Pet runtime catalog: {} variants, {} apparel records", count(&catalog, "pets"), count(&catalog, "apparel")),
    );
    let progression = &catalog["progression"];
    if progression["available"] == true {
        log(env, LogLevel::Info, "Pet progression board converted");
    } else {
        log(env, LogLevel::Warn, progression["reason"].as_str().unwrap_or_default());
    }
    Ok(1)
}

pub fn convert_player_ghoul(env: &PostEnv) -> UnifiedResult<usize> {
    if !is_fo76_fo4(env) {
        return Ok(0);
    }
    let source = source_plugin(env)?;
    let source_root = env.ctx.source_data_dir.as_deref().or(source.path.parent());
    let converted = converted_plugin(env)?;
    let open_target = |path: &Path| env.inputs.target(path);
    let catalog = player_ghoul::emit_player_ghoul(
        source,
        converted,
        source_sha256(env)?,
        &env.ctx.mod_path,
        target_data(env),
        source_root,
        &open_target,
    )
    .map_err(native)?;
    let base_dir = target_data(env).or(converted.path.parent());
    let base_plugin = base_dir.map(|dir| dir.join("Fallout4.esm")).filter(|path| source_vfs::is_file(&path));
    let base_plugin = base_plugin.as_deref().map(open_target).transpose().map_err(native)?;
    perk_card_extras::emit_catalog(source, converted, &env.ctx.mod_path, base_plugin.as_deref()).map_err(native)?;
    // Tales turns diseases off without it; never at the ghoul catalog's expense.
    if let Err(error) = diseases::emit_catalog(source, converted, &env.ctx.mod_path, base_dir, &open_target) {
        log(env, LogLevel::Warn, &format!("Diseases.json not written: {error}"));
    }
    log(
        env,
        LogLevel::Info,
        &format!(
            "Player ghoul catalog: {} cards, {} chems; appearance fallback",
            count(&catalog, "cards"),
            count(&catalog, "chems")
        ),
    );
    Ok(1)
}

pub fn convert_infestations(env: &PostEnv) -> UnifiedResult<usize> {
    if !is_fo76_fo4(env) {
        return Ok(0);
    }
    let mod_path = &env.ctx.mod_path;
    let source_root = source_data(env)?;
    // An unreadable plugin skips Infestations.
    let result = env.inputs.source().and_then(|source| {
        infestations::convert_infestations(source_root, mod_path, source, env.inputs.converted()?)
    });
    let result = match result {
        Ok(result) => result,
        Err(error @ CatalogError::Invalid(_)) => return infestations_skipped(env, &error),
        Err(CatalogError::Io(error)) if error.kind() == std::io::ErrorKind::NotFound => {
            return infestations_skipped(env, &CatalogError::Io(error));
        }
        Err(error) => return Err(native(error)),
    };
    for line in infestation_summary(&result["catalog"]) {
        log(env, LogLevel::Info, &format!("Infestations: {line}"));
    }
    Ok(count(&result["presentation"], "files") + 1)
}

/// Tales disables Infestations when these are absent; stale ones would describe another build.
fn infestations_skipped(env: &PostEnv, error: &CatalogError) -> UnifiedResult<usize> {
    let mod_path = &env.ctx.mod_path;
    let _ = fs::remove_file(mod_path.join(mk_core::plugin_catalog::catalog_path(infestations::FEATURE, infestations::PLUGIN)));
    let _ = fs::remove_file(mod_path.join("F4SE/Plugins/FusionMap/infestations/presentation.json"));
    let legacy = mod_path.join("PrismaUI_F4/views/B21_FullScreenMap/tales/infestations");
    for name in ["fog0.png", "fog1.png", "fog2.png", "presentation.json", "map-extension.js"] {
        let _ = fs::remove_file(legacy.join(name));
    }
    let mut directory = legacy;
    while directory != *mod_path && fs::remove_dir(&directory).is_ok() {
        if !directory.pop() {
            break;
        }
    }
    log(env, LogLevel::Warn, &format!("Infestations skipped: {error}"));
    Ok(0)
}

fn infestation_summary(catalog: &Value) -> Vec<String> {
    let sites = catalog["sites"].as_array().map_or(&[][..], Vec::as_slice);
    let rows = catalog["regions"].as_array().map_or(&[][..], Vec::as_slice);
    let by_region: Vec<String> = rows
        .iter()
        .map(|row| {
            let at_location = sites.iter().filter(|site| site["region"] == row["location"]).count();
            format!("{}={at_location}", row["key"].as_str().unwrap_or_default())
        })
        .collect();
    let skipped: Vec<String> = catalog["skipped"]
        .as_object()
        .into_iter()
        .flatten()
        .map(|(key, value)| format!("{key}={value}"))
        .collect();
    vec![
        format!("{} sites, {} factions, {} boss mutations", sites.len(), count(catalog, "factions"), count(catalog, "mutations")),
        format!("sites by region: {}", by_region.join(", ")),
        format!("skipped: {}", skipped.join(", ")),
    ]
}

pub fn convert_quest_tabs(env: &PostEnv) -> UnifiedResult<usize> {
    if !is_fo76_fo4(env) {
        return Ok(0);
    }
    let source_root = source_data(env)?;
    match pipboy_quest::inspect_presentation(source_root) {
        Ok(_) => {}
        Err(error @ CatalogError::Invalid(_)) => return quest_tabs_skipped(env, &error),
        Err(CatalogError::Io(error)) if error.kind() == std::io::ErrorKind::NotFound => {
            return quest_tabs_skipped(env, &CatalogError::Io(error));
        }
        Err(error) => return Err(native(error)),
    }
    let catalog =
        pipboy_quest::emit_quest_catalog(source_plugin(env)?, converted_plugin(env)?, source_sha256(env)?, source_root, &env.ctx.mod_path)
            .map_err(native)?;
    log(env, LogLevel::Info, &format!("Pip-Boy quest catalog mapped {} quests", count(&catalog, "quests")));
    Ok(1)
}

fn quest_tabs_skipped(env: &PostEnv, error: &CatalogError) -> UnifiedResult<usize> {
    let output = mk_core::plugin_catalog::catalog_path(pipboy_quest::FEATURE, "SeventySix.esm");
    let _ = fs::remove_file(env.ctx.mod_path.join(output));
    log(env, LogLevel::Warn, &format!("Pip-Boy quest tabs skipped: {error}"));
    Ok(0)
}

pub fn prepare_camp_wallpapers(env: &PostEnv) -> UnifiedResult<usize> {
    if !is_fo76_fo4(env) {
        return Ok(0);
    }
    let result = camp_wallpapers::emit_camp_wallpapers(source_plugin(env)?, converted_plugin(env)?, &env.ctx.mod_path)
        .map_err(native)?;
    for (key, label) in [("missing_converted", "unconverted forms"), ("missing_meshes", "missing meshes")] {
        let items = names(&result, key);
        if !items.is_empty() {
            let shown = items.iter().take(10).cloned().collect::<Vec<_>>().join(", ");
            log(env, LogLevel::Warn, &format!("CAMP wallpapers: {} {label}: {shown}", items.len()));
        }
    }
    let unrepaired: Vec<String> = result["unrepaired_meshes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| item["mesh"].as_str().map(str::to_owned))
        .collect();
    if !unrepaired.is_empty() {
        let shown = unrepaired.iter().take(10).cloned().collect::<Vec<_>>().join(", ");
        log(
            env,
            LogLevel::Warn,
            &format!("CAMP wallpapers: {} meshes keep their own navmesh cutters: {shown}", unrepaired.len()),
        );
    }
    let wallpapers = count(&result, "wallpapers");
    log(
        env,
        LogLevel::Info,
        &format!(
            "CAMP wallpapers: {wallpapers} wallpapers, {} meshes given their wall's connect points or cutters",
            count(&result, "repaired_meshes")
        ),
    );
    Ok(wallpapers)
}

pub fn prepare_camp_snap(env: &PostEnv) -> UnifiedResult<usize> {
    if !is_fo76_fo4(env) {
        return Ok(0);
    }
    let result = camp_snap::emit_camp_snap(source_plugin(env)?, &env.ctx.mod_path).map_err(native)?;
    log(
        env,
        LogLevel::Info,
        &format!(
            "CAMP snapping: {} node types, {} templates, {} forms ({} without snap nodes)",
            result.node_types, result.templates, result.forms, result.skipped_forms
        ),
    );
    Ok(result.forms)
}

pub fn prepare_camp_scrap(env: &PostEnv) -> UnifiedResult<usize> {
    if !is_fo76_fo4(env) {
        return Ok(0);
    }
    let target = target_data(env).ok_or_else(|| UnifiedError::Invalid("CAMP scrapping needs Fallout 4's data directory".into()))?;
    let result =
        camp_scrap::emit_camp_scrap(source_plugin(env)?, target, &env.ctx.mod_path, &|path: &Path| env.inputs.target(path))
            .map_err(native)?;
    if !result.missing_masters.is_empty() {
        log(env, LogLevel::Warn, &format!("CAMP scrapping: FO4 masters not found: {}", result.missing_masters.join(", ")));
    }
    let tiers: Vec<String> = result.tiers.iter().map(|(tier, count)| format!("{count} by {tier}")).collect();
    log(
        env,
        LogLevel::Info,
        &format!(
            "CAMP scrapping: {} FO76 deletable objects given FO4 scrap recipes ({})",
            result.objects,
            tiers.join(", ")
        ),
    );
    Ok(result.objects)
}

pub fn emit_realtime_vats_catalog(env: &PostEnv) -> UnifiedResult<usize> {
    if !is_fo76_fo4(env) {
        return Ok(0);
    }
    let catalog = realtime_vats::emit_from_plugin(source_plugin(env)?, &env.ctx.mod_path, source_data(env)?).map_err(native)?;
    log(
        env,
        LogLevel::Info,
        &format!("Real-time VATS catalog: {} Luck curve points", count(&catalog, "luck_critical_charge_curve")),
    );
    Ok(1)
}

fn bridge_source_roots(env: &PostEnv) -> Vec<PathBuf> {
    env
        .ctx
        .source_data_dir
        .iter()
        .chain(&env.ctx.additional_source_asset_roots)
        .filter(|root| !root.as_os_str().is_empty())
        .cloned()
        .collect()
}

fn bridge_source_plugins(env: &PostEnv) -> UnifiedResult<Vec<Plugin>> {
    env.request.source_plugins.iter().map(|path| Plugin::load(path, env.request.source_game.as_str()).map_err(native)).collect()
}

pub fn emit_animation_bridge_catalog(env: &PostEnv) -> UnifiedResult<usize> {
    if env.request.source_game == Game::SkyrimSe && env.request.target_game == Game::Fo4 {
        let converted = converted_plugin(env)?;
        let plugin = converted.file_name.clone();
        let idle_events = animation_bridge::converted_idle_events(converted).map_err(native)?;
        let creatures = publish_skyrim_bridge(&env.ctx.mod_path, &plugin, &idle_events)?;
        log(env, LogLevel::Info, &format!("Animation Bridge catalog: {creatures} graphless Skyrim creature race(s)"));
        let missing = crate::catalogs::bridge_sounds::stage_skyrim_sounds(converted, &env.ctx.mod_path, &bridge_source_roots(env)).map_err(native)?;
        if !missing.is_empty() {
            log(env, LogLevel::Warn, &format!("Skyrim sounds: {} audio file(s) not found, e.g. {}", missing.len(), missing[0]));
        }
        if creatures > 0 {
            add_skyrim_bridge_sounds(env, &plugin)?;
        }
        return Ok(creatures);
    }
    if !matches!(env.request.source_game, Game::Fnv | Game::Fo3 | Game::Oblivion) || env.request.target_game != Game::Fo4 {
        return Ok(0);
    }
    let roots = bridge_source_roots(env);
    let sources = bridge_source_plugins(env)?;
    let (catalog, missing) = animation_bridge::emit_from_plugin(converted_plugin(env)?, &env.ctx.mod_path, &roots, &sources, env.request.options.copy_sounds).map_err(native)?;
    let creatures = catalog.as_ref().map_or(0, |catalog| catalog.creatures.len());
    let slots = catalog.iter().flat_map(|catalog| &catalog.creatures).filter(|creature| !creature.sounds.is_empty()).count();
    log(env, LogLevel::Info, &format!("Animation Bridge catalog: {creatures} graphless creature race(s), {slots} with sound slots"));
    if !missing.is_empty() {
        log(env, LogLevel::Warn, &format!("legacy sound folders without source audio ({}): {}", missing.len(), missing.join(", ")));
    }
    Ok(creatures)
}

/// The battle swap catalog of a base-game conversion (fo76, fnv, fo3, skyrimse, starfield to fo4). A stale one is
/// removed when the battle music type is missing or its Skyrim audio can't be shipped, so FO4's battle music plays there.
pub fn emit_battle_music_catalog(env: &PostEnv) -> UnifiedResult<usize> {
    let game = env.request.source_game;
    let Some(music) = battle_music::battle_music(game).filter(|_| env.request.target_game == Game::Fo4 && !env.request.user_mod) else {
        return Ok(0);
    };
    let converted = converted_plugin(env)?;
    let plugin = &converted.file_name;
    battle_music::remove(&env.ctx.mod_path, plugin);
    let Some(object_id) = music.object_id(converted).map_err(native)? else {
        log(env, LogLevel::Warn, &format!("Battle music catalog not written: {music:?} is not in {plugin}"));
        return Ok(0);
    };
    let missing = if game == Game::SkyrimSe { stage_skyrim_music(env, converted)? } else { Vec::new() };
    // The first track file of `tracks` that staging did not find.
    let lost = |tracks: &[u32]| -> UnifiedResult<Option<String>> {
        if missing.is_empty() {
            return Ok(None);
        }
        let files = battle_music::track_audio(converted, tracks).map_err(native)?;
        Ok(files.into_iter().map(|(main, _)| main).find(|main| missing.iter().any(|lost| lost.eq_ignore_ascii_case(main))))
    };
    let Some(tracks) = battle_music::battle_tracks(converted, object_id).map_err(native)? else {
        log(env, LogLevel::Warn, &format!("Battle music catalog not written: {object_id:06X} in {plugin} is not a music type with tracks"));
        return Ok(0);
    };
    if let Some(main) = lost(&tracks)? {
        log(env, LogLevel::Warn, &format!("Battle music catalog not written: battle track file {main} not found"));
        return Ok(0);
    }
    let mut stings = Vec::new();
    for &(key, music) in battle_music::stings(game) {
        let Some(id) = music.object_id(converted).map_err(native)? else {
            log(env, LogLevel::Warn, &format!("Battle music catalog: {key} music {music:?} is not in {plugin}; FO4's plays"));
            continue;
        };
        match battle_music::battle_tracks(converted, id).map_err(native)? {
            None => log(env, LogLevel::Warn, &format!("Battle music catalog: {key} music {id:06X} in {plugin} is not a music type with tracks; FO4's plays")),
            Some(tracks) => match lost(&tracks)? {
                Some(main) => log(env, LogLevel::Warn, &format!("Battle music catalog: {key} track file {main} not found; FO4's {key} music plays")),
                None => stings.push((key, id)),
            },
        }
    }
    battle_music::write(&env.ctx.mod_path, plugin, object_id, &stings).map_err(native)?;
    log(env, LogLevel::Info, &format!("Battle music catalog: {plugin} plays {object_id:06X} ({} tracks) in its own cells, plus {stings:?}", tracks.len()));
    Ok(1)
}

/// The clouds catalog of a skyrimse:fo4 conversion: Skyrim's weathers keep Skyrim's cloud layer numbering, so
/// FusionFramework draws them on Skyrim's own Clouds.nif, which the sky mesh relocation ships under `Skyrim\Sky\`.
/// A stale catalog is removed when that mesh is missing, so the weathers fall back to FO4's cloud shapes.
pub fn emit_clouds_catalog(env: &PostEnv) -> UnifiedResult<usize> {
    if (env.request.source_game, env.request.target_game) != (Game::SkyrimSe, Game::Fo4) || env.request.user_mod {
        return Ok(0);
    }
    let plugin = &converted_plugin(env)?.file_name;
    let dir = env.ctx.mod_path.join(conversion_native::game::FUSION_FRAMEWORK_RUNTIME_DIR).join("Clouds");
    let path = dir.join(format!("{plugin}.json"));
    let _ = fs::remove_file(&path);
    if !env.ctx.mod_path.join("data/meshes/Skyrim/sky/clouds.nif").is_file() {
        log(env, LogLevel::Warn, "Clouds catalog not written: data/meshes/Skyrim/sky/clouds.nif was not shipped");
        return Ok(0);
    }
    fs::create_dir_all(&dir).map_err(native)?;
    fs::write(&path, format!("{:#}\n", serde_json::json!({ "mesh": "Skyrim\\Sky\\Clouds.nif" }))).map_err(native)?;
    log(env, LogLevel::Info, &format!("Clouds catalog: {plugin}'s weathers draw on Skyrim\\Sky\\Clouds.nif"));
    Ok(1)
}

/// The materials Skyrim's converted `SPGD`s name: FO4 draws falling particles with a material where Skyrim names a texture.
pub fn emit_precipitation_materials(env: &PostEnv) -> UnifiedResult<()> {
    let converted = converted_plugin(env)?;
    let data = env.ctx.mod_path.join("data");
    let mut written = 0;
    for row in converted.index_rows("SPGD").map_err(native)? {
        for (_, name) in converted.subrecords(row.4).map_err(native)?.iter().filter(|(sig, _)| sig == "MNAM") {
            written += usize::from(write_precipitation_material(&data, String::from_utf8_lossy(name).trim_end_matches('\0'))?);
        }
    }
    if written > 0 {
        log(env, LogLevel::Info, &format!("Precipitation materials: {written} written"));
    }
    Ok(())
}

/// Writes `material` when it is one of [`SKYRIM_PRECIPITATION_MATERIALS`], with `FXWeatherRaindrops.BGEM`'s settings
/// but not its tint.
fn write_precipitation_material(data: &Path, material: &str) -> UnifiedResult<bool> {
    let Some(texture) = material.strip_prefix(SKYRIM_PRECIPITATION_MATERIALS).and_then(|rest| rest.strip_suffix(".BGEM")) else {
        return Ok(false);
    };
    let moved = format!("Skyrim\\{texture}.dds");
    let shipped_moved = source_vfs::is_file(data.join("textures").join(moved.replace('\\', "/")));
    let bytes = bgem::write(&BgemData {
        header: BaseHeader {
            signature: bgem::BGEM_SIGNATURE,
            version: 2,
            tile_u: true,
            tile_v: true,
            u_scale: 1.0,
            v_scale: 1.0,
            alpha: 1.0,
            alpha_blend_mode0: 1,
            alpha_blend_mode1: 6,
            alpha_test_ref: 128,
            zbuffer_test: true,
            non_occluder: true,
            env_mapping: Some(false),
            env_mapping_mask_scale: Some(1.0),
            ..BaseHeader::default()
        },
        BaseTexture: if shipped_moved { moved } else { format!("{texture}.dds") },
        EffectLightingEnabled: true,
        BaseColor: [1.0; 3],
        BaseColorScale: 1.0,
        FalloffStartAngle: 1.0,
        FalloffStopAngle: 1.0,
        LightingInfluence: 1.0,
        SoftDepth: 100.0,
        ..BgemData::default()
    });
    let path = data.join("materials").join(material.replace('\\', "/"));
    fs::create_dir_all(path.parent().expect("a file under materials")).map_err(native)?;
    fs::write(&path, bytes).map_err(native)?;
    Ok(true)
}

fn stage_skyrim_music(env: &PostEnv, converted: &Plugin) -> UnifiedResult<Vec<String>> {
    let files = battle_music::track_audio(converted, &battle_music::own_tracks(converted).map_err(native)?).map_err(native)?;
    let ships = |relative: &str| {
        env.target_asset_store.is_some_and(|store| store.has_asset(relative))
            || env.ctx.target_extracted_dir.as_ref().is_some_and(|dir| source_vfs::is_file(&dir.join(relative)))
    };
    let missing = battle_music::stage_audio(&files, &env.ctx.mod_path, &bridge_source_roots(env), &ships).map_err(native)?;
    log(env, LogLevel::Info, &format!("Skyrim music: {} track file(s), {} not found", files.len(), missing.len()));
    if let Some(first) = missing.first() {
        log(env, LogLevel::Warn, &format!("Skyrim music: {} track file(s) not found in the source data, e.g. {first}", missing.len()));
    }
    Ok(missing)
}

/// Skyrim bridge sounds: slots from the source NPC of each race, and `Sound:` keys from the converted SNDRs.
fn add_skyrim_bridge_sounds(env: &PostEnv, plugin: &str) -> UnifiedResult<()> {
    let path = env.ctx.mod_path.join(animation_bridge::ROOT).join(format!("{plugin}.json"));
    let mut catalog: animation_bridge::Catalog = serde_json::from_str(&source_vfs::read_to_string(&path).map_err(native)?).map_err(native)?;
    let converted = converted_plugin(env)?;
    let sndrs = animation_bridge::sndr_keys(converted).map_err(native)?;
    let sources = bridge_source_plugins(env)?;
    // Keyed by the converted race, as the catalog rows are (the source plugins' race ids never matched: 0 slots).
    let npcs = animation_bridge::race_npcs(converted).map_err(native)?;
    animation_bridge::fill_creature_sounds(&mut catalog.creatures, &npcs, &sources, true, &sndrs).map_err(native)?;
    catalog.sounds = sndrs;
    animation_bridge::write_catalog(&env.ctx.mod_path, &catalog).map_err(native)?;
    let slots = catalog.creatures.iter().filter(|creature| !creature.sounds.is_empty()).count();
    log(env, LogLevel::Info, &format!("Animation Bridge sounds: {slots} Skyrim race(s) with slots"));
    Ok(())
}

/// A special idle gets one row per staged IDLE event a converted IDLE carries (`idle_events`, lowercased), so the
/// bridge plays the IDLE a script, scene or package names.
fn publish_skyrim_bridge(mod_path: &Path, plugin: &str, idle_events: &std::collections::BTreeSet<String>) -> UnifiedResult<usize> {
    use conversion_native::skyrimse_fo4_runtime::animation_bridge::{BridgeCreatureEntry, PUBLISHED_STAGE, STAGE_CATALOG};
    animation_bridge::reset(mod_path, plugin);
    let stage = mod_path.join(PUBLISHED_STAGE);
    let Ok(text) = source_vfs::read_to_string(stage.join(STAGE_CATALOG)) else { return Ok(0) };
    let entries: Vec<BridgeCreatureEntry> = serde_json::from_str(&text).map_err(native)?;
    let mut creatures = Vec::with_capacity(entries.len());
    let mut copied = std::collections::BTreeSet::new();
    for entry in entries {
        if !entry.race.ends_with(&format!(":{plugin}")) {
            return Err(UnifiedError::Native(format!("bridge race {} is not in {plugin}", entry.race)));
        }
        let clip_root = animation_bridge::clip_root(plugin, &entry.family_dir);
        if copied.insert(entry.family_dir.clone()) {
            let destination = mod_path.join(&clip_root);
            fs::create_dir_all(&destination).map_err(native)?;
            for file in entry.clips.iter().map(|clip| &clip.file).chain(entry.rests.iter().flat_map(|rest| [&rest.idle, &rest.exit])) {
                source_vfs::copy(stage.join(&entry.family_dir).join(file), destination.join(file)).map_err(native)?;
            }
        }
        creatures.push(animation_bridge::Creature {
            race: entry.race,
            clip_root,
            format: "b21clip".into(),
            // FusionFramework rejects the whole catalog on one non-positive reach (DLC2dunInstrumentsRace has 0); omitted, the bridge's default applies.
            reach: Some(entry.reach).filter(|reach| reach.is_finite() && *reach > 0.0),
            head_bone: entry.head_bone,
            look_at: entry
                .look_at
                .into_iter()
                .map(|b| animation_bridge::LookBone { bone: b.bone, forward: b.forward, limit: b.limit, on_gain: b.on_gain, off_gain: b.off_gain })
                .collect(),
            look_limit: entry.look_limit,
            look_threshold: entry.look_threshold,
            ragdoll_graph: false,
            ground_race: entry.ground_race,
            rests: entry
                .rests
                .into_iter()
                .map(|rest| animation_bridge::Rest { furniture: animation_bridge::form_key(plugin, rest.furniture), idle: rest.idle, exit: rest.exit })
                .collect(),
            clips: entry
                .clips
                .into_iter()
                .flat_map(|c| {
                    let clip = animation_bridge::Clip { file: c.file, role: c.role, set: c.set, variant: c.variant, attack_event: c.attack_event, ..Default::default() };
                    let events: Vec<String> = c.idle_events.into_iter().filter(|event| clip.role == "special_idle" && idle_events.contains(&event.to_ascii_lowercase())).collect();
                    if events.is_empty() {
                        return vec![clip];
                    }
                    events.into_iter().map(|event| animation_bridge::Clip { attack_event: event, ..clip.clone() }).collect()
                })
                .collect(),
            ..Default::default()
        });
    }
    let count = creatures.len();
    animation_bridge::write_catalog(mod_path, &animation_bridge::Catalog { plugin: plugin.into(), creatures, sounds: Default::default() })
        .map_err(native)?;
    Ok(count)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snow_materials_draw_the_particle_texture_the_mod_ships() {
        let data = tempfile::tempdir().unwrap();
        let blood = data.path().join("textures/Skyrim/Blood");
        fs::create_dir_all(&blood).unwrap();
        fs::write(blood.join("FXBloodFlare.dds"), b"dds").unwrap();
        let base = |material: &str| {
            assert!(write_precipitation_material(data.path(), material).unwrap(), "{material}");
            let bytes = fs::read(data.path().join("materials").join(material.replace('\\', "/"))).unwrap();
            bgem::parse(&bytes).unwrap().BaseTexture.trim_end_matches('\0').to_string()
        };
        assert_eq!(base(r"Precipitation\Effects\FXSnowSoftSub.BGEM"), r"Effects\FXSnowSoftSub.dds");
        assert_eq!(base(r"Precipitation\Blood\FXBloodFlare.BGEM"), r"Skyrim\Blood\FXBloodFlare.dds", "FO4 has its own texture at the source path");
        assert!(!write_precipitation_material(data.path(), r"effects\FXWeatherRaindrops.BGEM").unwrap(), "FO4's own");
    }

    #[test]
    fn skyrim_bridge_stage_publishes_clips_and_catalog() {
        use conversion_native::skyrimse_fo4_runtime::animation_bridge::{BridgeClipEntry, BridgeCreatureEntry, BridgeRestEntry, PUBLISHED_STAGE, STAGE_CATALOG};
        let dir = tempfile::tempdir().unwrap();
        let converted = ["idlesitstart".to_string(), "idlewalkstart".to_string()].into();
        assert_eq!(publish_skyrim_bridge(dir.path(), "Skyrim.esm", &converted).unwrap(), 0);
        let stage = dir.path().join(PUBLISHED_STAGE);
        fs::create_dir_all(stage.join("troll")).unwrap();
        fs::write(stage.join("troll/mtwalkforward.b21clip"), b"B21C").unwrap();
        for file in ["sit_start", "lie", "rise"] {
            fs::write(stage.join(format!("troll/{file}.b21clip")), b"B21C").unwrap();
        }
        let entry = |race: &str| BridgeCreatureEntry {
            family_id: "troll".into(),
            race: race.into(),
            family_dir: "troll".into(),
            reach: 128.0,
            head_bone: "NPC Head [Head]".into(),
            look_at: Vec::new(),
            look_limit: Some(60.0),
            look_threshold: Some(45.0),
            clips: vec![BridgeClipEntry {
                file: "mtwalkforward.b21clip".into(),
                role: "walk".into(),
                set: "default".into(),
                variant: "normal".into(),
                attack_event: "attackStart".into(),
                idle_events: vec!["idleWalkStart".into()],
            }, BridgeClipEntry {
                file: "sit_start.b21clip".into(),
                role: "special_idle".into(),
                set: "default".into(),
                variant: "normal".into(),
                attack_event: String::new(),
                idle_events: vec!["idleSitStart".into(), "idleNoIdleUsesThis".into()],
            }],
            rests: vec![BridgeRestEntry { furniture: 0x046B81, idle: "lie.b21clip".into(), exit: "rise.b21clip".into() }],
            ground_race: None,
        };
        // DLC2dunInstrumentsRace: Skyrim gives it no unarmed reach.
        let no_reach = BridgeCreatureEntry { reach: 0.0, ..entry("0008BE:Skyrim.esm") };
        fs::write(stage.join(STAGE_CATALOG), serde_json::to_string(&vec![entry("0008BC:Skyrim.esm"), entry("0008BD:Skyrim.esm"), no_reach]).unwrap()).unwrap();
        fs::create_dir_all(dir.path().join(animation_bridge::ROOT).join("Skyrim.esm/creatures/stale")).unwrap();
        assert_eq!(publish_skyrim_bridge(dir.path(), "Skyrim.esm", &converted).unwrap(), 3);
        let root = dir.path().join(animation_bridge::ROOT);
        assert!(root.join("Skyrim.esm/creatures/troll/mtwalkforward.b21clip").is_file());
        assert!(!root.join("Skyrim.esm/creatures/stale").exists());
        let catalog: Value = serde_json::from_str(&source_vfs::read_to_string(root.join("Skyrim.esm.json")).unwrap()).unwrap();
        assert_eq!(catalog["creatures"][0]["format"], "b21clip");
        assert_eq!(catalog["creatures"][1]["race"], "0008BD:Skyrim.esm");
        assert_eq!(catalog["creatures"][0]["clip_root"], "F4SE/Plugins/FusionFramework/AnimationBridge/Skyrim.esm/creatures/troll");
        assert_eq!(catalog["creatures"][0]["clips"][0]["attack_event"], "attackStart");
        // Only a special idle takes IDLE events, and only those a converted IDLE carries.
        let clips = catalog["creatures"][0]["clips"].as_array().unwrap();
        assert_eq!(clips.len(), 2);
        assert_eq!(clips[1]["attack_event"], "idleSitStart");
        assert_eq!(catalog["creatures"][0]["rests"][0]["furniture"], "046B81:Skyrim.esm");
        assert!(root.join("Skyrim.esm/creatures/troll/lie.b21clip").is_file() && root.join("Skyrim.esm/creatures/troll/rise.b21clip").is_file());
        assert_eq!(catalog["creatures"][0]["reach"], 128.0);
        assert!(catalog["creatures"][2].get("reach").is_none(), "FusionFramework skips the whole catalog over a reach of 0");
        assert!(publish_skyrim_bridge(dir.path(), "Other.esm", &converted).is_err());
    }

    #[test]
    fn listed_legacy_catalogs_go_and_split_catalogs_move_to_their_owner_with_a_newer_copy_winning() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join(TALES_ROOT);
        fs::create_dir_all(root.join("LeveledLists")).unwrap();
        fs::write(root.join("pets.json"), "{}").unwrap();
        fs::write(root.join("LeveledLists/SeventySix.json"), "{}").unwrap();
        fs::write(root.join("CampWallpapers.json"), "{}").unwrap();
        fs::create_dir_all(root.join("Condition")).unwrap();
        fs::create_dir_all(root.join("Challenges")).unwrap();
        fs::write(root.join("Condition/SeventySix.esm.json"), "old").unwrap();
        fs::write(root.join("Challenges/SeventySix.esm.json"), "old").unwrap();
        let challenges = dir.path().join("F4SE/Plugins/B21_Challenges/Challenges");
        fs::create_dir_all(&challenges).unwrap();
        fs::write(challenges.join("SeventySix.esm.json"), "new").unwrap();
        assert_eq!(remove_legacy_tales_catalogs(dir.path()).len(), 4);
        assert!(root.join("CampWallpapers.json").is_file());
        assert!(!root.join("pets.json").exists());
        let condition = dir.path().join("F4SE/Plugins/B21_CND/Condition/SeventySix.esm.json");
        assert_eq!(source_vfs::read_to_string(condition).unwrap(), "old");
        assert_eq!(source_vfs::read_to_string(challenges.join("SeventySix.esm.json")).unwrap(), "new");
        assert!(!root.join("Condition").exists() && !root.join("Challenges").exists());
    }
}

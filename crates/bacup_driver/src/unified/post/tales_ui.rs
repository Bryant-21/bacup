//! Post-phase bodies that drive the `tales_ui` converters. Each returns its item count.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::api::LogLevel;
use crate::catalogs::{
    camp_variants, challenge, combat_perks, item_effects, legendary_perk_bindings, reputation as reputation_catalog,
};
use crate::model::translations;
use crate::tales_ui::{
    TalesUiError, casino, challenge_map, daily_ops, emotes, expedition_results, fishing, fullscreen_map, holotape,
    item_icons, legendary_perks, menu_presentation, mission_map, perk_cards, perk_vaultboys, photo_mode,
    pipboy2000_anim_text, power_armor_icons, raid_rewards, reputation_map, respawn, special_builds,
};
use crate::model::models::PluginPortRequest;
use crate::system::target_assets::TargetAssetStore;
use crate::unified::STREAM_ARCHIVES_MARKER;
use crate::unified::context::UnifiedCtx;
use crate::unified::events::Runner;
use crate::unified::error::{UnifiedError, UnifiedResult};
use crate::unified::post::catalogs::{
    converted_plugin, count, is_fo76_fo4, log, names, native, source_data, source_plugin, source_sha256, target_data,
};
use crate::unified::post::inputs::PostInputs;
use crate::unified::post::table::PostEnv;

type Phase = UnifiedResult<usize>;

fn invalid(message: impl Into<String>) -> UnifiedError {
    UnifiedError::Invalid(message.into())
}

/// The FO76 source root, or `None` when the pair is not fo76:fo4 (every converter's first line).
fn fo76_source<'a>(env: &'a PostEnv) -> UnifiedResult<Option<&'a Path>> {
    if is_fo76_fo4(env) { source_data(env).map(Some) } else { Ok(None) }
}

/// `true` when `relative` was extracted; otherwise logs the skip warning.
fn extracted(env: &PostEnv, root: &Path, relative: &str, skipped: &str) -> bool {
    let present = source_vfs::is_file(&root.join(relative));
    if !present {
        log(env, LogLevel::Warn, skipped);
    }
    present
}

fn mod_data(env: &PostEnv) -> PathBuf {
    env.ctx.mod_path.join("data")
}

fn require_target<'a>(env: &'a PostEnv, message: &str) -> UnifiedResult<&'a Path> {
    target_data(env).ok_or_else(|| invalid(message))
}

fn files(manifest: &Value) -> usize {
    count(manifest, "files")
}

/// Length of a JSON array or object, 0 for anything else.
fn length(value: &Value) -> usize {
    match value {
        Value::Array(items) => items.len(),
        Value::Object(map) => map.len(),
        _ => 0,
    }
}

/// The manifest's file count minus `removed`, which can go negative on a short manifest.
fn dependencies(manifest: &Value, removed: usize) -> i64 {
    files(manifest) as i64 - removed as i64
}
fn merge_tales_translations(env: &PostEnv) -> UnifiedResult<()> {
    let output_data = mod_data(env);
    let accumulator = translations::translation_path(&output_data, "en");
    let lines = translations::packaged_tales_lines("en").unwrap_or_default();
    let (preserved, written) = translations::merge_ui_translations(&output_data, &lines)?;
    translations::merge_packaged_overlays(&accumulator, &translations::packaged_overlay_languages())?;
    log(
        env,
        LogLevel::Info,
        &format!("translations: merged {written} Tales lines into {} (preserved {preserved})", accumulator.display()),
    );
    Ok(())
}

/// A Data-shaped root holding the FO4 behavior graphs, from the extracted overlay or the game's archives.
fn with_behavior_root<T>(env: &PostEnv, body: impl FnOnce(&Path) -> UnifiedResult<T>) -> UnifiedResult<T> {
    use crate::catalogs::emote_support::{HUMAN_GRAPH, POWER_ARMOR_GRAPH, POWER_ARMOR_SKELETON};
    let extracted = env.ctx.target_extracted_dir.as_ref().or(env.request.target_extracted_dir.as_ref());
    let Some(store) = env.target_asset_store else {
        let root = extracted.ok_or_else(|| invalid("Fallout 4 behavior graphs need the Fallout 4 Data directory"))?;
        return body(root);
    };
    let staging = tempfile::Builder::new().prefix("bacup_fo4_behaviors_").tempdir()?;
    for asset in [HUMAN_GRAPH, POWER_ARMOR_GRAPH, POWER_ARMOR_SKELETON] {
        let source = store
            .resolve(asset)
            .ok_or_else(|| invalid(format!("Fallout 4 {asset} is missing from the game's Data and archives")))?;
        let destination = staging.path().join(asset);
        if let Some(parent) = destination.parent() {
            crate::util::named_fs::create_dir_all(parent)?;
        }
        crate::util::named_fs::source::copy(source, destination)?;
    }
    body(staging.path())
}

fn python_list(items: &Value) -> String {
    let rendered: Vec<String> =
        items.as_array().into_iter().flatten().map(|item| format!("'{}'", item.as_str().unwrap_or_default())).collect();
    format!("[{}]", rendered.join(", "))
}
pub fn finalize_pipboy_map_phase(env: &PostEnv) -> Phase {
    let request = env.request;
    if !is_fo76_fo4(env) {
        let exported = fullscreen_map::finalize_converted_world_maps(
            request.source_game.as_str(),
            request.target_game.as_str(),
            request.options.convert_textures,
            &env.ctx.mod_path,
            &request.source_plugins,
        )
        .map_err(native)?;
        if !exported.is_empty() {
            log(
                env,
                LogLevel::Info,
                &format!("Wrote Fusion Map packs for converted worldspaces: {}", exported.join(", ")),
            );
        }
        return Ok(0);
    }
    if !request.options.convert_textures {
        return Ok(0);
    }
    let Some(source_root) = env.ctx.source_data_dir.as_deref() else {
        log(env, LogLevel::Warn, "FO76 Appalachia Pip-Boy map texture skipped: source_data_dir is not set");
        return Ok(0);
    };
    let written = conversion_native::phase::pipboy_map::generate(source_root, &env.ctx.mod_path, &|level, message| {
        use conversion_native::phase::LogLevel as Native;
        let level = match level {
            Native::Debug => LogLevel::Debug,
            Native::Info => LogLevel::Info,
            Native::Warn => LogLevel::Warn,
            Native::Error => LogLevel::Error,
        };
        log(env, level, &message);
    })
    .map_err(|error| UnifiedError::Native(error.to_string()))?;
    if written == 0 {
        return Ok(0);
    }
    // An unreadable source skips both exports with a warning.
    let plugin = env.inputs.source().map_err(|error| error.to_string());
    let regions = plugin.clone().and_then(|plugin| {
        fullscreen_map::regions::export_region_labels(plugin, &env.ctx.mod_path).map_err(|error| error.to_string())
    });
    match regions {
        Ok(labels) => log(env, LogLevel::Info, &format!("Wrote {labels} major region labels for the Appalachia map")),
        Err(error) => log(env, LogLevel::Warn, &format!("FO76 map region labels skipped: {error}")),
    }
    let markers = plugin.and_then(|plugin| {
        fullscreen_map::markers::export_marker_icons(source_root, plugin, &env.ctx.mod_path).map_err(|error| error.to_string())
    });
    match markers {
        Ok(icons) => log(
            env,
            LogLevel::Info,
            &format!(
                "Wrote FO76 map marker icons for the Appalachia pack: {{'markers': {}, 'icons': {}, 'failed_symbols': {}}}",
                icons["markers"],
                icons["icons"],
                python_list(&icons["failed_symbols"])
            ),
        ),
        Err(error) => log(env, LogLevel::Warn, &format!("FO76 map marker icons skipped: {error}")),
    }
    Ok(written as usize)
}

pub fn convert_perk_vaultboys(env: &PostEnv) -> Phase {
    let Some(root) = fo76_source(env)? else { return Ok(0) };
    let library = format!("interface/{}", perk_vaultboys::LIBRARY);
    if !extracted(env, root, &library, "Perk Vault Boy HUD clips skipped: perks library has not been extracted") {
        return Ok(0);
    }
    let manifest = perk_vaultboys::convert(root, &mod_data(env)).map_err(native)?;
    let open_target = |path: &Path| env.inputs.target(path);
    let catalog =
        perk_vaultboys::emit(source_plugin(env)?, converted_plugin(env)?, &env.ctx.mod_path, target_data(env), &open_target)
            .map_err(native)?;
    log(
        env,
        LogLevel::Info,
        &format!("Converted {} perk Vault Boy HUD clips; {} perk bindings", files(&manifest), length(&catalog["perks"])),
    );
    Ok(files(&manifest))
}

pub fn convert_legendary_perk_ui(env: &PostEnv) -> Phase {
    let Some(root) = fo76_source(env)? else { return Ok(0) };
    let bindings =
        legendary_perk_bindings::emit_legendary_perk_bindings(converted_plugin(env)?, &env.ctx.mod_path).map_err(native)?;
    log(env, LogLevel::Info, &format!("Generated {} legendary runtime bindings", length(&bindings["forms"])));
    let menu = format!("interface/{}", legendary_perks::MENU);
    if !extracted(env, root, &menu, "Legendary perk UI skipped: source menu has not been extracted") {
        return Ok(0);
    }
    let manifest = legendary_perks::convert(root, &mod_data(env)).map_err(native)?;
    log(env, LogLevel::Info, &format!("Converted legendary perk menu and {} dependencies", dependencies(&manifest, 1)));
    merge_tales_translations(env)?;
    Ok(files(&manifest))
}

pub fn convert_perk_card_ui(env: &PostEnv) -> Phase {
    let Some(root) = fo76_source(env)? else { return Ok(0) };
    let menu = format!("interface/{}", perk_cards::MENU);
    if !extracted(env, root, &menu, "Regular perk UI skipped: source menu has not been extracted") {
        return Ok(0);
    }
    let manifest = perk_cards::convert(root, &mod_data(env)).map_err(native)?;
    log(env, LogLevel::Info, &format!("Converted regular perk menu and {} dependencies", dependencies(&manifest, 1)));
    let mut total = files(&manifest);
    if source_vfs::is_file(&root.join("interface").join(special_builds::MENU)) {
        let special = special_builds::convert(root, &mod_data(env)).map_err(native)?;
        total += files(&special);
        log(
            env,
            LogLevel::Info,
            &format!("Converted punch card SPECIAL menu and {} dependencies", dependencies(&special, 1)),
        );
    } else {
        log(env, LogLevel::Warn, "Punch card UI skipped: source menu has not been extracted");
    }
    merge_tales_translations(env)?;
    Ok(total)
}

pub fn convert_daily_ops_ui(env: &PostEnv) -> Phase {
    let Some(root) = fo76_source(env)? else { return Ok(0) };
    let menu = format!("interface/{}", daily_ops::MENU);
    if !extracted(env, root, &menu, "Daily Ops UI skipped: source menu has not been extracted") {
        return Ok(0);
    }
    let manifest = daily_ops::convert(root, &mod_data(env)).map_err(native)?;
    let voices = daily_ops::convert_voice(root, &env.ctx.mod_path).map_err(native)?;
    log(
        env,
        LogLevel::Info,
        &format!("Converted Daily Ops report, HUD, radio portrait and {} radio cues", length(&voices["topics"])),
    );
    merge_tales_translations(env)?;
    Ok(files(&manifest))
}

pub fn convert_mission_map_ui(env: &PostEnv) -> Phase {
    let Some(root) = fo76_source(env)? else { return Ok(0) };
    let sprites = mission_map::SPRITES.iter().map(|(movie, _)| root.join("interface").join(movie));
    let expeditions =
        mission_map::EXPEDITIONS.iter().map(|(_, name)| root.join("textures/interface/expeditions").join(name));
    if !sprites.chain(expeditions).all(|path| source_vfs::is_file(&path)) {
        log(env, LogLevel::Warn, "Mission map PNGs skipped: source UI has not been extracted");
        return Ok(0);
    }
    let source = (source_plugin(env)?, source_sha256(env)?);
    let manifest = mission_map::convert(root, &env.ctx.mod_path, Some(source)).map_err(native)?;
    log(env, LogLevel::Info, &format!("Converted {} Daily Ops and Expeditions map assets", files(&manifest)));
    Ok(files(&manifest))
}

pub fn convert_camp_build_ui(env: &PostEnv) -> Phase {
    if fo76_source(env)?.is_none() {
        return Ok(0);
    }
    let variants = camp_variants::emit_camp_variants(converted_plugin(env)?, &env.ctx.mod_path).map_err(native)?;
    let groups: BTreeSet<&str> =
        variants["recipes"].as_object().into_iter().flatten().filter_map(|(_, group)| group.as_str()).collect();
    log(
        env,
        LogLevel::Info,
        &format!("CAMP variants: {} recipes in {} groups", length(&variants["recipes"]), groups.len()),
    );
    Ok(1)
}

pub fn convert_photo_mode_ui(env: &PostEnv) -> Phase {
    let Some(root) = fo76_source(env)? else { return Ok(0) };
    let plugin = source_plugin(env)?;
    let result = with_behavior_root(env, |target_root| {
        photo_mode::convert(root, &mod_data(env), plugin, target_root).map_err(native)
    })?;
    merge_tales_translations(env)?;
    Ok(files(&result))
}

pub fn convert_menu_presentation(env: &PostEnv) -> Phase {
    let Some(root) = fo76_source(env)? else { return Ok(0) };
    if !menu_presentation::MENUS.iter().all(|name| source_vfs::is_file(&root.join("interface").join(name))) {
        log(env, LogLevel::Warn, "FO76 menu presentation skipped: source menus are missing");
        return Ok(0);
    }
    let game_data = env
        .ctx
        .source_archive_dirs
        .iter()
        .find(|path| path.parent().is_some_and(|parent| source_vfs::is_file(&parent.join("Fallout76.ini"))));
    let Some(source_game) = game_data.and_then(|path| path.parent()) else {
        log(env, LogLevel::Warn, "FO76 menu presentation skipped: installed source media unavailable");
        return Ok(0);
    };
    let mut target_root = env.ctx.target_extracted_dir.clone();
    if !target_root.as_ref().is_some_and(|dir| source_vfs::is_file(&dir.join("interface/mainmenu.swf"))) {
        target_root = env
            .target_asset_store
            .and_then(|store| store.resolve("interface/mainmenu.swf"))
            .and_then(|host| host.parent()?.parent().map(Path::to_path_buf));
        if target_root.is_none() {
            log(env, LogLevel::Warn, "FO76 main/loading menu hosts skipped: FO4 mainmenu.swf unavailable");
        }
    }
    let result = menu_presentation::convert(
        root,
        &source_game.to_string_lossy(),
        &mod_data(env),
        target_root.as_deref(),
        target_data(env),
        env.request.options.fo76_menu_video.as_deref(),
    )
    .map_err(native)?;
    for missing in names(&result, "missing_media") {
        log(env, LogLevel::Warn, &format!("FO76 menu media missing, skipped: {missing}"));
    }
    merge_tales_translations(env)?;
    Ok(files(&result))
}

pub fn convert_fishing_ui(env: &PostEnv) -> Phase {
    let Some(root) = fo76_source(env)? else { return Ok(0) };
    if !extracted(env, root, "interface/fishingmenu.swf", "Fishing UI skipped: source menu has not been extracted") {
        return Ok(0);
    }
    let manifest = fishing::convert(root, &mod_data(env)).map_err(native)?;
    log(env, LogLevel::Info, &format!("Converted fishing menu and {} dependencies", dependencies(&manifest, 1)));
    merge_tales_translations(env)?;
    Ok(files(&manifest))
}

pub fn convert_barter_ui(env: &PostEnv) -> Phase {
    let Some(root) = fo76_source(env)? else { return Ok(0) };
    let target = require_target(env, "Power armor icons require Fallout 4's target data directory")?;
    let masters: Vec<PathBuf> =
        item_icons::FO4_MASTERS.iter().map(|name| target.join(name)).filter(|path| source_vfs::is_file(&path)).collect();
    power_armor_icons::generate(root, &env.ctx.mod_path, &env.ctx.output_plugin_name, &masters).map_err(native)?;
    log(env, LogLevel::Info, "Generated the power armor icon catalog");
    Ok(1)
}

pub fn generate_item_icons(env: &PostEnv) -> Phase {
    if !item_icons::renders_icons(env.request.source_game, env.request.target_game) {
        return Ok(0);
    }
    let Some(target) = target_data(env) else {
        log(env, LogLevel::Warn, "Item icons skipped: Fallout 4's data directory is not set");
        return Ok(0);
    };
    let mod_root = &env.ctx.mod_path;
    // FO3.esm's FNV.esm, or a user mod's converted base: their overrides and armor addons resolve there.
    let converted = item_icons::converted_masters(&env.request.target_master_paths, &env.request.converted_masters);
    let base_roots: Vec<&Path> = converted.iter().filter_map(|plugin| plugin.parent()).collect();
    let text = |path: &Path| path.to_string_lossy().into_owned();
    let target_dir = text(target);
    let mut directories = vec![text(&mod_data(env))];
    for root in &base_roots {
        directories.extend([text(&root.join("data")), text(root)]);
    }
    directories.push(target_dir.clone());
    let mut archive_directories = vec![target_dir];
    if source_vfs::is_file(&mod_root.join(STREAM_ARCHIVES_MARKER)) {
        archive_directories.push(text(mod_root));
    }
    archive_directories.extend(base_roots.iter().map(|root| text(root)));
    let data = item_icons::GameData { directories, archive_directories };
    let masters: Vec<PathBuf> =
        item_icons::FO4_MASTERS.iter().map(|name| target.join(name)).filter(|path| source_vfs::is_file(&path)).collect();
    let strings = tempfile::Builder::new().prefix("bacup-item-icons-").tempdir()?;
    item_icons::master_strings(&data, &masters, strings.path()).map_err(native)?;
    let mut plugins: Vec<(PathBuf, Option<PathBuf>)> =
        masters.into_iter().map(|master| (master, Some(strings.path().to_path_buf()))).collect();
    // The masters are read only for overrides and armor addons; FusionHUD ships FO4's icons (fo4.json) and a
    // converted master's come from its own run. The icon reader opens its own English-filtered view of each plugin.
    for plugin in converted {
        let strings = plugin.parent().map(|root| root.join("Strings"));
        plugins.push((plugin, strings));
    }
    plugins.push((mod_root.join(&env.ctx.output_plugin_name), Some(mod_root.join("Strings"))));
    let workers = env.ctx.conversion_workers.filter(|workers| *workers > 0).unwrap_or(1);
    item_icons::generate(&plugins, &data, mod_root, &env.ctx.output_plugin_name, Some(workers)).map_err(native)?;
    log(env, LogLevel::Info, "Rendered offline inventory icons for the converted items");
    Ok(1)
}

pub fn convert_challenges(env: &PostEnv) -> Phase {
    let Some(root) = fo76_source(env)? else { return Ok(0) };
    let target = require_target(env, "Challenge conversion requires the target Fallout 4 Data directory")?;
    let mod_path = &env.ctx.mod_path;
    let catalog = challenge::emit_challenge_catalog(
        source_plugin(env)?,
        converted_plugin(env)?,
        mod_path,
        Some(target),
        &env.ctx.output_plugin_name,
        source_sha256(env)?,
        &|path: &Path| env.inputs.target(path),
    )
    .map_err(native)?;
    let menu = challenge_map::convert(root, mod_path).map_err(native)?;
    let assets = files(&menu);
    log(env, LogLevel::Info, &format!("Generated {} challenges and {assets} map assets", length(&catalog["challenges"])));
    Ok(assets)
}

pub fn convert_expedition_results(env: &PostEnv) -> Phase {
    let Some(root) = fo76_source(env)? else { return Ok(0) };
    let menu = format!("interface/{}", expedition_results::MENU);
    if !extracted(env, root, &menu, "Expedition results UI skipped: source menu has not been extracted") {
        return Ok(0);
    }
    let manifest = expedition_results::convert(root, &mod_data(env)).map_err(native)?;
    log(
        env,
        LogLevel::Info,
        &format!("Converted Expedition results menu and {} dependencies", dependencies(&manifest, 1)),
    );
    merge_tales_translations(env)?;
    Ok(files(&manifest))
}

pub fn convert_raid_rewards_ui(env: &PostEnv) -> Phase {
    let Some(root) = fo76_source(env)? else { return Ok(0) };
    let menu = format!("interface/{}", raid_rewards::MENU);
    if !extracted(env, root, &menu, "Raid rewards UI skipped: source menu has not been extracted") {
        return Ok(0);
    }
    let manifest = raid_rewards::convert(root, &mod_data(env)).map_err(native)?;
    log(env, LogLevel::Info, &format!("Converted raid rewards menu and {} dependencies", dependencies(&manifest, 1)));
    merge_tales_translations(env)?;
    Ok(files(&manifest))
}

pub fn convert_reputation_presentation(env: &PostEnv) -> Phase {
    let Some(root) = fo76_source(env)? else { return Ok(0) };
    let mod_path = &env.ctx.mod_path;
    let catalog =
        reputation_catalog::emit_reputation_catalog(source_plugin(env)?, converted_plugin(env)?, mod_path, source_sha256(env)?)
            .map_err(native)?;
    let missing = names(&catalog, "missing_converted");
    if !missing.is_empty() {
        log(
            env,
            LogLevel::Warn,
            &format!("Reputation presentation is missing {} converted form(s): {}", missing.len(), missing.join(", ")),
        );
    }
    let map_art = reputation_map::convert(root, mod_path).map_err(native)?;
    log(env, LogLevel::Info, &format!("Converted native map artwork and catalog for {} factions", length(&catalog["factions"])));
    Ok(files(&map_art))
}

pub fn convert_respawn_map(env: &PostEnv) -> Phase {
    let Some(root) = fo76_source(env)? else { return Ok(0) };
    if !source_vfs::is_file(&root.join("Meshes").join(respawn::BAG_MODEL)) {
        log(env, LogLevel::Warn, "Death bag skipped: source mesh has not been extracted");
        return Ok(0);
    }
    let manifest =
        respawn::convert(root, &env.ctx.mod_path, source_plugin(env)?, converted_plugin(env)?).map_err(native)?;
    log(env, LogLevel::Info, "Checked the death bag assets and merged the respawn labels");
    Ok(files(&manifest))
}

pub fn convert_casino_ui(env: &PostEnv) -> Phase {
    let Some(root) = fo76_source(env)? else { return Ok(0) };
    let menu = format!("interface/{}", casino::MENU);
    if !extracted(env, root, &menu, "Casino UI skipped: source menu has not been extracted") {
        return Ok(0);
    }
    let manifest = casino::convert(root, &mod_data(env)).map_err(native)?;
    log(
        env,
        LogLevel::Info,
        &format!("Converted casino menu, HUD, fanfare and {} dependencies", dependencies(&manifest, 3)),
    );
    merge_tales_translations(env)?;
    Ok(files(&manifest))
}

pub fn copy_holotape_programs(env: &PostEnv) -> Phase {
    let Some(root) = fo76_source(env)? else { return Ok(0) };
    let copied = holotape::copy_fo76_holotape_programs(root, &mod_data(env)).map_err(native)?;
    if copied.is_empty() {
        log(env, LogLevel::Warn, "Holotape games skipped: source programs have not been extracted");
    } else {
        log(env, LogLevel::Info, &format!("Copied {} FO76 holotape game files", copied.len()));
    }
    Ok(copied.len())
}

pub fn convert_combat_perks(env: &PostEnv) -> Phase {
    let Some(root) = fo76_source(env)? else { return Ok(0) };
    let catalog =
        combat_perks::emit_combat_perk_catalog(source_plugin(env)?, converted_plugin(env)?, &env.ctx.mod_path, source_sha256(env)?)
            .map_err(native)?;
    for (key, label) in [("missing_converted", "converted"), ("missing_source", "source")] {
        let missing = names(&catalog, key);
        if !missing.is_empty() {
            log(
                env,
                LogLevel::Warn,
                &format!("Combat perks are missing {} {label} form(s): {}", missing.len(), missing.join(", ")),
            );
        }
    }
    let effects = item_effects::emit_item_effects_catalog(source_plugin(env)?, converted_plugin(env)?, &env.ctx.mod_path, root, source_sha256(env)?)
        .map_err(native)?;
    log(env, LogLevel::Info, &format!("Generated the combat perk catalog and {effects} item effects"));
    Ok(2)
}

pub fn convert_emotes(env: &PostEnv) -> Phase {
    let Some(root) = fo76_source(env)? else { return Ok(0) };
    if !extracted(env, root, "interface/radialmenu.swf", "Emotes skipped: source radial menu has not been extracted") {
        return Ok(0);
    }
    let (plugin, sha256) = (source_plugin(env)?, source_sha256(env)?);
    let manifest = with_behavior_root(env, |target_root| {
        emotes::convert(root, &env.ctx.mod_path, plugin, sha256, target_root).map_err(native)
    })?;
    log(env, LogLevel::Info, &format!("Converted {} verified human emotes", length(&manifest["entries"])));
    Ok(files(&manifest) + 1)
}

pub fn convert_pipboy2000_anim_text(env: &PostEnv) -> Phase {
    if !is_fo76_fo4(env) {
        return Ok(0);
    }
    let Some(target) = target_data(env) else {
        log(env, LogLevel::Warn, "Pip-Boy 2000 AnimTextData skipped: the Fallout 4 Data directory is unknown");
        return Ok(0);
    };
    let converted = pipboy2000_anim_text::DataSource::new(Some(&mod_data(env)), &[]).map_err(native)?;
    let base = pipboy2000_anim_text::base_source(target).map_err(native)?;
    let mut generator_log = |_: &str| {};
    match pipboy2000_anim_text::emit(&env.ctx.mod_path, &converted, &base, &mut generator_log) {
        Ok(written) => {
            log(env, LogLevel::Info, &format!("Pip-Boy 2000 AnimTextData: wrote {} file(s)", written.len()));
            Ok(written.len())
        }
        Err(TalesUiError::NotFound(message)) => {
            log(env, LogLevel::Warn, &format!("Pip-Boy 2000 AnimTextData skipped: {message}"));
            Ok(0)
        }
        Err(error) => Err(native(error)),
    }
}

/// The `--existing-output` entry: the same body outside the post-phase table.
pub fn finalize_pipboy_map(request: &PluginPortRequest, ctx: &UnifiedCtx, runner: &Runner) -> UnifiedResult<()> {
    let store = ctx.target_asset_store.as_deref().map(|store| store as &dyn TargetAssetStore);
    let inputs = PostInputs::new(request, &ctx.conversion);
    let env = PostEnv {
        request,
        ctx: &ctx.conversion,
        runner,
        native_overwrite_paths: &ctx.native_stats.overwrite_paths,
        target_asset_store: store,
        inputs: &inputs,
        archive: None,
        converter_ids: &ctx.converter_ids,
    };
    finalize_pipboy_map_phase(&env).map(drop)
}

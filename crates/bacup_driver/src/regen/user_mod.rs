//! What a run of one third-party plugin needs on top of the base pair's paths: the converted base it masters on, its
//! base-game source masters, mapper rows for its references into them, and its own archives unpacked as an asset root.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use conv_core::plugin::{Plugin, Sig};
use conv_translate::driver::base_override::BaseOverride;
use rayon::prelude::*;
use regex::Regex;
use serde::Serialize;

use crate::api::PairId;
use crate::model::source_pairs::get_pair;
use crate::model::user_mod::{UserModSource, inspect};

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct UserModPaths {
    /// The mod's plugin; with `assets_only`, the mod's folder.
    pub plugin: PathBuf,
    /// The already-converted base plugin the output masters on. None: the base is not converted, so
    /// the mod's references to base-game records are removed.
    pub base_plugin: Option<PathBuf>,
    /// The mod's base-game masters as source files: the name as the mod spells it, and its path.
    pub base_masters: Vec<(String, PathBuf)>,
    pub assets_only: bool,
    /// Generate LOD for the base worlds the mod changes (base plugin + this mod) into the mod's output.
    pub regen_master_lod: bool,
    pub maps_dir: Option<PathBuf>,
}

impl UserModPaths {
    /// With `assets_only`, the folder's name without its Nexus download suffix as a plugin name: it names the output,
    /// its archives and its generated scripts.
    pub fn plugin_name(&self) -> String {
        if self.assets_only {
            return format!("{}.esp", crate::model::user_mod::source_stem(&self.plugin));
        }
        self.plugin.file_name().unwrap_or_default().to_string_lossy().into_owned()
    }

    pub fn data_dir(&self) -> &Path {
        if self.assets_only { &self.plugin } else { self.plugin.parent().unwrap_or(Path::new(".")) }
    }
}

/// The folder name prefixes the generated script classes, so it is a Papyrus identifier (`The Frontier.esm` -> `The_Frontier_FO4`).
pub fn default_mod_name(plugin: &Path, pair: PairId) -> String {
    papyrus_identifier(&crate::model::user_mod::source_stem(plugin), pair)
}

/// Spaces and punctuation become `_`, and the target game suffix is added when the name lacks it (`My Mod` -> `My_Mod_FO4`).
pub fn user_mod_name(name: &str, pair: PairId) -> String {
    let suffix = format!("_{}", get_pair(pair).target_game.to_ascii_uppercase());
    let name = name.strip_suffix(&suffix).unwrap_or(name);
    papyrus_identifier(name, pair)
}

fn papyrus_identifier(stem: &str, pair: PairId) -> String {
    let stem: String = stem.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect();
    let stem = stem.split('_').filter(|part| !part.is_empty()).collect::<Vec<_>>().join("_");
    let stem = if stem.starts_with(|c: char| c.is_ascii_digit()) { format!("_{stem}") } else { stem };
    format!("{stem}_{}", get_pair(pair).target_game.to_ascii_uppercase())
}

pub fn base_plugin_candidates(pair: PairId, deploy_data_dir: Option<&Path>, mods_dir: &Path) -> Vec<PathBuf> {
    let pair = get_pair(pair);
    let name = pair.output_plugin_name();
    deploy_data_dir.map(|dir| dir.join(name)).into_iter().chain([mods_dir.join(pair.output_mod_name).join(name)]).collect()
}

/// Fails early, with the message the player sees: the pair is not one the mod's game converts through,
/// the mod masters on another mod, or a base master is missing from `base_data_dirs`. An assets-only
/// folder must exist and must not be the game's own Data folder.
pub fn resolve_paths(
    source: &UserModSource,
    pair: PairId,
    base_plugin_candidates: &[PathBuf],
    base_data_dirs: &[PathBuf],
) -> Result<UserModPaths, String> {
    let plugin_text = source.plugin.display();
    if !source.game.pairs().contains(&pair) {
        return Err(format!("{} mods do not convert through {}", source.game.label(), pair.as_str()));
    }
    if !source.assets_only && !source.game.has_plugins() {
        return Err(format!("{} mods convert as assets only: pick the mod's folder.", source.game.label()));
    }
    if source.assets_only {
        if !source_vfs::is_dir(&source.plugin) {
            return Err(format!("{plugin_text} is not a folder."));
        }
        if let Some(master) = get_pair(pair).all_source_plugins().into_iter().find(|name| source_vfs::is_file(&source.plugin.join(name))) {
            return Err(format!("{plugin_text} holds {master}: pick the mod's own folder, not the game's Data folder."));
        }
        // Only the game's own sounds and voice lines need the converted base: it alone names their files.
        let replaces_audio = pair == PairId::StarfieldFo4 && holds_wwise_files(&source.plugin);
        let base_plugin = base_plugin_candidates.iter().find(|path| replaces_audio && source_vfs::is_file(path)).cloned();
        return Ok(UserModPaths { plugin: source.plugin.clone(), base_plugin, base_masters: Vec::new(), assets_only: true, regen_master_lod: false, maps_dir: source.maps_dir.clone() });
    }
    let info = inspect(&source.plugin, Some(pair)).map_err(|error| format!("{plugin_text}: {error}"))?;
    if !info.other_masters.is_empty() {
        return Err(format!(
            "{plugin_text} needs masters that are not part of the base game: {}. Only mods that master on the base game alone can be converted.",
            info.other_masters.join(", ")
        ));
    }
    let base_plugin = base_plugin_candidates.iter().find(|path| source_vfs::is_file(&path)).cloned();
    let base_masters = info
        .base_masters
        .iter()
        .map(|name| {
            base_data_dirs
                .iter()
                .map(|dir| dir.join(name))
                .find(|path| source_vfs::is_file(&path))
                .map(|path| (name.clone(), path))
                .ok_or_else(|| format!("{plugin_text} masters on {name}, which is not in the {} Data folder.", source.game.label()))
        })
        .collect::<Result<_, _>>()?;
    Ok(UserModPaths { plugin: source.plugin.clone(), base_plugin, base_masters, assets_only: false, regen_master_lod: source.regen_master_lod, maps_dir: source.maps_dir.clone() })
}

/// What a conversion without the converted base removes.
pub fn base_reference_count(plugin: &Path, game: &str) -> Result<usize, String> {
    use esp_authoring_core::plugin_api::{LoadOptions, Plugin as EspPlugin};
    let load = LoadOptions { game: Some(game.into()), lazy_compressed: true, ..Default::default() };
    let esp = EspPlugin::load(plugin, &load).map_err(|error| error.to_string())?;
    let own = esp.masters().map_err(|error| error.to_string())?.len() as u32;
    let mut count = 0;
    for record in esp.records().map_err(|error| error.to_string())?.into_iter().filter(|record| record.form_id >> 24 >= own) {
        let refs = esp.referenced_form_ids(record.form_id).map_err(|error| error.to_string())?;
        count += refs.iter().filter(|id| **id != 0 && *id >> 24 < own).count();
    }
    Ok(count)
}

/// Rows as `Plugin::collect_assets` returns them: an assets-only run converts the folder, not what a plugin references.
pub fn folder_asset_rows(roots: &[PathBuf]) -> Vec<serde_json::Value> {
    let mut seen = std::collections::HashSet::new();
    let mut rows = Vec::new();
    for root in roots {
        for entry in walkdir::WalkDir::new(root).into_iter().flatten().filter(|entry| entry.file_type().is_file()) {
            let Ok(relative) = entry.path().strip_prefix(root) else { continue };
            let relative = relative.to_string_lossy().replace('\\', "/");
            let Some(kind) = folder_asset_kind(&relative) else { continue };
            if seen.insert(relative.to_ascii_lowercase()) {
                rows.push(serde_json::json!({ "asset_type": kind, "source_path": relative }));
            }
        }
    }
    rows
}

const ASSET_FOLDERS: [&str; 5] = ["meshes", "textures", "materials", "sound", "music"];

fn folder_asset_kind(relative: &str) -> Option<&'static str> {
    let lower = relative.to_ascii_lowercase();
    let top = lower.split('/').next().unwrap_or_default();
    let ext = Path::new(&lower).extension().and_then(|ext| ext.to_str()).unwrap_or_default();
    match (top, ext) {
        ("meshes", "nif") => Some("nif"),
        ("meshes", "hkx") => Some("behavior"),
        ("meshes", "kf") => Some("animation"),
        ("textures", "dds") => Some("texture"),
        ("materials", "bgsm" | "bgem") => Some("material"),
        ("sound" | "music", "wav" | "ogg" | "mp3" | "xwm" | "fuz" | "lip") => Some("sound"),
        _ => None,
    }
}

fn is_wwise_file(relative: &str) -> bool {
    relative.starts_with("sound/") && (relative.ends_with(".wem") || relative.ends_with(".ffxanim"))
}

/// Starfield's sounds, voice lines and their lip anims under `root`: lower-case relative paths.
fn wwise_files(root: &Path) -> Vec<String> {
    let files = walkdir::WalkDir::new(root.join("sound")).into_iter().flatten().filter(|entry| entry.file_type().is_file());
    let relative = files.filter_map(|entry| Some(entry.path().strip_prefix(root).ok()?.to_string_lossy().replace('\\', "/").to_ascii_lowercase()));
    relative.filter(|file| is_wwise_file(file)).collect()
}

fn holds_wwise_files(folder: &Path) -> bool {
    let archives = std::fs::read_dir(folder).into_iter().flatten().flatten().map(|entry| entry.path()).filter(|path| path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("ba2")));
    let archived = |archive: PathBuf| bsarchive_native::archive_api::list_archive_files(&archive).unwrap_or_default();
    !wwise_files(folder).is_empty() || archives.flat_map(archived).any(|file| is_wwise_file(&file.replace('\\', "/").to_ascii_lowercase()))
}

/// The game sounds and voice lines a Starfield mod without a plugin replaces.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct ReplacedAudio {
    /// The files the run converts, as [`wwise_files`] lists them.
    pub files: Vec<String>,
    /// Mapper rows for the game's lines and voice types, which name a converted voice file.
    pub rows: Vec<((String, u32), (String, u32))>,
    /// Why the other files are not converted.
    pub problem: Option<String>,
}

/// `converted` is the converted Starfield.esm, `id_maps` what [`find_id_maps`] found for it, `games` the game's own plugins.
pub fn replaced_audio(roots: &[PathBuf], converted: Option<&Path>, id_maps: Option<&Path>, games: &[PathBuf]) -> Result<ReplacedAudio, String> {
    let (voices, sounds): (Vec<String>, Vec<String>) = roots.iter().flat_map(|root| wwise_files(root)).partition(|file| file.starts_with("sound/voice/"));
    let mut audio = ReplacedAudio::default();
    if voices.is_empty() && sounds.is_empty() {
        return Ok(audio);
    }
    let Some(converted) = converted else {
        audio.problem = Some(format!(
            "{} sound and voice file(s) of this mod are not converted: they replace Starfield's own, and only a converted Starfield tells BACUP their new names. \
             Convert and install Starfield with BACUP first, then convert this mod again.",
            voices.len() + sounds.len()
        ));
        return Ok(audio);
    };
    audio.files = sounds;
    if voices.is_empty() {
        return Ok(audio);
    }
    let Some(maps) = id_maps.map(BaseIdMaps::load).transpose()?.flatten().filter(|maps| maps.moved.is_some()) else {
        audio.problem = Some(format!(
            "{} voice file(s) of this mod are not converted: {} is missing beside {}. Every Starfield conversion writes it; convert Starfield again, then this mod.",
            voices.len(),
            id_map_file_name(get_pair(PairId::StarfieldFo4).output_mod_name),
            converted.display()
        ));
        return Ok(audio);
    };
    audio.files.extend(voices);
    let open = |path: &Path| Plugin::open(path).map_err(|error| format!("{}: {error}", path.display()));
    let converted = open(converted)?;
    for path in games {
        let game = open(path)?;
        for sig in [b"INFO", b"VTYP"] {
            let own = game.form_ids(sig).iter().filter(|id| **id >> 24 == game.own_index()).map(|id| id & 0x00FF_FFFF);
            audio.rows.extend(own.filter_map(|local| Some(((game.name.clone(), local), maps.target(&game.name, local, &converted)??))));
        }
    }
    Ok(audio)
}

/// The files in an assets-only folder that nothing converts or ships (an NVSE plugin's INIs, other config, readmes),
/// relative to `folder`. `handled` holds the lowercase relative paths other steps ship: menu files, and the runner and
/// UDF scripts a FNV/FO3 run translates. Archives are unpacked and converted, so they count as converted.
pub fn folder_unconverted_files(folder: &Path, handled: &std::collections::HashSet<String>) -> Vec<String> {
    let mut files: Vec<String> = walkdir::WalkDir::new(folder)
        .into_iter()
        .flatten()
        .filter(|entry| entry.file_type().is_file())
        .filter_map(|entry| Some(entry.path().strip_prefix(folder).ok()?.to_string_lossy().replace('\\', "/")))
        .filter(|relative| {
            let lower = relative.to_ascii_lowercase();
            let archive = lower.ends_with(".bsa") || lower.ends_with(".ba2");
            folder_asset_kind(relative).is_none() && !archive && !handled.contains(&lower)
        })
        .collect();
    files.sort_by_key(|file| file.to_ascii_lowercase());
    files
}

/// With `translates_scripts` (a FNV/FO3 run) this adds the runner files and the UDF files they `CompileScript`.
pub fn folder_handled_files(
    folder: &Path,
    roots: &[PathBuf],
    runner_files: &[conversion_native::fnv_legacy_scripting::runner::RunnerFile],
    translates_scripts: bool,
) -> std::collections::HashSet<String> {
    let relative = |path: &Path| Some(path.strip_prefix(folder).ok()?.to_string_lossy().replace('\\', "/").to_ascii_lowercase());
    let mut handled: std::collections::HashSet<String> = menu_file_plan(roots).iter().filter_map(|(source, _)| relative(source)).collect();
    if folder_asset_rows(roots).iter().any(|row| row["asset_type"] == "nif") {
        // The model step copies these beside the models, and only runs when there are any.
        let files = walkdir::WalkDir::new(folder).into_iter().flatten().filter_map(|entry| relative(entry.path()));
        handled.extend(files.filter(|file| file.starts_with("meshes/") && file.ends_with(".ssf")));
    }
    if translates_scripts {
        const SCRIPTS: &str = "nvse/plugins/scripts/";
        handled.extend(runner_files.iter().map(|file| format!("{SCRIPTS}{}", file.name.to_ascii_lowercase())));
        let compiled = conversion_native::fnv_legacy_scripting::runner::compiled_script_paths(runner_files.iter().map(|file| file.text.as_str()));
        for path in compiled {
            let path = path.replace('\\', "/").to_ascii_lowercase();
            let below = ["data/", "nvse/", "plugins/", "scripts/"].iter().fold(path.as_str(), |rest, prefix| rest.strip_prefix(prefix).unwrap_or(rest));
            handled.insert(format!("{SCRIPTS}{below}"));
        }
    }
    handled
}

/// Why an assets-only run of `folder` would convert nothing. Texture packs often come with their asset folders one
/// or more levels down (`Data/textures`, a FOMOD's `00 Core/Textures`), so the message names those places.
pub fn nothing_to_convert(
    folder: &Path,
    roots: &[PathBuf],
    runner_files: &[conversion_native::fnv_legacy_scripting::runner::RunnerFile],
    translates_scripts: bool,
) -> Option<String> {
    if !folder_asset_rows(roots).is_empty() || !folder_handled_files(folder, roots, runner_files, translates_scripts).is_empty() {
        return None;
    }
    let mut deeper: Vec<PathBuf> = walkdir::WalkDir::new(folder)
        .min_depth(2)
        .max_depth(5)
        .into_iter()
        .flatten()
        .filter(|entry| entry.file_type().is_dir() && ASSET_FOLDERS.iter().any(|name| entry.file_name().eq_ignore_ascii_case(name)))
        .filter_map(|entry| entry.path().parent().map(Path::to_path_buf))
        .collect();
    deeper.sort();
    deeper.dedup();
    let advice = if deeper.is_empty() {
        "If the mod is still packed (.zip, .7z, .rar, .fomod), unpack it first.".to_owned()
    } else {
        let places: Vec<String> = deeper.iter().take(3).map(|path| path.display().to_string()).collect();
        format!("Pick the folder that directly holds them, for example {}.", places.join(" or "))
    };
    Some(format!(
        "There is nothing to convert: {} has no meshes, textures, materials, sound or music folder with files BACUP converts, \
         and no .bsa or .ba2 with any. {advice}",
        folder.display()
    ))
}

pub fn unconverted_files_report(files: &[String]) -> String {
    let mut out = format!("\n## Mod files not converted\n\n{} file(s) in the mod folder are not converted and do not ship:\n\n", files.len());
    for file in files {
        out.push_str(&format!("- `{file}`\n"));
    }
    out
}

/// Mapper rows for a mod's references into its base-game masters, onto the converted base.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BaseSeed {
    pub rows: Vec<((String, u32), (String, u32))>,
    pub by_editor_id: usize,
    pub by_object_id: usize,
    /// Left to the mapper: references to these stay unresolved for the dangling-ref fixups.
    pub unmapped: usize,
    /// Which of the base regen's id maps the seed read (None: it matched by EditorID alone).
    pub id_maps: Option<&'static str>,
    pub settings: Vec<((String, u32), Vec<conv_core::plugin::Sub>)>,
    /// The masters' WEAP records: a mod's creature that carries a base weapon reads its animation fields.
    pub weapons: Vec<((String, u32), Vec<conv_core::plugin::Sub>)>,
    /// The masters' BPTD records: a mod's creature on base body parts projects all of them.
    pub body_parts: Vec<((String, u32), Vec<conv_core::plugin::Sub>)>,
}

/// The base-game settings the creature phases read (movement speeds, action points): a mod's own plugin
/// rarely carries them, so its creatures read them from its masters.
const CREATURE_SETTINGS: [&str; 6] =
    ["fmovebasespeed", "fmoverunmult", "fmovecreaturewalkmin", "fmovecreaturewalkmax", "favdactionpointsbase", "favdactionpointsmult"];

/// Each [`CREATURE_SETTINGS`] GMST as the last master that defines or overrides it holds it.
pub fn base_settings(masters: &[(String, &Plugin)]) -> Vec<((String, u32), Vec<conv_core::plugin::Sub>)> {
    let mut found: HashMap<String, ((String, u32), Vec<conv_core::plugin::Sub>)> = HashMap::new();
    for (name, master) in masters {
        for &id in master.form_ids(b"GMST") {
            let Some(eid) = editor_id(master, id).filter(|eid| CREATURE_SETTINGS.contains(&eid.as_str())) else { continue };
            let Some(rec) = master.read(id) else { continue };
            let owner = master.masters.get((id >> 24) as usize).unwrap_or(name).clone();
            found.insert(eid, ((owner, id & 0x00FF_FFFF), rec.subs));
        }
    }
    let mut settings: Vec<_> = found.into_values().collect();
    settings.sort_by(|a, b| a.0.cmp(&b.0));
    settings
}

/// Every `sig` record of the masters as the last master that defines or overrides it holds it: `(owning plugin,
/// object id)` and its subrecords. A record the mod overrides is left out: the mod's copy is a record of its run.
pub fn base_records(masters: &[(String, &Plugin)], sig: &[u8; 4], plugin: &Plugin) -> Vec<((String, u32), Vec<conv_core::plugin::Sub>)> {
    let overridden: std::collections::HashSet<(String, u32)> = plugin.form_ids(sig).iter()
        .filter_map(|&id| Some((plugin.masters.get((id >> 24) as usize)?.to_ascii_lowercase(), id & 0x00FF_FFFF)))
        .collect();
    let mut found: HashMap<(String, u32), Vec<conv_core::plugin::Sub>> = HashMap::new();
    for (name, master) in masters {
        for &id in master.form_ids(sig) {
            let Some(rec) = master.read(id) else { continue };
            let owner = master.masters.get((id >> 24) as usize).unwrap_or(name).clone();
            found.insert((owner, id & 0x00FF_FFFF), rec.subs);
        }
    }
    let mut records: Vec<_> = found.into_iter().filter(|((owner, local), _)| !overridden.contains(&(owner.to_ascii_lowercase(), *local))).collect();
    records.sort_by(|a, b| a.0.cmp(&b.0));
    records
}

fn editor_id(plugin: &Plugin, form_id: u32) -> Option<String> {
    let rec = plugin.read(form_id)?;
    let data = rec.first(b"EDID")?;
    let text = String::from_utf8_lossy(data.split(|byte| *byte == 0).next().unwrap_or_default()).to_ascii_lowercase();
    (!text.is_empty()).then_some(text)
}

/// The mapper's null plugin: a target with local 0 is written as FormID 0.
const NULL_PLUGIN: &str = "__null__";

/// What the base pair's regen wrote under its output root about where each source record went: the merge's
/// `source_id_map.json`, the translate's [`conversion_native::legacy_pair::MOVED_IDS_FILE`] and the creature corpus's
/// [`CREATURE_COMMIT_REGISTRY`]. A pair without a merge (Oblivion's snapshot) has only the translate's map.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BaseIdMaps {
    /// The merged plugin the base was translated from (`FalloutNV.esm`); its own records keep their ids.
    pub merged_plugin: String,
    /// The merge's map was read (the pair merges its sources).
    pub from_merge: bool,
    /// (source plugin lowercased, local) -> merged local.
    pub merged: HashMap<(String, u32), u32>,
    /// Merged local -> (target plugin, local). None for a base built before the translate wrote this map.
    pub moved: Option<HashMap<u32, (String, u32)>>,
    /// Master of the translated source (lowercased) -> its local -> (target plugin, local) of every record written.
    pub masters: HashMap<String, HashMap<u32, (String, u32)>>,
    /// Merged local -> (target plugin, local) of each merged creature the corpus published: at a fresh id, which
    /// neither map above lists.
    pub creatures: HashMap<u32, (String, u32)>,
}

const CREATURE_COMMIT_REGISTRY: &str = "debug/creature_corpus/record_commit_registry.json";

/// The source game's path key (`settings.paths.<game>`) of the converted base mod folder the player picked.
pub const BASE_MOD_DIR_KEY: &str = "converted_mod_dir";

/// The three maps of a base regen in one file, deployed beside the converted plugin as `<mod>_translate_id_map.json`
/// (`fnv_translate_id_map.json`): the regen's output, where the maps sit, is deleted after a clean deploy.
pub fn id_map_file_name(base_mod: &str) -> String {
    format!("{}_translate_id_map.json", base_mod.to_ascii_lowercase())
}

fn read_json(path: &Path) -> Result<Option<serde_json::Value>, String> {
    match source_vfs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes).map(Some).map_err(|error| format!("{}: {error}", path.display())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!("{}: {error}", path.display())),
    }
}

/// Writes the base regen's maps under `base_root` as one file at `destination`; false when the regen wrote none.
/// The creature registry keeps only its mappings (the whole registry is ~25 MB).
pub fn write_id_map_file(base_root: &Path, destination: &Path) -> Result<bool, String> {
    let merge = read_json(&crate::regen::legacy_pair::source_id_map_path(base_root))?;
    let translate = read_json(&base_root.join(conversion_native::legacy_pair::MOVED_IDS_FILE))?;
    if merge.is_none() && translate.is_none() {
        return Ok(false);
    }
    let registry = read_json(&base_root.join(CREATURE_COMMIT_REGISTRY))?;
    let mappings = registry.as_ref().map(|registry| registry["intent"]["primary_mappings"].clone());
    let bundle = serde_json::json!({
        "source_id_map": merge,
        "translate_id_map": translate,
        "creature_registry": mappings.map(|rows| serde_json::json!({ "intent": { "primary_mappings": rows } })),
    });
    let text = serde_json::to_vec(&bundle).map_err(|error| error.to_string())?;
    std::fs::write(destination, text).map_err(|error| format!("{}: {error}", destination.display()))?;
    Ok(true)
}

/// The id map of the converted base: the deployed file beside its plugin or in a folder the player picked, else the
/// base regen's own output (`mods/<base mod>`).
pub fn find_id_maps(base_mod: &str, folders: &[PathBuf], base_output_roots: &[PathBuf]) -> Option<PathBuf> {
    let file = id_map_file_name(base_mod);
    folders.iter().map(|folder| folder.join(&file)).chain(base_output_roots.iter().cloned()).find(|path| {
        source_vfs::is_file(path)
            || source_vfs::is_file(&crate::regen::legacy_pair::source_id_map_path(path))
            || source_vfs::is_file(&path.join(conversion_native::legacy_pair::MOVED_IDS_FILE))
    })
}

impl BaseIdMaps {
    /// None without the merge's map and the translate's: the base was not built by a regen that writes them.
    pub fn load(found: &Path) -> Result<Option<Self>, String> {
        let (merge, translate, registry) = if source_vfs::is_file(found) {
            let Some(mut bundle) = read_json(found)? else { return Ok(None) };
            let mut take = |key: &str| Some(bundle[key].take()).filter(|value| !value.is_null());
            (take("source_id_map"), take("translate_id_map"), take("creature_registry"))
        } else {
            (
                read_json(&crate::regen::legacy_pair::source_id_map_path(found))?,
                read_json(&found.join(conversion_native::legacy_pair::MOVED_IDS_FILE))?,
                read_json(&found.join(CREATURE_COMMIT_REGISTRY))?,
            )
        };
        let hex = |text: &str| u32::from_str_radix(text, 16).ok();
        let Some(named) = merge.as_ref().map(|m| &m["merged_plugin"]).or(translate.as_ref().map(|t| &t["source_plugin"])) else { return Ok(None) };
        let mut maps = BaseIdMaps { merged_plugin: named.as_str().unwrap_or_default().to_owned(), from_merge: merge.is_some(), ..Self::default() };
        for (plugin, rows) in merge.iter().flat_map(|m| m["plugins"].as_object()).flatten() {
            for (from, to) in rows.as_object().into_iter().flatten() {
                if let (Some(from), Some(to)) = (hex(from), to.as_str().and_then(hex)) {
                    maps.merged.insert((plugin.to_ascii_lowercase(), from), to);
                }
            }
        }
        if let Some(translate) = translate {
            let rows = |value: &serde_json::Value| -> HashMap<u32, (String, u32)> {
                let rows = value.as_object().into_iter().flatten().filter_map(|(from, to)| {
                    let (local, plugin) = to.as_str()?.split_once(':')?;
                    Some((hex(from)?, (plugin.to_owned(), hex(local)?)))
                });
                rows.collect()
            };
            maps.moved = Some(rows(&translate["moved"]));
            maps.masters = translate["masters"].as_object().into_iter().flatten().map(|(name, value)| (name.to_ascii_lowercase(), rows(value))).collect();
        }
        if let Some(registry) = registry {
            let creatures = registry["intent"]["primary_mappings"].as_array().into_iter().flatten().filter_map(|row| {
                let source = &row["source"];
                if !source["plugin"].as_str()?.eq_ignore_ascii_case(&maps.merged_plugin) {
                    return None;
                }
                let (local, plugin) = row["target"].as_str()?.split_once('@')?;
                Some((u32::try_from(source["local_form_id"].as_u64()?).ok()?, (plugin.to_owned(), hex(local)?)))
            });
            maps.creatures = creatures.collect();
        }
        Ok(Some(maps))
    }

    /// The converted record of a base master's own record, by id: `Some(None)` when the regen wrote none.
    /// None when the maps do not cover the master.
    fn target(&self, master: &str, local: u32, converted: &Plugin) -> Option<Option<(String, u32)>> {
        // A record the translate allocated and a later phase dropped is not in the converted base.
        let written = |(plugin, local): &(String, u32)| {
            (!plugin.eq_ignore_ascii_case(&converted.name) || converted.contains(converted.own_index() << 24 | local)).then(|| (plugin.clone(), *local))
        };
        let merged = match self.merged.get(&(master.to_ascii_lowercase(), local)) {
            Some(merged) => *merged,
            None if master.eq_ignore_ascii_case(&self.merged_plugin) => local,
            // The translate lists every record of a master it wrote: one it does not list was not written.
            None => return self.masters.get(&master.to_ascii_lowercase()).map(|rows| rows.get(&local).and_then(written)),
        };
        if let Some(target) = self.creatures.get(&merged).or_else(|| self.moved.as_ref()?.get(&merged)) {
            return Some(written(target));
        }
        // Fresh ids start past every source id, so a record at a merged id is that source record's.
        Some(converted.contains(converted.own_index() << 24 | merged).then(|| (converted.name.clone(), merged)))
    }
}

/// Each record a base master defines maps, by the base regen's id maps when there are any, to the record the
/// regen wrote for it (none: unmapped; without a translate map that includes records it vanilla-remapped).
/// Without maps: the converted record with its EditorID and signature, else the only converted record with
/// that EditorID (a translated signature, e.g. FNV CREA -> NPC_), else (for the master the converted base is
/// named after) the record at the same object id with the same signature. `masters`: the name as the mod
/// spells it, and the plugin. Settings (GMST) never map: a converted plugin never overrides Fallout 4's.
pub fn seed_base_mappings(masters: &[(String, &Plugin)], converted: &Plugin, maps: Option<&BaseIdMaps>) -> BaseSeed {
    let ids: Vec<u32> = converted.all_form_ids().collect();
    let named: Vec<(u32, Sig, String)> =
        ids.par_iter().filter_map(|&id| Some((id, converted.sig(id)?, editor_id(converted, id)?))).collect();
    let mut by_eid: HashMap<String, Vec<(String, u32, Sig)>> = HashMap::new();
    for (id, sig, eid) in named {
        let plugin = converted.masters.get((id >> 24) as usize).unwrap_or(&converted.name).clone();
        by_eid.entry(eid).or_default().push((plugin, id & 0x00FF_FFFF, sig));
    }
    let converted_own = converted.own_index() << 24;
    let mut seed = BaseSeed::default();
    let pick = |eid: &str, sig: Sig| {
        let candidates = by_eid.get(eid).map(Vec::as_slice).unwrap_or_default();
        candidates.iter().find(|(.., s)| *s == sig).or(match candidates {
            [only] => Some(only),
            _ => None,
        })
    };
    for (name, master) in masters {
        let same_plugin = name.eq_ignore_ascii_case(&converted.name);
        let own = master.own_index();
        let ids: Vec<u32> = master.all_form_ids().filter(|id| id >> 24 == own).collect();
        let mut records: Vec<(u32, Sig, Option<String>)> =
            ids.par_iter().filter_map(|&id| Some((id & 0x00FF_FFFF, master.sig(id)?, editor_id(master, id)))).collect();
        records.sort_unstable_by_key(|(local, ..)| *local);
        for (local, sig, eid) in records {
            let setting = sig == *b"GMST";
            let by_id = maps.filter(|_| !setting).and_then(|maps| maps.target(name, local, converted));
            let by_name = || eid.as_deref().filter(|_| !setting).and_then(|eid| pick(eid, sig));
            let target = if let Some(Some(target)) = by_id {
                seed.by_object_id += 1;
                target
            } else if let Some(None) = by_id {
                seed.unmapped += 1;
                (NULL_PLUGIN.to_owned(), 0)
            } else if let Some((plugin, target_local, _)) = by_name() {
                seed.by_editor_id += 1;
                (plugin.clone(), *target_local)
            } else if same_plugin && !setting && converted.sig(converted_own | local) == Some(sig) {
                seed.by_object_id += 1;
                (converted.name.clone(), local)
            } else {
                // Null it: the converted base shares the master's name, so a kept id would point at an
                // unrelated converted record (the dangling-ref sweep checks ids, not signatures).
                seed.unmapped += 1;
                (NULL_PLUGIN.to_owned(), 0)
            };
            seed.rows.push(((name.clone(), local), target));
        }
    }
    seed
}

/// The mod's edits of base-game records the run writes as overrides of the converted base, and those it does not.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OverridePlan {
    /// The mod's raw FormID, how the driver writes it, and the converted record's local.
    pub overrides: Vec<(u32, BaseOverride, u32)>,
    /// Each edit not written: the record (`SIG local:Master EditorID`) and why.
    pub skipped: Vec<(String, String)>,
    /// The mod's own placed refs in base cells whose cell is written.
    pub refs_in_base_cells: Vec<u32>,
    /// Base topics (master name lowercased, local) the mod adds INFOs to that the base conversion did not write 1:1:
    /// the converted base splits a shared topic (GREETING above all) into one topic per quest, so the mod's copy is
    /// converted as a topic of its own and its INFOs go under per-quest topics like the base's. Not mapped in the seed.
    pub topic_hosts: Vec<(String, u32)>,
}

const PLACED: [&[u8; 4]; 10] = [b"REFR", b"ACHR", b"ACRE", b"PGRE", b"PMIS", b"PBEA", b"PFLA", b"PCBE", b"PHZD", b"PARW"];

/// The label of its innermost cell-children group.
fn cell_of(plugin: &Plugin, form_id: u32) -> Option<u32> {
    plugin.group_path(form_id).iter().rev().find(|group| matches!(group.kind, 6 | 8 | 9 | 10)).map(|group| u32::from_le_bytes(group.label))
}

/// Sorts the mod's edits of base-game records (`seed` resolves each onto the converted base): settings, navmeshes
/// and records the regen did not write in `converted` are skipped; a record the mod repeats unchanged is skipped,
/// unless it is a cell or worldspace (written unchanged, as the parent of the mod's placed refs); every other edit
/// is translated over the converted record. A cell the mod moves or edits a placed ref of loses its precombines.
pub fn plan_overrides(plugin: &Plugin, masters: &[(String, &Plugin)], converted: &Plugin, seed: &BaseSeed) -> OverridePlan {
    let targets: HashMap<(String, u32), &(String, u32)> =
        seed.rows.iter().map(|((name, local), target)| ((name.to_ascii_lowercase(), *local), target)).collect();
    let own = plugin.own_index();
    let mut ids: Vec<u32> = plugin.all_form_ids().filter(|id| id >> 24 < own).collect();
    ids.sort_unstable();
    let mut plan = OverridePlan::default();
    let mut edited_cells = std::collections::HashSet::new();
    for id in ids {
        let (Some(sig), Some(master_name)) = (plugin.sig(id), plugin.masters.get((id >> 24) as usize)) else { continue };
        let local = id & 0x00FF_FFFF;
        let master = masters.iter().find(|(name, _)| name.eq_ignore_ascii_case(master_name)).map(|(_, master)| *master);
        let eid = editor_id(plugin, id).map(|eid| format!(" {eid}")).unwrap_or_default();
        let record = format!("{} {local:06X}:{master_name}{eid}", String::from_utf8_lossy(&sig));
        let target = targets.get(&(master_name.to_ascii_lowercase(), local)).copied();
        let unwritten = matches!(target, None | Some((_, 0)));
        // The owning quest: QSTI in FNV, FO3 and Oblivion, QNAM in Skyrim and Fallout 4.
        let ownerless = || {
            master.and_then(|master| master.read(master.own_index() << 24 | local)).is_none_or(|base| base.first(b"QSTI").is_none() && base.first(b"QNAM").is_none())
        };
        if sig == *b"DIAL" && (unwritten || ownerless()) {
            plan.topic_hosts.push((master_name.to_ascii_lowercase(), local));
            continue;
        }
        let skip = match (&sig, target) {
            (b"GMST", _) => Some("converted plugins never override Fallout 4 settings".to_owned()),
            (b"NAVM" | b"NAVI", _) => Some("navmesh edits of base cells are not converted".to_owned()),
            // The seed reaches a base creature's NPC_ for references; the translator has no CREA -> NPC_ override path.
            (b"CREA", _) => Some("edits of base creatures are not converted".to_owned()),
            (_, None | Some((_, 0))) => Some("the converted base has no record for it".to_owned()),
            (_, Some((target_plugin, target_local))) if !target_plugin.eq_ignore_ascii_case(&converted.name) => {
                Some(format!("it is {target_local:06X}:{target_plugin} in the converted base, which converted mods never override"))
            }
            _ => None,
        };
        if let Some(reason) = skip {
            plan.skipped.push((record, reason));
            continue;
        }
        let target_local = target.map_or(0, |(_, local)| *local);
        let edited = plugin.read(id).map(|rec| rec.subs);
        let base = master.and_then(|master| master.read(master.own_index() << 24 | local)).map(|rec| rec.subs);
        // FormIDs inside both read the same only when the mod lists the master's own masters first, in order.
        let aligned = master.is_some_and(|master| {
            (id >> 24) as usize == master.masters.len() && plugin.masters.iter().zip(&master.masters).all(|(a, b)| a.eq_ignore_ascii_case(b))
        });
        let unchanged = aligned && edited.is_some() && base == edited;
        match (unchanged, &sig) {
            (true, b"CELL" | b"WRLD") => plan.overrides.push((id, BaseOverride { translate: false, strip_precombines: false }, target_local)),
            (true, _) => plan.skipped.push((record, "identical to the base record".to_owned())),
            (false, _) => {
                if PLACED.contains(&&sig) {
                    edited_cells.extend(cell_of(plugin, id));
                }
                plan.overrides.push((id, BaseOverride { translate: true, strip_precombines: false }, target_local));
            }
        }
    }
    for (id, how, _) in &mut plan.overrides {
        how.strip_precombines = edited_cells.contains(id);
    }
    let written: std::collections::HashSet<u32> = plan.overrides.iter().map(|(id, ..)| *id).collect();
    let mut orphaned: std::collections::BTreeMap<u32, usize> = std::collections::BTreeMap::new();
    for sig in PLACED {
        for &id in plugin.form_ids(sig).iter().filter(|id| *id >> 24 == own) {
            match cell_of(plugin, id).filter(|cell| cell >> 24 < own) {
                Some(cell) if written.contains(&cell) => plan.refs_in_base_cells.push(id),
                Some(cell) => *orphaned.entry(cell).or_default() += 1,
                None => {}
            }
        }
    }
    plan.refs_in_base_cells.sort_unstable();
    for (cell, count) in orphaned {
        let master = plugin.masters.get((cell >> 24) as usize).map_or("?", String::as_str);
        plan.skipped.push((format!("{count} placed ref(s) in CELL {:06X}:{master}", cell & 0x00FF_FFFF), "their cell is not written".to_owned()));
    }
    plan
}

pub fn override_report(plan: &OverridePlan) -> (String, Vec<String>) {
    let mut reasons: std::collections::BTreeMap<&str, usize> = std::collections::BTreeMap::new();
    for (_, reason) in &plan.skipped {
        *reasons.entry(if reason.starts_with("it is ") { "map onto another plugin" } else { reason }).or_default() += 1;
    }
    let reasons = reasons.iter().map(|(reason, count)| format!("{count}: {reason}")).collect::<Vec<_>>().join("; ");
    let unchanged = plan.overrides.iter().filter(|(_, how, _)| !how.translate).count();
    let summary = format!(
        "base-game edits: {} converted as overrides of the converted base ({unchanged} unchanged cell/worldspace parents), {} new ref(s) placed in base cells, {} skipped{}{}",
        plan.overrides.len(),
        plan.refs_in_base_cells.len(),
        plan.skipped.len(),
        if reasons.is_empty() { String::new() } else { format!(" ({reasons})") },
        if plan.topic_hosts.is_empty() { String::new() } else { format!("; {} base topic(s) converted as the mod's own to host its INFOs", plan.topic_hosts.len()) }
    );
    (summary, plan.skipped.iter().map(|(record, reason)| format!("skipped {record}: {reason}")).collect())
}

/// The planned overrides and refs the output did not get (the translator dropped them), one line each.
pub fn missing_from_output(plan: &OverridePlan, output: &Plugin, converted: &str) -> Vec<String> {
    let Some(base) = output.masters.iter().position(|name| name.eq_ignore_ascii_case(converted)) else { return Vec::new() };
    let mut lines: Vec<String> = plan
        .overrides
        .iter()
        .filter(|(_, _, local)| !output.contains((base as u32) << 24 | local))
        .map(|(id, _, local)| format!("the edit {id:08X} (over {local:06X}:{converted}) was dropped by the translator"))
        .collect();
    let own = output.own_index() << 24;
    let dropped = plan.refs_in_base_cells.iter().filter(|id| !output.contains(own | (*id & 0x00FF_FFFF))).count();
    if dropped > 0 {
        lines.push(format!("{dropped} ref(s) placed in base cells are not in the output at their own id"));
    }
    lines
}

/// Without a converted base every base record maps to null.
pub fn seed_from_paths(paths: &UserModPaths, base_root: &Path) -> Result<(BaseSeed, OverridePlan), String> {
    let open = |path: &Path| Plugin::open(path).map_err(|error| format!("{}: {error}", path.display()));
    let converted = match &paths.base_plugin {
        Some(base) => open(base)?,
        None => Plugin::from_records("", &[], &[]).map_err(|error| error.to_string())?,
    };
    let maps = if paths.base_plugin.is_some() { BaseIdMaps::load(base_root)? } else { None };
    let masters = paths.base_masters.iter().map(|(name, path)| Ok((name.clone(), open(path)?))).collect::<Result<Vec<_>, String>>()?;
    let borrowed: Vec<(String, &Plugin)> = masters.iter().map(|(name, plugin)| (name.clone(), plugin)).collect();
    let others = maps.as_ref().map(|maps| merged_plugins_beside(maps, &paths.base_masters)).unwrap_or_default();
    let others = others.into_iter().map(|(name, path)| Ok((name, open(&path)?))).collect::<Result<Vec<_>, String>>()?;
    // Mapped but never masters of the mod's records: the base's other plugins (DLCs), which kNVSE folders and loose
    // weapon clips name by their own forms.
    let seeded: Vec<(String, &Plugin)> = borrowed.iter().cloned().chain(others.iter().map(|(name, plugin)| (name.clone(), plugin))).collect();
    let mut seed = seed_base_mappings(&seeded, &converted, maps.as_ref());
    seed.id_maps = maps.map(|maps| match (maps.from_merge, maps.moved.is_some()) {
        (true, true) => "merge + translate",
        (true, false) => "merge only",
        (false, _) => "translate",
    });
    seed.settings = base_settings(&borrowed);
    let plugin = open(&paths.plugin)?;
    seed.weapons = base_records(&seeded, b"WEAP", &plugin);
    seed.body_parts = base_records(&borrowed, b"BPTD", &plugin);
    let plan = plan_overrides(&plugin, &borrowed, &converted, &seed);
    seed.rows.retain(|((name, local), _)| !plan.topic_hosts.contains(&(name.to_ascii_lowercase(), *local)));
    Ok((seed, plan))
}

/// The plugins the base regen merged (its DLCs) that the mod does not master, found beside its masters: name as the
/// merge map spells it (lower case) and path. shortcut: by name, not load order; two DLCs that override the same
/// record would need the base's plugin order.
fn merged_plugins_beside(maps: &BaseIdMaps, base_masters: &[(String, PathBuf)]) -> Vec<(String, PathBuf)> {
    let names: std::collections::BTreeSet<&str> = maps.merged.keys().map(|(plugin, _)| plugin.as_str()).collect();
    names
        .into_iter()
        .filter(|name| !base_masters.iter().any(|(master, _)| master.eq_ignore_ascii_case(name)))
        .filter_map(|name| {
            let path = base_masters.iter().filter_map(|(_, path)| path.parent()).map(|dir| dir.join(name)).find(|path| source_vfs::is_file(&path))?;
            Some((name.to_string(), path))
        })
        .collect()
}

/// The warning for creatures the corpus could not convert, from the preparation registry the run wrote under
/// `output_root`. None when the mod has no creatures or all of them converted.
pub fn unconverted_creature_warning(output_root: &Path, plugin: &str) -> Option<String> {
    let registry = output_root.join("debug").join("creature_corpus").join("live_preparation_registry.json");
    let value: serde_json::Value = serde_json::from_slice(&source_vfs::read(&registry).ok()?).ok()?;
    let blocked = value["blocked_candidate_count"].as_u64().filter(|count| *count > 0)?;
    Some(format!("{blocked} creature(s) in {plugin} were not converted; {} lists each one with its reason", registry.display()))
}

/// The mod's unpacked archives go right after the mod folder, so every source-root reader (voice index, voice processing)
/// sees the BSA contents, with loose files first as the game loads them.
pub fn with_archive_roots(mut roots: Vec<PathBuf>, user_mod_roots: &[PathBuf]) -> Vec<PathBuf> {
    let at = roots.iter().position(|root| user_mod_roots.contains(root)).map_or(0, |i| i + 1);
    let archives: Vec<PathBuf> = user_mod_roots.iter().filter(|root| !roots.contains(root)).cloned().collect();
    roots.splice(at..at, archives);
    roots
}

/// The archives the game loads with the plugin (`<stem>.bsa`, `<stem> - *.bsa`, likewise `.ba2`);
/// assets-only: every archive in the folder.
pub fn mod_archives(paths: &UserModPaths) -> Vec<PathBuf> {
    let stem = paths.plugin.file_stem().unwrap_or_default().to_string_lossy().to_ascii_lowercase();
    let mut archives: Vec<PathBuf> = std::fs::read_dir(paths.data_dir())
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            let ext = path.extension().unwrap_or_default().to_string_lossy().to_ascii_lowercase();
            let name = path.file_stem().unwrap_or_default().to_string_lossy().to_ascii_lowercase();
            matches!(ext.as_str(), "bsa" | "ba2") && (paths.assets_only || name == stem || name.starts_with(&format!("{stem} - ")))
        })
        .collect();
    mk_index::extraction::drop_other_voice_languages(&mut archives);
    archives.sort();
    archives
}

/// Where an FNV menu file lands in the output mod (`None`: not a menu file). `parts` are the path components
/// below the mod folder; the folders match case-insensitively (Long 15 ships `Menus/`, The Frontier `menus/`).
fn menu_destination(parts: &[String]) -> Option<String> {
    let lower: Vec<String> = parts.iter().map(|part| part.to_ascii_lowercase()).collect();
    let ext = lower.last()?.rsplit_once('.').map(|(_, ext)| ext).unwrap_or_default();
    match lower.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
        ["menus", "prefabs", _, ..] => Some(format!("Menus/prefabs/{}", parts[2..].join("/"))),
        ["menus", _] if ext == "xml" => Some(format!("Menus/{}", parts[1])),
        ["uio", "public", _] if ext == "txt" => Some(format!("uio/public/{}", parts[2])),
        ["nvse", "plugins", "textinput", _] if ext == "xml" => Some(format!("NVSE/plugins/textinput/{}", parts[3])),
        _ => None,
    }
}

/// The FNV menu files the FusionHUD menu bridge reads at runtime, as `(source file, destination below the mod folder)`:
/// `Menus/*.xml`, `Menus/prefabs/**`, `uio/public/*.txt` and `NVSE/plugins/textinput/*.xml`, plus every texture those XMLs
/// name that the mod ships, at its FNV path under `Textures/` (the rooted `Textures/fnv/` copy only serves records).
/// `Textures/Interface/` stays out: FO4 ships those paths.
pub fn menu_file_plan(roots: &[PathBuf]) -> Vec<(PathBuf, String)> {
    let mut plan: Vec<(PathBuf, String)> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut textures: HashMap<String, (PathBuf, String)> = HashMap::new();
    for root in roots {
        for entry in walkdir::WalkDir::new(root).into_iter().flatten().filter(|entry| entry.file_type().is_file()) {
            let Ok(relative) = entry.path().strip_prefix(root) else { continue };
            let parts: Vec<String> = relative.components().map(|part| part.as_os_str().to_string_lossy().into_owned()).collect();
            if parts.first().is_some_and(|top| top.eq_ignore_ascii_case("textures")) && parts.len() > 1 {
                let below = parts[1..].join("/");
                textures.entry(below.to_ascii_lowercase()).or_insert_with(|| (entry.path().to_path_buf(), format!("Textures/{below}")));
            } else if let Some(destination) = menu_destination(&parts)
                && seen.insert(destination.to_ascii_lowercase())
            {
                plan.push((entry.path().to_path_buf(), destination));
            }
        }
    }
    let named = Regex::new(r"(?i)[\w\-.\\/]+\.dds").expect("static regex");
    let xmls: Vec<PathBuf> = plan.iter().filter(|(_, destination)| destination.ends_with(".xml")).map(|(source, _)| source.clone()).collect();
    for xml in xmls {
        let text = String::from_utf8_lossy(&source_vfs::read(&xml).unwrap_or_default()).into_owned();
        for found in named.find_iter(&text) {
            let path = found.as_str().replace('\\', "/").to_ascii_lowercase();
            let path = path.trim_start_matches('/');
            let path = path.strip_prefix("textures/").unwrap_or(path);
            if path.starts_with("interface/") {
                continue;
            }
            if let Some((source, destination)) = textures.get(path)
                && seen.insert(destination.to_ascii_lowercase())
            {
                plan.push((source.clone(), destination.clone()));
            }
        }
    }
    plan
}

pub fn copy_menu_files(roots: &[PathBuf], mod_root: &Path) -> std::io::Result<usize> {
    let plan = menu_file_plan(roots);
    for (source, destination) in &plan {
        let target = mod_root.join(destination);
        if let Some(parent) = target.parent() {
            crate::util::named_fs::create_dir_all(parent)?;
        }
        crate::util::named_fs::source::copy(source, target)?;
    }
    Ok(plan.len())
}

pub fn script_texts(plugin: &Path) -> Vec<String> {
    let Ok(plugin) = Plugin::open(plugin) else { return Vec::new() };
    plugin
        .all_form_ids()
        .filter_map(|id| plugin.read(id))
        .flat_map(|rec| rec.subs.into_iter().filter(|sub| &sub.sig == b"SCTX").map(|sub| String::from_utf8_lossy(&sub.data).into_owned()).collect::<Vec<_>>())
        .collect()
}

/// Raw asset rows for the meshes scripts name only by path (`SetBipedModelPathAlt`, `SetWeaponModel`,
/// `SetScopeModelPath` string literals), described like the record fields that would name them so the NIF stage treats
/// them as worn (ARMA `MOD2`) or weapon (WEAP `MODL`/`MOD3`) models.
pub fn script_mesh_rows(scripts: &[String]) -> Vec<serde_json::Value> {
    use conversion_native::fnv_legacy_scripting::runner::{script_mesh_paths, ScriptMeshKind};
    script_mesh_paths(scripts.iter().map(String::as_str))
        .into_iter()
        .map(|(kind, path)| {
            let (signature, field) = match kind {
                ScriptMeshKind::Armor => ("ARMA", "MOD2"),
                ScriptMeshKind::Weapon => ("WEAP", "MODL"),
            };
            serde_json::json!({ "asset_type": "nif", "source_path": path.replace('\\', "/"), "source_record_signature": signature, "source_subrecord_sig": field })
        })
        .collect()
}

/// Raw asset rows for the textures scripts put on an object by path (`SwapTexture`, `SwapTextureEx`): New Vegas'
/// ending pictures are named nowhere else.
pub fn script_texture_rows(scripts: &[String]) -> Vec<serde_json::Value> {
    let swap = Regex::new(r#"(?im)^[^;\r\n]*\bswaptexture(?:ex)?\b[\s,]+[^"\r\n]*"[^"\r\n]*"[\s,]*"([^"\r\n]+)""#).expect("static regex");
    let paths: std::collections::BTreeSet<String> = scripts
        .iter()
        .flat_map(|text| swap.captures_iter(text).map(|found| found[1].replace('\\', "/").to_ascii_lowercase()).collect::<Vec<_>>())
        .map(|path| if path.ends_with(".dds") { path } else { format!("{path}.dds") })
        .collect();
    paths
        .into_iter()
        .map(|path| serde_json::json!({ "asset_type": "texture", "source_path": path, "source_record_signature": "SCPT", "source_subrecord_sig": "SCTX" }))
        .collect()
}

/// The sound and texture files the scripts name by quoted path that no record names, as `(source file, destination
/// below the mod folder)`: `Sound/fnv/<path>` and `Textures/fnv/<path>`, where the natives look. Only files the mod
/// ships are planned. Script paths are relative to `Sound\` and `Textures\` (a leading `sound\`/`textures\`/`data\` is tolerated).
pub fn script_asset_plan(roots: &[PathBuf], scripts: &[String]) -> Vec<(PathBuf, String)> {
    let named = Regex::new(r#"(?i)"([^"\r\n]*\.(?:wav|mp3|ogg|dds|nif|kf))""#).expect("static regex");
    let wanted: std::collections::HashSet<String> = scripts
        .iter()
        .flat_map(|text| named.captures_iter(text).map(|found| found[1].replace('\\', "/").to_ascii_lowercase()).collect::<Vec<_>>())
        .map(|path| path.trim_start_matches('/').strip_prefix("data/").unwrap_or(path.trim_start_matches('/')).to_owned())
        .collect();
    let mut plan = Vec::new();
    let mut seen = std::collections::HashSet::new();
    if wanted.is_empty() {
        return plan;
    }
    for root in roots {
        for entry in walkdir::WalkDir::new(root).into_iter().flatten().filter(|entry| entry.file_type().is_file()) {
            let Ok(relative) = entry.path().strip_prefix(root) else { continue };
            let parts: Vec<String> = relative.components().map(|part| part.as_os_str().to_string_lossy().into_owned()).collect();
            let (Some(top), true) = (parts.first().map(|top| top.to_ascii_lowercase()), parts.len() > 1) else { continue };
            let (folder, ext_ok) = match top.as_str() {
                "sound" => ("Sound", ["wav", "mp3", "ogg"].contains(&entry.path().extension().unwrap_or_default().to_string_lossy().to_ascii_lowercase().as_str())),
                "textures" => ("Textures", entry.path().extension().is_some_and(|ext| ext.eq_ignore_ascii_case("dds"))),
                "meshes" => ("Meshes", ["nif", "kf"].contains(&entry.path().extension().unwrap_or_default().to_string_lossy().to_ascii_lowercase().as_str())),
                _ => continue,
            };
            let below = parts[1..].join("/");
            let key = below.to_ascii_lowercase();
            let rooted = format!("{}/{key}", top);
            if ext_ok && (wanted.contains(&key) || wanted.contains(&rooted)) && seen.insert(rooted) {
                plan.push((entry.path().to_path_buf(), format!("{folder}/fnv/{below}")));
            }
        }
    }
    plan
}

/// The data files (.json, .txt) scripts read by a quoted `Data\...` path (JSON NVSE ReadFromJSON, JIP
/// ReadStringFromFile), as `(source file, destination below the mod folder)` at the same place under Data. A path
/// ending in a separator names a folder and ships everything below it (Nova Arizona's `"Data/AZVideos/AZAlien/"` + frame).
pub fn script_data_plan(roots: &[PathBuf], scripts: &[String]) -> Vec<(PathBuf, String)> {
    let named = Regex::new(r#"(?i)"data[/\\]([^"\r\n]+)""#).expect("static regex");
    let wanted: Vec<String> = scripts
        .iter()
        .flat_map(|text| named.captures_iter(text).map(|found| found[1].replace('\\', "/").to_ascii_lowercase()).collect::<Vec<_>>())
        .filter(|path| !path.starts_with('/') && !path.split('/').any(|part| part == ".."))
        .collect();
    let mut plan = Vec::new();
    let mut seen = std::collections::HashSet::new();
    if wanted.is_empty() {
        return plan;
    }
    for root in roots {
        for entry in walkdir::WalkDir::new(root).into_iter().flatten().filter(|entry| entry.file_type().is_file()) {
            let ext = entry.path().extension().unwrap_or_default().to_string_lossy().to_ascii_lowercase();
            let Ok(relative) = entry.path().strip_prefix(root) else { continue };
            let below = relative.components().map(|part| part.as_os_str().to_string_lossy().into_owned()).collect::<Vec<_>>().join("/");
            let key = below.to_ascii_lowercase();
            let named = wanted.iter().any(|path| *path == key || (path.ends_with('/') && key.starts_with(path.as_str())));
            if ["json", "txt"].contains(&ext.as_str()) && named && seen.insert(key) {
                plan.push((entry.path().to_path_buf(), below));
            }
        }
    }
    plan
}

pub fn copy_script_assets(roots: &[PathBuf], scripts: &[String], mod_root: &Path) -> std::io::Result<usize> {
    let mut plan = script_asset_plan(roots, scripts);
    plan.extend(script_data_plan(roots, scripts));
    // A file the asset pipeline already converted ships from `data/`; a second, raw copy would collide in the deploy.
    plan.retain(|(_, destination)| !source_vfs::is_file(&mod_root.join("data").join(destination)));
    for (source, destination) in &plan {
        let target = mod_root.join(destination);
        if let Some(parent) = target.parent() {
            crate::util::named_fs::create_dir_all(parent)?;
        }
        crate::util::named_fs::source::copy(source, target)?;
    }
    Ok(plan.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    use conv_core::plugin::{Rec, Sub};

    #[test]
    fn script_named_data_files_and_folders_ship_loose() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("mod");
        for file in ["AZBBS/Threads/ART/01.json", "AZBBS/Threads/ART/02.json", "AZVideos/AZAlien/ASCII-thumb0001.txt", "AZVideos/AZAlien/x.dds"] {
            std::fs::create_dir_all(root.join(file).parent().unwrap()).unwrap();
            std::fs::write(root.join(file), "x").unwrap();
        }
        let scripts = ["sThreadFile = \"data/azbbs/threads/art/01.json\"\nsVideoFolder = \"Data/AZVideos/AZAlien/\"\nx = \"data/../evil.txt\"".to_string()];
        let mut shipped: Vec<String> = script_data_plan(&[root], &scripts).into_iter().map(|(_, destination)| destination).collect();
        shipped.sort();
        assert_eq!(shipped, ["AZBBS/Threads/ART/01.json", "AZVideos/AZAlien/ASCII-thumb0001.txt"]);
    }

    #[test]
    fn textures_only_a_script_swaps_in_are_collected() {
        let scripts = [r###"SwapTexture OnScreenSlideRef "##GS01:0" "interface\endgame\endscrn_ar01"
screen.SwapTexture "Screen:0" "Weapons\1HandPistol\EuclidScreenFailure.dds" 0
; SwapTexture OnScreenSlideRef "##GS01:0" "interface\endgame\unused""###
            .to_string()];
        let paths: Vec<String> = script_texture_rows(&scripts).iter().map(|row| row["source_path"].as_str().unwrap().to_owned()).collect();
        assert_eq!(paths, ["interface/endgame/endscrn_ar01.dds", "weapons/1handpistol/euclidscreenfailure.dds"]);
    }

    #[test]
    fn the_default_mod_name_is_a_papyrus_identifier() {
        assert_eq!(default_mod_name(Path::new("x/The Frontier.esm"), PairId::FnvFo4), "The_Frontier_FO4");
        assert_eq!(default_mod_name(Path::new("x/1st-Mod.esp"), PairId::FnvFo4), "_1st_Mod_FO4");
        assert_eq!(default_mod_name(Path::new("x/Long15Reloaded.esm"), PairId::FnvFo4), "Long15Reloaded_FO4");
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("WAP F4NV Recharger Weaponry - Main file-82044-1-1688898406");
        std::fs::create_dir_all(&folder).unwrap();
        assert_eq!(default_mod_name(&folder, PairId::FnvFo4), "WAP_F4NV_Recharger_Weaponry_Main_file_FO4");
    }

    fn rec(sig: &[u8; 4], form_id: u32, editor_id: Option<&str>) -> Rec {
        let subs = editor_id.map(|eid| vec![Sub { sig: *b"EDID", data: format!("{eid}\0").into_bytes() }]).unwrap_or_default();
        Rec { sig: *sig, form_id, flags: 0, version_control: 0, form_version: 0, version2: 0, subs }
    }

    #[test]
    fn seeds_base_references_by_editor_id_then_object_id() {
        let source = Plugin::from_records(
            "FalloutNV.esm",
            &[],
            &[
                rec(b"WEAP", 0x000900, Some("WeapNVVarmintRifle")),
                rec(b"CREA", 0x000901, Some("Gecko")),
                rec(b"REFR", 0x000902, None),
                rec(b"REFR", 0x000903, None),
                rec(b"MISC", 0x000904, Some("Gone")),
            ],
        )
        .unwrap();
        let dlc = Plugin::from_records(
            "DeadMoney.esm",
            &["FalloutNV.esm"],
            &[rec(b"ARMO", 0x01_000800, Some("DMHelmet")), rec(b"REFR", 0x01_000902, None), rec(b"WEAP", 0x00_000900, None)],
        )
        .unwrap();
        // Index 0 is Fallout4.esm, 1 the converted base itself.
        let converted = Plugin::from_records(
            "FalloutNV.esm",
            &["Fallout4.esm"],
            &[
                rec(b"WEAP", 0x01_000A00, Some("weapnvvarmintrifle")),
                rec(b"NPC_", 0x01_000901, Some("Gecko")),
                rec(b"REFR", 0x01_000902, None),
                rec(b"STAT", 0x01_000903, None),
                rec(b"ARMO", 0x00_123456, Some("DMHelmet")),
            ],
        )
        .unwrap();
        let seed = seed_base_mappings(&[("FalloutNV.esm".into(), &source), ("deadmoney.esm".into(), &dlc)], &converted, None);
        let row = |p: &str, l: u32, tp: &str, tl: u32| ((p.to_string(), l), (tp.to_string(), tl));
        assert_eq!(
            seed.rows,
            vec![
                row("FalloutNV.esm", 0x900, "FalloutNV.esm", 0xA00),
                row("FalloutNV.esm", 0x901, "FalloutNV.esm", 0x901),
                row("FalloutNV.esm", 0x902, "FalloutNV.esm", 0x902),
                row("FalloutNV.esm", 0x903, NULL_PLUGIN, 0),
                row("FalloutNV.esm", 0x904, NULL_PLUGIN, 0),
                row("deadmoney.esm", 0x800, "Fallout4.esm", 0x123456),
                row("deadmoney.esm", 0x902, NULL_PLUGIN, 0),
            ]
        );
        // 0x903 has another signature in the base, 0x904 is gone, the DLC REFR has no name to go by;
        // the DLC's override of a FalloutNV record is not its own.
        assert_eq!((seed.by_editor_id, seed.by_object_id, seed.unmapped), (3, 1, 3));
    }

    #[test]
    fn seeds_base_references_by_the_regen_id_maps() {
        let dir = tempfile::tempdir().unwrap();
        let debug = dir.path().join("debug");
        std::fs::create_dir_all(&debug).unwrap();
        let merge = r#"{"merged_plugin":"FalloutNV.esm","slots":{"DeadMoney.esm":"500000"},"plugins":{"DeadMoney.esm":{"000800":"500800"}}}"#;
        std::fs::write(debug.join("source_id_map.json"), merge).unwrap();
        let empty = BaseIdMaps::load(dir.path()).unwrap().unwrap();
        assert_eq!((empty.merged.get(&("deadmoney.esm".to_string(), 0x800)), empty.moved.as_ref()), (Some(&0x500800), None));
        let translate = r#"{"source_plugin":"FalloutNV.esm","output_plugin":"FNV.esm","moved":{"000903":"01F276:Fallout4.esm"}}"#;
        std::fs::write(dir.path().join(conversion_native::legacy_pair::MOVED_IDS_FILE), translate).unwrap();
        let maps = BaseIdMaps::load(dir.path()).unwrap().unwrap();
        assert!(BaseIdMaps::load(&dir.path().join("none")).unwrap().is_none());
        let deployed = tempfile::tempdir().unwrap();
        let file = deployed.path().join(id_map_file_name("FNV"));
        assert!(file.ends_with("fnv_translate_id_map.json"));
        assert!(write_id_map_file(dir.path(), &file).unwrap());
        assert_eq!(BaseIdMaps::load(&file).unwrap().unwrap(), maps);
        let roots = [dir.path().to_path_buf()];
        assert_eq!(find_id_maps("FNV", &[deployed.path().to_path_buf()], &roots), Some(file));
        assert_eq!(find_id_maps("FO3", &[deployed.path().to_path_buf()], &roots).as_deref(), Some(dir.path()));
        assert_eq!(find_id_maps("FNV", &[], &[dir.path().join("none")]), None);

        let source = Plugin::from_records(
            "FalloutNV.esm",
            &[],
            &[rec(b"CREA", 0x000901, Some("Gecko")), rec(b"REFR", 0x000902, None), rec(b"AMMO", 0x000903, Some("Ammo10mm")), rec(b"MISC", 0x000904, Some("Dropped")), rec(b"GMST", 0x000905, Some("fJump"))],
        )
        .unwrap();
        let dlc = Plugin::from_records("DeadMoney.esm", &["FalloutNV.esm"], &[rec(b"ARMO", 0x01_000800, None)]).unwrap();
        let converted = Plugin::from_records(
            "FNV.esm",
            &["Fallout4.esm"],
            &[rec(b"NPC_", 0x01_000901, Some("Gecko")), rec(b"REFR", 0x01_000902, None), rec(b"MISC", 0x01_000A00, Some("Dropped")), rec(b"GMST", 0x01_000905, Some("fJump")), rec(b"ARMO", 0x01_500800, None)],
        )
        .unwrap();
        let seed = seed_base_mappings(&[("FalloutNV.esm".into(), &source), ("DeadMoney.esm".into(), &dlc)], &converted, Some(&maps));
        let row = |p: &str, l: u32, tp: &str, tl: u32| ((p.to_string(), l), (tp.to_string(), tl));
        assert_eq!(
            seed.rows,
            vec![
                row("FalloutNV.esm", 0x901, "FNV.esm", 0x901),
                row("FalloutNV.esm", 0x902, "FNV.esm", 0x902),
                row("FalloutNV.esm", 0x903, "Fallout4.esm", 0x1F276),
                row("FalloutNV.esm", 0x904, NULL_PLUGIN, 0),
                row("FalloutNV.esm", 0x905, NULL_PLUGIN, 0),
                row("DeadMoney.esm", 0x800, "FNV.esm", 0x500800),
            ]
        );
        assert_eq!((seed.by_object_id, seed.by_editor_id, seed.unmapped), (4, 0, 2), "the id map wins over a same-named record elsewhere");
    }

    /// A mapping onto a record the converted base lacks, and a template row, map nothing.
    #[test]
    fn seeds_base_creatures_by_the_creature_commit_registry() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("debug/creature_corpus")).unwrap();
        let merge = r#"{"merged_plugin":"FalloutNV.esm","plugins":{"OldWorldBlues.esm":{"014348":"714348"}}}"#;
        std::fs::write(dir.path().join("debug/source_id_map.json"), merge).unwrap();
        let mapping = |plugin: &str, local: u32, target: &str| format!(r#"{{"source":{{"namespace":"fnv","plugin":"{plugin}","local_form_id":{local}}},"target":"{target}"}}"#);
        let rows = [
            mapping("FalloutNV.esm", 0x10CD73, "900D31@FNV.esm"),
            mapping("FalloutNV.esm", 0x714348, "900D40@FNV.esm"),
            mapping("FalloutNV.esm", 0x027053, "900E00@FNV.esm"),
            mapping("B21_LegacyTemplate_00.esm", 0x0A4E5D, "9269EA@FNV.esm"),
        ];
        std::fs::write(dir.path().join(CREATURE_COMMIT_REGISTRY), format!(r#"{{"version":2,"intent":{{"primary_mappings":[{}]}}}}"#, rows.join(","))).unwrap();
        let maps = BaseIdMaps::load(dir.path()).unwrap().unwrap();
        assert_eq!(maps.creatures.len(), 3);

        let source = Plugin::from_records("FalloutNV.esm", &[], &[rec(b"CREA", 0x10CD73, Some("NVCrGecko")), rec(b"CREA", 0x027053, Some("AudioTemplateAnt")), rec(b"CREA", 0x0A4E5D, Some("CrBrahminPackA"))]).unwrap();
        let dlc = Plugin::from_records("OldWorldBlues.esm", &["FalloutNV.esm"], &[rec(b"CREA", 0x01_014348, Some("AudioTemplateNVDLC03RobotMrHandy"))]).unwrap();
        let converted = Plugin::from_records("FNV.esm", &["Fallout4.esm"], &[rec(b"NPC_", 0x01_900D31, Some("NVCrGecko")), rec(b"NPC_", 0x01_900D40, None)]).unwrap();
        let seed = seed_base_mappings(&[("FalloutNV.esm".into(), &source), ("OldWorldBlues.esm".into(), &dlc)], &converted, Some(&maps));
        let row = |p: &str, l: u32, tp: &str, tl: u32| ((p.to_string(), l), (tp.to_string(), tl));
        assert_eq!(
            seed.rows,
            vec![
                row("FalloutNV.esm", 0x027053, NULL_PLUGIN, 0),
                row("FalloutNV.esm", 0x0A4E5D, NULL_PLUGIN, 0),
                row("FalloutNV.esm", 0x10CD73, "FNV.esm", 0x900D31),
                row("OldWorldBlues.esm", 0x014348, "FNV.esm", 0x900D40),
            ]
        );
    }

    fn grup(label: u32, kind: i32, children: &[u8]) -> Vec<u8> {
        [&b"GRUP"[..], &((children.len() + 24) as u32).to_le_bytes(), &label.to_le_bytes(), &kind.to_le_bytes(), &[0; 8], children].concat()
    }

    fn record(sig: &[u8; 4], form_id: u32, subs: &[(&[u8; 4], &[u8])]) -> Vec<u8> {
        let payload: Vec<u8> = subs.iter().flat_map(|(sig, data)| [&sig[..], &(data.len() as u16).to_le_bytes(), data].concat()).collect();
        [&sig[..], &(payload.len() as u32).to_le_bytes(), &0u32.to_le_bytes(), &form_id.to_le_bytes(), &[0; 8], &payload].concat()
    }

    fn plugin(name: &str, masters: &[&str], body: &[Vec<u8>]) -> Plugin {
        let mut header = vec![(b"HEDR", vec![0, 0, 0x80, 0x3F, 0, 0, 0, 0, 0, 8, 0, 0])];
        for master in masters {
            header.push((b"MAST", format!("{master}\0").into_bytes()));
            header.push((b"DATA", vec![0; 8]));
        }
        let header: Vec<(&[u8; 4], &[u8])> = header.iter().map(|(sig, data)| (*sig, data.as_slice())).collect();
        Plugin::from_bytes(name, [record(b"TES4", 0, &header), body.concat()].concat()).unwrap()
    }

    #[test]
    fn base_settings_take_the_last_masters_creature_settings() {
        let gmst = |id: u32, eid: &[u8], value: f32| record(b"GMST", id, &[(b"EDID", eid), (b"DATA", &value.to_le_bytes())]);
        let game = plugin(
            "FalloutNV.esm",
            &[],
            &[grup(u32::from_le_bytes(*b"GMST"), 0, &[gmst(0x14B91, b"fMoveBaseSpeed\0", 77.0), gmst(0x14E37, b"fMoveRunMult\0", 4.0), gmst(0x800, b"fJump\0", 1.0)].concat())],
        );
        let dlc = plugin("DeadMoney.esm", &["FalloutNV.esm"], &[grup(u32::from_le_bytes(*b"GMST"), 0, &gmst(0x00_014E37, b"fMoveRunMult\0", 5.0))]);
        let settings = base_settings(&[("FalloutNV.esm".into(), &game), ("DeadMoney.esm".into(), &dlc)]);
        let rows: Vec<_> = settings.iter().map(|((plugin, local), subs)| (plugin.as_str(), *local, subs[1].data.clone())).collect();
        assert_eq!(rows, [("FalloutNV.esm", 0x14B91, 77f32.to_le_bytes().to_vec()), ("FalloutNV.esm", 0x14E37, 5f32.to_le_bytes().to_vec())]);
    }

    #[test]
    fn base_records_take_each_masters_last_copy_by_owner() {
        let weap = |id: u32, eid: &[u8]| record(b"WEAP", id, &[(b"EDID", eid)]);
        let game = plugin("FalloutNV.esm", &[], &[grup(u32::from_le_bytes(*b"WEAP"), 0, &[weap(0x18E54, b"WeapMiniSentry\0"), weap(0x78CC4, b"WeapLaser\0")].concat())]);
        let dlc = plugin("DeadMoney.esm", &["FalloutNV.esm"], &[grup(u32::from_le_bytes(*b"WEAP"), 0, &[weap(0x00_018E54, b"WeapMiniSentryDM\0"), weap(0x01_000900, b"WeapHolorifle\0")].concat())]);
        let edit = plugin("MyMod.esp", &["FalloutNV.esm"], &[grup(u32::from_le_bytes(*b"WEAP"), 0, &weap(0x00_078CC4, b"WeapLaserMine\0"))]);
        let weapons = base_records(&[("FalloutNV.esm".into(), &game), ("DeadMoney.esm".into(), &dlc)], b"WEAP", &edit);
        let rows: Vec<_> = weapons.iter().map(|((plugin, local), subs)| (plugin.as_str(), *local, subs[0].data.clone())).collect();
        assert_eq!(rows, [
            ("DeadMoney.esm", 0x900, b"WeapHolorifle\0".to_vec()),
            ("FalloutNV.esm", 0x18E54, b"WeapMiniSentryDM\0".to_vec()),
        ]);
    }

    #[test]
    fn plans_base_edits_by_category() {
        let npc = |name: &[u8]| record(b"NPC_", 0x00_000900, &[(b"EDID", b"Raul\0"), (b"FULL", name)]);
        let interior = || record(b"CELL", 0x00_000A00, &[(b"EDID", b"Lucky38\0")]);
        let world = record(b"WRLD", 0x00_000B00, &[(b"EDID", b"WastelandNV\0")]);
        let exterior = record(b"CELL", 0x00_000B01, &[(b"XCLC", &[0; 12])]);
        let base_ref = |x: u8| record(b"REFR", 0x00_000A01, &[(b"NAME", &0x00_000C00u32.to_le_bytes()), (b"DATA", &[x; 24])]);
        let game = plugin(
            "FalloutNV.esm",
            &[],
            &[
                grup(u32::from_le_bytes(*b"GMST"), 0, &record(b"GMST", 0x00_000800, &[(b"EDID", b"fJump\0")])),
                grup(u32::from_le_bytes(*b"MISC"), 0, &[record(b"MISC", 0x00_000801, &[(b"EDID", b"Same\0")]), record(b"MISC", 0x00_000802, &[(b"EDID", b"Gone\0")])].concat()),
                grup(u32::from_le_bytes(*b"NPC_"), 0, &npc(b"Raul\0")),
                grup(u32::from_le_bytes(*b"CELL"), 0, &[interior(), grup(0xA00, 6, &grup(0xA00, 9, &base_ref(0)))].concat()),
                grup(u32::from_le_bytes(*b"WRLD"), 0, &[world.clone(), grup(0xB00, 1, &exterior)].concat()),
            ],
        );
        let new_ref = |id: u32| record(b"REFR", id, &[(b"NAME", &0x00_000C00u32.to_le_bytes())]);
        let edit = plugin(
            "Long15.esm",
            &["FalloutNV.esm"],
            &[
                grup(u32::from_le_bytes(*b"GMST"), 0, &record(b"GMST", 0x00_000800, &[(b"EDID", b"fJump\0"), (b"DATA", &[1; 4])])),
                grup(u32::from_le_bytes(*b"MISC"), 0, &[record(b"MISC", 0x00_000801, &[(b"EDID", b"Same\0")]), record(b"MISC", 0x00_000802, &[(b"EDID", b"Gone2\0")])].concat()),
                grup(u32::from_le_bytes(*b"NPC_"), 0, &npc(b"Raul Tejada\0")),
                grup(u32::from_le_bytes(*b"CELL"), 0, &[interior(), grup(0xA00, 6, &grup(0xA00, 9, &[base_ref(1), new_ref(0x01_000800)].concat()))].concat()),
                grup(u32::from_le_bytes(*b"WRLD"), 0, &[world, grup(0xB00, 1, &[exterior, grup(0xB01, 6, &grup(0xB01, 9, &new_ref(0x01_000801)))].concat())].concat()),
                grup(u32::from_le_bytes(*b"CELL"), 0, &[record(b"CELL", 0x00_000D00, &[]), grup(0xD00, 6, &grup(0xD00, 9, &new_ref(0x01_000802)))].concat()),
            ],
        );
        let converted = Plugin::from_records("FNV.esm", &["Fallout4.esm"], &[]).unwrap();
        let fnv = |local: u32| ((String::from("FalloutNV.esm"), local), (String::from("FNV.esm"), local));
        let mut rows: Vec<_> = [0x801, 0x900, 0xA00, 0xA01, 0xB00, 0xB01].map(fnv).into();
        rows.push((("FalloutNV.esm".into(), 0x802), (NULL_PLUGIN.into(), 0)));
        let seed = BaseSeed { rows, ..BaseSeed::default() };
        let plan = plan_overrides(&edit, &[("FalloutNV.esm".into(), &game)], &converted, &seed);

        let how = |translate, strip_precombines| BaseOverride { translate, strip_precombines };
        assert_eq!(
            plan.overrides,
            [
                (0x00_000900, how(true, false), 0x900),
                (0x00_000A00, how(false, true), 0xA00),
                (0x00_000A01, how(true, false), 0xA01),
                (0x00_000B00, how(false, false), 0xB00),
                (0x00_000B01, how(false, false), 0xB01),
            ]
        );
        assert_eq!(plan.refs_in_base_cells, [0x01_000800, 0x01_000801]);
        let skipped: Vec<(&str, &str)> = plan.skipped.iter().map(|(record, reason)| (record.as_str(), reason.as_str())).collect();
        assert_eq!(
            skipped,
            [
                ("GMST 000800:FalloutNV.esm fjump", "converted plugins never override Fallout 4 settings"),
                ("MISC 000801:FalloutNV.esm same", "identical to the base record"),
                ("MISC 000802:FalloutNV.esm gone2", "the converted base has no record for it"),
                ("CELL 000D00:FalloutNV.esm", "the converted base has no record for it"),
                ("1 placed ref(s) in CELL 000D00:FalloutNV.esm", "their cell is not written"),
            ]
        );
        let (summary, lines) = override_report(&plan);
        assert!(summary.starts_with("base-game edits: 5 converted as overrides of the converted base (3 unchanged"), "{summary}");
        assert!(summary.contains("2 new ref(s) placed in base cells, 5 skipped"), "{summary}");
        assert_eq!(lines[0], "skipped GMST 000800:FalloutNV.esm fjump: converted plugins never override Fallout 4 settings");

        let output = Plugin::from_records("Long15.esm", &["Fallout4.esm", "FNV.esm"], &[rec(b"NPC_", 0x01_000900, None), rec(b"CELL", 0x01_000A00, None), rec(b"REFR", 0x02_000800, None)])
            .unwrap();
        let missing = missing_from_output(&plan, &output, "FNV.esm");
        assert_eq!(missing.len(), 4, "{missing:?}");
        assert_eq!(missing[3], "1 ref(s) placed in base cells are not in the output at their own id");
    }

    #[test]
    fn base_topics_hosting_the_mods_infos_are_converted_as_the_mods_own() {
        let owner = 0x00_000C00u32.to_le_bytes();
        let topic = |id: u32, eid: &[u8], owned: bool| {
            let mut subs: Vec<(&[u8; 4], &[u8])> = vec![(b"EDID", eid)];
            if owned {
                subs.push((b"QSTI", &owner));
            }
            record(b"DIAL", id, &subs)
        };
        let dial_group = |topics: Vec<Vec<u8>>| grup(u32::from_le_bytes(*b"DIAL"), 0, &topics.concat());
        let game = plugin("FalloutNV.esm", &[], &[dial_group(vec![topic(0xC8, b"GREETING ", false), topic(0x900, b"Owned ", true), topic(0x901, b"Gone ", true)])]);
        let edit = plugin("Mod.esp", &["FalloutNV.esm"], &[dial_group(vec![topic(0xC8, b"GREETING ", false), topic(0x900, b"Owned ", true), topic(0x901, b"Gone ", true)])]);
        let converted = Plugin::from_records("FNV.esm", &["Fallout4.esm"], &[]).unwrap();
        let fnv = |local: u32| ((String::from("FalloutNV.esm"), local), (String::from("FNV.esm"), local));
        let seed = BaseSeed { rows: vec![fnv(0xC8), fnv(0x900), (("FalloutNV.esm".into(), 0x901), (NULL_PLUGIN.into(), 0))], ..BaseSeed::default() };
        let plan = plan_overrides(&edit, &[("FalloutNV.esm".into(), &game)], &converted, &seed);
        assert_eq!(plan.topic_hosts, [("falloutnv.esm".to_string(), 0xC8), ("falloutnv.esm".to_string(), 0x901)]);
        assert_eq!(plan.overrides.len(), 0, "{:?}", plan.overrides);
        assert_eq!(plan.skipped, [("DIAL 000900:FalloutNV.esm owned".to_string(), "identical to the base record".to_string())]);
        assert!(override_report(&plan).0.ends_with("; 2 base topic(s) converted as the mod's own to host its INFOs"));
    }

    #[test]
    fn skyrim_topics_owned_through_qnam_are_ordinary_edits() {
        let owner = 0x00_000C00u32.to_le_bytes();
        let topic = |eid: &[u8]| record(b"DIAL", 0x900, &[(b"EDID", eid), (b"QNAM", &owner)]);
        let dial_group = |topic: Vec<u8>| grup(u32::from_le_bytes(*b"DIAL"), 0, &topic);
        let game = plugin("Skyrim.esm", &[], &[dial_group(topic(b"Owned "))]);
        let edit = plugin("Mod.esp", &["Skyrim.esm"], &[dial_group(topic(b"Edited "))]);
        let converted = Plugin::from_records("Skyrim.esm", &["Fallout4.esm"], &[]).unwrap();
        let seed = BaseSeed { rows: vec![(("Skyrim.esm".into(), 0x900), ("Skyrim.esm".into(), 0x900))], ..BaseSeed::default() };
        let plan = plan_overrides(&edit, &[("Skyrim.esm".into(), &game)], &converted, &seed);
        assert!(plan.topic_hosts.is_empty(), "{:?}", plan.topic_hosts);
        assert_eq!(plan.overrides.len(), 1, "{:?}", plan.skipped);
    }

    #[test]
    fn seeds_base_references_by_the_translate_map_alone() {
        let dir = tempfile::tempdir().unwrap();
        let translate = r#"{"source_plugin":"AltarESPMain.esp","output_plugin":"OblivionRemastered.esm","moved":{"000801":"000A01:OblivionRemastered.esm"},
            "masters":{"Oblivion.esm":{"000010":"000010:OblivionRemastered.esm","000011":"01F276:Fallout4.esm","000013":"000013:OblivionRemastered.esm"}}}"#;
        let path = dir.path().join(conversion_native::legacy_pair::MOVED_IDS_FILE);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, translate).unwrap();
        let maps = BaseIdMaps::load(dir.path()).unwrap().unwrap();
        assert_eq!((maps.merged_plugin.as_str(), maps.from_merge), ("AltarESPMain.esp", false));
        let oblivion = Plugin::from_records(
            "Oblivion.esm",
            &[],
            &[rec(b"MISC", 0x10, Some("Kept")), rec(b"AMMO", 0x11, Some("Arrow")), rec(b"MISC", 0x12, Some("NotWritten")), rec(b"MISC", 0x13, Some("Dropped"))],
        )
        .unwrap();
        let altar = Plugin::from_records("AltarESPMain.esp", &["Oblivion.esm"], &[rec(b"MISC", 0x01_000801, Some("Moved"))]).unwrap();
        let converted = Plugin::from_records(
            "OblivionRemastered.esm",
            &["Fallout4.esm"],
            &[rec(b"MISC", 0x01_000010, Some("Kept")), rec(b"MISC", 0x01_000012, Some("NotWritten")), rec(b"MISC", 0x01_000A01, Some("Moved"))],
        )
        .unwrap();
        let seed = seed_base_mappings(&[("Oblivion.esm".into(), &oblivion), ("AltarESPMain.esp".into(), &altar)], &converted, Some(&maps));
        let row = |p: &str, l: u32, tp: &str, tl: u32| ((p.to_string(), l), (tp.to_string(), tl));
        assert_eq!(
            seed.rows,
            vec![
                row("Oblivion.esm", 0x10, "OblivionRemastered.esm", 0x10),
                row("Oblivion.esm", 0x11, "Fallout4.esm", 0x1F276),
                row("Oblivion.esm", 0x12, NULL_PLUGIN, 0),
                row("Oblivion.esm", 0x13, NULL_PLUGIN, 0),
                row("AltarESPMain.esp", 0x801, "OblivionRemastered.esm", 0xA01),
            ]
        );
    }

    #[test]
    fn resolve_paths_fails_early_on_other_masters_and_a_missing_base() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("Data");
        std::fs::create_dir_all(&data).unwrap();
        let write = |path: &Path, masters: &[&str]| {
            std::fs::write(path, Plugin::from_records("x.esp", masters, &[]).unwrap().bytes()).unwrap();
        };
        write(&data.join("FalloutNV.esm"), &[]);
        let mod_plugin = dir.path().join("Mod.esp");
        let source = UserModSource { plugin: mod_plugin.clone(), game: crate::model::user_mod::UserModGame::FalloutNv, assets_only: false, regen_master_lod: false, maps_dir: None };
        let base = dir.path().join("mods/FNV/FNV.esm");
        let pair = PairId::FnvFo4;

        write(&mod_plugin, &["FalloutNV.esm", "Other.esp"]);
        let error = resolve_paths(&source, pair, &[base.clone()], &[data.clone()]).unwrap_err();
        assert!(error.contains("Other.esp"), "{error}");

        assert!(resolve_paths(&source, PairId::SkyrimSeFo4, &[base.clone()], &[data.clone()]).is_err());

        write(&mod_plugin, &["FalloutNV.esm"]);
        let paths = resolve_paths(&source, pair, &[base.clone()], &[data.clone()]).unwrap();
        assert_eq!(paths.base_plugin, None, "an unconverted base is allowed; its references are removed");

        std::fs::create_dir_all(base.parent().unwrap()).unwrap();
        write(&base, &["Fallout4.esm"]);
        let paths = resolve_paths(&source, pair, &[base.clone()], &[data.clone()]).unwrap();
        assert_eq!(paths.base_plugin, Some(base));
        assert_eq!(paths.base_masters, vec![("FalloutNV.esm".to_string(), data.join("FalloutNV.esm"))]);

        let folder = UserModSource { plugin: dir.path().to_path_buf(), assets_only: true, ..source.clone() };
        assert_eq!(resolve_paths(&folder, pair, &[], &[]).unwrap().plugin_name(), format!("{}.esp", dir.path().file_name().unwrap().to_string_lossy()));
        let game_data = UserModSource { plugin: data.clone(), ..folder };
        assert!(resolve_paths(&game_data, pair, &[], &[]).unwrap_err().contains("FalloutNV.esm"));
    }

    #[test]
    fn a_starfield_sound_replacer_needs_the_converted_base_and_its_voice_lines_the_id_maps() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("mod");
        let voice = "sound/voice/starfield.esm/npcfsarahmorgan/009a8c5e.wem";
        for file in ["Sound/Soundbanks/125074477.wem", voice, "sound/readme.txt"] {
            let path = folder.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, b"").unwrap();
        }
        let write = |path: &str, masters: &[&str], records: &[Rec]| {
            let path = dir.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, Plugin::from_records(path.file_name().unwrap().to_str().unwrap(), masters, records).unwrap().bytes()).unwrap();
            path
        };
        let game = write("game/Starfield.esm", &[], &[rec(b"INFO", 0x812, None), rec(b"INFO", 0x813, None), rec(b"VTYP", 0x900, Some("Sarah")), rec(b"WEAP", 0x901, Some("Gun"))]);
        let base = write("mods/Starfield/Starfield.esm", &["Fallout4.esm"], &[rec(b"INFO", 0x0100_0812, None), rec(b"INFO", 0x0100_0700, None), rec(b"VTYP", 0x0100_0900, Some("Sarah"))]);

        let source = UserModSource { plugin: folder.clone(), game: crate::model::user_mod::UserModGame::Starfield, assets_only: true, regen_master_lod: false, maps_dir: None };
        let resolved = |source: &UserModSource| resolve_paths(source, PairId::StarfieldFo4, &[base.clone()], &[]).unwrap().base_plugin;
        assert_eq!(resolved(&source), Some(base.clone()));
        let silent = dir.path().join("game");
        assert!(!holds_wwise_files(&silent), "a mod without sounds does not load the converted base");

        let (roots, games) = ([folder], [game]);
        let missing = replaced_audio(&roots, None, None, &games).unwrap();
        assert!(missing.files.is_empty() && missing.problem.unwrap().contains("Convert and install Starfield"));

        let base_root = base.parent().unwrap();
        let unmapped = replaced_audio(&roots, Some(&base), None, &games).unwrap();
        assert_eq!(unmapped.files, ["sound/soundbanks/125074477.wem"]);
        assert!(unmapped.problem.unwrap().contains("starfield_translate_id_map.json"));

        std::fs::create_dir_all(base_root.join("debug")).unwrap();
        std::fs::write(base_root.join("debug/source_id_map.json"), r#"{"merged_plugin":"Starfield.esm","slots":{},"plugins":{}}"#).unwrap();
        let moved = r#"{"source_plugin":"Starfield.esm","output_plugin":"Starfield.esm","moved":{"000813":"000700:Starfield.esm"}}"#;
        std::fs::write(base_root.join(conversion_native::legacy_pair::MOVED_IDS_FILE), moved).unwrap();
        let audio = replaced_audio(&roots, Some(&base), Some(base_root), &games).unwrap();
        assert_eq!((audio.files, audio.problem), (vec!["sound/soundbanks/125074477.wem".to_string(), voice.to_string()], None));
        let rows: Vec<(u32, u32)> = audio.rows.iter().map(|((_, from), (_, to))| (*from, *to)).collect();
        assert_eq!(rows, [(0x812, 0x812), (0x813, 0x700), (0x900, 0x900)], "lines and voice types only");
    }

    #[test]
    fn folder_rows_cover_convertible_files_once() {
        let dir = tempfile::tempdir().unwrap();
        for file in ["meshes/a/b.nif", "Textures/a/b.dds", "sound/fx/x.wav", "meshes/readme.txt", "b.esp"] {
            let path = dir.path().join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, b"").unwrap();
        }
        let roots = [dir.path().to_path_buf(), dir.path().to_path_buf()];
        let mut rows: Vec<(String, String)> = folder_asset_rows(&roots)
            .iter()
            .map(|row| (row["asset_type"].as_str().unwrap().into(), row["source_path"].as_str().unwrap().into()))
            .collect();
        rows.sort();
        let expected = [("nif", "meshes/a/b.nif"), ("sound", "sound/fx/x.wav"), ("texture", "Textures/a/b.dds")];
        assert_eq!(rows, expected.map(|(kind, path)| (kind.to_string(), path.to_string())));
    }

    #[test]
    fn a_plugin_less_folder_reports_the_files_nothing_converts() {
        let dir = tempfile::tempdir().unwrap();
        let runner = "SetWeaponModel WeapNVRechargerPistol 0 \"tigerx87\\weapons\\recharger\\rechargerpistol.nif\"\nCompileScript \"WAP\\helper.txt\"\n";
        for (file, text) in [
            ("meshes/tigerx87/weapons/recharger/rechargerpistol.nif", ""),
            ("meshes/tigerx87/weapons/recharger/rechargerpistol.ssf", ""),
            ("nvse/plugins/scripts/gr_WAPF4NVRecharger.txt", runner),
            ("nvse/plugins/scripts/WAP/helper.txt", "; udf"),
            ("nvse/plugins/scripts/gl_Other.txt", "SetWeaponModel X 0 \"a.nif\""),
            ("Config/ISControl/RechargerPistol.ini", "[Main]"),
            ("Menus/main_loading.xml", "<menu/>"),
            ("Recharger - Main.bsa", ""),
        ] {
            let path = dir.path().join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        let roots = [dir.path().to_path_buf()];
        let runner_files = conversion_native::fnv_legacy_scripting::runner::discover(&roots);
        assert_eq!(runner_files.len(), 1);

        let fnv = folder_handled_files(dir.path(), &roots, &runner_files, true);
        assert_eq!(
            folder_unconverted_files(dir.path(), &fnv),
            ["Config/ISControl/RechargerPistol.ini", "nvse/plugins/scripts/gl_Other.txt"],
            "the gr_ runner file and the UDF it compiles become the start-game quest; menus ship loose; the BSA is unpacked"
        );
        let skyrim = folder_handled_files(dir.path(), &roots, &runner_files, false);
        assert_eq!(folder_unconverted_files(dir.path(), &skyrim).len(), 4, "only a FNV/FO3 run translates runner files");

        let report = unconverted_files_report(&folder_unconverted_files(dir.path(), &fnv));
        assert!(report.contains("## Mod files not converted") && report.contains("- `Config/ISControl/RechargerPistol.ini`"), "{report}");
    }

    #[test]
    fn a_folder_with_its_textures_too_deep_says_which_folder_to_pick() {
        let dir = tempfile::tempdir().unwrap();
        let texture = dir.path().join("00 Core/Textures/clutter/apple.dds");
        std::fs::create_dir_all(texture.parent().unwrap()).unwrap();
        std::fs::write(&texture, b"x").unwrap();
        let problem = |folder: &Path| nothing_to_convert(folder, &[folder.to_path_buf()], &[], true);
        let core = dir.path().join("00 Core");
        let error = problem(dir.path()).unwrap();
        assert!(error.contains(&format!("for example {}.", core.display())), "{error}");
        assert_eq!(problem(&core), None);
        std::fs::remove_dir_all(&core).unwrap();
        std::fs::write(dir.path().join("Pack.7z"), b"x").unwrap();
        assert!(problem(dir.path()).unwrap().contains("unpack it first"));
    }

    #[test]
    fn menu_files_ship_loose_with_the_textures_their_xml_names() {
        let dir = tempfile::tempdir().unwrap();
        let files = [
            ("Menus/ALNewspaper01.xml", "<filename> Long15Reloaded\\interface\\misc\\AL_Newspaper.dds </filename><filename>interface\\misc\\slider.dds</filename>"),
            ("Menus/prefabs/book_box.xml", "<filename> solid.dds </filename>"),
            ("Menus/notes.txt", "not a menu"),
            ("menus/prefabs/tgspy/HealthBars.xml", "<a> thefrontier\\interface\\hud\\ui_veh_hp00.dds </a>"),
            ("uio/public/ui.txt", "x"),
            ("uio/public/ui.xml", "x"),
            ("nvse/plugins/textinput/texteditmenu.xml", "<x/>"),
            ("Textures/long15reloaded/interface/misc/AL_Newspaper.dds", "dds"),
            ("Textures/interface/misc/slider.dds", "vanilla"),
            ("Textures/thefrontier/interface/hud/ui_veh_hp00.dds", "dds"),
            ("Textures/unrelated.dds", "dds"),
        ];
        for (file, content) in files {
            let path = dir.path().join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, content).unwrap();
        }
        let out = tempfile::tempdir().unwrap();
        assert_eq!(copy_menu_files(&[dir.path().to_path_buf()], out.path()).unwrap(), 7);
        let mut shipped: Vec<String> = walkdir::WalkDir::new(out.path())
            .into_iter()
            .flatten()
            .filter(|entry| entry.file_type().is_file())
            .map(|entry| entry.path().strip_prefix(out.path()).unwrap().to_string_lossy().replace('\\', "/"))
            .collect();
        shipped.sort();
        assert_eq!(
            shipped,
            [
                "Menus/ALNewspaper01.xml",
                "Menus/prefabs/book_box.xml",
                "Menus/prefabs/tgspy/HealthBars.xml",
                "NVSE/plugins/textinput/texteditmenu.xml",
                "Textures/long15reloaded/interface/misc/AL_Newspaper.dds",
                "Textures/thefrontier/interface/hud/ui_veh_hp00.dds",
                "uio/public/ui.txt",
            ]
        );
    }

    #[test]
    fn script_only_sounds_and_textures_ship_at_the_fnv_paths_the_natives_read() {
        let dir = tempfile::tempdir().unwrap();
        for file in [
            "Sound/fx/thefrontier/reload.wav",
            "sound/fx/thefrontier/unused.wav",
            "Textures/thefrontier/sky/masser_full.dds",
            "textures/thefrontier/sky/other.dds",
            "meshes/x.nif",
            "Textures/interface/loading/L15_a.dds",
        ] {
            let path = dir.path().join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, b"x").unwrap();
        }
        let scripts = [
            "PlaySound3D \"fx\\thefrontier\\Reload.wav\"\r\nSetSkyTexture \"textures\\thefrontier\\sky\\masser_full.dds\" ; \"missing.dds\"\r\nSetLoadScreenTexture \"interface\\loading\\L15_a.dds\"\r\nPlaceModel \"x.nif\"".to_string(),
        ];
        let out = tempfile::tempdir().unwrap();
        assert_eq!(copy_script_assets(&[dir.path().to_path_buf()], &scripts, out.path()).unwrap(), 4);
        assert!(out.path().join("Sound/fnv/fx/thefrontier/reload.wav").is_file());
        assert!(out.path().join("Textures/fnv/thefrontier/sky/masser_full.dds").is_file());
        assert!(out.path().join("Textures/fnv/interface/loading/L15_a.dds").is_file());
        assert!(out.path().join("Meshes/fnv/x.nif").is_file());
        assert!(!out.path().join("Sound/fnv/fx/thefrontier/unused.wav").exists());

        let converted = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(converted.path().join("data/Meshes/fnv")).unwrap();
        std::fs::write(converted.path().join("data/Meshes/fnv/x.nif"), b"converted").unwrap();
        assert_eq!(copy_script_assets(&[dir.path().to_path_buf()], &scripts, converted.path()).unwrap(), 3);
        assert!(!converted.path().join("Meshes/fnv/x.nif").exists(), "the converted mesh ships once, from data/");
    }

    #[test]
    fn script_only_meshes_become_worn_and_weapon_nif_rows() {
        let scripts = vec!["SetBipedModelPathAlt Armor 0 \"armor\\NCR\\TNW.NIF\"\nSetWeaponModel Gun 1 \"weapons\\g.nif\"".to_owned()];
        let rows = script_mesh_rows(&scripts);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0], serde_json::json!({"asset_type": "nif", "source_path": "armor/NCR/TNW.NIF", "source_record_signature": "ARMA", "source_subrecord_sig": "MOD2"}));
        assert_eq!(rows[1]["source_record_signature"], "WEAP");
    }
}

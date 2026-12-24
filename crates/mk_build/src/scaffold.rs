//! New-mod scaffolding and migration, shared by `modkit mod create` / `mod import` and the Mod Builder's Create
//! and Migrate tabs. Progress goes to `emit(line, is_warning)`, the same sink `gitea_init` uses.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use esp_authoring_core::export::{ExportOptions, TextFormat, export_plugin_to_dir};
use esp_authoring_core::plugin_runtime::{
    plugin_handle_add_master_no_py, plugin_handle_close_native, plugin_handle_new_no_py, plugin_handle_save_no_py,
    plugin_handle_set_header_field_native,
};
use serde_json::json;

pub use crate::git_ops::GitError as ScaffoldError;
use crate::git_ops::{GitEmit, GiteaSettings, gitea_init};

pub type Result<T> = std::result::Result<T, ScaffoldError>;

fn failed(message: impl Into<String>) -> ScaffoldError {
    ScaffoldError::Failed(message.into())
}

const ASSET_DIRS: [&str; 5] = ["Materials", "Meshes", "Scripts", "Sound", "Textures"];
const DATA_DIR_NAMES: [&str; 9] = ["data", "meshes", "textures", "sound", "materials", "interface", "strings", "vis", "scripts"];

pub struct CreateArgs<'a> {
    pub name: &'a str,
    /// `esl`, `esp` or `esm`.
    pub plugin_type: &'a str,
    pub game: &'a str,
    pub mod_prefix: &'a str,
    pub init_git: bool,
    pub gitea: GiteaSettings,
    pub project_root: &'a Path,
}

/// `mods/<name>/` with `yaml/` (a new plugin exported), `.game`, `data/<asset dirs>` and
/// `Scripts/Source/User`, then optionally a Gitea repo. Git failures are reported, not raised.
pub fn create_mod(args: &CreateArgs, emit: &mut GitEmit) -> Result<PathBuf> {
    let (name, game, prefix) = (args.name, args.game, args.mod_prefix);
    if !prefix.is_empty() && !name.starts_with(&format!("{prefix}_")) {
        return Err(failed(format!("Mod name must start with {prefix}_ (got: {name})")));
    }
    let mod_dir = args.project_root.join("mods").join(name);
    if source_vfs::is_dir(&mod_dir) {
        return Err(failed(format!("{} already exists", mod_dir.display())));
    }
    let profile = mk_core::game_profiles::get_profile(game).ok_or_else(|| failed(format!("Unknown game: {game}")))?;

    let yaml_dir = mod_dir.join("yaml");
    std::fs::create_dir_all(&yaml_dir).map_err(ScaffoldError::Io)?;
    write_plugin_yaml(name, args.plugin_type, game, profile.master_esm, prefix, &yaml_dir)?;
    std::fs::write(mod_dir.join(".game"), game).map_err(ScaffoldError::Io)?;
    for dir in ASSET_DIRS {
        std::fs::create_dir_all(mod_dir.join("data").join(dir)).map_err(ScaffoldError::Io)?;
    }
    std::fs::create_dir_all(mod_dir.join("Scripts").join("Source").join("User")).map_err(ScaffoldError::Io)?;

    emit(&format!("=== Mod structure created ({game}) ==="), false);
    emit(&format!("{}/", mod_dir.display()), false);
    if args.init_git {
        if args.gitea.url.is_empty() || args.gitea.user.is_empty() {
            emit("NOTE: Skipping Gitea repo creation \u{2014} GITEA_URL or GITEA_USER not set.", false);
        } else if let Err(error) = gitea_init(&mod_dir, name, game, &args.gitea, emit) {
            emit(&format!("WARNING: Git/Gitea setup failed \u{2014} {error}"), false);
        }
    }
    Ok(mod_dir)
}

/// A new plugin with the game's master, the ESL/ESM header flag and the author prefix, exported as the authoring
/// YAML directory.
fn write_plugin_yaml(name: &str, plugin_type: &str, game: &str, master: Option<&str>, prefix: &str, yaml_dir: &Path) -> Result<()> {
    let plugin_name = format!("{name}.{plugin_type}");
    let flags: u64 = match plugin_type {
        "esl" => 0x200,
        "esm" => 0x1,
        _ => 0,
    };
    let handle = plugin_handle_new_no_py(&plugin_name, Some(game));
    // The exported plugin name comes from the saved file name, so the file keeps its real name.
    let tmp_dir = std::env::temp_dir().join(format!("modkit-create-{}", std::process::id()));
    let tmp = tmp_dir.join(&plugin_name);
    std::fs::create_dir_all(&tmp_dir).map_err(ScaffoldError::Io)?;
    let built = (|| -> std::result::Result<(), String> {
        if let Some(master) = master {
            plugin_handle_add_master_no_py(handle, master, None)?;
        }
        if flags != 0 {
            plugin_handle_set_header_field_native(handle, "flags", &json!(flags)).map_err(|e| e.to_string())?;
        }
        if !prefix.is_empty() {
            plugin_handle_set_header_field_native(handle, "author", &json!(prefix)).map_err(|e| e.to_string())?;
        }
        plugin_handle_save_no_py(handle, &tmp.to_string_lossy())
    })();
    plugin_handle_close_native(handle);
    if let Err(message) = built {
        let _ = std::fs::remove_dir_all(&tmp_dir);
        return Err(failed(message));
    }
    let exported = export_plugin_to_dir(
        &tmp,
        yaml_dir,
        &ExportOptions { game: Some(game.to_string()), format: TextFormat::Yaml, jobs: None, skip_signatures: Vec::new() },
    );
    let _ = std::fs::remove_dir_all(&tmp_dir);
    exported.map_err(|e| failed(e.to_string()))
}

pub struct MigrateArgs<'a> {
    pub source_dir: &'a str,
    pub name: Option<&'a str>,
    pub game: &'a str,
    pub mod_prefix: &'a str,
    pub init_git: bool,
    pub gitea: GiteaSettings,
    pub project_root: &'a Path,
}

/// Components re-joined, so separators and `.` segments are normalized.
fn pypath(path: &Path) -> PathBuf {
    path.components().collect()
}

fn lower_name(path: &Path) -> String {
    path.file_name().unwrap_or_default().to_string_lossy().to_lowercase()
}

fn has_extension(path: &Path, ext: &str) -> bool {
    path.extension().is_some_and(|e| e.to_string_lossy().eq_ignore_ascii_case(ext))
}

/// Directory entries in the order NTFS lists them (case-insensitive by name).
fn entries(dir: &Path) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| pypath(&e.path())).collect();
    found.sort_by_key(|p| lower_name(p));
    found
}

fn files_recursive(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for path in entries(dir) {
        if source_vfs::is_dir(&path) {
            out.extend(files_recursive(&path));
        } else if source_vfs::is_file(&path) {
            out.push(path);
        }
    }
    out
}

fn same_path(a: &Path, b: &Path) -> bool {
    lower_path(a) == lower_path(b)
}

fn lower_path(path: &Path) -> Vec<String> {
    path.components().map(|c| c.as_os_str().to_string_lossy().to_lowercase()).collect()
}

/// The main plugin, the patch plugins and the folder holding the assets.
fn find_plugins(source_dir: &Path, mod_name: &str) -> (Option<PathBuf>, Vec<PathBuf>, PathBuf) {
    let mut all: Vec<PathBuf> = Vec::new();
    let mut asset_root = source_dir.to_path_buf();
    for ext in ["esp", "esl", "esm"] {
        all.extend(entries(source_dir).into_iter().filter(|p| has_extension(p, ext)));
    }
    let data_sub = source_dir.join("Data");
    if source_vfs::is_dir(&data_sub) {
        for ext in ["esp", "esl", "esm"] {
            for plugin in entries(&data_sub).into_iter().filter(|p| has_extension(p, ext)) {
                all.push(plugin);
                asset_root = data_sub.clone();
            }
        }
    }
    if all.is_empty() {
        return (None, Vec::new(), source_dir.to_path_buf());
    }
    let mut seen: BTreeSet<PathBuf> = BTreeSet::new();
    all.retain(|p| seen.insert(p.canonicalize().unwrap_or_else(|_| p.clone())));

    let stem = |p: &Path| p.file_stem().unwrap_or_default().to_string_lossy().into_owned();
    let base_name = match mod_name.split_once('_') {
        Some((_, after)) if !after.is_empty() => after,
        _ => mod_name,
    };
    let main = all
        .iter()
        .find(|p| stem(p) == mod_name)
        .or_else(|| all.iter().find(|p| stem(p) == base_name))
        .or_else(|| all.iter().min_by_key(|p| stem(p).chars().count()))
        .cloned()
        .expect("at least one plugin");
    let patches = all.into_iter().filter(|p| *p != main).collect();
    (Some(main), patches, asset_root)
}

fn find_yaml_dir(source_dir: &Path) -> Option<PathBuf> {
    [source_dir.join("yaml"), source_dir.to_path_buf()]
        .into_iter()
        .find(|dir| source_vfs::is_dir(&dir) && (source_vfs::is_file(&dir.join("plugin.yaml")) || source_vfs::is_file(&dir.join("plugin.json"))))
}

pub fn serialize_plugin(plugin: &Path, yaml_dir: &Path, game: &str, emit: &mut dyn FnMut(&str)) -> std::result::Result<(), String> {
    if !source_vfs::is_file(&plugin) {
        return Err(format!("Plugin not found: {}", plugin.display()));
    }
    mk_core::game_profiles::get_profile(game).ok_or_else(|| format!("'{game}'"))?;
    std::fs::create_dir_all(yaml_dir).map_err(|e| e.to_string())?;
    emit(&format!("Serializing {} to YAML ({game})...", plugin.file_name().unwrap_or_default().to_string_lossy()));
    export_plugin_to_dir(
        plugin,
        yaml_dir,
        &ExportOptions { game: Some(game.to_string()), format: TextFormat::Yaml, jobs: None, skip_signatures: Vec::new() },
    )
    .map_err(|e| e.to_string())
}

type CopyPair = (PathBuf, PathBuf);

/// Every file under `src` paired with its place under `dst`; parent directories are created up front.
fn collect_copy_pairs(src: &Path, dst: &Path) -> Vec<CopyPair> {
    files_recursive(src)
        .into_iter()
        .map(|file| {
            let target = dst.join(file.strip_prefix(src).unwrap_or(&file));
            if let Some(parent) = target.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            (file, target)
        })
        .collect()
}

/// `Scripts/Source` and `.psc` files stay out of `data/Scripts`.
fn collect_deployable_pairs(src: &Path, dst: &Path) -> Vec<CopyPair> {
    let is_scripts = lower_name(src) == "scripts";
    let mut pairs = Vec::new();
    for file in files_recursive(src) {
        let rel = file.strip_prefix(src).unwrap_or(&file).to_path_buf();
        if is_scripts && (lower_path(&rel).iter().any(|part| part == "source") || has_extension(&file, "psc")) {
            continue;
        }
        let target = dst.join(&rel);
        if let Some(parent) = target.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        pairs.push((file, target));
    }
    pairs
}

fn copy_workers() -> usize {
    std::thread::available_parallelism().map_or(4, |n| n.get()).min(8)
}

/// Copies keep the source's modified time. A failed copy is skipped but still counted, and progress is announced
/// every tenth of the files.
fn copy_pairs(pairs: &[CopyPair], label: &str, emit: &mut GitEmit) -> usize {
    let total = pairs.len();
    let report_every = (total / 10).max(1);
    for (index, (from, to)) in pairs.iter().enumerate() {
        if source_vfs::copy(from, to).is_ok()
            && let Ok(modified) = from.metadata().and_then(|m| m.modified())
            && let Ok(file) = std::fs::OpenOptions::new().write(true).open(to)
        {
            let _ = file.set_modified(modified);
        }
        let done = index + 1;
        if !label.is_empty() && done % report_every == 0 {
            emit(&format!("      {label}: {done}/{total} files..."), false);
        }
    }
    total
}

fn set_count(labels: &mut Vec<(String, usize)>, name: String, count: usize) {
    match labels.iter_mut().find(|(existing, _)| *existing == name) {
        Some(slot) => slot.1 = count,
        None => labels.push((name, count)),
    }
}

/// Moves an existing mod folder into `mods/<name>/`: plugins serialized to `yaml/` (patches to
/// `patches/<stem>/yaml/`), assets into `data/`, Papyrus sources into `Scripts/Source/User`.
pub fn migrate_mod(args: &MigrateArgs, emit: &mut GitEmit) -> Result<PathBuf> {
    let source_dir = pypath(Path::new(args.source_dir));
    if !source_vfs::is_dir(&source_dir) {
        return Err(failed(format!("Source directory not found: {}", source_dir.display())));
    }
    let mod_name = args
        .name
        .filter(|n| !n.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| source_dir.file_name().unwrap_or_default().to_string_lossy().into_owned());
    let prefix = args.mod_prefix;
    if !prefix.is_empty() && !mod_name.starts_with(&format!("{prefix}_")) {
        return Err(failed(format!("Mod name must start with {prefix}_ (got: {mod_name}). Pass an explicit name.")));
    }
    let mod_dir = args.project_root.join("mods").join(&mod_name);
    if source_vfs::is_dir(&mod_dir) {
        return Err(failed(format!("{} already exists. Remove it first to re-migrate.", mod_dir.display())));
    }
    let game = args.game;
    mk_core::game_profiles::get_profile(game).ok_or_else(|| failed(format!("'{game}'")))?;

    let mut say = |line: &str| emit(line, false);
    say(&format!("=== Migrating: {mod_name} ==="));
    say(&format!("  Source: {}", source_dir.display()));
    say(&format!("  Target: {}", mod_dir.display()));

    let (esp_path, patch_esps, asset_root) = find_plugins(&source_dir, &mod_name);
    let yaml_src = find_yaml_dir(&source_dir);
    if (esp_path.is_some() || yaml_src.is_some()) && !esp_authoring_core::supported_games().contains(&game) {
        return Err(failed(format!("Game '{game}' is not supported by the native ESP pipeline")));
    }

    let has_patches = !patch_esps.is_empty();
    let do_git = args.init_git && !args.gitea.url.is_empty() && !args.gitea.user.is_empty();
    let total_steps = if has_patches { 5 } else { 4 } + usize::from(do_git);

    match (&esp_path, &yaml_src) {
        (Some(esp), _) => {
            say(&format!("[1/{total_steps}] Found plugin: {}", esp.display()));
            if has_patches {
                say(&format!("      Found {} patch plugin(s):", patch_esps.len()));
                for patch in &patch_esps {
                    say(&format!("        - {}", patch.file_name().unwrap_or_default().to_string_lossy()));
                }
            }
        }
        (None, Some(yaml)) => say(&format!("[1/{total_steps}] No plugin found \u{2014} YAML-only mod: {}", yaml.display())),
        (None, None) => say(&format!("[1/{total_steps}] No plugin or YAML found \u{2014} asset-only mod")),
    }

    say(&format!("[2/{total_steps}] Creating mod structure..."));
    let io = |e: std::io::Error| failed(e.to_string());
    std::fs::create_dir_all(&mod_dir).map_err(io)?;
    std::fs::create_dir(mod_dir.join("yaml")).map_err(io)?;
    std::fs::write(mod_dir.join(".game"), game).map_err(io)?;
    std::fs::create_dir(mod_dir.join("data")).map_err(io)?;
    std::fs::create_dir_all(mod_dir.join("Scripts").join("Source").join("User")).map_err(io)?;

    if let Some(esp) = &esp_path {
        say(&format!("[3/{total_steps}] Serializing .esp \u{2192} YAML..."));
        serialize_plugin(esp, &mod_dir.join("yaml"), game, &mut say).map_err(failed)?;
        say(&format!("      Serialized to: {}", mod_dir.join("yaml").display()));
    } else if let Some(yaml) = &yaml_src {
        say(&format!("[3/{total_steps}] Copying existing YAML..."));
        copy_pairs(&collect_copy_pairs(yaml, &mod_dir.join("yaml")), "", emit);
        emit(&format!("      Copied from: {}", yaml.display()), false);
    } else {
        say(&format!("[3/{total_steps}] Skipping YAML \u{2014} asset-only mod"));
    }
    let mut say = |line: &str| emit(line, false);

    if has_patches && esp_path.is_some() {
        say(&format!("[4/{total_steps}] Serializing {} patch plugin(s)...", patch_esps.len()));
        let patches_dir = mod_dir.join("patches");
        std::fs::create_dir_all(&patches_dir).map_err(io)?;
        for patch in &patch_esps {
            let stem = patch.file_stem().unwrap_or_default().to_string_lossy().into_owned();
            let name = patch.file_name().unwrap_or_default().to_string_lossy().into_owned();
            let patch_parent = patches_dir.join(&stem);
            std::fs::create_dir_all(&patch_parent).map_err(io)?;
            say(&format!("      Serializing patch: {name} \u{2192} patches/{stem}/yaml/"));
            match serialize_plugin(patch, &patch_parent.join("yaml"), game, &mut say) {
                Ok(()) => say(&format!("      Done: patches/{stem}/yaml/")),
                Err(error) => say(&format!("      WARNING: Failed to serialize {name}: {error}")),
            }
        }
    }

    let asset_step = if has_patches { 5 } else { 4 };
    say(&format!("[{asset_step}/{total_steps}] Copying assets (parallel, {} threads)...", copy_workers()));
    let mut labels: Vec<(String, usize)> = Vec::new();
    let mut pairs: Vec<CopyPair> = Vec::new();
    let mut asset_roots = vec![asset_root.clone()];
    if same_path(&asset_root, &source_dir) && source_vfs::is_dir(&source_dir.join("Data")) {
        asset_roots.push(source_dir.join("Data"));
    }
    for root in &asset_roots {
        for item in entries(root) {
            let name = item.file_name().unwrap_or_default().to_string_lossy().into_owned();
            let lower = name.to_lowercase();
            if !source_vfs::is_dir(&item) || asset_roots.iter().any(|r| same_path(r, &item)) {
                continue;
            }
            if lower == "data" || !DATA_DIR_NAMES.contains(&lower.as_str()) {
                continue;
            }
            let dest = mod_dir.join("data").join(&name);
            if source_vfs::exists(&dest) {
                std::fs::remove_dir_all(&dest).map_err(io)?;
            }
            std::fs::create_dir_all(&dest).map_err(io)?;
            let found = collect_deployable_pairs(&item, &dest);
            if !found.is_empty() {
                set_count(&mut labels, name, found.len());
                pairs.extend(found);
            }
        }
    }
    for dir in entries(&source_dir) {
        let name = dir.file_name().unwrap_or_default().to_string_lossy().into_owned();
        if !source_vfs::is_dir(&dir) || DATA_DIR_NAMES.contains(&name.to_lowercase().as_str()) {
            continue;
        }
        let dest = mod_dir.join(&name);
        if !source_vfs::exists(&dest) {
            let found = collect_copy_pairs(&dir, &dest);
            if !found.is_empty() {
                set_count(&mut labels, format!("{name} (extra)"), found.len());
                pairs.extend(found);
            }
        }
    }

    let mut psc_roots: Vec<&Path> = vec![&source_dir];
    if !same_path(&asset_root, &source_dir) {
        psc_roots.push(&asset_root);
    }
    let mut psc_copied = 0;
    for root in psc_roots {
        let user_src = root.join("Scripts").join("Source").join("User");
        let psc_src = if source_vfs::is_dir(&user_src) { user_src } else { root.join("Scripts").join("Source") };
        if !source_vfs::is_dir(&psc_src) {
            continue;
        }
        let psc_files: Vec<PathBuf> = files_recursive(&psc_src).into_iter().filter(|p| has_extension(p, "psc")).collect();
        let dest = mod_dir.join("Scripts").join("Source").join("User");
        for psc in &psc_files {
            let target = dest.join(psc.strip_prefix(&psc_src).unwrap_or(psc));
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent).map_err(io)?;
            }
            pairs.push((psc.clone(), target));
        }
        psc_copied += psc_files.len();
    }

    if pairs.is_empty() {
        say("      (no assets found \u{2014} yaml-only mod)");
    } else {
        say(&format!("      {} file(s) across {} director(ies)...", pairs.len(), labels.len()));
        for (name, count) in &labels {
            say(&format!("        {name}: {count} file(s)"));
        }
        if psc_copied > 0 {
            say(&format!("        Papyrus sources (.psc): {psc_copied} file(s)"));
        }
        let copied = copy_pairs(&pairs, "copying", emit);
        emit(&format!("      Done \u{2014} copied {copied} file(s)"), false);
    }

    if do_git {
        emit(&format!("[{total_steps}/{total_steps}] Initializing git repo and pushing to Gitea..."), false);
        if let Err(error) = gitea_init(&mod_dir, &mod_name, game, &args.gitea, emit) {
            emit(&format!("WARNING: Git/Gitea setup failed \u{2014} {error}"), false);
        }
    } else if args.init_git {
        emit("NOTE: Skipping Gitea repo creation \u{2014} GITEA_URL or GITEA_USER not set.", false);
    }

    emit("=== Migration complete ===", false);
    Ok(mod_dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn no_gitea() -> GiteaSettings {
        GiteaSettings { url: String::new(), user: String::new(), org: String::new(), token: String::new() }
    }

    #[test]
    fn create_mod_scaffolds_in_a_temp_root() {
        let root = tempfile::tempdir().unwrap();
        let mut lines = Vec::new();
        let args = CreateArgs {
            name: "B21_Test",
            plugin_type: "esl",
            game: "fo4",
            mod_prefix: "B21",
            init_git: true,
            gitea: no_gitea(),
            project_root: root.path(),
        };
        let dir = create_mod(&args, &mut |line: &str, _| lines.push(line.to_string())).unwrap();
        assert_eq!(dir, root.path().join("mods/B21_Test"));
        assert_eq!(source_vfs::read_to_string(dir.join(".game")).unwrap(), "fo4");
        assert!(dir.join("yaml/plugin.yaml").is_file());
        for sub in ["data/Meshes", "data/Textures", "Scripts/Source/User"] {
            assert!(dir.join(sub).is_dir(), "{sub}");
        }
        assert!(source_vfs::read_to_string(dir.join("yaml/plugin.yaml")).unwrap().contains("B21_Test.esl"));
        assert!(lines.iter().any(|l| l.starts_with("NOTE: Skipping Gitea")));
        assert!(create_mod(&args, &mut |_, _| {}).unwrap_err().to_string().ends_with("already exists"));
        let bad = CreateArgs { name: "X_Test", ..args };
        assert!(create_mod(&bad, &mut |_, _| {}).unwrap_err().to_string().starts_with("Mod name must start with B21_"));
    }

    #[test]
    fn migrate_mod_copies_assets_and_scripts() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("src").join("B21_Old");
        std::fs::create_dir_all(src.join("Meshes/x")).unwrap();
        std::fs::write(src.join("Meshes/x/a.nif"), "nif").unwrap();
        std::fs::create_dir_all(src.join("Scripts/Source/User")).unwrap();
        std::fs::write(src.join("Scripts/Source/User/A.psc"), "psc").unwrap();
        std::fs::write(src.join("Scripts/A.pex"), "pex").unwrap();
        let root = tmp.path().join("root");
        let args = MigrateArgs {
            source_dir: &src.to_string_lossy(),
            name: None,
            game: "fo4",
            mod_prefix: "B21",
            init_git: false,
            gitea: no_gitea(),
            project_root: &root,
        };
        let mut lines = Vec::new();
        let dir = migrate_mod(&args, &mut |line: &str, _| lines.push(line.to_string())).unwrap();
        assert_eq!(dir, root.join("mods/B21_Old"));
        assert_eq!(source_vfs::read_to_string(dir.join("data/Meshes/x/a.nif")).unwrap(), "nif");
        assert_eq!(source_vfs::read_to_string(dir.join("data/Scripts/A.pex")).unwrap(), "pex");
        assert!(!dir.join("data/Scripts/Source").exists());
        assert_eq!(source_vfs::read_to_string(dir.join("Scripts/Source/User/A.psc")).unwrap(), "psc");
        assert_eq!(lines.last().unwrap(), "=== Migration complete ===");
        assert!(migrate_mod(&args, &mut |_, _| {}).unwrap_err().to_string().contains("already exists"));
    }
}

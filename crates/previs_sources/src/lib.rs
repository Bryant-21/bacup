//! Previs load-order sources (plugin, MO2 profile, ModBox21 profile), shared by `modkit previs` and the previs app.

use mod_manager::library_runtime::Library;
use mod_manager::op::Op;
use mod_manager::plugin_inventory::{Scope, inventory};
use previs_native::asset_index::DataSource;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

/// Full previsbine bases rebuilt over the game, its DLC and a fix patch.
const PREVIS_BASE_PLUGINS: [&str; 1] = ["PPF.esm"];

/// Previsbines never live in these archive kinds.
const IGNORED_ARCHIVE_KINDS: [&str; 8] =
    ["textures", "voices", "sounds", "animations", "interface", "shaders", "nvflex", "startup"];

#[derive(Debug)]
pub enum SourceError {
    Failed(String),
    Io(std::io::Error),
    /// A user-supplied option value that matched nothing; `hint` names the option.
    BadParameter { hint: &'static str, message: String },
}

impl SourceError {
    fn failed(message: impl Into<String>) -> Self {
        Self::Failed(message.into())
    }
}

impl std::fmt::Display for SourceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Failed(message) | Self::BadParameter { message, .. } => f.write_str(message),
            Self::Io(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for SourceError {}

pub struct LoadOrder {
    pub label: String,
    pub plugins: Vec<PathBuf>,
    /// `("archive" | "loose", path)`, lowest priority first.
    pub data_sources: Vec<(&'static str, PathBuf)>,
    pub base_plugins: Vec<String>,
}

impl LoadOrder {
    pub fn data_sources(&self) -> Vec<DataSource> {
        self.data_sources
            .iter()
            .map(|(kind, path)| match *kind {
                "archive" => DataSource::Archive { path: path.clone() },
                _ => DataSource::Loose { path: path.clone() },
            })
            .collect()
    }

    pub fn request(&self, options: Value) -> Value {
        let data_sources: Vec<Value> =
            self.data_sources.iter().map(|(kind, path)| json!({"kind": kind, "path": path_text(path)})).collect();
        json!({
            "plugins": self.plugins.iter().map(|p| path_text(p)).collect::<Vec<_>>(),
            "data_sources": data_sources,
            "base_plugins": self.base_plugins,
            "options": options,
        })
    }
}

fn path_text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

fn failed(error: impl std::fmt::Display) -> SourceError {
    SourceError::failed(error.to_string())
}

fn lower(name: &str) -> String {
    name.to_lowercase()
}

/// The game's own masters, then the Creation Club list when installed.
pub fn official_plugins(game_root: &Path) -> Vec<String> {
    let mut names: Vec<String> = mk_core::game_profiles::get_profile("fo4")
        .map(|profile| profile.voice_official_masters.iter().map(|n| n.to_string()).collect())
        .unwrap_or_default();
    let ccc = game_root.join("Fallout4.ccc");
    if let Ok(text) = source_vfs::read(&ccc) {
        let text = String::from_utf8_lossy(&text);
        names.extend(text.lines().map(str::trim).filter(|l| !l.is_empty()).map(String::from));
    }
    names
}

/// The highest-priority root holding the file (roots are lowest priority first).
fn find(roots: &[PathBuf], name: &str) -> Option<PathBuf> {
    roots.iter().rev().map(|root| root.join(name)).find(|candidate| source_vfs::is_file(&candidate))
}

/// The highest-priority `<stem> - *.ba2` of each kind, sorted by file name.
fn archives_named(roots: &[PathBuf], stem: &str) -> Vec<PathBuf> {
    archives_named_except(roots, stem, &IGNORED_ARCHIVE_KINDS)
}

/// The highest-priority `<stem> - *.ba2` of each kind whose kind starts with none of `ignored`, sorted by file name.
fn archives_named_except(roots: &[PathBuf], stem: &str, ignored: &[&str]) -> Vec<PathBuf> {
    let mut winners: BTreeMap<String, PathBuf> = BTreeMap::new();
    for root in roots.iter().filter(|r| source_vfs::is_dir(&r)) {
        let Ok(entries) = std::fs::read_dir(root) else { continue };
        for entry in entries.flatten() {
            let path = entry.path();
            let is_ba2 = path.extension().is_some_and(|e| e.eq_ignore_ascii_case("ba2"));
            if !is_ba2 {
                continue;
            }
            let name = lower(&path.file_stem().unwrap_or_default().to_string_lossy());
            let Some((archive_stem, kind)) = name.rsplit_once(" - ") else { continue };
            if archive_stem == stem && !ignored.iter().any(|k| kind.starts_with(k)) {
                winners.insert(lower(&entry.file_name().to_string_lossy()), path);
            }
        }
    }
    winners.into_values().collect()
}

/// Non-empty lines that do not start with `#`, stripped, from a UTF-8 (BOM-tolerant) file.
fn config_lines(path: &Path) -> Vec<String> {
    let Ok(text) = source_vfs::read(path) else { return vec![] };
    let text = String::from_utf8_lossy(&text);
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
    text.lines()
        .filter(|raw| !raw.trim().is_empty() && !raw.starts_with('#'))
        .map(|raw| raw.trim().to_string())
        .collect()
}

pub fn from_plugin_list(game_root: &Path, active: &[String], roots: &[PathBuf], label: String) -> Result<LoadOrder, SourceError> {
    let official = official_plugins(game_root);
    let mut seen = HashSet::new();
    let mut names: Vec<String> = vec![];
    for name in official.iter().filter(|n| find(roots, n).is_some()).chain(active) {
        if seen.insert(lower(name)) {
            names.push(name.clone());
        }
    }
    let mut plugins = vec![];
    let mut missing = vec![];
    for name in &names {
        match find(roots, name) {
            Some(path) => plugins.push(path),
            None => missing.push(name.as_str()),
        }
    }
    if !missing.is_empty() {
        return Err(SourceError::failed(format!(
            "active plugins not found in any data folder: {}",
            missing.join(", ")
        )));
    }
    let mut data_sources = vec![];
    for plugin in &plugins {
        let stem = lower(&plugin.file_stem().unwrap_or_default().to_string_lossy());
        for archive in archives_named(roots, &stem) {
            data_sources.push(("archive", archive));
        }
    }
    for root in roots.iter().filter(|r| source_vfs::is_dir(&r)) {
        data_sources.push(("loose", root.clone()));
    }
    let mut base_names: HashSet<String> = official.iter().map(|o| lower(o)).collect();
    base_names.extend(PREVIS_BASE_PLUGINS.iter().map(|b| lower(b)));
    let base_plugins = names.iter().filter(|n| base_names.contains(&lower(n))).cloned().collect();
    Ok(LoadOrder { label, plugins, data_sources, base_plugins })
}

impl LoadOrder {
    pub fn loose_roots(&self) -> Vec<PathBuf> {
        self.data_sources.iter().filter(|(kind, _)| *kind == "loose").map(|(_, path)| path.clone()).collect()
    }

    /// Every plugin's `<stem> - *.ba2` in load order (later wins), except kinds starting with one of `ignored`.
    pub fn archives_except(&self, ignored: &[&str]) -> Vec<PathBuf> {
        let roots = self.loose_roots();
        self.plugins
            .iter()
            .flat_map(|plugin| archives_named_except(&roots, &lower(&plugin.file_stem().unwrap_or_default().to_string_lossy()), ignored))
            .collect()
    }
}

/// `plugins.txt` order, `modlist.txt` priority over the instance's `mods`, then `overwrite`.
pub fn from_mo2_profile(profile_dir: &Path, game_root: &Path) -> Result<LoadOrder, SourceError> {
    let instance = profile_dir.parent().and_then(Path::parent).unwrap_or(Path::new("."));
    let enabled: Vec<String> = config_lines(&profile_dir.join("modlist.txt"))
        .iter()
        .filter_map(|line| line.strip_prefix('+').map(String::from))
        .collect();
    let mods_dir = instance.join("mods");
    let mut roots = vec![game_root.join("Data")];
    roots.extend(enabled.iter().rev().map(|name| mods_dir.join(name)).filter(|p| source_vfs::is_dir(&p)));
    roots.push(instance.join("overwrite"));
    let active: Vec<String> = config_lines(&profile_dir.join("plugins.txt"))
        .iter()
        .filter_map(|line| line.strip_prefix('*').map(String::from))
        .collect();
    let label = format!("MO2 {} / {}", file_name(instance), file_name(profile_dir));
    from_plugin_list(game_root, &active, &roots, label)
}

/// A portable instance's `[General] gamePath`.
pub fn mo2_game_path(instance: &Path) -> Option<PathBuf> {
    let text = source_vfs::read_to_string(instance.join("ModOrganizer.ini")).ok()?;
    let mut in_general = false;
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') {
            in_general = line.eq_ignore_ascii_case("[General]");
            continue;
        }
        let Some((key, value)) = line.split_once('=') else { continue };
        if !in_general || !key.trim().eq_ignore_ascii_case("gamePath") {
            continue;
        }
        let mut raw = value.trim();
        if let Some(inner) = raw.strip_prefix("@ByteArray(").and_then(|r| r.strip_suffix(')')) {
            raw = inner;
        }
        let raw = raw.replace("\\\\", "\\");
        let raw = raw.trim();
        return (!raw.is_empty()).then(|| PathBuf::from(raw));
    }
    None
}

fn file_name(path: &Path) -> String {
    path.file_name().unwrap_or_default().to_string_lossy().into_owned()
}

/// The profile's plugin order and enabled mods by priority, over the instance's game folder, then the profile's
/// overwrite.
pub fn from_modbox_profile(library_root: &Path, wanted: &str) -> Result<LoadOrder, SourceError> {
    let (library, _) = Library::open(library_root, false).map_err(failed)?;
    let profiles = library.profiles().map_err(failed)?;
    let chosen = if wanted.is_empty() {
        None
    } else {
        let found = profiles.iter().find(|p| p.id == wanted || p.name == wanted);
        let Some(profile) = found else {
            let names: Vec<&str> = profiles.iter().map(|p| p.name.as_str()).collect();
            return Err(SourceError::BadParameter {
                hint: "'--modbox-profile'",
                message: format!("no profile '{wanted}' (have: {})", names.join(", ")),
            });
        };
        Some(profile.id.clone())
    };
    let profile_id = match (chosen, profiles.first()) {
        (Some(id), _) => id,
        (None, Some(first)) => first.id.clone(),
        (None, None) => return Err(SourceError::failed(format!("{} has no profiles", library_root.display()))),
    };
    let snapshot = library.profile_snapshot(&profile_id, false).map_err(failed)?;
    let game_root = PathBuf::from(snapshot.configuration["game"]["gamepath"].as_str().unwrap_or(""));
    if !source_vfs::is_dir(&game_root.join("Data")) {
        return Err(SourceError::failed(format!(
            "profile {} has no valid game folder: {}",
            snapshot.profile.name,
            game_root.display()
        )));
    }
    let mut roots = vec![game_root.join("Data")];
    roots.extend(
        snapshot
            .rows
            .iter()
            .filter(|row| row.enabled && row.kind != "separator" && !row.source.is_empty())
            .map(|row| PathBuf::from(&row.source)),
    );
    let key = mod_manager::keys::transaction_key(&profile_id).map_err(failed)?;
    roots.push(library_root.join("runtime").join("profiles").join(key).join("overwrite"));
    let catalog = inventory(&Scope::plain(&library), &profile_id, &Op::none()).map_err(failed)?;
    let mut plugins: Vec<_> = catalog.plugins.iter().filter(|p| p.enabled).collect();
    plugins.sort_by_key(|p| p.priority);
    let active: Vec<String> = plugins.iter().map(|p| p.name.clone()).collect();
    from_plugin_list(&game_root, &active, &roots, format!("ModBox21 / {}", snapshot.profile.name))
}

/// One plugin and its masters, found beside it or in the game's Data folder.
pub fn from_plugin(plugin: &Path, game_root: &Path, against: &[PathBuf]) -> Result<LoadOrder, SourceError> {
    let data = game_root.join("Data");
    let mut roots = vec![data];
    let parent_of = |p: &Path| p.parent().filter(|d| !d.as_os_str().is_empty()).unwrap_or(Path::new(".")).to_path_buf();
    for folder in against.iter().map(|p| parent_of(p)).chain([parent_of(plugin)]) {
        if roots.iter().all(|root| canonical(&folder) != canonical(root)) {
            roots.push(folder);
        }
    }
    let mut order: Vec<String> = vec![];
    for other in against {
        visit(&file_name(other), &[], &roots, &mut order)?;
    }
    visit(&file_name(plugin), &[], &roots, &mut order)?;
    let official: HashSet<String> = official_plugins(game_root).iter().map(|o| lower(o)).collect();
    let label = std::iter::once(file_name(plugin))
        .chain((!against.is_empty()).then(|| format!(" against {}", against.iter().map(|p| file_name(p)).collect::<Vec<_>>().join(", "))))
        .collect::<String>();
    let active: Vec<String> = order.iter().filter(|n| !official.contains(&lower(n))).cloned().collect();
    let mut spec = from_plugin_list(game_root, &active, &roots, label)?;
    let keep: HashSet<String> = order.iter().map(|n| lower(n)).collect();
    spec.plugins.retain(|p| keep.contains(&lower(&file_name(p))));
    spec.base_plugins.retain(|n| keep.contains(&lower(n)));
    let stems: HashSet<String> = spec.plugins.iter().map(|p| lower(&p.file_stem().unwrap_or_default().to_string_lossy())).collect();
    spec.data_sources.retain(|(kind, path)| *kind == "loose" || stems.contains(&archive_stem(path)));
    Ok(spec)
}

fn canonical(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
}

fn archive_stem(path: &Path) -> String {
    let stem = lower(&path.file_stem().unwrap_or_default().to_string_lossy());
    match stem.rsplit_once(" - ") {
        Some((head, _)) => head.to_string(),
        None => stem,
    }
}

/// Depth-first master walk: masters before the plugins that need them.
pub fn visit(name: &str, chain: &[String], roots: &[PathBuf], order: &mut Vec<String>) -> Result<(), SourceError> {
    let key = lower(name);
    if order.iter().any(|n| lower(n) == key) {
        return Ok(());
    }
    if chain.contains(&key) {
        let mut path = chain.to_vec();
        path.push(key);
        return Err(SourceError::failed(format!("master cycle: {}", path.join(" -> "))));
    }
    let path = find(roots, name).ok_or_else(|| SourceError::failed(format!("master not found: {name}")))?;
    let mut next = chain.to_vec();
    next.push(key);
    for master in read_masters(&path)? {
        visit(&master, &next, roots, order)?;
    }
    order.push(file_name(&path));
    Ok(())
}

pub fn read_masters(path: &Path) -> Result<Vec<String>, SourceError> {
    let data = source_vfs::read(path).map_err(SourceError::Io)?;
    if data.len() < 24 || &data[..4] != b"TES4" {
        return Err(SourceError::failed(format!("{} is not a plugin", path.display())));
    }
    let size = u32::from_le_bytes([data[4], data[5], data[6], data[7]]) as usize;
    let payload = &data[24..(24 + size).min(data.len())];
    let mut masters = vec![];
    let mut offset = 0;
    while offset + 6 <= payload.len() {
        let size = u16::from_le_bytes([payload[offset + 4], payload[offset + 5]]) as usize;
        if &payload[offset..offset + 4] == b"MAST" {
            let end = (offset + 6 + size).min(payload.len());
            masters.push(String::from_utf8_lossy(&payload[offset + 6..end]).trim_end_matches('\0').to_string());
        }
        offset += 6 + size;
    }
    Ok(masters)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModboxProfile {
    pub id: String,
    pub name: String,
}

/// The mod-manager library's profiles in library order (the previs app's profile combo).
pub fn modbox_profiles(library_root: &Path) -> Result<Vec<ModboxProfile>, SourceError> {
    let (library, _) = Library::open(library_root, false).map_err(failed)?;
    let profiles = library.profiles().map_err(failed)?;
    Ok(profiles.into_iter().map(|p| ModboxProfile { id: p.id, name: p.name }).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plugin(masters: &[&str]) -> Vec<u8> {
        let mut fields = b"HEDR".to_vec();
        fields.extend_from_slice(&12u16.to_le_bytes());
        fields.extend_from_slice(&[0; 12]);
        for master in masters {
            let data = format!("{master}\0");
            fields.extend_from_slice(b"MAST");
            fields.extend_from_slice(&(data.len() as u16).to_le_bytes());
            fields.extend_from_slice(data.as_bytes());
        }
        let mut out = b"TES4".to_vec();
        out.extend_from_slice(&(fields.len() as u32).to_le_bytes());
        out.extend_from_slice(&[0; 16]);
        out.extend(fields);
        out
    }

    #[test]
    fn from_plugin_puts_masters_before_dependents() {
        let dir = tempfile::tempdir().unwrap();
        let game = dir.path().join("game");
        std::fs::create_dir_all(game.join("Data")).unwrap();
        let mods = dir.path().join("mods");
        std::fs::create_dir_all(&mods).unwrap();
        std::fs::write(mods.join("Base.esp"), plugin(&[])).unwrap();
        std::fs::write(mods.join("Mid.esp"), plugin(&["Base.esp"])).unwrap();
        std::fs::write(mods.join("Top.esp"), plugin(&["Mid.esp", "Base.esp"])).unwrap();
        let order = from_plugin(&mods.join("Top.esp"), &game, &[]).unwrap();
        let names: Vec<String> = order.plugins.iter().map(|p| file_name(p)).collect();
        assert_eq!(names, ["Base.esp", "Mid.esp", "Top.esp"]);
        assert_eq!(order.label, "Top.esp");
    }

    #[test]
    fn an_mo2_profile_orders_plugins_and_mods_by_priority() {
        let dir = tempfile::tempdir().unwrap();
        let game = dir.path().join("game");
        let instance = dir.path().join("instance");
        let profile = instance.join("profiles").join("Default");
        for folder in [game.join("Data"), profile.clone(), instance.join("mods/Low"), instance.join("mods/High"), instance.join("mods/Off"), instance.join("overwrite")] {
            std::fs::create_dir_all(folder).unwrap();
        }
        std::fs::write(game.join("Data/Fallout4.esm"), plugin(&[])).unwrap();
        std::fs::write(game.join("Data/Fallout4 - Meshes.ba2"), b"").unwrap();
        std::fs::write(instance.join("mods/Low/Mod.esp"), plugin(&["Fallout4.esm"])).unwrap();
        std::fs::write(instance.join("mods/Low/Mod - Main.ba2"), b"").unwrap();
        std::fs::write(instance.join("mods/High/Mod - Main.ba2"), b"").unwrap();
        std::fs::write(instance.join("mods/High/Mod - Textures.ba2"), b"").unwrap();
        std::fs::write(instance.join("mods/Off/Mod - Voices_en.ba2"), b"").unwrap();
        std::fs::write(profile.join("modlist.txt"), "# header\n+High\n-Off\n+Low\n").unwrap();
        std::fs::write(profile.join("plugins.txt"), "# header\n*Mod.esp\nInactive.esp\n").unwrap();
        let order = from_mo2_profile(&profile, &game).unwrap();
        let names: Vec<String> = order.plugins.iter().map(|p| file_name(p)).collect();
        assert_eq!(names, ["Fallout4.esm", "Mod.esp"]);
        assert_eq!(order.loose_roots(), [game.join("Data"), instance.join("mods/Low"), instance.join("mods/High"), instance.join("overwrite")]);
        assert_eq!(
            order.archives_except(&["voices"]),
            [game.join("Data/Fallout4 - Meshes.ba2"), instance.join("mods/High/Mod - Main.ba2"), instance.join("mods/High/Mod - Textures.ba2")],
            "the higher-priority mod's archive wins, textures included"
        );
    }

    #[test]
    fn master_cycle_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("A.esp"), plugin(&["B.esp"])).unwrap();
        std::fs::write(dir.path().join("B.esp"), plugin(&["A.esp"])).unwrap();
        let err = visit("A.esp", &[], &[dir.path().to_path_buf()], &mut vec![]).unwrap_err();
        assert!(err.to_string().starts_with("master cycle"), "{err}");
    }
}

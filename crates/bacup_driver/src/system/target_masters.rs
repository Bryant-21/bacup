use std::collections::HashSet;
use std::path::{Path, PathBuf};

use mk_core::game_profiles::get_profile;

/// Where to look for target masters. `official_allowlist` is the target game's official plugin
/// list from the ESP schema corpus (empty when the game has none).
#[derive(Clone, Copy, Debug, Default)]
pub struct MasterSearch<'a> {
    pub target_master_paths: &'a [PathBuf],
    pub target_data_dir: Option<&'a Path>,
    pub target_extracted_dir: Option<&'a Path>,
    pub official_allowlist: &'a [String],
}

impl MasterSearch<'_> {
    fn root_dirs(&self) -> Vec<PathBuf> {
        [self.target_data_dir, self.target_extracted_dir]
            .into_iter()
            .flatten()
            .filter(|p| !p.as_os_str().is_empty() && source_vfs::is_dir(&p))
            .map(Path::to_path_buf)
            .collect()
    }

    fn search_dirs(&self) -> Vec<PathBuf> {
        let mut dirs: Vec<PathBuf> = self.target_master_paths.iter().filter(|p| source_vfs::is_dir(&p)).cloned().collect();
        dirs.extend(self.root_dirs());
        dirs
    }
}

fn dedup_key(path: &Path) -> String {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf()).to_string_lossy().to_lowercase()
}

struct Dedup(HashSet<String>);

impl Dedup {
    fn add(&mut self, out: &mut Vec<PathBuf>, path: PathBuf) {
        if self.0.insert(dedup_key(&path)) {
            out.push(path);
        }
    }
}

fn target_base_master_name(target_game: &str) -> &'static str {
    get_profile(target_game).and_then(|profile| profile.master_esm).unwrap_or("")
}

/// Explicit master files, then the target game's base ESM found in the search directories.
pub fn resolve_target_master_paths(target_game: &str, search: &MasterSearch) -> Vec<PathBuf> {
    let search_dirs = search.search_dirs();
    let mut paths = Vec::new();
    let mut seen = Dedup(HashSet::new());
    for path in search.target_master_paths.iter().filter(|p| source_vfs::is_file(&p)) {
        seen.add(&mut paths, path.clone());
    }
    let base_master = target_base_master_name(target_game);
    let base_found = (!base_master.is_empty()).then(|| find_named_file(base_master, &search_dirs)).flatten();
    if let Some(found) = base_found {
        seen.add(&mut paths, found);
    }
    paths
}

pub fn official_target_master_names(target_game: &str, official_allowlist: &[String]) -> Vec<String> {
    if target_game.eq_ignore_ascii_case("fo4") {
        return [
            "Fallout4.esm",
            "DLCRobot.esm",
            "DLCworkshop01.esm",
            "DLCCoast.esm",
            "DLCworkshop02.esm",
            "DLCworkshop03.esm",
            "DLCNukaWorld.esm",
        ]
        .map(String::from)
        .to_vec();
    }
    if !official_allowlist.is_empty() {
        return official_allowlist.to_vec();
    }
    let base = target_base_master_name(target_game);
    if base.is_empty() { Vec::new() } else { vec![base.to_string()] }
}

/// The official Fallout 4 DLC plugins and their `<DLC> - Main.ba2` archives absent from `fo4_data`, as file names.
/// Every pair targeting FO4 requires all six DLCs: a converted record pointing at a missing one would take a new FormID.
pub fn missing_fo4_dlc_files(fo4_data: &Path) -> Vec<String> {
    let installed: HashSet<String> = std::fs::read_dir(fo4_data)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().to_lowercase())
        .collect();
    official_target_master_names("fo4", &[])
        .into_iter()
        .skip(1)
        .flat_map(|plugin| {
            let archive = format!("{} - Main.ba2", plugin.trim_end_matches(".esm"));
            [plugin, archive]
        })
        .filter(|name| !installed.contains(&name.to_lowercase()))
        .collect()
}

/// Explicit files first, then by filename in the search directories; also returns the names that could not be found.
pub fn resolve_official_target_master_paths(target_game: &str, search: &MasterSearch) -> (Vec<PathBuf>, Vec<String>) {
    let explicit_files: Vec<&PathBuf> = search.target_master_paths.iter().filter(|p| source_vfs::is_file(&p)).collect();
    let search_dirs = search.search_dirs();
    let mut resolved = Vec::new();
    let mut missing = Vec::new();
    let mut seen = Dedup(HashSet::new());
    for name in official_target_master_names(target_game, search.official_allowlist) {
        let explicit = explicit_files
            .iter()
            .find(|p| p.file_name().is_some_and(|f| f.to_string_lossy().to_lowercase() == name.to_lowercase()));
        if let Some(explicit) = explicit {
            seen.add(&mut resolved, (*explicit).clone());
        } else if let Some(found) = find_named_file(&name, &search_dirs) {
            seen.add(&mut resolved, found);
        } else {
            missing.push(name);
        }
    }
    (resolved, missing)
}

/// The deduplicated official + explicit/fallback master set a native conversion run must load.
/// Passing only the request's explicit paths would give the run zero masters.
pub fn resolve_target_master_plugin_paths(target_game: &str, search: &MasterSearch) -> (Vec<PathBuf>, Vec<String>) {
    let (official, missing) = resolve_official_target_master_paths(target_game, search);
    if !missing.is_empty() {
        // Missing masters silently degrade master-resident fixup lookups (e.g. NPC face morph
        // stripping cannot read HumanRace), so a misconfigured Data dir must be visible.
        log::warn!(
            target: "conversion.target_masters",
            "target masters not found for {target_game}: {} (searched target_master_paths/target_data_dir/target_extracted_dir) - master-resident fixup lookups will be degraded",
            missing.join(", ")
        );
    }
    let mut paths = Vec::new();
    let mut seen = Dedup(HashSet::new());
    for path in official.into_iter().chain(resolve_target_master_paths(target_game, search)) {
        seen.add(&mut paths, path);
    }
    (paths, missing)
}

/// One required non-official master, or an error naming the search scope.
pub fn resolve_required_target_master_path(name: &str, search: &MasterSearch) -> Result<PathBuf, String> {
    for path in search.target_master_paths {
        if source_vfs::is_file(&path) && path.file_name().is_some_and(|f| f.to_string_lossy().to_lowercase() == name.to_lowercase()) {
            return Ok(path.clone());
        }
    }
    let nested: Vec<PathBuf> = search.target_master_paths.iter().filter(|p| source_vfs::is_dir(&p)).cloned().collect();
    let search_dirs = search.search_dirs();
    if let Some(found) = find_named_file(name, &search_dirs).or_else(|| find_named_file_in_child_dirs(name, &nested)) {
        return Ok(found);
    }
    let searched = if search_dirs.is_empty() {
        "no configured target directories".to_string()
    } else {
        search_dirs.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join(", ")
    };
    Err(format!("required target master {name} was not found (searched {searched})"))
}

/// XDI.esm: the file picked in Game install information, else the game's Data folder, else another mod folder
/// beside the deploy folder (a mod manager) or in the mods folder the player picked. The conversion, previs and the Convert check all use this one answer.
pub fn find_xdi(paths: &crate::regen::RegenPaths) -> Option<PathBuf> {
    let roots: Vec<PathBuf> = paths
        .xdi_esm
        .iter()
        .cloned()
        .chain(paths.deploy_data_dir.as_deref().and_then(Path::parent).map(Path::to_path_buf))
        .chain(paths.mods_dir.clone())
        .collect();
    let search = MasterSearch { target_master_paths: &roots, target_data_dir: Some(&paths.target_data_dir), ..Default::default() };
    resolve_required_target_master_path(XDI_ESM, &search).ok()
}

pub const XDI_ESM: &str = "XDI.esm";

/// Opens every resolved master through `open` (index-only in the caller; masters are read-only
/// here). Handles opened before a failure are dropped, which closes them.
pub fn open_target_master_handles<H, E>(
    target_game: &str,
    search: &MasterSearch,
    mut open: impl FnMut(&Path) -> Result<H, E>,
) -> Result<Vec<H>, E> {
    let (paths, _missing) = resolve_target_master_plugin_paths(target_game, search);
    let handles = paths.iter().map(|path| open(path)).collect::<Result<Vec<_>, E>>()?;
    if handles.is_empty() && !official_target_master_names(target_game, search.official_allowlist).is_empty() {
        log::warn!(
            target: "conversion.target_masters",
            "no target master handles opened for {target_game} - fixups that read master-resident records (RACE/LCTN/ECZN/...) will be skipped"
        );
    }
    Ok(handles)
}

fn find_named_file(name: &str, search_dirs: &[PathBuf]) -> Option<PathBuf> {
    let lowered = name.to_lowercase();
    for base_dir in search_dirs {
        for candidate_dir in master_search_dirs(base_dir) {
            let candidate = candidate_dir.join(name);
            if source_vfs::is_file(&candidate) {
                return Some(candidate);
            }
            let Ok(children) = std::fs::read_dir(&candidate_dir) else { continue };
            for child in children.flatten() {
                let path = child.path();
                if source_vfs::is_file(&path) && child.file_name().to_string_lossy().to_lowercase() == lowered {
                    return Some(path);
                }
            }
        }
    }
    None
}

fn find_named_file_in_child_dirs(name: &str, search_dirs: &[PathBuf]) -> Option<PathBuf> {
    for search_dir in search_dirs {
        let Ok(entries) = std::fs::read_dir(search_dir) else { continue };
        let mut child_dirs: Vec<PathBuf> = entries.flatten().map(|e| e.path()).filter(|p| source_vfs::is_dir(&p)).collect();
        child_dirs.sort_by_key(|p| p.file_name().map(|f| f.to_string_lossy().to_lowercase()));
        if let Some(found) = find_named_file(name, &child_dirs) {
            return Some(found);
        }
    }
    None
}

fn master_search_dirs(base_dir: &Path) -> Vec<PathBuf> {
    let mut dirs = vec![base_dir.to_path_buf()];
    let data_dir = base_dir.join("Data");
    if source_vfs::is_dir(&data_dir) {
        dirs.push(data_dir);
    }
    dirs
}

#[cfg(test)]
mod tests {
    use super::*;

    fn touch(path: &Path) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, b"").unwrap();
    }

    fn names(paths: &[PathBuf]) -> Vec<String> {
        paths.iter().map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).collect()
    }

    fn data_search(data: &Path) -> MasterSearch<'_> {
        MasterSearch { target_data_dir: Some(data), ..MasterSearch::default() }
    }

    #[test]
    fn every_official_dlc_plugin_and_main_archive_is_required() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(missing_fo4_dlc_files(&dir.path().join("absent")).len(), 12);
        for name in official_target_master_names("fo4", &[]) {
            touch(&dir.path().join(&name));
            touch(&dir.path().join(format!("{} - Main.ba2", name.trim_end_matches(".esm")).to_uppercase()));
        }
        assert!(missing_fo4_dlc_files(dir.path()).is_empty(), "file names match case-insensitively");
        std::fs::remove_file(dir.path().join("DLCCoast.esm")).unwrap();
        std::fs::remove_file(dir.path().join("DLCNUKAWORLD - MAIN.BA2")).unwrap();
        assert_eq!(missing_fo4_dlc_files(dir.path()), ["DLCCoast.esm", "DLCNukaWorld - Main.ba2"]);
    }

    #[test]
    fn base_master_found_under_game_root_data_dir() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().join("Fallout 4/Data/Fallout4.esm");
        touch(&base);
        assert_eq!(resolve_target_master_paths("fo4", &data_search(&dir.path().join("Fallout 4"))), vec![base]);
    }

    #[test]
    fn explicit_files_come_first() {
        let dir = tempfile::tempdir().unwrap();
        let explicit = dir.path().join("Explicit.esm");
        touch(&explicit);
        let base = dir.path().join("Data/Fallout4.esm");
        touch(&base);
        let explicit_paths = [explicit.clone(), dir.path().join("Missing.esm")];
        let search = MasterSearch { target_master_paths: &explicit_paths, target_data_dir: Some(&dir.path().join("Data")), ..Default::default() };
        assert_eq!(resolve_target_master_paths("fo4", &search), vec![explicit, base]);
    }

    #[test]
    fn plugin_paths_are_official_then_explicit() {
        let dir = tempfile::tempdir().unwrap();
        for name in ["Fallout4.esm", "DLCRobot.esm"] {
            touch(&dir.path().join("Data").join(name));
        }
        let explicit = dir.path().join("Explicit.esm");
        touch(&explicit);
        let explicit_paths = [explicit];
        let search = MasterSearch { target_master_paths: &explicit_paths, target_data_dir: Some(&dir.path().join("Data")), ..Default::default() };
        let (paths, missing) = resolve_target_master_plugin_paths("fo4", &search);
        assert_eq!(names(&paths), ["Fallout4.esm", "DLCRobot.esm", "Explicit.esm"]);
        assert!(!missing.contains(&"Fallout4.esm".to_string()));
    }

    #[test]
    fn xdi_is_the_picked_file_else_data_else_a_sibling_mod_folder() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("Fallout 4/Data");
        let mods = dir.path().join("manager/mods");
        let mut paths = crate::regen::RegenPaths::new(
            dir.path().into(), dir.path().into(), data.clone(), dir.path().into(), dir.path().into(), dir.path().into(), dir.path().into(),
        );
        paths.deploy_data_dir = Some(mods.join("SeventySix"));
        assert_eq!(find_xdi(&paths), None);
        touch(&mods.join("Extended Dialogue Interface/XDI.esm"));
        assert_eq!(find_xdi(&paths), Some(mods.join("Extended Dialogue Interface/XDI.esm")));
        std::fs::rename(&mods, dir.path().join("other mods")).unwrap();
        assert_eq!(find_xdi(&paths), None);
        paths.mods_dir = Some(dir.path().join("other mods"));
        assert_eq!(find_xdi(&paths), Some(dir.path().join("other mods/Extended Dialogue Interface/XDI.esm")));
        touch(&data.join("XDI.esm"));
        assert_eq!(find_xdi(&paths), Some(data.join("XDI.esm")));
        let picked = dir.path().join("Elsewhere/XDI.esm");
        touch(&picked);
        paths.xdi_esm = Some(picked.clone());
        assert_eq!(find_xdi(&paths), Some(picked));
    }

    #[test]
    fn required_master_found_in_data_or_renamed_mod_folder_or_fails() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("Fallout 4/Data");
        std::fs::create_dir_all(&data).unwrap();
        let err = resolve_required_target_master_path("XDI.esm", &data_search(&data)).unwrap_err();
        assert!(err.contains("required target master XDI.esm"));
        touch(&data.join("XDI.esm"));
        assert_eq!(resolve_required_target_master_path("XDI.esm", &data_search(&dir.path().join("Fallout 4"))).unwrap(), data.join("XDI.esm"));

        let mods = dir.path().join("MO/mods");
        touch(&mods.join("My Renamed Dialogue Mod/XDI.esm"));
        let mod_paths = [mods.clone()];
        let search = MasterSearch { target_master_paths: &mod_paths, ..Default::default() };
        assert_eq!(resolve_required_target_master_path("XDI.esm", &search).unwrap(), mods.join("My Renamed Dialogue Mod/XDI.esm"));
    }
}

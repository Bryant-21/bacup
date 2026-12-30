use std::fs;
use std::path::{Path, PathBuf};

use bsarchive_native::archive_api::ArchiveReader;
use ck_native::anim_text_data::emit::SubgraphInput;
use conversion_native::fixups::havok::anim_text_data_emit::generate_anim_text_data_for_subgraphs;

use crate::tales_ui::{Result, TalesUiError};

pub const CORE_BEHAVIOR: &str = r"Actors\Character\_1stPerson\Behaviors\Pipboy2000.hkx";
pub const SAPT_CHAIN: [&str; 3] = [
    r"Actors\Character\_1stPerson\Animations\Pipboy2000",
    r"Actors\Character\_1stPerson\Animations\Pipboy",
    r"Actors\Character\_1stPerson\Animations\Common",
];
pub const SUBGRAPH_ID: u64 = 5888384441762997188;
const BASE_ARCHIVE: &str = "Fallout4 - Animations.ba2";

/// Meshes looked up loose under a Data directory first, then in archives.
pub struct DataSource {
    data_dir: Option<PathBuf>,
    archives: Vec<ArchiveReader>,
}

impl DataSource {
    pub fn new(data_dir: Option<&Path>, archives: &[PathBuf]) -> Result<Self> {
        let archives = archives
            .iter()
            .filter(|path| source_vfs::is_file(&path))
            .map(|path| ArchiveReader::open(path).map_err(TalesUiError::Invalid))
            .collect::<Result<_>>()?;
        Ok(Self { data_dir: data_dir.map(Path::to_path_buf), archives })
    }

    /// lowercase `meshes/...` name -> bytes, for every file under `directory`; loose files win.
    fn files(&self, directory: &str) -> Result<Vec<(String, Vec<u8>)>> {
        let prefix = format!("{}/", directory.trim_end_matches('/'));
        let mut found = std::collections::BTreeMap::new();
        for archive in self.archives.iter().rev() {
            for name in archive.list_files() {
                let key = name.replace('\\', "/").to_lowercase();
                if key.starts_with(&prefix) {
                    found.insert(key, archive.read_file(&name).map_err(TalesUiError::Invalid)?);
                }
            }
        }
        if let Some(data_dir) = &self.data_dir {
            let root = data_dir.join(&prefix);
            for entry in walkdir::WalkDir::new(&root).into_iter().filter_map(std::result::Result::ok) {
                if entry.file_type().is_file() {
                    let relative = entry.path().strip_prefix(data_dir).unwrap_or(entry.path());
                    let key = relative.to_string_lossy().replace('\\', "/").to_lowercase();
                    found.insert(key, crate::util::named_fs::source::read(entry.path())?);
                }
            }
        }
        Ok(found.into_iter().collect())
    }
}

pub fn base_source(target_data: &Path) -> Result<DataSource> {
    DataSource::new(Some(target_data), &[target_data.join(BASE_ARCHIVE)])
}

fn meshes_path(windows_path: &str) -> String {
    format!("meshes/{}", windows_path.replace('\\', "/").to_lowercase())
}

fn stage(
    source: &DataSource,
    directories: &[String],
    root: &Path,
    keep: impl Fn(&str) -> bool,
) -> Result<usize> {
    let mut count = 0;
    for directory in directories {
        for (name, data) in source.files(directory)? {
            if !keep(&name) {
                continue;
            }
            let path = root.join(&name);
            crate::util::named_fs::create_dir_all(path.parent().unwrap())?;
            crate::util::named_fs::write(path, data)?;
            count += 1;
        }
    }
    Ok(count)
}

fn owned_files(meshes_root: &Path, id: u64) -> Vec<PathBuf> {
    let stem = id.to_string();
    let Ok(buckets) = fs::read_dir(meshes_root.join("AnimTextData")) else { return Vec::new() };
    let mut files: Vec<PathBuf> = buckets
        .filter_map(std::result::Result::ok)
        .flat_map(|bucket| fs::read_dir(bucket.path()).into_iter().flatten().filter_map(std::result::Result::ok))
        .map(|entry| entry.path())
        .filter(|path| {
            source_vfs::is_file(&path)
                && path.extension().is_some_and(|ext| ext == "txt")
                && path.file_stem().is_some_and(|name| *name == *stem)
        })
        .collect();
    files.sort();
    files
}

pub fn emit(
    output_mod: &Path,
    converted: &DataSource,
    base: &DataSource,
    log: &mut dyn FnMut(&str),
) -> Result<Vec<PathBuf>> {
    remove_stale(output_mod, SUBGRAPH_ID)?;
    let core = meshes_path(CORE_BEHAVIOR);
    let temp = tempfile::Builder::new().prefix("pipboy2000_atd_").tempdir()?;
    let staged = temp.path().join("staged");
    let core_dir = core.rsplit_once('/').unwrap().0.to_string();
    stage(converted, &[core_dir], &staged, |name| name == core)?;
    if !source_vfs::is_file(&staged.join(&core)) {
        return Err(TalesUiError::NotFound(format!("converted Pip-Boy 2000 arm graph is missing: {core}")));
    }
    if stage(converted, &[meshes_path(SAPT_CHAIN[0])], &staged, |_| true)? == 0 {
        return Err(TalesUiError::NotFound(format!(
            "converted Pip-Boy 2000 clips are missing: {}",
            SAPT_CHAIN[0]
        )));
    }
    let base_dirs: Vec<String> = SAPT_CHAIN[1..].iter().map(|path| meshes_path(path)).collect();
    if stage(base, &base_dirs, &staged, |_| true)? == 0 {
        return Err(TalesUiError::NotFound("base-game Pip-Boy clips are missing".into()));
    }
    let subgraph = SubgraphInput {
        core_behavior: CORE_BEHAVIOR.to_string(),
        sapt_chain: SAPT_CHAIN.iter().map(|path| path.to_string()).collect(),
        race_dir: None,
    };
    generate(output_mod, subgraph, temp.path(), log)
}

fn remove_stale(output_mod: &Path, id: u64) -> Result<()> {
    for stale in owned_files(&output_mod.join("data").join("Meshes"), id) {
        crate::util::named_fs::remove_file(stale)?;
    }
    Ok(())
}

fn generate(output_mod: &Path, subgraph: SubgraphInput, temp: &Path, log: &mut dyn FnMut(&str)) -> Result<Vec<PathBuf>> {
    let id = subgraph.id();
    // Everything is staged as base data, leaving the source tree empty, so the generator
    // resolves the graph across the whole SAPT chain.
    let (src, staged, out) = (temp.join("src"), temp.join("staged"), temp.join("out"));
    crate::util::named_fs::create_dir_all(src.join("meshes"))?;
    generate_anim_text_data_for_subgraphs(vec![subgraph], &src.join("meshes"), &out, Some(&staged.join("meshes")), log)
        .map_err(|error| TalesUiError::Invalid(error.to_string()))?;
    let out_meshes = output_mod.join("data").join("Meshes");
    let mut written = Vec::new();
    for path in owned_files(&out, id) {
        let target = out_meshes.join(path.strip_prefix(&out).unwrap());
        crate::util::named_fs::create_dir_all(target.parent().unwrap())?;
        crate::util::named_fs::source::copy(&path, &target)?;
        written.push(target);
    }
    if !written.iter().any(|path| path.parent().and_then(Path::file_name).is_some_and(|n| n == "AnimationFileData")) {
        return Err(TalesUiError::Invalid(format!("no AnimationFileData was generated for subgraph {id}")));
    }
    Ok(written)
}

/// The graph and every SAPT folder are read from `source`; the first folder must hold clips.
pub fn emit_subgraph(output_mod: &Path, subgraph: SubgraphInput, source: &DataSource, log: &mut dyn FnMut(&str)) -> Result<Vec<PathBuf>> {
    remove_stale(output_mod, subgraph.id())?;
    let core = meshes_path(&subgraph.core_behavior);
    let temp = tempfile::Builder::new().prefix("subgraph_atd_").tempdir()?;
    let staged = temp.path().join("staged");
    stage(source, &[core.rsplit_once('/').unwrap().0.to_string()], &staged, |name| name == core)?;
    if !source_vfs::is_file(&staged.join(&core)) {
        return Err(TalesUiError::NotFound(format!("subgraph graph is missing: {core}")));
    }
    let folders: Vec<String> = subgraph.sapt_chain.iter().map(|path| meshes_path(path)).collect();
    let Some((first, rest)) = folders.split_first() else {
        return Err(TalesUiError::Invalid(format!("subgraph {core} has no animation folders")));
    };
    if stage(source, std::slice::from_ref(first), &staged, |_| true)? == 0 {
        return Err(TalesUiError::NotFound(format!("subgraph clips are missing: {first}")));
    }
    stage(source, rest, &staged, |_| true)?;
    generate(output_mod, subgraph, temp.path(), log)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ANIMS: &str = "meshes/actors/character/_1stperson/animations";

    fn write(root: &Path, relative: &str) {
        let path = root.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, b"x").unwrap();
    }

    #[test]
    fn missing_converted_graph_fails_after_removing_stale_output() {
        let dir = tempfile::tempdir().unwrap();
        let (converted, base) = (dir.path().join("converted"), dir.path().join("fo4"));
        write(&converted, &format!("{ANIMS}/pipboy2000/pipboyidle.hkx"));
        write(&base, &format!("{ANIMS}/pipboy/pipboyidle.hkx"));
        let stale = dir.path().join(format!("mod/data/Meshes/AnimTextData/AnimationFileData/{SUBGRAPH_ID}.txt"));
        fs::create_dir_all(stale.parent().unwrap()).unwrap();
        fs::write(&stale, b"stale").unwrap();
        let converted = DataSource::new(Some(&converted), &[]).unwrap();
        let base = DataSource::new(Some(&base), &[]).unwrap();
        let error = emit(&dir.path().join("mod"), &converted, &base, &mut |_| {}).unwrap_err();
        assert!(matches!(error, TalesUiError::NotFound(message) if message.contains("arm graph")));
        assert!(!stale.exists());
    }

    #[test]
    fn missing_clips_are_not_found() {
        let dir = tempfile::tempdir().unwrap();
        let converted = dir.path().join("converted");
        write(&converted, "meshes/actors/character/_1stperson/behaviors/pipboy2000.hkx");
        let converted = DataSource::new(Some(&converted), &[]).unwrap();
        let base = DataSource::new(None, &[]).unwrap();
        let error = emit(&dir.path().join("mod"), &converted, &base, &mut |_| {}).unwrap_err();
        assert!(matches!(error, TalesUiError::NotFound(message) if message.contains("clips")));
    }

    #[test]
    fn a_subgraph_needs_clips_in_its_own_folder() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        write(&data, "meshes/actors/character/_1stperson/behaviors/pipboy.hkx");
        write(&data, &format!("{ANIMS}/pipboy/pipboyidle.hkx"));
        let subgraph = SubgraphInput {
            core_behavior: r"Actors\Character\_1stPerson\Behaviors\Pipboy.hkx".into(),
            sapt_chain: vec![r"Own\Pipboy".into(), r"Actors\Character\_1stPerson\Animations\Pipboy".into()],
            race_dir: None,
        };
        let source = DataSource::new(Some(&data), &[]).unwrap();
        let error = emit_subgraph(&dir.path().join("mod"), subgraph, &source, &mut |_| {}).unwrap_err();
        assert!(matches!(error, TalesUiError::NotFound(message) if message.contains("meshes/own/pipboy")));
    }
}

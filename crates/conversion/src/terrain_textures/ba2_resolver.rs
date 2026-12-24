use conv_core::error::ConversionError;
use bsarchive_native::{extract_one_impl, list_archive_files};
use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
};

pub struct Ba2Resolver {
    data_dir: PathBuf,
    /// Sorted, so the first archive wins on a collision deterministically.
    archives: Vec<PathBuf>,
    index: OnceLock<Result<HashMap<String, usize>, ConversionError>>,
    source_extracted_dir: Option<PathBuf>,
    /// Starfield terrain materials already baked this run, by (extraction root, CDB, `.mat` path): the written diffuse,
    /// normal, smooth-spec and BGSM files. Every worldspace asks for the same materials, so a repeat bake is skipped.
    baked_materials: Mutex<HashMap<BakedMaterialKey, [String; 4]>>,
}

pub(crate) type BakedMaterialKey = (PathBuf, PathBuf, String);

impl Ba2Resolver {
    pub fn open(fo76_data_dir: &Path) -> Result<Self, ConversionError> {
        Self::open_with_extracted_dir(fo76_data_dir, None)
    }

    pub fn open_with_extracted_dir(
        fo76_data_dir: &Path,
        source_extracted_dir: Option<&Path>,
    ) -> Result<Self, ConversionError> {
        if !source_vfs::is_dir(&fo76_data_dir) {
            return Err(ConversionError::InvalidData(format!(
                "fo76_data_dir is not a directory: {}",
                fo76_data_dir.display()
            )));
        }

        let read_dir =
            fs::read_dir(fo76_data_dir).map_err(|e| ConversionError::context(format!("failed to read directory: {e}"), e))?;
        let mut archives: Vec<PathBuf> = read_dir
            .filter_map(|entry| {
                let entry = entry.ok()?;
                let path = entry.path();
                if source_vfs::is_file(&path) {
                    let ext = path
                        .extension()
                        .and_then(|e| e.to_str())
                        .map(|e| e.to_ascii_lowercase());
                    if ext.as_deref() == Some("ba2") {
                        return Some(path);
                    }
                }
                None
            })
            .collect();

        archives.sort();

        let source_extracted_dir =
            source_extracted_dir.and_then(|path| source_vfs::is_dir(&path).then(|| path.to_path_buf()));

        Ok(Self {
            data_dir: fo76_data_dir.to_path_buf(),
            archives,
            index: OnceLock::new(),
            source_extracted_dir,
            baked_materials: Mutex::default(),
        })
    }

    /// The resolver in `slot` when it was opened for the same dirs, else a new one stored there. Convert Terrain runs
    /// once per worldspace, so sharing keeps the BA2 index to one build per run.
    pub fn open_shared(
        slot: &mut Option<Arc<Self>>,
        fo76_data_dir: &Path,
        source_extracted_dir: Option<&Path>,
    ) -> Result<Arc<Self>, ConversionError> {
        let wanted_extracted = source_extracted_dir.filter(|path| source_vfs::is_dir(&path));
        if let Some(resolver) = slot.as_ref().filter(|resolver| {
            resolver.data_dir == fo76_data_dir && resolver.source_extracted_dir.as_deref() == wanted_extracted
        }) {
            return Ok(Arc::clone(resolver));
        }
        let resolver = Arc::new(Self::open_with_extracted_dir(fo76_data_dir, source_extracted_dir)?);
        *slot = Some(Arc::clone(&resolver));
        Ok(resolver)
    }

    pub(crate) fn baked_material(&self, key: &BakedMaterialKey) -> Option<[String; 4]> {
        self.baked_materials.lock().unwrap_or_else(|e| e.into_inner()).get(key).cloned()
    }

    pub(crate) fn remember_baked_material(&self, key: BakedMaterialKey, files: [String; 4]) {
        self.baked_materials.lock().unwrap_or_else(|e| e.into_inner()).insert(key, files);
    }

    fn archive_index(&self) -> Result<&HashMap<String, usize>, ConversionError> {
        let result = self
            .index
            .get_or_init(|| build_archive_index(&self.archives));
        match result {
            Ok(index) => Ok(index),
            Err(error) => Err((error.clone()).into()),
        }
    }

    fn extracted_path(&self, normalized: &str) -> Option<PathBuf> {
        let root = self.source_extracted_dir.as_ref()?;
        let path = root.join(normalized.replace('/', std::path::MAIN_SEPARATOR_STR));
        source_vfs::is_file(&path).then_some(path)
    }

    pub fn find(&self, rel_path: &str) -> Option<Vec<u8>> {
        let key = normalize_rel_path(rel_path);
        if let Ok(strict_key) = normalize_rel_path_strict(rel_path) {
            if let Some(path) = self.extracted_path(&strict_key) {
                return source_vfs::read(path).ok();
            }
        }
        let index = self.archive_index().ok()?;
        let &archive_idx = index.get(&key)?;
        let archive_path = &self.archives[archive_idx];
        extract_one_impl(archive_path, &key).ok()
    }

    pub fn extract_to(&self, rel_path: &str, dest_root: &Path) -> Result<PathBuf, ConversionError> {
        let normalized = normalize_rel_path_strict(rel_path)?;
        if let Some(path) = self.extracted_path(&normalized) {
            return Ok(path);
        }
        let bytes = self
            .find(rel_path)
            .ok_or_else(|| ConversionError::Missing(format!("not found in FO76 archives or extracted assets: {rel_path}")))?;
        let out_path = dest_root.join(normalized.replace('/', std::path::MAIN_SEPARATOR_STR));
        if let Some(parent) = out_path.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| ConversionError::context(format!("failed to create dirs for {}: {e}", out_path.display()), e))?;
        }
        fs::write(&out_path, &bytes)
            .map_err(|e| ConversionError::context(format!("failed to write {}: {e}", out_path.display()), e))?;
        Ok(out_path)
    }
}

fn build_archive_index(archives: &[PathBuf]) -> Result<HashMap<String, usize>, ConversionError> {
    let mut index: HashMap<String, usize> = HashMap::new();
    for (i, archive_path) in archives.iter().enumerate() {
        let files = list_archive_files(archive_path)
            .map_err(|e| ConversionError::context(format!("failed to list {}: {e}", archive_path.display()), e))?;
        for rel in files {
            let key = normalize_rel_path(&rel);
            index.entry(key).or_insert(i);
        }
    }

    Ok(index)
}

pub(crate) fn normalize_rel_path(value: &str) -> String {
    value
        .trim_matches(|c: char| c.is_ascii_whitespace() || c == '\0')
        .replace('\\', "/")
        .trim_start_matches("./")
        .to_string()
        .to_ascii_lowercase()
}

/// Like `normalize_rel_path`, but rejects absolute paths and any `..` segment, so write paths (e.g.
/// `extract_to`) cannot be steered outside their destination.
pub(crate) fn normalize_rel_path_strict(value: &str) -> Result<String, ConversionError> {
    let normalized = normalize_rel_path(value);
    if normalized.starts_with('/') || normalized.split('/').any(|seg| seg == "..") {
        return Err(ConversionError::InvalidData(format!(
            "invalid rel_path (must be relative, no .. segments): {value}"
        )));
    }
    Ok(normalized)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strict_rejects_parent_traversal_and_absolute() {
        assert!(normalize_rel_path_strict("../etc/passwd").is_err());
        assert!(normalize_rel_path_strict("foo/../../bar.dds").is_err());
        assert!(normalize_rel_path_strict("/abs/path.dds").is_err());
        assert!(normalize_rel_path_strict("\\abs\\path.dds").is_err());
        assert_eq!(
            normalize_rel_path_strict("Textures/Shared/X.DDS").unwrap(),
            "textures/shared/x.dds"
        );
    }

    #[test]
    fn shared_resolver_extracts_what_a_per_world_resolver_does() {
        let loose = tempfile::tempdir().unwrap();
        let rel = Path::new("textures").join("terrain").join("dirt_d.dds");
        fs::create_dir_all(loose.path().join(&rel).parent().unwrap()).unwrap();
        fs::write(loose.path().join(&rel), b"archived dds").unwrap();
        let data_dir = tempfile::tempdir().unwrap();
        bsarchive_native::archive_api::pack_archive_impl(
            loose.path(),
            &data_dir.path().join("Source - Textures.ba2"),
            "fo4",
            false,
            0,
            false,
            None,
            None,
            vec![],
            vec![],
        )
        .unwrap();

        let mut slot = None;
        let mut per_world = Vec::new();
        let mut shared = Vec::new();
        for world in ["akilacity", "newatlantis"] {
            let dest = tempfile::tempdir().unwrap();
            let fresh = Ba2Resolver::open_with_extracted_dir(data_dir.path(), None).unwrap();
            let path = fresh.extract_to("Textures\\Terrain\\Dirt_d.dds", dest.path()).unwrap();
            per_world.push((world, path.strip_prefix(dest.path()).unwrap().to_owned(), source_vfs::read(&path).unwrap()));

            let dest = tempfile::tempdir().unwrap();
            let resolver = Ba2Resolver::open_shared(&mut slot, data_dir.path(), None).unwrap();
            let path = resolver.extract_to("Textures\\Terrain\\Dirt_d.dds", dest.path()).unwrap();
            shared.push((world, path.strip_prefix(dest.path()).unwrap().to_owned(), source_vfs::read(&path).unwrap()));
        }
        assert_eq!(shared, per_world);
        assert_eq!(shared[0].2, b"archived dds");

        let first = Ba2Resolver::open_shared(&mut slot, data_dir.path(), None).unwrap();
        assert!(first.index.get().is_some(), "the BA2 index is built once and kept");
        assert!(Arc::ptr_eq(&first, &Ba2Resolver::open_shared(&mut slot, data_dir.path(), None).unwrap()));
        let other = Ba2Resolver::open_shared(&mut slot, data_dir.path(), Some(loose.path())).unwrap();
        assert!(!Arc::ptr_eq(&first, &other), "different dirs open a new resolver");
    }

    #[test]
    fn extracted_assets_are_preferred_without_ba2_index() {
        let data_dir = tempfile::tempdir().unwrap();
        let extracted_dir = tempfile::tempdir().unwrap();
        let source_path = extracted_dir
            .path()
            .join("textures")
            .join("shared")
            .join("x.dds");
        fs::create_dir_all(source_path.parent().unwrap()).unwrap();
        fs::write(&source_path, b"from extracted").unwrap();

        let resolver =
            Ba2Resolver::open_with_extracted_dir(data_dir.path(), Some(extracted_dir.path()))
                .expect("open");
        assert_eq!(
            resolver.find("Textures\\Shared\\X.DDS").unwrap(),
            b"from extracted"
        );
        assert!(resolver.index.get().is_none());

        let dest = tempfile::tempdir().unwrap();
        let resolved = resolver
            .extract_to("textures/shared/x.dds", dest.path())
            .expect("resolve");
        assert_eq!(resolved, source_path);
        assert!(resolver.index.get().is_none());
        assert!(
            !dest
                .path()
                .join("textures")
                .join("shared")
                .join("x.dds")
                .exists()
        );
    }
}

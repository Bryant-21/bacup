//! The target game's official archives, mounted at its extracted-tree path for the run. FO4/Starfield reads go through
//! `source_vfs` at `<root>/meshes/...`: a real extracted file wins, else the bytes come from the BA2s; nothing is extracted to disk.
//! Membership ("does the target ship this?") uses the official archives alone, since an extracted tree also holds CC and CK files.

use conv_core::error::ConversionError;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, Weak};
use std::time::Instant;

use bsarchive_native::source_vfs::ArchiveSource;
use nif_core_native::model::NifFile;
use source_vfs::Source;

use crate::relocation::normalize_rel;

#[derive(Clone, Hash, PartialEq, Eq)]
struct TargetAssetStoreKey {
    target_data_dir: PathBuf,
    root: PathBuf,
}

static SHARED_TARGET_ASSET_STORES: LazyLock<Mutex<HashMap<TargetAssetStoreKey, Weak<TargetAssetStore>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

#[derive(Debug, Clone, Default)]
pub struct TargetAssetStats {
    pub relocation_preparations: u64,
    pub relocation_cache_hits: u64,
}

pub struct TargetAssetStore {
    source: Arc<dyn Source>,
    root: PathBuf,
    _mount: Option<source_vfs::MountGuard>,
    /// NIF/material references, parsed on first ask.
    dependencies: Mutex<HashMap<String, Arc<[String]>>>,
    relocation_preparations: Mutex<
        HashMap<crate::relocation::RelocationPreparationKey, Weak<crate::relocation::RelocationPreparation>>,
    >,
    /// Every run of one regen walks the same FO76 tree for this set.
    native_overwrite_sets: Mutex<HashMap<Vec<String>, HashSet<String>>>,
    archive_paths: Vec<PathBuf>,
    warnings: Vec<String>,
    stats: Mutex<TargetAssetStats>,
    open_timings: BTreeMap<String, f64>,
    fingerprint: std::sync::OnceLock<[u8; 32]>,
}

/// Where the target archives mount: the extracted folder when one is configured (its real files
/// win), else a folder that does not exist, so every read comes from the archives.
pub fn mount_root(target_extracted_dir: Option<&Path>, target_data_dir: &Path) -> PathBuf {
    target_extracted_dir.filter(|dir| !dir.as_os_str().is_empty()).map_or_else(
        || {
            let install = blake3::hash(target_data_dir.to_string_lossy().to_lowercase().as_bytes());
            std::env::temp_dir().join(format!("bacup-archives-{}", &install.to_hex()[..16]))
        },
        Path::to_path_buf,
    )
}

/// The official archives in `target_data_dir`, in load order.
pub fn official_archives(target_data_dir: &Path) -> Result<Vec<PathBuf>, ConversionError> {
    let mut names: Vec<(String, PathBuf)> = std::fs::read_dir(target_data_dir)
        .map_err(|error| ConversionError::context(format!("scan {}: {error}", target_data_dir.display()), error))?
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_file()))
        .map(|entry| (entry.file_name().to_string_lossy().into_owned(), entry.path()))
        .collect();
    let listed: Vec<&str> = names.iter().map(|(name, _)| name.as_str()).collect();
    let rules = ArchiveRules::for_archives(&listed).ok_or_else(|| {
        ConversionError::Missing(format!("no base-game archives (Fallout4 - *.ba2 / Starfield - *.ba2) in {}", target_data_dir.display()))
    })?;
    names.retain(|(name, _)| rules.load_order(name).is_some());
    names.sort_by_cached_key(|(name, _)| rules.load_order(name));
    Ok(names.into_iter().map(|(_, path)| path).collect())
}

impl TargetAssetStore {
    /// blake3 of every asset path the target ships; an asset job whose output depends on what the target ships keys on it.
    pub fn fingerprint(&self) -> [u8; 32] {
        *self.fingerprint.get_or_init(|| {
            let mut hasher = blake3::Hasher::new();
            for name in self.source.keys_under("") {
                hasher.update(source_vfs::key_of(name).as_bytes());
                hasher.update(&[0]);
            }
            *hasher.finalize().as_bytes()
        })
    }

    /// The store for `target_data_dir` mounted at `root`, shared while anyone holds it (a regen opens it once).
    pub fn open_shared(target_data_dir: &Path, root: &Path) -> Result<Arc<Self>, ConversionError> {
        Self::open_shared_with_status(target_data_dir, root).map(|(store, _)| store)
    }

    fn open_shared_with_status(target_data_dir: &Path, root: &Path) -> Result<(Arc<Self>, bool), ConversionError> {
        let key = TargetAssetStoreKey { target_data_dir: target_data_dir.to_path_buf(), root: root.to_path_buf() };
        let mut stores = SHARED_TARGET_ASSET_STORES
            .lock()
            .map_err(|_| ConversionError::InvalidData("target asset store registry lock poisoned".to_string()))?;
        if let Some(store) = stores.get(&key).and_then(Weak::upgrade) {
            return Ok((store, false));
        }
        let store = Arc::new(Self::open(target_data_dir, root)?);
        stores.insert(key, Arc::downgrade(&store));
        Ok((store, true))
    }

    /// Private: a second mount at the same root would replace the shared one.
    fn open(target_data_dir: &Path, root: &Path) -> Result<Self, ConversionError> {
        let started = Instant::now();
        if !source_vfs::is_dir(target_data_dir) {
            return Err(ConversionError::Missing(format!(
                "target asset store: target Data directory is missing: {}",
                target_data_dir.display()
            )));
        }
        let archives = official_archives(target_data_dir)?;
        let mut source = ArchiveSource::open(&archives).map_err(ConversionError::InvalidData)?;
        let warnings = std::mem::take(&mut source.skipped)
            .into_iter()
            .map(|(path, error)| format!("target asset store: skipped {}: {error}", path.display()))
            .collect();
        let source: Arc<dyn Source> = Arc::new(source);
        let mount = source_vfs::mount(root, Arc::clone(&source));
        let mut store = Self::with_source(source, root, archives, warnings);
        store._mount = Some(mount);
        store.open_timings.insert("total".into(), started.elapsed().as_secs_f64());
        Ok(store)
    }

    fn with_source(source: Arc<dyn Source>, root: &Path, archive_paths: Vec<PathBuf>, warnings: Vec<String>) -> Self {
        Self {
            source,
            root: root.to_path_buf(),
            _mount: None,
            dependencies: Mutex::new(HashMap::new()),
            relocation_preparations: Mutex::new(HashMap::new()),
            native_overwrite_sets: Mutex::new(HashMap::new()),
            archive_paths,
            warnings,
            stats: Mutex::new(TargetAssetStats::default()),
            open_timings: BTreeMap::new(),
            fingerprint: std::sync::OnceLock::new(),
        }
    }

    pub fn has_asset(&self, path: &str) -> bool {
        self.source.has_file(&normalize_rel(path))
    }

    pub fn list_assets(&self, prefix: &str, suffix: &str) -> Vec<String> {
        let prefix = normalize_rel(prefix);
        let suffix = suffix.to_ascii_lowercase();
        // `keys_under` takes a directory prefix; a partial file-name prefix filters afterwards.
        let directory = prefix.rsplit_once('/').map_or(String::new(), |(dir, _)| format!("{dir}/"));
        self.source
            .keys_under(&directory)
            .into_iter()
            .map(source_vfs::key_of)
            .filter(|path| path.starts_with(&prefix) && path.ends_with(&suffix))
            .collect()
    }

    pub fn asset_count(&self) -> usize {
        self.source.keys_under("").len()
    }

    pub fn archive_paths(&self) -> &[PathBuf] {
        &self.archive_paths
    }

    pub fn dependency_closure(&self, roots: &[String]) -> Vec<String> {
        let mut seen = HashSet::new();
        let mut queue: VecDeque<String> = roots.iter().map(|path| normalize_rel(path)).collect();
        while let Some(path) = queue.pop_front() {
            if path.is_empty() || !seen.insert(path.clone()) {
                continue;
            }
            queue.extend(self.dependencies_for(&path).iter().cloned());
        }
        let mut paths: Vec<String> = seen.into_iter().collect();
        paths.sort_unstable();
        paths
    }

    /// Where an official asset reads (through `source_vfs`), or `None` when the target lacks it.
    pub fn resolve(&self, path: &str) -> Option<PathBuf> {
        let key = normalize_rel(path);
        self.source.has_file(&key).then(|| self.root.join(&key))
    }

    pub fn data_root(&self) -> &Path {
        &self.root
    }

    pub(crate) fn relocation_preparation(
        &self,
        key: crate::relocation::RelocationPreparationKey,
        build: impl FnOnce() -> crate::relocation::RelocationPreparation,
    ) -> Arc<crate::relocation::RelocationPreparation> {
        let mut preparations = self.relocation_preparations.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(preparation) = preparations.get(&key).and_then(Weak::upgrade) {
            self.with_stats(|stats| stats.relocation_cache_hits += 1);
            return preparation;
        }
        let preparation = Arc::new(build());
        preparations.insert(key, Arc::downgrade(&preparation));
        self.with_stats(|stats| stats.relocation_preparations += 1);
        preparation
    }

    /// `build` once per `key` (every input of the set) for the life of this shared store.
    pub(crate) fn native_overwrite_set(&self, key: Vec<String>, build: impl FnOnce() -> HashSet<String>) -> HashSet<String> {
        let mut sets = self.native_overwrite_sets.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        sets.entry(key).or_insert_with(build).clone()
    }

    pub fn warnings(&self) -> &[String] {
        &self.warnings
    }

    pub fn stats(&self) -> TargetAssetStats {
        self.stats.lock().map(|stats| stats.clone()).unwrap_or_default()
    }

    /// The materials and textures a NIF or material references (normalized `materials/`, `textures/` keys).
    pub fn dependencies_for(&self, path: &str) -> Arc<[String]> {
        let key = normalize_rel(path);
        if let Some(found) = self.dependencies.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get(&key) {
            return Arc::clone(found);
        }
        let mut parsed: Vec<String> = match self.source.has_file(&key).then(|| self.source.read(&key)) {
            Some(Ok(bytes)) => referenced_dependencies(&key, &bytes).into_iter().map(|(path, _)| path).filter(|p| !p.is_empty()).collect(),
            _ => Vec::new(),
        };
        parsed.sort_unstable();
        parsed.dedup();
        let parsed: Arc<[String]> = parsed.into();
        self.dependencies.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(key, Arc::clone(&parsed));
        parsed
    }

    fn with_stats(&self, update: impl FnOnce(&mut TargetAssetStats)) {
        if let Ok(mut stats) = self.stats.lock() {
            update(&mut stats);
        }
    }
}

/// Which `Data/*.ba2` a target game ships, as lower-case name prefixes in load order; the first prefix is the base game,
/// whose archives are required. Starfield: `Starfield - *` plus the masters' archives Starfield.exe hardcodes for every player.
/// `CreationKit - *` and user-installed Creations are not official.
struct ArchiveRules {
    archive_prefixes: &'static [&'static str],
}

const ARCHIVE_RULES: [ArchiveRules; 2] = [
    ArchiveRules {
        archive_prefixes: &[
            "fallout4 - ",
            "dlcrobot - ",
            "dlcworkshop01 - ",
            "dlccoast - ",
            "dlcworkshop02 - ",
            "dlcworkshop03 - ",
            "dlcnukaworld - ",
            "dlc",
        ],
    },
    ArchiveRules {
        archive_prefixes: &[
            "starfield - ",
            "constellation - ",
            "oldmars - ",
            "shatteredspace - ",
            "sfbgs",
            "blueprintships-starfield - ",
        ],
    },
];

impl ArchiveRules {
    /// `None` for an archive the game does not ship.
    fn load_order(&self, name: &str) -> Option<(usize, String)> {
        let lower = name.to_ascii_lowercase();
        if !lower.ends_with(".ba2") {
            return None;
        }
        let order = self.archive_prefixes.iter().position(|prefix| lower.starts_with(prefix))?;
        Some((order, lower))
    }

    fn required(&self, name: &str) -> bool {
        self.load_order(name).is_some_and(|(order, _)| order == 0)
    }

    fn for_archives(names: &[&str]) -> Option<&'static Self> {
        ARCHIVE_RULES.iter().find(|rules| names.iter().any(|name| rules.required(name)))
    }
}

fn normalize_texture(path: &str) -> String {
    let path = normalize_rel(path);
    if path.is_empty() || path.starts_with("textures/") {
        path
    } else {
        format!("textures/{path}")
    }
}

fn normalize_material(path: &str) -> String {
    let path = normalize_rel(path);
    if path.is_empty() || path.starts_with("materials/") {
        path
    } else {
        format!("materials/{path}")
    }
}

/// The `textures/` keys a BGSM or BGEM (`extension`) names.
pub(crate) fn material_texture_paths(bytes: &[u8], extension: &str) -> Vec<String> {
    let mut raw = Vec::new();
    if extension.eq_ignore_ascii_case("bgem") {
        if let Ok(material) = materials_native::bgem::parse(bytes) {
            raw.extend([
                material.BaseTexture,
                material.GrayscaleTexture,
                material.EnvmapTexture,
                material.NormalTexture,
                material.EnvmapMaskTexture,
            ]);
            raw.extend(
                [
                    material.SpecularTexture,
                    material.LightingTexture,
                    material.GlowTexture,
                ]
                .into_iter()
                .flatten(),
            );
        }
    } else if let Ok(material) = materials_native::bgsm::parse(bytes) {
        raw.extend([
            material.DiffuseTexture,
            material.NormalTexture,
            material.SmoothSpecTexture,
            material.GreyscaleTexture,
        ]);
        raw.extend(
            [
                material.EnvmapTexture,
                material.GlowTexture,
                material.SpecularTexture,
                material.LightingTexture,
            ]
            .into_iter()
            .flatten(),
        );
    }
    let mut paths: Vec<String> = raw
        .into_iter()
        .map(|path| normalize_texture(&path))
        .filter(|path| !path.is_empty())
        .collect();
    paths.sort_unstable();
    paths.dedup();
    paths
}

fn referenced_dependencies(path: &str, bytes: &[u8]) -> Vec<(String, &'static str)> {
    let lower = path.to_ascii_lowercase();
    if lower.ends_with(".nif") {
        return match NifFile::from_bytes(bytes, None) {
            Ok(nif) => {
                let refs = nif.referenced_asset_paths();
                refs.materials
                    .into_iter()
                    .map(|value| (normalize_material(&value), "nif_material"))
                    .chain(
                        refs.textures
                            .into_iter()
                            .map(|value| (normalize_texture(&value), "nif_texture")),
                    )
                    .collect()
            }
            Err(_) => Vec::new(),
        };
    }
    let extension = Path::new(path)
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or_default();
    material_texture_paths(bytes, extension)
        .into_iter()
        .map(|value| (value, "material_texture"))
        .collect()
}
pub struct TargetAssetHandle {
    inner: Arc<TargetAssetStore>,
    baseline: TargetAssetStats,
    opened_store: bool,
}

impl TargetAssetHandle {
    pub fn open_timings(&self) -> BTreeMap<String, f64> {
        if self.opened_store { self.inner.open_timings.clone() } else { BTreeMap::new() }
    }

    pub fn open(target_data_dir: &Path, root: &Path) -> Result<Self, ConversionError> {
        let (inner, opened_store) = TargetAssetStore::open_shared_with_status(target_data_dir, root)?;
        let baseline = inner.stats();
        Ok(Self { inner, baseline, opened_store })
    }

    pub fn has_asset(&self, path: &str) -> bool {
        self.inner.has_asset(path)
    }

    pub fn has_asset_for_type(&self, path: &str, asset_type: &str) -> bool {
        crate::target_preflight::asset_candidates(path, asset_type).iter().any(|key| self.inner.has_asset(key))
    }

    pub fn list_assets(&self, prefix: &str, suffix: &str) -> Vec<String> {
        self.inner.list_assets(prefix, suffix)
    }

    pub fn dependency_closure(&self, paths: Vec<String>) -> Vec<String> {
        self.inner.dependency_closure(&paths)
    }

    pub fn resolve(&self, path: &str) -> Option<PathBuf> {
        self.inner.resolve(path)
    }

    pub fn data_root(&self) -> PathBuf {
        self.inner.data_root().to_path_buf()
    }

    pub fn archive_paths(&self) -> Vec<PathBuf> {
        self.inner.archive_paths().to_vec()
    }

    pub fn asset_count(&self) -> usize {
        self.inner.asset_count()
    }

    pub fn warnings(&self) -> Vec<String> {
        self.inner.warnings().to_vec()
    }

    pub fn stats(&self) -> HashMap<String, u64> {
        let stats = self.inner.stats();
        HashMap::from([
            (
                "relocation_preparations".to_string(),
                stats.relocation_preparations.saturating_sub(self.baseline.relocation_preparations),
            ),
            (
                "relocation_cache_hits".to_string(),
                stats.relocation_cache_hits.saturating_sub(self.baseline.relocation_cache_hits),
            ),
        ])
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Files on disk served as archive members under their keys.
    struct FileSource(Vec<(String, PathBuf)>);

    impl Source for FileSource {
        fn read(&self, key: &str) -> std::io::Result<Vec<u8>> {
            let path = self.0.iter().find(|(k, _)| k == key).map(|(_, p)| p).ok_or(std::io::ErrorKind::NotFound)?;
            std::fs::read(path)
        }
        fn has_file(&self, key: &str) -> bool {
            self.0.iter().any(|(k, _)| k == key)
        }
        fn has_dir(&self, key: &str) -> bool {
            let prefix = if key.is_empty() { String::new() } else { format!("{key}/") };
            self.0.iter().any(|(k, _)| k.starts_with(&prefix))
        }
        fn keys_under(&self, prefix: &str) -> Vec<&str> {
            self.0.iter().map(|(k, _)| k.as_str()).filter(|k| k.starts_with(prefix)).collect()
        }
    }

    pub(crate) fn test_store(root: &Path, files: HashMap<String, PathBuf>) -> TargetAssetStore {
        let mut files: Vec<(String, PathBuf)> = files.into_iter().collect();
        files.sort();
        TargetAssetStore::with_source(Arc::new(FileSource(files)), &root.join("Data"), Vec::new(), Vec::new())
    }

    #[test]
    fn starfield_archives_are_the_base_game_and_hardcoded_masters() {
        let starfield = &ARCHIVE_RULES[1];
        for (name, official) in [
            ("Starfield - Meshes01.ba2", true),
            ("SFBGS003 - Main.ba2", true),
            ("BlueprintShips-Starfield - Localization.ba2", true),
            ("OldMars - Textures.ba2", true),
            ("CreationKit - Shaders.ba2", false),
            ("B21_Test - Main.ba2", false),
            ("Fallout4 - Meshes.ba2", false),
        ] {
            assert_eq!(starfield.load_order(name).is_some(), official, "{name}");
        }
        assert!(starfield.required("Starfield - Textures01.ba2"));
        assert!(!starfield.required("SFBGS003 - Main.ba2"));
        let order = ["Starfield - Meshes02.ba2", "SFBGS003 - Main.ba2", "BlueprintShips-Starfield - Localization.ba2"];
        for pair in order.windows(2) {
            assert!(starfield.load_order(pair[0]) < starfield.load_order(pair[1]), "{pair:?}");
        }
        assert_eq!(ArchiveRules::for_archives(&["SFBGS003 - Main.ba2", "Starfield - Misc.ba2"]).map(|r| r.archive_prefixes[0]), Some("starfield - "));
        assert_eq!(ArchiveRules::for_archives(&["DLCCoast - Main.ba2", "Fallout4 - Misc.ba2"]).map(|r| r.archive_prefixes[0]), Some("fallout4 - "));
        assert!(ArchiveRules::for_archives(&["SFBGS003 - Main.ba2"]).is_none());
    }

    fn pack(dir: &Path, name: &str, files: &[(&str, &[u8])]) -> PathBuf {
        let staging = dir.join(format!("staging_{name}"));
        for (rel, bytes) in files {
            let path = staging.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, bytes).unwrap();
        }
        let archive = dir.join(name);
        bsarchive_native::archive_api::pack_archive_impl(&staging, &archive, "fo4", true, 6, false, None, None, vec![], vec![])
            .unwrap();
        archive
    }

    /// Mod and CC archives are not the target's, and a DLC overrides the base game.
    #[test]
    fn official_archives_mount_at_the_root_without_an_extraction() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("Data");
        std::fs::create_dir_all(&data).unwrap();
        let skeleton = "meshes/actors/character/characterassets/skeleton.hkx";
        pack(&data, "Fallout4 - Animations.ba2", &[(skeleton, b"base"), ("meshes/a.nif", b"a")]);
        pack(&data, "DLCCoast - Main.ba2", &[(skeleton, b"dlc")]);
        pack(&data, "B21_Mod - Main.ba2", &[("meshes/mod.nif", b"mod")]);
        let root = mount_root(None, &data);
        assert_eq!(root, mount_root(Some(Path::new("")), &data), "an unset extraction is none");

        let store = TargetAssetStore::open_shared(&data, &root).unwrap();
        assert_eq!(store.archive_paths().len(), 2, "only the official archives");
        assert!(store.has_asset("Meshes\\Actors\\Character\\CharacterAssets\\Skeleton.hkx"));
        assert!(!store.has_asset("meshes/mod.nif"));
        assert_eq!(source_vfs::read(root.join("Meshes/Actors/Character/CharacterAssets/Skeleton.hkx")).unwrap(), b"dlc");
        assert_eq!(source_vfs::read(store.resolve("meshes/a.nif").unwrap()).unwrap(), b"a");
        assert_eq!(store.list_assets("meshes/", ".nif"), ["meshes/a.nif"]);
        assert!(!root.exists(), "nothing extracted or cached");
        assert!(Arc::ptr_eq(&store, &TargetAssetStore::open_shared(&data, &root).unwrap()), "one mount per run");

        drop(store);
        assert!(!source_vfs::is_file(root.join(skeleton)), "the mount ends with the store");
    }

    #[test]
    fn dependencies_are_parsed_from_the_archived_bytes() {
        use indexmap::IndexMap;
        use nif_core_native::model::NifValue;
        let temp = tempfile::tempdir().unwrap();
        let mesh = temp.path().join("a.nif");
        let mut nif = NifFile::new("fo4");
        let mut fields = IndexMap::new();
        fields.insert("Name".into(), NifValue::String("Materials/Rock.BGSM".into()));
        nif.add_block("BSLightingShaderProperty", Some(fields));
        nif.save(Some(mesh.clone())).unwrap();
        let store = test_store(temp.path(), HashMap::from([("meshes/a.nif".to_string(), mesh)]));
        assert_eq!(&*store.dependencies_for("Meshes\\A.nif"), ["materials/rock.bgsm"]);
        assert_eq!(store.dependency_closure(&["meshes/a.nif".into()]), ["materials/rock.bgsm", "meshes/a.nif"]);
        assert!(store.dependencies_for("meshes/missing.nif").is_empty());
    }

    #[test]
    fn relocation_preparation_reuses_members_but_forks_run_cache() {
        use indexmap::IndexMap;
        use nif_core_native::model::NifValue;

        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("source");
        let valid_mesh = "meshes/landscape/rocks/valid.nif";
        let malformed_mesh = "meshes/landscape/rocks/malformed.nif";
        let source_valid = source.join(valid_mesh);
        let source_malformed = source.join(malformed_mesh);
        std::fs::create_dir_all(source_valid.parent().unwrap()).unwrap();
        let write_valid_nif = |path: &Path, material: &str| {
            let mut nif = NifFile::new("fo76");
            let mut fields = IndexMap::new();
            fields.insert("Name".into(), NifValue::String(material.into()));
            nif.add_block("BSLightingShaderProperty", Some(fields));
            nif.save(Some(path.to_path_buf())).unwrap();
        };
        write_valid_nif(&source_valid, "Materials/Before.bgsm");
        write_valid_nif(&source_malformed, "Materials/Truncated.bgsm");
        let malformed_bytes = source_vfs::read(&source_malformed).unwrap();
        let mut header_reader = nif_core_native::io::BasicReader::new(std::io::Cursor::new(malformed_bytes.as_slice()));
        let header = nif_core_native::io::reader::read_header(&mut header_reader).unwrap();
        let block_end = header_reader.pos() as usize + header.block_sizes[0] as usize;
        std::fs::write(&source_malformed, &malformed_bytes[..block_end - 1]).unwrap();
        assert!(NifFile::load_referenced_asset_paths(&source_malformed).is_err());
        let target_valid = temp.path().join("target-valid.nif");
        let target_malformed = temp.path().join("target-malformed.nif");
        std::fs::write(&target_valid, b"target").unwrap();
        std::fs::write(&target_malformed, b"target").unwrap();
        let store = test_store(
            temp.path(),
            HashMap::from([(valid_mesh.to_string(), target_valid), (malformed_mesh.to_string(), target_malformed)]),
        );
        let roots = vec!["meshes/landscape".to_string()];

        let baseline = crate::relocation::build_relocation_member_set_with_target_store_uncached(&roots, &source, &store, &Default::default());

        let mut first = crate::relocation::build_relocation_member_set_with_target_store(&roots, &source, &store, &Default::default());
        assert_eq!(first.members, baseline.members);
        assert_eq!(first.mesh_only_members, baseline.mesh_only_members);
        assert_eq!(first.warnings, baseline.warnings);
        first.members.insert("materials/per-run-decal.bgsm".to_string());
        let second = crate::relocation::build_relocation_member_set_with_target_store(&roots, &source, &store, &Default::default());
        assert!(first.members.contains(valid_mesh));
        assert!(first.members.contains(malformed_mesh));
        assert!(second.members.contains(valid_mesh));
        assert!(second.members.contains(malformed_mesh));
        assert!(!second.members.contains("materials/per-run-decal.bgsm"));
        assert!(!Arc::ptr_eq(&first.nif_dependencies, &second.nif_dependencies));
        assert_eq!(second.nif_dependencies.get(&source_valid).unwrap().materials, ["materials/before.bgsm"]);
        assert!(second.nif_dependencies.get(&source_malformed).is_none());
        assert_eq!(second.nif_dependencies.counts(), (2, 0));
        write_valid_nif(&source_valid, "Materials/AfterLongerName.bgsm");
        assert_eq!(second.nif_dependencies.get(&source_valid).unwrap().materials, ["materials/afterlongername.bgsm"]);
        assert_eq!(second.nif_dependencies.counts(), (3, 1));
        let stats = store.stats();
        assert_eq!(stats.relocation_preparations, 1);
        assert_eq!(stats.relocation_cache_hits, 1);

        drop(first);
        drop(second);
        let third = crate::relocation::build_relocation_member_set_with_target_store(&roots, &source, &store, &Default::default());
        assert!(third.members.contains(valid_mesh));
        let stats = store.stats();
        assert_eq!(stats.relocation_preparations, 2);
        assert_eq!(stats.relocation_cache_hits, 1);
    }

    #[test]
    fn the_store_fingerprint_follows_the_asset_set() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("a_d.dds");
        let empty = test_store(tmp.path(), HashMap::new()).fingerprint();
        let one = test_store(tmp.path(), [("textures/a_d.dds".to_string(), file.clone())].into()).fingerprint();
        assert_ne!(empty, one);
        let other = test_store(tmp.path(), [("textures/a_d.dds".to_string(), file)].into()).fingerprint();
        assert_eq!(one, other, "it depends on the set, not on the store");
    }
}

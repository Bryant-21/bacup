//! Paths are relative to a Data folder, use backslashes (`Meshes\Weapons\X.nif`) and compare case-insensitively.

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, SystemTime};

pub const SCAN_ROOTS: [&str; 5] = ["Meshes", "Textures", "Materials", "Interface", "Sound"];
const LIST_LIMIT: usize = 100_000;

pub fn kind_extensions(kind: &str) -> &'static [&'static str] {
    match kind {
        "nif" => &[".nif"],
        "texture" => &[".dds"],
        "material" => &[".bgsm", ".bgem"],
        "swf" => &[".swf"],
        "sound" => &[".wav", ".xwm", ".fuz"],
        _ => &[],
    }
}

pub fn kind_root(kind: &str) -> Option<&'static str> {
    match kind {
        "nif" => Some("Meshes"),
        "texture" => Some("Textures"),
        "material" => Some("Materials"),
        "swf" => Some("Interface"),
        "sound" => Some("Sound"),
        _ => None,
    }
}

pub fn normalize(path: &str) -> String {
    path.replace('/', "\\").trim_matches('\\').to_string()
}

fn root_prefix(root: &str) -> String {
    if root.is_empty() { String::new() } else { format!("{root}\\") }
}

fn starts_with_folded(text: &str, prefix: &str) -> bool {
    text.to_lowercase().starts_with(&prefix.to_lowercase())
}

/// The browser's Data-relative path as the schema stores it (without the root folder if `strip_root`).
pub fn to_stored_path(full: &str, root: &str, strip_root: bool) -> String {
    let full = normalize(full);
    let prefix = root_prefix(root);
    if strip_root && !prefix.is_empty() && starts_with_folded(&full, &prefix) {
        return full.chars().skip(prefix.chars().count()).collect();
    }
    full
}

/// Inverse of `to_stored_path`.
pub fn to_full_path(stored: &str, root: &str, strip_root: bool) -> String {
    let stored = normalize(stored);
    let prefix = root_prefix(root);
    if strip_root && !prefix.is_empty() && !stored.is_empty() && !starts_with_folded(&stored, &prefix) {
        return prefix + &stored;
    }
    stored
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssetFile {
    pub path: String,
    pub source: String,
}

pub type ArchiveLister = dyn Fn(&Path) -> Option<Vec<String>> + Send + Sync;

fn default_lister(archive: &Path) -> Option<Vec<String>> {
    bsarchive_native::list_archive_files(archive).ok()
}

type SubmitKey = (&'static str, PathBuf, String, u128);

#[derive(Default)]
struct State {
    loose: BTreeMap<(PathBuf, String), Vec<String>>,
    // Insertion order decides which archive a duplicated path is attributed to.
    archives: Vec<(PathBuf, PathBuf, Vec<String>)>,
    submitted: HashSet<SubmitKey>,
}

struct Shared {
    state: Mutex<State>,
    version: AtomicUsize,
    pending: Mutex<usize>,
    idle: Condvar,
}

/// Files under search roots: `<root>/<Meshes|Textures|...>` loose, plus BA2s sitting in each root.
pub struct AssetSource {
    roots: Vec<PathBuf>,
    lister: Arc<ArchiveLister>,
    shared: Arc<Shared>,
}

impl Default for AssetSource {
    fn default() -> Self {
        Self::new(std::iter::empty::<PathBuf>())
    }
}

impl AssetSource {
    pub fn new<I, P>(roots: I) -> Self
    where
        I: IntoIterator<Item = P>,
        P: AsRef<Path>,
    {
        Self::with_lister(roots, Arc::new(default_lister))
    }

    pub fn with_lister<I, P>(roots: I, lister: Arc<ArchiveLister>) -> Self
    where
        I: IntoIterator<Item = P>,
        P: AsRef<Path>,
    {
        let mut source = Self {
            roots: Vec::new(),
            lister,
            shared: Arc::new(Shared {
                state: Mutex::new(State::default()),
                version: AtomicUsize::new(0),
                pending: Mutex::new(0),
                idle: Condvar::new(),
            }),
        };
        source.set_roots(roots);
        source
    }

    pub fn set_roots<I, P>(&mut self, roots: I)
    where
        I: IntoIterator<Item = P>,
        P: AsRef<Path>,
    {
        let mut seen = HashSet::new();
        let mut unique = Vec::new();
        for root in roots {
            let root = root.as_ref();
            if root.as_os_str().is_empty() || !root.is_dir() {
                continue;
            }
            let resolved = fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
            if seen.insert(resolved.to_string_lossy().to_lowercase()) {
                unique.push(root.to_path_buf());
            }
        }
        self.roots = unique;
        self.shared.version.fetch_add(1, Ordering::SeqCst);
    }

    pub fn roots(&self) -> &[PathBuf] {
        &self.roots
    }

    /// Bumps whenever a listing lands or the roots change; callers cache derived views on it.
    pub fn version(&self) -> usize {
        self.shared.version.load(Ordering::SeqCst)
    }

    pub fn label(root: &Path) -> String {
        root.file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| root.to_string_lossy().into_owned())
    }

    fn subdirs(root: &str) -> Vec<String> {
        if root.is_empty() { SCAN_ROOTS.iter().map(|s| s.to_string()).collect() } else { vec![root.to_string()] }
    }

    fn submit(&self, key: SubmitKey, work: impl FnOnce() + Send + 'static) {
        if !self.shared.state.lock().unwrap().submitted.insert(key) {
            return;
        }
        *self.shared.pending.lock().unwrap() += 1;
        let shared = self.shared.clone();
        thread::spawn(move || {
            work();
            *shared.pending.lock().unwrap() -= 1;
            shared.idle.notify_all();
        });
    }

    /// Begin listing what `root` (a Data subfolder, "" for all) needs; call again to pick up new roots.
    pub fn start(&self, root: &str) {
        for folder in &self.roots {
            for sub in Self::subdirs(root) {
                let key = ("loose", folder.clone(), sub.to_lowercase(), 0);
                let (shared, folder) = (self.shared.clone(), folder.clone());
                self.submit(key, move || scan_loose(&shared, &folder, &sub));
            }
            let Ok(entries) = fs::read_dir(folder) else { continue };
            let mut archives: Vec<PathBuf> = entries
                .flatten()
                .map(|entry| entry.path())
                .filter(|path| path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("ba2")) && path.is_file())
                .collect();
            archives.sort();
            for archive in archives {
                let Ok(modified) = fs::metadata(&archive).and_then(|meta| meta.modified()) else { continue };
                let stamp = modified.duration_since(SystemTime::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
                let key = ("ba2", archive.clone(), String::new(), stamp);
                let (shared, lister, folder) = (self.shared.clone(), self.lister.clone(), folder.clone());
                self.submit(key, move || {
                    let names = lister(&archive).unwrap_or_default();
                    let names = names.iter().map(|name| normalize(name)).collect();
                    shared.state.lock().unwrap().archives.push((folder, archive, names));
                    shared.version.fetch_add(1, Ordering::SeqCst);
                });
            }
        }
    }

    pub fn loading(&self) -> bool {
        *self.shared.pending.lock().unwrap() > 0
    }

    /// Blocks until every started listing has landed; false on timeout.
    pub fn wait(&self, timeout: Duration) -> bool {
        let guard = self.shared.pending.lock().unwrap();
        let (_guard, result) = self.shared.idle.wait_timeout_while(guard, timeout, |pending| *pending > 0).unwrap();
        !result.timed_out()
    }

    /// Files listed so far matching `kind` under `root`, loose before archived, unique by path.
    pub fn snapshot(&self, kind: &str, root: &str) -> Vec<AssetFile> {
        let extensions = kind_extensions(kind);
        let prefix = root_prefix(root).to_lowercase();
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        let mut take = |paths: &[String], source: &str| {
            for path in paths {
                let folded = path.to_lowercase();
                if !prefix.is_empty() && !folded.starts_with(&prefix) {
                    continue;
                }
                if !extensions.is_empty() && !extensions.iter().any(|ext| folded.ends_with(ext)) {
                    continue;
                }
                if seen.insert(folded) {
                    out.push(AssetFile { path: path.clone(), source: source.to_string() });
                }
            }
        };
        let state = self.shared.state.lock().unwrap();
        for folder in &self.roots {
            for sub in Self::subdirs(root) {
                if let Some(paths) = state.loose.get(&(folder.clone(), sub.to_lowercase())) {
                    take(paths, &Self::label(folder));
                }
            }
        }
        for (folder, archive, names) in &state.archives {
            if self.roots.contains(folder) {
                take(names, &archive.file_name().unwrap_or_default().to_string_lossy());
            }
        }
        drop(state);
        out.sort_by_cached_key(|item| item.path.to_lowercase());
        out
    }

    pub fn exists(&self, stored: &str, kind: &str, root: &str, strip_root: bool) -> bool {
        let wanted = to_full_path(stored, root, strip_root).to_lowercase();
        self.snapshot(kind, root).iter().any(|item| item.path.to_lowercase() == wanted)
    }
}

fn scan_loose(shared: &Shared, folder: &Path, sub: &str) {
    let mut found = Vec::new();
    let mut stack = vec![folder.join(sub)];
    'walk: while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else { continue };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if let Ok(relative) = path.strip_prefix(folder) {
                found.push(normalize(&relative.to_string_lossy()));
                if found.len() > LIST_LIMIT * 5 {
                    break 'walk;
                }
            }
        }
    }
    shared.state.lock().unwrap().loose.insert((folder.to_path_buf(), sub.to_lowercase()), found);
    shared.version.fetch_add(1, Ordering::SeqCst);
}

/// Nested `{folder: {...}}` of the directories holding the paths.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct FolderTree {
    pub children: BTreeMap<String, FolderTree>,
}

pub fn folder_tree<'a>(paths: impl IntoIterator<Item = &'a str>) -> FolderTree {
    let mut tree = FolderTree::default();
    for path in paths {
        let mut parts: Vec<&str> = path.split('\\').collect();
        parts.pop();
        let mut node = &mut tree;
        for part in parts {
            node = node.children.entry(part.to_string()).or_default();
        }
    }
    tree
}

pub fn filter_files<'a>(files: &'a [AssetFile], folder: &str, needle: &str) -> Vec<&'a AssetFile> {
    let prefix = root_prefix(folder).to_lowercase();
    let needle = needle.to_lowercase();
    let words: Vec<&str> = needle.split_whitespace().collect();
    files
        .iter()
        .filter(|file| {
            let folded = file.path.to_lowercase();
            folded.starts_with(&prefix) && words.iter().all(|word| folded.contains(word))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn touch(path: &Path) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, b"x").unwrap();
    }

    struct Fixture {
        dir: PathBuf,
        plugin_dir: PathBuf,
        data: PathBuf,
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }

    fn fixture(tag: &str) -> Fixture {
        let dir = std::env::temp_dir().join(format!("catalog_assets_{tag}_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let (plugin_dir, data) = (dir.join("mod"), dir.join("Data"));
        touch(&plugin_dir.join("Meshes/Weapons/Gun.nif"));
        touch(&plugin_dir.join("Meshes/Weapons/readme.txt"));
        touch(&plugin_dir.join("Textures/a/tex.dds"));
        touch(&data.join("Meshes/weapons/gun.nif"));
        touch(&data.join("Meshes/Armor/Vest.nif"));
        touch(&data.join("Interface/Menu.swf"));
        touch(&data.join("Sound/fx/boom.wav"));
        touch(&data.join("Materials/m.bgsm"));
        fs::write(data.join("Fallout4 - Meshes.ba2"), b"BTDX").unwrap();
        touch(&dir.join("elsewhere/Meshes/Hidden.nif"));
        Fixture { dir, plugin_dir, data }
    }

    fn make(fix: &Fixture, listing: Option<HashMap<String, Vec<String>>>) -> (AssetSource, Arc<Mutex<Vec<PathBuf>>>) {
        let names = listing.unwrap_or_else(|| {
            let mut map = HashMap::new();
            map.insert(
                "Fallout4 - Meshes.ba2".to_string(),
                ["meshes/Creatures/Mole.nif", "Meshes/Armor/vest.nif", "textures/x.dds"].map(String::from).to_vec(),
            );
            map
        });
        let calls = Arc::new(Mutex::new(Vec::new()));
        let seen = calls.clone();
        let lister: Arc<ArchiveLister> = Arc::new(move |path: &Path| {
            seen.lock().unwrap().push(path.to_path_buf());
            names.get(path.file_name().unwrap().to_str().unwrap()).cloned()
        });
        (AssetSource::with_lister([&fix.plugin_dir, &fix.data], lister), calls)
    }

    fn listed(source: &AssetSource, kind: &str, root: &str) -> Vec<AssetFile> {
        source.start(root);
        assert!(source.wait(Duration::from_secs(30)));
        source.snapshot(kind, root)
    }

    fn paths(files: &[AssetFile]) -> Vec<String> {
        files.iter().map(|f| f.path.clone()).collect()
    }

    fn folded_set(files: &[AssetFile]) -> HashSet<String> {
        files.iter().map(|f| f.path.to_lowercase()).collect()
    }

    #[test]
    fn nif_listing_merges_loose_roots_and_archives_without_duplicates() {
        let fix = fixture("nif");
        let (source, _) = make(&fix, None);
        let files = listed(&source, "nif", "Meshes");
        let by_path: HashMap<String, String> =
            files.iter().map(|f| (f.path.to_lowercase(), f.source.clone())).collect();
        let expected: HashSet<String> =
            ["meshes\\weapons\\gun.nif", "meshes\\armor\\vest.nif", "meshes\\creatures\\mole.nif"]
                .map(String::from)
                .into();
        assert_eq!(by_path.keys().cloned().collect::<HashSet<_>>(), expected);
        assert_eq!(files.len(), 3);
        assert_eq!(by_path["meshes\\weapons\\gun.nif"], "mod");
        assert_eq!(by_path["meshes\\armor\\vest.nif"], "Data");
        assert_eq!(by_path["meshes\\creatures\\mole.nif"], "Fallout4 - Meshes.ba2");
    }

    #[test]
    fn kinds_filter_by_extension() {
        let fix = fixture("kinds");
        let (source, _) = make(&fix, None);
        assert_eq!(paths(&listed(&source, "swf", "Interface")), ["Interface\\Menu.swf"]);
        assert_eq!(paths(&listed(&source, "sound", "Sound")), ["Sound\\fx\\boom.wav"]);
        assert_eq!(paths(&listed(&source, "material", "Materials")), ["Materials\\m.bgsm"]);
        let textures: HashSet<String> = paths(&listed(&source, "texture", "Textures")).into_iter().collect();
        assert_eq!(textures, ["Textures\\a\\tex.dds", "textures\\x.dds"].map(String::from).into());
        let everything = folded_set(&listed(&source, "any", ""));
        assert!(everything.contains("meshes\\weapons\\readme.txt") && everything.contains("interface\\menu.swf"));
    }

    #[test]
    fn archives_are_listed_once_per_mtime() {
        let fix = fixture("once");
        let (source, calls) = make(&fix, None);
        listed(&source, "nif", "Meshes");
        listed(&source, "texture", "Textures");
        assert_eq!(calls.lock().unwrap().len(), 1);
    }

    #[test]
    fn unlistable_archive_never_raises_and_loose_files_still_land() {
        let fix = fixture("empty");
        let (source, _) = make(&fix, Some(HashMap::new()));
        let found = folded_set(&listed(&source, "nif", "Meshes"));
        assert_eq!(found, ["meshes\\weapons\\gun.nif", "meshes\\armor\\vest.nif"].map(String::from).into());
    }

    #[test]
    fn exists_ignores_case_and_slash_style_and_strip_root() {
        let fix = fixture("exists");
        let (source, _) = make(&fix, None);
        listed(&source, "nif", "Meshes");
        assert!(source.exists("weapons/GUN.nif", "nif", "Meshes", true));
        assert!(source.exists("MESHES/armor/vest.NIF", "nif", "Meshes", false));
        assert!(!source.exists("weapons/none.nif", "nif", "Meshes", true));
    }

    #[test]
    fn path_conversion_round_trip() {
        assert_eq!(to_stored_path("Meshes\\A\\b.nif", "Meshes", true), "A\\b.nif");
        assert_eq!(to_stored_path("meshes/A/b.nif", "Meshes", true), "A\\b.nif");
        assert_eq!(to_stored_path("Meshes\\A\\b.nif", "Meshes", false), "Meshes\\A\\b.nif");
        assert_eq!(to_stored_path("Sound\\a.wav", "Meshes", true), "Sound\\a.wav");
        assert_eq!(to_full_path("A/b.nif", "Meshes", true), "Meshes\\A\\b.nif");
        assert_eq!(to_full_path("Meshes\\A\\b.nif", "Meshes", true), "Meshes\\A\\b.nif");
        assert_eq!(to_full_path("A\\b.nif", "", true), "A\\b.nif");
        assert_eq!(to_full_path("", "Meshes", true), "");
    }

    #[test]
    fn folder_tree_and_filter() {
        let file = |path: &str, source: &str| AssetFile { path: path.into(), source: source.into() };
        let files = [file("Meshes\\A\\x.nif", "s"), file("Meshes\\A\\B\\y.nif", "s"), file("Meshes\\C\\z.nif", "t")];
        let tree = folder_tree(files.iter().map(|f| f.path.as_str()));
        assert_eq!(tree.children.len(), 1);
        let meshes = &tree.children["Meshes"];
        assert_eq!(meshes.children.keys().collect::<Vec<_>>(), ["A", "C"]);
        assert_eq!(meshes.children["A"].children.keys().collect::<Vec<_>>(), ["B"]);
        assert!(meshes.children["C"].children.is_empty() && meshes.children["A"].children["B"].children.is_empty());
        let shown = |folder, needle| {
            filter_files(&files, folder, needle).iter().map(|f| f.path.clone()).collect::<Vec<_>>()
        };
        assert_eq!(shown("meshes\\a", ""), ["Meshes\\A\\x.nif", "Meshes\\A\\B\\y.nif"]);
        assert_eq!(shown("", "b y"), ["Meshes\\A\\B\\y.nif"]);
    }
}

use conv_core::error::ConversionError;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock, RwLock};
use std::time::SystemTime;

use nif_core_native::model::{NifFile, ReferencedAssetPaths};
pub use materials_native::texture_paths::{normalize_rel, read_material_texture_paths};
pub(crate) use materials_native::texture_paths::normalize_texture_member;

#[cfg(test)]
mod texture_sets;

#[derive(Clone, Debug)]
struct NifDependencyEntry {
    len: u64,
    modified: Option<SystemTime>,
    refs: Arc<OnceLock<Option<ReferencedAssetPaths>>>,
}

#[derive(Debug, Default)]
pub struct NifDependencyCache {
    entries: RwLock<HashMap<PathBuf, NifDependencyEntry>>,
    requests: AtomicU64,
    loads: AtomicU64,
}

impl NifDependencyCache {
    pub(crate) fn fork(&self) -> Self {
        let entries = self
            .entries
            .read()
            .map(|entries| entries.clone())
            .unwrap_or_default();
        Self {
            entries: RwLock::new(entries),
            requests: AtomicU64::new(0),
            loads: AtomicU64::new(0),
        }
    }

    pub fn get(&self, path: &Path) -> Option<ReferencedAssetPaths> {
        let len = source_vfs::len(path).ok()?;
        let modified = source_vfs::modified(path).ok();
        self.requests.fetch_add(1, Ordering::Relaxed);
        let key = if cfg!(windows) {
            PathBuf::from(path.to_string_lossy().replace('\\', "/").to_lowercase())
        } else {
            path.to_path_buf()
        };
        let matches =
            |entry: &&NifDependencyEntry| entry.len == len && entry.modified == modified;
        let cached = self
            .entries
            .read()
            .unwrap()
            .get(&key)
            .filter(matches)
            .map(|entry| Arc::clone(&entry.refs));
        let refs = cached.unwrap_or_else(|| {
            let mut entries = self.entries.write().unwrap();
            if let Some(entry) = entries.get(&key).filter(matches) {
                return Arc::clone(&entry.refs);
            }
            let refs = Arc::new(OnceLock::new());
            entries.insert(
                key,
                NifDependencyEntry {
                    len,
                    modified,
                    refs: Arc::clone(&refs),
                },
            );
            refs
        });
        refs.get_or_init(|| {
            self.loads.fetch_add(1, Ordering::Relaxed);
            NifFile::load_referenced_asset_paths(path).ok()
        })
        .clone()
    }

    pub fn counts(&self) -> (u64, u64) {
        (
            self.requests.load(Ordering::Relaxed),
            self.loads.load(Ordering::Relaxed),
        )
    }
}



fn normalize_material_member(path: &str) -> String {
    let n = normalize_rel(path);
    if n.is_empty() || n.starts_with("materials/") {
        n
    } else {
        format!("materials/{n}")
    }
}

/// Normalized rel-paths of the FO76 meshes under the configured roots whose identical rel-path also exists under `fo4_dir`. Case-insensitive.
pub fn collect_colliding_meshes(
    mesh_roots: &[String],
    fo76_dir: &Path,
    fo4_dir: &Path,
) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for root in mesh_roots {
        let root_norm = normalize_rel(root);
        let fo76_root = fo76_dir.join(root_norm.replace('/', std::path::MAIN_SEPARATOR_STR));
        if !source_vfs::is_dir(&fo76_root) {
            continue;
        }
        for entry in walkdir(&fo76_root) {
            if !source_vfs::is_file(&entry) {
                continue;
            }
            let Ok(rel) = entry.strip_prefix(fo76_dir) else {
                continue;
            };
            let key = normalize_rel(&rel.to_string_lossy());
            if !key.ends_with(".nif") || seen.contains(&key) {
                continue;
            }
            let fo4_twin = fo4_dir.join(key.replace('/', std::path::MAIN_SEPARATOR_STR));
            if source_vfs::is_file(&fo4_twin) {
                seen.insert(key.clone());
                out.push(key);
            }
        }
    }
    out
}

fn collect_source_meshes(mesh_roots: &[String], fo76_dir: &Path) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for root in mesh_roots {
        let root_norm = normalize_rel(root);
        let fo76_root = fo76_dir.join(root_norm.replace('/', std::path::MAIN_SEPARATOR_STR));
        if !source_vfs::is_dir(&fo76_root) {
            continue;
        }
        for entry in walkdir(&fo76_root) {
            if !source_vfs::is_file(&entry) {
                continue;
            }
            let Ok(rel) = entry.strip_prefix(fo76_dir) else {
                continue;
            };
            let key = normalize_rel(&rel.to_string_lossy());
            if key.ends_with(".nif") && seen.insert(key.clone()) {
                out.push(key);
            }
        }
    }
    out
}

/// [`walkdir`] on the worker pool, sorted by path, for the full `Textures`/`Meshes` trees.
fn walk_files_parallel(root: &Path) -> Vec<std::path::PathBuf> {
    if source_vfs::is_mounted(root) {
        let mut files = source_vfs::walk_files(root);
        files.sort_unstable();
        return files;
    }
    let mut files = crate::filesystem::walk_parallel(root, |entry| {
        // Followed symlinks report their target's type; a broken one is an `Err` and is skipped.
        let is_file = |entry: &ignore::DirEntry| entry.depth() > 0 && entry.file_type().is_some_and(|kind| !kind.is_dir());
        std::ops::ControlFlow::Continue(entry.ok().filter(is_file).map(ignore::DirEntry::into_path))
    });
    files.sort_unstable();
    files
}

fn walkdir(root: &Path) -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(rd) = source_vfs::read_dir(&dir) else {
            continue;
        };
        for p in rd {
            if source_vfs::is_dir(&p) {
                stack.push(p);
            } else {
                out.push(p);
            }
        }
    }
    out
}


/// Inserts `<namespace>/` after the top-level data-root segment and keeps the remainder's casing.
pub fn insert_namespace_after_root(rel_path: &str, namespace: &str) -> String {
    let p = rel_path.replace('\\', "/");
    let p = p.trim_start_matches('/');
    match p.split_once('/') {
        Some((root, rest)) => format!("{root}/{namespace}/{rest}"),
        None => format!("{namespace}/{p}"),
    }
}

/// The normalized relocation-member key for a phase entry's `source_path` (absolute under `source_dir`, or already
/// data-relative). A file from another root (a user mod's folder) is keyed from its asset-root segment, so a mod's
/// replacement lands where the base conversion put the original.
pub fn member_key_for_source_path(source_path: &str, source_dir: &Path) -> String {
    let rel = match Path::new(source_path).strip_prefix(source_dir) {
        Ok(r) => r.to_string_lossy().to_string(),
        Err(_) => source_path.to_string(),
    };
    let key = normalize_rel(&rel);
    let absolute = key.starts_with('/') || key.as_bytes().get(1) == Some(&b':') || Path::new(&rel).is_absolute();
    if !absolute {
        return key;
    }
    let mut at = 0;
    for segment in key.split('/') {
        if matches!(segment, "textures" | "meshes" | "materials") {
            return key[at..].to_owned();
        }
        at += segment.len() + 1;
    }
    key
}

/// Takes injected loaders so tests need no NIFs on disk. Returns the colliding meshes plus every texture and material they
/// reach (the NIF's texture slots and external materials, plus one hop into each material).
pub fn build_relocation_member_set_inner(
    colliding_meshes: &[String],
    load_nif_deps: &dyn Fn(&str) -> Option<ReferencedAssetPaths>,
    load_material_textures: &dyn Fn(&str) -> Vec<String>,
) -> HashSet<String> {
    build_relocation_member_set_from_loaders(
        colliding_meshes,
        &[load_nif_deps],
        load_material_textures,
    )
}

pub fn build_relocation_member_set_from_loaders(
    colliding_meshes: &[String],
    load_nif_deps: &[&dyn Fn(&str) -> Option<ReferencedAssetPaths>],
    load_material_textures: &dyn Fn(&str) -> Vec<String>,
) -> HashSet<String> {
    build_relocation_member_set_from_loaders_with_related_nifs(
        colliding_meshes,
        &[],
        load_nif_deps,
        load_material_textures,
    )
}

fn build_relocation_member_set_from_loaders_with_related_nifs(
    colliding_meshes: &[String],
    related_meshes: &[String],
    load_nif_deps: &[&dyn Fn(&str) -> Option<ReferencedAssetPaths>],
    load_material_textures: &dyn Fn(&str) -> Vec<String>,
) -> HashSet<String> {
    let mut members: HashSet<String> = HashSet::new();
    let mut material_queue: Vec<String> = Vec::new();
    let mut materials_seen: HashSet<String> = HashSet::new();

    for mesh in colliding_meshes {
        let key = normalize_rel(mesh);
        if !members.insert(key.clone()) {
            continue;
        }
        for loader in load_nif_deps {
            if let Some(refs) = loader(&key) {
                for t in refs.textures {
                    let tk = normalize_texture_member(&t);
                    if !tk.is_empty() {
                        members.insert(tk);
                    }
                }
                for m in refs.materials {
                    let mk = normalize_material_member(&m);
                    if mk.is_empty() {
                        continue;
                    }
                    members.insert(mk.clone());
                    if materials_seen.insert(mk.clone()) {
                        material_queue.push(mk);
                    }
                }
            }
        }
    }
    close_material_texture_members(&mut members, &mut material_queue, load_material_textures);
    expand_members_with_related_nifs(
        &mut members,
        related_meshes,
        load_nif_deps,
        load_material_textures,
    );
    // Materials never namespace a shared cubemap slot, so a relocated cubemap would land where nothing samples it.
    // FO76-only ones must ship at their own path.
    members.retain(|member| !is_target_cubemap_path(member));
    members
}

fn close_material_texture_members(
    members: &mut HashSet<String>,
    material_queue: &mut Vec<String>,
    load_material_textures: &dyn Fn(&str) -> Vec<String>,
) {
    while let Some(mat) = material_queue.pop() {
        let texture_source_mat = material_texture_source_member(&mat);
        for t in load_material_textures(&texture_source_mat) {
            let tk = normalize_texture_member(&t);
            if !tk.is_empty() {
                members.insert(tk);
            }
        }
    }
}

fn expand_members_with_related_nifs(
    members: &mut HashSet<String>,
    related_meshes: &[String],
    load_nif_deps: &[&dyn Fn(&str) -> Option<ReferencedAssetPaths>],
    load_material_textures: &dyn Fn(&str) -> Vec<String>,
) {
    let mut cached_refs: Vec<(Vec<String>, Vec<String>)> = Vec::new();
    for mesh in related_meshes {
        let mut textures = Vec::new();
        let mut materials = Vec::new();
        for loader in load_nif_deps {
            if let Some(refs) = loader(mesh) {
                textures.extend(
                    refs.textures
                        .into_iter()
                        .map(|t| normalize_texture_member(&t)),
                );
                materials.extend(
                    refs.materials
                        .into_iter()
                        .map(|m| normalize_material_member(&m)),
                );
            }
        }
        if !textures.is_empty() || !materials.is_empty() {
            cached_refs.push((textures, materials));
        }
    }

    loop {
        let mut changed = false;
        let mut material_queue = Vec::new();
        for (textures, materials) in &cached_refs {
            let touches_relocated_member = textures.iter().any(|t| members.contains(t))
                || materials.iter().any(|m| members.contains(m));
            if !touches_relocated_member {
                continue;
            }
            for texture in textures {
                if !texture.is_empty() && members.insert(texture.clone()) {
                    changed = true;
                }
            }
            for material in materials {
                if material.is_empty() {
                    continue;
                }
                if members.insert(material.clone()) {
                    changed = true;
                    material_queue.push(material.clone());
                }
            }
        }
        close_material_texture_members(members, &mut material_queue, load_material_textures);
        if !changed {
            break;
        }
    }
}

fn material_texture_source_member(material_member: &str) -> String {
    crate::material_source_overrides::material_source_overrides()
        .get(material_member)
        .cloned()
        .unwrap_or_else(|| material_member.to_owned())
}

#[derive(Debug, Default)]
pub struct RelocationBuildResult {
    pub members: HashSet<String>,
    /// Subset of `members` relocated for geometry and collision only; their material and texture slots stay on shared paths.
    pub mesh_only_members: HashSet<String>,
    pub warnings: Vec<String>,
    pub nif_dependencies: Arc<NifDependencyCache>,
    pub(crate) preparation: Option<Arc<RelocationPreparation>>,
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub(crate) struct RelocationPreparationKey {
    source_dir: PathBuf,
    mesh_roots: Vec<String>,
}

impl RelocationPreparationKey {
    fn new(source_dir: &Path, mesh_roots: &[String]) -> Self {
        Self {
            source_dir: source_dir.to_path_buf(),
            mesh_roots: mesh_roots.to_vec(),
        }
    }
}

#[derive(Debug)]
pub(crate) struct RelocationPreparation {
    members: HashSet<String>,
    mesh_only_members: HashSet<String>,
    warnings: Vec<String>,
    nif_dependencies: Arc<NifDependencyCache>,
}

impl RelocationPreparation {
    fn from_run_result(result: RelocationBuildResult) -> Self {
        Self {
            members: result.members,
            mesh_only_members: result.mesh_only_members,
            warnings: result.warnings,
            nif_dependencies: result.nif_dependencies,
        }
    }

    fn into_run_result(preparation: Arc<Self>) -> RelocationBuildResult {
        RelocationBuildResult {
            members: preparation.members.clone(),
            mesh_only_members: preparation.mesh_only_members.clone(),
            warnings: preparation.warnings.clone(),
            nif_dependencies: Arc::new(preparation.nif_dependencies.fork()),
            preparation: Some(preparation),
        }
    }
}

pub fn build_relocation_member_set(
    mesh_roots: &[String],
    fo76_dir: &Path,
    fo4_dir: &Path,
    swapped: &SwappedModels,
) -> RelocationBuildResult {
    let mut warnings = Vec::new();
    let nif_dependencies = Arc::new(NifDependencyCache::default());
    let any_root_present = mesh_roots.iter().any(|r| {
        source_vfs::is_dir(&fo4_dir
            .join(normalize_rel(r).replace('/', std::path::MAIN_SEPARATOR_STR)))
    });
    if !any_root_present {
        warnings.push(format!(
            "relocation: no configured mesh root present under FO4 extracted dir {} — \
             collision detection disabled; FO76 landscape may clobber FO4 base. \
             Extract FO4 meshes or set FO4_EXTRACTED_DIR.",
            fo4_dir.display()
        ));
    }
    let mut meshes = collect_colliding_meshes(mesh_roots, fo76_dir, fo4_dir);
    append_existing_forced_meshes(
        &mut meshes,
        FO76_FO4_DEFAULT_RELOCATION_MESH_PATHS,
        fo76_dir,
    );
    let source = fo76_dir.to_path_buf();
    let source_refs = Arc::clone(&nif_dependencies);
    let load_source_nif = move |rel: &str| -> Option<ReferencedAssetPaths> {
        let abs = source.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR));
        source_refs.get(&abs)
    };
    let target = fo4_dir.to_path_buf();
    let target_refs = Arc::clone(&nif_dependencies);
    let load_target_nif = move |rel: &str| -> Option<ReferencedAssetPaths> {
        let abs = target.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR));
        target_refs.get(&abs)
    };
    let source2 = fo76_dir.to_path_buf();
    let load_mat = move |rel: &str| -> Vec<String> {
        let abs = source2.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR));
        read_material_texture_paths(&abs)
    };
    append_swap_mismatched_meshes(&mut meshes, swapped, &load_source_nif, &load_target_nif);
    let nif_loaders: [&dyn Fn(&str) -> Option<ReferencedAssetPaths>; 2] =
        [&load_source_nif, &load_target_nif];
    let related_meshes = collect_source_meshes(mesh_roots, fo76_dir);
    let mut members = build_relocation_member_set_from_loaders_with_related_nifs(
        &meshes,
        &related_meshes,
        &nif_loaders,
        &load_mat,
    );
    append_existing_forced_materials(
        &mut members,
        FO76_FO4_DEFAULT_RELOCATION_MATERIAL_PATHS,
        fo76_dir,
        &load_mat,
    );
    let mesh_only_members = add_mesh_only_members(
        &mut members,
        FO76_FO4_COLLISION_ONLY_RELOCATION_MESH_PATHS,
        fo76_dir,
    );
    RelocationBuildResult {
        members,
        mesh_only_members,
        warnings,
        nif_dependencies,
        preparation: None,
    }
}

pub fn build_relocation_member_set_with_target_store(
    mesh_roots: &[String],
    fo76_dir: &Path,
    target_store: &crate::target_assets::TargetAssetStore,
    swapped: &SwappedModels,
) -> RelocationBuildResult {
    let key = RelocationPreparationKey::new(fo76_dir, mesh_roots);
    let preparation = target_store.relocation_preparation(key, || {
        RelocationPreparation::from_run_result(
            build_relocation_member_set_with_target_store_uncached(
                mesh_roots,
                fo76_dir,
                target_store,
                swapped,
            ),
        )
    });
    RelocationPreparation::into_run_result(preparation)
}

pub(crate) fn build_relocation_member_set_with_target_store_uncached(
    mesh_roots: &[String],
    fo76_dir: &Path,
    target_store: &crate::target_assets::TargetAssetStore,
    swapped: &SwappedModels,
) -> RelocationBuildResult {
    let nif_dependencies = Arc::new(NifDependencyCache::default());
    let source_meshes = collect_source_meshes(mesh_roots, fo76_dir);
    let mut meshes: Vec<String> = source_meshes
        .iter()
        .filter(|mesh| target_store.has_asset(mesh))
        .cloned()
        .collect();
    append_existing_forced_meshes(
        &mut meshes,
        FO76_FO4_DEFAULT_RELOCATION_MESH_PATHS,
        fo76_dir,
    );

    let source = fo76_dir.to_path_buf();
    let source_refs = Arc::clone(&nif_dependencies);
    let load_source_nif = move |rel: &str| -> Option<ReferencedAssetPaths> {
        let abs = source.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR));
        source_refs.get(&abs)
    };
    let load_target_nif = |rel: &str| -> Option<ReferencedAssetPaths> {
        if !target_store.has_asset(rel) {
            return None;
        }
        let mut refs = ReferencedAssetPaths::default();
        for dependency in target_store.dependencies_for(rel).iter() {
            if dependency.starts_with("materials/") {
                refs.materials.push(dependency.clone());
                refs.textures.extend(
                    target_store
                        .dependencies_for(dependency)
                        .iter()
                        .filter(|path| path.starts_with("textures/"))
                        .cloned(),
                );
            } else if dependency.starts_with("textures/") {
                refs.textures.push(dependency.clone());
            }
        }
        Some(refs)
    };
    append_swap_mismatched_meshes(&mut meshes, swapped, &load_source_nif, &load_target_nif);
    let source_materials = fo76_dir.to_path_buf();
    let load_material = move |rel: &str| -> Vec<String> {
        let abs = source_materials.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR));
        read_material_texture_paths(&abs)
    };
    let nif_loaders: [&dyn Fn(&str) -> Option<ReferencedAssetPaths>; 2] =
        [&load_source_nif, &load_target_nif];
    let mut members = build_relocation_member_set_from_loaders_with_related_nifs(
        &meshes,
        &source_meshes,
        &nif_loaders,
        &load_material,
    );
    append_existing_forced_materials(
        &mut members,
        FO76_FO4_DEFAULT_RELOCATION_MATERIAL_PATHS,
        fo76_dir,
        &load_material,
    );
    let mesh_only_members = add_mesh_only_members(
        &mut members,
        FO76_FO4_COLLISION_ONLY_RELOCATION_MESH_PATHS,
        fo76_dir,
    );
    RelocationBuildResult {
        members,
        mesh_only_members,
        warnings: target_store.warnings().to_vec(),
        nif_dependencies,
        preparation: None,
    }
}

/// A source material can name a texture only the target game ships. Nothing is written for it under the namespace, so the slot
/// has to keep the shared path. An `_s` map counts as the source's when it ships the `_r` or `_l` it is baked from.
pub fn drop_target_only_textures(members: &mut HashSet<String>, source_dir: &Path, target_has: impl Fn(&str) -> bool) {
    let ships = |member: &str| source_vfs::is_file(&source_dir.join(member.replace('/', std::path::MAIN_SEPARATOR_STR)));
    members.retain(|member| {
        !member.starts_with("textures/")
            || ships(member)
            || member.strip_suffix("_s.dds").is_some_and(|stem| ships(&format!("{stem}_r.dds")) || ships(&format!("{stem}_l.dds")))
            || !target_has(member)
    });
}

pub fn extend_with_changed_decal_assets(
    members: &mut HashSet<String>,
    decal_materials: &[String],
    source_dir: &Path,
    target_dir: &Path,
) -> Vec<String> {
    extend_with_changed_decal_assets_inner(members, decal_materials, source_dir, |member| {
        let path = target_dir.join(member.replace('/', std::path::MAIN_SEPARATOR_STR));
        Ok(source_vfs::is_file(&path).then_some(path))
    })
}

pub fn extend_with_changed_decal_assets_from_target_store(
    members: &mut HashSet<String>,
    decal_materials: &[String],
    source_dir: &Path,
    target_store: &crate::target_assets::TargetAssetStore,
) -> Vec<String> {
    extend_with_changed_decal_assets_inner(members, decal_materials, source_dir, |member| {
        Ok(target_store.resolve(member))
    })
}

/// Source textures the target game also ships at the same path with different bytes. The texture phase skips such a path as
/// base-owned, so a record naming it would load the target game's file; relocating keeps both.
pub fn extend_with_changed_textures(
    members: &mut HashSet<String>,
    textures: &[String],
    source_dir: &Path,
    target_dir: &Path,
) -> Vec<String> {
    extend_with_changed_textures_inner(members, textures, source_dir, |member| {
        let path = target_dir.join(member.replace('/', std::path::MAIN_SEPARATOR_STR));
        Ok(source_vfs::is_file(&path).then_some(path))
    })
}

pub fn extend_with_changed_textures_from_target_store(
    members: &mut HashSet<String>,
    textures: &[String],
    source_dir: &Path,
    target_store: &crate::target_assets::TargetAssetStore,
) -> Vec<String> {
    extend_with_changed_textures_inner(members, textures, source_dir, |member| {
        Ok(target_store.resolve(member))
    })
}

/// `textures/…` member keys of every DDS under `source_dir`.
pub fn source_textures(source_dir: &Path) -> Vec<String> {
    walk_files_parallel(&source_dir.join("textures"))
        .into_iter()
        .filter_map(|path| path.strip_prefix(source_dir).ok().map(|rel| rel.to_string_lossy().replace('\\', "/").to_ascii_lowercase()))
        .filter(|key| key.ends_with(".dds"))
        .collect()
}

/// FNV/FO3 textures at a path FO4 also ships with other art: a mod file there would replace FO4's for all FO4 content, so
/// they move under the namespace. A texture counts as FO4's when any source install's payload matches (same art, other DDS
/// header). The primary install's copy is the one shipped.
pub fn extend_with_changed_legacy_textures(
    members: &mut HashSet<String>,
    textures: &[String],
    source_dirs: &[&Path],
    target_store: Option<&crate::target_assets::TargetAssetStore>,
    target_dir: Option<&Path>,
) -> Vec<String> {
    extend_with_changed_textures_matching(members, textures, source_dirs, dds_art_is_identical, |member| match (target_store, target_dir) {
        (Some(store), _) if store.has_asset(member) => Ok(store.resolve(member)),
        (Some(_), _) => Ok(None),
        (None, Some(dir)) => {
            let path = dir.join(member.replace('/', std::path::MAIN_SEPARATOR_STR));
            Ok(source_vfs::is_file(&path).then_some(path))
        }
        (None, None) => Ok(None),
    })
}

fn extend_with_changed_textures_inner(
    members: &mut HashSet<String>,
    textures: &[String],
    source_dir: &Path,
    target_path: impl FnMut(&str) -> Result<Option<std::path::PathBuf>, ConversionError>,
) -> Vec<String> {
    extend_with_changed_textures_matching(members, textures, &[source_dir], files_are_identical, target_path)
}

fn extend_with_changed_textures_matching(
    members: &mut HashSet<String>,
    textures: &[String],
    source_dirs: &[&Path],
    identical: fn(&Path, &Path) -> bool,
    mut target_path: impl FnMut(&str) -> Result<Option<std::path::PathBuf>, ConversionError>,
) -> Vec<String> {
    let mut warnings = Vec::new();
    for texture in textures {
        let texture = normalize_texture_member(texture);
        if texture.is_empty() {
            continue;
        }
        let relative = texture.replace('/', std::path::MAIN_SEPARATOR_STR);
        if !source_dirs.first().is_some_and(|dir| source_vfs::is_file(&dir.join(&relative))) {
            continue;
        }
        match target_path(&texture) {
            Ok(Some(target_texture))
                if !source_dirs
                    .iter()
                    .map(|dir| dir.join(&relative))
                    .any(|source| source_vfs::is_file(&source) && identical(&source, &target_texture)) =>
            {
                members.insert(texture);
            }
            Ok(_) => {}
            Err(error) => warnings.push(format!("relocation: compare {texture}: {error}")),
        }
    }
    warnings
}

/// The target game's shared environment cubemaps: a source cube written over one changes how every vanilla item reflects.
pub fn is_target_cubemap_path(path: &str) -> bool {
    path.replace('\\', "/")
        .to_ascii_lowercase()
        .starts_with("textures/shared/cubemaps/")
}

/// FO4 meshes whose script plays a NiControllerSequence by name that the FO76 mesh lacks (FO76 has only behavior-graph `PlayAnim01/02`).
const KEEP_FO4_MESHES: &[&str] = &["meshes/interiors/industrial/doors/securitybarbase01.nif"];

/// For the FO76 native assets mode "replace FO4's matching materials": every FO76 material and texture FO4 also ships is written
/// over FO4's file, except the textures of FO4-era leftover materials. Relocation members, paths under `overwrite_prefixes` and
/// target cubemaps never join the set. `dual` members (decal and LUT members) are written at both paths, so they stay eligible
/// and pull in no FO4 mesh. An FO4 mesh with inline texture slots (`BSShaderTextureSet`) keeps feeding its own FO4 textures to a
/// replaced material, so it joins the set when any material or inline texture it names does, unless it is in [`KEEP_FO4_MESHES`].
pub fn build_native_overwrite_set(
    source_dir: &Path,
    members: &HashSet<String>,
    dual: &HashSet<String>,
    target_has: &dyn Fn(&str) -> bool,
    target_nif_refs: &dyn Fn(&str) -> Option<ReferencedAssetPaths>,
    overwrite_prefixes: &[String],
) -> HashSet<String> {
    let eligible = |key: &str| {
        !key.is_empty()
            && !is_target_cubemap_path(key)
            && (!members.contains(key) || dual.contains(key))
            && !materials_native::convert::path_is_base_overwrite_allowed(key, overwrite_prefixes)
            && target_has(key)
    };
    let mut set = HashSet::new();
    let mut leftover_textures = HashSet::new();
    let mut stack = vec![source_dir.join("Materials")];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = source_vfs::read_dir(&dir) else {
            continue;
        };
        for path in entries {
            if source_vfs::is_dir(&path) {
                stack.push(path);
                continue;
            }
            let is_material = path
                .extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| {
                    ext.eq_ignore_ascii_case("bgsm") || ext.eq_ignore_ascii_case("bgem")
                });
            let Ok(rel) = path.strip_prefix(source_dir) else {
                continue;
            };
            let material = normalize_material_member(&rel.to_string_lossy());
            if !is_material || !eligible(&material) {
                continue;
            }
            let Ok(bytes) = source_vfs::read(&path) else {
                continue;
            };
            // An FO4-era leftover stays FO4's own, for the BGSM v22+ upgrade to make PBR.
            if materials_native::bgsm::parse(&bytes)
                .is_ok_and(|data| materials_native::bgsm::has_legacy_smoothspec(&data))
            {
                leftover_textures.extend(
                    materials_native::convert::authored_material_texture_paths(&bytes)
                        .iter()
                        .map(|texture| normalize_texture_member(texture)),
                );
                continue;
            }
            for texture in materials_native::convert::authored_material_texture_paths(&bytes) {
                let texture = normalize_texture_member(&texture);
                if eligible(&texture) {
                    set.insert(texture);
                }
            }
            set.insert(material);
        }
    }
    // Records (TXST, EYES, HDPT) and runtime-composited heads name textures no FO76 material does.
    for path in walk_files_parallel(&source_dir.join("Textures")) {
        let Ok(rel) = path.strip_prefix(source_dir) else {
            continue;
        };
        let texture = normalize_rel(&rel.to_string_lossy());
        if texture.ends_with(".dds") && !leftover_textures.contains(&texture) && eligible(&texture) {
            set.insert(texture);
        }
    }
    let mut meshes = Vec::new();
    for path in walk_files_parallel(&source_dir.join("Meshes")) {
        let is_nif = path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("nif"));
        let Ok(rel) = path.strip_prefix(source_dir) else {
            continue;
        };
        let mesh = normalize_rel(&rel.to_string_lossy());
        if !is_nif || KEEP_FO4_MESHES.contains(&mesh.as_str()) || !eligible(&mesh) {
            continue;
        }
        let Some(refs) = target_nif_refs(&mesh) else {
            continue;
        };
        let replaced = |key: String| set.contains(&key) && !dual.contains(&key);
        if !refs.textures.is_empty()
            && (refs.materials.iter().any(|path| replaced(normalize_material_member(path)))
                || refs.textures.iter().any(|path| replaced(normalize_texture_member(path))))
        {
            meshes.push(mesh);
        }
    }
    set.extend(meshes);
    set
}

fn extend_with_changed_decal_assets_inner(
    members: &mut HashSet<String>,
    decal_materials: &[String],
    source_dir: &Path,
    mut target_path: impl FnMut(&str) -> Result<Option<std::path::PathBuf>, ConversionError>,
) -> Vec<String> {
    let mut warnings = Vec::new();
    for material in decal_materials {
        let material = normalize_material_member(material);
        if material.is_empty() {
            continue;
        }
        let source_material = source_dir.join(material.replace('/', std::path::MAIN_SEPARATOR_STR));
        if !source_vfs::is_file(&source_material) || is_legacy_material(&source_material) {
            continue;
        }

        let target_material = match target_path(&material) {
            Ok(path) => path,
            Err(error) => {
                warnings.push(format!("relocation: compare {material}: {error}"));
                continue;
            }
        };
        let material_differs = target_material
            .as_deref()
            .is_some_and(|target| !files_are_identical(&source_material, target));

        let mut changed_textures = Vec::new();
        for texture in read_material_texture_paths(&source_material) {
            let source_texture =
                source_dir.join(texture.replace('/', std::path::MAIN_SEPARATOR_STR));
            if !source_vfs::is_file(&source_texture) {
                continue;
            }
            match target_path(&texture) {
                Ok(Some(target_texture))
                    if !files_are_identical(&source_texture, &target_texture) =>
                {
                    changed_textures.push(texture);
                }
                Ok(_) => {}
                Err(error) => {
                    warnings.push(format!("relocation: compare {texture}: {error}"));
                }
            }
        }

        if target_material.is_some() && (material_differs || !changed_textures.is_empty()) {
            members.insert(material);
        }
        members.extend(changed_textures);
    }
    warnings
}

/// An FO4-era leftover stays FO4's own (see `build_native_overwrite_set`): relocating it would swap FO4's file for the FO76 copy.
fn is_legacy_material(path: &Path) -> bool {
    source_vfs::read(path).is_ok_and(|bytes| {
        materials_native::bgsm::parse(&bytes)
            .is_ok_and(|data| materials_native::bgsm::has_legacy_smoothspec(&data))
    })
}

fn files_are_identical(left: &Path, right: &Path) -> bool {
    let (Ok(left_len), Ok(right_len)) = (source_vfs::len(left), source_vfs::len(right)) else {
        return false;
    };
    if left_len != right_len {
        return false;
    }
    match (source_vfs::read(left), source_vfs::read(right)) {
        (Ok(left), Ok(right)) => left == right,
        _ => false,
    }
}

/// DDS files with the same dimensions, pixel format and payload; the rest of the header varies by exporter.
fn dds_art_is_identical(left: &Path, right: &Path) -> bool {
    const HEADER: usize = 128;
    match (source_vfs::read(left), source_vfs::read(right)) {
        (Ok(left), Ok(right)) if left.len() >= HEADER && right.len() >= HEADER => {
            left[12..20] == right[12..20] && left[76..108] == right[76..108] && left[HEADER..] == right[HEADER..]
        }
        (Ok(left), Ok(right)) => left == right,
        _ => false,
    }
}

/// Default landscape collision roots when pair config leaves them empty.
pub const FO76_FO4_DEFAULT_RELOCATION_MESH_ROOTS: &[&str] = &["meshes/landscape"];
/// FO4 ships Skyrim's sky cloud meshes at the same paths but altered (`CloudDistant01.nif` has vertex alpha at 255 and
/// `Vertex_Alpha`/`Use_Falloff`/`Soft_Effect` cleared, so the largest cloud card drew as a hard-edged polygon). Skyrim's own
/// copies ship under the namespace.
pub const SKYRIMSE_FO4_DEFAULT_RELOCATION_MESH_ROOTS: &[&str] = &["meshes/landscape", "meshes/sky"];

/// Specific FO76 to FO4 same-path assets that must relocate even outside the broad landscape collision root.
pub const FO76_FO4_DEFAULT_RELOCATION_MESH_PATHS: &[&str] = &[
    "meshes/architecture/buildings/hightech/lobby/hitextintwalltoptrimblong01.nif",
    "meshes/dlc06/setdressing/vaultworkshop/dlc06vaultsafetyposter07.nif",
    "meshes/dlc06/setdressing/vaultworkshop/dlc06vaultsafetyposter11.nif",
    "meshes/effects/fxbitsleavesfromtreetops.nif",
    "meshes/effects/fxbitsleaveswind01.nif",
    "meshes/interiors/redrocket/redr_smbldg01_pumpmeterfree01.nif",
    "meshes/interiors/redrocket/redr_smbldg01_pumpmeterfree02.nif",
    // Under "replace FO4 materials" FO76's copy overwrote FO4's and turned the door around.
    "meshes/interiors/vault/doors/vltgeardoor/vltgeardoor01.nif",
    // FO76's copy adds a second collision body (a `rampdummy` ramp) at the end of the stairs.
    "meshes/interiors/vault/doors/vltgeardoor/vltgeardoorstairs01.nif",
    "meshes/props/newspaper02.nif",
    "meshes/setdressing/acducts/acductmed2way02.nif",
    // FO76 and FO4 share this path but use different poster atlases.
    "meshes/setdressing/signage/advertsposter03.nif",
    // Shares a material with flagwallminutemen01 below. Relocating only the wall namespaced the shared material while this
    // mesh kept colliding with FO4 base (see `flagpole_shares_relocated_material_with_flagwall`).
    "meshes/setdressing/minutemen/flagpoleminutemen02.nif",
    "meshes/setdressing/minutemen/flagwallminutemen01.nif",
    "meshes/setdressing/metalbarrel/metalbarrel01staticfiregrating.nif",
    "meshes/vehicles/automotive/busschool01empty.nif",
    // Signs, posters, papers and boxcars whose text or picture differs between the games (Boston in FO4, Appalachia in FO76).
    // Every shared model naming one of those materials is here: one left out would keep FO4's picture.
    "meshes/architecture/airport/airportsign01.nif",
    "meshes/dlc05/setdressing/workshop/boxcars/dlc05_boxcar_03a.nif",
    "meshes/dlc05/setdressing/workshop/boxcars/dlc05_boxcar_03b.nif",
    "meshes/dlc05/setdressing/workshop/boxcars/dlc05_boxcar_03c.nif",
    "meshes/dlc05/setdressing/workshop/boxcars/dlc05_boxcar_03d.nif",
    "meshes/dlc05/setdressing/workshop/boxcars/dlc05_boxcar_door01.nif",
    "meshes/dlc05/setdressing/workshop/boxcars/dlc05_boxcarmid_01a.nif",
    "meshes/dlc05/setdressing/workshop/boxcars/dlc05_boxcarmid_01b.nif",
    "meshes/dlc05/setdressing/workshop/boxcars/dlc05_boxcarmid_01c.nif",
    "meshes/dlc05/setdressing/workshop/boxcars/dlc05_boxcarmid_01d.nif",
    "meshes/dlc05/setdressing/workshop/boxcars/dlc05_boxcarmid_02a.nif",
    "meshes/dlc05/setdressing/workshop/boxcars/dlc05_boxcarmid_02b.nif",
    "meshes/dlc05/setdressing/workshop/boxcars/dlc05_boxcarmid_02c.nif",
    "meshes/dlc05/setdressing/workshop/boxcars/dlc05_boxcarmid_02d.nif",
    "meshes/dlc05/setdressing/workshop/posterframes/dlc05_posteraframe01.nif",
    "meshes/dlc05/setdressing/workshop/posterframes/dlc05_posteraframe02.nif",
    "meshes/dlc05/setdressing/workshop/posterframes/dlc05_posteraframe03.nif",
    "meshes/dlc05/setdressing/workshop/posterframes/dlc05_posteraframe04.nif",
    "meshes/dlc05/setdressing/workshop/posterframes/dlc05_posteraframe05.nif",
    "meshes/dlc05/setdressing/workshop/posterframes/dlc05_posteraframe06.nif",
    "meshes/dlc05/setdressing/workshop/posterframes/dlc05_posterbframe01.nif",
    "meshes/dlc05/setdressing/workshop/posterframes/dlc05_posterbframe02.nif",
    "meshes/dlc05/setdressing/workshop/posterframes/dlc05_posterbframe03.nif",
    "meshes/dlc05/setdressing/workshop/posterframes/dlc05_posterbframe04.nif",
    "meshes/dlc05/setdressing/workshop/posterframes/dlc05_posterbframe05.nif",
    "meshes/dlc05/setdressing/workshop/posterframes/dlc05_posterbframe06.nif",
    "meshes/props/newspaperlowpoly.nif",
    "meshes/setdressing/playerhouseclutterclean/newspaperclean01.nif",
    "meshes/setdressing/railroad/rrboxcar01.nif",
    "meshes/setdressing/railroad/rrboxcardoor01.nif",
    "meshes/setdressing/signage/advertsposter01.nif",
    "meshes/setdressing/signage/advertsposter02.nif",
    "meshes/setdressing/signage/advertsposter04.nif",
    "meshes/setdressing/signage/advertsposter05.nif",
    "meshes/setdressing/signage/advertsposter06.nif",
    "meshes/setdressing/signage/billboardbldgverticalsm01.nif",
    "meshes/setdressing/signage/billboardbldgverticalsm02.nif",
    "meshes/setdressing/signage/signclutterf01b.nif",
    "meshes/setdressing/signage/signclutterg01c.nif",
    "meshes/setdressing/signage/signclutterg01d.nif",
    "meshes/setdressing/signage/signclutterk05.nif",
    "meshes/setdressing/signage/signclutterk06.nif",
    "meshes/setdressing/signage/signclutterk07.nif",
    "meshes/setdressing/signage/signclutterk08.nif",
];

/// FO76 to FO4 same-path meshes whose FO4 copy has no collision object while FO76's does, so falling through to the FO4 mesh
/// leaves them walk-through, or has one that is wrong for FO76's places. They relocate for geometry and collision only.
/// `collision_only_relocation_list_matches_real_data` keeps the list in sync with the extracted data.
pub const FO76_FO4_COLLISION_ONLY_RELOCATION_MESH_PATHS: &[&str] = &[
    "meshes/animobjects/holotape01.nif",
    "meshes/architecture/buildings/decokit/decomaina1x1windroofend01.nif",
    "meshes/architecture/buildings/hightech/extensions/hitextextacorneb01.nif",
    "meshes/architecture/buildings/hightech/extensions/hitextextacornebshort01.nif",
    "meshes/architecture/buildings/hightech/extensions/hitextextacornebwindowa01.nif",
    "meshes/architecture/buildings/hightech/lobby/hitextintlobbyatop02.nif",
    "meshes/architecture/buildings/hightech/lobby/hitextintlobbyatopcornera01.nif",
    "meshes/architecture/buildings/hightech/lobby/hitextintlobbyatopcornerb01.nif",
    "meshes/architecture/buildings/hightech/lobby/hitextintlobbyatoplong02.nif",
    "meshes/architecture/buildings/hightech/lobby/hitextlobbyalongbottomplate01.nif",
    "meshes/architecture/buildings/hightech/lobby/hitextlobbyrailingundecornerin02.nif",
    "meshes/architecture/buildings/hightech/lobby/hitextlobbyrailingunderlong01.nif",
    "meshes/architecture/buildings/hightech/skin/hitextacaplongtop01.nif",
    "meshes/architecture/buildings/hightech/skin/hitextacornercwindowe01.nif",
    "meshes/architecture/buildings/hightech/skin/hitextawallcornerd01.nif",
    "meshes/architecture/buildings/hightech/skin/hitextawallinshort01.nif",
    "meshes/architecture/buildings/hightech/skin/hitextawallinshortcorner01.nif",
    "meshes/architecture/buildings/hightech/skin/hitextawallinshorthalf01.nif",
    "meshes/architecture/buildings/hightech/skin/hitextawallinshortlong01.nif",
    "meshes/architecture/buildings/hightech/skin/hitextawalltrimend01.nif",
    "meshes/architecture/buildings/hightech/skin/hitextawindowa01intwin.nif",
    "meshes/architecture/buildings/hightech/skin/hitextawindowatalllong01.nif",
    "meshes/architecture/buildings/hightech/skin/hitextawindowbtalllong02.nif",
    "meshes/architecture/buildings/hightech/skin/hitextawindowc01intwin.nif",
    "meshes/architecture/buildings/hightech/skin/hitextbcornerdtall01.nif",
    "meshes/architecture/buildings/hightech/skin/hitextcwindowa01.nif",
    "meshes/architecture/buildings/residential/res01moderndormer01.nif",
    "meshes/architecture/buildings/residential/res01moderndormer01rr.nif",
    "meshes/architecture/ecdowns/ecdstandsunder01.nif",
    "meshes/architecture/parkinggarage/pgarageouttrim1x1cor01.nif",
    "meshes/architecture/parkinggarage/pgarageouttrim1x1str01.nif",
    "meshes/architecture/parkinggarage/pgarageouttrim1x2str01.nif",
    "meshes/architecture/parkinggarage/pgarageouttrim2x2cor01.nif",
    "meshes/interiors/building/brick/big_wallkit/bldbrickbgwallscktimid01.nif",
    "meshes/interiors/building/brick/med_wallkit/bldbrickmdwallbothole09.nif",
    "meshes/interiors/building/concrete/big_wallkit/bldconcbgwallscktimid01.nif",
    "meshes/interiors/building/concrete/med_wallkit/bldconcmdwallbothole09.nif",
    "meshes/interiors/building/concrete/small_floorceilkit/bldconcsmflrplatholepipe01.nif",
    "meshes/interiors/building/deco/big_wallkit/blddecobgwallscktimid01.nif",
    "meshes/interiors/building/deco/med_wallkit/blddecomdwallbothole09.nif",
    "meshes/interiors/building/wlp/med_wallkit/bldwlpmdwallcorner04.nif",
    "meshes/interiors/building/woodb/big_wallkit/bldwoodbbgwallscktimid01.nif",
    "meshes/interiors/building/woodp/med_wallkit/bldwoodpmdwallmusmuralpillar02.nif",
    "meshes/interiors/concrete/brick/stadium/concbrckbgwall01.nif",
    "meshes/interiors/hightech/lgrooms/hitlgrmbotwallcurve01.nif",
    "meshes/interiors/hightech/lgrooms/hitlgrmmid02corout02.nif",
    "meshes/interiors/hightech/lgrooms/hitlgrmmid02corout03.nif",
    "meshes/interiors/hightech/lgrooms/hitlgrmmid04corout04.nif",
    "meshes/interiors/hightech/lgrooms/hitlgrmtopcorout02.nif",
    "meshes/interiors/hightech/lgrooms/hitlgrmtopcorout03.nif",
    "meshes/interiors/hightech/lgrooms/hitlgrmtopcorout04.nif",
    "meshes/interiors/industrial/bldshellout/indbldshelloutcutbase01.nif",
    "meshes/interiors/industrial/catwalks/indcatcap01.nif",
    "meshes/interiors/industrial/framecat/indframecat256x256emptyshapethick02.nif",
    "meshes/interiors/redrocket/redrextrooftrim2way02.nif",
    "meshes/interiors/vault/catwalk/vltcatwalkrailsidehalfendr01.nif",
    "meshes/interiors/vault/ceilings/vltceilingarchendmid01.nif",
    "meshes/interiors/vault/ceilings/vltceilingarchhalfr01.nif",
    "meshes/interiors/vault/ceilings/vltceilingtrim01.nif",
    "meshes/interiors/vault/freewall/vltcorinfree01.nif",
    "meshes/interiors/vault/hallres/vlthallresdoortalltop01.nif",
    "meshes/interiors/vault/setdressing/vltac01.nif",
    "meshes/interiors/vault/setdressing/vltcoolantpipes01.nif",
    "meshes/loadscreenart/creatureradstag.nif",
    "meshes/props/hightech/hightechlight01.nif",
    "meshes/props/hightech/hightechlight01broken.nif",
    "meshes/props/hightech/hightechlight02.nif",
    "meshes/props/hightech/hightechlight02broken.nif",
    "meshes/props/hightech/hightechpendum01.nif",
    "meshes/props/hightech/hightechpendum01broken.nif",
    "meshes/props/hightech/hightechpendumrod01.nif",
    "meshes/props/hightech/hightechpendumrodcap01.nif",
    "meshes/props/lab/animmicroscope.nif",
    "meshes/setdressing/acducts/acductlgsplit01.nif",
    "meshes/setdressing/acducts/acductmedend03.nif",
    // FO4's board is a solid box that hides whatever is pinned to it from the crosshair; FO76's has a recessed panel.
    "meshes/setdressing/building/bulletinboard01.nif",
    "meshes/setdressing/corpses/corpsemolerat01.nif",
    "meshes/setdressing/corpses/corpseyaoguai01.nif",
    "meshes/setdressing/flag/flagpolenoflag.nif",
    "meshes/setdressing/greebs/diamondroofgreebpower01.nif",
    "meshes/setdressing/greebs/diamondroofgreebpower02.nif",
    "meshes/setdressing/greebs/diamondroofgreebpower03.nif",
    "meshes/setdressing/greebs/diamondroofgreebpower04.nif",
    "meshes/setdressing/greebs/diamondroofgreebpower05.nif",
    "meshes/setdressing/lightfixtures/flourescentlightbulboff.nif",
    "meshes/setdressing/lightfixtures/lightfixture02on.nif",
    "meshes/setdressing/loadscreens/radiotower01ls.nif",
    "meshes/setdressing/metalfurniture/metalshelf01_broken04.nif",
    "meshes/setdressing/playerhouse_ruin/playerhouse_ruin_curtainrod01.nif",
    "meshes/setdressing/playerhouse_ruin/playerhouse_ruin_curtainrod02.nif",
    "meshes/setdressing/playerhouse_ruin/playerhouse_ruin_curtainrod03.nif",
    "meshes/setdressing/playerhouse_ruin/playerhouse_ruin_curtainrod04.nif",
    "meshes/setdressing/rubble/extrubble_bricks_clump01.nif",
    "meshes/setdressing/streetlamps/coloniallampwall01.nif",
    "meshes/setdressing/utilitypoles/utilitywallmount01.nif",
    "meshes/setdressing/utilitypoles/utilitywallmount02.nif",
];

/// Data-relative subtrees where FO76's remastered assets overwrite FO4's at the shared path instead of being skipped as
/// base-owned. Relocation namespaces under `FO76\` and only affects converted FO76 records, but an entry here changes how the
/// kit looks everywhere in the game: list only kits FO76 re-authored that map cleanly onto FO4 paths. `weapons/handmade` is
/// FO4's pipe-weapon kit: all its FO76 materials collide 1:1 with FO4 paths, and every texture they reference is FO76-unique
/// or collides inside the same subtree.
pub const FO76_FO4_DEFAULT_BASE_OVERWRITE_PREFIXES: &[&str] =
    &["materials/weapons/handmade/", "textures/weapons/handmade/"];

pub const FO76_FO4_DEFAULT_RELOCATION_MATERIAL_PATHS: &[&str] = &[
    "materials/interiors/vault/vltconduitsvents01.bgsm",
    "materials/interiors/vault/vltutilpipes01.bgsm",
    "materials/landscape/roads/roadrailings01.bgsm",
    // The same pictures where only a material swap names them.
    "materials/dlc05/setdressing/workshop/dlc05_glowposter03.bgsm",
    "materials/dlc05/setdressing/workshop/dlc05_glowposter04.bgsm",
    "materials/setdressing/railroad/boxcar02orange.bgsm",
    "materials/setdressing/railroad/boxcar02orangealpha.bgsm",
    "materials/setdressing/railroad/boxcardecals01orange.bgsm",
    "materials/setdressing/signage/advertsposters03.bgsm",
    "materials/setdressing/signage/advertsposters04.bgsm",
    "materials/setdressing/signage/billboardslrgtall_reportred01.bgsm",
    "materials/setdressing/signage/billboardsmtallbaseball01.bgsm",
    "materials/setdressing/signage/billboardsmtallbaseball02.bgsm",
    "materials/setdressing/signage/billboardsmtallblank01.bgsm",
    "materials/setdressing/signage/billboardsmtallblastradiusl.bgsm",
    "materials/setdressing/signage/billboardsmtallbostonbugle.bgsm",
    "materials/setdressing/signage/billboardsmtallgalaxynews.bgsm",
    "materials/setdressing/signage/billboardsmtallgreytortoise.bgsm",
    "materials/setdressing/signage/billboardsmtalljukenjive.bgsm",
    "materials/setdressing/signage/billboardsmtallmaddengym.bgsm",
    "materials/setdressing/signage/billboardsmtallmassfusion.bgsm",
    "materials/setdressing/signage/billboardsmtallmiltongeneralhospital.bgsm",
    "materials/setdressing/signage/billboardsmtallnukacola06.bgsm",
    "materials/setdressing/signage/billboardsmtallnukacola07_2.bgsm",
    "materials/setdressing/signage/billboardsmtallslocumjoe01.bgsm",
];

/// Returns the meshes newly added. A mesh the closure already relocated in full stays a full member.
fn add_mesh_only_members(
    members: &mut HashSet<String>,
    mesh_only_meshes: &[&str],
    fo76_dir: &Path,
) -> HashSet<String> {
    let mut added = HashSet::new();
    for mesh in mesh_only_meshes {
        let key = normalize_rel(mesh);
        let source = fo76_dir.join(key.replace('/', std::path::MAIN_SEPARATOR_STR));
        if source_vfs::is_file(&source) && members.insert(key.clone()) {
            added.insert(key);
        }
    }
    added
}

fn append_existing_forced_meshes(
    meshes: &mut Vec<String>,
    forced_meshes: &[&str],
    fo76_dir: &Path,
) {
    let mut seen: HashSet<String> = meshes.iter().cloned().collect();
    for mesh in forced_meshes {
        let key = normalize_rel(mesh);
        if key.is_empty() || !key.ends_with(".nif") || !seen.insert(key.clone()) {
            continue;
        }
        let source = fo76_dir.join(key.replace('/', std::path::MAIN_SEPARATOR_STR));
        if source_vfs::is_file(&source) {
            meshes.push(key);
        }
    }
}

/// Models named by FO76 records that also carry a material swap (`MODL` + `MODS`), and the original material of every
/// FO76 `MSWP`.
#[derive(Debug, Default)]
pub struct SwappedModels {
    pub meshes: Vec<String>,
    pub originals: HashSet<String>,
}

/// A same-path mesh left as FO4's never matches an FO76 swap keyed on a material only FO76's copy names, so it relocates.
fn append_swap_mismatched_meshes(
    meshes: &mut Vec<String>,
    swapped: &SwappedModels,
    load_source_nif: &dyn Fn(&str) -> Option<ReferencedAssetPaths>,
    load_target_nif: &dyn Fn(&str) -> Option<ReferencedAssetPaths>,
) {
    let mut seen: HashSet<String> = meshes.iter().cloned().collect();
    for mesh in &swapped.meshes {
        if seen.contains(mesh) {
            continue;
        }
        let (Some(target), Some(source)) = (load_target_nif(mesh), load_source_nif(mesh)) else {
            continue;
        };
        let target_materials: HashSet<String> =
            target.materials.iter().map(|m| normalize_material_member(m)).collect();
        let mismatched = source.materials.iter().map(|m| normalize_material_member(m)).any(|m| {
            swapped.originals.contains(&m) && !target_materials.contains(&m)
        });
        if mismatched {
            seen.insert(mesh.clone());
            meshes.push(mesh.clone());
        }
    }
}

fn append_existing_forced_materials(
    members: &mut HashSet<String>,
    forced_materials: &[&str],
    fo76_dir: &Path,
    load_material_textures: &dyn Fn(&str) -> Vec<String>,
) {
    let mut material_queue = Vec::new();
    for material in forced_materials {
        let key = normalize_material_member(material);
        if key.is_empty() || !members.insert(key.clone()) {
            continue;
        }
        let source = fo76_dir.join(key.replace('/', std::path::MAIN_SEPARATOR_STR));
        if source_vfs::is_file(&source) {
            material_queue.push(key);
        } else {
            members.remove(&key);
        }
    }
    close_material_texture_members(members, &mut material_queue, load_material_textures);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn swap_keyed_on_a_material_fo4s_mesh_lacks_relocates_the_mesh() {
        let letter = "meshes/dlc05/marqueeletter.nif".to_string();
        let shared = "meshes/props/crate.nif".to_string();
        let refs = |materials: &[&str]| ReferencedAssetPaths {
            materials: materials.iter().map(|m| (*m).to_string()).collect(),
            ..Default::default()
        };
        let source = |mesh: &str| {
            Some(match mesh {
                "meshes/dlc05/marqueeletter.nif" => refs(&["Materials\\DLC05\\Char_Black_0.BGSM"]),
                _ => refs(&["Materials\\Props\\Crate.BGSM"]),
            })
        };
        let target = |mesh: &str| {
            Some(match mesh {
                "meshes/dlc05/marqueeletter.nif" => refs(&["materials/dlc05/char-black-0.bgem"]),
                _ => refs(&["materials/props/crate.bgsm"]),
            })
        };
        let swapped = SwappedModels {
            meshes: vec![letter.clone(), shared],
            originals: ["materials/dlc05/char_black_0.bgsm", "materials/props/crate.bgsm"]
                .map(String::from)
                .into(),
        };
        let mut meshes = Vec::new();
        append_swap_mismatched_meshes(&mut meshes, &swapped, &source, &target);
        assert_eq!(meshes, [letter]);
    }

    #[test]
    fn parallel_file_walk_matches_serial_walk() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        for dir in 0..5 {
            let directory = root.join(format!("Textures{dir}/Sub/.Hidden"));
            std::fs::create_dir_all(&directory).unwrap();
            std::fs::write(root.join(format!("Textures{dir}/A.DDS")), b"a").unwrap();
            std::fs::write(directory.join("b.dds"), b"b").unwrap();
        }
        std::fs::write(root.join(".gitignore"), "*\n").unwrap();
        let mut serial = walkdir(root);
        serial.sort_unstable();
        for threads in [1, 4] {
            let parallel = crate::worker_pool::install(Some(threads), || walk_files_parallel(root)).unwrap();
            assert_eq!(serial, parallel);
        }
        assert_eq!(serial.len(), 11);
    }

    #[test]
    fn dependency_metadata_is_shared_and_refreshes_after_source_overwrite() {
        use indexmap::IndexMap;
        use nif_core_native::model::NifValue;
        use rayon::prelude::*;
        let source = tempfile::tempdir().unwrap();
        let target = tempfile::tempdir().unwrap();
        let source_path = source.path().join("mesh.nif");
        let target_path = target.path().join("mesh.nif");
        let write = |path: &Path, material: &str| {
            let mut nif = NifFile::new("fo76");
            let mut fields = IndexMap::new();
            fields.insert("Name".into(), NifValue::String(material.into()));
            nif.add_block("BSLightingShaderProperty", Some(fields));
            nif.save(Some(path.to_path_buf())).unwrap();
        };
        write(&source_path, "Materials/Source.bgsm");
        write(&target_path, "Materials/Target.bgsm");
        let cache = NifDependencyCache::default();
        (0..32).into_par_iter().for_each(|_| {
            assert_eq!(
                cache.get(&source_path).unwrap().materials,
                ["materials/source.bgsm"]
            );
        });
        assert_eq!(cache.counts(), (32, 1));
        assert_eq!(
            cache.get(&target_path).unwrap().materials,
            ["materials/target.bgsm"]
        );
        assert_eq!(cache.counts(), (33, 2));
        write(&source_path, "Materials/UpdatedSourceLongerName.bgsm");
        assert_eq!(
            cache.get(&source_path).unwrap().materials,
            ["materials/updatedsourcelongername.bgsm"]
        );
        assert_eq!(cache.counts(), (34, 3));
    }

    fn touch(path: &Path) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, b"x").unwrap();
    }

    #[test]
    fn colliding_mesh_is_member_unique_mesh_is_not() {
        let tmp_guard = tempfile::tempdir().unwrap();
        let tmp = tmp_guard.path().to_path_buf();
        let fo76 = tmp.join("fo76");
        let fo4 = tmp.join("fo4");
        touch(&fo76.join("meshes/landscape/rocks/Rock01.nif"));
        touch(&fo4.join("Meshes/Landscape/Rocks/rock01.nif"));
        touch(&fo76.join("meshes/landscape/rocks/UniqueRock.nif"));
        // Outside the configured root, so ignored even though it collides.
        touch(&fo76.join("meshes/clutter/can01.nif"));
        touch(&fo4.join("meshes/clutter/can01.nif"));

        let members = collect_colliding_meshes(&["meshes/landscape".to_string()], &fo76, &fo4);

        let set: HashSet<String> = members.into_iter().collect();
        assert!(set.contains("meshes/landscape/rocks/rock01.nif"));
        assert!(!set.contains("meshes/landscape/rocks/uniquerock.nif"));
        assert!(!set.contains("meshes/clutter/can01.nif"));
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn a_texture_only_the_target_ships_keeps_its_shared_path() {
        let source = tempfile::tempdir().unwrap();
        touch(&source.path().join("textures/effects/both.dds"));
        touch(&source.path().join("textures/effects/baked_r.dds"));
        let mut members: HashSet<String> = [
            "textures/effects/both.dds",
            "textures/effects/target_only.dds",
            "textures/effects/baked_s.dds",
            "textures/effects/nowhere.dds",
            "materials/effects/target_only.bgem",
        ]
        .map(String::from)
        .into();
        drop_target_only_textures(&mut members, source.path(), |member| !member.contains("nowhere"));
        assert!(!members.contains("textures/effects/target_only.dds"));
        assert_eq!(members.len(), 4);
    }

    #[test]
    fn decal_assets_relocate_only_when_bytes_changed() {
        use materials_native::bgsm;

        let tmp_guard = tempfile::tempdir().unwrap();
        let tmp = tmp_guard.path().to_path_buf();
        let source = tmp.join("source");
        let target = tmp.join("target");
        let write = |root: &Path, rel: &str, bytes: &[u8]| {
            let path = root.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR));
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, bytes).unwrap();
        };
        let material_bytes = |diffuse: &str, normal: &str| {
            let mut data = bgsm::BgsmData::default();
            data.header.signature = bgsm::BGSM_SIGNATURE;
            data.header.version = 20;
            data.DiffuseTexture = diffuse.to_string();
            data.NormalTexture = normal.to_string();
            bgsm::write(&data)
        };

        let changed = "materials/dlc04/decals/parking.bgsm";
        let changed_diffuse = "textures/dlc04/decals/parking_d.dds";
        let changed_normal = "textures/dlc04/decals/parking_n.dds";
        let exact = "materials/decals/exact.bgsm";
        let exact_diffuse = "textures/decals/exact_d.dds";
        for root in [&source, &target] {
            write(
                root,
                changed,
                &material_bytes(changed_diffuse, changed_normal),
            );
            write(root, changed_normal, b"x");
            write(root, exact, &material_bytes(exact_diffuse, ""));
            write(root, exact_diffuse, b"same");
        }
        write(&source, changed_diffuse, b"fo76");
        write(&target, changed_diffuse, b"fo4");

        let mut members = HashSet::new();
        let warnings = extend_with_changed_decal_assets(
            &mut members,
            &[changed.to_string(), exact.to_string()],
            &source,
            &target,
        );

        assert!(warnings.is_empty());
        assert_eq!(
            members,
            HashSet::from([changed.to_string(), changed_diffuse.to_string()])
        );
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn legacy_sky_relocates_only_art_no_source_install_shares_with_the_target() {
        let tmp = tempfile::tempdir().unwrap();
        let (fnv, fo3, fo4) = (tmp.path().join("fnv"), tmp.path().join("fo3"), tmp.path().join("fo4"));
        let dds = |tag: u8, pixels: &[u8]| {
            let mut bytes = vec![0u8; 128];
            bytes[12..20].copy_from_slice(&[1, 0, 0, 0, 1, 0, 0, 0]);
            bytes[68] = tag;
            bytes.extend_from_slice(pixels);
            bytes
        };
        let write = |root: &Path, name: &str, bytes: Vec<u8>| {
            std::fs::create_dir_all(root.join("textures/sky")).unwrap();
            std::fs::write(root.join("textures/sky").join(name), bytes).unwrap();
        };
        write(&fo4, "cloud.dds", dds(4, b"fo4"));
        write(&fo3, "cloud.dds", dds(3, b"fo4"));
        write(&fnv, "cloud.dds", dds(0, b"fnv"));
        write(&fo4, "sun.dds", dds(4, b"fo4"));
        write(&fo3, "sun.dds", dds(0, b"fo3"));
        write(&fnv, "sun.dds", dds(0, b"fnv"));
        write(&fnv, "nv_only.dds", dds(0, b"fnv"));

        let mut members = HashSet::new();
        let warnings = extend_with_changed_legacy_textures(
            &mut members,
            &["Sky\\Cloud.dds".to_string(), "Sky\\Sun.dds".to_string(), "Sky\\NV_Only.dds".to_string()],
            &[fnv.as_path(), fo3.as_path()],
            None,
            Some(&fo4),
        );

        assert!(warnings.is_empty());
        assert_eq!(members, HashSet::from(["textures/sky/sun.dds".to_string()]));
    }

    #[test]
    fn imagespace_luts_relocate_only_when_the_target_ships_different_bytes() {
        let tmp_guard = tempfile::tempdir().unwrap();
        let tmp = tmp_guard.path().to_path_buf();
        let source = tmp.join("source");
        let target = tmp.join("target");
        let write = |root: &Path, rel: &str, bytes: &[u8]| {
            let path = root.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR));
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, bytes).unwrap();
        };
        write(&source, "textures/effects/luts/colorlut.dds", b"s-curve");
        write(&target, "textures/effects/luts/colorlut.dds", b"identity");
        write(&source, "textures/effects/luts/same.dds", b"same");
        write(&target, "textures/effects/luts/same.dds", b"same");
        write(&source, "textures/effects/luts/newlut_clear_day.dds", b"only source");

        let mut members = HashSet::new();
        let warnings = extend_with_changed_textures(
            &mut members,
            &[
                "Data\\Textures\\Effects\\LUTs\\ColorLUT.dds".to_string(),
                "Effects\\LUTs\\Same.dds".to_string(),
                "Effects\\LUTs\\newlut_clear_day.dds".to_string(),
                "Effects\\LUTs\\missing.dds".to_string(),
            ],
            &source,
            &target,
        );

        assert!(warnings.is_empty());
        assert_eq!(
            members,
            HashSet::from(["textures/effects/luts/colorlut.dds".to_string()])
        );
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn build_member_set_inner_closes_over_nif_and_material_deps() {
        use nif_core_native::model::ReferencedAssetPaths;
        let meshes = vec![
            "meshes/landscape/rock01.nif".to_string(),
            "meshes/interiors/redrocket/redr_smbldg01_pumpmeterfree01.nif".to_string(),
        ];

        let load_nif = |rel: &str| -> Option<ReferencedAssetPaths> {
            match rel {
                "meshes/landscape/rock01.nif" => Some(ReferencedAssetPaths {
                    textures: vec!["textures/landscape/rock01_d.dds".to_string()],
                    materials: vec!["materials/landscape/rock01.bgsm".to_string()],
                }),
                "meshes/interiors/redrocket/redr_smbldg01_pumpmeterfree01.nif" => {
                    Some(ReferencedAssetPaths {
                        textures: Vec::new(),
                        materials: vec![
                            "Materials\\Interiors\\RedRocket\\RedRPumps01.BGSM".to_string(),
                        ],
                    })
                }
                other => panic!("unexpected NIF lookup: {other}"),
            }
        };
        let load_mat = |rel: &str| -> Vec<String> {
            match rel {
                "materials/landscape/rock01.bgsm" => {
                    vec!["textures/landscape/rock01_n.dds".to_string()]
                }
                "materials/interiors/redrocket/redrpumps01.bgsm" => vec![
                    "Shared/Cubemaps/EyeCubeMap_MoreDots.dds".to_string(),
                    "Interiors/RedRocket/RedR_09_Pumps_01_d.dds".to_string(),
                    "Interiors/RedRocket/RedR_09_Pumps_01_n.dds".to_string(),
                    "Interiors/RedRocket/RedR_09_Pumps_01_r.dds".to_string(),
                    "Interiors/RedRocket/RedR_09_Pumps_01_l.dds".to_string(),
                ],
                other => panic!("unexpected material lookup: {other}"),
            }
        };

        let members = build_relocation_member_set_inner(&meshes, &load_nif, &load_mat);

        let mut got: Vec<_> = members.into_iter().collect();
        got.sort();
        assert_eq!(
            got,
            vec![
                "materials/interiors/redrocket/redrpumps01.bgsm".to_string(),
                "materials/landscape/rock01.bgsm".to_string(),
                "meshes/interiors/redrocket/redr_smbldg01_pumpmeterfree01.nif".to_string(),
                "meshes/landscape/rock01.nif".to_string(),
                "textures/interiors/redrocket/redr_09_pumps_01_d.dds".to_string(),
                "textures/interiors/redrocket/redr_09_pumps_01_l.dds".to_string(),
                "textures/interiors/redrocket/redr_09_pumps_01_n.dds".to_string(),
                "textures/interiors/redrocket/redr_09_pumps_01_r.dds".to_string(),
                "textures/landscape/rock01_d.dds".to_string(),
                "textures/landscape/rock01_n.dds".to_string(),
            ]
        );
    }

    #[test]
    fn build_member_set_merges_source_and_target_nif_deps_from_files() {
        use indexmap::IndexMap;
        use materials_native::bgsm;
        use nif_core_native::model::{NifValue, ReferencedAssetPaths};

        let tmp = tempfile::tempdir().unwrap();
        let fo76 = tmp.path().join("fo76");
        let fo4 = tmp.path().join("fo4");
        let mesh = "meshes/landscape/dirtcliffs/terrainshelfrocks01.nif";
        let native =
            |root: &Path, rel: &str| root.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR));
        for (root, material) in [
            (&fo76, "Materials/Landscape/Ground/ForestRocks01Decal.bgsm"),
            (&fo4, "Materials/Landscape/Ground/RootsEroded01Decal.bgsm"),
        ] {
            let path = native(root, mesh);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            let mut nif = NifFile::new("fo76");
            let mut fields = IndexMap::new();
            fields.insert("Name".into(), NifValue::String(material.into()));
            nif.add_block("BSLightingShaderProperty", Some(fields));
            nif.save(Some(path)).unwrap();
        }
        for (material, stem) in [
            (
                "materials/landscape/ground/forestrocks01decal.bgsm",
                "ForestRocks01",
            ),
            (
                "materials/landscape/ground/rootseroded01decal.bgsm",
                "RootsEroded01",
            ),
        ] {
            let mut data = bgsm::BgsmData::default();
            data.header.signature = bgsm::BGSM_SIGNATURE;
            data.header.version = 20;
            data.DiffuseTexture = format!("Landscape\\Ground\\{stem}_d.dds");
            data.NormalTexture = format!("Landscape\\Ground\\{stem}_n.dds");
            let path = native(&fo76, material);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, bgsm::write(&data)).unwrap();
        }

        let load_source_nif = |rel: &str| -> Option<ReferencedAssetPaths> {
            NifFile::load(native(&fo76, rel))
                .ok()
                .map(|nif| nif.referenced_asset_paths())
        };
        let load_target_nif = |rel: &str| -> Option<ReferencedAssetPaths> {
            NifFile::load(native(&fo4, rel))
                .ok()
                .map(|nif| nif.referenced_asset_paths())
        };
        let load_mat = |rel: &str| read_material_texture_paths(&native(&fo76, rel));
        let nif_loaders: [&dyn Fn(&str) -> Option<ReferencedAssetPaths>; 2] =
            [&load_source_nif, &load_target_nif];

        let members =
            build_relocation_member_set_from_loaders(&[mesh.to_string()], &nif_loaders, &load_mat);

        for member in [
            mesh,
            "materials/landscape/ground/forestrocks01decal.bgsm",
            "materials/landscape/ground/rootseroded01decal.bgsm",
            "textures/landscape/ground/forestrocks01_d.dds",
            "textures/landscape/ground/forestrocks01_n.dds",
            "textures/landscape/ground/rootseroded01_d.dds",
            "textures/landscape/ground/rootseroded01_n.dds",
        ] {
            assert!(members.contains(member), "{member}: {members:?}");
        }
    }

    #[test]
    fn related_unique_nif_expands_sibling_material_family() {
        use nif_core_native::model::ReferencedAssetPaths;
        let meshes = vec!["meshes/landscape/trees/stump01.nif".to_string()];
        let related = vec!["meshes/landscape/trees/treeforest03.nif".to_string()];

        let load_nif = |rel: &str| -> Option<ReferencedAssetPaths> {
            match rel {
                "meshes/landscape/trees/stump01.nif" => Some(ReferencedAssetPaths {
                    textures: Vec::new(),
                    materials: vec!["materials/landscape/trees/treeforestbare.bgsm".to_string()],
                }),
                "meshes/landscape/trees/treeforest03.nif" => Some(ReferencedAssetPaths {
                    textures: Vec::new(),
                    materials: vec![
                        "Materials\\Landscape\\Trees\\TreeForestBare.BGSM".to_string(),
                        "Materials\\Landscape\\Trees\\TreeForestBark.BGSM".to_string(),
                        "Materials\\Landscape\\Trees\\TreeForestLimbs.BGSM".to_string(),
                    ],
                }),
                other => panic!("unexpected NIF lookup: {other}"),
            }
        };
        let load_mat = |rel: &str| -> Vec<String> {
            match rel {
                "materials/landscape/trees/treeforestbare.bgsm" => {
                    vec!["Landscape/Trees/TreeForestBare_d.dds".to_string()]
                }
                "materials/landscape/trees/treeforestbark.bgsm" => {
                    vec!["Landscape/Trees/TreeForestBark_d.dds".to_string()]
                }
                "materials/landscape/trees/treeforestlimbs.bgsm" => {
                    vec!["Landscape/Trees/TreeForestLimbs_d.dds".to_string()]
                }
                other => panic!("unexpected material lookup: {other}"),
            }
        };
        let nif_loaders: [&dyn Fn(&str) -> Option<ReferencedAssetPaths>; 1] = [&load_nif];

        let members = build_relocation_member_set_from_loaders_with_related_nifs(
            &meshes,
            &related,
            &nif_loaders,
            &load_mat,
        );

        assert!(members.contains("materials/landscape/trees/treeforestbare.bgsm"));
        assert!(members.contains("materials/landscape/trees/treeforestbark.bgsm"));
        assert!(members.contains("materials/landscape/trees/treeforestlimbs.bgsm"));
        assert!(members.contains("textures/landscape/trees/treeforestbare_d.dds"));
        assert!(members.contains("textures/landscape/trees/treeforestbark_d.dds"));
        assert!(members.contains("textures/landscape/trees/treeforestlimbs_d.dds"));
        assert!(!members.contains("meshes/landscape/trees/treeforest03.nif"));
    }

    #[test]
    fn material_source_override_closes_over_replacement_textures() {
        use nif_core_native::model::ReferencedAssetPaths;
        let meshes = vec!["meshes/landscape/dirtcliffs/sinkholeclifflg01.nif".to_string()];

        let load_nif = |rel: &str| -> Option<ReferencedAssetPaths> {
            assert_eq!(rel, "meshes/landscape/dirtcliffs/sinkholeclifflg01.nif");
            Some(ReferencedAssetPaths {
                textures: Vec::new(),
                materials: vec![
                    "C:\\Projects\\76\\Build\\PC\\Data\\Materials\\Landscape\\Ground\\TEMP_GroundTexture01.bgsm"
                        .to_string(),
                ],
            })
        };
        let load_mat = |rel: &str| -> Vec<String> {
            match rel {
                "materials/landscape/ground/forestrocks01.bgsm" => vec![
                    "Landscape/Ground/ForestRocks01_d.dds".to_string(),
                    "Landscape/Ground/ForestRocks01_n.dds".to_string(),
                    "Landscape/Ground/ForestRocks01_r.dds".to_string(),
                    "Landscape/Ground/ForestRocks01_l.dds".to_string(),
                ],
                "materials/landscape/ground/temp_groundtexture01.bgsm" => {
                    panic!("TEMP material should use its source override for texture deps")
                }
                other => panic!("unexpected material dependency lookup: {other}"),
            }
        };

        let members = build_relocation_member_set_inner(&meshes, &load_nif, &load_mat);

        assert!(members.contains("materials/landscape/ground/temp_groundtexture01.bgsm"));
        assert!(members.contains("textures/landscape/ground/forestrocks01_d.dds"));
        assert!(members.contains("textures/landscape/ground/forestrocks01_n.dds"));
        assert!(members.contains("textures/landscape/ground/forestrocks01_r.dds"));
        assert!(members.contains("textures/landscape/ground/forestrocks01_l.dds"));
        assert!(!members.contains("textures/landscape/ground/temp_groundtexture01_d.dds"));
    }

    #[test]
    fn collision_only_mesh_relocates_without_pulling_its_materials() {
        use indexmap::IndexMap;
        use nif_core_native::model::NifValue;
        let tmp = tempfile::tempdir().unwrap();
        let fo76 = tmp.path().join("fo76");
        let fo4 = tmp.path().join("fo4");
        std::fs::create_dir_all(&fo4).unwrap();
        let mesh = "meshes/interiors/hightech/lgrooms/hitlgrmbotwallcurve01.nif";
        let mesh_path = fo76.join(mesh);
        std::fs::create_dir_all(mesh_path.parent().unwrap()).unwrap();
        let mut nif = NifFile::new("fo76");
        let mut fields = IndexMap::new();
        fields.insert(
            "Name".into(),
            NifValue::String("Materials/Interiors/HighTech/FlatMetalSupports01a.bgsm".into()),
        );
        nif.add_block("BSLightingShaderProperty", Some(fields));
        nif.save(Some(mesh_path)).unwrap();

        let result = build_relocation_member_set(&["meshes/landscape".to_string()], &fo76, &fo4, &SwappedModels::default());

        assert!(result.members.contains(mesh));
        assert!(result.mesh_only_members.contains(mesh));
        assert!(
            !result
                .members
                .contains("materials/interiors/hightech/flatmetalsupports01a.bgsm"),
            "a collision-only mesh must not drag its material into the FO76 namespace"
        );
    }

    fn write_material(fo76: &Path, rel: &str, textures: &[&str]) {
        use materials_native::bgsm;
        let path = fo76.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut data = bgsm::BgsmData::default();
        data.header.signature = bgsm::BGSM_SIGNATURE;
        data.header.version = 22;
        data.DiffuseTexture = textures.first().copied().unwrap_or("").to_string();
        data.NormalTexture = textures.get(1).copied().unwrap_or("").to_string();
        data.WrinklesTexture = textures.get(2).map(|t| t.to_string());
        data.GreyscaleTexture = textures.get(3).copied().unwrap_or("").to_string();
        std::fs::write(path, bgsm::write(&data)).unwrap();
    }

    #[test]
    fn native_overwrite_set_takes_colliding_materials_and_their_colliding_textures() {
        let tmp = tempfile::tempdir().unwrap();
        let fo76 = tmp.path();
        write_material(
            fo76,
            "Materials/Rocks/Shared.bgsm",
            &[
                "Rocks\\Shared_d.dds\0",
                "Rocks\\Shared_n.dds\0",
                "Rocks\\Shared_w.dds\0",
                "Rocks\\Member_d.dds\0",
            ],
        );
        write_material(fo76, "Materials/Rocks/Member.bgsm", &["Rocks\\Member_d.dds\0"]);
        write_material(fo76, "Materials/Rocks/Leftover.bgsm", &["Rocks\\Leftover_d.dds\0"]);
        let leftover = fo76.join("Materials/Rocks/Leftover.bgsm");
        let mut data = materials_native::bgsm::parse(&source_vfs::read(&leftover).unwrap()).unwrap();
        data.SmoothSpecTexture = "Rocks\\Leftover_s.dds\0".to_string();
        std::fs::write(&leftover, materials_native::bgsm::write(&data)).unwrap();
        write_material(fo76, "Materials/Rocks/New.bgsm", &["Rocks\\New_d.dds\0"]);
        write_material(fo76, "Materials/Weapons/Handmade/Pipe.bgsm", &["Weapons\\Pipe_d.dds\0"]);
        let fo4: HashSet<String> = [
            "materials/rocks/shared.bgsm",
            "materials/rocks/member.bgsm",
            "materials/weapons/handmade/pipe.bgsm",
            "textures/rocks/shared_d.dds",
            "textures/rocks/shared_w.dds",
            "textures/rocks/member_d.dds",
            "textures/rocks/new_d.dds",
            "textures/weapons/pipe_d.dds",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();
        let members: HashSet<String> = [
            "materials/rocks/member.bgsm".to_owned(),
            "textures/rocks/member_d.dds".to_owned(),
            "meshes/rocks/member.nif".to_owned(),
        ]
        .into();
        let fo4_meshes: HashMap<&str, (&[&str], &[&str])> = [
            ("meshes/actors/hair.nif", (&["Materials\\Rocks\\Shared.BGSM"][..], &["textures\\Actors\\Hair_d.dds"][..])),
            // Qualifies like hair.nif but stays FO4's (KEEP_FO4_MESHES).
            ("meshes/interiors/industrial/doors/securitybarbase01.nif", (&["materials/rocks/shared.bgsm"][..], &["textures/rocks/x_d.dds"][..])),
            ("meshes/rocks/bgsmonly.nif", (&["materials/rocks/shared.bgsm"][..], &[][..])),
            ("meshes/rocks/inlinetexture.nif", (&[][..], &["textures/rocks/shared_w.dds"][..])),
            ("meshes/rocks/member.nif", (&["materials/rocks/shared.bgsm"][..], &["textures/rocks/x_d.dds"][..])),
            ("meshes/rocks/untouched.nif", (&["materials/rocks/new.bgsm"][..], &["textures/rocks/new_d.dds"][..])),
        ]
        .into();
        for mesh in fo4_meshes.keys() {
            let path = fo76.join(mesh.replace("meshes/", "Meshes/"));
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, b"nif").unwrap();
        }
        let target_has = |path: &str| fo4.contains(path) || fo4_meshes.contains_key(path);
        let target_nif_refs = |path: &str| {
            fo4_meshes.get(path).map(|(materials, textures)| ReferencedAssetPaths {
                materials: materials.iter().map(|m| m.to_string()).collect(),
                textures: textures.iter().map(|t| t.to_string()).collect(),
            })
        };

        let set = build_native_overwrite_set(
            fo76,
            &members,
            &HashSet::new(),
            &target_has,
            &target_nif_refs,
            &[materials_native::convert::normalize_base_overwrite_prefix(
                "materials/weapons/handmade/",
            )],
        );

        let mut set: Vec<String> = set.into_iter().collect();
        set.sort();
        assert_eq!(
            set,
            [
                "materials/rocks/shared.bgsm",
                "meshes/actors/hair.nif",
                "meshes/rocks/inlinetexture.nif",
                "textures/rocks/shared_d.dds",
                "textures/rocks/shared_w.dds"
            ]
        );
    }

    #[test]
    fn dual_members_stay_overwrites_and_pull_in_no_fo4_mesh() {
        let tmp = tempfile::tempdir().unwrap();
        let fo76 = tmp.path();
        write_material(fo76, "Materials/Decals/Stain.bgsm", &["Decals\\Stain_d.dds\0"]);
        write_material(fo76, "Materials/Rocks/Member.bgsm", &["Rocks\\Member_d.dds\0"]);
        let mesh = fo76.join("Meshes/Actors/Body.nif");
        std::fs::create_dir_all(mesh.parent().unwrap()).unwrap();
        std::fs::write(mesh, b"nif").unwrap();
        let fo4: HashSet<String> = [
            "materials/decals/stain.bgsm",
            "materials/rocks/member.bgsm",
            "textures/decals/stain_d.dds",
            "meshes/actors/body.nif",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();
        let dual: HashSet<String> =
            ["materials/decals/stain.bgsm".to_owned(), "textures/decals/stain_d.dds".to_owned()].into();
        let mut members = dual.clone();
        members.insert("materials/rocks/member.bgsm".to_owned());
        let target_nif_refs = |path: &str| {
            (path == "meshes/actors/body.nif").then(|| ReferencedAssetPaths {
                materials: vec!["materials/decals/stain.bgsm".to_owned()],
                textures: vec!["textures/decals/stain_d.dds".to_owned()],
            })
        };

        let set = build_native_overwrite_set(fo76, &members, &dual, &|p| fo4.contains(p), &target_nif_refs, &[]);

        let mut set: Vec<String> = set.into_iter().collect();
        set.sort();
        assert_eq!(set, ["materials/decals/stain.bgsm", "textures/decals/stain_d.dds"]);
    }

    #[test]
    fn native_overwrite_set_takes_colliding_textures_no_material_names() {
        let tmp = tempfile::tempdir().unwrap();
        let fo76 = tmp.path();
        let leftover = fo76.join("Materials/Rocks/Leftover.bgsm");
        write_material(fo76, "Materials/Rocks/Leftover.bgsm", &["Rocks\\Leftover_d.dds\0"]);
        let mut data = materials_native::bgsm::parse(&source_vfs::read(&leftover).unwrap()).unwrap();
        data.SmoothSpecTexture = "Rocks\\Leftover_s.dds\0".to_string();
        std::fs::write(&leftover, materials_native::bgsm::write(&data)).unwrap();
        for texture in [
            "Textures/Actors/Character/Eyes/EyeBlue.dds",
            "Textures/Actors/Character/BaseHumanFemale/BaseFemaleHead_d.dds",
            "Textures/Actors/Character/BaseHumanFemale/Fo76Only_d.dds",
            "Textures/Rocks/Leftover_d.dds",
            "Textures/Rocks/Member_d.dds",
        ] {
            let path = fo76.join(texture);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, b"dds").unwrap();
        }
        let fo4: HashSet<String> = [
            "materials/rocks/leftover.bgsm",
            "textures/actors/character/eyes/eyeblue.dds",
            "textures/actors/character/basehumanfemale/basefemalehead_d.dds",
            "textures/rocks/leftover_d.dds",
            "textures/rocks/member_d.dds",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();
        let members: HashSet<String> = ["textures/rocks/member_d.dds".to_owned()].into();

        let set = build_native_overwrite_set(fo76, &members, &HashSet::new(), &|path| fo4.contains(path), &|_| None, &[]);

        let mut set: Vec<String> = set.into_iter().collect();
        set.sort();
        assert_eq!(
            set,
            [
                "textures/actors/character/basehumanfemale/basefemalehead_d.dds",
                "textures/actors/character/eyes/eyeblue.dds",
            ]
        );
    }

    #[test]
    fn native_overwrite_set_never_takes_a_target_cubemap() {
        let tmp = tempfile::tempdir().unwrap();
        let fo76 = tmp.path();
        write_material(
            fo76,
            "Materials/Weapons/Gun.bgsm",
            &[
                "Weapons\\Gun_d.dds\0",
                "Shared\\Cubemaps\\mipblur_DefaultOutside1.dds\0",
                "shared/cubemaps/MetalChrome01Cube_e.dds\0",
            ],
        );
        let fo4: HashSet<String> = [
            "materials/weapons/gun.bgsm",
            "textures/weapons/gun_d.dds",
            "textures/shared/cubemaps/mipblur_defaultoutside1.dds",
            "textures/shared/cubemaps/metalchrome01cube_e.dds",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();

        let set = build_native_overwrite_set(
            fo76,
            &HashSet::new(),
            &HashSet::new(),
            &|path| fo4.contains(path),
            &|_| None,
            &[],
        );

        let mut set: Vec<String> = set.into_iter().collect();
        set.sort();
        assert_eq!(set, ["materials/weapons/gun.bgsm", "textures/weapons/gun_d.dds"]);
        assert!(set.iter().all(|path| !is_target_cubemap_path(path)));
    }
}

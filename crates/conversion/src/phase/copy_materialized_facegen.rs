use std::collections::HashSet;
use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};

use regen_core::{AssetJob, DataPath, ItemFailure, JobCx, JobKey, JobKind, Jobs};
use rustc_hash::FxHashMap;

use crate::materialized_npc_facegen::{FacegenAlias, FacegenAliasManifest, manifest_path};
use crate::phase::{LogLevel, Phase, PhaseCtx, PhaseError, PhaseEvent, PhaseReport};

pub struct CopyMaterializedFacegenPhase;

impl Phase for CopyMaterializedFacegenPhase {
    fn name(&self) -> &'static str {
        "copy_materialized_facegen"
    }

    fn run(&self, ctx: &mut PhaseCtx<'_>) -> Result<PhaseReport, PhaseError> {
        let path = manifest_path(ctx.mod_path);
        let mut manifest = FacegenAliasManifest::default();
        if source_vfs::is_file(&path) {
            manifest = serde_json::from_slice(&source_vfs::read(&path).map_err(|error| {
                PhaseError::Internal(format!("read {}: {error}", path.display()))
            })?)
            .map_err(|error| PhaseError::Internal(format!("decode {}: {error}", path.display())))?;
        }
        // Planned aliases beside the manifest's.
        if let Some(aliases) = ctx.params.get("aliases") {
            let planned: Vec<FacegenAlias> = serde_json::from_value(aliases.clone())
                .map_err(|error| PhaseError::BadParams(format!("aliases: {error}")))?;
            manifest.aliases.extend(planned);
        }
        if manifest.aliases.is_empty() {
            return Ok(PhaseReport::default());
        }

        let mut report = PhaseReport::default();
        let data_root =
            find_child_ci(ctx.mod_path, "data").unwrap_or_else(|| ctx.mod_path.join("data"));
        let source_roots = facegen_source_roots(ctx, &data_root);
        let mut jobs: Vec<FacegenJob> = Vec::new();
        let mut planned: HashSet<String> = HashSet::new();
        let target_assets = ctx.run.target_assets.as_deref();
        let mut paths = FacegenPaths::default();
        for alias in &manifest.aliases {
            ctx.check_cancel()?;
            for kind in [AssetKind::Geometry, AssetKind::Face("d"), AssetKind::Face("msn"), AssetKind::Face("s")] {
                match plan_facegen_asset(&mut paths, &source_roots, target_assets, &data_root, alias, kind)? {
                    Some(job) => {
                        // Two aliases naming one clone: the first in manifest order writes it.
                        if planned.insert(job.at.key()) {
                            jobs.push(job);
                        } else {
                            report.assets_written += 1;
                        }
                    }
                    None if matches!(kind, AssetKind::Face(_)) => {}
                    None if target_asset_exists(&mut paths, &data_root, alias, kind) => {}
                    None => {
                        report.warnings += 1;
                        report.items_failed += 1;
                        let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
                            phase: "copy_materialized_facegen",
                            level: LogLevel::Warn,
                            message: format!(
                                "materialized NPC {:06X}: converted FaceGen geometry for {:06X} was not found",
                                alias.target_local, alias.source_local
                            ),
                        });
                    }
                }
            }
        }

        drop(paths);
        let jobs_core = crate::phase::sounds::asset_jobs_core(ctx);
        let runner = Jobs {
            workers: ctx.run.config.conversion_workers,
            budget: &jobs_core.budget,
            sink: &jobs_core.sink,
            gpu: None,
            cancel: ctx.cancel,
        };
        let mut first_error = None;
        for result in runner.run(&jobs) {
            match result {
                Ok(()) => report.assets_written += 1,
                Err(ItemFailure::Cancelled) => return Err(PhaseError::Cancelled),
                Err(ItemFailure::Failed(message)) => {
                    first_error.get_or_insert(message);
                }
            }
        }
        regen_core::sink::store_receipts(ctx.mod_path, &jobs_core.sink.receipts()).map_err(|error| {
            PhaseError::Internal(format!("copy_materialized_facegen: receipt store: {error}"))
        })?;
        if let Some(message) = first_error {
            return Err(PhaseError::Internal(message));
        }

        let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
            phase: "copy_materialized_facegen",
            level: LogLevel::Info,
            message: format!(
                "copy_materialized_facegen: aliases={} assets_written={} missing_geometry={}",
                manifest.aliases.len(),
                report.assets_written,
                report.warnings
            ),
        });
        Ok(report)
    }
}

/// One FaceGen file of a materialized NPC clone: the converted source copied to the clone's form
/// id, or (when the source already is the output) adopted as it is.
struct FacegenJob {
    source: PathBuf,
    at: DataPath,
    in_place: bool,
}

impl AssetJob for FacegenJob {
    const KIND: JobKind = JobKind::Facegen;
    type Out = ();

    fn key(&self) -> JobKey {
        let params = format!("copy_materialized_facegen\n{}\n{}", self.at, self.in_place);
        // The source is an earlier stage's output: hash its bytes, not its mtime, so a re-run that writes the same bytes stays cached.
        JobKey::new(Self::KIND, params.as_bytes(), &[regen_core::jobs::content_hash(&self.source)])
    }

    fn estimate(&self) -> u64 {
        Self::KIND.estimate(std::fs::metadata(&self.source).map_or(0, |meta| meta.len()))
    }

    fn run(&self, cx: &JobCx<'_>) -> Result<(), ItemFailure> {
        let written = if self.in_place {
            match cx.sink().receipt(&self.at) {
                Some(_) => Ok(()),
                None => cx.sink().adopt(&self.at, cx.by()).map(drop),
            }
        } else {
            cx.sink().put_file(&self.at, &self.source, cx.by()).map(drop)
        };
        written.map_err(|error| {
            ItemFailure::Failed(format!(
                "copy {} -> {}: {error}",
                self.source.display(),
                cx.sink().data_root().join(self.at.as_str()).display()
            ))
        })
    }

    /// In place, the job only adopts what another stage wrote.
    fn cacheable(&self, _: &()) -> bool {
        !self.in_place
    }

    fn cached(&self, _outputs: &[regen_core::Receipt]) -> Option<()> {
        Some(())
    }
}

#[derive(Clone, Copy)]
enum AssetKind {
    Geometry,
    /// `TESNPC::GetFaceCustomizationTextureFileName` binds these by the root face NPC's own form
    /// id whatever the NIF names, so a byte-copied FaceGeom alone renders with no face textures.
    Face(&'static str),
}

impl AssetKind {
    fn relative_path(self, plugin: &str, local: u32) -> PathBuf {
        match self {
            Self::Geometry => PathBuf::from("Meshes")
                .join("Actors")
                .join("Character")
                .join("FaceGenData")
                .join("FaceGeom")
                .join(plugin)
                .join(format!("{local:08x}.nif")),
            Self::Face(suffix) => PathBuf::from("Textures")
                .join("Actors")
                .join("Character")
                .join("FaceCustomization")
                .join(plugin)
                .join(format!("{local:08x}_{suffix}.dds")),
        }
    }
}

fn plan_facegen_asset(
    paths: &mut FacegenPaths,
    source_roots: &[PathBuf],
    target_assets: Option<&crate::target_assets::TargetAssetStore>,
    data_root: &Path,
    alias: &FacegenAlias,
    kind: AssetKind,
) -> Result<Option<FacegenJob>, PhaseError> {
    validate_plugin_dir(&alias.source_plugin)?;
    validate_plugin_dir(&alias.target_plugin)?;
    let source_relative = kind.relative_path(&alias.source_plugin, alias.source_local);
    // Loose roots first (the mod's own converted output must win), then the official archives.
    let Some(source) = source_roots
        .iter()
        .find_map(|root| paths.resolve(root, &source_relative))
        .or_else(|| {
            target_assets?.resolve(&source_relative.to_string_lossy().replace('\\', "/"))
        })
    else {
        return Ok(None);
    };
    let relative = kind.relative_path(&alias.target_plugin, alias.target_local);
    let at = DataPath::new(&relative.to_string_lossy())
        .map_err(|error| PhaseError::BadParams(error.to_string()))?;
    let in_place = source == data_root.join(&relative);
    Ok(Some(FacegenJob { source, at, in_place }))
}

fn facegen_source_roots(ctx: &PhaseCtx<'_>, data_root: &Path) -> Vec<PathBuf> {
    let mut roots = vec![data_root.to_path_buf()];
    for candidate in [ctx.target_extracted_dir, ctx.target_data_dir]
        .into_iter()
        .flatten()
    {
        if let Some(data) = find_child_ci(candidate, "data") {
            roots.push(data);
        }
        roots.push(candidate.to_path_buf());
    }
    roots.dedup();
    roots
}

fn target_asset_exists(paths: &mut FacegenPaths, data_root: &Path, alias: &FacegenAlias, kind: AssetKind) -> bool {
    paths.resolve(
        data_root,
        &kind.relative_path(&alias.target_plugin, alias.target_local),
    )
    .is_some()
}

fn validate_plugin_dir(plugin: &str) -> Result<(), PhaseError> {
    let path = Path::new(plugin);
    if plugin.is_empty()
        || path.components().count() != 1
        || !matches!(path.components().next(), Some(Component::Normal(_)))
    {
        return Err(PhaseError::BadParams(format!(
            "unsafe FaceGen plugin directory: {plugin}"
        )));
    }
    Ok(())
}

fn find_child_ci(parent: &Path, name: &str) -> Option<PathBuf> {
    let expected = name.to_ascii_lowercase();
    std::fs::read_dir(parent)
        .ok()?
        .flatten()
        .find(|entry| entry.file_name().to_string_lossy().to_ascii_lowercase() == expected)
        .map(|entry| entry.path())
}

#[derive(Default)]
struct FacegenPaths {
    directories: FxHashMap<PathBuf, FxHashMap<String, OsString>>,
}

impl FacegenPaths {
    fn resolve(&mut self, root: &Path, relative: &Path) -> Option<PathBuf> {
        resolve_components(root, relative, |parent, expected| {
            if !self.directories.contains_key(parent) {
                let mut names = FxHashMap::default();
                for path in source_vfs::read_dir(parent).ok()? {
                    let name = path.file_name().unwrap_or_default();
                    // VFS lists loose entries first. Case collisions must keep the first spelling.
                    names.entry(name.to_string_lossy().to_ascii_lowercase()).or_insert_with(|| name.to_owned());
                }
                self.directories.insert(parent.to_path_buf(), names);
            }
            self.directories.get(parent)?.get(expected).map(|name| parent.join(name))
        })
    }
}

pub(crate) fn resolve_path_ci(root: &Path, relative: &Path) -> Option<PathBuf> {
    resolve_components(root, relative, |parent, expected| {
        source_vfs::read_dir(parent).ok()?.into_iter().find(|entry| {
            entry.file_name().unwrap_or_default().to_string_lossy().eq_ignore_ascii_case(expected)
        })
    })
}

fn resolve_components(
    root: &Path,
    relative: &Path,
    mut child: impl FnMut(&Path, &str) -> Option<PathBuf>,
) -> Option<PathBuf> {
    let mut resolved = root.to_path_buf();
    for component in relative.components() {
        let Component::Normal(name) = component else {
            return None;
        };
        let expected = name.to_string_lossy().to_ascii_lowercase();
        resolved = child(&resolved, &expected)?;
    }
    source_vfs::is_file(&resolved).then_some(resolved)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn directory_index_preserves_vfs_spelling_shadowing_and_relative_paths() {
        let temp = tempfile::tempdir().unwrap();
        let staging = temp.path().join("staging");
        let root = temp.path().join("mounted");
        std::fs::create_dir_all(staging.join("faces")).unwrap();
        std::fs::write(staging.join("faces/only.nif"), b"archive").unwrap();
        std::fs::write(staging.join("faces/shared.nif"), b"shadowed").unwrap();
        let archive = temp.path().join("Faces - Main.ba2");
        bsarchive_native::archive_api::pack_archive_impl(
            &staging, &archive, "fo4", true, 6, false, None, None, vec![], vec![],
        ).unwrap();
        let (_mount, _, _) = bsarchive_native::source_vfs::ArchiveSource::mount(&root, &[archive]).unwrap();
        let dir = root.join("FaCeS");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("ShArEd.NIF"), b"loose").unwrap();
        std::fs::write(dir.join("Case.NIF"), b"first").unwrap();
        std::fs::write(dir.join("cASE.nif"), b"second").unwrap();
        std::fs::write(dir.join("Ä.nif"), b"non-ASCII").unwrap();

        let mut paths = FacegenPaths::default();
        for name in ["faces/SHARED.NIF", "FACES/ONLY.NIF", "faces/case.nif", "faces/ä.nif",
                     "faces/missing.nif", "faces", "./faces/only.nif", "faces/../faces/only.nif"] {
            let relative = Path::new(name);
            assert_eq!(paths.resolve(&root, relative), resolve_path_ci(&root, relative), "{name}");
        }
        assert!(paths.resolve(&root, &root.join("faces/only.nif")).is_none());
        let loose = paths.resolve(&root, Path::new("FACES/SHARED.NIF")).unwrap();
        assert_eq!(loose, dir.join("ShArEd.NIF"));
        assert_eq!(source_vfs::read(loose).unwrap(), b"loose");
        let archived = paths.resolve(&root, Path::new("FACES/ONLY.NIF")).unwrap();
        assert_eq!(source_vfs::read(archived).unwrap(), b"archive");
    }

    #[test]
    fn first_source_root_and_original_spelling_determine_adoption() {
        let temp = tempfile::tempdir().unwrap();
        let output = temp.path().join("data");
        let extracted = temp.path().join("extracted");
        let alias = FacegenAlias {
            source_plugin: "Fallout4.esm".into(), source_local: 0xabc,
            target_plugin: "Fallout4.esm".into(), target_local: 0xabc,
        };
        let relative = AssetKind::Geometry.relative_path(&alias.target_plugin, alias.target_local);
        let canonical = output.join(&relative);
        let mixed = extracted.join(&relative).with_file_name("00000ABC.NIF");
        for file in [&canonical, &mixed] {
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, b"face").unwrap();
        }
        let mut paths = FacegenPaths::default();
        let mixed_output = plan_facegen_asset(
            &mut paths, std::slice::from_ref(&extracted), None, &extracted, &alias, AssetKind::Geometry,
        ).unwrap().unwrap();
        assert_eq!(mixed_output.source, mixed);
        assert!(!mixed_output.in_place);
        for (roots, expected, in_place) in [
            ([output.clone(), extracted.clone()], canonical, true),
            ([extracted, output.clone()], mixed, false),
        ] {
            let job = plan_facegen_asset(&mut paths, &roots, None, &output, &alias, AssetKind::Geometry).unwrap().unwrap();
            assert_eq!(job.source, expected);
            assert_eq!(job.in_place, in_place);
        }
    }

    #[test]
    fn copies_case_insensitive_facegen_geometry_to_clone_form_id() {
        let temp = tempfile::tempdir().unwrap();
        let data = temp.path().join("data");
        let source = data
            .join("Meshes")
            .join("actors")
            .join("character")
            .join("facegendata")
            .join("facegeom")
            .join("seventysix.esm")
            .join("006529fe.nif");
        std::fs::create_dir_all(source.parent().unwrap()).unwrap();
        std::fs::write(&source, b"converted face").unwrap();
        let alias = FacegenAlias {
            source_plugin: "SeventySix.esm".into(),
            source_local: 0x6529FE,
            target_plugin: "SeventySix.esm".into(),
            target_local: 0xF00001,
        };

        let job = plan_facegen_asset(
            &mut FacegenPaths::default(),
            std::slice::from_ref(&data),
            None,
            &data,
            &alias,
            AssetKind::Geometry,
        )
        .unwrap()
        .unwrap();
        assert!(!job.in_place);
        let sink = regen_core::Sink::loose(data.clone());
        let budget = regen_core::MemoryBudget::default();
        let cancel = std::sync::atomic::AtomicBool::new(false);
        let runner = Jobs { workers: Some(1), budget: &budget, sink: &sink, gpu: None, cancel: &cancel };
        assert_eq!(runner.run(std::slice::from_ref(&job)), vec![Ok(())]);

        let output = data.join("Meshes/Actors/Character/FaceGenData/FaceGeom/SeventySix.esm/00f00001.nif");
        assert_eq!(source_vfs::read(output).unwrap(), b"converted face");
        assert_eq!(sink.receipts()[0].path.as_str(), "Meshes/Actors/Character/FaceGenData/FaceGeom/SeventySix.esm/00f00001.nif");
        assert!(target_asset_exists(&mut FacegenPaths::default(), &data, &alias, AssetKind::Geometry));
    }
}

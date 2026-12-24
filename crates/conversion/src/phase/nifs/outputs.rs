//! How NIF jobs hand their files to the run's sink (`regen_core::Sink`): published outputs are
//! adopted (hashed, receipted, placed in the archive), later edits are declared rewrites.

use conv_core::error::ConversionError;
use std::path::Path;
use std::sync::Arc;

use nif_core_native::convert_file::FinalNifDependencies;
use nif_core_native::model::NifFile;
use regen_core::{DataPath, JobRef, Placement, Sink, SinkError};

use crate::modt_manifest::OutputNifDependencies;
use crate::phase::PhaseCtx;
use crate::run::AssetJobCore;

/// The run's job core; a run without an output sink (tests, `regen-ab`) gets one of its own.
pub(crate) fn job_core(ctx: &PhaseCtx<'_>) -> Arc<AssetJobCore> {
    ctx.run.asset_jobs.clone().unwrap_or_else(|| {
        let archive = ctx.run.output_sink.clone().map(|sink| sink as Arc<dyn regen_core::ArchiveSink>);
        Arc::new(AssetJobCore::new(ctx.mod_path, archive, ctx.run.config.asset_cache))
    })
}

/// `path` as a data path; `None` for a file outside the sink's data root.
pub(crate) fn data_path(sink: &Sink, path: &Path) -> Option<Result<DataPath, SinkError>> {
    let relative = path.strip_prefix(sink.data_root()).ok()?;
    Some(DataPath::new(&relative.to_string_lossy().replace('\\', "/")))
}

/// A published output becomes `by`'s. A path this run already holds (a shared sidecar, or an earlier NIF stage's output) keeps
/// its first receipt, and an archive-only copy of it is dropped from the loose tree.
pub(crate) fn adopt(sink: &Sink, path: &Path, by: JobRef) -> Result<(), ConversionError> {
    let Some(at) = data_path(sink, path) else { return Ok(()) };
    let at = at.map_err(ConversionError::external)?;
    match sink.adopt(&at, by) {
        Ok(_) => Ok(()),
        Err(SinkError::Duplicate { .. }) => {
            if sink.placement(&at) == Placement::Archive && source_vfs::is_file(&path) {
                std::fs::remove_file(path).map_err(|error| ConversionError::context(format!("remove archived loose {}: {error}", path.display()), error))?;
            }
            Ok(())
        }
        Err(error) => Err((error.to_string()).into()),
    }
}

/// `NifFile::save` that keeps the bytes it wrote.
pub(crate) fn save_nif(nif: &mut NifFile, path: &Path) -> Result<Vec<u8>, ConversionError> {
    nif.normalize_texture_paths();
    let bytes = nif.to_bytes().map_err(|error| ConversionError::context(format!("{}: {error}", path.display()), error))?;
    std::fs::write(path, &bytes).map_err(|error| ConversionError::context(format!("failed to write {}: {error}", path.display()), error))?;
    Ok(bytes)
}

/// Rewrites an output this run wrote (a post-conversion fix) through the sink, and refreshes its
/// captured dependencies. A file the run did not write is left alone: `Ok(false)`.
pub(crate) fn rewrite_nif(
    sink: &Sink,
    dependencies: &OutputNifDependencies,
    path: &Path,
    nif: &mut NifFile,
) -> Result<bool, ConversionError> {
    let Some(Ok(at)) = data_path(sink, path) else { return Ok(false) };
    let Some(previous) = sink.receipt(&at) else { return Ok(false) };
    nif.normalize_texture_paths();
    let bytes = nif.to_bytes().map_err(|error| ConversionError::context(format!("{}: {error}", path.display()), error))?;
    sink.rewrite(&at, &previous, &bytes, previous.by).map_err(ConversionError::external)?;
    dependencies.insert(path, FinalNifDependencies::capture(nif, &bytes));
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use regen_core::{JobKey, JobKind};

    fn by(name: &str) -> JobRef {
        JobRef { kind: JobKind::Nif, key: JobKey::new(JobKind::Nif, name.as_bytes(), &[]) }
    }

    #[test]
    fn adopt_receipts_outputs_once_and_rewrites_need_a_receipt() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        let sink = Sink::loose(data.clone());
        let nif_path = data.join("Meshes/a.nif");
        std::fs::create_dir_all(nif_path.parent().unwrap()).unwrap();
        let mut nif = NifFile::new("fo4");
        save_nif(&mut nif, &nif_path).unwrap();

        adopt(&sink, &nif_path, by("a")).unwrap();
        adopt(&sink, &nif_path, by("b")).unwrap();
        adopt(&sink, &dir.path().join("outside.nif"), by("c")).unwrap();
        let receipts = sink.receipts();
        assert_eq!(receipts.len(), 1);
        assert_eq!(receipts[0].by, by("a"));

        let dependencies = OutputNifDependencies::default();
        assert!(rewrite_nif(&sink, &dependencies, &nif_path, &mut nif).unwrap());
        let bytes = source_vfs::read(&nif_path).unwrap();
        assert_eq!(sink.receipts()[0].blake3, *blake3::hash(&bytes).as_bytes());
        assert!(dependencies.matching(&nif_path, &bytes).is_some());

        let foreign = data.join("Meshes/b.nif");
        source_vfs::copy(&nif_path, &foreign).unwrap();
        assert!(!rewrite_nif(&sink, &dependencies, &foreign, &mut nif).unwrap());
    }
}

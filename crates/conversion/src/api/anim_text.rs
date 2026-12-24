use conv_core::error::ConversionError;
use super::{ApiError, ApiResult};
use crate::run::OwnedPluginHandle;
use std::path::{Path, PathBuf};

pub struct GenerateAnimTextDataParams {
    pub target_plugin_path: String,
    pub game: String,
    pub base_race_plugin_paths: Vec<String>,
    pub src_meshes_root: PathBuf,
    pub out_meshes_root: PathBuf,
    pub base_meshes_root: Option<PathBuf>,
    pub mod_prefix: Option<String>,
    pub workers: Option<usize>,
}

fn load_anim_text_data_plugins(
    target_plugin_path: &str,
    game: &str,
    base_race_plugin_paths: &[String],
) -> Result<(OwnedPluginHandle, Vec<OwnedPluginHandle>), ConversionError> {
    let target_handle = OwnedPluginHandle::load_projection(
        Path::new(target_plugin_path), game, &[*b"RACE", *b"IDLE"],
    ).map_err(ConversionError::external)?;
    let base_race_handles = base_race_plugin_paths
        .iter()
        .map(|path| {
            OwnedPluginHandle::load_projection(Path::new(path), game, &[*b"RACE", *b"IDLE"]).map_err(ConversionError::external)
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok((target_handle, base_race_handles))
}

fn decode_anim_text_data_inputs(
    target_handle: &OwnedPluginHandle,
    base_race_handles: &[OwnedPluginHandle],
) -> Result<ck_native::anim_text_data::race_decode::DecodedAnimInputs, ConversionError> {
    let store = esp_authoring_core::plugin_runtime::plugin_handle_store_ref()
        .lock()
        .map_err(|_| ConversionError::InvalidData("plugin handle store lock poisoned".to_string()))?;
    let target = store
        .get(&target_handle.id())
        .ok_or_else(|| ConversionError::Missing("AnimText target plugin handle is missing".to_string()))?;
    let base_plugins = base_race_handles
        .iter()
        .map(|handle| {
            store
                .get(&handle.id())
                .map(|slot| &slot.parsed)
                .ok_or_else(|| ConversionError::Missing("AnimText base plugin handle is missing".to_string()))
        })
        .collect::<Result<Vec<_>, _>>()?;
    ck_native::anim_text_data::race_decode::subgraph_inputs_from_parsed_plugins(
        &target.parsed,
        &base_plugins,
    ).map_err(ConversionError::external)
}

/// Generate AnimTextData for the target plugin's races. Returns the written count.
pub fn generate_anim_text_data(
    params: &GenerateAnimTextDataParams,
    progress: impl FnMut(&str) + Send,
) -> ApiResult<u32> {
    generate_anim_text_data_for_paths(params, progress).map_err(|error| ApiError::Runtime(error.to_string()))
}

fn generate_anim_text_data_for_paths(
    params: &GenerateAnimTextDataParams,
    mut progress: impl FnMut(&str) + Send,
) -> Result<u32, ConversionError> {
    let src_meshes_root = params.src_meshes_root.as_path();
    let out_meshes_root = params.out_meshes_root.as_path();
    let (target_handle, base_race_handles) = load_anim_text_data_plugins(
        &params.target_plugin_path,
        &params.game,
        &params.base_race_plugin_paths,
    )?;
    let prepared_base_meshes_root = params.base_meshes_root.clone();
    let run = move || {
        let decoded = decode_anim_text_data_inputs(&target_handle, &base_race_handles)?;
        drop(base_race_handles);
        drop(target_handle);
        let inputs = ck_native::anim_text_data::emit::AnimTextDataInputs::from(decoded);
        let report = ck_native::anim_text_data::emit::generate_anim_text_data_with_progress(
            &inputs,
            src_meshes_root,
            out_meshes_root,
            prepared_base_meshes_root.as_deref(),
            params.mod_prefix.as_deref(),
            &mut progress,
        )?;
        crate::fixups::creature::player_fear::write_selection_timing(
            &inputs.subgraphs,
            src_meshes_root,
            out_meshes_root,
        )?;
        Ok(report.written)
    };
    crate::worker_pool::install(params.workers, run)
        .map_err(|error| ConversionError::context(format!("AnimTextData rayon pool: {error}"), error))?
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::run::tests::{store_contains_path, write_empty_plugin};

    fn generate_params(
        target_path: &str,
        base_path: &str,
        src_meshes_root: &Path,
        out_meshes_root: &Path,
    ) -> GenerateAnimTextDataParams {
        GenerateAnimTextDataParams {
            target_plugin_path: target_path.to_string(),
            game: "fo4".to_string(),
            base_race_plugin_paths: vec![base_path.to_string()],
            src_meshes_root: src_meshes_root.to_path_buf(),
            out_meshes_root: out_meshes_root.to_path_buf(),
            base_meshes_root: None,
            mod_prefix: None,
            workers: Some(1),
        }
    }

    #[test]
    fn anim_text_decode_uses_retained_plugins_after_paths_are_removed() {
        let tmp = tempfile::tempdir().unwrap();
        let target = write_empty_plugin(tmp.path(), "Target.esp", "fo4");
        let base = write_empty_plugin(tmp.path(), "Fallout4.esm", "fo4");

        let owned = OwnedPluginHandle::load(&target, "fo4", None).unwrap();
        let owned_id = owned.id();
        let store = esp_authoring_core::plugin_runtime::plugin_handle_store_ref;
        assert_eq!(
            store().lock().unwrap()[&owned_id].parsed.game.as_deref(),
            Some("fo4")
        );
        drop(owned);
        assert!(!store().lock().unwrap().contains_key(&owned_id));

        let target_path = target.to_string_lossy().into_owned();
        let base_path = base.to_string_lossy().into_owned();
        let (target_handle, base_handles) =
            load_anim_text_data_plugins(&target_path, "fo4", std::slice::from_ref(&base_path))
                .unwrap();

        std::fs::remove_file(&target).unwrap();
        std::fs::remove_file(&base).unwrap();
        let decoded = decode_anim_text_data_inputs(&target_handle, &base_handles).unwrap();

        assert_eq!(decoded.target_plugin_name, "Target.esp");
        assert_eq!(decoded.race_record_count, 0);
        drop(base_handles);
        drop(target_handle);
        assert!(!store_contains_path(&target));
        assert!(!store_contains_path(&base));
    }

    #[test]
    fn anim_text_generation_releases_plugins_before_progress_and_after_error() {
        let tmp = tempfile::tempdir().unwrap();
        let target = write_empty_plugin(tmp.path(), "Target.esp", "fo4");
        let base = write_empty_plugin(tmp.path(), "Fallout4.esm", "fo4");
        let target_path = target.to_string_lossy().into_owned();
        let base_path = base.to_string_lossy().into_owned();
        let source_meshes = tmp.path().join("source").join("Meshes");
        std::fs::create_dir_all(&source_meshes).unwrap();
        let output_file = tmp.path().join("output-file");
        std::fs::write(&output_file, b"not a directory").unwrap();
        let mut progress_seen = false;

        let result = generate_anim_text_data_for_paths(
            &generate_params(&target_path, &base_path, &source_meshes, &output_file),
            |_| {
                progress_seen = true;
                assert!(!store_contains_path(&target));
                assert!(!store_contains_path(&base));
            },
        );

        assert!(progress_seen);
        assert!(result.is_err());
        assert!(!store_contains_path(&target));
        assert!(!store_contains_path(&base));
    }
}

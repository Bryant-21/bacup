use std::path::{Path, PathBuf};

use crate::error::BuildError;

/// External collaborators the build pipeline calls. `NativeHooks` (feature `native-hooks`) is the real adapter.
pub trait BuildHooks {
    /// Returns authoring validation errors; empty means valid.
    fn validate_authoring(&self, authoring_dir: &Path) -> Result<Vec<String>, BuildError>;
    fn build_plugin(&self, authoring_dir: &Path, output: &Path) -> Result<(), BuildError>;
    /// Builds for `game`, resolving masters from `data_folder` (the game's Data dir) when given. Hooks that ignore both inherit `build_plugin`.
    fn build_plugin_for(
        &self,
        authoring_dir: &Path,
        output: &Path,
        _game: &str,
        _data_folder: Option<&Path>,
    ) -> Result<(), BuildError> {
        self.build_plugin(authoring_dir, output)
    }
    fn pack_behavior_xml(&self, xml: &Path, hkx: &Path) -> Result<(), BuildError>;
    fn resize_textures(
        &self,
        src_dir: &Path,
        dst_dir: &Path,
        max_px: u32,
        ignore: &[&str],
    ) -> Result<(), BuildError>;
    fn list_patches(&self, mod_dir: &Path) -> Result<Vec<String>, BuildError>;
    fn patch_yaml_dir(&self, mod_dir: &Path, patch: &str) -> PathBuf;
    fn patch_plugin_name(&self, mod_dir: &Path, patch: &str) -> String;
    fn plugin_ext(&self, mod_dir: &Path, source: Option<&str>) -> String;
    /// Writes into `data_dir`, before it is packed, the meshes mod `plugin` ships but derives from the game's own in
    /// `data_folder` (the game's Data dir): mod repos never carry them. Returns the files written.
    fn generate_game_derived_meshes(&self, _plugin: &str, _data_dir: &Path, _data_folder: &Path) -> Result<Vec<PathBuf>, BuildError> {
        Ok(Vec::new())
    }
}

/// No-op hooks for tests: every call succeeds without touching the filesystem.
#[cfg(test)]
#[derive(Default)]
pub struct FakeHooks;

#[cfg(test)]
impl BuildHooks for FakeHooks {
    fn validate_authoring(&self, _authoring_dir: &Path) -> Result<Vec<String>, BuildError> {
        Ok(Vec::new())
    }

    fn build_plugin(&self, _authoring_dir: &Path, _output: &Path) -> Result<(), BuildError> {
        Ok(())
    }

    fn pack_behavior_xml(&self, _xml: &Path, _hkx: &Path) -> Result<(), BuildError> {
        Ok(())
    }

    fn resize_textures(
        &self,
        _src_dir: &Path,
        _dst_dir: &Path,
        _max_px: u32,
        _ignore: &[&str],
    ) -> Result<(), BuildError> {
        Ok(())
    }

    fn list_patches(&self, _mod_dir: &Path) -> Result<Vec<String>, BuildError> {
        Ok(Vec::new())
    }

    fn patch_yaml_dir(&self, mod_dir: &Path, patch: &str) -> PathBuf {
        mod_dir.join(patch)
    }

    fn patch_plugin_name(&self, _mod_dir: &Path, patch: &str) -> String {
        format!("{patch}.esp")
    }

    fn plugin_ext(&self, _mod_dir: &Path, _source: Option<&str>) -> String {
        "esp".to_string()
    }
}

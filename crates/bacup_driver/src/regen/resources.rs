//! Packaged resource layout. Shipped: `<app_root>/resource/bacup_driver/...` beside the exe (mirrors `BACUP.spec`'s
//! `bacup_native_resource_datas`). Dev: the checkout (`crates/bacup_driver/resources`, `crates/conversion/src/...`).

use std::path::PathBuf;
use std::sync::OnceLock;

use mk_core::paths::AppPaths;

use crate::regen::RegenError;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RegenResources {
    pub conversion_embedded: PathBuf,
    pub conversion_fnv_legacy_data: PathBuf,
    pub face_resources: PathBuf,
    pub bacup_resources: PathBuf,
    pub companion_search_start: PathBuf,
}

pub const MISSING_FILES_HINT: &str = "BACUP is a program, not a mod: a mod manager installs only part of it. Download it from \
     Nexus with Manual download and unzip it into a folder of its own, outside Fallout 4 and your mod manager's folders";

static ACTIVE: OnceLock<RegenResources> = OnceLock::new();

impl RegenResources {
    pub fn discover(app: &AppPaths) -> Result<Self, RegenError> {
        let companion_search_start = std::env::current_exe().unwrap_or_default();
        let shipped = app.resource_dir().join("bacup_driver");
        if source_vfs::is_dir(&shipped.join("resources")) {
            return Ok(Self {
                conversion_embedded: shipped.join("conversion/embedded"),
                conversion_fnv_legacy_data: shipped.join("conversion/fnv_legacy_scripting/data"),
                face_resources: shipped.join("conversion/phase/resources/face"),
                bacup_resources: shipped.join("resources"),
                companion_search_start,
            });
        }
        let crates = app.app_root().join("crates");
        let conversion = crates.join("conversion/src");
        let bacup_resources = crates.join("bacup_driver/resources");
        if !source_vfs::is_dir(&bacup_resources) {
            return Err(RegenError::NotFound(format!(
                "BACUP's own files are missing from {}. {MISSING_FILES_HINT}",
                shipped.display()
            )));
        }
        Ok(Self {
            conversion_embedded: conversion.join("embedded"),
            conversion_fnv_legacy_data: crates.join("conv_fnv_scripting/src/data"),
            face_resources: conversion.join("phase/resources/face"),
            bacup_resources,
            companion_search_start,
        })
    }

    /// Process-wide resources: the first `install` wins, else `active` discovers over `AppPaths::discover()`.
    pub fn install(self) {
        let _ = ACTIVE.set(self);
    }

    pub fn active() -> Result<&'static Self, RegenError> {
        if let Some(active) = ACTIVE.get() {
            return Ok(active);
        }
        let found = Self::discover(&AppPaths::discover())?;
        Ok(ACTIVE.get_or_init(|| found))
    }

    pub fn translation_maps(&self) -> PathBuf {
        self.conversion_embedded.join("translation_maps")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shipped_layout_is_found_beside_the_exe() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(tmp.path().join("resource/bacup_driver/resources")).unwrap();
        let found = RegenResources::discover(&AppPaths::new(tmp.path())).unwrap();
        let base = tmp.path().join("resource/bacup_driver");
        assert_eq!(found.bacup_resources, base.join("resources"));
        assert_eq!(found.conversion_embedded, base.join("conversion/embedded"));
        assert_eq!(found.face_resources, base.join("conversion/phase/resources/face"));
        assert_eq!(found.conversion_fnv_legacy_data, base.join("conversion/fnv_legacy_scripting/data"));
    }
}

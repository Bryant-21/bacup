//! FNV/FO3 textures the records and models name that the player's game does not have: releases differ in what they pack and where.
//! Fallout 4 draws a missing color texture solid purple, so every one gets something in its place.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use super::gamebryo_nifs::SourceTextures;

/// Below the mod folder; the driver copies it into the conversion report.
pub const REPORT_FILE: &str = "debug/missing_textures.json";

/// Paths below `textures`, in lower case.
#[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct MissingTextures {
    /// The missing path and the file of the same name used instead.
    pub elsewhere: BTreeMap<String, String>,
    /// Taken from the New Vegas conversion.
    pub new_vegas: BTreeSet<String>,
    pub nowhere: BTreeSet<String>,
    /// In the game, but not readable as a texture.
    pub unreadable: BTreeSet<String>,
}

impl MissingTextures {
    pub(crate) fn sort(named: impl Iterator<Item = String>, source: &SourceTextures) -> Self {
        let mut missing = Self::default();
        for path in named.map(|path| path.to_ascii_lowercase()).filter(|path| source.is_dangling(path)) {
            if let Some(found) = source.relocate(&path) {
                missing.elsewhere.insert(path, found);
            } else if source.new_vegas_copy(&path).is_some() {
                missing.new_vegas.insert(path);
            } else {
                missing.nowhere.insert(path);
            }
        }
        missing
    }

    pub(crate) fn extend(&mut self, other: Self) {
        self.elsewhere.extend(other.elsewhere);
        self.new_vegas.extend(other.new_vegas);
        self.nowhere.extend(other.nowhere);
        self.unreadable.extend(other.unreadable);
    }

    pub fn len(&self) -> usize {
        self.elsewhere.len() + self.new_vegas.len() + self.nowhere.len() + self.unreadable.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// The color of the flat texture that stands in for `path`, RGBA. `None` for the maps Fallout 4 itself replaces when they are missing.
pub(crate) fn flat_color(path: &str) -> Option<[u8; 4]> {
    let path = path.to_ascii_lowercase();
    let (folders, name) = path.rsplit_once('/').unwrap_or(("", &path));
    let suffix = name.trim_end_matches(".dds").rsplit_once('_').map(|(_, suffix)| suffix);
    match suffix {
        Some("n" | "s" | "e" | "p" | "sk") => return None,
        Some("g" | "m" | "em" | "hl") => return Some([0, 0, 0, 255]),
        _ => {}
    }
    for folder in folders.split('/') {
        match folder {
            "water" => return None,
            // Drawn over the scene or the screen: gray would be a solid patch there.
            "effects" | "decals" | "sky" | "interface" => return Some([0; 4]),
            _ => {}
        }
    }
    Some([128, 128, 128, 255])
}

/// Landscape needs a full mip chain, so a single texel will not do.
pub(crate) fn flat_texture(color: [u8; 4]) -> Result<Vec<u8>, String> {
    const SIZE: u32 = 64;
    directxtex_native::encode_dds_bc7(SIZE, SIZE, &color.repeat((SIZE * SIZE) as usize), true, false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_textures_that_would_draw_purple_get_a_flat_stand_in() {
        let gray = Some([128, 128, 128, 255]);
        assert_eq!(flat_color("landscape/BurntGround01.dds"), gray);
        assert_eq!(flat_color("architecture/urban/ConcreteQuad01.dds"), gray);
        assert_eq!(flat_color("architecture/urban/concretequad01_n.dds"), None);
        assert_eq!(flat_color("weapons/2handrifle/laser_g.dds"), Some([0, 0, 0, 255]));
        assert_eq!(flat_color("effects/fxsmoke01.dds"), Some([0; 4]));
        assert_eq!(flat_color("dlc05/interface/icons/x.dds"), Some([0; 4]));
        assert_eq!(flat_color("water/defaultwater.dds"), None);
    }

    /// A release that packs other files than the models and records name: each model and record still ends on a texture that is there.
    #[test]
    fn a_release_with_other_files_never_names_a_texture_nobody_ships() {
        use crate::game::Game;
        use crate::phase::{Phase, PhaseCtx, PhaseEvent, gamebryo_nifs::ConvertGamebryoNifsPhase, textures_v2::ConvertTexturesV2Phase};
        use crate::run::{AssetJobCore, RunConfig, RunError, RunParams, create_run};

        let temp = tempfile::tempdir().unwrap();
        let (source, mod_path) = (temp.path().join("source"), temp.path().join("FO3"));
        let texture = |path: std::path::PathBuf| {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            directxtex_native::write_dds_rgba_image(&path, 8, 8, &[90, 80, 70, 255].repeat(64), "R8G8B8A8_UNORM", true).unwrap();
        };
        // The models name `clutter/testcrate/TestCrate0<n>.dds`: 1 as named, 2 moved, 3 only in New Vegas, 4 nowhere, 5 broken.
        let named = source.join("textures/clutter/testcrate");
        texture(named.join("testcrate01.dds"));
        texture(source.join("textures/other/folder/testcrate02.dds"));
        texture(temp.path().join("FNV/data/Textures/fnv/clutter/testcrate/testcrate03.dds"));
        std::fs::write(named.join("testcrate05.dds"), b"not a texture").unwrap();
        texture(source.join("textures/landscape/moved/ground01.dds"));
        texture(temp.path().join("FNV/data/Textures/fnv/landscape/ground02.dds"));
        let sample = temp.path().join("sample.nif");
        nif_core_native::legacy_samples::write_crate(&sample);
        let sample = std::fs::read(sample).unwrap();
        let models: Vec<serde_json::Value> = (1..=5)
            .map(|n| {
                let mut bytes = sample.clone();
                let places: Vec<usize> = bytes.windows(11).enumerate().filter(|(_, name)| *name == b"TestCrate01").map(|(at, _)| at).collect();
                places.into_iter().for_each(|at| bytes[at + 10] = b'0' + n);
                let path = source.join(format!("meshes/clutter/crate{n}.nif"));
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(&path, bytes).unwrap();
                serde_json::json!({ "source_path": format!("Meshes/clutter/crate{n}.nif"), "resolved_path": path })
            })
            .collect();

        let owned = create_run(RunParams {
            source: Game::Fo3,
            target: Game::Fo4,
            source_handle_id: 9999,
            target_handle_id: 9998,
            master_handle_ids: vec![],
            config: RunConfig { output_plugin_name: "FO3.esm".into(), ..Default::default() },
        })
        .unwrap();
        let events = owned
            .with(|run| -> Result<_, RunError> {
                run.asset_jobs = Some(std::sync::Arc::new(AssetJobCore::new(&mod_path, None, regen_core::CacheMode::Off)));
                let cancel = std::sync::atomic::AtomicBool::new(false);
                let phases: [(&dyn Phase, serde_json::Value); 2] = [
                    (&ConvertGamebryoNifsPhase, serde_json::json!({ "nif_paths": models, "material_out_rel": "materials/gamebryo", "capture_source_texture_refs": true })),
                    (&ConvertTexturesV2Phase, serde_json::json!({
                        "nif_paths": models,
                        "textures": [],
                        "missing": ["Landscape/Ground01.dds", "Landscape/Ground02.dds", "Landscape/Ground03.dds", "Landscape/Ground03_n.dds"],
                        "source_extracted": source,
                        "use_gpu": false,
                    })),
                ];
                for (phase, params) in &phases {
                    let mut ctx = PhaseCtx { run, mod_path: &mod_path, source_extracted_dir: &source, target_extracted_dir: None, target_data_dir: None, params, cancel: &cancel };
                    phase.run(&mut ctx).map_err(|error| RunError::InvalidConfig(error.to_string()))?;
                }
                Ok(run.event_rx.try_iter().collect::<Vec<_>>())
            })
            .unwrap();

        let shipped = |path: &str| [&mod_path, &temp.path().join("FNV")].iter().any(|root| root.join("data/textures").join(path).is_file());
        let mut diffuses: Vec<String> = source_vfs::walk_files(mod_path.join("data/materials"))
            .into_iter()
            .map(|file| materials_native::bgsm::parse(&std::fs::read(file).unwrap()).unwrap().DiffuseTexture.trim_end_matches('\0').to_ascii_lowercase())
            .collect();
        diffuses.sort();
        assert_eq!(diffuses, [
            "fnv/clutter/testcrate/testcrate03.dds",
            "fo3/clutter/testcrate/testcrate01.dds",
            "fo3/clutter/testcrate/testcrate05.dds",
            "fo3/other/folder/testcrate02.dds",
            "shared/flatgray01_d.dds",
        ]);
        for diffuse in diffuses.iter().filter(|path| !path.starts_with("shared/")) {
            assert!(shipped(diffuse), "{diffuse}");
        }
        for ground in ["fo3/landscape/ground01.dds", "fo3/landscape/ground02.dds", "fo3/landscape/ground03.dds"] {
            assert!(directxtex_native::read_dds_rgba_image(&mod_path.join("data/textures").join(ground)).is_ok(), "{ground}");
        }
        let missing: MissingTextures = serde_json::from_slice(&std::fs::read(mod_path.join(REPORT_FILE)).unwrap()).unwrap();
        assert_eq!(missing.elsewhere["clutter/testcrate/testcrate02.dds"], "other/folder/testcrate02.dds");
        assert_eq!(missing.elsewhere["landscape/ground01.dds"], "landscape/moved/ground01.dds");
        assert!(missing.new_vegas.contains("clutter/testcrate/testcrate03.dds") && missing.new_vegas.contains("landscape/ground02.dds"));
        assert!(missing.nowhere.contains("clutter/testcrate/testcrate04.dds") && missing.nowhere.contains("landscape/ground03.dds"));
        assert_eq!(missing.unreadable, ["fo3/clutter/testcrate/testcrate05.dds".to_owned()].into());
        assert!(events.iter().any(|event| matches!(event, PhaseEvent::Log { message, .. } if message.contains("does not have") && message.contains("landscape/ground03.dds"))));
    }
}

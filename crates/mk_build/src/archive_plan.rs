//! Mod archive naming and planning. The family classifier and shard planner live in `bsarchive_native::mod_pack`;
//! this module adds archive discovery, precombine sidecar names and the size estimate.

use std::path::{Path, PathBuf};

use bsarchive_native::mod_pack::{is_generated_archive_name, plan_archives_public};

use crate::error::BuildError;

pub const DEFAULT_ARCHIVE_MAX_BYTES: u64 = 16 * 1024 * 1024 * 1024;
const ARCHIVE_HEADER_OVERHEAD: u64 = 4096;
const ENTRY_OVERHEAD: u64 = 512;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArchiveEntry {
    pub relative_path: String,
    pub source_path: PathBuf,
    pub size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedArchive {
    pub family: String,
    pub label: String,
    pub output_name: String,
    pub entries: Vec<ArchiveEntry>,
    pub texture_archive: bool,
}

/// `<stem> - Geometry.csg`, `<stem>.cdx`, `<stem> - Exterior.cdx`. The engine reads the first two loose beside the
/// deployed plugin; deploy copies them loose and pack excludes them.
pub fn precombine_sidecar_names(plugin_name: &str) -> [String; 3] {
    let stem = Path::new(plugin_name)
        .file_stem()
        .unwrap_or_default()
        .to_string_lossy();
    [
        format!("{stem} - Geometry.csg"),
        format!("{stem}.cdx"),
        format!("{stem} - Exterior.cdx"),
    ]
}

pub fn is_precombine_sidecar(path: &Path) -> bool {
    path.extension().is_some_and(|ext| {
        ext.eq_ignore_ascii_case("csg") || ext.eq_ignore_ascii_case("cdx")
    })
}

pub fn gib_to_bytes(value: f64) -> Result<u64, BuildError> {
    if value.is_nan() || value <= 0.0 {
        return Err(BuildError::Message(
            "archive max size must be greater than 0 GiB".to_string(),
        ));
    }
    Ok((value * 1024.0 * 1024.0 * 1024.0) as u64)
}

pub fn estimate_archive_size(entries: &[ArchiveEntry]) -> u64 {
    if entries.is_empty() {
        return 0;
    }
    ARCHIVE_HEADER_OVERHEAD
        + entries
            .iter()
            .map(|entry| {
                let path = entry.relative_path.replace('\\', "/");
                entry.size + ENTRY_OVERHEAD + path.trim_start_matches('/').len() as u64
            })
            .sum::<u64>()
}

/// Expanded archives cap at `max_bytes` (default 16 GiB); otherwise the cap is always the default.
pub fn plan_archive_outputs(
    mod_name: &str,
    entries: &[ArchiveEntry],
    archive_ext: &str,
    platform_suffix: &str,
    max_bytes: Option<u64>,
    game: Option<&str>,
    expanded_archives: bool,
) -> Result<Vec<PlannedArchive>, BuildError> {
    let cap = match (expanded_archives, max_bytes) {
        (false, _) => DEFAULT_ARCHIVE_MAX_BYTES,
        (true, Some(0)) => {
            return Err(BuildError::Message(
                "archive max size must be greater than 0 bytes".to_string(),
            ));
        }
        (true, Some(bytes)) => bytes,
        (true, None) => DEFAULT_ARCHIVE_MAX_BYTES,
    };
    let inputs: Vec<(String, String, u64)> = entries
        .iter()
        .map(|entry| {
            (
                entry.relative_path.clone(),
                entry.source_path.to_string_lossy().into_owned(),
                entry.size,
            )
        })
        .collect();
    let plans = plan_archives_public(
        mod_name,
        &inputs,
        archive_ext,
        platform_suffix,
        cap,
        game.unwrap_or(""),
        expanded_archives,
    )
    .map_err(BuildError::Message)?;
    Ok(plans
        .into_iter()
        .map(|plan| PlannedArchive {
            family: plan.family,
            label: plan.label,
            output_name: plan.output_name,
            texture_archive: plan.texture_archive,
            entries: plan
                .entries
                .into_iter()
                .map(|(relative_path, source, size)| ArchiveEntry {
                    relative_path,
                    source_path: PathBuf::from(source),
                    size,
                })
                .collect(),
        })
        .collect())
}

/// Generated `<mod> - <label>[_xbox|_ps]` archives in `directory`, sorted by lowercased file name. `extensions`
/// are matched case-insensitively and may be given with or without the leading dot.
pub fn discover_mod_archives(
    directory: &Path,
    mod_name: &str,
    extensions: &[&str],
) -> Result<Vec<PathBuf>, BuildError> {
    if !source_vfs::is_dir(&directory) {
        return Ok(Vec::new());
    }
    let extensions: Vec<String> = extensions
        .iter()
        .map(|ext| format!(".{}", ext.trim_start_matches('.').to_ascii_lowercase()))
        .collect();
    let prefix = format!("{mod_name} - ");
    let read = std::fs::read_dir(directory).map_err(|source| BuildError::Io {
        path: directory.to_path_buf(),
        source,
    })?;
    let mut found = Vec::new();
    for entry in read {
        let path = entry
            .map_err(|source| BuildError::Io {
                path: directory.to_path_buf(),
                source,
            })?
            .path();
        let name = path.file_name().and_then(|name| name.to_str()).unwrap_or_default();
        let ext = path
            .extension()
            .map(|ext| format!(".{}", ext.to_string_lossy().to_ascii_lowercase()))
            .unwrap_or_default();
        if source_vfs::is_file(&path)
            && name.starts_with(&prefix)
            && extensions.contains(&ext)
            && is_generated_archive_name(&path, &prefix)
        {
            found.push(path);
        }
    }
    found.sort_by_key(|path| path.file_name().unwrap_or_default().to_string_lossy().to_lowercase());
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(rel: &str, size: u64, root: &Path) -> ArchiveEntry {
        ArchiveEntry {
            relative_path: rel.to_string(),
            source_path: root.join(rel),
            size,
        }
    }

    fn plan_fo4(rel: &str, root: &Path) -> String {
        let plans = plan_archive_outputs(
            "B21_Test",
            &[entry(rel, 10, root)],
            "ba2",
            "",
            None,
            Some("fo4"),
            true,
        )
        .unwrap();
        plans[0].family.clone()
    }

    fn names(plans: &[PlannedArchive]) -> Vec<&str> {
        plans.iter().map(|plan| plan.output_name.as_str()).collect()
    }

    fn paths(entries: &[ArchiveEntry]) -> Vec<&str> {
        entries.iter().map(|e| e.relative_path.as_str()).collect()
    }

    #[test]
    fn classifies_families_through_the_planner() {
        let root = Path::new("root");
        for (rel, family) in [
            ("Textures/foo.dds", "Textures"),
            ("Interface/menu.swf", "Interface"),
            ("Materials/foo.bgsm", "Materials"),
            ("Meshes/foo/material.bgem", "Materials"),
            ("Sound/fx/foo.xwm", "Sounds"),
            ("Meshes/Actors/Anim.hkx", "Animations"),
            ("Meshes/foo.nif", "Meshes"),
            ("Scripts/foo.pex", "Scripts"),
            ("Meshes/Terrain/Appalachia/Foo.bto", "LOD"),
            ("data/Meshes/Terrain/Appalachia/Foo.BTO", "LOD"),
            ("Textures/Terrain/Appalachia/lswamprocks01_g.dds", "Textures"),
            ("Materials/Terrain/Appalachia/blend.bgsm", "Materials"),
            ("Textures/Terrain/Appalachia/appalachia.16.-110.-77.dds", "LOD"),
            ("Textures/Terrain/Appalachia/appalachia.16.-110.-77_msn.dds", "LOD"),
            ("Textures/Terrain/Appalachia/Objects/hybrid/lod/x_lod_0_d.dds", "LOD"),
            ("Meshes/Terrain/Appalachia/Objects/App.4.0.0.bto", "LOD"),
            ("Textures/Weapons/gun_d.dds", "Textures"),
            ("Materials/Weapons/gun.bgsm", "Materials"),
        ] {
            assert_eq!(plan_fo4(rel, root), family, "{rel}");
        }
    }

    #[test]
    fn small_sets_use_compact_main_and_textures_archives() {
        let root = Path::new("root");
        let plans = plan_archive_outputs(
            "B21_Test",
            &[
                entry("Meshes/test.nif", 10, root),
                entry("Scripts/test.pex", 10, root),
                entry("Textures/test.dds", 10, root),
            ],
            "ba2",
            "",
            Some(1024 * 1024),
            None,
            false,
        )
        .unwrap();
        assert_eq!(names(&plans), ["B21_Test - Main.ba2", "B21_Test - Textures.ba2"]);
        assert_eq!(plans[0].label, "Main");
        assert!(plans[1].texture_archive);
        assert_eq!(paths(&plans[0].entries), ["Meshes/test.nif", "Scripts/test.pex"]);
    }

    #[test]
    fn entries_are_sorted_by_relative_path() {
        let root = Path::new("root");
        let plans = plan_archive_outputs(
            "B21_Test",
            &[
                entry("Textures/c.dds", 10, root),
                entry("Meshes/b.nif", 10, root),
                entry("Meshes/a.nif", 10, root),
            ],
            "ba2",
            "",
            Some(1024 * 1024),
            None,
            false,
        )
        .unwrap();
        assert_eq!(paths(&plans[0].entries), ["Meshes/a.nif", "Meshes/b.nif"]);
        assert_eq!(paths(&plans[1].entries), ["Textures/c.dds"]);
    }

    #[test]
    fn expanded_fo4_labels_use_misc_and_meshes() {
        let root = Path::new("root");
        let plans = plan_archive_outputs(
            "B21_Test",
            &[
                entry("Meshes/test.nif", 10, root),
                entry("Scripts/test.pex", 10, root),
                entry("readme.txt", 10, root),
                entry("Textures/test.dds", 10, root),
            ],
            "ba2",
            "",
            Some(1024 * 1024),
            Some("fo4"),
            true,
        )
        .unwrap();
        assert_eq!(
            names(&plans),
            ["B21_Test - Meshes.ba2", "B21_Test - Misc.ba2", "B21_Test - Textures.ba2"]
        );
        assert_eq!(paths(&plans[1].entries), ["Scripts/test.pex", "readme.txt"]);
    }

    #[test]
    fn land_assets_route_to_lod_archives_when_expanded_and_compact_otherwise() {
        let root = Path::new("root");
        let expanded = plan_archive_outputs(
            "B21_Test",
            &[
                entry("Meshes/Terrain/Appalachia/Objects/a.bto", 10, root),
                entry("Textures/Terrain/Appalachia/Appalachia.4.0.0.dds", 10, root),
                entry("Materials/Terrain/Appalachia/blend.bgsm", 10, root),
                entry("Textures/Terrain/Appalachia/lswamprocks01_d.dds", 10, root),
            ],
            "ba2",
            "",
            Some(1024 * 1024),
            Some("fo4"),
            true,
        )
        .unwrap();
        let by_label = |label: &str| expanded.iter().find(|plan| plan.label == label).unwrap();
        assert_eq!(paths(&by_label("LOD").entries), ["Meshes/Terrain/Appalachia/Objects/a.bto"]);
        assert!(!by_label("LOD").texture_archive);
        assert_eq!(
            paths(&by_label("LODTextures").entries),
            ["Textures/Terrain/Appalachia/Appalachia.4.0.0.dds"]
        );
        assert!(by_label("LODTextures").texture_archive);
        assert_eq!(
            paths(&by_label("Materials").entries),
            ["Materials/Terrain/Appalachia/blend.bgsm"]
        );
        assert_eq!(
            paths(&by_label("Textures").entries),
            ["Textures/Terrain/Appalachia/lswamprocks01_d.dds"]
        );

        let compact = plan_archive_outputs(
            "B21_Test",
            &[
                entry("Meshes/Terrain/Appalachia/Objects/a.bto", 10, root),
                entry("Textures/Actors/a.dds", 10, root),
                entry("Textures/Terrain/Appalachia/Appalachia.4.0.0.dds", 10, root),
                entry("Materials/Terrain/Appalachia/blend.bgsm", 10, root),
                entry("Textures/Terrain/Appalachia/lswamprocks01_d.dds", 10, root),
            ],
            "ba2",
            "",
            Some(1024 * 1024),
            Some("fo4"),
            false,
        )
        .unwrap();
        let labels: Vec<_> = compact.iter().map(|plan| plan.label.as_str()).collect();
        assert_eq!(labels, ["Main", "Textures"]);
        assert_eq!(
            paths(&compact[1].entries),
            [
                "Textures/Actors/a.dds",
                "Textures/Terrain/Appalachia/Appalachia.4.0.0.dds",
                "Textures/Terrain/Appalachia/lswamprocks01_d.dds",
            ]
        );
        assert!(compact[1].texture_archive);
    }

    #[test]
    fn oversized_families_shard_and_number_their_outputs() {
        let root = Path::new("root");
        type Case<'a> = (&'a [(&'a str, u64)], u64, Option<&'a str>, &'a [&'a str]);
        let cases: [Case; 6] = [
            (
                &[("Sound/a.fuz", 5000), ("Sound/b.fuz", 5000)],
                14_000,
                None,
                &["B21_Test - Sounds1.ba2", "B21_Test - Sounds2.ba2"],
            ),
            (
                &[("Scripts/a.pex", 4000), ("Scripts/b.pex", 4000)],
                9000,
                None,
                &["B21_Test - Scripts1.ba2", "B21_Test - Scripts2.ba2"],
            ),
            (
                &[("Textures/a.dds", 4000), ("Textures/b.dds", 4000)],
                9000,
                None,
                &["B21_Test - Textures1.ba2", "B21_Test - Textures2.ba2"],
            ),
            (
                &[("Meshes/a.nif", 4000), ("Meshes/b.nif", 4000)],
                9000,
                None,
                &["B21_Test - Meshes1.ba2", "B21_Test - Meshes2.ba2"],
            ),
            (
                &[("Meshes/a.nif", 4000), ("Meshes/b.nif", 4000)],
                9000,
                Some("fo4"),
                &["B21_Test - Meshes.ba2", "B21_Test - MeshesExtra.ba2"],
            ),
            (
                &[("Scripts/a.pex", 4000), ("Scripts/b.pex", 4000), ("Scripts/c.pex", 4000)],
                9000,
                Some("fo4"),
                &["B21_Test - Misc.ba2", "B21_Test - Misc1.ba2", "B21_Test - Misc2.ba2"],
            ),
        ];
        for (files, max, game, expected) in cases {
            let inputs: Vec<_> = files.iter().map(|(rel, size)| entry(rel, *size, root)).collect();
            let plans =
                plan_archive_outputs("B21_Test", &inputs, "ba2", "", Some(max), game, true).unwrap();
            assert_eq!(names(&plans), expected);
        }
    }

    #[test]
    fn lod_splits_when_main_is_oversized_and_strings_stay_in_main() {
        let root = Path::new("root");
        let plans = plan_archive_outputs(
            "B21_Test",
            &[
                entry("Meshes/Terrain/Appalachia/a.bto", 4000, root),
                entry("Scripts/a.pex", 4000, root),
            ],
            "ba2",
            "",
            Some(9000),
            None,
            true,
        )
        .unwrap();
        assert_eq!(names(&plans), ["B21_Test - LOD.ba2", "B21_Test - Scripts.ba2"]);

        let plans = plan_archive_outputs(
            "B21_Test",
            &[
                entry("Meshes/a.nif", 4000, root),
                entry("Strings/B21_Test_en.STRINGS", 4000, root),
            ],
            "ba2",
            "",
            Some(9000),
            None,
            true,
        )
        .unwrap();
        assert_eq!(names(&plans), ["B21_Test - Meshes.ba2", "B21_Test - Main.ba2"]);
        assert_eq!(plans[1].family, "Main");
    }

    #[test]
    fn discover_matches_prefix_extension_and_generated_labels() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let expected = [
            "B21_Test - LOD.ba2",
            "B21_Test - Main.ba2",
            "B21_Test - Meshes1.ba2",
            "B21_Test - MeshesExtra.ba2",
            "B21_Test - MeshesExtra2.ba2",
            "B21_Test - Misc.ba2",
            "B21_Test - Misc2.ba2",
            "B21_Test - Textures.bsa",
            "B21_Test - Textures_ps.ba2",
        ];
        for name in expected {
            std::fs::write(root.join(name), b"archive").unwrap();
        }
        for name in ["B21_Test.ba2", "B21_Test - HiRes.ba2", "Other - Main.ba2", "B21_Test - Main.zip"] {
            std::fs::write(root.join(name), b"other").unwrap();
        }

        let found = discover_mod_archives(root, "B21_Test", &[".ba2", ".bsa"]).unwrap();
        let mut expected_sorted: Vec<_> = expected.iter().map(|name| root.join(name)).collect();
        expected_sorted.sort_by_key(|path| {
            path.file_name().unwrap().to_string_lossy().to_lowercase()
        });
        assert_eq!(found, expected_sorted);
    }
}

//! `pack_mod`: validates options and hands each platform to `packer_stage`, which packs through bsarchive's archive
//! scheduler and reports its progress lines.

use std::path::{Path, PathBuf};

use mk_core::fo4_version::{classify_ba2_target, detect_fo4_version};
use mk_core::game_profiles::get_profile;

use crate::archive_plan::DEFAULT_ARCHIVE_MAX_BYTES;
use crate::error::BuildError;
use crate::hooks::BuildHooks;
use crate::packer_stage;
use crate::progress::Emit;

/// Encodes `source_wav` to ATRAC9 at `output_at9`; only needed when `ps_at9` is set.
pub type At9Encoder<'a> = &'a dyn Fn(&Path, &Path) -> Result<(), BuildError>;

#[derive(Default)]
pub struct PackOptions<'a> {
    pub mod_name: String,
    pub pc: bool,
    pub xbox: bool,
    pub ps: bool,
    pub pc_max_res: u32,
    pub pc_effects_max_res: Option<u32>,
    pub xbox_max_res: u32,
    pub xbox_effects_max_res: Option<u32>,
    pub ps_max_res: u32,
    pub ps_effects_max_res: Option<u32>,
    pub game: String,
    pub game_dir: String,
    pub project_root: Option<PathBuf>,
    pub resource_dir: Option<PathBuf>,
    pub archive_max_bytes: Option<u64>,
    pub expanded_archives: bool,
    pub archive_workers: usize,
    pub archive_output_dir: Option<PathBuf>,
    pub plugin_base_name: Option<String>,
    pub ps_at9: bool,
    /// `"og"` (v1, also the empty string), `"nextgen"` (v8) or `"auto"` (follows the local Fallout4.exe). OG 1.10.163
    /// reads only v1 and AE reads both, so anything but `"og"` is for the local install.
    pub fo4_ba2_target: String,
    /// FO4 PC archives as Starfield v3 + LZ4 (read only by FusionFramework with bStarfieldArchives on).
    pub lz4: bool,
    /// FO4 PC archives in Asciim0v's Faster Archives layout: Fallout 4 headers, LZ4-frame chunks, read by FusionFramework
    /// or FasterArchives.dll. None: when the mod links FusionFramework and `lz4` is off.
    pub faster_archives: Option<bool>,
    pub at9_encoder: Option<At9Encoder<'a>>,
}

impl PackOptions<'_> {
    /// PC only, game `fo4`, OG (v1) BA2s.
    pub fn new(mod_name: &str) -> Self {
        Self {
            mod_name: mod_name.to_string(),
            pc: true,
            game: "fo4".to_string(),
            fo4_ba2_target: "og".to_string(),
            ..Self::default()
        }
    }
}

fn message(text: impl Into<String>) -> BuildError {
    BuildError::Message(text.into())
}

pub(crate) fn default_native_archive_workers() -> usize {
    (std::thread::available_parallelism().map_or(2, usize::from) / 2).max(1)
}

pub fn pack_mod(opts: &PackOptions, hooks: &dyn BuildHooks) -> Result<(), BuildError> {
    pack_mod_with_progress(opts, hooks, &mut |_| {})
}

pub fn pack_mod_with_progress(opts: &PackOptions, hooks: &dyn BuildHooks, progress: Emit) -> Result<(), BuildError> {
    let game = opts.game.as_str();
    let mut ba2_target = opts.fo4_ba2_target.trim().to_ascii_lowercase();
    if ba2_target.is_empty() {
        ba2_target = "og".to_string();
    }
    if !matches!(ba2_target.as_str(), "auto" | "og" | "nextgen") {
        return Err(message("fo4_ba2_target must be 'auto', 'og' or 'nextgen'"));
    }
    if game == "fo4" && ba2_target == "auto" {
        ba2_target = classify_ba2_target(detect_fo4_version(&opts.game_dir).as_deref()).to_string();
    }
    if (opts.lz4 || opts.faster_archives == Some(true)) && game != "fo4" {
        return Err(message("LZ4 archives require Fallout 4"));
    }
    let og = game == "fo4" && ba2_target == "og";
    let profile = get_profile(game).ok_or_else(|| message(format!("unknown game: {game}")))?;
    let archive_format_ba2 = profile.archive_format == "ba2";
    let archive_ext = if archive_format_ba2 { "ba2" } else { "bsa" };
    let archive_cap = if opts.expanded_archives {
        let cap = opts.archive_max_bytes.unwrap_or(DEFAULT_ARCHIVE_MAX_BYTES);
        if cap == 0 {
            return Err(message("archive_max_bytes must be greater than 0"));
        }
        cap
    } else {
        DEFAULT_ARCHIVE_MAX_BYTES
    };

    let project_root = opts.project_root.as_deref().ok_or_else(|| message("project_root is required"))?;
    let mod_dir = project_root.join("mods").join(&opts.mod_name);
    let output_dir = opts.archive_output_dir.clone().unwrap_or_else(|| mod_dir.clone());
    let data_dir = mod_dir.join("data");
    let strings_dir = mod_dir.join("Strings");
    let manifest = Some(mod_dir.join("archive.achlist")).filter(|path| source_vfs::is_file(&path));

    if !source_vfs::is_dir(&mod_dir) {
        return Err(message(format!("{} not found", mod_dir.display())));
    }
    let archive_base = opts.plugin_base_name.clone().unwrap_or_else(|| opts.mod_name.clone());
    if game == "fo4" {
        hooks.generate_game_derived_meshes(&archive_base, &data_dir, &Path::new(&opts.game_dir).join("Data"))?;
    }
    let patches = patch_data_dirs(&mod_dir, hooks)?;
    if !source_vfs::is_dir(&data_dir) && patches.is_empty() {
        return Err(message(format!("{} not found -- nothing to pack", data_dir.display())));
    }
    std::fs::create_dir_all(&output_dir).map_err(|source| BuildError::Io { path: output_dir.clone(), source })?;

    let stage = |archive_base: &str, data_dir: &Path, strings_dir: &Path, manifest: Option<&Path>, progress: Emit| {
        packer_stage::pack_platforms(
            &packer_stage::StageCtx {
                opts,
                hooks,
                og,
                archive_ext,
                archive_format_ba2,
                archive_cap,
                archive_base,
                mod_dir: &mod_dir,
                data_dir,
                strings_dir,
                output_dir: &output_dir,
                manifest,
            },
            progress,
        )
    };
    if source_vfs::is_dir(&data_dir) {
        stage(&archive_base, &data_dir, &strings_dir, manifest.as_deref(), &mut *progress)?;
    }
    // A patch plugin's own assets go in archives named for it, which the game loads beside that plugin only.
    for (stem, patch_data) in &patches {
        let patch_strings = patch_data.parent().unwrap_or(patch_data).join("Strings");
        stage(stem, patch_data, &patch_strings, None, &mut *progress)?;
    }
    Ok(())
}

/// `(plugin stem, patches/<patch>/data)` for every patch that has its own `data/`.
pub fn patch_data_dirs(mod_dir: &Path, hooks: &dyn BuildHooks) -> Result<Vec<(String, PathBuf)>, BuildError> {
    let mut found = Vec::new();
    for patch in hooks.list_patches(mod_dir)? {
        let Some(data) = hooks.patch_yaml_dir(mod_dir, &patch).parent().map(|dir| dir.join("data")) else { continue };
        if source_vfs::is_dir(&data) {
            let plugin = hooks.patch_plugin_name(mod_dir, &patch);
            let stem = Path::new(&plugin).file_stem().unwrap_or_default().to_string_lossy().into_owned();
            found.push((stem, data));
        }
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hooks::FakeHooks;
    use bsarchive_native::list_archive_files;

    fn write(path: &Path, bytes: &[u8]) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
    }

    fn dds_bc1_4x4() -> Vec<u8> {
        let mut header = vec![0u8; 128];
        header[..4].copy_from_slice(b"DDS ");
        for (offset, value) in [(4, 124u32), (8, 0x81007), (12, 4), (16, 4), (20, 8), (28, 1), (76, 32), (80, 4), (108, 0x1000)] {
            header[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        }
        header[84..88].copy_from_slice(b"DXT1");
        header.extend_from_slice(&[0u8; 8]);
        header
    }

    fn project(extra: &[(&str, &[u8])]) -> (tempfile::TempDir, PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let mod_dir = tmp.path().join("mods").join("B21_Test");
        write(&mod_dir.join("data/Meshes/a.nif"), b"nif-bytes");
        for (rel, bytes) in extra {
            write(&mod_dir.join(rel), bytes);
        }
        (tmp, mod_dir)
    }

    fn options(tmp: &tempfile::TempDir) -> PackOptions<'static> {
        let mut opts = PackOptions::new("B21_Test");
        opts.project_root = Some(tmp.path().to_path_buf());
        opts.fo4_ba2_target = "nextgen".to_string();
        opts
    }

    fn sorted_listing(archive: &Path) -> Vec<String> {
        let mut names: Vec<String> = list_archive_files(archive)
            .unwrap()
            .into_iter()
            .map(|name| name.replace('\\', "/").to_lowercase())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn pc_pack_writes_main_and_textures_and_removes_obsolete_archives() {
        let (tmp, mod_dir) = project(&[
            ("data/Scripts/a.pex", b"pex"),
            ("data/Textures/t_d.dds", &dds_bc1_4x4()),
            ("data/Strings/B21_Test_en.STRINGS", b"stale"),
            ("Strings/B21_Test_en.STRINGS", b"current"),
            // Loose-only files: the engine reads sidecars beside the plugin.
            ("data/B21_Test.cdx", b"cdx"),
            ("B21_Test - Main_xbox.ba2", b"another platform"),
        ]);
        write(&mod_dir.join("B21_Test - Sounds.ba2"), b"stale");
        pack_mod(&options(&tmp), &FakeHooks).unwrap();
        assert!(!mod_dir.join("B21_Test - Sounds.ba2").exists());
        assert!(mod_dir.join("B21_Test - Main_xbox.ba2").exists());
        assert!(!mod_dir.join("_deploy_tmp").exists());
        let main = mod_dir.join("B21_Test - Main.ba2");
        assert_eq!(sorted_listing(&main), ["meshes/a.nif", "scripts/a.pex", "strings/b21_test_en.strings"]);
        assert_eq!(sorted_listing(&mod_dir.join("B21_Test - Textures.ba2")), ["textures/t_d.dds"]);
        let strings = list_archive_files(&main).unwrap().into_iter().find(|name| name.to_lowercase().ends_with(".strings")).unwrap();
        assert_eq!(bsarchive_native::archive_api::extract_one_impl(&main, &strings).unwrap(), b"current");
        // A repack over the previous archives keeps their members.
        pack_mod(&options(&tmp), &FakeHooks).unwrap();
        assert_eq!(sorted_listing(&main), ["meshes/a.nif", "scripts/a.pex", "strings/b21_test_en.strings"]);
    }

    #[test]
    fn staged_resize_route_packs_textures_and_cleans_temp() {
        let (tmp, mod_dir) = project(&[("data/Textures/t_d.dds", &dds_bc1_4x4())]);
        let mut opts = options(&tmp);
        opts.pc_max_res = 1024;
        let mut lines = Vec::new();
        pack_mod_with_progress(&opts, &FakeHooks, &mut |line| lines.push(line.to_string())).unwrap();
        assert!(lines.contains(&"Staging pc textures...".to_string()), "{lines:?}");
        assert!(lines.iter().any(|line| line.starts_with("Archive packed native: name=B21_Test - Textures.ba2 ")), "{lines:?}");
        assert!(!mod_dir.join("_deploy_tmp").exists());
        assert_eq!(sorted_listing(&mod_dir.join("B21_Test - Textures.ba2")), ["textures/t_d.dds"]);
        assert_eq!(sorted_listing(&mod_dir.join("B21_Test - Main.ba2")), ["meshes/a.nif"]);
    }

    #[test]
    fn lz4_packs_starfield_v3_lz4_archives() {
        use bsarchive_native::Reader;
        let (tmp, mod_dir) = project(&[("data/Textures/t_d.dds", &dds_bc1_4x4())]);
        let mut opts = options(&tmp);
        opts.lz4 = true;
        let mut lines = Vec::new();
        pack_mod_with_progress(&opts, &FakeHooks, &mut |line| lines.push(line.to_string())).unwrap();
        for name in ["B21_Test - Main.ba2", "B21_Test - Textures.ba2"] {
            let (_, options) = bsarchive_native::fo4::Archive::read(mod_dir.join(name).as_path()).unwrap();
            assert_eq!(options.version(), bsarchive_native::fo4::Version::v3, "{name}");
            assert_eq!(options.compression_format(), bsarchive_native::fo4::CompressionFormat::LZ4, "{name}");
            assert!(lines.iter().any(|line| line.starts_with(&format!("Archive packed native: name={name} "))), "{lines:?}");
        }
        opts.game = "skyrimse".to_string();
        assert_eq!(pack_mod(&opts, &FakeHooks).unwrap_err().to_string(), "LZ4 archives require Fallout 4");
    }

    #[test]
    fn faster_archives_packs_fo4_archives_with_lz4_frame_chunks() {
        use bsarchive_native::Reader;
        let (tmp, mod_dir) = project(&[("data/Textures/t_d.dds", &dds_bc1_4x4())]);
        let mut opts = options(&tmp);
        opts.faster_archives = Some(true);
        pack_mod(&opts, &FakeHooks).unwrap();
        let name = "B21_Test - Textures.ba2";
        let (archive, options) = bsarchive_native::fo4::Archive::read(mod_dir.join(name).as_path()).unwrap();
        assert!(matches!(options.version(), bsarchive_native::fo4::Version::v1 | bsarchive_native::fo4::Version::v8));
        let chunks: Vec<_> = archive.values().flat_map(|file| file.iter()).collect();
        assert!(chunks.iter().any(|chunk| chunk.is_compressed()));
        for chunk in chunks.iter().filter(|chunk| chunk.is_compressed()) {
            assert_eq!(&chunk.as_bytes()[..4], &[0x04, 0x22, 0x4D, 0x18]);
        }
        assert_eq!(sorted_listing(&mod_dir.join(name)), ["textures/t_d.dds"]);
        opts.game = "skyrimse".to_string();
        assert_eq!(pack_mod(&opts, &FakeHooks).unwrap_err().to_string(), "LZ4 archives require Fallout 4");
    }

    #[test]
    fn a_mod_that_links_fusion_framework_packs_lz4_frames_unless_told_otherwise() {
        use bsarchive_native::Reader;
        let (tmp, mod_dir) = project(&[("data/Textures/t_d.dds", &dds_bc1_4x4())]);
        let lz4_frames = |opts: &PackOptions, name: &str| {
            pack_mod(opts, &FakeHooks).unwrap();
            let (archive, _) = bsarchive_native::fo4::Archive::read(mod_dir.join(name).as_path()).unwrap();
            archive.values().flat_map(|file| file.iter()).any(|chunk| chunk.as_bytes().starts_with(&[0x04, 0x22, 0x4D, 0x18]))
        };
        let mut opts = options(&tmp);
        assert!(!lz4_frames(&opts, "B21_Test - Textures.ba2"));
        write(&mod_dir.join("xmake.lua"), b"target(\"B21_Test\")\n    fusionframework_use()\n");
        assert!(lz4_frames(&opts, "B21_Test - Textures.ba2"));
        opts.xbox = true;
        assert!(!lz4_frames(&opts, "B21_Test - Textures_xbox.ba2"));
        opts.faster_archives = Some(false);
        assert!(!lz4_frames(&opts, "B21_Test - Textures.ba2"));
        opts.faster_archives = None;
        opts.lz4 = true;
        pack_mod(&opts, &FakeHooks).unwrap();
        let (_, archive) = bsarchive_native::fo4::Archive::read(mod_dir.join("B21_Test - Textures.ba2").as_path()).unwrap();
        assert_eq!(archive.compression_format(), bsarchive_native::fo4::CompressionFormat::LZ4);
    }

    #[test]
    fn xbox_pass_compresses_only_textures() {
        use bsarchive_native::Reader;
        let (tmp, mod_dir) = project(&[("data/Textures/t_d.dds", &dds_bc1_4x4())]);
        let mut opts = options(&tmp);
        opts.pc = false;
        opts.xbox = true;
        pack_mod(&opts, &FakeHooks).unwrap();
        let compressed = |name: &str| {
            let (archive, _) = bsarchive_native::fo4::Archive::read(mod_dir.join(name).as_path()).unwrap();
            archive.values().flat_map(|file| file.iter()).any(bsarchive_native::fo4::Chunk::is_compressed)
        };
        assert!(!compressed("B21_Test - Main_xbox.ba2"));
        assert!(compressed("B21_Test - Textures_xbox.ba2"));
    }

    #[test]
    fn ps_pass_requires_companion_wav_for_xwm() {
        let (tmp, mod_dir) = project(&[("data/Sound/a.xwm", b"xwm")]);
        let mut opts = options(&tmp);
        opts.pc = false;
        opts.ps = true;
        let err = pack_mod(&opts, &FakeHooks).unwrap_err().to_string();
        assert_eq!(err, "PlayStation audio requires a companion WAV for every XWM/FUZ file: Sound/a.xwm");
        assert!(!mod_dir.join("_deploy_tmp").exists());
    }
}

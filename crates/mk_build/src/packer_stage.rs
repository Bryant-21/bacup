use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use bsarchive_native::mod_pack::{ArchiveTarget, PackArchivePlan, pack_archive_plans, write_reference_manifest};
use bsarchive_native::pack::PackEntrySpec;
use bsarchive_native::xbox_tile::tile_dds_for_xbox;
use walkdir::WalkDir;

use crate::archive_plan::{ArchiveEntry, PlannedArchive, discover_mod_archives, is_precombine_sidecar, plan_archive_outputs};
use crate::error::BuildError;
use crate::fsutil::copy2_fast;
use crate::hooks::BuildHooks;
use crate::packer::{PackOptions, default_native_archive_workers};
use crate::progress::Emit;

const ATRAC9_SUBFORMAT_GUID: [u8; 16] =
    [0xd2, 0x42, 0xe1, 0x47, 0xba, 0x36, 0x8d, 0x4d, 0x88, 0xfc, 0x61, 0x65, 0x4f, 0x8c, 0x83, 0x6c];

pub(crate) struct StageCtx<'a> {
    pub opts: &'a PackOptions<'a>,
    pub hooks: &'a dyn BuildHooks,
    pub og: bool,
    pub archive_ext: &'a str,
    pub archive_format_ba2: bool,
    pub archive_cap: u64,
    pub archive_base: &'a str,
    pub mod_dir: &'a Path,
    pub data_dir: &'a Path,
    pub strings_dir: &'a Path,
    pub output_dir: &'a Path,
    pub manifest: Option<&'a Path>,
}

/// Its players have FusionFramework.dll, which reads LZ4-frame archives.
fn links_fusion_framework(mod_dir: &Path) -> bool {
    std::fs::read_to_string(mod_dir.join("xmake.lua"))
        .is_ok_and(|text| text.contains("fusionframework_use(") || text.contains("fusionui_use("))
}

fn message(text: impl Into<String>) -> BuildError {
    BuildError::Message(text.into())
}

fn io_err(path: &Path) -> impl FnOnce(std::io::Error) -> BuildError + '_ {
    move |source| BuildError::Io { path: path.to_path_buf(), source }
}

pub fn pack_specs(entries: &[ArchiveEntry]) -> Vec<PackEntrySpec> {
    entries
        .iter()
        .map(|entry| PackEntrySpec {
            source_size: Some(entry.size),
            source_path: entry.source_path.clone(),
            archive_path: entry.relative_path.clone(),
        })
        .collect()
}

/// `wanted_compress` is overruled for texture archives that must be compressed.
pub fn native_pack_plan(
    planned: &PlannedArchive,
    output_path: PathBuf,
    target: ArchiveTarget,
    wanted_compress: bool,
    manifest_path: Option<PathBuf>,
) -> Result<PackArchivePlan, BuildError> {
    Ok(PackArchivePlan {
        output_path,
        output_name: planned.output_name.clone(),
        archive_type: target.archive_type(planned.texture_archive).map_err(BuildError::Message)?,
        entries: pack_specs(&planned.entries),
        input_bytes: planned.entries.iter().map(|entry| entry.size).sum(),
        texture_archive: planned.texture_archive,
        compress: target.compresses(planned.texture_archive, wanted_compress),
        manifest_path,
    })
}

/// Tiles every `.dds` under `src_dir` over its copy in `dest_dir`; any texture that cannot be tiled fails the stage.
fn tile_textures_for_xbox(src_dir: &Path, dest_dir: &Path) -> Result<(), BuildError> {
    for entry in WalkDir::new(src_dir).sort_by_file_name().into_iter().filter_map(Result::ok) {
        let source = entry.path();
        if !entry.file_type().is_file() || !has_extension(source, "dds") {
            continue;
        }
        let dest = dest_dir.join(source.strip_prefix(src_dir).unwrap_or(source));
        let bytes = source_vfs::read(source).map_err(io_err(source))?;
        let tiled = tile_dds_for_xbox(&bytes)
            .map_err(|err| message(format!("Xbox texture tiling failed for {}: {err}", source.display())))?;
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent).map_err(io_err(parent))?;
        }
        fs::write(&dest, tiled).map_err(io_err(&dest))?;
    }
    Ok(())
}

fn has_extension(path: &Path, wanted: &str) -> bool {
    path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case(wanted))
}

fn has_files(directory: &Path) -> bool {
    WalkDir::new(directory).into_iter().filter_map(Result::ok).any(|entry| entry.file_type().is_file())
}

fn sorted_children(dir: &Path) -> Result<Vec<PathBuf>, BuildError> {
    if !source_vfs::is_dir(&dir) {
        return Ok(Vec::new());
    }
    let mut children = fs::read_dir(dir)
        .and_then(|read| read.map(|entry| Ok(entry?.path())).collect::<std::io::Result<Vec<PathBuf>>>())
        .map_err(io_err(dir))?;
    children.sort_by_key(|path| {
        let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        (name.to_lowercase(), name)
    });
    Ok(children)
}

fn walk_files(root: &Path) -> Result<Vec<(walkdir::DirEntry, u64)>, BuildError> {
    let read = |err: walkdir::Error| message(format!("cannot read {}: {err}", root.display()));
    let mut files = Vec::new();
    for entry in WalkDir::new(root) {
        let entry = entry.map_err(read)?;
        if entry.file_type().is_file() {
            let size = entry.metadata().map_err(read)?.len();
            files.push((entry, size));
        }
    }
    Ok(files)
}

fn inventory_tree_entries(root: &Path, relative_prefix: &str) -> Result<Vec<ArchiveEntry>, BuildError> {
    if !source_vfs::is_dir(&root) {
        return Ok(Vec::new());
    }
    let prefix = if relative_prefix.is_empty() { String::new() } else { format!("{relative_prefix}/") };
    let mut files: Vec<(String, String, PathBuf, u64)> = walk_files(root)?
        .into_iter()
        .filter(|(entry, _)| !is_precombine_sidecar(entry.path()))
        .map(|(entry, size)| {
            let rel = entry.path().strip_prefix(root).unwrap_or(entry.path()).to_string_lossy().replace('\\', "/");
            let rel = format!("{prefix}{rel}");
            (rel.to_lowercase(), rel, entry.into_path(), size)
        })
        .collect();
    files.sort();
    Ok(files
        .into_iter()
        .map(|(_, relative_path, source_path, size)| ArchiveEntry { relative_path, source_path, size })
        .collect())
}

fn inventory_data_entries(data_dir: &Path, include_textures: bool) -> Result<Vec<ArchiveEntry>, BuildError> {
    let mut entries = Vec::new();
    for child in sorted_children(data_dir)? {
        let name = child.file_name().unwrap_or_default().to_string_lossy().into_owned();
        if source_vfs::is_file(&child) {
            // A precombine .csg/.cdx in data/ belongs beside the plugin, never inside a BA2.
            if !is_precombine_sidecar(&child) {
                let size = fs::metadata(&child).map_err(io_err(&child))?.len();
                entries.push(ArchiveEntry { relative_path: name, source_path: child, size });
            }
        } else if source_vfs::is_dir(&child) && (include_textures || !name.eq_ignore_ascii_case("textures")) {
            entries.extend(inventory_tree_entries(&child, &name)?);
        }
    }
    entries.sort_by_key(|entry| entry.relative_path.to_lowercase());
    Ok(entries)
}

fn inventory_root_strings_entries(strings_dir: &Path) -> Result<Vec<ArchiveEntry>, BuildError> {
    if !source_vfs::is_dir(&strings_dir) {
        return Ok(Vec::new());
    }
    let mut found: Vec<(String, ArchiveEntry)> = walk_files(strings_dir)?
        .into_iter()
        // Dot-prefixed files are orphaned temp-save string tables, never shippable.
        .filter(|(entry, _)| !entry.file_name().to_string_lossy().starts_with('.'))
        .map(|(entry, size)| {
            let posix = entry.path().to_string_lossy().replace('\\', "/");
            let rel = entry.path().strip_prefix(strings_dir).unwrap_or(entry.path()).to_string_lossy().replace('\\', "/");
            (posix.to_lowercase(), ArchiveEntry { relative_path: format!("Strings/{rel}"), source_path: entry.into_path(), size })
        })
        .collect();
    found.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(found.into_iter().map(|(_, entry)| entry).collect())
}

/// `data/**` plus the root `Strings/`, which win over `data/Strings`.
pub fn inventory_packable_entries(
    data_dir: &Path,
    strings_dir: &Path,
    include_textures: bool,
) -> Result<Vec<ArchiveEntry>, BuildError> {
    let mut entries = inventory_data_entries(data_dir, include_textures)?;
    let root_strings = inventory_root_strings_entries(strings_dir)?;
    if !root_strings.is_empty() {
        let shadowed: HashSet<String> = root_strings.iter().map(|entry| entry.relative_path.to_lowercase()).collect();
        entries.retain(|entry| !shadowed.contains(&entry.relative_path.to_lowercase()));
        entries.extend(root_strings);
    }
    Ok(entries)
}

fn remove_dir_if_present(dir: &Path) -> Result<(), BuildError> {
    if source_vfs::is_dir(&dir) {
        fs::remove_dir_all(dir).map_err(io_err(dir))?;
    }
    Ok(())
}

pub fn validate_archive_size(output: &Path, max_bytes: u64) -> Result<(), BuildError> {
    let actual = fs::metadata(output).map_err(io_err(output))?.len();
    if actual > max_bytes {
        return Err(message(format!(
            "{} packed to {actual} bytes, exceeding archive max size {max_bytes} bytes. For texture archives, lower \
             the texture resolution; otherwise increase the archive size cap only if the target platform can tolerate it.",
            output.file_name().unwrap_or_default().to_string_lossy()
        )));
    }
    Ok(())
}

fn is_platform_archive(path: &Path, platform_suffix: &str) -> bool {
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    let Some((_, label)) = stem.split_once(" - ") else { return false };
    match platform_suffix {
        "_xbox" => label.ends_with("_xbox"),
        "_ps" => label.ends_with("_ps"),
        _ => !label.ends_with("_xbox") && !label.ends_with("_ps"),
    }
}

/// Deletes the mod's generated archives in `dir` that this pack did not write and `selected` covers.
pub fn remove_obsolete_archives(
    dir: &Path,
    archive_base: &str,
    extensions: &[&str],
    expected_names: &HashSet<String>,
    selected: &dyn Fn(&Path) -> bool,
) -> Result<(), BuildError> {
    for archive in discover_mod_archives(dir, archive_base, extensions)? {
        let name = archive.file_name().unwrap_or_default().to_string_lossy().into_owned();
        if !expected_names.contains(&name) && selected(&archive) {
            fs::remove_file(&archive).map_err(io_err(&archive))?;
        }
    }
    Ok(())
}

fn find_effects_dir(texture_root: &Path) -> Option<PathBuf> {
    fs::read_dir(texture_root)
        .ok()?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .find(|path| source_vfs::is_dir(&path) && path.file_name().unwrap_or_default().eq_ignore_ascii_case("effects"))
}

fn copy_tree(src: &Path, dest: &Path) -> Result<(), BuildError> {
    for entry in WalkDir::new(src).into_iter().filter_map(Result::ok) {
        let target = dest.join(entry.path().strip_prefix(src).unwrap_or(entry.path()));
        if entry.file_type().is_dir() {
            fs::create_dir_all(&target).map_err(io_err(&target))?;
        } else if entry.file_type().is_file() {
            copy2_fast(entry.path(), &target).map_err(io_err(entry.path()))?;
        }
    }
    Ok(())
}

/// Builds `dest_root/Textures` from `texture_src_dir`, resized (Effects gets its own cap) through the hooks.
fn prepare_texture_root(
    hooks: &dyn BuildHooks,
    texture_src_dir: &Path,
    dest_root: &Path,
    max_res: u32,
    effects_max_res: u32,
) -> Result<(), BuildError> {
    let dest_textures = dest_root.join("Textures");
    remove_dir_if_present(dest_root)?;
    fs::create_dir_all(&dest_textures).map_err(io_err(&dest_textures))?;
    copy_tree(texture_src_dir, &dest_textures)?;
    if max_res > 0 {
        hooks.resize_textures(texture_src_dir, &dest_textures, max_res, &["Effects", "effects"])?;
    }
    if effects_max_res > 0
        && let (Some(src), Some(dest)) = (find_effects_dir(texture_src_dir), find_effects_dir(&dest_textures))
    {
        hooks.resize_textures(&src, &dest, effects_max_res, &[])?;
    }
    Ok(())
}

fn riff_wave_format_tag(payload: &[u8]) -> Option<u16> {
    if payload.len() < 12 || &payload[..4] != b"RIFF" || &payload[8..12] != b"WAVE" {
        return None;
    }
    let mut offset = 12usize;
    while offset + 8 <= payload.len() {
        let chunk_size = u32::from_le_bytes(payload[offset + 4..offset + 8].try_into().unwrap()) as usize;
        let chunk_data = offset + 8;
        let chunk_end = chunk_data + chunk_size;
        if chunk_end > payload.len() {
            return None;
        }
        if &payload[offset..offset + 4] == b"fmt " && chunk_size >= 2 {
            return Some(u16::from_le_bytes([payload[chunk_data], payload[chunk_data + 1]]));
        }
        offset = chunk_end + (chunk_size & 1);
    }
    None
}

fn is_atrac9_wave(payload: &[u8]) -> bool {
    if riff_wave_format_tag(payload) != Some(0xFFFE) {
        return false;
    }
    let mut offset = 12usize;
    while offset + 8 <= payload.len() {
        let chunk_size = u32::from_le_bytes(payload[offset + 4..offset + 8].try_into().unwrap()) as usize;
        let chunk_data = offset + 8;
        let chunk_end = chunk_data + chunk_size;
        if chunk_end > payload.len() {
            return false;
        }
        if &payload[offset..offset + 4] == b"fmt " {
            return chunk_size >= 40 && payload[chunk_data + 24..chunk_data + 40] == ATRAC9_SUBFORMAT_GUID;
        }
        offset = chunk_end + (chunk_size & 1);
    }
    false
}

fn fuz_audio_offset(fuz: &[u8], source: &Path) -> Result<usize, BuildError> {
    if fuz.len() < 12 || &fuz[..4] != b"FUZE" {
        return Err(message(format!("invalid FUZ file for PlayStation: {}", source.display())));
    }
    let lip_size = u32::from_le_bytes(fuz[8..12].try_into().unwrap()) as usize;
    let audio_offset = 12 + lip_size;
    if audio_offset > fuz.len() {
        return Err(message(format!("invalid FUZ lip size for PlayStation: {}", source.display())));
    }
    Ok(audio_offset)
}

fn fuz_embeds_atrac9(path: &Path) -> Result<bool, BuildError> {
    let payload = source_vfs::read(path).map_err(io_err(path))?;
    if payload.len() < 12 || &payload[..4] != b"FUZE" {
        return Ok(false);
    }
    let audio_offset = 12 + u32::from_le_bytes(payload[8..12].try_into().unwrap()) as usize;
    Ok(audio_offset <= payload.len() && is_atrac9_wave(&payload[audio_offset..]))
}

fn repack_playstation_fuz(source_fuz: &Path, source_audio: &Path, output_fuz: &Path, require_at9: bool) -> Result<(), BuildError> {
    let fuz = source_vfs::read(source_fuz).map_err(io_err(source_fuz))?;
    let audio_offset = fuz_audio_offset(&fuz, source_fuz)?;
    let audio = source_vfs::read(source_audio).map_err(io_err(source_audio))?;
    match riff_wave_format_tag(&audio) {
        Some(tag) if !(0x0160..=0x0166).contains(&tag) => {}
        _ => return Err(message(format!("PlayStation FUZ companion is not supported audio: {}", source_audio.display()))),
    }
    if require_at9 && !is_atrac9_wave(&audio) {
        return Err(message(format!("PlayStation FUZ companion is not ATRAC9: {}", source_audio.display())));
    }
    if let Some(parent) = output_fuz.parent() {
        fs::create_dir_all(parent).map_err(io_err(parent))?;
    }
    let mut output = fuz[..audio_offset].to_vec();
    output.extend_from_slice(&audio);
    fs::write(output_fuz, output).map_err(io_err(output_fuz))
}

fn relative_suffix_lower(relative_path: &str) -> String {
    let name = relative_path.rsplit('/').next().unwrap_or("");
    match name.rfind('.') {
        Some(dot) if dot > 0 => name[dot..].to_lowercase(),
        _ => String::new(),
    }
}

fn relative_with_extension(relative_path: &str, ext: &str) -> String {
    let name_start = relative_path.rfind('/').map_or(0, |slash| slash + 1);
    let stem_end = match relative_path[name_start..].rfind('.') {
        Some(dot) if dot > 0 => name_start + dot,
        _ => relative_path.len(),
    };
    format!("{}.{ext}", &relative_path[..stem_end])
}

fn relative_to_path(root: &Path, relative_path: &str) -> PathBuf {
    relative_path.split('/').fold(root.to_path_buf(), |path, part| path.join(part))
}

fn entry_for(relative_path: String, source_path: PathBuf) -> Result<ArchiveEntry, BuildError> {
    let size = fs::metadata(&source_path).map_err(io_err(&source_path))?.len();
    Ok(ArchiveEntry { relative_path, source_path, size })
}

/// Swaps XWM/FUZ audio for what PlayStation reads: companion WAV (or ATRAC9 when `convert_to_at9`) repacked into
/// FUZ.
fn prepare_playstation_audio_entries(
    entries: Vec<ArchiveEntry>,
    temp_dir: &Path,
    convert_to_at9: bool,
    encoder: Option<crate::packer::At9Encoder>,
) -> Result<Vec<ArchiveEntry>, BuildError> {
    let existing_at9: HashMap<String, PathBuf> = entries
        .iter()
        .filter(|entry| relative_suffix_lower(&entry.relative_path) == ".at9")
        .map(|entry| (entry.relative_path.to_lowercase(), entry.source_path.clone()))
        .collect();
    let mut encoded_at9: HashMap<String, PathBuf> = HashMap::new();
    let mut prepared = Vec::new();
    let mut missing_wavs = Vec::new();
    let mut emitted_paths: HashSet<String> = HashSet::new();
    let audio_dir = temp_dir.join("ps_audio");

    let mut at9_for = |source_wav: &Path, relative_at9: &str| -> Result<PathBuf, BuildError> {
        let key = relative_at9.to_lowercase();
        if let Some(existing) = existing_at9.get(&key) {
            return Ok(existing.clone());
        }
        if !encoded_at9.contains_key(&key) {
            let output = relative_to_path(&audio_dir.join("at9"), relative_at9);
            if let Some(parent) = output.parent() {
                fs::create_dir_all(parent).map_err(io_err(parent))?;
            }
            let encode = encoder.ok_or_else(|| message("ATRAC9 encoder is not available"))?;
            encode(source_wav, &output)?;
            encoded_at9.insert(key.clone(), output);
        }
        Ok(encoded_at9[&key].clone())
    };

    for entry in entries {
        let suffix = relative_suffix_lower(&entry.relative_path);
        if !convert_to_at9 && suffix != ".xwm" && suffix != ".fuz" {
            prepared.push(entry);
            continue;
        }
        if convert_to_at9 && !matches!(suffix.as_str(), ".wav" | ".xwm" | ".fuz") {
            if emitted_paths.insert(entry.relative_path.to_lowercase()) {
                prepared.push(entry);
            }
            continue;
        }

        let wav_path = if suffix == ".wav" { entry.source_path.clone() } else { entry.source_path.with_extension("wav") };
        if convert_to_at9 && suffix == ".fuz" && !source_vfs::is_file(&wav_path) {
            let relative_at9 = relative_with_extension(&entry.relative_path, "at9");
            if let Some(source_at9) = existing_at9.get(&relative_at9.to_lowercase()) {
                let output_fuz = relative_to_path(&audio_dir, &entry.relative_path);
                repack_playstation_fuz(&entry.source_path, source_at9, &output_fuz, true)?;
                prepared.push(entry_for(entry.relative_path, output_fuz)?);
                continue;
            }
            if fuz_embeds_atrac9(&entry.source_path)? {
                prepared.push(entry);
                continue;
            }
        }
        if !source_vfs::is_file(&wav_path) {
            missing_wavs.push(entry.relative_path);
            continue;
        }

        if convert_to_at9 && (suffix == ".wav" || suffix == ".xwm") {
            let relative_at9 = relative_with_extension(&entry.relative_path, "at9");
            let key = relative_at9.to_lowercase();
            if !emitted_paths.contains(&key) && !existing_at9.contains_key(&key) {
                let source_at9 = at9_for(&wav_path, &relative_at9)?;
                prepared.push(entry_for(relative_at9, source_at9)?);
                emitted_paths.insert(key);
            }
            continue;
        }
        if suffix == ".xwm" {
            continue;
        }

        let output_fuz = relative_to_path(&audio_dir, &entry.relative_path);
        let source_audio = if convert_to_at9 {
            at9_for(&wav_path, &relative_with_extension(&entry.relative_path, "at9"))?
        } else {
            wav_path
        };
        repack_playstation_fuz(&entry.source_path, &source_audio, &output_fuz, convert_to_at9)?;
        prepared.push(entry_for(entry.relative_path, output_fuz)?);
    }

    if !missing_wavs.is_empty() {
        let examples = missing_wavs.iter().take(3).cloned().collect::<Vec<_>>().join(", ");
        let extra = if missing_wavs.len() > 3 { format!(" (+{} more)", missing_wavs.len() - 3) } else { String::new() };
        return Err(message(format!(
            "PlayStation audio requires a companion WAV for every XWM/FUZ file: {examples}{extra}"
        )));
    }
    Ok(prepared)
}

struct Platform {
    name: &'static str,
    suffix: &'static str,
    max_res: u32,
    effects_max_res: u32,
    xbox: bool,
    ps: bool,
}

pub(crate) fn pack_platforms(ctx: &StageCtx, progress: Emit) -> Result<(), BuildError> {
    let opts = ctx.opts;
    let mut platforms = Vec::new();
    if opts.pc {
        let effects = opts.pc_effects_max_res.unwrap_or(opts.pc_max_res);
        platforms.push(Platform { name: "pc", suffix: "", max_res: opts.pc_max_res, effects_max_res: effects, xbox: false, ps: false });
    }
    if opts.xbox {
        let effects = opts.xbox_effects_max_res.unwrap_or(opts.xbox_max_res);
        platforms.push(Platform { name: "xbox", suffix: "_xbox", max_res: opts.xbox_max_res, effects_max_res: effects, xbox: true, ps: false });
    }
    if opts.ps {
        let effects = opts.ps_effects_max_res.unwrap_or(opts.ps_max_res);
        platforms.push(Platform { name: "ps", suffix: "_ps", max_res: opts.ps_max_res, effects_max_res: effects, xbox: false, ps: true });
    }

    let temp_dir = ctx.mod_dir.join("_deploy_tmp");
    let result = platforms.iter().try_for_each(|platform| pack_platform(ctx, platform, &temp_dir, &mut *progress));
    let cleanup = remove_dir_if_present(&temp_dir);
    result.and(cleanup)
}

fn pack_platform(ctx: &StageCtx, platform: &Platform, temp_dir: &Path, progress: Emit) -> Result<(), BuildError> {
    let opts = ctx.opts;
    let game = opts.game.as_str();
    let suffix = platform.suffix;
    let tex_src_dir = ctx.data_dir.join("Textures");
    let stage_textures = (platform.max_res > 0 || platform.effects_max_res > 0 || platform.xbox)
        && source_vfs::is_dir(&tex_src_dir)
        && has_files(&tex_src_dir);

    remove_dir_if_present(temp_dir)?;

    progress("Scanning archive inputs");
    let mut entries = inventory_packable_entries(ctx.data_dir, ctx.strings_dir, !stage_textures)?;
    progress(&format!(
        "Archive inventory: platform={} files={} bytes={:.1} MB",
        platform.name,
        entries.len(),
        entries.iter().map(|entry| entry.size).sum::<u64>() as f64 / (1024.0 * 1024.0)
    ));
    if platform.ps {
        progress("Preparing PlayStation audio...");
        entries = prepare_playstation_audio_entries(entries, temp_dir, opts.ps_at9, opts.at9_encoder)?;
    }

    if stage_textures {
        let stage_name = format!("textures_{}", platform.name);
        let source_root = temp_dir.join(format!("{stage_name}_src"));
        progress(&format!("Staging {} textures...", platform.name));
        prepare_texture_root(ctx.hooks, &tex_src_dir, &source_root, platform.max_res, platform.effects_max_res)?;
        let stage_root = if platform.xbox {
            progress("Tiling textures for Xbox...");
            let tiled_root = temp_dir.join(&stage_name);
            remove_dir_if_present(&tiled_root)?;
            fs::create_dir_all(&tiled_root).map_err(io_err(&tiled_root))?;
            copy_tree(&source_root, &tiled_root)?;
            tile_textures_for_xbox(&source_root.join("Textures"), &tiled_root.join("Textures"))?;
            tiled_root
        } else {
            source_root
        };
        entries.extend(inventory_tree_entries(&stage_root.join("Textures"), "Textures")?);
    }

    let plans = plan_archive_outputs(
        ctx.archive_base,
        &entries,
        ctx.archive_ext,
        suffix,
        Some(ctx.archive_cap),
        Some(game),
        opts.expanded_archives,
    )?;
    let expected_names: HashSet<String> = plans.iter().map(|plan| plan.output_name.clone()).collect();
    let pc = !platform.xbox && !platform.ps;
    let target = ArchiveTarget {
        game,
        xbox: platform.xbox,
        ps: platform.ps,
        og: ctx.og,
        lz4: opts.lz4 && pc,
        faster_archives: pc
            && game == "fo4"
            && opts.faster_archives.unwrap_or_else(|| !opts.lz4 && links_fusion_framework(ctx.mod_dir)),
    };
    let mut native_plans = Vec::with_capacity(plans.len());
    for plan in &plans {
        let output_path = ctx.output_dir.join(&plan.output_name);
        let reference = temp_dir.join(format!("{}{suffix}_reference_manifest.json", plan.label.to_lowercase()));
        let manifest_path = write_reference_manifest(&output_path, &reference)
            .map_err(BuildError::Message)?
            .or_else(|| ctx.manifest.map(Path::to_path_buf));
        // Xbox BA2s compress only textures.
        let compress = !(platform.xbox && ctx.archive_format_ba2);
        native_plans.push(native_pack_plan(plan, output_path, target, compress, manifest_path)?);
    }

    let workers = if opts.archive_workers > 0 { opts.archive_workers } else { default_native_archive_workers() };
    pack_archive_plans(&native_plans, workers, |event| {
        progress(&event.message);
        Ok(())
    })
    .map_err(BuildError::Message)?;
    if opts.expanded_archives {
        for plan in &native_plans {
            validate_archive_size(&plan.output_path, ctx.archive_cap)?;
        }
    }
    remove_obsolete_archives(ctx.output_dir, ctx.archive_base, &[ctx.archive_ext], &expected_names, &|archive| {
        is_platform_archive(archive, suffix)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: &Path, bytes: &[u8]) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }

    fn riff(format_tag: u16) -> Vec<u8> {
        let mut fmt = vec![0u8; 16];
        fmt[..2].copy_from_slice(&format_tag.to_le_bytes());
        let mut wave = b"RIFF\0\0\0\0WAVEfmt ".to_vec();
        wave.extend_from_slice(&16u32.to_le_bytes());
        wave.extend_from_slice(&fmt);
        wave
    }

    fn fuz(lip: &[u8], audio: &[u8]) -> Vec<u8> {
        let mut out = b"FUZE\x01\0\0\0".to_vec();
        out.extend_from_slice(&(lip.len() as u32).to_le_bytes());
        out.extend_from_slice(lip);
        out.extend_from_slice(audio);
        out
    }

    #[test]
    fn platform_archive_detection_reads_the_label() {
        assert!(is_platform_archive(Path::new("M - Main_xbox.ba2"), "_xbox"));
        assert!(!is_platform_archive(Path::new("M - Main_xbox.ba2"), ""));
        assert!(is_platform_archive(Path::new("M - Main.ba2"), ""));
        assert!(!is_platform_archive(Path::new("M.ba2"), ""));
    }

    #[test]
    fn inventory_skips_sidecars_and_dot_strings_and_sorts_case_insensitively() {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().join("data");
        write(&data.join("Meshes/b.nif"), b"1");
        write(&data.join("Meshes/A.nif"), b"22");
        write(&data.join("Textures/t.dds"), b"3");
        write(&data.join("Mod.cdx"), b"x");
        write(&data.join("root.txt"), b"4");
        let rels = |entries: Vec<ArchiveEntry>| entries.into_iter().map(|e| e.relative_path).collect::<Vec<_>>();
        assert_eq!(rels(inventory_data_entries(&data, false).unwrap()), ["Meshes/A.nif", "Meshes/b.nif", "root.txt"]);
        assert!(!rels(inventory_data_entries(&data, false).unwrap()).iter().any(|rel| rel.starts_with("Textures")));
        assert!(rels(inventory_data_entries(&data, true).unwrap()).contains(&"Textures/t.dds".to_string()));

        let strings = tmp.path().join("Strings");
        write(&strings.join("M_en.STRINGS"), b"s");
        write(&strings.join(".M.tmp_en.STRINGS"), b"s");
        assert_eq!(rels(inventory_root_strings_entries(&strings).unwrap()), ["Strings/M_en.STRINGS"]);
    }

    #[test]
    fn playstation_audio_swaps_xwm_for_companion_wav_fuz() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("src");
        write(&src.join("a.fuz"), &fuz(b"lip", b"xwm-audio"));
        write(&src.join("a.wav"), &riff(1));
        write(&src.join("b.xwm"), b"xwm");
        write(&src.join("b.wav"), &riff(1));
        write(&src.join("c.nif"), b"nif");
        let entries: Vec<ArchiveEntry> = ["a.fuz", "b.xwm", "c.nif"]
            .iter()
            .map(|name| ArchiveEntry { relative_path: format!("Sound/{name}"), source_path: src.join(name), size: 1 })
            .collect();
        let prepared = prepare_playstation_audio_entries(entries, &tmp.path().join("t"), false, None).unwrap();
        let rels: Vec<&str> = prepared.iter().map(|e| e.relative_path.as_str()).collect();
        assert_eq!(rels, ["Sound/a.fuz", "Sound/c.nif"]);
        let repacked = source_vfs::read(&prepared[0].source_path).unwrap();
        assert_eq!(&repacked[..15], &fuz(b"lip", b"")[..]);
        assert_eq!(&repacked[15..], &riff(1)[..]);
    }

    #[test]
    fn playstation_audio_rejects_unsupported_and_missing_companions() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("src");
        write(&src.join("a.fuz"), &fuz(b"", b""));
        write(&src.join("a.wav"), &riff(0x0161));
        let entry = |name: &str| ArchiveEntry { relative_path: name.into(), source_path: src.join(name), size: 1 };
        let err = prepare_playstation_audio_entries(vec![entry("a.fuz")], &tmp.path().join("t"), false, None).unwrap_err();
        assert!(err.to_string().starts_with("PlayStation FUZ companion is not supported audio"), "{err}");
        write(&src.join("x1.xwm"), b"1");
        write(&src.join("x2.xwm"), b"1");
        write(&src.join("x3.xwm"), b"1");
        write(&src.join("x4.xwm"), b"1");
        let many: Vec<_> = ["x1.xwm", "x2.xwm", "x3.xwm", "x4.xwm"].iter().map(|n| entry(n)).collect();
        let err = prepare_playstation_audio_entries(many, &tmp.path().join("t"), false, None).unwrap_err();
        assert_eq!(
            err.to_string(),
            "PlayStation audio requires a companion WAV for every XWM/FUZ file: x1.xwm, x2.xwm, x3.xwm (+1 more)"
        );
    }

    #[test]
    fn at9_conversion_needs_an_encoder_and_uses_it() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("src");
        write(&src.join("a.wav"), &riff(1));
        let entry = ArchiveEntry { relative_path: "Sound/a.wav".into(), source_path: src.join("a.wav"), size: 1 };
        let err = prepare_playstation_audio_entries(vec![entry.clone()], &tmp.path().join("t"), true, None).unwrap_err();
        assert_eq!(err.to_string(), "ATRAC9 encoder is not available");
        let encoder = |_: &Path, out: &Path| fs::write(out, b"at9").map_err(io_err(out));
        let prepared = prepare_playstation_audio_entries(vec![entry], &tmp.path().join("t"), true, Some(&encoder)).unwrap();
        assert_eq!(prepared[0].relative_path, "Sound/a.at9");
    }
}

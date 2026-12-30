//! Triage-driven FO76→FO4 texture conversion: PassThrough byte-copies, PerTexel mip-preserving u8
//! transforms, BundleRecompile via the legacy shader math, and BC7 GPU encodes through one submission
//! thread (GpuService). Consumed by the `convert_textures_v2` phase.

use conv_core::error::ConversionError;
pub mod bc5_endpoint_shift;
pub mod native_textures;
pub mod gpu_service;
pub mod materials;
pub mod triage;

mod cubemaps;
mod executors;

pub use gpu_service::GpuService;
pub use triage::{TextureTask, triage_request, triage_terrain_request};

/// Stable interface: do not rename.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TriageClass {
    PassThrough,
    PerTexel,
    BundleRecompile,
}

#[derive(Debug)]
pub struct TextureJob {
    pub output_dir: std::path::PathBuf,
    pub tasks: Vec<TextureTask>,
}

/// Zeroes the blue channel in place; the u8 equivalent of `fo76_normalized_normal_to_fo4_buffer`.
pub fn kernel_normal_zero_b(rgba: &mut [u8]) {
    let _timer =
        directxtex_native::profiling::Timer::new(directxtex_native::profiling::Stage::Material);
    for px in rgba.chunks_exact_mut(4) {
        px[2] = 0;
    }
}

use std::any::Any;
use std::collections::{HashMap, HashSet};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Instant;

use materials_native::texture_convert::{
    TextureConversionParamsPayload, TexturePathInput, TexturePathOutput, TextureSetPathRequest,
};

use crate::phase::textures::{
    TextureEntry, TextureWorkItem, bucket_textures_by_output_subdir, build_request,
    build_texture_work_items, enumerate_source_textures, game_texture_suffixes,
    group_is_base_owned, output_exists_in_target_game, output_is_base_overwrite_allowed,
    output_overwrites_target,
};
use crate::terrain_textures::manifest::TerrainTextureJob;
use executors::TextureOut;

#[derive(Debug, Clone)]
pub struct TextureEntryIn {
    pub source_path: String,
    pub output_subpath: Option<String>,
}

pub struct TextureEngineParams {
    pub source_extracted: PathBuf,
    pub source_inventory: Option<std::sync::Arc<crate::source_inventory::SourceAssetInventory>>,
    /// `<mod>/data`; outputs land under `data_root/Textures/...`.
    pub data_root: PathBuf,
    pub source_game: String,
    pub target_game: String,
    /// Explicit input list, ignored when `convert_all` is set.
    pub textures: Vec<TextureEntryIn>,
    pub terrain_jobs: Vec<TerrainTextureJob>,
    pub convert_all: bool,
    pub pbr_carry: bool,
    pub landscape_mip_flooding: bool,
    /// Run-init product, consumed and never built here.
    pub relocation_members: HashSet<String>,
    /// Also convert every relocated base texture (whole-game runs); a user mod relocates only its own.
    pub append_relocation_members: bool,
    pub namespace: String,
    /// Target-game dirs for the diffuse-keyed base-owned skip.
    pub target_dirs: Vec<PathBuf>,
    pub target_assets: Option<std::sync::Arc<crate::target_assets::TargetAssetStore>>,
    /// Data-relative prefixes exempt from the base-owned skip, so the source game's version of a kit overwrites the target's.
    pub base_overwrite_prefixes: Vec<String>,
    /// Native copies at these exact paths overwrite the target's file
    /// (`ConversionRun::native_overwrite_paths`); derived outputs never do.
    pub base_overwrite_paths: HashSet<String>,
    pub skip_existing: bool,
    pub use_gpu: bool,
    pub gpu_min_pixels: u32,
    pub gpu_queue_cap: usize,
    pub workers: Option<usize>,
    pub conv_params: TextureConversionParamsPayload,
    pub format_overrides: HashMap<String, String>,
    /// The run's archive writer, read only by `skip_existing` (stream mode archives an output instead of writing it loose).
    pub sink: Option<std::sync::Arc<crate::sinks::SinkSet>>,
    /// FO76 native materials/NIFs retain source texture bindings; only terrain needs FO4-derived maps.
    pub native_copy: bool,
}

#[derive(Debug, Default, Clone, Copy)]
pub struct ClassCounters {
    pub pass_through: u64,
    pub per_texel: u64,
    /// Subset of `per_texel` that ran on the legacy residue path (source mips not box-consistent with mip0).
    pub per_texel_demoted: u64,
    pub bundle: u64,
    pub legacy_residue: u64,
    /// Cumulative worker-time per class in ms. Sums across workers, so it can exceed wall clock.
    pub pass_through_ms: u64,
    pub per_texel_ms: u64,
    pub bundle_ms: u64,
    pub legacy_residue_ms: u64,
}

#[derive(Debug, Default)]
pub struct TextureEngineReport {
    pub groups: u64,
    pub outputs_written: u64,
    pub failed: u64,
    pub errors: Vec<String>,
    pub skipped_existing: u64,
    pub skipped_base_owned_groups: u64,
    pub skipped_base_owned_outputs: u64,
    /// Retained for report compatibility; terrain jobs do not suppress regular groups.
    pub skipped_terrain_groups: u64,
    pub no_request_groups: u64,
    pub mip_flooded_outputs: u64,
    pub class: ClassCounters,
    pub gpu: gpu_service::GpuServiceStats,
    pub timings: directxtex_native::profiling::Timings,
    pub elapsed_ms: u64,
}

#[derive(Default)]
struct GroupOutcome {
    timings: directxtex_native::profiling::Timings,
    outputs_written: u64,
    failed: u64,
    skipped_existing: u64,
    skipped_base_owned_groups: u64,
    skipped_base_owned_outputs: u64,
    no_request_groups: u64,
    mip_flooded_outputs: u64,
    error_messages: Vec<String>,
    pass_through: u64,
    per_texel: u64,
    per_texel_demoted: u64,
    bundle: u64,
    legacy_residue: u64,
    pass_through_ms: u64,
    per_texel_ms: u64,
    bundle_ms: u64,
    legacy_residue_ms: u64,
}

fn panic_payload_to_string(payload: &(dyn Any + Send)) -> String {
    if let Some(s) = payload.downcast_ref::<&'static str>() {
        (*s).to_string()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "<unknown payload>".to_string()
    }
}

fn texture_group_label(item: &TextureWorkItem) -> String {
    item.group
        .files
        .first()
        .map(|(path, role)| format!("{} ({role})", path.display()))
        .unwrap_or_else(|| item.output_dir.display().to_string())
}

fn texture_task_label(task: &TextureTask) -> String {
    match task {
        TextureTask::Single { input, output, .. }
        | TextureTask::SingleResidue { input, output } => {
            format!("{} -> {}", input.path.display(), output.path.display())
        }
        TextureTask::Bundle {
            diffuse,
            reflectivity,
            lighting,
            ..
        } => format!(
            "bundle {}, {}, {}",
            diffuse.path.display(),
            reflectivity.path.display(),
            lighting.path.display()
        ),
        TextureTask::SpecGloss {
            reflectivity,
            lighting,
            out_specular,
        } => format!(
            "specgloss {}, {} -> {}",
            reflectivity.path.display(),
            lighting.path.display(),
            out_specular.path.display()
        ),
        TextureTask::StarfieldPbr {
            diffuse,
            metallic,
            roughness,
            out_diffuse,
            out_specular,
            ..
        } => format!(
            "starfield pbr {}, {}, {} -> {}, {}",
            diffuse.path.display(),
            metallic.path.display(),
            roughness.path.display(),
            out_diffuse.path.display(),
            out_specular.path.display()
        ),
        TextureTask::LegacySpecGloss {
            normal,
            envmask,
            out_specular,
            ..
        } => format!(
            "legacy specgloss {}{} -> {}",
            normal.path.display(),
            envmask
                .as_ref()
                .map(|mask| format!(", {}", mask.path.display()))
                .unwrap_or_default(),
            out_specular.path.display()
        ),
        TextureTask::LegacySpecMap { input, output } => format!(
            "legacy spec map {} -> {}",
            input.path.display(),
            output.path.display()
        ),
        TextureTask::StarOpacity { input, output } => format!("star opacity {} -> {}", input.path.display(), output.path.display()),
        TextureTask::CubemapNormalize { input, output } => format!(
            "cubemap {} -> {}",
            input.path.display(),
            output.path.display()
        ),
    }
}

fn path_with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut value = path.as_os_str().to_owned();
    value.push(suffix);
    PathBuf::from(value)
}

struct TerrainFallbackInputs {
    _directory: tempfile::TempDir,
    flat_normal: PathBuf,
    dielectric_reflectivity: PathBuf,
}

fn create_starfield_terrain_fallbacks() -> Result<TerrainFallbackInputs, ConversionError> {
    let directory = tempfile::Builder::new()
        .prefix("bacup-sf-terrain-")
        .tempdir()
        .map_err(|error| ConversionError::context(format!("create Starfield terrain fallback directory: {error}"), error))?;
    let flat_normal = directory.path().join("flat_normal.dds");
    let dielectric_reflectivity = directory.path().join("dielectric_reflectivity.dds");
    let pixels = 4 * 4;
    directxtex_native::write_dds_rgba_image(
        &flat_normal,
        4,
        4,
        &[128, 128, 255, 255].repeat(pixels),
        "R8G8B8A8_UNORM",
        false,
    )
    .map_err(|error| ConversionError::context(format!("write flat terrain normal fallback: {error}"), error))?;
    directxtex_native::write_dds_rgba_image(
        &dielectric_reflectivity,
        4,
        4,
        &[0, 0, 0, 255].repeat(pixels),
        "R8G8B8A8_UNORM",
        false,
    )
    .map_err(|error| ConversionError::context(format!("write dielectric terrain reflectivity fallback: {error}"), error))?;
    Ok(TerrainFallbackInputs {
        _directory: directory,
        flat_normal,
        dielectric_reflectivity,
    })
}

/// The raw bank's `<prefix>_source_{d,n,l,r}.dds`: d/n/l are byte copies, `_r` is normalized
/// by `executors::execute_raw_reflectance` (input `None` when the TXST has no `_r`).
struct TerrainSourceCopies {
    pass_through: Vec<(TexturePathInput, TexturePathOutput)>,
    reflectance: Option<(Option<TexturePathInput>, TexturePathOutput)>,
}

fn terrain_source_copies(job: &TerrainTextureJob, params: &TextureEngineParams)
    -> Result<TerrainSourceCopies, ConversionError>
{
    let Some(prefix) = job.raw_source_prefix.as_deref() else {
        return Ok(TerrainSourceCopies { pass_through: Vec::new(), reflectance: None });
    };
    let prefix = prefix.trim().replace('\\', "/");
    let expected = format!("{}_source", job.output_prefix.trim().replace('\\', "/"));
    if params.source_game != "fo76" || params.target_game != "fo4" || prefix != expected ||
        Path::new(&prefix).components().any(|part| matches!(part,
            std::path::Component::ParentDir | std::path::Component::RootDir | std::path::Component::Prefix(_))) {
        return Err(ConversionError::InvalidData("invalid raw FO76 terrain output prefix".into()));
    }
    let base = params.data_root.join(prefix);
    let pass_through = [("diffuse", "d", &job.diffuse_path), ("normal", "n", &job.normal_path), ("lighting", "l", &job.lighting_path)]
        .into_iter().map(|(role, suffix, path)| {
            if path.trim().is_empty() || !source_vfs::is_file(&Path::new(path)) {
                return Err(ConversionError::InvalidData(format!("raw FO76 terrain {role} source is unavailable: {path}")));
            }
            Ok((TexturePathInput { role: role.into(), path: PathBuf::from(path) },
                TexturePathOutput { role: role.into(), path: path_with_suffix(&base, &format!("_{suffix}.dds")), format: String::new() }))
        }).collect::<Result<Vec<_>, ConversionError>>()?;
    let reflectivity = job.reflectivity_path.trim();
    let input = if reflectivity.is_empty() {
        None
    } else if source_vfs::is_file(&Path::new(reflectivity)) {
        Some(TexturePathInput { role: "reflectivity".into(), path: PathBuf::from(reflectivity) })
    } else {
        return Err(ConversionError::InvalidData(format!("raw FO76 terrain reflectivity source is unavailable: {reflectivity}")));
    };
    let output = TexturePathOutput { role: "reflectivity".into(), path: path_with_suffix(&base, "_r.dds"), format: String::new() };
    Ok(TerrainSourceCopies { pass_through, reflectance: Some((input, output)) })
}

fn terrain_output_base(job: &TerrainTextureJob, params: &TextureEngineParams) -> Result<PathBuf, ConversionError> {
    let prefix = job.output_prefix.trim().replace('\\', "/");
    let relative = Path::new(&prefix);
    if prefix.is_empty()
        || relative.components().any(|component| {
            matches!(
                component,
                std::path::Component::ParentDir
                    | std::path::Component::RootDir
                    | std::path::Component::Prefix(_)
            )
        })
    {
        return Err(ConversionError::InvalidData(format!(
            "invalid terrain texture output prefix: {}",
            job.output_prefix
        )));
    }
    Ok(params.data_root.join(relative))
}

fn terrain_texture_request(
    job: &TerrainTextureJob,
    params: &TextureEngineParams,
    fallbacks: Option<&TerrainFallbackInputs>,
) -> Result<TextureSetPathRequest, ConversionError> {
    let output_base = terrain_output_base(job, params)?;
    for (role, value) in [
        ("diffuse", &job.diffuse_path),
        ("lighting", &job.lighting_path),
    ] {
        if value.trim().is_empty() {
            return Err(ConversionError::InvalidData(format!(
                "terrain texture job {} has no {role} input",
                job.output_prefix
            )));
        }
    }

    let normal = if job.normal_path.trim().is_empty() {
        fallbacks
            .map(|value| value.flat_normal.clone())
            .ok_or_else(|| {
                ConversionError::InvalidData(format!(
                    "terrain texture job {} has no normal input",
                    job.output_prefix
                ))
            })?
    } else {
        PathBuf::from(&job.normal_path)
    };
    let reflectivity = if job.reflectivity_path.trim().is_empty() {
        fallbacks
            .map(|value| value.dielectric_reflectivity.clone())
            .ok_or_else(|| {
                ConversionError::InvalidData(format!(
                    "terrain texture job {} has no reflectivity input",
                    job.output_prefix
                ))
            })?
    } else {
        PathBuf::from(&job.reflectivity_path)
    };

    Ok(TextureSetPathRequest {
        source_game: params.source_game.clone(),
        target_game: params.target_game.clone(),
        inputs: vec![
            TexturePathInput {
                role: "diffuse".to_owned(),
                path: PathBuf::from(&job.diffuse_path),
            },
            TexturePathInput {
                role: "normal".to_owned(),
                path: normal,
            },
            TexturePathInput {
                role: "reflectivity".to_owned(),
                path: reflectivity,
            },
            TexturePathInput {
                role: "lighting".to_owned(),
                path: PathBuf::from(&job.lighting_path),
            },
        ],
        outputs: vec![
            TexturePathOutput {
                role: "diffuse".to_owned(),
                path: path_with_suffix(&output_base, "_d.dds"),
                format: "BC7_UNORM".to_owned(),
            },
            TexturePathOutput {
                role: "normal".to_owned(),
                path: path_with_suffix(&output_base, "_n.dds"),
                format: "BC5_UNORM".to_owned(),
            },
            TexturePathOutput {
                role: "specular".to_owned(),
                path: path_with_suffix(&output_base, "_s.dds"),
                format: "BC5_UNORM".to_owned(),
            },
            TexturePathOutput {
                role: "glow".to_owned(),
                path: path_with_suffix(&output_base, "_g.dds"),
                format: "BC7_UNORM".to_owned(),
            },
        ],
        params: params.conv_params,
        use_gpu: params.use_gpu,
        gpu_min_pixels: params.gpu_min_pixels,
        parallel_compression: false,
    })
}

/// Runs every texture group and terrain bundle as a job on `core` (the run's sink and budget;
/// `params.data_root` must be the sink's `data/`).
pub fn run_texture_engine(
    params: &TextureEngineParams,
    core: &crate::run::AssetJobCore,
    cancel: &AtomicBool,
    progress: Option<&(dyn Fn(u64, u64) + Sync)>,
) -> Result<TextureEngineReport, ConversionError> {
    let source_game = params.source_game.to_ascii_lowercase();
    let target_game = params.target_game.to_ascii_lowercase();
    let supported_source = matches!(
        source_game.as_str(),
        "fo76" | "fnv" | "fo3" | "oblivion" | "skyrim" | "skyrimse" | "starfield"
    );
    if !supported_source || target_game != "fo4" {
        return Err(ConversionError::InvalidData(format!(
            "texture_engine supports fo76/fnv/fo3/oblivion/skyrimse/starfield -> fo4 only (got {}->{})",
            params.source_game, params.target_game
        )));
    }
    let started = Instant::now();
    let source_suffixes = game_texture_suffixes(&source_game);
    let target_suffixes = game_texture_suffixes("fo4");

    let mut entries: Vec<TextureEntry> = if params.convert_all {
        enumerate_source_textures_with_inventory(
            &params.source_extracted,
            params.source_inventory.as_deref(),
        )
        .into_iter()
        .map(|source_path| TextureEntry {
            source_path,
            output_subpath: None,
        })
        .collect()
    } else {
        params
            .textures
            .iter()
            .map(|e| TextureEntry {
                source_path: e.source_path.clone(),
                output_subpath: e.output_subpath.clone(),
            })
            .collect()
    };

    if !params.namespace.is_empty() && !params.relocation_members.is_empty() {
        let mut dual_copies = Vec::new();
        for entry in entries.iter_mut() {
            let key = crate::relocation::member_key_for_source_path(
                &entry.source_path,
                &params.source_extracted,
            );
            if params.relocation_members.contains(&key) {
                let relocated = TextureEntry {
                    source_path: entry.source_path.clone(),
                    output_subpath: Some(crate::relocation::insert_namespace_after_root(
                        &key,
                        &params.namespace,
                    )),
                };
                // A member that also overwrites FO4's file is written at both paths.
                if params.base_overwrite_paths.contains(&key) {
                    dual_copies.push(relocated);
                } else {
                    *entry = relocated;
                }
            }
        }
        entries.extend(dual_copies);
        let mut existing: HashSet<String> = entries
            .iter()
            .map(|e| {
                crate::relocation::member_key_for_source_path(
                    &e.source_path,
                    &params.source_extracted,
                )
            })
            .collect();
        for member in params.relocation_members.iter().filter(|_| params.append_relocation_members) {
            if !member.starts_with("textures/") || existing.contains(member) {
                continue;
            }
            let abs = params
                .source_extracted
                .join(member.replace('/', std::path::MAIN_SEPARATOR_STR));
            if !source_vfs::is_file(&abs) {
                continue;
            }
            entries.push(TextureEntry {
                source_path: abs.to_string_lossy().to_string(),
                output_subpath: Some(crate::relocation::insert_namespace_after_root(
                    member,
                    &params.namespace,
                )),
            });
            existing.insert(member.clone());
        }
    }

    let mut seen_terrain_prefixes = HashSet::new();
    let terrain_jobs: Vec<TerrainTextureJob> = params
        .terrain_jobs
        .iter()
        .filter(|job| seen_terrain_prefixes.insert(job.output_prefix.to_ascii_lowercase()))
        .cloned()
        .collect();
    let terrain_fallbacks = if source_game == "starfield"
        && terrain_jobs
            .iter()
            .any(|job| job.normal_path.trim().is_empty() || job.reflectivity_path.trim().is_empty())
    {
        Some(create_starfield_terrain_fallbacks()?)
    } else {
        None
    };

    if entries.is_empty() && terrain_jobs.is_empty() {
        return Ok(TextureEngineReport::default());
    }

    let output_dir = params.data_root.join("Textures");
    std::fs::create_dir_all(&output_dir)
        .map_err(|e| ConversionError::context(format!("create {}: {e}", output_dir.display()), e))?;
    let buckets = bucket_textures_by_output_subdir(&entries, &params.source_extracted);
    let all_items = build_texture_work_items(
        &buckets,
        &params.source_extracted,
        source_suffixes,
        &params.source_game,
        &output_dir,
    );

    let work_items = all_items;

    let total = (work_items.len() + terrain_jobs.len()) as u64;
    let gpu = if params.use_gpu {
        GpuService::start(params.gpu_queue_cap.max(1))
    } else {
        GpuService::start_cpu_only()
    };
    let engine = Engine {
        params,
        gpu: &gpu,
        terrain_fallbacks: terrain_fallbacks.as_ref(),
        source_suffixes,
        target_suffixes,
        output_directories: std::sync::Arc::default(),
        key_params: engine_key_params(params),
    };
    let jobs: Vec<TextureGroupJob<'_>> = work_items
        .iter()
        .map(|item| TextureGroupJob::new(&engine, GroupWork::Group(item)))
        .chain(terrain_jobs.iter().map(|job| TextureGroupJob::new(&engine, GroupWork::Terrain(job))))
        .collect();
    let runner = regen_core::Jobs {
        workers: params.workers,
        budget: &core.budget,
        sink: &core.sink,
        gpu: None,
        cancel,
    };
    let done = AtomicU64::new(0);
    let results = runner.run_with(&jobs, || {
        let n = done.fetch_add(1, Ordering::Relaxed) + 1;
        if let Some(cb) = progress {
            cb(n, total);
        }
    });

    if cancel.load(Ordering::Relaxed) {
        return Err(ConversionError::InvalidData("texture engine cancelled".to_string()));
    }

    let mut report = TextureEngineReport {
        groups: total,
        elapsed_ms: started.elapsed().as_millis().try_into().unwrap_or(u64::MAX),
        gpu: gpu.stats(),
        ..Default::default()
    };
    for result in results {
        let o = match result {
            Ok(outcome) => outcome,
            Err(regen_core::ItemFailure::Cancelled) => GroupOutcome::default(),
            Err(regen_core::ItemFailure::Failed(message)) => GroupOutcome {
                failed: 1,
                error_messages: vec![message],
                ..Default::default()
            },
        };
        report.timings.add(o.timings);
        report.outputs_written += o.outputs_written;
        report.failed += o.failed;
        report.skipped_existing += o.skipped_existing;
        report.skipped_base_owned_groups += o.skipped_base_owned_groups;
        report.skipped_base_owned_outputs += o.skipped_base_owned_outputs;
        report.no_request_groups += o.no_request_groups;
        report.mip_flooded_outputs += o.mip_flooded_outputs;
        report.errors.extend(o.error_messages);
        report.class.pass_through += o.pass_through;
        report.class.per_texel += o.per_texel;
        report.class.per_texel_demoted += o.per_texel_demoted;
        report.class.bundle += o.bundle;
        report.class.legacy_residue += o.legacy_residue;
        report.class.pass_through_ms += o.pass_through_ms;
        report.class.per_texel_ms += o.per_texel_ms;
        report.class.bundle_ms += o.bundle_ms;
        report.class.legacy_residue_ms += o.legacy_residue_ms;
    }
    Ok(report)
}

struct Engine<'a> {
    params: &'a TextureEngineParams,
    gpu: &'a GpuService,
    terrain_fallbacks: Option<&'a TerrainFallbackInputs>,
    source_suffixes: &'static [(&'static str, &'static str)],
    target_suffixes: &'static [(&'static str, &'static str)],
    output_directories: std::sync::Arc<directxtex_native::output_directories::OutputDirectories>,
    key_params: String,
}

/// The settings that change what a texture job writes (its key's params besides its own files).
fn engine_key_params(params: &TextureEngineParams) -> String {
    let mut overrides: Vec<_> = params.format_overrides.iter().collect();
    overrides.sort();
    let mut overwrite_paths: Vec<_> = params.base_overwrite_paths.iter().collect();
    overwrite_paths.sort();
    // The base-owned skip asks what the target ships: its catalog's asset set, or the target dirs.
    // shortcut: a target dir enters by path, not content (the extracted FO4 tree is fixed per install).
    let target = params.target_assets.as_ref().map(|store| blake3::Hash::from_bytes(store.fingerprint()).to_hex());
    format!(
        "{}>{} pbr_carry={} flood={} native={} skip_existing={} gpu={} min_px={} conv={:?} overrides={overrides:?} \
         namespace={} overwrite_prefixes={:?} overwrite_paths={overwrite_paths:?} target={target:?} target_dirs={:?}",
        params.source_game,
        params.target_game,
        params.pbr_carry,
        params.landscape_mip_flooding,
        params.native_copy,
        params.skip_existing,
        params.use_gpu,
        params.gpu_min_pixels,
        params.conv_params,
        params.namespace,
        params.base_overwrite_prefixes,
        params.target_dirs,
    )
}

enum GroupWork<'a> {
    Group(&'a TextureWorkItem),
    Terrain(&'a TerrainTextureJob),
}

struct TextureGroupJob<'a> {
    engine: &'a Engine<'a>,
    work: GroupWork<'a>,
    input_bytes: u64,
}

impl<'a> TextureGroupJob<'a> {
    fn new(engine: &'a Engine<'a>, work: GroupWork<'a>) -> Self {
        let mut job = Self { engine, work, input_bytes: 0 };
        job.input_bytes = job.inputs().iter().filter_map(|path| source_vfs::len(path).ok()).sum();
        job
    }

    fn inputs(&self) -> Vec<&Path> {
        match self.work {
            GroupWork::Group(item) => item.group.files.iter().map(|(path, _)| path.as_path()).collect(),
            GroupWork::Terrain(job) => [&job.diffuse_path, &job.normal_path, &job.reflectivity_path, &job.lighting_path]
                .into_iter()
                .filter(|path| !path.trim().is_empty())
                .map(Path::new)
                .collect(),
        }
    }
}

impl regen_core::AssetJob for TextureGroupJob<'_> {
    const KIND: regen_core::JobKind = regen_core::JobKind::TextureGroup;
    // The largest groups wait on the GPU: with every worker on them it saturates while the small CPU-encoded groups
    // wait their turn. Four keep it fed.
    const LARGE_LANES: Option<usize> = Some(4);
    type Out = GroupOutcome;

    fn key(&self) -> regen_core::JobKey {
        // Paths relative to the data and source roots, so keys compare across output trees.
        let relative = |path: &Path, root: &Path| {
            path.strip_prefix(root).unwrap_or(path).to_string_lossy().replace('\\', "/")
        };
        let params = self.engine.params;
        let mut key = self.engine.key_params.clone();
        match self.work {
            GroupWork::Group(item) => {
                key.push_str(&format!("\ngroup {}", relative(&item.output_dir, &params.data_root)));
                for (path, role) in &item.group.files {
                    key.push_str(&format!("\n{role} {}", relative(path, &params.source_extracted)));
                }
            }
            GroupWork::Terrain(job) => key.push_str(&format!("\nterrain {job:?}")),
        }
        let inputs: Vec<[u8; 32]> = self.inputs().into_iter().map(regen_core::jobs::input_fingerprint).collect();
        regen_core::JobKey::new(Self::KIND, key.as_bytes(), &inputs)
    }

    fn estimate(&self) -> u64 {
        Self::KIND.estimate(self.input_bytes)
    }

    fn run(&self, cx: &regen_core::JobCx<'_>) -> Result<GroupOutcome, regen_core::ItemFailure> {
        let out = TextureOut { sink: cx.sink(), by: cx.by() };
        let engine = self.engine;
        Ok(match self.work {
            GroupWork::Group(item) => match catch_unwind(AssertUnwindSafe(|| engine.process(item, &out))) {
                Ok(outcome) => outcome,
                Err(payload) => GroupOutcome {
                    failed: item.group.files.len().max(1) as u64,
                    error_messages: vec![format!(
                        "texture group panicked {}: {}",
                        texture_group_label(item),
                        panic_payload_to_string(&*payload)
                    )],
                    ..Default::default()
                },
            },
            GroupWork::Terrain(job) => match catch_unwind(AssertUnwindSafe(|| engine.process_terrain(job, &out))) {
                Ok(outcome) => outcome,
                Err(payload) => GroupOutcome {
                    failed: 1,
                    error_messages: vec![format!(
                        "terrain texture job panicked {}: {}",
                        job.output_prefix,
                        panic_payload_to_string(&*payload)
                    )],
                    ..Default::default()
                },
            },
        })
    }

    /// A group that failed or adopted existing outputs (skip_existing) is not cached.
    fn cacheable(&self, out: &GroupOutcome) -> bool {
        out.failed == 0 && out.skipped_existing == 0 && out.error_messages.is_empty()
    }

    /// shortcut: a hit reports its outputs as written and none of the per-class counters or
    /// timings (telemetry only); store them with the index if a report needs them.
    fn cached(&self, outputs: &[regen_core::Receipt]) -> Option<GroupOutcome> {
        Some(GroupOutcome { outputs_written: outputs.len() as u64, ..Default::default() })
    }
}

impl Engine<'_> {
    /// skip_existing must also see outputs that stream mode archived instead of writing.
    fn output_exists(&self, path: &Path) -> bool {
        let params = self.params;
        source_vfs::is_file(&path)
            || params.sink.as_ref().is_some_and(|sink| {
                path.strip_prefix(&params.data_root)
                    .is_ok_and(|rel| sink.has_streamed(&rel.to_string_lossy().replace('\\', "/")))
            })
    }

    /// Existing outputs (skip_existing) become this job's.
    fn adopt_existing(&self, paths: Vec<&Path>, outcome: &mut GroupOutcome, context: &str, out: &TextureOut<'_>) {
        for path in paths {
            if !source_vfs::is_file(&path) {
                continue;
            }
            if let Err(err) = out.adopt(path) {
                outcome.failed += 1;
                outcome.error_messages.push(format!("texture sink registration failed {context}: {err}"));
            }
        }
    }

    fn process_request(
        &self,
        request: &TextureSetPathRequest,
        group_label: &str,
        pbr_carry: bool,
        terrain: bool,
        out: &TextureOut<'_>,
    ) -> GroupOutcome {
        let params = self.params;
        let gpu = self.gpu;
        let mut outcome = GroupOutcome::default();
        let mut filtered_request = None;
        if group_is_base_owned(
            &request.outputs,
            &params.data_root,
            &params.target_dirs,
            params.target_assets.as_deref(),
            &params.base_overwrite_prefixes,
        ) {
            let mut missing_identity_outputs = request.outputs.clone();
            missing_identity_outputs.retain(|output| {
                !output_exists_in_target_game(
                    &output.path,
                    &params.data_root,
                    &params.target_dirs,
                    params.target_assets.as_deref(),
                ) && request.inputs.iter().any(|input| {
                    input.role == output.role
                        && input
                            .path
                            .file_name()
                            .zip(output.path.file_name())
                            .is_some_and(|(input_name, output_name)| {
                                input_name
                                    .to_string_lossy()
                                    .eq_ignore_ascii_case(&output_name.to_string_lossy())
                            })
                })
            });
            if params.native_copy && !terrain {
                // The copied FO76 material names every native file, so one FO4 lacks (`_r`/`_l`
                // beside FO4's `_d/_n/_s`) must ship even when FO4 owns the set's diffuse.
                for native in native_textures::native_outputs(request) {
                    if (output_overwrites_target(
                        &native.path,
                        &params.data_root,
                        &params.base_overwrite_paths,
                    ) || !output_exists_in_target_game(
                        &native.path,
                        &params.data_root,
                        &params.target_dirs,
                        params.target_assets.as_deref(),
                    )) && !missing_identity_outputs
                        .iter()
                        .any(|output| native_textures::same_file_name(&output.path, &native.path))
                    {
                        missing_identity_outputs.push(native);
                    }
                }
            }
            outcome.skipped_base_owned_groups += 1;
            outcome.skipped_base_owned_outputs += request
                .outputs
                .len()
                .saturating_sub(missing_identity_outputs.len())
                as u64;
            if missing_identity_outputs.is_empty() {
                return outcome;
            }
            let mut request_with_missing_dependencies = request.clone();
            request_with_missing_dependencies.outputs = missing_identity_outputs;
            filtered_request = Some(request_with_missing_dependencies);
        }
        let request = filtered_request.as_ref().unwrap_or(request);
        if params.native_copy && !terrain {
            let native = native_textures::native_outputs(request);
            for output in &native {
                let Some(input) = request.inputs.iter().find(|input| {
                    native_textures::same_file_name(&input.path, &output.path)
                }) else {
                    continue;
                };
                if (output_exists_in_target_game(
                    &output.path,
                    &params.data_root,
                    &params.target_dirs,
                    params.target_assets.as_deref(),
                ) && !output_overwrites_target(
                    &output.path,
                    &params.data_root,
                    &params.base_overwrite_paths,
                ) && !output_is_base_overwrite_allowed(
                    &output.path,
                    &params.data_root,
                    &params.base_overwrite_prefixes,
                )) || (params.skip_existing && self.output_exists(&output.path))
                {
                    continue;
                }
                let copied = catch_unwind(AssertUnwindSafe(|| {
                    executors::execute_native_copy(input, output, gpu, params.gpu_min_pixels, out)
                }));
                match copied {
                    Ok(Ok(())) => outcome.outputs_written += 1,
                    Ok(Err(error)) => {
                        outcome.failed += 1;
                        outcome.error_messages.push(format!(
                            "native texture copy failed {}: {error}",
                            input.path.display()
                        ));
                    }
                    Err(payload) => {
                        outcome.failed += 1;
                        outcome.error_messages.push(format!(
                            "native texture copy panicked {}: {}",
                            input.path.display(),
                            panic_payload_to_string(&*payload)
                        ));
                    }
                }
            }
            return outcome;
        }
        let tasks = if terrain {
            triage_terrain_request(request, &params.format_overrides)
        } else {
            triage_request(request, &params.format_overrides, pbr_carry)
        };
        let expected_output_paths: Vec<&Path> = if pbr_carry {
            tasks.iter().flat_map(TextureTask::output_paths).collect()
        } else {
            request
                .outputs
                .iter()
                .map(|output| output.path.as_path())
                .collect()
        };

        if params.skip_existing && expected_output_paths.iter().all(|path| self.output_exists(path)) {
            let n = expected_output_paths.len() as u64;
            outcome.outputs_written += n;
            outcome.skipped_existing += n;
            self.adopt_existing(expected_output_paths, &mut outcome, group_label, out);
            return outcome;
        }

        for task in tasks {
            let is_residue = matches!(task, TextureTask::SingleResidue { .. });
            match task.class() {
                TriageClass::PassThrough => outcome.pass_through += 1,
                TriageClass::PerTexel => outcome.per_texel += 1,
                TriageClass::BundleRecompile => {
                    if is_residue {
                        outcome.legacy_residue += 1;
                    } else {
                        outcome.bundle += 1;
                    }
                }
            }
            let task_label = texture_task_label(&task);
            let task_started = std::time::Instant::now();
            let task_result = catch_unwind(AssertUnwindSafe(|| {
                executors::execute_task_with_landscape_mip_flooding(
                    &task,
                    request.params,
                    gpu,
                    params.use_gpu,
                    params.gpu_min_pixels,
                    params.landscape_mip_flooding,
                    out,
                )
            }));
            let task_ms = u64::try_from(task_started.elapsed().as_millis()).unwrap_or(u64::MAX);
            match task.class() {
                TriageClass::PassThrough => outcome.pass_through_ms += task_ms,
                TriageClass::PerTexel => outcome.per_texel_ms += task_ms,
                TriageClass::BundleRecompile => {
                    if is_residue {
                        outcome.legacy_residue_ms += task_ms;
                    } else {
                        outcome.bundle_ms += task_ms;
                    }
                }
            }
            match task_result {
                Ok(Ok((written, skipped, demoted, mip_flooded))) => {
                    outcome.outputs_written += u64::from(written);
                    outcome.mip_flooded_outputs += u64::from(mip_flooded);
                    outcome.failed += u64::from(skipped);
                    if skipped > 0 {
                        outcome.error_messages.push(format!(
                            "texture task skipped {skipped} output(s): {task_label}"
                        ));
                    }
                    if demoted {
                        outcome.per_texel_demoted += 1;
                    }
                }
                Ok(Err(error)) => {
                    outcome.failed += 1;
                    outcome
                        .error_messages
                        .push(format!("texture task failed {task_label}: {error}"));
                }
                Err(payload) => {
                    outcome.failed += 1;
                    outcome.error_messages.push(format!(
                        "texture task panicked {task_label}: {}",
                        panic_payload_to_string(&*payload)
                    ));
                }
            }
        }
        outcome
    }

    fn process(&self, item: &TextureWorkItem, out: &TextureOut<'_>) -> GroupOutcome {
        let (mut outcome, timings) = self
            .output_directories
            .scope(|| directxtex_native::profiling::capture(|| self.process_in_scope(item, out)));
        outcome.timings = timings;
        outcome
    }

    fn process_in_scope(&self, item: &TextureWorkItem, out: &TextureOut<'_>) -> GroupOutcome {
        let params = self.params;
        let mut outcome = GroupOutcome::default();
        let group_label = texture_group_label(item);
        // Native copies only write through the sink, which makes its own folders.
        if !params.native_copy && let Err(err) = directxtex_native::profiling::create_dir_all(&item.output_dir) {
            outcome.failed += item.group.files.len() as u64;
            outcome.error_messages.push(format!(
                "texture group failed {group_label}: create {}: {err}",
                item.output_dir.display()
            ));
            return outcome;
        }
        let Some(request) = build_request(
            &item.group,
            &item.output_dir,
            &params.source_game,
            "fo4",
            self.source_suffixes,
            self.target_suffixes,
            &params.format_overrides,
            params.conv_params,
            params.use_gpu,
            params.gpu_min_pixels,
        ) else {
            outcome.no_request_groups += 1;
            return outcome;
        };
        self.process_request(&request, &group_label, params.pbr_carry, false, out)
    }

    fn process_terrain(&self, job: &TerrainTextureJob, out: &TextureOut<'_>) -> GroupOutcome {
        let params = self.params;
        let label = format!("terrain bundle {}", job.output_prefix);
        if params.source_game.eq_ignore_ascii_case("starfield")
            && let Some(maps) = job.baked_fo4_maps()
        {
            return self.copy_baked_terrain(job, &maps, &label, out);
        }
        match terrain_texture_request(job, params, self.terrain_fallbacks) {
            Ok(request) => {
                let (mut outcome, timings) = self.output_directories.scope(|| {
                    directxtex_native::profiling::capture(|| {
                        let mut outcome = self.process_request(&request, &label, false, true, out);
                        match terrain_source_copies(job, params) {
                            Ok(copies) => {
                                for (input, output) in copies.pass_through {
                                    match executors::execute_pass_through(&input, &output, out) {
                                        Ok(()) => { outcome.outputs_written += 1; outcome.pass_through += 1; }
                                        Err(error) => { outcome.failed += 1; outcome.error_messages.push(format!("raw terrain copy failed {label}: {error}")); }
                                    }
                                }
                                if let Some((input, output)) = copies.reflectance {
                                    match executors::execute_raw_reflectance(input.as_ref(), &output, out) {
                                        Ok(()) => outcome.outputs_written += 1,
                                        Err(error) => { outcome.failed += 1; outcome.error_messages.push(format!("raw terrain _r failed {label}: {error}")); }
                                    }
                                }
                            }
                            Err(error) => { outcome.failed += 1; outcome.error_messages.push(format!("raw terrain copy failed {label}: {error}")); }
                        }
                        outcome
                    })
                });
                outcome.timings = timings;
                outcome
            }
            Err(error) => GroupOutcome {
                failed: 1,
                error_messages: vec![format!("texture job failed {label}: {error}")],
                ..Default::default()
            },
        }
    }

    fn copy_baked_terrain(&self, job: &TerrainTextureJob, maps: &[(&str, &str)], label: &str, out: &TextureOut<'_>) -> GroupOutcome {
        let base = match terrain_output_base(job, self.params) {
            Ok(base) => base,
            Err(error) => {
                return GroupOutcome { failed: 1, error_messages: vec![format!("texture job failed {label}: {error}")], ..Default::default() };
            }
        };
        let (mut outcome, timings) = self.output_directories.scope(|| {
            directxtex_native::profiling::capture(|| {
                let mut outcome = GroupOutcome::default();
                for (suffix, source) in maps {
                    let input = TexturePathInput { role: (*suffix).into(), path: PathBuf::from(source) };
                    let output = TexturePathOutput {
                        role: (*suffix).into(),
                        path: path_with_suffix(&base, &format!("_{suffix}.dds")),
                        format: String::new(),
                    };
                    match executors::execute_pass_through(&input, &output, out) {
                        Ok(()) => {
                            outcome.outputs_written += 1;
                            outcome.pass_through += 1;
                        }
                        Err(error) => {
                            outcome.failed += 1;
                            outcome.error_messages.push(format!("baked terrain copy failed {label}: {error}"));
                        }
                    }
                }
                outcome
            })
        });
        outcome.timings = timings;
        outcome
    }
}

fn enumerate_source_textures_with_inventory(
    source_extracted: &Path,
    inventory: Option<&crate::source_inventory::SourceAssetInventory>,
) -> Vec<String> {
    let Some(files) = inventory.and_then(|inventory| {
        inventory.files_if_compatible(&source_extracted.join("Textures"), &[".dds"])
    }) else {
        return enumerate_source_textures(source_extracted);
    };
    let mut files = files
        .into_iter()
        .map(|path| path.to_string_lossy().replace('\\', "/"))
        .collect::<Vec<_>>();
    files.sort();
    files
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{HashMap, HashSet};
    use std::path::Path;
    use std::sync::atomic::AtomicBool;

    fn write_tex(dir: &Path, rel: &str, w: u32, h: u32, format: &str, mips: bool) {
        let p = dir.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR));
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        let rgba: Vec<u8> = (0..(w as usize) * (h as usize) * 4)
            .map(|i| (i % 256) as u8)
            .collect();
        directxtex_native::write_dds_rgba_image(&p, w, h, &rgba, format, mips).unwrap();
    }

    fn write_uniform_tex(dir: &Path, rel: &str, rgba: [u8; 4]) {
        let path = dir.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR));
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let pixels = rgba.repeat(16 * 16);
        directxtex_native::write_dds_rgba_image(&path, 16, 16, &pixels, "R8G8B8A8_UNORM", true)
            .unwrap();
    }

    pub(super) fn base_params(source: &Path, data_root: &Path) -> TextureEngineParams {
        TextureEngineParams {
            source_extracted: source.to_path_buf(),
            source_inventory: None,
            data_root: data_root.to_path_buf(),
            source_game: "fo76".to_string(),
            target_game: "fo4".to_string(),
            textures: Vec::new(),
            terrain_jobs: Vec::new(),
            convert_all: false,
            pbr_carry: false,
            landscape_mip_flooding: false,
            relocation_members: HashSet::new(),
            append_relocation_members: true,
            namespace: String::new(),
            target_dirs: Vec::new(),
            target_assets: None,
            base_overwrite_prefixes: Vec::new(),
            base_overwrite_paths: HashSet::new(),
            skip_existing: false,
            use_gpu: false,
            gpu_min_pixels: 512 * 512,
            gpu_queue_cap: 8,
            workers: Some(2),
            conv_params: materials_native::texture_convert::TextureConversionParamsPayload::default(
            ),
            format_overrides: HashMap::new(),
            sink: None,
            native_copy: false,
        }
    }

    pub(super) fn run(params: &TextureEngineParams) -> TextureEngineReport {
        let cancel = AtomicBool::new(false);
        let core = crate::run::AssetJobCore::with_sink(regen_core::Sink::loose(params.data_root.clone()));
        run_texture_engine(params, &core, &cancel, None).unwrap()
    }

    #[test]
    fn raw_terrain_sources_preserve_every_byte_beside_converted_native_assets() {
        let tmp = tempfile::tempdir().unwrap();
        let source = tmp.path().join("source");
        for (suffix, format) in [("d", "BC3_UNORM_SRGB"), ("n", "BC5_SNORM"), ("l", "BC3_UNORM")] {
            write_tex(&source, &format!("soil_{suffix}.dds"), 16, 16, format, true);
        }
        let data = tmp.path().join("data");
        let params = base_params(&source, &data);
        let path = |suffix: &str| source.join(format!("soil_{suffix}.dds")).to_string_lossy().into_owned();
        let mut job = TerrainTextureJob { diffuse_path:path("d"), normal_path:path("n"),
            reflectivity_path:String::new(), lighting_path:path("l"),
            output_prefix:"textures/terrain/test/soil".into(),
            raw_source_prefix:Some("textures/terrain/test/soil_source".into()) };
        std::fs::create_dir_all(data.join("textures/terrain/test")).unwrap();
        for suffix in ["d", "n", "s", "g"] {
            std::fs::write(data.join(format!("textures/terrain/test/soil_{suffix}.dds")), b"existing converted asset").unwrap();
        }
        let copies = terrain_source_copies(&job, &params).unwrap();
        assert_eq!(copies.pass_through.len(),3);
        let (reflectance_input, reflectance_output) = copies.reflectance.unwrap();
        assert!(reflectance_input.is_none(), "no TXST _r");
        assert_eq!(reflectance_output.path, data.join("textures/terrain/test/soil_source_r.dds"));
        for (input, output) in copies.pass_through {
            executors::execute_pass_through(&input, &output, &executors::sink_in(&data)).unwrap();
            let original = source_vfs::read(&input.path).unwrap();
            assert_eq!(source_vfs::read(&output.path).unwrap(),original);
            assert!(u32::from_le_bytes(original[28..32].try_into().unwrap()) > 1);
        }
        for suffix in ["d", "n", "s", "g"] {
            assert_eq!(source_vfs::read(data.join(format!("textures/terrain/test/soil_{suffix}.dds"))).unwrap(),b"existing converted asset");
        }
        job.raw_source_prefix=Some(job.output_prefix.clone());
        assert!(terrain_source_copies(&job,&params).is_err());
        job.raw_source_prefix=Some("../escape_source".into());
        assert!(terrain_source_copies(&job,&params).is_err());
        job.raw_source_prefix=None;
        let none = terrain_source_copies(&job,&params).unwrap();
        assert!(none.pass_through.is_empty() && none.reflectance.is_none());
    }

    #[test]
    fn raw_terrain_reflectance_is_one_size_bc4_and_keeps_its_f0() {
        use terrain_native::raw_terrain::REFLECTANCE_SIZE;
        let tmp = tempfile::tempdir().unwrap();
        let output = |name: &str| TexturePathOutput { role: "reflectivity".into(), path: tmp.path().join(name), format: String::new() };
        let check = |name: &str, expected: u8| {
            let image = directxtex_native::read_dds_rgba_image(&tmp.path().join(name)).unwrap();
            assert_eq!((image.width, image.height, image.dxgi_format), (REFLECTANCE_SIZE, REFLECTANCE_SIZE, 80), "{name}: BC4_UNORM");
            assert!(image.rgba.chunks_exact(4).all(|texel| (texel[0] as i32 - expected as i32).abs() <= 1), "{name}");
            let probe = directxtex_native::read_dds_probe(&tmp.path().join(name)).unwrap();
            assert_eq!(probe.mip_levels, REFLECTANCE_SIZE.trailing_zeros() + 1, "{name}: full mips");
        };
        for (name, edge) in [("small_r.dds", 4u32), ("large_r.dds", 512)] {
            directxtex_native::write_dds_rgba_image(&tmp.path().join(name), edge, edge,
                &[60u8, 0, 0, 255].repeat((edge * edge) as usize), "BC4_UNORM", true).unwrap();
            let input = TexturePathInput { role: "reflectivity".into(), path: tmp.path().join(name) };
            executors::execute_raw_reflectance(Some(&input), &output(&format!("out_{name}")), &executors::sink_in(tmp.path())).unwrap();
            check(&format!("out_{name}"), 60);
        }
        executors::execute_raw_reflectance(None, &output("dielectric_r.dds"), &executors::sink_in(tmp.path())).unwrap();
        check("dielectric_r.dds", 10);
    }

    #[test]
    fn native_copy_skips_legacy_outputs_but_normal_conversion_keeps_them() {
        let tmp_guard = tempfile::tempdir().unwrap();
        let tmp = tmp_guard.path().to_path_buf();
        let source = tmp.join("source");
        for role in ["d", "r", "l"] {
            write_tex(&source, &format!("Textures/B/kit_{role}.dds"), 16, 16, "BC7_UNORM", true);
        }
        write_tex(&source, "Textures/C/lone_l.dds", 16, 16, "BC7_UNORM", true);
        let data_root = tmp.join("mod").join("data");
        let mut params = base_params(&source, &data_root);
        params.convert_all = true;
        params.native_copy = true;
        let report = run(&params);

        assert_eq!(report.failed, 0, "{:?}", report.errors);
        for role in ["d", "r", "l"] {
            let rel = format!("Textures/B/kit_{role}.dds");
            assert!(
                source_vfs::read(data_root.join(&rel)).unwrap()
                    == source_vfs::read(source.join(&rel)).unwrap(),
                "{rel} is not the FO76 file"
            );
        }
        assert!(data_root.join("Textures/C/lone_l.dds").is_file());
        assert!(!data_root.join("Textures/B/kit_s.dds").exists());
        assert!(!data_root.join("Textures/C/lone_g.dds").exists());
        assert_eq!(report.class.bundle, 0);
        assert_eq!(report.outputs_written, 4);
        params.native_copy = false;
        params.data_root = tmp.join("legacy").join("data");
        let legacy = run(&params);
        assert_eq!(legacy.failed, 0, "{:?}", legacy.errors);
        assert!(params.data_root.join("Textures/B/kit_s.dds").is_file());
        assert!(params.data_root.join("Textures/C/lone_g.dds").is_file());
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn native_copy_overwrites_only_the_listed_target_textures() {
        let tmp = tempfile::tempdir().unwrap();
        let source = tmp.path().join("source");
        let target = tmp.path().join("target");
        for role in ["d", "r", "l"] {
            write_tex(&source, &format!("Textures/B/kit_{role}.dds"), 16, 16, "BC7_UNORM", true);
            write_tex(&source, &format!("Textures/C/other_{role}.dds"), 16, 16, "BC7_UNORM", true);
        }
        for rel in [
            "Textures/B/kit_d.dds",
            "Textures/B/kit_r.dds",
            "Textures/B/kit_s.dds",
            "Textures/C/other_d.dds",
            "Textures/C/other_r.dds",
        ] {
            let path = target.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, b"fo4").unwrap();
        }
        let data_root = tmp.path().join("mod").join("data");
        let mut params = base_params(&source, &data_root);
        params.convert_all = true;
        params.native_copy = true;
        params.target_dirs = vec![target.clone()];
        params.base_overwrite_paths =
            ["textures/b/kit_d.dds".to_string(), "textures/b/kit_r.dds".to_string()].into();
        let report = run(&params);

        assert_eq!(report.failed, 0, "{:?}", report.errors);
        for rel in ["Textures/B/kit_d.dds", "Textures/B/kit_r.dds"] {
            assert_eq!(
                source_vfs::read(data_root.join(rel)).unwrap(),
                source_vfs::read(source.join(rel)).unwrap(),
                "{rel} must be the FO76 file"
            );
        }
        for rel in ["Textures/B/kit_s.dds", "Textures/C/other_d.dds", "Textures/C/other_r.dds"] {
            assert!(!data_root.join(rel).exists(), "{rel} is FO4's and not listed");
        }
        for rel in ["Textures/B/kit_l.dds", "Textures/C/other_l.dds"] {
            assert_eq!(
                source_vfs::read(data_root.join(rel)).unwrap(),
                source_vfs::read(source.join(rel)).unwrap(),
                "{rel} is absent from FO4 and named by the FO76 material"
            );
        }
    }

    #[test]
    fn convert_all_enumerates_classes_and_separates_bare_diffuse() {
        {
            let tmp_guard = tempfile::tempdir().unwrap();
            let tmp = tmp_guard.path().to_path_buf();
            let source = tmp.join("source");
            write_tex(&source, "Textures/A/rock_d.dds", 16, 16, "BC7_UNORM", true);
            write_tex(&source, "Textures/A/rock_n.dds", 16, 16, "BC7_UNORM", true);
            write_tex(&source, "Textures/B/kit_d.dds", 16, 16, "BC7_UNORM", true);
            write_tex(&source, "Textures/B/kit_r.dds", 16, 16, "BC7_UNORM", true);
            write_tex(&source, "Textures/B/kit_l.dds", 16, 16, "BC7_UNORM", true);
            write_tex(&source, "Textures/C/loose.dds", 16, 16, "BC7_UNORM", true);

            let mut params = base_params(&source, &tmp.join("mod").join("data"));
            params.convert_all = true;
            let report = run(&params);

            assert_eq!(report.class.pass_through, 2);
            assert_eq!(report.class.per_texel, 1);
            assert_eq!(report.class.bundle, 1);
            assert_eq!(report.no_request_groups, 0);
            assert_eq!(report.failed, 0);
            assert!(report.timings.read_ns > 0);
            assert!(report.timings.decode_ns > 0);
            assert!(report.timings.material_ns > 0);
            assert!(report.timings.mips_ns > 0);
            assert!(report.timings.encode_ns > 0);
            assert!(report.timings.write_ns > 0);
            assert!(report.timings.copy_ns > 0);
            assert_eq!(report.timings.gpu_wait_ns, 0);
            // Glow appears only when `_l` has alpha, so count the written files on disk instead:
            assert!(
                tmp.join(
                    "mod/data/Textures/A/rock_d.dds".replace('/', std::path::MAIN_SEPARATOR_STR)
                )
                .is_file()
            );
            assert!(
                tmp.join(
                    "mod/data/Textures/A/rock_n.dds".replace('/', std::path::MAIN_SEPARATOR_STR)
                )
                .is_file()
            );
            assert!(
                tmp.join(
                    "mod/data/Textures/B/kit_d.dds".replace('/', std::path::MAIN_SEPARATOR_STR)
                )
                .is_file()
            );
            assert!(
                tmp.join(
                    "mod/data/Textures/B/kit_s.dds".replace('/', std::path::MAIN_SEPARATOR_STR)
                )
                .is_file()
            );
            assert!(
                tmp.join(
                    "mod/data/Textures/C/loose.dds".replace('/', std::path::MAIN_SEPARATOR_STR)
                )
                .is_file()
            );
            let _ = std::fs::remove_dir_all(&tmp);
        }
        {
            let tmp_guard = tempfile::tempdir().unwrap();
            let tmp = tmp_guard.path().to_path_buf();
            let source = tmp.join("source");
            for name in ["mist.dds", "mist_d.dds", "mist_n.dds"] {
                write_tex(
                    &source,
                    &format!("Textures/Effects/{name}"),
                    16,
                    16,
                    "BC7_UNORM",
                    true,
                );
            }
            let target = tmp.join("fo4");
            write_tex(
                &target,
                "Textures/Effects/mist.dds",
                4,
                4,
                "BC1_UNORM",
                true,
            );

            let data_root = tmp.join("mod").join("data");
            let mut params = base_params(&source, &data_root);
            params.convert_all = true;
            params.target_dirs = vec![target];
            let report = run(&params);

            assert_eq!(report.skipped_base_owned_groups, 1);
            assert_eq!(report.skipped_base_owned_outputs, 1);
            assert_eq!(report.outputs_written, 2);
            assert!(!data_root.join("Textures/Effects/mist.dds").exists());
            assert!(data_root.join("Textures/Effects/mist_d.dds").is_file());
            assert!(data_root.join("Textures/Effects/mist_n.dds").is_file());
            let _ = std::fs::remove_dir_all(&tmp);
        }
    }

    #[test]
    fn engine_keeps_standalone_cubemaps() {
        let tmp_guard = tempfile::tempdir().unwrap();
        let tmp = tmp_guard.path().to_path_buf();
        let source = tmp.join("source");
        let input = source.join("Textures/effects/ShinyDull_e.dds");
        std::fs::create_dir_all(input.parent().unwrap()).unwrap();
        let mut image = directxtex_native::ScratchImage::default();
        image
            .initialize_cube(
                directxtex_native::DXGI_FORMAT_R8G8B8A8_UNORM,
                32,
                32,
                1,
                1,
                directxtex_native::CP_FLAGS_NONE,
            )
            .unwrap();
        image.pixels_mut().fill(200);
        std::fs::write(
            &input,
            image
                .save_dds(directxtex_native::DDS_FLAGS_NONE)
                .unwrap()
                .buffer(),
        )
        .unwrap();

        let data_root = tmp.join("mod/data");
        let mut params = base_params(&source, &data_root);
        params.source_game = "fnv".to_owned();
        params.textures = vec![TextureEntryIn {
            source_path: input.to_string_lossy().into_owned(),
            output_subpath: None,
        }];
        let report = run(&params);

        assert_eq!(report.failed, 0, "{:?}", report.errors);
        assert_eq!(report.outputs_written, 1);
        assert_eq!(report.class.bundle, 1);
        let output = data_root.join("Textures/effects/ShinyDull_e.dds");
        let probe = directxtex_native::read_dds_probe(&output).unwrap();
        assert!(probe.is_cubemap);
        assert_eq!((probe.width, probe.height, probe.mip_levels), (128, 128, 8));

        params.source_game = "fo76".to_owned();
        let report = run(&params);
        assert_eq!(report.failed, 0, "{:?}", report.errors);
        assert_eq!(std::fs::read(&output).unwrap(), std::fs::read(&input).unwrap(), "fo76 cubes keep all six sides");
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn engine_masks_named_glow_by_alpha_and_applies_group_gloss_cap() {
        {
            let tmp_guard = tempfile::tempdir().unwrap();
            let tmp = tmp_guard.path().to_path_buf();
            let source = tmp.join("source");
            write_uniform_tex(
                &source,
                "Textures/Actors/Wendigo/wendigo_glow_d.dds",
                [128, 128, 128, 255],
            );
            write_uniform_tex(
                &source,
                "Textures/Actors/Wendigo/wendigo_glow_r.dds",
                [0, 0, 0, 255],
            );
            write_uniform_tex(
                &source,
                "Textures/Actors/Wendigo/wendigo_glow_l.dds",
                [64, 255, 0, 128],
            );

            let mut params = base_params(&source, &tmp.join("mod").join("data"));
            params.convert_all = true;
            let report = run(&params);

            assert_eq!(report.failed, 0);
            let output = tmp.join(
                "mod/data/Textures/Actors/Wendigo/wendigo_glow_g.dds"
                    .replace('/', std::path::MAIN_SEPARATOR_STR),
            );
            let image = directxtex_native::read_dds_float_rgba_image(&output).unwrap();
            let expected = 128.0 / 255.0;
            for actual in &image.rgba[..3] {
                assert!(
                    (actual - expected).abs() < 0.01,
                    "expected {expected}, got {actual}"
                );
            }
            let _ = std::fs::remove_dir_all(&tmp);
        }
        {
            let tmp_guard = tempfile::tempdir().unwrap();
            let tmp = tmp_guard.path().to_path_buf();
            let source = tmp.join("source");
            write_uniform_tex(
                &source,
                "Textures/Landscape/Rocks/RockCliff76_d.dds",
                [128, 128, 128, 255],
            );
            write_uniform_tex(
                &source,
                "Textures/Landscape/Rocks/RockCliff76_r.dds",
                [0, 0, 0, 255],
            );
            write_uniform_tex(
                &source,
                "Textures/Landscape/Rocks/RockCliff76_l.dds",
                [255, 255, 0, 255],
            );

            let mut params = base_params(&source, &tmp.join("mod").join("data"));
            params.convert_all = true;
            let report = run(&params);

            assert_eq!(report.failed, 0);
            let output = tmp.join(
                "mod/data/Textures/Landscape/Rocks/RockCliff76_s.dds"
                    .replace('/', std::path::MAIN_SEPARATOR_STR),
            );
            let image = directxtex_native::read_dds_float_rgba_image(&output).unwrap();
            assert!(
                (image.rgba[1] - crate::phase::textures::MATTE_FO76_GLOSS_MULTIPLIER).abs() < 0.02,
                "expected capped gloss, got {}",
                image.rgba[1]
            );
            let _ = std::fs::remove_dir_all(&tmp);
        }
    }

    #[test]
    fn terrain_jobs_preserve_relocated_outputs_and_synthesize_starfield_maps() {
        {
            let tmp_guard = tempfile::tempdir().unwrap();
            let tmp = tmp_guard.path().to_path_buf();
            let source = tmp.join("source");
            for suffix in ["d", "n", "r", "l"] {
                write_tex(
                    &source,
                    &format!("Textures/Land/soil_{suffix}.dds"),
                    16,
                    16,
                    "R8G8B8A8_UNORM",
                    true,
                );
            }
            let input = |suffix: &str| {
                source
                    .join("Textures")
                    .join("Land")
                    .join(format!("soil_{suffix}.dds"))
                    .to_string_lossy()
                    .into_owned()
            };
            let data_root = tmp.join("mod").join("data");
            let mut params = base_params(&source, &data_root);
            params.convert_all = true;
            params.namespace = "FO76".to_owned();
            for suffix in ["d", "n", "r", "l"] {
                params
                    .relocation_members
                    .insert(format!("textures/land/soil_{suffix}.dds"));
            }
            params.terrain_jobs = vec![TerrainTextureJob {
                raw_source_prefix: Some("textures/terrain/appalachia/Soil_source".into()),
                diffuse_path: input("d"),
                normal_path: input("n"),
                reflectivity_path: input("r"),
                lighting_path: input("l"),
                output_prefix: "textures/terrain/appalachia/Soil".to_owned(),
            }];

            let report = run(&params);

            assert_eq!(report.groups, 2);
            assert_eq!(report.skipped_terrain_groups, 0);
            assert_eq!(report.class.bundle, 2);
            assert_eq!(report.failed, 0, "{:?}", report.errors);
            assert_eq!(report.outputs_written, 12);
            for suffix in ["d", "n", "s", "g"] {
                assert!(
                    data_root
                        .join("Textures")
                        .join("FO76")
                        .join("Land")
                        .join(format!("soil_{suffix}.dds"))
                        .is_file()
                );
                assert!(
                    data_root
                        .join("textures")
                        .join("terrain")
                        .join("appalachia")
                        .join(format!("Soil_{suffix}.dds"))
                        .is_file()
                );
            }
            for suffix in ["d", "n", "l"] {
                let raw_output = data_root.join(format!("textures/terrain/appalachia/Soil_source_{suffix}.dds"));
                assert_eq!(source_vfs::read(raw_output).unwrap(), source_vfs::read(input(suffix)).unwrap());
            }
            let raw_r = directxtex_native::read_dds_probe(&data_root.join("textures/terrain/appalachia/Soil_source_r.dds")).unwrap();
            assert_eq!((raw_r.width, raw_r.dxgi_format), (terrain_native::raw_terrain::REFLECTANCE_SIZE, 80));
            let diffuse = directxtex_native::read_dds_rgba_image(
                &data_root
                    .join("textures")
                    .join("terrain")
                    .join("appalachia")
                    .join("Soil_d.dds"),
            )
            .unwrap();
            assert!(diffuse.rgba.chunks_exact(4).all(|pixel| pixel[3] == 255));
            let _ = std::fs::remove_dir_all(&tmp);
        }
        {
            let tmp_guard = tempfile::tempdir().unwrap();
            let tmp = tmp_guard.path().to_path_buf();
            let source = tmp.join("source");
            for suffix in ["d", "l"] {
                write_tex(
                    &source,
                    &format!("Textures/Land/soil_{suffix}.dds"),
                    16,
                    16,
                    "R8G8B8A8_UNORM",
                    true,
                );
            }
            let input = |suffix: &str| {
                source
                    .join("Textures")
                    .join("Land")
                    .join(format!("soil_{suffix}.dds"))
                    .to_string_lossy()
                    .into_owned()
            };
            let data_root = tmp.join("mod").join("data");
            let mut params = base_params(&source, &data_root);
            params.source_game = "starfield".to_owned();
            params.terrain_jobs = vec![TerrainTextureJob {
                raw_source_prefix: None,
                diffuse_path: input("d"),
                normal_path: String::new(),
                reflectivity_path: String::new(),
                lighting_path: input("l"),
                output_prefix: "textures/terrain/new_atlantis/Soil".to_owned(),
            }];

            let report = run(&params);

            assert_eq!(report.failed, 0, "{:?}", report.errors);
            assert_eq!(report.outputs_written, 4);
            for suffix in ["d", "n", "s", "g"] {
                assert!(
                    data_root
                        .join("textures/terrain/new_atlantis")
                        .join(format!("Soil_{suffix}.dds"))
                        .is_file()
                );
            }
            let _ = std::fs::remove_dir_all(&tmp);
        }
    }

    #[test]
    fn starfield_terrain_bakes_are_copied_once_per_shared_layer() {
        let tmp = tempfile::tempdir().unwrap();
        let source = tmp.path().join("source");
        for suffix in ["d", "n", "s"] {
            write_tex(&source, &format!("bake/rock_{suffix}.dds"), 16, 16, "R8G8B8A8_UNORM", true);
        }
        let input = |suffix: &str| source.join("bake").join(format!("rock_{suffix}.dds")).to_string_lossy().into_owned();
        let data_root = tmp.path().join("mod").join("data");
        let mut params = base_params(&source, &data_root);
        params.source_game = "starfield".to_owned();
        let job = TerrainTextureJob {
            diffuse_path: input("d"),
            normal_path: input("n"),
            reflectivity_path: input("s"),
            lighting_path: String::new(),
            output_prefix: "textures/terrain/starfield/LRock".to_owned(),
            raw_source_prefix: None,
        };
        params.terrain_jobs = vec![job.clone(), job];

        let report = run(&params);

        assert_eq!(report.failed, 0, "{:?}", report.errors);
        assert_eq!(report.outputs_written, 3);
        for suffix in ["d", "n", "s"] {
            let output = data_root.join(format!("textures/terrain/starfield/LRock_{suffix}.dds"));
            assert_eq!(source_vfs::read(output).unwrap(), source_vfs::read(input(suffix)).unwrap());
        }
        assert!(!data_root.join("textures/terrain/starfield/LRock_g.dds").exists());
    }

    #[test]
    fn landscape_mip_flooding_rewrites_only_landscape_diffuse_and_promotes_cutouts() {
        {
            let tmp_guard = tempfile::tempdir().unwrap();
            let tmp = tmp_guard.path().to_path_buf();
            let source = tmp.join("source");
            let mut rgba = vec![0u8; 4 * 4 * 4];
            let seed = (2 * 4 + 2) * 4;
            rgba[seed..seed + 4].copy_from_slice(&[220, 40, 10, 128]);
            for rel in [
                "Textures/Landscape/Grass/grass_d.dds",
                "Textures/Effects/grass_d.dds",
            ] {
                let path = source.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR));
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                directxtex_native::write_dds_rgba_image(&path, 4, 4, &rgba, "R8G8B8A8_UNORM", true)
                    .unwrap();
            }

            let data_root = tmp.join("mod").join("data");
            let mut params = base_params(&source, &data_root);
            params.convert_all = true;
            params.landscape_mip_flooding = true;
            let report = run(&params);

            assert_eq!(report.failed, 0);
            assert_eq!(report.mip_flooded_outputs, 1);
            let landscape = directxtex_native::read_dds_mips_rgba8(
                &data_root.join("Textures/Landscape/Grass/grass_d.dds"),
            )
            .unwrap();
            assert!(
                landscape.mips[0]
                    .2
                    .chunks_exact(4)
                    .all(|pixel| pixel[..3] == [220, 40, 10])
            );
            assert_eq!(landscape.mips[0].2[seed + 3], 128);
            assert_eq!(landscape.mips[0].2[3], 0);
            assert!(
                landscape.mips[1]
                    .2
                    .chunks_exact(4)
                    .any(|pixel| pixel[..3] == [220, 40, 10])
            );

            let effects = directxtex_native::read_dds_mips_rgba8(
                &data_root.join("Textures/Effects/grass_d.dds"),
            )
            .unwrap();
            assert_eq!(effects.mips[0].2, rgba);
            let _ = std::fs::remove_dir_all(&tmp);
        }
        {
            let tmp_guard = tempfile::tempdir().unwrap();
            let tmp = tmp_guard.path().to_path_buf();
            let source = tmp.join("source");
            let path = source.join(
                "Textures/Landscape/Grass/grass_d.dds".replace('/', std::path::MAIN_SEPARATOR_STR),
            );
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            let mut rgba = vec![0u8; 8 * 8 * 4];
            rgba[..4].copy_from_slice(&[40, 180, 70, 255]);
            directxtex_native::write_dds_rgba_image(&path, 8, 8, &rgba, "BC1_UNORM_SRGB", true)
                .unwrap();

            let data_root = tmp.join("mod").join("data");
            let mut params = base_params(&source, &data_root);
            params.convert_all = true;
            params.landscape_mip_flooding = true;
            let report = run(&params);

            assert_eq!(report.failed, 0);
            assert_eq!(report.mip_flooded_outputs, 1);
            let output = directxtex_native::read_dds_mips_rgba8(
                &data_root.join("Textures/Landscape/Grass/grass_d.dds"),
            )
            .unwrap();
            assert_eq!(output.dxgi_format, 78);
            assert!(
                output.mips[0].2.chunks_exact(4).any(|pixel| {
                    pixel[3] == 0 && pixel[..3].iter().any(|channel| *channel != 0)
                })
            );
            let _ = std::fs::remove_dir_all(&tmp);
        }
    }

    #[test]
    fn legacy_relocated_normal_never_writes_at_the_fo4_path() {
        let tmp_guard = tempfile::tempdir().unwrap();
        let tmp = tmp_guard.path().to_path_buf();
        let source = tmp.join("source");
        write_tex(&source, "Textures/Effects/goo.dds", 16, 16, "BC3_UNORM", true);
        write_tex(&source, "Textures/Effects/goo_n.dds", 16, 16, "BC3_UNORM", true);
        let target = tmp.join("fo4");
        write_tex(&target, "Textures/Effects/goo_n.dds", 4, 4, "BC1_UNORM", true);
        let data_root = tmp.join("mod").join("data");

        let mut params = base_params(&source, &data_root);
        params.source_game = "fnv".to_owned();
        params.convert_all = true;
        params.target_dirs = vec![target];
        params.namespace = "FalloutNV".to_owned();
        params.relocation_members.insert("textures/effects/goo_n.dds".to_owned());
        run(&params);

        let exists = |rel: &str| source_vfs::is_file(&data_root.join(rel));
        assert!(exists("Textures/FalloutNV/effects/goo_n.dds"));
        assert!(exists("Textures/Effects/goo.dds"));
        assert!(!exists("Textures/Effects/goo_n.dds"));
        assert!(!exists("Textures/Effects/goo_s.dds"));
    }

    #[test]
    fn base_owned_skip_is_diffuse_keyed_and_recovers_missing_normal() {
        {
            let tmp_guard = tempfile::tempdir().unwrap();
            let tmp = tmp_guard.path().to_path_buf();
            let source = tmp.join("source");
            for n in ["kit_d.dds", "kit_r.dds", "kit_l.dds"] {
                write_tex(
                    &source,
                    &format!("Textures/Kit/{n}"),
                    16,
                    16,
                    "BC7_UNORM",
                    true,
                );
            }
            let target = tmp.join("fo4");
            write_tex(&target, "Textures/Kit/kit_d.dds", 4, 4, "BC1_UNORM", true);

            let mut params = base_params(&source, &tmp.join("mod").join("data"));
            params.convert_all = true;
            params.target_dirs = vec![target.clone()];
            let report = run(&params);

            assert_eq!(report.skipped_base_owned_groups, 1);
            assert_eq!(report.outputs_written, 0);
            assert!(
                !tmp.join(
                    "mod/data/Textures/Kit/kit_s.dds".replace('/', std::path::MAIN_SEPARATOR_STR)
                )
                .exists(),
                "no synthesized output may clobber-adjacent a base-owned diffuse"
            );
            let _ = std::fs::remove_dir_all(&tmp);
        }
        {
            let tmp_guard = tempfile::tempdir().unwrap();
            let tmp = tmp_guard.path().to_path_buf();
            let source = tmp.join("source");
            for name in ["leaves_d.dds", "leaves_n.dds"] {
                write_tex(
                    &source,
                    &format!("Textures/Effects/{name}"),
                    16,
                    16,
                    "BC7_UNORM",
                    true,
                );
            }
            let target = tmp.join("fo4");
            write_tex(
                &target,
                "Textures/Effects/leaves_d.dds",
                4,
                4,
                "BC1_UNORM",
                true,
            );

            let data_root = tmp.join("mod").join("data");
            let mut params = base_params(&source, &data_root);
            params.convert_all = true;
            params.target_dirs = vec![target];
            let report = run(&params);

            assert_eq!(report.skipped_base_owned_groups, 1);
            assert_eq!(report.skipped_base_owned_outputs, 1);
            assert_eq!(report.outputs_written, 1);
            assert!(!data_root.join("Textures/Effects/leaves_d.dds").exists());
            assert!(data_root.join("Textures/Effects/leaves_n.dds").is_file());
            let _ = std::fs::remove_dir_all(&tmp);
        }
    }

    #[test]
    fn starfield_pbr_bundle_writes_fo4_texture_set() {
        let tmp_guard = tempfile::tempdir().unwrap();
        let tmp = tmp_guard.path().to_path_buf();
        let source = tmp.join("source");
        for (name, rgba) in [
            ("wall_color.dds", [128, 64, 32, 255]),
            ("wall_normal.dds", [128, 128, 255, 255]),
            ("wall_rough.dds", [64, 64, 64, 255]),
            ("wall_metal.dds", [0, 0, 0, 255]),
            ("wall_ao.dds", [255, 255, 255, 255]),
            ("wall_emissive.dds", [16, 32, 64, 255]),
        ] {
            write_uniform_tex(&source, &format!("Textures/Architecture/{name}"), rgba);
        }

        let data_root = tmp.join("mod").join("data");
        let mut params = base_params(&source, &data_root);
        params.source_game = "starfield".to_owned();
        params.convert_all = true;
        let report = run(&params);

        assert_eq!(report.failed, 0, "{:?}", report.errors);
        assert_eq!(report.outputs_written, 4);
        for name in ["wall_d.dds", "wall_n.dds", "wall_s.dds", "wall_g.dds"] {
            assert!(
                data_root.join("Textures/Architecture").join(name).is_file(),
                "missing {name}"
            );
        }
        assert!(
            !data_root
                .join("Textures/Architecture/wall_rough.dds")
                .exists()
        );
        assert!(
            !data_root
                .join("Textures/Architecture/wall_metal.dds")
                .exists()
        );
        let spec = directxtex_native::read_dds_float_rgba_image(
            &data_root.join("Textures/Architecture/wall_s.dds"),
        )
        .unwrap();
        assert!((spec.rgba[1] - 0.75).abs() < 0.03, "gloss={}", spec.rgba[1]);
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn skip_existing_and_pbr_carry_count_outputs_and_sidecars() {
        {
            let tmp_guard = tempfile::tempdir().unwrap();
            let tmp = tmp_guard.path().to_path_buf();
            let source = tmp.join("source");
            write_tex(
                &source,
                "Textures/A/rock_d.dds",
                8,
                8,
                "R8G8B8A8_UNORM",
                false,
            );
            let data_root = tmp.join("mod").join("data");
            write_tex(
                &data_root,
                "Textures/A/rock_d.dds",
                4,
                4,
                "R8G8B8A8_UNORM",
                false,
            );

            let mut params = base_params(&source, &data_root);
            params.convert_all = true;
            params.skip_existing = true;
            let report = run(&params);

            assert_eq!(report.skipped_existing, 1);
            assert_eq!(report.outputs_written, 1);
            let _ = std::fs::remove_dir_all(&tmp);
        }
        {
            let tmp_guard = tempfile::tempdir().unwrap();
            let tmp = tmp_guard.path().to_path_buf();
            let source = tmp.join("source");
            for name in ["kit_d.dds", "kit_r.dds", "kit_l.dds"] {
                write_tex(
                    &source,
                    &format!("Textures/Kit/{name}"),
                    16,
                    16,
                    "BC7_UNORM",
                    true,
                );
            }
            let target = tmp.join("fo4");
            write_tex(&target, "Textures/Kit/kit_d.dds", 4, 4, "BC1_UNORM", true);

            let data_root = tmp.join("mod").join("data");
            let mut params = base_params(&source, &data_root);
            params.convert_all = true;
            params.pbr_carry = true;
            params.target_dirs = vec![target];
            let report = run(&params);

            assert_eq!(report.skipped_base_owned_groups, 1);
            assert_eq!(report.skipped_base_owned_outputs, 3);
            assert_eq!(report.outputs_written, 0);
            for suffix in ["d", "s", "g", "r", "l"] {
                assert!(
                    !data_root
                        .join("Textures")
                        .join("Kit")
                        .join(format!("kit_{suffix}.dds"))
                        .exists(),
                    "base-owned diffuse must suppress every adjacent output"
                );
            }
            let _ = std::fs::remove_dir_all(&tmp);
        }
        {
            let tmp_guard = tempfile::tempdir().unwrap();
            let tmp = tmp_guard.path().to_path_buf();
            let source = tmp.join("source");
            for name in ["kit_d.dds", "kit_r.dds", "kit_l.dds"] {
                write_tex(
                    &source,
                    &format!("Textures/Kit/{name}"),
                    16,
                    16,
                    "BC7_UNORM",
                    true,
                );
            }
            let data_root = tmp.join("mod").join("data");

            let mut legacy_params = base_params(&source, &data_root);
            legacy_params.convert_all = true;
            let legacy_report = run(&legacy_params);
            assert_eq!(legacy_report.outputs_written, 3);

            let mut pbr_params = base_params(&source, &data_root);
            pbr_params.convert_all = true;
            pbr_params.pbr_carry = true;
            pbr_params.skip_existing = true;
            let carry_report = run(&pbr_params);
            assert_eq!(carry_report.skipped_existing, 0);
            assert_eq!(carry_report.outputs_written, 3);

            let reused_report = run(&pbr_params);
            assert_eq!(reused_report.skipped_existing, 3);
            assert_eq!(reused_report.outputs_written, 3);
            let _ = std::fs::remove_dir_all(&tmp);
        }
    }

    #[test]
    fn invalid_records_panics_and_cancellation_surface_errors() {
        {
            let tmp_guard = tempfile::tempdir().unwrap();
            let tmp = tmp_guard.path().to_path_buf();
            let source = tmp.join("source");
            let bad = source.join("Textures").join("Bad").join("bad_d.dds");
            std::fs::create_dir_all(bad.parent().unwrap()).unwrap();
            std::fs::write(&bad, b"not a dds").unwrap();

            let mut params = base_params(&source, &tmp.join("mod").join("data"));
            params.convert_all = true;
            let report = run(&params);

            assert_eq!(report.outputs_written, 0);
            assert_eq!(report.failed, 1);
            assert!(
                report.errors.iter().any(|message| {
                    message.contains("texture task failed") && message.contains("bad_d.dds")
                }),
                "expected bad texture path in errors: {:?}",
                report.errors
            );
            let _ = std::fs::remove_dir_all(&tmp);
        }
        {
            let result =
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| panic!("bad texture")));
            let payload = result.unwrap_err();
            assert_eq!(panic_payload_to_string(&*payload), "bad texture");
        }
        {
            let tmp_guard = tempfile::tempdir().unwrap();
            let tmp = tmp_guard.path().to_path_buf();
            let source = tmp.join("source");
            write_tex(
                &source,
                "Textures/A/rock_d.dds",
                8,
                8,
                "R8G8B8A8_UNORM",
                false,
            );
            let mut params = base_params(&source, &tmp.join("mod").join("data"));
            params.convert_all = true;
            let cancel = AtomicBool::new(true);
            let core = crate::run::AssetJobCore::new(&tmp.join("mod"), None, regen_core::CacheMode::Off);
            let err = run_texture_engine(&params, &core, &cancel, None).unwrap_err();
            assert!(err.to_string().contains("cancel"));
            let _ = std::fs::remove_dir_all(&tmp);
        }
    }
}

#[cfg(test)]
mod optimization_tests;

#[cfg(test)]
mod lod_cutout_tests;

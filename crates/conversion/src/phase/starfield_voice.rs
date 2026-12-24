//! `starfield_voice`: Starfield dialogue voice for `starfield:fo4`. A line is named by the WEM id in its INFO response (`TRDA`),
//! not by the INFO: `sound/voice/<plugin>/<voice type>/<WEM id & 0xFFFFFF, 8 lowercase hex>.wem`, the `.ffxanim` at the same stem
//! (a light master stores WEM ids under 0xFE, so only the low 24 bits name the file). FO4 reads
//! `Sound/Voice/<plugin>/<VTYP EditorID>/<INFO 8 hex>_<response>.fuz` (`.xwm` without lip sync). Voice types that share an output VTYP
//! can record the same line; the first source in name order voices it. [`pack_voice_fuz`] packs the pairs a later lip pass leaves.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use rayon::prelude::*;
use rustc_hash::FxHashMap;
use serde_json::Value as JsonValue;
use smallvec::SmallVec;

use audio_native::lip::build_fuz;
use audio_native::wwise_vorbis::{codebooks_in, CodebookTable};
use conv_core::plugin::{Plugin, Rec};

use crate::phase::starfield_lipsync::LipConverter;
use crate::phase::starfield_sounds::wem_to_pcm;
use crate::phase::{LogLevel, Phase, PhaseCtx, PhaseError, PhaseEvent, PhaseReport, WorkerSeconds};

const PHASE: &str = "starfield_voice";
/// VTYP `DNAM` flag: female.
const VTYP_FEMALE: u8 = 0x02;

/// Worker seconds per step of a line, for the phase's timing rows.
pub type VoiceSeconds = WorkerSeconds<7>;

pub fn voice_seconds() -> VoiceSeconds {
    WorkerSeconds::new(["source_read", "decode", "encode", "anim_read", "lip_convert", "fuz_pack", "write"])
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct VoiceLine {
    /// The `.wem`, relative to the extracted source root.
    pub source_rel: PathBuf,
    /// Relative to the output `data/` folder, without extension.
    pub target_rel_stem: PathBuf,
    pub female: bool,
}

/// An INFO's voice: the voice-folder plugins to search (index into the plugin list, first that has the
/// line wins), the output INFO object id and the WEM id of each response (0 = no line).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InfoVoice {
    pub plugins: SmallVec<[u16; 2]>,
    pub target_info: u32,
    pub wems: Vec<u32>,
}

pub fn response_wems(info: &Rec) -> Vec<u32> {
    info.subs
        .iter()
        .filter(|s| &s.sig == b"TRDA")
        .map(|s| s.data.get(4..8).map_or(0, |b| u32::from_le_bytes(b.try_into().unwrap()) & 0x00FF_FFFF))
        .collect()
}

pub fn wem_stem(wem: u32) -> String {
    format!("{:08x}", wem & 0x00FF_FFFF)
}

/// The `.wem` lines under `<root>/sound/voice/<plugin>/<folder>/`, per plugin of `plugins` (lowercase).
#[derive(Debug, Default)]
pub struct VoiceIndex {
    /// (plugin index, folder name as stored).
    pub folders: Vec<(u16, String)>,
    /// (plugin index, WEM id) → folders holding it, ascending.
    pub by_wem: FxHashMap<(u16, u32), SmallVec<[u32; 4]>>,
}

impl VoiceIndex {
    pub fn build(root: &Path, plugins: &[String]) -> Self {
        let voice = root.join("sound").join("voice");
        let mut folders: Vec<(u16, String)> = Vec::new();
        for (index, plugin) in plugins.iter().enumerate() {
            let mut names: Vec<String> = source_vfs::read_dir(voice.join(plugin))
                .into_iter()
                .flatten()
                .filter(|p| source_vfs::is_dir(p))
                .map(|p| p.file_name().unwrap_or_default().to_string_lossy().into_owned())
                .collect();
            names.sort();
            folders.extend(names.into_iter().map(|name| (index as u16, name)));
        }
        let listed: Vec<Vec<u32>> = folders
            .par_iter()
            .map(|(plugin, folder)| {
                source_vfs::read_dir(voice.join(&plugins[*plugin as usize]).join(folder))
                    .into_iter()
                    .flatten()
                    .filter_map(|e| {
                        let name = e.file_name()?;
                        let stem = name.to_str()?.strip_suffix(".wem")?;
                        (stem.len() == 8).then(|| u32::from_str_radix(stem, 16).ok()).flatten()
                    })
                    .collect()
            })
            .collect();
        let mut by_wem: FxHashMap<(u16, u32), SmallVec<[u32; 4]>> = FxHashMap::default();
        for (folder, wems) in listed.iter().enumerate() {
            let plugin = folders[folder].0;
            for &wem in wems {
                by_wem.entry((plugin, wem)).or_default().push(folder as u32);
            }
        }
        Self { folders, by_wem }
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct PlanStats {
    pub responses: usize,
    /// Responses with no `.wem` in any of their plugins' folders.
    pub no_audio: usize,
    /// Lines in voice folders that name no converted VTYP.
    pub unmapped_folder_lines: usize,
    /// Recordings left out because an earlier voice folder voices the same output line.
    pub other_recordings: usize,
}

/// Every voice file to write, one per output line, sorted by source. `folder_target(folder)` is the
/// folder's output VTYP EditorID and whether it is female, `None` when no converted VTYP has that folder.
pub fn plan_lines(
    infos: &[InfoVoice],
    plugins: &[String],
    index: &VoiceIndex,
    output_plugin: &str,
    folder_target: &dyn Fn(&str) -> Option<(String, bool)>,
) -> (Vec<VoiceLine>, PlanStats) {
    let targets: Vec<Option<(String, bool)>> = index.folders.iter().map(|(_, folder)| folder_target(&folder.to_ascii_lowercase())).collect();
    let mut stats = PlanStats::default();
    let mut lines = Vec::new();
    for info in infos {
        for (n, &wem) in info.wems.iter().enumerate() {
            if wem == 0 {
                continue;
            }
            stats.responses += 1;
            let Some((plugin, folders)) = info.plugins.iter().find_map(|&p| index.by_wem.get(&(p, wem)).map(|f| (p, f))) else {
                stats.no_audio += 1;
                continue;
            };
            for &folder in folders {
                let Some((edid, female)) = &targets[folder as usize] else {
                    stats.unmapped_folder_lines += 1;
                    continue;
                };
                let source_rel = Path::new("sound").join("voice").join(&plugins[plugin as usize]).join(&index.folders[folder as usize].1).join(format!("{}.wem", wem_stem(wem)));
                let target_rel_stem = Path::new("Sound").join("Voice").join(output_plugin).join(edid).join(format!("{:08X}_{}", info.target_info & 0x00FF_FFFF, n + 1));
                lines.push(VoiceLine { source_rel, target_rel_stem, female: *female });
            }
        }
    }
    lines.sort_by(|a, b| (&a.target_rel_stem, &a.source_rel).cmp(&(&b.target_rel_stem, &b.source_rel)));
    let recordings = lines.len();
    lines.dedup_by(|later, first| later.target_rel_stem == first.target_rel_stem);
    stats.other_recordings = recordings - lines.len();
    lines.sort();
    (lines, stats)
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct WriteStats {
    pub sources: usize,
    pub fuz: usize,
    pub xwm: usize,
    /// (source, reason)
    pub failed: Vec<(String, String)>,
    /// Lines whose `.ffxanim` is the lip in their `.fuz`.
    pub lips: usize,
    /// Lines with no `.ffxanim` beside their audio.
    pub no_anim: usize,
    /// (`.ffxanim`, reason) of lines whose anim did not convert.
    pub lip_failed: Vec<(String, String)>,
}

/// Writes `<stem>.fuz` (audio + lip) or, without a lip, `<stem>.xwm`; returns whether it packed a lip.
/// `lip` is the line's own; without one a `<stem>.lip` in the data folder is packed. No `<stem>.lip` is left.
fn write_line(data_dir: &Path, stem: &Path, xwm: &[u8], lip: Option<Vec<u8>>, seconds: &VoiceSeconds) -> Result<bool, String> {
    let base = data_dir.join(stem);
    let with = |ext: &str| {
        let mut path = base.clone().into_os_string();
        path.push(ext);
        PathBuf::from(path)
    };
    let lip_path = with(".lip");
    let own = lip.is_some();
    match lip.or_else(|| seconds.time("write", || source_vfs::read(&lip_path)).ok()) {
        Some(lip) => {
            let fuz = seconds.time("fuz_pack", || build_fuz(&lip, xwm));
            // A `.lip` an earlier run left beside a line with its own must go too; it is usually not there.
            let removed = |()| std::fs::remove_file(&lip_path).or_else(|e| if own { Ok(()) } else { Err(e) });
            seconds.time("write", || std::fs::write(with(".fuz"), fuz).and_then(removed)).map(|()| true).map_err(|e| e.to_string())
        }
        None => seconds.time("write", || std::fs::write(with(".xwm"), xwm)).map(|()| false).map_err(|e| e.to_string()),
    }
}

/// Encodes each source `.wem` of `lines` (sorted by source) once and writes every line it voices, with the
/// lip `lips` makes of the `.ffxanim` beside the `.wem`. Sources not started once `cancel` is set are skipped.
pub fn write_lines(
    source_root: &Path,
    data_dir: &Path,
    lines: &[VoiceLine],
    codebooks: Option<&CodebookTable>,
    lips: Option<&LipConverter>,
    cancel: &AtomicBool,
    seconds: &VoiceSeconds,
) -> WriteStats {
    let groups: Vec<&[VoiceLine]> = lines.chunk_by(|a, b| a.source_rel == b.source_rel).collect();
    // Each output folder is made once, not once per line; a folder that cannot be made fails its lines' writes.
    let folders: std::collections::BTreeSet<&Path> = lines.iter().filter_map(|line| line.target_rel_stem.parent()).collect();
    for folder in folders {
        let _ = std::fs::create_dir_all(data_dir.join(folder));
    }
    // The few lines not at xWMA's 44.1 kHz share their resampling taps.
    let resample = audio_native::dsp::ResampleMemo::default();
    let results: Vec<Result<WriteStats, (String, String)>> = groups
        .par_iter()
        .map_init(audio_native::xwma::EncodeScratch::default, |scratch, group| {
            let source = source_root.join(&group[0].source_rel);
            let fail = |e: String| (source.display().to_string(), e);
            if cancel.load(Ordering::Relaxed) {
                return Err(fail("cancelled".into()));
            }
            let wem = seconds.time("source_read", || source_vfs::read(&source)).map_err(|e| fail(e.to_string()))?;
            let pcm = seconds.time("decode", || wem_to_pcm(&wem, codebooks)).map_err(fail)?;
            let xwm = seconds.time("encode", || audio_native::xwma::encode_with_scratch(&pcm, None, Some(&resample), scratch)).map_err(fail)?;
            let anim_path = source.with_extension("ffxanim");
            let anim = lips.and_then(|_| seconds.time("anim_read", || source_vfs::read(&anim_path)).ok());
            let mut written = WriteStats::default();
            for line in *group {
                let lip = match (lips, &anim) {
                    (Some(lips), Some(anim)) => match seconds.time("lip_convert", || lips.convert(anim, line.female).map(|lip| lip.to_bytes())) {
                        Ok(lip) => Some(lip),
                        Err(error) => {
                            written.lip_failed.push((anim_path.display().to_string(), error));
                            None
                        }
                    },
                    (Some(_), None) => {
                        written.no_anim += 1;
                        None
                    }
                    (None, _) => None,
                };
                written.lips += usize::from(lip.is_some());
                match write_line(data_dir, &line.target_rel_stem, &xwm, lip, seconds).map_err(fail)? {
                    true => written.fuz += 1,
                    false => written.xwm += 1,
                }
            }
            Ok(written)
        })
        .collect();
    let mut stats = WriteStats { sources: groups.len(), ..Default::default() };
    for result in results {
        match result {
            Ok(written) => {
                stats.fuz += written.fuz;
                stats.xwm += written.xwm;
                stats.lips += written.lips;
                stats.no_anim += written.no_anim;
                stats.lip_failed.extend(written.lip_failed);
            }
            Err(failure) => stats.failed.push(failure),
        }
    }
    stats
}

/// Packs every `<stem>.xwm` + `<stem>.lip` pair under `data_dir/Sound/Voice/<plugin>/<voice type>/` into
/// `<stem>.fuz` and removes both, on the caller's pool. Returns how many it packed.
pub fn pack_voice_fuz(data_dir: &Path) -> Result<usize, String> {
    let subdirs = |dir: &Path| -> Vec<PathBuf> {
        std::fs::read_dir(dir).into_iter().flatten().flatten().filter(|e| e.file_type().is_ok_and(|t| t.is_dir())).map(|e| e.path()).collect()
    };
    let folders: Vec<PathBuf> = subdirs(&data_dir.join("Sound").join("Voice")).iter().flat_map(|plugin| subdirs(plugin)).collect();
    let packed: Result<Vec<usize>, String> = folders
        .par_iter()
        .map(|folder| {
            let mut packed = 0;
            for lip_path in std::fs::read_dir(folder).map_err(|e| e.to_string())?.flatten().map(|e| e.path()) {
                if !lip_path.extension().is_some_and(|e| e.eq_ignore_ascii_case("lip")) {
                    continue;
                }
                let xwm_path = lip_path.with_extension("xwm");
                let Ok(xwm) = source_vfs::read(&xwm_path) else { continue };
                let lip = source_vfs::read(&lip_path).map_err(|e| format!("{}: {e}", lip_path.display()))?;
                std::fs::write(lip_path.with_extension("fuz"), build_fuz(&lip, &xwm)).map_err(|e| format!("{}: {e}", lip_path.display()))?;
                std::fs::remove_file(&lip_path).and_then(|()| std::fs::remove_file(&xwm_path)).map_err(|e| format!("{}: {e}", lip_path.display()))?;
                packed += 1;
            }
            Ok(packed)
        })
        .collect();
    packed.map(|counts| counts.iter().sum())
}

fn editor_id(record: &Rec) -> Option<String> {
    let edid = record.first(b"EDID")?;
    Some(String::from_utf8_lossy(edid.split(|&b| b == 0).next()?).into_owned())
}

pub struct StarfieldVoicePhase;

impl Phase for StarfieldVoicePhase {
    fn name(&self) -> &'static str {
        PHASE
    }

    fn run(&self, ctx: &mut PhaseCtx<'_>) -> Result<PhaseReport, PhaseError> {
        let log = |ctx: &PhaseCtx<'_>, level: LogLevel, message: String| {
            let _ = ctx.run.event_tx.try_send(PhaseEvent::Log { phase: PHASE, level, message });
        };
        let internal = |e: String| PhaseError::Internal(format!("{PHASE}: {e}"));
        let seconds = voice_seconds();
        // A `starfield_voice:<step>` row, with the worker seconds of the steps run so far.
        let row = |ctx: &PhaseCtx<'_>, step: &str, started: std::time::Instant, lines: usize| {
            let mut fields = vec![("parent".to_string(), JsonValue::from(PHASE)), ("lines".to_string(), JsonValue::from(lines))];
            fields.extend(seconds.fields().into_iter().filter(|(_, spent)| spent.as_f64() != Some(0.0)));
            ctx.run.event_tx.timing(format!("{PHASE}:{step}"), started.elapsed().as_secs_f64(), fields);
        };
        let plan_started = std::time::Instant::now();
        let voice_root = ctx.source_extracted_dir.join("sound").join("voice");
        if !source_vfs::is_dir(&voice_root) {
            log(ctx, LogLevel::Warn, format!("{PHASE}: {} is missing; no voice converted", voice_root.display()));
            return Ok(PhaseReport { warnings: 1, ..Default::default() });
        }
        let source_handle = ctx.run.source_handle().ok_or_else(|| internal("requires a source plugin".into()))?;
        let source_path = regen_taps::write::handle_file_path(source_handle).map(PathBuf::from).ok_or_else(|| internal("source plugin has no file".into()))?;
        let source = Plugin::open(&source_path).map_err(|e| internal(format!("{}: {e}", source_path.display())))?;
        let exe = ctx.params.get("codebook_executable").and_then(JsonValue::as_str).map(PathBuf::from).or_else(|| source_path.parent()?.parent().map(|game| game.join("Starfield.exe")));
        let codebooks = match exe.as_deref().map(codebooks_in) {
            Some(Ok(table)) => table,
            failed => {
                let why = failed.and_then(Result::err).unwrap_or_else(|| "no Starfield.exe".into());
                log(ctx, LogLevel::Warn, format!("{PHASE}: Starfield voice is Wwise Vorbis and needs the Starfield.exe codebooks ({why}); no voice converted"));
                return Ok(PhaseReport { warnings: 1, ..Default::default() });
            }
        };
        ctx.check_cancel()?;

        let run = &*ctx.run;
        let interner = &run.interner;
        let state = run.mapper_state.as_ref().ok_or_else(|| internal("mapper_state not initialized; must run after translate".into()))?;
        let output_plugin = run.config.output_plugin_name.as_str();
        let target_of = |raw: u32| state.source_to_target.get(&state.options.source_form_key_for_raw_formid(raw, interner)?).copied();

        // Voice-type folder (the source VTYP EditorID, lowercase) → output VTYP EditorID and sex.
        let mut folder_targets: FxHashMap<String, (String, bool)> = FxHashMap::default();
        for &raw in source.form_ids(b"VTYP") {
            let Some(record) = source.read(raw) else { continue };
            let Some(folder) = editor_id(&record) else { continue };
            let female = record.first(b"DNAM").and_then(|d| d.first()).is_some_and(|f| f & VTYP_FEMALE != 0);
            let Some(target) = target_of(raw) else { continue };
            let Ok(Some(converted)) = run.read_target_record_if_available(target) else { continue };
            if let Some(edid) = converted.eid.and_then(|eid| interner.resolve(eid)) {
                folder_targets.insert(folder.to_ascii_lowercase(), (edid.to_string(), female));
            }
        }

        // Voice-folder plugins: a merged INFO's contributing plugin, then its origin; else the source plugin.
        let mut plugins: Vec<String> = vec![source.name.to_ascii_lowercase()];
        let mut plugin_index = |name: &str| -> u16 {
            let name = name.to_ascii_lowercase();
            match plugins.iter().position(|p| *p == name) {
                Some(i) => i as u16,
                None => {
                    plugins.push(name);
                    (plugins.len() - 1) as u16
                }
            }
        };
        let mut origins: FxHashMap<u32, SmallVec<[u16; 2]>> = FxHashMap::default();
        for row in run.config.legacy_runtime_origins.iter().filter(|row| row.signature == "INFO") {
            let Some(local) = row.merged_form_key.split('@').next().and_then(|hex| u32::from_str_radix(hex, 16).ok()) else { continue };
            let mut search: SmallVec<[u16; 2]> = SmallVec::new();
            search.push(plugin_index(&row.contributing_plugin));
            let origin = plugin_index(&row.source_plugin);
            if !search.contains(&origin) {
                search.push(origin);
            }
            origins.insert(local & 0x00FF_FFFF, search);
        }
        let mut infos = Vec::new();
        let mut outside_output = 0usize;
        for &raw in source.form_ids(b"INFO") {
            let Some(target) = target_of(raw) else { continue };
            if !interner.resolve(target.plugin).is_some_and(|p| p.eq_ignore_ascii_case(output_plugin)) {
                outside_output += 1;
                continue;
            }
            let Some(record) = source.read(raw) else { continue };
            let wems = response_wems(&record);
            if wems.iter().all(|&w| w == 0) {
                continue;
            }
            let plugins = origins.get(&(raw & 0x00FF_FFFF)).cloned().unwrap_or_else(|| SmallVec::from_slice(&[0]));
            infos.push(InfoVoice { plugins, target_info: target.local, wems });
        }
        ctx.check_cancel()?;

        let workers = run.config.conversion_workers;
        let source_root = ctx.source_extracted_dir.to_path_buf();
        let data_dir = ctx.mod_path.join("data");
        let index = crate::worker_pool::install(workers, || VoiceIndex::build(&source_root, &plugins)).map_err(|e| internal(format!("rayon pool: {e}")))?;
        let (lines, plan) = plan_lines(&infos, &plugins, &index, output_plugin, &|folder| folder_targets.get(folder).cloned());
        drop(index);
        row(ctx, "plan", plan_started, lines.len());
        ctx.check_cancel()?;
        let lips = LipConverter::load(&source_root).map_err(|e| log(ctx, LogLevel::Warn, format!("{PHASE}: no lip sync: {e}"))).ok();
        let lines_started = std::time::Instant::now();
        let written = crate::worker_pool::install(workers, || write_lines(&source_root, &data_dir, &lines, Some(&codebooks), lips.as_ref(), ctx.cancel, &seconds))
            .map_err(|e| internal(format!("rayon pool: {e}")))?;
        row(ctx, "lines", lines_started, lines.len());
        ctx.check_cancel()?;
        for (anim, reason) in written.lip_failed.iter().take(20) {
            log(ctx, LogLevel::Warn, format!("{PHASE}: lip {anim}: {reason}"));
        }
        log(ctx, LogLevel::Info, format!("{PHASE}: lips written={} no_anim={} failed={}", written.lips, written.no_anim, written.lip_failed.len()));

        for (source, reason) in written.failed.iter().take(20) {
            log(ctx, LogLevel::Warn, format!("{PHASE}: {source}: {reason}"));
        }
        log(
            ctx,
            LogLevel::Info,
            format!(
                "{PHASE}: infos={} responses={} no_audio={} unmapped_folder_lines={} other_recordings={} outside_output={outside_output} voice_types={} lines={} wem={} fuz={} xwm={} failed={}",
                infos.len(),
                plan.responses,
                plan.no_audio,
                plan.unmapped_folder_lines,
                plan.other_recordings,
                folder_targets.len(),
                lines.len(),
                written.sources,
                written.fuz,
                written.xwm,
                written.failed.len()
            ),
        );
        Ok(PhaseReport {
            assets_written: (written.fuz + written.xwm) as u32,
            warnings: written.failed.len() as u32,
            items_failed: written.failed.len() as u32,
            ..Default::default()
        })
    }
}

#[cfg(test)]
mod tests;

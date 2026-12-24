//! `fo4_starfield_voice`: FO4 dialogue voice for `fo4:starfield`. FO4 names a line's file by its INFO and response number,
//! `Sound/Voice/<plugin>/<VTYP EditorID>/<INFO 8 hex>_<response>.fuz`; Starfield by the id the converted response holds,
//! `sound/voice/<plugin>/<voice type>/<id, 8 lowercase hex>.wem`, with the face animation of the same stem beside it. The
//! ids come from [`voice_ids`], which the record rules use too. The player's recordings stay behind: Starfield's player is
//! silent.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use audio_native::lip::{fuz_audio, fuz_lip, Lip};
use audio_native::wwise_vorbis::codebooks_in;
use audio_native::wwise_vorbis::encode::{VoiceEncoder, VOICE_RATE};
use conv_core::plugin::Plugin;
use conv_rules_starfield::fo4_starfield::voices::voice_ids;
use rayon::prelude::*;
use rustc_hash::FxHashMap;
use serde_json::Value as JsonValue;

use crate::phase::starfield_lipsync::FaceWriter;
use crate::phase::starfield_voice::wem_stem;
use crate::phase::{LogLevel, Phase, PhaseCtx, PhaseError, PhaseEvent, PhaseReport};

const PHASE: &str = "fo4_starfield_voice";
const VTYP_FEMALE: u8 = 0x02;
const PLAYER_VOICES: [&str; 2] = ["playervoicemale01", "playervoicefemale01"];

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Line {
    /// The `.fuz` or `.xwm`, relative to the extracted source root.
    source: PathBuf,
    /// Relative to the output `data/` folder, without extension.
    target: PathBuf,
    female: bool,
}

/// `<INFO 8 hex>_<response>` of a voice file name.
fn line_of(stem: &str) -> Option<(u32, u8)> {
    let (info, response) = stem.split_once('_')?;
    Some((u32::from_str_radix(info, 16).ok()? & 0x00FF_FFFF, response.parse().ok()?))
}

struct Written {
    animated: bool,
}

fn write_line(source_root: &Path, data_dir: &Path, line: &Line, encoder: &VoiceEncoder, faces: Option<&FaceWriter>, resample: &audio_native::dsp::ResampleMemo) -> Result<Written, String> {
    let bytes = source_vfs::read(source_root.join(&line.source)).map_err(|e| e.to_string())?;
    let pcm = audio_native::xwma::decode(fuz_audio(&bytes).unwrap_or(&bytes))?;
    let channels = usize::from(pcm.channels.max(1));
    let mono: Vec<f32> = pcm.samples.chunks_exact(channels).map(|frame| frame.iter().map(|s| f32::from(*s)).sum::<f32>() / (channels as f32 * 32_768.0)).collect();
    let wem = encoder.encode(&resample.resample(&mono, pcm.sample_rate, VOICE_RATE))?;
    let target = data_dir.join(&line.target);
    std::fs::write(target.with_extension("wem"), wem).map_err(|e| e.to_string())?;
    let anim = faces.zip(fuz_lip(&bytes)).and_then(|(faces, lip)| Some(faces.convert(&Lip::parse(lip).ok()?, line.female, &line.target.to_string_lossy())));
    match anim.flatten() {
        Some(anim) => std::fs::write(target.with_extension("ffxanim"), anim).map(|()| Written { animated: true }).map_err(|e| e.to_string()),
        None => Ok(Written { animated: false }),
    }
}

fn entries(dir: &Path) -> Vec<PathBuf> {
    let mut entries: Vec<PathBuf> = source_vfs::read_dir(dir).into_iter().flatten().collect();
    entries.sort();
    entries
}

fn lower_name(path: &Path) -> Option<String> {
    Some(path.file_name()?.to_str()?.to_ascii_lowercase())
}

/// Every recording a converted response names, one per output file. `females`: the converted voice types.
/// `moved`: per plugin (lowercase), the INFO ids the DLC merge moved.
fn plan(source_root: &Path, output_plugin: &str, plugins: &[String], females: &FxHashMap<String, bool>, ids: &FxHashMap<(u32, u8), u32>, moved: &FxHashMap<String, FxHashMap<u32, u32>>) -> Vec<Line> {
    let voice = Path::new("sound").join("voice");
    let output = voice.join(output_plugin.to_ascii_lowercase());
    let mut lines = Vec::new();
    for plugin in plugins {
        let moved = moved.get(plugin);
        for folder in entries(&source_root.join(&voice).join(plugin)) {
            let Some(name) = lower_name(&folder).filter(|name| !PLAYER_VOICES.contains(&name.as_str())) else { continue };
            let Some(&female) = females.get(&name) else { continue };
            for file in entries(&folder) {
                let Some((stem, "fuz" | "xwm")) = file.file_name().and_then(|n| n.to_str()).and_then(|n| n.rsplit_once('.')).map(|(stem, ext)| (stem, ext)) else { continue };
                let Some((info, response)) = line_of(stem) else { continue };
                let info = moved.and_then(|m| m.get(&info)).copied().unwrap_or(info);
                let (Some(id), Ok(source)) = (ids.get(&(info, response)), file.strip_prefix(source_root)) else { continue };
                lines.push(Line { source: source.to_path_buf(), target: output.join(&name).join(wem_stem(*id)), female });
            }
        }
    }
    lines.sort_by(|a, b| a.target.cmp(&b.target));
    lines.dedup_by(|later, first| later.target == first.target);
    lines
}

pub struct Fo4StarfieldVoicePhase;

impl Phase for Fo4StarfieldVoicePhase {
    fn name(&self) -> &'static str {
        PHASE
    }

    fn run(&self, ctx: &mut PhaseCtx<'_>) -> Result<PhaseReport, PhaseError> {
        let log = |ctx: &PhaseCtx<'_>, level: LogLevel, message: String| {
            let _ = ctx.run.event_tx.try_send(PhaseEvent::Log { phase: PHASE, level, message });
        };
        let internal = |e: String| PhaseError::Internal(format!("{PHASE}: {e}"));
        let encoder = ctx.params.get("codebook_executable").and_then(JsonValue::as_str).ok_or("no Starfield.exe".to_string()).and_then(|exe| VoiceEncoder::new(&*codebooks_in(Path::new(exe))?));
        let encoder = match encoder {
            Ok(encoder) => encoder,
            Err(why) => {
                log(ctx, LogLevel::Warn, format!("{PHASE}: Starfield voice is Wwise Vorbis and needs the Starfield.exe codebooks ({why}); no voice converted"));
                return Ok(PhaseReport { warnings: 1, ..Default::default() });
            }
        };
        let source_handle = ctx.run.source_handle().ok_or_else(|| internal("requires a source plugin".into()))?;
        let source_path = regen_taps::write::handle_file_path(source_handle).map(PathBuf::from).ok_or_else(|| internal("source plugin has no file".into()))?;
        let source = Plugin::open(&source_path).map_err(|e| internal(format!("{}: {e}", source_path.display())))?;
        let text = |data: &[u8]| String::from_utf8_lossy(data.split(|b| *b == 0).next().unwrap_or(data)).to_ascii_lowercase();
        let females: FxHashMap<String, bool> = source
            .form_ids(b"VTYP")
            .iter()
            .filter_map(|raw| source.read(*raw))
            .filter_map(|rec| Some((text(rec.first(b"EDID")?), rec.first(b"DNAM").and_then(|d| d.first()).is_some_and(|f| f & VTYP_FEMALE != 0))))
            .collect();
        let moved: FxHashMap<String, FxHashMap<u32, u32>> = crate::script_conversion::moved_ids(ctx.mod_path)
            .map_err(|e| internal(e.to_string()))?
            .into_iter()
            .map(|(plugin, ids)| (plugin.to_ascii_lowercase(), ids.into_iter().map(|(from, to)| (from & 0x00FF_FFFF, to & 0x00FF_FFFF)).collect()))
            .collect();
        let mut plugins: Vec<String> = moved.keys().cloned().chain(["fallout4.esm".into(), source.name.to_ascii_lowercase()]).collect();
        plugins.sort();
        plugins.dedup();
        let lines = plan(ctx.source_extracted_dir, &ctx.run.config.output_plugin_name, &plugins, &females, &voice_ids(&source), &moved);
        ctx.check_cancel()?;

        let faces = FaceWriter::load(|rel| ctx.vanilla_target_file(rel)).map_err(|e| log(ctx, LogLevel::Warn, format!("{PHASE}: no lip sync: {e}"))).ok();
        let (source_root, data_dir) = (ctx.source_extracted_dir.to_path_buf(), ctx.mod_path.join("data"));
        let folders: std::collections::BTreeSet<&Path> = lines.iter().filter_map(|line| line.target.parent()).collect();
        for folder in folders {
            std::fs::create_dir_all(data_dir.join(folder)).map_err(|e| internal(e.to_string()))?;
        }
        let (resample, cancel): (_, &AtomicBool) = (audio_native::dsp::ResampleMemo::default(), ctx.cancel);
        let results: Vec<Result<Written, String>> = crate::worker_pool::install(ctx.run.config.conversion_workers, || {
            lines
                .par_iter()
                .map(|line| {
                    if cancel.load(Ordering::Relaxed) {
                        return Err("cancelled".into());
                    }
                    write_line(&source_root, &data_dir, line, &encoder, faces.as_ref(), &resample).map_err(|e| format!("{}: {e}", line.source.display()))
                })
                .collect()
        })
        .map_err(|e| internal(format!("rayon pool: {e}")))?;
        ctx.check_cancel()?;
        let failed: Vec<&String> = results.iter().filter_map(|r| r.as_ref().err()).collect();
        for reason in failed.iter().take(20) {
            log(ctx, LogLevel::Warn, format!("{PHASE}: {reason}"));
        }
        let animated = results.iter().flatten().filter(|w| w.animated).count();
        log(ctx, LogLevel::Info, format!("{PHASE}: wrote {} of {} lines, {animated} with lip sync", lines.len() - failed.len(), lines.len()));
        Ok(PhaseReport { assets_written: (lines.len() - failed.len() + animated) as u32, warnings: failed.len() as u32, items_failed: failed.len() as u32, ..Default::default() })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recordings_take_the_ids_of_the_responses_they_voice() {
        let temp = tempfile::tempdir().unwrap();
        for file in ["fallout4.esm/MaleRough/00000801_1.fuz", "fallout4.esm/MaleRough/00000801_2.fuz", "fallout4.esm/PlayerVoiceMale01/00000801_1.fuz", "fallout4.esm/NoSuchVoice/00000801_1.fuz", "dlc.esm/MaleRough/01000802_1.fuz"] {
            let path = temp.path().join("sound/voice").join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, b"").unwrap();
        }
        let females = FxHashMap::from_iter([("malerough".to_string(), false), ("playervoicemale01".to_string(), false)]);
        let ids = FxHashMap::from_iter([((0x801, 1), 0x801), ((0x801, 2), 0xFF_FFFF), ((0x900, 1), 0x900)]);
        let moved = FxHashMap::from_iter([("dlc.esm".to_string(), FxHashMap::from_iter([(0x802, 0x900)]))]);
        let lines = plan(temp.path(), "Out.esm", &["dlc.esm".into(), "fallout4.esm".into()], &females, &ids, &moved);
        let names: Vec<String> = lines.iter().map(|l| l.target.to_string_lossy().replace('\\', "/")).collect();
        assert_eq!(names, ["00000801", "00000900", "00ffffff"].map(|id| format!("sound/voice/out.esm/malerough/{id}")));
    }
}

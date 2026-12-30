use std::fs;
use std::path::{Path, PathBuf};

use serde_json::json;

pub use audio_native::decode::{DecodedAudio, decode_audio_file, decode_to_wav};

use crate::model::models::AssetRef;

const LEGACY_TRANSCODE_EXTENSIONS: [&str; 3] = [".mp3", ".ogg", ".wav"];

/// The conversion crate's `SourceAssetInventory::discover_legacy_music_json`, which is
/// crate-private there; the driver supplies it.
pub trait LegacyMusicInventory {
    fn discover_legacy_music_json(&self, options_json: &str) -> Result<String, String>;
}

pub fn discover_legacy_music_tracks(
    inventory: &dyn LegacyMusicInventory,
    source_game: &str,
    target_game: &str,
    primary_roots: &[PathBuf],
    additional_roots: &[PathBuf],
) -> Result<Vec<std::collections::BTreeMap<String, String>>, String> {
    let paths = |roots: &[PathBuf]| roots.iter().map(|r| r.display().to_string()).collect::<Vec<_>>();
    let options = json!({
        "source_game": source_game,
        "target_game": target_game,
        "primary_roots": paths(primary_roots),
        "additional_roots": paths(additional_roots),
    });
    let text = inventory.discover_legacy_music_json(&options.to_string())?;
    serde_json::from_str(&text).map_err(|e| e.to_string())
}

pub type AudioConverter<'a> = &'a dyn Fn(&Path, &Path) -> Result<(), String>;

/// Replaces each convertible sound asset with its cached `.xwm` twin under `cache_root`, converting it (with
/// `converter`, default [`convert_legacy_audio_to_xwm`]) when the cache is missing, empty or older than the source.
pub fn prepare_legacy_music_assets(assets: Vec<AssetRef>, cache_root: &Path, converter: Option<AudioConverter<'_>>) -> Result<Vec<AssetRef>, String> {
    let default_converter = |source: &Path, destination: &Path| convert_legacy_audio_to_xwm(source, destination);
    let convert: AudioConverter<'_> = converter.unwrap_or(&default_converter);
    let (prepared, jobs) = plan_legacy_music_transcodes(assets, cache_root)?;
    for (source, destination) in &jobs {
        convert(source, destination)?;
    }
    Ok(prepared)
}

/// [`prepare_legacy_music_assets`] with the default converter on `workers` threads. `progress` gets (done, total,
/// destination) after each transcode. On failure, the error of the first failing track in asset order.
pub fn prepare_legacy_music_assets_parallel(
    assets: Vec<AssetRef>,
    cache_root: &Path,
    workers: usize,
    progress: &(dyn Fn(usize, usize, &Path) + Sync),
) -> Result<Vec<AssetRef>, String> {
    use rayon::prelude::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    let (prepared, jobs) = plan_legacy_music_transcodes(assets, cache_root)?;
    let done = AtomicUsize::new(0);
    let pool = rayon::ThreadPoolBuilder::new().num_threads(workers.max(1)).build().map_err(|e| e.to_string())?;
    let outcomes: Vec<Result<(), String>> = pool.install(|| {
        jobs.par_iter()
            .map(|(source, destination)| {
                let outcome = convert_legacy_audio_to_xwm(source, destination);
                progress(done.fetch_add(1, Ordering::Relaxed) + 1, jobs.len(), destination);
                outcome
            })
            .collect()
    });
    outcomes.into_iter().collect::<Result<(), String>>()?;
    Ok(prepared)
}

/// The prepared assets plus the (source, cache destination) transcodes they still need, in asset
/// order; a destination is queued once, as the serial loop converted it once and then found it current.
fn plan_legacy_music_transcodes(assets: Vec<AssetRef>, cache_root: &Path) -> Result<(Vec<AssetRef>, Vec<(PathBuf, PathBuf)>), String> {
    let mut jobs: Vec<(PathBuf, PathBuf)> = Vec::new();
    let mut queued = std::collections::HashSet::new();
    let mut prepared = Vec::with_capacity(assets.len());
    for asset in assets {
        let resolved = asset.resolved_path.clone().filter(|p| !p.is_empty());
        let (true, Some(resolved)) = (matches!(asset.asset_type.as_str(), "sound" | "audio"), resolved) else {
            prepared.push(asset);
            continue;
        };
        let source = PathBuf::from(resolved);
        let suffix = source.extension().map(|e| format!(".{}", e.to_string_lossy().to_lowercase())).unwrap_or_default();
        // XWM has no smpl loop points, so a looping SNDR on one never stops; FO4 ships every loop as WAV.
        if !LEGACY_TRANSCODE_EXTENSIONS.contains(&suffix.as_str()) || audio_native::wav::has_loop_or_cue_markers(&source) {
            prepared.push(asset);
            continue;
        }
        let relative = PathBuf::from(asset.source_path.replace('\\', "/")).with_extension("xwm");
        let destination = cache_root.join(&relative);
        let source_modified = source_vfs::modified(&source).map_err(|e| format!("{}: {e}", source.display()))?;
        let current = fs::metadata(&destination).is_ok_and(|m| m.is_file() && m.len() > 0 && m.modified().is_ok_and(|t| t >= source_modified));
        if !current && queued.insert(destination.clone()) {
            if let Some(parent) = destination.parent() {
                crate::util::named_fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            jobs.push((source, destination.clone()));
        }
        prepared.push(AssetRef {
            source_path: relative.to_string_lossy().replace('\\', "/"),
            resolved_path: Some(destination.display().to_string()),
            resolution_error: None,
            ..asset
        });
    }
    Ok((prepared, jobs))
}

/// MP3/OGG/WAV -> XWM (xWMAEncode's default 48 kbps) through a temporary WAV.
pub fn convert_legacy_audio_to_xwm(source: &Path, destination: &Path) -> Result<(), String> {
    let token = format!("{}.{:?}", std::process::id(), std::thread::current().id()).replace(['(', ')'], "");
    let stem = destination.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let temporary_wav = destination.with_file_name(format!(".{stem}.{token}.wav"));
    let temporary_xwm = destination.with_file_name(format!(".{stem}.{token}.xwm"));
    let outcome = (|| {
        decode_to_wav(source, &temporary_wav)?;
        audio_native::xwma::encode_file(&temporary_wav, &temporary_xwm, None)?;
        fs::rename(&temporary_xwm, destination).map_err(|e| e.to_string())
    })();
    let _ = fs::remove_file(&temporary_wav);
    let _ = fs::remove_file(&temporary_xwm);
    outcome
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sound(root: &Path, rel: &str) -> AssetRef {
        let path = root.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, b"mp3").unwrap();
        AssetRef { asset_type: "sound".into(), source_path: rel.into(), resolved_path: Some(path.display().to_string()), ..Default::default() }
    }

    /// The parallel transcode keeps asset order and queues a shared destination once, as the serial loop converted it once.
    #[test]
    fn transcode_plan_keeps_asset_order_and_queues_each_destination_once() {
        let tmp = tempfile::tempdir().unwrap();
        let cache = tmp.path().join("cache");
        let assets = vec![
            sound(tmp.path(), "music/b.mp3"),
            AssetRef { asset_type: "texture".into(), source_path: "t.dds".into(), ..Default::default() },
            sound(tmp.path(), "music/a.mp3"),
            sound(tmp.path(), "music/b.mp3"),
        ];
        let (prepared, jobs) = plan_legacy_music_transcodes(assets, &cache).unwrap();
        let paths: Vec<&str> = prepared.iter().map(|a| a.source_path.as_str()).collect();
        assert_eq!(paths, ["music/b.xwm", "t.dds", "music/a.xwm", "music/b.xwm"]);
        let destinations: Vec<PathBuf> = jobs.into_iter().map(|(_, destination)| destination).collect();
        assert_eq!(destinations, [cache.join("music/b.xwm"), cache.join("music/a.xwm")]);
    }

    #[test]
    fn looping_wav_keeps_its_loop_points_instead_of_becoming_xwm() {
        let tmp = tempfile::tempdir().unwrap();
        let wav = |rel: &str, markers: &[(u32, String)]| {
            let path = tmp.path().join(rel);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            audio_native::wav::write_wav_with_markers(&path, &[0; 64], 22_050, markers, Some((8, 56))).unwrap();
            AssetRef { asset_type: "sound".into(), source_path: rel.into(), resolved_path: Some(path.display().to_string()), ..Default::default() }
        };
        let loop_markers = [(8, "LOOP_START".to_string()), (56, "LOOP_END".to_string())];
        let assets = vec![wav("fx/fire_lpm.wav", &loop_markers), wav("fx/shot.wav", &[])];
        let (prepared, jobs) = plan_legacy_music_transcodes(assets, &tmp.path().join("cache")).unwrap();
        let paths: Vec<&str> = prepared.iter().map(|a| a.source_path.as_str()).collect();
        assert_eq!(paths, ["fx/fire_lpm.wav", "fx/shot.xwm"]);
        assert_eq!(jobs.len(), 1);
    }
}

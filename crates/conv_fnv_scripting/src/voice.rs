//! FNV voices are OGG files while FO4 dialogue uses FUZ containers (an XWM stream plus regenerated LIP data), so this
//! module emits a manifest instead of a fake FUZ header around OGG bytes. `bacup_driver::assets::fnv_voice` consumes it.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

pub const FNV_VOICE_MANIFEST_VERSION: u32 = 1;

/// `(origin plugin lowercase, INFO id, response number)` -> voice-type folders (lowercase) holding an OGG.
pub type VoiceFileIndex = HashMap<(String, u32, u8), BTreeSet<String>>;

/// Indexes `<root>/sound/voice/<plugin>/<voice type>/[<prefix>_]<info id>[_<response>].(ogg|mp3|wav)` across roots.
pub fn index_voice_files(roots: &[PathBuf]) -> VoiceFileIndex {
    let mut index = VoiceFileIndex::new();
    let list = |dir: &std::path::Path| source_vfs::read_dir(dir).into_iter().flatten();
    for root in roots {
        for plugin_dir in list(&root.join("sound").join("voice")).filter(|p| source_vfs::is_dir(&p)) {
            let plugin = plugin_dir.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
            for voice_dir in list(&plugin_dir).filter(|p| source_vfs::is_dir(&p)) {
                let voice_type = voice_dir.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
                for file in list(&voice_dir) {
                    if let Some((info, response)) = voice_file_key(&file.file_name().unwrap_or_default().to_string_lossy()) {
                        index.entry((plugin.clone(), info, response)).or_default().insert(voice_type.clone());
                    }
                }
            }
        }
    }
    index
}

fn voice_file_key(file_name: &str) -> Option<(u32, u8)> {
    // Mods also ship lines as MP3 or WAV, which FNV plays like the OGG of the same name.
    let lower = file_name.to_lowercase();
    let stem = [".ogg", ".mp3", ".wav"].iter().find_map(|ext| lower.strip_suffix(ext))?.to_string();
    let parts: Vec<&str> = stem.rsplit('_').collect();
    let hex = |text: &str| (text.len() == 8).then(|| u32::from_str_radix(text, 16).ok()).flatten();
    match parts.as_slice() {
        [response, info, ..] if hex(info).is_some() => Some((hex(info)?, response.parse().ok()?)),
        [info, ..] => Some((hex(info)?, 1)),
        [] => None,
    }
}

/// Where an INFO's voice files live before the source merge renumbered it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VoiceOrigin {
    pub plugin: String,
    /// Manifest provenance key of the extracted root: `<origin row's game>-base` (`fnv-base` or `fo3-base`).
    pub root_key: String,
    /// The INFO id in the plugin's voice file names (load-order byte zeroed).
    pub info_local: u32,
}

impl VoiceOrigin {
    /// From a merge runtime-origin row, whose `source_plugin` already owns the record and whose `source_form_key` id is
    /// plugin-local.
    pub fn from_runtime_origin(row: &crate::component::LegacyRuntimeOriginRow) -> Option<Self> {
        let id = u32::from_str_radix(row.source_form_key.split('@').next()?, 16).ok()?;
        Some(Self { plugin: row.source_plugin.clone(), root_key: format!("{}-base", row.source_game), info_local: id & 0x00FF_FFFF })
    }
}

#[derive(Debug, Clone)]
pub struct VoiceInfoInput {
    pub target_info_local: u32,
    pub origin: Option<VoiceOrigin>,
    /// `(TRDT response number, NAM1 text)`.
    pub responses: Vec<(u8, Option<String>)>,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct VoiceManifestStats {
    pub infos: usize,
    pub infos_with_entries: usize,
    pub entries: usize,
    pub entries_without_transcript: usize,
    /// Reason -> count: per INFO for INFO-level gaps, per voice file for voice-type gaps.
    pub unresolved: BTreeMap<String, usize>,
}

/// An INFO (or one of its voice files) that gets no FO4 audio, and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VoiceGap {
    pub info_form_id: String,
    pub origin_plugin: Option<String>,
    pub source_info_form_id: Option<String>,
    /// Set for a voice-file gap; an INFO-level gap leaves it empty.
    pub source_voice_type: Option<String>,
    pub reason: String,
}

/// One manifest entry per source voice file of each translated INFO response. `target_voice_type`
/// maps an origin's source voice-type folder to the FO4 VTYP EditorID, or names why it cannot.
pub fn build_voice_manifest(
    infos: &[VoiceInfoInput],
    index: &VoiceFileIndex,
    target_plugin: &str,
    mut target_voice_type: impl FnMut(&VoiceOrigin, &str) -> Result<String, String>,
) -> (FnvVoiceManifest, VoiceManifestStats) {
    let mut manifest = FnvVoiceManifest::default();
    let mut stats = VoiceManifestStats { infos: infos.len(), ..Default::default() };
    let mut seen_targets = HashSet::new();
    let gap = |stats: &mut VoiceManifestStats, gaps: &mut Vec<VoiceGap>, info: &VoiceInfoInput, voice_type: Option<&str>, reason: &str| {
        *stats.unresolved.entry(reason.to_string()).or_default() += 1;
        gaps.push(VoiceGap {
            info_form_id: format!("{:08X}", info.target_info_local),
            origin_plugin: info.origin.as_ref().map(|origin| origin.plugin.clone()),
            source_info_form_id: info.origin.as_ref().map(|origin| format!("{:08X}", origin.info_local)),
            source_voice_type: voice_type.map(str::to_string),
            reason: reason.to_string(),
        });
    };
    for info in infos {
        let Some(origin) = &info.origin else {
            gap(&mut stats, &mut manifest.gaps, info, None, "INFO has no merge origin row");
            continue;
        };
        if info.responses.is_empty() {
            gap(&mut stats, &mut manifest.gaps, info, None, "INFO has no responses");
            continue;
        }
        let plugin_key = origin.plugin.to_lowercase();
        let mut found_any = false;
        let before = manifest.entries.len();
        for (number, text) in &info.responses {
            let Some(voice_types) = index.get(&(plugin_key.clone(), origin.info_local, *number)) else { continue };
            found_any = true;
            for voice_type in voice_types {
                let edid = match target_voice_type(origin, voice_type) {
                    Ok(edid) => edid,
                    Err(reason) => {
                        gap(&mut stats, &mut manifest.gaps, info, Some(voice_type), &reason);
                        continue;
                    }
                };
                let entry = FnvVoiceManifestEntry::new_with_provenance(
                    origin.plugin.clone(),
                    origin.root_key.clone(),
                    voice_type.clone(),
                    format!("{:08X}", origin.info_local),
                    target_plugin,
                    edid,
                    format!("{:08X}", info.target_info_local),
                    u32::from(number.saturating_sub(1)),
                    text.clone(),
                );
                if !seen_targets.insert(entry.target_path.to_lowercase()) {
                    gap(&mut stats, &mut manifest.gaps, info, Some(voice_type), "voice file maps to a FUZ another voice type already writes");
                    continue;
                }
                stats.entries_without_transcript += usize::from(entry.transcript.is_none());
                manifest.entries.push(entry);
            }
        }
        if !found_any {
            gap(&mut stats, &mut manifest.gaps, info, None, "no source OGG for any response");
        } else if manifest.entries.len() > before {
            stats.infos_with_entries += 1;
        }
    }
    stats.entries = manifest.entries.len();
    (manifest, stats)
}

/// One response that needs the authoritative WAV -> LIP/XWM -> FUZ pipeline.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FnvVoiceManifestEntry {
    /// The source plugin that owns this INFO response before merge flattening.
    pub origin_plugin: String,
    /// Stable key for the extracted data root containing `origin_plugin` voices.
    pub source_root: String,
    pub source_voice_type: String,
    /// The INFO id in `origin_plugin`'s voice file names (the merge renumbers DLC INFOs).
    pub source_info_form_id: String,
    pub source_candidates: Vec<String>,
    pub target_plugin: String,
    /// FO4 VTYP EDID.  This is never inferred by the manifest consumer.
    pub target_voice_type_edid: String,
    /// The target INFO id, which names the FUZ.
    pub info_form_id: String,
    /// Zero-based response index; FO4 filenames are one-based.
    pub response_index: u32,
    pub target_path: String,
    pub transcript: Option<String>,
}

/// JSON payload consumed by `bacup_lib.fnv_voice`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FnvVoiceManifest {
    pub version: u32,
    pub entries: Vec<FnvVoiceManifestEntry>,
    /// Every INFO or voice file left without audio, and why; the voice step ignores it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub gaps: Vec<VoiceGap>,
}

impl Default for FnvVoiceManifest {
    fn default() -> Self {
        Self {
            version: FNV_VOICE_MANIFEST_VERSION,
            entries: Vec::new(),
            gaps: Vec::new(),
        }
    }
}

impl FnvVoiceManifestEntry {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        source_plugin: impl Into<String>,
        source_voice_type: impl Into<String>,
        target_plugin: impl Into<String>,
        target_voice_type_edid: impl Into<String>,
        info_form_id: impl AsRef<str>,
        response_index: u32,
        transcript: Option<String>,
    ) -> Self {
        let source_plugin = source_plugin.into();
        Self::new_with_provenance(
            source_plugin.clone(),
            source_plugin,
            source_voice_type,
            info_form_id.as_ref(),
            target_plugin,
            target_voice_type_edid,
            info_form_id.as_ref(),
            response_index,
            transcript,
        )
    }

    /// Production merged-source callers use this instead of the compatibility `new`, whose root key equals its source plugin.
    #[allow(clippy::too_many_arguments)]
    pub fn new_with_provenance(
        origin_plugin: impl Into<String>,
        source_root: impl Into<String>,
        source_voice_type: impl Into<String>,
        source_info_form_id: impl AsRef<str>,
        target_plugin: impl Into<String>,
        target_voice_type_edid: impl Into<String>,
        info_form_id: impl AsRef<str>,
        response_index: u32,
        transcript: Option<String>,
    ) -> Self {
        let origin_plugin = origin_plugin.into();
        let source_root = source_root.into();
        let source_voice_type = source_voice_type.into();
        let target_plugin = target_plugin.into();
        let target_voice_type_edid = target_voice_type_edid.into();
        let source_info_form_id = normalize_info_form_id(source_info_form_id.as_ref());
        let info_form_id = normalize_info_form_id(info_form_id.as_ref());
        let source_candidates = fnv_voice_source_candidates(
            &origin_plugin,
            &source_voice_type,
            &source_info_form_id,
            response_index,
        );
        let target_path = fnv_to_fo4_response_voice_path(
            &target_plugin,
            &target_voice_type_edid,
            &info_form_id,
            response_index,
        );
        Self {
            origin_plugin,
            source_root,
            source_voice_type,
            source_info_form_id,
            source_candidates,
            target_plugin,
            target_voice_type_edid,
            info_form_id,
            response_index,
            target_path,
            transcript,
        }
    }
}

/// The target plugin and FO4 voice-type EDID are explicit because they are record mappings, not defaults. Response
/// filenames use a one-based suffix.
pub fn fnv_to_fo4_response_voice_path(
    target_plugin: &str,
    target_voice_type_edid: &str,
    info_form_id: &str,
    response_index: u32,
) -> String {
    format!(
        "Sound/Voice/{target_plugin}/{target_voice_type_edid}/{}_{}.fuz",
        normalize_info_form_id(info_form_id),
        response_index + 1,
    )
}

/// For callers without a response index; new code uses `fnv_to_fo4_response_voice_path`.
pub fn fnv_to_fo4_voice_path(
    mod_prefix: &str,
    source_plugin: &str,
    voice_type: &str,
    form_id: &str,
) -> String {
    let target_plugin = format!("{mod_prefix}_nv_{source_plugin}");
    fnv_to_fo4_response_voice_path(&target_plugin, voice_type, form_id, 0)
}

/// Most FNV responses use the one-based response suffix; some legacy assets omit `_1` for their first response, so
/// response zero carries that exact fallback rather than guessing another response's audio.
pub fn fnv_voice_source_candidates(
    source_plugin: &str,
    source_voice_type: &str,
    info_form_id: &str,
    response_index: u32,
) -> Vec<String> {
    let prefix = format!(
        "Sound/Voice/{source_plugin}/{source_voice_type}/{}",
        normalize_info_form_id(info_form_id)
    );
    let mut candidates = vec![format!("{prefix}_{}.ogg", response_index + 1)];
    if response_index == 0 {
        candidates.push(format!("{prefix}.ogg"));
    }
    candidates
}

fn normalize_info_form_id(info_form_id: &str) -> String {
    let trimmed = info_form_id
        .trim()
        .trim_start_matches("0x")
        .trim_start_matches("0X");
    u32::from_str_radix(trimmed, 16)
        .map(|value| format!("{value:08X}"))
        .unwrap_or_else(|_| trimmed.to_uppercase())
}

pub fn fnv_voice_source_path(source_plugin: &str, voice_type: &str, form_id: &str) -> String {
    fnv_voice_source_candidates(source_plugin, voice_type, form_id, 0)
        .into_iter()
        .next()
        .expect("FNV voice candidates always contains the numbered path")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fo4_response_voice_path_is_scoped_to_its_response() {
        {
            assert_eq!(
                fnv_to_fo4_response_voice_path(
                    "B21_nv_FalloutNV.esm",
                    "MaleAdult01DefaultB",
                    "130161",
                    0,
                ),
                "Sound/Voice/B21_nv_FalloutNV.esm/MaleAdult01DefaultB/00130161_1.fuz"
            );
            assert!(
                fnv_to_fo4_response_voice_path("Converted.esm", "Voice", "1", 0)
                    .ends_with("/00000001_1.fuz")
            );
            assert_eq!(
                fnv_to_fo4_response_voice_path(
                    "B21_nv_FalloutNV.esm",
                    "MaleAdult01DefaultB",
                    "134b9b",
                    1,
                ),
                "Sound/Voice/B21_nv_FalloutNV.esm/MaleAdult01DefaultB/00134B9B_2.fuz"
            );
        }
        {
            assert_eq!(
                fnv_voice_source_candidates("FalloutNV.esm", "MaleAdult", "134B9B", 1),
                vec!["Sound/Voice/FalloutNV.esm/MaleAdult/00134B9B_2.ogg"]
            );
            assert_eq!(
                fnv_voice_source_candidates("FalloutNV.esm", "MaleAdult", "130161", 0),
                vec![
                    "Sound/Voice/FalloutNV.esm/MaleAdult/00130161_1.ogg",
                    "Sound/Voice/FalloutNV.esm/MaleAdult/00130161.ogg",
                ]
            );
        }
    }

    #[test]
    fn golden_entries_require_mapped_fo4_voice_type() {
        let first = FnvVoiceManifestEntry::new_with_provenance(
            "FalloutNV.esm",
            "fnv-base",
            "MaleAdult",
            "130161",
            "B21_nv_FalloutNV.esm",
            "MaleAdult01DefaultB",
            "130161",
            0,
            Some("Hello.".into()),
        );
        let second = FnvVoiceManifestEntry::new_with_provenance(
            "Fallout3.esm",
            "fo3-base",
            "MaleAdult",
            "2A8C1",
            "B21_nv_FalloutNV.esm",
            "MaleAdult01DefaultB",
            "134B9B",
            1,
            Some("Goodbye.".into()),
        );
        let manifest = FnvVoiceManifest {
            version: FNV_VOICE_MANIFEST_VERSION,
            entries: vec![first, second],
            gaps: Vec::new(),
        };
        let json = serde_json::to_value(&manifest).expect("manifest serializes");
        let entries = json["entries"].as_array().expect("entries");
        assert_eq!(entries[0]["target_voice_type_edid"], "MaleAdult01DefaultB");
        assert_eq!(entries[0]["origin_plugin"], "FalloutNV.esm");
        assert_eq!(entries[0]["source_root"], "fnv-base");
        assert_eq!(
            entries[0]["target_path"],
            "Sound/Voice/B21_nv_FalloutNV.esm/MaleAdult01DefaultB/00130161_1.fuz"
        );
        assert_eq!(
            entries[1]["target_path"],
            "Sound/Voice/B21_nv_FalloutNV.esm/MaleAdult01DefaultB/00134B9B_2.fuz"
        );
        assert_eq!(entries[1]["source_candidates"][0], "Sound/Voice/Fallout3.esm/MaleAdult/0002A8C1_2.ogg");
        assert_ne!(entries[0]["target_voice_type_edid"], "MaleEvenToned");
    }

    #[test]
    fn origin_rows_name_the_voicing_plugin() {
        let row = |game: &str, plugin: &str, key: &str| crate::component::LegacyRuntimeOriginRow {
            signature: "INFO".into(),
            merged_form_key: "123456@FalloutNV.esm".into(),
            source_game: game.into(),
            source_plugin: plugin.into(),
            source_form_key: key.into(),
            contributing_plugin: plugin.into(),
            source_parent_form_key: None,
            merged_parent_form_key: None,
            child_group_type: None,
        };
        let origin = |r| VoiceOrigin::from_runtime_origin(&r).map(|o| (o.plugin, o.root_key, o.info_local));
        assert_eq!(origin(row("fo3", "Zeta.esm", "000058C4@Zeta.esm")), Some(("Zeta.esm".into(), "fo3-base".into(), 0x58C4)));
        // The FO3 run: its base-game INFOs voice from the FO3 run's own root.
        let fo3 = VoiceOrigin::from_runtime_origin(&row("fo3", "Fallout3.esm", "000377F1@Fallout3.esm")).unwrap();
        assert_eq!((fo3.plugin.as_str(), fo3.root_key.as_str(), fo3.info_local), ("Fallout3.esm", "fo3-base", 0x377F1));
        assert_eq!(origin(row("fnv", "FalloutNV.esm", "0017523D@FalloutNV.esm")), Some(("FalloutNV.esm".into(), "fnv-base".into(), 0x17523D)));
        assert_eq!(origin(row("fnv", "FalloutNV.esm", "not-hex")), None);
    }
    #[test]
    fn voice_file_names_give_info_and_response() {
        assert_eq!(voice_file_key("genericadultcombat_hit_0017523D_2.ogg"), Some((0x0017_523D, 2)));
        assert_eq!(voice_file_key("0017523d_1.ogg"), Some((0x0017_523D, 1)));
        assert_eq!(voice_file_key("0017523d.ogg"), Some((0x0017_523D, 1)));
        assert_eq!(voice_file_key("TFDialogue_Topic_0076DA6C_2.WAV"), Some((0x0076_DA6C, 2)));
        assert_eq!(voice_file_key("q_topic_0017523d_3.mp3"), Some((0x0017_523D, 3)));
        assert_eq!(voice_file_key("0017523d_1.lip"), None);
        assert_eq!(voice_file_key("notes_here.ogg"), None);
    }

    #[test]
    fn manifest_covers_every_voice_folder_and_reports_gaps() {
        let tmp = tempfile::tempdir().unwrap();
        for (folder, file) in [
            ("maleadult01", "q_topic_0002a8c1_1.ogg"),
            ("femaleadult01", "q_topic_0002a8c1_1.ogg"),
            ("femaleadult01", "q_topic_0002a8c1_2.ogg"),
            ("unmapped", "q_topic_0002a8c1_2.ogg"),
            ("femaleadult01", "q_topic_0002a8c1_1.lip"),
        ] {
            let dir = tmp.path().join("sound/voice/fallout3.esm").join(folder);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join(file), b"").unwrap();
        }
        let index = index_voice_files(&[tmp.path().to_path_buf()]);
        let origin = |local| Some(VoiceOrigin { plugin: "Fallout3.esm".into(), root_key: "fo3-base".into(), info_local: local });
        let infos = [
            VoiceInfoInput { target_info_local: 0x0150_00AA, origin: origin(0x2A8C1), responses: vec![(1, Some("One.".into())), (2, None)] },
            VoiceInfoInput { target_info_local: 0x0150_00AB, origin: origin(0x99999), responses: vec![(1, Some("Silent.".into()))] },
            VoiceInfoInput { target_info_local: 0x0150_00AC, origin: None, responses: vec![(1, None)] },
        ];
        let (manifest, stats) = build_voice_manifest(&infos, &index, "Out.esm", |_, folder| match folder {
            "unmapped" => Err("voice type has no target VTYP".into()),
            other => Ok(format!("B21_{other}")),
        });
        let targets: Vec<_> = manifest.entries.iter().map(|e| (e.target_path.as_str(), e.source_candidates[0].as_str())).collect();
        assert_eq!(
            targets,
            vec![
                ("Sound/Voice/Out.esm/B21_femaleadult01/015000AA_1.fuz", "Sound/Voice/Fallout3.esm/femaleadult01/0002A8C1_1.ogg"),
                ("Sound/Voice/Out.esm/B21_maleadult01/015000AA_1.fuz", "Sound/Voice/Fallout3.esm/maleadult01/0002A8C1_1.ogg"),
                ("Sound/Voice/Out.esm/B21_femaleadult01/015000AA_2.fuz", "Sound/Voice/Fallout3.esm/femaleadult01/0002A8C1_2.ogg"),
            ]
        );
        assert_eq!(manifest.entries[0].transcript.as_deref(), Some("One."));
        assert_eq!((stats.infos, stats.infos_with_entries, stats.entries, stats.entries_without_transcript), (3, 1, 3, 1));
        assert_eq!(
            stats.unresolved,
            BTreeMap::from([
                ("INFO has no merge origin row".to_string(), 1),
                ("no source OGG for any response".to_string(), 1),
                ("voice type has no target VTYP".to_string(), 1),
            ])
        );
        let gaps: Vec<_> = manifest.gaps.iter().map(|g| (g.info_form_id.as_str(), g.source_voice_type.as_deref(), g.reason.as_str())).collect();
        assert_eq!(
            gaps,
            vec![
                ("015000AA", Some("unmapped"), "voice type has no target VTYP"),
                ("015000AB", None, "no source OGG for any response"),
                ("015000AC", None, "INFO has no merge origin row"),
            ]
        );
    }
}

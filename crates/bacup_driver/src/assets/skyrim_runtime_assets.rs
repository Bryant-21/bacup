//! Evidence-backed copy of Skyrim quest/dialogue runtime artifacts (FUZ/XWM/WAV, LIP, SEQ) into the FO4 output
//! Data dir. Files keep the source mtime, and symlink escapes are checked only for paths that exist.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

use super::py_repr;
use thiserror::Error;

const MANIFEST_FIELDS: [&str; 2] = ["output_plugin", "intents"];
const INTENT_FIELDS: [&str; 14] = [
    "source_info",
    "target_info",
    "source_speaker",
    "target_speaker",
    "response_number",
    "transcript",
    "voice_type",
    "target_voice_path",
    "source_fuz",
    "source_lip",
    "target_audio",
    "target_lip",
    "sequence",
    "admission",
];
const VOICE_TYPE_FIELDS: [&str; 3] = ["source_voice_type", "target_voice_type", "target_identity"];
const EVIDENCE_FIELDS: [&str; 5] = ["relative_path", "exists", "byte_len", "blake3", "provenance"];
const SOURCE_ARCHIVE_PROVENANCE_FIELDS: [&str; 2] = ["kind", "archive"];
const LOOSE_FILE_PROVENANCE_FIELDS: [&str; 1] = ["kind"];
const CONVERTED_PROVENANCE_FIELDS: [&str; 3] = ["kind", "source_blake3", "converter"];
const AUDIO_FIELDS: [&str; 2] = ["format", "evidence"];
const SEQUENCE_FIELDS: [&str; 3] = ["kind", "source_seq", "target_seq"];

#[derive(Debug, Error, PartialEq, Eq)]
pub enum SkyrimAssetError {
    #[error("{0}")]
    Value(String),
    #[error("{0}")]
    Missing(String),
}

type Result<T> = std::result::Result<T, SkyrimAssetError>;

fn value_error<T>(message: impl Into<String>) -> Result<T> {
    Err(SkyrimAssetError::Value(message.into()))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkyrimQuestRuntimeAssetCopy {
    pub semantic_role: String,
    pub source_path: String,
    pub target_path: String,
    pub source_root: String,
    pub size: u64,
    pub blake3: String,
    pub source_blake3: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SkyrimQuestRuntimeAssetReceipt {
    pub rows: Vec<SkyrimQuestRuntimeAssetCopy>,
}

impl SkyrimQuestRuntimeAssetReceipt {
    pub fn files_copied(&self) -> usize {
        self.rows.len()
    }

    pub fn output_paths(&self) -> Vec<&str> {
        self.rows.iter().map(|row| row.target_path.as_str()).collect()
    }
}

#[derive(Clone, Debug)]
struct Evidence {
    relative_path: String,
    byte_len: u64,
    blake3: String,
    provenance: Map<String, Value>,
}

#[derive(Clone, Debug)]
struct QuestRuntimeAssetPlan {
    semantic_role: String,
    target_path: String,
    source_evidence: Evidence,
    target_evidence: Evidence,
}

fn exact_keys(map: &Map<String, Value>, fields: &[&str]) -> bool {
    map.len() == fields.len() && fields.iter().all(|field| map.contains_key(*field))
}

fn sorted_fields(fields: &[&str]) -> String {
    let mut sorted = fields.to_vec();
    sorted.sort_unstable();
    format!("[{}]", sorted.iter().map(|f| format!("'{f}'")).collect::<Vec<_>>().join(", "))
}

fn is_integer(value: &Value) -> bool {
    value.is_i64() || value.is_u64()
}

fn is_blake3(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|b| b.is_ascii_hexdigit())
}

fn blake3_file(path: &Path) -> Result<String> {
    let mut file = source_vfs::open(path).map_err(|e| SkyrimAssetError::Missing(format!("{}: {e}", path.display())))?;
    let mut hasher = blake3::Hasher::new();
    let mut buffer = vec![0u8; 1 << 20];
    loop {
        let read = file.read(&mut buffer).map_err(|e| SkyrimAssetError::Missing(format!("{}: {e}", path.display())))?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hasher.finalize().to_hex().to_string())
}

fn portable_relative_path(value: &str) -> Result<String> {
    let text = value.trim().replace('\\', "/");
    let parts: Vec<&str> = text.split('/').filter(|part| !part.is_empty() && *part != ".").collect();
    if text.starts_with('/') || parts.is_empty() || parts.iter().any(|part| *part == ".." || part.contains(':')) {
        return value_error(format!("unsafe Skyrim runtime asset path: {}", py_repr(value)));
    }
    Ok(parts.join("/"))
}

fn canonical_path_component(value: &str) -> Option<String> {
    let component: String = value
        .trim()
        .chars()
        .filter_map(|c| {
            if c.is_ascii() && (c.is_ascii_alphanumeric() || c == '_' || c == '-') {
                Some(c.to_ascii_lowercase())
            } else if c.is_whitespace() {
                Some('_')
            } else {
                None
            }
        })
        .collect();
    (!component.is_empty() && component != "." && component != "..").then_some(component)
}

fn suffix_of(path: &str) -> String {
    let name = path.rsplit('/').next().unwrap_or(path);
    match name.rfind('.') {
        Some(index) if index > 0 => name[index..].to_lowercase(),
        _ => String::new(),
    }
}

fn parent_of(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(parent, _)| parent)
}

fn stem_of(path: &str) -> &str {
    let name = path.rsplit('/').next().unwrap_or(path);
    match name.rfind('.') {
        Some(index) if index > 0 => &name[..index],
        _ => name,
    }
}

fn strip_verbatim(path: PathBuf) -> PathBuf {
    let text = path.to_string_lossy();
    match text.strip_prefix(r"\\?\") {
        Some(rest) if !rest.starts_with("UNC\\") => PathBuf::from(rest),
        _ => path,
    }
}

pub(crate) fn resolve(path: &Path) -> PathBuf {
    fs::canonicalize(path).map(strip_verbatim).unwrap_or_else(|_| path.to_path_buf())
}

fn require_directory(path: &Path, label: &str) -> Result<PathBuf> {
    let resolved = resolve(path);
    if !source_vfs::is_dir(&resolved) {
        return Err(SkyrimAssetError::Missing(format!("{label} directory is missing: {}", resolved.display())));
    }
    Ok(resolved)
}

fn checked_path(root: &Path, relative_path: &str) -> Result<PathBuf> {
    let relative = portable_relative_path(relative_path)?;
    let resolved_root = resolve(root);
    let joined = relative.split('/').fold(resolved_root.clone(), |acc, part| acc.join(part));
    let path = if source_vfs::exists(&joined) { resolve(&joined) } else { joined };
    if !path.starts_with(&resolved_root) {
        return value_error(format!("Skyrim runtime asset escapes Data: {}", py_repr(relative_path)));
    }
    Ok(path)
}

fn declared_roots(roots: &[PathBuf], label: &str) -> Result<Vec<PathBuf>> {
    if roots.is_empty() {
        return Err(SkyrimAssetError::Missing(format!("{label} roots are required")));
    }
    let mut resolved = Vec::new();
    let mut seen = HashSet::new();
    for root in roots {
        let checked = require_directory(root, label)?;
        if seen.insert(checked.to_string_lossy().to_lowercase()) {
            resolved.push(checked);
        }
    }
    Ok(resolved)
}

fn normalize_evidence(raw: &Value, label: &str) -> Result<Evidence> {
    let Some(map) = raw.as_object().filter(|map| exact_keys(map, &EVIDENCE_FIELDS)) else {
        return value_error(format!("{label} evidence must have exactly {}", sorted_fields(&EVIDENCE_FIELDS)));
    };
    let path = map["relative_path"].as_str();
    if path.is_none() || map["exists"] != Value::Bool(true) {
        return value_error(format!("{label} evidence must prove an existing file"));
    }
    let byte_len = match &map["byte_len"] {
        value if is_integer(value) && value.as_i64().is_none_or(|n| n > 0) => value.as_u64().unwrap_or(1),
        _ => return value_error(format!("{label} evidence has an invalid byte length")),
    };
    let Some(blake3) = map["blake3"].as_str().filter(|text| is_blake3(text)) else {
        return value_error(format!("{label} evidence has an invalid BLAKE3 digest"));
    };
    let Some(provenance) = map["provenance"].as_object() else {
        return value_error(format!("{label} evidence has no provenance"));
    };
    Ok(Evidence {
        relative_path: portable_relative_path(path.unwrap())?.to_lowercase(),
        byte_len,
        blake3: blake3.to_lowercase(),
        provenance: provenance.clone(),
    })
}

fn validate_evidence_extension(evidence: &Evidence, extension: &str) -> Result<()> {
    if suffix_of(&evidence.relative_path) != format!(".{extension}") {
        return value_error(format!("Skyrim quest runtime evidence path does not end in .{extension}"));
    }
    Ok(())
}

fn validate_source_evidence(evidence: &Evidence, extension: &str) -> Result<()> {
    validate_evidence_extension(evidence, extension)?;
    let provenance = &evidence.provenance;
    let kind = provenance.get("kind").and_then(Value::as_str);
    if kind == Some("source_archive")
        && exact_keys(provenance, &SOURCE_ARCHIVE_PROVENANCE_FIELDS)
        && provenance["archive"].as_str().is_some_and(|archive| !archive.trim().is_empty())
    {
        return Ok(());
    }
    if kind == Some("loose_file") && exact_keys(provenance, &LOOSE_FILE_PROVENANCE_FIELDS) {
        return Ok(());
    }
    value_error("Skyrim quest runtime source evidence has invalid provenance")
}

fn validate_converted_evidence(evidence: &Evidence, extension: &str, source_blake3: &str) -> Result<()> {
    validate_evidence_extension(evidence, extension)?;
    let provenance = &evidence.provenance;
    if !exact_keys(provenance, &CONVERTED_PROVENANCE_FIELDS) || provenance.get("kind").and_then(Value::as_str) != Some("converted") {
        return value_error("Skyrim quest runtime target evidence is not converted");
    }
    if provenance["source_blake3"].as_str() != Some(source_blake3) {
        return value_error("Skyrim quest runtime converted artifact does not match its source BLAKE3");
    }
    if provenance["converter"].as_str().is_none_or(|converter| converter.trim().is_empty()) {
        return value_error("Skyrim quest runtime converted artifact has no converter provenance");
    }
    Ok(())
}

fn normalize_sequence(raw: &Value, index: usize) -> Result<QuestRuntimeAssetPlan> {
    let Some(map) = raw.as_object().filter(|map| exact_keys(map, &SEQUENCE_FIELDS)) else {
        return value_error(format!("Skyrim quest runtime intent {index} has an invalid sequence intent"));
    };
    let kind = match map["kind"].as_str() {
        Some(kind @ ("scene" | "start_game_enabled_quest")) => kind,
        _ => return value_error(format!("Skyrim quest runtime intent {index} has an unsupported sequence kind")),
    };
    let source = normalize_evidence(&map["source_seq"], &format!("Skyrim quest runtime intent {index} source SEQ"))?;
    let target = normalize_evidence(&map["target_seq"], &format!("Skyrim quest runtime intent {index} target SEQ"))?;
    validate_source_evidence(&source, "seq")?;
    validate_converted_evidence(&target, "seq", &source.blake3)?;
    Ok(QuestRuntimeAssetPlan {
        semantic_role: format!("sequence_{kind}"),
        target_path: target.relative_path.clone(),
        source_evidence: source,
        target_evidence: target,
    })
}

fn normalize_target_audio(raw: &Value, index: usize) -> Result<(String, Evidence)> {
    let Some(map) = raw.as_object().filter(|map| exact_keys(map, &AUDIO_FIELDS)) else {
        return value_error(format!("Skyrim quest runtime intent {index} has no target audio evidence"));
    };
    let format = match map["format"].as_str().map(str::to_lowercase) {
        Some(format) if format == "xwm" || format == "wav" => format,
        _ => return value_error(format!("Skyrim quest runtime intent {index} has an unsupported audio format")),
    };
    let evidence = normalize_evidence(&map["evidence"], &format!("Skyrim quest runtime intent {index} target audio"))?;
    Ok((format, evidence))
}

fn normalize_intent(index: usize, raw: &Value, output_namespace: &str) -> Result<Vec<QuestRuntimeAssetPlan>> {
    let Some(intent) = raw.as_object().filter(|map| exact_keys(map, &INTENT_FIELDS)) else {
        return value_error(format!("Skyrim quest runtime intent {index} must have exactly {}", sorted_fields(&INTENT_FIELDS)));
    };
    if intent["admission"].as_str() != Some("ready") {
        return value_error(format!("Skyrim quest runtime intent {index} is not admitted for asset copy"));
    }
    if intent["transcript"].as_str().is_none_or(|text| text.trim().is_empty()) {
        return value_error(format!("Skyrim quest runtime intent {index} has no voiced transcript"));
    }
    if !is_integer(&intent["response_number"]) || !intent["response_number"].as_i64().is_some_and(|n| (0..=255).contains(&n)) {
        return value_error(format!("Skyrim quest runtime intent {index} has an invalid response number"));
    }

    let Some(voice_type) = intent["voice_type"].as_object().filter(|map| exact_keys(map, &VOICE_TYPE_FIELDS)) else {
        return value_error(format!("Skyrim quest runtime intent {index} has no complete voice type"));
    };
    let identity = voice_type["target_identity"]
        .as_str()
        .and_then(canonical_path_component)
        .ok_or_else(|| SkyrimAssetError::Value(format!("Skyrim quest runtime intent {index} has an invalid voice identity")))?;

    let Some(voice_path) = intent["target_voice_path"].as_str() else {
        return value_error(format!("Skyrim quest runtime intent {index} has no target voice path"));
    };
    let voice_path = portable_relative_path(voice_path)?.to_lowercase();
    if voice_path != format!("sound/voice/{output_namespace}/{identity}") {
        return value_error(format!("Skyrim quest runtime intent {index} has a noncanonical target voice path"));
    }

    let source_fuz = normalize_evidence(&intent["source_fuz"], &format!("Skyrim quest runtime intent {index} source FUZ"))?;
    let source_lip = normalize_evidence(&intent["source_lip"], &format!("Skyrim quest runtime intent {index} source LIP"))?;
    validate_source_evidence(&source_fuz, "fuz")?;
    validate_source_evidence(&source_lip, "lip")?;
    let (audio_format, target_audio) = normalize_target_audio(&intent["target_audio"], index)?;
    let target_lip = normalize_evidence(&intent["target_lip"], &format!("Skyrim quest runtime intent {index} target LIP"))?;
    validate_converted_evidence(&target_audio, &audio_format, &source_fuz.blake3)?;
    validate_converted_evidence(&target_lip, "lip", &source_lip.blake3)?;

    if parent_of(&target_audio.relative_path) != voice_path
        || parent_of(&target_lip.relative_path) != voice_path
        || stem_of(&target_audio.relative_path) != stem_of(&target_lip.relative_path)
    {
        return value_error(format!("Skyrim quest runtime intent {index} voice assets are outside one target voice identity"));
    }

    let mut plans = vec![
        QuestRuntimeAssetPlan {
            semantic_role: "dialogue_audio".into(),
            target_path: target_audio.relative_path.clone(),
            source_evidence: source_fuz,
            target_evidence: target_audio,
        },
        QuestRuntimeAssetPlan {
            semantic_role: "dialogue_lip".into(),
            target_path: target_lip.relative_path.clone(),
            source_evidence: source_lip,
            target_evidence: target_lip,
        },
    ];
    if !intent["sequence"].is_null() {
        plans.push(normalize_sequence(&intent["sequence"], index)?);
    }
    Ok(plans)
}

fn normalize_manifest(manifest: &Value) -> Result<(String, Vec<QuestRuntimeAssetPlan>)> {
    let Some(map) = manifest.as_object().filter(|map| exact_keys(map, &MANIFEST_FIELDS)) else {
        return value_error(format!("Skyrim quest runtime asset manifest must have exactly {}", sorted_fields(&MANIFEST_FIELDS)));
    };
    let Some(output_plugin) = map["output_plugin"].as_str() else {
        return value_error("Skyrim quest runtime asset manifest has no output plugin");
    };
    let stem = output_plugin.rsplit_once('.').map_or(output_plugin, |(stem, _)| stem);
    let Some(output_namespace) = canonical_path_component(stem) else {
        return value_error("Skyrim quest runtime asset manifest has an invalid output plugin");
    };
    let Some(intents) = map["intents"].as_array().filter(|items| !items.is_empty()) else {
        return value_error("Skyrim quest runtime asset manifest must have admitted intents");
    };

    let mut plans = Vec::new();
    for (index, intent) in intents.iter().enumerate() {
        plans.extend(normalize_intent(index, intent, &output_namespace)?);
    }
    let mut target_paths = HashSet::new();
    for plan in &plans {
        if !target_paths.insert(plan.target_path.to_lowercase()) {
            return value_error(format!("Skyrim quest runtime target asset collision: {}", py_repr(&plan.target_path)));
        }
    }
    plans.sort_by_key(|plan| (plan.target_path.to_lowercase(), plan.semantic_role.clone()));
    Ok((output_namespace, plans))
}

fn find_evidence_asset(evidence: &Evidence, roots: &[PathBuf], kind: &str) -> Result<(PathBuf, PathBuf)> {
    for root in roots {
        let candidate = checked_path(root, &evidence.relative_path)?;
        if source_vfs::is_file(&candidate) {
            let size = source_vfs::len(&candidate).unwrap_or_default();
            if size != evidence.byte_len {
                return value_error(format!("Skyrim quest runtime {kind} asset size differs: {}", py_repr(&evidence.relative_path)));
            }
            if blake3_file(&candidate)? != evidence.blake3 {
                return value_error(format!("Skyrim quest runtime {kind} asset digest differs: {}", py_repr(&evidence.relative_path)));
            }
            return Ok((candidate, root.clone()));
        }
    }
    let searched = roots.iter().map(|root| root.display().to_string()).collect::<Vec<_>>().join(", ");
    Err(SkyrimAssetError::Missing(format!("Skyrim quest runtime {kind} asset is missing: {} (searched {searched})", evidence.relative_path)))
}

fn read_container(path: &Path, label: &str) -> Result<Vec<u8>> {
    source_vfs::read(path).map_err(|_| SkyrimAssetError::Missing(format!("required Skyrim {label} is missing: {}", path.display())))
}

fn riff_size_matches(data: &[u8]) -> bool {
    u32::from_le_bytes(data[4..8].try_into().unwrap()) as usize + 8 == data.len()
}

fn validate_quest_runtime_container(path: &Path) -> Result<()> {
    let suffix = suffix_of(&path.to_string_lossy().replace('\\', "/"));
    match suffix.as_str() {
        ".fuz" => {
            let mut header = [0u8; 4];
            let read = source_vfs::open(path)
                .and_then(|mut file| file.read(&mut header))
                .map_err(|_| SkyrimAssetError::Missing(format!("required Skyrim FUZ is missing: {}", path.display())))?;
            let size = source_vfs::len(path).unwrap_or_default();
            if size <= 12 || read < 4 || &header != b"FUZE" {
                return value_error(format!("Skyrim runtime voice asset is not a nonempty FUZ: {}", path.display()));
            }
        }
        ".xwm" => {
            let data = read_container(path, "XWM")?;
            if data.len() < 12 || &data[..4] != b"RIFF" || &data[8..12] != b"XWMA" {
                return value_error(format!("Skyrim runtime XWM is not RIFF/XWMA: {}", path.display()));
            }
            if !riff_size_matches(&data) {
                return value_error(format!("Skyrim runtime XWM has an invalid RIFF size: {}", path.display()));
            }
        }
        ".wav" => {
            let data = read_container(path, "WAV")?;
            if data.len() < 12 || &data[..4] != b"RIFF" || &data[8..12] != b"WAVE" {
                return value_error(format!("Skyrim quest runtime WAV is not RIFF/WAVE: {}", path.display()));
            }
            if !riff_size_matches(&data) {
                return value_error(format!("Skyrim quest runtime WAV has an invalid RIFF size: {}", path.display()));
            }
        }
        ".lip" | ".seq" => {
            if source_vfs::len(path).unwrap_or_default() == 0 {
                return value_error(format!("Skyrim quest runtime artifact is empty: {}", path.display()));
            }
        }
        _ => return value_error(format!("unsupported Skyrim quest runtime asset container: {}", path.display())),
    }
    Ok(())
}

fn reject_undeclared_assets(output_root: &Path, plans: &[QuestRuntimeAssetPlan]) -> Result<()> {
    let mut expected_by_parent: HashMap<String, BTreeSet<String>> = HashMap::new();
    let mut parent_paths: HashMap<String, String> = HashMap::new();
    for plan in plans {
        let parent = parent_of(&plan.target_path);
        let name = plan.target_path.rsplit('/').next().unwrap_or_default();
        expected_by_parent.entry(parent.to_lowercase()).or_default().insert(name.to_lowercase());
        parent_paths.insert(parent.to_lowercase(), parent.to_string());
    }
    for (parent_key, expected) in &expected_by_parent {
        let terminal = checked_path(output_root, &parent_paths[parent_key])?;
        if !source_vfs::exists(&terminal) {
            continue;
        }
        if !source_vfs::is_dir(&terminal) {
            return value_error(format!("Skyrim quest runtime asset terminal is not a directory: {}", terminal.display()));
        }
        let actual: BTreeSet<String> = fs::read_dir(&terminal)
            .map(|entries| entries.filter_map(|e| e.ok()).map(|e| e.file_name().to_string_lossy().to_lowercase()).collect())
            .unwrap_or_default();
        let unexpected: Vec<_> = actual.difference(expected).cloned().collect();
        if !unexpected.is_empty() {
            return value_error(format!("Skyrim quest runtime asset terminal contains undeclared entries: {}", unexpected.join(", ")));
        }
    }
    Ok(())
}

/// Copies only evidence-backed FO4 quest-runtime artifacts. `manifest` is the canonical mapping form of the Rust
/// voice intent receipt: an output plugin plus admitted voice intents. FUZ and source LIP evidence are checked under
/// `source_asset_roots`; XWM/WAV, target LIP and SEQ evidence must already exist under `converted_asset_roots` with
/// converted provenance. Never transcodes audio or creates lip data.
pub fn copy_skyrim_quest_runtime_assets(
    manifest: &Value,
    source_asset_roots: &[PathBuf],
    converted_asset_roots: &[PathBuf],
    output_data_dir: &Path,
) -> Result<SkyrimQuestRuntimeAssetReceipt> {
    let (_, plans) = normalize_manifest(manifest)?;
    let source_roots = declared_roots(source_asset_roots, "Skyrim quest source asset")?;
    let converted_roots = declared_roots(converted_asset_roots, "Skyrim converted quest asset")?;
    let output_root = resolve(output_data_dir);

    let mut resolved = Vec::new();
    for plan in &plans {
        let (source, _) = find_evidence_asset(&plan.source_evidence, &source_roots, "source")?;
        let (converted, converted_root) = find_evidence_asset(&plan.target_evidence, &converted_roots, "converted")?;
        validate_quest_runtime_container(&source)?;
        validate_quest_runtime_container(&converted)?;
        let target = checked_path(&output_root, &plan.target_path)?;
        resolved.push((plan, converted, converted_root, target));
    }

    reject_undeclared_assets(&output_root, &plans)?;
    let mut copied = Vec::new();
    for (plan, converted, converted_root, target) in resolved {
        let io_error = |e: std::io::Error| SkyrimAssetError::Missing(format!("{}: {e}", target.display()));
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).map_err(io_error)?;
        }
        if converted != target {
            source_vfs::copy(&converted, &target).map_err(io_error)?;
            if let Ok(modified) = fs::metadata(&converted).and_then(|m| m.modified()) {
                let _ = fs::File::options().write(true).open(&target).and_then(|file| file.set_modified(modified));
            }
        }
        copied.push(SkyrimQuestRuntimeAssetCopy {
            semantic_role: plan.semantic_role.clone(),
            source_path: plan.target_evidence.relative_path.clone(),
            target_path: plan.target_path.clone(),
            source_root: converted_root.display().to_string(),
            size: fs::metadata(&target).map(|m| m.len()).unwrap_or_default(),
            blake3: blake3_file(&target)?,
            source_blake3: plan.target_evidence.provenance["source_blake3"].as_str().unwrap_or_default().to_string(),
        });
    }
    copied.sort_by_key(|row| (row.target_path.to_lowercase(), row.semantic_role.clone()));

    let receipt = SkyrimQuestRuntimeAssetReceipt { rows: copied };
    validate_skyrim_quest_runtime_assets(&output_root, manifest, Some(&receipt))?;
    Ok(receipt)
}

/// Validates the output half of a quest-runtime voice intent manifest; returns the output paths.
pub fn validate_skyrim_quest_runtime_assets(
    output_data_dir: &Path,
    manifest: &Value,
    receipt: Option<&SkyrimQuestRuntimeAssetReceipt>,
) -> Result<Vec<String>> {
    let output_root = require_directory(output_data_dir, "Skyrim quest runtime output Data")?;
    let (_, plans) = normalize_manifest(manifest)?;
    reject_undeclared_assets(&output_root, &plans)?;

    let expected: BTreeSet<(String, String, String)> = plans
        .iter()
        .map(|plan| (plan.semantic_role.clone(), plan.target_path.clone(), plan.target_evidence.relative_path.clone()))
        .collect();
    let mut output_paths = Vec::new();
    for plan in &plans {
        let target = checked_path(&output_root, &plan.target_path)?;
        validate_quest_runtime_container(&target)?;
        if blake3_file(&target)? != plan.target_evidence.blake3 {
            return value_error(format!("Skyrim quest runtime digest differs for {}", py_repr(&plan.target_path)));
        }
        output_paths.push(plan.target_path.clone());
    }

    if let Some(receipt) = receipt {
        let mut actual = BTreeSet::new();
        for row in &receipt.rows {
            let identity = (row.semantic_role.clone(), row.target_path.clone(), row.source_path.clone());
            if actual.contains(&identity) {
                return value_error(format!("duplicate Skyrim quest runtime receipt row: {}", py_triple(&identity)));
            }
            actual.insert(identity);
            let target = checked_path(&output_root, &row.target_path)?;
            let size = fs::metadata(&target).map(|m| m.len()).unwrap_or_default();
            if row.size != size || row.blake3 != blake3_file(&target)? {
                return value_error(format!("Skyrim quest runtime receipt differs for {}", py_repr(&row.target_path)));
            }
        }
        if actual != expected {
            let missing: Vec<_> = expected.difference(&actual).collect();
            let extra: Vec<_> = actual.difference(&expected).collect();
            return value_error(format!(
                "Skyrim quest runtime receipt does not close the asset manifest: missing={}, extra={}",
                py_triples(&missing),
                py_triples(&extra)
            ));
        }
    }

    output_paths.sort_by_key(|path| path.to_lowercase());
    Ok(output_paths)
}

fn py_triple(triple: &(String, String, String)) -> String {
    format!("({}, {}, {})", py_repr(&triple.0), py_repr(&triple.1), py_repr(&triple.2))
}

fn py_triples(triples: &[&(String, String, String)]) -> String {
    format!("[{}]", triples.iter().map(|t| py_triple(t)).collect::<Vec<_>>().join(", "))
}

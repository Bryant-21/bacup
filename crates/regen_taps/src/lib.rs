//! A tap is a raw snapshot of the target plugin at a stage boundary, written as an uncompressed plugin file (`write`)
//! so every plugin tool can open it. `read` maps one back as raw records with their group paths, `diff` compares two by
//! signature and FormKey, and `bridge` is the interface a new stage implementation registers to be compared against the
//! old one (`regen_ab`). Taps are off unless `MK_REGEN_TAP_DIR` is set (or [`init`] is called); off, a hook site costs
//! one `OnceLock` read.

pub mod assets;
pub mod bridge;
pub mod diff;
pub mod read;
pub mod write;

use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

use serde_json::json;

pub const ENV_DIR: &str = "MK_REGEN_TAP_DIR";
/// Comma-separated stage patterns (`*` matches any run of characters). Default: `record:*`.
pub const ENV_STAGES: &str = "MK_REGEN_TAP_STAGES";
/// Comma-separated record signatures to keep; groups are always written. Default: every record.
pub const ENV_SIGS: &str = "MK_REGEN_TAP_SIGS";
/// Exit the process (code 0) after the `after` tap of this exact stage is written.
pub const ENV_STOP_AFTER: &str = "MK_REGEN_TAP_STOP_AFTER";
/// `1`: also hash every file under the run's mod path into `<tap>/assets.tsv`.
pub const ENV_ASSETS: &str = "MK_REGEN_TAP_ASSETS";

pub const MANIFEST: &str = "manifest.jsonl";
const DEFAULT_STAGES: &str = "record:*";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum When {
    Before,
    After,
}

impl When {
    pub fn as_str(self) -> &'static str {
        match self {
            When::Before => "before",
            When::After => "after",
        }
    }
}

/// The run's plugin handles and context at a boundary. Paths of the source and masters are read from
/// their handles, so the A/B harness can reopen them.
pub struct TapHandles<'a> {
    pub target: u64,
    pub source: Option<u64>,
    pub masters: &'a [u64],
    pub mod_path: Option<&'a Path>,
    pub source_game: &'a str,
    pub target_game: &'a str,
}

#[derive(Clone, Debug)]
pub struct TapConfig {
    pub dir: PathBuf,
    pub stages: Vec<String>,
    pub sigs: Option<Vec<[u8; 4]>>,
    pub stop_after: Option<String>,
    pub hash_assets: bool,
}

impl TapConfig {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into(), stages: split_list(DEFAULT_STAGES), sigs: None, stop_after: None, hash_assets: false }
    }

    /// `MK_REGEN_TAP_DIR` set: taps on, with the other `MK_REGEN_TAP_*` variables applied.
    pub fn from_env() -> Option<Self> {
        let dir = std::env::var(ENV_DIR).ok().filter(|d| !d.trim().is_empty())?;
        Some(Self::new(dir.trim()).with_env_overrides())
    }

    pub fn with_env_overrides(mut self) -> Self {
        let var = |name: &str| std::env::var(name).ok().filter(|v| !v.trim().is_empty());
        if let Some(stages) = var(ENV_STAGES) {
            self.stages = split_list(&stages);
        }
        if let Some(sigs) = var(ENV_SIGS) {
            self.sigs = Some(split_list(&sigs).iter().filter_map(|s| sig_from_str(s)).collect());
        }
        self.stop_after = var(ENV_STOP_AFTER).or(self.stop_after);
        self.hash_assets |= var(ENV_ASSETS).is_some_and(|v| v != "0");
        self
    }
}

fn split_list(text: &str) -> Vec<String> {
    text.split(',').map(str::trim).filter(|s| !s.is_empty()).map(str::to_string).collect()
}

pub fn sig_from_str(text: &str) -> Option<[u8; 4]> {
    text.as_bytes().try_into().ok()
}

/// The hook a stage boundary calls: `kind:name` is the stage, `after_of` the name (same kind) of the stage
/// whose `after` boundary this `before` boundary equals. Off, this is one `OnceLock` read.
pub fn tap(kind: &str, name: &str, when: When, after_of: Option<&str>, handles: &TapHandles<'_>) {
    tap_with(kind, name, when, after_of, handles, None);
}

/// Run state a stage reads but the plugin does not hold (the FormKey mapper, ...): written into the tap
/// directory beside the plugin, after it, by the code that owns that state.
pub type Sidecar<'a> = &'a dyn Fn(&Path) -> std::io::Result<()>;

/// [`tap`] plus a sidecar writer, called for every tap directory written (not for aliases).
pub fn tap_with(kind: &str, name: &str, when: When, after_of: Option<&str>, handles: &TapHandles<'_>, sidecar: Option<Sidecar<'_>>) {
    let Some(taps) = active() else { return };
    let stage = format!("{kind}:{name}");
    let prev = after_of.map(|p| format!("{kind}:{p}"));
    taps.boundary_with(&stage, when, handles, prev.as_deref(), sidecar);
}

static TAPS: OnceLock<Option<Taps>> = OnceLock::new();

/// Turns taps on for this process. Returns false when taps were already resolved (by an earlier
/// [`init`] or [`active`] call); the first configuration wins.
pub fn init(config: TapConfig) -> bool {
    TAPS.set(Some(Taps::new(config))).is_ok()
}

/// The process's taps, or `None` when they are off. Resolved from the environment on first use.
pub fn active() -> Option<&'static Taps> {
    TAPS.get_or_init(|| TapConfig::from_env().map(Taps::new)).as_ref()
}

pub struct Taps {
    config: TapConfig,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    seq: u32,
    /// The last `after` tap written: (stage, directory). A `before` tap of a stage that declares itself
    /// contiguous with that stage is recorded as an alias instead of a second copy.
    last_after: Option<(String, String)>,
}

impl Taps {
    pub fn new(config: TapConfig) -> Self {
        Self { config, state: Mutex::new(State::default()) }
    }

    pub fn config(&self) -> &TapConfig {
        &self.config
    }

    pub fn wants(&self, stage: &str) -> bool {
        self.config.stages.iter().any(|pattern| glob_match(pattern, stage))
    }

    /// A stage boundary. `contiguous_with` names the stage whose `after` boundary is byte-identical to this
    /// `before` boundary (nothing runs between them); pass `None` when that is not certain.
    /// Never fails the run: errors are reported on stderr.
    pub fn boundary(&self, stage: &str, when: When, handles: &TapHandles<'_>, contiguous_with: Option<&str>) {
        self.boundary_with(stage, when, handles, contiguous_with, None);
    }

    pub fn boundary_with(
        &self,
        stage: &str,
        when: When,
        handles: &TapHandles<'_>,
        contiguous_with: Option<&str>,
        sidecar: Option<Sidecar<'_>>,
    ) {
        if !self.wants(stage) {
            return;
        }
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.seq += 1;
        let seq = state.seq;
        let mut row = json!({"seq": seq, "stage": stage, "when": when.as_str()});
        let alias = match (&state.last_after, contiguous_with, when) {
            (Some((last, dir)), Some(prev), When::Before) if last == prev => Some(dir.clone()),
            _ => None,
        };
        if let Some(dir) = alias {
            row["same_as"] = json!(dir);
        } else {
            match self.write_tap(seq, stage, when, handles, sidecar) {
                Ok(fields) => {
                    for (key, value) in fields {
                        row[key] = value;
                    }
                    if when == When::After {
                        state.last_after = Some((stage.to_string(), row["dir"].as_str().unwrap_or_default().to_string()));
                    }
                }
                Err(error) => {
                    eprintln!("[regen_taps] {stage} {}: {error}", when.as_str());
                    row["error"] = json!(error.to_string());
                }
            }
        }
        if let Err(error) = append_manifest(&self.config.dir, &row) {
            eprintln!("[regen_taps] manifest: {error}");
        }
        if when == When::After && self.config.stop_after.as_deref() == Some(stage) {
            eprintln!("[regen_taps] stopping after {stage} ({ENV_STOP_AFTER})");
            let _ = std::io::stdout().flush();
            std::process::exit(0);
        }
    }

    fn write_tap(
        &self,
        seq: u32,
        stage: &str,
        when: When,
        handles: &TapHandles<'_>,
        sidecar: Option<Sidecar<'_>>,
    ) -> std::io::Result<Vec<(&'static str, serde_json::Value)>> {
        let started = Instant::now();
        let dir_name = format!("{seq:04}-{}-{}", when.as_str(), sanitize(stage));
        let dir = self.config.dir.join(&dir_name);
        fs::create_dir_all(&dir)?;
        let stats = write::write_handle_snapshot(handles.target, &dir, self.config.sigs.as_deref())?;
        let mut fields = vec![
            ("dir", json!(dir_name)),
            ("file", json!(stats.plugin_name)),
            ("records", json!(stats.records)),
            ("bytes", json!(stats.bytes)),
            ("sigs", json!(stats.sig_counts)),
            ("masters", json!(stats.masters)),
            ("source_game", json!(handles.source_game)),
            ("target_game", json!(handles.target_game)),
            ("source_path", json!(handles.source.and_then(write::handle_file_path))),
            ("master_paths", json!(handles.masters.iter().filter_map(|h| write::handle_file_path(*h)).collect::<Vec<_>>())),
            ("mod_path", json!(handles.mod_path.map(|p| p.to_string_lossy().into_owned()))),
            ("sig_filter", json!(self.config.sigs.as_ref().map(|s| s.iter().map(|g| String::from_utf8_lossy(g).into_owned()).collect::<Vec<_>>()))),
        ];
        // Lstring IDs only resolve against the plugin's string tables; without them a replay re-allocates IDs.
        let strings = esp_authoring_core::plugin_runtime::plugin_handle_save_localized_strings_native(
            handles.target,
            Some(&dir.join(&stats.plugin_name).to_string_lossy()),
        )
        .map_err(|e| std::io::Error::other(format!("strings: {e}")))?;
        fields.push(("strings", json!(strings.len())));
        if let Some(write) = sidecar {
            write(&dir)?;
        }
        if self.config.hash_assets
            && let Some(mod_path) = handles.mod_path.filter(|p| source_vfs::is_dir(&p))
        {
            let count = write_asset_hashes(mod_path, &self.config.dir, &dir.join("assets.tsv"))?;
            fields.push(("asset_files", json!(count)));
        }
        fields.push(("elapsed_ms", json!(started.elapsed().as_millis() as u64)));
        Ok(fields)
    }
}

fn append_manifest(dir: &Path, row: &serde_json::Value) -> std::io::Result<()> {
    fs::create_dir_all(dir)?;
    let mut file = fs::OpenOptions::new().create(true).append(true).open(dir.join(MANIFEST))?;
    writeln!(file, "{row}")
}

fn sanitize(stage: &str) -> String {
    stage.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '_' | '@' | '.') { c } else { '_' }).collect()
}

/// `*` matches any run of characters; everything else literally, case-sensitively.
pub fn glob_match(pattern: &str, text: &str) -> bool {
    let parts: Vec<&str> = pattern.split('*').collect();
    if parts.len() == 1 {
        return pattern == text;
    }
    let (first, last) = (parts[0], parts[parts.len() - 1]);
    if !text.starts_with(first) || !text[first.len()..].ends_with(last) || text.len() < first.len() + last.len() {
        return false;
    }
    let mut rest = &text[first.len()..text.len() - last.len()];
    for part in &parts[1..parts.len() - 1] {
        match rest.find(part) {
            Some(at) => rest = &rest[at + part.len()..],
            None => return false,
        }
    }
    true
}

/// `relative path \t size \t blake3` for every file under `root` except the tap directory, sorted by path.
fn write_asset_hashes(root: &Path, tap_dir: &Path, out: &Path) -> std::io::Result<usize> {
    let skip = fs::canonicalize(tap_dir).ok();
    let mut files = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        if skip.is_some() && fs::canonicalize(&dir).ok() == skip {
            continue;
        }
        for entry in fs::read_dir(&dir)? {
            let entry = entry?;
            let path = entry.path();
            if entry.file_type()?.is_dir() {
                stack.push(path);
            } else {
                files.push(path);
            }
        }
    }
    let mut rows: Vec<String> = files
        .iter()
        .filter_map(|path| {
            let bytes = source_vfs::read(path).ok()?;
            let rel = path.strip_prefix(root).ok()?.to_string_lossy().replace('\\', "/");
            Some(format!("{rel}\t{}\t{}", bytes.len(), blake3::hash(&bytes).to_hex()))
        })
        .collect();
    rows.sort();
    fs::write(out, rows.join("\n") + "\n")?;
    Ok(rows.len())
}

#[derive(Clone, Debug)]
pub struct ManifestRow {
    pub seq: u32,
    pub stage: String,
    pub when: When,
    /// The tap directory (resolved through `same_as`), relative to the tap root.
    pub dir: Option<String>,
    pub raw: serde_json::Value,
}

impl ManifestRow {
    pub fn plugin_path(&self, root: &Path, rows: &[ManifestRow]) -> Option<PathBuf> {
        let dir = self.dir.as_ref()?;
        let file = self.raw["file"].as_str().map(str::to_string).or_else(|| {
            rows.iter().find(|r| r.raw["dir"].as_str() == Some(dir)).and_then(|r| r.raw["file"].as_str().map(str::to_string))
        })?;
        Some(root.join(dir).join(file))
    }
}

pub fn read_manifest(root: &Path) -> std::io::Result<Vec<ManifestRow>> {
    let text = source_vfs::read_to_string(root.join(MANIFEST))?;
    let mut rows = Vec::new();
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        let raw: serde_json::Value = serde_json::from_str(line)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, format!("manifest: {e}")))?;
        let when = if raw["when"] == "before" { When::Before } else { When::After };
        let dir = raw["dir"].as_str().or(raw["same_as"].as_str()).map(str::to_string);
        rows.push(ManifestRow {
            seq: raw["seq"].as_u64().unwrap_or(0) as u32,
            stage: raw["stage"].as_str().unwrap_or_default().to_string(),
            when,
            dir,
            raw,
        });
    }
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glob_matches_stage_names() {
        assert!(glob_match("record:*", "record:Translate Records"));
        assert!(glob_match("fixup:*leveled*", "fixup:clean_leveled_item_entries"));
        assert!(glob_match("phase:fixups_v2", "phase:fixups_v2"));
        assert!(!glob_match("phase:fixups_v2", "phase:fixups_v2x"));
        assert!(!glob_match("fixup:*", "phase:translate_v2"));
        assert!(glob_match("*", ""));
        assert!(!glob_match("a*a", "a"));
    }
}

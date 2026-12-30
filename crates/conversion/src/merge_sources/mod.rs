use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;

#[cfg(test)]
use esp_authoring_core::plugin_runtime::ensure_core_section;
use esp_authoring_core::plugin_runtime::{
    LocalizedStringsState, ParsedItem, ParsedPlugin,
    plugin_handle_close_native, plugin_handle_load_no_py, plugin_handle_new_native,
    plugin_handle_save_no_py, plugin_handle_store_ref,
};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::legacy_pack_preflight::{LegacyPackExpectedCounts, LegacyPackOriginRow};

mod flatten;
pub mod merged_ids;
mod repoint;
mod sanitize;
pub mod winning;

pub use crate::fnv_legacy_scripting::component::LegacyRuntimeOriginRow;

#[derive(Debug, Clone, Deserialize)]
pub struct MergeOptions {
    pub primary_paths: Vec<PathBuf>,
    pub output_path: PathBuf,
    pub report_path: Option<PathBuf>,
    pub game: String,
    #[serde(default)]
    pub source_strings_dir: Option<PathBuf>,
    #[serde(default)]
    pub conversion_workers: Option<usize>,
    /// Primary plugin file name (case-insensitive) → output local-id base for that DLC's own records;
    /// empty keeps the plain allocator.
    #[serde(default)]
    pub dlc_id_slots: Vec<(String, u32)>,
    /// Where to write `source_id_map.json` (source plugin + local id → merged local id).
    #[serde(default)]
    pub source_id_map_path: Option<PathBuf>,
    /// Written into `source_id_map.json` as `pair_rules`: the rules stamp a dependent pair checks (FNV → FO3).
    #[serde(default)]
    pub pair_rules: Option<String>,
    /// Source records another converted master provides (FO3 records FNV.esm has): (source plugin, source local id).
    /// Each is removed from the merged tree and reported in `MergeReport::dropped_source_records`.
    #[serde(default)]
    pub dropped_source_records: Vec<(String, u32)>,
    /// (variant plugin, variant local id, original plugin, original local id): the variant's data goes on the original, which keeps its identity.
    #[serde(default)]
    pub variant_swaps: Vec<(String, u32, String, u32)>,
}

/// A source record the merge removed because another converted master provides it.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct DroppedSourceRecord {
    pub source_plugin: String,
    pub source_local: u32,
    pub merged_local: u32,
}

#[derive(Debug, Clone, Default, Serialize, PartialEq, Eq)]
pub struct LegacyPackMergeAccounting {
    pub raw_source: LegacyPackExpectedCounts,
    pub override_winners: LegacyPackExpectedCounts,
    pub override_losers: LegacyPackExpectedCounts,
    pub sanitization_drops: LegacyPackExpectedCounts,
    pub final_survivors: LegacyPackExpectedCounts,
    pub form_key_remaps: LegacyPackExpectedCounts,
}

impl LegacyPackMergeAccounting {
    fn is_conserved(&self) -> bool {
        let conserved = |count: fn(&LegacyPackExpectedCounts) -> usize| {
            count(&self.raw_source)
                == count(&self.override_losers) + count(&self.sanitization_drops) + count(&self.final_survivors)
        };
        conserved(|counts| counts.fnv) && conserved(|counts| counts.fo3)
    }
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct MergeReport {
    pub primary_records: u64,
    pub sanitized_occurrences: u64,
    pub sanitized_by_context: BTreeMap<String, u64>,
    pub sanitizer_actions: BTreeMap<String, u64>,
    pub pack_origins: Vec<LegacyPackOriginRow>,
    pub runtime_origins: Vec<LegacyRuntimeOriginRow>,
    pub pack_accounting: LegacyPackMergeAccounting,
    /// `MergeOptions::dropped_source_records`, in option order, with the merged local each one had.
    pub dropped_source_records: Vec<DroppedSourceRecord>,
    /// Wall seconds of each merge step in order, for the regen timing report; not in `merge_report.json`.
    #[serde(skip)]
    pub step_seconds: Vec<(&'static str, f64)>,
}

/// Wall time per step: each `lap` closes the step that started at the previous one.
struct Laps(std::time::Instant, Vec<(&'static str, f64)>);

impl Laps {
    fn lap(&mut self, step: &'static str) {
        let now = std::time::Instant::now();
        self.1.push((step, (now - self.0).as_secs_f64()));
        self.0 = now;
    }
}

#[derive(Debug, Error)]
pub enum MergeError {
    #[error("I/O error: {0}")]
    Io(String),
    #[error("plugin load error: {0}")]
    Load(String),
    #[error("unknown or out-of-order master: {0}")]
    UnknownMaster(String),
    #[error("record count mismatch: expected {expected}, got {actual}")]
    CountMismatch { expected: u64, actual: u64 },
    #[error("PACK provenance mismatch: expected {expected}, got {actual}")]
    PackProvenanceMismatch { expected: usize, actual: usize },
    #[error("quest-runtime provenance mismatch: expected {expected}, got {actual}")]
    RuntimeProvenanceMismatch { expected: usize, actual: usize },
    #[error("PACK accounting does not conserve raw source records")]
    PackAccountingMismatch,
    #[error("dropped source record {0} is not in the merged lineage")]
    UnknownDroppedRecord(String),
    #[error("merged FormIDs: {0}")]
    MergedIds(String),
}

#[cfg(test)]
pub(crate) fn load_no_py(path: &str, game: Option<&str>) -> Result<u64, MergeError> {
    load_no_py_with_strings(path, game, None)
}

fn load_no_py_with_strings(
    path: &str,
    game: Option<&str>,
    strings_dir: Option<&std::path::Path>,
) -> Result<u64, MergeError> {
    plugin_handle_load_no_py(
        path,
        game,
        strings_dir.map(|path| path.to_string_lossy()).as_deref(),
        None,
        true,
    )
    .map_err(MergeError::Load)
}

#[cfg(test)]
pub(crate) fn collect_used_ids(handle_id: u64) -> Result<HashSet<u32>, MergeError> {
    let mut store = plugin_handle_store_ref()
        .lock()
        .map_err(|e| MergeError::Load(e.to_string()))?;
    let slot = store
        .get_mut(&handle_id)
        .ok_or_else(|| MergeError::Load(format!("unknown plugin handle: {handle_id}")))?;
    let core = ensure_core_section(slot);
    Ok(core
        .by_form_key
        .values()
        .map(|entry| entry.raw_form_id)
        .collect())
}

fn add_pack_count(counts: &mut LegacyPackExpectedCounts, source_game: &str, amount: usize) {
    match source_game.trim().to_ascii_lowercase().as_str() {
        "fnv" => counts.fnv += amount,
        "fo3" => counts.fo3 += amount,
        _ => {}
    }
}

fn validate_master_chain(handles: &[u64]) -> Result<(), MergeError> {
    let store = plugin_handle_store_ref()
        .lock()
        .map_err(|e| MergeError::Load(e.to_string()))?;
    let mut earlier = HashSet::new();
    for handle in handles {
        let slot = store
            .get(handle)
            .ok_or_else(|| MergeError::Load(format!("unknown plugin handle: {handle}")))?;
        for master in &slot.parsed.header.masters {
            if !earlier.contains(&master.to_lowercase()) {
                return Err(MergeError::UnknownMaster(format!(
                    "{} requires {master}",
                    slot.parsed.plugin_name
                )));
            }
        }
        earlier.insert(slot.parsed.plugin_name.to_lowercase());
    }
    Ok(())
}

pub fn run(opts: &MergeOptions) -> Result<MergeReport, MergeError> {
    let mut handles = Vec::new();
    let mut output_handle = None;
    let mut laps = Laps(std::time::Instant::now(), Vec::new());
    let result = (|| {
        let mut primary = Vec::new();
        for path in &opts.primary_paths {
            let handle = load_no_py_with_strings(
                &path.to_string_lossy(),
                Some(&opts.game),
                opts.source_strings_dir.as_deref(),
            )?;
            handles.push(handle);
            primary.push(handle);
        }
        validate_master_chain(&primary)?;
        laps.lap("load");
        let output_name = opts
            .output_path
            .file_name()
            .ok_or_else(|| MergeError::Io("output path has no file name".to_string()))?
            .to_string_lossy()
            .into_owned();
        let mut merged_ids = merged_ids::MergedIds::shipped(&output_name, &opts.dlc_id_slots)?;
        let mut primary = flatten::flatten_lineage(&primary, &mut merged_ids, &opts.variant_swaps)?;
        laps.lap("flatten_primary");
        let primary_records = count_records(&primary.tree);
        let dropped_source_records =
            drop_source_records(&mut primary.tree, &primary.source_ids, &opts.dropped_source_records)?;
        let mut pack_accounting = LegacyPackMergeAccounting::default();
        add_pack_count(
            &mut pack_accounting.raw_source,
            &opts.game,
            primary.raw_pack_records as usize,
        );
        add_pack_count(
            &mut pack_accounting.override_winners,
            &opts.game,
            primary.pack_origins.len(),
        );
        add_pack_count(
            &mut pack_accounting.override_losers,
            &opts.game,
            primary.raw_pack_records as usize - primary.pack_origins.len(),
        );
        laps.lap("drop_source_records");
        let mut sanitization = sanitize::SanitizationStats::default();
        let regions = collect_record_ids_of_sig(&primary.tree, "REGN");
        sanitize::drop_non_region_cell_regions(&mut primary.tree, &regions, &mut sanitization);
        laps.lap("sanitize");
        let final_pack_ids = collect_record_ids_of_sig(&primary.tree, "PACK");
        for (&form_id, origin) in &primary.pack_origins {
            if !final_pack_ids.contains(&form_id) {
                add_pack_count(
                    &mut pack_accounting.sanitization_drops,
                    &origin.source_game,
                    1,
                );
            }
        }
        primary
            .pack_origins
            .retain(|form_id, _| final_pack_ids.contains(form_id));
        if primary.pack_origins.len() != final_pack_ids.len() {
            return Err(MergeError::PackProvenanceMismatch {
                expected: final_pack_ids.len(),
                actual: primary.pack_origins.len(),
            });
        }
        for origin in primary.pack_origins.values() {
            add_pack_count(&mut pack_accounting.final_survivors, &origin.source_game, 1);
            if origin.form_id_remapped {
                add_pack_count(&mut pack_accounting.form_key_remaps, &origin.source_game, 1);
            }
        }
        if !pack_accounting.is_conserved() {
            return Err(MergeError::PackAccountingMismatch);
        }
        let mut pack_origins = primary
            .pack_origins
            .iter()
            .map(|(&merged_form_id, origin)| LegacyPackOriginRow {
                merged_form_key: format!("{merged_form_id:06X}@{output_name}"),
                source_game: origin.source_game.clone(),
                source_plugin: origin.source_plugin.clone(),
                source_form_key: format!("{:08X}@{}", origin.source_form_id, origin.source_plugin),
            })
            .collect::<Vec<_>>();
        pack_origins.sort_by(|left, right| left.merged_form_key.cmp(&right.merged_form_key));
        let final_runtime_ids = collect_runtime_record_ids(&primary.tree);
        primary
            .runtime_origins
            .retain(|form_id, _| final_runtime_ids.contains(form_id));
        if primary.runtime_origins.len() != final_runtime_ids.len() {
            return Err(MergeError::RuntimeProvenanceMismatch {
                expected: final_runtime_ids.len(),
                actual: primary.runtime_origins.len(),
            });
        }
        let mut runtime_origins = primary
            .runtime_origins
            .iter()
            .map(|(&merged_form_id, origin)| LegacyRuntimeOriginRow {
                signature: origin.signature.to_string(),
                merged_form_key: format!("{merged_form_id:06X}@{output_name}"),
                source_game: origin.source_game.clone(),
                source_plugin: origin.source_plugin.clone(),
                source_form_key: format!("{:08X}@{}", origin.source_form_id, origin.source_plugin),
                contributing_plugin: origin.contributing_plugin.clone(),
                source_parent_form_key: origin.source_parent.as_ref().map(|parent| {
                    format!("{:08X}@{}", parent.source_form_id, parent.source_plugin)
                }),
                merged_parent_form_key: origin
                    .merged_parent_form_id
                    .map(|parent_form_id| format!("{parent_form_id:06X}@{output_name}")),
                child_group_type: origin.child_group_type,
            })
            .collect::<Vec<_>>();
        runtime_origins.sort_by(|left, right| {
            left.merged_form_key
                .cmp(&right.merged_form_key)
                .then_with(|| left.signature.cmp(&right.signature))
        });
        laps.lap("provenance");
        let report = MergeReport {
            primary_records,
            sanitized_occurrences: sanitization.occurrences,
            sanitized_by_context: sanitization.by_context,
            sanitizer_actions: sanitization.by_action,
            pack_origins,
            runtime_origins,
            pack_accounting,
            dropped_source_records,
            step_seconds: Vec::new(),
        };

        if let Some(report_path) = &opts.report_path {
            write_json(report_path, &report)?;
        }
        if let Some(map_path) = &opts.source_id_map_path {
            let mut map = primary.source_ids.map(&output_name);
            map.pair_rules = opts.pair_rules.clone();
            write_json(map_path, &map)?;
        }
        laps.lap("write_report");
        let expected = report.primary_records - report.dropped_source_records.len() as u64;
        let actual = count_records(&primary.tree);
        if expected != actual {
            return Err(MergeError::CountMismatch { expected, actual });
        }

        laps.lap("verify_counts");
        let final_used_ids = collect_record_ids(&primary.tree);
        prepare_output_plugin(
            &mut primary.template,
            primary.tree,
            &final_used_ids,
            &opts.game,
            &output_name,
        );
        let handle = plugin_handle_new_native(&output_name, Some(&opts.game))
            .map_err(|error| MergeError::Load(error.to_string()))?;
        output_handle = Some(handle);
        install_output_state(handle, primary.template, primary.strings)?;
        laps.lap("build_output");
        if let Some(parent) = opts.output_path.parent() {
            std::fs::create_dir_all(parent).map_err(|error| MergeError::Io(error.to_string()))?;
        }
        plugin_handle_save_no_py(handle, &opts.output_path.to_string_lossy())
            .map_err(MergeError::Io)?;
        std::fs::write(opts.output_path.with_file_name(merged_ids::NEXT_REGISTRY_FILE), merged_ids.next_registry_text())
            .map_err(|error| MergeError::Io(error.to_string()))?;
        laps.lap("save_plugin");
        Ok(report)
    })();
    if let Some(handle) = output_handle {
        plugin_handle_close_native(handle);
    }
    for handle in handles {
        plugin_handle_close_native(handle);
    }
    laps.lap("close_handles");
    result.map(|mut report| {
        report.step_seconds = laps.1;
        report
    })
}

fn prepare_output_plugin(
    plugin: &mut ParsedPlugin,
    tree: Vec<ParsedItem>,
    used_ids: &HashSet<u32>,
    game: &str,
    output_name: &str,
) {
    plugin.plugin_name = output_name.to_string();
    plugin.file_path.clear();
    plugin.game = Some(game.to_string());
    plugin.header.masters.clear();
    plugin.header.master_sizes.clear();
    plugin.header.overridden_forms.clear();
    plugin.root_items = tree;
    plugin.header.num_records = count_records(&plugin.root_items) as u32;
    plugin.header.next_object_id = used_ids
        .iter()
        .copied()
        .max()
        .unwrap_or(0x7ff)
        .saturating_add(1)
        .max(0x800);
}

/// Moves the record tree and strings out of a source handle instead of deep-cloning them;
/// the handle is left empty and must only be closed afterwards.
fn take_handle_state(handle: u64) -> Result<(ParsedPlugin, LocalizedStringsState), MergeError> {
    let mut store = plugin_handle_store_ref()
        .lock()
        .map_err(|error| MergeError::Load(error.to_string()))?;
    let slot = store
        .get_mut(&handle)
        .ok_or_else(|| MergeError::Load(format!("unknown plugin handle: {handle}")))?;
    let root_items = std::mem::take(&mut slot.parsed.root_items);
    slot.clear_record_count_cache();
    slot.invalidate_sections();
    let strings = std::mem::take(slot.strings_mut());
    Ok((
        ParsedPlugin {
            root_items,
            ..header_only(&slot.parsed)
        },
        strings,
    ))
}

/// The output's root_items are always replaced, so its template needs no record tree.
fn header_only(plugin: &ParsedPlugin) -> ParsedPlugin {
    ParsedPlugin {
        plugin_name: plugin.plugin_name.clone(),
        file_path: plugin.file_path.clone(),
        header_size: plugin.header_size,
        header: plugin.header.clone(),
        root_items: Vec::new(),
        game: plugin.game.clone(),
    }
}

fn install_output_state(
    handle: u64,
    plugin: ParsedPlugin,
    strings: LocalizedStringsState,
) -> Result<(), MergeError> {
    let mut store = plugin_handle_store_ref()
        .lock()
        .map_err(|error| MergeError::Load(error.to_string()))?;
    let slot = store
        .get_mut(&handle)
        .ok_or_else(|| MergeError::Load(format!("unknown plugin handle: {handle}")))?;
    slot.parsed = plugin;
    *slot.strings_mut() = strings;
    slot.clear_record_count_cache();
    slot.invalidate_sections();
    Ok(())
}

fn write_json(path: &std::path::Path, value: &impl Serialize) -> Result<(), MergeError> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| MergeError::Io(error.to_string()))?;
    }
    let file = std::fs::File::create(path).map_err(|error| MergeError::Io(error.to_string()))?;
    let mut writer = std::io::BufWriter::with_capacity(1 << 20, file);
    serde_json::to_writer_pretty(&mut writer, value)
        .map_err(|error| MergeError::Io(error.to_string()))?;
    std::io::Write::flush(&mut writer).map_err(|error| MergeError::Io(error.to_string()))
}

pub(crate) fn count_records(items: &[ParsedItem]) -> u64 {
    items
        .iter()
        .map(|item| match item {
            ParsedItem::Record(_) => 1,
            ParsedItem::Group(group) => count_records(&group.children),
        })
        .sum()
}

fn collect_record_ids(items: &[ParsedItem]) -> HashSet<u32> {
    let mut ids = HashSet::new();
    collect_record_ids_into(items, &mut ids);
    ids
}

fn collect_record_ids_into(items: &[ParsedItem], ids: &mut HashSet<u32>) {
    for item in items {
        match item {
            ParsedItem::Record(record) => {
                ids.insert(record.form_id);
            }
            ParsedItem::Group(group) => collect_record_ids_into(&group.children, ids),
        }
    }
}

fn collect_record_ids_of_sig(items: &[ParsedItem], signature: &str) -> HashSet<u32> {
    let mut ids = HashSet::new();
    collect_record_ids_of_sig_into(items, signature, &mut ids);
    ids
}

fn collect_record_ids_of_sig_into(items: &[ParsedItem], signature: &str, ids: &mut HashSet<u32>) {
    for item in items {
        match item {
            ParsedItem::Record(record) if record.signature.as_str() == signature => {
                ids.insert(record.form_id);
            }
            ParsedItem::Group(group) => {
                collect_record_ids_of_sig_into(&group.children, signature, ids)
            }
            ParsedItem::Record(_) => {}
        }
    }
}

fn collect_runtime_record_ids(items: &[ParsedItem]) -> HashSet<u32> {
    const RUNTIME_SIGNATURES: [&str; 12] = [
        "QUST", "DIAL", "INFO", "SCPT", "PACK", "SCEN", "ACHR", "ACRE", "REFR", "ACTI", "NPC_",
        "CREA",
    ];
    RUNTIME_SIGNATURES
        .into_iter()
        .flat_map(|signature| collect_record_ids_of_sig(items, signature))
        .collect()
}

/// Removes each listed source record (resolved through the flatten identities) from the merged tree.
/// The listed signatures own no child groups, so only the record goes.
fn drop_source_records(
    tree: &mut Vec<ParsedItem>,
    source_ids: &flatten::SourceIds,
    listed: &[(String, u32)],
) -> Result<Vec<DroppedSourceRecord>, MergeError> {
    if listed.is_empty() {
        return Ok(Vec::new());
    }
    let mut rows = Vec::with_capacity(listed.len());
    for (plugin, local) in listed {
        let merged_local = source_ids
            .output_id(plugin, *local)
            .ok_or_else(|| MergeError::UnknownDroppedRecord(format!("{local:06X}:{plugin}")))?;
        rows.push(DroppedSourceRecord { source_plugin: plugin.clone(), source_local: *local, merged_local });
    }
    let mut ids: HashSet<u32> = rows.iter().map(|row| row.merged_local).collect();
    remove_records(tree, &mut ids);
    if let Some(row) = rows.iter().find(|row| ids.contains(&row.merged_local)) {
        return Err(MergeError::UnknownDroppedRecord(format!("{:06X}:{}", row.source_local, row.source_plugin)));
    }
    Ok(rows)
}

/// Removes every record in `ids` from `items`, taking each removed id out of `ids`.
fn remove_records(items: &mut Vec<ParsedItem>, ids: &mut HashSet<u32>) {
    items.retain_mut(|item| match item {
        ParsedItem::Record(record) => !ids.remove(&record.form_id),
        ParsedItem::Group(group) => {
            remove_records(&mut group.children, ids);
            true
        }
    });
}

#[cfg(test)]
pub(crate) mod test_util;

#[cfg(test)]
mod tests {
    use bytes::Bytes;
    use esp_authoring_core::plugin_runtime::{
        ParsedRecord, ParsedSubrecord, clone_plugin_handle_state_no_py,
        editor_id_from_effective_subrecords,
    };

    use super::*;
    use test_util::{rec, write_test_plugin, write_test_plugin_with_masters};

    fn find_record<'a>(items: &'a [ParsedItem], editor_id: &str) -> Option<&'a ParsedRecord> {
        for item in items {
            match item {
                ParsedItem::Record(record)
                    if editor_id_from_effective_subrecords(&record.subrecords) == editor_id =>
                {
                    return Some(record);
                }
                ParsedItem::Group(group) => {
                    if let Some(record) = find_record(&group.children, editor_id) {
                        return Some(record);
                    }
                }
                _ => {}
            }
        }
        None
    }

    #[test]
    fn taken_handle_state_saves_the_same_bytes_as_a_clone() {
        let tmp = tempfile::tempdir().unwrap();
        let source = write_test_plugin(
            tmp.path(),
            "FalloutNV.esm",
            "fnv",
            vec![rec("GLOB", 0x1200, "First"), rec("GLOB", 0x1201, "Second")],
        );
        let save = |plugin: ParsedPlugin, strings, name: &str| {
            let handle = plugin_handle_new_native("FalloutNV.esm", Some("fnv")).unwrap();
            install_output_state(handle, plugin, strings).unwrap();
            let path = tmp.path().join(name);
            plugin_handle_save_no_py(handle, &path.to_string_lossy()).unwrap();
            plugin_handle_close_native(handle);
            source_vfs::read(path).unwrap()
        };
        let cloned_handle = load_no_py(&source.to_string_lossy(), Some("fnv")).unwrap();
        let (cloned, cloned_strings) = clone_plugin_handle_state_no_py(cloned_handle).unwrap();
        let taken_handle = load_no_py(&source.to_string_lossy(), Some("fnv")).unwrap();
        let (taken, taken_strings) = take_handle_state(taken_handle).unwrap();
        assert_eq!(header_only(&taken).header_size, cloned.header_size);
        assert_eq!(
            save(cloned, cloned_strings, "cloned.esm"),
            save(taken, taken_strings, "taken.esm")
        );
        plugin_handle_close_native(cloned_handle);
        plugin_handle_close_native(taken_handle);
    }

    #[test]
    fn compressed_lineage_master_reference_persists_repoint_after_reload() {
        let tmp = tempfile::tempdir().unwrap();
        let base = write_test_plugin(
            tmp.path(),
            "Base.esm",
            "fnv",
            vec![rec("GLOB", 0x1200, "OccupiedObjectId")],
        );
        let dlc_voice = rec("VTYP", 0x0100_1200, "DlcVoice");
        let dlc_one = write_test_plugin_with_masters(
            tmp.path(),
            "DlcOne.esm",
            "fnv",
            vec!["Base.esm".to_string()],
            vec![dlc_voice],
        );
        let mut dlc_npc = rec("NPC_", 0x0200_1300, "DlcNpc");
        dlc_npc.flags |= 0x0004_0000;
        dlc_npc.subrecords.push(ParsedSubrecord {
            signature: "VTCK".into(),
            data: Bytes::copy_from_slice(&0x0100_1200_u32.to_le_bytes()),
            semantic_type: None,
        });
        let dlc_two = write_test_plugin_with_masters(
            tmp.path(),
            "DlcTwo.esm",
            "fnv",
            vec!["Base.esm".to_string(), "DlcOne.esm".to_string()],
            vec![dlc_npc],
        );
        let output = tmp.path().join("FNV_Lineage_Merged.esm");

        run(&MergeOptions {
            primary_paths: vec![base, dlc_one, dlc_two],
            output_path: output.clone(),
            report_path: None,
            game: "fnv".to_string(),
            source_strings_dir: None,
            conversion_workers: Some(2),
            dlc_id_slots: Vec::new(),
            source_id_map_path: None,
            pair_rules: None,
            dropped_source_records: Vec::new(),
            variant_swaps: Vec::new(),
        })
        .unwrap();

        let handle = load_no_py(output.to_str().unwrap(), Some("fnv")).unwrap();
        let (plugin, _) = clone_plugin_handle_state_no_py(handle).unwrap();
        let voice = find_record(&plugin.root_items, "DlcVoice").unwrap();
        assert_ne!(voice.form_id, 0x1200);
        let npc = find_record(&plugin.root_items, "DlcNpc").unwrap();
        let voice_ref = npc
            .subrecords
            .iter()
            .find(|subrecord| subrecord.signature.as_str() == "VTCK")
            .unwrap();
        assert_eq!(
            u32::from_le_bytes(voice_ref.data[0..4].try_into().unwrap()),
            voice.form_id
        );
        plugin_handle_close_native(handle);
    }

    #[test]
    fn runtime_origin_canonicalizes_master_owned_override_identity() {
        let tmp = tempfile::tempdir().unwrap();
        let primary = write_test_plugin(
            tmp.path(),
            "FalloutNV.esm",
            "fnv",
            vec![rec("PACK", 0x001200, "CanonicalPackage")],
        );
        let contributor = write_test_plugin_with_masters(
            tmp.path(),
            "DeadMoney.esm",
            "fnv",
            vec!["FalloutNV.esm".to_string()],
            vec![rec("PACK", 0x0000_1200, "CanonicalPackageOverride")],
        );
        let first = run(&MergeOptions {
            primary_paths: vec![primary.clone(), contributor.clone()],
            output_path: tmp.path().join("first").join("Merged.esm"),
            report_path: None,
            game: "fnv".to_string(),
            source_strings_dir: None,
            conversion_workers: Some(2),
            dlc_id_slots: Vec::new(),
            source_id_map_path: None,
            pair_rules: None,
            dropped_source_records: Vec::new(),
            variant_swaps: Vec::new(),
        })
        .unwrap();
        let second = run(&MergeOptions {
            primary_paths: vec![primary, contributor],
            output_path: tmp.path().join("second").join("Merged.esm"),
            report_path: None,
            game: "fnv".to_string(),
            source_strings_dir: None,
            conversion_workers: Some(2),
            dlc_id_slots: Vec::new(),
            source_id_map_path: None,
            pair_rules: None,
            dropped_source_records: Vec::new(),
            variant_swaps: Vec::new(),
        })
        .unwrap();

        assert_eq!(first.runtime_origins, second.runtime_origins);
        assert_eq!(first.runtime_origins.len(), 1);
        assert_eq!(
            first.runtime_origins[0],
            LegacyRuntimeOriginRow {
                signature: "PACK".to_string(),
                merged_form_key: "001200@Merged.esm".to_string(),
                source_game: "fnv".to_string(),
                source_plugin: "FalloutNV.esm".to_string(),
                source_form_key: "00001200@FalloutNV.esm".to_string(),
                contributing_plugin: "DeadMoney.esm".to_string(),
                source_parent_form_key: None,
                merged_parent_form_key: None,
                child_group_type: None,
            }
        );
    }

    #[test]
    fn source_id_map_is_deterministic_and_lists_slotted_dlc_records() {
        let tmp = tempfile::tempdir().unwrap();
        let base = write_test_plugin(
            tmp.path(),
            "Fallout3.esm",
            "fo3",
            vec![rec("GLOB", 0x0000_0A6A, "BaseRecord")],
        );
        let anchorage = write_test_plugin_with_masters(
            tmp.path(),
            "Anchorage.esm",
            "fo3",
            vec!["Fallout3.esm".to_string()],
            vec![
                rec("GLOB", 0x0100_0802, "AnchorageOne"),
                rec("GLOB", 0x0100_0A6A, "AnchorageTwo"),
            ],
        );
        let merge = |dir: &str| {
            let map_path = tmp.path().join(dir).join("debug").join("source_id_map.json");
            run(&MergeOptions {
                primary_paths: vec![base.clone(), anchorage.clone()],
                output_path: tmp.path().join(dir).join("Fallout3.esm"),
                report_path: None,
                game: "fo3".to_string(),
                source_strings_dir: None,
                conversion_workers: Some(2),
                dlc_id_slots: vec![("Anchorage.esm".to_string(), 0x50_0000)],
                source_id_map_path: Some(map_path.clone()),
                pair_rules: None,
                dropped_source_records: Vec::new(),
                variant_swaps: Vec::new(),
            })
            .unwrap();
            source_vfs::read(map_path).unwrap()
        };
        let first = merge("first");
        assert_eq!(first, merge("second"));
        let map: serde_json::Value = serde_json::from_slice(&first).unwrap();
        assert_eq!(
            map,
            serde_json::json!({
                "merged_plugin": "Fallout3.esm",
                "slots": {"Anchorage.esm": "500000"},
                "plugins": {"Anchorage.esm": {"000802": "500802", "000A6A": "500A6A"}},
            })
        );
        let handle = load_no_py(tmp.path().join("first").join("Fallout3.esm").to_str().unwrap(), Some("fo3")).unwrap();
        let ids = collect_used_ids(handle).unwrap();
        plugin_handle_close_native(handle);
        assert_eq!(ids, HashSet::from([0x000A6A, 0x500802, 0x500A6A]));
    }

    #[test]
    fn dropped_source_records_leave_the_tree_and_are_reported_by_merged_local() {
        let tmp = tempfile::tempdir().unwrap();
        let base = write_test_plugin(
            tmp.path(),
            "Fallout3.esm",
            "fo3",
            vec![rec("MISC", 0x0000_0A6A, "Retargeted"), rec("MISC", 0x0000_0A6B, "Kept")],
        );
        let anchorage = write_test_plugin_with_masters(
            tmp.path(),
            "Anchorage.esm",
            "fo3",
            vec!["Fallout3.esm".to_string()],
            vec![rec("MISC", 0x0100_0802, "AnchorageRetargeted"), rec("MISC", 0x0100_0803, "AnchorageKept")],
        );
        let merge = |dir: &str, dropped: Vec<(String, u32)>| {
            let output = tmp.path().join(dir).join("Fallout3.esm");
            let report = run(&MergeOptions {
                primary_paths: vec![base.clone(), anchorage.clone()],
                output_path: output.clone(),
                report_path: None,
                game: "fo3".to_string(),
                source_strings_dir: None,
                conversion_workers: Some(2),
                dlc_id_slots: vec![("Anchorage.esm".to_string(), 0x50_0000)],
                source_id_map_path: None,
                pair_rules: None,
                dropped_source_records: dropped,
                variant_swaps: Vec::new(),
            })
            .unwrap();
            let handle = load_no_py(output.to_str().unwrap(), Some("fo3")).unwrap();
            let ids = collect_used_ids(handle).unwrap();
            plugin_handle_close_native(handle);
            (report, ids)
        };

        let (report, ids) = merge("plain", Vec::new());
        assert!(report.dropped_source_records.is_empty());
        assert_eq!(ids, HashSet::from([0x000A6A, 0x000A6B, 0x500802, 0x500803]));

        let dropped = vec![("Fallout3.esm".to_string(), 0x000A6A), ("anchorage.esm".to_string(), 0x000802)];
        let (report, ids) = merge("dropped", dropped);
        assert_eq!(
            report.dropped_source_records,
            [
                DroppedSourceRecord { source_plugin: "Fallout3.esm".into(), source_local: 0x000A6A, merged_local: 0x000A6A },
                DroppedSourceRecord { source_plugin: "anchorage.esm".into(), source_local: 0x000802, merged_local: 0x500802 },
            ]
        );
        assert_eq!(report.primary_records, 4);
        assert_eq!(ids, HashSet::from([0x000A6B, 0x500803]), "unlisted records keep their ids");

        let error = run(&MergeOptions {
            primary_paths: vec![base.clone()],
            output_path: tmp.path().join("unknown").join("Fallout3.esm"),
            report_path: None,
            game: "fo3".to_string(),
            source_strings_dir: None,
            conversion_workers: Some(2),
            dlc_id_slots: Vec::new(),
            source_id_map_path: None,
            pair_rules: None,
            dropped_source_records: vec![("Fallout3.esm".to_string(), 0x000FFF)],
            variant_swaps: Vec::new(),
        })
        .unwrap_err();
        assert!(matches!(error, MergeError::UnknownDroppedRecord(_)), "{error}");
    }
}

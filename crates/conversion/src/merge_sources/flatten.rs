use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, hash_map::Entry};

use bytes::Bytes;
use esp_authoring_core::plugin_runtime::{
    CompiledSchema, LocalizedStringsState, ParsedGroup, ParsedItem, ParsedPlugin, ParsedRecord, ParsedSubrecord,
    SubrecordSpecCursor, compiled_schema_for_game_str, schema_record_spec,
};
use serde::Serialize;
use smol_str::SmolStr;

use super::MergeError;
use super::merged_ids::MergedIds;
use super::repoint::rewrite_merge_formids_in_subrecords;

pub(crate) struct FlattenedLineage {
    pub tree: Vec<ParsedItem>,
    pub template: ParsedPlugin,
    pub strings: LocalizedStringsState,
    pub pack_origins: HashMap<u32, FlattenedPackOrigin>,
    pub raw_pack_records: u64,
    pub runtime_origins: HashMap<u32, FlattenedRuntimeOrigin>,
    pub source_ids: SourceIds,
}

/// Source plugin + source local id → output local id, for `source_id_map.json`.
pub(crate) struct SourceIds {
    plugin_names: Vec<String>,
    slots: Vec<Option<u32>>,
    identities: HashMap<(String, u32), u32>,
}

#[derive(Debug, Serialize)]
pub(crate) struct SourceIdMap {
    pub merged_plugin: String,
    pub slots: BTreeMap<String, String>,
    pub plugins: BTreeMap<String, BTreeMap<String, String>>,
    /// The rules stamp of the pair the map was built under (`MergeOptions::pair_rules`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pair_rules: Option<String>,
}

impl SourceIds {
    pub(crate) fn output_id(&self, plugin: &str, object_id: u32) -> Option<u32> {
        self.identities.get(&(plugin.to_lowercase(), object_id & 0x00FF_FFFF)).copied()
    }

    /// Every DLC-owned record, plus every base record whose output id differs from its source id.
    pub(crate) fn map(&self, merged_plugin: &str) -> SourceIdMap {
        let index: HashMap<String, usize> = self
            .plugin_names
            .iter()
            .enumerate()
            .map(|(index, name)| (name.to_lowercase(), index))
            .collect();
        let slots = self
            .plugin_names
            .iter()
            .zip(&self.slots)
            .filter_map(|(name, slot)| slot.map(|slot| (name.clone(), format!("{slot:06X}"))))
            .collect();
        let mut plugins: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
        for ((plugin, source_id), &output_id) in &self.identities {
            let Some(&plugin_index) = index.get(plugin) else {
                continue;
            };
            if plugin_index == 0 && *source_id == output_id {
                continue;
            }
            plugins
                .entry(self.plugin_names[plugin_index].clone())
                .or_default()
                .insert(format!("{source_id:06X}"), format!("{output_id:06X}"));
        }
        SourceIdMap {
            merged_plugin: merged_plugin.to_string(),
            slots,
            plugins,
            pair_rules: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FlattenedPackOrigin {
    pub source_game: String,
    pub source_plugin: String,
    pub source_form_id: u32,
    pub form_id_remapped: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FlattenedRuntimeOrigin {
    pub signature: SmolStr,
    pub source_game: String,
    pub source_plugin: String,
    pub source_form_id: u32,
    pub contributing_plugin: String,
    pub source_parent: Option<FlattenedRuntimeParent>,
    pub merged_parent_form_id: Option<u32>,
    pub child_group_type: Option<i32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FlattenedRuntimeParent {
    pub source_plugin: String,
    pub source_form_id: u32,
}

struct PreparedPlugin {
    plugin: ParsedPlugin,
    raw_to_output: HashMap<u32, u32>,
    overrides: HashSet<u32>,
}

/// `merged_ids` gives every record outside the base plugin's namespace its output id. `variant_swaps` (variant plugin, id, original
/// plugin, id) fold each variant onto the original, which keeps its EditorID, name and bounds and takes the variant's other data; references to the variant name the original.
pub(crate) fn flatten_lineage(
    handles: &[u64],
    merged_ids: &mut MergedIds,
    variant_swaps: &[(String, u32, String, u32)],
) -> Result<FlattenedLineage, MergeError> {
    let mut plugins = Vec::with_capacity(handles.len());
    for handle in handles {
        plugins.push(super::take_handle_state(*handle)?);
    }
    let Some(template) = plugins.first().map(|(plugin, _)| super::header_only(plugin)) else {
        return Err(MergeError::Load("lineage has no plugins".to_string()));
    };
    validate_plugins(&plugins)?;
    let flags: HashMap<String, u32> = plugins.iter().map(|(plugin, _)| (plugin.plugin_name.to_lowercase(), plugin.header.flags)).collect();
    for (plugin, _) in &mut plugins {
        if let Some(places) = starfield_places(plugin, &flags) {
            let schema = compiled_schema_for_game_str("starfield").map_err(MergeError::Load)?;
            renumber_starfield_form_ids(&mut plugin.root_items, &places, Some(&schema));
        }
    }

    let mut tree = Vec::new();
    let mut used_ids = HashSet::new();
    let mut identities: HashMap<(String, u32), u32> = HashMap::new();
    let mut override_winners = HashMap::new();
    let mut override_sections = HashMap::new();
    let mut container_appends = HashMap::new();
    let mut pack_origins = HashMap::new();
    let mut raw_pack_records = 0;
    let mut runtime_origins = HashMap::new();
    let mut strings = LocalizedStringsState::default();
    let mut used_string_ids = HashSet::new();
    let mut next_string_id = 1;
    let lineage_names: Vec<String> = plugins
        .iter()
        .map(|(plugin, _)| plugin.plugin_name.to_lowercase())
        .collect();
    let plugin_names: Vec<String> = plugins
        .iter()
        .map(|(plugin, _)| plugin.plugin_name.clone())
        .collect();
    let slots: Vec<Option<u32>> = plugins
        .iter()
        .map(|(plugin, _)| {
            if plugin.header.masters.is_empty() {
                return None;
            }
            merged_ids.slot(&plugin.plugin_name)
        })
        .collect();
    let swaps: HashMap<(String, u32), (String, u32)> = variant_swaps
        .iter()
        .map(|(variant, variant_id, original, original_id)| {
            ((variant.to_lowercase(), *variant_id), (original.to_lowercase(), *original_id))
        })
        .collect();
    let mut swapped_ids = HashSet::new();
    let mut prepared = Vec::with_capacity(plugins.len());
    for (mut plugin, plugin_strings) in plugins {
        merge_plugin_localized_strings(
            &mut plugin,
            &plugin_strings,
            &mut strings,
            &mut used_string_ids,
            &mut next_string_id,
        )?;
        let plugin_name = plugin.plugin_name.to_lowercase();
        let mut raw_to_output = HashMap::new();
        let mut overrides = HashSet::new();
        allocate_records(
            &plugin.root_items,
            &plugin_name,
            &plugin.header.masters,
            &lineage_names[0],
            &mut identities,
            &mut used_ids,
            merged_ids,
            &mut raw_to_output,
            &mut overrides,
            &swaps,
            &mut swapped_ids,
        )?;
        prepared.push(PreparedPlugin {
            plugin,
            raw_to_output,
            overrides,
        });
    }
    for plugin in prepared {
        merge_prepared_plugin(
            &mut tree,
            &identities,
            &lineage_names,
            &mut override_winners,
            &mut override_sections,
            &mut container_appends,
            &mut pack_origins,
            &mut raw_pack_records,
            &mut runtime_origins,
            &used_ids,
            plugin,
        )?;
    }
    apply_container_appends(&mut tree, &mut container_appends, template.header_size);
    keep_last_placement(&mut tree, &override_sections, &mut HashSet::new(), None);
    join_split_groups(&mut tree);
    let mut variant_names = Vec::new();
    let starfield = is_starfield(&template);
    apply_override_winners(&mut tree, &override_winners, &swapped_ids, &mut variant_names, starfield);
    if !swapped_ids.is_empty() {
        dedupe_collapsed_entries(&mut tree, &swapped_ids);
        rewrite_variant_script_names(&mut tree, &variant_names);
    }
    Ok(FlattenedLineage {
        tree,
        template,
        strings,
        pack_origins,
        raw_pack_records,
        runtime_origins,
        source_ids: SourceIds {
            plugin_names,
            slots,
            identities,
        },
    })
}

fn validate_plugins(plugins: &[(ParsedPlugin, LocalizedStringsState)]) -> Result<(), MergeError> {
    let mut earlier = HashSet::new();
    for (plugin, _) in plugins {
        for master in &plugin.header.masters {
            if !earlier.contains(&master.to_lowercase()) {
                return Err(MergeError::UnknownMaster(format!(
                    "{} requires {master}",
                    plugin.plugin_name
                )));
            }
        }
        earlier.insert(plugin.plugin_name.to_lowercase());
    }
    Ok(())
}

fn merge_plugin_localized_strings(
    plugin: &mut ParsedPlugin,
    source: &LocalizedStringsState,
    target: &mut LocalizedStringsState,
    used_ids: &mut HashSet<u32>,
    next_id: &mut u32,
) -> Result<(), MergeError> {
    if plugin.header.flags & crate::source_read::TES4_FLAG_LOCALIZED == 0 {
        return Ok(());
    }
    let schema = plugin
        .game
        .as_deref()
        .map(compiled_schema_for_game_str)
        .transpose()
        .map_err(MergeError::Load)?;
    let mut source_ids = BTreeSet::new();
    collect_localized_string_ids(&plugin.root_items, schema.as_deref(), &mut source_ids);
    let mut remap = HashMap::new();

    for source_id in source_ids {
        if source_id == 0 {
            continue;
        }
        let target_id = if used_ids.insert(source_id) {
            source_id
        } else {
            while *next_id == 0 || used_ids.contains(next_id) {
                *next_id = next_id.checked_add(1).ok_or_else(|| {
                    MergeError::Load("localized string ID space exhausted".to_string())
                })?;
            }
            let allocated = *next_id;
            used_ids.insert(allocated);
            *next_id = next_id.saturating_add(1);
            allocated
        };
        remap.insert(source_id, target_id);

        for (language, table) in &source.by_language {
            if let Some(text) = table.get(&source_id) {
                target
                    .by_language
                    .entry(language.clone())
                    .or_default()
                    .insert(target_id, text.clone());
            }
        }
        if let Some(table_type) = source.table_types.get(&source_id) {
            target.table_types.insert(target_id, table_type.clone());
        }
    }

    if target.default_language.is_empty() && !source.default_language.is_empty() {
        target.default_language = source.default_language.clone();
    }
    remap_localized_string_ids(&mut plugin.root_items, schema.as_deref(), &remap);
    Ok(())
}

/// A string `GMST`'s `DATA` is an lstring, but the schema's union can't flag it `localized`.
fn is_string_gmst_data(record: &ParsedRecord, signature: &str) -> bool {
    signature == "DATA"
        && record.signature.as_str() == "GMST"
        && record.subrecords.iter().any(|sub| sub.signature.as_str() == "EDID" && sub.data.first() == Some(&b's'))
}

/// Indexes of a record's lstring subrecords. Specs are resolved by scope like the decoder does: occurrence alone gets
/// repeating blocks wrong, and a missed lstring keeps its source ID, which then collides with a master's string.
fn localized_subrecord_indexes(record: &ParsedRecord, schema: Option<&CompiledSchema>) -> Vec<usize> {
    let record_spec = schema.and_then(|schema| schema_record_spec(schema, record.signature.as_str()));
    let string_gmst = is_string_gmst_data(record, "DATA");
    let mut cursor = SubrecordSpecCursor::default();
    let mut indexes = Vec::new();
    for (index, subrecord) in record.subrecords.iter().enumerate() {
        let signature = subrecord.signature.as_str();
        let spec = record_spec.and_then(|spec| cursor.next(spec, signature, subrecord.data.len()));
        if subrecord.data.len() == 4
            && ((string_gmst && signature == "DATA")
                || subrecord.semantic_type.as_deref() == Some("localized_string")
                || spec.is_some_and(|spec| spec.localized))
        {
            indexes.push(index);
        }
    }
    indexes
}

fn string_id(data: &[u8]) -> u32 {
    u32::from_le_bytes(data.try_into().expect("four-byte string ID"))
}

fn collect_localized_string_ids(
    items: &[ParsedItem],
    schema: Option<&CompiledSchema>,
    ids: &mut BTreeSet<u32>,
) {
    for item in items {
        match item {
            ParsedItem::Group(group) => collect_localized_string_ids(&group.children, schema, ids),
            ParsedItem::Record(record) => {
                for index in localized_subrecord_indexes(record, schema) {
                    ids.insert(string_id(&record.subrecords[index].data));
                }
            }
        }
    }
}

fn remap_localized_string_ids(
    items: &mut [ParsedItem],
    schema: Option<&CompiledSchema>,
    remap: &HashMap<u32, u32>,
) {
    for item in items {
        match item {
            ParsedItem::Group(group) => {
                remap_localized_string_ids(&mut group.children, schema, remap)
            }
            ParsedItem::Record(record) => {
                for index in localized_subrecord_indexes(record, schema) {
                    let subrecord = &mut record.subrecords[index];
                    if let Some(target_id) = remap.get(&string_id(&subrecord.data)) {
                        subrecord.data = Bytes::copy_from_slice(&target_id.to_le_bytes());
                    }
                }
            }
        }
    }
}

fn merge_prepared_plugin(
    output: &mut Vec<ParsedItem>,
    identities: &HashMap<(String, u32), u32>,
    lineage_names: &[String],
    override_winners: &mut HashMap<u32, Vec<ParsedRecord>>,
    override_sections: &mut HashMap<u32, CellSection>,
    container_appends: &mut HashMap<u32, (i32, Vec<ParsedItem>)>,
    pack_origins: &mut HashMap<u32, FlattenedPackOrigin>,
    raw_pack_records: &mut u64,
    runtime_origins: &mut HashMap<u32, FlattenedRuntimeOrigin>,
    used_ids: &HashSet<u32>,
    prepared: PreparedPlugin,
) -> Result<(), MergeError> {
    let PreparedPlugin {
        plugin,
        raw_to_output,
        overrides,
    } = prepared;
    let plugin_name = plugin.plugin_name.to_lowercase();
    collect_pack_origins(
        &plugin.root_items,
        &raw_to_output,
        plugin.game.as_deref().unwrap_or_default(),
        &plugin.plugin_name,
        pack_origins,
        raw_pack_records,
    );
    collect_runtime_origins(
        &plugin.root_items,
        &raw_to_output,
        &plugin_name,
        &plugin.header.masters,
        own_index_for_masters(&plugin.header.masters),
        identities,
        lineage_names,
        plugin.game.as_deref().unwrap_or_default(),
        &plugin.plugin_name,
        runtime_origins,
        None,
    );
    let schema = plugin
        .game
        .as_deref()
        .map(compiled_schema_for_game_str)
        .transpose()
        .map_err(MergeError::Load)?;
    let own_index = plugin.header.masters.len() as u8;
    let transformed = transform_plugin_items(
        plugin.root_items,
        &plugin_name,
        &plugin.header.masters,
        own_index,
        identities,
        lineage_names,
        &raw_to_output,
        &overrides,
        override_winners,
        override_sections,
        container_appends,
        used_ids,
        schema.as_deref(),
        None,
    )?;
    for item in transformed {
        match item {
            ParsedItem::Group(group) => merge_top_group(output, group),
            ParsedItem::Record(record) => output.push(ParsedItem::Record(record)),
        }
    }
    Ok(())
}

fn own_index_for_masters(masters: &[String]) -> u8 {
    masters.len() as u8
}

const STARFIELD_SMALL_MASTER: u32 = 0x100;
const STARFIELD_MEDIUM_MASTER: u32 = 0x400;

fn is_starfield(plugin: &ParsedPlugin) -> bool {
    plugin.game.as_deref().is_some_and(|game| game.eq_ignore_ascii_case("starfield"))
}

/// A Starfield plugin numbers its FormIDs by kind of file: a full master by its place among the full masters, a medium one
/// `0xFD` + its place among the medium ones, a small one `0xFE` + its place among the small ones. The merge reads a FormID by
/// its file's place in the master list, so a plugin with a small or medium master, or that is one, is renumbered that way first.
/// Returns the master-list places per kind (a master not found counts as full); `None` when already numbered that way.
fn starfield_places(plugin: &ParsedPlugin, flags: &HashMap<String, u32>) -> Option<[Vec<u32>; 3]> {
    if !is_starfield(plugin) {
        return None;
    }
    let kind = |flags: u32| match () {
        _ if flags & STARFIELD_SMALL_MASTER != 0 => 2,
        _ if flags & STARFIELD_MEDIUM_MASTER != 0 => 1,
        _ => 0,
    };
    let beside = std::path::Path::new(&plugin.file_path).parent();
    let header_flags = |name: &str| -> Option<u32> {
        let mut head = [0u8; 12];
        std::io::Read::read_exact(&mut source_vfs::open(beside?.join(name)).ok()?, &mut head).ok()?;
        (&head[..4] == b"TES4").then(|| u32::from_le_bytes(head[8..12].try_into().unwrap()))
    };
    let mut places: [Vec<u32>; 3] = Default::default();
    for (place, master) in plugin.header.masters.iter().enumerate() {
        let flags = flags.get(&master.to_lowercase()).copied().or_else(|| header_flags(master)).unwrap_or(0);
        places[kind(flags)].push(place as u32);
    }
    places[kind(plugin.header.flags)].push(plugin.header.masters.len() as u32);
    (!places[1].is_empty() || !places[2].is_empty()).then_some(places)
}

/// A Starfield FormID by its file's place in the master list (`starfield_places`); runtime ids (`0xFF`) and any it
/// cannot place stay as they are.
fn starfield_form_id(raw: u32, [full, medium, small]: &[Vec<u32>; 3]) -> u32 {
    let (place, object_id) = match raw >> 24 {
        0xFF => return raw,
        0xFE => (small.get(((raw >> 12) & 0xFFF) as usize), raw & 0xFFF),
        0xFD => (medium.get(((raw >> 16) & 0xFF) as usize), raw & 0xFFFF),
        index => (full.get(index as usize), raw & 0x00FF_FFFF),
    };
    place.map_or(raw, |place| place << 24 | object_id)
}

fn renumber_starfield_form_ids(items: &mut [ParsedItem], places: &[Vec<u32>; 3], schema: Option<&CompiledSchema>) {
    for item in items {
        match item {
            ParsedItem::Group(group) => {
                if matches!(group.group_type, 1 | 6 | 7 | 8 | 9 | 10) {
                    group.label = starfield_form_id(u32::from_le_bytes(group.label), places).to_le_bytes();
                }
                renumber_starfield_form_ids(&mut group.children, places, schema);
            }
            ParsedItem::Record(record) => {
                record.form_id = starfield_form_id(record.form_id, places);
                let signature = record.signature.to_string();
                let mut renumber = |_: &str, raw: u32| Some(starfield_form_id(raw, places)).filter(|&id| id != raw);
                if rewrite_merge_formids_in_subrecords(&signature, &mut record.subrecords, schema, &mut renumber) {
                    record.raw_payload = None;
                }
            }
        }
    }
}

fn is_runtime_signature(signature: &str) -> bool {
    matches!(
        signature,
        "QUST"
            | "DIAL"
            | "INFO"
            | "SCPT"
            | "PACK"
            | "SCEN"
            | "ACHR"
            | "ACRE"
            | "REFR"
            | "ACTI"
            | "NPC_"
            | "CREA"
    )
}

#[allow(clippy::too_many_arguments)]
fn collect_runtime_origins(
    items: &[ParsedItem],
    raw_to_output: &HashMap<u32, u32>,
    plugin_name: &str,
    masters: &[String],
    own_index: u8,
    identities: &HashMap<(String, u32), u32>,
    lineage_names: &[String],
    source_game: &str,
    source_plugin: &str,
    origins: &mut HashMap<u32, FlattenedRuntimeOrigin>,
    topology: Option<(u32, i32)>,
) {
    for item in items {
        match item {
            ParsedItem::Record(record) if is_runtime_signature(record.signature.as_str()) => {
                let Some(&output_form_id) = raw_to_output.get(&record.form_id) else {
                    continue;
                };
                let Some(source_identity) =
                    source_identity_for_raw(record.form_id, source_plugin, masters)
                else {
                    continue;
                };
                let (source_parent, merged_parent_form_id, child_group_type) = topology
                    .and_then(|(raw_parent, group_type)| {
                        let source_parent =
                            source_identity_for_raw(raw_parent, source_plugin, masters)?;
                        let merged_parent_form_id = resolve_lineage_ref_if_known(
                            raw_parent,
                            plugin_name,
                            masters,
                            own_index,
                            identities,
                            lineage_names,
                            raw_to_output,
                        )?;
                        Some((
                            Some(source_parent),
                            Some(merged_parent_form_id),
                            Some(group_type),
                        ))
                    })
                    .unwrap_or((None, None, None));
                origins.insert(
                    output_form_id,
                    FlattenedRuntimeOrigin {
                        signature: record.signature.clone(),
                        source_game: source_game.to_string(),
                        source_plugin: source_identity.source_plugin,
                        source_form_id: source_identity.source_form_id,
                        contributing_plugin: source_plugin.to_string(),
                        source_parent,
                        merged_parent_form_id,
                        child_group_type,
                    },
                );
            }
            ParsedItem::Record(_) => {}
            ParsedItem::Group(group) => {
                let child_topology = match group.group_type {
                    7 | 10 => Some((u32::from_le_bytes(group.label), group.group_type)),
                    _ => topology,
                };
                collect_runtime_origins(
                    &group.children,
                    raw_to_output,
                    plugin_name,
                    masters,
                    own_index,
                    identities,
                    lineage_names,
                    source_game,
                    source_plugin,
                    origins,
                    child_topology,
                );
            }
        }
    }
}

fn source_identity_for_raw(
    raw: u32,
    plugin_name: &str,
    masters: &[String],
) -> Option<FlattenedRuntimeParent> {
    if raw == 0 || raw >= 0xFF00_0000 {
        return None;
    }
    let source_index = (raw >> 24) as u8;
    let source_plugin = if (source_index as usize) < masters.len() {
        masters[source_index as usize].clone()
    } else {
        plugin_name.to_string()
    };
    Some(FlattenedRuntimeParent {
        source_plugin,
        source_form_id: raw & 0x00FF_FFFF,
    })
}

#[allow(clippy::too_many_arguments)]
fn resolve_lineage_ref_if_known(
    raw: u32,
    plugin_name: &str,
    masters: &[String],
    own_index: u8,
    identities: &HashMap<(String, u32), u32>,
    lineage_names: &[String],
    raw_to_output: &HashMap<u32, u32>,
) -> Option<u32> {
    if let Some(&output) = raw_to_output.get(&raw) {
        return Some(output);
    }
    let source_index = (raw >> 24) as u8;
    let object_id = raw & 0x00FF_FFFF;
    let origin = if (source_index as usize) < masters.len() {
        masters[source_index as usize].to_lowercase()
    } else if source_index == own_index || source_index == 0xFF {
        plugin_name.to_string()
    } else {
        lineage_names.get(source_index as usize)?.clone()
    };
    identities.get(&(origin, object_id)).copied()
}

fn collect_pack_origins(
    items: &[ParsedItem],
    raw_to_output: &HashMap<u32, u32>,
    source_game: &str,
    source_plugin: &str,
    origins: &mut HashMap<u32, FlattenedPackOrigin>,
    raw_pack_records: &mut u64,
) {
    for item in items {
        match item {
            ParsedItem::Group(group) => collect_pack_origins(
                &group.children,
                raw_to_output,
                source_game,
                source_plugin,
                origins,
                raw_pack_records,
            ),
            ParsedItem::Record(record) if record.signature.as_str() == "PACK" => {
                *raw_pack_records += 1;
                if let Some(&output_form_id) = raw_to_output.get(&record.form_id) {
                    origins.insert(
                        output_form_id,
                        FlattenedPackOrigin {
                            source_game: source_game.to_string(),
                            source_plugin: source_plugin.to_string(),
                            source_form_id: record.form_id,
                            form_id_remapped: output_form_id != (record.form_id & 0x00FF_FFFF),
                        },
                    );
                }
            }
            ParsedItem::Record(_) => {}
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn allocate_records(
    items: &[ParsedItem],
    plugin_name: &str,
    masters: &[String],
    base_name: &str,
    identities: &mut HashMap<(String, u32), u32>,
    used_ids: &mut HashSet<u32>,
    merged_ids: &mut MergedIds,
    raw_to_output: &mut HashMap<u32, u32>,
    overrides: &mut HashSet<u32>,
    swaps: &HashMap<(String, u32), (String, u32)>,
    swapped_ids: &mut HashSet<u32>,
) -> Result<(), MergeError> {
    for item in items {
        match item {
            ParsedItem::Group(group) => allocate_records(
                &group.children,
                plugin_name,
                masters,
                base_name,
                identities,
                used_ids,
                merged_ids,
                raw_to_output,
                overrides,
                swaps,
                swapped_ids,
            )?,
            ParsedItem::Record(record) => {
                let source_index = (record.form_id >> 24) as u8;
                let object_id = record.form_id & 0x00FF_FFFF;
                let output_id = if (source_index as usize) < masters.len() {
                    let key = (masters[source_index as usize].to_lowercase(), object_id);
                    if let Some(&output_id) = identities.get(&key) {
                        overrides.insert(record.form_id);
                        output_id
                    } else {
                        let output_id = new_output_id(&key.0, object_id, base_name, false, used_ids, merged_ids)?;
                        identities.insert(key, output_id);
                        output_id
                    }
                } else {
                    let key = (plugin_name.to_string(), object_id);
                    if let Some((original_plugin, original_id)) = swaps.get(&key) {
                        let output_id = *identities.get(&(original_plugin.clone(), *original_id)).ok_or_else(|| {
                            MergeError::Load(format!(
                                "variant swap {object_id:06X}:{plugin_name} names {original_id:06X}:{original_plugin}, which the lineage lacks"
                            ))
                        })?;
                        identities.insert(key, output_id);
                        overrides.insert(record.form_id);
                        swapped_ids.insert(output_id);
                        output_id
                    } else if let Some(&output_id) = identities.get(&key) {
                        output_id
                    } else {
                        let own_base = plugin_name == base_name;
                        let output_id = new_output_id(plugin_name, object_id, base_name, own_base, used_ids, merged_ids)?;
                        identities.insert(key, output_id);
                        output_id
                    }
                };
                raw_to_output.insert(record.form_id, output_id);
            }
        }
    }
    Ok(())
}

/// The output id of a record new to the lineage, `object_id` in the source plugin `namespace` (lowercased): one in the base
/// plugin's namespace keeps its object id below the merged band, every other takes its `merged_ids` block id. An id already
/// given, or a base record at or above the band start, stops the run.
fn new_output_id(
    namespace: &str,
    object_id: u32,
    base_name: &str,
    own_base: bool,
    used_ids: &mut HashSet<u32>,
    merged_ids: &mut MergedIds,
) -> Result<u32, MergeError> {
    let band_start = merged_ids.band_start();
    let output_id = if namespace == base_name && object_id < band_start {
        object_id
    } else if own_base {
        return Err(MergeError::MergedIds(format!(
            "{namespace} record {object_id:06X} is at or above the merged band start {band_start:06X}: the base game grew into the ids merged DLC records hold; move the band (merge_sources/merged_ids.rs) before converting it"
        )));
    } else {
        merged_ids.output_id(namespace, object_id)?
    };
    if !used_ids.insert(output_id) {
        return Err(MergeError::MergedIds(format!(
            "{object_id:06X} of {namespace} would take {output_id:06X}, which another merged record holds"
        )));
    }
    Ok(output_id)
}

#[allow(clippy::too_many_arguments)]
fn transform_plugin_items(
    items: Vec<ParsedItem>,
    plugin_name: &str,
    masters: &[String],
    own_index: u8,
    identities: &HashMap<(String, u32), u32>,
    lineage_names: &[String],
    raw_to_output: &HashMap<u32, u32>,
    overrides: &HashSet<u32>,
    override_winners: &mut HashMap<u32, Vec<ParsedRecord>>,
    override_sections: &mut HashMap<u32, CellSection>,
    container_appends: &mut HashMap<u32, (i32, Vec<ParsedItem>)>,
    used_ids: &HashSet<u32>,
    schema: Option<&CompiledSchema>,
    section: Option<CellSection>,
) -> Result<Vec<ParsedItem>, MergeError> {
    let mut transformed = Vec::new();
    let mut iter = items.into_iter().peekable();
    while let Some(item) = iter.next() {
        match item {
            ParsedItem::Record(mut record) => {
                let raw_id = record.form_id;
                record.form_id = raw_to_output[&raw_id];
                repoint_lineage_record(
                    &mut record,
                    plugin_name,
                    masters,
                    own_index,
                    identities,
                    lineage_names,
                    raw_to_output,
                    used_ids,
                    schema,
                )?;
                if overrides.contains(&raw_id) {
                    if !leaves_earlier_record(&record) {
                        let winners = override_winners.entry(record.form_id).or_default();
                        if record.signature != "LCTN" {
                            winners.clear();
                        }
                        winners.push(record.clone());
                        if let Some(section) = section {
                            override_sections.insert(record.form_id, section);
                            transformed.push(ParsedItem::Record(record));
                            continue;
                        }
                    }
                    if let Some(child_type) = container_group_type(&record)
                        && matches!(iter.peek(), Some(ParsedItem::Group(group)) if group.group_type == child_type)
                    {
                        let ParsedItem::Group(group) = iter.next().unwrap() else {
                            unreachable!()
                        };
                        let children = transform_plugin_items(
                            group.children,
                            plugin_name,
                            masters,
                            own_index,
                            identities,
                            lineage_names,
                            raw_to_output,
                            overrides,
                            override_winners,
                            override_sections,
                            container_appends,
                            used_ids,
                            schema,
                            None,
                        )?;
                        container_appends
                            .entry(record.form_id)
                            .or_insert_with(|| (child_type, Vec::new()))
                            .1
                            .extend(children);
                    }
                } else {
                    transformed.push(ParsedItem::Record(record));
                }
            }
            ParsedItem::Group(mut group) => {
                repoint_lineage_group(
                    &mut group,
                    plugin_name,
                    masters,
                    own_index,
                    identities,
                    lineage_names,
                    raw_to_output,
                )?;
                let here = cell_section(&group);
                group.children = transform_plugin_items(
                    group.children,
                    plugin_name,
                    masters,
                    own_index,
                    identities,
                    lineage_names,
                    raw_to_output,
                    overrides,
                    override_winners,
                    override_sections,
                    container_appends,
                    used_ids,
                    schema,
                    here,
                )?;
                if !group.children.is_empty() {
                    transformed.push(ParsedItem::Group(group));
                }
            }
        }
    }
    Ok(transformed)
}

fn apply_container_appends(
    items: &mut Vec<ParsedItem>,
    container_appends: &mut HashMap<u32, (i32, Vec<ParsedItem>)>,
    header_size: usize,
) {
    let mut index = 0;
    while index < items.len() {
        let record_id = match &items[index] {
            ParsedItem::Record(record) => Some(record.form_id),
            ParsedItem::Group(_) => None,
        };
        if let Some(record_id) = record_id {
            if let Some((child_group_type, children)) = container_appends.remove(&record_id) {
                if index + 1 < items.len()
                    && let ParsedItem::Group(group) = &mut items[index + 1]
                    && group.group_type == child_group_type
                {
                    group.children.extend(children);
                } else {
                    items.insert(
                        index + 1,
                        ParsedItem::Group(ParsedGroup {
                            label: record_id.to_le_bytes(),
                            group_type: child_group_type,
                            tail: Bytes::from(vec![0; header_size.saturating_sub(16)]),
                            children,
                        }),
                    );
                }
            }
        }
        if let ParsedItem::Group(group) = &mut items[index] {
            apply_container_appends(&mut group.children, container_appends, header_size);
        }
        index += 1;
    }
}

/// A cell's id and the type of its child group: 8 persistent, 9 temporary.
type CellSection = (u32, i32);

fn cell_section(group: &ParsedGroup) -> Option<CellSection> {
    matches!(group.group_type, 8 | 9).then(|| (u32::from_le_bytes(group.label), group.group_type))
}

/// An add-on that makes a reference persistent also moves it to a persistent group. Left in the temporary one, it loses its
/// parent cell when the cell unloads and the next save crashes.
fn keep_last_placement(
    items: &mut Vec<ParsedItem>,
    override_sections: &HashMap<u32, CellSection>,
    placed: &mut HashSet<u32>,
    section: Option<CellSection>,
) {
    items.retain_mut(|item| match item {
        ParsedItem::Record(record) => match (section, override_sections.get(&record.form_id)) {
            (Some(here), Some(&last)) => here == last && placed.insert(record.form_id),
            _ => true,
        },
        ParsedItem::Group(group) => {
            let here = cell_section(group);
            keep_last_placement(&mut group.children, override_sections, placed, here);
            here.is_none() || !group.children.is_empty()
        }
    });
}

/// An add-on's records for a cell arrive in a second group of the same kind. Fallout 4 reads a cell's later groups only when
/// the plugin's load slot equals the prefix its FormIDs have in the file, so the objects in them came and went with the load order.
fn join_split_groups(items: &mut Vec<ParsedItem>) {
    let mut first = HashMap::new();
    let mut joined: Vec<ParsedItem> = Vec::with_capacity(items.len());
    for item in items.drain(..) {
        if let ParsedItem::Group(group) = item {
            match first.entry((group.group_type, group.label)) {
                Entry::Occupied(at) => {
                    if let ParsedItem::Group(into) = &mut joined[*at.get()] {
                        into.children.extend(group.children);
                    }
                }
                Entry::Vacant(at) => {
                    at.insert(joined.len());
                    joined.push(ParsedItem::Group(group));
                }
            }
        } else {
            joined.push(item);
        }
    }
    *items = joined;
    for item in items {
        if let ParsedItem::Group(group) = item {
            join_split_groups(&mut group.children);
            match group.group_type {
                6 => group.children.sort_by_key(|item| matches!(item, ParsedItem::Group(section) if section.group_type == 9)),
                9 => keep_last_ground(&mut group.children),
                _ => {}
            }
        }
    }
}

/// Dawnguard gives two cells of Castle Volkihar a new LAND instead of overriding Skyrim's. A cell has one ground: the last.
fn keep_last_ground(items: &mut Vec<ParsedItem>) {
    let is_ground = |item: &ParsedItem| matches!(item, ParsedItem::Record(record) if record.signature.as_str() == "LAND");
    let Some(last) = items.iter().rposition(is_ground) else { return };
    let mut index = 0;
    items.retain(|item| {
        index += 1;
        index > last || !is_ground(item)
    });
}

fn apply_override_winners(
    items: &mut [ParsedItem],
    override_winners: &HashMap<u32, Vec<ParsedRecord>>,
    swapped_ids: &HashSet<u32>,
    variant_names: &mut Vec<VariantName>,
    starfield: bool,
) {
    for item in items {
        match item {
            ParsedItem::Record(record) => {
                if record.signature == "LCTN" {
                    for later in override_winners.get(&record.form_id).into_iter().flatten() {
                        *record = stack_location(record, later, starfield);
                    }
                } else if let Some(winner) = override_winners.get(&record.form_id).and_then(|winners| winners.last()) {
                    let mut winner = winner.clone();
                    if swapped_ids.contains(&record.form_id) {
                        if let (Some(variant), Some(original)) = (editor_id_bytes(&winner), editor_id_bytes(record)) {
                            variant_names.push(VariantName {
                                variant_lower: variant.to_ascii_lowercase(),
                                original,
                                original_id: record.form_id,
                            });
                        }
                        keep_original_identity(record, &mut winner);
                    }
                    *record = winner;
                }
            }
            ParsedItem::Group(group) => {
                apply_override_winners(&mut group.children, override_winners, swapped_ids, variant_names, starfield);
            }
        }
    }
}

/// Row size and key (the reference, for LCSR with its type) of a location's reference lists, by the last two letters.
fn location_rows(list: &str, starfield: bool) -> Option<(usize, std::ops::Range<usize>)> {
    Some(match list {
        "PR" => (if starfield { 16 } else { 12 }, 0..4),
        "SR" => (if starfield { 20 } else { 16 }, 0..8),
        "UN" => (12, 4..8),
        "EP" => (12, 0..4),
        "ID" => (4, 0..4),
        _ => return None,
    })
}

/// An override of a location names only the references it adds (`AC..`), and a partial form little else: the lists of the
/// plugins before it (`LC..`) stay in force, so the merged record needs both under `LC..`.
/// shortcut: references an add-on takes out (`RC..`) stay listed; two rows in all of Skyrim's add-ons, none in Starfield's.
fn stack_location(earlier: &ParsedRecord, later: &ParsedRecord, starfield: bool) -> ParsedRecord {
    let is_list = |sub: &&ParsedSubrecord| matches!(sub.signature.get(..2), Some("LC" | "AC" | "RC"));
    let mut lists: Vec<ParsedSubrecord> = Vec::new();
    for sub in earlier.subrecords.iter().chain(&later.subrecords).filter(is_list).filter(|sub| !sub.signature.starts_with("RC")) {
        let list = &sub.signature[2..];
        let signature = SmolStr::from(format!("LC{list}"));
        let same_list = lists.iter().rposition(|kept| kept.signature == signature);
        let Some((at, (size, key))) = same_list.zip(location_rows(list, starfield)) else {
            let at = same_list.map_or(lists.len(), |at| at + 1);
            lists.insert(at, ParsedSubrecord { signature, ..sub.clone() });
            continue;
        };
        let old = lists[at].data.clone();
        let mut rows: Vec<&[u8]> = old.chunks_exact(size).collect();
        let mut known: HashMap<&[u8], usize> = rows.iter().enumerate().map(|(index, row)| (&row[key.clone()], index)).collect();
        for row in sub.data.chunks_exact(size) {
            let index = *known.entry(&row[key.clone()]).or_insert(rows.len());
            if index == rows.len() {
                rows.push(row);
            } else {
                rows[index] = row;
            }
        }
        lists[at].data = Bytes::from(rows.concat());
    }
    let mut merged = if later.flags & RECORD_FLAG_PARTIAL_FORM != 0 { earlier.clone() } else { later.clone() };
    merged.subrecords.retain(|sub| !is_list(&sub));
    let after_editor_id = usize::from(merged.subrecords.first().is_some_and(|sub| sub.signature == "EDID"));
    merged.subrecords.splice(after_editor_id..after_editor_id, lists);
    merged.raw_payload = None;
    merged
}

/// A swapped variant keeps the original's EditorID, name and bounds: the original is what the game and scripts know.
const ORIGINAL_IDENTITY_SUBRECORDS: [&str; 3] = ["EDID", "FULL", "OBND"];

fn keep_original_identity(original: &ParsedRecord, variant: &mut ParsedRecord) {
    variant.subrecords.retain(|sub| !ORIGINAL_IDENTITY_SUBRECORDS.contains(&sub.signature.as_str()));
    let mut at = 0;
    for signature in ORIGINAL_IDENTITY_SUBRECORDS {
        if let Some(kept) = original.subrecords.iter().find(|sub| sub.signature == signature) {
            variant.subrecords.insert(at, kept.clone());
            at += 1;
        }
    }
    variant.raw_payload = None;
}

struct VariantName {
    variant_lower: Vec<u8>,
    original: Vec<u8>,
    original_id: u32,
}

fn editor_id_bytes(record: &ParsedRecord) -> Option<Vec<u8>> {
    let data = &record.subrecords.iter().find(|sub| sub.signature == "EDID")?.data;
    Some(data.strip_suffix(&[0]).unwrap_or(data).to_vec())
}

/// After a swap a list can name one record twice (variant and original both members): keep the first occurrence.
fn dedupe_collapsed_entries(items: &mut [ParsedItem], swapped_ids: &HashSet<u32>) {
    for item in items {
        match item {
            ParsedItem::Group(group) => dedupe_collapsed_entries(&mut group.children, swapped_ids),
            ParsedItem::Record(record) => {
                let (entry, item_offset) = match record.signature.as_str() {
                    "FLST" => ("LNAM", 0),
                    "LVLI" | "LVLN" | "LVLC" => ("LVLO", 4),
                    _ => continue,
                };
                let mut seen: HashSet<Vec<u8>> = HashSet::new();
                let before = record.subrecords.len();
                record.subrecords.retain(|sub| {
                    if sub.signature != entry {
                        return true;
                    }
                    let Some(bytes) = sub.data.get(item_offset..item_offset + 4) else {
                        return true;
                    };
                    let id = u32::from_le_bytes(bytes.try_into().unwrap());
                    !swapped_ids.contains(&id) || seen.insert(sub.data.to_vec())
                });
                if record.subrecords.len() != before {
                    record.raw_payload = None;
                }
            }
        }
    }
}

fn collect_form_list_members(items: &[ParsedItem], lists: &mut HashMap<Vec<u8>, HashSet<u32>>) {
    for item in items {
        match item {
            ParsedItem::Group(group) => collect_form_list_members(&group.children, lists),
            ParsedItem::Record(record) if record.signature == "FLST" => {
                let Some(name) = editor_id_bytes(record) else { continue };
                let members = record
                    .subrecords
                    .iter()
                    .filter(|sub| sub.signature == "LNAM")
                    .filter_map(|sub| sub.data.get(..4))
                    .map(|bytes| u32::from_le_bytes(bytes.try_into().unwrap()));
                lists.entry(name.to_ascii_lowercase()).or_default().extend(members);
            }
            ParsedItem::Record(_) => {}
        }
    }
}

/// Script text still spells the variant's EditorID, which no record carries after a swap: it names the original
/// instead. `AddFormToFormList <list> <variant>` into a list that already holds the original is commented out.
fn rewrite_variant_script_names(items: &mut [ParsedItem], names: &[VariantName]) {
    if names.is_empty() {
        return;
    }
    let mut lists = HashMap::new();
    collect_form_list_members(items, &mut lists);
    rewrite_script_text_in(items, names, &lists);
}

fn rewrite_script_text_in(items: &mut [ParsedItem], names: &[VariantName], lists: &HashMap<Vec<u8>, HashSet<u32>>) {
    for item in items {
        match item {
            ParsedItem::Group(group) => rewrite_script_text_in(&mut group.children, names, lists),
            ParsedItem::Record(record) => {
                let mut changed = false;
                for sub in record.subrecords.iter_mut().filter(|sub| sub.signature == "SCTX") {
                    if let Some(text) = rewrite_script_text(&sub.data, names, lists) {
                        sub.data = Bytes::from(text);
                        changed = true;
                    }
                }
                if changed {
                    record.raw_payload = None;
                }
            }
        }
    }
}

fn find_bytes(haystack: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    (from..=haystack.len() - needle.len()).find(|&at| &haystack[at..at + needle.len()] == needle)
}

fn rewrite_script_text(text: &[u8], names: &[VariantName], lists: &HashMap<Vec<u8>, HashSet<u32>>) -> Option<Vec<u8>> {
    let lower = text.to_ascii_lowercase();
    if !names.iter().any(|name| find_bytes(&lower, &name.variant_lower, 0).is_some()) {
        return None;
    }
    let mut rewritten = Vec::with_capacity(text.len());
    for line in text.split_inclusive(|&byte| byte == b'\n') {
        rewritten.extend(rewrite_script_line(line, names, lists));
    }
    (rewritten != text).then_some(rewritten)
}

fn rewrite_script_line(line: &[u8], names: &[VariantName], lists: &HashMap<Vec<u8>, HashSet<u32>>) -> Vec<u8> {
    if line.iter().find(|byte| !byte.is_ascii_whitespace()) == Some(&b';') {
        return line.to_vec();
    }
    let code = &line[..line.iter().position(|&byte| byte == b';').unwrap_or(line.len())];
    let tokens: Vec<&[u8]> = code.split(|byte| byte.is_ascii_whitespace()).filter(|token| !token.is_empty()).collect();
    if let [command, list, form] = tokens[..]
        && command.eq_ignore_ascii_case(b"AddFormToFormList")
        && let Some(name) = names.iter().find(|name| name.variant_lower == form.to_ascii_lowercase())
        && lists.get(&list.to_ascii_lowercase()).is_some_and(|members| members.contains(&name.original_id))
    {
        return [b"; ".as_slice(), line].concat();
    }
    let mut current = line.to_vec();
    for name in names {
        current = replace_word_ignoring_case(&current, &name.variant_lower, &name.original);
    }
    current
}

fn replace_word_ignoring_case(text: &[u8], word_lower: &[u8], replacement: &[u8]) -> Vec<u8> {
    let is_word_byte = |byte: u8| byte.is_ascii_alphanumeric() || byte == b'_';
    let lower = text.to_ascii_lowercase();
    let mut out = Vec::with_capacity(text.len());
    let mut copied = 0;
    let mut from = 0;
    while let Some(at) = find_bytes(&lower, word_lower, from) {
        let end = at + word_lower.len();
        from = end;
        if (at > 0 && is_word_byte(text[at - 1])) || text.get(end).is_some_and(|&byte| is_word_byte(byte)) {
            continue;
        }
        out.extend_from_slice(&text[copied..at]);
        out.extend_from_slice(replacement);
        copied = end;
    }
    out.extend_from_slice(&text[copied..]);
    out
}

fn repoint_lineage_group(
    group: &mut ParsedGroup,
    plugin_name: &str,
    masters: &[String],
    own_index: u8,
    identities: &HashMap<(String, u32), u32>,
    lineage_names: &[String],
    raw_to_output: &HashMap<u32, u32>,
) -> Result<(), MergeError> {
    if matches!(group.group_type, 1 | 6 | 7 | 8 | 9 | 10) {
        let raw = u32::from_le_bytes(group.label);
        group.label = resolve_lineage_ref(
            raw,
            plugin_name,
            masters,
            own_index,
            identities,
            lineage_names,
            raw_to_output,
        )?
        .to_le_bytes();
    }
    Ok(())
}

fn repoint_lineage_record(
    record: &mut ParsedRecord,
    plugin_name: &str,
    masters: &[String],
    own_index: u8,
    identities: &HashMap<(String, u32), u32>,
    lineage_names: &[String],
    raw_to_output: &HashMap<u32, u32>,
    used_ids: &HashSet<u32>,
    schema: Option<&CompiledSchema>,
) -> Result<(), MergeError> {
    let signature = record.signature.to_string();
    let mut error = None;
    let mut rewrite = |subrecord_signature: &str, raw| match resolve_lineage_ref(
        raw,
        plugin_name,
        masters,
        own_index,
        identities,
        lineage_names,
        raw_to_output,
    ) {
        Ok(mapped) if mapped != raw => Some(mapped),
        // A dangling base-plugin ref left raw would name whichever later lineage record was flattened onto that free object id.
        Ok(_) if used_ids.contains(&raw)
            && resolve_lineage_ref_if_known(raw, plugin_name, masters, own_index, identities, lineage_names, raw_to_output)
                .is_none() =>
        {
            Some(0)
        }
        Ok(_) => None,
        Err(resolve_error) => {
            if error.is_none() {
                error = Some(MergeError::Load(format!(
                    "{signature}.{subrecord_signature} reference walk failed: {resolve_error}"
                )));
            }
            None
        }
    };
    if rewrite_merge_formids_in_subrecords(&signature, &mut record.subrecords, schema, &mut rewrite)
    {
        record.raw_payload = None;
    }
    error.map_or(Ok(()), Err)
}

fn resolve_lineage_ref(
    raw: u32,
    plugin_name: &str,
    masters: &[String],
    own_index: u8,
    identities: &HashMap<(String, u32), u32>,
    lineage_names: &[String],
    raw_to_output: &HashMap<u32, u32>,
) -> Result<u32, MergeError> {
    if raw == 0 || raw < 0x800 || raw >= 0xFF00_0000 {
        return Ok(raw);
    }
    if let Some(&output) = raw_to_output.get(&raw) {
        return Ok(output);
    }
    let source_index = (raw >> 24) as u8;
    let object_id = raw & 0x00FF_FFFF;
    let origin = if (source_index as usize) < masters.len() {
        masters[source_index as usize].to_lowercase()
    } else if source_index == own_index || source_index == 0xFF {
        plugin_name.to_string()
    } else if let Some(lineage_plugin) = lineage_names.get(source_index as usize) {
        lineage_plugin.clone()
    } else {
        return Ok(raw);
    };
    Ok(identities.get(&(origin, object_id)).copied().unwrap_or(raw))
}

const RECORD_FLAG_PARTIAL_FORM: u32 = 0x4000;

/// A partial form holds only what it adds, so the game keeps the earlier record. Taking it as the winner drops the rest: a cell
/// without DATA leaves its persistent refs with no parent cell (a CTD on the fast-travel autosave), and FO4 does not load a
/// partial form no master defines. `stack_location` adds up the ones of locations.
fn leaves_earlier_record(record: &ParsedRecord) -> bool {
    record.flags & RECORD_FLAG_PARTIAL_FORM != 0 && record.signature != "LCTN"
}

fn container_group_type(record: &ParsedRecord) -> Option<i32> {
    match record.signature.as_str() {
        "WRLD" => Some(1),
        "CELL" => Some(6),
        "DIAL" => Some(7),
        "QUST" => Some(10),
        _ => None,
    }
}

fn merge_top_group(output: &mut Vec<ParsedItem>, incoming: ParsedGroup) {
    if let Some(ParsedItem::Group(existing)) = output.iter_mut().find(|item| {
        matches!(item, ParsedItem::Group(group) if group.group_type == incoming.group_type && group.label == incoming.label)
    }) {
        existing.children.extend(incoming.children);
    } else {
        output.push(ParsedItem::Group(incoming));
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use esp_authoring_core::plugin_runtime::authoring::authoring_serialize::extract_skyrim_nvmi_form_ids;
    use esp_authoring_core::plugin_runtime::{
        ParsedSubrecord, editor_id_from_effective_subrecords, plugin_handle_close_native,
    };

    use super::*;
    use crate::merge_sources::test_util::{formid_sub, rec, write_test_plugin_items, write_test_plugin_with_masters};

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

    fn test_ids(slots: &[(String, u32)]) -> MergedIds {
        MergedIds::new("Merged.esm", 0x50_0000, "", slots).unwrap()
    }

    #[test]
    fn string_gmst_ids_are_collected_and_remapped() {
        let mut string = rec("GMST", 0xFE00_0372, "sVehicleObstructedCannotExit");
        string.subrecords.push(raw_subrecord("DATA", 660_u32.to_le_bytes().to_vec()));
        let mut int = rec("GMST", 0xFE00_0373, "uVehicleLimit");
        int.subrecords.push(raw_subrecord("DATA", 660_u32.to_le_bytes().to_vec()));
        let mut items = vec![ParsedItem::Record(string), ParsedItem::Record(int)];
        let mut ids = BTreeSet::new();
        collect_localized_string_ids(&items, None, &mut ids);
        assert_eq!(ids.into_iter().collect::<Vec<_>>(), [660]);
        remap_localized_string_ids(&mut items, None, &HashMap::from([(660, 70_001)]));
        let data = |i: usize| match &items[i] {
            ParsedItem::Record(r) => r.subrecords[1].data.to_vec(),
            _ => unreachable!(),
        };
        assert_eq!(data(0), 70_001_u32.to_le_bytes());
        assert_eq!(data(1), 660_u32.to_le_bytes(), "the integer setting is not a string id");
    }

    fn raw_subrecord(signature: &str, data: Vec<u8>) -> ParsedSubrecord {
        ParsedSubrecord {
            signature: signature.into(),
            data: Bytes::from(data),
            semantic_type: None,
        }
    }

    fn quest_with(game: &str, rows: &[(&str, Vec<u8>)]) -> (Vec<ParsedItem>, Arc<CompiledSchema>) {
        let mut quest = rec("QUST", 0x0003_6191, "MQ102");
        for (signature, data) in rows {
            quest.subrecords.push(raw_subrecord(signature, data.clone()));
        }
        (vec![ParsedItem::Record(quest)], compiled_schema_for_game_str(game).unwrap())
    }

    fn lstring_ids(items: &[ParsedItem], schema: &CompiledSchema) -> Vec<u32> {
        let mut ids = BTreeSet::new();
        collect_localized_string_ids(items, Some(schema), &mut ids);
        ids.into_iter().collect()
    }

    #[test]
    fn skyrim_quest_every_objective_text_is_an_lstring() {
        // Occurrence alone resolves the second objective's text to the later top-level zstring NNAM, so its ID is neither carried nor reserved.
        let objective = |index: u16, text_id: u32| {
            [
                ("QOBJ", index.to_le_bytes().to_vec()),
                ("FNAM", 0_u32.to_le_bytes().to_vec()),
                ("NNAM", text_id.to_le_bytes().to_vec()),
                ("QSTA", vec![0; 8]),
            ]
        };
        let mut rows = vec![
            ("FULL", 100_u32.to_le_bytes().to_vec()),
            ("INDX", vec![10, 0, 0, 0]),
            ("QSDT", vec![0]),
            ("CNAM", 101_u32.to_le_bytes().to_vec()),
        ];
        rows.extend(objective(10, 110));
        rows.extend(objective(20, 120));
        rows.extend(objective(30, 130));
        let (mut items, schema) = quest_with("skyrimse", &rows);
        assert_eq!(lstring_ids(&items, &schema), [100, 101, 110, 120, 130]);

        remap_localized_string_ids(&mut items, Some(&schema), &HashMap::from([(120, 9_120), (130, 9_130)]));
        let ParsedItem::Record(quest) = &items[0] else { unreachable!() };
        let objective_texts: Vec<u32> =
            subrecords(quest, "NNAM").into_iter().map(|data| u32_at(data, 0)).collect();
        assert_eq!(objective_texts, [110, 9_120, 9_130]);
    }

    fn skyrim_v12_nvnm(parent: u32, interior: bool, linked_navmesh: u32, door_ref: u32) -> Vec<u8> {
        let mut data = Vec::new();
        data.extend_from_slice(&12u32.to_le_bytes());
        data.extend_from_slice(&0u32.to_le_bytes());
        data.extend_from_slice(&(if interior { 0 } else { parent }).to_le_bytes());
        if interior {
            data.extend_from_slice(&parent.to_le_bytes());
        } else {
            data.extend_from_slice(&0i16.to_le_bytes());
            data.extend_from_slice(&0i16.to_le_bytes());
        }
        data.extend_from_slice(&0u32.to_le_bytes());
        data.extend_from_slice(&0u32.to_le_bytes());
        data.extend_from_slice(&1u32.to_le_bytes());
        data.extend_from_slice(&0u32.to_le_bytes());
        data.extend_from_slice(&linked_navmesh.to_le_bytes());
        data.extend_from_slice(&0i16.to_le_bytes());
        data.extend_from_slice(&1u32.to_le_bytes());
        data.extend_from_slice(&0i16.to_le_bytes());
        data.extend_from_slice(&[0; 4]);
        data.extend_from_slice(&door_ref.to_le_bytes());
        data.extend_from_slice(&0u32.to_le_bytes());
        data.extend_from_slice(&0u32.to_le_bytes());
        data
    }

    fn skyrim_v12_nvmi(
        navmesh: u32,
        parent: u32,
        interior: bool,
        linked_navmesh: u32,
        door_ref: u32,
    ) -> Vec<u8> {
        let mut data = Vec::new();
        data.extend_from_slice(&navmesh.to_le_bytes());
        data.extend_from_slice(&0u32.to_le_bytes());
        for value in [0.0f32; 4] {
            data.extend_from_slice(&value.to_le_bytes());
        }
        data.extend_from_slice(&1u32.to_le_bytes());
        data.extend_from_slice(&linked_navmesh.to_le_bytes());
        data.extend_from_slice(&0u32.to_le_bytes());
        data.extend_from_slice(&1u32.to_le_bytes());
        data.extend_from_slice(&0u32.to_le_bytes());
        data.extend_from_slice(&door_ref.to_le_bytes());
        data.push(u8::from(!interior));
        if !interior {
            for value in [0.0f32; 6] {
                data.extend_from_slice(&value.to_le_bytes());
            }
            data.extend_from_slice(&1u32.to_le_bytes());
            for vertex in [0u16, 1, 2] {
                data.extend_from_slice(&vertex.to_le_bytes());
            }
            data.extend_from_slice(&3u32.to_le_bytes());
            for value in [0.0f32; 9] {
                data.extend_from_slice(&value.to_le_bytes());
            }
        }
        data.extend_from_slice(&0u32.to_le_bytes());
        data.extend_from_slice(&(if interior { 0 } else { parent }).to_le_bytes());
        if interior {
            data.extend_from_slice(&parent.to_le_bytes());
        } else {
            data.extend_from_slice(&0i16.to_le_bytes());
            data.extend_from_slice(&0i16.to_le_bytes());
        }
        data
    }

    #[test]
    fn dlc_own_record_below_0x800_moves_out_of_the_hardcoded_range() {
        let tmp = tempfile::tempdir().unwrap();
        let base = write_test_plugin_with_masters(tmp.path(), "Base.esm", "fnv", Vec::new(), vec![rec("GLOB", 0x0007, "BaseLow")]);
        let dlc = write_test_plugin_with_masters(
            tmp.path(),
            "DLC.esm",
            "fnv",
            vec!["Base.esm".to_string()],
            vec![rec("GLOB", 0x0100_0002, "DlcLow")],
        );
        let handles = [
            super::super::load_no_py(base.to_str().unwrap(), Some("fnv")).unwrap(),
            super::super::load_no_py(dlc.to_str().unwrap(), Some("fnv")).unwrap(),
        ];
        let flattened = flatten_lineage(&handles, &mut test_ids(&[]), &[]).unwrap();
        assert_eq!(find_record(&flattened.tree, "BaseLow").unwrap().form_id, 0x0007);
        assert!(find_record(&flattened.tree, "DlcLow").unwrap().form_id >= 0x800);
        handles.into_iter().for_each(|handle| {
            plugin_handle_close_native(handle);
        });
    }

    #[test]
    fn starfield_small_master_ids_name_the_right_plugin() {
        let tmp = tempfile::tempdir().unwrap();
        let masters = |names: &[&str]| names.iter().map(|name| name.to_string()).collect::<Vec<_>>();
        let mut list = rec("FLST", 0xFE00_1801, "MoonJumperList");
        for target in [0xFE00_0812, 0x0100_0900, 0xFE00_1802, 0x0000_1234] {
            list.subrecords.push(formid_sub("LNAM", target));
        }
        let plugins = [
            write_test_plugin_with_masters(tmp.path(), "Starfield.esm", "starfield", Vec::new(), vec![rec("GLOB", 0x1234, "Base")]),
            write_test_plugin_with_masters(tmp.path(), "SFBGS004.esm", "starfield", masters(&["Starfield.esm"]), vec![rec("GLOB", 0xFE00_0812, "Rev8")]),
            write_test_plugin_with_masters(tmp.path(), "SFBGS00D.esm", "starfield", masters(&["Starfield.esm"]), vec![rec("GLOB", 0x0100_0900, "Audio")]),
            write_test_plugin_with_masters(
                tmp.path(),
                "SFBGS047.esm",
                "starfield",
                masters(&["Starfield.esm", "SFBGS004.esm", "SFBGS00D.esm"]),
                vec![list, rec("GLOB", 0xFE00_1802, "MoonJumper")],
            ),
        ];
        for small in [&plugins[1], &plugins[3]] {
            let mut bytes = source_vfs::read(small).unwrap();
            bytes[8..12].copy_from_slice(&(0x101_u32).to_le_bytes());
            std::fs::write(small, bytes).unwrap();
        }
        let handles = plugins.map(|path| super::super::load_no_py(path.to_str().unwrap(), Some("starfield")).unwrap());
        let flattened = flatten_lineage(&handles, &mut test_ids(&[]), &[]).unwrap();
        handles.into_iter().for_each(|handle| {
            plugin_handle_close_native(handle);
        });

        let id = |editor_id| find_record(&flattened.tree, editor_id).unwrap().form_id;
        let listed: Vec<u32> = subrecords(find_record(&flattened.tree, "MoonJumperList").unwrap(), "LNAM")
            .into_iter()
            .map(|data| u32_at(data, 0))
            .collect();
        assert_eq!(listed, [id("Rev8"), id("Audio"), id("MoonJumper"), id("Base")]);
        assert_eq!(flattened.source_ids.output_id("SFBGS047.esm", 0x802), Some(id("MoonJumper")));
        assert_eq!(flattened.source_ids.output_id("SFBGS004.esm", 0x812), Some(id("Rev8")));
    }

    fn flatten_fo3_lineage(slots: &[(String, u32)]) -> FlattenedLineage {
        let tmp = tempfile::tempdir().unwrap();
        let base = write_test_plugin_with_masters(
            tmp.path(),
            "Fallout3.esm",
            "fo3",
            Vec::new(),
            vec![rec("GLOB", 0x0000_0A6A, "BaseRecord")],
        );
        let anchorage = write_test_plugin_with_masters(
            tmp.path(),
            "Anchorage.esm",
            "fo3",
            vec!["Fallout3.esm".to_string()],
            vec![
                rec("GLOB", 0x0100_0802, "AnchorageFirst"),
                rec("GLOB", 0x0100_0803, "AnchorageOwn"),
                rec("GLOB", 0x0110_0000, "AnchorageWide"),
            ],
        );
        let pitt = write_test_plugin_with_masters(
            tmp.path(),
            "ThePitt.esm",
            "fo3",
            vec!["Fallout3.esm".to_string(), "Anchorage.esm".to_string()],
            vec![
                rec("GLOB", 0x0200_0001, "PittOwn"),
                rec("GLOB", 0x0100_0803, "AnchorageOwn"),
            ],
        );
        let handles = [base, anchorage, pitt]
            .map(|path| super::super::load_no_py(path.to_str().unwrap(), Some("fo3")).unwrap());
        let flattened = flatten_lineage(&handles, &mut test_ids(slots), &[]).unwrap();
        handles.into_iter().for_each(|handle| {
            plugin_handle_close_native(handle);
        });
        flattened
    }

    fn fo3_slots() -> Vec<(String, u32)> {
        vec![("anchorage.esm".to_string(), 0x50_0000), ("ThePitt.esm".to_string(), 0x60_0000)]
    }

    fn form_id(flattened: &FlattenedLineage, editor_id: &str) -> u32 {
        find_record(&flattened.tree, editor_id).unwrap().form_id
    }

    #[test]
    fn slotted_dlc_records_take_slot_ids_and_base_keeps_source_ids() {
        let flattened = flatten_fo3_lineage(&fo3_slots());
        assert_eq!(form_id(&flattened, "BaseRecord"), 0x000A6A);
        assert_eq!(form_id(&flattened, "AnchorageFirst"), 0x500802);
        assert_eq!(form_id(&flattened, "AnchorageOwn"), 0x500803, "ThePitt's override keeps Anchorage's id");
        assert_eq!(form_id(&flattened, "PittOwn"), 0x600001);
    }

    #[test]
    fn dlc_override_replaces_base_record_with_master_runtime_identity() {
        {
            let tmp = tempfile::tempdir().unwrap();
            let base = write_test_plugin_with_masters(
                tmp.path(),
                "Base.esm",
                "fnv",
                Vec::new(),
                vec![rec("GLOB", 0x1200, "OldTimeScale")],
            );
            let dlc = write_test_plugin_with_masters(
                tmp.path(),
                "DLC.esm",
                "fnv",
                vec!["Base.esm".to_string()],
                vec![rec("GLOB", 0x1200, "NewTimeScale")],
            );
            let handles = [
                super::super::load_no_py(base.to_str().unwrap(), Some("fnv")).unwrap(),
                super::super::load_no_py(dlc.to_str().unwrap(), Some("fnv")).unwrap(),
            ];
            let flattened = flatten_lineage(&handles, &mut test_ids(&[]), &[]).unwrap();
            assert_eq!(
                find_record(&flattened.tree, "NewTimeScale")
                    .unwrap()
                    .form_id,
                0x1200
            );
            assert!(find_record(&flattened.tree, "OldTimeScale").is_none());
            handles.into_iter().for_each(|handle| {
                plugin_handle_close_native(handle);
            });
        }
        {
            assert_eq!(
                source_identity_for_raw(
                    0x0100_1200,
                    "ThePitt.esm",
                    &["Other.esm".to_string(), "Fallout3.esm".to_string()],
                ),
                Some(FlattenedRuntimeParent {
                    source_plugin: "Fallout3.esm".to_string(),
                    source_form_id: 0x1200,
                })
            );
        }
    }

    #[test]
    fn partial_form_cell_override_keeps_the_base_cell_record() {
        let tmp = tempfile::tempdir().unwrap();
        let mut full = rec("CELL", 0x1200, "FullCell");
        full.subrecords.push(raw_sub("DATA", vec![1, 0]));
        let base = write_test_plugin_with_masters(tmp.path(), "Base.esm", "fnv", Vec::new(), vec![full]);
        let mut partial = rec("CELL", 0x1200, "PartialCell");
        partial.flags = RECORD_FLAG_PARTIAL_FORM;
        let dlc = write_test_plugin_with_masters(tmp.path(), "DLC.esm", "fnv", vec!["Base.esm".to_string()], vec![partial]);
        let handles = [base, dlc].map(|path| super::super::load_no_py(path.to_str().unwrap(), Some("fnv")).unwrap());
        let flattened = flatten_lineage(&handles, &mut test_ids(&[]), &[]).unwrap();
        handles.into_iter().for_each(|handle| {
            plugin_handle_close_native(handle);
        });

        let cell = find_record(&flattened.tree, "FullCell").expect("base cell kept");
        assert_eq!(cell.form_id, 0x1200);
        assert_eq!(subrecords(cell, "DATA"), [&[1u8, 0][..]]);
        assert!(find_record(&flattened.tree, "PartialCell").is_none());
    }

    #[test]
    fn a_reference_moves_to_the_cell_group_of_its_last_override() {
        let group = |label: u32, group_type, children| {
            ParsedItem::Group(ParsedGroup { label: label.to_le_bytes(), group_type, tail: vec![0; 8].into(), children })
        };
        let refr = |id, flags| {
            let mut record = rec("REFR", id, "");
            record.flags = flags;
            ParsedItem::Record(record)
        };
        let cell = |id, sections| [ParsedItem::Record(rec("CELL", id, "Cell")), group(id, 6, sections)];
        let cells = |list: Vec<[ParsedItem; 2]>| {
            let block = group(0, 2, vec![group(0, 3, list.into_iter().flatten().collect())]);
            vec![group(u32::from_le_bytes(*b"CELL"), 0, vec![block])]
        };
        let tmp = tempfile::tempdir().unwrap();
        let base = write_test_plugin_items(tmp.path(), "Base.esm", "fnv", Vec::new(), cells(vec![
            cell(0x1200, vec![group(0x1200, 9, vec![refr(0x1301, 0), refr(0x1302, 0), refr(0x1303, 0)])]),
            cell(0x1201, vec![group(0x1201, 8, vec![refr(0x1304, 0x400)])]),
        ]));
        let dlc = write_test_plugin_items(tmp.path(), "DLC.esm", "fnv", vec!["Base.esm".to_string()], cells(vec![
            cell(0x1200, vec![group(0x1200, 8, vec![refr(0x1301, 0x400)]), group(0x1200, 9, vec![refr(0x1303, 0x20), refr(0x1304, 0)])]),
        ]));
        let handles = [base, dlc].map(|path| super::super::load_no_py(path.to_str().unwrap(), Some("fnv")).unwrap());
        let flattened = flatten_lineage(&handles, &mut test_ids(&[]), &[]).unwrap();
        handles.into_iter().for_each(|handle| {
            plugin_handle_close_native(handle);
        });

        fn placed(items: &[ParsedItem], section: Option<CellSection>, out: &mut Vec<(u32, u32, CellSection)>) {
            for item in items {
                match item {
                    ParsedItem::Record(record) => out.extend(section.map(|section| (record.form_id, record.flags, section))),
                    ParsedItem::Group(group) => placed(&group.children, cell_section(group), out),
                }
            }
        }
        let mut found = Vec::new();
        placed(&flattened.tree, None, &mut found);
        found.sort_unstable();
        assert_eq!(found, [
            (0x1301, 0x400, (0x1200, 8)), (0x1302, 0, (0x1200, 9)), (0x1303, 0x20, (0x1200, 9)), (0x1304, 0, (0x1200, 9)),
        ]);
    }

    #[test]
    fn a_cell_has_one_group_of_each_kind_and_one_ground() {
        let group = |group_type, children| {
            ParsedItem::Group(ParsedGroup { label: 0x1200u32.to_le_bytes(), group_type, tail: vec![0; 8].into(), children })
        };
        let records = |list: &[(&str, u32)]| list.iter().map(|&(sig, id)| ParsedItem::Record(rec(sig, id, ""))).collect::<Vec<_>>();
        let mut items = vec![group(6, vec![
            group(9, records(&[("LAND", 1), ("REFR", 2)])),
            group(8, records(&[("REFR", 3)])),
            group(9, records(&[("LAND", 4), ("REFR", 5)])),
        ])];
        join_split_groups(&mut items);
        let ParsedItem::Group(cell) = &items[0] else { panic!("the cell group is gone") };
        let sections: Vec<_> = cell.children.iter().map(|item| match item {
            ParsedItem::Group(section) => (section.group_type, section.children.iter().map(|item| match item {
                ParsedItem::Record(record) => record.form_id,
                ParsedItem::Group(_) => 0,
            }).collect::<Vec<_>>()),
            ParsedItem::Record(record) => (-1, vec![record.form_id]),
        }).collect();
        assert_eq!(sections, [(8, vec![3]), (9, vec![2, 4, 5])]);
    }

    #[test]
    fn location_overrides_add_to_the_lists_of_the_plugins_before_them() {
        let row = |words: &[u32]| words.iter().flat_map(|word| word.to_le_bytes()).collect::<Vec<u8>>();
        let location = |flags: u32, subs: Vec<(&str, Vec<u8>)>| {
            let mut record = rec("LCTN", 0x1200, "City");
            record.flags = flags;
            record.subrecords.extend(subs.into_iter().map(|(signature, data)| raw_sub(signature, data)));
            record
        };
        let base = location(0, vec![("LCPR", row(&[0x10, 0x20, 1])), ("LCEP", row(&[0x11, 0x14, 0])), ("LCEC", row(&[0x20, 1])), ("PNAM", row(&[0x30]))]);
        let full = location(0, vec![("ACEP", row(&[0x12, 0x14, 0, 0x11, 0x14, 2])), ("ACEC", row(&[0x20, 2])), ("PNAM", row(&[0x31]))]);
        let partial = location(RECORD_FLAG_PARTIAL_FORM, vec![("ACPR", row(&[0x13, 0x20, 3]))]);
        let merged = stack_location(&stack_location(&base, &full, false), &partial, false);

        assert_eq!(merged.flags, 0);
        let subs: Vec<_> = merged.subrecords[1..].iter().map(|sub| (sub.signature.as_str(), sub.data.to_vec())).collect();
        assert_eq!(
            subs,
            [
                ("LCPR", row(&[0x10, 0x20, 1, 0x13, 0x20, 3])),
                ("LCEP", row(&[0x11, 0x14, 2, 0x12, 0x14, 0])),
                ("LCEC", row(&[0x20, 1])),
                ("LCEC", row(&[0x20, 2])),
                ("PNAM", row(&[0x31])),
            ]
        );
    }

    #[test]
    fn colliding_dlc_record_is_reallocated_and_repointed() {
        let tmp = tempfile::tempdir().unwrap();
        let base = write_test_plugin_with_masters(
            tmp.path(),
            "Base.esm",
            "fnv",
            Vec::new(),
            vec![rec("GLOB", 0x1200, "BaseRecord")],
        );
        let mut referring = rec("ACTI", 0x0100_1300, "ReferringRecord");
        referring.subrecords.push(formid_sub("SCRI", 0x0100_1200));
        let dlc = write_test_plugin_with_masters(
            tmp.path(),
            "DLC.esm",
            "fnv",
            vec!["Base.esm".to_string()],
            vec![rec("SCPT", 0x0100_1200, "DlcRecord"), referring],
        );
        let handles = [
            super::super::load_no_py(base.to_str().unwrap(), Some("fnv")).unwrap(),
            super::super::load_no_py(dlc.to_str().unwrap(), Some("fnv")).unwrap(),
        ];
        let flattened = flatten_lineage(&handles, &mut test_ids(&[]), &[]).unwrap();
        let allocated = find_record(&flattened.tree, "DlcRecord").unwrap().form_id;
        assert_ne!(allocated, 0x1200);
        let referring = find_record(&flattened.tree, "ReferringRecord").unwrap();
        let scri = referring
            .subrecords
            .iter()
            .find(|subrecord| subrecord.signature.as_str() == "SCRI")
            .unwrap();
        assert_eq!(
            u32::from_le_bytes(scri.data[0..4].try_into().unwrap()),
            allocated
        );
        handles.into_iter().for_each(|handle| {
            plugin_handle_close_native(handle);
        });
    }

    fn raw_sub(signature: &str, data: Vec<u8>) -> ParsedSubrecord {
        ParsedSubrecord { signature: signature.into(), data: data.into(), semantic_type: None }
    }

    fn zstring_sub(signature: &str, text: &str) -> ParsedSubrecord {
        raw_sub(signature, [text.as_bytes(), &[0]].concat())
    }

    fn leveled_row(item: u32) -> ParsedSubrecord {
        let mut row = vec![1, 0, 0, 0];
        row.extend(item.to_le_bytes());
        row.extend([1, 0, 0, 0]);
        raw_sub("LVLO", row)
    }

    fn subrecords<'a>(record: &'a ParsedRecord, signature: &str) -> Vec<&'a [u8]> {
        record.subrecords.iter().filter(|sub| sub.signature == signature).map(|sub| &sub.data[..]).collect()
    }

    fn u32_at(data: &[u8], offset: usize) -> u32 {
        u32::from_le_bytes(data[offset..offset + 4].try_into().unwrap())
    }

    const ORIGINAL_WEAPON: u32 = 0x4000;
    const ORIGINAL_MOD: u32 = 0x4100;
    const VARIANT_WEAPON: u32 = 0x0900;
    const VARIANT_MOD: u32 = 0x0A00;

    fn variant_swaps() -> Vec<(String, u32, String, u32)> {
        vec![
            ("GRA.esm".to_string(), VARIANT_WEAPON, "Base.esm".to_string(), ORIGINAL_WEAPON),
            ("GRA.esm".to_string(), VARIANT_MOD, "Base.esm".to_string(), ORIGINAL_MOD),
        ]
    }

    fn flatten_variant_lineage(swaps: &[(String, u32, String, u32)]) -> Result<FlattenedLineage, MergeError> {
        let tmp = tempfile::tempdir().unwrap();
        let mut weapon = rec("WEAP", ORIGINAL_WEAPON, "WeapOriginal");
        weapon.subrecords.extend([
            raw_sub("OBND", vec![1; 12]),
            zstring_sub("FULL", "Original Name"),
            zstring_sub("MODL", "original.nif"),
        ]);
        let mut weapon_mod = rec("IMOD", ORIGINAL_MOD, "ModOriginal");
        weapon_mod.subrecords.push(zstring_sub("FULL", "Original Mod"));
        let mut holds_original = rec("FLST", 0x5000, "ListHoldingOriginal");
        holds_original.subrecords.push(formid_sub("LNAM", ORIGINAL_WEAPON));
        let base = write_test_plugin_with_masters(
            tmp.path(),
            "Base.esm",
            "fnv",
            Vec::new(),
            vec![weapon, weapon_mod, holds_original, rec("FLST", 0x5001, "ListWithoutOriginal")],
        );

        let mut variant = rec("WEAP", 0x0100_0000 | VARIANT_WEAPON, "WeapVariantCustom");
        variant.subrecords.extend([
            raw_sub("OBND", vec![0; 12]),
            zstring_sub("FULL", "Variant (GRA)"),
            zstring_sub("MODL", "variant.nif"),
            formid_sub("WMI1", 0x0100_0000 | VARIANT_MOD),
        ]);
        let mut variant_mod = rec("IMOD", 0x0100_0000 | VARIANT_MOD, "ModVariant");
        variant_mod.subrecords.push(zstring_sub("FULL", "Variant Mod"));
        let mut both = rec("FLST", 0x0100_0B00, "ListWithBoth");
        both.subrecords.extend([
            formid_sub("LNAM", 0x0100_0000 | VARIANT_WEAPON),
            formid_sub("LNAM", ORIGINAL_WEAPON),
            formid_sub("LNAM", 0x0100_0000 | VARIANT_WEAPON),
        ]);
        let mut leveled = rec("LVLI", 0x0100_0C00, "LeveledVariant");
        leveled.subrecords.extend([
            leveled_row(0x0100_0000 | VARIANT_WEAPON),
            leveled_row(ORIGINAL_WEAPON),
            leveled_row(0x0100_0000 | VARIANT_MOD),
        ]);
        let mut script = rec("SCPT", 0x0100_0D00, "ScriptVariant");
        script.subrecords.push(raw_sub(
            "SCTX",
            b"ScriptName ScriptVariant\r\nBegin GameMode\r\n\tAddFormToFormList ListHoldingOriginal WeapVariantCustom\r\n\tAddFormToFormList ListWithoutOriginal WEAPVARIANTCUSTOM\r\n\tif player.GetItemCount WeapVariantCustom > 0\r\n\t; WeapVariantCustom stays in comments\r\n\tendif\r\n\tset x to WeapVariantCustomX\r\nEnd\r\n".to_vec(),
        ));
        let gra = write_test_plugin_with_masters(
            tmp.path(),
            "GRA.esm",
            "fnv",
            vec!["Base.esm".to_string()],
            vec![variant, variant_mod, both, leveled, script],
        );
        let handles = [
            super::super::load_no_py(base.to_str().unwrap(), Some("fnv")).unwrap(),
            super::super::load_no_py(gra.to_str().unwrap(), Some("fnv")).unwrap(),
        ];
        let flattened = flatten_lineage(&handles, &mut test_ids(&[]), swaps);
        handles.into_iter().for_each(|handle| {
            plugin_handle_close_native(handle);
        });
        flattened
    }

    #[test]
    fn variant_swap_folds_the_variant_onto_the_original_record() {
        let flattened = flatten_variant_lineage(&variant_swaps()).unwrap();
        assert!(find_record(&flattened.tree, "WeapVariantCustom").is_none());
        assert!(find_record(&flattened.tree, "ModVariant").is_none());

        let weapon = find_record(&flattened.tree, "WeapOriginal").unwrap();
        assert_eq!(weapon.form_id, ORIGINAL_WEAPON);
        assert_eq!(subrecords(weapon, "FULL"), [b"Original Name\0".as_slice()]);
        assert_eq!(subrecords(weapon, "OBND"), [[1u8; 12].as_slice()]);
        assert_eq!(subrecords(weapon, "MODL"), [b"variant.nif\0".as_slice()]);
        assert_eq!(u32_at(subrecords(weapon, "WMI1")[0], 0), ORIGINAL_MOD, "the variant's mod names the original mod");

        let weapon_mod = find_record(&flattened.tree, "ModOriginal").unwrap();
        assert_eq!(weapon_mod.form_id, ORIGINAL_MOD);
        assert_eq!(subrecords(weapon_mod, "FULL"), [b"Original Mod\0".as_slice()]);
        assert_eq!(flattened.source_ids.output_id("GRA.esm", VARIANT_WEAPON), Some(ORIGINAL_WEAPON));
        assert_eq!(flattened.source_ids.output_id("GRA.esm", VARIANT_MOD), Some(ORIGINAL_MOD));
    }

    #[test]
    fn variant_swap_leaves_lists_with_one_entry_per_record() {
        let flattened = flatten_variant_lineage(&variant_swaps()).unwrap();
        let both = find_record(&flattened.tree, "ListWithBoth").unwrap();
        let members: Vec<u32> = subrecords(both, "LNAM").iter().map(|data| u32_at(data, 0)).collect();
        assert_eq!(members, [ORIGINAL_WEAPON]);

        let leveled = find_record(&flattened.tree, "LeveledVariant").unwrap();
        let items: Vec<u32> = subrecords(leveled, "LVLO").iter().map(|data| u32_at(data, 4)).collect();
        assert_eq!(items, [ORIGINAL_WEAPON, ORIGINAL_MOD]);
    }

    #[test]
    fn variant_swap_rewrites_script_names_and_drops_adds_the_list_already_holds() {
        let flattened = flatten_variant_lineage(&variant_swaps()).unwrap();
        let script = find_record(&flattened.tree, "ScriptVariant").unwrap();
        let text = String::from_utf8(subrecords(script, "SCTX")[0].to_vec()).unwrap();
        assert_eq!(
            text,
            "ScriptName ScriptVariant\r\nBegin GameMode\r\n; \tAddFormToFormList ListHoldingOriginal WeapVariantCustom\r\n\tAddFormToFormList ListWithoutOriginal WeapOriginal\r\n\tif player.GetItemCount WeapOriginal > 0\r\n\t; WeapVariantCustom stays in comments\r\n\tendif\r\n\tset x to WeapVariantCustomX\r\nEnd\r\n"
        );
    }

    #[test]
    fn variant_swap_whose_original_is_missing_is_a_hard_failure() {
        let swaps = vec![("GRA.esm".to_string(), VARIANT_WEAPON, "Base.esm".to_string(), 0x7777)];
        let error = flatten_variant_lineage(&swaps).err().expect("missing original fails");
        assert!(error.to_string().contains("which the lineage lacks"), "{error}");
    }

    #[test]
    fn dangling_base_ref_does_not_alias_a_dlc_record_on_its_free_id() {
        let tmp = tempfile::tempdir().unwrap();
        let mut dangling = rec("ACTI", 0x1300, "DanglingReferrer");
        dangling.subrecords.push(formid_sub("SCRI", 0x0050_0200));
        let mut kept = rec("ACTI", 0x1301, "KeptReferrer");
        kept.subrecords.push(formid_sub("SCRI", 0x1250));
        let base = write_test_plugin_with_masters(
            tmp.path(),
            "Base.esm",
            "fnv",
            Vec::new(),
            vec![rec("SCPT", 0x1250, "BaseScript"), dangling, kept],
        );
        let dlc = write_test_plugin_with_masters(
            tmp.path(),
            "DLC.esm",
            "fnv",
            vec!["Base.esm".to_string()],
            vec![rec("SCPT", 0x0100_1200, "DlcRecord")],
        );
        let handles = [
            super::super::load_no_py(base.to_str().unwrap(), Some("fnv")).unwrap(),
            super::super::load_no_py(dlc.to_str().unwrap(), Some("fnv")).unwrap(),
        ];
        let flattened = flatten_lineage(&handles, &mut test_ids(&[]), &[]).unwrap();
        assert_eq!(find_record(&flattened.tree, "DlcRecord").unwrap().form_id, 0x50_0200, "its block is the band's first");
        let scri = |editor_id: &str| {
            let record = find_record(&flattened.tree, editor_id).unwrap();
            let sub = record.subrecords.iter().find(|s| s.signature.as_str() == "SCRI").unwrap();
            u32::from_le_bytes(sub.data[0..4].try_into().unwrap())
        };
        assert_eq!(scri("DanglingReferrer"), 0);
        assert_eq!(scri("KeptReferrer"), 0x1250);
        handles.into_iter().for_each(|handle| {
            plugin_handle_close_native(handle);
        });
    }

    #[test]
    fn skyrim_v12_navmesh_formids_follow_colliding_dlc_reallocation() {
        let tmp = tempfile::tempdir().unwrap();
        let base = write_test_plugin_with_masters(
            tmp.path(),
            "Skyrim.esm",
            "skyrimse",
            Vec::new(),
            (0x1200..=0x1700)
                .step_by(0x100)
                .map(|form_id| rec("GLOB", form_id, &format!("Base{form_id:04X}")))
                .collect(),
        );

        let source_nav_a = 0x0100_1200;
        let source_nav_b = 0x0100_1300;
        let source_cell = 0x0100_1400;
        let source_door = 0x0100_1500;
        let source_world = 0x0100_1600;
        let mut nav_a = rec("NAVM", source_nav_a, "DlcNavA");
        nav_a.subrecords.push(raw_subrecord(
            "NVNM",
            skyrim_v12_nvnm(source_world, false, source_nav_b, source_door),
        ));
        let mut nav_b = rec("NAVM", source_nav_b, "DlcNavB");
        nav_b.subrecords.push(raw_subrecord(
            "NVNM",
            skyrim_v12_nvnm(source_cell, true, source_nav_a, source_door),
        ));
        let mut navi = rec("NAVI", 0x0100_1700, "DlcNavi");
        navi.subrecords
            .push(raw_subrecord("NVER", 12u32.to_le_bytes().to_vec()));
        navi.subrecords.push(raw_subrecord(
            "NVMI",
            skyrim_v12_nvmi(source_nav_a, source_world, false, source_nav_b, source_door),
        ));
        navi.subrecords.push(raw_subrecord(
            "NVMI",
            skyrim_v12_nvmi(source_nav_b, source_cell, true, source_nav_a, source_door),
        ));
        let dlc = write_test_plugin_with_masters(
            tmp.path(),
            "Dawnguard.esm",
            "skyrimse",
            vec!["Skyrim.esm".to_string()],
            vec![
                nav_a,
                nav_b,
                rec("CELL", source_cell, "DlcCell"),
                rec("REFR", source_door, "DlcDoor"),
                rec("WRLD", source_world, "DlcWorld"),
                navi,
            ],
        );
        let handles = [
            super::super::load_no_py(base.to_str().unwrap(), Some("skyrimse")).unwrap(),
            super::super::load_no_py(dlc.to_str().unwrap(), Some("skyrimse")).unwrap(),
        ];

        let flattened = flatten_lineage(&handles, &mut test_ids(&[]), &[]).unwrap();
        let nav_a = find_record(&flattened.tree, "DlcNavA").unwrap();
        let nav_b = find_record(&flattened.tree, "DlcNavB").unwrap();
        let cell = find_record(&flattened.tree, "DlcCell").unwrap().form_id;
        let door = find_record(&flattened.tree, "DlcDoor").unwrap().form_id;
        let world = find_record(&flattened.tree, "DlcWorld").unwrap().form_id;
        assert_ne!(nav_a.form_id, source_nav_a);
        assert_ne!(nav_b.form_id, source_nav_b);
        assert_ne!(cell, source_cell);
        assert_ne!(door, source_door);
        assert_ne!(world, source_world);

        let nav_a_nvnm = nav_a
            .subrecords
            .iter()
            .find(|subrecord| subrecord.signature.as_str() == "NVNM")
            .unwrap();
        assert_eq!(
            u32::from_le_bytes(nav_a_nvnm.data[8..12].try_into().unwrap()),
            world
        );
        assert_eq!(
            u32::from_le_bytes(nav_a_nvnm.data[32..36].try_into().unwrap()),
            nav_b.form_id
        );
        assert_eq!(
            u32::from_le_bytes(nav_a_nvnm.data[48..52].try_into().unwrap()),
            door
        );
        let nav_b_nvnm = nav_b
            .subrecords
            .iter()
            .find(|subrecord| subrecord.signature.as_str() == "NVNM")
            .unwrap();
        assert_eq!(
            u32::from_le_bytes(nav_b_nvnm.data[12..16].try_into().unwrap()),
            cell
        );
        assert_eq!(
            u32::from_le_bytes(nav_b_nvnm.data[32..36].try_into().unwrap()),
            nav_a.form_id
        );
        assert_eq!(
            u32::from_le_bytes(nav_b_nvnm.data[48..52].try_into().unwrap()),
            door
        );

        let navi = find_record(&flattened.tree, "DlcNavi").unwrap();
        let nvmis = navi
            .subrecords
            .iter()
            .filter(|subrecord| subrecord.signature.as_str() == "NVMI")
            .collect::<Vec<_>>();
        let mut exterior_refs = Vec::new();
        extract_skyrim_nvmi_form_ids(&nvmis[0].data, &mut exterior_refs);
        assert_eq!(
            exterior_refs,
            vec![nav_a.form_id, nav_b.form_id, door, world]
        );
        let mut interior_refs = Vec::new();
        extract_skyrim_nvmi_form_ids(&nvmis[1].data, &mut interior_refs);
        assert_eq!(
            interior_refs,
            vec![nav_b.form_id, nav_a.form_id, door, cell]
        );

        handles.into_iter().for_each(|handle| {
            plugin_handle_close_native(handle);
        });
    }

    #[test]
    fn unknown_master_is_hard_failure() {
        let tmp = tempfile::tempdir().unwrap();
        let dlc = write_test_plugin_with_masters(
            tmp.path(),
            "DLC.esm",
            "fnv",
            vec!["Missing.esm".to_string()],
            vec![rec("GLOB", 0x0100_1200, "Record")],
        );
        let handle = super::super::load_no_py(dlc.to_str().unwrap(), Some("fnv")).unwrap();
        assert!(matches!(
            flatten_lineage(&[handle], &mut test_ids(&[]), &[]),
            Err(MergeError::UnknownMaster(_))
        ));
        plugin_handle_close_native(handle);
    }

    #[test]
    fn primary_lineage_preserves_invalid_high_byte_and_low_object_ids() {
        {
            let tmp = tempfile::tempdir().unwrap();
            let mut region = rec("REGN", 0x16B8FE, "AudioINCMountain");
            region.subrecords.push(formid_sub("RDSI", 0x0102_76B2));
            let primary = write_test_plugin_with_masters(
                tmp.path(),
                "FalloutNV.esm",
                "fnv",
                Vec::new(),
                vec![region],
            );
            let handle = super::super::load_no_py(primary.to_str().unwrap(), Some("fnv")).unwrap();
            let flattened = flatten_lineage(&[handle], &mut test_ids(&[]), &[]).unwrap();
            let region = find_record(&flattened.tree, "AudioINCMountain").unwrap();
            let rdsi = region
                .subrecords
                .iter()
                .find(|subrecord| subrecord.signature.as_str() == "RDSI")
                .unwrap();
            assert_eq!(
                u32::from_le_bytes(rdsi.data[0..4].try_into().unwrap()),
                0x0102_76B2
            );
            plugin_handle_close_native(handle);
        }
        {
            let tmp = tempfile::tempdir().unwrap();
            let primary = write_test_plugin_with_masters(
                tmp.path(),
                "FalloutNV.esm",
                "fnv",
                Vec::new(),
                vec![rec("GLOB", 0x0005EF, "LowVanillaRecord")],
            );
            let handle = super::super::load_no_py(primary.to_str().unwrap(), Some("fnv")).unwrap();
            let flattened = flatten_lineage(&[handle], &mut test_ids(&[]), &[]).unwrap();
            assert_eq!(
                find_record(&flattened.tree, "LowVanillaRecord")
                    .unwrap()
                    .form_id,
                0x0005EF
            );
            plugin_handle_close_native(handle);
        }
    }

    #[test]
    fn dlc_namespace_injection_and_high_header_records_are_owned() {
        {
            let tmp = tempfile::tempdir().unwrap();
            let base = write_test_plugin_with_masters(
                tmp.path(),
                "FalloutNV.esm",
                "fnv",
                Vec::new(),
                vec![rec("GLOB", 0x1200, "BaseRecord")],
            );
            let dlc = write_test_plugin_with_masters(
                tmp.path(),
                "LonesomeRoad.esm",
                "fnv",
                vec!["FalloutNV.esm".to_string()],
                vec![rec("AVIF", 0x000005EF, "AVVariable04")],
            );
            let handles = [
                super::super::load_no_py(base.to_str().unwrap(), Some("fnv")).unwrap(),
                super::super::load_no_py(dlc.to_str().unwrap(), Some("fnv")).unwrap(),
            ];
            let flattened = flatten_lineage(&handles, &mut test_ids(&[]), &[]).unwrap();
            assert_eq!(
                find_record(&flattened.tree, "AVVariable04")
                    .unwrap()
                    .form_id,
                0x000005EF
            );
            handles.into_iter().for_each(|handle| {
                plugin_handle_close_native(handle);
            });
        }
        {
            let tmp = tempfile::tempdir().unwrap();
            let base = write_test_plugin_with_masters(
                tmp.path(),
                "FalloutNV.esm",
                "fnv",
                Vec::new(),
                vec![rec("GLOB", 0x1200, "BaseRecord")],
            );
            let dlc = write_test_plugin_with_masters(
                tmp.path(),
                "GunRunnersArsenal.esm",
                "fnv",
                vec!["FalloutNV.esm".to_string()],
                vec![rec("REFR", 0x02000801, "GRAOwnedRef")],
            );
            let handles = [
                super::super::load_no_py(base.to_str().unwrap(), Some("fnv")).unwrap(),
                super::super::load_no_py(dlc.to_str().unwrap(), Some("fnv")).unwrap(),
            ];
            let flattened = flatten_lineage(&handles, &mut test_ids(&[]), &[]).unwrap();
            let output_form_id = find_record(&flattened.tree, "GRAOwnedRef").unwrap().form_id;
            assert_eq!(output_form_id, 0x0050_0801);
            let origin = flattened
                .runtime_origins
                .get(&output_form_id)
                .expect("plugin-owned runtime record must keep provenance");
            assert_eq!(origin.source_plugin, "GunRunnersArsenal.esm");
            assert_eq!(origin.source_form_id, 0x00000801);
            handles.into_iter().for_each(|handle| {
                plugin_handle_close_native(handle);
            });
        }
    }

    fn editor_ids(items: &[ParsedItem], ids: &mut BTreeMap<String, u32>) {
        for item in items {
            match item {
                ParsedItem::Record(record) => {
                    ids.insert(editor_id_from_effective_subrecords(&record.subrecords).to_string(), record.form_id);
                }
                ParsedItem::Group(group) => editor_ids(&group.children, ids),
            }
        }
    }

    /// Base.esm, DLCA.esm unless `without_a`, then DLCB.esm, merged over `registry`: each record's output id by EditorID, and the next registry.
    fn merge_dlcs(base: Vec<ParsedRecord>, without_a: bool, registry: &str) -> Result<(BTreeMap<String, u32>, String), MergeError> {
        let tmp = tempfile::tempdir().unwrap();
        let masters = vec!["Base.esm".to_string()];
        let mut paths = vec![write_test_plugin_with_masters(tmp.path(), "Base.esm", "fnv", Vec::new(), base)];
        if !without_a {
            let records = vec![rec("GLOB", 0x0100_0800, "AOne"), rec("GLOB", 0x0100_2000, "ATwo")];
            paths.push(write_test_plugin_with_masters(tmp.path(), "DLCA.esm", "fnv", masters.clone(), records));
        }
        let records = vec![rec("GLOB", 0x0100_0800, "BOne"), rec("GLOB", 0x0100_1200, "BTwo"), rec("GLOB", 0x0000_1200, "BaseOverride")];
        paths.push(write_test_plugin_with_masters(tmp.path(), "DLCB.esm", "fnv", masters, records));
        let handles: Vec<u64> = paths.iter().map(|path| super::super::load_no_py(path.to_str().unwrap(), Some("fnv")).unwrap()).collect();
        let mut merged_ids = MergedIds::new("Merged.esm", 0x50_0000, registry, &[]).unwrap();
        let flattened = flatten_lineage(&handles, &mut merged_ids, &[]);
        handles.into_iter().for_each(|handle| {
            plugin_handle_close_native(handle);
        });
        let mut ids = BTreeMap::new();
        editor_ids(&flattened?.tree, &mut ids);
        Ok((ids, merged_ids.next_registry_text()))
    }

    fn base_records() -> Vec<ParsedRecord> {
        vec![rec("GLOB", 0x1200, "BaseOld")]
    }

    #[test]
    fn two_runs_give_every_record_the_same_id_and_the_same_registry() {
        let first = merge_dlcs(base_records(), false, "").unwrap();
        assert_eq!(first, merge_dlcs(base_records(), false, "").unwrap());
        let ids = &first.0;
        assert_eq!(ids["BaseOverride"], 0x1200, "DLCB's override replaces BaseOld at its id");
        assert_eq!((ids["AOne"], ids["ATwo"]), (0x50_0800, 0x50_1000));
        assert_eq!((ids["BOne"], ids["BTwo"]), (0x50_2800, 0x50_3200));
    }

    #[test]
    fn a_missing_dlc_leaves_its_blocks_unused_and_moves_nobody() {
        let (full, registry) = merge_dlcs(base_records(), false, "").unwrap();
        let (without_a, next) = merge_dlcs(base_records(), true, &registry).unwrap();
        assert!(!without_a.contains_key("AOne"));
        for editor_id in ["BaseOverride", "BOne", "BTwo"] {
            assert_eq!(without_a[editor_id], full[editor_id], "{editor_id}");
        }
        assert_eq!(next, registry, "DLCA's retired blocks stay in the registry");
    }

    #[test]
    fn a_base_record_added_ahead_of_dlc_records_moves_none_of_them() {
        let (before, registry) = merge_dlcs(base_records(), false, "").unwrap();
        // The update adds records at 0x800 and 0x2000: the ids DLCA's records kept under the old allocator.
        let grown = [base_records(), vec![rec("GLOB", 0x0800, "BaseNew"), rec("GLOB", 0x2000, "BaseNewer")]].concat();
        let (after, next) = merge_dlcs(grown, false, &registry).unwrap();
        assert_eq!((after["BaseNew"], after["BaseNewer"]), (0x0800, 0x2000));
        for (editor_id, id) in &before {
            assert_eq!(after[editor_id], *id, "{editor_id}");
        }
        assert_eq!(next, registry);
    }

    #[test]
    fn a_base_record_in_the_merged_band_stops_the_merge() {
        let (_, registry) = merge_dlcs(base_records(), false, "").unwrap();
        let grown = [base_records(), vec![rec("GLOB", 0x50_0800, "BaseInBand")]].concat();
        let error = merge_dlcs(grown, false, &registry).unwrap_err();
        assert!(matches!(error, MergeError::MergedIds(_)), "{error}");
        assert!(error.to_string().contains("grew into"), "{error}");
    }
}

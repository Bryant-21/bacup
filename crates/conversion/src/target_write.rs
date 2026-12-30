//! Schema-driven target-handle encoder: encodes a typed `Record` to raw `ParsedRecord` bytes and inserts it into
//! a plugin handle. `add_record_native` is the entry point and inverts `read_record` in `source_read.rs`.

use conv_legacy_model::errors::WriteError;
use conv_legacy_model::record::{FieldEntry, FieldValue, Record};
use conv_legacy_model::schema::AuthoringSchema;
use conv_legacy_model::sym::StringInterner;
use conv_legacy_model::target_normalize::{TargetRecordNormalization, TargetRecordNormalizer};
use bytes::Bytes;
use esp_authoring_core::nvnm::{parse_nvnm, write_nvnm};
use esp_authoring_core::plugin_runtime::authoring::authoring_serialize::codec_accepts_payload_length;
use esp_authoring_core::plugin_runtime::{
    COMPRESSED_RECORD_FLAG, LocalizedStringsState, NativePluginSlot, ParsedGroup, ParsedItem,
    ParsedRecord, ParsedSubrecord, QuestChildInsertIndex, TopicChildInsertIndex,
};
use esp_authoring_core::plugin_runtime::WriteEffect;
pub use conv_world::navi::finalize::NavmeshFinalizeStats;
use conv_world::navi::finalize::finalize_navmesh_links_with_stats;
use esp_authoring_core::plugin_runtime::{
    build_quest_child_insert_index, build_topic_child_insert_index, insert_parsed_record_in_slot,
    insert_parsed_record_in_slot_indexed,
    
    insert_quest_child_record_in_slot, insert_quest_child_record_indexed_in_slot,
    insert_topic_child_record_in_slot, insert_topic_child_record_indexed_in_slot,
    plugin_handle_store_ref, replace_parsed_record_contents_in_slot,
    replace_parsed_record_in_slot, replace_parsed_records_contents_in_slot_batch,
    replace_parsed_records_in_slot_batch,
};
use smallvec::SmallVec;
use smol_str::SmolStr;
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};


#[derive(Clone, Copy, Default)]
pub struct ChildInsertTiming {
    pub index_build: Duration,
    pub lock_wait: Duration,
    pub encode: Duration,
    pub topology_insert: Duration,
    pub write_effect: Duration,
    pub wrong_handle_fallback: Duration,
    pub records: usize,
    pub fast_inserts: usize,
    pub serial_fallbacks: usize,
}

/// Valid while one phase has exclusive child-record inserts on `handle_id`.
pub struct QuestChildInsertSession {
    handle_id: u64,
    index: QuestChildInsertIndex,
    timing: ChildInsertTiming,
}

/// Valid while one phase has exclusive child-record inserts on `handle_id`.
pub struct TopicChildInsertSession {
    handle_id: u64,
    index: TopicChildInsertIndex,
    timing: ChildInsertTiming,
}

impl QuestChildInsertSession {
    pub fn timing(&self) -> ChildInsertTiming {
        ChildInsertTiming {
            fast_inserts: self.index.fast_inserts(),
            serial_fallbacks: self.timing.serial_fallbacks + self.index.serial_fallbacks(),
            ..self.timing
        }
    }
}

impl TopicChildInsertSession {
    pub fn timing(&self) -> ChildInsertTiming {
        ChildInsertTiming {
            fast_inserts: self.index.fast_inserts(),
            serial_fallbacks: self.timing.serial_fallbacks + self.index.serial_fallbacks(),
            ..self.timing
        }
    }
}

/// Errors: `UnknownSignature` for an unknown record sig, `EncodeFailure` for a subrecord encoding error,
/// `InsertFailure` for a missing plugin handle.
pub fn add_record_native(
    handle_id: u64,
    record: Record,
    schema: &AuthoringSchema,
    interner: &StringInterner,
) -> Result<(), WriteError> {
    let mut store = plugin_handle_store_ref().lock().unwrap();
    let slot = store
        .get_mut(&handle_id)
        .ok_or_else(|| WriteError::InsertFailure(format!("no plugin handle: {handle_id}")))?;
    // Indexed: callers add in loops between indexed reads, and a dropped index is rebuilt by the next read.
    add_record_in_slot_indexed(slot, record, schema, interner)?;
    Ok(())
}

#[cfg(test)]
pub(crate) fn reserve_record_localized_strings_native(
    handle_id: u64,
    record: Record,
    schema: &AuthoringSchema,
    interner: &StringInterner,
) -> Result<Vec<(String, String, u32)>, WriteError> {
    let mut store = plugin_handle_store_ref().lock().unwrap();
    let slot = store
        .get_mut(&handle_id)
        .ok_or_else(|| WriteError::InsertFailure(format!("no plugin handle: {handle_id}")))?;
    if (slot.parsed.header.flags & 0x0000_0080) == 0 {
        return Err(WriteError::EncodeFailure(
            "quest runtime localized strings require a localized target plugin".to_string(),
        ));
    }
    let Some(parsed) = encode_record_for_slot(slot, record, schema, interner)? else {
        return Err(WriteError::EncodeFailure(
            "quest runtime record was filtered before localized-string reservation".to_string(),
        ));
    };
    let mut rows = Vec::new();
    for subrecord in &parsed.subrecords {
        let field = subrecord.signature.as_str();
        if !matches!(
            field,
            "FULL" | "DESC" | "ITXT" | "NAM1" | "RNAM" | "CNAM" | "NNAM"
        ) {
            continue;
        }
        let Some(table) =
            localized_table_type_for_signature(Some(parsed.signature.as_str()), field)
        else {
            continue;
        };
        let Some(string_id) = raw_lstring_id(subrecord.data.as_ref()) else {
            return Err(WriteError::EncodeFailure(format!(
                "localized {}.{} did not encode to a string id",
                parsed.signature.as_str(),
                field
            )));
        };
        rows.push((field.to_string(), table.to_ascii_uppercase(), string_id));
    }
    Ok(rows)
}

pub(crate) fn encode_form_key_for_handle(
    handle_id: u64,
    form_key: conv_legacy_model::ids::FormKey,
    interner: &StringInterner,
) -> Result<u32, WriteError> {
    let store = plugin_handle_store_ref().lock().unwrap();
    let slot = store
        .get(&handle_id)
        .ok_or(WriteError::InvalidHandle(handle_id))?;
    let plugin_name = interner.resolve(form_key.plugin).ok_or_else(|| {
        WriteError::EncodeFailure(format!(
            "unresolved plugin symbol for FormKey {:06X}",
            form_key.local
        ))
    })?;
    let master_index = if plugin_name.eq_ignore_ascii_case(&slot.parsed.plugin_name) {
        slot.parsed.header.masters.len() as u32
    } else if let Some(index) = slot
        .parsed
        .header
        .masters
        .iter()
        .position(|master| master.eq_ignore_ascii_case(plugin_name))
    {
        index as u32
    } else {
        return Err(WriteError::EncodeFailure(format!(
            "FormKey plugin {plugin_name} is neither output plugin {} nor a target master",
            slot.parsed.plugin_name
        )));
    };
    if master_index > 0xFF {
        return Err(WriteError::EncodeFailure(format!(
            "master index {master_index} exceeds FormID capacity"
        )));
    }
    Ok((master_index << 24) | (form_key.local & 0x00FF_FFFF))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ExistingRecordTopology {
    pub occurrences: usize,
    pub top_level: bool,
    pub persistent: bool,
}

pub(crate) fn existing_record_topology_native(
    handle_id: u64,
    form_key: conv_legacy_model::ids::FormKey,
    signature: &str,
    interner: &StringInterner,
) -> Result<ExistingRecordTopology, WriteError> {
    let form_id = encode_form_key_for_handle(handle_id, form_key, interner)?;
    let store = plugin_handle_store_ref().lock().unwrap();
    let slot = store
        .get(&handle_id)
        .ok_or(WriteError::InvalidHandle(handle_id))?;
    let mut topology = ExistingRecordTopology {
        occurrences: 0,
        top_level: false,
        persistent: false,
    };
    count_record_topology(
        &slot.parsed.root_items,
        form_id,
        signature,
        true,
        false,
        &mut topology,
    );
    Ok(topology)
}

pub(crate) fn existing_localized_string_occurrences_native(
    handle_id: u64,
    form_key: conv_legacy_model::ids::FormKey,
    signature: &str,
    interner: &StringInterner,
) -> Result<Vec<(String, String, u32)>, WriteError> {
    let form_id = encode_form_key_for_handle(handle_id, form_key, interner)?;
    let store = plugin_handle_store_ref().lock().unwrap();
    let slot = store
        .get(&handle_id)
        .ok_or(WriteError::InvalidHandle(handle_id))?;
    fn walk(
        items: &[ParsedItem],
        form_id: u32,
        signature: &str,
        rows: &mut Vec<(String, String, u32)>,
    ) {
        for item in items {
            match item {
                ParsedItem::Record(record)
                    if record.form_id == form_id && record.signature.as_str() == signature =>
                {
                    for subrecord in &record.subrecords {
                        let field = subrecord.signature.as_str();
                        if !matches!(
                            field,
                            "FULL" | "DESC" | "ITXT" | "NAM1" | "RNAM" | "CNAM" | "NNAM"
                        ) {
                            continue;
                        }
                        let Some(table) =
                            localized_table_type_for_signature(Some(signature), field)
                        else {
                            continue;
                        };
                        let Some(string_id) = raw_lstring_id(subrecord.data.as_ref()) else {
                            continue;
                        };
                        rows.push((field.to_string(), table.to_ascii_uppercase(), string_id));
                    }
                }
                ParsedItem::Group(group) => walk(&group.children, form_id, signature, rows),
                _ => {}
            }
        }
    }
    let mut rows = Vec::new();
    walk(&slot.parsed.root_items, form_id, signature, &mut rows);
    Ok(rows)
}

#[cfg(test)]
pub(crate) fn count_references_to_base_native(
    handle_id: u64,
    base_form_key: conv_legacy_model::ids::FormKey,
    interner: &StringInterner,
) -> Result<usize, WriteError> {
    let base_form_id = encode_form_key_for_handle(handle_id, base_form_key, interner)?;
    let store = plugin_handle_store_ref().lock().unwrap();
    let slot = store
        .get(&handle_id)
        .ok_or(WriteError::InvalidHandle(handle_id))?;
    fn walk(items: &[ParsedItem], base_form_id: u32) -> usize {
        items
            .iter()
            .map(|item| match item {
                ParsedItem::Record(record) if record.signature.as_str() == "REFR" => record
                    .subrecords
                    .iter()
                    .filter(|subrecord| {
                        subrecord.signature.as_str() == "NAME"
                            && subrecord.data.len() >= 4
                            && u32::from_le_bytes([
                                subrecord.data[0],
                                subrecord.data[1],
                                subrecord.data[2],
                                subrecord.data[3],
                            ]) == base_form_id
                    })
                    .count(),
                ParsedItem::Group(group) => walk(&group.children, base_form_id),
                _ => 0,
            })
            .sum()
    }
    Ok(walk(&slot.parsed.root_items, base_form_id))
}

fn count_record_topology(
    items: &[ParsedItem],
    form_id: u32,
    signature: &str,
    at_root: bool,
    inside_persistent_group: bool,
    topology: &mut ExistingRecordTopology,
) {
    for item in items {
        match item {
            ParsedItem::Record(record)
                if record.form_id == form_id && record.signature.as_str() == signature =>
            {
                topology.occurrences += 1;
                topology.top_level |= at_root;
                topology.persistent |= inside_persistent_group;
            }
            ParsedItem::Group(group) => count_record_topology(
                &group.children,
                form_id,
                signature,
                false,
                inside_persistent_group || group.group_type == 8,
                topology,
            ),
            _ => {}
        }
    }
}

pub(crate) fn plugin_header_flags_native(handle_id: u64) -> Result<u32, WriteError> {
    let store = plugin_handle_store_ref().lock().unwrap();
    let slot = store
        .get(&handle_id)
        .ok_or(WriteError::InvalidHandle(handle_id))?;
    Ok(slot.parsed.header.flags)
}

/// Encode projected NAVMs serially in input order (encode may allocate localized-string ids), in one
/// store lock. `Ok(None)` for a record the target schema drops.
pub fn encode_projected_navmeshes_native(
    handle_id: u64,
    records: Vec<Record>,
    schema: &AuthoringSchema,
    interner: &StringInterner,
) -> Vec<Result<Option<ParsedRecord>, WriteError>> {
    let mut store = plugin_handle_store_ref().lock().unwrap();
    let Some(slot) = store.get_mut(&handle_id) else {
        return records
            .into_iter()
            .map(|_| {
                Err(WriteError::InsertFailure(format!(
                    "no plugin handle: {handle_id}"
                )))
            })
            .collect();
    };
    records
        .into_iter()
        .map(|record| encode_record_for_slot(slot, record, schema, interner))
        .collect()
}

/// Shifts every NVNM vertex, grid bound and waypoint by `offset` (worldspace XYZ); index-based topology is unchanged.
/// No-op for a zero offset. Returns the number of NVNM fields shifted.
pub fn offset_record_nvnm_geometry(
    record: &mut conv_translate::rec::TRec,
    offset: [f32; 3],
) -> Result<u32, WriteError> {
    if offset == [0.0, 0.0, 0.0] {
        return Ok(0);
    }
    let [dx, dy, dz] = offset;
    let mut shifted = 0_u32;
    for sub in record.subs.iter_mut() {
        if sub.sig != *b"NVNM" || sub.data.is_empty() {
            continue;
        }
        let bytes = &mut sub.data;
        let mut payload = parse_nvnm(bytes.as_slice())
            .map_err(|e| WriteError::EncodeFailure(format!("NVNM parse for offset: {e}")))?;
        for v in payload.vertices.iter_mut() {
            v.x += dx;
            v.y += dy;
            v.z += dz;
        }
        if payload.grid.divisor > 0 {
            payload.grid.bounds_min_x += dx;
            payload.grid.bounds_max_x += dx;
            payload.grid.bounds_min_y += dy;
            payload.grid.bounds_max_y += dy;
            payload.grid.bounds_min_z += dz;
            payload.grid.bounds_max_z += dz;
        }
        for w in payload.waypoints.iter_mut() {
            w.x += dx;
            w.y += dy;
            w.z += dz;
        }
        *bytes = write_nvnm(&payload);
        shifted += 1;
    }
    Ok(shifted)
}

pub fn add_quest_child_record_native(
    handle_id: u64,
    record: Record,
    schema: &AuthoringSchema,
    interner: &StringInterner,
) -> Result<bool, WriteError> {
    let mut store = plugin_handle_store_ref().lock().unwrap();
    let slot = store
        .get_mut(&handle_id)
        .ok_or_else(|| WriteError::InsertFailure(format!("no plugin handle: {handle_id}")))?;
    let Some(parsed_record) = encode_record_for_slot(slot, record, schema, interner)? else {
        return Ok(false);
    };
    let Some(parent_quest_form_id) = quest_parent_form_id_from_record(&parsed_record) else {
        return Ok(false);
    };
    let inserted = insert_quest_child_record_in_slot(slot, parent_quest_form_id, parsed_record)
        .map_err(WriteError::InsertFailure)?;
    if inserted {
        slot.apply_write_effect(&WriteEffect::RecordsAddedOrRemoved);
    }
    Ok(inserted)
}

pub fn add_topic_child_record_native(
    handle_id: u64,
    record: Record,
    parent_dialogue_form_id: u32,
    schema: &AuthoringSchema,
    interner: &StringInterner,
) -> Result<bool, WriteError> {
    let mut store = plugin_handle_store_ref().lock().unwrap();
    let slot = store
        .get_mut(&handle_id)
        .ok_or_else(|| WriteError::InsertFailure(format!("no plugin handle: {handle_id}")))?;
    let Some(parsed_record) = encode_record_for_slot(slot, record, schema, interner)? else {
        return Ok(false);
    };
    let inserted = insert_topic_child_record_in_slot(slot, parent_dialogue_form_id, parsed_record)
        .map_err(WriteError::InsertFailure)?;
    if inserted {
        slot.apply_write_effect(&WriteEffect::RecordsAddedOrRemoved);
    }
    Ok(inserted)
}

pub fn begin_quest_child_insert_session_native(
    handle_id: u64,
) -> Result<QuestChildInsertSession, WriteError> {
    let lock_started = Instant::now();
    let store = plugin_handle_store_ref().lock().unwrap();
    let lock_wait = lock_started.elapsed();
    let slot = store
        .get(&handle_id)
        .ok_or_else(|| WriteError::InsertFailure(format!("no plugin handle: {handle_id}")))?;
    let build_started = Instant::now();
    let index = build_quest_child_insert_index(slot);
    let index_build = build_started.elapsed();
    Ok(QuestChildInsertSession {
        handle_id,
        index,
        timing: ChildInsertTiming {
            index_build,
            lock_wait,
            ..Default::default()
        },
    })
}

pub fn begin_topic_child_insert_session_native(
    handle_id: u64,
) -> Result<TopicChildInsertSession, WriteError> {
    let lock_started = Instant::now();
    let store = plugin_handle_store_ref().lock().unwrap();
    let lock_wait = lock_started.elapsed();
    let slot = store
        .get(&handle_id)
        .ok_or_else(|| WriteError::InsertFailure(format!("no plugin handle: {handle_id}")))?;
    let build_started = Instant::now();
    let index = build_topic_child_insert_index(slot);
    let index_build = build_started.elapsed();
    Ok(TopicChildInsertSession {
        handle_id,
        index,
        timing: ChildInsertTiming {
            index_build,
            lock_wait,
            ..Default::default()
        },
    })
}

pub fn add_quest_child_record_indexed_native(
    handle_id: u64,
    record: Record,
    schema: &AuthoringSchema,
    interner: &StringInterner,
    session: &mut QuestChildInsertSession,
) -> Result<bool, WriteError> {
    session.timing.records += 1;
    if session.handle_id != handle_id {
        session.timing.serial_fallbacks += 1;
        let fallback_started = Instant::now();
        let result = add_quest_child_record_native(handle_id, record, schema, interner);
        session.timing.wrong_handle_fallback += fallback_started.elapsed();
        return result;
    }
    let lock_started = Instant::now();
    let mut store = plugin_handle_store_ref().lock().unwrap();
    session.timing.lock_wait += lock_started.elapsed();
    let slot = store
        .get_mut(&handle_id)
        .ok_or_else(|| WriteError::InsertFailure(format!("no plugin handle: {handle_id}")))?;
    let encode_started = Instant::now();
    let parsed_record = encode_record_for_slot(slot, record, schema, interner);
    session.timing.encode += encode_started.elapsed();
    let parsed_record = parsed_record?;
    let Some(parsed_record) = parsed_record else {
        return Ok(false);
    };
    let Some(parent_quest_form_id) = quest_parent_form_id_from_record(&parsed_record) else {
        return Ok(false);
    };
    let insert_started = Instant::now();
    let inserted = insert_quest_child_record_indexed_in_slot(
        slot,
        &mut session.index,
        parent_quest_form_id,
        parsed_record,
    )
    .map_err(WriteError::InsertFailure);
    session.timing.topology_insert += insert_started.elapsed();
    let inserted = inserted?;
    if inserted {
        let effect_started = Instant::now();
        slot.apply_write_effect(&WriteEffect::RecordsAddedOrRemoved);
        session.timing.write_effect += effect_started.elapsed();
    }
    Ok(inserted)
}

pub fn add_topic_child_record_indexed_native(
    handle_id: u64,
    record: Record,
    parent_dialogue_form_id: u32,
    schema: &AuthoringSchema,
    interner: &StringInterner,
    session: &mut TopicChildInsertSession,
) -> Result<bool, WriteError> {
    session.timing.records += 1;
    if session.handle_id != handle_id {
        session.timing.serial_fallbacks += 1;
        let fallback_started = Instant::now();
        let result = add_topic_child_record_native(
            handle_id,
            record,
            parent_dialogue_form_id,
            schema,
            interner,
        );
        session.timing.wrong_handle_fallback += fallback_started.elapsed();
        return result;
    }
    let lock_started = Instant::now();
    let mut store = plugin_handle_store_ref().lock().unwrap();
    session.timing.lock_wait += lock_started.elapsed();
    let slot = store
        .get_mut(&handle_id)
        .ok_or_else(|| WriteError::InsertFailure(format!("no plugin handle: {handle_id}")))?;
    let encode_started = Instant::now();
    let parsed_record = encode_record_for_slot(slot, record, schema, interner);
    session.timing.encode += encode_started.elapsed();
    let parsed_record = parsed_record?;
    let Some(parsed_record) = parsed_record else {
        return Ok(false);
    };
    let insert_started = Instant::now();
    let inserted = insert_topic_child_record_indexed_in_slot(
        slot,
        &mut session.index,
        parent_dialogue_form_id,
        parsed_record,
    )
    .map_err(WriteError::InsertFailure);
    session.timing.topology_insert += insert_started.elapsed();
    let inserted = inserted?;
    if inserted {
        let effect_started = Instant::now();
        slot.apply_write_effect(&WriteEffect::RecordsAddedOrRemoved);
        session.timing.write_effect += effect_started.elapsed();
    }
    Ok(inserted)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExistingAuthoringRecordPlacement {
    TopLevel,
    QuestChild { parent_quest_form_id: u32 },
    TopicChild { parent_dialogue_form_id: u32 },
}

pub fn existing_authoring_record_placement_native(
    handle_id: u64,
    record_form_id: u32,
) -> Result<ExistingAuthoringRecordPlacement, WriteError> {
    let store = plugin_handle_store_ref().lock().unwrap();
    let slot = store
        .get(&handle_id)
        .ok_or_else(|| WriteError::InsertFailure(format!("no plugin handle: {handle_id}")))?;
    find_existing_authoring_record_placement(&slot.parsed.root_items, record_form_id, None, None)
        .ok_or_else(|| {
            WriteError::InsertFailure(format!(
                "authoring record {record_form_id:08X} is absent before replacement"
            ))
        })
}

fn find_existing_authoring_record_placement(
    items: &[ParsedItem],
    record_form_id: u32,
    quest_parent: Option<u32>,
    topic_parent: Option<u32>,
) -> Option<ExistingAuthoringRecordPlacement> {
    for item in items {
        match item {
            ParsedItem::Record(record) if record.form_id == record_form_id => {
                return Some(if let Some(parent_dialogue_form_id) = topic_parent {
                    ExistingAuthoringRecordPlacement::TopicChild {
                        parent_dialogue_form_id,
                    }
                } else if let Some(parent_quest_form_id) = quest_parent {
                    ExistingAuthoringRecordPlacement::QuestChild {
                        parent_quest_form_id,
                    }
                } else {
                    ExistingAuthoringRecordPlacement::TopLevel
                });
            }
            ParsedItem::Group(group) => {
                let (nested_quest_parent, nested_topic_parent) = match group.group_type {
                    10 => (Some(u32::from_le_bytes(group.label)), None),
                    7 => (quest_parent, Some(u32::from_le_bytes(group.label))),
                    _ => (quest_parent, topic_parent),
                };
                if let Some(placement) = find_existing_authoring_record_placement(
                    &group.children,
                    record_form_id,
                    nested_quest_parent,
                    nested_topic_parent,
                ) {
                    return Some(placement);
                }
            }
            _ => {}
        }
    }
    None
}

pub fn relocate_authoring_record_native(
    handle_id: u64,
    record_form_id: u32,
    placement: ExistingAuthoringRecordPlacement,
) -> Result<bool, WriteError> {
    if matches!(placement, ExistingAuthoringRecordPlacement::TopLevel) {
        return Ok(true);
    }
    let mut store = plugin_handle_store_ref().lock().unwrap();
    let slot = store
        .get_mut(&handle_id)
        .ok_or_else(|| WriteError::InsertFailure(format!("no plugin handle: {handle_id}")))?;
    let record = find_parsed_record_by_form_id(&slot.parsed.root_items, record_form_id)
        .cloned()
        .ok_or_else(|| {
            WriteError::InsertFailure(format!(
                "authoring record {record_form_id:08X} is absent after insertion"
            ))
        })?;
    let inserted = match placement {
        ExistingAuthoringRecordPlacement::TopLevel => true,
        ExistingAuthoringRecordPlacement::QuestChild {
            parent_quest_form_id,
        } => insert_quest_child_record_in_slot(slot, parent_quest_form_id, record)
            .map_err(WriteError::InsertFailure)?,
        ExistingAuthoringRecordPlacement::TopicChild {
            parent_dialogue_form_id,
        } => {
            if !parsed_record_exists_by_form_id(
                &slot.parsed.root_items,
                "DIAL",
                parent_dialogue_form_id,
            ) {
                false
            } else {
                insert_topic_child_record_in_slot(slot, parent_dialogue_form_id, record)
                    .map_err(WriteError::InsertFailure)?
            }
        }
    };
    if inserted {
        slot.apply_write_effect(&WriteEffect::RecordsAddedOrRemoved);
    }
    Ok(inserted)
}

pub struct PlacedRawRecord {
    pub signature: String,
    pub form_id: u32,
    pub subrecords: Vec<(String, Vec<u8>)>,
    pub placement: ExistingAuthoringRecordPlacement,
}

/// Adds generated records (form version 131) under one lock: top-level, then quest children, then topic
/// children (their DIALs may be quest children of the same batch), with one insert index and one write effect.
pub fn add_placed_raw_records_native(handle_id: u64, records: Vec<PlacedRawRecord>) -> Result<(), WriteError> {
    let mut store = plugin_handle_store_ref().lock().unwrap();
    let slot = store
        .get_mut(&handle_id)
        .ok_or_else(|| WriteError::InsertFailure(format!("no plugin handle: {handle_id}")))?;
    let records = records
        .into_iter()
        .map(|record| {
            let parsed = ParsedRecord {
                signature: SmolStr::new(&record.signature),
                form_id: record.form_id,
                flags: 0,
                version_control: 0,
                form_version: Some(131),
                version2: Some(0),
                subrecords: record
                    .subrecords
                    .into_iter()
                    .map(|(signature, data)| ParsedSubrecord { signature: SmolStr::new(signature), data: Bytes::from(data), semantic_type: None })
                    .collect(),
                raw_payload: None,
                parse_error: None,
            };
            (parsed, record.placement)
        })
        .collect();
    place_parsed_records_in_slot(slot, records)
}

fn take_records_from_items(items: &mut Vec<ParsedItem>, wanted: &mut HashSet<u32>, taken: &mut HashMap<u32, ParsedRecord>) {
    let mut index = 0;
    while index < items.len() && !wanted.is_empty() {
        match &mut items[index] {
            ParsedItem::Record(record) if wanted.remove(&record.form_id) => {
                let ParsedItem::Record(record) = items.remove(index) else { unreachable!() };
                taken.insert(record.form_id, record);
            }
            ParsedItem::Group(group) => {
                take_records_from_items(&mut group.children, wanted, taken);
                index += 1;
            }
            _ => index += 1,
        }
    }
}

/// Sets the subrecords of many existing records (first match per form id) in one walk; absent ones are skipped.
pub fn set_records_subrecords_native(handle_id: u64, mut edits: HashMap<u32, Vec<(String, Vec<u8>)>>) -> Result<(), WriteError> {
    fn walk(items: &mut [ParsedItem], edits: &mut HashMap<u32, Vec<(String, Vec<u8>)>>, applied: &mut SmallVec<[u32; 4]>) {
        for item in items {
            if edits.is_empty() {
                return;
            }
            match item {
                ParsedItem::Record(record) => {
                    if let Some(subrecords) = edits.remove(&record.form_id) {
                        record.subrecords = subrecords
                            .into_iter()
                            .map(|(signature, data)| ParsedSubrecord { signature: SmolStr::new(signature), data: Bytes::from(data), semantic_type: None })
                            .collect();
                        applied.push(record.form_id);
                    }
                }
                ParsedItem::Group(group) => walk(&mut group.children, edits, applied),
            }
        }
    }
    if edits.is_empty() {
        return Ok(());
    }
    let mut store = plugin_handle_store_ref().lock().unwrap();
    let slot = store
        .get_mut(&handle_id)
        .ok_or_else(|| WriteError::InsertFailure(format!("no plugin handle: {handle_id}")))?;
    let mut applied = SmallVec::new();
    walk(&mut slot.parsed.root_items, &mut edits, &mut applied);
    slot.apply_write_effect(&WriteEffect::RecordContents { form_ids: applied });
    Ok(())
}

/// [`relocate_authoring_record_native`] for many just-inserted records. `false` for a record whose parent
/// (QUST/DIAL) is absent or was refused earlier in the batch; that record is removed. Quest children go first.
pub fn place_inserted_records_native(
    handle_id: u64,
    placements: &[(u32, ExistingAuthoringRecordPlacement)],
) -> Result<Vec<bool>, WriteError> {
    fn collect(items: &[ParsedItem], quests: &mut HashSet<u32>, dialogues: &mut HashSet<u32>) {
        for item in items {
            match item {
                ParsedItem::Record(record) if record.signature.as_str() == "QUST" => { quests.insert(record.form_id); }
                ParsedItem::Record(record) if record.signature.as_str() == "DIAL" => { dialogues.insert(record.form_id); }
                ParsedItem::Group(group) => collect(&group.children, quests, dialogues),
                _ => {}
            }
        }
    }
    let mut placed = vec![true; placements.len()];
    let moved: Vec<usize> = (0..placements.len())
        .filter(|&i| !matches!(placements[i].1, ExistingAuthoringRecordPlacement::TopLevel))
        .collect();
    if moved.is_empty() {
        return Ok(placed);
    }
    let mut store = plugin_handle_store_ref().lock().unwrap();
    let slot = store
        .get_mut(&handle_id)
        .ok_or_else(|| WriteError::InsertFailure(format!("no plugin handle: {handle_id}")))?;
    let mut taken: HashMap<u32, ParsedRecord> = HashMap::with_capacity(moved.len());
    let mut wanted: HashSet<u32> = moved.iter().map(|&i| placements[i].0).collect();
    take_records_from_items(&mut slot.parsed.root_items, &mut wanted, &mut taken);
    for &i in &moved {
        if wanted.contains(&placements[i].0) {
            placed[i] = false;
        }
    }
    let (mut quests, mut dialogues) = (HashSet::new(), HashSet::new());
    collect(&slot.parsed.root_items, &mut quests, &mut dialogues);
    let mut quest_index = None;
    for &i in &moved {
        let (form_id, ExistingAuthoringRecordPlacement::QuestChild { parent_quest_form_id }) = placements[i] else { continue };
        let Some(record) = taken.remove(&form_id) else { continue };
        let signature = record.signature.clone();
        // A missing parent would take the serial path, which rescans the plugin and rebuilds the index.
        placed[i] = quests.contains(&parent_quest_form_id) && {
            let index = quest_index.get_or_insert_with(|| build_quest_child_insert_index(slot));
            insert_quest_child_record_indexed_in_slot(slot, index, parent_quest_form_id, record).map_err(WriteError::InsertFailure)?
        };
        if placed[i] && signature.as_str() == "DIAL" {
            dialogues.insert(form_id);
        }
    }
    let mut topic_index = None;
    for &i in &moved {
        let (form_id, ExistingAuthoringRecordPlacement::TopicChild { parent_dialogue_form_id }) = placements[i] else { continue };
        let Some(record) = taken.remove(&form_id) else { continue };
        placed[i] = record.signature.as_str() == "INFO" && dialogues.contains(&parent_dialogue_form_id) && {
            let index = topic_index.get_or_insert_with(|| build_topic_child_insert_index(slot));
            insert_topic_child_record_indexed_in_slot(slot, index, parent_dialogue_form_id, record).map_err(WriteError::InsertFailure)?
        };
    }
    slot.clear_record_count_cache();
    slot.apply_write_effect(&WriteEffect::RecordsAddedOrRemoved);
    Ok(placed)
}

fn place_parsed_records_in_slot(
    slot: &mut NativePluginSlot,
    records: Vec<(ParsedRecord, ExistingAuthoringRecordPlacement)>,
) -> Result<(), WriteError> {
    let (mut quest_children, mut topic_children) = (Vec::new(), Vec::new());
    let added = !records.is_empty();
    for (record, placement) in records {
        match placement {
            ExistingAuthoringRecordPlacement::TopLevel => insert_parsed_record_in_slot(slot, record),
            ExistingAuthoringRecordPlacement::QuestChild { parent_quest_form_id } => quest_children.push((parent_quest_form_id, record)),
            ExistingAuthoringRecordPlacement::TopicChild { parent_dialogue_form_id } => topic_children.push((parent_dialogue_form_id, record)),
        }
    }
    let mut failed = Vec::new();
    if !quest_children.is_empty() {
        let mut index = build_quest_child_insert_index(slot);
        for (parent, record) in quest_children {
            let form_id = record.form_id;
            if !insert_quest_child_record_indexed_in_slot(slot, &mut index, parent, record).map_err(WriteError::InsertFailure)? {
                failed.push(form_id);
            }
        }
    }
    if !topic_children.is_empty() {
        let mut index = build_topic_child_insert_index(slot);
        for (parent, record) in topic_children {
            let form_id = record.form_id;
            if !insert_topic_child_record_indexed_in_slot(slot, &mut index, parent, record).map_err(WriteError::InsertFailure)? {
                failed.push(form_id);
            }
        }
    }
    if added {
        slot.apply_write_effect(&WriteEffect::RecordsAddedOrRemoved);
    }
    if failed.is_empty() {
        Ok(())
    } else {
        Err(WriteError::InsertFailure(format!("{} records had no parent to go under: {:08X?}", failed.len(), &failed[..failed.len().min(8)])))
    }
}

/// [`existing_authoring_record_placement_native`] for many records in one walk; absent ones are left out.
pub fn existing_authoring_record_placements_native(
    handle_id: u64,
    form_ids: &HashSet<u32>,
) -> Result<HashMap<u32, ExistingAuthoringRecordPlacement>, WriteError> {
    fn walk(items: &[ParsedItem], wanted: &HashSet<u32>, quest: Option<u32>, topic: Option<u32>, found: &mut HashMap<u32, ExistingAuthoringRecordPlacement>) {
        for item in items {
            match item {
                ParsedItem::Record(record) if wanted.contains(&record.form_id) => {
                    let placement = match (topic, quest) {
                        (Some(parent_dialogue_form_id), _) => ExistingAuthoringRecordPlacement::TopicChild { parent_dialogue_form_id },
                        (None, Some(parent_quest_form_id)) => ExistingAuthoringRecordPlacement::QuestChild { parent_quest_form_id },
                        (None, None) => ExistingAuthoringRecordPlacement::TopLevel,
                    };
                    found.entry(record.form_id).or_insert(placement);
                }
                ParsedItem::Group(group) => {
                    let (quest, topic) = match group.group_type {
                        10 => (Some(u32::from_le_bytes(group.label)), None),
                        7 => (quest, Some(u32::from_le_bytes(group.label))),
                        _ => (quest, topic),
                    };
                    walk(&group.children, wanted, quest, topic, found);
                }
                _ => {}
            }
        }
    }
    let store = plugin_handle_store_ref().lock().unwrap();
    let slot = store
        .get(&handle_id)
        .ok_or_else(|| WriteError::InsertFailure(format!("no plugin handle: {handle_id}")))?;
    let mut found = HashMap::with_capacity(form_ids.len());
    walk(&slot.parsed.root_items, form_ids, None, None, &mut found);
    Ok(found)
}

fn parsed_record_exists_by_form_id(items: &[ParsedItem], signature: &str, form_id: u32) -> bool {
    items.iter().any(|item| match item {
        ParsedItem::Record(record) => {
            record.signature.as_str() == signature && record.form_id == form_id
        }
        ParsedItem::Group(group) => {
            parsed_record_exists_by_form_id(&group.children, signature, form_id)
        }
    })
}

fn find_parsed_record_by_form_id(items: &[ParsedItem], form_id: u32) -> Option<&ParsedRecord> {
    for item in items {
        match item {
            ParsedItem::Record(record) if record.form_id == form_id => return Some(record),
            ParsedItem::Group(group) => {
                if let Some(record) = find_parsed_record_by_form_id(&group.children, form_id) {
                    return Some(record);
                }
            }
            _ => {}
        }
    }
    None
}

#[cfg(test)]
fn parsed_record_exists_by_object_id(items: &[ParsedItem], signature: &str, form_id: u32) -> bool {
    let object_id = form_id & 0x00FF_FFFF;
    items.iter().any(|item| match item {
        ParsedItem::Record(record) => {
            record.signature.as_str() == signature && (record.form_id & 0x00FF_FFFF) == object_id
        }
        ParsedItem::Group(group) => {
            parsed_record_exists_by_object_id(&group.children, signature, form_id)
        }
    })
}

/// An interior CELL and its placed children encoded in one store lock: cell, then persistent, then temporary
/// children (encode may allocate localized-string ids, so the order is fixed). `None` when the schema drops the
/// cell; the count is the children the schema dropped.
#[allow(clippy::type_complexity)]
pub fn encode_interior_cell_native(
    handle_id: u64,
    cell: Record,
    persistent: Vec<Record>,
    temporary: Vec<Record>,
    schema: &AuthoringSchema,
    interner: &StringInterner,
) -> Result<Option<(ParsedRecord, Vec<ParsedRecord>, Vec<ParsedRecord>, u32)>, WriteError> {
    let mut store = plugin_handle_store_ref().lock().unwrap();
    let slot = store
        .get_mut(&handle_id)
        .ok_or_else(|| WriteError::InsertFailure(format!("no plugin handle: {handle_id}")))?;
    let master_map = build_master_lookup(&slot.parsed.header.masters);
    let target_game = slot.parsed.game.clone();
    let mut ctx = EncodeContext {
        interner,
        master_map: &master_map,
        own_index: (slot.parsed.header.masters.len() & 0xFF) as u32,
        target_is_localized: (slot.parsed.header.flags & 0x0000_0080) != 0,
        slot: Some(slot),
        localized_strings: None,
    };
    let Some(cell) = encode_record_for_target(cell, schema, &mut ctx, target_game.as_deref())? else {
        return Ok(None);
    };
    let mut dropped = 0u32;
    let mut encode = |records: Vec<Record>| -> Result<Vec<ParsedRecord>, WriteError> {
        let mut parsed = Vec::with_capacity(records.len());
        for record in records {
            match encode_record_for_target(record, schema, &mut ctx, target_game.as_deref())? {
                Some(record) => parsed.push(record),
                None => dropped += 1,
            }
        }
        Ok(parsed)
    };
    let persistent = encode(persistent)?;
    let temporary = encode(temporary)?;
    Ok(Some((cell, persistent, temporary, dropped)))
}

/// Builds `{source INFO form_id -> parent DIAL form_id}` from the group nesting: a DIAL's INFOs live in a
/// Topic-Child group (type 7) labelled with the DIAL's form_id, and no DIAL subrecord lists them.
pub fn build_source_info_to_dialogue_index(
    source_handle_id: u64,
) -> Result<HashMap<u32, u32>, WriteError> {
    const TOPIC_CHILD_GROUP: i32 = 7;
    let store = plugin_handle_store_ref().lock().unwrap();
    let slot = store.get(&source_handle_id).ok_or_else(|| {
        WriteError::InsertFailure(format!("no source plugin handle: {source_handle_id}"))
    })?;
    let mut index = HashMap::new();
    fn walk(items: &[ParsedItem], index: &mut HashMap<u32, u32>) {
        for item in items {
            let ParsedItem::Group(group) = item else {
                continue;
            };
            if group.group_type == TOPIC_CHILD_GROUP {
                let parent_dialogue_form_id = u32::from_le_bytes(group.label);
                for child in &group.children {
                    if let ParsedItem::Record(record) = child {
                        if record.signature.as_str() == "INFO" {
                            index.insert(record.form_id, parent_dialogue_form_id);
                        }
                    }
                }
            }
            walk(&group.children, index);
        }
    }
    walk(&slot.parsed.root_items, &mut index);
    Ok(index)
}

pub(crate) fn quest_parent_form_id_from_record(record: &ParsedRecord) -> Option<u32> {
    let parent_sigs: &[&str] = match record.signature.as_str() {
        "DIAL" => &["QSTI", "QNAM"],
        "DLBR" => &["QNAM"],
        "SCEN" => &["PNAM"],
        _ => return None,
    };
    parent_sigs.iter().find_map(|parent_sig| {
        record
            .subrecords
            .iter()
            .rev()
            .find(|subrecord| {
                subrecord.signature.as_str() == *parent_sig && subrecord.data.len() >= 4
            })
            .map(|subrecord| {
                u32::from_le_bytes([
                    subrecord.data[0],
                    subrecord.data[1],
                    subrecord.data[2],
                    subrecord.data[3],
                ])
            })
            .filter(|form_id| *form_id != 0)
    })
}

pub fn diagnose_navmesh_links_in_slot_native(
    handle_id: u64,
) -> Result<NavmeshFinalizeStats, WriteError> {
    let store = plugin_handle_store_ref().lock().unwrap();
    let slot = store
        .get(&handle_id)
        .ok_or_else(|| WriteError::InsertFailure(format!("no plugin handle: {handle_id}")))?;
    let mut gathered: Vec<(u32, &[u8])> = Vec::new();
    gather_navmesh_nvnm_payloads(&slot.parsed.root_items, &mut gathered);
    let snapshots = conv_world::navi::finalize::collect_portal_snapshots(&gathered)
        .map_err(|error| WriteError::InsertFailure(error.to_string()))?;
    if snapshots.is_empty() {
        return Ok(NavmeshFinalizeStats::default());
    }
    let (_finalized, stats) = finalize_navmesh_links_with_stats(&snapshots).map_err(|error| WriteError::InsertFailure(error.to_string()))?;
    Ok(stats)
}

fn gather_navmesh_nvnm_payloads<'a>(items: &'a [ParsedItem], out: &mut Vec<(u32, &'a [u8])>) {
    for item in items {
        match item {
            ParsedItem::Record(record) if record.signature.as_str() == "NAVM" => {
                if let Some(data) = record.subrecords.iter().find(|s| s.signature.as_str() == "NVNM").map(|s| s.data.as_ref()) {
                    if data.is_empty() {
                        continue;
                    }
                    out.push((record.form_id, data));
                }
            }
            ParsedItem::Group(group) => gather_navmesh_nvnm_payloads(&group.children, out),
            _ => {}
        }
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct WorldspaceGroupRebuildStats {
    pub groups_rebuilt: usize,
    pub records_nested: usize,
    pub flat_records_removed: usize,
}

pub fn rebuild_worldspace_groups_from_source_native(
    target_handle_id: u64,
    source_handle_id: u64,
    source_to_target_formids: &[(u32, u32)],
) -> Result<WorldspaceGroupRebuildStats, WriteError> {
    let mut store = plugin_handle_store_ref().lock().unwrap();
    // Borrows source and target disjointly instead of cloning the source `root_items`.
    let [source_slot, target_slot] = store.get_disjoint_mut([&source_handle_id, &target_handle_id]);
    let source_root_items = &source_slot
        .ok_or_else(|| {
            WriteError::InsertFailure(format!("no source plugin handle: {source_handle_id}"))
        })?
        .parsed
        .root_items;
    let target = target_slot.ok_or_else(|| {
        WriteError::InsertFailure(format!("no target plugin handle: {target_handle_id}"))
    })?;

    // Allocation can relocate a source record on an object-id collision; only the mapper preserves that identity across the topology copy.
    let mut records_by_form_id = HashMap::new();
    collect_target_records_by_form_id(&target.parsed.root_items, &mut records_by_form_id);
    let source_to_target_formids: HashMap<u32, u32> =
        source_to_target_formids.iter().copied().collect();

    let mut stats = WorldspaceGroupRebuildStats::default();
    let mut nested_form_ids = HashSet::new();
    let group_tail = Bytes::from(vec![0u8; target.parsed.header_size.saturating_sub(16)]);
    let mut rebuilt_groups = Vec::new();

    for item in source_root_items {
        let ParsedItem::Group(group) = item else {
            continue;
        };
        if !is_rebuilt_topology_group(group) {
            continue;
        }
        let rebuilt = rebuild_worldspace_group(
            group,
            &records_by_form_id,
            &source_to_target_formids,
            &mut nested_form_ids,
            &group_tail,
            &mut stats,
        );
        if !rebuilt.children.is_empty() {
            stats.groups_rebuilt += 1;
            rebuilt_groups.push((group.label, ParsedItem::Group(rebuilt)));
        }
    }

    if rebuilt_groups.is_empty() {
        return Ok(stats);
    }

    let mut root_items = Vec::with_capacity(target.parsed.root_items.len());
    let rebuilt_labels: HashSet<[u8; 4]> = rebuilt_groups.iter().map(|(label, _)| *label).collect();
    for item in target.parsed.root_items.drain(..) {
        if let ParsedItem::Group(group) = &item
            && group.group_type == 0
            && rebuilt_labels.contains(&group.label)
        {
            if let Some(index) = rebuilt_groups
                .iter()
                .position(|(label, _)| *label == group.label)
            {
                let (_, rebuilt) = rebuilt_groups.remove(index);
                root_items.push(rebuilt);
            }
            continue;
        }
        if let Some(filtered) =
            remove_nested_records_from_flat_groups(item, &nested_form_ids, &mut stats)
        {
            root_items.push(filtered);
        }
    }
    for (_, rebuilt) in rebuilt_groups {
        root_items.push(rebuilt);
    }

    target.parsed.root_items = root_items;
    target.clear_record_count_cache();
    target.apply_write_effect(&WriteEffect::RecordsAddedOrRemoved);
    Ok(stats)
}

pub(crate) fn collect_target_records_by_form_id<'a>(
    items: &'a [ParsedItem],
    records_by_form_id: &mut HashMap<u32, &'a ParsedRecord>,
) {
    for item in items {
        match item {
            ParsedItem::Record(record) => {
                if record.form_id != 0 {
                    records_by_form_id.entry(record.form_id).or_insert(record);
                }
            }
            ParsedItem::Group(group) => {
                collect_target_records_by_form_id(&group.children, records_by_form_id);
            }
        }
    }
}

fn rebuild_worldspace_group(
    source_group: &ParsedGroup,
    target_records_by_form_id: &HashMap<u32, &ParsedRecord>,
    source_to_target_formids: &HashMap<u32, u32>,
    nested_form_ids: &mut HashSet<u32>,
    group_tail: &Bytes,
    stats: &mut WorldspaceGroupRebuildStats,
) -> ParsedGroup {
    let mut children = Vec::new();
    for child in &source_group.children {
        match child {
            ParsedItem::Record(source_record) => {
                let Some(target_form_id) = source_to_target_formids.get(&source_record.form_id)
                else {
                    continue;
                };
                let Some(target_record) = target_records_by_form_id.get(target_form_id) else {
                    continue;
                };
                nested_form_ids.insert(target_record.form_id);
                stats.records_nested += 1;
                children.push(ParsedItem::Record((*target_record).clone()));
            }
            ParsedItem::Group(source_child_group) => {
                if matches!(source_child_group.group_type, 1 | 6 | 7 | 8 | 9 | 10)
                    && !source_to_target_formids
                        .contains_key(&u32::from_le_bytes(source_child_group.label))
                {
                    continue;
                }
                let rebuilt = rebuild_worldspace_group(
                    source_child_group,
                    target_records_by_form_id,
                    source_to_target_formids,
                    nested_form_ids,
                    group_tail,
                    stats,
                );
                if !rebuilt.children.is_empty() {
                    children.push(ParsedItem::Group(rebuilt));
                }
            }
        }
    }

    if source_group.group_type == 6 {
        merge_visible_distant_into_temporary(&mut children);
    }

    ParsedGroup {
        label: rewrite_worldspace_group_label(
            source_group.label,
            source_group.group_type,
            source_to_target_formids,
        ),
        group_type: source_group.group_type,
        tail: group_tail.clone(),
        children,
    }
}

/// Oblivion keeps refs visible from afar in a type 10 group. Fallout 4 knows only 8 and 9 under a cell and, when it
/// meets a 10 there first, loads nothing of the cell's type 9 group: no LAND, no NAVM, no refs.
fn merge_visible_distant_into_temporary(sections: &mut Vec<ParsedItem>) {
    let is_section = |item: &ParsedItem, kind| matches!(item, ParsedItem::Group(group) if group.group_type == kind);
    while let Some(index) = sections.iter().position(|item| is_section(item, 10)) {
        let ParsedItem::Group(mut distant) = sections.remove(index) else { unreachable!() };
        match sections.iter_mut().find(|item| is_section(item, 9)) {
            Some(ParsedItem::Group(temporary)) => temporary.children.append(&mut distant.children),
            _ => {
                distant.group_type = 9;
                sections.push(ParsedItem::Group(distant));
            }
        }
    }
}

fn rewrite_worldspace_group_label(
    label: [u8; 4],
    group_type: i32,
    source_to_target_formids: &HashMap<u32, u32>,
) -> [u8; 4] {
    if !matches!(group_type, 1 | 6 | 7 | 8 | 9 | 10) {
        return label;
    }

    let source_form_id = u32::from_le_bytes(label);
    if source_form_id == 0 {
        return label;
    }
    source_to_target_formids
        .get(&source_form_id)
        .copied()
        .unwrap_or(source_form_id)
        .to_le_bytes()
}

pub(crate) fn remove_nested_records_from_flat_groups(
    item: ParsedItem,
    nested_form_ids: &HashSet<u32>,
    stats: &mut WorldspaceGroupRebuildStats,
) -> Option<ParsedItem> {
    match item {
        ParsedItem::Record(record) => {
            if nested_form_ids.contains(&record.form_id) {
                stats.flat_records_removed += 1;
                None
            } else {
                Some(ParsedItem::Record(record))
            }
        }
        ParsedItem::Group(mut group) => {
            let mut children = Vec::with_capacity(group.children.len());
            for child in group.children {
                if let Some(filtered) =
                    remove_nested_records_from_flat_groups(child, nested_form_ids, stats)
                {
                    children.push(filtered);
                }
            }
            if children.is_empty() {
                None
            } else {
                group.children = children;
                Some(ParsedItem::Group(group))
            }
        }
    }
}

fn is_top_group(group: &ParsedGroup, label: &[u8; 4]) -> bool {
    group.group_type == 0 && group.label == *label
}

fn is_rebuilt_topology_group(group: &ParsedGroup) -> bool {
    is_top_group(group, b"WRLD") || is_top_group(group, b"CELL")
}

pub(crate) fn encode_record_for_slot(
    slot: &mut NativePluginSlot,
    record: Record,
    schema: &AuthoringSchema,
    interner: &StringInterner,
) -> Result<Option<ParsedRecord>, WriteError> {
    let masters = slot.parsed.header.masters.clone();
    let target_game = slot.parsed.game.clone();
    let target_is_localized = (slot.parsed.header.flags & 0x0000_0080) != 0;
    let master_map = build_master_lookup(&masters);
    let own_index = (masters.len() & 0xFF) as u32;
    let mut ctx = EncodeContext {
        interner,
        master_map: &master_map,
        own_index,
        target_is_localized,
        slot: Some(slot),
        localized_strings: None,
    };
    encode_record_for_target(record, schema, &mut ctx, target_game.as_deref())
}

pub struct PreparedRecordBatch {
    parsed_records: Vec<ParsedRecord>,
    localized_strings: Option<LocalizedStringsState>,
}

impl PreparedRecordBatch {
    pub(crate) fn len(&self) -> usize {
        self.parsed_records.len()
    }
}

pub(crate) struct PrepareRecordBatchError {
    pub(crate) record_index: usize,
    pub(crate) source: WriteError,
}

pub(crate) fn prepare_record_batch_in_slot(
    slot: &NativePluginSlot,
    records: Vec<Record>,
    schema: &AuthoringSchema,
    interner: &StringInterner,
) -> Result<PreparedRecordBatch, PrepareRecordBatchError> {
    let masters = slot.parsed.header.masters.clone();
    let target_game = slot.parsed.game.clone();
    let target_is_localized = (slot.parsed.header.flags & 0x0000_0080) != 0;
    let master_map = build_master_lookup(&masters);
    let own_index = (masters.len() & 0xFF) as u32;
    let mut strings = slot.strings_ref().clone();
    let localized_strings = target_is_localized.then_some(&mut strings);
    let mut ctx = EncodeContext {
        interner,
        master_map: &master_map,
        own_index,
        target_is_localized,
        slot: None,
        localized_strings,
    };
    let mut parsed_records = Vec::with_capacity(records.len());
    for (record_index, record) in records.into_iter().enumerate() {
        let parsed = encode_record_for_target(record, schema, &mut ctx, target_game.as_deref())
            .map_err(|source| PrepareRecordBatchError {
                record_index,
                source,
            })?;
        let Some(parsed) = parsed else {
            return Err(PrepareRecordBatchError {
                record_index,
                source: WriteError::EncodeFailure(
                    "normalized batch record is unsupported by the target schema".to_string(),
                ),
            });
        };
        parsed_records.push(parsed);
    }
    drop(ctx);

    Ok(PreparedRecordBatch {
        parsed_records,
        localized_strings: target_is_localized.then_some(strings),
    })
}

pub(crate) fn commit_prepared_record_batch_in_slot(
    slot: &mut NativePluginSlot,
    batch: PreparedRecordBatch,
) {
    if let Some(strings) = batch.localized_strings {
        *slot.strings_mut() = strings;
    }
    replace_parsed_records_in_slot_batch(slot, batch.parsed_records);
}

struct EncodeContext<'a> {
    interner: &'a StringInterner,
    master_map: &'a HashMap<String, u32>,
    own_index: u32,
    target_is_localized: bool,
    slot: Option<&'a mut NativePluginSlot>,
    localized_strings: Option<&'a mut LocalizedStringsState>,
}

fn encode_record_for_target(
    record: Record,
    schema: &AuthoringSchema,
    ctx: &mut EncodeContext<'_>,
    target_game: Option<&str>,
) -> Result<Option<ParsedRecord>, WriteError> {
    let mut record = match TargetRecordNormalizer::target_only_with_interner(schema, ctx.interner)
        .normalize(record)
    {
        TargetRecordNormalization::Keep(record) => record,
        TargetRecordNormalization::DropUnsupportedRecord => return Ok(None),
    };
    redirect_npc_tpta_self_refs_before_encode(&mut record, ctx);
    let sig_str = record.sig.as_str().to_string();
    let mut subrecords: Vec<ParsedSubrecord> = Vec::with_capacity(record.fields.len());

    let record_def = schema
        .record_def(&sig_str)
        .ok_or(WriteError::UnknownSignature(record.sig))?;

    let is_pack_record = sig_str == "PACK";
    let mut in_pack_package_data = false;
    let mut in_pack_procedure_tree = false;
    let is_term_record = sig_str == "TERM";
    let mut seen_term_xmrk = false;
    let is_scen_record = sig_str == "SCEN";
    let mut seen_scen_body_vnam = false;
    let is_perk_record = sig_str == "PERK";
    let mut in_perk_effect = false;
    for entry in &record.fields {
        let subrec_sig = entry.sig.as_str();
        if is_term_record
            && subrec_sig == "SNAM"
            && !seen_term_xmrk
            && is_null_term_looping_sound(record_def, entry, ctx)
        {
            continue;
        }
        let subrec_bytes =
            if sig_str == "SCEN" && subrec_sig == "ANAM" && is_empty_subrecord_marker(entry) {
                Vec::new()
            } else if is_pack_record && in_pack_package_data && subrec_sig == "CNAM" {
                encode_pack_package_data_cnam(entry, ctx)?
            } else if is_pack_record && in_pack_procedure_tree && subrec_sig == "PNAM" {
                encode_pack_procedure_tree_pnam(entry, ctx)?
            } else {
                let selected_subrecord_def = if is_term_record && subrec_sig == "SNAM" {
                    term_snam_def_for_position(record_def, seen_term_xmrk)
                } else if is_scen_record {
                    scen_tnam_def_for_entry(record_def, entry, seen_scen_body_vnam)
                } else if is_perk_record && in_perk_effect && subrec_sig == "DATA" {
                    perk_effect_data_def(record_def)
                } else {
                    None
                };
                if let Some(selected_subrecord_def) = selected_subrecord_def {
                    encode_field_with_selected_subrecord_def(
                        entry,
                        Some(record_def),
                        Some(selected_subrecord_def),
                        ctx,
                    )?
                } else {
                    encode_field(entry, Some(record_def), ctx)?
                }
            };
        subrecords.push(ParsedSubrecord {
            signature: SmolStr::new(subrec_sig),
            data: Bytes::from(subrec_bytes),
            semantic_type: None,
        });

        if is_term_record && subrec_sig == "XMRK" {
            seen_term_xmrk = true;
        }
        if is_scen_record && subrec_sig == "VNAM" {
            seen_scen_body_vnam = true;
        }
        if is_perk_record {
            match subrec_sig {
                "PRKE" => in_perk_effect = true,
                "PRKF" => in_perk_effect = false,
                _ => {}
            }
        }

        if is_pack_record {
            match subrec_sig {
                "PKCU" => {
                    in_pack_package_data = true;
                    in_pack_procedure_tree = false;
                }
                "XNAM" => {
                    in_pack_package_data = false;
                    in_pack_procedure_tree = true;
                }
                "UNAM" | "BNAM" | "POBA" | "POEA" | "POCA" if in_pack_procedure_tree => {
                    in_pack_procedure_tree = false;
                }
                _ => {}
            }
        }
    }
    apply_fo4_ck_payload_limits(&sig_str, &mut subrecords, target_game);

    let raw_form_id = encode_formkey_raw_before_encode(record.form_key, ctx);

    let mut record_flags = record.flags.bits();
    if force_compressed_for_target(&sig_str, target_game) {
        // CK requires CELL and LAND compressed in FO4 plugins; FO76 sources sometimes ship them uncompressed.
        record_flags |= COMPRESSED_RECORD_FLAG;
    }

    // version_control resets to 0 (the source's revision counter means nothing here); form_version takes the target's.
    let parsed_record = ParsedRecord {
        signature: SmolStr::new(&sig_str),
        form_id: raw_form_id,
        flags: record_flags,
        version_control: 0,
        form_version: default_form_version_for_game(target_game),
        version2: None,
        subrecords,
        raw_payload: None,
        parse_error: None,
    };

    Ok(Some(parsed_record))
}

fn redirect_npc_tpta_self_refs_before_encode(record: &mut Record, ctx: &EncodeContext<'_>) -> bool {
    if record.sig.as_str() != "NPC_" || record.form_key.local == 0 {
        return false;
    }
    let object_id = record.form_key.local & 0x00FF_FFFF;
    let self_raw = (ctx.own_index << 24) | object_id;
    let default_template_raw = npc_default_template_raw_before_encode(record, ctx)
        .filter(|raw| *raw != 0 && *raw != self_raw)
        .unwrap_or(0);

    let mut changed = false;
    for entry in record.fields.iter_mut() {
        if entry.sig.as_str() != "TPTA" {
            continue;
        }
        changed |=
            redirect_npc_tpta_self_value(&mut entry.value, self_raw, default_template_raw, ctx);
    }
    changed
}

fn npc_default_template_raw_before_encode(record: &Record, ctx: &EncodeContext<'_>) -> Option<u32> {
    for entry in &record.fields {
        if entry.sig.as_str() != "TPLT" {
            continue;
        }
        return raw_formid_value_before_encode(&entry.value, ctx);
    }
    None
}

fn redirect_npc_tpta_self_value(
    value: &mut FieldValue,
    self_raw: u32,
    default_template_raw: u32,
    ctx: &EncodeContext<'_>,
) -> bool {
    match value {
        FieldValue::Bytes(bytes) => {
            let mut changed = false;
            for offset in (0..bytes.len()).step_by(4) {
                let Some(chunk) = bytes.get_mut(offset..offset + 4) else {
                    continue;
                };
                let raw = u32::from_le_bytes(chunk.try_into().unwrap());
                if raw != self_raw {
                    continue;
                }
                chunk.copy_from_slice(&default_template_raw.to_le_bytes());
                changed = true;
            }
            changed
        }
        FieldValue::List(items) => items.iter_mut().fold(false, |changed, item| {
            redirect_npc_tpta_self_value(item, self_raw, default_template_raw, ctx) | changed
        }),
        FieldValue::Struct(fields) => fields.iter_mut().fold(false, |changed, (_, item)| {
            redirect_npc_tpta_self_value(item, self_raw, default_template_raw, ctx) | changed
        }),
        _ => {
            let Some(raw) = raw_formid_value_before_encode(value, ctx) else {
                return false;
            };
            if raw != self_raw {
                return false;
            }
            *value = FieldValue::Uint(default_template_raw as u64);
            true
        }
    }
}

fn raw_formid_value_before_encode(value: &FieldValue, ctx: &EncodeContext<'_>) -> Option<u32> {
    match value {
        FieldValue::Bytes(bytes) if bytes.len() >= 4 => {
            Some(u32::from_le_bytes(bytes[0..4].try_into().unwrap()))
        }
        FieldValue::Uint(raw) if *raw <= u32::MAX as u64 => Some(*raw as u32),
        FieldValue::Int(raw) if *raw >= 0 && *raw <= u32::MAX as i64 => Some(*raw as u32),
        FieldValue::FormKey(fk) => Some(encode_formkey_raw_before_encode(*fk, ctx)),
        _ => None,
    }
}

fn encode_formkey_raw_before_encode(fk: conv_legacy_model::ids::FormKey, ctx: &EncodeContext<'_>) -> u32 {
    let object_id = fk.local & 0x00FF_FFFF;
    if object_id == 0 {
        return 0;
    }
    let master_index = ctx
        .interner
        .resolve(fk.plugin)
        .and_then(|name| ctx.master_map.get(&name.to_ascii_lowercase()).copied())
        .unwrap_or(ctx.own_index);
    (master_index << 24) | object_id
}

fn is_empty_subrecord_marker(entry: &FieldEntry) -> bool {
    matches!(entry.value, FieldValue::None)
        || matches!(&entry.value, FieldValue::Bytes(bytes) if bytes.is_empty())
}

/// Strict check against `Game::as_str()`'s lowercase `"fo4"`. Other casings are a caller bug: debug builds
/// assert, release builds return false.
fn is_fo4_target(target_game: Option<&str>) -> bool {
    let Some(game) = target_game else {
        return false;
    };
    debug_assert!(
        game == game.to_ascii_lowercase().trim(),
        "target_game must be canonical-lowercase (got {game:?}); upstream caller bug"
    );
    game == "fo4"
}

fn force_compressed_for_target(record_sig: &str, target_game: Option<&str>) -> bool {
    if !is_fo4_target(target_game) {
        return false;
    }
    matches!(record_sig, "CELL" | "LAND")
}

fn apply_fo4_ck_payload_limits(
    record_sig: &str,
    subrecords: &mut Vec<ParsedSubrecord>,
    target_game: Option<&str>,
) {
    if !is_fo4_target(target_game) {
        return;
    }

    match record_sig {
        "SCEN" => truncate_scen_contextual_subrecords(subrecords),
        "FURN" => {
            subrecords.retain(|subrecord| {
                subrecord.signature.as_str() != "WBDT" || !subrecord.data.is_empty()
            });
            normalize_fo4_furniture_workbench_data_width(subrecords);
            normalize_fo4_projected_furniture_marker_parameters(subrecords);
        }
        "TERM" => {
            subrecords.retain(|subrecord| {
                subrecord.signature.as_str() != "WBDT" || !subrecord.data.is_empty()
            });
            truncate_subrecords(subrecords, "WBDT", 1);
        }
        "MOVT" => truncate_subrecords(subrecords, "SPED", 112),
        _ => {}
    }
}

fn truncate_scen_contextual_subrecords(subrecords: &mut [ParsedSubrecord]) {
    for index in 0..subrecords.len() {
        let should_truncate = {
            let sig = subrecords[index].signature.as_str();
            let prev_sig = index
                .checked_sub(1)
                .map(|prev| subrecords[prev].signature.as_str());

            matches!(
                (prev_sig, sig),
                (_, "DATA") | (Some("WNAM"), "FNAM") | (Some("PNAM" | "SNAM"), "SCQS")
            )
        };

        let max_len = if subrecords[index].signature.as_str() == "DATA" {
            4
        } else {
            2
        };
        if should_truncate && subrecords[index].data.len() > max_len {
            subrecords[index].data = Bytes::copy_from_slice(&subrecords[index].data[..max_len]);
        }
    }
}

fn truncate_subrecords(subrecords: &mut [ParsedSubrecord], sig: &str, max_len: usize) {
    for subrecord in subrecords {
        if subrecord.signature.as_str() != sig || subrecord.data.len() <= max_len {
            continue;
        }
        subrecord.data = Bytes::copy_from_slice(&subrecord.data[..max_len]);
    }
}

fn normalize_fo4_furniture_workbench_data_width(subrecords: &mut [ParsedSubrecord]) {
    for subrecord in subrecords {
        if subrecord.signature.as_str() != "WBDT" {
            continue;
        }
        let preserve_legacy_tail = subrecord.data.first().copied().unwrap_or_default() == 0
            && subrecord.data.get(1).copied() == Some(u8::MAX);
        let max_len = if preserve_legacy_tail { 2 } else { 1 };
        if subrecord.data.len() > max_len {
            subrecord.data = Bytes::copy_from_slice(&subrecord.data[..max_len]);
        }
    }
}

fn normalize_fo4_projected_furniture_marker_parameters(subrecords: &mut [ParsedSubrecord]) {
    const MARKER_PARAMETERS_ROW_LEN: usize = 24;
    const FO4_MARKER_TAIL_LEN: usize = 3;

    let has_projected_workbench_data = subrecords
        .iter()
        .any(|subrecord| subrecord.signature.as_str() == "WBDT" && subrecord.data.len() == 1);
    if !has_projected_workbench_data {
        return;
    }

    for subrecord in subrecords {
        if subrecord.signature.as_str() != "SNAM"
            || subrecord.data.is_empty()
            || subrecord.data.len() % MARKER_PARAMETERS_ROW_LEN != 0
        {
            continue;
        }

        let mut data = subrecord.data.to_vec();
        for row in data.chunks_exact_mut(MARKER_PARAMETERS_ROW_LEN) {
            row[MARKER_PARAMETERS_ROW_LEN - FO4_MARKER_TAIL_LEN..].fill(u8::MAX);
        }
        subrecord.data = Bytes::from(data);
    }
}

fn encode_pack_package_data_cnam(
    entry: &FieldEntry,
    ctx: &mut EncodeContext<'_>,
) -> Result<Vec<u8>, WriteError> {
    match &entry.value {
        FieldValue::Bytes(raw) => Ok(raw.to_vec()),
        FieldValue::None => Ok(Vec::new()),
        other => encode_value(None, other, None, entry.sig.as_str(), ctx),
    }
}

fn encode_pack_procedure_tree_pnam(
    entry: &FieldEntry,
    ctx: &mut EncodeContext<'_>,
) -> Result<Vec<u8>, WriteError> {
    if let Some(name) = pack_procedure_tree_name(&entry.value, ctx.interner) {
        let mut bytes = name.as_bytes().to_vec();
        bytes.push(0);
        return Ok(bytes);
    }
    encode_value(Some("zstring"), &entry.value, None, entry.sig.as_str(), ctx)
}

fn pack_procedure_tree_name(value: &FieldValue, interner: &StringInterner) -> Option<&'static str> {
    let bytes = match value {
        FieldValue::Bytes(raw) => trim_nul_suffix(raw.as_slice()).to_vec(),
        FieldValue::String(sym) => interner.resolve(*sym)?.as_bytes().to_vec(),
        _ => return None,
    };
    match bytes.as_slice() {
        b"Trav" | b"Travel" => Some("Travel"),
        b"Sand" | b"Sandbox" => Some("Sandbox"),
        b"Foll" | b"Follow" => Some("Follow"),
        b"Wait" => Some("Wait"),
        b"Patr" | b"Patrol" => Some("Patrol"),
        b"Sit" => Some("Sit"),
        b"UseW" | b"UseWeapon" => Some("UseWeapon"),
        b"Rang" | b"Range" => Some("Range"),
        b"Unlo" | b"UnlockDoors" => Some("UnlockDoors"),
        b"Acti" | b"Activate" => Some("Activate"),
        b"Find" => Some("Find"),
        b"Esco" | b"Escort" => Some("Escort"),
        b"Hold" | b"HoldPosition" => Some("HoldPosition"),
        b"Slee" | b"Sleep" => Some("Sleep"),
        b"Guar" | b"Guard" => Some("Guard"),
        b"Eat" => Some("Eat"),
        b"Say" | b"ForceGreet" => Some("ForceGreet"),
        b"Flee" => Some("Flee"),
        b"Head" | b"Headtrack" => Some("Headtrack"),
        b"Orbi" | b"Orbit" => Some("Orbit"),
        b"UseI" | b"UseIdleMarker" => Some("UseIdleMarker"),
        _ => None,
    }
}

fn trim_nul_suffix(mut bytes: &[u8]) -> &[u8] {
    while matches!(bytes.last(), Some(0)) {
        bytes = &bytes[..bytes.len() - 1];
    }
    bytes
}

/// Record-header `form_version` for the target game: 131 for FO4, 581 for Starfield, `None` otherwise (the
/// parser default). Newer Starfield CC masters use 582 but their layouts come from the 581 schema.
fn default_form_version_for_game(game: Option<&str>) -> Option<u16> {
    match game {
        Some("fo4") => Some(131),
        Some("starfield") => Some(581),
        _ => None,
    }
}

/// Replaces the record with the same form_key by deleting it and inserting `record`. Errors with
/// `InsertFailure` when the handle is missing or the raw form_id can't be computed.
pub fn replace_record_native(
    handle_id: u64,
    record: Record,
    schema: &AuthoringSchema,
    interner: &StringInterner,
) -> Result<(), WriteError> {
    let mut store = plugin_handle_store_ref().lock().unwrap();
    let slot = store
        .get_mut(&handle_id)
        .ok_or_else(|| WriteError::InsertFailure(format!("no plugin handle: {handle_id}")))?;
    replace_record_in_slot(slot, record, schema, interner)?;
    slot.apply_write_effect(&WriteEffect::RecordsAddedOrRemoved);
    Ok(())
}

pub fn replace_record_contents_native(
    handle_id: u64,
    record: Record,
    schema: &AuthoringSchema,
    interner: &StringInterner,
) -> Result<bool, WriteError> {
    let mut store = plugin_handle_store_ref().lock().unwrap();
    let slot = store
        .get_mut(&handle_id)
        .ok_or_else(|| WriteError::InsertFailure(format!("no plugin handle: {handle_id}")))?;
    Ok(replace_record_contents_in_slot(slot, record, schema, interner)?.is_some())
}

pub(crate) fn replace_record_in_slot(
    slot: &mut NativePluginSlot,
    record: Record,
    schema: &AuthoringSchema,
    interner: &StringInterner,
) -> Result<(), WriteError> {
    if let Some(parsed_record) = encode_record_for_slot(slot, record, schema, interner)? {
        replace_parsed_record_in_slot(slot, parsed_record);
    }
    Ok(())
}

pub(crate) fn replace_record_contents_in_slot(
    slot: &mut NativePluginSlot,
    record: Record,
    schema: &AuthoringSchema,
    interner: &StringInterner,
) -> Result<Option<u32>, WriteError> {
    let Some(parsed_record) = encode_record_for_slot(slot, record, schema, interner)? else {
        return Ok(None);
    };
    let form_id = parsed_record.form_id;
    Ok(replace_parsed_record_contents_in_slot(slot, parsed_record).then_some(form_id))
}

pub(crate) fn replace_records_in_slot_batch(
    slot: &mut NativePluginSlot,
    records: Vec<Record>,
    schema: &AuthoringSchema,
    interner: &StringInterner,
) -> Result<(), WriteError> {
    replace_records_in_slot_batch_with_encoder(slot, records, |slot, record| {
        encode_record_for_slot(slot, record, schema, interner)
    })
}

fn replace_records_in_slot_batch_with_encoder(
    slot: &mut NativePluginSlot,
    records: Vec<Record>,
    mut encode_record: impl FnMut(
        &mut NativePluginSlot,
        Record,
    ) -> Result<Option<ParsedRecord>, WriteError>,
) -> Result<(), WriteError> {
    let mut parsed_records = Vec::with_capacity(records.len());
    for record in records {
        match encode_record(slot, record) {
            Ok(Some(parsed_record)) => parsed_records.push(parsed_record),
            Ok(None) => {}
            Err(error) => {
                replace_parsed_records_in_slot_batch(slot, parsed_records);
                return Err(error);
            }
        }
    }
    replace_parsed_records_in_slot_batch(slot, parsed_records);
    Ok(())
}

pub(crate) fn replace_records_contents_in_slot(
    slot: &mut NativePluginSlot,
    records: Vec<Record>,
    schema: &AuthoringSchema,
    interner: &StringInterner,
) -> Result<SmallVec<[u32; 4]>, WriteError> {
    let mut parsed_records = Vec::with_capacity(records.len());
    for record in records {
        if let Some(parsed_record) = encode_record_for_slot(slot, record, schema, interner)? {
            parsed_records.push(parsed_record);
        }
    }

    // One traversal of the GRUP tree resolves every record; a per-record recursive scan is O(changed × n).
    Ok(replace_parsed_records_contents_in_slot_batch(
        slot,
        parsed_records,
    ))
}

pub(crate) struct ContentReplaceBatchOutcome {
    pub applied_form_ids: SmallVec<[u32; 4]>,
    pub error: Option<WriteError>,
}

pub(crate) fn replace_records_contents_in_slot_preserving_prefix(
    slot: &mut NativePluginSlot,
    records: Vec<Record>,
    schema: &AuthoringSchema,
    interner: &StringInterner,
) -> ContentReplaceBatchOutcome {
    replace_records_contents_in_slot_preserving_prefix_with_encoder(
        slot,
        records,
        |slot, record| encode_record_for_slot(slot, record, schema, interner),
    )
}

fn replace_records_contents_in_slot_preserving_prefix_with_encoder(
    slot: &mut NativePluginSlot,
    records: Vec<Record>,
    mut encode_record: impl FnMut(
        &mut NativePluginSlot,
        Record,
    ) -> Result<Option<ParsedRecord>, WriteError>,
) -> ContentReplaceBatchOutcome {
    let mut parsed_records = Vec::with_capacity(records.len());
    for record in records {
        match encode_record(slot, record) {
            Ok(Some(parsed_record)) => parsed_records.push(parsed_record),
            Ok(None) => {}
            Err(error) => {
                return ContentReplaceBatchOutcome {
                    applied_form_ids: apply_parsed_content_replacements(slot, parsed_records),
                    error: Some(error),
                };
            }
        }
    }
    ContentReplaceBatchOutcome {
        applied_form_ids: apply_parsed_content_replacements(slot, parsed_records),
        error: None,
    }
}

pub(crate) fn apply_parsed_content_replacements(
    slot: &mut NativePluginSlot,
    parsed_records: Vec<ParsedRecord>,
) -> SmallVec<[u32; 4]> {
    if parsed_records.len() <= 1 {
        return parsed_records
            .into_iter()
            .filter_map(|record| {
                let form_id = record.form_id;
                replace_parsed_record_contents_in_slot(slot, record).then_some(form_id)
            })
            .collect();
    }
    let replacement_ids: HashSet<u32> =
        parsed_records.iter().map(|record| record.form_id).collect();
    if replacement_ids.len() != parsed_records.len()
        || selected_target_ids_have_duplicates(&slot.parsed.root_items, &replacement_ids)
    {
        return parsed_records
            .into_iter()
            .filter_map(|record| {
                let form_id = record.form_id;
                replace_parsed_record_contents_in_slot(slot, record).then_some(form_id)
            })
            .collect();
    }

    let input_order: Vec<u32> = parsed_records.iter().map(|record| record.form_id).collect();
    let applied = replace_parsed_records_contents_in_slot_batch(slot, parsed_records);
    let mut applied: HashSet<u32> = applied.into_iter().collect();
    input_order
        .into_iter()
        .filter(|form_id| applied.remove(form_id))
        .collect()
}

fn selected_target_ids_have_duplicates(items: &[ParsedItem], selected: &HashSet<u32>) -> bool {
    fn visit(items: &[ParsedItem], selected: &HashSet<u32>, seen: &mut HashSet<u32>) -> bool {
        for item in items {
            match item {
                ParsedItem::Record(record) => {
                    if selected.contains(&record.form_id) && !seen.insert(record.form_id) {
                        return true;
                    }
                }
                ParsedItem::Group(group) => {
                    if visit(&group.children, selected, seen) {
                        return true;
                    }
                }
            }
        }
        false
    }

    visit(items, selected, &mut HashSet::with_capacity(selected.len()))
}

pub(crate) fn add_record_in_slot(
    slot: &mut NativePluginSlot,
    record: Record,
    schema: &AuthoringSchema,
    interner: &StringInterner,
) -> Result<(), WriteError> {
    if let Some(parsed_record) = encode_record_for_slot(slot, record, schema, interner)? {
        insert_parsed_record_in_slot(slot, parsed_record);
    }
    Ok(())
}

/// `add_record_in_slot` that keeps built index sections current when it can; `Ok(false)` means every section was dropped instead.
pub(crate) fn add_record_in_slot_indexed(
    slot: &mut NativePluginSlot,
    record: Record,
    schema: &AuthoringSchema,
    interner: &StringInterner,
) -> Result<bool, WriteError> {
    Ok(match encode_record_for_slot(slot, record, schema, interner)? {
        Some(parsed_record) => insert_parsed_record_in_slot_indexed(slot, parsed_record),
        None => true,
    })
}

#[cfg(test)]
pub(crate) fn add_skyrim_navmesh_record_in_slot(
    slot: &mut NativePluginSlot,
    record: Record,
    schema: &AuthoringSchema,
    interner: &StringInterner,
) -> Result<(), WriteError> {
    let Some(parsed_record) = encode_record_for_slot(slot, record, schema, interner)? else {
        return Ok(());
    };
    let nvnm = parsed_record
        .subrecords
        .iter()
        .find(|subrecord| subrecord.signature.as_str() == "NVNM")
        .ok_or_else(|| {
            WriteError::EncodeFailure("Skyrim NAVM has no NVNM subrecord".to_string())
        })?;
    parse_nvnm(nvnm.data.as_ref())
        .map_err(|error| WriteError::EncodeFailure(format!("Skyrim NAVM NVNM: {error}")))?
        .parent;

    insert_parsed_record_in_slot(slot, parsed_record);
    Ok(())
}
pub fn replace_records_native(
    handle_id: u64,
    records: Vec<Record>,
    schema: &AuthoringSchema,
    interner: &StringInterner,
) -> Result<(), WriteError> {
    if records.is_empty() {
        return Ok(());
    }

    let mut store = plugin_handle_store_ref().lock().unwrap();
    let slot = store
        .get_mut(&handle_id)
        .ok_or_else(|| WriteError::InsertFailure(format!("no plugin handle: {handle_id}")))?;
    replace_records_in_slot_batch(slot, records, schema, interner)?;
    slot.apply_write_effect(&WriteEffect::RecordsAddedOrRemoved);
    Ok(())
}

/// Lower-cased master filename to master index; ASCII case-insensitive like `plugin_handle_add_master_native`.
fn build_master_lookup(masters: &[String]) -> HashMap<String, u32> {
    masters
        .iter()
        .enumerate()
        .map(|(i, name)| (name.to_ascii_lowercase(), i as u32))
        .collect()
}

#[cfg(test)]
pub fn encode_field_pub(
    entry: &FieldEntry,
    record_def: Option<&conv_legacy_model::schema::RecordDef>,
    interner: &StringInterner,
) -> Result<Vec<u8>, WriteError> {
    // External callers don't know the target's masters, so FormKey leaves encode as own-plugin (own_index = 0).
    let empty: HashMap<String, u32> = HashMap::new();
    let mut ctx = EncodeContext {
        interner,
        master_map: &empty,
        own_index: 0,
        target_is_localized: false,
        slot: None,
        localized_strings: None,
    };
    encode_field(entry, record_def, &mut ctx)
}

fn encode_field(
    entry: &FieldEntry,
    record_def: Option<&conv_legacy_model::schema::RecordDef>,
    ctx: &mut EncodeContext<'_>,
) -> Result<Vec<u8>, WriteError> {
    let subrec_sig_str = entry.sig.as_str();
    let subrecord_def = record_def.and_then(|record_def| {
        if matches!(
            (record_def.id.as_str(), subrec_sig_str),
            ("TERM", "SNAM") | ("RACE", "BSMS") | ("WRLD", "CNAM")
        ) {
            duplicate_subrecord_def_for_entry(record_def, entry)
        } else {
            record_def.subrecord_def(subrec_sig_str)
        }
    });
    encode_field_with_selected_subrecord_def(entry, record_def, subrecord_def, ctx)
}

fn encode_field_with_selected_subrecord_def(
    entry: &FieldEntry,
    record_def: Option<&conv_legacy_model::schema::RecordDef>,
    subrecord_def: Option<&conv_legacy_model::schema::SubrecordDef>,
    ctx: &mut EncodeContext<'_>,
) -> Result<Vec<u8>, WriteError> {
    let subrec_sig_str = entry.sig.as_str();
    let record_sig = record_def.map(|rd| rd.id.as_str());
    let codec = subrecord_def.and_then(|sd| {
        if sd.kind == "raw" {
            None
        } else {
            sd.codec.as_deref()
        }
    });

    // Bytes emit as-is except for true fixed-size structs: some generated schemas model a fixed prefix
    // plus a variable tail, and truncating those payloads corrupts their internal counts.
    if let FieldValue::Bytes(raw) = &entry.value {
        if is_localized_lstring_subrecord(subrecord_def, codec) {
            if let Some(string_id) = raw_lstring_id(raw) {
                if ctx.target_is_localized {
                    let target_id = localized_string_id_for_unresolved(
                        ctx,
                        record_sig,
                        subrec_sig_str,
                        string_id,
                    );
                    return Ok(target_id.to_le_bytes().to_vec());
                }
                return Ok(unresolved_lstring_placeholder(string_id).into_bytes());
            }
        }
        if raw_bytes_need_variable_tail_passthrough(record_def, subrec_sig_str) {
            return Ok(raw.to_vec());
        }
        // Unions with different-size variants: the `subrecord_fixed_size` clamp below would pick the smaller variant
        // and truncate a valid larger payload. Pass through up to the largest variant and clamp only beyond it.
        if let Some(def) = subrecord_def {
            let sizes = union_variant_sizes(def);
            if sizes.len() > 1 && sizes.iter().any(|&s| s != sizes[0]) {
                let max = sizes.iter().copied().max().unwrap_or(0);
                if raw.len() <= max {
                    return Ok(raw.to_vec());
                }
                return Ok(raw[..max].to_vec());
            }
        }
        if let Some(expected_size) = subrecord_def.and_then(subrecord_fixed_size) {
            if raw.len() > expected_size {
                return Ok(raw[..expected_size].to_vec());
            }
            if raw.len() < expected_size {
                let mut padded = raw.to_vec();
                padded.resize(expected_size, 0);
                return Ok(padded);
            }
        }
        return Ok(raw.to_vec());
    }

    if matches!(entry.value, FieldValue::None) {
        if let Some(expected_size) = subrecord_def
            .and_then(subrecord_fixed_size)
            .or_else(|| codec.and_then(fixed_size_for_codec))
        {
            return Ok(vec![0; expected_size]);
        }
    }

    encode_value(codec, &entry.value, record_sig, subrec_sig_str, ctx)
}

fn scen_tnam_def_for_entry<'a>(
    record_def: &'a conv_legacy_model::schema::RecordDef,
    entry: &FieldEntry,
    seen_body_vnam: bool,
) -> Option<&'a conv_legacy_model::schema::SubrecordDef> {
    if record_def.id != "SCEN" || entry.sig.as_str() != "TNAM" {
        return None;
    }

    let is_template_scene = seen_body_vnam || matches!(entry.value, FieldValue::FormKey(_));
    record_def.subrecords.iter().find(|subrecord| {
        if subrecord.id != "TNAM" {
            return false;
        }
        if is_template_scene {
            subrecord.scope_id.is_none() && subrecord.codec.as_deref() == Some("formid")
        } else {
            subrecord.scope_id.as_deref() == Some("actions")
                && subrecord.codec.as_deref() == Some("float32")
        }
    })
}

fn perk_effect_data_def(
    record_def: &conv_legacy_model::schema::RecordDef,
) -> Option<&conv_legacy_model::schema::SubrecordDef> {
    record_def.subrecords.iter().find(|subrecord| {
        subrecord.id == "DATA" && subrecord.scope_id.as_deref() == Some("effects")
    })
}

fn term_snam_def_for_position(
    record_def: &conv_legacy_model::schema::RecordDef,
    after_marker_model: bool,
) -> Option<&conv_legacy_model::schema::SubrecordDef> {
    record_def.subrecords.iter().find(|subrecord| {
        if subrecord.id != "SNAM" {
            return false;
        }
        if after_marker_model {
            subrecord
                .codec
                .as_deref()
                .is_some_and(|codec| codec.starts_with("array_struct:"))
        } else {
            subrecord.codec.as_deref() == Some("formid")
        }
    })
}

/// Duplicate 4CC slots are told apart by payload shape, not occurrence (an absent earlier optional slot shifts occurrences).
fn duplicate_subrecord_def_for_entry<'a>(
    record_def: &'a conv_legacy_model::schema::RecordDef,
    entry: &FieldEntry,
) -> Option<&'a conv_legacy_model::schema::SubrecordDef> {
    let subrecord_id = entry.sig.as_str();
    let mut candidates = record_def
        .subrecords
        .iter()
        .filter(|subrecord| subrecord.id == subrecord_id);
    let first = candidates.next()?;

    if let FieldValue::Bytes(raw) = &entry.value {
        let mut accepted = std::iter::once(first)
            .chain(candidates)
            .filter(|subrecord| {
                subrecord
                    .codec
                    .as_deref()
                    .and_then(|codec| codec_accepts_payload_length(codec, raw.len()))
                    != Some(false)
            });
        let matching = accepted.next();
        return if matching.is_some() && accepted.next().is_none() {
            matching
        } else {
            Some(first)
        };
    }

    if entry_value_is_formkey_shaped(&entry.value) {
        let mut formid_defs = std::iter::once(first)
            .chain(candidates)
            .filter(|subrecord| is_formid_codec(subrecord.codec.as_deref()));
        let matching = formid_defs.next();
        return if matching.is_some() && formid_defs.next().is_none() {
            matching
        } else {
            Some(first)
        };
    }

    Some(first)
}

/// True for a value that encodes as a raw FormID: a scalar `FormKey`, or a `Struct` wrapping one.
fn entry_value_is_formkey_shaped(value: &FieldValue) -> bool {
    match value {
        FieldValue::FormKey(_) => true,
        FieldValue::Struct(members) => members
            .iter()
            .any(|(_, member)| entry_value_is_formkey_shaped(member)),
        _ => false,
    }
}

fn is_formid_codec(codec: Option<&str>) -> bool {
    matches!(codec, Some("formid") | Some("form_id"))
}

fn is_null_term_looping_sound(
    record_def: &conv_legacy_model::schema::RecordDef,
    entry: &FieldEntry,
    ctx: &EncodeContext<'_>,
) -> bool {
    let Some(subrecord_def) = duplicate_subrecord_def_for_entry(record_def, entry) else {
        return false;
    };
    if subrecord_def.codec.as_deref() != Some("formid") {
        return false;
    }
    matches!(entry.value, FieldValue::None)
        || raw_formid_value_before_encode(&entry.value, ctx) == Some(0)
}

fn is_localized_lstring_subrecord(
    subrecord_def: Option<&conv_legacy_model::schema::SubrecordDef>,
    codec: Option<&str>,
) -> bool {
    codec == Some("lstring") || subrecord_def.is_some_and(|sd| sd.localized)
}

fn raw_lstring_id(raw: &[u8]) -> Option<u32> {
    if raw.len() != 4 {
        return None;
    }
    Some(u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]))
}

fn fixed_size_for_codec(codec: &str) -> Option<usize> {
    match codec {
        "u8" | "i8" | "int8" | "uint8" => Some(1),
        "u16" | "i16" | "int16" | "uint16" => Some(2),
        "u32" | "i32" | "int32" | "uint32" | "f32" | "float" | "float32" | "formid" | "form_id" => {
            Some(4)
        }
        "u64" | "i64" | "int64" | "uint64" | "f64" | "double" => Some(8),
        "empty" => Some(0),
        "zstring" | "lstring" | "bytes" | "raw" | "string" | "lenstring16" | "omod_data"
        | "formid_array" => None,
        other => other
            .strip_prefix("struct:")
            .and_then(fixed_size_for_struct_codec),
    }
}

fn subrecord_fixed_size(subrecord_def: &conv_legacy_model::schema::SubrecordDef) -> Option<usize> {
    subrecord_def
        .codec
        .as_deref()
        .and_then(fixed_size_for_codec)
        .or_else(|| {
            subrecord_def
                .union_variants
                .iter()
                .rev()
                .filter_map(|variant| {
                    variant
                        .codec
                        .as_deref()
                        .or_else(|| (!variant.kind.is_empty()).then_some(variant.kind.as_str()))
                        .and_then(fixed_size_for_codec)
                })
                .next()
        })
}

/// Fixed byte size of each union variant with a computable codec size; variable-size variants are skipped,
/// so the result may be shorter than `union_variants`. Empty for non-union subrecords.
fn union_variant_sizes(
    subrecord_def: &conv_legacy_model::schema::SubrecordDef,
) -> smallvec::SmallVec<[usize; 4]> {
    subrecord_def
        .union_variants
        .iter()
        .filter_map(|variant| {
            variant
                .codec
                .as_deref()
                .or_else(|| (!variant.kind.is_empty()).then_some(variant.kind.as_str()))
                .and_then(fixed_size_for_codec)
        })
        .collect()
}

fn raw_bytes_need_variable_tail_passthrough(
    record_def: Option<&conv_legacy_model::schema::RecordDef>,
    subrec_sig: &str,
) -> bool {
    if matches!(subrec_sig, "NVNM" | "VMAD") {
        return true;
    }

    let Some(subrecord_def) = record_def.and_then(|rd| rd.subrecord_def(subrec_sig)) else {
        return false;
    };
    let Some(codec) = subrecord_def.codec.as_deref() else {
        return false;
    };
    let Some(struct_field_count) = structured_codec_field_count(codec) else {
        return false;
    };

    subrecord_def.fields.len() != struct_field_count
}

fn structured_codec_field_count(codec: &str) -> Option<usize> {
    codec
        .strip_prefix("struct:")
        .or_else(|| codec.strip_prefix("array_struct:"))
        .map(|body| {
            body.split(',')
                .map(str::trim)
                .filter(|part| !part.is_empty())
                .count()
        })
}

fn fixed_size_for_struct_codec(codec: &str) -> Option<usize> {
    let mut total = 0usize;
    for part in codec
        .split(',')
        .map(str::trim)
        .filter(|part| !part.is_empty())
    {
        total += match part {
            "B" | "b" | "u8" | "i8" | "uint8" | "int8" => 1,
            "H" | "h" | "u16" | "i16" | "uint16" | "int16" => 2,
            "I" | "i" | "f" | "u32" | "i32" | "uint32" | "int32" | "float" | "float32"
            | "formid" | "form_id" => 4,
            "Q" | "q" | "d" | "u64" | "i64" | "uint64" | "int64" | "double" => 8,
            _ => return None,
        };
    }
    Some(total)
}

fn encode_value(
    codec: Option<&str>,
    value: &FieldValue,
    record_sig: Option<&str>,
    field_sig: &str,
    ctx: &mut EncodeContext<'_>,
) -> Result<Vec<u8>, WriteError> {
    match value {
        FieldValue::None if matches!(codec, Some("formid") | Some("formid_array")) => {
            Ok(0u32.to_le_bytes().to_vec())
        }

        FieldValue::None => Ok(Vec::new()),

        FieldValue::Bytes(raw) => Ok(raw.to_vec()),

        FieldValue::Bool(b) => Ok(vec![*b as u8]),

        FieldValue::Int(n) => {
            match codec {
                Some("int8") => Ok(vec![(*n as i8) as u8]),
                Some("int16") => Ok((*n as i16).to_le_bytes().to_vec()),
                Some("int64") => Ok(n.to_le_bytes().to_vec()),
                _ => Ok((*n as i32).to_le_bytes().to_vec()),
            }
        }

        FieldValue::Uint(n) => {
            if codec == Some("lstring") {
                let string_id = *n as u32;
                if ctx.target_is_localized {
                    let target_id =
                        localized_string_id_for_unresolved(ctx, record_sig, field_sig, string_id);
                    return Ok(target_id.to_le_bytes().to_vec());
                }
                return Ok(unresolved_lstring_placeholder(string_id).into_bytes());
            }
            match codec {
                Some("uint8") => Ok(vec![*n as u8]),
                Some("uint16") => Ok((*n as u16).to_le_bytes().to_vec()),
                Some("uint64") => Ok(n.to_le_bytes().to_vec()),
                _ => Ok((*n as u32).to_le_bytes().to_vec()),
            }
        }

        FieldValue::Float(f) => Ok(f.to_le_bytes().to_vec()),

        FieldValue::String(sym) => {
            let s = ctx.interner.resolve(*sym).unwrap_or_default();
            if codec == Some("lstring") && ctx.target_is_localized {
                let string_id = localized_string_id_for_text(ctx, record_sig, field_sig, s);
                return Ok(string_id.to_le_bytes().to_vec());
            }
            let mut bytes = s.as_bytes().to_vec();
            // A fixed_string (RACE MTNM "WALK") has its exact width and no terminator.
            if let Some(width) = codec.and_then(|c| c.strip_prefix("fixed_string:")).and_then(|n| n.parse::<usize>().ok()) {
                bytes.resize(width, 0);
                return Ok(bytes);
            }
            bytes.push(0);
            Ok(bytes)
        }

        FieldValue::FormKey(fk) => {
            // Top byte of the on-disk FormID is the master index: 0..N-1 for imported masters, N for the own plugin.
            let object_id = fk.local & 0x00FF_FFFF;
            if object_id == 0 {
                return Ok(0u32.to_le_bytes().to_vec());
            }
            let plugin_name = ctx.interner.resolve(fk.plugin);
            let master_index = plugin_name
                .and_then(|name| ctx.master_map.get(&name.to_ascii_lowercase()).copied())
                .unwrap_or(ctx.own_index);
            if matches!(object_id, 0x0002_47C1 | 0x0002_47C4 | 0x0004_E28E)
                && std::env::var_os("MODBOX_TRACE_0247C1").is_some()
            {
                eprintln!(
                    "[trace_0247c1] ENCODE object_id={object_id:06X} fk.plugin={:?} \
                     master_index={master_index} own_index={}",
                    plugin_name, ctx.own_index
                );
            }
            let raw = (master_index << 24) | object_id;
            Ok(raw.to_le_bytes().to_vec())
        }

        FieldValue::List(items) => {
            // Best-effort: items encode and concatenate; game-specific list encoding is the authoring pipeline's job.
            let mut out = Vec::new();
            for item in items {
                out.extend(encode_value(codec, item, record_sig, field_sig, ctx)?);
            }
            Ok(out)
        }

        FieldValue::Struct(pairs) => {
            let mut out = Vec::new();
            for (_, val) in pairs {
                out.extend(encode_value(None, val, record_sig, field_sig, ctx)?);
            }
            Ok(out)
        }
    }
}

fn localized_string_id_for_unresolved(
    ctx: &mut EncodeContext<'_>,
    record_sig: Option<&str>,
    field_sig: &str,
    source_id: u32,
) -> u32 {
    let table_type = localized_table_type_for_signature(record_sig, field_sig);
    let placeholder = unresolved_lstring_placeholder_text(source_id);
    if let Some(slot) = ctx.slot.as_deref_mut() {
        if localized_id_exists_for_table(slot.strings_ref(), source_id, table_type) {
            return source_id;
        }
        if let Some(string_id) = slot.localized_string_id_for_text(&placeholder, table_type) {
            return string_id;
        }
        return slot.allocate_localized_string_for_text(&placeholder, table_type);
    }
    let Some(strings) = ctx.localized_strings.as_deref_mut() else {
        return source_id;
    };
    if localized_id_exists_for_table(strings, source_id, table_type) {
        return source_id;
    }
    if let Some(string_id) = find_localized_string_id(strings, &placeholder, table_type) {
        return string_id;
    }
    let string_id = next_available_localized_string_id(strings, 1);
    let language = default_language_for_strings(strings);
    strings
        .by_language
        .entry(language)
        .or_default()
        .insert(string_id, placeholder);
    if let Some(table_type) = table_type {
        strings
            .table_types
            .insert(string_id, table_type.to_string());
    }
    string_id
}

fn localized_id_exists_for_table(
    strings: &LocalizedStringsState,
    string_id: u32,
    table_type: Option<&str>,
) -> bool {
    let exists = strings
        .by_language
        .values()
        .any(|table| table.contains_key(&string_id));
    if !exists {
        return false;
    }
    match table_type {
        Some("strings") => strings
            .table_types
            .get(&string_id)
            .is_none_or(|actual_type| actual_type == "strings"),
        Some(expected_type) => strings
            .table_types
            .get(&string_id)
            .is_some_and(|actual_type| actual_type == expected_type),
        None => true,
    }
}

fn localized_string_id_for_text(
    ctx: &mut EncodeContext<'_>,
    record_sig: Option<&str>,
    field_sig: &str,
    text: &str,
) -> u32 {
    let table_type = localized_table_type_for_signature(record_sig, field_sig);
    if let Some(slot) = ctx.slot.as_deref_mut() {
        if let Some(string_id) = slot.localized_string_id_for_text(text, table_type) {
            return string_id;
        }
        return slot.allocate_localized_string_for_text(text, table_type);
    }
    let Some(strings) = ctx.localized_strings.as_deref_mut() else {
        return 0;
    };
    if let Some(string_id) = find_localized_string_id(strings, text, table_type) {
        return string_id;
    }

    let string_id = next_available_localized_string_id(strings, 1);
    let language = default_language_for_strings(strings);
    strings
        .by_language
        .entry(language)
        .or_default()
        .insert(string_id, text.to_string());
    if let Some(table_type) = table_type {
        strings
            .table_types
            .insert(string_id, table_type.to_string());
    }
    string_id
}

fn find_localized_string_id(
    strings: &LocalizedStringsState,
    text: &str,
    table_type: Option<&str>,
) -> Option<u32> {
    let mut languages = Vec::new();
    let default_language = strings.default_language.trim();
    if !default_language.is_empty() {
        languages.push(default_language.to_string());
    }
    if default_language != "en" {
        languages.push("en".to_string());
    }
    let mut rest: Vec<&String> = strings.by_language.keys().collect();
    rest.sort();
    for language in rest {
        if !languages.iter().any(|existing| existing == language) {
            languages.push(language.clone());
        }
    }

    for language in languages {
        let Some(table) = strings.by_language.get(language.as_str()) else {
            continue;
        };
        let mut ids: Vec<u32> = table
            .iter()
            .filter_map(|(string_id, value)| {
                if value != text {
                    return None;
                }
                if let Some(expected_type) = table_type {
                    if strings
                        .table_types
                        .get(string_id)
                        .is_some_and(|actual_type| actual_type != expected_type)
                    {
                        return None;
                    }
                }
                Some(*string_id)
            })
            .collect();
        ids.sort_unstable();
        if let Some(id) = ids.first() {
            return Some(*id);
        }
    }
    None
}

fn next_available_localized_string_id(
    strings: &LocalizedStringsState,
    preferred_start: u32,
) -> u32 {
    let mut used: std::collections::HashSet<u32> = strings.table_types.keys().copied().collect();
    for table in strings.by_language.values() {
        used.extend(table.keys().copied());
    }
    let mut candidate = preferred_start;
    while used.contains(&candidate) {
        candidate = candidate.saturating_add(1);
        if candidate == u32::MAX {
            return candidate;
        }
    }
    candidate
}

fn default_language_for_strings(strings: &mut LocalizedStringsState) -> String {
    let language = strings.default_language.trim();
    if !language.is_empty() {
        return language.to_string();
    }
    strings.default_language = "en".to_string();
    "en".to_string()
}

pub(crate) fn localized_table_type_for_signature(
    record_sig: Option<&str>,
    signature: &str,
) -> Option<&'static str> {
    // Mirrors esp::io::table_type_for_localized_signature; keep the two in lockstep.
    // LSCR.DESC and RNAM are plain STRINGS in FO4. BOOK.CNAM and QUST.CNAM read from DLSTRINGS.
    match (record_sig, signature) {
        (Some("TERM"), "ITXT" | "RNAM") | (Some("MESG"), "DESC" | "ITXT") => Some("strings"),
        (Some("LSCR"), "DESC") => Some("strings"),
        (Some("BOOK"), "CNAM") => Some("dlstrings"),
        (Some("QUST"), "CNAM") => Some("dlstrings"),
        (_, signature) => match signature {
            "DESC" | "ITXT" => Some("dlstrings"),
            "NAM1" => Some("ilstrings"),
            "RNAM" => Some("strings"),
            _ => Some("strings"),
        },
    }
}

fn unresolved_lstring_placeholder_text(string_id: u32) -> String {
    format!("LOC_{string_id:08X}")
}

fn unresolved_lstring_placeholder(string_id: u32) -> String {
    format!("{}\0", unresolved_lstring_placeholder_text(string_id))
}

#[path = "target_write/formlink_gate.rs"]
pub(crate) mod formlink_gate;

#[path = "target_write/enum_gate.rs"]
pub(crate) mod enum_gate;

#[path = "target_write/null_slot_gate.rs"]
pub(crate) mod null_slot_gate;

#[cfg(test)]
#[path = "target_write/interior_tests.rs"]
mod interior_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use conv_legacy_model::ids::{FormKey, SigCode, SubrecordSig};
    use conv_legacy_model::record::{FieldEntry, FieldValue, Record, RecordFlags};
    use conv_legacy_model::schema::AuthoringSchema;
    use conv_legacy_model::sym::StringInterner;
    use esp_authoring_core::plugin_runtime::{plugin_handle_new_native, plugin_handle_store_ref};

    fn fo4_schema() -> std::sync::Arc<AuthoringSchema> {
        AuthoringSchema::for_game("fo4").expect("fo4 schema")
    }

    fn starfield_schema() -> std::sync::Arc<AuthoringSchema> {
        AuthoringSchema::for_game("starfield").expect("starfield schema")
    }

    fn no_masters() -> HashMap<String, u32> {
        HashMap::new()
    }

    fn fo4_master_map() -> HashMap<String, u32> {
        let mut master_map = HashMap::new();
        for (i, master) in [
            "Fallout4.esm",
            "DLCRobot.esm",
            "DLCworkshop01.esm",
            "DLCCoast.esm",
            "DLCworkshop02.esm",
            "DLCworkshop03.esm",
            "DLCNukaWorld.esm",
        ]
        .iter()
        .enumerate()
        {
            master_map.insert(master.to_ascii_lowercase(), i as u32);
        }
        master_map
    }

    fn tpta_bytes(slots: &[u32]) -> Vec<u8> {
        let mut bytes = Vec::new();
        for slot in slots {
            bytes.extend_from_slice(&slot.to_le_bytes());
        }
        bytes
    }

    fn tpta_slots_from_record(record: &ParsedRecord) -> Vec<u32> {
        let tpta = record
            .subrecords
            .iter()
            .find(|subrecord| subrecord.signature.as_str() == "TPTA")
            .expect("TPTA subrecord");
        tpta.data
            .chunks_exact(4)
            .map(|chunk| u32::from_le_bytes(chunk.try_into().unwrap()))
            .collect()
    }

    fn scen_test_field(sig: &str, value: FieldValue) -> FieldEntry {
        FieldEntry {
            sig: SubrecordSig::from_str(sig).unwrap(),
            value,
        }
    }

    fn encode_scen_for_test(
        interner: &StringInterner,
        fields: Vec<FieldEntry>,
        own_index: u32,
    ) -> ParsedRecord {
        let schema = fo4_schema();
        let mut record = Record::new(
            SigCode::from_str("SCEN").unwrap(),
            FormKey::parse("000800@Test.esm", interner).unwrap(),
        );
        record.fields.extend(fields);
        let master_map = no_masters();
        let mut ctx = EncodeContext {
            interner,
            master_map: &master_map,
            own_index,
            target_is_localized: false,
            slot: None,
            localized_strings: None,
        };
        encode_record_for_target(record, &schema, &mut ctx, Some("fo4"))
            .unwrap()
            .expect("SCEN should be encoded")
    }

    fn scen_tnam_payloads(record: &ParsedRecord) -> Vec<Vec<u8>> {
        record
            .subrecords
            .iter()
            .filter(|subrecord| subrecord.signature.as_str() == "TNAM")
            .map(|subrecord| subrecord.data.to_vec())
            .collect()
    }

    #[test]
    fn final_encode_redirects_npc_struct_tpta_self_slots_to_default_template() {
        let interner = StringInterner::new();
        let schema = fo4_schema();
        let master_map = fo4_master_map();
        let mut record = Record::new(
            SigCode::from_str("NPC_").unwrap(),
            FormKey::parse("03D628@SeventySix.esm", &interner).unwrap(),
        );
        record.fields.push(FieldEntry {
            sig: SubrecordSig::from_str("TPLT").unwrap(),
            value: FieldValue::Bytes(SmallVec::from_vec(0x0003D628_u32.to_le_bytes().to_vec())),
        });
        let self_fk = FormKey::parse("03D628@SeventySix.esm", &interner).unwrap();
        let tpta_names = [
            "traits",
            "stats",
            "factions",
            "spells",
            "ai_data",
            "ai_packages",
            "model_animation",
            "base_data",
            "inventory",
            "script",
            "def_package_list",
            "attack_data",
            "keywords",
        ];
        let mut fields = Vec::new();
        for (index, name) in tpta_names.iter().enumerate() {
            let value = match index {
                0 => FieldValue::FormKey(self_fk),
                1 => FieldValue::Uint(0x0703D628),
                2 => FieldValue::Uint(0x0003D628),
                _ => FieldValue::Uint(0),
            };
            fields.push((interner.intern(name), value));
        }
        record.fields.push(FieldEntry {
            sig: SubrecordSig::from_str("TPTA").unwrap(),
            value: FieldValue::Struct(fields),
        });
        let mut ctx = EncodeContext {
            interner: &interner,
            master_map: &master_map,
            own_index: 7,
            target_is_localized: false,
            slot: None,
            localized_strings: None,
        };

        let parsed = encode_record_for_target(record, &schema, &mut ctx, Some("fo4"))
            .unwrap()
            .expect("record kept");

        let slots = tpta_slots_from_record(&parsed);
        assert_eq!(slots[0], 0x0003D628);
        assert_eq!(slots[1], 0x0003D628);
        assert_eq!(slots[2], 0x0003D628);
        assert!(!slots.contains(&0x0703D628));
    }

    #[test]
    fn final_encode_redirects_npc_byte_tpta_self_slots_to_default_template() {
        let interner = StringInterner::new();
        let schema = fo4_schema();
        let master_map = fo4_master_map();
        let mut record = Record::new(
            SigCode::from_str("NPC_").unwrap(),
            FormKey::parse("03D628@SeventySix.esm", &interner).unwrap(),
        );
        record.fields.push(FieldEntry {
            sig: SubrecordSig::from_str("TPLT").unwrap(),
            value: FieldValue::Bytes(SmallVec::from_vec(0x0003D628_u32.to_le_bytes().to_vec())),
        });
        record.fields.push(FieldEntry {
            sig: SubrecordSig::from_str("TPTA").unwrap(),
            value: FieldValue::Bytes(SmallVec::from_vec(tpta_bytes(&[
                0x0703D628, 0x0703D628, 0x0003D628, 0, 0, 0x0703D628, 0, 0, 0, 0, 0, 0, 0,
            ]))),
        });
        let mut ctx = EncodeContext {
            interner: &interner,
            master_map: &master_map,
            own_index: 7,
            target_is_localized: false,
            slot: None,
            localized_strings: None,
        };

        let parsed = encode_record_for_target(record, &schema, &mut ctx, Some("fo4"))
            .unwrap()
            .expect("record kept");

        let slots = tpta_slots_from_record(&parsed);
        assert_eq!(slots[0], 0x0003D628);
        assert_eq!(slots[1], 0x0003D628);
        assert_eq!(slots[2], 0x0003D628);
        assert_eq!(slots[5], 0x0003D628);
        assert!(!slots.contains(&0x0703D628));
    }

    // An FO76 LCEP row is 12 bytes (I,I,B,B,B,B); FKs remap to the own-plugin prefix 07.
    #[test]
    fn lcep_round_trips_multi_row_preserving_flags_and_count() {
        use crate::source_read::decode_subrecord;
        let interner = StringInterner::new();
        let src_hex = "862e8500852e850000000000\
                       842e85008cdb850001000000\
                       872e8500842e850001000000\
                       852e85008cdb850001000000";
        let data: Vec<u8> = (0..src_hex.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&src_hex[i..i + 2], 16).unwrap())
            .collect();
        assert_eq!(data.len(), 48);

        let decoded = decode_subrecord(
            "LCTN",
            "LCEP",
            "array_struct:I,I,B,B,B,B",
            &data,
            &[],
            "SeventySix.esm",
            None,
            &interner,
        )
        .unwrap();
        let FieldValue::List(rows) = &decoded else {
            panic!("LCEP must decode to List, got {decoded:?}");
        };
        assert_eq!(rows.len(), 4, "4 source rows");

        let mut master_map = HashMap::new();
        for (i, m) in [
            "Fallout4.esm",
            "DLCRobot.esm",
            "DLCworkshop01.esm",
            "DLCCoast.esm",
            "DLCworkshop02.esm",
            "DLCworkshop03.esm",
            "DLCNukaWorld.esm",
        ]
        .iter()
        .enumerate()
        {
            master_map.insert(m.to_ascii_lowercase(), i as u32);
        }
        let schema = AuthoringSchema::for_game("fo4").expect("fo4 schema");

        // Run normalize: a bare encode skips the tail-field handling production goes through.
        let mut record = Record::new(
            conv_legacy_model::ids::SigCode::from_str("LCTN").unwrap(),
            conv_legacy_model::ids::FormKey::parse("7F1E8D@SeventySix.esm", &interner).unwrap(),
        );
        record.fields.push(FieldEntry {
            sig: conv_legacy_model::ids::SubrecordSig::from_str("LCEP").unwrap(),
            value: decoded,
        });
        let normalizer = conv_legacy_model::target_normalize::TargetRecordNormalizer::target_only_with_interner(
            &schema, &interner,
        );
        let normalized = match normalizer.normalize(record) {
            conv_legacy_model::target_normalize::TargetRecordNormalization::Keep(r) => r,
            _ => panic!("LCTN must be kept"),
        };
        let lcep_entry = normalized
            .fields
            .iter()
            .find(|e| e.sig.as_str() == "LCEP")
            .expect("LCEP survives normalize");

        let out = encode_field_for_test(
            lcep_entry,
            schema.record_def("LCTN"),
            &interner,
            &master_map,
            7,
            false,
        )
        .unwrap();

        assert_eq!(
            out.len(),
            48,
            "LCEP must survive decode->normalize->encode at 4×12=48 bytes, got {} \
             (the #16b flag-byte-drop / row-collapse bug)",
            out.len()
        );
        assert_eq!(&out[0..4], &0x0785_2E86u32.to_le_bytes(), "row0 ref -> 07");
        assert_eq!(&out[4..8], &0x0785_2E85u32.to_le_bytes(), "row0 par -> 07");
        assert_eq!(&out[8..12], &[0, 0, 0, 0], "row0 flags+unknown preserved");
        assert_eq!(&out[20..24], &[1, 0, 0, 0], "row1 flags+unknown preserved");
        assert_eq!(
            &out[24..28],
            &0x0785_2E87u32.to_le_bytes(),
            "row2 ref -> 07"
        );
    }

    #[test]
    fn offset_record_nvnm_geometry_shifts_verts_grid_waypoints_not_parent() {
        use esp_authoring_core::nvnm::{NvnmGrid, NvnmGridCell, NvnmParent, NvnmPayload, NvnmTriangle, NvnmVertex, NvnmWaypoint};
        let payload = NvnmPayload {
            version: 15,
            flags: 0,
            parent: NvnmParent::Exterior {
                world: 0x0125_DA15,
                grid_x: -1,
                grid_y: -1,
            },
            vertices: vec![
                NvnmVertex {
                    x: -4096.0,
                    y: -4096.0,
                    z: 18000.0,
                },
                NvnmVertex {
                    x: -2000.0,
                    y: -3000.0,
                    z: 18100.0,
                },
                NvnmVertex {
                    x: -1000.0,
                    y: -1000.0,
                    z: 18050.0,
                },
            ],
            triangles: vec![NvnmTriangle {
                vertices: [0, 1, 2],
                links: [-1; 3],
                cover_marker: [0; 9],
                flags: 0,
            }],
            edge_links: vec![],
            door_refs: vec![],
            cover_array: vec![],
            cover_triangle_mappings: vec![],
            waypoints: vec![NvnmWaypoint {
                x: -1500.0,
                y: -1500.0,
                z: 18075.0,
                triangle: 0,
                flags: 0,
            }],
            grid: NvnmGrid {
                divisor: 2,
                grid_size_x: 2048.0,
                grid_size_y: 2048.0,
                bounds_min_x: -4096.0,
                bounds_min_y: -4096.0,
                bounds_min_z: 18000.0,
                bounds_max_x: -1000.0,
                bounds_max_y: -1000.0,
                bounds_max_z: 18100.0,
                cells: vec![NvnmGridCell::default(); 4],
            },
        };

        let mut record = conv_translate::rec::TRec {
            sig: *b"NAVM",
            key: conv_translate::site::FormKey { plugin: 0, local: 0x000900 },
            flags: 0,
            version_control: 0,
            form_version: 131,
            version2: 0,
            subs: vec![conv_core::plugin::Sub { sig: *b"NVNM", data: write_nvnm(&payload) }],
            sites: Vec::new(),
            warnings: Vec::new(),
        };

        let shifted =
            offset_record_nvnm_geometry(&mut record, [2048.0, 2048.0, 0.0]).expect("offset NVNM");
        assert_eq!(shifted, 1);

        let got = parse_nvnm(&record.subs[0].data).expect("parse shifted NVNM");

        assert_eq!(got.vertices[0].x, -2048.0);
        assert_eq!(got.vertices[0].y, -2048.0);
        assert_eq!(got.vertices[0].z, 18000.0);
        assert_eq!(got.vertices[2].x, 1048.0);
        assert_eq!(got.grid.bounds_min_x, -2048.0);
        assert_eq!(got.grid.bounds_max_y, 1048.0);
        assert_eq!(got.grid.bounds_min_z, 18000.0);
        assert_eq!(got.waypoints[0].x, 548.0);
        assert_eq!(got.waypoints[0].y, 548.0);
        assert_eq!(
            got.parent,
            NvnmParent::Exterior {
                world: 0x0125_DA15,
                grid_x: -1,
                grid_y: -1
            }
        );
        assert_eq!(got.triangles[0].vertices, [0, 1, 2]);
    }

    fn encode_field_for_test(
        entry: &FieldEntry,
        record_def: Option<&conv_legacy_model::schema::RecordDef>,
        interner: &StringInterner,
        master_map: &HashMap<String, u32>,
        own_index: u32,
        target_is_localized: bool,
    ) -> Result<Vec<u8>, WriteError> {
        let mut strings = LocalizedStringsState {
            default_language: "en".to_string(),
            ..LocalizedStringsState::default()
        };
        let localized_strings = target_is_localized.then_some(&mut strings);
        let mut ctx = EncodeContext {
            interner,
            master_map,
            own_index,
            target_is_localized,
            slot: None,
            localized_strings,
        };
        encode_field(entry, record_def, &mut ctx)
    }

    fn localized_strings_for_test() -> LocalizedStringsState {
        LocalizedStringsState {
            default_language: "en".to_string(),
            ..LocalizedStringsState::default()
        }
    }

    fn encode_localized_field_with_strings(
        entry: &FieldEntry,
        record_def: Option<&conv_legacy_model::schema::RecordDef>,
        interner: &StringInterner,
        strings: &mut LocalizedStringsState,
    ) -> Vec<u8> {
        let master_map = no_masters();
        let mut ctx = EncodeContext {
            interner,
            master_map: &master_map,
            own_index: 0,
            target_is_localized: true,
            slot: None,
            localized_strings: Some(strings),
        };
        encode_field(entry, record_def, &mut ctx).unwrap()
    }

    fn assert_localized_entry(
        strings: &LocalizedStringsState,
        string_id: u32,
        expected_text: &str,
        expected_table_type: &str,
    ) {
        assert_eq!(
            strings
                .by_language
                .get("en")
                .and_then(|table| table.get(&string_id))
                .map(String::as_str),
            Some(expected_text)
        );
        assert_eq!(
            strings.table_types.get(&string_id).map(String::as_str),
            Some(expected_table_type)
        );
    }

    #[test]
    fn encode_scalar_field_values_as_little_endian_payloads() {
        let interner = StringInterner::new();
        let schema = fo4_schema();
        let record_def = schema.record_def("WEAP");
        let edid_sig = SubrecordSig::from_str("EDID").unwrap();
        for (name, value, expected) in [
            ("bool_true", FieldValue::Bool(true), vec![1u8]),
            ("bool_false", FieldValue::Bool(false), vec![0u8]),
            ("uint32", FieldValue::Uint(42), 42u32.to_le_bytes().to_vec()),
            ("int32", FieldValue::Int(-7), (-7i32).to_le_bytes().to_vec()),
            (
                "float32",
                FieldValue::Float(1.5),
                1.5f32.to_le_bytes().to_vec(),
            ),
            (
                "zstring",
                FieldValue::String(interner.intern("TestWeap")),
                b"TestWeap\0".to_vec(),
            ),
            (
                "bytes_passthrough",
                FieldValue::Bytes(smallvec::smallvec![0xDE, 0xAD, 0xBE, 0xEF]),
                vec![0xDE, 0xAD, 0xBE, 0xEF],
            ),
        ] {
            let entry = FieldEntry {
                sig: edid_sig,
                value,
            };
            let bytes =
                encode_field_for_test(&entry, record_def, &interner, &no_masters(), 0, false)
                    .unwrap();
            assert_eq!(bytes, expected, "{name}");
        }
        let race = schema.record_def("RACE");
        let mtnm = FieldEntry { sig: SubrecordSig::from_str("MTNM").unwrap(), value: FieldValue::String(interner.intern("WALK")) };
        assert_eq!(encode_field_for_test(&mtnm, race, &interner, &no_masters(), 0, false).unwrap(), b"WALK", "fixed_string:4");
    }

    #[test]
    fn encode_perk_keeps_effect_conditions_scoped_and_entry_data_three_bytes() {
        let interner = StringInterner::new();
        let schema = fo4_schema();
        let mut record = Record::new(
            SigCode::from_str("PERK").unwrap(),
            FormKey::parse("000800@Test.esm", &interner).unwrap(),
        );
        let field = |sig: &str, bytes: Vec<u8>| FieldEntry {
            sig: SubrecordSig::from_str(sig).unwrap(),
            value: FieldValue::Bytes(SmallVec::from_vec(bytes)),
        };
        let mut top_condition = vec![0_u8; 32];
        top_condition[8..10].copy_from_slice(&72_u16.to_le_bytes());
        let mut effect_condition = vec![0_u8; 32];
        effect_condition[8..10].copy_from_slice(&494_u16.to_le_bytes());
        record.fields.extend([
            field("EDID", b"ScopedPerk\0".to_vec()),
            field("CTDA", top_condition),
            field("DATA", vec![0, 0, 1, 1, 0]),
            field("PRKE", vec![2, 0, 0]),
            field("DATA", vec![35, 3, 3]),
            field("PRKC", vec![1]),
            field("CTDA", effect_condition),
            field("EPFT", vec![1]),
            field("EPFD", 1.2_f32.to_le_bytes().to_vec()),
            FieldEntry {
                sig: SubrecordSig::from_str("PRKF").unwrap(),
                value: FieldValue::None,
            },
        ]);
        let master_map = no_masters();
        let mut ctx = EncodeContext {
            interner: &interner,
            master_map: &master_map,
            own_index: 0,
            target_is_localized: false,
            slot: None,
            localized_strings: None,
        };

        let parsed = encode_record_for_target(record, &schema, &mut ctx, Some("fo4"))
            .unwrap()
            .expect("PERK should encode");

        assert_eq!(
            parsed
                .subrecords
                .iter()
                .map(|subrecord| subrecord.signature.as_str())
                .collect::<Vec<_>>(),
            vec![
                "EDID", "CTDA", "DATA", "PRKE", "DATA", "PRKC", "CTDA", "EPFT", "EPFD", "PRKF",
            ]
        );
        let effect_data = parsed
            .subrecords
            .iter()
            .skip_while(|subrecord| subrecord.signature.as_str() != "PRKE")
            .find(|subrecord| subrecord.signature.as_str() == "DATA")
            .expect("entry-point DATA");
        assert_eq!(effect_data.data.as_ref(), &[35, 3, 3]);
    }

    #[test]
    fn fo76_term_znam_survives_source_decode_and_target_write() {
        let marker_parameters =
            hex::decode("0000803F00006CC20000803F0000000000000000FF010000").unwrap();
        let raw_source = ParsedRecord {
            signature: SmolStr::new_static("TERM"),
            form_id: 0x0072_6E6C,
            flags: 0,
            version_control: 0,
            form_version: Some(208),
            version2: Some(1),
            subrecords: vec![
                ParsedSubrecord {
                    signature: SmolStr::new_static("EDID"),
                    data: Bytes::from_static(b"Storm_UpperAtrium_ClinicTerminal\0"),
                    semantic_type: None,
                },
                ParsedSubrecord {
                    signature: SmolStr::new_static("XMRK"),
                    data: Bytes::from_static(b"Markers\\MarkerDeskTerminal3rdP.nif\0"),
                    semantic_type: None,
                },
                ParsedSubrecord {
                    signature: SmolStr::new_static("ZNAM"),
                    data: Bytes::from(marker_parameters.clone()),
                    semantic_type: None,
                },
            ],
            raw_payload: None,
            parse_error: None,
        };
        let source_schema = AuthoringSchema::for_game("fo76").expect("fo76 schema");
        let interner = StringInterner::new();
        let source_form_key = FormKey::parse("726E6C@SeventySix.esm", &interner).unwrap();
        let record = crate::source_read::decode_record_from_parsed(
            &raw_source,
            &source_form_key,
            &source_schema,
            &[],
            "SeventySix.esm",
            None,
            false,
            &interner,
        )
        .unwrap();
        let master_map = fo4_master_map();
        let mut ctx = EncodeContext {
            interner: &interner,
            master_map: &master_map,
            own_index: 7,
            target_is_localized: false,
            slot: None,
            localized_strings: None,
        };

        let parsed = encode_record_for_target(record, &fo4_schema(), &mut ctx, Some("fo4"))
            .unwrap()
            .expect("TERM should encode");
        let snam = parsed
            .subrecords
            .iter()
            .filter(|subrecord| subrecord.signature.as_str() == "SNAM")
            .collect::<Vec<_>>();
        assert_eq!(snam.len(), 1);
        assert_eq!(snam[0].data.as_ref(), marker_parameters.as_slice());
    }

    #[test]
    fn duplicate_subrecord_def_for_entry_picks_formid_wrld_cnam_for_a_formkey_value() {
        let schema = starfield_schema();
        let record_def = schema
            .record_def("WRLD")
            .expect("starfield WRLD record_def");
        let cnam_defs = record_def
            .subrecords
            .iter()
            .filter(|subrecord| subrecord.id == "CNAM")
            .collect::<Vec<_>>();
        assert_eq!(
            cnam_defs.len(),
            2,
            "expected the schema fixture (two WRLD.CNAM defs) this test relies on"
        );
        assert_eq!(cnam_defs[0].codec.as_deref(), Some("zstring"));
        assert_eq!(cnam_defs[1].codec.as_deref(), Some("formid"));

        let interner = StringInterner::new();
        let entry = FieldEntry {
            sig: SubrecordSig::from_str("CNAM").unwrap(),
            value: FieldValue::FormKey(FormKey::parse("00015F@Starfield.esm", &interner).unwrap()),
        };

        let selected = duplicate_subrecord_def_for_entry(record_def, &entry)
            .expect("a CNAM def should be selected");
        assert_eq!(selected.codec.as_deref(), Some("formid"));
        assert_eq!(
            selected.scope_id, None,
            "the Climate def is unscoped, unlike the base_form_components zstring def"
        );
    }

    #[test]
    fn encode_race_preserves_scale_and_range_rows_without_padding() {
        let interner = StringInterner::new();
        let schema = fo4_schema();
        let mut record = Record::new(
            SigCode::from_str("RACE").unwrap(),
            FormKey::parse("7AC578@SeventySix.esm", &interner).unwrap(),
        );
        record.fields.extend([
            FieldEntry {
                sig: SubrecordSig::from_str("EDID").unwrap(),
                value: FieldValue::Bytes(SmallVec::from_slice(b"FishermanRace\0")),
            },
            FieldEntry {
                sig: SubrecordSig::from_str("NAM0").unwrap(),
                value: FieldValue::None,
            },
            FieldEntry {
                sig: SubrecordSig::from_str("BSMP").unwrap(),
                value: FieldValue::Uint(0),
            },
            FieldEntry {
                sig: SubrecordSig::from_str("BSMB").unwrap(),
                value: FieldValue::String(interner.intern("MaleScale")),
            },
            FieldEntry {
                sig: SubrecordSig::from_str("BSMS").unwrap(),
                value: FieldValue::Bytes(SmallVec::from_vec(vec![0x11; 36])),
            },
            FieldEntry {
                sig: SubrecordSig::from_str("BMMP").unwrap(),
                value: FieldValue::Uint(0),
            },
            FieldEntry {
                sig: SubrecordSig::from_str("BSMB").unwrap(),
                value: FieldValue::String(interner.intern("MaleRange")),
            },
            FieldEntry {
                sig: SubrecordSig::from_str("BSMS").unwrap(),
                value: FieldValue::Bytes(SmallVec::from_vec(vec![0x22; 16])),
            },
        ]);
        let master_map = no_masters();
        let mut ctx = EncodeContext {
            interner: &interner,
            master_map: &master_map,
            own_index: 0,
            target_is_localized: false,
            slot: None,
            localized_strings: None,
        };

        let parsed = encode_record_for_target(record, &schema, &mut ctx, Some("fo4"))
            .unwrap()
            .expect("RACE should encode");
        let lengths = parsed
            .subrecords
            .iter()
            .filter(|subrecord| subrecord.signature.as_str() == "BSMS")
            .map(|subrecord| subrecord.data.len())
            .collect::<Vec<_>>();
        assert_eq!(lengths, vec![36, 16]);
    }

    #[test]
    fn encode_term_omits_null_looping_sound_and_keeps_marker_parameters() {
        let interner = StringInterner::new();
        let schema = fo4_schema();
        let marker_parameters =
            hex::decode("0000803F00006CC20000803F0000000000000000FF010000").unwrap();
        let mut record = Record::new(
            SigCode::from_str("TERM").unwrap(),
            FormKey::parse("85D9AA@SeventySix.esm", &interner).unwrap(),
        );
        record.fields.extend([
            FieldEntry {
                sig: SubrecordSig::from_str("SNAM").unwrap(),
                value: FieldValue::Bytes(SmallVec::from_vec(vec![0; 4])),
            },
            FieldEntry {
                sig: SubrecordSig::from_str("FNAM").unwrap(),
                value: FieldValue::Bytes(SmallVec::from_vec(vec![0; 2])),
            },
            FieldEntry {
                sig: SubrecordSig::from_str("XMRK").unwrap(),
                value: FieldValue::Bytes(SmallVec::from_vec(
                    b"Markers\\MarkerWallTerminal3rdP.nif\0".to_vec(),
                )),
            },
            FieldEntry {
                sig: SubrecordSig::from_str("SNAM").unwrap(),
                value: FieldValue::Bytes(SmallVec::from_vec(marker_parameters.clone())),
            },
        ]);
        let master_map = no_masters();
        let mut ctx = EncodeContext {
            interner: &interner,
            master_map: &master_map,
            own_index: 0,
            target_is_localized: false,
            slot: None,
            localized_strings: None,
        };

        let parsed = encode_record_for_target(record, &schema, &mut ctx, Some("fo4"))
            .unwrap()
            .expect("TERM should be encoded");
        let snam = parsed
            .subrecords
            .iter()
            .filter(|subrecord| subrecord.signature.as_str() == "SNAM")
            .collect::<Vec<_>>();

        assert_eq!(snam.len(), 1);
        assert_eq!(snam[0].data.as_ref(), marker_parameters.as_slice());
    }

    #[test]
    fn encode_formid_array_preserves_null_slots() {
        let interner = StringInterner::new();
        let fallout4 = interner.intern("Fallout4.esm");
        let own_plugin = interner.intern("MyMod.esp");
        let mut master_map = HashMap::new();
        master_map.insert("fallout4.esm".to_string(), 0);
        let mut ctx = EncodeContext {
            interner: &interner,
            master_map: &master_map,
            own_index: 1,
            target_is_localized: false,
            slot: None,
            localized_strings: None,
        };
        let value = FieldValue::List(vec![
            FieldValue::FormKey(FormKey {
                local: 0x12_3456,
                plugin: fallout4,
            }),
            FieldValue::None,
            FieldValue::FormKey(FormKey {
                local: 0x00_0800,
                plugin: own_plugin,
            }),
        ]);

        let bytes = encode_value(Some("formid_array"), &value, None, "SNAM", &mut ctx).unwrap();

        assert_eq!(bytes.len(), 12);
        assert_eq!(
            u32::from_le_bytes(bytes[0..4].try_into().unwrap()),
            0x0012_3456
        );
        assert_eq!(u32::from_le_bytes(bytes[4..8].try_into().unwrap()), 0);
        assert_eq!(
            u32::from_le_bytes(bytes[8..12].try_into().unwrap()),
            0x0100_0800
        );
    }

    #[test]
    fn encode_unresolved_lstring_ids_allocate_placeholders_for_localized_target() {
        let interner = StringInterner::new();
        let schema = fo4_schema();
        for (name, record_sig, field_sig, value, source_id, placeholder, table) in [
            (
                "unresolved_uint",
                "WEAP",
                "FULL",
                FieldValue::Uint(0x6102_9A71),
                0x6102_9A71_u32,
                "LOC_61029A71",
                "strings",
            ),
            (
                "raw_lstring_bytes",
                "WEAP",
                "FULL",
                FieldValue::Bytes(SmallVec::from_slice(&0x6100_B7F4_u32.to_le_bytes())),
                0x6100_B7F4,
                "LOC_6100B7F4",
                "strings",
            ),
            (
                "raw_dlstring_bytes",
                "PERK",
                "DESC",
                FieldValue::Bytes(SmallVec::from_slice(&0x8100_1CF0_u32.to_le_bytes())),
                0x8100_1CF0,
                "LOC_81001CF0",
                "dlstrings",
            ),
        ] {
            let entry = FieldEntry {
                sig: SubrecordSig::from_str(field_sig).unwrap(),
                value,
            };
            let mut strings = localized_strings_for_test();
            let bytes = encode_localized_field_with_strings(
                &entry,
                schema.record_def(record_sig),
                &interner,
                &mut strings,
            );

            let string_id = u32::from_le_bytes(bytes.try_into().unwrap());
            assert_ne!(string_id, source_id, "{name}");
            assert_localized_entry(&strings, string_id, placeholder, table);
        }
    }

    #[test]
    fn encode_localized_lstrings_reuse_seeded_ids_and_allocate_new_ones() {
        {
            let interner = StringInterner::new();
            let schema = fo4_schema();
            let record_def = schema.record_def("WEAP");
            let sig = SubrecordSig::from_str("FULL").unwrap();
            let entry = FieldEntry {
                sig,
                value: FieldValue::Uint(0x1234),
            };
            let mut strings = localized_strings_for_test();
            strings
                .by_language
                .entry("en".to_string())
                .or_default()
                .insert(0x1234, "Seeded Name".to_string());
            strings.table_types.insert(0x1234, "strings".to_string());
            let bytes =
                encode_localized_field_with_strings(&entry, record_def, &interner, &mut strings);

            assert_eq!(bytes, 0x1234_u32.to_le_bytes());
        }
        {
            let interner = StringInterner::new();
            let schema = fo4_schema();
            let record_def = schema.record_def("WEAP");
            let sig = SubrecordSig::from_str("FULL").unwrap();
            let sym = interner.intern("Resolved Name");
            let entry = FieldEntry {
                sig,
                value: FieldValue::String(sym),
            };
            let master_map = no_masters();
            let mut strings = LocalizedStringsState {
                default_language: "en".to_string(),
                ..LocalizedStringsState::default()
            };
            strings
                .by_language
                .entry("en".to_string())
                .or_default()
                .insert(0x1234, "Resolved Name".to_string());
            strings
                .by_language
                .entry("fr".to_string())
                .or_default()
                .insert(0x1234, "Nom resolu".to_string());
            strings.table_types.insert(0x1234, "strings".to_string());
            let mut ctx = EncodeContext {
                interner: &interner,
                master_map: &master_map,
                own_index: 0,
                target_is_localized: true,
                slot: None,
                localized_strings: Some(&mut strings),
            };

            let bytes = encode_field(&entry, record_def, &mut ctx).unwrap();

            assert_eq!(bytes, 0x1234_u32.to_le_bytes());
        }
        {
            let interner = StringInterner::new();
            let schema = fo4_schema();
            let record_def = schema.record_def("WEAP");
            let sig = SubrecordSig::from_str("FULL").unwrap();
            let sym = interner.intern("New Name");
            let entry = FieldEntry {
                sig,
                value: FieldValue::String(sym),
            };
            let master_map = no_masters();
            let mut strings = LocalizedStringsState {
                default_language: "en".to_string(),
                ..LocalizedStringsState::default()
            };
            let mut ctx = EncodeContext {
                interner: &interner,
                master_map: &master_map,
                own_index: 0,
                target_is_localized: true,
                slot: None,
                localized_strings: Some(&mut strings),
            };

            let bytes = encode_field(&entry, record_def, &mut ctx).unwrap();

            let string_id = u32::from_le_bytes(bytes.try_into().unwrap());
            let strings = ctx.localized_strings.expect("strings still attached");
            assert_eq!(
                strings
                    .by_language
                    .get("en")
                    .and_then(|table| table.get(&string_id))
                    .map(String::as_str),
                Some("New Name")
            );
        }
    }

    #[test]
    fn encode_localized_text_allocates_into_fo4_string_table_by_field() {
        {
            let interner = StringInterner::new();
            let schema = fo4_schema();
            let cases = [
                ("TERM", "RNAM", "ilstrings"),
                ("TERM", "ITXT", "dlstrings"),
                ("MESG", "DESC", "dlstrings"),
                ("MESG", "ITXT", "dlstrings"),
            ];

            for (record_sig, field_sig, seeded_type) in cases {
                let record_def = schema.record_def(record_sig);
                let text = format!("{record_sig}.{field_sig} text");
                let sym = interner.intern(&text);
                let entry = FieldEntry {
                    sig: SubrecordSig::from_str(field_sig).unwrap(),
                    value: FieldValue::String(sym),
                };
                let mut strings = localized_strings_for_test();
                let seeded_id = 0x6100_EDB2;
                strings
                    .by_language
                    .entry("en".to_string())
                    .or_default()
                    .insert(seeded_id, text.clone());
                strings
                    .table_types
                    .insert(seeded_id, seeded_type.to_string());

                let bytes = encode_localized_field_with_strings(
                    &entry,
                    record_def,
                    &interner,
                    &mut strings,
                );
                let string_id = u32::from_le_bytes(bytes.try_into().unwrap());

                assert_ne!(string_id, seeded_id);
                assert_localized_entry(&strings, string_id, &text, "strings");
            }
        }
        {
            // INFO.RNAM and LSCR.DESC are plain STRINGS in FO4, not the ILSTRINGS/DLSTRINGS FO76 files them under.
            let interner = StringInterner::new();
            let schema = fo4_schema();
            let cases = [("INFO", "RNAM"), ("LSCR", "DESC")];

            for (record_sig, field_sig) in cases {
                let record_def = schema.record_def(record_sig);
                let text = format!("{record_sig}.{field_sig} text");
                let sym = interner.intern(&text);
                let entry = FieldEntry {
                    sig: SubrecordSig::from_str(field_sig).unwrap(),
                    value: FieldValue::String(sym),
                };
                let mut strings = localized_strings_for_test();
                let bytes = encode_localized_field_with_strings(
                    &entry,
                    record_def,
                    &interner,
                    &mut strings,
                );
                let string_id = u32::from_le_bytes(bytes.try_into().unwrap());
                assert_localized_entry(&strings, string_id, &text, "strings");
            }
        }
        {
            let interner = StringInterner::new();
            let schema = fo4_schema();
            let record_def = schema.record_def("BOOK");
            let sym = interner.intern("Test description");
            let entry = FieldEntry {
                sig: SubrecordSig::from_str("CNAM").unwrap(),
                value: FieldValue::String(sym),
            };
            let mut strings = localized_strings_for_test();

            let bytes =
                encode_localized_field_with_strings(&entry, record_def, &interner, &mut strings);

            let string_id = u32::from_le_bytes(bytes.try_into().unwrap());
            assert_localized_entry(&strings, string_id, "Test description", "dlstrings");
        }
    }

    #[test]
    fn encode_raw_bytes_fit_fixed_struct_sizes_but_keep_variable_payloads() {
        let interner = StringInterner::new();
        let schema = fo4_schema();
        let mut vmad = Vec::new();
        vmad.extend_from_slice(&6_u16.to_le_bytes());
        vmad.extend_from_slice(&2_u16.to_le_bytes());
        vmad.extend_from_slice(&1_u16.to_le_bytes());
        vmad.extend_from_slice(&32_u16.to_le_bytes());
        vmad.extend_from_slice(b"WorkshopTerminalActorValueScript");
        vmad.push(0);
        vmad.extend_from_slice(&[0, 0, 0, 0]);
        for (name, record_sig, subrecord_sig, value, expected) in [
            (
                "struct_truncates_to_target_size",
                "RACE",
                "ATKD",
                FieldValue::Bytes(SmallVec::from_vec((0..48).collect())),
                (0..44).collect::<Vec<u8>>(),
            ),
            (
                "short_fixed_size_pads",
                "CELL",
                "LTMP",
                FieldValue::Bytes(SmallVec::new()),
                vec![0, 0, 0, 0],
            ),
            (
                "fixed_size_none_zero_payload",
                "CELL",
                "LTMP",
                FieldValue::None,
                vec![0, 0, 0, 0],
            ),
            (
                "nvnm_not_truncated_to_schema_prefix",
                "ACTI",
                "NVNM",
                FieldValue::Bytes(SmallVec::from_vec((0..116).collect())),
                (0..116).collect::<Vec<u8>>(),
            ),
            (
                "vmad_not_truncated_to_schema_prefix",
                "TERM",
                "VMAD",
                FieldValue::Bytes(SmallVec::from_vec(vmad.clone())),
                vmad.clone(),
            ),
        ] {
            let entry = FieldEntry {
                sig: SubrecordSig::from_str(subrecord_sig).unwrap(),
                value,
            };
            let bytes = encode_field_for_test(
                &entry,
                schema.record_def(record_sig),
                &interner,
                &no_masters(),
                0,
                false,
            )
            .unwrap();
            assert_eq!(bytes, expected, "{name}");
        }
    }

    #[test]
    fn encode_fo4_efsh_dnam_uses_fv131_variant_size() {
        let interner = StringInterner::new();
        let schema = fo4_schema();
        let raw = (0..1024)
            .map(|index| (index % 251) as u8)
            .collect::<Vec<_>>();
        let mut record = Record::new(
            SigCode::from_str("EFSH").unwrap(),
            FormKey::parse("000801@Test.esm", &interner).unwrap(),
        );
        record.fields.push(FieldEntry {
            sig: SubrecordSig::from_str("DNAM").unwrap(),
            value: FieldValue::Bytes(SmallVec::from_vec(raw.clone())),
        });
        let master_map = no_masters();
        let mut ctx = EncodeContext {
            interner: &interner,
            master_map: &master_map,
            own_index: 0,
            target_is_localized: false,
            slot: None,
            localized_strings: None,
        };

        let parsed = encode_record_for_target(record, &schema, &mut ctx, Some("fo4"))
            .unwrap()
            .expect("EFSH should be encoded");
        let dnam = parsed
            .subrecords
            .iter()
            .find(|subrecord| subrecord.signature.as_str() == "DNAM")
            .expect("EFSH.DNAM should be emitted");

        assert_eq!(parsed.form_version, Some(131));
        assert_eq!(dnam.data.len(), 157);
        assert_eq!(dnam.data.as_ref(), &raw[..157]);
    }

    #[test]
    fn encode_variable_tail_struct_bytes_do_not_truncate_to_schema_prefix_size() {
        let interner = StringInterner::new();
        let schema = fo4_schema();
        let cases = [
            ("NAVI", "NVMI", 93),
            ("NAVI", "NVPP", 8),
            ("CELL", "MHDT", 1028),
            ("WRLD", "MHDT", 152),
            ("WRLD", "RNAM", 40),
            ("CELL", "XCRI", 96),
            ("LAND", "VHGT", 16),
            ("FSTS", "DATA", 32),
            ("ARMO", "OBTS", 36),
            ("FURN", "OBTS", 67),
            ("NPC_", "OBTS", 42),
            ("WEAP", "OBTS", 112),
            ("LCTN", "LCEC", 8),
            ("REFR", "XLOC", 16),
            ("REFR", "XPLK", 8),
            ("REGN", "RDAT", 8),
            ("STAG", "TNAM", 36),
        ];

        for (record_sig, subrecord_sig, len) in cases {
            let record_def = schema
                .record_def(record_sig)
                .unwrap_or_else(|| panic!("missing {record_sig} record schema"));
            let raw_vec: Vec<u8> = (0..len).map(|i| (i & 0xFF) as u8).collect();
            let entry = FieldEntry {
                sig: SubrecordSig::from_str(subrecord_sig).unwrap(),
                value: FieldValue::Bytes(SmallVec::<[u8; 32]>::from_vec(raw_vec.clone())),
            };

            let bytes =
                encode_field_for_test(&entry, Some(record_def), &interner, &no_masters(), 0, false)
                    .unwrap();

            assert_eq!(
                bytes.len(),
                raw_vec.len(),
                "{record_sig}.{subrecord_sig} must preserve variable-tail raw bytes"
            );
            assert_eq!(
                bytes, raw_vec,
                "{record_sig}.{subrecord_sig} payload must round-trip unchanged"
            );
        }
    }

    #[test]
    fn formkey_encodes_master_index_own_index_or_null() {
        let interner = StringInterner::new();
        let schema = fo4_schema();
        let record_def = schema.record_def("WEAP");
        let sig = SubrecordSig::from_str("CNAM").unwrap();
        for (name, masters, plugin, local, expected) in [
            (
                "second_target_master",
                &["Fallout4.esm", "DLCRobot.esm"][..],
                "DLCRobot.esm",
                0x00AB_CDEF_u32,
                0x01AB_CDEF_u32,
            ),
            (
                "unknown_plugin_uses_own_index",
                &["Fallout4.esm"][..],
                "SomeOtherMod.esp",
                0x0001_2345,
                0x0101_2345,
            ),
            (
                "null_object_id_is_zero",
                &["Fallout4.esm"][..],
                "Anywhere.esp",
                0xFF00_0000,
                0,
            ),
            (
                "case_insensitive_master_match",
                &["Fallout4.esm"][..],
                "FALLOUT4.ESM",
                0x0000_0800,
                0x0000_0800,
            ),
        ] {
            let masters = masters.iter().map(|m| m.to_string()).collect::<Vec<_>>();
            let master_map = build_master_lookup(&masters);
            let entry = FieldEntry {
                sig,
                value: FieldValue::FormKey(FormKey {
                    local,
                    plugin: interner.intern(plugin),
                }),
            };
            let bytes = encode_field_for_test(
                &entry,
                record_def,
                &interner,
                &master_map,
                masters.len() as u32,
                false,
            )
            .unwrap();
            assert_eq!(bytes, expected.to_le_bytes(), "{name}");
        }
    }

    #[test]
    fn fo76_idle_anchors_keep_source_ownership_through_decode_map_and_encode() {
        use conv_legacy_model::formkey_mapper::{FormKeyMapper, MapperOptions};
        use conv_legacy_model::struct_relayout::StructRelayoutCtx;

        let interner = StringInterner::new();
        let source_schema = AuthoringSchema::for_game("fo76").unwrap();
        let target_schema = fo4_schema();
        let relayout = StructRelayoutCtx {
            target_schema: &target_schema,
            target_form_version: 131,
            legacy_bptd_only: false,
        };
        let source = |local| FormKey {
            local,
            plugin: interner.intern("SeventySix.esm"),
        };
        let mut mapper = FormKeyMapper::new(
            [],
            MapperOptions {
                output_plugin_name: "SeventySix.esm".into(),
                source_plugin_name: "SeventySix.esm".into(),
                target_master_names: vec!["Fallout4.esm".into()],
                ..Default::default()
            },
            &interner,
        );
        mapper.add_mapping(source(0x09F152), source(0x09F152));
        mapper.add_mapping(source(0x3A4E3C), source(0x3A4E3C));
        mapper.add_mapping(
            source(0x004A5B),
            FormKey::parse("004A5B@Fallout4.esm", &interner).unwrap(),
        );
        let master_map = build_master_lookup(&["Fallout4.esm".to_string()]);
        let mut ctx = EncodeContext {
            interner: &interner,
            master_map: &master_map,
            own_index: 1,
            target_is_localized: false,
            slot: None,
            localized_strings: None,
        };

        for (parent, previous, expected_parent, expected_previous) in [
            (
                0x0009_F152_u32,
                0x003A_4E3C_u32,
                0x0109_F152_u32,
                0x013A_4E3C_u32,
            ),
            (0x0009_F152, 0, 0x0109_F152, 0),
            (0x0000_4A5B, 0, 0x0000_4A5B, 0),
        ] {
            let payload = [parent.to_le_bytes(), previous.to_le_bytes()].concat();
            let mut raw = parsed_record("IDLE", 0x003A_4E3B);
            raw.form_version = Some(201);
            raw.subrecords.push(parsed_subrecord("ANAM", &payload));
            let mut record = crate::source_read::decode_record_from_parsed_relayout(
                &raw,
                &source(0x3A4E3B),
                &source_schema,
                &[],
                "SeventySix.esm",
                None,
                false,
                &interner,
                Some(&relayout),
            )
            .unwrap();
            mapper.rewrite_record(&mut record).unwrap();
            let encoded = encode_record_for_target(record, &target_schema, &mut ctx, Some("fo4"))
                .unwrap()
                .unwrap();
            let anam = encoded
                .subrecords
                .iter()
                .find(|sub| sub.signature == "ANAM")
                .unwrap();
            assert_eq!(
                anam.data.as_ref(),
                [
                    expected_parent.to_le_bytes(),
                    expected_previous.to_le_bytes()
                ]
                .concat()
            );
        }
    }

    #[test]
    fn skyrim_interior_navmesh_writer_defers_cell_topology() {
        let handle_id = plugin_handle_new_native("SkyrimMerged.esp", Some("fo4")).unwrap();
        let schema = fo4_schema();
        let interner = StringInterner::new();
        let cell_form_id = 0x0001_3A7Eu32;
        let navm_form_id = 0x000E_537Du32;

        let cell = Record::new(
            SigCode::from_str("CELL").unwrap(),
            FormKey::parse("013A7E@SkyrimMerged.esp", &interner).unwrap(),
        );
        let mut navmesh = Record::new(
            SigCode::from_str("NAVM").unwrap(),
            FormKey::parse("0E537D@SkyrimMerged.esp", &interner).unwrap(),
        );
        let mut nvnm = Vec::new();
        nvnm.extend_from_slice(&15u32.to_le_bytes());
        nvnm.extend_from_slice(&0u32.to_le_bytes());
        nvnm.extend_from_slice(&0u32.to_le_bytes());
        nvnm.extend_from_slice(&cell_form_id.to_le_bytes());
        for _ in 0..8 {
            nvnm.extend_from_slice(&0u32.to_le_bytes());
        }
        navmesh.fields.push(FieldEntry {
            sig: SubrecordSig::from_str("NVNM").unwrap(),
            value: FieldValue::Bytes(SmallVec::from_vec(nvnm)),
        });

        let mut store = plugin_handle_store_ref().lock().unwrap();
        let slot = store.get_mut(&handle_id).unwrap();
        add_record_in_slot(slot, cell, &schema, &interner).unwrap();
        add_skyrim_navmesh_record_in_slot(slot, navmesh, &schema, &interner).unwrap();

        let cell_top = top_group_ref(&slot.parsed.root_items, b"CELL").expect("CELL top group");
        assert!(contains_record(&cell_top.children, "CELL", cell_form_id));

        let navm_top = top_group_ref(&slot.parsed.root_items, b"NAVM").expect("NAVM top group");
        assert!(contains_record(&navm_top.children, "NAVM", navm_form_id));
    }

    #[test]
    fn rebuild_worldspace_groups_from_source_nests_render_records() {
        check_worldspace_render_records("fnv");
    }

    #[test]
    fn rebuild_oblivion_worldspace_uses_fo4_group_headers_and_remapped_labels() {
        check_worldspace_render_records("oblivion");
    }

    fn check_worldspace_render_records(source_game: &str) {
        let source_handle = plugin_handle_new_native("Source.esm", Some(source_game)).unwrap();
        let target_handle = plugin_handle_new_native("FalloutNV.esm", Some("fo4")).unwrap();

        {
            let mut store = plugin_handle_store_ref().lock().unwrap();
            let source = store.get_mut(&source_handle).unwrap();
            if source_game == "oblivion" { assert_eq!(source.parsed.header_size, 20); }
            source.parsed.root_items = vec![top_group(
                *b"WRLD",
                vec![
                    ParsedItem::Record(parsed_record("WRLD", 0x000D_A726)),
                    ParsedItem::Group(ParsedGroup {
                        label: 0x000D_A726u32.to_le_bytes(),
                        group_type: 1,
                        tail: Bytes::new(),
                        children: vec![ParsedItem::Group(ParsedGroup {
                            label: 0u32.to_le_bytes(),
                            group_type: 4,
                            tail: Bytes::new(),
                            children: vec![ParsedItem::Group(ParsedGroup {
                                label: 0u32.to_le_bytes(),
                                group_type: 5,
                                tail: Bytes::new(),
                                children: vec![
                                    ParsedItem::Record(parsed_record("CELL", 0x000D_DF1C)),
                                    ParsedItem::Group(ParsedGroup {
                                        label: 0x000D_DF1Cu32.to_le_bytes(),
                                        group_type: 6,
                                        tail: Bytes::new(),
                                        children: vec![ParsedItem::Group(ParsedGroup {
                                            label: 0x000D_DF1Cu32.to_le_bytes(),
                                            group_type: 9,
                                            tail: Bytes::new(),
                                            children: vec![
                                                ParsedItem::Record(parsed_record(
                                                    "LAND",
                                                    0x000D_DF2B,
                                                )),
                                                ParsedItem::Record(parsed_record(
                                                    "REFR",
                                                    0x0011_1111,
                                                )),
                                            ],
                                        })],
                                    }),
                                ],
                            })],
                        })],
                    }),
                ],
            )];

            let target = store.get_mut(&target_handle).unwrap();
            target.parsed.header.masters = vec![
                "Fallout4.esm".into(),
                "DLCRobot.esm".into(),
                "DLCworkshop01.esm".into(),
                "DLCCoast.esm".into(),
                "DLCworkshop02.esm".into(),
                "DLCworkshop03.esm".into(),
                "DLCNukaWorld.esm".into(),
            ];
            target.parsed.header_size = 24;
            target.parsed.root_items = vec![
                top_group(
                    *b"WRLD",
                    vec![ParsedItem::Record(parsed_record("WRLD", 0x070D_A726))],
                ),
                top_group(
                    *b"CELL",
                    vec![ParsedItem::Record(parsed_record("CELL", 0x070D_DF1C))],
                ),
                top_group(
                    *b"LAND",
                    vec![ParsedItem::Record(parsed_record("LAND", 0x070D_DF2B))],
                ),
                top_group(
                    *b"REFR",
                    vec![ParsedItem::Record(parsed_record("REFR", 0x0711_1111))],
                ),
            ];
        }

        let source_to_target_formids = [
            (0x000D_A726, 0x070D_A726),
            (0x000D_DF1C, 0x070D_DF1C),
            (0x000D_DF2B, 0x070D_DF2B),
            (0x0011_1111, 0x0711_1111),
        ];
        let stats = rebuild_worldspace_groups_from_source_native(
            target_handle,
            source_handle,
            &source_to_target_formids,
        )
        .unwrap();

        assert_eq!(stats.groups_rebuilt, 1);
        assert_eq!(stats.records_nested, 4);
        assert_eq!(stats.flat_records_removed, 3);

        let store = plugin_handle_store_ref().lock().unwrap();
        let target = store.get(&target_handle).unwrap();
        assert!(
            !has_top_group(&target.parsed.root_items, b"LAND"),
            "LAND should move out of the flat top-level group"
        );
        let wrld = top_group_ref(&target.parsed.root_items, b"WRLD").expect("WRLD group");
        assert_eq!(wrld.tail.len(), 8);
        assert!(contains_record(&wrld.children, "LAND", 0x070D_DF2B));
        assert!(contains_record(&wrld.children, "REFR", 0x0711_1111));
        assert!(contains_group_label(&wrld.children, 1, 0x070D_A726));
        assert!(contains_group_label(&wrld.children, 6, 0x070D_DF1C));
        assert!(contains_group_label(&wrld.children, 9, 0x070D_DF1C));
    }

    #[test]
    fn rebuilt_cells_hold_visible_distant_refs_in_the_temporary_group() {
        fn group(label: u32, group_type: i32, children: Vec<ParsedItem>) -> ParsedItem {
            ParsedItem::Group(ParsedGroup { label: label.to_le_bytes(), group_type, tail: Bytes::new(), children })
        }
        fn records(signature: &str, ids: &[u32]) -> Vec<ParsedItem> {
            ids.iter().map(|&id| ParsedItem::Record(parsed_record(signature, id))).collect()
        }
        fn sections(items: &[ParsedItem], out: &mut Vec<(u32, i32, Vec<u32>)>) {
            for item in items {
                let ParsedItem::Group(group) = item else { continue };
                if matches!(group.group_type, 8..=10) {
                    let ids = group.children.iter().filter_map(|child| match child {
                        ParsedItem::Record(record) => Some(record.form_id),
                        ParsedItem::Group(_) => None,
                    });
                    out.push((u32::from_le_bytes(group.label), group.group_type, ids.collect()));
                } else {
                    sections(&group.children, out);
                }
            }
        }

        let source_handle = plugin_handle_new_native("Source.esm", Some("oblivion")).unwrap();
        let target_handle = plugin_handle_new_native("Target.esm", Some("fo4")).unwrap();
        let mut store = plugin_handle_store_ref().lock().unwrap();
        let [world, distant_first, no_temporary] = [0x100, 0x200, 0x300];
        let mut cells = records("CELL", &[distant_first]);
        cells.push(group(distant_first, 6, vec![
            group(distant_first, 10, records("REFR", &[0x203])),
            group(distant_first, 9, [records("LAND", &[0x201]), records("REFR", &[0x202])].concat()),
        ]));
        cells.extend(records("CELL", &[no_temporary]));
        cells.push(group(no_temporary, 6, vec![
            group(no_temporary, 8, records("REFR", &[0x301])),
            group(no_temporary, 10, records("REFR", &[0x302])),
        ]));
        let mut worlds = records("WRLD", &[world]);
        worlds.push(group(world, 1, vec![group(0, 4, vec![group(0, 5, cells)])]));
        store.get_mut(&source_handle).unwrap().parsed.root_items = vec![top_group(*b"WRLD", worlds)];
        store.get_mut(&target_handle).unwrap().parsed.root_items = vec![
            top_group(*b"WRLD", records("WRLD", &[world])),
            top_group(*b"CELL", records("CELL", &[distant_first, no_temporary])),
            top_group(*b"LAND", records("LAND", &[0x201])),
            top_group(*b"REFR", records("REFR", &[0x202, 0x203, 0x301, 0x302])),
        ];
        drop(store);

        let same_ids = [world, distant_first, no_temporary, 0x201, 0x202, 0x203, 0x301, 0x302].map(|id| (id, id));
        rebuild_worldspace_groups_from_source_native(target_handle, source_handle, &same_ids).unwrap();

        let store = plugin_handle_store_ref().lock().unwrap();
        let mut found = Vec::new();
        sections(&store.get(&target_handle).unwrap().parsed.root_items, &mut found);
        assert_eq!(found, [(distant_first, 9, vec![0x201, 0x202, 0x203]), (no_temporary, 8, vec![0x301]), (no_temporary, 9, vec![0x302])]);
    }

    #[test]
    fn rebuild_worldspace_groups_uses_source_target_map_for_colliding_object_ids() {
        let source_handle = plugin_handle_new_native("Skyrim.esm", Some("skyrimse")).unwrap();
        let target_handle = plugin_handle_new_native("Skyrim.esm", Some("fo4")).unwrap();

        {
            let mut store = plugin_handle_store_ref().lock().unwrap();
            let source = store.get_mut(&source_handle).unwrap();
            source.parsed.root_items = vec![top_group(
                *b"WRLD",
                vec![
                    ParsedItem::Record(parsed_record("WRLD", 0x0000_003C)),
                    ParsedItem::Group(ParsedGroup {
                        label: 0x0000_003Cu32.to_le_bytes(),
                        group_type: 1,
                        tail: Bytes::new(),
                        children: vec![ParsedItem::Record(parsed_record("REFR", 0x0000_0A14))],
                    }),
                ],
            )];

            let target = store.get_mut(&target_handle).unwrap();
            target.parsed.header.masters = vec![
                "Fallout4.esm".into(),
                "DLCRobot.esm".into(),
                "DLCworkshop01.esm".into(),
                "DLCCoast.esm".into(),
                "DLCworkshop02.esm".into(),
                "DLCworkshop03.esm".into(),
                "DLCNukaWorld.esm".into(),
            ];
            target.parsed.root_items = vec![
                top_group(
                    *b"WRLD",
                    vec![ParsedItem::Record(parsed_record("WRLD", 0x0700_0A14))],
                ),
                top_group(
                    *b"REFR",
                    vec![ParsedItem::Record(parsed_record("REFR", 0x0712_3456))],
                ),
            ];
        }

        let stats = rebuild_worldspace_groups_from_source_native(
            target_handle,
            source_handle,
            &[(0x0000_003C, 0x0700_0A14), (0x0000_0A14, 0x0712_3456)],
        )
        .unwrap();

        assert_eq!(stats.records_nested, 2);
        let store = plugin_handle_store_ref().lock().unwrap();
        let target = store.get(&target_handle).unwrap();
        let wrld = top_group_ref(&target.parsed.root_items, b"WRLD").expect("WRLD group");
        assert!(matches!(
            wrld.children.first(),
            Some(ParsedItem::Record(record))
                if record.signature.as_str() == "WRLD" && record.form_id == 0x0700_0A14
        ));
        assert!(contains_group_label(&wrld.children, 1, 0x0700_0A14));
        assert!(contains_record(&wrld.children, "REFR", 0x0712_3456));
        let world_children = wrld
            .children
            .iter()
            .find_map(|item| match item {
                ParsedItem::Group(group) if group.group_type == 1 => Some(group),
                _ => None,
            })
            .expect("World Children group");
        assert!(!contains_record(
            &world_children.children,
            "WRLD",
            0x0700_0A14
        ));
    }

    #[test]
    fn rebuild_source_topology_preserves_skyrim_interior_cell_children() {
        const SOURCE_CELL: u32 = 0x0001_33C6;
        const SOURCE_PERSISTENT_REFR: u32 = 0x0002_1001;
        const SOURCE_TEMPORARY_REFR: u32 = 0x0002_1002;
        const SOURCE_ACHR: u32 = 0x0002_1003;
        const SOURCE_UNMAPPED_ACHR: u32 = 0x0002_1004;
        const SOURCE_NAVM: u32 = 0x000E_537D;
        const TARGET_CELL: u32 = 0x0701_33C6;
        const TARGET_PERSISTENT_REFR: u32 = 0x0702_1001;
        const TARGET_TEMPORARY_REFR: u32 = 0x0702_1002;
        const TARGET_NAVM: u32 = 0x070E_537D;
        const TARGET_ACHR: u32 = 0x0702_1003;

        let source_handle = plugin_handle_new_native("Skyrim.esm", Some("skyrimse")).unwrap();
        let target_handle = plugin_handle_new_native("Skyrim.esm", Some("fo4")).unwrap();

        {
            let mut store = plugin_handle_store_ref().lock().unwrap();
            let source = store.get_mut(&source_handle).unwrap();
            source.parsed.root_items = vec![top_group(
                *b"CELL",
                vec![ParsedItem::Group(ParsedGroup {
                    label: 0i32.to_le_bytes(),
                    group_type: 2,
                    tail: Bytes::new(),
                    children: vec![ParsedItem::Group(ParsedGroup {
                        label: 1i32.to_le_bytes(),
                        group_type: 3,
                        tail: Bytes::new(),
                        children: vec![
                            ParsedItem::Record(parsed_record("CELL", SOURCE_CELL)),
                            ParsedItem::Group(ParsedGroup {
                                label: SOURCE_CELL.to_le_bytes(),
                                group_type: 6,
                                tail: Bytes::new(),
                                children: vec![
                                    ParsedItem::Group(ParsedGroup {
                                        label: SOURCE_CELL.to_le_bytes(),
                                        group_type: 8,
                                        tail: Bytes::new(),
                                        children: vec![
                                            ParsedItem::Record(parsed_record(
                                                "REFR",
                                                SOURCE_PERSISTENT_REFR,
                                            )),
                                            ParsedItem::Record(parsed_record("ACHR", SOURCE_ACHR)),
                                            ParsedItem::Record(parsed_record(
                                                "ACHR",
                                                SOURCE_UNMAPPED_ACHR,
                                            )),
                                        ],
                                    }),
                                    ParsedItem::Group(ParsedGroup {
                                        label: SOURCE_CELL.to_le_bytes(),
                                        group_type: 9,
                                        tail: Bytes::new(),
                                        children: vec![
                                            ParsedItem::Record(parsed_record(
                                                "REFR",
                                                SOURCE_TEMPORARY_REFR,
                                            )),
                                            ParsedItem::Record(parsed_record("NAVM", SOURCE_NAVM)),
                                        ],
                                    }),
                                ],
                            }),
                        ],
                    })],
                })],
            )];

            let target = store.get_mut(&target_handle).unwrap();
            target.parsed.header.masters = vec![
                "Fallout4.esm".into(),
                "DLCRobot.esm".into(),
                "DLCworkshop01.esm".into(),
                "DLCCoast.esm".into(),
                "DLCworkshop02.esm".into(),
                "DLCworkshop03.esm".into(),
                "DLCNukaWorld.esm".into(),
            ];
            target.parsed.header_size = 24;
            let mut converted_navm = parsed_record("NAVM", TARGET_NAVM);
            converted_navm
                .subrecords
                .push(parsed_subrecord("NVNM", &15u32.to_le_bytes()));
            target.parsed.root_items = vec![
                top_group(
                    *b"CELL",
                    vec![ParsedItem::Record(parsed_record("CELL", TARGET_CELL))],
                ),
                top_group(*b"NAVM", vec![ParsedItem::Record(converted_navm)]),
                top_group(
                    *b"REFR",
                    vec![
                        ParsedItem::Record(parsed_record("REFR", TARGET_PERSISTENT_REFR)),
                        ParsedItem::Record(parsed_record("REFR", TARGET_TEMPORARY_REFR)),
                    ],
                ),
                top_group(
                    *b"ACHR",
                    vec![ParsedItem::Record(parsed_record("ACHR", TARGET_ACHR))],
                ),
            ];
        }

        let stats = rebuild_worldspace_groups_from_source_native(
            target_handle,
            source_handle,
            &[
                (SOURCE_CELL, TARGET_CELL),
                (SOURCE_PERSISTENT_REFR, TARGET_PERSISTENT_REFR),
                (SOURCE_TEMPORARY_REFR, TARGET_TEMPORARY_REFR),
                (SOURCE_ACHR, TARGET_ACHR),
                (SOURCE_NAVM, TARGET_NAVM),
            ],
        )
        .unwrap();

        assert_eq!(stats.groups_rebuilt, 1);
        assert_eq!(stats.records_nested, 5);
        assert_eq!(stats.flat_records_removed, 4);

        let store = plugin_handle_store_ref().lock().unwrap();
        let target = store.get(&target_handle).unwrap();
        let cells = top_group_ref(&target.parsed.root_items, b"CELL").expect("CELL group");
        assert!(contains_record(&cells.children, "CELL", TARGET_CELL));
        assert!(contains_record(
            &cells.children,
            "REFR",
            TARGET_PERSISTENT_REFR
        ));
        assert!(contains_record(
            &cells.children,
            "REFR",
            TARGET_TEMPORARY_REFR
        ));
        assert!(contains_record(&cells.children, "NAVM", TARGET_NAVM));
        assert!(contains_record(&cells.children, "ACHR", TARGET_ACHR));
        assert!(contains_group_label(&cells.children, 6, TARGET_CELL));
        assert!(contains_group_label(&cells.children, 8, TARGET_CELL));
        assert!(contains_group_label(&cells.children, 9, TARGET_CELL));
        assert!(
            !contains_record(&cells.children, "ACHR", SOURCE_UNMAPPED_ACHR),
            "an ineligible child without a target mapping must not be copied"
        );
        assert!(
            !has_top_group(&target.parsed.root_items, b"REFR"),
            "nested placed references must be removed from their flat group"
        );
        assert!(
            !has_top_group(&target.parsed.root_items, b"ACHR"),
            "nested actors must be removed from their flat group"
        );

        fn find_record<'a>(
            items: &'a [ParsedItem],
            signature: &str,
            form_id: u32,
        ) -> Option<&'a ParsedRecord> {
            items.iter().find_map(|item| match item {
                ParsedItem::Record(record)
                    if record.signature.as_str() == signature && record.form_id == form_id =>
                {
                    Some(record)
                }
                ParsedItem::Group(group) => find_record(&group.children, signature, form_id),
                _ => None,
            })
        }

        let navm = find_record(&cells.children, "NAVM", TARGET_NAVM).expect("nested NAVM");
        let nvnm = navm
            .subrecords
            .iter()
            .find(|subrecord| subrecord.signature.as_str() == "NVNM")
            .expect("converted NVNM");
        assert_eq!(
            u32::from_le_bytes(nvnm.data[..4].try_into().unwrap()),
            15,
            "topology rebuild must reuse the already converted target NAVM"
        );
    }

    #[test]
    fn add_record_native_sets_target_form_version_on_handle() {
        use esp_authoring_core::plugin_runtime::plugin_handle_store_ref;

        fn find_first_record<'a>(
            items: &'a [esp_authoring_core::plugin_runtime::ParsedItem],
        ) -> Option<&'a esp_authoring_core::plugin_runtime::ParsedRecord> {
            for item in items {
                match item {
                    esp_authoring_core::plugin_runtime::ParsedItem::Record(r) => return Some(r),
                    esp_authoring_core::plugin_runtime::ParsedItem::Group(g) => {
                        if let Some(r) = find_first_record(&g.children) {
                            return Some(r);
                        }
                    }
                }
            }
            None
        }

        for (game, schema, signature, expected) in [
            ("fo4", fo4_schema(), "WEAP", 131),
            ("starfield", starfield_schema(), "STAT", 581),
        ] {
            let tgt_handle_id = plugin_handle_new_native("FormVer.esm", Some(game)).unwrap();
            let mut interner = StringInterner::new();
            let fk = FormKey::parse("000800@FormVer.esm", &mut interner).unwrap();
            let edid_sym = interner.intern("FormVerRecord");
            let record = Record {
                sig: SigCode::from_str(signature).unwrap(),
                form_key: fk,
                eid: Some(edid_sym),
                flags: RecordFlags::empty(),
                fields: smallvec::smallvec![FieldEntry {
                    sig: SubrecordSig::from_str("EDID").unwrap(),
                    value: FieldValue::String(edid_sym),
                }],
                warnings: smallvec::SmallVec::new(),
            };

            add_record_native(tgt_handle_id, record, &schema, &interner).unwrap();

            let store = plugin_handle_store_ref().lock().unwrap();
            let slot = store
                .get(&tgt_handle_id)
                .expect("handle present after add_record_native");
            let record = find_first_record(&slot.parsed.root_items)
                .expect("inserted record should be reachable from root_items");
            assert_eq!(record.form_version, Some(expected), "{game}");
        }
    }

    #[test]
    fn add_record_native_drops_subrecords_not_in_target_schema() {
        // CK reports "Invalid base object" for FO76 STAT subrecords absent from the FO4 schema.
        use esp_authoring_core::plugin_runtime::plugin_handle_store_ref;

        let handle_id = plugin_handle_new_native("DropSchema.esm", Some("fo4")).unwrap();

        let schema = fo4_schema();
        let mut interner = StringInterner::new();
        let fk = FormKey::parse("133863@DropSchema.esm", &mut interner).unwrap();
        let sig = SigCode::from_str("STAT").unwrap();
        let edid_sym = interner.intern("HollyShrub03");

        let mk_bytes = |sig_str: &str, payload: &[u8]| FieldEntry {
            sig: SubrecordSig::from_str(sig_str).unwrap(),
            value: FieldValue::Bytes(smallvec::SmallVec::from_slice(payload)),
        };

        let record = Record {
            sig,
            form_key: fk,
            eid: Some(edid_sym),
            flags: RecordFlags::empty(),
            fields: smallvec::smallvec![
                FieldEntry {
                    sig: SubrecordSig::from_str("EDID").unwrap(),
                    value: FieldValue::String(edid_sym),
                },
                mk_bytes("OBND", &[0; 12]),
                mk_bytes("MODL", b"Landscape\\Plants\\HollyShrub03.nif\0"),
                mk_bytes("DEFL", &[0xE1, 0xA4, 0x00, 0x01]),
                mk_bytes("ENLM", &[0x01, 0x00, 0x00, 0x80]),
                mk_bytes("ENLT", &[0x8D, 0x63, 0x47, 0x6E]),
                mk_bytes("ENLS", &[0x66, 0x66, 0x66, 0x3F]),
                mk_bytes("AUUV", &[0; 28]),
                mk_bytes("NAM1", &[0; 4]),
                mk_bytes("LODP", &[0; 4]),
            ],
            warnings: smallvec::SmallVec::new(),
        };

        add_record_native(handle_id, record, &schema, &interner).unwrap();

        let store = plugin_handle_store_ref().lock().unwrap();
        let slot = store.get(&handle_id).expect("handle present");
        fn find_first_record<'a>(
            items: &'a [esp_authoring_core::plugin_runtime::ParsedItem],
        ) -> Option<&'a esp_authoring_core::plugin_runtime::ParsedRecord> {
            for item in items {
                match item {
                    esp_authoring_core::plugin_runtime::ParsedItem::Record(r) => return Some(r),
                    esp_authoring_core::plugin_runtime::ParsedItem::Group(g) => {
                        if let Some(r) = find_first_record(&g.children) {
                            return Some(r);
                        }
                    }
                }
            }
            None
        }
        let written = find_first_record(&slot.parsed.root_items).expect("STAT was written");
        let sigs: Vec<&str> = written
            .subrecords
            .iter()
            .map(|s| s.signature.as_str())
            .collect();

        for keep in ["EDID", "OBND", "MODL"] {
            assert!(sigs.contains(&keep), "expected {keep} kept, got {sigs:?}");
        }
        for drop in ["DEFL", "ENLM", "ENLT", "ENLS", "AUUV", "NAM1", "LODP"] {
            assert!(
                !sigs.contains(&drop),
                "{drop} is not in FO4 STAT schema; should have been filtered, got {sigs:?}"
            );
        }
    }

    #[test]
    fn encode_record_drops_record_not_in_target_schema() {
        let schema = fo4_schema();
        let mut interner = StringInterner::new();
        let fk = FormKey::parse("000800@Unsupported.esm", &mut interner).unwrap();
        let sig = SigCode::from_str("ATXO").unwrap();
        let record = Record {
            sig,
            form_key: fk,
            eid: None,
            flags: RecordFlags::empty(),
            fields: smallvec::SmallVec::new(),
            warnings: smallvec::SmallVec::new(),
        };

        let master_map = no_masters();
        let mut ctx = EncodeContext {
            interner: &interner,
            master_map: &master_map,
            own_index: 0,
            target_is_localized: false,
            slot: None,
            localized_strings: None,
        };
        let result = encode_record_for_target(record, &schema, &mut ctx, Some("fo4"));

        assert!(
            matches!(result, Ok(None)),
            "ATXO is not in the FO4 generated schema and must be dropped"
        );
    }

    #[test]
    fn encode_record_force_compresses_only_cell_and_land_on_fo4_target() {
        let schema = fo4_schema();
        let mut interner = StringInterner::new();
        for (sig, compressed) in [("CELL", true), ("LAND", true), ("STAT", false)] {
            let fk = FormKey::parse("000801@Test.esm", &mut interner).unwrap();
            let record = Record {
                sig: SigCode::from_str(sig).unwrap(),
                form_key: fk,
                eid: None,
                flags: RecordFlags::empty(),
                fields: smallvec::smallvec![],
                warnings: smallvec::SmallVec::new(),
            };
            let master_map = no_masters();
            let mut ctx = EncodeContext {
                interner: &interner,
                master_map: &master_map,
                own_index: 0,
                target_is_localized: false,
                slot: None,
                localized_strings: None,
            };
            let parsed = encode_record_for_target(record, &schema, &mut ctx, Some("fo4"))
                .unwrap()
                .unwrap_or_else(|| panic!("{sig} should be encoded"));
            assert_eq!(
                parsed.flags & 0x0004_0000 != 0,
                compressed,
                "{sig} COMPRESSED flag on FO4 target"
            );
        }
    }

    #[test]
    fn fo4_ck_workbench_and_marker_payload_limits() {
        let mut crafting_markers = vec![0x11; 48];
        crafting_markers[21..24].copy_from_slice(&[0x01, 0x00, 0x00]);
        crafting_markers[45..48].copy_from_slice(&[0x00, 0x00, 0x00]);
        let mut crafting_markers_fixed = crafting_markers.clone();
        crafting_markers_fixed[21..24].copy_from_slice(&[0xFF, 0xFF, 0xFF]);
        crafting_markers_fixed[45..48].copy_from_slice(&[0xFF, 0xFF, 0xFF]);
        let mut instrument_marker = vec![0x33; 24];
        instrument_marker[21..24].copy_from_slice(&[0x01, 0x00, 0x00]);
        let mut instrument_marker_fixed = instrument_marker.clone();
        instrument_marker_fixed[21..24].copy_from_slice(&[0xFF, 0xFF, 0xFF]);
        let legacy_marker = vec![0x22; 24];

        for (name, record_sig, input, expected) in [
            (
                "furn_drops_empty_wbdt",
                "FURN",
                vec![
                    ("EDID", b"Workbench\0".to_vec()),
                    ("WBDT", vec![]),
                    ("FULL", b"Workbench\0".to_vec()),
                ],
                vec![
                    ("EDID", b"Workbench\0".to_vec()),
                    ("FULL", b"Workbench\0".to_vec()),
                ],
            ),
            (
                "term_drops_empty_wbdt",
                "TERM",
                vec![
                    ("EDID", b"Workbench\0".to_vec()),
                    ("WBDT", vec![]),
                    ("FULL", b"Workbench\0".to_vec()),
                ],
                vec![
                    ("EDID", b"Workbench\0".to_vec()),
                    ("FULL", b"Workbench\0".to_vec()),
                ],
            ),
            (
                "furn_projects_crafting_wbdt_but_keeps_legacy_tail",
                "FURN",
                vec![
                    ("WBDT", vec![0x05, 0x01]),
                    ("WBDT", vec![0x00, 0xFF, 0xBB]),
                    ("WBDT", vec![0x00, 0x00]),
                    ("WBDT", vec![0x07]),
                ],
                vec![
                    ("WBDT", vec![0x05]),
                    ("WBDT", vec![0x00, 0xFF]),
                    ("WBDT", vec![0x00]),
                    ("WBDT", vec![0x07]),
                ],
            ),
            (
                "crafting_furniture_marker_tails",
                "FURN",
                vec![("WBDT", vec![0x05, 0x01]), ("SNAM", crafting_markers)],
                vec![("WBDT", vec![0x05]), ("SNAM", crafting_markers_fixed)],
            ),
            (
                "instrument_furniture_marker_tails",
                "FURN",
                vec![("WBDT", vec![0x00, 0x01]), ("SNAM", instrument_marker)],
                vec![("WBDT", vec![0x00]), ("SNAM", instrument_marker_fixed)],
            ),
            (
                "legacy_furniture_marker_tails_preserved",
                "FURN",
                vec![("WBDT", vec![0x00, 0xFF]), ("SNAM", legacy_marker.clone())],
                vec![("WBDT", vec![0x00, 0xFF]), ("SNAM", legacy_marker)],
            ),
            (
                "terminal_wbdt_one_byte",
                "TERM",
                vec![("WBDT", vec![0x00, 0xFF])],
                vec![("WBDT", vec![0x00])],
            ),
            (
                "unrelated_record_untouched",
                "STAT",
                vec![("WBDT", vec![]), ("WBDT", vec![0x7f, 0xaa])],
                vec![("WBDT", vec![]), ("WBDT", vec![0x7f, 0xaa])],
            ),
        ] {
            let mut subrecords = input
                .iter()
                .map(|(sig, data)| parsed_subrecord(sig, data))
                .collect::<Vec<_>>();

            apply_fo4_ck_payload_limits(record_sig, &mut subrecords, Some("fo4"));

            assert_eq!(
                subrecords
                    .iter()
                    .map(|subrecord| (subrecord.signature.as_str(), subrecord.data.to_vec()))
                    .collect::<Vec<_>>(),
                expected,
                "{name}"
            );
        }
    }

    #[test]
    fn encode_record_preserves_fo4_damage_type_rows() {
        let schema = fo4_schema();
        let mut interner = StringInterner::new();
        let fk = FormKey::parse("000800@Test.esm", &mut interner).unwrap();
        let record = Record {
            sig: SigCode::from_str("WEAP").unwrap(),
            form_key: fk,
            eid: None,
            flags: RecordFlags::empty(),
            fields: smallvec::smallvec![FieldEntry {
                sig: SubrecordSig::from_str("DAMA").unwrap(),
                value: FieldValue::Bytes(SmallVec::new()),
            }],
            warnings: smallvec::SmallVec::new(),
        };
        let master_map = no_masters();
        let mut ctx = EncodeContext {
            interner: &interner,
            master_map: &master_map,
            own_index: 0,
            target_is_localized: false,
            slot: None,
            localized_strings: None,
        };

        for count in 1..=3 {
            let expected: Vec<u8> = (0..count * 8).collect();
            let mut record = record.clone();
            record.fields[0].value = FieldValue::Bytes(SmallVec::from_vec(expected.clone()));
            let parsed = encode_record_for_target(record, &schema, &mut ctx, Some("fo4"))
                .unwrap()
                .expect("WEAP should be encoded");
            let dama = parsed
                .subrecords
                .iter()
                .find(|subrecord| subrecord.signature.as_str() == "DAMA")
                .expect("DAMA should be present");
            assert_eq!(dama.data.as_ref(), expected, "{count} rows");
        }
    }

    #[test]
    fn fo4_ck_scene_payload_limits_are_contextual() {
        let mut subrecords = vec![
            parsed_subrecord("FNAM", &[1, 0, 0, 0]),
            parsed_subrecord("WNAM", &[0x5e, 0x01, 0, 0]),
            parsed_subrecord("FNAM", &[2, 0, 0, 0]),
            parsed_subrecord("FNAM", &[3, 0, 0, 0]),
            parsed_subrecord("SCQS", &[0xff, 0xff, 0x64, 0]),
            parsed_subrecord("DATA", &(0_u8..84).collect::<Vec<_>>()),
            parsed_subrecord("PNAM", &[0x63, 0x11, 0x03, 0x07]),
            parsed_subrecord("SCQS", &[0xff, 0xff, 0, 0]),
            parsed_subrecord("SNAM", &[0, 0, 0x80, 0x3e]),
            parsed_subrecord("SCQS", &[0x2d, 0x01, 0, 0]),
            parsed_subrecord("VNAM", &[3, 0, 0, 0]),
            parsed_subrecord("SCQS", &[4, 0, 5, 0]),
        ];

        apply_fo4_ck_payload_limits("SCEN", &mut subrecords, Some("fo4"));

        assert_eq!(subrecords[0].data.len(), 4, "top-level FNAM stays uint32");
        assert_eq!(
            subrecords[2].data.as_ref(),
            &[2, 0],
            "phase FNAM after WNAM is uint16"
        );
        assert_eq!(
            subrecords[3].data.len(),
            4,
            "adjacent non-phase FNAM is not truncated"
        );
        assert_eq!(
            subrecords[4].data.len(),
            4,
            "phase SCQS stays its two-int16 payload"
        );
        assert_eq!(
            subrecords[5].data.as_ref(),
            &[0, 1, 2, 3],
            "SCEN.DATA is a topic FormID"
        );
        assert_eq!(
            subrecords[7].data.as_ref(),
            &[0xff, 0xff],
            "action SCQS after PNAM is int16"
        );
        assert_eq!(
            subrecords[9].data.as_ref(),
            &[0x2d, 0x01],
            "action SCQS after SNAM is int16"
        );
        assert_eq!(
            subrecords[11].data.len(),
            4,
            "terminal SCQS stays its two-int16 payload"
        );
    }

    #[test]
    fn encode_record_preserves_scen_empty_action_markers() {
        let schema = fo4_schema();
        let mut interner = StringInterner::new();
        let fk = FormKey::parse("000800@Test.esm", &mut interner).unwrap();
        let bytes = |sig: &str, data: &[u8]| FieldEntry {
            sig: SubrecordSig::from_str(sig).unwrap(),
            value: FieldValue::Bytes(SmallVec::from_slice(data)),
        };
        let record = Record {
            sig: SigCode::from_str("SCEN").unwrap(),
            form_key: fk,
            eid: None,
            flags: RecordFlags::empty(),
            fields: smallvec::smallvec![
                bytes("EDID", b"Scene\0"),
                FieldEntry {
                    sig: SubrecordSig::from_str("FNAM").unwrap(),
                    value: FieldValue::Uint(0x5024),
                },
                bytes("ALID", &1_i32.to_le_bytes()),
                bytes("LNAM", &0_u32.to_le_bytes()),
                bytes("DNAM", &10_u32.to_le_bytes()),
                bytes("ANAM", &3_u16.to_le_bytes()),
                bytes("ALID", &1_i32.to_le_bytes()),
                bytes("INAM", &1_u32.to_le_bytes()),
                bytes("DTGT", &1_i32.to_le_bytes()),
                bytes("ANAM", &[]),
                bytes("ANAM", &0_u16.to_le_bytes()),
                bytes("ALID", &1_i32.to_le_bytes()),
                bytes("INAM", &2_u32.to_le_bytes()),
                bytes("DATA", &0x0756_D327_u32.to_le_bytes()),
                bytes("ANAM", &[]),
            ],
            warnings: smallvec::SmallVec::new(),
        };
        let master_map = no_masters();
        let mut ctx = EncodeContext {
            interner: &interner,
            master_map: &master_map,
            own_index: 0,
            target_is_localized: false,
            slot: None,
            localized_strings: None,
        };

        let parsed = encode_record_for_target(record, &schema, &mut ctx, Some("fo4"))
            .unwrap()
            .expect("SCEN should be encoded");
        let sigs = parsed
            .subrecords
            .iter()
            .map(|subrecord| subrecord.signature.as_str())
            .collect::<Vec<_>>();
        assert_eq!(
            sigs,
            vec![
                "EDID", "FNAM", "ALID", "LNAM", "DNAM", "ANAM", "ALID", "INAM", "DTGT", "ANAM",
                "ANAM", "ALID", "INAM", "DATA", "ANAM",
            ]
        );
        let anam_lengths = parsed
            .subrecords
            .iter()
            .filter(|subrecord| subrecord.signature.as_str() == "ANAM")
            .map(|subrecord| subrecord.data.len())
            .collect::<Vec<_>>();
        assert_eq!(anam_lengths, vec![2, 0, 2, 0]);
    }

    #[test]
    fn encode_scen_timer_and_template_tnam_slots() {
        {
            let interner = StringInterner::new();
            let schema = fo4_schema();
            let record_def = schema.record_def("SCEN").expect("SCEN schema");
            let timer = scen_test_field("TNAM", FieldValue::Float(1.25));
            let template_fk = FormKey::parse("55DE1F@Test.esm", &interner).unwrap();
            let template = scen_test_field("TNAM", FieldValue::FormKey(template_fk));

            assert_eq!(
                scen_tnam_def_for_entry(record_def, &timer, false)
                    .and_then(|subrecord| subrecord.codec.as_deref()),
                Some("float32")
            );
            assert_eq!(
                scen_tnam_def_for_entry(record_def, &template, true)
                    .and_then(|subrecord| subrecord.codec.as_deref()),
                Some("formid")
            );

            let parsed = encode_scen_for_test(
                &interner,
                vec![
                    scen_test_field(
                        "EDID",
                        FieldValue::Bytes(SmallVec::from_slice(b"MixedScene\0")),
                    ),
                    scen_test_field("ANAM", FieldValue::Uint(1)),
                    scen_test_field("INAM", FieldValue::Uint(0)),
                    timer,
                    scen_test_field("ANAM", FieldValue::None),
                    scen_test_field("VNAM", FieldValue::Bytes(SmallVec::from_vec(vec![0; 16]))),
                    template,
                ],
                7,
            );

            assert_eq!(
                scen_tnam_payloads(&parsed),
                vec![
                    1.25_f32.to_le_bytes().to_vec(),
                    0x0755_DE1F_u32.to_le_bytes().to_vec(),
                ]
            );
        }
        {
            let interner = StringInterner::new();
            let schema = fo4_schema();
            let record_def = schema.record_def("SCEN").expect("SCEN schema");
            let template_fk = FormKey::parse("55DE1F@Test.esm", &interner).unwrap();
            let template = scen_test_field("TNAM", FieldValue::FormKey(template_fk));

            assert_eq!(
                scen_tnam_def_for_entry(record_def, &template, false)
                    .and_then(|subrecord| subrecord.codec.as_deref()),
                Some("formid")
            );

            let parsed = encode_scen_for_test(&interner, vec![template], 7);
            assert_eq!(
                scen_tnam_payloads(&parsed),
                vec![0x0755_DE1F_u32.to_le_bytes().to_vec()]
            );
        }
        {
            let interner = StringInterner::new();
            let timer_bytes = 2.75_f32.to_le_bytes();
            let timer = scen_test_field(
                "TNAM",
                FieldValue::Bytes(SmallVec::from_slice(&timer_bytes)),
            );
            let parsed = encode_scen_for_test(
                &interner,
                vec![
                    scen_test_field("ANAM", FieldValue::Uint(1)),
                    scen_test_field("INAM", FieldValue::Uint(0)),
                    timer,
                    scen_test_field("ANAM", FieldValue::None),
                ],
                7,
            );

            assert_eq!(scen_tnam_payloads(&parsed), vec![timer_bytes.to_vec()]);
        }
    }

    #[test]
    fn encode_record_preserves_pack_package_data_cnam_lengths() {
        let schema = fo4_schema();
        let mut interner = StringInterner::new();
        let fk = FormKey::parse("000800@Test.esm", &mut interner).unwrap();
        let sig = SigCode::from_str("PACK").unwrap();
        let pkcu_sig = SubrecordSig::from_str("PKCU").unwrap();
        let anam_sig = SubrecordSig::from_str("ANAM").unwrap();
        let cnam_sig = SubrecordSig::from_str("CNAM").unwrap();
        let xnam_sig = SubrecordSig::from_str("XNAM").unwrap();
        let record = Record {
            sig,
            form_key: fk,
            eid: None,
            flags: RecordFlags::empty(),
            fields: smallvec::smallvec![
                FieldEntry {
                    sig: pkcu_sig,
                    value: FieldValue::Bytes(SmallVec::from_vec(2_u32.to_le_bytes().repeat(3))),
                },
                FieldEntry {
                    sig: anam_sig,
                    value: FieldValue::Bytes(SmallVec::from_slice(b"Float\0")),
                },
                FieldEntry {
                    sig: cnam_sig,
                    value: FieldValue::Bytes(SmallVec::from_vec(12.5_f32.to_le_bytes().to_vec())),
                },
                FieldEntry {
                    sig: anam_sig,
                    value: FieldValue::Bytes(SmallVec::from_slice(b"Bool\0")),
                },
                FieldEntry {
                    sig: cnam_sig,
                    value: FieldValue::Bytes(SmallVec::from_slice(&[1])),
                },
                FieldEntry {
                    sig: xnam_sig,
                    value: FieldValue::Bytes(SmallVec::from_slice(&[0])),
                },
            ],
            warnings: smallvec::SmallVec::new(),
        };
        let master_map = no_masters();
        let mut ctx = EncodeContext {
            interner: &interner,
            master_map: &master_map,
            own_index: 0,
            target_is_localized: false,
            slot: None,
            localized_strings: None,
        };

        let parsed = encode_record_for_target(record, &schema, &mut ctx, Some("fo4"))
            .unwrap()
            .expect("PACK should be encoded");
        let cnam_payloads: Vec<Vec<u8>> = parsed
            .subrecords
            .iter()
            .filter(|subrecord| subrecord.signature.as_str() == "CNAM")
            .map(|subrecord| subrecord.data.to_vec())
            .collect();

        assert_eq!(
            cnam_payloads,
            vec![12.5_f32.to_le_bytes().to_vec(), vec![1]]
        );
    }

    #[test]
    fn encode_record_expands_pack_procedure_tree_pnam_codes() {
        let schema = fo4_schema();
        let mut interner = StringInterner::new();
        let fk = FormKey::parse("000800@Test.esm", &mut interner).unwrap();
        let record = Record {
            sig: SigCode::from_str("PACK").unwrap(),
            form_key: fk,
            eid: None,
            flags: RecordFlags::empty(),
            fields: smallvec::smallvec![
                FieldEntry {
                    sig: SubrecordSig::from_str("PKCU").unwrap(),
                    value: FieldValue::Bytes(SmallVec::from_vec(1_u32.to_le_bytes().repeat(3))),
                },
                FieldEntry {
                    sig: SubrecordSig::from_str("XNAM").unwrap(),
                    value: FieldValue::Bytes(SmallVec::from_slice(&[0])),
                },
                FieldEntry {
                    sig: SubrecordSig::from_str("ANAM").unwrap(),
                    value: FieldValue::Bytes(SmallVec::from_slice(b"Procedure\0")),
                },
                FieldEntry {
                    sig: SubrecordSig::from_str("PNAM").unwrap(),
                    value: FieldValue::Bytes(SmallVec::from_slice(b"Esco")),
                },
                FieldEntry {
                    sig: SubrecordSig::from_str("FNAM").unwrap(),
                    value: FieldValue::Uint(0),
                },
                FieldEntry {
                    sig: SubrecordSig::from_str("UNAM").unwrap(),
                    value: FieldValue::Uint(0),
                },
                FieldEntry {
                    sig: SubrecordSig::from_str("BNAM").unwrap(),
                    value: FieldValue::Bytes(SmallVec::from_slice(b"destination\0")),
                },
                FieldEntry {
                    sig: SubrecordSig::from_str("PNAM").unwrap(),
                    value: FieldValue::Bytes(SmallVec::from_slice(&1_u32.to_le_bytes())),
                },
            ],
            warnings: smallvec::SmallVec::new(),
        };
        let master_map = no_masters();
        let mut ctx = EncodeContext {
            interner: &interner,
            master_map: &master_map,
            own_index: 0,
            target_is_localized: false,
            slot: None,
            localized_strings: None,
        };

        let parsed = encode_record_for_target(record, &schema, &mut ctx, Some("fo4"))
            .unwrap()
            .expect("PACK should be encoded");
        let pnam_payloads: Vec<Vec<u8>> = parsed
            .subrecords
            .iter()
            .filter(|subrecord| subrecord.signature.as_str() == "PNAM")
            .map(|subrecord| subrecord.data.to_vec())
            .collect();

        assert_eq!(pnam_payloads, vec![b"Escort\0".to_vec(), vec![1, 0, 0, 0]]);
    }

    #[test]
    fn replace_record_contents_native_preserves_quest_child_group_adjacency() {
        const QUEST_FORM_ID: u32 = 0x0010_0001;
        const DIALOGUE_FORM_ID: u32 = 0x0010_0002;

        let handle_id = match plugin_handle_new_native("QuestReplaceTest.esm", Some("fo4")) {
            Ok(id) => id,
            Err(_) => return,
        };
        {
            let mut store = plugin_handle_store_ref().lock().unwrap();
            let slot = store.get_mut(&handle_id).unwrap();
            let mut parsed_quest = parsed_record("QUST", QUEST_FORM_ID);
            parsed_quest
                .subrecords
                .push(parsed_subrecord("EDID", b"QuestReplaceTest\0"));
            slot.parsed.root_items = vec![ParsedItem::Group(ParsedGroup {
                label: *b"QUST",
                group_type: 0,
                tail: Bytes::new(),
                children: vec![
                    ParsedItem::Record(parsed_quest),
                    ParsedItem::Group(ParsedGroup {
                        label: QUEST_FORM_ID.to_le_bytes(),
                        group_type: 10,
                        tail: Bytes::new(),
                        children: vec![ParsedItem::Record(parsed_record("DIAL", DIALOGUE_FORM_ID))],
                    }),
                ],
            })];
        }

        let schema = fo4_schema();
        let interner = StringInterner::new();
        let mut quest = Record::new(
            SigCode::from_str("QUST").unwrap(),
            FormKey {
                local: QUEST_FORM_ID,
                plugin: interner.intern("QuestReplaceTest.esm"),
            },
        );
        let editor_id = interner.intern("QuestReplaceTest");
        quest.eid = Some(editor_id);
        quest.fields.push(FieldEntry {
            sig: SubrecordSig::from_str("EDID").unwrap(),
            value: FieldValue::String(editor_id),
        });

        assert!(replace_record_contents_native(handle_id, quest, &schema, &interner).unwrap());

        let store = plugin_handle_store_ref().lock().unwrap();
        let slot = store.get(&handle_id).unwrap();
        let ParsedItem::Group(quest_top_group) = &slot.parsed.root_items[0] else {
            panic!("expected QUST top group");
        };
        assert!(matches!(
            &quest_top_group.children[..],
            [
                ParsedItem::Record(record),
                ParsedItem::Group(child_group),
            ] if record.form_id == QUEST_FORM_ID
                && child_group.group_type == 10
                && child_group.label == QUEST_FORM_ID.to_le_bytes()
        ));
    }

    #[test]
    fn legacy_authoring_records_relocate_into_quest_and_topic_topology() {
        const QUEST: u32 = 0x0013_0100;
        const DIALOGUE: u32 = 0x0013_015B;
        const INFO: u32 = 0x0013_0161;
        const ZERO_INFO_DIALOGUE: u32 = 0x0013_8A74;

        let handle_id = match plugin_handle_new_native("FalloutNV.esm", Some("fo4")) {
            Ok(id) => id,
            Err(_) => return,
        };
        {
            let mut store = plugin_handle_store_ref().lock().unwrap();
            let slot = store.get_mut(&handle_id).unwrap();
            slot.parsed.root_items = vec![
                ParsedItem::Group(ParsedGroup {
                    label: *b"QUST",
                    group_type: 0,
                    tail: Bytes::new(),
                    children: vec![ParsedItem::Record(parsed_record("QUST", QUEST))],
                }),
                ParsedItem::Group(ParsedGroup {
                    label: *b"DIAL",
                    group_type: 0,
                    tail: Bytes::new(),
                    children: vec![
                        ParsedItem::Record(parsed_record("DIAL", DIALOGUE)),
                        ParsedItem::Record(parsed_record("DIAL", ZERO_INFO_DIALOGUE)),
                    ],
                }),
                ParsedItem::Group(ParsedGroup {
                    label: *b"INFO",
                    group_type: 0,
                    tail: Bytes::new(),
                    children: vec![ParsedItem::Record(parsed_record("INFO", INFO))],
                }),
            ];
        }

        assert!(
            relocate_authoring_record_native(
                handle_id,
                DIALOGUE,
                ExistingAuthoringRecordPlacement::QuestChild {
                    parent_quest_form_id: QUEST,
                },
            )
            .unwrap()
        );
        assert!(
            relocate_authoring_record_native(
                handle_id,
                ZERO_INFO_DIALOGUE,
                ExistingAuthoringRecordPlacement::QuestChild {
                    parent_quest_form_id: QUEST,
                },
            )
            .unwrap()
        );
        assert!(
            relocate_authoring_record_native(
                handle_id,
                INFO,
                ExistingAuthoringRecordPlacement::TopicChild {
                    parent_dialogue_form_id: DIALOGUE,
                },
            )
            .unwrap()
        );

        let store = plugin_handle_store_ref().lock().unwrap();
        let slot = store.get(&handle_id).unwrap();
        let quest_group = slot
            .parsed
            .root_items
            .iter()
            .find_map(|item| match item {
                ParsedItem::Group(group) if group.group_type == 0 && group.label == *b"QUST" => {
                    Some(group)
                }
                _ => None,
            })
            .unwrap();
        let quest_children = quest_group
            .children
            .iter()
            .find_map(|item| match item {
                ParsedItem::Group(group)
                    if group.group_type == 10 && group.label == QUEST.to_le_bytes() =>
                {
                    Some(group)
                }
                _ => None,
            })
            .unwrap();
        assert!(parsed_record_exists_by_object_id(
            &quest_children.children,
            "DIAL",
            DIALOGUE,
        ));
        assert!(parsed_record_exists_by_object_id(
            &quest_children.children,
            "DIAL",
            ZERO_INFO_DIALOGUE,
        ));
        let topic_children = quest_children
            .children
            .iter()
            .find_map(|item| match item {
                ParsedItem::Group(group)
                    if group.group_type == 7 && group.label == DIALOGUE.to_le_bytes() =>
                {
                    Some(group)
                }
                _ => None,
            })
            .unwrap();
        assert!(parsed_record_exists_by_object_id(
            &topic_children.children,
            "INFO",
            INFO,
        ));
    }

    #[test]
    fn batch_placement_matches_per_record_relocation() {
        use ExistingAuthoringRecordPlacement::{QuestChild, TopLevel, TopicChild};
        const QUEST: u32 = 0x0013_0100;
        const MISSING_QUEST: u32 = 0x0013_0999;
        let placements = [
            (0x0013_0101, QuestChild { parent_quest_form_id: QUEST }),
            (0x0013_0102, QuestChild { parent_quest_form_id: MISSING_QUEST }),
            (0x0013_0103, QuestChild { parent_quest_form_id: QUEST }),
            (0x0013_0201, TopicChild { parent_dialogue_form_id: 0x0013_0101 }),
            (0x0013_0202, TopicChild { parent_dialogue_form_id: 0x0013_0102 }),
            (0x0013_0203, TopicChild { parent_dialogue_form_id: 0x0013_0103 }),
            (0x0013_0204, TopicChild { parent_dialogue_form_id: 0x0013_0101 }),
            (0x0013_0301, QuestChild { parent_quest_form_id: QUEST }),
            (0x0013_0401, TopLevel),
        ];
        let signature = |form_id: u32| match form_id >> 8 & 0xF {
            1 => "DIAL",
            2 => "INFO",
            3 => "SCEN",
            _ => "KYWD",
        };
        fn shape(items: &[ParsedItem], out: &mut Vec<String>) {
            for item in items {
                match item {
                    ParsedItem::Record(record) => out.push(format!("{} {:08X}", record.signature, record.form_id)),
                    ParsedItem::Group(group) => {
                        out.push(format!("group {} {:02X?}", group.group_type, group.label));
                        shape(&group.children, out);
                        out.push("end".into());
                    }
                }
            }
        }
        let seeded = || {
            let handle_id = plugin_handle_new_native("FalloutNV.esm", Some("fo4")).ok()?;
            let mut store = plugin_handle_store_ref().lock().unwrap();
            let slot = store.get_mut(&handle_id).unwrap();
            insert_parsed_record_in_slot(slot, parsed_record("QUST", QUEST));
            for &(form_id, _) in &placements {
                insert_parsed_record_in_slot(slot, parsed_record(signature(form_id), form_id));
            }
            Some(handle_id)
        };
        let (Some(serial), Some(batch)) = (seeded(), seeded()) else { return };

        let mut serial_placed = Vec::new();
        for &(form_id, placement) in &placements {
            let placed = relocate_authoring_record_native(serial, form_id, placement).unwrap();
            if !placed {
                esp_authoring_core::plugin_runtime::plugin_handle_remove_record_native(serial, form_id).unwrap();
            }
            serial_placed.push(placed);
        }
        let batch_placed = place_inserted_records_native(batch, &placements).unwrap();
        let never_inserted = [(0x0010_0F99, ExistingAuthoringRecordPlacement::QuestChild { parent_quest_form_id: QUEST })];
        assert_eq!(place_inserted_records_native(batch, &never_inserted).unwrap(), [false]);

        assert_eq!(batch_placed, serial_placed);
        assert_eq!(serial_placed, [true, false, true, true, false, true, true, true, true]);
        let store = plugin_handle_store_ref().lock().unwrap();
        let (mut serial_shape, mut batch_shape) = (Vec::new(), Vec::new());
        shape(&store.get(&serial).unwrap().parsed.root_items, &mut serial_shape);
        shape(&store.get(&batch).unwrap().parsed.root_items, &mut batch_shape);
        assert_eq!(batch_shape, serial_shape);
    }

    #[test]
    fn production_quest_parent_classifier_keeps_dlvw_top_level() {
        let quest = 0x0013_0100_u32;
        let mut view = parsed_record("DLVW", 0x0013_0101);
        view.subrecords
            .push(parsed_subrecord("QNAM", &quest.to_le_bytes()));
        let mut branch = parsed_record("DLBR", 0x0013_0102);
        branch
            .subrecords
            .push(parsed_subrecord("QNAM", &quest.to_le_bytes()));

        assert_eq!(quest_parent_form_id_from_record(&view), None);
        assert_eq!(quest_parent_form_id_from_record(&branch), Some(quest));
    }

    #[test]
    fn child_insert_session_falls_back_when_used_with_another_handle() {
        const QUEST: u32 = 0x0013_0100;
        const DIALOGUE: u32 = 0x0013_015B;
        const INFO: u32 = 0x0013_0161;
        let session_handle = plugin_handle_new_native("SessionA.esm", Some("fo4")).unwrap();
        let write_handle = plugin_handle_new_native("SessionB.esm", Some("fo4")).unwrap();
        for handle_id in [session_handle, write_handle] {
            let mut store = plugin_handle_store_ref().lock().unwrap();
            let slot = store.get_mut(&handle_id).unwrap();
            slot.parsed.root_items = vec![ParsedItem::Group(ParsedGroup {
                label: *b"QUST",
                group_type: 0,
                tail: Bytes::new(),
                children: vec![
                    ParsedItem::Record(parsed_record("QUST", QUEST)),
                    ParsedItem::Group(ParsedGroup {
                        label: QUEST.to_le_bytes(),
                        group_type: 10,
                        tail: Bytes::new(),
                        children: vec![ParsedItem::Record(parsed_record("DIAL", DIALOGUE))],
                    }),
                ],
            })];
        }

        let schema = fo4_schema();
        let interner = StringInterner::new();
        let info = Record::new(
            SigCode::from_str("INFO").unwrap(),
            FormKey {
                local: INFO,
                plugin: interner.intern("SessionB.esm"),
            },
        );
        let mut session = begin_topic_child_insert_session_native(session_handle).unwrap();
        assert!(
            add_topic_child_record_indexed_native(
                write_handle,
                info,
                DIALOGUE,
                &schema,
                &interner,
                &mut session,
            )
            .unwrap()
        );
        let timing = session.timing();
        assert_eq!(timing.records, 1);
        assert_eq!(timing.fast_inserts, 0);
        assert_eq!(timing.serial_fallbacks, 1);
        assert!(!timing.wrong_handle_fallback.is_zero());

        let store = plugin_handle_store_ref().lock().unwrap();
        assert!(!parsed_record_exists_by_object_id(
            &store.get(&session_handle).unwrap().parsed.root_items,
            "INFO",
            INFO,
        ));
        assert!(parsed_record_exists_by_object_id(
            &store.get(&write_handle).unwrap().parsed.root_items,
            "INFO",
            INFO,
        ));
        drop(store);
        esp_authoring_core::plugin_runtime::plugin_handle_close_native(session_handle);
        esp_authoring_core::plugin_runtime::plugin_handle_close_native(write_handle);
    }

    #[test]
    fn replace_records_native_replaces_multiple_without_duplicates() {
        let handle_id = match plugin_handle_new_native("BatchReplaceTest.esm", Some("fo4")) {
            Ok(id) => id,
            Err(_) => return,
        };

        let schema = fo4_schema();
        let mut interner = StringInterner::new();
        let sig = SigCode::from_str("WEAP").unwrap();
        let edid_sig = SubrecordSig::from_str("EDID").unwrap();
        let fk_a = FormKey::parse("000800@BatchReplaceTest.esm", &mut interner).unwrap();
        let fk_b = FormKey::parse("000801@BatchReplaceTest.esm", &mut interner).unwrap();

        fn weap_record(
            sig: SigCode,
            edid_sig: SubrecordSig,
            fk: FormKey,
            edid: &str,
            interner: &StringInterner,
        ) -> Record {
            let edid_sym = interner.intern(edid);
            Record {
                sig,
                form_key: fk,
                eid: Some(edid_sym),
                flags: RecordFlags::empty(),
                fields: smallvec::smallvec![FieldEntry {
                    sig: edid_sig,
                    value: FieldValue::String(edid_sym),
                }],
                warnings: smallvec::SmallVec::new(),
            }
        }

        add_record_native(
            handle_id,
            weap_record(sig, edid_sig, fk_a, "WeapA1", &mut interner),
            &schema,
            &interner,
        )
        .unwrap();
        add_record_native(
            handle_id,
            weap_record(sig, edid_sig, fk_b, "WeapB1", &mut interner),
            &schema,
            &interner,
        )
        .unwrap();

        replace_records_native(
            handle_id,
            vec![
                weap_record(sig, edid_sig, fk_a, "WeapA2", &mut interner),
                weap_record(sig, edid_sig, fk_b, "WeapB2", &mut interner),
            ],
            &schema,
            &interner,
        )
        .unwrap();

        let store = plugin_handle_store_ref().lock().unwrap();
        let slot = store.get(&handle_id).unwrap();
        let mut edids = Vec::new();
        collect_edids(&slot.parsed.root_items, &mut edids);
        edids.sort();

        assert_eq!(
            edids,
            vec!["WeapA2".to_string(), "WeapB2".to_string()],
            "batch replace should leave only the final replacement records"
        );
    }

    #[test]
    fn structural_batch_error_applies_same_prefix_as_sequential_replaces() {
        let sequential = plugin_handle_new_native("BatchErrorSequential.esm", Some("fo4")).unwrap();
        let batched = plugin_handle_new_native("BatchErrorBatched.esm", Some("fo4")).unwrap();
        let schema = fo4_schema();
        let mut interner = StringInterner::new();

        fn weap_record(
            plugin_name: &str,
            local: u32,
            edid: &str,
            interner: &mut StringInterner,
        ) -> Record {
            let edid_sym = interner.intern(edid);
            Record {
                sig: SigCode::from_str("WEAP").unwrap(),
                form_key: FormKey::parse(&format!("{local:06X}@{plugin_name}"), interner).unwrap(),
                eid: Some(edid_sym),
                flags: RecordFlags::empty(),
                fields: smallvec::smallvec![FieldEntry {
                    sig: SubrecordSig::from_str("EDID").unwrap(),
                    value: FieldValue::String(edid_sym),
                }],
                warnings: SmallVec::new(),
            }
        }

        for (handle, plugin_name) in [
            (sequential, "BatchErrorSequential.esm"),
            (batched, "BatchErrorBatched.esm"),
        ] {
            for (local, edid) in [(0x800, "WeapA1"), (0x801, "WeapB1"), (0x802, "WeapC1")] {
                add_record_native(
                    handle,
                    weap_record(plugin_name, local, edid, &mut interner),
                    &schema,
                    &interner,
                )
                .unwrap();
            }
        }

        let replacements = |plugin_name: &str, interner: &mut StringInterner| {
            vec![
                weap_record(plugin_name, 0x800, "WeapA2", interner),
                weap_record(plugin_name, 0x801, "WeapB2", interner),
                weap_record(plugin_name, 0x802, "WeapC2", interner),
            ]
        };

        let mut store = plugin_handle_store_ref().lock().unwrap();
        let sequential_result = {
            let slot = store.get_mut(&sequential).unwrap();
            let mut result = Ok(());
            for (index, record) in replacements("BatchErrorSequential.esm", &mut interner)
                .into_iter()
                .enumerate()
            {
                if index == 1 {
                    result = Err(WriteError::EncodeFailure("injected failure".to_string()));
                    break;
                }
                if let Some(parsed_record) =
                    encode_record_for_slot(slot, record, &schema, &interner).unwrap()
                {
                    replace_parsed_record_in_slot(slot, parsed_record);
                }
            }
            result
        };
        let batched_result = {
            let slot = store.get_mut(&batched).unwrap();
            let mut index = 0;
            replace_records_in_slot_batch_with_encoder(
                slot,
                replacements("BatchErrorBatched.esm", &mut interner),
                |slot, record| {
                    let current = index;
                    index += 1;
                    if current == 1 {
                        return Err(WriteError::EncodeFailure("injected failure".to_string()));
                    }
                    encode_record_for_slot(slot, record, &schema, &interner)
                },
            )
        };

        assert_eq!(
            sequential_result.unwrap_err().to_string(),
            batched_result.unwrap_err().to_string()
        );
        let mut sequential_edids = Vec::new();
        collect_edids(
            &store.get(&sequential).unwrap().parsed.root_items,
            &mut sequential_edids,
        );
        let mut batched_edids = Vec::new();
        collect_edids(
            &store.get(&batched).unwrap().parsed.root_items,
            &mut batched_edids,
        );
        assert_eq!(sequential_edids, batched_edids);
        assert_eq!(
            batched_edids,
            vec![
                "WeapA2".to_string(),
                "WeapB1".to_string(),
                "WeapC1".to_string(),
            ]
        );
    }

    #[test]
    fn content_batch_falls_back_when_target_ids_are_duplicated() {
        let sequential =
            plugin_handle_new_native("ContentDuplicateSequential.esm", Some("fo4")).unwrap();
        let batched = plugin_handle_new_native("ContentDuplicateBatched.esm", Some("fo4")).unwrap();
        let mut store = plugin_handle_store_ref().lock().unwrap();
        let initial_items = || {
            vec![
                ParsedItem::Record(parsed_record("ARMO", 0x800)),
                ParsedItem::Record(ParsedRecord {
                    subrecords: vec![parsed_subrecord("EDID", b"Stable0\0")],
                    ..parsed_record("WEAP", 0x800)
                }),
                ParsedItem::Record(ParsedRecord {
                    subrecords: vec![parsed_subrecord("EDID", b"Stable1\0")],
                    ..parsed_record("WEAP", 0x801)
                }),
            ]
        };
        store.get_mut(&sequential).unwrap().parsed.root_items = initial_items();
        store.get_mut(&batched).unwrap().parsed.root_items = initial_items();
        let replacements = || {
            vec![
                ParsedRecord {
                    subrecords: vec![
                        parsed_subrecord("EDID", b"Stable0\0"),
                        parsed_subrecord("DATA", &[0]),
                    ],
                    ..parsed_record("WEAP", 0x800)
                },
                ParsedRecord {
                    subrecords: vec![
                        parsed_subrecord("EDID", b"Stable1\0"),
                        parsed_subrecord("DATA", &[1]),
                    ],
                    ..parsed_record("WEAP", 0x801)
                },
            ]
        };

        let sequential_applied: SmallVec<[u32; 4]> = replacements()
            .into_iter()
            .filter_map(|record| {
                let form_id = record.form_id;
                replace_parsed_record_contents_in_slot(store.get_mut(&sequential).unwrap(), record)
                    .then_some(form_id)
            })
            .collect();
        let batched_applied =
            apply_parsed_content_replacements(store.get_mut(&batched).unwrap(), replacements());

        assert_eq!(sequential_applied, batched_applied);
        assert_eq!(batched_applied.as_slice(), &[0x801]);
        let mut sequential_data = Vec::new();
        collect_subrecord_payloads(
            &store.get(&sequential).unwrap().parsed.root_items,
            "DATA",
            &mut sequential_data,
        );
        let mut batched_data = Vec::new();
        collect_subrecord_payloads(
            &store.get(&batched).unwrap().parsed.root_items,
            "DATA",
            &mut batched_data,
        );
        assert_eq!(sequential_data, batched_data);
        assert_eq!(batched_data, vec![vec![1]]);
    }

    #[test]
    fn content_batch_first_and_last_encode_errors_apply_exact_prefix() {
        let schema = fo4_schema();
        let interner = StringInterner::new();
        for failure_index in [0, 2] {
            let plugin_name = format!("ContentBoundary{failure_index}.esm");
            let handle = plugin_handle_new_native(&plugin_name, Some("fo4")).unwrap();
            let replacements = (0..3)
                .map(|index| {
                    let edid = interner.intern(&format!("Stable{index}"));
                    Record {
                        sig: SigCode::from_str("WEAP").unwrap(),
                        form_key: FormKey::parse(
                            &format!("{:06X}@{plugin_name}", 0x800 + index),
                            &interner,
                        )
                        .unwrap(),
                        eid: Some(edid),
                        flags: RecordFlags::empty(),
                        fields: smallvec::smallvec![FieldEntry {
                            sig: SubrecordSig::from_str("EDID").unwrap(),
                            value: FieldValue::String(edid),
                        }],
                        warnings: SmallVec::new(),
                    }
                })
                .collect::<Vec<_>>();
            let mut store = plugin_handle_store_ref().lock().unwrap();
            let slot = store.get_mut(&handle).unwrap();
            slot.parsed.root_items = (0..3)
                .map(|index| {
                    ParsedItem::Record(ParsedRecord {
                        subrecords: vec![parsed_subrecord(
                            "EDID",
                            format!("Stable{index}\0").as_bytes(),
                        )],
                        ..parsed_record("WEAP", 0x800 + index as u32)
                    })
                })
                .collect();
            let mut index = 0;
            let outcome = replace_records_contents_in_slot_preserving_prefix_with_encoder(
                slot,
                replacements,
                |slot, record| {
                    let current = index;
                    index += 1;
                    if current == failure_index {
                        return Err(WriteError::EncodeFailure("injected failure".to_string()));
                    }
                    let mut parsed = encode_record_for_slot(slot, record, &schema, &interner)?;
                    if let Some(record) = parsed.as_mut() {
                        record
                            .subrecords
                            .push(parsed_subrecord("DATA", &[current as u8]));
                    }
                    Ok(parsed)
                },
            );
            assert_eq!(
                outcome.applied_form_ids.as_slice(),
                &(0..failure_index)
                    .map(|index| 0x800 + index as u32)
                    .collect::<Vec<_>>()
            );
            assert!(outcome.error.is_some());
            let mut data = Vec::new();
            collect_subrecord_payloads(&slot.parsed.root_items, "DATA", &mut data);
            assert_eq!(
                data,
                (0..failure_index)
                    .map(|index| vec![index as u8])
                    .collect::<Vec<_>>()
            );
        }
    }

    fn collect_edids(
        items: &[esp_authoring_core::plugin_runtime::ParsedItem],
        out: &mut Vec<String>,
    ) {
        for item in items {
            match item {
                esp_authoring_core::plugin_runtime::ParsedItem::Record(record) => {
                    if record.signature.as_str() != "WEAP" {
                        continue;
                    }
                    if let Some(edid) = record
                        .subrecords
                        .iter()
                        .find(|subrecord| subrecord.signature.as_str() == "EDID")
                    {
                        let text = String::from_utf8_lossy(edid.data.as_ref())
                            .trim_end_matches('\0')
                            .to_string();
                        out.push(text);
                    }
                }
                esp_authoring_core::plugin_runtime::ParsedItem::Group(group) => {
                    collect_edids(&group.children, out);
                }
            }
        }
    }

    fn collect_subrecord_payloads(items: &[ParsedItem], signature: &str, out: &mut Vec<Vec<u8>>) {
        for item in items {
            match item {
                ParsedItem::Record(record) => {
                    out.extend(
                        record
                            .subrecords
                            .iter()
                            .filter(|subrecord| subrecord.signature.as_str() == signature)
                            .map(|subrecord| subrecord.data.to_vec()),
                    );
                }
                ParsedItem::Group(group) => {
                    collect_subrecord_payloads(&group.children, signature, out);
                }
            }
        }
    }

    fn parsed_record(signature: &str, form_id: u32) -> ParsedRecord {
        ParsedRecord {
            signature: SmolStr::new(signature),
            form_id,
            flags: 0,
            version_control: 0,
            form_version: Some(131),
            version2: None,
            subrecords: Vec::new(),
            raw_payload: None,
            parse_error: None,
        }
    }

    fn parsed_subrecord(signature: &str, data: &[u8]) -> ParsedSubrecord {
        ParsedSubrecord {
            signature: SmolStr::new(signature),
            data: Bytes::copy_from_slice(data),
            semantic_type: None,
        }
    }

    fn top_group(label: [u8; 4], children: Vec<ParsedItem>) -> ParsedItem {
        ParsedItem::Group(ParsedGroup {
            label,
            group_type: 0,
            tail: Bytes::new(),
            children,
        })
    }

    #[test]
    fn handle_form_key_encoding_rejects_unknown_non_master_plugin() {
        let interner = StringInterner::new();
        let handle = plugin_handle_new_native("Output.esm", Some("fo4")).unwrap();
        let unknown = FormKey {
            local: 0x123456,
            plugin: interner.intern("Unknown.esm"),
        };
        let error = encode_form_key_for_handle(handle, unknown, &interner).unwrap_err();
        assert!(error.to_string().contains("neither output plugin"));
    }

    #[test]
    fn existing_refr_topology_reports_persistent_cell_membership() {
        const REFR_FORM_ID: u32 = 0x0013_3F42;
        const ACTI_FORM_ID: u32 = 0x0013_3F41;
        let interner = StringInterner::new();
        let output_plugin = interner.intern("Output.esm");
        let handle = plugin_handle_new_native("Output.esm", Some("fo4")).unwrap();
        {
            let mut store = plugin_handle_store_ref().lock().unwrap();
            let slot = store.get_mut(&handle).unwrap();
            let mut refr = parsed_record("REFR", REFR_FORM_ID);
            refr.subrecords
                .push(parsed_subrecord("NAME", &ACTI_FORM_ID.to_le_bytes()));
            slot.parsed.root_items = vec![top_group(
                *b"CELL",
                vec![ParsedItem::Group(ParsedGroup {
                    label: 0x0000_0800_u32.to_le_bytes(),
                    group_type: 6,
                    tail: Bytes::new(),
                    children: vec![ParsedItem::Group(ParsedGroup {
                        label: 0x0000_0800_u32.to_le_bytes(),
                        group_type: 8,
                        tail: Bytes::new(),
                        children: vec![ParsedItem::Record(refr)],
                    })],
                })],
            )];
        }
        let topology = existing_record_topology_native(
            handle,
            FormKey {
                local: REFR_FORM_ID,
                plugin: output_plugin,
            },
            "REFR",
            &interner,
        )
        .unwrap();
        assert_eq!(topology.occurrences, 1);
        assert!(!topology.top_level);
        assert!(topology.persistent);
        assert_eq!(
            count_references_to_base_native(
                handle,
                FormKey {
                    local: ACTI_FORM_ID,
                    plugin: output_plugin,
                },
                &interner,
            )
            .unwrap(),
            1
        );
    }

    #[test]
    fn build_source_info_to_dialogue_index_maps_infos_to_parent_dial() {
        const DIAL_A: u32 = 0x0010_0001;
        const DIAL_B: u32 = 0x0010_0002;
        const INFO_A1: u32 = 0x0010_1001;
        const INFO_A2: u32 = 0x0010_1002;
        const INFO_B1: u32 = 0x0010_2001;

        fn topic_child(dial_form_id: u32, infos: &[u32]) -> ParsedItem {
            ParsedItem::Group(ParsedGroup {
                label: dial_form_id.to_le_bytes(),
                group_type: 7,
                tail: Bytes::new(),
                children: infos
                    .iter()
                    .map(|&fid| ParsedItem::Record(parsed_record("INFO", fid)))
                    .collect(),
            })
        }

        let source_handle = plugin_handle_new_native("SeventySix.esm", Some("fo76")).unwrap();
        {
            let mut store = plugin_handle_store_ref().lock().unwrap();
            let source = store.get_mut(&source_handle).unwrap();
            // Each DIAL is followed by a Topic-Child (type 7) group labelled with its form_id; the INFOs live there.
            source.parsed.root_items = vec![top_group(
                *b"DIAL",
                vec![
                    ParsedItem::Record(parsed_record("DIAL", DIAL_A)),
                    topic_child(DIAL_A, &[INFO_A1, INFO_A2]),
                    ParsedItem::Record(parsed_record("DIAL", DIAL_B)),
                    topic_child(DIAL_B, &[INFO_B1]),
                ],
            )];
        }

        let index = build_source_info_to_dialogue_index(source_handle).expect("index");
        assert_eq!(index.get(&INFO_A1), Some(&DIAL_A));
        assert_eq!(index.get(&INFO_A2), Some(&DIAL_A));
        assert_eq!(index.get(&INFO_B1), Some(&DIAL_B));
        assert_eq!(index.len(), 3);
    }

    #[test]
    fn projected_minimal_quest_save_reopen_preserves_fo4_localization_receipt() {
        use conv_quest_runtime::*;
        use crate::skyrimse_fo4_runtime::quest::{
            SkyrimQuestFragmentAction, SkyrimQuestFragmentSource, minimal_quest_psc_artifact,
            project_minimal_quest,
        };
        use std::collections::BTreeSet;

        let interner = StringInterner::new();
        let source = QuestRecordKey::new("QUST", "000123@Skyrim.esm");
        let source_ref = QuestRecordKey::new("REFR", "000456@Skyrim.esm");
        let target = QuestRecordKey::new("QUST", "000800@Output.esp");
        let target_ref = QuestRecordKey::new("REFR", "000801@Output.esp");
        let fragment = SkyrimQuestFragmentSource {
            fragment_id: "stage-10-item-0".to_string(),
            stage_index: 10,
            stage_item_index: 0,
            actions: vec![SkyrimQuestFragmentAction::SetObjectiveDisplayed {
                index: 10,
                displayed: true,
            }],
        };
        let (_, manifest) = minimal_quest_psc_artifact("Live", 0x800, &fragment).unwrap();
        let compiler = CompilerEvidenceIntent {
            manifest_id: manifest.manifest_id.clone(),
            source_digest: manifest.source_blake3.clone(),
            require_fresh_output: true,
        };
        let plan = QuestRuntimeComponentPlan {
            component_id: "skyrim:000123".to_string(),
            root_quest: source.clone(),
            provenance: SourceProvenance {
                game: QuestSourceGame::SkyrimSe,
                source_plugin: "Skyrim.esm".to_string(),
                graft: None,
            },
            owned_records: vec![source.clone()],
            shared_records: BTreeSet::from([source_ref.clone()]),
            dependencies: DependencyClosure {
                direct: BTreeSet::from([source_ref.clone()]),
                recursive: BTreeSet::from([source_ref.clone()]),
            },
            source_topology: BTreeSet::from([TopologyPlacement {
                record: source.clone(),
                group_path: vec!["GRUP:QUST".to_string()],
            }]),
            target_topology: BTreeSet::from([TopologyPlacement {
                record: target.clone(),
                group_path: vec!["GRUP:QUST".to_string()],
            }]),
            mappings: vec![
                SourceTargetFormMapping {
                    source: source.clone(),
                    target: target.clone(),
                },
                SourceTargetFormMapping {
                    source: source_ref,
                    target: target_ref,
                },
            ],
            semantics: QuestSemanticPlan {
                stages: vec![QuestStageIntent {
                    index: 10,
                    log_entries: vec![LocalizedTextIntent {
                        field: "CNAM".to_string(),
                        source_text_id: Some(2),
                        text: "Stage log".to_string(),
                        target_table: "DLSTRINGS".to_string(),
                    }],
                    fragment_ids: BTreeSet::from(["stage-10-item-0".to_string()]),
                }],
                objectives: vec![QuestObjectiveIntent {
                    index: 10,
                    display_text: LocalizedTextIntent {
                        field: "NNAM".to_string(),
                        source_text_id: Some(3),
                        text: "Reach the marker".to_string(),
                        target_table: "STRINGS".to_string(),
                    },
                    target_aliases: BTreeSet::from([0]),
                }],
                aliases: vec![QuestAliasIntent {
                    id: 0,
                    name: "Marker".to_string(),
                    fill: AliasFillKind::ForcedReference("000456@Skyrim.esm".to_string()),
                    conditions: Vec::new(),
                }],
                conditions: Vec::new(),
                start_flags: BTreeSet::from([
                    QuestStartFlag::StartGameEnabled,
                    QuestStartFlag::RunOnce,
                ]),
            },
            scripts: BTreeSet::from([ScriptIntent {
                owner: source.clone(),
                source_name: "QF_Source_000123".to_string(),
                target_class: manifest.class_name.clone(),
                required: true,
            }]),
            fragments: BTreeSet::from([FragmentIntent {
                owner: source.clone(),
                fragment_id: fragment.fragment_id.clone(),
                entrypoint: "Fragment_Stage_0010_Item_00".to_string(),
                target_class: manifest.class_name.clone(),
            }]),
            psc: BTreeSet::from([PscIntent {
                class_name: manifest.class_name.clone(),
                source_artifact: manifest.relative_source_path.clone(),
                compiler_evidence_required: true,
                compiler_evidence: Some(compiler.clone()),
            }]),
            vmad: BTreeSet::from([VmadIntent {
                owner: target.clone(),
                script_class: manifest.class_name.clone(),
                properties: BTreeSet::new(),
                compiler_evidence_required: true,
                compiler_evidence: Some(compiler),
            }]),
            assets: BTreeSet::new(),
            inbound_producers: BTreeSet::from([StartProducerIntent {
                producer_id: "qust-autostart".to_string(),
                carrier: source.clone(),
                producer_kind: "qust_start_game_enabled".to_string(),
                evidence_id: "source-dnam".to_string(),
                proven: true,
            }]),
            start_disposition: Some(StartDisposition::Autostart),
            admission: QuestRuntimeAdmission::Supported,
            expected_receipt: QuestRuntimeExpectedReceipt {
                emitted_records: BTreeSet::from([target.clone()]),
                placements: BTreeSet::from([TopologyPlacement {
                    record: target,
                    group_path: vec!["GRUP:QUST".to_string()],
                }]),
                ..QuestRuntimeExpectedReceipt::default()
            },
        };
        let projection = project_minimal_quest(
            &plan,
            "Live_TestQuest",
            50,
            LocalizedTextIntent {
                field: "FULL".to_string(),
                source_text_id: Some(1),
                text: "A Live Quest".to_string(),
                target_table: "STRINGS".to_string(),
            },
            fragment,
            "Live",
            &interner,
        )
        .unwrap();
        let schema = fo4_schema();
        let handle = plugin_handle_new_native("Output.esp", Some("fo4")).unwrap();
        {
            let mut store = plugin_handle_store_ref().lock().unwrap();
            store.get_mut(&handle).unwrap().parsed.header.flags |= 0x80;
        }
        let reserved = reserve_record_localized_strings_native(
            handle,
            projection.record.clone(),
            &schema,
            &interner,
        )
        .unwrap();
        assert_eq!(reserved.len(), 3);
        add_record_native(handle, projection.record, &schema, &interner).unwrap();

        let temp = tempfile::tempdir().unwrap();
        let plugin_path = temp.path().join("Output.esp");
        esp_authoring_core::plugin_runtime::plugin_handle_save_no_py(
            handle,
            plugin_path.to_str().unwrap(),
        )
        .unwrap();
        esp_authoring_core::plugin_runtime::plugin_handle_save_localized_strings_native(
            handle,
            Some(plugin_path.to_str().unwrap()),
        )
        .unwrap();
        assert!(esp_authoring_core::plugin_runtime::plugin_handle_close_native(handle));
        let reopened = esp_authoring_core::plugin_runtime::plugin_handle_load_no_py(
            plugin_path.to_str().unwrap(),
            Some("fo4"),
            Some(temp.path().join("Strings").to_str().unwrap()),
            Some("en"),
            true,
        )
        .unwrap();
        let target_fk = FormKey::parse("000800@Output.esp", &interner).unwrap();
        let topology =
            existing_record_topology_native(reopened, target_fk, "QUST", &interner).unwrap();
        assert_eq!(topology.occurrences, 1);
        assert_eq!(
            existing_authoring_record_placement_native(reopened, 0x0000_0800).unwrap(),
            ExistingAuthoringRecordPlacement::TopLevel
        );
        let reopened_rows =
            existing_localized_string_occurrences_native(reopened, target_fk, "QUST", &interner)
                .unwrap();
        assert_eq!(reopened_rows, reserved);
        assert_eq!(
            reopened_rows
                .iter()
                .map(|(field, table, _)| (field.as_str(), table.as_str()))
                .collect::<BTreeSet<_>>(),
            BTreeSet::from([
                ("CNAM", "DLSTRINGS"),
                ("FULL", "STRINGS"),
                ("NNAM", "STRINGS"),
            ])
        );
        let decoded = crate::source_read::read_record_relayout_by_form_key(
            reopened, &target_fk, &schema, &interner, None,
        )
        .unwrap();
        let localized = decoded
            .fields
            .iter()
            .filter_map(|field| match &field.value {
                FieldValue::String(value) => interner.resolve(*value).map(str::to_string),
                _ => None,
            })
            .collect::<BTreeSet<_>>();
        assert!(localized.contains("A Live Quest"));
        assert!(localized.contains("Stage log"));
        assert!(localized.contains("Reach the marker"));
        assert!(esp_authoring_core::plugin_runtime::plugin_handle_close_native(reopened));
    }

    fn top_group_ref<'a>(items: &'a [ParsedItem], label: &[u8; 4]) -> Option<&'a ParsedGroup> {
        items.iter().find_map(|item| match item {
            ParsedItem::Group(group) if is_top_group(group, label) => Some(group),
            _ => None,
        })
    }

    fn has_top_group(items: &[ParsedItem], label: &[u8; 4]) -> bool {
        top_group_ref(items, label).is_some()
    }

    fn contains_record(items: &[ParsedItem], signature: &str, form_id: u32) -> bool {
        items.iter().any(|item| match item {
            ParsedItem::Record(record) => {
                record.signature.as_str() == signature && record.form_id == form_id
            }
            ParsedItem::Group(group) => contains_record(&group.children, signature, form_id),
        })
    }

    fn contains_group_label(items: &[ParsedItem], group_type: i32, form_id: u32) -> bool {
        items.iter().any(|item| match item {
            ParsedItem::Record(_) => false,
            ParsedItem::Group(group) => {
                group.group_type == group_type && u32::from_le_bytes(group.label) == form_id
                    || contains_group_label(&group.children, group_type, form_id)
            }
        })
    }
}

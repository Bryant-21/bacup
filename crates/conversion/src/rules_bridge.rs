//! Runs a `conv_core` rule set on the run's live plugin handles (`Segment::Rules` and the tap replay). The target is
//! encoded into a raw `World` borrowing a [`LiveHost`]. Write-back: deletes drop every occurrence, a changed record
//! replaces its first (keeping its compression bit), added and moved records go to the end of their group.

use conv_core::error::ConversionError;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use bytes::Bytes;
use conv_core::engine::{Report, RuleFactory, RunContext};
use conv_core::host::Host;
use conv_core::mapper::NamedKey;
use conv_core::plugin::{FLAG_COMPRESSED, Plugin, Rec, Sig};
#[cfg(test)]
use conv_core::plugin::{Sub};
use conv_core::strings::{Kind as StringKind, MasterStrings, StringTables, TouchedString};
use conv_core::world::{GroupKey, Output, World};
use conv_translate::default::{Decoded, Decoder, Kind as DecodedKind};
use conv_translate::emit::Emitter;
use conv_translate::order::{Kernel, Normalized};
use conv_translate::site::{FormKey as TKey, LStr, SiteKind};
use conv_translate::slots::SchemaFlags;
use conv_translate::world::{RunConfig, World as TWorld};
use esp_authoring_core::plugin_runtime::authoring::authoring_serialize::rewrite_schema_form_ids_in_subrecord;
use esp_authoring_core::plugin_runtime::{
    LocalizedStringsState, NativePluginSlot, ParsedGroup, ParsedItem, ParsedRecord, ParsedSubrecord, WriteEffect,
    build_quest_child_insert_index, build_topic_child_insert_index, compiled_schema_for_game_str, effective_subrecords_for_record, insert_parsed_record_in_slot_indexed,
    insert_quest_child_record_indexed_in_slot, insert_topic_child_record_indexed_in_slot, plugin_handle_remove_records_native,
    plugin_handle_store_ref, schema_record_spec, schema_subrecord_spec,
};
use rustc_hash::{FxHashMap, FxHashSet};

use conv_legacy_model::formkey_mapper::{FormKeyMapper, MapperState, ResolutionMode};
use conv_legacy_model::ids::{FormKey, SigCode};
use conv_legacy_model::sym::StringInterner;

const INTERIOR_SUBBLOCK: i32 = 3;
const CELL_CHILDREN: i32 = 6;
const TOPIC_CHILDREN: i32 = 7;
const QUEST_CHILDREN: i32 = 10;
const CELL_PERSISTENT_CHILDREN: i32 = 8;
const CELL_TEMPORARY_CHILDREN: i32 = 9;

/// The run's read-only plugins (masters, source) and master string tables, opened on first use and shared by every rule set.
#[derive(Default)]
pub struct RuleInputs {
    world_indexes: Option<Arc<crate::run::WorldPluginIndexes>>,
    plugin_handles: (Option<u64>, Vec<u64>),
    plugins: Option<(Vec<Arc<Plugin>>, Option<Arc<Plugin>>, Arc<MasterStrings>)>,
    /// The target handle as the last rule set encoded it, valid while nothing has changed its records ([`RuleInputs::target_changed`]).
    target: Option<(u64, Plugin)>,
    pub(crate) target_reuses: usize,
}

pub struct RuleHandles<'a> {
    pub target: u64,
    pub source: Option<u64>,
    pub masters: &'a [u64],
    pub source_game: &'a str,
    pub target_game: &'a str,
    pub source_extracted_dir: Option<&'a Path>,
    pub target_extracted_dir: Option<&'a Path>,
    pub mod_path: Option<&'a Path>,
    pub whole_plugin: bool,
    pub root_sig: Option<Sig>,
    pub defer_placed_child_ref_class: bool,
    pub nif_assets: bool,
    pub frame_power_armor: bool,
    pub unresolved_source_refs: &'a [(NamedKey, NamedKey)],
    pub dropped_output_object_ids: &'a [u32],
    /// The run's target asset store, for rules that read target-game assets with no extracted dir.
    pub target_assets: Option<std::sync::Arc<crate::target_assets::TargetAssetStore>>,
    /// A user mod's converted masters, for its alternate textures on their meshes.
    pub converted_masters: crate::converted_master_swaps::Inputs<'a>,
}

#[derive(Debug, thiserror::Error)]
pub enum SlotError {
    #[error("unknown plugin handle {0}")]
    UnknownHandle(u64),
    #[error("{0}")]
    StorePoisoned(String),
}

#[derive(Debug, thiserror::Error)]
pub enum WriteBackError {
    #[error(transparent)]
    Slot(#[from] SlotError),
    #[error("{0}")]
    RemoveRecords(String),
    #[error("rule write-back: {0:08X} is not in the target")]
    NotInTarget(u32),
    #[error("{0:08X}: parent group {1:?} missing in the target")]
    ParentGroupMissing(u32, Vec<GroupKey>),
    #[error("{0:?}: parent group missing in the target")]
    GroupPathMissing(Vec<GroupKey>),
    #[error("{form_id:08X}: no write-back for group type {kind}")]
    NoGroupWriteBack { form_id: u32, kind: i32 },
    #[error("{0}")]
    ChildIndex(String),
}

impl From<SlotError> for ConversionError {
    fn from(error: SlotError) -> Self {
        Self::external(error)
    }
}

impl From<WriteBackError> for ConversionError {
    fn from(error: WriteBackError) -> Self {
        Self::external(error)
    }
}

pub(crate) fn file_of(handle: u64) -> Option<PathBuf> {
    regen_taps::write::handle_file_path(handle).map(PathBuf::from).filter(|p| source_vfs::is_file(&p))
}

/// A read-only plugin from its file, or encoded from the handle when it was built in memory.
pub(crate) fn open_handle_file(handle: u64) -> Result<Arc<Plugin>, ConversionError> {
    match file_of(handle) {
        Some(path) => Plugin::open(&path).map(Arc::new).map_err(|e| ConversionError::context(format!("{}: {e}", path.display()), e)),
        None => {
            let (name, bytes) = regen_taps::write::encode_handle(handle).map_err(ConversionError::external)?;
            Plugin::from_bytes(name, bytes).map(Arc::new).map_err(ConversionError::external)
        }
    }
}

impl RuleInputs {
    pub(crate) fn with_world_indexes(world_indexes: Option<Arc<crate::run::WorldPluginIndexes>>) -> Self {
        Self { world_indexes, ..Self::default() }
    }

    #[allow(clippy::type_complexity)]
    pub fn get(&mut self, handles: &RuleHandles<'_>) -> Result<(Vec<Arc<Plugin>>, Option<Arc<Plugin>>, Arc<MasterStrings>), ConversionError> {
        if self.plugins.is_none() || self.plugin_handles.0 != handles.source || self.plugin_handles.1 != handles.masters {
            let open = |id| crate::run::WorldPluginIndexes::open(self.world_indexes.as_deref(), id, open_handle_file);
            let masters = handles.masters.iter().copied().map(open).collect::<Result<Vec<_>, _>>()?;
            let source = handles.source.map(open).transpose()?;
            let master_strings = MasterStrings::new(handles.masters.iter().map(|h| file_of(*h).unwrap_or_default()).collect());
            self.plugins = Some((masters, source, Arc::new(master_strings)));
            self.plugin_handles = (handles.source, handles.masters.to_vec());
        }
        Ok(self.plugins.clone().expect("opened above"))
    }

    /// Something other than a rule set run through these inputs may have changed the target's records.
    pub fn target_changed(&mut self) {
        self.target = None;
    }

    /// The target encoded, reusing the last encode when nothing has written records since.
    fn encoded_target(&mut self, handle: u64) -> Result<Plugin, ConversionError> {
        if let Some((cached, plugin)) = self.target.take() {
            if cached == handle {
                debug_assert!(
                    regen_taps::write::encode_handle(handle).is_ok_and(|(_, bytes)| bytes == plugin.bytes()),
                    "the cached target encode is stale"
                );
                self.target_reuses += 1;
                return Ok(plugin);
            }
        }
        let (name, bytes) = regen_taps::write::encode_handle(handle).map_err(ConversionError::external)?;
        Plugin::from_bytes(name, bytes).map_err(ConversionError::external)
    }
}

/// Whether writing `output` back changes the target's records, groups or header (what an encode reads);
/// string-table rows and mappings do not.
fn writes_records(output: &Output) -> bool {
    !output.changed.is_empty()
        || !output.added.is_empty()
        || !output.deletes.is_empty()
        || !output.first.is_empty()
        || !output.ensure_groups.is_empty()
        || !output.dropped_cell_children.is_empty()
        || output.header_next_object_id.is_some()
}

/// Runs `factory` on the live target. `None` when the rule set does not apply to this run.
pub fn run_rule_set(
    factory: RuleFactory,
    inputs: &mut RuleInputs,
    handles: &RuleHandles<'_>,
    mapper: &mut MapperState,
    interner: &StringInterner,
) -> Result<Option<Report>, ConversionError> {
    run_rule_set_with(factory, inputs, handles, mapper, interner, &mut Default::default())
}

/// [`run_rule_set`] for a world stage: the rules see `world_state` as `World::state` and their changes to it come back.
pub fn run_rule_set_with(
    factory: RuleFactory,
    inputs: &mut RuleInputs,
    handles: &RuleHandles<'_>,
    mapper: &mut MapperState,
    interner: &StringInterner,
    world_state: &mut conv_core::world_state::WorldState,
) -> Result<Option<Report>, ConversionError> {
    let run = RunContext {
        source_game: handles.source_game,
        target_game: handles.target_game,
        source_extracted_dir: handles.source_extracted_dir,
        target_extracted_dir: handles.target_extracted_dir,
        mod_path: handles.mod_path,
        whole_plugin: handles.whole_plugin,
        root_sig: handles.root_sig,
        defer_placed_child_ref_class: handles.defer_placed_child_ref_class,
        nif_assets: handles.nif_assets,
        frame_power_armor: handles.frame_power_armor,
        unresolved_source_refs: handles.unresolved_source_refs,
        dropped_output_object_ids: handles.dropped_output_object_ids,
    };
    let Some(mut rules) = (factory.build)(&run)? else { return Ok(None) };
    let started = std::time::Instant::now();
    let mut memory = vec![("begin", memory_now())];
    let vendor_dialogue = factory.name == conv_world::vendor_dialogue::FACTORY.name;
    // Vendor enrollment reads only target FACT/NPC_; later factories still need the shared inputs.
    let (masters, source, master_strings) = if vendor_dialogue {
        (Vec::new(), None, Arc::new(MasterStrings::new(Vec::new())))
    } else {
        inputs.get(handles)?
    };
    let opened = started.elapsed();
    let mut prepared = std::time::Duration::ZERO;
    let cached_target = inputs.target.as_ref().is_some_and(|(id, _)| *id == handles.target);
    let recentered_doors = factory.name == conv_world::xtel_recentre::FACTORY.name;
    // Each rule edits only records containing one of its fields. Its other lookups use
    // existence, signature or persistence flags, all retained in the header index.
    let field_view: Option<&[&str]> = [
        // SDSC: a Skyrim SOUN's descriptor, which its Sound properties are retargeted to.
        (conv_rules_fo76::quests::REPAIR_DANGLING_VMAD_REFS.name, &["VMAD", "SDSC"][..]),
        (conv_world::strip_refr_placed_child::FACTORY.name, &["XRMR", "XRFG", "XLYR", "XASP"][..]),
        (conv_world::teleport_doors::FACTORY.name, &["XTEL", "XASP", "XCZR", "XOWN"][..]),
        (conv_world::linked_refs::FACTORY.name, &["XLKR", "XPLK", "XESP", "XAPR", "XATR", "XLOC", "XNDP"][..]),
    ].into_iter().find_map(|(name, fields)| (factory.name == name).then_some(fields));
    // The late WRLD repair keeps its full snapshot for the following placed-reference rules.
    let projected_signatures: Option<&[&str]> = [
        (conv_rules_fo76::quests::REPAIR_RADIO_SCENE_PROPERTIES.name, &["QUST"][..]),
        (conv_rules_fo76::quests::CONVERT_HOLOTAPE_SCENES_TO_RADIO.name, &["NOTE", "SCEN", "QUST"][..]),
        (conv_core::rules::starter_quests::DISABLE_STARTER_AUTOSTART.name, &["QUST", "GLOB"][..]),
        (conv_core::rules::limb_blood::FILL_LIMB_BLOOD_TEXTURE_SETS.name, &["BPTD", "RACE", "IPDS", "IPCT"][..]),
        (conv_world::xtel_recentre::FACTORY.name, &["REFR"][..]),
    ].into_iter().find_map(|(name, sigs)| (factory.name == name).then_some(sigs));
    let filtered = if factory.name == conv_world::runtime_gates::FACTORY.name && let Some(source) = &source {
        inputs.target_changed();
        // The gate looks up mapped or preserved IDs, and never reads group paths or allocates a FormID.
        let gates = conv_world::runtime_gates::Gates::read(source);
        let targets = gates.target_locals(mapper.source_to_target.iter().map(|(s, t)| (s.local, t.local)));
        rules = Box::new(gates);
        prepared = started.elapsed() - opened;
        memory.push(("gate_evidence", memory_now()));
        let (name, bytes) = regen_taps::write::encode_handle_record_ids(handles.target, |raw| targets.contains(&(raw & 0x00FF_FFFF)))
            .map_err(ConversionError::external)?;
        Some((Plugin::from_bytes(name, bytes).map_err(ConversionError::external)?, Vec::new()))
    } else if factory.name == conv_world::placed_lod_flags::FACTORY.name && !cached_target && let Some(source) = &source {
        let flags = conv_world::placed_lod_flags::SourceFlags::read(source);
        let locals = flags.target_locals(mapper.source_to_target.iter().map(|(s, t)| (s.local, t.local)));
        rules = Box::new(flags);
        prepared = started.elapsed() - opened;
        Some(target_ids_with_groups(handles.target, |raw| locals.contains(&(raw & 0x00FF_FFFF)))?)
    } else if factory.name == conv_world::security_bars::FACTORY.name && !cached_target {
        let ids = collect_target_ids(handles.target, |rec, ids| {
            if rec.signature == "REFR" && effective_subrecords_for_record(rec).iter().find(|s| s.signature == "NAME")
                .is_some_and(|s| conv_world::security_bars::is_security_bar_base(&s.data)) {
                ids.insert(rec.form_id);
            }
        })?;
        Some(target_ids_with_groups(handles.target, |raw| ids.contains(&raw))?)
    } else if factory.name == conv_world::vault79_reactor::FACTORY.name && !cached_target {
        Some(target_ids_with_groups(handles.target, conv_world::vault79_reactor::reads_target_id)?)
    } else if factory.name == conv_world::placed_record_vmad::FACTORY.name && !cached_target {
        let targets = conv_world::placed_record_vmad::target_locals(mapper.source_to_target.iter().map(|(s, t)| (s.local, t.local)));
        Some(target_ids_with_groups(handles.target, |raw| targets.contains(&(raw & 0x00FF_FFFF)))?)
    } else if factory.name == conv_world::record_dependencies::FACTORY.name && !cached_target {
        filtered_target(handles.target, conv_world::record_dependencies::TARGET_SIGNATURES)?
    } else if !cached_target && let Some(fields) = field_view {
        Some(indexed_target(handles.target, &[], fields, &[])?)
    } else if !cached_target && [conv_world::projected::persistent_cell::FACTORY.name, conv_world::projected::placed_children::FACTORY.name].contains(&factory.name) {
        // The kernel resolves bases and reserves collisions using headers. Empty cell children groups
        // are destinations too. Only CELL templates, edited CELLs and WRLD names need their payloads.
        Some(indexed_target(handles.target, &["CELL", "WRLD"], &[], &[])?)
    } else if !cached_target && factory.name == conv_rules_fo76::placed_world::RESTORE_TERMINAL_NATIVE_DOOR_CONTROLS.name {
        // The master menu template can be overridden; ITXT starts a block extending to the next menu item.
        Some(indexed_target(handles.target, &["TERM"], &["ITXT"], &["NAME", "XLKR", "NTRM"])?)
    } else if !cached_target && (factory.name == conv_world::cell_locations::FACTORY.name || factory.name == conv_world::sky_regions::FACTORY.name) {
        let other = if factory.name == conv_world::sky_regions::FACTORY.name { "REGN" } else { "LCTN" };
        // Sky also resolves an override CELL's local ID in the output's own namespace.
        let locals = collect_target_ids(handles.target, |record, ids| {
            if record.signature == "CELL" || record.signature == other {
                ids.insert(record.form_id & 0x00FF_FFFF);
            }
        })?;
        Some(target_ids_with_groups(handles.target, |raw| locals.contains(&(raw & 0x00FF_FFFF)))?)
    } else if !cached_target && let Some(sigs) = projected_signatures {
        // These rules only edit existing records and never consult their group paths. Selecting IDs
        // keeps every occurrence of a shadowed record and preserves the plugin's own-index markers.
        let ids = if recentered_doors && world_state.recentre_offsets.is_empty() {
            FxHashSet::default()
        } else {
            collect_target_ids(handles.target, |record, ids| {
                if sigs.contains(&record.signature.as_str()) && (!recentered_doors || effective_subrecords_for_record(record).iter().any(|sub| sub.signature == "XTEL")) {
                    ids.insert(record.form_id);
                }
            })?
        };
        let (name, bytes) = regen_taps::write::encode_handle_record_ids(handles.target, |raw| ids.contains(&raw)).map_err(ConversionError::external)?;
        Some((Plugin::from_bytes(name, bytes).map_err(ConversionError::external)?, Vec::new()))
    } else if factory.name == conv_world::light_radii::FACTORY.name && !cached_target {
        let ids = collect_target_ids(handles.target, |record, ids| {
            if record.signature == "LIGH" || (record.signature == "REFR" && effective_subrecords_for_record(record)
                .iter().any(|sub| matches!(sub.signature.as_str(), "XRDS" | "XLIG"))) {
                ids.insert(record.form_id);
            }
        })?;
        Some(target_ids_with_groups(handles.target, |raw| ids.contains(&raw))?)
    } else if factory.name == conv_rules_fo76::quests::ATTACH_HOLOTAPE_STAGE_LISTENER.name && !cached_target {
        let source_ids: FxHashSet<_> = conv_rules_fo76::quests::holotape_listener_source_locals().collect();
        let mapped: FxHashSet<_> = mapper.source_to_target.iter().filter(|(s, _)| source_ids.contains(&s.local)).map(|(_, t)| t.local).collect();
        let ids = collect_target_ids(handles.target, |record, ids| {
            // Scene exclusivity considers every NOTE, including references outside the listener policies.
            if record.signature == "NOTE" {
                ids.insert(record.form_id);
                let fields = effective_subrecords_for_record(record);
                if let Some(raw) = fields.iter().find(|sub| sub.signature == "SNAM").and_then(|sub| sub.data.as_ref().try_into().ok()) {
                    ids.insert(u32::from_le_bytes(raw));
                }
            }
        })?;
        Some(target_ids_with_groups(handles.target, |raw| ids.contains(&raw) || mapped.contains(&(raw & 0x00FF_FFFF)))?)
    } else if vendor_dialogue && !mapper.source_to_target.keys().any(|key| {
        key.local == 0 && interner.resolve(key.plugin).is_some_and(|name| name.eq_ignore_ascii_case(conv_world::vendor_dialogue::SYNTH_PLUGIN))
    }) {
        inputs.target_changed();
        vendor_target(handles.target)?
    } else if factory.name == conv_world::loc_ref_types::FACTORY.name {
        inputs.target_changed();
        filtered_target(handles.target, &[*b"LCTN", *b"ACHR", *b"REFR", *b"PGRE", *b"PHZD", *b"PMIS", *b"PARW", *b"PBAR", *b"PBEA", *b"PCON", *b"PFLA"])?
    } else if factory.name == conv_world::material_swaps::FACTORY.name {
        inputs.target_changed();
        filtered_target(handles.target, &[*b"REFR", *b"MSWP"])?
    } else {
        None
    };
    let limited = filtered.is_some();
    let (target, occupied) = match filtered {
        Some(view) => view,
        None => (inputs.encoded_target(handles.target)?, Vec::new()),
    };
    memory.push(("encoded", memory_now()));
    let encoded = started.elapsed();
    memory.push(("indexed", memory_now()));
    let (report, next_object_id, (mut output, pristine)) = {
        let target_handle = handles.target;
        let mut world = World::new(target, masters.clone(), source.clone());
        let needs_mapper = rules.needs_mapper();
        if needs_mapper {
            let mappings = mapper.source_to_target.iter().map(|(s, t)| ((s.plugin, s.local), (t.plugin, t.local)));
            let mut allocator = allocator_table(mapper);
            allocator.reserved.extend(occupied);
            world = world.with_mapper_symbols(&allocator, mappings, |sym| interner.resolve(sym).unwrap_or_default())
                .with_converter_ids(mapper.converter_ids.clone());
        }
        let mut world = world
            .with_strings(move || handle_strings(target_handle))
            .with_master_strings(master_strings)
            .with_state(std::mem::take(world_state));
        if factory.name == conv_rules_fo76::placed_world::RESTORE_TERMINAL_NATIVE_DOOR_CONTROLS.name {
            world = world.with_master_text_strings(move |requests| handle_master_text_strings(target_handle, requests));
        }
        let mut host = LiveHost::new(FormKeyMapper::from_state(mapper, interner), handles, masters, source);
        let mut world = world.with_host(&mut host);
        memory.push(("world", memory_now()));
        let report = rules.run(&mut world);
        memory.push(("ran", memory_now()));
        (report, needs_mapper.then(|| world.next_object_id()), world.into_output_and_target())
    };
    memory.push(("dropped", memory_now()));
    let ran = started.elapsed();
    if let Some(error) = report.error() {
        return Err((error).into());
    }
    *world_state = std::mem::take(&mut output.state);
    let reusable = (!limited && !writes_records(&output)).then_some(pristine);
    write_back(handles.target, &mut output)?;
    write_back_strings(handles.target, &output.strings)?;
    inputs.target = reusable.map(|snapshot| (handles.target, snapshot));
    if let Some(cursor) = next_object_id {
        mapper.claim_allocated(&output.allocated, cursor);
    } else {
        debug_assert!(output.allocated.is_empty() && output.mappings.is_empty() && output.converter_ids.is_empty());
    }
    mapper.converter_ids.absorb(std::mem::take(&mut output.converter_ids)).map_err(ConversionError::InvalidData)?;
    let mut run_mapper = FormKeyMapper::from_state(mapper, interner);
    for (source, target) in &output.mappings {
        run_mapper.add_mapping(key(interner, source), key(interner, target));
    }
    memory.push(("written", memory_now()));
    log_rule_timings(factory.name, opened, encoded - opened - prepared, ran - encoded + prepared, started.elapsed() - ran, &memory);
    Ok(Some(report))
}

pub(crate) fn log_rule_timings(
    name: &str, open: std::time::Duration, encode: std::time::Duration, rules: std::time::Duration, write: std::time::Duration,
    memory: &[(&str, (usize, usize))],
) {
    eprintln!(
        "[rules] {} open_inputs_ms={} encode_target_ms={} rules_ms={} write_back_ms={}",
        name, open.as_millis(), encode.as_millis(), rules.as_millis(), write.as_millis()
    );
    let memory: Vec<String> = memory.iter().map(|(at, (ws, private))| format!("{at}={:.2}/{:.2}", *ws as f64 / 1e9, *private as f64 / 1e9)).collect();
    eprintln!("[rules_memory] {} ws/private_gb {}", name, memory.join(" "));
}

/// Vendor enrollment reads FACT and NPC_ only. A filtered encode cannot infer the own index from omitted records or
/// resolve a FormID shadowed by another signature, so those cases use the full view.
fn vendor_target(handle: u64) -> Result<Option<(Plugin, Vec<u32>)>, ConversionError> {
    filtered_target(handle, &[*b"FACT", *b"NPC_"])
}

fn target_ids_with_groups(handle: u64, keep: impl Fn(u32) -> bool) -> Result<(Plugin, Vec<u32>), ConversionError> {
    let (name, bytes) = regen_taps::write::encode_handle_record_ids_with_groups(handle, keep).map_err(ConversionError::external)?;
    Ok((Plugin::from_bytes(name, bytes).map_err(ConversionError::external)?, Vec::new()))
}

fn collect_target_ids(handle: u64, mut visit: impl FnMut(&ParsedRecord, &mut FxHashSet<u32>)) -> Result<FxHashSet<u32>, ConversionError> {
    with_slot(handle, |slot| {
        let mut ids = FxHashSet::default();
        conv_rules_fo76::placed_world::for_each_record(&slot.parsed.root_items, &mut |record| visit(record, &mut ids));
        Ok(ids)
    })
}

fn indexed_target(handle: u64, signatures: &[&str], complete_if_present: &[&str], lookup_fields: &[&str]) -> Result<(Plugin, Vec<u32>), ConversionError> {
    let (name, bytes) = regen_taps::write::encode_handle_indexed_view(handle, signatures, complete_if_present, lookup_fields).map_err(ConversionError::external)?;
    Ok((Plugin::from_bytes(name, bytes).map_err(ConversionError::external)?, Vec::new()))
}

fn filtered_target(handle: u64, signatures: &[Sig]) -> Result<Option<(Plugin, Vec<u32>)>, ConversionError> {
    let (name, bytes) = regen_taps::write::encode_handle_sigs(handle, Some(signatures)).map_err(ConversionError::external)?;
    let view = Plugin::from_bytes(name, bytes).map_err(ConversionError::external)?;
    with_slot(handle, |slot| {
        let mut occupied = Vec::new();
        let own = view.masters.len() as u32;
        let mut safe = view.own_index() == own;
        conv_rules_fo76::placed_world::for_each_record(&slot.parsed.root_items, &mut |record| {
            if !signatures.iter().any(|sig| sig == record.signature.as_bytes()) {
                let raw = record.form_id;
                if raw >> 24 == own {
                    occupied.push(raw & 0x00FF_FFFF);
                }
                safe &= !view.contains(raw) && !matches!(raw >> 24, 0xFD | 0xFE);
            }
        });
        Ok(safe.then_some((view, occupied)))
    })
}

/// `mapper.to_table` without its mappings (a named copy of every one), for [`World::with_mapper_symbols`].
fn allocator_table(mapper: &MapperState) -> conv_core::mapper::MapperTable {
    conv_core::mapper::MapperTable {
        map: Vec::new(),
        next_object_id: mapper.next_object_id,
        floor: mapper.floor(),
        used: mapper.used_object_ids.iter().copied().collect(),
        reserved: mapper.reserved_generated_object_ids.iter().copied().collect(),
        leased: mapper.leased_object_ids.iter().copied().collect(),
        preserve_source_ids: mapper.options.preserve_source_ids,
        source_plugins: mapper.options.preserved_plugins(),
        moved_plugins: mapper.options.moved_plugins(),
    }
}

/// The process's working set and private bytes.
pub(crate) fn memory_now() -> (usize, usize) {
    memory_stats::memory_stats().map_or((0, 0), |m| (m.physical_mem, m.virtual_mem))
}

/// [`run_rule_set_with`] for one call instead of a rule set: `f` runs on the live target (only `sigs`' records when given;
/// `f` must read and write no others), and its changes are written back and claimed the same way.
pub fn with_world<R>(
    inputs: &mut RuleInputs,
    handles: &RuleHandles<'_>,
    sigs: Option<&[Sig]>,
    mapper: &mut MapperState,
    interner: &StringInterner,
    f: impl FnOnce(&mut World<'_>) -> Result<R, ConversionError>,
) -> Result<R, ConversionError> {
    inputs.target_changed();
    let (masters, source, master_strings) = inputs.get(handles)?;
    let (name, bytes) = regen_taps::write::encode_handle_sigs(handles.target, sigs).map_err(ConversionError::external)?;
    let target = Plugin::from_bytes(name, bytes).map_err(ConversionError::external)?;
    let table = mapper.to_table(interner);
    let converter_ids = mapper.converter_ids.clone();
    let (result, next_object_id, mut output) = {
        let mut host = LiveHost::new(FormKeyMapper::from_state(mapper, interner), handles, masters.clone(), source.clone());
        let target_handle = handles.target;
        let mut world = World::new(target, masters, source)
            .with_mapper(&table)
            .with_converter_ids(converter_ids)
            .with_strings(move || handle_strings(target_handle))
            .with_master_strings(master_strings)
            .with_host(&mut host);
        let result = f(&mut world);
        (result, world.next_object_id(), world.into_output())
    };
    let result = result?;
    write_back(handles.target, &mut output)?;
    write_back_strings(handles.target, &output.strings)?;
    mapper.claim_allocated(&output.allocated, next_object_id);
    mapper.converter_ids.absorb(std::mem::take(&mut output.converter_ids)).map_err(ConversionError::InvalidData)?;
    let mut run_mapper = FormKeyMapper::from_state(mapper, interner);
    for (source, target) in &output.mappings {
        run_mapper.add_mapping(key(interner, source), key(interner, target));
    }
    Ok(result)
}

/// Runs `rules` on a plugin handle outside a conversion run (the held final plugin) against `source`, with no masters,
/// mapper or host. `sigs` limits the world to those signatures (the rule set must read and write no others).
pub fn run_on_handle(
    target: u64,
    sigs: Option<&[Sig]>,
    source: Option<Arc<Plugin>>,
    rules: &dyn conv_core::engine::RuleSet,
) -> Result<Report, ConversionError> {
    let started = std::time::Instant::now();
    let (name, bytes) = regen_taps::write::encode_handle_sigs(target, sigs).map_err(ConversionError::external)?;
    let plugin = Plugin::from_bytes(name, bytes).map_err(ConversionError::external)?;
    let encoded = started.elapsed();
    let mut world = World::new(plugin, Vec::new(), source).with_strings(move || handle_strings(target));
    let report = rules.run(&mut world);
    let mut output = world.into_output();
    let ran = started.elapsed();
    if let Some(error) = report.error() {
        return Err((error).into());
    }
    write_back(target, &mut output)?;
    write_back_strings(target, &output.strings)?;
    eprintln!(
        "[rules] on handle encode_target_ms={} rules_ms={} write_back_ms={}",
        encoded.as_millis(),
        (ran - encoded).as_millis(),
        (started.elapsed() - ran).as_millis()
    );
    Ok(report)
}

/// Runs the post-copy LCTN repair on the live target tree in place, with the same mappings and report. The rule set's world
/// form parses a second copy of the encoded target, which was the regen's memory peak.
pub fn repair_lctn_in_place(target: u64, source: Option<u64>, mapper: &MapperState, interner: &StringInterner) -> Result<Report, ConversionError> {
    use conv_rules_fo76::placed_world::{REPAIR_RAW_LCTN_FORMIDS, lctn_formids};
    let name = REPAIR_RAW_LCTN_FORMIDS.name;
    let source_name = source.map(plugin_name_of).transpose()?;
    let mut report = Report::default();
    with_slot::<_, ConversionError>(target, |slot| {
        let mut has_lctn = false;
        conv_rules_fo76::placed_world::for_each_record(&slot.parsed.root_items, &mut |r| has_lctn |= r.signature.as_str() == "LCTN");
        if !has_lctn {
            return Ok(());
        }
        let masters = &slot.parsed.header.masters;
        let own_index = masters.len() as u32;
        let mut encoded_targets = FxHashMap::default();
        for (s, t) in &mapper.source_to_target {
            let s_name = interner.resolve(s.plugin).unwrap_or_default();
            if !source_name.as_deref().is_some_and(|n| s_name.eq_ignore_ascii_case(n)) {
                continue;
            }
            // `World::target_raw`, a key in neither the masters nor the output read as the output's, as the rule does.
            let t_name = interner.resolve(t.plugin).unwrap_or_default();
            let index = masters.iter().position(|m| m.eq_ignore_ascii_case(t_name)).map_or(own_index, |i| i as u32);
            encoded_targets.insert(s.local, if t.local == 0 { 0 } else { (index << 24) | t.local });
        }
        let rules = lctn_formids::rewrite(&mut slot.parsed.root_items, own_index, encoded_targets, false);
        report.diagnostic(
            name,
            format!("[lctn_persistence] rows_rehomed={} rows_dropped={} refs_changed={}", rules.rows_rehomed, rules.rows_dropped, rules.refs_changed),
        );
        report.changed(name, rules.records_changed as usize);
        if !rules.changed_form_ids.is_empty() {
            let form_ids: FxHashSet<u32> = rules.changed_form_ids.into_iter().collect();
            slot.apply_write_effect(&WriteEffect::RecordContents { form_ids: form_ids.into_iter().collect() });
        }
        Ok(())
    })?;
    Ok(report)
}

/// The name a handle's plugin goes by in a rule world: its file's name, else the encoded snapshot's.
fn plugin_name_of(handle: u64) -> Result<String, ConversionError> {
    match file_of(handle) {
        Some(path) => Ok(path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()),
        None => with_slot(handle, |slot| Ok(handle_plugin_name(&slot.parsed))),
    }
}

/// `regen_taps::write`'s name for an encoded handle.
fn handle_plugin_name(plugin: &esp_authoring_core::plugin_runtime::ParsedPlugin) -> String {
    if plugin.plugin_name.is_empty() { "target.esp".to_string() } else { plugin.plugin_name.clone() }
}

pub fn handle_form_ids(target: u64, sig: Sig) -> Result<FxHashSet<u32>, SlotError> {
    fn walk(items: &[ParsedItem], sig: &[u8], out: &mut FxHashSet<u32>) {
        for item in items {
            match item {
                ParsedItem::Record(record) if record.signature.as_bytes() == sig => {
                    out.insert(record.form_id);
                }
                ParsedItem::Record(_) => {}
                ParsedItem::Group(group) => walk(&group.children, sig, out),
            }
        }
    }
    with_slot(target, |slot| {
        let mut out = FxHashSet::default();
        walk(&slot.parsed.root_items, &sig, &mut out);
        Ok(out)
    })
}

fn key(interner: &StringInterner, (plugin, local): &NamedKey) -> FormKey {
    FormKey { local: *local, plugin: interner.intern(plugin) }
}

fn named(interner: &StringInterner, key: FormKey) -> NamedKey {
    (interner.resolve(key.plugin).unwrap_or_default().to_string(), key.local)
}

fn with_slot<T, E: From<SlotError>>(handle: u64, f: impl FnOnce(&mut NativePluginSlot) -> Result<T, E>) -> Result<T, E> {
    let mut store = plugin_handle_store_ref().lock().map_err(|e| SlotError::StorePoisoned(e.to_string()))?;
    f(store.get_mut(&handle).ok_or(SlotError::UnknownHandle(handle))?)
}

/// The handle's string tables, every language (the lazily read ones materialized).
fn handle_strings(target: u64) -> Option<StringTables> {
    with_slot::<_, SlotError>(target, |slot| {
        let state = slot.strings_mut();
        state.materialize_all();
        let languages = state.by_language.iter().map(|(lang, table)| (lang.clone(), table.iter().map(|(id, t)| (*id, t.clone())).collect()));
        let kinds = state.table_types.iter().filter_map(|(id, t)| Some((*id, StringKind::from_ext(t)?)));
        Ok(StringTables::new(&state.default_language, languages, kinds))
    })
    .ok()
}

fn handle_master_text_strings(target: u64, requests: &[(u32, Option<String>)]) -> Option<StringTables> {
    with_slot::<_, SlotError>(target, |slot| {
        let state = slot.strings_mut();
        state.materialize_all();
        Ok(project_master_text_strings(state, requests))
    })
    .ok()
}

fn project_master_text_strings(state: &LocalizedStringsState, requests: &[(u32, Option<String>)]) -> StringTables {
    let default = state.default_language.trim();
    let texts: FxHashSet<_> = requests.iter().map(|(id, text)| text.clone().unwrap_or_else(|| format!("LOC_{id:08X}"))).collect();
    let ids: FxHashSet<_> = requests.iter().filter(|(_, text)| text.is_none()).map(|(id, _)| *id).collect();
    let kind = |id| state.table_types.get(&id).and_then(|ext| StringKind::from_ext(ext));
    let mut kinds = FxHashMap::default();
    let languages = state
        .by_language
        .iter()
        .map(|(lang, table)| {
            let mut rows: Vec<_> = ids.iter().filter_map(|id| Some((*id, table.get(id)?.clone()))).collect();
            if lang == default {
                rows.extend(table.iter().filter(|(id, text)| !ids.contains(id) && texts.contains(text.as_str())).map(|(id, text)| (*id, text.clone())));
            }
            kinds.extend(rows.iter().filter_map(|(id, _)| Some((*id, kind(*id)?))));
            (lang.clone(), rows)
        })
        .collect::<Vec<_>>();
    let free_ids = (1..)
        .filter(|id| state.by_language.values().all(|table| !table.contains_key(id)) && kind(*id).is_none())
        .take(requests.len())
        .collect();
    StringTables::new(default, languages, kinds).with_known_free_ids(free_ids)
}

#[cfg(test)]
mod master_text_projection_tests {
    use super::*;

    #[test]
    fn sparse_master_texts_match_full_interleaved_lookups_allocations_and_writeback() {
        let state = LocalizedStringsState {
            default_language: " en ".into(),
            by_language: [
                ("en".into(), [(5, "Door control".into()), (8, "Door control".into()), (9, "Door control".into()), (12, "LOC_00000007".into())].into()),
                ("fr".into(), [(1, "".into()), (2, "Existing".into())].into()),
                ("de".into(), Default::default()),
            ].into(),
            table_types: [(4, "dlstrings".into()), (8, "dlstrings".into()), (9, "strings".into()), (2, "strings".into())].into(),
            ..Default::default()
        };
        let requests = vec![
            (8, Some("Door control".into())),
            (2, None),
            (7, None),
            (99, Some("Open the door".into())),
            (3, None),
            (4, None),
            (0, Some(String::new())),
            (8, None),
        ];
        let mut sparse = project_master_text_strings(&state, &requests);
        let mut full = StringTables::new(
            &state.default_language,
            state.by_language.iter().map(|(lang, rows)| (lang.clone(), rows.iter().map(|(id, text)| (*id, text.clone())).collect())),
            state.table_types.iter().filter_map(|(id, ext)| Some((*id, StringKind::from_ext(ext)?))),
        );
        let intern = |tables: &mut StringTables| {
            requests.iter().flat_map(|(id, text)| tables.intern_master_text(*id, text.as_deref(), StringKind::Strings).to_le_bytes()).collect::<Vec<_>>()
        };
        let expected = [9u32, 2, 12, 3, 3, 6, 7, 10].into_iter().flat_map(u32::to_le_bytes).collect::<Vec<_>>();
        assert_eq!(intern(&mut full), expected);
        assert_eq!(intern(&mut sparse), expected);
        assert_eq!(sparse.touched_state(), full.touched_state());
    }
}

pub(crate) fn write_back_strings(target: u64, rows: &[TouchedString]) -> Result<(), SlotError> {
    if rows.is_empty() {
        return Ok(());
    }
    with_slot(target, |slot| {
        let state = slot.strings_mut();
        for (id, texts, kind) in rows {
            for (language, text) in texts {
                state.by_language.entry(language.clone()).or_default().insert(*id, text.clone());
            }
            if let Some(kind) = kind {
                state.table_types.insert(*id, kind.ext().to_ascii_lowercase());
            }
        }
        Ok(())
    })
}

fn parsed(rec: Rec) -> ParsedRecord {
    ParsedRecord {
        signature: String::from_utf8_lossy(&rec.sig).as_ref().into(),
        form_id: rec.form_id,
        flags: rec.flags,
        version_control: rec.version_control,
        form_version: Some(rec.form_version),
        version2: Some(rec.version2),
        subrecords: rec
            .subs
            .into_iter()
            .map(|s| ParsedSubrecord { signature: String::from_utf8_lossy(&s.sig).as_ref().into(), data: Bytes::from(s.data), semantic_type: None })
            .collect(),
        raw_payload: None,
        parse_error: None,
    }
}

#[cfg(test)]
pub(crate) fn rec(record: ParsedRecord) -> Rec {
    let sig = |s: &str| -> Sig { s.as_bytes().try_into().unwrap_or(*b"????") };
    Rec {
        sig: sig(record.signature.as_str()),
        form_id: record.form_id,
        flags: record.flags,
        version_control: record.version_control,
        form_version: record.form_version.unwrap_or(0),
        version2: record.version2.unwrap_or(0),
        subs: record.subrecords.iter().map(|s| Sub { sig: sig(s.signature.as_str()), data: s.data.to_vec() }).collect(),
    }
}

/// Replaces the first occurrence of each record in `changed`, keeping its storage compression bit.
fn replace_first(items: &mut [ParsedItem], changed: &mut FxHashMap<u32, Rec>, applied: &mut Vec<u32>) {
    for item in items {
        if changed.is_empty() {
            return;
        }
        match item {
            ParsedItem::Record(record) => {
                if let Some(rec) = changed.remove(&record.form_id) {
                    let compressed = record.flags & FLAG_COMPRESSED;
                    *record = parsed(rec);
                    record.flags |= compressed;
                    applied.push(record.form_id);
                }
            }
            ParsedItem::Group(group) => replace_first(&mut group.children, changed, applied),
        }
    }
}

/// Moves `output.added` into the target (left empty); the other fields stay for the caller.
pub(crate) fn write_back(target: u64, output: &mut Output) -> Result<(), WriteBackError> {
    let (first_recs, other_recs): (Vec<Rec>, Vec<Rec>) = std::mem::take(&mut output.added).into_iter().partition(|r| output.first.contains(&r.form_id));
    let output = &*output;
    if !output.deletes.is_empty() {
        plugin_handle_remove_records_native(target, output.deletes.clone()).map_err(|e| WriteBackError::RemoveRecords(e.to_string()))?;
    }
    with_slot(target, |slot| {
        if !output.dropped_cell_children.is_empty() {
            drop_cell_children(&mut slot.parsed.root_items, &output.dropped_cell_children);
        }
        if !output.changed.is_empty() {
            let mut changed: FxHashMap<u32, Rec> = output.changed.iter().map(|r| (r.form_id, r.clone())).collect();
            let mut applied = Vec::with_capacity(changed.len());
            replace_first(&mut slot.parsed.root_items, &mut changed, &mut applied);
            if let Some(missing) = changed.keys().min() {
                return Err(WriteBackError::NotInTarget(*missing));
            }
            slot.apply_write_effect(&WriteEffect::RecordContents { form_ids: applied.into_iter().collect() });
        }
        if let Some(next) = output.header_next_object_id {
            slot.parsed.header.next_object_id = slot.parsed.header.next_object_id.max(next);
        }
        let header_size = slot.parsed.header_size;
        let mut structural = !output.first.is_empty() || !output.ensure_groups.is_empty() || !output.dropped_cell_children.is_empty();
        for rec in first_recs {
            let path = output.placement.get(&rec.form_id).map_or(&[][..], Vec::as_slice);
            let group = group_at_path(&mut slot.parsed.root_items, path, None)
                .ok_or_else(|| WriteBackError::ParentGroupMissing(rec.form_id, path.to_vec()))?;
            group.children.insert(0, ParsedItem::Record(parsed(rec)));
        }
        for path in &output.ensure_groups {
            group_at_path(&mut slot.parsed.root_items, path, Some(header_size))
                .ok_or_else(|| WriteBackError::GroupPathMissing(path.clone()))?;
        }
        // Topic children go last: a DIAL inserted after the topic index was built is missing from it, so each INFO falls back to a
        // whole-plugin insert plus an index rebuild.
        let (topic_recs, mut other_recs): (Vec<Rec>, Vec<Rec>) = other_recs.into_iter().partition(|rec| {
            output.placement.get(&rec.form_id).and_then(|path| path.last()).is_some_and(|group| group.kind == TOPIC_CHILDREN)
        });
        other_recs.extend(topic_recs);
        let (mut quest_children, mut topic_children) = (None, None);
        let mut cell_children = PathCursor::default();
        for rec in other_recs {
            let form_id = rec.form_id;
            let inserted = match output.placement.get(&form_id).and_then(|path| path.last()) {
                None => {
                    structural |= !insert_parsed_record_in_slot_indexed(slot, parsed(rec));
                    true
                }
                Some(group) => {
                    structural = true;
                    let parent = u32::from_le_bytes(group.label);
                    match group.kind {
                        QUEST_CHILDREN => {
                            let index = quest_children.get_or_insert_with(|| build_quest_child_insert_index(slot));
                            insert_quest_child_record_indexed_in_slot(slot, index, parent, parsed(rec)).map_err(WriteBackError::ChildIndex)?
                        }
                        TOPIC_CHILDREN => {
                            let index = topic_children.get_or_insert_with(|| build_topic_child_insert_index(slot));
                            insert_topic_child_record_indexed_in_slot(slot, index, parent, parsed(rec)).map_err(WriteBackError::ChildIndex)?
                        }
                        INTERIOR_SUBBLOCK => {
                            let path = &output.placement[&form_id];
                            insert_interior_cell(&mut slot.parsed.root_items, path, parsed(rec), header_size)
                        }
                        CELL_PERSISTENT_CHILDREN | CELL_TEMPORARY_CHILDREN => {
                            let path = &output.placement[&form_id];
                            let record = slot.pack_placed_record(parsed(rec));
                            match cell_children.group(&mut slot.parsed.root_items, path, header_size) {
                                Some(group) => {
                                    group.children.push(ParsedItem::Record(record));
                                    true
                                }
                                None => false,
                            }
                        }
                        kind => return Err(WriteBackError::NoGroupWriteBack { form_id, kind }),
                    }
                }
            };
            if !inserted {
                return Err(WriteBackError::ParentGroupMissing(form_id, output.placement.get(&form_id).cloned().unwrap_or_default()));
            }
        }
        if structural {
            slot.invalidate_sections();
            slot.clear_record_count_cache();
        }
        Ok(())
    })
}

fn drop_cell_children(items: &mut Vec<ParsedItem>, object_ids: &FxHashSet<u32>) {
    items.retain(|item| {
        !matches!(item, ParsedItem::Group(g) if g.group_type == CELL_CHILDREN && object_ids.contains(&(u32::from_le_bytes(g.label) & 0x00FF_FFFF)))
    });
    for item in items {
        if let ParsedItem::Group(group) = item {
            drop_cell_children(&mut group.children, object_ids);
        }
    }
}

/// An interior CELL at the end of its sub-block (`path`, every missing group made at its parent's end), with
/// its cell-children group after it.
fn insert_interior_cell(items: &mut Vec<ParsedItem>, path: &[GroupKey], cell: ParsedRecord, header_size: usize) -> bool {
    for depth in 1..path.len() {
        if group_indices(items, &path[..depth], Some(header_size)).is_none() {
            return false;
        }
    }
    let label = cell.form_id.to_le_bytes();
    let Some(subblock) = group_at_path(items, path, Some(header_size)) else { return false };
    subblock.children.push(ParsedItem::Record(cell));
    let children = GroupKey { label, kind: CELL_CHILDREN };
    group_indices(&mut subblock.children, &[children], Some(header_size)).is_some()
}

/// Child indices from `items` down to the group at `path` (outermost first). With `create` (the plugin's header size), a
/// missing last group is made: a world's, cell's or topic's children group (kinds 1, 6, 7) right after its parent record when
/// that is in the same list, any other at the end. The first matching group is taken at each depth; on a miss the parent path
/// is looked up through every same-keyed group, because a merged legacy source repeats interior block and sub-block groups
/// and the cell-children group can sit in a later copy.
fn group_indices(items: &mut Vec<ParsedItem>, path: &[GroupKey], create: Option<usize>) -> Option<Vec<usize>> {
    if let Some(indices) = first_match_indices(items, path, create) {
        return Some(indices);
    }
    let (last, parent) = path.split_last()?;
    let mut indices = Vec::with_capacity(path.len());
    if !find_group_path(items, parent, &mut indices) {
        return None;
    }
    let group = descend(items, &indices)?;
    indices.extend(first_match_indices(&mut group.children, std::slice::from_ref(last), create)?);
    Some(indices)
}

/// Depth-first over every group matching each key of `path`; `indices` holds the first full match.
fn find_group_path(items: &[ParsedItem], path: &[GroupKey], indices: &mut Vec<usize>) -> bool {
    let Some((key, rest)) = path.split_first() else { return true };
    for (index, item) in items.iter().enumerate() {
        let ParsedItem::Group(g) = item else { continue };
        if g.group_type != key.kind || g.label != key.label {
            continue;
        }
        indices.push(index);
        if find_group_path(&g.children, rest, indices) {
            return true;
        }
        indices.pop();
    }
    false
}

fn first_match_indices(items: &mut Vec<ParsedItem>, path: &[GroupKey], create: Option<usize>) -> Option<Vec<usize>> {
    let mut indices = Vec::with_capacity(path.len());
    let mut list = items;
    for (depth, key) in path.iter().enumerate() {
        let found =
            list.iter().position(|item| matches!(item, ParsedItem::Group(g) if g.group_type == key.kind && g.label == key.label));
        let index = match (found, create) {
            (Some(index), _) => index,
            (None, Some(header_size)) if depth + 1 == path.len() => {
                let parent = u32::from_le_bytes(key.label);
                let after_parent = matches!(key.kind, 1 | 6 | 7)
                    .then(|| list.iter().position(|item| matches!(item, ParsedItem::Record(r) if r.form_id == parent)))
                    .flatten();
                let at = after_parent.map_or(list.len(), |i| i + 1);
                let tail = Bytes::from(vec![0u8; header_size.saturating_sub(16)]);
                list.insert(at, ParsedItem::Group(ParsedGroup { label: key.label, group_type: key.kind, tail, children: Vec::new() }));
                at
            }
            (None, _) => return None,
        };
        indices.push(index);
        let ParsedItem::Group(group) = &mut list[index] else { unreachable!("indices point at groups") };
        list = &mut group.children;
    }
    Some(indices)
}

fn descend<'a>(items: &'a mut [ParsedItem], indices: &[usize]) -> Option<&'a mut ParsedGroup> {
    let (first, rest) = indices.split_first()?;
    let ParsedItem::Group(group) = &mut items[*first] else { return None };
    if rest.is_empty() { Some(group) } else { descend(&mut group.children, rest) }
}

fn group_at_path<'a>(items: &'a mut Vec<ParsedItem>, path: &[GroupKey], create: Option<usize>) -> Option<&'a mut ParsedGroup> {
    let indices = group_indices(items, path, create)?;
    descend(items, &indices)
}

/// The last cell-children path resolved, so a run of records into one cell walks the tree once. Valid
/// while groups are only appended (a created section group goes at its parent's end).
#[derive(Default)]
struct PathCursor {
    path: Vec<GroupKey>,
    indices: Vec<usize>,
}

impl PathCursor {
    fn group<'a>(&mut self, items: &'a mut Vec<ParsedItem>, path: &[GroupKey], header_size: usize) -> Option<&'a mut ParsedGroup> {
        if self.path != path {
            self.indices = group_indices(items, path, Some(header_size))?;
            self.path = path.to_vec();
        }
        descend(items, &self.indices)
    }
}

pub fn fixup_reports(report: &Report, elapsed_ms: u64, interner: &StringInterner) -> Vec<(String, crate::fixups::FixupReport)> {
    report
        .rules
        .iter()
        .map(|rule| {
            let mut fixup = crate::fixups::FixupReport::empty();
            fixup.records_changed = rule.changed as u32;
            fixup.records_added = rule.added as u32;
            fixup.records_dropped = rule.deleted as u32;
            fixup.warnings = rule.warnings.iter().map(|w| interner.intern(w)).collect();
            for line in &rule.diagnostics {
                // AddonNode index reassignments go to the NIF phase's decision channel, not the log.
                match line.strip_prefix(conv_rules_fo76::misc::ADDON_NODE_INDEX_REMAP).and_then(|r| r.split_once("->")) {
                    Some((old, new)) => fixup.addon_index_remap.extend(old.parse().ok().zip(new.parse().ok())),
                    None => fixup.diagnostics.push(interner.intern(line)),
                }
            }
            fixup.message = rule.message.as_deref().map(|m| interner.intern(m));
            fixup.elapsed_ms = elapsed_ms;
            (rule.rule.to_string(), fixup)
        })
        .collect()
}

/// The live run as a world's [`Host`]: the run's mapper (synced in before each call) and the translate lane's record codec
/// on raw records, with localized strings bound in the target handle's tables.
pub struct LiveHost<'m> {
    mapper: FormKeyMapper<'m>,
    target: u64,
    source: Option<u64>,
    masters: Vec<u64>,
    source_game: String,
    target_game: String,
    /// String ids the target's tables held after the last sync or take, and their count.
    known_strings: Option<(FxHashSet<u32>, usize)>,
    target_assets: Option<std::sync::Arc<crate::target_assets::TargetAssetStore>>,
    converted_masters: Option<crate::converted_master_swaps::ConvertedMasters>,
    source_plugin: Option<Arc<Plugin>>,
    master_plugins: Vec<Arc<Plugin>>,
    /// The codec per decode game (source, target), made on first use.
    codecs: Vec<RawCodec>,
}

/// One decode schema's half of the codec: the translate world the decoder reads (its source swapped for the plugin a
/// record is numbered in), the decoder (no struct relayout) and the target-only order kernel.
struct RawCodec {
    game: String,
    world: TWorld,
    decoder: Decoder,
    kernel: Kernel,
    target_flags: SchemaFlags,
}

/// Which handle's string tables resolve a record's localized ids.
#[derive(Clone, Copy)]
enum Numbering {
    Source,
    Target,
    Master(usize),
}

impl<'m> LiveHost<'m> {
    pub fn new(
        mapper: FormKeyMapper<'m>,
        handles: &RuleHandles<'_>,
        master_plugins: Vec<Arc<Plugin>>,
        source_plugin: Option<Arc<Plugin>>,
    ) -> Self {
        Self {
            mapper,
            target: handles.target,
            source: handles.source,
            masters: handles.masters.to_vec(),
            source_game: handles.source_game.to_string(),
            target_game: handles.target_game.to_string(),
            known_strings: None,
            target_assets: handles.target_assets.clone(),
            converted_masters: crate::converted_master_swaps::ConvertedMasters::new(&handles.converted_masters, handles.mod_path),
            source_plugin,
            master_plugins,
            codecs: Vec::new(),
        }
    }

    fn key(&self, named: &NamedKey) -> FormKey {
        key(self.mapper.interner, named)
    }

    fn named(&self, fk: FormKey) -> NamedKey {
        named(self.mapper.interner, fk)
    }

    fn codec_index(&mut self, game: &str) -> Result<usize, ConversionError> {
        if let Some(index) = self.codecs.iter().position(|c| c.game == game) {
            return Ok(index);
        }
        self.codecs.push(RawCodec::new(game, &self.target_game)?);
        Ok(self.codecs.len() - 1)
    }

    fn codec(&mut self, game: &str) -> Result<&mut RawCodec, ConversionError> {
        let index = self.codec_index(game)?;
        Ok(&mut self.codecs[index])
    }

    /// `rec` (numbered in `name`/`plugin_masters`) decoded with `game`'s schema, its localized ids resolved in
    /// `numbering`'s tables.
    fn decode(&mut self, game: &str, name: &str, plugin_masters: &[String], localized: bool, rec: &Rec, numbering: Numbering) -> Result<Decoded, ConversionError> {
        let codec = self.codec(game)?;
        codec.number_as(name, plugin_masters, localized)?;
        let mut decoded = codec.decoder.decode(&codec.world, rec);
        let unresolved = decoded.trec.sites.iter().any(|s| matches!(s.kind, SiteKind::LStr(LStr::Id(_))));
        if localized && unresolved {
            let handle = match numbering {
                Numbering::Source => self.source.ok_or(ConversionError::InvalidData("no source handle".into()))?,
                Numbering::Target => self.target,
                Numbering::Master(index) => *self.masters.get(index).ok_or(ConversionError::Missing("master handle missing".into()))?,
            };
            with_slot::<_, ConversionError>(handle, |slot| {
                let strings = slot.strings_ref();
                for site in &mut decoded.trec.sites {
                    if let SiteKind::LStr(LStr::Id(id)) = site.kind
                        && let Some(text) = resolve_localized(strings, id)
                    {
                        site.kind = SiteKind::LStr(LStr::Text(text));
                        decoded.trec.subs[site.sub as usize].data[site.off as usize..][..4].copy_from_slice(&[0; 4]);
                    }
                }
                Ok(())
            })?;
        }
        Ok(decoded)
    }

    fn decode_source(&mut self, source: &NamedKey) -> Result<Decoded, ConversionError> {
        let plugin = self.source_plugin.clone().ok_or(ConversionError::InvalidData("no source plugin".into()))?;
        let local = source.1 & 0x00FF_FFFF;
        let raw = match plugin.masters.iter().position(|m| m.eq_ignore_ascii_case(&source.0)) {
            Some(index) => (index as u32) << 24 | local,
            None => plugin.own_index() << 24 | local,
        };
        let rec = plugin.read(raw).ok_or_else(|| ConversionError::InvalidData(format!("{}:{:06X}", source.0, local)))?;
        let game = self.source_game.clone();
        self.decode(&game, &plugin.name, &plugin.masters, plugin.is_localized(), &rec, Numbering::Source)
    }

    /// Runs the target-only order kernel, then encodes the record for the target handle (FormIDs against its masters,
    /// localized strings found or allocated in its tables).
    fn encode(&mut self, game: &str, mut decoded: Decoded) -> Result<Rec, ConversionError> {
        let target = self.target;
        let target_game = self.target_game.clone();
        let codec = self.codec(game)?;
        if let Normalized::Drop(_) = codec.kernel.normalize(None, &mut decoded.trec, &mut decoded.kinds) {
            return Err(ConversionError::InvalidData("the target schema dropped the record".into()));
        }
        let trec = &decoded.trec;
        // Zstrings are re-read as text (UTF-8, else Latin-1) and written as UTF-8. The translate lane keeps their bytes.
        let (mut subs, sites) = conv_translate::emit::encode_with(
            &codec.kernel.target,
            &codec.world.source_defs,
            &codec.target_flags,
            &trec.sig,
            trec,
            &decoded.kinds,
            true,
        );
        with_slot(target, |slot| {
            let localized = slot.parsed.header.flags & 0x0000_0080 != 0;
            let mut form_refs = Vec::with_capacity(sites.len());
            for site in sites {
                let SiteKind::LStr(text) = &site.kind else {
                    form_refs.push(site);
                    continue;
                };
                if !localized {
                    form_refs.push(site);
                    continue;
                }
                let sub = &mut subs[site.sub as usize];
                let table = StringKind::for_field(&trec.sig, &sub.sig).ext().to_ascii_lowercase();
                let id = match text {
                    LStr::Text(text) => slot_string_id(slot, text, &table),
                    LStr::Id(id) if id_in_table(slot.strings_ref(), *id, &table) => *id,
                    LStr::Id(id) => slot_string_id(slot, &format!("LOC_{id:08X}"), &table),
                };
                let off = site.off as usize;
                if sub.data.len() < off + 4 {
                    sub.data.resize(off + 4, 0);
                }
                sub.data[off..off + 4].copy_from_slice(&id.to_le_bytes());
            }
            let mut emitter = Emitter::new(&target_game, &slot.parsed.header.masters, None);
            Ok(emitter.bind(&codec.world.names, trec, subs, &form_refs))
        })
    }
}

impl RawCodec {
    fn new(game: &str, target_game: &str) -> Result<Self, ConversionError> {
        let identity = Arc::new(Plugin::from_records("", &[], &[]).map_err(ConversionError::external)?);
        let config = RunConfig { source_game: game.into(), target_game: target_game.into(), output_plugin: String::new(), target_localized: true };
        let world = TWorld::new(config, identity, false, FxHashMap::default(), Vec::new(), Vec::new())?;
        let decoder = Decoder { flags: SchemaFlags::of(&world.source_defs), relayout: None };
        let shape_defs = (game != target_game).then(|| world.source_defs.clone());
        let kernel = Kernel::new(world.target_defs.clone(), shape_defs, &world.names);
        let target_flags = SchemaFlags::of(&world.target_defs);
        Ok(Self { game: game.into(), world, decoder, kernel, target_flags })
    }

    fn number_as(&mut self, name: &str, masters: &[String], localized: bool) -> Result<(), ConversionError> {
        let world = &mut self.world;
        if world.source.name != name || world.source.masters != masters {
            let masters: Vec<&str> = masters.iter().map(String::as_str).collect();
            world.source = Arc::new(Plugin::from_records(name, &masters, &[]).map_err(ConversionError::external)?);
            world.names.intern(name);
            masters.iter().for_each(|m| _ = world.names.intern(m));
        }
        world.source_localized = localized;
        Ok(())
    }

    fn to_raw_key(&mut self, interner: &StringInterner, key: FormKey) -> TKey {
        TKey { plugin: self.world.names.intern(interner.resolve(key.plugin).unwrap_or_default()), local: key.local }
    }

    fn to_run_key(&self, interner: &StringInterner, key: TKey) -> FormKey {
        FormKey { local: key.local, plugin: interner.intern(self.world.names.name(key.plugin)) }
    }
}

/// Looks up the default language, then `en`, then any language.
fn resolve_localized(strings: &LocalizedStringsState, id: u32) -> Option<String> {
    let default = strings.default_language.trim();
    (!default.is_empty())
        .then(|| strings.resolve(default, id))
        .flatten()
        .or_else(|| (default != "en").then(|| strings.resolve("en", id)).flatten())
        .or_else(|| strings.language_codes().iter().find_map(|language| strings.resolve(language, id)))
}

/// The id of `text` in `table`, allocated in the handle's tables when it has none.
fn slot_string_id(slot: &mut NativePluginSlot, text: &str, table: &str) -> u32 {
    match slot.localized_string_id_for_text(text, Some(table)) {
        Some(id) => id,
        None => slot.allocate_localized_string_for_text(text, Some(table)),
    }
}

/// Does a language hold `id`, filed in `table` (an unfiled id counts as `strings`)?
fn id_in_table(strings: &LocalizedStringsState, id: u32, table: &str) -> bool {
    strings.by_language.values().any(|t| t.contains_key(&id))
        && match strings.table_types.get(&id) {
            None => table == "strings",
            Some(filed) => filed == table,
        }
}

fn string_ids(slot: &NativePluginSlot) -> (FxHashSet<u32>, usize) {
    let state = slot.strings_ref();
    let ids: FxHashSet<u32> = state.by_language.values().flat_map(|t| t.keys()).chain(state.table_types.keys()).copied().collect();
    let count = state.by_language.values().map(|t| t.len()).sum::<usize>() + state.table_types.len();
    (ids, count)
}

impl Host for LiveHost<'_> {
    fn sync(&mut self, mappings: &[(NamedKey, NamedKey)], strings: &[TouchedString]) {
        for (source, target) in mappings {
            let (source, target) = (self.key(source), self.key(target));
            self.mapper.add_mapping(source, target);
        }
        let known = &mut self.known_strings;
        let _ = with_slot::<_, SlotError>(self.target, |slot| {
            let (ids, count) = known.get_or_insert_with(|| {
                slot.strings_mut().materialize_all();
                string_ids(slot)
            });
            if strings.is_empty() {
                return Ok(());
            }
            if strings.iter().all(|(id, ..)| !ids.contains(id)) {
                // New ids only: the handle's own insert keeps its text index; the other languages land at write-back.
                let default = slot.strings_ref().default_language.clone();
                for (id, texts, kind) in strings {
                    let text = texts.iter().find(|(l, _)| *l == default).or(texts.first()).map(|(_, t)| t.clone()).unwrap_or_default();
                    slot.ensure_localized_string_id(*id, text, kind.map(|k| k.ext().to_ascii_lowercase()).as_deref());
                    ids.insert(*id);
                }
            } else {
                let state = slot.strings_mut();
                for (id, texts, kind) in strings {
                    for (language, text) in texts {
                        state.by_language.entry(language.clone()).or_default().insert(*id, text.clone());
                    }
                    if let Some(kind) = kind {
                        state.table_types.insert(*id, kind.ext().to_ascii_lowercase());
                    }
                    ids.insert(*id);
                }
            }
            let state = slot.strings_ref();
            *count = state.by_language.values().map(|t| t.len()).sum::<usize>() + state.table_types.len();
            Ok(())
        });
    }

    fn take_strings(&mut self) -> Vec<TouchedString> {
        let known = &mut self.known_strings;
        with_slot::<_, SlotError>(self.target, |slot| {
            let (ids, count) = known.get_or_insert_with(|| string_ids(slot));
            let state = slot.strings_ref();
            let now = state.by_language.values().map(|t| t.len()).sum::<usize>() + state.table_types.len();
            if now == *count {
                return Ok(Vec::new());
            }
            let mut new: Vec<u32> = state.by_language.values().flat_map(|t| t.keys()).chain(state.table_types.keys()).copied().filter(|id| !ids.contains(id)).collect();
            new.sort_unstable();
            new.dedup();
            let rows = new
                .iter()
                .map(|id| {
                    let texts = state.by_language.iter().filter_map(|(lang, t)| Some((lang.clone(), t.get(id)?.clone()))).collect();
                    (*id, texts, state.table_types.get(id).and_then(|t| StringKind::from_ext(t)))
                })
                .collect();
            ids.extend(new);
            *count = now;
            Ok(rows)
        })
        .unwrap_or_default()
    }

    fn vanilla_for(&self, source: &NamedKey, editor_id: &str, sig: Sig) -> Option<NamedKey> {
        let eid = self.mapper.interner.intern(editor_id);
        self.mapper.vanilla_remap(self.key(source), eid, SigCode(sig)).map(|fk| self.named(fk))
    }

    fn find_vanilla(&self, editor_id: &str, sig: Sig) -> Option<NamedKey> {
        self.mapper.find_vanilla_fk(editor_id, SigCode(sig)).map(|fk| self.named(fk))
    }

    fn project_source_record(&mut self, source: &NamedKey, target: &NamedKey) -> Result<Rec, ConversionError> {
        let mut decoded = self.decode_source(source)?;
        let game = self.source_game.clone();
        let interner = self.mapper.interner;
        let target_key = self.key(target);
        let mode = self.mapper.state().options.resolution_mode;
        for (sub, kind) in decoded.trec.subs.iter_mut().zip(&decoded.kinds) {
            if sub.sig == *b"VMAD" && kind.is_bytes() {
                self.mapper.rewrite_vmad_formids(&mut sub.data, &decoded.trec.sig);
            }
        }
        let index = self.codec_index(&game)?;
        let (mapper, codec) = (&self.mapper, &mut self.codecs[index]);
        decoded.trec.key = codec.to_raw_key(interner, target_key);
        let null = codec.world.names.intern("__null__");
        // A partial rewrite is kept (`DeferAndFixup` leaves unmapped keys in place; `Strict` stops at the first).
        let mut stopped = false;
        let keys: Vec<Option<TKey>> = decoded
            .trec
            .sites
            .iter()
            .map(|site| {
                let SiteKind::FormRef(key) = site.kind else { return None };
                if stopped {
                    return None;
                }
                match mapper.lookup(codec.to_run_key(interner, key)) {
                    Some(mapped) => Some(codec.to_raw_key(interner, mapped)),
                    None => match mode {
                        ResolutionMode::DeferAndFixup => None,
                        ResolutionMode::NullAndWarn => Some(TKey { plugin: null, local: 0 }),
                        ResolutionMode::Strict => {
                            stopped = true;
                            None
                        }
                    },
                }
            })
            .collect();
        let mut keys = keys.into_iter();
        decoded.trec.map_form_refs(|key| keys.next().flatten().unwrap_or(key));
        self.encode(&game, decoded)
    }

    fn source_form_keys(&mut self, source: &NamedKey) -> Result<Vec<NamedKey>, ConversionError> {
        let decoded = self.decode_source(source)?;
        let game = self.source_game.clone();
        let codec = self.codec(&game)?;
        Ok(decoded
            .trec
            .sites
            .iter()
            .filter_map(|site| match site.kind {
                SiteKind::FormRef(key) => Some((codec.world.names.name(key.plugin).to_string(), key.local)),
                SiteKind::LStr(_) => None,
            })
            .collect())
    }

    fn source_text(&mut self, source: &NamedKey, sig: Sig) -> Result<Option<String>, ConversionError> {
        let decoded = self.decode_source(source)?;
        let trec = &decoded.trec;
        let Some(index) = trec.position(&sig) else { return Ok(None) };
        Ok(match decoded.kinds[index] {
            DecodedKind::Str => Some(conv_translate::default::zstring(&trec.subs[index].data)),
            DecodedKind::LStr => trec.sites_in(index).find_map(|site| match &site.kind {
                SiteKind::LStr(LStr::Text(text)) => Some(text.clone()),
                _ => None,
            }),
            _ => None,
        })
    }

    fn master_record_for_target(&mut self, target: &NamedKey) -> Result<Rec, ConversionError> {
        let target_masters = with_slot::<_, ConversionError>(self.target, |slot| Ok(slot.parsed.header.masters.clone()))?;
        let index = target_masters
            .iter()
            .position(|m| m.eq_ignore_ascii_case(&target.0))
            .ok_or_else(|| ConversionError::InvalidData(format!("{} is not a target master", target.0)))?;
        let plugin = self.master_plugins.get(index).cloned().ok_or(ConversionError::Missing("master handle missing".into()))?;
        let raw = plugin.own_index() << 24 | (target.1 & 0x00FF_FFFF);
        let rec = plugin.read(raw).ok_or_else(|| ConversionError::InvalidData(format!("{}:{:06X}", target.0, target.1 & 0x00FF_FFFF)))?;
        let game = self.target_game.clone();
        let mut decoded = self.decode(&game, &plugin.name, &plugin.masters, plugin.is_localized(), &rec, Numbering::Master(index))?;
        renumber_master_bytes(&mut decoded, &plugin, &target_masters, &game)?;
        self.encode(&game, decoded)
    }

    fn target_asset(&mut self, relative: &str) -> Result<Option<PathBuf>, ConversionError> {
        match &self.target_assets {
            Some(store) => Ok(store.resolve(relative)),
            None => Ok(None),
        }
    }

    fn converted_master_material_swap(&mut self, model: &str, index: u32, replacement: &str, textures: [&str; 3]) -> Result<Option<String>, ConversionError> {
        match &mut self.converted_masters {
            Some(masters) => masters.material_swap(model, index, replacement, textures),
            None => Ok(None),
        }
    }

    fn encode_target_record(&mut self, record: Rec) -> Result<Rec, ConversionError> {
        let (name, masters, localized) =
            with_slot::<_, ConversionError>(self.target, |slot| Ok((slot.parsed.plugin_name.clone(), slot.parsed.header.masters.clone(), slot.parsed.header.flags & 0x0000_0080 != 0)))?;
        let game = self.target_game.clone();
        let decoded = self.decode(&game, &name, &masters, localized, &record, Numbering::Target)?;
        self.encode(&game, decoded)
    }
}

/// Renumbers raw FormIDs in a master record's byte subrecords from the master's numbering into the target's
/// (`fixups::master_record_numbering`): struct bytes keep the master's own indices, and a DLC calls itself what the output calls another DLC.
fn renumber_master_bytes(decoded: &mut Decoded, plugin: &Plugin, target_masters: &[String], game: &str) -> Result<(), ConversionError> {
    let target_index: Vec<Option<u32>> = plugin
        .masters
        .iter()
        .chain(std::iter::once(&plugin.name))
        .map(|name| target_masters.iter().position(|m| m.eq_ignore_ascii_case(name)).map(|i| i as u32))
        .collect();
    if target_index.iter().enumerate().all(|(i, t)| *t == Some(i as u32)) {
        return Ok(());
    }
    let mut renumber = |raw: u32| {
        if raw == 0 {
            return None;
        }
        let index = (*target_index.get((raw >> 24) as usize)?)?;
        let renumbered = (index << 24) | (raw & 0x00FF_FFFF);
        (renumbered != raw).then_some(renumbered)
    };
    let schema = compiled_schema_for_game_str(game)?;
    let sig = String::from_utf8_lossy(&decoded.trec.sig).into_owned();
    let Some(record_spec) = schema_record_spec(&schema, &sig) else { return Ok(()) };
    let mut occurrences: FxHashMap<Sig, usize> = FxHashMap::default();
    for (sub, kind) in decoded.trec.subs.iter_mut().zip(&decoded.kinds) {
        let occurrence = occurrences.entry(sub.sig).or_default();
        let sub_spec = schema_subrecord_spec(record_spec, &String::from_utf8_lossy(&sub.sig), *occurrence);
        *occurrence += 1;
        if !kind.is_bytes() {
            continue;
        }
        if sub.sig == *b"OBTS" {
            crate::fixups::master_record_numbering::renumber_obts_form_ids(&mut sub.data, &mut renumber);
        } else if let Some(sub_spec) = sub_spec {
            rewrite_schema_form_ids_in_subrecord(sub_spec, &schema, &mut sub.data, &mut renumber);
        }
    }
    Ok(())
}

#[cfg(test)]
mod mapper_tests;
#[cfg(test)]
mod tests {
    use super::*;
    use conv_core::world_state::{InteriorCell, InteriorCells};
    use esp_authoring_core::plugin_runtime::{insert_interior_cell_with_children, plugin_handle_new_native};

    const CELL: u32 = 0x0027_5EDE;
    const CHILD: u32 = 0x002F_74A0;

    fn record(sig: &[u8; 4], form_id: u32, data: Vec<u8>) -> Rec {
        Rec { sig: *sig, form_id, flags: 0, version_control: 0, form_version: 131, version2: 0, subs: vec![Sub { sig: *b"DATA", data }] }
    }

    fn count(items: &[ParsedItem], form_id: u32) -> usize {
        items
            .iter()
            .map(|item| match item {
                ParsedItem::Record(r) => usize::from(r.form_id == form_id),
                ParsedItem::Group(g) => count(&g.children, form_id),
            })
            .sum()
    }

    #[test]
    fn a_record_moved_with_no_group_path_lands_in_its_signatures_top_group() {
        const SUIT: u32 = 0x000A_6F77;
        let handle = plugin_handle_new_native("Out.esm", Some("fo4")).unwrap();
        with_slot::<_, SlotError>(handle, |slot| {
            for rec in [record(b"ARMO", SUIT, vec![1]), record(b"LVLI", 0x0000_0900, vec![2])] {
                insert_parsed_record_in_slot_indexed(slot, parsed(rec));
            }
            Ok(())
        })
        .unwrap();
        let (name, bytes) = regen_taps::write::encode_handle(handle).unwrap();
        let mut world = World::new(Plugin::from_bytes(name, bytes).unwrap(), Vec::new(), None);
        world.place_in_group(record(b"LVLI", SUIT, vec![3]), Vec::new());
        write_back(handle, &mut world.into_output()).unwrap();

        with_slot::<_, SlotError>(handle, |slot| {
            let top = |sig: &[u8; 4]| slot.parsed.root_items.iter().find_map(|item| match item {
                ParsedItem::Group(g) if g.group_type == 0 && &g.label == sig => Some(g.children.clone()),
                _ => None,
            });
            assert_eq!(count(&top(b"ARMO").unwrap_or_default(), SUIT), 0, "out of the ARMO group");
            let lists = top(b"LVLI").unwrap();
            assert!(matches!(lists.last(), Some(ParsedItem::Record(r)) if r.form_id == SUIT && r.signature == "LVLI"), "at the end of the LVLI group");
            assert_eq!(count(&slot.parsed.root_items, SUIT), 1);
            Ok(())
        })
        .unwrap();
        plugin_handle_store_ref().lock().unwrap().remove(&handle);
    }

    #[test]
    fn a_path_missing_from_the_first_repeated_block_resolves_in_a_later_copy() {
        let group = |kind: i32, label: [u8; 4], children: Vec<ParsedItem>| {
            ParsedItem::Group(ParsedGroup { label, group_type: kind, tail: Bytes::from(vec![0; 8]), children })
        };
        let cell = CELL.to_le_bytes();
        let block = || group(2, [0; 4], vec![group(3, [0; 4], Vec::new())]);
        let mut items = vec![group(0, *b"CELL", vec![block(), group(2, [0; 4], vec![group(3, [0; 4], vec![group(CELL_CHILDREN, cell, Vec::new())])])])];
        let path = [(0, *b"CELL"), (2, [0; 4]), (3, [0; 4]), (CELL_CHILDREN, cell), (CELL_TEMPORARY_CHILDREN, cell)].map(|(kind, label)| GroupKey { label, kind });

        assert_eq!(group_indices(&mut items, &path, None), None);
        assert_eq!(group_indices(&mut items, &path, Some(24)), Some(vec![0, 1, 0, 0, 0]));
        assert_eq!(group_indices(&mut items, &path, None), Some(vec![0, 1, 0, 0, 0]));
        let ParsedItem::Group(top) = &items[0] else { unreachable!() };
        let ParsedItem::Group(first_block) = &top.children[0] else { unreachable!() };
        assert!(matches!(&first_block.children[0], ParsedItem::Group(g) if g.children.is_empty()), "the first copy is left alone");
    }

    #[test]
    fn an_interior_cell_replaces_its_stub_and_the_stubs_children() {
        let handle = plugin_handle_new_native("Out.esm", Some("fo4")).unwrap();
        let stub_child = parsed(record(b"REFR", CHILD, vec![0; 24]));
        insert_interior_cell_with_children(handle, parsed(record(b"CELL", CELL, vec![1, 0])), Vec::new(), vec![stub_child]).unwrap();
        let (name, bytes) = regen_taps::write::encode_handle(handle).unwrap();
        let mut world = World::new(Plugin::from_bytes(name, bytes).unwrap(), Vec::new(), None);
        world.state.interior_cells = Some(InteriorCells {
            stub_object_ids: vec![CELL],
            carry_previs: false,
            cells: vec![InteriorCell {
                label: "Cell".into(),
                cell: record(b"CELL", CELL, vec![0x41, 0]),
                persistent: vec![record(b"REFR", 0x002F_749F, vec![0; 24])],
                temporary: vec![record(b"REFR", CHILD, vec![0; 24])],
            }],
        });
        let run = RunContext { source_game: "fo76", target_game: "fo4", ..RunContext::default() };
        let rules = (conv_world::interior_cells::FACTORY.build)(&run).unwrap().unwrap();
        assert!(rules.run(&mut world).error().is_none());
        write_back(handle, &mut world.into_output()).unwrap();

        with_slot::<_, SlotError>(handle, |slot| {
            let items = &slot.parsed.root_items;
            assert_eq!((count(items, CELL), count(items, CHILD)), (1, 1));
            let path = [(0, *b"CELL"), (2, 0i32.to_le_bytes()), (3, 9i32.to_le_bytes())].map(|(kind, label)| GroupKey { label, kind });
            let mut items = slot.parsed.root_items.clone();
            let subblock = group_at_path(&mut items, &path, None).expect("block 0, sub-block 9");
            let ParsedItem::Record(cell) = &subblock.children[0] else { panic!("the cell first") };
            assert_eq!(cell.subrecords[0].data.as_ref(), [1, 0], "Hand Changed cleared");
            assert!(matches!(&subblock.children[1], ParsedItem::Group(g) if g.group_type == CELL_CHILDREN && g.label == CELL.to_le_bytes()));
            assert_eq!(subblock.children.len(), 2);
            Ok(())
        })
        .unwrap();
        plugin_handle_store_ref().lock().unwrap().remove(&handle);
    }

    fn lctn_fixture_tree() -> Vec<ParsedItem> {
        let sub = |sig: &str, data: Vec<u8>| ParsedSubrecord { signature: sig.into(), data: Bytes::from(data), semantic_type: None };
        let record = |sig: &str, form_id: u32, flags: u32, subrecords: Vec<ParsedSubrecord>| {
            ParsedItem::Record(ParsedRecord {
                signature: sig.into(),
                form_id,
                flags,
                version_control: 0,
                form_version: Some(131),
                version2: Some(0),
                subrecords,
                raw_payload: None,
                parse_error: None,
            })
        };
        let group = |group_type: i32, label: u32, children: Vec<ParsedItem>| {
            ParsedItem::Group(ParsedGroup { label: label.to_le_bytes(), group_type, tail: Bytes::from(vec![0; 8]), children })
        };
        let le = |words: &[u32]| words.iter().flat_map(|w| w.to_le_bytes()).collect::<Vec<u8>>();
        let (world, cell, lctn) = (0x0100_0A00u32, 0x0100_0B00u32, 0x0100_0D00u32);
        let mut lcpr = le(&[0x0100_0C00, world]);
        lcpr.extend([0, 0, 0, 0]);
        lcpr.extend(le(&[0x0000_0C00, world]));
        lcpr.extend([0, 0, 0, 0]);
        lcpr.extend(le(&[0x0000_0E00, world]));
        lcpr.extend([0, 0, 0, 0]);
        let mut lcec = le(&[world]);
        lcec.extend([0, 0, 0, 0]);
        let mut data = vec![0; 24];
        data[0..4].copy_from_slice(&100.0f32.to_le_bytes());
        vec![
            group(0, u32::from_le_bytes(*b"LCTN"), vec![record("LCTN", lctn, 0, vec![sub("EDID", b"Loc\0".to_vec()), sub("LCPR", lcpr), sub("LCEC", lcec)])]),
            group(0, u32::from_le_bytes(*b"WRLD"), vec![
                record("WRLD", world, 0, vec![sub("EDID", b"World\0".to_vec())]),
                group(1, world, vec![
                    record("CELL", cell, 0, vec![sub("DATA", vec![0, 0]), sub("XCLC", vec![0; 12])]),
                    group(6, cell, vec![
                        group(8, cell, vec![record("REFR", 0x0100_0C00, 0x400, vec![sub("NAME", le(&[0x0000_0123])), sub("XLCN", le(&[lctn])), sub("DATA", data.clone())])]),
                        group(9, cell, vec![record("REFR", 0x0100_0C01, 0, vec![sub("NAME", le(&[0x0000_0123])), sub("XLCN", le(&[lctn])), sub("DATA", data)])]),
                    ]),
                ]),
            ]),
        ]
    }

    #[test]
    fn the_in_place_lctn_repair_matches_the_rule_set() {
        let new_handle = |name: &str, items: Vec<ParsedItem>| {
            let handle = plugin_handle_new_native(name, Some("fo4")).unwrap();
            with_slot::<_, SlotError>(handle, |slot| {
                slot.parsed.header.masters = vec!["Fallout4.esm".into()];
                slot.parsed.root_items = items;
                slot.invalidate_sections();
                Ok(())
            })
            .unwrap();
            handle
        };
        let source = new_handle("SeventySix.esm", Vec::new());
        let (by_world, in_place) = (new_handle("Out.esm", lctn_fixture_tree()), new_handle("Out.esm", lctn_fixture_tree()));
        let original = regen_taps::write::encode_handle(by_world).unwrap().1;
        let interner = StringInterner::default();
        let mut mapper = MapperState::new(
            std::iter::empty(),
            conv_legacy_model::formkey_mapper::MapperOptions { output_plugin_name: "Out.esm".into(), ..Default::default() },
        );
        mapper.source_to_target.insert(key(&interner, &("SeventySix.esm".into(), 0xC00)), key(&interner, &("Out.esm".into(), 0xC00)));
        let handles = |target| RuleHandles {
            target,
            source: Some(source),
            masters: &[],
            source_game: "fo76",
            target_game: "fo4",
            source_extracted_dir: None,
            target_extracted_dir: None,
            mod_path: None,
            whole_plugin: true,
            root_sig: None,
            defer_placed_child_ref_class: false,
            nif_assets: false, frame_power_armor: false,
            unresolved_source_refs: &[],
            dropped_output_object_ids: &[],
            target_assets: None,
            converted_masters: Default::default(),
        };
        let factory = conv_rules_fo76::placed_world::REPAIR_RAW_LCTN_FORMIDS;
        let world_report = run_rule_set(factory, &mut RuleInputs::default(), &handles(by_world), &mut mapper, &interner).unwrap().unwrap();
        let report = repair_lctn_in_place(in_place, Some(source), &mapper, &interner).unwrap();
        let (a, b) = (regen_taps::write::encode_handle(by_world).unwrap().1, regen_taps::write::encode_handle(in_place).unwrap().1);
        assert_ne!(a, original, "the fixture exercises the repair");
        assert_eq!(a, b);
        assert_eq!(report.rules[0].changed, world_report.rules[0].changed);
        assert_eq!(report.rules[0].diagnostics, world_report.rules[0].diagnostics);
        for handle in [source, by_world, in_place] {
            plugin_handle_store_ref().lock().unwrap().remove(&handle);
        }
    }

    #[test]
    fn a_reused_target_encode_matches_fresh_encodes() {
        let interner = StringInterner::default();
        let run = |shared: bool| {
            let new_handle = |name: &str, items: Vec<ParsedItem>| {
                let handle = plugin_handle_new_native(name, Some("fo4")).unwrap();
                with_slot::<_, SlotError>(handle, |slot| {
                    slot.parsed.header.masters = vec!["Fallout4.esm".into()];
                    slot.parsed.root_items = items;
                    slot.invalidate_sections();
                    Ok(())
                })
                .unwrap();
                handle
            };
            let (source, target) = (new_handle("SeventySix.esm", Vec::new()), new_handle("Out.esm", lctn_fixture_tree()));
            let mut mapper = MapperState::new(
                std::iter::empty(),
                conv_legacy_model::formkey_mapper::MapperOptions { output_plugin_name: "Out.esm".into(), ..Default::default() },
            );
            mapper.source_to_target.insert(key(&interner, &("SeventySix.esm".into(), 0xC00)), key(&interner, &("Out.esm".into(), 0xC00)));
            let handles = RuleHandles {
                target,
                source: Some(source),
                masters: &[],
                source_game: "fo76",
                target_game: "fo4",
                source_extracted_dir: None,
                target_extracted_dir: None,
                mod_path: None,
                whole_plugin: true,
                root_sig: None,
                defer_placed_child_ref_class: false,
                nif_assets: false, frame_power_armor: false,
                unresolved_source_refs: &[],
                dropped_output_object_ids: &[],
                target_assets: None,
                converted_masters: Default::default(),
            };
            let mut inputs = RuleInputs::default();
            let mut repair = |inputs: &mut RuleInputs, mapper: &mut MapperState| {
                let mut fresh = RuleInputs::default();
                let inputs = if shared { inputs } else { &mut fresh };
                run_rule_set(conv_rules_fo76::placed_world::REPAIR_RAW_LCTN_FORMIDS, inputs, &handles, mapper, &interner).unwrap().unwrap().rules[0].changed
            };
            let changed = [repair(&mut inputs, &mut mapper), repair(&mut inputs, &mut mapper), repair(&mut inputs, &mut mapper)];
            with_slot::<_, SlotError>(target, |slot| {
                let ParsedItem::Group(lctn) = &mut slot.parsed.root_items[0] else { unreachable!() };
                let ParsedItem::Record(record) = &mut lctn.children[0] else { unreachable!() };
                record.subrecords[0].data = Bytes::from_static(b"Edited\0");
                Ok(())
            })
            .unwrap();
            inputs.target_changed();
            repair(&mut inputs, &mut mapper);
            let bytes = regen_taps::write::encode_handle(target).unwrap().1;
            for handle in [source, target] {
                plugin_handle_store_ref().lock().unwrap().remove(&handle);
            }
            (bytes, changed, inputs.target_reuses)
        };
        let (fresh, changed, _) = run(false);
        assert!(changed[0] > 0 && changed[1..] == [0, 0], "the fixture changes once, then nothing: {changed:?}");
        let (shared, _, reuses) = run(true);
        assert_eq!(reuses, 1, "only the third run reuses; the outside edit drops the encode");
        assert!(shared == fresh, "the shared inputs end on the same target bytes");
    }

    #[test]
    fn placed_filtered_targets_preserve_full_output_after_intervening_writes() {
        let run = |filtered: bool| {
            let target = plugin_handle_new_native("Placed.esp", Some("fo4")).unwrap();
            let mut location = record(b"LCTN", 0x0100_0900, vec![]);
            location.subs = vec![Sub { sig: *b"LCSR", data: [0x3956u32, 0x0100_2000, 0, 0].into_iter().flat_map(u32::to_le_bytes).collect() }];
            let mut placed = record(b"REFR", 0x0100_2000, vec![0; 24]);
            placed.subs.insert(0, Sub { sig: *b"NAME", data: 0x123u32.to_le_bytes().to_vec() });
            placed.subs.insert(1, Sub { sig: *b"XMSP", data: 0x0100_3000u32.to_le_bytes().to_vec() });
            let mut swap = record(b"MSWP", 0x0100_3000, vec![]);
            swap.flags = 0x10000;
            swap.subs = vec![Sub { sig: *b"EDID", data: b"CustomMaterialSwap\0".to_vec() }];
            with_slot::<_, SlotError>(target, |slot| {
                slot.parsed.header.masters = vec!["Fallout4.esm".into()];
                slot.parsed.root_items = [location, placed, swap, record(b"STAT", 0x0100_0800, vec![0; 8192])]
                    .into_iter().map(|rec| ParsedItem::Group(ParsedGroup {
                        label: rec.sig, group_type: 0, tail: Bytes::from(vec![0; 8]),
                        children: vec![ParsedItem::Record(parsed(rec))],
                    })).collect();
                Ok(())
            }).unwrap();
            let interner = StringInterner::default();
            let mut mapper = MapperState::new([], conv_legacy_model::formkey_mapper::MapperOptions {
                output_plugin_name: "Placed.esp".into(), ..Default::default()
            });
            let handles = RuleHandles {
                target, source: None, masters: &[], source_game: "fo76", target_game: "fo4",
                source_extracted_dir: None, target_extracted_dir: None, mod_path: None, whole_plugin: true,
                root_sig: None, defer_placed_child_ref_class: false, nif_assets: false, frame_power_armor: false, unresolved_source_refs: &[],
                dropped_output_object_ids: &[], target_assets: None, converted_masters: Default::default(),
            };
            let mut inputs = RuleInputs::default();
            for iteration in 0..2 {
                for mut factory in [conv_world::loc_ref_types::FACTORY, conv_world::material_swaps::FACTORY] {
                    let changes = iteration == 0 || factory.name == conv_world::loc_ref_types::FACTORY.name;
                    if !filtered { factory.name = "full_reference"; }
                    let report = run_rule_set(factory, &mut inputs, &handles, &mut mapper, &interner).unwrap().unwrap();
                    assert_eq!(report.rules[0].changed, if changes { 1 } else { 0 });
                }
                with_slot::<_, SlotError>(target, |slot| {
                    let ParsedItem::Group(group) = &mut slot.parsed.root_items[0] else { unreachable!() };
                    let ParsedItem::Record(location) = &mut group.children[0] else { unreachable!() };
                    let mut row = location.subrecords[0].data.to_vec();
                    row[..4].copy_from_slice(&0x3957u32.to_le_bytes());
                    location.subrecords[0].data = Bytes::from(row);
                    let ParsedItem::Group(group) = &mut slot.parsed.root_items[3] else { unreachable!() };
                    let ParsedItem::Record(record) = &mut group.children[0] else { unreachable!() };
                    record.subrecords[0].data = Bytes::from(vec![iteration; 8192]);
                    Ok(())
                }).unwrap();
                inputs.target_changed();
            }
            let bytes = regen_taps::write::encode_handle(target).unwrap().1;
            plugin_handle_store_ref().lock().unwrap().remove(&target);
            (bytes, mapper.next_object_id, mapper.used_object_ids)
        };
        assert_eq!(run(true), run(false));
    }

    #[test]
    fn projected_xtel_retains_shadowing_and_checks_the_doors_master() {
        let run = |filtered: bool, own: u32| {
            let interner = StringInterner::default();
            let mut mapper = MapperState::new([], conv_legacy_model::formkey_mapper::MapperOptions {
                output_plugin_name: "Out.esm".into(), ..Default::default()
            });
            let target = plugin_handle_new_native("Out.esm", Some("fo4")).unwrap();
            let xtel = |door: u32| [door.to_le_bytes(), 1f32.to_le_bytes(), 2f32.to_le_bytes(), 3f32.to_le_bytes()].concat();
            let item = |sig, id, subs: &[(&Sig, &[u8])]| ParsedItem::Record(parsed(rec_of(sig, id, subs)));
            with_slot::<_, SlotError>(target, |slot| {
                slot.parsed.header.masters = vec!["Fallout4.esm".into()];
                slot.parsed.root_items = vec![
                    item(b"STAT", own | 1, &[]),
                    item(b"REFR", own | 2, &[(b"XTEL", &xtel(own | 7))]),
                    item(b"REFR", own | 3, &[(b"XTEL", &xtel(7))]),
                    item(b"REFR", own | 4, &[(b"XTEL", &xtel(own | 7))]),
                    item(b"STAT", own | 4, &[]),
                    item(b"REFR", own | 5, &[(b"XTEL", &[0; 2])]),
                ];
                Ok(())
            }).unwrap();
            let handles = RuleHandles {
                target, source: None, masters: &[], source_game: "fo76", target_game: "fo4",
                source_extracted_dir: None, target_extracted_dir: None, mod_path: None, whole_plugin: true,
                root_sig: None, defer_placed_child_ref_class: false, nif_assets: false, frame_power_armor: false,
                unresolved_source_refs: &[], dropped_output_object_ids: &[], target_assets: None, converted_masters: Default::default(),
            };
            let mut state = conv_core::world_state::WorldState::default();
            let mut inputs = RuleInputs::default();
            let mut factory = conv_world::xtel_recentre::FACTORY;
            if !filtered { factory.name = "full_reference"; }
            for count in [0, 1] {
                let report = run_rule_set_with(factory, &mut inputs, &handles, &mut mapper, &interner, &mut state).unwrap().unwrap();
                assert_eq!(report.total_changed(), count);
                state.recentre_offsets.insert(7, [1.0, 2.0, 3.0]);
            }
            let bytes = regen_taps::write::encode_handle(target).unwrap().1;
            plugin_handle_store_ref().lock().unwrap().remove(&target);
            bytes
        };
        for own in [0x0100_0000, 0xFE00_0000] {
            assert_eq!(run(true, own), run(false, own));
        }
    }

    #[test]
    fn runtime_gate_candidate_view_matches_full_target_after_live_edits() {
        let run = |filtered: bool, own: u32| {
            let interner = StringInterner::default();
            let mut mapper = MapperState::new([], conv_legacy_model::formkey_mapper::MapperOptions {
                output_plugin_name: "Out.esm".into(), ..Default::default()
            });
            for (local, target_name, target_local) in [(1, "out.ESM", 0xA1), (4, "Fallout4.esm", 0xA4), (5, "Out.esm", 0xA5)] {
                mapper.source_to_target.insert(key(&interner, &("seventysix.ESM".into(), local)), key(&interner, &(target_name.into(), target_local)));
            }
            let source = plugin_handle_new_native("SeventySix.esm", Some("fo76")).unwrap();
            let target = plugin_handle_new_native("Out.esm", Some("fo4")).unwrap();
            let item = |sig, id, flags, subs: &[(&Sig, &[u8])]| {
                let mut r = rec_of(sig, id, subs);
                r.flags = flags;
                ParsedItem::Record(parsed(r))
            };
            with_slot::<_, SlotError>(source, |slot| {
                let explicit: Vec<u8> = (1u32..=6).flat_map(u32::to_le_bytes).collect();
                slot.parsed.root_items = vec![item(b"LCTN", 100, 0, &[(b"ACID", &explicit)])];
                Ok(())
            }).unwrap();
            with_slot::<_, SlotError>(target, |slot| {
                slot.parsed.header.masters = vec!["Fallout4.esm".into()];
                slot.parsed.root_items = vec![item(b"STAT", own | 0xFA, 0, &[]), ParsedItem::Group(ParsedGroup {
                    group_type: 8, label: 0xCAFEu32.to_le_bytes(), tail: Bytes::from_static(&[0; 8]),
                    children: vec![
                        item(b"REFR", own | 0xA1, FLAG_COMPRESSED, &[(b"VMAD", b"prior")]),
                        item(b"REFR", own | 0xA1, 0x420, &[(b"VMAD", b"winning"), (b"XESP", &[1; 8])]),
                        item(b"ACHR", own | 2, 0x400, &[]), item(b"STAT", own | 3, 0, &[]),
                        item(b"REFR", own | 4, 0x400, &[]), item(b"STAT", own | 0xA5, 0, &[]),
                        item(b"REFR", own | 0x85AD03, 0xC00, &[]),
                    ],
                })];
                Ok(())
            }).unwrap();
            let handles = RuleHandles {
                target, source: Some(source), masters: &[], source_game: "fo76", target_game: "fo4",
                source_extracted_dir: None, target_extracted_dir: None, mod_path: None, whole_plugin: true,
                root_sig: None, defer_placed_child_ref_class: false, nif_assets: false, frame_power_armor: false, unresolved_source_refs: &[],
                dropped_output_object_ids: &[], target_assets: None, converted_masters: Default::default(),
            };
            let mut factory = conv_world::runtime_gates::FACTORY;
            if !filtered { factory.name = "full_reference"; }
            let mut inputs = RuleInputs::default();
            let mut reports = Vec::new();
            for _ in 0..2 {
                reports.push(run_rule_set(factory, &mut inputs, &handles, &mut mapper, &interner).unwrap().unwrap());
            }
            assert_eq!(reports[0].rules[0].changed, 3);
            // The full view reads the last duplicate but writes the first, so that duplicate still needs the gate.
            assert_eq!(reports[1].rules[0].changed, 1);
            let bytes = regen_taps::write::encode_handle(target).unwrap().1;
            for handle in [source, target] { plugin_handle_store_ref().lock().unwrap().remove(&handle); }
            (reports, bytes, mapper.next_object_id, mapper.used_object_ids)
        };
        for own in [0x0100_0000, 0xFE00_0000, 0xFD00_0000] {
            assert_eq!(run(true, own), run(false, own));
        }
    }

    #[test]
    fn vendor_filtered_target_preserves_full_output_and_allocator() {
        let interner = StringInterner::default();
        let run = |filtered: bool, scenario: usize| {
            let target = plugin_handle_new_native("Vendor.esp", Some("fo4")).unwrap();
            let source = plugin_handle_new_native("SeventySix.esm", Some("fo76")).unwrap();
            let master = plugin_handle_new_native("Fallout4.esm", Some("fo4")).unwrap();
            for handle in [source, master] {
                with_slot::<_, SlotError>(handle, |slot| {
                    slot.parsed.root_items = vec![ParsedItem::Record(parsed(rec_of(b"FACT", 0x911,
                        &[(b"EDID", b"ExternalVendor\0"), (b"VENC", &[0; 4])])))];
                    Ok(())
                }).unwrap();
            }
            let own = if scenario == 2 { 0xFE00_0000 } else { 0x0100_0000 };
            let merchant = 0x0000_0910u32.to_le_bytes();
            let npc = [merchant.as_slice(), &[0; 4]].concat();
            let bystander = [&0x0000_0911u32.to_le_bytes()[..], &[0; 4]].concat();
            let records = [
                rec_of(b"STAT", if scenario == 3 { 0xFE00_0803 } else { own | 0x803 }, &[(b"DATA", &[1; 8192])]),
                rec_of(b"FACT", 0x0000_0910, &[(b"VENC", &merchant)]),
                rec_of(b"NPC_", own | 0x920, &[(b"SNAM", &npc)]),
                rec_of(b"NPC_", own | 0x921, &[(b"SNAM", &bystander)]),
            ];
            with_slot::<_, SlotError>(target, |slot| {
                slot.parsed.header.masters = vec!["Fallout4.esm".into()];
                slot.parsed.root_items = records.into_iter().map(|r| ParsedItem::Group(ParsedGroup {
                    group_type: 0, label: r.sig, tail: Bytes::from_static(&[0; 8]),
                    children: vec![ParsedItem::Record(parsed(r))],
                })).collect();
                Ok(())
            }).unwrap();
            let masters = [if filtered { u64::MAX } else { master }];
            let handles = RuleHandles {
                target, source: Some(if filtered { u64::MAX - 1 } else { source }), masters: &masters, source_game: "fo76", target_game: "fo4",
                source_extracted_dir: None, target_extracted_dir: None, mod_path: None, whole_plugin: true,
                root_sig: None, defer_placed_child_ref_class: false, nif_assets: false, frame_power_armor: false, unresolved_source_refs: &[],
                dropped_output_object_ids: &[], target_assets: None, converted_masters: Default::default(),
            };
            let mut mapper = MapperState::new([], conv_legacy_model::formkey_mapper::MapperOptions {
                output_plugin_name: "Vendor.esp".into(), ..Default::default()
            });
            mapper.next_object_id = 0x803;
            mapper.reserved_generated_object_ids.insert(0x802);
            mapper.leased_object_ids.insert(0x801);
            let gate_source = key(&interner, &(conv_world::vendor_dialogue::SYNTH_PLUGIN.into(), 0));
            if scenario == 1 || scenario == 4 {
                mapper.source_to_target.insert(gate_source, key(&interner, &((if scenario == 4 { "Fallout4.esm" } else { "Vendor.esp" }).into(), 0x805)));
                if scenario == 1 { mapper.used_object_ids.insert(0x805); }
            }
            let mut inputs = RuleInputs::default();
            let mut factory = conv_world::vendor_dialogue::FACTORY;
            if !filtered { factory.name = "vendor_full_reference"; }
            let report = run_rule_set(factory, &mut inputs, &handles, &mut mapper, &interner).unwrap().unwrap();
            assert_eq!(report.rules[0].changed, 1);
            assert_eq!(inputs.plugins.is_none(), filtered, "vendor inputs stay unopened");
            let gate = mapper.source_to_target[&gate_source];
            assert_eq!(gate.local, if scenario == 1 || scenario == 4 { 0x805 } else if scenario == 3 { 0x803 } else { 0x800 });
            let (_, full) = regen_taps::write::encode_handle(target).unwrap();
            if scenario < 2 || scenario == 4 {
                let (view, occupied) = vendor_target(target).unwrap().unwrap();
                assert_eq!(occupied, [0x803]);
                assert!(view.contains(if scenario == 4 { gate.local } else { own | gate.local }));
                assert!(full.len() - view.bytes().len() >= 8192);
            } else {
                assert!(vendor_target(target).unwrap().is_none());
            }
            for handle in [source, master, target] {
                plugin_handle_store_ref().lock().unwrap().remove(&handle);
            }
            (full, mapper.next_object_id, mapper.source_to_target, mapper.used_object_ids,
                mapper.reserved_generated_object_ids, mapper.leased_object_ids)
        };
        for scenario in 0..5 {
            assert_eq!(run(true, scenario), run(false, scenario), "scenario {scenario}");
        }
    }

    #[test]
    fn vendor_inputs_do_not_poison_other_factories_or_hide_their_handle_errors() {
        let target = plugin_handle_new_native("Vendor.esp", Some("fo4")).unwrap();
        let source = plugin_handle_new_native("SeventySix.esm", Some("fo76")).unwrap();
        let master = plugin_handle_new_native("Fallout4.esm", Some("fo4")).unwrap();
        let interner = StringInterner::default();
        let mut mapper = MapperState::new([], conv_legacy_model::formkey_mapper::MapperOptions {
            output_plugin_name: "Vendor.esp".into(), ..Default::default()
        });
        let masters = [master];
        let invalid_masters = [u64::MAX];
        let mut handles = RuleHandles {
            target, source: Some(source), masters: &masters, source_game: "fo76", target_game: "fo4",
            source_extracted_dir: None, target_extracted_dir: None, mod_path: None, whole_plugin: true,
            root_sig: None, defer_placed_child_ref_class: false, nif_assets: false, frame_power_armor: false, unresolved_source_refs: &[],
            dropped_output_object_ids: &[], target_assets: None, converted_masters: Default::default(),
        };
        let mut inputs = RuleInputs::default();
        run_rule_set(conv_world::vendor_dialogue::FACTORY, &mut inputs, &handles, &mut mapper, &interner).unwrap();
        assert!(inputs.plugins.is_none());
        run_rule_set(conv_core::rules::leveled_lists::CLEAN, &mut inputs, &handles, &mut mapper, &interner).unwrap();
        let cached = inputs.plugins.clone().unwrap();
        assert_eq!(cached.0[0].name, "Fallout4.esm");
        assert_eq!(cached.1.as_ref().unwrap().name, "SeventySix.esm");
        run_rule_set(conv_world::vendor_dialogue::FACTORY, &mut inputs, &handles, &mut mapper, &interner).unwrap();
        let after = inputs.get(&handles).unwrap();
        assert!(Arc::ptr_eq(&cached.0[0], &after.0[0]));
        assert!(Arc::ptr_eq(cached.1.as_ref().unwrap(), after.1.as_ref().unwrap()));
        assert!(Arc::ptr_eq(&cached.2, &after.2));

        handles.source = Some(master);
        let source_first = [source, master];
        let master_first = [master, source];
        handles.masters = &source_first;
        let (reopened, swapped, _) = inputs.get(&handles).unwrap();
        assert_eq!(swapped.as_ref().unwrap().name, "Fallout4.esm");
        assert_eq!(reopened.iter().map(|plugin| plugin.name.as_str()).collect::<Vec<_>>(), ["SeventySix.esm", "Fallout4.esm"]);
        handles.masters = &master_first;
        assert_eq!(inputs.get(&handles).unwrap().0[0].name, "Fallout4.esm");
        for invalid_master in [true, false] {
            handles.masters = if invalid_master { &invalid_masters } else { &masters };
            handles.source = Some(if invalid_master { source } else { u64::MAX - 1 });
            assert!(inputs.get(&handles).is_err());
            let mut inputs = RuleInputs::default();
            run_rule_set(conv_world::vendor_dialogue::FACTORY, &mut inputs, &handles, &mut mapper, &interner).unwrap();
            assert!(inputs.plugins.is_none());
            let expected = RuleInputs::default().get(&handles).err().unwrap().to_string();
            let actual = run_rule_set(conv_core::rules::leveled_lists::CLEAN, &mut inputs, &handles, &mut mapper, &interner).unwrap_err().to_string();
            assert_eq!(actual, expected);
        }
        for handle in [target, source, master] {
            plugin_handle_store_ref().lock().unwrap().remove(&handle);
        }
    }

    fn rec_of(sig: &[u8; 4], form_id: u32, subs: &[(&[u8; 4], &[u8])]) -> Rec {
        let subs = subs.iter().map(|(sig, data)| Sub { sig: **sig, data: data.to_vec() }).collect();
        Rec { sig: *sig, form_id, flags: 0, version_control: 0, form_version: 131, version2: 0, subs }
    }

    #[test]
    fn vault79_selected_records_match_the_full_target() {
        let factory = conv_world::vault79_reactor::FACTORY;
        let full = RuleFactory { name: "vault79_full_view_control", ..factory };
        let group = |kind, label: u32, children| ParsedItem::Group(ParsedGroup {
            label: label.to_le_bytes(), group_type: kind, tail: Bytes::from_static(&[1; 8]), children,
        });
        for (case, own, warnings, changed) in [
            ("intact", 0x0200_0000u32, "", 2), ("light", 0xFE00_0000, "", 2),
            ("shadow", 0xFD00_0000, "", 2), ("already", 0x0200_0000, "", 0),
            ("absent", 0x0200_0000, "", 0), ("other_pair", 0x0200_0000, "", 0),
            ("indexed", 0xFE00_0000, "", 0),
            ("base", 0x0200_0000, "193B93:sound_base_missing_or_wrong_signature", 0),
            ("flags", 0x0200_0000, "539B8F:signature_base_or_flags_mismatch", 0),
            ("missing_ref", 0x0200_0000, "539B8C:persistent_topology_mismatch", 0),
            ("other_cell", 0x0200_0000, "539BAE:persistent_topology_mismatch", 0),
            ("conflict", 0x0200_0000, "539B8C:link_custom_01_conflict", 0),
        ] {
            let (cell, sound, dummy, first, second) = (own | 0x401116, own | 0x193B93, own | 0x539BAE, own | 0x539B8C, own | 0x539B8F);
            let marker = |sig: &[u8; 4], id| ParsedItem::Record(parsed(rec_of(sig, id, &[])));
            let reference = |id, base: u32, flags, edge: Option<u32>| {
                let mut r = rec_of(b"REFR", id, &[(b"NAME", &base.to_le_bytes()), (b"DATA", &[0; 24])]);
                r.flags = flags;
                if let Some(target) = edge {
                    let mut data = 0x0105_D5E6u32.to_le_bytes().to_vec();
                    data.extend(target.to_le_bytes());
                    r.subs.insert(1, Sub { sig: *b"XLKR", data });
                }
                ParsedItem::Record(parsed(r))
            };
            let mut refs = vec![reference(first, sound, 0xC00, match case { "already" => Some(second), "conflict" => Some(dummy), _ => None }),
                                reference(second, sound, if case == "flags" { 0 } else { 0xC00 }, None)];
            if case == "missing_ref" { refs.remove(0); }
            if case != "absent" {
                refs.push(reference(dummy, 0x0103_B695, 0x400 | FLAG_COMPRESSED, (case == "already").then_some(first)));
            }
            let mut tree = vec![marker(b"KYWD", 0x0000_0800)];
            if case == "indexed" { tree.push(marker(b"MISC", 0x0200_1234)); }
            if case == "shadow" { tree.push(marker(b"MISC", dummy)); }
            tree.push(marker(if case == "base" { b"MISC" } else { b"SOUN" }, sound));
            tree.push(group(0, u32::from_le_bytes(*b"CELL"), vec![marker(b"CELL", cell), group(6, cell, vec![
                group(8, if case == "other_cell" { cell + 1 } else { cell }, refs),
            ])]));
            let interner = StringInterner::default();
            let run = |which, items, warm| {
                let handle = plugin_handle_new_native("Out.esm", Some("fo4")).unwrap();
                with_slot::<_, SlotError>(handle, |slot| {
                    slot.parsed.header.masters = vec!["Other.esm".into(), "Fallout4.esm".into()];
                    slot.parsed.root_items = items;
                    Ok(())
                }).unwrap();
                let handles = RuleHandles {
                    target: handle, source: None, masters: &[], source_game: if case == "other_pair" { "fnv" } else { "fo76" }, target_game: "fo4",
                    source_extracted_dir: None, target_extracted_dir: None, mod_path: None, whole_plugin: false, root_sig: Some(*b"CELL"),
                    defer_placed_child_ref_class: false, nif_assets: false, frame_power_armor: false, unresolved_source_refs: &[], dropped_output_object_ids: &[],
                    target_assets: None, converted_masters: Default::default(),
                };
                let mut mapper = MapperState::new(std::iter::empty(), Default::default());
                let mut inputs = RuleInputs::default();
                if warm {
                    inputs.target = Some((handle, inputs.encoded_target(handle).unwrap()));
                }
                let report = run_rule_set(which, &mut inputs, &handles, &mut mapper, &interner).unwrap();
                if warm {
                    assert_eq!(inputs.target_reuses, 1);
                    assert_eq!(inputs.target.is_some(), changed == 0);
                }
                let bytes = regen_taps::write::encode_handle(handle).unwrap().1;
                plugin_handle_store_ref().lock().unwrap().remove(&handle);
                (report, bytes)
            };
            let expected = run(full, tree.clone(), false);
            if matches!(case, "intact" | "already") {
                assert_eq!(run(factory, tree.clone(), true), expected, "warm {case}");
            }
            let actual = run(factory, tree, false);
            assert_eq!(actual, expected, "{case}");
            assert_eq!(actual.0.is_none(), case == "other_pair", "{case}");
            if let Some(report) = actual.0 {
                assert_eq!(report.total_changed(), changed, "{case}");
                let reported: Vec<_> = report.rules.iter().flat_map(|r| r.warnings.iter().map(String::as_str)).collect();
                let expected = if warnings.is_empty() { Vec::new() } else { vec![format!("{}:{warnings}", factory.name)] };
                assert_eq!(reported, expected, "{case}");
            }
        }
    }

    #[test]
    fn scoped_placed_repair_snapshots_match_full_writeback() {
        let own = 0x0100_0000u32;
        let cell = own | 0x4041F2;
        let placed = own | 0x901;
        let item = |sig: &[u8; 4], raw, subs: &[(&[u8; 4], &[u8])]| ParsedItem::Record(parsed(rec_of(sig, raw, subs)));
        let group = |kind, label: u32, children| ParsedItem::Group(ParsedGroup {
            label: label.to_le_bytes(), group_type: kind, tail: Bytes::from_static(&[0; 8]), children,
        });
        let reference = item(b"REFR", placed, &[(b"NAME", &(own | 0x902).to_le_bytes()), (b"XLRT", &(own | 0x903).to_le_bytes())]);
        let flee = own | 0x856BB5;
        let mut light_data = [0; 64];
        light_data[4..8].copy_from_slice(&300u32.to_le_bytes());
        use conv_codecs::vmad::{Object, Property, Script, Tail, Value, Vmad};
        let objects = [own | 0x800, own | 0x999].map(|form_id| Object { form_id, alias: -1, unused: 0 });
        let vmad = conv_codecs::Codec::encode(&Vmad {
            game: conv_codecs::Game::Fo4, version: 6, object_format: 2, tail: Tail::None,
            scripts: vec![Script { name: b"Test".to_vec(), flags: 0, properties: vec![
                Property { name: b"Objects".to_vec(), flags: 1, value: Value::ObjectArray(objects.to_vec()) },
            ] }],
        });
        let mut placed_light = parsed(rec_of(b"REFR", own | 0x909, &[
            (b"NAME", &(own | 0x908).to_le_bytes()), (b"XLIG", &[0; 8]), (b"XRMR", &[1; 4]),
            (b"XTEL", &[0; 32]), (b"XNDP", &[0; 4]), (b"VMAD", &vmad),
        ]));
        placed_light.flags |= FLAG_COMPRESSED;
        placed_light.raw_payload = Some(esp_authoring_core::plugin_runtime::compress_subrecords_payload(&placed_light.subrecords).unwrap().into());
        placed_light.subrecords.clear();
        let world_group = |prefix, children| group(0, u32::from_le_bytes(*b"WRLD"), vec![
            item(b"WRLD", prefix | 0x955, &[(b"EDID", b"World\0")]), group(1, prefix | 0x955, children),
        ]);
        let source_items = vec![
            world_group(0, vec![
                item(b"CELL", 0x95a, &[(b"DATA", &[0; 2])]), group(4, 0, vec![
                    item(b"CELL", 0x941, &[(b"XCLC", &[0; 8])]), group(6, 0x941, vec![group(9, 0x941, vec![
                        item(b"REFR", 0x959, &[(b"NAME", &0x902u32.to_le_bytes()), (b"DATA", &[0; 24])]),
                    ])]),
                ]),
            ]),
            item(b"REFR", 0x975, &[(b"NAME", &0x976u32.to_le_bytes())]),
            item(b"DOOR", 0x976, &[(b"NTRM", &0x977u32.to_le_bytes())]),
            item(b"REFR", 0x980, &[(b"XALG", &[0]), (b"XALG", &[0, 2])]),
            item(b"REFR", 0x982, &[(b"XALG", &[8])]),
            item(b"REFR", 0x986, &[(b"XALG", &[0, 2])]),
        ];
        for factory in [conv_world::placed_record_vmad::FACTORY, conv_world::record_dependencies::FACTORY,
            conv_world::light_radii::FACTORY, conv_rules_fo76::quests::ATTACH_HOLOTAPE_STAGE_LISTENER,
            conv_world::strip_refr_placed_child::FACTORY, conv_world::linked_refs::FACTORY, conv_world::teleport_doors::FACTORY,
            conv_rules_fo76::quests::REPAIR_DANGLING_VMAD_REFS, conv_world::cell_locations::FACTORY, conv_world::sky_regions::FACTORY,
            conv_world::projected::placed_children::FACTORY, conv_world::projected::persistent_cell::FACTORY,
            conv_rules_fo76::placed_world::RESTORE_TERMINAL_NATIVE_DOOR_CONTROLS,
            conv_world::placed_lod_flags::FACTORY, conv_world::security_bars::FACTORY] {
            for shadow in [false, true] {
                let mut items = vec![
                    item(b"MISC", own | 0x800, &[(b"DATA", &[17; 4096])]),
                    item(b"MISC", own | 0x959, &[]),
                    item(b"LCTN", own | 0x940, &[(b"LCEC", &[(own | 0x955).to_le_bytes(), [0; 4]].concat())]),
                    world_group(own, vec![group(4, 0, vec![
                        item(b"CELL", own | 0x941, &[(b"XCLC", &[0; 8])]), group(6, own | 0x941, vec![]),
                    ])]),
                    item(b"TERM", own | 0x973, &[(b"EDID", b"Menu\0")]),
                    item(b"REFR", own | 0x974, &[(b"NAME", &(own | 0x973).to_le_bytes()),
                        (b"XLKR", &[0xfe749u32.to_le_bytes(), (own | 0x975).to_le_bytes()].concat())]),
                    item(b"REFR", own | 0x975, &[(b"NAME", &(own | 0x976).to_le_bytes())]),
                    item(b"DOOR", own | 0x976, &[]),
                    item(b"TERM", 0x108bc2, &[(b"ITXT", b"Door\0"), (b"ANAM", &[4]), (b"TNAM", &0x900u32.to_le_bytes())]),
                    item(b"CELL", own | 0x942, &[(b"DATA", &[0x81, 0])]),
                    item(b"CELL", own | 0x943, &[(b"XCCM", &(own | 0x944).to_le_bytes())]),
                    item(b"PACK", flee, &[(b"EDID", b"Burn_RE_ThirstyPerson_Flee\0"), (b"PSDT", &[0; 12])]),
                    item(b"ACTI", own | 0x902, &[]), item(b"LCRT", own | 0x903, &[]),
                    item(b"QUST", own | 0x904, &[]), item(b"KYWD", own | 0x905, &[]),
                    item(b"LIGH", own | 0x908, &[(b"DATA", &light_data), (b"FNAM", &1.0f32.to_le_bytes())]),
                    item(b"QUST", own | 0x910, &[(b"EDID", b"AC_SQ01_HellsEagles\0")]),
                    item(b"NOTE", own | 0x911, &[(b"EDID", b"AC_SQ01_HellsEagles_Investigation01_Holotape\0")]),
                    group(0, u32::from_le_bytes(*b"CELL"), vec![
                        item(b"CELL", cell, &[]), group(6, cell, vec![group(9, cell, vec![reference.clone(), ParsedItem::Record(placed_light.clone())])]),
                    ]),
                ];
                let bar_base = 0x000f6265u32.to_le_bytes();
                let door_link = [0x0956a8u32.to_le_bytes(), placed.to_le_bytes()].concat();
                items.push(group(6, cell, vec![group(9, cell, vec![
                    item(b"REFR", own | 0x981, &[]), item(b"REFR", own | 0x986, &[]),
                    item(b"REFR", own | 0x983, &[(b"NAME", &[&bar_base[..], &[9]].concat()), (b"XLKR", &door_link)]),
                    item(b"REFR", own | 0x984, &[(b"NAME", &[1, 2, 3]), (b"NAME", &bar_base), (b"XLKR", &door_link)]),
                ])]));
                if shadow {
                    items.extend([item(b"MISC", own | 0x981, &[]), item(b"MISC", own | 0x983, &[])]);
                    items.extend([reference.clone(), item(b"MISC", flee, &[]), item(b"MISC", own | 0x909, &[]), item(b"MISC", own | 0x910, &[]),
                        item(b"MISC", own | 0x941, &[]), item(b"MISC", own | 0x942, &[])]);
                }
                let run = |which, warm| {
                    let handle = plugin_handle_new_native("Out.esm", Some("fo4")).unwrap();
                    with_slot::<_, SlotError>(handle, |slot| {
                        slot.parsed.header.masters = vec!["Fallout4.esm".into()];
                        slot.parsed.root_items = items.clone();
                        Ok(())
                    }).unwrap();
                    let source = plugin_handle_new_native("SeventySix.esm", Some("fo76")).unwrap();
                    with_slot::<_, SlotError>(source, |slot| {
                        slot.parsed.root_items = source_items.clone();
                        Ok(())
                    }).unwrap();
                    let handles = RuleHandles {
                        target: handle, source: Some(source), masters: &[], source_game: "fo76", target_game: "fo4",
                        source_extracted_dir: None, target_extracted_dir: None, mod_path: None, whole_plugin: true, root_sig: None,
                        defer_placed_child_ref_class: false, nif_assets: false, frame_power_armor: false, unresolved_source_refs: &[], dropped_output_object_ids: &[],
                        target_assets: None, converted_masters: Default::default(),
                    };
                    let interner = StringInterner::default();
                    let mut mapper = MapperState::new([], Default::default());
                    for (from, to) in [(0x41A392, 0x901), (0x18DC72, 0x902), (0x41A350, 0x903), (0x405E14, 0x904), (0x405EC6, 0x905),
                        (0x73BAFC, 0x910), (0x73BB19, 0x911), (0x980, 0x981), (0x982, 0x981)] {
                        mapper.source_to_target.insert(FormKey { plugin: interner.intern("SEVENTYSIX.ESM"), local: from },
                            FormKey { plugin: interner.intern("Out.esm"), local: to });
                    }
                    let mut inputs = RuleInputs::default();
                    mapper.source_to_target.insert(FormKey { plugin: interner.intern("SeventySix.esm"), local: 0x977 },
                        FormKey { plugin: interner.intern("Fallout4.esm"), local: 0x108bc2 });
                    if warm { inputs.target = Some((handle, inputs.encoded_target(handle).unwrap())); }
                    let mut state = conv_core::world_state::WorldState::default();
                    state.projected_worlds.push(conv_core::world_state::ProjectedWorld { source: "World".into(), target: "World".into(), offset: [0.; 3] });
                    let report = run_rule_set_with(which, &mut inputs, &handles, &mut mapper, &interner, &mut state).unwrap().unwrap();
                    assert_eq!(inputs.target_reuses, usize::from(warm));
                    let bytes = esp_authoring_core::plugin_runtime::plugin_handle_to_bytes_native(handle).unwrap();
                    plugin_handle_store_ref().lock().unwrap().remove(&handle);
                    plugin_handle_store_ref().lock().unwrap().remove(&source);
                    (report, bytes, state, mapper.used_object_ids, mapper.next_object_id)
                };
                let full = run(RuleFactory { name: "full_snapshot_control", ..factory }, false);
                if factory.name == conv_world::placed_lod_flags::FACTORY.name { assert_eq!(full.0.total_changed(), if shadow { 1 } else { 3 }); }
                if factory.name == conv_world::security_bars::FACTORY.name { assert_eq!(full.0.total_changed(), usize::from(!shadow)); }
                if !shadow { assert!(full.0.rules.iter().any(|r| r.changed + r.added > 0), "{}", factory.name); }
                for warm in [false, true] {
                    assert_eq!(run(factory, warm), full, "{} shadow={shadow} warm={warm}", factory.name);
                }
            }
        }
    }

    fn lstring(id: u32) -> [u8; 4] {
        id.to_le_bytes()
    }

    #[test]
    fn the_raw_codec_round_trips_target_records_and_projects_source_and_master_records() {
        let target = plugin_handle_new_native("Out.esm", Some("fo4")).unwrap();
        with_slot::<_, SlotError>(target, |slot| {
            slot.parsed.header.masters = vec!["Fallout4.esm".into()];
            slot.parsed.header.flags |= 0x80;
            let strings = slot.strings_mut();
            strings.default_language = "en".into();
            strings.by_language.entry("en".into()).or_default().insert(1, "Hello".into());
            strings.table_types.insert(1, "strings".into());
            Ok(())
        })
        .unwrap();
        let interner = StringInterner::default();
        let mut state = MapperState::new(
            std::iter::empty(),
            conv_legacy_model::formkey_mapper::MapperOptions { output_plugin_name: "Out.esm".into(), ..Default::default() },
        );
        let source = Plugin::from_records(
            "SeventySix.esm",
            &[],
            &[
                rec_of(b"KYWD", 0x0000_0900, &[(b"EDID", b"SrcKw\0"), (b"FULL", b"Src Name\0")]),
                rec_of(b"MISC", 0x0000_0901, &[(b"EDID", b"SrcMisc\0"), (b"KSIZ", &1u32.to_le_bytes()), (b"KWDA", &0x0000_0900u32.to_le_bytes())]),
            ],
        )
        .unwrap();
        let master = Plugin::from_records("Fallout4.esm", &[], &[rec_of(b"KYWD", 0x0000_0ABC, &[(b"EDID", b"MasterKw\0"), (b"FULL", b"Hello\0")])]).unwrap();
        let handles = RuleHandles {
            target,
            source: None,
            masters: &[],
            source_game: "fo76",
            target_game: "fo4",
            source_extracted_dir: None,
            target_extracted_dir: None,
            mod_path: None,
            whole_plugin: true,
            root_sig: None,
            defer_placed_child_ref_class: false,
            nif_assets: false, frame_power_armor: false,
            unresolved_source_refs: &[],
            dropped_output_object_ids: &[],
            target_assets: None,
            converted_masters: Default::default(),
        };
        let mut mapper = FormKeyMapper::from_state(&mut state, &interner);
        mapper.add_mapping(key(&interner, &("SeventySix.esm".into(), 0x900)), key(&interner, &("Out.esm".into(), 0x800)));
        let mut host = LiveHost::new(mapper, &handles, vec![Arc::new(master)], Some(Arc::new(source)));
        host.sync(&[], &[]);

        let mut data = 5i32.to_le_bytes().to_vec();
        data.extend(2.0f32.to_le_bytes());
        let kwda = [0x0000_0ABCu32.to_le_bytes(), 0x0100_0800u32.to_le_bytes()].concat();
        let records = [
            rec_of(b"KYWD", 0x0100_0800, &[(b"EDID", b"TestKw\0"), (b"CNAM", &[1, 2, 3, 0]), (b"FULL", &lstring(1))]),
            rec_of(b"GLOB", 0x0100_0801, &[(b"EDID", b"TestGlob\0"), (b"FNAM", b"f"), (b"FLTV", &1.5f32.to_le_bytes())]),
            rec_of(
                b"MISC",
                0x0100_0802,
                &[(b"EDID", b"TestMisc\0"), (b"OBND", &[0; 12]), (b"FULL", &lstring(1)), (b"KSIZ", &2u32.to_le_bytes()), (b"KWDA", &kwda), (b"DATA", &data)],
            ),
            // Package data `Bool` values are one byte, not the 4-byte combat style CNAM.
            rec_of(
                b"PACK",
                0x0100_0805,
                &[
                    (b"EDID", b"TestPack\0"),
                    (b"PKDT", &[4, 0, 0, 0, 18, 0, 2, 0, 0, 0, 0, 0]),
                    (b"PSDT", &[0xFF, 0xFF, 0, 0xFF, 0xFF, 0, 0, 0, 0, 0, 0, 0]),
                    (b"PKCU", &[3, 0, 0, 0, 0xB0, 0x2C, 0, 0, 1, 0, 0, 0]),
                    (b"ANAM", b"Location\0"),
                    (b"PLDT", &[2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]),
                    (b"ANAM", b"Bool\0"),
                    (b"CNAM", &[1]),
                    (b"ANAM", b"Float\0"),
                    (b"CNAM", &2.0f32.to_le_bytes()),
                    (b"UNAM", &[1]),
                    (b"XNAM", &[8]),
                    (b"POBA", &[]),
                    (b"INAM", &[0; 4]),
                    (b"PDTO", &[0; 8]),
                ],
            ),
        ];
        for record in records {
            assert_eq!(host.encode_target_record(record.clone()).unwrap(), record);
        }

        let unknown = rec_of(b"KYWD", 0x0100_0803, &[(b"EDID", b"Unknown\0"), (b"FULL", &lstring(9))]);
        let encoded = host.encode_target_record(unknown).unwrap();
        assert_eq!(encoded.first(b"FULL"), Some(&lstring(2)[..]));
        let rows = host.take_strings();
        assert_eq!(rows.len(), 1);
        assert_eq!((rows[0].0, rows[0].1.clone()), (2, vec![("en".to_string(), "LOC_00000009".to_string())]));

        let projected = host.project_source_record(&("SeventySix.esm".into(), 0x901), &("Out.esm".into(), 0x804)).unwrap();
        let expected = rec_of(
            b"MISC",
            0x0100_0804,
            &[(b"EDID", b"SrcMisc\0"), (b"KSIZ", &1u32.to_le_bytes()), (b"KWDA", &0x0100_0800u32.to_le_bytes())],
        );
        assert_eq!(projected, expected);
        assert_eq!(host.source_form_keys(&("SeventySix.esm".into(), 0x901)).unwrap(), vec![("SeventySix.esm".to_string(), 0x900)]);
        assert_eq!(host.source_text(&("SeventySix.esm".into(), 0x900), *b"FULL").unwrap().as_deref(), Some("Src Name"));
        let projected = host.project_source_record(&("SeventySix.esm".into(), 0x900), &("Out.esm".into(), 0x805)).unwrap();
        assert_eq!(projected.first(b"FULL"), Some(&lstring(3)[..]), "source text allocated after LOC_00000009");

        let master = host.master_record_for_target(&("Fallout4.esm".into(), 0xABC)).unwrap();
        assert_eq!(master, rec_of(b"KYWD", 0x0000_0ABC, &[(b"EDID", b"MasterKw\0"), (b"FULL", &lstring(1))]));
        plugin_handle_store_ref().lock().unwrap().remove(&target);
    }
}

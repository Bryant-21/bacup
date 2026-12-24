//! Placed-reference and world record rules: CELL, LCTN, WRLD and the PKIN storage cells.
//!
//! The `run.rs` world stages also run the hand-changed clear, the LCTN rewrite and the RNAM rewrite on the
//! live plugin tree after the placed refs are copied, so those keep a tree form (`ParsedItem`s, edited in
//! place, changed FormIDs returned) next to the segment's rule set.

use conv_core::error::ConversionError;
pub mod interior_hand_changed;
pub mod lctn_formids;
pub mod normalize_copied;
pub mod ownership;
pub mod packin_storage_cells;
pub mod terminal_native_doors;
pub mod wrld_large_refs;

use bytes::Bytes;
use conv_core::engine::{Report, RuleFactory, RuleSet, RunContext};
use conv_core::plugin::{Rec, Sub};
use conv_core::world::World;
use esp_authoring_core::plugin_runtime::{ParsedItem, ParsedRecord, effective_subrecords_for_record, parse_plugin_bytes};
use rustc_hash::{FxHashMap, FxHashSet};

pub const PRESERVE_PACKIN_STORAGE_CELLS: RuleFactory = packin_storage_cells::FACTORY;
pub const NORMALIZE_COPIED_PLACED_RECORDS: RuleFactory = normalize_copied::FACTORY;
pub const RESTORE_TERMINAL_NATIVE_DOOR_CONTROLS: RuleFactory = terminal_native_doors::FACTORY;
pub const CLEAR_INTERIOR_HAND_CHANGED: RuleFactory = RuleFactory { name: "clear_interior_hand_changed", build: build_hand_changed };
pub const REWRITE_RAW_LCTN_FORMIDS: RuleFactory = RuleFactory { name: "rewrite_raw_lctn_formids", build: build_lctn };
/// The post-copy form `Repair Placed-Child Refs` runs: the exterior placed children are in the plugin, so
/// rows are rewritten or pruned against the complete target, never deferred.
pub const REPAIR_RAW_LCTN_FORMIDS: RuleFactory = RuleFactory { name: "rewrite_raw_lctn_formids", build: build_lctn_post_copy };
pub const REWRITE_RAW_WRLD_LARGE_REFS: RuleFactory = RuleFactory { name: "rewrite_raw_wrld_large_refs", build: build_wrld };

pub const FACTORIES: &[RuleFactory] =
    &[PRESERVE_PACKIN_STORAGE_CELLS, CLEAR_INTERIOR_HAND_CHANGED, REWRITE_RAW_LCTN_FORMIDS, REWRITE_RAW_WRLD_LARGE_REFS];

fn build_hand_changed(run: &RunContext<'_>) -> Result<Option<Box<dyn RuleSet>>, ConversionError> {
    Ok(crate::family::targets_fo4(run).then(|| Box::new(HandChanged) as Box<dyn RuleSet>))
}

struct HandChanged;

impl RuleSet for HandChanged {
    fn needs_mapper(&self) -> bool { false }

    fn run(&self, world: &mut World<'_>) -> Report {
        let mut edits = Vec::new();
        for id in world.target_form_ids(b"CELL") {
            if world.group_path(id).iter().any(|g| g.kind == WORLD_CHILD_GROUP) {
                continue;
            }
            let Some(mut rec) = world.target_record(id) else { continue };
            let Some(data) = rec.subs.iter_mut().find(|s| s.sig == *b"DATA" && s.data.len() >= 2) else { continue };
            if interior_hand_changed::clear_flag(&mut data.data) {
                edits.push(rec);
            }
        }
        let mut report = Report::default();
        report.changed(CLEAR_INTERIOR_HAND_CHANGED.name, edits.len());
        world.commit(edits);
        report
    }
}

fn build_wrld(_run: &RunContext<'_>) -> Result<Option<Box<dyn RuleSet>>, ConversionError> {
    Ok(Some(Box::new(WrldLargeRefs)))
}

struct WrldLargeRefs;

impl RuleSet for WrldLargeRefs {
    fn run(&self, world: &mut World<'_>) -> Report {
        let name = REWRITE_RAW_WRLD_LARGE_REFS.name;
        let mut report = Report::default();
        let mut warnings = Vec::new();
        let mut edits = Vec::new();
        for id in world.target_form_ids(b"WRLD") {
            let Some(mut rec) = world.target_record(id).filter(|r| r.has(b"RNAM")) else { continue };
            let mut changed = false;
            for sub in rec.subs.iter_mut().filter(|s| s.sig == *b"RNAM") {
                changed |= wrld_large_refs::rewrite_rnam(&mut sub.data, &mut |raw| source_raw_to_target(world, raw), &mut warnings);
            }
            if changed {
                edits.push(rec);
            }
        }
        warnings.into_iter().for_each(|w| report.warn(name, w));
        report.changed(name, edits.len());
        world.commit(edits);
        report
    }
}

/// A source-file FormID as the target numbers it (the mapper's `rewrite_raw_formid_at`): its mapping, else
/// itself when it names a target master, or the output when source ids are preserved and the output is the
/// source plugin.
fn source_raw_to_target(world: &World<'_>, raw: u32) -> Option<u32> {
    let source = world.source.as_ref()?;
    let fk = world.source_key(raw);
    let target = world.map_source(fk).or_else(|| {
        let name = world.name(fk);
        let target_master = world.target.masters.iter().any(|m| m.eq_ignore_ascii_case(name));
        let deferred_output =
            world.preserve_source_ids() && name.eq_ignore_ascii_case(&world.target.name) && name.eq_ignore_ascii_case(&source.name);
        (target_master || deferred_output).then_some(fk)
    })?;
    world.target_raw(target)
}

fn build_lctn(run: &RunContext<'_>) -> Result<Option<Box<dyn RuleSet>>, ConversionError> {
    Ok(Some(Box::new(Lctn { defer: run.defer_placed_child_ref_class, game: run.target_game.to_string() })))
}

fn build_lctn_post_copy(run: &RunContext<'_>) -> Result<Option<Box<dyn RuleSet>>, ConversionError> {
    Ok(Some(Box::new(Lctn { defer: false, game: run.target_game.to_string() })))
}

struct Lctn {
    defer: bool,
    game: String,
}

impl RuleSet for Lctn {
    /// shortcut: runs the tree form on a tree parsed from a copy of the target's bytes (two whole-plugin
    /// copies); Repair Placed-Child Refs runs the post-copy form on the live tree instead
    /// (`conversion::rules_bridge::repair_lctn_in_place`), replay still runs this one.
    fn run(&self, world: &mut World<'_>) -> Report {
        let name = REWRITE_RAW_LCTN_FORMIDS.name;
        let mut report = Report::default();
        if world.target_form_ids(b"LCTN").is_empty() {
            return report;
        }
        assert!(world.edits().is_empty(), "{name} reads the target file and must run on an unedited world");
        let own_index = world.target.own_index();
        let source = world.source.as_ref().map(|s| s.name.clone());
        let mut encoded_targets = FxHashMap::default();
        for (s, t) in world.mappings() {
            if source.as_deref().is_some_and(|name| world.name(s).eq_ignore_ascii_case(name)) {
                let encoded = if t.local == 0 { 0 } else { world.target_raw(t).unwrap_or((own_index << 24) | t.local) };
                encoded_targets.insert(s.local, encoded);
            }
        }
        let bytes = Bytes::copy_from_slice(world.target.bytes());
        let mut tree = match parse_plugin_bytes(bytes, world.target.name.clone(), String::new(), Some(self.game.clone())) {
            Ok(plugin) => plugin.root_items,
            Err(error) => {
                report.fail(name, error.to_string());
                return report;
            }
        };
        let rules = lctn_formids::rewrite(&mut tree, own_index, encoded_targets, self.defer);
        if !self.defer {
            report.diagnostic(
                name,
                format!(
                    "[lctn_persistence] rows_rehomed={} rows_dropped={} refs_changed={}",
                    rules.rows_rehomed, rules.rows_dropped, rules.refs_changed
                ),
            );
        }
        let changed: FxHashSet<u32> = rules.changed_form_ids.into_iter().collect();
        let mut edits: FxHashMap<u32, Rec> = FxHashMap::default();
        for_each_record(&tree, &mut |record| {
            if changed.contains(&record.form_id) && !edits.contains_key(&record.form_id) {
                edits.insert(record.form_id, rec(record));
            }
        });
        report.changed(name, rules.records_changed as usize);
        world.commit(edits.into_values().collect());
        report
    }
}

fn rec(record: &ParsedRecord) -> Rec {
    let sig = |s: &str| -> [u8; 4] { s.as_bytes().try_into().expect("4-byte signature") };
    Rec {
        sig: sig(record.signature.as_str()),
        form_id: record.form_id,
        flags: record.flags,
        version_control: record.version_control,
        form_version: record.form_version.unwrap_or(0),
        version2: record.version2.unwrap_or(0),
        subs: effective_subrecords_for_record(record)
            .iter()
            .map(|s| Sub { sig: sig(s.signature.as_str()), data: s.data.to_vec() })
            .collect(),
    }
}

pub(crate) const WORLD_CHILD_GROUP: i32 = 1;
pub(crate) const RECORD_FLAG_PERSISTENT: u32 = 0x0000_0400;

pub(crate) fn for_each_record_mut(items: &mut [ParsedItem], visit: &mut dyn FnMut(&mut ParsedRecord)) {
    for item in items {
        match item {
            ParsedItem::Record(record) => visit(record),
            ParsedItem::Group(group) => for_each_record_mut(&mut group.children, visit),
        }
    }
}

pub fn for_each_record(items: &[ParsedItem], visit: &mut dyn FnMut(&ParsedRecord)) {
    for item in items {
        match item {
            ParsedItem::Record(record) => visit(record),
            ParsedItem::Group(group) => for_each_record(&group.children, visit),
        }
    }
}

pub(crate) fn materialize(record: &mut ParsedRecord) {
    if record.subrecords.is_empty() {
        record.subrecords = effective_subrecords_for_record(record).into_owned();
    }
}

pub(crate) fn read_u32_at(bytes: &[u8], offset: usize) -> Option<u32> {
    let chunk = bytes.get(offset..offset.checked_add(4)?)?;
    Some(u32::from_le_bytes(chunk.try_into().ok()?))
}

pub(crate) fn read_i16_at(bytes: &[u8], offset: usize) -> Option<i16> {
    let chunk = bytes.get(offset..offset.checked_add(2)?)?;
    Some(i16::from_le_bytes(chunk.try_into().ok()?))
}

pub(crate) fn read_f32_at(bytes: &[u8], offset: usize) -> Option<f32> {
    let chunk = bytes.get(offset..offset.checked_add(4)?)?;
    Some(f32::from_le_bytes(chunk.try_into().ok()?))
}

#[cfg(test)]
pub(crate) mod test_support {
    use bytes::Bytes;
    use esp_authoring_core::plugin_runtime::{ParsedGroup, ParsedItem, ParsedRecord, ParsedSubrecord};

    pub fn sub(sig: &str, data: Vec<u8>) -> ParsedSubrecord {
        ParsedSubrecord { signature: sig.into(), data: Bytes::from(data), semantic_type: None }
    }

    pub fn record(sig: &str, form_id: u32, flags: u32, subrecords: Vec<ParsedSubrecord>) -> ParsedRecord {
        ParsedRecord {
            signature: sig.into(),
            form_id,
            flags,
            version_control: 0,
            form_version: Some(131),
            version2: None,
            subrecords,
            raw_payload: None,
            parse_error: None,
        }
    }

    pub fn group(group_type: i32, label: u32, children: Vec<ParsedItem>) -> ParsedItem {
        ParsedItem::Group(ParsedGroup { label: label.to_le_bytes(), group_type, tail: Bytes::new(), children })
    }

    pub fn raw_u32(bytes: &[u8], offset: usize) -> u32 {
        u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
    }
}

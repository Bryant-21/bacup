//! The projected-world stages' shared parts: worldspace lookups on a raw plugin and the placed-child
//! conversion kernel, which copies an FO76 placed ref into the target: FormID and base remapped, leveled
//! bases resolved, local refs rewritten, FO76-only payloads normalized, subrecords the target schema
//! rejects dropped, position offset.

pub mod navmeshes;
pub mod persistent_cell;
pub mod placed_children;

use std::collections::BTreeSet;
use std::sync::Arc;

use conv_core::plugin::{Plugin, Rec, Sig, Sub};
use conv_core::converter_ids::{ConverterKey, form};
use conv_core::error::ConversionError;
use conv_core::world::{FormKey, GroupKey, World};
use esp_authoring_core::plugin_runtime::authoring::authoring_serialize::{codec_accepts_payload_length, compact_vmad_payload_json};
use esp_authoring_core::plugin_runtime::{
    CompiledSchema, SchemaRecordJson, build_vmad_bytes_from_payload, compiled_schema_for_game, schema_record_spec,
    translate_marker_type_fo76_to_fo4,
};
use rustc_hash::{FxHashMap, FxHashSet};

pub(crate) const WORLD_CHILDREN: i32 = 1;
pub(crate) const CELL_CHILDREN: i32 = 6;
pub(crate) const PERSISTENT: i32 = 8;
pub(crate) const TEMPORARY: i32 = 9;
const LOCAL_FORM_INDEX: u32 = 0xFF;
const INVALID_PLACED_BASE_SIGNATURES: &[Sig] = &[*b"LVLI"];
const FO4_PLACED_LVLI_DUMMY_OBJECT_ID: u32 = 0x0928C8;
/// Placed children converted per batch per worker, and the batch size below which a batch runs serially.
const ITEMS_PER_WORKER: usize = 64;
const PARALLEL_THRESHOLD: usize = 64;

pub(crate) fn is_placed(sig: &Sig) -> bool {
    matches!(sig, b"REFR" | b"ACHR" | b"PHZD" | b"PGRE" | b"PGRD")
}

/// EDID as text (trailing NULs dropped), empty when absent.
pub(crate) fn editor_id(rec: &Rec) -> String {
    let data = rec.first(b"EDID").unwrap_or_default();
    let end = data.iter().rposition(|b| *b != 0).map_or(0, |i| i + 1);
    data[..end].iter().map(|b| *b as char).collect()
}

pub(crate) fn cell_grid(rec: &Rec) -> Option<(i32, i32)> {
    let xclc = rec.first(b"XCLC").filter(|d| d.len() >= 8)?;
    Some((i32::from_le_bytes(xclc[0..4].try_into().unwrap()), i32::from_le_bytes(xclc[4..8].try_into().unwrap())))
}

pub(crate) fn u32_at(data: &[u8], at: usize) -> Option<u32> {
    data.get(at..at + 4).map(|b| u32::from_le_bytes(b.try_into().unwrap()))
}

/// A world's FormID and its World Children group path in `plugin`: the first `WRLD` directly in the
/// `WRLD` top group whose EditorID matches (ASCII case-insensitive).
pub(crate) fn find_world(plugin: &Plugin, editor_id_wanted: &str) -> Option<(u32, Vec<GroupKey>)> {
    let top = GroupKey { label: *b"WRLD", kind: 0 };
    let world = plugin.form_ids(b"WRLD").iter().copied().find(|id| {
        plugin.group_path(*id) == [top] && plugin.read(*id).is_some_and(|r| editor_id(&r).eq_ignore_ascii_case(editor_id_wanted))
    })?;
    Some((world, vec![top, GroupKey { label: world.to_le_bytes(), kind: WORLD_CHILDREN }]))
}

pub(crate) fn has_group(plugin: &Plugin, path: &[GroupKey]) -> bool {
    plugin.group_paths().iter().any(|p| p == path)
}

/// The first CELL record directly in the world children group (the worldspace persistent cell).
pub(crate) fn direct_persistent_cell(plugin: &Plugin, world_children: &[GroupKey]) -> Option<u32> {
    plugin.form_ids(b"CELL").iter().copied().find(|id| plugin.group_path(*id) == world_children)
}

/// The path of the first `(6, cell)` children group under `under`, by cell FormID.
pub(crate) fn cell_children_groups(plugin: &Plugin, under: &[GroupKey]) -> FxHashMap<u32, Vec<GroupKey>> {
    let mut out = FxHashMap::default();
    for path in plugin.group_paths() {
        if path.len() > under.len() && path.starts_with(under) && path.last().is_some_and(|k| k.kind == CELL_CHILDREN) {
            out.entry(u32::from_le_bytes(path.last().unwrap().label)).or_insert_with(|| path.clone());
        }
    }
    out
}

/// Placed children of each cell under `world_children`, in file order: (persistent, temporary) object
/// ids by cell FormID. A record counts under the first `(6, cell) → (8 | 9)` groups on its path.
pub(crate) fn cell_children(plugin: &Plugin, world_children: &[GroupKey]) -> FxHashMap<u32, (Vec<u32>, Vec<u32>)> {
    let groups = cell_children_groups(plugin, world_children);
    let mut out: FxHashMap<u32, (Vec<u32>, Vec<u32>)> = FxHashMap::default();
    for (form_id, path) in plugin.file_order() {
        if path.len() < world_children.len() + 2 || !path.starts_with(world_children) {
            continue;
        }
        let rest = &path[world_children.len()..];
        let Some(k) = rest.iter().position(|g| g.kind == CELL_CHILDREN) else { continue };
        let Some(section) = rest.get(k + 1).filter(|g| matches!(g.kind, PERSISTENT | TEMPORARY)) else { continue };
        let cell = u32::from_le_bytes(rest[k].label);
        if groups.get(&cell).map(Vec::as_slice) != Some(&path[..world_children.len() + k + 1]) {
            continue;
        }
        if !plugin.sig(form_id).is_some_and(|s| is_placed(&s)) {
            continue;
        }
        let entry = out.entry(cell).or_default();
        let list = if section.kind == PERSISTENT { &mut entry.0 } else { &mut entry.1 };
        list.push(form_id & 0x00FF_FFFF);
    }
    out
}

/// A plugin-qualified key: the plugin a raw FormID names in `masters`/`own` (lowercased) and its object
/// id. `None` for 0 or an index past the master list that is not the plugin's own.
fn qualified(raw: u32, masters: &[String], own: &str) -> Option<(String, u32)> {
    if raw == 0 {
        return None;
    }
    let index = raw >> 24;
    let name = if index == LOCAL_FORM_INDEX || index as usize == masters.len() {
        own
    } else {
        masters.get(index as usize)?.as_str()
    };
    Some((name.to_ascii_lowercase(), raw & 0x00FF_FFFF))
}

/// The run's mapping, frozen for the parallel kernel: source key → target raw FormID (in the target's
/// master numbering), plus the stage's own reallocations on top.
pub(crate) struct FormKeyMap {
    map: FxHashMap<(String, u32), u32>,
}

impl FormKeyMap {
    pub(crate) fn from_world(world: &World<'_>) -> Self {
        let mut map = FxHashMap::default();
        for (source, target) in world.mappings() {
            if let Some(raw) = world.target_raw(target) {
                map.insert((world.name(source).to_ascii_lowercase(), source.local), raw);
            }
        }
        Self { map }
    }

    fn get(&self, key: &(String, u32)) -> Option<u32> {
        self.map.get(key).copied()
    }

    fn insert(&mut self, key: (String, u32), raw: u32) {
        self.map.insert(key, raw);
    }
}

/// Everything one conversion reads; shared by the worker threads.
pub(crate) struct Kernel<'a> {
    pub source: &'a Plugin,
    pub target: &'a Plugin,
    /// Target FormIDs taken: every record in the target (as edited) plus the ids reserved for the copied
    /// children.
    pub existing: FxHashSet<u32>,
    /// Signatures of records earlier rules of this stage added (the file index has the rest).
    added_sigs: FxHashMap<u32, Sig>,
    pub own_prefix: u32,
    pub map: FormKeyMap,
    pub fo76_to_fo4: bool,
    /// Copied records get FO4's header revision (form version 131, no version control).
    pub target_fo4: bool,
    pub schema: Option<Arc<CompiledSchema>>,
    pub offset: [f32; 3],
}

const RELOCATED_SOURCE_PLUGIN: &str = "__projected_relocated__";

/// Keyed ids for the colliding children `object_ids` of `source_plugin`: `REFR.relocated|source FormKey`, as
/// `(object id, target local)`. The first child the window cannot serve returns the error; the caller fails the run.
pub(crate) fn allocate_relocated(world: &mut World<'_>, source_plugin: &str, object_ids: &[u32]) -> (Vec<(u32, u32)>, Option<ConversionError>) {
    // One synthetic source per plugin: the world's mapper keeps the first id a source key took.
    let synthetic = world.intern(&format!("{RELOCATED_SOURCE_PLUGIN}{}", source_plugin.to_ascii_lowercase()));
    let mut relocated = Vec::with_capacity(object_ids.len());
    for &object_id in object_ids {
        let key = ConverterKey::new("REFR.relocated", form(source_plugin, object_id));
        match world.allocate_keyed(FormKey { plugin: synthetic, local: object_id }, &key) {
            Ok(target) => relocated.push((object_id, target.local)),
            Err(error) => return (relocated, Some(error)),
        }
    }
    (relocated, None)
}

#[derive(Default)]
pub(crate) struct Counts {
    pub mapped_form_refs: usize,
    pub leveled_bases_resolved: usize,
    pub schema_subrecords_dropped: usize,
}

impl Counts {
    pub(crate) fn add(&mut self, other: &Counts) {
        self.mapped_form_refs += other.mapped_form_refs;
        self.leveled_bases_resolved += other.leveled_bases_resolved;
        self.schema_subrecords_dropped += other.schema_subrecords_dropped;
    }
}

/// What a kernel computed from the world, to carry over while the world takes keyed ids (it cannot be borrowed
/// then): [`Kernel::into_state`], [`Kernel::from_state`].
pub(crate) struct KernelState {
    existing: FxHashSet<u32>,
    added_sigs: FxHashMap<u32, Sig>,
    map: FormKeyMap,
}

impl KernelState {
    pub(crate) fn of(world: &World<'_>) -> Self {
        KernelState {
            existing: world.target.all_form_ids().chain(world.edits().keys().copied()).collect(),
            added_sigs: world.edits().iter().map(|(id, rec)| (*id, rec.sig)).collect(),
            map: FormKeyMap::from_world(world),
        }
    }
}

impl<'a> Kernel<'a> {
    pub(crate) fn new(world: &'a World<'_>, source: &'a Plugin, target_game: &str, fo76_to_fo4: bool, offset: [f32; 3]) -> Self {
        Self::from_state(world, source, target_game, fo76_to_fo4, offset, KernelState::of(world))
    }

    pub(crate) fn from_state(world: &'a World<'_>, source: &'a Plugin, target_game: &str, fo76_to_fo4: bool, offset: [f32; 3], state: KernelState) -> Self {
        Kernel {
            source,
            target: &world.target,
            existing: state.existing,
            added_sigs: state.added_sigs,
            own_prefix: world.target.own_index() << 24,
            map: state.map,
            fo76_to_fo4,
            target_fo4: target_game.eq_ignore_ascii_case("fo4"),
            schema: (!target_game.trim().is_empty()).then(|| compiled_schema_for_game(target_game).ok()).flatten(),
            offset,
        }
    }

    pub(crate) fn into_state(self) -> KernelState {
        KernelState { existing: self.existing, added_sigs: self.added_sigs, map: self.map }
    }

    fn source_own_name(&self) -> &str {
        &self.source.name
    }

    fn source_key(&self, raw: u32) -> Option<(String, u32)> {
        qualified(raw, &self.source.masters, &self.source.name)
    }

    /// `plugin:object` named in the target's master table: own prefix for the target, else the master index.
    fn target_raw_for(&self, plugin: &str, object_id: u32) -> Option<u32> {
        if plugin.eq_ignore_ascii_case(&self.target.name) {
            return Some(self.own_prefix | object_id);
        }
        let index = self.target.masters.iter().position(|m| m.eq_ignore_ascii_case(plugin))?;
        Some(((index as u32) << 24) | object_id)
    }

    fn mapped_raw(&self, source_raw: u32) -> Option<u32> {
        self.map.get(&self.source_key(source_raw)?)
    }

    /// The child's own target FormID: its mapping when that is an own record, else the preserved id.
    pub(crate) fn child_form_id(&self, object_id: u32) -> u32 {
        self.map
            .get(&(self.source_own_name().to_ascii_lowercase(), object_id))
            .filter(|raw| raw & 0xFF00_0000 == self.own_prefix)
            .unwrap_or(self.own_prefix | object_id)
    }

    fn is_source_local(&self, raw: u32) -> bool {
        raw != 0 && {
            let index = raw >> 24;
            index == self.source.masters.len() as u32 || index == LOCAL_FORM_INDEX
        }
    }

    fn target_local_sig(&self, raw: u32) -> Option<Sig> {
        if raw & 0xFF00_0000 != self.own_prefix {
            return None;
        }
        self.target.sig(raw).or_else(|| self.added_sigs.get(&raw).copied())
    }

    fn target_local_matching(&self, raw: u32, expected: &[Sig]) -> Option<u32> {
        if expected.is_empty() {
            return None;
        }
        let target_raw = self.own_prefix | (raw & 0x00FF_FFFF);
        let sig = self.target_local_sig(target_raw)?;
        expected.contains(&sig).then_some(target_raw)
    }

    fn rewrite_at(&self, data: &mut [u8], offset: usize, fallback: &[Sig]) -> bool {
        let Some(raw) = u32_at(data, offset).filter(|r| *r != 0) else { return false };
        let rewritten = self
            .mapped_raw(raw)
            .or_else(|| self.is_source_local(raw).then_some(self.own_prefix | (raw & 0x00FF_FFFF)))
            .or_else(|| self.target_local_matching(raw, fallback));
        match rewritten {
            Some(new) if new != raw => {
                data[offset..offset + 4].copy_from_slice(&new.to_le_bytes());
                true
            }
            _ => false,
        }
    }

    fn source_raw_to_target(&self, raw: u32) -> Option<u32> {
        self.mapped_raw(raw).or_else(|| self.is_source_local(raw).then_some(self.own_prefix | (raw & 0x00FF_FFFF)))
    }

    fn base_form_id_is_valid(&self, raw: u32) -> bool {
        if raw & 0xFF00_0000 != self.own_prefix {
            return true;
        }
        self.existing.contains(&raw) && self.target_local_sig(raw).is_some_and(|s| !INVALID_PLACED_BASE_SIGNATURES.contains(&s))
    }

    /// The source record a source FormID names (in the source's numbering; the local index means its own).
    fn source_record(&self, raw: u32) -> Option<Rec> {
        let index = raw >> 24;
        let own = self.source.own_index();
        let raw = match index {
            LOCAL_FORM_INDEX => (own << 24) | (raw & 0x00FF_FFFF),
            i if i > own || raw == 0 => return None,
            _ => raw,
        };
        self.source.read(raw)
    }

    /// FO76 → FO4: a REFR whose base is a leveled item keeps the LVLI as `XLIB` on the FO4 dummy base.
    fn runtime_lvli(&self, rec: &Rec) -> Option<(u32, u32)> {
        if &rec.sig != b"REFR" || !self.fo76_to_fo4 {
            return None;
        }
        let base_raw = base_form_id(rec)?;
        let base = self.source_record(base_raw)?;
        if &base.sig != b"LVLI" {
            return None;
        }
        let target_lvli = self.source_raw_to_target(base_raw)?;
        if target_lvli & 0xFF00_0000 == self.own_prefix
            && (!self.existing.contains(&target_lvli) || self.target_local_sig(target_lvli) != Some(*b"LVLI"))
        {
            return None;
        }
        let dummy = self.target_raw_for("Fallout4.esm", FO4_PLACED_LVLI_DUMMY_OBJECT_ID)?;
        Some((dummy, target_lvli))
    }

    fn lvli_candidates(&self, lvli: &Rec, visited: &mut BTreeSet<(String, u32)>, depth: usize, out: &mut Vec<(u32, Option<String>)>) {
        if depth >= 8 {
            return;
        }
        let Some(key) = self.source_key(lvli.form_id) else { return };
        if !visited.insert(key) {
            return;
        }
        for entry_raw in leveled_entries(lvli) {
            let entry = self.source_record(entry_raw);
            if let Some(entry) = &entry
                && &entry.sig == b"LVLI"
            {
                self.lvli_candidates(entry, visited, depth + 1, out);
                continue;
            }
            let Some(target_raw) = self.source_raw_to_target(entry_raw) else { continue };
            if self.base_form_id_is_valid(target_raw) {
                out.push((target_raw, entry.as_ref().map(editor_id).filter(|e| !e.is_empty())));
            }
        }
    }

    fn replace_lvli_base(&self, rec: &mut Rec) -> Result<usize, &'static str> {
        let Some(base_raw) = base_form_id(rec).filter(|b| *b != 0) else { return Ok(0) };
        let Some(base) = self.source_record(base_raw) else { return Ok(0) };
        if &base.sig != b"LVLI" {
            return Ok(0);
        }
        let mut candidates = Vec::new();
        self.lvli_candidates(&base, &mut BTreeSet::new(), 0, &mut candidates);
        if candidates.is_empty() {
            return Err("unresolved_lvli_base");
        }
        drop_nuked_candidates(&mut candidates);
        let replacement = prefer_default_candidate(&editor_id(&base), &candidates).unwrap_or_else(|| {
            let seed = ((rec.form_id as u64) << 32) ^ base_raw as u64;
            candidates[stable_index(seed, candidates.len())].0
        });
        if set_base_form_id(rec, replacement) { Ok(1) } else { Err("unresolved_lvli_base") }
    }

    fn rewrite_vmad(&self, data: &[u8]) -> Option<(Vec<u8>, usize)> {
        let masters = &self.source.masters;
        let mut payload = compact_vmad_payload_json(data, masters, &self.source.name, None)?;
        if build_vmad_bytes_from_payload(&payload, masters, &self.source.name)? != data {
            return None;
        }
        let changed = self.rewrite_vmad_form_ids(&mut payload);
        if changed == 0 {
            return None;
        }
        Some((build_vmad_bytes_from_payload(&payload, &self.target.masters, &self.target.name)?, changed))
    }

    fn rewrite_vmad_form_ids(&self, value: &mut serde_json::Value) -> usize {
        match value {
            serde_json::Value::Array(values) => values.iter_mut().map(|v| self.rewrite_vmad_form_ids(v)).sum(),
            serde_json::Value::Object(object) => {
                let mut changed = object.get_mut("FormID").is_some_and(|v| self.rewrite_vmad_form_id(v)) as usize;
                for (key, value) in object.iter_mut() {
                    if key != "FormID" {
                        changed += self.rewrite_vmad_form_ids(value);
                    }
                }
                changed
            }
            _ => 0,
        }
    }

    fn rewrite_vmad_form_id(&self, value: &mut serde_json::Value) -> bool {
        let Some(reference) = value.get("reference").and_then(serde_json::Value::as_object) else { return false };
        let Some(plugin) = reference.get("plugin").and_then(serde_json::Value::as_str) else { return false };
        let Some(object_id) =
            reference.get("object_id").and_then(serde_json::Value::as_str).and_then(|t| u32::from_str_radix(t.trim(), 16).ok())
        else {
            return false;
        };
        let object_id = object_id & 0x00FF_FFFF;
        let source_raw = if plugin.eq_ignore_ascii_case(&self.source.name) {
            (self.source.own_index() << 24) | object_id
        } else {
            match self.source.masters.iter().position(|m| m.eq_ignore_ascii_case(plugin)) {
                Some(index) => ((index as u32) << 24) | object_id,
                None => return false,
            }
        };
        let rewritten = self.map.get(&(plugin.to_ascii_lowercase(), object_id)).or_else(|| {
            if plugin.eq_ignore_ascii_case(&self.source.name) {
                Some(self.own_prefix | object_id)
            } else {
                self.target_raw_for(plugin, object_id)
            }
        });
        let Some(raw) = rewritten else { return false };
        // Also when the number stays the same: the payload is encoded against the target's names, which would turn a
        // Fallout 4 record the source shares into one of the output's own.
        *value = serde_json::json!({ "raw": format!("{raw:08X}") });
        raw != source_raw
    }

    /// Returns the refs rewritten plus the subrecords dropped.
    fn rewrite_local_refs(&self, rec: &mut Rec) -> usize {
        let mut changed = 0;
        let is_refr = &rec.sig == b"REFR";
        normalize_lod_header_flags(rec);
        if matches!(&rec.sig, b"REFR" | b"ACHR" | b"PGRE") {
            let before = rec.subs.len();
            rec.subs.retain(|s| &s.sig != b"XEZN" && !(is_refr && &s.sig == b"XRGD" && xrgd_is_empty(&s.data)));
            changed += before - rec.subs.len();
        }
        if is_refr {
            changed += strip_region_map_marker(rec);
        }
        for sub in &mut rec.subs {
            let sig = sub.sig;
            if &sig == b"VMAD" {
                if let Some((data, refs)) = self.rewrite_vmad(&sub.data) {
                    sub.data = data;
                    changed += refs;
                }
                continue;
            }
            if is_refr && &sig == b"TNAM" {
                if let Some(data) = remap_marker_tnam(&sub.data) {
                    sub.data = data;
                    changed += 1;
                }
                continue;
            }
            if matches!(&sig, b"XPRM" | b"XRDO") {
                if let Some(data) = normalize_enum_flag(&sig, &sub.data) {
                    sub.data = data;
                    changed += 1;
                }
                continue;
            }
            if &sig == b"XLRT" {
                if sub.data.is_empty() || sub.data.len() % 4 != 0 {
                    continue;
                }
                for offset in (0..sub.data.len()).step_by(4) {
                    changed += self.rewrite_at(&mut sub.data, offset, &[*b"LCRT"]) as usize;
                }
                continue;
            }
            let offsets: &[usize] = match &sig {
                b"XLKR" => &[0, 4],
                b"XLOC" => &[4],
                // struct:I,f,f,f,f,f,f,I,I: the door at 0 and the transition interior at 32 (28 is flags).
                b"XTEL" => &[0, 32],
                b"XPLK" => &[0],
                b"NAME" | b"XMSP" | b"XLYR" | b"XCZC" | b"XLCN" | b"XEZN" | b"XLRL" | b"XRFG" | b"XOWN" | b"XESP" | b"XPWR"
                | b"XAPR" | b"XEMI" | b"XATR" | b"XLIB" | b"XNDP" | b"XTNM" => &[0],
                _ => continue,
            };
            let fallback: &[Sig] = match &sig {
                b"XMSP" => &[*b"MSWP"],
                b"XLCN" => &[*b"LCTN"],
                b"XEZN" => &[*b"ECZN"],
                b"XLYR" => &[*b"LAYR"],
                b"XCZC" => &[*b"CELL"],
                b"XLOC" => &[*b"KEYM"],
                b"XPLK" => &[*b"REFR", *b"ACHR"],
                b"XEMI" => &[*b"LIGH", *b"REGN"],
                b"XATR" => &[
                    *b"REFR", *b"PGRE", *b"PHZD", *b"PMIS", *b"PARW", *b"PBAR", *b"PBEA", *b"PCON", *b"PFLA", *b"ACHR",
                ],
                b"XLIB" => &[*b"LVLI"],
                b"XNDP" => &[*b"NAVM"],
                b"XTNM" => &[*b"MESG"],
                _ => &[],
            };
            for offset in offsets {
                changed += self.rewrite_at(&mut sub.data, *offset, fallback) as usize;
            }
        }
        changed
    }

    fn missing_local_ref(&self, raw: u32) -> bool {
        raw != 0 && raw & 0xFF00_0000 == self.own_prefix && !self.existing.contains(&raw)
    }

    /// Drops subrecords naming an own target FormID that does not exist. XLKR/XAPR/XESP/XATR stay: a ref
    /// copied by the other projected stage only exists after it (Repair Placed-Child Refs drops them).
    fn drop_unresolved_local_refs(&self, rec: &mut Rec) -> usize {
        let before = rec.subs.len();
        rec.subs.retain(|s| match &s.sig {
            b"XRFG" | b"XMSP" | b"XCZC" | b"XLCN" | b"XEZN" | b"XEMI" | b"XLIB" | b"XNDP" | b"XTNM" => {
                !u32_at(&s.data, 0).is_some_and(|raw| self.missing_local_ref(raw))
            }
            b"XLRT" => {
                !(!s.data.is_empty()
                    && s.data.len() % 4 == 0
                    && s.data.chunks_exact(4).any(|c| self.missing_local_ref(u32::from_le_bytes(c.try_into().unwrap()))))
            }
            _ => true,
        });
        before - rec.subs.len()
    }

    /// Drops what the target schema rejects (unknown subrecords, payloads its codecs cannot hold) and puts
    /// the rest in target schema order: FO76 files store e.g. `XLOC` before `XTEL`, which FO4 reads out of order.
    fn filter_to_schema(&self, rec: &mut Rec) -> usize {
        let Some(schema) = &self.schema else { return 0 };
        let Some(spec) = schema_record_spec(schema, std::str::from_utf8(&rec.sig).unwrap_or("")) else { return 0 };
        if spec.subrecords.is_empty() {
            return 0;
        }
        let before = rec.subs.len();
        rec.subs.retain(|s| accepts(spec, s, self.target_fo4));
        let order: Vec<Sig> = spec.subrecords.iter().filter_map(|s| s.id.as_bytes().try_into().ok()).collect();
        conv_core::schema::reorder_subs(&order, &mut rec.subs);
        before - rec.subs.len()
    }

    fn has_valid_base(&self, rec: &Rec) -> bool {
        match base_form_id(rec) {
            None | Some(0) => false,
            Some(raw) if raw & 0xFF00_0000 != self.own_prefix => true,
            Some(raw) => self.base_form_id_is_valid(raw),
        }
    }

    /// Converts the source placed child `SourcePlugin:object_id` into the target. `Err` names why it is
    /// skipped.
    pub(crate) fn convert(&self, object_id: u32) -> Result<(Rec, Counts), &'static str> {
        let source_raw = (self.source.own_index() << 24) | object_id;
        let Some(sig) = self.source.sig(source_raw) else { return Err("missing_source_child") };
        if !is_placed(&sig) {
            return Err("not_placed_child");
        }
        let Some(mut rec) = self.source.read(source_raw) else { return Err("missing_source_record") };
        rec.form_id = self.child_form_id(object_id);
        let runtime_lvli = self.runtime_lvli(&rec);
        let mut counts = Counts::default();
        if runtime_lvli.is_none() {
            counts.leveled_bases_resolved = self.replace_lvli_base(&mut rec)?;
        }
        counts.mapped_form_refs = self.rewrite_local_refs(&mut rec);
        if let Some((dummy, lvli)) = runtime_lvli {
            if !set_base_form_id(&mut rec, dummy) {
                return Err("unresolved_lvli_base");
            }
            upsert_after_name(&mut rec, *b"XLIB", lvli);
            counts.leveled_bases_resolved = 1;
        }
        let local_dropped = self.drop_unresolved_local_refs(&mut rec);
        let primitive_dropped = drop_zero_extent_primitives(&mut rec);
        if self.fo76_to_fo4 && &rec.sig == b"REFR" {
            for sub in &mut rec.subs {
                if &sub.sig == b"XBSD" && sub.data.len() > 21 {
                    sub.data.truncate(21);
                }
                if &sub.sig == b"XPDD" && sub.data.len() == 12 {
                    sub.data.truncate(8);
                }
            }
        }
        if self.target_fo4 {
            rec.form_version = 131;
            rec.version_control = 0;
        }
        counts.schema_subrecords_dropped = local_dropped + primitive_dropped + self.filter_to_schema(&mut rec);
        if !self.has_valid_base(&rec) {
            return Err("missing_base");
        }
        apply_offset(&mut rec, self.offset);
        Ok((rec, counts))
    }

    /// Claims a target FormID for each child about to be copied: its own mapping, else its preserved id.
    /// Returns the children whose ids collide, which need a keyed id from the world ([`allocate_relocated`])
    /// and then [`Kernel::relocate`].
    pub(crate) fn reserve_children(&mut self, object_ids: impl IntoIterator<Item = u32>) -> Vec<u32> {
        let own = self.source.name.to_ascii_lowercase();
        let mut colliding = Vec::new();
        for object_id in object_ids {
            let key = (own.clone(), object_id);
            let mapped = self.map.get(&key).filter(|raw| raw & 0xFF00_0000 == self.own_prefix);
            if let Some(raw) = mapped
                && self.existing.insert(raw)
            {
                continue;
            }
            let preserved = self.own_prefix | object_id;
            if mapped.is_none() && self.existing.insert(preserved) {
                continue;
            }
            colliding.push(object_id);
        }
        colliding
    }

    pub(crate) fn relocate(&mut self, object_id: u32, local: u32) {
        self.map.insert((self.source.name.to_ascii_lowercase(), object_id), self.own_prefix | local);
        self.existing.insert(self.own_prefix | local);
    }

    pub(crate) fn convert_batch(&self, ids: &[u32], workers: usize) -> Vec<Result<(Rec, Counts), &'static str>> {
        use rayon::prelude::*;
        if ids.len() < PARALLEL_THRESHOLD || workers <= 1 {
            ids.iter().map(|id| self.convert(*id)).collect()
        } else {
            ids.par_iter().map(|id| self.convert(*id)).collect()
        }
    }

}

pub(crate) fn render(raw: u32, masters: &[String], own: &str) -> Option<String> {
    if raw == 0 {
        return None;
    }
    let index = raw >> 24;
    let name = if index == LOCAL_FORM_INDEX || index as usize == masters.len() { own } else { masters.get(index as usize)?.as_str() };
    Some(format!("{name}:{:06X}", raw & 0x00FF_FFFF))
}

fn base_form_id(rec: &Rec) -> Option<u32> {
    rec.first(b"NAME").and_then(|d| u32_at(d, 0))
}

fn set_base_form_id(rec: &mut Rec, raw: u32) -> bool {
    match rec.subs.iter_mut().find(|s| &s.sig == b"NAME" && s.data.len() >= 4) {
        Some(sub) => {
            sub.data[0..4].copy_from_slice(&raw.to_le_bytes());
            true
        }
        None => false,
    }
}

fn upsert_after_name(rec: &mut Rec, sig: Sig, raw: u32) {
    let data = raw.to_le_bytes().to_vec();
    if let Some(sub) = rec.subs.iter_mut().find(|s| s.sig == sig) {
        sub.data = data;
        return;
    }
    let at = rec.subs.iter().position(|s| &s.sig == b"NAME").map_or(0, |i| i + 1);
    rec.subs.insert(at, Sub { sig, data });
}

fn leveled_entries(rec: &Rec) -> Vec<u32> {
    rec.subs
        .iter()
        .filter(|s| &s.sig == b"LVLO")
        .flat_map(|s| match s.data.len() {
            4 => vec![u32::from_le_bytes(s.data[..4].try_into().unwrap())],
            n if n >= 12 && n % 12 == 0 => s.data.chunks_exact(12).map(|c| u32::from_le_bytes(c[4..8].try_into().unwrap())).collect(),
            _ => Vec::new(),
        })
        .filter(|raw| *raw != 0)
        .collect()
}

fn stable_index(seed: u64, len: usize) -> usize {
    let mut value = seed ^ 0x9E37_79B9_7F4A_7C15;
    value ^= value >> 30;
    value = value.wrapping_mul(0xBF58_476D_1CE4_E5B9);
    value ^= value >> 27;
    value = value.wrapping_mul(0x94D0_49BB_1331_11EB);
    value ^= value >> 31;
    (value as usize) % len
}

/// FO76 "Leveled Placed Item" lists hold a `UseLPI_<name>` default entry (the non-nuked placement);
/// the trailing number of the list name is not always carried onto it.
fn prefer_default_candidate(base_eid: &str, candidates: &[(u32, Option<String>)]) -> Option<u32> {
    if base_eid.is_empty() {
        return None;
    }
    let matching = |want: String| {
        candidates.iter().find_map(|(raw, eid)| eid.as_ref().filter(|e| e.to_ascii_lowercase() == want).map(|_| *raw))
    };
    if let Some(raw) = matching(format!("use{}", base_eid.to_ascii_lowercase())) {
        return Some(raw);
    }
    let unnumbered = base_eid.trim_end_matches(|c: char| c.is_ascii_digit());
    if unnumbered.len() == base_eid.len() {
        return None;
    }
    matching(format!("use{}", unnumbered.to_ascii_lowercase()))
}

/// FO76 nuke-zone variants (`FloraRad*`) never win while a normal-world entry exists.
fn drop_nuked_candidates(candidates: &mut Vec<(u32, Option<String>)>) {
    if candidates.len() < 2 {
        return;
    }
    let retained: Vec<_> = candidates
        .iter()
        .filter(|(_, eid)| !eid.as_deref().is_some_and(|e| e.to_ascii_lowercase().contains("florarad")))
        .cloned()
        .collect();
    if !retained.is_empty() && retained.len() < candidates.len() {
        *candidates = retained;
    }
}

/// FO76 `XPRM` cylinders (7) become boxes with the same bounds, which cover the disc; FO4 has no cylinder, and a
/// none primitive builds no 3D, so it never triggers and a script `Enable()` on it never returns. Type 6 has no
/// known shape and stays none. `XRDO` keeps only FO4's flag bit.
fn normalize_enum_flag(sig: &Sig, data: &[u8]) -> Option<Vec<u8>> {
    let (offset, normalize): (usize, fn(u32) -> u32) = match sig {
        b"XPRM" => (28, |v| match v {
            7 => 1,
            v if v > 5 => 0,
            v => v,
        }),
        b"XRDO" => (12, |v| v & 0x1),
        _ => return None,
    };
    let current = u32_at(data, offset)?;
    let normalized = normalize(current);
    if normalized == current {
        return None;
    }
    let mut out = data.to_vec();
    out[offset..offset + 4].copy_from_slice(&normalized.to_le_bytes());
    Some(out)
}

const XALG_NEVER_VISIBLE_DISTANT: u64 = 0x0000_0008;
const XALG_VISIBLE_DISTANT: u64 = 0x0000_0200;
const FLAG_LOD_RESPECTS_ENABLE_STATE: u32 = 0x0000_0100;
const FLAG_VISIBLE_WHEN_DISTANT: u32 = 0x0000_8000;
const FLAG_IS_FULL_LOD: u32 = 0x0001_0000;

fn normalize_lod_header_flags(rec: &mut Rec) {
    if &rec.sig != b"REFR" {
        return;
    }
    let xalg = rec.subs.iter().filter(|s| &s.sig == b"XALG").fold(0u64, |acc, s| {
        let mut bytes = [0u8; 8];
        let len = s.data.len().min(8);
        bytes[..len].copy_from_slice(&s.data[..len]);
        acc | u64::from_le_bytes(bytes)
    });
    let mut flags = rec.flags;
    if xalg & XALG_NEVER_VISIBLE_DISTANT != 0 {
        flags &= !FLAG_VISIBLE_WHEN_DISTANT;
    } else if xalg & XALG_VISIBLE_DISTANT != 0 {
        flags |= FLAG_VISIBLE_WHEN_DISTANT;
    }
    if flags & (FLAG_VISIBLE_WHEN_DISTANT | FLAG_IS_FULL_LOD) == 0 {
        flags &= !FLAG_LOD_RESPECTS_ENABLE_STATE;
    }
    rec.flags = flags;
}

/// FO76 map-marker `TNAM` is a uint16 type; FO4 wants `struct:B,B` with its own (name-aligned) enum.
fn remap_marker_tnam(data: &[u8]) -> Option<Vec<u8>> {
    let source = match data.len() {
        0 => return None,
        1 => data[0] as u16,
        _ => u16::from_le_bytes([data[0], data[1]]),
    };
    let fo4 = translate_marker_type_fo76_to_fo4(source);
    if data.len() == 2 && data[0] == fo4 && data[1] == 0 {
        return None;
    }
    Some(vec![fo4, 0])
}

fn strip_region_map_marker(rec: &mut Rec) -> usize {
    let marker = editor_id(rec).to_ascii_lowercase().starts_with("regionmapmarker")
        && rec.subs.iter().any(|s| matches!(&s.sig, b"XMRK" | b"FNAM" | b"TNAM"));
    if !marker {
        return 0;
    }
    let before = rec.subs.len();
    rec.subs.retain(|s| !matches!(&s.sig, b"XMRK" | b"FNAM" | b"FULL" | b"TNAM"));
    before - rec.subs.len()
}

/// An `XRGD` with no bone data (all-zero rows).
fn xrgd_is_empty(data: &[u8]) -> bool {
    const ROW: usize = 28;
    if data.is_empty() {
        return true;
    }
    data.len() % ROW == 0
        && data.chunks_exact(ROW).all(|row| {
            row[..4].iter().all(|b| *b == 0)
                && [4, 8, 12, 16, 20, 24].iter().all(|o| f32::from_le_bytes(row[*o..*o + 4].try_into().unwrap()) == 0.0)
        })
}

fn drop_zero_extent_primitives(rec: &mut Rec) -> usize {
    let zero = |d: &[u8]| d.len() >= 12 && (0..3).all(|i| f32::from_le_bytes(d[i * 4..i * 4 + 4].try_into().unwrap()) == 0.0);
    let before = rec.subs.len();
    rec.subs.retain(|s| &s.sig != b"XPRM" || !zero(&s.data));
    before - rec.subs.len()
}

fn accepts(spec: &SchemaRecordJson, sub: &Sub, fo4: bool) -> bool {
    let sig = std::str::from_utf8(&sub.sig).unwrap_or("");
    let mut candidates = spec.subrecords.iter().filter(|s| s.id == sig).peekable();
    if candidates.peek().is_none() {
        return false;
    }
    // FO4's codecs describe only these fields' fixed prefixes; deployed payloads keep their tails.
    if fo4 && spec.id == "REFR" && matches!((&sub.sig, sub.data.len()), (b"XLOC", 16) | (b"XPLK", 8)) {
        return true;
    }
    candidates.any(|s| {
        if matches!(s.id.as_str(), "VMAD" | "NVNM") {
            return true;
        }
        match s.codec.as_deref() {
            None => true,
            Some("empty") => sub.data.is_empty(),
            Some(codec) => codec_accepts_payload_length(codec, sub.data.len()) != Some(false),
        }
    })
}

fn apply_offset(rec: &mut Rec, offset: [f32; 3]) {
    if !is_placed(&rec.sig) {
        return;
    }
    for sub in rec.subs.iter_mut().filter(|s| &s.sig == b"DATA" && s.data.len() >= 24) {
        for (i, delta) in offset.iter().enumerate() {
            let value = f32::from_le_bytes(sub.data[i * 4..i * 4 + 4].try_into().unwrap()) + delta;
            sub.data[i * 4..i * 4 + 4].copy_from_slice(&value.to_le_bytes());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn leveled_candidates_prefer_the_default_and_avoid_nuke_variants() {
        let c = |raw, eid: &str| (raw, Some(eid.to_string()));
        let candidates = [c(1, "FloraRadGeigerBlossom01"), c(2, "UseLPI_FloraSootFlower01_Harvested"), c(3, "UseLPI_FloraSootFlower01")];
        assert_eq!(prefer_default_candidate("LPI_FloraSootFlower01", &candidates), Some(3));
        assert_eq!(prefer_default_candidate("", &candidates), None);
        assert_eq!(prefer_default_candidate("LPI_FloraRhododendron01", &[c(4, "UseLPI_FloraRhododendron")]), Some(4));
        let mut mixed = vec![c(5, "FloraRadRhododendron01"), c(4, "UseLPI_FloraRhododendron")];
        drop_nuked_candidates(&mut mixed);
        assert_eq!(mixed, [c(4, "UseLPI_FloraRhododendron")]);
        let all_nuked = vec![c(1, "FloraRadA"), c(2, "FloraRadB")];
        let mut kept = all_nuked.clone();
        drop_nuked_candidates(&mut kept);
        assert_eq!(kept, all_nuked);
    }

    /// Colliding children take `REFR.relocated|source FormKey` ids: a second run repeats them, and a colliding
    /// child ahead of them (another source record) moves none once the registry holds them.
    #[test]
    fn relocated_children_keep_their_keyed_ids() {
        use conv_core::converter_ids::{ConverterIds, Registry};
        use conv_core::mapper::MapperTable;
        let relocate = |registry: Registry, ids: &[u32]| {
            let target = Plugin::from_records("Out.esm", &["Fallout4.esm"], &[]).unwrap();
            let table = MapperTable { next_object_id: registry.cursor_start("Out.esm"), floor: 0x800, ..MapperTable::default() };
            let mut world = World::new(target, Vec::new(), None).with_mapper(&table).with_converter_ids(ConverterIds::new(Arc::new(registry)));
            let (relocated, failure) = allocate_relocated(&mut world, "SeventySix.esm", ids);
            assert!(failure.is_none());
            (relocated, world.into_output().converter_ids)
        };
        let (first, entries) = relocate(Registry::default(), &[0x10, 0x20]);
        assert_eq!(relocate(Registry::default(), &[0x10, 0x20]).0, first);
        let (again, _) = relocate(Registry::from_entries(entries).unwrap(), &[0x05, 0x10, 0x20]);
        assert_eq!(&again[1..], &first[..], "a new colliding child ahead moves none of the others");
    }

    #[test]
    fn a_script_reference_to_a_shared_fallout_4_record_survives_its_neighbours_rewrite() {
        use conv_codecs::vmad::{Object, Property, Script, Tail, Value, Vmad};
        use conv_codecs::{Codec, Game};
        let vmad = |keyword: u32, card: u32| {
            let property = |name: &[u8], form_id| Property { name: name.to_vec(), flags: 1, value: Value::Object(Object { form_id, alias: -1, unused: 0 }) };
            let properties = vec![property(b"myLinkedRefToActivate", keyword), property(b"idCard", card)];
            let scripts = vec![Script { name: b"IDCardReaderScript".to_vec(), flags: 1, properties }];
            Vmad { game: Game::Fo4, version: 6, object_format: 2, scripts, tail: Tail::None }.encode()
        };
        let key = |plugin: &str, local| (plugin.to_string(), local);
        let table = conv_core::mapper::MapperTable {
            map: vec![
                (key("SeventySix.esm", 0x05_D5E6), key("Fallout4.esm", 0x05_D5E6)),
                (key("SeventySix.esm", 0x27_E58A), key("SeventySix.esm", 0x27_E58A)),
            ],
            ..Default::default()
        };
        let source = Plugin::from_records("SeventySix.esm", &[], &[]).unwrap();
        let target = Plugin::from_records("SeventySix.esm", &["Fallout4.esm"], &[]).unwrap();
        let world = World::new(target, Vec::new(), None).with_mapper(&table);
        let kernel = Kernel::new(&world, &source, "fo4", true, [0.0; 3]);
        let (rewritten, count) = kernel.rewrite_vmad(&vmad(0x05_D5E6, 0x27_E58A)).unwrap();
        assert_eq!((rewritten, count), (vmad(0x05_D5E6, 0x0127_E58A), 1));
        assert!(kernel.rewrite_vmad(&vmad(0x05_D5E6, 0)).is_none());
    }

    #[test]
    fn the_same_object_id_in_two_plugins_relocates_to_two_ids() {
        let target = Plugin::from_records("Out.esm", &["Fallout4.esm"], &[]).unwrap();
        let table = conv_core::mapper::MapperTable { next_object_id: conv_core::converter_ids::CEILING, floor: 0x800, ..Default::default() };
        let mut world = World::new(target, Vec::new(), None).with_mapper(&table);
        let first = allocate_relocated(&mut world, "SeventySix.esm", &[0x10]).0;
        let second = allocate_relocated(&mut world, "Other.esm", &[0x10]).0;
        assert_ne!(first[0].1, second[0].1);
    }
}

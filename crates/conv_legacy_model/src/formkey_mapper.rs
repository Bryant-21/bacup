//! `FormKeyMapper`: translates source-game FormKeys to target-game FormKeys by one of three strategies:
//! - **vanilla_remap**: an EditorID match exists in the target masters, so reuse it.
//! - **source_id_preserved**: no vanilla match, but the local object id is still free, so keep it.
//! - **new_allocation**: take the next object id under the output plugin.
//!
//! The EID index is caller-supplied as `(eid_sym, FormKey, SigCode)` tuples, so tests don't need real plugin handles.

use conv_core::converter_ids::{ConverterIds, ConverterKey, Cursor, Registry, RegistryEntry, form};
use rustc_hash::{FxHashMap, FxHashSet};
use std::sync::Arc;

use crate::ids::{FormKey, SigCode};
use crate::record::{FieldValue, Record};
use crate::sym::{StringInterner, Sym};

/// How the mapper behaves when a FormKey reference in a record has no mapping.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub enum ResolutionMode {
    /// Leave unmapped FormKeys as-is and continue (default). The end-of-run fixup pass replaces any resolved later.
    #[default]
    DeferAndFixup,
    /// Return `Err(MapperError::UnmappedFormKey)` immediately.
    Strict,
    /// Replace unmapped FormKeys with a null FormKey and push a warning Sym.
    NullAndWarn,
}

#[derive(Clone, Default)]
pub struct MapperOptions {
    pub output_plugin_name: String,
    pub source_plugin_name: String,
    /// Source plugin master filenames in on-disk master-index order.
    pub source_master_names: Vec<String>,
    /// Target plugin master filenames in on-disk master-index order.
    pub target_master_names: Vec<String>,
    pub use_base_game_assets: bool,
    pub vanilla_remap_blocked_signatures: Vec<String>,
    pub vanilla_remap_blocked_source_form_keys: FxHashSet<FormKey>,
    /// Signatures that remap to a vanilla record by EditorID only when the
    /// object id matches as well; a namesake at another id stays source-owned.
    pub shared_dna_remap_signatures: Vec<String>,
    pub preserve_source_ids: bool,
    /// Lowest object id a fresh record may take, right above the source's highest id. Fresh ids come top-down from the
    /// converter id window ([`conv_core::converter_ids`]) and never go below it.
    pub generated_object_id_floor: u32,
    pub resolution_mode: ResolutionMode,
}

impl MapperOptions {
    /// Whether a source record of `plugin` keeps its object id: only the source plugin's and its masters'
    /// records do (a synthetic key never does), and with the output named like a source master (the Oblivion
    /// winning snapshot) only that namespace does, as in `conv_translate`'s mapper.
    pub fn preserves(&self, plugin: &str) -> bool {
        let output = &self.output_plugin_name;
        self.moves(plugin)
            && (plugin.eq_ignore_ascii_case(output) || !self.source_master_names.iter().any(|m| m.eq_ignore_ascii_case(output)))
    }

    /// Whether a source record of `plugin` that does not keep its object id ([`Self::preserves`]) keeps the one its
    /// key `moved|<source form>` holds: any record of the source plugin or its masters does.
    pub fn moves(&self, plugin: &str) -> bool {
        self.preserve_source_ids
            && !plugin.is_empty()
            && (plugin.eq_ignore_ascii_case(&self.source_plugin_name)
                || self.source_master_names.iter().any(|m| m.eq_ignore_ascii_case(plugin)))
    }

    /// The plugins whose records keep their object id ([`Self::preserves`]), for a rule world's table.
    pub fn preserved_plugins(&self) -> Vec<String> {
        std::iter::once(&self.source_plugin_name)
            .chain(&self.source_master_names)
            .filter(|plugin| self.preserves(plugin))
            .cloned()
            .collect()
    }

    /// The source plugins whose records keep a keyed id instead ([`Self::moves`]), for a rule world's table.
    pub fn moved_plugins(&self) -> Vec<String> {
        std::iter::once(&self.source_plugin_name)
            .chain(&self.source_master_names)
            .filter(|plugin| self.moves(plugin) && !self.preserves(plugin))
            .cloned()
            .collect()
    }

    pub fn source_form_key_for_raw_formid(
        &self,
        raw: u32,
        interner: &StringInterner,
    ) -> Option<FormKey> {
        if raw == 0 {
            return None;
        }
        let object_id = raw & 0x00FF_FFFF;
        let index = ((raw >> 24) & 0xFF) as usize;
        let plugin_name = if index < self.source_master_names.len() {
            self.source_master_names[index].as_str()
        } else if index == self.source_master_names.len() && !self.source_plugin_name.is_empty() {
            self.source_plugin_name.as_str()
        } else {
            return None;
        };
        Some(FormKey {
            local: object_id,
            plugin: interner.intern(plugin_name),
        })
    }
}

/// Errors emitted by `FormKeyMapper::rewrite_record`.
#[derive(Debug)]
pub enum MapperError {
    UnmappedFormKey(FormKey),
}

impl std::fmt::Display for MapperError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnmappedFormKey(fk) => write!(f, "unmapped FormKey: local=0x{:06X}", fk.local),
        }
    }
}

impl std::error::Error for MapperError {}

#[derive(Debug, Default)]
pub struct RewriteRecordReport {
    pub unresolved_form_keys: FxHashSet<FormKey>,
}

pub const FIRST_ALLOCATION_ID: u32 = 0x0000_0800;
const MAX_LOCAL_OBJECT_ID: u32 = 0x00FF_FFFF;

/// Object-id floor for the synthetic source ids of ESS placed-actor specialization clones, drawn from
/// `MapperState::ess_clone_next_local`.
pub const ESS_CLONE_SYNTH_FLOOR: u32 = 0x00F0_0000;

pub fn allows_editor_id_vanilla_remap(sig: SigCode) -> bool {
    // Package templates are ABI-like: instances store positional inputs that
    // must match the referenced template definition. Form lists are themselves
    // content: a shared EditorID does not mean their members are equivalent.
    !matches!(sig.as_str(), "PACK" | "FLST")
}

/// Signatures `allows_editor_id_vanilla_remap` bars from name-only remapping but that may still remap when the
/// vanilla record is provably the same record (see `is_shared_dna_vanilla_match`).
///
/// `FLST` is deliberately absent. FO76 inherits Bethesda's form lists and appends its own members:
/// `DefaultMasterPackageList` carries the FO76-only `AttackScentAttractorMeat` and `DefaultEncounterWaveTravel`,
/// so remapping the list onto FO4's copy would drop them.
fn is_shared_dna_remap_candidate(sig: SigCode) -> bool {
    matches!(sig.as_str(), "PACK")
}

/// True when a vanilla EditorID hit is the same record, not a namesake: FO76 shares FO4's object-id space, so a
/// matching object id and EditorID means FO76 inherited the record from Fallout 4.
///
/// That makes redirecting a `PACK` safe. A clone would keep FO4's package template but carry FO76's input list,
/// giving a 52-input template 48 inputs (the ABI mismatch `allows_editor_id_vanilla_remap` guards against).
fn is_shared_dna_vanilla_match(source: FormKey, target: FormKey) -> bool {
    source.local & 0x00FF_FFFF == target.local & 0x00FF_FFFF
}

pub fn requires_shared_dna_for_remap(
    shared_dna_remap_signatures: &[String],
    sig: SigCode,
) -> bool {
    shared_dna_remap_signatures
        .iter()
        .any(|shared| shared.eq_ignore_ascii_case(sig.as_str()))
}

fn is_vanilla_default_package_list(sig: SigCode, editor_id: &str) -> bool {
    sig.as_str() == "FLST"
        && (editor_id.eq_ignore_ascii_case("DefaultCombatMasterPackageList")
            || editor_id.eq_ignore_ascii_case("DefaultMasterPackageList"))
}

fn always_editor_id_vanilla_remap(sig: SigCode) -> bool {
    matches!(sig.as_str(), "LAYR")
}

pub fn is_static_marker_editor_id(sig: SigCode, editor_id: &str) -> bool {
    matches!(sig.as_str(), "STAT" | "SCOL" | "MSTT")
        && editor_id.to_ascii_lowercase().contains("marker")
}

/// Markers are engine placement furniture: the target game must supply them or its AI and placement systems never
/// see the marker they key on (FO4's packages consume `PatrolIdleMarker`, placed 267 times in Skyrim's worldspace
/// alone). They ride signatures that are otherwise blocked wholesale for world objects, so the block list exempts
/// them by name.
///
/// Weaker than `is_static_marker_editor_id`, which also waives the `use_base_game_assets` gate: a run that reuses no
/// base-game records still reuses none.
pub fn is_placement_marker_editor_id(sig: SigCode, editor_id: &str) -> bool {
    matches!(
        sig.as_str(),
        "ACTI" | "CONT" | "DOOR" | "IDLM" | "STAT" | "SCOL" | "MSTT"
    ) && editor_id.to_ascii_lowercase().contains("marker")
}

/// Records the engine owns at a fixed object id in every Bethesda game, so a cross-game EditorID match is identity
/// rather than coincidence. `Player` is `000007` in Skyrim and Fallout 4 alike; a source-owned copy would leave every
/// converted alias, condition and package targeting an NPC that is not the player.
///
/// Membership needs the id to be fixed across games, not a name that reads like engine furniture.
pub fn is_engine_identity_editor_id(sig: SigCode, editor_id: &str) -> bool {
    sig.as_str() == "NPC_" && editor_id.eq_ignore_ascii_case("Player")
}

pub fn mapper_allows_editor_id_vanilla_remap(
    options: &MapperOptions,
    sig: SigCode,
    editor_id: Option<&str>,
) -> bool {
    if !allows_editor_id_vanilla_remap(sig) {
        return false;
    }
    if editor_id.is_some_and(|eid| {
        is_placement_marker_editor_id(sig, eid)
            || is_engine_identity_editor_id(sig, eid)
            || conv_core::is_legacy_fo4_reused_chem(sig.as_str().as_bytes(), eid)
    }) {
        return true;
    }
    !options
        .vanilla_remap_blocked_signatures
        .iter()
        .any(|blocked| blocked.eq_ignore_ascii_case(sig.as_str()))
}

/// Owned state for a `FormKeyMapper`; mappings survive across records and across translate and fixup phases.
/// Construct once, then create short-lived `FormKeyMapper::from_state(state, interner)` views per record or pass.
#[derive(Clone)]
pub struct MapperState {
    pub source_to_target: FxHashMap<FormKey, FormKey>,
    pub target_eid_index: FxHashMap<Sym, Vec<(FormKey, SigCode)>>,
    pub options: MapperOptions,
    /// The converter id window's cursor: fresh FormKeys take the highest free
    /// object-id at or below it.
    pub next_object_id: u32,
    pub used_object_ids: rustc_hash::FxHashSet<u32>,
    /// Object ids a later phase will graft into the output. Fresh allocations must avoid them, but source records may
    /// still preserve the same id so the graft can recognize and skip an existing record.
    pub reserved_generated_object_ids: rustc_hash::FxHashSet<u32>,
    /// Object-ids allocated for a later record batch but not committed yet.
    /// Leases block both fresh allocation and source-id preservation.
    pub leased_object_ids: rustc_hash::FxHashSet<u32>,
    /// Registry of ESS placed-actor specialization clones keyed by `(base_local, branch_target_local)`: each pair maps to
    /// exactly one clone, across repeated post-copy repair passes, so an actor is never repointed to a clone made for
    /// another base object. `ess_clone_next_local` is the shared monotonic synthetic source counter for those clones.
    pub ess_clone_registry: FxHashMap<(u32, u32), FormKey>,
    pub ess_clone_next_local: u32,
    /// Keyed allocations into the output plugin: its shipped registry plus every
    /// key the run resolved.
    pub converter_ids: ConverterIds,
}

impl MapperState {
    pub fn new(
        eid_iter: impl IntoIterator<Item = (Sym, FormKey, SigCode)>,
        options: MapperOptions,
    ) -> Self {
        let mut target_eid_index: FxHashMap<Sym, Vec<(FormKey, SigCode)>> = FxHashMap::default();
        for (eid, fk, sig) in eid_iter {
            target_eid_index.entry(eid).or_default().push((fk, sig));
        }
        let registry = Registry::shipped(&options.output_plugin_name);
        MapperState {
            source_to_target: FxHashMap::default(),
            target_eid_index,
            next_object_id: registry.cursor_start(&options.output_plugin_name),
            converter_ids: ConverterIds::new(registry),
            options,
            used_object_ids: rustc_hash::FxHashSet::default(),
            reserved_generated_object_ids: rustc_hash::FxHashSet::default(),
            leased_object_ids: rustc_hash::FxHashSet::default(),
            ess_clone_registry: FxHashMap::default(),
            ess_clone_next_local: ESS_CLONE_SYNTH_FLOOR,
        }
    }

    pub fn floor(&self) -> u32 {
        let floor = self.options.generated_object_id_floor;
        if floor <= MAX_LOCAL_OBJECT_ID { floor.max(FIRST_ALLOCATION_ID) } else { FIRST_ALLOCATION_ID }
    }

    /// The state rules read, by plugin name (the stage-tap sidecar and the rule world's input).
    /// Leaves out the master EID index and the ESS clone registry, which no ported rule reads.
    pub fn to_table(&self, interner: &StringInterner) -> conv_core::mapper::MapperTable {
        let name = |fk: &FormKey| interner.resolve(fk.plugin).unwrap_or_default().to_string();
        conv_core::mapper::MapperTable {
            map: self
                .source_to_target
                .iter()
                .map(|(s, t)| ((name(s), s.local), (name(t), t.local)))
                .collect(),
            next_object_id: self.next_object_id,
            floor: self.floor(),
            used: self.used_object_ids.iter().copied().collect(),
            reserved: self.reserved_generated_object_ids.iter().copied().collect(),
            leased: self.leased_object_ids.iter().copied().collect(),
            preserve_source_ids: self.options.preserve_source_ids,
            source_plugins: self.options.preserved_plugins(),
            moved_plugins: self.options.moved_plugins(),
        }
    }

    pub fn load_table(&mut self, table: &conv_core::mapper::MapperTable, interner: &StringInterner) {
        let key = |(plugin, local): &(String, u32)| FormKey { local: *local, plugin: interner.intern(plugin) };
        self.source_to_target.extend(table.map.iter().map(|(s, t)| (key(s), key(t))));
        self.next_object_id = table.next_object_id;
        self.used_object_ids.extend(&table.used);
        self.reserved_generated_object_ids.extend(&table.reserved);
        self.leased_object_ids.extend(&table.leased);
    }

    /// Marks object ids a rule world allocated as used and moves the window's cursor below them.
    pub fn claim_allocated(&mut self, allocated: &[u32], next_object_id: u32) {
        self.used_object_ids.extend(allocated);
        self.next_object_id = self.next_object_id.min(next_object_id);
    }

    /// Takes over the keys an allocator resolved on a copy of this state (a creature preparation) and claims
    /// their ids, so no later fresh id takes one even when the record the key made is never written.
    pub fn absorb_converter_ids(&mut self, entries: &[RegistryEntry]) -> Result<(), String> {
        self.converter_ids.absorb(entries.iter().cloned())?;
        for entry in entries.iter().filter(|entry| entry.plugin.eq_ignore_ascii_case(&self.options.output_plugin_name)) {
            self.used_object_ids.insert(entry.object_id);
            if self.converter_ids.registry().get(&entry.key).is_none() {
                self.next_object_id = self.next_object_id.min(entry.object_id.saturating_sub(1));
            }
        }
        Ok(())
    }
}

/// Maps source-game `FormKey`s to target-game `FormKey`s. `new` owns a fresh `MapperState`; `from_state` borrows the
/// run's long-lived state so mappings persist across records and phases.
pub struct FormKeyMapper<'a> {
    pub interner: &'a StringInterner,
    state: StateRef<'a>,
    /// Emit-time overlay: reads fall back to this frozen base on a scratch miss;
    /// writes stay in `state`. Avoids cloning the multi-million-entry maps per
    /// record.
    base: Option<&'a MapperState>,
}

enum StateRef<'a> {
    Borrowed(&'a mut MapperState),
    Owned(Box<MapperState>),
}

/// Read-only snapshot of mapper lookup tables for parallel decide phases.
#[derive(Clone)]
pub struct MapperSnapshot {
    source_to_target: Arc<FxHashMap<FormKey, FormKey>>,
    target_eid_index: Arc<FxHashMap<Sym, Vec<(FormKey, SigCode)>>>,
}

impl MapperSnapshot {
    pub fn lookup(&self, source: FormKey) -> Option<FormKey> {
        self.source_to_target.get(&source).copied()
    }

    pub fn find_target_for_eid_sig(&self, eid: Sym, sig: SigCode) -> Option<FormKey> {
        self.target_eid_index
            .get(&eid)?
            .iter()
            .find(|(_, candidate_sig)| *candidate_sig == sig)
            .map(|(fk, _)| *fk)
    }
}

/// Two-level read view over the source→target map for `walk_field_value`: scratch first, then the frozen overlay
/// base (`None` outside overlay mode).
#[derive(Clone, Copy)]
pub struct MapView<'m> {
    primary: &'m FxHashMap<FormKey, FormKey>,
    base: Option<&'m FxHashMap<FormKey, FormKey>>,
}

impl<'m> MapView<'m> {
    pub fn get(&self, k: &FormKey) -> Option<FormKey> {
        self.primary
            .get(k)
            .copied()
            .or_else(|| self.base.and_then(|b| b.get(k).copied()))
    }
}

impl<'a> StateRef<'a> {
    fn as_mut(&mut self) -> &mut MapperState {
        match self {
            StateRef::Borrowed(s) => s,
            StateRef::Owned(b) => b.as_mut(),
        }
    }

    fn as_ref(&self) -> &MapperState {
        match self {
            StateRef::Borrowed(s) => s,
            StateRef::Owned(b) => b.as_ref(),
        }
    }
}

impl<'a> FormKeyMapper<'a> {
    pub fn new(
        eid_iter: impl IntoIterator<Item = (Sym, FormKey, SigCode)>,
        options: MapperOptions,
        interner: &'a StringInterner,
    ) -> Self {
        let state = MapperState::new(eid_iter, options);
        FormKeyMapper {
            interner,
            state: StateRef::Owned(Box::new(state)),
            base: None,
        }
    }

    /// A view over an existing `MapperState`; its mappings persist after the view is dropped.
    pub fn from_state(state: &'a mut MapperState, interner: &'a StringInterner) -> Self {
        FormKeyMapper {
            interner,
            state: StateRef::Borrowed(state),
            base: None,
        }
    }

    /// Empty scratch carrying only the cheap template fields. Reads of the big
    /// maps go through the base; this exists so `st()` writes have a home.
    pub fn overlay_scratch(base: &MapperState) -> MapperState {
        MapperState {
            source_to_target: FxHashMap::default(),
            target_eid_index: FxHashMap::default(),
            options: base.options.clone(),
            next_object_id: base.next_object_id,
            used_object_ids: rustc_hash::FxHashSet::default(),
            reserved_generated_object_ids: rustc_hash::FxHashSet::default(),
            leased_object_ids: rustc_hash::FxHashSet::default(),
            ess_clone_registry: base.ess_clone_registry.clone(),
            ess_clone_next_local: base.ess_clone_next_local,
            converter_ids: base.converter_ids.clone(),
        }
    }

    /// Reads check `scratch` first, then the frozen `base`; writes go to `scratch`. Same result as
    /// `from_state(&mut base.clone(), ...)` with the clone discarded.
    pub fn from_state_overlay(
        base: &'a MapperState,
        scratch: &'a mut MapperState,
        interner: &'a StringInterner,
    ) -> Self {
        FormKeyMapper {
            interner,
            state: StateRef::Borrowed(scratch),
            base: Some(base),
        }
    }

    fn st(&mut self) -> &mut MapperState {
        self.state.as_mut()
    }

    /// The backing state (not the overlay base).
    pub fn state(&self) -> &MapperState {
        self.state.as_ref()
    }

    pub fn state_mut(&mut self) -> &mut MapperState {
        self.state.as_mut()
    }

    fn map_get(&self, source: &FormKey) -> Option<FormKey> {
        self.state
            .as_ref()
            .source_to_target
            .get(source)
            .copied()
            .or_else(|| {
                self.base
                    .and_then(|b| b.source_to_target.get(source).copied())
            })
    }

    fn used_contains(&self, id: u32) -> bool {
        self.state.as_ref().used_object_ids.contains(&id)
            || self.base.is_some_and(|b| b.used_object_ids.contains(&id))
    }

    fn generated_reserved_contains(&self, id: u32) -> bool {
        self.state
            .as_ref()
            .reserved_generated_object_ids
            .contains(&id)
            || self
                .base
                .is_some_and(|b| b.reserved_generated_object_ids.contains(&id))
    }

    fn leased_contains(&self, id: u32) -> bool {
        self.state.as_ref().leased_object_ids.contains(&id)
            || self.base.is_some_and(|b| b.leased_object_ids.contains(&id))
    }

    fn eid_matches(&self, eid: Sym, sig: SigCode) -> Option<FormKey> {
        let find = |st: &MapperState| {
            st.target_eid_index
                .get(&eid)
                .and_then(|m| m.iter().find(|(_, s)| *s == sig).map(|(fk, _)| *fk))
        };
        find(self.state.as_ref()).or_else(|| self.base.and_then(find))
    }

    pub fn output_plugin_sym(&mut self) -> Sym {
        let name = self.st().options.output_plugin_name.clone();
        self.interner.intern(&name)
    }

    fn allocate_local(&mut self) -> Result<u32, String> {
        let next = self.take_fresh().ok_or("converter id window exhausted: fresh ids reached the source's highest id")?;
        self.st().used_object_ids.insert(next);
        Ok(next)
    }

    fn take_fresh(&mut self) -> Option<u32> {
        let state = self.state.as_ref();
        let mut cursor = Cursor::new(state.next_object_id, state.floor());
        let next = cursor.take(|id| self.used_contains(id) || self.generated_reserved_contains(id) || self.leased_contains(id));
        self.st().next_object_id = cursor.next;
        next
    }

    pub fn add_mapping(&mut self, source: FormKey, target: FormKey) {
        debug_assert!(
            self.base.is_none(),
            "add_mapping not supported in overlay mode"
        );
        let obj = target.local;
        let plugin_name = self.st().options.output_plugin_name.to_ascii_lowercase();
        if let Some(target_plugin) = self.interner.resolve(target.plugin) {
            if target_plugin.to_ascii_lowercase() == plugin_name {
                self.st().used_object_ids.insert(obj);
            }
        }
        self.st().source_to_target.insert(source, target);
    }

    /// Marks output-plugin object ids as claimed without recording a mapping, so `allocate_or_resolve` cannot preserve
    /// a source id the target already occupies.
    pub fn reserve_object_ids(&mut self, ids: impl IntoIterator<Item = u32>) {
        debug_assert!(
            self.base.is_none(),
            "reserve_object_ids not supported in overlay mode"
        );
        let st = self.st();
        st.used_object_ids.extend(ids);
    }

    /// Keep future graft object-ids out of the shared fresh-allocation path
    /// without blocking an identity-preserved source record from using its own id.
    pub fn reserve_generated_object_ids(&mut self, ids: impl IntoIterator<Item = u32>) {
        debug_assert!(
            self.base.is_none(),
            "reserve_generated_object_ids not supported in overlay mode"
        );
        self.st().reserved_generated_object_ids.extend(ids);
    }

    pub fn lease_allocated_object_ids(
        &mut self,
        ids: impl IntoIterator<Item = u32>,
    ) -> Result<(), u32> {
        debug_assert!(
            self.base.is_none(),
            "lease_allocated_object_ids not supported in overlay mode"
        );
        let ids = ids.into_iter().collect::<Vec<_>>();
        let mut unique = rustc_hash::FxHashSet::default();
        if let Some(id) = ids.iter().copied().find(|id| {
            *id == 0
                || !unique.insert(*id)
                || !self.state.as_ref().used_object_ids.contains(id)
                || self
                    .state
                    .as_ref()
                    .reserved_generated_object_ids
                    .contains(id)
                || self.state.as_ref().leased_object_ids.contains(id)
        }) {
            return Err(id);
        }
        let state = self.st();
        for id in ids {
            state.used_object_ids.remove(&id);
            state.reserved_generated_object_ids.insert(id);
            state.leased_object_ids.insert(id);
        }
        Ok(())
    }

    pub fn allocate_generated(&mut self) -> FormKey {
        FormKey {
            local: self.allocate_local().unwrap_or_else(|error| panic!("{error}")),
            plugin: self.output_plugin_sym(),
        }
    }

    /// A converter-made record's FormKey by its stable `key` ([`conv_core::converter_ids`]): the existing
    /// mapping of `source` (the record's synthetic source key), else the id the key resolved to earlier in the
    /// run, else its registry id, else a fresh id from the window. Maps `source` to it.
    pub fn allocate_keyed(&mut self, source: FormKey, key: &ConverterKey) -> Result<FormKey, String> {
        debug_assert!(self.base.is_none(), "allocate_keyed not supported in overlay mode");
        if let Some(existing) = self.map_get(&source) {
            return Ok(existing);
        }
        let local = self.keyed_local(key)?;
        let target = FormKey { local, plugin: self.output_plugin_sym() };
        self.st().source_to_target.insert(source, target);
        Ok(target)
    }

    /// The object id `key` holds in the output plugin: the one it took earlier in the run, else its registry id, else
    /// a fresh one from the window. Claims it.
    fn keyed_local(&mut self, key: &ConverterKey) -> Result<u32, String> {
        let plugin = self.st().options.output_plugin_name.clone();
        let mut ids = std::mem::take(&mut self.st().converter_ids);
        let state = self.state.as_ref();
        let taken = |id: u32| self.used_contains(id) || self.generated_reserved_contains(id) || self.leased_contains(id);
        let mut cursor = Cursor::new(state.next_object_id, state.floor());
        let resolved = ids.resolve(key, &plugin, taken, || cursor.take(taken));
        let st = self.st();
        st.converter_ids = ids;
        st.next_object_id = cursor.next;
        let local = resolved?;
        st.used_object_ids.insert(local);
        Ok(local)
    }

    /// The output record `key` resolved to in this run ([`Self::allocate_keyed`]).
    pub fn keyed(&self, key: &ConverterKey) -> Option<FormKey> {
        let state = self.state.as_ref();
        let entry = state.converter_ids.get(key)?;
        Some(FormKey { local: entry.object_id, plugin: self.interner.intern(&state.options.output_plugin_name) })
    }

    pub fn ess_clone_lookup(&self, key: (u32, u32)) -> Option<FormKey> {
        self.state
            .as_ref()
            .ess_clone_registry
            .get(&key)
            .copied()
            .or_else(|| {
                self.base
                    .and_then(|b| b.ess_clone_registry.get(&key).copied())
            })
    }

    /// Reserves the next synthetic source object id for a fresh ESS clone. Monotonic and persistent across passes, so two
    /// passes never share a synthetic source key (`allocate_or_resolve` would memoize it into one shared clone target).
    pub fn ess_clone_next_source_local(&mut self) -> u32 {
        let st = self.st();
        let local = st.ess_clone_next_local;
        st.ess_clone_next_local = local.saturating_add(1);
        local
    }

    pub fn ess_clone_register(&mut self, key: (u32, u32), clone: FormKey) {
        self.st().ess_clone_registry.insert(key, clone);
    }

    /// Resolves or allocates a target FormKey for `source`. An existing mapping is returned unchanged. Otherwise the order
    /// is: a vanilla record with the same EditorID and signature (subject to the remap gates above), the source object id
    /// when `preserve_source_ids` is set and the id is free and at least `FIRST_ALLOCATION_ID`, the id the key
    /// `moved|<source form>` holds, then the next free object id.
    pub fn allocate_or_resolve(
        &mut self,
        source: FormKey,
        eid: Option<Sym>,
        sig: SigCode,
    ) -> FormKey {
        self.try_allocate_or_resolve(source, eid, sig).unwrap_or_else(|error| panic!("{error}"))
    }

    /// [`Self::allocate_or_resolve`] that returns, instead of panicking, a full window or a `moved` key whose registry
    /// id another record holds.
    pub fn try_allocate_or_resolve(&mut self, source: FormKey, eid: Option<Sym>, sig: SigCode) -> Result<FormKey, String> {
        if let Some(existing) = self.map_get(&source) {
            trace_0247c1_resolution(self.interner, "preexisting", source, existing, sig);
            return Ok(existing);
        }

        if let Some(target_fk) = eid.and_then(|eid_sym| self.vanilla_remap(source, eid_sym, sig)) {
            self.st().source_to_target.insert(source, target_fk);
            trace_0247c1_resolution(self.interner, "eid_vanilla", source, target_fk, sig);
            return Ok(target_fk);
        }

        let plugin_name = self.interner.resolve(source.plugin).unwrap_or_default();
        let (preserves, moves) = (self.st().options.preserves(plugin_name), self.st().options.moves(plugin_name));
        // A floor above 0x800 bounds the converter id window, which no source id may enter.
        let floor = self.state.as_ref().options.generated_object_id_floor;
        let local = if preserves
            && source.local >= FIRST_ALLOCATION_ID
            && (floor <= FIRST_ALLOCATION_ID || source.local < floor)
            && !self.used_contains(source.local)
            && !self.leased_contains(source.local)
        {
            self.st().used_object_ids.insert(source.local);
            source.local
        } else if moves {
            // A source record that cannot keep its own id (taken, leased, in the window, another namespace's
            // number) keeps one from run to run.
            let key = ConverterKey::new("moved", form(plugin_name, source.local));
            self.keyed_local(&key)?
        } else {
            self.allocate_local()?
        };

        let plugin = self.output_plugin_sym();
        let target = FormKey { local, plugin };
        self.st().source_to_target.insert(source, target);
        trace_0247c1_resolution(self.interner, "allocate", source, target, sig);
        Ok(target)
    }

    /// The vanilla record `allocate_or_resolve` remaps `source` to by its EditorID, under the remap
    /// gates; never records a mapping.
    pub fn vanilla_remap(&self, source: FormKey, eid_sym: Sym, sig: SigCode) -> Option<FormKey> {
        let options = &self.state.as_ref().options;
        let editor_id = self.interner.resolve(eid_sym);
        let marker_static = editor_id.is_some_and(|editor_id| is_static_marker_editor_id(sig, editor_id));
        let vanilla_default_package_list =
            editor_id.is_some_and(|editor_id| is_vanilla_default_package_list(sig, editor_id));
        // Checked against the object id below rather than trusted on the name.
        let shared_dna_candidate = is_shared_dna_remap_candidate(sig);
        if options.vanilla_remap_blocked_source_form_keys.contains(&source)
            || !(options.use_base_game_assets || always_editor_id_vanilla_remap(sig) || marker_static || shared_dna_candidate)
            || !(marker_static
                || vanilla_default_package_list
                || shared_dna_candidate
                || mapper_allows_editor_id_vanilla_remap(options, sig, editor_id))
        {
            return None;
        }
        let shared_dna_only = requires_shared_dna_for_remap(&options.shared_dna_remap_signatures, sig);
        let name_only_allowed = !shared_dna_only
            && (marker_static || vanilla_default_package_list || mapper_allows_editor_id_vanilla_remap(options, sig, editor_id));
        self.eid_matches(eid_sym, sig).filter(|target_fk| name_only_allowed || is_shared_dna_vanilla_match(source, *target_fk))
    }

    pub fn lookup(&self, source: FormKey) -> Option<FormKey> {
        self.map_get(&source)
    }

    pub fn source_to_target_iter(&self) -> impl Iterator<Item = (FormKey, FormKey)> + '_ {
        debug_assert!(
            self.base.is_none(),
            "source_to_target_iter not supported in overlay mode"
        );
        self.state
            .as_ref()
            .source_to_target
            .iter()
            .map(|(&src, &tgt)| (src, tgt))
    }

    pub fn as_read_snapshot(&self) -> MapperSnapshot {
        debug_assert!(
            self.base.is_none(),
            "as_read_snapshot not supported in overlay mode"
        );
        let state = self.state.as_ref();
        MapperSnapshot {
            source_to_target: Arc::new(state.source_to_target.clone()),
            target_eid_index: Arc::new(state.target_eid_index.clone()),
        }
    }

    /// Vanilla (target-master) `FormKey` for `eid_str` and `sig`, ignoring
    /// `use_base_game_assets`, for fixups that always need vanilla resolution
    /// (e.g. race filtering). `None` for an empty `eid_str` or no match.
    pub fn find_vanilla_fk(&self, eid_str: &str, sig: SigCode) -> Option<FormKey> {
        if eid_str.is_empty() {
            return None;
        }
        let eid_sym = self.interner.intern(&eid_str.to_ascii_lowercase());
        self.eid_matches(eid_sym, sig)
    }

    /// Replace every `FieldValue::FormKey` in `record` with its mapped target per
    /// `options.resolution_mode`. The record's own `form_key` is left to
    /// `allocate_or_resolve`. Errors only in `Strict` mode, on an unmapped ref.
    pub fn rewrite_record(&mut self, record: &mut Record) -> Result<(), MapperError> {
        self.rewrite_record_with_report(record).map(|_| ())
    }

    /// Rewrite a record and report the exact FormKeys that were unmapped when
    /// `resolution_mode == DeferAndFixup` left them in place.
    pub fn rewrite_record_with_report(
        &mut self,
        record: &mut Record,
    ) -> Result<RewriteRecordReport, MapperError> {
        let mode = self.st().options.resolution_mode;
        let rec_sig = record.sig.0;
        for field in record.fields.iter_mut() {
            if field.sig.as_str() != "VMAD" {
                continue;
            }
            if let FieldValue::Bytes(bytes) = &mut field.value {
                self.rewrite_vmad_formids(bytes.as_mut_slice(), &rec_sig);
            }
        }
        let state = self.state.as_ref();
        let mapping = MapView {
            primary: &state.source_to_target,
            base: self.base.map(|b| &b.source_to_target),
        };
        let mut report = RewriteRecordReport::default();
        for field in record.fields.iter_mut() {
            Self::walk_field_value(
                &mut field.value,
                mapping,
                mode,
                &mut record.warnings,
                &mut report.unresolved_form_keys,
                self.interner,
            )?;
        }
        Ok(report)
    }

    pub fn rewrite_vmad_formids(&mut self, data: &mut [u8], record_sig: &[u8; 4]) -> bool {
        let Some(version) = read_u16(data, 0) else {
            return false;
        };
        let Some(object_format) = read_u16(data, 2) else {
            return false;
        };
        let Some(script_count) = read_u16(data, 4) else {
            return false;
        };
        if version == 0 || !matches!(object_format, 1 | 2) {
            return false;
        }

        let mut offset = 6usize;
        let mut changed = false;
        for _ in 0..script_count {
            let Some(script_changed) =
                self.rewrite_vmad_script_entry(data, &mut offset, object_format)
            else {
                return changed;
            };
            changed |= script_changed;
        }

        if offset < data.len() {
            let fragment_changed = match record_sig {
                b"INFO" | b"PACK" | b"SCEN" => {
                    self.rewrite_vmad_info_pack_scen_after_scripts(data, &mut offset, object_format)
                }
                b"PERK" | b"TERM" => {
                    self.rewrite_vmad_perk_term_after_scripts(data, &mut offset, object_format)
                }
                // QUST VMAD has a trailing fragment and alias section after the scripts; each alias is an 8-byte VMAD object
                // plus its own scripts.
                b"QUST" => self.rewrite_vmad_qust_after_scripts(data, &mut offset, object_format),
                _ => None,
            };
            if let Some(fragment_changed) = fragment_changed {
                changed |= fragment_changed;
            }
        }

        changed
    }

    fn rewrite_vmad_info_pack_scen_after_scripts(
        &mut self,
        data: &mut [u8],
        offset: &mut usize,
        object_format: u16,
    ) -> Option<bool> {
        advance(offset, 1, data.len())?; // i8 version
        advance(offset, 1, data.len())?; // u8 flags
        self.rewrite_vmad_script_entry(data, offset, object_format)
    }

    fn rewrite_vmad_perk_term_after_scripts(
        &mut self,
        data: &mut [u8],
        offset: &mut usize,
        object_format: u16,
    ) -> Option<bool> {
        advance(offset, 1, data.len())?; // i8 version
        self.rewrite_vmad_script_entry(data, offset, object_format)
    }

    /// Skips the QUST VMAD fragment section and remaps FormIDs in the alias
    /// section. Called after all top-level scripts have been walked.
    ///
    /// Layout (wbScriptFragmentsQuest + aliases):
    ///   i8 version
    ///   u16 fragment_count
    ///   u16-str script_name
    ///   if script_name non-empty: u8 flags, u16 prop_count, properties[]
    ///   fragment_count × [u16 stage, i16 unk, i32 stage_idx, i8 unk,
    ///                      u16-str script_name, u16-str fragment_name]
    ///   u16 alias_count
    ///   alias_count × [object(8 bytes), i16 version, i16 obj_format,
    ///                   u16 script_count, scripts[]]
    fn rewrite_vmad_qust_after_scripts(
        &mut self,
        data: &mut [u8],
        offset: &mut usize,
        object_format: u16,
    ) -> Option<bool> {
        advance(offset, 1, data.len())?; // i8 version
        let fragment_count = read_u16_advance(data, offset)? as usize;

        // The fragment script header has the VMAD script entry layout (name, flags, properties) and may hold object
        // properties that need remapping.
        let script_name_len = read_u16_advance(data, offset)? as usize;
        if script_name_len > 0 {
            advance(offset, script_name_len, data.len())?; // script_name chars
            advance(offset, 1, data.len())?; // u8 flags
            let prop_count = read_u16_advance(data, offset)? as usize;
            for _ in 0..prop_count {
                skip_vmad_string(data, offset)?; // property name
                let prop_type = read_u8_advance(data, offset)?;
                advance(offset, 1, data.len())?; // u8 status/flags byte
                self.rewrite_vmad_property_value(data, offset, prop_type, object_format)?;
            }
        }

        for _ in 0..fragment_count {
            advance(offset, 2, data.len())?; // u16 stage
            advance(offset, 2, data.len())?; // i16 unknown
            advance(offset, 4, data.len())?; // i32 stage_index
            advance(offset, 1, data.len())?; // i8 unknown
            skip_vmad_string(data, offset)?; // script name
            skip_vmad_string(data, offset)?; // fragment name
        }

        // Alias entries hold FormIDs that need the 00 to 07 remap.
        let alias_count = read_u16_advance(data, offset)? as usize;
        let mut changed = false;
        for _ in 0..alias_count {
            // The FormID position in the 8-byte alias object depends on `object_format`, as in `rewrite_vmad_object`.
            let alias_changed = self.rewrite_vmad_object(data, offset, object_format)?;
            changed |= alias_changed;

            advance(offset, 2, data.len())?; // i16 version
            let alias_obj_format = read_u16_advance(data, offset)?;
            let alias_script_count = read_u16_advance(data, offset)? as usize;
            for _ in 0..alias_script_count {
                let sc = self.rewrite_vmad_script_entry(data, offset, alias_obj_format)?;
                changed |= sc;
            }
        }
        Some(changed)
    }

    fn rewrite_vmad_script_entry(
        &mut self,
        data: &mut [u8],
        offset: &mut usize,
        object_format: u16,
    ) -> Option<bool> {
        skip_vmad_string(data, offset)?;
        advance(offset, 1, data.len())?;
        let property_count = read_u16_advance(data, offset)? as usize;
        let mut changed = false;
        for _ in 0..property_count {
            let property_changed = self.rewrite_vmad_property_entry(data, offset, object_format)?;
            changed |= property_changed;
        }
        Some(changed)
    }

    fn rewrite_vmad_property_entry(
        &mut self,
        data: &mut [u8],
        offset: &mut usize,
        object_format: u16,
    ) -> Option<bool> {
        skip_vmad_string(data, offset)?;
        let property_type = read_u8_advance(data, offset)?;
        advance(offset, 1, data.len())?;
        self.rewrite_vmad_property_value(data, offset, property_type, object_format)
    }

    fn rewrite_vmad_property_value(
        &mut self,
        data: &mut [u8],
        offset: &mut usize,
        property_type: u8,
        object_format: u16,
    ) -> Option<bool> {
        match property_type {
            0 | 6 => Some(false),
            1 => self.rewrite_vmad_object(data, offset, object_format),
            2 => {
                skip_vmad_string(data, offset)?;
                Some(false)
            }
            3 | 4 => {
                advance(offset, 4, data.len())?;
                Some(false)
            }
            5 => {
                advance(offset, 1, data.len())?;
                Some(false)
            }
            7 => self.rewrite_vmad_struct(data, offset, object_format),
            11 => {
                let count = read_i32_advance(data, offset)?;
                if count < 0 {
                    return None;
                }
                let mut changed = false;
                for _ in 0..count {
                    changed |= self.rewrite_vmad_object(data, offset, object_format)?;
                }
                Some(changed)
            }
            12 => {
                let count = read_i32_advance(data, offset)?;
                if count < 0 {
                    return None;
                }
                for _ in 0..count {
                    skip_vmad_string(data, offset)?;
                }
                Some(false)
            }
            13 | 14 => {
                let count = read_i32_advance(data, offset)?;
                if count < 0 {
                    return None;
                }
                advance(offset, (count as usize).checked_mul(4)?, data.len())?;
                Some(false)
            }
            15 => {
                let count = read_i32_advance(data, offset)?;
                if count < 0 {
                    return None;
                }
                advance(offset, count as usize, data.len())?;
                Some(false)
            }
            16 => {
                advance(offset, 4, data.len())?;
                Some(false)
            }
            17 => {
                let count = read_i32_advance(data, offset)?;
                if count < 0 {
                    return None;
                }
                let mut changed = false;
                for _ in 0..count {
                    changed |= self.rewrite_vmad_struct(data, offset, object_format)?;
                }
                Some(changed)
            }
            _ => None,
        }
    }

    fn rewrite_vmad_struct(
        &mut self,
        data: &mut [u8],
        offset: &mut usize,
        object_format: u16,
    ) -> Option<bool> {
        let count = read_i32_advance(data, offset)?;
        if count < 0 {
            return None;
        }
        let mut changed = false;
        for _ in 0..count {
            skip_vmad_string(data, offset)?;
            let member_type = read_u8_advance(data, offset)?;
            advance(offset, 1, data.len())?;
            changed |=
                self.rewrite_vmad_property_value(data, offset, member_type, object_format)?;
        }
        Some(changed)
    }

    fn rewrite_vmad_object(
        &mut self,
        data: &mut [u8],
        offset: &mut usize,
        object_format: u16,
    ) -> Option<bool> {
        let formid_offset = if object_format == 2 {
            let formid_offset = (*offset).checked_add(4)?;
            advance(offset, 8, data.len())?;
            formid_offset
        } else {
            let formid_offset = *offset;
            advance(offset, 8, data.len())?;
            formid_offset
        };
        self.rewrite_vmad_formid_at(data, formid_offset)
    }

    pub fn rewrite_raw_formid_at(&mut self, data: &mut [u8], offset: usize) -> Option<bool> {
        let raw = read_u32(data, offset)?;
        let target_fk = self.target_formkey_for_raw_formid(raw)?;
        let target_raw = self.raw_formid_for_target(target_fk)?;
        if target_raw == raw {
            return Some(false);
        }
        data.get_mut(offset..offset.checked_add(4)?)?
            .copy_from_slice(&target_raw.to_le_bytes());
        Some(true)
    }

    /// The target record a source FormID (master index in the high byte) names, as [`Self::rewrite_raw_formid_at`] resolves it.
    pub fn target_formkey_for_raw_formid(&self, raw: u32) -> Option<FormKey> {
        let source_fk = self.source_formkey_for_raw_formid(raw)?;
        self.lookup(source_fk).or_else(|| {
            let plugin_name = self.interner.resolve(source_fk.plugin)?;
            let options = &self.state.as_ref().options;
            let target_master = options
                .target_master_names
                .iter()
                .any(|target| target.eq_ignore_ascii_case(plugin_name));
            // Placed records arrive after base-record VMADs. Their preserved
            // IDs must address the output, even before the copy phase maps them.
            // `source_fk` is a source or source-master key, so naming the output makes it a preserved id.
            let deferred_output = options.preserve_source_ids
                && plugin_name.eq_ignore_ascii_case(&options.output_plugin_name);
            (target_master || deferred_output).then_some(source_fk)
        })
    }

    fn rewrite_vmad_formid_at(&mut self, data: &mut [u8], offset: usize) -> Option<bool> {
        read_u32(data, offset)?;
        // An unresolved or null object is a valid property, not a truncated
        // VMAD. Continue to the following properties, scripts and aliases.
        Some(self.rewrite_raw_formid_at(data, offset).unwrap_or(false))
    }

    /// The plugin name and object id a source FormID (master index in the high byte) names.
    pub fn source_plugin_and_id_for_raw_formid(&self, raw: u32) -> Option<(String, u32)> {
        let key = self.source_formkey_for_raw_formid(raw)?;
        Some((self.interner.resolve(key.plugin)?.to_string(), key.local))
    }

    fn source_formkey_for_raw_formid(&self, raw: u32) -> Option<FormKey> {
        self.state
            .as_ref()
            .options
            .source_form_key_for_raw_formid(raw, self.interner)
    }

    /// [`Self::raw_formid_for_target`] for a record of a target master or the output named by `plugin`.
    pub fn raw_formid_for_named_target(&self, plugin: &str, local: u32) -> Option<u32> {
        self.raw_formid_for_target(FormKey { plugin: self.interner.intern(plugin), local })
    }

    pub fn raw_formid_for_target(&self, fk: FormKey) -> Option<u32> {
        if fk.local == 0 {
            return Some(0);
        }
        let plugin_name = self.interner.resolve(fk.plugin)?;
        let options = &self.state.as_ref().options;
        let index = if plugin_name.eq_ignore_ascii_case(&options.output_plugin_name) {
            options.target_master_names.len()
        } else {
            options
                .target_master_names
                .iter()
                .position(|name| name.eq_ignore_ascii_case(plugin_name))?
        };
        if index > 0xFF {
            return None;
        }
        Some(((index as u32) << 24) | (fk.local & 0x00FF_FFFF))
    }

    fn walk_field_value(
        value: &mut FieldValue,
        mapping: MapView<'_>,
        mode: ResolutionMode,
        warnings: &mut smallvec::SmallVec<[Sym; 2]>,
        unresolved_form_keys: &mut FxHashSet<FormKey>,
        interner: &StringInterner,
    ) -> Result<(), MapperError> {
        match value {
            FieldValue::FormKey(fk) => {
                if let Some(target) = mapping.get(fk) {
                    // Debug trace (see `trace_0247c1_resolution`): catches the field rewrite that turns the dropped GulperRace
                    // (0x110D23) into FO4 STAT 0x0247C1.
                    if (fk.local == 0x0011_0D23 || target.local == 0x0002_47C1)
                        && std::env::var_os("MODBOX_TRACE_0247C1").is_some()
                    {
                        eprintln!(
                            "[trace_0247c1] walk_field source={:06X} -> target={:06X}",
                            fk.local, target.local
                        );
                    }
                    if crate::drop_trace::enabled()
                        && (crate::drop_trace::is_dlc_kw_watched(fk.local)
                            || crate::drop_trace::is_dlc_kw_watched(target.local))
                    {
                        let sp = interner.resolve(fk.plugin).unwrap_or("?");
                        let tp = interner.resolve(target.plugin).unwrap_or("?");
                        crate::drop_trace::trace(
                            "mapper_map",
                            "",
                            fk.local,
                            "",
                            &format!("{sp}:{:06X} -> {tp}:{:06X}", fk.local, target.local),
                        );
                    }
                    *fk = target;
                } else {
                    if crate::drop_trace::enabled()
                        && crate::drop_trace::is_dlc_kw_watched(fk.local)
                    {
                        let sp = interner.resolve(fk.plugin).unwrap_or("?");
                        crate::drop_trace::trace(
                            "mapper_unmapped",
                            "",
                            fk.local,
                            "",
                            &format!("{sp}:{:06X} mode={mode:?}", fk.local),
                        );
                    }
                    match mode {
                        ResolutionMode::Strict => {
                            return Err(MapperError::UnmappedFormKey(*fk));
                        }
                        ResolutionMode::NullAndWarn => {
                            let warn_msg = format!("unmapped FK local=0x{:06X}", fk.local);
                            let warn_sym = interner.intern(&warn_msg);
                            warnings.push(warn_sym);
                            let null_plugin = interner.intern("__null__");
                            *fk = FormKey {
                                local: 0,
                                plugin: null_plugin,
                            };
                        }
                        ResolutionMode::DeferAndFixup => {
                            unresolved_form_keys.insert(*fk);
                        }
                    }
                }
            }
            FieldValue::List(items) => {
                for item in items.iter_mut() {
                    Self::walk_field_value(
                        item,
                        mapping,
                        mode,
                        warnings,
                        unresolved_form_keys,
                        interner,
                    )?;
                }
            }
            FieldValue::Struct(fields) => {
                for (_, v) in fields.iter_mut() {
                    Self::walk_field_value(
                        v,
                        mapping,
                        mode,
                        warnings,
                        unresolved_form_keys,
                        interner,
                    )?;
                }
            }
            // All other variants carry no FormKey references.
            _ => {}
        }
        Ok(())
    }
}

/// Debug trace, gated on the `MODBOX_TRACE_0247C1` env var: logs FormKey resolutions whose source is the dropped FO76
/// GulperRace (0x110D23) or whose target is the FO4 STAT IndSilo32Top01 (0x0247C1) that NPC RNAM/ATKR wrongly collapse to.
fn trace_0247c1_resolution(
    interner: &StringInterner,
    branch: &str,
    source: FormKey,
    target: FormKey,
    sig: SigCode,
) {
    if std::env::var_os("MODBOX_TRACE_0247C1").is_none() {
        return;
    }
    // Traces both the broken GulperRace (110D23->0247C1) and the working GulperSmallRace (111655->04E28E) so the two
    // can be diffed.
    if !matches!(source.local, 0x0011_0D23 | 0x0011_1655)
        && !matches!(target.local, 0x0002_47C1 | 0x0004_E28E)
    {
        return;
    }
    let src_plugin = interner.resolve(source.plugin).unwrap_or("?");
    let tgt_plugin = interner.resolve(target.plugin).unwrap_or("?");
    eprintln!(
        "[trace_0247c1] branch={branch} sig={} source={src_plugin}:{:06X} -> target={tgt_plugin}:{:06X}",
        sig.as_str(),
        source.local,
        target.local,
    );
}

fn read_u8(data: &[u8], offset: usize) -> Option<u8> {
    data.get(offset).copied()
}

fn read_u8_advance(data: &[u8], offset: &mut usize) -> Option<u8> {
    let value = read_u8(data, *offset)?;
    *offset = (*offset).checked_add(1)?;
    Some(value)
}

fn read_u16(data: &[u8], offset: usize) -> Option<u16> {
    let bytes = data.get(offset..offset.checked_add(2)?)?;
    Some(u16::from_le_bytes([bytes[0], bytes[1]]))
}

fn read_u16_advance(data: &[u8], offset: &mut usize) -> Option<u16> {
    let value = read_u16(data, *offset)?;
    *offset = (*offset).checked_add(2)?;
    Some(value)
}

fn read_u32(data: &[u8], offset: usize) -> Option<u32> {
    let bytes = data.get(offset..offset.checked_add(4)?)?;
    Some(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

fn read_i32_advance(data: &[u8], offset: &mut usize) -> Option<i32> {
    let bytes = data.get(*offset..(*offset).checked_add(4)?)?;
    *offset = (*offset).checked_add(4)?;
    Some(i32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

fn skip_vmad_string(data: &[u8], offset: &mut usize) -> Option<()> {
    let len = read_u16_advance(data, offset)? as usize;
    advance(offset, len, data.len())
}

fn advance(offset: &mut usize, amount: usize, len: usize) -> Option<()> {
    let next = (*offset).checked_add(amount)?;
    if next > len {
        return None;
    }
    *offset = next;
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ids::SubrecordSig;
    use crate::record::{FieldEntry, Record};
    use crate::sym::StringInterner;

    fn weap_sig() -> SigCode {
        SigCode::from_str("WEAP").unwrap()
    }

    fn parse_fk(s: &str, interner: &StringInterner) -> FormKey {
        FormKey::parse(s, interner).unwrap()
    }

    fn push_vmad_string(out: &mut Vec<u8>, value: &str) {
        out.extend_from_slice(&(value.len() as u16).to_le_bytes());
        out.extend_from_slice(value.as_bytes());
    }

    fn simple_vmad_object_property(raw_formid: u32) -> (Vec<u8>, usize) {
        let mut out = Vec::new();
        out.extend_from_slice(&5u16.to_le_bytes());
        out.extend_from_slice(&2u16.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        let formid_offset = push_vmad_object_script_entry(&mut out, raw_formid);
        (out, formid_offset)
    }

    fn push_vmad_object_script_entry(out: &mut Vec<u8>, raw_formid: u32) -> usize {
        push_vmad_string(out, "ModScript");
        out.push(0);
        out.extend_from_slice(&1u16.to_le_bytes());
        push_vmad_string(out, "Target");
        out.push(1);
        out.push(0);
        let formid_offset = out.len() + 4;
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0i16.to_le_bytes());
        out.extend_from_slice(&raw_formid.to_le_bytes());
        formid_offset
    }

    fn fragment_vmad_object_property(sig: &[u8; 4], raw_formid: u32) -> (Vec<u8>, usize) {
        let mut out = Vec::new();
        out.extend_from_slice(&5u16.to_le_bytes());
        out.extend_from_slice(&2u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        match sig {
            b"INFO" | b"PACK" | b"SCEN" => {
                out.push(4); // fragment version
                out.push(0); // flags: no fragment rows
                let formid_offset = push_vmad_object_script_entry(&mut out, raw_formid);
                if sig == b"SCEN" {
                    out.extend_from_slice(&0u16.to_le_bytes()); // phase fragment count
                }
                (out, formid_offset)
            }
            b"PERK" | b"TERM" => {
                out.push(4); // fragment version
                let formid_offset = push_vmad_object_script_entry(&mut out, raw_formid);
                out.extend_from_slice(&0u16.to_le_bytes()); // fragment count
                (out, formid_offset)
            }
            other => panic!("unsupported fragment VMAD sig: {:?}", other),
        }
    }

    fn raw_at(bytes: &[u8], offset: usize) -> u32 {
        u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
    }

    #[test]
    fn mapper_allocates_fresh_for_new_record_and_reuses_the_mapping() {
        let mut interner = StringInterner::new();
        let mut mapper = FormKeyMapper::new(
            [],
            MapperOptions {
                output_plugin_name: "Mod.esp".to_string(),
                ..Default::default()
            },
            &mut interner,
        );
        let source = parse_fk("000800@Mod.esm", &mut mapper.interner);
        let sig = weap_sig();
        let target = mapper.allocate_or_resolve(source, None, sig);
        assert_eq!(mapper.interner.resolve(target.plugin).unwrap(), "Mod.esp");
        assert!(target.local < 0x0100_0000);
        assert_eq!(mapper.allocate_or_resolve(source, None, sig), target);
    }

    #[test]
    fn fresh_allocations_start_at_the_top_of_the_window() {
        let mut interner = StringInterner::new();
        let mut mapper = FormKeyMapper::new(
            [],
            MapperOptions {
                output_plugin_name: "Mod.esp".to_string(),
                source_plugin_name: "Source.esm".to_string(),
                preserve_source_ids: true,
                generated_object_id_floor: 0x00A0_0000,
                ..Default::default()
            },
            &mut interner,
        );
        let sig = weap_sig();
        let preserved_source = parse_fk("000900@Source.esm", &mut mapper.interner);
        let collision_source = parse_fk("000900@Other.esm", &mut mapper.interner);

        let synthetic = parse_fk("000900@__synth_materialized_npc__", &mut mapper.interner);
        assert_eq!(mapper.allocate_or_resolve(synthetic, None, sig).local, 0x00FF_FFFF, "a synthetic key never takes its local");
        let preserved = mapper.allocate_or_resolve(preserved_source, None, sig);
        let allocated = mapper.allocate_or_resolve(collision_source, None, sig);

        assert_eq!(preserved.local, 0x000900);
        assert_eq!(allocated.local, 0x00FF_FFFE);
        let in_window = parse_fk("A00000@Source.esm", &mut mapper.interner);
        assert_eq!(mapper.allocate_or_resolve(in_window, None, sig).local, 0x00FF_FFFD, "no source id inside the window");
    }

    #[test]
    fn reserved_ids_block_source_id_preservation() {
        let mut interner = StringInterner::new();
        let mut mapper = FormKeyMapper::new(
            [],
            MapperOptions {
                output_plugin_name: "Mod.esp".to_string(),
                source_plugin_name: "Source.esm".to_string(),
                preserve_source_ids: true,
                generated_object_id_floor: 0x00A0_0000,
                ..Default::default()
            },
            &mut interner,
        );
        // The target already occupies 000900; reserving it must stop a
        // preserve_source_ids allocation from stealing that id.
        mapper.reserve_object_ids([0x000900]);
        let source = parse_fk("000900@Source.esm", &mut mapper.interner);
        let target = mapper.allocate_or_resolve(source, None, weap_sig());
        assert_ne!(target.local, 0x000900);
        assert_eq!(target.local, 0x00FF_FFFF);
    }

    #[test]
    fn a_moved_source_record_takes_the_id_its_key_holds() {
        let mut interner = StringInterner::new();
        let mut mapper = FormKeyMapper::new(
            [],
            MapperOptions {
                output_plugin_name: "Mod.esp".to_string(),
                source_plugin_name: "Source.esm".to_string(),
                preserve_source_ids: true,
                generated_object_id_floor: 0x00A0_0000,
                ..Default::default()
            },
            &mut interner,
        );
        let moved = ConverterKey::new("moved", form("Source.esm", 0x900));
        let registry = Registry::from_entries(vec![conv_core::converter_ids::RegistryEntry { key: moved.clone(), plugin: "Mod.esp".into(), object_id: 0xFF_FF00 }]).unwrap();
        let state = mapper.state_mut();
        state.converter_ids = ConverterIds::new(Arc::new(registry));
        state.next_object_id = state.converter_ids.registry().cursor_start("Mod.esp");
        mapper.reserve_object_ids([0x000900]);
        assert_eq!(mapper.allocate_generated().local, 0xFF_FEFF, "fresh ids stay below the registry");
        let source = parse_fk("000900@Source.esm", &mut mapper.interner);
        let target = mapper.allocate_or_resolve(source, None, weap_sig());
        assert_eq!(target.local, 0xFF_FF00);
        assert_eq!(mapper.keyed(&moved), Some(target));
    }

    /// `--re-use-land`: a grafted navmesh sits at the id the registry gives its `moved` key, which the graft reserves.
    /// Adopted, the key resolves to it; not adopted, the reserved id is an error, never a panic.
    #[test]
    fn a_grafted_moved_record_keeps_its_registry_id_and_a_conflict_is_an_error() {
        let mut interner = StringInterner::new();
        let options = MapperOptions {
            output_plugin_name: "SeventySix.esm".to_string(),
            source_plugin_name: "SeventySix.esm".to_string(),
            preserve_source_ids: true,
            generated_object_id_floor: 0x00A0_0000,
            ..Default::default()
        };
        let moved = ConverterKey::new("moved", form("SeventySix.esm", 0x900));
        let registry = Arc::new(Registry::from_entries(vec![RegistryEntry { key: moved.clone(), plugin: "SeventySix.esm".into(), object_id: 0xFF_FF00 }]).unwrap());
        for adopt in [true, false] {
            let mut mapper = FormKeyMapper::new([], options.clone(), &mut interner);
            let state = mapper.state_mut();
            state.converter_ids = ConverterIds::new(registry.clone());
            state.next_object_id = registry.cursor_start("SeventySix.esm");
            if adopt {
                state.converter_ids.adopt_registry_ids("SeventySix.esm", [0xFF_FF00]).unwrap();
            }
            mapper.reserve_object_ids([0x900]);
            mapper.reserve_generated_object_ids([0xFF_FF00]);
            let navmesh = parse_fk("000900@SeventySix.esm", &mut mapper.interner);
            let target = mapper.try_allocate_or_resolve(navmesh, None, weap_sig());
            match adopt {
                true => assert_eq!(target.map(|t| t.local), Ok(0xFF_FF00)),
                false => assert!(target.is_err_and(|error| error.contains("taken")), "an error, not a panic"),
            }
        }
    }

    /// The Oblivion snapshot: only Oblivion.esm's namespace keeps its ids; a DLC record keeps the id its `moved` key
    /// holds instead of an unkeyed fresh one.
    #[test]
    fn a_record_of_a_namespace_that_is_not_preserved_takes_its_moved_key() {
        let mut interner = StringInterner::new();
        let options = MapperOptions {
            output_plugin_name: "Oblivion.esm".to_string(),
            source_plugin_name: "AltarESPMain.esp".to_string(),
            source_master_names: vec!["Oblivion.esm".to_string(), "DLCShiveringIsles.esp".to_string()],
            preserve_source_ids: true,
            ..Default::default()
        };
        let mut mapper = FormKeyMapper::new([], options, &mut interner);
        let isles = parse_fk("001234@DLCShiveringIsles.esp", &mut mapper.interner);
        let target = mapper.allocate_or_resolve(isles, None, weap_sig());
        assert_eq!(mapper.keyed(&ConverterKey::new("moved", form("DLCShiveringIsles.esp", 0x1234))), Some(target));
        let own = parse_fk("001234@Oblivion.esm", &mut mapper.interner);
        assert_eq!(mapper.allocate_or_resolve(own, None, weap_sig()).local, 0x1234);
        assert_eq!(mapper.state_mut().options.moved_plugins(), ["AltarESPMain.esp", "DLCShiveringIsles.esp"]);
    }

    /// A creature preparation resolves keys on a copy of the state; absorbing them claims their ids, so a key whose
    /// record is never written (a blocked candidate) still keeps its id from the next fresh allocation.
    #[test]
    fn absorbed_preparation_keys_claim_their_ids() {
        let mut interner = StringInterner::new();
        let options = MapperOptions { output_plugin_name: "FNV.esm".to_string(), ..Default::default() };
        let mut run = FormKeyMapper::new([], options, &mut interner);
        let mut copy = run.state_mut().clone();
        let prepared = {
            let mut preparation = FormKeyMapper::from_state(&mut copy, run.interner);
            let source = FormKey { plugin: run.interner.intern("__creature__"), local: 1 };
            preparation.allocate_keyed(source, &ConverterKey::new("RACE.creature", "blocked")).unwrap()
        };
        let delta = copy.converter_ids.resolved().to_vec();
        run.state_mut().absorb_converter_ids(&delta).unwrap();
        assert!(run.state_mut().used_object_ids.contains(&prepared.local));
        assert_ne!(run.allocate_generated().local, prepared.local, "a fresh id never takes an absorbed key's");
        let clash = vec![conv_core::converter_ids::RegistryEntry { key: ConverterKey::new("RACE.creature", "other"), plugin: "FNV.esm".into(), object_id: prepared.local }];
        assert!(run.state_mut().absorb_converter_ids(&clash).is_err(), "two keys on one id");
    }

    #[test]
    fn allocated_leases_block_source_id_preservation_without_changing_soft_reservations() {
        let mut interner = StringInterner::new();
        let mut mapper = FormKeyMapper::new(
            [],
            MapperOptions {
                output_plugin_name: "Mod.esp".to_string(),
                source_plugin_name: "Source.esm".to_string(),
                preserve_source_ids: true,
                generated_object_id_floor: 0x00A0_0000,
                ..Default::default()
            },
            &mut interner,
        );

        mapper.reserve_object_ids([0x000804]);
        mapper
            .lease_allocated_object_ids([0x000804])
            .expect("a claimed id must be leasable");
        let colliding_source = parse_fk("000804@Source.esm", &mut mapper.interner);
        let remapped = mapper.allocate_or_resolve(colliding_source, None, weap_sig());
        assert_eq!(remapped.local, 0xFF_FFFF);

        mapper.reserve_generated_object_ids([0x000900]);
        let graft_source = parse_fk("000900@Source.esm", &mut mapper.interner);
        let preserved = mapper.allocate_or_resolve(graft_source, None, weap_sig());
        assert_eq!(preserved.local, 0x000900);
    }

    #[derive(Clone, Copy)]
    enum EidExpectation {
        Vanilla,
        SourceOwned(&'static str, u32),
    }

    #[test]
    fn mapper_editor_id_vanilla_remap_policy() {
        use EidExpectation::{SourceOwned, Vanilla};
        // (case, editor id, vanilla fk, signature, output, base assets, preserve ids,
        //  blocked signatures, block this source fk, source fk, expectation)
        #[rustfmt::skip]
        let cases: [(&str, &str, &str, &str, &str, bool, bool, &[&str], bool, &str, EidExpectation); 16] = [
            ("plain editor id match", "WeaponPistol", "001234@Fallout4.esm", "WEAP", "Mod.esp", true, false, &[], false, "000A00@Mod.esm", Vanilla),
            ("fo76 newspaper blocked by source fk", "Newspaper01", "01A4B9@Fallout4.esm", "MISC", "SeventySix.esm", true, true, &[], true, "01A4B9@SeventySix.esm", SourceOwned("SeventySix.esm", 0x01A4B9)),
            ("LAYR with base assets disabled", "randomencounters", "1870F4@Fallout4.esm", "LAYR", "B21_TestMod.esm", false, true, &[], false, "27E044@SeventySix.esm", Vanilla),
            ("package template", "followplayer", "02A105@Fallout4.esm", "PACK", "SeventySix.esm", true, true, &[], false, "407F9F@SeventySix.esm", SourceOwned("SeventySix.esm", 0x407F9F)),
            ("vanilla default package form list", "DefaultCombatMasterPackageList", "04223F@Fallout4.esm", "FLST", "SeventySix.esm", true, true, &[], false, "04223F@SeventySix.esm", Vanilla),
            ("other content-bearing form list", "WorkshopVendorList", "04223F@Fallout4.esm", "FLST", "SeventySix.esm", true, true, &[], false, "04223F@SeventySix.esm", SourceOwned("SeventySix.esm", 0x04223F)),
            ("package sharing a vanilla object id", "DefaultMasterPackage", "042A1C@Fallout4.esm", "PACK", "SeventySix.esm", true, true, &[], false, "042A1C@SeventySix.esm", Vanilla),
            ("package object id remap without base assets", "DefaultMasterPackage", "042A1C@Fallout4.esm", "PACK", "SeventySix.esm", false, true, &[], false, "042A1C@SeventySix.esm", Vanilla),
            ("package that is only a namesake", "AttackScentAttractorMeat", "042A1C@Fallout4.esm", "PACK", "SeventySix.esm", true, true, &[], false, "33D253@SeventySix.esm", SourceOwned("SeventySix.esm", 0x33D253)),
            ("form list sharing an object id", "WorkshopVendorList", "022B33@Fallout4.esm", "FLST", "SeventySix.esm", true, true, &[], false, "022B33@SeventySix.esm", SourceOwned("SeventySix.esm", 0x022B33)),
            ("blocked signature", "TerrainShelfRocks01", "012345@Fallout4.esm", "STAT", "Output.esp", true, true, &["STAT"], false, "012345@SeventySix.esm", SourceOwned("Output.esp", 0x012345)),
            ("static marker on blocked signature", "xmarker", "00003B@Fallout4.esm", "STAT", "Output.esp", false, true, &["STAT"], false, "00003B@SeventySix.esm", Vanilla),
            ("skyrim placement marker on blocked IDLM", "patrolidlemarker", "002CE2@Fallout4.esm", "IDLM", "Output.esp", true, true, &["IDLM"], false, "0140BD@Skyrim.esm", Vanilla),
            ("starfield container marker on blocked CONT", "containermarker", "0345B9@Fallout4.esm", "CONT", "Output.esp", true, true, &["CONT"], false, "0012C4@Starfield.esm", Vanilla),
            ("player on blocked NPC_", "player", "000007@Fallout4.esm", "NPC_", "Output.esp", true, true, &["NPC_"], false, "000007@Skyrim.esm", Vanilla),
            ("non-marker namesake on blocked signature", "broom01", "05238F@Fallout4.esm", "MISC", "Output.esp", true, true, &["MISC"], false, "06717F@Skyrim.esm", SourceOwned("Output.esp", 0x06717F)),
        ];
        assert!(is_vanilla_default_package_list(
            SigCode::from_str("FLST").unwrap(),
            "DefaultMasterPackageList"
        ));
        for (
            name,
            editor_id,
            vanilla,
            signature,
            output,
            base_assets,
            preserve,
            blocked,
            block_source,
            source,
            expected,
        ) in cases
        {
            let mut interner = StringInterner::new();
            let eid_sym = interner.intern(editor_id);
            let vanilla_fk = parse_fk(vanilla, &mut interner);
            let source_fk = parse_fk(source, &mut interner);
            let sig = SigCode::from_str(signature).unwrap();
            let mut mapper = FormKeyMapper::new(
                [(eid_sym, vanilla_fk, sig)],
                MapperOptions {
                    output_plugin_name: output.to_string(),
                    source_plugin_name: source.split_once('@').unwrap().1.to_string(),
                    use_base_game_assets: base_assets,
                    preserve_source_ids: preserve,
                    vanilla_remap_blocked_signatures: blocked.iter().map(|s| (*s).into()).collect(),
                    vanilla_remap_blocked_source_form_keys: if block_source {
                        [source_fk].into_iter().collect()
                    } else {
                        Default::default()
                    },
                    ..Default::default()
                },
                &mut interner,
            );
            let eid = mapper.interner.intern(editor_id);
            let result = mapper.allocate_or_resolve(source_fk, Some(eid), sig);
            match expected {
                Vanilla => assert_eq!(result, vanilla_fk, "{name}"),
                SourceOwned(plugin, local) => {
                    assert_eq!(
                        mapper.interner.resolve(result.plugin),
                        Some(plugin),
                        "{name}"
                    );
                    assert_eq!(result.local, local, "{name}");
                    assert_ne!(result, vanilla_fk, "{name}");
                }
            }
            assert_eq!(mapper.lookup(source_fk), Some(result), "{name}");
        }
    }

    #[test]
    fn rewrite_record_replaces_nested_formkeys() {
        let mut interner = StringInterner::new();
        let source_fk = parse_fk("000A00@Mod.esm", &mut interner);
        let target_fk = parse_fk("000A00@Mod.esp", &mut interner);

        let mut mapper = FormKeyMapper::new(
            [],
            MapperOptions {
                output_plugin_name: "Mod.esp".into(),
                ..Default::default()
            },
            &mut interner,
        );
        mapper.add_mapping(source_fk, target_fk);

        let ammo_sym = mapper.interner.intern("ammo");
        let mut record = Record::new(weap_sig(), parse_fk("000800@Mod.esm", &mut mapper.interner));
        record.fields.push(FieldEntry {
            sig: SubrecordSig::from_str("DNAM").unwrap(),
            value: FieldValue::Struct(vec![(ammo_sym, FieldValue::FormKey(source_fk))]),
        });

        mapper.rewrite_record(&mut record).unwrap();

        if let FieldValue::Struct(fields) = &record.fields[0].value {
            assert_eq!(fields[0].1, FieldValue::FormKey(target_fk));
        } else {
            panic!("expected Struct");
        }
    }

    #[test]
    fn rewrite_resolution_modes_handle_unmapped_formkeys() {
        for mode in [
            ResolutionMode::Strict,
            ResolutionMode::NullAndWarn,
            ResolutionMode::DeferAndFixup,
        ] {
            let mut interner = StringInterner::new();
            let unmapped_fk = parse_fk("000B00@Mod.esm", &mut interner);
            let mut mapper = FormKeyMapper::new(
                [],
                MapperOptions {
                    output_plugin_name: "Mod.esp".into(),
                    resolution_mode: mode,
                    ..Default::default()
                },
                &mut interner,
            );
            let mut record =
                Record::new(weap_sig(), parse_fk("000800@Mod.esm", &mut mapper.interner));
            record.fields.push(FieldEntry {
                sig: SubrecordSig::from_str("KNAM").unwrap(),
                value: FieldValue::FormKey(unmapped_fk),
            });

            let result = mapper.rewrite_record(&mut record);
            let FieldValue::FormKey(fk) = &record.fields[0].value else {
                panic!("expected FormKey variant");
            };
            match mode {
                ResolutionMode::Strict => {
                    assert!(matches!(result, Err(MapperError::UnmappedFormKey(_))));
                }
                ResolutionMode::NullAndWarn => {
                    result.unwrap();
                    assert_eq!(fk.local, 0);
                    assert!(!record.warnings.is_empty());
                }
                ResolutionMode::DeferAndFixup => {
                    result.unwrap();
                    assert_eq!(*fk, unmapped_fk);
                    assert!(record.warnings.is_empty());
                }
            }
        }
    }

    #[test]
    fn rewrite_defer_and_fixup_reports_only_unmapped_source_formkeys() {
        let mut interner = StringInterner::new();
        let mapped_source = parse_fk("000D00@Same.esm", &mut interner);
        let mapped_target = parse_fk("000E00@Same.esm", &mut interner);
        let unmapped_source = parse_fk("000F00@Same.esm", &mut interner);
        let mut mapper = FormKeyMapper::new(
            [],
            MapperOptions {
                output_plugin_name: "Same.esm".into(),
                resolution_mode: ResolutionMode::DeferAndFixup,
                ..Default::default()
            },
            &mut interner,
        );
        mapper.add_mapping(mapped_source, mapped_target);
        let nested = mapper.interner.intern("nested");
        let mut record = Record::new(
            weap_sig(),
            parse_fk("000800@Same.esm", &mut mapper.interner),
        );
        record.fields.push(FieldEntry {
            sig: SubrecordSig::from_str("DNAM").unwrap(),
            value: FieldValue::Struct(vec![(
                nested,
                FieldValue::List(vec![
                    FieldValue::FormKey(mapped_source),
                    FieldValue::FormKey(unmapped_source),
                    FieldValue::FormKey(unmapped_source),
                ]),
            )]),
        });

        let report = mapper.rewrite_record_with_report(&mut record).unwrap();

        assert_eq!(
            report.unresolved_form_keys,
            FxHashSet::from_iter([unmapped_source])
        );
        let FieldValue::Struct(fields) = &record.fields[0].value else {
            panic!("expected struct");
        };
        let FieldValue::List(values) = &fields[0].1 else {
            panic!("expected list");
        };
        assert_eq!(values[0], FieldValue::FormKey(mapped_target));
        assert_eq!(values[1], FieldValue::FormKey(unmapped_source));
    }

    #[test]
    fn rewrite_record_rewrites_raw_vmad_object_formids() {
        let interner = StringInterner::new();
        let source_fk = parse_fk("001234@Source.esm", &interner);
        let target_fk = parse_fk("001234@Output.esm", &interner);

        let mut mapper = FormKeyMapper::new(
            [],
            MapperOptions {
                output_plugin_name: "Output.esm".into(),
                source_plugin_name: "Source.esm".into(),
                target_master_names: vec!["Fallout4.esm".into()],
                ..Default::default()
            },
            &interner,
        );
        mapper.add_mapping(source_fk, target_fk);

        let (vmad, formid_offset) = simple_vmad_object_property(0x0000_1234);
        let mut record = Record::new(weap_sig(), parse_fk("002000@Source.esm", &interner));
        record.fields.push(FieldEntry {
            sig: SubrecordSig::from_str("VMAD").unwrap(),
            value: FieldValue::Bytes(smallvec::SmallVec::from_vec(vmad)),
        });

        mapper.rewrite_record(&mut record).unwrap();

        let FieldValue::Bytes(bytes) = &record.fields[0].value else {
            panic!("expected VMAD bytes");
        };
        let rewritten =
            u32::from_le_bytes(bytes[formid_offset..formid_offset + 4].try_into().unwrap());
        assert_eq!(rewritten, 0x0100_1234);
    }

    #[test]
    fn vmad_continues_after_null_and_unmapped_objects() {
        let interner = StringInterner::new();
        let mut mapper = FormKeyMapper::new(
            [],
            MapperOptions {
                output_plugin_name: "Output.esm".into(),
                source_plugin_name: "Source.esm".into(),
                target_master_names: vec!["Fallout4.esm".into()],
                ..Default::default()
            },
            &interner,
        );
        mapper.add_mapping(
            parse_fk("001234@Source.esm", &interner),
            parse_fk("001234@Output.esm", &interner),
        );
        for unresolved in [0, 0x5678, 0xFF00_5678] {
            let (mut bytes, first_offset) = simple_vmad_object_property(unresolved);
            bytes[4..6].copy_from_slice(&2u16.to_le_bytes());
            let next_offset = push_vmad_object_script_entry(&mut bytes, 0x1234);
            bytes.push(4);
            let fragment_offset = push_vmad_object_script_entry(&mut bytes, 0x1234);
            bytes.extend_from_slice(&0u16.to_le_bytes());
            assert!(mapper.rewrite_vmad_formids(&mut bytes, b"TERM"));
            assert_eq!(raw_at(&bytes, first_offset), unresolved);
            assert_eq!(raw_at(&bytes, next_offset), 0x0100_1234);
            assert_eq!(raw_at(&bytes, fragment_offset), 0x0100_1234);
        }
        assert_eq!(mapper.rewrite_vmad_formid_at(&mut [0; 3], 0), None);
    }

    #[test]
    fn vmad_preserved_placed_ids_address_output_before_copy() {
        let interner = StringInterner::new();
        let mut mapper = FormKeyMapper::new(
            [],
            MapperOptions {
                output_plugin_name: "SeventySix.esm".into(),
                source_plugin_name: "SeventySix.esm".into(),
                target_master_names: vec!["Fallout4.esm".into()],
                preserve_source_ids: true,
                ..Default::default()
            },
            &interner,
        );
        for source_id in [0x22956E, 0x19C265, 0x002CD0] {
            let (mut bytes, offset) = simple_vmad_object_property(source_id);
            assert!(mapper.rewrite_vmad_formids(&mut bytes, b"TERM"));
            assert_eq!(raw_at(&bytes, offset), 0x0100_0000 | source_id);
        }
        mapper.add_mapping(
            parse_fk("002CD0@SeventySix.esm", &interner),
            parse_fk("ABCDEF@SeventySix.esm", &interner),
        );
        let (mut bytes, offset) = simple_vmad_object_property(0x002CD0);
        assert!(mapper.rewrite_vmad_formids(&mut bytes, b"TERM"));
        assert_eq!(raw_at(&bytes, offset), 0x01AB_CDEF);
    }

    #[test]
    fn rewrite_record_reindexes_target_master_donor_vmad_without_mapping() {
        let interner = StringInterner::new();
        let target_master_names = vec![
            "Fallout4.esm".into(),
            "DLCRobot.esm".into(),
            "DLCworkshop01.esm".into(),
            "DLCworkshop02.esm".into(),
            "DLCworkshop03.esm".into(),
            "DLCCoast.esm".into(),
            "DLCNukaWorld.esm".into(),
        ];
        let mut mapper = FormKeyMapper::new(
            [],
            MapperOptions {
                output_plugin_name: "Output.esm".into(),
                source_plugin_name: "DLCNukaWorld.esm".into(),
                source_master_names: vec!["Fallout4.esm".into()],
                target_master_names,
                ..Default::default()
            },
            &interner,
        );

        let (vmad, formid_offset) = simple_vmad_object_property(0x0100_1234);
        let mut record = Record::new(weap_sig(), parse_fk("002000@DLCNukaWorld.esm", &interner));
        record.fields.push(FieldEntry {
            sig: SubrecordSig::from_str("VMAD").unwrap(),
            value: FieldValue::Bytes(smallvec::SmallVec::from_vec(vmad)),
        });

        mapper.rewrite_record(&mut record).unwrap();

        let FieldValue::Bytes(bytes) = &record.fields[0].value else {
            panic!("expected VMAD bytes");
        };
        assert_eq!(raw_at(bytes, formid_offset), 0x0600_1234);
    }

    #[test]
    fn rewrite_record_rewrites_fragment_vmad_object_formids() {
        for sig_str in ["INFO", "PACK", "SCEN", "TERM"] {
            let interner = StringInterner::new();
            let source_fk = parse_fk("001234@Source.esm", &interner);
            let target_fk = parse_fk("001234@Output.esm", &interner);
            let mut mapper = FormKeyMapper::new(
                [],
                MapperOptions {
                    output_plugin_name: "Output.esm".into(),
                    source_plugin_name: "Source.esm".into(),
                    target_master_names: vec!["Fallout4.esm".into()],
                    ..Default::default()
                },
                &interner,
            );
            mapper.add_mapping(source_fk, target_fk);

            let sig = SigCode::from_str(sig_str).unwrap();
            let (vmad, formid_offset) = fragment_vmad_object_property(&sig.0, 0x0000_1234);
            let mut record = Record::new(sig, parse_fk("002000@Source.esm", &interner));
            record.fields.push(FieldEntry {
                sig: SubrecordSig::from_str("VMAD").unwrap(),
                value: FieldValue::Bytes(smallvec::SmallVec::from_vec(vmad)),
            });

            mapper.rewrite_record(&mut record).unwrap();

            let FieldValue::Bytes(bytes) = &record.fields[0].value else {
                panic!("expected VMAD bytes");
            };
            assert_eq!(raw_at(bytes, formid_offset), 0x0100_1234, "{sig_str}");
        }
    }

    #[test]
    fn overlay_mapper_matches_clone_semantics() {
        let interner = StringInterner::new();
        let opts = MapperOptions {
            output_plugin_name: "Out.esm".to_string(),
            preserve_source_ids: true,
            use_base_game_assets: true,
            generated_object_id_floor: 0x800,
            ..Default::default()
        };
        let src = |local: u32| FormKey {
            local,
            plugin: interner.intern("SeventySix.esm"),
        };
        let navm = SigCode::from_str("NAVM").unwrap();
        let eid_fk = FormKey {
            local: 0x1234,
            plugin: interner.intern("Fallout4.esm"),
        };
        let eid_sym = interner.intern("someeid");

        // Template with: one existing mapping, one used id, the EID index entry.
        let mut template = MapperState::new([(eid_sym, eid_fk, navm)], opts);
        {
            let mut m = FormKeyMapper::from_state(&mut template, &interner);
            m.allocate_or_resolve(src(0x111111), None, navm); // preserved -> 0x111111
        }

        // The op sequence the emit path performs, with every allocation class:
        // hit-base, preserve-new, low-id sequential, eid-vanilla.
        let ops = |m: &mut FormKeyMapper<'_>| -> Vec<FormKey> {
            vec![
                m.allocate_or_resolve(src(0x111111), None, navm), // base map hit
                m.allocate_or_resolve(src(0x222222), None, navm), // preserve path
                m.allocate_or_resolve(src(0x000014), None, navm), // low-id -> allocate_local
                m.allocate_or_resolve(src(0x333333), Some(eid_sym), navm), // eid vanilla
                m.lookup(src(0x222222)).unwrap(),                 // sees own scratch write
            ]
        };

        let mut cloned = template.clone();
        let got_clone = ops(&mut FormKeyMapper::from_state(&mut cloned, &interner));

        let mut scratch = FormKeyMapper::overlay_scratch(&template);
        let got_overlay = ops(&mut FormKeyMapper::from_state_overlay(
            &template,
            &mut scratch,
            &interner,
        ));

        assert_eq!(got_clone, got_overlay);
        // discard semantics: the template never saw the new allocations
        assert!(template.source_to_target.get(&src(0x222222)).is_none());
        assert!(!template.used_object_ids.contains(&0x222222));
        assert!(template.source_to_target.get(&src(0x000014)).is_none());
        assert!(template.source_to_target.get(&src(0x333333)).is_none());
    }

    #[test]
    fn overlay_rewrite_record_matches_clone() {
        let interner = StringInterner::new();
        let source_fk = parse_fk("00A100@Source.esm", &interner);
        let target_fk = parse_fk("00A100@Out.esm", &interner);
        let mut template = MapperState::new(
            [],
            MapperOptions {
                output_plugin_name: "Out.esm".into(),
                ..Default::default()
            },
        );
        {
            // Seed the BASE map only; the overlay scratch starts empty, so this mapping is visible solely through the base
            // fallback.
            let mut m = FormKeyMapper::from_state(&mut template, &interner);
            m.add_mapping(source_fk, target_fk);
        }

        let make_record = || {
            let mut record = Record::new(weap_sig(), parse_fk("000800@Source.esm", &interner));
            record.fields.push(FieldEntry {
                sig: SubrecordSig::from_str("DNAM").unwrap(),
                value: FieldValue::FormKey(source_fk),
            });
            record
        };

        let mut record_clone = make_record();
        let mut cloned = template.clone();
        FormKeyMapper::from_state(&mut cloned, &interner)
            .rewrite_record(&mut record_clone)
            .unwrap();

        let mut record_overlay = make_record();
        let mut scratch = FormKeyMapper::overlay_scratch(&template);
        FormKeyMapper::from_state_overlay(&template, &mut scratch, &interner)
            .rewrite_record(&mut record_overlay)
            .unwrap();

        assert_eq!(record_clone.fields[0].value, record_overlay.fields[0].value);
        if let FieldValue::FormKey(fk) = &record_overlay.fields[0].value {
            assert_eq!(
                *fk, target_fk,
                "base-map mapping must be visible through the overlay"
            );
        } else {
            panic!("expected FormKey variant");
        }
    }
}

use crate::converter_ids::{ConverterIds, ConverterKey, Cursor, RegistryEntry, form};
use crate::error::ConversionError;
use std::sync::{Arc, Mutex, OnceLock};

pub use regen_taps::read::GroupKey;
use rustc_hash::{FxHashMap, FxHashSet};

use crate::host::Host;
use crate::mapper::{MapperTable, NamedKey};
use crate::plugin::{Plugin, Rec, Sig, Subrecords};
use crate::strings::{MasterStrings, StringTables, TouchedString};
use crate::world_state::WorldState;

/// `local` is the 24-bit object id; `plugin` indexes [`World::name`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FormKey {
    pub plugin: u32,
    pub local: u32,
}

const MAX_LOCAL: u32 = 0x00FF_FFFF;
const FIRST_ALLOCATION_ID: u32 = 0x800;

type StringsLoader<'h> = Box<dyn FnOnce() -> Option<StringTables> + Send + 'h>;
type MasterTextStringsLoader<'h> = Box<dyn FnOnce(&[(u32, Option<String>)]) -> Option<StringTables> + Send + Sync + 'h>;

pub struct World<'h> {
    pub target: Plugin,
    pub masters: Vec<Arc<Plugin>>,
    pub source: Option<Arc<Plugin>>,
    names: Vec<String>,
    /// Index into `names` by lowercased name; mapper tables carry thousands of synthetic plugin names.
    name_index: FxHashMap<String, u32>,
    mapper: FxHashMap<FormKey, FormKey>,
    new_mappings: Vec<(FormKey, FormKey)>,
    /// The converter id window: fresh ids go top-down from here ([`crate::converter_ids`]).
    next_object_id: u32,
    /// Right above the source's highest id.
    floor: u32,
    /// Entries past `ids_from` are this world's.
    ids: ConverterIds,
    ids_from: usize,
    /// Reserved ids cannot be allocated, but a source record may still preserve one.
    reserved: FxHashSet<u32>,
    /// Mapper used/leased ids: a source id among them cannot be preserved.
    used: FxHashSet<u32>,
    preserve_source_ids: bool,
    source_plugins: FxHashSet<u32>,
    moved_plugins: FxHashSet<u32>,
    allocated: Vec<u32>,
    edits: FxHashMap<u32, Rec>,
    appended: Vec<u32>,
    moved: FxHashSet<u32>,
    deleted: FxHashSet<u32>,
    placement: FxHashMap<u32, Vec<GroupKey>>,
    first: FxHashSet<u32>,
    ensure_groups: Vec<Vec<GroupKey>>,
    dropped_cell_children: FxHashSet<u32>,
    header_next_object_id: Option<u32>,
    strings: OnceLock<Option<StringTables>>,
    strings_loader: Mutex<Option<StringsLoader<'h>>>,
    master_text_strings_loader: Option<MasterTextStringsLoader<'h>>,
    master_strings: Arc<MasterStrings>,
    host: Option<&'h mut dyn Host>,
    synced: (usize, usize),
    pub state: WorldState,
}

pub struct FreshIds<'w> {
    used: &'w FxHashSet<u32>,
    reserved: &'w FxHashSet<u32>,
    target: &'w Plugin,
    cursor: Cursor,
}

impl FreshIds<'_> {
    pub fn take(&mut self, also_taken: impl Fn(u32) -> bool) -> Option<u32> {
        let (used, reserved, target) = (self.used, self.reserved, self.target);
        self.cursor.take(|id| used.contains(&id) || reserved.contains(&id) || target.owns(id) || also_taken(id))
    }
}

#[derive(Debug, Default)]
pub struct Output {
    pub changed: Vec<Rec>,
    /// Records to append, in order: added ones and moved ones (also listed in `deletes`).
    pub added: Vec<Rec>,
    /// Raw FormIDs to remove, moved records included; sorted.
    pub deletes: Vec<u32>,
    /// Group paths of appended records that do not go to their signature's top group.
    pub placement: FxHashMap<u32, Vec<GroupKey>>,
    /// Appended records that go first in their group: written before `ensure_groups` and the other adds.
    pub first: FxHashSet<u32>,
    /// Groups to create when missing, after the `first` adds and before the others. A cell's, world's or topic's
    /// children group goes right after its parent record; any other at its parent's end.
    pub ensure_groups: Vec<Vec<GroupKey>>,
    /// Object ids whose cell-children groups (type 6, anywhere) are removed, after `deletes` and before the adds.
    pub dropped_cell_children: FxHashSet<u32>,
    pub header_next_object_id: Option<u32>,
    pub allocated: Vec<u32>,
    pub converter_ids: Vec<RegistryEntry>,
    pub mappings: Vec<(NamedKey, NamedKey)>,
    pub strings: Vec<TouchedString>,
    pub state: WorldState,
}

impl<'h> World<'h> {
    pub fn new(target: Plugin, masters: Vec<Arc<Plugin>>, source: Option<Arc<Plugin>>) -> Self {
        let ids = ConverterIds::shipped(&target.name);
        let mut world = World {
            next_object_id: ids.registry().cursor_start(&target.name),
            floor: FIRST_ALLOCATION_ID,
            ids,
            ids_from: 0,
            master_strings: Arc::new(MasterStrings::new(vec![Default::default(); masters.len()])),
            target,
            masters,
            source,
            names: Vec::new(),
            name_index: FxHashMap::default(),
            mapper: FxHashMap::default(),
            new_mappings: Vec::new(),
            reserved: FxHashSet::default(),
            used: FxHashSet::default(),
            preserve_source_ids: false,
            source_plugins: FxHashSet::default(),
            moved_plugins: FxHashSet::default(),
            allocated: Vec::new(),
            edits: FxHashMap::default(),
            appended: Vec::new(),
            moved: FxHashSet::default(),
            deleted: FxHashSet::default(),
            placement: FxHashMap::default(),
            first: FxHashSet::default(),
            ensure_groups: Vec::new(),
            dropped_cell_children: FxHashSet::default(),
            header_next_object_id: None,
            strings: OnceLock::new(),
            strings_loader: Mutex::new(None),
            master_text_strings_loader: None,
            host: None,
            synced: (0, 0),
            state: WorldState::default(),
        };
        let names: Vec<String> = world
            .target
            .masters
            .iter()
            .chain([&world.target.name])
            .chain(world.source.iter().flat_map(|s| s.masters.iter().chain([&s.name])))
            .cloned()
            .collect();
        for name in names {
            world.intern(&name);
        }
        world
    }

    pub fn with_mapper(self, table: &MapperTable) -> Self {
        let map = table.map.iter().map(|((sp, sl), (tp, tl))| ((sp.as_str(), *sl), (tp.as_str(), *tl)));
        self.with_mapper_entries(table, map)
    }

    /// [`Self::with_mapper`] with the mappings taken from `map`; `table.map` is ignored.
    pub fn with_mapper_entries<'n>(self, table: &MapperTable, map: impl IntoIterator<Item = ((&'n str, u32), (&'n str, u32))>) -> Self {
        self.with_mapper_symbols(table, map, |name| name)
    }

    pub fn with_mapper_symbols<'n, K: Copy + Eq + std::hash::Hash>(
        mut self,
        table: &MapperTable,
        map: impl IntoIterator<Item = ((K, u32), (K, u32))>,
        name: impl Fn(K) -> &'n str,
    ) -> Self {
        let mut ids = FxHashMap::default();
        let mut id = |world: &mut Self, symbol: K| *ids.entry(symbol).or_insert_with(|| world.intern(name(symbol)));
        for ((sp, sl), (tp, tl)) in map {
            let source = FormKey { plugin: id(&mut self, sp), local: sl };
            let target = FormKey { plugin: id(&mut self, tp), local: tl };
            self.mapper.insert(source, target);
        }
        // 0: a table with no allocator state (a bare mapping list) keeps the world's own window.
        if table.next_object_id != 0 {
            self.next_object_id = table.next_object_id;
        }
        self.floor = table.floor.max(FIRST_ALLOCATION_ID);
        self.preserve_source_ids = table.preserve_source_ids;
        self.source_plugins = table.source_plugins.iter().map(|plugin| self.intern(plugin)).collect();
        self.moved_plugins = table.moved_plugins.iter().map(|plugin| self.intern(plugin)).collect();
        self.used.extend(table.used.iter().chain(&table.leased));
        self.reserved.extend(table.reserved.iter().filter(|id| !self.used.contains(*id)));
        self
    }

    pub fn with_converter_ids(mut self, ids: ConverterIds) -> Self {
        self.ids_from = ids.resolved().len();
        self.ids = ids;
        self
    }

    pub fn converter_ids(&self) -> &ConverterIds {
        &self.ids
    }

    /// `load` runs on first use, and only for a localized target.
    pub fn with_strings(self, load: impl FnOnce() -> Option<StringTables> + Send + 'h) -> Self {
        *self.strings_loader.lock().expect("fresh world") = Some(Box::new(load));
        self
    }

    pub fn with_master_strings(mut self, master_strings: Arc<MasterStrings>) -> Self {
        self.master_strings = master_strings;
        self
    }

    pub fn with_state(mut self, state: WorldState) -> Self {
        self.state = state;
        self
    }

    pub fn with_host(mut self, host: &'h mut dyn Host) -> Self {
        self.host = Some(host);
        self
    }

    /// `None` when the target is not localized or has none.
    pub fn strings(&self) -> Option<&StringTables> {
        self.strings
            .get_or_init(|| {
                let load = self.strings_loader.lock().ok()?.take()?;
                load().filter(|_| self.target.is_localized())
            })
            .as_ref()
    }

    /// What rules allocate or set goes into [`Output::strings`].
    pub fn strings_mut(&mut self) -> Option<&mut StringTables> {
        self.strings()?;
        self.strings.get_mut()?.as_mut()
    }

    pub fn with_master_text_strings(mut self, load: impl FnOnce(&[(u32, Option<String>)]) -> Option<StringTables> + Send + Sync + 'h) -> Self {
        self.master_text_strings_loader = Some(Box::new(load));
        self
    }

    /// Loads the projection before the first STRINGS lookup; worlds with full tables keep the lazy loader.
    pub fn prepare_master_text_strings(&mut self, requests: impl FnOnce(&Self) -> Vec<(u32, Option<String>)>) {
        if self.target.is_localized() && self.strings.get().is_none()
            && let Some(load) = self.master_text_strings_loader.take()
        {
            let requests = requests(self);
            self.strings.get_or_init(|| load(&requests));
        }
    }

    /// Master `index`'s tables in its default language; `None` when that master is not localized.
    pub fn master_strings(&self, index: usize) -> Option<&StringTables> {
        let localized = self.masters.get(index).is_some_and(|m| m.is_localized());
        self.master_strings.get(index, localized)
    }

    /// ASCII case-insensitive; interns `name` when new.
    pub fn intern(&mut self, name: &str) -> u32 {
        self.plugin_id(name).unwrap_or_else(|| {
            let id = self.names.len() as u32;
            self.names.push(name.to_string());
            self.name_index.insert(name.to_ascii_lowercase(), id);
            id
        })
    }

    pub fn name(&self, fk: FormKey) -> &str {
        &self.names[fk.plugin as usize]
    }

    pub fn plugin_id(&self, name: &str) -> Option<u32> {
        self.name_index.get(&name.to_ascii_lowercase()).copied()
    }

    pub fn named(&self, fk: FormKey) -> NamedKey {
        (self.name(fk).to_string(), fk.local)
    }

    pub fn from_named(&mut self, (plugin, local): &NamedKey) -> FormKey {
        FormKey { plugin: self.intern(plugin), local: *local }
    }

    fn resolve(&self, raw: u32, masters: &[String], own: &str) -> FormKey {
        let name = masters.get((raw >> 24) as usize).map(String::as_str).unwrap_or(own);
        FormKey { plugin: self.plugin_id(name).expect("names interned at construction"), local: raw & MAX_LOCAL }
    }

    /// Indices past the master list mean the target itself.
    pub fn target_key(&self, raw: u32) -> FormKey {
        self.resolve(raw, &self.target.masters, &self.target.name)
    }

    pub fn source_key(&self, raw: u32) -> FormKey {
        let source = self.source.as_ref().expect("source plugin");
        self.resolve(raw, &source.masters, &source.name)
    }

    /// `None` when its plugin is not in the target's master table.
    pub fn target_raw(&self, fk: FormKey) -> Option<u32> {
        let name = self.name(fk);
        let index = match self.target.masters.iter().position(|m| m.eq_ignore_ascii_case(name)) {
            Some(i) => i as u32,
            None if name.eq_ignore_ascii_case(&self.target.name) => self.target.own_index(),
            None => return None,
        };
        Some((index << 24) | fk.local)
    }

    pub fn preserve_source_ids(&self) -> bool {
        self.preserve_source_ids
    }

    pub fn is_target_plugin(&self, fk: FormKey) -> bool {
        self.name(fk).eq_ignore_ascii_case(&self.target.name)
    }

    pub fn map_source(&self, fk: FormKey) -> Option<FormKey> {
        self.mapper.get(&fk).copied()
    }

    /// Every mapping, in no particular order.
    pub fn mappings(&self) -> impl Iterator<Item = (FormKey, FormKey)> + '_ {
        self.mapper.iter().map(|(s, t)| (*s, *t))
    }

    /// A target in the output plugin also claims its object id.
    pub fn add_mapping(&mut self, source: FormKey, target: FormKey) {
        if self.is_target_plugin(target) {
            self.used.insert(target.local);
        }
        self.mapper.insert(source, target);
        self.new_mappings.push((source, target));
    }

    /// The existing mapping, else the vanilla record with the same EditorID that the host's remap gates allow, else the
    /// source object id (when `preserve_source_ids` lets it and `source` is a source plugin's record, never a synthetic
    /// key), else the id its `moved|<source form>` key holds, else a fresh id.
    pub fn allocate_or_resolve(&mut self, source: FormKey, editor_id: Option<&str>, sig: Sig) -> FormKey {
        self.try_allocate_or_resolve(source, editor_id, sig).unwrap_or_else(|error| panic!("{error}"))
    }

    /// [`World::allocate_or_resolve`] that errors instead of panicking on a full window or a taken `moved` key.
    pub fn try_allocate_or_resolve(&mut self, source: FormKey, editor_id: Option<&str>, sig: Sig) -> Result<FormKey, ConversionError> {
        if let Some(existing) = self.map_source(source) {
            return Ok(existing);
        }
        let named = self.named(source);
        if let (Some(editor_id), Some(host)) = (editor_id, self.host.as_deref())
            && let Some(vanilla) = host.vanilla_for(&named, editor_id, sig)
        {
            let vanilla = self.from_named(&vanilla);
            self.mapper.insert(source, vanilla);
            self.new_mappings.push((source, vanilla));
            return Ok(vanilla);
        }
        // A graft reservation is the source record's own id, so `reserved` does not stop it; a floor above 0x800
        // bounds the converter id window, which no source id may enter.
        let local = source.local;
        let preserves = self.preserve_source_ids && self.source_plugins.contains(&source.plugin);
        let keeps_source_id = preserves
            && local >= FIRST_ALLOCATION_ID
            && (self.floor <= FIRST_ALLOCATION_ID || local < self.floor)
            && !self.used.contains(&local)
            && !self.target.owns(local);
        let local = if keeps_source_id {
            self.used.insert(source.local);
            self.allocated.push(source.local);
            source.local
        } else if preserves || (self.preserve_source_ids && self.moved_plugins.contains(&source.plugin)) {
            // A source record that cannot keep its own id gets a key-held id, stable from run to run.
            let key = ConverterKey::new("moved", form(self.name(source), source.local));
            self.keyed_local(&key)?
        } else {
            self.try_allocate()? & MAX_LOCAL
        };
        let name = self.target.name.clone();
        let target = FormKey { plugin: self.intern(&name), local };
        self.mapper.insert(source, target);
        self.new_mappings.push((source, target));
        Ok(target)
    }

    pub fn allocate_for(&mut self, source: FormKey) -> FormKey {
        self.allocate_or_resolve(source, None, [0; 4])
    }

    pub fn try_allocate_for(&mut self, source: FormKey) -> Result<FormKey, ConversionError> {
        self.try_allocate_or_resolve(source, None, [0; 4])
    }

    /// A converter-made record's id by its stable `key` ([`crate::converter_ids`]): the existing mapping of `source`,
    /// else the id the key took earlier in the run, else its registry id, else a fresh window id.
    pub fn allocate_keyed(&mut self, source: FormKey, key: &ConverterKey) -> Result<FormKey, ConversionError> {
        if let Some(existing) = self.map_source(source) {
            return Ok(existing);
        }
        let local = self.keyed_local(key)?;
        let plugin = self.target.name.clone();
        let target = FormKey { plugin: self.intern(&plugin), local };
        self.mapper.insert(source, target);
        self.new_mappings.push((source, target));
        Ok(target)
    }

    fn keyed_local(&mut self, key: &ConverterKey) -> Result<u32, ConversionError> {
        let plugin = self.target.name.clone();
        let mut cursor = Cursor::new(self.next_object_id, self.floor);
        let (used, reserved, target) = (&self.used, &self.reserved, &self.target);
        let taken = |id: u32| used.contains(&id) || reserved.contains(&id) || target.owns(id);
        let local = self.ids.resolve(key, &plugin, taken, || cursor.take(taken)).map_err(ConversionError::InvalidData)?;
        self.next_object_id = cursor.next;
        if self.used.insert(local) {
            self.allocated.push(local);
        }
        Ok(local)
    }

    pub fn find_vanilla(&mut self, editor_id: &str, sig: Sig) -> Option<FormKey> {
        let found = self.host.as_deref()?.find_vanilla(editor_id, sig)?;
        Some(self.from_named(&found))
    }

    /// `None` when its plugin is outside the target and its masters.
    pub fn exists(&self, fk: FormKey) -> Option<bool> {
        let name = self.name(fk);
        if name.eq_ignore_ascii_case(&self.target.name) {
            return Some(self.contains((self.target.own_index() << 24) | fk.local));
        }
        self.masters.iter().find(|m| m.name.eq_ignore_ascii_case(name)).map(|m| m.owns(fk.local))
    }

    pub fn contains(&self, raw: u32) -> bool {
        !self.deleted.contains(&raw) && (self.target.contains(raw) || self.edits.contains_key(&raw))
    }

    /// Current state of a target record: the latest committed edit, else the file bytes.
    pub fn target_record(&self, raw: u32) -> Option<Rec> {
        if self.deleted.contains(&raw) {
            return None;
        }
        self.edits.get(&raw).cloned().or_else(|| self.target.read(raw))
    }

    pub fn with_target_subrecords<T>(&self, raw: u32, inspect: impl FnOnce(Subrecords<'_>) -> T) -> Option<T> {
        if self.deleted.contains(&raw) {
            return None;
        }
        if let Some(rec) = self.edits.get(&raw) {
            return Some(inspect(Subrecords::parsed(&rec.subs)));
        }
        self.target.with_subrecords(raw, inspect)
    }

    /// The record `fk` names: the target's own record or override first, then the master that owns it.
    pub fn record(&self, fk: FormKey) -> Option<Rec> {
        if let Some(rec) = self.target_raw(fk).and_then(|raw| self.target_record(raw)) {
            return Some(rec);
        }
        let master = self.masters.iter().find(|m| m.name.eq_ignore_ascii_case(self.name(fk)))?;
        master.read((master.own_index() << 24) | fk.local)
    }

    pub fn source_record(&self, fk: FormKey) -> Option<Rec> {
        let source = self.source.as_ref()?;
        let name = self.name(fk);
        // A winning snapshot (Oblivion) carries its masters' records under their own indices.
        let index = if name.eq_ignore_ascii_case(&source.name) {
            source.own_index()
        } else {
            source.masters.iter().position(|m| m.eq_ignore_ascii_case(name))? as u32
        };
        source.read((index << 24) | fk.local)
    }

    /// Target FormIDs of `sig` in file order, then the ones rules appended; deleted ones excluded.
    pub fn target_form_ids(&self, sig: &Sig) -> Vec<u32> {
        let appended = self.appended.iter().filter(|id| self.edits.get(id).is_some_and(|r| r.sig == *sig));
        let file = self.target.form_ids(sig).iter().filter(|id| !self.deleted.contains(id) && !self.moved.contains(id));
        file.chain(appended).copied().collect()
    }

    /// Where a rule placed or moved the record, else where the file has it.
    pub fn group_path(&self, raw: u32) -> &[GroupKey] {
        self.placement.get(&raw).map_or_else(|| self.target.group_path(raw), Vec::as_slice)
    }

    /// Later commits of the same FormID win; a FormID the target does not have yet (a master override) is appended at
    /// the end of its signature's top group.
    pub fn commit(&mut self, changed: Vec<Rec>) {
        for rec in changed {
            let id = rec.form_id;
            if !self.target.contains(id) && !self.edits.contains_key(&id) {
                self.appended.push(id);
            }
            self.edits.insert(id, rec);
        }
    }

    pub fn add(&mut self, rec: Rec) {
        if let Err(e) = self.try_add(rec) {
            panic!("{e}");
        }
    }

    /// [`World::add`] that errors, instead of panicking, on a FormID the target file or an edit already has.
    pub fn try_add(&mut self, rec: Rec) -> Result<(), ConversionError> {
        if self.target.contains(rec.form_id) || self.edits.contains_key(&rec.form_id) {
            return Err(ConversionError::Conflict(format!("{:08X} already exists", rec.form_id)));
        }
        self.appended.push(rec.form_id);
        self.edits.insert(rec.form_id, rec);
        Ok(())
    }

    pub fn add_in_group(&mut self, rec: Rec, group: Vec<GroupKey>) {
        self.placement.insert(rec.form_id, group);
        self.add(rec);
    }

    /// Store a projected child before its final append order is known. Returns any prior edit.
    pub fn stage_projected_child(&mut self, rec: Rec) -> Option<Rec> {
        self.edits.insert(rec.form_id, rec)
    }

    pub fn append_staged_in_group(&mut self, id: u32, group: Vec<GroupKey>) {
        debug_assert!(self.edits.contains_key(&id));
        self.appended.push(id);
        self.placement.insert(id, group);
    }

    pub fn add_first_in_group(&mut self, rec: Rec, group: Vec<GroupKey>) {
        self.first.insert(rec.form_id);
        self.add_in_group(rec, group);
    }

    pub fn ensure_group(&mut self, path: Vec<GroupKey>) {
        self.ensure_groups.push(path);
    }

    /// The window's ids for code that reads the world while it picks ids: the ids [`World::allocate`] would hand
    /// out, past any `also_taken`. Claim them with [`World::reserve`] afterwards.
    pub fn fresh_ids(&self) -> FreshIds<'_> {
        FreshIds { used: &self.used, reserved: &self.reserved, target: &self.target, cursor: Cursor::new(self.next_object_id, self.floor) }
    }

    /// For writers that pick ids past the highest one without [`World::allocate`].
    pub fn raise_header_next_object_id(&mut self, next: u32) {
        self.header_next_object_id = Some(self.header_next_object_id.map_or(next, |n| n.max(next)));
    }

    pub fn move_to_end(&mut self, rec: Rec) {
        let id = rec.form_id;
        assert!(self.target_record(id).is_some(), "{id:08X} does not exist");
        if self.target.contains(id) && !self.placement.contains_key(&id) {
            let path = self.target.group_path(id);
            if !(path.len() == 1 && path[0].kind == 0 && path[0].label == rec.sig) {
                self.placement.insert(id, path.to_vec());
            }
            self.moved.insert(id);
        }
        self.appended.retain(|a| *a != id);
        self.appended.push(id);
        self.edits.insert(id, rec);
    }

    /// Puts `rec` at the end of `group`, replacing the target's record with its FormID (a deleted one included).
    pub fn place_in_group(&mut self, rec: Rec, group: Vec<GroupKey>) {
        let id = rec.form_id;
        if self.target.contains(id) {
            self.deleted.remove(&id);
            self.moved.insert(id);
        }
        if self.edits.contains_key(&id) {
            self.appended.retain(|a| *a != id);
        }
        self.appended.push(id);
        self.placement.insert(id, group);
        self.edits.insert(id, rec);
    }

    /// Deletes the cell-children groups (type 6) whose label's object id is in `object_ids`, and their target records.
    pub fn delete_cell_children(&mut self, object_ids: &FxHashSet<u32>) {
        let in_dropped = |path: &[GroupKey]| path.iter().any(|g| g.kind == 6 && object_ids.contains(&(u32::from_le_bytes(g.label) & MAX_LOCAL)));
        let records: Vec<u32> = self.target.all_form_ids().filter(|id| in_dropped(self.target.group_path(*id))).collect();
        for id in records {
            self.delete(id);
        }
        self.dropped_cell_children.extend(object_ids);
    }

    pub fn delete(&mut self, raw: u32) {
        self.edits.remove(&raw);
        self.appended.retain(|id| *id != raw);
        self.moved.remove(&raw);
        self.placement.remove(&raw);
        if self.target.contains(raw) {
            self.deleted.insert(raw);
        }
    }

    /// A fresh FormID from the converter id window: the highest free object id at or below the cursor, never below the
    /// floor. Set rules call this serially, so allocation order is deterministic.
    pub fn allocate(&mut self) -> u32 {
        self.try_allocate().unwrap_or_else(|error| panic!("{error}"))
    }

    /// Errors instead of panicking on a full window.
    pub fn try_allocate(&mut self) -> Result<u32, ConversionError> {
        let mut cursor = Cursor::new(self.next_object_id, self.floor);
        let (used, reserved, target) = (&self.used, &self.reserved, &self.target);
        let next = cursor.take(|id| used.contains(&id) || reserved.contains(&id) || target.owns(id));
        self.next_object_id = cursor.next;
        let next = next.ok_or_else(|| ConversionError::InvalidData("object ids exhausted".into()))?;
        self.used.insert(next);
        self.allocated.push(next);
        Ok((self.target.own_index() << 24) | next)
    }

    /// These object ids are never allocated or preserved afterwards, and the run's mapper records them as used.
    pub fn reserve(&mut self, object_ids: impl IntoIterator<Item = u32>) {
        for id in object_ids {
            if self.used.insert(id) {
                self.allocated.push(id);
            }
        }
    }

    pub fn next_object_id(&self) -> u32 {
        self.next_object_id
    }

    pub fn edits(&self) -> &FxHashMap<u32, Rec> {
        &self.edits
    }

    fn host(&mut self) -> Result<&mut (dyn Host + 'h), ConversionError> {
        let mappings: Vec<(NamedKey, NamedKey)> =
            self.new_mappings[self.synced.0..].iter().map(|(s, t)| (self.named(*s), self.named(*t))).collect();
        let (strings, cursor) = match self.strings.get().and_then(Option::as_ref) {
            Some(tables) => tables.touched_since(self.synced.1),
            None => (Vec::new(), self.synced.1),
        };
        self.synced = (self.new_mappings.len(), cursor);
        let host = self.host.as_deref_mut().ok_or(ConversionError::MissingHost)?;
        host.sync(&mappings, &strings);
        Ok(host)
    }

    fn import_host_strings(&mut self) {
        let Some(host) = self.host.as_deref_mut() else { return };
        let rows = host.take_strings();
        if rows.is_empty() {
            return;
        }
        let tables = self.strings_mut().expect("the host allocated strings in a target without tables");
        for (id, texts, kind) in rows {
            for (language, text) in texts {
                tables.set(&language, id, text);
            }
            if let Some(kind) = kind {
                tables.set_kind(id, kind);
            }
        }
        self.synced.1 = self.strings.get().and_then(Option::as_ref).map_or(0, |t| t.touched_since(usize::MAX).1);
    }

    fn with_host_call<T>(&mut self, call: impl FnOnce(&mut (dyn Host + 'h)) -> Result<T, ConversionError>) -> Result<T, ConversionError> {
        let result = call(self.host()?);
        self.import_host_strings();
        result
    }

    pub fn project_source_record(&mut self, source: FormKey, target: FormKey) -> Result<Rec, ConversionError> {
        let (source, target) = (self.named(source), self.named(target));
        self.with_host_call(|host| host.project_source_record(&source, &target))
    }

    pub fn source_form_keys(&mut self, source: FormKey) -> Result<Vec<FormKey>, ConversionError> {
        let source = self.named(source);
        let keys = self.with_host_call(|host| host.source_form_keys(&source))?;
        Ok(keys.iter().map(|k| self.from_named(k)).collect())
    }

    pub fn source_text(&mut self, source: FormKey, sig: Sig) -> Result<Option<String>, ConversionError> {
        let source = self.named(source);
        self.with_host_call(|host| host.source_text(&source, sig))
    }

    pub fn master_record_for_target(&mut self, target: FormKey) -> Result<Rec, ConversionError> {
        let target = self.named(target);
        self.with_host_call(|host| host.master_record_for_target(&target))
    }

    pub fn encode_target_record(&mut self, rec: Rec) -> Result<Rec, ConversionError> {
        self.with_host_call(|host| host.encode_target_record(rec))
    }

    /// `None` without a host.
    pub fn target_asset(&mut self, relative: &str) -> Result<Option<std::path::PathBuf>, ConversionError> {
        if self.host.is_none() {
            return Ok(None);
        }
        self.with_host_call(|host| host.target_asset(relative))
    }

    /// `None` without a host.
    pub fn converted_master_material_swap(&mut self, model: &str, index: u32, replacement: &str, textures: [&str; 3]) -> Result<Option<String>, ConversionError> {
        if self.host.is_none() {
            return Ok(None);
        }
        self.with_host_call(|host| host.converted_master_material_swap(model, index, replacement, textures))
    }

    /// A committed record equal to its file bytes is not a change.
    pub fn into_output(self) -> Output {
        self.into_output_and_target().0
    }

    /// Hands back the target so a caller can reuse it after a read-only rule.
    pub fn into_output_and_target(mut self) -> (Output, Plugin) {
        let mut existing: Vec<u32> = self
            .edits
            .values()
            .filter(|rec| {
                self.target.contains(rec.form_id)
                    && !self.moved.contains(&rec.form_id)
                    && self.target.read(rec.form_id).as_ref() != Some(*rec)
            })
            .map(|rec| rec.form_id)
            .collect();
        existing.sort_unstable();
        let changed: Vec<Rec> = existing.into_iter().map(|id| self.edits.remove(&id).expect("existing edit")).collect();
        let mut added: Vec<Rec> = Vec::with_capacity(self.appended.len());
        let mut added_indices: Option<FxHashMap<u32, usize>> = None;
        for &id in &self.appended {
            let rec = if let Some(rec) = self.edits.remove(&id) {
                rec
            } else if let Ok(at) = changed.binary_search_by_key(&id, |rec| rec.form_id) {
                changed[at].clone()
            } else {
                // Only repeated IDs need an index into the records already moved out of edits.
                let indices = added_indices.get_or_insert_with(|| added.iter().enumerate().map(|(i, rec)| (rec.form_id, i)).collect());
                added[indices[&id]].clone()
            };
            if let Some(indices) = &mut added_indices {
                indices.insert(id, added.len());
            }
            added.push(rec);
        }
        let mut deletes: Vec<u32> = self.deleted.iter().chain(&self.moved).copied().collect();
        deletes.sort_unstable();
        let mappings = self.new_mappings.iter().map(|(s, t)| (self.named(*s), self.named(*t))).collect();
        let strings = self.strings.get().and_then(Option::as_ref).map(StringTables::touched_state).unwrap_or_default();
        let output = Output {
            changed,
            added,
            deletes,
            placement: self.placement,
            first: self.first,
            ensure_groups: self.ensure_groups,
            dropped_cell_children: self.dropped_cell_children,
            header_next_object_id: self.header_next_object_id,
            allocated: self.allocated,
            converter_ids: self.ids.resolved()[self.ids_from..].to_vec(),
            mappings,
            strings,
            state: self.state,
        };
        (output, self.target)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_moves_unique_payloads_and_preserves_repeated_appends() {
        use crate::plugin::Sub;

        let rec = |id, marker| Rec {
            sig: *b"REFR",
            form_id: id,
            flags: 0,
            version_control: 0,
            form_version: 131,
            version2: 0,
            subs: vec![Sub { sig: *b"EDID", data: vec![marker] }],
        };
        let target = Plugin::from_records("Out.esm", &[], &[rec(1, 10), rec(1, 20), rec(3, 30)]).unwrap();
        let mut world = World::new(target, Vec::new(), None);
        let changed = rec(1, 40);
        let changed_bytes = changed.subs[0].data.as_ptr();
        let added = rec(2, 60);
        let added_bytes = added.subs[0].data.as_ptr();
        world.commit(vec![changed]);
        world.append_staged_in_group(1, Vec::new());
        world.add(rec(2, 50));
        world.commit(vec![added]);
        world.append_staged_in_group(2, Vec::new());
        world.place_in_group(rec(3, 70), Vec::new());
        world.append_staged_in_group(1, Vec::new());
        let output = world.into_output();
        assert_eq!(output.changed, [rec(1, 40)]);
        assert_eq!(output.added, [rec(1, 40), rec(2, 60), rec(2, 60), rec(3, 70), rec(1, 40)]);
        assert_eq!(output.deletes, [3]);
        assert_eq!(output.changed[0].subs[0].data.as_ptr(), changed_bytes);
        assert_eq!(output.added[1].subs[0].data.as_ptr(), added_bytes);
    }

    #[test]
    fn plugin_ids_stay_distinct_past_u16() {
        let target = Plugin::from_records("Out.esm", &["Fallout4.esm"], &[]).unwrap();
        let mut world = World::new(target, Vec::new(), None);
        let ids: Vec<u32> = (0..70_000).map(|i| world.intern(&format!("__synth_{i}__"))).collect();
        assert_eq!(world.intern("FALLOUT4.ESM"), world.plugin_id("fallout4.esm").unwrap());
        assert_eq!(world.name(FormKey { plugin: ids[69_999], local: 0 }), "__synth_69999__");
        assert_eq!(world.plugin_id("__SYNTH_65536__"), Some(ids[65_536]));
    }

    #[test]
    fn mapper_symbols_resolve_once_and_keep_case_insensitive_overrides() {
        let target = Plugin::from_records("Out.esm", &["Master.esm"], &[]).unwrap();
        let names = ["SOURCE.esm", "Out.esm", "source.esm", "Master.esm"];
        let calls = std::cell::Cell::new(0);
        let map = [((0usize, 0x810), (1, 0x811)), ((0, 0x812), (1, 0x813)), ((2, 0x810), (3, 0x814))];
        let world = World::new(target, vec![], None).with_mapper_symbols(&MapperTable::default(), map, |symbol| {
            calls.set(calls.get() + 1);
            names[symbol]
        });
        assert_eq!(calls.get(), names.len());
        let source = world.plugin_id("source.esm").unwrap();
        let key = |local| FormKey { plugin: source, local };
        assert_eq!(world.map_source(key(0x810)), Some(FormKey { plugin: world.plugin_id("Master.esm").unwrap(), local: 0x814 }));
        assert_eq!(world.map_source(key(0x812)), Some(FormKey { plugin: world.plugin_id("Out.esm").unwrap(), local: 0x813 }));
    }

    fn rec(sig: &Sig, form_id: u32) -> Rec {
        Rec { sig: *sig, form_id, flags: 0, version_control: 0, form_version: 131, version2: 0, subs: Vec::new() }
    }

    fn eager_allocate(world: &mut World<'_>) -> u32 {
        let mut next = world.next_object_id;
        while world.used.contains(&next) || world.reserved.contains(&next) {
            next -= 1;
        }
        assert!(next >= world.floor, "object ids exhausted");
        world.used.insert(next);
        world.allocated.push(next);
        world.next_object_id = next - 1;
        (world.target.own_index() << 24) | next
    }

    #[test]
    fn allocation_matches_eager_target_ids_with_dynamic_reservations() {
        for own in [1u32, 0xFE, 0xFD] {
            let raw = own << 24;
            let mut deleted = rec(b"KYWD", raw | 0x80D);
            deleted.flags = crate::plugin::FLAG_DELETED;
            let target = Plugin::from_records("Out.esm", &["Master.esm"], &[
                rec(b"KYWD", 0x80F), rec(b"KYWD", raw | 0x80E), deleted,
                rec(b"KYWD", raw | 0x80C), rec(b"KYWD", raw | 0x80C),
            ]).unwrap();
            let previous_target = Plugin::from_bytes("Out.esm", target.bytes().to_vec()).unwrap();
            let mut previous = World::new(previous_target, Vec::new(), None);
            previous.reserved.extend(previous.target.own_object_ids());
            let current = World::new(target, Vec::new(), None);
            assert!(current.reserved.is_empty());
            let table = MapperTable {
                next_object_id: 0x80F, floor: 0x800, used: vec![0x80B], reserved: vec![0x80A, 0x805], leased: vec![0x809],
                preserve_source_ids: true, source_plugins: vec!["Src.esm".into()], ..MapperTable::default()
            };
            let mut previous = previous.with_mapper(&table);
            let mut current = current.with_mapper(&table);
            for world in [&mut previous, &mut current] {
                world.delete(raw | 0x80D);
                world.reserve([0x808, 0x808, 0x809]);
                let source = world.intern("Src.esm");
                assert_eq!(world.allocate_for(FormKey { plugin: source, local: 0x80A }).local, 0x80A, "a graft reservation keeps its source");
                assert_eq!(world.allocate_for(FormKey { plugin: source, local: 0x80E }).local, 0x80F, "the target's own 0x80E is not free");
                let target = world.plugin_id("Out.esm").unwrap();
                world.add_mapping(FormKey { plugin: source, local: 0x900 }, FormKey { plugin: target, local: 0x807 });
            }
            let expected = [0x806, 0x804, 0x803];
            for local in expected {
                let old_id = eager_allocate(&mut previous);
                let new_id = current.allocate();
                assert_eq!(new_id, old_id);
                assert_eq!(new_id, raw | local);
                previous.add(rec(b"KYWD", old_id));
                current.add(rec(b"KYWD", new_id));
            }
            assert_eq!(current.next_object_id(), previous.next_object_id());
            let old = previous.into_output();
            let new = current.into_output();
            assert_eq!(new.allocated, old.allocated);
            assert_eq!(new.mappings, old.mappings);
            assert_eq!(new.changed, old.changed);
            assert_eq!(new.added, old.added);
            assert_eq!(new.deletes, old.deletes);
        }
    }

    #[test]
    fn allocation_goes_top_down_and_stops_at_the_floor() {
        let exhausted = |world: &mut World<'_>| {
            assert_eq!(world.try_allocate().unwrap_err().to_string(), "object ids exhausted");
            let source = world.intern("__synthetic__");
            assert!(world.try_allocate_for(FormKey { plugin: source, local: 1 }).is_err(), "an error, not a panic");
        };
        let target = Plugin::from_records("Out.esm", &["Master.esm"], &[rec(b"KYWD", 0x0100_0000 | MAX_LOCAL)]).unwrap();
        let mut world = World::new(target, Vec::new(), None);
        assert_eq!(world.next_object_id(), MAX_LOCAL, "a world without a mapper starts at the top of the window");
        assert_eq!(world.allocate(), 0x0100_0000 | (MAX_LOCAL - 1), "past the target's own record");
        let target = Plugin::from_records("Out.esm", &["Master.esm"], &[rec(b"KYWD", 0x0100_0901)]).unwrap();
        let mut world = World::new(target, Vec::new(), None).with_mapper(&MapperTable { next_object_id: 0x902, floor: 0x900, ..MapperTable::default() });
        assert_eq!([world.allocate(), world.allocate()], [0x0100_0902, 0x0100_0900]);
        exhausted(&mut world);
        assert_eq!(world.into_output().allocated, [0x902, 0x900]);
    }

    #[test]
    fn keyed_allocation_takes_the_registry_id_and_new_keys_go_below_the_registry() {
        use crate::converter_ids::{Registry, form};
        let key = |n| ConverterKey::new("ECZN", form("SeventySix.esm", n));
        let registry = Registry::from_entries(vec![RegistryEntry { key: key(1), plugin: "Out.esm".into(), object_id: 0xFF_FF00 }]).unwrap();
        let ids = ConverterIds::new(Arc::new(registry));
        let start = ids.registry().cursor_start("Out.esm");
        let target = Plugin::from_records("Out.esm", &["Fallout4.esm"], &[]).unwrap();
        let mut world = World::new(target, Vec::new(), None)
            .with_mapper(&MapperTable { next_object_id: start, floor: 0x800, ..MapperTable::default() })
            .with_converter_ids(ids);
        let synth = world.intern("__synth__");
        let fresh = world.allocate_keyed(FormKey { plugin: synth, local: 2 }, &key(2)).unwrap();
        let pinned = world.allocate_keyed(FormKey { plugin: synth, local: 1 }, &key(1)).unwrap();
        assert_eq!((pinned.local, fresh.local), (0xFF_FF00, 0xFF_FEFF));
        assert_eq!(world.allocate_keyed(FormKey { plugin: synth, local: 1 }, &key(1)).unwrap(), pinned, "the mapping is reused");
        assert_eq!(world.allocate() & MAX_LOCAL, 0xFF_FEFE, "unkeyed ids share the window below");
        let output = world.into_output();
        assert_eq!(output.converter_ids.iter().map(|e| e.object_id).collect::<Vec<_>>(), [0xFF_FEFF, 0xFF_FF00]);
    }

    /// SeventySix.esm: ECZN `__synth_eczn__:2E4F7C` sat on source LCTN 2E4F7C's id and 1,966 cloned NPC_ at 0x800+.
    #[test]
    fn only_a_source_plugins_record_keeps_its_source_id() {
        let target = Plugin::from_records("Out.esm", &["Fallout4.esm"], &[]).unwrap();
        let table = MapperTable { next_object_id: 0xFF_FFFF, floor: 0x97_6162, preserve_source_ids: true, source_plugins: vec!["SeventySix.esm".into()], ..MapperTable::default() };
        let mut world = World::new(target, Vec::new(), None).with_mapper(&table);
        let synthetic = world.intern("__synth_eczn__");
        let source = world.intern("seventysix.esm");
        assert_eq!(world.allocate_for(FormKey { plugin: synthetic, local: 0x2E_4F7C }).local, 0xFF_FFFF, "first, yet no claim on the id");
        assert_eq!(world.allocate_for(FormKey { plugin: source, local: 0x2E_4F7C }).local, 0x2E_4F7C, "the real source keeps it");
        assert_eq!(world.allocate_for(FormKey { plugin: source, local: 0x97_6162 }).local, 0xFF_FFFE, "never inside the window");
    }

    #[test]
    fn a_moved_source_record_takes_the_id_its_key_holds() {
        use crate::converter_ids::Registry;
        let moved = |local| ConverterKey::new("moved", form("SeventySix.esm", local));
        let registry = Registry::from_entries(vec![RegistryEntry { key: moved(0x97_6162), plugin: "Out.esm".into(), object_id: 0xFF_FF00 }]).unwrap();
        let ids = ConverterIds::new(Arc::new(registry));
        let target = Plugin::from_records("Out.esm", &["Fallout4.esm"], &[]).unwrap();
        let table = MapperTable {
            next_object_id: ids.registry().cursor_start("Out.esm"),
            floor: 0x97_6162,
            preserve_source_ids: true,
            source_plugins: vec!["SeventySix.esm".into()],
            ..MapperTable::default()
        };
        let mut world = World::new(target, Vec::new(), None).with_mapper(&table).with_converter_ids(ids);
        let source = world.intern("seventysix.esm");
        assert_eq!(world.allocate() & MAX_LOCAL, 0xFF_FEFF, "fresh ids stay below the registry");
        assert_eq!(world.allocate_for(FormKey { plugin: source, local: 0x97_6162 }).local, 0xFF_FF00);
        assert_eq!(world.allocate_for(FormKey { plugin: source, local: 0x97_6163 }).local, 0xFF_FEFE);
        let output = world.into_output();
        let keyed: Vec<(&str, u32)> = output.converter_ids.iter().map(|e| (e.key.as_str(), e.object_id)).collect();
        assert_eq!(keyed, [("moved|seventysix.esm:976162", 0xFF_FF00), ("moved|seventysix.esm:976163", 0xFF_FEFE)]);
    }

    #[test]
    fn a_record_of_a_moved_plugin_takes_its_moved_key() {
        let target = Plugin::from_records("Oblivion.esm", &[], &[]).unwrap();
        let table = MapperTable {
            next_object_id: 0xFF_FFFF,
            floor: 0x800,
            preserve_source_ids: true,
            source_plugins: vec!["Oblivion.esm".into()],
            moved_plugins: vec!["DLCShiveringIsles.esp".into()],
            ..MapperTable::default()
        };
        // An empty registry: the shipped Oblivion.esm one would move the fresh ids below its own.
        let ids = ConverterIds::new(Arc::new(crate::converter_ids::Registry::from_entries(Vec::new()).unwrap()));
        let mut world = World::new(target, Vec::new(), None).with_mapper(&table).with_converter_ids(ids);
        let isles = world.intern("DLCShiveringIsles.esp");
        let other = world.intern("SomeoneElses.esp");
        assert_eq!(world.allocate_for(FormKey { plugin: isles, local: 0x1234 }).local, 0xFF_FFFF);
        assert_eq!(world.allocate_for(FormKey { plugin: other, local: 0x1234 }).local, 0xFF_FFFE);
        let output = world.into_output();
        let keyed: Vec<(&str, u32)> = output.converter_ids.iter().map(|e| (e.key.as_str(), e.object_id)).collect();
        assert_eq!(keyed, [("moved|dlcshiveringisles.esp:001234", 0xFF_FFFF)], "a plugin outside the source keeps no key");
    }

    #[test]
    fn try_add_refuses_an_existing_form_id_and_contains_follows_edits() {
        let target = Plugin::from_records("Out.esm", &[], &[rec(b"KYWD", 0x0100_0800)]).unwrap();
        let mut world = World::new(target, Vec::new(), None);
        assert!(world.contains(0x0100_0800));
        assert!(world.try_add(rec(b"KYWD", 0x0100_0800)).is_err());
        assert!(world.try_add(rec(b"KYWD", 0x0100_0801)).is_ok());
        assert!(world.contains(0x0100_0801));
        world.delete(0x0100_0800);
        assert!(!world.contains(0x0100_0800));
        assert!(world.try_add(rec(b"KYWD", 0x0100_0800)).is_err(), "a deleted target FormID is not reused");
    }

    #[test]
    fn a_duplicated_form_id_is_listed_under_the_copy_read_gives() {
        // Groups are written in signature order: ATXO first, then DFOB, as in SeventySix.esm.
        let plugin = Plugin::from_records("Src.esm", &[], &[rec(b"ATXO", 0x0009_D234), rec(b"DFOB", 0x0009_D234), rec(b"DFOB", 0x0009_D235)]).unwrap();
        assert_eq!(plugin.read(0x0009_D234).unwrap().sig, *b"DFOB");
        assert!(plugin.form_ids(b"ATXO").is_empty());
        assert_eq!(plugin.form_ids(b"DFOB"), [0x0009_D234, 0x0009_D235]);
        assert_eq!(plugin.group_path(0x0009_D234)[0].label, *b"DFOB");
        assert_eq!(plugin.shadowed(), [(0x0009_D234, *b"ATXO")]);
    }
}

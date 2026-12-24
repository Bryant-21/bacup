//! Pass A's FormKey mapper on `TRec` sites: allocation, the site walk, and the raw VMAD FormID rewrite.
//!
//! The source → target table is `World::mapper` (rules read it in passes P and F). Pass A takes it out of the world
//! for the serial pass ([`Mapper`] borrows it) and puts it back.

use conv_core::converter_ids::{ConverterIds, ConverterKey, Cursor, form};
use conv_core::error::ConversionError;
use std::sync::Arc;

use conv_core::mapper::MapperTable;
use conv_core::plugin::{Plugin, Sig};
use rustc_hash::{FxHashMap, FxHashSet};

use crate::rec::TRec;
use crate::site::{FormKey, PluginNames};

pub const FIRST_ALLOCATION_ID: u32 = 0x800;
const MAX_LOCAL: u32 = 0x00FF_FFFF;
pub const ESS_CLONE_SYNTH_FLOOR: u32 = 0x00F0_0000;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Resolution {
    Strict,
    /// Leave it; it goes to the record's unresolved set for the fixups.
    #[default]
    DeferAndFixup,
}

#[derive(Clone, Debug, Default)]
pub struct MapperOptions {
    pub output: u16,
    pub source: u16,
    pub source_masters: Vec<u16>,
    pub target_masters: Vec<u16>,
    pub use_base_game_assets: bool,
    pub blocked_sigs: Vec<Sig>,
    pub blocked_sources: FxHashSet<FormKey>,
    /// Signatures remapped by name only when the object id matches too.
    pub shared_dna_sigs: Vec<Sig>,
    pub preserve_source_ids: bool,
    pub generated_floor: u32,
    pub resolution: Resolution,
    pub plugin_names: Arc<[String]>,
}

impl MapperOptions {
    pub fn source_key(&self, raw: u32) -> Option<FormKey> {
        if raw == 0 {
            return None;
        }
        let index = (raw >> 24) as usize;
        let plugin = match index.cmp(&self.source_masters.len()) {
            std::cmp::Ordering::Less => self.source_masters[index],
            std::cmp::Ordering::Equal => self.source,
            std::cmp::Ordering::Greater => return None,
        };
        Some(FormKey { plugin, local: raw & MAX_LOCAL })
    }

    pub fn target_raw(&self, key: FormKey) -> Option<u32> {
        if key.local == 0 {
            return Some(0);
        }
        let index = if key.plugin == self.output { self.target_masters.len() } else { self.target_masters.iter().position(|m| *m == key.plugin)? };
        (index <= 0xFF).then(|| ((index as u32) << 24) | (key.local & MAX_LOCAL))
    }

    /// Whether `source` keeps its object id: only a record of the source plugin or its masters does (a synthetic
    /// key never does). When the output is named like a source master (the Oblivion winning snapshot), only that
    /// namespace does, so `(Oblivion.esm, X)` is always output X and no other namespace's colliding local takes it first.
    pub fn preserves(&self, source: FormKey) -> bool {
        self.moves(source) && (source.plugin == self.output || !self.source_masters.contains(&self.output))
    }

    pub fn moves(&self, source: FormKey) -> bool {
        self.preserve_source_ids && (source.plugin == self.source || self.source_masters.contains(&source.plugin))
    }

    pub fn plugin_name(&self, id: u16) -> &str {
        self.plugin_names.get(id as usize).map_or("", String::as_str)
    }

    fn blocks_sig(&self, sig: &Sig) -> bool {
        self.blocked_sigs.iter().any(|b| b.eq_ignore_ascii_case(sig))
    }

    fn shared_dna_only(&self, sig: &Sig) -> bool {
        self.shared_dna_sigs.iter().any(|b| b.eq_ignore_ascii_case(sig))
    }
}

#[derive(Clone, Debug, Default)]
pub struct EidIndex {
    pub by_eid: FxHashMap<String, Vec<(FormKey, Sig)>>,
}

impl EidIndex {
    /// Every record with a non-empty EDID in `masters`, keyed by the FormKey it defines or overrides. `sigs`: every record signature the masters can hold (the target schema's).
    pub fn from_masters(masters: &[Arc<Plugin>], sigs: &[Sig], names: &mut PluginNames) -> Self {
        use rayon::prelude::*;
        let mut sigs = sigs.to_vec();
        sigs.sort_unstable();
        let mut index = EidIndex::default();
        for master in masters {
            let ids: Vec<(Sig, u32)> = sigs.iter().flat_map(|s| master.form_ids(s).iter().map(move |id| (*s, *id))).collect();
            let found: Vec<Option<(String, u32, Sig)>> = ids
                .par_iter()
                .map(|&(sig, id)| {
                    let rec = master.read(id)?;
                    let eid = crate::default::zstring(rec.first(b"EDID")?);
                    (!eid.is_empty()).then(|| (eid.to_ascii_lowercase(), id, sig))
                })
                .collect();
            let plugins: Vec<u16> = master.masters.iter().map(|m| names.intern(m)).collect();
            let own = names.intern(&master.name);
            for (eid, id, sig) in found.into_iter().flatten() {
                let plugin = plugins.get((id >> 24) as usize).copied().unwrap_or(own);
                index.by_eid.entry(eid).or_default().push((FormKey { plugin, local: id & MAX_LOCAL }, sig));
            }
        }
        index
    }

    /// The vanilla remap index: [`from_masters`](Self::from_masters) over every master except `converted`
    /// (another pair's converted output, FNV.esm under FO3.esm). A converted master inherits most of the
    /// source's EditorIDs, so indexing it would fold thousands of source records onto it by name; its
    /// records are reached only through the mapper seed.
    pub fn from_official_masters(masters: &[Arc<Plugin>], converted: &[String], sigs: &[Sig], names: &mut PluginNames) -> Self {
        let official: Vec<Arc<Plugin>> =
            masters.iter().filter(|master| !converted.iter().any(|name| name.eq_ignore_ascii_case(&master.name))).cloned().collect();
        Self::from_masters(&official, sigs, names)
    }

    pub fn matches(&self, editor_id: &str) -> Option<&[(FormKey, Sig)]> {
        self.by_eid.get(&editor_id.to_ascii_lowercase()).map(Vec::as_slice).filter(|m| !m.is_empty())
    }

    pub fn find(&self, editor_id: &str, sig: &Sig) -> Option<FormKey> {
        self.matches(editor_id)?.iter().find(|(_, s)| s == sig).map(|(k, _)| *k)
    }
}

#[derive(Clone, Debug, Default)]
pub struct MapperState {
    pub options: MapperOptions,
    pub eids: Arc<EidIndex>,
    pub next_object_id: u32,
    pub used: FxHashSet<u32>,
    /// Ids a later phase grafts in: fresh allocation skips them, preservation does not.
    pub reserved: FxHashSet<u32>,
    /// Ids allocated for a later batch: both skip them.
    pub leased: FxHashSet<u32>,
    pub ess_clone_registry: FxHashMap<(u32, u32), FormKey>,
    pub ess_clone_next_local: u32,
    /// While set, every new mapping and claimed id is logged here so the caller can take them back.
    pub journal: Option<Journal>,
    pub converter_ids: ConverterIds,
}

#[derive(Clone, Debug, Default)]
pub struct Journal {
    pub keys: Vec<FormKey>,
    pub used: Vec<u32>,
}

impl MapperState {
    pub fn new(options: MapperOptions, eids: Arc<EidIndex>) -> Self {
        let output = options.plugin_name(options.output);
        let converter_ids = ConverterIds::shipped(output);
        MapperState {
            next_object_id: converter_ids.registry().cursor_start(output),
            converter_ids,
            options,
            eids,
            ess_clone_next_local: ESS_CLONE_SYNTH_FLOOR,
            ..MapperState::default()
        }
    }

    pub fn keyed(&self, key: &ConverterKey) -> Option<FormKey> {
        self.converter_ids.get(key).map(|entry| FormKey { plugin: self.options.output, local: entry.object_id })
    }

    pub fn floor(&self) -> u32 {
        let floor = self.options.generated_floor;
        if floor <= MAX_LOCAL { floor.max(FIRST_ALLOCATION_ID) } else { FIRST_ALLOCATION_ID }
    }

    pub fn to_table(&self, map: &FxHashMap<FormKey, FormKey>, names: &PluginNames) -> MapperTable {
        let named = |k: &FormKey| (names.name(k.plugin).to_string(), k.local);
        MapperTable {
            map: map.iter().map(|(s, t)| (named(s), named(t))).collect(),
            next_object_id: self.next_object_id,
            floor: self.floor(),
            used: self.used.iter().copied().collect(),
            reserved: self.reserved.iter().copied().collect(),
            leased: self.leased.iter().copied().collect(),
            preserve_source_ids: self.options.preserve_source_ids,
            source_plugins: std::iter::once(self.options.source)
                .chain(self.options.source_masters.iter().copied())
                .filter(|&plugin| self.options.preserves(FormKey { plugin, local: 0 }))
                .map(|plugin| names.name(plugin).to_string())
                .collect(),
            moved_plugins: std::iter::once(self.options.source)
                .chain(self.options.source_masters.iter().copied())
                .filter(|&plugin| self.options.moves(FormKey { plugin, local: 0 }) && !self.options.preserves(FormKey { plugin, local: 0 }))
                .map(|plugin| names.name(plugin).to_string())
                .collect(),
        }
    }
}

pub type Unresolved = FxHashSet<FormKey>;

pub struct Mapper<'a> {
    pub state: &'a mut MapperState,
    pub map: &'a mut FxHashMap<FormKey, FormKey>,
}

impl Mapper<'_> {
    pub fn lookup(&self, source: FormKey) -> Option<FormKey> {
        self.map.get(&source).copied()
    }

    fn allocate_local(&mut self) -> Result<u32, ConversionError> {
        let st = &mut *self.state;
        let mut cursor = Cursor::new(st.next_object_id, st.floor());
        let next = cursor.take(|id| st.used.contains(&id) || st.reserved.contains(&id) || st.leased.contains(&id));
        st.next_object_id = cursor.next;
        let next = next.ok_or_else(|| ConversionError::InvalidData("converter id window exhausted: fresh ids reached the source's highest id".into()))?;
        self.claim(next);
        Ok(next)
    }

    fn claim(&mut self, local: u32) {
        if self.state.used.insert(local)
            && let Some(journal) = &mut self.state.journal
        {
            journal.used.push(local);
        }
    }

    fn insert(&mut self, source: FormKey, target: FormKey) {
        if self.map.insert(source, target).is_none()
            && let Some(journal) = &mut self.state.journal
        {
            journal.keys.push(source);
        }
    }

    pub fn allocate_generated(&mut self) -> FormKey {
        FormKey { plugin: self.state.options.output, local: self.allocate_local().unwrap_or_else(|error| panic!("{error}")) }
    }

    /// A converter-made record's id by its stable `key` ([`conv_core::converter_ids`]): the existing mapping of
    /// `source` (the record's own or synthetic source key), else the id the key took earlier in the run, else its
    /// registry id, else a fresh one from the window. Maps `source` to it; [`MapperState::keyed`] finds it by key.
    pub fn allocate_keyed(&mut self, source: FormKey, key: &ConverterKey) -> Result<FormKey, ConversionError> {
        if let Some(existing) = self.lookup(source) {
            return Ok(existing);
        }
        let target = self.allocate_keyed_unmapped(key)?;
        self.insert(source, target);
        Ok(target)
    }

    /// [`Mapper::allocate_keyed`] for a record no source key stands for: no mapping is made, so a run of many
    /// adds no names to the plugin table. [`MapperState::keyed`] finds it by key.
    pub fn allocate_keyed_unmapped(&mut self, key: &ConverterKey) -> Result<FormKey, ConversionError> {
        debug_assert!(self.state.journal.is_none(), "a journal cannot take a keyed id back");
        let local = self.keyed_local(key)?;
        Ok(FormKey { plugin: self.state.options.output, local })
    }

    /// The object id `key` holds in the output plugin: the one it took earlier in the run, else its registry id, else
    /// a fresh one from the window. Claimed outside any journal: a key keeps its id even when the caller takes the
    /// mapping back, so no later fresh id can take it.
    fn keyed_local(&mut self, key: &ConverterKey) -> Result<u32, ConversionError> {
        let st = &mut *self.state;
        let mut cursor = Cursor::new(st.next_object_id, st.floor());
        let (used, reserved, leased) = (&st.used, &st.reserved, &st.leased);
        let taken = |id: u32| used.contains(&id) || reserved.contains(&id) || leased.contains(&id);
        let local = st.converter_ids.resolve(key, st.options.plugin_name(st.options.output), taken, || cursor.take(taken)).map_err(ConversionError::InvalidData)?;
        st.next_object_id = cursor.next;
        st.used.insert(local);
        Ok(local)
    }

    pub fn add_mapping(&mut self, source: FormKey, target: FormKey) {
        if target.plugin == self.state.options.output {
            self.claim(target.local);
        }
        self.insert(source, target);
    }

    /// Existing mapping, else the vanilla record by EditorID (under the gates), else the preserved
    /// source id, else, for a preserved plugin's record, the id its key `moved|<source form>` holds, else the
    /// next free id. `editor_id` is the record's EditorID as written.
    pub fn allocate_or_resolve(&mut self, source: FormKey, editor_id: Option<&str>, sig: Sig) -> FormKey {
        self.try_allocate_or_resolve(source, editor_id, sig).unwrap_or_else(|error| panic!("{error}"))
    }

    pub fn try_allocate_or_resolve(&mut self, source: FormKey, editor_id: Option<&str>, sig: Sig) -> Result<FormKey, ConversionError> {
        if let Some(existing) = self.lookup(source) {
            return Ok(existing);
        }
        if let Some(vanilla) = editor_id.and_then(|e| self.vanilla_remap(source, e, sig)) {
            self.insert(source, vanilla);
            return Ok(vanilla);
        }
        let st = &*self.state;
        // A floor above 0x800 bounds the converter id window, which no source id may enter.
        let below_window = st.options.generated_floor <= FIRST_ALLOCATION_ID || source.local < st.options.generated_floor;
        let (preserves, moves) = (st.options.preserves(source), st.options.moves(source));
        let local = if preserves && source.local >= FIRST_ALLOCATION_ID && below_window && !st.used.contains(&source.local) && !st.leased.contains(&source.local) {
            self.claim(source.local);
            source.local
        } else if moves {
            // A source record that cannot keep its own id (taken, leased, in the window, another namespace's
            // number) keeps one from run to run.
            let key = ConverterKey::new("moved", form(st.options.plugin_name(source.plugin), source.local));
            self.keyed_local(&key)?
        } else {
            self.allocate_local()?
        };
        let target = FormKey { plugin: self.state.options.output, local };
        self.insert(source, target);
        Ok(target)
    }

    pub fn vanilla_remap(&self, source: FormKey, editor_id: &str, sig: Sig) -> Option<FormKey> {
        let o = &self.state.options;
        let marker_static = policy::is_static_marker_editor_id(&sig, editor_id);
        let default_package_list = &sig == b"FLST" && (editor_id.eq_ignore_ascii_case("DefaultCombatMasterPackageList") || editor_id.eq_ignore_ascii_case("DefaultMasterPackageList"));
        let shared_dna_candidate = &sig == b"PACK";
        let allows = allows_remap(o, &sig, editor_id);
        if o.blocked_sources.contains(&source)
            || !(o.use_base_game_assets || &sig == b"LAYR" || marker_static || shared_dna_candidate)
            || !(marker_static || default_package_list || shared_dna_candidate || allows)
        {
            return None;
        }
        let name_only = !o.shared_dna_only(&sig) && (marker_static || default_package_list || allows);
        self.state.eids.find(editor_id, &sig).filter(|t| name_only || t.local & MAX_LOCAL == source.local & MAX_LOCAL)
    }

    /// Rewrites raw FormIDs inside every VMAD, then every FormRef site. Unmapped FormRefs follow the resolution
    /// mode; `Err` only in `Strict` mode.
    pub fn walk(&mut self, rec: &mut TRec) -> Result<Unresolved, ConversionError> {
        let sig = rec.sig;
        for k in 0..rec.subs.len() {
            if rec.subs[k].sig == *b"VMAD" && !rec.sites.iter().any(|s| s.sub as usize == k) {
                let mut data = std::mem::take(&mut rec.subs[k].data);
                self.rewrite_vmad(&mut data, &sig);
                rec.subs[k].data = data;
            }
        }
        let mode = self.state.options.resolution;
        let mut unresolved = Unresolved::default();
        let mut failed = None;
        let map = &*self.map;
        rec.map_form_refs(|key| match map.get(&key) {
            Some(target) => *target,
            None => {
                match mode {
                    Resolution::Strict => {
                        failed.get_or_insert(key);
                    }
                    Resolution::DeferAndFixup => {
                        unresolved.insert(key);
                    }
                }
                key
            }
        });
        match failed {
            Some(key) => Err(ConversionError::InvalidData(format!("unmapped FormKey: local=0x{:06X}", key.local))),
            None => Ok(unresolved),
        }
    }

    pub fn rewrite_raw_formid_at(&self, data: &mut [u8], off: usize) -> Option<bool> {
        let raw = u32_at(data, off)?;
        let o = &self.state.options;
        let source = o.source_key(raw)?;
        let target = self.lookup(source).or_else(|| {
            let target_master = o.target_masters.contains(&source.plugin);
            // Placed records arrive after base-record VMADs: their preserved ids already address the output.
            let deferred_output = o.preserve_source_ids && source.plugin == o.output;
            (target_master || deferred_output).then_some(source)
        })?;
        let target_raw = o.target_raw(target)?;
        if target_raw == raw {
            return Some(false);
        }
        data.get_mut(off..off + 4)?.copy_from_slice(&target_raw.to_le_bytes());
        Some(true)
    }

    pub fn rewrite_vmad(&self, data: &mut [u8], record_sig: &Sig) -> bool {
        let mut changed = false;
        // An unresolved or null object is a valid property: keep walking.
        for at in vmad_object_offsets(data, record_sig) {
            changed |= self.rewrite_raw_formid_at(data, at).unwrap_or(false);
        }
        changed
    }
}

/// Offsets of the object FormIDs in a VMAD payload: scripts, then the INFO/PACK/SCEN, PERK/TERM or QUST
/// tail. A malformed payload yields the offsets read before the fault.
pub fn vmad_object_offsets(data: &[u8], record_sig: &Sig) -> Vec<usize> {
    let mut out = Vec::new();
    let (Some(version), Some(format), Some(scripts)) = (u16_at(data, 0), u16_at(data, 2), u16_at(data, 4)) else { return out };
    if version == 0 || !matches!(format, 1 | 2) {
        return out;
    }
    let mut off = 6;
    for _ in 0..scripts {
        if vmad_script(data, &mut off, format, &mut out).is_none() {
            return out;
        }
    }
    if off < data.len() {
        let _ = match record_sig {
            b"INFO" | b"PACK" | b"SCEN" => skip(&mut off, 2, data.len()).and_then(|_| vmad_script(data, &mut off, format, &mut out)),
            b"PERK" | b"TERM" => skip(&mut off, 1, data.len()).and_then(|_| vmad_script(data, &mut off, format, &mut out)),
            b"QUST" => vmad_quest_tail(data, &mut off, version, format, &mut out),
            _ => None,
        };
    }
    out
}

fn vmad_quest_tail(data: &[u8], off: &mut usize, version: u16, format: u16, out: &mut Vec<usize>) -> Option<()> {
    skip(off, 1, data.len())?;
    let fragments = read_u16(data, off)? as usize;
    let name_len = read_u16(data, off)? as usize;
    skip(off, name_len, data.len())?;
    // Skyrim's version 5 block is the file name alone; version 6 adds the script's flags and properties.
    if name_len > 0 && version >= 6 {
        skip(off, 1, data.len())?;
        let props = read_u16(data, off)? as usize;
        for _ in 0..props {
            skip_string(data, off)?;
            let kind = read_u8(data, off)?;
            skip(off, 1, data.len())?;
            vmad_value(data, off, kind, format, out)?;
        }
    }
    for _ in 0..fragments {
        skip(off, 9, data.len())?;
        skip_string(data, off)?;
        skip_string(data, off)?;
    }
    let aliases = read_u16(data, off)? as usize;
    for _ in 0..aliases {
        vmad_object(data, off, format, out)?;
        skip(off, 2, data.len())?;
        let alias_format = read_u16(data, off)?;
        let scripts = read_u16(data, off)? as usize;
        for _ in 0..scripts {
            vmad_script(data, off, alias_format, out)?;
        }
    }
    Some(())
}

fn vmad_script(data: &[u8], off: &mut usize, format: u16, out: &mut Vec<usize>) -> Option<()> {
    skip_string(data, off)?;
    skip(off, 1, data.len())?;
    let props = read_u16(data, off)? as usize;
    for _ in 0..props {
        skip_string(data, off)?;
        let kind = read_u8(data, off)?;
        skip(off, 1, data.len())?;
        vmad_value(data, off, kind, format, out)?;
    }
    Some(())
}

fn vmad_value(data: &[u8], off: &mut usize, kind: u8, format: u16, out: &mut Vec<usize>) -> Option<()> {
    let len = data.len();
    let count = |data: &[u8], off: &mut usize| -> Option<usize> { usize::try_from(read_i32(data, off)?).ok() };
    match kind {
        0 | 6 => Some(()),
        1 => vmad_object(data, off, format, out),
        2 => skip_string(data, off),
        3 | 4 | 16 => skip(off, 4, len),
        5 => skip(off, 1, len),
        7 => vmad_struct(data, off, format, out),
        11 => {
            for _ in 0..count(data, off)? {
                vmad_object(data, off, format, out)?;
            }
            Some(())
        }
        12 => {
            for _ in 0..count(data, off)? {
                skip_string(data, off)?;
            }
            Some(())
        }
        13 | 14 => {
            let n = count(data, off)?;
            skip(off, n.checked_mul(4)?, len)
        }
        15 => {
            let n = count(data, off)?;
            skip(off, n, len)
        }
        17 => {
            for _ in 0..count(data, off)? {
                vmad_struct(data, off, format, out)?;
            }
            Some(())
        }
        _ => None,
    }
}

fn vmad_struct(data: &[u8], off: &mut usize, format: u16, out: &mut Vec<usize>) -> Option<()> {
    let n = usize::try_from(read_i32(data, off)?).ok()?;
    for _ in 0..n {
        skip_string(data, off)?;
        let kind = read_u8(data, off)?;
        skip(off, 1, data.len())?;
        vmad_value(data, off, kind, format, out)?;
    }
    Some(())
}

fn vmad_object(data: &[u8], off: &mut usize, format: u16, out: &mut Vec<usize>) -> Option<()> {
    let at = if format == 2 { off.checked_add(4)? } else { *off };
    skip(off, 8, data.len())?;
    u32_at(data, at)?;
    out.push(at);
    Some(())
}

pub fn allows_remap(o: &MapperOptions, sig: &Sig, editor_id: &str) -> bool {
    if matches!(sig, b"PACK" | b"FLST") {
        return false;
    }
    if policy::is_placement_marker_editor_id(sig, editor_id) || (sig == b"NPC_" && editor_id.eq_ignore_ascii_case("Player")) || conv_core::is_legacy_fo4_reused_chem(sig, editor_id) {
        return true;
    }
    !o.blocks_sig(sig)
}

use super::policy;

fn u16_at(d: &[u8], off: usize) -> Option<u16> {
    Some(u16::from_le_bytes(d.get(off..off + 2)?.try_into().ok()?))
}

fn u32_at(d: &[u8], off: usize) -> Option<u32> {
    Some(u32::from_le_bytes(d.get(off..off.checked_add(4)?)?.try_into().ok()?))
}

fn read_u8(d: &[u8], off: &mut usize) -> Option<u8> {
    let v = *d.get(*off)?;
    *off += 1;
    Some(v)
}

fn read_u16(d: &[u8], off: &mut usize) -> Option<u16> {
    let v = u16_at(d, *off)?;
    *off += 2;
    Some(v)
}

fn read_i32(d: &[u8], off: &mut usize) -> Option<i32> {
    let v = u32_at(d, *off)? as i32;
    *off += 4;
    Some(v)
}

fn skip(off: &mut usize, n: usize, len: usize) -> Option<()> {
    let next = off.checked_add(n)?;
    (next <= len).then(|| *off = next)
}

fn skip_string(d: &[u8], off: &mut usize) -> Option<()> {
    let n = read_u16(d, off)? as usize;
    skip(off, n, d.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::site::Site;
    use conv_core::plugin::Sub;

    fn setup() -> (PluginNames, MapperState, FxHashMap<FormKey, FormKey>) {
        let mut names = PluginNames::default();
        let (src, fo4, out) = (names.intern("Src.esm"), names.intern("Fallout4.esm"), names.intern("Out.esm"));
        let options = MapperOptions {
            output: out,
            source: src,
            source_masters: vec![fo4],
            target_masters: vec![fo4],
            preserve_source_ids: true,
            use_base_game_assets: true,
            plugin_names: names.names().into(),
            ..Default::default()
        };
        let mut eids = EidIndex::default();
        eids.by_eid.insert("ironsights".into(), vec![(FormKey { plugin: fo4, local: 0x123 }, *b"KYWD")]);
        (names, MapperState::new(options, Arc::new(eids)), FxHashMap::default())
    }

    #[test]
    fn only_a_source_record_keeps_its_id_and_never_inside_the_window() {
        let (mut names, mut state, mut map) = setup();
        let (src, out, synth) = (names.get("Src.esm").unwrap(), names.get("Out.esm").unwrap(), names.intern("__synth__"));
        state.options.generated_floor = 0x1000;
        let mut m = Mapper { state: &mut state, map: &mut map };
        assert_eq!(m.allocate_or_resolve(FormKey { plugin: synth, local: 0x900 }, None, *b"NPC_"), FormKey { plugin: out, local: 0xFF_FFFF });
        assert_eq!(m.allocate_or_resolve(FormKey { plugin: src, local: 0x900 }, None, *b"NPC_"), FormKey { plugin: out, local: 0x900 });
        assert_eq!(m.allocate_or_resolve(FormKey { plugin: src, local: 0x1000 }, None, *b"NPC_"), FormKey { plugin: out, local: 0xFF_FFFE });
    }

    /// A seed's keyed record (one reputation slot) keeps its registry id, fresh ids stay below the registry, and the
    /// condition rows find the record by its key.
    #[test]
    fn a_keyed_record_keeps_its_registry_id_and_is_found_by_key_mapped_or_not() {
        use conv_core::converter_ids::{Registry, RegistryEntry, form};
        let (mut names, mut state, mut map) = setup();
        let (out, synth) = (names.get("Out.esm").unwrap(), names.intern("__reputation__"));
        let slot = |n: u32| ConverterKey::new("AVIF.reputation", format_args!("{}|{n}", form("Src.esm", 0x900)));
        let registry = Registry::from_entries(vec![RegistryEntry { key: slot(1), plugin: "Out.esm".into(), object_id: 0xFF_FFF0 }]).unwrap();
        state.converter_ids = ConverterIds::new(Arc::new(registry));
        state.next_object_id = state.converter_ids.registry().cursor_start("Out.esm");
        let mut m = Mapper { state: &mut state, map: &mut map };
        let fame = m.allocate_keyed(FormKey { plugin: synth, local: 0 }, &slot(0)).unwrap();
        let infamy = m.allocate_keyed(FormKey { plugin: synth, local: 1 }, &slot(1)).unwrap();
        assert_eq!((fame.local, infamy.local), (0xFF_FFEF, 0xFF_FFF0));
        assert_eq!(m.allocate_keyed(FormKey { plugin: synth, local: 1 }, &slot(1)).unwrap(), infamy);
        assert_eq!(m.allocate_or_resolve(FormKey { plugin: synth, local: 2 }, None, *b"AVIF"), FormKey { plugin: out, local: 0xFF_FFEE });
        assert_eq!((state.keyed(&slot(1)), state.keyed(&slot(2))), (Some(infamy), None));
        assert_eq!(state.options.plugin_name(out), "Out.esm");
        {
            let (_, mut state, mut map) = setup();
            let player = ConverterKey::new("INFO.xdi_player", form("Src.esm", 0x900));
            let mut m = Mapper { state: &mut state, map: &mut map };
            let id = m.allocate_keyed_unmapped(&player).unwrap();
            assert_eq!(m.allocate_keyed_unmapped(&player).unwrap(), id);
            assert_eq!(m.allocate_generated().local, id.local - 1);
            assert!(map.is_empty());
            assert_eq!(state.keyed(&player), Some(id));
        }
    }

    /// A source record that cannot keep its id takes the one its `moved` key holds; one moved inside a journal keeps
    /// that id claimed when the journal takes the mapping back.
    #[test]
    fn a_moved_source_record_takes_the_id_its_key_holds() {
        use conv_core::converter_ids::{Registry, RegistryEntry};
        let (names, mut state, mut map) = setup();
        let (src, out) = (names.get("Src.esm").unwrap(), names.get("Out.esm").unwrap());
        let moved = ConverterKey::new("moved", form("Src.esm", 0x800));
        let registry = Registry::from_entries(vec![RegistryEntry { key: moved.clone(), plugin: "Out.esm".into(), object_id: 0xFF_FFF0 }]).unwrap();
        state.converter_ids = ConverterIds::new(Arc::new(registry));
        state.next_object_id = state.converter_ids.registry().cursor_start("Out.esm");
        let mut m = Mapper { state: &mut state, map: &mut map };
        m.add_mapping(FormKey { plugin: src, local: 0x5 }, FormKey { plugin: out, local: 0x800 });
        assert_eq!(m.allocate_generated().local, 0xFF_FFEF, "fresh ids stay below the registry");
        assert_eq!(m.allocate_or_resolve(FormKey { plugin: src, local: 0x800 }, None, *b"WEAP"), FormKey { plugin: out, local: 0xFF_FFF0 });

        // As an ephemeral subset pass takes a record back: its new mappings, its claimed ids and the cursor.
        let hardcoded = FormKey { plugin: src, local: 0x14 };
        let cursor = m.state.next_object_id;
        m.state.journal = Some(Journal::default());
        let first = m.allocate_or_resolve(hardcoded, None, *b"NPC_");
        let journal = m.state.journal.take().unwrap();
        assert_eq!((journal.keys, journal.used), (vec![hardcoded], Vec::new()));
        m.map.remove(&hardcoded);
        m.state.next_object_id = cursor;
        assert!(m.state.used.contains(&first.local));
        assert_eq!(m.allocate_generated().local, first.local - 1, "the taken-back key's id stays taken");
        assert_eq!(m.allocate_or_resolve(hardcoded, None, *b"NPC_"), first);
        assert_eq!(state.keyed(&moved).map(|k| k.local), Some(0xFF_FFF0));
    }

    /// The Oblivion snapshot: the output is named like a source master, so only that namespace keeps its ids; a DLC
    /// record keeps the id its `moved` key holds instead of an unkeyed fresh one.
    #[test]
    fn a_record_of_a_namespace_that_is_not_preserved_takes_its_moved_key() {
        let mut names = PluginNames::default();
        let (oblivion, dlc, altar) = (names.intern("Oblivion.esm"), names.intern("DLCShiveringIsles.esp"), names.intern("AltarESPMain.esp"));
        let options = MapperOptions {
            output: oblivion,
            source: altar,
            source_masters: vec![oblivion, dlc],
            preserve_source_ids: true,
            plugin_names: names.names().into(),
            ..Default::default()
        };
        let mut state = MapperState::new(options, Arc::new(EidIndex::default()));
        let mut map = FxHashMap::default();
        let mut m = Mapper { state: &mut state, map: &mut map };
        let isles = m.allocate_or_resolve(FormKey { plugin: dlc, local: 0x1234 }, None, *b"NPC_");
        assert_eq!(m.allocate_or_resolve(FormKey { plugin: oblivion, local: 0x1234 }, None, *b"NPC_").local, 0x1234);
        assert_eq!(state.keyed(&ConverterKey::new("moved", form("DLCShiveringIsles.esp", 0x1234))), Some(isles));
        let table = state.to_table(&map, &names);
        assert_eq!((table.source_plugins, table.moved_plugins), (vec!["Oblivion.esm".to_string()], vec!["AltarESPMain.esp".to_string(), "DLCShiveringIsles.esp".to_string()]));
    }

    #[test]
    fn alch_block_spares_the_reused_chems() {
        let (names, mut state, mut map) = setup();
        let (src, fo4) = (names.get("Src.esm").unwrap(), names.get("Fallout4.esm").unwrap());
        let jet = FormKey { plugin: fo4, local: 0x366C5 };
        let mut eids = EidIndex::default();
        eids.by_eid.insert("jet".into(), vec![(jet, *b"ALCH")]);
        eids.by_eid.insert("nukacola".into(), vec![(FormKey { plugin: fo4, local: 0x4835D }, *b"ALCH")]);
        state.eids = Arc::new(eids);
        state.options.blocked_sigs.push(*b"ALCH");
        let m = Mapper { state: &mut state, map: &mut map };
        let source = FormKey { plugin: src, local: 0x900 };
        assert_eq!(m.vanilla_remap(source, "Jet", *b"ALCH"), Some(jet));
        assert_eq!(m.vanilla_remap(source, "NukaCola", *b"ALCH"), None);
    }

    #[test]
    fn the_journal_logs_only_new_mappings_and_claims() {
        let (names, mut state, mut map) = setup();
        let src = names.get("Src.esm").unwrap();
        let mut m = Mapper { state: &mut state, map: &mut map };
        m.allocate_or_resolve(FormKey { plugin: src, local: 0x901 }, None, *b"WEAP");
        m.state.journal = Some(Journal::default());
        m.allocate_or_resolve(FormKey { plugin: src, local: 0x901 }, None, *b"WEAP");
        m.allocate_or_resolve(FormKey { plugin: src, local: 0x902 }, None, *b"WEAP");
        let journal = m.state.journal.take().unwrap();
        assert_eq!(journal.keys, vec![FormKey { plugin: src, local: 0x902 }]);
        assert_eq!(journal.used, vec![0x902]);
    }

    #[test]
    fn version_5_quest_fragments_reach_the_alias_objects() {
        let mut vmad = vec![5, 0, 2, 0, 0, 0, 1, 0, 0, 1, 0, b'F', 1, 0, 0, 0, 0, 0];
        let at = vmad.len();
        vmad.extend(0x0200_EA41u32.to_le_bytes());
        vmad.extend([5, 0, 2, 0, 0, 0]);
        assert_eq!(vmad_object_offsets(&vmad, b"QUST"), [at]);
    }

    #[test]
    fn walks_sites_and_vmad_objects() {
        let (names, mut state, mut map) = setup();
        let (src, out) = (names.get("Src.esm").unwrap(), names.get("Out.esm").unwrap());
        map.insert(FormKey { plugin: src, local: 0xA00 }, FormKey { plugin: out, local: 0xB00 });
        let mut vmad = vec![5, 0, 2, 0, 1, 0, 1, 0, b'S', 0, 1, 0, 1, 0, b'P', 1, 0];
        vmad.extend_from_slice(&[0, 0, 0, 0]);
        vmad.extend_from_slice(&0x01_000A00u32.to_le_bytes());
        let mut rec = TRec {
            sig: *b"ACTI",
            key: FormKey { plugin: src, local: 0x1 },
            flags: 0,
            version_control: 0,
            form_version: 0,
            version2: 0,
            subs: vec![Sub { sig: *b"VMAD", data: vmad }, Sub { sig: *b"KWDA", data: vec![0; 8] }],
            sites: Vec::new(),
            warnings: Vec::new(),
        };
        rec.set_form_ref(1, 0, FormKey { plugin: src, local: 0xA00 });
        rec.set_form_ref(1, 4, FormKey { plugin: src, local: 0xA01 });
        let mut m = Mapper { state: &mut state, map: &mut map };
        let unresolved = m.walk(&mut rec).unwrap();
        assert_eq!(&rec.subs[0].data[21..25], &0x01_000B00u32.to_le_bytes());
        assert_eq!(rec.sites[0], Site { sub: 1, off: 0, kind: crate::site::SiteKind::FormRef(FormKey { plugin: out, local: 0xB00 }) });
        assert_eq!(rec.subs[1].data[..4], [0, 0x0B, 0, 0]);
        assert_eq!(unresolved.into_iter().collect::<Vec<_>>(), [FormKey { plugin: src, local: 0xA01 }]);
    }
}

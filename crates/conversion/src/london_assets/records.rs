//! London's records follow the moved files. Paths naming a moved file are rewritten; a vanilla-NIF model gets a material swap
//! or, when it names a moved texture no material names, a relocated NIF copy. Vanilla records London uses as they are and that
//! need either are copied in as overrides first, so the decouple clones them and every London reference follows the clone.

use std::collections::BTreeMap;

use bytes::Bytes;
use esp_authoring_core::plugin_api::Plugin;
use esp_authoring_core::plugin_runtime::{
    ParsedItem, ParsedRecord, ParsedSubrecord, effective_subrecords_for_record, plugin_handle_record_signatures_for_raw_ids_native,
    plugin_handle_record_subrecords_native, plugin_handle_store_ref, replace_parsed_records_in_slot_batch,
};
use rayon::prelude::*;
use rustc_hash::{FxHashMap, FxHashSet};
use serde::Serialize;
use smol_str::SmolStr;

use super::{CloneIds, Fate, LondonArchives, Rewriter, VanillaFiles, VanillaNif, asset_key, relocated, render};
use crate::decouple;
use conv_core::converter_ids::{ConverterIds, ConverterKey};
use crate::window_ids::WindowIds;
use crate::fixups::harvest_modt::fo4_model_slots;

/// Placed and navigation records name no files; the walks skip them (most of the plugin).
const PLACED: [&str; 12] = ["REFR", "ACHR", "PGRE", "PMIS", "PARW", "PBAR", "PBEA", "PCON", "PFLA", "PHZD", "NAVM", "LAND"];
/// Vanilla record types besides those with models that name files London may have moved.
const FILE_SIGS: [&str; 6] = ["SNDR", "MUST", "TXST", "MSWP", "EFSH", "CLMT"];
/// Record types that reach others London's look or loot depends on (addons, items, ammo, actor templates).
const CONTAINERS: [&str; 7] = ["ARMO", "OTFT", "LVLI", "CONT", "WEAP", "NPC_", "LVLN"];
const SWAP_EDITOR_ID: &str = "FOLON_AssetSwap_";

/// A material swap's subrecords after its EDID, in order.
type Entries = Vec<(SmolStr, Bytes)>;

#[derive(Debug, Default, Serialize)]
pub struct RecordReport {
    /// Vanilla records London uses as they are, copied in for the decouple to clone, by signature.
    pub injected: BTreeMap<String, usize>,
    pub records_changed: usize,
    pub paths_rewritten: usize,
    pub swaps_added: usize,
    pub swap_users: usize,
    /// Vanilla NIFs that London's records use through a relocated copy (vanilla key, new key).
    pub nif_copies: Vec<(String, String)>,
}

/// The moved files as the records see them, with the vanilla NIFs London's records use analyzed once per run.
pub struct Files<'a> {
    pub rewriter: &'a Rewriter,
    pub vanilla: &'a dyn VanillaFiles,
    pub london: &'a LondonArchives,
    pub fates: &'a [Fate],
    pub direct_textures: &'a FxHashSet<String>,
    nifs: FxHashMap<String, Option<VanillaNif>>,
}

enum Model<'n> {
    /// London's file (shipped or relocated): rewritten with the moves, so a swap's originals follow them too.
    Rewritten,
    /// A vanilla NIF that names a moved texture directly: London's uses take a relocated, rewritten copy.
    Copy,
    /// A vanilla NIF used as it is, with the swaps its moved materials need.
    Vanilla(&'n [(String, String)]),
}

#[derive(Default)]
struct Edit {
    /// Subrecord index -> new payload.
    set: Vec<(usize, Vec<u8>)>,
    swaps: Vec<Swap>,
    copies: Vec<String>,
}

impl Edit {
    fn is_empty(&self) -> bool {
        self.set.is_empty() && self.swaps.is_empty() && self.copies.is_empty()
    }
}

/// A model slot's swap: set at subrecord `at` (`replace`) or inserted there.
struct Swap {
    at: usize,
    replace: bool,
    sig: &'static str,
    entries: Entries,
}

impl<'a> Files<'a> {
    pub fn new(rewriter: &'a Rewriter, vanilla: &'a dyn VanillaFiles, london: &'a LondonArchives, fates: &'a [Fate], direct_textures: &'a FxHashSet<String>) -> Self {
        Self { rewriter, vanilla, london, fates, direct_textures, nifs: FxHashMap::default() }
    }

    fn rewritten(&self, key: &str) -> bool {
        self.rewriter.get(key).is_some() || self.london.position(key).is_some_and(|index| self.fates[index] == Fate::Ship)
    }

    /// Reads and analyzes the vanilla NIFs among `keys` not seen yet, in parallel on the caller's pool.
    fn analyze(&mut self, keys: impl IntoIterator<Item = String>) {
        let mut new: Vec<String> = keys.into_iter().filter(|key| !self.nifs.contains_key(key) && !self.rewritten(key)).collect();
        new.sort_unstable();
        new.dedup();
        let this = &*self;
        let analyzed: Vec<(String, Option<VanillaNif>)> = new
            .into_par_iter()
            .map(|key| {
                let nif = this.vanilla.read(&key).ok().and_then(|bytes| this.rewriter.analyze_vanilla_nif(&bytes, this.direct_textures));
                (key, nif)
            })
            .collect();
        self.nifs.extend(analyzed);
    }

    fn model(&self, key: &str) -> Model<'_> {
        if self.rewritten(key) {
            return Model::Rewritten;
        }
        match self.nifs.get(key) {
            Some(Some(nif)) if nif.copy => Model::Copy,
            Some(Some(nif)) => Model::Vanilla(&nif.swaps),
            _ => Model::Vanilla(&[]),
        }
    }

    /// A swap's entries for a model: replacements follow the moves, originals too when it is rewritten, plus `added` moved materials.
    fn swap_entries(&self, current: &Entries, rewritten: bool, added: &[(String, String)]) -> Entries {
        let mut out: Entries = current
            .iter()
            .map(|(sig, data)| {
                let follows = sig == "SNAM" || (rewritten && sig == "BNAM");
                let new = if follows { zstring_text(data).and_then(|text| self.rewriter.replacement(text)) } else { None };
                (sig.clone(), new.map_or_else(|| data.clone(), |text| Bytes::from(zstring(&text))))
            })
            .collect();
        let covered: FxHashSet<String> =
            current.iter().filter(|(sig, _)| sig == "BNAM").filter_map(|(_, data)| zstring_text(data).and_then(asset_key)).map(|(key, _)| key).collect();
        for (original, replacement) in added {
            if asset_key(original).is_some_and(|(key, _)| !covered.contains(&key)) {
                out.push((SmolStr::new_static("BNAM"), Bytes::from(zstring(original))));
                out.push((SmolStr::new_static("SNAM"), Bytes::from(zstring(replacement))));
            }
        }
        out
    }

    /// What one record needs. `swap` resolves a swap FormID to its entries and whether it is London's own.
    fn edit<'s>(&self, sig: &str, subs: &[ParsedSubrecord], swap: &dyn Fn(u32) -> Option<(&'s Entries, bool)>) -> Edit {
        let mut edit = Edit::default();
        for (index, sub) in subs.iter().enumerate() {
            if self.rewriter.may_contain(&sub.data) {
                if let Some(data) = rewrite_paths(sig, sub, self.rewriter) {
                    edit.set.push((index, data));
                }
            }
        }
        if sig == "ADDN" {
            let index = subs.iter().position(|sub| sub.signature == "DATA");
            if let Some((at, new)) = index.and_then(|at| Some((at, self.rewriter.addon_nodes().get(&form_id(&subs[at].data)?)?))) {
                edit.set.push((at, new.to_le_bytes().to_vec()));
            }
        }
        let Some(slots) = fo4_model_slots().get(sig) else { return edit };
        for slot in slots {
            let swap_sig = swap_sig(&slot.path_sig);
            let color = swap_sig.map(|sig| format!("{}C", &sig[..3]));
            for at in (0..subs.len()).filter(|index| subs[*index].signature.as_str() == slot.path_sig) {
                let Some(text) = zstring_text(&subs[at].data) else { continue };
                let Some((key, had_root)) = asset_key(text).filter(|(key, _)| key.starts_with("meshes/")) else { continue };
                let mut end = at + 1;
                while subs.get(end).is_some_and(|sub| sub.signature.as_str() == slot.hash_sig || Some(sub.signature.as_str()) == color.as_deref()) {
                    end += 1;
                }
                let (rewritten, added) = match self.model(&key) {
                    Model::Rewritten => (true, &[][..]),
                    Model::Copy => {
                        edit.set.push((at, zstring(&render(text, had_root, &relocated(&key)))));
                        edit.copies.push(key);
                        (true, &[][..])
                    }
                    Model::Vanilla(added) => (false, added),
                };
                let Some(swap_sig) = swap_sig else { continue };
                let existing_at = subs.get(end).filter(|sub| sub.signature.as_str() == swap_sig).map(|_| end);
                let existing = existing_at.and_then(|index| form_id(&subs[index].data)).and_then(swap);
                if existing.is_none() && added.is_empty() {
                    continue;
                }
                let empty = Entries::new();
                let (current, own) = existing.unwrap_or((&empty, false));
                let wanted = self.swap_entries(current, rewritten, added);
                let stored = if own { self.swap_entries(current, false, &[]) } else { current.clone() };
                if wanted != stored {
                    edit.swaps.push(Swap { at: existing_at.unwrap_or(end), replace: existing_at.is_some(), sig: swap_sig, entries: wanted });
                }
            }
        }
        edit
    }

    /// Copies into `plugin`, as overrides, the Fallout 4 records London uses as they are whose files moved, and the armors, outfits,
    /// leveled lists and containers that reach them or one of `cloned`, so the decouple clones them and points clones at the earlier
    /// clone. Returns their raw FormIDs, sorted. `plugin` must be fully loaded; records it already overrides are left alone.
    pub fn inject(&mut self, plugin: &Plugin, fallout4: &Plugin, cloned: &CloneIds) -> Result<(Vec<u32>, BTreeMap<String, usize>), String> {
        let error = |error: esp_authoring_core::error::EspError| error.to_string();
        let mut used = plugin.referenced_master_form_ids(0).map_err(error)?;
        {
            let store = plugin_handle_store_ref().lock().map_err(|_| "plugin handle store poisoned".to_string())?;
            let slot = store.get(&plugin.handle()).ok_or("London's plugin handle is gone")?;
            walk(&slot.parsed.root_items, &mut |record| {
                if record.form_id >> 24 == 0 {
                    used.remove(&record.form_id);
                }
            });
        }
        // The engine knows these by identity: a clone would not work as one (a changed one is already London's clone).
        let mut defaults = default_objects(fallout4)?;
        defaults.retain(|raw| !cloned.contains_key(raw));
        let mut level: Vec<u32> = used.into_iter().filter(|raw| raw & 0x00FF_FFFF >= 0x800 && !defaults.contains(raw)).collect();
        level.sort_unstable();
        let mut seen: FxHashSet<u32> = level.iter().copied().collect();
        let mut records: BTreeMap<u32, (String, Vec<ParsedSubrecord>)> = BTreeMap::new();
        let mut children: Vec<(u32, Vec<u32>)> = Vec::new();
        while !level.is_empty() {
            let sigs = plugin_handle_record_signatures_for_raw_ids_native(fallout4.handle(), &level).map_err(error)?;
            let mut next = Vec::new();
            for raw in level {
                let Some(sig) = sigs.get(&raw).filter(|sig| may_clone(sig)) else { continue };
                let Some(subs) = vanilla_subrecords(fallout4, raw)? else { continue };
                if sig == "NPC_" && is_unique(&subs) {
                    continue;
                }
                let kids: Vec<u32> =
                    contained(sig, &subs).into_iter().filter(|kid| kid >> 24 == 0 && kid & 0x00FF_FFFF >= 0x800 && !defaults.contains(kid)).collect();
                next.extend(kids.iter().copied().filter(|kid| seen.insert(*kid)));
                if !kids.is_empty() {
                    children.push((raw, kids));
                }
                records.insert(raw, (sig.clone(), subs));
            }
            next.sort_unstable();
            level = next;
        }
        self.analyze(records.values().flat_map(|(sig, subs)| model_keys(sig, subs)));
        let swaps = vanilla_swaps(fallout4, records.values().flat_map(|(sig, subs)| swap_ids(sig, subs)))?;
        let lookup = |id: u32| swaps.get(&id).map(|entries| (entries, false));
        let mut needs: FxHashMap<u32, bool> =
            records.iter().map(|(raw, (sig, subs))| (*raw, cloned.contains_key(raw) || (sig != "NPC_" && !self.edit(sig, subs, &lookup).is_empty()))).collect();
        follow_kids(&children, &mut needs);
        let injected: Vec<u32> = records.keys().copied().filter(|raw| needs[raw]).collect();
        let mut by_sig = BTreeMap::new();
        for raw in &injected {
            *by_sig.entry(records[raw].0.clone()).or_default() += 1;
        }
        plugin.copy_overrides(fallout4, &injected).map_err(error)?;
        Ok((injected, by_sig))
    }

    /// Rewrites `plugin`'s records (after the decouple) for the moved files and adds the material swaps they need, each taking its
    /// id from `converter_ids` by the key `MSWP.folon|its path pairs`; the caller writes those to the registry files.
    pub fn repoint(&mut self, plugin: &Plugin, fallout4: &Plugin, converter_ids: &mut ConverterIds) -> Result<RecordReport, String> {
        let poisoned = || "plugin handle store poisoned".to_string();
        let (keys, own_swaps, foreign_swaps) = {
            let store = plugin_handle_store_ref().lock().map_err(|_| poisoned())?;
            let slot = store.get(&plugin.handle()).ok_or("London's plugin handle is gone")?;
            let own_index = slot.parsed.header.masters.len() as u32;
            let mut keys = Vec::new();
            let mut own_swaps = FxHashMap::default();
            let mut foreign = Vec::new();
            walk(&slot.parsed.root_items, &mut |record| {
                if PLACED.contains(&record.signature.as_str()) {
                    return;
                }
                let subs = effective_subrecords_for_record(record);
                keys.extend(model_keys(&record.signature, &subs));
                foreign.extend(swap_ids(&record.signature, &subs).filter(|id| id >> 24 != own_index));
                if record.signature == "MSWP" {
                    own_swaps.insert(record.form_id, entries(&subs));
                }
            });
            (keys, own_swaps, foreign)
        };
        self.analyze(keys);
        let foreign_swaps = vanilla_swaps(fallout4, foreign_swaps)?;
        let lookup = |id: u32| own_swaps.get(&id).map(|entries| (entries, true)).or_else(|| foreign_swaps.get(&id).map(|entries| (entries, false)));

        let mut report = RecordReport::default();
        let mut ids = WindowIds::after_run(plugin.handle(), converter_ids, plugin.name())?;
        let mut store = plugin_handle_store_ref().lock().map_err(|_| poisoned())?;
        let slot = store.get_mut(&plugin.handle()).ok_or("London's plugin handle is gone")?;
        let own_index = slot.parsed.header.masters.len() as u32;
        let mut swap_forms: FxHashMap<Entries, u32> = FxHashMap::default();
        let mut new_swaps: Vec<(u32, Entries)> = Vec::new();
        let mut failure = None;
        let mut copies = Vec::new();
        walk_mut(&mut slot.parsed.root_items, &mut |record| {
            if PLACED.contains(&record.signature.as_str()) {
                return;
            }
            let edit = self.edit(&record.signature, &effective_subrecords_for_record(record), &lookup);
            if edit.is_empty() {
                return;
            }
            if record.subrecords.is_empty() {
                record.subrecords = effective_subrecords_for_record(record).into_owned();
            }
            report.records_changed += 1;
            report.paths_rewritten += edit.set.len();
            for (index, data) in edit.set {
                record.subrecords[index].data = Bytes::from(data);
            }
            let mut swaps = edit.swaps;
            swaps.sort_by_key(|swap| std::cmp::Reverse(swap.at));
            for swap in swaps {
                let form_id = *swap_forms.entry(swap.entries.clone()).or_insert_with(|| {
                    let key = ConverterKey::new("MSWP.folon", entries_identity(&swap.entries));
                    let id = ids.take_keyed(converter_ids, &key).unwrap_or_else(|error| {
                        failure.get_or_insert(error);
                        0
                    });
                    new_swaps.push((id, swap.entries.clone()));
                    id
                });
                let data = Bytes::from(((own_index << 24) | form_id).to_le_bytes().to_vec());
                if swap.replace {
                    record.subrecords[swap.at].data = data;
                } else {
                    record.subrecords.insert(swap.at, ParsedSubrecord { signature: SmolStr::new_static(swap.sig), data, semantic_type: None });
                }
                report.swap_users += 1;
            }
            copies.extend(edit.copies);
            record.raw_payload = None;
        });
        if let Some(error) = failure {
            return Err(error);
        }
        report.swaps_added = new_swaps.len();
        let records = new_swaps.into_iter().map(|(id, entries)| swap_record((own_index << 24) | id, entries)).collect();
        replace_parsed_records_in_slot_batch(slot, records);
        slot.invalidate_sections();
        drop(store);
        copies.sort_unstable();
        copies.dedup();
        report.nif_copies = copies.into_iter().map(|key| {
            let new_key = relocated(&key);
            (key, new_key)
        }).collect();
        Ok(report)
    }
}

/// Types the decouple may clone that can name files, plus their containers.
fn may_clone(sig: &str) -> bool {
    (fo4_model_slots().contains_key(sig) || FILE_SIGS.contains(&sig) || CONTAINERS.contains(&sig))
        // the race clone is the plugin's NPCs' alone: London's other uses keep the vanilla race (decouple::clone_race)
        && sig != "RACE"
        && decouple::fate(sig, "") == decouple::Fate::Clone
}

/// A named person of the Commonwealth: London's conditions and scripts that name one mean that very actor.
fn is_unique(npc: &[ParsedSubrecord]) -> bool {
    const UNIQUE: u8 = 0x20;
    npc.iter().any(|sub| sub.signature == "ACBS" && sub.data.first().is_some_and(|flags| flags & UNIQUE != 0))
}

fn follow_kids(children: &[(u32, Vec<u32>)], needs: &mut FxHashMap<u32, bool>) {
    loop {
        let mut changed = false;
        for (raw, kids) in children {
            if !needs[raw] && kids.iter().any(|kid| needs.get(kid).copied().unwrap_or(false)) {
                needs.insert(*raw, true);
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
}

/// FormIDs an armor (its addons), an outfit, a leveled list or a container (their items), a weapon (its ammo) or an actor (its templates,
/// outfits and items) reaches.
fn contained(sig: &str, subs: &[ParsedSubrecord]) -> Vec<u32> {
    let u32_at = |data: &[u8], at: usize| data.get(at..at + 4).map(|bytes| u32::from_le_bytes(bytes.try_into().unwrap()));
    let mut out = Vec::new();
    for sub in subs {
        match (sig, sub.signature.as_str()) {
            ("ARMO", "MODL") if sub.data.len() == 4 => out.extend(u32_at(&sub.data, 0)),
            ("OTFT", "INAM") | ("NPC_", "TPTA") => out.extend(sub.data.chunks_exact(4).map(|bytes| u32::from_le_bytes(bytes.try_into().unwrap()))),
            ("LVLI" | "LVLN", "LVLO") => out.extend(u32_at(&sub.data, 4)),
            ("CONT" | "NPC_", "CNTO") | ("WEAP", "DNAM") | ("NPC_", "TPLT" | "INAM" | "DOFT" | "SOFT") => out.extend(u32_at(&sub.data, 0)),
            _ => {}
        }
    }
    out.retain(|id| *id != 0);
    out
}

/// The forms Fallout4.esm's default object manager (DOBJ) and default object records (DFOB) name.
fn default_objects(fallout4: &Plugin) -> Result<FxHashSet<u32>, String> {
    let error = |error: esp_authoring_core::error::EspError| error.to_string();
    let mut found = FxHashSet::default();
    for raw in esp_authoring_core::plugin_runtime::plugin_handle_record_form_ids_native(fallout4.handle(), Some(vec!["DOBJ".into()])).map_err(error)? {
        for sub in vanilla_subrecords(fallout4, raw)?.unwrap_or_default().iter().filter(|sub| sub.signature == "DNAM") {
            found.extend(sub.data.chunks_exact(8).map(|pair| u32::from_le_bytes(pair[4..].try_into().unwrap())).filter(|raw| *raw != 0));
        }
    }
    for raw in esp_authoring_core::plugin_runtime::plugin_handle_record_form_ids_native(fallout4.handle(), Some(vec!["DFOB".into()])).map_err(error)? {
        for sub in vanilla_subrecords(fallout4, raw)?.unwrap_or_default().iter().filter(|sub| sub.signature == "DATA") {
            found.extend(sub.data.first_chunk().map(|id| u32::from_le_bytes(*id)).filter(|raw| *raw != 0));
        }
    }
    Ok(found)
}

fn vanilla_subrecords(fallout4: &Plugin, raw: u32) -> Result<Option<Vec<ParsedSubrecord>>, String> {
    let subs = plugin_handle_record_subrecords_native(fallout4.handle(), raw).map_err(|e| e.to_string())?;
    Ok(subs.map(|subs| {
        subs.into_iter().map(|(sig, data, semantic_type)| ParsedSubrecord { signature: SmolStr::new(sig), data: Bytes::from(data), semantic_type }).collect()
    }))
}

fn vanilla_swaps(fallout4: &Plugin, ids: impl IntoIterator<Item = u32>) -> Result<FxHashMap<u32, Entries>, String> {
    let mut ids: Vec<u32> = ids.into_iter().collect();
    ids.sort_unstable();
    ids.dedup();
    let mut swaps = FxHashMap::default();
    for id in ids {
        if let Some(subs) = vanilla_subrecords(fallout4, id)? {
            swaps.insert(id, entries(&subs));
        }
    }
    Ok(swaps)
}

fn entries(subs: &[ParsedSubrecord]) -> Entries {
    subs.iter().filter(|sub| sub.signature != "EDID").map(|sub| (sub.signature.clone(), sub.data.clone())).collect()
}

/// The path pairs of a swap as one line: the identity of its record, never an id.
fn entries_identity(entries: &Entries) -> String {
    let mut text = String::new();
    for (signature, data) in entries {
        let bytes = data.strip_suffix(&[0]).unwrap_or(data);
        let printable = bytes.iter().all(|b| b.is_ascii_graphic() || *b == b' ');
        text.push_str(signature);
        text.push('=');
        if printable {
            text.push_str(&String::from_utf8_lossy(bytes).to_ascii_lowercase());
        } else {
            bytes.iter().for_each(|b| text.push_str(&format!("{b:02x}")));
        }
        text.push(';');
    }
    text
}

/// The swap's EditorID: its first path pair's file name plus a stable FNV-1a over [`entries_identity`], so no id is in the name.
fn swap_editor_id(entries: &Entries) -> String {
    let stem = entries
        .iter()
        .find(|(signature, _)| signature == "BNAM")
        .map(|(_, data)| String::from_utf8_lossy(data.strip_suffix(&[0]).unwrap_or(data)).into_owned())
        .and_then(|path| path.rsplit(['\\', '/']).next().map(|name| name.split('.').next().unwrap_or_default().to_owned()))
        .unwrap_or_default();
    let hash = entries_identity(entries).bytes().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3));
    format!("{SWAP_EDITOR_ID}{stem}_{:08X}", hash as u32)
}

fn swap_record(form_id: u32, entries: Entries) -> ParsedRecord {
    let mut subrecords = vec![ParsedSubrecord {
        signature: SmolStr::new_static("EDID"),
        data: Bytes::from(zstring(&swap_editor_id(&entries))),
        semantic_type: None,
    }];
    subrecords.extend(entries.into_iter().map(|(signature, data)| ParsedSubrecord { signature, data, semantic_type: None }));
    ParsedRecord {
        signature: SmolStr::new_static("MSWP"),
        form_id,
        flags: 0,
        version_control: 0,
        form_version: Some(131),
        version2: Some(0),
        subrecords,
        raw_payload: None,
        parse_error: None,
    }
}

fn swap_sig(path_sig: &str) -> Option<&'static str> {
    Some(match path_sig {
        "MODL" => "MODS",
        "MOD2" => "MO2S",
        "MOD3" => "MO3S",
        "MOD4" => "MO4S",
        "MOD5" => "MO5S",
        _ => return None,
    })
}

fn model_keys<'s>(sig: &str, subs: &'s [ParsedSubrecord]) -> impl Iterator<Item = String> + 's {
    let slots = fo4_model_slots().get(sig).map(Vec::as_slice).unwrap_or_default();
    subs.iter()
        .filter(move |sub| slots.iter().any(|slot| sub.signature.as_str() == slot.path_sig))
        .filter_map(|sub| zstring_text(&sub.data).and_then(asset_key))
        .map(|(key, _)| key)
        .filter(|key| key.starts_with("meshes/"))
}

fn swap_ids<'s>(sig: &str, subs: &'s [ParsedSubrecord]) -> impl Iterator<Item = u32> + 's {
    let slots = fo4_model_slots().get(sig).map(Vec::as_slice).unwrap_or_default();
    subs.iter()
        .filter(move |sub| slots.iter().any(|slot| swap_sig(&slot.path_sig) == Some(sub.signature.as_str())))
        .filter_map(|sub| form_id(&sub.data))
}

/// A subrecord's file paths rewritten for the moves; a swap's originals stay, since [`Files::edit`] matches them per model.
fn rewrite_paths(record_sig: &str, sub: &ParsedSubrecord, rewriter: &Rewriter) -> Option<Vec<u8>> {
    let data = &sub.data[..];
    match (record_sig, sub.signature.as_str()) {
        ("MSWP", "BNAM") => None,
        // four fixed 260-byte distant LOD mesh paths
        ("STAT", "MNAM") if !data.is_empty() && data.len() % 260 == 0 => {
            let mut out = data.to_vec();
            let mut changed = false;
            for slot in out.chunks_mut(260) {
                let end = slot.iter().position(|byte| *byte == 0).unwrap_or(slot.len());
                let Some(new) = std::str::from_utf8(&slot[..end]).ok().and_then(|text| rewriter.replacement(text)) else { continue };
                if new.len() < slot.len() {
                    slot.fill(0);
                    slot[..new.len()].copy_from_slice(new.as_bytes());
                    changed = true;
                }
            }
            changed.then_some(out)
        }
        // percentage, model path, flags
        ("DEBR", "DATA") => {
            let (head, rest) = data.split_first()?;
            let end = rest.iter().position(|byte| *byte == 0)?;
            let new = rewriter.replacement(std::str::from_utf8(&rest[..end]).ok()?)?;
            let mut out = vec![*head];
            out.extend_from_slice(new.as_bytes());
            out.extend_from_slice(&rest[end..]);
            Some(out)
        }
        _ => zstring_text(data).and_then(|text| rewriter.replacement(text)).map(|text| zstring(&text)),
    }
}

/// A NUL-terminated printable string filling the whole payload.
fn zstring_text(data: &[u8]) -> Option<&str> {
    let (last, text) = data.split_last()?;
    if *last != 0 || text.is_empty() || !text.iter().all(|byte| (0x20..0x7F).contains(byte)) {
        return None;
    }
    std::str::from_utf8(text).ok()
}

fn zstring(text: &str) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(text.len() + 1);
    bytes.extend_from_slice(text.as_bytes());
    bytes.push(0);
    bytes
}

fn form_id(data: &[u8]) -> Option<u32> {
    let value = u32::from_le_bytes(data.try_into().ok()?);
    (value != 0).then_some(value)
}

fn walk<'a>(items: &'a [ParsedItem], visit: &mut impl FnMut(&'a ParsedRecord)) {
    for item in items {
        match item {
            ParsedItem::Record(record) => visit(record),
            ParsedItem::Group(group) => walk(&group.children, visit),
        }
    }
}

fn walk_mut(items: &mut [ParsedItem], visit: &mut impl FnMut(&mut ParsedRecord)) {
    for item in items {
        match item {
            ParsedItem::Record(record) => visit(record),
            ParsedItem::Group(group) => walk_mut(&mut group.children, visit),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sub(sig: &'static str, data: &[u8]) -> ParsedSubrecord {
        ParsedSubrecord { signature: SmolStr::new_static(sig), data: Bytes::copy_from_slice(data), semantic_type: None }
    }

    fn rewriter() -> Rewriter {
        Rewriter::new(
            [
                ("materials/arch/wall.bgsm", "materials/FOLON/arch/wall.bgsm"),
                ("meshes/lod/arch/wall_lod.nif", "meshes/FOLON/lod/arch/wall_lod.nif"),
                ("meshes/debris/rock.nif", "meshes/FOLON/debris/rock.nif"),
                ("textures/arch/wall_d.dds", "textures/FOLON/arch/wall_d.dds"),
            ]
            .into_iter()
            .map(|(a, b)| (a.to_owned(), b.to_owned()))
            .collect(),
        )
    }

    #[test]
    fn paths_follow_the_moves_in_every_layout() {
        let rewriter = rewriter();
        let zstr = rewrite_paths("TXST", &sub("TX00", b"Arch\\Wall_d.dds\0"), &rewriter).unwrap();
        assert_eq!(zstr, b"FOLON\\arch\\wall_d.dds\0");
        let mut mnam = vec![0u8; 1040];
        mnam[..24].copy_from_slice(b"LOD\\Arch\\Wall_LOD.nif\0\0\0");
        let out = rewrite_paths("STAT", &sub("MNAM", &mnam), &rewriter).unwrap();
        assert_eq!(out.len(), 1040);
        assert_eq!(&out[..27], b"FOLON\\lod\\arch\\wall_lod.nif");
        assert_eq!(out[27], 0);
        let debr = rewrite_paths("DEBR", &sub("DATA", b"\x32Debris\\Rock.nif\0\x01"), &rewriter).unwrap();
        assert_eq!(debr, b"\x32FOLON\\debris\\rock.nif\0\x01");
        assert_eq!(rewrite_paths("MSWP", &sub("BNAM", b"Arch\\Wall.BGSM\0"), &rewriter), None);
        assert_eq!(rewrite_paths("MSWP", &sub("SNAM", b"Arch\\Wall.BGSM\0"), &rewriter).unwrap(), b"FOLON\\arch\\wall.bgsm\0");
        assert_eq!(rewrite_paths("WEAP", &sub("DATA", &[1, 2, 3, 0]), &rewriter), None);
    }

    #[test]
    fn swap_entries_keep_originals_for_vanilla_models_and_follow_rewritten_ones() {
        let rewriter = rewriter();
        let london = LondonArchives::empty();
        let direct = FxHashSet::default();
        let vanilla = NoFiles;
        let files = Files::new(&rewriter, &vanilla, &london, &[], &direct);
        let current: Entries = vec![
            (SmolStr::new_static("BNAM"), Bytes::from_static(b"Arch\\Wall.BGSM\0")),
            (SmolStr::new_static("SNAM"), Bytes::from_static(b"Arch\\Wall.BGSM\0")),
        ];
        let vanilla_model = files.swap_entries(&current, false, &[("Arch\\Wall.BGSM".into(), "FOLON\\arch\\wall.bgsm".into())]);
        assert_eq!(vanilla_model[0].1, Bytes::from_static(b"Arch\\Wall.BGSM\0"), "the vanilla NIF still names the original");
        assert_eq!(vanilla_model[1].1, Bytes::from_static(b"FOLON\\arch\\wall.bgsm\0"));
        assert_eq!(vanilla_model.len(), 2, "an original the swap covers gets no second entry");
        let rewritten_model = files.swap_entries(&current, true, &[]);
        assert_eq!(rewritten_model[0].1, Bytes::from_static(b"FOLON\\arch\\wall.bgsm\0"));
    }

    struct NoFiles;
    impl VanillaFiles for NoFiles {
        fn size(&self, _: &str) -> Option<u64> {
            None
        }
        fn read(&self, key: &str) -> Result<Vec<u8>, String> {
            Err(key.to_owned())
        }
        fn keys_under(&self, _: &str) -> Vec<String> {
            Vec::new()
        }
    }

    #[test]
    fn a_vanilla_model_without_a_swap_gets_one_after_its_hash() {
        let rewriter = rewriter();
        let london = LondonArchives::empty();
        let direct = FxHashSet::default();
        let vanilla = NoFiles;
        let mut files = Files::new(&rewriter, &vanilla, &london, &[], &direct);
        files.nifs.insert(
            "meshes/arch/wall.nif".into(),
            Some(VanillaNif { swaps: vec![("Arch\\Wall.BGSM".into(), "FOLON\\arch\\wall.bgsm".into())], copy: false }),
        );
        let subs = [sub("EDID", b"Wall\0"), sub("MODL", b"Arch\\Wall.nif\0"), sub("MODT", &[0; 12]), sub("DNAM", &[0; 8])];
        let none = |_: u32| None;
        let edit = files.edit("STAT", &subs, &none);
        assert!(edit.set.is_empty() && edit.copies.is_empty());
        assert_eq!(edit.swaps.len(), 1);
        assert_eq!((edit.swaps[0].at, edit.swaps[0].replace, edit.swaps[0].sig), (3, false, "MODS"));

        files.nifs.insert("meshes/arch/wall.nif".into(), Some(VanillaNif { swaps: Vec::new(), copy: true }));
        let edit = files.edit("STAT", &subs, &none);
        assert_eq!(edit.set, [(1, b"FOLON\\arch\\wall.nif\0".to_vec())]);
        assert_eq!(edit.copies, ["meshes/arch/wall.nif"]);
    }

    #[test]
    fn londons_addon_nodes_are_renumbered() {
        let rewriter = rewriter().with_addon_nodes([(1006, 45_000)].into_iter().collect());
        let london = LondonArchives::empty();
        let direct = FxHashSet::default();
        let files = Files::new(&rewriter, &NoFiles, &london, &[], &direct);
        let none = |_: u32| None;
        let node = [sub("EDID", b"Lamp\0"), sub("DATA", &1006u32.to_le_bytes())];
        assert_eq!(files.edit("ADDN", &node, &none).set, [(1, 45_000u32.to_le_bytes().to_vec())]);
    }

    fn record(signature: &'static str, form_id: u32, subrecords: Vec<ParsedSubrecord>) -> ParsedRecord {
        ParsedRecord {
            signature: SmolStr::new_static(signature),
            form_id,
            flags: 0,
            version_control: 0,
            form_version: Some(131),
            version2: Some(0),
            subrecords,
            raw_payload: None,
            parse_error: None,
        }
    }

    #[test]
    fn repoint_rewrites_paths_and_adds_one_shared_swap() {
        let plugin = Plugin::new("London.esm", "fo4").unwrap();
        plugin.add_master("Fallout4.esm", 0).unwrap();
        let stat = |form_id, eid: &[u8]| record("STAT", form_id, vec![sub("EDID", eid), sub("MODL", b"Arch\\Wall.nif\0"), sub("MODT", &[0; 12])]);
        {
            let mut store = plugin_handle_store_ref().lock().unwrap();
            let slot = store.get_mut(&plugin.handle()).unwrap();
            let txst = record("TXST", 0x0100_0800, vec![sub("EDID", b"T\0"), sub("TX00", b"Arch\\Wall_d.dds\0")]);
            replace_parsed_records_in_slot_batch(slot, vec![txst, stat(0x0100_0801, b"A\0"), stat(0x0100_0802, b"B\0")]);
        }
        let rewriter = rewriter();
        let london = LondonArchives::empty();
        let direct = FxHashSet::default();
        let vanilla = NoFiles;
        let mut files = Files::new(&rewriter, &vanilla, &london, &[], &direct);
        files.nifs.insert(
            "meshes/arch/wall.nif".into(),
            Some(VanillaNif { swaps: vec![("Arch\\Wall.BGSM".into(), "FOLON\\arch\\wall.bgsm".into())], copy: false }),
        );
        let mut converter_ids = ConverterIds::default();
        let report = files.repoint(&plugin, &plugin, &mut converter_ids).unwrap();
        assert_eq!((report.records_changed, report.paths_rewritten, report.swaps_added, report.swap_users), (3, 1, 1, 2));
        let keys: Vec<_> = converter_ids.resolved().iter().map(|e| e.key.as_str().to_owned()).collect();
        assert_eq!(keys, [r"MSWP.folon|BNAM=arch\wall.bgsm;SNAM=folon\arch\wall.bgsm;"], "the swap's path pairs, no id");

        let store = plugin_handle_store_ref().lock().unwrap();
        let slot = store.get(&plugin.handle()).unwrap();
        let mut seen = BTreeMap::new();
        walk(&slot.parsed.root_items, &mut |record| {
            seen.insert(record.form_id, (record.signature.to_string(), record.subrecords.iter().map(|s| (s.signature.to_string(), s.data.to_vec())).collect::<Vec<_>>()));
        });
        assert_eq!(seen[&0x0100_0800].1[1].1, b"FOLON\\arch\\wall_d.dds\0");
        let swap = seen.iter().find(|(_, (sig, _))| sig == "MSWP").map(|(id, (_, subs))| (*id, subs.clone())).expect("a swap");
        assert!(swap.0 > 0x0100_0802, "the swap takes a fresh FormID");
        let editor_id = String::from_utf8_lossy(&swap.1[0].1).into_owned();
        assert!(editor_id.starts_with("FOLON_AssetSwap_Wall_") && !editor_id.contains(&format!("{:06X}", swap.0 & 0xFF_FFFF)), "{editor_id}");
        assert_eq!(swap.1[1..], [("BNAM".to_string(), b"Arch\\Wall.BGSM\0".to_vec()), ("SNAM".to_string(), b"FOLON\\arch\\wall.bgsm\0".to_vec())]);
        for stat in [0x0100_0801, 0x0100_0802] {
            let subs = &seen[&stat].1;
            assert_eq!(subs.iter().map(|(sig, _)| sig.as_str()).collect::<Vec<_>>(), ["EDID", "MODL", "MODT", "MODS"]);
            assert_eq!(subs[3].1, swap.0.to_le_bytes());
        }
    }

    #[test]
    fn londons_vanilla_loot_follows_a_changed_item_clone() {
        use serde_json::json;
        let vanilla = |id: &str| json!({"reference": {"plugin": "Fallout4.esm", "object_id": id}});
        let misc = |id: &str, name: &str| json!({"signature": "MISC", "form_id": format!("{id}:Fallout4.esm"), "form_version": 131,
            "eid": format!("Misc{id}"), "fields": [{"Name": name}, {"MODL": "Props\\GasolineCanister.nif"}]});
        let list = |id: &str, item: serde_json::Value| json!({"signature": "LVLI", "form_id": id, "form_version": 131, "eid": format!("List{id}"),
            "fields": [{"LVLO": {"Level": 1, "Item": item, "Count": 1}}]});
        let dir = tempfile::tempdir().unwrap();
        let fallout4 = Plugin::new("Fallout4.esm", "fo4").unwrap();
        fallout4.upsert_authoring_record(&misc("059B33", "Gas Canister")).unwrap();
        fallout4.upsert_authoring_record(&misc("000902", "Tin Can")).unwrap();
        fallout4.upsert_authoring_record(&list("000900:Fallout4.esm", vanilla("059B33"))).unwrap();
        fallout4.upsert_authoring_record(&list("000901:Fallout4.esm", vanilla("000902"))).unwrap();
        let ammo = |name: &str| json!({"signature": "AMMO", "form_id": "01F276:Fallout4.esm", "form_version": 131, "eid": "Ammo10mm",
            "fields": [{"Name": name}, {"MODL": "Ammo\\10mm.nif"}]});
        fallout4.upsert_authoring_record(&ammo("10mm Round")).unwrap();
        fallout4.upsert_authoring_record(&json!({"signature": "WEAP", "form_id": "000904:Fallout4.esm", "form_version": 131, "eid": "10mm",
            "fields": [{"MODL": "Weapons\\10mm\\10mm.nif"}, {"DNAM": {"Ammo": vanilla("01F276")}}]})).unwrap();
        fallout4.upsert_authoring_record(&json!({"signature": "CONT", "form_id": "000903:Fallout4.esm", "form_version": 131,
            "eid": "TrashCan", "fields": [{"MODL": "SetDressing\\Trashcan\\trashcan01.nif"}, {"CNTO": {"Item": vanilla("000900"), "Count": 1}}]})).unwrap();

        let path = dir.path().join("LondonWorldSpace.esm");
        let mut london = Plugin::new("LondonWorldSpace.esm", "fo4").unwrap();
        london.add_master("Fallout4.esm", 0).unwrap();
        london.upsert_authoring_record(&misc("059B33", "Petrol Canister")).unwrap();
        london.upsert_authoring_record(&list("000A01", vanilla("000900"))).unwrap();
        london.upsert_authoring_record(&list("000A03", vanilla("000901"))).unwrap();
        london.upsert_authoring_record(&ammo("10mm Cartridge")).unwrap();
        london.upsert_authoring_record(&list("000A04", vanilla("000904"))).unwrap();
        let refr = |id: &str, base: &str| json!({"signature": "REFR", "form_id": id, "form_version": 131, "fields": [{"Base": vanilla(base)}]});
        london.upsert_authoring_record(&refr("000A00", "059B33")).unwrap();
        london.upsert_authoring_record(&refr("000A02", "000903")).unwrap();
        london.save(Some(&path)).unwrap();
        let london = decouple::load_source(&path).unwrap();

        let mut ids = ConverterIds::shipped("LondonWorldSpace.esm");
        let first = decouple::decouple(&london, "LondonWorldSpace.esm", "FOLON_", &Default::default(), &mut ids).unwrap();
        let rewriter = Rewriter::new(FxHashMap::default());
        let archives = LondonArchives::empty();
        let direct = FxHashSet::default();
        let mut files = Files::new(&rewriter, &NoFiles, &archives, &[], &direct);
        let (injected, _) = files.inject(&london, &fallout4, &super::super::clone_ids(&first.clones)).unwrap();
        assert_eq!(injected, [0x0900, 0x0903, 0x0904, 0x01_F276, 0x05_9B33], "the junk list, the trash can, the pistol and what they reach; not the tin can list");
        let second = decouple::decouple(&london, "LondonWorldSpace.esm", "FOLON_", &injected.iter().copied().collect(), &mut ids).unwrap();
        assert_eq!(second.asset_cloned.values().sum::<usize>(), 3, "{:?}", second.asset_cloned);

        let clone = |sig: &str, raw: u32| ids.get(&ConverterKey::new(&format!("{sig}.folon_clone"), conv_core::converter_ids::form("Fallout4.esm", raw))).unwrap().object_id;
        let (petrol, junk, trash) = (clone("MISC", 0x05_9B33), clone("LVLI", 0x0900), clone("CONT", 0x0903));
        let read = |raw: u32| london.read_authoring_record(raw, false).unwrap().unwrap().to_string();
        let names = |text: &str, id: u32| text.contains(&format!("\"{id:06X}\""));
        assert!(names(&read(0x0100_0000 | junk), petrol) && !read(0x0100_0000 | junk).contains("059B33"));
        assert!(names(&read(0x0100_0000 | trash), junk));
        assert!(names(&read(0x0100_0A01), junk), "London's list follows the junk list clone");
        assert!(names(&read(0x0100_0A00), petrol), "London's placed can is the petrol can");
        assert!(names(&read(0x0100_0A02), trash), "London's trash can is the clone");
        assert!(read(0x0100_0A03).contains("000901"), "a list that never reaches the can stays vanilla");
        let (pistol, round) = (clone("WEAP", 0x0904), clone("AMMO", 0x01_F276));
        assert!(names(&read(0x0100_0A04), pistol) && names(&read(0x0100_0000 | pistol), round), "London's pistols fire London's 10mm");
        assert!(read(0x0100_0000 | petrol).contains("Petrol Canister"));
        assert!(fallout4.read_authoring_record(0x05_9B33, false).unwrap().unwrap().to_string().contains("Gas Canister"));
        assert!(london.records().unwrap().iter().all(|r| r.form_id >> 24 != 0), "no override of Fallout4.esm left");
    }

    #[test]
    fn londons_vanilla_actors_follow_a_changed_template_unless_they_are_unique() {
        let id = |raw: u32| raw.to_le_bytes().to_vec();
        let npc = |form_id, flags: u32, template: u32| {
            let mut template_data = vec![sub("EDID", b"Actor\0"), sub("ACBS", &[&flags.to_le_bytes()[..], &[0; 16]].concat())];
            template_data.push(sub("TPLT", &id(template)));
            record("NPC_", form_id, template_data)
        };
        let fallout4 = Plugin::new("Fallout4.esm", "fo4").unwrap();
        let london = Plugin::new("LondonWorldSpace.esm", "fo4").unwrap();
        london.add_master("Fallout4.esm", 0).unwrap();
        let list = record("LVLN", 0x0901, vec![sub("EDID", b"LCharRaider\0"), sub("LVLO", &[&[1, 0, 0, 0][..], &id(0x0900), &[1, 0, 0, 0]].concat())]);
        let user = |form_id, npc: u32| record("FLST", form_id, vec![sub("EDID", b"Users\0"), sub("LNAM", &id(npc))]);
        {
            let mut store = plugin_handle_store_ref().lock().unwrap();
            let raiders = vec![npc(0x0900, 0, 0), list, npc(0x0902, 0, 0x0901), npc(0x0903, 0x20, 0x0901)];
            replace_parsed_records_in_slot_batch(store.get_mut(&fallout4.handle()).unwrap(), raiders);
            replace_parsed_records_in_slot_batch(store.get_mut(&london.handle()).unwrap(), vec![user(0x0100_0A00, 0x0902), user(0x0100_0A01, 0x0903)]);
        }
        let rewriter = Rewriter::new(FxHashMap::default());
        let (archives, direct) = (LondonArchives::empty(), FxHashSet::default());
        let mut files = Files::new(&rewriter, &NoFiles, &archives, &[], &direct);
        let cloned = super::super::clone_ids(&[("000900:Fallout4.esm".to_string(), ("350A00:LondonWorldSpace.esm".to_string(), "FOLON_EncRaider".to_string()))].into());
        assert_eq!(files.inject(&london, &fallout4, &cloned).unwrap().0, [0x0900, 0x0901, 0x0902]);
    }

    #[test]
    fn a_default_object_stays_vanilla() {
        use serde_json::json;
        let vanilla = |id: &str| json!({"reference": {"plugin": "Fallout4.esm", "object_id": id}});
        let armor = |id: &str, eid: &str| json!({"signature": "ARMO", "form_id": format!("{id}:Fallout4.esm"), "form_version": 131, "eid": eid,
            "fields": [{"AddonIndex": 0}, {"ArmorAddon": vanilla("01ED3D")}]});
        let fallout4 = Plugin::new("Fallout4.esm", "fo4").unwrap();
        fallout4.upsert_authoring_record(&json!({"signature": "ARMA", "form_id": "01ED3D:Fallout4.esm", "form_version": 131, "eid": "PipboyAA", "fields": []})).unwrap();
        fallout4.upsert_authoring_record(&armor("021B3B", "Pipboy")).unwrap();
        fallout4.upsert_authoring_record(&armor("000905", "Other")).unwrap();
        {
            let mut store = plugin_handle_store_ref().lock().unwrap();
            let slot = store.get_mut(&fallout4.handle()).unwrap();
            replace_parsed_records_in_slot_batch(slot, vec![record("DFOB", 0x1F_0728, vec![sub("EDID", b"PipboyCleanObject_DO\0"), sub("DATA", &0x02_1B3Bu32.to_le_bytes())])]);
        }
        let london = Plugin::new("LondonWorldSpace.esm", "fo4").unwrap();
        london.add_master("Fallout4.esm", 0).unwrap();
        london.upsert_authoring_record(&json!({"signature": "OTFT", "form_id": "000A00", "form_version": 131, "eid": "Starter",
            "fields": [{"Items": [vanilla("021B3B"), vanilla("000905")]}]})).unwrap();
        let rewriter = Rewriter::new(FxHashMap::default());
        let (archives, direct) = (LondonArchives::empty(), FxHashSet::default());
        let mut files = Files::new(&rewriter, &NoFiles, &archives, &[], &direct);
        let cloned = super::super::clone_ids(&[("01ED3D:Fallout4.esm".to_string(), ("350A00:LondonWorldSpace.esm".to_string(), "FOLON_PipboyAA".to_string()))].into());
        assert_eq!(files.inject(&london, &fallout4, &cloned).unwrap().0, [0x0905, 0x01_ED3D]);
    }
}

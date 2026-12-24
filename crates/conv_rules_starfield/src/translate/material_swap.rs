//! Starfield layered material swaps as FO4 material swaps (the inverse of `fo4_starfield::material_swap`).
//!
//! A Starfield `LMSW` is one `REFL` reflection blob (`BGSLayeredMaterialSwap`): `Entries` of (key `.mat` or key `MTPT`
//! material path form, override `.mat`, property snapshot) and a `SwapsCollection` of other `LMSW`s. Each replaces a whole
//! `.mat` by another, so it is an FO4 `MSWP` (`BNAM`/`SNAM` pairs).
//!
//! - [`seed`]: every `LMSW` flattened (collection first, own entries last, a later pair winning on its key), plus one
//!   generated `MSWP` per distinct multi-swap list a converted record carries (FO4 holds one swap per slot).
//! - [`convert`] (pre): `LMSW` -> `MSWP` at the same FormKey; REFR/ACHR `XLMS` -> `XMSP`, base `MOLM` -> `MODS`, ARMA
//!   `MLM1..4` -> `MO2S..MO5S`, ARMO `MLM2`/`MLM4` -> `MO2S`/`MO4S`; several swaps point at their generated `MSWP`. Each
//!   `MSWP` announces its override `.mat`s ([`SWAP_TARGETS`]) so the material stage bakes the ones no NIF names.
//!
//! Paths are what the NIF stage writes into the shader's material name, `Materials\` left out, from the
//! [`MATERIAL_PATHS`] registry the run installs; without it the Starfield `.mat` path stays. Not carried: swap keywords,
//! editor components, and the property snapshots of 18 swaps (`UVScale`, colours; `lmsw_properties_dropped`).

use std::collections::BTreeSet;

use conv_core::converter_ids::{form, ConverterKey};
use conv_core::error::ConversionError;
use conv_core::plugin::{Plugin, Sig};
use conv_rules_fo76::translate::fields::{put, take, Entry};
use conv_translate::driver::mapper::{Mapper, MapperState};
use conv_translate::driver::Cand;
use conv_translate::emit::Emitter;
use conv_translate::rec::TRec;
use conv_translate::site::FormKey;
use conv_translate::world::{Decision, Outcome, Warning, World};
use rayon::prelude::*;
use rustc_hash::FxHashMap;

/// Decision: an `MSWP`'s override `.mat` paths (Starfield form, no `Materials\` root), one per line.
pub const SWAP_TARGETS: &str = "starfield_material_swap_targets";
/// Registry: the run's [`MaterialPaths`].
pub const MATERIAL_PATHS: &str = "starfield/material_paths";
const SWAPS: &str = "starfield/material_swaps";

/// A Starfield `.mat` path (no `Materials\` root) → the `MSWP` path the run's NIFs name.
pub struct MaterialPaths(pub Box<dyn Fn(&str) -> String + Send + Sync>);

/// `(key, override)` material paths, keys unique (ASCII case-insensitive).
pub type Pairs = Vec<(String, String)>;

#[derive(Default)]
pub struct Swaps {
    /// Flattened pairs per `LMSW` raw FormID; only swaps with a pair.
    pub pairs: FxHashMap<u32, Pairs>,
    /// `LMSW`s whose own entries carry a property snapshot.
    pub with_properties: Vec<u32>,
    /// A base record's (raw FormID) `MOLM` list of live swaps.
    pub base_lists: FxHashMap<u32, Vec<u32>>,
    /// A multi-swap list → its generated `MSWP`.
    pub merged: FxHashMap<Vec<u32>, FormKey>,
}

/// An empty list's element type.
const LIST_EMPTY: u32 = 0xFFFF_FF01;
/// A list of form references (8 bytes each: `0xFFFFFF0D`, FormID).
const LIST_REFS: u32 = 0xFFFF_FF05;
const REF_LEN: usize = 8;
const ENTRY_CLASS: &[u8] = b"BGSLayeredMaterialSwap::Entry\0";

#[derive(Debug, Default, PartialEq)]
pub struct Layered {
    /// (key path, key `MTPT` raw FormID, override path).
    pub entries: Vec<(String, u32, String)>,
    pub collection: Vec<u32>,
    pub properties: bool,
}

fn chunks(blob: &[u8]) -> Option<Vec<(&[u8], &[u8])>> {
    let mut out = Vec::new();
    let mut at = 0;
    while at < blob.len() {
        let len = u32::from_le_bytes(blob.get(at + 4..at + 8)?.try_into().ok()?) as usize;
        out.push((&blob[at..at + 4], blob.get(at + 8..at + 8 + len)?));
        at += 8 + len;
    }
    (out.first()?.0 == b"BETH").then_some(out)
}

fn u32_at(d: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(d.get(at..at + 4)?.try_into().ok()?))
}

/// A `u16`-length string (the length counts its NUL), and the offset past it.
fn string(d: &[u8], at: usize) -> Option<(String, usize)> {
    let len = u16::from_le_bytes(d.get(at..at + 2)?.try_into().ok()?) as usize;
    let bytes = d.get(at + 2..at + 2 + len)?;
    Some((String::from_utf8_lossy(bytes.strip_suffix(&[0]).unwrap_or(bytes)).into_owned(), at + 2 + len))
}

/// A `BGSLayeredMaterialSwap` blob: chunks `BETH`, `STRT`, `TYPE`, `CLAS`.., `OBJT`, then one `LIST`
/// per list field depth-first (keywords, entries, each entry's property lists, the collection last).
pub fn parse_layered(blob: &[u8]) -> Option<Layered> {
    let chunks = chunks(blob)?;
    let strt = chunks.iter().find(|(t, _)| *t == b"STRT")?.1;
    let entry_class = strt.windows(ENTRY_CLASS.len()).position(|w| w == ENTRY_CLASS).map(|at| at as u32);
    let lists: Vec<&[u8]> = chunks.iter().filter(|(t, _)| *t == b"LIST").map(|(_, d)| *d).collect();
    let mut out = Layered::default();
    let entries_at = entry_class.and_then(|class| lists.iter().position(|l| u32_at(l, 0) == Some(class)));
    if let Some(at) = entries_at {
        let list = lists[at];
        let mut pos = 8;
        for _ in 0..u32_at(list, 4)? {
            let (key, next) = string(list, pos)?;
            let form = u32_at(list, next + 4)?;
            let (over, next) = string(list, next + REF_LEN)?;
            out.entries.push((key, form, over));
            pos = next;
        }
        // Keywords, entries, one property list per entry, the collection; anything else is a snapshot row.
        out.properties = lists.iter().enumerate().any(|(i, l)| i > at && i + 1 < lists.len() && u32_at(l, 0) != Some(LIST_EMPTY));
    }
    let last = *lists.last()?;
    if lists.len() >= 2 && u32_at(last, 0) == Some(LIST_REFS) {
        out.collection = (0..u32_at(last, 4)? as usize).map(|i| u32_at(last, 8 + i * REF_LEN + 4)).collect::<Option<_>>()?;
    }
    Some(out)
}

/// A `BGSMaterialPathForm` (`MTPT`) blob's `Material` path: the `OBJT` body after its class id.
pub fn material_path_form(blob: &[u8]) -> Option<String> {
    let objt = chunks(blob)?.into_iter().find(|(t, _)| *t == b"OBJT")?.1;
    string(objt, 4).map(|(path, _)| path).filter(|p| !p.is_empty())
}

/// Backslashes, no `Materials\` root, no surrounding blanks.
pub(super) fn clean(path: &str) -> String {
    let p = path.trim().replace('/', "\\");
    let p = p.trim_start_matches('\\');
    match p.get(..10) {
        Some(root) if root.eq_ignore_ascii_case("materials\\") => p[10..].to_string(),
        _ => p.to_string(),
    }
}

/// Adds `(key, over)`; a later pair replaces an earlier one on the same key.
fn push_pair(pairs: &mut Pairs, key: String, over: String) {
    if key.is_empty() || over.is_empty() {
        return;
    }
    pairs.retain(|(k, _)| !k.eq_ignore_ascii_case(&key));
    pairs.push((key, over));
}

fn merge<'a>(lists: impl IntoIterator<Item = &'a Pairs>) -> Pairs {
    let mut out = Pairs::new();
    for (k, v) in lists.into_iter().flatten() {
        push_pair(&mut out, k.clone(), v.clone());
    }
    out
}

/// Collections deeper than vanilla's 2 levels (or cyclic) stop here.
const MAX_DEPTH: usize = 4;

fn flatten(raw: u32, layered: &FxHashMap<u32, Layered>, mtpt: &dyn Fn(u32) -> Option<String>, depth: usize, out: &mut Pairs) {
    let Some(l) = layered.get(&raw).filter(|_| depth <= MAX_DEPTH) else { return };
    for &child in &l.collection {
        flatten(child, layered, mtpt, depth + 1, out);
    }
    for (key, form, over) in &l.entries {
        let key = if key.is_empty() && *form != 0 { mtpt(*form).unwrap_or_default() } else { key.clone() };
        push_pair(out, clean(&key), clean(over));
    }
}

/// A swap list subrecord: `XLMS` is a bare FormID array, `MOLM`/`MLMx` a `u16` count first.
fn swap_list(sig: &Sig, data: &[u8]) -> Vec<u32> {
    let body = if sig == b"XLMS" { data } else { data.get(2..).unwrap_or_default() };
    body.chunks_exact(4).map(|c| u32::from_le_bytes(c.try_into().unwrap())).filter(|r| *r != 0).collect()
}

/// The swaps of `raws` that convert, each at its last position (a later swap wins).
fn live(swaps: &Swaps, raws: impl IntoIterator<Item = u32>) -> Vec<u32> {
    let mut out: Vec<u32> = Vec::new();
    for r in raws.into_iter().filter(|r| swaps.pairs.contains_key(r)) {
        out.retain(|x| *x != r);
        out.push(r);
    }
    out
}

/// The FO4 slot a Starfield swap list subrecord of a `rec` record fills.
fn slot(world: &World, rec: &Sig, sub: &Sig) -> Option<Sig> {
    let target = match (rec, sub) {
        (b"REFR" | b"ACHR", b"XLMS") => *b"XMSP",
        (b"ARMA", b"MLM1") => *b"MO2S",
        (b"ARMA", b"MLM2") => *b"MO3S",
        (b"ARMA", b"MLM3") => *b"MO4S",
        (b"ARMA", b"MLM4") => *b"MO5S",
        (b"ARMO", b"MLM2") => *b"MO2S",
        (b"ARMO", b"MLM4") => *b"MO4S",
        (_, b"MOLM") => *b"MODS",
        _ => return None,
    };
    world.target_defs.rec(rec)?.first(&target).map(|_| target)
}

/// A placed ref's swaps: its base's `MOLM` list, then its own `XLMS`.
// shortcut: Starfield's stacking order is not established (no symbol names for the apply path). Assumed: a ref's XLMS applies on top of its base's MOLM and a
// later list element wins; FO4 replaces the base MODS with the ref XMSP, so the ref's swap carries both.
// Confirm with one in-game pair (a ref whose XLMS and base MOLM share a key) and flip the order here.
fn placed_list(swaps: &Swaps, base: Option<u32>, own: &[u32]) -> Vec<u32> {
    let inherited = base.and_then(|b| swaps.base_lists.get(&b)).cloned().unwrap_or_default();
    live(swaps, inherited.into_iter().chain(own.iter().copied()))
}

fn registry(world: &World) -> Option<&Swaps> {
    world.registries.try_get::<Swaps>(SWAPS)?.first()
}

fn out_path(world: &World, path: &str) -> String {
    match world.registries.try_get::<MaterialPaths>(MATERIAL_PATHS).and_then(|p| p.first()) {
        Some(paths) => (paths.0)(path),
        None => path.to_string(),
    }
}

pub(super) fn source_raw(world: &World, key: FormKey) -> Option<u32> {
    world.names.name(key.plugin).eq_ignore_ascii_case(&world.source.name).then(|| world.source.own_index() << 24 | key.local)
}

/// Every swap list a converted record carries (the placed refs' with their base's).
fn record_lists(world: &World, swaps: &Swaps, source: &Plugin, sig: &Sig) -> Vec<Vec<u32>> {
    source
        .form_ids(sig)
        .par_iter()
        .filter_map(|&raw| source.read(raw))
        .flat_map_iter(|rec| {
            let base = rec.first(b"NAME").and_then(|d| u32_at(d, 0));
            let mut lists = Vec::new();
            for s in rec.subs.iter().filter(|s| slot(world, sig, &s.sig).is_some()) {
                let own = swap_list(&s.sig, &s.data);
                lists.push(if s.sig == *b"XLMS" { placed_list(swaps, base, &own) } else { live(swaps, own) });
            }
            lists
        })
        .collect()
}

/// Flattens every `LMSW` and gives each distinct multi-swap list a generated `MSWP`, keyed by the list. Returns (swaps
/// with a pair, generated swaps).
pub fn seed(world: &mut World, state: &mut MapperState) -> Result<(usize, usize), ConversionError> {
    let source = world.source.clone();
    let layered: FxHashMap<u32, Layered> =
        source.form_ids(b"LMSW").par_iter().filter_map(|&raw| Some((raw, parse_layered(source.read(raw)?.first(b"REFL")?)?))).collect();
    let mtpt = |raw: u32| source.read(raw).filter(|r| r.sig == *b"MTPT").and_then(|r| material_path_form(r.first(b"REFL")?));
    let mut swaps = Swaps::default();
    for &raw in layered.keys() {
        let mut pairs = Pairs::new();
        flatten(raw, &layered, &mtpt, 0, &mut pairs);
        if !pairs.is_empty() {
            swaps.pairs.insert(raw, pairs);
        }
    }
    swaps.with_properties = layered.iter().filter(|(_, l)| l.properties).map(|(raw, _)| *raw).collect();
    let mut sigs: Vec<Sig> = world.source_defs.recs.iter().filter(|(_, r)| r.first(b"MOLM").is_some()).map(|(s, _)| *s).collect();
    sigs.sort_unstable();
    swaps.base_lists = sigs
        .iter()
        .flat_map(|sig| source.form_ids(sig).iter().copied())
        .collect::<Vec<u32>>()
        .par_iter()
        .filter_map(|&raw| {
            let list = live(&swaps, swap_list(b"MOLM", source.read(raw)?.first(b"MOLM")?));
            (!list.is_empty()).then_some((raw, list))
        })
        .collect();
    sigs.extend([*b"REFR", *b"ACHR", *b"ARMA", *b"ARMO"]);
    sigs.sort_unstable();
    sigs.dedup();
    let lists: BTreeSet<Vec<u32>> = sigs.iter().flat_map(|sig| record_lists(world, &swaps, &source, sig)).filter(|l| l.len() > 1).collect();
    if !lists.is_empty() {
        // Generated ids must not take a source id the run preserves.
        state.reserved.extend(source.all_form_ids().map(|raw| raw & 0x00FF_FFFF));
        // A source key no record has: a merged swap's id comes from its key alone.
        let scratch = FormKey { plugin: world.names.intern("__b21_scratch__"), local: 0 };
        let identities: Vec<String> = lists.iter().map(|l| list_identity(world, l)).collect();
        let mut mapper = Mapper { state, map: &mut world.mapper };
        swaps.merged = lists
            .into_iter()
            .zip(identities)
            .map(|(l, identity)| {
                let id = mapper.allocate_keyed(scratch, &ConverterKey::new("MSWP.sf_multi", identity));
                mapper.map.remove(&scratch);
                Ok((l, id?))
            })
            .collect::<Result<_, ConversionError>>()?;
    }
    let counts = (swaps.pairs.len(), swaps.merged.len());
    world.registries.insert(SWAPS, vec![swaps]);
    Ok(counts)
}

/// A swap list's source records, in order: the identity of the `MSWP` merged from it.
fn list_identity(world: &World, list: &[u32]) -> String {
    let form_of = |raw: u32| world.source_key(raw).map_or_else(|| format!("{raw:08X}"), |k| form(world.names.name(k.plugin), k.local).to_string());
    list.iter().map(|&raw| form_of(raw)).collect::<Vec<_>>().join(",")
}

/// The `MSWP` a converted list points at: its one swap, or the list's generated swap.
fn list_key(world: &World, swaps: &Swaps, list: &[u32]) -> Option<FormKey> {
    match list {
        [] => None,
        [one] => world.source_key(*one),
        _ => swaps.merged.get(list).copied(),
    }
}

fn mswp_entries(world: &World, edid: Option<Entry>, pairs: &Pairs) -> Vec<Entry> {
    let mut out: Vec<Entry> = edid.into_iter().collect();
    for (k, v) in pairs {
        out.push(Entry::str(b"BNAM", &out_path(world, k)));
        out.push(Entry::str(b"SNAM", &out_path(world, v)));
    }
    out
}

fn to_mswp(world: &World, swaps: &Swaps, c: &mut Cand) -> Outcome {
    let raw = source_raw(world, c.source);
    let Some(pairs) = raw.and_then(|r| swaps.pairs.get(&r)) else {
        return Outcome::drop("lmsw_no_substitutions", "Starfield LMSW with no key/override pair");
    };
    let edid = take(c).into_iter().find(|e| e.is(b"EDID"));
    let mut targets: Vec<&str> = pairs.iter().map(|(_, v)| v.as_str()).filter(|v| v.to_ascii_lowercase().ends_with(".mat")).collect();
    targets.sort_unstable();
    targets.dedup();
    c.decisions.push(Decision { kind: SWAP_TARGETS, message: targets.join("\n") });
    let mut out = Outcome::KEEP;
    if raw.is_some_and(|r| swaps.with_properties.contains(&r)) {
        // shortcut: property snapshots (7 reachable entries, UVScale/colour) are dropped; legacy could
        // fold UVScale into a per-swap BGSM variant if one of those surfaces is visibly off.
        out.warnings.push(Warning::new("lmsw_properties_dropped", ""));
    }
    c.rec.sig = *b"MSWP";
    put(c, mswp_entries(world, edid, pairs));
    out
}

/// Pre: `LMSW` → `MSWP`; swap lists → their FO4 single-swap slot.
pub fn convert(world: &World, c: &mut Cand) -> Outcome {
    let Some(swaps) = registry(world) else { return Outcome::KEEP };
    let sig = c.rec.sig;
    if sig == *b"LMSW" {
        return to_mswp(world, swaps, c);
    }
    if !c.rec.subs.iter().any(|s| slot(world, &sig, &s.sig).is_some()) {
        return Outcome::KEEP;
    }
    // The source record: the decoded subrecords need not keep raw FormIDs.
    let Some(src) = source_raw(world, c.source).and_then(|raw| world.source.read(raw)) else { return Outcome::KEEP };
    let base = src.first(b"NAME").and_then(|d| u32_at(d, 0));
    let mut lists = src.subs.iter().filter(|s| slot(world, &sig, &s.sig).is_some()).map(|s| {
        let own = swap_list(&s.sig, &s.data);
        if s.sig == *b"XLMS" { placed_list(swaps, base, &own) } else { live(swaps, own) }
    });
    let entries = take(c);
    let mut out = Vec::with_capacity(entries.len());
    for e in entries {
        let Some(target) = slot(world, &sig, &e.sig) else {
            out.push(e);
            continue;
        };
        if let Some(key) = lists.next().and_then(|l| list_key(world, swaps, &l)) {
            out.push(Entry::fk(&target, key));
        }
    }
    put(c, out);
    Outcome::KEEP
}

/// The live `LMSW` a raw FormID names (an OMOD/template `MaterialSwaps` value).
pub fn swap_of(world: &World, raw: u32) -> Option<FormKey> {
    registry(world)?.pairs.contains_key(&raw).then(|| world.source_key(raw)).flatten()
}

/// The generated `MSWP`s [`seed`] keyed, in id order.
pub fn emit(world: &World, out: &mut conv_core::world::World, emitter: &mut Emitter) -> Result<usize, ConversionError> {
    let Some(swaps) = registry(world) else { return Ok(0) };
    let mut merged: Vec<(&Vec<u32>, &FormKey)> = swaps.merged.iter().collect();
    merged.sort_by_key(|(_, k)| k.local);
    for (list, key) in &merged {
        let pairs = merge(list.iter().filter_map(|r| swaps.pairs.get(r)));
        let head = TRec { sig: *b"MSWP", key: **key, flags: 0, version_control: 0, form_version: 131, version2: 0, subs: Vec::new(), sites: Vec::new(), warnings: Vec::new() };
        let mut c = Cand::new(**key, head, Vec::new());
        put(&mut c, mswp_entries(world, Some(Entry::str(b"EDID", &merged_editor_id(&list_identity(world, list)))), &pairs));
        out.try_add(emitter.bind(&world.names, &c.rec, c.rec.subs.clone(), &c.rec.sites))?;
    }
    Ok(merged.len())
}

/// `SFLMSW_<FNV-1a 64 of the list's source records>` ([`list_identity`]): stable across runs whatever ids the swaps
/// get and whatever the master order.
fn merged_editor_id(identity: &str) -> String {
    let hash = identity.bytes().fold(0xCBF2_9CE4_8422_2325u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x100_0000_01B3));
    format!("SFLMSW_{hash:016X}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fo4_starfield::material_swap::layered_swap_blob;

    #[test]
    fn swap_blobs_read_flatten_and_list_by_last_place() {
        let pairs = [("Common\\Glow\\GlowBright01.mat", "Common\\Glow\\GlowRed.mat"), ("A\\B.mat", "A\\C.mat")].map(|(a, b)| (a.to_string(), b.to_string()));
        let l = parse_layered(&layered_swap_blob(&pairs)).unwrap();
        assert_eq!(l.entries, pairs.iter().map(|(k, v)| (k.clone(), 0, v.clone())).collect::<Vec<_>>());
        assert!(l.collection.is_empty() && !l.properties);
        {
            let entry = |k: &str, v: &str| (k.to_string(), 0, v.to_string());
            let layered: FxHashMap<u32, Layered> = [
                (1, Layered { entries: vec![entry("a.mat", "b.mat"), entry("c.mat", "d.mat")], ..Default::default() }),
                (2, Layered { entries: vec![(String::new(), 9, "f.mat".into())], collection: vec![1], ..Default::default() }),
                (3, Layered { entries: vec![entry("A.MAT", "x.mat")], collection: vec![2], ..Default::default() }),
            ]
            .into_iter()
            .collect();
            let mtpt = |raw: u32| (raw == 9).then(|| "Materials\\e.mat".to_string());
            let mut pairs = Pairs::new();
            flatten(3, &layered, &mtpt, 0, &mut pairs);
            let want = [("c.mat", "d.mat"), ("e.mat", "f.mat"), ("A.MAT", "x.mat")].map(|(a, b)| (a.to_string(), b.to_string()));
            assert_eq!(pairs, want, "depth 2, MTPT key without its root, own entry overrides the collection's");
        }
        {
            let mut swaps = Swaps::default();
            for r in [1, 2, 3] {
                swaps.pairs.insert(r, vec![("k".into(), format!("{r}.mat"))]);
            }
            swaps.base_lists.insert(0x50, vec![3, 1]);
            assert_eq!(swap_list(b"MOLM", &[2, 0, 1, 0, 0, 0, 7, 0, 0, 0]), vec![1, 7]);
            assert_eq!(swap_list(b"XLMS", &[1, 0, 0, 0, 2, 0, 0, 0]), vec![1, 2]);
            assert_eq!(placed_list(&swaps, Some(0x50), &[2, 1, 7]), vec![3, 2, 1], "base first, unknown 7 out, 1 moves last");
            assert_eq!(merged_editor_id("starfield.esm:000001,starfield.esm:000002"), merged_editor_id("starfield.esm:000001,starfield.esm:000002"));
            assert_ne!(merged_editor_id("starfield.esm:000001,starfield.esm:000002"), merged_editor_id("starfield.esm:000002,starfield.esm:000001"));
        }
    }

    /// Real records (`STARFIELD_ESM` = the installed `Starfield.esm`): every LMSW parses, a composite,
    /// an MTPT-keyed entry, a multi-swap REFR list, apparel lists.
    #[test]
    #[ignore = "set STARFIELD_ESM to the installed master"]
    fn vanilla_starfield_swaps() {
        let plugin = Plugin::open(std::path::Path::new(&std::env::var("STARFIELD_ESM").unwrap())).unwrap();
        let config = conv_translate::world::RunConfig { source_game: "starfield".into(), target_game: "fo4".into(), output_plugin: "Starfield.esm".into(), target_localized: false };
        let mut w = World::new(config, std::sync::Arc::new(plugin), false, Default::default(), Vec::new(), Vec::new()).unwrap();
        let mut state = MapperState::new(conv_translate::driver::mapper_options(&w), Default::default());
        let lmsw = w.source.form_ids(b"LMSW").len();
        let parsed = w.source.form_ids(b"LMSW").iter().filter(|r| w.source.read(**r).and_then(|r| parse_layered(r.first(b"REFL")?)).is_some()).count();
        assert_eq!(parsed, lmsw, "every LMSW REFL parses");
        let (live, merged) = seed(&mut w, &mut state).unwrap();
        let swaps = registry(&w).unwrap();
        let mtpt_keyed = w.source.form_ids(b"LMSW").iter().filter_map(|r| parse_layered(w.source.read(*r)?.first(b"REFL")?)).flat_map(|l| l.entries).filter(|e| e.1 != 0).count();
        let distinct_targets: BTreeSet<String> = swaps.pairs.values().flatten().map(|(_, v)| v.to_ascii_lowercase()).collect();
        let distinct_keys: BTreeSet<String> = swaps.pairs.values().flatten().map(|(k, _)| k.to_ascii_lowercase()).collect();
        println!("LMSW {lmsw}, with pairs {live}, merged {merged}, MTPT-keyed entries {mtpt_keyed}, properties {}, overrides {}, overrides never a key {}", swaps.with_properties.len(), distinct_targets.len(), distinct_targets.difference(&distinct_keys).count());

        // Light_Swap_Glow_Red_02 (0008E0): a collection only (0008FF).
        assert_eq!(parse_layered(w.source.read(0x0008E0).unwrap().first(b"REFL").unwrap()).unwrap().collection, vec![0x0008FF]);
        assert_eq!(swaps.pairs[&0x0008E0], swaps.pairs[&0x0008FF]);
        // An MTPT key resolves to the form's path.
        let (raw, entry) = w.source.form_ids(b"LMSW").iter().find_map(|r| Some((*r, parse_layered(w.source.read(*r)?.first(b"REFL")?)?.entries.into_iter().find(|e| e.1 != 0)?))).unwrap();
        let path = clean(&material_path_form(w.source.read(entry.1).unwrap().first(b"REFL").unwrap()).unwrap());
        assert!(swaps.pairs[&raw].iter().any(|(k, _)| k.eq_ignore_ascii_case(&path)), "{raw:06X}: {path}");

        let run = |sig: &[u8; 4], raw: u32| {
            let rec = w.source.read(raw).unwrap();
            let entries = rec.subs.iter().map(|s| Entry::bytes(&s.sig, &s.data)).collect();
            let mut c = crate::translate::records::tests::cand(sig, entries);
            c.source = w.source_key(raw).unwrap();
            let outcome = convert(&w, &mut c);
            assert!(c.apply(outcome));
            c
        };
        let key_of = |c: &Cand, sub: &Sig| c.rec.sites.iter().find(|s| c.rec.subs[s.sub as usize].sig == *sub).map(|s| s.kind.clone());
        // REFR 000808: XLMS [0AA243, 001EC9] → one generated swap with both swaps' pairs.
        let refr = run(b"REFR", 0x000808);
        let list = placed_list(swaps, Some(u32_at(w.source.read(0x000808).unwrap().first(b"NAME").unwrap(), 0).unwrap()), &[0x0AA243, 0x001EC9]);
        assert_eq!(key_of(&refr, b"XMSP"), Some(conv_translate::site::SiteKind::FormRef(swaps.merged[&list])));
        assert!(refr.rec.subs.iter().all(|s| s.sig != *b"XLMS"));
        // ARMA 0059F9: MLM1..MLM4 → MO2S..MO5S, each the one swap 3329B7.
        let arma = run(b"ARMA", 0x0059F9);
        for sub in [b"MO2S", b"MO3S", b"MO4S", b"MO5S"] {
            assert_eq!(key_of(&arma, sub), Some(conv_translate::site::SiteKind::FormRef(w.source_key(0x3329B7).unwrap())), "{}", String::from_utf8_lossy(sub));
        }
        // STAT 001558: a five-swap MOLM → MODS.
        let stat = run(b"STAT", 0x001558);
        assert!(key_of(&stat, b"MODS").is_some());
        let mswp = run(b"LMSW", 0x002883);
        assert_eq!(&mswp.rec.sig, b"MSWP");
        assert_eq!(mswp.rec.subs.iter().filter(|s| s.sig == *b"BNAM").count(), 1);
        assert_eq!(mswp.decisions[0].kind, SWAP_TARGETS);
        // Medic Uniform (0028A5): an object-template row, property 14 → that swap, which converts.
        use conv_codecs::Codec;
        let medic = w.source.read(0x0028A5).unwrap();
        let rows: Vec<_> = medic.subs.iter().filter(|s| s.sig == *b"OBTS").filter_map(|s| conv_codecs::obts::Obts::parse(&s.data, ())).flat_map(|o| o.properties).collect();
        assert!(rows.iter().any(|p| p.property_code() == 14 && p.value1 == 0x002883));
        assert_eq!(swap_of(&w, 0x002883), w.source_key(0x002883));
    }
}

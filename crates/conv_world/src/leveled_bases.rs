//! "Repair Placed-Child Refs" sub-pass `resolve_placed_leveled_bases`: FO76 lets a placed ref name a leveled
//! list as its base; FO4 needs a concrete `NAME` (the list, if any, in `XLIB`). The cell-slice copy already
//! writes exterior refs that way; this pass covers the interior refs Convert Interior Cells handed over
//! (`WorldState::interior_placed_refs`).
//!
//! - FO76 → FO4 `REFR` naming an `LVLI` (in `NAME`, or already in `XLIB`): `NAME` becomes Fallout4.esm's
//!   dummy MISC and `XLIB` the list, right after `NAME`; the list rolls at runtime.
//! - Any other placed ref naming its leveled list (`LVLN` for `ACHR`, else `LVLI`): `NAME` becomes one
//!   concrete leaf of the flattened list, picked by a stable hash of the ref and list, preferring the
//!   `UseLPI_<name>` default leaf and never a `FloraRad` nuke variant when a normal leaf exists. A list with
//!   no leaf in the target falls back to the source list's entries.
//! - A ref with a null, unresolvable or (for `ACHR`) non-actor base, or a list with no leaf, is removed.
//!
//! Master lists are read from the master itself and their entries renumbered into the target's master
//! table. Raw subrecord edits, no re-encode.

use conv_core::error::ConversionError;
use conv_core::engine::{Report, RuleFactory, RuleSet, RunContext};
use conv_core::plugin::{Rec, Sig, Sub};
use conv_core::world::{FormKey, World};
use rayon::prelude::*;
use rustc_hash::{FxHashMap, FxHashSet};

pub const FACTORY: RuleFactory = RuleFactory { name: "resolve_placed_leveled_bases", build };

const OBJECT_ID: u32 = 0x00FF_FFFF;
const PLACED: [Sig; 5] = [*b"REFR", *b"ACHR", *b"PHZD", *b"PGRE", *b"PGRD"];
const MAX_LEVELED_DEPTH: usize = 8;
const ENTRY_REFERENCE: usize = 4;
const FO4_DUMMY_TEMPLATE_OBJECT_ID: u32 = 0x0928C8;
const FO4_MASTER: &str = "Fallout4.esm";
const NUKED_FLORA_MARKER: &str = "FloraRad";

fn build(run: &RunContext<'_>) -> Result<Option<Box<dyn RuleSet>>, ConversionError> {
    Ok(Some(Box::new(Rules { runtime_dummy: crate::fo76_to_fo4(run), oblivion_creatures: run.source_game == "oblivion" && run.target_game == "fo4" })))
}

struct Rules {
    runtime_dummy: bool,
    oblivion_creatures: bool,
}

fn u32_at(data: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(data.get(at..at + 4)?.try_into().ok()?))
}

/// Target-side lookups, every FormID in the target's numbering.
struct Target<'w, 'h> {
    world: &'w World<'h>,
    own_index: u32,
}

impl Target<'_, '_> {
    fn is_own(&self, raw: u32) -> bool {
        raw >> 24 == self.own_index
    }

    /// The target index of plugin `name`, `None` when it is neither the target nor one of its masters.
    fn index_of(&self, name: &str) -> Option<u32> {
        if name.eq_ignore_ascii_case(&self.world.target.name) {
            return Some(self.own_index);
        }
        self.world.target.masters.iter().position(|m| m.eq_ignore_ascii_case(name)).map(|i| i as u32)
    }

    /// The record `raw` names: the target's own record, or the master's own record for a master id.
    fn record(&self, raw: u32) -> Option<Rec> {
        if self.is_own(raw) {
            return self.world.target_record(raw);
        }
        let master = self.world.masters.get((raw >> 24) as usize)?;
        master.read((master.own_index() << 24) | (raw & OBJECT_ID))
    }

    fn sig(&self, raw: u32) -> Option<Sig> {
        self.record(raw).map(|r| r.sig)
    }

    /// Non-null `LVLO`/`LVLE` entries of the leveled list `raw`, renumbered into the target's table.
    fn entries(&self, raw: u32) -> Vec<u32> {
        let Some(rec) = self.record(raw) else { return Vec::new() };
        let master = (!self.is_own(raw)).then(|| &self.world.masters[(raw >> 24) as usize]);
        let renumber = |entry: u32| -> Option<u32> {
            let Some(master) = master else { return (entry >> 24 <= self.own_index).then_some(entry) };
            let index = entry >> 24;
            let name = if index == master.own_index() { master.name.as_str() } else { master.masters.get(index as usize)?.as_str() };
            Some((self.index_of(name)? << 24) | (entry & OBJECT_ID))
        };
        rec.subs
            .iter()
            .filter(|s| s.sig == *b"LVLO" || s.sig == *b"LVLE")
            .filter_map(|s| u32_at(&s.data, ENTRY_REFERENCE))
            .filter(|entry| entry & OBJECT_ID != 0)
            .filter_map(renumber)
            .collect()
    }

    /// The editor id of the target's record `raw` (a master record the target does not override has none).
    fn editor_id(&self, raw: u32) -> Option<String> {
        let rec = self.world.target_record(raw)?;
        let bytes = rec.first(b"EDID")?;
        let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
        std::str::from_utf8(&bytes[..end]).ok().map(str::to_owned)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Leveled,
    Valid,
    Skip,
}

/// One leveled flattening (`LVLI` for object refs, `LVLN` for actors).
struct Flatten<'a> {
    leveled: Sig,
    leaf_is_valid: &'a dyn Fn(&Sig) -> bool,
    /// Signatures of the placed candidates and of every record the traversal reached.
    sigs: FxHashMap<u32, Sig>,
}

impl Flatten<'_> {
    fn classify(&self, target: &Target<'_, '_>, raw: u32) -> Kind {
        if raw & OBJECT_ID == 0 {
            return Kind::Skip;
        }
        match self.sigs.get(&raw) {
            Some(sig) if *sig == self.leveled => Kind::Leveled,
            Some(sig) if (self.leaf_is_valid)(sig) => Kind::Valid,
            Some(_) => Kind::Skip,
            // Never emitted into the output; a master id is a vanilla base nobody indexes.
            None if target.is_own(raw) => Kind::Skip,
            None => Kind::Valid,
        }
    }
}

/// Deterministic SplitMix64 index, the same rule as the cell-slice copy.
fn stable_index(seed: u64, len: usize) -> usize {
    let mut value = seed ^ 0x9E37_79B9_7F4A_7C15;
    value ^= value >> 30;
    value = value.wrapping_mul(0xBF58_476D_1CE4_E5B9);
    value ^= value >> 27;
    value = value.wrapping_mul(0x94D0_49BB_1331_11EB);
    value ^= value >> 31;
    (value as usize) % len.max(1)
}

/// FO76 "Leveled Placed Item": an `LPI_<name>` list's default leaf is `UseLPI_<name>` (its trailing digits
/// optional); nuke and harvested variants share the list.
fn default_leaf_index(base: &str, leaves: &[Option<String>]) -> Option<usize> {
    let exact = format!("use{base}");
    if let Some(index) = leaves.iter().position(|eid| eid.as_deref().is_some_and(|eid| eid.eq_ignore_ascii_case(&exact))) {
        return Some(index);
    }
    let unnumbered = base.trim_end_matches(|c: char| c.is_ascii_digit());
    if unnumbered.len() == base.len() {
        return None;
    }
    let unnumbered = format!("use{unnumbered}");
    leaves.iter().position(|eid| eid.as_deref().is_some_and(|eid| eid.eq_ignore_ascii_case(&unnumbered)))
}

fn is_nuked_leaf(edid: &str) -> bool {
    edid.as_bytes().windows(NUKED_FLORA_MARKER.len()).any(|w| w.eq_ignore_ascii_case(NUKED_FLORA_MARKER.as_bytes()))
}

fn collect(target: &Target<'_, '_>, flatten: &Flatten<'_>, entries: &FxHashMap<u32, Vec<u32>>, node: u32, visited: &mut FxHashSet<u32>, depth: usize, out: &mut Vec<u32>) {
    if depth >= MAX_LEVELED_DEPTH || !visited.insert(node) {
        return;
    }
    for &entry in entries.get(&node).into_iter().flatten() {
        match flatten.classify(target, entry) {
            Kind::Valid if !out.contains(&entry) => out.push(entry),
            Kind::Leveled => collect(target, flatten, entries, entry, visited, depth + 1, out),
            _ => {}
        }
    }
}

/// The source list's leaves, for a target list none of whose entries reached the target.
struct SourceFallback<'w, 'h> {
    world: &'w World<'h>,
    target_to_source: FxHashMap<FormKey, FormKey>,
}

impl SourceFallback<'_, '_> {
    fn source_entries(&self, list: FormKey, leveled: Sig) -> Vec<(FormKey, Option<Sig>)> {
        let world = self.world;
        let Some(rec) = world.source_record(list).filter(|r| r.sig == leveled) else { return Vec::new() };
        let source = world.source.as_ref().expect("source record");
        rec.subs
            .iter()
            .filter(|s| s.sig == *b"LVLO" || s.sig == *b"LVLE")
            .filter_map(|s| u32_at(&s.data, ENTRY_REFERENCE))
            .filter(|raw| raw & OBJECT_ID != 0 && raw >> 24 <= source.masters.len() as u32)
            .map(|raw| {
                let fk = world.source_key(raw);
                (fk, world.source_record(fk).map(|r| r.sig))
            })
            .collect()
    }

    fn leaves(&self, target: &Target<'_, '_>, flatten: &Flatten<'_>, list: u32) -> Vec<u32> {
        let world = self.world;
        let Some(source) = world.source.as_ref() else { return Vec::new() };
        let list_key = world.target_key(list);
        let Some(source_list) = self.target_to_source.get(&list_key).copied().or_else(|| {
            target.is_own(list).then(|| world.plugin_id(&source.name).map(|plugin| FormKey { plugin, local: list & OBJECT_ID })).flatten()
        }) else {
            return Vec::new();
        };
        let source_own = |fk: FormKey| world.name(fk).eq_ignore_ascii_case(&source.name);
        let resolve = |leaf: FormKey| -> Option<u32> {
            if let Some(raw) = world.map_source(leaf).and_then(|t| target.index_of(world.name(t)).map(|i| (i << 24) | t.local)) {
                if flatten.classify(target, raw) == Kind::Valid {
                    return Some(raw);
                }
            }
            if !source_own(leaf) {
                return None;
            }
            let same_local = (target.own_index << 24) | (leaf.local & OBJECT_ID);
            (flatten.classify(target, same_local) == Kind::Valid).then_some(same_local)
        };
        let mut out = Vec::new();
        let mut visited = FxHashSet::default();
        self.recurse(source_list, flatten.leveled, &resolve, &mut visited, 0, &mut out);
        out
    }

    fn recurse(&self, node: FormKey, leveled: Sig, resolve: &dyn Fn(FormKey) -> Option<u32>, visited: &mut FxHashSet<FormKey>, depth: usize, out: &mut Vec<u32>) {
        if depth >= MAX_LEVELED_DEPTH || !visited.insert(node) {
            return;
        }
        for (entry, sig) in self.source_entries(node, leveled) {
            if sig == Some(leveled) {
                self.recurse(entry, leveled, resolve, visited, depth + 1, out);
            } else if let Some(leaf) = resolve(entry).filter(|leaf| !out.contains(leaf)) {
                out.push(leaf);
            }
        }
    }
}

/// Each list's leaves (an empty list means its refs are removed).
fn leaf_map(target: &Target<'_, '_>, fallback: &SourceFallback<'_, '_>, flatten: &mut Flatten<'_>, lists: &[u32]) -> FxHashMap<u32, Vec<u32>> {
    let mut entries: FxHashMap<u32, Vec<u32>> = FxHashMap::default();
    let mut queue = lists.to_vec();
    let mut visited = FxHashSet::default();
    while let Some(raw) = queue.pop() {
        if !visited.insert(raw) {
            continue;
        }
        let Some(sig) = target.sig(raw) else { continue };
        flatten.sigs.insert(raw, sig);
        if sig != flatten.leveled {
            continue;
        }
        let direct = target.entries(raw);
        queue.extend(direct.iter().filter(|e| !visited.contains(*e)));
        entries.insert(raw, direct);
    }
    lists
        .iter()
        .map(|&list| {
            let mut leaves = Vec::new();
            collect(target, flatten, &entries, list, &mut FxHashSet::default(), 0, &mut leaves);
            if leaves.is_empty() {
                leaves = fallback.leaves(target, flatten, list);
            }
            (list, leaves)
        })
        .collect()
}

enum Plan {
    /// `NAME` → the runtime dummy, `XLIB` → this list.
    Dummy(u32),
    Object(u32),
    Actor(u32),
    Remove,
}

struct Candidate {
    raw: u32,
    name: u32,
    plan: Plan,
}

fn plan(target: &Target<'_, '_>, rec: &Rec, runtime_dummy: bool) -> Option<Candidate> {
    let raw = rec.form_id;
    let name = u32_at(rec.first(b"NAME")?, 0)?;
    let sig_of = |raw: u32| target.sig(raw);
    let dummy = runtime_dummy && rec.sig == *b"REFR";
    let carried = dummy
        .then(|| u32_at(rec.first(b"XLIB")?, 0))
        .flatten()
        .filter(|list| list >> 24 <= target.own_index && sig_of(*list) == Some(*b"LVLI"));
    let list = match carried {
        Some(list) => list,
        None => {
            if name & OBJECT_ID == 0 || name >> 24 > target.own_index {
                return Some(Candidate { raw, name, plan: Plan::Remove });
            }
            let Some(base) = sig_of(name) else { return Some(Candidate { raw, name, plan: Plan::Remove }) };
            let actor = rec.sig == *b"ACHR";
            if actor && base != *b"NPC_" && base != *b"LVLN" {
                return Some(Candidate { raw, name, plan: Plan::Remove });
            }
            if base != if actor { *b"LVLN" } else { *b"LVLI" } {
                return None;
            }
            name
        }
    };
    let plan = if dummy {
        Plan::Dummy(list)
    } else if rec.sig == *b"ACHR" {
        Plan::Actor(list)
    } else {
        Plan::Object(list)
    };
    Some(Candidate { raw, name, plan })
}

/// `NAME` set to `name`; `XLIB` set to `list` right after `NAME`, or removed. `None` when nothing changes.
fn rewritten(mut rec: Rec, expected_name: u32, name: u32, list: Option<u32>) -> Option<Rec> {
    let at = rec.subs.iter().position(|s| s.sig == *b"NAME")?;
    if u32_at(&rec.subs[at].data, 0) != Some(expected_name) {
        return None;
    }
    let mut changed = rec.subs[at].data != name.to_le_bytes();
    if changed {
        rec.subs[at].data = name.to_le_bytes().to_vec();
    }
    match list {
        Some(list) => {
            let xlibs: Vec<usize> = rec.subs.iter().enumerate().filter(|(_, s)| s.sig == *b"XLIB").map(|(i, _)| i).collect();
            let canonical = xlibs == [at + 1] && rec.subs[at + 1].data == list.to_le_bytes();
            if !canonical {
                rec.subs.retain(|s| s.sig != *b"XLIB");
                let at = rec.subs.iter().position(|s| s.sig == *b"NAME").expect("NAME checked above");
                rec.subs.insert(at + 1, Sub { sig: *b"XLIB", data: list.to_le_bytes().to_vec() });
                changed = true;
            }
        }
        None => {
            let before = rec.subs.len();
            rec.subs.retain(|s| s.sig != *b"XLIB");
            changed |= before != rec.subs.len();
        }
    }
    changed.then_some(rec)
}

impl RuleSet for Rules {
    fn run(&self, world: &mut World<'_>) -> Report {
        let name = FACTORY.name;
        let mut report = Report::default();
        if self.oblivion_creatures {
            let target = Target { world, own_index: world.target.own_index() };
            let mut edits = Vec::new();
            for raw in world.target_form_ids(b"LVLN") {
                let Some(mut rec) = world.target_record(raw) else { continue };
                let before = rec.subs.len();
                rec.subs.retain(|sub| sub.sig != *b"LVLO" || u32_at(&sub.data, ENTRY_REFERENCE)
                    .is_some_and(|entry| matches!(target.sig(entry), Some(sig) if sig == *b"NPC_" || sig == *b"LVLN")));
                if before != rec.subs.len() {
                    let removed = before - rec.subs.len();
                    let count = rec.subs.iter().filter(|sub| sub.sig == *b"LVLO").count() as u8;
                    if let Some(llct) = rec.subs.iter_mut().find(|sub| sub.sig == *b"LLCT") { llct.data = vec![count]; }
                    else { rec.subs.insert(0, Sub { sig: *b"LLCT", data: vec![count] }); }
                    report.warn(name, format!("Oblivion creature list {raw:08X}: omitted {removed} entries without a published actor or list"));
                    edits.push(rec);
                }
            }
            report.changed(name, edits.len());
            world.commit(edits);
        }
        let own_index = world.target.own_index();
        let frozen = &*world;
        let target = Target { world: frozen, own_index };
        let mut candidates: Vec<u32> = frozen
            .state
            .interior_placed_refs
            .iter()
            .filter_map(|(plugin, local)| Some((target.index_of(plugin)? << 24) | (local & OBJECT_ID)))
            .filter(|raw| frozen.contains(*raw))
            .collect();
        if self.oblivion_creatures {
            candidates.extend(frozen.target_form_ids(b"ACHR"));
            candidates.sort_unstable();
            candidates.dedup();
        }
        if candidates.is_empty() {
            return report;
        }
        let scanned: Vec<(u32, Sig, Option<Candidate>)> = candidates
            .par_iter()
            .filter_map(|raw| {
                let rec = frozen.target_record(*raw).filter(|r| PLACED.contains(&r.sig))?;
                Some((*raw, rec.sig, plan(&target, &rec, self.runtime_dummy)))
            })
            .collect();
        // The placed candidates' signatures seed the leaf classification.
        let base_sigs: FxHashMap<u32, Sig> = scanned.iter().map(|(raw, sig, _)| (*raw, *sig)).collect();
        let plans: Vec<Candidate> = scanned.into_iter().filter_map(|(_, _, plan)| plan).collect();

        let dummy = target.index_of(FO4_MASTER).map(|i| (i << 24) | FO4_DUMMY_TEMPLATE_OBJECT_ID);
        let mut edits: FxHashMap<u32, Rec> = FxHashMap::default();
        let mut removed: Vec<u32> = Vec::new();
        let mut objects: Vec<&Candidate> = Vec::new();
        let mut actors: Vec<&Candidate> = Vec::new();
        for candidate in &plans {
            match candidate.plan {
                Plan::Remove => removed.push(candidate.raw),
                Plan::Dummy(list) => {
                    let Some(dummy) = dummy else { continue };
                    let rec = edits.remove(&candidate.raw).or_else(|| frozen.target_record(candidate.raw)).expect("planned record");
                    if let Some(rec) = rewritten(rec, candidate.name, dummy, Some(list)) {
                        edits.insert(candidate.raw, rec);
                    }
                }
                Plan::Object(_) => objects.push(candidate),
                Plan::Actor(_) => actors.push(candidate),
            }
        }

        if !objects.is_empty() || !actors.is_empty() {
            let fallback = SourceFallback { world: frozen, target_to_source: frozen.mappings().map(|(s, t)| (t, s)).collect() };
            let lists = |refs: &[&Candidate]| -> Vec<u32> {
                let mut seen = FxHashSet::default();
                refs.iter().filter_map(|c| match c.plan {
                    Plan::Object(list) | Plan::Actor(list) => seen.insert(list).then_some(list),
                    _ => None,
                }).collect()
            };
            let not_lvli = |sig: &Sig| *sig != *b"LVLI";
            let npc = |sig: &Sig| *sig == *b"NPC_";
            let mut object_flatten = Flatten { leveled: *b"LVLI", leaf_is_valid: &not_lvli, sigs: base_sigs.clone() };
            let mut actor_flatten = Flatten { leveled: *b"LVLN", leaf_is_valid: &npc, sigs: base_sigs };
            let object_lists = lists(&objects);
            let actor_lists = lists(&actors);
            let mut object_leaves = leaf_map(&target, &fallback, &mut object_flatten, &object_lists);
            let actor_leaves = leaf_map(&target, &fallback, &mut actor_flatten, &actor_lists);

            for leaves in object_leaves.values_mut().filter(|l| l.len() >= 2) {
                let kept: Vec<u32> = leaves.iter().copied().filter(|leaf| !target.editor_id(*leaf).is_some_and(|e| is_nuked_leaf(&e))).collect();
                if !kept.is_empty() && kept.len() < leaves.len() {
                    *leaves = kept;
                }
            }
            let preferred = |lists: &[u32], leaves: &FxHashMap<u32, Vec<u32>>| -> FxHashMap<u32, u32> {
                lists
                    .iter()
                    .filter_map(|list| {
                        let leaves = leaves.get(list).filter(|l| l.len() >= 2)?;
                        let base = target.editor_id(*list)?;
                        let eids: Vec<Option<String>> = leaves.iter().map(|l| target.editor_id(*l)).collect();
                        Some((*list, leaves[default_leaf_index(&base, &eids)?]))
                    })
                    .collect()
            };
            let object_preferred = preferred(&object_lists, &object_leaves);
            let actor_preferred = preferred(&actor_lists, &actor_leaves);
            for (refs, leaves, preferred) in [(&objects, &object_leaves, &object_preferred), (&actors, &actor_leaves, &actor_preferred)] {
                for candidate in refs.iter() {
                    let (Plan::Object(list) | Plan::Actor(list)) = candidate.plan else { continue };
                    let Some(leaves) = leaves.get(&list) else { continue };
                    if leaves.is_empty() {
                        removed.push(candidate.raw);
                        continue;
                    }
                    let pick = preferred.get(&list).copied().filter(|p| leaves.contains(p)).unwrap_or_else(|| {
                        leaves[stable_index(((candidate.raw as u64) << 32) ^ candidate.name as u64, leaves.len())]
                    });
                    let rec = edits.remove(&candidate.raw).or_else(|| frozen.target_record(candidate.raw)).expect("planned record");
                    if let Some(rec) = rewritten(rec, candidate.name, pick, None) {
                        edits.insert(candidate.raw, rec);
                    }
                }
            }
        }

        report.changed(name, edits.len());
        world.commit(edits.into_values().collect());
        let removed: FxHashSet<u32> = removed.into_iter().collect();
        report.deleted(name, removed.len());
        for raw in removed {
            world.delete(raw);
        }
        report
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oblivion_omitted_creatures_leave_no_placed_or_leveled_base_links() {
        use conv_core::plugin::Plugin;
        let rec = |sig, id, subs| Rec { sig, form_id: id, flags: 0, version_control: 0, form_version: 131, version2: 0, subs };
        let name = |id: u32| Sub { sig: *b"NAME", data: id.to_le_bytes().to_vec() };
        let entry = |id: u32| Sub { sig: *b"LVLO", data: [1u32.to_le_bytes(), id.to_le_bytes(), 1u32.to_le_bytes()].concat() };
        let plugin = Plugin::from_records("Out.esm", &[], &[
            rec(*b"NPC_", 0x800, vec![]), rec(*b"MISC", 0x801, vec![]),
            rec(*b"LVLN", 0x900, vec![Sub { sig: *b"LLCT", data: vec![4] }, entry(0x800), entry(0x801), entry(0x899), entry(0)]),
            rec(*b"ACHR", 0xa00, vec![name(0x800)]), rec(*b"ACHR", 0xa01, vec![name(0x899)]),
            rec(*b"ACHR", 0xa02, vec![name(0x900)]),
        ]).unwrap();
        let mut world = World::new(plugin, vec![], None);
        let rules = Rules { runtime_dummy: false, oblivion_creatures: true };
        rules.run(&mut world);
        let list = world.target_record(0x900).unwrap();
        assert_eq!(list.first(b"LLCT"), Some([1].as_slice()));
        assert_eq!(list.subs.iter().filter(|sub| sub.sig == *b"LVLO").count(), 1);
        assert!(world.target_record(0xa00).is_some());
        assert!(world.target_record(0xa01).is_none());
        assert_eq!(world.target_record(0xa02).unwrap().first(b"NAME"), Some(0x800u32.to_le_bytes().as_slice()));
        rules.run(&mut world);
        assert_eq!(world.target_record(0x900).unwrap().subs, list.subs);
    }

    #[test]
    fn rewrite_puts_one_xlib_after_name() {
        let sub = |sig: &[u8; 4], v: u32| Sub { sig: *sig, data: v.to_le_bytes().to_vec() };
        let rec = Rec { sig: *b"REFR", form_id: 0x0100_0800, flags: 0, version_control: 0, form_version: 131, version2: 0, subs: vec![sub(b"XLIB", 3), sub(b"NAME", 0x0100_1000), sub(b"XLIB", 4)] };
        let out = rewritten(rec.clone(), 0x0100_1000, 0x0009_28C8, Some(0x0100_1000)).unwrap();
        assert_eq!(out.subs, vec![sub(b"NAME", 0x0009_28C8), sub(b"XLIB", 0x0100_1000)]);
        assert!(rewritten(out.clone(), 0x0009_28C8, 0x0009_28C8, Some(0x0100_1000)).is_none());
        assert!(rewritten(rec, 0x0100_2000, 1, None).is_none());
        assert_eq!(stable_index(1, 1), 0);
    }
}

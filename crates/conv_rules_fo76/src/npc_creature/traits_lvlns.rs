//! `flatten_nested_traits_lvlns` (all game pairs): FO76 picks a role and then a face through `LVLN -> NPC_ ->
//! Traits LVLN -> NPC_`; FO4 leaves the outer actor faceless. Each pass:
//! - unwraps LVLN entries naming a single-NPC LVLI (material-list expansion leftovers) to that NPC;
//! - redirects NPC TPLT/TPTA slots naming a list whose source list chose by conditions FO4 drops to its
//!   single unconditional entry;
//! - bakes the one display name reachable through the default-template list into a nameless Traits-templated
//!   NPC;
//! - replaces an LVLN entry whose NPC delegates only Traits to another own LVLN with that list's entries
//!   (level = max, count = product, capped at 255 entries), leaving role NPCs that delegate other slots.
//!
//! Passes repeat until one changes nothing.

use conv_core::error::ConversionError;
use conv_core::plugin::{Rec, Sub};
use conv_core::world::World;
use rustc_hash::{FxHashMap, FxHashSet};

use super::creature::reference;
use super::{LVLN, NPC_, u16_at, u32_at};
use super::{BuildCtx, Outcome, Rules};
use conv_core::engine::RuleFactory;

pub const FLATTEN_NESTED_TRAITS_LVLNS: RuleFactory = RuleFactory { name: "flatten_nested_traits_lvlns", build: |c| super::rule_set(build(c)) };

const LVLI: [u8; 4] = *b"LVLI";
const LVLO_REFERENCE: usize = 4;
const LVLO_COUNT: usize = 8;
const LVLO_MIN_LEN: usize = 12;
const MAX_LVLO_ENTRIES: usize = u8::MAX as usize;
const MAX_ITERATIONS: usize = 65;

fn build(ctx: &BuildCtx<'_>) -> Result<Option<Box<dyn Rules>>, ConversionError> {
    if ctx.target_game != "fo4" {
        return Ok(None);
    }
    Ok(Some(Box::new(FlattenNestedTraits)))
}

struct FlattenNestedTraits;

impl Rules for FlattenNestedTraits {
    fn run(&self, world: &mut World<'_>) -> Outcome {
        let mut out = Outcome::default();
        for _ in 0..MAX_ITERATIONS {
            let changed = pass(world);
            if changed.is_empty() {
                return out;
            }
            out.report.changed(FLATTEN_NESTED_TRAITS_LVLNS.name, changed.len());
            world.commit(changed);
        }
        out.report.warn(FLATTEN_NESTED_TRAITS_LVLNS.name, "no fixed point after 65 passes".into());
        out
    }
}

fn own_records(w: &World, sig: &[u8; 4]) -> Vec<Rec> {
    w.target_form_ids(sig).into_iter().filter_map(|id| w.target_record(id)).collect()
}

fn pass(w: &World) -> Vec<Rec> {
    let mut lvlns: FxHashMap<u32, Rec> = own_records(w, &LVLN).into_iter().map(|r| (r.form_id, r)).collect();
    if lvlns.is_empty() {
        return Vec::new();
    }
    let npc_list = own_records(w, &NPC_);
    let npcs: FxHashMap<u32, &Rec> = npc_list.iter().map(|r| (r.form_id, r)).collect();

    let mut delegated_traits = FxHashMap::default();
    let mut non_traits_lists = FxHashSet::default();
    let mut named = FxHashMap::default();
    let mut name_candidates = Vec::new();
    for npc in &npc_list {
        let traits = traits_template(w, npc);
        if let Some(list) = traits.filter(|t| lvlns.contains_key(t)) {
            delegated_traits.insert(npc.form_id, list);
        }
        non_traits_lists.extend(non_traits_templates(w, npc).filter(|t| lvlns.contains_key(t)));
        if let Some(name) = own_display_name(npc) {
            named.insert(npc.form_id, name);
        } else if traits.is_some()
            && let Some(list) = default_template(w, npc).filter(|t| lvlns.contains_key(t))
        {
            name_candidates.push((npc.form_id, list));
        }
    }

    let wrappers = single_npc_lvli_wrappers(w, &npcs);
    let mut unwrapped = FxHashSet::default();
    for (id, list) in lvlns.iter_mut() {
        if unwrap_material_wrappers(w, list, &wrappers) {
            unwrapped.insert(*id);
        }
    }

    let fallbacks = conditional_template_fallbacks(w, &non_traits_lists, &npcs);
    let mut changed: FxHashMap<u32, Rec> = FxHashMap::default();
    if !fallbacks.is_empty() {
        for npc in &npc_list {
            let mut rec = (*npc).clone();
            if rewrite_template_refs(w, &mut rec, &fallbacks) {
                changed.insert(rec.form_id, rec);
            }
        }
    }
    for (id, list) in name_candidates {
        let Some((full, shrt)) = unique_reachable_name(w, list, &lvlns, &named) else { continue };
        let Some(mut rec) = changed.remove(&id).or_else(|| npcs.get(&id).map(|r| (*r).clone())) else { continue };
        if bake_display_name(&mut rec, full, shrt) {
            changed.insert(id, rec);
        }
    }
    for list in lvlns.values() {
        let mut rec = list.clone();
        if flatten_entries(w, &mut rec, &lvlns, &delegated_traits, &non_traits_lists, &npcs) || unwrapped.contains(&list.form_id) {
            changed.insert(rec.form_id, rec);
        }
    }
    let mut changed: Vec<Rec> = changed.into_values().collect();
    changed.sort_unstable_by_key(|r| r.form_id);
    changed
}

fn traits_template(w: &World, npc: &Rec) -> Option<u32> {
    npc.subs
        .iter()
        .filter(|s| s.sig == *b"TPTA")
        .find_map(|s| (s.data.len() >= 4).then(|| reference(w, u32_at(&s.data, 0).unwrap())).flatten())
}

fn non_traits_templates<'a>(w: &'a World, npc: &'a Rec) -> impl Iterator<Item = u32> + 'a {
    npc.subs
        .iter()
        .filter(|s| s.sig == *b"TPTA")
        .flat_map(|s| s.data.chunks_exact(4).skip(1))
        .filter_map(move |c| reference(w, u32::from_le_bytes([c[0], c[1], c[2], c[3]])))
}

fn default_template(w: &World, npc: &Rec) -> Option<u32> {
    npc.first(b"TPLT").and_then(|d| u32_at(d, 0)).and_then(|raw| reference(w, raw))
}

/// The last FULL and last SHRT.
fn own_display_name(npc: &Rec) -> Option<(Sub, Option<Sub>)> {
    let full = npc.subs.iter().rev().find(|s| s.sig == *b"FULL")?.clone();
    let shrt = npc.subs.iter().rev().find(|s| s.sig == *b"SHRT").cloned();
    Some((full, shrt))
}

fn bake_display_name(rec: &mut Rec, full: Sub, shrt: Option<Sub>) -> bool {
    if rec.has(b"FULL") {
        return false;
    }
    let at = rec.subs.iter().position(|s| s.sig == *b"DATA").unwrap_or(rec.subs.len());
    rec.subs.insert(at, full);
    if let Some(shrt) = shrt {
        rec.subs.insert(at + 1, shrt);
    }
    true
}

fn lvlo_reference(w: &World, data: &[u8]) -> Option<u32> {
    u32_at(data, LVLO_REFERENCE).and_then(|raw| reference(w, raw))
}

fn entries<'a>(rec: &'a Rec) -> impl Iterator<Item = &'a Sub> + 'a {
    rec.subs.iter().filter(|s| s.sig == *b"LVLO")
}

fn unique_reachable_name(
    w: &World,
    start: u32,
    lvlns: &FxHashMap<u32, Rec>,
    named: &FxHashMap<u32, (Sub, Option<Sub>)>,
) -> Option<(Sub, Option<Sub>)> {
    let mut names = Vec::new();
    collect_names(w, start, lvlns, named, &mut FxHashSet::default(), 0, &mut names);
    let first = names.first()?.clone();
    names.iter().all(|(full, _)| full.data == first.0.data).then_some(first)
}

fn collect_names(
    w: &World,
    current: u32,
    lvlns: &FxHashMap<u32, Rec>,
    named: &FxHashMap<u32, (Sub, Option<Sub>)>,
    visited: &mut FxHashSet<u32>,
    depth: u8,
    names: &mut Vec<(Sub, Option<Sub>)>,
) {
    if depth > 8 || !visited.insert(current) {
        return;
    }
    let Some(list) = lvlns.get(&current) else { return };
    for entry in entries(list) {
        let Some(target) = lvlo_reference(w, &entry.data) else { continue };
        if let Some(name) = named.get(&target) {
            names.push(name.clone());
        } else if lvlns.contains_key(&target) {
            collect_names(w, target, lvlns, named, visited, depth + 1, names);
        }
    }
}

fn single_npc_lvli_wrappers(w: &World, npcs: &FxHashMap<u32, &Rec>) -> FxHashMap<u32, u32> {
    own_records(w, &LVLI)
        .iter()
        .filter_map(|list| {
            let mut it = entries(list);
            let npc = lvlo_reference(w, &it.next()?.data)?;
            (it.next().is_none() && npcs.contains_key(&npc)).then_some((list.form_id, npc))
        })
        .collect()
}

fn unwrap_material_wrappers(w: &World, list: &mut Rec, wrappers: &FxHashMap<u32, u32>) -> bool {
    if wrappers.is_empty() {
        return false;
    }
    let mut changed = false;
    for entry in list.subs.iter_mut().filter(|s| s.sig == *b"LVLO") {
        let Some(npc) = lvlo_reference(w, &entry.data).and_then(|wrapper| wrappers.get(&wrapper)) else { continue };
        if entry.data.len() >= LVLO_REFERENCE + 4 {
            entry.data[LVLO_REFERENCE..LVLO_REFERENCE + 4].copy_from_slice(&npc.to_le_bytes());
            changed = true;
        }
    }
    changed
}

fn conditional_template_fallbacks(w: &World, lists: &FxHashSet<u32>, npcs: &FxHashMap<u32, &Rec>) -> FxHashMap<u32, u32> {
    let mut out = FxHashMap::default();
    let Some(source) = w.source.as_ref() else { return out };
    if lists.is_empty() {
        return out;
    }
    let mut source_of = FxHashMap::default();
    for &raw in source.form_ids(&LVLN) {
        let fk = w.source_key(raw);
        if let Some(target) = w.map_source(fk).and_then(|t| w.target_raw(t)) {
            source_of.entry(target).or_insert(raw);
        }
    }
    for list in lists {
        let Some(source_list) = source_of.get(list).and_then(|&raw| source.read(raw)) else { continue };
        let Some(fallback) = source_conditional_fallback(w, &source_list) else { continue };
        let Some(target) = w.map_source(fallback).and_then(|t| w.target_raw(t)) else { continue };
        if npcs.contains_key(&target) {
            out.insert(*list, target);
        }
    }
    out
}

fn source_conditional_fallback(w: &World, list: &Rec) -> Option<conv_core::world::FormKey> {
    let mut current = None;
    let mut current_conditioned = false;
    let mut saw_condition = false;
    let mut unconditional = Vec::new();
    for sub in &list.subs {
        if sub.sig == *b"LVLO" {
            if let Some(entry) = current.take()
                && !current_conditioned
            {
                unconditional.push(entry);
            }
            current = u32_at(&sub.data, LVLO_REFERENCE).filter(|r| *r != 0).map(|raw| w.source_key(raw));
            current_conditioned = false;
        } else if current.is_some() && matches!(&sub.sig, b"CTDA" | b"CTDT") {
            current_conditioned = true;
            saw_condition = true;
        }
    }
    if let Some(entry) = current
        && !current_conditioned
    {
        unconditional.push(entry);
    }
    (saw_condition && unconditional.len() == 1).then(|| unconditional[0])
}

fn rewrite_template_refs(w: &World, rec: &mut Rec, fallbacks: &FxHashMap<u32, u32>) -> bool {
    let mut changed = false;
    for sub in rec.subs.iter_mut().filter(|s| matches!(&s.sig, b"TPLT" | b"TPTA")) {
        for slot in sub.data.chunks_exact_mut(4) {
            let raw = u32::from_le_bytes([slot[0], slot[1], slot[2], slot[3]]);
            if let Some(replacement) = reference(w, raw).and_then(|list| fallbacks.get(&list)) {
                slot.copy_from_slice(&replacement.to_le_bytes());
                changed = true;
            }
        }
    }
    changed
}

fn flatten_entries(
    w: &World,
    list: &mut Rec,
    lvlns: &FxHashMap<u32, Rec>,
    delegated_traits: &FxHashMap<u32, u32>,
    non_traits_lists: &FxHashSet<u32>,
    npcs: &FxHashMap<u32, &Rec>,
) -> bool {
    if non_traits_lists.contains(&list.form_id) {
        return false;
    }
    let mut changed = false;
    let mut output: Vec<Sub> = Vec::with_capacity(list.subs.len());
    for sub in std::mem::take(&mut list.subs) {
        if sub.sig != *b"LVLO" {
            output.push(sub);
            continue;
        }
        let Some(npc) = lvlo_reference(w, &sub.data) else {
            output.push(sub);
            continue;
        };
        let Some(&traits) = delegated_traits.get(&npc) else {
            output.push(sub);
            continue;
        };
        let is_role = npcs.get(&npc).is_some_and(|n| non_traits_templates(w, n).next().is_some());
        let delegate = lvlns.get(&traits);
        let replacements: Vec<Sub> = delegate.map(|d| entries(d).cloned().collect()).unwrap_or_default();
        if is_role || traits == list.form_id || replacements.is_empty() {
            output.push(sub);
            continue;
        }
        let parent_level = level(&sub.data).unwrap_or(1);
        let parent_count = count(&sub.data).unwrap_or(1).max(1);
        let remaining = MAX_LVLO_ENTRIES.saturating_sub(output.iter().filter(|s| s.sig == *b"LVLO").count());
        for mut entry in replacements.into_iter().take(remaining) {
            let level = parent_level.max(level(&entry.data).unwrap_or(1));
            let count = parent_count.saturating_mul(count(&entry.data).unwrap_or(1).max(1));
            if entry.data.len() >= LVLO_MIN_LEN {
                entry.data[0..2].copy_from_slice(&level.to_le_bytes());
                entry.data[LVLO_COUNT..LVLO_COUNT + 2].copy_from_slice(&count.to_le_bytes());
            }
            output.push(entry);
        }
        changed = true;
    }
    if changed {
        let n = output.iter().filter(|s| s.sig == *b"LVLO").count().min(MAX_LVLO_ENTRIES) as u8;
        if let Some(llct) = output.iter_mut().find(|s| s.sig == *b"LLCT") {
            llct.data = vec![n];
        }
    }
    list.subs = output;
    changed
}

fn level(data: &[u8]) -> Option<u16> {
    u16_at(data, 0)
}

fn count(data: &[u8]) -> Option<u16> {
    (data.len() >= LVLO_MIN_LEN).then(|| u16_at(data, LVLO_COUNT)).flatten()
}

#[cfg(test)]
mod tests {
    use super::*;
    use conv_core::plugin::Plugin;

    fn sub(sig: &[u8; 4], data: Vec<u8>) -> Sub {
        Sub { sig: *sig, data }
    }

    fn lvlo(level: u16, id: u32, count: u16) -> Sub {
        let mut d = level.to_le_bytes().to_vec();
        d.extend([0, 0]);
        d.extend(id.to_le_bytes());
        d.extend(count.to_le_bytes());
        d.extend([0, 0]);
        sub(b"LVLO", d)
    }

    fn tpta(slots: &[u32]) -> Sub {
        let mut d: Vec<u8> = slots.iter().flat_map(|s| s.to_le_bytes()).collect();
        d.resize(52, 0);
        sub(b"TPTA", d)
    }

    fn rec(sig: &[u8; 4], form_id: u32, subs: Vec<Sub>) -> Rec {
        Rec { sig: *sig, form_id, flags: 0, version_control: 0, form_version: 131, version2: 0, subs }
    }

    fn encode(rec: &Rec) -> Vec<u8> {
        let body: Vec<u8> = rec
            .subs
            .iter()
            .flat_map(|s| s.sig.iter().copied().chain((s.data.len() as u16).to_le_bytes()).chain(s.data.iter().copied()))
            .collect();
        let mut out = rec.sig.to_vec();
        out.extend((body.len() as u32).to_le_bytes());
        out.extend(rec.flags.to_le_bytes());
        out.extend(rec.form_id.to_le_bytes());
        out.extend([0u8; 8]);
        out.extend(body);
        out
    }

    fn world(records: &[Rec]) -> World<'static> {
        let mut groups = Vec::new();
        for sig in [LVLI, LVLN, NPC_] {
            let body: Vec<u8> = records.iter().filter(|r| r.sig == sig).flat_map(encode).collect();
            if body.is_empty() {
                continue;
            }
            groups.extend(b"GRUP");
            groups.extend(((body.len() + 24) as u32).to_le_bytes());
            groups.extend(sig);
            groups.extend([0u8; 12]);
            groups.extend(body);
        }
        let hedr = [1.7f32.to_le_bytes(), 0u32.to_le_bytes(), 0x900u32.to_le_bytes()].concat();
        let tes4 = rec(b"TES4", 0, vec![sub(b"HEDR", hedr)]);
        let mut bytes = encode(&tes4);
        bytes.extend(groups);
        World::new(Plugin::from_bytes("Test.esp", bytes).unwrap(), Vec::new(), None)
    }

    #[test]
    fn flattens_traits_delegate_and_bakes_reachable_name() {
        let face = rec(&NPC_, 0x810, vec![sub(b"FULL", b"Raider\0".to_vec()), sub(b"DATA", vec![])]);
        let faces = rec(&LVLN, 0x820, vec![sub(b"LLCT", vec![1]), lvlo(5, 0x810, 2)]);
        let role = rec(&NPC_, 0x830, vec![sub(b"TPLT", 0x820u32.to_le_bytes().to_vec()), tpta(&[0x820]), sub(b"DATA", vec![])]);
        let outer = rec(&LVLN, 0x840, vec![sub(b"LLCT", vec![1]), lvlo(10, 0x830, 3)]);
        let mut w = world(&[face, faces, role, outer]);
        let out = FlattenNestedTraits.run(&mut w);
        assert_eq!(out.report.total_changed(), 2);
        let outer = w.target_record(0x840).unwrap();
        assert_eq!(outer.subs[1], lvlo(10, 0x810, 6));
        let role = w.target_record(0x830).unwrap();
        assert_eq!(role.subs[2], sub(b"FULL", b"Raider\0".to_vec()));
    }

    #[test]
    fn keeps_role_entries_that_delegate_other_slots() {
        let faces = rec(&LVLN, 0x820, vec![lvlo(1, 0x810, 1)]);
        let face = rec(&NPC_, 0x810, vec![]);
        let role = rec(&NPC_, 0x830, vec![tpta(&[0x820, 0x850])]);
        let stats = rec(&LVLN, 0x850, vec![lvlo(1, 0x810, 1)]);
        let outer = rec(&LVLN, 0x840, vec![lvlo(1, 0x830, 1)]);
        let mut w = world(&[face, faces, role, stats, outer]);
        assert_eq!(FlattenNestedTraits.run(&mut w).report.total_changed(), 0);
    }

    #[test]
    fn unwraps_single_npc_lvli_entries() {
        let npc = rec(&NPC_, 0x810, vec![]);
        let wrapper = rec(&LVLI, 0x860, vec![lvlo(1, 0x810, 1)]);
        let list = rec(&LVLN, 0x840, vec![lvlo(4, 0x860, 1)]);
        let mut w = world(&[npc, wrapper, list]);
        FlattenNestedTraits.run(&mut w);
        assert_eq!(w.target_record(0x840).unwrap().subs[0], lvlo(4, 0x810, 1));
    }
}

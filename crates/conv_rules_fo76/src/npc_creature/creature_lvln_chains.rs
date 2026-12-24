//! Collapses FO76 `LVLN -> NPC_ -> TPLT/TPTA -> LVLN` creature chains, which break FO4 animation init. In a
//! creature LVLN, an entry naming a templated NPC (or a nested creature LVLN) is replaced by the delegated
//! lists' entries (level = max, count = product, deduplicated). When every entry expands, smaller groups
//! repeat so each original branch keeps its weight; when any entry carries a chance of nothing, an entry is
//! only repointed at its single delegated list. LVLO is capped at 255 and LLCT follows.

use conv_core::error::ConversionError;
use conv_core::plugin::{Rec, Sub};
use conv_core::world::{FormKey, World};
use rustc_hash::{FxHashMap, FxHashSet};

use super::creature::{ACTOR_TYPE_CREATURE, ACTOR_TYPE_NPC, has_keyword};
use super::creature_npcs::{has_chance_none, lvlo_has_chance_none, lvlo_reference};
use super::{LVLN, NPC_, u16_at, u32_at};
use super::{BuildCtx, Outcome, Rules};
use conv_core::engine::RuleFactory;
use super::support::MemberOrder;

pub const NORMALIZE_LVLN_CHAINS: RuleFactory = RuleFactory { name: "normalize_creature_lvln_template_chains", build: |c| super::rule_set(build(c)) };

const MAX_LVLO: usize = u8::MAX as usize;
const MAX_WAVES: usize = 64;
const TPTA_SLOTS: usize = 13;

struct Chains {
    order: MemberOrder,
}

fn build(ctx: &BuildCtx<'_>) -> Result<Option<Box<dyn Rules>>, ConversionError> {
    if ctx.target_game != "fo4" {
        return Ok(None);
    }
    Ok(Some(Box::new(Chains { order: MemberOrder::for_game(ctx.target_game)? })))
}

struct Graph<'a, 'h> {
    w: &'a World<'h>,
    lists: FxHashMap<FormKey, Rec>,
    npc_templates: FxHashMap<FormKey, Vec<FormKey>>,
    creature: FxHashSet<FormKey>,
}

impl Rules for Chains {
    fn run(&self, world: &mut World<'_>) -> Outcome {
        let mut out = Outcome::default();
        let mut lists = FxHashMap::default();
        for raw in world.target_form_ids(&LVLN) {
            if let Some(rec) = world.target_record(raw) {
                lists.insert(world.target_key(raw), rec);
            }
        }
        if lists.is_empty() {
            return out;
        }
        let mut creature_npcs = FxHashSet::default();
        let mut npc_templates = FxHashMap::default();
        for raw in world.target_form_ids(&NPC_) {
            let Some(npc) = world.target_record(raw) else { continue };
            let key = world.target_key(raw);
            if npc_is_direct_creature(world, &npc) {
                creature_npcs.insert(key);
            }
            let templates = template_lists(world, &npc, &lists);
            if !templates.is_empty() {
                npc_templates.insert(key, templates);
            }
        }
        let mut g = Graph { w: world, lists, npc_templates, creature: FxHashSet::default() };
        g.infer_creature_lists(creature_npcs);
        if g.creature.is_empty() {
            return out;
        }
        let dependents = g.reverse_dependencies();
        let mut pending: Vec<FormKey> = g.lists.keys().copied().filter(|k| g.creature.contains(k)).collect();
        let mut changed = FxHashSet::default();
        let mut changes = 0;
        let mut waves = 0;
        while !pending.is_empty() {
            let wave: Vec<(FormKey, Rec)> =
                pending.iter().filter_map(|k| Some((*k, self.normalize(&g, *k, g.lists.get(k)?)?))).collect();
            if wave.is_empty() {
                break;
            }
            let mut next = FxHashSet::default();
            for (key, rec) in wave {
                next.extend(dependents.get(&key).into_iter().flatten().copied());
                changed.insert(key);
                changes += 1;
                g.lists.insert(key, rec);
            }
            waves += 1;
            if waves > MAX_WAVES {
                break;
            }
            pending = next.into_iter().collect();
        }
        out.report.changed(NORMALIZE_LVLN_CHAINS.name, changes);
        let edits: Vec<Rec> = changed.iter().map(|k| g.lists[k].clone()).collect();
        world.commit(edits);
        out
    }
}

impl Chains {
    fn normalize(&self, g: &Graph<'_, '_>, key: FormKey, rec: &Rec) -> Option<Rec> {
        let w = g.w;
        let lvlos: Vec<&[u8]> = rec.subs.iter().filter(|s| s.sig == *b"LVLO").map(|s| s.data.as_slice()).collect();
        let preserve_chances = lvlos.iter().any(|d| {
            lvlo_has_chance_none(d)
                || lvlo_reference(w, d).is_some_and(|r| match g.lists.get(&r) {
                    Some(list) => has_chance_none(list),
                    None => g
                        .npc_templates
                        .get(&r)
                        .is_some_and(|ls| ls.iter().any(|l| g.lists.get(l).is_some_and(has_chance_none))),
                })
        });
        let mut groups: Vec<Option<Vec<Vec<u8>>>> = Vec::with_capacity(lvlos.len());
        for data in &lvlos {
            groups.push(self.expand(g, key, data, preserve_chances));
        }
        if groups.iter().all(Option::is_none) {
            return None;
        }
        let balanced = balanced_group_len(&groups);
        let mut out = rec.clone();
        let mut groups = groups.into_iter();
        out.subs = Vec::with_capacity(rec.subs.len());
        for sub in &rec.subs {
            if sub.sig != *b"LVLO" {
                out.subs.push(sub.clone());
                continue;
            }
            match groups.next().flatten() {
                None => out.subs.push(sub.clone()),
                Some(entries) => {
                    let repeat = balanced.map_or(1, |len| len / entries.len());
                    for _ in 0..repeat {
                        out.subs.extend(entries.iter().map(|data| Sub { sig: *b"LVLO", data: data.clone() }));
                    }
                }
            }
        }
        let mut seen = 0;
        out.subs.retain(|s| {
            seen += usize::from(s.sig == *b"LVLO");
            s.sig != *b"LVLO" || seen <= MAX_LVLO
        });
        let count = vec![seen.min(MAX_LVLO) as u8];
        match out.subs.iter_mut().find(|s| s.sig == *b"LLCT") {
            Some(llct) => llct.data = count,
            None => self.order.insert(&mut out, Sub { sig: *b"LLCT", data: count }),
        }
        Some(out)
    }

    fn expand(&self, g: &Graph<'_, '_>, key: FormKey, data: &[u8], preserve_chances: bool) -> Option<Vec<Vec<u8>>> {
        let reference = lvlo_reference(g.w, data)?;
        let replacements: Vec<FormKey> = if g.creature.contains(&reference) {
            vec![reference]
        } else {
            g.npc_templates.get(&reference)?.iter().copied().filter(|l| g.creature.contains(l)).collect()
        };
        if replacements.is_empty() {
            return None;
        }
        // Flattening a conditional roll into its leaves loses the chance of nothing and changes species
        // weights when their level ranges differ.
        if preserve_chances {
            let [only] = replacements[..] else { return None };
            if only == reference || only == key || data.len() < 12 {
                return None;
            }
            let mut rewritten = data.to_vec();
            rewritten[4..8].copy_from_slice(&g.w.target_raw(only)?.to_le_bytes());
            return Some(vec![rewritten]);
        }
        let parent_level = u16_at(data, 0).unwrap_or(1);
        let parent_count = lvlo_count(data).unwrap_or(1);
        let mut seen = FxHashSet::default();
        let mut entries = Vec::new();
        for list in replacements.into_iter().filter(|l| *l != key).filter_map(|l| g.lists.get(&l)) {
            for lvlo in list.subs.iter().filter(|s| s.sig == *b"LVLO") {
                let Some(reference) = lvlo_reference(g.w, &lvlo.data) else { continue };
                let level = parent_level.max(u16_at(&lvlo.data, 0).unwrap_or(1));
                let count = parent_count.saturating_mul(lvlo_count(&lvlo.data).unwrap_or(1)).max(1);
                if !seen.insert((level, reference, count)) {
                    continue;
                }
                let mut cloned = lvlo.data.clone();
                if cloned.len() >= 12 {
                    cloned[0..2].copy_from_slice(&level.to_le_bytes());
                    cloned[8..10].copy_from_slice(&count.to_le_bytes());
                }
                entries.push(cloned);
            }
        }
        (!entries.is_empty()).then_some(entries)
    }
}

impl Graph<'_, '_> {
    fn entries(&self, list: &Rec) -> Vec<FormKey> {
        list.subs.iter().filter(|s| s.sig == *b"LVLO").filter_map(|s| lvlo_reference(self.w, &s.data)).collect()
    }

    fn infer_creature_lists(&mut self, mut npcs: FxHashSet<FormKey>) {
        loop {
            let mut changed = false;
            for (npc, refs) in &self.npc_templates {
                if !npcs.contains(npc) && refs.iter().any(|l| self.creature.contains(l)) {
                    changed |= npcs.insert(*npc);
                }
            }
            let found: Vec<FormKey> = self
                .lists
                .iter()
                .filter(|(k, list)| {
                    !self.creature.contains(k)
                        && self.entries(list).iter().any(|e| npcs.contains(e) || self.creature.contains(e))
                })
                .map(|(k, _)| *k)
                .collect();
            changed |= !found.is_empty();
            self.creature.extend(found);
            if !changed {
                break;
            }
        }
    }

    fn reverse_dependencies(&self) -> FxHashMap<FormKey, FxHashSet<FormKey>> {
        let mut deps: FxHashMap<FormKey, FxHashSet<FormKey>> = FxHashMap::default();
        for (dependent, list) in self.lists.iter().filter(|(k, _)| self.creature.contains(k)) {
            for reference in self.entries(list) {
                if self.creature.contains(&reference) {
                    deps.entry(reference).or_default().insert(*dependent);
                    continue;
                }
                for template in self.npc_templates.get(&reference).into_iter().flatten() {
                    if self.creature.contains(template) {
                        deps.entry(*template).or_default().insert(*dependent);
                    }
                }
            }
        }
        deps
    }
}

fn lvlo_count(data: &[u8]) -> Option<u16> {
    (data.len() >= 12).then(|| u16_at(data, 8)).flatten()
}

fn npc_is_direct_creature(w: &World, npc: &Rec) -> bool {
    if has_keyword(npc, ACTOR_TYPE_CREATURE) {
        return true;
    }
    if has_keyword(npc, ACTOR_TYPE_NPC) {
        return false;
    }
    let race = npc.first(b"RNAM").and_then(|d| u32_at(d, 0)).filter(|raw| *raw != 0);
    race.and_then(|raw| w.target_raw(w.target_key(raw))).and_then(|raw| w.target_record(raw)).is_some_and(|r| has_keyword(&r, ACTOR_TYPE_CREATURE))
}

fn template_lists(w: &World, npc: &Rec, lists: &FxHashMap<FormKey, Rec>) -> Vec<FormKey> {
    let mut refs = Vec::new();
    let mut push = |raw: u32| {
        let key = w.target_key(raw);
        if raw != 0 && lists.contains_key(&key) && !refs.contains(&key) {
            refs.push(key);
        }
    };
    for sub in &npc.subs {
        match &sub.sig {
            b"TPLT" => push(u32_at(&sub.data, 0).unwrap_or(0)),
            b"TPTA" => sub.data.chunks_exact(4).take(TPTA_SLOTS).for_each(|c| push(u32_at(c, 0).unwrap())),
            _ => {}
        }
    }
    refs
}

fn balanced_group_len(groups: &[Option<Vec<Vec<u8>>>]) -> Option<usize> {
    if groups.len() < 2 || groups.iter().any(|g| g.as_ref().is_none_or(Vec::is_empty)) {
        return None;
    }
    let max = MAX_LVLO / groups.len();
    let mut common = 1usize;
    for group in groups.iter().flatten() {
        common = common / gcd(common, group.len()) * group.len();
        if common > max {
            return None;
        }
    }
    Some(common)
}

fn gcd(mut a: usize, mut b: usize) -> usize {
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn balanced_groups_repeat_to_their_lcm() {
        let group = |n: usize| Some(vec![vec![0u8; 12]; n]);
        assert_eq!(balanced_group_len(&[group(2), group(3)]), Some(6));
        assert_eq!(balanced_group_len(&[group(2), None]), None);
        assert_eq!(balanced_group_len(&[group(200), group(3)]), None);
    }
}

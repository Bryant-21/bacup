//! "Repair Placed-Child Refs" sub-pass `gate_runtime_controlled_placed_refs` (FO76 → FO4): FO76 event
//! visuals a quest or location script enables at runtime stay in the plugin; FO4 has no such controller
//! yet, so their copied refs start disabled (record flag 0x800). Evidence, read from the FO76 source:
//!
//! - `LCTN` `ACID`/`LCID` refs (explicitly initially disabled);
//! - refs on a runtime layer (`XLYR` naming a `LAYR` with a runtime token) or of an editor-only /
//!   always-gated base, and `ChalkLetter_*` refs in cell (-26, 22);
//! - refs a scripted quest's runtime alias names through its location's `ACSR`/`LCSR` special refs
//!   (runtime token in the quest or alias name);
//! - a manual list; one manual ref is forced enabled.
//!
//! Each source ref resolves through the mapper (it must land in the output) or by its preserved object
//! id. Raw header flags only.

use conv_core::error::ConversionError;
use conv_core::engine::{Report, RuleFactory, RuleSet, RunContext};
use conv_core::plugin::{Plugin, Rec, Sig};
use conv_core::world::World;
use rayon::prelude::*;
use rustc_hash::{FxHashMap, FxHashSet};

pub const FACTORY: RuleFactory = RuleFactory { name: "gate_runtime_controlled_placed_refs", build };

const INITIALLY_DISABLED: u32 = 0x800;
const OBJECT_ID: u32 = 0x00FF_FFFF;
const PLACED: [Sig; 5] = [*b"REFR", *b"ACHR", *b"PGRE", *b"PHZD", *b"PGRD"];
// No "storm": FO76 prefixes all Skyline Valley content `Storm_`, so that token disabled every alias-filled
// ref of ~50 live quests while matching no runtime-enabled weather visual. No "nuke" or "blast" either:
// they disabled the silo scanners, keypads and targeting computers, and Pitt enemies at the blast furnace.
const QUEST_RUNTIME_TOKENS: &[&str] = &["distantcloud", "weathercloud", "76trailer", "chargentrailer", "mpscripttest", "testserver"];
const RUNTIME_LAYER_TOKENS: &[&str] = &["76trailer", "babylon", "chargentrailer", "mpscripttest", "testserver", "donotuse"];
const EDITOR_ONLY_BASE_TOKENS: &[&str] = &["mpscripttest", "testserver", "donotuse"];
// 59270A: a sawhorse under the stairs of The Wayward. FO4 cuts the path of everybody on the steps above it, so nobody gets upstairs.
const MANUAL_DISABLED: &[u32] = &[0x0779_B387, 0x0779_B388, 0x0743_CF1C, 0x073C_006D, 0x0752_04E4, 0x0059_270A];
const MANUAL_ENABLED: &[u32] = &[0x0785_AD03];
const ALWAYS_GATED_BASES: &[&str] =
    &["WorkshopCapturePointBorderCylinderHalf512", "WorkshopCapturePointBorderCylinderHalf512Trigger", "WorkshopCapturePointBorderCylinder512Trigger"];
const CHALKLETTER_PREFIX: &str = "ChalkLetter_";
const CHALKLETTER_CELL: (i32, i32) = (-26, 22);
const EXTERIOR_CELL_SIZE: f32 = 4096.0;

fn build(run: &RunContext<'_>) -> Result<Option<Box<dyn RuleSet>>, ConversionError> {
    Ok(crate::fo76_to_fo4(run).then(|| Box::new(Rules) as Box<dyn RuleSet>))
}

struct Rules;

/// Why a ref is gated; counted once per ref, by its first evidence.
#[derive(Clone, Copy)]
enum Evidence {
    Explicit,
    QuestAlias,
    RuntimeLayer,
    EditorOnlyBase,
    AlwaysGatedBase,
    ChalkLetterCell,
    Manual,
}

fn u32_at(data: &[u8], at: usize) -> u32 {
    data.get(at..at + 4).map_or(0, |b| u32::from_le_bytes(b.try_into().unwrap()))
}

/// The object id of a source-own (FO76 has no masters) non-null FormID.
fn own_local(raw: u32) -> Option<u32> {
    (raw != 0 && raw >> 24 == 0).then_some(raw & OBJECT_ID)
}

fn zstring(data: &[u8]) -> Option<String> {
    let end = data.iter().position(|b| *b == 0).unwrap_or(data.len());
    (end > 0).then(|| String::from_utf8_lossy(&data[..end]).into_owned())
}

fn has_token(text: &str, tokens: &[&str]) -> bool {
    let lower = text.to_ascii_lowercase();
    tokens.iter().any(|t| lower.contains(t))
}

#[derive(Default)]
pub struct Gates {
    /// Source object id → first evidence, in discovery order.
    gated: FxHashMap<u32, Evidence>,
    order: Vec<u32>,
    enabled: Vec<u32>,
    /// Location object id → its `(loc ref type, placed ref)` special refs.
    special_refs: FxHashMap<u32, Vec<(u32, u32)>>,
    counts: [u32; 4],
}

impl Gates {
    fn contains(&self, local: u32) -> bool {
        self.gated.contains_key(&local) || self.enabled.contains(&local)
    }

    fn insert(&mut self, raw: u32, evidence: Evidence) {
        if let Some(local) = own_local(raw)
            && !self.gated.contains_key(&local)
        {
            self.gated.insert(local, evidence);
            self.order.push(local);
        }
    }

    pub fn target_locals(&self, mappings: impl Iterator<Item = (u32, u32)>) -> FxHashSet<u32> {
        let mut targets: FxHashSet<u32> = self.order.iter().chain(&self.enabled).copied().collect();
        targets.extend(mappings.filter(|(from, _)| self.contains(from & OBJECT_ID)).map(|(_, to)| to & OBJECT_ID));
        targets
    }

    pub fn read(source: &Plugin) -> Self {
        let mut gates = Gates::default();
        for rec in source.form_ids(b"LCTN").iter().filter_map(|raw| source.read(*raw)) {
            gates.counts[0] += 1;
            let Some(location) = own_local(rec.form_id) else { continue };
            for sub in &rec.subs {
                match &sub.sig {
                    b"ACID" | b"LCID" => sub.data.chunks_exact(4).for_each(|c| gates.insert(u32_at(c, 0), Evidence::Explicit)),
                    b"ACSR" | b"LCSR" => {
                        for row in sub.data.chunks_exact(16) {
                            if let (Some(ref_type), Some(placed)) = (own_local(u32_at(row, 0)), own_local(u32_at(row, 4))) {
                                gates.special_refs.entry(location).or_default().push((ref_type, placed));
                            }
                        }
                    }
                    _ => {}
                }
            }
        }

        let own = source.own_index();
        let editor_gates: FxHashMap<u32, (bool, Option<Evidence>)> = source
            .all_form_ids()
            .filter(|raw| raw >> 24 == own)
            .collect::<Vec<_>>()
            .into_par_iter()
            .filter_map(|raw| {
                let edid = zstring(source.read(raw)?.first(b"EDID")?)?;
                let runtime_layer = has_token(&edid, RUNTIME_LAYER_TOKENS);
                let base = if has_token(&edid, EDITOR_ONLY_BASE_TOKENS) {
                    Some(Evidence::EditorOnlyBase)
                } else if ALWAYS_GATED_BASES.iter().any(|b| edid.eq_ignore_ascii_case(b)) {
                    Some(Evidence::AlwaysGatedBase)
                } else if edid.starts_with(CHALKLETTER_PREFIX) {
                    Some(Evidence::ChalkLetterCell)
                } else {
                    None
                };
                (runtime_layer || base.is_some()).then_some((raw & OBJECT_ID, (runtime_layer, base)))
            })
            .collect();
        let layers: Vec<u32> = source.form_ids(b"LAYR").iter().filter_map(|raw| own_local(*raw)).collect();
        gates.counts[1] = layers.len() as u32;
        let runtime_layers: FxHashSet<u32> = layers.into_iter().filter(|l| editor_gates.get(l).is_some_and(|(runtime, _)| *runtime)).collect();
        gates.counts[2] = runtime_layers.len() as u32;
        for sig in &PLACED {
            let placed = source.form_ids(sig);
            gates.counts[3] += placed.len() as u32;
            let matches: Vec<_> = placed.par_iter().filter_map(|raw| {
                let rec = source.read(*raw)?;
                let evidence = rec.subs.iter().find_map(|sub| {
                    let local = || own_local(u32_at(&sub.data, 0));
                    match &sub.sig {
                        b"XLYR" if runtime_layers.contains(&local()?) => Some(Evidence::RuntimeLayer),
                        b"NAME" => match editor_gates.get(&local()?)?.1? {
                            Evidence::ChalkLetterCell if grid(&rec) != Some(CHALKLETTER_CELL) => None,
                            evidence => Some(evidence),
                        },
                        _ => None,
                    }
                })?;
                Some((rec.form_id, evidence))
            }).collect();
            for (raw, evidence) in matches {
                gates.insert(raw, evidence);
            }
        }

        for rec in source.form_ids(b"QUST").iter().filter_map(|raw| source.read(*raw)) {
            gates.quest(&rec);
        }
        gates.special_refs = FxHashMap::default();
        for raw in MANUAL_DISABLED {
            gates.insert(raw & OBJECT_ID, Evidence::Manual);
        }
        for raw in MANUAL_ENABLED {
            let local = raw & OBJECT_ID;
            if !gates.enabled.contains(&local) {
                gates.enabled.push(local);
            }
            if gates.gated.remove(&local).is_some() {
                gates.order.retain(|l| *l != local);
            }
        }
        gates
    }

    /// A scripted quest's runtime reference aliases gate the special refs their location carries.
    fn quest(&mut self, rec: &Rec) {
        // (kind, id, name, location alias, specific location, ref type) per alias.
        type Alias = (Sig, u32, Option<String>, Option<u32>, Option<u32>, Option<u32>);
        let (mut edid, mut has_vmad, mut aliases): (Option<String>, bool, Vec<Alias>) = (None, false, Vec::new());
        for sub in &rec.subs {
            let last = aliases.last_mut();
            match (&sub.sig, last) {
                (b"EDID", _) => edid = zstring(&sub.data),
                (b"VMAD", _) => has_vmad = true,
                (b"ALST" | b"ALLS" | b"ALCS", _) => aliases.push((sub.sig, u32_at(&sub.data, 0), None, None, None, None)),
                (b"ALID", Some(a)) => a.2 = zstring(&sub.data),
                (b"ALFA", Some(a)) => a.3 = Some(u32_at(&sub.data, 0)),
                (b"ALFL", Some(a)) => a.4 = Some(u32_at(&sub.data, 0)),
                (b"ALRT", Some(a)) => a.5 = Some(u32_at(&sub.data, 0)),
                _ => {}
            }
        }
        if !has_vmad {
            return;
        }
        let quest_runtime = edid.as_deref().is_some_and(|e| has_token(e, QUEST_RUNTIME_TOKENS));
        let locations: FxHashMap<u32, u32> =
            aliases.iter().filter(|a| a.0 == *b"ALLS").filter_map(|a| Some((a.1, own_local(a.4?)?))).collect();
        for alias in aliases.iter().filter(|a| a.0 == *b"ALST") {
            if !quest_runtime && !alias.2.as_deref().is_some_and(|n| has_token(n, QUEST_RUNTIME_TOKENS)) {
                continue;
            }
            let Some(location) = alias.3.and_then(|a| locations.get(&a)) else { continue };
            let Some(ref_type) = alias.5.and_then(own_local) else { continue };
            let matched: Vec<u32> =
                self.special_refs.get(location).into_iter().flatten().filter(|(t, _)| *t == ref_type).map(|(_, r)| *r).collect();
            for placed in matched {
                self.insert(placed, Evidence::QuestAlias);
            }
        }
    }
}

fn grid(rec: &Rec) -> Option<(i32, i32)> {
    let data = rec.first(b"DATA").filter(|d| d.len() >= 8)?;
    let (x, y) = (f32::from_bits(u32_at(data, 0)), f32::from_bits(u32_at(data, 4)));
    Some(((x / EXTERIOR_CELL_SIZE).floor() as i32, (y / EXTERIOR_CELL_SIZE).floor() as i32))
}

impl RuleSet for Rules {
    fn run(&self, world: &mut World<'_>) -> Report {
        let Some(source) = world.source.as_ref() else { return Report::default() };
        Gates::read(source).run(world)
    }
}

impl RuleSet for Gates {
    fn run(&self, world: &mut World<'_>) -> Report {
        let name = FACTORY.name;
        let mut report = Report::default();
        let Some(source) = world.source.as_ref() else { return report };
        let gates = self;
        if gates.gated.is_empty() && gates.enabled.is_empty() {
            return report;
        }
        let own_index = world.target.own_index();
        if own_index > u32::from(u8::MAX) {
            return report;
        }
        let mapped: FxHashMap<u32, u32> = world
            .mappings()
            .filter(|(s, _)| gates.contains(s.local & OBJECT_ID) && world.name(*s).eq_ignore_ascii_case(&source.name))
            .filter_map(|(s, t)| Some((s.local & OBJECT_ID, world.target_raw(t)?)))
            .collect();
        let own_placed: FxHashSet<u32> =
            PLACED.iter().flat_map(|sig| world.target_form_ids(sig)).filter(|raw| raw >> 24 == own_index).map(|raw| raw & OBJECT_ID).collect();
        let resolve = |local: u32| match mapped.get(&local) {
            Some(raw) => Some(*raw).filter(|raw| raw >> 24 == own_index),
            None => own_placed.contains(&local).then_some((own_index << 24) | local),
        };
        // [changed, already disabled, enabled, already enabled, missing, not placed]
        let mut stats = [0u32; 6];
        let mut changed = Vec::new();
        for (locals, disable) in [(&gates.order, true), (&gates.enabled, false)] {
            for local in locals {
                let Some(mut rec) = resolve(*local).and_then(|raw| world.target_record(raw)) else {
                    stats[4] += 1;
                    continue;
                };
                if !PLACED.contains(&rec.sig) {
                    stats[5] += 1;
                    continue;
                }
                let flags = if disable { rec.flags | INITIALLY_DISABLED } else { rec.flags & !INITIALLY_DISABLED };
                let slot = if disable { 0 } else { 2 };
                // An enable parent would switch the ref on again.
                let parented = disable && matches!(gates.gated.get(local), Some(Evidence::Manual)) && rec.subs.iter().any(|sub| &sub.sig == b"XESP");
                if parented {
                    rec.subs.retain(|sub| &sub.sig != b"XESP");
                }
                if flags == rec.flags && !parented {
                    stats[slot + 1] += 1;
                    continue;
                }
                rec.flags = flags;
                stats[slot] += 1;
                changed.push(rec);
            }
        }
        let mut by = [0u32; 7];
        for e in gates.gated.values() {
            by[*e as usize] += 1;
        }
        report.warn(
            name,
            format!(
                "{name}:lctns={} layers={} runtime_layers={} placed_refs={} candidates={} explicit={} quest_gated={} layer_gated={} editor_only_base_gated={} always_gated_base={} chalkletter_cell_gated={} manual_disabled={} manual_enabled={} changed={} already_disabled={} enabled_changed={} already_enabled={} skipped_missing={} skipped_nonplaced={}",
                gates.counts[0], gates.counts[1], gates.counts[2], gates.counts[3], gates.gated.len(), by[0], by[1], by[2], by[3], by[4], by[5], by[6],
                gates.enabled.len(), stats[0], stats[1], stats[2], stats[3], stats[4], stats[5]
            ),
        );
        report.changed(name, changed.len());
        world.commit(changed);
        report
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use conv_core::plugin::Sub;

    #[test]
    fn runtime_quest_aliases_gate_their_locations_special_refs() {
        let sub = |sig: &[u8; 4], data: Vec<u8>| Sub { sig: *sig, data };
        let u = |v: u32| v.to_le_bytes().to_vec();
        let mut gates = Gates::default();
        gates.special_refs.insert(0x50, vec![(0x60, 0x70), (0x61, 0x71), (0x62, 0x72)]);
        let quest = Rec {
            sig: *b"QUST",
            form_id: 1,
            flags: 0,
            version_control: 0,
            form_version: 131,
            version2: 0,
            subs: vec![
                sub(b"EDID", b"NukeEvent\0".to_vec()),
                sub(b"VMAD", vec![]),
                sub(b"ALLS", u(1)),
                sub(b"ALFL", u(0x50)),
                sub(b"ALST", u(2)),
                sub(b"ALID", b"DistantCloud\0".to_vec()),
                sub(b"ALFA", u(1)),
                sub(b"ALRT", u(0x60)),
                sub(b"ALST", u(3)),
                sub(b"ALID", b"LaunchAKeypad\0".to_vec()),
                sub(b"ALFA", u(1)),
                sub(b"ALRT", u(0x62)),
            ],
        };
        gates.quest(&quest);
        assert_eq!(gates.order, [0x70]);
    }
}

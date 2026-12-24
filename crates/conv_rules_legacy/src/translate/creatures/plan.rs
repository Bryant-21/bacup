//! The run's creature plan: the source records the planner reads, the dependency registry, and from it lane C's
//! [`Admission`]s and the `NPC_` reservation lists [`crate::translate::seed::reserve_creature_npcs`] takes.

use conv_core::error::ConversionError;
use std::collections::{BTreeMap, BTreeSet, HashSet};

use conv_translate::default::{relayout, Decoder, Kind};
use conv_translate::driver::Cand;
use conv_translate::rec::TRec;
use conv_translate::site::{FormKey, SiteKind};
use conv_translate::slots::{Hand, SchemaFlags};
use conv_translate::world::World;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use super::build::{build_creature_dependency_registry, REQUIRED_RUNTIME_DEPENDENCY_SIGNATURES, SOURCE_RECORD_RESOLUTION_SIGNATURES};
use super::catalog::{CreatureProvenance, LegacyCreatureGame, LegacyRecordSource, RigFamilyKey, StableFormKey};
use super::dependencies::*;
use crate::translate::fields::{edit, view};
use crate::translate::idles::{self, IdleBinding};
use crate::translate::lane_a::raw_key;
use crate::translate::lane_c::Admission;
use crate::translate::Family;

fn sig4(s: &str) -> [u8; 4] {
    s.as_bytes().try_into().expect("four-character signature")
}

/// The planner's view of the source plugin: every runtime-dependency record decoded without a struct relayout, every other
/// resolution signature as an empty record (signature and key only), sorted by (plugin, id, signature). `LVLC.LVLO` rows
/// the decoder left raw are decoded to their struct; a row that does not decode fails the plan.
pub fn source_records(world: &World) -> Result<Vec<Cand>, ConversionError> {
    let decoder = Decoder { flags: SchemaFlags::of(&world.source_defs), relayout: None::<relayout::Relayout> };
    let runtime: Vec<(u32, [u8; 4])> = REQUIRED_RUNTIME_DEPENDENCY_SIGNATURES.iter().flat_map(|s| world.source.form_ids(&sig4(s)).iter().map(move |&id| (id, sig4(s)))).collect();
    let mut signatures = std::collections::HashMap::<u32, [u8; 4]>::with_capacity(runtime.len());
    for &(id, sig) in &runtime {
        signatures.insert(id, sig);
    }
    let mut records = runtime
        .par_iter()
        .map(|&(id, _)| {
            let rec = world.source.read(id).ok_or_else(|| ConversionError::InvalidData(format!("source record {id:08X} is unreadable")))?;
            let d = decoder.decode(world, &rec);
            let mut c = Cand::new(d.trec.key, d.trec, d.kinds);
            if world.config.source_game == "oblivion" && c.source_sig == *b"CREA" {
                edit(&mut c, |entries| -> Result<(), ConversionError> {
                    for entry in entries.iter_mut().filter(|entry| entry.is(b"SPLO")) {
                        let raw = u32::from_le_bytes(entry.data.as_slice().try_into().map_err(|_| ConversionError::InvalidData("Oblivion CREA.SPLO must contain one FormID".into()))?);
                        entry.kind = Kind::FormId;
                        entry.sites = world.source_key(raw).map(|key| vec![(0, SiteKind::FormRef(key))]).unwrap_or_default();
                    }
                    Ok(())
                })?;
            }
            decode_lvlc_entries(world, &mut c)?;
            Ok(c)
        })
        .collect::<Result<Vec<_>, ConversionError>>()?;
    let runtime_sigs: HashSet<&str> = REQUIRED_RUNTIME_DEPENDENCY_SIGNATURES.iter().copied().collect();
    for s in SOURCE_RECORD_RESOLUTION_SIGNATURES.iter().filter(|s| !runtime_sigs.contains(*s)) {
        let sig = sig4(s);
        for &id in world.source.form_ids(&sig) {
            match signatures.insert(id, sig) {
                Some(existing) if existing != sig => {
                    let key = world.source_key(id).map(|k| StableFormKey::of(world, k).to_string()).unwrap_or_default();
                    return Err(ConversionError::InvalidData(format!("source FormKey {key} is indexed as both {} and {s}", String::from_utf8_lossy(&existing))));
                }
                Some(_) => {}
                None => {
                    let key = world.source_key(id).ok_or(ConversionError::InvalidData("source record has FormID 0".into()))?;
                    let trec = TRec { sig, key, flags: 0, version_control: 0, form_version: 0, version2: 0, subs: Vec::new(), sites: Vec::new(), warnings: Vec::new() };
                    records.push(Cand::new(key, trec, Vec::new()));
                }
            }
        }
    }
    records.sort_by_cached_key(|c| (world.names.name(c.source.plugin).to_ascii_lowercase(), c.source.local, c.source_sig));
    Ok(records)
}

fn decode_lvlc_entries(world: &World, c: &mut Cand) -> Result<(), ConversionError> {
    if c.source_sig != *b"LVLC" || !view(c).iter().any(|e| e.is(b"LVLO") && e.raw().is_some()) {
        return Ok(());
    }
    let label = StableFormKey::of(world, c.source).to_string();
    edit(c, |entries| {
        for e in entries.iter_mut().filter(|e| e.is(b"LVLO")) {
            if world.config.source_game == "oblivion" && e.data.len() == 8 {
                e.data.extend_from_slice(&[1, 0, 0, 0]);
            }
            let Some(b) = e.raw() else { continue };
            if b.len() != 12 {
                return Err(ConversionError::InvalidData(format!("decode live LVLC {label}: legacy_lvlc_invalid_lvlo")));
            }
            let raw = u32::from_le_bytes(b[4..8].try_into().unwrap());
            let key = raw_key(world, raw).ok_or_else(|| ConversionError::InvalidData(format!("decode live LVLC {label}: legacy_lvlc_unresolved_entry_formid_{raw:08x}")))?;
            e.kind = Kind::Hand(Hand::LvlcLvlo);
            e.data[4..8].copy_from_slice(&(key.local & 0x00FF_FFFF).to_le_bytes());
            e.sites = vec![(4, SiteKind::FormRef(key))];
        }
        Ok(())
    })
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdmissionRegistryEntry {
    pub source_key: String,
    pub signature: String,
    pub mechanism: String,
    pub owner_family_ids: Vec<String>,
}

#[derive(Clone)]
pub struct CreaturePlan {
    pub registry: FnvFo3CreatureDependencyRegistry,
    pub admissions: Vec<Admission>,
    pub registry_admissions: Vec<AdmissionRegistryEntry>,
    /// Every candidate `CREA` (`reserve_creature_npcs`' `primary`; `expected` is their count).
    pub primary: Vec<FormKey>,
    pub ancillary: Vec<FormKey>,
    pub blocker_counts: BTreeMap<String, usize>,
}

pub type IdleRoute = (RigFamilyKey, StableFormKey, String);

/// `excluded` are the run's `--exclude-record` signatures. `idle_routes` are the live builder's selected source-IDLE
/// routes; IDLE admissions are built from them unless `IDLE` is excluded.
pub fn plan(world: &World, records: &[Cand], excluded: &BTreeSet<String>, idle_routes: Option<&[IdleRoute]>) -> Result<CreaturePlan, ConversionError> {
    let registry = dependency_registry(world, records, excluded)?;
    plan_with_registry(world, records, excluded, idle_routes, registry)
}

/// The dependency registry [`plan`] builds; it does not depend on the IDLE routes, so a second plan reuses it.
pub fn dependency_registry(world: &World, records: &[Cand], excluded: &BTreeSet<String>) -> Result<FnvFo3CreatureDependencyRegistry, ConversionError> {
    let (_, game) = plan_game(world)?;
    let provenance = CreatureProvenance { game, source_plugin: world.source.name.clone(), precedence: 0 };
    let sources: Vec<LegacyRecordSource<'_>> = records.iter().map(|record| LegacyRecordSource { record, provenance: provenance.clone() }).collect();
    let load_orders = [LegacyPluginLoadOrder { game, source_plugin: world.source.name.clone(), source_master_names: world.source.masters.clone() }];
    let excluded = excluded.iter().map(|s| s.trim().to_ascii_uppercase()).collect::<BTreeSet<_>>();
    build_creature_dependency_registry(world, &sources, &load_orders, &excluded).map_err(ConversionError::external)
}

fn plan_game(world: &World) -> Result<(Family, LegacyCreatureGame), ConversionError> {
    let family = Family::of(world).ok_or(ConversionError::InvalidData("creature planning needs an fnv or fo3 source".into()))?;
    let game = match family {
        Family::Fnv => LegacyCreatureGame::Fnv,
        Family::Fo3 => LegacyCreatureGame::Fo3,
        Family::Oblivion => LegacyCreatureGame::Oblivion,
    };
    Ok((family, game))
}

pub fn plan_with_registry(world: &World, records: &[Cand], excluded: &BTreeSet<String>, idle_routes: Option<&[IdleRoute]>, registry: FnvFo3CreatureDependencyRegistry) -> Result<CreaturePlan, ConversionError> {
    let (family, game) = plan_game(world)?;
    let excluded = excluded.iter().map(|s| s.trim().to_ascii_uppercase()).collect::<BTreeSet<_>>();
    let key = |s: &StableFormKey| s.key(world).ok_or_else(|| ConversionError::InvalidData(format!("{s} names a plugin the world does not know")));

    let mut owners_by_record = BTreeMap::<&StableFormKey, BTreeSet<String>>::new();
    let mut blocker_counts = BTreeMap::new();
    for c in &registry.candidates {
        if c.blockers.is_empty() {
            for k in &c.closure_form_keys {
                owners_by_record.entry(k).or_default().insert(format!("candidate:{}", c.source));
            }
        } else {
            for b in &c.blockers {
                let code = match b {
                    CreatureDependencyBlocker::MissingSourceRecord { .. } => "missing_source_record".to_string(),
                    CreatureDependencyBlocker::LoweringUnavailable { signature, reason_code, .. } => format!("lowering_unavailable:{signature}:{reason_code}"),
                };
                *blocker_counts.entry(code).or_insert(0) += 1;
            }
        }
    }
    let mut admissions = Vec::new();
    let mut registry_admissions = Vec::new();
    for r in &registry.records {
        let mechanism = match &r.lowering {
            PairRecordLoweringDisposition::Ready { mechanism } => mechanism,
            PairRecordLoweringDisposition::Consumed { mechanism } if r.signature == "SCPT" && mechanism == "fnv_legacy_scripting_bridge" => mechanism,
            _ => continue,
        };
        if mechanism == "source_rig_creature_projection" {
            continue;
        }
        let Some(owners) = owners_by_record.get(&r.source) else { continue };
        let owners: Vec<String> = owners.iter().cloned().collect();
        admissions.push(Admission { key: key(&r.source)?, sig: sig4(&r.signature), owner_family_ids: owners.clone(), legacy_idle: None });
        registry_admissions.push(AdmissionRegistryEntry { source_key: r.source.to_string(), signature: r.signature.clone(), mechanism: mechanism.clone(), owner_family_ids: owners });
    }
    if !excluded.contains("IDLE")
        && let Some(routes) = idle_routes
    {
        let mut bound = source_idle_bindings(world, records, routes, game)?;
        for (code, count) in prune_unlowerable_idles(world, records, &mut bound, family)? {
            *blocker_counts.entry(code).or_insert(0) += count;
        }
        let mut bindings: Vec<(FormKey, LegacyCreatureIdleBinding)> = bound.into_iter().collect();
        bindings.sort_by_key(|(k, _)| (world.names.name(k.plugin).to_string(), k.local));
        for (source, binding) in bindings {
            let owners: Vec<String> = binding.rigs.iter().map(canonical_family_id).collect::<BTreeSet<_>>().into_iter().collect();
            let stable = StableFormKey::of(world, source);
            let rig = binding.rigs.first().expect("source IDLE bindings have a rig");
            let legacy_idle = IdleBinding { source_kf: binding.source_kf.clone(), previous: binding.previous, behavior_path: source_family_behavior_path(rig), event: source_idle_event(rig.game, &stable), dynamic_clip: None, on_command: binding.on_command };
            admissions.push(Admission { key: source, sig: *b"IDLE", owner_family_ids: owners.clone(), legacy_idle: Some(legacy_idle) });
            registry_admissions.push(AdmissionRegistryEntry { source_key: stable.to_string(), signature: "IDLE".into(), mechanism: "source_creature_idle_to_generated_behavior_event".into(), owner_family_ids: owners });
        }
    }
    admissions.sort_by_cached_key(|a| format!("{:06x}@{}", a.key.local, world.names.name(a.key.plugin).to_ascii_lowercase()));
    registry_admissions.sort_by(|l, r| l.source_key.to_ascii_lowercase().cmp(&r.source_key.to_ascii_lowercase()).then_with(|| l.signature.cmp(&r.signature)));
    let primary = registry.candidates.iter().map(|c| key(&c.source)).collect::<Result<Vec<_>, _>>()?;
    let ancillary = registry.records.iter().filter(|r| r.signature == "NPC_").map(|r| key(&r.source)).collect::<Result<Vec<_>, _>>()?;
    Ok(CreaturePlan { registry, admissions, registry_admissions, primary, ancillary, blocker_counts })
}

pub fn canonical_family_id(rig: &RigFamilyKey) -> String {
    let game = match rig.game {
        LegacyCreatureGame::Fnv => "fnv",
        LegacyCreatureGame::Fo3 => "fo3",
        LegacyCreatureGame::Oblivion => "oblivion",
    };
    let path = rig.skeleton_path.trim().replace('\\', "/").to_ascii_lowercase();
    format!("{game}|{}", path.strip_prefix("meshes/").unwrap_or(&path))
}

pub fn source_family_behavior_path(rig: &RigFamilyKey) -> String {
    let hash = blake3::hash(canonical_family_id(rig).as_bytes()).to_hex();
    format!("Actors\\FnvFo3Creature_{}\\Behaviors\\FnvFo3RootBehavior.hkx", &hash[..16])
}

pub fn source_idle_event(game: LegacyCreatureGame, source: &StableFormKey) -> String {
    let game = match game {
        LegacyCreatureGame::Fnv => "fnv",
        LegacyCreatureGame::Fo3 => "fo3",
        LegacyCreatureGame::Oblivion => "oblivion",
    };
    let identity = format!("{game}:{:06x}:{}", source.local, source.plugin.to_ascii_lowercase());
    format!("B21_SourceIdle_{}", &blake3::hash(identity.as_bytes()).to_hex()[..24])
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LegacyCreatureIdleBinding {
    pub rigs: BTreeSet<RigFamilyKey>,
    pub source_kf: String,
    pub previous: Option<FormKey>,
    pub on_command: bool,
}

fn path_key(value: &str) -> String {
    let value = value.replace('\\', "/").to_ascii_lowercase();
    value.strip_prefix("meshes/").unwrap_or(&value).to_string()
}

fn merge_binding(output: &mut BTreeMap<FormKey, LegacyCreatureIdleBinding>, key: FormKey, binding: LegacyCreatureIdleBinding) -> Result<bool, ConversionError> {
    let Some(previous) = output.get_mut(&key) else {
        output.insert(key, binding);
        return Ok(true);
    };
    if previous.rigs.first().map(|r| r.game) != binding.rigs.first().map(|r| r.game) || path_key(&previous.source_kf) != path_key(&binding.source_kf) {
        return Err(ConversionError::Conflict(format!("source IDLE {:06X} has conflicting behavior routes", key.local)));
    }
    let count = previous.rigs.len();
    previous.rigs.extend(binding.rigs);
    Ok(previous.rigs.len() != count)
}

/// An IDLE whose conditions `lower_source_idle` refuses (FNV `GetScriptVariable`, function 53, on the Mr. House
/// containers) would fail the whole run at the creature-dependency terminal, so it is not admitted, nor is any bound IDLE
/// under it (`ANAM` parent), unless something names the IDLE itself (`on_command`), and a `previous` naming a pruned IDLE is cleared (it only orders siblings). Returns the
/// counts by `source_idle_unlowerable_condition:<function>` / `source_idle_parent_pruned`.
fn prune_unlowerable_idles(world: &World, records: &[Cand], bound: &mut BTreeMap<FormKey, LegacyCreatureIdleBinding>, family: Family) -> Result<BTreeMap<String, usize>, ConversionError> {
    let winners: BTreeMap<FormKey, &Cand> = records.iter().filter(|c| c.source_sig == *b"IDLE").map(|c| (c.source, c)).collect();
    let named = idles::NamedIdles::of_source(world, family);
    let editor_id = |c: &Cand| view(c).into_iter().find(|e| e.is(b"EDID")).and_then(|e| e.text()).unwrap_or_default();
    let mut counts = BTreeMap::new();
    let mut pruned = BTreeSet::new();
    for (key, binding) in bound.iter_mut() {
        if let Some(function) = idles::unlowerable_condition(winners[key], family) {
            if binding.source_kf.to_ascii_lowercase().ends_with(".kf") && named.commanded(*key, &editor_id(winners[key])) {
                binding.on_command = true;
                continue;
            }
            *counts.entry(format!("source_idle_unlowerable_condition:{function}")).or_insert(0) += 1;
            pruned.insert(*key);
        }
    }
    let mut parents = BTreeMap::new();
    for (key, binding) in bound.iter() {
        let parent = idles::legacy_idle_embedded_references(world, winners[key], family)?.into_iter().find(|(_, l)| l.ends_with(".parent@0")).map(|(k, _)| k).filter(|_| !binding.on_command);
        parents.insert(*key, parent);
    }
    loop {
        let orphans: Vec<FormKey> = parents.iter().filter(|(k, p)| !pruned.contains(*k) && p.is_some_and(|p| pruned.contains(&p))).map(|(k, _)| *k).collect();
        if orphans.is_empty() {
            break;
        }
        for key in orphans {
            let binding = bound.get_mut(&key).expect("orphans are bound");
            if binding.source_kf.to_ascii_lowercase().ends_with(".kf") && (named.listed(key) || named.commanded(key, &editor_id(winners[&key]))) {
                binding.on_command = true;
                parents.insert(key, None);
            } else {
                *counts.entry("source_idle_parent_pruned".to_string()).or_insert(0) += 1;
                pruned.insert(key);
            }
        }
    }
    bound.retain(|k, _| !pruned.contains(k));
    for binding in bound.values_mut() {
        if binding.previous.is_some_and(|p| pruned.contains(&p)) {
            binding.previous = None;
        }
    }
    Ok(counts)
}

pub fn source_idle_bindings(world: &World, records: &[Cand], routes: &[IdleRoute], game: LegacyCreatureGame) -> Result<BTreeMap<FormKey, LegacyCreatureIdleBinding>, ConversionError> {
    let family = match game {
        LegacyCreatureGame::Fnv => Family::Fnv,
        LegacyCreatureGame::Fo3 => Family::Fo3,
            LegacyCreatureGame::Oblivion => Family::Oblivion,
    };
    let winners: BTreeMap<FormKey, &Cand> = records.iter().filter(|c| c.source_sig == *b"IDLE").map(|c| (c.source, c)).collect();
    let model = |c: &Cand| view(c).into_iter().find(|e| e.is(b"MODL")).filter(super::classify::is_string).and_then(|e| e.text());
    let mut output = BTreeMap::new();
    for (rig, source_key, source_kf) in routes {
        let source = winners
            .values()
            .find(|c| rig.game == game && c.source.local == source_key.local && world.names.name(c.source.plugin).eq_ignore_ascii_case(&source_key.plugin))
            .ok_or_else(|| ConversionError::InvalidData(format!("source IDLE {source_key} is unavailable")))?;
        let Some(path) = model(source) else { return Err(ConversionError::InvalidData(format!("source IDLE {source_key} has no model"))) };
        if path_key(&path) != path_key(source_kf) {
            return Err(ConversionError::InvalidData(format!("source IDLE {source_key} does not own selected KF {source_kf}")));
        }
        let reasons = idles::classify_legacy_idle(source, family);
        if !reasons.is_empty() {
            return Err(ConversionError::InvalidData(format!("source creature IDLE {:06X}: {reasons:?}", source.source.local)));
        }
        merge_binding(&mut output, source.source, LegacyCreatureIdleBinding { rigs: BTreeSet::from([rig.clone()]), source_kf: path, previous: None, on_command: false })?;
    }
    let mut queue: Vec<FormKey> = output.keys().copied().collect();
    queue.sort_by_key(|k| (world.names.name(k.plugin).to_string(), k.local));
    let previous_of = |c: &Cand| -> Result<Option<FormKey>, ConversionError> { Ok(idles::legacy_idle_embedded_references(world, c, family)?.into_iter().find(|(_, l)| l.ends_with(".previous@4")).map(|(k, _)| k)) };
    while let Some(key) = queue.pop() {
        let source = winners[&key];
        let binding = output[&key].clone();
        for (mut reference, locator) in idles::legacy_idle_embedded_references(world, source, family)?.into_iter().filter(|(_, l)| l.ends_with(".parent@0") || l.ends_with(".previous@4")) {
            let is_previous = locator.ends_with(".previous@4");
            let mut visited = HashSet::new();
            while is_previous && !output.contains_key(&reference) {
                if !visited.insert(reference) {
                    return Err(ConversionError::InvalidData(format!("source IDLE {:06X} has a cyclic previous chain", key.local)));
                }
                let linked = winners.get(&reference).ok_or_else(|| ConversionError::Missing(format!("source IDLE {:06X} topology record is missing", reference.local)))?;
                if !model(linked).unwrap_or_default().to_ascii_lowercase().ends_with(".kf") {
                    break;
                }
                // Previous orders siblings; it does not require an unselected clip to play.
                let Some(previous) = previous_of(linked)? else { break };
                reference = previous;
            }
            if is_previous {
                let linked = winners.get(&reference).ok_or_else(|| ConversionError::Missing(format!("source IDLE {:06X} topology record is missing", reference.local)))?;
                let is_kf = model(linked).is_some_and(|p| p.to_ascii_lowercase().ends_with(".kf"));
                if is_kf && !output.contains_key(&reference) {
                    continue;
                }
                output.get_mut(&key).unwrap().previous = Some(reference);
            }
            if let Some(existing) = output.get(&reference) {
                if existing.source_kf.to_ascii_lowercase().ends_with(".kf") {
                    continue;
                }
                let linked = LegacyCreatureIdleBinding { rigs: binding.rigs.clone(), source_kf: existing.source_kf.clone(), previous: existing.previous, on_command: false };
                if merge_binding(&mut output, reference, linked)? {
                    queue.push(reference);
                }
                continue;
            }
            let linked = winners.get(&reference).ok_or_else(|| ConversionError::Missing(format!("source IDLE {:06X} topology record is missing", reference.local)))?;
            let path = model(linked).unwrap_or_default();
            if path.to_ascii_lowercase().ends_with(".kf") {
                return Err(ConversionError::InvalidData(format!("source IDLE {:06X} links to a KF without a selected graph route: {path}", reference.local)));
            }
            let reasons = idles::classify_legacy_idle(linked, family);
            if !reasons.is_empty() {
                return Err(ConversionError::InvalidData(format!("source IDLE container {:06X}: {reasons:?}", reference.local)));
            }
            output.insert(reference, LegacyCreatureIdleBinding { rigs: binding.rigs.clone(), source_kf: path, previous: None, on_command: false });
            queue.push(reference);
        }
    }
    Ok(output)
}

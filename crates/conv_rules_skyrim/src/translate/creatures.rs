//! The Skyrim creature plan's run inputs.
//!
//! - [`reserve`]: one generated id per reserved source record, after the Skyrim seeding.
//! - [`CreatureRun`]: the admissions and the batch-owned RACE/NPC_, installed in the world's registries
//!   ([`install`]) before [`super::hooks`]. An admitted record ignores `skip_records` and the runtime-component
//!   drop; batch-owned records translate at their reserved ids (the batch replaces them).
//! - [`gates`] / [`finish`]: the terminals after P, F and E and the end-of-run accounting.

use conv_core::converter_ids::{form, ConverterKey};
use conv_core::error::ConversionError;
use std::sync::{Arc, Mutex};

use conv_core::plugin::Sig;
use conv_translate::driver::mapper::{Mapper, MapperState};
use conv_translate::driver::{Cand, ChunkGate, Disposition, Pass};
use conv_translate::site::FormKey;
use conv_translate::world::{Outcome, World};
use rustc_hash::{FxHashMap, FxHashSet};

const REGISTRY: &str = "skyrim/creatures";

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ReservedKind {
    Race,
    Npc,
    Armor,
    ArmorAddon,
    BodyPartData,
}

impl ReservedKind {
    pub fn parse(text: &str) -> Option<Self> {
        Some(match text {
            "Race" => Self::Race,
            "Npc" => Self::Npc,
            "Armor" => Self::Armor,
            "ArmorAddon" => Self::ArmorAddon,
            "BodyPartData" => Self::BodyPartData,
            _ => return None,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Owner {
    pub source_race: FormKey,
    pub motion_family_id: String,
    pub normalized_project_path: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReservationSource {
    pub source: FormKey,
    pub kind: ReservedKind,
    pub owners: Vec<Owner>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reservation {
    pub source: FormKey,
    pub target: FormKey,
    pub kind: ReservedKind,
    pub owners: Vec<Owner>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Admission {
    pub key: FormKey,
    pub sig: Sig,
    pub owner_family_ids: Vec<String>,
}

#[derive(Clone, Debug, Default)]
pub struct Plan {
    pub admissions: Vec<Admission>,
    pub reservations: Vec<ReservationSource>,
    pub expected_candidates: usize,
    pub human_idles: super::human_idles::HumanIdles,
    pub held_objects: super::human_idles::HeldObjects,
}

pub struct CreatureRun {
    admissions: FxHashMap<FormKey, Admission>,
    batch_owned: FxHashSet<FormKey>,
    pub reservations: Vec<Reservation>,
    terminals: Mutex<FxHashSet<FormKey>>,
}

fn sort_key(world: &World, key: FormKey) -> (String, u32) {
    (world.names.name(key.plugin).to_ascii_lowercase(), key.local)
}

fn sort_owners(world: &World, owners: &mut Vec<Owner>) {
    owners.sort_by(|a, b| {
        sort_key(world, a.source_race)
            .cmp(&sort_key(world, b.source_race))
            .then_with(|| a.motion_family_id.to_ascii_lowercase().cmp(&b.motion_family_id.to_ascii_lowercase()))
            .then_with(|| a.normalized_project_path.cmp(&b.normalized_project_path))
    });
    owners.dedup();
}

/// Sources merged and checked, every source's earlier non-output mapping replaced by a fresh generated id (leased).
/// On error nothing changes.
pub fn reserve(world: &mut World, state: &mut MapperState, mut sources: Vec<ReservationSource>, expected_candidates: usize) -> Result<Vec<Reservation>, ConversionError> {
    sources.sort_by(|a, b| sort_key(world, a.source).cmp(&sort_key(world, b.source)).then_with(|| a.kind.cmp(&b.kind)));
    let mut merged: Vec<ReservationSource> = Vec::new();
    for mut source in sources {
        sort_owners(world, &mut source.owners);
        if source.owners.is_empty() {
            return Err(ConversionError::InvalidData(format!("Skyrim creature reservation source {:06X} has no owning RACE candidate", source.source.local)));
        }
        for owner in &source.owners {
            if owner.motion_family_id.trim().is_empty() || owner.normalized_project_path.trim().is_empty() {
                return Err(ConversionError::InvalidData(format!("Skyrim creature reservation owner {:06X} has an empty motion family key", owner.source_race.local)));
            }
            let path = &owner.normalized_project_path;
            if path.contains('\\') || path.starts_with('/') || path.get(..7).is_some_and(|p| p.eq_ignore_ascii_case("actors/")) || *path != path.to_ascii_lowercase() {
                return Err(ConversionError::InvalidData(format!("Skyrim creature reservation owner {:06X} has a non-canonical project path {path}", owner.source_race.local)));
            }
        }
        match merged.last_mut().filter(|m| m.source == source.source) {
            Some(existing) => {
                if existing.kind != source.kind {
                    return Err(ConversionError::Conflict(format!("Skyrim creature reservation source {:06X} has conflicting record kinds", source.source.local)));
                }
                existing.owners.extend(source.owners);
                sort_owners(world, &mut existing.owners);
            }
            None => merged.push(source),
        }
    }
    let races: FxHashSet<FormKey> = merged.iter().filter(|s| s.kind == ReservedKind::Race).map(|s| s.source).collect();
    if races.len() != expected_candidates {
        return Err(ConversionError::InvalidData(format!("Skyrim creature reservation accounting mismatch: expected={expected_candidates} candidate_race={}", races.len())));
    }
    for source in &merged {
        for owner in &source.owners {
            if !races.contains(&owner.source_race) {
                return Err(ConversionError::InvalidData(format!("Skyrim creature reservation source {:06X} names unknown owning RACE {:06X}", source.source.local, owner.source_race.local)));
            }
            if source.kind == ReservedKind::Race && (source.source != owner.source_race || source.owners.len() != 1) {
                return Err(ConversionError::InvalidData(format!("Skyrim RACE reservation {:06X} must be owned only by itself", source.source.local)));
            }
        }
    }
    let output = state.options.output;
    if let Some((source, target)) = merged.iter().find_map(|s| world.mapper.get(&s.source).filter(|t| t.plugin == output).map(|t| (s.source, *t))) {
        return Err(ConversionError::InvalidData(format!("Skyrim creature source already has an output mapping before reservation: {:06X}->{:06X}", source.local, target.local)));
    }
    let (mut staged_state, mut staged_map) = (state.clone(), world.mapper.clone());
    for source in &merged {
        staged_map.remove(&source.source);
    }
    let mut mapper = Mapper { state: &mut staged_state, map: &mut staged_map };
    let reservations: Vec<Reservation> = merged
        .into_iter()
        .map(|s| {
            let sig = match s.kind {
                ReservedKind::Race => "RACE",
                ReservedKind::Npc => "NPC_",
                ReservedKind::Armor => "ARMO",
                ReservedKind::ArmorAddon => "ARMA",
                ReservedKind::BodyPartData => "BPTD",
            };
            let key = ConverterKey::new(&format!("{sig}.creature"), form(world.names.name(s.source.plugin), s.source.local));
            let target = mapper.allocate_keyed(s.source, &key)?;
            Ok(Reservation { source: s.source, target, kind: s.kind, owners: s.owners })
        })
        .collect::<Result<_, ConversionError>>()?;
    let ids: Vec<u32> = reservations.iter().map(|r| r.target.local).collect();
    lease(&mut staged_state, &ids).map_err(|local| ConversionError::InvalidData(format!("generated creature record {local:06X} was not freshly allocated")))?;
    *state = staged_state;
    world.mapper = staged_map;
    Ok(reservations)
}

/// Freshly allocated ids move from `used` to reserved + leased.
fn lease(state: &mut MapperState, ids: &[u32]) -> Result<(), u32> {
    let mut unique = FxHashSet::default();
    if let Some(&id) = ids.iter().find(|&&id| id == 0 || !unique.insert(id) || !state.used.contains(&id) || state.reserved.contains(&id) || state.leased.contains(&id)) {
        return Err(id);
    }
    for &id in ids {
        state.used.remove(&id);
        state.reserved.insert(id);
        state.leased.insert(id);
    }
    Ok(())
}

impl CreatureRun {
    /// Owners sorted and deduplicated, ASCII case folded; none empty; no record twice. The batch owns the reserved RACE
    /// and NPC_ records.
    pub fn new(admissions: Vec<Admission>, reservations: Vec<Reservation>) -> Result<Self, ConversionError> {
        let mut installed = FxHashMap::default();
        for mut a in admissions {
            a.owner_family_ids.sort_by_key(|o| o.to_ascii_lowercase());
            a.owner_family_ids.dedup_by(|l, r| l.eq_ignore_ascii_case(r));
            if a.owner_family_ids.is_empty() {
                return Err(ConversionError::InvalidData(format!("creature dependency {} {:06X} has no owning family", String::from_utf8_lossy(&a.sig), a.key.local)));
            }
            let key = a.key;
            if installed.insert(key, a).is_some() {
                return Err(ConversionError::Conflict(format!("duplicate creature dependency admission {:06X}", key.local)));
            }
        }
        let batch_owned = reservations.iter().filter(|r| matches!(r.kind, ReservedKind::Race | ReservedKind::Npc)).map(|r| r.source).collect();
        Ok(CreatureRun { admissions: installed, batch_owned, reservations, terminals: Mutex::default() })
    }

    pub fn admitted(&self, key: FormKey, sig: &Sig) -> bool {
        self.admissions.get(&key).is_some_and(|a| a.sig == *sig)
    }

    pub fn batch_owned(&self, key: FormKey) -> bool {
        self.batch_owned.contains(&key)
    }

    pub fn terminals(&self) -> Vec<FormKey> {
        self.terminals.lock().unwrap().iter().copied().collect()
    }

    /// The first `admit` step: an admitted record ignores `skip_records`. `None`: go on, `admitted` says whether the
    /// runtime-component drop applies.
    ///
    /// A batch-owned RACE/NPC_ is translated at its reserved id like an unreserved creature race: a family that discover
    /// blocks keeps it (its fallback), and a Ready family's batch replaces it (leased).
    pub fn admit(&self, c: &mut Cand) -> Option<Outcome> {
        if self.admitted(c.source, &c.source_sig) {
            c.ignore_skip = true;
        }
        None
    }

    fn failure(&self, key: FormKey, sig: &Sig, disposition: &str) -> String {
        let owners = self.admissions.get(&key).map_or_else(|| "unknown".to_string(), |a| a.owner_family_ids.join(","));
        format!("creature_dependency_terminal:{}:{:06X}:{disposition}:owners={owners}", String::from_utf8_lossy(sig), key.local)
    }
}

pub fn install(world: &mut World, run: CreatureRun) {
    world.registries.insert(REGISTRY, vec![Arc::new(run)]);
}

pub fn run_of(world: &World) -> Option<Arc<CreatureRun>> {
    world.registries.try_get::<Arc<CreatureRun>>(REGISTRY).and_then(|r| r.first().cloned())
}

fn stopped(d: Disposition) -> Option<&'static str> {
    match d {
        Disposition::Translated | Disposition::VanillaRemapped => None,
        Disposition::Dropped => Some("dropped"),
        Disposition::Deferred => Some("deferred"),
        Disposition::Failed => Some("failed"),
    }
}

/// Terminals after P and after F and E; E records the terminals for [`finish`].
pub fn gates(run: Arc<CreatureRun>) -> ChunkGate {
    Box::new(move |_, pass, cands| {
        for c in cands.iter().filter(|c| run.admitted(c.source, &c.source_sig)) {
            let disposition = match (pass, c.disposition) {
                (Pass::Preallocate | Pass::P, Disposition::VanillaRemapped) => Some("unexpected_preallocation_state".to_string()),
                (Pass::Preallocate | Pass::P, d) => stopped(d).map(str::to_string),
                (Pass::F, d) => stopped(d).map(|s| format!("post_translate_{s}")),
                (Pass::E, d) => stopped(d).map(|s| format!("target_write_{s}")),
            };
            if let Some(d) = disposition {
                return Err(ConversionError::InvalidData(run.failure(c.source, &c.source_sig, &d)));
            }
        }
        if pass == Pass::E {
            let mut terminals = run.terminals.lock().unwrap();
            terminals.extend(cands.iter().filter(|c| stopped(c.disposition).is_none() && run.admissions.contains_key(&c.source)).map(|c| c.source));
        }
        Ok(())
    })
}

/// Every admission reached a terminal.
pub fn finish(world: &World) -> Result<(), ConversionError> {
    let Some(run) = run_of(world) else { return Ok(()) };
    let terminals = run.terminals.lock().unwrap();
    let mut missing: Vec<&Admission> = run.admissions.values().filter(|a| !terminals.contains(&a.key)).collect();
    missing.sort_by_key(|a| (String::from_utf8_lossy(&a.sig).into_owned(), a.key.local));
    match missing.first() {
        Some(a) => Err((run.failure(a.key, &a.sig, "missing_from_translation_enumeration")).into()),
        None => Ok(()),
    }
}

#[cfg(test)]
#[path = "creatures_tests.rs"]
mod tests;

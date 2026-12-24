//! Lane C: admission, allocation and run state around the FNV/FO3 pair hooks. `admit` (pass P, before `pre_translate`):
//! creature-dependency admission, the FNV `SCRI` capture, the `CREA` race policy and the `ACRE` → `ACHR` lowering.
//! `on_allocate` (pass A): the lowered `ACRE`'s base and alias target, the audited race identity. `after_remap` /
//! `on_deferred` (pass A): the FNV `SCRI` link of a written or deferred record. The run's inputs are a [`LegacyRun`] in the
//! world's registries ([`install`]); without one the hooks use the pair map's own `skip_records` and no admissions.

use conv_core::error::ConversionError;
use std::sync::{Arc, Mutex};

use conv_core::plugin::Sig;
use conv_translate::driver::mapper::Mapper;
use conv_translate::driver::{Cand, ChunkGate, Disposition, Pass};
use conv_translate::maps::PairMap;
use conv_translate::site::{FormKey, SiteKind};
use conv_translate::world::{Deferred, Outcome, World};
use rustc_hash::{FxHashMap, FxHashSet};

use super::fields::{view, V};
use super::idles::IdleBinding;
use super::race::{self, CreatureRaceCoverageReport, CreatureRaceDecision, CreatureRaceEvent, CreatureRaceGateError};
use super::{h, Family, LaneSteps};

const REGISTRY: &str = "legacy/run";

/// The widened run's drop decisions: an unsupported `CREA`, an `ACRE` without a converted base.
pub const WIDEN_RACE: &str = "legacy_creature_race_unsupported";
pub const WIDEN_ACRE: &str = "legacy_acre_unconverted_base";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Admission {
    pub key: FormKey,
    pub sig: Sig,
    pub owner_family_ids: Vec<String>,
    pub legacy_idle: Option<IdleBinding>,
}

pub struct LegacyRun {
    /// The run's `skip_records` (the pair map's plus `--exclude-record`): `CREA` and `ACRE` there turn the race policy and
    /// the `ACRE` lowering off.
    pub skip: FxHashSet<Sig>,
    pub whole_plugin: bool,
    /// `false` (the default): an unsupported `CREA` and an `ACRE` whose base has no converted `NPC_` drop that record with a
    /// reason and the run goes on. `true`: the first one stops the run.
    pub fail_closed: bool,
    admissions: FxHashMap<FormKey, Admission>,
    gates: Mutex<GateState>,
}

#[derive(Default)]
struct GateState {
    coverage: CreatureRaceCoverageReport,
    terminals: FxHashSet<FormKey>,
    deferred_scripting: FxHashSet<FormKey>,
}

impl LegacyRun {
    pub fn for_world(world: &World) -> Self {
        let skip = PairMap::for_pair(&world.config.source_game, &world.config.target_game).map(|m| m.skip).unwrap_or_default();
        LegacyRun { skip, whole_plugin: true, fail_closed: false, admissions: FxHashMap::default(), gates: Mutex::default() }
    }

    pub fn with_admissions(mut self, admissions: Vec<Admission>) -> Result<Self, ConversionError> {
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
        self.admissions = installed;
        Ok(self)
    }

    pub fn admitted(&self, key: FormKey, sig: &Sig) -> bool {
        self.admissions.get(&key).is_some_and(|a| a.sig == *sig)
    }

    pub fn excludes(&self, sig: &Sig, key: FormKey) -> bool {
        self.skip.contains(sig) && !self.admitted(key, sig)
    }

    pub fn admissions(&self) -> impl Iterator<Item = &Admission> {
        self.admissions.values()
    }

    pub fn terminals(&self) -> Vec<FormKey> {
        self.gates.lock().unwrap().terminals.iter().copied().collect()
    }

    fn race_policy_on(&self) -> bool {
        !self.skip.contains(b"CREA")
    }

    fn acre_lowering_on(&self) -> bool {
        !self.skip.contains(b"ACRE")
    }

    fn deferred_script_dependency(&self, world: &World, key: FormKey, sig: &Sig) -> bool {
        matches!(Family::of(world), Some(Family::Fnv | Family::Fo3 | Family::Oblivion))
            && self.admitted(key, sig)
            && (sig == b"SCPT" || (sig == b"QUST" && matches!(key.local, 0x0FED44 | 0x1083DE) && world.names.name(key.plugin).eq_ignore_ascii_case("FalloutNV.esm")))
    }

    fn failure(&self, key: FormKey, sig: &Sig, disposition: &str) -> String {
        let owners = self.admissions.get(&key).map_or_else(|| "unknown".to_string(), |a| a.owner_family_ids.join(","));
        format!("creature_dependency_terminal:{}:{:06X}:{disposition}:owners={owners}", String::from_utf8_lossy(sig), key.local)
    }

    fn race_failure(&self, state: &mut GateState, error: String) -> String {
        let report = serde_json::to_string(&state.coverage).unwrap_or_else(|e| format!("{{\"serialization_error\":{e:?}}}"));
        format!("{error};legacy_creature_race_coverage:{report}")
    }
}

pub fn install(world: &mut World, run: LegacyRun) {
    world.registries.insert(REGISTRY, vec![Arc::new(run)]);
}

pub fn run_of(world: &World) -> Arc<LegacyRun> {
    world.registries.try_get::<Arc<LegacyRun>>(REGISTRY).and_then(|r| r.first().cloned()).unwrap_or_else(|| Arc::new(LegacyRun::for_world(world)))
}

pub struct Admitted;

pub struct ScriTarget(pub String);

pub struct LoweredAcre;

pub struct AcreFailure(pub String);

pub struct RaceFailure(pub CreatureRaceGateError);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FnvScriLink {
    pub target_form_key: String,
    pub source_scpt_form_key: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PlacedActorAliasTarget {
    pub source_placed: FormKey,
    pub target_placed: FormKey,
    pub source_base: FormKey,
    pub target_base: FormKey,
}

pub fn steps(world: &World, family: Family) -> LaneSteps {
    let run = run_of(world);
    let (r1, r2, r3) = (run.clone(), run.clone(), run.clone());
    let mut admit: super::Named = vec![
        ("admit_creature_dependency", h(move |_, c| admit_creature_dependency(&r1, c))),
        ("apply_legacy_creature_race_policy", h(move |w, c| apply_creature_race_policy(w, family, &r2, c))),
        ("lower_acre_signature", h(move |w, c| lower_acre_signature(w, &r3, c))),
        ("carry_base_starts_dead", h(carry_base_starts_dead)),
    ];
    if matches!(family, Family::Fnv | Family::Fo3) {
        admit.push(("capture_fnv_scri_target", h(capture_fnv_scri_target)));
    }
    let r6 = run.clone();
    LaneSteps {
        admit,
        on_allocate: vec![("finalize_lowered_acre", Box::new(move |_, m: &mut Mapper, c: &mut Cand| finalize_lowered_acre(&r6, m, c))), ("map_creature_race", Box::new(map_creature_race))],
        after_remap: vec![("append_fnv_scri_link", Box::new(|w, _: &mut Mapper, c: &mut Cand| append_fnv_scri_link(w, c)))],
        on_deferred: vec![("append_deferred_fnv_scri_link", Box::new(append_deferred_fnv_scri_link))],
        gates: vec![gates(run)],
        ..LaneSteps::default()
    }
}

pub fn admit_creature_dependency(run: &LegacyRun, c: &mut Cand) -> Outcome {
    if run.admitted(c.source, &c.source_sig) {
        c.ignore_skip = true;
        c.notes.push(Box::new(Admitted));
    }
    // The lookup is by FormKey alone; lower_source_idle rejects a non-IDLE.
    if let Some(binding) = run.admissions.get(&c.source).and_then(|a| a.legacy_idle.clone()) {
        c.notes.push(Box::new(binding));
    }
    Outcome::KEEP
}

pub fn capture_fnv_scri_target(world: &World, c: &mut Cand) -> Outcome {
    match scri_target(world, c) {
        Ok(Some(target)) => c.notes.push(Box::new(ScriTarget(target))),
        Ok(None) => {}
        Err(e) => c.warnings.push(format!("fnv_scri:{e}")),
    }
    Outcome::KEEP
}

pub fn scri_target(world: &World, c: &Cand) -> Result<Option<String>, ConversionError> {
    let who = || format!("{} {:06X}", String::from_utf8_lossy(&c.rec.sig), c.source.local);
    let entries = view(c);
    let mut scri = entries.iter().filter(|e| e.is(b"SCRI"));
    let Some(e) = scri.next() else { return Ok(effect_script(world, c, &entries)) };
    if scri.next().is_some() {
        return Err(ConversionError::InvalidData(format!("{} has multiple SCRI fields", who())));
    }
    if let Some(text) = e.text() {
        let text = text.trim();
        return Ok((!text.is_empty()).then(|| text.to_string()));
    }
    match e.v() {
        V::Fk(key) => Ok(Some(legacy_str(world, key))),
        V::Bytes(bytes) => {
            let raw: [u8; 4] = bytes.try_into().map_err(|_| ConversionError::InvalidData(format!("{} SCRI raw value has {} bytes, expected 4", who(), bytes.len())))?;
            match u32::from_le_bytes(raw) {
                0 => Ok(None),
                raw => world.source_key(raw).map(|k| Some(legacy_str(world, k))).ok_or_else(|| ConversionError::InvalidData(format!("{} SCRI raw FormID {raw:08X} cannot be resolved", who()))),
            }
        }
        other => Err(ConversionError::Unsupported(format!("{} SCRI has unsupported decoded value {}", who(), field_value_debug(other)))),
    }
}

/// A Script-archetype MGEF names its effect script as the DATA associated item, not in `SCRI`
/// (FO3 EnclaveBroadcastEffect 03E618 → EnclaveBroadcastEffectSCRIPT, the eyebots' `SetNPCRadio`).
fn effect_script(world: &World, c: &Cand, entries: &[super::fields::Entry]) -> Option<String> {
    const SCRIPT_ARCHETYPE: u32 = 1;
    if c.rec.sig != *b"MGEF" {
        return None;
    }
    let data = entries.iter().find(|e| e.is(b"DATA"))?.raw().filter(|b| b.len() == super::mgef::LEGACY_MGEF_DATA_LEN)?;
    if super::mgef::u32_at(data, 64) != SCRIPT_ARCHETYPE {
        return None;
    }
    world.source_key(super::mgef::u32_at(data, 8)).map(|k| legacy_str(world, k))
}

fn field_value_debug(v: V<'_>) -> String {
    match v {
        V::Uint(n) => format!("Uint({n})"),
        V::Int(n) => format!("Int({n})"),
        V::Float(f) => format!("Float({f:?})"),
        V::None => "None".into(),
        V::Struct => "Struct(..)".into(),
        _ => "Other".into(),
    }
}

pub fn legacy_str(world: &World, key: FormKey) -> String {
    format!("{:06X}:{}", key.local, world.names.name(key.plugin))
}

fn apply_creature_race_policy(world: &World, family: Family, run: &LegacyRun, c: &mut Cand) -> Outcome {
    if family == Family::Oblivion || !run.race_policy_on() {
        return Outcome::KEEP;
    }
    match race::apply_legacy_creature_race_policy(world, family, c) {
        Ok(Some(event)) => c.notes.push(Box::new(event)),
        Ok(None) => {}
        Err(e) => {
            if !run.fail_closed {
                // Widened: this creature is dropped with the gate's diagnostic; the coverage still counts it.
                let message = e.to_string();
                c.notes.push(Box::new(RaceFailure(e)));
                return Outcome::drop(WIDEN_RACE, message);
            }
            c.notes.push(Box::new(RaceFailure(e)));
            // No decision here; the race gate stops the run.
            return Outcome::drop("", "");
        }
    }
    Outcome::KEEP
}

fn lower_acre_signature(world: &World, run: &LegacyRun, c: &mut Cand) -> Outcome {
    if c.source_sig != *b"ACRE" || !run.acre_lowering_on() {
        return Outcome::KEEP;
    }
    if c.rec.sig == *b"ACRE" && super::static_creatures::lower_placed(world, c) {
        return Outcome::KEEP;
    }
    if c.rec.sig != *b"ACRE" {
        let message = format!("expected ACRE, found {}", String::from_utf8_lossy(&c.rec.sig));
        if !run.fail_closed {
            return Outcome::drop(WIDEN_ACRE, message);
        }
        c.notes.push(Box::new(AcreFailure(message)));
        return Outcome::drop("", "");
    }
    c.rec.sig = *b"ACHR";
    c.notes.push(Box::new(LoweredAcre));
    Outcome::KEEP
}

/// A legacy corpse is a placement posed in the GECK render window: its own `XRGD` rows, on a base the GECK then flags
/// 0x80000. The GECK has no Starts Dead control and the base flag alone does not kill (some placements carry it unposed
/// and alive). FO4's `TESObjectREFR::GetEditorDead` reads only the reference's 0x200, so a posed corpse needs it or it
/// loads as a live actor.
fn carry_base_starts_dead(world: &World, c: &mut Cand) -> Outcome {
    const BASE_STARTS_DEAD: u32 = 0x0008_0000;
    const REFERENCE_STARTS_DEAD: u32 = 0x200;
    if c.rec.sig != *b"ACHR" || !c.rec.first(b"XRGD").is_some_and(|rows| !rows.is_empty()) {
        return Outcome::KEEP;
    }
    let source = &world.source;
    let dead = base_site(c)
        .filter(|(_, base)| world.names.name(base.plugin).eq_ignore_ascii_case(&source.name))
        .and_then(|(_, base)| source.read(source.own_index() << 24 | base.local))
        .is_some_and(|base| matches!(&base.sig, b"CREA" | b"NPC_") && base.flags & BASE_STARTS_DEAD != 0);
    if dead {
        c.rec.flags |= REFERENCE_STARTS_DEAD;
    }
    Outcome::KEEP
}

fn base_site(c: &Cand) -> Option<(usize, FormKey)> {
    let sub = c.rec.subs.iter().position(|s| s.sig == *b"NAME")?;
    c.rec.sites_in(sub).find_map(|s| match s.kind {
        SiteKind::FormRef(k) if s.off == 0 => Some((sub, k)),
        _ => None,
    })
}

pub fn finalize_lowered_acre(run: &LegacyRun, mapper: &mut Mapper, c: &mut Cand) -> Outcome {
    if c.note::<LoweredAcre>().is_none() {
        return Outcome::KEEP;
    }
    let (source_placed, target_placed) = (c.source, c.rec.key);
    let result = (|| {
        if c.rec.sig != *b"ACHR" {
            return Err(format!("expected ACRE, found {}", String::from_utf8_lossy(&c.rec.sig)));
        }
        // The site keeps the source base: the walk maps it. Writing the target here made the walk map it a second time when the
        // output shares the source's name and a source record owns that local.
        let (_, source_base) = base_site(c).ok_or_else(|| format!("ACRE {:06X} has no decodable NAME base", source_placed.local))?;
        let target_base = mapper.lookup(source_base).ok_or_else(|| format!("ACRE {:06X} base {:06X} has no converted NPC_ mapping", source_placed.local, source_base.local))?;
        match mapper.lookup(source_placed) {
            Some(existing) if existing != target_placed => {
                return Err(format!("ACRE {:06X} target mapping conflict: {:06X} vs {:06X}", source_placed.local, existing.local, target_placed.local));
            }
            Some(_) => {}
            None => mapper.add_mapping(source_placed, target_placed),
        }
        Ok(PlacedActorAliasTarget { source_placed, target_placed, source_base, target_base })
    })();
    match result {
        Ok(target) => c.reports.push(Box::new(target)),
        // Widened: the placed creature goes with its unconverted base.
        Err(e) if !run.fail_closed => return Outcome::drop(WIDEN_ACRE, e),
        Err(e) => c.fatal = Some(format!("legacy_acre:{e}")),
    }
    Outcome::KEEP
}

/// An audited donor or template proxy race maps to itself, so the walk resolves the `RNAM` the policy wrote.
pub fn map_creature_race(_: &World, mapper: &mut Mapper, c: &mut Cand) -> Outcome {
    if let Some(race) = c.note::<CreatureRaceEvent>().and_then(|e| e.decision.written_race().ok().flatten()) {
        mapper.add_mapping(race, race);
    }
    Outcome::KEEP
}

fn push_link(c: &mut Cand, target: String, scpt: &str) -> Result<(), ConversionError> {
    if let Some(existing) = c.reports.iter().filter_map(|r| r.downcast_ref::<FnvScriLink>()).find(|l| l.target_form_key.eq_ignore_ascii_case(&target)) {
        if existing.source_scpt_form_key.eq_ignore_ascii_case(scpt) {
            return Ok(());
        }
        return Err(ConversionError::InvalidData(format!("SCRI attachment target {target} resolves to both {} and {scpt}", existing.source_scpt_form_key)));
    }
    c.reports.push(Box::new(FnvScriLink { target_form_key: target, source_scpt_form_key: scpt.to_string() }));
    Ok(())
}

fn take_scri(c: &mut Cand) -> Option<String> {
    let at = c.notes.iter().position(|n| n.is::<ScriTarget>())?;
    c.notes.remove(at).downcast::<ScriTarget>().ok().map(|t| t.0)
}

pub fn append_fnv_scri_link(world: &World, c: &mut Cand) -> Outcome {
    let Some(scpt) = take_scri(c) else { return Outcome::KEEP };
    if let Err(e) = push_link(c, legacy_str(world, c.rec.key), &scpt) {
        c.warnings.push(format!("translated FNV SCRI attachment: {e}"));
    }
    Outcome::KEEP
}

pub fn append_deferred_fnv_scri_link(world: &World, mapper: &mut Mapper, c: &mut Cand) -> Outcome {
    let Some(scpt) = take_scri(c) else { return Outcome::KEEP };
    match mapper.lookup(c.source) {
        None => c.fatal = Some(format!("deferred FNV SCRI owner {:06X} has no preallocated identity", c.source.local)),
        Some(target) => {
            if let Err(e) = push_link(c, legacy_str(world, target), &scpt) {
                c.fatal = Some(format!("deferred FNV SCRI attachment: {e}"));
            }
        }
    }
    Outcome::KEEP
}

fn script_deferred(c: &Cand) -> bool {
    c.deferred.iter().any(|(_, k)| *k == Deferred::FnvLegacyScripting)
}

fn terminals_after_p(world: &World, run: &LegacyRun, cands: &[Cand]) -> Result<(), ConversionError> {
    for c in cands.iter().filter(|c| run.admitted(c.source, &c.source_sig)) {
        if c.disposition == Disposition::Deferred && run.deferred_script_dependency(world, c.source, &c.source_sig) && script_deferred(c) {
            continue;
        }
        let disposition = match c.disposition {
            Disposition::Translated => continue,
            Disposition::Dropped => "dropped",
            Disposition::Deferred => "deferred",
            Disposition::Failed => "failed",
            Disposition::VanillaRemapped => "unexpected_preallocation_state",
        };
        return Err((run.failure(c.source, &c.source_sig, disposition)).into());
    }
    Ok(())
}

fn terminals_after(world: &World, run: &LegacyRun, cands: &[Cand], stage: &str) -> Result<(), ConversionError> {
    for c in cands.iter().filter(|c| run.admitted(c.source, &c.source_sig)) {
        if (c.disposition == Disposition::Deferred && run.deferred_script_dependency(world, c.source, &c.source_sig) && script_deferred(c))
            || matches!(c.disposition, Disposition::Translated | Disposition::VanillaRemapped)
        {
            continue;
        }
        let disposition = match c.disposition {
            Disposition::Dropped => "dropped",
            Disposition::Deferred => "deferred",
            _ => "failed",
        };
        return Err((run.failure(c.source, &c.source_sig, &format!("{stage}_{disposition}"))).into());
    }
    Ok(())
}

fn target_race(world: &World, key: FormKey) -> bool {
    let name = world.names.name(key.plugin);
    world.masters.iter().filter(|m| m.name.eq_ignore_ascii_case(name)).any(|m| {
        m.read((m.own_index() << 24) | key.local).is_some_and(|r| r.sig == *b"RACE" && r.first(b"EDID").is_some_and(|e| !conv_translate::default::zstring(e).is_empty()))
    })
}

fn decision_of(c: &Cand) -> Option<&CreatureRaceDecision> {
    c.note::<CreatureRaceEvent>().map(|e| &e.decision).or_else(|| c.note::<RaceFailure>().map(|f| &f.0.decision))
}

pub fn gates(run: Arc<LegacyRun>) -> ChunkGate {
    Box::new(move |world, pass, cands| {
        let run = &*run;
        match pass {
            Pass::Preallocate | Pass::P => {
                terminals_after_p(world, run, cands)?;
                if let Some(e) = cands.iter().find_map(|c| c.note::<AcreFailure>()) {
                    return Err(ConversionError::InvalidData(format!("legacy_acre:{}", e.0)));
                }
                let mut state = run.gates.lock().unwrap();
                if pass == Pass::P {
                    for decision in cands.iter().filter_map(decision_of) {
                        state.coverage.observe_decision(decision, "CREA");
                    }
                }
                if run.fail_closed
                    && let Some(e) = cands.iter().find_map(|c| c.note::<RaceFailure>())
                {
                    return Err(ConversionError::InvalidData(run.race_failure(&mut state, e.0.to_string())));
                }
                Ok(())
            }
            Pass::F => {
                terminals_after(world, run, cands, "post_translate")?;
                for c in cands.iter().filter(|c| c.live()) {
                    if let Some(event) = c.note::<CreatureRaceEvent>()
                        && let Err(e) = race::validate_crea_derived_npc_race(world, c, event, |k| target_race(world, k))
                    {
                        let mut state = run.gates.lock().unwrap();
                        return Err(ConversionError::InvalidData(run.race_failure(&mut state, e.to_string())));
                    }
                }
                Ok(())
            }
            Pass::E => {
                terminals_after(world, run, cands, "target_write")?;
                let mut state = run.gates.lock().unwrap();
                for c in cands {
                    if matches!(c.disposition, Disposition::Translated | Disposition::VanillaRemapped) && run.admissions.contains_key(&c.source) {
                        state.terminals.insert(c.source);
                    }
                    state.deferred_scripting.extend(c.deferred.iter().filter(|(_, k)| *k == Deferred::FnvLegacyScripting).map(|(k, _)| *k));
                }
                Ok(())
            }
        }
    })
}

/// The end of the run: every admission reached a terminal, then the race coverage gate. `Ok` is the coverage log line
/// (`legacy_creature_race_coverage:{json}`).
pub fn finish(world: &World) -> Result<String, ConversionError> {
    finish_with(world, &run_of(world))
}

pub fn finish_with(world: &World, run: &LegacyRun) -> Result<String, ConversionError> {
    let state = run.gates.lock().unwrap();
    let mut missing: Vec<&Admission> = run
        .admissions
        .values()
        .filter(|a| !state.terminals.contains(&a.key) && !(run.deferred_script_dependency(world, a.key, &a.sig) && state.deferred_scripting.contains(&a.key)))
        .collect();
    missing.sort_by_key(|a| (String::from_utf8_lossy(&a.sig).into_owned(), a.key.local));
    if let Some(a) = missing.first() {
        return Err((run.failure(a.key, &a.sig, "missing_from_translation_enumeration")).into());
    }
    let report = serde_json::to_string(&state.coverage).map_err(|e| ConversionError::context(format!("creature coverage JSON: {e}"), e))?;
    if run.fail_closed && !state.coverage.coverage_gate_passes() {
        return Err(ConversionError::InvalidData(format!("legacy_creature_race_coverage_gate_failed:{report}")));
    }
    Ok(format!("legacy_creature_race_coverage:{report}"))
}

#[cfg(test)]
#[path = "lane_c_tests.rs"]
mod tests;

//! FNV/FO3 `CREA` architecture and FO4 `RACE` donor policy. Classification uses the normalised asset architecture only. A
//! legacy `CREA.RNAM` is attack reach, never a `RACE` reference: it is always removed, and an audited donor is written in
//! its place.

use std::collections::BTreeMap;

use serde::Serialize;

use conv_core::plugin::{Plugin, Rec};
use conv_translate::driver::Cand;
use conv_translate::site::FormKey;
use conv_translate::world::World;

use super::fields::{edit, view, Entry, V};
use super::lane_a::{key, FO4_MASTER};
use super::Family;

const LEGACY_ACBS_SIZE: usize = 24;
const LEGACY_ACBS_TEMPLATE_FLAGS_OFFSET: usize = 22;
const TEMPLATE_USE_TRAITS: u8 = 0x01;
/// FO4 `HumanRace`: a template proxy's RNAM when its template chain reaches no audited donor. Use Traits
/// replaces it at load, but FO4 (and xEdit/the CK) still want a non-null race on every NPC_.
const TEMPLATE_PROXY_FALLBACK_RACE: u32 = 0x01_3746;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CreatureArchitecture {
    Deathclaw,
    Dog,
    Mirelurk,
    Molerat,
    Radscorpion,
    YaoGuai,
    FeralGhoul,
    Bloatfly,
    Cazador,
    Stingwing,
    Gecko,
    Nightstalker,
    Robot,
    Humanoid,
    Unknown,
}

impl CreatureArchitecture {
    pub fn label(self) -> &'static str {
        match self {
            Self::Deathclaw => "deathclaw",
            Self::Dog => "dog",
            Self::Mirelurk => "mirelurk",
            Self::Molerat => "molerat",
            Self::Radscorpion => "radscorpion",
            Self::YaoGuai => "yao_guai",
            Self::FeralGhoul => "feral_ghoul",
            Self::Bloatfly => "bloatfly",
            Self::Cazador => "cazador",
            Self::Stingwing => "stingwing",
            Self::Gecko => "gecko",
            Self::Nightstalker => "nightstalker",
            Self::Robot => "robot",
            Self::Humanoid => "humanoid",
            Self::Unknown => "unknown",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum UnsupportedCreatureReason {
    WrongRecordType,
    ConflictingArchitectureEvidence,
    HumanoidCreatureHasNoAuditedFo4RaceDonor,
    CazadorHasNoAuditedFo4RaceDonor,
    StingwingHasNoAuditedLegacyArchitecture,
    GeckoRetargetIsNotAnAuditedRaceDonor,
    NightstalkerRetargetIsNotAnAuditedRaceDonor,
    RobotRacePolicyNotAudited,
    UnknownArchitecture,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LegacyRnamPolicy {
    Absent,
    AttackReachMustDrop { raw: Vec<u8> },
}

#[derive(Debug, Clone)]
pub struct CreatureRaceEvidence<'a> {
    pub family: Family,
    pub source_plugin: &'a str,
    pub source_record_type: &'a str,
    pub model_path: Option<&'a str>,
    pub skeleton_path: Option<&'a str>,
    pub behavior_path: Option<&'a str>,
    pub legacy_rnam: Option<&'a [u8]>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CreatureRacePolicy {
    AuditedDonor { architecture: CreatureArchitecture, race: FormKey },
    TemplateProxy { template: FormKey, race: FormKey },
    Unsupported { architecture: CreatureArchitecture, reason: UnsupportedCreatureReason },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreatureRaceDecision {
    pub family: Family,
    pub source_plugin: String,
    pub normalized_model: Option<String>,
    pub normalized_skeleton: Option<String>,
    pub normalized_behavior: Option<String>,
    pub legacy_rnam: LegacyRnamPolicy,
    pub policy: CreatureRacePolicy,
}

impl CreatureRaceDecision {
    pub fn written_race(&self) -> Result<Option<FormKey>, UnsupportedCreatureReason> {
        match self.policy {
            CreatureRacePolicy::AuditedDonor { race, .. } | CreatureRacePolicy::TemplateProxy { race, .. } => Ok(Some(race)),
            CreatureRacePolicy::Unsupported { reason, .. } => Err(reason),
        }
    }

    pub fn architecture(&self) -> CreatureArchitecture {
        match self.policy {
            CreatureRacePolicy::AuditedDonor { architecture, .. } | CreatureRacePolicy::Unsupported { architecture, .. } => architecture,
            CreatureRacePolicy::TemplateProxy { .. } => CreatureArchitecture::Unknown,
        }
    }
}

#[derive(Debug, Clone)]
pub struct CreatureRaceEvent {
    pub decision: CreatureRaceDecision,
    pub source_form_id: u32,
    pub editor_id: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CreatureRaceGateDiagnostic {
    pub source_plugin: String,
    pub source_form_id: String,
    pub editor_id: Option<String>,
    pub model_path: Option<String>,
    pub skeleton_path: Option<String>,
    pub behavior_path: Option<String>,
    pub architecture: CreatureArchitecture,
    pub reason: UnsupportedCreatureReason,
    pub coverage_reason: String,
}

#[derive(Debug, Clone)]
pub struct CreatureRaceGateError {
    pub decision: CreatureRaceDecision,
    pub diagnostic: CreatureRaceGateDiagnostic,
}

impl std::fmt::Display for CreatureRaceGateError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let diagnostic = serde_json::to_string(&self.diagnostic).map_err(|_| std::fmt::Error)?;
        write!(f, "legacy_creature_race_gate:{diagnostic}")
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct CreatureRaceTargetValidationError {
    pub source_plugin: String,
    pub source_form_id: String,
    pub editor_id: Option<String>,
    pub model_path: Option<String>,
    pub skeleton_path: Option<String>,
    pub behavior_path: Option<String>,
    pub reason: String,
    pub coverage_reason: String,
}

impl std::fmt::Display for CreatureRaceTargetValidationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let diagnostic = serde_json::to_string(self).map_err(|_| std::fmt::Error)?;
        write!(f, "legacy_creature_race_target_validation:{diagnostic}")
    }
}

pub fn classify_legacy_creature_race(world: &World, evidence: &CreatureRaceEvidence<'_>) -> CreatureRaceDecision {
    let normalized_model = evidence.model_path.map(normalize_asset_path);
    let normalized_skeleton = evidence.skeleton_path.map(normalize_asset_path);
    let normalized_behavior = evidence.behavior_path.map(normalize_asset_path);
    let legacy_rnam = match evidence.legacy_rnam {
        Some(bytes) => LegacyRnamPolicy::AttackReachMustDrop { raw: bytes.to_vec() },
        None => LegacyRnamPolicy::Absent,
    };
    let policy = if evidence.source_record_type != "CREA" {
        CreatureRacePolicy::Unsupported { architecture: CreatureArchitecture::Unknown, reason: UnsupportedCreatureReason::WrongRecordType }
    } else {
        let architectures: Vec<CreatureArchitecture> =
            [normalized_model.as_deref(), normalized_skeleton.as_deref(), normalized_behavior.as_deref()].into_iter().flatten().filter_map(architecture_from_path).collect();
        let architecture = architectures.first().copied().unwrap_or(CreatureArchitecture::Unknown);
        if architectures.iter().any(|a| *a != architecture) {
            CreatureRacePolicy::Unsupported { architecture, reason: UnsupportedCreatureReason::ConflictingArchitectureEvidence }
        } else {
            policy_for_architecture(world, architecture)
        }
    };
    CreatureRaceDecision {
        family: evidence.family,
        source_plugin: evidence.source_plugin.to_owned(),
        normalized_model,
        normalized_skeleton,
        normalized_behavior,
        legacy_rnam,
        policy,
    }
}

/// The admit-time policy on a decoded `CREA`: drop `RNAM`, write the audited donor, or fail.
/// `Ok(None)` for every other record.
pub fn apply_legacy_creature_race_policy(world: &World, family: Family, c: &mut Cand) -> Result<Option<CreatureRaceEvent>, CreatureRaceGateError> {
    if c.rec.sig != *b"CREA" {
        return Ok(None);
    }
    let source_plugin = world.names.name(c.source.plugin).to_owned();
    let entries = view(c);
    let editor_id = entries.iter().find(|e| e.is(b"EDID")).map(|e| conv_translate::default::zstring(&e.data));
    let model_path = first_asset_path(&entries, |sig, path| sig == b"MODL" && path.to_ascii_lowercase().ends_with(".nif"));
    let skeleton_path = first_asset_path(&entries, |_, path| path.to_ascii_lowercase().contains("skeleton"));
    let behavior_path = first_asset_path(&entries, |_, path| {
        let lower = path.to_ascii_lowercase();
        lower.ends_with(".hkx") || lower.contains("behavior")
    });
    let legacy_rnam = entries.iter().find(|e| e.is(b"RNAM")).map(legacy_rnam_bytes);
    edit(c, |e| e.retain(|e| !e.is(b"RNAM")));

    let evidence = CreatureRaceEvidence {
        family,
        source_plugin: &source_plugin,
        source_record_type: "CREA",
        model_path: model_path.as_deref(),
        skeleton_path: skeleton_path.as_deref(),
        behavior_path: behavior_path.as_deref(),
        legacy_rnam: legacy_rnam.as_deref(),
    };
    let mut decision = classify_legacy_creature_race(world, &evidence);
    if model_path.is_none()
        && skeleton_path.is_none()
        && behavior_path.is_none()
        && let Some(template) = exact_non_null_form_key(&entries, b"TPLT")
    {
        let race = template_race(world, template, &mut Vec::new()).unwrap_or_else(|| key(world, FO4_MASTER, TEMPLATE_PROXY_FALLBACK_RACE));
        decision.policy = CreatureRacePolicy::TemplateProxy { template, race };
    }
    let event = CreatureRaceEvent { decision: decision.clone(), source_form_id: c.source.local, editor_id: editor_id.clone() };
    match decision.policy.clone() {
        CreatureRacePolicy::AuditedDonor { race, .. } => {
            edit(c, |e| e.push(Entry::fk(b"RNAM", race)));
            Ok(Some(event))
        }
        CreatureRacePolicy::TemplateProxy { race, .. } => {
            // FO4 takes an NPC_'s race from its template only under Use Traits; without it the race stays
            // null and `TESNPC::CopyFromTemplateForms` dereferences it at load. The RNAM is what vanilla
            // templated NPC_s carry beside Use Traits: the template's race.
            edit(c, |e| {
                if let Some(acbs) = e.iter_mut().find(|e| e.is(b"ACBS") && e.data.len() == LEGACY_ACBS_SIZE) {
                    acbs.data[LEGACY_ACBS_TEMPLATE_FLAGS_OFFSET] |= TEMPLATE_USE_TRAITS;
                }
                e.push(Entry::fk(b"RNAM", race));
            });
            Ok(Some(event))
        }
        CreatureRacePolicy::Unsupported { architecture, reason } => Err(CreatureRaceGateError {
            decision,
            diagnostic: CreatureRaceGateDiagnostic {
                source_plugin,
                source_form_id: format!("{:06X}", c.source.local),
                editor_id,
                model_path,
                skeleton_path,
                behavior_path,
                architecture,
                reason,
                coverage_reason: format!("unsupported_or_unresolved_architecture:{}", architecture.label()),
            },
        }),
    }
}

/// The post-F check of a `CREA`-derived record: an `NPC_` with exactly one non-null `RNAM` that is a
/// target `RACE` (a template proxy also has exactly one non-null `TPLT`).
pub fn validate_crea_derived_npc_race(world: &World, c: &Cand, event: &CreatureRaceEvent, resolves_to_race: impl Fn(FormKey) -> bool) -> Result<(), CreatureRaceTargetValidationError> {
    let error = |reason: String| CreatureRaceTargetValidationError {
        source_plugin: event.decision.source_plugin.clone(),
        source_form_id: format!("{:06X}", event.source_form_id),
        editor_id: event.editor_id.clone(),
        model_path: event.decision.normalized_model.clone(),
        skeleton_path: event.decision.normalized_skeleton.clone(),
        behavior_path: event.decision.normalized_behavior.clone(),
        reason,
        coverage_reason: "target_rnam_signature_validation_failed".to_owned(),
    };
    if c.rec.sig != *b"NPC_" {
        return Err(error(format!("CREA-derived target signature is {}, expected NPC_", String::from_utf8_lossy(&c.rec.sig))));
    }
    let entries = view(c);
    if let CreatureRacePolicy::TemplateProxy { .. } = &event.decision.policy {
        let tplt: Vec<&Entry> = entries.iter().filter(|e| e.is(b"TPLT")).collect();
        if tplt.len() != 1 {
            return Err(error(format!("CREA-derived template NPC_ has {} TPLT fields, expected exactly one", tplt.len())));
        }
        let Some(template) = tplt[0].fk_key() else {
            return Err(error("CREA-derived template NPC_.TPLT is not a typed FormKey".to_owned()));
        };
        if template.local == 0 {
            return Err(error("CREA-derived template NPC_.TPLT is null".to_owned()));
        }
    }
    let rnam: Vec<&Entry> = entries.iter().filter(|e| e.is(b"RNAM")).collect();
    if rnam.len() != 1 {
        return Err(error(format!("CREA-derived NPC_ has {} RNAM fields, expected exactly one", rnam.len())));
    }
    let Some(race) = rnam[0].fk_key() else {
        return Err(error("CREA-derived NPC_.RNAM is not a typed FormKey".to_owned()));
    };
    if race.local == 0 {
        return Err(error("CREA-derived NPC_.RNAM is null".to_owned()));
    }
    if !resolves_to_race(race) {
        return Err(error(format!("CREA-derived NPC_.RNAM {:06X}@{} does not resolve to RACE", race.local, world.names.name(race.plugin))));
    }
    Ok(())
}

/// The audited donor race a creature template resolves to: a modelled `CREA` by its architecture, a
/// modelless one through its own `TPLT`, a leveled list through its first entry that resolves.
fn template_race(world: &World, template: FormKey, visited: &mut Vec<FormKey>) -> Option<FormKey> {
    if visited.contains(&template) {
        return None;
    }
    visited.push(template);
    let (plugin, rec) = read_source(world, template)?;
    let form_at = |data: &[u8], at: usize| -> Option<FormKey> {
        let raw = u32::from_le_bytes(data.get(at..at + 4)?.try_into().ok()?);
        let name = plugin.masters.get((raw >> 24) as usize).unwrap_or(&plugin.name);
        let local = raw & 0x00FF_FFFF;
        (local != 0).then_some(FormKey { plugin: world.names.get(name)?, local })
    };
    match &rec.sig {
        b"CREA" => match rec.first(b"MODL") {
            Some(model) => match policy_for_architecture(world, architecture_from_path(&normalize_asset_path(&conv_translate::default::zstring(model)))?) {
                CreatureRacePolicy::AuditedDonor { race, .. } => Some(race),
                _ => None,
            },
            None => template_race(world, form_at(rec.first(b"TPLT")?, 0)?, visited),
        },
        // LVLO: level u16, pad u16, the entry's FormID, count.
        b"LVLC" | b"LVLN" => rec.subs.iter().filter(|s| s.sig == *b"LVLO").filter_map(|s| form_at(&s.data, 4)).find_map(|entry| template_race(world, entry, visited)),
        _ => None,
    }
}

fn read_source(world: &World, key: FormKey) -> Option<(&Plugin, Rec)> {
    let name = world.names.name(key.plugin);
    std::iter::once(&*world.source).chain(world.source_masters.iter().map(|p| &**p)).find_map(|p| {
        let index = if p.name.eq_ignore_ascii_case(name) { p.own_index() } else { p.masters.iter().position(|m| m.eq_ignore_ascii_case(name))? as u32 };
        p.read((index << 24) | key.local).map(|r| (p, r))
    })
}

fn exact_non_null_form_key(entries: &[Entry], sig: &[u8; 4]) -> Option<FormKey> {
    let values: Vec<FormKey> = entries.iter().filter(|e| e.is(sig)).filter_map(|e| e.fk_key()).filter(|k| k.local != 0).collect();
    match values.as_slice() {
        [value] => Some(*value),
        _ => None,
    }
}

fn legacy_rnam_bytes(e: &Entry) -> Vec<u8> {
    match e.v() {
        V::Bytes(b) => b.to_vec(),
        V::Uint(v) => vec![v as u8],
        V::Int(v) => vec![v as u8],
        V::Fk(k) => k.local.to_le_bytes().to_vec(),
        _ => Vec::new(),
    }
}

fn first_asset_path(entries: &[Entry], predicate: impl Fn(&[u8; 4], &str) -> bool) -> Option<String> {
    for e in entries {
        if let Some(path) = e.text() {
            if predicate(&e.sig, &path) {
                return Some(path);
            }
        } else if let Some(bytes) = e.raw() {
            for raw in bytes.split(|b| *b == 0).filter(|r| !r.is_empty()) {
                let path = String::from_utf8_lossy(raw);
                if predicate(&e.sig, &path) {
                    return Some(path.into_owned());
                }
            }
        }
    }
    None
}

fn policy_for_architecture(world: &World, architecture: CreatureArchitecture) -> CreatureRacePolicy {
    let donor = match architecture {
        CreatureArchitecture::Deathclaw => Some(0x01_DB4A),
        CreatureArchitecture::Dog => Some(0x01_D698),
        CreatureArchitecture::Mirelurk => Some(0x02_3FFC),
        CreatureArchitecture::Molerat => Some(0x01_D810),
        CreatureArchitecture::Radscorpion => Some(0x06_36AB),
        CreatureArchitecture::YaoGuai => Some(0x0A_0F2F),
        CreatureArchitecture::FeralGhoul => Some(0x06_B4EC),
        CreatureArchitecture::Bloatfly => Some(0x02_9463),
        _ => None,
    };
    if let Some(local) = donor {
        return CreatureRacePolicy::AuditedDonor { architecture, race: key(world, FO4_MASTER, local) };
    }
    let reason = match architecture {
        CreatureArchitecture::Humanoid => UnsupportedCreatureReason::HumanoidCreatureHasNoAuditedFo4RaceDonor,
        CreatureArchitecture::Cazador => UnsupportedCreatureReason::CazadorHasNoAuditedFo4RaceDonor,
        CreatureArchitecture::Stingwing => UnsupportedCreatureReason::StingwingHasNoAuditedLegacyArchitecture,
        CreatureArchitecture::Gecko => UnsupportedCreatureReason::GeckoRetargetIsNotAnAuditedRaceDonor,
        CreatureArchitecture::Nightstalker => UnsupportedCreatureReason::NightstalkerRetargetIsNotAnAuditedRaceDonor,
        CreatureArchitecture::Robot => UnsupportedCreatureReason::RobotRacePolicyNotAudited,
        _ => UnsupportedCreatureReason::UnknownArchitecture,
    };
    CreatureRacePolicy::Unsupported { architecture, reason }
}

fn normalize_asset_path(path: &str) -> String {
    path.trim()
        .replace('\\', "/")
        .split('/')
        .filter(|part| !part.is_empty() && !part.eq_ignore_ascii_case("meshes"))
        .map(str::to_ascii_lowercase)
        .collect::<Vec<_>>()
        .join("/")
}

fn architecture_from_path(path: &str) -> Option<CreatureArchitecture> {
    let parts: Vec<&str> = path.split('/').collect();
    let has = |names: &[&str]| parts.iter().any(|part| names.contains(part));
    Some(if has(&["cazador"]) {
        CreatureArchitecture::Cazador
    } else if has(&["stingwing"]) {
        CreatureArchitecture::Stingwing
    } else if has(&["gecko", "younggecko", "goldengecko", "firegecko", "geckopowder"]) {
        CreatureArchitecture::Gecko
    } else if has(&["nightstalker"]) {
        CreatureArchitecture::Nightstalker
    } else if has(&["misterhandy", "mistergutsy", "securitron", "robobrain", "protectron"]) {
        CreatureArchitecture::Robot
    } else if has(&["deathclaw"]) {
        CreatureArchitecture::Deathclaw
    } else if has(&["dog", "dogmeat"]) {
        CreatureArchitecture::Dog
    } else if has(&["mirelurk"]) {
        CreatureArchitecture::Mirelurk
    } else if has(&["molerat"]) {
        CreatureArchitecture::Molerat
    } else if has(&["radscorpion", "radscorpionalbino"]) {
        CreatureArchitecture::Radscorpion
    } else if has(&["yaoguai", "yao_guai"]) {
        CreatureArchitecture::YaoGuai
    } else if has(&["feralghoul", "feral_ghoul"]) {
        CreatureArchitecture::FeralGhoul
    } else if has(&["bloatfly"]) {
        CreatureArchitecture::Bloatfly
    } else if has(&["characters", "characterassets", "_male", "_female"]) {
        CreatureArchitecture::Humanoid
    } else {
        return None;
    })
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct CreatureRaceCoverageReport {
    pub candidates: usize,
    pub audited_donors: usize,
    pub template_proxies: usize,
    pub humanoid_no_ops: usize,
    pub explicit_unsupported: usize,
    pub unresolved_architecture: usize,
    pub wrong_record_type: usize,
    pub donor_on_wrong_record_type: usize,
    pub by_architecture: BTreeMap<String, usize>,
    pub by_model: BTreeMap<String, usize>,
    pub by_plugin: BTreeMap<String, usize>,
}

impl CreatureRaceCoverageReport {
    pub fn coverage_gate_passes(&self) -> bool {
        self.wrong_record_type == 0
            && self.donor_on_wrong_record_type == 0
            && self.unresolved_architecture == 0
            && self.explicit_unsupported == 0
    }

    pub fn observe_decision(&mut self, decision: &CreatureRaceDecision, source_record_type: &str) {
        self.candidates += 1;
        *self.by_architecture.entry(decision.architecture().label().to_owned()).or_default() += 1;
        *self.by_model.entry(decision.normalized_model.clone().unwrap_or_else(|| "<none>".to_owned())).or_default() += 1;
        *self.by_plugin.entry(decision.source_plugin.clone()).or_default() += 1;
        match &decision.policy {
            CreatureRacePolicy::AuditedDonor { .. } => {
                self.audited_donors += 1;
                if source_record_type != "CREA" {
                    self.donor_on_wrong_record_type += 1;
                }
            }
            CreatureRacePolicy::TemplateProxy { .. } => self.template_proxies += 1,
            CreatureRacePolicy::Unsupported { reason, .. } => {
                self.explicit_unsupported += 1;
                match reason {
                    UnsupportedCreatureReason::WrongRecordType => self.wrong_record_type += 1,
                    UnsupportedCreatureReason::UnknownArchitecture | UnsupportedCreatureReason::ConflictingArchitectureEvidence => self.unresolved_architecture += 1,
                    _ => {}
                }
            }
        }
    }
}

//! The dependency-registry builder: the winners, each `CREA`'s breadth-first closure over followed references, every
//! visited record's lowering readiness and degradations, and the ammo-effect owner folds.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::OnceLock;

use conv_translate::default::{hand, Kind};
use conv_translate::driver::Cand;
use conv_translate::site::{FormKey, SiteKind};
use conv_translate::world::World;
use rayon::prelude::*;

use super::catalog::{CreatureProvenance, LegacyCreatureGame, LegacyRecordSource, StableFormKey};
use super::classify::{self as cl, AmmoEffectChannel, AmmoEffectOperation};
use super::dependencies::*;
use crate::translate::fields::{view, Entry};
use crate::translate::{idles, items, lane_a, packages, Family};

pub const REQUIRED_RUNTIME_DEPENDENCY_SIGNATURES: &[&str] = &[
    "CREA", "LVLC", "PACK", "CSTY", "SPEL", "MGEF", "ENCH", "ALCH", "AMEF", "WEAP", "PROJ", "AMMO", "ARMO", "CLOT", "ARMA", "BPTD", "BOOK", "CCRD", "CHIP", "CMNY", "IDLE", "IDLM", "ANIO", "FACT", "EYES", "HAIR", "HDPT",
    "IMOD", "KEYM", "LVLI", "LVSP", "MISC", "MSTT", "NOTE", "NPC_", "SCPT", "STAT", "EFSH", "LIGH", "SOUN", "SNDR", "IMAD", "IMGS", "IPCT", "IPDS", "EXPL", "DEBR", "AVIF", "GLOB", "FLST", "KYWD", "TXST", "RGDL", "GMST", "SLGM", "SGST", "APPA",
];

/// Every signature the planner resolves references against; those outside
/// [`REQUIRED_RUNTIME_DEPENDENCY_SIGNATURES`] are read as empty records (signature and key only).
pub const SOURCE_RECORD_RESOLUTION_SIGNATURES: &[&str] = &[
    "ACHR", "ACRE", "ACTI", "ADDN", "ALCH", "ALOC", "AMEF", "AMMO", "ANIO", "APPA", "ARMA", "ARMO", "ASPC", "AVIF", "BOOK", "BPTD", "CAMS", "CCRD", "CDCK", "CELL", "CHAL", "CHIP", "CLAS", "CLMT", "CLOT", "CMNY", "CONT", "CPTH",
    "CREA", "CSNO", "CSTY", "DEBR", "DEHY", "DIAL", "DOBJ", "DOOR", "ECZN", "EFSH", "ENCH", "EXPL", "EYES", "FACT", "FLOR", "FLST", "FURN", "GLOB", "GMST", "GRAS", "HAIR", "HDPT", "HUNG", "IDLE", "IDLM", "IMAD",
    "IMGS", "IMOD", "INGR", "IPCT", "IPDS", "KEYM", "KYWD", "LAND", "LGTM", "LIGH", "LSCR", "LSCT", "LVLC", "LVLI", "LVLN", "LVSP", "MESG", "MGEF", "MICN", "MISC", "MSET", "MSTT", "MUSC", "NAVI", "NAVM", "NOTE",
    "NPC_", "PACK", "PARW", "PBAR", "PBEA", "PCON", "PERK", "PGRE", "PHZD", "PMIS", "PROJ", "PWAT", "QUST", "RACE", "RADS", "RCCT", "RCPE", "REFR", "REGN", "REPU", "RGDL", "SCOL", "SCPT", "SGST", "SLGM", "SLPD", "SNDR", "SOUN",
    "SPEL", "STAT", "TACT", "TERM", "TREE", "TXST", "VTYP", "WATR", "WEAP", "WRLD", "WTHR",
];

fn strictly_sorted_unique<'a, T: Ord + 'a>(values: impl IntoIterator<Item = &'a T>) -> bool {
    let mut previous = None;
    for value in values {
        if previous.is_some_and(|p| p >= value) {
            return false;
        }
        previous = Some(value);
    }
    true
}

fn is_indexed_locator(locator: &str, sig: &str) -> bool {
    locator.strip_prefix(&format!("{sig}[")).and_then(|i| i.strip_suffix(']')).is_some_and(|i| !i.is_empty() && i.bytes().all(|b| b.is_ascii_digit()))
}

fn is_legacy_player_ref(target: &StableFormKey) -> bool {
    target.local == 0x14 && matches!(target.plugin.as_str(), "FalloutNV.esm" | "Fallout3.esm")
}

fn is_legacy_player_intrinsic_locator(locator: &str) -> bool {
    is_indexed_locator(locator, "SCRO")
        || [("condition_comparison_global", 4usize), ("condition_parameter_1", 12), ("condition_parameter_2", 16), ("condition_run_on_reference", 24)]
            .iter()
            .any(|(field, off)| locator.strip_suffix(&format!(".{field}@{off}")).is_some_and(|p| is_indexed_locator(p, "CTDA") || is_indexed_locator(p, "CTDT")))
}

impl FnvFo3CreatureDependencyRegistry {
    pub fn canonical_json(&self) -> Result<String, CreatureDependencyError> {
        self.validate()?;
        serde_json::to_string(self).map_err(|e| CreatureDependencyError::Serialization(e.to_string()))
    }

    pub fn validate(&self) -> Result<(), CreatureDependencyError> {
        self.validate_structure()?;
        let actual = self.compute_content_hash()?;
        if self.content_hash_blake3 != actual {
            return Err(CreatureDependencyError::HashMismatch { expected: self.content_hash_blake3.clone(), actual });
        }
        Ok(())
    }

    fn validate_structure(&self) -> Result<(), CreatureDependencyError> {
        let invalid = |d: String| Err(CreatureDependencyError::InvalidRegistry(d));
        if self.schema_version != FNV_FO3_CREATURE_DEPENDENCY_SCHEMA_VERSION {
            return invalid("unsupported schema version".into());
        }
        if !strictly_sorted_unique(self.candidates.iter().map(|c| &c.source)) {
            return invalid("candidate order is not canonical and unique".into());
        }
        if !strictly_sorted_unique(self.records.iter().map(|r| &r.source)) {
            return invalid("record order is not canonical and unique".into());
        }
        if self.winning_creatures != self.candidates.len()
            || self.ready_candidates + self.blocked_candidates != self.winning_creatures
            || self.ready_candidates != self.candidates.iter().filter(|c| c.blockers.is_empty()).count()
        {
            return invalid("candidate accounting drifted".into());
        }
        let records = self.records.iter().map(|r| (&r.source, r)).collect::<BTreeMap<_, _>>();
        for c in &self.candidates {
            if !strictly_sorted_unique(c.dependency_seed_form_keys.iter())
                || !strictly_sorted_unique(c.closure_form_keys.iter())
                || !strictly_sorted_unique(c.ammo_effect_folds.iter())
                || !strictly_sorted_unique(c.blockers.iter())
                || c.closure_form_keys.iter().any(|s| !records.contains_key(s))
            {
                return invalid(format!("candidate {} has noncanonical or unresolved closure evidence", c.source));
            }
            for fold in &c.ammo_effect_folds {
                let valid = c.closure_form_keys.contains(&fold.source_effect)
                    && c.closure_form_keys.contains(&fold.source_ammo)
                    && c.closure_form_keys.contains(&fold.consuming_weapon)
                    && records.get(&fold.source_effect).is_some_and(|r| r.signature == "AMEF" && matches!(r.lowering, PairRecordLoweringDisposition::Consumed { .. }))
                    && records.get(&fold.source_ammo).is_some_and(|r| r.signature == "AMMO")
                    && records.get(&fold.consuming_weapon).is_some_and(|r| r.signature == "WEAP")
                    && is_indexed_locator(&fold.rcil_locator, "RCIL")
                    && is_indexed_locator(&fold.ammo_locator, "NAM0");
                if !valid {
                    return invalid(format!("candidate {} has an invalid ammo-effect owner fold", c.source));
                }
            }
        }
        for r in &self.records {
            if !strictly_sorted_unique(r.references.iter().map(|e| &e.target)) {
                return invalid(format!("record {} reference order is not canonical and unique", r.source));
            }
            if r.references.iter().any(|e| e.source_locators.is_empty() || !strictly_sorted_unique(e.source_locators.iter())) {
                return invalid(format!("record {} has missing or noncanonical reference locators", r.source));
            }
            if r.references.iter().any(|e| {
                matches!(&e.resolution, DependencyReferenceResolution::TargetIntrinsic { signature, mapped_target }
                    if !(signature == "retargeted" && mapped_target.plugin != e.target.plugin)
                    && (!is_legacy_player_ref(&e.target)
                        || !e.source_locators.iter().all(|l| is_legacy_player_intrinsic_locator(l))
                        || signature != "REFR"
                        || mapped_target.plugin != "Fallout4.esm"
                        || mapped_target.local != 0x14))
            }) {
                return invalid(format!("record {} has invalid target-intrinsic reference evidence", r.source));
            }
            match &r.lowering {
                PairRecordLoweringDisposition::Ready { mechanism } | PairRecordLoweringDisposition::Consumed { mechanism } if mechanism.trim().is_empty() => {
                    return invalid(format!("record {} has an empty lowering mechanism", r.source));
                }
                PairRecordLoweringDisposition::Blocked { reason_codes } if reason_codes.is_empty() || !strictly_sorted_unique(reason_codes.iter()) => {
                    return invalid(format!("record {} has noncanonical lowering blockers", r.source));
                }
                _ => {}
            }
        }
        let canonical = self.content_hash_blake3.len() == 64 && self.content_hash_blake3.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
        if !canonical {
            return invalid("content hash is not lowercase BLAKE3".into());
        }
        Ok(())
    }

    fn compute_content_hash(&self) -> Result<String, CreatureDependencyError> {
        let mut unhashed = self.clone();
        unhashed.content_hash_blake3.clear();
        let bytes = serde_json::to_vec(&unhashed).map_err(|e| CreatureDependencyError::Serialization(e.to_string()))?;
        Ok(blake3::hash(&bytes).to_hex().to_string())
    }
}

struct Winner<'a> {
    record: &'a Cand,
    provenance: CreatureProvenance,
    entries: Vec<Entry>,
    eid: Option<String>,
}

impl Winner<'_> {
    fn sig(&self) -> &[u8; 4] {
        &self.record.source_sig
    }

    fn sig_str(&self) -> String {
        String::from_utf8_lossy(self.sig()).into_owned()
    }

    fn family(&self) -> Family {
        match self.provenance.game {
            LegacyCreatureGame::Fnv => Family::Fnv,
            LegacyCreatureGame::Fo3 => Family::Fo3,
            LegacyCreatureGame::Oblivion => Family::Oblivion,
        }
    }

    fn model_is_kf(&self) -> bool {
        self.entries.iter().any(|e| e.is(b"MODL") && cl::is_string(e) && e.text().is_some_and(|p| p.to_ascii_lowercase().ends_with(".kf")))
    }
}

struct Ctx<'w, 'a> {
    world: &'w World,
    keys: Vec<StableFormKey>,
    winners: Vec<Winner<'a>>,
    index: BTreeMap<StableFormKey, usize>,
    idles_by_eid: BTreeMap<(LegacyCreatureGame, String), Vec<usize>>,
    load_orders: BTreeSet<(LegacyCreatureGame, String)>,
    receipts: Vec<OnceLock<Result<RuntimeDependencyRecordReceipt, CreatureDependencyError>>>,
}

/// A creature slot that converts without its target when no converted plugin carries it: an audio template
/// (the creature keeps its family's sounds; the base run nulls the same CSCR) or a script (omitted with a receipt).
fn unconverted_master_slot(w: &Winner<'_>, locators: &BTreeSet<String>) -> Option<&'static str> {
    if w.sig() != b"CREA" || locators.is_empty() {
        return None;
    }
    if locators.iter().all(|l| l.starts_with("CSCR[")) {
        Some("CREA")
    } else if locators.iter().all(|l| l.starts_with("SCRI[")) {
        Some("SCPT")
    } else {
        None
    }
}

type CandidateResult = Result<(CreatureDependencyCandidateReceipt, Vec<(usize, RuntimeDependencyRecordReceipt)>), CreatureDependencyError>;

impl Ctx<'_, '_> {
    fn winner(&self, key: &StableFormKey) -> Option<&Winner<'_>> {
        self.index.get(key).map(|&i| &self.winners[i])
    }

    /// The seeded target of a record that lives in a converted master, not the source (FO3 on FNV.esm, a mod on its
    /// converted base). A seed onto null (the base has no converted counterpart) is no target.
    fn retargeted(&self, key: &StableFormKey) -> Option<FormKey> {
        key.key(self.world).and_then(|raw| self.world.mapper.get(&raw)).copied().filter(|mapped| mapped.local != 0)
    }

    fn has_load_order(&self, w: &Winner<'_>) -> bool {
        self.load_orders.contains(&(w.provenance.game, w.provenance.source_plugin.clone()))
    }

    fn is_nellis_callback_quest(&self, w: &Winner<'_>) -> bool {
        if w.sig() != b"QUST" || self.world.names.name(w.record.source.plugin) != "FalloutNV.esm" {
            return false;
        }
        let expected = match w.record.source.local {
            0x0F_ED44 => "VFreeformNellis",
            0x10_83DE => "VNellisInfestation",
            _ => return false,
        };
        w.eid.as_deref().is_some_and(|e| e.eq_ignore_ascii_case(expected))
    }

    fn playidle_matches(&self, w: &Winner<'_>, name: &str) -> &[usize] {
        self.idles_by_eid.get(&(w.provenance.game, name.to_ascii_lowercase())).map_or(&[][..], Vec::as_slice)
    }

    /// `PlayIdle` names no source IDLE carries. The source engine looks the name up at run time, so it is a
    /// master's IDLE (a user mod on its converted base, which already converted it) or none, a no-op.
    fn unresolved_playidles(&self, w: &Winner<'_>) -> Vec<String> {
        if w.sig() != b"SCPT" {
            return Vec::new();
        }
        let names = cl::source_playidle_names(&w.entries).unwrap_or_default();
        names.into_iter().filter(|name| self.playidle_matches(w, name).is_empty()).collect()
    }

    fn is_runtime(&self, w: &Winner<'_>) -> bool {
        REQUIRED_RUNTIME_DEPENDENCY_SIGNATURES.contains(&w.sig_str().as_str()) || self.is_nellis_callback_quest(w)
    }

    fn receipt(&self, i: usize) -> Result<RuntimeDependencyRecordReceipt, CreatureDependencyError> {
        self.receipts[i].get_or_init(|| self.build_receipt(i)).clone()
    }

    fn build_receipt(&self, i: usize) -> Result<RuntimeDependencyRecordReceipt, CreatureDependencyError> {
        let w = &self.winners[i];
        let lowering = self.lowering(w);
        let omitted_spell = w.provenance.game == LegacyCreatureGame::Oblivion && matches!(w.sig(), b"SPEL" | b"LVSP");
        let references = if omitted_spell { Vec::new() } else { self.references(w)? };
        let mut degradations = self.degradations(&self.keys[i], w, &lowering);
        if omitted_spell {
            degradations.push(CreatureDegradationReceipt {
                code: "oblivion_creature_spells_omitted".into(),
                detail: format!("Creature spell {} requires Oblivion magic conversion; omitted from preview NPCs", self.keys[i]),
                policy_id: "oblivion_creature_preview_v1".into(),
                disposition: CreatureFallbackDisposition::Omitted,
                affected_source_keys: vec![self.keys[i].to_string()],
                source_signature: Some(w.sig_str()),
            });
        }
        for name in self.unresolved_playidles(w) {
            degradations.push(CreatureDegradationReceipt {
                code: "legacy_playidle_names_no_source_idle".into(),
                detail: format!("PlayIdle {name} in {} names no IDLE in the converted plugins; left to a master's IDLE or a no-op", self.keys[i]),
                policy_id: "fnv_fo3_playidle_runtime_lookup_v1".into(),
                disposition: CreatureFallbackDisposition::Omitted,
                affected_source_keys: vec![self.keys[i].to_string()],
                source_signature: Some(w.sig_str()),
            });
        }
        for reference in references.iter().filter(|r| self.index.get(&r.target).is_none()) {
            let DependencyReferenceResolution::OutOfRuntimeScope { signature } = &reference.resolution else { continue };
            let (code, policy, detail) = match signature.as_str() {
                "CREA" => ("legacy_creature_sound_template_unconverted", "fnv_fo3_creature_family_sounds_v1",
                    format!("{} takes its sounds from {}, which its converted base does not carry; the creature keeps its family's sounds", self.keys[i], reference.target)),
                "SCPT" => ("legacy_creature_script_unconverted", "fnv_fo3_creature_script_attach_or_omit_v1",
                    format!("{} runs {}, which its converted base does not carry; the creature converts without it", self.keys[i], reference.target)),
                _ => continue,
            };
            degradations.push(CreatureDegradationReceipt {
                code: code.into(),
                detail,
                policy_id: policy.into(),
                disposition: CreatureFallbackDisposition::Omitted,
                affected_source_keys: vec![self.keys[i].to_string(), reference.target.to_string()],
                source_signature: Some(signature.clone()),
            });
        }
        for reference in &references {
            if w.provenance.game != LegacyCreatureGame::Oblivion || w.sig() != b"CREA"
                || !reference.source_locators.iter().any(|locator| locator.starts_with("CNTO["))
            {
                continue;
            }
            let DependencyReferenceResolution::OutOfRuntimeScope { signature } = &reference.resolution else { continue };
            let (code, detail) = match signature.as_str() {
                "INGR" => ("oblivion_ingredient_loot_omitted", format!("Creature inventory omits ingredient {} until the ingredient conversion is supported", reference.target)),
                "BOOK" => ("oblivion_scroll_loot_omitted", format!("Creature inventory omits scroll {}, which converts to a consumable", reference.target)),
                _ => continue,
            };
            degradations.push(CreatureDegradationReceipt {
                code: code.into(),
                detail,
                policy_id: "oblivion_creature_preview_v1".into(),
                disposition: CreatureFallbackDisposition::Omitted,
                affected_source_keys: vec![reference.target.to_string()],
                source_signature: Some(signature.clone()),
            });
        }
        degradations.sort();
        degradations.dedup();
        Ok(RuntimeDependencyRecordReceipt {
            source: self.keys[i].clone(),
            signature: w.sig_str(),
            provenance: w.provenance.clone(),
            degradations,
            lowering,
            references,
        })
    }

    fn references(&self, w: &Winner<'_>) -> Result<Vec<DependencyReferenceReceipt>, CreatureDependencyError> {
        let world = self.world;
        let mut occurrences: Vec<(FormKey, String)> = Vec::new();
        if w.sig() == b"SCPT" {
            let names = cl::source_playidle_names(&w.entries).map_err(|error| CreatureDependencyError::InvalidRegistry(error.to_string()))?;
            for name in names {
                match self.playidle_matches(w, &name) {
                    [] => {}
                    [idle] => occurrences.push((self.winners[*idle].record.source, format!("SCDA.PlayIdle({name})"))),
                    _ => return Err(CreatureDependencyError::InvalidRegistry(format!("source PlayIdle {name} resolves to more than one IDLE"))),
                }
            }
        }
        let nellis = self.is_nellis_callback_quest(w);
        let mut occurrence = BTreeMap::<[u8; 4], usize>::new();
        for e in &w.entries {
            let index = occurrence.entry(e.sig).or_default();
            let locator = format!("{}[{}]", String::from_utf8_lossy(&e.sig), *index);
            *index += 1;
            if nellis && e.sig != *b"SCRI" {
                continue;
            }
            if w.sig() == b"WEAP" && matches!(&e.sig, b"REPL" | b"BIPL" | b"WNAM") {
                continue;
            }
            form_keys_of(world, w.sig(), e, &locator, &mut occurrences);
        }
        let embedded = self.has_load_order(w);
        if w.sig() == b"CREA" && embedded {
            let mut indices = BTreeMap::<[u8; 4], usize>::new();
            for e in w.entries.iter().filter(|e| matches!(&e.sig, b"CNTO" | b"SNAM")) {
                let index = indices.entry(e.sig).or_default();
                if let Some(b) = e.raw().filter(|b| b.len() == 8)
                    && let Some(key) = lane_a::raw_key(world, u32::from_le_bytes(b[..4].try_into().unwrap()))
                {
                    let member = if e.sig == *b"CNTO" { "item" } else { "faction" };
                    occurrences.push((key, format!("{}[{}].{member}@0", String::from_utf8_lossy(&e.sig), *index)));
                }
                *index += 1;
            }
        }
        if embedded {
            let extra = match w.sig() {
                b"AMMO" if w.provenance.game == LegacyCreatureGame::Fnv => cl::ammo_refs(world, &w.entries).ok(),
                b"LVLI" => cl::leveled_item_refs(world, &w.entries).ok(),
                b"IPDS" => cl::ipds_refs(world, &w.entries).ok(),
                b"BPTD" => cl::body_part_refs(world, &w.entries).ok(),
                b"EXPL" => cl::explosion_refs(world, &w.entries).ok(),
                b"FACT" => cl::faction_refs(world, &w.entries).ok(),
                b"IDLE" => idles::legacy_idle_embedded_references(world, w.record, w.family()).ok(),
                b"PACK" => packages::classify_generic_legacy_package(world, w.record, w.family()).ok().and_then(|()| cl::package_refs(world, &w.entries, w.family()).ok()),
                _ => None,
            };
            occurrences.extend(extra.into_iter().flatten());
        }
        let mut targets = BTreeMap::<StableFormKey, BTreeSet<String>>::new();
        for (target, locator) in occurrences {
            if target == w.record.source {
                continue;
            }
            targets.entry(StableFormKey::of(world, target)).or_default().insert(locator);
        }
        Ok(targets
            .into_iter()
            .map(|(target, locators)| {
                let resolution = if is_legacy_player_ref(&target) && locators.iter().all(|l| is_legacy_player_intrinsic_locator(l)) {
                    DependencyReferenceResolution::TargetIntrinsic { signature: "REFR".into(), mapped_target: StableFormKey { plugin: "Fallout4.esm".into(), local: 0x14 } }
                } else {
                    match self.winner(&target) {
                        None => match self.retargeted(&target) {
                            Some(mapped) => DependencyReferenceResolution::TargetIntrinsic {
                                signature: "retargeted".into(),
                                mapped_target: StableFormKey::of(self.world, mapped),
                            },
                            None => match unconverted_master_slot(w, &locators) {
                                Some(signature) => DependencyReferenceResolution::OutOfRuntimeScope { signature: signature.into() },
                                None => DependencyReferenceResolution::MissingSourceRecord,
                            },
                        },
                        // The bridge sound catalog follows CSCR; it does not inherit the donor's inventory or spells.
                        Some(t) if w.provenance.game == LegacyCreatureGame::Oblivion && w.sig() == b"CREA" && t.sig() == b"CREA"
                            && locators.iter().all(|locator| locator.starts_with("CSCR[")) =>
                            DependencyReferenceResolution::OutOfRuntimeScope { signature: t.sig_str() },
                        // Script object properties belong to the whole-world script pass; only PlayIdle needs creature assets.
                        Some(t) if w.provenance.game == LegacyCreatureGame::Oblivion && w.sig() == b"SCPT" && t.sig() != b"IDLE" =>
                            DependencyReferenceResolution::OutOfRuntimeScope { signature: t.sig_str() },
                        // The whole-world pass converts what an Oblivion package names (NPCs included), as it does for NPC_ packages.
                        Some(t) if w.provenance.game == LegacyCreatureGame::Oblivion && w.sig() == b"PACK" =>
                            DependencyReferenceResolution::OutOfRuntimeScope { signature: t.sig_str() },
                        // shortcut: a scroll its reader is the target of converts to an ALCH (oblivion::items), and a followed record keeps its signature, so creatures carry none.
                        Some(t) if w.provenance.game == LegacyCreatureGame::Oblivion && t.sig() == b"BOOK"
                            && !super::super::oblivion::items::keeps_book(world, t.record) =>
                            DependencyReferenceResolution::OutOfRuntimeScope { signature: t.sig_str() },
                        Some(t) if self.is_runtime(t) => DependencyReferenceResolution::Followed { signature: t.sig_str() },
                        Some(t) => DependencyReferenceResolution::OutOfRuntimeScope { signature: t.sig_str() },
                    }
                };
                DependencyReferenceReceipt { target, source_locators: locators.into_iter().collect(), resolution }
            })
            .collect())
    }

    fn lowering(&self, w: &Winner<'_>) -> PairRecordLoweringDisposition {
        use PairRecordLoweringDisposition::{Blocked, Consumed, Ready};
        let ready = |m: &str| Ready { mechanism: m.into() };
        let consumed = |m: &str| Consumed { mechanism: m.into() };
        let blocked = |codes: Vec<String>| Blocked { reason_codes: codes };
        let by = |codes: Vec<String>, ok: &str| if codes.is_empty() { Ready { mechanism: ok.into() } } else { Blocked { reason_codes: codes } };
        let unavailable = |what: &str| Blocked { reason_codes: vec![format!("legacy_{what}_source_load_order_unavailable")] };
        let world = self.world;
        let (sig, e, fnv) = (w.sig(), &w.entries[..], w.provenance.game == LegacyCreatureGame::Fnv);
        let load_order = self.has_load_order(w);
        if w.provenance.game == LegacyCreatureGame::Oblivion && matches!(sig, b"SPEL" | b"LVSP") {
            return consumed("oblivion_creature_spell_preview_omission");
        }
        if w.provenance.game == LegacyCreatureGame::Oblivion && matches!(sig, b"ALCH" | b"ENCH" | b"SLGM" | b"SGST" | b"APPA") {
            let target = Cand::new(w.record.source, w.record.rec.clone(), w.record.kinds.clone());
            return if super::super::oblivion::magic::keeps(world, &target) { ready("oblivion_magic_item") }
                else { blocked(vec!["oblivion_magic_item_conversion_unavailable".into()]) };
        }
        if w.provenance.game == LegacyCreatureGame::Oblivion
            && matches!(sig, b"MGEF" | b"PROJ" | b"EFSH")
        {
            return blocked(vec!["oblivion_runtime_dependency_conversion_unavailable".into()]);
        }
        if w.provenance.game == LegacyCreatureGame::Oblivion && matches!(sig, b"WEAP" | b"AMMO" | b"ARMO" | b"CLOT") {
            let mut target = Cand::new(w.record.source, w.record.rec.clone(), w.record.kinds.clone());
            let outcome = match sig {
                b"WEAP" => super::super::oblivion::weapons::lower(world, &mut target),
                b"AMMO" => super::super::oblivion::weapons::validate_ammo(world, &mut target),
                _ => super::super::oblivion::armor::validate(world, &mut target),
            };
            return match outcome.verdict {
                conv_translate::world::Verdict::Keep => ready("oblivion_equipment_supported_subset"),
                _ => blocked(vec!["oblivion_equipment_conversion_unavailable".into()]),
            };
        }
        if fnv && self.is_nellis_callback_quest(w) {
            return ready("legacy_nellis_creature_callback_quest");
        }
        if sig == b"IMAD" {
            let mut target = Cand::new(w.record.source, w.record.rec.clone(), w.record.kinds.clone());
            return match items::creature_imagespace_lower(world, &mut target) {
                Ok(_) if target.rec.warnings.iter().any(|x| x.kind == items::IMAD_LOWERED) => ready("source_creature_imagespace_curves_and_native_luminance"),
                // Every other legacy IMAD ships as the translate's neutral FO4 replacement (maps::projection::neutral_imad).
                Ok(_) => ready("legacy_imad_neutral_target_replacement"),
                Err(reason) => blocked(vec![reason.to_string()]),
            };
        }
        match sig {
            b"CREA" => ready("source_rig_creature_projection"),
            b"ARMO" | b"ARMA" => ready("legacy_armor_pair_relayout"),
            b"PROJ" => ready("legacy_projectile_data_relayout"),
            b"MGEF" | b"ALCH" | b"ENCH" | b"SPEL" => ready("legacy_effect_serial_normalization"),
            b"EFSH" => ready("legacy_effect_shader_layout_normalization"),
            b"SOUN" => ready("legacy_sound_descriptor_rewrite"),
            b"LIGH" | b"STAT" | b"MSTT" => ready("legacy_common_record_supported_subset"),
            b"AMEF" => match cl::classify_ammo_effect(sig, e) {
                Ok(_) => consumed("owner_folded_legacy_ammo_effect"),
                Err(_) => consumed("legacy_ammo_effect_omission_fallback"),
            },
            b"PACK" => {
                if !load_order {
                    return unavailable("pack");
                }
                if let Err(reason) = packages::generic_legacy_package_lowers(world, w.record) {
                    return blocked(vec![reason]);
                }
                // The translate ships an unproven package as a current-location travel (its codes are this record's
                // degradations), as it does for every NPC_; the creature keeps that package, as FO76 creatures do.
                match packages::classify_generic_legacy_package(world, w.record, w.family()) {
                    Ok(()) => match cl::package_refs(world, e, w.family()) {
                        Err(reason) => blocked(vec![reason.to_string()]),
                        Ok(_) => ready("generic_legacy_travel_patrol_procedure_tree"),
                    },
                    Err(_) => ready("generic_legacy_package_current_location_travel_fallback"),
                }
            }
            b"LVLC" => by(cl::classify_lvlc(sig, e), "legacy_lvlc_to_fo4_lvln"),
            b"AMMO" => {
                let mut decoded = false;
                if fnv && e.iter().any(|x| x.is(b"DAT2") && x.raw().is_some()) {
                    if !load_order {
                        return unavailable("ammo");
                    }
                    match cl::decode_ammo_dat2(world, e) {
                        Ok(d) => decoded = d,
                        Err(_) => return ready("legacy_ammo_target_default_fallback"),
                    }
                }
                ready(if cl::classify_ammo(world, e, fnv, decoded).is_empty() { "verified_legacy_ammo_to_fo4" } else { "legacy_ammo_target_default_fallback" })
            }
            b"WEAP" => ready(if cl::classify_creature_weapon(sig, e).is_empty() { "verified_legacy_creature_weapon_lowerer" } else { "legacy_weapon_fieldwise_fo4_rebuild" }),
            b"FLST" => by(cl::classify_form_id_list(e), "schema_identical_form_id_list_with_mapper"),
            b"GLOB" => by(cl::classify_global(e), "schema_identical_global_scalar"),
            b"MISC" => ready(if cl::classify_misc(sig, e).is_empty() { "schema_compatible_legacy_misc_with_native_asset_fixups" } else { "legacy_misc_supported_subset_fallback" }),
            b"KEYM" => ready(if cl::classify_key(sig, e).is_empty() { "schema_compatible_legacy_key_with_native_asset_fixups" } else { "legacy_key_supported_subset_fallback" }),
            b"BOOK" => ready("legacy_book_target_projection_with_fo4_defaults"),
            b"CMNY" => ready("legacy_currency_to_misc_projection"),
            b"EYES" | b"HAIR" | b"HDPT" => consumed("generated_actor_appearance_replacement"),
            b"NPC_" => consumed("source_rig_actor_projection"),
            b"LVLI" => {
                if e.iter().any(|x| x.is(b"LVLO") && x.raw().is_some()) {
                    if !load_order {
                        return unavailable("leveled_item");
                    }
                    if let Err(reason) = cl::leveled_item_refs(world, e) {
                        return blocked(vec![reason.to_string()]);
                    }
                }
                by(cl::classify_leveled_item(sig, e), "verified_legacy_leveled_item_relayout")
            }
            b"IPDS" => {
                if !load_order {
                    return unavailable("impact_dataset");
                }
                if e.iter().any(|x| x.is(b"DATA") && x.raw().is_some())
                    && let Err(reason) = cl::ipds_refs(world, e)
                {
                    return blocked(vec![reason.to_string()]);
                }
                by(cl::classify_impact_dataset(world, sig, e), "verified_legacy_impact_dataset_material_projection")
            }
            b"IPCT" => by(cl::classify_impact(sig, e), "verified_legacy_impact_layout_projection"),
            b"TXST" => ready(if cl::classify_texture_set(sig, e).is_empty() { "verified_legacy_texture_set_projection" } else { "legacy_texture_set_supported_subset_fallback" }),
            b"BPTD" => {
                if !load_order {
                    return unavailable("body_part");
                }
                if let Err(reason) = cl::body_part_refs(world, e) {
                    return blocked(vec![reason.to_string()]);
                }
                by(cl::classify_body_part_data(sig, e), "verified_legacy_body_part_node_projection")
            }
            b"RGDL" => consumed(if cl::classify_ragdoll(sig, e).is_empty() { "source_rig_powered_ragdoll_evidence" } else { "generated_behavior_ragdoll_replacement" }),
            b"CSTY" if w.provenance.game == LegacyCreatureGame::Oblivion => {
                if super::super::oblivion::creatures::combat_style_ready(e) { ready("oblivion_combat_style_fo4_defaults") }
                else { blocked(vec!["oblivion_combat_style_layout_unverified".into()]) }
            }
            b"CSTY" => by(cl::classify_combat_style(sig, e), "verified_legacy_combat_style_projection"),
            b"DEBR" => ready(if cl::classify_debris(sig, e).is_empty() { "legacy_debris_projection_with_runtime_model_closure" } else { "legacy_debris_supported_subset_fallback" }),
            b"EXPL" => {
                if !load_order {
                    return unavailable("explosion");
                }
                if let Err(reason) = cl::explosion_refs(world, e) {
                    return blocked(vec![reason.to_string()]);
                }
                ready(if cl::classify_explosion(sig, e).is_empty() { "verified_legacy_explosion_data_projection" } else { "legacy_explosion_supported_subset_fallback" })
            }
            b"FACT" => {
                if !load_order {
                    return unavailable("faction");
                }
                if let Err(reason) = cl::faction_refs(world, e) {
                    return blocked(vec![reason.to_string()]);
                }
                ready(if cl::classify_faction(sig, e).is_empty() { "verified_legacy_faction_flag_and_reaction_projection" } else { "legacy_faction_supported_subset_fallback" })
            }
            b"IDLE" => {
                if !load_order {
                    return unavailable("idle");
                }
                if let Err(reason) = idles::legacy_idle_embedded_references(world, w.record, w.family()) {
                    return blocked(vec![reason.to_string()]);
                }
                let codes = idles::classify_legacy_idle(w.record, w.family());
                if codes.is_empty() { consumed("legacy_idle_replaced_by_generated_behavior") } else { blocked(codes) }
            }
            b"SCPT" => consumed("fnv_legacy_scripting_bridge"),
            b"IMOD" | b"NOTE" => consumed("optional_creature_dependency_omission"),
            b"IDLM" | b"ANIO" => blocked(vec!["legacy_idle_record_lowering_unverified".into()]),
            _ => blocked(vec!["legacy_runtime_dependency_lowering_unverified".into()]),
        }
    }

    fn degradations(&self, source: &StableFormKey, w: &Winner<'_>, lowering: &PairRecordLoweringDisposition) -> Vec<CreatureDegradationReceipt> {
        use CreatureFallbackDisposition::{Omitted, ReplacedByGeneratedRuntime, SupportedSubset, TargetDefault};
        let mechanism = match lowering {
            PairRecordLoweringDisposition::Ready { mechanism } | PairRecordLoweringDisposition::Consumed { mechanism } => mechanism.as_str(),
            PairRecordLoweringDisposition::Blocked { .. } => return Vec::new(),
        };
        let (sig, e, fnv) = (w.sig(), &w.entries[..], w.provenance.game == LegacyCreatureGame::Fnv);
        let one = |code: &str| vec![code.to_string()];
        let when = |hit: bool, code: &str| if hit { vec![code.to_string()] } else { Vec::new() };
        let (warnings, policy, disposition) = match sig {
            b"CSTY" => (cl::combat_style_fallback_warnings(sig, e), "fnv_fo3_combat_style_standard_defaults_v1", TargetDefault),
            b"PACK" => {
                if !self.has_load_order(w) {
                    return Vec::new();
                }
                let codes = packages::classify_generic_legacy_package(self.world, w.record, w.family()).err().unwrap_or_default();
                (codes, "fnv_fo3_package_current_location_travel_v1", SupportedSubset)
            }
            b"IMAD" if mechanism == "legacy_imad_neutral_target_replacement" => (one("legacy_imad_source_curves_replaced_by_neutral_target"), "fnv_fo3_imagespace_neutral_target_v1", TargetDefault),
            b"AMMO" if mechanism == "legacy_ammo_target_default_fallback" => (one("legacy_ammo_unreadable_optional_fields_use_target_defaults"), "fnv_fo3_ammo_target_defaults_v1", TargetDefault),
            b"AMMO" => {
                let mut decoded = false;
                if fnv {
                    if !self.has_load_order(w) {
                        return Vec::new();
                    }
                    match cl::decode_ammo_dat2(self.world, e) {
                        Ok(d) => decoded = d,
                        Err(_) => return Vec::new(),
                    }
                }
                (cl::ammo_fallback_warnings(self.world, e, fnv, decoded), "fnv_fo3_ammo_supported_subset_v1", SupportedSubset)
            }
            b"BPTD" => (cl::body_part_fallback_warnings(sig, e), "fnv_fo3_body_part_source_semantics_omitted_v1", Omitted),
            b"EXPL" => (
                if mechanism == "legacy_explosion_supported_subset_fallback" { one("legacy_explosion_unrecognized_optional_fields_omitted") } else { cl::explosion_fallback_warnings(sig, e) },
                "fnv_fo3_explosion_source_semantics_omitted_v1",
                Omitted,
            ),
            b"FACT" => (
                if mechanism == "legacy_faction_supported_subset_fallback" { one("legacy_faction_unrecognized_rows_omitted") } else { cl::faction_fallback_warnings(sig, e) },
                "fnv_fo3_faction_source_semantics_omitted_v1",
                Omitted,
            ),
            b"IPCT" => (cl::impact_fallback_warnings(sig, e), "fnv_fo3_impact_source_semantics_omitted_v1", Omitted),
            b"TXST" => (
                if mechanism == "legacy_texture_set_supported_subset_fallback" { one("legacy_texture_set_duplicate_or_unrecognized_fields_omitted") } else { cl::texture_set_fallback_warnings(sig, e) },
                "fnv_fo3_texture_set_source_semantics_omitted_v1",
                Omitted,
            ),
            b"AMEF" => (
                one("legacy_ammo_effect_nonportable_semantics_omitted"),
                "fnv_fo3_ammo_effect_owner_fallback_v1",
                if mechanism == "owner_folded_legacy_ammo_effect" { SupportedSubset } else { Omitted },
            ),
            b"WEAP" => (when(mechanism == "generated_creature_weapon_replacement", "legacy_weapon_replaced_by_generated_creature_weapon"), "fnv_fo3_generated_creature_weapon_v1", ReplacedByGeneratedRuntime),
            b"EYES" | b"HAIR" | b"HDPT" => (one("legacy_appearance_replaced_by_generated_actor_defaults"), "fnv_fo3_generated_actor_appearance_v1", ReplacedByGeneratedRuntime),
            b"NPC_" => (one("legacy_npc_rebuilt_by_source_rig"), "fnv_fo3_source_rig_actor_projection_v1", ReplacedByGeneratedRuntime),
            b"RGDL" => (one("legacy_ragdoll_controls_replaced_by_generated_behavior"), "fnv_fo3_generated_behavior_ragdoll_v1", ReplacedByGeneratedRuntime),
            b"IMOD" => (one("legacy_item_mod_omitted_with_generated_weapon"), "fnv_fo3_generated_creature_weapon_v1", ReplacedByGeneratedRuntime),
            b"NOTE" => (one("legacy_note_omitted_from_creature_runtime"), "fnv_fo3_optional_creature_dependency_omission_v1", Omitted),
            b"MISC" => (when(mechanism == "legacy_misc_supported_subset_fallback", "legacy_misc_duplicate_or_script_fields_omitted"), "fnv_fo3_misc_supported_subset_v1", SupportedSubset),
            b"DEBR" => (when(mechanism == "legacy_debris_supported_subset_fallback", "legacy_debris_extra_model_metadata_omitted"), "fnv_fo3_debris_supported_subset_v1", SupportedSubset),
            b"LIGH" | b"STAT" | b"MSTT" => (one("legacy_common_record_uses_schema_supported_subset"), "fnv_fo3_common_record_supported_subset_v1", SupportedSubset),
            b"IDLE" => (cl::idle_fallback_warnings(&idles::classify_legacy_idle(w.record, w.family())), "fnv_fo3_idle_generated_behavior_replacement_v1", ReplacedByGeneratedRuntime),
            b"SCPT" => (one("legacy_scpt_consumed_by_scripting_bridge"), "fnv_legacy_scripting_bridge_v1", ReplacedByGeneratedRuntime),
            _ => return Vec::new(),
        };
        let mut receipts = warnings
            .into_iter()
            .map(|code| {
                let mut r = CreatureDegradationReceipt {
                    detail: format!("{code} for {source}"),
                    code,
                    policy_id: policy.to_string(),
                    disposition,
                    affected_source_keys: vec![source.to_string()],
                    source_signature: Some(w.sig_str()),
                };
                r.canonicalize();
                r
            })
            .collect::<Vec<_>>();
        receipts.sort();
        receipts.dedup();
        receipts
    }

    fn candidate(&self, ci: usize, idle_children: &BTreeMap<StableFormKey, Vec<StableFormKey>>, excluded: &BTreeSet<String>) -> CandidateResult {
        let source = self.keys[ci].clone();
        let seeds: Vec<StableFormKey> = self.receipt(ci)?.references.into_iter()
            .filter(|reference| match reference.resolution {
                DependencyReferenceResolution::Followed { .. } | DependencyReferenceResolution::MissingSourceRecord => true,
                // A slot onto a record no converted plugin carries is a receipt, not a dependency.
                DependencyReferenceResolution::OutOfRuntimeScope { .. } if self.index.get(&reference.target).is_none() => false,
                _ => self.winners[ci].provenance.game != LegacyCreatureGame::Oblivion,
            })
            .map(|r| r.target).collect();
        let mut queue = VecDeque::from([(source.clone(), false)]);
        queue.extend(seeds.iter().cloned().map(|k| (k, false)));
        let (mut visited, mut closure, mut blockers) = (BTreeSet::new(), BTreeSet::new(), BTreeSet::new());
        let mut receipts = Vec::new();
        while let Some((key, expand)) = queue.pop_front() {
            if !visited.insert((key.clone(), expand)) {
                continue;
            }
            let Some(&i) = self.index.get(&key) else {
                if self.retargeted(&key).is_none() {
                    blockers.insert(CreatureDependencyBlocker::MissingSourceRecord { source: key });
                }
                continue;
            };
            let w = &self.winners[i];
            if w.sig() != b"CREA" && !self.is_runtime(w) {
                continue;
            }
            closure.insert(key.clone());
            let mut receipt = self.receipt(i)?;
            if expand && w.sig() == b"IDLE" && !w.model_is_kf() {
                for child in idle_children.get(&key).into_iter().flatten() {
                    if !receipt.references.iter().any(|r| &r.target == child) {
                        receipt.references.push(DependencyReferenceReceipt { target: child.clone(), source_locators: vec!["IDLE.children:ANAM.parent".into()], resolution: DependencyReferenceResolution::Followed { signature: "IDLE".into() } });
                    }
                }
                receipt.references.sort_by(|l, r| l.target.cmp(&r.target));
            }
            let explicitly_excluded = excluded.contains(&receipt.signature);
            if explicitly_excluded && w.provenance.game == LegacyCreatureGame::Oblivion && receipt.signature == "SCPT" {
                blockers.insert(CreatureDependencyBlocker::LoweringUnavailable { source: key.clone(), signature: receipt.signature.clone(), reason_code: "oblivion_creature_script_conversion_disabled".into() });
            }
            if !explicitly_excluded && let PairRecordLoweringDisposition::Blocked { reason_codes } = &receipt.lowering {
                blockers.extend(reason_codes.iter().map(|code| CreatureDependencyBlocker::LoweringUnavailable { source: key.clone(), signature: receipt.signature.clone(), reason_code: code.clone() }));
            }
            if !explicitly_excluded || matches!(receipt.lowering, PairRecordLoweringDisposition::Ready { .. }) {
                for r in &receipt.references {
                    // An NPC without its race cannot convert (a user mod's NPC of a base race its converted base lacks).
                    if receipt.signature == "NPC_" && r.resolution == DependencyReferenceResolution::MissingSourceRecord
                        && r.source_locators.iter().any(|l| l == "RNAM[0]")
                    {
                        blockers.insert(CreatureDependencyBlocker::MissingSourceRecord { source: r.target.clone() });
                    }
                    if matches!(r.resolution, DependencyReferenceResolution::Followed { .. }) {
                        let selects_idle = receipt.signature == "PACK" || r.source_locators.iter().any(|l| l.starts_with("SCDA.PlayIdle(") || l == "IDLE.children:ANAM.parent");
                        queue.push_back((r.target.clone(), selects_idle));
                    }
                }
            }
            receipts.push((i, receipt));
        }
        let folds = self.ammo_effect_folds(&closure);
        Ok((
            CreatureDependencyCandidateReceipt {
                source,
                provenance: self.winners[ci].provenance.clone(),
                dependency_seed_form_keys: seeds,
                closure_form_keys: closure.into_iter().collect(),
                ammo_effect_folds: folds,
                blockers: blockers.into_iter().collect(),
            },
            receipts,
        ))
    }

    fn references_of(&self, w: &Winner<'_>, sig: &[u8; 4]) -> Vec<(StableFormKey, String)> {
        let mut out = Vec::new();
        for (n, e) in w.entries.iter().filter(|e| e.is(sig)).enumerate() {
            let mut keys = Vec::new();
            form_keys_of(self.world, w.sig(), e, &format!("{}[{n}]", String::from_utf8_lossy(sig)), &mut keys);
            out.extend(keys.into_iter().map(|(k, l)| (StableFormKey::of(self.world, k), l)));
        }
        out.sort();
        out.dedup();
        out
    }

    fn ammo_effect_folds(&self, closure: &BTreeSet<StableFormKey>) -> Vec<AmmoEffectOwnerFoldReceipt> {
        let mut owners = BTreeMap::<StableFormKey, Vec<(StableFormKey, String)>>::new();
        for weapon in closure {
            let Some(w) = self.winner(weapon).filter(|w| w.sig() == b"WEAP") else { continue };
            for (ammo, locator) in self.references_of(w, b"NAM0") {
                if closure.contains(&ammo) && self.winner(&ammo).is_some_and(|a| a.sig() == b"AMMO") {
                    owners.entry(ammo).or_default().push((weapon.clone(), locator));
                }
            }
        }
        for list in owners.values_mut() {
            list.sort();
            list.dedup();
        }
        let mut folds = BTreeSet::new();
        for ammo in closure {
            let Some(a) = self.winner(ammo).filter(|a| a.sig() == b"AMMO") else { continue };
            for (effect, rcil) in self.references_of(a, b"RCIL") {
                if !closure.contains(&effect) {
                    continue;
                }
                let Some(effect_winner) = self.winner(&effect) else { continue };
                let Ok(fold) = cl::classify_ammo_effect(effect_winner.sig(), &effect_winner.entries) else { continue };
                for (weapon, ammo_locator) in owners.get(ammo).into_iter().flatten() {
                    folds.insert(AmmoEffectOwnerFoldReceipt {
                        source_effect: effect.clone(),
                        source_ammo: ammo.clone(),
                        consuming_weapon: weapon.clone(),
                        rcil_locator: rcil.clone(),
                        ammo_locator: ammo_locator.clone(),
                        channel: match fold.channel {
                            AmmoEffectChannel::Damage => AmmoEffectFoldChannel::Damage,
                            AmmoEffectChannel::Spread => AmmoEffectFoldChannel::Spread,
                        },
                        operation: match fold.operation {
                            AmmoEffectOperation::Add => AmmoEffectFoldOperation::Add,
                            AmmoEffectOperation::Multiply => AmmoEffectFoldOperation::Multiply,
                            AmmoEffectOperation::Subtract => AmmoEffectFoldOperation::Subtract,
                        },
                        value_bits: fold.value_bits,
                    });
                }
            }
        }
        folds.into_iter().collect()
    }
}

/// A FormID is `SIG[n]`, a FormID array entry `SIG[n][i]`, a hand-decoded struct member `SIG[n].name`.
fn form_keys_of(world: &World, rec: &[u8; 4], e: &Entry, locator: &str, out: &mut Vec<(FormKey, String)>) {
    let refs = e.sites.iter().filter_map(|(off, s)| match s {
        SiteKind::FormRef(k) => Some((*off as usize, *k)),
        _ => None,
    });
    match e.kind {
        Kind::FormId => out.extend(refs.filter(|(off, _)| *off == 0).map(|(_, k)| (k, locator.to_string()))),
        // The decoder keeps the slot of an unresolvable entry, so later indices do not shift.
        Kind::FormIds => out.extend(refs.map(|(off, k)| (k, format!("{locator}[{}]", off / 4)))),
        Kind::Hand(h) => {
            let shape = hand::shape(&world.source_defs, rec, &e.sig, h, &e.data);
            for (off, k) in refs {
                let name = match &shape {
                    Some(hand::Shape::Struct(fields)) => fields.iter().find(|f| f.off == off).map(|f| format!("{locator}.{}", f.name)),
                    Some(hand::Shape::List(fields)) => fields.iter().position(|f| f.off == off).map(|i| format!("{locator}[{i}]")),
                    _ => None,
                };
                out.push((k, name.unwrap_or_else(|| locator.to_string())));
            }
        }
        _ => {}
    }
}

/// Candidates run in parallel on the caller's rayon pool; the registry does not depend on the worker count.
pub fn build_creature_dependency_registry(
    world: &World,
    records: &[LegacyRecordSource<'_>],
    load_orders: &[LegacyPluginLoadOrder],
    excluded_signatures: &BTreeSet<String>,
) -> Result<FnvFo3CreatureDependencyRegistry, CreatureDependencyError> {
    let mut orders = BTreeSet::new();
    for o in load_orders {
        if !orders.insert((o.game, o.source_plugin.clone())) {
            return Err(CreatureDependencyError::DuplicateSourceLoadOrder { game: o.game, source_plugin: o.source_plugin.clone() });
        }
    }
    let excluded = excluded_signatures.iter().map(|s| s.trim().to_ascii_uppercase()).collect::<BTreeSet<_>>();
    let mut chosen = BTreeMap::<StableFormKey, &LegacyRecordSource<'_>>::new();
    for source in records {
        let key = StableFormKey::of(world, source.record.source);
        if let Some(existing) = chosen.get(&key) {
            match source.provenance.precedence.cmp(&existing.provenance.precedence) {
                std::cmp::Ordering::Less => continue,
                std::cmp::Ordering::Equal => {
                    return Err(CreatureDependencyError::WinnerCollision { record: key, precedence: source.provenance.precedence, first_plugin: existing.provenance.source_plugin.clone(), second_plugin: source.provenance.source_plugin.clone() });
                }
                std::cmp::Ordering::Greater => {}
            }
        }
        chosen.insert(key, source);
    }
    let (keys, sources): (Vec<_>, Vec<_>) = chosen.into_iter().unzip();
    let winners: Vec<Winner<'_>> = sources.par_iter().map(|s| Winner { record: s.record, provenance: s.provenance.clone(), entries: view(s.record), eid: lane_a::eid(s.record) }).collect();
    let index = keys.iter().cloned().enumerate().map(|(i, k)| (k, i)).collect();
    let mut idles_by_eid = BTreeMap::<(LegacyCreatureGame, String), Vec<usize>>::new();
    for (i, w) in winners.iter().enumerate() {
        if w.sig() == b"IDLE"
            && let Some(eid) = &w.eid
        {
            idles_by_eid.entry((w.provenance.game, eid.to_ascii_lowercase())).or_default().push(i);
        }
    }
    let receipts = (0..winners.len()).map(|_| OnceLock::new()).collect();
    let cx = Ctx { world, keys, winners, index, idles_by_eid, load_orders: orders, receipts };

    let mut idle_children = BTreeMap::<StableFormKey, Vec<StableFormKey>>::new();
    for (child, w) in cx.keys.iter().zip(&cx.winners) {
        if w.sig() == b"IDLE"
            && cx.has_load_order(w)
            && let Ok(refs) = idles::legacy_idle_embedded_references(world, w.record, w.family())
        {
            for (parent, _) in refs.into_iter().filter(|(_, l)| l.ends_with("[0].parent@0")) {
                idle_children.entry(StableFormKey::of(world, parent)).or_default().push(child.clone());
            }
        }
    }
    let creatures: Vec<usize> = (0..cx.winners.len()).filter(|&i| cx.winners[i].sig() == b"CREA").collect();
    let results: Vec<CandidateResult> = creatures.par_iter().map(|&ci| cx.candidate(ci, &idle_children, &excluded)).collect();
    let mut record_receipts = BTreeMap::<usize, RuntimeDependencyRecordReceipt>::new();
    let mut candidates = Vec::with_capacity(results.len());
    for result in results {
        let (candidate, receipts) = result?;
        for (i, receipt) in receipts {
            match record_receipts.get_mut(&i) {
                Some(previous) => {
                    for r in receipt.references {
                        if !previous.references.iter().any(|x| x.target == r.target) {
                            previous.references.push(r);
                        }
                    }
                    previous.references.sort_by(|l, r| l.target.cmp(&r.target));
                }
                None => {
                    record_receipts.insert(i, receipt);
                }
            }
        }
        candidates.push(candidate);
    }
    candidates.sort_by(|l, r| l.source.cmp(&r.source));
    let ready = candidates.iter().filter(|c| c.blockers.is_empty()).count();
    let mut registry = FnvFo3CreatureDependencyRegistry {
        schema_version: FNV_FO3_CREATURE_DEPENDENCY_SCHEMA_VERSION,
        winning_creatures: candidates.len(),
        ready_candidates: ready,
        blocked_candidates: candidates.len() - ready,
        candidates,
        records: record_receipts.into_values().collect(),
        content_hash_blake3: String::new(),
    };
    registry.content_hash_blake3 = registry.compute_content_hash()?;
    registry.validate_structure()?;
    Ok(registry)
}

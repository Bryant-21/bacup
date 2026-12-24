//! The run's PACK preflight: before pass P, every source PACK is matched to its merge origin and classified
//! ([`super::pack`]); a count drift, a provenance error or a rejected package blocks the run before any record changes. The
//! run calls [`preflight`] only for a whole-plugin FNV/FO3 → FO4 run (no quest slice) and logs [`Report::start_line`] and
//! [`Report::line`]; [`Report::is_blocked`] is the run error.

use std::collections::{BTreeMap, HashMap, HashSet};

use conv_translate::default::Decoder;
use conv_translate::driver::Cand;
use conv_translate::world::World;
use serde::Deserialize;
use serde_json::{json, Value};

use super::fields::view;
use super::lane_a::raw_key;
use super::pack::{classify_legacy_pack, exact_audited_pack_coverage, legacy_pack_type_hint, CorpusReport, LegacyPackType, PackView, AUDITED_FNV_PACK_COUNT, AUDITED_FO3_PACK_COUNT};
use super::Family;

/// One `pack_origins` row of the merge report.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct OriginRow {
    pub merged_form_key: String,
    pub source_game: String,
    pub source_plugin: String,
    pub source_form_key: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct Counts {
    pub fnv: usize,
    pub fo3: usize,
}

impl Counts {
    fn audited_for(family: Family) -> Counts {
        match family {
            Family::Fnv => Counts { fnv: AUDITED_FNV_PACK_COUNT, fo3: 0 },
            Family::Fo3 => Counts { fnv: 0, fo3: AUDITED_FO3_PACK_COUNT },
            Family::Oblivion => Counts::default(),
        }
    }

    fn total(self) -> usize {
        self.fnv + self.fo3
    }

    fn json(self) -> Value {
        json!({ "fnv": self.fnv, "fo3": self.fo3 })
    }
}

/// The run options the preflight reads: the PACK origins, raw source counts, expected counts, whether provenance is
/// required, and PACK in `skip_record_signatures`.
#[derive(Clone, Debug, Default)]
pub struct Config {
    pub origins: Vec<OriginRow>,
    pub raw_source_counts: Option<Counts>,
    pub expected: Option<Counts>,
    pub provenance_required: bool,
    pub explicitly_excluded: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlockedRecord {
    pub source_family: Option<Family>,
    pub source_plugin: Option<String>,
    pub source_form_key: Option<String>,
    pub merged_form_key: String,
    pub editor_id: Option<String>,
    pub package_type: Option<(u8, LegacyPackType)>,
    pub blockers: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Report {
    pub raw_expected: Counts,
    pub raw_source_counts: Counts,
    pub exact_raw_source_coverage: bool,
    pub expected: Counts,
    pub observed_pack_records: usize,
    pub classified: CorpusReport,
    pub exact_expected_coverage: bool,
    pub provenance_errors: Vec<String>,
    pub blocker_counts: BTreeMap<String, usize>,
    pub blocked_records: Vec<BlockedRecord>,
    pub explicitly_excluded: bool,
    pub explicitly_excluded_records: usize,
    origins: usize,
}

impl Report {
    pub fn is_blocked(&self) -> bool {
        !self.exact_raw_source_coverage || !self.exact_expected_coverage || !self.provenance_errors.is_empty() || !self.blocked_records.is_empty()
    }

    pub fn start_line(&self) -> String {
        format!(
            "legacy_pack_preflight:start:raw_expected_fnv={}:raw_expected_fo3={}:expected_fnv={}:expected_fo3={}:explicit_origins={}:explicitly_excluded={}",
            self.raw_expected.fnv, self.raw_expected.fo3, self.expected.fnv, self.expected.fo3, self.origins, self.explicitly_excluded
        )
    }

    pub fn line(&self) -> String {
        format!("legacy_pack_preflight:{}:{}", if self.is_blocked() { "blocked" } else { "passed" }, self.summary())
    }

    pub fn summary(&self) -> Value {
        let c = &self.classified;
        let by_type: serde_json::Map<String, Value> = c.by_type.iter().map(|(k, v)| (k.to_string(), json!(v))).collect();
        json!({
            "raw_expected": self.raw_expected.json(),
            "raw_source_counts": self.raw_source_counts.json(),
            "exact_raw_source_coverage": self.exact_raw_source_coverage,
            "expected": self.expected.json(),
            "observed_pack_records": self.observed_pack_records,
            "classified": {
                "total_records": c.total_records,
                "fnv_records": c.fnv_records,
                "fo3_records": c.fo3_records,
                "accepted_records": c.accepted_records,
                "rejected_records": c.rejected_records,
                "by_type": by_type,
                "exact_audited_coverage": c.exact_audited_coverage,
            },
            "exact_expected_coverage": self.exact_expected_coverage,
            "provenance_error_count": self.provenance_errors.len(),
            "blocker_counts": self.blocker_counts,
            "blocked_record_count": self.blocked_records.len(),
            "first_blocked_record": self.blocked_records.first().map(blocked_json),
            "explicitly_excluded": self.explicitly_excluded,
            "explicitly_excluded_records": self.explicitly_excluded_records,
        })
    }
}

fn blocked_json(b: &BlockedRecord) -> Value {
    json!({
        "source_family": b.source_family.map(Family::game),
        "source_plugin": b.source_plugin,
        "source_form_key": b.source_form_key,
        "merged_form_key": b.merged_form_key,
        "editor_id": b.editor_id,
        "package_type_code": b.package_type.map(|(code, _)| code),
        "package_type": b.package_type.map(|(_, t)| type_name(t)),
        "blockers": b.blockers,
    })
}

fn type_name(t: LegacyPackType) -> &'static str {
    use LegacyPackType::*;
    match t {
        Find => "find",
        Follow => "follow",
        Escort => "escort",
        Eat => "eat",
        Sleep => "sleep",
        Wander => "wander",
        Travel => "travel",
        Accompany => "accompany",
        UseItemAt => "use_item_at",
        Ambush => "ambush",
        FleeNotCombat => "flee_not_combat",
        PackageType11 => "package_type11",
        Sandbox => "sandbox",
        Patrol => "patrol",
        Guard => "guard",
        Dialogue => "dialogue",
        UseWeapon => "use_weapon",
    }
}

struct Origin {
    family: Family,
    row: OriginRow,
}

/// `<hex>@<plugin>` as (plugin lowercase, id).
fn normalized_form_key(value: &str) -> Option<(String, u32)> {
    let (local, plugin) = value.trim().split_once('@')?;
    let local = local.trim().strip_prefix("0x").unwrap_or(local.trim());
    let local = u32::from_str_radix(local, 16).ok()?;
    let plugin = plugin.trim();
    (!plugin.is_empty()).then(|| (plugin.to_ascii_lowercase(), local))
}

fn source_family(game: &str) -> Option<Family> {
    match game.trim().to_ascii_lowercase().as_str() {
        "fnv" => Some(Family::Fnv),
        "fo3" => Some(Family::Fo3),
        _ => None,
    }
}

/// The preflight over every source PACK of `world`.
pub fn preflight(world: &World, family: Family, config: &Config) -> Report {
    let plugin = world.source.name.clone();
    // A run converts one game: the audit expects that game's corpus, whatever names the source plugin.
    let require_explicit = config.provenance_required;
    let raw_expected = Counts::audited_for(family);
    let expected = config.expected.unwrap_or(raw_expected);
    let direct = (!require_explicit && config.origins.is_empty()).then_some(family);

    let mut provenance_errors = Vec::new();
    let mut origins: HashMap<(String, u32), Origin> = HashMap::with_capacity(config.origins.len());
    let mut identities = HashSet::with_capacity(config.origins.len());
    for row in &config.origins {
        let Some(family) = source_family(&row.source_game) else {
            provenance_errors.push(format!("invalid_source_game:{}:{}", row.merged_form_key, row.source_game));
            continue;
        };
        let Some(key) = normalized_form_key(&row.merged_form_key) else {
            provenance_errors.push(format!("invalid_merged_form_key:{}", row.merged_form_key));
            continue;
        };
        let source_plugin = row.source_plugin.trim();
        let source_key = normalized_form_key(&row.source_form_key).filter(|k| !source_plugin.is_empty() && k.0 == source_plugin.to_ascii_lowercase());
        let Some(source_key) = source_key else {
            provenance_errors.push(format!("invalid_source_identity:{}:{}", row.merged_form_key, row.source_form_key));
            continue;
        };
        if !identities.insert(source_key) {
            provenance_errors.push(format!("duplicate_source_form_key:{}", row.source_form_key));
        }
        if origins.insert(key, Origin { family, row: row.clone() }).is_some() {
            provenance_errors.push(format!("duplicate_merged_form_key:{}", row.merged_form_key));
        }
    }
    if require_explicit && config.origins.is_empty() {
        provenance_errors.push("missing_explicit_pack_provenance".into());
    }

    let mut blocker_counts = BTreeMap::<String, usize>::new();
    let mut bump = |code: &str| *blocker_counts.entry(code.to_string()).or_default() += 1;
    let mut blocked_records = Vec::new();
    let mut classified = CorpusReport::default();
    let mut observed = 0;
    let mut excluded_records = 0;
    let decoder = Decoder::new(world);
    for &id in world.source.form_ids(b"PACK") {
        let Some(source) = raw_key(world, id) else { continue };
        let Some(rec) = world.source.read(id) else { continue };
        observed += 1;
        let merged_form_key = format!("{:06X}@{}", source.local, world.names.name(source.plugin));
        let lookup = (world.names.name(source.plugin).to_ascii_lowercase(), source.local);
        let origin = origins.remove(&lookup).or_else(|| {
            direct.map(|family| Origin { family, row: OriginRow { merged_form_key: merged_form_key.clone(), source_game: family.game().into(), source_plugin: plugin.clone(), source_form_key: merged_form_key.clone() } })
        });
        let decoded = decoder.decode(world, &rec);
        let editor_id = decoded.eid.clone();
        let Some(origin) = origin else {
            bump("missing_provenance");
            blocked_records.push(BlockedRecord { source_family: None, source_plugin: None, source_form_key: None, merged_form_key, editor_id, package_type: None, blockers: vec!["missing_provenance".into()] });
            continue;
        };
        classified.total_records += 1;
        match origin.family {
            Family::Fnv => classified.fnv_records += 1,
            Family::Fo3 => classified.fo3_records += 1,
            Family::Oblivion => classified.oblivion_records += 1,
        }
        if config.explicitly_excluded {
            excluded_records += 1;
            continue;
        }
        let entries = view(&Cand::new(source, decoded.trec, decoded.kinds));
        let pack = PackView::new(world, source, editor_id.clone(), &entries);
        match classify_legacy_pack(&pack, origin.family) {
            Ok(inv) => {
                classified.accepted_records += 1;
                *classified.by_type.entry(inv.package_type_code).or_default() += 1;
            }
            Err(rejections) => {
                classified.rejected_records += 1;
                let blockers: Vec<String> = rejections.iter().map(|r| r.tag().to_string()).collect();
                blockers.iter().for_each(|b| bump(b));
                blocked_records.push(BlockedRecord {
                    source_family: Some(origin.family),
                    source_plugin: Some(origin.row.source_plugin),
                    source_form_key: Some(origin.row.source_form_key),
                    merged_form_key,
                    editor_id,
                    package_type: legacy_pack_type_hint(&pack),
                    blockers,
                });
            }
        }
    }

    for origin in origins.into_values() {
        bump("stale_provenance");
        provenance_errors.push(format!("stale_provenance:{}:{}", origin.row.merged_form_key, origin.row.source_form_key));
    }
    classified.exact_audited_coverage = classified.oblivion_records == 0 && exact_audited_pack_coverage(classified.fnv_records, classified.fo3_records);
    let raw_source_counts = config.raw_source_counts.unwrap_or(Counts { fnv: classified.fnv_records, fo3: classified.fo3_records });
    let exact_raw_source_coverage = raw_source_counts == raw_expected;
    let exact_expected_coverage = observed == expected.total() && classified.fnv_records == expected.fnv && classified.fo3_records == expected.fo3;
    if !exact_raw_source_coverage {
        bump("raw_source_count_mismatch");
    }
    if observed != expected.total() {
        bump("expected_total_count_mismatch");
    }
    if classified.fnv_records != expected.fnv {
        bump("expected_fnv_count_mismatch");
    }
    if classified.fo3_records != expected.fo3 {
        bump("expected_fo3_count_mismatch");
    }
    provenance_errors.sort();
    blocked_records.sort_by(|l, r| l.merged_form_key.cmp(&r.merged_form_key).then_with(|| l.source_form_key.cmp(&r.source_form_key)));
    Report {
        raw_expected,
        raw_source_counts,
        exact_raw_source_coverage,
        expected,
        observed_pack_records: observed,
        classified,
        exact_expected_coverage,
        provenance_errors,
        blocker_counts,
        blocked_records,
        explicitly_excluded: config.explicitly_excluded,
        explicitly_excluded_records: excluded_records,
        origins: config.origins.len(),
    }
}

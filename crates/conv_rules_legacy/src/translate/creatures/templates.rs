//! A creature's `TPLT` chain (through leveled lists) resolved to the profile each branch inherits.

use conv_core::error::ConversionError;
use std::collections::{BTreeMap, BTreeSet};

use conv_translate::driver::Cand;
use conv_translate::world::World;
pub use conv_rigs::SourceCreatureIdentity;
use serde::{Deserialize, Serialize};

use super::catalog::{LegacyCreatureGame, StableFormKey};
use crate::translate::fields::{view, Entry, V};
use crate::translate::lane_a::raw_key;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LegacyTemplateProfile {
    pub root: StableFormKey,
    pub owners: [StableFormKey; 10],
    pub actor_flags: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum LegacyTemplatePlan {
    Creature(LegacyTemplateProfile),
    Leveled { source: StableFormKey, entries: Vec<LegacyTemplatePlan> },
    /// A user mod's list entry naming a master record the run does not carry; its converted base already holds it
    /// (Nova Arizona's encounter lists draw `VCrILikeOblivionChancedSpawns` as their no-spawn chance).
    Base(StableFormKey),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LegacyTemplateBranchReceipt {
    pub plan: LegacyTemplatePlan,
    pub entry_indices: Vec<usize>,
    pub generated_identity: SourceCreatureIdentity,
    pub wrapper: bool,
}

impl LegacyTemplateBranchReceipt {
    pub fn new(plan: &LegacyTemplatePlan, entry_indices: Vec<usize>, game: LegacyCreatureGame, wrapper: bool) -> Result<Self, ConversionError> {
        let profile = plan.profile_at(&entry_indices)?;
        let namespace = match game {
            LegacyCreatureGame::Fnv => "fnv",
            LegacyCreatureGame::Fo3 => "fo3",
            LegacyCreatureGame::Oblivion => "oblivion",
        };
        let bytes = serde_json::to_vec(&(namespace, profile, &entry_indices)).map_err(ConversionError::external)?;
        let generated_identity = SourceCreatureIdentity {
            namespace: namespace.to_string(),
            plugin: format!("B21_LegacyTemplate_{}.esm", blake3::hash(&bytes).to_hex()),
            local_form_id: profile.root.local,
        };
        Ok(Self { plan: plan.clone(), entry_indices, generated_identity, wrapper })
    }

    pub fn profile(&self) -> Result<&LegacyTemplateProfile, ConversionError> {
        self.plan.profile_at(&self.entry_indices)
    }

    pub fn validate(&self, game: LegacyCreatureGame) -> Result<(), ConversionError> {
        let expected = Self::new(&self.plan, self.entry_indices.clone(), game, self.wrapper)?;
        if expected.generated_identity != self.generated_identity {
            return Err(ConversionError::InvalidData("legacy template branch identity does not match its source profile".to_string()));
        }
        Ok(())
    }
}

impl LegacyTemplatePlan {
    pub fn profile_at(&self, path: &[usize]) -> Result<&LegacyTemplateProfile, ConversionError> {
        match (self, path.split_first()) {
            (Self::Creature(profile), None) => Ok(profile),
            (Self::Leveled { entries, .. }, Some((index, rest))) => {
                entries.get(*index).ok_or_else(|| ConversionError::InvalidData("legacy template branch index is outside its source list".to_string()))?.profile_at(rest)
            }
            _ => Err(ConversionError::InvalidData("legacy template branch path does not terminate at a creature".to_string())),
        }
    }

    fn has_base_entry(&self) -> bool {
        match self {
            Self::Creature(_) => false,
            Self::Base(_) => true,
            Self::Leveled { entries, .. } => entries.iter().any(Self::has_base_entry),
        }
    }

    /// The paths to each creature the plan generates; base-game entries are referenced, not generated.
    pub fn branch_paths(&self) -> Vec<Vec<usize>> {
        match self {
            Self::Creature(_) => vec![Vec::new()],
            Self::Base(_) => Vec::new(),
            Self::Leveled { entries, .. } => entries
                .iter()
                .enumerate()
                .flat_map(|(index, entry)| {
                    entry.branch_paths().into_iter().map(move |mut path| {
                        path.insert(0, index);
                        path
                    })
                })
                .collect(),
        }
    }
}

type Canonical<'a> = BTreeMap<(String, u32), (&'a StableFormKey, &'a Cand)>;

pub fn resolve_template_plan(world: &World, root: &StableFormKey, game: LegacyCreatureGame, records: &BTreeMap<StableFormKey, &Cand>) -> Result<LegacyTemplatePlan, ConversionError> {
    let canonical = records.iter().map(|(key, rec)| ((key.plugin.to_ascii_lowercase(), key.local), (key, *rec))).collect::<Canonical<'_>>();
    let plan = resolve(world, root, game, &canonical, &mut BTreeSet::new())?;
    if plan.branch_paths().is_empty() {
        return Err(ConversionError::Unsupported(format!(
            "{root} draws only base-game creatures from its template list, which leaves its wrapper no creature of its own"
        )));
    }
    Ok(plan)
}

fn resolve(world: &World, source: &StableFormKey, game: LegacyCreatureGame, records: &Canonical<'_>, visiting: &mut BTreeSet<(String, u32)>) -> Result<LegacyTemplatePlan, ConversionError> {
    let canonical = (source.plugin.to_ascii_lowercase(), source.local);
    if !visiting.insert(canonical.clone()) {
        return Err(ConversionError::InvalidData(format!("creature template cycle at {source}")));
    }
    let (source, rec) = records.get(&canonical).copied().ok_or_else(|| ConversionError::Missing(format!("missing creature template record {source}")))?;
    let entries = view(rec);
    let result = match &rec.source_sig {
        b"CREA" => {
            let flags = acbs_integer(&entries, 0, 4)? as u32;
            let template_flags = if game == LegacyCreatureGame::Oblivion { 0 } else { acbs_integer(&entries, 22, 2)? as u16 };
            let local = LegacyTemplateProfile { root: source.clone(), owners: std::array::from_fn(|_| source.clone()), actor_flags: flags };
            let template = entries.iter().find(|e| e.is(b"TPLT")).map(|e| single_key(world, e)).transpose()?.flatten();
            // GECK also writes every inherited field into the templated creature, so a user mod's creature on a
            // master's template the run does not carry keeps its own data. A missing same-plugin template stays an error.
            let template = template.filter(|template| {
                template.plugin.eq_ignore_ascii_case(&source.plugin) || records.contains_key(&(template.plugin.to_ascii_lowercase(), template.local))
            });
            if let Some(template) = template.filter(|_| template_flags != 0) {
                let mut inherited = resolve(world, &template, game, records, visiting)?;
                if template_flags & 0x3ff != 0x3ff && inherited.has_base_entry() {
                    return Err(ConversionError::Unsupported(format!(
                        "{source} keeps its own data over a template list that draws base-game creatures (flags {template_flags:#x})"
                    )));
                }
                overlay(&mut inherited, &local, template_flags, game);
                inherited
            } else {
                LegacyTemplatePlan::Creature(local)
            }
        }
        b"LVLC" | b"LVLN" => {
            let entries = entries
                .iter()
                .filter(|e| e.is(b"LVLO"))
                .map(|e| {
                    let target = lvlo_target(world, &rec.source_sig, e)?.ok_or_else(|| ConversionError::InvalidData(format!("{source} LVLO has no decoded source FormKey")))?;
                    if !target.plugin.eq_ignore_ascii_case(&source.plugin) && !records.contains_key(&(target.plugin.to_ascii_lowercase(), target.local)) {
                        return Ok(LegacyTemplatePlan::Base(target));
                    }
                    resolve(world, &target, game, records, visiting)
                })
                .collect::<Result<Vec<_>, ConversionError>>()?;
            if entries.is_empty() {
                return Err(ConversionError::InvalidData(format!("creature template list {source} is empty")));
            }
            LegacyTemplatePlan::Leveled { source: source.clone(), entries }
        }
        sig => return Err(ConversionError::Unsupported(format!("creature template {source} has unsupported type {}", String::from_utf8_lossy(sig)))),
    };
    visiting.remove(&canonical);
    Ok(result)
}

fn overlay(plan: &mut LegacyTemplatePlan, local: &LegacyTemplateProfile, inherited: u16, game: LegacyCreatureGame) {
    match plan {
        LegacyTemplatePlan::Creature(selected) => {
            for category in 0..10 {
                if inherited & (1 << category) == 0 {
                    selected.owners[category] = local.owners[category].clone();
                }
            }
            let mut mask = 0;
            if inherited & (1 << 1) != 0 {
                mask |= 0x80;
            }
            if inherited & (1 << 7) != 0 {
                mask |= 0x1070_220a;
            }
            if inherited & (1 << 6) != 0 {
                mask |= match game {
                    LegacyCreatureGame::Fnv => 0x4b8f_8071,
                    LegacyCreatureGame::Fo3 => 0x038f_8071,
                    LegacyCreatureGame::Oblivion => 0,
                };
            }
            selected.actor_flags = (local.actor_flags & !mask) | (selected.actor_flags & mask);
            selected.root = local.root.clone();
        }
        LegacyTemplatePlan::Leveled { entries, .. } => {
            for entry in entries {
                overlay(entry, local, inherited, game);
            }
        }
        // The caller only reaches here when every category is inherited, so the base record stands as it is.
        LegacyTemplatePlan::Base(_) => {}
    }
}

/// `CREA.ACBS` is a `struct:` codec on the legacy schemas, so the decoder keeps its 24 bytes.
fn acbs_integer(entries: &[Entry], offset: usize, width: usize) -> Result<u64, ConversionError> {
    let e = entries.iter().find(|e| e.is(b"ACBS")).ok_or_else(|| ConversionError::InvalidData("CREA.ACBS is absent".to_string()))?;
    match e.raw() {
        Some(b) if matches!(b.len(), 16 | 24) && offset + width <= b.len() => {
            let mut scalar = [0u8; 8];
            scalar[..width].copy_from_slice(&b[offset..offset + width]);
            Ok(u64::from_le_bytes(scalar))
        }
        _ => Err(ConversionError::Unsupported("CREA.ACBS has an unsupported layout".to_string())),
    }
}

fn single_key(world: &World, e: &Entry) -> Result<Option<StableFormKey>, ConversionError> {
    match e.v() {
        V::Fk(key) => Ok(Some(StableFormKey::of(world, key))),
        V::Uint(0) | V::Int(0) => Ok(None),
        V::Bytes(b) if b.iter().all(|&x| x == 0) => Ok(None),
        V::Bytes(_) => Err(ConversionError::InvalidData("raw template FormID requires source master decoding".to_string())),
        _ => Ok(None),
    }
}

/// A leveled entry's target: `LVLC.LVLO` (12 raw bytes) is read as a struct whose one FormKey sits at 4; `LVLN.LVLO` keeps its
/// sites.
pub fn lvlo_target(world: &World, sig: &[u8; 4], e: &Entry) -> Result<Option<StableFormKey>, ConversionError> {
    if let Some(b) = e.raw() {
        if sig != b"LVLC" {
            return single_key(world, e);
        }
        if b.len() != 12 {
            return Err(ConversionError::InvalidData("legacy_lvlc_invalid_lvlo".to_string()));
        }
        let raw = u32::from_le_bytes(b[4..8].try_into().unwrap());
        let key = raw_key(world, raw).ok_or_else(|| ConversionError::InvalidData(format!("legacy_lvlc_unresolved_entry_formid_{raw:08x}")))?;
        return Ok(Some(StableFormKey::of(world, key)));
    }
    let keys = e.sites.iter().filter_map(|(_, s)| match s {
        conv_translate::site::SiteKind::FormRef(k) => Some(*k),
        _ => None,
    });
    let mut result = None;
    for key in keys {
        if result.replace(StableFormKey::of(world, key)).is_some() {
            return Err(ConversionError::InvalidData("multiple template entry FormKeys".to_string()));
        }
    }
    Ok(result)
}

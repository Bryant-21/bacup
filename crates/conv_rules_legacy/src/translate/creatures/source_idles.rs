use conv_core::error::ConversionError;
use std::collections::{BTreeMap, BTreeSet};

use conv_legacy_model::record::FieldValue;
use conv_legacy_model::sym::StringInterner;

use super::legacy::LegacyRecordSource;
use super::catalog::{
    CreatureCorpusPlan, CreatureDisposition, LegacyCreatureGame, RigFamilyKey,
    StableFormKey,
};
use super::dependencies::FnvFo3CreatureDependencyRegistry;
use super::motion::{CreatureMotionFamilyEvidence, IdleClaimEvidence};

pub fn source_idle_event(game: LegacyCreatureGame, source: &StableFormKey) -> String {
    let game = match game {
        LegacyCreatureGame::Fnv => "fnv",
        LegacyCreatureGame::Fo3 => "fo3",
        LegacyCreatureGame::Oblivion => "oblivion",
    };
    let identity = format!(
        "{game}:{:06x}:{}",
        source.local,
        source.plugin.to_ascii_lowercase()
    );
    format!(
        "B21_SourceIdle_{}",
        &blake3::hash(identity.as_bytes()).to_hex()[..24]
    )
}

pub fn source_family_behavior_path(rig: &RigFamilyKey) -> String {
    let identity = super::rig_bridge::canonical_fnv_fo3_family_id(rig);
    let hash = blake3::hash(identity.as_bytes()).to_hex();
    format!(
        "Actors\\FnvFo3Creature_{}\\Behaviors\\FnvFo3RootBehavior.hkx",
        &hash[..16]
    )
}

pub fn reachable_shared_rig_idles(
    catalog: &CreatureCorpusPlan,
    dependencies: &FnvFo3CreatureDependencyRegistry,
) -> BTreeMap<RigFamilyKey, BTreeSet<StableFormKey>> {
    let mut reachable = BTreeMap::<_, BTreeSet<_>>::new();
    for family in &catalog.rig_families {
        if !model_key(&family.key.skeleton_path).starts_with("characters/") {
            continue;
        }
        let owners = catalog
            .records
            .iter()
            .filter(|record| match &record.disposition {
                CreatureDisposition::VisualOwner { rig, .. } => rig == &family.key,
                CreatureDisposition::Proxy {
                    terminal_visual_owners,
                    ..
                } => terminal_visual_owners
                    .iter()
                    .any(|owner| family.members.contains(owner)),
                _ => false,
            })
            .map(|record| {
                (
                    record.source.local,
                    record.source.plugin.to_ascii_lowercase(),
                )
            })
            .collect::<BTreeSet<_>>();
        let keys = reachable.entry(family.key.clone()).or_default();
        for candidate in dependencies.candidates.iter().filter(|candidate| {
            candidate.provenance.game == family.key.game
                && owners.contains(&(
                    candidate.source.local,
                    candidate.source.plugin.to_ascii_lowercase(),
                ))
        }) {
            keys.extend(candidate.closure_form_keys.iter().map(|key| StableFormKey {
                local: key.local,
                plugin: key.plugin.to_ascii_lowercase(),
            }));
        }
    }
    reachable
}

pub fn restrict_shared_rig_idle_claims(
    families: &mut [CreatureMotionFamilyEvidence],
    reachable: &BTreeMap<RigFamilyKey, BTreeSet<StableFormKey>>,
) {
    for family in families
        .iter_mut()
        .filter(|family| model_key(&family.rig.skeleton_path).starts_with("characters/"))
    {
        for kf in &mut family.kf_evidence {
            kf.idle_claims.retain(|claim| {
                reachable.get(&family.rig).is_some_and(|keys| {
                    keys.contains(&StableFormKey {
                        local: claim.source_idle.local,
                        plugin: claim.source_idle.plugin.to_ascii_lowercase(),
                    })
                })
            });
        }
    }
}

pub fn selected_source_idle_routes(
    family: &super::recipe::CreatureFamilyRecipeJob,
) -> Vec<(StableFormKey, String)> {
    family
        .required_motion
        .iter()
        .filter(|role| role.role == super::motion::MotionRole::ScriptedIdle)
        .flat_map(|role| &role.candidates)
        .flat_map(|candidate| {
            candidate
                .idle_claims
                .iter()
                .map(|claim| (claim.source_idle.clone(), candidate.source_kf.clone()))
        })
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

fn model_key(path: &str) -> String {
    let path = path.replace('\\', "/").to_ascii_lowercase();
    path.strip_prefix("meshes/").unwrap_or(&path).to_string()
}

pub fn attach_source_idle_claims(
    sources: &[LegacyRecordSource<'_>],
    families: &mut [CreatureMotionFamilyEvidence],
    interner: &StringInterner,
) -> Result<(), ConversionError> {
    let mut winners = BTreeMap::new();
    for source in sources
        .iter()
        .filter(|source| source.record.sig.as_str() == "IDLE")
    {
        let key = StableFormKey {
            local: source.record.form_key.local,
            plugin: interner
                .resolve(source.record.form_key.plugin)
                .ok_or_else(|| ConversionError::InvalidData("source IDLE plugin is unavailable".to_string()))?
                .to_ascii_lowercase(),
        };
        let previous = winners
            .entry((source.provenance.game, key))
            .or_insert(source);
        if source.provenance.precedence >= previous.provenance.precedence {
            *previous = source;
        }
    }
    let mut claims = BTreeMap::<_, Vec<_>>::new();
    for ((game, key), source) in winners {
        let Some(path) = source
            .record
            .fields
            .iter()
            .find(|field| field.sig.as_str() == "MODL")
            .and_then(|field| match field.value {
                FieldValue::String(value) => interner.resolve(value),
                _ => None,
            })
        else {
            continue;
        };
        if path.to_ascii_lowercase().ends_with(".kf") {
            let data = source.record.fields.iter().find(|field| field.sig.as_str() == "DATA");
            let count = |name: &str, offset: usize| -> Result<u8, ConversionError> {
                let value = match data.map(|field| &field.value) {
                    Some(FieldValue::Struct(fields)) => fields.iter().find(|(key, _)| interner.resolve(*key) == Some(name)).map(|(_, value)| value),
                    Some(FieldValue::Bytes(bytes)) => return bytes.get(offset).copied().ok_or_else(|| ConversionError::InvalidData(format!("source IDLE {key} has truncated DATA"))),
                    None => return Ok(0),
                    _ => return Err(ConversionError::InvalidData(format!("source IDLE {key} has undecodable DATA"))),
                };
                match value {
                    Some(FieldValue::Uint(value)) => u8::try_from(*value).map_err(|_| ConversionError::InvalidData(format!("source IDLE {key} {name} exceeds one byte"))),
                    Some(FieldValue::Int(value)) => u8::try_from(*value).map_err(|_| ConversionError::InvalidData(format!("source IDLE {key} {name} exceeds one byte"))),
                    None => Ok(0),
                    _ => Err(ConversionError::InvalidData(format!("source IDLE {key} has non-numeric {name}"))),
                }
            };
            let claim = IdleClaimEvidence { source_idle:key.clone(), source_group: count("AnimationGroupSection", 0)? & 0x3f, looping_min:count("LoopingMin", 1)?, looping_max:count("LoopingMax", 2)?, ancestry:Vec::new() };
            claims.entry((game, model_key(path))).or_default().push(claim);
        }
    }
    for family in families {
        for kf in &mut family.kf_evidence {
            if let Some(idles) = claims.get(&(family.rig.game, model_key(&kf.source_kf))) {
                for claim in idles {
                    if let Some(existing) = kf
                        .idle_claims
                        .iter_mut()
                        .find(|existing| existing.source_idle == claim.source_idle)
                    {
                        existing.source_group = claim.source_group;
                        existing.looping_min = claim.looping_min;
                        existing.looping_max = claim.looping_max;
                    } else {
                        kf.idle_claims.push(claim.clone());
                    }
                }
            }
        }
    }
    Ok(())
}

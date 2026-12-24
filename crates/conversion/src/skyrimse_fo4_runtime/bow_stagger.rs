use conv_core::error::ConversionError;
use std::collections::{BTreeMap, HashSet};

use serde::Serialize;

use super::raw::{RawRecord, Reader, f32_at, u32_at};
use conv_legacy_model::ids::FormKey;
use crate::run::{ConversionRun, SkyrimCreatureReservedRecordKind};
use crate::source_rig::TargetFormKey;
use conv_legacy_model::sym::StringInterner;

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ProjectedRaceStagger {
    pub(crate) race: TargetFormKey,
    pub(crate) attacks: Vec<ProjectedAttackStagger>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub(crate) struct ProjectedAttackStagger {
    pub(crate) event: String,
    pub(crate) source_event: String,
    pub(crate) stagger: f32,
}

#[derive(Default, Serialize)]
pub(crate) struct BowStaggerOutput {
    weapons: Vec<SourceWeaponStagger>,
    races: Vec<SourceRaceStagger>,
    armor: Vec<SourceArmorRating>,
    settings: BTreeMap<String, f32>,
}

impl BowStaggerOutput {
    pub(crate) fn is_empty(&self) -> bool {
        self.weapons.is_empty() && self.races.is_empty() && self.armor.is_empty()
    }
}

#[derive(PartialEq, Serialize)]
struct SourceWeaponStagger {
    weapon: String,
    source_weapon: String,
    animation_type: u8,
    stagger: f32,
}

#[derive(PartialEq, Serialize)]
struct SourceRaceStagger {
    race: String,
    source_race: String,
    mass: f32,
    attacks: Vec<ProjectedAttackStagger>,
}

#[derive(PartialEq, Serialize)]
struct SourceArmorRating {
    armor: String,
    source_armor: String,
    armor_rating: f32,
}

// Skyrim's executable supplies these defaults when no winning GMST overrides them.
const SOURCE_SETTINGS: [(&str, f32); 13] = [
    ("fStaggerPlayerMassMult", 2.0),
    ("fStaggerMassMult", 1.0),
    ("fStaggerMassBase", 0.0),
    ("fStaggerMassOffsetBase", 3.0),
    ("fStaggerMassOffsetMult", 0.15),
    ("fStaggerBlockAttackShieldMult", -0.005),
    ("fStaggerBlockAttackShieldBase", 1.0),
    ("fStaggerBlockMult", 0.005),
    ("fStaggerBlockBase", 0.5),
    ("fStagger1WeapAR", 10.0),
    ("fStaggerDaggerAR", 5.0),
    ("fStagger2WeapAR", 15.0),
    ("fStaggerBowAR", 5.0),
];

pub(crate) fn prepare_bow_stagger_output(
    run: &ConversionRun,
    reader: &Reader<'_>,
) -> Result<BowStaggerOutput, ConversionError> {
    let mappings = &run
        .mapper_state
        .as_ref()
        .ok_or(ConversionError::InvalidData("Bow stagger mapper is unavailable".into()))?
        .source_to_target;
    let output_plugin = run.interner.intern(&run.config.output_plugin_name);
    let mut weapons = BTreeMap::new();
    let mut armor = BTreeMap::new();
    for sig in [*b"WEAP", *b"ARMO"] {
        for source_key in reader.source_keys(sig) {
            let Some(target_key) = mappings
                .get(&source_key)
                .filter(|key| key.plugin == output_plugin)
            else {
                continue;
            };
            let Some(target) = reader.target(*target_key) else {
                continue;
            };
            if target.deleted() {
                continue;
            }
            if target.sig != sig {
                return Err(ConversionError::InvalidData(format!(
                    "Bow stagger source {} mapped to the wrong target record type",
                    source_key.format(&run.interner)
                )));
            }
            let source = reader.source(source_key)?;
            if source.deleted() {
                continue;
            }
            let target_name = catalog_key(*target_key, &run.interner);
            if sig == *b"WEAP" {
                let source = resolve_weapon_template(source, |key| reader.source(key))?;
                let (animation_type, stagger) = weapon_stagger(&source)?;
                let row = SourceWeaponStagger {
                    weapon: target_name.clone(),
                    source_weapon: catalog_key(source_key, &run.interner),
                    animation_type,
                    stagger,
                };
                if weapons.insert(target_name.clone(), row).is_some() {
                    return Err(ConversionError::Conflict(format!(
                        "Bow stagger weapon {target_name} has duplicate source mappings"
                    )));
                }
            } else {
                let row = SourceArmorRating {
                    armor: target_name.clone(),
                    source_armor: catalog_key(source_key, &run.interner),
                    armor_rating: armor_rating(&source)?,
                };
                if armor.insert(target_name.clone(), row).is_some() {
                    return Err(ConversionError::Conflict(format!(
                        "Bow stagger armor {target_name} has duplicate source mappings"
                    )));
                }
            }
        }
    }
    let mut races = BTreeMap::new();
    for projected in &run.legacy.skyrim_bow_stagger_races {
        let target_key = FormKey {
            local: projected.race.local,
            plugin: run.interner.intern(&projected.race.plugin),
        };
        if target_key.plugin != output_plugin {
            return Err(ConversionError::InvalidData("Bow stagger race belongs to a target donor plugin".into()));
        }
        let source_key = run
            .skyrim_creature_record_reservations()
            .iter()
            .find(|row| {
                row.kind == SkyrimCreatureReservedRecordKind::Race && row.target == target_key
            })
            .map(|row| row.source)
            .ok_or(ConversionError::InvalidData("Bow stagger race has no source-owned creature reservation".into()))?;
        let target = reader
            .target(target_key)
            .filter(|record| record.sig == *b"RACE" && !record.deleted())
            .ok_or(ConversionError::InvalidData("Bow stagger race has no live emitted RACE".into()))?;
        let events: HashSet<_> = target.all(b"ATKE").map(crate::session::zstring).collect();
        for attack in &projected.attacks {
            if !attack.stagger.is_finite() || !events.contains(&attack.event) {
                return Err(ConversionError::InvalidData(format!(
                    "Bow stagger projected attack {} is not preserved in its target RACE",
                    attack.event
                )));
            }
        }
        let source = reader.source(source_key)?;
        let name = catalog_key(target_key, &run.interner);
        let row = SourceRaceStagger {
            race: name.clone(),
            source_race: catalog_key(source_key, &run.interner),
            mass: race_mass(&source)?,
            attacks: projected.attacks.clone(),
        };
        if let Some(previous) = races.insert(name.clone(), row) {
            if races.get(&name) != Some(&previous) {
                return Err(ConversionError::Conflict(format!(
                    "Bow stagger race {name} has conflicting projected attacks"
                )));
            }
        }
    }
    let mut settings: BTreeMap<_, _> = SOURCE_SETTINGS
        .into_iter()
        .map(|(name, value)| (name.to_string(), value))
        .collect();
    let mut overrides = HashSet::new();
    for key in reader.source_keys(*b"GMST") {
        let source = reader.source(key)?;
        if source.deleted() {
            continue;
        }
        let Some(name) = source.eid() else {
            continue;
        };
        let Some((canonical, _)) = SOURCE_SETTINGS
            .iter()
            .find(|(setting, _)| setting.eq_ignore_ascii_case(&name))
        else {
            continue;
        };
        if !overrides.insert(*canonical) {
            return Err(ConversionError::Conflict(format!(
                "Bow stagger setting {canonical} has conflicting winning records"
            )));
        }
        settings.insert(
            (*canonical).into(),
            scalar_float(source.first(b"DATA"), canonical)?,
        );
    }
    Ok(BowStaggerOutput {
        weapons: weapons.into_values().collect(),
        races: races.into_values().collect(),
        armor: armor.into_values().collect(),
        settings,
    })
}

fn resolve_weapon_template(
    mut source: RawRecord,
    mut read: impl FnMut(FormKey) -> Result<RawRecord, ConversionError>,
) -> Result<RawRecord, ConversionError> {
    let mut visited = HashSet::new();
    loop {
        if source.sig != *b"WEAP" || source.deleted() || !visited.insert(source.key) {
            return Err(ConversionError::InvalidData("Bow stagger weapon template is cyclic or not a live WEAP".into()));
        }
        match source.first(b"CNAM") {
            None => return Ok(source),
            Some(data) if data.len() == 4 => match source.form_at(data, 0) {
                Some(key) if key.local != 0 => source = read(key)?,
                _ => return Ok(source),
            },
            _ => return Err(ConversionError::InvalidData("Bow stagger weapon template is not a resolved source FormKey".into())),
        }
    }
}

/// Skyrim WEAP `DNAM` (100 bytes): animation type at 0, stagger at 96.
fn weapon_stagger(source: &RawRecord) -> Result<(u8, f32), ConversionError> {
    let data = source
        .first(b"DNAM")
        .filter(|data| data.len() == 100)
        .ok_or(ConversionError::InvalidData("Source WEAP DNAM has no supported stagger layout".into()))?;
    let (animation_type, stagger) = (data[0], f32_at(data, 96).unwrap());
    if animation_type > 9 || !stagger.is_finite() {
        return Err(ConversionError::InvalidData("Source WEAP has an invalid animation type or stagger".into()));
    }
    Ok((animation_type, stagger))
}

/// Skyrim RACE `DATA`: base mass at 52.
fn race_mass(source: &RawRecord) -> Result<f32, ConversionError> {
    let mass = source
        .first(b"DATA")
        .filter(|data| data.len() >= 128)
        .and_then(|data| f32_at(data, 52))
        .ok_or(ConversionError::InvalidData("Source RACE DATA has no supported base mass layout".into()))?;
    if source.sig != *b"RACE" || source.deleted() || !mass.is_finite() {
        return Err(ConversionError::InvalidData("Source RACE base mass is invalid".into()));
    }
    Ok(mass)
}

/// Skyrim ARMO `DNAM`: the int32 armor rating (x100).
fn armor_rating(source: &RawRecord) -> Result<f32, ConversionError> {
    let raw = match source.first(b"DNAM") {
        Some(data) if data.len() == 4 => u32_at(data, 0).unwrap(),
        None => 0,
        _ => return Err(ConversionError::InvalidData("Source ARMO DNAM is not an armor rating".into())),
    };
    // The source loader copies DNAM; CalcStagger consumes its low uint16 at 0.01 scale.
    Ok((raw as u16) as f32 * 0.01)
}

fn scalar_float(value: Option<&[u8]>, label: &str) -> Result<f32, ConversionError> {
    let number = value
        .filter(|data| data.len() == 4)
        .and_then(|data| f32_at(data, 0))
        .ok_or_else(|| ConversionError::InvalidData(format!("{label} is not a source float")))?;
    number
        .is_finite()
        .then_some(number)
        .ok_or_else(|| ConversionError::InvalidData(format!("{label} is not finite")))
}

fn catalog_key(key: FormKey, interner: &StringInterner) -> String {
    format!(
        "{:06X}:{}",
        key.local,
        interner.resolve(key.plugin).unwrap()
    )
}

#[cfg(test)]
#[path = "bow_stagger_tests.rs"]
mod tests;

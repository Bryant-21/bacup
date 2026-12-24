use conv_core::error::ConversionError;
use std::path::Path;

use serde::Serialize;

use conv_legacy_model::ids::{FormKey, SigCode};
use conv_legacy_model::record::{FieldValue, Record, RecordFlags};
use crate::run::ConversionRun;
use crate::source_read::{iter_form_keys_of_sig, read_record_relayout_by_form_key};
use conv_legacy_model::sym::StringInterner;
use crate::game::Game;

#[derive(Serialize)]
struct SourceWeapon {
    weapon: String,
    animation_type: u8,
    dwarven_crossbow: bool,
}

#[derive(Serialize)]
struct SourceAmmo {
    ammo: String,
    non_bolt: bool,
    damage: f32,
    projectile: String,
}

#[derive(Serialize)]
pub(crate) struct WeaponRuntimeOutput {
    version: u32,
    source_game: &'static str,
    weapons: Vec<SourceWeapon>,
    ammunition: Vec<SourceAmmo>,
    #[serde(skip_serializing_if = "super::bow_stagger::BowStaggerOutput::is_empty")]
    bow_stagger: super::bow_stagger::BowStaggerOutput,
    #[serde(skip)]
    plugin: String,
}

impl WeaponRuntimeOutput {
    pub(crate) fn write(&self, mod_path: &Path) -> Result<u32, ConversionError> {
        let directory = mod_path.join(crate::game::NORTHERN_FABLES_RUNTIME_DIR).join("Weapons");
        let path = directory.join(format!("{}.json", self.plugin));
        std::fs::create_dir_all(&directory).map_err(ConversionError::external)?;
        let bytes = serde_json::to_vec_pretty(self).map_err(ConversionError::external)?;
        std::fs::write(path, bytes).map_err(ConversionError::external)?;
        Ok(1)
    }
}

pub(crate) fn prepare_weapon_runtime_output(
    run: &ConversionRun,
) -> Result<Option<WeaponRuntimeOutput>, ConversionError> {
    if run.source != Game::SkyrimSe || run.target != Game::Fo4 {
        return Ok(None);
    }
    let mapper = run
        .mapper_state
        .as_ref()
        .ok_or(ConversionError::InvalidData("Source weapon mapper is unavailable".into()))?;
    let output_plugin = run.interner.intern(&run.config.output_plugin_name);
    let mut weapons = std::collections::BTreeMap::new();
    for source_key in iter_form_keys_of_sig(run.source_handle_id, SigCode(*b"WEAP"), &run.interner).map_err(ConversionError::external)?
    {
        let Some(target_key) = mapper
            .source_to_target
            .get(&source_key)
            .filter(|target| target.plugin == output_plugin)
        else {
            continue;
        };
        let Some(target) = run
            .read_target_record_if_available(*target_key).map_err(ConversionError::external)?
        else {
            continue;
        };
        if target.flags.contains(RecordFlags::DELETED) {
            continue;
        }
        if target.sig.0 != *b"WEAP" {
            return Err(ConversionError::InvalidData(format!(
                "Source weapon {} mapped to a non-WEAP",
                source_key.format(&run.interner)
            )));
        }
        let read_source = |key: FormKey| {
            read_record_relayout_by_form_key(
                run.source_handle_id,
                &key,
                &run.schema_source,
                &run.interner,
                None,
            ).map_err(ConversionError::external)
        };
        let profile = source_weapon_profile(read_source(source_key)?, &run.interner, read_source)
            .map_err(|error| {
            format!(
                "Source weapon {}: {error}",
                source_key.format(&run.interner)
            )
        })?;
        let weapon = runtime_key(*target_key, &run.interner);
        if weapons
            .insert(weapon.clone(), profile)
            .is_some_and(|previous| previous != profile)
        {
            return Err(ConversionError::Conflict(format!(
                "Converted source weapon {weapon} has conflicting source animation profiles"
            )));
        }
    }
    let mut ammunition = std::collections::BTreeMap::new();
    for source_key in iter_form_keys_of_sig(run.source_handle_id, SigCode(*b"AMMO"), &run.interner).map_err(ConversionError::external)?
    {
        let Some(target_key) = mapper
            .source_to_target
            .get(&source_key)
            .filter(|target| target.plugin == output_plugin)
        else {
            continue;
        };
        let Some(target) = run
            .read_target_record_if_available(*target_key).map_err(ConversionError::external)?
        else {
            continue;
        };
        if target.flags.contains(RecordFlags::DELETED) {
            continue;
        }
        let source = read_record_relayout_by_form_key(
            run.source_handle_id,
            &source_key,
            &run.schema_source,
            &run.interner,
            None,
        ).map_err(ConversionError::external)?;
        let (non_bolt, damage) = source_ammo_profile(&source)?;
        // The schema decoder leaves a real FO4 AMMO DNAM as Bytes, so this arm reads it at the raw offsets.
        let (projectile, target_damage) = match field(&target, b"DNAM") {
            Some(FieldValue::Struct(dnam)) => {
                let target_field = |name: &str| {
                    dnam.iter().find_map(|(key, value)| {
                        run.interner
                            .resolve(*key)
                            .is_some_and(|key| normalize(key) == name)
                            .then_some(value)
                    })
                };
                let Some(FieldValue::FormKey(projectile)) = target_field("projectile") else {
                    return Err(ConversionError::InvalidData("Converted source ammunition has no resolved projectile".into()));
                };
                let target_damage = match target_field("damage") {
                    Some(FieldValue::Float(value)) => Some(*value),
                    _ => None,
                };
                (*projectile, target_damage)
            }
            Some(FieldValue::Bytes(dnam)) if dnam.len() == 16 => {
                let raw = super::super::raw::read(run, |reader| {
                    reader.target(*target_key).ok_or_else(|| ConversionError::InvalidData("no raw target".to_string()))
                })?;
                let dnam = raw.first(b"DNAM").unwrap();
                let Some(projectile) = raw.form_at(dnam, 0) else {
                    return Err(ConversionError::InvalidData("Converted source ammunition has no resolved projectile".into()));
                };
                (projectile, super::super::raw::f32_at(dnam, 8))
            }
            _ => return Err(ConversionError::InvalidData("Converted source ammunition has no target DNAM".into())),
        };
        let projectile = &projectile;
        if target.sig.0 != *b"AMMO"
            || target_damage != Some(damage)
            || run
                .read_target_record_if_available(*projectile).map_err(ConversionError::external)?
                .is_none_or(|record| {
                    record.sig.0 != *b"PROJ" || record.flags.contains(RecordFlags::DELETED)
                })
        {
            return Err(ConversionError::InvalidData(format!(
                "Converted source ammunition {} changed source damage or lost its projectile",
                target_key.format(&run.interner)
            )));
        }
        let key = runtime_key(*target_key, &run.interner);
        if ammunition
            .insert(
                key.clone(),
                SourceAmmo {
                    ammo: key,
                    non_bolt,
                    damage,
                    projectile: runtime_key(*projectile, &run.interner),
                },
            )
            .is_some()
        {
            return Err(ConversionError::Conflict("Converted source ammunition has duplicate target mappings".into()));
        }
    }
    Ok(Some(WeaponRuntimeOutput {
        version: 1,
        source_game: "skyrimse",
        weapons: weapons
            .into_iter()
            .map(
                |(weapon, (animation_type, dwarven_crossbow))| SourceWeapon {
                    weapon,
                    animation_type,
                    dwarven_crossbow,
                },
            )
            .collect(),
        ammunition: ammunition.into_values().collect(),
        bow_stagger: super::bow_stagger::prepare_bow_stagger_output(run)?,
        plugin: run.config.output_plugin_name.clone(),
    }))
}

fn source_ammo_profile(source: &Record) -> Result<(bool, f32), ConversionError> {
    if source.sig.0 != *b"AMMO" || source.flags.contains(RecordFlags::DELETED) {
        return Err(ConversionError::InvalidData("Source ammunition must be a live source AMMO".into()));
    }
    let Some(FieldValue::Bytes(data)) = field(source, b"DATA") else {
        return Err(ConversionError::InvalidData("Source ammunition requires source DATA bytes".into()));
    };
    if !matches!(data.len(), 16 | 20) {
        return Err(ConversionError::Unsupported("Source ammunition has an unsupported source DATA layout".into()));
    }
    let flags = u32::from_le_bytes(data[4..8].try_into().unwrap());
    let damage = f32::from_le_bytes(data[8..12].try_into().unwrap());
    if !damage.is_finite() || damage < 0.0 {
        return Err(ConversionError::InvalidData("Source ammunition has invalid source damage".into()));
    }
    Ok((flags & 4 != 0, damage))
}

fn source_weapon_profile(
    mut source: Record,
    interner: &StringInterner,
    mut read_source: impl FnMut(FormKey) -> Result<Record, ConversionError>,
) -> Result<(u8, bool), ConversionError> {
    let mut seen = std::collections::HashSet::new();
    loop {
        if source.sig.0 != *b"WEAP"
            || source.flags.contains(RecordFlags::DELETED)
            || !seen.insert(source.form_key)
        {
            return Err(
                ConversionError::InvalidData("Weapon template chain is cyclic or does not resolve to a live WEAP".into()),
            );
        }
        match field(&source, b"CNAM") {
            Some(FieldValue::FormKey(key)) if key.local != 0 => {
                source = read_source(*key)?;
                continue;
            }
            None
            | Some(FieldValue::None | FieldValue::Uint(0) | FieldValue::Int(0))
            | Some(FieldValue::FormKey(_)) => {}
            _ => return Err(ConversionError::InvalidData("Weapon template is not a resolved source FormKey".into())),
        }
        let animation_type = match field(&source, b"DNAM") {
            Some(FieldValue::Bytes(bytes)) if bytes.len() == 100 => Some(u64::from(bytes[0])),
            Some(FieldValue::Struct(fields)) => fields.iter().find_map(|(key, value)| {
                if !interner
                    .resolve(*key)
                    .is_some_and(|key| normalize(key) == "animationtype")
                {
                    return None;
                }
                match value {
                    FieldValue::Uint(value) => Some(*value),
                    FieldValue::Int(value) => u64::try_from(*value).ok(),
                    _ => None,
                }
            }),
            _ => None,
        }
        .filter(|value| *value <= 9)
        .ok_or(ConversionError::InvalidData("Weapon DNAM has no valid source animation type (0..9)".into()))?;
        let dwarven_crossbow = match field(&source, b"KWDA") {
            None => false,
            Some(FieldValue::List(keywords)) => keywords.iter().any(|keyword| {
                matches!(keyword, FieldValue::FormKey(key) if key.local == 0x15992 &&
                    interner.resolve(key.plugin).is_some_and(|plugin| plugin.eq_ignore_ascii_case("Dawnguard.esm")))
            }),
            _ => return Err(ConversionError::InvalidData("Weapon keywords are not resolved source FormKeys".into())),
        };
        if dwarven_crossbow && animation_type != 9 {
            return Err(
                ConversionError::InvalidData("Dwarven crossbow keyword is attached to a non-crossbow source category".into()),
            );
        }
        return Ok((animation_type as u8, dwarven_crossbow));
    }
}

fn runtime_key(key: FormKey, interner: &StringInterner) -> String {
    format!(
        "{:06X}:{}",
        key.local,
        interner.resolve(key.plugin).unwrap()
    )
}

fn field<'a>(record: &'a Record, signature: &[u8; 4]) -> Option<&'a FieldValue> {
    record
        .fields
        .iter()
        .find(|entry| &entry.sig.0 == signature)
        .map(|entry| &entry.value)
}

fn normalize(value: &str) -> String {
    value
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .flat_map(char::to_lowercase)
        .collect()
}


use conv_core::error::ConversionError;
use std::path::Path;

use serde::Serialize;

use super::raw::{self, RawRecord, f32_at, u32_at};
use conv_legacy_model::ids::FormKey;
use crate::run::ConversionRun;
use conv_legacy_model::sym::StringInterner;
use crate::game::Game;
use conv_translate::ranged::{CatalogAmmo as SourceAmmo, CatalogWeapon as SourceWeapon};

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
        let directory = mod_path.join(conv_translate::ranged::CATALOG_DIR);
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
    raw::read(run, |reader| {
        let mut weapons = std::collections::BTreeMap::new();
        for source_key in reader.source_keys(*b"WEAP") {
            let Some(target_key) = mapper
                .source_to_target
                .get(&source_key)
                .filter(|target| target.plugin == output_plugin)
            else {
                continue;
            };
            let Some(target) = reader.target(*target_key) else {
                continue;
            };
            if target.deleted() {
                continue;
            }
            if target.sig != *b"WEAP" {
                return Err(ConversionError::InvalidData(format!(
                    "Source weapon {} mapped to a non-WEAP",
                    source_key.format(&run.interner)
                )));
            }
            let profile =
                source_weapon_profile(reader.source(source_key)?, &run.interner, |key| {
                    reader.source(key)
                })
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
        for source_key in reader.source_keys(*b"AMMO") {
            let Some(target_key) = mapper
                .source_to_target
                .get(&source_key)
                .filter(|target| target.plugin == output_plugin)
            else {
                continue;
            };
            let Some(target) = reader.target(*target_key) else {
                continue;
            };
            if target.deleted() {
                continue;
            }
            let (non_bolt, damage) = source_ammo_profile(&reader.source(source_key)?)?;
            // FO4 AMMO DNAM: projectile, flags, 3 unknown bytes, damage, health.
            let Some(dnam) = target.first(b"DNAM").filter(|dnam| dnam.len() == 16) else {
                return Err(ConversionError::InvalidData("Converted source ammunition has no target DNAM".into()));
            };
            let Some(projectile) = target.form_at(dnam, 0) else {
                return Err(ConversionError::InvalidData("Converted source ammunition has no resolved projectile".into()));
            };
            if target.sig != *b"AMMO"
                || f32_at(dnam, 8) != Some(damage)
                || reader
                    .target(projectile)
                    .is_none_or(|record| record.sig != *b"PROJ" || record.deleted())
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
                        projectile: runtime_key(projectile, &run.interner),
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
            bow_stagger: super::bow_stagger::prepare_bow_stagger_output(run, reader)?,
            plugin: run.config.output_plugin_name.clone(),
        }))
    })
}

/// Skyrim AMMO `DATA`: projectile, flags (4 = non-bolt), damage, value[, weight].
fn source_ammo_profile(source: &RawRecord) -> Result<(bool, f32), ConversionError> {
    if source.sig != *b"AMMO" || source.deleted() {
        return Err(ConversionError::InvalidData("Source ammunition must be a live source AMMO".into()));
    }
    let Some(data) = source.first(b"DATA") else {
        return Err(ConversionError::InvalidData("Source ammunition requires source DATA bytes".into()));
    };
    if !matches!(data.len(), 16 | 20) {
        return Err(ConversionError::Unsupported("Source ammunition has an unsupported source DATA layout".into()));
    }
    let flags = u32_at(data, 4).unwrap();
    let damage = f32_at(data, 8).unwrap();
    if !damage.is_finite() || damage < 0.0 {
        return Err(ConversionError::InvalidData("Source ammunition has invalid source damage".into()));
    }
    Ok((flags & 4 != 0, damage))
}

/// Skyrim WEAP: `CNAM` template, `DNAM` (100 bytes, animation type first), `KWDA`.
fn source_weapon_profile(
    mut source: RawRecord,
    interner: &StringInterner,
    mut read_source: impl FnMut(FormKey) -> Result<RawRecord, ConversionError>,
) -> Result<(u8, bool), ConversionError> {
    let mut seen = std::collections::HashSet::new();
    loop {
        if source.sig != *b"WEAP" || source.deleted() || !seen.insert(source.key) {
            return Err(
                ConversionError::InvalidData("Weapon template chain is cyclic or does not resolve to a live WEAP".into()),
            );
        }
        match source.first(b"CNAM") {
            None => {}
            Some(data) if data.len() == 4 => {
                if let Some(key) = source.form_at(data, 0).filter(|key| key.local != 0) {
                    source = read_source(key)?;
                    continue;
                }
            }
            _ => return Err(ConversionError::InvalidData("Weapon template is not a resolved source FormKey".into())),
        }
        let animation_type = source
            .first(b"DNAM")
            .filter(|data| data.len() == 100)
            .map(|data| data[0])
            .filter(|value| *value <= 9)
            .ok_or(ConversionError::InvalidData("Weapon DNAM has no valid source animation type (0..9)".into()))?;
        let dwarven_crossbow = match source.first(b"KWDA") {
            None => false,
            Some(data) if data.len() % 4 == 0 => data
                .chunks_exact(4)
                .filter_map(|raw| source.form_at(raw, 0))
                .any(|key| {
                    key.local == 0x15992
                        && interner
                            .resolve(key.plugin)
                            .is_some_and(|plugin| plugin.eq_ignore_ascii_case("Dawnguard.esm"))
                }),
            _ => return Err(ConversionError::InvalidData("Weapon keywords are not resolved source FormKeys".into())),
        };
        if dwarven_crossbow && animation_type != 9 {
            return Err(
                ConversionError::InvalidData("Dwarven crossbow keyword is attached to a non-crossbow source category".into()),
            );
        }
        return Ok((animation_type, dwarven_crossbow));
    }
}

fn runtime_key(key: FormKey, interner: &StringInterner) -> String {
    format!(
        "{:06X}:{}",
        key.local,
        interner.resolve(key.plugin).unwrap()
    )
}

#[cfg(test)]
#[path = "weapons_runtime_publication_tests.rs"]
mod publication_tests;

#[cfg(test)]
mod tests {
    use super::*;

    fn record(interner: &StringInterner, sig: &[u8; 4], local: u32, subs: Vec<(&[u8; 4], Vec<u8>)>) -> RawRecord {
        let files = ["Skyrim.esm", "Dawnguard.esm"].map(|name| interner.intern(name));
        RawRecord::new(sig, FormKey { local, plugin: files[0] }, subs, &files)
    }

    #[test]
    fn source_ammunition_preserves_source_arrow_bolt_type_and_damage() {
        let interner = StringInterner::new();
        for (length, flags, non_bolt) in [(16, 4u32, true), (20, 0, false), (20, 7, true)] {
            let mut bytes = vec![0; length];
            bytes[4..8].copy_from_slice(&flags.to_le_bytes());
            bytes[8..12].copy_from_slice(&8.0f32.to_le_bytes());
            let ammo = record(&interner, b"AMMO", 0x1397d, vec![(b"DATA", bytes)]);
            assert_eq!((source_ammo_profile(&ammo)).unwrap(), (non_bolt, 8.0));
        }
        for damage in [f32::NAN, f32::INFINITY, -1.0] {
            let mut bytes = vec![0; 16];
            bytes[8..12].copy_from_slice(&damage.to_le_bytes());
            assert!(source_ammo_profile(&record(&interner, b"AMMO", 1, vec![(b"DATA", bytes)])).is_err());
        }
        assert!(source_ammo_profile(&record(&interner, b"AMMO", 1, vec![(b"DATA", vec![0; 15])])).is_err());
    }

    #[test]
    fn source_weapon_types_use_source_data_and_reject_other_layouts() {
        let interner = StringInterner::new();
        for animation_type in 0..=9 {
            let mut bytes = vec![0; 100];
            bytes[0] = animation_type;
            let weapon = record(&interner, b"WEAP", 0x12eb7, vec![(b"DNAM", bytes)]);
            assert_eq!((source_weapon_profile(weapon, &interner, |_| panic!("No template"))).unwrap(), (animation_type, false));
        }
        for bytes in [vec![1; 99], vec![1; 204], vec![10; 100]] {
            let weapon = record(&interner, b"WEAP", 0x12eb7, vec![(b"DNAM", bytes)]);
            assert!(source_weapon_profile(weapon, &interner, |_| panic!("No template")).is_err());
        }
    }

    #[test]
    fn source_weapon_templates_override_stale_local_data_and_reject_cycles() {
        let interner = StringInterner::new();
        let dnam = |animation_type| {
            let mut bytes = vec![0; 100];
            bytes[0] = animation_type;
            bytes
        };
        let child = record(&interner, b"WEAP", 1, vec![(b"DNAM", dnam(1)), (b"CNAM", 2u32.to_le_bytes().to_vec())]);
        let parent = record(&interner, b"WEAP", 2, vec![(b"DNAM", dnam(9)), (b"KWDA", 0x0101_5992u32.to_le_bytes().to_vec())]);
        assert_eq!((source_weapon_profile(child.clone(), &interner, |requested| {
                assert_eq!(requested, child.form(2).unwrap());
                Ok(parent.clone())
            })).unwrap(), (9, true));
        let mut cyclic = parent.clone();
        cyclic.subs.push((*b"CNAM", 1u32.to_le_bytes().to_vec().into()));
        assert!(
            source_weapon_profile(child.clone(), &interner, |requested| {
                Ok(if requested.local == 1 { child.clone() } else { cyclic.clone() })
            })
            .is_err()
        );
    }
}

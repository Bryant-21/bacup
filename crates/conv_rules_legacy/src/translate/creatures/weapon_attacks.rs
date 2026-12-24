use conv_core::error::ConversionError;
use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use conv_legacy_model::ids::FormKey;
use conv_anims::weapon_events::{
    WeaponAnimationFields, WeaponPerspective, decode_weapon_animation_fields,
    source_weapon_clip_candidates,
};
use conv_legacy_model::record::{FieldValue, Record};
use conv_legacy_model::sym::StringInterner;

use super::attack_chains::{first_source_next_attack, source_default_attack_group};
use super::legacy::LegacyRecordSource;
use super::catalog::{
    CreatureCorpusPlan, CreatureDisposition, StableFormKey,
};
use super::dependencies::{
    DependencyReferenceResolution, FnvFo3CreatureDependencyRegistry, RuntimeDependencyRecordReceipt,
};
use super::motion::CreatureMotionFamilyEvidence;

#[path = "animation_channels.rs"]
mod animation_channels;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CreatureWeaponAttackEvidence {
    pub source: StableFormKey,
    pub animation: WeaponAnimationFields,
    pub embedded_weapon_node: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub held_weapon_node: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub equipment_group: Option<StableFormKey>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub equipment_index: Option<u8>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attack_animation_groups: Vec<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_path: Option<String>,
    /// The Oblivion `WEAP.DATA` type (0-3 melee, 4 staff, 5 bow); Oblivion has no FNV `DNAM`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oblivion_kind: Option<u32>,
}

impl CreatureWeaponAttackEvidence {
    pub fn is_ranged(&self) -> bool {
        self.oblivion_kind.map_or(self.animation.animation_type >= 3, |kind| kind >= OBLIVION_STAFF)
    }

    pub fn fo4_animation_type(&self) -> u8 {
        match self.oblivion_kind {
            Some(OBLIVION_BOW) => conv_translate::ranged::BOW,
            Some(OBLIVION_STAFF) => conv_translate::ranged::STAFF,
            _ => conv_rules_fo76::weap_data::legacy_animation_type(self.animation.animation_type),
        }
    }

    pub fn matches_clip(&self, source_kf: &str, sequence_name: &str) -> bool {
        let leaf = source_kf
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or(source_kf)
            .to_ascii_lowercase();
        let stem = leaf.strip_suffix(".kf").unwrap_or(&leaf);
        // Oblivion bow attacks are `bowattack`/`attackbow` (aimed `up`/`down`); staff attacks `staffattack<side>`.
        match self.oblivion_kind {
            Some(OBLIVION_BOW) => {
                let aimed = stem.strip_suffix("up").or_else(|| stem.strip_suffix("down")).unwrap_or(stem);
                return matches!(aimed, "bowattack" | "attackbow");
            }
            Some(OBLIVION_STAFF) => return stem.starts_with("staffattack"),
            _ => {}
        }
        if self.animation.animation_type <= 2
            && let Some((group @ 92..=96, _)) = exact_source_attack_group(source_kf, sequence_name)
            && let Some(prefix) = source_weapon_prefix(self.animation.animation_type)
        {
            return attack_variant_matches(
                stem,
                &format!("{prefix}{}", source_attack_group_name(group).unwrap()),
            );
        }
        let default_group = if self.animation.attack_animation == 255 {
            32
        } else {
            self.animation.attack_animation
        };
        let groups = if self.attack_animation_groups.is_empty() {
            std::slice::from_ref(&default_group)
        } else {
            &self.attack_animation_groups
        };
        // FO3 Zeta droid `1hpattack.kf` names its group only in the sequence (`AttackRight`).
        let sequence_stem = SOURCE_ATTACK_PREFIXES.iter().find(|prefix| stem.starts_with(**prefix))
            .map(|prefix| format!("{prefix}{}", sequence_name.to_ascii_lowercase()));
        let stem_matches = |expected: &str| {
            attack_variant_matches(stem, expected)
                || sequence_stem.as_deref().is_some_and(|stem| attack_variant_matches(stem, expected))
        };
        groups.iter().any(|group| {
            let mut animation = self.animation.clone();
            animation.attack_animation = *group;
            if let Some(prefix) = match animation.animation_type {
                0 => Some("h2h"),
                1 => Some("1hm"),
                2 => Some("2hm"),
                10 | 13 => Some("1gt"),
                11 => Some("1lm"),
                12 => Some("1md"),
                _ => None,
            } {
                let Some(attack) = source_attack_group_name(*group) else {
                    return false;
                };
                return stem_matches(&format!("{prefix}{attack}"));
            }
            source_weapon_clip_candidates(&animation, WeaponPerspective::Third).is_ok_and(|clips| {
                clips.iter().any(|clip| {
                    clip.action.is_attack()
                        && clip.source_path.rsplit('/').next().is_some_and(|name| {
                            name.eq_ignore_ascii_case(&leaf)
                                || name.strip_suffix(".kf").is_some_and(|name| {
                                    stem_matches(name) || name.eq_ignore_ascii_case(sequence_name)
                                })
                        })
                })
            })
        })
    }
}

pub const OBLIVION_STAFF: u32 = 4;
pub const OBLIVION_BOW: u32 = 5;

const SOURCE_ATTACK_PREFIXES: [&str; 11] = ["h2h", "1hm", "2hm", "1hp", "2hr", "2ha", "2hh", "2hl", "1gt", "1lm", "1md"];

/// The source KF loader strips named variants at the first underscore (FNV 0x43B851); an underscore right after the
/// weapon prefix (Robobrain `2hl_attackright.kf`) separates the prefix, not a variant.
fn attack_stem(stem: &str) -> String {
    let oblivion = [("handtohand", "h2h"), ("onehand", "1hm"), ("twohand", "2hm")]
        .into_iter().find_map(|(source, target)| stem.strip_prefix(source).map(|rest| format!("{target}{rest}")));
    let stem = oblivion.as_deref().unwrap_or(stem);
    let joined = SOURCE_ATTACK_PREFIXES.iter().find_map(|prefix| {
        stem.strip_prefix(prefix).and_then(|rest| rest.strip_prefix('_')).map(|rest| format!("{prefix}{rest}"))
    });
    let stem = joined.as_deref().unwrap_or(stem);
    stem.split('_').next().unwrap_or_default().to_string()
}

fn attack_variant_matches(stem: &str, expected: &str) -> bool {
    let stem = attack_stem(stem);
    let Some(suffix) = stem.strip_prefix(expected) else {
        return false;
    };
    matches!(suffix, "" | "up" | "down")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceAttackAim {
    Center,
    Up,
    Down,
}

pub fn exact_source_attack_group(
    source_kf: &str,
    sequence_name: &str,
) -> Option<(u8, SourceAttackAim)> {
    [source_kf, sequence_name].into_iter().find_map(|name| {
        let leaf = name.rsplit(['/', '\\']).next()?.to_ascii_lowercase();
        let stem = leaf.strip_suffix(".kf").unwrap_or(&leaf);
        let stem = attack_stem(stem);
        let attack = SOURCE_ATTACK_PREFIXES.into_iter().find_map(|prefix| stem.strip_prefix(prefix))?;
        (0..=u8::MAX).find_map(|group| {
            let name = source_attack_group_name(group)?;
            let aim = match attack.strip_prefix(name)? {
                "" => SourceAttackAim::Center,
                "up" => SourceAttackAim::Up,
                "down" => SourceAttackAim::Down,
                _ => return None,
            };
            Some((group, aim))
        })
    })
}

fn source_attack_group_name(group: u8) -> Option<&'static str> {
    match group {
        26 => Some("attackleft"),
        32 => Some("attackright"),
        38 => Some("attack3"),
        44 => Some("attack4"),
        50 => Some("attack5"),
        56 => Some("attack6"),
        62 => Some("attack7"),
        68 => Some("attack8"),
        74 => Some("attackloop"),
        80 => Some("attackspin"),
        86 => Some("attackspin2"),
        92 => Some("attackpower"),
        93 => Some("attackforwardpower"),
        94 => Some("attackbackpower"),
        95 => Some("attackleftpower"),
        96 => Some("attackrightpower"),
        97 => Some("attackcustom1power"),
        98 => Some("attackcustom2power"),
        99 => Some("attackcustom3power"),
        100 => Some("attackcustom4power"),
        101 => Some("attackcustom5power"),
        102 => Some("placemine"),
        108 => Some("placemine2"),
        114 => Some("attackthrow"),
        120 => Some("attackthrow2"),
        126 => Some("attackthrow3"),
        132 => Some("attackthrow4"),
        138 => Some("attackthrow5"),
        144 => Some("attack9"),
        150 => Some("attackthrow6"),
        156 => Some("attackthrow7"),
        162 => Some("attackthrow8"),
        _ => None,
    }
}

fn source_weapon_prefix(animation_type: u32) -> Option<&'static str> {
    match animation_type {
        0 => Some("h2h"),
        1 => Some("1hm"),
        2 => Some("2hm"),
        3 | 4 => Some("1hp"),
        5 | 7 => Some("2hr"),
        6 => Some("2ha"),
        8 => Some("2hh"),
        9 => Some("2hl"),
        10 | 13 => Some("1gt"),
        11 => Some("1lm"),
        12 => Some("1md"),
        _ => None,
    }
}

pub fn weapon_attack_evidence(
    record: &Record,
    interner: &StringInterner,
) -> Result<CreatureWeaponAttackEvidence, ConversionError> {
    if record.sig.as_str() != "WEAP" {
        return Err(ConversionError::InvalidData("creature attack weapon is not WEAP".to_string()));
    }
    let animation = decode_weapon_animation_fields(record, interner)?;
    if animation.animation_type > 13 {
        return Err(ConversionError::InvalidData(format!(
            "creature attack weapon has unknown animation type {}",
            animation.animation_type
        )));
    }
    let string_field = |sig: &str| {
        record
            .fields
            .iter()
            .find(|entry| entry.sig.as_str() == sig)
            .and_then(|entry| match &entry.value {
                FieldValue::String(value) => interner.resolve(*value).map(str::to_string),
                FieldValue::Bytes(bytes) => {
                    std::str::from_utf8(bytes.split(|byte| *byte == 0).next().unwrap_or_default())
                        .ok()
                        .map(str::to_string)
                }
                _ => None,
            })
            .filter(|name| !name.is_empty())
    };
    Ok(CreatureWeaponAttackEvidence {
        source: stable(record.form_key, interner)?,
        animation,
        equipment_group: None,
        equipment_index: None,
        held_weapon_node: None,
        attack_animation_groups: Vec::new(),
        embedded_weapon_node: string_field("NNAM"),
        model_path: string_field("MODL"),
        oblivion_kind: None,
    })
}

pub fn oblivion_weapon_kind(record: &Record) -> Result<u32, ConversionError> {
    let Some(FieldValue::Bytes(data)) = record.fields.iter().find(|field| field.sig.as_str() == "DATA").map(|field| &field.value) else {
        return Err(ConversionError::InvalidData("Oblivion weapon has no DATA".into()));
    };
    if data.len() != 30 {
        return Err(ConversionError::InvalidData("Oblivion weapon DATA requires 30 bytes".into()));
    }
    let kind = u32::from_le_bytes(data[..4].try_into().unwrap());
    if kind > 5 { return Err(ConversionError::InvalidData(format!("Unknown Oblivion weapon kind {kind}"))); }
    Ok(kind)
}

/// `retargeted` holds the WEAPs a FO3 run retargets onto FNV.esm (no source record of the run): only the
/// inventory weapon lookup reads them.
pub fn load_weapon_attack_evidence(
    catalog: &CreatureCorpusPlan,
    sources: &[LegacyRecordSource<'_>],
    retargeted: &[LegacyRecordSource<'_>],
    dependency: &FnvFo3CreatureDependencyRegistry,
    families: &mut [CreatureMotionFamilyEvidence],
    interner: &StringInterner,
) -> Result<(), ConversionError> {
    let mut winners = BTreeMap::new();
    for source in sources.iter().chain(retargeted) {
        let key = (
            source.provenance.game,
            stable(source.record.form_key, interner)?,
        );
        let current = winners.entry(key).or_insert((0, source.record));
        if source.provenance.precedence >= current.0 {
            *current = (source.provenance.precedence, source.record);
        }
    }
    let mut records_by_game = BTreeMap::<_, BTreeMap<_, _>>::new();
    for ((game, key), (_, record)) in winners {
        records_by_game.entry(game).or_default().insert(key, record);
    }
    let receipts = dependency
        .records
        .iter()
        .map(|receipt| {
            (
                (receipt.provenance.game, canonical_key(&receipt.source)),
                receipt,
            )
        })
        .collect::<BTreeMap<_, _>>();
    let mut candidate_weapons = Vec::new();
    for family in families.iter_mut() {
        let candidates_before = candidate_weapons.len();
        // One family's unusable weapon evidence blocks that family in the registry, not the run.
        let prepared = (|| -> Result<(), ConversionError> {
            let records = records_by_game
                .get(&family.rig.game)
                .ok_or_else(|| ConversionError::InvalidData("creature motion family has no source records".to_string()))?;
            let creatures = records
                .iter()
                .filter(|(_, record)| record.sig.as_str() == "CREA")
                .map(|(key, record)| (key.clone(), *record))
                .collect::<BTreeMap<_, _>>();
            let owners = catalog
                .rig_families
                .iter()
                .find(|rig| rig.key == family.rig)
                .ok_or_else(|| ConversionError::InvalidData("motion family has no source rig".to_string()))?;
            let mut family_weapons = BTreeSet::new();
            let game_receipts = receipts
                .iter()
                .filter(|((game, _), _)| *game == family.rig.game)
                .map(|((_, key), receipt)| (key.clone(), *receipt))
                .collect::<BTreeMap<_, _>>();
            for creature in &catalog.records {
                let owner = match &creature.disposition {
                    CreatureDisposition::VisualOwner { rig, .. } if rig == &family.rig => None,
                    CreatureDisposition::Proxy {
                        terminal_visual_owners,
                        ..
                    } if terminal_visual_owners
                        .iter()
                        .any(|owner| owners.members.contains(owner)) =>
                    {
                        terminal_visual_owners
                            .first()
                            .filter(|_| terminal_visual_owners.len() == 1)
                    }
                    _ => continue,
                };
                let (inventory_source, _) =
                    super::live_preparations::resolve_template_group_record(
                        &creature.source,
                        0x0100,
                        &creatures,
                        owner,
                        interner,
                    )?;
                let (traits_source, _) =
                    super::live_preparations::resolve_template_group_record(
                        &creature.source,
                        0x0001,
                        &creatures,
                        owner,
                        interner,
                    )?;
                if let (Some(inventory), Some(traits)) = (
                    game_receipts.get(&canonical_key(&inventory_source)),
                    game_receipts.get(&canonical_key(&traits_source)),
                ) {
                    let direct = weapon_references(inventory, "CNTO")
                        .into_iter()
                        .filter(|key| {
                            records
                                .get(key)
                                .is_some_and(|record| record.sig.as_str() == "WEAP")
                        })
                        .collect::<Vec<_>>();
                    let mut inventory_weapons =
                        super::live_preparations::exact_inventory_weapon_sources(
                            inventory,
                            &direct,
                            &game_receipts,
                        )?;
                    inventory_weapons.extend(retargeted_weapons(inventory, &game_receipts, records, interner)?);
                    // FNV creatures equip and fire every inventory gun; the CREA LNAM FLST names the embedded ones, which
                    // alone are mounted together and so need distinct slots when co-owned.
                    let concurrent = if family.rig.game == super::catalog::LegacyCreatureGame::Fnv {
                        super::live_preparations::exact_embedded_inventory_weapon_sources(&inventory_weapons, traits, &game_receipts)?
                    } else {
                        inventory_weapons.clone()
                    };
                    family_weapons.extend(inventory_weapons.iter().map(canonical_key));
                    candidate_weapons.push(concurrent.iter().map(canonical_key).collect::<BTreeSet<_>>());
                }
            }
            let mut evidence = Vec::new();
            for key in family_weapons {
                let record = records
                    .get(&key)
                    .ok_or_else(|| ConversionError::InvalidData(format!("usable source creature weapon {key} is absent")))?;
                if family.rig.game == super::catalog::LegacyCreatureGame::Oblivion {
                    let Some(FieldValue::Bytes(data)) = record.fields.iter().find(|f| f.sig.as_str() == "DATA").map(|f| &f.value) else {
                        return Err(ConversionError::InvalidData(format!("Oblivion weapon {key} has no DATA")));
                    };
                    if data.len() != 30 {
                        return Err(ConversionError::InvalidData(format!("Oblivion weapon {key} DATA requires 30 bytes")));
                    }
                    let kind = oblivion_weapon_kind(record)?;
                    let speed = f32::from_le_bytes(data[4..8].try_into().unwrap());
                    if !speed.is_finite() || speed <= 0.0 {
                        return Err(ConversionError::InvalidData(format!("Oblivion weapon {key} has invalid speed")));
                    }
                    evidence.push(CreatureWeaponAttackEvidence {
                        source: stable(record.form_key, interner)?,
                        animation: WeaponAnimationFields {
                            animation_type: match kind {
                                0 | 2 => 1,
                                1 | 3 => 2,
                                OBLIVION_STAFF => u32::from(conv_translate::ranged::STAFF),
                                _ => u32::from(conv_translate::ranged::BOW),
                            },
                            grip_animation: 0, attack_animation: 32, reload_animation: 0, ammo_use: 0,
                            automatic: false, per_round_reload: false, clip_size: 0,
                            animation_multiplier: 1.0, attack_multiplier: f64::from(speed),
                            fire_rate: 0.0, attack_shots_sec: 0.0, reload_time: 0.0, non_firing: false,
                        },
                        embedded_weapon_node: None, held_weapon_node: None, equipment_group: None,
                        equipment_index: None, attack_animation_groups: Vec::new(),
                        model_path: record.fields.iter().find(|f| f.sig.as_str() == "MODL").and_then(|f| match &f.value {
                            FieldValue::String(value) => interner.resolve(*value).map(str::to_string),
                            _ => None,
                        }),
                        oblivion_kind: Some(kind),
                    });
                } else {
                    evidence.push(weapon_attack_evidence(record, interner)?);
                }
            }
            for weapon in &mut evidence {
                source_default_attack_groups(weapon, family);
                weapon.held_weapon_node = source_held_weapon_node(weapon, family)?;
            }
            evidence.sort_by(|left, right| left.source.cmp(&right.source));
            family.weapon_attacks = evidence;
            Ok(())
        })();
        if let Err(error) = prepared {
            family.weapon_blocker = Some(error.to_string());
            family.weapon_attacks.clear();
            candidate_weapons.truncate(candidates_before);
        }
    }
    assign_equipment_groups(families, &candidate_weapons)?;
    Ok(())
}

/// The weapons an inventory reaches that a FO3 run retargets onto FNV.esm: they are no followed record, but the creature
/// uses them, so their Fallout3.esm record (`RunConfig::retargeted_source_weapons`) gives the clips their weapon.
fn retargeted_weapons(
    inventory: &RuntimeDependencyRecordReceipt,
    receipts: &BTreeMap<StableFormKey, &RuntimeDependencyRecordReceipt>,
    records: &BTreeMap<StableFormKey, &Record>,
    interner: &StringInterner,
) -> Result<Vec<StableFormKey>, ConversionError> {
    Ok(super::live_preparations::retargeted_inventory_sources(inventory, receipts)?.into_iter()
        .map(|(source, _)| canonical_key(&source))
        .filter(|key| records.get(key).is_some_and(|record| {
            record.sig.as_str() == "WEAP" && weapon_attack_evidence(record, interner).is_ok()
        }))
        .collect())
}

pub fn retargeted_weapon_record(plugin: &str, local: u32, subrecords: &[conv_core::plugin::Sub], interner: &StringInterner) -> Record {
    raw_source_record(*b"WEAP", plugin, local, subrecords, interner)
}

pub fn raw_source_record(sig: [u8; 4], plugin: &str, local: u32, subrecords: &[conv_core::plugin::Sub], interner: &StringInterner) -> Record {
    let mut record = Record::new(
        conv_legacy_model::ids::SigCode(sig),
        FormKey { local, plugin: interner.intern(plugin) },
    );
    record.eid = subrecords.iter().find(|sub| &sub.sig == b"EDID")
        .and_then(|sub| std::str::from_utf8(sub.data.split(|byte| *byte == 0).next()?).ok())
        .map(|eid| interner.intern(eid));
    record.fields = subrecords.iter().map(|sub| conv_legacy_model::record::FieldEntry {
        sig: conv_legacy_model::ids::SubrecordSig(sub.sig),
        value: FieldValue::Bytes(sub.data.iter().copied().collect()),
    }).collect();
    record
}

pub fn raw_source_record_with_strings(sig: [u8; 4], plugin: &str, local: u32, subrecords: &[conv_core::plugin::Sub], strings: &[[u8; 4]], interner: &StringInterner) -> Record {
    let mut record = raw_source_record(sig, plugin, local, subrecords, interner);
    for (field, sub) in record.fields.iter_mut().zip(subrecords) {
        if strings.contains(&sub.sig) {
            let text = String::from_utf8_lossy(sub.data.split(|byte| *byte == 0).next().unwrap_or_default());
            field.value = FieldValue::String(interner.intern(&text));
        }
    }
    record
}

fn assign_equipment_groups(
    families: &mut [CreatureMotionFamilyEvidence],
    candidate_weapons: &[BTreeSet<StableFormKey>],
) -> Result<(), ConversionError> {
    let mut compatible = BTreeMap::<_, BTreeSet<StableFormKey>>::new();
    for weapon in families.iter().flat_map(|family| {
        family
            .weapon_attacks
            .iter()
            .filter(|weapon| family_uses_weapon(family, weapon))
    }) {
        if let Some(node) = &weapon.embedded_weapon_node {
            compatible
                .entry((
                    node.to_ascii_lowercase(),
                    weapon.animation.animation_type,
                    weapon.animation.attack_animation,
                ))
                .or_default()
                .insert(canonical_key(&weapon.source));
        }
    }
    let mut assigned = BTreeMap::new();
    for weapons in compatible.into_values() {
        let weapons = weapons.into_iter().collect::<Vec<_>>();
        let conflicts = weapons
            .iter()
            .map(|weapon| {
                weapons
                    .iter()
                    .enumerate()
                    .filter_map(|(index, other)| {
                        (weapon != other
                            && candidate_weapons
                                .iter()
                                .any(|owned| owned.contains(weapon) && owned.contains(other)))
                        .then_some(index)
                    })
                    .collect::<BTreeSet<_>>()
            })
            .collect::<Vec<_>>();
        let mut order = (0..weapons.len()).collect::<Vec<_>>();
        order.sort_by_key(|index| (std::cmp::Reverse(conflicts[*index].len()), *index));
        let colors = (1..=5)
            .find_map(|limit| {
                let mut colors = vec![None; weapons.len()];
                color_equipment_conflicts(&conflicts, &order, &mut colors, 0, limit)
                    .then_some(colors)
            })
            .ok_or_else(|| {
                ConversionError::InvalidData("source creature equipment needs more than five concurrent embedded weapon slots"
                    .to_string())
            })?;
        let mut groups = BTreeMap::<usize, StableFormKey>::new();
        for (index, weapon) in weapons.iter().enumerate() {
            let group = groups
                .entry(colors[index].unwrap())
                .or_insert_with(|| weapon.clone());
            assigned.insert(weapon.clone(), group.clone());
        }
    }
    for family in families {
        let family_groups = |family: &CreatureMotionFamilyEvidence| family
            .weapon_attacks
            .iter()
            .filter(|weapon| family_uses_weapon(family, weapon))
            .filter_map(|weapon| assigned.get(&canonical_key(&weapon.source)).cloned())
            .collect::<BTreeSet<_>>();
        let mut groups = family_groups(family);
        if groups.len() > 5 {
            family.folded_weapons = mirrored_weapon_folds(family);
            let mirrors = family.folded_weapons.iter().map(|(_, mirror)| mirror.clone()).collect::<BTreeSet<_>>();
            family.weapon_attacks.retain(|weapon| !mirrors.contains(&weapon.source));
            groups = family_groups(family);
        }
        if groups.len() > 5 {
            family.weapon_blocker = Some(format!(
                "{} embedded weapon equipment slots; FO4 supports five: {:?}",
                groups.len(),
                family.weapon_attacks.iter().filter(|weapon| family_uses_weapon(family, weapon))
                    .map(|weapon| format!("{} {:?} type {} attack {}", weapon.source, weapon.embedded_weapon_node,
                        weapon.animation.animation_type, weapon.animation.attack_animation))
                    .collect::<Vec<_>>()
            ));
            continue;
        }
        let indexes = groups
            .into_iter()
            .enumerate()
            .map(|(index, group)| (group, index as u8))
            .collect::<BTreeMap<_, _>>();
        let active_weapons = family
            .weapon_attacks
            .iter()
            .filter(|weapon| family_uses_weapon(family, weapon))
            .map(|weapon| canonical_key(&weapon.source))
            .collect::<BTreeSet<_>>();
        for weapon in &mut family.weapon_attacks {
            if let Some(group) = assigned
                .get(&canonical_key(&weapon.source))
                .filter(|_| active_weapons.contains(&canonical_key(&weapon.source)))
            {
                weapon.equipment_group = Some(group.clone());
                weapon.equipment_index = Some(indexes[group]);
            }
        }
        if let Err(overflow) = assign_held_equipment_indices(family, indexes.len()) {
            family.weapon_blocker = Some(overflow);
        }
    }
    Ok(())
}

/// FO4 has five weapon slots; a creature with a left and a right copy of a weapon fires each pair from one side. The
/// pair's first weapon in the source evidence keeps its slot; the other is folded into it: `(kept, folded)`.
fn mirrored_weapon_folds(family: &CreatureMotionFamilyEvidence) -> Vec<(StableFormKey, StableFormKey)> {
    let weapons = family.weapon_attacks.iter()
        .filter(|weapon| family_uses_weapon(family, weapon))
        .filter_map(|weapon| Some((weapon.source.clone(), weapon.embedded_weapon_node.as_ref()?.to_ascii_lowercase())))
        .collect::<Vec<_>>();
    let mut folds = Vec::new();
    let mut used = BTreeSet::new();
    for (index, (kept, node)) in weapons.iter().enumerate() {
        if used.contains(kept) {
            continue;
        }
        if let Some((mirror, _)) = weapons[index + 1..].iter().find(|(other, other_node)| !used.contains(other) && mirrored_nodes(node, other_node)) {
            used.extend([kept.clone(), mirror.clone()]);
            folds.push((kept.clone(), mirror.clone()));
        }
    }
    folds
}

/// `a` and `b` (lowercase) name the left and right copy of one node: `x`/`xr`, `x`/`xl`, or `xl`/`xr`.
fn mirrored_nodes(a: &str, b: &str) -> bool {
    let side = |name: &str| name.strip_suffix('r').or_else(|| name.strip_suffix('l')).map(str::to_string);
    a != b && (side(b).as_deref() == Some(a) || side(a).as_deref() == Some(b) || (side(a).is_some() && side(a) == side(b)))
}

fn source_held_weapon_node(
    weapon: &CreatureWeaponAttackEvidence,
    family: &CreatureMotionFamilyEvidence,
) -> Result<Option<String>, ConversionError> {
    if weapon.embedded_weapon_node.is_some() {
        return Ok(None);
    }
    let prefix = match weapon.oblivion_kind {
        Some(OBLIVION_BOW) => Some("bow"),
        Some(OBLIVION_STAFF) => Some("staff"),
        _ => source_weapon_prefix(weapon.animation.animation_type),
    };
    let Some(prefix) = prefix else {
        return Ok(None);
    };
    let expected = format!("{prefix}equip.kf");
    let mut nodes = BTreeMap::new();
    for evidence in &family.kf_evidence {
        if !evidence
            .source_kf
            .rsplit(['/', '\\'])
            .next()
            .is_some_and(|leaf| {
                let leaf = leaf.to_ascii_lowercase();
                let stem = attack_stem(leaf.strip_suffix(".kf").unwrap_or(&leaf));
                leaf == expected || family.rig.game == super::catalog::LegacyCreatureGame::Oblivion
                    && (stem == format!("{prefix}equip") || stem == format!("{prefix}attackequip"))
            })
        {
            continue;
        }
        let super::motion::KfParseEvidence::Parsed(sequence) = &evidence.sequence else {
            continue;
        };
        if family.rig.game == super::catalog::LegacyCreatureGame::Oblivion
            && sequence.text_keys.iter().any(|key| key.text.trim().eq_ignore_ascii_case("attach"))
            && sequence.binding.target_names.iter().any(|name| name == "Weapon")
        {
            nodes.insert("weapon".into(), "Weapon".into());
        }
        for key in &sequence.text_keys {
            if let Some((kind, node)) = key.text.split_once(':')
                && kind.trim().eq_ignore_ascii_case("prn")
                && !node.trim().is_empty()
            {
                nodes.insert(node.trim().to_ascii_lowercase(), node.trim().to_string());
            }
        }
    }
    if nodes.len() > 1 {
        return Err(ConversionError::Conflict(format!(
            "source held weapon {} has conflicting equip PRN nodes in {expected}",
            weapon.source
        )));
    }
    // A `prn:` key names the bone the `Weapon` node is re-parented under, not the node the gun hangs from. FO4 sweeps the
    // race slot node's children on every weapon swap and culls it while sheathed, so the slot must name `Weapon`: naming the
    // hand swept the fingers and the Weapon node off super mutants.
    Ok((!nodes.is_empty()).then(|| "Weapon".to_string()))
}

fn assign_held_equipment_indices(
    family: &mut CreatureMotionFamilyEvidence,
    embedded_count: usize,
) -> Result<(), String> {
    let active = family
        .weapon_attacks
        .iter()
        .filter(|weapon| family_uses_weapon(family, weapon))
        .map(|weapon| canonical_key(&weapon.source))
        .collect::<BTreeSet<_>>();
    let mut ordinary = BTreeSet::new();
    let mut thrown = BTreeSet::new();
    for weapon in &family.weapon_attacks {
        if !active.contains(&canonical_key(&weapon.source)) {
            continue;
        }
        if let Some(node) = &weapon.held_weapon_node {
            if matches!(weapon.animation.animation_type, 10 | 13) {
                thrown.insert(node.to_ascii_lowercase());
            } else {
                ordinary.insert(node.to_ascii_lowercase());
            }
        }
    }
    let ordinary_slots = usize::from(!ordinary.is_empty()) * 2;
    let count = embedded_count + ordinary_slots + usize::from(!thrown.is_empty());
    if count > 5 {
        return Err(format!("{count} native equipment slots (embedded and held); FO4 supports five"));
    }
    for weapon in &mut family.weapon_attacks {
        if active.contains(&canonical_key(&weapon.source)) && weapon.held_weapon_node.is_some() {
            weapon.equipment_index = Some(
                (embedded_count
                    + if matches!(weapon.animation.animation_type, 10 | 13) {
                        ordinary_slots
                    } else {
                        0
                    }) as u8,
            );
        }
    }
    Ok(())
}

fn family_uses_weapon(
    family: &CreatureMotionFamilyEvidence,
    weapon: &CreatureWeaponAttackEvidence,
) -> bool {
    family.referenced_kfs.iter().any(|path| weapon.matches_clip(path, ""))
        || family.kf_evidence.iter().any(|evidence| match &evidence.sequence {
            super::motion::KfParseEvidence::Parsed(sequence) => weapon.matches_clip(&evidence.source_kf, &sequence.name),
            _ => false,
        })
}

fn color_equipment_conflicts(
    conflicts: &[BTreeSet<usize>],
    order: &[usize],
    colors: &mut [Option<usize>],
    next: usize,
    limit: usize,
) -> bool {
    let Some(&index) = order.get(next) else {
        return true;
    };
    let next_color = colors.iter().flatten().max().map_or(0, |color| color + 1);
    for color in 0..limit.min(next_color + 1) {
        if conflicts[index]
            .iter()
            .any(|other| colors[*other] == Some(color))
        {
            continue;
        }
        colors[index] = Some(color);
        if color_equipment_conflicts(conflicts, order, colors, next + 1, limit) {
            return true;
        }
        colors[index] = None;
    }
    false
}

fn source_default_attack_groups(
    weapon: &mut CreatureWeaponAttackEvidence,
    family: &CreatureMotionFamilyEvidence,
) {
    let configured = weapon.animation.attack_animation;
    let mut groups = BTreeSet::from([source_default_attack_group(configured)]);
    if configured == 255 && source_movement_opens_left(family) {
        groups.insert(26);
    }
    loop {
        weapon.attack_animation_groups = groups.iter().copied().collect();
        let before = groups.len();
        for clip in &family.kf_evidence {
            let super::motion::KfParseEvidence::Parsed(sequence) = &clip.sequence else {
                continue;
            };
            if !weapon.matches_clip(&clip.source_kf, &sequence.name) {
                continue;
            }
            if let Some(next) = first_source_next_attack(&sequence.text_keys, configured) {
                groups.insert(next.group);
            }
        }
        if groups.len() == before {
            break;
        }
    }
}

fn source_movement_opens_left(family: &CreatureMotionFamilyEvidence) -> bool {
    family.kf_evidence.iter().any(|clip| {
        let super::motion::KfParseEvidence::Parsed(sequence) = &clip.sequence else {
            return false;
        };
        is_source_movement_sequence(&clip.source_kf)
            && sequence.text_keys.iter().any(|key| {
                super::attack_chains::next_source_movement_attack(
                    &sequence.text_keys,
                    key.time,
                    255,
                ) == 26
            })
    })
}

pub fn is_source_movement_sequence(path: &str) -> bool {
    exact_source_animation_channel(path, "") == Some(1)
}

pub fn exact_source_animation_channel(path: &str, sequence_name: &str) -> Option<u8> {
    [path, sequence_name].into_iter().find_map(|name| {
        let leaf = name
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase();
        let stem = leaf
            .strip_suffix(".kf")
            .unwrap_or(&leaf)
            .split('_')
            .next()
            .unwrap_or_default();
        let stem = stem.strip_prefix("pa").unwrap_or(stem);
        let stem = ["sneak", "swim", "fly"]
            .into_iter()
            .find_map(|prefix| stem.strip_prefix(prefix))
            .unwrap_or(stem);
        let normalized = attack_stem(stem);
        let stem = normalized.as_str();
        if matches!(stem, "bowattack" | "attackbow" | "bowattackup" | "attackbowup" | "bowattackdown" | "attackbowdown") {
            return Some(if stem.ends_with("up") { 5 } else if stem.ends_with("down") { 6 } else { 4 });
        }
        let group = stem
            .strip_prefix("mt")
            .or_else(|| {
                (0..=13)
                    .filter_map(source_weapon_prefix)
                    .find_map(|prefix| stem.strip_prefix(prefix))
            })
            .unwrap_or(stem);
        animation_channels::SOURCE_ANIMATION_CHANNELS
            .iter()
            .find_map(|(channel, names)| {
                names
                    .split('|')
                    .any(|name| name == group)
                    .then_some(*channel)
            })
    })
}


fn stable(key: FormKey, interner: &StringInterner) -> Result<StableFormKey, ConversionError> {
    Ok(StableFormKey {
        local: key.local,
        plugin: interner
            .resolve(key.plugin)
            .ok_or(ConversionError::InvalidData("unresolved creature weapon plugin".into()))?
            .to_ascii_lowercase(),
    })
}

fn canonical_key(key: &StableFormKey) -> StableFormKey {
    StableFormKey {
        local: key.local,
        plugin: key.plugin.to_ascii_lowercase(),
    }
}

fn weapon_references(receipt: &RuntimeDependencyRecordReceipt, field: &str) -> Vec<StableFormKey> {
    receipt
        .references
        .iter()
        .filter_map(|reference| {
            let DependencyReferenceResolution::Followed { signature } = &reference.resolution
            else {
                return None;
            };
            (matches!(signature.as_str(), "WEAP" | "FLST" | "LVLI")
                && reference
                    .source_locators
                    .iter()
                    .any(|locator| locator.starts_with(&format!("{field}["))))
            .then(|| canonical_key(&reference.target))
        })
        .collect()
}

#[cfg(test)]
mod attack_stem_tests {
    use super::*;

    #[test]
    #[ignore = "requires extracted Oblivion creature equip clips"]
    fn oblivion_held_weapons_require_an_animated_attachment_node() {
        use super::super::{catalog::{LegacyCreatureGame, RigFamilyKey}, motion};
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tmp/horse-probe/source/meshes/creatures");
        for (path, animation_type) in [("goblin/onehandequip.kf", 1), ("minotaur/twohandattackequip.kf", 2)] {
            let clip = motion::parse_creature_kf_evidence(&source_vfs::read(root.join(path)).unwrap(), path, LegacyCreatureGame::Oblivion, None, None).unwrap();
            let mut family = CreatureMotionFamilyEvidence {
                rig: RigFamilyKey { game: LegacyCreatureGame::Oblivion, skeleton_path: path.replace(path.rsplit('/').next().unwrap(), "skeleton.nif") },
                referenced_kfs: vec![path.into()], kf_evidence: vec![clip], creature_traits: vec![], weapon_attacks: vec![],
                weapon_blocker: None,
                folded_weapons: Vec::new(),
            };
            let weapon = CreatureWeaponAttackEvidence {
                source: StableFormKey { local: 1, plugin: "Oblivion.esm".into() },
                animation: WeaponAnimationFields { animation_type, grip_animation: 0, attack_animation: 32, reload_animation: 0,
                    ammo_use: 0, automatic: false, per_round_reload: false, clip_size: 0, animation_multiplier: 1.0,
                    attack_multiplier: 1.0, fire_rate: 0.0, attack_shots_sec: 0.0, reload_time: 0.0, non_firing: false },
                embedded_weapon_node: None, held_weapon_node: None, equipment_group: None,
                equipment_index: None, attack_animation_groups: vec![], model_path: None, oblivion_kind: None,
            };
            assert_eq!(source_held_weapon_node(&weapon, &family).unwrap().as_deref(), Some("Weapon"), "{path}");
            let motion::KfParseEvidence::Parsed(sequence) = &mut family.kf_evidence[0].sequence else { unreachable!() };
            sequence.binding.target_names.retain(|name| name != "Weapon");
            assert_eq!(source_held_weapon_node(&weapon, &family).unwrap(), None);
        }
    }

    #[test]
    fn fnv_equip_prn_bone_maps_the_held_slot_to_the_weapon_node() {
        use super::super::{catalog::{LegacyCreatureGame, RigFamilyKey}, motion::*};
        let clip = |text: &str| CreatureKfEvidence {
            source_game: LegacyCreatureGame::Fnv,
            source_kf: "supermutant/2hrequip.kf".into(),
            sequence: KfParseEvidence::Parsed(NiControllerSequenceEvidence {
                sequence_index: 0, name: "2hrEquip".into(), cycle: SequenceCycle::Clamp, start_time: 0.0, stop_time: 1.0,
                frequency: 1.0, text_keys: vec![TextKeyEvidence { time: 0.5, text: text.into() }],
                binding: BindingEvidence {
                    source_skeleton_path: "supermutant/skeleton.nif".into(), transform_track_count: 0, float_track_count: 0,
                    controller_types: vec![], interpolator_types: vec![], target_names: vec![],
                    transform_priorities: Default::default(), transform_components: Default::default(),
                    required_float_slots: vec![], compatibility: BindingCompatibility::Verified, compatibility_detail: None,
                },
                root_motion: RootMotionEvidence::None,
            }),
            idle_claims: vec![],
        };
        let mut family = CreatureMotionFamilyEvidence {
            rig: RigFamilyKey { game: LegacyCreatureGame::Fnv, skeleton_path: "supermutant/skeleton.nif".into() },
            referenced_kfs: vec!["supermutant/2hrequip.kf".into()], kf_evidence: vec![clip("prn: Bip01 R Hand")],
            creature_traits: vec![], weapon_attacks: vec![], weapon_blocker: None, folded_weapons: Vec::new(),
        };
        let weapon = CreatureWeaponAttackEvidence {
            source: StableFormKey { local: 1, plugin: "FalloutNV.esm".into() },
            animation: WeaponAnimationFields { animation_type: 5, grip_animation: 255, attack_animation: 26, reload_animation: 0,
                ammo_use: 1, automatic: false, per_round_reload: false, clip_size: 0, animation_multiplier: 1.0,
                attack_multiplier: 1.0, fire_rate: 1.0, attack_shots_sec: 1.0, reload_time: 0.0, non_firing: false },
            embedded_weapon_node: None, held_weapon_node: None, equipment_group: None,
            equipment_index: None, attack_animation_groups: vec![], model_path: None, oblivion_kind: None,
        };
        assert_eq!(source_held_weapon_node(&weapon, &family).unwrap().as_deref(), Some("Weapon"));
        family.kf_evidence = vec![clip("Equip")];
        assert_eq!(source_held_weapon_node(&weapon, &family).unwrap(), None);
    }

    #[test]
    fn a_rig_needing_six_weapon_slots_blocks_its_family_not_the_run() {
        use super::super::catalog::{LegacyCreatureGame, RigFamilyKey};
        let weapon = |local, node: &str| CreatureWeaponAttackEvidence {
            source: StableFormKey { local, plugin: "The Frontier.esm".into() },
            animation: WeaponAnimationFields { animation_type: 3, grip_animation: 255, attack_animation: 26, reload_animation: 0,
                ammo_use: 1, automatic: false, per_round_reload: false, clip_size: 0, animation_multiplier: 1.0,
                attack_multiplier: 1.0, fire_rate: 1.0, attack_shots_sec: 1.0, reload_time: 0.0, non_firing: false },
            embedded_weapon_node: Some(node.into()), held_weapon_node: None, equipment_group: None,
            equipment_index: None, attack_animation_groups: vec![], model_path: None, oblivion_kind: None,
        };
        let mut families = [CreatureMotionFamilyEvidence {
            rig: RigFamilyKey { game: LegacyCreatureGame::Fnv, skeleton_path: "autocommander/skeleton.nif".into() },
            referenced_kfs: vec!["autocommander/1hpattackleft.kf".into()], kf_evidence: vec![], creature_traits: vec![],
            weapon_attacks: (1..=6).map(|local| weapon(local, &format!("ProjectileNode_{local}"))).collect(),
            weapon_blocker: None,
            folded_weapons: Vec::new(),
        }];
        assert!(families[0].weapon_attacks.iter().all(|weapon| family_uses_weapon(&families[0], weapon)));
        assign_equipment_groups(&mut families, &[]).unwrap();
        assert!(families[0].weapon_blocker.as_deref().is_some_and(|reason| reason.starts_with("6 embedded")));
        assert!(families[0].folded_weapons.is_empty(), "no node pairs: nothing to fold");

        let nodes = ["ProjectileNode_MissileR", "ProjectileNode_Missile", "ProjectileNode_BigGun", "ProjectileNode_BigGunR", "ProjectileNode_MG", "ProjectileNode_MGR"];
        families[0].weapon_attacks = (1..=6).map(|local| weapon(local, nodes[local as usize - 1])).collect();
        families[0].weapon_blocker = None;
        assign_equipment_groups(&mut families, &[]).unwrap();
        assert_eq!(families[0].weapon_blocker, None);
        let key = |local| StableFormKey { local, plugin: "The Frontier.esm".into() };
        assert_eq!(families[0].folded_weapons, vec![(key(1), key(2)), (key(3), key(4)), (key(5), key(6))]);
        assert_eq!(families[0].weapon_attacks.iter().map(|weapon| (weapon.source.local, weapon.equipment_index)).collect::<Vec<_>>(),
            vec![(1, Some(0)), (3, Some(1)), (5, Some(2))]);
    }

    #[test]
    fn retargeted_fo3_weapons_join_the_family_weapons() {
        use conv_core::plugin::Sub;
        use super::super::catalog::{CreatureProvenance, LegacyCreatureGame};
        use super::super::dependencies::{DependencyReferenceReceipt, PairRecordLoweringDisposition};
        let interner = StringInterner::new();
        let weapon = |local, animation_type: u32| {
            let mut data = vec![0u8; 96];
            data[..4].copy_from_slice(&animation_type.to_le_bytes());
            data[4..8].copy_from_slice(&1.0f32.to_le_bytes());
            data[60..64].copy_from_slice(&1.0f32.to_le_bytes());
            retargeted_weapon_record("Fallout3.esm", local, &[Sub { sig: *b"DNAM", data }], &interner)
        };
        let (nail_board, grenade) = (weapon(0x0A01DD, 2), weapon(0x004330, 10));
        let fo3 = |local| StableFormKey { local, plugin: "fallout3.esm".into() };
        let records = BTreeMap::from([(fo3(0x0A01DD), &nail_board), (fo3(0x004330), &grenade)]);
        let reference = |target, locator: &str, resolution| DependencyReferenceReceipt { target, source_locators: vec![locator.into()], resolution };
        let list = || DependencyReferenceResolution::Followed { signature: "LVLI".into() };
        let retargeted = |local| DependencyReferenceResolution::TargetIntrinsic {
            signature: "retargeted".into(), mapped_target: StableFormKey { local, plugin: "FNV.esm".into() },
        };
        let receipt = |source, signature: &str, references| RuntimeDependencyRecordReceipt {
            source, signature: signature.into(), references, degradations: Vec::new(),
            provenance: CreatureProvenance { game: LegacyCreatureGame::Fo3, source_plugin: "Fallout3.esm".into(), precedence: 0 },
            lowering: PairRecordLoweringDisposition::Ready { mechanism: String::new() },
        };
        let creature = receipt(fo3(0x03A147), "CREA", vec![
            reference(fo3(0x03BC6A), "CNTO[0].item@0", list()), reference(fo3(0x0A09D9), "CNTO[1].item@0", list()),
        ]);
        let grenades = receipt(fo3(0x03BC6A), "LVLI", vec![reference(fo3(0x004330), "LVLO[0].item@4", retargeted(0x004330))]);
        let boards = receipt(fo3(0x0A09D9), "LVLI", (0..3)
            .map(|row| reference(fo3(0x0A01DD), &format!("LVLO[{row}].item@4"), retargeted(0x0A01DD))).collect());
        let receipts = BTreeMap::from([(fo3(0x03BC6A), &grenades), (fo3(0x0A09D9), &boards)]);
        assert_eq!(retargeted_weapons(&creature, &receipts, &records, &interner).unwrap(), vec![fo3(0x004330), fo3(0x0A01DD)]);
        let only_grenade = BTreeMap::from([(fo3(0x004330), &grenade)]);
        assert_eq!(retargeted_weapons(&creature, &receipts, &only_grenade, &interner).unwrap(), vec![fo3(0x004330)]);
    }

    #[test]
    fn oblivion_weapon_types_use_data_instead_of_fnv_dnam() {
        use conv_legacy_model::{ids::{FormKey, SigCode, SubrecordSig}, record::FieldEntry};
        let interner = StringInterner::new();
        let mut record = Record::new(SigCode(*b"WEAP"), FormKey { local: 1, plugin: interner.intern("Oblivion.esm") });
        for kind in 0u32..=6 {
            let mut data = vec![0; 30];
            data[..4].copy_from_slice(&kind.to_le_bytes());
            record.fields = vec![FieldEntry { sig: SubrecordSig(*b"DATA"), value: FieldValue::Bytes(data.into()) }].into();
            assert_eq!(oblivion_weapon_kind(&record).ok(), (kind <= 5).then_some(kind));
        }
        record.fields.clear();
        assert!(oblivion_weapon_kind(&record).is_err());
    }

    #[test]
    fn underscore_after_weapon_prefix_is_not_a_variant() {
        assert!(attack_variant_matches("2hl_attackright", "2hlattackright"));
        assert!(attack_variant_matches("2hlattackright_a", "2hlattackright"));
        assert!(!attack_variant_matches("2hl_attackright", "2hlattackleft"));
        assert_eq!(exact_source_attack_group("robobrain/2hl_attackright.kf", ""), Some((32, SourceAttackAim::Center)));
    }
}

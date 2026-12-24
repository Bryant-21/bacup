use conv_core::error::ConversionError;
use std::collections::BTreeMap;

use nif_core_native::model::{NifFile, NifValue};

use conv_legacy_model::formkey_mapper::{FormKeyMapper, MapperState};
use conv_legacy_model::ids::{FormKey, SigCode, SubrecordSig};
use conv_anims::weapon_events::decode_weapon_animation_fields;
use conv_legacy_model::record::{FieldEntry, FieldValue, Record};
use conv_rigs::{
    CreatureEquipmentSlotBinding, CreatureTargetRecordReference, TargetFormKey,
};
use conv_legacy_model::sym::StringInterner;

use super::weapon_attacks::CreatureWeaponAttackEvidence;

pub fn embedded_weapon_node(record: &Record, interner: &StringInterner) -> Option<String> {
    if record.sig.0 != *b"WEAP" {
        return None;
    }
    decode_weapon_animation_fields(record, interner).ok()?;
    let node = record.fields.iter().find(|field| field.sig.0 == *b"NNAM")?;
    let node = match &node.value {
        FieldValue::String(value) => interner.resolve(*value)?,
        FieldValue::Bytes(value) => {
            std::str::from_utf8(value.split(|byte| *byte == 0).next()?).ok()?
        }
        _ => return None,
    };
    (!node.is_empty()).then(|| node.to_string())
}

pub fn embedded_slot_source_key(weapon: &str, interner: &StringInterner) -> FormKey {
    let encoded = weapon
        .to_ascii_lowercase()
        .bytes()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    FormKey {
        local: 1,
        plugin: interner.intern(&format!("B21_LegacyEmbeddedSlot_{encoded}.esm")),
    }
}

pub fn allocate_embedded_weapon_slots(
    mapper: &mut FormKeyMapper<'_>,
    cached: &mut BTreeMap<String, FormKey>,
    weapons: impl IntoIterator<Item = String>,
    interner: &StringInterner,
) -> Vec<Record> {
    for (node, target) in cached.iter() {
        mapper.add_mapping(embedded_slot_source_key(node, interner), *target);
    }
    let mut records = Vec::new();
    for weapon in weapons {
        let canonical = weapon.to_ascii_lowercase();
        if cached.contains_key(&canonical) {
            continue;
        }
        let target = mapper.allocate_generated();
        mapper.add_mapping(embedded_slot_source_key(&weapon, interner), target);
        cached.insert(canonical, target);
        let mut record = Record::new(SigCode(*b"EQUP"), target);
        record.eid = Some(interner.intern(&format!(
            "B21_LegacyEmbeddedSlot_{}",
            blake3::hash(weapon.to_ascii_lowercase().as_bytes()).to_hex()
        )));
        record.fields.push(FieldEntry {
            sig: SubrecordSig(*b"DATA"),
            value: FieldValue::Uint(0),
        });
        record.fields.push(FieldEntry {
            sig: SubrecordSig(*b"ANAM"),
            value: FieldValue::Uint(0),
        });
        records.push(record);
    }
    records
}

pub fn bind_embedded_weapon_slot(record: &mut Record, interner: &StringInterner) {
    if embedded_weapon_node(record, interner).is_some() {
        let weapon = format!(
            "{:06X}:{}",
            record.form_key.local,
            interner.resolve(record.form_key.plugin).unwrap()
        );
        let value = FieldValue::FormKey(embedded_slot_source_key(&weapon, interner));
        if let Some(field) = record
            .fields
            .iter_mut()
            .find(|field| field.sig.0 == *b"ETYP")
        {
            field.value = value;
        } else {
            record.fields.push(FieldEntry {
                sig: SubrecordSig(*b"ETYP"),
                value,
            });
        }
    }
}

pub fn family_muzzle_nodes(weapons: &[CreatureWeaponAttackEvidence]) -> Vec<String> {
    weapons
        .iter()
        .filter(|weapon| weapon.is_ranged())
        .filter(|weapon| weapon.equipment_group.is_some())
        .filter_map(|weapon| weapon.embedded_weapon_node.as_ref())
        .map(|node| (node.to_ascii_lowercase(), node.clone()))
        .collect::<BTreeMap<_, _>>()
        .into_values()
        .collect()
}

/// A weapon whose node no source part carries is returned instead of rejected (the family drops that weapon's attack
/// on the NPCs that own it rather than blocking every member).
pub fn validate_weapon_attachment_nodes(
    nif: &NifFile,
    weapons: &[CreatureWeaponAttackEvidence],
) -> Result<Vec<super::catalog::StableFormKey>, ConversionError> {
    let mut missing = Vec::new();
    for weapon in weapons.iter().filter(|weapon| weapon.equipment_index.is_some()) {
        let Some(node) = weapon.embedded_weapon_node.as_ref().or(weapon.held_weapon_node.as_ref()) else {
            return Err(ConversionError::InvalidData(format!("equipped creature weapon {} has no source attachment node", weapon.source)));
        };
        let count = nif.blocks.iter().filter(|block| block.fields.get("Name") == Some(&NifValue::String(node.clone()))).count();
        if count == 0 {
            missing.push(weapon.source.clone());
            continue;
        }
        if count != 1 {
            return Err(ConversionError::InvalidData(format!("source weapon attachment node {node} (weapon {}) must occur exactly once, found {count}", weapon.source)));
        }
    }
    Ok(missing)
}

/// FNV/FO3 attaches each NIFZ part whose root carries a `Prn` string (e.g. protectron `1hprhandlaser.nif`) to that
/// bone; an embedded weapon's NNAM projectile node can live only in such a part. Graft the part's root→node NiNode
/// chain onto that bone of the visual skeleton so the node exists exactly once. A node found only in the weapon's own
/// model (combat droid `dlc05droidcannonnonplayer.nif`) is grafted below the skeleton's `Weapon` bone, where the engine
/// attaches that model, without the model root's own transform. Returns the grafted node names.
pub fn graft_embedded_weapon_nodes(
    nif: &mut NifFile,
    weapons: &[CreatureWeaponAttackEvidence],
    part_paths: &[String],
    load_model: &dyn Fn(&str) -> Result<NifFile, ConversionError>,
) -> Result<Vec<String>, ConversionError> {
    let name_of = |block: &nif_core_native::model::NifBlock| match block.fields.get("Name") {
        Some(NifValue::String(name)) => Some(name.clone()),
        _ => None,
    };
    let refs = |block: &nif_core_native::model::NifBlock, field: &str| match block.fields.get(field) {
        Some(NifValue::Array(values)) => values.iter().filter_map(|value| match value {
            NifValue::Ref(index) => usize::try_from(*index).ok(),
            _ => None,
        }).collect::<Vec<_>>(),
        _ => Vec::new(),
    };
    let mut grafted = Vec::new();
    for weapon in weapons.iter().filter(|weapon| weapon.equipment_index.is_some()) {
        let Some(node) = weapon.embedded_weapon_node.as_ref().or(weapon.held_weapon_node.as_ref()) else { continue };
        if nif.blocks.iter().any(|block| name_of(block).as_deref() == Some(node.as_str())) {
            continue;
        }
        let mut found = None;
        for path in part_paths {
            let model = load_model(path)?;
            let Some(root) = model.blocks.first().filter(|block| block.type_name == "NiNode") else { continue };
            let Some(parent_bone) = refs(root, "Extra Data List").into_iter().filter_map(|index| model.blocks.get(index))
                .find(|block| name_of(block).is_some_and(|name| name.eq_ignore_ascii_case("Prn")))
                .and_then(|block| match block.fields.get("String Data") { Some(NifValue::String(bone)) => Some(bone.clone()), _ => None })
            else { continue };
            let mut chain = vec![0usize];
            if find_node_chain(&model, node, &refs, &name_of, &mut chain) {
                found = Some((model, parent_bone, chain));
                break;
            }
        }
        // Without exactly one `Weapon` bone the weapon stays unattachable; validation then omits or rejects it.
        let weapon_bones = nif.blocks.iter().filter(|block| name_of(block).is_some_and(|name| name.trim().eq_ignore_ascii_case("Weapon"))).count();
        if found.is_none() && weapon_bones == 1 && let Some(path) = weapon.model_path.as_ref() {
            let model = load_model(path)?;
            let mut chain = vec![0usize];
            if model.blocks.first().is_some_and(|root| root.type_name.ends_with("Node"))
                && find_node_chain(&model, node, &refs, &name_of, &mut chain)
                && chain.len() > 1
            {
                // The root's rotation is not applied at attach: the droid gun root equals the Weapon bone's bind world
                // rotation (applying it flips the gun 180° about the barrel), and the unique/guidance missile launchers
                // share the base launcher's children under a 180° root.
                chain.remove(0);
                found = Some((model, "Weapon".to_string(), chain));
            }
        }
        let Some((model, parent_bone, chain)) = found else { continue };
        let parents = nif.blocks.iter().enumerate()
            .filter(|(_, block)| name_of(block).is_some_and(|name| name.trim().eq_ignore_ascii_case(parent_bone.trim())))
            .map(|(index, _)| index).collect::<Vec<_>>();
        let &[mut parent] = parents.as_slice() else {
            return Err(ConversionError::InvalidData(format!(
                "embedded weapon {} parent bone {parent_bone} must occur exactly once in the visual skeleton, found {}",
                weapon.source, parents.len()
            )));
        };
        for source in chain {
            let source = &model.blocks[source];
            let child = nif.add_block("NiNode", None);
            nif.blocks[child].set_field("Name", NifValue::String(name_of(source).unwrap_or_default().trim().to_string()));
            for field in ["Translation", "Rotation", "Scale"] {
                if let Some(value) = source.fields.get(field) {
                    nif.blocks[child].set_field(field, value.clone());
                }
            }
            let mut children = match nif.blocks[parent].fields.get("Children") {
                Some(NifValue::Array(children)) => children.clone(),
                _ => Vec::new(),
            };
            children.push(NifValue::Ref(child as i32));
            nif.blocks[parent].set_field("Num Children", NifValue::UInt(children.len() as u64));
            nif.blocks[parent].set_field("Children", NifValue::Array(children));
            parent = child;
        }
        grafted.push(node.clone());
    }
    Ok(grafted)
}

fn find_node_chain(
    model: &NifFile,
    node: &str,
    refs: &dyn Fn(&nif_core_native::model::NifBlock, &str) -> Vec<usize>,
    name_of: &dyn Fn(&nif_core_native::model::NifBlock) -> Option<String>,
    chain: &mut Vec<usize>,
) -> bool {
    let current = &model.blocks[*chain.last().unwrap()];
    if name_of(current).is_some_and(|name| name.trim().eq_ignore_ascii_case(node.trim())) {
        return true;
    }
    for child in refs(current, "Children") {
        if model.blocks.get(child).is_some_and(|block| block.type_name == "NiNode") && !chain.contains(&child) {
            chain.push(child);
            if find_node_chain(model, node, refs, name_of, chain) {
                return true;
            }
            chain.pop();
        }
    }
    false
}

/// A slot group led by a weapon retargeted onto a converted master (a user mod's base-game robot laser, a FO3
/// weapon on FNV.esm) has no slot of this run: it takes the EQUP that master's weapon already carries.
fn retargeted_weapon_slot(
    group: &super::catalog::StableFormKey,
    mapper: &MapperState,
    retargeted_records: &BTreeMap<super::catalog::StableFormKey, super::live_preparations::RetargetedRecord>,
    interner: &StringInterner,
) -> Option<TargetFormKey> {
    let target = mapped_weapon_reference(group, mapper, interner).ok()?.form_key;
    retargeted_records.iter()
        .find(|(key, _)| key.local == target.local && key.plugin.eq_ignore_ascii_case(&target.plugin))
        .and_then(|(_, record)| record.equip_slot.clone())
}

pub fn family_equipment_slots(
    weapons: &[CreatureWeaponAttackEvidence],
    owned_weapons: &[super::catalog::StableFormKey],
    mapper: &MapperState,
    retargeted_records: &BTreeMap<super::catalog::StableFormKey, super::live_preparations::RetargetedRecord>,
    interner: &StringInterner,
) -> Result<Vec<CreatureEquipmentSlotBinding>, ConversionError> {
    let mut slots = BTreeMap::new();
    for weapon in weapons {
        let (Some(group), Some(index), Some(node)) = (
            &weapon.equipment_group,
            weapon.equipment_index,
            &weapon.embedded_weapon_node,
        ) else {
            continue;
        };
        if index > 4 {
            return Err(ConversionError::InvalidData(format!("invalid embedded weapon equipment index {index}")));
        }
        if let Some((previous_group, previous_node)) = slots.insert(index, (group, node)) {
            if previous_group != group || previous_node != node {
                return Err(ConversionError::Conflict(format!(
                    "conflicting embedded weapon equipment index {index}"
                )));
            }
        }
    }
    let mut bindings = slots
        .into_iter()
        .enumerate()
        .map(|(expected, (index, (group, node)))| {
            if usize::from(index) != expected {
                return Err(ConversionError::Missing(format!(
                    "missing embedded weapon equipment index {expected}"
                )));
            }
            let source = embedded_slot_source_key(
                &format!("{:06X}:{}", group.local, group.plugin),
                interner,
            );
            let slot = match mapper.source_to_target.get(&source) {
                Some(target) => TargetFormKey::new(target.local, interner.resolve(target.plugin).unwrap()),
                None => retargeted_weapon_slot(group, mapper, retargeted_records, interner)
                    .ok_or_else(|| ConversionError::InvalidData(format!("unallocated embedded weapon equip slot for {node}")))?,
            };
            let output = &mapper.options.output_plugin_name;
            Ok(CreatureEquipmentSlotBinding {
                equip_slot: CreatureTargetRecordReference { signature: "EQUP".to_string(), form_key: slot },
                node: node.clone(),
                preserve_weapon_slots: false,
                weapon_types: weapons.iter().filter(|weapon| {
                    weapon.equipment_group.as_ref() == Some(group)
                        && owned_weapons.iter().any(|owned| {
                            owned.local == weapon.source.local
                                && owned.plugin.eq_ignore_ascii_case(&weapon.source.plugin)
                        })
                }).fold(0, |types, weapon| {
                    types | (1u16 << weapon.fo4_animation_type())
                }),
                weapons: weapons
                    .iter()
                    .filter(|weapon| {
                        weapon.equipment_group.as_ref() == Some(group)
                            && owned_weapons.iter().any(|owned| {
                                owned.local == weapon.source.local
                                    && owned.plugin.eq_ignore_ascii_case(&weapon.source.plugin)
                            })
                    })
                    .map(|weapon| mapped_weapon_reference(&weapon.source, mapper, interner))
                    // A retargeted weapon keeps the slot its master gave it; only this run's weapons get their ETYP rewritten.
                    .filter(|weapon| !matches!(weapon, Ok(weapon) if !weapon.form_key.plugin.eq_ignore_ascii_case(output)))
                    .collect::<Result<Vec<_>, ConversionError>>()?,
            })
        })
        .collect::<Result<Vec<_>, ConversionError>>()?;
    let mut held = BTreeMap::<u8, Vec<&CreatureWeaponAttackEvidence>>::new();
    for weapon in weapons {
        if weapon.held_weapon_node.is_some() && let Some(index) = weapon.equipment_index {
            held.entry(index).or_default().push(weapon);
        }
    }
    for (index, group) in held {
        if usize::from(index) != bindings.len() || index > 4 {
            return Err(ConversionError::InvalidData(format!("inconsistent held weapon equipment index {index}")));
        }
        let thrown = matches!(group[0].animation.animation_type, 10 | 13);
        if group.iter().any(|weapon| {
            matches!(weapon.animation.animation_type, 10 | 13) != thrown
        }) {
            return Err(ConversionError::Conflict(format!("conflicting held weapon equipment index {index}")));
        }
        let owned = group.iter().copied().filter(|weapon| owned_weapons.iter().any(|owned| {
            owned.local == weapon.source.local && owned.plugin.eq_ignore_ascii_case(&weapon.source.plugin)
        })).collect::<Vec<_>>();
        let node = owned.first().copied().unwrap_or(group[0]).held_weapon_node.as_ref().unwrap();
        if owned.iter().any(|weapon| {
            !weapon.held_weapon_node.as_ref().unwrap().eq_ignore_ascii_case(node)
        }) {
            return Err(ConversionError::Conflict(format!("conflicting owned held weapon attachments at equipment index {index}")));
        }
        let equip_slot = |local| CreatureTargetRecordReference {
            signature: "EQUP".to_string(),
            form_key: TargetFormKey::new(local, "Fallout4.esm"),
        };
        bindings.push(CreatureEquipmentSlotBinding {
            equip_slot: equip_slot(if thrown { 0x046AAC } else { 0x013F42 }),
            node: node.clone(),
            weapon_types: owned.iter().fold(0, |types, weapon| types | (1u16 << weapon.fo4_animation_type())),
            preserve_weapon_slots: true,
            weapons: owned.iter().map(|weapon| mapped_weapon_reference(&weapon.source, mapper, interner)).collect::<Result<Vec<_>, _>>()?,
        });
        if !thrown {
            bindings.push(CreatureEquipmentSlotBinding {
                equip_slot: equip_slot(0x013F43),
                node: String::new(),
                weapon_types: 0,
                preserve_weapon_slots: true,
                weapons: Vec::new(),
            });
        }
    }
    Ok(bindings)
}

fn mapped_weapon_reference(
    source: &super::catalog::StableFormKey,
    mapper: &MapperState,
    interner: &StringInterner,
) -> Result<CreatureTargetRecordReference, ConversionError> {
    let exact = FormKey { local: source.local, plugin: interner.intern(&source.plugin) };
    let target = mapper.source_to_target.get(&exact).or_else(|| mapper.source_to_target.iter().find_map(|(key, target)| {
        (key.local == source.local && interner.resolve(key.plugin).is_some_and(|plugin| plugin.eq_ignore_ascii_case(&source.plugin))).then_some(target)
    })).ok_or_else(|| ConversionError::InvalidData(format!("unmapped weapon {source}")))?;
    Ok(CreatureTargetRecordReference {
        signature: "WEAP".to_string(),
        form_key: TargetFormKey::new(target.local, interner.resolve(target.plugin).unwrap()),
    })
}

pub fn install_projectile_node_aliases(
    nif: &mut NifFile,
    nodes: &[String],
) -> Result<usize, ConversionError> {
    let identity = NifValue::Matrix33([[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]]);
    let mut added = 0;
    for node in nodes {
        let matching = nif
            .blocks
            .iter()
            .enumerate()
            .filter(|(_, block)| block.fields.get("Name") == Some(&NifValue::String(node.clone())))
            .map(|(index, _)| index)
            .collect::<Vec<_>>();
        let [parent] = matching.as_slice() else {
            return Err(ConversionError::InvalidData(format!(
                "source embedded weapon node {node} must occur exactly once, found {}",
                matching.len()
            )));
        };
        if node == "ProjectileNode" {
            continue;
        }
        let children = match nif.blocks[*parent].fields.get("Children") {
            Some(NifValue::Array(children)) => children.clone(),
            _ => {
                return Err(ConversionError::InvalidData(format!(
                    "source embedded weapon node {node} has no NiNode children"
                )));
            }
        };
        let existing = children
            .iter()
            .filter_map(|value| match value {
                NifValue::Ref(index) => usize::try_from(*index)
                    .ok()
                    .and_then(|index| nif.blocks.get(index)),
                _ => None,
            })
            .find(|block| {
                block.fields.get("Name") == Some(&NifValue::String("ProjectileNode".into()))
            });
        if let Some(existing) = existing {
            if existing.fields.get("Translation") != Some(&NifValue::Vec3([0.0; 3]))
                || existing.fields.get("Rotation") != Some(&identity)
                || existing.fields.get("Scale") != Some(&NifValue::Float(1.0))
            {
                return Err(ConversionError::InvalidData(format!(
                    "source embedded weapon node {node} already has an offset ProjectileNode child"
                )));
            }
            continue;
        }
        let child = nif.add_block("NiNode", None);
        nif.blocks[child].set_field("Name", NifValue::String("ProjectileNode".to_string()));
        nif.blocks[child].set_field("Translation", NifValue::Vec3([0.0; 3]));
        nif.blocks[child].set_field("Rotation", identity.clone());
        nif.blocks[child].set_field("Scale", NifValue::Float(1.0));
        let mut children = children;
        children.push(NifValue::Ref(child as i32));
        nif.blocks[*parent].set_field("Num Children", NifValue::UInt(children.len() as u64));
        nif.blocks[*parent].set_field("Children", NifValue::Array(children));
        added += 1;
    }
    Ok(added)
}

#[cfg(test)]
mod graft_tests {
    use super::*;

    fn node(nif: &mut NifFile, parent: usize, name: &str, z: f32) -> usize {
        let child = nif.add_block("NiNode", None);
        nif.blocks[child].set_field("Name", NifValue::String(name.to_string()));
        nif.blocks[child].set_field("Translation", NifValue::Vec3([0.0, 0.0, z]));
        let mut children = match nif.blocks[parent].fields.get("Children") { Some(NifValue::Array(c)) => c.clone(), _ => Vec::new() };
        children.push(NifValue::Ref(child as i32));
        nif.blocks[parent].set_field("Children", NifValue::Array(children));
        child
    }

    #[test]
    fn grafts_embedded_weapon_chain_onto_prn_bone() {
        let mut skeleton = NifFile::new("fo4");
        let forearm = node(&mut skeleton, 0, "Bip01 R Forearm", 0.0);
        let mut model = NifFile::new("fo4");
        model.blocks[0].type_name = "NiNode".into();
        model.blocks[0].set_field("Name", NifValue::String("Dummy01_RHandLaser".into()));
        let prn = model.add_block("NiStringExtraData", None);
        model.blocks[prn].set_field("Name", NifValue::String("Prn".into()));
        model.blocks[prn].set_field("String Data", NifValue::String("Bip01 R Forearm".into()));
        model.blocks[0].set_field("Extra Data List", NifValue::Array(vec![NifValue::Ref(prn as i32)]));
        node(&mut model, 0, "ProjectileNode_RHandLaser", -16.7);
        let weapon = test_weapon(None);
        let parts = ["creatures/protectron/1hprhandlaser.nif".to_string()];
        let grafted = graft_embedded_weapon_nodes(&mut skeleton, std::slice::from_ref(&weapon), &parts, &|_| Ok(model.clone())).unwrap();
        assert_eq!(grafted, ["ProjectileNode_RHandLaser"]);
        assert!(validate_weapon_attachment_nodes(&skeleton, std::slice::from_ref(&weapon)).unwrap().is_empty());
        let dummy = skeleton.blocks.iter().position(|b| b.fields.get("Name") == Some(&NifValue::String("Dummy01_RHandLaser".into()))).unwrap();
        assert!(matches!(skeleton.blocks[forearm].fields.get("Children"), Some(NifValue::Array(c)) if c.contains(&NifValue::Ref(dummy as i32))));
        assert!(graft_embedded_weapon_nodes(&mut skeleton, &[weapon], &parts, &|_| Ok(model.clone())).unwrap().is_empty());
    }

    #[test]
    fn grafts_weapon_model_projectile_node_onto_weapon_bone() {
        let mut skeleton = NifFile::new("fo4");
        let bone = node(&mut skeleton, 0, "Weapon", 0.0);
        let mut model = NifFile::new("fo4");
        model.blocks[0].type_name = "BSFadeNode".into();
        model.blocks[0].set_field("Name", NifValue::String("Weapon".into()));
        model.blocks[0].set_field("Translation", NifValue::Vec3([0.0, 0.0, 99.0]));
        // rotated like the droid gun root (90° about the barrel axis Y)
        model.blocks[0].set_field("Rotation", NifValue::Matrix33([[0.0, 0.0, 1.0], [0.0, 1.0, 0.0], [-1.0, 0.0, 0.0]]));
        let source_dummy = node(&mut model, 0, "Dummy01_RHandLaser", 1.0);
        node(&mut model, source_dummy, "ProjectileNode_RHandLaser", -16.7);
        let weapon = test_weapon(Some(r"DLC05\Weapons\1HandPistol\DLC05DroidCannonNonPlayer.NIF"));
        let parts = ["creatures/droid/body.nif".to_string()];
        let load = |path: &str| -> Result<NifFile, ConversionError> {
            Ok(if path.contains("Droid") { model.clone() } else { NifFile::new("fo4") })
        };
        let grafted = graft_embedded_weapon_nodes(&mut skeleton, std::slice::from_ref(&weapon), &parts, &load).unwrap();
        assert_eq!(grafted, ["ProjectileNode_RHandLaser"]);
        assert!(validate_weapon_attachment_nodes(&skeleton, std::slice::from_ref(&weapon)).unwrap().is_empty());
        let named = |name: &str| skeleton.blocks.iter().position(|b| b.fields.get("Name") == Some(&NifValue::String(name.into()))).unwrap();
        let (dummy, muzzle) = (named("Dummy01_RHandLaser"), named("ProjectileNode_RHandLaser"));
        assert!(matches!(skeleton.blocks[bone].fields.get("Children"), Some(NifValue::Array(c)) if c.contains(&NifValue::Ref(dummy as i32))));
        assert!(matches!(skeleton.blocks[dummy].fields.get("Children"), Some(NifValue::Array(c)) if c.contains(&NifValue::Ref(muzzle as i32))));
        // the root's translation and rotation are not composed into the first copied node
        assert_eq!(skeleton.blocks[dummy].fields.get("Translation"), Some(&NifValue::Vec3([0.0, 0.0, 1.0])));
        assert_eq!(skeleton.blocks[dummy].fields.get("Rotation"), model.blocks[source_dummy].fields.get("Rotation"));
        assert_eq!(skeleton.blocks[muzzle].fields.get("Translation"), Some(&NifValue::Vec3([0.0, 0.0, -16.7])));
        assert_eq!(skeleton.blocks.iter().filter(|b| b.fields.get("Name") == Some(&NifValue::String("Weapon".into()))).count(), 1);
    }

    // A user mod's robot with a base-game laser (or a FO3 robot with one retargeted onto FNV.esm) and a laser of its own.
    #[test]
    fn a_retargeted_weapon_group_takes_its_masters_equip_slot() {
        use conv_legacy_model::formkey_mapper::MapperOptions;
        use super::super::catalog::StableFormKey;
        let interner = StringInterner::new();
        let options = MapperOptions { output_plugin_name: "Mod.esp".into(), ..MapperOptions::default() };
        let mut mapper = MapperState::new(std::iter::empty(), options);
        let key = |local, plugin: &str| FormKey { local, plugin: interner.intern(plugin) };
        mapper.source_to_target.insert(key(0x18B9E, "FalloutNV.esm"), key(0x18B9E, "FNV.esm"));
        mapper.source_to_target.insert(key(0x800, "Mod.esp"), key(0x800, "Mod.esp"));
        let base = test_weapon(None);
        let own = CreatureWeaponAttackEvidence { source: StableFormKey { local: 0x800, plugin: "Mod.esp".into() }, ..test_weapon(None) };
        let weapons = [base.clone(), own.clone()].map(|weapon| CreatureWeaponAttackEvidence { equipment_group: Some(base.source.clone()), ..weapon });
        let retargeted = BTreeMap::from([(StableFormKey { local: 0x18B9E, plugin: "FNV.esm".into() }, super::super::live_preparations::RetargetedRecord {
            signature: "WEAP".into(), ranged_weapon: true, equip_slot: Some(TargetFormKey::new(0xABC, "FNV.esm")),
        })]);
        let owned = [base.source.clone(), own.source.clone()];
        let [binding] = family_equipment_slots(&weapons, &owned, &mapper, &retargeted, &interner).unwrap().try_into().unwrap();
        assert_eq!(binding.equip_slot.form_key, TargetFormKey::new(0xABC, "FNV.esm"));
        assert_eq!(binding.weapons.iter().map(|weapon| weapon.form_key.clone()).collect::<Vec<_>>(), vec![TargetFormKey::new(0x800, "Mod.esp")], "the base laser keeps its own ETYP");
        let error = family_equipment_slots(&weapons, &owned, &mapper, &BTreeMap::new(), &interner).unwrap_err();
        assert!(error.to_string().contains("unallocated embedded weapon equip slot"));
    }

    fn test_weapon(model_path: Option<&str>) -> CreatureWeaponAttackEvidence {
        CreatureWeaponAttackEvidence {
            source: super::super::catalog::StableFormKey { local: 0x18B9E, plugin: "FalloutNV.esm".into() },
            animation: conv_anims::weapon_events::WeaponAnimationFields {
                animation_type: 3, grip_animation: 255, attack_animation: 32, reload_animation: 11, ammo_use: 1,
                automatic: false, per_round_reload: false, clip_size: 0, animation_multiplier: 1.0, attack_multiplier: 1.0,
                fire_rate: 1.0, attack_shots_sec: 1.0, reload_time: 1.0, non_firing: false,
            },
            embedded_weapon_node: Some("ProjectileNode_RHandLaser".into()),
            held_weapon_node: None,
            equipment_group: None,
            equipment_index: Some(0),
            attack_animation_groups: Vec::new(),
            model_path: model_path.map(str::to_string),
            oblivion_kind: None,
        }
    }
}

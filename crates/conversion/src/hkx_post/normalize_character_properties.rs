//! Declares FO4's shared character properties on converted `character.hkx` so the shared Character graphs resolve their bone-weight
//! blends by name. A missing pointer property is backed by a populated mask of the same family (see `mask_family`) or stays
//! undeclared; arrays are never imported (FO4's fit its skeleton). `records_changed` counts updated `character.hkx` files.

use conv_core::error::ConversionError;
use std::collections::HashSet;
use std::path::{Path, PathBuf};

#[cfg(test)]
use havok_native::hkx::model::HkxObject;
use havok_native::hkx::types::HkxValue;
use havok_native::hkx::{HkxFile, read_packfile};

use crate::hkx_post::normalize_weapon_behavior_contracts::{
    directory_named, file_named, member_array, pointer_member, push_array,
    push_string, string_array, variable_type,
};
use crate::hkx_post::postprocess_scan::mesh_roots_for_mod_path;
use crate::fixups::{FixupError, FixupReport};

/// FO4's fullest humanoid character table; the shared Character graphs are authored against it.
const TARGET_CHARACTER_FILE: &str = "RaiderCharacter.hkx";

/// Present only in FO76 humanoid creature graphs: marks the actors that mount FO4's shared Character behaviors after conversion.
const HUMANOID_MARKER_BEHAVIOR: &str = "GunBehavior.hkx";

pub fn normalize_character_properties_in_mod_path(
    mod_path: &Path,
    target_extracted_dir: Option<&Path>,
) -> Result<FixupReport, FixupError> {
    let Some(target) = target_extracted_dir
        .and_then(target_character_file)
        .and_then(|path| read_properties_file(&path))
    else {
        return Ok(FixupReport::empty());
    };
    let mut changed = 0u32;
    for meshes_root in mesh_roots_for_mod_path(mod_path) {
        walk_humanoid_character_dirs(&meshes_root, &mut |character_dir| {
            for path in character_files_in_dir(character_dir) {
                if adopt_properties(&path, &target).unwrap_or(false) {
                    changed += 1;
                }
            }
        });
    }
    Ok(FixupReport {
        records_changed: changed,
        ..FixupReport::empty()
    })
}

fn target_character_file(target_extracted_dir: &Path) -> Option<PathBuf> {
    let dir = ["Meshes", "Actors", "Character", "Characters"]
        .into_iter()
        .try_fold(target_extracted_dir.to_path_buf(), |dir, name| {
            directory_named(&dir, name)
        })?;
    file_named(&dir, TARGET_CHARACTER_FILE)
}

/// Visits `Characters/` directories of a converted FO76 humanoid, marked by the FO76-only gun graph in the sibling `Behaviors/`.
/// Creature ports that ship a self-consistent graph stack are left alone.
fn walk_humanoid_character_dirs(dir: &Path, visit: &mut impl FnMut(&Path)) {
    walk_humanoid_character_dirs_in_root(dir, visit, dir);
}

fn walk_humanoid_character_dirs_in_root(dir: &Path, visit: &mut impl FnMut(&Path), scan_root: &Path) {
    let Ok(entries) = super::postprocess_scan::read_asset_dir(dir, scan_root) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !super::postprocess_scan::entry_is_dir(&entry) {
            continue;
        }
        let is_characters = path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.eq_ignore_ascii_case("Characters"));
        if !is_characters {
            walk_humanoid_character_dirs_in_root(&path, visit, scan_root);
            continue;
        }
        let humanoid = path
            .parent()
            .and_then(|parent| directory_named(parent, "Behaviors"))
            .and_then(|behaviors| file_named(&behaviors, HUMANOID_MARKER_BEHAVIOR))
            .is_some();
        if humanoid {
            visit(&path);
        }
    }
}

fn character_files_in_dir(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            source_vfs::is_file(&path)
                && path
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("hkx"))
        })
        .collect()
}

#[derive(Clone)]
struct CharacterProperty {
    name: String,
    info: HkxValue,
    property_type: i64,
    /// The raw `wordVariableValues` entry; a non-pointer property's value (bone index or flag) is adopted verbatim.
    word: HkxValue,
}

#[derive(Clone, Copy)]
struct PropertyLayout {
    data: usize,
    strings: usize,
    values: usize,
}

fn read_properties_file(path: &Path) -> Option<Vec<CharacterProperty>> {
    let hkx = read_packfile(&source_vfs::read(path).ok()?).ok()?;
    read_properties(&hkx).ok()
}

fn property_layout(hkx: &HkxFile) -> Result<PropertyLayout, ConversionError> {
    let data = hkx
        .objects()
        .iter()
        .position(|object| object.class_name == "hkbCharacterData")
        .ok_or_else(|| ConversionError::Missing("missing hkbCharacterData".to_string()))?;
    let strings = pointer_member(&hkx.objects()[data], "stringData")
        .ok_or_else(|| ConversionError::Missing("missing character stringData".to_string()))?;
    let values = pointer_member(&hkx.objects()[data], "characterPropertyValues")
        .ok_or_else(|| ConversionError::Missing("missing characterPropertyValues".to_string()))?;
    if strings >= hkx.objects().len() || values >= hkx.objects().len() {
        return Err(ConversionError::InvalidData("character property pointer is out of range".to_string()));
    }
    Ok(PropertyLayout {
        data,
        strings,
        values,
    })
}

fn read_properties(hkx: &HkxFile) -> Result<Vec<CharacterProperty>, ConversionError> {
    let layout = property_layout(hkx)?;
    let names = string_array(&hkx.objects()[layout.strings], "characterPropertyNames")?;
    let infos = member_array(&hkx.objects()[layout.data], "characterPropertyInfos")?;
    let words = member_array(&hkx.objects()[layout.values], "wordVariableValues")?;
    if names.len() != infos.len() || names.len() != words.len() {
        return Err(ConversionError::InvalidData("character property arrays are not aligned".to_string()));
    }
    names
        .into_iter()
        .zip(infos.iter())
        .zip(words.iter())
        .map(|((name, info), word)| {
            Ok(CharacterProperty {
                name,
                info: info.clone(),
                property_type: variable_type(info)
                    .ok_or_else(|| ConversionError::InvalidData("character property info has no numeric type".to_string()))?,
                word: word.clone(),
            })
        })
        .collect()
}

fn bone_weight_len(hkx: &HkxFile, variants: &[HkxValue], slot: usize) -> Option<usize> {
    let index = match variants.get(slot)? {
        HkxValue::Pointer(Some(index)) => *index,
        _ => return None,
    };
    let object = hkx.objects().get(index)?;
    if object.class_name != "hkbBoneWeightArray" {
        return None;
    }
    Some(member_array(object, "boneWeights").ok()?.len())
}

/// Reduces a blend-mask name to its family so a creature's populated mask can stand in for a variant it never declared;
/// FO4's weapon and per-index variants cover the same bones as the base mask.
fn mask_family(name: &str) -> String {
    let lower = name.to_ascii_lowercase();
    let trimmed = lower.trim_end_matches(|c: char| c.is_ascii_digit());
    trimmed.strip_suffix("wpn").unwrap_or(trimmed).to_string()
}

/// Variant slot holding a populated mask from the same family as `name`. A mask is never backed by an empty array (undefined
/// per-bone weights tear the pose apart), so with no relative the property stays undeclared.
fn family_mask_slot(
    hkx: &HkxFile,
    layout: PropertyLayout,
    existing: &[CharacterProperty],
    name: &str,
) -> Option<usize> {
    let variants = member_array(&hkx.objects()[layout.values], "variantVariableValues").ok()?;
    let family = mask_family(name);
    existing
        .iter()
        .filter(|property| property.property_type == POINTER_PROPERTY)
        .filter(|property| mask_family(&property.name) == family)
        .find_map(|property| {
            let slot = word_value(&property.word)?;
            bone_weight_len(hkx, variants, slot)
                .filter(|len| *len > 0)
                .map(|_| slot)
        })
}

fn adopt_properties(
    path: &Path,
    target: &[CharacterProperty],
) -> Result<bool, Box<dyn std::error::Error>> {
    let mut hkx = read_packfile(&source_vfs::read(path)?)?;
    if !merge_properties(&mut hkx, target).map_err(std::io::Error::other)? {
        return Ok(false);
    }
    std::fs::write(path, hkx.save())?;
    Ok(true)
}

fn merge_properties(hkx: &mut HkxFile, target: &[CharacterProperty]) -> Result<bool, ConversionError> {
    let layout = property_layout(hkx)?;
    let existing = read_properties(hkx)?;
    let mut seen: HashSet<String> = existing
        .iter()
        .map(|property| property.name.to_ascii_lowercase())
        .collect();
    let missing: Vec<CharacterProperty> = target
        .iter()
        .filter(|property| seen.insert(property.name.to_ascii_lowercase()))
        .cloned()
        .collect();
    if missing.is_empty() {
        return Ok(false);
    }

    let word_template = word_template(hkx, layout)?;
    let pointer_slots: Vec<Option<usize>> = missing
        .iter()
        .map(|property| family_mask_slot(hkx, layout, &existing, &property.name))
        .collect();

    let objects = hkx.objects_mut();
    let mut added = false;
    for (property, slot) in missing.into_iter().zip(pointer_slots) {
        let word = match property.property_type {
            // A pointer's value indexes the *target's* variant list, so it cannot be copied; point at a populated mask of the same
            // family this character already owns, or leave the property undeclared (a wrong mask tears the pose apart).
            POINTER_PROPERTY => match slot {
                Some(slot) => set_word(&word_template, slot as i64)?,
                None => continue,
            },
            // Adopt the target's value verbatim: these creatures share FO4's humanoid bone ordering, and a placeholder detaches the weapon.
            _ => property.word.clone(),
        };
        push_string(
            &mut objects[layout.strings],
            "characterPropertyNames",
            property.name,
        )?;
        push_array(
            &mut objects[layout.data],
            "characterPropertyInfos",
            property.info,
        )?;
        push_array(&mut objects[layout.values], "wordVariableValues", word)?;
        added = true;
    }
    Ok(added)
}

const POINTER_PROPERTY: i64 = 5;

/// A `wordVariableValues` entry cloned from the file's own, so member layout and numeric width match the packfile version.
fn word_template(hkx: &HkxFile, layout: PropertyLayout) -> Result<HkxValue, ConversionError> {
    member_array(&hkx.objects()[layout.values], "wordVariableValues")?
        .first()
        .cloned()
        .ok_or_else(|| ConversionError::InvalidData("character has no word values to copy".to_string()))
}

fn word_value(word: &HkxValue) -> Option<usize> {
    let HkxValue::Object(members) = word else {
        return None;
    };
    let member = members.iter().find(|member| member.name == "value")?;
    let value = match member.value {
        HkxValue::I8(value) => value as i64,
        HkxValue::I16(value) => value as i64,
        HkxValue::I32(value) => value as i64,
        HkxValue::I64(value) => value,
        _ => return None,
    };
    usize::try_from(value).ok()
}

fn set_word(template: &HkxValue, value: i64) -> Result<HkxValue, ConversionError> {
    let mut word = template.clone();
    let HkxValue::Object(members) = &mut word else {
        return Err(ConversionError::InvalidData("word value is not an object".to_string()));
    };
    let member = members
        .iter_mut()
        .find(|member| member.name == "value")
        .ok_or_else(|| ConversionError::InvalidData("word value has no value member".to_string()))?;
    member.value = match member.value {
        HkxValue::I8(_) => HkxValue::I8(value as i8),
        HkxValue::I16(_) => HkxValue::I16(value as i16),
        HkxValue::I64(_) => HkxValue::I64(value),
        _ => HkxValue::I32(value as i32),
    };
    Ok(word)
}

#[cfg(test)]
mod tests {
    use super::*;
    use havok_native::hkx::HkxMember;

    fn member(name: &str, value: HkxValue) -> HkxMember {
        HkxMember {
            name: name.to_string(),
            value,
        }
    }

    fn info(property_type: i32) -> HkxValue {
        HkxValue::Object(vec![member("type", HkxValue::I32(property_type))])
    }

    fn word(value: i32) -> HkxValue {
        HkxValue::Object(vec![member("value", HkxValue::I32(value))])
    }

    fn strings(values: &[&str]) -> HkxValue {
        HkxValue::Array(
            values
                .iter()
                .map(|value| HkxValue::String {
                    value: (*value).to_string(),
                    is_null: false,
                })
                .collect(),
        )
    }

    fn bone_weight_array(name: &str, len: usize) -> HkxObject {
        HkxObject {
            name: Some(name.to_string()),
            offset: 0,
            signature: 0,
            class_name: "hkbBoneWeightArray".to_string(),
            members: vec![member(
                "boneWeights",
                HkxValue::Array(vec![HkxValue::I32(1); len]),
            )],
        }
    }

    /// Objects: `#0001` data, `#0002` strings, `#0003` values, `#0004` populated array, `#0005` empty array.
    fn character_file(properties: &[(&str, i32, i32)]) -> HkxFile {
        let data = HkxObject {
            name: Some("#0001".to_string()),
            offset: 0,
            signature: 0,
            class_name: "hkbCharacterData".to_string(),
            members: vec![
                member(
                    "characterPropertyInfos",
                    HkxValue::Array(properties.iter().map(|(_, t, _)| info(*t)).collect()),
                ),
                member("characterPropertyValues", HkxValue::Pointer(Some(2))),
                member("stringData", HkxValue::Pointer(Some(1))),
            ],
        };
        let string_data = HkxObject {
            name: Some("#0002".to_string()),
            offset: 0,
            signature: 0,
            class_name: "hkbCharacterStringData".to_string(),
            members: vec![member(
                "characterPropertyNames",
                strings(&properties.iter().map(|(n, _, _)| *n).collect::<Vec<_>>()),
            )],
        };
        let values = HkxObject {
            name: Some("#0003".to_string()),
            offset: 0,
            signature: 0,
            class_name: "hkbVariableValueSet".to_string(),
            members: vec![
                member(
                    "wordVariableValues",
                    HkxValue::Array(properties.iter().map(|(_, _, w)| word(*w)).collect()),
                ),
                member(
                    "variantVariableValues",
                    HkxValue::Array(vec![HkxValue::Pointer(Some(3)), HkxValue::Pointer(Some(4))]),
                ),
            ],
        };
        HkxFile::from_tagxml(
            11,
            "hk_2014.1.0-r1",
            vec![
                data,
                string_data,
                values,
                bone_weight_array("#0004", 93),
                bone_weight_array("#0005", 0),
            ],
        )
    }

    #[test]
    fn missing_properties_borrow_a_populated_mask_of_their_own_family() {
        let target = read_properties(&character_file(&[
            ("UpperBodyOnly", 5, 0),
            ("UpperBodyOnlyWPN", 5, 0),
            ("WeaponBonesOnly", 5, 0),
            ("WeaponBoneIndex", 2, 7),
        ]))
        .unwrap();
        let mut creature = character_file(&[("UpperBodyOnly", 5, 0)]);

        assert!(merge_properties(&mut creature, &target).unwrap());

        let merged = read_properties(&creature).unwrap();
        assert_eq!(
            merged
                .iter()
                .map(|property| property.name.as_str())
                .collect::<Vec<_>>(),
            ["UpperBodyOnly", "UpperBodyOnlyWPN", "WeaponBoneIndex"]
        );

        let layout = property_layout(&creature).unwrap();
        let words = member_array(&creature.objects()[layout.values], "wordVariableValues").unwrap();
        assert_eq!(words[1], word(0));
        assert_eq!(words[2], word(7));
        assert_eq!(creature.objects().len(), 5);
        assert!(!merge_properties(&mut creature, &target).unwrap());
    }

    #[test]
    fn a_mask_with_no_populated_relative_is_left_undeclared() {
        let target = read_properties(&character_file(&[
            ("LowerBodyOnly", 5, 0),
            ("LowerBodyOnlyWPN", 5, 0),
        ]))
        .unwrap();
        let mut creature = character_file(&[("LowerBodyOnly", 5, 1)]);

        assert!(!merge_properties(&mut creature, &target).unwrap());
    }

    /// `target_extracted_dir` must stay the extracted root: a single-asset-class tree there disables every fixup resolving base-game paths.
    #[test]
    fn a_membership_tree_is_not_a_usable_extracted_root() {
        let tmp = tempfile::tempdir().unwrap();
        let membership_root = tmp.path().join("membership/textures/effects/gobos");
        std::fs::create_dir_all(&membership_root).unwrap();

        assert!(target_character_file(&tmp.path().join("membership")).is_none());

        let extracted = tmp.path().join("extracted");
        let characters = extracted.join("Meshes/Actors/Character/Characters");
        std::fs::create_dir_all(&characters).unwrap();
        std::fs::write(characters.join(TARGET_CHARACTER_FILE), b"").unwrap();
        assert!(target_character_file(&extracted).is_some());
    }
}

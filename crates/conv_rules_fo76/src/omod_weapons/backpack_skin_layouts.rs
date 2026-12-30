//! FO76 backpack skins that bring their own attachment layout. A worn FO76 backpack is a layout ARMA
//! (`AA_BP_Attach_LayoutNN`, picked by the skin OMOD's AddonIndex) plus the skin OMOD's mesh at the layout's
//! connect point. Many skins also carry ARMO OMOD property 15, an ARTO whose model replaces the layout's
//! model while the skin is attached (the Forager's Rucksack straps, the Vault 33 frame). FO4 has no such
//! property and the translator drops it. Each (AddonIndex, model) pair becomes a copy of the layout ARMA
//! wearing that model, listed at a fresh addon index on every ARMO that lists the layout, and the skin's
//! AddonIndex moves to that index.

use std::collections::BTreeMap;

use conv_core::converter_ids::{ConverterKey, form};
use conv_core::error::ConversionError;
use conv_core::plugin::{Rec, Sig, Sub};
use conv_core::world::{FormKey, World};
use rustc_hash::FxHashMap;

use super::omod_data::{PROPERTY_ROW_LEN, PropertyRow, form_type, layout};
use super::{Ctx, Tally, editor_id, records_of_sig};

const ARMO_FORM_TYPE: u32 = u32::from_le_bytes(*b"ARMO");
const ADDON_INDEX_PROPERTY: u16 = 7;
const LAYOUT_MODEL_PROPERTY: u16 = 15;
const PROPERTY_VALUE1_OFFSET: usize = 12;
const BIPED_MODELS: [(Sig, Sig); 4] = [(*b"MOD2", *b"MO2T"), (*b"MOD3", *b"MO3T"), (*b"MOD4", *b"MO4T"), (*b"MOD5", *b"MO5T")];
const BACKPACK_SKIN_ATTACH_POINT: u32 = 0x0047_876F;
const DATA_ATTACH_POINT_OFFSET: usize = 16;
const FNAM_BASE_ADDON_INDEX_OFFSET: usize = 2;

pub fn run(world: &mut World<'_>, _: &Ctx) -> Result<Tally, ConversionError> {
    let mut tally = Tally::default();
    let Some(source) = world.source.clone() else { return Ok(tally) };

    let mut skins: BTreeMap<(u32, Vec<u8>), Vec<Rec>> = BTreeMap::new();
    for &raw in source.form_ids(b"OMOD") {
        let Some(model) = source.read(raw).and_then(|omod| {
            let own = omod.first(b"MODL").and_then(model_path);
            layout_model_forms(omod.first(b"DATA")?).into_iter().find_map(|arto| {
                let arto = world.source_record(world.source_key(arto)).filter(|r| r.sig == *b"ARTO")?;
                model_path(arto.first(b"MODL")?).filter(|model| !own.as_ref().is_some_and(|own| own.eq_ignore_ascii_case(model)))
            })
        }) else {
            continue;
        };
        let Some(skin) = world.map_source(world.source_key(raw)).and_then(|fk| world.target_raw(fk)).and_then(|id| world.target_record(id))
        else {
            continue;
        };
        let Some(index) = skin.first(b"DATA").and_then(addon_index) else { continue };
        skins.entry((index, model)).or_default().push(skin);
    }
    if skins.is_empty() {
        return Ok(tally);
    }

    let mut armors = records_of_sig(world, b"ARMO");
    let mut next_index = armors.iter().flat_map(addons).map(|(index, _)| index + 1).max().unwrap_or(0);
    let mut copies: FxHashMap<(u32, Vec<u8>), u32> = FxHashMap::default();
    let layout_sources = crate::lowest_sources(world, &armors.iter().flat_map(addons).map(|(_, arma)| arma).collect());
    let mut touched = vec![false; armors.len()];
    let mut backpacks = vec![false; armors.len()];
    for ((index, model), skins) in skins {
        let backpack_skins = skins.iter().any(is_backpack_skin);
        let mut rows = Vec::new();
        for (at, armor) in armors.iter().enumerate() {
            let Some(layout) = addons(armor).into_iter().find(|(i, _)| *i == index).map(|(_, arma)| arma) else { continue };
            let copy = match copies.get(&(layout, model.clone())).copied() {
                Some(copy) => Some(copy),
                None => match layout_copy(world, layout_sources.get(&layout).copied(), layout, &model)? {
                    Some(copy) => {
                        let id = copy.form_id;
                        copies.insert((layout, model.clone()), id);
                        tally.upserts.push(copy);
                        tally.added += 1;
                        Some(id)
                    }
                    None => None,
                },
            };
            backpacks[at] |= backpack_skins && copy.is_none() && wears(world, layout, &model);
            rows.push((at, copy.unwrap_or(layout), copy.is_some()));
        }
        if !rows.iter().any(|(_, _, copied)| *copied) {
            continue;
        }
        for (at, arma, _) in rows {
            add_addon(&mut armors[at], next_index, arma);
            touched[at] = true;
        }
        for mut skin in skins {
            if let Some(data) = skin.first_mut(b"DATA") {
                set_addon_index(data, next_index);
            }
            tally.upserts.push(skin);
            tally.changed += 1;
        }
        next_index += 1;
    }
    for ((armor, touched), _) in armors.iter_mut().zip(touched.iter_mut()).zip(backpacks).filter(|(_, backpack)| *backpack) {
        *touched |= move_base_addons(armor, next_index);
    }
    tally.changed += touched.iter().filter(|t| **t).count() as u32;
    tally.upserts.extend(armors.into_iter().zip(touched).filter(|(_, t)| *t).map(|(armor, _)| armor));
    Ok(tally)
}

/// The models a skin's worn art objects name. A skin can list its own mesh before its layout.
fn layout_model_forms(data: &[u8]) -> Vec<u32> {
    let Some(l) = layout(data).filter(|_| form_type(data) == Some(ARMO_FORM_TYPE)) else { return Vec::new() };
    data[l.properties_start..l.properties_end]
        .chunks_exact(PROPERTY_ROW_LEN)
        .map(PropertyRow::from_bytes)
        .filter(|row| row.property == LAYOUT_MODEL_PROPERTY && row.value1 != 0)
        .map(|row| row.value1)
        .collect()
}

/// A NUL-terminated mesh path in the output's backslash spelling.
fn model_path(path: &[u8]) -> Option<Vec<u8>> {
    let end = path.iter().position(|b| *b == 0).unwrap_or(path.len());
    let path: Vec<u8> = path[..end].iter().map(|b| if *b == b'/' { b'\\' } else { *b }).collect();
    let lower = path.to_ascii_lowercase();
    (!path.is_empty() && !lower.ends_with(b"_go.nif")).then(|| [path, vec![0]].concat())
}

pub(crate) fn is_backpack_skin(skin: &Rec) -> bool {
    skin.first(b"DATA")
        .and_then(|data| data.get(DATA_ATTACH_POINT_OFFSET..DATA_ATTACH_POINT_OFFSET + 4))
        .is_some_and(|point| u32::from_le_bytes(point.try_into().unwrap()) & 0x00FF_FFFF == BACKPACK_SKIN_ATTACH_POINT)
}

fn wears(world: &World<'_>, arma: u32, model: &[u8]) -> bool {
    world.target_record(arma).is_some_and(|arma| arma.first(b"MOD2").is_some_and(|own| own.eq_ignore_ascii_case(model)))
}

pub(crate) fn addon_index(data: &[u8]) -> Option<u32> {
    let l = layout(data)?;
    data[l.properties_start..l.properties_end]
        .chunks_exact(PROPERTY_ROW_LEN)
        .map(PropertyRow::from_bytes)
        .find(|row| row.property == ADDON_INDEX_PROPERTY)
        .map(|row| row.value1)
}

fn set_addon_index(data: &mut [u8], index: u32) {
    let Some(l) = layout(data) else { return };
    for row in data[l.properties_start..l.properties_end].chunks_exact_mut(PROPERTY_ROW_LEN) {
        if PropertyRow::from_bytes(row).property == ADDON_INDEX_PROPERTY {
            row[PROPERTY_VALUE1_OFFSET..PROPERTY_VALUE1_OFFSET + 4].copy_from_slice(&index.to_le_bytes());
        }
    }
}

pub(crate) fn addons(armor: &Rec) -> Vec<(u32, u32)> {
    let mut rows = Vec::new();
    let mut index = None;
    for sub in &armor.subs {
        match &sub.sig {
            b"INDX" => index = Some(sub.data.iter().rev().fold(0u32, |n, b| n << 8 | u32::from(*b))),
            b"MODL" => {
                if let (Some(index), Ok(arma)) = (index.take(), <[u8; 4]>::try_from(sub.data.as_slice())) {
                    rows.push((index, u32::from_le_bytes(arma)));
                }
            }
            _ => {}
        }
    }
    rows
}

fn add_addon(armor: &mut Rec, index: u32, arma: u32) {
    let width = armor.first(b"INDX").map_or(2, <[u8]>::len);
    let at = armor.subs.iter().rposition(|s| s.sig == *b"MODL").map_or(armor.subs.len(), |i| i + 1);
    let index = index.to_le_bytes()[..width.min(4)].to_vec();
    armor.subs.insert(at, Sub { sig: *b"INDX", data: index });
    armor.subs.insert(at + 1, Sub { sig: *b"MODL", data: arma.to_le_bytes().to_vec() });
}

fn move_base_addons(armor: &mut Rec, base: u32) -> bool {
    let moved: Vec<u32> = addons(armor).into_iter().filter(|(index, _)| *index == 0).map(|(_, arma)| arma).collect();
    if moved.is_empty() {
        return false;
    }
    let mut base_row = false;
    armor.subs.retain(|sub| match &sub.sig {
        b"INDX" => {
            base_row = sub.data.iter().all(|b| *b == 0);
            !base_row
        }
        b"MODL" => !std::mem::take(&mut base_row),
        _ => true,
    });
    for arma in moved {
        add_addon(armor, base, arma);
    }
    if let Some(index) = armor.first_mut(b"FNAM").and_then(|fnam| fnam.get_mut(FNAM_BASE_ADDON_INDEX_OFFSET..FNAM_BASE_ADDON_INDEX_OFFSET + 2)) {
        index.copy_from_slice(&(base as u16).to_le_bytes());
    }
    true
}

/// The layout ARMA with each biped model replaced by `model`, under the id its source layout and model path
/// key; `None` when the layout already wears `model` (most skins name the plain shared layout).
fn layout_copy(world: &mut World<'_>, layout_source: Option<FormKey>, layout: u32, model: &[u8]) -> Result<Option<Rec>, ConversionError> {
    let Some(mut copy) = world.target_record(layout).filter(|r| r.sig == *b"ARMA") else { return Ok(None) };
    if copy.first(b"MOD2").is_some_and(|own| own.eq_ignore_ascii_case(model)) {
        return Ok(None);
    }
    let layout_source = layout_source.unwrap_or_else(|| world.target_key(layout));
    let path = String::from_utf8_lossy(&model[..model.len() - 1]).to_ascii_lowercase();
    let key = ConverterKey::new("ARMA.backpack_layout", format!("{}|{path}", form(world.name(layout_source), layout_source.local)));
    let synthetic = FormKey { plugin: world.intern(&format!("__backpack_layout__:{key}")), local: 1 };
    let fk = world.allocate_keyed(synthetic, &key)?;
    copy.form_id = world.target_raw(fk).ok_or_else(|| ConversionError::InvalidData(format!("{key} is outside the target")))?;
    let stem = model[..model.len() - 1].rsplit(|b| *b == b'\\').next().unwrap_or_default();
    let stem = &stem[..stem.len().saturating_sub(".nif".len())];
    let name = [editor_id(&copy).unwrap_or_default().as_bytes(), b"_", stem, b"\0"].concat();
    match copy.first_mut(b"EDID") {
        Some(edid) => *edid = name,
        None => copy.subs.insert(0, Sub { sig: *b"EDID", data: name }),
    }
    for (path, textures) in BIPED_MODELS {
        if let Some(data) = copy.first_mut(&path) {
            *data = model.to_vec();
            copy.remove_all(&textures);
        }
    }
    Ok(Some(copy))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::npc_creature::test_plugin::{plugin, rec, sub};
    use conv_core::world::FormKey;

    const OUT: &str = "Out.esm";
    const SOURCE: &str = "SeventySix.esm";

    fn property(id: u16, value1: u32) -> Vec<u8> {
        let mut row = vec![0u8; PROPERTY_ROW_LEN];
        row[8..10].copy_from_slice(&id.to_le_bytes());
        row[12..16].copy_from_slice(&value1.to_le_bytes());
        row
    }

    fn omod_data(rows: &[Vec<u8>]) -> Vec<u8> {
        let mut data = vec![0u8; 20];
        data[4..8].copy_from_slice(&(rows.len() as u32).to_le_bytes());
        data[10..14].copy_from_slice(b"ARMO");
        data.extend(0u32.to_le_bytes());
        data.extend(0u32.to_le_bytes());
        rows.iter().for_each(|row| data.extend(row));
        data
    }

    fn armo(form_id: u32, addons: &[(u16, u32)]) -> Rec {
        let mut subs = vec![sub(b"EDID", *b"Armor_Backpack_Standard\0")];
        for (index, arma) in addons {
            subs.push(sub(b"INDX", index.to_le_bytes()));
            subs.push(sub(b"MODL", arma.to_le_bytes()));
        }
        subs.push(sub(b"DATA", vec![0; 12]));
        rec(b"ARMO", form_id, subs)
    }

    #[test]
    fn a_skin_layout_model_becomes_its_own_addon() {
        let layout = rec(b"ARMA", 0x0000_0810, vec![
            sub(b"EDID", *b"AA_BP_Attach_Layout27\0"),
            sub(b"MOD2", *b"atx\\backpacks\\_attachment_layouts\\BP_Attachment_Layout27.nif\0"),
            sub(b"MO2T", vec![1, 2, 3]),
            sub(b"MOD3", *b"atx\\backpacks\\_attachment_layouts\\BP_Attachment_Layout27.nif\0"),
        ]);
        let plain = rec(b"ARMA", 0x0000_0811, vec![sub(b"EDID", *b"AA_Backpack_Standard\0")]);
        let target = plugin(OUT, &[], &[
            armo(0x0000_0800, &[(0, 0x0000_0811), (27, 0x0000_0810)]),
            armo(0x0000_0801, &[(0, 0x0000_0811)]),
            layout,
            plain,
            rec(b"OMOD", 0x0000_0820, vec![sub(b"DATA", omod_data(&[property(3, 0x0000_0830), property(ADDON_INDEX_PROPERTY, 27)]))]),
            rec(b"OMOD", 0x0000_0821, vec![sub(b"DATA", omod_data(&[property(ADDON_INDEX_PROPERTY, 27)]))]),
            rec(b"OMOD", 0x0000_0822, vec![sub(b"DATA", omod_data(&[property(ADDON_INDEX_PROPERTY, 27)]))]),
        ]);
        let source = plugin(SOURCE, &[], &[
            rec(b"OMOD", 0x0000_0820, vec![sub(b"DATA", omod_data(&[property(LAYOUT_MODEL_PROPERTY, 0x0000_0840)]))]),
            rec(b"OMOD", 0x0000_0821, vec![sub(b"DATA", omod_data(&[property(LAYOUT_MODEL_PROPERTY, 0x0000_0841)]))]),
            rec(b"OMOD", 0x0000_0822, vec![
                sub(b"MODL", *b"atx/BackPacks/Skippy/Skippy.nif\0"),
                sub(b"DATA", omod_data(&[property(LAYOUT_MODEL_PROPERTY, 0x0000_0843), property(LAYOUT_MODEL_PROPERTY, 0x0000_0842)])),
            ]),
            rec(b"ARTO", 0x0000_0840, vec![sub(b"MODL", *b"ATX/BackPacks/ForagersRucksack/BP_Attachment_Layout27_straps.nif\0")]),
            rec(b"ARTO", 0x0000_0841, vec![sub(b"MODL", *b"atx/BackPacks/Backpack_04/backpack_04_go.nif\0")]),
            rec(b"ARTO", 0x0000_0842, vec![sub(b"MODL", *b"atx/backpacks/_attachment_layouts/bp_attachment_layout27.nif\0")]),
            rec(b"ARTO", 0x0000_0843, vec![sub(b"MODL", *b"ATX/BackPacks/Skippy/Skippy.nif\0")]),
        ]);
        let mut world = World::new(target, vec![], Some(Arc::new(source)));
        for local in [0x820, 0x821, 0x822] {
            let source = FormKey { plugin: world.plugin_id(SOURCE).unwrap(), local };
            let target = FormKey { plugin: world.plugin_id(OUT).unwrap(), local };
            world.add_mapping(source, target);
        }
        let tally = run(&mut world, &Ctx::default()).unwrap();
        assert_eq!((tally.added, tally.changed), (1, 2), "one layout copy; the skin and the one ARMO listing the layout");

        let copy = tally.upserts.iter().find(|r| r.sig == *b"ARMA").unwrap();
        let straps = b"ATX\\BackPacks\\ForagersRucksack\\BP_Attachment_Layout27_straps.nif\0".as_slice();
        assert_eq!(copy.first(b"MOD2"), Some(straps));
        assert_eq!(copy.first(b"MOD3"), Some(straps));
        assert_eq!(copy.first(b"MO2T"), None, "the layout's texture hashes describe another mesh");
        assert_eq!(copy.first(b"EDID"), Some(b"AA_BP_Attach_Layout27_BP_Attachment_Layout27_straps\0".as_slice()));

        let armor = tally.upserts.iter().find(|r| r.form_id == 0x0000_0800).unwrap();
        assert_eq!(addons(armor), vec![(0, 0x0000_0811), (27, 0x0000_0810), (28, copy.form_id)]);
        assert_eq!(armor.subs.last().unwrap().sig, *b"DATA");
        assert!(!tally.upserts.iter().any(|r| r.form_id == 0x0000_0801), "an ARMO without layout 27 is left alone");

        let skin = tally.upserts.iter().find(|r| r.form_id == 0x0000_0820).unwrap();
        assert_eq!(addon_index(skin.first(b"DATA").unwrap()), Some(28));
        assert!(!tally.upserts.iter().any(|r| r.form_id == 0x0000_0821 || r.form_id == 0x0000_0822));
    }

    #[test]
    fn backpack_skins_resolve_on_every_armor_and_hide_the_full_pack() {
        let plain = *b"atx\\BackPacks\\_Attachment_Layouts\\BP_Attachment_Layout01.nif\0";
        let skin_data = |rows: &[Vec<u8>]| {
            let mut data = omod_data(rows);
            data[DATA_ATTACH_POINT_OFFSET..DATA_ATTACH_POINT_OFFSET + 4].copy_from_slice(&(0x0800_0000 | BACKPACK_SKIN_ATTACH_POINT).to_le_bytes());
            data
        };
        let mut standard = armo(0x0000_0800, &[(0, 0x0000_0811), (1, 0x0000_0810)]);
        standard.subs.push(sub(b"FNAM", vec![0; 8]));
        let target = plugin(OUT, &[], &[
            standard,
            armo(0x0000_0801, &[(0, 0x0000_0813), (1, 0x0000_0812)]),
            rec(b"ARMA", 0x0000_0810, vec![sub(b"EDID", *b"AA_BP_Attach_Layout01\0"), sub(b"MOD2", plain)]),
            rec(b"ARMA", 0x0000_0811, vec![sub(b"EDID", *b"AA_Backpack_Standard\0"), sub(b"MOD2", *b"BackPacks\\Backpack_01\\Backpack_01_M.nif\0")]),
            rec(b"ARMA", 0x0000_0812, vec![sub(b"EDID", *b"AA_Other\0"), sub(b"MOD2", *b"other.nif\0")]),
            rec(b"ARMA", 0x0000_0813, vec![sub(b"EDID", *b"AA_Other_Base\0")]),
            rec(b"OMOD", 0x0000_0820, vec![sub(b"DATA", skin_data(&[property(ADDON_INDEX_PROPERTY, 1)]))]),
        ]);
        let source = plugin(SOURCE, &[], &[
            rec(b"OMOD", 0x0000_0820, vec![sub(b"DATA", omod_data(&[property(LAYOUT_MODEL_PROPERTY, 0x0000_0840)]))]),
            rec(b"ARTO", 0x0000_0840, vec![sub(b"MODL", *b"atx/BackPacks/_Attachment_Layouts/BP_Attachment_Layout01.nif\0")]),
        ]);
        let mut world = World::new(target, vec![], Some(Arc::new(source)));
        let source = FormKey { plugin: world.plugin_id(SOURCE).unwrap(), local: 0x820 };
        let target = FormKey { plugin: world.plugin_id(OUT).unwrap(), local: 0x820 };
        world.add_mapping(source, target);
        let tally = run(&mut world, &Ctx::default()).unwrap();

        let copy = tally.upserts.iter().find(|r| r.sig == *b"ARMA").unwrap();
        let skin = tally.upserts.iter().find(|r| r.form_id == 0x0000_0820).unwrap();
        assert_eq!(addon_index(skin.first(b"DATA").unwrap()), Some(2));

        let standard = tally.upserts.iter().find(|r| r.form_id == 0x0000_0800).unwrap();
        assert_eq!(addons(standard), vec![(1, 0x0000_0810), (2, 0x0000_0810), (3, 0x0000_0811)], "the skin's index lists the plain layout; the full pack is base-only");
        assert_eq!(standard.first(b"FNAM").unwrap()[FNAM_BASE_ADDON_INDEX_OFFSET..FNAM_BASE_ADDON_INDEX_OFFSET + 2], [3, 0]);

        let other = tally.upserts.iter().find(|r| r.form_id == 0x0000_0801).unwrap();
        assert_eq!(addons(other), vec![(0, 0x0000_0813), (1, 0x0000_0812), (2, copy.form_id)], "an ARMO not listing the skin's layout keeps index 0");
    }
}

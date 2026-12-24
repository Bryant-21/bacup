//! OMOD, object-template and keyword-array rules over raw subrecords.

use conv_translate::default::Kind;
use conv_translate::driver::Cand;
use conv_translate::site::{FormKey, SiteKind};
use conv_translate::world::{Outcome, World};

use super::fields::{edit, eid_lower, key, plugin_is, Entry, FO4_MASTER, FO76_MASTER, V};

const TESLA_CANNON_BASE_MODEL: &str = "weapons/teslacannon/weapon_teslacannon.nif";
const POWER_ARMOR_MODEL_PREFIX: &str = "actors/powerarmor/";

const PROPERTY_ROW_LEN: usize = 24;
const PROPERTY_FUNCTION_TYPE_OFFSET: usize = 4;
const PROPERTY_ID_OFFSET: usize = 8;
const PROPERTY_COUNT_OFFSET: usize = 4;
const OBTS_FIXED_HEADER_LEN: usize = 16;
const OBTS_KEYWORD_COUNT_OFFSET: usize = 15;
const OBTS_INCLUDE_ROW_LEN: usize = 7;
const DATA_HEADER_LEN: usize = 20;
const DATA_FORM_TYPE_OFFSET: usize = 10;
const DATA_ATTACH_POINT_OFFSET: usize = 16;
const DATA_INCLUDE_ROW_LEN: usize = 7;
const FO76_MSTT_FORM_TYPE: u32 = 0x5454_534D;
const LIBERATOR_BODY_ARMOR_OMOD: &str = "bot_liberator_bodyarmor";
const LIBERATOR_RACE: &str = "liberatorrace";
const FO4_AP_BOT_ARMOR_SLOT1: u32 = 0x000C_3666;

/// FO76's six per-part power-armor attach points (`ap_PowerArmor_HeadMod` to `LLegMod`): the same object ids
/// in both games, opposite meanings (FO76 paint slot, FO4 structural root).
const FO76_POWER_ARMOR_PART_ATTACH_POINTS: [u32; 6] = [0x0003_DAFC, 0x0005_5F8C, 0x0005_5F8D, 0x0005_5F8E, 0x0005_5F8F, 0x0005_5F90];
const FO4_AP_POWER_ARMOR_PAINT: u32 = 0x0017_DAA8;
const FO4_STRUCTURAL_MOD_ATTACH_POINTS: [u32; 13] = [
    0x0002_4004, 0x0002_249C, 0x0002_249D, 0x0002_249F, 0x0002_2499, 0x0005_D4D7, 0x0014_9CA8, 0x0014_CDA5, 0x001E_9904, 0x001E_9905, 0x001E_9906,
    0x001E_8CAD, 0x0005_524C,
];
/// FO76 attach points whose mod model is the only geometry its slot draws, also exempt from the material-swap
/// model strip: `ap_Backpack_MaterialMod` (the backpack mesh, on an empty layout ARMA),
/// `ap_Backpack_EffectMod`, `ap_Backpack_FlairMod1/2` and `ap_PowerArmor_Misc` (jetpacks).
const FO76_SOLE_MODEL_ATTACH_POINTS: [u32; 5] = [0x0047_876F, 0x0047_8770, 0x0047_8771, 0x0047_87FA, 0x0017_DAA7];
const FO76_REDUNDANT_OMOD_TARGET_KEYWORDS: &[u32] = &[0x0037_D0B2];

#[derive(Clone, Copy)]
enum Target {
    Weapon,
    Armor,
    Actor,
    Object,
}

fn valid_property(target: Target, id: u16) -> bool {
    match target {
        Target::Weapon => id <= 94,
        Target::Armor => id <= 13,
        Target::Actor => id <= 5,
        Target::Object => false,
    }
}

fn material_swap_property(target: Target) -> Option<u16> {
    match target {
        Target::Weapon => Some(89),
        Target::Armor => Some(13),
        Target::Actor => Some(5),
        Target::Object => None,
    }
}

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    b.get(at..at + 4).map(|x| u32::from_le_bytes(x.try_into().unwrap()))
}

fn set_u32_at(b: &mut [u8], at: usize, v: u32) {
    if let Some(x) = b.get_mut(at..at + 4) {
        x.copy_from_slice(&v.to_le_bytes());
    }
}

fn is_pa_part(raw: u32) -> bool {
    FO76_POWER_ARMOR_PART_ATTACH_POINTS.contains(&(raw & 0x00FF_FFFF))
}

fn form_ids(e: &Entry) -> Option<Vec<Option<FormKey>>> {
    (e.kind == Kind::FormIds).then(|| {
        (0..e.data.len() / 4)
            .map(|i| {
                e.sites.iter().find(|(off, _)| *off as usize == 4 * i).and_then(|(_, s)| match s {
                    SiteKind::FormRef(k) => Some(*k),
                    SiteKind::LStr(_) => None,
                })
            })
            .collect()
    })
}

fn set_form_ids(e: &mut Entry, items: &[Option<FormKey>]) {
    e.data.clear();
    e.sites.clear();
    for item in items {
        match item {
            Some(k) => {
                e.sites.push((e.data.len() as u32, SiteKind::FormRef(*k)));
                e.data.extend_from_slice(&(k.local & 0x00FF_FFFF).to_le_bytes());
            }
            None => e.data.extend_from_slice(&[0; 4]),
        }
    }
}

fn dedupe_form_ids(e: &mut Entry) -> bool {
    if let Some(items) = form_ids(e) {
        let mut unique: Vec<Option<FormKey>> = Vec::with_capacity(items.len());
        for item in &items {
            if !unique.contains(item) {
                unique.push(*item);
            }
        }
        let changed = unique.len() != items.len();
        if changed {
            set_form_ids(e, &unique);
        }
        return changed;
    }
    let Some(bytes) = e.raw_mut() else { return false };
    let before = bytes.len();
    let chunks = bytes.chunks_exact(4);
    let rest = chunks.remainder().to_vec();
    let (mut seen, mut out) = (Vec::new(), Vec::with_capacity(before));
    for c in chunks {
        let raw = u32::from_le_bytes(c.try_into().unwrap());
        if !seen.contains(&raw) {
            seen.push(raw);
            out.extend_from_slice(c);
        }
    }
    out.extend_from_slice(&rest);
    *bytes = out;
    bytes.len() != before
}

fn form_ids_len(e: &Entry) -> Option<usize> {
    match e.kind {
        Kind::FormIds | Kind::Bytes | Kind::Relaid => Some(e.data.len() / 4),
        _ => None,
    }
}

fn data_form_type(e: &Entry) -> Option<u32> {
    e.raw().and_then(|b| u32_at(b, DATA_FORM_TYPE_OFFSET))
}

fn data_target(e: &Entry) -> Target {
    match data_form_type(e).map(u32::to_le_bytes).as_ref() {
        Some(b"WEAP") => Target::Weapon,
        Some(b"ARMO" | b"ARMA") => Target::Armor,
        Some(b"NPC_") => Target::Actor,
        _ => Target::Object,
    }
}

fn data_properties(b: &[u8]) -> Option<(usize, usize)> {
    if b.len() < DATA_HEADER_LEN + 4 {
        return None;
    }
    let includes = (u32_at(b, 0)? as usize).checked_mul(DATA_INCLUDE_ROW_LEN)?;
    let count = u32_at(b, PROPERTY_COUNT_OFFSET)? as usize;
    let slots = (u32_at(b, DATA_HEADER_LEN)? as usize).checked_mul(4)?;
    let start = (DATA_HEADER_LEN + 4).checked_add(slots)?.checked_add(4)?.checked_add(includes)?;
    Some((start, count))
}

fn rows_fit(b: &[u8], start: usize, count: usize) -> bool {
    count.checked_mul(PROPERTY_ROW_LEN).and_then(|l| start.checked_add(l)).is_some_and(|end| end <= b.len())
}

fn row_property(b: &[u8], row: usize) -> Option<u16> {
    b.get(row + PROPERTY_ID_OFFSET..row + PROPERTY_ID_OFFSET + 2).map(|x| u16::from_le_bytes([x[0], x[1]]))
}

fn data_has_property(b: &[u8], id: u16) -> bool {
    let Some((start, count)) = data_properties(b) else { return false };
    (0..count).any(|i| row_property(b, start + i * PROPERTY_ROW_LEN) == Some(id))
}

fn strip_property_rows(b: &mut Vec<u8>, start: usize, count: usize, target: Target) {
    if !rows_fit(b, start, count) {
        return;
    }
    let end = start + count * PROPERTY_ROW_LEN;
    let kept: Vec<u8> = b[start..end].chunks_exact(PROPERTY_ROW_LEN).filter(|row| valid_property(target, row_property(row, 0).unwrap())).flatten().copied().collect();
    let kept_count = kept.len() / PROPERTY_ROW_LEN;
    if kept_count == count {
        return;
    }
    let suffix = b[end..].to_vec();
    b.truncate(start);
    b.extend_from_slice(&kept);
    b.extend_from_slice(&suffix);
    set_u32_at(b, PROPERTY_COUNT_OFFSET, kept_count as u32);
}

fn strip_obts_rows(b: &mut Vec<u8>, target: Target) {
    if b.len() < OBTS_FIXED_HEADER_LEN + 2 {
        return;
    }
    let (Some(includes), Some(count)) = (u32_at(b, 0), u32_at(b, PROPERTY_COUNT_OFFSET)) else { return };
    let keywords = b[OBTS_KEYWORD_COUNT_OFFSET] as usize;
    let Some(start) = (keywords * 4 + OBTS_FIXED_HEADER_LEN + 2).checked_add((includes as usize).checked_mul(OBTS_INCLUDE_ROW_LEN).unwrap_or(usize::MAX)) else { return };
    strip_property_rows(b, start, count as usize, target);
}

fn attach_point(fields: &[Entry]) -> Option<u32> {
    fields.iter().find(|e| e.is(b"DATA")).and_then(|e| e.raw().filter(|b| b.len() >= DATA_HEADER_LEN).and_then(|b| u32_at(b, DATA_ATTACH_POINT_OFFSET)))
}

fn model_path(e: &Entry) -> Option<String> {
    match e.v() {
        V::Str(s) => Some(String::from_utf8_lossy(s).into_owned()),
        V::Bytes(b) => std::str::from_utf8(b).ok().map(str::to_string),
        _ => None,
    }
}

fn normal_path(path: &str) -> String {
    path.trim_end_matches('\0').replace('\\', "/").to_ascii_lowercase()
}

fn has_material_swap_data(fields: &[Entry]) -> bool {
    fields.iter().any(|e| e.is(b"MODS"))
        || fields.iter().filter(|e| e.is(b"DATA")).any(|e| material_swap_property(data_target(e)).is_some_and(|id| e.raw().is_some_and(|b| data_has_property(b, id))))
}

fn has_power_armor_model(fields: &[Entry]) -> bool {
    let on_part_root = attach_point(fields).is_some_and(is_pa_part);
    fields.iter().filter(|e| e.is(b"MODL")).filter_map(model_path).any(|p| {
        let p = normal_path(&p);
        !p.is_empty() && (on_part_root || p.starts_with(POWER_ARMOR_MODEL_PREFIX))
    })
}

fn attaches_at_structural_point(fields: &[Entry]) -> bool {
    attach_point(fields).is_some_and(|raw| {
        let local = raw & 0x00FF_FFFF;
        FO4_STRUCTURAL_MOD_ATTACH_POINTS.contains(&local) || FO76_SOLE_MODEL_ATTACH_POINTS.contains(&local)
    })
}

pub fn strip_redundant_omod_target_keywords(world: &World, c: &mut Cand) -> Outcome {
    if c.rec.sig != *b"OMOD" {
        return Outcome::KEEP;
    }
    edit(c, |fields| {
        if has_material_swap_data(fields) {
            return;
        }
        let drop = |raw: u32| FO76_REDUNDANT_OMOD_TARGET_KEYWORDS.contains(&(raw & 0x00FF_FFFF));
        for e in fields.iter_mut().filter(|e| e.is(b"MNAM")) {
            if let Some(items) = form_ids(e) {
                let kept: Vec<_> = items.into_iter().filter(|k| !k.is_some_and(|k| plugin_is(world, k, FO76_MASTER) && drop(k.local))).collect();
                set_form_ids(e, &kept);
            } else if let Some(b) = e.raw_mut() {
                let mut out = Vec::with_capacity(b.len());
                for chunk in b.chunks(4) {
                    if chunk.len() == 4 && drop(u32::from_le_bytes(chunk.try_into().unwrap())) {
                        continue;
                    }
                    out.extend_from_slice(chunk);
                }
                *b = out;
            }
        }
        fields.retain(|e| !e.is(b"MNAM") || !(matches!(e.kind, Kind::FormIds | Kind::Bytes | Kind::Relaid) && e.data.is_empty()));
    });
    Outcome::KEEP
}

/// The Tesla cannon receiver (`INDX` 0, base weapon model) drops its model: FO4 would attach a second copy of
/// the whole weapon.
pub fn strip_tesla_cannon_receiver_model(_world: &World, c: &mut Cand) -> Outcome {
    if c.rec.sig != *b"OMOD" {
        return Outcome::KEEP;
    }
    edit(c, |fields| {
        let index_zero = fields.iter().any(|e| {
            e.is(b"INDX")
                && match e.v() {
                    V::Uint(i) => i == 0,
                    V::Int(i) => i == 0,
                    V::Bytes(b) => b == [0],
                    _ => false,
                }
        });
        if !index_zero || !fields.iter().filter(|e| e.is(b"MODL")).filter_map(model_path).any(|p| normal_path(&p) == TESLA_CANNON_BASE_MODEL) {
            return;
        }
        fields.retain(|e| !matches!(&e.sig, b"MODL" | b"MODB" | b"MODT" | b"MODS" | b"MODF" | b"MODD" | b"XFLG" | b"ENLT" | b"ENLS" | b"AUUV" | b"INDX"));
    });
    Outcome::KEEP
}

/// Material-swap OMODs lose their model (FO4 would draw it twice), unless it is a power armor piece,
/// a weapon's structural part, the sole model of its slot (backpacks, flairs, jetpacks) or a robot part
/// (an `NPC_` mod: the part is the only geometry at its attach point; Rose's Miss Nanny parts drew nothing).
pub fn strip_material_omod_models(_world: &World, c: &mut Cand) -> Outcome {
    if c.rec.sig != *b"OMOD" {
        return Outcome::KEEP;
    }
    edit(c, |fields| {
        if material_model_is_redundant(fields) {
            fields.retain(|e| !matches!(&e.sig, b"MODL" | b"MODB" | b"MODT" | b"MODF"));
        }
    });
    Outcome::KEEP
}

fn material_model_is_redundant(fields: &[Entry]) -> bool {
    let actor_part = fields.iter().filter(|e| e.is(b"DATA")).any(|e| matches!(data_target(e), Target::Actor));
    has_material_swap_data(fields) && !actor_part && !has_power_armor_model(fields) && !attaches_at_structural_point(fields)
}

pub fn dedupe_mapped_keyword_arrays(_world: &World, c: &mut Cand) -> Outcome {
    let (array, sync_count) = match &c.rec.sig {
        b"OMOD" => (*b"MNAM", false),
        b"ARMO" => (*b"KWDA", true),
        _ => return Outcome::KEEP,
    };
    edit(c, |fields| {
        let mut changed = false;
        for e in fields.iter_mut().filter(|e| e.sig == array) {
            changed |= dedupe_form_ids(e);
        }
        if !changed || !sync_count {
            return;
        }
        let count = fields.iter().filter(|e| e.sig == array).filter_map(form_ids_len).sum::<usize>().try_into().unwrap_or(u32::MAX);
        if let Some(e) = fields.iter_mut().find(|e| e.is(b"KSIZ")) {
            e.write_u32(count);
        }
    });
    Outcome::KEEP
}

pub fn drop_mstt_omod_data(_world: &World, c: &mut Cand) -> Outcome {
    if c.rec.sig != *b"OMOD" {
        return Outcome::KEEP;
    }
    edit(c, |fields| fields.retain(|e| !e.is(b"DATA") || data_form_type(e) != Some(FO76_MSTT_FORM_TYPE)));
    Outcome::KEEP
}

pub fn strip_invalid_object_mod_properties(_world: &World, c: &mut Cand) -> Outcome {
    let obts = match &c.rec.sig {
        b"WEAP" => Some(Target::Weapon),
        b"ARMO" => Some(Target::Armor),
        b"NPC_" => Some(Target::Actor),
        b"OMOD" => None,
        _ => return Outcome::KEEP,
    };
    edit(c, |fields| match obts {
        Some(target) => {
            for e in fields.iter_mut().filter(|e| e.is(b"OBTS")) {
                if let Some(b) = e.raw_mut() {
                    strip_obts_rows(b, target);
                }
            }
        }
        None => {
            for e in fields.iter_mut().filter(|e| e.is(b"DATA")) {
                let target = data_target(e);
                if let Some(b) = e.raw_mut()
                    && let Some((start, count)) = data_properties(b)
                {
                    strip_property_rows(b, start, count, target);
                }
            }
        }
    });
    Outcome::KEEP
}

/// ARMO object-template includes attach at index 0. FO4's workbench adds every mod at index 0 and replaces
/// only a mod with the same attach point and index, so FO76's default backpack flairs (indices 1 and 2) could
/// never be swapped out.
pub fn zero_armor_template_include_indices(_world: &World, c: &mut Cand) -> Outcome {
    if c.rec.sig != *b"ARMO" {
        return Outcome::KEEP;
    }
    edit(c, |fields| {
        for e in fields.iter_mut().filter(|e| e.is(b"OBTS")) {
            if let Some(b) = e.raw_mut() {
                zero_obts_include_indices(b);
            }
        }
    });
    Outcome::KEEP
}

fn zero_obts_include_indices(b: &mut [u8]) {
    let (Some(includes), Some(&keywords)) = (u32_at(b, 0), b.get(OBTS_KEYWORD_COUNT_OFFSET)) else { return };
    let start = keywords as usize * 4 + OBTS_FIXED_HEADER_LEN + 2;
    for row in 0..includes as usize {
        if let Some(index) = b.get_mut(start + row * OBTS_INCLUDE_ROW_LEN + 4) {
            *index = 0;
        }
    }
}

pub fn normalize_omod_material_swap_functions(_world: &World, c: &mut Cand) -> Outcome {
    if c.rec.sig != *b"OMOD" {
        return Outcome::KEEP;
    }
    edit(c, |fields| {
        for e in fields.iter_mut().filter(|e| e.is(b"DATA")) {
            let Some(id) = material_swap_property(data_target(e)) else { continue };
            let Some(b) = e.raw_mut() else { continue };
            let Some((start, count)) = data_properties(b) else { continue };
            if !rows_fit(b, start, count) {
                continue;
            }
            for i in 0..count {
                let row = start + i * PROPERTY_ROW_LEN;
                if row_property(b, row) == Some(id) {
                    b[row + PROPERTY_FUNCTION_TYPE_OFFSET] = 2;
                }
            }
        }
    });
    Outcome::KEEP
}

pub fn retarget_power_armor_paint_attach_point(_world: &World, c: &mut Cand) -> Outcome {
    if c.rec.sig != *b"OMOD" {
        return Outcome::KEEP;
    }
    edit(c, |fields| {
        if has_power_armor_model(fields) {
            return;
        }
        for e in fields.iter_mut().filter(|e| e.is(b"DATA")) {
            if let Some(b) = e.raw_mut().filter(|b| b.len() >= DATA_HEADER_LEN) {
                let raw = u32_at(b, DATA_ATTACH_POINT_OFFSET).unwrap();
                if is_pa_part(raw) {
                    set_u32_at(b, DATA_ATTACH_POINT_OFFSET, (raw & 0xFF00_0000) | FO4_AP_POWER_ARMOR_PAINT);
                }
            }
        }
    });
    Outcome::KEEP
}

pub fn expose_power_armor_paint_slot(world: &World, c: &mut Cand) -> Outcome {
    if c.rec.sig != *b"ARMO" {
        return Outcome::KEEP;
    }
    let paint = key(world, FO4_MASTER, FO4_AP_POWER_ARMOR_PAINT);
    edit(c, |fields| {
        for e in fields.iter_mut().filter(|e| e.is(b"APPR")) {
            if let Some(mut items) = form_ids(e) {
                if items.iter().flatten().any(|k| is_pa_part(k.local)) {
                    items.push(Some(paint));
                    set_form_ids(e, &items);
                }
            } else if let Some(b) = e.raw_mut() {
                let master = b.chunks_exact(4).map(|x| u32::from_le_bytes(x.try_into().unwrap())).find(|raw| is_pa_part(*raw)).map(|raw| raw & 0xFF00_0000);
                if let Some(master) = master {
                    b.extend_from_slice(&(master | FO4_AP_POWER_ARMOR_PAINT).to_le_bytes());
                }
            }
            dedupe_form_ids(e);
        }
    });
    Outcome::KEEP
}

pub fn repair_liberator_body_omod_attach_point(_world: &World, c: &mut Cand) -> Outcome {
    if c.rec.sig != *b"OMOD" || eid_lower(c).as_deref() != Some(LIBERATOR_BODY_ARMOR_OMOD) {
        return Outcome::KEEP;
    }
    edit(c, |fields| {
        for e in fields.iter_mut().filter(|e| e.is(b"DATA")) {
            if let Some(b) = e.raw_mut().filter(|b| b.len() >= DATA_HEADER_LEN) {
                set_u32_at(b, DATA_ATTACH_POINT_OFFSET, FO4_AP_BOT_ARMOR_SLOT1);
            }
        }
    });
    Outcome::KEEP
}

pub fn ensure_liberator_race_armor_attach_slot(world: &World, c: &mut Cand) -> Outcome {
    if c.rec.sig != *b"RACE" || eid_lower(c).as_deref() != Some(LIBERATOR_RACE) {
        return Outcome::KEEP;
    }
    let slot = key(world, FO4_MASTER, FO4_AP_BOT_ARMOR_SLOT1);
    edit(c, |fields| {
        for e in fields.iter_mut().filter(|e| e.is(b"APPR")) {
            if let Some(mut items) = form_ids(e) {
                if !items.contains(&Some(slot)) {
                    items.push(Some(slot));
                    set_form_ids(e, &items);
                }
            } else if let Some(b) = e.raw_mut()
                && !b.chunks_exact(4).any(|x| u32::from_le_bytes(x.try_into().unwrap()) == FO4_AP_BOT_ARMOR_SLOT1)
            {
                b.extend_from_slice(&FO4_AP_BOT_ARMOR_SLOT1.to_le_bytes());
            }
        }
    });
    Outcome::KEEP
}

#[cfg(test)]
mod tests {
    use super::*;

    fn data_with_rows(rows: &[(u8, u16)]) -> Vec<u8> {
        let mut b = vec![0u8; DATA_HEADER_LEN];
        set_u32_at(&mut b, PROPERTY_COUNT_OFFSET, rows.len() as u32);
        b[DATA_FORM_TYPE_OFFSET..DATA_FORM_TYPE_OFFSET + 4].copy_from_slice(b"WEAP");
        b.extend_from_slice(&[0; 4]);
        b.extend_from_slice(&[0; 4]);
        for (ft, id) in rows {
            let mut row = vec![0u8; PROPERTY_ROW_LEN];
            row[PROPERTY_FUNCTION_TYPE_OFFSET] = *ft;
            row[PROPERTY_ID_OFFSET..PROPERTY_ID_OFFSET + 2].copy_from_slice(&id.to_le_bytes());
            b.extend_from_slice(&row);
        }
        b.extend_from_slice(b"tail");
        b
    }

    #[test]
    fn property_rows_strip_and_swap() {
        let mut b = data_with_rows(&[(0, 89), (0, 120), (1, 3)]);
        let e = Entry::bytes(b"DATA", &b);
        assert!(data_has_property(e.raw().unwrap(), 89));
        let (start, count) = data_properties(&b).unwrap();
        strip_property_rows(&mut b, start, count, Target::Weapon);
        assert_eq!(u32_at(&b, PROPERTY_COUNT_OFFSET), Some(2));
        assert_eq!(&b[b.len() - 4..], b"tail");
        assert!(!data_has_property(&b, 120));
    }

    #[test]
    fn backpack_and_jetpack_skins_keep_their_model() {
        let skin = |attach_point: u32, model: &str| {
            let mut data = data_with_rows(&[(0, 13)]);
            data[DATA_FORM_TYPE_OFFSET..DATA_FORM_TYPE_OFFSET + 4].copy_from_slice(b"ARMO");
            set_u32_at(&mut data, DATA_ATTACH_POINT_OFFSET, attach_point);
            vec![Entry::bytes(b"MODL", model.as_bytes()), Entry::bytes(b"DATA", &data)]
        };
        assert!(!material_model_is_redundant(&skin(0x0047_876F, "atx/BackPacks/Backpack_01/Backpack_01.nif")));
        assert!(!material_model_is_redundant(&skin(0x0047_87FA, "atx/backpack_flair/Flair_Skull/ATX_Skull_Flair.nif")));
        assert!(!material_model_is_redundant(&skin(0x0017_DAA7, "atx/actors/powerarmor/characterassets/mods/Jetpack_FreeStates.nif")));
        assert!(material_model_is_redundant(&skin(0x0012_3456, "armor/combat/combatarmor.nif")));
    }

    #[test]
    fn robot_parts_keep_their_model() {
        let mut data = data_with_rows(&[(0, 5)]);
        data[DATA_FORM_TYPE_OFFSET..DATA_FORM_TYPE_OFFSET + 4].copy_from_slice(b"NPC_");
        let part = vec![Entry::bytes(b"MODL", b"Actors/Robot/Parts/Rose_Mohawk.nif"), Entry::bytes(b"DATA", &data)];
        assert!(has_material_swap_data(&part));
        assert!(!material_model_is_redundant(&part));
    }

    #[test]
    fn armor_template_includes_attach_at_index_zero() {
        let mut obts = vec![0u8; OBTS_FIXED_HEADER_LEN];
        set_u32_at(&mut obts, 0, 3);
        obts[OBTS_KEYWORD_COUNT_OFFSET] = 1;
        obts.extend_from_slice(&0x0846_A368u32.to_le_bytes());
        obts.extend_from_slice(&[0, 0]);
        for (omod, index) in [(0x0847_8772u32, 0u8), (0x0847_8774, 1), (0x0847_87FF, 2)] {
            obts.extend_from_slice(&omod.to_le_bytes());
            obts.extend_from_slice(&[index, 0, 1]);
        }
        let mut expected = obts.clone();
        zero_obts_include_indices(&mut obts);
        for row in 0..3 {
            expected[OBTS_FIXED_HEADER_LEN + 4 + 2 + row * OBTS_INCLUDE_ROW_LEN + 4] = 0;
        }
        assert_eq!(obts, expected);
        assert_eq!(&obts[OBTS_FIXED_HEADER_LEN + 6 + 7..OBTS_FIXED_HEADER_LEN + 6 + 11], &0x0847_8774u32.to_le_bytes(), "only the index byte changes");
    }
}

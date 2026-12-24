//! FO76 item mods grant perks through a `Perks` property (weapon 116, armor 18) FO4 does not have. FO4's own
//! legendary mods grant one through an enchantment whose effect applies the perk, so each granted perk gets that
//! enchantment and every mod granting it an `Enchantments` row.
//!
//! Perk cards are left out: Tales owns the ranks of a card and reads the ones an item grants from `ItemEffects`.
//!
//! Runs before `flatten_omod_includes`, which copies the rows of a `_PARENT_` mod into the mods including it.

use conv_core::converter_ids::{ConverterKey, form};
use conv_core::error::ConversionError;
use conv_core::plugin::{Plugin, Rec, Sub};
use conv_core::world::{FormKey, World};
use rustc_hash::{FxHashMap, FxHashSet};

use super::omod_data::{PROPERTY_ROW_LEN, PropertyRow, form_type, layout, property_rows};
use super::{Ctx, Tally, editor_id, own_form_ids_by_object_id, records_of_sig};

const VALUE_TYPE_FORM: u8 = 4;
const FUNCTION_REM: u8 = 1;
const FUNCTION_ADD: u8 = 2;
const PERK_NUM_RANKS: usize = 2;

pub fn run(world: &mut World<'_>, ctx: &Ctx) -> Result<Tally, ConversionError> {
    let mut report = Tally::default();
    let Some(source) = world.source.clone() else { return Ok(report) };
    if !ctx.fo76_to_fo4 {
        return Ok(report);
    }
    let cards = card_perks(&perk_ids(&source), own_form_ids_by_object_id(&source, b"PCRD").into_iter().filter_map(|raw| source.read(raw)).flat_map(|card| card.subs).map(|sub| sub.data));
    let source_own = source.own_index() << 24;
    let mut enchantments: FxHashMap<u32, Option<u32>> = FxHashMap::default();
    for mut omod in records_of_sig(world, b"OMOD") {
        let Some(source_omod) = source.read(source_own | (omod.form_id & 0x00FF_FFFF)) else { continue };
        let Some(source_data) = source_omod.first(b"DATA").filter(|_| source_omod.sig == *b"OMOD") else { continue };
        let Some(target_property) = form_type(source_data).and_then(enchantment_property) else { continue };
        let granted = granted_perks(source_data).into_iter().filter(|perk| !cards.contains(&(perk & 0x00FF_FFFF)));
        let mut rows = Vec::new();
        for perk in granted {
            let enchantment = match enchantments.get(&perk) {
                Some(known) => *known,
                None => {
                    let made = perk_enchantment(world, perk, &mut report)?;
                    enchantments.insert(perk, made);
                    made
                }
            };
            rows.extend(enchantment.map(|raw| enchantment_row(target_property, raw)));
        }
        if let Some(data) = omod.first_mut(b"DATA")
            && append_rows(data, &rows)
        {
            report.upserts.push(omod);
            report.changed += 1;
        }
    }
    Ok(report)
}

fn perk_ids(source: &Plugin) -> FxHashSet<u32> {
    source.form_ids(b"PERK").iter().map(|raw| raw & 0x00FF_FFFF).collect()
}

/// The object ids of the perks the ranks of a perk card name, from every `PCRD` subrecord.
pub fn card_perks(perks: &FxHashSet<u32>, card_subrecords: impl Iterator<Item = Vec<u8>>) -> FxHashSet<u32> {
    card_subrecords
        .filter(|data| data.len() % 4 == 0)
        .flat_map(|data| data.chunks_exact(4).map(|raw| u32::from_le_bytes(raw.try_into().unwrap()) & 0x00FF_FFFF).collect::<Vec<_>>())
        .filter(|id| perks.contains(id))
        .collect()
}

/// The perks an OMOD's source `DATA` grants, as raw source FormIDs.
pub fn granted_perks(source_data: &[u8]) -> Vec<u32> {
    let Some(property) = form_type(source_data).and_then(perk_property) else { return Vec::new() };
    let mut perks = Vec::new();
    for row in property_rows(source_data) {
        let grants = row.property == property && row.value_type == VALUE_TYPE_FORM && row.function != FUNCTION_REM;
        if grants && row.value1 != 0 && !perks.contains(&row.value1) {
            perks.push(row.value1);
        }
    }
    perks
}

fn perk_property(form_type: u32) -> Option<u16> {
    match &form_type.to_le_bytes() {
        b"WEAP" => Some(116),
        b"ARMO" => Some(18),
        _ => None,
    }
}

fn enchantment_property(form_type: u32) -> Option<u16> {
    match &form_type.to_le_bytes() {
        b"WEAP" => Some(65),
        b"ARMO" => Some(0),
        _ => None,
    }
}

fn enchantment_row(property: u16, enchantment: u32) -> [u8; PROPERTY_ROW_LEN] {
    let mut row = [0u8; PROPERTY_ROW_LEN];
    row[0] = VALUE_TYPE_FORM;
    row[4] = FUNCTION_ADD;
    row[8..10].copy_from_slice(&property.to_le_bytes());
    row[12..16].copy_from_slice(&enchantment.to_le_bytes());
    row[16..20].copy_from_slice(&1u32.to_le_bytes());
    row
}

fn append_rows(data: &mut Vec<u8>, rows: &[[u8; PROPERTY_ROW_LEN]]) -> bool {
    let Some(layout) = layout(data) else { return false };
    let present = property_rows(data);
    let added: Vec<u8> = rows.iter().filter(|row| !present.contains(&PropertyRow::from_bytes(*row))).flatten().copied().collect();
    if added.is_empty() {
        return false;
    }
    let count = layout.property_count + added.len() / PROPERTY_ROW_LEN;
    data.splice(layout.properties_end..layout.properties_end, added);
    data[4..8].copy_from_slice(&(count as u32).to_le_bytes());
    true
}

/// The enchantment applying the source perk; `None` when the perk has no converted record or no effect left in it.
fn perk_enchantment(world: &mut World<'_>, source_perk: u32, report: &mut Tally) -> Result<Option<u32>, ConversionError> {
    let source_key = world.source_key(source_perk);
    let Some((perk_key, perk_raw)) = world.map_source(source_key).and_then(|key| Some((key, world.target_raw(key)?))) else {
        report.warnings.push(format!("grant_fo76_omod_perks:{source_perk:06X}:unmapped"));
        return Ok(None);
    };
    if world.is_target_plugin(perk_key)
        && let Some(mut perk) = world.target_record(perk_raw)
        && allow_one_rank(&mut perk)
    {
        report.upserts.push(perk);
    }
    let eid = world.source_record(source_key).as_ref().and_then(editor_id).unwrap_or_else(|| format!("{source_perk:06X}"));
    let mut allocate = |kind: &'static str| -> Result<u32, ConversionError> {
        let synthetic = FormKey { plugin: world.intern(&format!("B21_GrantedPerk_{kind}_{source_perk:06X}")), local: 1 };
        let key = ConverterKey::new(kind, form(world.name(source_key), source_key.local));
        let made = world.allocate_keyed(synthetic, &key)?;
        world.target_raw(made).ok_or_else(|| ConversionError::InvalidData(format!("{key} is outside the target")))
    };
    let effect = allocate("MGEF.granted_perk")?;
    let enchantment = allocate("ENCH.granted_perk")?;
    report.upserts.push(perk_effect(effect, &eid, perk_raw));
    report.upserts.push(effect_enchantment(enchantment, &eid, effect));
    report.added += 2;
    Ok(Some(enchantment))
}

/// FO4's AddPerk refuses a perk with no ranks; FO76 stores 0 for some one-rank perks.
fn allow_one_rank(perk: &mut Rec) -> bool {
    match perk.first_mut(b"DATA") {
        Some(data) if data.get(PERK_NUM_RANKS) == Some(&0) => {
            data[PERK_NUM_RANKS] = 1;
            true
        }
        _ => false,
    }
}

/// Same `DATA` as Fallout4.esm's 1EC037, the effect of its Bloodied perk.
fn perk_effect(form_id: u32, perk_eid: &str, perk: u32) -> Rec {
    let mut data = vec![0u8; 152];
    data[22..24].copy_from_slice(&[0xFF, 0xFF]);
    data[ARCHETYPE_AT..ARCHETYPE_AT + 4].copy_from_slice(&36u32.to_le_bytes());
    data[ONE_AT..ONE_AT + 4].copy_from_slice(&1f32.to_le_bytes());
    data[PERK_AT..PERK_AT + 4].copy_from_slice(&perk.to_le_bytes());
    data[PERK_AT + 4..PERK_AT + 8].copy_from_slice(&1u32.to_le_bytes());
    record(*b"MGEF", form_id, vec![sub(b"EDID", zstring(&format!("B21_GrantedPerkEffect_{perk_eid}"))), sub(b"DATA", data)])
}

const ARCHETYPE_AT: usize = 64;
const ONE_AT: usize = 112;
const PERK_AT: usize = 136;

fn effect_enchantment(form_id: u32, perk_eid: &str, effect: u32) -> Rec {
    let mut settings = vec![0u8; 36];
    settings[20..24].copy_from_slice(&6u32.to_le_bytes());
    record(
        *b"ENCH",
        form_id,
        vec![
            sub(b"EDID", zstring(&format!("B21_GrantedPerk_{perk_eid}"))),
            sub(b"OBND", vec![0u8; 12]),
            sub(b"ENIT", settings),
            sub(b"EFID", effect.to_le_bytes().to_vec()),
            sub(b"EFIT", vec![0u8; 12]),
        ],
    )
}

fn record(sig: [u8; 4], form_id: u32, subs: Vec<Sub>) -> Rec {
    Rec { sig, form_id, flags: 0, version_control: 0, form_version: 131, version2: 0, subs }
}

fn sub(sig: &[u8; 4], data: Vec<u8>) -> Sub {
    Sub { sig: *sig, data }
}

fn zstring(text: &str) -> Vec<u8> {
    let mut bytes = text.as_bytes().to_vec();
    bytes.push(0);
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::omod_weapons::u32_at;

    fn omod(form_type: &[u8; 4], rows: &[[u8; PROPERTY_ROW_LEN]]) -> Vec<u8> {
        let mut data = vec![0u8; 28];
        data[4..8].copy_from_slice(&(rows.len() as u32).to_le_bytes());
        data[10..14].copy_from_slice(form_type);
        data.extend(rows.iter().flatten());
        data
    }

    #[test]
    fn perk_rows_become_one_enchantment_row_each() {
        let source = omod(b"WEAP", &[enchantment_row(116, 0x915479), enchantment_row(31, 0x471871), enchantment_row(116, 0x915479)]);
        assert_eq!(granted_perks(&source), [0x915479]);
        assert!(granted_perks(&omod(b"ARMO", &[enchantment_row(116, 0x915479)])).is_empty());
        assert_eq!(granted_perks(&omod(b"ARMO", &[enchantment_row(18, 0x8A9FED)])), [0x8A9FED]);

        let mut target = omod(b"WEAP", &[enchantment_row(31, 0x0847_1871)]);
        let row = enchantment_row(65, 0x08FF_0001);
        assert!(append_rows(&mut target, &[row]));
        assert_eq!(property_rows(&target).len(), 2);
        assert_eq!(property_rows(&target)[1], PropertyRow::from_bytes(&row));
        assert!(!append_rows(&mut target, &[row]), "a second run adds nothing");
    }

    #[test]
    fn the_effect_applies_the_perk() {
        let effect = perk_effect(1, "SoleSurvivorPerk", 0x0891_5479);
        let data = effect.first(b"DATA").unwrap();
        assert_eq!((data.len(), u32_at(data, PERK_AT)), (152, Some(0x0891_5479)));
    }
}

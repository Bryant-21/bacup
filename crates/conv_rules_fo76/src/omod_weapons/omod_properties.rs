//! FO76 -> FO4 OMOD `DATA` property values that the translator copies raw.
//! - FO76 reads a float property from the curve table named in the row's last field (FO4's `Step`), in place
//!   of `Value 1`. Rapid's Speed row is `MulAdd 0` + `CT_Legendary_Weapon_Guns_RoF` (0.25), so a raw copy is
//!   +0%. The curve is evaluated into `Value 1` and `Step` zeroed.
//! - `MinPowerPerShot` (87) `Set`/`Add` values get the same unit change as the weapon's own DNAM field.
//! - A weapon Speed `MulAdd` also shortens charge time (see `mirror_speed_onto_charge_time`).
//!
//! Runs before `flatten_omod_includes`, so the `_PARENT_` rows it inlines are already converted.

use conv_core::error::ConversionError;
use std::collections::BTreeSet;

use rustc_hash::FxHashMap;

use super::curves::Curves;
use super::omod_data::{PROPERTY_ROW_LEN, PropertyRow, form_type, layout, property_rows};
use super::templates::PropertyTarget;
use super::{Ctx, Tally, editor_id, records_of_sig};
use conv_core::world::{FormKey, World};

/// FO4 has no item levels; like converted armor, mods get FO76's level-50 (max drop level) value.
const OMOD_CURVE_LEVEL: u16 = 50;
pub const FO76_TO_FO4_MIN_POWER_PER_SHOT_SCALE: f32 = 0.1;
const VALUE_TYPE_FLOAT: u8 = 1;
const FUNCTION_SET: u8 = 0;
const FUNCTION_MUL_ADD: u8 = 1;
const FUNCTION_ADD: u8 = 2;
const PROPERTY_SPEED: u16 = 0;
const PROPERTY_FULL_POWER_SECONDS: u16 = 84;
const PROPERTY_MIN_POWER_PER_SHOT: u16 = 87;

#[derive(Default)]
struct Counts {
    curves_flattened: u32,
    min_power_rescaled: u32,
    charge_time_mirrored: u32,
    dropped_properties: u32,
    dropped_property_ids: BTreeSet<u16>,
}

pub fn run(world: &mut World<'_>, ctx: &Ctx) -> Result<Tally, ConversionError> {
    let mut report = Tally::default();
    let (Some(source), Some(extracted)) = (world.source.clone(), ctx.source_extracted_dir.as_deref()) else {
        return Ok(report);
    };
    if !ctx.fo76_to_fo4 {
        return Ok(report);
    }
    let source_plugin = world.intern(&source.name);
    let mut target_to_source: FxHashMap<FormKey, FormKey> = FxHashMap::default();
    for (s, t) in world.mappings().filter(|(s, _)| s.plugin == source_plugin) {
        target_to_source.entry(t).and_modify(|e| *e = (*e).min(s)).or_insert(s);
    }
    let mut curves = Curves::default();
    let mut counts = Counts::default();
    for mut record in records_of_sig(world, b"OMOD") {
        let target = world.target_key(record.form_id);
        let Some(source_key) = target_to_source.get(&target).copied().or_else(|| {
            (world.is_target_plugin(target) && target.plugin == source_plugin).then_some(FormKey { plugin: source_plugin, local: target.local })
        }) else {
            continue;
        };
        let Some(source_record) = source.read((source.own_index() << 24) | source_key.local) else { continue };
        let Some(source_data) = source_record.first(b"DATA") else { continue };
        let source_rows = property_rows(source_data);
        let property_target = form_type(source_data).map_or(PropertyTarget::Object, PropertyTarget::of_form_type);
        for row in &source_rows {
            if !property_target.accepts(row.property) {
                counts.dropped_properties += 1;
                counts.dropped_property_ids.insert(row.property);
            }
        }
        if source_rows.is_empty() {
            continue;
        }
        let eid = editor_id(&source_record).unwrap_or_else(|| "unknown".into());
        let Some(data) = record.first_mut(b"DATA") else { continue };
        let mut evaluate_curve = |raw: u32| -> Result<f32, ConversionError> {
            if raw == 0 {
                return Err(ConversionError::InvalidData("null_curve".into()));
            }
            curves.y_at_level(&source, extracted, raw, OMOD_CURVE_LEVEL).map(|y| y as f32)
        };
        let mut curve_errors = Vec::new();
        let changed = normalize_data(data, &source_rows, &mut evaluate_curve, &mut counts, &mut curve_errors);
        report.warnings.extend(curve_errors.into_iter().map(|e| format!("normalize_fo76_omod_properties:{eid}:{e}")));
        if changed {
            report.upserts.push(record);
            report.changed += 1;
        }
    }
    if counts.dropped_properties > 0 {
        report.warnings.push(format!(
            "normalize_fo76_omod_properties:filter_dropped_properties:count={};ids={:?}",
            counts.dropped_properties, counts.dropped_property_ids
        ));
    }
    report.message = Some(format!(
        "curves_flattened={} min_power_rescaled={} charge_time_mirrored={} filter_dropped={}",
        counts.curves_flattened, counts.min_power_rescaled, counts.charge_time_mirrored, counts.dropped_properties
    ));
    Ok(report)
}

/// The translator only drops rows, never reorders them, so each target row is paired with the next unconsumed
/// source row of the same value type and property. Value 1 is only changed while it still equals the source
/// value, which keeps a rerun from rescaling twice.
fn normalize_data(
    data: &mut Vec<u8>,
    source_rows: &[PropertyRow],
    evaluate_curve: &mut dyn FnMut(u32) -> Result<f32, ConversionError>,
    counts: &mut Counts,
    curve_errors: &mut Vec<String>,
) -> bool {
    let Some(layout) = layout(data) else { return false };
    let is_weapon = form_type(data) == Some(u32::from_le_bytes(*b"WEAP"));
    let mut changed = false;
    let mut cursor = 0;
    for index in 0..layout.property_count {
        let start = layout.properties_start + index * PROPERTY_ROW_LEN;
        let row = &mut data[start..start + PROPERTY_ROW_LEN];
        let target = PropertyRow::from_bytes(row);
        let Some(offset) = source_rows[cursor..]
            .iter()
            .position(|source| source.value_type == target.value_type && source.property == target.property)
        else {
            continue;
        };
        let source = source_rows[cursor + offset];
        cursor += offset + 1;
        if source.value_type != VALUE_TYPE_FLOAT || target.value1 != source.value1 {
            continue;
        }
        let mut value1 = f32::from_bits(source.value1);
        if source.curve != 0 {
            match evaluate_curve(source.curve) {
                Ok(value) => {
                    value1 = value;
                    row[20..24].copy_from_slice(&0u32.to_le_bytes());
                    counts.curves_flattened += 1;
                }
                Err(error) => curve_errors.push(error.to_string()),
            }
        }
        if is_weapon && source.property == PROPERTY_MIN_POWER_PER_SHOT && matches!(source.function, FUNCTION_SET | FUNCTION_ADD) {
            value1 *= FO76_TO_FO4_MIN_POWER_PER_SHOT_SCALE;
            counts.min_power_rescaled += 1;
        }
        if value1.to_bits() != source.value1 || row[20..24] != source.curve.to_le_bytes() {
            row[12..16].copy_from_slice(&value1.to_bits().to_le_bytes());
            changed = true;
        }
    }
    if is_weapon {
        changed |= mirror_speed_onto_charge_time(data, counts);
    }
    changed
}

/// FO76 applies a Speed `MulAdd` to charge time too: Rapid (+25% Speed) shows "-25% Seconds to Charge" on the
/// Compound Bow (2.0 s -> 1.5 s). FO4 does not, so each one gets a matching `FullPowerSeconds` row.
fn mirror_speed_onto_charge_time(data: &mut Vec<u8>, counts: &mut Counts) -> bool {
    let Some(layout) = layout(data) else { return false };
    let rows = property_rows(data);
    if rows.iter().any(|row| row.property == PROPERTY_FULL_POWER_SECONDS) {
        return false;
    }
    let mirrored: Vec<u8> = rows
        .iter()
        .filter(|row| {
            row.property == PROPERTY_SPEED
                && row.value_type == VALUE_TYPE_FLOAT
                && row.function == FUNCTION_MUL_ADD
                && f32::from_bits(row.value1) != 0.0
        })
        .flat_map(|row| float_mul_add_row(PROPERTY_FULL_POWER_SECONDS, -f32::from_bits(row.value1)))
        .collect();
    if mirrored.is_empty() {
        return false;
    }
    let added = mirrored.len() / PROPERTY_ROW_LEN;
    data.splice(layout.properties_end..layout.properties_end, mirrored);
    data[4..8].copy_from_slice(&((layout.property_count + added) as u32).to_le_bytes());
    counts.charge_time_mirrored += added as u32;
    true
}

fn float_mul_add_row(property: u16, multiplier: f32) -> [u8; PROPERTY_ROW_LEN] {
    let mut row = [0u8; PROPERTY_ROW_LEN];
    row[0] = VALUE_TYPE_FLOAT;
    row[4] = FUNCTION_MUL_ADD;
    row[8..10].copy_from_slice(&property.to_le_bytes());
    row[12..16].copy_from_slice(&multiplier.to_bits().to_le_bytes());
    row
}

#[cfg(test)]
mod tests {
    use super::*;

    const RAPID_CURVE: u32 = 0x004E_7249;

    fn float_row(function: u8, property: u16, value1: f32, curve: u32) -> [u8; PROPERTY_ROW_LEN] {
        let mut row = float_mul_add_row(property, value1);
        row[4] = function;
        row[20..24].copy_from_slice(&curve.to_le_bytes());
        row
    }

    fn omod_data(form_type: &[u8; 4], rows: &[[u8; PROPERTY_ROW_LEN]]) -> Vec<u8> {
        let mut data = vec![0u8; 28];
        data[4..8].copy_from_slice(&(rows.len() as u32).to_le_bytes());
        data[10..14].copy_from_slice(form_type);
        rows.iter().for_each(|row| data.extend_from_slice(row));
        data
    }

    fn normalize(target: &mut Vec<u8>, source: &[u8], counts: &mut Counts) -> (bool, Vec<String>) {
        let mut errors = Vec::new();
        let mut curve = |raw: u32| if raw == RAPID_CURVE { Ok(0.25) } else { Err(ConversionError::Missing(format!("{raw:06X}:missing"))) };
        let changed = normalize_data(target, &property_rows(source), &mut curve, counts, &mut errors);
        (changed, errors)
    }

    fn rows_of(data: &[u8]) -> Vec<(u8, u16, f32, u32)> {
        property_rows(data).into_iter().map(|r| (r.function, r.property, f32::from_bits(r.value1), r.curve)).collect()
    }

    #[test]
    fn rapid_takes_its_curve_value_and_mirrors_onto_charge_time_once() {
        let rapid = omod_data(b"WEAP", &[float_row(FUNCTION_MUL_ADD, PROPERTY_SPEED, 0.0, RAPID_CURVE)]);
        let mut target = rapid.clone();
        let mut counts = Counts::default();
        assert!(normalize(&mut target, &rapid, &mut counts).0);
        assert_eq!(
            rows_of(&target),
            vec![(FUNCTION_MUL_ADD, PROPERTY_SPEED, 0.25, 0), (FUNCTION_MUL_ADD, PROPERTY_FULL_POWER_SECONDS, -0.25, 0)]
        );
        assert_eq!((counts.curves_flattened, counts.charge_time_mirrored), (1, 1));
        let once = target.clone();
        assert!(!normalize(&mut target, &rapid, &mut Counts::default()).0);
        assert_eq!(target, once);
    }

    #[test]
    fn min_power_per_shot_set_and_add_are_rescaled_and_missing_curves_reported() {
        let source = omod_data(
            b"WEAP",
            &[
                float_row(FUNCTION_SET, PROPERTY_MIN_POWER_PER_SHOT, 2.0, 0),
                float_row(FUNCTION_MUL_ADD, PROPERTY_MIN_POWER_PER_SHOT, 0.5, 0),
                float_row(FUNCTION_SET, 3, 1.0, 0x4E_7250),
            ],
        );
        let mut target = source.clone();
        let mut counts = Counts::default();
        let (changed, errors) = normalize(&mut target, &source, &mut counts);
        assert!(changed);
        assert_eq!(rows_of(&target)[0].2, 2.0 * FO76_TO_FO4_MIN_POWER_PER_SHOT_SCALE);
        assert_eq!(rows_of(&target)[1].2, 0.5);
        assert_eq!(errors, vec!["4E7250:missing".to_string()]);
        assert_eq!(counts.min_power_rescaled, 1);
    }
}

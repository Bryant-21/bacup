//! Flattens FO76 curve-table damage and resistances into FO4's fixed values. `EXPL`: FO76 takes an
//! explosion's damage from `DATA.damage_curve_table` whenever one is set (the authored `damage` beside it is
//! a leftover). FO4 has no curve slot, so the curve mean is written into `damage`. `ARMO`: FO76 authors every
//! resistance as 0 plus a curve in the third `DAMA` column. FO4 rows have no curve column, so the level-50
//! curve value fills the matching unset FO4 row.

use conv_core::error::ConversionError;
use rustc_hash::FxHashMap;
use serde::Deserialize;

use conv_core::plugin::Rec;
use conv_core::world::{FormKey, World};

use crate::family::{Ctx, Tally, editor_id, u32_at};
use crate::omod_weapons::curves::{Curves, read_json};

/// shortcut: the `EXPL.DATA` offsets of FO76 `damage_curve_table` and FO4 (form version 131) `damage`,
/// fixed by both schemas; read them from the schema if either layout ever changes.
const FO76_EXPL_CURVE_OFFSET: usize = 24;
const FO4_EXPL_DAMAGE_OFFSET: usize = 28;
const FO76_DAMAGE_TYPE_ROW_LEN: usize = 12;
const FO4_DAMAGE_TYPE_ROW_LEN: usize = 8;
const ARMOR_CURVE_LEVEL: u16 = 50;
const MAX_LEVEL: f64 = 50.0;

/// Both layouts above are FO76 source / FO4 target: any other pair would read an unrelated `DATA`
/// field as a curve FormID.
pub fn applies(run: &conv_core::engine::RunContext<'_>) -> bool {
    run.is_pair("fo76", "fo4") && run.source_extracted_dir.is_some()
}

pub fn run_expl(world: &mut World<'_>, ctx: &Ctx) -> Result<Tally, ConversionError> {
    let mut tally = Tally::default();
    let (Some(extracted), Some(source)) = (ctx.source_extracted_dir.as_deref(), world.source.clone()) else { return Ok(tally) };
    let target_to_source = target_to_source(world);
    let mut means: FxHashMap<u32, Result<u32, ConversionError>> = FxHashMap::default();
    for raw in world.target_form_ids(b"EXPL") {
        let Some(source_rec) = source_for_target(world, &target_to_source, raw) else { continue };
        let Some(curve) = source_rec.first(b"DATA").and_then(|d| u32_at(d, FO76_EXPL_CURVE_OFFSET)).filter(|c| *c != 0) else { continue };
        let mean = means.entry(curve).or_insert_with(|| read_json(&source, extracted, curve).and_then(|(json, label)| mean(&json).map_err(|e| ConversionError::context(format!("{label}:{e}"), e))));
        let damage = match mean {
            Ok(mean) => *mean as f32,
            Err(error) => {
                tally.warnings.push(format!("flatten_expl_curve:{}:{error}", eid(&source_rec)));
                continue;
            }
        };
        let Some(mut rec) = world.target_record(raw) else { continue };
        let Some(word) = rec.first_mut(b"DATA").and_then(|d| d.get_mut(FO4_EXPL_DAMAGE_OFFSET..FO4_EXPL_DAMAGE_OFFSET + 4)) else { continue };
        if *word == damage.to_le_bytes() {
            continue;
        }
        word.copy_from_slice(&damage.to_le_bytes());
        tally.upserts.push(world.encode_target_record(rec)?);
        tally.changed += 1;
    }
    Ok(tally)
}

pub fn run_armo(world: &mut World<'_>, ctx: &Ctx) -> Result<Tally, ConversionError> {
    let mut tally = Tally::default();
    let (Some(extracted), Some(source)) = (ctx.source_extracted_dir.as_deref(), world.source.clone()) else { return Ok(tally) };
    let target_to_source = target_to_source(world);
    let mut curves = Curves::default();
    for raw in world.target_form_ids(b"ARMO") {
        let Some(source_rec) = source_for_target(world, &target_to_source, raw) else { continue };
        let Some(dama) = source_rec.first(b"DAMA") else { continue };
        let rows: Vec<(u32, u32)> = dama
            .chunks_exact(FO76_DAMAGE_TYPE_ROW_LEN)
            .filter(|row| u32_at(row, 0) != Some(0) && u32_at(row, 4) == Some(0))
            .filter_map(|row| {
                let curve = u32_at(row, 8).filter(|c| *c != 0)?;
                Some((target_damage_type(world, u32_at(row, 0)?)?, curve))
            })
            .collect();
        if rows.is_empty() {
            continue;
        }
        let Some(mut rec) = world.target_record(raw) else { continue };
        let mut changed = false;
        for (damage_type, curve) in rows {
            match curves.y_at_level(&source, extracted, curve, ARMOR_CURVE_LEVEL) {
                Ok(value) => changed |= write_unset_resistance(&mut rec, damage_type, value.round().clamp(0.0, u32::MAX as f64) as u32),
                Err(error) => tally.warnings.push(format!("flatten_armo_curve:{}:{error}", eid(&source_rec))),
            }
        }
        if changed {
            tally.upserts.push(world.encode_target_record(rec)?);
            tally.changed += 1;
        }
    }
    Ok(tally)
}

fn eid(rec: &Rec) -> String {
    editor_id(rec).unwrap_or_else(|| "unknown".into())
}

pub(crate) fn target_to_source(world: &World<'_>) -> FxHashMap<FormKey, FormKey> {
    world.mappings().map(|(source, target)| (target, source)).collect()
}

pub(crate) fn source_for_target(world: &World<'_>, target_to_source: &FxHashMap<FormKey, FormKey>, raw: u32) -> Option<Rec> {
    let target = world.target_key(raw);
    let source = target_to_source.get(&target).copied().or_else(|| {
        let source = world.source.as_ref()?;
        let same_plugin = world.is_target_plugin(target) && world.target.name.eq_ignore_ascii_case(&source.name);
        same_plugin.then(|| world.source_key((source.own_index() << 24) | target.local))
    })?;
    world.source_record(source)
}

fn target_damage_type(world: &World<'_>, raw: u32) -> Option<u32> {
    let source = world.source_key(raw);
    if let Some(target) = world.map_source(source) {
        let index = world.target.masters.iter().position(|m| m.eq_ignore_ascii_case(world.name(target))).unwrap_or(world.target.masters.len());
        return (index <= 0xFF).then_some(((index as u32) << 24) | target.local);
    }
    let own = world.source.as_ref().is_some_and(|s| world.name(source).eq_ignore_ascii_case(&s.name));
    (own && world.target.masters.first().is_some_and(|m| m.eq_ignore_ascii_case("Fallout4.esm"))).then_some(source.local)
}

fn write_unset_resistance(rec: &mut Rec, damage_type: u32, value: u32) -> bool {
    let Some(dama) = rec.first_mut(b"DAMA") else { return false };
    if dama.len() % FO4_DAMAGE_TYPE_ROW_LEN != 0 || value == 0 {
        return false;
    }
    let Some(row) = dama.chunks_exact_mut(FO4_DAMAGE_TYPE_ROW_LEN).find(|row| row[0..4] == damage_type.to_le_bytes()) else { return false };
    if row[4..8] != [0; 4] {
        return false;
    }
    row[4..8].copy_from_slice(&value.to_le_bytes());
    true
}

#[derive(Deserialize)]
struct CurveFile {
    curve: Vec<CurvePoint>,
}

#[derive(Deserialize)]
struct CurvePoint {
    x: f64,
    y: f64,
}

pub(crate) fn mean(json: &str) -> Result<u32, ConversionError> {
    let file: CurveFile = serde_json::from_str(json).map_err(|e| ConversionError::context(format!("invalid_json:{e}"), e))?;
    let finite = || file.curve.iter().filter(|p| p.x.is_finite() && p.y.is_finite());
    let mut values: Vec<f64> = finite().filter(|p| p.x <= MAX_LEVEL).map(|p| p.y).collect();
    if values.is_empty()
        && let Some(point) = finite().min_by(|a, b| a.x.total_cmp(&b.x))
    {
        values.push(point.y);
    }
    if values.is_empty() {
        return Err(ConversionError::InvalidData("no_finite_points".into()));
    }
    let mean = values.iter().sum::<f64>() / values.len() as f64;
    Ok(mean.round().clamp(0.0, u32::MAX as f64) as u32)
}

#[cfg(test)]
mod tests {
    use super::*;
    use conv_core::plugin::Sub;

    #[test]
    fn mean_covers_levels_up_to_fifty_else_the_first_point() {
        let tier57 = r#"{"curve":[{"x":1,"y":177},{"x":5,"y":198},{"x":10,"y":223},{"x":15,"y":252},{"x":20,"y":284},{"x":25,"y":321},{"x":30,"y":362},{"x":35,"y":409},{"x":40,"y":462},{"x":45,"y":522},{"x":50,"y":589}]}"#;
        assert_eq!((mean(tier57)).unwrap(), 345);
        assert_eq!((mean(r#"{"curve":[{"x":90,"y":7},{"x":60,"y":3}]}"#)).unwrap(), 3);
        assert_eq!((mean(r#"{"curve":[]}"#)).unwrap_err().to_string(), "no_finite_points");
    }

    #[test]
    fn resistance_fills_only_an_unset_matching_row() {
        let mut dama = Vec::new();
        for (kind, value) in [(0x60A81u32, 0u32), (0x60A85, 9)] {
            dama.extend(kind.to_le_bytes());
            dama.extend(value.to_le_bytes());
        }
        let mut rec = Rec { sig: *b"ARMO", form_id: 1, flags: 0, version_control: 0, form_version: 131, version2: 0, subs: vec![Sub { sig: *b"DAMA", data: dama }] };
        assert!(write_unset_resistance(&mut rec, 0x60A81, 70));
        assert!(!write_unset_resistance(&mut rec, 0x60A85, 70));
        assert!(!write_unset_resistance(&mut rec, 0x60A84, 70));
        assert_eq!(u32_at(&rec.subs[0].data, 4), Some(70));
        assert_eq!(u32_at(&rec.subs[0].data, 12), Some(9));
    }
}

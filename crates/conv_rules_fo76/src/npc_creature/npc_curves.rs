//! `flatten_npc_property_curves`: FO76 NPC PRPS rows carry a curve table (12-byte rows); FO4 rows are a flat
//! value (8 bytes). Each target NPC's PRPS value is recomputed from its FO76 source row's curve at the source
//! NPC's ACBS level (when it has one, without PC-level-mult or a stats template), else the curve's mean up to
//! level 50. fo76 -> fo4 also stamps every own NPC with a `B21_NpcCurveSource` AVIF row whose value is the
//! NPC's object id, creating that AVIF once.
//!
//! The curve JSON lives at `<extracted>/misc/curvetables/json/<JASF or CRVE path>`.

use conv_core::error::ConversionError;
use std::path::PathBuf;
use std::sync::Mutex;

use conv_core::plugin::{Rec, Sub};
use conv_core::world::{FormKey, World};
use rustc_hash::FxHashMap;
use serde_json::Value;

use super::creature::zstring;
use super::{NPC_, u16_at, u32_at};
use super::{BuildCtx, Outcome, Rules};
use conv_core::engine::RuleFactory;

pub const FLATTEN_NPC_PROPERTY_CURVES: RuleFactory = RuleFactory { name: "flatten_npc_property_curves", build: |c| super::rule_set(build(c)) };

const CURVE_SOURCE: &str = "B21_NpcCurveSource";
const ACBS_LEVEL: usize = 6;
const ACBS_TEMPLATE_FLAGS: usize = 14;
const PC_LEVEL_MULT: u32 = 0x80;
const TEMPLATE_STATS: u16 = 0x2;
const MAX_LEVEL: f64 = 50.0;
const AVIF_DEFAULT_TO_0: u32 = 0x400;
const AVIF_TYPE_VARIABLE: u32 = 8;
const PRPS_SUCCESSORS: [[u8; 4]; 15] = [
    *b"FTYP", *b"NTRM", *b"COCT", *b"CNTO", *b"AIDT", *b"PKID", *b"KSIZ", *b"KWDA", *b"APPR", *b"OBTE", *b"CNAM",
    *b"FULL", *b"SHRT", *b"DATA", *b"DNAM",
];

fn build(ctx: &BuildCtx<'_>) -> Result<Option<Box<dyn Rules>>, ConversionError> {
    if ctx.target_game != "fo4" {
        return Ok(None);
    }
    let Some(extracted) = ctx.source_extracted_dir else { return Ok(None) };
    Ok(Some(Box::new(NpcCurves {
        fo76_to_fo4: ctx.source_game == "fo76" && ctx.target_game == "fo4",
        curves: extracted.join("misc").join("curvetables").join("json"),
    })))
}

struct NpcCurves {
    fo76_to_fo4: bool,
    curves: PathBuf,
}

impl Rules for NpcCurves {
    fn run(&self, world: &mut World<'_>) -> Outcome {
        let mut out = Outcome::default();
        let Some(source_name) = world.source.as_ref().map(|s| s.name.clone()) else { return out };
        let mut mappings: Vec<(FormKey, FormKey)> = world.mappings().collect();
        mappings.sort_unstable_by_key(|(source, _)| (world.name(*source).to_ascii_lowercase(), source.local));
        let inverse: FxHashMap<FormKey, FormKey> = mappings.into_iter().map(|(source, target)| (target, source)).collect();
        let marker = match self.fo76_to_fo4.then(|| self.curve_source_avif(world, &mut out)).transpose() {
            Ok(marker) => marker,
            Err(error) => {
                out.report.fail(FLATTEN_NPC_PROPERTY_CURVES.name, error.to_string());
                return out;
            }
        };
        let cache = Mutex::new(FxHashMap::default());
        let mut changed = Vec::new();
        for id in world.target_form_ids(&NPC_) {
            let Some(rec) = world.target_record(id) else { continue };
            if let Some(rec) = self.flatten(world, &inverse, &source_name, marker, &cache, rec) {
                changed.push(rec);
            }
        }
        out.report.changed(FLATTEN_NPC_PROPERTY_CURVES.name, changed.len());
        world.commit(changed);
        out
    }
}

impl NpcCurves {
    fn curve_source_avif(&self, w: &mut World, out: &mut Outcome) -> Result<u32, conv_core::error::ConversionError> {
        let key = FormKey { plugin: w.intern(CURVE_SOURCE), local: 1 };
        let stable = conv_core::converter_ids::ConverterKey::new("AVIF.singleton", CURVE_SOURCE);
        let marker = w.allocate_keyed(key, &stable)?;
        let raw = w.target_raw(marker).ok_or_else(|| conv_core::error::ConversionError::InvalidData("npc curve marker is outside the target and its masters".into()))?;
        if w.target_record(raw).is_none() {
            let mut edid = CURVE_SOURCE.as_bytes().to_vec();
            edid.push(0);
            let sub = |sig: &[u8; 4], data: Vec<u8>| Sub { sig: *sig, data };
            w.add(Rec {
                sig: *b"AVIF",
                form_id: raw,
                flags: 0,
                version_control: 0,
                form_version: 131,
                version2: 0,
                subs: vec![
                    sub(b"EDID", edid),
                    sub(b"NAM0", 0f32.to_le_bytes().to_vec()),
                    sub(b"AVFL", AVIF_DEFAULT_TO_0.to_le_bytes().to_vec()),
                    sub(b"NAM1", AVIF_TYPE_VARIABLE.to_le_bytes().to_vec()),
                ],
            });
            out.report.changed(FLATTEN_NPC_PROPERTY_CURVES.name, 0);
        }
        Ok(raw)
    }

    fn source_key(&self, w: &World, inverse: &FxHashMap<FormKey, FormKey>, source_name: &str, target: FormKey) -> Option<FormKey> {
        if let Some(source) = inverse.get(&target) {
            return Some(*source);
        }
        (w.is_target_plugin(target) && w.name(target).eq_ignore_ascii_case(source_name)).then_some(target)
    }

    fn flatten(
        &self,
        w: &World,
        inverse: &FxHashMap<FormKey, FormKey>,
        source_name: &str,
        marker: Option<u32>,
        cache: &Mutex<FxHashMap<(FormKey, Option<u16>), Option<u32>>>,
        mut rec: Rec,
    ) -> Option<Rec> {
        let target = w.target_key(rec.form_id);
        let source = w.source_record(self.source_key(w, inverse, source_name, target)?)?;
        let level = concrete_level(&source);
        let mut resolved: Vec<(u32, f32)> = Vec::new();
        for row in source.first(b"PRPS").map(|d| d.chunks_exact(12).collect::<Vec<_>>()).unwrap_or_default() {
            let Some(actor_value) = source_ref(w, u32_at(row, 0).unwrap()) else { continue };
            let Some(curve) = source_ref(w, u32_at(row, 8).unwrap()) else { continue };
            let Some(av_raw) = self.target_actor_value(w, source_name, actor_value) else { continue };
            let value = *cache.lock().unwrap().entry((curve, level)).or_insert_with(|| self.curve_value(w, curve, level));
            if let Some(value) = value {
                resolved.push((av_raw, value as f32));
            }
        }
        let marker = marker.filter(|_| w.is_target_plugin(target) && source.sig == NPC_).map(|raw| (raw, target.local as f32));
        if resolved.is_empty() && marker.is_none() {
            return None;
        }
        let mut changed = false;
        for sub in rec.subs.iter_mut().filter(|s| s.sig == *b"PRPS" && s.data.len() % 8 == 0) {
            for row in sub.data.chunks_exact_mut(8) {
                let av = u32::from_le_bytes([row[0], row[1], row[2], row[3]]);
                if let Some((_, value)) = resolved.iter().find(|(raw, _)| *raw == av)
                    && row[4..8] != value.to_le_bytes()
                {
                    row[4..8].copy_from_slice(&value.to_le_bytes());
                    changed = true;
                }
            }
        }
        if let Some((raw, value)) = marker {
            changed |= set_property(&mut rec, raw, value);
        }
        changed.then_some(rec)
    }

    /// The mapped target FormID; an unmapped source-plugin id is taken as `Fallout4.esm`'s when that is the
    /// target's first master.
    fn target_actor_value(&self, w: &World, source_name: &str, av: FormKey) -> Option<u32> {
        if let Some(target) = w.map_source(av) {
            return w.target_raw(target);
        }
        (w.name(av).eq_ignore_ascii_case(source_name) && w.target.masters.first().is_some_and(|m| m.eq_ignore_ascii_case("Fallout4.esm")))
            .then_some(av.local)
    }

    fn curve_value(&self, w: &World, curve: FormKey, level: Option<u16>) -> Option<u32> {
        let rec = w.source_record(curve)?;
        let jasf = rec.subs.iter().find(|s| s.sig == *b"JASF" || s.sig == *b"CRVE").map(|s| zstring(&s.data))?;
        let text = source_vfs::read_to_string(self.curves.join(jasf.replace('\\', "/").to_ascii_lowercase())).ok()?;
        let points = curve_points(&text)?;
        let value = match level {
            Some(level) => y_at_level(&sorted(points), f64::from(level)),
            None => mean(&points)?,
        };
        Some(value.round().clamp(0.0, u32::MAX as f64) as u32)
    }
}

fn source_ref(w: &World, raw: u32) -> Option<FormKey> {
    (raw != 0).then(|| w.source_key(raw))
}

fn concrete_level(source: &Rec) -> Option<u16> {
    let acbs = source.first(b"ACBS").filter(|d| d.len() >= ACBS_TEMPLATE_FLAGS + 2)?;
    let level = u16_at(acbs, ACBS_LEVEL)?;
    let flags = u32_at(acbs, 0)?;
    let template = u16_at(acbs, ACBS_TEMPLATE_FLAGS)?;
    (level > 0 && flags & PC_LEVEL_MULT == 0 && template & TEMPLATE_STATS == 0).then_some(level)
}

fn set_property(rec: &mut Rec, raw: u32, value: f32) -> bool {
    let mut row = raw.to_le_bytes().to_vec();
    row.extend_from_slice(&value.to_le_bytes());
    let Some(prps) = rec.subs.iter_mut().find(|s| s.sig == *b"PRPS") else {
        let at = rec.subs.iter().position(|s| PRPS_SUCCESSORS.contains(&s.sig)).unwrap_or(rec.subs.len());
        rec.subs.insert(at, Sub { sig: *b"PRPS", data: row });
        return true;
    };
    if prps.data.len() % 8 != 0 {
        return false;
    }
    match prps.data.chunks_exact_mut(8).find(|r| r[..4] == row[..4]) {
        Some(existing) if *existing == row[..] => false,
        Some(existing) => {
            existing.copy_from_slice(&row);
            true
        }
        None => {
            prps.data.extend_from_slice(&row);
            true
        }
    }
}

fn curve_points(text: &str) -> Option<Vec<(f64, f64)>> {
    let json: Value = serde_json::from_str(text).ok()?;
    let points: Vec<(f64, f64)> = json["curve"]
        .as_array()?
        .iter()
        .map(|p| Some((p.get("x")?.as_f64()?, p.get("y")?.as_f64()?)))
        .collect::<Option<Vec<_>>>()?
        .into_iter()
        .filter(|(x, y)| x.is_finite() && y.is_finite())
        .collect();
    (!points.is_empty()).then_some(points)
}

fn sorted(mut points: Vec<(f64, f64)>) -> Vec<(f64, f64)> {
    points.sort_by(|a, b| a.0.total_cmp(&b.0));
    points
}

fn y_at_level(points: &[(f64, f64)], level: f64) -> f64 {
    match points.iter().position(|(x, _)| *x >= level) {
        None => points[points.len() - 1].1,
        Some(0) => points[0].1,
        Some(i) => {
            let ((lx, ly), (hx, hy)) = (points[i - 1], points[i]);
            if hx == lx { hy } else { ly + (hy - ly) * (level - lx) / (hx - lx) }
        }
    }
}

fn mean(points: &[(f64, f64)]) -> Option<f64> {
    let mut values: Vec<f64> = points.iter().filter(|(x, _)| *x <= MAX_LEVEL).map(|(_, y)| *y).collect();
    if values.is_empty() {
        values.push(points.iter().min_by(|a, b| a.0.total_cmp(&b.0))?.1);
    }
    Some(values.iter().sum::<f64>() / values.len() as f64)
}

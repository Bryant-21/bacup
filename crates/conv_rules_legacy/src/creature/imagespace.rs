//! The Nellis image-space catalog (`FnvImageSpace/<plugin>.json`), built after translation from the source and emitted `IMAD`
//! raw records (the lowering itself is [`crate::translate::items::creature_imagespace_lower`]). FNV and FO4 `IMAD.DNAM` both
//! start with `animatable` (u32) and `duration` (f32); the curves are raw rows of `width` floats.

use conv_core::error::ConversionError;
use std::path::Path;

use conv_core::plugin::Rec;
use conv_core::world::{FormKey, World};
use serde::Serialize;

use super::{catalog_key, LEGENDS_RUNTIME_DIR};

const NELLIS_IMAD: u32 = 0x019CED;

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct CurvePoint {
    time: f32,
    value: f32,
}

#[derive(Serialize)]
pub struct ImageSpaceOutput {
    version: u32,
    modifiers: Vec<ImageSpaceModifier>,
    #[serde(skip)]
    plugin: String,
}

#[derive(Serialize)]
struct ImageSpaceModifier {
    modifier: String,
    average_luminance_multiplier: Vec<CurvePoint>,
}

impl ImageSpaceOutput {
    pub fn write(&self, mod_path: &Path) -> Result<(), ConversionError> {
        let directory = mod_path.join(LEGENDS_RUNTIME_DIR).join("FnvImageSpace");
        std::fs::create_dir_all(&directory).map_err(ConversionError::external)?;
        std::fs::write(directory.join(format!("{}.json", self.plugin)), serde_json::to_vec_pretty(self).map_err(ConversionError::external)?).map_err(|e| ConversionError::external(e))
    }
}

fn imad_sig(index: u8) -> [u8; 4] {
    [index, b'I', b'A', b'D']
}

fn float_rows(rec: &Rec, sig: [u8; 4], width: usize) -> Result<Vec<Vec<f32>>, ConversionError> {
    let data = rec.first(&sig).ok_or_else(|| ConversionError::Missing(format!("missing Nellis IMAD curve {sig:?}")))?;
    if data.len() % (width * 4) != 0 {
        return Err(ConversionError::Unsupported("source IMAD curve has an unsupported shape".into()));
    }
    let rows: Vec<Vec<f32>> = data.chunks_exact(width * 4).map(|r| r.chunks_exact(4).map(|v| f32::from_le_bytes(v.try_into().unwrap())).collect()).collect();
    if rows.iter().any(|r| r.iter().any(|v| !v.is_finite())) {
        return Err(ConversionError::InvalidData("source IMAD curve has invalid components".into()));
    }
    Ok(rows)
}

fn animation_settings(rec: &Rec) -> Result<(u32, f32), ConversionError> {
    let data = rec.first(b"DNAM").filter(|d| d.len() >= 8).ok_or(ConversionError::Missing("Nellis IMAD animation settings are missing".into()))?;
    Ok((u32::from_le_bytes(data[..4].try_into().unwrap()), f32::from_le_bytes(data[4..8].try_into().unwrap())))
}

fn average_luminance_curve(rec: &Rec) -> Result<Vec<CurvePoint>, ConversionError> {
    let rows = float_rows(rec, imad_sig(19), 2)?;
    if rows.is_empty()
        || rows.iter().any(|r| r[1] <= 0.0 || r[1] > 1.0)
        || rows.windows(2).any(|w| w[0][0] >= w[1][0])
        || float_rows(rec, imad_sig(83), 2)?.iter().any(|r| r[1] != 0.0)
    {
        return Err(ConversionError::InvalidData("Nellis image-space luminance curve is outside the verified multiplier contract".into()));
    }
    Ok(rows.into_iter().map(|r| CurvePoint { time: r[0], value: r[1] }).collect())
}

/// The catalog for an FNV→FO4 run whose creature plan admitted the Nellis `IMAD` (`admitted`); `None` otherwise.
pub fn prepare_output(out: &World, admitted: bool) -> Result<Option<ImageSpaceOutput>, ConversionError> {
    if !admitted {
        return Ok(None);
    }
    let plugin = out.plugin_id("FalloutNV.esm").ok_or(ConversionError::InvalidData("Nellis IMAD source plugin is unavailable".into()))?;
    let source_key = FormKey { plugin, local: NELLIS_IMAD };
    let source = out.source_record(source_key).ok_or(ConversionError::InvalidData("Nellis IMAD source record is unavailable".into()))?;
    let target_key = out.map_source(source_key).ok_or(ConversionError::Missing("Nellis IMAD output mapping missing".into()))?;
    if !out.is_target_plugin(target_key) {
        return Err(ConversionError::InvalidData("Nellis IMAD mapping does not name the converted output plugin".into()));
    }
    let target = out.target_raw(target_key).and_then(|raw| out.target_record(raw)).ok_or(ConversionError::InvalidData("Nellis IMAD was not emitted".into()))?;
    if target.sig != *b"IMAD" {
        return Err(ConversionError::InvalidData("Nellis IMAD output has wrong signature".into()));
    }
    if animation_settings(&source)? != animation_settings(&target)? {
        return Err(ConversionError::InvalidData("Nellis IMAD output lost source animation timing".into()));
    }
    for (source_sig, target_sig) in [(*b"BNAM", *b"BNAM"), (imad_sig(18), imad_sig(19)), (imad_sig(20), imad_sig(18))] {
        if float_rows(&source, source_sig, 2)? != float_rows(&target, target_sig, 2)? {
            return Err(ConversionError::InvalidData("Nellis IMAD output lost source blur/contrast/brightness curves".into()));
        }
    }
    Ok(Some(ImageSpaceOutput {
        version: 1,
        modifiers: vec![ImageSpaceModifier { modifier: catalog_key(out, target_key), average_luminance_multiplier: average_luminance_curve(&source)? }],
        plugin: out.target.name.clone(),
    }))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use conv_core::plugin::{Plugin, Sub};

    use super::*;

    fn rows(values: &[[f32; 2]]) -> Vec<u8> {
        values.iter().flatten().flat_map(|v| v.to_le_bytes()).collect()
    }

    fn imad(id: u32, dnam: Vec<u8>, curves: &[([u8; 4], Vec<u8>)]) -> Rec {
        let mut subs = vec![Sub { sig: *b"DNAM", data: dnam }];
        subs.extend(curves.iter().map(|(sig, data)| Sub { sig: *sig, data: data.clone() }));
        Rec { sig: *b"IMAD", form_id: id, flags: 0, version_control: 0, form_version: 0, version2: 0, subs }
    }

    fn dnam(len: usize) -> Vec<u8> {
        let mut d = vec![0u8; len];
        d[..4].copy_from_slice(&1u32.to_le_bytes());
        d[4..8].copy_from_slice(&1.5f32.to_le_bytes());
        d
    }

    #[test]
    fn the_catalog_carries_the_source_luminance_curve_and_checks_the_emitted_curves() {
        let blur = rows(&[[0.0, 1.0], [1.0, 2.0]]);
        let contrast = rows(&[[0.0, 1.0], [0.5, 1.2]]);
        let brightness = rows(&[[0.0, 1.0], [0.5, 0.8]]);
        let luminance = rows(&[[0.0, 1.0], [0.04, 0.7], [1.0, 1.0]]);
        let source = imad(NELLIS_IMAD, dnam(244), &[(*b"BNAM", blur.clone()), (imad_sig(18), contrast.clone()), (imad_sig(20), brightness.clone()), (imad_sig(19), luminance), (imad_sig(83), rows(&[[0.0, 0.0]]))]);
        let target_ok = imad(0x0100_0800, dnam(252), &[(*b"BNAM", blur), (imad_sig(19), contrast), (imad_sig(18), brightness.clone())]);
        let world = |target: Rec| {
            let source = Arc::new(Plugin::from_records("FalloutNV.esm", &[], &[source.clone()]).unwrap());
            let mut w = World::new(Plugin::from_records("Converted.esm", &["Fallout4.esm"], &[target]).unwrap(), Vec::new(), Some(source));
            let (s, t) = (w.intern("FalloutNV.esm"), w.intern("Converted.esm"));
            w.add_mapping(FormKey { plugin: s, local: NELLIS_IMAD }, FormKey { plugin: t, local: 0x800 });
            w
        };
        assert!(prepare_output(&world(target_ok.clone()), false).unwrap().is_none());
        let output = prepare_output(&world(target_ok.clone()), true).unwrap().unwrap();
        let json = serde_json::to_value(&output).unwrap();
        assert_eq!(json["modifiers"][0]["modifier"], "000800:Converted.esm");
        assert_eq!(json["modifiers"][0]["average_luminance_multiplier"][1]["value"].as_f64().unwrap() as f32, 0.7);
        let mut lost = target_ok;
        lost.subs.retain(|s| s.sig != imad_sig(18));
        lost.subs.push(Sub { sig: imad_sig(18), data: rows(&[[0.0, 1.0]]) });
        assert!(prepare_output(&world(lost), true).err().unwrap().to_string().contains("lost source blur"));
    }
}

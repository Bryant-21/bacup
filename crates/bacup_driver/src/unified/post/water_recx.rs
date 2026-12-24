//! One F4FS water `.recx` per converted FO76 `WATR`, so ImprovedWater and Underwater shade each water with its own
//! optics instead of the plugin fold (Pope and Fry + particles). The files go to the mod root's
//! `Plugins/<plugin stem>/Water/` (outside `data/`, so never packed); the deployer copies that folder to
//! `Data/Plugins/`, where F4FS reads it loose.

use std::collections::HashMap;
use std::fs;
use std::path::Path;

use serde_json::json;

use crate::api::LogLevel;
use crate::catalogs::source::f32_at;
use crate::unified::error::{UnifiedError, UnifiedResult};
use crate::unified::post::catalogs::{converted_plugin, is_fo76_fo4, log, native, source_plugin};
use crate::unified::post::table::PostEnv;

const FO76_WATR_DNAM_SIZE: usize = 148;
/// The F4FS reader's range for `optics.absorption` and `optics.scattering`, per metre.
const MAX_COEFFICIENT: f32 = 100.0;

/// F4FS's `a` and `b` (per metre) fitted to FO76's water.
///
/// FO76 (DFComposite) dims what lies under the water by `exp(-view * (absorption + turbidity))` (plus the sun path
/// through `absorption`) and adds `light * scattering * (1 - exp(-view * turbidity))`; turbidity is the view
/// extinction and scattering an in-scatter colour, not sigma_s. F4FS takes sigma_t = a + b and sigma_s = b * the
/// record's deep colour hue (already FO76's under-water colour), so a hue in `b` would colour it twice. The fit keeps
/// FO76's extinction per channel and splits it by the turbidity share: a + b = absorption + turbidity, mean b =
/// turbidity, mean a = mean absorption, and the deep albedo is that share times the authored hue on every channel.
fn fo76_water_optics(dnam: &[u8]) -> Option<([f32; 3], [f32; 3])> {
    if dnam.len() != FO76_WATR_DNAM_SIZE {
        return None;
    }
    let turbidity = f32_at(dnam, 28).max(0.0);
    let extinction: [f32; 3] = std::array::from_fn(|ch| f32_at(dnam, 4 + ch * 4).max(0.0) + turbidity);
    let mean = extinction.iter().sum::<f32>() / 3.0;
    if !mean.is_finite() || mean <= 0.0 {
        return None;
    }
    let share = turbidity / mean;
    let clamp = |v: f32| v.min(MAX_COEFFICIENT);
    Some((extinction.map(|e| clamp((1.0 - share) * e)), extinction.map(|e| clamp(share * e))))
}

fn round(v: f32) -> f64 {
    (f64::from(v) * 1e6).round() / 1e6
}

/// The `.recx` text for one water, or `None` when its DNAM is not FO76's or carries no extinction.
fn water_recx(editor_id: &str, form: &str, dnam: &[u8]) -> Option<String> {
    let (absorption, scattering) = fo76_water_optics(dnam)?;
    let doc = json!({
        "_": "BACUP: FO76 WATR optics fitted for F4FS (per metre; phaseG is the reader's 0.9).",
        "entries": [{
            "name": editor_id,
            "water": form,
            "optics": {"absorption": absorption.map(round), "scattering": scattering.map(round)},
        }],
    });
    serde_json::to_string_pretty(&doc).ok()
}

pub fn emit_water_recx(env: &PostEnv) -> UnifiedResult<()> {
    if !is_fo76_fo4(env) {
        return Ok(());
    }
    let converted = converted_plugin(env)?;
    let stem = Path::new(&converted.file_name).file_stem().unwrap_or_default().to_string_lossy().into_owned();
    let own = converted.masters().map_err(native)?.len() as u32;
    let local: HashMap<String, u32> = converted
        .index_rows("WATR")
        .map_err(native)?
        .into_iter()
        .filter(|row| row.4 >> 24 == own)
        .map(|row| (row.1.to_ascii_lowercase(), row.4 & 0xFF_FFFF))
        .collect();
    let dir = env.ctx.mod_path.join("Plugins").join(&stem).join("Water");
    let io = |error: std::io::Error| UnifiedError::Invalid(format!("{}: {error}", dir.display()));
    if dir.is_dir() {
        fs::remove_dir_all(&dir).map_err(io)?;
    }
    let source = source_plugin(env)?;
    let mut written = 0;
    for row in source.index_rows("WATR").map_err(native)? {
        let Some(id) = local.get(&row.1.to_ascii_lowercase()) else { continue };
        let subs = source.subrecords(row.4).map_err(native)?;
        let Some((_, dnam)) = subs.iter().find(|(sig, _)| sig == "DNAM") else { continue };
        let Some(text) = water_recx(&row.1, &format!("{}|0x{id:08X}", converted.file_name), dnam) else { continue };
        fs::create_dir_all(&dir).map_err(io)?;
        fs::write(dir.join(format!("{}.recx", row.1)), text).map_err(io)?;
        written += 1;
    }
    log(env, LogLevel::Info, &format!("F4FS water optics: {written} .recx file(s) in Plugins/{stem}/Water"));
    Ok(())
}

#[cfg(test)]
mod tests {
    use serde_json::Value;

    use super::*;

    /// A FO76 `WATR` `DNAM`: absorption per channel at 4, turbidity at 28 and the under-water colour at 32.
    fn fo76_dnam(absorption: [f32; 3], turbidity: f32) -> Vec<u8> {
        let mut dnam = vec![0u8; FO76_WATR_DNAM_SIZE];
        for (i, value) in absorption.iter().enumerate() {
            dnam[4 + i * 4..8 + i * 4].copy_from_slice(&value.to_le_bytes());
        }
        dnam[28..32].copy_from_slice(&turbidity.to_le_bytes());
        dnam[32..35].copy_from_slice(&[40, 60, 50]);
        dnam
    }

    // (editor id, form id, absorption, turbidity): a murky, a very cloudy and a clear flowing water.
    const WATERS: [(&str, u32, [f32; 3], f32); 3] = [
        ("ExtMurkyWater", 0x800, [0.7, 0.475, 0.5], 8.0),
        ("IntCloudyWater", 0x801, [0.04, 0.05, 0.06], 66.0),
        ("ExtClearFlowWater", 0x802, [0.2, 0.4, 0.9], 0.1),
    ];

    fn rgb(block: &Value, key: &str) -> [f32; 3] {
        let list = block[key].as_array().unwrap_or_else(|| panic!("{key} is a list"));
        assert_eq!(list.len(), 3, "{key} has three channels");
        std::array::from_fn(|i| {
            let v = list[i].as_f64().unwrap_or_else(|| panic!("{key}[{i}] is a number")) as f32;
            assert!(v.is_finite() && (0.0..=MAX_COEFFICIENT).contains(&v), "{key}[{i}] = {v} is in the reader's 0..100");
            v
        })
    }

    #[test]
    fn fo76_waters_become_recx_the_f4fs_reader_accepts_with_fo76_extinction() {
        for (editor_id, id, absorption, turbidity) in WATERS {
            let dnam = fo76_dnam(absorption, turbidity);
            let form = format!("SeventySix.esm|0x{id:08X}");
            let doc: Value = serde_json::from_str(&water_recx(editor_id, &form, &dnam).unwrap()).unwrap();
            // The reader's rules: an `entries` list of objects, exactly one match key, an `optics` object.
            let entries = doc["entries"].as_array().unwrap();
            assert_eq!(entries.len(), 1);
            let entry = entries[0].as_object().unwrap();
            let keys: Vec<&str> = entry.keys().map(String::as_str).filter(|k| ["water", "form", "record", "editorId", "keyword"].contains(k)).collect();
            assert_eq!(keys, ["water"], "{editor_id}");
            assert_eq!(entry["water"], form.as_str());
            assert_eq!(entry["name"], editor_id);
            let (a, b) = (rgb(&entry["optics"], "absorption"), rgb(&entry["optics"], "scattering"));
            for ch in 0..3 {
                let fo76 = f32_at(&dnam, 4 + ch * 4) + turbidity;
                assert!((a[ch] + b[ch] - fo76).abs() < 1e-3 * fo76.max(1.0), "{editor_id}: sigma_t[{ch}] {} vs FO76 {fo76}", a[ch] + b[ch]);
            }
            assert!((b.iter().sum::<f32>() / 3.0 - turbidity).abs() < 1e-3 * turbidity.max(1.0), "{editor_id}: mean b is the turbidity");
        }
    }

    #[test]
    fn a_water_without_extinction_or_fo76_layout_gets_no_file() {
        assert!(water_recx("X", "SeventySix.esm|0x00000800", &[0u8; FO76_WATR_DNAM_SIZE]).is_none());
        assert!(water_recx("X", "SeventySix.esm|0x00000800", &[0u8; 152]).is_none());
    }
}

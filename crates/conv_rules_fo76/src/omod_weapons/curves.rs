//! FO76 curve tables: a source `CURV` names a JSON file under `misc/curvetables/json` in the extracted data.

use conv_core::error::ConversionError;
use std::path::Path;

use rustc_hash::FxHashMap;
use serde::Deserialize;

use conv_core::plugin::Plugin;

use super::zstring;

#[derive(Deserialize)]
struct CurveFile {
    curve: Vec<CurvePoint>,
}

#[derive(Deserialize)]
struct CurvePoint {
    x: f64,
    y: f64,
}

#[derive(Default)]
pub struct Curves {
    cache: FxHashMap<u32, Result<Vec<(f64, f64)>, ConversionError>>,
}

impl Curves {
    pub fn y_at_level(&mut self, source: &Plugin, extracted: &Path, curve: u32, level: u16) -> Result<f64, ConversionError> {
        match self.points(source, extracted, curve) {
            Ok(points) => Ok(y_at_level(points, f64::from(level))),
            Err(error) => Err(error.clone()),
        }
    }

    pub fn maximum(&mut self, source: &Plugin, extracted: &Path, curve: u32) -> Option<f64> {
        self.points(source, extracted, curve).as_ref().ok()?.iter().map(|(_, y)| *y).reduce(f64::max)
    }

    fn points(&mut self, source: &Plugin, extracted: &Path, curve: u32) -> &Result<Vec<(f64, f64)>, ConversionError> {
        self.cache.entry(curve).or_insert_with(|| {
            read_json(source, extracted, curve).and_then(|(json, label)| points(&json).map_err(|e| ConversionError::context(format!("{label}:{e}"), e)))
        })
    }
}

pub(crate) fn read_json(source: &Plugin, extracted: &Path, curve: u32) -> Result<(String, String), ConversionError> {
    let local = curve & 0x00FF_FFFF;
    let record = source.read(curve).ok_or_else(|| ConversionError::InvalidData(format!("{local:06X}:record:not_found")))?;
    // 697 of SeventySix.esm's CURV records name their JSON under the older CRVE tag.
    let jasf = record
        .subs
        .iter()
        .find(|s| matches!(&s.sig, b"JASF" | b"CRVE"))
        .map(|s| zstring(&s.data))
        .ok_or_else(|| ConversionError::Missing(format!("{local:06X}:missing_jasf")))?;
    let path = extracted.join("misc").join("curvetables").join("json").join(jasf.replace('\\', "/").to_ascii_lowercase());
    let label = path.display().to_string();
    let json = source_vfs::read_to_string(&path).map_err(|e| ConversionError::context(format!("{label}:{e}"), e))?;
    Ok((json, label))
}

fn points(json: &str) -> Result<Vec<(f64, f64)>, ConversionError> {
    let file: CurveFile = serde_json::from_str(json).map_err(|e| ConversionError::context(format!("invalid_json:{e}"), e))?;
    let mut points: Vec<(f64, f64)> =
        file.curve.iter().filter(|p| p.x.is_finite() && p.y.is_finite()).map(|p| (p.x, p.y)).collect();
    if points.is_empty() {
        return Err(ConversionError::InvalidData("no_finite_points".into()));
    }
    points.sort_by(|a, b| a.0.total_cmp(&b.0));
    Ok(points)
}

fn y_at_level(points: &[(f64, f64)], level: f64) -> f64 {
    match points.iter().position(|(x, _)| *x >= level) {
        None => points[points.len() - 1].1,
        Some(0) => points[0].1,
        Some(index) => {
            let ((low_x, low_y), (high_x, high_y)) = (points[index - 1], points[index]);
            if high_x == low_x { high_y } else { low_y + (high_y - low_y) * (level - low_x) / (high_x - low_x) }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn curve_is_read_between_authored_points_and_held_flat_past_them() {
        let health = [(1.0, 36.0), (23.0, 176.0), (100.0, 842.0)];
        assert_eq!(y_at_level(&health, 12.0).round(), 106.0);
        assert_eq!(y_at_level(&health, 0.0), 36.0);
        assert_eq!(y_at_level(&health, 540.0), 842.0);
        assert_eq!((points(r#"{"curve":[{"x":23,"y":176},{"x":1,"y":36}]}"#)).unwrap(), vec![(1.0, 36.0), (23.0, 176.0)]);
        assert_eq!((points(r#"{"curve":[]}"#)).unwrap_err().to_string(), "no_finite_points".to_string());
    }
}

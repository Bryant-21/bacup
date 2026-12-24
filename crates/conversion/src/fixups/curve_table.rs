use conv_core::error::ConversionError;
use conv_legacy_model::ids::FormKey;
use conv_legacy_model::sym::StringInterner;
use serde::Deserialize;

const MAX_LEVEL: f64 = 50.0;
const MAX_ENGINE_POINTS: usize = 64;

#[derive(Deserialize)]
struct CurveFile {
    curve: Vec<CurvePoint>,
}

#[derive(Deserialize)]
struct CurvePoint {
    x: f64,
    y: f64,
}

pub(crate) fn curve_points(json: &str) -> Result<Vec<(f64, f64)>, ConversionError> {
    let curve_file: CurveFile =
        serde_json::from_str(json).map_err(|error| ConversionError::context(format!("invalid_json:{error}"), error))?;
    let mut points: Vec<(f64, f64)> = curve_file
        .curve
        .iter()
        .filter(|point| point.x.is_finite() && point.y.is_finite())
        .map(|point| (point.x, point.y))
        .collect();
    if points.is_empty() {
        return Err(ConversionError::InvalidData("no_finite_points".into()));
    }
    points.sort_by(|left, right| left.0.total_cmp(&right.0));
    Ok(points)
}

/// Points as FO76 reads them: the first 64 in file order, unsorted (the engine clamps each x to the previous one rather than sorting).
pub(crate) fn curve_points_authored(json: &str) -> Result<Vec<(f64, f64)>, ConversionError> {
    let curve_file: CurveFile =
        serde_json::from_str(json).map_err(|error| ConversionError::context(format!("invalid_json:{error}"), error))?;
    let points: Vec<(f64, f64)> = curve_file
        .curve
        .iter()
        .take(MAX_ENGINE_POINTS)
        .filter(|point| point.x.is_finite() && point.y.is_finite())
        .map(|point| (point.x, point.y))
        .collect();
    if points.is_empty() {
        return Err(ConversionError::InvalidData("no_finite_points".into()));
    }
    Ok(points)
}

/// The curve's value at `level`: linear between authored points, held flat past the first and last. `points` must be non-empty and sorted by level.
pub(crate) fn curve_value_at_level(points: &[(f64, f64)], level: f64) -> u32 {
    round_curve_value(curve_y_at_level(points, level))
}

pub(crate) fn curve_y_at_level(points: &[(f64, f64)], level: f64) -> f64 {
    match points.iter().position(|(x, _)| *x >= level) {
        None => points[points.len() - 1].1,
        Some(0) => points[0].1,
        Some(index) => {
            let (low_x, low_y) = points[index - 1];
            let (high_x, high_y) = points[index];
            if high_x == low_x {
                high_y
            } else {
                low_y + (high_y - low_y) * (level - low_x) / (high_x - low_x)
            }
        }
    }
}

fn round_curve_value(value: f64) -> u32 {
    value.round().clamp(0.0, u32::MAX as f64) as u32
}

pub(crate) fn mean_curve_value(json: &str) -> Result<u32, ConversionError> {
    let curve_file: CurveFile =
        serde_json::from_str(json).map_err(|error| ConversionError::context(format!("invalid_json:{error}"), error))?;
    let mut values: Vec<f64> = curve_file
        .curve
        .iter()
        .filter(|point| point.x.is_finite() && point.y.is_finite())
        .filter(|point| point.x <= MAX_LEVEL)
        .map(|point| point.y)
        .collect();
    if values.is_empty()
        && let Some(point) = curve_file
            .curve
            .iter()
            .filter(|point| point.x.is_finite() && point.y.is_finite())
            .min_by(|left, right| left.x.total_cmp(&right.x))
    {
        values.push(point.y);
    }
    if values.is_empty() {
        return Err(ConversionError::InvalidData("no_finite_points".into()));
    }
    let mean = values.iter().sum::<f64>() / values.len() as f64;
    Ok(mean.round().clamp(0.0, u32::MAX as f64) as u32)
}

const CURVE_SOURCE_EDITOR_ID: &str = "B21_NpcCurveSource";

/// Mapper key the curve-source marker AVIF is allocated under.
///
/// Tales hooks `TESNPC::GetActorValue`, which only sees a TESNPC, often a leveled template base whose PRPS was copied from its Stats
/// template, so every converted NPC carries its own object id under this actor value; it names the FO76 record whose curves
/// `emit_npc_stats_catalog` exports. The id is exact in an f32 (24 bits).
pub(crate) fn curve_source_marker_key(interner: &StringInterner) -> FormKey {
    FormKey {
        local: 1,
        plugin: interner.intern(CURVE_SOURCE_EDITOR_ID),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEALTH_UNIVERSAL_TIER18: [(f64, f64); 3] = [(1.0, 36.0), (23.0, 176.0), (100.0, 842.0)];

    #[test]
    fn curve_is_read_at_the_requested_level_between_authored_points() {
        let at = |level| curve_value_at_level(&HEALTH_UNIVERSAL_TIER18, level);
        assert_eq!(at(1.0), 36);
        assert_eq!(at(12.0), 106);
        assert_eq!(at(23.0), 176);
        assert_eq!(at(100.0), 842);

        assert_eq!(at(0.0), 36);
        assert_eq!(at(540.0), 842);

        assert_eq!((curve_points(r#"{"curve":[{"x":23,"y":176},{"x":1,"y":36}]}"#)).unwrap(), vec![(1.0, 36.0), (23.0, 176.0)]);
        assert_eq!((curve_points(r#"{"curve":[]}"#)).unwrap_err().to_string(), "no_finite_points".to_string());
    }

    #[test]
    fn authored_points_keep_file_order_and_stop_at_the_engine_limit() {
        assert_eq!((curve_points_authored(r#"{"curve":[{"x":23,"y":176},{"x":1,"y":36},{"x":23,"y":5}]}"#)).unwrap(), vec![(23.0, 176.0), (1.0, 36.0), (23.0, 5.0)]);
        let long = (0..70)
            .map(|x| format!(r#"{{"x":{x},"y":{}}}"#, x * 2))
            .collect::<Vec<_>>()
            .join(",");
        let points = curve_points_authored(&format!(r#"{{"curve":[{long}]}}"#)).unwrap();
        assert_eq!(points.len(), 64);
        assert_eq!(points[63], (63.0, 126.0));
        assert_eq!((curve_points_authored(r#"{"curve":[]}"#)).unwrap_err().to_string(), "no_finite_points".to_string());
    }
}

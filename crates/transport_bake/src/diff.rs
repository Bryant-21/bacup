//! `transport-bake diff`: reads two directories of TBK v3 sector files and measures how far apart the fields are.

use crate::core::{Sector, deserialize_sector};
use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::path::Path;

/// Radius a surfel or probe of one bake must find a counterpart in, world units (one surfel cell).
const MATCH_RADIUS: f32 = 70.0;
/// cos 45 degrees: "similar normal".
const MATCH_NORMAL_DOT: f32 = 0.7071;

pub struct Field {
    pub sectors: BTreeMap<(i32, i32), Sector>,
}

pub fn load_field(dir: &Path) -> Result<Field> {
    let mut sectors = BTreeMap::new();
    for entry in std::fs::read_dir(dir).with_context(|| format!("read {}", dir.display()))? {
        let path = entry?.path();
        if !path.extension().is_some_and(|e| e.eq_ignore_ascii_case("tbk")) {
            continue;
        }
        let bytes = std::fs::read(&path)?;
        let sector = deserialize_sector(&bytes).with_context(|| format!("{} is not a TBK v3 sector", path.display()))?;
        sectors.insert((sector.header.cell_x, sector.header.cell_y), sector);
    }
    if sectors.is_empty() {
        bail!("no .tbk sector files in {}", dir.display());
    }
    Ok(Field { sectors })
}

fn quantiles(mut values: Vec<f32>) -> Value {
    if values.is_empty() {
        return json!({"n": 0});
    }
    values.sort_by(f32::total_cmp);
    let at = |q: f64| values[((values.len() - 1) as f64 * q).round() as usize];
    let mean = values.iter().map(|&v| f64::from(v)).sum::<f64>() / values.len() as f64;
    json!({"n": values.len(), "mean": mean, "p10": at(0.1), "p50": at(0.5), "p90": at(0.9), "min": values[0], "max": values[values.len() - 1]})
}

fn histogram(values: impl Iterator<Item = f32>, lo: f32, hi: f32, bins: usize) -> Vec<u64> {
    let mut out = vec![0u64; bins];
    for v in values {
        let t = ((v - lo) / (hi - lo) * bins as f32).floor();
        out[(t.max(0.0) as usize).min(bins - 1)] += 1;
    }
    out
}

fn sectors_stats<'a>(sectors: impl Iterator<Item = &'a Sector> + Clone) -> Value {
    let records = || sectors.clone().flat_map(|s| s.records.iter());
    let probes = || sectors.clone().flat_map(|s| s.probes.iter());
    let mut by_class: BTreeMap<String, u64> = BTreeMap::new();
    for p in probes() {
        let class = ["first-hit", "interior-level", "wall"].get(p.placement_class as usize).unwrap_or(&"unknown");
        *by_class.entry(format!("{class}/L{}", p.placement_level)).or_default() += 1;
        *by_class.entry((*class).to_string()).or_default() += 1;
    }
    let surfels = records().count();
    let albedo_mean: Vec<f64> = (0..3)
        .map(|c| records().map(|r| f64::from(r.albedo[c]) / 255.0).sum::<f64>() / surfels.max(1) as f64)
        .collect();
    let samples: f64 = records().map(|r| f64::from(r.samples)).sum();
    let albedo_sample_weighted: Vec<f64> = (0..3)
        .map(|c| records().map(|r| f64::from(r.albedo[c]) / 255.0 * f64::from(r.samples)).sum::<f64>() / samples.max(1.0))
        .collect();
    let albedo_hist: Vec<Vec<u64>> =
        (0..3).map(|c| histogram(records().map(|r| f32::from(r.albedo[c]) / 255.0), 0.0, 1.0, 16)).collect();
    let sky_mean = |p: &crate::core::ProbeRecord| p.sky_vis.iter().sum::<f32>() / 8.0;
    let measured_distances =
        || probes().flat_map(|p| p.octant_distance.iter().copied().filter(|&d| d > 0.0).collect::<Vec<_>>());
    json!({
        "probes": probes().count(),
        "probes_by_class": by_class,
        "surfels": surfels,
        "surfel_samples": samples,
        "links": sectors.clone().map(|s| s.links.len()).sum::<usize>(),
        "links_per_probe": quantiles(probes().map(|p| p.link_count as f32).collect()),
        "albedo_mean_rgb": albedo_mean,
        "albedo_mean_rgb_sample_weighted": albedo_sample_weighted,
        "albedo_hist16_rgb": albedo_hist,
        "surfel_samples_q": quantiles(records().map(|r| r.samples as f32).collect()),
        "coverage": quantiles(probes().map(|p| p.coverage).collect()),
        "unlinked_weight": quantiles(probes().map(|p| p.unlinked_weight).collect()),
        "sky_vis_probe_mean": quantiles(probes().map(sky_mean).collect()),
        "sky_vis_hist10": histogram(probes().map(sky_mean), 0.0, 1.0, 10),
        "octant_distance": quantiles(measured_distances().collect()),
        "octant_distance_hist_log2": histogram(measured_distances().map(f32::log2), 4.0, 14.0, 10),
        "octant_distance_rms": quantiles(probes().flat_map(|p| p.octant_distance_rms.iter().copied().filter(|&d| d > 0.0).collect::<Vec<_>>()).collect()),
        "octants_unmeasured_per_probe": quantiles(probes().map(|p| p.octant_distance.iter().filter(|&&d| d == 0.0).count() as f32).collect()),
    })
}

pub fn field_stats(field: &Field) -> Value {
    let per_sector: BTreeMap<String, Value> = field
        .sectors
        .iter()
        .map(|((x, y), s)| (format!("{x},{y}"), sectors_stats(std::iter::once(s))))
        .collect();
    json!({"total": sectors_stats(field.sectors.values()), "per_sector": per_sector})
}

struct PointIndex {
    cells: HashMap<[i32; 3], Vec<usize>>,
}

impl PointIndex {
    fn new(points: &[[f32; 3]]) -> Self {
        let mut cells: HashMap<[i32; 3], Vec<usize>> = HashMap::new();
        for (i, p) in points.iter().enumerate() {
            cells.entry(p.map(|c| (c / MATCH_RADIUS).floor() as i32)).or_default().push(i);
        }
        Self { cells }
    }

    fn near(&self, p: [f32; 3], points: &[[f32; 3]], mut accept: impl FnMut(usize) -> bool) -> Option<usize> {
        let k = p.map(|c| (c / MATCH_RADIUS).floor() as i32);
        let mut best: Option<(f32, usize)> = None;
        for dx in -1..=1 {
            for dy in -1..=1 {
                for dz in -1..=1 {
                    for &i in self.cells.get(&[k[0] + dx, k[1] + dy, k[2] + dz]).into_iter().flatten() {
                        let q = points[i];
                        let d2 = (0..3).map(|c| (q[c] - p[c]) * (q[c] - p[c])).sum::<f32>();
                        if d2 <= MATCH_RADIUS * MATCH_RADIUS && best.is_none_or(|(b, _)| d2 < b) && accept(i) {
                            best = Some((d2, i));
                        }
                    }
                }
            }
        }
        best.map(|(_, i)| i)
    }
}

fn normal_of(r: &crate::core::SectorRecord) -> [f32; 3] {
    r.normal.map(|n| f32::from(n) / 32767.0)
}

/// Fraction of `from`'s surfels with a `to` surfel within the radius facing within 45 degrees, plus the mean
/// albedo difference (to - from) over the matched pairs.
fn surfel_match(from: &Field, to: &Field) -> Value {
    let to_records: Vec<_> = to.sectors.values().flat_map(|s| s.records.iter()).collect();
    let to_points: Vec<[f32; 3]> = to_records.iter().map(|r| r.position).collect();
    let index = PointIndex::new(&to_points);
    let (mut total, mut matched, mut position_only) = (0u64, 0u64, 0u64);
    let mut albedo_delta = [0f64; 3];
    let mut albedo_abs = [0f64; 3];
    for r in from.sectors.values().flat_map(|s| s.records.iter()) {
        total += 1;
        let n = normal_of(r);
        if index.near(r.position, &to_points, |_| true).is_some() {
            position_only += 1;
        }
        let hit = index.near(r.position, &to_points, |i| {
            let m = normal_of(to_records[i]);
            n[0] * m[0] + n[1] * m[1] + n[2] * m[2] >= MATCH_NORMAL_DOT
        });
        if let Some(i) = hit {
            matched += 1;
            for c in 0..3 {
                let d = (f64::from(to_records[i].albedo[c]) - f64::from(r.albedo[c])) / 255.0;
                albedo_delta[c] += d;
                albedo_abs[c] += d.abs();
            }
        }
    }
    let m = matched.max(1) as f64;
    json!({
        "surfels": total,
        "matched_position_and_normal": matched as f64 / total.max(1) as f64,
        "matched_position_only": position_only as f64 / total.max(1) as f64,
        "matched_albedo_delta_rgb": albedo_delta.map(|v| v / m),
        "matched_albedo_abs_delta_rgb": albedo_abs.map(|v| v / m),
    })
}

fn probe_match(from: &Field, to: &Field) -> Value {
    let to_probes: Vec<_> = to.sectors.values().flat_map(|s| s.probes.iter()).collect();
    let to_points: Vec<[f32; 3]> = to_probes.iter().map(|p| p.position).collect();
    let index = PointIndex::new(&to_points);
    let (mut total, mut matched, mut same_class) = (0u64, 0u64, 0u64);
    let mut by_class: BTreeMap<u32, (u64, u64)> = BTreeMap::new();
    let (mut coverage_delta, mut sky_delta, mut links_delta, mut distance_ratio, mut distance_pairs) = (0f64, 0f64, 0f64, 0f64, 0u64);
    for p in from.sectors.values().flat_map(|s| s.probes.iter()) {
        total += 1;
        let entry = by_class.entry(p.placement_class).or_default();
        entry.0 += 1;
        if let Some(i) = index.near(p.position, &to_points, |_| true) {
            matched += 1;
            entry.1 += 1;
            let q = to_probes[i];
            same_class += u64::from(q.placement_class == p.placement_class);
            coverage_delta += f64::from(q.coverage - p.coverage);
            sky_delta += f64::from(q.sky_vis.iter().sum::<f32>() - p.sky_vis.iter().sum::<f32>()) / 8.0;
            links_delta += f64::from(q.link_count) - f64::from(p.link_count);
            for o in 0..8 {
                if p.octant_distance[o] > 0.0 && q.octant_distance[o] > 0.0 {
                    distance_ratio += f64::from(q.octant_distance[o] / p.octant_distance[o]);
                    distance_pairs += 1;
                }
            }
        }
    }
    let m = matched.max(1) as f64;
    let class_names = ["first-hit", "interior-level", "wall"];
    let by_class: BTreeMap<String, f64> = by_class
        .into_iter()
        .map(|(c, (t, h))| (class_names.get(c as usize).unwrap_or(&"unknown").to_string(), h as f64 / t.max(1) as f64))
        .collect();
    json!({
        "probes": total,
        "matched_within_70": matched as f64 / total.max(1) as f64,
        "matched_by_class": by_class,
        "matched_same_class": same_class as f64 / m,
        "matched_coverage_delta": coverage_delta / m,
        "matched_sky_vis_delta": sky_delta / m,
        "matched_link_count_delta": links_delta / m,
        "matched_octant_distance_ratio": distance_ratio / distance_pairs.max(1) as f64,
    })
}

/// `a` is the reference (the in-game bake), `b` the candidate.
pub fn diff(a: &Field, b: &Field) -> Value {
    json!({
        "a": field_stats(a),
        "b": field_stats(b),
        "surfels_a_in_b": surfel_match(a, b),
        "surfels_b_in_a": surfel_match(b, a),
        "probes_a_in_b": probe_match(a, b),
        "probes_b_in_a": probe_match(b, a),
    })
}

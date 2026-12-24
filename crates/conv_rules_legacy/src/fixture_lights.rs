//! FO3/FNV light fixtures get real FO4 lights, about one per fixture bulb. A FO3/FNV lamp lights nothing by itself: its
//! mesh glows (a glow map or an emissive material), and a ref's `XEMI` only tints that glow.
//!
//! Which: placed STAT/MSTT/ACTI refs whose source model has glowing parts, and `XEMI` refs on a lamp-sized model (bounds
//! within 128 units) without any; not `Effects\` models. A persistent ref, or an initially disabled one without an enable
//! parent, waits on a script and gets none. Where: one light per glowing part, at its centre; parts within 96 units merge.
//! How many: new lights keep 192 units apart and 128 from the cell's own lights, at most 18 per interior and 64 per exterior
//! cell; `XEMI` fixtures first, then the darkest spots. What: a non-shadow omni, interior radius 224 fade 1, exterior radius
//! 320 fade 2, in the `XEMI` light's colour or else the glow's, at full brightness and halfway to its grey; a near-white glow
//! takes a warm default `F3D8B4`. The light keeps the fixture's enable parent (`XESP`). Lights are never precombined and
//! previs does not cull them, so this only has to run before both.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use conv_core::engine::{Report, RuleFactory, RuleSet, RunContext};
use conv_core::error::ConversionError;
use conv_core::plugin::Rec;
use conv_core::world::World;
use nif_core_native::model::{NifBlock, NifFile, NifValue};
use nif_core_native::operations::access::{array, field_num, num, ref_id, triangle, vec3};
use rayon::prelude::*;
use rustc_hash::FxHashMap;

use crate::radio::zstring;
use crate::speech::new_rec;
use crate::translate::lane_a::put_fo4_light_defaults;

pub const SYNTHESIZE_FIXTURE_LIGHTS: RuleFactory = RuleFactory { name: "synthesize_fixture_lights", build };

const SPACING: f32 = 192.0;
const CLEARANCE: f32 = 128.0;
const INTERIOR_CAP: usize = 18;
const EXTERIOR_CAP: usize = 64;
const MERGE: f32 = 96.0;
const LAMP_EXTENT: i32 = 128;
/// Glowing islands wider than this are walls and skies, not bulbs.
const PART_EXTENT: f32 = 512.0;
const GLOW_THRESHOLD: f32 = 0.15;
const EMISSIVE_THRESHOLD: f32 = 0.5;
const NEUTRAL: f32 = 0.2;
const DEFAULT_COLOUR: [u8; 3] = [0xF3, 0xD8, 0xB4];
const GRID: usize = 64;

const FIXTURES: [[u8; 4]; 3] = [*b"STAT", *b"MSTT", *b"ACTI"];
const FLAG_DELETED: u32 = 0x20;
const FLAG_PERSISTENT: u32 = 0x400;
const FLAG_INITIALLY_DISABLED: u32 = 0x800;
const GROUP_WORLD_CHILDREN: i32 = 1;
const GROUP_CELL_PERSISTENT: i32 = 8;
const GROUP_CELL_TEMPORARY: i32 = 9;
const ENVIRONMENT_MAPPING: (u32, &str) = (7, "Environment_Mapping");
const NOT_FIXTURE_SHADERS: [(u32, &str); 3] = [(10, "FaceGen"), (17, "Eye_Environment_Mapping"), (18, "Hair")];

struct Preset {
    radius: u32,
    fade: f32,
    tag: &'static str,
}

const INTERIOR: Preset = Preset { radius: 224, fade: 1.0, tag: "Int" };
const EXTERIOR: Preset = Preset { radius: 320, fade: 2.0, tag: "Ext" };

fn build(run: &RunContext<'_>) -> Result<Option<Box<dyn RuleSet>>, ConversionError> {
    let game = if run.is_pair("fo3", "fo4") {
        "FO3"
    } else if run.is_pair("fnv", "fo4") {
        "FNV"
    } else {
        return Ok(None);
    };
    Ok(Some(Box::new(Rules { game, data: run.source_extracted_dir.map(Path::to_path_buf) })))
}

struct Rules {
    game: &'static str,
    data: Option<PathBuf>,
}

impl RuleSet for Rules {
    fn run(&self, world: &mut World<'_>) -> Report {
        let name = SYNTHESIZE_FIXTURE_LIGHTS.name;
        let mut report = Report::default();
        let Some(data) = self.data.as_deref() else {
            report.warn(name, "no source extracted dir: fixtures keep no lights".into());
            return report;
        };
        let placed = placed_refs(world);
        let bases = bases(world, &placed);
        let (glows, textures) = analyse(data, &fixture_models(&bases));
        let (lights, mut stats) = plan(world, &placed, &bases, &glows);
        stats.textures = textures;
        stats.bases = emit(world, self.game, &placed, &lights);
        report.added(name, lights.len() + stats.bases);
        report.message(name, stats.line());
        report
    }
}

struct Placed {
    form_id: u32,
    base: u32,
    position: [f32; 3],
    rotation: [f32; 3],
    scale: f32,
    emittance: Option<u32>,
    enable_parent: Option<Vec<u8>>,
    radius_delta: f32,
    flags: u32,
    /// The cell group holding the ref: cell, persistent, interior.
    cell: Option<(u32, bool, bool)>,
}

fn u32_at(data: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(data.get(at..at + 4)?.try_into().ok()?))
}

fn f32_at(data: &[u8], at: usize) -> Option<f32> {
    u32_at(data, at).map(f32::from_bits)
}

fn placed_refs(world: &World<'_>) -> Vec<Placed> {
    world
        .target_form_ids(b"REFR")
        .par_iter()
        .filter_map(|&form_id| {
            let rec = world.target_record(form_id)?;
            let base = u32_at(rec.first(b"NAME")?, 0)?;
            let data = rec.first(b"DATA").filter(|d| d.len() >= 24)?;
            let at = |i: usize| f32_at(data, i * 4).unwrap_or(0.0);
            let path = world.group_path(form_id);
            let interior = !path.iter().any(|g| g.kind == GROUP_WORLD_CHILDREN);
            let cell = path
                .last()
                .filter(|g| matches!(g.kind, GROUP_CELL_PERSISTENT | GROUP_CELL_TEMPORARY))
                .map(|g| (u32::from_le_bytes(g.label), g.kind == GROUP_CELL_PERSISTENT, interior));
            Some(Placed {
                form_id,
                base,
                position: [at(0), at(1), at(2)],
                rotation: [at(3), at(4), at(5)],
                scale: rec.first(b"XSCL").and_then(|x| f32_at(x, 0)).filter(|s| *s > 0.0).unwrap_or(1.0),
                emittance: rec.first(b"XEMI").and_then(|x| u32_at(x, 0)).filter(|id| *id != 0),
                enable_parent: rec.first(b"XESP").map(<[u8]>::to_vec),
                radius_delta: rec.first(b"XRDS").and_then(|x| f32_at(x, 0)).unwrap_or(0.0),
                flags: rec.flags,
                cell,
            })
        })
        .collect()
}

enum Base {
    Fixture { model: String, bounds: [i16; 6] },
    Light { radius: f32, fade: f32 },
}

impl Base {
    fn model(&self) -> Option<&str> {
        match self {
            Base::Fixture { model, .. } => Some(model),
            Base::Light { .. } => None,
        }
    }
}

fn bases(world: &World<'_>, placed: &[Placed]) -> FxHashMap<u32, Base> {
    let mut ids: Vec<u32> = placed.iter().map(|p| p.base).collect();
    ids.sort_unstable();
    ids.dedup();
    ids.into_par_iter()
        .filter_map(|form_id| {
            let rec = world.record(world.target_key(form_id))?;
            let base = if rec.sig == *b"LIGH" {
                let radius = u32_at(rec.first(b"DATA")?, 4)? as f32;
                Base::Light { radius, fade: rec.first(b"FNAM").and_then(|f| f32_at(f, 0)).unwrap_or(1.0) }
            } else if FIXTURES.contains(&rec.sig) {
                let model = rec.first(b"MODL").map(|m| String::from_utf8_lossy(m.split(|b| *b == 0).next().unwrap_or_default()).into_owned())?;
                let obnd = rec.first(b"OBND").unwrap_or_default();
                let bounds = std::array::from_fn(|i| obnd.get(i * 2..i * 2 + 2).map_or(0, |b| i16::from_le_bytes([b[0], b[1]])));
                Base::Fixture { model, bounds }
            } else {
                return None;
            };
            Some((form_id, base))
        })
        .collect()
}

fn fixture_models(bases: &FxHashMap<u32, Base>) -> Vec<&str> {
    let mut models: Vec<&str> = bases.values().filter_map(Base::model).filter(|m| !is_effect(m)).collect();
    models.sort_unstable();
    models.dedup();
    models
}

#[derive(Clone, Debug, Default, PartialEq)]
struct Glow {
    parts: Vec<[f32; 3]>,
    colour: Option<[u8; 3]>,
}

struct GlowShape {
    glow_map: Option<String>,
    diffuse: Option<String>,
    tint: [f32; 3],
    islands: Vec<Island>,
}

struct Island {
    centre: [f32; 3],
    extent: f32,
    samples: Vec<([f32; 2], f32)>,
}

fn data_file(data: &Path, folder: &str, path: &str) -> PathBuf {
    let mut parts: Vec<&str> = path.split(['\\', '/']).filter(|p| !p.is_empty()).collect();
    if parts.first().is_some_and(|p| p.eq_ignore_ascii_case("fo3") || p.eq_ignore_ascii_case("fnv")) && folder == "meshes" {
        parts.remove(0);
    }
    let mut file = data.to_path_buf();
    if !parts.first().is_some_and(|p| p.eq_ignore_ascii_case(folder)) {
        file.push(folder);
    }
    file.extend(parts);
    file
}

fn analyse(data: &Path, models: &[&str]) -> (FxHashMap<String, Option<Glow>>, usize) {
    let shapes: Vec<(&str, Option<Vec<GlowShape>>)> =
        models.par_iter().map(|&model| (model, NifFile::load_lean(data_file(data, "meshes", model)).ok().map(|nif| glow_shapes(&nif)))).collect();
    let mut wanted: Vec<&str> =
        shapes.iter().flat_map(|(_, s)| s.iter().flatten()).flat_map(|s| s.glow_map.iter().chain(&s.diffuse)).map(String::as_str).collect();
    wanted.sort_unstable();
    wanted.dedup();
    let textures: FxHashMap<&str, Texels> = wanted.par_iter().filter_map(|&t| Some((t, Texels::read(&data_file(data, "textures", t))?))).collect();
    let glows = shapes.iter().map(|(model, shapes)| (model.to_string(), shapes.as_deref().map(|s| finish(s, &textures)))).collect();
    (glows, wanted.len())
}

fn colour3(value: &NifValue) -> Option<[f64; 3]> {
    match value {
        NifValue::Color3(c) => Some([c[0], c[1], c[2]].map(f64::from)),
        NifValue::Color4(c) => Some([c[0], c[1], c[2]].map(f64::from)),
        NifValue::Struct(_) => Some([field_num(value, "r")?, field_num(value, "g")?, field_num(value, "b")?]),
        _ => vec3(value),
    }
}

fn shader_flag(value: Option<&NifValue>, (bit, name): (u32, &str)) -> bool {
    match value {
        Some(NifValue::UInt(bits)) => bits >> bit & 1 != 0,
        Some(NifValue::Int(bits)) => (*bits as u64) >> bit & 1 != 0,
        Some(NifValue::Array(names)) => names.iter().any(|n| matches!(n, NifValue::String(s) if s.eq_ignore_ascii_case(name))),
        _ => false,
    }
}

fn glow_shapes(nif: &NifFile) -> Vec<GlowShape> {
    let block = |value: &NifValue| usize::try_from(ref_id(value)).ok().and_then(|id| nif.get_block(id));
    nif.blocks
        .iter()
        .filter(|b| matches!(b.type_name.as_str(), "NiTriShape" | "NiTriStrips"))
        .filter(|b| b.get_field("Flags").and_then(num).is_none_or(|flags| flags as u64 & 1 == 0))
        .filter_map(|shape| {
            let properties: Vec<&NifBlock> = array(shape.get_field("Properties")).iter().filter_map(block).collect();
            let shader = properties.iter().find(|p| p.type_name == "BSShaderPPLightingProperty")?;
            let flags = shader.get_field("Shader Flags");
            if NOT_FIXTURE_SHADERS.into_iter().any(|flag| shader_flag(flags, flag)) {
                return None;
            }
            let textures: Vec<String> = shader
                .get_field("Texture Set")
                .and_then(block)
                .map(|set| array(set.get_field("Textures")).iter().map(|t| if let NifValue::String(s) = t { s.trim_end_matches('\0').to_string() } else { String::new() }).collect())
                .unwrap_or_default();
            let slot = |i: usize| textures.get(i).filter(|t| !t.is_empty()).cloned();
            let glow_map = slot(2).filter(|path| {
                let stem = path.rsplit_once('.').map_or(path.as_str(), |(stem, _)| stem).to_ascii_lowercase();
                !["_sk", "_hl", "_n"].iter().any(|suffix| stem.ends_with(suffix))
            });
            let emissive = properties
                .iter()
                .find(|p| p.type_name == "NiMaterialProperty")
                .and_then(|m| {
                    let mult = m.get_field("Emissive Mult").and_then(num).unwrap_or(1.0);
                    Some(colour3(m.get_field("Emissive Color")?)?.map(|c| (c * mult) as f32))
                })
                .filter(|c| c.iter().any(|v| *v > 0.0));
            let tint = match (&glow_map, emissive) {
                (Some(_), emissive) => emissive.unwrap_or([1.0; 3]),
                (None, Some(e)) if !shader_flag(flags, ENVIRONMENT_MAPPING) && slot(0).is_some() && e.iter().any(|v| *v >= EMISSIVE_THRESHOLD) => e,
                _ => return None,
            };
            let islands = islands(nif, shape, shape.get_field("Data").and_then(block)?, glow_map.is_some());
            (!islands.is_empty()).then(|| GlowShape { glow_map, diffuse: slot(0), tint, islands })
        })
        .collect()
}

fn islands(nif: &NifFile, shape: &NifBlock, data: &NifBlock, sample: bool) -> Vec<Island> {
    fn root(parent: &mut [usize], mut i: usize) -> usize {
        while parent[i] != i {
            parent[i] = parent[parent[i]];
            i = parent[i];
        }
        i
    }
    let vertices: Vec<[f64; 3]> = array(data.get_field("Vertices")).iter().filter_map(vec3).collect();
    let uvs: Vec<[f32; 2]> =
        array(array(data.get_field("UV Sets")).first()).iter().map(|uv| [field_num(uv, "u").unwrap_or(0.0) as f32, field_num(uv, "v").unwrap_or(0.0) as f32]).collect();
    let triangles: Vec<[usize; 3]> = if data.type_name == "NiTriStripsData" {
        array(data.get_field("Points"))
            .iter()
            .flat_map(|strip| {
                let points: Vec<usize> = array(Some(strip)).iter().filter_map(num).map(|i| i as usize).collect();
                points.windows(3).map(|w| [w[0], w[1], w[2]]).collect::<Vec<_>>()
            })
            .collect()
    } else {
        array(data.get_field("Triangles")).iter().filter_map(triangle).map(|t| t.map(|i| i as usize)).collect()
    };
    let mut parent: Vec<usize> = (0..vertices.len()).collect();
    let mut kept = Vec::with_capacity(triangles.len());
    // Strips join with degenerate triangles, which would chain separate bulbs into one island.
    for t in triangles.into_iter().filter(|t| t[0] != t[1] && t[1] != t[2] && t[0] != t[2] && t.iter().all(|&i| i < vertices.len())) {
        let a = root(&mut parent, t[0]);
        for &i in &t[1..] {
            let b = root(&mut parent, i);
            parent[b] = a;
        }
        kept.push(t);
    }
    let uv = |i: usize| uvs.get(i).copied().unwrap_or_default();
    let mut by_root: BTreeMap<usize, (Vec<usize>, Vec<([f32; 2], f32)>)> = BTreeMap::new();
    for t in &kept {
        let (corners, samples) = by_root.entry(root(&mut parent, t[0])).or_default();
        corners.extend_from_slice(t);
        if sample {
            let [p, q, r] = t.map(|i| vertices[i]);
            let (e, f) = (std::array::from_fn::<f64, 3, _>(|k| q[k] - p[k]), std::array::from_fn::<f64, 3, _>(|k| r[k] - p[k]));
            let area = ((e[1] * f[2] - e[2] * f[1]).powi(2) + (e[2] * f[0] - e[0] * f[2]).powi(2) + (e[0] * f[1] - e[1] * f[0]).powi(2)).sqrt() / 2.0;
            let [a, b, c] = t.map(uv);
            let weight = area as f32 / BARYCENTRIC.len() as f32;
            samples.extend(BARYCENTRIC.iter().map(|&(i, j)| {
                let (wa, wb) = (f32::from(i) / 4.0, f32::from(j) / 4.0);
                let wc = 1.0 - wa - wb;
                ([wa * a[0] + wb * b[0] + wc * c[0], wa * a[1] + wb * b[1] + wc * c[1]], weight)
            }));
        }
    }
    let transform = nif.world_transform(shape.block_id);
    by_root
        .into_values()
        .map(|(corners, samples)| {
            let (mut low, mut high) = ([f64::MAX; 3], [f64::MIN; 3]);
            for v in corners.iter().map(|&i| vertices[i]) {
                for k in 0..3 {
                    low[k] = low[k].min(v[k]);
                    high[k] = high[k].max(v[k]);
                }
            }
            let centre = transform.apply(std::array::from_fn(|k| (low[k] + high[k]) / 2.0));
            let extent = (0..3).map(|k| high[k] - low[k]).fold(0.0, f64::max) * transform.scale;
            Island { centre: centre.map(|v| v as f32), extent: extent as f32, samples }
        })
        .collect()
}

const BARYCENTRIC: [(u8, u8); 15] =
    [(0, 0), (0, 1), (0, 2), (0, 3), (0, 4), (1, 0), (1, 1), (1, 2), (1, 3), (2, 0), (2, 1), (2, 2), (3, 0), (3, 1), (4, 0)];

struct Texels {
    width: usize,
    height: usize,
    mean: Vec<[f32; 3]>,
}

impl Texels {
    fn read(path: &Path) -> Option<Self> {
        let image = directxtex_native::read_dds_rgba_image(path).ok()?;
        let (w, h) = (image.width as usize, image.height as usize);
        if w == 0 || h == 0 || image.rgba.len() < w * h * 4 {
            return None;
        }
        let (width, height) = (w.min(GRID), h.min(GRID));
        let mut sum = vec![[0f32; 4]; width * height];
        for (i, px) in image.rgba.chunks_exact(4).take(w * h).enumerate() {
            let cell = (i / w) * height / h * width + (i % w) * width / w;
            for k in 0..3 {
                sum[cell][k] += f32::from(px[k]) / 255.0;
            }
            sum[cell][3] += 1.0;
        }
        let mean = sum.iter().map(|s| [s[0], s[1], s[2]].map(|v| v / s[3].max(1.0))).collect();
        Some(Self { width, height, mean })
    }

    fn cell(&self, uv: [f32; 2]) -> usize {
        let at = |t: f32, n: usize| ((t.rem_euclid(1.0) * n as f32) as usize).min(n - 1);
        at(uv[1], self.height) * self.width + at(uv[0], self.width)
    }

    fn glow(&self, uv: [f32; 2]) -> f32 {
        let [r, g, b] = self.mean[self.cell(uv)];
        r.max(g).max(b)
    }

    fn uv(&self, cell: usize) -> [f32; 2] {
        [((cell % self.width) as f32 + 0.5) / self.width as f32, ((cell / self.width) as f32 + 0.5) / self.height as f32]
    }
}

/// A part glows when its glow map is bright over its surface on average (NVVLightR01's panels 0.20-0.27; not
/// UtlRmCorIn01's floor plates under a glow strip, 0.06); an unreadable glow map lights nothing.
fn finish(shapes: &[GlowShape], textures: &FxHashMap<&str, Texels>) -> Glow {
    let mut centres = Vec::new();
    let mut colour = [0f32; 3];
    for shape in shapes {
        let glow_map = shape.glow_map.as_deref().map(|t| textures.get(t));
        let glowing: Vec<&Island> = shape
            .islands
            .iter()
            .filter(|island| island.extent <= PART_EXTENT)
            .filter(|island| match glow_map {
                None => true,
                Some(None) => false,
                Some(Some(g)) => {
                    let (lit, area) = island.samples.iter().fold((0.0, 0.0), |(lit, area), &(uv, w)| (lit + g.glow(uv) * w, area + w));
                    area > 0.0 && lit >= GLOW_THRESHOLD * area
                }
            })
            .collect();
        if glowing.is_empty() {
            continue;
        }
        centres.extend(glowing.iter().map(|island| island.centre));
        let diffuse = shape.diffuse.as_deref().and_then(|t| textures.get(t));
        let base = |uv: [f32; 2]| diffuse.map_or([1.0; 3], |d| d.mean[d.cell(uv)]);
        let mut sum = [0f32; 3];
        match glow_map.flatten() {
            Some(g) => {
                for (cell, glow) in g.mean.iter().enumerate() {
                    let weight = glow[0].max(glow[1]).max(glow[2]);
                    let d = base(g.uv(cell));
                    for k in 0..3 {
                        sum[k] += d[k] * glow[k] * weight;
                    }
                }
            }
            None => {
                for d in diffuse.map_or(vec![[1.0; 3]], |d| d.mean.clone()) {
                    for k in 0..3 {
                        sum[k] += d[k];
                    }
                }
            }
        }
        let max = sum.iter().copied().fold(0.0, f32::max);
        if max > 0.0 {
            for k in 0..3 {
                colour[k] += sum[k] * shape.tint[k] / max * glowing.len() as f32;
            }
        }
    }
    let max = colour.iter().copied().fold(0.0, f32::max);
    let min = colour.iter().copied().fold(f32::MAX, f32::min);
    let neutral = max <= 0.0 || 1.0 - min / max < NEUTRAL;
    Glow { parts: merge(centres), colour: if neutral { None } else { light_colour(colour) } }
}

fn distance(a: [f32; 3], b: [f32; 3]) -> f32 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
}

fn merge(points: Vec<[f32; 3]>) -> Vec<[f32; 3]> {
    let mut clusters: Vec<([f32; 3], f32)> = Vec::new();
    for p in points {
        match clusters.iter_mut().find(|(sum, n)| distance(sum.map(|v| v / *n), p) <= MERGE) {
            Some((sum, n)) => {
                for k in 0..3 {
                    sum[k] += p[k];
                }
                *n += 1.0;
            }
            None => clusters.push((p, 1.0)),
        }
    }
    clusters.into_iter().map(|(sum, n)| sum.map(|v| v / n)).collect()
}

fn light_colour(rgb: [f32; 3]) -> Option<[u8; 3]> {
    let max = rgb.iter().copied().fold(0.0, f32::max);
    if max <= 0.0 {
        return None;
    }
    let rgb = rgb.map(|c| c / max);
    let grey = 0.2126 * rgb[0] + 0.7152 * rgb[1] + 0.0722 * rgb[2];
    Some(rgb.map(|c| ((c + grey) / 2.0 * 255.0).round() as u8))
}

/// A model-space point placed by a ref: `position + Rx(-x)·Ry(-y)·Rz(-z)·(scale·point)`.
fn place(placed: &Placed, point: [f32; 3]) -> [f32; 3] {
    let [x, y, z] = placed.rotation;
    let [px, py, pz] = point.map(|c| c * placed.scale);
    let (s, c) = (-z).sin_cos();
    let (px, py) = (c * px - s * py, s * px + c * py);
    let (s, c) = (-y).sin_cos();
    let (px, pz) = (c * px + s * pz, c * pz - s * px);
    let (s, c) = (-x).sin_cos();
    let (py, pz) = (c * py - s * pz, s * py + c * pz);
    [placed.position[0] + px, placed.position[1] + py, placed.position[2] + pz]
}

struct Light {
    host: usize,
    part: usize,
    position: [f32; 3],
    colour: [u8; 3],
    interior: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Skip {
    NearLight,
    Spacing,
    CellCap,
    Persistent,
    Disabled,
    LargeModel,
    Effect,
}

fn is_effect(model: &str) -> bool {
    let mut parts = model.split(['\\', '/']).filter(|p| !p.is_empty() && !p.eq_ignore_ascii_case("fo3") && !p.eq_ignore_ascii_case("fnv"));
    parts.next().is_some_and(|p| p.eq_ignore_ascii_case("effects"))
}

#[derive(Debug, Default)]
struct Tally {
    refs: usize,
    lit: usize,
    skipped: BTreeMap<&'static str, usize>,
}

impl Tally {
    fn skip(&mut self, why: Skip) {
        let key = match why {
            Skip::NearLight => "near_light",
            Skip::Spacing => "spacing",
            Skip::CellCap => "cell_cap",
            Skip::Persistent => "persistent",
            Skip::Disabled => "disabled",
            Skip::LargeModel => "large_model",
            Skip::Effect => "effect",
        };
        *self.skipped.entry(key).or_default() += 1;
    }

    fn line(&self, kind: &str) -> String {
        let skipped: Vec<String> = self.skipped.iter().map(|(k, v)| format!("{k}:{v}")).collect();
        format!("{kind}_refs={} {kind}_lit={} {kind}_skipped={}", self.refs, self.lit, if skipped.is_empty() { "-".into() } else { skipped.join(",") })
    }
}

#[derive(Debug, Default)]
struct Stats {
    emittance: Tally,
    glow: Tally,
    lights: usize,
    bases: usize,
    cells: usize,
    max_interior: usize,
    max_exterior: usize,
    models: usize,
    glowing_models: usize,
    unreadable_models: usize,
    textures: usize,
}

impl Stats {
    fn line(&self) -> String {
        format!(
            "{} {} lights={} bases={} cells={} max_interior={} max_exterior={} models={} glowing_models={} unreadable_models={} textures={}",
            self.emittance.line("emittance"),
            self.glow.line("glow"),
            self.lights,
            self.bases,
            self.cells,
            self.max_interior,
            self.max_exterior,
            self.models,
            self.glowing_models,
            self.unreadable_models,
            self.textures
        )
    }
}

#[derive(Default)]
struct Cell {
    interior: bool,
    candidates: Vec<([f32; 3], usize, usize)>,
    lamps: Vec<([f32; 3], f32, f32)>,
}

fn plan(world: &World<'_>, placed: &[Placed], bases: &FxHashMap<u32, Base>, glows: &FxHashMap<String, Option<Glow>>) -> (Vec<Light>, Stats) {
    let mut stats = Stats {
        models: glows.len(),
        glowing_models: glows.values().filter(|g| g.as_ref().is_some_and(|g| !g.parts.is_empty())).count(),
        unreadable_models: glows.values().filter(|g| g.is_none()).count(),
        ..Stats::default()
    };
    let mut emittance_colours: FxHashMap<u32, Option<[u8; 3]>> = FxHashMap::default();
    let mut colours: Vec<[u8; 3]> = vec![DEFAULT_COLOUR; placed.len()];
    let mut cells: BTreeMap<u32, Cell> = BTreeMap::new();
    for (index, p) in placed.iter().enumerate() {
        let Some((cell, persistent, interior)) = p.cell else { continue };
        if p.flags & FLAG_DELETED != 0 {
            continue;
        }
        let (model, bounds) = match bases.get(&p.base) {
            Some(Base::Light { radius, fade }) => {
                cells.entry(cell).or_default().lamps.push((p.position, radius + p.radius_delta, *fade));
                continue;
            }
            Some(Base::Fixture { model, bounds }) => (model, bounds),
            None => continue,
        };
        let glow = glows.get(model.as_str()).and_then(Option::as_ref);
        let glowing = glow.is_some_and(|g| !g.parts.is_empty());
        if !glowing && p.emittance.is_none() {
            continue;
        }
        let tally = if p.emittance.is_some() { &mut stats.emittance } else { &mut stats.glow };
        tally.refs += 1;
        if is_effect(model) {
            tally.skip(Skip::Effect);
            continue;
        }
        let skip = if persistent || p.flags & FLAG_PERSISTENT != 0 {
            Some(Skip::Persistent)
        } else if p.flags & FLAG_INITIALLY_DISABLED != 0 && p.enable_parent.is_none() {
            Some(Skip::Disabled)
        } else {
            None
        };
        let extent = (0..3).map(|k| i32::from(bounds[k + 3]) - i32::from(bounds[k])).max().unwrap_or(0);
        let lamp = || (extent > 0 && extent <= LAMP_EXTENT).then(|| vec![std::array::from_fn(|k| (f32::from(bounds[k]) + f32::from(bounds[k + 3])) / 2.0)]);
        let model_parts = match glow.filter(|_| glowing) {
            Some(glow) => glow.parts.clone(),
            None => match lamp() {
                Some(centre) => centre,
                None => {
                    tally.skip(Skip::LargeModel);
                    continue;
                }
            },
        };
        if let Some(why) = skip {
            tally.skip(why);
            continue;
        }
        colours[index] = match p.emittance {
            Some(light) => *emittance_colours.entry(light).or_insert_with(|| emittance_colour(world, light)),
            None => glow.and_then(|g| g.colour),
        }
        .unwrap_or(DEFAULT_COLOUR);
        let entry = cells.entry(cell).or_default();
        entry.interior = interior;
        entry.candidates.extend(model_parts.iter().enumerate().map(|(part, &point)| (place(p, point), index, part)));
    }

    let mut lights = Vec::new();
    let mut outcome: Vec<Option<Result<(), Skip>>> = vec![None; placed.len()];
    for cell in cells.values_mut() {
        if cell.candidates.is_empty() {
            continue;
        }
        let lamps = &cell.lamps;
        let mut ranked: Vec<(f32, [f32; 3], usize, usize)> = Vec::new();
        for &(position, host, part) in &cell.candidates {
            if lamps.iter().any(|(at, ..)| distance(*at, position) < CLEARANCE) {
                outcome[host].get_or_insert(Err(Skip::NearLight));
                continue;
            }
            let lit = lamps
                .iter()
                .map(|&(at, radius, fade)| {
                    let d = distance(at, position);
                    if d < radius { fade * (1.0 - d / radius).powi(2) } else { 0.0 }
                })
                .sum::<f32>();
            ranked.push((lit, position, host, part));
        }
        // `XEMI` fixtures first: the ref names the light it was meant to cast.
        let plain = |host: usize| placed[host].emittance.is_none();
        ranked.sort_by(|a, b| plain(a.2).cmp(&plain(b.2)).then(a.0.total_cmp(&b.0)).then(placed[a.2].form_id.cmp(&placed[b.2].form_id)).then(a.3.cmp(&b.3)));
        let cap = if cell.interior { INTERIOR_CAP } else { EXTERIOR_CAP };
        let mut accepted: Vec<[f32; 3]> = Vec::new();
        for (_, position, host, part) in ranked {
            if accepted.len() >= cap {
                outcome[host].get_or_insert(Err(Skip::CellCap));
            } else if accepted.iter().any(|at| distance(*at, position) < SPACING) {
                outcome[host].get_or_insert(Err(Skip::Spacing));
            } else {
                accepted.push(position);
                outcome[host] = Some(Ok(()));
                lights.push(Light { host, part, position, colour: colours[host], interior: cell.interior });
            }
        }
        stats.cells += 1;
        let max = if cell.interior { &mut stats.max_interior } else { &mut stats.max_exterior };
        *max = (*max).max(accepted.len());
    }
    for (index, result) in outcome.iter().enumerate() {
        let Some(result) = result else { continue };
        let tally = if placed[index].emittance.is_some() { &mut stats.emittance } else { &mut stats.glow };
        match result {
            Ok(()) => tally.lit += 1,
            Err(why) => tally.skip(*why),
        }
    }
    stats.lights = lights.len();
    (lights, stats)
}

fn emittance_colour(world: &World<'_>, light: u32) -> Option<[u8; 3]> {
    let rec = world.record(world.target_key(light)).filter(|r| r.sig == *b"LIGH")?;
    let data = rec.first(b"DATA")?;
    light_colour(std::array::from_fn(|k| data.get(8 + k).map_or(0.0, |c| f32::from(*c))))
}

fn light_base(form_id: u32, game: &str, [r, g, b]: [u8; 3], preset: &Preset) -> Rec {
    let mut data = vec![0u8; 64];
    data[0..4].copy_from_slice(&(-1i32).to_le_bytes());
    data[4..8].copy_from_slice(&preset.radius.to_le_bytes());
    data[8..11].copy_from_slice(&[r, g, b]);
    data[16..20].copy_from_slice(&1f32.to_le_bytes());
    data[20..24].copy_from_slice(&90f32.to_le_bytes());
    put_fo4_light_defaults(&mut data);
    new_rec(
        b"LIGH",
        form_id,
        vec![
            (b"EDID", zstring(&format!("B21_{game}_FixtureLight_{r:02X}{g:02X}{b:02X}_{}", preset.tag))),
            (b"OBND", vec![0; 12]),
            (b"DATA", data),
            (b"FNAM", preset.fade.to_le_bytes().to_vec()),
        ],
    )
}

fn emit(world: &mut World<'_>, game: &str, placed: &[Placed], lights: &[Light]) -> usize {
    let mut bases: FxHashMap<([u8; 3], bool), u32> = FxHashMap::default();
    let host_keys: rustc_hash::FxHashSet<_> = lights.iter().map(|light| world.target_key(placed[light.host].form_id)).collect();
    let host_sources: FxHashMap<_, _> = world.mappings().filter(|(_, target)| host_keys.contains(target)).map(|(source, target)| (target, source)).collect();
    for light in lights {
        let base = match bases.get(&(light.colour, light.interior)) {
            Some(&base) => base,
            None => {
                let [r, g, b] = light.colour;
                let base = crate::keyed_id(world, "LIGH.fixture", format_args!("{r:02X}{g:02X}{b:02X}|{}", if light.interior { "interior" } else { "exterior" }));
                world.add(light_base(base, game, light.colour, if light.interior { &INTERIOR } else { &EXTERIOR }));
                bases.insert((light.colour, light.interior), base);
                base
            }
        };
        let host = &placed[light.host];
        let mut subs = vec![(b"NAME", base.to_le_bytes().to_vec())];
        if let Some(parent) = &host.enable_parent {
            subs.push((b"XESP", parent.clone()));
        }
        subs.push((b"DATA", light.position.iter().chain(&[0.0; 3]).flat_map(|v| v.to_le_bytes()).collect()));
        let host_target = world.target_key(host.form_id);
        let host_id = match host_sources.get(&host_target) {
            Some(source) => conv_core::converter_ids::form(world.name(*source), source.local).to_string(),
            None => format!("generated:{:06X}", host.form_id & 0x00FF_FFFF),
        };
        let form_id = crate::keyed_id(world, "REFR.fixture", format_args!("{host_id}|{}", light.part));
        let group = world.group_path(host.form_id).to_vec();
        world.add_in_group(new_rec(b"REFR", form_id, subs), group);
    }
    bases.len()
}

#[cfg(test)]
mod tests {
    use super::*;
    use conv_core::plugin::Plugin;

    /// The target's own-plugin index: its only master is `Fallout4.esm`.
    const OWN: u32 = 0x0100_0000;
    const CELL: u32 = OWN | 0x00_2DBB;
    const LAMP_MODEL: &str = "fo3\\Test\\Lamp.nif";

    fn id(form_id: u32) -> Vec<u8> {
        form_id.to_le_bytes().to_vec()
    }

    fn place_data(position: [f32; 3], rotation: [f32; 3]) -> Vec<u8> {
        position.iter().chain(&rotation).flat_map(|v| v.to_le_bytes()).collect()
    }

    fn obnd(bounds: [i16; 6]) -> Vec<u8> {
        bounds.iter().flat_map(|v| v.to_le_bytes()).collect()
    }

    fn light_data(radius: u32, rgb: [u8; 3]) -> Vec<u8> {
        let mut data = vec![0u8; 64];
        data[0..4].copy_from_slice(&(-1i32).to_le_bytes());
        data[4..8].copy_from_slice(&radius.to_le_bytes());
        data[8..11].copy_from_slice(&rgb);
        data
    }

    fn record_bytes(rec: &Rec) -> Vec<u8> {
        let payload: Vec<u8> = rec.subs.iter().flat_map(|s| [&s.sig[..], &(s.data.len() as u16).to_le_bytes(), &s.data].concat()).collect();
        [&rec.sig[..], &(payload.len() as u32).to_le_bytes(), &rec.flags.to_le_bytes(), &rec.form_id.to_le_bytes(), &[0; 8], &payload].concat()
    }

    fn group(label: [u8; 4], kind: i32, body: Vec<u8>) -> Vec<u8> {
        [&b"GRUP"[..], &((body.len() + 24) as u32).to_le_bytes(), &label, &kind.to_le_bytes(), &[0; 8], &body].concat()
    }

    fn world(records: &[Rec], interior: bool, refs: &[Rec]) -> World<'static> {
        let base = Plugin::from_records("FO3.esm", &["Fallout4.esm"], records).unwrap();
        let cell = [
            record_bytes(&new_rec(b"CELL", CELL, vec![(b"EDID", zstring("TestCell"))])),
            group(CELL.to_le_bytes(), 6, group(CELL.to_le_bytes(), GROUP_CELL_TEMPORARY, refs.iter().flat_map(record_bytes).collect())),
        ]
        .concat();
        let top = if interior {
            group(*b"CELL", 0, group([0; 4], 2, group([0; 4], 3, cell)))
        } else {
            let wrld = OWN | 0x00_003C;
            let children = group(wrld.to_le_bytes(), GROUP_WORLD_CHILDREN, group([0; 4], 4, group([0; 4], 5, cell)));
            group(*b"WRLD", 0, [record_bytes(&new_rec(b"WRLD", wrld, vec![(b"EDID", zstring("TestWorld"))])), children].concat())
        };
        World::new(Plugin::from_bytes("FO3.esm", [base.bytes().to_vec(), top].concat()).unwrap(), vec![], None)
    }

    fn run(world: &mut World<'_>, game: &str, data: &Path) -> Report {
        let run = RunContext { source_game: game, target_game: "fo4", source_extracted_dir: Some(data), ..Default::default() };
        (SYNTHESIZE_FIXTURE_LIGHTS.build)(&run).unwrap().unwrap().run(world)
    }

    fn synthesize(world: &mut World<'_>, glows: &[(&str, Glow)]) -> Stats {
        let placed = placed_refs(world);
        let bases = bases(world, &placed);
        let glows = glows.iter().map(|(model, glow)| (model.to_string(), Some(glow.clone()))).collect();
        let (lights, mut stats) = plan(world, &placed, &bases, &glows);
        stats.bases = emit(world, "FO3", &placed, &lights);
        stats
    }

    fn lights(world: &World<'_>) -> Vec<(Rec, Rec)> {
        world
            .target_form_ids(b"REFR")
            .into_iter()
            .filter_map(|form_id| {
                let refr = world.target_record(form_id)?;
                let base = world.target_record(u32_at(refr.first(b"NAME")?, 0)?).filter(|b| b.sig == *b"LIGH" && b.first(b"EDID").is_some_and(|e| e.starts_with(b"B21_")))?;
                Some((refr, base))
            })
            .collect()
    }

    fn position(refr: &Rec) -> [f32; 3] {
        let data = refr.first(b"DATA").unwrap();
        std::array::from_fn(|k| f32_at(data, k * 4).unwrap())
    }

    fn extracted(vars: &[&str]) -> Option<PathBuf> {
        vars.iter().find_map(std::env::var_os).map(PathBuf::from).filter(|dir| source_vfs::is_dir(&dir))
    }

    fn lamp_stat(form_id: u32, model: &str, bounds: [i16; 6]) -> Rec {
        new_rec(b"STAT", form_id, vec![(b"EDID", zstring("TestLamp")), (b"OBND", obnd(bounds)), (b"MODL", zstring(model))])
    }

    fn fixture(form_id: u32, base: u32, at: [f32; 3]) -> Rec {
        new_rec(b"REFR", form_id, vec![(b"NAME", id(base)), (b"DATA", place_data(at, [0.0; 3]))])
    }

    /// MetHallLite01 `0BCF99` in Megaton's plaza (FO3, real records): its mesh does not glow, but its `XEMI` (IndLightFillWarm
    /// `05F9A4`) makes it a lamp, lit at its bounds centre through the ref's tilt. The real mesh is read when `FO3_EXTRACTED_DIR` is set.
    #[test]
    fn megaton_hall_lamp_gets_a_light_at_its_bounds_centre() {
        let temp = tempfile::tempdir().unwrap();
        let data = extracted(&["FO3_EXTRACTED_DIR"]).unwrap_or_else(|| temp.path().to_path_buf());
        let stat = new_rec(
            b"STAT",
            OWN | 0x02_377F,
            vec![(b"EDID", zstring("MetHallLite01")), (b"OBND", obnd([-10, -10, 2, 10, 10, 12])), (b"MODL", zstring("fo3\\Dungeons\\Metro\\Station\\EntryHall\\MetHallLite01.NIF"))],
        );
        let ligh = new_rec(b"LIGH", OWN | 0x05_F9A4, vec![(b"EDID", zstring("IndLightFillWarm")), (b"DATA", light_data(320, [209, 204, 112])), (b"FNAM", 1.2f32.to_le_bytes().to_vec())]);
        let lamp = new_rec(
            b"REFR",
            OWN | 0x0B_CF99,
            vec![
                (b"NAME", id(OWN | 0x02_377F)),
                (b"XEMI", id(OWN | 0x05_F9A4)),
                (b"DATA", place_data([-2759.834, -26701.098, 12361.429], [-0.778_069_6, -0.120_472_95, 1.449_439_3])),
            ],
        );
        let mut world = world(&[stat, ligh], false, &[lamp]);
        let report = run(&mut world, "fo3", &data);
        let message = report.rules[0].message.clone().unwrap();
        assert!(message.starts_with("emittance_refs=1 emittance_lit=1 emittance_skipped=- glow_refs=0"), "{message}");
        let lights = lights(&world);
        assert_eq!(lights.len(), 1, "{message}");
        let (refr, base) = &lights[0];
        let at = position(refr);
        assert!(distance(at, [-2758.993, -26705.975, 12366.378]) < 0.01, "{at:?}");
        assert_eq!(world.group_path(refr.form_id), world.group_path(OWN | 0x0B_CF99));
        assert_eq!(base.first(b"EDID").unwrap(), zstring("B21_FO3_FixtureLight_F9F5BD_Ext"));
        let data = base.first(b"DATA").unwrap();
        assert_eq!((u32_at(data, 4), &data[8..11], u32_at(data, 12)), (Some(320), &[0xF9, 0xF5, 0xBD][..], Some(1)));
        assert_eq!(f32_at(base.first(b"FNAM").unwrap(), 0), Some(2.0));
    }

    /// NVFungusStalk02 `1531EC` in Goodsprings Cave (FNV, real records) glows through its glow map: one light at its glowing
    /// cap, in its `XEMI` RedLight's colour. Needs `FONV_EXTRACTED_DIR`.
    #[test]
    fn goodsprings_cave_fungus_is_lit_at_its_glowing_cap() {
        let Some(data) = extracted(&["FONV_EXTRACTED_DIR", "FNV_EXTRACTED_DIR"]) else {
            eprintln!("skipped: FONV_EXTRACTED_DIR is not set");
            return;
        };
        let stat = new_rec(
            b"STAT",
            OWN | 0x14_7769,
            vec![(b"EDID", zstring("NVFungusStalk02")), (b"OBND", obnd([-13, -18, 0, 12, 21, 55])), (b"MODL", zstring("fnv\\landscape\\plants\\NVFungusStalk02.NIF"))],
        );
        let ligh = new_rec(b"LIGH", OWN | 0x05_38D8, vec![(b"EDID", zstring("RedLight")), (b"DATA", light_data(480, [255, 57, 47])), (b"FNAM", 1.1f32.to_le_bytes().to_vec())]);
        let fungus = new_rec(
            b"REFR",
            OWN | 0x15_31EC,
            vec![(b"NAME", id(OWN | 0x14_7769)), (b"XEMI", id(OWN | 0x05_38D8)), (b"DATA", place_data([1207.0955, 9426.9365, 199.28078], [0.0, -0.0, 5.049_594]))],
        );
        let mut world = world(&[stat, ligh], true, &[fungus]);
        let glow = analyse(&data, &["fnv\\landscape\\plants\\NVFungusStalk02.NIF"]).0;
        let parts = glow.values().next().unwrap().as_ref().map(|g| g.parts.clone());
        let report = run(&mut world, "fnv", &data);
        let message = report.rules[0].message.clone().unwrap();
        let lights = lights(&world);
        assert_eq!(lights.len(), 1, "{message} {parts:?}");
        let (refr, base) = &lights[0];
        let at = position(refr);
        assert!(distance(at, [1203.3, 9427.5, 231.4]) < 12.0, "{at:?} {parts:?}");
        assert_eq!(base.first(b"EDID").unwrap(), zstring("B21_FNV_FixtureLight_B14E49_Int"));
    }

    #[test]
    fn colours_go_to_full_brightness_then_halfway_to_grey() {
        assert_eq!(light_colour([255.0, 57.0, 47.0]), Some([0xB1, 0x4E, 0x49]));
        assert_eq!(light_colour([209.0, 204.0, 112.0]), Some([0xF9, 0xF5, 0xBD]));
        assert_eq!(light_colour([0.0; 3]), None);
    }

    #[test]
    fn spacing_and_existing_lights_thin_a_row_of_lamps() {
        let records = [
            lamp_stat(OWN | 0x800, LAMP_MODEL, [-8, -8, 0, 8, 8, 16]),
            new_rec(b"LIGH", OWN | 0x801, vec![(b"EDID", zstring("Bulb")), (b"DATA", light_data(300, [255, 255, 255])), (b"FNAM", 1f32.to_le_bytes().to_vec())]),
        ];
        let mut refs: Vec<Rec> = (0..30).map(|i| fixture(OWN | (0x900 + i), OWN | 0x800, [100.0 * i as f32, 0.0, 0.0])).collect();
        refs.push(fixture(OWN | 0xA00, OWN | 0x801, [0.0, 0.0, 10.0]));
        let mut world = world(&records, true, &refs);
        let stats = synthesize(&mut world, &[(LAMP_MODEL, Glow { parts: vec![[0.0, 0.0, 10.0]], colour: None })]);
        assert_eq!((stats.glow.refs, stats.glow.lit, stats.lights, stats.bases), (30, 14, 14, 1), "{}", stats.line());
        assert_eq!(stats.glow.skipped, BTreeMap::from([("near_light", 2), ("spacing", 14)]));
        let mut xs: Vec<f32> = lights(&world).iter().map(|(refr, _)| position(refr)[0]).collect();
        xs.sort_by(f32::total_cmp);
        assert_eq!(xs, (0..14).map(|i| 300.0 + 200.0 * i as f32).collect::<Vec<_>>());
    }

    #[test]
    fn interior_cells_cap_at_eighteen_and_enable_parents_carry_over() {
        let records = [lamp_stat(OWN | 0x800, LAMP_MODEL, [-8, -8, 0, 8, 8, 16])];
        let mut refs: Vec<Rec> = (0..25).map(|i| fixture(OWN | (0x900 + i), OWN | 0x800, [200.0 * i as f32, 0.0, 0.0])).collect();
        refs[0].flags = FLAG_INITIALLY_DISABLED;
        refs[1].flags = FLAG_INITIALLY_DISABLED;
        refs[1].subs.insert(1, conv_core::plugin::Sub { sig: *b"XESP", data: [id(OWN | 0x123), vec![0; 4]].concat() });
        let mut world = world(&records, true, &refs);
        let stats = synthesize(&mut world, &[(LAMP_MODEL, Glow { parts: vec![[0.0, 0.0, 10.0]], colour: Some([1, 2, 3]) })]);
        assert_eq!((stats.glow.refs, stats.glow.lit, stats.max_interior), (25, 18, 18), "{}", stats.line());
        assert_eq!(stats.glow.skipped, BTreeMap::from([("cell_cap", 6), ("disabled", 1)]));
        let lights = lights(&world);
        let parented: Vec<&Rec> = lights.iter().map(|(refr, _)| refr).filter(|refr| refr.has(b"XESP")).collect();
        assert_eq!(parented.len(), 1);
        assert_eq!(position(parented[0]), [200.0, 0.0, 10.0]);
        assert_eq!(lights[0].1.first(b"EDID").unwrap(), zstring("B21_FO3_FixtureLight_010203_Int"));
    }

    #[test]
    fn emittance_fixtures_go_first_and_effects_are_not_fixtures() {
        let records = [
            lamp_stat(OWN | 0x800, LAMP_MODEL, [-8, -8, 0, 8, 8, 16]),
            lamp_stat(OWN | 0x802, "fo3\\Effects\\Ambient\\FXGlowSimpleFill.NIF", [-8, -8, 0, 8, 8, 16]),
            new_rec(b"LIGH", OWN | 0x801, vec![(b"EDID", zstring("Warm")), (b"DATA", light_data(300, [255, 200, 100]))]),
        ];
        let mut lit = fixture(OWN | 0x901, OWN | 0x800, [100.0, 0.0, 0.0]);
        lit.subs.insert(1, conv_core::plugin::Sub { sig: *b"XEMI", data: id(OWN | 0x801) });
        let mut card = fixture(OWN | 0x902, OWN | 0x802, [2000.0, 0.0, 0.0]);
        card.subs.insert(1, conv_core::plugin::Sub { sig: *b"XEMI", data: id(OWN | 0x801) });
        let mut world = world(&records, true, &[fixture(OWN | 0x900, OWN | 0x800, [0.0, 0.0, 0.0]), lit, card]);
        let stats = synthesize(&mut world, &[(LAMP_MODEL, Glow { parts: vec![[0.0, 0.0, 10.0]], colour: None })]);
        assert_eq!((stats.emittance.refs, stats.emittance.lit, stats.glow.refs, stats.glow.lit), (2, 1, 1, 0), "{}", stats.line());
        assert_eq!(stats.emittance.skipped, BTreeMap::from([("effect", 1)]));
        assert_eq!(stats.glow.skipped, BTreeMap::from([("spacing", 1)]));
        assert_eq!(lights(&world).iter().map(|(refr, _)| position(refr)).collect::<Vec<_>>(), [[100.0, 0.0, 10.0]]);
    }

    #[test]
    fn output_is_identical_across_runs() {
        let build = || {
            let records = [lamp_stat(OWN | 0x800, LAMP_MODEL, [-8, -8, 0, 8, 8, 16])];
            let refs: Vec<Rec> = (0..40).map(|i| fixture(OWN | (0x900 + i), OWN | 0x800, [150.0 * (i % 8) as f32, 150.0 * (i / 8) as f32, 0.0])).collect();
            let mut world = world(&records, false, &refs);
            synthesize(&mut world, &[(LAMP_MODEL, Glow { parts: vec![[0.0, 0.0, 10.0], [0.0, 120.0, 10.0]], colour: None })]);
            lights(&world).into_iter().map(|(refr, base)| (refr.form_id, record_bytes(&refr), record_bytes(&base))).collect::<Vec<_>>()
        };
        let first = build();
        assert!(!first.is_empty());
        assert_eq!(first, build());
    }
}

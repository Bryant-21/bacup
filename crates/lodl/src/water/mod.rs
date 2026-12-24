//! The water-bodies pass (`lodtBuildWater`): body classification, the body table, and the body-ID, flow, shore,
//! surface and sky planes. It never sees a plugin; the caller resolves everything into `WaterInput`.

mod classify;
mod flow;
mod shore;
mod sky;

use std::collections::HashMap;

use crate::format::{BODY_RECORD_BYTES, Buf, FLOW_ENC_LINEAR, SHORE_QUANTUM, pack_plane};

pub use flow::FLOW_SOURCE_FLOWMAP;

/// `LodtWaterOptions`: the module's switches, defaults as both WWE front ends set them.
#[derive(Clone, Debug)]
pub struct WaterOptions {
    /// When the classifier refuses the worldspace, write version 2 and say why instead of failing.
    pub fallback_v2: bool,
    /// `--water-bridge N`, texels; 0 = no bridging.
    pub bridge_gap: i32,
    /// The drainage proximity, texels.
    pub near_texels: i32,
    /// Body-ID plane rate; 0 = the file's own.
    pub body_samples: i32,
    /// Flow plane rate; 0 = the file's own.
    pub flow_samples: i32,
    pub shore: bool,
    pub shore_land: bool,
    pub sky_vis: bool,
    /// Placed statics block the sky rays (needs `WaterInput::static_tops`).
    pub sky_statics: bool,
    pub sky_slabs: bool,
    pub sky_one_slab: bool,
}

impl Default for WaterOptions {
    fn default() -> Self {
        Self {
            fallback_v2: true,
            bridge_gap: 2,
            near_texels: 64,
            body_samples: 0,
            flow_samples: 0,
            shore: true,
            shore_land: true,
            sky_vis: true,
            sky_statics: true,
            sky_slabs: true,
            sky_one_slab: false,
        }
    }
}

/// One placed water mesh that is not flat (a river down a slope), as world-space triangles (`LodtSlopedWater`).
#[derive(Clone, Debug, Default)]
pub struct SlopedWater {
    /// Nine floats a triangle: three world xyz corners.
    pub tris: Vec<f32>,
    /// Its WATR form (the ACTI's WNAM).
    pub form: u32,
}

/// One z run of a 128-unit square's statics (`LodtSlabRun`).
#[derive(Clone, Copy, Debug, Default)]
pub struct SlabRun {
    pub o: u32,
    pub lo: f32,
    pub hi: f32,
}

/// Placed statics' far-LOD surfaces over world-aligned 128-unit squares (`LodtStaticTops`).
#[derive(Clone, Debug, Default)]
pub struct StaticTops {
    pub gx0: i32,
    pub gy0: i32,
    pub gw: i32,
    pub gh: i32,
    /// Highest surface a square; < -1e29 = no static.
    pub hi: Vec<f32>,
    pub lo: Vec<f32>,
    pub want_runs: bool,
    pub runs: Vec<SlabRun>,
    pub census: String,
}

/// Everything the water pass reads. Cell vectors are row-major from (minX, minY), row 0 south.
pub struct WaterInput<'a> {
    pub cells_x: i32,
    pub cells_y: i32,
    /// Level-0 samples a cell edge.
    pub spc: i32,
    pub min_x: i32,
    pub min_y: i32,
    pub quantum: f32,
    pub cell_flags: &'a [u16],
    pub cell_water_h: &'a [f32],
    /// Index into `watr_forms`, `WATER_TYPE_DEFAULT` = the worldspace default.
    pub cell_water_t: &'a [u16],
    pub watr_forms: &'a [u32],
    pub default_water_type: u32,
    pub default_water_height: f32,
    /// Fills `cells_x * spc` stored height words of one global row, row 0 south.
    pub height_row: &'a (dyn Fn(i32, &mut [u16]) + Sync),
    /// The WATR form's NAM0 linear velocity (X, Y); None = the arm is unavailable.
    pub velocity: &'a (dyn Fn(u32) -> Option<(f32, f32)> + Sync),
    /// The source game's own per-texel flow at level-0 sample (gx, gy), in world units a second, east and north.
    /// None = no flowmap there (FO76 rivers carry one). It replaces WWE's potential solve, which this port does not
    /// carry. A null field = no source flow at all.
    pub source_flow: Option<&'a (dyn Fn(i64, i64) -> Option<(f32, f32)> + Sync)>,
    pub options: WaterOptions,
    /// Placed sloped water meshes; empty = none.
    pub sloped_water: &'a [SlopedWater],
    /// Fills the statics' tops for the cells `wanted(cx, cy)` says; None = terrain-only sky.
    pub static_tops: Option<&'a (dyn Fn(&dyn Fn(i32, i32) -> bool, &mut StaticTops) -> bool + Sync)>,
}

/// What the pass produces (`WaterOut`): the sections packed at their absolute offsets, and its census.
#[derive(Default)]
pub struct WaterOut {
    pub body_table: Vec<u8>,
    pub name_blob: Vec<u8>,
    pub stroke_store: Vec<u8>,
    pub id_plane: Vec<u8>,
    pub flow_plane: Vec<u8>,
    pub shore_plane: Vec<u8>,
    pub body_count: usize,
    pub body_samples: u32,
    pub flow_samples: u32,
    pub shore_samples: u32,
    pub flow_encoding: u32,
    pub census: String,
    pub summary: String,
    /// One byte a cell: 1 = at least one level-0 sample is under its water (version 3 cell-table bit 0).
    pub wet_cell: Vec<u8>,
    pub surface_plane: Vec<u8>,
    pub surface_samples: u32,
    /// Per cell: the sloped mesh of the cell's first wet sloped texel, -1 = none.
    pub cell_sloped: Vec<i32>,
    /// Per sloped mesh: its reference height (the lowest surface over its wet texels).
    pub mesh_ref_h: Vec<f32>,
    pub sky_plane: Vec<u8>,
    pub sky_samples: u32,
}

/// Builds every water section; `base_offset` is where the first one lands in the file (the body table, then the
/// name blob, stroke store, body-ID, flow, shore, surface and sky planes, in that order, as `lodtBuildWater`).
/// Err = the classifier refused, by name.
pub fn build(input: &WaterInput<'_>, base_offset: u64) -> Result<WaterOut, String> {
    let mut c = classify::classify(input)?;
    let spc = input.spc;
    let (cells_x, cells_y) = (input.cells_x, input.cells_y);
    let gw = i64::from(cells_x) * i64::from(spc);
    let opt = &input.options;
    let body_s = if opt.body_samples > 0 { opt.body_samples.min(spc) } else { spc };
    let flow_s = if opt.flow_samples > 0 { opt.flow_samples.min(spc) } else { spc };
    if spc % body_s != 0 || spc % flow_s != 0 {
        return Err(format!(
            "a plane rate must divide the file's own {spc} samples a cell; {body_s} and {flow_s} do not"
        ));
    }
    let field = flow::source_field(input, &mut c, flow_s);

    let mut out = WaterOut {
        body_samples: body_s as u32,
        flow_samples: flow_s as u32,
        shore_samples: if opt.shore { body_s as u32 } else { 0 },
        flow_encoding: FLOW_ENC_LINEAR,
        body_count: c.bodies.len(),
        ..Default::default()
    };
    let mut table = Buf::default();
    for (i, w) in c.bodies.iter().enumerate() {
        let flags = if w.ambiguous { 1u8 << 3 } else { 0 } | if w.area < 4 { 1 << 4 } else { 0 };
        let cell = |v: i32, min: i32| (min + v / spc) as i16;
        table.u16(i as u16 + 1);
        table.u8(w.cls);
        table.u8(flags);
        table.f32(w.wh);
        table.u32(w.form);
        table.u32(w.area as u32);
        table.i16(cell(w.x0, input.min_x));
        table.i16(cell(w.y0, input.min_y));
        table.i16(cell(w.x1, input.min_x));
        table.i16(cell(w.y1, input.min_y));
        table.u16(0); // source: no stroke graph yet
        table.u16(w.outlet as u16);
        table.f32(w.flow_x as f32);
        table.f32(w.flow_y as f32);
        table.u32(0); // colour, A = 0 = none
        table.u8(0); // confidence: nothing constrains it yet
        table.u8(w.flow_source);
        table.u16(0);
        table.u32(0); // name offset: unnamed
    }
    if table.len() != c.bodies.len() * BODY_RECORD_BYTES {
        return Err(format!(
            "the body table assembled to {} bytes, not {} x {BODY_RECORD_BYTES}",
            table.len(),
            c.bodies.len()
        ));
    }
    out.body_table = table.0;
    // EMPTY and PRESENT: a consumer can tell "nobody has marked anything" from "this file predates marking"
    out.stroke_store = 0u32.to_le_bytes().to_vec();

    let (shore, seam_edges) = if opt.shore {
        (shore::distances(&c.grid, gw as usize), shore::body_seams(&c.grid, gw as usize))
    } else {
        (Vec::new(), 0)
    };

    let (cx, cy) = (cells_x as usize, cells_y as usize);
    let sample_at = |rate: i32, tx: usize, ty: usize, i: usize, j: usize| {
        let st = i64::from(spc / rate);
        let gy = ty as i64 * i64::from(spc) + j as i64 * st;
        let gx = tx as i64 * i64::from(spc) + i as i64 * st;
        gy * gw + gx
    };
    let mut pos = base_offset + (out.body_table.len() + out.name_blob.len() + out.stroke_store.len()) as u64;
    let bs = body_s as usize;
    let (id_plane, uniform_id) = pack_plane(cx, cy, bs, 2, pos, |tx, ty, dst| {
        for j in 0..bs {
            for i in 0..bs {
                let v = c.grid[sample_at(body_s, tx, ty, i, j) as usize];
                dst[(j * bs + i) * 2..][..2].copy_from_slice(&v.to_le_bytes());
            }
        }
    });
    out.id_plane = id_plane;
    pos += out.id_plane.len() as u64;

    let fs = flow_s as usize;
    let (flow_plane, uniform_flow) = pack_plane(cx, cy, fs, 2, pos, |tx, ty, dst| {
        for j in 0..fs {
            for i in 0..fs {
                let at = sample_at(flow_s, tx, ty, i, j);
                let word = field.word(&c, at, c.grid[at as usize]);
                dst[(j * fs + i) * 2..][..2].copy_from_slice(&word.to_le_bytes());
            }
        }
    });
    out.flow_plane = flow_plane;
    pos += out.flow_plane.len() as u64;

    let (mut uniform_shore, mut land_near) = (0, 0i64);
    if opt.shore {
        let units = 4096.0 / f64::from(spc) / shore::PER_TEXEL;
        let (plane, uniform) = pack_plane(cx, cy, bs, 1, pos, |tx, ty, dst| {
            for j in 0..bs {
                for i in 0..bs {
                    let at = sample_at(body_s, tx, ty, i, j) as usize;
                    let units = f64::from(shore[at]) * units;
                    let v = if c.grid[at] != 0 || opt.shore_land {
                        (units / f64::from(SHORE_QUANTUM) + 0.5).min(255.0) as u8
                    } else {
                        255
                    };
                    land_near += i64::from(c.grid[at] == 0 && v < 255);
                    dst[j * bs + i] = v;
                }
            }
        });
        out.shore_plane = plane;
        uniform_shore = uniform;
    }
    pos += out.shore_plane.len() as u64;

    // (mesh surface - the texel's FINAL body height) where wet under a sloped mesh, 0 elsewhere, never -0
    let mut surf_non_zero = 0i64;
    out.surface_samples = body_s as u32;
    let (surface_plane, uniform_surf) = pack_plane(cx, cy, bs, 4, pos, |tx, ty, dst| {
        for j in 0..bs {
            for i in 0..bs {
                let at = sample_at(body_s, tx, ty, i, j);
                let b = c.grid[at as usize];
                let mut bits = 0u32;
                if b != 0 {
                    if let Some(z) = c.sloped_z(at) {
                        let d = z - c.bodies[b as usize - 1].wh;
                        if d != 0.0 {
                            bits = d.to_bits();
                            surf_non_zero += 1;
                        }
                    }
                }
                dst[(j * bs + i) * 4..][..4].copy_from_slice(&bits.to_le_bytes());
            }
        }
    });
    out.surface_plane = surface_plane;
    pos += out.surface_plane.len() as u64;

    let sky = opt.sky_vis.then(|| sky::sky_samples(input, &c, body_s));
    let mut uniform_sky = 0;
    if let Some(s) = &sky {
        let gw_b = cx * bs;
        let (plane, uniform) = pack_plane(cx, cy, bs, 1, pos, |tx, ty, dst| {
            for j in 0..bs {
                let src = (ty * bs + j) * gw_b + tx * bs;
                dst[j * bs..(j + 1) * bs].copy_from_slice(&s.sky[src..src + bs]);
            }
        });
        out.sky_plane = plane;
        out.sky_samples = body_s as u32;
        uniform_sky = uniform;
    }

    out.census = census(input, &c, &field);
    let n_tiles = cx * cy;
    let n = c.bodies.len();
    let cls_count = |k: u8| c.bodies.iter().filter(|w| w.cls == k).count();
    out.summary = format!(
        "water: {n} bodies (sea {}, river {}, lake {}), {} bridge merges accepted / {} refused, planes id {} + flow {} + \
         shore {} bytes, uniform tiles {uniform_id}/{uniform_flow}/{uniform_shore} of {n_tiles}",
        cls_count(0),
        cls_count(1),
        cls_count(2),
        c.accepted,
        c.refused,
        out.id_plane.len(),
        out.flow_plane.len(),
        out.shore_plane.len()
    );
    out.summary += &format!(
        "; surface plane {} bytes, {uniform_surf} of {n_tiles} tiles uniform, {} texel(s) wet under a sloped mesh, \
         {surf_non_zero} sample(s) off their body's plane",
        out.surface_plane.len(),
        c.sloped_wet
    );
    if let Some(s) = &sky {
        out.summary += &format!(
            "; sky plane {} bytes, {uniform_sky} of {n_tiles} tiles uniform, {} wet sample(s), {} below open sky, {} ms; \
             sky occluders: {}, {} ms",
            out.sky_plane.len(),
            s.wet,
            s.shade,
            s.ms,
            s.st_note,
            s.st_ms
        );
    }
    if opt.shore && opt.shore_land {
        out.summary += &format!(
            "; shore plane land side: {land_near} dry sample(s) within {} units of water",
            255 * SHORE_QUANTUM as i32
        );
    }
    if opt.shore {
        out.summary += &format!("; shore to land only: {seam_edges} body seam edge(s) are not shore");
    }
    out.summary += &format!("; {}", field.note());
    out.wet_cell = c.wet_cell;
    out.cell_sloped = c.cell_sloped;
    out.mesh_ref_h = c.mesh_ref_h;
    Ok(out)
}

const FLOW_SOURCE_NAMES: [&str; 6] = ["none", "form NAM0", "bed", "drain", "stroke", "source flowmap"];

fn census(input: &WaterInput<'_>, c: &classify::Classified, field: &flow::FlowField) -> String {
    let gate = [1i64, 4, 16, 64, 256, 1024, 65536];
    let mut hist = [0i64; 7];
    let (mut cls, mut cls_big) = ([0; 3], [0; 3]);
    let (mut fsrc, mut fsrc_big) = ([0; 6], [0; 6]);
    let (mut multi, mut tiny) = (0, 0);
    let mut per_form: HashMap<u32, (i32, i64)> = HashMap::new();
    for w in &c.bodies {
        for (k, g) in gate.iter().enumerate() {
            hist[k] += i64::from(w.area >= *g);
        }
        cls[w.cls as usize] += 1;
        fsrc[w.flow_source as usize] += 1;
        if w.area >= 64 {
            cls_big[w.cls as usize] += 1;
            fsrc_big[w.flow_source as usize] += 1;
        }
        multi += i32::from(w.parts > 1);
        tiny += i32::from(w.area < 4);
        let e = per_form.entry(w.form).or_insert((0, 0));
        e.0 += 1;
        e.1 += w.area;
    }
    let n_bodies = c.bodies.len();
    let mut l = vec![
        "== INPUT ==".to_string(),
        format!(
            "  cells {}..{} x {}..{} = {}  spc {}  wet texels {}",
            input.min_x,
            input.min_x + input.cells_x - 1,
            input.min_y,
            input.min_y + input.cells_y - 1,
            i64::from(input.cells_x) * i64::from(input.cells_y),
            input.spc,
            c.bodies.iter().map(|w| w.area).sum::<i64>()
        ),
        format!(
            "  worldspace default water height {:.1} type {:08x}",
            input.default_water_height, input.default_water_type
        ),
        format!("  bridge gap {} texels: {} merges accepted, {} refused", c.gap, c.accepted, c.refused),
        format!(
            "  rule C: {} components, {} merged into a painted neighbour, {} refused (the inheriting side was not the \
             smaller), {} had more than one candidate",
            c.n_comp,
            c.n_comp - c.n_cb,
            c.refused_merges,
            c.ambiguous_merges
        ),
        String::new(),
        "== BODIES ==".to_string(),
        format!("  total {n_bodies}"),
    ];
    for k in 0..7 {
        l.push(format!("    area >= {:>6} texels : {:>4}", gate[k], hist[k]));
    }
    l.push(format!("  class: sea {}  river {}  lake {}", cls[0], cls[1], cls[2]));
    l.push(format!("  class (area >= 64): sea {}  river {}  lake {}", cls_big[0], cls_big[1], cls_big[2]));
    l.push(format!("  bodies assembled from more than one component: {multi}"));
    l.push(format!("  TINY (< 4 texels): {tiny}"));
    l.push(String::new());
    l.push("== PER WATR FORM ==".to_string());
    let mut forms: Vec<(u32, (i32, i64))> = per_form.into_iter().collect();
    forms.sort_by(|a, b| b.1.1.cmp(&a.1.1).then(a.0.cmp(&b.0)));
    for (f, (count, texels)) in forms {
        l.push(format!("  {:<28} bodies {count:>4}  texels {texels:>9}", format!("{f:08x}")));
    }
    l.push(String::new());
    l.push("== FLOW SOURCE ==".to_string());
    let list = |v: &[i32; 6]| {
        (0..6).filter(|&k| v[k] != 0).map(|k| format!("{} {}", FLOW_SOURCE_NAMES[k], v[k])).collect::<Vec<_>>().join("  ")
    };
    l.push(format!("  all bodies : {}", list(&fsrc)));
    l.push(format!("  area >= 64 : {}", list(&fsrc_big)));
    if c.no_velocity != 0 {
        l.push(format!(
            "  REFUSED ARM: {} bodies have no WATR NAM0 to fall back on (the form carries no NAM0), so their flow is \
             `none` rather than a made-up number",
            c.no_velocity
        ));
    }
    if c.direction_no_speed != 0 {
        l.push(format!(
            "  {} bodies have a DIRECTION but no speed: the rule that set the direction carries none and NAM0 was \
             unavailable",
            c.direction_no_speed
        ));
    }
    l.push(format!("  {}", field.note()));
    l.push(String::new());
    l.push("== THE 20 BIGGEST BODIES ==".to_string());
    l.push("  id   form     class      area   height parts  elong  aniso flow      cells".to_string());
    let mut ord: Vec<usize> = (0..n_bodies).collect();
    ord.sort_by(|&a, &b| c.bodies[b].area.cmp(&c.bodies[a].area));
    let spc = input.spc;
    for &k in ord.iter().take(20) {
        let w = &c.bodies[k];
        l.push(format!(
            "  {:<4} {:08x} {:<6} {:>9} {:>8.1} {:>5} {:>6.1} {:>6.2} {:<9} ({}..{}, {}..{})",
            k + 1,
            w.form,
            ["sea", "river", "lake"][w.cls as usize],
            w.area,
            w.wh,
            w.parts,
            w.elong,
            w.aniso,
            FLOW_SOURCE_NAMES[w.flow_source as usize],
            input.min_x + w.x0 / spc,
            input.min_x + w.x1 / spc,
            input.min_y + w.y0 / spc,
            input.min_y + w.y1 / spc
        ));
    }
    l.join("\n")
}

#[cfg(test)]
mod tests;

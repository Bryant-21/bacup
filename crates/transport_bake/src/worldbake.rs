//! `transport-bake world`: F4FS world bakes for a whole worldspace, streamed block by block. Each block of
//! `block_cells`² cells loads with a one-cell apron (occluders only), is classified and baked, and is dropped before
//! the next; models stay in the session's bounded cache.

use crate::bvh::Bvh;
use crate::f4wb::{self, Contributor, Provenance, RefEntry, SkyVis};
use crate::fog;
use crate::scene::{Model, Placed, Session, WorldBlock, WorldRef};
use crate::skyvis::{self, Block, Caster, LAND, METRE, POROUS, SOLID, TEXEL};
use crate::voxels::{self, Bricks, VOXEL};
use anyhow::{Context, Result, bail};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;
use std::time::Instant;

const CELL: i32 = 4096;
const TEXELS_PER_CELL: usize = 16;
const FOG_PER_CELL: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Products {
    pub skyvis: bool,
    pub fog: bool,
    pub solid: bool,
    pub porous: bool,
    pub refs: bool,
}

impl Products {
    pub const ALL: Products = Products { skyvis: true, fog: true, solid: true, porous: true, refs: true };

    pub fn parse(list: &str) -> Result<Self> {
        let mut p = Products { skyvis: false, fog: false, solid: false, porous: false, refs: false };
        for name in list.split(',').map(str::trim) {
            match name {
                "skyvis" => p.skyvis = true,
                "fog" => p.fog = true,
                "solid" => p.solid = true,
                "porous" => p.porous = true,
                "refs" => p.refs = true,
                other => bail!("unknown product {other} (skyvis, fog, solid, porous, refs)"),
            }
        }
        Ok(p)
    }
}

pub struct WorldOptions {
    pub plugin: PathBuf,
    pub masters_dirs: Vec<PathBuf>,
    pub loose: Vec<PathBuf>,
    pub archive_dirs: Vec<PathBuf>,
    /// The worldspace: defining plugin and object id.
    pub world: (String, u32),
    pub out: PathBuf,
    pub block_cells: i32,
    /// Clip the coverage to cells x0, y0, x1, y1 (inclusive).
    pub bounds: Option<[i32; 4]>,
    pub gpu: bool,
    pub products: Products,
}

const EXCLUDED: [&[u8; 4]; 17] = [
    b"DOOR", b"NPC_", b"LVLN", b"MOVS", b"MISC", b"WEAP", b"ARMO", b"ALCH", b"AMMO", b"KEYM", b"BOOK", b"NOTE", b"LIGH",
    b"SOUN", b"IDLM", b"HAZD", b"TXST",
];

/// Paths of grass, tree, fence and wire meshes: porous whatever their shapes say.
const POROUS_PATHS: [&str; 5] = ["\\plants\\", "\\trees\\", "fence", "chainlink", "wire"];

fn porous_model(model: &Model, path: &str) -> bool {
    let path = path.replace('/', "\\").to_ascii_lowercase();
    POROUS_PATHS.iter().any(|p| path.contains(p))
        || (!model.shapes.is_empty() && model.shapes.iter().all(|s| s.alpha_threshold.is_some() || s.two_sided))
}

/// Solid, porous, or not counted. `extent` is the ref's largest world-box edge: a solid ref under 1 m is not counted.
pub fn classify(r: &WorldRef, model: &Model, path: &str, extent: f32) -> Option<u32> {
    let base = &r.added.base;
    if r.added.opposite_parent || r.added.water || EXCLUDED.contains(&base) {
        return None;
    }
    let class = match base {
        b"TREE" | b"FLOR" => POROUS,
        b"STAT" | b"SCOL" | b"MSTT" if porous_model(model, path) => POROUS,
        b"STAT" | b"SCOL" => SOLID,
        // shortcut: "static collision layer" for FURN/CONT is read as "no Havok motion", like MSTT and ACTI.
        b"MSTT" | b"FURN" | b"CONT" | b"ACTI" if !model.moving => SOLID,
        _ => return None,
    };
    (class == POROUS || extent >= METRE).then_some(class)
}

fn world_box(placed: &Placed, model: &Model) -> Option<([f32; 3], [f32; 3])> {
    let (mut lo, mut hi) = ([f32::INFINITY; 3], [f32::NEG_INFINITY; 3]);
    for v in model.shapes.iter().flat_map(|s| &s.vertices) {
        let p = placed.point(*v);
        for a in 0..3 {
            lo[a] = lo[a].min(p[a]);
            hi[a] = hi[a].max(p[a]);
        }
    }
    lo[0].is_finite().then_some((lo, hi))
}

/// Per placed model of a block: its class (refs; LAND for the terrain models after them) and world box.
fn block_classes(block: &WorldBlock) -> Vec<(Option<u32>, Option<([f32; 3], [f32; 3])>)> {
    let scene = &block.scene;
    scene
        .placed
        .iter()
        .enumerate()
        .map(|(i, placed)| {
            let model = &scene.models[placed.model];
            let bounds = world_box(placed, model);
            let class = match block.refs.get(i) {
                Some(r) => {
                    let extent = bounds.map_or(0.0, |(lo, hi)| (0..3).map(|a| hi[a] - lo[a]).fold(0.0, f32::max));
                    classify(r, model, &scene.model_names[placed.model], extent)
                }
                None => Some(LAND),
            };
            (class, bounds)
        })
        .collect()
}

fn block_bvh(block: &WorldBlock, classes: &[(Option<u32>, Option<([f32; 3], [f32; 3])>)]) -> (Bvh, [u64; 3]) {
    let scene = &block.scene;
    // Sized up front: a dense block holds ~30M triangles, and growth by doubling would hold up to twice that.
    let total: usize = scene
        .placed
        .iter()
        .zip(classes)
        .filter(|(_, c)| c.0.is_some())
        .map(|(p, _)| scene.models[p.model].shapes.iter().map(|s| s.triangles.len()).sum::<usize>())
        .sum();
    let (mut tris, mut tags) = (Vec::with_capacity(total), Vec::with_capacity(total));
    let mut counts = [0u64; 3];
    for (i, (placed, class)) in scene.placed.iter().zip(classes).enumerate() {
        let model = &scene.models[placed.model];
        let Some(class) = class.0 else { continue };
        counts[class as usize] += 1;
        let tag = skyvis::tag(class, i);
        for shape in &model.shapes {
            let world: Vec<[f32; 3]> = shape.vertices.iter().map(|&v| placed.point(v)).collect();
            for t in &shape.triangles {
                if let (Some(&a), Some(&b), Some(&c)) = (world.get(t[0] as usize), world.get(t[1] as usize), world.get(t[2] as usize)) {
                    tris.push([a, b, c]);
                    tags.push(tag);
                }
            }
        }
    }
    (Bvh::with_tags(tris, tags), counts)
}

/// Lowest landscape height in each texel of cell `(cx, cy)`: the minimum of its 3 x 3 VHGT vertices (bilinear
/// extremes sit on vertices; a 256 u texel spans 2 x 2 quads of the 128 u grid).
fn cell_ground(heights: Option<&[[f32; 33]; 33]>, default: f32) -> [[f32; TEXELS_PER_CELL]; TEXELS_PER_CELL] {
    std::array::from_fn(|ly| {
        std::array::from_fn(|lx| match heights {
            Some(h) => (0..3).flat_map(|dy| (0..3).map(move |dx| h[2 * ly + dy][2 * lx + dx])).fold(f32::INFINITY, f32::min),
            None => default,
        })
    })
}

/// Position in 0.25 m steps, DATA Euler radians and scale in 0.01 steps (all rounded i32 LE), then the base MODL path
/// lowercased with forward slashes; low 32 bits of XXH64. The runtime recomputes it from the live ref.
fn transform_hash(placed: &Placed, model: &str) -> u32 {
    let mut bytes = Vec::with_capacity(28 + model.len());
    for p in placed.position {
        bytes.extend(((p / (0.25 * METRE)).round() as i32).to_le_bytes());
    }
    for v in placed.angles.iter().chain([&placed.scale]) {
        bytes.extend(((v * 100.0).round() as i32).to_le_bytes());
    }
    // model_names tags material-swapped models " [swap N]"; the hash wants the bare MODL path.
    let path = model.split(" [swap ").next().unwrap_or(model);
    bytes.extend(path.to_ascii_lowercase().replace('\\', "/").as_bytes());
    f4wb::xxh64(&bytes, 0) as u32
}

/// Mean, non-zero share, median, 90th and 99th percentile of one byte channel.
fn channel_stats(values: impl Iterator<Item = u8>) -> serde_json::Value {
    let mut v: Vec<u8> = values.collect();
    if v.is_empty() {
        return serde_json::Value::Null;
    }
    v.sort_unstable();
    let at = |p: f64| v[((v.len() - 1) as f64 * p) as usize];
    let mean = v.iter().map(|&b| f64::from(b)).sum::<f64>() / v.len() as f64;
    let nonzero = v.iter().filter(|&&b| b != 0).count() as f64 / v.len() as f64;
    serde_json::json!({ "mean": (mean * 10.0).round() / 10.0, "nonzero": (nonzero * 1000.0).round() / 1000.0, "median": at(0.5), "p90": at(0.9), "p99": at(0.99) })
}

/// Temp then rename: a killed run never leaves a truncated file that looks fresh to a resume.
fn write_whole(path: &std::path::Path, bytes: &[u8]) -> Result<()> {
    let partial = path.with_extension("f4wb.partial");
    std::fs::write(&partial, bytes).with_context(|| format!("write {}", partial.display()))?;
    std::fs::rename(&partial, path).with_context(|| format!("rename to {}", path.display()))?;
    Ok(())
}

pub fn run(o: &WorldOptions) -> Result<serde_json::Value> {
    let started = Instant::now();
    let products = o.products;
    // The seal's floor is the skyvis ground, so solid needs the skyvis pass too.
    let need_sky = products.skyvis || products.fog || products.solid;
    let need_voxels = products.solid || products.porous;
    let caster = match (need_sky, o.gpu) {
        (true, true) => Caster::Gpu(skyvis::GpuCaster::new()?),
        _ => Caster::Cpu,
    };
    let adapter = match &caster {
        Caster::Gpu(gpu) => gpu.adapter.clone(),
        Caster::Cpu => "cpu".into(),
    };
    let mut session = Session::open(&o.plugin, &o.masters_dirs, &o.loose, &o.archive_dirs)?;
    let (owner, world_id) = (o.world.0.as_str(), o.world.1);
    if !session.order.plugins.iter().any(|p| p.raw_for(owner, world_id).and_then(|raw| p.record(raw)).is_some()) {
        bail!("no WRLD {world_id:06X} in {owner} or the plugins loaded with it");
    }
    let mut cells = session.populated_cells(owner, world_id);
    if let (Some(first), Some(_)) = (cells.first(), o.bounds) {
        let (x0, x1) = (first.0, cells.last().map_or(first.0, |c| c.0));
        let (y0, y1) = cells.iter().fold((i32::MAX, i32::MIN), |(lo, hi), c| (lo.min(c.1), hi.max(c.1)));
        eprintln!("[world] whole coverage: cells ({x0},{y0})-({x1},{y1}); clipped to --bounds");
    }
    if let Some([x0, y0, x1, y1]) = o.bounds {
        cells.retain(|&(x, y)| (x0..=x1).contains(&x) && (y0..=y1).contains(&y));
    }
    let Some(&first) = cells.first() else {
        return Ok(serde_json::json!({ "skipped": format!("worldspace {world_id:06X} has no populated cells in range") }));
    };
    let (mut lo, mut hi) = (first, first);
    for &(x, y) in &cells {
        lo = (lo.0.min(x), lo.1.min(y));
        hi = (hi.0.max(x), hi.1.max(y));
    }
    let (cells_x, cells_y) = ((hi.0 - lo.0 + 1) as usize, (hi.1 - lo.1 + 1) as usize);
    let (width, height) = (cells_x * TEXELS_PER_CELL, cells_y * TEXELS_PER_CELL);
    let (fog_w, fog_h) = (cells_x * FOG_PER_CELL, cells_y * FOG_PER_CELL);
    let default_height = session.default_land_height(owner, world_id);
    let default_water = session.default_water_height(owner, world_id);
    eprintln!(
        "[world] {owner} {world_id:06X}: {} populated cells, rectangle {cells_x} x {cells_y} cells from ({}, {}), {width} x {height} texels, {adapter}",
        cells.len(),
        lo.0,
        lo.1
    );

    let mut base = vec![[255u8, 128, 128, 0]; width * height];
    let mut ground = vec![skyvis::encode_ground(default_height); width * height];
    let mut level_cells: BTreeMap<(usize, usize), [u32; 768]> = BTreeMap::new();
    let mut fog_centre = vec![default_height; fog_w * fog_h];
    let mut fog_wet = vec![0.0f32; fog_w * fog_h];
    let mut fog_water = vec![default_water.unwrap_or(f32::NEG_INFINITY); fog_w * fog_h];
    let mut wet_names = BTreeSet::new();
    let (mut solid, mut porous) = (Bricks::new(), Bricks::new());
    // Refs by (load index of the defining plugin, local id); the provenance index is resolved at the end.
    let mut refs: Vec<(usize, u32, u8, [i32; 6], u32)> = Vec::new();
    let mut contributors = BTreeSet::new();
    let (mut blocks_done, mut max_tris, mut counted) = (0u32, 0usize, [0u64; 3]);
    let (mut raises, mut water_planes, mut water_cells) = (skyvis::Raises::default(), 0usize, 0usize);
    let (mut sky_seconds, mut voxel_seconds) = (0.0f64, 0.0f64);
    let step = o.block_cells.max(1);
    // Every block of the rectangle, so the ground, LAND and water of the empty ones are real too.
    let blocks: Vec<(i32, i32)> =
        (lo.1..=hi.1).step_by(step as usize).flat_map(|by| (lo.0..=hi.0).step_by(step as usize).map(move |bx| (bx, by))).collect();
    let plugin_index: HashMap<String, usize> =
        session.order.plugins.iter().enumerate().map(|(i, p)| (p.name.to_ascii_lowercase(), i)).collect();
    for (k, &(bx, by)) in blocks.iter().enumerate() {
        let block_started = Instant::now();
        let (bx1, by1) = ((bx + step - 1).min(hi.0), (by + step - 1).min(hi.1));
        let loaded = session.world_block(owner, world_id, (bx - 1, by - 1), (bx1 + 1, by1 + 1))?;
        let load_seconds = block_started.elapsed().as_secs_f32();
        let owns = |p: [f32; 3]| {
            let (cx, cy) = ((p[0] / CELL as f32).floor() as i32, (p[1] / CELL as f32).floor() as i32);
            (bx..=bx1).contains(&cx) && (by..=by1).contains(&cy)
        };
        let classes = loaded.as_ref().map(block_classes).unwrap_or_default();
        let heights = loaded.as_ref().map(|b| &b.heights);

        for cy in by..=by1 {
            for cx in bx..=bx1 {
                let (fx0, fy0) = ((cx - lo.0) as usize * FOG_PER_CELL, (cy - lo.1) as usize * FOG_PER_CELL);
                let water = match loaded.as_ref().and_then(|b| b.water.get(&(cx, cy))) {
                    Some(&w) => w,
                    None => default_water,
                };
                water_cells += usize::from(water.is_some());
                let cell_heights = heights.and_then(|h| h.get(&(cx, cy)));
                let cell_wet = loaded.as_ref().and_then(|b| b.wet.get(&(cx, cy)));
                for ly in 0..FOG_PER_CELL {
                    for lx in 0..FOG_PER_CELL {
                        let i = (fy0 + ly) * fog_w + fx0 + lx;
                        fog_water[i] = water.unwrap_or(f32::NEG_INFINITY);
                        if let Some(h) = cell_heights {
                            fog_centre[i] = h[4 * ly + 2][4 * lx + 2];
                        }
                        if let Some(w) = cell_wet {
                            let sum: f32 = (0..5).flat_map(|dy| (0..5).map(move |dx| w[4 * ly + dy][4 * lx + dx])).sum();
                            fog_wet[i] = sum / 25.0;
                        }
                    }
                }
            }
        }
        if let Some(block) = &loaded {
            contributors.extend(block.contributors.iter().copied());
            wet_names.extend(block.wet_names.iter().cloned());
            for &(plo, phi, z) in &block.water_planes {
                water_planes += 1;
                let span = |a: usize, origin: i32, size: usize| {
                    let t = |v: f32| ((v - (origin * CELL) as f32) / fog::TEXEL).floor() as i64;
                    (t([plo, phi][0][a]).max(0), t([plo, phi][1][a]).min(size as i64 - 1))
                };
                let ((x0, x1), (y0, y1)) = (span(0, lo.0, fog_w), span(1, lo.1, fog_h));
                for y in y0..=y1 {
                    for x in x0..=x1 {
                        let i = y as usize * fog_w + x as usize;
                        fog_water[i] = fog_water[i].max(z);
                    }
                }
            }
        }

        let voxel_started = Instant::now();
        if let Some(block) = &loaded {
            let scene = &block.scene;
            let (mut solid_occupancy, mut porous_occupancy) = (voxels::occupancy(), voxels::occupancy());
            let mut shapes: HashMap<usize, Vec<previs_native::scene::Geometry>> = HashMap::new();
            for (i, r) in block.refs.iter().enumerate() {
                let placed = &scene.placed[i];
                let (Some(class), Some((blo, bhi))) = classes[i] else { continue };
                if !owns(placed.position) {
                    continue;
                }
                if need_voxels {
                    let geometry = shapes.entry(placed.model).or_insert_with(|| voxels::geometry(&scene.models[placed.model]));
                    match class {
                        SOLID if products.solid => voxels::add(&mut solid_occupancy, placed, geometry),
                        POROUS if products.porous => voxels::add(&mut porous_occupancy, placed, geometry),
                        _ => {}
                    }
                }
                if products.refs {
                    let defining = plugin_index.get(&r.owner).copied().unwrap_or(r.plugin);
                    contributors.insert(defining);
                    let aabb = [
                        (blo[0] / VOXEL).floor() as i32,
                        (blo[1] / VOXEL).floor() as i32,
                        (blo[2] / VOXEL).floor() as i32,
                        (bhi[0] / VOXEL).floor() as i32 + 1,
                        (bhi[1] / VOXEL).floor() as i32 + 1,
                        (bhi[2] / VOXEL).floor() as i32 + 1,
                    ];
                    let entry_class = if class == SOLID { 1 } else { 2 };
                    refs.push((defining, r.local_id, entry_class, aabb, transform_hash(placed, &scene.model_names[placed.model])));
                }
            }
            drop(shapes);
            voxels::merge(&mut solid, solid_occupancy);
            voxels::merge(&mut porous, porous_occupancy);
        }
        voxel_seconds += voxel_started.elapsed().as_secs_f64();

        let mut tris = 0;
        if need_sky {
            let sky_started = Instant::now();
            let (bvh, counts) = match &loaded {
                Some(block) => block_bvh(block, &classes),
                None => (Bvh::new(Vec::new()), [0; 3]),
            };
            for c in 0..3 {
                counted[c] += counts[c];
            }
            let (w, h) = (((bx1 - bx + 1) as usize) * TEXELS_PER_CELL, ((by1 - by + 1) as usize) * TEXELS_PER_CELL);
            let mut block_ground = vec![0.0f32; w * h];
            for cy in by..=by1 {
                for cx in bx..=bx1 {
                    let g = cell_ground(heights.and_then(|m| m.get(&(cx, cy))), default_height);
                    for (ly, row) in g.iter().enumerate() {
                        for (lx, &z) in row.iter().enumerate() {
                            let (x, y) = ((cx - bx) as usize * TEXELS_PER_CELL + lx, (cy - by) as usize * TEXELS_PER_CELL + ly);
                            block_ground[y * w + x] = z;
                        }
                    }
                }
            }
            tris = bvh.len();
            max_tris = max_tris.max(tris);
            let (texels, block_raises) = skyvis::bake_block(
                &caster,
                &bvh,
                &Block { tx0: bx * TEXELS_PER_CELL as i32, ty0: by * TEXELS_PER_CELL as i32, w, h, ground: &block_ground },
            )?;
            raises.raised += block_raises.raised;
            raises.still_inside += block_raises.still_inside;
            drop(bvh);
            let (ox, oy) = ((bx - lo.0) as usize * TEXELS_PER_CELL, (by - lo.1) as usize * TEXELS_PER_CELL);
            for (i, texel) in texels.iter().enumerate() {
                let (x, y) = (ox + i % w, oy + i / w);
                base[y * width + x] = texel.base;
                ground[y * width + x] = skyvis::encode_ground(block_ground[i]);
                if texel.levels != [0; 3] {
                    let record = level_cells.entry((y / TEXELS_PER_CELL, x / TEXELS_PER_CELL)).or_insert([0; 768]);
                    let slot = ((y % TEXELS_PER_CELL) * TEXELS_PER_CELL + x % TEXELS_PER_CELL) * 3;
                    record[slot..slot + 3].copy_from_slice(&texel.levels);
                }
            }
            sky_seconds += sky_started.elapsed().as_secs_f64();
        }
        drop(loaded);
        blocks_done += 1;
        eprintln!(
            "[world] block {}/{} cells ({bx},{by})-({bx1},{by1}): {tris} triangles, {} solid / {} porous bricks, models {} MB, load {load_seconds:.1}s, total {:.1}s",
            k + 1,
            blocks.len(),
            solid.len(),
            porous.len(),
            session.cached_model_bytes() >> 20,
            block_started.elapsed().as_secs_f32()
        );
    }

    let plugins: Vec<Contributor> = contributors
        .iter()
        .map(|&i| {
            let plugin = &session.order.plugins[i];
            let size = std::fs::metadata(&plugin.path).map(|m| m.len()).unwrap_or(0);
            Contributor { name: plugin.name.to_ascii_lowercase(), size }
        })
        .collect();
    // The "bake time" is the newest input's modification time, not the clock: a re-run must be byte-identical.
    let time = contributors
        .iter()
        .filter_map(|&i| std::fs::metadata(&session.order.plugins[i].path).ok()?.modified().ok())
        .filter_map(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .max()
        .unwrap_or(0);
    let provenance = Provenance { plugins, baker: format!("transport-bake {}", env!("CARGO_PKG_VERSION")), time };
    let tag = crate::core::bake_space_tag(false, owner, world_id);
    std::fs::create_dir_all(&o.out)?;
    let write = |product: u32, name: &str, payload: &[u8]| -> Result<serde_json::Value> {
        let path = o.out.join(f4wb::file_name(&tag, name));
        let bytes = f4wb::file(product, world_id, owner, &provenance, payload)?;
        write_whole(&path, &bytes)?;
        Ok(serde_json::json!({ "file": path, "bytes": bytes.len() }))
    };
    let mut report = serde_json::json!({
        "tag": tag,
        "adapter": adapter,
        "blocks": blocks_done,
        "plugins": provenance.plugins.iter().map(|p| &p.name).collect::<Vec<_>>(),
    });

    let origin = [(lo.0 * CELL) as f32, (lo.1 * CELL) as f32];
    if need_sky {
        let mut level_index = vec![0u32; cells_x * cells_y];
        let mut records = Vec::with_capacity(level_cells.len());
        for (&(y, x), record) in &level_cells {
            records.push(*record);
            level_index[y * cells_x + x] = records.len() as u32;
        }
        let level_texels = records.iter().flat_map(|r| r.chunks(3)).filter(|l| l[0] != 0).count();
        let sky = SkyVis {
            width: width as u32,
            height: height as u32,
            origin,
            texel: TEXEL,
            z_min: skyvis::Z_MIN,
            z_range: skyvis::Z_RANGE,
            base,
            ground,
            level_index,
            records,
        };
        let mut open: Vec<u8> = sky.base.iter().map(|t| t[0]).collect();
        open.sort_unstable();
        let percentile = |p: f64| f64::from(open[((open.len() - 1) as f64 * p) as usize]) / 255.0;
        let mut entry = serde_json::json!({
            "texels": [width, height],
            "origin": sky.origin,
            "max_block_triangles": max_tris,
            "refs_counted": { "solid": counted[0], "porous": counted[1], "land_cells": counted[2] },
            "open_fraction": { "p01": percentile(0.01), "p10": percentile(0.10), "median": percentile(0.5) },
            "zero_open_texels": open.iter().take_while(|&&o| o == 0).count(),
            "origins_raised": raises.raised,
            "origins_still_inside": raises.still_inside,
            "texels_with_object_top": sky.base.iter().filter(|t| t[3] > 5).count(),
            "level_records": sky.records.len(),
            "level_texels": level_texels,
            "seconds": sky_seconds,
        });
        if products.skyvis {
            let file = write(f4wb::PRODUCT_SKYVIS, "skyvis", &sky.payload())?;
            entry.as_object_mut().unwrap().extend(file.as_object().unwrap().clone());
        }
        report["skyvis"] = entry;

        let decode = |v: u16| skyvis::Z_MIN + skyvis::Z_RANGE * f32::from(v) / 65535.0;
        if products.fog {
            let n = fog_w * fog_h;
            let (mut f_ground, mut f_open, mut f_top) = (vec![0.0f32; n], vec![0.0f32; n], vec![0.0f32; n]);
            for y in 0..fog_h {
                for x in 0..fog_w {
                    let quad = [(2 * x, 2 * y), (2 * x + 1, 2 * y), (2 * x, 2 * y + 1), (2 * x + 1, 2 * y + 1)].map(|(sx, sy)| sy * width + sx);
                    let i = y * fog_w + x;
                    f_ground[i] = quad.iter().map(|&q| decode(sky.ground[q])).fold(f32::INFINITY, f32::min);
                    f_open[i] = quad.iter().map(|&q| f32::from(sky.base[q][0])).sum::<f32>() / (4.0 * 255.0);
                    let a = quad.iter().map(|&q| f32::from(sky.base[q][3])).sum::<f32>() / (4.0 * 255.0);
                    f_top[i] = 256.0 * METRE * a * a;
                }
            }
            let inputs = fog::Inputs {
                width: fog_w,
                height: fog_h,
                ground: f_ground,
                centre: fog_centre,
                wet: fog_wet,
                water: fog_water,
                open: f_open,
                top: f_top,
            };
            let fog_started = Instant::now();
            let (place, surface) = fog::place(&inputs);
            let fog_data = fog::Fog {
                width: fog_w as u32,
                height: fog_h as u32,
                origin,
                z_min: skyvis::Z_MIN,
                z_range: skyvis::Z_RANGE,
                place,
                surface,
                wet_names: wet_names.iter().cloned().collect(),
            };
            let mut entry = write(f4wb::PRODUCT_FOG, "fog", &fog_data.payload())?;
            let channels: Vec<serde_json::Value> = (0..4).map(|c| channel_stats(fog_data.place.iter().map(|t| t[c]))).collect();
            entry["texels"] = serde_json::json!([fog_w, fog_h]);
            entry["channels"] = serde_json::json!({ "r_near_water": channels[0], "g_valley": channels[1], "b_wet": channels[2], "a_dry_cover": channels[3] });
            entry["water_cells"] = water_cells.into();
            entry["water_planes"] = water_planes.into();
            entry["wet_class_ltex"] = serde_json::json!(fog_data.wet_names);
            entry["seconds"] = fog_started.elapsed().as_secs_f64().into();
            report["fog"] = entry;
        }

        if products.solid {
            let seal_started = Instant::now();
            // The seal's floor: a voxel column reads as ground up to the voxel whose top is 0.3 m under the skyvis
            // ground of its texel.
            let ground_top = |vx: i32, vy: i32| {
                let (tx, ty) = ((vx as f32 * VOXEL - origin[0]) / TEXEL, (vy as f32 * VOXEL - origin[1]) / TEXEL);
                if tx < 0.0 || ty < 0.0 || tx >= width as f32 || ty >= height as f32 {
                    return i32::MIN;
                }
                let g = decode(sky.ground[ty as usize * width + tx as usize]);
                ((g - 0.3 * METRE) / VOXEL).floor() as i32 - 1
            };
            let sealed = voxels::seal(&mut solid, ground_top);
            voxel_seconds += seal_started.elapsed().as_secs_f64();
            report["seal_voxels"] = sealed.into();
        }
    }
    if products.porous {
        voxels::clear_solid(&mut porous, &solid);
    }
    for (product, name, bricks, wanted) in
        [(f4wb::PRODUCT_SOLID, "solid", &solid, products.solid), (f4wb::PRODUCT_POROUS, "porous", &porous, products.porous)]
    {
        if !wanted {
            continue;
        }
        let (payload, tiles, bricks_out) = voxels::payload(bricks);
        let mut entry = write(product, name, &payload)?;
        entry["tiles"] = tiles.into();
        entry["bricks"] = bricks_out.into();
        entry["voxels"] = bricks.values().flatten().map(|w| u64::from(w.count_ones())).sum::<u64>().into();
        report[name] = entry;
    }
    report["voxel_seconds"] = voxel_seconds.into();
    if products.refs {
        let provenance_index: HashMap<usize, u16> = contributors.iter().enumerate().map(|(k, &i)| (i, k as u16)).collect();
        let mut entries: Vec<RefEntry> = refs
            .iter()
            .map(|&(plugin, local_id, class, aabb, transform_hash)| RefEntry {
                plugin: provenance_index[&plugin],
                local_id,
                class,
                flags: 1,
                aabb,
                transform_hash,
            })
            .collect();
        entries.sort();
        let mut entry = write(f4wb::PRODUCT_REFS, "refs", &f4wb::refs_payload(&entries))?;
        entry["refs"] = entries.len().into();
        entry["solid"] = entries.iter().filter(|e| e.class == 1).count().into();
        report["refs"] = entry;
    }
    report["seconds"] = started.elapsed().as_secs_f64().into();
    report["model_cache_evictions"] = session.evictions.into();
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_written_product_leaves_no_partial_file() {
        let dir = std::env::temp_dir().join(format!("worldbake-write-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("ext-a.esm-000001@fog.f4wb");
        write_whole(&path, b"old").unwrap();
        write_whole(&path, b"new").unwrap();
        let names: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        assert_eq!(names, ["ext-a.esm-000001@fog.f4wb"]);
        assert_eq!(std::fs::read(&path).unwrap(), b"new");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn refs_hash_ignores_the_swap_tag_and_path_case_and_slashes() {
        let placed = Placed { model: 0, angles: [0.0, 0.0, 1.5708], rotation: [[0.0; 3]; 3], scale: 1.0, position: [70.0, -35.0, 7.0] };
        let bare = transform_hash(&placed, "setdressing/chair01.nif");
        assert_eq!(transform_hash(&placed, r"SetDressing\Chair01.nif [swap 2]"), bare);
        let turned = Placed { angles: [0.0, 0.0, 1.6], ..placed };
        assert_ne!(transform_hash(&turned, "setdressing/chair01.nif"), bare);
    }
}

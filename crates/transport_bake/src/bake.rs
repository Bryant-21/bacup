//! The offline bake end to end: scene -> placement -> GPU capture -> surfel fold -> sector files.

use crate::bvh::Bvh;
use crate::core::{
    BakeConfig, CELL_SIZE, LinkRecord, ProbeLinkAccumulator, ProbeRecord, SurfelCellKey, SurfelGrid, enumerate_probe_columns,
    is_void_probe, orientation_for, sector_coord, sector_file_name, serialize_sector,
};
use crate::gpu::{Basis, Entry, Gpu, KeyLayout, Merge, TILES_PER_PROBE, TileStats, basis, slot_rays};
use crate::scene::{ExteriorBlock, Scene, Session};
use crate::{place, world};
use anyhow::{Result, bail};
use serde_json::{Value, json};
use std::collections::{BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use std::time::Instant;

/// The coverage every probe record of the WhitespringMall01 in-game bake carries (0.5307985..0.5307993): the six
/// views' summed extract solid angle over 4 pi, i.e. the engine's capture FOV. It solves to ~80 degrees.
pub const IN_GAME_COVERAGE: f64 = 0.530_798_9;
/// Near clip, world units. The engine's value during the free-camera bake was not recorded.
pub const DEFAULT_NEAR: f32 = 15.0;

/// Loose asset folders in priority order: the ones given, else the converted mod's `<plugin dir>/data`; the
/// game's own `Data` last.
pub fn default_loose(plugin: &Path, game_data: &Path, mut loose: Vec<PathBuf>) -> Vec<PathBuf> {
    if loose.is_empty() {
        loose.push(plugin.parent().map(PathBuf::from).unwrap_or_default().join("data"));
    }
    loose.push(game_data.to_path_buf());
    loose
}

pub struct Settings {
    pub plugin: PathBuf,
    pub masters_dirs: Vec<PathBuf>,
    pub loose: Vec<PathBuf>,
    pub archive_dirs: Vec<PathBuf>,
    pub tan_h: f32,
    pub near: f32,
    pub render_fallback: bool,
    /// The cell's precombined `_Physics.nif` joins the placement collision.
    pub precombined_physics: bool,
    pub batch: usize,
}

pub struct Options {
    pub settings: Settings,
    pub cell_local_id: u32,
    pub out: PathBuf,
    /// Player position the in-game bake started from (footprint centre and the column rays' seed height).
    pub centre: Option<[f32; 3]>,
}

pub struct AllOptions {
    pub settings: Settings,
    pub out: PathBuf,
    pub summary: PathBuf,
    pub interiors: bool,
    /// (owner plugin, object id) of each worldspace.
    pub exteriors: Vec<(String, u32)>,
    /// Exterior footprint centres must lie in (min x, min y, max x, max y), cell units.
    pub bounds: Option<[i32; 4]>,
    /// Stop after baking this many targets (skipped ones do not count).
    pub limit: Option<usize>,
    /// Only every `stride`-th target (a sample spread over the whole plugin, for timing).
    pub stride: usize,
}

/// The horizontal half-FOV tangent whose six views measure `coverage` of the sphere through the extract's own
/// solid-angle expression. Every in-game probe record carries that coverage (it does not depend on the scene),
/// so it fingerprints the FOV the engine rendered the bake with.
pub fn tan_h_for_coverage(coverage: f64) -> f32 {
    let measure = |tan_h: f32| {
        let rays = slot_rays(tan_h, tan_h * crate::gpu::SOURCE[1] as f32 / crate::gpu::SOURCE[0] as f32);
        6.0 * rays.solid_angle.iter().map(|&s| f64::from(s)).sum::<f64>() / (4.0 * std::f64::consts::PI)
    };
    let (mut lo, mut hi) = (0.05f32, 20.0f32);
    for _ in 0..60 {
        let mid = 0.5 * (lo + hi);
        if measure(mid) < coverage { lo = mid } else { hi = mid }
    }
    0.5 * (lo + hi)
}

/// Surfel cell keys (x, y min/max) that can resolve into the exterior block's own 3x3 sectors, with a one-cell
/// margin; the rest are never written (`own_sectors`), so they are not folded.
fn own_key_range((cx, cy): (i32, i32), cell_size: f32) -> [i32; 4] {
    let lo = |c: i32| crate::core::floor_div((c - 1) as f32 * CELL_SIZE, cell_size) - 1;
    let hi = |c: i32| crate::core::floor_div((c + 2) as f32 * CELL_SIZE, cell_size) + 1;
    [lo(cx), lo(cy), hi(cx), hi(cy)]
}

/// The GPU tables' key layouts for a scene: cells within the geometry's bounds (plus a margin), and for an exterior
/// block only the surfel cells it keeps. Cells outside fold on the CPU.
fn merge_layout(bounds: ([f32; 3], [f32; 3]), keep: Option<[i32; 4]>, cell_size: f32) -> Merge {
    const LIMIT: i32 = 60_000;
    let cell = |v: f32, pad: i32| (crate::core::floor_div(v, cell_size) + pad).clamp(-LIMIT, LIMIT);
    let lo: [i32; 3] = std::array::from_fn(|a| cell(bounds.0[a], -2));
    let hi: [i32; 3] = std::array::from_fn(|a| cell(bounds.1[a], 2));
    let (grid_lo, grid_hi) = match keep {
        Some([x0, y0, x1, y1]) => ([x0, y0, lo[2]], [x1, y1, hi[2]]),
        None => (lo, hi),
    };
    Merge { links: KeyLayout::new(lo, hi, 31), grid: KeyLayout::new(grid_lo, grid_hi, 28), keep }
}

fn fold_residual_grid(grid: &mut SurfelGrid, tiles: &[TileStats], entries: &[Entry], cell_size: f32) {
    for tile in tiles {
        for e in entries[tile.base as usize..(tile.base + tile.count) as usize].iter().filter(|e| e.normal[3] as u32 & 1 != 0) {
            let key = SurfelCellKey { x: e.key[0], y: e.key[1], z: e.key[2], facing: e.key[3] };
            let samples = f64::from(e.samples);
            let origin = [key.x, key.y, key.z].map(|k| f64::from(k as f32 * cell_size));
            grid.add_cell(
                key,
                e.samples,
                std::array::from_fn(|c| origin[c] * samples + f64::from(e.position[c])),
                std::array::from_fn(|c| f64::from(e.normal[c])),
                e.albedo.map(|a| f64::from(a) / 255.0),
            );
        }
    }
}

/// One probe's tiles into its link accumulator: the octant sums and the link halves of runs its GPU table could
/// not hold.
fn fold_probe_links(acc: &mut ProbeLinkAccumulator, tiles: &[TileStats], entries: &[Entry]) {
    for tile in tiles {
        for (o, [sky, surfel, distance, distance_sq]) in tile.octant.iter().enumerate() {
            acc.add_octant(o, f64::from(*sky), f64::from(*surfel), f64::from(*distance), f64::from(*distance_sq));
        }
        for e in entries[tile.base as usize..(tile.base + tile.count) as usize].iter().filter(|e| e.normal[3] as u32 & 2 != 0) {
            let key = SurfelCellKey { x: e.key[0], y: e.key[1], z: e.key[2], facing: e.key[3] };
            acc.add_cell(key, f64::from(e.link[0]), [1, 2, 3].map(|c| f64::from(e.link[c])));
        }
    }
}

/// A probe's fold: its record (`None`: no cells, void, or no links) and links (offsets from 0).
struct ProbeFold {
    record: Option<ProbeRecord>,
    links: Vec<LinkRecord>,
    void: bool,
}

struct Phases(serde_json::Map<String, Value>, Instant);

impl Phases {
    fn new() -> Self {
        Self(serde_json::Map::new(), Instant::now())
    }

    fn lap(&mut self, name: &str) {
        self.0.insert(name.to_string(), json!(self.1.elapsed().as_secs_f64() * 1000.0));
        self.1 = Instant::now();
    }
}

struct Prepared {
    world: world::World,
    centre: [f32; 3],
    columns: usize,
    probes: Vec<place::ProbePoint>,
    placement: place::PlacementStats,
}

/// `centre` is the footprint centre and the column seed height (`None`: the geometry's centre).
fn prepare(sources: &[PathBuf], scene: &Scene, settings: &Settings, centre: Option<[f32; 3]>, phases: &mut Phases) -> Result<Prepared> {
    let cfg = BakeConfig::default();
    let world = world::build(scene, sources, settings.render_fallback, settings.precombined_physics);
    phases.lap("build_world_ms");
    eprintln!(
        "[transport-bake] {} {}: {} refs, {} models, {} triangles, {} textures ({} missing), {} collision triangles \
         ({} refs with collision, {} render fallback, {} neither), winding agrees with normals on {:.1} %",
        scene.tag,
        scene.label,
        scene.placed.len(),
        scene.models.len(),
        world.indices.len() / 3,
        world.layers.len() - 1,
        world.missing_textures.len(),
        world.collision.len(),
        world.refs_with_collision,
        world.refs_render_fallback,
        world.refs_without_geometry,
        world.ccw_agreement * 100.0
    );
    if world.indices.is_empty() || world.collision.is_empty() {
        bail!("no render or collision geometry");
    }

    let bvh = Bvh::new(world.collision.clone());
    let centre = centre.unwrap_or_else(|| {
        let (lo, hi) = world.bounds;
        std::array::from_fn(|a| 0.5 * (lo[a] + hi[a]))
    });
    let (columns, truncated) = enumerate_probe_columns(centre[0], centre[1], &cfg);
    let navmesh = place::NavmeshFloorIndex::new(scene.navmesh.clone());
    let (probes, placement) = place::place(&columns, centre[2], &cfg, &bvh, Some(&navmesh));
    phases.lap("placement_ms");
    eprintln!(
        "[transport-bake] placement: {} probes from {} columns{} ({} first-hit, {} interior-level, {} wall); {} rays, {} navmesh \n         triangles, {} column surfaces not walkable",
        probes.len(),
        columns.len(),
        if truncated { " (TRUNCATED)" } else { "" },
        placement.first_hit,
        placement.interior,
        placement.wall,
        placement.rays,
        placement.navmesh_triangles,
        placement.not_walkable
    );
    Ok(Prepared { world, centre, columns: columns.len(), probes, placement })
}

/// Captures and writes one prepared target. With `own_sectors`, only the 3x3 sectors around that cell are
/// written, so neighbouring exterior blocks never overwrite each other's files.
fn bake_prepared(
    gpu: &mut Gpu,
    scene: &Scene,
    prepared: Prepared,
    settings: &Settings,
    own_sectors: Option<(i32, i32)>,
    out: &Path,
    phases: &mut Phases,
) -> Result<Value> {
    let cfg = BakeConfig::default();
    let Prepared { world, centre, columns, probes, placement } = prepared;
    let gpu_scene = gpu.upload(&world)?;
    phases.lap("gpu_upload_ms");
    let bases: [Basis; 6] = std::array::from_fn(|o| {
        let (yaw, pitch) = orientation_for(o as u32, cfg.orientations);
        basis(yaw, pitch)
    });
    let mut grid = SurfelGrid::new(cfg.surfel_cell_size);
    let merge = merge_layout(world.bounds, own_sectors.map(|centre| own_key_range(centre, cfg.surfel_cell_size)), cfg.surfel_cell_size);
    let mut records: Vec<ProbeRecord> = Vec::new();
    let mut links = Vec::new();
    let positions: Vec<[f32; 3]> = probes.iter().map(|p| p.position).collect();
    let (mut fold_ns, mut sky_samples, mut dropped_void, mut accepted, mut rejected, mut residual) = (0u128, 0u64, 0u32, 0u64, 0u64, 0usize);
    let interior = scene.tag.starts_with("int-");
    let capture_started = Instant::now();
    let grid_cells = gpu.capture(&gpu_scene, &positions, &bases, &merge, |first, tiles, entries, cells| {
        let t = Instant::now();
        for tile in tiles {
            accepted += u64::from(tile.accepted);
            rejected += u64::from(tile.rejected);
            sky_samples += u64::from(tile.sky);
        }
        residual += entries.len();
        fold_residual_grid(&mut grid, tiles, entries, cfg.surfel_cell_size);
        // On this thread, not the rayon pool: the loading thread's model decodes hold the pool for seconds at a time.
        let folds: Vec<ProbeFold> = tiles
            .chunks(TILES_PER_PROBE)
            .zip(cells)
            .enumerate()
            .map(|(i, (probe_tiles, probe_cells))| {
                let p = first + i;
                let mut acc = ProbeLinkAccumulator::new(positions[p], cfg.surfel_cell_size);
                fold_probe_links(&mut acc, probe_tiles, entries);
                let mut fold = ProbeFold { record: None, links: Vec::new(), void: false };
                if acc.cell_count() + probe_cells.len() == 0 {
                    return fold;
                }
                if is_void_probe(acc.sky_share(), interior, cfg.void_probe_max_sky) {
                    fold.void = true;
                    return fold;
                }
                let gpu_cells = probe_cells
                    .iter()
                    .map(|c| {
                        let ([x, y, z], _) = merge.links.unpack(c.key);
                        (SurfelCellKey { x, y, z, facing: 0 }, c.weight(), c.direction())
                    })
                    .collect();
                let mut record = acc.emit_with(gpu_cells, cfg.max_links_per_probe, &mut fold.links);
                if record.link_count > 0 {
                    record.placement_class = probes[p].class;
                    record.placement_level = probes[p].level;
                    fold.record = Some(record);
                }
                fold
            })
            .collect();
        for fold in folds {
            dropped_void += u32::from(fold.void);
            if let Some(mut record) = fold.record {
                record.link_offset = links.len() as u32;
                links.extend_from_slice(&fold.links);
                records.push(record);
            }
        }
        fold_ns += t.elapsed().as_nanos();
    })?;
    drop(gpu_scene);
    for c in &grid_cells {
        let ([x, y, z], facing) = merge.grid.unpack(c.key);
        let samples = f64::from(c.samples);
        let origin = [x, y, z].map(|k| f64::from(k as f32 * cfg.surfel_cell_size));
        let position = c.position();
        grid.add_cell(
            SurfelCellKey { x, y, z, facing: facing as i32 },
            c.samples,
            std::array::from_fn(|a| origin[a] * samples + position[a]),
            c.normal(),
            c.albedo_bytes().map(|b| b / 255.0),
        );
    }
    let capture_ms = capture_started.elapsed().as_secs_f64() * 1000.0;
    phases.lap("capture_ms");

    let surfels = grid.snapshot();
    let mut sectors: BTreeSet<(i32, i32)> = BTreeSet::new();
    sectors.extend(surfels.iter().map(|(_, s)| (sector_coord(s.position[0]), sector_coord(s.position[1]))));
    sectors.extend(records.iter().map(|r| (sector_coord(r.position[0]), sector_coord(r.position[1]))));
    if let Some((cx, cy)) = own_sectors {
        sectors.retain(|&(x, y)| (x - cx).abs() <= 1 && (y - cy).abs() <= 1);
    }
    if !records.is_empty() {
        std::fs::create_dir_all(out)?;
    }
    let mut files = Vec::new();
    for &(x, y) in sectors.iter().filter(|_| !records.is_empty()) {
        let bytes = serialize_sector(x, y, cfg.surfel_cell_size, &surfels, &records, &links);
        let path = out.join(sector_file_name(&scene.tag, x, y));
        std::fs::write(&path, &bytes)?;
        files.push(json!({"file": path.file_name().map(|n| n.to_string_lossy().into_owned()), "bytes": bytes.len()}));
    }
    phases.lap("io_ms");

    let coverage: f64 = records.iter().map(|r| f64::from(r.coverage)).sum::<f64>() / records.len().max(1) as f64;
    Ok(json!({
        "space_tag": scene.tag,
        "label": scene.label,
        "centre": centre,
        "gpu": gpu.adapter,
        "tan_h": settings.tan_h,
        "hfov_deg": 2.0 * settings.tan_h.atan().to_degrees(),
        "near": settings.near,
        "refs": scene.placed.len(),
        "refs_skipped": scene.skipped,
        "models": scene.models.len(),
        "material_swapped_refs": scene.swapped_refs,
        "material_swap_color_remaps_ignored": scene.swap_color_remaps,
        "models_without_shapes": scene
            .models
            .iter()
            .zip(&scene.model_names)
            .filter(|(m, _)| m.shapes.is_empty())
            .map(|(m, name)| json!({
                "model": name,
                "refs": scene.placed.iter().filter(|p| scene.model_names[p.model] == *name).count(),
                "collision_triangles": m.collision.len(),
            }))
            .collect::<Vec<_>>(),
        "triangles": world.indices.len() / 3,
        "two_sided_triangles": (world.indices.len() - world.two_sided_start as usize) / 3,
        "textures": world.layers.len() - 1,
        "missing_textures": world.missing_textures,
        "collision_triangles": world.collision.len(),
        "refs_with_collision": world.refs_with_collision,
        "refs_render_fallback": world.refs_render_fallback,
        "refs_without_geometry": world.refs_without_geometry,
        "navmesh_triangles": scene.navmesh.len(),
        "precombined_physics_triangles": scene.precombined_physics.len(),
        "winding_agreement": world.ccw_agreement,
        "placement": placement,
        "columns": columns,
        "probes_placed": probes.len(),
        "probe_records": records.len(),
        "probes_dropped_void": dropped_void,
        "surfels": surfels.len(),
        "samples_accepted": accepted,
        "samples_rejected": rejected,
        "sky_samples": sky_samples,
        "links": links.len(),
        "mean_coverage": coverage,
        "sectors": files,
        "capture_ms_per_probe": capture_ms / probes.len().max(1) as f64,
        "fold_ms": fold_ns as f64 / 1e6,
        "residual_runs": residual,
        "threads": rayon::current_num_threads(),
    }))
}

pub struct Worldspace {
    pub plugin: String,
    pub object_id: u32,
    pub editor_id: String,
}

pub fn plugin_worldspaces(plugin: &Path) -> Result<Vec<Worldspace>> {
    let plugin = previs_native::plugin::Plugin::open(plugin)?;
    let mut worlds: Vec<Worldspace> = plugin
        .world_cells
        .iter()
        .filter(|&(&world, cells)| world >> 24 == plugin.self_index() && !cells.is_empty())
        .map(|(&world, _)| Worldspace {
            plugin: plugin.name.clone(),
            object_id: world & 0x00FF_FFFF,
            editor_id: plugin
                .record(world)
                .and_then(|r| Some(previs_native::plugin::zstring(plugin.subrecords_at(&r).ok()?.first(b"EDID")?)))
                .unwrap_or_default(),
        })
        .collect();
    worlds.sort_unstable_by_key(|w| w.object_id);
    Ok(worlds)
}

fn open_session(settings: &Settings) -> Result<Session> {
    Session::open(&settings.plugin, &settings.masters_dirs, &settings.loose, &settings.archive_dirs)
}

pub fn run(options: &Options) -> Result<Value> {
    let started = Instant::now();
    let mut phases = Phases::new();
    let mut session = open_session(&options.settings)?;
    phases.lap("open_ms");
    let scene = session.interior(options.cell_local_id)?;
    phases.lap("load_scene_ms");
    let mut gpu = Gpu::new(options.settings.tan_h, options.settings.near, options.settings.batch)?;
    phases.lap("gpu_setup_ms");
    let prepared = prepare(&session.sources, &scene, &options.settings, options.centre, &mut phases)?;
    let mut report = bake_prepared(&mut gpu, &scene, prepared, &options.settings, None, &options.out, &mut phases)?;
    report["phases_ms"] = Value::Object(phases.0);
    report["wall_ms"] = json!(started.elapsed().as_secs_f64() * 1000.0);
    std::fs::create_dir_all(&options.out)?;
    std::fs::write(options.out.join("bake_report.json"), serde_json::to_string_pretty(&report)?)?;
    Ok(report)
}

enum Target {
    Interior(u32),
    Exterior(ExteriorBlock),
}

/// One target as the loading thread hands it to the GPU thread: `work` is `None` when its files already exist.
struct Job {
    index: usize,
    tag: String,
    name: String,
    work: Option<(Result<(Scene, Prepared, Option<(i32, i32)>)>, Phases, f64)>,
    evictions: u32,
}

/// Bakes every target, skipping the ones whose sector files already exist, and keeps the summary current.
/// `progress(done, total, current)` returning false stops the run (the summary is left `complete: false`).
pub fn run_all(options: &AllOptions, progress: &mut dyn FnMut(usize, usize, &str) -> bool) -> Result<Value> {
    let started = Instant::now();
    let mut session = open_session(&options.settings)?;
    let open_ms = started.elapsed().as_secs_f64() * 1000.0;
    let mut gpu = Gpu::new(options.settings.tan_h, options.settings.near, options.settings.batch)?;
    std::fs::create_dir_all(&options.out)?;
    let existing: HashSet<String> = std::fs::read_dir(&options.out)?
        .flatten()
        .filter_map(|e| e.file_name().to_str().map(str::to_ascii_lowercase))
        .collect();
    let existing_tags: HashSet<&str> = existing.iter().filter_map(|n| n.split_once('@').map(|(t, _)| t)).collect();

    let mut targets = Vec::new();
    if options.interiors {
        targets.extend(session.interior_cells().into_iter().map(Target::Interior));
    }
    for (owner, id) in &options.exteriors {
        let centres: BTreeSet<(i32, i32)> = session
            .exterior_cells(owner, *id)
            .into_iter()
            .map(|(x, y)| (3 * x.div_euclid(3) + 1, 3 * y.div_euclid(3) + 1))
            .filter(|&(x, y)| options.bounds.is_none_or(|[x0, y0, x1, y1]| (x0..=x1).contains(&x) && (y0..=y1).contains(&y)))
            .collect();
        targets.extend(
            centres.into_iter().map(|centre| Target::Exterior(ExteriorBlock { world_owner: owner.clone(), world_id: *id, centre })),
        );
    }

    let total = targets.len();
    let adapter = gpu.adapter.clone();
    let mut entries: Vec<Value> = Vec::new();
    let mut baked = 0usize;
    let summary_path = &options.summary;
    let write_summary = |entries: &[Value], done: bool, evictions: u32| -> Result<Value> {
        let count = |status: &str| entries.iter().filter(|e| e["status"] == status).count();
        let summary = json!({
            "plugin": options.settings.plugin,
            "targets": total,
            "processed": entries.len(),
            "baked": count("baked"),
            "skipped_existing": count("existing"),
            "no_geometry": count("no geometry"),
            "failed": count("failed"),
            "complete": done,
            "open_ms": open_ms,
            "wall_ms": started.elapsed().as_secs_f64() * 1000.0,
            "model_cache_evictions": evictions,
            "gpu": adapter,
            "entries": entries,
        });
        if let Some(parent) = summary_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(summary_path, serde_json::to_string_pretty(&summary)?)?;
        Ok(summary)
    };
    // Target N+1 loads, builds and places on this thread while the GPU captures target N; the rendezvous channel
    // keeps at most one prepared target waiting.
    let (sender, receiver) = std::sync::mpsc::sync_channel::<Job>(0);
    std::thread::scope(|scope| {
        let session = &mut session;
        let (existing, existing_tags) = (&existing, &existing_tags);
        scope.spawn(move || {
            for (index, target) in targets.into_iter().enumerate().step_by(options.stride.max(1)) {
                let (tag, name, done) = match &target {
                    Target::Interior(id) => {
                        let tag = crate::core::bake_space_tag(true, &session.order.target().name, *id);
                        let done = existing_tags.contains(tag.as_str());
                        (tag, format!("{id:06X}"), done)
                    }
                    Target::Exterior(block) => {
                        let tag = crate::core::bake_space_tag(false, &block.world_owner, block.world_id);
                        let (cx, cy) = block.centre;
                        let done = (-1..=1).any(|dx| (-1..=1).any(|dy| existing.contains(&sector_file_name(&tag, cx + dx, cy + dy))));
                        (tag, format!("{cx},{cy}"), done)
                    }
                };
                let work = (!done).then(|| {
                    let t = Instant::now();
                    let mut phases = Phases::new();
                    let result = (|| {
                        let (scene, centre, own) = match &target {
                            Target::Interior(id) => (session.interior(*id)?, None, None),
                            Target::Exterior(block) => {
                                let scene = session.exterior(block)?;
                                let (cx, cy) = block.centre;
                                let centre =
                                    scene.terrain_top.map(|z| [(cx as f32 + 0.5) * CELL_SIZE, (cy as f32 + 0.5) * CELL_SIZE, z]);
                                (scene, centre, Some(block.centre))
                            }
                        };
                        phases.lap("load_scene_ms");
                        let prepared = prepare(&session.sources, &scene, &options.settings, centre, &mut phases)?;
                        Ok((scene, prepared, own))
                    })();
                    (result, phases, t.elapsed().as_secs_f64() * 1000.0)
                });
                if sender.send(Job { index, tag, name, work, evictions: session.evictions }).is_err() {
                    return;
                }
            }
        });

        let mut evictions = 0;
        for Job { index, tag, name, work, evictions: e } in receiver.iter() {
            evictions = e;
            if options.limit.is_some_and(|limit| baked >= limit) {
                break;
            }
            let Some((prepared, mut phases, prepare_ms)) = work else {
                entries.push(json!({"tag": tag, "target": name, "status": "existing"}));
                if !progress(index + 1, total, &format!("{tag} {name} existing")) {
                    return write_summary(&entries, false, evictions);
                }
                continue;
            };
            let t = Instant::now();
            phases.1 = t;
            let result = prepared.and_then(|(scene, prepared, own)| {
                bake_prepared(&mut gpu, &scene, prepared, &options.settings, own, &options.out, &mut phases)
            });
            let ms = prepare_ms + t.elapsed().as_secs_f64() * 1000.0;
            let entry = match result {
                Ok(report) => {
                    baked += 1;
                    json!({
                        "tag": tag,
                        "target": name,
                        "status": "baked",
                        "label": report["label"],
                        "refs": report["refs"],
                        "triangles": report["triangles"],
                        "probes": report["probe_records"],
                        "surfels": report["surfels"],
                        "links": report["links"],
                        "files": report["sectors"].as_array().map_or(0, Vec::len),
                        "capture_ms_per_probe": report["capture_ms_per_probe"],
                        "fold_ms": report["fold_ms"],
                        "phases_ms": phases.0,
                        "ms": ms,
                    })
                }
                Err(error) => {
                    let message = format!("{error:#}");
                    let status = if message.contains("places no model") || message.contains("no render or collision geometry") {
                        "no geometry"
                    } else {
                        "failed"
                    };
                    json!({"tag": tag, "target": name, "status": status, "error": message, "ms": ms})
                }
            };
            let current = format!("{tag} {name} {}", entry["status"].as_str().unwrap_or_default());
            entries.push(entry);
            write_summary(&entries, false, evictions)?;
            if !progress(index + 1, total, &current) {
                return write_summary(&entries, false, evictions);
            }
        }
        write_summary(&entries, true, evictions)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::Vec3;

    #[test]
    fn the_coverage_fingerprint_inverts() {
        let tan_h = (40f32).to_radians().tan();
        let rays = slot_rays(tan_h, tan_h * 288.0 / 512.0);
        let coverage = 6.0 * rays.solid_angle.iter().map(|&s| f64::from(s)).sum::<f64>() / (4.0 * std::f64::consts::PI);
        assert!((tan_h_for_coverage(coverage) - tan_h).abs() < 1e-4);
    }

    #[test]
    fn the_view_basis_follows_the_engine_heading() {
        let b = basis(std::f32::consts::FRAC_PI_2, 0.0);
        assert!((b.forward - Vec3::X).length() < 1e-6);
        let down = basis(0.0, std::f32::consts::FRAC_PI_2 * 0.95);
        assert!(down.forward.z < -0.99 && down.up.y > 0.0);
    }
}

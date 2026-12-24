use std::fs;
use std::path::{Path, PathBuf};

use glam::Vec3;
use lodgen_native::objects::fo76_bto::collect_tree_billboard_species;
use lodgen_native::progress::Progress;
use lodgen_native::settings::LodSettings;
use mk_core::py_json::dumps_indent2_sorted;
use renderer::{AssetContext, GameId, Gpu, LightingSetup, OrbitCamera, RenderError, SceneRenderer, TextureCache};
use renderer::{load_nif_to_scene, read_rgba};
use serde_json::{Value, json};

/// The renderer clears to a fixed background, so coverage is keyed against it. Matches `frame::BACKGROUND` as 8-bit.
const BACKGROUND_KEY: [u8; 3] = [46, 46, 51];
const BACKGROUND_KEY_TOLERANCE: u8 = 8;
const ATLAS_PADDING: i64 = 2;
const DEFAULT_TILE_SIZE: u32 = 256;

#[derive(Debug)]
pub enum BillboardError {
    /// No GPU adapter or device: the caller warns and carries on.
    Unavailable(String),
    Failed(String),
}

impl std::fmt::Display for BillboardError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            BillboardError::Unavailable(m) | BillboardError::Failed(m) => f.write_str(m),
        }
    }
}

fn failed(message: impl Into<String>) -> BillboardError {
    BillboardError::Failed(message.into())
}

#[derive(Clone, Debug)]
pub struct BillboardTile {
    pub model: String,
    pub index: i32,
    pub width: f64,
    pub height: f64,
    pub shift_z: f64,
    pub tile_w: u32,
    pub tile_h: u32,
    pub rgba: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ManifestEntry {
    pub model: String,
    pub index: i32,
    pub width: f64,
    pub height: f64,
    pub shift_z: f64,
    pub uv_min_x: f64,
    pub uv_max_x: f64,
    pub uv_min_y: f64,
    pub uv_max_y: f64,
}

impl ManifestEntry {
    fn to_value(&self) -> Value {
        json!({
            "model": self.model, "index": self.index, "width": self.width, "height": self.height,
            "shift_z": self.shift_z, "uv_min_x": self.uv_min_x, "uv_max_x": self.uv_max_x,
            "uv_min_y": self.uv_min_y, "uv_max_y": self.uv_max_y,
        })
    }
}

pub struct PackedAtlas {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

// Guillotine packer, after wbLOD.pas TwbBinPacker.

struct BinNode {
    x: i64,
    y: i64,
    w: i64,
    h: i64,
    used: bool,
    right: Option<usize>,
    down: Option<usize>,
}

fn find_node(nodes: &[BinNode], at: usize, w: i64, h: i64) -> Option<usize> {
    let node = &nodes[at];
    if node.used {
        let found = node.right.and_then(|r| find_node(nodes, r, w, h));
        found.or_else(|| node.down.and_then(|d| find_node(nodes, d, w, h)))
    } else if w <= node.w && h <= node.h {
        Some(at)
    } else {
        None
    }
}

fn split_node(nodes: &mut Vec<BinNode>, at: usize, w: i64, h: i64) {
    let (x, y, nw, nh) = (nodes[at].x, nodes[at].y, nodes[at].w, nodes[at].h);
    nodes.push(BinNode { x, y: y + h + ATLAS_PADDING, w: nw, h: nh - h - ATLAS_PADDING, used: false, right: None, down: None });
    let down = nodes.len() - 1;
    nodes.push(BinNode { x: x + w + ATLAS_PADDING, y, w: nw - w - ATLAS_PADDING, h, used: false, right: None, down: None });
    let right = nodes.len() - 1;
    let node = &mut nodes[at];
    node.used = true;
    node.down = Some(down);
    node.right = Some(right);
}

struct Block {
    w: i64,
    h: i64,
    x: i64,
    y: i64,
    fit: bool,
    crc: u32,
    tile: usize,
}

/// Places blocks longest side first; `false` when any did not fit.
fn guillotine_fit(blocks: &mut [Block], atlas_w: i64, atlas_h: i64) -> bool {
    blocks.sort_by_key(|b| std::cmp::Reverse(b.w.max(b.h)));
    let mut nodes = vec![BinNode { x: 0, y: 0, w: atlas_w, h: atlas_h, used: false, right: None, down: None }];
    let mut all_fit = true;
    for block in blocks.iter_mut() {
        match find_node(&nodes, 0, block.w, block.h) {
            Some(at) => {
                split_node(&mut nodes, at, block.w, block.h);
                block.x = nodes[at].x;
                block.y = nodes[at].y;
                block.fit = true;
            }
            None => all_fit = false,
        }
    }
    all_fit
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = flate2::Crc::new();
    crc.update(bytes);
    crc.sum()
}

/// CRC-dedup, then guillotine-pack growing from 512 until everything fits (`BuildAtlas`).
pub fn pack_billboards(tiles: &[BillboardTile], max_atlas_size: u32) -> Result<(PackedAtlas, Vec<ManifestEntry>), String> {
    let mut blocks: Vec<Block> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for (i, tile) in tiles.iter().enumerate() {
        let crc = crc32(&tile.rgba);
        if seen.insert(crc) {
            blocks.push(Block { w: i64::from(tile.tile_w), h: i64::from(tile.tile_h), x: 0, y: 0, fit: false, crc, tile: i });
        }
    }
    if blocks.is_empty() {
        return Err("no tiles to pack".to_owned());
    }
    let mut atlas_w = i64::from(max_atlas_size.min(512));
    let mut atlas_h = atlas_w;
    loop {
        for block in &mut blocks {
            (block.x, block.y, block.fit) = (0, 0, false);
        }
        if guillotine_fit(&mut blocks, atlas_w, atlas_h) {
            break;
        }
        if atlas_w <= atlas_h {
            atlas_w *= 2;
        } else {
            atlas_h *= 2;
        }
        if atlas_w > i64::from(max_atlas_size) || atlas_h > i64::from(max_atlas_size) {
            return Err(format!(
                "Can't fit billboards on atlas, not enough space (max_atlas_size={max_atlas_size}, need {atlas_w}\u{d7}{atlas_h})"
            ));
        }
    }

    let mut rgba = vec![0u8; (atlas_w * atlas_h * 4) as usize];
    for block in blocks.iter().filter(|b| b.fit) {
        let tile = &tiles[block.tile];
        let row_bytes = (block.w * 4) as usize;
        for row in 0..block.h {
            let src = row as usize * row_bytes;
            let dst = (((block.y + row) * atlas_w + block.x) * 4) as usize;
            rgba[dst..dst + row_bytes].copy_from_slice(&tile.rgba[src..src + row_bytes]);
        }
    }

    let entries = tiles
        .iter()
        .map(|tile| {
            let block = blocks.iter().find(|b| b.crc == crc32(&tile.rgba)).expect("every tile has a block");
            ManifestEntry {
                model: tile.model.clone(),
                index: tile.index,
                width: tile.width,
                height: tile.height,
                shift_z: tile.shift_z,
                uv_min_x: block.x as f64 / atlas_w as f64,
                uv_max_x: (block.x + block.w) as f64 / atlas_w as f64,
                uv_min_y: block.y as f64 / atlas_h as f64,
                uv_max_y: (block.y + block.h) as f64 / atlas_h as f64,
            }
        })
        .collect();
    Ok((PackedAtlas { width: atlas_w as u32, height: atlas_h as u32, rgba }, entries))
}

/// The manifest file text, entries sorted by `index`, keys sorted, with CRLF line ends.
pub fn manifest_text(atlas_rel: &str, atlas_n_rel: &str, atlas_w: u32, atlas_h: u32, entries: &[ManifestEntry]) -> String {
    let mut sorted: Vec<&ManifestEntry> = entries.iter().collect();
    sorted.sort_by_key(|e| e.index);
    dumps_indent2_sorted(&json!({
        "atlas": atlas_rel,
        "atlas_normal": atlas_n_rel,
        "atlas_w": atlas_w,
        "atlas_h": atlas_h,
        "entries": sorted.iter().map(|e| e.to_value()).collect::<Vec<_>>(),
    }))
    .replace('\n', "\r\n")
}

pub fn write_manifest(
    out_dir: &Path,
    world: &str,
    atlas_rel: &str,
    atlas_n_rel: &str,
    atlas_w: u32,
    atlas_h: u32,
    entries: &[ManifestEntry],
) -> Result<PathBuf, BillboardError> {
    fs::create_dir_all(out_dir).map_err(|e| failed(format!("{}: {e}", out_dir.display())))?;
    let path = out_dir.join(format!("{world}_billboard_manifest.json"));
    fs::write(&path, manifest_text(atlas_rel, atlas_n_rel, atlas_w, atlas_h, entries))
        .map_err(|e| failed(format!("{}: {e}", path.display())))?;
    Ok(path)
}


fn coverage_alpha(rgba: &mut [u8]) {
    for px in rgba.chunks_exact_mut(4) {
        let is_background = px[..3].iter().zip(BACKGROUND_KEY).all(|(&c, key)| c.abs_diff(key) <= BACKGROUND_KEY_TOLERANCE);
        if is_background {
            px.copy_from_slice(&[255, 0, 255, 0]);
        } else {
            px[3] = 255;
        }
    }
}

fn apply_brightness(rgba: &mut [u8], brightness: f32) {
    if brightness == 1.0 {
        return;
    }
    for px in rgba.chunks_exact_mut(4) {
        for c in &mut px[..3] {
            *c = (f32::from(*c) * brightness).clamp(0.0, 255.0) as u8;
        }
    }
}

type Bounds = ([f64; 3], [f64; 3]);

pub(crate) fn scene_bounds(node: &renderer::SceneNode, lo: &mut Vec3, hi: &mut Vec3) {
    if !node.visible {
        return;
    }
    if !node.meshes.is_empty() && node.bound_radius > 0.0 {
        *lo = lo.min(node.bound_center - Vec3::splat(node.bound_radius));
        *hi = hi.max(node.bound_center + Vec3::splat(node.bound_radius));
    }
    for child in &node.children {
        scene_bounds(child, lo, hi);
    }
}

fn render_error(err: RenderError) -> BillboardError {
    match err {
        RenderError::NoAdapter | RenderError::Device(_) => BillboardError::Unavailable(err.to_string()),
        other => failed(other.to_string()),
    }
}

/// One tree through a front-facing, narrow-FOV (about orthographic) camera framed on its bounds.
/// Returns the RGBA tile (coverage alpha, brightness applied) and the scene bounds.
pub fn render_species_tile(
    gpu: &Gpu,
    model_path: &Path,
    data_dirs: &[PathBuf],
    size: u32,
    brightness: f32,
) -> Result<(Vec<u8>, Bounds), BillboardError> {
    let assets = AssetContext { texture_dirs: data_dirs.to_vec(), archives: Vec::new(), game: GameId::Fo4 };
    let root = load_nif_to_scene(gpu, &mut TextureCache::default(), model_path, &assets).map_err(render_error)?;

    let (mut lo, mut hi) = (Vec3::splat(1e30), Vec3::splat(-1e30));
    scene_bounds(&root, &mut lo, &mut hi);
    let (center, radius, bounds) = if lo.x > hi.x {
        (Vec3::ZERO, 1.0, ([-0.5, -0.5, 0.0], [0.5, 0.5, 1.0]))
    } else {
        let widen = |v: Vec3| [f64::from(v.x), f64::from(v.y), f64::from(v.z)];
        ((lo + hi) * 0.5, ((hi - lo).length() * 0.5).max(1e-3), (widen(lo), widen(hi)))
    };

    let mut camera = OrbitCamera::default();
    camera.set_front();
    camera.frame_on_bounds(center, radius);
    camera.fov = 5.0;
    camera.distance = radius / (camera.fov.to_radians() * 0.5).tan().max(1e-6);
    camera.near = (camera.distance - radius * 2.0).max(0.01);
    camera.far = camera.distance + radius * 2.0;

    let mut scene = SceneRenderer::new(gpu);
    scene.ensure_game_backend(gpu, assets.game);
    scene.update_default_env(gpu, &assets);
    scene.ensure_fbo(gpu, size, size);
    scene.scene_root = Some(root);
    scene.try_render(gpu, &camera, &LightingSetup::default()).map_err(render_error)?;
    let texture = scene.color_texture().ok_or_else(|| failed("billboard render produced no target"))?;
    let mut rgba = read_rgba(gpu, texture).map_err(render_error)?.into_raw();
    coverage_alpha(&mut rgba);
    apply_brightness(&mut rgba, brightness);
    Ok((rgba, bounds))
}


#[derive(Clone, Debug)]
pub struct Species {
    pub model: String,
    pub render_model: Option<String>,
    pub index: i32,
    pub width: f64,
    pub height: f64,
    pub shift_z: Option<f64>,
}

fn species_dimensions(species: &Species, bounds: &Bounds) -> (f64, f64, f64) {
    let (min, max) = bounds;
    let derived_width = (max[0] - min[0]).max(max[1] - min[1]).max(1.0);
    let derived_height = (max[2] - min[2]).max(1.0);
    let pick = |given: f64, derived: f64| if given > 0.0 { given } else { derived };
    (pick(species.width, derived_width), pick(species.height, derived_height), species.shift_z.unwrap_or(min[2]))
}

pub fn billboard_atlas_rel_path(world: &str) -> String {
    format!("Textures/Terrain/LODGen/{world}/{world}TreeLod.dds")
}

pub fn billboard_outputs(out_dir: &Path, world: &str, manifest: &Path) -> Vec<PathBuf> {
    let atlas = out_dir.join(billboard_atlas_rel_path(world));
    let atlas_n = atlas.with_file_name(format!("{world}TreeLod_n.dds"));
    vec![atlas, atlas_n, manifest.to_path_buf()]
}

#[allow(clippy::too_many_arguments)]
pub fn generate_billboards(
    species: &[Species],
    data_dirs: &[PathBuf],
    out_dir: &Path,
    world: &str,
    atlas_size: u32,
    brightness: f32,
    tile_size: u32,
    progress: &mut dyn Progress,
) -> Result<PathBuf, BillboardError> {
    let gpu = Gpu::headless().map_err(render_error)?;
    let tile_size = tile_size.min(atlas_size);
    let mut ordered: Vec<&Species> = species.iter().collect();
    ordered.sort_by(|a, b| a.model.cmp(&b.model));
    let total = ordered.len().max(1) as f32;
    let mut tiles = Vec::with_capacity(ordered.len());
    for (i, sp) in ordered.iter().enumerate() {
        progress.report(&format!("rendering billboard species {}/{}", i + 1, total as usize), i as f32 / total);
        let render_model = sp.render_model.as_deref().unwrap_or(&sp.model);
        let (rgba, bounds) = render_species_tile(&gpu, Path::new(render_model), data_dirs, tile_size, brightness)?;
        let (width, height, shift_z) = species_dimensions(sp, &bounds);
        tiles.push(BillboardTile { model: sp.model.clone(), index: sp.index, width, height, shift_z, tile_w: tile_size, tile_h: tile_size, rgba });
    }
    progress.report("packing billboard atlas", 0.98);

    let (atlas, entries) = pack_billboards(&tiles, atlas_size).map_err(failed)?;
    let atlas_rel = billboard_atlas_rel_path(world);
    let atlas_path = out_dir.join(&atlas_rel);
    let atlas_n_path = atlas_path.with_file_name(format!("{world}TreeLod_n.dds"));
    let write = |path: &Path, rgba: &[u8]| {
        directxtex_native::dds_io::save_dds_rgba(path, atlas.width, atlas.height, rgba, "BC3_UNORM", false, true, true)
            .map_err(|e| failed(format!("failed to write atlas DDS {}: {e}", path.display())))
    };
    write(&atlas_path, &atlas.rgba)?;
    let flat_normal = [128u8, 128, 255, 255].repeat((atlas.width * atlas.height) as usize);
    write(&atlas_n_path, &flat_normal)?;

    let atlas_n_rel = atlas_n_path
        .strip_prefix(out_dir)
        .map_err(|e| failed(e.to_string()))?
        .to_string_lossy()
        .replace('/', "\\");
    write_manifest(out_dir, world, &atlas_rel.replace('/', "\\"), &atlas_n_rel, atlas.width, atlas.height, &entries)
}

/// `Ok(None)` when the world has no tree species.
pub fn generate_fo76_bto_tree_billboards(
    world: &str,
    settings: &LodSettings,
    source_data_dir: &Path,
    data_dirs: &[PathBuf],
    out_dir: &Path,
    progress: &mut dyn Progress,
) -> Result<Option<(PathBuf, usize)>, BillboardError> {
    let rows = collect_tree_billboard_species(source_data_dir, world, settings).map_err(|e| failed(e.to_string()))?;
    progress.report(&format!("collected {} billboard tree species", rows.len()), 0.0);
    if rows.is_empty() {
        return Ok(None);
    }
    let species: Vec<Species> = rows
        .iter()
        .enumerate()
        .map(|(index, row)| Species {
            model: row.model.clone(),
            render_model: Some(row.resolved_path.to_string_lossy().into_owned()),
            index: index as i32,
            width: 0.0,
            height: 0.0,
            shift_z: None,
        })
        .collect();
    let manifest = generate_billboards(
        &species,
        data_dirs,
        out_dir,
        world,
        settings.trees.billboard_atlas_size,
        settings.trees.billboard_brightness,
        DEFAULT_TILE_SIZE,
        progress,
    )?;
    Ok(Some((manifest, species.len())))
}

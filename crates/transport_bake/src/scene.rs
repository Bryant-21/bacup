//! A bake target as the bake sees it (one interior cell, or a block of exterior cells with their terrain): its placed
//! references, each base model's render shapes (via lodgen's full-model NIF reader, which resolves BGSM diffuse, alpha
//! test and two-sidedness) and its Havok collision.

use anyhow::{Context, Result, bail};
use lodgen_native::game::Game;
use lodgen_native::input::{StaticDesc, WorldspaceInput, decode_material_swap, identity_part_transform};
use lodgen_native::objects::parse_nif::parse_nif_unretained;
use lodgen_native::objects::static_desc::{ShaderKind, ShapeFlags};
use lodgen_native::progress::{LodPaths, QuadCtx};
use lodgen_native::settings::LodSettings;
use nif_core_native::model::{NifFile, NifValue};
use nif_core_native::operations::access::ref_id;
use crate::core::bake_space_tag;
use previs_native::plugin::{LoadOrder, Plugin, RecordRef, read_f32, read_i32, read_u32, zstring};
use rayon::prelude::*;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// `nif_core::operations::collision::HAVOK_SCALE`.
const HAVOK_SCALE: f32 = 69.99125;
const RECORD_FLAG_DELETED: u32 = 0x20;
const REFERENCE_FLAG_INITIALLY_DISABLED: u32 = 0x800;
const BASE_FLAG_IS_MARKER: u32 = 0x0080_0000;

pub struct Shape {
    pub vertices: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
    pub uvs: Vec<[f32; 2]>,
    pub colors: Vec<[f32; 3]>,
    pub triangles: Vec<[u32; 3]>,
    pub diffuse: String,
    pub alpha_threshold: Option<u8>,
    pub two_sided: bool,
}

#[derive(Default)]
pub struct Model {
    pub shapes: Vec<Shape>,
    /// Havok collision in model space; empty when the NIF carries none.
    pub collision: Vec<([f32; 3], [f32; 3], [f32; 3])>,
    /// Some Havok body was left out as one the placement ray passes through: no render fallback stands in for it.
    pub passes_through: bool,
    /// Some Havok body has a motion (keyframed or simulated): the model is not static.
    pub moving: bool,
}

pub struct Placed {
    pub model: usize,
    /// The ref's DATA Euler angles in radians, as stored: the refs transform hash uses them.
    pub angles: [f32; 3],
    pub rotation: [[f32; 3]; 3],
    pub scale: f32,
    pub position: [f32; 3],
}

impl Placed {
    pub fn point(&self, v: [f32; 3]) -> [f32; 3] {
        let r = &self.rotation;
        let v = v.map(|c| c * self.scale);
        std::array::from_fn(|i| r[i][0] * v[0] + r[i][1] * v[1] + r[i][2] * v[2] + self.position[i])
    }

    pub fn direction(&self, v: [f32; 3]) -> [f32; 3] {
        let r = &self.rotation;
        std::array::from_fn(|i| r[i][0] * v[0] + r[i][1] * v[1] + r[i][2] * v[2])
    }
}

pub struct Scene {
    pub tag: String,
    pub label: String,
    pub models: Vec<Arc<Model>>,
    pub model_names: Vec<String>,
    /// Refs whose base MODS or own XMSP material swap applies.
    pub swapped_refs: u64,
    /// MSWP colour-remap indices (CNAM) on those swaps; lodgen ignores them, so they are not applied.
    pub swap_color_remaps: u64,
    pub placed: Vec<Placed>,
    /// The interior cell's NAVM triangles, world space (F4FS's navmesh floor); empty for exteriors.
    pub navmesh: Vec<[[f32; 3]; 3]>,
    /// `Meshes\PreCombined\<plugin>\<cell>_Physics.nif`, world space; empty when the cell has none.
    pub precombined_physics: Vec<([f32; 3], [f32; 3], [f32; 3])>,
    pub skipped: HashMap<&'static str, u64>,
    /// Highest terrain in an exterior footprint: the placement rays' seed, as the player's height is in game.
    pub terrain_top: Option<f32>,
}

/// The engine's ref rotation (radians, applied Z then Y then X), as `fsm_world_render` places refs.
fn rotation(rot: [f32; 3]) -> [[f32; 3]; 3] {
    let (sx, cx) = (-rot[0]).sin_cos();
    let (sy, cy) = (-rot[1]).sin_cos();
    let (sz, cz) = (-rot[2]).sin_cos();
    let x = [[1.0, 0.0, 0.0], [0.0, cx, -sx], [0.0, sx, cx]];
    let y = [[cy, 0.0, sy], [0.0, 1.0, 0.0], [-sy, 0.0, cy]];
    let z = [[cz, -sz, 0.0], [sz, cz, 0.0], [0.0, 0.0, 1.0]];
    let m = |a: &[[f32; 3]; 3], b: &[[f32; 3]; 3]| -> [[f32; 3]; 3] {
        std::array::from_fn(|i| std::array::from_fn(|j| (0..3).map(|k| a[i][k] * b[k][j]).sum()))
    };
    m(&m(&x, &y), &z)
}

/// Loose `Data` folders first (they win), then the BA2s in engine mount order: the base game, each master, the
/// plugin's own. Later archives win.
pub fn asset_sources(loose: &[PathBuf], archive_dirs: &[PathBuf], plugins: &[String]) -> Vec<PathBuf> {
    let mut archives: Vec<(usize, String, PathBuf)> = archive_dirs
        .iter()
        .filter_map(|dir| std::fs::read_dir(dir).ok())
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            let name = path.file_name()?.to_str()?.to_ascii_lowercase();
            if !name.ends_with(".ba2") {
                return None;
            }
            let rank = if name.starts_with("fallout4 - ") {
                0
            } else {
                1 + plugins.iter().position(|plugin| {
                    let stem = plugin.rsplit_once('.').map_or(plugin.as_str(), |(s, _)| s).to_ascii_lowercase();
                    name.starts_with(&format!("{stem} - "))
                })?
            };
            Some((rank, name, path))
        })
        .collect();
    archives.sort();
    loose.iter().cloned().chain(archives.into_iter().map(|(_, _, path)| path)).collect()
}

type ModelKey = (String, BTreeMap<String, String>);

/// Cached base models are evicted (all but the current target's) once their estimated size passes this.
const MODEL_CACHE_BYTES: u64 = 3 << 30;

/// The load order, the asset sources and a model cache, opened once and reused for every target of a run.
pub struct Session {
    pub order: LoadOrder,
    pub sources: Vec<PathBuf>,
    _assets: lodgen_native::asset_source::AssetRunGuard,
    models: HashMap<ModelKey, (Arc<Model>, u64)>,
    model_bytes: u64,
    pub evictions: u32,
    /// Per world: its persistent refs by the cell they stand in (load-order index, record).
    persistent: HashMap<(String, u32), Arc<BTreeMap<(i32, i32), Vec<(usize, RecordRef)>>>>,
    /// The last exterior block's precombined collision by path: the next block along a column shares 2 of its 5 rows.
    physics: HashMap<String, Arc<Vec<([f32; 3], [f32; 3], [f32; 3])>>>,
    /// LTEX by (load-order index, form id): its EditorID when it is in the wet class.
    wet_ltex: HashMap<(usize, u32), Option<String>>,
}

/// Cells loaded around an exterior footprint's centre: the game's default uGridsToLoad of 5, so the captures see
/// what a player standing in the footprint would.
pub const EXTERIOR_LOAD_RADIUS: i32 = 2;

/// An exterior target: the worldspace (owner plugin, object id) and the centre cell of a 3x3 footprint.
pub struct ExteriorBlock {
    pub world_owner: String,
    pub world_id: u32,
    pub centre: (i32, i32),
}

#[derive(Default)]
struct Gather {
    skipped: HashMap<&'static str, u64>,
    model_index: HashMap<ModelKey, usize>,
    model_names: Vec<String>,
    model_keys: Vec<ModelKey>,
    swapped_refs: u64,
    swap_color_remaps: u64,
    placed: Vec<Placed>,
}

pub struct Added {
    pub base: [u8; 4],
    /// Load-order index of the plugin whose base record won.
    pub base_plugin: usize,
    pub opposite_parent: bool,
    pub water: bool,
}

/// A placed ref of a world block: its identity and classification inputs, beside `Scene::placed[i]`.
pub struct WorldRef {
    pub added: Added,
    /// Load-order index of the winning REFR, and the REFR's defining plugin and object id.
    pub plugin: usize,
    pub owner: String,
    pub local_id: u32,
}

/// Cells `lo..=hi` of a worldspace: the refs (placed first in `scene.placed`, one `WorldRef` each), then one LAND
/// model per cell; each cell's VHGT heights; and every plugin that contributed a record.
pub struct WorldBlock {
    pub scene: Scene,
    pub refs: Vec<WorldRef>,
    pub heights: BTreeMap<(i32, i32), [[f32; 33]; 33]>,
    pub contributors: std::collections::BTreeSet<usize>,
    /// The space's own cells: their water height (XCLW, else the world default), `None` when the cell has no water.
    pub water: BTreeMap<(i32, i32), Option<f32>>,
    /// Per LAND: the share of the texture weight at each vertex carried by wet-class textures.
    pub wet: BTreeMap<(i32, i32), Box<[[f32; 33]; 33]>>,
    pub wet_names: std::collections::BTreeSet<String>,
    /// Placed water planes (ACTI with a water type, primitive or model): xy box and surface height.
    pub water_planes: Vec<([f32; 2], [f32; 2], f32)>,
}

/// A placeable-water ref with a primitive box (XPRM): its xy box and surface height. The surface is the ref's
/// height; the box's half extents (XPRM bounds) give the area, turned by the ref's z rotation.
fn water_primitive(order: &LoadOrder, plugin: &Plugin, record: &RecordRef) -> Option<([f32; 2], [f32; 2], f32)> {
    if &record.signature != b"REFR" || record.flags & (RECORD_FLAG_DELETED | REFERENCE_FLAG_INITIALLY_DISABLED) != 0 {
        return None;
    }
    let subrecords = plugin.subrecords_at(record).ok()?;
    let bounds = subrecords.first(b"XPRM")?;
    let (base_plugin, base) = order.resolve(plugin, subrecords.first(b"NAME").and_then(|d| read_u32(d, 0))?)?;
    if &base.signature != b"ACTI" || base_plugin.subrecords_at(&base).ok()?.first(b"WNAM").is_none() {
        return None;
    }
    let data = subrecords.first(b"DATA")?;
    let value = |offset| read_f32(data, offset).unwrap_or(0.0);
    let scale = subrecords.first(b"XSCL").and_then(|d| read_f32(d, 0)).unwrap_or(1.0);
    let half = [read_f32(bounds, 0)? * scale, read_f32(bounds, 4)? * scale];
    let (sin, cos) = value(20).sin_cos();
    let extent = [(half[0] * cos).abs() + (half[1] * sin).abs(), (half[0] * sin).abs() + (half[1] * cos).abs()];
    let (x, y) = (value(0), value(4));
    Some(([x - extent[0], y - extent[1]], [x + extent[0], y + extent[1]], value(8)))
}

/// LTEX EditorID substrings of the wet texture class.
pub const WET_CLASS: [&str; 7] = ["mud", "marsh", "swamp", "bog", "riverbed", "wet", "shore"];
const CELL_HAS_WATER: u16 = 0x02;
/// XCLW's "no water" value.
const NO_WATER: f32 = 1.0e30;

impl Gather {
    /// Places `record`'s model; returns what a world bake classifies it by, or None when it is skipped.
    fn add_ref(&mut self, order: &LoadOrder, plugin: &Plugin, record: &RecordRef) -> Result<Option<Added>> {
        let mut skip = |why| *self.skipped.entry(why).or_default() += 1;
        if &record.signature != b"REFR" {
            skip("not a REFR");
            return Ok(None);
        }
        if record.flags & RECORD_FLAG_DELETED != 0 {
            skip("deleted");
            return Ok(None);
        }
        if record.flags & REFERENCE_FLAG_INITIALLY_DISABLED != 0 {
            skip("initially disabled");
            return Ok(None);
        }
        let subrecords = plugin.subrecords_at(record)?;
        let data = subrecords.first(b"DATA");
        let value = |offset| data.and_then(|d| read_f32(d, offset)).unwrap_or(0.0);
        let transform = |model| Placed {
            model,
            angles: [value(12), value(16), value(20)],
            rotation: rotation([value(12), value(16), value(20)]),
            scale: subrecords.first(b"XSCL").and_then(|d| read_f32(d, 0)).unwrap_or(1.0),
            position: [value(0), value(4), value(8)],
        };
        if subrecords.first(b"XPRM").is_some() {
            // The engine's placement pick passes through a ref with a primitive (ClassifyPlacementHit).
            skip("primitive");
            return Ok(None);
        }
        if subrecords.first(b"XBSD").is_some() {
            skip("spline-shaped");
            return Ok(None);
        }
        let Some(base) = subrecords.first(b"NAME").and_then(|d| read_u32(d, 0)) else {
            skip("no base");
            return Ok(None);
        };
        let Some((base_plugin, base_record)) = order.resolve(plugin, base) else {
            skip("unresolved base");
            return Ok(None);
        };
        if base_record.flags & BASE_FLAG_IS_MARKER != 0 {
            skip("marker base");
            return Ok(None);
        }
        if matches!(&base_record.signature, b"NPC_" | b"LVLN" | b"TXST" | b"SOUN" | b"IDLM" | b"HAZD") {
            skip("non-geometry base");
            return Ok(None);
        }
        let base_subrecords = base_plugin.subrecords_at(&base_record)?;
        let Some(model) = base_subrecords.first(b"MODL").map(zstring).filter(|m| m.to_ascii_lowercase().ends_with(".nif")) else {
            skip("base without model");
            return Ok(None);
        };
        if model.to_ascii_lowercase().contains("marker") {
            skip("marker model");
            return Ok(None);
        }
        // The base model's MODS swap first, then the ref's XMSP on top of it.
        let mut swap = BTreeMap::new();
        for (owner, id) in [(base_plugin, base_subrecords.first(b"MODS")), (plugin, subrecords.first(b"XMSP"))] {
            let Some((mswp_plugin, mswp)) =
                id.and_then(|d| read_u32(d, 0)).filter(|&id| id != 0).and_then(|id| order.resolve(owner, id))
            else {
                continue;
            };
            if &mswp.signature != b"MSWP" {
                continue;
            }
            let mswp = mswp_plugin.subrecords_at(&mswp)?;
            self.swap_color_remaps += mswp.iter().filter(|(s, _)| s == b"CNAM").count() as u64;
            swap.extend(decode_material_swap(mswp.iter()));
        }
        self.swapped_refs += u64::from(!swap.is_empty());
        let key = (model.to_ascii_lowercase(), swap);
        let index = match self.model_index.get(&key) {
            Some(&index) => index,
            None => {
                let name = if key.1.is_empty() { model.clone() } else { format!("{model} [swap {}]", key.1.len()) };
                self.model_names.push(name);
                self.model_keys.push(key.clone());
                self.model_index.insert(key, self.model_names.len() - 1);
                self.model_names.len() - 1
            }
        };
        self.placed.push(transform(index));
        Ok(Some(Added {
            base: base_record.signature,
            base_plugin: order.plugins.iter().position(|p| std::ptr::eq(p, base_plugin)).unwrap_or(0),
            // XESP flag 1: enabled opposite to its parent, so the parent's default state hides it.
            opposite_parent: subrecords.first(b"XESP").and_then(|d| d.get(4)).is_some_and(|f| f & 1 != 0),
            water: base_subrecords.first(b"WNAM").is_some() && &base_record.signature == b"ACTI",
        }))
    }
}

/// A live REFR whose base is not a marker and has a `.nif` model: the coverage test, before any model loads.
fn has_model(order: &LoadOrder, plugin: &Plugin, record: &RecordRef) -> bool {
    if &record.signature != b"REFR" || record.flags & (RECORD_FLAG_DELETED | REFERENCE_FLAG_INITIALLY_DISABLED) != 0 {
        return false;
    }
    let Ok(subrecords) = plugin.subrecords_at(record) else { return false };
    if subrecords.first(b"XPRM").is_some() || subrecords.first(b"XBSD").is_some() {
        return false;
    }
    let Some((base_plugin, base)) = subrecords.first(b"NAME").and_then(|d| read_u32(d, 0)).and_then(|id| order.resolve(plugin, id)) else {
        return false;
    };
    base.flags & BASE_FLAG_IS_MARKER == 0
        && !matches!(&base.signature, b"NPC_" | b"LVLN" | b"TXST" | b"SOUN" | b"IDLM" | b"HAZD")
        && base_plugin.subrecords_at(&base).ok().and_then(|s| s.first(b"MODL").map(zstring)).is_some_and(|m| {
            let m = m.to_ascii_lowercase();
            m.ends_with(".nif") && !m.contains("marker")
        })
}

fn model_bytes(model: &Model) -> u64 {
    let shapes: usize = model.shapes.iter().map(|s| s.vertices.len() * 56 + s.triangles.len() * 12).sum();
    (shapes + model.collision.len() * 36) as u64
}

impl Session {
    pub fn open(plugin: &Path, masters_dirs: &[PathBuf], loose: &[PathBuf], archive_dirs: &[PathBuf]) -> Result<Self> {
        let order = LoadOrder::open(plugin, masters_dirs).context("open load order")?;
        let names: Vec<String> = order.plugins.iter().map(|p| p.name.clone()).collect();
        let sources = asset_sources(loose, archive_dirs, &names);
        let assets = lodgen_native::asset_source::prepare(&sources)?;
        Ok(Self { order, sources, _assets: assets, models: HashMap::new(), model_bytes: 0, evictions: 0, persistent: HashMap::new(), physics: HashMap::new(), wet_ltex: HashMap::new() })
    }

    pub fn cached_model_bytes(&self) -> u64 {
        self.model_bytes
    }

    pub fn interior_cells(&self) -> Vec<u32> {
        let target = self.order.target();
        let mut ids: Vec<u32> = target
            .cells
            .iter()
            .filter(|&(&id, topology)| {
                topology.world.is_none()
                    && id >> 24 == target.self_index()
                    && (!topology.temporary.is_empty() || !topology.persistent.is_empty())
                    && target.record(id).is_some_and(|r| &r.signature == b"CELL")
            })
            .map(|(&id, _)| id & 0x00FF_FFFF)
            .collect();
        ids.sort_unstable();
        ids
    }

    /// Every exterior cell's grid coordinates of `world` (owner plugin, object id), across the load order.
    pub fn exterior_cells(&self, world_owner: &str, world_id: u32) -> Vec<(i32, i32)> {
        let mut cells = std::collections::BTreeSet::new();
        for plugin in &self.order.plugins {
            let Some(world) = plugin.raw_for(world_owner, world_id) else { continue };
            for &cell in plugin.world_cells.get(&world).into_iter().flatten() {
                let Some(record) = plugin.record(cell) else { continue };
                let Ok(subrecords) = plugin.subrecords_at(&record) else { continue };
                if let Some(xclc) = subrecords.first(b"XCLC").filter(|d| d.len() >= 8) {
                    cells.insert((read_i32(xclc, 0).unwrap_or(0), read_i32(xclc, 4).unwrap_or(0)));
                }
            }
        }
        cells.into_iter().collect()
    }

    pub fn interior(&mut self, cell_local_id: u32) -> Result<Scene> {
        let target = self.order.target();
        let cell_form = (target.self_index() << 24) | cell_local_id;
        let cell_record = target.record(cell_form).with_context(|| format!("no CELL {cell_local_id:06X} in {}", target.name))?;
        let label = target.subrecords_at(&cell_record)?.first(b"EDID").map(zstring).unwrap_or_default();
        let topology = target.cells.get(&cell_form).context("CELL has no children")?;
        let mut gather = Gather::default();
        for record in topology.temporary.iter().chain(&topology.persistent) {
            gather.add_ref(&self.order, target, record)?;
        }
        // The precombine's merged collision, which the engine loads for the combined refs.
        let physics = format!("precombined/{}/{:08x}_physics.nif", target.name.to_ascii_lowercase(), cell_local_id);
        let precombined_physics = load_collision(&physics, &self.sources).map(|(t, ..)| t).unwrap_or_default();
        let mut navmesh = Vec::new();
        for record in topology.temporary.iter().chain(&topology.persistent).filter(|r| &r.signature == b"NAVM") {
            if record.flags & RECORD_FLAG_DELETED == 0 {
                navmesh.extend(navmesh_triangles(target.subrecords_at(record)?.first(b"NVNM")));
            }
        }
        let tag = bake_space_tag(true, &target.name, cell_local_id);
        let mut scene = self.finish(gather, tag, label, precombined_physics, Vec::new())?;
        scene.navmesh = navmesh;
        Ok(scene)
    }

    pub fn exterior(&mut self, block: &ExteriorBlock) -> Result<Scene> {
        let mut refs: BTreeMap<(String, u32), (usize, RecordRef)> = BTreeMap::new();
        let mut lands: BTreeMap<(i32, i32), (usize, RecordRef, u8)> = BTreeMap::new();
        let mut physics: std::collections::BTreeSet<String> = Default::default();
        for (index, plugin) in self.order.plugins.iter().enumerate() {
            let Some(world) = plugin.raw_for(&block.world_owner, block.world_id) else { continue };
            let (cx, cy) = block.centre;
            for x in cx - EXTERIOR_LOAD_RADIUS..=cx + EXTERIOR_LOAD_RADIUS {
                for y in cy - EXTERIOR_LOAD_RADIUS..=cy + EXTERIOR_LOAD_RADIUS {
                    for &cell in plugin.cells_at(world, x, y) {
                        let (owner, object) = plugin.owner_of(cell);
                        physics.insert(format!("precombined/{}/{:08x}_physics.nif", owner.to_ascii_lowercase(), object));
                        let hide = plugin
                            .record(cell)
                            .and_then(|r| plugin.subrecords_at(&r).ok()?.first(b"XCLC").and_then(|d| d.get(8).copied()))
                            .unwrap_or(0);
                        let Some(topology) = plugin.cells.get(&cell) else { continue };
                        let standing = plugin.persistent_standing_in(cell)?;
                        for record in topology.temporary.iter().chain(&topology.persistent).chain(standing) {
                            if &record.signature == b"LAND" {
                                lands.insert((x, y), (index, *record, hide & 0x0F));
                                continue;
                            }
                            let (owner, object) = plugin.owner_of(record.form_id);
                            refs.insert((owner.to_ascii_lowercase(), object), (index, *record));
                        }
                    }
                }
            }
        }
        let mut gather = Gather::default();
        for (index, record) in refs.values() {
            gather.add_ref(&self.order, &self.order.plugins[*index], record)?;
        }
        let mut terrain = Vec::new();
        let mut top: Option<f32> = None;
        for (&(x, y), (index, record, hide)) in &lands {
            if let Some(model) = land_model(&self.order, &self.order.plugins[*index], record, x, y, *hide)? {
                if (x - block.centre.0).abs() <= 1 && (y - block.centre.1).abs() <= 1 {
                    let z = model.shapes.iter().flat_map(|s| &s.vertices).map(|v| v[2]).fold(f32::MIN, f32::max);
                    top = Some(top.map_or(z, |t| t.max(z)));
                }
                terrain.push(model);
            }
        }
        let mut cached = std::mem::take(&mut self.physics);
        for name in &physics {
            let triangles = cached.remove(name).unwrap_or_else(|| Arc::new(load_collision(name, &self.sources).map(|(t, ..)| t).unwrap_or_default()));
            self.physics.insert(name.clone(), triangles);
        }
        let precombined_physics = physics.iter().flat_map(|name| self.physics[name].iter().copied()).collect();
        let tag = bake_space_tag(false, &block.world_owner, block.world_id);
        let label = format!("cells {},{} +-1", block.centre.0, block.centre.1);
        let mut scene = self.finish(gather, tag, label, precombined_physics, terrain)?;
        scene.terrain_top = top;
        Ok(scene)
    }

    /// Cells of `world` that hold a ref with a model (markers and non-geometry bases do not count), in any plugin of
    /// the load order. LAND alone does not count: the Commonwealth has LAND in all 192 x 192 cells, mostly sea floor
    /// with nothing to occlude, where a missing bake reads the same as an open one.
    pub fn populated_cells(&mut self, world_owner: &str, world_id: u32) -> std::collections::BTreeSet<(i32, i32)> {
        let order = &self.order;
        let mut cells = std::collections::BTreeSet::new();
        for plugin in &order.plugins {
            let Some(world) = plugin.raw_for(world_owner, world_id) else { continue };
            for &cell in plugin.world_cells.get(&world).into_iter().flatten() {
                let populated = plugin.cells.get(&cell).is_some_and(|t| {
                    t.temporary.iter().chain(&t.persistent).any(|r| has_model(order, plugin, r))
                });
                let Some(xclc) = plugin.record(cell).and_then(|r| plugin.subrecords_at(&r).ok()?.first(b"XCLC").map(<[u8]>::to_vec))
                else {
                    continue;
                };
                if populated && xclc.len() >= 8 {
                    cells.insert((read_i32(&xclc, 0).unwrap_or(0), read_i32(&xclc, 4).unwrap_or(0)));
                }
            }
        }
        let persistent = self.persistent_refs(world_owner, world_id);
        for (&cell, refs) in persistent.iter() {
            if refs.iter().any(|(index, r)| has_model(&self.order, &self.order.plugins[*index], r)) {
                cells.insert(cell);
            }
        }
        cells
    }

    /// The world's persistent refs (they live in its persistent CELL) by the cell they stand in, across the load
    /// order; built once per world.
    pub fn persistent_refs(&mut self, world_owner: &str, world_id: u32) -> Arc<BTreeMap<(i32, i32), Vec<(usize, RecordRef)>>> {
        let key = (world_owner.to_ascii_lowercase(), world_id);
        if let Some(index) = self.persistent.get(&key) {
            return Arc::clone(index);
        }
        let mut by_cell: BTreeMap<(i32, i32), Vec<(usize, RecordRef)>> = BTreeMap::new();
        for (index, plugin) in self.order.plugins.iter().enumerate() {
            let Some(world) = plugin.raw_for(world_owner, world_id) else { continue };
            let grid: std::collections::HashSet<u32> = plugin.world_cells.get(&world).into_iter().flatten().copied().collect();
            let mut holders: Vec<u32> = plugin.cells.iter().filter(|&(id, t)| t.world == Some(world) && !grid.contains(id)).map(|(&id, _)| id).collect();
            holders.sort_unstable();
            for record in holders.iter().flat_map(|id| &plugin.cells[id].persistent).filter(|r| &r.signature == b"REFR") {
                let Some(data) = plugin.subrecords_at(record).ok().and_then(|s| s.first(b"DATA").map(<[u8]>::to_vec)) else { continue };
                let (Some(x), Some(y)) = (read_f32(&data, 0), read_f32(&data, 4)) else { continue };
                by_cell.entry(((x / 4096.0).floor() as i32, (y / 4096.0).floor() as i32)).or_default().push((index, *record));
            }
        }
        let index = Arc::new(by_cell);
        self.persistent.insert(key, Arc::clone(&index));
        index
    }

    /// The world whose LAND a space shows: its WNAM parent when PNAM says "use land data" (Diamond City and
    /// Goodneighbor stand on the Commonwealth's), else itself.
    pub fn land_world(&self, world_owner: &str, world_id: u32) -> (String, u32) {
        const USE_LAND_DATA: u8 = 0x01;
        self.order
            .plugins
            .iter()
            .rev()
            .find_map(|plugin| {
                let record = plugin.record(plugin.raw_for(world_owner, world_id)?)?;
                let subrecords = plugin.subrecords_at(&record).ok()?;
                let flags = subrecords.first(b"PNAM").and_then(|d| d.first().copied()).unwrap_or(0);
                let parent = subrecords.first(b"WNAM").and_then(|d| read_u32(d, 0)).filter(|_| flags & USE_LAND_DATA != 0);
                Some(parent.map(|raw| {
                    let (owner, id) = plugin.owner_of(raw);
                    (owner.to_string(), id)
                }))
            })
            .flatten()
            .unwrap_or_else(|| (world_owner.to_string(), world_id))
    }

    /// The WRLD's DNAM default water height (its winning override); `None` when it reads "no water".
    pub fn default_water_height(&self, world_owner: &str, world_id: u32) -> Option<f32> {
        self.order
            .plugins
            .iter()
            .rev()
            .find_map(|plugin| {
                let record = plugin.record(plugin.raw_for(world_owner, world_id)?)?;
                plugin.subrecords_at(&record).ok()?.first(b"DNAM").and_then(|d| read_f32(d, 4))
            })
            .filter(|&h| h < NO_WATER)
    }

    /// Per vertex of a LAND, the wet-class share of its texture weight: the quadrant's base texture (BTXT) has
    /// weight 1, then each alpha layer (ATXT + VTXT) in layer order blends over what is there.
    fn land_wet(&mut self, index: usize, record: &RecordRef, names: &mut std::collections::BTreeSet<String>) -> Result<Box<[[f32; 33]; 33]>> {
        let plugin = &self.order.plugins[index];
        let subrecords = plugin.subrecords_at(record)?;
        // Per quadrant: base texture, then (layer, texture, [(position, opacity)]).
        let mut base: [Option<u32>; 4] = [None; 4];
        let mut layers: [Vec<(u16, u32, Vec<(u16, f32)>)>; 4] = Default::default();
        let mut current: Option<(usize, usize)> = None;
        for (signature, data) in subrecords.iter() {
            match &signature {
                b"BTXT" if data.len() >= 5 => {
                    base[usize::from(data[4] & 3)] = read_u32(data, 0);
                    current = None;
                }
                b"ATXT" if data.len() >= 8 => {
                    let quadrant = usize::from(data[4] & 3);
                    let layer = u16::from_le_bytes([data[6], data[7]]);
                    layers[quadrant].push((layer, read_u32(data, 0).unwrap_or(0), Vec::new()));
                    current = Some((quadrant, layers[quadrant].len() - 1));
                }
                b"VTXT" => {
                    if let Some((q, l)) = current {
                        layers[q][l].2.extend(data.chunks_exact(8).map(|c| (u16::from_le_bytes([c[0], c[1]]), read_f32(c, 4).unwrap_or(0.0))));
                    }
                }
                _ => current = None,
            }
        }
        let mut wet = Box::new([[0.0f32; 33]; 33]);
        for quadrant in 0..4 {
            layers[quadrant].sort_by_key(|l| l.0);
            let base_wet = match base[quadrant] {
                Some(id) => self.ltex_is_wet(index, id, names),
                None => false,
            };
            let mut grid = [[if base_wet { 1.0f32 } else { 0.0 }; 17]; 17];
            for l in 0..layers[quadrant].len() {
                let is_wet = self.ltex_is_wet(index, layers[quadrant][l].1, names);
                for &(position, opacity) in &layers[quadrant][l].2 {
                    let (x, y) = (usize::from(position) % 17, usize::from(position) / 17);
                    if y < 17 {
                        let a = opacity.clamp(0.0, 1.0);
                        grid[y][x] = grid[y][x] * (1.0 - a) + if is_wet { a } else { 0.0 };
                    }
                }
            }
            let (ox, oy) = (16 * (quadrant & 1), 16 * (quadrant >> 1));
            for (y, row) in grid.iter().enumerate() {
                for (x, &w) in row.iter().enumerate() {
                    wet[oy + y][ox + x] = w;
                }
            }
        }
        Ok(wet)
    }

    fn ltex_is_wet(&mut self, index: usize, raw: u32, names: &mut std::collections::BTreeSet<String>) -> bool {
        let plugin = &self.order.plugins[index];
        let Some((owner, record)) = self.order.resolve(plugin, raw) else { return false };
        let key = (self.order.plugins.iter().position(|p| std::ptr::eq(p, owner)).unwrap_or(0), record.form_id);
        let name = self
            .wet_ltex
            .entry(key)
            .or_insert_with(|| {
                let id = owner.subrecords_at(&record).ok()?.first(b"EDID").map(zstring)?;
                let lower = id.to_ascii_lowercase();
                WET_CLASS.iter().any(|w| lower.contains(w)).then_some(id)
            })
            .clone();
        match name {
            Some(name) => {
                names.insert(name);
                true
            }
            None => false,
        }
    }

    /// The WRLD's DNAM default land height (its winning override), or the engine default.
    pub fn default_land_height(&self, world_owner: &str, world_id: u32) -> f32 {
        self.order
            .plugins
            .iter()
            .rev()
            .find_map(|plugin| {
                let record = plugin.record(plugin.raw_for(world_owner, world_id)?)?;
                plugin.subrecords_at(&record).ok()?.first(b"DNAM").and_then(|d| read_f32(d, 0))
            })
            .unwrap_or(-2048.0)
    }

    pub fn world_block(&mut self, world_owner: &str, world_id: u32, lo: (i32, i32), hi: (i32, i32)) -> Result<Option<WorldBlock>> {
        let mut refs: BTreeMap<(String, u32), (usize, RecordRef)> = BTreeMap::new();
        let mut lands: BTreeMap<(i32, i32), (usize, RecordRef, u8)> = BTreeMap::new();
        let mut contributors = std::collections::BTreeSet::new();
        let land_world = self.land_world(world_owner, world_id);
        let default_water = self.default_water_height(world_owner, world_id);
        let mut water = BTreeMap::new();
        let own_land = land_world.0.eq_ignore_ascii_case(world_owner) && land_world.1 == world_id;
        // Refs from the space itself; LAND from the world whose land data it uses.
        let passes = [(world_owner, world_id, true, own_land), (land_world.0.as_str(), land_world.1, false, !own_land)];
        for (index, plugin) in self.order.plugins.iter().enumerate() {
            for (owner, id, want_refs, want_land) in passes {
                if !want_refs && !want_land {
                    continue;
                }
                let Some(world) = plugin.raw_for(owner, id) else { continue };
                for x in lo.0..=hi.0 {
                    for y in lo.1..=hi.1 {
                        for &cell in plugin.cells_at(world, x, y) {
                            contributors.insert(index);
                            if want_refs && let Some(cell_record) = plugin.record(cell) {
                                let subrecords = plugin.subrecords_at(&cell_record)?;
                                let flags = subrecords.first(b"DATA").filter(|d| d.len() >= 2).map_or(0, |d| u16::from_le_bytes([d[0], d[1]]));
                                // XCLW FLT_MAX reads "the world's default height".
                                let height = subrecords.first(b"XCLW").and_then(|d| read_f32(d, 0)).filter(|&h| h < NO_WATER).or(default_water);
                                water.insert((x, y), height.filter(|_| flags & CELL_HAS_WATER != 0));
                            }
                            let hide = plugin
                                .record(cell)
                                .and_then(|r| plugin.subrecords_at(&r).ok()?.first(b"XCLC").and_then(|d| d.get(8).copied()))
                                .unwrap_or(0);
                            let Some(topology) = plugin.cells.get(&cell) else { continue };
                            for record in topology.temporary.iter().chain(&topology.persistent) {
                                if &record.signature == b"LAND" && want_land {
                                    lands.insert((x, y), (index, *record, hide & 0x0F));
                                } else if &record.signature == b"REFR" && want_refs {
                                    let (owner, object) = plugin.owner_of(record.form_id);
                                    refs.insert((owner.to_ascii_lowercase(), object), (index, *record));
                                }
                            }
                        }
                    }
                }
            }
        }
        // Persistent refs by where they stand, also in cells that have no CELL record; the later plugin wins.
        let persistent = self.persistent_refs(world_owner, world_id);
        for ((_, y), list) in persistent.range((lo.0, i32::MIN)..=(hi.0, i32::MAX)) {
            if !(lo.1..=hi.1).contains(y) {
                continue;
            }
            for &(index, record) in list {
                let (owner, object) = self.order.plugins[index].owner_of(record.form_id);
                let entry = refs.entry((owner.to_ascii_lowercase(), object)).or_insert((index, record));
                if entry.0 < index {
                    *entry = (index, record);
                }
                contributors.insert(index);
            }
        }
        let mut gather = Gather::default();
        let mut world_refs = Vec::new();
        let mut water_planes = Vec::new();
        for ((owner, local_id), (index, record)) in refs {
            if let Some(plane) = water_primitive(&self.order, &self.order.plugins[index], &record) {
                water_planes.push(plane);
                contributors.insert(index);
                continue;
            }
            if let Some(added) = gather.add_ref(&self.order, &self.order.plugins[index], &record)? {
                contributors.insert(index);
                contributors.insert(added.base_plugin);
                world_refs.push(WorldRef { added, plugin: index, owner, local_id });
            }
        }
        let mut terrain = Vec::new();
        let mut heights = BTreeMap::new();
        let (mut wet, mut wet_names) = (BTreeMap::new(), std::collections::BTreeSet::new());
        for (&(x, y), &(index, record, _)) in &lands {
            wet.insert((x, y), self.land_wet(index, &record, &mut wet_names)?);
        }
        for (&(x, y), &(index, record, hide)) in &lands {
            let plugin = &self.order.plugins[index];
            contributors.insert(index);
            if let Some(vhgt) = plugin.subrecords_at(&record)?.first(b"VHGT").filter(|d| d.len() >= 4 + 33 * 33) {
                let deltas: [[i8; 33]; 33] = std::array::from_fn(|row| std::array::from_fn(|col| vhgt[4 + row * 33 + col] as i8));
                heights.insert((x, y), previs_native::scene::vhgt_heights(read_f32(vhgt, 0).unwrap_or(0.0), &deltas));
            }
            terrain.extend(land_model(&self.order, plugin, &record, x, y, hide)?);
        }
        if gather.placed.is_empty() && terrain.is_empty() {
            return Ok(None);
        }
        let tag = bake_space_tag(false, world_owner, world_id);
        let label = format!("cells {},{} to {},{}", lo.0, lo.1, hi.0, hi.1);
        let scene = self.finish(gather, tag, label, Vec::new(), terrain)?;
        for (r, placed) in world_refs.iter().zip(&scene.placed) {
            if !r.added.water {
                continue;
            }
            let (mut lo, mut hi, mut top) = ([f32::INFINITY; 2], [f32::NEG_INFINITY; 2], f32::NEG_INFINITY);
            for v in scene.models[placed.model].shapes.iter().flat_map(|s| &s.vertices) {
                let p = placed.point(*v);
                lo = [lo[0].min(p[0]), lo[1].min(p[1])];
                hi = [hi[0].max(p[0]), hi[1].max(p[1])];
                top = top.max(p[2]);
            }
            if top.is_finite() {
                water_planes.push((lo, hi, top));
            }
        }
        Ok(Some(WorldBlock { scene, refs: world_refs, heights, contributors, water, wet, wet_names, water_planes }))
    }

    fn finish(
        &mut self,
        gather: Gather,
        tag: String,
        label: String,
        precombined_physics: Vec<([f32; 3], [f32; 3], [f32; 3])>,
        terrain: Vec<Model>,
    ) -> Result<Scene> {
        let Gather { skipped, model_names, model_keys, swapped_refs, swap_color_remaps, mut placed, .. } = gather;
        if placed.is_empty() && terrain.is_empty() {
            bail!("{label} places no model");
        }
        let world = WorldspaceInput::from_cells("TransportBake", Vec::new());
        let settings = LodSettings::fo4_default();
        let paths = LodPaths { data_dirs: self.sources.clone(), output_dir: PathBuf::new(), source_data_dir: None };
        let game = Game::fo4();
        let ctx = QuadCtx { world: &world, settings: &settings, game: &game, paths: &paths, level: 0 };
        let missing: Vec<&ModelKey> = model_keys.iter().filter(|k| !self.models.contains_key(*k)).collect();
        let loaded: Vec<Model> = missing.par_iter().map(|(name, swap)| load_model(name, swap, &ctx)).collect();
        for (key, model) in missing.into_iter().zip(loaded) {
            let bytes = model_bytes(&model);
            self.model_bytes += bytes;
            self.models.insert(key.clone(), (Arc::new(model), bytes));
        }
        let mut models: Vec<Arc<Model>> = model_keys.iter().map(|k| Arc::clone(&self.models[k].0)).collect();
        let mut model_names = model_names;
        for (i, land) in terrain.into_iter().enumerate() {
            model_names.push(format!("terrain {i}"));
            placed.push(Placed { model: models.len(), angles: [0.0; 3], rotation: IDENTITY, scale: 1.0, position: [0.0; 3] });
            models.push(Arc::new(land));
        }
        if self.model_bytes > MODEL_CACHE_BYTES {
            let keep: std::collections::HashSet<&ModelKey> = model_keys.iter().collect();
            self.models.retain(|k, _| keep.contains(k));
            self.model_bytes = self.models.values().map(|(_, b)| b).sum();
            self.evictions += 1;
            lodgen_native::terrain::textures::clear_texture_cache();
        }
        Ok(Scene {
            tag,
            label,
            models,
            model_names,
            swapped_refs,
            swap_color_remaps,
            placed,
            navmesh: Vec::new(),
            precombined_physics,
            skipped,
            terrain_top: None,
        })
    }
}

const IDENTITY: [[f32; 3]; 3] = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];

/// One LAND as a model in world space: a shape per visible quadrant, textured with the quadrant's base layer
/// (BTXT -> LTEX -> TXST diffuse) times the vertex colours, and the whole surface as collision.
/// shortcut: alpha layers (ATXT/VTXT) are ignored and the base texture repeats every 512 units; composite the
/// layers (lodgen's terrain compositor) when exterior albedo has to match the game texel for texel.
fn land_model(order: &LoadOrder, plugin: &Plugin, record: &RecordRef, x: i32, y: i32, hide: u8) -> Result<Option<Model>> {
    let subrecords = plugin.subrecords_at(record)?;
    let Some(vhgt) = subrecords.first(b"VHGT").filter(|d| d.len() >= 4 + 33 * 33) else { return Ok(None) };
    let base = read_f32(vhgt, 0).unwrap_or(0.0);
    let deltas: [[i8; 33]; 33] = std::array::from_fn(|row| std::array::from_fn(|col| vhgt[4 + row * 33 + col] as i8));
    let heights = previs_native::scene::vhgt_heights(base, &deltas);
    let colors = subrecords.first(b"VCLR").filter(|d| d.len() >= 33 * 33 * 3);
    let mut diffuse: [String; 4] = Default::default();
    for (signature, data) in subrecords.iter() {
        if &signature != b"BTXT" || data.len() < 5 {
            continue;
        }
        let quadrant = usize::from(data[4] & 3);
        let texture = read_u32(data, 0)
            .and_then(|ltex| order.resolve(plugin, ltex))
            .and_then(|(p, r)| Some((p, p.subrecords_at(&r).ok()?.first(b"TNAM").and_then(|d| read_u32(d, 0))?)))
            .and_then(|(p, txst)| order.resolve(p, txst))
            .and_then(|(p, r)| p.subrecords_at(&r).ok()?.first(b"TX00").map(zstring));
        diffuse[quadrant] = texture.unwrap_or_default();
    }
    let mut model = Model::default();
    for quadrant in 0..4u8 {
        if hide & (1 << quadrant) != 0 {
            continue;
        }
        let geometry = previs_native::scene::land_geometry(x, y, &heights, 0x0F & !(1 << quadrant));
        let grid = |v: &[f32; 3]| {
            (((v[0] - x as f32 * 4096.0) / 128.0).round() as usize, ((v[1] - y as f32 * 4096.0) / 128.0).round() as usize)
        };
        let shape = Shape {
            vertices: geometry.vertices.clone(),
            normals: Vec::new(),
            uvs: geometry.vertices.iter().map(|v| [v[0] / 512.0, -v[1] / 512.0]).collect(),
            colors: match colors {
                Some(c) => geometry
                    .vertices
                    .iter()
                    .map(|v| {
                        let (gx, gy) = grid(v);
                        let at = (gy.min(32) * 33 + gx.min(32)) * 3;
                        [c[at], c[at + 1], c[at + 2]].map(|b| f32::from(b) / 255.0)
                    })
                    .collect(),
                None => Vec::new(),
            },
            triangles: geometry.triangles.clone(),
            diffuse: diffuse[usize::from(quadrant)].clone(),
            alpha_threshold: None,
            two_sided: false,
        };
        model.collision.extend(geometry.triangles.iter().map(|t| {
            let v = |i: u32| geometry.vertices[i as usize];
            (v(t[0]), v(t[1]), v(t[2]))
        }));
        model.shapes.push(shape);
    }
    Ok((!model.shapes.is_empty()).then_some(model))
}

fn mesh_path(model: &str) -> String {
    let lower = model.replace('/', "\\").to_ascii_lowercase();
    if lower.starts_with("meshes\\") { model.to_string() } else { format!("meshes\\{model}") }
}

fn load_model(name: &str, swap: &BTreeMap<String, String>, ctx: &QuadCtx) -> Model {
    let stat = StaticDesc {
        ref_id: String::new(),
        ref_flags: 0,
        enable_parent: 0,
        cell: (0, 0),
        pos: [0.0; 3],
        rot: [0.0; 3],
        scale: 1.0,
        color: 0.0,
        alpha_threshold: 0,
        is_billboard: false,
        is_grass: false,
        base_name: String::new(),
        base_flags: 0,
        material_name: String::new(),
        full_model: String::new(),
        lod_models: [Some(mesh_path(name)), None, None, None],
        part_transform: identity_part_transform(),
        part_scale: 1.0,
        material_swap: swap.clone(),
        hideable_by_id: false,
    };
    // Unretained: the shared NIF cache would hold every decoded model of a target until the end of the load.
    let shapes = parse_nif_unretained(&stat, 0, ctx).unwrap_or_default();
    let shapes = shapes
        .into_iter()
        // Effect shaders are forward-drawn and decals blend onto the G-buffer without depth: neither is a surface.
        .filter(|s| s.shader_type != ShaderKind::Effect && !s.flags.contains(ShapeFlags::IS_DECAL))
        .filter(|s| s.geometry.num_triangles() > 0)
        .map(|s| {
            let t = s.node_transform;
            let g = &s.geometry;
            let n = g.vertices.len();
            let vertices = g
                .vertices
                .iter()
                .map(|v| {
                    let v = v.map(|c| c * s.node_scale);
                    std::array::from_fn(|i| t[i][0] * v[0] + t[i][1] * v[1] + t[i][2] * v[2] + t[i][3])
                })
                .collect();
            let normals = if g.normals.len() == n {
                g.normals.iter().map(|v| std::array::from_fn(|i| t[i][0] * v[0] + t[i][1] * v[1] + t[i][2] * v[2])).collect()
            } else {
                Vec::new()
            };
            let uvs = if g.uvcoords.len() == n {
                g.uvcoords.iter().map(|uv| [uv[0] * s.uv_scale[0] + s.uv_offset[0], uv[1] * s.uv_scale[1] + s.uv_offset[1]]).collect()
            } else {
                vec![[0.0; 2]; n]
            };
            let colors = if s.flags.contains(ShapeFlags::HAS_VERTEX_COLOR) && g.vertex_colors.len() == n {
                let bytes = g.vertex_colors.iter().any(|c| c[..3].iter().any(|&v| v > 1.5));
                g.vertex_colors.iter().map(|c| [c[0], c[1], c[2]].map(|v| if bytes { v / 255.0 } else { v }.clamp(0.0, 1.0))).collect()
            } else {
                Vec::new()
            };
            Shape {
                vertices,
                normals,
                uvs,
                colors,
                triangles: g.triangles.clone(),
                diffuse: s.textures[0].clone(),
                alpha_threshold: (s.flags.contains(ShapeFlags::IS_ALPHA) && s.alpha_threshold > 0).then_some(s.alpha_threshold),
                two_sided: s.flags.contains(ShapeFlags::IS_DOUBLE_SIDED),
            }
        })
        .collect();
    let (collision, passes_through, moving) = load_collision(name, &ctx.paths.data_dirs).unwrap_or_default();
    Model { shapes, collision, passes_through, moving }
}

fn binary_data(value: Option<&NifValue>) -> Option<Vec<u8>> {
    let Some(NifValue::Struct(fields)) = value else { return None };
    match fields.get("Data")? {
        NifValue::Array(items) => items.iter().map(|v| u8::try_from(v.as_i64()).ok()).collect(),
        NifValue::Bytes(bytes) => Some(bytes.clone()),
        _ => None,
    }
}

/// `ClassifyPlacementHit`'s pass-through layers (RE::COL_LAYER): trigger and volume classes, then actor bodies.
fn placement_passes_through(layer: u32) -> bool {
    matches!(layer, 12 | 15 | 16 | 18 | 21 | 22 | 23 | 24 | 27 | 34 | 35 | 36 | 37 | 8 | 30 | 32 | 33)
}

/// One NAVM's NVNM triangles; NAVM vertices are already world space.
fn navmesh_triangles(nvnm: Option<&[u8]>) -> Vec<[[f32; 3]; 3]> {
    let Some(payload) = nvnm.and_then(|bytes| esp_authoring_core::nvnm::parse_nvnm(bytes).ok()) else { return Vec::new() };
    let vertex = |i: u16| payload.vertices.get(usize::from(i)).map(|v| [v.x, v.y, v.z]);
    payload
        .triangles
        .iter()
        .filter_map(|t| Some([vertex(t.vertices[0])?, vertex(t.vertices[1])?, vertex(t.vertices[2])?]))
        .collect()
}

/// The NIF's solid Havok triangles, and whether any body was left out as pass-through.
fn load_collision(name: &str, sources: &[PathBuf]) -> Result<(Vec<([f32; 3], [f32; 3], [f32; 3])>, bool, bool)> {
    let asset = lodgen_native::asset_source::resolve(sources, &mesh_path(name)).context("model not found")?;
    let bytes = lodgen_native::asset_source::read(sources, &asset)?;
    let nif = NifFile::from_bytes(&bytes, None).map_err(|e| anyhow::anyhow!("{e:?}"))?;
    let parents = nif.parent_map();
    let (mut triangles, mut passes_through, mut moving) = (Vec::new(), false, false);
    for owner in &nif.blocks {
        let Some(collision) = owner.get_field("Collision Object").map(ref_id).filter(|&id| id >= 0) else { continue };
        let Some(object) = nif.blocks.get(collision as usize).filter(|b| b.type_name == "bhkNPCollisionObject") else {
            continue;
        };
        let Some(system) = object.get_field("Data").map(ref_id).and_then(|id| nif.blocks.get(usize::try_from(id).ok()?)) else {
            continue;
        };
        let Some(blob) = binary_data(system.get_field("Binary Data")) else { continue };
        let body = object.get_field("Body ID").map(NifValue::as_i64).and_then(|b| usize::try_from(b).ok());
        // shortcut: the body's layer stands for every shape of it (a compressed mesh's per-material layers are not
        // read); upgrade if a mesh mixes a solid layer with a trigger-class one.
        let motions = previs_native::havok_mesh::body_motions(&blob).unwrap_or_default();
        moving |= motions.iter().any(|(_, motion)| motion.is_some());
        let layers: Vec<u32> = motions.into_iter().map(|(l, _)| l).collect();
        let bodies: Vec<Option<usize>> = match body {
            Some(b) => vec![Some(b)],
            None if layers.len() > 1 => (0..layers.len()).map(Some).collect(),
            None => vec![None],
        };
        let solid = |b: Option<usize>| layers.get(b.unwrap_or(0)).is_none_or(|&layer| !placement_passes_through(layer));
        let solid_bodies: Vec<Option<usize>> = bodies.iter().copied().filter(|&b| solid(b)).collect();
        passes_through |= solid_bodies.len() < bodies.len();
        let meshes: Vec<_> = solid_bodies
            .into_iter()
            .filter_map(|b| havok_native::collision::preview::extract_preview_meshes_from_blob(&blob, HAVOK_SCALE, b).ok())
            .flatten()
            .collect();
        let node = nif.world_transform_in(&parents, owner.block_id);
        let place = |v: [f32; 3]| node.apply(v.map(f64::from)).map(|c| c as f32);
        for mesh in meshes {
            for t in &mesh.triangles {
                let corner = |i: u32| mesh.vertices.get(i as usize).copied().map(place);
                if let (Some(a), Some(b), Some(c)) = (corner(t[0]), corner(t[1]), corner(t[2])) {
                    triangles.push((a, b, c));
                }
            }
        }
    }
    Ok((triangles, passes_through, moving))
}

//! `LodlSource`, what the writer needs from a landscape source. Fallout 4 LAND records and a Fallout 76 `.btd`
//! both implement it; the writer knows about neither.

use crate::water::{SlopedWater, StaticTops};

/// One cell's planes at the source's native rate, `spc * spc` words each, row 0 south, packed as the file stores
/// them. An empty `c` reads 0xFFFF and an empty `g` reads 0.
#[derive(Clone, Debug, Default)]
pub struct CellPlanes {
    pub h: Vec<u16>,
    pub a: Vec<u16>,
    pub c: Vec<u16>,
    pub g: Vec<u16>,
}

pub type SourceFlowFn = dyn Fn(i64, i64) -> Option<(f32, f32)> + Sync;
pub type StaticTopsFn = dyn Fn(&dyn Fn(i32, i32) -> bool, &mut StaticTops) -> bool + Sync;

pub trait LodlSource: Sync {
    fn edid(&self) -> &str;
    /// Inclusive cell bounds as (min_x, min_y, max_x, max_y).
    fn bounds(&self) -> (i32, i32, i32, i32);
    /// Native samples a cell edge (32 from FO4 LAND, 128 from a `.btd`).
    fn spc(&self) -> i32;
    fn default_land(&self) -> f32;
    /// The worldspace's own water as (WATR form, height).
    fn default_water(&self) -> (u32, f32);
    /// A version-5 file's plugin table: the masters, then the plugin itself. Every form this source returns is then
    /// local, its top byte indexing this list. Empty = runtime ids, version <= 4.
    fn plugins(&self) -> Vec<String> {
        Vec::new()
    }

    /// Height range in world units; None = no landscape in this cell.
    fn range(&self, cx: i32, cy: i32) -> Option<(f32, f32)>;
    fn has_colour(&self, _cx: i32, _cy: i32) -> bool {
        false
    }
    /// Quadrant `q`: [0..5] the five strongest layer LTEX forms (0 = unused), [5] the base. Forms, not indices.
    fn quad_forms(&self, cx: i32, cy: i32, q: i32) -> [u32; 6];
    /// Quadrant `q`'s ground cover forms, up to 8 (0 = unused slot).
    fn quad_gcvr(&self, _cx: i32, _cy: i32, _q: i32) -> Vec<u32> {
        Vec::new()
    }
    /// The cell's planes, given its 24 quadrant slots (6 a quadrant, in q order) resolved to LTEX forms (0 = unused).
    fn planes(&self, cx: i32, cy: i32, slot_forms: &[u32; 24], quantum: f32) -> Option<CellPlanes>;
    /// The cell's water as (height, WATR form).
    fn water(&self, cx: i32, cy: i32) -> Option<(f32, u32)>;
    /// Range of the samples a landless cell inherits across a shared VHGT edge; None = it inherits nothing.
    fn edge_range(&self, _cx: i32, _cy: i32) -> Option<(f32, f32)> {
        None
    }
    /// Range of a landless cell's filled heights; None = not filled.
    fn fill_range(&self, _cx: i32, _cy: i32) -> Option<(f32, f32)> {
        None
    }
    /// Placed water meshes that are not flat. Used only when bodies are written.
    fn sloped_water(&self) -> &[SlopedWater] {
        &[]
    }
    fn placed_water_note(&self) -> String {
        String::new()
    }

    /// The WATR form's NAM0 linear velocity (X, Y); None = unavailable.
    fn velocity(&self, _form: u32) -> Option<(f32, f32)> {
        None
    }
    fn source_flow(&self) -> Option<&SourceFlowFn> {
        None
    }
    /// The statics' tops for the sky plane, over this source's cell bounds.
    fn static_tops(&self) -> Option<&StaticTopsFn> {
        None
    }
}

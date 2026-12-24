//! Projected decals (`PDCL`) as FO4 texture sets: a placed FO4 decal is a `REFR` whose base is a `TXST` with `DODT`.
//!
//! Starfield projects along the ref's local +Z with the image's top at -Y and keeps the box in `XCDD` (metres); FO4
//! projects along +Y with the top at +Z, and scales the texture set's own size by `XPDD`. The texture set gets its
//! material later: FO4 cannot sample a layered `.mat`, so `conversion::phase::starfield_decals` bakes a BGSM for it.

use conv_core::plugin::Plugin;
use conv_rules_fo76::translate::fields::{edit, put, take, Entry};
use conv_translate::driver::{Cand, Step};
use conv_translate::world::{Outcome, World};
use rustc_hash::FxHashMap;

use super::material_swap::{clean, material_path_form, source_raw};
use super::util::{f32_at, u32_at, STARFIELD_METERS_TO_FO4_UNITS};

pub const DECAL_WITHOUT_MATERIAL: &str = "starfield_decal_without_material";
/// What most vanilla FO4 decals use: shininess 1, parallax scale 1, 4 passes, alpha blended without subtextures, threshold 127.
const FO4_DODT_TAIL: [u8; 16] = [0, 0, 0x80, 0x3F, 0, 0, 0x80, 0x3F, 4, 0x0A, 127, 0, 255, 255, 255, 0];
/// FO4 keeps the depth on the texture set, so it must reach the surface of every ref: vanilla puddles use 64, wall stains 215.
const FO4_DECAL_DEPTH: (f32, f32) = (64.0, 215.0);

/// The `.mat` path (no `Materials\` root) of a `PDCL`.
pub fn material(source: &Plugin, pdcl: u32) -> Option<String> {
    let path_form = source.read(pdcl)?.first(b"DODT").filter(|d| d.len() == 4).map(|d| u32_at(d, 0))?;
    let path = material_path_form(source.read(path_form).filter(|r| r.sig == *b"MTPT")?.first(b"REFL")?)?;
    Some(clean(&path))
}

/// `(width, height, depth)` in metres.
fn authored_size(source: &Plugin, pdcl: u32) -> Option<[f32; 3]> {
    let rec = source.read(pdcl)?;
    let d = rec.first(b"DATA").filter(|d| d.len() >= 20)?;
    let size = [f32_at(d, 0), f32_at(d, 8), f32_at(d, 16)];
    (size[0] > 0.0 && size[1] > 0.0).then_some(size)
}

pub fn step(world: &World) -> Step {
    let source = world.source.clone();
    let decals: FxHashMap<u32, [f32; 3]> =
        source.form_ids(b"PDCL").iter().filter(|&&raw| material(&source, raw).is_some()).filter_map(|&raw| Some((raw, authored_size(&source, raw)?))).collect();
    Box::new(move |world, c| match &c.rec.sig {
        b"PDCL" => match source_raw(world, c.source).and_then(|raw| decals.get(&raw)) {
            Some(size) => to_texture_set(c, *size),
            None => Outcome::drop(DECAL_WITHOUT_MATERIAL, "PDCL names no material or has no size"),
        },
        b"REFR" => {
            let size = super::placed_picks::base_raw(world, c).and_then(|raw| decals.get(&raw));
            if let Some(size) = size {
                place(c, *size);
            }
            Outcome::KEEP
        }
        b"TXST" => {
            // 24 bytes in Starfield, 36 in FO4; the map passes the ones made here.
            edit(c, |entries| entries.retain(|e| !e.is(b"DODT")));
            Outcome::KEEP
        }
        _ => Outcome::KEEP,
    })
}

fn to_texture_set(c: &mut Cand, [width, height, depth]: [f32; 3]) -> Outcome {
    let mut out: Vec<Entry> = take(c).into_iter().filter(|e| e.is(b"EDID")).collect();
    out.push(Entry::bytes(b"OBND", &[0; 12]));
    let [width, height, depth] = [width, height, depth].map(|v| v * STARFIELD_METERS_TO_FO4_UNITS);
    let mut dodt: Vec<u8> = [width, width, height, height, depth.clamp(FO4_DECAL_DEPTH.0, FO4_DECAL_DEPTH.1)].iter().flat_map(|v| v.to_le_bytes()).collect();
    dodt.extend(FO4_DODT_TAIL);
    out.push(Entry::bytes(b"DODT", &dodt[..]));
    c.rec.sig = *b"TXST";
    c.rec.flags = 0;
    put(c, out);
    Outcome::KEEP
}

fn place(c: &mut Cand, [width, height, _]: [f32; 3]) {
    let mut entries = take(c);
    let pair = |sig: &[u8; 4]| entries.iter().find(|e| e.is(sig)).and_then(Entry::raw).filter(|b| b.len() >= 8).map(|b| [f32_at(b, 0), f32_at(b, 4)]);
    let scale = pair(b"XCDD").map(|box_size| [box_size[0] / width, box_size[1] / height]).or_else(|| pair(b"XPDD")).filter(|s| s.iter().all(|v| v.is_finite() && *v > 0.0)).unwrap_or([1.0; 2]);
    entries.retain(|e| !matches!(&e.sig, b"XCDD" | b"XPDD" | b"XPDO"));
    if let Some(at) = entries.iter().position(|e| e.is(b"DATA")) {
        if let Some(data) = entries[at].raw_mut().filter(|d| d.len() == 24) {
            let turned = fo4_decal_rotation([f32_at(data, 12), f32_at(data, 16), f32_at(data, 20)]);
            for (axis, angle) in turned.iter().enumerate() {
                data[12 + axis * 4..16 + axis * 4].copy_from_slice(&angle.to_le_bytes());
            }
        }
        entries.insert(at, Entry::bytes(b"XPDD", &scale.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>()));
    }
    put(c, entries);
}

/// The Euler angles whose local +Y and +Z are the given rotation's +Z and -Y, in the engines' shared convention
/// (the placed matrix is the transpose of `Rz·Ry·Rx`).
fn fo4_decal_rotation(angles: [f32; 3]) -> [f32; 3] {
    let [(sx, cx), (sy, cy), (sz, cz)] = angles.map(|a| f64::from(a).sin_cos());
    // Rows are the local axes in world space.
    let x = [cz * cy, cz * sy * sx - sz * cx, cz * sy * cx + sz * sx];
    let y = [-(sz * cy), -(sz * sy * sx + cz * cx), -(sz * sy * cx - cz * sx)];
    let z = [-sy, cy * sx, cy * cx];
    let (right, forward, up) = (x, z, y);
    let sin_y = (-up[0]).clamp(-1.0, 1.0);
    let turned = if sin_y.abs() < 0.999_999 {
        [up[1].atan2(up[2]), sin_y.asin(), forward[0].atan2(right[0])]
    } else {
        [0.0, sin_y.asin(), (-right[1]).atan2(forward[1])]
    };
    turned.map(|a| a as f32)
}

#[cfg(test)]
mod tests {
    use std::f32::consts::{FRAC_PI_2, PI};
    use std::sync::Arc;

    use super::*;
    use crate::translate::records::tests::cand;
    use crate::translate::resources::tests::{rec, z};
    use conv_translate::site::SiteKind;
    use conv_translate::world::RunConfig;

    /// World-space local axes of a placement: rows of `Rz·Ry·Rx`.
    fn axes([x, y, z]: [f32; 3]) -> [[f32; 3]; 3] {
        let ((sx, cx), (sy, cy), (sz, cz)) = (x.sin_cos(), y.sin_cos(), z.sin_cos());
        [
            [cz * cy, cz * sy * sx - sz * cx, cz * sy * cx + sz * sx],
            [sz * cy, sz * sy * sx + cz * cx, sz * sy * cx - cz * sx],
            [-sy, cy * sx, cy * cx],
        ]
    }

    #[test]
    fn a_decal_keeps_its_projection_and_image_axes() {
        for angles in [[PI, 0.0, 0.7], [FRAC_PI_2, 0.0, 0.0], [-FRAC_PI_2, 0.8, 2.0], [0.0, 0.0, 1.0], [0.4, -1.1, 5.0], [0.0, FRAC_PI_2, 0.3], [PI, 0.0, FRAC_PI_2]] {
            let (sf, fo4) = (axes(angles), axes(fo4_decal_rotation(angles)));
            for i in 0..3 {
                assert!((fo4[0][i] - sf[0][i]).abs() < 1e-3, "right {angles:?}");
                assert!((fo4[1][i] - sf[2][i]).abs() < 1e-3, "projection {angles:?}");
                assert!((fo4[2][i] + sf[1][i]).abs() < 1e-3, "image up {angles:?}");
            }
        }
        assert!(axes(fo4_decal_rotation([PI, 0.0, 0.7]))[1][2] < -0.99, "a floor decal projects down");
    }

    fn material_form(path: &str) -> Vec<u8> {
        let mut object = 0u32.to_le_bytes().to_vec();
        object.extend((path.len() as u16 + 1).to_le_bytes());
        object.extend(z(path));
        let chunk = |tag: &[u8; 4], data: &[u8]| [tag.as_slice(), &(data.len() as u32).to_le_bytes(), data].concat();
        [chunk(b"BETH", &[4, 0, 0, 0, 1, 0, 0, 0]), chunk(b"OBJT", &object)].concat()
    }

    #[test]
    fn a_projected_decal_becomes_a_texture_set_sized_by_its_refs() {
        let size: Vec<u8> = [2.0f32, 8.0, 4.0, 8.0, 0.5, 72.0].iter().flat_map(|v| v.to_le_bytes()).collect();
        let source = Plugin::from_records(
            "Starfield.esm",
            &[],
            &[
                rec(b"PDCL", 0x100, &[(b"DODT", 0x200u32.to_le_bytes().to_vec()), (b"DATA", size.clone())]),
                rec(b"PDCL", 0x101, &[(b"DATA", size)]),
                rec(b"MTPT", 0x200, &[(b"REFL", material_form("Decals\\Dirt01.mat"))]),
            ],
        )
        .unwrap();
        assert_eq!(material(&source, 0x100).as_deref(), Some("Decals\\Dirt01.mat"));
        let config = RunConfig { source_game: "starfield".into(), target_game: "fo4".into(), output_plugin: "Out.esm".into(), target_localized: false };
        let world = World::new(config, Arc::new(source), false, Default::default(), Vec::new(), Vec::new()).unwrap();
        let step = step(&world);
        let key = |raw| world.source_key(raw).unwrap();

        let mut decal = cand(b"PDCL", vec![Entry::str(b"EDID", "proj_Dirt"), Entry::bytes(b"DATA", &[0; 24])]);
        decal.source = key(0x100);
        let outcome = step(&world, &mut decal);
        assert!(decal.apply(outcome));
        assert_eq!((decal.rec.sig, decal.rec.subs.len()), (*b"TXST", 3));
        let dodt = &decal.rec.subs[2].data;
        assert_eq!((dodt.len(), f32_at(dodt, 0), f32_at(dodt, 12), f32_at(dodt, 16)), (36, 2.0 * STARFIELD_METERS_TO_FO4_UNITS, 4.0 * STARFIELD_METERS_TO_FO4_UNITS, 64.0));

        let floats = |v: &[f32]| v.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>();
        let mut placed = cand(b"REFR", vec![Entry::fk(b"NAME", key(0x100)), Entry::bytes(b"XPDD", &[0; 16]), Entry::bytes(b"XCDD", &floats(&[3.0, 2.0, 0.5])), Entry::bytes(b"DATA", &floats(&[1.0, 2.0, 3.0, PI, 0.0, 0.0]))]);
        step(&world, &mut placed);
        assert_eq!(placed.rec.subs.iter().map(|s| s.sig).collect::<Vec<_>>(), [*b"NAME", *b"XPDD", *b"DATA"]);
        assert_eq!(placed.rec.subs[1].data, floats(&[1.5, 0.5]), "the ref's box over the texture set's size");
        assert!(matches!(placed.rec.sites[0].kind, SiteKind::FormRef(k) if k == key(0x100)));

        let mut texture_set = cand(b"TXST", vec![Entry::bytes(b"DODT", &[0; 24])]);
        step(&world, &mut texture_set);
        assert!(texture_set.rec.subs.is_empty(), "Starfield's shorter decal data");

        let mut bare = cand(b"PDCL", vec![]);
        bare.source = key(0x101);
        let outcome = step(&world, &mut bare);
        assert!(!bare.apply(outcome));
    }
}

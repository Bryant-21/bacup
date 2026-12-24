//! FO4 decals and cables. A FO4 decal is a placed `TXST` with decal data (`DODT`); Starfield places a `PDCL` naming a
//! material path form (`MTPT`). Each decal TXST becomes a `PDCL` at its own FormKey, with a generated `MTPT`
//! ([`seed_material_forms`], [`emit_material_forms`]) for the `.mat` its material converts to; one with loose texture slots
//! gets a material of its own ([`TEXTURE_SET_MATERIAL`] tells the asset planner). `BNDS` cables name an `MTPT` the same way.
//!
//! FO4 projects a decal along the ref's local +Y with +Z up, Starfield along +Z with -Y up, so a placed decal turns.

use conv_core::converter_ids::{form, ConverterKey};
use conv_core::error::ConversionError;
use conv_core::plugin::Rec;
use conv_rules_fo76::translate::fields::{edit, put, take, Entry};
use conv_translate::driver::mapper::{Mapper, MapperState};
use conv_translate::driver::Cand;
use conv_translate::emit::Emitter;
use conv_translate::rec::TRec;
use conv_translate::site::{FormKey, SiteKind};
use conv_translate::world::{Decision, Outcome, World};
use rustc_hash::{FxHashMap, FxHashSet};

use super::material_swap::swap_key;
use super::relayout::{f32_at, fitted, u32_at, FO4_TO_SF_SPATIAL, SF_FORM_VERSION};

/// Decision: a decal, cable or landscape material nothing else names. The message is JSON: `material` (the FO4 `.bgsm`
/// path under `materials`), `decal` and, for a texture set without one, `textures` (its `TX00`..`TX07`) and `alpha` (its `DODT` flags and
/// threshold).
pub const TEXTURE_SET_MATERIAL: &str = "starfield_texture_set_material";

const MATERIAL_FORMS: &str = "fo4_starfield/material-forms";
/// FO4 TXST → its generated MTPT.
type MaterialForms = FxHashMap<FormKey, FormKey>;

/// `Starfield.esm` `SplineWireBlack01_Path`.
const SF_BLACK_WIRE_MATERIAL: u32 = 0x06_A435;
/// The cut-off angle of every vanilla PDCL sample.
const SF_DECAL_CUTOFF: [u8; 4] = [0x7B, 0x14, 0x91, 0x42];

fn text(rec: &Rec, sig: &[u8; 4]) -> Option<String> {
    let d = rec.first(sig)?;
    let text = String::from_utf8_lossy(d.strip_suffix(&[0]).unwrap_or(d)).trim().to_string();
    (!text.is_empty()).then_some(text)
}

/// The FO4 material path a texture set shows (under `materials`), its own or the one made from its texture slots.
fn material_path(rec: &Rec) -> Option<String> {
    text(rec, b"MNAM").or_else(|| {
        text(rec, b"TX00")?;
        let name = text(rec, b"EDID").unwrap_or_else(|| format!("{:06X}", rec.form_id & 0x00FF_FFFF));
        Some(format!("fo4texturesets\\{}.bgsm", name.to_ascii_lowercase()))
    })
}

fn material_decision(rec: &Rec) -> Option<Decision> {
    let material = material_path(rec)?;
    let mut message = serde_json::json!({ "material": material, "decal": is_decal(rec) });
    if !rec.has(b"MNAM") {
        let slots: Vec<String> = (0..8u8).map(|n| text(rec, &[b'T', b'X', b'0', b'0' + n]).unwrap_or_default()).collect();
        message["textures"] = serde_json::json!(slots);
        if let Some(d) = rec.first(b"DODT").filter(|d| d.len() >= 32) {
            message["alpha"] = serde_json::json!([d[29], u16::from_le_bytes([d[30], d[31]])]);
        }
    }
    Some(Decision { kind: TEXTURE_SET_MATERIAL, message: message.to_string() })
}

fn is_decal(rec: &Rec) -> bool {
    rec.sig == *b"TXST" && rec.first(b"DODT").is_some_and(|d| d.len() >= 20)
}

/// A generated MTPT for every decal and cable texture set with a material.
pub fn seed_material_forms(world: &mut World, state: &mut MapperState) -> Result<usize, ConversionError> {
    let source = &world.source;
    let cables: FxHashSet<u32> = source.form_ids(b"BNDS").iter().filter_map(|raw| source.read(*raw)?.first(b"TNAM").filter(|d| d.len() >= 4).map(|d| u32_at(d, 0))).collect();
    let sets: Vec<FormKey> = source
        .form_ids(b"TXST")
        .iter()
        .filter(|raw| source.read(**raw).is_some_and(|rec| (is_decal(&rec) || cables.contains(raw)) && material_path(&rec).is_some()))
        .filter_map(|raw| world.source_key(*raw))
        .collect();
    if sets.is_empty() {
        return Ok(0);
    }
    // Generated ids must not take a source id the run preserves.
    state.reserved.extend(world.source.all_form_ids().map(|raw| raw & 0x00FF_FFFF));
    let scratch = FormKey { plugin: world.names.intern("__b21_scratch__"), local: 0 };
    let mut mapper = Mapper { state, map: &mut world.mapper };
    let forms = sets
        .into_iter()
        .map(|t| {
            let id = mapper.allocate_keyed(scratch, &ConverterKey::new("MTPT.texture_set", form(world.names.name(t.plugin), t.local)));
            mapper.map.remove(&scratch);
            Ok((t, id?))
        })
        .collect::<Result<MaterialForms, ConversionError>>()?;
    let count = forms.len();
    world.registries.insert(MATERIAL_FORMS, vec![forms]);
    Ok(count)
}

fn material_form(world: &World, set: FormKey) -> Option<FormKey> {
    world.registries.try_get::<MaterialForms>(MATERIAL_FORMS)?.first()?.get(&set).copied()
}

/// `BGSMaterialPathForm`: `BETH`, `STRT`, `TYPE` and `CLAS` are the same bytes in all 877 vanilla MTPTs.
const PATH_FORM_HEAD: &[u8] = b"BETH\x08\0\0\0\x04\0\0\0\x05\0\0\0STRT\x1D\0\0\0BGSMaterialPathForm\0Material\0TYPE\x04\0\0\0\x01\0\0\0CLAS\x18\0\0\0\0\0\0\0\0\0\0\0\0\0\x01\0\x14\0\0\0\x02\xFF\xFF\xFF\x18\x01\x08\0";

pub fn material_path_blob(mat: &str) -> Vec<u8> {
    let object = [&[0; 4][..], &((mat.len() + 1) as u16).to_le_bytes(), mat.as_bytes(), &[0]].concat();
    [PATH_FORM_HEAD, b"OBJT", &(object.len() as u32).to_le_bytes(), &object].concat()
}

pub fn emit_material_forms(world: &World, out: &mut conv_core::world::World, emitter: &mut Emitter) -> Result<usize, ConversionError> {
    let Some(forms) = world.registries.try_get::<MaterialForms>(MATERIAL_FORMS).and_then(|f| f.first()) else { return Ok(0) };
    let mut rows: Vec<(FormKey, Rec)> = world
        .source
        .form_ids(b"TXST")
        .iter()
        .filter_map(|raw| Some((*forms.get(&world.source_key(*raw)?)?, world.source.read(*raw)?)))
        .collect();
    rows.sort_by_key(|(key, _)| *key);
    let count = rows.len();
    for (key, set) in rows {
        let Some(material) = material_path(&set) else { continue };
        let name = text(&set, b"EDID").unwrap_or_else(|| format!("{:06X}", set.form_id & 0x00FF_FFFF));
        let head = TRec { sig: *b"MTPT", key, flags: 0, version_control: 0, form_version: SF_FORM_VERSION, version2: 0, subs: Vec::new(), sites: Vec::new(), warnings: Vec::new() };
        let mut c = Cand::new(key, head, Vec::new());
        put(&mut c, vec![Entry::str(b"EDID", &format!("{name}_FO4Path")), Entry::bytes(b"REFL", &material_path_blob(&swap_key(&material)))]);
        out.try_add(emitter.bind(&world.names, &c.rec, c.rec.subs.clone(), &c.rec.sites))?;
    }
    Ok(count)
}

/// `pre`: a decal TXST → `PDCL`; a cable announces its rope texture set's material, a land texture names its own. Their `DODT`/`MNAM` form slots hold
/// zero until [`link_material_forms`].
pub fn material_users(world: &World, c: &mut Cand) -> Outcome {
    match &c.rec.sig {
        b"TXST" => {
            let Some(rec) = source_rec(world, c.source).filter(is_decal) else { return Outcome::KEEP };
            let d = rec.first(b"DODT").unwrap();
            let metres = |at: usize| f32_at(d, at) * FO4_TO_SF_SPATIAL;
            let size = [metres(0), metres(4), metres(8), metres(12), metres(16)];
            c.decisions.extend(material_decision(&rec));
            c.rec.sig = *b"PDCL";
            let mut out: Vec<Entry> = take(c).into_iter().filter(|e| e.is(b"EDID")).collect();
            let half = [size[1] / 2.0, size[3] / 2.0, size[4] / 2.0];
            out.push(fitted(b"OBND", half.iter().map(|v| -v).chain(half).flat_map(f32::to_le_bytes).collect()));
            out.push(fitted(b"ODTY", vec![0; 4]));
            out.push(fitted(b"DODT", vec![0; 4]));
            out.push(fitted(b"DATA", size.iter().flat_map(|v| v.to_le_bytes()).chain(SF_DECAL_CUTOFF).collect()));
            put(c, out);
        }
        b"BNDS" => {
            let set = linked(world, c, b"TNAM");
            c.decisions.extend(set.as_ref().and_then(material_decision));
            edit(c, |entries| {
                entries.retain(|e| !e.is(b"TNAM"));
                entries.push(fitted(b"ODTY", vec![0; 4]));
                entries.push(fitted(b"MNAM", vec![0; 4]));
            });
        }
        // The land texture's `.mat`, on all but one vanilla LTEX.
        b"LTEX" => {
            let Some(set) = linked(world, c, b"TNAM") else { return Outcome::KEEP };
            c.decisions.extend(material_decision(&set));
            if let Some(material) = material_path(&set) {
                edit(c, |entries| entries.push(Entry::str(b"BNAM", &format!("Materials\\{}", swap_key(&material)))));
            }
        }
        _ => {}
    }
    Outcome::KEEP
}

/// The source record a FormID subrecord points at.
fn linked(world: &World, c: &Cand, sig: &[u8; 4]) -> Option<Rec> {
    let at = c.rec.subs.iter().position(|s| s.sig == *sig)?;
    let key = c.rec.sites_in(at).find_map(|s| match &s.kind {
        SiteKind::FormRef(key) => Some(*key),
        _ => None,
    })?;
    source_rec(world, key)
}

fn source_rec(world: &World, key: FormKey) -> Option<Rec> {
    world.source.read(super::location::source_raw(world, key)?)
}

/// `post`: the form slots, once the mapper is done with the record (the keys are the output's own or Starfield.esm's).
pub fn link_material_forms(world: &World, c: &mut Cand) -> Outcome {
    let (sig, form) = match &c.rec.sig {
        b"PDCL" => (b"DODT", material_form(world, c.source)),
        b"BNDS" => {
            let rope = source_rec(world, c.source).and_then(|r| r.first(b"TNAM").map(|d| u32_at(d, 0))).and_then(|raw| material_form(world, world.source_key(raw)?));
            (b"MNAM", rope.or_else(|| Some(FormKey { plugin: world.names.get("Starfield.esm")?, local: SF_BLACK_WIRE_MATERIAL })))
        }
        _ => return Outcome::KEEP,
    };
    if let Some(form) = form {
        edit(c, |entries| entries.iter_mut().filter(|e| e.is(sig)).for_each(|e| *e = Entry::fk(sig, form)));
    }
    Outcome::KEEP
}

/// The base object of a placed ref.
pub(super) fn base_of(world: &World, c: &Cand) -> Option<Rec> {
    linked(world, c, b"NAME")
}

/// Whether a placed ref's base TXST carries decal data: without it nothing is projected.
pub fn placeable(rec: &Rec) -> bool {
    rec.sig != *b"TXST" || is_decal(rec)
}

type Mat3 = [[f64; 3]; 3];

fn mul(a: &Mat3, b: &Mat3) -> Mat3 {
    std::array::from_fn(|r| std::array::from_fn(|c| (0..3).map(|k| a[r][k] * b[k][c]).sum()))
}

/// Ref angles are clockwise, z applied first.
fn from_angles([x, y, z]: [f32; 3]) -> Mat3 {
    let [(sx, cx), (sy, cy), (sz, cz)] = [x, y, z].map(|a| (-f64::from(a)).sin_cos());
    let rx = [[1.0, 0.0, 0.0], [0.0, cx, -sx], [0.0, sx, cx]];
    let ry = [[cy, 0.0, sy], [0.0, 1.0, 0.0], [-sy, 0.0, cy]];
    let rz = [[cz, -sz, 0.0], [sz, cz, 0.0], [0.0, 0.0, 1.0]];
    mul(&rx, &mul(&ry, &rz))
}

fn to_angles(m: &Mat3) -> [f32; 3] {
    let y = m[0][2].clamp(-1.0, 1.0).asin();
    let (x, z) = if m[0][2].abs() < 0.999_999 { ((-m[1][2]).atan2(m[2][2]), (-m[0][1]).atan2(m[0][0])) } else { (m[2][1].atan2(m[1][1]), 0.0) };
    [x, y, z].map(|a| -a as f32)
}

/// Starfield's decal axes in FO4's: x is x, y is -z, z is y.
const FO4_AXES: Mat3 = [[1.0, 0.0, 0.0], [0.0, 0.0, 1.0], [0.0, -1.0, 0.0]];

fn turned(angles: [f32; 3]) -> [f32; 3] {
    to_angles(&mul(&from_angles(angles), &FO4_AXES))
}

/// `pre`: a placed decal's size and direction, and any ref's cable shape.
pub fn placed(world: &World, c: &mut Cand) -> Outcome {
    if c.rec.sig != *b"REFR" {
        return Outcome::KEEP;
    }
    if c.rec.subs.iter().any(|s| s.sig == *b"XBSD") {
        edit(c, |entries| entries.iter_mut().filter(|e| e.is(b"XBSD")).for_each(|e| *e = fitted(b"XBSD", cable(&e.data))));
    }
    let base = base_of(world, c).filter(is_decal);
    if base.is_none() && !c.rec.subs.iter().any(|s| s.sig == *b"XPDD") {
        return Outcome::KEEP;
    }
    edit(c, |entries| {
        let scale = entries.iter().position(|e| e.is(b"XPDD")).map(|at| entries.remove(at)).filter(|e| e.data.len() >= 8).map_or([1.0, 1.0], |e| [f32_at(&e.data, 0), f32_at(&e.data, 4)]);
        let Some(base) = &base else { return };
        let d = base.first(b"DODT").unwrap();
        // FO4 picks a size between the bounds for each decal it spawns; a placed one keeps the middle.
        let size = |at: usize, scale: f32| (f32_at(d, at) + f32_at(d, at + 4)) / 2.0 * scale * FO4_TO_SF_SPATIAL;
        let extent = [size(0, scale[0]), size(8, scale[1]), f32_at(d, 16) * FO4_TO_SF_SPATIAL];
        entries.push(fitted(b"XPDD", [1.0f32, 1.0, 1.0].iter().flat_map(|v| v.to_le_bytes()).chain([1, 0, 0, 0]).collect()));
        entries.push(fitted(b"XCDD", extent.iter().flat_map(|v| v.to_le_bytes()).collect()));
        if let Some(e) = entries.iter_mut().find(|e| e.is(b"DATA") && e.data.len() >= 24) {
            let angles = turned([f32_at(&e.data, 12), f32_at(&e.data, 16), f32_at(&e.data, 20)]);
            for (axis, angle) in angles.iter().enumerate() {
                e.data[12 + axis * 4..16 + axis * 4].copy_from_slice(&angle.to_le_bytes());
            }
        }
    });
    Outcome::KEEP
}

/// `XBSD`: slack is a ratio; the thickness goes from units to Starfield's centimetres (2 on most vanilla wires), the half
/// extents to metres.
fn cable(fo4: &[u8]) -> Vec<u8> {
    let mut src = fo4.to_vec();
    src.resize(24, 0);
    let scales = [1.0, FO4_TO_SF_SPATIAL * 100.0, FO4_TO_SF_SPATIAL, FO4_TO_SF_SPATIAL, FO4_TO_SF_SPATIAL];
    let mut out: Vec<u8> = scales.iter().enumerate().flat_map(|(i, by)| (f32_at(&src, i * 4) * by).to_le_bytes()).collect();
    // Vanilla FO4 carries more floats after the first 20 bytes; the wind flag is on only where they start with 1.
    out.extend_from_slice(&[u8::from(src[20] == 1), 0, 0, 0]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_decal_keeps_its_projection_and_upright_when_its_axes_turn() {
        // A FO4 puddle: local +Y points at the ground.
        for angles in [[-1.548f32, -0.8214, 3.106], [0.0, 0.0, 1.2], [-std::f32::consts::FRAC_PI_2, 0.0, 0.7]] {
            let (fo4, sf) = (from_angles(angles), from_angles(turned(angles)));
            for row in 0..3 {
                assert!((fo4[row][1] - sf[row][2]).abs() < 1e-4, "projection {angles:?}");
                assert!((fo4[row][2] + sf[row][1]).abs() < 1e-4, "up {angles:?}");
            }
        }
        assert!(from_angles([-1.548, -0.8214, 3.106])[2][1] < -0.99, "a puddle projects down");
    }

    #[test]
    fn a_material_path_form_parses_back() {
        let blob = material_path_blob("decals\\stain1.mat");
        assert_eq!(crate::translate::material_swap::material_path_form(&blob).as_deref(), Some("decals\\stain1.mat"));
    }

    #[test]
    fn a_land_texture_names_its_texture_sets_material() {
        let set = |form_id, subs: &[(&[u8; 4], &[u8])]| Rec { sig: *b"TXST", form_id, flags: 0, version_control: 0, form_version: 131, version2: 0, subs: subs.iter().map(|(s, d)| conv_core::plugin::Sub { sig: **s, data: d.to_vec() }).collect() };
        let w = crate::fo4_starfield::tests::world_of(&[
            set(0x805, &[(b"EDID", b"LandscapeCobble01\0"), (b"MNAM", b"landscape\\roads\\Cobble01.BGSM\0")]),
            set(0x806, &[(b"EDID", b"LandscapeDirt01\0"), (b"TX00", b"Landscape\\Ground\\Dirt01_d.dds\0")]),
        ]);
        let material = |set: u32| {
            let mut c = crate::translate::records::tests::cand(b"LTEX", vec![Entry::fk(b"TNAM", w.source_key(set).unwrap())]);
            material_users(&w, &mut c);
            assert_eq!(c.decisions.len(), 1);
            String::from_utf8(c.rec.subs.iter().find(|s| s.sig == *b"BNAM").unwrap().data.clone()).unwrap().to_ascii_lowercase()
        };
        assert_eq!(material(0x805), "materials\\landscape\\roads\\cobble01.mat\0");
        assert_eq!(material(0x806), "materials\\fo4texturesets\\landscapedirt01.mat\0");
    }
}

//! FO4 placed water is level at its collision body (`bhkPlaceableWater::GetWaterHeight` reads the body's Z), and FO76 river planes carry that
//! body on a node mid-plane, so a tilted plane's water level sits at mid-slope, above the surface at the low end. Each tilted plane gets a mesh
//! variant whose collision node is lowered to the plane's lowest visible point, with the node's children raised back.
//! Water without a collision body (Skyrim rivers) is level at the reference's own Z (`TESObjectCELL::GetWaterHeightForLoadedData`), so those
//! refs are lowered to the surface's lowest point and get a mesh variant whose root children are raised back.

use std::collections::BTreeMap;
use std::path::Path;

use bytes::Bytes;
use rustc_hash::FxHashMap;

use esp_authoring_core::plugin_runtime::{
    ParsedItem, ParsedRecord, ParsedSubrecord, effective_subrecords_for_record,
    insert_parsed_record_in_slot, plugin_handle_store_ref,
};
use nif_core_native::model::{NifFile, NifValue};

use crate::phase::{PhaseCtx, PhaseError, PhaseReport};
use conv_core::converter_ids::{ConverterIds, ConverterKey};

const MIN_TILT_RADIANS: f32 = 0.03;
const MIN_DROP_UNITS: f32 = 4.0;
const VARIANT_DIR: &str = "B21\\WaterLevel";

type Matrix = [[f32; 3]; 3];

fn mul(a: &Matrix, b: &Matrix) -> Matrix {
    let mut out = [[0.0; 3]; 3];
    for (i, row) in out.iter_mut().enumerate() {
        for (j, cell) in row.iter_mut().enumerate() {
            *cell = (0..3).map(|k| a[i][k] * b[k][j]).sum();
        }
    }
    out
}

/// Local-to-world rotation of a reference: Bethesda applies Z, then Y, then X, each clockwise.
fn reference_rotation([x, y, z]: [f32; 3]) -> Matrix {
    let (sx, cx, sy, cy, sz, cz) = (x.sin(), x.cos(), y.sin(), y.cos(), z.sin(), z.cos());
    let rx = [[1.0, 0.0, 0.0], [0.0, cx, sx], [0.0, -sx, cx]];
    let ry = [[cy, 0.0, -sy], [0.0, 1.0, 0.0], [sy, 0.0, cy]];
    let rz = [[cz, sz, 0.0], [-sz, cz, 0.0], [0.0, 0.0, 1.0]];
    mul(&mul(&rx, &ry), &rz)
}

/// Local offset that moves `body` down to the lowest bounds corner in world Z, without moving it sideways.
fn body_drop(rotation: &Matrix, body: [f32; 3], bounds: [[f32; 3]; 2]) -> Option<[f32; 3]> {
    let height = |v: [f32; 3]| (0..3).map(|k| rotation[2][k] * v[k]).sum::<f32>();
    let lowest = (0..8)
        .map(|i| height([bounds[i & 1][0], bounds[(i >> 1) & 1][1], bounds[(i >> 2) & 1][2]]))
        .fold(f32::INFINITY, f32::min);
    let drop = lowest - height(body);
    (drop <= -MIN_DROP_UNITS).then(|| rotation[2].map(|axis| axis * drop))
}

/// Local offset straight down from the origin to the surface's lowest vertex in world Z.
fn surface_drop(rotation: &Matrix, surface: &[[f32; 3]]) -> Option<[f32; 3]> {
    let lowest = surface
        .iter()
        .map(|v| (0..3).map(|k| rotation[2][k] * v[k]).sum::<f32>())
        .fold(f32::INFINITY, f32::min);
    (lowest <= -MIN_DROP_UNITS).then(|| rotation[2].map(|axis| axis * lowest))
}

fn vec3(value: Option<&NifValue>) -> Option<[f32; 3]> {
    match value? {
        NifValue::Vec3(v) => Some(*v),
        NifValue::Struct(fields) => {
            let axis = |name: &str| match fields.get(name)? {
                NifValue::Float(v) => Some(*v as f32),
                _ => None,
            };
            Some([axis("x")?, axis("y")?, axis("z")?])
        }
        _ => None,
    }
}

fn set_vec3(value: &mut NifValue, v: [f32; 3]) {
    match value {
        NifValue::Vec3(old) => *old = v,
        NifValue::Struct(fields) => {
            for (name, axis) in ["x", "y", "z"].into_iter().zip(v) {
                fields.insert(name.to_owned(), NifValue::Float(f64::from(axis)));
            }
        }
        _ => {}
    }
}

fn is_identity(value: Option<&NifValue>) -> bool {
    match value {
        Some(NifValue::Matrix33(m)) => *m == [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
        Some(NifValue::Struct(fields)) => ["m11", "m12", "m13", "m21", "m22", "m23", "m31", "m32", "m33"]
            .iter()
            .all(|name| {
                let want = if matches!(*name, "m11" | "m22" | "m33") { 1.0 } else { 0.0 };
                matches!(fields.get(*name), Some(NifValue::Float(v)) if *v == want)
            }),
        _ => false,
    }
}

fn unit_transform(nif: &NifFile, id: usize) -> bool {
    let Some(block) = nif.blocks.get(id) else { return false };
    is_identity(block.get_field("Rotation"))
        && matches!(block.get_field("Scale"), Some(NifValue::Float(s)) if *s == 1.0)
}

fn children(nif: &NifFile, id: usize) -> Vec<usize> {
    match nif.blocks.get(id).and_then(|b| b.get_field("Children")) {
        Some(NifValue::Array(items)) => items
            .iter()
            .filter_map(|item| match item {
                NifValue::Ref(r) if *r >= 0 => Some(*r as usize),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// The node carrying the water collision, when it hangs straight off an untransformed root with a plain transform.
fn collision_node(nif: &NifFile) -> Option<(usize, [f32; 3])> {
    let root = 0;
    if !unit_transform(nif, root) || vec3(nif.blocks[root].get_field("Translation")) != Some([0.0; 3]) {
        return None;
    }
    children(nif, root).into_iter().find_map(|id| {
        let block = nif.blocks.get(id)?;
        let has_collision = matches!(block.get_field("Collision Object"), Some(NifValue::Ref(r)) if *r >= 0);
        (has_collision && unit_transform(nif, id)).then(|| vec3(block.get_field("Translation")).map(|t| (id, t)))?
    })
}

fn lowered_variant(mut nif: NifFile, node: usize, drop: [f32; 3]) -> Option<NifFile> {
    let shift = |block: &mut nif_core_native::model::NifBlock, sign: f32| {
        let value = block.get_field_mut("Translation")?;
        let t = vec3(Some(value))?;
        set_vec3(value, [t[0] + sign * drop[0], t[1] + sign * drop[1], t[2] + sign * drop[2]]);
        Some(())
    };
    shift(&mut nif.blocks[node], 1.0)?;
    for child in children(&nif, node) {
        shift(nif.blocks.get_mut(child)?, -1.0)?;
    }
    Some(nif)
}

/// Vertices of the water-shader shapes in the root's frame, when every node down to them has a plain transform.
fn water_surface(nif: &NifFile) -> Option<Vec<[f32; 3]>> {
    let mut surface = Vec::new();
    let mut stack = vec![(0usize, [0.0f32; 3])];
    while let Some((id, parent)) = stack.pop() {
        let block = nif.blocks.get(id)?;
        if !unit_transform(nif, id) {
            return None;
        }
        let t = vec3(block.get_field("Translation"))?;
        let at = [parent[0] + t[0], parent[1] + t[1], parent[2] + t[2]];
        let is_water = matches!(block.get_field("Shader Property"), Some(NifValue::Ref(r))
            if *r >= 0 && nif.blocks.get(*r as usize).is_some_and(|s| s.type_name == "BSWaterShaderProperty"));
        if is_water {
            surface.extend(block.vertex_data().iter().filter_map(|v| match v {
                NifValue::Struct(fields) => vec3(fields.get("Vertex")).map(|p| [at[0] + p[0], at[1] + p[1], at[2] + p[2]]),
                _ => None,
            }));
        }
        stack.extend(children(nif, id).into_iter().map(|child| (child, at)));
    }
    (!surface.is_empty()).then_some(surface)
}

fn raised_variant(mut nif: NifFile, drop: [f32; 3]) -> Option<NifFile> {
    for child in children(&nif, 0) {
        let value = nif.blocks.get_mut(child)?.get_field_mut("Translation")?;
        let t = vec3(Some(value))?;
        set_vec3(value, [t[0] - drop[0], t[1] - drop[1], t[2] - drop[2]]);
    }
    Some(nif)
}

/// How a water mesh sets its level: from a collision node, or from the reference's origin.
enum Leveling {
    Body { node: usize, body: [f32; 3] },
    Origin { surface: Vec<[f32; 3]> },
}

fn sub<'a>(subrecords: &'a [ParsedSubrecord], sig: &str) -> Option<&'a [u8]> {
    subrecords.iter().find(|s| s.signature.as_str() == sig).map(|s| &s.data[..])
}

fn zstring(data: &[u8]) -> String {
    let end = data.iter().position(|&b| b == 0).unwrap_or(data.len());
    String::from_utf8_lossy(&data[..end]).into_owned()
}

fn floats<const N: usize>(data: Option<&[u8]>) -> Option<[f32; N]> {
    let data = data?;
    let mut out = [0.0; N];
    for (i, v) in out.iter_mut().enumerate() {
        *v = f32::from_le_bytes(data.get(i * 4..i * 4 + 4)?.try_into().ok()?);
    }
    Some(out)
}

fn bounds(data: Option<&[u8]>) -> Option<[[f32; 3]; 2]> {
    let data = data?;
    let v = |i: usize| Some(f32::from(i16::from_le_bytes(data.get(i * 2..i * 2 + 2)?.try_into().ok()?)));
    Some([[v(0)?, v(1)?, v(2)?], [v(3)?, v(4)?, v(5)?]])
}

/// Object bounds moved by `-drop`, as the raised mesh moves relative to its lowered origin.
fn raised_bounds(data: &[u8], drop: [i32; 3]) -> Vec<u8> {
    let mut out = data.to_vec();
    for (i, chunk) in out.chunks_exact_mut(2).take(6).enumerate() {
        let v = i32::from(i16::from_le_bytes([chunk[0], chunk[1]])) - drop[i % 3];
        chunk.copy_from_slice(&(v.clamp(i16::MIN.into(), i16::MAX.into()) as i16).to_le_bytes());
    }
    out
}

/// The base's EditorID (its model without one) and the quantised drop name a variant: no target id, no list position.
fn variant_key(eid: &str, model: &str, drop: [i32; 3]) -> ConverterKey {
    let base_name = if eid.is_empty() { model.to_ascii_lowercase() } else { eid.to_ascii_lowercase() };
    ConverterKey::new("ACTI.tilted_water", format!("{base_name}|{}|{}|{}", drop[0], drop[1], drop[2]))
}

struct WaterActivator {
    record: ParsedRecord,
    model: String,
    bounds: [[f32; 3]; 2],
}

fn walk(items: &[ParsedItem], f: &mut impl FnMut(&ParsedRecord)) {
    for item in items {
        match item {
            ParsedItem::Record(r) => f(r),
            ParsedItem::Group(g) => walk(&g.children, f),
        }
    }
}

fn walk_mut(items: &mut [ParsedItem], f: &mut impl FnMut(&mut ParsedRecord)) {
    for item in items {
        match item {
            ParsedItem::Record(r) => f(r),
            ParsedItem::Group(g) => walk_mut(&mut g.children, f),
        }
    }
}

pub(super) fn lower(ctx: &mut PhaseCtx<'_>) -> Result<PhaseReport, PhaseError> {
    let data_root = ctx.mod_path.join("data");
    let mut store = plugin_handle_store_ref()
        .lock()
        .map_err(|_| PhaseError::Internal("plugin handle store poisoned".into()))?;
    let slot = store
        .get_mut(&ctx.run.target_handle_id)
        .ok_or_else(|| PhaseError::BadParams(format!("unknown target handle: {}", ctx.run.target_handle_id)))?;
    let own = (slot.parsed.header.masters.len() & 0xFF) as u32;

    let mut activators: FxHashMap<u32, WaterActivator> = FxHashMap::default();
    walk(&slot.parsed.root_items, &mut |record| {
        if record.signature.as_str() != "ACTI" || record.form_id >> 24 != own {
            return;
        }
        let subs = effective_subrecords_for_record(record);
        let (Some(_), Some(model), Some(bounds)) =
            (sub(&subs, "WNAM"), sub(&subs, "MODL").map(zstring), bounds(sub(&subs, "OBND")))
        else {
            return;
        };
        let mut record = record.clone();
        record.subrecords = subs.into_owned();
        record.raw_payload = None;
        activators.insert(record.form_id, WaterActivator { record, model, bounds });
    });

    // (activator, quantised drop) per plane; the drop is in the mesh's own units, so scale cancels, except for
    // the world Z an origin-levelled ref moves by.
    let mut meshes: FxHashMap<String, Option<(NifFile, Leveling)>> = FxHashMap::default();
    let mut planes: Vec<(u32, (u32, [i32; 3]), Option<f32>)> = Vec::new();
    let mut warnings = 0u32;
    walk(&slot.parsed.root_items, &mut |record| {
        if record.signature.as_str() != "REFR" {
            return;
        }
        let subs = effective_subrecords_for_record(record);
        let Some(base) = sub(&subs, "NAME").and_then(|d| Some(u32::from_le_bytes(d.get(..4)?.try_into().ok()?))) else {
            return;
        };
        let Some(activator) = activators.get(&base) else { return };
        let Some([_, _, _, rx, ry, rz]) = floats::<6>(sub(&subs, "DATA")) else { return };
        let scale = floats::<1>(sub(&subs, "XSCL")).map_or(1.0, |[s]| s);
        let mesh = meshes.entry(activator.model.to_ascii_lowercase()).or_insert_with(|| {
            let nif = NifFile::load(data_root.join("meshes").join(&activator.model)).ok()?;
            let leveling = match collision_node(&nif) {
                Some((node, body)) => Leveling::Body { node, body },
                // No surface to level (generated water boxes, transformed nodes): nothing to lower.
                None => Leveling::Origin { surface: water_surface(&nif).unwrap_or_default() },
            };
            Some((nif, leveling))
        });
        let rotation = reference_rotation([rx, ry, rz]);
        let quantise = |drop: [f32; 3]| drop.map(|v| v.round() as i32);
        match mesh {
            Some((_, Leveling::Body { body, .. })) => {
                if rx.abs().max(ry.abs()) < MIN_TILT_RADIANS {
                    return;
                }
                if let Some(drop) = body_drop(&rotation, *body, activator.bounds) {
                    planes.push((record.form_id, (base, quantise(drop)), None));
                }
            }
            Some((_, Leveling::Origin { surface })) => {
                if let Some(drop) = surface_drop(&rotation, surface) {
                    let drop = quantise(drop);
                    // The ref moves by the quantised drop, so the raised mesh lands back where it was.
                    let world = (0..3).map(|k| rotation[2][k] * drop[k] as f32).sum::<f32>();
                    planes.push((record.form_id, (base, drop), Some(world * scale)));
                }
            }
            None => warnings += 1,
        }
    });
    if planes.is_empty() {
        return Ok(PhaseReport { warnings, ..PhaseReport::default() });
    }

    let variants: BTreeMap<(u32, [i32; 3]), ()> = planes.iter().map(|(_, key, _)| (*key, ())).collect();
    // WindowIds locks the plugin store itself, so release it while the ids are set up.
    drop(store);
    let mut ids = ctx.run.window_ids().map_err(PhaseError::Internal)?;
    let mut store = plugin_handle_store_ref()
        .lock()
        .map_err(|_| PhaseError::Internal("plugin handle store poisoned".into()))?;
    let slot = store
        .get_mut(&ctx.run.target_handle_id)
        .ok_or_else(|| PhaseError::BadParams(format!("unknown target handle: {}", ctx.run.target_handle_id)))?;
    let mut variant_ids: FxHashMap<(u32, [i32; 3]), u32> = FxHashMap::default();
    let mut additions = Vec::new();
    let mut written = 0u32;
    let mut unrecorded = ConverterIds::shipped(&ctx.run.config.output_plugin_name);
    let converter_ids = match ctx.run.converter_ids_mut() {
        Some(converter_ids) => converter_ids,
        None => &mut unrecorded,
    };
    for &(base, drop) in variants.keys() {
        let activator = &activators[&base];
        let Some(Some((nif, leveling))) = meshes.get(&activator.model.to_ascii_lowercase()) else { continue };
        let stem = Path::new(&activator.model.replace('\\', "/"))
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        let file = format!("{stem}_{}_{}_{}.nif", drop[0], drop[1], drop[2]).replace('-', "m");
        let model = format!("{VARIANT_DIR}\\{file}");
        let path = data_root.join("meshes").join(model.replace('\\', "/"));
        let offset = drop.map(|v| v as f32);
        let variant = match leveling {
            Leveling::Body { node, .. } => lowered_variant(nif.clone(), *node, offset),
            Leveling::Origin { .. } => raised_variant(nif.clone(), offset),
        };
        let Some(mut variant) = variant else {
            warnings += 1;
            continue;
        };
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| PhaseError::Internal(format!("{}: {e}", parent.display())))?;
        }
        variant
            .save(Some(path.clone()))
            .map_err(|e| PhaseError::Internal(format!("write {}: {e}", path.display())))?;
        written += 1;

        let eid = sub(&activator.record.subrecords, "EDID").map(zstring).unwrap_or_default();
        let key = variant_key(&eid, &activator.model, drop);
        let drop_name = format!("{}_{}_{}", drop[0], drop[1], drop[2]).replace('-', "m");
        let form_id = (own << 24) | ids.take_keyed(converter_ids, &key).map_err(PhaseError::Internal)?;
        let mut record = activator.record.clone();
        record.form_id = form_id;
        for s in &mut record.subrecords {
            let text = match s.signature.as_str() {
                "EDID" => format!("B21_WaterLevel_{drop_name}_{eid}"),
                "MODL" => model.clone(),
                "OBND" if matches!(leveling, Leveling::Origin { .. }) => {
                    s.data = Bytes::from(raised_bounds(&s.data, drop));
                    continue;
                }
                _ => continue,
            };
            let mut bytes = text.into_bytes();
            bytes.push(0);
            s.data = Bytes::from(bytes);
        }
        additions.push(record);
        variant_ids.insert((base, drop), form_id);
    }
    let added = additions.len() as u32;
    for record in additions {
        insert_parsed_record_in_slot(slot, record);
    }
    let repoint: FxHashMap<u32, (u32, Option<f32>)> = planes
        .into_iter()
        .filter_map(|(form_id, key, lower_by)| Some((form_id, (*variant_ids.get(&key)?, lower_by))))
        .collect();
    let mut changed = 0u32;
    walk_mut(&mut slot.parsed.root_items, &mut |record| {
        let Some(&(base, lower_by)) = repoint.get(&record.form_id) else { return };
        if record.subrecords.is_empty() {
            record.subrecords = effective_subrecords_for_record(record).into_owned();
        }
        record.raw_payload = None;
        if let Some(s) = record.subrecords.iter_mut().find(|s| s.signature.as_str() == "NAME") {
            s.data = Bytes::from(base.to_le_bytes().to_vec());
            changed += 1;
        }
        if let Some(lower_by) = lower_by
            && let Some(s) = record.subrecords.iter_mut().find(|s| s.signature.as_str() == "DATA")
            && let Some(z) = floats::<3>(Some(&s.data)).map(|[_, _, z]| z)
        {
            let mut data = s.data.to_vec();
            data[8..12].copy_from_slice(&(z + lower_by).to_le_bytes());
            s.data = Bytes::from(data);
        }
    });
    slot.clear_record_count_cache();
    slot.invalidate_sections();
    drop(store);
    ids.claim_in(ctx.run.mapper_state.as_mut(), &ctx.run.interner);
    Ok(PhaseReport {
        records_added: added,
        records_changed: changed,
        assets_written: written,
        warnings,
        ..PhaseReport::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reference_rotation_matches_the_flowmap_calibrated_normal() {
        let (rx, ry) = (0.1f32, -0.07f32);
        let m = reference_rotation([rx, ry, 1.3]);
        let normal = [m[0][2], m[1][2], m[2][2]];
        let want = [-ry.sin(), ry.cos() * rx.sin(), ry.cos() * rx.cos()];
        for (got, want) in normal.iter().zip(want) {
            assert!((got - want).abs() < 1e-5, "{normal:?}");
        }
    }

    #[test]
    fn tilted_body_drops_to_the_lowest_corner_straight_down() {
        let bounds = [[-512.0, 0.0, 0.0], [512.0, 1024.0, 0.0]];
        let body = [0.0, 512.0, 0.0];
        let rotation = reference_rotation([0.1, 0.0, 0.0]);
        let drop = body_drop(&rotation, body, bounds).unwrap();
        let world = |v: [f32; 3]| [0, 1, 2].map(|i| (0..3).map(|k| rotation[i][k] * v[k]).sum::<f32>());
        let before = world(body);
        let after = world([body[0] + drop[0], body[1] + drop[1], body[2] + drop[2]]);
        assert!((after[0] - before[0]).abs() < 1e-3 && (after[1] - before[1]).abs() < 1e-3);
        assert!((after[2] - (-1024.0 * 0.1f32.sin())).abs() < 1e-2, "{after:?}");
        assert_eq!(body_drop(&reference_rotation([0.0, 0.0, 2.0]), body, bounds), None);
    }

    #[test]
    fn variant_lowers_the_collision_node_and_raises_its_children_back() {
        let mut nif = NifFile::new("fo4");
        let unit = |nif: &mut NifFile, id: usize, t: [f32; 3]| {
            let b = &mut nif.blocks[id];
            b.set_field("Translation", NifValue::Vec3(t));
            b.set_field("Rotation", NifValue::Matrix33([[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]]));
            b.set_field("Scale", NifValue::Float(1.0));
        };
        let mut node = nif.blocks[0].clone();
        let mut child = nif.blocks[0].clone();
        node.set_field("Children", NifValue::Array(vec![NifValue::Ref(2)]));
        node.set_field("Collision Object", NifValue::Ref(3));
        child.set_field("Children", NifValue::Array(vec![]));
        nif.blocks.push(node);
        nif.blocks.push(child);
        nif.blocks[0].set_field("Children", NifValue::Array(vec![NifValue::Ref(1)]));
        unit(&mut nif, 0, [0.0; 3]);
        unit(&mut nif, 1, [0.0, 512.0, 0.0]);
        unit(&mut nif, 2, [0.0; 3]);

        let (node, body) = collision_node(&nif).unwrap();
        assert_eq!((node, body), (1, [0.0, 512.0, 0.0]));
        let variant = lowered_variant(nif, node, [0.0, 5.0, -50.0]).unwrap();
        assert_eq!(vec3(variant.blocks[1].get_field("Translation")), Some([0.0, 517.0, -50.0]));
        assert_eq!(vec3(variant.blocks[2].get_field("Translation")), Some([0.0, -5.0, 50.0]));
    }

    fn sloped_river() -> NifFile {
        let mut nif = NifFile::new("fo4");
        let unit = |b: &mut nif_core_native::model::NifBlock, t: [f32; 3]| {
            b.set_field("Translation", NifValue::Vec3(t));
            b.set_field("Rotation", NifValue::Matrix33([[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]]));
            b.set_field("Scale", NifValue::Float(1.0));
        };
        let mut node = nif.blocks[0].clone();
        node.set_field("Children", NifValue::Array(vec![NifValue::Ref(2)]));
        let mut shape = nif_core_native::model::NifBlock::new(2, "BSTriShape");
        unit(&mut shape, [0.0; 3]);
        shape.set_field("Shader Property", NifValue::Ref(3));
        let vertex = |z: f32| NifValue::Struct([("Vertex".to_owned(), NifValue::Vec3([0.0, 0.0, z]))].into_iter().collect());
        shape.set_field("Vertex Data", NifValue::Array(vec![vertex(83.0), vertex(-339.0)]));
        nif.blocks.push(node);
        nif.blocks.push(shape);
        nif.blocks.push(nif_core_native::model::NifBlock::new(3, "BSWaterShaderProperty"));
        nif.blocks[0].set_field("Children", NifValue::Array(vec![NifValue::Ref(1)]));
        unit(&mut nif.blocks[0], [0.0; 3]);
        unit(&mut nif.blocks[1], [0.0, 0.0, 10.0]);
        nif
    }

    #[test]
    fn a_collisionless_sloped_surface_lowers_its_origin_to_the_lowest_vertex() {
        let nif = sloped_river();
        assert!(collision_node(&nif).is_none());
        let surface = water_surface(&nif).unwrap();
        assert_eq!(surface, vec![[0.0, 0.0, 93.0], [0.0, 0.0, -329.0]]);
        let drop = surface_drop(&reference_rotation([0.0; 3]), &surface).unwrap();
        assert_eq!(drop, [0.0, 0.0, -329.0]);
        let variant = raised_variant(nif, drop).unwrap();
        assert_eq!(vec3(variant.blocks[1].get_field("Translation")), Some([0.0, 0.0, 339.0]));
        assert_eq!(surface_drop(&reference_rotation([0.0; 3]), &[[0.0, 0.0, -3.0], [0.0, 0.0, 40.0]]), None);
    }

    #[test]
    fn raised_bounds_move_up_by_the_drop_and_clamp() {
        let corners = [-10i16, -20, -329, 10, 20, 32700];
        let data: Vec<u8> = corners.iter().flat_map(|v| v.to_le_bytes()).collect();
        let out = raised_bounds(&data, [0, 0, -329]);
        let got: Vec<i16> = out.chunks_exact(2).map(|c| i16::from_le_bytes([c[0], c[1]])).collect();
        assert_eq!(got, [-10, -20, 0, 10, 20, i16::MAX]);
    }
}

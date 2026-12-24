//! Posed FO3/FNV creature corpses lie on the ground instead of hovering. FO4 `RagDollData::UpdateNodeFromRagDollData` writes each
//! `XRGD` row into the local transform of the next collision-bearing node, depth first, so row 0 lands on the ragdoll root
//! relative to its parent. Vanilla FO4 skeletons keep everything above the ragdoll root at the origin. A FO3/FNV skeleton holds
//! its height on `Bip01` above the ragdoll root `Bip01 NonAccum`, so with row 0 at (0, 0, 0) the body hangs `Bip01`'s height above
//! the reference until a hit wakes the ragdoll. Row 0 is re-expressed under the nodes above the ragdoll root. The FNV deathclaw's
//! `Bip01` is also turned a quarter about Z, so its rotation is undone too.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use conv_core::engine::{Report, RuleFactory, RuleSet, RunContext, per_record};
use conv_core::error::ConversionError;
use conv_core::world::World;
use nif_core_native::model::NifFile;
use nif_core_native::operations::access::ref_list;
use nif_core_native::operations::nif_file_ext::Transform;
use rayon::prelude::*;

pub const ANCHOR_CREATURE_CORPSE_RAGDOLLS: RuleFactory = RuleFactory { name: "anchor_creature_corpse_ragdolls", build };

const CREATURE_SKELETON_PREFIX: &str = "actors\\fnvfo3creature_";
const ROW: usize = 28;

fn build(run: &RunContext<'_>) -> Result<Option<Box<dyn RuleSet>>, ConversionError> {
    if !run.is_pair("fo3", "fo4") && !run.is_pair("fnv", "fo4") {
        return Ok(None);
    }
    Ok(Some(Box::new(Rules { data: run.source_extracted_dir.map(Path::to_path_buf) })))
}

struct Rules {
    data: Option<PathBuf>,
}

impl RuleSet for Rules {
    fn run(&self, world: &mut World<'_>) -> Report {
        let name = ANCHOR_CREATURE_CORPSE_RAGDOLLS.name;
        let mut report = Report::default();
        let Some(data) = self.data.as_deref() else {
            report.warn(name, "no source extracted dir: creature corpses keep their ragdoll rows".into());
            return report;
        };
        let skeletons = corpse_skeletons(world);
        let parents: BTreeMap<&str, Option<Transform>> = skeletons
            .values()
            .map(String::as_str)
            .collect::<std::collections::BTreeSet<_>>()
            .into_par_iter()
            .map(|path| (path, NifFile::load_lean(data.join("meshes").join(path.replace('\\', "/"))).ok().and_then(|nif| ragdoll_root_parent(&nif))))
            .collect();
        let missing = parents.values().filter(|p| p.is_none()).count();
        let changed = per_record(world, &[*b"ACHR"], |_, mut rec| {
            let parent = parents.get(skeletons.get(&rec.form_id)?.as_str())?.as_ref()?;
            let sub = rec.subs.iter_mut().find(|s| s.sig == *b"XRGD")?;
            anchor_first_row(&mut sub.data, parent).then_some(rec)
        });
        report.changed(name, changed);
        report.message(name, format!("skeletons={} unreadable={missing}", parents.len()));
        report
    }
}

fn corpse_skeletons(world: &World<'_>) -> BTreeMap<u32, String> {
    let first = |rec: &conv_core::plugin::Rec, sig: &[u8; 4]| rec.first(sig).and_then(|d| d.get(..4)).map(|d| u32::from_le_bytes(d.try_into().unwrap()));
    world
        .target_form_ids(b"ACHR")
        .into_par_iter()
        .filter_map(|form_id| {
            let rec = world.target_record(form_id)?;
            rec.first(b"XRGD").filter(|x| x.len() >= ROW)?;
            let npc = world.record(world.target_key(first(&rec, b"NAME")?))?;
            let race = world.record(world.target_key(first(&npc, b"RNAM")?))?;
            let model = race.first(b"ANAM")?;
            let model = String::from_utf8_lossy(model.split(|b| *b == 0).next().unwrap_or_default()).into_owned();
            let rest = model.get(CREATURE_SKELETON_PREFIX.len()..).filter(|_| model[..CREATURE_SKELETON_PREFIX.len()].eq_ignore_ascii_case(CREATURE_SKELETON_PREFIX))?;
            Some((form_id, rest.split_once('\\')?.1.to_string()))
        })
        .collect()
}

/// The transform of the nodes between the scene root (whose transform FO4 replaces with the reference's) and the
/// first collision-bearing node in FO4's depth-first order. `None` when there is no such node.
fn ragdoll_root_parent(nif: &NifFile) -> Option<Transform> {
    let root = *nif.header.footer_roots.first()? as usize;
    let mut chain = Vec::new();
    first_collision_node(nif, root, &mut chain)?;
    Some(chain.get(1..chain.len() - 1)?.iter().fold(Transform::IDENTITY, |t, &id| t.compose(&Transform::from_block(&nif.blocks[id]))))
}

fn first_collision_node(nif: &NifFile, id: usize, chain: &mut Vec<usize>) -> Option<()> {
    let block = nif.blocks.get(id)?;
    let children = block.get_field("Children")?;
    chain.push(id);
    if nif.ref_index(id, "Collision Object").is_some() {
        return Some(());
    }
    for child in ref_list(Some(children)) {
        if child >= 0 && first_collision_node(nif, child as usize, chain).is_some() {
            return Some(());
        }
    }
    chain.pop();
    None
}

/// Row 0 re-expressed under `parent`; false when it already is (identity parent). The row's angles go through
/// `NiMatrix3::FromEulerAnglesXYZ`, whose matrix is `Rx·Ry·Rz` in a NIF's stored layout (the transpose of
/// [`Transform::rotation`]).
fn anchor_first_row(xrgd: &mut [u8], parent: &Transform) -> bool {
    if xrgd.len() < ROW || (parent.translation == [0.0; 3] && parent.scale == 1.0 && parent.rotation == Transform::IDENTITY.rotation) {
        return false;
    }
    let read = |i: usize| f32::from_le_bytes(xrgd[4 + i * 4..8 + i * 4].try_into().unwrap()) as f64;
    let offset: [f64; 3] = std::array::from_fn(|axis| read(axis) - parent.translation[axis]);
    let p = &parent.rotation;
    let position: [f64; 3] = std::array::from_fn(|i| (0..3).map(|k| p[k][i] * offset[k]).sum::<f64>() / parent.scale);
    let row = stored_from_euler([read(3), read(4), read(5)]);
    let local: [[f64; 3]; 3] = std::array::from_fn(|i| std::array::from_fn(|j| (0..3).map(|k| row[i][k] * p[k][j]).sum()));
    for (i, value) in position.into_iter().chain(euler_from_stored(&local)).enumerate() {
        xrgd[4 + i * 4..8 + i * 4].copy_from_slice(&(value as f32).to_le_bytes());
    }
    true
}

fn stored_from_euler([x, y, z]: [f64; 3]) -> [[f64; 3]; 3] {
    let ((sx, cx), (sy, cy), (sz, cz)) = (x.sin_cos(), y.sin_cos(), z.sin_cos());
    [[cy * cz, -cy * sz, sy], [sx * sy * cz + sz * cx, cx * cz - sx * sy * sz, -sx * cy], [sx * sz - cx * sy * cz, cx * sy * sz + sx * cz, cx * cy]]
}

// shortcut: at y = ±90° (gimbal lock) x and z collapse into one angle that this split does not recover; no corpse row
// under a rotated parent has been seen there.
fn euler_from_stored(m: &[[f64; 3]; 3]) -> [f64; 3] {
    [(-m[1][2]).atan2(m[2][2]), m[0][2].clamp(-1.0, 1.0).asin(), (-m[0][1]).atan2(m[0][0])]
}

#[cfg(test)]
mod tests {
    use super::*;
    use nif_core_native::model::{NifBlock, NifValue};

    fn node(id: usize, z: f32, children: &[i32], collision: i32) -> NifBlock {
        let mut block = NifBlock::new(id, "NiNode");
        block.set_field("Translation", NifValue::Vec3([0.0, 0.0, z]));
        block.set_field("Rotation", NifValue::Matrix33([[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]]));
        block.set_field("Scale", NifValue::Float(1.0));
        block.set_field("Collision Object", NifValue::Ref(collision));
        block.set_field("Children", NifValue::Array(children.iter().map(|c| NifValue::Ref(*c)).collect()));
        block
    }

    fn giant_ant_skeleton(root_z: f32) -> NifFile {
        let mut nif = NifFile::new("fo3");
        nif.blocks = vec![
            node(0, root_z, &[1], -1),
            node(1, 202.8, &[2], -1),
            node(2, 0.0, &[3], 4),
            node(3, 7.4, &[], 5),
            NifBlock::new(4, "bhkBlendCollisionObject"),
            NifBlock::new(5, "bhkBlendCollisionObject"),
        ];
        nif.header.footer_roots = vec![0];
        nif
    }

    fn rows(first: [f32; 3]) -> Vec<u8> {
        let mut xrgd = vec![2u8, 0, 0, 0];
        xrgd.extend([first[0], first[1], first[2], -0.19, -0.17, -1.11].iter().flat_map(|v| v.to_le_bytes()));
        xrgd.extend([2u8, 0xCD, 0xCD, 0xCD]);
        xrgd.extend([50.9f32, -0.2, 0.0, -0.1, 0.0, 0.0].iter().flat_map(|v| v.to_le_bytes()));
        xrgd
    }

    fn floats(xrgd: &[u8]) -> Vec<f32> {
        xrgd.chunks(ROW).flat_map(|r| r[4..].chunks(4).map(|c| f32::from_le_bytes(c.try_into().unwrap()))).collect()
    }

    #[test]
    fn row_zero_drops_the_height_above_the_ragdoll_root_and_the_scene_root_is_ignored() {
        let parent = ragdoll_root_parent(&giant_ant_skeleton(55.0)).expect("an unrotated parent chain");
        assert_eq!(parent.translation.map(|v| v as f32), [0.0, 0.0, 202.8]);
        let mut xrgd = rows([0.0, 0.0, 0.0]);
        assert!(anchor_first_row(&mut xrgd, &parent));
        let values = floats(&xrgd);
        assert_eq!(&values[..6], &[0.0, 0.0, -202.8, -0.19, -0.17, -1.11], "row 0 keeps its rotation");
        assert_eq!(&values[6..], &[50.9, -0.2, 0.0, -0.1, 0.0, 0.0], "later rows are relative to collision parents");
    }

    /// FNV `creatures\deathclaw\skeleton.nif`: `Bip01` sits at z 105.23 turned a quarter about Z, and corpses store row 0 as that
    /// bind rotation, so it hung T-posed at standing height.
    #[test]
    fn a_rotated_parent_chain_is_undone_from_row_zero() {
        let mut nif = giant_ant_skeleton(0.0);
        nif.blocks[1] = node(1, 105.234_47, &[2], -1);
        let rotation = [("m11", 0.0), ("m12", 1.0), ("m13", 0.0), ("m21", -1.0), ("m22", 0.0), ("m23", 0.0), ("m31", 0.0), ("m32", 0.0), ("m33", 1.0)];
        nif.blocks[1].set_field("Rotation", NifValue::Struct(rotation.map(|(k, v)| (k.to_string(), NifValue::Float(v))).into_iter().collect()));
        let parent = ragdoll_root_parent(&nif).expect("a parent chain");
        let mut xrgd = vec![2u8, 0, 0, 0];
        xrgd.extend([0.0f32, 0.0, 0.0, 1.216e-10, -1.585_309_5e-5, -1.570_811_7].iter().flat_map(|v| v.to_le_bytes()));
        assert!(anchor_first_row(&mut xrgd, &parent));
        let values = floats(&xrgd);
        let expected = [0.0, 0.0, -105.234_47, 0.0, 0.0, 0.0];
        assert!(values.iter().zip(expected).all(|(v, e)| (v - e).abs() < 1e-4), "row 0 lies at the reference unturned: {values:?}");
    }

    #[test]
    fn euler_angles_round_trip_through_the_stored_matrix() {
        for angles in [[0.3, -0.7, 2.1], [-2.8, 1.2, -0.4], [0.0, 0.0, -1.5708]] {
            let back = euler_from_stored(&stored_from_euler(angles));
            assert!(back.iter().zip(angles).all(|(a, b)| (a - b).abs() < 1e-9), "{angles:?} -> {back:?}");
        }
    }
}

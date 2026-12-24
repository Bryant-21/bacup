//! "Repair Placed-Child Refs" sub-pass `convert_water_primitives` (FO76 → FO4).
//!
//! FO4 loads XPRM water as an empty marker, then dereferences its missing first child during pathing.
//! Each own REFR with a box `XPRM` whose base is a water activator (`ACTI` with a `WNAM`) gets its own
//! base: a copy of that activator named `B21_FO76_WaterBox_<ref>`, bounded by the box, with a generated
//! NIF whose root's first child is a `BSMultiBoundNode`. The ref drops `XPRM` and names the new base.
//!
//! `strip_modelless_water_types` (other sources → FO4): FNV/FO3 use `WNAM` on an activator only as a drink
//! source, so a model-less primitive trigger with one must not become FO4 water; it keeps its `XPRM` trigger.

use conv_core::converter_ids::{ConverterKey, form};
use conv_core::error::ConversionError;
use std::path::Path;

use conv_core::engine::{Report, RuleFactory, RuleSet, RunContext};
use conv_core::plugin::{Rec, Sub};
use conv_core::world::{FormKey, World};
use nif_core_native::model::{NifFile, NifValue};
use rustc_hash::FxHashMap;

pub const FACTORY: RuleFactory = RuleFactory { name: "convert_water_primitives", build };
pub const STRIP_MODELLESS_WATER_TYPES: RuleFactory = RuleFactory { name: "strip_modelless_water_types", build: build_strip };

const SYNTHETIC_PLUGIN: &str = "__fo76_water_box__";

fn build(run: &RunContext<'_>) -> Result<Option<Box<dyn RuleSet>>, ConversionError> {
    if !crate::fo76_to_fo4(run) {
        return Ok(None);
    }
    Ok(Some(Box::new(Rules { mod_path: run.mod_path.map(Path::to_path_buf) })))
}

fn build_strip(run: &RunContext<'_>) -> Result<Option<Box<dyn RuleSet>>, ConversionError> {
    Ok((crate::targets_fo4(run) && !crate::fo76_to_fo4(run)).then(|| Box::new(StripModellessWaterTypes) as Box<dyn RuleSet>))
}

struct Rules {
    mod_path: Option<std::path::PathBuf>,
}

fn u32_at(data: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(data.get(at..at + 4)?.try_into().ok()?))
}

fn is_water_activator(rec: &Rec) -> bool {
    rec.sig == *b"ACTI" && rec.subs.iter().any(|s| s.sig == *b"WNAM" && u32_at(&s.data, 0).is_some_and(|raw| raw & 0x00FF_FFFF != 0))
}

fn box_half_extents(bytes: &[u8]) -> Option<[f32; 3]> {
    let kind_offset = match bytes.len() {
        16 => 12,
        32 => 28,
        _ => return None,
    };
    if u32_at(bytes, kind_offset)? != 1 {
        return None;
    }
    let extents = std::array::from_fn(|i| f32::from_le_bytes(bytes[i * 4..i * 4 + 4].try_into().unwrap()));
    extents.iter().all(|v| v.is_finite() && *v > 0.0).then_some(extents)
}

fn write_water_box(path: &Path, name: &str, half_extents: [f32; 3]) -> Result<(), ConversionError> {
    let mut nif = NifFile::new("fo4");
    nif.blocks[0].set_field("Name", NifValue::String(name.into()));
    let node_fields = nif.blocks[0].fields.clone();
    let node = nif.add_block("BSMultiBoundNode", Some(node_fields));
    let bound = nif.add_block("BSMultiBound", None);
    let shape = nif.add_block("BSMultiBoundOBB", None);
    // FO4's water-height fallback requires root.children[0] to be a BSMultiBoundNode.
    nif.blocks[0].set_field("Num Children", NifValue::UInt(1));
    nif.blocks[0].set_field("Children", NifValue::Array(vec![NifValue::Ref(node as i32)]));
    nif.blocks[node].set_field("Multi Bound", NifValue::Ref(bound as i32));
    nif.blocks[node].set_field("Culling Mode", NifValue::UInt(1));
    nif.blocks[bound].set_field("Data", NifValue::Ref(shape as i32));
    nif.blocks[shape].set_field("Center", NifValue::Vec3([0.0; 3]));
    nif.blocks[shape].set_field("Size", NifValue::Vec3(half_extents));
    nif.blocks[shape].set_field("Rotation", NifValue::Matrix33([[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]]));
    std::fs::create_dir_all(path.parent().unwrap()).map_err(ConversionError::external)?;
    nif.save(Some(path.to_path_buf())).map_err(ConversionError::external)
}

/// The copy of `donor` that becomes the box's base: EditorID, bounds and model replaced.
fn water_base(mut donor: Rec, form_id: u32, editor_id: &str, half_extents: [f32; 3]) -> Rec {
    let zstring = |s: &str| [s.as_bytes(), &[0]].concat();
    let bounds = half_extents
        .map(|v| -v.ceil())
        .into_iter()
        .chain(half_extents.map(f32::ceil))
        .flat_map(|v| (v.clamp(i16::MIN as f32, i16::MAX as f32) as i16).to_le_bytes())
        .collect();
    donor.form_id = form_id;
    donor.subs.retain(|s| !matches!(&s.sig, b"EDID" | b"OBND" | b"MODL" | b"MODT"));
    donor.subs.splice(
        0..0,
        [
            Sub { sig: *b"EDID", data: zstring(editor_id) },
            Sub { sig: *b"OBND", data: bounds },
            Sub { sig: *b"MODL", data: zstring(&format!("B21\\WaterVolumes\\{editor_id}.nif")) },
        ],
    );
    donor
}

impl Rules {
    fn convert(&self, world: &mut World<'_>) -> Result<usize, ConversionError> {
        let own_index = world.target.own_index();
        let candidates: Vec<(u32, u32, Vec<u8>)> = world
            .target_form_ids(b"REFR")
            .into_iter()
            .filter(|raw| raw >> 24 == own_index)
            .filter_map(|raw| {
                let rec = world.target_record(raw)?;
                let primitive = rec.first(b"XPRM")?.to_vec();
                Some((raw, u32_at(rec.first(b"NAME")?, 0)?, primitive))
            })
            .collect();
        if candidates.is_empty() {
            return Ok(0);
        }
        let all_ids: Vec<u32> = world.target.all_form_ids().map(|raw| raw & 0x00FF_FFFF).filter(|id| *id != 0).collect();
        world.reserve(all_ids);
        let synthetic = world.intern(SYNTHETIC_PLUGIN);
        let sources = crate::target_sources(world);
        let mut donors: FxHashMap<u32, Option<Rec>> = FxHashMap::default();
        let mut converted = 0;
        for (raw, base, primitive) in candidates {
            if (base >> 24) > own_index {
                continue;
            }
            let donor = match donors.get(&base) {
                Some(donor) => donor.clone(),
                None => {
                    let donor = world
                        .target_record(base)
                        .or_else(|| (base >> 24 != own_index).then(|| world.master_record_for_target(world.target_key(base)).ok()).flatten())
                        .filter(is_water_activator);
                    donors.insert(base, donor.clone());
                    donor
                }
            };
            let Some(donor) = donor else { continue };
            let half_extents = box_half_extents(&primitive).ok_or_else(|| ConversionError::Unsupported(format!("water primitive {raw:08X} has unsupported shape or invalid extents")))?;
            let mod_path = self.mod_path.as_ref().ok_or(ConversionError::InvalidData("water primitive conversion requires a mod output directory".into()))?;
            let reference_key = world.target_key(raw);
            let source = sources.get(&reference_key).copied().unwrap_or(reference_key);
            let local = source.local & 0x00FF_FFFF;
            let editor_id = format!("B21_FO76_WaterBox_{local:06X}");
            write_water_box(&mod_path.join("data/Meshes/B21/WaterVolumes").join(format!("{editor_id}.nif")), &editor_id, half_extents)?;
            let key = ConverterKey::new("ACTI.water_box", form(world.name(source), source.local));
            let new_key = world.allocate_keyed(FormKey { plugin: synthetic, local }, &key)?;
            let new_raw = world.target_raw(new_key).ok_or(ConversionError::InvalidData("water box base outside the target".into()))?;
            let base_rec = world.encode_target_record(water_base(donor, new_raw, &editor_id, half_extents))?;
            if world.contains(new_raw) {
                world.commit(vec![base_rec]);
            } else {
                world.add(base_rec);
            }
            let mut reference = world.target_record(raw).ok_or(ConversionError::InvalidData("water primitive ref vanished".into()))?;
            reference.subs.retain(|s| s.sig != *b"XPRM");
            if let Some(name) = reference.first_mut(b"NAME") {
                *name = new_raw.to_le_bytes().to_vec();
            }
            let reference = world.encode_target_record(reference)?;
            world.commit(vec![reference]);
            converted += 1;
        }
        eprintln!("[water_primitives] boxes_converted={converted}");
        Ok(converted)
    }
}

/// `TESObjectACTI::IsWater` is just "has `WNAM`", and FO4's water-height query then reads the first child
/// of the ref's 3D, which a model-less primitive does not have.
fn strip_modelless_water_type(rec: &mut Rec) -> bool {
    if !is_water_activator(rec) || rec.first(b"MODL").is_some_and(|model| model.iter().any(|byte| *byte != 0)) {
        return false;
    }
    rec.subs.retain(|s| s.sig != *b"WNAM");
    true
}

struct StripModellessWaterTypes;

impl RuleSet for StripModellessWaterTypes {
    fn run(&self, world: &mut World<'_>) -> Report {
        let mut report = Report::default();
        let own_index = world.target.own_index();
        let mut changed = Vec::new();
        for raw in world.target_form_ids(b"ACTI").into_iter().filter(|raw| raw >> 24 == own_index) {
            let Some(mut rec) = world.target_record(raw) else { continue };
            if !strip_modelless_water_type(&mut rec) {
                continue;
            }
            match world.encode_target_record(rec) {
                Ok(rec) => changed.push(rec),
                Err(error) => {
                    report.fail(STRIP_MODELLESS_WATER_TYPES.name, error.to_string());
                    return report;
                }
            }
        }
        report.changed(STRIP_MODELLESS_WATER_TYPES.name, changed.len());
        world.commit(changed);
        report
    }
}

impl RuleSet for Rules {
    fn run(&self, world: &mut World<'_>) -> Report {
        let mut report = Report::default();
        match self.convert(world) {
            Ok(converted) => {
                report.changed(FACTORY.name, converted);
                report.added(FACTORY.name, converted);
            }
            Err(error) => report.fail(FACTORY.name, error.to_string()),
        }
        report
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn activator(subs: &[(&[u8; 4], &[u8])]) -> Rec {
        Rec {
            sig: *b"ACTI",
            form_id: 0x0701_3A5A,
            flags: 0,
            version_control: 0,
            form_version: 131,
            version2: 0,
            subs: subs.iter().map(|(sig, data)| Sub { sig: **sig, data: data.to_vec() }).collect(),
        }
    }

    #[test]
    fn modelless_water_activator_loses_only_its_water_type() {
        let wnam = 0x0702_0D7A_u32.to_le_bytes();
        let mut collar = activator(&[(b"EDID", b"NVDLC03BombCollar\0"), (b"OBND", &[0; 12]), (b"SNAM", &[1; 4]), (b"WNAM", &wnam)]);
        assert!(strip_modelless_water_type(&mut collar));
        assert_eq!(collar.subs.iter().map(|s| &s.sig).collect::<Vec<_>>(), [b"EDID", b"OBND", b"SNAM"]);

        let mut empty_model = activator(&[(b"MODL", b"\0"), (b"WNAM", &wnam)]);
        assert!(strip_modelless_water_type(&mut empty_model));
        assert!(empty_model.first(b"WNAM").is_none());

        let mut sink = activator(&[(b"MODL", b"Clutter\\Bathroom\\Sink01.NIF\0"), (b"WNAM", &wnam)]);
        assert!(!strip_modelless_water_type(&mut sink));
        assert!(sink.first(b"WNAM").is_some());

        let mut trigger = activator(&[(b"EDID", b"Trigger\0")]);
        assert!(!strip_modelless_water_type(&mut trigger));
    }

    #[test]
    fn water_box_extents_accept_both_source_layouts_and_reject_invalid_shapes() {
        for length in [16, 32] {
            let mut bytes = vec![0; length];
            for (i, extent) in [2776.796875_f32, 2232.15625, 1543.6630859375].iter().enumerate() {
                bytes[i * 4..i * 4 + 4].copy_from_slice(&extent.to_le_bytes());
            }
            bytes[length - 4..].copy_from_slice(&1_u32.to_le_bytes());
            assert_eq!(box_half_extents(&bytes), Some([2776.796875, 2232.15625, 1543.6630859375]));
            bytes[..4].copy_from_slice(&f32::NAN.to_le_bytes());
            assert_eq!(box_half_extents(&bytes), None);
            bytes[..4].copy_from_slice(&(-1_f32).to_le_bytes());
            assert_eq!(box_half_extents(&bytes), None);
            bytes[..4].copy_from_slice(&1_f32.to_le_bytes());
            bytes[length - 4..].copy_from_slice(&2_u32.to_le_bytes());
            assert_eq!(box_half_extents(&bytes), None);
        }
        assert_eq!(box_half_extents(&[0; 15]), None);
    }

    #[test]
    fn water_base_replaces_name_bounds_and_model() {
        let donor = Rec {
            sig: *b"ACTI",
            form_id: 0x1643CB,
            flags: 0,
            version_control: 0,
            form_version: 131,
            version2: 0,
            subs: vec![
                Sub { sig: *b"EDID", data: b"TroughBathWater\0".to_vec() },
                Sub { sig: *b"MODL", data: b"Water\\TroughBathWater.nif\0".to_vec() },
                Sub { sig: *b"WNAM", data: 0x1643CE_u32.to_le_bytes().to_vec() },
            ],
        };
        assert!(is_water_activator(&donor));
        let base = water_base(donor, 0x0100_0900, "B21_FO76_WaterBox_000810", [100.25, 200.5, 300.75]);
        assert_eq!(base.form_id, 0x0100_0900);
        let sigs: Vec<&[u8; 4]> = base.subs.iter().map(|s| &s.sig).collect();
        assert_eq!(sigs, [b"EDID", b"OBND", b"MODL", b"WNAM"]);
        assert_eq!(base.subs[1].data, [-101_i16, -201, -301, 101, 201, 301].into_iter().flat_map(i16::to_le_bytes).collect::<Vec<_>>());
        assert_eq!(base.subs[2].data, b"B21\\WaterVolumes\\B21_FO76_WaterBox_000810.nif\0");
    }

    #[test]
    fn water_box_nif_keeps_the_child_and_volume_required_by_the_engine() {
        let dir = std::env::temp_dir().join(format!("conv_world_water_{}", std::process::id()));
        let path = dir.join("water.nif");
        write_water_box(&path, "WaterBox", [2776.796875, 2232.15625, 1543.6630859375]).unwrap();
        let nif = NifFile::load(path).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(nif.blocks.len(), 4);
        assert_eq!(nif.blocks[0].get_field("Children"), Some(&NifValue::Array(vec![NifValue::Ref(1)])));
        assert_eq!(nif.blocks[1].type_name, "BSMultiBoundNode");
        assert_eq!(nif.blocks[3].type_name, "BSMultiBoundOBB");
    }
}

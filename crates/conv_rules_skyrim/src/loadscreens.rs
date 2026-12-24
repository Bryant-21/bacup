//! `place_skyrim_loadscreen_models`: every converted Skyrim loading screen gets the `TRNS` FO4 frames its model with.
//!
//! A Skyrim `LSCR` places its model with `SNAM` (scale), `RNAM` (degrees), `XNAM` (offset) in the MistMenu scene,
//! viewed by a camera at `fUIMistMenu_Camera*_G` (-50, 600, 80) looking at (-50, 0, 0), moved by the first key
//! of the `MOD2` camera path (SkyrimSE.exe 0x966320) and, for a model with a `BSInvMarker`, turned by the
//! marker's rotation instead of a half turn (0x965e80). FO4 has none of those fields: `LoadingMenu` reads
//! position, rotation and scale from the `TNAM` transform and draws the model in front of a camera at the
//! origin looking down +Y; without one the model sits on the camera and fills the screen.
//!
//! The transform re-expresses the Skyrim model in its camera's frame, keeps the screen offset and size, and
//! moves it along the view axis by the ratio of the two frustums: Skyrim's MistMenu frustum is fixed by its
//! horizontal half-width `0.75 * tan(75 * 0.15 deg)`, FO4's UI camera by its vertical half-height
//! `tan(fDefaultFOV 80 * 0.15 deg)`.

use std::path::{Path, PathBuf};

use conv_core::engine::{Report, RuleFactory, RuleSet, RunContext};
use conv_core::converter_ids::{form, ConverterKey};
use conv_core::error::ConversionError;
use conv_core::plugin::{Rec, Sub};
use conv_core::world::{FormKey, World};
use nif_core_native::model::NifFile;
use nif_core_native::operations::access::num;
use rustc_hash::FxHashMap;

pub const PLACE_LOADSCREEN_MODELS: RuleFactory = RuleFactory { name: "place_skyrim_loadscreen_models", build };

type M3 = [[f64; 3]; 3];

const MIST_CAMERA: [f64; 3] = [-50.0, 600.0, 80.0];
const MIST_LOOK_AT: [f64; 3] = [-50.0, 0.0, 0.0];
/// The aspect both frustums are compared at; Skyrim rescales offset and scale past 16:9 (0x965f3c).
const ASPECT: f64 = 16.0 / 9.0;

/// The first key of each camera path Skyrim and its DLC use.
/// shortcut: a hand table, not a read of the camera NIF; read `NiTransformData` if mods with their own paths matter.
const CAMERA_PATH_STARTS: [(&str, [f64; 3]); 5] = [
    ("lscamerapanzoominsmall.nif", [0.0, -300.0, 16.0]),
    ("lscamerapanlftzoominbig.nif", [10.0, -250.0, 0.0]),
    ("lscamerapanrgtzoominbig.nif", [-10.0, -250.0, -5.0]),
    ("lscamerapanupzoominbig.nif", [0.0, -250.0, -15.0]),
    ("lscamerapandown01.nif", [0.0, -25.0, 35.0]),
];

fn build(run: &RunContext<'_>) -> Result<Option<Box<dyn RuleSet>>, ConversionError> {
    Ok(run.is_pair("skyrimse", "fo4").then(|| Box::new(Rules { meshes: run.source_extracted_dir.map(|d| d.join("meshes")) }) as Box<dyn RuleSet>))
}

struct Rules {
    meshes: Option<PathBuf>,
}

impl RuleSet for Rules {
    fn run(&self, world: &mut World<'_>) -> Report {
        let name = PLACE_LOADSCREEN_MODELS.name;
        let mut report = Report::default();
        let Some(source) = world.source.clone() else {
            report.fail(name, "missing source".into());
            return report;
        };
        let mut inv_by_model: FxHashMap<String, Option<[f64; 3]>> = FxHashMap::default();
        let mut changed = Vec::new();
        for &raw in source.form_ids(b"LSCR") {
            let Some(screen) = source.read(raw) else { continue };
            let fk = world.source_key(raw);
            let Some(target) = world.target_raw(world.map_source(fk).unwrap_or(fk)) else { continue };
            let Some(mut lscr) = world.target_record(target).filter(|r| r.sig == *b"LSCR" && !r.has(b"TNAM")) else { continue };
            let Some(at) = lscr.subs.iter().position(|s| s.sig == *b"NNAM") else { continue };

            let scale = screen.first(b"SNAM").and_then(|d| f32s(d).first().copied()).unwrap_or(1.0);
            let degrees = screen.first(b"RNAM").map(i16s).unwrap_or_default();
            let offset = screen.first(b"XNAM").map(f32s).unwrap_or_default();
            let path = screen.first(b"MOD2").map(zstring).unwrap_or_default();
            let start = camera_path_start(&path).unwrap_or_else(|| {
                if !path.is_empty() {
                    report.warn(name, format!("{raw:08X}: unknown camera path {path}, framed from the base camera"));
                }
                [0.0; 3]
            });
            let model = screen.first(b"NNAM").and_then(|d| source.read(u32::from_le_bytes(d.get(..4)?.try_into().ok()?))).and_then(|s| s.first(b"MODL").map(zstring));
            let inv = match (model, self.meshes.as_deref()) {
                (Some(model), Some(meshes)) => *inv_by_model.entry(model.to_ascii_lowercase()).or_insert_with(|| inv_marker(meshes, &model)),
                _ => None,
            };
            let rotation = [0, 1, 2].map(|i| f64::from(degrees.get(i).copied().unwrap_or(0)).to_radians());
            let offset = [0, 1, 2].map(|i| f64::from(offset.get(i).copied().unwrap_or(0.0)));
            let data = trns_data(f64::from(scale), rotation, offset, start, inv);

            let key = ConverterKey::new("TRNS.loadscreen", form(world.name(fk), fk.local));
            let synthetic = FormKey { plugin: world.intern(&format!("__b21_keyed__:{key}")), local: 1 };
            let transform = match world.allocate_keyed(synthetic, &key).and_then(|fk| world.target_raw(fk).ok_or_else(|| ConversionError::InvalidData(format!("{key} is outside the target")))) {
                Ok(raw) => raw,
                Err(error) => {
                    report.fail(name, format!("{raw:08X}: {error}"));
                    continue;
                }
            };
            // Without an EditorID, the source screen's object id: the output id may be a converter id.
            let editor_id = lscr.first(b"EDID").map(zstring).unwrap_or_else(|| format!("{:06X}", fk.local));
            world.add(Rec {
                sig: *b"TRNS",
                form_id: transform,
                flags: 0,
                version_control: 0,
                form_version: 131,
                version2: 0,
                subs: vec![
                    Sub { sig: *b"EDID", data: [format!("B21_LS_{editor_id}").as_bytes(), &[0]].concat() },
                    Sub { sig: *b"DATA", data: data.iter().flat_map(|v| v.to_le_bytes()).collect() },
                ],
            });
            lscr.subs.insert(at + 1, Sub { sig: *b"TNAM", data: transform.to_le_bytes().to_vec() });
            changed.push(lscr);
        }
        report.added(name, changed.len());
        report.changed(name, changed.len());
        world.commit(changed);
        report
    }
}

fn camera_path_start(path: &str) -> Option<[f64; 3]> {
    let file = path.rsplit(['\\', '/']).next()?.to_ascii_lowercase();
    CAMERA_PATH_STARTS.iter().find(|(name, _)| *name == file).map(|(_, start)| *start)
}

fn inv_marker(meshes: &Path, model: &str) -> Option<[f64; 3]> {
    let mut file = meshes.to_path_buf();
    file.extend(model.split(['\\', '/']).filter(|p| !p.is_empty()));
    let nif = NifFile::load_raw_arrays(file).ok()?;
    let marker = nif.blocks.iter().find(|b| b.type_name == "BSInvMarker")?;
    let milliradians = |axis: &str| marker.get_field(axis).and_then(num).map(|v| v * 0.001);
    Some([milliradians("Rotation X")?, milliradians("Rotation Y")?, milliradians("Rotation Z")?])
}

fn trns_data(scale: f64, rotation: [f64; 3], offset: [f64; 3], path_start: [f64; 3], inv: Option<[f64; 3]>) -> [f32; 9] {
    let camera = [MIST_CAMERA[0] - path_start[0], MIST_CAMERA[1] - path_start[1], MIST_CAMERA[2] + path_start[2]];
    let forward = normalize(sub(MIST_LOOK_AT, MIST_CAMERA));
    let right = normalize([forward[1], -forward[0], 0.0]);
    let up = cross(right, forward);
    let to_fo4_view: M3 = [right, forward, up];

    let relative = sub(offset, camera);
    let dolly = 0.75 * (75.0f64 * 0.15).to_radians().tan() / (ASPECT * (80.0f64 * 0.15).to_radians().tan());
    let position = [dot(relative, right), dot(relative, forward) * dolly, dot(relative, up)];

    let base = inv.map(euler).unwrap_or_else(|| euler([0.0, 0.0, std::f64::consts::PI]));
    let angles = angles(mul(mul(to_fo4_view, base), euler(rotation)));
    [position[0], position[1], position[2], angles[0], angles[1], angles[2], scale, -1.0, 1.0].map(|v| v as f32)
}

/// `NiMatrix3::FromEulerAnglesXYZ`: clockwise rotations, X·Y·Z (as `previs::f32ops::euler_rotation`).
fn euler(angles: [f64; 3]) -> M3 {
    let [(sx, cx), (sy, cy), (sz, cz)] = angles.map(|a| (-a).sin_cos());
    [[cy * cz, -cy * sz, sy], [sx * sy * cz + cx * sz, cx * cz - sx * sy * sz, -sx * cy], [sx * sz - cx * sy * cz, cx * sy * sz + sx * cz, cx * cy]]
}

fn angles(m: M3) -> [f64; 3] {
    let y = m[0][2].clamp(-1.0, 1.0).asin();
    let (x, z) = if m[0][2].abs() < 1.0 - 1e-9 { ((-m[1][2]).atan2(m[2][2]), (-m[0][1]).atan2(m[0][0])) } else { (m[2][1].atan2(m[1][1]), 0.0) };
    [-x, -y, -z]
}

fn mul(a: M3, b: M3) -> M3 {
    [0, 1, 2].map(|r| [0, 1, 2].map(|c| (0..3).map(|k| a[r][k] * b[k][c]).sum()))
}

fn sub(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

fn normalize(v: [f64; 3]) -> [f64; 3] {
    let length = dot(v, v).sqrt();
    v.map(|c| c / length)
}

fn f32s(data: &[u8]) -> Vec<f32> {
    data.chunks_exact(4).map(|c| f32::from_le_bytes(c.try_into().unwrap())).collect()
}

fn i16s(data: &[u8]) -> Vec<i16> {
    data.chunks_exact(2).map(|c| i16::from_le_bytes(c.try_into().unwrap())).collect()
}

fn zstring(data: &[u8]) -> String {
    String::from_utf8_lossy(data.split(|b| *b == 0).next().unwrap_or_default()).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use conv_core::mapper::MapperTable;
    use conv_core::plugin::Plugin;
    use std::f64::consts::PI;
    use std::sync::Arc;

    const ZOOM_IN_SMALL: [f64; 3] = [0.0, -300.0, 16.0];

    fn pitch() -> f64 {
        80f64.atan2(600.0)
    }

    fn assert_same_rotation(actual: [f32; 9], expected: [f64; 3]) {
        let (a, e) = (euler([0, 1, 2].map(|i| f64::from(actual[3 + i]))), euler(expected));
        for (r, row) in a.iter().enumerate() {
            for (c, value) in row.iter().enumerate() {
                assert!((value - e[r][c]).abs() < 1e-5, "{a:?} != {e:?}");
            }
        }
    }

    #[test]
    fn euler_angles_round_trip() {
        for angles in [[0.3, -0.4, 2.0], [-1.2, 0.1, -3.0], [0.0, 0.0, PI]] {
            let back = super::angles(euler(angles));
            assert!(back.iter().zip(angles).all(|(b, a)| (b - a).abs() < 1e-9), "{back:?} != {angles:?}");
        }
    }

    /// TownDawnstar01: the shield at (-10, 0, -10), scale 1.6, turned -20 degrees about Y, on LSCameraPanZoomInSmall.
    #[test]
    fn a_model_keeps_its_skyrim_framing_and_an_inventory_marker_turns_it() {
        let data = trns_data(1.6, [0.0, (-20f64).to_radians(), 0.0], [-10.0, 0.0, -10.0], ZOOM_IN_SMALL, None);
        let (sin, cos) = pitch().sin_cos();
        // Camera at (-50, 900, 96); the model is 40 to its left, 900 ahead, 106 below, seen 7.6 degrees from above.
        let (ahead, above) = (900.0 * cos + 106.0 * sin, 900.0 * sin - 106.0 * cos);
        let dolly = 0.75 * 11.25f64.to_radians().tan() / (16.0 / 9.0 * 12f64.to_radians().tan());
        let expected = [-40.0, ahead * dolly, above];
        assert!(data[..3].iter().zip(expected).all(|(a, e)| (f64::from(*a) - e).abs() < 1e-3), "{data:?}");
        assert!((130.0..400.0).contains(&data[1]), "as far from the camera as FO4's own loading screens: {data:?}");
        assert_same_rotation(data, [-pitch(), (-20f64).to_radians(), 0.0]);
        assert_eq!(data[6..], [1.6, -1.0, 1.0]);
        {
            let inv = [4.712, 6.283, 0.0];
            let data = trns_data(1.0, [0.0; 3], [0.0; 3], ZOOM_IN_SMALL, Some(inv));
            assert_same_rotation(data, [-inv[0] - pitch(), -inv[1], inv[2] + PI]);
        }
    }

    #[test]
    fn converted_loading_screens_get_a_transform() {
        let rec = |sig: &[u8; 4], form_id: u32, subs: Vec<(&[u8; 4], Vec<u8>)>| Rec {
            sig: *sig,
            form_id,
            flags: 0,
            version_control: 0,
            form_version: 44,
            version2: 0,
            subs: subs.into_iter().map(|(sig, data)| Sub { sig: *sig, data }).collect(),
        };
        let floats = |v: &[f32]| v.iter().flat_map(|f| f.to_le_bytes()).collect::<Vec<u8>>();
        let text = |s: &str| [s.as_bytes(), &[0]].concat();
        let source = Plugin::from_records(
            "Skyrim.esm",
            &[],
            &[
                rec(b"STAT", 0x10CC36, vec![(b"EDID", text("LoadScreenDawnStarShield")), (b"MODL", text("LoadScreenArt\\LoadScreenDawnStarShield.nif"))]),
                rec(
                    b"LSCR",
                    0x0167B5,
                    vec![
                        (b"EDID", text("TownDawnstar01")),
                        (b"NNAM", 0x10CC36u32.to_le_bytes().to_vec()),
                        (b"SNAM", floats(&[1.6])),
                        (b"RNAM", [0i16, -20, 0].iter().flat_map(|v| v.to_le_bytes()).collect()),
                        (b"ONAM", [-180i16, 180].iter().flat_map(|v| v.to_le_bytes()).collect()),
                        (b"XNAM", floats(&[-10.0, 0.0, -10.0])),
                        (b"MOD2", text("Cameras\\LSCameraPanZoomInSmall.nif")),
                    ],
                ),
            ],
        )
        .unwrap();
        let out = |local: u32| 0x0100_0000 | local;
        let onam = [-180i16, 180].iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>();
        let target = Plugin::from_records(
            "Skyrim.esm",
            &["Fallout4.esm"],
            &[rec(
                b"LSCR",
                out(0x0167B5),
                vec![(b"EDID", text("TownDawnstar01")), (b"NNAM", out(0x10CC36).to_le_bytes().to_vec()), (b"ONAM", onam), (b"MOD2", text("Cameras\\LSCameraPanZoomInSmall.nif"))],
            )],
        )
        .unwrap();
        let map = vec![(("Skyrim.esm".to_string(), 0x0167B5), ("Skyrim.esm".to_string(), 0x0167B5))];
        // The transform's id is its screen's key: the registry's, whatever else the run allocated.
        use conv_core::converter_ids::{ConverterIds, ConverterKey, Registry, RegistryEntry};
        let key = ConverterKey::new("TRNS.loadscreen", "skyrim.esm:0167B5");
        let registry = Registry::from_entries(vec![RegistryEntry { key, plugin: "Skyrim.esm".into(), object_id: 0xFF_FF00 }]).unwrap();
        let mut world = World::new(target, vec![], Some(Arc::new(source)))
            .with_mapper(&MapperTable { map, next_object_id: 0x800, ..Default::default() })
            .with_converter_ids(ConverterIds::new(Arc::new(registry)));
        let run = RunContext { source_game: "skyrimse", target_game: "fo4", ..Default::default() };
        let report = (PLACE_LOADSCREEN_MODELS.build)(&run).unwrap().unwrap().run(&mut world);
        let entry = &report.rules[0];
        assert!(entry.error.is_none() && entry.warnings.is_empty(), "{report:?}");
        assert_eq!((entry.added, entry.changed), (1, 1));

        let lscr = world.target_record(out(0x0167B5)).unwrap();
        assert_eq!(lscr.subs.iter().map(|s| s.sig).collect::<Vec<_>>(), [*b"EDID", *b"NNAM", *b"TNAM", *b"ONAM", *b"MOD2"]);
        let transform = world.target_record(u32::from_le_bytes(lscr.first(b"TNAM").unwrap().try_into().unwrap())).unwrap();
        assert_eq!((transform.sig, transform.form_id), (*b"TRNS", out(0xFF_FF00)));
        assert_eq!(transform.first(b"EDID").unwrap(), text("B21_LS_TownDawnstar01"));
        let expected = trns_data(f64::from(1.6f32), [0.0, (-20f64).to_radians(), 0.0], [-10.0, 0.0, -10.0], ZOOM_IN_SMALL, None);
        assert_eq!(transform.first(b"DATA").unwrap(), floats(&expected));

        let fnv = RunContext { source_game: "fnv", target_game: "fo4", ..Default::default() };
        assert!((PLACE_LOADSCREEN_MODELS.build)(&fnv).unwrap().is_none(), "FNV/FO3/Oblivion loading screens are 2D art with no model");
    }
}

//! The converted games' vehicles B21_Vehicles drives. Their assets cannot ship with the mod, so the fo76:fo4, fnv:fo4, fo3:fo4 and starfield:fo4
//! regens cut the drivable models on the user's machine: each spec entry (`nif_core::vehicle_cut`) cuts the converted model into
//! `spec.output` and its `wreck` into `wreck.output`, once the stage's jobs are done. Specs name meshes by pre-relocation paths.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Mutex, PoisonError};

use indexmap::IndexMap;
use nif_core_native::vehicle_cut::{Assembly, Extra, Spec, cut, parse_specs, thin, wreck};
use rayon::prelude::*;
use regen_core::{DataPath, JobKey, JobKind, JobRef, Sink};

const FO76: &str = include_str!("fo76_vehicles.json");
const FNV: &str = include_str!("fnv_vehicles.json");
const FO3: &str = include_str!("fo3_vehicles.json");
/// Written by B21_Vehicles' `tools/make_starfield_ships.py`: each ship's modules, as the game places them.
const STARFIELD: &str = include_str!("starfield_vehicles.json");
/// London's (folon:fo4): its meshes are Fallout 4's already, so London's asset stage cuts them from its own archives
/// (`london_assets::cut_vehicles`).
const FOLON: &str = include_str!("folon_vehicles.json");

pub(crate) struct Vehicles {
    /// "FO76", "FNV", "FO3" or "Starfield", for the log lines and job keys.
    game: &'static str,
    specs: IndexMap<String, Spec>,
    captured: Mutex<HashMap<String, Vec<u8>>>,
}

pub(crate) fn key(path: &str) -> String {
    let path = path.trim().replace('\\', "/").to_ascii_lowercase();
    path.trim_start_matches('/').trim_start_matches("data/").to_string()
}

/// A material path as [`Vehicles::material_copies`] keys it: [`key`] without the `materials/` folder,
/// which a material's paths may leave out.
pub(crate) fn material_key(path: &str) -> String {
    let path = key(path);
    path.strip_prefix("materials/").map_or(path.clone(), str::to_string)
}

/// A NIF job's source path as the specs name it: FNV's relocated `meshes/fnv/vehicles/x.nif` and a Gamebryo entry's
/// `Vehicles/x.nif` are both `meshes/vehicles/x.nif`.
pub(crate) fn mesh_key(source_path: &str) -> String {
    key(&format!("meshes/{}", super::nifs::mesh_relative_nif_path(source_path)))
}

impl Vehicles {
    /// The source game's specs; none for a game without drivable vehicles.
    pub(crate) fn load(source_game: &str) -> Option<Result<Self, String>> {
        let (game, specs) = match source_game.to_ascii_lowercase().as_str() {
            "fo76" => ("FO76", FO76),
            "fnv" => ("FNV", FNV),
            "fo3" => ("FO3", FO3),
            "starfield" => ("Starfield", STARFIELD),
            "folon" => ("London", FOLON),
            _ => return None,
        };
        Some(Self::from_json(game, specs))
    }

    fn from_json(game: &'static str, text: &str) -> Result<Self, String> {
        Ok(Self { game, specs: parse_specs(text)?, captured: Mutex::default() })
    }

    fn names(&self, wanted: &str) -> bool {
        self.specs.values().any(|spec| {
            let hulk = spec.wreck.as_ref().and_then(|wreck| wreck.source.as_deref());
            meshes(spec).chain(hulk).any(|path| key(path) == wanted)
        })
    }

    pub(crate) fn wants(&self, key: &str) -> bool {
        self.names(key)
    }

    /// The specs' `material_copies` for the materials stage: a material's [`material_key`] -> the paths its converted copies go to, in spec order.
    pub(crate) fn material_copies(&self) -> HashMap<String, Vec<String>> {
        let mut copies: HashMap<String, Vec<String>> = HashMap::new();
        for (copy, material) in self.specs.values().flat_map(|spec| &spec.material_copies) {
            copies.entry(material_key(material)).or_default().push(copy.clone());
        }
        copies
    }

    /// Keeps `bytes`, the mesh at `key`, when a spec names it.
    pub(crate) fn capture_bytes(&self, key: &str, bytes: Vec<u8>) {
        if self.wants(key) {
            self.captured.lock().unwrap_or_else(PoisonError::into_inner).insert(key.to_string(), bytes);
        }
    }

    pub(crate) fn capture(&self, key: &str, path: &Path) -> Result<(), String> {
        if !self.wants(key) {
            return Ok(());
        }
        let bytes = source_vfs::read(path).map_err(|error| format!("{} vehicle mesh {}: {error}", self.game, path.display()))?;
        self.captured.lock().unwrap_or_else(PoisonError::into_inner).insert(key.to_string(), bytes);
        Ok(())
    }

    /// Cuts every vehicle whose meshes this stage converted into the sink, and its wreck. A vehicle with a mesh missing or a failing
    /// cut is skipped with a warning (a failing wreck leaves its vehicle written). Returns `(is_warning, message)` lines in spec order.
    pub(crate) fn cut_all(&self, sink: &Sink, workers: Option<usize>) -> Vec<(bool, String)> {
        let guard = self.captured.lock().unwrap_or_else(PoisonError::into_inner);
        let captured = &*guard;
        // A stage that converted none of them (an asset selection, a test run) has nothing to cut.
        if captured.is_empty() {
            return vec![(false, format!("{} vehicles: none of their meshes were converted in this stage", self.game))];
        }
        let mesh = |path: &str| captured.get(&key(path)).cloned().ok_or_else(|| format!("{path} was not converted"));
        let specs: Vec<&Spec> = self.specs.values().collect();
        // The ships share most of their modules, and thinning one costs far more than joining it.
        let mut modules: Vec<(String, u64, u64)> = specs
            .iter()
            .filter_map(|spec| spec.assembly.as_ref().map(|plan| (spec, thinning(plan))))
            .flat_map(|(spec, (ratio, error))| meshes(spec).map(move |path| (key(path), ratio, error)))
            .collect();
        modules.sort_unstable();
        modules.dedup();
        let thinned = crate::worker_pool::install(workers, || {
            modules
                .into_par_iter()
                .map(|module| {
                    let bytes = mesh(&module.0).and_then(|bytes| guarded(|| thin(&bytes, f64::from_bits(module.1), f64::from_bits(module.2))));
                    (module, bytes)
                })
                .collect::<HashMap<_, _>>()
        });
        let thinned = match thinned {
            Ok(thinned) => thinned,
            Err(error) => return vec![(true, format!("{} vehicles skipped: worker pool: {error}", self.game))],
        };
        let made = |spec: &Spec| -> Result<Made, String> {
            let ready = |path: &str| match &spec.assembly {
                Some(plan) => {
                    let (ratio, error) = thinning(plan);
                    thinned[&(key(path), ratio, error)].clone()
                }
                None => mesh(path),
            };
            let source = ready(&spec.source)?;
            let extras = spec.extra.iter().map(|extra| ready(extra.source())).collect::<Result<Vec<_>, _>>()?;
            let model = guarded(|| cut(&source, &extras, spec))?;
            let parts: Vec<String> = model.parts.iter().map(|(part, triangles)| format!("{part} {triangles}")).collect();
            let at = DataPath::new(&spec.output).map_err(|error| error.to_string())?;
            let wreck = spec.wreck.as_ref().map(|plan| {
                let hulk = plan.source.as_deref().map(mesh).transpose()?;
                let bytes = guarded(|| wreck(&model.bytes, hulk.as_deref(), spec))?;
                Ok((DataPath::new(&plan.output).map_err(|error| error.to_string())?, bytes))
            });
            Ok(Made { at, model: model.bytes, parts: parts.join(", "), wreck })
        };
        let models: Vec<_> = match crate::worker_pool::install(workers, || specs.par_iter().map(|spec| made(spec)).collect()) {
            Ok(models) => models,
            Err(error) => return vec![(true, format!("{} vehicles skipped: worker pool: {error}", self.game))],
        };
        // Written in spec order, so the archive does not depend on which cut finished first.
        let put = |job: String, at: &DataPath, bytes: &[u8]| -> Result<(), String> {
            let by = JobRef { kind: JobKind::Nif, key: JobKey::new(JobKind::Nif, job.as_bytes(), &[]) };
            sink.put(at, bytes, by).map(drop).map_err(|error| error.to_string())
        };
        let game = self.game.to_ascii_lowercase();
        let mut lines = Vec::new();
        for (name, made) in self.specs.keys().zip(models) {
            let made = match made.and_then(|made| put(format!("{game}_vehicle {name}"), &made.at, &made.model).map(|()| made)) {
                Ok(made) => made,
                Err(error) => {
                    lines.push((true, format!("{} vehicle {name} skipped: {error}", self.game)));
                    continue;
                }
            };
            lines.push((false, format!("{} vehicle {name}: wrote {} ({})", self.game, made.at, made.parts)));
            match made.wreck.map(|wreck| wreck.and_then(|(at, bytes)| put(format!("{game}_vehicle_wreck {name}"), &at, &bytes).map(|()| at))) {
                Some(Ok(at)) => lines.push((false, format!("{} vehicle {name}: wrote its wreck {at}", self.game))),
                Some(Err(error)) => lines.push((true, format!("{} vehicle {name}: wreck skipped: {error}", self.game))),
                None => {}
            }
        }
        lines
    }
}

/// An assembly's `ratio` and `max_error`, as a key.
fn thinning(plan: &Assembly) -> (u64, u64) {
    (plan.ratio.to_bits(), plan.max_error.to_bits())
}

fn meshes(spec: &Spec) -> impl Iterator<Item = &str> {
    std::iter::once(spec.source.as_str()).chain(spec.extra.iter().map(Extra::source))
}

/// `work`, with a panic on an odd mesh made an error: it skips that vehicle or wreck, never the regen.
fn guarded<T>(work: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(work)).map_err(|_| "it panicked".to_string())?
}

/// A vehicle's cut model, its parts and its wreck (when its spec has one).
struct Made {
    at: DataPath,
    model: Vec<u8>,
    parts: String,
    wreck: Option<Result<(DataPath, Vec<u8>), String>>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use nif_core_native::model::{NifFile, NifValue};
    use nif_core_native::vehicle_cut::WRECK_TURN;

    const CONVERTED: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../extracted/fo76_converted_vehicles");

    #[test]
    fn specs_name_their_meshes_case_insensitively() {
        let vehicles = Vehicles::from_json("FO76", 
            r#"{"Cart": {"source": "Meshes\\Vehicles\\Cart.nif", "extra": ["meshes/vehicles/Gate.nif"], "output": "meshes/B21_Vehicles/Cart.nif", "yaw": 0, "hull": []}}"#,
        )
        .unwrap();
        assert!(vehicles.wants(&key("data/meshes/vehicles/cart.nif")));
        assert!(vehicles.wants(&key("MESHES/VEHICLES/GATE.NIF")));
        assert!(!vehicles.wants(&key("meshes/vehicles/cart01.nif")));
        assert!(Vehicles::from_json("FO76", r#"{"Cart": {"source": "a", "output": "b", "yaw": 0, "hull": [], "body": "c"}}"#).is_err());
        let copied = Vehicles::from_json("FO76", r#"{"Cart": {"source": "a", "output": "b", "yaw": 0, "hull": [],
            "material_copies": {"Materials/B21/Cart.bgsm": "Materials\\Vehicles\\Cart.BGSM"}}}"#).unwrap();
        assert_eq!(copied.material_copies(), HashMap::from([("vehicles/cart.bgsm".to_string(), vec!["Materials/B21/Cart.bgsm".to_string()])]));
        assert_eq!(material_key(r"Vehicles\Cart.bgsm"), material_key("data/Materials/vehicles/cart.BGSM"));
    }

    #[test]
    fn a_captured_mesh_is_cut_into_the_sink() {
        let source = Path::new(CONVERTED).join("meshes/vehicles/golf_cart/vehicle_golf_cart01.nif");
        if !source_vfs::is_file(&source) {
            println!("skipped: {} is absent", source.display());
            return;
        }
        let vehicles = Vehicles::from_json("FO76", GOLF_CART).unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let sink = Sink::loose(tmp.path().to_path_buf());
        vehicles.capture(&key("Meshes/Vehicles/Golf_Cart/Vehicle_Golf_Cart01.nif"), &source).unwrap();
        vehicles.capture(&key("meshes/other.nif"), Path::new("never read")).unwrap();

        let lines = vehicles.cut_all(&sink, Some(2));
        assert!(lines.iter().all(|(warning, _)| !warning), "{lines:?}");
        let model = NifFile::load(tmp.path().join("meshes/B21_Vehicles/SeventySix/GolfCart01.nif")).unwrap();
        assert!(model.blocks.iter().any(|b| matches!(b.get_field("Name"), Some(NifValue::String(n)) if n == "WheelF")));
        assert_eq!(sink.receipts().len(), 1);

        let none = Vehicles::from_json("FO76", GOLF_CART).unwrap().cut_all(&sink, Some(2));
        assert!(matches!(&none[..], [(false, line)] if line.contains("none of their meshes")), "{none:?}");
        let two = Vehicles::from_json("FO76", &GOLF_CART.replacen("{\"GolfCart\"", "{\"Other\": {\"source\": \"meshes/x.nif\", \"output\": \"meshes/x01.nif\", \"yaw\": 0, \"hull\": []}, \"GolfCart\"", 1)).unwrap();
        two.capture(&key("meshes/vehicles/golf_cart/vehicle_golf_cart01.nif"), &source).unwrap();
        let fresh = tempfile::tempdir().unwrap();
        let lines = two.cut_all(&Sink::loose(fresh.path().to_path_buf()), Some(2));
        assert!(lines.iter().any(|(warning, line)| *warning && line.contains("meshes/x.nif was not converted")), "{lines:?}");
        assert!(lines.iter().any(|(warning, line)| !*warning && line.contains("GolfCart")), "{lines:?}");
    }

    const GOLF_CART: &str = r#"{"GolfCart": {
        "source": "meshes/vehicles/golf_cart/vehicle_golf_cart01.nif", "output": "meshes/B21_Vehicles/SeventySix/GolfCart01.nif",
        "yaw": 90, "hull": ["Vehicle_Golf_Cart:0"], "hull_after_cut": true, "hull_floor": 20.0,
        "wheels": {"WheelRL": [-36.98, 48.78, 14.93], "WheelRR": [36.98, 48.78, 14.93], "WheelF": [0.53, -76.12, 14.93]},
        "wheel_radius": 14.7, "wheel_width": 20.4,
        "boxes": {"SteeringWheel": {"centre": [0.05, -12.78, 73.9], "boxes": [[-11, 11, -19, -6, 72, 76]]}}}}"#;

    /// The cut rebuilds the wrecked biplane's right wings as the left's mirror about the rolled airframe's middle and rounds the
    /// flat tyres.
    #[test]
    fn the_wrecked_biplane_and_the_flat_golf_cart_tyres_are_repaired() {
        let vehicles = Vehicles::load("fo76").expect("fo76").expect("fo76_vehicles.json");
        let biplane = &vehicles.specs["Biplane"];
        let (Some(plane), Some(cart)) = (cut_converted(biplane), cut_converted(&vehicles.specs["GolfCart"])) else { return };
        let [x0, z0, roll] = biplane.mirror.as_ref().expect("Biplane mirror").plane;
        let (sin, cos) = roll.to_radians().sin_cos();
        let reflect = |p: [f64; 3]| {
            let side = (p[0] - x0) * cos - (p[2] - z0) * sin;
            [p[0] - 2.0 * side * cos, p[1], p[2] + 2.0 * side * sin]
        };
        let near = |a: [f64; 3], b: [f64; 3]| (0..3).all(|k| (a[k] - b[k]).abs() <= 0.3);
        let shapes = shape_points(&plane);
        for (name, points) in shapes.iter().filter(|(name, _)| ["Base:0", "Base:1", "Base:3"].contains(&name.as_str())) {
            let right_wing: Vec<&[f64; 3]> = points.iter().filter(|p| p[0] > 120.0 && (0.0..200.0).contains(&p[1])).collect();
            assert!(!right_wing.is_empty(), "{name}: no right wing");
            let lonely: Vec<&&[f64; 3]> = right_wing.iter().filter(|p| !points.iter().any(|q| near(*q, reflect(***p)))).collect();
            assert!(lonely.is_empty(), "{name}: {} right-wing vertices are not the left's mirror, e.g. {:?}", lonely.len(), &lonely[..lonely.len().min(3)]);
        }
        let depth_and_height = |points: &[[f64; 3]], hub: [f64; 3], axis: [f64; 3], half: f64, radius: f64| {
            let dot = |a: [f64; 3], b: [f64; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
            let length = dot(axis, axis).sqrt();
            let axis = axis.map(|c| c / length);
            let up = [-axis[2] * axis[0], -axis[2] * axis[1], 1.0 - axis[2] * axis[2]];
            let up = up.map(|c| c / dot(up, up).sqrt());
            let heights: Vec<f64> = points
                .iter()
                .map(|p| [0, 1, 2].map(|k| p[k] - hub[k]))
                .filter(|q| dot(*q, axis).abs() <= half && (15.0 * 15.0..=radius * radius).contains(&(dot(*q, *q) - dot(*q, axis).powi(2))))
                .map(|q| dot(q, up))
                .collect();
            let reach = |sign: f64| heights.iter().map(|h| sign * h).fold(f64::NEG_INFINITY, f64::max);
            (reach(-1.0), reach(1.0))
        };
        let base = &shapes.iter().find(|(name, _)| name == "Base:0").expect("Base:0").1;
        for tyre in &biplane.round {
            let (depth, height) = depth_and_height(base, tyre.at, tyre.axis.unwrap_or([1.0, 0.0, 0.0]), tyre.width / 2.0, tyre.radius);
            assert!(height > 29.0 && (depth - height).abs() < 0.5, "biplane tyre at {:?}: {depth} below, {height} above", tyre.at);
        }
        for wheel in ["WheelF", "WheelRL", "WheelRR"] {
            let tread: Vec<[f64; 3]> = shape_points(&cart).into_iter().filter(|(name, _)| name.starts_with(&format!("{wheel}:"))).flat_map(|(_, p)| p).collect();
            let (depth, height) = depth_and_height(&tread, [0.0; 3], [1.0, 0.0, 0.0], 12.0, 22.0);
            assert!(height > 19.0 && (depth - height).abs() < 0.5, "golf cart {wheel}: {depth} below, {height} above");
        }
    }

    /// The spec cut from its converted mesh, none (and a note) without that mesh.
    fn cut_converted(spec: &Spec) -> Option<NifFile> {
        let source = Path::new(CONVERTED).join(key(&spec.source));
        if !source_vfs::is_file(&source) {
            println!("skipped: {} is absent", source.display());
            return None;
        }
        let model = cut(&source_vfs::read(&source).unwrap(), &[], spec).unwrap();
        Some(NifFile::from_bytes(&model.bytes, None).unwrap())
    }

    fn shape_points(nif: &NifFile) -> Vec<(String, Vec<[f64; 3]>)> {
        let point = |vertex: &NifValue| {
            let NifValue::Struct(fields) = vertex else { return None };
            match fields.get("Vertex") {
                Some(NifValue::Vec3(v)) => Some(v.map(f64::from)),
                Some(NifValue::Struct(at)) => Some(["x", "y", "z"].map(|k| match at.get(k) {
                    Some(NifValue::Float(f)) => *f,
                    _ => f64::NAN,
                })),
                _ => None,
            }
        };
        nif.blocks
            .iter()
            .filter(|b| b.type_name.ends_with("TriShape"))
            .filter_map(|block| {
                let Some(NifValue::String(name)) = block.get_field("Name") else { return None };
                let Some(NifValue::Array(vertices)) = block.get_field("Vertex Data") else { return None };
                Some((name.clone(), vertices.iter().filter_map(point).collect()))
            })
            .collect()
    }

    const FNV_CONVERTED: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../extracted/fnv_converted_vehicles");
    const FO3_CONVERTED: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../extracted/fo3_converted_vehicles");
    const STARFIELD_CONVERTED: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../extracted/starfield_converted_vehicles");
    const FOLON_MESHES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../extracted/folon_vehicles");

    /// Every shipped spec cuts its game's real converted mesh; its wreck reads back hung under the turn node, with collision and
    /// none on the root.
    #[test]
    fn every_shipped_spec_cuts_its_converted_mesh() {
        for (game, converted) in [("fo76", CONVERTED), ("fnv", FNV_CONVERTED), ("fo3", FO3_CONVERTED), ("folon", FOLON_MESHES), ("starfield", STARFIELD_CONVERTED)] {
            let vehicles = Vehicles::load(game).expect(game).unwrap_or_else(|error| panic!("{game}: {error}"));
            if !source_vfs::is_dir(&Path::new(converted)) {
                println!("skipped: {converted} is absent");
                continue;
            }
            cut_every_spec(&vehicles, converted);
        }
    }

    fn cut_every_spec(vehicles: &Vehicles, converted: &str) {
        for (name, spec) in &vehicles.specs {
            let read = |path: &str| source_vfs::read(Path::new(converted).join(key(path))).unwrap_or_else(|error| panic!("{name}: {path}: {error}"));
            let ready = |path: &str| match &spec.assembly {
                Some(plan) => thin(&read(path), plan.ratio, plan.max_error).unwrap_or_else(|error| panic!("{name}: {path}: {error}")),
                None => read(path),
            };
            let extras: Vec<Vec<u8>> = spec.extra.iter().map(|extra| ready(extra.source())).collect();
            let model = cut(&ready(&spec.source), &extras, spec).unwrap_or_else(|error| panic!("{name}: {error}"));
            let nif = NifFile::from_bytes(&model.bytes, None).unwrap_or_else(|error| panic!("{name}: output does not read back: {error}"));
            let named = |wanted: &str| nif.blocks.iter().any(|b| matches!(b.get_field("Name"), Some(NifValue::String(n)) if n == wanted));
            for node in spec.node_names() {
                assert!(named(node), "{name}: no node {node}");
            }
            assert!(model.parts.iter().all(|(_, triangles)| *triangles > 0), "{name}: {:?}", model.parts);
            println!("{name}: {:?}", model.parts);
            if let Some(plan) = &spec.wreck {
                let hulk = plan.source.as_deref().map(read);
                let bytes = wreck(&model.bytes, hulk.as_deref(), spec).unwrap_or_else(|error| panic!("{name}: wreck: {error}"));
                let nif = NifFile::from_bytes(&bytes, None).unwrap_or_else(|error| panic!("{name}: the wreck does not read back: {error}"));
                let turn = nif.blocks.iter().position(|b| matches!(b.get_field("Name"), Some(NifValue::String(n)) if n == WRECK_TURN));
                let turn = turn.unwrap_or_else(|| panic!("{name}: the wreck has no {WRECK_TURN}"));
                assert_eq!(nif.blocks[0].get_field("Children"), Some(&NifValue::Array(vec![NifValue::Ref(turn as i32)])), "{name}");
                assert_eq!(nif.blocks[0].get_field("Collision Object").map(NifValue::as_i64), Some(-1), "{name}: the root has collision");
                assert!(nif.blocks.iter().any(|b| b.type_name == "bhkNPCollisionObject"), "{name}: the wreck has no collision");
            }
        }
    }
}

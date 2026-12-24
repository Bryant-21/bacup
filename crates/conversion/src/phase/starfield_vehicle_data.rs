//! The B21_Vehicles catalog `F4SE/Plugins/B21_Vehicles/<output plugin>.json` (part of `emit_starfield_runtime_data`): per converted
//! Starfield vehicle FURN (one with a `BGSVehicleConfig` component), what B21_Vehicles needs that the FO4 record cannot hold, keyed
//! by the output `"Plugin|ObjectID"`. The format is documented in `mods/B21_Vehicles` `AGENTS.md` (`version` 1).

use std::io::Write;
use std::path::Path;

use conv_legacy_model::ids::SigCode;
use conv_rules_starfield::vehicle_data::{
    BARK_SUBTYPES, LookAtChain, Surfaces, VehicleConfig, boost_tuning, decode_look_at_chain, decode_vccd, decode_vmrt, fire_event, fo4_dust_patterns,
    havok_physics, link_entries, refl_forms, vwwd_events, wheel_entries, wwise_guid,
};
use esp_authoring_core::plugin_runtime::ParsedSubrecord;
use serde_json::{Map, Value, json};

use crate::phase::PhaseError;
use crate::phase::starfield_sounds::vehicle_extra_events;
use crate::session::HandleRawScan;

/// The folder B21_Vehicles reads every `*.json` catalog from, under the mod output.
pub const CATALOG_DIR: &str = "F4SE/Plugins/B21_Vehicles";
const METERS_TO_UNITS: f32 = 69.99125;
const STARFIELD_MARKER_ROW: usize = 28;
/// FO4 weapons fire from `ProjectileNode`; the turret NIF keeps Starfield's node of that name.
const MUZZLE_NODE: &str = "ProjectileNode";

#[derive(Clone)]
pub struct Seat {
    name: String,
    /// Metres, chassis space.
    offset: [f32; 3],
    rotation_z: f32,
    keyword: u32,
    keyword_editor_id: String,
}

/// The turret's weapon: its model, `QNAM` recharge time and fire event (Wwise GUID).
#[derive(Clone, Default)]
pub struct Turret {
    model: String,
    recharge_seconds: Option<f32>,
    fire: Option<[u8; 16]>,
}

/// The FX a vehicle names through its components (source raw FormIDs).
#[derive(Clone, Default)]
pub struct Fx {
    headlight: Option<u32>,
    boost: Option<u32>,
    vertical_boost: Option<u32>,
    thrusters: Vec<String>,
}

/// A source vehicle FURN, decoded (raw FormIDs still source ones).
pub struct SourceVehicle {
    raw: u32,
    editor_id: String,
    model: String,
    config: VehicleConfig,
    weapon: Option<u32>,
    turret: Vec<f32>,
    turret_weapon: Turret,
    seats: Vec<Seat>,
    sounds: Vec<(&'static str, Option<[u8; 16]>, Option<[u8; 16]>)>,
    surfaces: Option<Surfaces>,
    /// Effect-sequence and light-attachment `REFL` forms.
    effect_sequence: Option<u32>,
    fx: Fx,
    /// Per VCCD wheel, the measured (radius, width) in metres.
    measured: Vec<Option<[f32; 2]>>,
    /// The `VCSB` bone modifiers (`BMOD`s), in order, and those that are `LookAtChain`s.
    bone_modifiers: Vec<u32>,
    chains: Vec<LookAtChain>,
}

fn zstring(data: &[u8]) -> String {
    String::from_utf8_lossy(data.split(|&b| b == 0).next().unwrap_or_default()).into_owned()
}

fn u32s(data: &[u8]) -> Vec<u32> {
    data.chunks_exact(4)
        .map(|c| u32::from_le_bytes(c.try_into().unwrap()))
        .collect()
}

fn f32_at(data: &[u8], at: usize) -> f32 {
    data.get(at..at + 4)
        .map_or(0.0, |b| f32::from_le_bytes(b.try_into().unwrap()))
}

/// The NIF wheel node a VCCD IK driver names.
fn wheel_node(ik_driver: &str) -> String {
    ik_driver.replace("IKDriver", "Wheel")
}

/// One source FURN's subrecords (signature, data) as a vehicle; `None` without a decodable `VCCD`.
pub fn decode(raw: u32, fields: &[(&str, &[u8])]) -> Option<SourceVehicle> {
    let field = |sig: &str| fields.iter().find(|f| f.0 == sig).map(|f| f.1);
    let config = decode_vccd(field("VCCD")?)?;
    // Marker rows follow XMRK (an SNAM before it is the marker-model data).
    let after = fields
        .iter()
        .position(|f| f.0 == "XMRK")
        .map_or(fields.len(), |i| i + 1);
    let rows = fields[after..]
        .iter()
        .find(|f| f.0 == "SNAM")
        .map(|f| f.1)
        .unwrap_or_default();
    let names: Vec<String> = field("NNAM")
        .unwrap_or_default()
        .split(|&b| b == 0)
        .filter(|n| !n.is_empty())
        .map(|n| String::from_utf8_lossy(n).into_owned())
        .collect();
    let seats = rows
        .chunks_exact(STARFIELD_MARKER_ROW)
        .enumerate()
        .map(|(i, row)| Seat {
            name: names.get(i).cloned().unwrap_or_default(),
            offset: [0, 4, 8].map(|at| f32_at(row, at)),
            rotation_z: f32_at(row, 12),
            keyword: u32s(&row[16..20])[0],
            keyword_editor_id: String::new(),
        })
        .collect();
    // A component's REFL follows its BFCB name.
    let mut component = "";
    let mut headlight = None;
    let mut effect_sequence = None;
    for (sig, data) in fields {
        match *sig {
            "BFCB" => component = std::str::from_utf8(data).unwrap_or_default().trim_end_matches('\0'),
            "REFL" if component == "LightAttachmentFormComponent" => headlight = headlight.or(refl_forms(data).first().copied()),
            "REFL" if component == "BGSEffectSequenceComponent" => effect_sequence = effect_sequence.or(refl_forms(data).first().copied()),
            _ => {}
        }
    }
    Some(SourceVehicle {
        raw,
        editor_id: zstring(field("EDID").unwrap_or_default()),
        model: zstring(field("MODL").unwrap_or_default()),
        config,
        weapon: field("VCMT")
            .map(u32s)
            .and_then(|v| v.first().copied())
            .filter(|w| *w != 0),
        turret: field("VCTT")
            .map(|d| (0..7).map(|i| f32_at(d, i * 4)).collect())
            .unwrap_or_default(),
        turret_weapon: Turret::default(),
        seats,
        sounds: field("VWWD").map(vwwd_events).unwrap_or_default(),
        surfaces: field("VMRT").and_then(decode_vmrt),
        effect_sequence,
        fx: Fx { headlight, ..Fx::default() },
        measured: Vec::new(),
        bone_modifiers: field("VCSB").map(u32s).unwrap_or_default(),
        chains: Vec::new(),
    })
}

/// Printable runs of at least four bytes, in order.
fn blob_strings(data: &[u8]) -> Vec<(usize, String)> {
    let mut out = Vec::new();
    let mut start = None;
    for (i, b) in data.iter().chain(std::iter::once(&0)).enumerate() {
        match (b.is_ascii_graphic() || *b == b' ', start) {
            (true, None) => start = Some(i),
            (false, Some(s)) => {
                if i - s >= 4 {
                    out.push((s, String::from_utf8_lossy(&data[s..i]).into_owned()));
                }
                start = None;
            }
            _ => {}
        }
    }
    out
}

fn particle_key(path: &str) -> String {
    let lower = path.replace('\\', "/").to_ascii_lowercase();
    lower.trim_start_matches("data/").trim_start_matches("particles/").to_string()
}

/// The effect sequence's thruster nodes with the particle each plays: (node, `.psfx` key). An attachment names its `.psfx` first, then its node.
/// shortcut: reads the reflection blob's strings in order, not its class layout; upgrade with a REFL decoder.
fn thruster_particles(efsq: &[u8]) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    let mut particle = None;
    for (_, text) in blob_strings(efsq) {
        if text.to_ascii_lowercase().ends_with(".psfx") {
            particle = Some(particle_key(&text));
        } else if text.contains("Thruster")
            && let Some(p) = &particle
            && !out.iter().any(|(n, q)| *n == text && q == p)
        {
            out.push((text, p.clone()));
        }
    }
    out
}

/// Wheel extents in metres per VCCD wheel name: the union of its `<wheel>:<n>` or `<wheel>_Mesh:<n>` shapes' bounds as
/// (radius = half the larger of the Y/Z extents, width = the X extent; the chassis is +Y forward, +Z up).
/// shortcut: shape rotations and scales are ignored (the REV-8 wheels have none); upgrade if a wheel is rotated.
pub fn measure_wheels(nif_path: &Path, geometries_root: &Path, wheels: &[String]) -> Vec<Option<[f32; 2]>> {
    use nif_core_native::model::{NifFile, NifValue};
    use nif_core_native::sf_mesh::{read_sf_mesh, resolve_geometry_path};
    let Ok(nif) = NifFile::load(nif_path.to_path_buf()) else { return vec![None; wheels.len()] };
    wheels
        .iter()
        .map(|wheel| {
            let mut min = [f32::MAX; 3];
            let mut max = [f32::MIN; 3];
            for block in nif.blocks.iter().filter(|b| b.type_name == "BSGeometry") {
                let Some(NifValue::String(name)) = block.get_field("Name") else { continue };
                let Some(shape) = name.strip_prefix(wheel.as_str()) else { continue };
                if !shape.starts_with(':') && !shape.starts_with("_Mesh:") {
                    continue;
                }
                let Some(mesh_id) = nif_core_native::sf_convert::external_mesh_path(block) else { continue };
                let Ok(mesh) = read_sf_mesh(&resolve_geometry_path(geometries_root, &mesh_id)) else { continue };
                for p in &mesh.positions {
                    for axis in 0..3 {
                        min[axis] = min[axis].min(p[axis]);
                        max[axis] = max[axis].max(p[axis]);
                    }
                }
            }
            (min[0] <= max[0]).then(|| [(max[1] - min[1]).max(max[2] - min[2]) / 2.0, max[0] - min[0]])
        })
        .collect()
}

/// Every FURN of the source plugin whose `VCCD` decodes; `extracted` is the Starfield extract the wheels are measured from.
pub fn collect(scan: &HandleRawScan<'_>, extracted: Option<&Path>) -> Vec<SourceVehicle> {
    let subs = |raw: u32| scan.with_record_subrecords(raw, |f: &[ParsedSubrecord]| f.iter().map(|s| (s.signature.to_string(), s.data.to_vec())).collect::<Vec<_>>());
    let editor_id = |raw: u32| {
        scan.with_record_subrecords(raw, |f| {
            f.iter()
                .find(|s| s.signature == "EDID")
                .map(|s| zstring(&s.data))
        })
        .flatten()
        .unwrap_or_default()
    };
    let ids = |sig: &str| scan.raw_form_ids_of_sig(SigCode::from_str(sig).unwrap());
    let mut out = Vec::new();
    for raw in ids("FURN") {
        let Some(fields) = subs(raw) else { continue };
        let Some(mut vehicle) = decode(raw, &fields.iter().map(|(s, d)| (s.as_str(), &d[..])).collect::<Vec<_>>()) else { continue };
        for seat in &mut vehicle.seats {
            seat.keyword_editor_id = editor_id(seat.keyword);
        }
        if let Some(weapon) = vehicle.weapon.and_then(subs) {
            let field = |sig: &str| weapon.iter().find(|(s, _)| s == sig).map(|(_, d)| d.as_slice());
            let maps = ids("KSSM").into_iter().filter_map(|kssm| {
                let fields = subs(kssm)?;
                let guid: [u8; 16] = fields.iter().find(|(s, _)| s == "WED0")?.1.get(..16)?.try_into().ok()?;
                Some((fields.iter().filter(|(s, _)| s == "KNAM").flat_map(|(_, d)| u32s(d)).collect(), guid))
            });
            vehicle.turret_weapon = Turret {
                model: field("MODL").map(zstring).unwrap_or_default(),
                // Starfield WEAP QNAM: power AV, recharge time, recharge delay, ...
                recharge_seconds: field("QNAM").filter(|d| d.len() >= 8).map(|d| f32_at(d, 4)),
                fire: fire_event(&field("KWDA").map(u32s).unwrap_or_default(), maps),
            };
        }
        let efsq: Vec<u8> = vehicle
            .effect_sequence
            .and_then(subs)
            .map(|f| f.into_iter().filter(|(s, _)| s == "REFL").flat_map(|(_, d)| d).collect())
            .unwrap_or_default();
        let thrusters = thruster_particles(&efsq);
        let arto_of = |particle: &str| {
            ids("ARTO").into_iter().find(|&arto| {
                subs(arto).is_some_and(|f| {
                    f.iter().any(|(s, d)| s == "PTCL" && blob_strings(d).iter().any(|(_, t)| particle_key(t) == particle))
                })
            })
        };
        let pick = |vertical: bool| thrusters.iter().filter(|(n, _)| n.contains("Vertical") == vertical).find_map(|(_, p)| arto_of(p));
        vehicle.fx.boost = pick(false);
        // The vertical thrusters' trail has no ARTO of its own; the forward trail stands in.
        vehicle.fx.vertical_boost = pick(true).or(vehicle.fx.boost);
        vehicle.fx.thrusters = thrusters.into_iter().map(|(n, _)| n).fold(Vec::new(), |mut v, n| {
            if !v.contains(&n) {
                v.push(n);
            }
            v
        });
        vehicle.chains = vehicle
            .bone_modifiers
            .iter()
            .filter_map(|&bmod| subs(bmod)?.iter().find(|(s, _)| s == "DATA").and_then(|(_, d)| decode_look_at_chain(d)))
            .collect();
        if let Some(root) = extracted {
            let model = vehicle.model.replace('\\', "/");
            vehicle.measured = measure_wheels(&root.join("meshes").join(&model), &root.join("geometries"), &vehicle.config.wheels);
        }
        out.push(vehicle);
    }
    // shortcut: no ARTO plays the Moon Jumper's own BoostJet particle, so a vehicle without one borrows the first
    // vehicle's that has one (the REV-8's trail); upgrade by converting its `.psfx` into an ARTO of its own.
    let stand_in = out.iter().find_map(|v| v.fx.boost);
    for vehicle in out.iter_mut().filter(|v| v.fx.boost.is_none() && !v.fx.thrusters.is_empty()) {
        vehicle.fx.boost = stand_in;
        vehicle.fx.vertical_boost = vehicle.fx.vertical_boost.or(stand_in);
    }
    out
}

/// Source `DIAL`s by catalog bark key (the Starfield vehicle-passenger topic subtypes).
pub fn collect_barks(scan: &HandleRawScan<'_>) -> Vec<(&'static str, u32)> {
    let mut out = Vec::new();
    for raw in scan.raw_form_ids_of_sig(SigCode::from_str("DIAL").unwrap()) {
        let subtype = scan
            .with_record_subrecords(raw, |f| f.iter().find(|s| s.signature == "DATA").filter(|s| s.data.len() >= 4).map(|s| u16::from_le_bytes([s.data[2], s.data[3]])))
            .flatten();
        if let Some((_, key)) = BARK_SUBTYPES.iter().find(|(st, _)| Some(*st) == subtype) {
            out.push((*key, raw));
        }
    }
    out.sort();
    out
}

/// Output keys: `form` maps a source raw FormID to its output (plugin, local); `sndr` maps a Wwise event
/// GUID text or event name to the output key of its SNDR.
pub struct Keys<'a> {
    pub form: &'a mut dyn FnMut(u32) -> Option<(String, u32)>,
    pub sndr: &'a dyn Fn(&str) -> Option<String>,
}

/// `{ "version": 1, "vehicles": { key: entry } }`.
pub fn render(vehicles: &[SourceVehicle], barks: &[(&str, u32)], keys: Keys<'_>) -> Value {
    let form = keys.form;
    let mut key = |raw: u32| form(raw).map(|(plugin, local)| format!("{plugin}|{local:06X}"));
    let barks: Map<String, Value> = barks.iter().filter_map(|(k, raw)| Some((k.to_string(), json!(key(*raw)?)))).collect();
    let mut out = Map::new();
    for v in vehicles {
        let Some(own) = key(v.raw) else { continue };
        let seats: Vec<Value> = v
            .seats
            .iter()
            .map(|s| json!({ "marker": s.name, "keyword": s.keyword_editor_id, "keyword_form": key(s.keyword), "offset": s.offset, "rotation_z": s.rotation_z }))
            .collect();
        let nodes: Vec<String> = v.config.ik_drivers.iter().map(|d| wheel_node(d)).collect();
        let t = |i: usize| v.turret.get(i).copied().unwrap_or(0.0);
        let turret_offset = [t(0), t(1), t(2)].map(|m| m * METERS_TO_UNITS);
        let mut turret = json!({
            "offset": turret_offset,
            "pitch": t(3), "yaw": t(4), "roll": t(5), "scale": t(6),
            "muzzle_node": MUZZLE_NODE,
        });
        if let Some(model) = conv_rules_fo76::translate::strings::canonical_model_path(&v.turret_weapon.model) {
            turret["model"] = json!(model.replace('/', "\\"));
        }
        if let Some(recharge) = v.turret_weapon.recharge_seconds {
            turret["recharge_seconds"] = json!(recharge);
        }
        // FO4 plays a gun's keyword-mapped fire sound only for a weapon an actor fires; the plugin fires this one.
        if let Some(fire) = v.turret_weapon.fire.as_ref().and_then(|guid| wwise_guid(guid)).and_then(|guid| (keys.sndr)(&guid)) {
            turret["fire_sndr"] = json!(fire);
        }
        let sound = |start: Option<String>, stop: Option<String>, rtpc: Option<&str>| -> Option<Value> {
            let mut entry = json!({ "start_sndr": (keys.sndr)(&start?)?, "stop_sndr": stop.and_then(|s| (keys.sndr)(&s)) });
            if let Some(rtpc) = rtpc {
                entry["rtpc"] = json!(rtpc);
            }
            Some(entry)
        };
        let mut sounds = Map::new();
        for (name, start, stop) in &v.sounds {
            // The engine loop follows the Havok engine; the tire loops the wheel speed.
            let rtpc = match *name {
                "motor" => Some("rpm"),
                n if n.starts_with("tire_") => Some("speed"),
                _ => None,
            };
            let guid = |g: &Option<[u8; 16]>| g.as_ref().and_then(|g| wwise_guid(g));
            if let Some(entry) = sound(guid(start), guid(stop), rtpc) {
                sounds.insert(name.to_string(), entry);
            }
        }
        for (name, start, stop) in vehicle_extra_events(&v.editor_id) {
            if let Some(entry) = sound(Some(start.to_string()), Some(stop.to_string()), None) {
                sounds.insert(name.to_string(), entry);
            }
        }
        let mut fx = Map::new();
        for (name, form) in [("headlight", v.fx.headlight), ("boost", v.fx.boost), ("vertical_boost", v.fx.vertical_boost)] {
            if let Some(k) = form.and_then(&mut key) {
                fx.insert(name.into(), json!(k));
            }
        }
        if !v.fx.thrusters.is_empty() {
            fx.insert("thrusters".into(), json!(v.fx.thrusters));
        }
        let surfaces = v.surfaces.as_ref().map_or(Value::Null, |s| {
            json!({
                "dust": fo4_dust_patterns(&s.dust).into_iter().map(|(p, f)| json!({ "pattern": p, "form": key(f) })).collect::<Vec<_>>(),
                "friction": s.friction.iter().map(|(p, f)| json!({ "pattern": p, "value": f })).collect::<Vec<_>>(),
            })
        });
        let mut entry = json!({
            "editor_id": v.editor_id,
            // Boost and survey are the rover's abilities; B21_Vehicles leaves them off by default.
            "boost": true,
            "boost_tuning": boost_tuning(&v.config),
            "survey": true,
            "model": v.model,
            "seats": seats,
            "wheels": wheel_entries(&v.config, &nodes, &v.measured),
            "physics": havok_physics(&v.config),
            "turret": turret,
            "sounds": sounds,
            "fx": fx,
            "surfaces": surfaces,
            "barks": barks,
        });
        if let Some(weapon) = v.weapon.and_then(&mut key) {
            entry["weapon"] = json!(weapon);
        }
        if !v.chains.is_empty() {
            entry["links"] = json!(link_entries(&v.config, &nodes, &v.chains));
        }
        out.insert(own, entry);
    }
    json!({ "version": 1, "vehicles": out })
}

/// Writes the catalog `<mod_path>/F4SE/Plugins/B21_Vehicles/<output plugin>.json`; no file without a vehicle. Returns the vehicle count.
pub fn write(mod_path: &Path, vehicles: &[SourceVehicle], barks: &[(&str, u32)], keys: Keys<'_>) -> Result<usize, PhaseError> {
    let doc = render(vehicles, barks, keys);
    let entries = doc["vehicles"].as_object();
    let Some((plugin, _)) = entries.and_then(|v| v.keys().next()).and_then(|key| key.rsplit_once('|')) else { return Ok(0) };
    let directory = mod_path.join(CATALOG_DIR);
    std::fs::create_dir_all(&directory).map_err(|e| PhaseError::Internal(e.to_string()))?;
    let text =
        serde_json::to_string_pretty(&doc).map_err(|e| PhaseError::Internal(e.to_string()))?;
    let mut pending = tempfile::NamedTempFile::new_in(&directory)
        .map_err(|e| PhaseError::Internal(e.to_string()))?;
    pending
        .write_all(text.as_bytes())
        .map_err(|e| PhaseError::Internal(e.to_string()))?;
    pending
        .persist(directory.join(format!("{plugin}.json")))
        .map_err(|e| PhaseError::Internal(e.to_string()))?;
    Ok(entries.map_or(0, Map::len))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn starfield_data() -> std::path::PathBuf {
        std::env::var("STARFIELD_DATA_DIR").unwrap_or_else(|_| "C:/Games/Starfield/Data".into()).into()
    }

    fn main_checkout() -> std::path::PathBuf {
        std::env::var("MODKIT_MAIN_CHECKOUT").map(Into::into).unwrap_or_else(|_| Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))
    }

    /// B21_Vehicles `VehicleRules.h` `ParseVehicle`'s acceptance rules: a malformed vehicle or a mistyped key fails here.
    fn assert_plugin_parses(v: &Value) {
        assert!(v["boost"].is_boolean() && v["survey"].is_boolean());
        let physics = &v["physics"];
        let number = |g: &Value, k: &str| g.get(k).is_none_or(Value::is_number);
        for (group, keys) in [
            ("chassis", &["mass", "unit_inertia_yaw", "torque_roll_factor", "extra_torque_factor", "friction_equalizer", "max_velocity_for_positional_friction"][..]),
            ("steering", &["max_steering_angle_deg", "max_speed_full_steering_angle_kmh"]),
            ("engine", &["max_torque", "min_rpm", "opt_rpm", "max_rpm", "torque_factor_at_min_rpm", "resistance_factor_at_opt_rpm"]),
            ("transmission", &["downshift_rpm", "upshift_rpm", "clutch_delay_time", "reverse_gear_ratio", "top_speed_kmh"]),
            ("brake", &["wheels_min_time_to_block"]),
            ("aerodynamics", &["air_density", "frontal_area", "drag_coefficient", "lift_coefficient"]),
            ("velocity_damper", &["normal_spin_damping", "collision_spin_damping", "collision_threshold"]),
        ] {
            assert!(physics[group].is_object() || physics.get(group).is_none(), "{group}");
            assert!(keys.iter().all(|k| number(&physics[group], k)), "{group} numbers");
        }
        assert!(physics["chassis"]["mass"].as_f64().unwrap_or(1000.0) > 0.0);
        assert!(physics["driver_input"]["auto_reverse"].is_boolean());
        assert!(physics["aerodynamics"]["extra_gravity"].as_array().is_none_or(|a| a.len() == 3 && a.iter().all(Value::is_number)));
        assert!(physics["transmission"]["gear_ratios"].as_array().is_none_or(|g| g.iter().all(|r| r.as_f64().is_some_and(|r| r > 0.0))));
        let mut shared = physics["wheel"].as_object().cloned().unwrap_or_default();
        shared.extend(physics["suspension"].as_object().cloned().unwrap_or_default());
        shared.extend(physics["brake"].as_object().cloned().unwrap_or_default());
        let wheels = v["wheels"].as_array().expect("wheels");
        assert!((2..=8).contains(&wheels.len()));
        let mut axles = [false; 2];
        for wheel in wheels {
            let mut w = shared.clone();
            w.extend(wheel.as_object().unwrap().clone());
            assert!(w["node"].as_str().is_some_and(|n| !n.is_empty()));
            let axle = w["axle"].as_u64().expect("integer axle") as usize;
            axles[axle] = true;
            assert!(w.get("steers").is_none_or(Value::is_boolean) && w.get("handbrake").is_none_or(Value::is_boolean));
            for k in ["radius", "mass", "suspension_length"] {
                assert!(w.get(k).is_none_or(|x| x.as_f64().is_some_and(|x| x > 0.0)), "wheel {k}");
            }
        }
        assert!(axles[0] && axles[1], "both axles");
        for seat in v["seats"].as_array().into_iter().flatten() {
            assert!(seat["marker"].is_string() && seat["keyword"].is_string());
            assert!(seat["offset"].as_array().is_some_and(|o| o.len() == 3 && o.iter().all(Value::is_number)));
        }
        assert!(v.get("weapon").is_none_or(Value::is_string));
        let t = &v["turret"];
        assert!(t["model"].is_string() && t["muzzle_node"].is_string() && t["offset"].as_array().is_some_and(|o| o.len() == 3));
        assert!(t.get("fire_sndr").is_none_or(Value::is_string));
        for (_, s) in v["sounds"].as_object().unwrap() {
            assert!(s["start_sndr"].is_string() && (s["stop_sndr"].is_string() || s["stop_sndr"].is_null()));
            assert!(s.get("rtpc").is_none_or(|r| r == "rpm" || r == "speed"));
        }
        for (k, f) in v["fx"].as_object().unwrap() {
            assert!(if k == "thrusters" { f.as_array().is_some_and(|a| a.iter().all(Value::is_string)) } else { f.is_string() });
        }
        for d in v["surfaces"]["dust"].as_array().into_iter().flatten() {
            assert!(d["pattern"].is_string() && (d["form"].is_string() || d["form"].is_null()));
        }
        assert!(v["barks"].as_object().unwrap().values().all(Value::is_string));
    }

    fn subs(plugin: &conv_core::plugin::Plugin, local: u32) -> Vec<(String, Vec<u8>)> {
        let rec = plugin.read(plugin.own_index() << 24 | local).expect("record");
        rec.subs.iter().map(|s| (String::from_utf8_lossy(&s.sig).into_owned(), s.data.clone())).collect()
    }

    /// The REV-8 (SFBGS004.esm FURN 000033) decodes into a full catalog entry and prints it.
    /// `MODKIT_MAIN_CHECKOUT` names the checkout holding `extracted/`.
    #[test]
    #[ignore = "requires Starfield's SFBGS004.esm and extracted Starfield"]
    fn rev8_vehicle_data() {
        let plugin = conv_core::plugin::Plugin::open(&starfield_data().join("SFBGS004.esm")).expect("SFBGS004.esm");
        let rev8 = subs(&plugin, 0x33);
        let fields: Vec<(&str, &[u8])> = rev8.iter().map(|(s, d)| (s.as_str(), &d[..])).collect();
        let mut vehicle = decode(0xFE00_0033, &fields).expect("Rev8 VCCD decodes");
        assert_eq!((vehicle.fx.headlight, vehicle.effect_sequence), (Some(0xFE00_0029), Some(0xFE00_028C)));
        let efsq: Vec<u8> = subs(&plugin, 0x28C).into_iter().filter(|(s, _)| s == "REFL").flat_map(|(_, d)| d).collect();
        let thrusters = thruster_particles(&efsq);
        assert_eq!(thrusters[0], ("Rear_ThrusterForward".to_string(), "sfbgs004/buggy/roverboostertrail.psfx".to_string()));
        assert!(thrusters.iter().any(|(n, _)| n == "Left_ThrusterVerticalA"));
        let arto: Vec<String> = subs(&plugin, 0x5E).into_iter().filter(|(s, _)| s == "PTCL").flat_map(|(_, d)| blob_strings(&d)).map(|(_, t)| particle_key(&t)).collect();
        assert!(arto.contains(&thrusters[0].1), "SFBGS004_BuggyFX_AO plays the forward trail");
        vehicle.fx.boost = Some(0xFE00_005E);
        vehicle.fx.vertical_boost = vehicle.fx.boost;
        vehicle.fx.thrusters = vec!["Rear_ThrusterForward".into(), "Right_ThrusterVerticalA".into(), "Left_ThrusterVerticalA".into()];
        vehicle.chains = vehicle
            .bone_modifiers
            .iter()
            .filter_map(|&bmod| subs(&plugin, bmod & 0xFF_FFFF).into_iter().find(|(s, _)| s == "DATA").and_then(|(_, d)| decode_look_at_chain(&d)))
            .collect();
        assert_eq!(vehicle.chains.len(), 12, "VCSB's twelve LookAtChain modifiers");
        let extracted = main_checkout().join("extracted/starfield");
        vehicle.measured = measure_wheels(&extracted.join("meshes").join(vehicle.model.replace('\\', "/")), &extracted.join("geometries"), &vehicle.config.wheels);
        eprintln!("measured wheels {:?}", vehicle.measured);
        assert!(vehicle.measured.iter().all(|m| m.is_some_and(|[r, w]| (0.2..1.0).contains(&r) && (0.1..1.0).contains(&w))));
        let weapon = subs(&plugin, 0x289);
        let field = |sig: &str| weapon.iter().find(|(s, _)| s == sig).map(|(_, d)| d.as_slice());
        vehicle.turret_weapon = Turret {
            model: zstring(field("MODL").unwrap()),
            recharge_seconds: field("QNAM").map(|d| f32_at(d, 4)),
            fire: crate::phase::starfield_sounds::weapon_fire_event(&plugin, plugin.own_index() << 24 | 0x289),
        };
        let mut form = |raw: u32| Some(("SFBGS004.esm".to_string(), raw & 0xFF_FFFF));
        let sndr = |k: &str| Some(format!("Starfield.esm|SNDR {k}"));
        let doc = render(&[vehicle], &[("enter_vehicle", 0xFE00_02AD)], Keys { form: &mut form, sndr: &sndr });
        println!("{}", serde_json::to_string_pretty(&doc).unwrap());
        let v = &doc["vehicles"]["SFBGS004.esm|000033"];
        assert_eq!(v["editor_id"], "Rev8");
        assert_eq!((&v["boost"], &v["survey"]), (&json!(true), &json!(true)));
        assert_plugin_parses(v);
        assert_eq!(v["wheels"].as_array().unwrap().iter().map(|w| w["node"].as_str().unwrap()).collect::<Vec<_>>(), ["FrontLeftWheel", "FrontRightWheel", "RearLeftWheel", "RearRightWheel"]);
        assert_eq!(v["wheels"][3]["ik_driver"], "RearRightIKDriver");
        let p = &v["physics"];
        assert_eq!((p["chassis"]["mass"].clone(), p["engine"]["max_torque"].clone(), p["engine"]["max_rpm"].clone()), (json!(1000.0), json!(300.0), json!(7500.0)));
        assert_eq!(p["transmission"]["gear_ratios"], json!([2.0, 1.5, 1.0, 0.75]));
        assert_eq!(p["steering"]["max_steering_angle_deg"], json!(45.0));
        assert_eq!(v["weapon"], "SFBGS004.esm|000289");
        assert_eq!(v["seats"].as_array().unwrap().iter().map(|s| s["marker"].as_str().unwrap()).collect::<Vec<_>>(), ["DriverSeat", "CompanionSeat", "VascoSeat"]);
        assert!((v["seats"][1]["offset"][0].as_f64().unwrap() - 0.35).abs() < 1e-6, "metres");
        assert_eq!(v["turret"]["model"], "Actors\\SFBGS004\\sfbgs004_laserturret_rev8\\Mesh\\SFBGS_LaserTurret_Rev8.nif");
        assert_eq!(v["turret"]["recharge_seconds"], json!(2.0));
        let fire = v["turret"]["fire_sndr"].as_str().expect("the mounted laser's fire sound");
        let map = subs(&plugin, 0x291);
        let primary = &map.iter().find(|(s, _)| s == "WED0").unwrap().1;
        assert_eq!(crate::wwise::encode::guid_string_to_bytes(fire.trim_start_matches("Starfield.esm|SNDR ")).unwrap()[..], primary[..16]);
        let motor = v["sounds"]["motor"]["start_sndr"].as_str().unwrap();
        let vwwd = fields.iter().find(|f| f.0 == "VWWD").unwrap().1;
        assert_eq!(crate::wwise::encode::guid_string_to_bytes(motor.trim_start_matches("Starfield.esm|SNDR ")).unwrap()[..], vwwd[..16], "the sound phase's GUID text");
        assert_eq!(v["sounds"]["motor"]["rtpc"], "rpm");
        assert_eq!(v["sounds"]["boost"]["start_sndr"], "Starfield.esm|SNDR SFBGS004_CreationsVehicle_Boost_Play");
        assert_eq!(v["fx"]["headlight"], "SFBGS004.esm|000029");
        assert_eq!(v["fx"]["vertical_boost"], "SFBGS004.esm|00005E");
        assert_eq!(v["surfaces"]["dust"][0], json!({ "pattern": "*ice*", "form": "SFBGS004.esm|000334" }));
        assert_eq!(v["surfaces"]["dust"].as_array().unwrap().last().unwrap()["pattern"], "*");
        assert_eq!(v["barks"]["enter_vehicle"], "SFBGS004.esm|0002AD");
        let links = v["links"].as_array().unwrap();
        assert_eq!(links.len(), 16, "four IK drivers carrying the hubs, twelve aimed parts");
        assert_eq!(links[0], json!({ "node": "FrontLeftIKDriver", "kind": "axle", "wheels": ["FrontLeftWheel"] }));
        assert!(links.contains(&json!({ "node": "FrontLeftPistonBaseDriver", "kind": "arm", "target": "FrontLeftPistonUpperTarget", "wheels": ["FrontLeftWheel"] })));
        assert!(links.contains(&json!({ "node": "RearRightUpperPistonDriver", "kind": "arm", "target": "RearRightBasePistonTarget", "wheels": ["RearRightWheel"] })), "BMOD 011 repaired from its mirror");
    }

    fn vehicle(raw: u32) -> SourceVehicle {
        SourceVehicle {
            raw,
            editor_id: "Rev8".into(),
            model: String::new(),
            config: VehicleConfig { ik_drivers: vec!["FrontLeftIKDriver".into(); 4], wheels: vec!["w".into(); 4], values: vec![(152, 1000f32.to_bits())] },
            weapon: Some(0x0100_0289),
            turret: vec![0.0, 1.0, 0.0, 90.0, 90.0, 0.0, 1.0],
            turret_weapon: Turret::default(),
            seats: vec![Seat { name: "DriverSeat".into(), offset: [1.0, 2.0, 3.0], rotation_z: 0.0, keyword: 0x0100_0019, keyword_editor_id: "VehicleDriverSeat".into() }],
            sounds: vec![("motor", Some([1; 16]), None), ("horn", Some([2; 16]), Some([3; 16]))],
            surfaces: None,
            effect_sequence: None,
            fx: Fx { headlight: Some(0x0100_0029), ..Fx::default() },
            measured: vec![Some([0.5, 0.3]); 4],
            bone_modifiers: Vec::new(),
            chains: Vec::new(),
        }
    }

    #[test]
    fn the_catalog_is_written_where_b21_vehicles_reads_it() {
        let output = tempfile::tempdir().unwrap();
        let mut form = |raw: u32| Some(("Out.esm".to_string(), raw & 0xFFF | 0x800));
        let sndr = |_: &str| None::<String>;
        assert_eq!(write(output.path(), &[], &[], Keys { form: &mut form, sndr: &sndr }).unwrap(), 0);
        assert!(!output.path().join("F4SE").exists(), "no vehicle, no catalog");
        assert_eq!(write(output.path(), &[vehicle(0x0100_0033)], &[], Keys { form: &mut form, sndr: &sndr }).unwrap(), 1);
        let catalog = output.path().join("F4SE/Plugins/B21_Vehicles/Out.esm.json");
        let doc: Value = serde_json::from_str(&source_vfs::read_to_string(&catalog).unwrap()).unwrap();
        assert_eq!((&doc["version"], &doc["vehicles"]["Out.esm|000833"]["editor_id"]), (&json!(1), &json!("Rev8")));
        assert_eq!(std::fs::read_dir(catalog.parent().unwrap()).unwrap().count(), 1, "no temp file left beside it");
    }

    #[test]
    fn render_keys_by_output_form_and_skips_unconverted_vehicles() {
        let mut form = |raw: u32| (raw != 0x0100_0034).then(|| ("Out.esm".to_string(), raw & 0xFFF | 0x800));
        let horn = wwise_guid(&[2; 16]).unwrap();
        let sndr = move |k: &str| (k == horn).then(|| "Out.esm|000900".to_string());
        let doc = render(&[vehicle(0x0100_0033), vehicle(0x0100_0034)], &[("horizontal_collision", 0x0100_02AB)], Keys { form: &mut form, sndr: &sndr });
        assert_eq!(doc["version"], 1);
        let vehicles = doc["vehicles"].as_object().unwrap();
        assert_eq!(vehicles.keys().collect::<Vec<_>>(), ["Out.esm|000833"]);
        let v = &vehicles["Out.esm|000833"];
        assert_eq!((&v["boost"], &v["survey"]), (&json!(true), &json!(true)), "the rover's abilities are off by default in B21_Vehicles");
        assert_eq!((v["weapon"].as_str(), v["seats"][0]["keyword"].as_str()), (Some("Out.esm|000A89"), Some("VehicleDriverSeat")));
        assert_eq!(v["seats"][0]["offset"], json!([1.0, 2.0, 3.0]));
        assert_eq!(v["turret"]["offset"][1], json!(METERS_TO_UNITS));
        assert_eq!(v["wheels"][0]["node"], "FrontLeftWheel");
        assert_eq!(v["wheels"][0]["radius"], json!(0.5), "no size scale in the VCCD");
        assert_eq!(v["physics"]["chassis"]["mass"], json!(1000.0));
        assert!(v["sounds"].get("motor").is_none(), "no SNDR, no entry");
        assert_eq!(v["sounds"]["horn"], json!({ "start_sndr": "Out.esm|000900", "stop_sndr": null }));
        assert_eq!(v["fx"]["headlight"], "Out.esm|000829");
        assert_eq!(v["barks"]["horizontal_collision"], "Out.esm|000AAB");
        assert!(v.get("links").is_none(), "no bone modifiers, no links");
        let mut rover = vehicle(0x0100_0033);
        rover.chains = vec![LookAtChain { start: "FrontLeftAxelDriver".into(), target: "FrontLeftUpperAxelTarget".into(), end: "FrontLeftAxelDriver".into() }];
        let doc = render(&[rover], &[], Keys { form: &mut form, sndr: &sndr });
        let links = &doc["vehicles"]["Out.esm|000833"]["links"];
        assert_eq!((&links[0]["kind"], &links[4]["target"]), (&json!("axle"), &json!("FrontLeftUpperAxelTarget")));
    }
}

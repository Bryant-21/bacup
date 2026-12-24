//! Starfield vehicles (`BGSVehicleConfig` on a FURN, the SFBGS004 REV-8) as the catalog B21_Vehicles reads
//! from `F4SE/Plugins/B21_Vehicles/` (written by `emit_starfield_runtime_data`).
//!
//! `VCCD` layout (sf 1.16.244, form version 581): `BGSVehicleConfigFormComponent` loads it in `sub_140378010`
//! (called from the component's subrecord loader, vfunc 8 at 0x3776d0) into a 616-byte struct: 8 strings
//! (u32 length + zstring) at +0..+56, then 136 dwords and one byte in the stream order of [`STREAM_ORDER`]
//! (struct offsets; later fields arrived with later form versions, so the stream is not in struct order and
//! one byte at +516 sits in the middle). `bhkVehicleSetup` (vtbl 0x4c47098, build 0x23c2c10, called from
//! 0x131b730 with the struct at +144) copies the fields into the Havok `hknpVehicle*` components; the field
//! names in [`FIELDS`] are those components' members. Values are Havok space:
//! metres, kilograms, seconds.

use serde_json::{Map, Value, json};

/// VCCD struct offsets in stream order (each a dword except [`FLAG_OFFSET`]).
pub fn stream_order() -> Vec<u16> {
    let r = |a: u16, b: u16| (a..=b).step_by(4);
    r(144, 204)
        .chain(r(212, 228))
        .chain(r(236, 272))
        .chain(r(284, 296))
        .chain(r(300, 428))
        .chain(r(436, 476))
        .chain([FLAG_OFFSET])
        .chain(r(520, 564))
        .chain(r(568, 588))
        .chain(r(64, 140))
        .chain([432, 480, 232])
        .chain(r(484, 512))
        .chain([208, 276, 280])
        .chain(r(592, 608))
        .collect()
}

/// The one-byte field (read with size 1; no reader of it found yet).
pub const FLAG_OFFSET: u16 = 516;

/// Integer (enum) fields; every other dword is an `f32`.
const INTEGER_FIELDS: [u16; 3] = [144, 148, 236];

/// (struct offset, group, name, unit) of every VCCD field `bhkVehicleSetup` or its caller reads.
pub const FIELDS: &[(u16, &str, &str, &str)] = &[
    (
        144,
        "chassis",
        "forward_axis",
        "enum 0 +X, 1 +Y, 2 +Z, 3 -X, 4 -Y, 5 -Z",
    ),
    (
        148,
        "chassis",
        "up_axis",
        "enum 0 +X, 1 +Y, 2 +Z, 3 -X, 4 -Y, 5 -Z",
    ),
    (152, "chassis", "mass", "kg (set on the chassis body)"),
    (156, "chassis", "friction_equalizer", ""),
    (160, "chassis", "torque_roll_factor", ""),
    (164, "chassis", "torque_pitch_factor", ""),
    (168, "chassis", "torque_yaw_factor", ""),
    (172, "chassis", "chassis_unit_inertia_yaw", ""),
    (176, "chassis", "chassis_unit_inertia_roll", ""),
    (180, "chassis", "chassis_unit_inertia_pitch", ""),
    (184, "chassis", "extra_torque_factor", ""),
    (
        188,
        "chassis",
        "max_velocity_for_positional_friction",
        "m/s",
    ),
    (212, "wheels", "slip_angle", "rad"),
    (216, "wheels", "friction", ""),
    (
        220,
        "wheels",
        "size_scale",
        "x the wheel node's measured radius and width",
    ),
    (224, "wheels", "mass", "kg"),
    (228, "wheels", "viscosity_friction", ""),
    (232, "wheels", "max_friction", "<= 0: friction x a constant"),
    (
        236,
        "wheels",
        "wheel_collide",
        "enum 0 ray cast, else linear cast",
    ),
    (
        240,
        "suspension",
        "strength",
        "x sqrt(gravity / 9.81) at build",
    ),
    (
        244,
        "suspension",
        "damping_compression",
        "x sqrt(gravity / 9.81) at build",
    ),
    (
        248,
        "suspension",
        "damping_relaxation",
        "x sqrt(gravity / 9.81) at build",
    ),
    (252, "suspension", "length", "m"),
    (
        256,
        "suspension",
        "hardpoint_up_front",
        "m, added to length + the wheel's measured height",
    ),
    (
        260,
        "suspension",
        "hardpoint_up_rear",
        "m, added to length + the wheel's measured height",
    ),
    (
        264,
        "suspension",
        "hardpoint_forward_front",
        "m, added to the wheel's measured position",
    ),
    (
        268,
        "suspension",
        "hardpoint_back_rear",
        "m, added to the wheel's measured position",
    ),
    (
        272,
        "suspension",
        "hardpoint_half_track",
        "m, added to the wheel's measured position",
    ),
    (284, "steering", "max_steering_angle", "deg"),
    (
        288,
        "steering",
        "max_speed_full_steering_angle",
        "Havok vehicle speed units",
    ),
    (
        292,
        "transmission",
        "top_speed",
        "input of Havok calculatePrimaryTransmissionRatio",
    ),
    (
        296,
        "engine",
        "max_torque",
        "x |gravity| x a constant at build",
    ),
    (300, "engine", "min_rpm", "rpm"),
    (304, "engine", "max_rpm", "rpm"),
    (308, "engine", "opt_rpm", "rpm"),
    (312, "engine", "torque_factor_at_min_rpm", ""),
    (316, "engine", "torque_factor_at_max_rpm", ""),
    (320, "engine", "resistance_factor_at_min_rpm", ""),
    (324, "engine", "resistance_factor_at_max_rpm", ""),
    (328, "engine", "resistance_factor_at_opt_rpm", ""),
    (332, "transmission", "downshift_rpm", "rpm"),
    (336, "transmission", "upshift_rpm", "rpm"),
    (340, "transmission", "clutch_delay_time", "s"),
    (344, "transmission", "reverse_gear_ratio", ""),
    (348, "transmission", "gear_ratio_1", ""),
    (352, "transmission", "gear_ratio_2", ""),
    (356, "transmission", "gear_ratio_3", ""),
    (360, "transmission", "gear_ratio_4", ""),
    (
        364,
        "transmission",
        "wheels_torque_ratio_front",
        "per front wheel",
    ),
    (
        368,
        "transmission",
        "wheels_torque_ratio_rear",
        "per rear wheel",
    ),
    (
        372,
        "brake",
        "max_braking_torque",
        "per wheel, all on the handbrake",
    ),
    (376, "brake", "min_pedal_input_to_block", ""),
    (380, "brake", "wheels_min_time_to_block", "s"),
    (384, "aerodynamics", "air_density", ""),
    (388, "aerodynamics", "frontal_area", "m2"),
    (392, "aerodynamics", "drag_coefficient", ""),
    (396, "aerodynamics", "lift_coefficient", ""),
    (
        400,
        "aerodynamics",
        "extra_gravity",
        "x the gravity direction",
    ),
    (404, "velocity_damper", "normal_spin_damping", ""),
    (408, "velocity_damper", "collision_spin_damping", ""),
    (412, "velocity_damper", "collision_threshold", ""),
];

/// (struct offset, catalog name) of the boost fields (the CK's VertBoostForce .. BoostRechargeDuration), which the
/// per-frame boost update reads (sf 1.16.244 0x13211f0), not the Havok setup: forces in newtons, applied while held;
/// the forward one's top speed in m/s; the seconds a full meter lasts boosting each way; the refill's delay and seconds.
pub const BOOST: [(u16, &str); 8] = [
    (424, "vertical_force"),
    (428, "forward_force"),
    (432, "forward_force_in_water"),
    (436, "forward_max_speed"),
    (440, "forward_seconds"),
    (444, "vertical_seconds"),
    (448, "recharge_delay"),
    (452, "recharge_seconds"),
];

pub fn boost_tuning(config: &VehicleConfig) -> Value {
    Value::Object(BOOST.iter().filter_map(|(offset, name)| Some((name.to_string(), json!(f32::from_bits(config.value(*offset)?))))).collect())
}

/// VCCD struct offset → `hknpBSVehicleBuoyancy` member offset (Starfield's water buoyancy; member names unknown).
pub const BUOYANCY: [(u16, u16); 15] = [
    (456, 0),
    (460, 4),
    (464, 8),
    (468, 12),
    (472, 16),
    (476, 24),
    (480, 20),
    (484, 32),
    (488, 36),
    (492, 40),
    (496, 44),
    (500, 48),
    (504, 52),
    (508, 56),
    (512, 60),
];

#[derive(Debug, Clone, PartialEq)]
pub struct VehicleConfig {
    /// `FrontLeftIKDriver`, `FrontRightIKDriver`, `RearLeftIKDriver`, `RearRightIKDriver` (REV-8).
    pub ik_drivers: Vec<String>,
    /// Front left, front right, rear left, rear right wheel nodes.
    pub wheels: Vec<String>,
    /// Struct offset → raw dword (the [`FLAG_OFFSET`] byte widened).
    pub values: Vec<(u16, u32)>,
}

impl VehicleConfig {
    pub fn value(&self, offset: u16) -> Option<u32> {
        self.values
            .iter()
            .find(|(o, _)| *o == offset)
            .map(|(_, v)| *v)
    }

    fn json_value(&self, offset: u16) -> Value {
        let Some(v) = self.value(offset) else {
            return Value::Null;
        };
        if INTEGER_FIELDS.contains(&offset) || offset == FLAG_OFFSET {
            json!(v)
        } else {
            json!(f32::from_bits(v))
        }
    }
}

/// `VCCD` → its strings and values; `None` when it is not the 8-string, 136-dword-and-a-byte layout.
pub fn decode_vccd(data: &[u8]) -> Option<VehicleConfig> {
    let mut at = 0usize;
    let mut strings = Vec::new();
    for _ in 0..8 {
        let len = u32::from_le_bytes(data.get(at..at + 4)?.try_into().ok()?) as usize;
        let text = data.get(at + 4..at + 4 + len)?;
        strings.push(String::from_utf8_lossy(text.strip_suffix(&[0]).unwrap_or(text)).into_owned());
        at += 4 + len;
    }
    let mut values = Vec::new();
    for offset in stream_order() {
        let value = if offset == FLAG_OFFSET {
            at += 1;
            u32::from(*data.get(at - 1)?)
        } else {
            at += 4;
            u32::from_le_bytes(data.get(at - 4..at)?.try_into().ok()?)
        };
        values.push((offset, value));
    }
    (at == data.len()).then(|| VehicleConfig {
        wheels: strings.split_off(4),
        ik_drivers: strings,
        values,
    })
}

/// The decoded `VCCD` as `{ group: { name: value } }` plus `buoyancy` (`"+0x18"`: value, by member offset)
/// and `unknown` (`"vccd+0x040"`: value) for the fields no reader was traced for.
pub fn physics_json(config: &VehicleConfig) -> Value {
    let mut groups = Map::new();
    for (offset, group, name, _) in FIELDS {
        let entry = groups
            .entry(group.to_string())
            .or_insert_with(|| Value::Object(Map::new()));
        entry
            .as_object_mut()
            .unwrap()
            .insert(name.to_string(), config.json_value(*offset));
    }
    let buoyancy: Map<String, Value> = BUOYANCY
        .iter()
        .map(|(o, member)| (format!("+0x{member:02X}"), config.json_value(*o)))
        .collect();
    groups.insert("buoyancy".into(), Value::Object(buoyancy));
    let known = |o: u16| FIELDS.iter().any(|f| f.0 == o) || BUOYANCY.iter().any(|b| b.0 == o);
    let unknown: Map<String, Value> = config
        .values
        .iter()
        .filter(|(o, _)| !known(*o))
        .map(|(o, _)| (format!("vccd+0x{o:03X}"), config.json_value(*o)))
        .collect();
    groups.insert("unknown".into(), Value::Object(unknown));
    Value::Object(groups)
}

/// FO4 world gravity (m/s²). `bhkVehicleSetup` scales engine torque by `|g| x 1/9.8` (vfunc 11, constant
/// `0x4F040C8`) and the suspension strength and damping by `sqrt(|g| x 1/9.8)` (vfunc 8), so at FO4's
/// gravity both factors are 1 and the raw values are the Havok values.
pub const HAVOK_GRAVITY: f32 = 9.8;
/// vfunc 10 passes `top_speed x 2.2374146` (`0x4F047EC`, m/s to mph) to Havok's
/// `calculatePrimaryTransmissionRatio` (`0x30a57f0`), which multiplies by 1.609 (mph to km/h).
const TOP_SPEED_TO_KMH: f32 = 2.237_414_6 * 1.609;
const MS_TO_KMH: f32 = 3.6;

/// The vehicle catalog's `physics` groups (B21_Vehicles `AGENTS.md`): what `bhkVehicleSetup` (vtbl
/// `0x4c47098`, slots 4-16, sf 1.16.244) writes into the Havok components, in Havok units. Left out (Havok
/// defaults): chassis `gravity` (scaled per planet at build), `normal_clipping_angle_cos`,
/// `max_friction_solver_mass_ratio` and `clutch_slip_rpm` (Starfield does not set them). The per-wheel
/// `radius`/`width`/`torque_ratio` are in [`wheel_entries`]; `raw` is the decoded `VCCD` ([`physics_json`]).
pub fn havok_physics(config: &VehicleConfig) -> Value {
    let f = |offset: u16| config.value(offset).map(f32::from_bits);
    let group = |rows: &[(&str, Option<f32>)]| -> Value {
        Value::Object(rows.iter().filter_map(|(k, v)| Some((k.to_string(), json!((*v)?)))).collect())
    };
    let mut transmission = group(&[
        ("downshift_rpm", f(332)),
        ("upshift_rpm", f(336)),
        ("clutch_delay_time", f(340)),
        ("reverse_gear_ratio", f(344)),
        ("top_speed_kmh", f(292).map(|v| v * TOP_SPEED_TO_KMH)),
    ]);
    if let Some(gears) = [348, 352, 356, 360].into_iter().map(f).collect::<Option<Vec<f32>>>() {
        transmission["gear_ratios"] = json!(gears);
    }
    let mut aerodynamics = group(&[("air_density", f(384)), ("frontal_area", f(388)), ("drag_coefficient", f(392)), ("lift_coefficient", f(396))]);
    if let Some(extra) = f(400) {
        // vfunc 7: the gravity direction x the value.
        aerodynamics["extra_gravity"] = json!([0.0, 0.0, -extra]);
    }
    json!({
        "chassis": group(&[
            ("mass", f(152)),
            ("friction_equalizer", f(156)),
            ("torque_roll_factor", f(160)),
            ("torque_pitch_factor", f(164)),
            ("torque_yaw_factor", f(168)),
            ("unit_inertia_yaw", f(172)),
            ("unit_inertia_roll", f(176)),
            ("unit_inertia_pitch", f(180)),
            ("extra_torque_factor", f(184)),
            ("max_velocity_for_positional_friction", f(188)),
        ]),
        // vfunc 13 writes constants.
        "driver_input": { "slope_change_point_x": 0.8, "initial_slope": 0.7, "dead_zone": 0.0, "auto_reverse": true },
        // vfunc 12: the angle x deg-to-rad; the speed goes to Havok as is (m/s).
        "steering": group(&[
            ("max_steering_angle_deg", f(284)),
            ("max_speed_full_steering_angle_kmh", f(288).map(|v| v * MS_TO_KMH)),
        ]),
        "engine": group(&[
            ("max_torque", f(296)),
            ("min_rpm", f(300)),
            ("max_rpm", f(304)),
            ("opt_rpm", f(308)),
            ("torque_factor_at_min_rpm", f(312)),
            ("torque_factor_at_max_rpm", f(316)),
            ("resistance_factor_at_min_rpm", f(320)),
            ("resistance_factor_at_max_rpm", f(324)),
            ("resistance_factor_at_opt_rpm", f(328)),
        ]),
        "transmission": transmission,
        "brake": group(&[
            ("max_braking_torque", f(372)),
            ("min_pedal_input_to_block", f(376)),
            ("wheels_min_time_to_block", f(380)),
        ]),
        // vfunc 4; a max friction <= 0 means friction x a constant not read yet, so Havok's default stays.
        "wheel": group(&[
            ("slip_angle", f(212)),
            ("friction", f(216)),
            ("mass", f(224)),
            ("viscosity_friction", f(228)),
            ("max_friction", f(232).filter(|v| *v > 0.0)),
            ("force_feedback_multiplier", Some(0.1)),
            ("max_contact_body_acceleration", Some(2.0 * HAVOK_GRAVITY)),
        ]),
        "suspension": group(&[
            ("suspension_length", f(252)),
            ("suspension_strength", f(240)),
            ("damping_compression", f(244)),
            ("damping_relaxation", f(248)),
        ]),
        "aerodynamics": aerodynamics,
        "velocity_damper": group(&[
            ("normal_spin_damping", f(404)),
            ("collision_spin_damping", f(408)),
            ("collision_threshold", f(412)),
        ]),
        "raw": physics_json(config),
    })
}

/// One `wheels[]` entry per VCCD wheel (FL, FR, RL, RR) on the NIF node `nodes[i]`. `measured` is the
/// wheel geometry's (radius, width) in metres, which vfunc 4 scales by the +220 size scale. vfunc 4 puts
/// wheels 0-1 on axle 0, vfunc 12 steers wheels 0-1, vfunc 9 connects every wheel to the handbrake, and
/// vfunc 10 gives the front pair the +364 torque ratio and the rear pair +368. `hardpoint_up_offset`
/// (m, vfunc 8): Starfield's hardpoint is this much off `suspension_length` above the measured wheel centre.
pub fn wheel_entries(config: &VehicleConfig, nodes: &[String], measured: &[Option<[f32; 2]>]) -> Vec<Value> {
    let f = |offset: u16| config.value(offset).map(f32::from_bits);
    let scale = f(220).unwrap_or(1.0);
    (0..config.wheels.len())
        .map(|i| {
            let front = i < 2;
            let mut wheel = json!({
                "node": nodes.get(i).unwrap_or(&config.wheels[i]),
                "geometry": config.wheels[i],
                "ik_driver": config.ik_drivers.get(i),
                "axle": u8::from(!front),
                "steers": front,
                "handbrake": true,
            });
            if let Some([radius, width]) = measured.get(i).copied().flatten() {
                wheel["radius"] = json!(radius * scale);
                wheel["width"] = json!(width * scale);
            }
            if let Some(ratio) = f(if front { 364 } else { 368 }) {
                wheel["torque_ratio"] = json!(ratio);
            }
            if let Some(up) = f(if front { 256 } else { 260 }) {
                wheel["hardpoint_up_offset"] = json!(up);
            }
            wheel
        })
        .collect()
}

/// A `BMOD` bone modifier of type `LookAtChain` (Starfield's `LookAtChainData`): the chain's first node turns its
/// local +Z at `target`, through to `end`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LookAtChain {
    pub start: String,
    pub target: String,
    pub end: String,
}

/// A u32 length (with the NUL) and that many bytes, as text.
fn counted_string(data: &[u8], at: &mut usize) -> Option<String> {
    let length = u32::from_le_bytes(data.get(*at..*at + 4)?.try_into().ok()?) as usize;
    let bytes = data.get(*at + 4..*at + 4 + length)?;
    *at += 4 + length;
    Some(String::from_utf8_lossy(bytes.split(|&b| b == 0).next().unwrap_or_default()).into_owned())
}

/// A `BMOD` `DATA`: the type name, then for `LookAtChain` the chain start, the target, a float the update never
/// reads, and the chain end. `None` for any other type.
pub fn decode_look_at_chain(data: &[u8]) -> Option<LookAtChain> {
    let mut at = 0;
    if counted_string(data, &mut at)? != "LookAtChain" {
        return None;
    }
    let start = counted_string(data, &mut at)?;
    let target = counted_string(data, &mut at)?;
    at += 4;
    let end = counted_string(data, &mut at)?;
    Some(LookAtChain { start, target, end })
}

/// The name for the other side: its first `Left` becomes `Right` or the other way round (any case: the REV-8 spells
/// `RearRIght`).
fn mirrored(name: &str) -> String {
    let lower = name.to_ascii_lowercase();
    match (lower.find("left"), lower.find("right")) {
        (Some(i), _) => format!("{}Right{}", &name[..i], &name[i + 4..]),
        (None, Some(i)) => format!("{}Left{}", &name[..i], &name[i + 5..]),
        (None, None) => name.to_string(),
    }
}

/// The B21_Vehicles `links` (its AGENTS.md): first each wheel's IK driver as its hub's carrier (a one-wheel `axle`;
/// the wheel node `nodes[i]` hangs under it), then each `LookAtChain` in the `VCSB` order (a parent before its child)
/// as a link that aims at its target, on the wheel whose IK driver's side its start names. Only one-node chains
/// (end = start) turn in Starfield; a longer one is replaced by the other side's chain for its end node, mirrored:
/// the REV-8's rear-right upper shock (BMOD 011) names its start and target the wrong way round, so it stays still
/// in Starfield.
pub fn link_entries(config: &VehicleConfig, nodes: &[String], chains: &[LookAtChain]) -> Vec<Value> {
    let same = |a: &str, b: &str| a.eq_ignore_ascii_case(b);
    let valid: Vec<&LookAtChain> = chains.iter().filter(|c| same(&c.start, &c.end)).collect();
    let mut out: Vec<Value> = config
        .ik_drivers
        .iter()
        .zip(nodes)
        .map(|(driver, wheel)| json!({ "node": driver, "kind": "axle", "wheels": [wheel] }))
        .collect();
    for chain in chains {
        let (start, target) = if same(&chain.start, &chain.end) {
            (chain.start.clone(), chain.target.clone())
        } else if let Some(other) = valid.iter().find(|v| same(&mirrored(&v.start), &chain.end)) {
            (mirrored(&other.start), mirrored(&other.target))
        } else {
            continue;
        };
        let lower = start.to_ascii_lowercase();
        let wheel = config.ik_drivers.iter().zip(nodes).find(|(driver, _)| {
            let side = driver.to_ascii_lowercase();
            lower.starts_with(side.trim_end_matches("ikdriver"))
        });
        if let Some((_, wheel)) = wheel {
            out.push(json!({ "node": start, "kind": "arm", "target": target, "wheels": [wheel] }));
        }
    }
    out
}

/// `VMRT` dust patterns (globs over Starfield material names) as globs over FO4 `BGSMaterialType` names,
/// first match wins. Colour variants (`*Sand_Red*`) have no FO4 type and drop; FO4 names compound types
/// (`MaterialDirtSnowIce`, `MaterialDirtGravel`), so the specific words go before `dirt` and `*` last.
pub fn fo4_dust_patterns<T: Clone>(dust: &[(String, T)]) -> Vec<(String, T)> {
    const ORDER: [&str; 9] = ["ice", "snow", "mud", "gravel", "sand", "water", "grass", "dirt", "stone"];
    let rank = |p: &str| ORDER.iter().position(|w| p.trim_matches('*') == *w).unwrap_or(if p == "*" { ORDER.len() + 1 } else { ORDER.len() });
    let mut out: Vec<(String, T)> = dust.iter().filter(|(p, _)| !p.contains('_')).map(|(p, f)| (p.to_ascii_lowercase(), f.clone())).collect();
    out.dedup_by(|a, b| a.0 == b.0);
    out.sort_by_key(|(p, _)| rank(p));
    out
}

/// Vehicle catalog bark keys by Starfield `DIAL.DATA` subtype (xEdit wbDefinitionsSF1 172-182).
pub const BARK_SUBTYPES: [(u16, &str); 9] = [
    (172, "enter_vehicle"),
    (173, "engage_boost"),
    (174, "horizontal_collision"),
    (175, "vertical_collision"),
    (177, "non_moving_idle"),
    (179, "aim_mounted_weapon"),
    (180, "kill_with_collision"),
    (181, "kill_with_weapon"),
    (182, "vertical_collision_low_velocity"),
];

/// The event a weapon fires with: the primary sound of the sound keyword map (`KSSM`: keywords, primary
/// event) whose keywords the weapon all carries, the most specific one. Starfield guns leave `WAUD`'s
/// attack slot empty and fire through that map.
pub fn fire_event(weapon_keywords: &[u32], maps: impl IntoIterator<Item = (Vec<u32>, [u8; 16])>) -> Option<[u8; 16]> {
    maps.into_iter()
        .filter(|(keywords, guid)| !keywords.is_empty() && *guid != [0; 16] && keywords.iter().all(|k| weapon_keywords.contains(k)))
        .max_by_key(|(keywords, _)| keywords.len())
        .map(|(_, guid)| guid)
}

pub fn vwwd_events(vwwd: &[u8]) -> Vec<(&'static str, Option<[u8; 16]>, Option<[u8; 16]>)> {
    let guid = |b: &[u8]| <[u8; 16]>::try_from(b).ok().filter(|g| *g != [0; 16]);
    SOUND_EVENTS.iter().zip(vwwd.chunks_exact(40)).map(|(name, row)| (*name, guid(&row[0..16]), guid(&row[16..32]))).collect()
}

/// `VWWD`: ten 40-byte Wwise sound references (start GUID, stop GUID, condition form, WWED form).
pub const SOUND_EVENTS: [&str; 10] = [
    "motor",
    "tire_front_left",
    "tire_front_right",
    "tire_rear_left",
    "tire_rear_right",
    "headlight_on",
    "headlight_off",
    "landing_ground",
    "landing_water",
    "horn",
];

/// A Wwise GUID as the manifest's `GUID` text, `{XXXXXXXX-XXXX-XXXX-XXXX-XXXXXXXXXXXX}`, in the byte
/// order `conversion::wwise::encode::guid_string_to_bytes` reads (two little-endian u64 halves); `None` when
/// zero.
pub fn wwise_guid(bytes: &[u8]) -> Option<String> {
    let b: [u8; 16] = bytes.try_into().ok()?;
    if b == [0; 16] {
        return None;
    }
    let hi = u64::from_le_bytes(b[0..8].try_into().unwrap());
    let lo = u64::from_le_bytes(b[8..16].try_into().unwrap());
    let hex = format!("{hi:016X}{lo:016X}");
    Some(format!("{{{}-{}-{}-{}-{}}}", &hex[0..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..]))
}

/// `VMRT` surface table: the tire-surface Wwise switch group, then three counted (u64) lists keyed by
/// a material-name pattern (u8 length + text): switch value GUID, wheel dust form (raw FormID), friction.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Surfaces {
    pub switch_group: Option<String>,
    pub switches: Vec<(String, Option<String>)>,
    pub dust: Vec<(String, u32)>,
    /// Byte offset of each `dust` FormID in the `VMRT` data.
    pub dust_offsets: Vec<usize>,
    pub friction: Vec<(String, f32)>,
}

/// Offsets of the FormIDs in a Starfield reflection blob (`REFL`, `PTCL`): a form pointer is the type id
/// `0xFFFFFF0D` followed by the FormID.
pub fn refl_form_offsets(data: &[u8]) -> Vec<usize> {
    data.windows(4)
        .enumerate()
        .filter(|(at, w)| *w == [0x0D, 0xFF, 0xFF, 0xFF] && at + 8 <= data.len())
        .map(|(at, _)| at + 4)
        .collect()
}

pub fn refl_forms(data: &[u8]) -> Vec<u32> {
    refl_form_offsets(data).into_iter().map(|at| u32::from_le_bytes(data[at..at + 4].try_into().unwrap())).filter(|f| *f != 0).collect()
}

pub fn decode_vmrt(data: &[u8]) -> Option<Surfaces> {
    let mut at = 16usize;
    let mut out = Surfaces {
        switch_group: wwise_guid(data.get(..16)?),
        ..Surfaces::default()
    };
    let count = |at: &mut usize| -> Option<usize> {
        *at += 8;
        Some(u64::from_le_bytes(data.get(*at - 8..*at)?.try_into().ok()?) as usize)
    };
    let text = |at: &mut usize| -> Option<String> {
        let len = *data.get(*at)? as usize;
        *at += 1 + len;
        Some(String::from_utf8_lossy(data.get(*at - len..*at)?).into_owned())
    };
    for _ in 0..count(&mut at)? {
        let name = text(&mut at)?;
        at += 16;
        out.switches
            .push((name, wwise_guid(data.get(at - 16..at)?)));
    }
    for _ in 0..count(&mut at)? {
        let name = text(&mut at)?;
        at += 4;
        out.dust_offsets.push(at - 4);
        out.dust.push((
            name,
            u32::from_le_bytes(data.get(at - 4..at)?.try_into().ok()?),
        ));
    }
    for _ in 0..count(&mut at)? {
        let name = text(&mut at)?;
        at += 4;
        out.friction.push((
            name,
            f32::from_le_bytes(data.get(at - 4..at)?.try_into().ok()?),
        ));
    }
    (at == data.len()).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vehicle_keyword_form_dust_and_guid_tables() {
        let maps = || vec![(vec![7], [1; 16]), (vec![7, 8], [2; 16]), (vec![9], [3; 16]), (vec![], [4; 16]), (vec![7, 8, 5], [0; 16])];
        assert_eq!(fire_event(&[5, 7, 8], maps()), Some([2; 16]), "an empty event is no sound");
        assert_eq!(fire_event(&[7], maps()), Some([1; 16]));
        assert_eq!(fire_event(&[6], maps()), None, "a map without keywords matches nothing");
        {
            let blob = [b"OBJT".as_slice(), &[0x0D, 0xFF, 0xFF, 0xFF], &0xFE00_0029u32.to_le_bytes(), &[0x0D, 0xFF, 0xFF]].concat();
            assert_eq!(refl_form_offsets(&blob), [8]);
            assert_eq!(refl_forms(&blob), [0xFE00_0029]);
        }
        {
            let dust: Vec<(String, u32)> = ["*Mud*", "*Dirt_Red*", "*dirt*", "*gravel*", "*Sand*", "*ice*", "*Snow*", "*water*", "*Stone*", "*"]
                .iter()
                .enumerate()
                .map(|(i, p)| (p.to_string(), i as u32))
                .collect();
            let out: Vec<String> = fo4_dust_patterns(&dust).into_iter().map(|(p, _)| p).collect();
            assert_eq!(out, ["*ice*", "*snow*", "*mud*", "*gravel*", "*sand*", "*water*", "*dirt*", "*stone*", "*"]);
        }
        {
            let b = [
                0x60, 0x4F, 0x1F, 0x5E, 0x01, 0x02, 0x03, 0x04, 0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0xFF,
                0x11, 0x22,
            ];
            assert_eq!(
                wwise_guid(&b).as_deref(),
                Some("{04030201-5E1F-4F60-2211-FFEEDDCCBBAA}")
            );
            assert_eq!(wwise_guid(&[0; 16]), None);
        }
    }

    fn vccd() -> Vec<u8> {
        let mut out = Vec::new();
        for name in ["FL", "FR", "RL", "RR", "wFL", "wFR", "wRL", "wRR"] {
            out.extend(((name.len() + 1) as u32).to_le_bytes());
            out.extend(name.as_bytes());
            out.push(0);
        }
        for offset in stream_order() {
            match offset {
                FLAG_OFFSET => out.push(1),
                144 => out.extend(1u32.to_le_bytes()),
                o => out.extend((f32::from(o) / 4.0).to_le_bytes()),
            }
        }
        out
    }

    #[test]
    fn vccd_stream_covers_the_struct_once() {
        let order = stream_order();
        assert_eq!(order.len(), 137, "136 dwords and the byte");
        let mut sorted = order.clone();
        sorted.sort();
        sorted.dedup();
        assert_eq!(sorted.len(), order.len());
        assert_eq!((sorted[0], *sorted.last().unwrap()), (64, 608));
    }

    #[test]
    fn vccd_decodes_names_and_values_by_struct_offset() {
        let data = vccd();
        let c = decode_vccd(&data).unwrap();
        assert_eq!(c.ik_drivers, ["FL", "FR", "RL", "RR"]);
        assert_eq!(c.wheels, ["wFL", "wFR", "wRL", "wRR"]);
        assert_eq!(c.value(FLAG_OFFSET), Some(1));
        assert_eq!(
            c.value(232).map(f32::from_bits),
            Some(58.0),
            "read late but placed at +232"
        );
        let p = physics_json(&c);
        assert_eq!(p["chassis"]["forward_axis"], json!(1));
        assert_eq!(p["engine"]["min_rpm"], json!(75.0));
        assert_eq!(
            p["buoyancy"]["+0x18"],
            json!(119.0),
            "+476 lands at member +24"
        );
        assert_eq!(p["unknown"]["vccd+0x204"], json!(1), "the byte");
        assert!(p["unknown"].get("vccd+0x098").is_none(), "mass is named");
        let boost = boost_tuning(&c);
        assert_eq!((&boost["vertical_force"], &boost["recharge_seconds"]), (&json!(106.0), &json!(113.0)), "+424, +452");
        assert_eq!(boost.as_object().unwrap().len(), BOOST.len());
        assert!(decode_vccd(&data[..data.len() - 1]).is_none());
        assert!(decode_vccd(&[data.clone(), vec![0]].concat()).is_none());
    }

    #[test]
    fn vmrt_decodes_its_three_lists() {
        let mut d = vec![7u8; 16];
        let item = |d: &mut Vec<u8>, name: &str, tail: &[u8]| {
            d.push(name.len() as u8);
            d.extend(name.as_bytes());
            d.extend(tail);
        };
        d.extend(1u64.to_le_bytes());
        item(&mut d, "*dirt*", &[1; 16]);
        d.extend(1u64.to_le_bytes());
        item(&mut d, "*Mud*", &0xFE00_0363u32.to_le_bytes());
        d.extend(2u64.to_le_bytes());
        item(&mut d, "gravel", &0.55f32.to_le_bytes());
        item(&mut d, "Ice", &0.1f32.to_le_bytes());
        let s = decode_vmrt(&d).unwrap();
        assert_eq!(s.switches[0].0, "*dirt*");
        assert_eq!(s.dust, [("*Mud*".to_string(), 0xFE00_0363)]);
        assert_eq!(u32::from_le_bytes(d[s.dust_offsets[0]..s.dust_offsets[0] + 4].try_into().unwrap()), 0xFE00_0363);
        assert_eq!(
            s.friction,
            [("gravel".to_string(), 0.55), ("Ice".to_string(), 0.1)]
        );
        assert!(decode_vmrt(&d[..d.len() - 1]).is_none());
    }

    #[test]
    fn havok_physics_resolves_units_and_wheel_layout() {
        let c = decode_vccd(&vccd()).unwrap();
        let p = havok_physics(&c);
        assert_eq!(p["steering"]["max_steering_angle_deg"], json!(71.0), "+284 / 4");
        assert_eq!(p["steering"]["max_speed_full_steering_angle_kmh"], json!(72.0 * 3.6f32), "m/s to km/h");
        let kmh = p["transmission"]["top_speed_kmh"].as_f64().unwrap();
        assert!((kmh - 73.0 * 3.6).abs() < 0.01, "{kmh}");
        assert_eq!(p["transmission"]["gear_ratios"], json!([87.0, 88.0, 89.0, 90.0]));
        assert_eq!(p["suspension"]["suspension_length"], json!(63.0));
        assert_eq!(p["aerodynamics"]["extra_gravity"], json!([0.0, 0.0, -100.0]));
        assert!(p["chassis"].get("forward_axis").is_none() && p["raw"]["chassis"]["forward_axis"] == json!(1));
        let wheels = wheel_entries(&c, &["N0".into(), "N1".into(), "N2".into(), "N3".into()], &[Some([0.5, 0.25]), None, None, None]);
        assert_eq!((wheels[0]["node"].as_str(), wheels[0]["axle"].as_u64(), wheels[0]["steers"].as_bool()), (Some("N0"), Some(0), Some(true)));
        assert_eq!((wheels[2]["axle"].as_u64(), wheels[2]["steers"].as_bool(), wheels[2]["torque_ratio"].as_f64()), (Some(1), Some(false), Some(92.0)));
        assert_eq!(wheels[0]["radius"], json!(0.5 * 55.0), "x the +220 size scale");
        assert!(wheels[1].get("radius").is_none());
    }

    fn counted(text: &str) -> Vec<u8> {
        [&(text.len() as u32 + 1).to_le_bytes()[..], text.as_bytes(), &[0]].concat()
    }

    /// A `BMOD` `DATA` of `kind`: the name, then the chain start, the target, an unread float and the chain end.
    fn bone_modifier_data(kind: &str, start: &str, target: &str, end: &str) -> Vec<u8> {
        [counted(kind), counted(start), counted(target), 20.0f32.to_le_bytes().to_vec(), counted(end), vec![0; 4]].concat()
    }

    fn chain(start: &str, target: &str, end: &str) -> LookAtChain {
        LookAtChain { start: start.into(), target: target.into(), end: end.into() }
    }

    #[test]
    fn a_look_at_chain_bone_modifier_decodes_and_other_types_do_not() {
        let data = bone_modifier_data("LookAtChain", "FrontPistonBase", "FrontPistonTarget", "FrontPistonBase");
        assert_eq!(decode_look_at_chain(&data), Some(chain("FrontPistonBase", "FrontPistonTarget", "FrontPistonBase")));
        assert_eq!(decode_look_at_chain(&bone_modifier_data("Rotator", "A", "B", "C")), None);
        assert_eq!(decode_look_at_chain(&data[..data.len() - 8]), None, "cut short");
    }

    #[test]
    fn links_carry_each_hub_on_its_ik_driver_then_aim_each_chain_and_repair_the_reversed_one() {
        let config = VehicleConfig {
            ik_drivers: ["FrontLeftIKDriver", "FrontRightIKDriver", "RearLeftIKDriver", "RearRightIKDriver"].map(String::from).to_vec(),
            wheels: vec!["w".into(); 4],
            values: Vec::new(),
        };
        let nodes = ["FrontLeftWheel", "FrontRightWheel", "RearLeftWheel", "RearRightWheel"].map(String::from).to_vec();
        let chains = [
            chain("FrontLeftAxelDriver", "FrontLeftUpperAxelTarget", "FrontLeftAxelDriver"),
            chain("RearLeftUpperPistonDriver", "RearLeftBasePistonTarget", "RearLeftUpperPistonDriver"),
            chain("RearRIghtLowerAxelDriver", "RearRightLowerAxelTarget", "RearRIghtLowerAxelDriver"),
            // BMOD 011 as authored: Starfield refuses it (its end is not its start).
            chain("RearRightBasePistonTarget", "RearRightBasePistonDriver", "RearRightUpperPistonDriver"),
            chain("Nowhere", "NowhereTarget", "SomethingElse"),
        ];
        let links = link_entries(&config, &nodes, &chains);
        assert_eq!(links.len(), 8);
        assert_eq!(links[1], json!({ "node": "FrontRightIKDriver", "kind": "axle", "wheels": ["FrontRightWheel"] }));
        assert_eq!(links[4], json!({ "node": "FrontLeftAxelDriver", "kind": "arm", "target": "FrontLeftUpperAxelTarget", "wheels": ["FrontLeftWheel"] }));
        assert_eq!(links[5]["wheels"], json!(["RearLeftWheel"]));
        assert_eq!(links[6]["wheels"], json!(["RearRightWheel"]), "the side matches whatever its case");
        assert_eq!(links[7], json!({ "node": "RearRightUpperPistonDriver", "kind": "arm", "target": "RearRightBasePistonTarget", "wheels": ["RearRightWheel"] }));
    }
}

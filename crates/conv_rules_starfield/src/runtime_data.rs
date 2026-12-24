//! Starfield weapon and condition data FO4 has no field for, as the JSON sidecars B21_ToTheStars reads from
//! `F4SE/Plugins/B21_ToTheStars/` (written by the `emit_starfield_runtime_data` phase):
//!
//! - `WeaponData.json`: per converted WEAP, `WFIR` burst fire / rate-of-fire override and `WGEN` oxygen
//!   cost; per converted weapon OMOD, its property rows of those codes (the OMOD translate drops them); and the
//!   ammo displays with the weapons that show them (`crate::weapon_displays`).
//! - `StarfieldConditions.json`: the condition carrier encoding (`translate::conditions::CARRIER_FUNCTION`)
//!   and the Starfield functions that ride it, with their parameter types.
//!
//! The system catalogs next to them are `crate::catalogs`'.

use conv_codecs::obts::OmodData;
use conv_codecs::{Codec, Game};
use serde::Serialize;
use serde_json::{json, Value};

use crate::translate::conditions::{carried_functions, CARRIER_FUNCTION, CARRIER_TAG};
use crate::translate::weapons::f32_at;

/// Starfield weapon property codes B21_ToTheStars applies: fire type (FO4 keeps only "automatic"), burst
/// count and delay, rate-of-fire override and shots per second, attack oxygen cost.
pub const RUNTIME_PROPERTIES: [&[u8; 4]; 6] = [b"FTYP", b"FBUR", b"FBDS", b"FORF", b"WSPS", b"WAOC"];

pub const FIRING_BURST: u8 = 1;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct WeaponRuntime {
    /// 0 single, 1 burst, 2 automatic.
    pub firing_type: u8,
    pub burst_count: u8,
    pub burst_delay: f32,
    pub override_rate_of_fire: bool,
    pub shots_per_second: f32,
    pub oxygen_cost: f32,
}

/// The weapon's runtime row; `None` when it has nothing FO4 lacks (not burst, no rate-of-fire override, no
/// oxygen cost) or no `WFIR`.
pub fn weapon_runtime(wfir: &[u8], wgen: &[u8]) -> Option<WeaponRuntime> {
    // WFIR: firing type @0, burst count @1, shots per second @21, override rate of fire @29, burst delay @41.
    let row = WeaponRuntime {
        firing_type: *wfir.first()?,
        burst_count: wfir.get(1).copied().unwrap_or(0),
        burst_delay: f32_at(wfir, 41).unwrap_or(0.0),
        override_rate_of_fire: wfir.get(29) == Some(&1),
        shots_per_second: f32_at(wfir, 21).unwrap_or(0.0),
        oxygen_cost: f32_at(wgen, 16).unwrap_or(0.0),
    };
    (row.firing_type == FIRING_BURST || row.override_rate_of_fire || row.oxygen_cost != 0.0).then_some(row)
}

/// One Starfield OMOD property row of a [`RUNTIME_PROPERTIES`] code: `op` set / mul_add / add; a mul_add
/// row adds `value2`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ModProperty {
    pub code: String,
    pub op: &'static str,
    /// Float, bool or integer, as the property's value type.
    pub value: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value2: Option<f32>,
}

pub fn mod_runtime_rows(data: &[u8]) -> Vec<ModProperty> {
    let Some(d) = OmodData::parse(data, Game::Starfield) else { return Vec::new() };
    d.properties
        .iter()
        .filter_map(|p| {
            let code = p.property_code().to_le_bytes();
            RUNTIME_PROPERTIES.contains(&&code).then_some(())?;
            let float = |bits: u32| finite(f32::from_bits(bits));
            let value = match p.value_type {
                1 => json!(float(p.value1)),
                2 => json!(p.value1 != 0),
                _ => json!(p.value1 as i32),
            };
            let op = match p.function_type {
                0 => "set",
                1 => "mul_add",
                _ => "add",
            };
            Some(ModProperty { code: String::from_utf8_lossy(&code).into_owned(), op, value, value2: (p.function_type == 1).then(|| float(p.value2)) })
        })
        .collect()
}

/// A finite f32 (JSON has no NaN or infinity).
pub fn finite(v: f32) -> f32 {
    if v.is_finite() { v } else { 0.0 }
}

/// `StarfieldConditions.json`: the carrier encoding and every Starfield function that can ride it.
///
/// A row whose FO4 function is `carrier.function` (MovementIdleMatches) and whose parameter 2 has the top
/// nibble of `carrier.tag` carries a Starfield function: function id = (parameter 2 >> 16) & 0xFFF, Starfield
/// parameter 2 = parameter 2 & 0xFFFF (sign-extend for ptInteger), Starfield parameter 1 = parameter 1 as
/// written. Comparison, run-on, reference, parameter 3 and the OR/alias/packdata/global flags are the Starfield
/// row's. A FormID parameter (any type but the non-form ones, `translate::conditions::NON_FORM_PARAMS`) is the
/// raw file FormID the engine leaves unresolved (ptInteger slots): its top byte indexes the owning plugin's
/// master list. IsTrueForConditionForm (837) has parameter 1 = 0 and its parameter 2 low 16 bits are the
/// form's `ConditionForms.json` index. Untagged rows are vanilla MovementIdleMatches.
/// `functions`: id → [name, parameter 1 type, parameter 2 type].
pub fn conditions_json() -> Value {
    let functions: serde_json::Map<String, Value> = carried_functions().into_iter().map(|(id, name, [p1, p2])| (id.to_string(), json!([name, p1, p2]))).collect();
    json!({ "version": 1, "carrier": { "function": CARRIER_FUNCTION, "tag": CARRIER_TAG }, "functions": functions })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wfir(firing: u8, burst: u8, sps: f32, override_rof: bool, delay: f32) -> Vec<u8> {
        let mut b = vec![0u8; 45];
        b[0] = firing;
        b[1] = burst;
        b[21..25].copy_from_slice(&sps.to_le_bytes());
        b[29] = u8::from(override_rof);
        b[41..45].copy_from_slice(&delay.to_le_bytes());
        b
    }

    fn wgen(oxygen: f32) -> Vec<u8> {
        let mut b = vec![0u8; 24];
        b[16..20].copy_from_slice(&oxygen.to_le_bytes());
        b
    }

    #[test]
    fn runtime_data_rows_and_conditions() {
        let row = weapon_runtime(&wfir(1, 3, 9.5, true, 0.25), &wgen(4.0)).unwrap();
        assert_eq!(row, WeaponRuntime { firing_type: 1, burst_count: 3, burst_delay: 0.25, override_rate_of_fire: true, shots_per_second: 9.5, oxygen_cost: 4.0 });
        assert_eq!(weapon_runtime(&wfir(2, 0, 10.0, false, 0.0), &wgen(0.0)), None, "plain automatic: FO4 has it");
        assert!(weapon_runtime(&wfir(0, 0, 0.0, false, 0.0), &wgen(2.0)).is_some(), "oxygen alone");
        {
            use conv_codecs::obts::{OmodTarget, Property};
            let prop = |code: &[u8; 4], value_type: u8, function_type: u8, value1: u32, value2: u32| {
                let c = u32::from_le_bytes(*code);
                Property { value_type, unused1: [0; 3], function_type, unused2: [0; 3], property: c as u16, unused3: ((c >> 16) as u16).to_le_bytes(), value1, value2, step: 0 }
            };
            let data = OmodData {
                target: OmodTarget::InstanceData(b"TESObjectWEAP_InstanceData".to_vec()),
                properties: vec![prop(b"FBUR", 0, 2, 1, 0), prop(b"WDMG", 1, 1, 1.1f32.to_bits(), 0), prop(b"FBDS", 1, 0, 0.15f32.to_bits(), 0), prop(b"FORF", 2, 0, 1, 0), prop(b"WSPS", 1, 1, 1.2f32.to_bits(), 0.5f32.to_bits())],
                unknown_bool1: 0,
                unknown_bool2: 0,
                max_rank: 0,
                level_tier_scaled_offset: 0,
                attach_point: 0,
                attach_parent_slots: Vec::new(),
                items: Vec::new(),
                includes: Vec::new(),
            };
            assert_eq!(
                serde_json::to_value(mod_runtime_rows(&data.encode())).unwrap(),
                json!([
                    { "code": "FBUR", "op": "add", "value": 1 },
                    { "code": "FBDS", "op": "set", "value": 0.15f32 },
                    { "code": "FORF", "op": "set", "value": true },
                    { "code": "WSPS", "op": "mul_add", "value": 1.2f32, "value2": 0.5 },
                ])
            );
        }
        {
            let c = conditions_json();
            assert_eq!((c["carrier"]["function"].as_u64(), c["carrier"]["tag"].as_u64()), (Some(744), Some(0xB000_0000)));
            assert_eq!(c["functions"]["820"], json!(["IsInSpace", "", ""]));
            assert_eq!(c["functions"]["858"], json!(["BodyHasKeyword", "ptKeyword", ""]));
            assert_eq!(c["functions"]["837"], json!(["IsTrueForConditionForm", "", ""]), "its parameter is the catalog index");
            assert!(c["functions"].get("851").is_none(), "FO4 has an equivalent");
        }
    }
}

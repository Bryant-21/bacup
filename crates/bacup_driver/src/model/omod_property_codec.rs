//! OMOD Property uint16 <-> name codec with Value1/Value2 packing (xEdit property enums).
//!
//! FormType is the packed little-endian signature (`b"WEAP"` = 1346454871). A property that is
//! not in the form type's table is an error, never a silent fallback.

use thiserror::Error;

#[derive(Debug, Error, PartialEq)]
pub enum CodecError {
    #[error("Unknown Property ID {id} for FormType {form_type} (table '{table}')")]
    UnknownId { id: u16, form_type: u32, table: &'static str },
    #[error("Unknown Property name {name:?} for FormType {form_type} (table '{table}')")]
    UnknownName { name: String, form_type: u32, table: &'static str },
    #[error("{0}")]
    Value(String),
}

pub type PropertyTable = &'static [(u16, &'static str)];

pub const WEAPON: PropertyTable = &[
    (0, "Speed"),
    (1, "Reach"),
    (2, "MinRange"),
    (3, "MaxRange"),
    (4, "AttackDelaySec"),
    (5, "Unknown 5"),
    (6, "OutOfRangeDamageMult"),
    (7, "SecondaryDamage"),
    (8, "CriticalChargeBonus"),
    (9, "HitBehaviour"),
    (10, "Rank"),
    (11, "Unknown 11"),
    (12, "AmmoCapacity"),
    (13, "Unknown 13"),
    (14, "Unknown 14"),
    (15, "Type"),
    (16, "IsPlayerOnly"),
    (17, "NPCsUseAmmo"),
    (18, "HasChargingReload"),
    (19, "IsMinorCrime"),
    (20, "IsFixedRange"),
    (21, "HasEffectOnDeath"),
    (22, "HasAlternateRumble"),
    (23, "IsNonHostile"),
    (24, "IgnoreResist"),
    (25, "IsAutomatic"),
    (26, "CantDrop"),
    (27, "IsNonPlayable"),
    (28, "AttackDamage"),
    (29, "Value"),
    (30, "Weight"),
    (31, "Keywords"),
    (32, "AimModel"),
    (33, "AimModelMinConeDegrees"),
    (34, "AimModelMaxConeDegrees"),
    (35, "AimModelConeIncreasePerShot"),
    (36, "AimModelConeDecreasePerSec"),
    (37, "AimModelConeDecreaseDelayMs"),
    (38, "AimModelConeSneakMultiplier"),
    (39, "AimModelRecoilDiminishSpringForce"),
    (40, "AimModelRecoilDiminishSightsMult"),
    (41, "AimModelRecoilMaxDegPerShot"),
    (42, "AimModelRecoilMinDegPerShot"),
    (43, "AimModelRecoilHipMult"),
    (44, "AimModelRecoilShotsForRunaway"),
    (45, "AimModelRecoilArcDeg"),
    (46, "AimModelRecoilArcRotateDeg"),
    (47, "AimModelConeIronSightsMultiplier"),
    (48, "HasScope"),
    (49, "ZoomDataFOVMult"),
    (50, "FireSeconds"),
    (51, "NumProjectiles"),
    (52, "AttackSound"),
    (53, "AttackSound2D"),
    (54, "AttackLoop"),
    (55, "AttackFailSound"),
    (56, "IdleSound"),
    (57, "EquipSound"),
    (58, "UnEquipSound"),
    (59, "SoundLevel"),
    (60, "ImpactDataSet"),
    (61, "Ammo"),
    (62, "CritEffect"),
    (63, "BashImpactDataSet"),
    (64, "BlockMaterial"),
    (65, "Enchantments"),
    (66, "AimModelBaseStability"),
    (67, "ZoomData"),
    (68, "ZoomDataOverlay"),
    (69, "ZoomDataImageSpace"),
    (70, "ZoomDataCameraOffsetX"),
    (71, "ZoomDataCameraOffsetY"),
    (72, "ZoomDataCameraOffsetZ"),
    (73, "EquipSlot"),
    (74, "SoundLevelMult"),
    (75, "NPCAmmoList"),
    (76, "ReloadSpeed"),
    (77, "DamageTypeValues"),
    (78, "AccuracyBonus"),
    (79, "AttackActionPointCost"),
    (80, "OverrideProjectile"),
    (81, "HasBoltAction"),
    (82, "StaggerValue"),
    (83, "SightedTransitionSeconds"),
    (84, "FullPowerSeconds"),
    (85, "HoldInputToPower"),
    (86, "HasRepeatableSingleFire"),
    (87, "MinPowerPerShot"),
    (88, "ColorRemappingIndex"),
    (89, "MaterialSwaps"),
    (90, "CriticalDamageMult"),
    (91, "FastEquipSound"),
    (92, "DisableShells"),
    (93, "HasChargingAttack"),
    (94, "ActorValues"),
];

pub const ARMOR: PropertyTable = &[
    (0, "Enchantments"),
    (1, "BashImpactDataSet"),
    (2, "BlockMaterial"),
    (3, "Keywords"),
    (4, "Weight"),
    (5, "Value"),
    (6, "Rating"),
    (7, "AddonIndex"),
    (8, "BodyPart"),
    (9, "DamageTypeValue"),
    (10, "ActorValues"),
    (11, "Health"),
    (12, "ColorRemappingIndex"),
    (13, "MaterialSwaps"),
];

pub const ACTOR: PropertyTable = &[
    (0, "Keywords"),
    (1, "ForcedInventory"),
    (2, "XPOffset"),
    (3, "Enchantments"),
    (4, "ColorRemappingIndex"),
    (5, "MaterialSwaps"),
];

const OBJECT: PropertyTable = &[];

/// Table name and entries for a FormType; unmapped form types (including NONE) use the empty Object table.
fn table_for(form_type: u32) -> (&'static str, PropertyTable) {
    const WEAP: u32 = u32::from_le_bytes(*b"WEAP");
    const ARMO: u32 = u32::from_le_bytes(*b"ARMO");
    const ARMA: u32 = u32::from_le_bytes(*b"ARMA");
    const NPC: u32 = u32::from_le_bytes(*b"NPC_");
    match form_type {
        WEAP => ("Weapon", WEAPON),
        ARMO | ARMA => ("Armor", ARMOR),
        NPC => ("NPC", ACTOR),
        _ => ("Object", OBJECT),
    }
}

pub const VT_INT: u32 = 0;
pub const VT_FLOAT: u32 = 1;
pub const VT_BOOL: u32 = 2;
pub const VT_UNKNOWN_3: u32 = 3;
pub const VT_FORMID_INT: u32 = 4;
pub const VT_ENUM: u32 = 5;
pub const VT_FORMID_FLOAT: u32 = 6;

pub fn property_id_to_name(form_type: u32, id: u16) -> Result<&'static str, CodecError> {
    let (table, entries) = table_for(form_type);
    entries
        .iter()
        .find(|(entry_id, _)| *entry_id == id)
        .map(|(_, name)| *name)
        .ok_or(CodecError::UnknownId { id, form_type, table })
}

pub fn property_name_to_id(form_type: u32, name: &str) -> Result<u16, CodecError> {
    let (table, entries) = table_for(form_type);
    entries
        .iter()
        .find(|(_, entry_name)| *entry_name == name)
        .map(|(id, _)| *id)
        .ok_or_else(|| CodecError::UnknownName { name: name.to_owned(), form_type, table })
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Value {
    Int(i64),
    Float(f64),
    Bool(bool),
}

impl Value {
    fn as_f64(self) -> f64 {
        match self {
            Value::Int(v) => v as f64,
            Value::Float(v) => v,
            Value::Bool(v) => f64::from(u8::from(v)),
        }
    }

    fn truthy(self) -> bool {
        self.as_f64() != 0.0
    }
}

/// Canonical property dict; `FunctionType`/`Value2` are omitted when zero.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct EncodedProperty {
    #[serde(rename = "ValueType")]
    pub value_type: u32,
    #[serde(rename = "Property")]
    pub property: u16,
    #[serde(rename = "Value1")]
    pub value1: u32,
    #[serde(rename = "FunctionType", default, skip_serializing_if = "is_zero")]
    pub function_type: u32,
    #[serde(rename = "Value2", default, skip_serializing_if = "is_zero")]
    pub value2: u32,
}

fn is_zero(value: &u32) -> bool {
    *value == 0
}

fn pack_float(value: f64) -> u32 {
    (value as f32).to_bits()
}

fn unpack_float(raw: u32) -> f32 {
    f32::from_bits(raw)
}

fn int_value(value: Value, label: &str, kind: &str) -> Result<u32, CodecError> {
    match value {
        // Python `int` keeps arbitrary precision; the packed field is uint32, so the low 32 bits are written.
        Value::Int(v) => Ok(v as u32),
        other => Err(CodecError::Value(format!("{label}: {kind} value must be int, got {other:?}"))),
    }
}

fn encode_value1(value_type: u32, value: Value) -> Result<u32, CodecError> {
    match value_type {
        VT_FLOAT => Ok(pack_float(value.as_f64())),
        VT_BOOL => match value {
            Value::Bool(v) => Ok(u32::from(v)),
            Value::Int(0 | 1) => Ok(value.as_f64() as u32),
            other => Err(CodecError::Value(format!("Value1: Bool value must be 0/1/True/False, got {other:?}"))),
        },
        VT_INT | VT_ENUM | VT_UNKNOWN_3 => int_value(value, "Value1", "Int/Enum"),
        VT_FORMID_INT | VT_FORMID_FLOAT => int_value(value, "Value1", "FormID"),
        other => Err(CodecError::Value(format!("Value1: unknown ValueType {other}"))),
    }
}

fn encode_value2(value_type: u32, value: Value) -> u32 {
    match value_type {
        VT_FLOAT | VT_FORMID_FLOAT if value.truthy() => pack_float(value.as_f64()),
        VT_FLOAT | VT_FORMID_FLOAT => 0,
        VT_BOOL => u32::from(value.truthy()),
        VT_INT | VT_FORMID_INT => value.as_f64() as i64 as u32,
        _ => 0,
    }
}

pub fn encode_property(
    form_type: u32,
    property_name: &str,
    value_type: u32,
    value: Value,
    value2: Value,
    function_type: u32,
) -> Result<EncodedProperty, CodecError> {
    Ok(EncodedProperty {
        value_type,
        function_type,
        property: property_name_to_id(form_type, property_name)?,
        value1: encode_value1(value_type, value)?,
        value2: encode_value2(value_type, value2),
    })
}

/// `(name, value_type, value1, value2)`; floats decode to `Float`, bools to `Bool`, the rest to `Int`.
pub fn decode_property(form_type: u32, encoded: &EncodedProperty) -> Result<(&'static str, u32, Value, Value), CodecError> {
    let name = property_id_to_name(form_type, encoded.property)?;
    let value_type = encoded.value_type;
    let value1 = match value_type {
        VT_FLOAT => Value::Float(f64::from(unpack_float(encoded.value1))),
        VT_BOOL => Value::Bool(encoded.value1 != 0),
        _ => Value::Int(i64::from(encoded.value1)),
    };
    let raw2 = encoded.value2;
    let value2 = match value_type {
        VT_FLOAT | VT_FORMID_FLOAT => Value::Float(if raw2 != 0 { f64::from(unpack_float(raw2)) } else { 0.0 }),
        VT_BOOL => Value::Bool(raw2 != 0),
        _ => Value::Int(i64::from(raw2)),
    };
    Ok((name, value_type, value1, value2))
}

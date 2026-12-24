//! FO4 weapon and armor OMODs as Starfield OMODs, the object templates (`OBTS`) that apply them, and the workbench recipes
//! (`COBJ`) that craft them.
//!
//! Property ids: FO4 numbers its weapon properties; Starfield names them with four-character codes. `Starfield.exe`
//! keeps the weapon property table (code + name, e.g. `WADL` `fattackDelaySeconds`) in FO4's id order with FO4's names;
//! [`PROPERTY_MAP`] pairs each FO4 id with the code of its namesake, which vanilla `Starfield.esm` weapon OMODs confirm
//! where they use one (`mod_*_Mag_*` `ACPT` int adds vs FO4 12, receivers' `WDMG`/`WSPD` mul-adds vs FO4 28/0, the recoil
//! stat upgrade lowering `WRC3`/`WRC4`). The form-valued ones point at the converted FO4 record ([`FORM_PROPERTIES`]); an
//! override projectile or ammo is admitted by the weapon conversion. [`UNMAPPED`] lists the FO4 properties with no usable
//! Starfield counterpart: they drop (reported per OMOD). Set/add rows of damage, value and weight, and typed-damage
//! amounts, take the weapon class's stat scale ([`Ctx::stats`]); mul-add rows are ratios and stay.
//!
//! Keywords (attach points, attach-parent slots, `WKEY` values) keep the FO4 FormID when `Starfield.esm` has the
//! same-EditorID keyword there (`ap_gun_*` all do), and point at the converted FO4 keyword when it has none. Includes, those `WKEY` values and the `MNAM` target keyword (FO4 `ma_*`) point at
//! converted source records through sites.
//!
//! Meshes: an OMOD keeps its FO4 part model (`MODL`), converted as its own NIF with its connect points, so the engine
//! swaps it onto the weapon's base like a vanilla modular part.

use conv_codecs::obts::{Include, Obts, OmodData, OmodTarget, Property};
use conv_codecs::{Codec, Game};
use conv_translate::site::{FormKey, SiteKind};

pub const WEAPON_INSTANCE: &[u8] = b"TESObjectWEAP_InstanceData";

/// The kind of record an OMOD changes.
pub struct Target {
    /// FO4's form type in the OMOD `DATA`.
    pub form_type: [u8; 4],
    pub instance: &'static [u8],
    pub properties: &'static [(u16, [u8; 4])],
    pub forms: &'static [(u16, [u8; 4])],
    /// The properties [`Ctx::stats`] scales: damage or rating, value, weight.
    pub scaled: [u16; 3],
}

pub const WEAPON: Target = Target { form_type: *b"WEAP", instance: WEAPON_INSTANCE, properties: PROPERTY_MAP, forms: FORM_PROPERTIES, scaled: [28, 29, 30] };
/// FO4's armor property ids are Starfield's armor property table in the same order (`Starfield.exe` names each code).
/// FO4's body-part property (8) has no use there.
pub const ARMOR: Target = Target {
    form_type: *b"ARMO",
    instance: b"TESObjectARMO_InstanceData",
    properties: &[
        (0, *b"AENC"),  // Enchantments
        (1, *b"ABBI"),  // BashImpactDataSet
        (3, *b"AKEY"),  // Keywords
        (4, *b"AWGT"),  // Weight
        (5, *b"AVAL"),  // Value
        (6, *b"ARAT"),  // Rating
        (7, *b"AIND"),  // AddonIndex
        (9, *b"ADMG"),  // DamageTypeValues
        (10, *b"AACT"), // ActorValues
        (11, *b"AHLT"), // Health
        (12, *b"ACOL"), // ColorRemappingIndex
        (13, *b"AMLS"), // MaterialSwaps
    ],
    forms: &[(0, *b"ENCH"), (1, *b"IPDS"), (10, *b"AVIF"), (13, *b"MSWP")],
    scaled: [6, 5, 4],
};

pub const PROPERTY_MAP: &[(u16, [u8; 4])] = &[
    (0, *b"WSPD"),  // Speed
    (2, *b"WMNR"),  // MinRange
    (3, *b"WMXR"),  // MaxRange
    (4, *b"WADL"),  // AttackDelaySec
    (6, *b"WOOR"),  // OutOfRangeDamageMult
    (7, *b"WSDM"),  // SecondaryDamage (bash; Starfield's Bashing legendary)
    (8, *b"WCCB"),  // CriticalChargeBonus
    (9, *b"WHBV"),  // HitBehaviour
    (10, *b"WRNK"), // Rank
    (12, *b"ACPT"), // AmmoCapacity
    (16, *b"WPLY"), // IsPlayerOnly
    (18, *b"WCHR"), // HasChargingReload
    (23, *b"WNHO"), // IsNonHostile
    (25, *b"FTYP"), // IsAutomatic (bool) → fire type enum (0 semi, 2 full auto)
    (27, *b"WNPL"), // IsNonPlayable
    (28, *b"WDMG"), // AttackDamage
    (29, *b"GVAL"), // Value
    (30, *b"GWEI"), // Weight
    (31, *b"WKEY"), // Keywords
    (32, *b"WAIM"), // AimModel
    (33, *b"WCO1"), // AimModelMinConeDegrees
    (34, *b"WCO2"), // AimModelMaxConeDegrees
    (35, *b"WCO3"), // AimModelConeIncreasePerShot
    (39, *b"WRC1"), // AimModelRecoilDiminishSpringForce
    (40, *b"WRC2"), // AimModelRecoilDiminishSightsMult
    (41, *b"WRC3"), // AimModelRecoilMaxDegPerShot
    (42, *b"WRC4"), // AimModelRecoilMinDegPerShot
    (43, *b"WRC5"), // AimModelRecoilHipMult
    (46, *b"WRC8"), // AimModelRecoilArcRotateDeg
    (47, *b"WCO6"), // AimModelConeIronSightsMultiplier
    (48, *b"WSCP"), // HasScope
    (49, *b"ZFOV"), // ZoomDataFOVMult
    (51, *b"WNPR"), // NumProjectiles
    (59, *b"WSLV"), // SoundLevel (same enum)
    (60, *b"WIMP"), // ImpactDataSet
    (61, *b"AMMO"), // Ammo
    (62, *b"WCRT"), // CritEffect
    (63, *b"WBSH"), // BashImpactDataSet
    (65, *b"WENC"), // Enchantments
    (66, *b"WABS"), // AimModelBaseStability
    (67, *b"ZDTA"), // ZoomData
    (73, *b"WEQS"), // EquipSlot
    (75, *b"ALIS"), // NPCAmmoList
    (76, *b"WRSP"), // ReloadSpeed
    (77, *b"WDTV"), // DamageTypeValues
    (78, *b"WACB"), // AccuracyBonus
    (80, *b"WOPR"), // OverrideProjectile
    (83, *b"WSTS"), // SightedTransitionSeconds
    (84, *b"WFPS"), // FullPowerSeconds
    (85, *b"WHIP"), // HoldInputToPower
    (86, *b"FREP"), // HasRepeatableSingleFire
    (87, *b"WMPS"), // MinPowerPerShot
    (88, *b"WCOL"), // ColorRemappingIndex
    (89, *b"WSWL"), // MaterialSwaps
    (90, *b"WCDM"), // CriticalDamageMult
    (94, *b"WACV"), // ActorValues
];

/// FO4 form-valued properties whose value is a record of this signature, pointed at its conversion.
pub const FORM_PROPERTIES: &[(u16, [u8; 4])] =
    &[(32, *b"AMDL"), (60, *b"IPDS"), (61, *b"AMMO"), (62, *b"SPEL"), (63, *b"IPDS"), (65, *b"ENCH"), (67, *b"ZOOM"), (73, *b"EQUP"), (75, *b"LVLI"), (80, *b"PROJ"), (89, *b"MSWP"), (94, *b"AVIF")];

/// FO4 weapon properties with no usable Starfield counterpart, and why.
pub const UNMAPPED: &[(u16, &str, &str)] = &[
    (44, "AimModelRecoilShotsForRunaway", "its code WRC6 is also the cone sneak mult's in the Starfield.exe table"),
    (45, "AimModelRecoilArcDeg", "its code WRC4 is also the recoil min per shot's in the Starfield.exe table"),
    (70, "ZoomDataCameraOffsetX", "Starfield ZOFX offsets the first-person geometry and not the camera"),
    (72, "ZoomDataCameraOffsetZ", "Starfield ZOFZ offsets the first-person geometry and not the camera"),
    (79, "AttackActionPointCost", "Starfield has no VATS; WAOC is oxygen cost"),
];

const FO4_MIN_RANGE: u16 = 2;
const FO4_MAX_RANGE: u16 = 3;
const FO4_IS_AUTOMATIC: u16 = 25;
const FUNCTION_SET: u8 = 0;
const FIRE_TYPE_FULL_AUTO: u32 = 2;
const VALUE_FLOAT: u8 = 1;
const VALUE_ENUM: u8 = 5;
const VALUE_FORM_INT: u8 = 4;
const VALUE_FORM_FLOAT: u8 = 6;
const INCLUDE_ROW: usize = 7;
const PROPERTY_ROW: usize = 24;

pub struct Ctx<'a> {
    pub target: &'a Target,
    /// FO4 keyword FormID → the `Starfield.esm` local of the same-EditorID keyword.
    pub keyword: &'a dyn Fn(u32) -> Option<u32>,
    /// FO4 damage type FormID → the `Starfield.esm` damage type local it maps to.
    pub damage_type: &'a dyn Fn(u32) -> Option<u32>,
    /// A FO4 OMOD FormID → its key when that OMOD converts.
    pub omod: &'a dyn Fn(u32) -> Option<FormKey>,
    /// A FO4 keyword FormID → its source key (the converted FO4 keyword).
    pub source_keyword: &'a dyn Fn(u32) -> Option<FormKey>,
    /// A FO4 FormID → its source key when it is a converted record of the given signature.
    pub form: &'a dyn Fn(u32, [u8; 4]) -> Option<FormKey>,
    pub units_per_metre: f32,
    /// Starfield / FO4 scale of (damage, value, weight) for the weapon class the rows apply to.
    pub stats: [f32; 3],
}

/// Converted property rows: the rows, `(row index, key)` of the rows whose value is a converted FO4
/// record (keyword or [`FORM_PROPERTIES`] form), and the FO4 ids that dropped.
pub struct Rows {
    pub rows: Vec<Property>,
    pub forms: Vec<(usize, FormKey)>,
    pub dropped: Vec<u16>,
    /// FO4 PROJ FormIDs of the override-projectile rows kept: the weapon conversion must admit them.
    pub projectiles: Vec<u32>,
    /// FO4 AMMO FormIDs of the ammo rows kept, admitted the same way.
    pub ammo: Vec<u32>,
}

const PROPERTY_VALUE1: usize = 12;
const FUNCTION_MUL_ADD: u8 = 1;
const VALUE_INT: u8 = 0;

fn scaled(row: &mut Property, factor: f32) {
    row.value1 = match row.value_type {
        VALUE_INT => (row.value1 as f32 * factor).round() as u32,
        _ => (f32::from_bits(row.value1) * factor).to_bits(),
    };
}

impl Rows {
    fn sites(&self, start: usize) -> impl Iterator<Item = (u32, SiteKind)> + '_ {
        self.forms.iter().map(move |(i, key)| ((start + i * PROPERTY_ROW + PROPERTY_VALUE1) as u32, SiteKind::FormRef(*key)))
    }
}

pub fn properties(fo4: &[Property], cx: &Ctx) -> Rows {
    let mut out = Vec::new();
    let mut forms = Vec::new();
    let mut dropped = Vec::new();
    let mut projectiles = Vec::new();
    let mut ammo = Vec::new();
    for p in fo4 {
        let Some((_, sf)) = cx.target.properties.iter().find(|(id, _)| *id == p.property) else {
            dropped.push(p.property);
            continue;
        };
        let mut row = Property { property: u16::from_le_bytes([sf[0], sf[1]]), unused3: [sf[2], sf[3]], step: 0, ..*p };
        match (p.property, p.value_type) {
            (FO4_IS_AUTOMATIC, _) => {
                row.value_type = VALUE_ENUM;
                row.function_type = FUNCTION_SET;
                row.value1 = if p.value1 != 0 { FIRE_TYPE_FULL_AUTO } else { 0 };
                row.value2 = 0;
            }
            (FO4_MIN_RANGE | FO4_MAX_RANGE, VALUE_FLOAT) if p.function_type != 1 => {
                row.value1 = (f32::from_bits(p.value1) / cx.units_per_metre).to_bits();
            }
            (id, VALUE_FORM_INT | VALUE_FORM_FLOAT) if let Some((_, sig)) = cx.target.forms.iter().find(|(f, _)| *f == id) => {
                let Some(key) = (cx.form)(p.value1, *sig) else {
                    dropped.push(p.property);
                    continue;
                };
                row.value1 = key.local;
                if p.value_type == VALUE_FORM_INT {
                    row.value2 = 0;
                }
                forms.push((out.len(), key));
                match sig {
                    b"PROJ" => projectiles.push(p.value1),
                    b"AMMO" => ammo.push(p.value1),
                    _ => {}
                }
            }
            (id, _) if p.function_type != FUNCTION_MUL_ADD && let Some(stat) = cx.target.scaled.iter().position(|s| *s == id) => scaled(&mut row, cx.stats[stat]),
            (_, VALUE_FORM_INT) => {
                match ((cx.keyword)(p.value1), (cx.source_keyword)(p.value1)) {
                    (Some(local), _) => row.value1 = local,
                    (None, Some(key)) => {
                        row.value1 = key.local;
                        forms.push((out.len(), key));
                    }
                    (None, None) => {
                        dropped.push(p.property);
                        continue;
                    }
                }
                row.value2 = 0;
            }
            (_, VALUE_FORM_FLOAT) => {
                let Some(local) = (cx.damage_type)(p.value1) else {
                    dropped.push(p.property);
                    continue;
                };
                row.value1 = local;
                if p.function_type != FUNCTION_MUL_ADD {
                    row.value2 = (f32::from_bits(p.value2) * cx.stats[0]).to_bits();
                }
            }
            _ => {}
        }
        out.push(row);
    }
    Rows { rows: out, forms, dropped, projectiles, ammo }
}

fn includes(fo4: &[Include], cx: &Ctx) -> Vec<(Include, FormKey)> {
    fo4.iter().filter_map(|i| Some((*i, (cx.omod)(i.omod)?))).collect()
}

/// Sites for include rows written at `start` (each row's OMOD FormID at +0).
fn include_sites(rows: &[(Include, FormKey)], start: usize) -> Vec<(u32, SiteKind)> {
    rows.iter().enumerate().map(|(i, (_, key))| ((start + i * INCLUDE_ROW) as u32, SiteKind::FormRef(*key))).collect()
}

/// A converted OMOD `DATA` and its sites; the FO4 property ids that dropped and the override
/// projectiles and ammo it names ([`Rows::projectiles`], [`Rows::ammo`]).
pub struct Data {
    pub bytes: Vec<u8>,
    pub sites: Vec<(u32, SiteKind)>,
    pub dropped: Vec<u16>,
    pub projectiles: Vec<u32>,
    pub ammo: Vec<u32>,
}

/// The keyword's id, with its key when it is the converted FO4 one.
fn attach(cx: &Ctx, keyword: u32) -> Option<(u32, Option<FormKey>)> {
    (cx.keyword)(keyword).map(|local| (local, None)).or_else(|| (cx.source_keyword)(keyword).map(|key| (key.local, Some(key))))
}

/// Attach-point keywords in a row, and the sites of the converted ones at `start`.
pub fn attach_rows(keywords: impl Iterator<Item = u32>, cx: &Ctx, start: usize) -> (Vec<u32>, Vec<(u32, SiteKind)>) {
    let rows: Vec<_> = keywords.filter_map(|k| attach(cx, k)).collect();
    let sites = rows.iter().enumerate().filter_map(|(i, (_, key))| Some(((start + 4 * i) as u32, SiteKind::FormRef((*key)?)))).collect();
    (rows.iter().map(|r| r.0).collect(), sites)
}

/// FO4 OMOD `DATA` → Starfield; `None` when it does not change [`Ctx::target`] or its attach point names no keyword.
pub fn data(fo4: &[u8], cx: &Ctx) -> Option<Data> {
    let d = OmodData::parse(fo4, Game::Fo4)?;
    if d.target != OmodTarget::FormType(u32::from_le_bytes(cx.target.form_type)) {
        return None;
    }
    // Counts, two flags, the instance name with its length and terminator, max rank and level offset.
    let attach_at = 8 + 2 + 4 + cx.target.instance.len() + 1 + 2;
    let (attach_point, attach_key) = match d.attach_point {
        0 => (0, None),
        ap => attach(cx, ap)?,
    };
    let (attach_parent_slots, slot_sites) = attach_rows(d.attach_parent_slots.iter().copied(), cx, attach_at + 8);
    let props = properties(&d.properties, cx);
    let rows = includes(&d.includes, cx);
    let out = OmodData {
        target: OmodTarget::InstanceData(cx.target.instance.to_vec()),
        attach_point,
        attach_parent_slots,
        items: Vec::new(),
        includes: rows.iter().map(|(i, k)| Include { omod: k.local, ..*i }).collect(),
        properties: props.rows.clone(),
        ..d
    };
    let bytes = out.encode();
    let properties_start = bytes.len() - out.properties.len() * PROPERTY_ROW;
    let sites = attach_key.map(|key| (attach_at as u32, SiteKind::FormRef(key))).into_iter().chain(slot_sites);
    let sites = sites.chain(include_sites(&rows, properties_start - out.includes.len() * INCLUDE_ROW)).chain(props.sites(properties_start)).collect();
    Some(Data { sites, bytes, dropped: props.dropped, projectiles: props.projectiles, ammo: props.ammo })
}

/// FO4 `OBTS` → Starfield: includes of converted OMODs, mapped properties, no FO4 filter keywords;
/// with its sites and the projectiles and ammo it names ([`Rows::projectiles`], [`Rows::ammo`]).
pub fn obts(fo4: &[u8], cx: &Ctx) -> Option<(Vec<u8>, Vec<(u32, SiteKind)>, Vec<u32>, Vec<u32>)> {
    let t = Obts::parse(fo4, ())?;
    let rows = includes(&t.includes, cx);
    let props = properties(&t.properties, cx);
    let out = Obts {
        keywords: Vec::new(),
        includes: rows.iter().map(|(i, k)| Include { omod: k.local, ..*i }).collect(),
        properties: props.rows.clone(),
        ..t
    };
    let bytes = out.encode();
    let properties_start = bytes.len() - out.properties.len() * PROPERTY_ROW;
    let sites = include_sites(&rows, properties_start - out.includes.len() * INCLUDE_ROW).into_iter().chain(props.sites(properties_start)).collect();
    Some((bytes, sites, props.projectiles, props.ammo))
}

/// `id name` of a dropped FO4 property, for the drop decision.
pub fn property_name(id: u16) -> String {
    UNMAPPED.iter().find(|(u, ..)| *u == id).map_or(id.to_string(), |(_, name, why)| format!("{id} {name} ({why})"))
}

/// Workbench category (`COBJ.FNAM`) of a gun attach point, from the vanilla Solstice recipes.
pub const BENCH_CATEGORIES: &[(&str, u32)] = &[
    ("ap_gun_Barrel", 0x2D_01FC),
    ("ap_gun_Muzzle", 0x2D_01F0),
    ("ap_gun_Mag", 0x2D_01F2),
    ("ap_gun_receiver", 0x2D_01FF),
    ("ap_gun_Scope", 0x2D_01F6),
    ("ap_gun_Grip", 0x06_A35E),
    ("ap_melee_MeleeMod", 0x2F_B3C1),
    ("ap_melee_Material", 0x2F_B3C3),
    ("ap_WeaponMaterial", 0x07_C502),
];
/// `RecipeGunMod`, for the other attach points.
pub const BENCH_CATEGORY: u32 = 0x2C_A0A5;

#[cfg(test)]
mod tests {
    use super::*;

    fn prop(value_type: u8, function_type: u8, property: u16, value1: u32, value2: u32) -> Property {
        Property { value_type, unused1: [0; 3], function_type, unused2: [0; 3], property, unused3: [0; 2], value1, value2, step: 0 }
    }

    fn no_source(_: u32) -> Option<FormKey> {
        None
    }

    fn no_form(_: u32, _: [u8; 4]) -> Option<FormKey> {
        None
    }

    fn cx<'a>(kw: &'a dyn Fn(u32) -> Option<u32>, dt: &'a dyn Fn(u32) -> Option<u32>, om: &'a dyn Fn(u32) -> Option<FormKey>) -> Ctx<'a> {
        Ctx { target: &WEAPON, keyword: kw, damage_type: dt, omod: om, source_keyword: &no_source, form: &no_form, units_per_metre: 70.0, stats: [1.0; 3] }
    }

    #[test]
    fn properties_take_starfield_codes_and_drop_unmapped() {
        let kw = |k: u32| (k == 0x02_249D).then_some(k);
        let dt = |t: u32| (t == 0x06_0A81).then_some(0x20_8DCD);
        let om = |_: u32| None;
        let fo4 = [
            prop(1, 1, 28, 0.25f32.to_bits(), 0),
            prop(0, 2, 12, 6, 0),
            prop(2, 0, 25, 1, 1),
            prop(1, 0, 3, 700.0f32.to_bits(), 0),
            prop(4, 2, 31, 0x02_249D, 440),
            prop(4, 2, 31, 0x12_3456, 440),
            prop(6, 2, 77, 0x06_0A81, 10.0f32.to_bits()),
            prop(4, 0, 32, 0x00_1234, 441),
        ];
        let Rows { rows, dropped, .. } = properties(&fo4, &cx(&kw, &dt, &om));
        let codes: Vec<[u8; 4]> = rows.iter().map(|r| r.property_code().to_le_bytes()).collect();
        assert_eq!(codes, [*b"WDMG", *b"ACPT", *b"FTYP", *b"WMXR", *b"WKEY", *b"WDTV"]);
        assert_eq!(dropped, [31, 32], "an unknown keyword and the FO4 aim model");
        assert_eq!((rows[2].value_type, rows[2].value1), (5, 2), "automatic → full-auto fire type");
        assert_eq!(f32::from_bits(rows[3].value1), 10.0, "a set range in metres");
        assert_eq!(rows[4].value2, 0);
        assert_eq!((rows[5].value1, f32::from_bits(rows[5].value2)), (0x20_8DCD, 10.0), "the mapped Starfield damage type");

        let fo4_only = FormKey { plugin: 1, local: 0x12_3456 };
        let source = move |k: u32| (k == 0x12_3456).then_some(fo4_only);
        let with_source = Ctx { source_keyword: &source, ..cx(&kw, &dt, &om) };
        let converted = properties(&fo4, &with_source);
        assert_eq!(converted.dropped, [32], "the FO4-only keyword points at its converted record");
        assert_eq!(converted.forms, [(5, fo4_only)]);
        assert_eq!(converted.sites(100).collect::<Vec<_>>(), [((100 + 5 * 24 + 12) as u32, SiteKind::FormRef(fo4_only))]);
    }

    /// The Starfield codes vanilla weapon OMODs use for FO4 4/47/86, and the form properties pointed at
    /// the converted FO4 record of their signature (an unconverted one drops).
    #[test]
    fn form_and_aim_properties_map_to_vanilla_codes() {
        let kw = |_: u32| None;
        let dt = |_: u32| None;
        let om = |_: u32| None;
        let projectile = FormKey { plugin: 1, local: 0x00_1234 };
        let zoom = FormKey { plugin: 1, local: 0x00_5678 };
        let form = move |raw: u32, sig: [u8; 4]| match (raw, &sig) {
            (0x1234, b"PROJ") => Some(projectile),
            (0x5678, b"ZOOM") => Some(zoom),
            _ => None,
        };
        let c = Ctx { form: &form, ..cx(&kw, &dt, &om) };
        let fo4 = [
            prop(1, 2, 4, 0.18f32.to_bits(), 0),
            prop(1, 1, 47, 2.0f32.to_bits(), 0),
            prop(2, 0, 86, 1, 1),
            prop(4, 0, 80, 0x1234, 7),
            prop(4, 0, 67, 0x5678, 0),
            prop(4, 0, 60, 0x1234, 0),
            prop(1, 1, 79, 0.5f32.to_bits(), 0),
        ];
        let rows = properties(&fo4, &c);
        let codes: Vec<[u8; 4]> = rows.rows.iter().map(|r| r.property_code().to_le_bytes()).collect();
        assert_eq!(codes, [*b"WADL", *b"WCO6", *b"FREP", *b"WOPR", *b"ZDTA"]);
        assert_eq!(rows.dropped, [60, 79], "a PROJ is not an impact set; VATS cost has no code");
        assert_eq!(rows.forms, [(3, projectile), (4, zoom)]);
        assert_eq!(rows.projectiles, [0x1234]);
        assert!(property_name(79).starts_with("79 AttackActionPointCost ("));
        assert_eq!((rows.rows[3].value2, rows.rows[3].function_type), (0, 0));
        for (id, ..) in UNMAPPED {
            assert!(PROPERTY_MAP.iter().all(|(m, _)| m != id), "{id} is both mapped and unmapped");
        }
        for (id, _) in FORM_PROPERTIES {
            assert!(PROPERTY_MAP.iter().any(|(m, _)| m == id), "{id}");
        }
    }

    /// Set/add damage, value and weight rows and typed-damage amounts take the class stat scale;
    /// mul-add rows are ratios. Ammo rows point at the converted FO4 ammo and are reported.
    #[test]
    fn stat_rows_take_the_class_scale_and_ammo_converts() {
        let kw = |_: u32| None;
        let dt = |t: u32| Some(t);
        let om = |_: u32| None;
        let ammo = FormKey { plugin: 1, local: 0x00_0AAA };
        let form = move |raw: u32, sig: [u8; 4]| (raw == 0xAAA && &sig == b"AMMO").then_some(ammo);
        let c = Ctx { form: &form, stats: [0.5, 40.0, 0.25], ..cx(&kw, &dt, &om) };
        let fo4 = [
            prop(1, 2, 28, 8.0f32.to_bits(), 0),
            prop(1, 1, 28, 0.25f32.to_bits(), 0),
            prop(0, 2, 29, 10, 0),
            prop(1, 2, 30, 2.0f32.to_bits(), 0),
            prop(6, 2, 77, 0x06_0A81, 10.0f32.to_bits()),
            prop(4, 0, 61, 0xAAA, 0),
        ];
        let rows = properties(&fo4, &c);
        let v = |i: usize| f32::from_bits(rows.rows[i].value1);
        assert_eq!((v(0), v(1), rows.rows[2].value1, v(3)), (4.0, 0.25, 400, 0.5));
        assert_eq!(f32::from_bits(rows.rows[4].value2), 5.0);
        assert_eq!(rows.rows[5].property_code().to_le_bytes(), *b"AMMO");
        assert_eq!(rows.ammo, [0xAAA]);
    }

    #[test]
    fn data_targets_weapon_instance_data_and_sites_its_includes() {
        let mut b = Vec::new();
        let put = |b: &mut Vec<u8>, v: u32| b.extend_from_slice(&v.to_le_bytes());
        put(&mut b, 1);
        put(&mut b, 1);
        b.extend_from_slice(&[0, 0]);
        b.extend_from_slice(b"WEAP");
        b.extend_from_slice(&[0, 0]);
        put(&mut b, 0x02_249D); // ap_gun_Barrel
        put(&mut b, 1);
        put(&mut b, 0x05_D4D7); // ap_gun_Mag slot
        put(&mut b, 0);
        b.extend_from_slice(&[0x11, 0x22, 0x33, 0x00, 0, 0, 1]);
        b.extend_from_slice(&[1, 0, 0, 0, 1, 0, 0, 0]);
        b.extend_from_slice(&28u16.to_le_bytes());
        b.extend_from_slice(&[0, 0]);
        put(&mut b, 0.5f32.to_bits());
        put(&mut b, 0);
        put(&mut b, 0);
        let kw = |k: u32| Some(k);
        let dt = |_: u32| None;
        let key = FormKey { plugin: 1, local: 0x33_2211 };
        let om = move |raw: u32| (raw == 0x33_2211).then_some(key);
        let out = data(&b, &cx(&kw, &dt, &om)).unwrap();
        let parsed = OmodData::parse(&out.bytes, Game::Starfield).unwrap();
        assert_eq!(parsed.target, OmodTarget::InstanceData(WEAPON_INSTANCE.to_vec()));
        assert_eq!((parsed.attach_point, parsed.attach_parent_slots.clone()), (0x02_249D, vec![0x05_D4D7]));
        assert_eq!(parsed.properties[0].property_code().to_le_bytes(), *b"WDMG");
        let (off, site) = &out.sites[0];
        assert_eq!(site, &SiteKind::FormRef(key));
        assert_eq!(u32::from_le_bytes(out.bytes[*off as usize..*off as usize + 4].try_into().unwrap()), 0x33_2211);
        let none = |_: u32| None;
        assert!(data(&b, &cx(&none, &dt, &om)).is_none(), "attach point that is no keyword");

        // An armor mod keeps FO4's own attach points, pointed at their converted keywords.
        b[10..14].copy_from_slice(b"ARMO");
        let source = |k: u32| Some(FormKey { plugin: 1, local: k });
        let armor = Ctx { target: &ARMOR, source_keyword: &source, stats: [2.0; 3], ..cx(&none, &dt, &om) };
        let row = b.len() - PROPERTY_ROW;
        b[row + 4] = 2;
        b[row + 8..row + 10].copy_from_slice(&4u16.to_le_bytes());
        let out = data(&b, &armor).unwrap();
        let parsed = OmodData::parse(&out.bytes, Game::Starfield).unwrap();
        assert_eq!((parsed.properties[0].property_code().to_le_bytes(), f32::from_bits(parsed.properties[0].value1)), (*b"AWGT", 1.0));
        let linked: Vec<u32> = out.sites.iter().map(|(at, _)| u32::from_le_bytes(out.bytes[*at as usize..*at as usize + 4].try_into().unwrap())).collect();
        assert_eq!(linked, [0x02_249D, 0x05_D4D7, 0x33_2211]);
    }
}

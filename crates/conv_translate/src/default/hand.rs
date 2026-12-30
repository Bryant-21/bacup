//! The hand decoders that type FormIDs inside struct payloads, as site extractors over true bytes.
//!
//! A hand decoder's output is the source bytes plus a `FormRef` site per FormID field (one value edit: the
//! Skyrim magic-condition actor value, which becomes a FO4 AVIF reference). [`shape`] is structural; [`decode`]
//! also resolves and validates, and only a successful decode marks a subrecord `Kind::Hand`.

use std::borrow::Cow;

use esp_authoring_core::plugin_runtime::compiled_schema_for_game_str;

use crate::plan::Defs;
use crate::site::FormKey;
use crate::slots::Hand;
use crate::world::World;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Leaf {
    Uint,
    Int,
    Float,
    Ref,
    Raw,
    Zero,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Field {
    pub name: Cow<'static, str>,
    pub off: usize,
    pub width: usize,
    pub leaf: Leaf,
}

fn f(name: &'static str, off: usize, width: usize, leaf: Leaf) -> Field {
    Field { name: Cow::Borrowed(name), off, width, leaf }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Shape {
    One(Field),
    List(Vec<Field>),
    Struct(Vec<Field>),
    Rows(Vec<Vec<Field>>),
    Rdot { objects: Vec<Vec<Field>>, trailing: Vec<Field> },
}

impl Shape {
    pub fn leaves(&self) -> Vec<&Field> {
        match self {
            Shape::One(field) => vec![field],
            Shape::List(fields) | Shape::Struct(fields) => fields.iter().collect(),
            Shape::Rows(rows) => rows.iter().flatten().collect(),
            Shape::Rdot { objects, trailing } => objects.iter().flatten().chain(trailing).collect(),
        }
    }
}

fn u32_at(d: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(d[o..o + 4].try_into().unwrap())
}

fn u16_at(d: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([d[o], d[o + 1]])
}

fn rows(d: &[u8], len: usize, row: impl Fn(usize) -> Vec<Field>) -> Option<Shape> {
    (!d.is_empty() && d.len().is_multiple_of(len)).then(|| Shape::Rows((0..d.len() / len).map(|r| row(r * len)).collect()))
}

/// Schema-layout structs (Skyrim SPEL `SPIT` / MGEF `DATA`, FNV IMAD `DNAM`): one leaf per field of the
/// source's unversioned layout, typed by the field kind; `None` if the payload is not exactly one
/// layout or a kind is not in `kinds`.
fn layout_struct(defs: &Defs, rec: &[u8; 4], sub: &[u8; 4], d: &[u8], kinds: &[&str]) -> Option<Shape> {
    let (rec_s, sub_s) = (std::str::from_utf8(rec).ok()?, std::str::from_utf8(sub).ok()?);
    let schema = compiled_schema_for_game_str(&defs.game).ok()?;
    let layout = schema.struct_field_layout_versioned(rec_s, sub_s, None);
    if layout.iter().map(|x| x.offset + x.width).max()? != d.len() {
        return None;
    }
    let r = defs.rec(rec)?;
    let def = r.def(r.first(sub)?);
    let mut out = Vec::with_capacity(layout.len());
    for field in &layout {
        let kind = def.field_defs.iter().find(|x| x.id == field.field_id)?.kind.as_str();
        if !kinds.contains(&kind) {
            return None;
        }
        let leaf = match kind {
            "formid" => Leaf::Ref,
            "float32" => Leaf::Float,
            "int32" => Leaf::Int,
            _ => Leaf::Uint,
        };
        out.push(Field { name: Cow::Owned(field.field_id.to_string()), off: field.offset, width: field.width, leaf });
    }
    Some(Shape::Struct(out))
}

pub fn shape(defs: &Defs, rec: &[u8; 4], sub: &[u8; 4], hand: Hand, d: &[u8]) -> Option<Shape> {
    use Leaf::{Float as F, Int as I, Raw, Ref, Uint as U};
    Some(match hand {
        Hand::HazdData => Shape::Struct(vec![
            f("limit", 0, 4, U),
            f("radius", 4, 4, F),
            f("lifetime", 8, 4, F),
            f("image_space_radius", 12, 4, F),
            f("target_interval", 16, 4, F),
            f("flags", 20, 4, U),
            f("spell", 24, 4, Ref),
            f("light", 28, 4, Ref),
            f("impact_data_set", 32, 4, Ref),
            f("sound", 36, 4, Ref),
        ]),
        Hand::NpcPrkr => Shape::Struct(vec![f("perk", 0, 4, Ref), f("rank", 4, 1, U)]),
        Hand::PerkEpfd => Shape::One(f("value", 0, 4, Ref)),
        Hand::PerkDataRef if d.len() == 4 => Shape::One(f("reference", 0, 4, Ref)),
        Hand::PerkDataRef => Shape::List(vec![f("reference", 0, 4, Ref), f("tail", 4, d.len() - 4, Raw)]),
        // The spell leaf must be named `spell`: `reference` matches no FO4 LVLO field and would be dropped.
        Hand::LvspLvlo => Shape::Struct(vec![f("level", 0, 2, U), f("spell", 4, 4, Ref), f("count", 8, 2, U)]),
        Hand::IdleCtda => {
            let shout = u16_at(d, 8) == 579;
            Shape::Struct(vec![f("raw", 0, 32, Raw), f(if shout { "shout" } else { "keyword" }, if shout { 12 } else { 16 }, 4, Ref)])
        }
        Hand::LvlnLvlo | Hand::LvlcLvlo => {
            let lvlc = hand == Hand::LvlcLvlo;
            Shape::Struct(vec![
                f("level", 0, 2, U),
                f("unknown_u8_1", 2, 1, U),
                f("unknown_u8_2", 3, 1, U),
                f(if lvlc { "creature" } else { "npc" }, 4, 4, Ref),
                f("count", 8, 2, U),
                f(if defs.is_skyrim() || defs.is_legacy() || lvlc { "unknown_u8_5" } else { "chance_none" }, 10, 1, U),
                f("unknown_u8_6", 11, 1, U),
            ])
        }
        Hand::ImadDnam => layout_struct(defs, rec, sub, d, &["float32", "uint32", "uint8"])?,
        Hand::SkyrimStruct => layout_struct(defs, rec, sub, d, &["formid", "float32", "int32", "uint32", "uint16", "uint8"])?,
        Hand::SkyrimAtkd => Shape::Struct(vec![
            f("damage_mult", 0, 4, F),
            f("attack_chance", 4, 4, F),
            f("attack_spell", 8, 4, Ref),
            f("attack_flags", 12, 4, U),
            f("attack_angle", 16, 4, F),
            f("strike_angle", 20, 4, F),
            f("attack_type", 24, 4, Ref),
            f("knockdown", 28, 4, F),
            f("recovery_time", 32, 4, F),
            f("action_points_mult", 36, 4, F),
            f("stagger_offset", 40, 4, I),
        ]),
        Hand::SkyrimCtda => {
            use super::skyrim_conditions::{lookup, P};
            let flags = d[0];
            let (_, p1, p2) = lookup(u16_at(d, 8))?;
            // Alias / package-data conditions carry an alias id or package-data index in reference slots.
            let param = |p: P| match p {
                P::Ref | P::Av => Ref,
                P::AliasableRef if flags & (0x02 | 0x08) == 0 => Ref,
                _ => U,
            };
            Shape::Struct(vec![
                f("type", 0, 1, U),
                f("unknown_u8_1", 1, 1, U),
                f("unknown_u8_2", 2, 1, U),
                f("unknown_u8_3", 3, 1, U),
                f("comparison_value", 4, 4, if flags & 0x04 != 0 { Ref } else { F }),
                f("function", 8, 2, U),
                f("unknown_u8_6", 10, 1, U),
                f("unknown_u8_7", 11, 1, U),
                f("parameter_1", 12, 4, param(p1)),
                f("parameter_2", 16, 4, param(p2)),
                f("run_on", 20, 4, U),
                f("reference", 24, 4, if u32_at(d, 20) == 2 { Ref } else { U }),
                f("parameter_3", 28, 4, I),
            ])
        }
        Hand::ContactSndd if d.is_empty() => Shape::Rows(Vec::new()),
        Hand::ContactSndd => rows(d, 8, |o| vec![f("sounds_type", o, 4, U), f("sounds_sound", o + 4, 4, Ref)])?,
        Hand::IdleAnam => Shape::Struct(vec![f("Parent", 0, 4, Ref), f("Previous", 4, 4, Ref)]),
        Hand::RegnRdwt => {
            if !d.len().is_multiple_of(12) {
                return None;
            }
            Shape::Rows((0..d.len() / 12).map(|r| r * 12).map(|o| vec![f("WeatherTypesWeather", o, 4, Ref), f("WeatherTypesChance", o + 4, 4, U), f("WeatherTypesGlobal", o + 8, 4, Ref)]).collect())
        }
        Hand::CobjFvpa => rows(d, 12, |o| vec![f("components_component", o, 4, Ref), f("components_count", o + 4, 4, U)])?,
        Hand::LctnLcun => rows(d, 12, |o| {
            vec![f("master_unique_npcs_npc", o, 4, Ref), f("master_unique_npcs_actor_ref", o + 4, 4, Ref), f("master_unique_npcs_location", o + 8, 4, Ref)]
        })?,
        Hand::LctnLcep => rows(d, 12, |o| {
            vec![
                f("master_enable_parent_references_ref", o, 4, Ref),
                f("master_enable_parent_references_enable_parent", o + 4, 4, Ref),
                f("master_enable_parent_references_flags", o + 8, 1, U),
                f("unknown_u8_3", o + 9, 1, U),
                f("unknown_u8_4", o + 10, 1, U),
                f("unknown_u8_5", o + 11, 1, U),
            ]
        })?,
        Hand::LlkcFo76 => rows(d, 12, |o| vec![f("filter_keyword_chances_keyword", o, 4, Ref), f("filter_keyword_chances_chance", o + 4, 4, U)])?,
        Hand::LlkcFo4 => rows(d, 8, |o| vec![f("filter_keyword_chances_keyword", o, 4, Ref), f("filter_keyword_chances_chance", o + 4, 4, U)])?,
        Hand::ShouSnam => Shape::Struct(vec![f("word", 0, 4, Ref), f("spell", 4, 4, Ref), f("recovery_time", 8, 4, F)]),
        Hand::RegnRdot => rdot(d)?,
    })
}

const RDOT_ROW: usize = 74;

/// xEdit's FO76 RDOT: 74-byte object rows, optionally followed by one 2-byte trailing unknown per row.
fn rdot(d: &[u8]) -> Option<Shape> {
    use Leaf::{Raw, Ref};
    let (count, trailing_start) = if d.len().is_multiple_of(RDOT_ROW) {
        (d.len() / RDOT_ROW, None)
    } else if d.len().is_multiple_of(RDOT_ROW + 2) {
        (d.len() / (RDOT_ROW + 2), Some(d.len() / (RDOT_ROW + 2) * RDOT_ROW))
    } else {
        return None;
    };
    let objects = (0..count)
        .map(|r| {
            let o = r * RDOT_ROW;
            vec![
                f("unknown_0", o, 4, Raw),
                f("sink", o + 4, 4, Raw),
                f("sink_variance", o + 8, 4, Raw),
                f("density", o + 12, 4, Raw),
                f("size_variance", o + 16, 4, Raw),
                f("radius", o + 44, 4, Raw),
                f("min_height", o + 48, 4, Raw),
                f("max_height", o + 52, 4, Raw),
                f("angle_unknown", o + 56, 8, Raw),
                f("clustering", o + 64, 1, Raw),
                f("min_slope", o + 65, 1, Raw),
                f("max_slope", o + 66, 1, Raw),
                f("flags", o + 67, 1, Raw),
                f("object", o + 68, 4, Ref),
                f("parent_index", o + 72, 2, Raw),
            ]
        })
        .collect();
    let trailing = (0..count).map(|r| trailing_start.map_or(f("trailing", 0, 2, Leaf::Zero), |s| f("trailing", s + r * 2, 2, Raw))).collect();
    Some(Shape::Rdot { objects, trailing })
}

pub struct HandOut {
    pub data: Vec<u8>,
    pub refs: Vec<(usize, FormKey)>,
}

fn strict_key(world: &World, raw: u32) -> Option<FormKey> {
    if (raw >> 24) as usize > world.source.masters.len() {
        return None;
    }
    world.source_key(raw)
}

/// FO4 `AttackData::LoadFrom` (form version >= 87) has no float stagger at +24: the keyword, knockdown,
/// recovery and cost move up four bytes and +40 becomes the integer stagger offset.
fn skyrim_atkd_to_fo4(d: &[u8]) -> Vec<u8> {
    let mut out = d.to_vec();
    out.copy_within(28..44, 24);
    out[40..44].fill(0);
    out
}

pub fn decode(world: &World, rec: &[u8; 4], sub: &[u8; 4], hand: Hand, d: &[u8]) -> Option<(Shape, HandOut)> {
    let relaid = (hand == Hand::SkyrimAtkd).then(|| skyrim_atkd_to_fo4(d));
    let d = relaid.as_deref().unwrap_or(d);
    let shape = shape(&world.source_defs, rec, sub, hand, d)?;
    let strict = matches!(hand, Hand::SkyrimCtda | Hand::SkyrimAtkd | Hand::ContactSndd | Hand::SkyrimStruct);
    let mut out = HandOut { data: d.to_vec(), refs: Vec::new() };
    let skyrim_condition = (hand == Hand::SkyrimCtda).then(|| super::skyrim_conditions::lookup(u16_at(d, 8))).flatten();
    if let Some((function, ..)) = skyrim_condition {
        out.data[8..10].copy_from_slice(&function.to_le_bytes());
        if u16_at(d, 8) == super::skyrim_conditions::SKYRIM_IS_FURNITURE_ENTRY_TYPE {
            out.data[12..16].copy_from_slice(&(u32_at(d, 12) >> 16).to_le_bytes());
        }
    }
    for field in shape.leaves() {
        if field.leaf != Leaf::Ref {
            continue;
        }
        let raw = u32_at(d, field.off);
        let skyrim_av = skyrim_condition.is_some_and(|(_, p1, p2)| {
            use super::skyrim_conditions::P;
            (field.name == "parameter_1" && p1 == P::Av) || (field.name == "parameter_2" && p2 == P::Av)
        });
        if skyrim_av {
            match magic_actor_value(world, raw)? {
                Some(key) => {
                    out.data[field.off..field.off + 4].copy_from_slice(&(key.local & 0x00FF_FFFF).to_le_bytes());
                    out.refs.push((field.off, key));
                }
                None => out.data[field.off..field.off + 4].copy_from_slice(&[0; 4]),
            }
            continue;
        }
        if raw == 0 {
            continue;
        }
        let key = if strict { strict_key(world, raw)? } else { world.source_key(raw)? };
        out.data[field.off..field.off + 4].copy_from_slice(&key.local.to_le_bytes());
        out.refs.push((field.off, key));
    }
    if skyrim_condition.is_some() && super::skyrim_conditions::runs_on_player(u16_at(d, 8)) {
        const RUN_ON_REFERENCE: u32 = 2;
        const PLAYER_REF: u32 = 0x14;
        let fallout4 = world.names.get("Fallout4.esm").expect("fixed plugin names are interned by World::new");
        out.data[20..24].copy_from_slice(&RUN_ON_REFERENCE.to_le_bytes());
        out.data[24..28].copy_from_slice(&PLAYER_REF.to_le_bytes());
        out.refs.retain(|(off, _)| *off != 24);
        out.refs.push((24, FormKey { plugin: fallout4, local: PLAYER_REF }));
    }
    Some((shape, out))
}

/// Skyrim actor value → its FO4 replacement: the Skyrim magic/skill runtime namespaces, a Fallout4.esm AVIF,
/// or `Some(None)` for "none". `None` when the value has no FO4 counterpart (the condition then stays raw).
pub fn magic_actor_value(world: &World, value: u32) -> Option<Option<FormKey>> {
    Some(skyrim_actor_value_target(value)?.map(|(plugin, local)| FormKey {
        plugin: world.names.get(plugin).expect("fixed plugin names are interned by World::new"),
        local,
    }))
}

/// Skyrim's skill modifier actor values FO4 replaced (its slots hold SkillMagAV01..): OneHandedModifier..
/// EnchantingModifier (96..=113) and OneHandedPowerModifier..EnchantingPowerModifier (135..=152). Each is a
/// generated AVIF, `SKYRIM_SKILL_RUNTIME` local = the Skyrim index.
pub fn is_skyrim_skill_modifier(value: u32) -> bool {
    (96..=113).contains(&value) || (135..=152).contains(&value)
}

pub const SKYRIM_SKILLS: [&str; 18] = [
    "OneHanded", "TwoHanded", "Marksman", "Block", "Smithing", "HeavyArmor", "LightArmor", "Pickpocket", "Lockpicking", "Sneak",
    "Alchemy", "Speechcraft", "Alteration", "Conjuration", "Destruction", "Illusion", "Restoration", "Enchanting",
];

/// Papyrus actor-value names of the Skyrim indices FO4 has a counterpart for (the skill modifiers,
/// `<Skill>Mod` 96.. and `<Skill>PowerMod` 135.., come from [`SKYRIM_SKILLS`]).
pub const SKYRIM_ACTOR_VALUES: &[(&str, u32)] = &[
    ("Confidence", 1), ("OneHanded", 6), ("TwoHanded", 7), ("Marksman", 8), ("Block", 9), ("Smithing", 10), ("HeavyArmor", 11),
    ("LightArmor", 12), ("Pickpocket", 13), ("Lockpicking", 14), ("Sneak", 15), ("Alchemy", 16), ("Speechcraft", 17), ("Alteration", 18),
    ("Conjuration", 19), ("Destruction", 20), ("Illusion", 21), ("Restoration", 22), ("Enchanting", 23), ("Health", 24), ("Magicka", 25),
    ("Stamina", 26), ("HealRate", 27), ("MagickaRate", 28), ("StaminaRate", 29), ("SpeedMult", 30), ("CarryWeight", 32),
    ("UnarmedDamage", 35), ("Mass", 36), ("DamageResist", 39), ("PoisonResist", 40), ("FireResist", 41), ("ElectricResist", 42),
    ("FrostResist", 43), ("MagicResist", 44), ("DiseaseResist", 45), ("Paralysis", 53), ("Invisibility", 54),
    ("WaterBreathing", 57), ("WaterWalking", 58), ("WardPower", 63), ("Variable07", 74), ("Blindness", 84),
    ("BowStaggerBonus", 87), ("CombatHealthRegenMult", 134), ("HealRateMult", 155), ("MagickaRateMult", 156), ("StaminaRateMult", 157),
    ("WerewolfPerks", 158), ("VampirePerks", 159), ("GrabActorOffset", 160), ("Aggression", 0), ("Assistance", 5),
];

/// The magic runtime table's rows (local id - 1) by Skyrim name; rows 4..6 have no Skyrim actor value.
const SKYRIM_MAGIC_RUNTIME_ROWS: [&str; 10] = [
    "Magicka", "MagickaRate", "MagickaRateMult", "MagickaRegenDelay", "ActorAttributeLevel", "StaminaRegenDelay", "DiseaseResist",
    "WerewolfPerks", "VampirePerks", "GrabActorOffset",
];

/// A generated runtime actor value's editor ID, `B21_Skyrim<Skyrim name>`: the runtime plugins are not
/// real files, so converted scripts find these AVIFs by name (FO4 keeps actor value editor IDs).
pub fn skyrim_runtime_actor_value_editor_id(plugin: &str, local: u32) -> Option<String> {
    let name = if plugin == crate::world::SKYRIM_MAGIC_RUNTIME {
        SKYRIM_MAGIC_RUNTIME_ROWS.get(local.checked_sub(1)? as usize)?.to_string()
    } else if plugin == crate::world::SKYRIM_SKILL_RUNTIME && is_skyrim_skill_modifier(local) {
        let (first, suffix) = if local <= 113 { (96, "Mod") } else { (135, "PowerMod") };
        format!("{}{suffix}", SKYRIM_SKILLS[(local - first) as usize])
    } else {
        return None;
    };
    Some(format!("B21_Skyrim{name}"))
}

pub fn skyrim_actor_value_target(value: u32) -> Option<Option<(&'static str, u32)>> {
    const RESOURCES: [u32; 3] = [25, 28, 156];
    const RESISTDISEASE: u32 = 45;
    // WerewolfPerks, VampirePerks, GrabActorOffset: FO4 registers none of them (beast-form state scripts keep).
    const BEAST_FORM: [u32; 3] = [158, 159, 160];
    // Magic resources: rows 0..2 and 6 of the runtime table (rows 3..5 have no Skyrim actor value).
    if let Some(i) = RESOURCES.iter().position(|&n| n == value) {
        return Some(Some((crate::world::SKYRIM_MAGIC_RUNTIME, i as u32 + 1)));
    }
    if value == RESISTDISEASE {
        return Some(Some((crate::world::SKYRIM_MAGIC_RUNTIME, 7)));
    }
    if let Some(i) = BEAST_FORM.iter().position(|&n| n == value) {
        return Some(Some((crate::world::SKYRIM_MAGIC_RUNTIME, i as u32 + 8)));
    }
    if is_skyrim_skill_modifier(value) {
        return Some(Some((crate::world::SKYRIM_SKILL_RUNTIME, value)));
    }
    let local = match value {
        u32::MAX => return Some(None),
        // FO4 ids from RegisterActorValues: 0x2BC + FO4 index. AI data keeps Skyrim's index;
        // Mood (4) FO4 does not register.
        0..=3 | 5 => 0x0002BC + value,
        // Skills OneHanded..Enchanting: FO4's hardcoded skill actor values 0x376..0x387.
        6..=23 => 0x370 + value,
        24 => 0x0002D4,
        26 => 0x0002D5,
        27 => 0x0002D7,
        29 => 0x0002D8,
        30 => 0x0002DA,
        32 => 0x0002DC,
        34 => 0x0002DE, // MeleeDamage
        35 => 0x0002DF,
        36 => 0x0002E0, // Mass
        39 => 0x0002E3,
        40 => 0x0002E4,
        41 => 0x0002E5,
        42 => 0x0002E6,
        43 => 0x0002E7,
        44 => 0x0002E8,
        53 => 0x0002F2,
        54 => 0x0002F3,
        56 => 0x0002F5, // DetectLifeRange
        57 => 0x0002F6,
        58 => 0x0002F7,
        63 => 0x0002FC,
        65 => 0x0002FE, // ArmorPerks
        // Variable01..Variable10: FO4 0x301..0x30A.
        68..=77 => 0x000301 + (value - 68),
        83 => 0x000310, // AbsorbChance
        84 => 0x000311,
        // 85 (WeaponSpeedMult) and 132 (its left hand) stay out: Skyrim counts them from 0; FO4's base is not checked.
        86 => 0x000313, // ShoutRecoveryMult
        87 => 0x000314,
        88 => 0x000315, // Telekinesis
        90 => 0x000317, // LastBribedIntimidated
        92..=94 => 0x000319 + (value - 92), // MovementNoiseMult, BypassVendorStolenCheck, BypassVendorKeywordCheck
        95 => 0x00031C, // WaitingForPlayer
        134 => 0x000343,
        153 => 0x000356, // DragonRend
        155 => 0x000358,
        157 => 0x000359,
        163 => 0x00035F, // ReflectDamage
        _ => return None,
    };
    Some(Some(("Fallout4.esm", local)))
}

/// Skyrim MGEF archetypes FO4 runs natively with the same enum value and meaning (it registers an effect class for
/// each); the others are lowered to Script and listed in the Magic catalog's `effects[]` for NorthernFables. Soul trap (23)
/// has a class too, but it fills SLGM soul gems, which FO4 does not have.
pub const FO4_NATIVE_SKYRIM_ARCHETYPES: [u32; 28] =
    [0, 1, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 18, 19, 21, 22, 24, 25, 29, 32, 33, 34, 35, 37, 38, 40, 41, 42];

pub const SKYRIM_ARCHETYPES: [&str; 47] = [
    "value_modifier", "script", "dispel", "cure_disease", "absorb", "dual_value_modifier", "calm", "demoralize",
    "frenzy", "disarm", "command_summoned", "invisibility", "light", "unknown_13", "unknown_14", "lock", "open",
    "bound_weapon", "summon_creature", "detect_life", "telekinesis", "paralysis", "reanimate", "soul_trap",
    "turn_undead", "guide", "werewolf_feed", "cure_paralysis", "cure_addiction", "cure_poison", "concussion",
    "value_and_parts", "accumulate_magnitude", "stagger", "peak_value_modifier", "cloak", "werewolf", "slow_time",
    "rally", "enhance_weapon", "spawn_hazard", "etherealize", "banish", "spawn_scripted_ref", "disguise",
    "grab_actor", "vampire_lord",
];


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn row_shapes_fall_back_on_partial_rows() {
        let defs = Defs::for_game("fo76").unwrap();
        assert!(shape(&defs, b"COBJ", b"FVPA", Hand::CobjFvpa, &[0; 13]).is_none());
        assert!(shape(&defs, b"COBJ", b"FVPA", Hand::CobjFvpa, &[]).is_none());
        assert_eq!(shape(&defs, b"REGN", b"RDWT", Hand::RegnRdwt, &[]), Some(Shape::Rows(Vec::new())));
        let Some(Shape::Rows(r)) = shape(&defs, b"COBJ", b"FVPA", Hand::CobjFvpa, &[0; 24]) else { panic!() };
        assert_eq!((r.len(), r[1][0].off), (2, 12));
    }

    fn skyrim_world() -> World {
        use conv_core::plugin::{Plugin, Rec};
        let rec = Rec { sig: *b"QUST", form_id: 0x0000_0800, flags: 0, version_control: 0, form_version: 0, version2: 0, subs: vec![] };
        let source = Plugin::from_records("Skyrim.esm", &[], &[rec]).unwrap();
        let config = crate::world::RunConfig { source_game: "skyrimse".into(), target_game: "fo4".into(), output_plugin: "Out.esm".into(), target_localized: true };
        World::new(config, std::sync::Arc::new(source), false, Default::default(), vec![], vec![]).unwrap()
    }

    fn ctda(flags: u8, function: u16, p1: u32, p2: u32, run_on: u32, reference: u32) -> Vec<u8> {
        let mut d = vec![flags, 0, 0, 0];
        d.extend(1.0f32.to_le_bytes());
        d.extend(function.to_le_bytes());
        d.extend([0, 0]);
        for v in [p1, p2, run_on, reference, 0] {
            d.extend(v.to_le_bytes());
        }
        d
    }

    #[test]
    fn skyrim_conditions_lower_to_fo4_functions_and_form_sites() {
        let w = skyrim_world();
        let refs = |d: &[u8]| decode(&w, b"QUST", b"CTDA", Hand::SkyrimCtda, d).map(|(_, out)| (u16_at(&out.data, 8), out.refs.iter().map(|(o, k)| (*o, k.local)).collect::<Vec<_>>()));
        // GetStageDone(quest, stage): the quest is a site, the stage stays an integer.
        assert_eq!(refs(&ctda(0, 59, 0x03_372B, 10, 0, 0)), Some((59, vec![(12, 0x03_372B)])));
        // GetIsID on a Reference run-on: both the NPC and the reference are sites.
        assert_eq!(refs(&ctda(0, 72, 0x01_3BBF, 0, 2, 0x01_4C00)), Some((72, vec![(12, 0x01_3BBF), (24, 0x01_4C00)])));
        // GetIsAliasRef takes an alias id, and an alias-flagged GetDistance reference stays an alias id.
        assert_eq!(refs(&ctda(0, 566, 3, 0, 0, 0)), Some((566, vec![])));
        assert_eq!(refs(&ctda(0x02, 1, 7, 0, 0, 0)), Some((1, vec![])));
        // Renumbered: IsOverEncumbered is 769 in FO4, and its shape still reads from the rewritten id.
        let (shape_after, out) = decode(&w, b"QUST", b"CTDA", Hand::SkyrimCtda, &ctda(0, 734, 0, 0, 0, 0)).unwrap();
        assert_eq!((u16_at(&out.data, 8), shape(&w.source_defs, b"QUST", b"CTDA", Hand::SkyrimCtda, &out.data)), (769, Some(shape_after)));
        assert_eq!(refs(&ctda(0, 14, 24, 0, 0, 0)), Some((14, vec![(12, 0x0002D4)])));
        assert_eq!(refs(&ctda(0, 14, 0, 0, 0, 0)), Some((14, vec![(12, 0x0002BC)])));
        assert_eq!(refs(&ctda(0, 14, 73, 0, 0, 0)), Some((14, vec![(12, 0x000306)])));
        assert_eq!(refs(&ctda(0, 14, 95, 0, 0, 0)), Some((14, vec![(12, 0x00031C)])));
        // Skill modifiers (SpeechcraftPowerModifier 146): the skill runtime's AVIF at the Skyrim index.
        let (_, out) = decode(&w, b"QUST", b"CTDA", Hand::SkyrimCtda, &ctda(0, 14, 146, 0, 0, 0)).unwrap();
        assert_eq!((out.refs[0].0, w.names.name(out.refs[0].1.plugin), out.refs[0].1.local), (12, crate::world::SKYRIM_SKILL_RUNTIME, 146));
        assert!(refs(&ctda(0, 14, 4, 0, 0, 0)).is_none());
        // Mass (36) is FO4's index 36; VampirePerks (159) is magic runtime row 9, found by its editor ID.
        assert_eq!(refs(&ctda(0, 14, 36, 0, 0, 0)), Some((14, vec![(12, 0x0002E0)])));
        assert_eq!(skyrim_actor_value_target(159), Some(Some((crate::world::SKYRIM_MAGIC_RUNTIME, 9))));
        assert_eq!(skyrim_runtime_actor_value_editor_id(crate::world::SKYRIM_MAGIC_RUNTIME, 9).as_deref(), Some("B21_SkyrimVampirePerks"));
        assert_eq!(skyrim_runtime_actor_value_editor_id(crate::world::SKYRIM_SKILL_RUNTIME, 146).as_deref(), Some("B21_SkyrimSpeechcraftPowerMod"));
        assert_eq!(skyrim_runtime_actor_value_editor_id(crate::world::SKYRIM_SKILL_RUNTIME, 100).as_deref(), Some("B21_SkyrimSmithingMod"));
        assert_eq!(skyrim_runtime_actor_value_editor_id("Fallout4.esm", 1), None);
        // GetPCIsSex / GetPCInFaction: FO4's actor function run on the player (any source run-on dropped).
        let player = |d: &[u8]| decode(&w, b"INFO", b"CTDA", Hand::SkyrimCtda, d).map(|(_, out)| (u16_at(&out.data, 8), u32_at(&out.data, 20), u32_at(&out.data, 24), out.refs.iter().map(|(o, k)| (*o, w.names.name(k.plugin).to_string(), k.local)).collect::<Vec<_>>()));
        assert_eq!(player(&ctda(0, 131, 1, 0, 0, 0)), Some((70, 2, 0x14, vec![(24, "Fallout4.esm".into(), 0x14)])));
        assert_eq!(player(&ctda(0, 132, 0x01_F259, 0, 2, 0x01_4C00)), Some((71, 2, 0x14, vec![(12, "Skyrim.esm".into(), 0x01_F259), (24, "Fallout4.esm".into(), 0x14)])));
        assert!(refs(&ctda(0, 434, 0, 0, 0, 0)).is_none());
        assert!(refs(&ctda(0, 579, 0x01_3E07, 0, 0, 0)).is_none());
        assert!(refs(&ctda(0, 613, 2, 0, 0, 0)).is_none());
    }

    #[test]
    fn skyrim_furniture_entry_type_and_attack_data_move_to_fo4_layouts() {
        let w = skyrim_world();
        let (_, out) = decode(&w, b"IDLE", b"CTDA", Hand::SkyrimCtda, &ctda(0, 614, 0x4_0000, 0, 0, 0)).unwrap();
        assert_eq!((u16_at(&out.data, 8), u32_at(&out.data, 12)), (439, 4));
        let (_, height) = decode(&w, b"IDLE", b"CTDA", Hand::SkyrimCtda, &ctda(0, 680, 0, 0, 0, 0)).unwrap();
        assert_eq!(u16_at(&height.data, 8), 680);
        {
            let w = skyrim_world();
            let words: [u32; 11] = [1, 2, 0x03_384A, 4, 5, 6, 0x3F00_0000, 0x09_14E8, 9, 10, 0x3F80_0000];
            let d: Vec<u8> = words.iter().flat_map(|v| v.to_le_bytes()).collect();
            let (_, out) = decode(&w, b"RACE", b"ATKD", Hand::SkyrimAtkd, &d).unwrap();
            let got: Vec<u32> = (0..11).map(|i| u32_at(&out.data, i * 4)).collect();
            assert_eq!(got, [1, 2, 0x03_384A, 4, 5, 6, 0x09_14E8, 9, 10, 0x3F80_0000, 0]);
            assert_eq!(out.refs.iter().map(|(o, k)| (*o, k.local)).collect::<Vec<_>>(), [(8, 0x03_384A), (24, 0x09_14E8)]);
        }
    }

    #[test]
    fn get_event_data_binds_its_form_parameter_on_every_condition_record() {
        let w = skyrim_world();
        let (_, out) = decode(&w, b"SMQN", b"CTDA", Hand::SkyrimCtda, &ctda(0, 576, 0x314B_0000, 0x01_7044, 0, 0)).unwrap();
        assert_eq!(out.refs.iter().map(|(o, k)| (*o, k.local)).collect::<Vec<_>>(), [(16, 0x01_7044)]);
        for rec in [b"COBJ", b"LSCR", b"SNDR", b"IDLE", b"MUST", b"FACT", b"SPEL", b"PERK"] {
            assert_eq!(crate::slots::named(rec, b"CTDA", "skyrimse"), Some(if rec == b"IDLE" { "hand:idle-ctda" } else { "hand:skyrim-ctda" }));
        }
    }

    #[test]
    fn skyrim_condition_renumbering_never_shadows_a_skyrim_row() {
        use super::super::skyrim_conditions::{lookup, SKYRIM_FO4_CONDITIONS};
        for &(skyrim, fo4, p1, p2) in SKYRIM_FO4_CONDITIONS {
            assert_eq!(lookup(skyrim), Some((fo4, p1, p2)));
            if skyrim != fo4 {
                assert!(SKYRIM_FO4_CONDITIONS.iter().all(|r| r.0 != fo4), "FO4 id {fo4} is also a Skyrim id");
            }
        }
    }
}

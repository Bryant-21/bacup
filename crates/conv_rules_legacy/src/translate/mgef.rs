//! FNV/FO3 `MGEF.DATA` (72 bytes) → the FO4 layout (152), in the serial pass: its embedded raw FormIDs move through the run's
//! mapper, actor-value indices become FO4 AVIF keys, and the four sound FormIDs become `SNDD` rows.

use conv_translate::driver::mapper::Mapper;
use conv_translate::driver::Cand;
use conv_translate::site::FormKey;
use conv_translate::world::World;

use super::fields::{edit, Entry};
use super::lane_a::{key, FO4_MASTER};
use super::named::{byte, fit, u16v, u32v, N, NULL};
use super::serial::{Diag, Normalized};
use super::Family;

pub const LEGACY_MGEF_DATA_LEN: usize = 72;
pub const FO4_MGEF_DATA_LEN: usize = 152;

const NORMAL_CASTING_SOUND_LEVEL: u32 = 1;
const SOURCE_SELF: u32 = 1 << 4;
const SOURCE_TOUCH: u32 = 1 << 5;
const SOURCE_TARGET: u32 = 1 << 6;

const SOUND_RELEASE: u32 = 3;
const SOUND_CONCENTRATION_CAST_LOOP: u32 = 4;
const SOUND_ON_HIT: u32 = 5;

const SOURCE_FLAG_MAP: &[(u32, u32)] = &[
    (1 << 0, 1 << 0),   // Hostile
    (1 << 1, 1 << 1),   // Recover
    (1 << 2, 1 << 2),   // Detrimental
    (1 << 7, 1 << 9),   // No Duration
    (1 << 8, 1 << 10),  // No Magnitude
    (1 << 9, 1 << 11),  // No Area
    (1 << 10, 1 << 12), // FX Persist
    (1 << 12, 1 << 14), // Gory Visuals
    (1 << 24, 1 << 26), // Painless
    (1 << 27, 1 << 27), // No Hit Effect
    (1 << 28, 1 << 28), // No Death Dispel
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Av {
    SourceNull,
    EditorId(&'static str),
    HardcodedRaw(u32),
    /// The legacy AVIF record itself (its FalloutNV.esm / Fallout3.esm object id), through the mapper.
    Source(u32),
    ExplicitNull,
    Unsupported,
}

use Av::{EditorId as E, ExplicitNull as X, HardcodedRaw as H, Source as S};

/// The first skill's actor-value index and its AVIF (`AVBarter`); the 14 skills are consecutive in both.
pub const FIRST_SKILL_INDEX: usize = 32;
pub const FIRST_SKILL_AVIF: u32 = 0x0004B0;
pub const SKILL_COUNT: usize = 14;

/// The legacy actor-value index → its FO4 target.
const ACTOR_VALUE_TARGETS: &[Av] = &[
    H(0xF400_02BC), // Aggression
    H(0xF400_02BD), // Confidence
    H(0xF400_02BE), // Energy
    X,              // Responsibility
    X,              // Mood
    E("Strength"),
    E("Perception"),
    E("Endurance"),
    E("Charisma"),
    E("Intelligence"),
    E("Agility"),
    E("Luck"),
    E("ActionPoints"),
    E("CarryWeight"),
    H(0xF400_02DD), // Critical Chance
    H(0xF400_02D7), // Heal Rate
    H(0xF400_02D4), // Health
    H(0xF400_02DE), // Melee Damage
    H(0xF400_02E3), // Damage Resistance
    H(0xF400_02E4), // Poison Resistance
    H(0xF400_02EA), // Rad Resistance
    H(0xF400_02DA), // Speed Multiplier
    H(0xF400_034F), // Fatigue
    H(0xF400_032C), // Karma
    H(0xF400_02C9), // XP
    H(0xF400_036C), // Perception Condition
    H(0xF400_036D), // Endurance Condition
    H(0xF400_036E), // Left Attack Condition
    H(0xF400_036F), // Right Attack Condition
    H(0xF400_0370), // Left Mobility Condition
    H(0xF400_0371), // Right Mobility Condition
    H(0xF400_0372), // Brain Condition
    // Skills: the projected legacy AVIFs, which B21_LegendsOfTheWasteland runs (not FO4's vestigial ones).
    S(0x0004B0), // Barter
    S(0x0004B1), // Big Guns
    S(0x0004B2), // Energy Weapons
    S(0x0004B3), // Explosives
    S(0x0004B4), // Lockpick
    S(0x0004B5), // Medicine
    S(0x0004B6), // Melee Weapons
    S(0x0004B7), // Repair
    S(0x0004B8), // Science
    S(0x0004B9), // Guns / Small Guns
    S(0x0004BA), // Sneak
    S(0x0004BB), // Speech
    S(0x0004BC), // Survival (AVThrowing); FO3 overrides this to NULL
    S(0x0004BD), // Unarmed
    X,              // Inventory Weight
    H(0xF400_02F2), // Paralysis
    H(0xF400_02F3), // Invisibility
    H(0xF400_02F3), // Chameleon
    H(0xF400_02F4), // Night Eye
    X,              // Turbo / Detect Life Range
    H(0xF400_02E5), // Fire Resistance
    H(0xF400_02F6), // Water Breathing
    H(0xF400_02E1), // Rad Level
    H(0xF400_02ED), // Bloody Mess
    H(0xF400_02DF), // Unarmed Damage
    H(0xF400_02C1), // Assistance
    H(0xF400_02E6), // Electric Resistance
    H(0xF400_02E7), // Frost Resistance
    H(0xF400_02EB), // Energy Resistance
    X,              // EMP Resistance
    H(0xF400_0301), // Variable01
    H(0xF400_0302), // Variable02
    H(0xF400_0303), // Variable03
    H(0xF400_0304), // Variable04
    H(0xF400_0305), // Variable05
    H(0xF400_0306), // Variable06
    H(0xF400_0307), // Variable07
    H(0xF400_0308), // Variable08
    H(0xF400_0309), // Variable09
    H(0xF400_030A), // Variable10
    H(0xF400_02F8), // Ignore Crippled Limbs; FO3 NULL
    H(0xF400_0868), // Dehydration
    H(0xF400_0855), // Hunger
    H(0xF400_0828), // Sleep Deprivation
    X,              // Damage Threshold
];

const TARGET_ONLY_REFERENCE_FIELDS: &[&str] = &[
    "projectile",
    "explosion",
    "casting_art",
    "hit_effect_art",
    "impact_data",
    "dual_casting_art",
    "enchant_art",
    "hit_visuals",
    "enchant_visuals",
    "equip_ability",
    "image_space_modifier",
    "perk_to_apply",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MgefReferenceOutcome {
    SourceNull,
    MappedRaw { source_raw: u32, target_raw: u32 },
    DeferredNull { source_raw: u32 },
    ResolvedTarget { source_value: i32, target: OldFk },
    PreservedHardcoded { source_value: i32, target_raw: u32 },
    ExplicitNull { source_value: i32 },
    UnsupportedValue { source_value: i32 },
    MissingTarget { source_value: i32, editor_id: &'static str },
    TargetOnlyNull,
    DroppedIncompatible { source_raw: u32 },
}

/// Debug prints the plugin name where the recorded run printed an interner index, which the gate maps to names.
#[derive(Clone, PartialEq, Eq)]
pub struct OldFk(pub FormKey, pub String);

impl OldFk {
    pub fn new(world: &World, key: FormKey) -> Self {
        OldFk(key, world.names.name(key.plugin).to_string())
    }
}

impl std::fmt::Debug for OldFk {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "FormKey {{ local: {}, plugin: Sym({}) }}", self.0.local, self.1)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefDecision {
    pub field: &'static str,
    pub outcome: MgefReferenceOutcome,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnumDecision {
    pub field: &'static str,
    pub source: u32,
    pub target: u32,
    pub used_default: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Report {
    pub converted_rows: usize,
    pub preserved_target_rows: usize,
    pub unsupported_rows: usize,
    pub references: Vec<RefDecision>,
    pub enums: Vec<EnumDecision>,
}

impl Report {
    fn targets(&self, world: &World) -> Vec<FormKey> {
        self.references
            .iter()
            .filter_map(|d| match d.outcome {
                MgefReferenceOutcome::ResolvedTarget { ref target, .. } => Some(target.0),
                MgefReferenceOutcome::PreservedHardcoded { target_raw, .. } => Some(key(world, FO4_MASTER, target_raw)),
                _ => None,
            })
            .collect()
    }

    fn diagnostics(&self, prefix: &str) -> Vec<Diag> {
        let mut out = vec![Diag::new(self.unsupported_rows != 0, format!("{prefix}:summary:converted={};preserved={};unsupported={}", self.converted_rows, self.preserved_target_rows, self.unsupported_rows))];
        out.extend(self.references.iter().map(|d| {
            let warning = matches!(d.outcome, MgefReferenceOutcome::DeferredNull { .. } | MgefReferenceOutcome::UnsupportedValue { .. } | MgefReferenceOutcome::MissingTarget { .. });
            Diag::new(warning, format!("{prefix}:reference:{}:{:?}", d.field, d.outcome))
        }));
        out.extend(self.enums.iter().map(|d| Diag::new(d.used_default, format!("{prefix}:enum:{}:source={};target={};default={}", d.field, d.source, d.target, d.used_default))));
        out
    }
}

pub fn normalize(world: &World, mapper: &mut Mapper, c: &mut Cand, family: Family, prefix: &str) -> Normalized {
    let mut report = Report::default();
    let mut sound_rows = Vec::new();
    edit(c, |entries| {
        for e in entries.iter_mut().filter(|e| e.is(b"DATA")) {
            let source = match e.raw() {
                Some(b) if b.len() == FO4_MGEF_DATA_LEN => {
                    report.preserved_target_rows += 1;
                    continue;
                }
                Some(b) if b.len() == LEGACY_MGEF_DATA_LEN => b.to_vec(),
                _ => {
                    report.unsupported_rows += 1;
                    continue;
                }
            };
            *e = convert(world, &source, family, mapper, &mut report, &mut sound_rows);
            report.converted_rows += 1;
        }
        if report.converted_rows != 0 {
            entries.retain(|e| !e.is(b"SNDD"));
            if !sound_rows.is_empty() {
                let at = entries.iter().rposition(|e| e.is(b"DATA")).map_or(entries.len(), |i| i + 1);
                entries.insert(at, Entry::bytes(b"SNDD", &sound_rows));
            }
        }
    });
    Normalized { targets: report.targets(world), diagnostics: report.diagnostics(prefix), drop: false }
}

fn convert(world: &World, s: &[u8], family: Family, mapper: &Mapper, report: &mut Report, sound_rows: &mut Vec<u8>) -> Entry {
    let source_flags = u32_at(s, 0);
    let target_flags = SOURCE_FLAG_MAP.iter().fold(0, |t, (from, to)| if source_flags & from != 0 { t | to } else { t });
    let delivery_bits = source_flags & (SOURCE_SELF | SOURCE_TOUCH | SOURCE_TARGET);
    let delivery = if source_flags & SOURCE_TARGET != 0 {
        3
    } else if source_flags & SOURCE_TOUCH != 0 {
        1
    } else {
        0
    };
    let source_archetype = u32_at(s, 64);
    let target_archetype = translate_archetype(source_archetype);
    report.enums.extend([
        EnumDecision { field: "flags", source: source_flags, target: target_flags, used_default: false },
        EnumDecision { field: "delivery", source: delivery_bits, target: delivery, used_default: delivery_bits == 0 },
        EnumDecision { field: "archetype", source: source_archetype, target: target_archetype, used_default: !archetype_has_target(source_archetype) },
    ]);

    let assoc_item = {
        let raw = u32_at(s, 8);
        if raw == 0 || matches!(source_archetype, 18 | 19) {
            mapped_raw("assoc_item", raw, mapper, report)
        } else {
            report.references.push(RefDecision { field: "assoc_item", outcome: MgefReferenceOutcome::DroppedIncompatible { source_raw: raw } });
            NULL
        }
    };
    let resist_value = actor_value(world, mapper, "resist_value", i32_at(s, 16), family, report);
    let casting_light = mapped_raw("casting_light", u32_at(s, 24), mapper, report);
    let hit_shader = mapped_raw("hit_shader", u32_at(s, 32), mapper, report);
    let enchant_shader = mapped_raw("enchant_shader", u32_at(s, 36), mapper, report);
    let actor_value_0 = actor_value(world, mapper, "actor_value", i32_at(s, 68), family, report);
    let outcome = report.references.last().map_or(MgefReferenceOutcome::SourceNull, |d| d.outcome.clone());
    report.references.push(RefDecision { field: "actor_value_1", outcome });
    for (field, off, sound_type) in [("effect_sound", 40, SOUND_CONCENTRATION_CAST_LOOP), ("bolt_sound", 44, SOUND_RELEASE), ("hit_sound", 48, SOUND_ON_HIT), ("area_sound", 52, SOUND_CONCENTRATION_CAST_LOOP)] {
        let raw = u32_at(s, off);
        if let N::Bytes(b) = mapped_raw(field, raw, mapper, report)
            && raw != 0
            && b.len() == 4
            && b.iter().any(|x| *x != 0)
        {
            sound_rows.extend_from_slice(&sound_type.to_le_bytes());
            sound_rows.extend_from_slice(&b);
        }
    }
    for &field in TARGET_ONLY_REFERENCE_FIELDS {
        report.references.push(RefDecision { field, outcome: MgefReferenceOutcome::TargetOnlyNull });
    }
    let f = |x: f32| N::Float(x);
    let row: Vec<(&str, N)> = vec![
        ("flags", u32v(target_flags)),
        ("base_cost", f(finite_or_zero(f32_at(s, 4)))),
        ("assoc_item", assoc_item),
        ("associated_skill", NULL),
        ("resist_value", resist_value),
        ("counter_effect_count", u16v(u16_at(s, 20))),
        ("unknown_u8_9", byte(0)),
        ("unknown_u8_10", byte(0)),
        ("casting_light", casting_light),
        ("taper_weight", f(0.0)),
        ("hit_shader", hit_shader),
        ("enchant_shader", enchant_shader),
        ("minimum_skill_level", u32v(0)),
        ("spellmaking_area", u32v(0)),
        ("spellmaking_casting_time", f(0.0)),
        ("taper_curve", f(0.0)),
        ("taper_duration", f(0.0)),
        ("second_av_weight", f(0.0)),
        ("archetype", u32v(target_archetype)),
        ("actor_value", actor_value_0.clone()),
        ("projectile", NULL),
        ("explosion", NULL),
        ("casting_type", u32v(0)),
        ("delivery", u32v(delivery)),
        ("actor_value_1", actor_value_0),
        ("casting_art", NULL),
        ("hit_effect_art", NULL),
        ("impact_data", NULL),
        ("skill_usage_multiplier", f(0.0)),
        ("dual_casting_art", NULL),
        ("dual_casting_scale", f(1.0)),
        ("enchant_art", NULL),
        ("hit_visuals", NULL),
        ("enchant_visuals", NULL),
        ("equip_ability", NULL),
        ("image_space_modifier", NULL),
        ("perk_to_apply", NULL),
        ("casting_sound_level", u32v(NORMAL_CASTING_SOUND_LEVEL)),
        ("script_effect_ai_score", f(0.0)),
        ("script_effect_ai_delay_time", f(0.0)),
    ];
    fit(world, b"MGEF", b"DATA", &row)
}

/// A source raw FormID through the mapper (its target raw bytes), else a null reference.
pub fn mapped_raw(field: &'static str, source_raw: u32, mapper: &Mapper, report: &mut Report) -> N {
    if source_raw == 0 {
        report.references.push(RefDecision { field, outcome: MgefReferenceOutcome::SourceNull });
        return NULL;
    }
    let mut bytes = source_raw.to_le_bytes();
    if mapper.rewrite_raw_formid_at(&mut bytes, 0).is_none() {
        report.references.push(RefDecision { field, outcome: MgefReferenceOutcome::DeferredNull { source_raw } });
        return NULL;
    }
    report.references.push(RefDecision { field, outcome: MgefReferenceOutcome::MappedRaw { source_raw, target_raw: u32::from_le_bytes(bytes) } });
    N::Bytes(bytes.to_vec())
}

fn actor_value(world: &World, mapper: &Mapper, field: &'static str, source_value: i32, family: Family, report: &mut Report) -> N {
    let (value, outcome) = match actor_value_target(family, source_value) {
        Av::SourceNull => (NULL, MgefReferenceOutcome::SourceNull),
        Av::ExplicitNull => (NULL, MgefReferenceOutcome::ExplicitNull { source_value }),
        Av::Unsupported => (NULL, MgefReferenceOutcome::UnsupportedValue { source_value }),
        Av::EditorId(editor_id) => match mapper.state.eids.find(editor_id, b"AVIF") {
            Some(target) => (N::Fk(target), MgefReferenceOutcome::ResolvedTarget { source_value, target: OldFk::new(world, target) }),
            None => (NULL, MgefReferenceOutcome::MissingTarget { source_value, editor_id }),
        },
        // The xEdit prototype's F4 tag is not a runtime master index.
        Av::HardcodedRaw(raw) => (N::Fk(key(world, FO4_MASTER, raw & 0x00FF_FFFF)), MgefReferenceOutcome::PreservedHardcoded { source_value, target_raw: raw & 0x00FF_FFFF }),
        Av::Source(local) => match world.source_key(local).and_then(|source| mapper.lookup(source)) {
            Some(target) => (N::Fk(target), MgefReferenceOutcome::ResolvedTarget { source_value, target: OldFk::new(world, target) }),
            None => (NULL, MgefReferenceOutcome::DeferredNull { source_raw: local }),
        },
    };
    report.references.push(RefDecision { field, outcome });
    value
}

pub(crate) fn actor_value_target(family: Family, source_value: i32) -> Av {
    if source_value == -1 {
        return Av::SourceNull;
    }
    let Ok(index) = usize::try_from(source_value) else { return Av::Unsupported };
    if family == Family::Fo3 && (index == 44 || index >= 72) {
        return if index <= 72 { Av::ExplicitNull } else { Av::Unsupported };
    }
    ACTOR_VALUE_TARGETS.get(index).copied().unwrap_or(Av::Unsupported)
}

fn translate_archetype(source: u32) -> u32 {
    match source {
        0..=3 => source,
        11 => 11,
        12 => 49,
        13 => 12,
        16 => 15,
        17 => 16,
        18 => 17,
        19 => 18,
        24 => 21,
        30 => 27,
        31 => 28,
        32 => 29,
        33 => 30,
        _ => 0,
    }
}

fn archetype_has_target(source: u32) -> bool {
    matches!(source, 0..=3 | 11 | 12 | 13 | 16 | 17 | 18 | 19 | 24 | 30 | 31 | 32 | 33)
}

pub fn finite_or_zero(v: f32) -> f32 {
    if v.is_finite() { v } else { 0.0 }
}

pub fn u16_at(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes(b[o..o + 2].try_into().unwrap())
}

pub fn u32_at(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}

pub fn i32_at(b: &[u8], o: usize) -> i32 {
    i32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}

pub fn f32_at(b: &[u8], o: usize) -> f32 {
    f32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}

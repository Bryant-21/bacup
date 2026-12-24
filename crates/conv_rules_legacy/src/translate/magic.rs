//! FNV/FO3 ALCH/ENCH/SPEL effects, their conditions and the `ENIT`/`SPIT` rows → FO4, in the serial pass. Effect rows are
//! rebuilt atomically: a rejected base effect drops its whole `EFID`/`EFIT`/`CTDA` group, a rejected condition its own
//! `CIS1`/`CIS2` rows.

use conv_translate::driver::mapper::Mapper;
use conv_translate::driver::Cand;
use conv_translate::site::FormKey;
use conv_translate::world::World;

use super::conditions::{normalize_condition, ConditionReferenceOutcome};
use super::fields::{take, put, Entry, V};
use super::lane_a::eid;
use super::mgef::{u32_at, OldFk};
use super::serial::{Diag, Normalized};
use super::Family;

pub const LEGACY_EFIT_LEN: usize = 20;
pub const FO4_EFIT_LEN: usize = 12;
pub const LEGACY_ALCH_ENIT_LEN: usize = 20;
pub const FO4_ALCH_ENIT_LEN: usize = 20;
pub const LEGACY_ENCH_ENIT_LEN: usize = 16;
pub const FO4_ENCH_ENIT_LEN: usize = 36;
pub const LEGACY_SPEL_SPIT_LEN: usize = 16;
pub const FO4_SPEL_SPIT_LEN: usize = 36;

const FO4_ALCH_MEDICINE_FLAG: u32 = 1 << 16;
const FO4_SPEL_PC_START_FLAG: u32 = 1 << 17;
const FO4_SPEL_IGNORE_LOS_FLAG: u32 = 1 << 19;
const FO4_SPEL_NO_ABSORB_REFLECT_FLAG: u32 = 1 << 21;
const FO4_ENCHANTMENT_TYPE: u32 = 6;
pub const FO4_CAST_FIRE_AND_FORGET: u32 = 1;
pub const FO4_TARGET_TOUCH: u32 = 1;
const FNV_RESTORE_ALL_LIMBS_MGEF: u32 = 0x0CB05D;
const FNV_DOCTOR_LIMB_RESTORATION_SPEL: u32 = 0x172091;
const FNV_DOCTOR_LIMB_RESTORATION_EDID: &str = "DoctorLimbRestoration";
const FNV_SOURCE_PLUGIN: &str = "FalloutNV.esm";
const FO4_RESTORE_CONDITION_EFFECTS: &[u32] = &[0x05C529, 0x05C52C, 0x05C52D, 0x05C52A, 0x05C52B, 0x05C52E];
const FO4_RESTORE_CONDITION_MAGNITUDE: f32 = 100.0;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MagicReferenceOutcome {
    SourceNull,
    MappedRaw { source_raw: u32, target_raw: u32 },
    MappedTyped { source: OldFk, target: OldFk },
    UnmappedRaw { source_raw: u32 },
    UnmappedTyped { source: OldFk },
    UnsupportedValue,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefDecision {
    pub effect_index: Option<usize>,
    pub field: &'static str,
    pub outcome: MagicReferenceOutcome,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnumDecision {
    pub field: &'static str,
    pub source: u32,
    pub target: u32,
    pub dropped_bits: u32,
    pub used_default: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Report {
    pub converted_effects: usize,
    pub preserved_target_effects: usize,
    pub dropped_effects: usize,
    pub converted_conditions: usize,
    pub preserved_target_conditions: usize,
    pub dropped_conditions: usize,
    pub orphan_condition_strings_dropped: usize,
    pub converted_metadata_rows: usize,
    pub preserved_target_metadata_rows: usize,
    pub dropped_metadata_rows: usize,
    pub references: Vec<RefDecision>,
    pub enums: Vec<EnumDecision>,
}

impl Report {
    fn diagnostics(&self, prefix: &str) -> Vec<Diag> {
        let mut out = vec![Diag::new(
            self.dropped_effects != 0 || self.dropped_conditions != 0 || self.dropped_metadata_rows != 0,
            format!(
                "{prefix}:summary:effects={}/{}/{};conditions={}/{}/{};metadata={}/{}/{};orphan_strings={}",
                self.converted_effects,
                self.preserved_target_effects,
                self.dropped_effects,
                self.converted_conditions,
                self.preserved_target_conditions,
                self.dropped_conditions,
                self.converted_metadata_rows,
                self.preserved_target_metadata_rows,
                self.dropped_metadata_rows,
                self.orphan_condition_strings_dropped
            ),
        )];
        out.extend(self.references.iter().map(|d| {
            let warning = matches!(d.outcome, MagicReferenceOutcome::UnmappedRaw { .. } | MagicReferenceOutcome::UnmappedTyped { .. } | MagicReferenceOutcome::UnsupportedValue);
            Diag::new(warning, format!("{prefix}:reference:effect={:?}:{}:{:?}", d.effect_index, d.field, d.outcome))
        }));
        out.extend(self.enums.iter().map(|d| {
            Diag::new(d.used_default || d.dropped_bits != 0, format!("{prefix}:enum:{}:source={};target={};dropped_bits={:#X};default={}", d.field, d.source, d.target, d.dropped_bits, d.used_default))
        }));
        out
    }

    fn targets(&self) -> Vec<FormKey> {
        self.references.iter().filter_map(|d| if let MagicReferenceOutcome::MappedTyped { target, .. } = &d.outcome { Some(target.0) } else { None }).collect()
    }

    fn reference(&mut self, effect_index: Option<usize>, field: &'static str, outcome: MagicReferenceOutcome) {
        self.references.push(RefDecision { effect_index, field, outcome });
    }
}

struct Cx<'a, 'm> {
    world: &'a World,
    mapper: &'a Mapper<'m>,
    family: Family,
    /// Delivery of a spell some creature applies on hit ([`super::hit_effects`]).
    hit_delivery: Option<u32>,
    report: Report,
}

pub fn normalize(world: &World, mapper: &mut Mapper, c: &mut Cand, family: Family, prefix: &str) -> Normalized {
    let record_sig = c.rec.sig;
    let restore_limbs_spell = family == Family::Fnv
        && record_sig == *b"SPEL"
        && c.source.local == FNV_DOCTOR_LIMB_RESTORATION_SPEL
        && world.names.name(c.source.plugin).eq_ignore_ascii_case(FNV_SOURCE_PLUGIN)
        && eid(c).as_deref() == Some(FNV_DOCTOR_LIMB_RESTORATION_EDID);
    let mut cx = Cx { world, mapper, family, hit_delivery: super::hit_effects::delivery(world, c.source), report: Report::default() };
    let input = take(c);
    let mut output = Vec::with_capacity(input.len());
    let mut index = 0;
    let mut effect_index = 0;
    while index < input.len() {
        let e = &input[index];
        if e.is(b"EFID") {
            let end = input[index + 1..].iter().position(|x| x.is(b"EFID")).map_or(input.len(), |o| index + 1 + o);
            cx.effect_group(&input[index..end], effect_index, restore_limbs_spell, &mut output);
            effect_index += 1;
            index = end;
            continue;
        }
        if e.is(b"EFIT") || e.is(b"CTDA") {
            if e.is(b"CTDA") {
                cx.report.dropped_conditions += 1;
            }
            index += 1;
            continue;
        }
        if e.is(b"CIS1") || e.is(b"CIS2") {
            cx.report.orphan_condition_strings_dropped += 1;
            index += 1;
            continue;
        }
        if let Some(row) = cx.metadata_row(e, &record_sig) {
            output.push(row);
        }
        index += 1;
    }
    put(c, output);
    Normalized { targets: cx.report.targets(), diagnostics: cx.report.diagnostics(prefix), drop: false }
}

impl Cx<'_, '_> {
    fn effect_group(&mut self, group: &[Entry], effect_index: usize, restore_limbs_spell: bool, output: &mut Vec<Entry>) {
        let efits: Vec<usize> = group.iter().enumerate().filter(|(_, e)| e.is(b"EFIT")).map(|(i, _)| i).collect();
        if efits != [1] {
            self.drop_group(group, output);
            return;
        }
        if restore_limbs_spell && source_local(&group[0]) == Some(FNV_RESTORE_ALL_LIMBS_MGEF) {
            if group.len() != 2 {
                self.drop_group(group, output);
                return;
            }
            for &effect in FO4_RESTORE_CONDITION_EFFECTS {
                output.push(Entry::bytes(b"EFID", &effect.to_le_bytes()));
                let mut efit = vec![0; FO4_EFIT_LEN];
                efit[0..4].copy_from_slice(&FO4_RESTORE_CONDITION_MAGNITUDE.to_le_bytes());
                output.push(Entry::bytes(b"EFIT", &efit));
                self.report.reference(Some(effect_index), "restore_all_limbs_effect", MagicReferenceOutcome::MappedRaw { source_raw: FNV_RESTORE_ALL_LIMBS_MGEF, target_raw: effect });
            }
            self.report.enums.push(EnumDecision { field: "restore_all_limbs_effect_count", source: 1, target: FO4_RESTORE_CONDITION_EFFECTS.len() as u32, dropped_bits: 0, used_default: false });
            self.report.converted_effects += FO4_RESTORE_CONDITION_EFFECTS.len();
            return;
        }
        let (efid, efit) = match group[1].raw().map(<[u8]>::len) {
            Some(FO4_EFIT_LEN) => {
                self.report.preserved_target_effects += 1;
                (group[0].clone(), group[1].clone())
            }
            Some(LEGACY_EFIT_LEN) => {
                let Some(efid) = self.remap_reference(&group[0], Some(effect_index), "base_effect") else {
                    self.drop_group(group, output);
                    return;
                };
                let b = &group[1].data;
                let mut efit = Vec::with_capacity(FO4_EFIT_LEN);
                efit.extend_from_slice(&(u32_at(b, 0) as f32).to_le_bytes());
                efit.extend_from_slice(&b[4..12]);
                self.report.converted_effects += 1;
                (efid, Entry::bytes(b"EFIT", &efit))
            }
            _ => {
                self.drop_group(group, output);
                return;
            }
        };
        output.push(efid);
        output.push(efit);
        self.condition_payload(&group[2..], effect_index, output);
    }

    fn drop_group(&mut self, group: &[Entry], output: &mut Vec<Entry>) {
        self.report.dropped_effects += 1;
        for e in group {
            match &e.sig {
                b"CTDA" => self.report.dropped_conditions += 1,
                b"CIS1" | b"CIS2" => self.report.orphan_condition_strings_dropped += 1,
                b"EFID" | b"EFIT" => {}
                _ => output.push(e.clone()),
            }
        }
    }

    fn condition_payload(&mut self, fields: &[Entry], effect_index: usize, output: &mut Vec<Entry>) {
        let is_cis = |e: &Entry| e.is(b"CIS1") || e.is(b"CIS2");
        let mut index = 0;
        while index < fields.len() {
            if !fields[index].is(b"CTDA") {
                if is_cis(&fields[index]) {
                    self.report.orphan_condition_strings_dropped += 1;
                } else {
                    output.push(fields[index].clone());
                }
                index += 1;
                continue;
            }
            let end = fields[index + 1..].iter().position(|e| !is_cis(e)).map_or(fields.len(), |o| index + 1 + o);
            match self.condition_row(&fields[index], effect_index) {
                Some(row) => {
                    output.push(row);
                    output.extend_from_slice(&fields[index + 1..end]);
                }
                None => {
                    self.report.dropped_conditions += 1;
                    self.report.orphan_condition_strings_dropped += end - index - 1;
                }
            }
            index = end;
        }
    }

    fn condition_row(&mut self, e: &Entry, effect_index: usize) -> Option<Entry> {
        let bytes = e.raw()?;
        match bytes.len() {
            super::conditions::FO4_CTDA_LEN => {
                self.report.preserved_target_conditions += 1;
                Some(e.clone())
            }
            super::conditions::LEGACY_CTDA_LEN => {
                let (target, cr) = normalize_condition(Some(bytes), self.family, self.mapper).ok()?;
                if cr.converted {
                    self.report.converted_conditions += 1;
                }
                for d in cr.references {
                    let outcome = match d.outcome {
                        ConditionReferenceOutcome::SourceNull => MagicReferenceOutcome::SourceNull,
                        ConditionReferenceOutcome::MappedRaw { source_raw, target_raw } => MagicReferenceOutcome::MappedRaw { source_raw, target_raw },
                    };
                    self.report.reference(Some(effect_index), d.field, outcome);
                }
                if let (Some(source), Some(target)) = (cr.source_function, cr.target_function) {
                    self.report.enums.push(EnumDecision { field: "condition_function", source: u32::from(source), target: u32::from(target), dropped_bits: 0, used_default: false });
                }
                Some(Entry::bytes(b"CTDA", &target))
            }
            _ => None,
        }
    }

    fn metadata_row(&mut self, e: &Entry, record_sig: &[u8; 4]) -> Option<Entry> {
        let expected = match record_sig {
            b"ALCH" | b"ENCH" => b"ENIT",
            b"SPEL" => b"SPIT",
            _ => return Some(e.clone()),
        };
        if e.sig != *expected {
            return Some(e.clone());
        }
        let row = match record_sig {
            b"ALCH" => self.alch_enit(e),
            b"ENCH" => self.ench_enit(e),
            _ => self.spel_spit(e),
        };
        if row.is_none() {
            self.report.dropped_metadata_rows += 1;
        }
        row
    }

    fn alch_enit(&mut self, e: &Entry) -> Option<Entry> {
        let b = e.raw().filter(|b| b.len() == LEGACY_ALCH_ENIT_LEN)?;
        let source_flags = u32::from(b[4]);
        let target_flags = fo4_alch_flags(self.family, source_flags);
        self.report.enums.push(EnumDecision { field: "alch_flags", source: source_flags, target: target_flags, dropped_bits: source_flags & !0x07, used_default: false });
        let mut target = vec![0_u8; FO4_ALCH_ENIT_LEN];
        target[0..4].copy_from_slice(&b[0..4]);
        target[4..8].copy_from_slice(&target_flags.to_le_bytes());
        target[8..20].copy_from_slice(&b[8..20]);
        self.null_unmapped_raw_at(&mut target, 8, "alch_addiction");
        self.null_unmapped_raw_at(&mut target, 16, "alch_sound_consume");
        self.report.converted_metadata_rows += 1;
        Some(Entry::bytes(b"ENIT", &target))
    }

    fn ench_enit(&mut self, e: &Entry) -> Option<Entry> {
        let b = e.raw()?;
        if b.len() == FO4_ENCH_ENIT_LEN {
            self.report.preserved_target_metadata_rows += 1;
            return Some(e.clone());
        }
        if b.len() != LEGACY_ENCH_ENIT_LEN {
            return None;
        }
        let (source_type, source_flags) = (u32_at(b, 0), u32::from(b[12]));
        let target_flags = source_flags & 1;
        let (target, enchant_type) = fo4_ench_enit(source_type, target_flags);
        let used_default = !matches!(source_type, 2 | 3);
        self.report.enums.extend([
            EnumDecision { field: "ench_flags", source: source_flags, target: target_flags, dropped_bits: source_flags & !1, used_default: false },
            EnumDecision { field: "ench_type", source: source_type, target: enchant_type, dropped_bits: 0, used_default },
        ]);
        self.report.converted_metadata_rows += 1;
        Some(Entry::bytes(b"ENIT", &target))
    }

    fn spel_spit(&mut self, e: &Entry) -> Option<Entry> {
        let b = e.raw()?;
        if b.len() == FO4_SPEL_SPIT_LEN {
            self.report.preserved_target_metadata_rows += 1;
            return Some(e.clone());
        }
        if b.len() != LEGACY_SPEL_SPIT_LEN {
            return None;
        }
        let (source_type, source_cost, source_flags) = (u32_at(b, 0), u32_at(b, 4), u32::from(b[12]));
        let (target_type, used_default) = if source_type <= 10 { (source_type, false) } else { (0, true) };
        let target_flags = fo4_spel_flags(source_flags);
        self.report.enums.extend([
            EnumDecision { field: "spel_type", source: source_type, target: target_type, dropped_bits: 0, used_default },
            EnumDecision { field: "spel_flags", source: source_flags, target: target_flags, dropped_bits: source_flags & !0x55, used_default: false },
        ]);
        self.report.converted_metadata_rows += 1;
        let mut target = vec![0_u8; FO4_SPEL_SPIT_LEN];
        target[0..4].copy_from_slice(&source_cost.to_le_bytes());
        target[4..8].copy_from_slice(&target_flags.to_le_bytes());
        target[8..12].copy_from_slice(&target_type.to_le_bytes());
        if let Some(delivery) = self.hit_delivery {
            target[16..20].copy_from_slice(&FO4_CAST_FIRE_AND_FORGET.to_le_bytes());
            target[20..24].copy_from_slice(&delivery.to_le_bytes());
        }
        Some(Entry::bytes(b"SPIT", &target))
    }

    fn remap_reference(&mut self, e: &Entry, effect_index: Option<usize>, field: &'static str) -> Option<Entry> {
        match e.v() {
            V::Fk(source) if source.local == 0 => {
                self.report.reference(effect_index, field, MagicReferenceOutcome::SourceNull);
                None
            }
            V::Fk(source) => match self.mapper.lookup(source) {
                Some(target) => {
                    self.report.reference(effect_index, field, MagicReferenceOutcome::MappedTyped { source: OldFk::new(self.world, source), target: OldFk::new(self.world, target) });
                    Some(Entry::fk(&e.sig, target))
                }
                None => {
                    self.report.reference(effect_index, field, MagicReferenceOutcome::UnmappedTyped { source: OldFk::new(self.world, source) });
                    None
                }
            },
            V::Bytes(b) if b.len() == 4 => {
                let source_raw = u32_at(b, 0);
                if source_raw == 0 {
                    self.report.reference(effect_index, field, MagicReferenceOutcome::SourceNull);
                    return None;
                }
                let mut target = b.to_vec();
                match self.mapper.rewrite_raw_formid_at(&mut target, 0) {
                    Some(_) => {
                        self.report.reference(effect_index, field, MagicReferenceOutcome::MappedRaw { source_raw, target_raw: u32_at(&target, 0) });
                        Some(Entry::bytes(&e.sig, &target))
                    }
                    None => {
                        self.report.reference(effect_index, field, MagicReferenceOutcome::UnmappedRaw { source_raw });
                        None
                    }
                }
            }
            _ => {
                self.report.reference(effect_index, field, MagicReferenceOutcome::UnsupportedValue);
                None
            }
        }
    }

    fn null_unmapped_raw_at(&mut self, bytes: &mut [u8], off: usize, field: &'static str) {
        let source_raw = u32_at(bytes, off);
        if source_raw == 0 {
            self.report.reference(None, field, MagicReferenceOutcome::SourceNull);
            return;
        }
        match self.mapper.rewrite_raw_formid_at(bytes, off) {
            Some(_) => self.report.reference(None, field, MagicReferenceOutcome::MappedRaw { source_raw, target_raw: u32_at(bytes, off) }),
            None => {
                self.report.reference(None, field, MagicReferenceOutcome::UnmappedRaw { source_raw });
                bytes[off..off + 4].fill(0);
            }
        }
    }
}

/// ALCH `ENIT` flags: No Auto-Calc, Food Item, Medicine. FNV never auto-calculates an ingestible's value (xEdit
/// "No Auto-Calc (Unused)"; 9 FalloutNV.esm ALCH lack the bit) while FO4's `MagicItem::GetCost` sums the effect costs
/// unless No Auto-Calc is set, so a FNV ALCH always gets it. FO3 (xEdit "No Auto-Calc", set on all 71) keeps its own.
fn fo4_alch_flags(family: Family, source_flags: u32) -> u32 {
    let no_auto_calc = u32::from(family == Family::Fnv);
    (source_flags & 0x03) | no_auto_calc | (u32::from(source_flags & 0x04 != 0) * FO4_ALCH_MEDICINE_FLAG)
}

/// SPEL `SPIT` flags. 0x20 Script Effect Always Applies has no FO4 bit: FO4's Ignore Resistance (1 << 20) skips the
/// resistance and absorb checks (`MagicItem::ShouldAdjustEffects`, `MagicTarget::AddTarget`) the source spell went
/// through (e.g. FNV NVCCCritterRadiationActorEffect, PoisonGreaseRadscorpionSpell).
fn fo4_spel_flags(source_flags: u32) -> u32 {
    [(0x04, FO4_SPEL_PC_START_FLAG), (0x10, FO4_SPEL_IGNORE_LOS_FLAG), (0x40, FO4_SPEL_NO_ABSORB_REFLECT_FLAG)]
        .iter()
        .filter(|(bit, _)| source_flags & bit != 0)
        .fold(source_flags & 0x01, |flags, (_, to)| flags | to)
}

/// Vanilla FO4 has no staff enchantments (217 of 217 are `Enchantment`); weapon ones strike a touched
/// target (`Fire and Forget`/`Touch`) and armour ones are constant on the wearer.
fn fo4_ench_enit(source_type: u32, flags: u32) -> (Vec<u8>, u32) {
    let mut target = vec![0_u8; FO4_ENCH_ENIT_LEN];
    target[4..8].copy_from_slice(&flags.to_le_bytes());
    if source_type == 2 {
        target[8..12].copy_from_slice(&FO4_CAST_FIRE_AND_FORGET.to_le_bytes());
        target[16..20].copy_from_slice(&FO4_TARGET_TOUCH.to_le_bytes());
    }
    target[20..24].copy_from_slice(&FO4_ENCHANTMENT_TYPE.to_le_bytes());
    (target, FO4_ENCHANTMENT_TYPE)
}

fn source_local(e: &Entry) -> Option<u32> {
    match e.v() {
        V::Bytes(b) if b.len() == 4 => Some(u32_at(b, 0) & 0x00FF_FFFF),
        V::Fk(k) => Some(k.local),
        V::Uint(v) => u32::try_from(v).ok().map(|v| v & 0x00FF_FFFF),
        V::Int(v) => u32::try_from(v).ok().map(|v| v & 0x00FF_FFFF),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn apparel_enchantments_are_enchantment_not_staff_and_weapon_ones_fire_on_touch() {
        // FNV ENIT: type (2 weapon, 3 apparel), charge, cost, flags; vanilla armour: ConstantEffect/Self/Enchantment.
        let (armour, ty) = fo4_ench_enit(3, 0);
        assert_eq!((ty, u32_at(&armour, 8), u32_at(&armour, 16), u32_at(&armour, 20)), (6, 0, 0, 6));
        let (weapon, ty) = fo4_ench_enit(2, 1);
        assert_eq!((ty, u32_at(&weapon, 4), u32_at(&weapon, 8), u32_at(&weapon, 16), u32_at(&weapon, 20)), (6, 1, 1, 1, 6));
        assert_eq!(armour.len(), FO4_ENCH_ENIT_LEN);
    }

    #[test]
    fn fnv_ingestibles_keep_their_value_and_script_effect_always_applies_is_not_ignore_resistance() {
        assert_eq!(fo4_alch_flags(Family::Fnv, 0), 1);
        assert_eq!(fo4_alch_flags(Family::Fnv, 0x05), 1 | FO4_ALCH_MEDICINE_FLAG);
        assert_eq!(fo4_alch_flags(Family::Fo3, 0x02), 0x02);
        assert_eq!(fo4_spel_flags(0x10 | 0x20 | 0x40), FO4_SPEL_IGNORE_LOS_FLAG | FO4_SPEL_NO_ABSORB_REFLECT_FLAG);
        assert_eq!(fo4_spel_flags(0x01 | 0x04), 0x01 | FO4_SPEL_PC_START_FLAG);
    }
}

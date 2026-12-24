//! Starfield data whose embedded raw FormIDs must resolve through the mapper, so it runs after allocation
//! (`on_allocate`). The hook-built named structs are laid out on the FO4 definition here (`Kind::Fitted`). Weapons are
//! in `super::weapons`.

use conv_rules_fo76::translate::fields::{edit, Entry};
use std::borrow::Cow;

use conv_translate::default::hand::{Field, Leaf};
use conv_translate::default::value::{fit_named, Value};
use conv_translate::default::Kind;
use conv_translate::driver::mapper::Mapper;
use conv_translate::driver::Cand;
use conv_translate::world::{Outcome, World};

use super::armor;
use super::util::{f32_at, finite_or_zero, u32_at, warning, STARFIELD_METERS_TO_FO4_UNITS};

/// Reference outcomes of the Starfield normalisers; `Debug` renders the diagnostic text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RefOutcome {
    SourceNull,
    MappedRaw { source_raw: u32, target_raw: u32 },
    DeferredNull { source_raw: u32 },
    DroppedIncompatible { source_raw: u32 },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefDecision {
    pub field: &'static str,
    pub outcome: RefOutcome,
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
    /// Diagnostics as `(warning, message)`.
    pub fn diagnostics(&self, sig: &[u8; 4], local: u32) -> Vec<(bool, String)> {
        let prefix = format!("legacy_serial:{}:{local:06X}", String::from_utf8_lossy(sig));
        let mut out = vec![(self.unsupported_rows != 0, format!("{prefix}:summary:converted={};preserved={};unsupported={}", self.converted_rows, self.preserved_target_rows, self.unsupported_rows))];
        out.extend(self.references.iter().map(|d| (matches!(d.outcome, RefOutcome::DeferredNull { .. }), format!("{prefix}:reference:{}:{:?}", d.field, d.outcome))));
        out.extend(self.enums.iter().map(|d| (d.used_default, format!("{prefix}:enum:{}:source={};target={};default={}", d.field, d.source, d.target, d.used_default))));
        out
    }
}

/// A source raw FormID through the mapper, else a null reference. Only a mapped (preallocated) record or a
/// target-master record counts: the mapper's preserved-id fallback would point at records of excluded signatures (PROJ,
/// PERK) the output never holds.
fn mapped(field: &'static str, source_raw: u32, mapper: &Mapper, report: &mut Report) -> Named {
    if source_raw == 0 {
        report.references.push(RefDecision { field, outcome: RefOutcome::SourceNull });
        return NULL;
    }
    let o = &mapper.state.options;
    let target = o.source_key(source_raw).and_then(|source| mapper.lookup(source).or_else(|| o.target_masters.contains(&source.plugin).then_some(source)));
    let Some(target_raw) = target.and_then(|t| o.target_raw(t)) else {
        report.references.push(RefDecision { field, outcome: RefOutcome::DeferredNull { source_raw } });
        return NULL;
    };
    report.references.push(RefDecision { field, outcome: RefOutcome::MappedRaw { source_raw, target_raw } });
    Named::Bytes(target_raw.to_le_bytes().to_vec())
}

const NULL: Named = Named::Uint(0);

fn is_null(v: &Named) -> bool {
    *v == NULL
}

fn byte(v: u8) -> Named {
    Named::Bytes(vec![v])
}

fn raw(b: &[u8]) -> Named {
    Named::Bytes(b.to_vec())
}

/// Runs the serial normalisation of a record; its diagnostics go to the run as warnings.
pub fn serial_normalize(world: &World, mapper: &mut Mapper, c: &mut Cand) -> Outcome {
    armor::register_target_identities(world, mapper, c);
    let fit = Fit { world, sig: c.rec.sig };
    let mut report = match &c.rec.sig {
        b"MGEF" => magic_effect(c, mapper, &fit),
        b"ALCH" => consumable(c, mapper, &fit),
        b"SPEL" | b"ENCH" => spell_item(c, mapper, &fit),
        b"BOOK" | b"DMGT" | b"ARTO" => book_and_art(c, mapper, &fit),
        b"HAZD" => hazard(c, mapper, &fit),
        b"EXPL" => explosion(c, mapper, &fit),
        _ => Report::default(),
    };
    object_properties(c, mapper, &mut report);
    if report == Report::default() {
        return Outcome::KEEP;
    }
    let mut out = Outcome::KEEP;
    for (warn, message) in report.diagnostics(&c.rec.sig, c.rec.key.local) {
        if warn {
            out.warnings.push(warning(&message));
        }
    }
    out
}

/// The FO4 definition a named struct is laid out on, with the Starfield one of the same 4CC.
struct Fit<'w> {
    world: &'w World,
    sig: [u8; 4],
}

impl Fit<'_> {
    /// Each row laid out on the target definition.
    fn put(&self, e: &mut Entry, rows: &[Vec<(&str, Named)>]) {
        let def = |defs: &conv_translate::plan::Defs| defs.rec(&self.sig).and_then(|r| r.all(&e.sig).next().map(|(_, d)| d.clone()));
        let tgt = def(&self.world.target_defs).expect("the FO4 schema defines the subrecord the rule lays out");
        let src = def(&self.world.source_defs);
        // `fit_named` drops a name the target lacks without a word, so a stale name would silently shorten MGEF.DATA.
        for (name, _) in rows.iter().flatten().filter(|_| !tgt.field_defs.is_empty()) {
            assert!(tgt.field_defs.iter().any(|f| f.id == *name), "FO4 {}.{} has no field {name}", String::from_utf8_lossy(&self.sig), String::from_utf8_lossy(&e.sig));
        }
        e.data = rows.iter().flat_map(|row| fit_named(&fields(row), &value(row), src.as_ref(), &tgt).data).collect();
        e.kind = Kind::Fitted;
        e.sites.clear();
    }
}

/// A leaf of a struct the rule builds by field name.
#[derive(Clone, Debug, PartialEq)]
enum Named {
    Uint(u64),
    Float(f32),
    Bytes(Vec<u8>),
}

fn leaf_bytes(leaf: &Named) -> (Vec<u8>, Leaf) {
    match leaf {
        Named::Uint(n) => (n.to_le_bytes().to_vec(), Leaf::Uint),
        Named::Float(x) => (x.to_le_bytes().to_vec(), Leaf::Float),
        Named::Bytes(b) => (b.clone(), Leaf::Raw),
    }
}

fn fields(row: &[(&str, Named)]) -> Vec<Field> {
    let mut off = 0;
    row.iter()
        .map(|(name, leaf)| {
            let (bytes, leaf) = leaf_bytes(leaf);
            let f = Field { name: Cow::Owned((*name).to_string()), off, width: bytes.len(), leaf };
            off += bytes.len();
            f
        })
        .collect()
}

fn value(row: &[(&str, Named)]) -> Value {
    Value { kind: Kind::Fitted, data: row.iter().flat_map(|(_, leaf)| leaf_bytes(leaf).0).collect(), sites: Vec::new() }
}

pub const STARFIELD_MGEF_DATA_LEN: usize = 136;
const FO4_MGEF_DATA_LEN: usize = 152;
const SCRIPT_ARCHETYPE: u32 = 1;
const NORMAL_CASTING_SOUND_LEVEL: u32 = 1;
/// Every flag bit vanilla FO4 sets on an MGEF (Starfield's set is identical).
const FO4_MGEF_FLAG_MASK: u32 = 0x1C7A_9F37;

/// Starfield reordered `MGEF.DATA` (136 bytes against FO4's 152).
fn magic_effect(c: &mut Cand, mapper: &Mapper, fit: &Fit) -> Report {
    let mut report = Report::default();
    let counter_effects = c.rec.subs.iter().filter(|s| s.sig == *b"ESCE").count();
    edit(c, |entries| {
        for e in entries.iter_mut().filter(|e| e.is(b"DATA")) {
            let source = match e.raw() {
                Some(b) if b.len() == STARFIELD_MGEF_DATA_LEN => b.to_vec(),
                Some(b) if b.len() == FO4_MGEF_DATA_LEN => {
                    report.preserved_target_rows += 1;
                    continue;
                }
                _ => {
                    report.unsupported_rows += 1;
                    continue;
                }
            };
            let fields = mgef_data(&source, counter_effects, mapper, &mut report);
            fit.put(e, &[fields]);
            report.converted_rows += 1;
        }
    });
    report
}

fn mgef_data(s: &[u8], counter_effects: usize, mapper: &Mapper, report: &mut Report) -> Vec<(&'static str, Named)> {
    let source_archetype = u32_at(s, 80);
    // A Starfield AVIF resolves only by EditorID: 0002D5 is Oxygen there and ActionPoints in FO4.
    let actor_value = mapped("actor_value", u32_at(s, 56), mapper, report);
    let actor_value_1 = mapped("actor_value_1", u32_at(s, 68), mapper, report);
    let resist_value = mapped("resist_value", u32_at(s, 64), mapper, report);
    let archetype = translate_archetype(source_archetype, !is_null(&actor_value), !is_null(&actor_value_1));
    let source_sound_level = u32_at(s, 96);
    let casting_sound_level = translate_sound_level(source_sound_level);
    report.enums.push(EnumDecision { field: "archetype", source: source_archetype, target: archetype, used_default: archetype != source_archetype });
    report.enums.push(EnumDecision { field: "casting_sound_level", source: source_sound_level, target: casting_sound_level, used_default: source_sound_level > 5 });
    let assoc_item = if archetype_takes_assoc_item(archetype) {
        mapped("assoc_item", u32_at(s, 0), mapper, report)
    } else {
        let source_raw = u32_at(s, 0);
        if source_raw != 0 {
            report.references.push(RefDecision { field: "assoc_item", outcome: RefOutcome::DroppedIncompatible { source_raw } });
        }
        NULL
    };
    let (actor_value, actor_value_1) = if archetype == SCRIPT_ARCHETYPE { (NULL, NULL) } else { (actor_value, actor_value_1) };
    let mut r = |field: &'static str, off: usize| mapped(field, u32_at(s, off), mapper, report);
    let casting_light = r("casting_light", 48);
    let hit_shader = r("hit_shader", 16);
    let enchant_shader = r("enchant_shader", 20);
    let projectile = r("projectile", 60);
    let explosion = r("explosion", 32);
    let casting_art = r("casting_art", 8);
    let hit_effect_art = r("hit_effect_art", 36);
    let impact_data = r("impact_data", 44);
    let enchant_art = r("enchant_art", 24);
    let equip_ability = r("equip_ability", 28);
    let image_space_modifier = r("image_space_modifier", 40);
    let perk_to_apply = r("perk_to_apply", 52);
    let float = |off: usize| Named::Float(finite_or_zero(f32_at(s, off)));
    let u = |v: u32| Named::Uint(u64::from(v));
    let (casting_type, delivery) = (u32::from(s[100]), u32::from(s[101]));
    vec![
        ("flags", u(u32_at(s, 106) & FO4_MGEF_FLAG_MASK)),
        ("base_cost", float(92)),
        ("assoc_item", assoc_item),
        ("associated_skill", NULL),
        ("resist_value", resist_value),
        ("counter_effect_count", raw(&u16::try_from(counter_effects).unwrap_or(u16::MAX).to_le_bytes())),
        ("unknown_u8_9", byte(0)),
        ("unknown_u8_10", byte(0)),
        ("casting_light", casting_light),
        ("taper_weight", float(132)),
        ("hit_shader", hit_shader),
        ("enchant_shader", enchant_shader),
        ("minimum_skill_level", u(u32_at(s, 110))),
        ("spellmaking_area", u(finite_or_zero(f32_at(s, 84)).round().max(0.0) as u32)),
        ("spellmaking_casting_time", float(88)),
        ("taper_curve", float(124)),
        ("taper_duration", float(128)),
        ("second_av_weight", float(116)),
        ("archetype", u(archetype)),
        ("actor_value", actor_value),
        ("projectile", projectile),
        ("explosion", explosion),
        ("casting_type", u(if casting_type <= 2 { casting_type } else { 0 })),
        ("delivery", u(if delivery <= 4 { delivery } else { 0 })),
        ("actor_value_1", actor_value_1),
        ("casting_art", casting_art),
        ("hit_effect_art", hit_effect_art),
        ("impact_data", impact_data),
        ("skill_usage_multiplier", float(120)),
        ("dual_casting_art", NULL),
        ("dual_casting_scale", float(102)),
        ("enchant_art", enchant_art),
        ("hit_visuals", NULL),
        ("enchant_visuals", NULL),
        ("equip_ability", equip_ability),
        ("image_space_modifier", image_space_modifier),
        ("perk_to_apply", perk_to_apply),
        ("casting_sound_level", u(casting_sound_level)),
        ("script_effect_ai_score", float(76)),
        ("script_effect_ai_delay_time", float(72)),
    ]
}

/// FO4 shares Starfield's numbering except where Starfield reassigned a slot (36 is Command there, Add
/// Perk in FO4) or added archetypes; value archetypes without a resolvable FO4 actor value become inert
/// Script effects (vanilla FO4 never ships one with a null actor value).
fn translate_archetype(source: u32, has_actor_value: bool, has_second_actor_value: bool) -> u32 {
    match source {
        26 | 36 | 50.. => SCRIPT_ARCHETYPE,
        0 | 4 | 32 | 34 if !has_actor_value => SCRIPT_ARCHETYPE,
        5 if !(has_actor_value && has_second_actor_value) => SCRIPT_ARCHETYPE,
        _ => source,
    }
}

/// Archetypes whose FO4 `assoc_item` union has a live member.
fn archetype_takes_assoc_item(archetype: u32) -> bool {
    matches!(archetype, 12 | 17 | 18 | 25 | 34 | 35 | 39 | 40 | 45 | 46)
}

/// Starfield: None, Silent, Quiet, Normal, Loud, Very Loud; FO4: Loud, Normal, Silent, Very Loud, Quiet.
pub(super) fn translate_sound_level(source: u32) -> u32 {
    match source {
        0 | 1 => 2,
        2 => 4,
        4 => 0,
        5 => 3,
        _ => NORMAL_CASTING_SOUND_LEVEL,
    }
}

/// Value, flags, addiction and chance, then a 40-byte WWise sound reference.
const STARFIELD_ENIT_LEN: usize = 56;
const EFIT_LEN: usize = 12;

fn consumable(c: &mut Cand, mapper: &Mapper, fit: &Fit) -> Report {
    let mut report = Report::default();
    edit(c, |entries| {
        // FO4 effects are EFID, EFIT and conditions only (and it reads an effect ZNAM as the put-down
        // sound); Starfield's global-driven magnitudes, item-card flags and index go.
        let mut in_effects = false;
        entries.retain(|e| match &e.sig {
            b"EFID" => {
                in_effects = true;
                true
            }
            b"MNAM" | b"ANAM" | b"ZNAM" | b"EFIF" | b"MUID" => !in_effects,
            _ => true,
        });
        for e in entries.iter_mut() {
            let Some(b) = e.raw() else { continue };
            match &e.sig {
                b"ENIT" if b.len() == STARFIELD_ENIT_LEN => {
                    let s = b.to_vec();
                    let addiction = mapped("addiction", u32_at(&s, 8), mapper, &mut report);
                    // A WWise event: the `starfield_sounds` phase points it at a synthesized SNDR.
                    let fields = vec![("value", raw(&s[0..4])), ("flags", raw(&s[4..8])), ("addiction", addiction), ("addiction_chance", raw(&s[12..16])), ("sound_consume", NULL)];
                    fit.put(e, &[fields]);
                    report.converted_rows += 1;
                }
                b"EFIT" if b.len() == EFIT_LEN => {
                    let area = finite_or_zero(f32_at(b, 4)).round().max(0.0) as u32;
                    e.data[4..8].copy_from_slice(&area.to_le_bytes());
                }
                _ => {}
            }
        }
    });
    report
}

/// Starfield packs `SPEL.SPIT` / `ENCH.ENIT` with one-byte enums (27 bytes); FO4 widens them to u32 (36).
const STARFIELD_SPELL_ITEM_LEN: usize = 27;
const FO4_SPIT_FLAG_MASK: u32 = 0x00BE_0001;
const FO4_ENIT_FLAG_MASK: u32 = 0x07;
const ENCHANTMENT: u32 = 6;
const STAFF_ENCHANTMENT: u32 = 12;

fn spell_item(c: &mut Cand, mapper: &Mapper, fit: &Fit) -> Report {
    let mut report = Report::default();
    let spell = c.rec.sig == *b"SPEL";
    edit(c, |entries| {
        for e in entries.iter_mut().filter(|e| e.is(if spell { b"SPIT" } else { b"ENIT" })) {
            let Some(s) = e.raw().filter(|b| b.len() == STARFIELD_SPELL_ITEM_LEN).map(<[u8]>::to_vec) else {
                report.unsupported_rows += 1;
                continue;
            };
            let fields = if spell { spell_data(&s, mapper, &mut report) } else { enchantment_data(&s, mapper, &mut report) };
            fit.put(e, &[fields]);
            report.converted_rows += 1;
        }
    });
    report
}

/// Cost, flags, type (u8), charge time, cast type (u8), target type (u8), cast duration, range, perk.
fn spell_data(s: &[u8], mapper: &Mapper, report: &mut Report) -> Vec<(&'static str, Named)> {
    let casting_perk = mapped("casting_perk", u32_at(s, 23), mapper, report);
    let u = |v: u32| Named::Uint(u64::from(v));
    vec![
        ("base_cost", u(u32_at(s, 0))),
        ("flags", u(u32_at(s, 4) & FO4_SPIT_FLAG_MASK)),
        // Starfield adds enchantment, potion, wortcraft and leveled-spell types FO4 numbers but never
        // ships; 0..=11 is FO4's range.
        ("type", u(u32::from(s[8]).min(11))),
        ("charge_time", Named::Float(finite_or_zero(f32_at(s, 9)))),
        ("cast_type", u(u32::from(s[13]).min(3))),
        ("target_type", u(u32::from(s[14]).min(4))),
        ("cast_duration", Named::Float(finite_or_zero(f32_at(s, 15)))),
        ("range", Named::Float(finite_or_zero(f32_at(s, 19) * STARFIELD_METERS_TO_FO4_UNITS))),
        ("casting_perk", casting_perk),
    ]
}

/// Cost, flags, cast type (u8), amount, target type (u8), enchant type (u8), charge time, base
/// enchantment, worn restrictions.
fn enchantment_data(s: &[u8], mapper: &Mapper, report: &mut Report) -> Vec<(&'static str, Named)> {
    let base_enchantment = mapped("base_enchantment", u32_at(s, 19), mapper, report);
    let worn_restrictions = mapped("worn_restrictions", u32_at(s, 23), mapper, report);
    let source_type = u32::from(s[14]);
    let enchant_type = if matches!(source_type, ENCHANTMENT | STAFF_ENCHANTMENT) { source_type } else { ENCHANTMENT };
    report.enums.push(EnumDecision { field: "enchant_type", source: source_type, target: enchant_type, used_default: enchant_type != source_type });
    let u = |v: u32| Named::Uint(u64::from(v));
    vec![
        ("enchantment_cost", raw(&s[0..4])),
        ("flags", u(u32_at(s, 4) & FO4_ENIT_FLAG_MASK)),
        ("cast_type", u(u32::from(s[8]).min(3))),
        ("enchantment_amount", raw(&s[9..13])),
        ("target_type", u(u32::from(s[13]).min(4))),
        ("enchant_type", u(enchant_type)),
        ("charge_time", Named::Float(finite_or_zero(f32_at(s, 15)))),
        ("base_enchantment", base_enchantment),
        ("worn_restrictions", worn_restrictions),
    ]
}

/// Flags, teaches, text offset X and Y, then a data slate type FO4 lacks.
const STARFIELD_BOOK_DNAM_LEN: usize = 17;
/// One resistance actor value and spell; FO4 holds an array of these rows.
const STARFIELD_DMGT_DNAM_LEN: usize = 8;
/// Art type, then flags FO4 keeps on `RFCT`.
const STARFIELD_ARTO_DNAM_LEN: usize = 8;
/// Advance Actor Value, Add Spell, Add Perk select the teaches union.
const TEACH_FLAGS: u8 = 0x01 | 0x04 | 0x10;
const FO4_BOOK_FLAG_MASK: u8 = 0x1F;
const MAGIC_HIT_EFFECT: u32 = 1;

fn book_and_art(c: &mut Cand, mapper: &Mapper, fit: &Fit) -> Report {
    let mut report = Report::default();
    let sig = c.rec.sig;
    edit(c, |entries| {
        for e in entries.iter_mut().filter(|e| e.is(b"DNAM")) {
            let source = e.raw().map(<[u8]>::to_vec);
            match (&sig, source) {
                (b"BOOK", Some(s)) if s.len() == STARFIELD_BOOK_DNAM_LEN => {
                    let fields = book(&s, mapper, &mut report);
                    fit.put(e, &[fields]);
                }
                (b"DMGT", Some(s)) if s.len() == STARFIELD_DMGT_DNAM_LEN => {
                    // FormID rows at form version 131, not the pre-78 actor value indexes.
                    let actor_value = mapped("actor_value", u32_at(&s, 0), mapper, &mut report);
                    let spell = mapped("spell", u32_at(&s, 4), mapper, &mut report);
                    fit.put(e, &[vec![("actor_value", actor_value), ("spell", spell)]]);
                }
                (b"ARTO", Some(s)) if s.len() == STARFIELD_ARTO_DNAM_LEN => {
                    // FO4 has no Misc Art Object type; vanilla FO4 attaches such art as Magic Hit Effect.
                    let source = u32_at(&s, 0);
                    let target = if source <= 2 { source } else { MAGIC_HIT_EFFECT };
                    report.enums.push(EnumDecision { field: "art_type", source, target, used_default: target != source });
                    *e = Entry::uint(b"DNAM", target);
                }
                _ => {
                    report.unsupported_rows += 1;
                    continue;
                }
            }
            report.converted_rows += 1;
        }
    });
    report
}

fn book(s: &[u8], mapper: &Mapper, report: &mut Report) -> Vec<(&'static str, Named)> {
    let mut flags = s[0] & FO4_BOOK_FLAG_MASK;
    let source_teaches = u32_at(s, 1);
    let teaches = if flags & TEACH_FLAGS != 0 {
        let teaches = mapped("teaches", source_teaches, mapper, report);
        // Magazines teach Starfield-only perks: a teach flag over a null target teaches nothing.
        if is_null(&teaches) {
            flags &= !TEACH_FLAGS;
        }
        teaches
    } else {
        if source_teaches != 0 {
            report.references.push(RefDecision { field: "teaches", outcome: RefOutcome::DroppedIncompatible { source_raw: source_teaches } });
        }
        NULL
    };
    vec![("flags", byte(flags)), ("teaches", teaches), ("text_offset_x", raw(&s[5..9])), ("text_offset_y", raw(&s[9..13]))]
}

const STARFIELD_HAZD_DNAM_LEN: usize = 92;
const FO4_HAZD_DNAM_LEN: usize = 52;
/// FO4 hazard distances are feet of 64/3 units.
const STARFIELD_METERS_TO_FO4_FEET: f32 = STARFIELD_METERS_TO_FO4_UNITS * 3.0 / 64.0;
/// FO4's six hazard flags; Starfield adds gravity point source / override.
const FO4_HAZD_FLAG_MASK: u32 = 0x3F;

/// Starfield leads `HAZD.DNAM` with a 40-byte WWise sound and moves limit and flags to the end.
fn hazard(c: &mut Cand, mapper: &Mapper, fit: &Fit) -> Report {
    let mut report = Report::default();
    edit(c, |entries| {
        for e in entries.iter_mut().filter(|e| e.is(b"DNAM")) {
            let s = match e.raw() {
                Some(b) if b.len() == STARFIELD_HAZD_DNAM_LEN => b.to_vec(),
                Some(b) if b.len() == FO4_HAZD_DNAM_LEN => {
                    report.preserved_target_rows += 1;
                    continue;
                }
                _ => {
                    report.unsupported_rows += 1;
                    continue;
                }
            };
            let effect = mapped("effect", u32_at(&s, 40), mapper, &mut report);
            let light = mapped("light", u32_at(&s, 44), mapper, &mut report);
            let impact_data_set = mapped("impact_data_set", u32_at(&s, 48), mapper, &mut report);
            let float = |off: usize| Named::Float(finite_or_zero(f32_at(&s, off)));
            let feet = |off: usize| Named::Float(finite_or_zero(f32_at(&s, off) * STARFIELD_METERS_TO_FO4_FEET));
            let fields = vec![
                ("limit", Named::Uint(u64::from(u32_at(&s, 84)))),
                ("radius", feet(52)),
                ("lifetime", float(56)),
                ("image_space_radius", feet(60)),
                ("target_interval", float(64)),
                ("flags", Named::Uint(u64::from(u32_at(&s, 88) & FO4_HAZD_FLAG_MASK))),
                ("effect", effect),
                ("light", light),
                ("impact_data_set", impact_data_set),
                // A WWise event pair (plus CNDF/WWED forms): the `starfield_sounds` phase points it at a synthesized SNDR.
                ("sound", NULL),
                ("taper_effectiveness_full_effect_radius", feet(68)),
                ("taper_effectiveness_taper_weight", float(72)),
                ("taper_effectiveness_taper_curse", float(76)),
            ];
            fit.put(e, &[fields]);
            report.converted_rows += 1;
        }
    });
    report
}

const STARFIELD_EXPL_ENAM_LEN: usize = 164;
const FO4_EXPL_FLAG_MASK: u32 = 0x7FF;
const EXTRA_LARGE_STAGGER: u32 = 4;

/// Starfield moved the explosion data to `ENAM` (164 bytes: WWise sounds, a condition form, a
/// duration); FO4 reads `DATA` (84 bytes).
fn explosion(c: &mut Cand, mapper: &Mapper, fit: &Fit) -> Report {
    let mut report = Report::default();
    edit(c, |entries| {
        for e in entries.iter_mut().filter(|e| e.is(b"ENAM")) {
            let Some(s) = e.raw().filter(|b| b.len() == STARFIELD_EXPL_ENAM_LEN).map(<[u8]>::to_vec) else {
                report.unsupported_rows += 1;
                continue;
            };
            e.sig = *b"DATA";
            let fields = explosion_data(&s, mapper, &mut report);
            fit.put(e, &[fields]);
            report.converted_rows += 1;
        }
    });
    report
}

fn explosion_data(s: &[u8], mapper: &Mapper, report: &mut Report) -> Vec<(&'static str, Named)> {
    let mut r = |field: &'static str, off: usize| mapped(field, u32_at(s, off), mapper, report);
    let light = r("light", 0);
    let impact_data_set = r("impact_data_set", 84);
    let placed_object = r("placed_object", 88);
    let spawn_projectile = r("spawn_projectile", 92);
    let condition_form = u32_at(s, 96);
    if condition_form != 0 {
        report.references.push(RefDecision { field: "condition_form", outcome: RefOutcome::DroppedIncompatible { source_raw: condition_form } });
    }
    let source_sound_level = u32_at(s, 128);
    let sound_level = translate_sound_level(source_sound_level);
    report.enums.push(EnumDecision { field: "sound_level", source: source_sound_level, target: sound_level, used_default: source_sound_level > 5 });
    let stagger = match u32_at(s, 136) {
        st @ 0..=EXTRA_LARGE_STAGGER => st,
        _ => 0,
    };
    let float = |off: usize| Named::Float(finite_or_zero(f32_at(s, off)));
    let units = |off: usize| Named::Float(finite_or_zero(f32_at(s, off) * STARFIELD_METERS_TO_FO4_UNITS));
    let u = |v: u32| Named::Uint(u64::from(v));
    vec![
        ("light", light),
        // WWise event pairs: the `starfield_sounds` phase points them at synthesized SNDRs.
        ("sound_1", NULL),
        ("sound_2", NULL),
        ("impact_data_set", impact_data_set),
        ("placed_object", placed_object),
        ("spawn_projectile", spawn_projectile),
        ("force", float(100)),
        ("damage", float(104)),
        ("inner_radius", units(108)),
        ("outer_radius", units(112)),
        ("is_radius", units(116)),
        ("vertical_offset_mult", float(120)),
        ("flags", u(u32_at(s, 124) & FO4_EXPL_FLAG_MASK)),
        ("sound_level", u(sound_level)),
        ("placed_object_autofade_delay", float(132)),
        ("stagger", u(stagger)),
        ("spawn_x", float(140)),
        ("spawn_y", float(144)),
        ("spawn_z", float(148)),
        ("spawn_spread_degrees", float(152)),
        ("spawn_count", u(u32_at(s, 156))),
    ]
}

/// Actor value, value, and a curve table FO4 has no slot for.
const STARFIELD_PRPS_ROW_LEN: usize = 12;

/// Rows whose actor value has no FO4 match are dropped (most drive scanner, outpost and stim systems
/// FO4 lacks), and an emptied list goes with them.
fn object_properties(c: &mut Cand, mapper: &Mapper, report: &mut Report) {
    if !c.rec.subs.iter().any(|s| s.sig == *b"PRPS") {
        return;
    }
    edit(c, |entries| {
        entries.retain_mut(|e| {
            if !e.is(b"PRPS") {
                return true;
            }
            let Some(b) = e.raw() else { return true };
            if b.len() % STARFIELD_PRPS_ROW_LEN != 0 {
                report.unsupported_rows += 1;
                return false;
            }
            let mut rows = Vec::new();
            for row in b.chunks_exact(STARFIELD_PRPS_ROW_LEN) {
                if let Named::Bytes(target) = mapped("property_actor_value", u32_at(row, 0), mapper, report) {
                    rows.extend_from_slice(&target);
                    rows.extend_from_slice(&row[4..8]);
                }
            }
            report.converted_rows += 1;
            if rows.is_empty() {
                return false;
            }
            e.data = rows;
            true
        })
    });
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use conv_translate::driver::mapper::{EidIndex, MapperState};
    use conv_translate::driver::mapper_options;

    use super::*;

    fn fitted(sig: &[u8; 4], sub: &[u8; 4], fields: Vec<(&str, Named)>) -> Vec<u8> {
        let w = crate::translate::tests::world();
        let mut e = Entry::bytes(sub, &[]);
        Fit { world: &w, sig: *sig }.put(&mut e, &[fields]);
        e.data
    }

    fn with_mapper<T>(f: impl FnOnce(&Mapper) -> T) -> T {
        let w = crate::translate::tests::world();
        let mut state = MapperState::new(mapper_options(&w), Arc::new(EidIndex::default()));
        let mut map = Default::default();
        f(&Mapper { state: &mut state, map: &mut map })
    }

    #[test]
    fn magic_effect_data_fills_the_fo4_layout() {
        let mut s = vec![0u8; STARFIELD_MGEF_DATA_LEN];
        s[80..84].copy_from_slice(&1u32.to_le_bytes());
        let data = with_mapper(|m| fitted(b"MGEF", b"DATA", mgef_data(&s, 0, m, &mut Report::default())));
        assert_eq!(data.len(), FO4_MGEF_DATA_LEN);
        assert_eq!(u32_at(&data, 64), SCRIPT_ARCHETYPE);
    }

    #[test]
    fn spell_and_enchantment_items_widen_starfield_byte_enums() {
        let mut s = vec![0u8; STARFIELD_SPELL_ITEM_LEN];
        s[0..4].copy_from_slice(&25u32.to_le_bytes());
        s[4..8].copy_from_slice(&0x0004_0000u32.to_le_bytes());
        s[8] = 4; // ability
        s[13] = 1; // fire and forget
        s[14] = 3; // target actor
        s[19..23].copy_from_slice(&100f32.to_le_bytes());
        let spit = with_mapper(|m| fitted(b"SPEL", b"SPIT", spell_data(&s, m, &mut Report::default())));
        assert_eq!(spit.len(), 36);
        assert_eq!([u32_at(&spit, 0), u32_at(&spit, 4), u32_at(&spit, 8), u32_at(&spit, 16), u32_at(&spit, 20)], [25, 0x0004_0000, 4, 1, 3]);
        assert_eq!(f32_at(&spit, 28), 100. * STARFIELD_METERS_TO_FO4_UNITS);

        let mut s = vec![0u8; STARFIELD_SPELL_ITEM_LEN];
        s[9..13].copy_from_slice(&7i32.to_le_bytes());
        s[13] = 1;
        s[14] = ENCHANTMENT as u8;
        let enit = with_mapper(|m| fitted(b"ENCH", b"ENIT", enchantment_data(&s, m, &mut Report::default())));
        assert_eq!(enit.len(), 36);
        assert_eq!([u32_at(&enit, 12), u32_at(&enit, 16), u32_at(&enit, 20)], [7, 1, ENCHANTMENT]);
    }
}

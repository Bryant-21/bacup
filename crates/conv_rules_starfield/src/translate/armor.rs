//! Starfield armor and apparel as FO4's own (the inverse of `fo4_starfield::{npc, power_armor}`).
//!
//! - ARMO/ARMA (pre, [`normalize`]): Starfield `HumanRace` -> FO4 `HumanRace`, 64-bit biped slots -> FO4 `BOD2` through
//!   [`project_slots`], ARMA `DNAM` 13 -> 12 bytes.
//! - ARMO ([`armor`]): rebuilt on a vanilla `Fallout4.esm` armor of its [`Apparel`] class ([`template`]), which supplies
//!   the preview transform, instance naming and class keywords. Value/weight/rating are divided by [`STAT_SCALE`];
//!   typed resistances (`DAMA`) become FO4 8-byte rows, the physical rows drop (FO4 physical resistance is the rating),
//!   electromagnetic maps to `dtElectrical`. Keywords, addons, `APPR`, `EITM` and the object templates stay, so armor
//!   OMODs attach at the FO4 armor workbench. Race/creature skins keep their own record.
//! - Armor OMOD property rows ([`properties`]): Starfield `A***` codes -> FO4 armor property ids; environmental
//!   resistances are in [`ENVIRONMENT_RESISTS`].
//! - ARMA (post): additional-race `MODL` and first-person model paths; the FO4 HumanRace identity.
//!
//! Layers: Starfield wears a spacesuit over clothes on its own `SS *` slot half; FO4 wears armor pieces (41-45) over an
//! under-armor outfit (33 + 36-40). So clothes take FO4's under-armor slots, the suit body every armor piece, the helmet
//! the headwear slots and the pack an unnamed slot (54), and all of them are worn together. The addons render in their
//! own slots, where the suit's hide the outfit ([`project_addon_slots`]).

use conv_codecs::obts::Property;
use conv_core::plugin::{Plugin, Rec, Sig};
use conv_rules_fo76::translate::fields::{edit, take, Entry, V};
use conv_rules_fo76::translate::lane_c::{set_text, text};
use conv_rules_fo76::translate::strings::canonical_model_path;
use conv_translate::driver::mapper::Mapper;
use conv_translate::driver::Cand;
use conv_translate::site::{FormKey, SiteKind};
use conv_translate::world::{Decision, Outcome, World};
use rustc_hash::FxHashSet;

use super::util::{int, warn_once};
use super::weapons::{self, damage_rows, edid, finish, fitted, key_of_sig, keywords, obts, put_u32, site_keys, source_edid, tpl, u32_at, Rows, Tables, PROPERTIES_DROPPED, TEMPLATE_MISSING};
use crate::fo4_starfield::power_armor::{FO4_ARMOR_SET, SF_SUIT};

pub const ARMOR_INSTANCE: &[u8] = b"TESObjectARMOR_InstanceData";

/// Starfield over FO4 (rating, value, weight). Value and weight: the median vanilla spacesuit set ([`SF_SUIT`]) over the
/// median FO4 armor set ([`FO4_ARMOR_SET`]). Rating: [`RATING_SCALE`].
pub const STAT_SCALE: [f32; 3] = [RATING_SCALE, SF_SUIT[1] / FO4_ARMOR_SET[1], SF_SUIT[2] / FO4_ARMOR_SET[2]];

/// Starfield over FO4 armor rating: a full set at its richest object template, median over the vanilla sets. Starfield:
/// SS BODY 122 + SS Helmet 61 + SS Backpack 58 = 241. FO4: torso + four limbs of Raider 70, Leather 72, Metal 125, Combat
/// 101, Synth 103 (median 101) + the Combat helmet 10 = 111. Base records alone would miss FO4's size and material mods.
pub const RATING_SCALE: f32 = (122.0 + 61.0 + 58.0) / (101.0 + 10.0);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Apparel {
    Suit,
    Helmet,
    Pack,
    Clothes,
    Hat,
    Eyewear,
    Accessory,
}

pub fn classify(bo64: u64) -> Apparel {
    let has = |bit: u32| bo64 >> bit & 1 == 1;
    match () {
        _ if has(35) => Apparel::Suit,
        _ if has(36) => Apparel::Helmet,
        _ if has(37) || has(53) => Apparel::Pack,
        _ if has(3) => Apparel::Clothes,
        _ if has(4) || has(0) => Apparel::Hat,
        _ if has(16) || has(48) || has(26) => Apparel::Eyewear,
        _ => Apparel::Accessory,
    }
}

pub fn template(class: Apparel) -> &'static str {
    match class {
        Apparel::Suit | Apparel::Pack => "Armor_Combat_Torso",
        Apparel::Helmet => "Armor_Combat_Helmet",
        Apparel::Clothes => "ClothesResident7",
        Apparel::Hat => "ClothesBaseballHat",
        Apparel::Eyewear | Apparel::Accessory => "ClothesSunGlasses",
    }
}

/// Whether a template keyword (lowercased EditorID) is a class keyword the rebuilt armor takes. A pack
/// covers no FO4 body part.
fn class_keyword(class: Apparel, fo4_edid: &str) -> bool {
    fo4_edid == "objecttypearmor" || fo4_edid.starts_with("armortype") || (fo4_edid.starts_with("armorbodypart") && class != Apparel::Pack)
}

/// The Starfield ARMO/ARMA locals worn as a skin: every own RACE/NPC_ `WNAM` and the addons it lists.
pub fn skins(source: &Plugin) -> FxHashSet<u32> {
    let own = source.own_index();
    let mut out = FxHashSet::default();
    for sig in [b"RACE", b"NPC_"] {
        for &raw in source.form_ids(sig) {
            let Some(skin) = source.read(raw).and_then(|r| r.first(b"WNAM").and_then(|d| u32_at(d, 0))).filter(|s| s >> 24 == own) else { continue };
            if !out.insert(skin & 0xFF_FFFF) {
                continue;
            }
            let Some(armor) = source.read(skin) else { continue };
            out.extend(armor.subs.iter().filter(|s| s.sig == *b"MODL").filter_map(|s| u32_at(&s.data, 0)).filter(|r| r >> 24 == own).map(|r| r & 0xFF_FFFF));
        }
    }
    out
}

/// Pre (from the `weapons` step): a Starfield ARMO on its FO4 class template. Skins keep their record.
pub fn armor(t: &Tables, world: &World, c: &mut Cand, src: &Rec) -> Outcome {
    if t.skins.contains(&c.source.local) {
        let mut entries = take(c);
        let tail = entries.split_off(entries.iter().position(|e| e.is(b"OBTE")).unwrap_or(entries.len()));
        entries.extend(object_templates(t, world, c, tail));
        return finish(c, entries);
    }
    let bo64 = src.first(b"BO64").and_then(|d| d.try_into().ok()).map_or(0, u64::from_le_bytes);
    let class = classify(bo64);
    let name = template(class);
    let Some(fo4) = t.fo4_rec(b"ARMO", name) else { return Outcome::drop(TEMPLATE_MISSING, format!("Fallout4.esm {name}")) };
    let [rating_scale, value_scale, weight_scale] = STAT_SCALE;

    let mut entries = take(c);
    let tail = entries.split_off(entries.iter().position(|e| e.is(b"OBTE")).unwrap_or(entries.len()));
    let pick = |sigs: &[&Sig]| entries.iter().filter(|e| sigs.contains(&&e.sig)).cloned().collect::<Vec<Entry>>();
    let class_keywords: Vec<u32> = fo4.first(b"KWDA").map(weapons::u32s).unwrap_or_default().into_iter().filter(|k| class_keyword(class, &t.fo4_edid(*k).to_ascii_lowercase())).collect();
    let class_names: Vec<String> = class_keywords.iter().map(|k| t.fo4_edid(*k).to_ascii_lowercase()).collect();
    let source_keywords: Vec<FormKey> =
        entries.iter().find(|e| e.is(b"KWDA")).map(site_keys).unwrap_or_default().into_iter().filter(|k| !class_names.contains(&source_edid(world, *k).to_ascii_lowercase())).collect();

    let mut out = pick(&[b"EDID", b"VMAD", b"OBND"]);
    out.extend(tpl(&fo4, b"PTRN"));
    out.extend(entries.iter().find(|e| e.is(b"FULL")).cloned());
    out.extend(pick(&[b"EITM", b"MOD2", b"MO2S", b"MOD4", b"MO4S", b"BOD2", b"RNAM"]));
    out.extend(keywords(t, &source_keywords, &class_keywords));
    out.extend(pick(&[b"DESC"]));
    out.extend(tpl(&fo4, b"INRD"));
    out.extend(pick(&[b"INDX", b"MODL"]));
    if let Some(d) = src.first(b"DATA").filter(|d| d.len() >= 12) {
        let mut data = d[..12].to_vec();
        let value = u32_at(d, 0).map_or(0.0, |v| v as i32 as f32);
        put_u32(&mut data, 0, (value / value_scale).round().max(0.0) as u32);
        put_u32(&mut data, 4, weapons::f32_at(d, 4).map_or(0.0, |w| w / weight_scale).to_bits());
        out.push(fitted(b"DATA", &data));
    }
    if let Some(f) = src.first(b"FNAM").filter(|f| f.len() == 8) {
        let mut fnam = f.to_vec();
        let rating = f32::from(u16::from_le_bytes([f[0], f[1]])) / rating_scale;
        fnam[0..2].copy_from_slice(&(rating.round() as u16).to_le_bytes());
        out.push(fitted(b"FNAM", &fnam));
    }
    // One site per row, in row order. Clothing lists every type at 0: FO4 writes no row for none.
    let rows = damage_rows(t, world, src.first(b"DAMA").unwrap_or_default(), rating_scale);
    let mut dama = fitted(b"DAMA", &[]);
    for (row, (_, site)) in rows.data.chunks_exact(8).zip(&rows.sites).filter(|(row, _)| u32_at(row, 4) != Some(0)) {
        dama.sites.push((dama.data.len() as u32, site.clone()));
        dama.data.extend_from_slice(row);
    }
    if !dama.data.is_empty() {
        out.push(dama);
    }
    out.extend(pick(&[b"APPR"]));
    out.extend(object_templates(t, world, c, tail));
    finish(c, out)
}

fn object_templates(t: &Tables, world: &World, c: &mut Cand, tail: Vec<Entry>) -> Vec<Entry> {
    let mut dropped: Vec<String> = Vec::new();
    let mut templates: Vec<Entry> = Vec::new();
    for mut e in tail.into_iter().filter(|e| [b"OBTE", b"OBTF", b"FULL", b"OBTS", b"STOP"].iter().any(|s| e.is(s))) {
        if e.is(b"OBTS") {
            let Some((bytes, sites, lost)) = obts(world, &e.data, &|p| properties(t, world, p)) else { continue };
            e = fitted(b"OBTS", &bytes);
            e.sites = sites;
            dropped.extend(lost);
        }
        templates.push(e);
    }
    let count = templates.iter().filter(|e| e.is(b"OBTS")).count() as u32;
    if let Some(e) = templates.iter_mut().find(|e| e.is(b"OBTE")) {
        *e = fitted(b"OBTE", &count.to_le_bytes());
    }
    if !dropped.is_empty() {
        dropped.sort();
        dropped.dedup();
        c.decisions.push(Decision { kind: PROPERTIES_DROPPED, message: dropped.join(", ") });
    }
    templates
}

const VALUE_INT: u8 = 0;
const FUNCTION_MUL_ADD: u8 = 1;
const FO4_RATING: u16 = 6;
const FO4_VALUE: u16 = 5;
const FO4_WEIGHT: u16 = 4;
const FO4_DAMAGE_TYPE_VALUE: u16 = 9;
const FO4_ACTOR_VALUES: u16 = 10;
const FO4_MATERIAL_SWAPS: u16 = 13;
const SF_MATERIAL_SWAPS: u32 = 14;

/// Starfield armor property code → FO4 armor property id (`TESObjectARMO` instance data) and, for a
/// form value, the record signature it names.
pub const PROPERTY_MAP: &[([u8; 4], u16, Option<&Sig>)] = &[
    (*b"AENC", 0, Some(b"ENCH")),
    (*b"AKEY", 3, Some(b"KYWD")),
    (*b"AWGT", FO4_WEIGHT, None),
    (*b"AVAL", FO4_VALUE, None),
    (*b"ARAT", FO4_RATING, None),
    (*b"ADMG", FO4_DAMAGE_TYPE_VALUE, Some(b"DMGT")),
    (*b"AACT", FO4_ACTOR_VALUES, Some(b"AVIF")),
];

/// Starfield environmental resistance -> the FO4 resistance actor values an armor row also adds, at the same amount
/// (Starfield's 0-50, median 10, sits in FO4's lining range): thermal -> `dtFire`'s and `dtCryo`'s, corrosive ->
/// `dtPoison`'s. The Starfield row stays for `B21_ToTheStars` planet hazards. Radiation is FO4's own
/// (`dtRadiationExposure`); airborne has no FO4 damage type and stays the Starfield value only.
pub const ENVIRONMENT_RESISTS: &[(&str, &[&str])] = &[("ENV_Resist_Thermal", &["FireResist", "FrostResist"]), ("ENV_Resist_Corrosive", &["PoisonResist"])];

/// Starfield armor property rows → FO4 (see the module docs). Set/add rows of rating, value, weight
/// and damage-type amounts take [`STAT_SCALE`]; mul-add rows are ratios and stay. Numeric id 14 with
/// an `LMSW` value is Starfield's material swap: FO4's `MaterialSwaps` (13) on the converted `MSWP`;
/// other numeric ids drop.
pub fn properties(t: &Tables, world: &World, sf: &[Property]) -> Rows {
    let (mut rows, mut forms, mut dropped) = (Vec::new(), Vec::new(), Vec::new());
    for p in sf {
        let code = p.property_code();
        let name = String::from_utf8_lossy(&code.to_le_bytes()).into_owned();
        if code == SF_MATERIAL_SWAPS {
            match super::material_swap::swap_of(world, p.value1) {
                Some(k) => {
                    forms.push((rows.len(), k));
                    rows.push(Property { property: FO4_MATERIAL_SWAPS, unused3: [0; 2], step: 0, value1: k.local, ..*p });
                }
                None => dropped.push(format!("fo4 id {code}")),
            }
            continue;
        }
        let Some(&(_, id, form)) = PROPERTY_MAP.iter().find(|(c, ..)| u32::from_le_bytes(*c) == code) else {
            dropped.push(if code <= 0xFFFF { format!("fo4 id {code}") } else { name });
            continue;
        };
        let mut row = Property { property: id, unused3: [0; 2], step: 0, ..*p };
        let scaled = p.function_type != FUNCTION_MUL_ADD;
        match form {
            Some(sig) => {
                let named = world.source.read(p.value1).filter(|r| r.sig == *sig).map(|r| edid(&r)).unwrap_or_default();
                if id == FO4_ACTOR_VALUES {
                    // The FO4 resistances of an environmental one, beside the row itself.
                    for fo4 in ENVIRONMENT_RESISTS.iter().filter(|(sf, _)| *sf == named).flat_map(|(_, fo4)| fo4.iter()) {
                        if let Some(k) = t.fo4_key(b"AVIF", fo4) {
                            forms.push((rows.len(), k));
                            rows.push(Property { value1: k.local, ..row });
                        }
                    }
                }
                let target = match (id, named.as_str()) {
                    (FO4_ACTOR_VALUES, "ENV_Resist_Radiation") => {
                        row.property = FO4_DAMAGE_TYPE_VALUE;
                        t.fo4_key(b"DMGT", "dtRadiationExposure")
                    }
                    (FO4_DAMAGE_TYPE_VALUE, _) if t.physical.contains(&(p.value1 & 0xFF_FFFF)) => None,
                    _ => key_of_sig(world, p.value1, sig),
                };
                let Some(k) = target else {
                    dropped.push(name);
                    continue;
                };
                row.value1 = k.local;
                forms.push((rows.len(), k));
                if id == FO4_DAMAGE_TYPE_VALUE && scaled {
                    row.value2 = (f32::from_bits(p.value2) / STAT_SCALE[0]).to_bits();
                }
            }
            None if scaled => {
                let s = STAT_SCALE[match id {
                    FO4_RATING => 0,
                    FO4_VALUE => 1,
                    _ => 2,
                }];
                row.value1 = match p.value_type {
                    VALUE_INT => (p.value1 as i32 as f32 / s).round() as i32 as u32,
                    _ => (f32::from_bits(p.value1) / s).to_bits(),
                };
            }
            None => {}
        }
        rows.push(row);
    }
    (rows, forms, dropped)
}

const STARFIELD_HUMAN_RACE: u32 = 0x00_347D;
const FO4_HUMAN_RACE: u32 = 0x01_3746;
/// FO4 ARMA header flags: deleted, No Underarmor Scaling, Has Sculpt Data, ignored, Hi-Res 1st Person
/// Only. Starfield sets bits 7/8, which FO4 does not define.
const FO4_ARMA_FLAGS: u32 = 0x4000_1260;

pub fn normalize(world: &World, c: &mut Cand) -> Outcome {
    if !matches!(&c.rec.sig, b"ARMO" | b"ARMA") {
        return Outcome::KEEP;
    }
    if c.rec.sig == *b"ARMA" {
        c.rec.flags &= FO4_ARMA_FLAGS;
    }
    let mut out = Outcome::KEEP;
    normalize_human_race(world, c);
    let mut warnings = Vec::new();
    let addon = c.rec.sig == *b"ARMA";
    let bo64 = edit(c, |entries| {
        // Creature skins carry their effects on addons that draw this empty node. FO4 gives a slot to one addon only,
        // so such an addon with a body slot would leave the creature invisible.
        let draws_nothing = addon && entries.iter().any(|e| e.is(b"MOD2") && text(e).is_some_and(|path| path.to_ascii_lowercase().ends_with("fxemptynode.nif")));
        entries.iter().position(|e| e.is(b"BO64")).map(|at| match integer(&entries[at], 8).map(|source| if draws_nothing { 0 } else { source }) {
            Some(source) => {
                let (target, unsupported, approximated, priority) = if source != 0 && source & !MORPH_HAIR == 0 {
                    (slots(&[30, 31]), 0, 0, None)
                } else if addon {
                    project_addon_slots(source)
                } else {
                    let (target, unsupported, approximated) = project_slots(source);
                    (target, unsupported, approximated, None)
                };
                entries[at] = Entry::uint(b"BOD2", target);
                Ok((unsupported, approximated, priority))
            }
            None => Err(()),
        })
    });
    let priority = match bo64 {
        Some(Ok((.., p))) => p,
        _ => None,
    };
    match bo64 {
        Some(Ok((unsupported, approximated, _))) => {
            if unsupported != 0 {
                warnings.push(format!("starfield_armor_unmapped_biped_slots_{unsupported:016X}"));
            }
            if approximated != 0 {
                warnings.push(format!("starfield_armor_projected_accessory_or_visual_slots_{approximated:016X}"));
            }
        }
        Some(Err(())) => warnings.push("starfield_armor_invalid_bo64".into()),
        None => {}
    }
    if c.rec.sig == *b"ARMA" {
        let dnam = edit(c, |entries| {
            let at = entries.iter().position(|e| e.is(b"DNAM"))?;
            if entries[at].raw().is_some_and(|b| b.len() == 12) {
                return None;
            }
            Some(match entries[at].raw().filter(|b| b.len() == 13).map(project_dnam) {
                Some((mut target, health_offset)) => {
                    if let Some(p) = priority {
                        target[0] = p;
                        target[1] = p;
                    }
                    entries[at].data = target.to_vec();
                    (health_offset != 0.0).then_some("starfield_armor_health_bar_offset_has_no_fo4_equivalent")
                }
                None => Some("starfield_armor_invalid_dnam"),
            })
        });
        if let Some(Some(w)) = dnam {
            warnings.push(w.into());
        }
    }
    for w in warnings {
        out.warnings.extend(warn_once(c, &w));
    }
    out
}

/// Starfield `HumanRace` (00347D) → Fallout4.esm `HumanRace` (013746) in `RNAM`.
fn normalize_human_race(world: &World, c: &mut Cand) {
    let (Some(starfield), Some(fallout4)) = (world.names.get("Starfield.esm"), world.names.get("Fallout4.esm")) else { return };
    for k in 0..c.rec.subs.len() {
        if c.rec.subs[k].sig != *b"RNAM" {
            continue;
        }
        let at = c.rec.sites.iter().position(|s| s.sub as usize == k && s.off == 0 && matches!(s.kind, SiteKind::FormRef(key) if key.local == STARFIELD_HUMAN_RACE && key.plugin == starfield));
        if let Some(at) = at.filter(|_| c.kinds[k] == conv_translate::default::Kind::FormId) {
            c.rec.sites.remove(at);
            c.rec.set_form_ref(k, 0, FormKey { plugin: fallout4, local: FO4_HUMAN_RACE });
        }
    }
}

fn integer(e: &Entry, width: usize) -> Option<u64> {
    if let Some(n) = int(e).filter(|_| !matches!(e.v(), V::Int(n) if n < 0)) {
        return Some(n);
    }
    e.raw().filter(|b| b.len() == width).map(|b| b.iter().rev().fold(0u64, |acc, &x| acc << 8 | u64::from(x)))
}

/// FO4 biped slot numbers (30..=61) as `BOD2` bits.
const fn slots(list: &[u32]) -> u32 {
    let mut bits = 0;
    let mut i = 0;
    while i < list.len() {
        bits |= 1 << (list[i] - 30);
        i += 1;
    }
    bits
}

/// Starfield biped slot (`BO64` bit, HumanRace `NAME` order) → FO4 slots, and whether that is an
/// approximation. Clothes (the plain half) go under FO4 armor, the spacesuit (`SS *` half) is FO4
/// armor; see the module docs. Morph slots (hair/beard squashed under a hat) have no FO4 reader.
pub const SLOT_MAP: &[(&[u32], &[u32], bool)] = &[
    (&[0, 32], &[30, 31], false),       // (SS) Hide Hair → Hair Top + Hair Long
    (&[2, 34], &[32], false),           // (SS) Hide Head → FaceGen Head
    (&[3], &[33, 36, 37, 38, 39, 40], false), // BODY (clothes) → BODY + [U] torso/arms/legs (under-armor)
    (&[4], &[30, 46], false),           // Hat → Hair Top + Headband
    (&[5], &[36], true),                // Backpack (clothing jackets) → [U] Torso
    (&[6, 38], &[34, 35], false),       // (SS) Gloves → hands
    (&[7], &[39, 40], false),           // Lower Body (vis) → [U] legs
    (&[8], &[37, 38], false),           // Sleeves (vis) → [U] arms
    (&[9, 41], &[46], true),            // (SS) Head (vis) → Headband
    (&[10, 11, 12], &[36], false),      // Upper Body 1-3 (vis) → [U] Torso
    (&[13], &[49], true),               // Misc 1 → Mouth
    (&[14], &[50], true),               // Misc 2 → Neck
    (&[15], &[51], true),               // Misc 3 → Ring
    (&[16, 48, 26], &[47], false),      // (SS) Eyes, Eyepatch → Eyes
    (&[17, 49], &[48], false),          // (SS) Beard → Beard
    (&[18, 50], &[56], true),           // (SS) Neuroamp → unnamed 56
    (&[19, 51], &[52], true),           // (SS) Hide Ear → Scalp
    (&[20, 52, 30, 63], &[61], true),   // AddonRig, BoostPackFX, FaceLights → FX
    (&[22, 23, 24, 25, 54], &[55], true), // Chronomark (watch) → unnamed 55
    (&[29], &[59], false),              // Shield
    (&[35], &[41, 42, 43, 44, 45], false), // SS BODY → every [A] armor piece
    (&[36], &[30, 46], false),          // SS Helmet → Hair Top + Headband (open visor: face stays)
    (&[37, 53], &[54], true),           // SS Backpack (boostpack) → unnamed 54
    (&[39], &[44, 45], false),          // SS Lower Body → [A] legs
    (&[40], &[42, 43], false),          // SS Sleeves → [A] arms
    (&[42, 43, 44, 45, 46, 47], &[41], true), // SS Upper Body 1-3, SS Misc 1-3 → [A] Torso
    (&[1, 33, 27, 59], &[], true),      // (SS) Morph Hair/Beard: no FO4 slot
];

/// The (SS) Morph Hair slots. A piece in nothing else is the hair or hat of a crowd person. Without a slot FO4 would take it for
/// a body piece, and it would push the clothes off.
const MORPH_HAIR: u64 = 1 << 1 | 1 << 33;

/// Starfield `BO64` → FO4 `BOD2`, the bits with no FO4 slot, the approximated bits.
pub fn project_slots(source: u64) -> (u32, u64, u64) {
    let (mut target, mut unsupported, mut approximated) = (0u32, 0u64, 0u64);
    for bit in (0..64).filter(|b| source >> b & 1 == 1) {
        match SLOT_MAP.iter().find(|(sf, ..)| sf.contains(&bit)) {
            Some((_, fo4, approximate)) => {
                target |= slots(fo4);
                if *approximate {
                    approximated |= 1 << bit;
                }
            }
            None => unsupported |= 1 << bit,
        }
    }
    (target, unsupported, approximated)
}

/// Where an addon renders when that differs from its armor's slots ([`SLOT_MAP`]): Starfield bits →
/// FO4 slots.
pub const ADDON_SLOT_MAP: &[(&[u32], &[u32])] = &[
    (&[0, 32], &[31]),  // (SS) Hide Hair: Hair Long; Hair Top is the hat's or helmet's
    (&[4, 36], &[30]),  // Hat, SS Helmet: Hair Top; Headband is the head (vis) addon's
    (&[53], &[58]),     // SS Backpack 2: its own slot beside the pack (54)
    (&[3], &[33]),      // BODY: the body slot alone
    (&[5], &[36]),      // Backpack (clothing jacket)
    (&[8], &[37]),      // Sleeves (vis)
    (&[7], &[39]),      // Lower Body (vis)
    (&[10], &[38]),     // Upper Body 1 (vis)
    (&[11], &[40]),     // Upper Body 2 (vis)
    (&[12], &[57]),     // Upper Body 3 (vis)
    (&[35], &[41]),     // SS BODY: [A] torso, plus SUIT_HIDES
    (&[42], &[36]),     // SS layers (upper body 1-3, misc 1-3): one clothes slot each, over the SS BODY
    (&[43], &[38]),
    (&[44], &[40]),
    (&[45], &[37]),
    (&[46], &[39]),
    (&[47], &[57]),
];
/// The Starfield bits of an outfit's body (BODY, jacket, sleeves, lower and upper body).
const OUTFIT_BODY: u64 = 1 << 3 | 1 << 5 | 1 << 7 | 1 << 8 | 1 << 10 | 1 << 11 | 1 << 12;
/// Where an outfit body addon renders: the clothes slots and the head ones (a hood keeps hiding hair).
const OUTFIT_RENDER: u32 = slots(&[30, 31, 32, 33, 36, 37, 38, 39, 40, 57]);
/// The slots an SS BODY addon claims to hide the outfit: every clothes slot and mouth/neck/ring
/// (outfit misc 1-3). Hands and head stay (no suit body draws them).
const SUIT_HIDES: u32 = slots(&[33, 36, 37, 38, 39, 40, 57, 49, 50, 51]);
const SS_BODY: u32 = 35;
const SS_LAYERS: u64 = 0x3F << 42;
/// ARMA priority of a spacesuit addon (`SS *` half): every Starfield addon has 0, so suit pieces win
/// the slots they share with clothes.
pub const SUIT_PRIORITY: u8 = 50;
/// ARMA priority of a spacesuit layer, over the SS BODY it shares a clothes slot with.
pub const SUIT_LAYER_PRIORITY: u8 = 51;

/// Starfield ARMA `BO64` -> FO4 `BOD2` for the slots the addon renders in, and the priority it takes. FO4's
/// `BipedAnim::SetBipedPart` gives each biped slot one addon: a later addon of the same armor takes a slot only when its
/// `DNAM` priority differs, a higher-priority addon of another armor displaces the holder without unequipping it, and an
/// addon renders in its own slots even where its armor claims none.
///
/// - Starfield splits an outfit or spacesuit into addons (body, sleeves, lower body, layers). Projected like the armor, a
///   BODY / SS BODY addon would take every limb slot and the later addons get none, so each addon takes its own slots
///   ([`ADDON_SLOT_MAP`]).
/// - Starfield hides the outfit under a worn spacesuit. Every `SS *` addon takes [`SUIT_PRIORITY`] and the SS BODY also
///   claims [`SUIT_HIDES`], so clothes stay worn but hidden while the suit is on, in either equip order. An outfit body
///   addon renders only in [`OUTFIT_RENDER`]. A suit layer renders in one clothes slot at [`SUIT_LAYER_PRIORITY`], over
///   the SS BODY, which keeps 41.
pub fn project_addon_slots(source: u64) -> (u32, u64, u64, Option<u8>) {
    let own: u64 = ADDON_SLOT_MAP.iter().flat_map(|(sf, _)| sf.iter()).fold(0, |m, b| m | 1 << b);
    let (mut target, unsupported, approximated) = project_slots(source & !own);
    for (_, fo4) in ADDON_SLOT_MAP.iter().filter(|(sf, _)| sf.iter().any(|b| source >> b & 1 == 1)) {
        target |= slots(fo4);
    }
    if source & OUTFIT_BODY != 0 {
        target &= OUTFIT_RENDER;
    }
    if source >> SS_BODY & 1 == 1 {
        target |= SUIT_HIDES;
    }
    let priority = match () {
        _ if source & SS_LAYERS != 0 => Some(SUIT_LAYER_PRIORITY),
        _ if source >> 32 != 0 => Some(SUIT_PRIORITY),
        _ => None,
    };
    (target, unsupported, approximated | project_slots(source & own).2, priority)
}

/// Starfield ARMA `DNAM` (13 bytes: weapon adjust, priorities, detection sound, health-bar offset) →
/// FO4's 12 bytes.
fn project_dnam(source: &[u8]) -> ([u8; 12], f32) {
    let mut target = [0u8; 12];
    target[4] = 2;
    target[7] = 23;
    target[0] = source[4];
    target[1] = source[5];
    target[6] = source[8];
    target[8..12].copy_from_slice(&source[0..4]);
    (target, f32::from_le_bytes(source[9..13].try_into().unwrap()))
}

/// Post: ARMA `MODL` that is not an additional race FormID is dropped; `MOD4`/`MOD5` model paths go
/// under `FirstPerson\`.
pub fn post_normalize(_: &World, c: &mut Cand) -> Outcome {
    if c.rec.sig != *b"ARMA" {
        return Outcome::KEEP;
    }
    let dropped = edit(c, |entries| {
        let before = entries.len();
        entries.retain(|e| !e.is(b"MODL") || e.sites.iter().any(|(_, k)| matches!(k, SiteKind::FormRef(_))));
        for e in entries.iter_mut().filter(|e| e.is(b"MOD4") || e.is(b"MOD5")) {
            if let Some(path) = text(e).as_deref().and_then(first_person_model_path) {
                set_text(e, &path);
            } else if let V::Bytes(b) = e.v() {
                let nul = b.last() == Some(&0);
                if let Some(path) = std::str::from_utf8(b).ok().and_then(first_person_model_path) {
                    e.data = path.into_bytes();
                    if nul {
                        e.data.push(0);
                    }
                }
            }
        }
        before != entries.len()
    });
    if dropped {
        warn_once(c, "starfield_arma_additional_race_misclassified_as_model");
    }
    Outcome::KEEP
}

pub fn first_person_model_path(path: &str) -> Option<String> {
    let path = canonical_model_path(path)?;
    if !path.to_ascii_lowercase().ends_with(".nif") {
        return None;
    }
    Some(if path.to_ascii_lowercase().starts_with("firstperson\\") { path } else { format!("FirstPerson\\{path}") })
}

/// An ARMO/ARMA naming Fallout4.esm `HumanRace` maps it to itself.
pub fn register_target_identities(world: &World, mapper: &mut Mapper, c: &Cand) {
    if !matches!(&c.rec.sig, b"ARMO" | b"ARMA") {
        return;
    }
    let Some(fallout4) = world.names.get("Fallout4.esm") else { return };
    for s in &c.rec.sites {
        if c.rec.subs[s.sub as usize].sig == *b"RNAM"
            && c.kinds[s.sub as usize] == conv_translate::default::Kind::FormId
            && let SiteKind::FormRef(key) = s.kind
            && key.local == FO4_HUMAN_RACE
            && key.plugin == fallout4
        {
            mapper.add_mapping(key, key);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::translate::records::tests::cand;
    use std::sync::Arc;

    fn rec(sig: &[u8; 4], form_id: u32, subs: &[(&[u8; 4], &[u8])]) -> Rec {
        let subs = subs.iter().map(|(s, d)| conv_core::plugin::Sub { sig: **s, data: d.to_vec() }).collect();
        Rec { sig: *sig, form_id, flags: 0, version_control: 0, form_version: 131, version2: 0, subs }
    }

    fn z(text: &str) -> Vec<u8> {
        [text.as_bytes(), &[0]].concat()
    }

    /// A worn armor: its `BOD2` and its addons' (`BOD2`, priority), in record order.
    pub(super) struct Worn {
        pub armor: u32,
        pub addons: Vec<(u32, u8)>,
    }

    /// FO4 `BipedAnim::SetBipedPart` over armors equipped in order: the (armor, addon) pairs left with no
    /// slot (not rendered). A slot holds (armor, addon, priority, placed under its armor's own slot).
    pub(super) fn hidden(worn: &[&Worn]) -> Vec<(usize, usize)> {
        let mut slot: [Option<(usize, usize, u8, bool)>; 32] = [None; 32];
        for (item, w) in worn.iter().enumerate() {
            for (addon, &(mask, priority)) in w.addons.iter().enumerate() {
                for s in (0..32).filter(|s| w.armor >> s & 1 == 1) {
                    // The holder's parent is its armor (primary) or its addon (secondary).
                    if let Some((i, a, p, primary)) = slot[s] {
                        let other = if primary { i != item } else { (i, a) != (item, addon) };
                        if other && (primary || priority > p) {
                            slot[s] = None;
                        }
                    }
                }
                let mut placed = false;
                for s in (0..32).filter(|s| mask >> s & 1 == 1) {
                    if let Some((_, _, p, primary)) = slot[s] {
                        if (!primary || placed) && p > priority {
                            continue;
                        }
                    }
                    if slot[s].is_none_or(|(i, a, p, _)| (i, a) == (item, addon) || p != priority) {
                        let primary = !placed && w.armor >> s & 1 == 1;
                        placed |= primary;
                        slot[s] = Some((item, addon, priority, primary));
                    }
                }
            }
        }
        let shown: FxHashSet<(usize, usize)> = slot.iter().flatten().map(|&(i, a, ..)| (i, a)).collect();
        worn.iter().enumerate().flat_map(|(i, w)| (0..w.addons.len()).map(move |a| (i, a))).filter(|k| !shown.contains(k)).collect()
    }

    #[test]
    fn crowd_hair_goes_on_the_hair() {
        let w = crate::translate::tests::world();
        for (sig, bits, fo4) in [(b"ARMO", 1u64 << 1, slots(&[30, 31])), (b"ARMA", 1 << 33, slots(&[30, 31])), (b"ARMA", 1 << 4 | 1 << 1, slots(&[30]))] {
            let mut c = cand(sig, vec![Entry::bytes(b"BO64", &bits.to_le_bytes())]);
            normalize(&w, &mut c);
            assert_eq!(c.rec.first(b"BOD2"), Some(fo4.to_le_bytes().as_slice()), "{bits:X}");
        }
    }

    #[test]
    fn spacesuits_wear_together_render_addons_and_rebuild_on_the_fo4_template() {
        let bit = |b: u32| 1u64 << b;
        let slot_masks = [bit(35), bit(36) | bit(32), bit(37), bit(3) | bit(5) | bit(6), bit(16), bit(22)];
        let mut all = 0u32;
        for bo64 in slot_masks {
            let (fo4, unsupported, _) = project_slots(bo64);
            assert_eq!(unsupported, 0);
            assert_eq!(all & fo4, 0, "{bo64:016X} shares a FO4 slot");
            all |= fo4;
        }
        let fo4 = |list: &[u32]| slots(list);
        assert_eq!(project_slots(bit(35)).0, fo4(&[41, 42, 43, 44, 45]), "suit: every armor piece");
        assert_eq!(project_slots(bit(3)).0, fo4(&[33, 36, 37, 38, 39, 40]), "clothes: under-armor");
        assert_eq!(project_slots(bit(36) | bit(32)).0, fo4(&[30, 31, 46]), "helmet: FO4 combat helmet slots");
        assert_eq!(project_slots(bit(37)).0, fo4(&[54]));
        assert_eq!(project_slots(bit(4)).0, project_slots(bit(36)).0, "a hat and a helmet exclude each other");
        let named: Vec<u32> = SLOT_MAP.iter().flat_map(|(sf, ..)| sf.iter().copied()).collect();
        assert!(named.iter().all(|b| named.iter().filter(|x| *x == b).count() == 1), "a Starfield slot listed twice");
        {
            let suit = worn(&[35, 38, 39, 40], &[&[38], &[45], &[46], &[47], &[42], &[39], &[40], &[35]]);
            let outfit = worn(&[3, 5, 7, 8], &[&[3, 5], &[10], &[7], &[8]]);
            assert!(hidden(&[&suit]).is_empty() && hidden(&[&outfit]).is_empty());
            assert_eq!(hidden(&[&suit, &outfit]), (0..4).map(|a| (1, a)).collect::<Vec<_>>());
            assert_eq!(hidden(&[&outfit, &suit]), (0..4).map(|a| (0, a)).collect::<Vec<_>>());

            let bo64 = |bits: &[u32]| bits.iter().fold(0u64, |m, b| m | 1 << b);
            let as_armor = Worn { armor: suit.armor, addons: [&[35][..], &[40], &[39]].iter().map(|b| (project_slots(bo64(b)).0, 0)).collect() };
            assert_eq!(hidden(&[&as_armor]), vec![(0, 1), (0, 2)], "sleeves and legs under the body's every-limb slots");

            let (body, ..) = project_addon_slots(1 << 35);
            assert_eq!(body, slots(&[33, 36, 37, 38, 39, 40, 41, 49, 50, 51, 57]));
            assert_eq!(project_addon_slots(1 << 35).3, Some(SUIT_PRIORITY));
            assert_eq!(project_addon_slots(1 << 45).3, Some(SUIT_LAYER_PRIORITY));
            assert_eq!(project_addon_slots(1 << 3 | 1 << 6).0, slots(&[33]), "an outfit body keeps its gloves slots on its armor");
            assert_eq!(project_addon_slots(1 << 6), (slots(&[34, 35]), 0, 0, None), "gloves alone render on the hands");
        }
        {
            let w = armor_world();
            let t = Tables::new(&w);
            let fo4 = w.names.get("Fallout4.esm").unwrap();
            let le = |v: u32| v.to_le_bytes();
            let data = [le(1396), 1.76f32.to_le_bytes(), le(0)].concat();
            let fnam = [[38u8, 0, 0, 0].as_slice(), &[0; 4]].concat();
            let dama = [le(0x060A87), le(53), le(0), le(0x060A81), le(53), le(0), le(0x060A81), le(0), le(0)].concat();
            let src = rec(b"ARMO", 0x000904, &[(b"BO64", &(1u64 << 35).to_le_bytes()), (b"DATA", &data), (b"FNAM", &fnam), (b"DAMA", &dama)]);
            let kw = w.source_key(0x000900).unwrap();
            let kwda = Entry { kind: conv_translate::default::Kind::FormIds, sites: vec![(0, SiteKind::FormRef(kw))], ..Entry::bytes(b"KWDA", &le(0x900)) };
            let mut c = cand(b"ARMO", vec![Entry::str(b"EDID", "Spacesuit_X"), Entry::bytes(b"ODTY", &[0; 4]), Entry::bytes(b"BO64", &(1u64 << 35).to_le_bytes()), kwda, Entry::bytes(b"DATA", &data), Entry::bytes(b"FNAM", &fnam)]);
            normalize(&w, &mut c);
            assert_eq!(armor(&t, &w, &mut c, &src), Outcome::KEEP);
            let sigs: Vec<&[u8]> = c.rec.subs.iter().map(|s| s.sig.as_slice()).collect();
            assert_eq!(sigs, vec![b"EDID".as_slice(), b"PTRN", b"BOD2", b"KSIZ", b"KWDA", b"INRD", b"DATA", b"FNAM", b"DAMA"]);
            let sub = |s: &[u8; 4]| c.rec.subs.iter().find(|x| x.sig == *s).unwrap().data.clone();
            assert_eq!(sub(b"BOD2"), slots(&[41, 42, 43, 44, 45]).to_le_bytes());
            assert_eq!(&sub(b"DATA")[0..4], &le(10), "value 1396 / 139.6");
            assert_eq!(f32::from_le_bytes(sub(b"DATA")[4..8].try_into().unwrap()), 1.76 / STAT_SCALE[2]);
            assert_eq!(&sub(b"FNAM")[0..2], &[(38.0 / STAT_SCALE[0]).round() as u8, 0]);
            assert_eq!(sub(b"DAMA").len(), 8, "the physical row is the rating, the zero row drops: energy only");
            let keys: Vec<FormKey> = c.rec.sites.iter().filter(|s| c.rec.subs[s.sub as usize].sig == *b"KWDA").filter_map(|s| if let SiteKind::FormRef(k) = s.kind { Some(k) } else { None }).collect();
            assert_eq!(keys, vec![kw, FormKey { plugin: fo4, local: 0x06C0EC }, FormKey { plugin: fo4, local: 0x0F4AE9 }], "own keywords, then the template's class keywords (no ma_*)");
        }
    }

    fn worn(armor_bits: &[u32], addon_bits: &[&[u32]]) -> Worn {
        let bo64 = |bits: &[u32]| bits.iter().fold(0u64, |m, b| m | 1 << b);
        let addons = addon_bits.iter().map(|b| project_addon_slots(bo64(b))).map(|(s, .., p)| (s, p.unwrap_or(0))).collect();
        Worn { armor: project_slots(bo64(armor_bits)).0, addons }
    }

    #[test]
    fn apparel_classes_pick_fo4_templates() {
        let bit = |b: u32| 1u64 << b;
        assert_eq!(classify(bit(35)), Apparel::Suit);
        assert_eq!(classify(bit(36) | bit(32)), Apparel::Helmet);
        assert_eq!(classify(bit(37)), Apparel::Pack);
        assert_eq!(classify(bit(3) | bit(5)), Apparel::Clothes);
        assert_eq!(classify(bit(4) | bit(1)), Apparel::Hat);
        assert_eq!(classify(bit(16)), Apparel::Eyewear);
        assert_eq!(classify(bit(22)), Apparel::Accessory);
        assert_eq!(template(Apparel::Pack), template(Apparel::Suit));
        assert!(class_keyword(Apparel::Suit, "armorbodypartchest") && !class_keyword(Apparel::Pack, "armorbodypartchest"));
        assert!(class_keyword(Apparel::Hat, "armortypehat") && !class_keyword(Apparel::Suit, "ma_armor_lining"));
    }

    fn armor_world() -> World {
        let le = |v: u32| v.to_le_bytes();
        let swap_blob = crate::fo4_starfield::material_swap::layered_swap_blob(&[("Clothes\\Upper.mat".into(), "Clothes\\Upper_Medic.mat".into())]);
        let fo4 = Plugin::from_records(
            "Fallout4.esm",
            &[],
            &[
                rec(b"DMGT", 0x060A85, &[(b"EDID", &z("dtRadiationExposure"))]),
                rec(b"AVIF", 0x0002E4, &[(b"EDID", &z("PoisonResist"))]),
                rec(b"AVIF", 0x0002E5, &[(b"EDID", &z("FireResist"))]),
                rec(b"AVIF", 0x0002E7, &[(b"EDID", &z("FrostResist"))]),
                rec(b"KYWD", 0x0F4AE9, &[(b"EDID", &z("ObjectTypeArmor"))]),
                rec(b"KYWD", 0x06C0EC, &[(b"EDID", &z("ArmorBodyPartChest"))]),
                rec(b"KYWD", 0x121FBD, &[(b"EDID", &z("ma_armor_Combat_Torso"))]),
                rec(b"ARMO", 0x0C1234, &[(b"EDID", &z("Armor_Combat_Torso")), (b"PTRN", &le(0x186DDB)), (b"KWDA", &[le(0x06C0EC), le(0x121FBD), le(0x0F4AE9)].concat()), (b"INRD", &le(0x184BC1))]),
            ],
        )
        .unwrap();
        let source = Plugin::from_records(
            "Starfield.esm",
            &[],
            &[
                rec(b"KYWD", 0x000900, &[(b"EDID", &z("ma_Spacesuit"))]),
                rec(b"AVIF", 0x000901, &[(b"EDID", &z("ENV_Resist_Radiation"))]),
                rec(b"AVIF", 0x000902, &[(b"EDID", &z("ENV_Resist_Thermal"))]),
                rec(b"AVIF", 0x000903, &[(b"EDID", &z("ENV_Resist_Corrosive"))]),
                rec(b"DMGT", 0x060A87, &[(b"EDID", &z("Stim_dt_Physical"))]),
                rec(b"DMGT", 0x060A81, &[(b"EDID", &z("dtEnergy"))]),
                rec(b"LMSW", 0x002883, &[(b"EDID", &z("LMS_Clothes_Medical_Doctor_01_Medic")), (b"REFL", &swap_blob)]),
            ],
        )
        .unwrap();
        let config = conv_translate::world::RunConfig { source_game: "starfield".into(), target_game: "fo4".into(), output_plugin: "Out.esm".into(), target_localized: false };
        World::new(config, Arc::new(source), false, Default::default(), Vec::new(), vec![Arc::new(fo4)]).unwrap()
    }

    fn row(code: &[u8; 4], value_type: u8, function_type: u8, value1: u32, value2: u32) -> Property {
        let c = u32::from_le_bytes(*code);
        Property { value_type, unused1: [0; 3], function_type, unused2: [0; 3], property: c as u16, unused3: ((c >> 16) as u16).to_le_bytes(), value1, value2, step: 0 }
    }

    #[test]
    fn armor_properties_map_codes_scale_stats_and_environment() {
        let w = armor_world();
        let t = Tables::new(&w);
        let f = |v: f32| v.to_bits();
        let sf = [
            row(b"ARAT", 0, 2, 20, 0),
            row(b"AWGT", 1, 1, f(0.5), 0),
            row(b"AVAL", 0, 2, 1396, 0),
            row(b"AKEY", 4, 2, 0x000900, 0),
            row(b"AACT", 6, 2, 0x000901, f(25.0)),
            row(b"AACT", 6, 2, 0x000902, f(25.0)),
            row(b"AACT", 6, 2, 0x000903, f(25.0)),
            row(b"ADMG", 6, 2, 0x060A87, f(10.0)),
            row(b"ADMG", 6, 2, 0x060A81, f(STAT_SCALE[0] * 4.0)),
            row(&[13, 0, 0, 0], 4, 0, 0x000900, 0),
        ];
        let (rows, forms, dropped) = properties(&t, &w, &sf);
        let ids: Vec<u16> = rows.iter().map(|r| r.property).collect();
        let av = FO4_ACTOR_VALUES;
        assert_eq!(ids, vec![FO4_RATING, FO4_WEIGHT, FO4_VALUE, 3, FO4_DAMAGE_TYPE_VALUE, av, av, av, av, av, FO4_DAMAGE_TYPE_VALUE]);
        assert_eq!(rows[0].value1, (20.0 / STAT_SCALE[0]).round() as u32, "rating add scaled");
        assert_eq!(rows[1].value1, f(0.5), "weight mul-add is a ratio");
        assert_eq!(rows[2].value1, 10, "value add scaled");
        let fo4 = |local| FormKey { plugin: w.names.get("Fallout4.esm").unwrap(), local };
        let targets: Vec<FormKey> = forms.iter().skip(1).map(|f| f.1).collect();
        let sf_av = |raw| w.source_key(raw).unwrap();
        assert_eq!(forms[1].0, 4);
        assert_eq!(
            targets,
            vec![fo4(0x060A85), fo4(0x0002E5), fo4(0x0002E7), sf_av(0x000902), fo4(0x0002E4), sf_av(0x000903), sf_av(0x060A81)],
            "radiation → dtRadiationExposure; thermal → Fire + Frost + itself; corrosive → Poison + itself"
        );
        assert!(rows[5..10].iter().all(|r| r.value2 == f(25.0)), "environmental amounts stay");
        assert_eq!(rows[10].value2, f(4.0), "energy resistance scaled");
        assert_eq!(dropped, vec!["ADMG".to_string(), "fo4 id 13".to_string()], "physical (the rating) and material swaps drop");
        assert!(rows.iter().all(|r| r.unused3 == [0; 2]));
    }

    /// Medic Uniform (0028A5) template row: Starfield 14 with `LMS_Clothes_Medical_Doctor_01_Medic` →
    /// FO4 13 `MaterialSwaps` on the converted MSWP.
    #[test]
    fn template_material_swap_row_becomes_fo4_material_swaps() {
        let mut w = armor_world();
        let mut state = conv_translate::driver::mapper::MapperState::new(conv_translate::driver::mapper_options(&w), Default::default());
        assert_eq!(super::super::material_swap::seed(&mut w, &mut state).unwrap(), (1, 0));
        let t = Tables::new(&w);
        let (rows, forms, dropped) = properties(&t, &w, &[row(&[14, 0, 0, 0], 4, 2, 0x002883, 0), row(&[14, 0, 0, 0], 4, 2, 0x000900, 0)]);
        assert_eq!((rows.len(), rows[0].property, rows[0].value_type, rows[0].function_type), (1, FO4_MATERIAL_SWAPS, 4, 2));
        assert_eq!(forms, vec![(0, w.source_key(0x002883).unwrap())]);
        assert_eq!(dropped, vec!["fo4 id 14".to_string()], "a non-swap value drops");
    }

    /// Skin_QuadrupedA_Sirens_Alpha (018999): a race skin keeps its record, but its template row 14 still
    /// has to become FO4's `MaterialSwaps`.
    #[test]
    fn race_skin_templates_become_fo4_templates() {
        use conv_codecs::{obts::Obts, Codec};
        let mut w = armor_world();
        let mut state = conv_translate::driver::mapper::MapperState::new(conv_translate::driver::mapper_options(&w), Default::default());
        super::super::material_swap::seed(&mut w, &mut state).unwrap();
        let mut t = Tables::new(&w);
        t.skins.insert(0x018999);
        let obts = Obts { level_min: 0, unknown1: 0, level_max: 0, unknown2: 0, parent_combination_index: -1, default: 1, keywords: vec![], min_level_for_ranks: 0, alt_levels_per_tier: 0, includes: vec![], properties: vec![row(&[14, 0, 0, 0], 4, 2, 0x002883, 0)] }.encode();
        let src = rec(b"ARMO", 0x018999, &[]);
        let mut c = cand(b"ARMO", vec![Entry::str(b"EDID", "Skin_QuadrupedA_Sirens_Alpha"), Entry::bytes(b"OBTE", &1u32.to_le_bytes()), Entry::bytes(b"OBTS", &obts), Entry::bytes(b"STOP", &[])]);
        c.source.local = 0x018999;
        armor(&t, &w, &mut c, &src);
        let out = take(&mut c);
        assert_eq!(out.iter().map(|e| e.sig).collect::<Vec<_>>(), [*b"EDID", *b"OBTE", *b"OBTS", *b"STOP"]);
        let rows = Obts::parse(&out[2].data, ()).unwrap().properties;
        assert_eq!((rows.len(), rows[0].property), (1, FO4_MATERIAL_SWAPS));
        assert_eq!(out[2].sites.len(), 1, "the swap is a mapper site");
    }

    #[test]
    fn slots_race_and_dnam_project_with_warnings() {
        let w = crate::translate::tests::world();
        let sf = FormKey { plugin: w.names.get("Starfield.esm").unwrap(), local: STARFIELD_HUMAN_RACE };
        let mut dnam = vec![0u8; 13];
        dnam[0..4].copy_from_slice(&1.5f32.to_le_bytes());
        dnam[4] = 7;
        dnam[9..13].copy_from_slice(&0.25f32.to_le_bytes());
        let mut c = cand(b"ARMA", vec![Entry::fk(b"RNAM", sf), Entry::bytes(b"BO64", &(1u64 << 5 | 1 << 21).to_le_bytes()), Entry::bytes(b"DNAM", &dnam)]);
        let out = normalize(&w, &mut c);
        assert_eq!(c.rec.sites[0].kind, SiteKind::FormRef(FormKey { plugin: w.names.get("Fallout4.esm").unwrap(), local: FO4_HUMAN_RACE }));
        assert_eq!((c.rec.subs[1].sig, c.rec.subs[1].data.clone()), (*b"BOD2", (1u32 << 6).to_le_bytes().to_vec()));
        assert_eq!(&c.rec.subs[2].data, &[7, 0, 0, 0, 2, 0, 0, 23, 0, 0, 0xC0, 0x3F]);
        let texts: Vec<String> = out.warnings.iter().map(ToString::to_string).collect();
        assert_eq!(texts, vec!["starfield_armor_unmapped_biped_slots_0000000000200000", "starfield_armor_projected_accessory_or_visual_slots_0000000000000020", "starfield_armor_health_bar_offset_has_no_fo4_equivalent"]);
    }

    #[test]
    fn an_effect_addon_leaves_the_body_slot_to_the_creature() {
        let w = crate::translate::tests::world();
        let addon = |bit: u32, model: &str| {
            let mut c = cand(b"ARMA", vec![Entry::bytes(b"BO64", &(1u64 << bit).to_le_bytes()), Entry::bytes(b"DNAM", &[0; 13]), Entry::str(b"MOD2", model)]);
            normalize(&w, &mut c);
            (u32::from_le_bytes(c.rec.subs[0].data[..4].try_into().unwrap()), c.rec.subs[1].data[0])
        };
        let skin = Worn {
            armor: project_slots(1 << 3 | 1 << 35).0,
            addons: vec![addon(3, r"Actors\Terrormorph\Terrormorph_Base.nif"), addon(35, r"Effects\fxemptynode.nif")],
        };
        assert_eq!(hidden(&[&skin]), [(0, 1)], "only the empty addon is not drawn");
    }

    #[test]
    #[ignore = "set STARFIELD_ESM to the installed master"]
    fn vanilla_starfield_armor_probe() {
        use conv_codecs::obts::OmodData;
        use conv_codecs::{Codec, Game};
        use std::collections::BTreeMap;
        let source = Plugin::open(std::path::Path::new(&std::env::var("STARFIELD_ESM").unwrap())).unwrap();
        let edid_of = |raw: u32| source.read(raw).map(|r| edid(&r)).unwrap_or_default();
        let bo64 = |r: &Rec| r.first(b"BO64").and_then(|d| d.try_into().ok()).map_or(0, u64::from_le_bytes);
        let (mut overlap, mut overlap_before, mut lost, mut suits, mut clothes) = (0, 0, Vec::new(), Vec::new(), Vec::new());
        let mut ratings: BTreeMap<String, Vec<u16>> = BTreeMap::new();
        let mut dama: BTreeMap<String, Vec<u32>> = BTreeMap::new();
        let mut priorities: BTreeMap<(String, u8), u32> = BTreeMap::new();
        for &raw in source.form_ids(b"ARMO") {
            let r = source.read(raw).unwrap();
            let class = classify(bo64(&r));
            let addons: Vec<Rec> = r.subs.iter().filter(|s| s.sig == *b"MODL").filter_map(|s| u32_at(&s.data, 0)).filter_map(|a| source.read(a)).filter(|a| a.sig == *b"ARMA").collect();
            let armor_slots = project_slots(bo64(&r)).0;
            let before = Worn { armor: armor_slots, addons: addons.iter().map(|a| (project_slots(bo64(a)).0, 0)).collect() };
            let after = Worn { armor: armor_slots, addons: addons.iter().map(|a| project_addon_slots(bo64(a))).map(|(s, .., p)| (s, p.unwrap_or(0))).collect() };
            overlap_before += hidden(&[&before]).len();
            let missing = hidden(&[&after]);
            overlap += missing.len();
            if !missing.is_empty() {
                lost.push(format!("{} {:?}", edid(&r), addons.iter().map(|a| format!("{:X}", bo64(a))).collect::<Vec<_>>()));
            }
            if class == Apparel::Suit {
                suits.push([before, after]);
            } else if class == Apparel::Clothes {
                clothes.push([before, after]);
            }
            for a in &addons {
                if let Some(d) = a.first(b"DNAM").filter(|d| d.len() >= 6) {
                    *priorities.entry((format!("{class:?}"), d[4])).or_default() += 1;
                }
            }
            if r.flags & 4 != 0 || edid(&r).to_ascii_lowercase().contains("test") {
                continue;
            }
            if let Some(f) = r.first(b"FNAM") {
                ratings.entry(format!("{class:?}")).or_default().push(u16::from_le_bytes([f[0], f[1]]));
            }
            for row in r.first(b"DAMA").unwrap_or_default().chunks_exact(12) {
                dama.entry(format!("{class:?} {}", edid_of(u32_at(row, 0).unwrap()))).or_default().push(u32_at(row, 4).unwrap());
            }
        }
        // Rating of an armor's richest object template: (base + adds) * (1 + mul-adds) over its OMODs.
        let top = |p: &Plugin, game: Game, r: &Rec, rating_row: &dyn Fn(&Property) -> bool| -> f32 {
            let base = r.first(b"FNAM").map_or(0.0, |f| f32::from(u16::from_le_bytes([f[0], f[1]])));
            let mut best = base;
            for t in r.subs.iter().filter(|s| s.sig == *b"OBTS").filter_map(|s| conv_codecs::obts::Obts::parse(&s.data, ())) {
                let mut rows: Vec<Property> = t.properties.clone();
                for i in &t.includes {
                    rows.extend(p.read(i.omod).and_then(|o| o.first(b"DATA").and_then(|d| OmodData::parse(d, game))).map(|d| d.properties).unwrap_or_default());
                }
                let (mut add, mut mul) = (0.0, 0.0);
                for row in rows.iter().filter(|x| rating_row(x)) {
                    match row.function_type {
                        1 => mul += f32::from_bits(row.value1),
                        _ => add += row.value1 as i32 as f32,
                    }
                }
                best = best.max((base + add) * (1.0 + mul));
            }
            best
        };
        let mut sf_tops: BTreeMap<String, Vec<f32>> = BTreeMap::new();
        for &raw in source.form_ids(b"ARMO") {
            let r = source.read(raw).unwrap();
            if r.flags & 4 == 0 && !edid(&r).to_ascii_lowercase().contains("test") && r.first(b"FNAM").is_some_and(|f| f[0] | f[1] != 0) {
                sf_tops.entry(format!("{:?}", classify(bo64(&r)))).or_default().push(top(&source, Game::Starfield, &r, &|x| &x.property_code().to_le_bytes() == b"ARAT"));
            }
        }
        for (k, mut v) in sf_tops {
            v.sort_by(f32::total_cmp);
            println!("Starfield {k} richest template: min {} median {} p90 {} max {}", v[0], v[v.len() / 2], v[v.len() * 9 / 10], v[v.len() - 1]);
        }
        if let Ok(path) = std::env::var("FALLOUT4_ESM") {
            let fo4 = Plugin::open(std::path::Path::new(&path)).unwrap();
            for kind in ["Raider", "Leather", "Metal", "Combat", "Synth"] {
                let parts: Vec<(String, f32, f32)> = ["Torso", "ArmLeft", "ArmRight", "LegLeft", "LegRight", "Helmet"]
                    .iter()
                    .filter_map(|part| {
                        let raw = fo4.form_ids(b"ARMO").iter().copied().find(|&x| fo4.read(x).is_some_and(|r| edid(&r).eq_ignore_ascii_case(&format!("Armor_{kind}{}_{part}", if kind == "Raider" { "Mod" } else { "" }))))?;
                        let r = fo4.read(raw)?;
                        let base = f32::from(u16::from_le_bytes([r.first(b"FNAM")?[0], r.first(b"FNAM")?[1]]));
                        Some((part.to_string(), base, top(&fo4, Game::Fo4, &r, &|x| x.property == FO4_RATING && x.unused3 == [0; 2])))
                    })
                    .collect();
                println!("FO4 {kind}: {parts:?}");
            }
            let bod2 = |r: &Rec| r.first(b"BOD2").and_then(|d| u32_at(d, 0)).unwrap_or(0);
            let mut extra = Vec::new();
            for &raw in fo4.form_ids(b"ARMO") {
                let r = fo4.read(raw).unwrap();
                for a in r.subs.iter().filter(|s| s.sig == *b"MODL").filter_map(|s| u32_at(&s.data, 0)).filter_map(|a| fo4.read(a)) {
                    let (armor, addon) = (bod2(&r), bod2(&a));
                    let prio = a.first(b"DNAM").map_or(0, |d| d[0]);
                    if addon & !armor != 0 {
                        extra.push(format!("{} {armor:08X} / {} {addon:08X} p{prio}", edid(&r), edid(&a)));
                    }
                }
            }
            println!("FO4 addons rendering outside their armor's slots: {}", extra.len());
            for e in extra.iter().take(25) {
                println!("  {e}");
            }
        }
        let mut bits = [0u32; 64];
        for &raw in source.form_ids(b"ARMA") {
            let b = bo64(&source.read(raw).unwrap());
            (0..64).filter(|i| b >> i & 1 == 1).for_each(|i| bits[i] += 1);
        }
        println!("ARMA bits: {:?}", bits.iter().enumerate().filter(|(_, n)| **n > 0).collect::<Vec<_>>());
        // Every suit over every outfit, both equip orders: outfit addons left showing, suit addons lost.
        for (label, k) in [("before", 0), ("after", 1)] {
            let (mut showing, mut suit_lost, mut pairs) = (0, 0, 0);
            for s in suits.iter().map(|s| &s[k]) {
                for c in clothes.iter().map(|c| &c[k]).filter(|c| c.armor & s.armor == 0) {
                    for order in [[s, c], [c, s]] {
                        let gone = hidden(&order);
                        let ci = usize::from(std::ptr::eq(order[1], c));
                        showing += c.addons.len() - gone.iter().filter(|(item, _)| *item == ci).count();
                        suit_lost += gone.iter().filter(|(item, _)| *item != ci).count();
                        pairs += 1;
                    }
                }
            }
            println!("suit over outfit {label}, {pairs} wearings: outfit addons showing {showing}, suit addons lost {suit_lost}");
        }
        println!("addons that never render (own armor alone): before {overlap_before}, after {overlap}");
        for l in lost.iter().take(30) {
            println!("  overlap: {l}");
        }
        for (k, mut v) in ratings.into_iter().chain(dama.into_iter().map(|(k, v)| (k, v.into_iter().map(|x| x as u16).collect()))) {
            v.sort();
            let nz: Vec<u16> = v.iter().copied().filter(|x| *x > 0).collect();
            println!("{k}: n {} nonzero {} min {:?} median {:?} p90 {:?} max {:?}", v.len(), nz.len(), nz.first(), nz.get(nz.len() / 2), nz.get(nz.len() * 9 / 10), nz.last());
        }
        println!("addon priorities by class: {priorities:?}");
        let mut avs: BTreeMap<String, u32> = BTreeMap::new();
        let mut env: BTreeMap<String, Vec<f32>> = BTreeMap::new();
        for &raw in source.form_ids(b"OMOD") {
            let Some(d) = source.read(raw).and_then(|r| r.first(b"DATA").and_then(|d| OmodData::parse(d, Game::Starfield))) else { continue };
            for p in d.properties.iter().filter(|p| matches!(&p.property_code().to_le_bytes(), b"AACT" | b"ADMG")) {
                *avs.entry(format!("{} {}", String::from_utf8_lossy(&p.property_code().to_le_bytes()), edid_of(p.value1))).or_default() += 1;
                if edid_of(p.value1).starts_with("ENV_Resist") {
                    env.entry(edid_of(p.value1)).or_default().push(f32::from_bits(p.value2));
                }
            }
        }
        println!("armor OMOD AACT/ADMG targets: {avs:?}");
        for (k, mut v) in env {
            v.sort_by(f32::total_cmp);
            println!("{k}: min {} median {} max {}", v[0], v[v.len() / 2], v[v.len() - 1]);
        }
        let mut legendary: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for &raw in source.form_ids(b"LGDI") {
            let r = source.read(raw).unwrap();
            for row in r.first(b"BNAM").unwrap_or_default().chunks_exact(8) {
                let omod = u32_at(row, 4).unwrap();
                let d = source.read(omod).and_then(|o| o.first(b"DATA").and_then(|d| OmodData::parse(d, Game::Starfield)));
                let target = d.as_ref().map(|d| format!("{:?} ap {} star {}", d.target, edid_of(d.attach_point), u32_at(row, 0).unwrap())).unwrap_or_default();
                legendary.entry(edid_of(omod)).or_default().push(format!("{} <- {}", target, edid(&r)));
            }
        }
        println!("legendary OMODs: {}", legendary.len());
        for (k, v) in legendary.iter().take(400) {
            println!("  {k}: {} | {}", v[0], v.len());
        }
    }

    #[test]
    fn first_person_paths_and_misclassified_models() {
        let w = crate::translate::tests::world();
        let mut c = cand(b"ARMA", vec![Entry::str(b"MODL", "x.nif"), Entry::str(b"MOD4", "Meshes\\Clothes\\Gloves.nif"), Entry::str(b"MOD2", "Clothes\\Gloves.nif")]);
        post_normalize(&w, &mut c);
        assert_eq!(c.rec.subs.iter().map(|s| s.data.clone()).collect::<Vec<_>>(), vec![b"FirstPerson\\Clothes\\Gloves.nif\0".to_vec(), b"Clothes\\Gloves.nif\0".to_vec()]);
        assert_eq!(c.rec.warnings.len(), 1);
    }
}

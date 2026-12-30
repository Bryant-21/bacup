//! The order kernel's named rules: record pre-rules, per-entry rewrites and record post-rules.

use conv_core::fo4;
use conv_core::plugin::Sig;
use esp_authoring_core::plugin_runtime::compiled_schema_for_game_str;
use rustc_hash::FxHashMap;

use crate::default::relayout::FO4_TARGET_FORM_VERSION;
use crate::default::{zstring, Kind};
use crate::order::{Cx, Ent};
use crate::plan::{Def, Defs};
use crate::site::{FormKey, LStr, Site, SiteKind};
use crate::world::Warning;

/// Target struct layouts the rules need, read once from the compiled target schema.
pub(crate) struct Layouts {
    /// (record, subrecord) → the form-version-131 size of a union subrecord whose layout differs from
    /// its legacy (first) variant.
    union_sizes: FxHashMap<(Sig, Sig), usize>,
    /// IMGS `DNAM` (strength, distance, range) offsets at form version 131.
    imgs_dof: Option<(usize, usize, usize)>,
}

impl Layouts {
    pub(crate) fn new(target: &Defs) -> Self {
        let mut out = Layouts { union_sizes: FxHashMap::default(), imgs_dof: None };
        let Ok(schema) = compiled_schema_for_game_str(&target.game) else { return out };
        for (rec, defs) in &target.recs {
            let rec_s = String::from_utf8_lossy(rec);
            // Only the first definition of each signature is read.
            for (i, def) in defs.defs.iter().enumerate() {
                if def.variants.len() < 2 || defs.first(&def.sig) != Some(i as u16) {
                    continue;
                }
                let sub_s = String::from_utf8_lossy(&def.sig);
                let legacy = schema.struct_field_layout(&rec_s, &sub_s);
                let fo4 = schema.struct_field_layout_versioned(&rec_s, &sub_s, Some(FO4_TARGET_FORM_VERSION));
                let same = legacy.len() == fo4.len() && legacy.iter().zip(&fo4).all(|(a, b)| a.field_id == b.field_id && a.offset == b.offset && a.width == b.width);
                if legacy.is_empty() || fo4.is_empty() || same {
                    continue;
                }
                if let Some(size) = fo4.iter().map(|f| f.offset.saturating_add(f.width)).max() {
                    out.union_sizes.insert((*rec, def.sig), size);
                }
            }
        }
        let dnam = schema.struct_field_layout_versioned("IMGS", "DNAM", Some(FO4_TARGET_FORM_VERSION));
        let at = |id: &str| dnam.iter().find(|f| f.field_id == id && f.width == 4).map(|f| f.offset);
        if let (Some(s), Some(d), Some(r)) = (at("strength"), at("distance"), at("range")) {
            out.imgs_dof = Some((s, d, r));
        }
        out
    }
}

fn le(data: &[u8]) -> u64 {
    data.iter().take(8).rev().fold(0u64, |acc, &b| acc << 8 | u64::from(b))
}

fn is_int(kind: Kind) -> bool {
    matches!(kind, Kind::Int(_) | Kind::Uint(_))
}

/// A zstring, or a localized string resolved to text.
fn text(ent: &Ent) -> Option<String> {
    match ent.kind {
        Kind::Str => Some(zstring(&ent.data)),
        Kind::LStr => ent.sites.iter().find_map(|s| match &s.kind {
            SiteKind::LStr(LStr::Text(t)) => Some(t.clone()),
            _ => None,
        }),
        _ => None,
    }
}

fn form_ref(key: FormKey, off: u32) -> Site {
    Site { sub: 0, off, kind: SiteKind::FormRef(key) }
}

fn formid_ent(sig: Sig, key: FormKey) -> Ent {
    let site = form_ref(key, 0);
    Ent { sig, kind: Kind::FormId, data: site.placeholder().to_vec(), sites: vec![site] }
}

/// A `Uint` entry, re-encoded at the target width by the value normaliser.
fn uint_ent(sig: Sig, n: u64) -> Ent {
    Ent::new(sig, Kind::Uint(8), n.to_le_bytes().to_vec())
}

/// A FormKey, or a non-empty list of FormKeys only.
fn is_target_formid(ent: &Ent) -> bool {
    let refs = ent.sites.iter().filter(|s| matches!(s.kind, SiteKind::FormRef(_))).count();
    match ent.kind {
        Kind::FormId => refs == 1,
        Kind::FormIds => !ent.data.is_empty() && refs * 4 == ent.data.len(),
        _ => false,
    }
}

fn first_form_key(ent: &Ent) -> Option<FormKey> {
    let mut refs: Vec<&Site> = ent.sites.iter().filter(|s| matches!(s.kind, SiteKind::FormRef(_))).collect();
    refs.sort_by_key(|s| s.off);
    refs.first().map(|s| match s.kind {
        SiteKind::FormRef(k) => k,
        _ => unreachable!(),
    })
}

pub(crate) fn set_u32_count(ent: &mut Ent, n: u32) {
    match ent.kind {
        Kind::Int(w) | Kind::Uint(w) => {
            ent.data = u64::from(n).to_le_bytes()[..w as usize].to_vec();
        }
        Kind::Fitted | Kind::Hand(_) if ent.data.len() >= 4 => ent.data[..4].copy_from_slice(&n.to_le_bytes()),
        k if k.is_bytes() && ent.data.len() >= 4 => ent.data[..4].copy_from_slice(&n.to_le_bytes()),
        k if k.is_bytes() => ent.data = n.to_le_bytes().to_vec(),
        _ => *ent = uint_ent(ent.sig, u64::from(n)),
    }
}

pub(crate) fn pre_rules(cx: &Cx<'_>, ents: &mut Vec<Ent>, warnings: &mut Vec<Warning>) {
    legacy_actor_core(cx, ents);
    legacy_armor_core(cx, ents, warnings);
    form_version_union_bytes(cx, ents);
    fo76_imgs_hdr_to_hnam(cx, ents);
    fo76_imgs_dof_to_dnam(cx, ents);
    imgs_lut_paths(cx, ents);
    race_subgraph_paths(cx, ents);
    generated_additive_race_tints(cx, ents);
    empty_leveled_item_override_name(cx, ents);
    unsupported_qust_condition_groups(cx, ents);
    if cx.rec == *b"PACK" {
        synthesize_missing_event_topics(ents);
    }
}

const LEGACY_ACBS_CODEC: &str = "struct:I,H,H,H,H,H,H,f,h,H";
const LEGACY_AIDT_CODEC: &str = "struct:B,B,B,B,B,B,B,B,I,b,B,b,B,i";
const FO4_SPECIAL_AVIF_FIRST: u32 = 0x2C2;

#[derive(Clone, Copy, PartialEq, Eq)]
enum LegacyActor {
    Npc,
    Creature,
}

fn legacy_actor_source(cx: &Cx<'_>) -> Option<LegacyActor> {
    let codec = |sig: &Sig| cx.src_def(sig).and_then(|d| d.codec.as_deref());
    if codec(b"ACBS") != Some(LEGACY_ACBS_CODEC) || codec(b"AIDT") != Some(LEGACY_AIDT_CODEC) {
        return None;
    }
    match &cx.shape_rec {
        b"NPC_" => Some(LegacyActor::Npc),
        b"CREA" => Some(LegacyActor::Creature),
        _ => None,
    }
}

/// FNV/FO3 NPC_/CREA actor core: ACBS and AIDT relaid to FO4, the SPECIAL attributes of `DATA` as PRPS.
fn legacy_actor_core(cx: &Cx<'_>, ents: &mut Vec<Ent>) {
    if cx.rec != *b"NPC_" {
        return;
    }
    let Some(kind) = legacy_actor_source(cx) else { return };
    let child_race = FormKey { plugin: cx.k.fallout4, local: FO4_HUMAN_CHILD_RACE };
    let child = ents.iter().find(|e| e.sig == *b"RNAM").and_then(first_form_key) == Some(child_race);
    for e in ents.iter_mut().filter(|e| e.kind.is_bytes()) {
        match (&e.sig, e.data.len()) {
            (b"ACBS", 24) => {
                e.data = relayout_legacy_acbs(&e.data, kind);
                if kind == LegacyActor::Npc && !child {
                    let xp = legacy_person_xp(&e.data);
                    e.data[4..6].copy_from_slice(&xp.to_le_bytes());
                }
            }
            (b"AIDT", 20) => e.data = relayout_legacy_aidt(&e.data),
            _ => {}
        }
    }
    let fallout4 = cx.k.fallout4;
    let has_special = |e: &Ent| e.sites.iter().any(|s| matches!(s.kind, SiteKind::FormRef(k) if k.plugin == fallout4 && k.local == FO4_SPECIAL_AVIF_FIRST));
    // The legacy rules may already have written PRPS rows (the NPC_ skill values): SPECIAL goes after them.
    let existing = ents.iter().position(|e| e.sig == *b"PRPS");
    if existing.is_some_and(|at| has_special(&ents[at]) || ents[at].kind != Kind::Fitted) {
        return;
    }
    let offset = if kind == LegacyActor::Npc { 4 } else { 10 };
    let Some(attributes) = ents.iter().filter(|e| e.sig == *b"DATA" && e.kind.is_bytes()).find_map(|e| e.data.get(offset..offset + 7).map(<[u8]>::to_vec)) else { return };
    let mut prps = existing.map_or_else(|| Ent::new(*b"PRPS", Kind::Fitted, Vec::with_capacity(56)), |at| ents.remove(at));
    for (i, value) in attributes.into_iter().enumerate() {
        let site = form_ref(FormKey { plugin: cx.k.fallout4, local: FO4_SPECIAL_AVIF_FIRST + i as u32 }, prps.data.len() as u32);
        prps.data.extend_from_slice(&site.placeholder());
        prps.data.extend_from_slice(&f32::from(value).to_le_bytes());
        prps.sites.push(site);
    }
    ents.push(prps);
}

fn relayout_legacy_acbs(raw: &[u8], kind: LegacyActor) -> Vec<u8> {
    const ESSENTIAL: u32 = 0x2;
    const RESPAWN: u32 = 0x8;
    const PC_LEVEL_MULT: u32 = 0x80;
    const FEMALE: u32 = 0x1;
    const CHARGEN_PRESET: u32 = 0x4;
    const AUTO_CALC: u32 = 0x10;
    const NO_BLOOD_DECAL: u32 = 0x1000;
    const IS_GHOST: u32 = 0x2000_0000;
    const INVULNERABLE: u32 = 0x8000_0000;
    const DOES_NOT_BLEED: u32 = 0x0001_0000;
    let source = u32::from_le_bytes(raw[0..4].try_into().unwrap());
    let mut flags = source & (ESSENTIAL | RESPAWN | PC_LEVEL_MULT);
    flags |= match kind {
        LegacyActor::Npc => source & (FEMALE | CHARGEN_PRESET | AUTO_CALC),
        LegacyActor::Creature => source & (IS_GHOST | INVULNERABLE),
    };
    if source & NO_BLOOD_DECAL != 0 {
        flags |= DOES_NOT_BLEED;
    }
    let mut out = vec![0u8; 20];
    out[0..4].copy_from_slice(&flags.to_le_bytes());
    out[6..8].copy_from_slice(&raw[8..10]);
    out[8..10].copy_from_slice(&raw[10..12]);
    out[10..12].copy_from_slice(&raw[12..14]);
    out[12..14].copy_from_slice(&raw[20..22]);
    let template_flags = u16::from_le_bytes(raw[22..24].try_into().unwrap()) & 0x03FF;
    out[14..16].copy_from_slice(&template_flags.to_le_bytes());
    out
}

/// Half of what FNV/FO3 pay for a person of this level (`iXPLevelKillNPC*`, `iXPRewardKillNPC*`; their level steps cost
/// twice FO4's), never below the level itself, which is what converted creatures pay. FO4's people races are worth 0, so
/// without it the kill pays nothing. Same as `PersonXpRules.h` in B21_LegendsOfTheWasteland.
fn legacy_person_xp(fo4_acbs: &[u8]) -> i16 {
    const PC_LEVEL_MULT: u32 = 0x80;
    let word = |at: usize| u16::from_le_bytes([fo4_acbs[at], fo4_acbs[at + 1]]);
    let flags = u32::from_le_bytes(fo4_acbs[0..4].try_into().unwrap());
    let level = if flags & PC_LEVEL_MULT != 0 { word(8) } else { word(6) };
    let reward = match level {
        0..=1 => 5,
        2..=7 => 10,
        8..=10 => 15,
        _ => 25,
    };
    i16::try_from(level).unwrap_or(i16::MAX).max(reward)
}

fn relayout_legacy_aidt(raw: &[u8]) -> Vec<u8> {
    let mut out = vec![0u8; 24];
    out[0] = raw[0].min(3);
    out[1] = raw[1].min(4);
    out[2] = raw[2];
    out[3] = 3;
    out[5] = (raw[14] as i8).clamp(0, 2) as u8;
    out[6] = u8::from(raw[15] != 0);
    let aggro_radius = i32::from_le_bytes(raw[16..20].try_into().unwrap()).max(0) as u32;
    for at in [8, 12, 16] {
        out[at..at + 4].copy_from_slice(&aggro_radius.to_le_bytes());
    }
    out
}

const FO4_HUMAN_RACE: u32 = 0x0001_3746;
const FO4_HUMAN_CHILD_RACE: u32 = 0x0011_D83F;
const FNV_ARMOR_DNAM_CODEC: &str = "struct:h,B,B,f,H,B,B";
const FO3_ARMOR_DNAM_CODEC: &str = "struct:h,H";
const WARN_ETYP: &str = "legacy_armor_numeric_etyp_dropped";
const WARN_MATERIALS: &str = "legacy_armor_alternate_textures_require_mswp_synthesis";

#[derive(Clone, Copy, PartialEq, Eq)]
enum LegacyArmor {
    Armor,
    Addon,
}

fn legacy_armor_source(cx: &Cx<'_>) -> Option<LegacyArmor> {
    let codec = |sig: &Sig| cx.src_def(sig).and_then(|d| d.codec.as_deref());
    if codec(b"BMDT") != Some("struct:I,B,B,B,B") {
        return None;
    }
    match &cx.shape_rec {
        b"ARMO" if codec(b"DATA") == Some("struct:i,i,f") => Some(LegacyArmor::Armor),
        b"ARMA" => Some(LegacyArmor::Addon),
        _ => None,
    }
}

fn push_warning(warnings: &mut Vec<Warning>, kind: &'static str) {
    let w = Warning::new(kind, "");
    if !warnings.contains(&w) {
        warnings.push(w);
    }
}

/// FNV/FO3 ARMO/ARMA: biped flags to BOD2, DATA relaid, DNAM to FNAM/DAMA, BIPL to an addon row,
/// human RNAM, default ARMA DNAM; legacy-only members dropped.
fn legacy_armor_core(cx: &Cx<'_>, ents: &mut Vec<Ent>, warnings: &mut Vec<Warning>) {
    let Some(kind) = legacy_armor_source(cx) else { return };
    if cx.rec != *(if kind == LegacyArmor::Armor { b"ARMO" } else { b"ARMA" }) {
        return;
    }
    let has = |ents: &[Ent], sig: &Sig| ents.iter().any(|e| e.sig == *sig);
    let markers: &[&Sig] = if kind == LegacyArmor::Armor { &[b"BOD2", b"FNAM", b"DAMA"] } else { &[b"BOD2", b"RNAM"] };
    if !has(ents, b"BMDT") && markers.iter().any(|m| has(ents, m)) {
        return;
    }
    let biped_flags = ents.iter().find(|e| e.sig == *b"BMDT").and_then(|e| (e.kind.is_bytes() && e.data.len() >= 4).then(|| u32::from_le_bytes(e.data[0..4].try_into().unwrap())));
    let human = FormKey { plugin: cx.k.fallout4, local: FO4_HUMAN_RACE };
    match kind {
        LegacyArmor::Armor => legacy_armo(cx, ents, warnings),
        LegacyArmor::Addon => {
            let mut dropped_materials = false;
            ents.retain(|e| match &e.sig {
                b"BMDT" | b"DATA" | b"DNAM" | b"ETYP" => false,
                b"MO2S" | b"MO3S" | b"MO4S" | b"MO5S" if !is_target_formid(e) => {
                    dropped_materials = true;
                    false
                }
                _ => true,
            });
            if !has(ents, b"RNAM") {
                ents.push(formid_ent(*b"RNAM", human));
            }
            if !has(ents, b"DNAM") {
                ents.push(Ent::new(*b"DNAM", Kind::Bytes, vec![0; 12]));
            }
            if dropped_materials {
                push_warning(warnings, WARN_MATERIALS);
            }
        }
    }
    if let Some(flags) = biped_flags
        && !has(ents, b"BOD2")
    {
        ents.push(uint_ent(*b"BOD2", u64::from(conv_core::fo4::legacy_biped_slots(flags))));
    }
    if kind == LegacyArmor::Armor && !has(ents, b"RNAM") {
        ents.push(formid_ent(*b"RNAM", human));
    }
}

fn legacy_armo(cx: &Cx<'_>, ents: &mut Vec<Ent>, warnings: &mut Vec<Warning>) {
    let dnam_codec = cx.src_def(b"DNAM").and_then(|d| d.codec.as_deref());
    let dnam = ents.iter().find(|e| e.sig == *b"DNAM").cloned();
    let addon_list = ents.iter().find(|e| e.sig == *b"BIPL").and_then(first_form_key);
    for e in ents.iter_mut().filter(|e| e.sig == *b"DATA" && e.kind.is_bytes() && e.data.len() == 12) {
        let value = i32::from_le_bytes(e.data[0..4].try_into().unwrap());
        let health = i32::from_le_bytes(e.data[4..8].try_into().unwrap());
        let weight = f32::from_le_bytes(e.data[8..12].try_into().unwrap());
        e.data = [value.to_le_bytes(), weight.to_le_bytes(), (health.max(0) as u32).to_le_bytes()].concat();
        e.kind = Kind::Bytes;
    }
    let (mut dropped_materials, mut dropped_etyp) = (false, false);
    ents.retain(|e| match &e.sig {
        b"BMDT" | b"DNAM" | b"BIPL" => false,
        b"ETYP" if !is_target_formid(e) => {
            dropped_etyp = true;
            false
        }
        b"MODL" if !is_target_formid(e) => false,
        b"MO2S" | b"MO3S" | b"MO4S" | b"MO5S" if !is_target_formid(e) => {
            dropped_materials = true;
            false
        }
        _ => true,
    });
    if let Some(addon) = addon_list {
        ents.push(uint_ent(*b"INDX", 0));
        ents.push(formid_ent(*b"MODL", addon));
    }
    if matches!(dnam_codec, Some(FNV_ARMOR_DNAM_CODEC | FO3_ARMOR_DNAM_CODEC))
        && let Some(dnam) = dnam.filter(|d| d.kind.is_bytes())
    {
        let threshold = if dnam_codec == Some(FNV_ARMOR_DNAM_CODEC) { dnam.data.get(4..8) } else { None };
        let threshold = threshold.map_or(0.0, |b| f32::from_le_bytes(b.try_into().unwrap()));
        let rating = dnam.data.get(..2).map_or(0, |b| conv_core::fo4::legacy_armor_rating(i16::from_le_bytes(b.try_into().unwrap()), threshold));
        if rating > 0 {
            if !ents.iter().any(|e| e.sig == *b"FNAM") {
                let mut fnam = vec![0u8; 8];
                fnam[0..2].copy_from_slice(&rating.to_le_bytes());
                ents.push(Ent::new(*b"FNAM", Kind::Bytes, fnam));
            }
            if !ents.iter().any(|e| e.sig == *b"DAMA") {
                let site = form_ref(FormKey { plugin: cx.k.fallout4, local: conv_core::fo4::DT_ENERGY }, 0);
                let data = [site.placeholder(), u32::from(rating).to_le_bytes()].concat();
                ents.push(Ent { sig: *b"DAMA", kind: Kind::Fitted, data, sites: vec![site] });
            }
        }
    }
    if dropped_etyp {
        push_warning(warnings, WARN_ETYP);
    }
    if dropped_materials {
        push_warning(warnings, WARN_MATERIALS);
    }
}


/// Raw bytes of a union member whose FO4 (form version 131) layout is shorter than its legacy one.
fn form_version_union_bytes(cx: &Cx<'_>, ents: &mut [Ent]) {
    for e in ents.iter_mut().filter(|e| e.kind.is_bytes()) {
        if cx.trd.first(&e.sig).is_none() {
            continue;
        }
        if let Some(&size) = cx.k.layouts.union_sizes.get(&(cx.rec, e.sig)) {
            e.data.truncate(size);
        }
    }
}

fn is_fo76_imgs(cx: &Cx<'_>) -> bool {
    cx.srd.is_some() && cx.shape_rec == *b"IMGS" && cx.src_def(b"ENAM").is_some_and(|d| d.field_defs.iter().any(|f| f.id == "auto_exposure_max"))
}

fn f32s(data: &[u8]) -> Vec<f32> {
    data.chunks_exact(4).map(|c| f32::from_le_bytes(c.try_into().unwrap())).collect()
}

/// FO76 IMGS HDR (ENAM/FNAM/GNAM) → FO4 HNAM, with FO76's physical exterior units brought to FO4's.
fn fo76_imgs_hdr_to_hnam(cx: &Cx<'_>, ents: &mut [Ent]) {
    if cx.rec != *b"IMGS" || !is_fo76_imgs(cx) || cx.trd.first(b"HNAM").is_none() {
        return;
    }
    for e in ents.iter_mut().filter(|e| matches!(&e.sig, b"ENAM" | b"FNAM" | b"GNAM") && e.kind.is_bytes()) {
        if let Some(hnam) = fo76_hdr_to_hnam(&e.data) {
            e.sig = *b"HNAM";
            e.data = hnam;
            e.kind = Kind::Bytes;
        }
    }
}

fn fo76_hdr_to_hnam(raw: &[u8]) -> Option<Vec<u8>> {
    let src = f32s(raw);
    if src.len() < 9 {
        return None;
    }
    let read = |i: usize, fallback: f32| src.get(i).copied().filter(|v| v.is_finite()).unwrap_or(fallback);
    let physical = read(6, 0.0).abs() > 20.0;
    let bloom_floor = if physical { 0.2 } else { 0.1 };
    let sun_floor = if physical { 4.5 } else { 1.8 };
    let sky_floor = if physical { 2.4 } else { 1.5 };
    let (max, min) = if physical {
        ev100_window_to_fo4_exposure(read(4, 6.0), read(5, 2.0))
    } else {
        (positive_or(read(4, 3.25), 3.25), positive_or(read(5, 1.6), 1.6))
    };
    let values = [
        read(0, 3.0),
        read(1, 0.02),
        read(2, 0.5),
        positive_or(read(3, bloom_floor), bloom_floor),
        max,
        min,
        scale_or_floor(read(6, sun_floor), sun_floor),
        scale_or_floor(read(7, sky_floor), sky_floor),
        read(8, 0.18),
    ];
    Some(values.iter().flat_map(|v| v.to_le_bytes()).collect())
}

/// FO76 auto-exposure limits are EV100; FO4 reads linear multipliers (F4FS exterior meter calibration).
fn ev100_window_to_fo4_exposure(max_ev: f32, min_ev: f32) -> (f32, f32) {
    let exposure = |ev: f32| 1.6 * (1.0 / 1.2) * (300.0 / 4.5) / ev.exp2();
    (exposure(max_ev.min(min_ev)), exposure(max_ev.max(min_ev)))
}

fn positive_or(v: f32, floor: f32) -> f32 {
    if v.is_finite() && v > 0.0 { v } else { floor }
}

fn scale_or_floor(v: f32, floor: f32) -> f32 {
    positive_or(if v.abs() > 20.0 { v / 100.0 } else { v }, floor).max(floor)
}

/// FO76 depth of field outside FO4's envelope: strength capped at 1.5, a zero range set to 3500.
fn fo76_imgs_dof_to_dnam(cx: &Cx<'_>, ents: &mut [Ent]) {
    if cx.rec != *b"IMGS" || !is_fo76_imgs(cx) {
        return;
    }
    let Some((s_at, d_at, r_at)) = cx.k.layouts.imgs_dof else { return };
    let read = |d: &[u8], at: usize| d.get(at..at + 4).map(|b| f32::from_le_bytes(b.try_into().unwrap())).filter(|v| v.is_finite());
    for e in ents.iter_mut().filter(|e| e.sig == *b"DNAM" && e.kind.is_bytes()) {
        let (Some(strength), Some(distance), Some(range)) = (read(&e.data, s_at), read(&e.data, d_at), read(&e.data, r_at)) else { continue };
        if strength <= 0.0 && distance <= 0.0 {
            continue;
        }
        e.data[s_at..s_at + 4].copy_from_slice(&strength.min(1.5).to_le_bytes());
        if range <= 0.0 {
            e.data[r_at..r_at + 4].copy_from_slice(&3500.0f32.to_le_bytes());
        }
    }
}

fn str_bytes(e: &Ent) -> &[u8] {
    let end = e.data.iter().position(|&b| b == 0).unwrap_or(e.data.len());
    &e.data[..end]
}

fn set_str_bytes(e: &mut Ent, text: &[u8]) {
    e.data = [text, &[0]].concat();
}

/// IMGS TX00 LUT paths: `/` → `\`, a leading `data\textures\` or `textures\` dropped.
fn imgs_lut_paths(cx: &Cx<'_>, ents: &mut [Ent]) {
    if cx.rec != *b"IMGS" || cx.srd.is_none() || cx.shape_rec != *b"IMGS" {
        return;
    }
    for e in ents.iter_mut().filter(|e| e.sig == *b"TX00" && e.kind == Kind::Str) {
        let path: Vec<u8> = str_bytes(e).iter().map(|&b| if b == b'/' { b'\\' } else { b }).collect();
        let strip = |p: &[u8], prefix: &[u8]| (p.len() >= prefix.len() && p[..prefix.len()].eq_ignore_ascii_case(prefix)).then(|| p[prefix.len()..].to_vec());
        let stripped = strip(&path, b"data\\textures\\").or_else(|| strip(&path, b"textures\\")).unwrap_or(path);
        if stripped != str_bytes(e) {
            set_str_bytes(e, &stripped);
        }
    }
}

/// Translated RACE SGNM/SAPT paths lose trailing ASCII whitespace and control characters.
fn race_subgraph_paths(cx: &Cx<'_>, ents: &mut [Ent]) {
    if cx.srd.is_none() || cx.rec != *b"RACE" {
        return;
    }
    for e in ents.iter_mut().filter(|e| matches!(&e.sig, b"SGNM" | b"SAPT") && e.kind == Kind::Str) {
        let path = str_bytes(e);
        let end = path.iter().rposition(|b| !(b.is_ascii_whitespace() || b.is_ascii_control())).map_or(0, |i| i + 1);
        if end != path.len() {
            let trimmed = path[..end].to_vec();
            set_str_bytes(e, &trimmed);
        }
    }
}

/// Generated additive races (EditorID `*raceadditive*`) lose their tint tables.
fn generated_additive_race_tints(cx: &Cx<'_>, ents: &mut Vec<Ent>) {
    if cx.rec != *b"RACE" || !ents.iter().any(|e| e.sig == *b"SADD") {
        return;
    }
    let additive = |e: &Ent| {
        let name = match e.kind {
            Kind::Str => zstring(&e.data),
            k if k.is_bytes() => match std::str::from_utf8(&e.data) {
                Ok(s) => s.to_string(),
                Err(_) => return false,
            },
            _ => return false,
        };
        let name = name.trim_matches('\0').to_ascii_lowercase();
        name.contains("raceadditive") || name.contains("race_additive")
    };
    if !ents.iter().any(|e| e.sig == *b"EDID" && additive(e)) {
        return;
    }
    strip_unsupported_race_tint_tables(ents);
}

pub(crate) fn strip_unsupported_race_tint_tables(ents: &mut Vec<Ent>) {
    let mut in_tint_row = false;
    ents.retain(|e| match &e.sig {
        b"TINL" => false,
        b"TTGP" | b"TETI" | b"TTEF" | b"TTET" | b"TTEB" | b"TTEC" | b"TTED" | b"TTGE" => {
            in_tint_row = true;
            false
        }
        b"CTDA" | b"CTDT" | b"CIS1" | b"CIS2" if in_tint_row => false,
        _ => {
            in_tint_row = false;
            true
        }
    });
}

/// FO76 LVLI `ONAM` with string id 0 reads as `""`; FO4 spells "no override" as no ONAM.
fn empty_leveled_item_override_name(cx: &Cx<'_>, ents: &mut Vec<Ent>) {
    if cx.rec != *b"LVLI" {
        return;
    }
    ents.retain(|e| e.sig != *b"ONAM" || text(e).is_none_or(|t| !t.is_empty()));
}

/// FO76 QUST header condition groups after the second `NEXT` have no FO4 slot.
fn unsupported_qust_condition_groups(cx: &Cx<'_>, ents: &mut Vec<Ent>) {
    if cx.rec != *b"QUST" || cx.trd.defs.iter().filter(|d| d.sig == *b"NEXT").count() != 1 {
        return;
    }
    let (mut group, mut in_header) = (0, true);
    ents.retain(|e| {
        if matches!(&e.sig, b"INDX" | b"QSDT" | b"QOBJ" | b"NNAM" | b"QSTA" | b"ANAM" | b"ALST" | b"ALLS" | b"ALCS") {
            in_header = false;
        }
        if !in_header {
            return true;
        }
        if e.sig == *b"NEXT" {
            group += 1;
        }
        !(group > 1 && matches!(&e.sig, b"NEXT" | b"CTDA" | b"CTDT" | b"CIS1" | b"CIS2"))
    });
}

/// FNV/FO3 and Skyrim layouts FO4 widened.
pub(crate) fn legacy_layout(cx: &Cx<'_>, ent: Ent, src: Option<&Def>, tgt: &Def) -> Ent {
    // The legacy schemas omit ACHR XOWN; the record stores the REFR owner FormID.
    let src = src.or_else(|| {
        let refr = cx.k.source.as_deref()?.rec(b"REFR")?;
        (cx.shape_rec == *b"ACHR" && ent.sig == *b"XOWN").then(|| refr.first(b"XOWN").map(|i| refr.def(i))).flatten()
    });
    let (Some(_), Some(src)) = (cx.srd, src) else { return ent };
    // A lowered legacy ACRE is laid out as the ACHR it became.
    let rec = if cx.shape_rec == *b"ACRE" { b"ACHR" } else { &cx.shape_rec };
    if cx.k.target.rec(rec).is_none() {
        return ent;
    }
    let sub = &tgt.sig;
    let (sc, tc) = (src.codec.as_deref(), tgt.codec.as_deref());
    let bytes = ent.kind.is_bytes();
    match (rec, sub, sc, tc) {
        (b"REFR" | b"ACHR", b"XLKR", Some("formid"), Some("struct:I,I")) => {
            if bytes && ent.data.len() == 4 {
                return Ent { data: [&[0u8; 4][..], &ent.data].concat(), ..ent };
            }
            if ent.kind == Kind::FormId {
                let sites = ent.sites.iter().map(|s| Site { off: s.off + 4, ..s.clone() }).collect();
                return Ent { kind: Kind::Fitted, data: [&[0u8; 4][..], &ent.data].concat(), sites, ..ent };
            }
        }
        (b"REFR" | b"ACHR" | b"PGRE" | b"CELL", b"XOWN", Some("formid"), Some("struct:I,B,B,B,B,B,B,B,B")) => {
            if bytes && matches!(ent.data.len(), 4 | 5) {
                let mut data = vec![0u8; 12];
                data[..4].copy_from_slice(&ent.data[..4]);
                return Ent { data, ..ent };
            }
            if ent.kind == Kind::FormId {
                let mut data = ent.data[..4].to_vec();
                data.resize(4 + tgt.field_defs.len().saturating_sub(1), 0);
                return Ent { kind: Kind::Fitted, data, ..ent };
            }
        }
        (b"REFR", b"XPRM", Some("struct:f,f,f,f,f,f,f,I"), Some("struct:f,f,f,f,f,f,f,I")) if bytes && ent.data.len() == 16 => {
            let one = 1.0f32.to_le_bytes();
            let data = [&ent.data[..12], &one, &one, &one, &one, &ent.data[12..16]].concat();
            return Ent { data, ..ent };
        }
        // Portal (room, room) pairs: as an array its null exterior side encodes as nothing and the row truncates.
        (b"REFR", b"XPOD", Some("formid_array"), Some("array_struct:I,I")) if ent.kind == Kind::FormIds && ent.data.len() % 8 == 0 => {
            return Ent { kind: Kind::Fitted, ..ent };
        }
        (b"NOTE", b"DATA", Some("uint8"), Some("struct:I,f")) => {
            if bytes && ent.data.len() == 4 {
                return Ent { data: vec![ent.data[0], 0, 0, 0, 0, 0, 0, 0], ..ent };
            }
            if let Kind::Uint(_) = ent.kind {
                let note = (le(&ent.data) & 0xFF) as u32;
                return Ent { kind: Kind::Fitted, data: [note.to_le_bytes(), 0f32.to_le_bytes()].concat(), sites: Vec::new(), ..ent };
            }
        }
        _ => {}
    }
    ent
}

fn fields_are(def: &Def, ids: &[&str]) -> bool {
    def.fields.len() == ids.len() && def.fields.iter().zip(ids).all(|(f, id)| f.0 == *id)
}

/// The FO76 raw rewrites that run before the generic rules.
pub(crate) fn fo76_raw_rewrite(raw: &[u8], src: Option<&Def>, tgt: &Def) -> Option<Vec<u8>> {
    let src = src?;
    // Magic EFIT: FO76 leads with the effect id.
    if tgt.sig == *b"EFIT" && fields_are(tgt, &["magnitude", "area", "duration"]) {
        match raw.len() {
            12 if fields_are(src, &["effect_id", "magnitude", "area", "duration"]) => return Some([&raw[4..8], &[0; 4][..], &raw[8..12]].concat()),
            16.. => return Some(raw[4..16].to_vec()),
            _ => {}
        }
    }
    // ALCH ENIT: the FO4 prefix, flags limited to the shared ones.
    if tgt.sig == *b"ENIT"
        && fields_are(src, &["value", "flags", "addiction", "addiction_chance", "sound_consume", "health", "spoiled", "is_canned", "canned_item_base"])
        && fields_are(tgt, &["value", "flags", "addiction", "addiction_chance", "sound_consume"])
        && raw.len() >= 20
    {
        let mut out = raw[..20].to_vec();
        let flags = u32::from_le_bytes(out[4..8].try_into().unwrap()) & 0x0003_0003;
        out[4..8].copy_from_slice(&flags.to_le_bytes());
        return Some(out);
    }
    // QUST QSTA: FO76 area flags feed the objective-area phase; they have no FO4 QSTA meaning.
    let split_area_flags = fields_are(src, &["alias", "target_flags", "area_flags", "keyword", "radius"]);
    if tgt.sig == *b"QSTA"
        && (split_area_flags || fields_are(src, &["alias", "target_flags", "keyword", "radius"]))
        && fields_are(tgt, &["alias", "flags", "keyword"])
        && raw.len() >= 14
    {
        let flags = if split_area_flags { u32::from(raw[4]) } else { u32::from(u16::from_le_bytes([raw[4], raw[5]])) };
        return Some([&raw[0..4], &flags.to_le_bytes()[..], &raw[6..10]].concat());
    }
    // RFCT DATA: FO4 has a shader where FO76 has an unused word.
    if tgt.sig == *b"DATA" && fields_are(src, &["effect_art", "unused", "flags"]) && fields_are(tgt, &["effect_art", "shader", "flags"]) {
        match raw.len() {
            4 => return Some([&raw[0..4], &[0; 8][..]].concat()),
            8 => return Some([&raw[0..4], &[0; 4][..], &raw[4..8]].concat()),
            _ => {}
        }
    }
    None
}

/// After the walk, before the loader-shape check: legacy patrol rows get their INAM/PDTO placeholders.
pub(crate) fn post_walk(cx: &Cx<'_>, out: &mut Vec<Ent>) {
    let legacy_patrol = matches!(&cx.rec, b"ACHR" | b"REFR")
        && cx.srd.is_some_and(|s| s.defs.iter().any(|d| d.sig == *b"SCHR" && d.scope.as_deref() == Some("patrol_data")))
        && cx.trd.defs.iter().any(|d| d.sig == *b"PDTO" && matches!(d.scope.as_deref(), Some("patrol" | "patrol_data")));
    if legacy_patrol {
        synthesize_missing_patrol_placeholders(out);
    }
    if matches!(&cx.rec, b"ACHR" | b"REFR") {
        // A kept null patrol idle may be a 2-byte source payload (FO76/Starfield): write 4 zero bytes.
        for e in out.iter_mut().filter(|e| e.sig == *b"INAM" && e.kind == Kind::None) {
            e.data = vec![0; 4];
        }
    }
}

/// FO4's `PackageEventAction::Load` reads an event's chunks until its PDTO (or a TNAM it takes as a
/// `TESTopic*`): an event without one runs past the record, and a later TNAM crashes the load. Skyrim
/// ends a topicless event with a null TNAM, which the translation drops. Before the walk, so a later
/// event's PDTO is not pulled forward into this one.
fn synthesize_missing_event_topics(ents: &mut Vec<Ent>) {
    let is_event = |e: &Ent| matches!(&e.sig, b"POBA" | b"POEA" | b"POCA");
    let mut i = 0;
    while i < ents.len() {
        if !is_event(&ents[i]) {
            i += 1;
            continue;
        }
        let mut end = i + 1;
        while end < ents.len() && !is_event(&ents[end]) {
            end += 1;
        }
        if !ents[i..end].iter().any(|e| e.sig == *b"PDTO") {
            let at = ents[i..end].iter().position(|e| e.sig == *b"INAM").map_or(i + 1, |o| i + o + 1);
            ents.insert(at, Ent::new(*b"PDTO", Kind::Bytes, vec![0; 8]));
            end += 1;
        }
        i = end;
    }
}

fn synthesize_missing_patrol_placeholders(ents: &mut Vec<Ent>) {
    let mut start = 0;
    while start < ents.len() {
        if ents[start].sig != *b"XPRD" {
            start += 1;
            continue;
        }
        let mut end = start + 1;
        while end < ents.len() && matches!(&ents[end].sig, b"XPPA" | b"INAM" | b"PDTO") {
            end += 1;
        }
        let has = |ents: &[Ent], end: usize, sig: &Sig| ents[start..end].iter().any(|e| e.sig == *sig);
        if !has(ents, end, b"XPPA") {
            start = end;
            continue;
        }
        if !has(ents, end, b"INAM") {
            let at = ents[start..end].iter().position(|e| e.sig == *b"PDTO").map_or(end, |i| start + i);
            ents.insert(at, Ent::new(*b"INAM", Kind::Bytes, vec![0; 4]));
            end += 1;
        }
        if !has(ents, end, b"PDTO") {
            ents.insert(end, Ent::new(*b"PDTO", Kind::Bytes, vec![0; 8]));
            end += 1;
        }
        start = end;
    }
}

fn row_size(codec: Option<&str>) -> Option<usize> {
    crate::default::value::fixed_size(&format!("struct:{}", codec?.strip_prefix("array_struct:")?))
}

fn is_list(kind: Kind) -> bool {
    matches!(kind, Kind::FormIds | Kind::Hand(_) | Kind::Fitted)
}

fn imad_dnam_count_offset(sig: &Sig) -> Option<usize> {
    if sig[1..] == *b"IAD" {
        return match sig[0] {
            0x00..=0x14 => Some(8 + usize::from(sig[0]) * 8),
            0x40..=0x54 => Some(12 + usize::from(sig[0] - 0x40) * 8),
            _ => None,
        };
    }
    Some(match sig {
        b"TNAM" => 176,
        b"BNAM" => 180,
        b"VNAM" => 184,
        b"RNAM" => 188,
        b"SNAM" => 192,
        b"UNAM" => 196,
        b"WNAM" => 212,
        b"XNAM" => 216,
        b"YNAM" => 220,
        b"NAM1" => 228,
        b"NAM2" => 232,
        b"NAM3" => 236,
        b"NAM4" => 240,
        b"NAM5" => 244,
        b"NAM6" => 248,
        _ => return None,
    })
}

/// Loader shapes: the reason to drop the record, if FO4 would misread it.
pub(crate) fn unsafe_fo4_loader_shape(cx: &Cx<'_>, ents: &[Ent]) -> Option<&'static str> {
    if cx.rec == *b"IMAD" {
        // Required runtime arrays: present, non-empty, whole rows.
        for def in cx.trd.defs.iter().filter(|d| d.required && d.codec.as_deref().is_some_and(|c| c.starts_with("array_struct:"))) {
            let Some(row) = row_size(def.codec.as_deref()) else { continue };
            let mut found = false;
            for e in ents.iter().filter(|e| e.sig == def.sig) {
                found = true;
                let safe = if e.kind.is_bytes() { !e.data.is_empty() && e.data.len().is_multiple_of(row) } else { is_list(e.kind) && !e.data.is_empty() };
                if !safe {
                    return Some("required FO4 IMAD runtime array is missing, empty, or has an invalid row stride");
                }
            }
            if !found {
                return Some("required FO4 IMAD runtime array is missing, empty, or has an invalid row stride");
            }
        }
        if cx.trd.first(b"DNAM").is_some() {
            const COUNT: &str = "FO4 IMAD DNAM count is missing or does not match its runtime array row count";
            for def in cx.trd.defs.iter().filter(|d| d.codec.as_deref().is_some_and(|c| c.starts_with("array_struct:")) && imad_dnam_count_offset(&d.sig).is_some()) {
                if !def.required && !ents.iter().any(|e| e.sig == def.sig) {
                    continue;
                }
                let mut dnams = ents.iter().filter(|e| e.sig == *b"DNAM");
                let (Some(dnam), None) = (dnams.next(), dnams.next()) else { return Some(COUNT) };
                let off = imad_dnam_count_offset(&def.sig).unwrap();
                let Some(expected) = (dnam.kind.is_bytes() || is_list(dnam.kind)).then(|| dnam.data.get(off..off + 4)).flatten() else { return Some(COUNT) };
                let expected = u32::from_le_bytes(expected.try_into().unwrap()) as usize;
                let Some(row) = row_size(def.codec.as_deref()) else { return Some(COUNT) };
                let mut actual = 0usize;
                for e in ents.iter().filter(|e| e.sig == def.sig) {
                    if (e.kind.is_bytes() && e.data.len().is_multiple_of(row)) || is_list(e.kind) {
                        actual += e.data.len() / row;
                    } else {
                        return Some(COUNT);
                    }
                }
                if expected != actual {
                    return Some(COUNT);
                }
            }
        }
    }
    let (sig, size): (&Sig, usize) = match &cx.rec {
        b"LGTM" => (b"DALC", 32),
        b"MISC" => (b"DATA", 8),
        _ => return None,
    };
    let def = cx.tgt_first(sig)?;
    if crate::default::value::fixed_size_hint(None, def) != Some(size) {
        return None;
    }
    let mut found = ents.iter().filter(|e| e.sig == *sig);
    let Some(e) = found.next() else {
        return def.required.then_some("required fixed-size FO4 loader subrecord is missing");
    };
    let safe = (e.kind.is_bytes() || e.kind == Kind::Fitted) && e.data.len() == size;
    if safe && found.next().is_none() { None } else { Some("fixed-size FO4 loader subrecord has an invalid target shape") }
}

pub(crate) fn post_rules(cx: &Cx<'_>, ents: &mut Vec<Ent>) {
    coalesce_scol_duplicate_static_groups(cx, ents);
    cont_data_flags(cx, ents);
    avif_cache_flags(cx, ents);
    npc_acbs(cx, ents);
    single_height_npc(cx, ents);
    sync_ksiz_to_kwda(ents);
    sync_pack_pkcu(cx, ents);
    sync_coll_intv(cx, ents);
    pad_race_hclf(cx, ents);
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum ScolKey {
    Raw(u32),
    Key(FormKey),
}

fn scol_key(e: &Ent) -> Option<ScolKey> {
    match e.kind {
        k if k.is_bytes() && e.data.len() >= 4 => Some(ScolKey::Raw(u32::from_le_bytes(e.data[..4].try_into().unwrap()))),
        Kind::Uint(_) => Some(ScolKey::Raw(le(&e.data) as u32)),
        Kind::Int(w) => {
            let shift = 64 - 8 * u32::from(w);
            let v = ((le(&e.data) << shift) as i64) >> shift;
            (v >= 0).then_some(ScolKey::Raw(v as u32))
        }
        Kind::FormId => first_form_key(e).map(ScolKey::Key),
        _ => None,
    }
}

/// SCOL: an ONAM static listed again merges its DATA placements into the first group.
fn coalesce_scol_duplicate_static_groups(cx: &Cx<'_>, ents: &mut Vec<Ent>) {
    if cx.rec != *b"SCOL" {
        return;
    }
    let mut out: Vec<Ent> = Vec::with_capacity(ents.len());
    let mut data_at: FxHashMap<ScolKey, usize> = FxHashMap::default();
    let mut it = std::mem::take(ents).into_iter().peekable();
    while let Some(onam) = it.next() {
        if onam.sig != *b"ONAM" {
            out.push(onam);
            continue;
        }
        let key = scol_key(&onam);
        let data = if it.peek().is_some_and(|e| e.sig == *b"DATA") { it.next() } else { None };
        let Some(key) = key else {
            out.push(onam);
            out.extend(data);
            continue;
        };
        if let Some(&at) = data_at.get(&key) {
            if let Some(data) = data {
                let target = &mut out[at];
                let both_bytes = target.kind.is_bytes() && data.kind.is_bytes();
                if both_bytes || (is_list(target.kind) && is_list(data.kind)) {
                    let shift = target.data.len() as u32;
                    target.sites.extend(data.sites.into_iter().map(|s| Site { off: s.off + shift, ..s }));
                    target.data.extend_from_slice(&data.data);
                }
            }
            continue;
        }
        out.push(onam);
        if let Some(data) = data {
            data_at.insert(key, out.len());
            out.push(data);
        }
    }
    *ents = out;
}

/// CONT DATA keeps the flags FO4 has (0x07).
fn cont_data_flags(cx: &Cx<'_>, ents: &mut [Ent]) {
    if cx.rec != *b"CONT" || cx.srd.is_none() || cx.shape_rec != *b"CONT" {
        return;
    }
    let Some(e) = ents.iter_mut().find(|e| e.sig == *b"DATA") else { return };
    if is_int(e.kind) {
        // A flags-only source DATA (Starfield's uint8) would encode as a 4-byte int; FO4 reads flags u8 + weight f32.
        let flags = (le(&e.data) & 0x07) as u8;
        e.kind = Kind::Fitted;
        e.data = [&[flags][..], &0f32.to_le_bytes()].concat();
    } else if (e.kind.is_bytes() || matches!(e.kind, Kind::Fitted | Kind::Hand(_))) && !e.data.is_empty() {
        e.data[0] &= 0x07;
    }
}

/// AVIF AVFL loses "full/permanent cached" (0x10/0x20) in FO4: only `ActorValue::RegisterActorValues`
/// hands out cache slots, a plugin form keeps index -1, and `Actor::GetActorValue` indexes the cache with
/// it when the bit is set. `ActorValueInfo::Load` ignores AVFL on registered values, so overrides are safe.
fn avif_cache_flags(cx: &Cx<'_>, ents: &mut [Ent]) {
    if cx.rec != *b"AVIF" || cx.k.target.game != "fo4" {
        return;
    }
    if let Some(flags) = ents.iter_mut().find(|e| e.sig == *b"AVFL").and_then(|e| e.data.first_mut()) {
        *flags &= !0x30;
    }
}

fn fo76_source(cx: &Cx<'_>) -> bool {
    cx.srd.is_some() && cx.k.source.as_ref().is_some_and(|s| s.game == "fo76")
}

/// NPC_ ACBS: an FO76 source loses the ghost/invulnerable flags (FO76 semantics; both are valid FO4
/// flags) and essential on W05 lite allies. The template flags follow the TPTA slots in use.
/// FO3/FNV/Skyrim `NPC_` have one height (0.0 on most FO3/FNV records, which FO4's `TESNPC::Load` reads as 1.0)
/// and no Height Max. `TESNPC::GetHeight` draws a per-reference height between Min and Max, so an NPC shorter
/// than 1.0 with no Max came out at a random height up to 1.0: Max (NAM4) is written equal to Min (NAM6).
fn single_height_npc(cx: &Cx<'_>, ents: &mut Vec<Ent>) {
    if cx.rec != *b"NPC_" || cx.shape_rec != *b"NPC_" {
        return;
    }
    if legacy_actor_source(cx).is_some() {
        // FO3/FNV `NPC_` NAM4 is the impact material, never a height.
        ents.retain(|e| e.sig != *b"NAM4");
    } else if cx.src_def(b"NAM6").is_none() || cx.src_def(b"NAM4").is_some() || ents.iter().any(|e| e.sig == *b"NAM4") {
        // Only Skyrim's definition has a height and no NAM4.
        return;
    }
    let Some(at) = ents.iter().position(|e| e.sig == *b"NAM6" && e.data.len() == 4) else { return };
    if ents[at].data == [0; 4] {
        ents[at].data = 1.0f32.to_le_bytes().to_vec();
    }
    let mut max = ents[at].clone();
    max.sig = *b"NAM4";
    // FO4 order: NAM6, NAM7, NAM4.
    let after = if ents.get(at + 1).is_some_and(|e| e.sig == *b"NAM7") { at + 2 } else { at + 1 };
    ents.insert(after, max);
}

fn npc_acbs(cx: &Cx<'_>, ents: &mut [Ent]) {
    if cx.rec != *b"NPC_" || cx.srd.is_none() || !matches!(&cx.shape_rec, b"NPC_" | b"CREA") {
        return;
    }
    let fo76 = fo76_source(cx);
    let clear_essential = fo76
        && ents.iter().find(|e| e.sig == *b"EDID" && e.kind.is_bytes()).is_some_and(|e| {
            let name = &e.data[..e.data.iter().position(|&b| b == 0).unwrap_or(e.data.len())];
            name.starts_with(b"W05_LvlDenizen_") && name.ends_with(b"_or_LiteAlly")
        });
    let tpta_flags = ents.iter().find(|e| e.sig == *b"TPTA").map(|e| match e.kind {
        k if k.is_bytes() || matches!(k, Kind::Fitted | Kind::Hand(_)) => fo4::tpta_template_flags(|i| e.data.get(i * 4..i * 4 + 4).is_some_and(|s| s != [0; 4])),
        Kind::FormIds => fo4::tpta_template_flags(|i| e.sites.iter().any(|s| s.off as usize == i * 4 && matches!(s.kind, SiteKind::FormRef(k) if k.local != 0))),
        _ => 0,
    });
    for e in ents.iter_mut().filter(|e| e.sig == *b"ACBS") {
        if !e.kind.is_bytes() || e.data.len() < 16 {
            continue;
        }
        let mut flags = u32::from_le_bytes(e.data[..4].try_into().unwrap());
        if fo76 {
            flags &= !(0x2000_0000 | 0x8000_0000);
            if clear_essential {
                flags &= !0x2;
            }
        }
        e.data[..4].copy_from_slice(&flags.to_le_bytes());
        let current = u16::from_le_bytes(e.data[14..16].try_into().unwrap());
        if let Some(t) = fo4::acbs_template_flags(tpta_flags, current, fo76) {
            e.data[14..16].copy_from_slice(&t.to_le_bytes());
        }
        break;
    }
}

fn sync_ksiz_to_kwda(ents: &mut Vec<Ent>) {
    let Some(expected) = ents.iter().find(|e| e.sig == *b"KWDA").and_then(|e| match e.kind {
        k if k.is_bytes() && e.data.len().is_multiple_of(4) => Some((e.data.len() / 4) as u32),
        Kind::FormIds => Some((e.data.len() / 4) as u32),
        _ => None,
    }) else {
        return;
    };
    // The CK writes no keyword block for a record without keywords.
    if expected == 0 {
        ents.retain(|e| !matches!(&e.sig, b"KSIZ" | b"KWDA"));
        return;
    }
    if let Some(e) = ents.iter_mut().find(|e| e.sig == *b"KSIZ") {
        match e.kind {
            Kind::Int(_) | Kind::Uint(_) => set_u32_count(e, expected),
            k if k.is_bytes() && e.data.len() >= 4 => e.data[..4].copy_from_slice(&expected.to_le_bytes()),
            _ => {}
        }
    }
}

fn sync_pack_pkcu(cx: &Cx<'_>, ents: &mut [Ent]) {
    if cx.rec != *b"PACK" {
        return;
    }
    let Some(at) = ents.iter().position(|e| e.sig == *b"PKCU") else { return };
    let end = ents[at + 1..].iter().position(|e| e.sig == *b"XNAM").map_or(ents.len(), |i| at + 1 + i);
    let inputs = ents[at + 1..end].iter().filter(|e| e.sig == *b"ANAM").count();
    set_u32_count(&mut ents[at], inputs as u32);
}

/// `BGSCollisionLayer::Load` sizes its CNAM read from INTV, which starts at -1, so a CNAM with no INTV
/// is a 16 GB write. Runs after the walk, so the entry is written at its final width.
fn sync_coll_intv(cx: &Cx<'_>, ents: &mut Vec<Ent>) {
    if cx.rec != *b"COLL" || cx.tgt_first(b"INTV").is_none() {
        return;
    }
    let Some(cnam) = ents.iter().find(|e| e.sig == *b"CNAM") else { return };
    let count = (cnam.data.len() / 4) as u32;
    ents.retain(|e| e.sig != *b"INTV");
    let at = ents.iter().position(|e| e.sig == *b"CNAM").unwrap();
    ents.insert(at, Ent::new(*b"INTV", Kind::Uint(4), count.to_le_bytes().to_vec()));
}

/// FO4 RACE HCLF is a (male, female) pair: a single color gets a null female slot.
fn pad_race_hclf(cx: &Cx<'_>, ents: &mut [Ent]) {
    if cx.rec != *b"RACE" {
        return;
    }
    for e in ents.iter_mut().filter(|e| e.sig == *b"HCLF") {
        if (e.kind.is_bytes() || e.kind == Kind::FormIds) && e.data.len() == 4 {
            e.data.extend_from_slice(&[0; 4]);
        }
    }
}

#[cfg(test)]
mod legacy_actor_tests {
    use std::sync::Arc;

    use conv_core::plugin::{Plugin, Sub};
    use rustc_hash::FxHashMap;

    use crate::default::Kind;
    use crate::order::Kernel;
    use crate::rec::TRec;
    use crate::site::{FormKey, Site, SiteKind};
    use crate::world::{RunConfig, World};

    #[test]
    fn special_is_appended_to_the_skill_properties_a_legacy_rule_wrote() {
        let source = Plugin::from_records("FalloutNV.esm", &[], &[]).unwrap();
        let config = RunConfig { source_game: "fnv".into(), target_game: "fo4".into(), output_plugin: "Out.esm".into(), target_localized: true };
        let w = World::new(config, Arc::new(source), false, FxHashMap::default(), Vec::new(), Vec::new()).unwrap();
        let kernel = Kernel::new(w.target_defs.clone(), Some(w.source_defs.clone()), &w.names);
        let skill = FormKey { plugin: 0, local: 0x4B0 };
        let mut data = vec![0u8; 12];
        data[4..11].copy_from_slice(&[4, 6, 4, 6, 7, 5, 4]);
        let mut trec = TRec {
            sig: *b"NPC_",
            key: FormKey { plugin: 0, local: 0x800 },
            flags: 0,
            version_control: 0,
            form_version: 15,
            version2: 0,
            subs: vec![
                Sub { sig: *b"ACBS", data: vec![0; 24] },
                Sub { sig: *b"AIDT", data: vec![0; 20] },
                Sub { sig: *b"DATA", data },
                Sub { sig: *b"PRPS", data: [0u32.to_le_bytes(), 31f32.to_le_bytes()].concat() },
            ],
            sites: vec![Site { sub: 3, off: 0, kind: SiteKind::FormRef(skill) }],
            warnings: Vec::new(),
        };
        let mut kinds = vec![Kind::Bytes, Kind::Bytes, Kind::Bytes, Kind::Fitted];
        kernel.normalize(Some(b"NPC_"), &mut trec, &mut kinds);
        let at = trec.subs.iter().position(|s| s.sig == *b"PRPS").unwrap();
        assert_eq!(trec.subs.iter().filter(|s| s.sig == *b"PRPS").count(), 1);
        assert_eq!(trec.subs[at].data.len(), 8 * 8, "one skill row and seven SPECIAL rows");
        let refs: Vec<(u32, u32)> = trec.sites.iter().filter(|s| s.sub == at as u32).filter_map(|s| match s.kind {
            SiteKind::FormRef(k) => Some((s.off, k.local)),
            _ => None,
        }).collect();
        assert_eq!(refs.first(), Some(&(0, 0x4B0)));
        assert_eq!(refs.get(1), Some(&(8, 0x2C2)));
        assert_eq!(f32::from_le_bytes(trec.subs[at].data[12..16].try_into().unwrap()), 4.0);
    }

    #[test]
    fn a_single_source_height_becomes_height_min_and_max() {
        for (source_game, master, height, expected) in [("fnv", "FalloutNV.esm", 0.0f32, 1.0f32), ("skyrimse", "Skyrim.esm", 0.98, 0.98)] {
            let source = Plugin::from_records(master, &[], &[]).unwrap();
            let config = RunConfig { source_game: source_game.into(), target_game: "fo4".into(), output_plugin: "Out.esm".into(), target_localized: true };
            let w = World::new(config, Arc::new(source), false, FxHashMap::default(), Vec::new(), Vec::new()).unwrap();
            let kernel = Kernel::new(w.target_defs.clone(), Some(w.source_defs.clone()), &w.names);
            let mut trec = TRec {
                sig: *b"NPC_",
                key: FormKey { plugin: 0, local: 0x800 },
                flags: 0,
                version_control: 0,
                form_version: 131,
                version2: 0,
                subs: vec![Sub { sig: *b"EDID", data: b"Erik\0".to_vec() }, Sub { sig: *b"NAM6", data: height.to_le_bytes().to_vec() }],
                sites: Vec::new(),
                warnings: Vec::new(),
            };
            let mut kinds = vec![Kind::Str, Kind::Float];
            kernel.normalize(Some(b"NPC_"), &mut trec, &mut kinds);
            let float = |sig: &[u8; 4]| trec.subs.iter().find(|s| s.sig == *sig).map(|s| f32::from_le_bytes(s.data[..4].try_into().unwrap()));
            assert_eq!((float(b"NAM6"), float(b"NAM4")), (Some(expected), Some(expected)), "{source_game}");
        }
    }

    fn normalized_acbs(source_game: &str, master: &str, acbs: Vec<u8>) -> Vec<u8> {
        let source = Plugin::from_records(master, &[], &[]).unwrap();
        let config = RunConfig { source_game: source_game.into(), target_game: "fo4".into(), output_plugin: "Out.esm".into(), target_localized: true };
        let w = World::new(config, Arc::new(source), false, FxHashMap::default(), Vec::new(), Vec::new()).unwrap();
        let kernel = Kernel::new(w.target_defs.clone(), Some(w.source_defs.clone()), &w.names);
        let mut trec = TRec {
            sig: *b"NPC_",
            key: FormKey { plugin: 0, local: 0x800 },
            flags: 0,
            version_control: 0,
            form_version: 131,
            version2: 0,
            subs: vec![Sub { sig: *b"EDID", data: b"W05_LvlDenizen_RaiderM_or_LiteAlly\0".to_vec() }, Sub { sig: *b"ACBS", data: acbs }],
            sites: Vec::new(),
            warnings: Vec::new(),
        };
        let mut kinds = vec![Kind::Bytes, Kind::Bytes];
        kernel.normalize(Some(b"NPC_"), &mut trec, &mut kinds);
        trec.subs.iter().find(|s| s.sig == *b"ACBS").unwrap().data.clone()
    }

    #[test]
    fn legacy_people_pay_xp_by_level_and_children_and_creatures_get_none_here() {
        let source = Plugin::from_records("FalloutNV.esm", &[], &[]).unwrap();
        let config = RunConfig { source_game: "fnv".into(), target_game: "fo4".into(), output_plugin: "Out.esm".into(), target_localized: true };
        let w = World::new(config, Arc::new(source), false, FxHashMap::default(), Vec::new(), Vec::new()).unwrap();
        let kernel = Kernel::new(w.target_defs.clone(), Some(w.source_defs.clone()), &w.names);
        let xp_offset = |shape: &[u8; 4], race: u32, flags: u32, level: u16, calc_min: u16| {
            let mut acbs = vec![0u8; 24];
            acbs[..4].copy_from_slice(&flags.to_le_bytes());
            acbs[8..10].copy_from_slice(&level.to_le_bytes());
            acbs[10..12].copy_from_slice(&calc_min.to_le_bytes());
            let mut trec = TRec {
                sig: *b"NPC_",
                key: FormKey { plugin: 0, local: 0x800 },
                flags: 0,
                version_control: 0,
                form_version: 15,
                version2: 0,
                subs: vec![Sub { sig: *b"ACBS", data: acbs }, Sub { sig: *b"RNAM", data: vec![0; 4] }],
                sites: vec![Site { sub: 1, off: 0, kind: SiteKind::FormRef(FormKey { plugin: kernel.fallout4, local: race }) }],
                warnings: Vec::new(),
            };
            let mut kinds = vec![Kind::Bytes, Kind::FormId];
            kernel.normalize(Some(shape), &mut trec, &mut kinds);
            let acbs = &trec.subs.iter().find(|s| s.sig == *b"ACBS").unwrap().data;
            i16::from_le_bytes(acbs[4..6].try_into().unwrap())
        };
        for (level, xp) in [(0, 5), (1, 5), (2, 10), (7, 10), (8, 15), (10, 15), (11, 25), (25, 25), (50, 50)] {
            assert_eq!(xp_offset(b"NPC_", super::FO4_HUMAN_RACE, 0, level, 0), xp, "level {level}");
        }
        assert_eq!(xp_offset(b"NPC_", super::FO4_HUMAN_RACE, 0x80, 1000, 10), 15, "a player-levelled person pays for the lowest level, not the multiplier");
        assert_eq!(xp_offset(b"NPC_", super::FO4_HUMAN_CHILD_RACE, 0, 5, 0), 0);
        assert_eq!(xp_offset(b"CREA", super::FO4_HUMAN_RACE, 0, 5, 0), 0, "creatures get theirs from the creature rules");
    }

    fn normalized_avfl(target_game: &str, avfl: u32) -> u32 {
        let source = Plugin::from_records("Starfield.esm", &[], &[]).unwrap();
        let config = RunConfig { source_game: "starfield".into(), target_game: target_game.into(), output_plugin: "Out.esm".into(), target_localized: true };
        let w = World::new(config, Arc::new(source), false, FxHashMap::default(), Vec::new(), Vec::new()).unwrap();
        let kernel = Kernel::new(w.target_defs.clone(), Some(w.source_defs.clone()), &w.names);
        let mut trec = TRec {
            sig: *b"AVIF",
            key: FormKey { plugin: 0, local: 0x40320D },
            flags: 0,
            version_control: 0,
            form_version: 131,
            version2: 0,
            subs: vec![Sub { sig: *b"EDID", data: b"EnvDmg\0".to_vec() }, Sub { sig: *b"AVFL", data: avfl.to_le_bytes().to_vec() }],
            sites: Vec::new(),
            warnings: Vec::new(),
        };
        let mut kinds = vec![Kind::Str, Kind::Uint(4)];
        kernel.normalize(Some(b"AVIF"), &mut trec, &mut kinds);
        u32::from_le_bytes(trec.subs.iter().find(|s| s.sig == *b"AVFL").unwrap().data[..4].try_into().unwrap())
    }

    // Raw AVFL of every offending record in the crashing Starfield.esm (read 40320D).
    #[test]
    fn avif_cache_flags_are_stripped_because_only_registered_actor_values_get_a_cache_slot() {
        for (eid, raw, expected) in [
            ("TargetingModeActionPoints_AV", 0x1208_A010u32, 0x1208_A000u32),
            ("UC_MindControl_InitialAggression", 0x8000_0410, 0x8000_0400),
            ("EnvDmg", 0x9400_0030, 0x9400_0000),
            ("MagicResist_DONOTUSE", 0x8100_0430, 0x8100_0400),
            ("zzzVANSPerk_DELETE", 0x8000_0010, 0x8000_0000),
        ] {
            let flags = normalized_avfl("fo4", raw);
            assert_eq!(flags, expected, "{eid}");
            assert_eq!(flags & 0x30, 0, "{eid} would index the actor value cache with -1");
        }
        assert_eq!(normalized_avfl("fo4", 0x400), 0x400, "other bits stay");
        assert_eq!(normalized_avfl("starfield", 0x9400_0030), 0x9400_0030, "only FO4's table decides the cache slots");
    }

    #[test]
    fn ghost_invulnerable_and_w05_essential_strip_only_for_fo76_sources() {
        let mut acbs = vec![0u8; 20];
        acbs[..4].copy_from_slice(&(0x2000_0000u32 | 0x8000_0000 | 0x2).to_le_bytes());
        let flags = |d: &[u8]| u32::from_le_bytes(d[..4].try_into().unwrap());
        assert_eq!(flags(&normalized_acbs("fo76", "SeventySix.esm", acbs.clone())), 0);
        assert_eq!(flags(&normalized_acbs("skyrimse", "Skyrim.esm", acbs.clone())), 0xA000_0002);
        assert_eq!(flags(&normalized_acbs("starfield", "Starfield.esm", acbs)), 0xA000_0002);
    }

    #[test]
    fn collision_layer_gets_the_interactables_count_before_its_list() {
        let source = Plugin::from_records("Starfield.esm", &[], &[]).unwrap();
        let config = RunConfig { source_game: "starfield".into(), target_game: "fo4".into(), output_plugin: "Out.esm".into(), target_localized: true };
        let w = World::new(config, Arc::new(source), false, FxHashMap::default(), Vec::new(), Vec::new()).unwrap();
        let kernel = Kernel::new(w.target_defs.clone(), Some(w.source_defs.clone()), &w.names);
        let form = FormKey { plugin: 0, local: 0x801 };
        let mut trec = TRec {
            sig: *b"COLL",
            key: FormKey { plugin: 0, local: 0x800 },
            flags: 0,
            version_control: 0,
            form_version: 131,
            version2: 0,
            subs: vec![
                Sub { sig: *b"EDID", data: b"L_SHIELD ".to_vec() },
                Sub { sig: *b"BNAM", data: 43u32.to_le_bytes().to_vec() },
                Sub { sig: *b"FNAM", data: vec![1, 2, 3, 0] },
                Sub { sig: *b"GNAM", data: vec![0; 4] },
                Sub { sig: *b"MNAM", data: b"L_SHIELD ".to_vec() },
                Sub { sig: *b"CNAM", data: vec![0; 12] },
            ],
            sites: (0..3).map(|i| Site { sub: 5, off: i * 4, kind: SiteKind::FormRef(form) }).collect(),
            warnings: Vec::new(),
        };
        let mut kinds = vec![Kind::Bytes, Kind::Bytes, Kind::Bytes, Kind::Bytes, Kind::Bytes, Kind::FormIds];
        kernel.normalize(Some(b"COLL"), &mut trec, &mut kinds);
        let sigs: Vec<[u8; 4]> = trec.subs.iter().map(|s| s.sig).collect();
        assert_eq!(sigs, [*b"EDID", *b"BNAM", *b"FNAM", *b"GNAM", *b"MNAM", *b"INTV", *b"CNAM"]);
        assert_eq!(trec.subs[5].data, 3u32.to_le_bytes(), "a u32 of CNAM length / 4");
    }
}

//! Lane A: the `pre`/`post` record lowerings of `FnvFo4Hook` / `Fo3Fo4Hook`, registered by old name, and the
//! helpers the lane's modules share.

use conv_core::plugin::Sig;
use conv_translate::default::Kind;
use conv_translate::driver::Cand;
use conv_translate::maps::layouts::{self, SourceFamily};
use conv_translate::site::FormKey;
use conv_translate::world::{Outcome, Warning, World};
use rustc_hash::FxHashMap;
use nif_core_native::legacy_furniture;

use super::fields::{edit, view, Entry, V};
use super::oblivion::sky::{FO4_RAIN_FLAGS, RAINY};
use super::{fallible, h, items, scrap, sounds, Family, LaneSteps};

pub const FO4_MASTER: &str = "Fallout4.esm";

pub fn steps(_world: &World, family: Family) -> LaneSteps {
    let bptd = std::sync::Arc::new(conv_translate::default::relayout::Relayout::legacy_bptd(family.game(), "fo4"));
    let mut pre: super::Named = vec![
        ("lower_legacy_lvlc_to_lvln", fallible(items::lower_legacy_lvlc_to_lvln)),
        ("lower_legacy_ammo", h(move |w, c| items::lower_legacy_ammo(w, c, family))),
        ("decode_legacy_leveled_item_entries", fallible(items::decode_legacy_leveled_item_entries)),
        ("lower_legacy_combat_style", h(items::lower_legacy_combat_style)),
        ("lower_legacy_body_part_data", h(move |_, c| items::lower_legacy_body_part_data(bptd.as_ref().as_ref(), c))),
        ("lower_legacy_debris", fallible(move |w, c| items::lower_legacy_debris(w, c, family))),
        ("lower_legacy_explosion", h(items::lower_legacy_explosion)),
        ("lower_legacy_light", h(lower_legacy_light)),
        ("lower_legacy_faction", fallible(items::lower_legacy_faction)),
        ("lower_legacy_impact_dataset", h(items::lower_legacy_impact_dataset)),
        ("lower_legacy_impact", h(items::lower_legacy_impact)),
        ("lower_legacy_texture_set", h(items::lower_legacy_texture_set)),
        ("legacy_misc_scrap_components", h(|w, c| {
            scrap::misc_scrap_components(w, c);
            Outcome::KEEP
        })),
    ];
    match family {
        Family::Oblivion => {},
        Family::Fnv | Family::Fo3 => {
            pre.push(("creature_imagespace_lower", fallible(items::creature_imagespace_lower)));
            pre.push(("drop_global_fields", h(drop_global_fields)));
            let land_rims = std::sync::Arc::new(std::sync::OnceLock::new());
            pre.push(("drop_incompatible_fields", h(move |w, c| drop_incompatible_fields(w, c, family, &land_rims))));
            pre.push(("tune_legacy_lighting", h(tune_legacy_lighting)));
            pre.push(("lower_legacy_region_sounds", h(super::oblivion::sky::lower_legacy_region_sounds)));
            pre.push(("lower_legacy_flags", h(super::legacy_flags::lower_legacy_flags)));
        }
    }
    let post: super::Named = vec![
        ("normalize_model_paths", h(normalize_model_paths)),
        ("use_fo4_flame_models", h(use_fo4_flame_models)),
        ("repair_legacy_static_model", h(repair_legacy_static_model)),
        ("rewrite_legacy_speedtree_model", h(rewrite_legacy_speedtree_model)),
        ("flag_legacy_editor_markers", h(flag_legacy_editor_markers)),
        ("normalize_txst_smooth_spec", h(|_, c| {
            layouts::normalize_txst_smooth_spec(c, SourceFamily::LegacyFallout);
            Outcome::KEEP
        })),
        ("rewrite_legacy_key_tokens", h(super::key_tokens::rewrite_legacy_key_tokens)),
    ];
    LaneSteps { pre, post, ..LaneSteps::default() }
}

/// A FormKey into a plugin interned at world construction (`Fallout4.esm`, the source, its masters).
pub fn key(world: &World, plugin: &str, local: u32) -> FormKey {
    FormKey { plugin: world.names.get(plugin).unwrap_or_else(|| panic!("{plugin} is not interned")), local }
}

/// A master index past the source's own index resolves to nothing, as does object id 0.
pub fn raw_key(world: &World, raw: u32) -> Option<FormKey> {
    let local = raw & 0x00FF_FFFF;
    if local == 0 {
        return None;
    }
    let index = (raw >> 24) as usize;
    let masters = &world.source.masters;
    let plugin = match index.cmp(&masters.len()) {
        std::cmp::Ordering::Less => masters[index].as_str(),
        std::cmp::Ordering::Equal => world.source.name.as_str(),
        std::cmp::Ordering::Greater => return None,
    };
    Some(FormKey { plugin: world.names.get(plugin)?, local })
}

/// Pushes a record warning unless the record already has it, and returns it for the run's list.
pub fn warn_once(c: &mut Cand, kind: &'static str, out: &mut Outcome) {
    if !c.rec.warnings.iter().any(|w| w.kind == kind && w.detail.is_empty()) {
        c.rec.warnings.push(Warning::new(kind, ""));
        out.warnings.push(Warning::new(kind, ""));
    }
}

pub fn eid(c: &Cand) -> Option<String> {
    c.rec.first(b"EDID").map(conv_translate::default::zstring)
}

pub fn retain(entries: &mut Vec<Entry>, drop: &[&[u8; 4]]) {
    entries.retain(|e| !drop.contains(&&e.sig));
}

fn u32_at(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}

fn f32_at(b: &[u8], o: usize) -> f32 {
    f32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}

pub fn drop_global_fields(_: &World, c: &mut Cand) -> Outcome {
    edit(c, |e| retain(e, &[b"SCRI"]));
    Outcome::KEEP
}

const INCOMPATIBLE_LEGACY_FALLOUT_CONDITION_IDS: [u32; 3] = [53, 79, 420];

/// [`drop_incompatible_legacy_fallout_conditions`], except on records pass A lowers row by row: dropping a row there
/// would change the condition chain.
fn drop_unlowered_incompatible_conditions(c: &mut Cand) {
    if !super::conditions::RECORD_CONDITION_SIGNATURES.contains(&&c.rec.sig) {
        edit(c, drop_incompatible_legacy_fallout_conditions);
    }
}

/// Legacy condition registry slots that resolve in FO4 as incompatible functions (id 53 becomes a
/// four-parameter function that crashes the CK validator): drop the condition and its strings.
pub fn drop_incompatible_legacy_fallout_conditions(entries: &mut Vec<Entry>) {
    let source = std::mem::take(entries);
    let mut it = source.into_iter().peekable();
    while let Some(e) = it.next() {
        let incompatible = e.is(b"CTDA") && e.raw().and_then(|b| b.get(8..12)).is_some_and(|f| INCOMPATIBLE_LEGACY_FALLOUT_CONDITION_IDS.contains(&u32::from_le_bytes(f.try_into().unwrap())));
        if incompatible {
            while it.peek().is_some_and(|n| n.is(b"CIS1") || n.is(b"CIS2")) {
                it.next();
            }
            continue;
        }
        entries.push(e);
    }
}

/// BPTD `NAM5`: FO4 reads the first legacy model-info dwords as row counts; empty is the safe value.
pub fn clear_legacy_bptd_ragdoll_payloads(c: &mut Cand) {
    if c.rec.sig != *b"BPTD" {
        return;
    }
    edit(c, |entries| {
        for e in entries.iter_mut().filter(|e| e.is(b"NAM5")) {
            *e = Entry::bytes(b"NAM5", &[]);
        }
    });
}

pub fn drop_incompatible_fields(world: &World, c: &mut Cand, family: Family, land_rims: &std::sync::OnceLock<LandRims>) -> Outcome {
    let mut out = Outcome::KEEP;
    drop_unlowered_incompatible_conditions(c);
    clear_legacy_bptd_ragdoll_payloads(c);
    drop_alternate_textures(c);
    bind_container_items(world, c);
    bind_enable_parent(world, c);
    match &c.rec.sig {
        b"ARMO" => relayout_armo_loader_fields(world, c, family, &mut out),
        b"ARMA" => relayout_arma_models(c, &mut out),
        b"MUSC" => edit(c, |e| retain(e, &[b"FNAM"])),
        b"INFO" => edit(c, |e| retain(e, &[b"DNAM"])),
        b"CLAS" => edit(c, |e| legacy_class_special(world, e)),
        b"TERM" => legacy_terminal(world, c),
        b"FURN" => legacy_furniture(world, c),
        b"RCPE" => edit(c, |e| super::recipes::lower(world, e)),
        b"RCCT" => edit(c, super::recipes::type_sub_category),
        b"MSTT" => legacy_wind_driven_static(c),
        b"WEAP" => {
            bind_embedded_weapon_slot(world, c);
            edit(c, |e| retain(e, &[b"NNAM"]));
            relayout_weap_equipment_type(world, c);
        }
        b"ALCH" if editor_id_of(c).is_some_and(|eid| conv_fnv_scripting::script_synthesizer::alch_becomes_misc(&eid)) => alch_to_misc(c),
        b"ALCH" => edit(c, |e| consumable_object_type_keywords(world, e)),
        // FO4 never carries ETYP on a consumable.
        b"INGR" => edit(c, |e| retain(e, &[b"ETYP"])),
        // FNV NAM4 is impact material and NAM7 body weight; FO4 uses the 4CCs for other values.
        b"NPC_" => {
            edit(c, |e| retain(e, &[b"NAM4", b"NAM7"]));
            bind_factions(world, c);
            super::skills::npc_skills(world, c, family);
        }
        b"BOOK" => super::skills::book(world, c, family),
        b"REFR" => {
            edit(c, |e| {
                relayout_refr_xrdo(e);
                relayout_refr_xrmr(e);
            });
            layouts::normalize_refr_xloc(c);
            bind_refr_door_and_key(world, c);
            lock_hackable_terminal_ref(world, c);
        }
        b"ADDN" => edit(c, relayout_addn_dnam),
        b"PROJ" => edit(c, relayout_proj_data),
        _ => record_relayouts(world, c, land_rims),
    }
    add_preview_transform(world, c);
    out
}

/// FO4's `TESClass::InitializeData` fills a class with the seven SPECIAL actor values as object pointers, and only a
/// PRPS replaces them. Without one `BGSTypedFormValuePair::InitItem` reads the pointers as FormIDs: the CK reports
/// seven "Could not find form" per class and the game discards the rows. A class's values add to the NPC's own, and a
/// converted NPC carries its SPECIAL itself, so the rows are 0.
fn legacy_class_special(world: &World, entries: &mut Vec<Entry>) {
    let refs: Vec<(u32, FormKey)> = (0..7).map(|i| (i * 8, key(world, FO4_MASTER, 0x2C2 + i))).collect();
    let data = refs.iter().flat_map(|(_, special)| [special.local.to_le_bytes(), 0f32.to_le_bytes()].concat()).collect();
    entries.push(Entry::fitted(b"PRPS", data, &refs));
}

/// The Fallout4.esm TRNS framing a carried item: distance grows with the largest OBND extent, as across vanilla
/// items. Unset bounds (common on legacy ARMO and MISC) get a typical framing for the type.
fn preview_transform_local(sig: &Sig, entries: &[Entry]) -> u32 {
    let bounds = entries.iter().find(|e| e.is(b"OBND")).filter(|e| e.data.len() == 12);
    let extent = bounds.map_or(0, |e| {
        let at = |i: usize| i32::from(i16::from_le_bytes([e.data[i * 2], e.data[i * 2 + 1]]));
        (0..3).map(|axis| at(axis + 3) - at(axis)).max().unwrap_or(0)
    });
    match extent {
        i32::MIN..=0 if sig == b"ARMO" => 0x18_6DD7, // ArmorTorso
        i32::MIN..=0 => 0x24_8C96,                   // MiscSmokePack
        1..=16 => 0x24_8D83,                         // MiscVacuumTube
        17..=32 => 0x24_8C96,                        // MiscSmokePack
        33..=48 => 0x24_8C86,                        // MiscBottle
        49..=64 => 0x1A_E45E,                        // MiscPumpkin
        65..=100 => 0x24_8C9D,                       // MiscVase01Flower
        _ => 0x24_9EF4,                              // workshop_RaiderCampPole03_ICON
    }
}

/// Legacy games have no PTRN. Without one `Inventory3DManager::AddLoadedModel` leaves the model's local translate at
/// zero, where `UpdateModelTransform` finishes it on top of the camera, so the Pip-Boy and inspect views show nothing.
fn add_preview_transform(world: &World, c: &mut Cand) {
    if !matches!(&c.rec.sig, b"ALCH" | b"MISC" | b"BOOK" | b"KEYM" | b"AMMO" | b"ARMO" | b"WEAP") {
        return;
    }
    let sig = c.rec.sig;
    edit(c, |entries| {
        if entries.iter().any(|e| e.is(b"PTRN")) || !entries.iter().any(|e| matches!(&e.sig, b"MODL" | b"MOD2" | b"MOD4")) {
            return;
        }
        let at = entries.iter().rposition(|e| matches!(&e.sig, b"EDID" | b"VMAD" | b"OBND")).map_or(0, |i| i + 1);
        entries.insert(at, Entry::fk(b"PTRN", key(world, FO4_MASTER, preview_transform_local(&sig, entries))));
    });
}

/// Legacy ALCH equip type (Chems / Stimpak / Food / Alcohol) → the keywords every vanilla FO4 item of that kind carries.
/// FO4 perks, the Pip-Boy and companions test these, not an equip type. The games file water and cola under Food, but
/// Survival counts ObjectTypeFood as eating, so those take FO4's own water and cola keywords. Equip type 0 is how Cram,
/// BlamCo, Bubblegum and the alien food are authored.
fn editor_id_of(c: &Cand) -> Option<String> {
    view(c).iter().find(|e| e.is(b"EDID")).map(|e| String::from_utf8_lossy(&e.data).trim_end_matches(' ').to_owned())
}

/// MISC DATA is value then weight: the ALCH ENIT value (offset 0 in both layouts) and its DATA weight.
fn alch_to_misc(c: &mut Cand) {
    edit(c, |entries| {
        let first4 = |sig: &Sig| entries.iter().find(|e| e.is(sig)).and_then(|e| e.data.get(..4)).map_or([0; 4], |b| b.try_into().unwrap());
        let data = [first4(b"ENIT"), first4(b"DATA")].concat();
        // A FULL after the first effect names the effect, not the item.
        entries.truncate(entries.iter().position(|e| e.is(b"EFID")).unwrap_or(entries.len()));
        entries.retain(|e| matches!(&e.sig, b"EDID" | b"OBND" | b"FULL" | b"MODL" | b"MODT" | b"ICON" | b"MICO" | b"YNAM" | b"ZNAM"));
        // Bytes, not Fitted: the legacy MISC projection in the map step drops any other DATA kind.
        entries.push(Entry::bytes(b"DATA", &data));
    });
    c.rec.sig = *b"MISC";
}

fn consumable_object_type_keywords(world: &World, entries: &mut Vec<Entry>) {
    let equip_type = entries.iter().find(|e| e.is(b"ETYP")).and_then(|e| e.data.get(..4)).map(|b| u32::from_le_bytes(b.try_into().unwrap()));
    retain(entries, &[b"ETYP"]);
    let model = entries.iter().find(|e| e.is(b"MODL")).map_or(String::new(), |e| String::from_utf8_lossy(&e.data).to_ascii_lowercase());
    let keywords: &[u32] = match equip_type {
        Some(10) => &[0x0F_4AE7],
        Some(11) => &[0x0F_4AEB],
        Some(0 | 12) if model.contains("water") => &[0x05_5ECB, 0x0F_4AED],
        Some(0 | 12) if ["nukacola", "sodabottle", "\\ssbottle"].iter().any(|m| model.contains(m)) => &[0x24_9F30, 0x24_9F31],
        Some(0 | 12) => &[0x05_5ECC],
        Some(13) => &[0x10_C416, 0x0F_4AEC, 0x07_956D],
        _ => return,
    };
    // Vanilla marks every food and drink FoodItem; legacy left it off cola and gum. Same byte in both ENIT layouts.
    if matches!(equip_type, Some(0 | 12 | 13))
        && let Some(flags) = entries.iter_mut().find(|e| e.is(b"ENIT")).and_then(|e| e.data.get_mut(4))
    {
        *flags |= 0x02;
    }
    add_fo4_keywords(world, entries, keywords);
}

pub fn add_fo4_keywords(world: &World, entries: &mut Vec<Entry>, keywords: &[u32]) {
    retain(entries, &[b"KSIZ"]);
    let kwda_at = entries.iter().position(|e| e.is(b"KWDA")).unwrap_or_else(|| {
        let at = entries.iter().rposition(|e| matches!(&e.sig, b"EDID" | b"OBND" | b"FULL")).map_or(0, |i| i + 1);
        entries.insert(at, Entry { sig: *b"KWDA", data: Vec::new(), kind: Kind::FormIds, sites: Vec::new() });
        at
    });
    let kwda = &mut entries[kwda_at];
    for &local in keywords {
        let keyword = conv_translate::site::SiteKind::FormRef(key(world, FO4_MASTER, local));
        if !kwda.sites.iter().any(|(_, s)| *s == keyword) {
            kwda.sites.push((kwda.data.len() as u32, keyword));
            kwda.data.extend_from_slice(&local.to_le_bytes());
        }
    }
    let count = (kwda.data.len() / 4) as u32;
    entries.insert(kwda_at, Entry::uint(b"KSIZ", count));
}

/// `struct:I,i` leaves CNTO as bytes with no FormID site, so the item kept the source's load index 00, which the
/// struct-FormID sweep reads as `Fallout4.esm` wherever FO4 owns that object id with a CNTO-legal type. A row with a
/// count below 1 adds nothing in FO3/FNV (food at count 0 on 53 FalloutNV.esm NPCs) and the CK reports each one as an
/// issue, so it is left out with the COED that follows it.
fn bind_container_items(world: &World, c: &mut Cand) {
    if !matches!(&c.rec.sig, b"CONT" | b"NPC_") {
        return;
    }
    edit(c, |entries| {
        let mut dropped = false;
        entries.retain(|e| {
            dropped = if e.is(b"CNTO") { e.data.get(4..8).is_some_and(|n| i32::from_le_bytes(n.try_into().unwrap()) < 1) } else { dropped && e.is(b"COED") };
            !dropped
        });
        for e in entries.iter_mut().filter(|e| e.is(b"CNTO") && e.kind.is_bytes() && e.data.len() == 8) {
            super::oblivion::embedded_reference(world, e, 0);
        }
    });
}

/// FO3/FNV write `SNAM` as 8 bytes (faction, rank, 3 pad), so `struct:I,b` leaves it as bytes with the source's load
/// index. A user mod's own factions (index 06 for Long 15) then named whatever the target master at that index owns,
/// and 354 Long 15 memberships were lost.
fn bind_factions(world: &World, c: &mut Cand) {
    edit(c, |entries| {
        for e in entries.iter_mut().filter(|e| e.is(b"SNAM") && e.kind.is_bytes() && e.data.len() == 8) {
            super::oblivion::embedded_reference(world, e, 0);
        }
    });
}

/// The `struct:` codec decodes XTEL/XLOC as bytes with no FormID sites, so the door and key kept the
/// source's load index 00, which FO4 reads as `Fallout4.esm`.
fn bind_refr_door_and_key(world: &World, c: &mut Cand) {
    edit(c, |entries| {
        for e in entries.iter_mut() {
            match &e.sig {
                b"XTEL" if matches!(e.data.len(), 32 | 36) => {
                    e.data.resize(36, 0);
                    super::oblivion::embedded_reference(world, e, 0);
                }
                b"XLOC" if e.data.len() == 16 => {
                    e.data[0] = fo4_lock_level(e.data[0]);
                    super::oblivion::embedded_reference(world, e, 4);
                }
                b"XPWR" => bind_water_reference(world, e),
                _ => {}
            }
        }
    });
}

/// `XESP` is a `struct:` too. As bytes, the struct sweep keeps an index-00 parent whenever Fallout4.esm owns a ref at
/// that object id, so quest-gated refs lost their gate.
fn bind_enable_parent(world: &World, c: &mut Cand) {
    if !matches!(&c.rec.sig, b"REFR" | b"ACHR" | b"ACRE" | b"PGRE" | b"PMIS" | b"PBEA") || !c.rec.subs.iter().any(|s| s.sig == *b"XESP") {
        return;
    }
    edit(c, |entries| {
        for e in entries.iter_mut().filter(|e| e.is(b"XESP") && e.data.len() == 8) {
            super::oblivion::embedded_reference(world, e, 0);
        }
    });
}

/// `struct:I,I` decodes as bytes, so without a site the water ref keeps its source index (Fallout4.esm).
fn bind_water_reference(world: &World, e: &mut Entry) {
    if e.data.len() == 8 {
        super::oblivion::embedded_reference(world, e, 0);
        // FO4's ExtraDataList::Load reads only the water reference; the GECK type field overflows its 4-byte chunk.
        e.data.truncate(4);
    }
}

const TERM_FLAG_LEVELED: u8 = 1;
const TERM_FLAG_UNLOCKED: u8 = 2;
const XLOC_FLAG_LEVELED: u8 = 4;
/// Very Easy to Very Hard, then Requires Key; FO4 has four hacking tiers, so Very Easy and Easy are both Novice.
const TERM_HACK_LOCK_LEVELS: [u8; 6] = [1, 25, 50, 75, 100, 255];

fn read_source_record(world: &World, key: FormKey) -> Option<conv_core::plugin::Rec> {
    let name = world.names.name(key.plugin);
    let index = if name.eq_ignore_ascii_case(&world.source.name) {
        world.source.own_index()
    } else {
        world.source.masters.iter().position(|master| master.eq_ignore_ascii_case(name))? as u32
    };
    world.source.read(index << 24 | key.local)
}

/// FO3/FNV keep a terminal's lock on the base `DNAM`; FO4 only reads the placed reference's `XLOC`.
fn terminal_lock(dnam: &[u8]) -> Option<Vec<u8>> {
    let (&difficulty, &flags) = (dnam.first()?, dnam.get(1)?);
    if flags & TERM_FLAG_UNLOCKED != 0 {
        return None;
    }
    let mut lock = vec![0u8; 16];
    lock[0] = *TERM_HACK_LOCK_LEVELS.get(difficulty as usize)?;
    if flags & TERM_FLAG_LEVELED != 0 {
        lock[8] = XLOC_FLAG_LEVELED;
    }
    Some(lock)
}

fn lock_hackable_terminal_ref(world: &World, c: &mut Cand) {
    let entries = view(c);
    if entries.iter().any(|e| e.is(b"XLOC")) {
        return;
    }
    let Some(base) = entries.iter().find(|e| e.is(b"NAME")).and_then(Entry::fk_key) else { return };
    let Some(lock) = read_source_record(world, base).filter(|base| base.sig == *b"TERM").and_then(|base| base.first(b"DNAM").and_then(terminal_lock)) else { return };
    edit(c, |e| e.push(Entry::bytes(b"XLOC", &lock)));
}

/// FNV/FO3 (and Oblivion) lock levels are 0-100 in brackets of 25; FO4 keeps only the bracket values.
pub(super) fn fo4_lock_level(level: u8) -> u8 {
    match level {
        1..=24 => 1,
        25..=99 => level / 25 * 25,
        other => other,
    }
}

fn record_relayouts(world: &World, c: &mut Cand, land_rims: &std::sync::OnceLock<LandRims>) {
    match &c.rec.sig {
        b"EFSH" => layouts::normalize_efsh(c, SourceFamily::LegacyFallout),
        b"WTHR" => {
            layouts::normalize_legacy_wthr(c);
            for data in c.rec.subs.iter_mut().filter(|s| s.sig == *b"DATA" && s.data.len() == 20) {
                if data.data[11] & RAINY != 0 {
                    data.data[11] |= FO4_RAIN_FLAGS;
                }
            }
        }
        b"IMGS" => layouts::normalize_legacy_imgs(c),
        b"WATR" => layouts::normalize_legacy_watr(c),
        b"LTEX" => relayout_legacy_ltex(world, c),
        b"PGRE" | b"PMIS" | b"PBEA" | b"PFLA" => edit(c, |entries| entries.iter_mut().filter(|e| e.is(b"XPWR")).for_each(|e| bind_water_reference(world, e))),
        b"LAND" => fit_land_record(world, c, land_rims, Some(legacy_default_ltex(world))),
        b"SOUN" => sounds::rewrite_legacy_sound_descriptor(world, c),
        b"PWAT" => relayout_pwat(world, c),
        b"ECZN" => edit(c, |e| items::relayout_legacy_encounter_zone(world, e)),
        _ => {}
    }
}

/// PWAT → ACTI: FO4 places water through an activator whose `WNAM` names the water type (the PWAT `DNAM`
/// is `flags, water`); FNV/FO3 alternate textures have no FO4 material swap.
fn relayout_pwat(world: &World, c: &mut Cand) {
    edit(c, |entries| {
        let water = entries.iter().find(|e| e.is(b"DNAM")).and_then(|dnam| {
            dnam.sites.iter().find_map(|(off, site)| match site {
                conv_translate::site::SiteKind::FormRef(key) if *off == 4 => Some(*key),
                _ => None,
            })
            .or_else(|| dnam.data.get(4..8).and_then(|b| world.source_key(u32::from_le_bytes(b.try_into().unwrap()))))
        });
        entries.retain(|e| matches!(&e.sig, b"EDID" | b"OBND" | b"MODL"));
        entries.extend(water.map(|water| Entry::fk(b"WNAM", water)));
    });
    c.rec.sig = *b"ACTI";
}

const ARMA_MODEL_SIGS: &[[u8; 4]] = &[
    *b"MODL", *b"MOD2", *b"MOD3", *b"MOD4", *b"MOD5", *b"MODT", *b"MO2T", *b"MO3T", *b"MO4T", *b"MO5T", *b"MODS", *b"MO2S", *b"MO3S", *b"MO4S", *b"MO5S", *b"MODD", *b"MOSD",
];
const MATERIAL_SIGS: &[&[u8; 4]] = &[b"MODS", b"MO2S", b"MO3S", b"MO4S", b"MO5S"];

/// Legacy `MODS`-family subrecords are alternate-texture rows (node, TXST, index); FO4 reads the same 4CCs as one
/// material swap FormID. Armor drops them in its own relayout and race appearance reads them, so both keep theirs here.
fn drop_alternate_textures(c: &mut Cand) {
    if !matches!(&c.rec.sig, b"ARMO" | b"ARMA" | b"RACE") {
        edit(c, |entries| entries.retain(|e| !MATERIAL_SIGS.contains(&&e.sig)));
    }
}

/// FNV `MODL`/`MOD3` are male/female biped meshes, `MOD2`/`MOD4` ground meshes; FO4 biped `MOD2`/`MOD3`
/// take the actor meshes (no first-person source, so `MOD4`/`MOD5` stay absent).
pub fn relayout_arma_models(c: &mut Cand, out: &mut Outcome) {
    let dropped_materials = edit(c, |entries| {
        let (mut male, mut female, mut output) = (Vec::new(), Vec::new(), Vec::with_capacity(entries.len()));
        let mut insert_at = None;
        let mut dropped = false;
        for e in entries.drain(..) {
            if !ARMA_MODEL_SIGS.contains(&e.sig) {
                output.push(e);
                continue;
            }
            insert_at.get_or_insert(output.len());
            dropped |= MATERIAL_SIGS.contains(&&e.sig);
            // A named struct of models never comes from the decoder: the value moves as it is.
            match &e.sig {
                b"MODL" => male.push(Entry { sig: *b"MOD2", ..e }),
                b"MOD3" => female.push(e),
                _ => {}
            }
        }
        if let Some(at) = insert_at {
            output.splice(at..at, male.into_iter().chain(female));
        }
        *entries = output;
        insert_at.is_some() && dropped
    });
    if dropped_materials {
        warn_once(c, "legacy_armor_alternate_textures_require_mswp_synthesis", out);
    }
}

/// FO4 hides the hair top under Hair Top (slot 30) and its hats cover the scalp; FO3/FNV drew a short hair cut under
/// every hat, so under a party cone FO4 left a bald scalp. A party hat gives up the legacy slots that become Hair Top.
/// shortcut: the party hats are the only open-topped hats in FO3/FNV; measure the hat's scalp coverage against
/// FO4's head if a converted game brings others.
fn keep_hair_under_party_hat(entries: &mut [Entry]) {
    const HEAD_HAIR_HAT: u32 = 1 | 1 << 1 | 1 << 10;
    let party_hat = entries.iter().any(|e| e.is(b"MODL") && conv_translate::default::zstring(&e.data).to_ascii_lowercase().replace('/', "\\").contains("headgear\\partyhat\\"));
    if !party_hat {
        return;
    }
    for e in entries.iter_mut().filter(|e| e.is(b"BMDT") && e.data.len() >= 4) {
        let slots = u32_at(&e.data, 0) & !HEAD_HAIR_HAT;
        e.data[..4].copy_from_slice(&slots.to_le_bytes());
    }
}

pub fn relayout_armo_loader_fields(world: &World, c: &mut Cand, family: Family, out: &mut Outcome) {
    let fnv = family == Family::Fnv;
    let (had_etyp, had_tnam, dropped_materials) = edit(c, |entries| {
        keep_hair_under_party_hat(entries);
        let dnam = entries.iter().find(|e| e.is(b"DNAM")).cloned();
        let had_etyp = entries.iter().any(|e| e.is(b"ETYP"));
        let had_tnam = fnv && entries.iter().any(|e| e.is(b"TNAM"));
        let dropped_materials = entries.iter().any(|e| MATERIAL_SIGS.contains(&&e.sig));
        entries.retain(|e| !(matches!(&e.sig, b"DNAM" | b"ETYP" | b"MODL") || MATERIAL_SIGS.contains(&&e.sig) || (fnv && e.is(b"TNAM"))));
        // Only the byte layout is read: the decoder builds no named DNAM struct.
        if let Some(dnam) = dnam.as_ref().and_then(|d| d.raw()) {
            if dnam.len() >= 2 {
                let rating = i32::from(i16::from_le_bytes([dnam[0], dnam[1]])).clamp(0, i32::from(u16::MAX)) as u16;
                if rating > 0 {
                    let mut fnam = vec![0u8; 8];
                    fnam[0..2].copy_from_slice(&rating.to_le_bytes());
                    entries.push(Entry::bytes(b"FNAM", &fnam));
                }
            }
            if fnv && dnam.len() >= 8 {
                let dt = f32_at(dnam, 4);
                if dt.is_finite() && dt > 0.0 {
                    let amount = dt.round().clamp(0.0, u32::MAX as f32) as u32;
                    let mut data = 0x0006_0A87u32.to_le_bytes().to_vec();
                    data.extend_from_slice(&amount.to_le_bytes());
                    entries.push(Entry::fitted(b"DAMA", data, &[(0, key(world, FO4_MASTER, 0x0006_0A87))]));
                }
            }
        }
        (had_etyp, had_tnam, dropped_materials)
    });
    if had_etyp {
        warn_once(c, "legacy_armor_numeric_etyp_dropped", out);
    }
    if had_tnam {
        warn_once(c, "fnv_armor_animation_sound_template_dropped_for_fo4", out);
    }
    if dropped_materials {
        warn_once(c, "legacy_armor_alternate_textures_require_mswp_synthesis", out);
    }
}

fn has_force_redraw(e: &Entry) -> bool {
    match e.v() {
        V::Uint(v) => v & 2 != 0,
        V::Int(v) => v >= 0 && (v as u64) & 2 != 0,
        V::Bytes(b) => b.first().is_some_and(|v| v & 2 != 0),
        V::Str(s) => s.eq_ignore_ascii_case(b"ForceRedraw"),
        _ => false,
    }
}

/// Ships with B21_LegendsOfTheWasteland (source: `resources/papyrus`); unlocks while the player holds
/// `PasswordNote`.
pub const TERMINAL_PASSWORD_NOTE_SCRIPT: &str = "B21_LotW_TerminalPasswordNote";
pub const TERMINAL_PASSWORD_NOTE_SOURCE: &str = include_str!("../../resources/papyrus/B21_LotW_TerminalPasswordNote.psc");

/// Ships with B21_LegendsOfTheWasteland (source: `resources/papyrus`); pushes the body with the current wind.
pub const WIND_DRIVEN_SCRIPT: &str = "B21_LotW_WindDriven";
pub const WIND_DRIVEN_SOURCE: &str = include_str!("../../resources/papyrus/B21_LotW_WindDriven.psc");

/// MSTT models whose source body is wind-driven: `Body Flags` bit 0 on a body with mass (`bhkWindListener` applies a
/// force to every such body each step). It is the only MSTT among FNV's 28,328 and FO3's 19,178 rigid bodies; the other
/// flagged bodies are massless, and the merry-go-round is a 715 kg STAT.
const WIND_DRIVEN_MODELS: &[&str] = &["clutter\\tumbleweednv.nif"];

/// FO4's physics applies no wind to rigid bodies (`GetRandomWindActionFromPool` serves cloth only), so a converted
/// wind-driven static is simulated but never pushed; [`WIND_DRIVEN_SCRIPT`] does the pushing.
pub fn legacy_wind_driven_static(c: &mut Cand) {
    let model = view(c).iter().find(|e| e.is(b"MODL")).and_then(Entry::text).unwrap_or_default();
    if WIND_DRIVEN_MODELS.contains(&model.trim().trim_matches('\0').to_ascii_lowercase().as_str()) {
        edit(c, |e| e.push(Entry::fitted(b"VMAD", wind_driven_vmad(), &[])));
    }
}

/// FO4 `VMAD` v6 / object format 2: the wind script, no properties.
fn wind_driven_vmad() -> Vec<u8> {
    let script = WIND_DRIVEN_SCRIPT;
    let mut d = Vec::new();
    for v in [6u16, 2, 1, script.len() as u16] {
        d.extend_from_slice(&v.to_le_bytes());
    }
    d.extend_from_slice(script.as_bytes());
    d.push(0);
    d.extend_from_slice(&0u16.to_le_bytes());
    d
}

/// FO3/FNV TERM. `SNAM` is one looping-sound FormID (FO4 reads 24-byte sound rows under that 4CC); `PNAM` is the
/// password note (FO4's `PNAM` is the marker colour), so a terminal with a note and no script of its own gets
/// [`TERMINAL_PASSWORD_NOTE_SCRIPT`].
pub fn legacy_terminal(world: &World, c: &mut Cand) {
    let note = view(c).iter().find(|e| e.is(b"PNAM")).and_then(Entry::fk_key);
    let scripted = c.rec.first(b"SCRI").is_some() || c.rec.first(b"VMAD").is_some();
    edit(c, |e| retain(e, &[b"SNAM", b"PNAM"]));
    rewrite_term_menu_rows(world, c);
    if let Some(note) = note.filter(|_| !scripted) {
        let (data, at) = password_note_vmad(note);
        edit(c, |e| e.push(Entry::fitted(b"VMAD", data, &[(at, note)])));
    }
}

/// FO4 `VMAD` v6 / object format 2: the password-note script with its `Object` property. Returns the bytes (the
/// FormID a placeholder the walk fills) and the FormID's offset.
fn password_note_vmad(note: FormKey) -> (Vec<u8>, u32) {
    const PROPERTY_OBJECT: u8 = 1;
    const PROPERTY_EDITED: u8 = 1;
    let (script, property) = (TERMINAL_PASSWORD_NOTE_SCRIPT, "PasswordNote");
    let mut d = Vec::new();
    for v in [6u16, 2, 1, script.len() as u16] {
        d.extend_from_slice(&v.to_le_bytes());
    }
    d.extend_from_slice(script.as_bytes());
    d.push(0);
    d.extend_from_slice(&1u16.to_le_bytes());
    d.extend_from_slice(&(property.len() as u16).to_le_bytes());
    d.extend_from_slice(property.as_bytes());
    d.extend_from_slice(&[PROPERTY_OBJECT, PROPERTY_EDITED]);
    // Object format 2: unused u16, alias i16 (-1 = none), FormID.
    d.extend_from_slice(&0u16.to_le_bytes());
    d.extend_from_slice(&(-1i16).to_le_bytes());
    let at = d.len() as u32;
    d.extend_from_slice(&(note.local & 0x00FF_FFFF).to_le_bytes());
    (d, at)
}

const TERM_ITEM_SUBMENU: u32 = 4;
const TERM_ITEM_SUBMENU_FORCE_REDRAW: u32 = 6;
const TERM_ITEM_DISPLAY_TEXT: u32 = 8;

/// FNV `DESC` is FO4's welcome text. A submenu `TNAM` row keeps its `ANAM` (4, or 6 for force redraw); a row without
/// one becomes a display-text row whose text is the source result text (`RNAM` -> `UNAM`). `ANAM` and `ITID` go before
/// the row's `TNAM`/`UNAM`, and `ISIZ` before the first row (or last, at 0).
pub fn rewrite_term_menu_rows(world: &World, c: &mut Cand) {
    edit(c, |entries| {
        let source = std::mem::take(entries);
        let (mut output, mut first_menu_at, mut next_item_id) = (Vec::with_capacity(source.len()), None, 1u32);
        let mut index = 0;
        while index < source.len() {
            if !source[index].is(b"ITXT") {
                if !matches!(&source[index].sig, b"ISIZ" | b"ANAM" | b"ITID" | b"INAM") {
                    let mut entry = source[index].clone();
                    if entry.is(b"DESC") {
                        entry.sig = *b"WNAM";
                    }
                    output.push(entry);
                }
                index += 1;
                continue;
            }
            // Struct/List ITXT values never come from the decoder (FNV ITXT is a zstring).
            let end = source[index + 1..].iter().position(|e| e.is(b"ITXT")).map_or(source.len(), |o| index + 1 + o);
            let row = &source[index..end];
            let Ok(item_id) = u16::try_from(next_item_id) else {
                index = end;
                continue;
            };
            first_menu_at.get_or_insert(output.len());
            let tnam_at = row.iter().position(|e| e.is(b"TNAM"));
            let item_type = match tnam_at {
                Some(_) if row.iter().filter(|e| e.is(b"ANAM")).any(has_force_redraw) => TERM_ITEM_SUBMENU_FORCE_REDRAW,
                Some(_) => TERM_ITEM_SUBMENU,
                None => TERM_ITEM_DISPLAY_TEXT,
            };
            let note_text = row.iter().find(|e| e.is(b"INAM")).and_then(Entry::fk_key).filter(|_| tnam_at.is_none()).and_then(|note| term_note_text(world, note));
            let text_at = row.iter().position(|e| e.is(b"RNAM"));
            let type_at = tnam_at.or(text_at).unwrap_or(row.len());
            let type_entries = [Entry::uint(b"ANAM", item_type), Entry::uint(b"ITID", u32::from(item_id))];
            for (j, e) in row.iter().enumerate() {
                if j == type_at {
                    output.extend(type_entries.iter().cloned());
                }
                if !matches!(&e.sig, b"ANAM" | b"ITID" | b"INAM") {
                    let mut e = e.clone();
                    if tnam_at.is_none() && e.is(b"RNAM") {
                        e.sig = *b"UNAM";
                        if let Some(text) = &note_text {
                            append_note_text(&mut e, text);
                        }
                    }
                    output.push(e);
                }
            }
            if type_at == row.len() {
                output.extend(type_entries);
                if let Some(text) = &note_text {
                    let mut display = Entry::str(b"UNAM", "");
                    append_note_text(&mut display, text);
                    output.push(display);
                }
            }
            next_item_id += 1;
            index = end;
        }
        let item_count = next_item_id - 1;
        match first_menu_at {
            Some(at) => output.insert(at, Entry::uint(b"ISIZ", item_count)),
            None => output.push(Entry::uint(b"ISIZ", 0)),
        }
        *entries = output;
        append_fo4_term_furniture_data(world, entries);
    });
}

/// `FurnitureForce1stPerson` and `PlayerPathToFurniture`, then the furniture-animation keywords vanilla's
/// desk and wall terminals carry; without them the player has no entry animation for the marker.
const TERM_COMMON_KEYWORDS: [u32; 2] = [0x0A_56D7, 0x06_D5BB];
const TERM_DESK_KEYWORDS: [u32; 2] = [0x02_86E6, 0x0F_CB12];
const TERM_WALL_KEYWORDS: [u32; 1] = [0x0C_2022];

const NOTE_TYPE_TEXT: u8 = 1;

/// A text NOTE's `TNAM`, raw (source codepage) without its terminator. Other note types hand the note over in the
/// row's fragment instead (`conv_fnv_scripting::terminal`).
fn term_note_text(world: &World, note: FormKey) -> Option<Vec<u8>> {
    let note = read_source_record(world, note).filter(|note| note.sig == *b"NOTE")?;
    (note.first(b"DATA")?.first() == Some(&NOTE_TYPE_TEXT)).then(|| note.first(b"TNAM").unwrap_or_default().split(|&b| b == 0).next().unwrap_or_default().to_vec())
}

fn append_note_text(entry: &mut Entry, text: &[u8]) {
    entry.data.pop_if(|b| *b == 0);
    if !entry.data.is_empty() {
        entry.data.extend_from_slice(b"\r\n");
    }
    entry.data.extend_from_slice(text);
    entry.data.push(0);
}

fn append_fo4_term_furniture_data(world: &World, entries: &mut Vec<Entry>) {
    let Some(model) = entries.iter().find(|e| e.is(b"MODL")).and_then(|e| match e.v() {
        V::Str(s) => Some(String::from_utf8_lossy(s).into_owned()),
        V::Bytes(b) => std::str::from_utf8(b).ok().map(|s| s.trim_end_matches('\0').to_string()),
        _ => None,
    }) else {
        return;
    };
    if model.is_empty() {
        return;
    }
    let (pose, offset) = nif_core_native::legacy_terminal::furniture_marker(&model);
    let (marker, furniture_keywords): (_, &[u32]) = match pose {
        nif_core_native::legacy_terminal::TerminalPose::Desk => ("Markers\\MarkerDeskTerminal01.nif", &TERM_DESK_KEYWORDS),
        nif_core_native::legacy_terminal::TerminalPose::Wall => ("Markers\\MarkerWallTerminal3rdP.nif", &TERM_WALL_KEYWORDS),
    };
    add_fo4_keywords(world, entries, &[TERM_COMMON_KEYWORDS.as_slice(), furniture_keywords].concat());
    let mut params = Vec::with_capacity(24);
    for v in offset {
        params.extend_from_slice(&v.to_le_bytes());
    }
    params.extend_from_slice(&0u32.to_le_bytes());
    params.extend_from_slice(&[0xff; 4]);
    entries.extend([
        Entry::bytes(b"PNAM", &[0xcc, 0x4c, 0x33, 0x00]),
        Entry::bytes(b"FNAM", &[]),
        Entry::uint(b"COCT", 0),
        Entry::uint(b"MNAM", 0x4000_0001),
        Entry::bytes(b"WBDT", &[0]),
        Entry::str(b"XMRK", marker),
        Entry::bytes(b"SNAM", &params),
        Entry::uint(b"BSIZ", 0),
    ]);
}

/// Vanilla's seats and leans also carry `FurnitureScaleActorToOne` (12F848): `AIProcess::SitOrSleep` then animates the
/// seated actor to scale 1, so a `HumanChildRace` actor (height 0.825) grows to adult size. Legacy engines never
/// rescale a seated actor and FO3/FNV children share adult seats, so no legacy furniture carries it.
const SEAT_CHAIR_KEYWORDS: [u32; 3] = [0x03_0BB2, 0x14_4A65, 0x18_F692];
const SEAT_STOOL_KEYWORDS: [u32; 3] = [0x07_4EC7, 0x14_4A65, 0x18_F692];
/// `NpcCouchPlayerHouseSit01`'s `AnimFurnCouch`; vanilla couches don't allow eating.
const SEAT_COUCH_KEYWORDS: [u32; 2] = [0x10_013D, 0x18_F692];

/// The FO4 keywords of a FURN that is a seat by its editor id; `None` for markers, beds and the rest.
pub(super) fn seat_keywords(editor_id: &str) -> Option<&'static [u32]> {
    let name = editor_id.to_ascii_lowercase();
    if name.contains("marker") || name.contains("workbench") {
        None
    } else if name.contains("stool") {
        Some(&SEAT_STOOL_KEYWORDS)
    } else if name.contains("couch") || name.contains("sofa") {
        Some(&SEAT_COUCH_KEYWORDS)
    } else if ["chair", "bench", "booth", "throne", "pew"].iter().any(|kind| name.contains(kind)) {
        Some(&SEAT_CHAIR_KEYWORDS)
    } else {
        None
    }
}

const IS_SLEEP_FURNITURE: u32 = 0x02_1B18;
const LEGACY_MNAM_SLEEP: u32 = 0x8000_0000;
/// Interaction point 0 and `HasModel`, as vanilla's sit and lean furniture.
const MNAM_SIT: u32 = 0x4000_0001;
/// `MustExitToTalk` and `IsSleepFurniture`, as vanilla's beds; interaction points are or'd in.
const MNAM_BED: u32 = 0x8800_0000;

/// Legacy `FURN` kinds with an FO4 animation family. Everything else keeps its source fields and stays a plain
/// marker: child bar markers (children have no bar anims), jobs and DLC set-pieces with no FO4 idle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum FurnitureUse {
    Seat(&'static [u32]),
    Bed,
    Marker(&'static [u32]),
}

const GROUND_SIT_KEYWORDS: [u32; 2] = [0x02_99C3, 0x18_F692];

/// `(editor id fragment, vanilla keywords)`: invisible-marker furniture of vanilla's `NPCInvWallLean01`,
/// `NPCInvGroundSit`, `NPCPrisonerFloorSit`, `NPCBarInvShopKeep` and `NPCHandRailCHancock`, the bases of vanilla's Sit
/// package (003896), less `FurnitureScaleActorToOne` as the seats.
const MARKER_FURNITURE: [(&str, &[u32]); 8] = [
    ("wallmarker", &[0x02_4831, 0x18_F692, 0x06_E9C7]),
    ("walldrunk", &[0x02_4831, 0x18_F692, 0x06_E9C7]),
    ("floorsit", &GROUND_SIT_KEYWORDS),
    ("captive", &[0x0D_9C36]),
    ("barkeep", &[0x05_BC4E, 0x18_F691, 0x06_E9C7]),
    ("counterlean", &[0x05_BC4E, 0x18_F691, 0x06_E9C7]),
    ("leanonrail", &[0x0C_18A2, 0x18_F692, 0x06_E9C7]),
    ("raillean", &[0x0C_18A2, 0x18_F692, 0x06_E9C7]),
];

/// fnv/fo3:fo4 source furniture models → their legacy `BSFurnitureMarker` entries, keyed by
/// [`legacy_furniture::model_key`]. The conversion run reads them from the source meshes, as the record pass has no assets.
pub const LEGACY_FURNITURE_MARKERS: &str = "legacy/furniture-markers";
pub type FurnitureMarkers = std::collections::HashMap<String, Vec<legacy_furniture::LegacyMarker>>;

/// Each FURN model of `source` in which `markers` finds any, read from the first of `roots` holding `meshes\<model>`.
pub fn read_furniture_markers<M>(source: &conv_core::plugin::Plugin, roots: &[&std::path::Path], markers: fn(&nif_core_native::model::NifFile) -> Vec<M>) -> std::collections::HashMap<String, Vec<M>> {
    let models: std::collections::BTreeSet<String> = source
        .form_ids(b"FURN")
        .iter()
        .filter_map(|&raw| source.read(raw)?.first(b"MODL").map(conv_translate::default::zstring))
        .filter(|model| !model.is_empty())
        .map(|model| legacy_furniture::model_key(&model))
        .collect();
    models
        .into_iter()
        .filter_map(|model| {
            let path = roots.iter().map(|root| root.join("meshes").join(&model)).find(|path| source_vfs::is_file(&path))?;
            let nif = nif_core_native::model::NifFile::from_bytes_raw_arrays(&source_vfs::read(path).ok()?, None).ok()?;
            Some((model, markers(&nif))).filter(|(_, markers)| !markers.is_empty())
        })
        .collect()
}

fn model_markers<'w>(world: &'w World, model: &str) -> Option<&'w [legacy_furniture::LegacyMarker]> {
    let markers = world.registries.try_get::<FurnitureMarkers>(LEGACY_FURNITURE_MARKERS)?.first()?.get(&legacy_furniture::model_key(model))?;
    (!markers.is_empty()).then_some(markers.as_slice())
}

/// The model entries a source FURN enables (`MNAM` bits 0-23). A FURN enabling none (FO3's `AnchPodChair01`) is
/// taken as using them all, as the single fixed seat it got before did.
fn enabled_entries(legacy_mnam: u32) -> u32 {
    match legacy_mnam & 0x00FF_FFFF {
        0 => u32::MAX,
        bits => bits,
    }
}

pub(super) fn legacy_furniture_use(world: &World, editor_id: &str, mnam: u32, model: &str) -> Option<FurnitureUse> {
    let name = editor_id.to_ascii_lowercase();
    if let Some(keywords) = seat_keywords(editor_id) {
        return Some(FurnitureUse::Seat(keywords));
    }
    // NVRouletteTable carries the sleep bit but is a dealer position.
    if mnam & LEGACY_MNAM_SLEEP != 0 && !name.contains("roulette") {
        return Some(FurnitureUse::Bed);
    }
    // DLC04BreakThroughWallMarker is a door-breaking set-piece, not a lean.
    MARKER_FURNITURE
        .iter()
        .find(|(fragment, ..)| name.contains(fragment) && !name.contains("breakthrough"))
        .map(|&(_, keywords)| FurnitureUse::Marker(keywords))
        .or_else(|| model_seat(&name, mnam, model_markers(world, model)?))
}

/// A FURN no editor id names (school desks, cushions, an outhouse, invisible sit markers) whose enabled model markers
/// all end seated: ground-sit types (17, 18) as `NPCInvGroundSit`, the stool type (15) as a stool, the rest as a chair.
/// FNV's `DanceMarker01` borrows the floor-sit model for a dance idle, which FO4 has no furniture for.
fn model_seat(name: &str, mnam: u32, markers: &[legacy_furniture::LegacyMarker]) -> Option<FurnitureUse> {
    let enabled = enabled_entries(mnam);
    let kinds: Vec<u8> = markers.iter().enumerate().filter(|(i, _)| enabled.checked_shr(*i as u32).is_some_and(|bits| bits & 1 != 0)).map(|(_, m)| m.kind).collect();
    if kinds.is_empty() || name.contains("dance") || !kinds.iter().all(|&kind| legacy_furniture::animation(kind) == legacy_furniture::SIT) {
        return None;
    }
    Some(if kinds.iter().any(|kind| matches!(kind, 17 | 18)) {
        FurnitureUse::Marker(&GROUND_SIT_KEYWORDS)
    } else if kinds.contains(&15) {
        FurnitureUse::Seat(&SEAT_STOOL_KEYWORDS)
    } else {
        FurnitureUse::Seat(&SEAT_CHAIR_KEYWORDS)
    })
}

/// Per bed model: stem, FO4 marker heading in degrees, floor Z, and whether it is a floor bed. Read from each source
/// NIF's `BSFurnitureMarker`. `SleepBed.nif` lies with its head at local -X, and legacy position ref 1 stands at the
/// bed's side facing it, so the frame-bed heading is the ref-1 heading (ref 2 is the same minus 180).
/// `MarkerSleep01.nif` (floor beds) lies head +Y at heading 0, a quarter turn from `SleepBed.nif`, so floor beds are
/// the ref-3 heading minus 90 (ref 5 alike).
const LEGACY_BEDS: [(&str, f32, f32, bool); 29] = [
    ("bedtwin01", 90.0, -29.131, false),
    ("bedqueen01", 90.0, -29.772, false),
    ("bedframe01bunk", 90.0, -61.748, false),
    ("bedmattress01", 90.0, -30.825, false),
    ("vbedsingle01", 270.0, -36.593, false),
    ("vbedsingler01", 270.0, -36.593, false),
    ("bedheart", 299.4, 0.0, false),
    ("dukovsbed01", 270.0, -29.093, false),
    ("enclavebed01", 90.0, -29.131, false),
    ("hotelqueenbed01", 270.0, 0.0, false),
    ("navalcot01", 0.0, -26.874, false),
    ("navalcot02", 0.0, -26.874, false),
    ("dlcanchcot01", 0.0, -26.874, false),
    ("subqueenbed01", 270.0, -29.093, false),
    ("subqueenbed01dirty", 270.0, -29.093, false),
    ("subsinglebed01", 270.0, -36.593, false),
    ("subsinglebeddirty01", 270.0, -36.593, false),
    ("novac_bedqueen", 270.0, -29.579, false),
    ("nv_bedtwin01", 270.0, -29.579, false),
    ("nv_bedqueen01", 270.0, -29.579, false),
    ("gamorrahbed01", 74.4, 0.0, false),
    ("nvdlc01bed", 270.0, -2.304, false),
    ("floorbedmatress01", 0.0, -6.398, true),
    ("supermutantbedding01", 270.0, 0.0, true),
    ("oasisbed01", 270.0, -6.195, true),
    ("floorsleepleft", 270.0, 0.0, true),
    ("floorsleepright", 270.0, 0.0, true),
    ("nv_bedroll_caesar_markers", 180.0, 0.0, true),
    ("nvdlc02bighornerhidebedsleepmarker", 270.0, 0.0, true),
];

fn legacy_bed(model: &str) -> Option<(f32, f32, bool)> {
    let lower = model.replace('\\', "/").to_ascii_lowercase();
    let stem = lower.rsplit('/').next().unwrap_or(&lower).trim_end_matches(".nif");
    LEGACY_BEDS.iter().find(|row| row.0 == stem).map(|row| (row.1, row.2, row.3))
}

/// A `SNAM` row: x, y, z, heading, no required keyword, entry byte. `normalize_fo4_projected_furniture_marker_parameters`
/// fills the row's last three bytes.
fn marker_row(pose: [f32; 4], entry: u8) -> Vec<u8> {
    let mut row = Vec::with_capacity(24);
    for v in pose {
        row.extend_from_slice(&v.to_le_bytes());
    }
    row.extend_from_slice(&[0, 0, 0, 0, entry, 0xff, 0xff, 0xff]);
    row
}

/// The bed's `SNAM` rows and interaction bits: `FurnitureMarker` count follows the source's active markers, one
/// sleeper centred, or two a vanilla double-bed apart along the width.
fn bed_markers(legacy_mnam: u32, heading_degrees: f32, floor: f32) -> (Vec<u8>, u32) {
    let sleepers = (legacy_mnam & 0x3F).count_ones().max(1) as usize;
    let heading = heading_degrees.to_radians();
    let across = [heading.sin(), heading.cos()];
    let mut rows = Vec::with_capacity(24 * sleepers);
    for i in 0..sleepers {
        let (side, entry) = match (sleepers, i) {
            (1, _) => (0.0, 0xEC),
            (_, 0) => (22.0, 0xE4),
            (_, 1) => (-22.0, 0xE8),
            _ => (0.0, 0xEC),
        };
        rows.extend(marker_row([across[0] * side, across[1] * side, floor, heading], entry));
    }
    (rows, (1u32 << sleepers) - 1)
}

/// `FurnitureAllowEnterThroughGeometry` and `FurnitureAllowExitThroughGeometry`. `CollectMarkerDataFunctor`
/// sphere-casts each enter and exit animation's path and drops every one that touches anything but actors and the
/// furniture itself. Legacy rooms are laid out for the legacy animations, so FO4's paths graze the table, wall or
/// crate beside the seat and the actor never sits or, seated at load, never stands up.
pub const THROUGH_GEOMETRY_KEYWORDS: [u32; 2] = [0x1C_C206, 0x12_FD88];

/// The `SNAM` bit of the enters that start from standing. FO4's chair and couch stand 55 units in front of the seat.
pub const STANDING_ENTRY: u16 = 0x10;

/// FO4 enables markers 0-21 (`TESFurniture::GetMarkerEnabled`).
const FO4_FURNITURE_MARKERS: usize = 22;

/// The FURN side of the model's FO4 markers, the same [`legacy_furniture::fo4_markers`] the NIF stage writes to its
/// `BSFurnitureMarkerNode`, so `MNAM` bit `i`, `SNAM` row `i` and `FNPR` `i` are the NIF's marker `i`. A marker is
/// enabled when the source enables one of the entries it came from and it plays this kind's animation (a couch's lean
/// spot stays off). Seats and leans allow every enter animation, as FO4's sets lack sides, except a side whose spots
/// the source all leaves off (FO3's school desks). A chair or couch without an open front spot has its table there: FO4
/// takes the nearest enter without asking the navmesh, so one from the front left the actor beside the desk. A bed
/// allows only its sleeper's sides, as vanilla's beds. `None` when no marker is enabled.
fn model_layout(furniture_use: FurnitureUse, legacy: &[legacy_furniture::LegacyMarker], legacy_mnam: u32) -> Option<(u32, Vec<u8>, Vec<Entry>)> {
    let enabled_sources = enabled_entries(legacy_mnam);
    let animation = match furniture_use {
        FurnitureUse::Seat(_) => Some(legacy_furniture::SIT),
        FurnitureUse::Bed => Some(legacy_furniture::SLEEP),
        FurnitureUse::Marker(_) => None,
    };
    let (mut enabled, mut rows, mut entry_points) = (0u32, Vec::new(), Vec::new());
    for (i, marker) in legacy_furniture::fo4_markers(legacy).into_iter().take(FO4_FURNITURE_MARKERS).enumerate() {
        if marker.sources & enabled_sources != 0 && animation.is_none_or(|a| a == marker.animation) {
            enabled |= 1 << i;
        }
        let sides = |spots: u32| {
            legacy.iter().enumerate().filter(|(j, _)| spots.checked_shr(*j as u32).is_some_and(|s| s & 1 != 0)).fold(0u16, |all, (_, spot)| all | legacy_furniture::entry_side(spot.kind))
        };
        let open = sides(marker.sources & enabled_sources);
        let mut blocked = sides(marker.sources & !enabled_sources) & !open;
        if matches!(furniture_use, FurnitureUse::Seat(keywords) if *keywords != SEAT_STOOL_KEYWORDS) && open & legacy_furniture::FRONT == 0 {
            blocked |= legacy_furniture::FRONT | STANDING_ENTRY;
        }
        let allowed = match furniture_use {
            FurnitureUse::Bed => 0xE0 | (marker.entry & (legacy_furniture::RIGHT | legacy_furniture::LEFT)) as u8,
            _ => 0xFF & !(blocked as u8),
        };
        rows.extend(marker_row([marker.offset[0], marker.offset[1], marker.offset[2], marker.heading], allowed));
        entry_points.push(Entry::bytes(b"FNPR", &[marker.animation.to_le_bytes(), marker.entry.to_le_bytes()].concat()));
    }
    (enabled != 0).then_some((enabled, rows, entry_points))
}

/// FO4's furniture idles branch on `AnimFurn*` keywords and legacy FURN carries only `MNAM`. Gives each usable kind
/// the keywords of its vanilla base: seats `NpcChairFederalistSit01` (couches `NpcCouchPlayerHouseSit01`), frame beds
/// `NpcBedVaultLay02`, floor beds `NpcBedGroundSleep01`, markers per [`MARKER_FURNITURE`]. `SNAM` rows are the markers
/// the engine uses (`TESFurniture::LoadFurnitureData`, `CollectMarkerDataFunctor`); the NIF node is not read. The rows
/// come from the model's own markers ([`model_layout`]); without them (a subset session, a model the source lacks) a
/// seat or marker gets one row at the model's floor and a bed the [`LEGACY_BEDS`] layout.
pub(super) fn legacy_furniture(world: &World, c: &mut Cand) {
    let editor_id = eid(c).unwrap_or_default();
    edit(c, |entries| {
        let legacy_mnam = entries.iter().find(|e| e.is(b"MNAM")).filter(|e| e.data.len() == 4).map_or(0, |e| u32_at(&e.data, 0));
        let model = entries.iter().find(|e| e.is(b"MODL")).map_or(String::new(), |e| String::from_utf8_lossy(e.data.split(|&b| b == 0).next().unwrap_or_default()).into_owned());
        let Some(furniture_use) = legacy_furniture_use(world, &editor_id, legacy_mnam, &model) else { return };
        let bound_z = |at: usize| entries.iter().find(|e| e.is(b"OBND")).filter(|e| e.data.len() == 12).map_or(0, |e| i32::from(i16::from_le_bytes([e.data[at], e.data[at + 1]])));
        let (floor, height) = (bound_z(4) as f32, bound_z(10) - bound_z(4));
        retain(entries, &[b"MNAM"]);
        let (keywords, mut mnam, mut entry_points, mut markers): (Vec<u32>, u32, Vec<Entry>, Vec<u8>) = match furniture_use {
            // Sit, entered from the front, right or left.
            FurnitureUse::Seat(keywords) => (keywords.to_vec(), MNAM_SIT, vec![Entry::bytes(b"FNPR", &[0x01, 0x00, 0x0D, 0x00])], marker_row([0.0, 0.0, floor, 0.0], 0xFF)),
            FurnitureUse::Bed => {
                // A model outside the table (none in the shipped games) still sleeps; only its head end may be wrong.
                let (heading, floor, floor_bed) = legacy_bed(&model).unwrap_or((90.0, floor, height < 20));
                let keywords = vec![IS_SLEEP_FURNITURE, if floor_bed { 0x03_ADA2 } else { 0x0B_C262 }];
                let (rows, interaction_points) = bed_markers(legacy_mnam, heading, floor);
                (keywords, MNAM_BED | interaction_points, Vec::new(), rows)
            }
            FurnitureUse::Marker(keywords) => (keywords.to_vec(), MNAM_SIT, Vec::new(), marker_row([0.0; 4], 0xFF)),
        };
        if let Some((enabled, rows, points)) = model_markers(world, &model).and_then(|legacy| model_layout(furniture_use, legacy, legacy_mnam)) {
            mnam = (mnam & !0x003F_FFFF) | enabled;
            (markers, entry_points) = (rows, points);
        }
        add_fo4_keywords(world, entries, &[keywords.as_slice(), &THROUGH_GEOMETRY_KEYWORDS].concat());
        entries.extend([Entry::bytes(b"PNAM", &[0; 4]), Entry::bytes(b"FNAM", &[0; 2]), Entry::uint(b"MNAM", mnam), Entry::bytes(b"WBDT", &[0])]);
        entries.extend(entry_points);
        entries.push(Entry::bytes(b"SNAM", &markers));
    });
}

fn weapon_animation_fields_valid(entries: &[Entry]) -> bool {
    // Reads the raw DNAM: the decoder builds no named struct.
    let Some(b) = entries.iter().find(|e| e.is(b"DNAM")).and_then(Entry::raw).filter(|b| b.len() >= 96) else { return false };
    [4, 60].iter().all(|&o| f32_at(b, o).is_finite() && f32_at(b, o) > 0.0) && [64, 88, 92].iter().all(|&o| f32_at(b, o).is_finite() && f32_at(b, o) >= 0.0)
}

/// Needs valid animation fields and a non-empty `NNAM` node.
pub fn embedded_weapon_node(entries: &[Entry]) -> Option<String> {
    if !weapon_animation_fields_valid(entries) {
        return None;
    }
    let node = entries.iter().find(|e| e.is(b"NNAM"))?;
    let node = match node.v() {
        V::Str(s) => String::from_utf8_lossy(s).into_owned(),
        V::Bytes(b) => std::str::from_utf8(b.split(|&x| x == 0).next()?).ok()?.to_string(),
        _ => return None,
    };
    (!node.is_empty()).then_some(node)
}

/// The plugin name of a weapon's embedded slot key (`XXXXXX:Plugin`, any case). Mapper seeding interns it before
/// the run ([`intern_embedded_weapon_slots`]).
pub fn embedded_slot_plugin(weapon: &str) -> String {
    let encoded: String = weapon.to_ascii_lowercase().bytes().map(|b| format!("{b:02x}")).collect();
    format!("B21_LegacyEmbeddedSlot_{encoded}.esm")
}

pub fn weapon_slot_name(world: &World, key: FormKey) -> String {
    format!("{:06X}:{}", key.local, world.names.name(key.plugin))
}

/// Interns the embedded-slot plugin of every source WEAP with an embedded node, so `bind_embedded_weapon_slot` can
/// name its key. Returns the weapons (`XXXXXX:Plugin`).
pub fn intern_embedded_weapon_slots(world: &mut World) -> Vec<String> {
    let decoder = conv_translate::default::Decoder::new(world);
    let mut weapons = Vec::new();
    for &raw in world.source.form_ids(b"WEAP") {
        let Some(rec) = world.source.read(raw) else { continue };
        let d = decoder.decode(world, &rec);
        let c = Cand::new(d.trec.key, d.trec, d.kinds);
        if embedded_weapon_node(&view(&c)).is_some() {
            weapons.push(weapon_slot_name(world, c.rec.key));
        }
    }
    for w in &weapons {
        world.names.intern(&embedded_slot_plugin(w));
    }
    weapons
}

/// WEAP `ETYP` := the embedded weapon slot's source key (mapped to its generated EQUP by seeding).
pub fn bind_embedded_weapon_slot(world: &World, c: &mut Cand) {
    let weapon = weapon_slot_name(world, c.rec.key);
    edit(c, |entries| {
        if embedded_weapon_node(entries).is_none() {
            return;
        }
        let plugin = embedded_slot_plugin(&weapon);
        let slot = FormKey { plugin: world.names.get(&plugin).unwrap_or_else(|| panic!("{plugin}: embedded weapon slots are interned by mapper seeding")), local: 1 };
        match entries.iter_mut().find(|e| e.is(b"ETYP")) {
            Some(e) => *e = Entry::fk(b"ETYP", slot),
            None => entries.push(Entry::fk(b"ETYP", slot)),
        }
    });
}

const FNV_MELEE_EQUIPMENT_TYPE: i64 = 3;
const FNV_UNARMED_EQUIPMENT_TYPE: i64 = 4;
const FO4_GRENADE_EQUIP: u32 = 0x04_6AAC;
const FO4_RIGHT_HAND_EQUIP: u32 = 0x01_3F42;
const FO4_UNARMED_WEAPON_EQUIP: u32 = 0x04_334D;
const FO4_BOTH_HANDS_EQUIP: u32 = 0x01_3F45;

/// A legacy `WEAP.ETYP` equipment-type ordinal becomes the FO4 EQUP it means (an ordinal read as a
/// FormID is a marker STAT or nothing, and activating an actor holding it crashes FO4).
pub fn relayout_weap_equipment_type(world: &World, c: &mut Cand) {
    edit(c, |entries| {
        let mut etyp = entries.iter().filter(|e| e.is(b"ETYP"));
        let Some(first) = etyp.next() else { return };
        if etyp.next().is_some() {
            return;
        }
        let Some(equipment_type) = (match first.v() {
            V::Int(v) => Some(v),
            V::Uint(v) => i64::try_from(v).ok(),
            _ => None,
        }) else {
            return;
        };
        let animation_type = entries.iter().find(|e| e.is(b"DNAM")).and_then(Entry::raw).and_then(|b| b.get(0..4)).map(|b| u32::from_le_bytes(b.try_into().unwrap()));
        let local = if animation_type.is_some_and(|k| matches!(k, 10..=13)) {
            FO4_GRENADE_EQUIP
        } else {
            match equipment_type {
                FNV_MELEE_EQUIPMENT_TYPE => FO4_RIGHT_HAND_EQUIP,
                FNV_UNARMED_EQUIPMENT_TYPE => FO4_UNARMED_WEAPON_EQUIP,
                _ => FO4_BOTH_HANDS_EQUIP,
            }
        };
        let target = key(world, FO4_MASTER, local);
        for e in entries.iter_mut().filter(|e| e.is(b"ETYP")) {
            *e = Entry::fk(b"ETYP", target);
        }
    });
}

/// REFR `XRMR`: FO4 narrows the room count to a byte and writes flags 0 plus default bytes; an
/// unreadable count drops the `XRMR` and its `XLRM` rows.
pub fn relayout_refr_xrmr(entries: &mut Vec<Entry>) {
    let source = std::mem::take(entries);
    let mut index = 0;
    while index < source.len() {
        let e = &source[index];
        if !e.is(b"XRMR") {
            entries.push(e.clone());
            index += 1;
            continue;
        }
        let count = match e.v() {
            V::Bytes(b) if b.len() == 4 => Some(u64::from(u16::from_le_bytes([b[0], b[1]]))),
            V::Uint(v) => Some(v),
            V::Int(v) if v >= 0 => Some(v as u64),
            _ => None,
        }
        .and_then(|n| u8::try_from(n).ok());
        index += 1;
        match count {
            Some(n) if e.raw().is_some() => entries.push(Entry::bytes(b"XRMR", &[n, 0, 1, 0])),
            Some(n) => entries.push(Entry::fitted(b"XRMR", vec![n, 0, 1, 0], &[])),
            None => {
                while index < source.len() && source[index].is(b"XLRM") {
                    index += 1;
                }
            }
        }
    }
}

/// FNV/FO3 radius broadcast type; the others (everywhere, worldspace, linked interiors, current cell) have
/// no FO4 range and become `IgnoresDistanceChecks`, the shape of Diamond City Radio's transmitter.
const LEGACY_RADIO_RADIUS: u32 = 0;
const FO4_RADIO_IGNORES_DISTANCE_CHECKS: u32 = 1;

/// REFR `XRDO`: FNV/FO3 `range, broadcast type, static %, position ref` -> FO4 `frequency, min weak, max weak,
/// flags`. The signal is clean up to `min weak` and fades to nothing at `max weak`, so the legacy static band (the
/// outer `static %` of the radius) starts at `range * (1 - static/100)`. FO4 has no position reference. Frequency stays
/// 0: `RegisterRadioTransmitterImpl` ignores a transmitter at 0, and `wire_legacy_radio_stations` gives each station
/// it wires its own.
pub fn relayout_refr_xrdo(entries: &mut Vec<Entry>) {
    entries.retain_mut(|e| {
        if !e.is(b"XRDO") {
            return true;
        }
        let Some(b) = e.raw().filter(|b| b.len() >= 12) else { return false };
        let (range, kind, static_percent) = (f32_at(b, 0), u32_at(b, 4), f32_at(b, 8));
        let (min, max, flags) = if kind == LEGACY_RADIO_RADIUS {
            (range * (1.0 - static_percent.clamp(0.0, 100.0) / 100.0), range, 0)
        } else {
            (0.0, 0.0, FO4_RADIO_IGNORES_DISTANCE_CHECKS)
        };
        let data = [0.0f32.to_le_bytes(), min.to_le_bytes(), max.to_le_bytes(), flags.to_le_bytes()].concat();
        *e = Entry::bytes(b"XRDO", &data);
        true
    });
}

/// ADDN `DNAM`: keep the shared particle cap, FO4 default flags; an unreadable value drops it.
pub fn relayout_addn_dnam(entries: &mut Vec<Entry>) {
    for e in entries.iter_mut().filter(|e| e.is(b"DNAM")) {
        let cap = match e.v() {
            V::Uint(v) => Some(v),
            V::Int(v) if v >= 0 => Some(v as u64),
            _ => None,
        };
        let replaced = match e.v() {
            V::Bytes(b) if b.len() == 4 => Some(Entry::bytes(b"DNAM", &[b[0], b[1], 0, 0])),
            _ => cap.and_then(|n| u16::try_from(n).ok()).map(|cap| Entry::fitted(b"DNAM", [cap.to_le_bytes(), [0, 0]].concat(), &[])),
        };
        *e = replaced.unwrap_or_else(|| Entry { sig: *b"DNAM", data: Vec::new(), kind: Kind::None, sites: Vec::new() });
    }
    entries.retain(|e| !(e.is(b"DNAM") && e.kind == Kind::None));
}

const PROJ_TARGET_DNAM_SIZE: usize = 93;
const PROJ_TYPE_MISSILE: u16 = 1;
const PROJ_TYPE_BEAM: u16 = 4;
const PROJ_TYPE_FLAME: u16 = 8;
const FO4_FLAME_SPRAY_MODEL: &str = r"Effects\FlameThrowerProjectileSprayMedium01.nif";
const FO4_FLAME_MUZZLE_FLASH_MODEL: &str = r"Effects\FlameThrowerMuzzleFlash01.nif";
const PROJ_FLAG_HITSCAN: u16 = 0x0001;
const PROJ_FLAG_ALT_TRIGGER: u16 = 0x0004;
const PROJ_FLAG_MUZZLE_FLASH: u16 = 0x0008;
const PROJ_FLAG_SUPERSONIC: u16 = 0x0080;
const PROJ_FLAG_PASS_THROUGH_SMALL_TRANSPARENT: u16 = 0x0200;
const PROJ_FLAG_PENETRATES_GEOMETRY: u16 = 0x0800;

fn proj_type_for_fo4(source_type: u16) -> u16 {
    match source_type {
        1 | 2 | 4 | 8 => source_type,
        // Continuous Beam is FO4's Beam; unknown values fall back to Missile.
        16 => 4,
        _ => 1,
    }
}

fn build_fo4_proj_dnam(source: Option<&[u8]>) -> Vec<u8> {
    let mut target = vec![0u8; PROJ_TARGET_DNAM_SIZE];
    target[2..4].copy_from_slice(&1u16.to_le_bytes());
    let Some(source) = source.filter(|b| matches!(b.len(), 68 | 84)) else { return target };
    target[0..2].copy_from_slice(&(u16::from_le_bytes([source[0], source[1]]) & 0x03ef).to_le_bytes());
    target[2..4].copy_from_slice(&proj_type_for_fo4(u16::from_le_bytes([source[2], source[3]])).to_le_bytes());
    // Tracer chance and the FNV rotation/bouncy tail have no FO4 meaning; raw FormIDs here are
    // remapped later by the struct-FormID fixup at their FO4 offsets.
    for (s, t) in [(4, 4), (8, 8), (12, 12), (16, 16), (20, 20), (28, 24), (32, 28), (36, 32), (40, 36), (44, 40), (48, 44), (52, 48), (56, 52), (60, 56), (64, 60)] {
        target[t..t + 4].copy_from_slice(&source[s..s + 4]);
    }
    let flags = u16::from_le_bytes([target[0], target[1]]);
    let source_type = u16::from_le_bytes([target[2], target[3]]);
    // Vanilla FO4 has no Hitscan projectile: every bullet is a Beam that line-traces its range (Projectile10mm).
    if flags & PROJ_FLAG_HITSCAN != 0 && source_type == PROJ_TYPE_MISSILE {
        target[0..2].copy_from_slice(&((flags & !(PROJ_FLAG_HITSCAN | PROJ_FLAG_SUPERSONIC)) | PROJ_FLAG_PASS_THROUGH_SMALL_TRANSPARENT | PROJ_FLAG_PENETRATES_GEOMETRY).to_le_bytes());
        target[2..4].copy_from_slice(&PROJ_TYPE_BEAM.to_le_bytes());
        target[4..8].copy_from_slice(&0f32.to_le_bytes());
        target[8..12].copy_from_slice(&1000f32.to_le_bytes());
        target[68..72].copy_from_slice(&10f32.to_le_bytes());
        target[72..76].copy_from_slice(&0.5f32.to_le_bytes());
        target[76..80].copy_from_slice(&0.25f32.to_le_bytes());
    }
    // FNV has no lifetime, relaunch or tracer fields, so a source Beam (lasers, plasma, Tesla) left them 0 and FO4
    // drew no beam. Vanilla LaserRifleBeamRed (Fallout4.esm 09C663) carries this shape; fade stays the source's.
    if source_type == PROJ_TYPE_BEAM {
        for (at, value) in [(68, 10.0f32), (72, 0.2), (76, 0.1)] {
            target[at..at + 4].copy_from_slice(&value.to_le_bytes());
        }
        target[88] = 1;
    }
    // FO4 draws a flamer stream only as a run of short-lived Flame projectiles relaunched along the shot; a
    // hitscan Flame with no lifetime dies on launch and shows nothing. Every vanilla Flame PROJ
    // (FlamerProjectileStreamMedium) carries this shape; the range stays the source's.
    if source_type == PROJ_TYPE_FLAME {
        let dropped = PROJ_FLAG_HITSCAN | PROJ_FLAG_SUPERSONIC | PROJ_FLAG_ALT_TRIGGER | PROJ_FLAG_MUZZLE_FLASH;
        target[0..2].copy_from_slice(&((flags & !dropped) | PROJ_FLAG_PASS_THROUGH_SMALL_TRANSPARENT).to_le_bytes());
        for (at, value) in [(4, 0.3f32), (8, 1000.0), (44, 0.5), (68, 5.0), (72, 0.7), (76, 0.01)] {
            target[at..at + 4].copy_from_slice(&value.to_le_bytes());
        }
    }
    target
}

/// FO4's PROJ contract is one empty `DATA` then one 93-byte `DNAM`; source `DNAM`/`NAM2` never carry over.
pub fn relayout_proj_data(entries: &mut Vec<Entry>) {
    let dnam = build_fo4_proj_dnam(entries.iter().find(|e| e.is(b"DATA")).and_then(Entry::raw));
    let at = entries.iter().position(|e| matches!(&e.sig, b"DATA" | b"DNAM" | b"NAM2")).unwrap_or(entries.len());
    retain(entries, &[b"DATA", b"DNAM", b"NAM2"]);
    entries.insert(at, Entry::bytes(b"DATA", &[]));
    entries.insert(at + 1, Entry::bytes(b"DNAM", &dnam));
}

/// FO4's Flame projectile draws a lag-bone spray mesh; FNV/FO3's strip-particle flame and muzzle-flash NIFs
/// emit once and then stay empty on every later shot, so legacy flames take vanilla FO4's flamer models.
/// A post step: it runs after `normalize_model_paths`, which would root these vanilla paths under `fnv\`.
pub fn use_fo4_flame_models(_: &World, c: &mut Cand) -> Outcome {
    if c.rec.sig == *b"PROJ" {
        edit(c, swap_flame_models);
    }
    Outcome::KEEP
}

fn swap_flame_models(entries: &mut Vec<Entry>) {
    let flame = entries.iter().find(|e| e.is(b"DNAM")).and_then(Entry::raw).is_some_and(|d| d.len() == PROJ_TARGET_DNAM_SIZE && u16::from_le_bytes([d[2], d[3]]) == PROJ_TYPE_FLAME);
    if !flame {
        return;
    }
    retain(entries, &[b"MODT"]);
    for e in entries.iter_mut() {
        match &e.sig {
            b"MODL" => *e = Entry::str(b"MODL", FO4_FLAME_SPRAY_MODEL),
            b"NAM1" => *e = Entry::str(b"NAM1", FO4_FLAME_MUZZLE_FLASH_MODEL),
            _ => {}
        }
    }
}

const FO4_LAND_VERTS: usize = 289;
/// BTXT plus ATXT slots 0..=2. `BSLightingShaderProperty::SetLandscapeTextureSet` binds no texture for an index over
/// 3, so the weight of a later ATXT draws nothing: the ground darkens there and the patch ends in a straight line at
/// the quadrant edge. Vanilla Commonwealth quadrants stay within four texture sets (15372 of 15382).
const FO4_MAX_LAND_TEXTURES: usize = 4;
/// LAND `DATA` bit: the record carries texture layers.
const LAND_HAS_LAYERS: u8 = 0x4;

/// `LDirtWasteland01` in both Fallout3.esm and FalloutNV.esm: the LTEX for `sDefaultLandDiffuseTexture`
/// (DirtWasteland01.dds), which those games draw for a null ATXT or absent BTXT. FO4 would draw CommonwealthDefault01
/// there instead.
const LEGACY_DEFAULT_LTEX: u32 = 0x015457;
/// `BurntGround01`: its diffuse ships in neither game's archives, so it draws as the default too.
const LEGACY_LTEX_WITHOUT_TEXTURE: u32 = 0x0BB209;

/// [`LEGACY_DEFAULT_LTEX`] in the base game: the source itself for a base run, its first master (the game
/// ESM) for a user mod, which does not hold the record.
fn legacy_default_ltex(world: &World) -> FormKey {
    base_game_key(world, LEGACY_DEFAULT_LTEX)
}

fn base_game_key(world: &World, local: u32) -> FormKey {
    key(world, world.source.masters.first().unwrap_or(&world.source.name), local)
}

struct LandLayer {
    head: Option<Entry>,
    weights: Vec<f32>,
}

fn land_texture_key(head: &Entry) -> Option<FormKey> {
    head.sites.iter().find_map(|(off, site)| match site {
        conv_translate::site::SiteKind::FormRef(key) if *off == 0 => Some(*key),
        _ => None,
    })
}

/// The decoder leaves a layer head as raw bytes. Naming its texture by key, as the null-layer default does,
/// gives one texture one identity: in the record, and against the quadrants around it.
fn key_land_head(world: &World, head: &mut Entry) {
    if matches!(&head.sig, b"BTXT" | b"ATXT")
        && head.sites.is_empty()
        && head.data.len() >= 4
        && let Some(texture) = raw_key(world, u32_at(&head.data, 0))
    {
        head.data[..4].copy_from_slice(&texture.local.to_le_bytes());
        *head = Entry::fitted(&head.sig, std::mem::take(&mut head.data), &[(0, texture)]);
    }
}

type LandTexture = (Option<FormKey>, u32);

fn land_texture_id(head: Option<&Entry>) -> LandTexture {
    match head.map(|e| (land_texture_key(e), u32_at(&e.data, 0))) {
        Some((Some(key), _)) => (Some(key), 0),
        Some((None, raw)) => (None, raw),
        None => (None, 0),
    }
}

fn set_land_layer_index(head: &mut Entry, sig: &[u8; 4], layer: i16) {
    head.sig = *sig;
    head.data[6..8].copy_from_slice(&layer.to_le_bytes());
}

fn resolve_null_land_head(head: Option<Entry>, sig: &[u8; 4], quadrant: u8, default_ltex: Option<FormKey>) -> Option<Entry> {
    let is_null = head.as_ref().is_none_or(|e| match land_texture_key(e) {
        Some(key) => default_ltex.is_some_and(|d| key.plugin == d.plugin) && key.local == LEGACY_LTEX_WITHOUT_TEXTURE,
        None => u32_at(&e.data, 0) == 0,
    });
    match default_ltex {
        Some(key) if is_null => {
            let data = [key.local.to_le_bytes(), [quadrant, 0, 0, 0]].concat();
            Some(Entry::fitted(sig, data, &[(0, key)]))
        }
        _ => head,
    }
}

/// Additive weights by texture: FO4 derives the BTXT weight as `255 - sum(ATXT)`, and vanilla FO4 never
/// exceeds that sum, but FNV/FO3 do at 6% of vertices. The base stays first.
fn additive_land_layers(base: Option<Entry>, layers: Vec<(Entry, Vec<f32>)>) -> Vec<LandLayer> {
    let mut out = vec![LandLayer { head: base, weights: vec![0.0; FO4_LAND_VERTS] }];
    for vertex in 0..FO4_LAND_VERTS {
        let total: f32 = layers.iter().map(|(_, opacity)| opacity[vertex]).sum();
        out[0].weights[vertex] = (1.0 - total).max(0.0);
    }
    for (head, opacity) in layers {
        let id = land_texture_id(Some(&head));
        let at = match out.iter().position(|layer| land_texture_id(layer.head.as_ref()) == id) {
            Some(at) => at,
            None => {
                out.push(LandLayer { head: Some(head), weights: vec![0.0; FO4_LAND_VERTS] });
                out.len() - 1
            }
        };
        for (weight, value) in out[at].weights.iter_mut().zip(opacity) {
            *weight += value;
        }
    }
    for vertex in 0..FO4_LAND_VERTS {
        let total: f32 = out.iter().map(|layer| layer.weights[vertex]).sum();
        if total > 1.0 {
            out.iter_mut().for_each(|layer| layer.weights[vertex] /= total);
        }
    }
    out
}

/// Shared-edge weight ranks first: a neighbouring quadrant that keeps a dropped texture shows it as a straight seam.
fn retain_fo4_land_layers(layers: &mut Vec<LandLayer>) {
    if layers.len() <= FO4_MAX_LAND_TEXTURES {
        return;
    }
    let is_edge = |vertex: usize| vertex % 17 == 0 || vertex % 17 == 16 || vertex / 17 == 0 || vertex / 17 == 16;
    let score = |layer: &LandLayer| {
        let edge: f32 = layer.weights.iter().enumerate().filter(|(v, _)| is_edge(*v)).map(|(_, w)| w).sum();
        (edge, layer.weights.iter().sum::<f32>())
    };
    let mut ranked: Vec<usize> = (0..layers.len()).collect();
    ranked.sort_by(|&a, &b| {
        let (a, b) = (score(&layers[a]), score(&layers[b]));
        b.0.total_cmp(&a.0).then(b.1.total_cmp(&a.1))
    });
    ranked.truncate(FO4_MAX_LAND_TEXTURES);
    let mut index = 0;
    layers.retain(|_| {
        index += 1;
        ranked.contains(&(index - 1))
    });
    for vertex in 0..FO4_LAND_VERTS {
        let total: f32 = layers.iter().map(|layer| layer.weights[vertex]).sum();
        if total > 0.0 {
            layers.iter_mut().for_each(|layer| layer.weights[vertex] /= total);
        }
    }
}

fn fit_land_quadrant(base: Option<Entry>, layers: Vec<(Entry, Vec<f32>)>) -> Vec<LandLayer> {
    let base_id = land_texture_id(base.as_ref());
    let mut layers = additive_land_layers(base, layers);
    retain_fo4_land_layers(&mut layers);
    let total = |layer: &LandLayer| layer.weights.iter().sum::<f32>();
    let base_at = layers.iter().position(|l| land_texture_id(l.head.as_ref()) == base_id).or_else(|| {
        (0..layers.len()).filter(|&i| layers[i].head.is_some()).max_by(|&a, &b| total(&layers[a]).total_cmp(&total(&layers[b])))
    });
    if let Some(at) = base_at {
        let base = layers.remove(at);
        layers.insert(0, base);
        for vertex in 0..FO4_LAND_VERTS {
            let others: f32 = layers[1..].iter().map(|layer| layer.weights[vertex]).sum();
            layers[0].weights[vertex] = (1.0 - others).max(0.0);
        }
    }
    layers
}

fn emit_land_quadrant(out: &mut Vec<Entry>, layers: Vec<LandLayer>) {
    let mut layers = layers.into_iter();
    out.extend(layers.next().and_then(|base| base.head).map(|mut head| {
        set_land_layer_index(&mut head, b"BTXT", -1);
        head
    }));
    let mut slot = 0i16;
    for layer in layers {
        let Some(mut head) = layer.head.filter(|_| layer.weights.iter().any(|w| *w > 0.0)) else { continue };
        set_land_layer_index(&mut head, b"ATXT", slot);
        let mut rows = Vec::new();
        for (vertex, weight) in layer.weights.iter().enumerate().filter(|(_, w)| **w > 0.0) {
            rows.extend_from_slice(&(vertex as u16).to_le_bytes());
            rows.extend_from_slice(&[0, 0]);
            rows.extend_from_slice(&weight.to_le_bytes());
        }
        out.push(head);
        out.push(Entry::bytes(b"VTXT", &rows));
        slot += 1;
    }
}

fn fit_land_layers(entries: Vec<Entry>, default_ltex: Option<FormKey>) -> ([Vec<LandLayer>; 4], Vec<Entry>, usize) {
    let mut bases: [Option<Entry>; 4] = Default::default();
    let mut quadrants: [Vec<(i16, Entry, Vec<f32>)>; 4] = Default::default();
    let mut current: Option<usize> = None;
    let mut rest = Vec::with_capacity(entries.len());
    let mut insert_at = None;
    for e in entries {
        if !matches!(&e.sig, b"BTXT" | b"ATXT" | b"VTXT") {
            rest.push(e);
            continue;
        }
        insert_at.get_or_insert(rest.len());
        match &e.sig {
            b"BTXT" if e.data.len() >= 8 && e.data[4] < 4 => {
                current = None;
                let quadrant = e.data[4] as usize;
                bases[quadrant] = Some(e);
            }
            b"ATXT" if e.data.len() >= 8 && e.data[4] < 4 => {
                let quadrant = e.data[4] as usize;
                current = Some(quadrant);
                let layer = i16::from_le_bytes([e.data[6], e.data[7]]);
                quadrants[quadrant].push((layer, e, vec![0.0; FO4_LAND_VERTS]));
            }
            b"VTXT" => {
                if let Some((_, _, opacity)) = current.take().and_then(|q| quadrants[q].last_mut()) {
                    for row in e.data.chunks_exact(8) {
                        let vertex = u16::from_le_bytes([row[0], row[1]]) as usize;
                        if vertex < FO4_LAND_VERTS {
                            opacity[vertex] = f32_at(row, 4).max(0.0);
                        }
                    }
                }
            }
            _ => {}
        }
    }
    let mut sources = bases.into_iter().zip(quadrants);
    let fitted = std::array::from_fn(|quadrant| {
        let (base, mut layers) = sources.next().expect("four quadrants");
        let quadrant = quadrant as u8;
        layers.sort_by_key(|(layer, _, _)| *layer);
        let base = resolve_null_land_head(base, b"BTXT", quadrant, default_ltex);
        let layers = layers
            .into_iter()
            .filter_map(|(_, head, opacity)| Some((resolve_null_land_head(Some(head), b"ATXT", quadrant, default_ltex)?, opacity)))
            .collect();
        fit_land_quadrant(base, layers)
    });
    let at = insert_at.unwrap_or(rest.len());
    (fitted, rest, at)
}

const LAND_RIM_VERTS: usize = 64;

/// A quadrant vertex's place on the rim: the south and north rows, then the west and east columns between.
fn land_rim_slot(row: usize, col: usize) -> Option<usize> {
    match (row, col) {
        (0, col) if col < 17 => Some(col),
        (16, col) if col < 17 => Some(17 + col),
        (row, 0) if row < 17 => Some(33 + row),
        (row, 16) if row < 17 => Some(48 + row),
        _ => None,
    }
}

/// What a fitted quadrant draws along its rim, where it shares vertices with the quadrants around it.
struct LandRim {
    textures: Vec<LandTexture>,
    weights: Vec<[f32; FO4_MAX_LAND_TEXTURES]>,
}

impl LandRim {
    fn of(layers: &[LandLayer]) -> Self {
        let mut weights = vec![[0.0; FO4_MAX_LAND_TEXTURES]; LAND_RIM_VERTS];
        for vertex in 0..FO4_LAND_VERTS {
            if let Some(slot) = land_rim_slot(vertex / 17, vertex % 17) {
                for (at, layer) in layers.iter().enumerate() {
                    weights[slot][at] = layer.weights[vertex];
                }
            }
        }
        LandRim { textures: layers.iter().map(|layer| land_texture_id(layer.head.as_ref())).collect(), weights }
    }

    fn weight(&self, row: usize, col: usize, texture: &LandTexture) -> f32 {
        let at = self.textures.iter().position(|t| t == texture);
        at.zip(land_rim_slot(row, col)).map_or(0.0, |(at, slot)| self.weights[slot][at])
    }

    /// Weight within two vertices along the rim, then on the whole rim.
    fn presence(&self, row: usize, col: usize, texture: &LandTexture) -> (f32, f32) {
        let near = [row.wrapping_sub(2), row.wrapping_sub(1), row + 1, row + 2].into_iter().map(|r| (r, col));
        let near = near.chain([col.wrapping_sub(2), col.wrapping_sub(1), col + 1, col + 2].into_iter().map(|c| (row, c)));
        let at = self.textures.iter().position(|t| t == texture);
        (near.map(|(r, c)| self.weight(r, c, texture)).sum(), at.map_or(0.0, |at| self.weights.iter().map(|w| w[at]).sum()))
    }
}

/// A LAND's worldspace FormID and cell coordinates.
type LandPlace = (u32, i32, i32);

/// The rim of every textured quadrant in the source plugin, by worldspace and quadrant position (two a cell
/// each way), so a LAND can see what the quadrants around it kept.
#[derive(Default)]
pub struct LandRims {
    rims: FxHashMap<LandPlace, LandRim>,
    places: FxHashMap<FormKey, LandPlace>,
}

impl LandRims {
    fn of_source(world: &World, default_ltex: Option<FormKey>) -> Self {
        let source = &world.source;
        let mut out = LandRims::default();
        for &land in source.form_ids(b"LAND") {
            let path = source.group_path(land);
            // Group kind 1 holds a worldspace's children and kind 6 a cell's; each is labelled with its owner.
            let owner = |kind: i32| path.iter().rev().find(|group| group.kind == kind).map(|group| u32::from_le_bytes(group.label));
            let (Some(worldspace), Some(cell), Some(land_key)) = (owner(1), owner(6), world.source_key(land)) else { continue };
            let grid = source.read(cell).and_then(|cell| cell.first(b"XCLC").filter(|d| d.len() >= 8).map(|d| (u32_at(d, 0) as i32, u32_at(d, 4) as i32)));
            let (Some((x, y)), Some(record)) = (grid, source.read(land)) else { continue };
            let layers = record.subs.iter().filter(|sub| matches!(&sub.sig, b"BTXT" | b"ATXT" | b"VTXT"));
            let mut layers: Vec<Entry> = layers.map(|sub| Entry::bytes(&sub.sig, &sub.data)).collect();
            layers.iter_mut().for_each(|head| key_land_head(world, head));
            out.insert(land_key, (worldspace, x, y), layers, default_ltex);
        }
        out
    }

    fn insert(&mut self, land: FormKey, (worldspace, x, y): LandPlace, layers: Vec<Entry>, default_ltex: Option<FormKey>) {
        if layers.is_empty() && default_ltex.is_none() {
            return;
        }
        let (quadrants, _, _) = fit_land_layers(layers, default_ltex);
        for (q, quadrant) in quadrants.iter().enumerate() {
            self.rims.insert((worldspace, 2 * x + (q & 1) as i32, 2 * y + (q >> 1) as i32), LandRim::of(quadrant));
        }
        self.places.insert(land, (worldspace, x, y));
    }

    /// On a rim vertex every quadrant holding it draws the textures all of them kept, at one common weight.
    /// A texture only one of them kept would otherwise stop in a straight line along the shared edge.
    fn agree(&self, (worldspace, x, y): LandPlace, quadrants: &mut [Vec<LandLayer>; 4]) {
        let own: [LandRim; 4] = std::array::from_fn(|q| LandRim::of(&quadrants[q]));
        let position = |q: usize| (2 * x + (q & 1) as i32, 2 * y + (q >> 1) as i32);
        // The quadrants along one axis that hold a vertex: its own, and the next one over from an end vertex.
        let across = |at: usize| [(at == 0).then_some(-1), Some(0), (at == 16).then_some(1)].into_iter().flatten();
        for q in 0..4 {
            let (qx, qy) = position(q);
            for vertex in 0..FO4_LAND_VERTS {
                let (row, col) = (vertex / 17, vertex % 17);
                if land_rim_slot(row, col).is_none() {
                    continue;
                }
                // Lowest quadrant position first, so every quadrant holding the vertex sums in the same order.
                let holders: Vec<(&LandRim, usize, usize)> = across(row)
                    .flat_map(|dy| across(col).map(move |dx| (dx, dy)))
                    .filter_map(|(dx, dy)| {
                        let rim = match (0..4).find(|&other| position(other) == (qx + dx, qy + dy)) {
                            Some(other) => &own[other],
                            None => self.rims.get(&(worldspace, qx + dx, qy + dy))?,
                        };
                        Some((rim, (row as i32 - 16 * dy) as usize, (col as i32 - 16 * dx) as usize))
                    })
                    .collect();
                let common: Vec<&LandTexture> = own[q].textures.iter().filter(|texture| holders.iter().all(|(rim, _, _)| rim.textures.contains(texture))).collect();
                if holders.len() < 2 || common.is_empty() {
                    continue;
                }
                let summed = |texture: &LandTexture| holders.iter().map(|(rim, row, col)| rim.weight(*row, *col, texture)).sum::<f32>();
                let total: f32 = common.iter().map(|texture| summed(texture)).sum();
                // No common texture has weight here: all take the one drawn nearest along their rims.
                let nearest = (total <= 0.0).then(|| {
                    let presence = |texture: &LandTexture| {
                        holders.iter().fold((0.0, 0.0), |sum: (f32, f32), (rim, row, col)| {
                            let (near, whole) = rim.presence(*row, *col, texture);
                            (sum.0 + near, sum.1 + whole)
                        })
                    };
                    let by_presence = |a: &&&LandTexture, b: &&&LandTexture| {
                        let (a_at, b_at) = (presence(a), presence(b));
                        a_at.0.total_cmp(&b_at.0).then(a_at.1.total_cmp(&b_at.1)).then(b.cmp(a))
                    };
                    **common.iter().max_by(by_presence).expect("common is not empty")
                });
                for (layer, texture) in quadrants[q].iter_mut().zip(&own[q].textures) {
                    layer.weights[vertex] = match nearest {
                        Some(nearest) => f32::from(u8::from(nearest == *texture)),
                        None if common.contains(&texture) => summed(texture) / total,
                        None => 0.0,
                    };
                }
            }
        }
    }
}

/// A LAND's layers fitted to the four textures FO4 draws, agreeing with the quadrants around it. Null layers
/// take `default_ltex` when given; Skyrim passes none, since its null layer is the engine default in FO4 too.
pub fn fit_land_record(world: &World, c: &mut Cand, land_rims: &std::sync::OnceLock<LandRims>, default_ltex: Option<FormKey>) {
    let rims = land_rims.get_or_init(|| LandRims::of_source(world, default_ltex));
    let shared = rims.places.get(&c.source).map(|place| (rims, *place));
    edit(c, |entries| {
        entries.iter_mut().for_each(|head| key_land_head(world, head));
        rebuild_land_layers(entries, default_ltex, shared)
    })
}

/// The `pre` step for Skyrim and Oblivion: [`fit_land_record`] with one set of source rims per run. `default_ltex` is the
/// base game's own default land texture, `None` where FO4 draws the same one.
pub fn fit_land_step(default_ltex: Option<u32>) -> conv_translate::driver::Step {
    let land_rims = std::sync::Arc::new(std::sync::OnceLock::new());
    Box::new(move |world, c| {
        if c.rec.sig == *b"LAND" {
            fit_land_record(world, c, &land_rims, default_ltex.map(|local| base_game_key(world, local)));
        }
        Outcome::KEEP
    })
}

fn rebuild_land_layers(entries: &mut Vec<Entry>, default_ltex: Option<FormKey>, shared: Option<(&LandRims, LandPlace)>) {
    if !entries.iter().any(|e| matches!(&e.sig, b"BTXT" | b"ATXT" | b"VTXT")) {
        if default_ltex.is_none() {
            return;
        }
        if let Some(data) = entries.iter_mut().find(|e| e.is(b"DATA") && !e.data.is_empty()) {
            data.data[0] |= LAND_HAS_LAYERS;
        }
    }
    let (mut quadrants, mut rest, at) = fit_land_layers(std::mem::take(entries), default_ltex);
    if let Some((rims, place)) = shared {
        rims.agree(place, &mut quadrants);
    }
    let mut layered = Vec::new();
    for quadrant in quadrants {
        emit_land_quadrant(&mut layered, quadrant);
    }
    rest.splice(at..at, layered);
    *entries = rest;
}

/// Rebuilds the BTXT/ATXT/VTXT stack for FO4's additive four-texture blend, filling legacy null references
/// with the legacy default texture when `default_ltex` is given.
pub fn normalize_legacy_land_layers(entries: &mut Vec<Entry>, default_ltex: Option<FormKey>) {
    rebuild_land_layers(entries, default_ltex, None)
}

fn fo4_material_type(source_material: u8) -> u32 {
    match source_material {
        0 => 0x012F34,
        2 => 0x012F38,
        4 => 0x012F46,
        10 => 0x012F36,
        18 => 0x012F3E,
        19 => 0x055F39,
        _ => 0x012F38,
    }
}

/// LTEX havok data (`HNAM` material/friction/restitution) becomes FO4 `MNAM` (material type) + `HNAM`.
pub fn relayout_legacy_ltex(world: &World, c: &mut Cand) {
    edit(c, |entries| {
        let Some((material, friction, restitution)) = entries.iter().find(|e| e.is(b"HNAM")).and_then(Entry::raw).filter(|b| b.len() >= 3).map(|b| (b[0], b[1], b[2])) else {
            return;
        };
        retain(entries, &[b"MNAM", b"HNAM"]);
        let at = entries.iter().position(|e| matches!(&e.sig, b"SNAM" | b"GNAM")).unwrap_or(entries.len());
        entries.insert(at, Entry::fk(b"MNAM", key(world, FO4_MASTER, fo4_material_type(material))));
        entries.insert(at + 1, Entry::bytes(b"HNAM", &[friction, restitution]));
    });
}

/// FO4's near clip on 400 of 801 vanilla lights; `InitializeData`'s 0.001 collapses a shadow
/// spotlight's depth range (vanilla's smallest is 1.0).
pub(crate) const FO4_LIGHT_NEAR_CLIP: f32 = 7.2174;

/// The FO4 LIGH `DATA` fields legacy layouts lack: the Dynamic flag (98% of vanilla lights), the
/// vanilla near clip, and `InitializeData`'s Scalar/Exponent/God Rays near clip.
pub(crate) fn put_fo4_light_defaults(data: &mut [u8]) {
    let flags = u32_at(data, 12) | 0x1;
    data[12..16].copy_from_slice(&flags.to_le_bytes());
    for (o, v) in [(24, FO4_LIGHT_NEAR_CLIP), (44, 1.0), (48, 2.0), (52, 10.0)] {
        data[o..o + 4].copy_from_slice(&v.to_le_bytes());
    }
}

/// Legacy LIGH flags in FO4 terms: Negative (0x4) has no FO4 meaning, and the spot flag (0x200) becomes FO4's
/// non-shadow spot unless Spot Shadow (0x400, FO4's shadow spotlight) already makes the light a spot.
pub(crate) fn fo4_light_flags(flags: u32) -> u32 {
    let spot = if flags & 0x600 == 0x200 { 0x4000 } else { 0 };
    (flags & !(0x4 | 0x200)) | spot
}

/// LIGH `DATA` 32 → 64 bytes with FO4's defaults; the legacy spot flag moves to FO4's non-shadow spot.
pub fn lower_legacy_light(_: &World, c: &mut Cand) -> Outcome {
    if c.rec.sig != *b"LIGH" {
        return Outcome::KEEP;
    }
    edit(c, |entries| {
        for e in entries.iter_mut().filter(|e| e.is(b"DATA")) {
            let Some(source) = e.raw().filter(|b| b.len() == 32) else { continue };
            let mut target = vec![0u8; 64];
            target[..24].copy_from_slice(&source[..24]);
            let flags = u32_at(source, 12);
            target[12..16].copy_from_slice(&fo4_light_flags(flags).to_le_bytes());
            put_fo4_light_defaults(&mut target);
            target[56..64].copy_from_slice(&source[24..32]);
            *e = Entry::bytes(b"DATA", &target);
        }
    });
    Outcome::KEEP
}

// Each constant is matched to the Fallout4.esm distribution against FalloutNV.esm / Fallout3.esm; pNN are percentiles.

/// FO4's inverse-square falloff is dimmer at mid range: LIGH radius p50 is FNV 200 vs FO4 256.
const LIGHT_RADIUS_SCALE: f32 = 1.25;
/// FO4 multiplies the linearized colour by fade (`BSDFLightShader::SetupGeometry`); Gamebryo applied it
/// in gamma space, so fade^2.2 keeps the source brightness. Floored at 0.05, below which
/// `ShadowSceneNode::UpdateQueuedLight` drops the light's lit objects; capped at FO4's p99.
const FADE_GAMMA: f32 = 2.2;
const FADE_RANGE: (f32, f32) = (0.05, 10.0);
/// `DATA`+28 is a rate, not a period: `TESObjectLIGH::Update` advances the effect phase by dt × it
/// (clamped to [0, 1] on load). Flicker p25 0.333, pulse p50 0.5, the slow legacy variants half that;
/// intensity amplitude p50 0.5.
const FLICKER_RATE: f32 = 0.333;
const PULSE_RATE: f32 = 0.5;
const SLOW_EFFECT_RATE_SCALE: f32 = 0.5;
const EFFECT_INTENSITY_AMPLITUDE: f32 = 0.5;
/// Interior ambient: FO4 cells that own it p50 36 vs FNV 61 / FO3 45; FO4 LGTM p50 40 vs 46.
const CELL_AMBIENT_SCALE: f32 = 0.65;
const TEMPLATE_AMBIENT_SCALE: f32 = 0.85;
/// Ambient saturation kept: FNV ambient saturation p50 0.19 vs FO4 LGTM 0.13.
const AMBIENT_SATURATION_KEPT: f32 = 0.7;
/// The directional ambient cube (+X,-X,+Y,-Y,+Z,-Z) against ambient: FO4 cells p50 0.81/0.82/0.95,
/// LGTM 1.0/1.0/1.24.
const DIRECTIONAL_AMBIENT_SIDES: f32 = 0.85;
const DIRECTIONAL_AMBIENT_VERTICAL: f32 = 1.0;
/// FO4 cells that own their fog: fog max p50 0.7, fog far p5 2500 (FNV p25 2000, shorter rooms).
const FOG_MAX: f32 = 0.7;
const MIN_FOG_FAR: f32 = 2500.0;
/// FO4 LGTM light fade begin/end p50; FO4 cells inherit theirs (99%).
const TEMPLATE_LIGHT_FADE: (f32, f32) = (12_000.0, 13_000.0);
/// FO4's unused-height-fog range on every vanilla cell (0 would put the height band at the floor).
const FOG_HEIGHT_RANGE: f32 = 10_000.0;
/// FNV IMGS eye adapt p50 0.9 vs FO4 p50 5; clamped to FO4's p5 2 and interior 10.
const EYE_ADAPT_SCALE: f32 = 5.5;
const EYE_ADAPT_RANGE: (f32, f32) = (2.0, 10.0);

const FO4_LIGHTING_SIZE: usize = 136;
const LEGACY_LIGHTING_SIZE: usize = 40;
/// Some FO3 cells lack the last field, fog power.
const SHORT_LIGHTING_SIZE: usize = 36;
/// XCLL inherit bits 0x1..0x100 are FNV/FO3 `LNAM`'s; FO4 adds fog max and light fade.
const INHERIT_LEGACY_MASK: u32 = 0x1FF;
const INHERIT_FOG_FAR: u32 = 0x10;
const INHERIT_FOG_MAX: u32 = 0x200;
const INHERIT_LIGHT_FADE: u32 = 0x400;

fn is_f32(e: &Entry) -> bool {
    (e.kind == Kind::Float || e.kind.is_bytes()) && e.data.len() == 4
}

fn put_f32(b: &mut [u8], o: usize, v: f32) {
    b[o..o + 4].copy_from_slice(&v.to_le_bytes());
}

fn scale_rgb(rgb: &[u8], scale: f32, saturation: f32) -> [u8; 3] {
    let [r, g, b] = [0, 1, 2].map(|i| f32::from(rgb[i]) * scale);
    let luma = 0.2126 * r + 0.7152 * g + 0.0722 * b;
    [r, g, b].map(|c| (luma + (c - luma) * saturation).round().clamp(0.0, 255.0) as u8)
}

/// A legacy 36- or 40-byte `XCLL` / 40-byte LGTM `DATA` laid out as FO4's 136 bytes and tuned; `inherits` goes at 88
/// (LGTM leaves it zero).
fn fo4_lighting(source: &[u8], ambient_scale: f32, inherits: u32, light_fade: (f32, f32)) -> Vec<u8> {
    let mut t = vec![0u8; FO4_LIGHTING_SIZE];
    t[..source.len()].copy_from_slice(source);
    if source.len() == SHORT_LIGHTING_SIZE {
        put_f32(&mut t, SHORT_LIGHTING_SIZE, 1.0); // linear fog
    }
    let ambient = scale_rgb(&source[..3], ambient_scale, AMBIENT_SATURATION_KEPT);
    t[..3].copy_from_slice(&ambient);
    for (axis, ratio) in [DIRECTIONAL_AMBIENT_SIDES, DIRECTIONAL_AMBIENT_SIDES, DIRECTIONAL_AMBIENT_SIDES, DIRECTIONAL_AMBIENT_SIDES, DIRECTIONAL_AMBIENT_VERTICAL, DIRECTIONAL_AMBIENT_VERTICAL].into_iter().enumerate() {
        t[40 + axis * 4..43 + axis * 4].copy_from_slice(&scale_rgb(&ambient, ratio, 1.0));
    }
    put_f32(&mut t, 68, 1.0);
    let fog_color: [u8; 4] = source[8..12].try_into().unwrap();
    for o in [72, 100, 104] {
        t[o..o + 4].copy_from_slice(&fog_color);
    }
    let (near, far) = (f32_at(source, 12), f32_at(source, 16));
    if far > 0.0 {
        let far = far.max(MIN_FOG_FAR);
        put_f32(&mut t, 16, far);
        put_f32(&mut t, 12, near.clamp(0.0, far));
        put_f32(&mut t, 76, FOG_MAX);
    }
    put_f32(&mut t, 80, light_fade.0);
    put_f32(&mut t, 84, light_fade.1);
    t[88..92].copy_from_slice(&inherits.to_le_bytes());
    for o in [108, 112, 116, 120, 124] {
        put_f32(&mut t, o, 1.0);
    }
    put_f32(&mut t, 96, FOG_HEIGHT_RANGE);
    put_f32(&mut t, 132, FOG_HEIGHT_RANGE);
    t
}

/// Runs after the layout lowerings: LIGH, `XRDS`, CELL `XCLL`/`LNAM`, LGTM `DATA`/`DALC` and IMGS eye adaptation.
pub fn tune_legacy_lighting(_: &World, c: &mut Cand) -> Outcome {
    let sig = c.rec.sig;
    if !matches!(&sig, b"LIGH" | b"REFR" | b"CELL" | b"LGTM" | b"IMGS") {
        return Outcome::KEEP;
    }
    edit(c, |entries| match &sig {
        b"LIGH" => {
            for e in entries.iter_mut() {
                if e.is(b"FNAM") && is_f32(e) {
                    let fade = f32_at(&e.data, 0);
                    if fade > 0.0 {
                        e.data = fade.powf(FADE_GAMMA).clamp(FADE_RANGE.0, FADE_RANGE.1).to_le_bytes().to_vec();
                    }
                }
                // FO4-layout DATA, from `lower_legacy_light` (bytes) or Oblivion's own lowering (fitted).
                if !e.is(b"DATA") || e.data.len() != 64 {
                    continue;
                }
                let d = &mut e.data;
                let radius = (u32_at(d, 4) as f32 * LIGHT_RADIUS_SCALE).round() as u32;
                d[4..8].copy_from_slice(&radius.to_le_bytes());
                // `TESObjectLIGH::Update` animates only 0x8 and 0x180, so flicker-slow 0x40 alone would
                // stay steady; the rate carries both slow variants.
                let flags = u32_at(d, 12);
                let (slow_flicker, slow_pulse) = (flags & 0x40 != 0, flags & 0x100 != 0);
                let flags = flags & !0x140 | if slow_flicker { 0x8 } else { 0 } | if slow_pulse { 0x80 } else { 0 };
                d[12..16].copy_from_slice(&flags.to_le_bytes());
                let rate = match (flags & 0x8 != 0, flags & 0x80 != 0) {
                    (true, _) if slow_flicker => FLICKER_RATE * SLOW_EFFECT_RATE_SCALE,
                    (true, _) => FLICKER_RATE,
                    (_, true) if slow_pulse => PULSE_RATE * SLOW_EFFECT_RATE_SCALE,
                    (_, true) => PULSE_RATE,
                    _ => continue,
                };
                put_f32(d, 28, rate);
                put_f32(d, 32, EFFECT_INTENSITY_AMPLITUDE);
            }
        }
        b"REFR" => {
            for e in entries.iter_mut().filter(|e| e.is(b"XRDS") && is_f32(e)) {
                e.data = (f32_at(&e.data, 0) * LIGHT_RADIUS_SCALE).to_le_bytes().to_vec();
            }
        }
        b"CELL" => {
            let lnam = entries.iter().find(|e| e.is(b"LNAM")).and_then(Entry::int).unwrap_or(0) as u32 & INHERIT_LEGACY_MASK;
            let inherits = lnam | INHERIT_LIGHT_FADE | if lnam & INHERIT_FOG_FAR != 0 { INHERIT_FOG_MAX } else { 0 };
            retain(entries, &[b"LNAM"]);
            for e in entries.iter_mut().filter(|e| e.is(b"XCLL")) {
                if let Some(source) = e.raw().filter(|b| matches!(b.len(), SHORT_LIGHTING_SIZE | LEGACY_LIGHTING_SIZE)) {
                    *e = Entry::bytes(b"XCLL", &fo4_lighting(source, CELL_AMBIENT_SCALE, inherits, (0.0, 0.0)));
                }
            }
        }
        b"LGTM" => {
            let Some(at) = entries.iter().position(|e| e.is(b"DATA") && e.raw().is_some_and(|b| b.len() == LEGACY_LIGHTING_SIZE)) else { return };
            let data = fo4_lighting(&entries[at].data, TEMPLATE_AMBIENT_SCALE, 0, TEMPLATE_LIGHT_FADE);
            retain(entries, &[b"DALC"]);
            entries.insert(at + 1, Entry::bytes(b"DALC", &data[40..72]));
            entries[at] = Entry::bytes(b"DATA", &data);
        }
        b"IMGS" => {
            for e in entries.iter_mut().filter(|e| e.is(b"HNAM") && e.raw().is_some_and(|b| b.len() == 36)) {
                let speed = (f32_at(&e.data, 0) * EYE_ADAPT_SCALE).clamp(EYE_ADAPT_RANGE.0, EYE_ADAPT_RANGE.1);
                put_f32(&mut e.data, 0, speed);
            }
        }
        _ => {}
    });
    Outcome::KEEP
}

const MODEL_EXTENSIONS: &[&str] = &[".nif", ".hkx", ".kf", ".egm", ".egt"];
const KNOWN_ASSET_PREFIXES: &[&str] = &["fo76", "fnv", "fo3", "fo4", "skyrim", "skyrimse", "starfield", "oblivion"];

pub fn canonical_model_path(path: &str) -> Option<String> {
    let mut normalized = path.trim().trim_matches('\0').replace('\\', "/");
    normalized = normalized.trim_start_matches('/').to_string();
    normalized = normalized.split('/').map(str::trim).collect::<Vec<_>>().join("/");
    if normalized.is_empty() || normalized.eq_ignore_ascii_case("none") || normalized.contains(':') || normalized.starts_with("0x") || normalized.starts_with("0X") {
        return None;
    }
    let lower = normalized.to_ascii_lowercase();
    if !MODEL_EXTENSIONS.iter().any(|ext| lower.ends_with(ext)) {
        return None;
    }
    if normalized.len() >= 5 && normalized[..5].eq_ignore_ascii_case("data/") {
        normalized = normalized[5..].to_string();
    }
    if normalized.len() >= 7 && normalized[..7].eq_ignore_ascii_case("meshes/") {
        normalized = normalized[7..].to_string();
    }
    let first = normalized.split('/').next().unwrap_or_default();
    if KNOWN_ASSET_PREFIXES.iter().any(|p| first.eq_ignore_ascii_case(p)) {
        normalized = normalized.split_once('/').map(|(_, rest)| rest.to_string()).unwrap_or_default();
    }
    Some(normalized.replace('/', "\\"))
}

/// A source model or texture path a record names, under the run's per-game asset root (FNV/FO3), where the asset
/// stage writes it. Kept layouts (FO4 `Actors\` paths, generated creature runtimes) and rooted paths stay.
fn rooted_record_path(path: &str, data_root: &str, root: Option<&str>) -> String {
    match root {
        Some(root) => conv_core::legacy_assets::rooted_relative_path(path, data_root, root).into_owned(),
        None => path.to_string(),
    }
}

fn is_texture_path(path: &str) -> bool {
    path.get(path.len().saturating_sub(4)..).is_some_and(|extension| extension.eq_ignore_ascii_case(".dds"))
        && !path.contains(':')
}

/// Strips source prefixes and `meshes\` from every string value that is a model path, and moves
/// FNV/FO3 model and texture paths under the run's per-game asset root. `XMRK` names FO4's own
/// furniture markers.
pub fn normalize_model_paths(world: &World, c: &mut Cand) -> Outcome {
    let root = conv_core::legacy_assets::legacy_asset_root(&world.config.source_game);
    edit(c, |entries| {
        for e in entries.iter_mut() {
            let Some(path) = e.text() else { continue };
            let current = path.trim().trim_matches('\0');
            let root = root.filter(|_| !e.is(b"XMRK"));
            let out = match canonical_model_path(&path) {
                Some(model) => Some(rooted_record_path(&model, "meshes", root)),
                None if root.is_some() && is_texture_path(current) => Some(rooted_record_path(current, "textures", root)),
                None => None,
            };
            if let Some(out) = out
                && out != current
            {
                e.set_text(&out);
            }
        }
    });
    Outcome::KEEP
}

pub fn repair_legacy_static_model(world: &World, c: &mut Cand) -> Outcome {
    if c.rec.sig != *b"STAT" {
        return Outcome::KEEP;
    }
    let Some(editor_id) = eid(c) else { return Outcome::KEEP };
    let replacement = if editor_id.eq_ignore_ascii_case("UrbanStatue01") {
        "Architecture\\Urban\\Statues\\UrbanStatue01.NIF"
    } else if editor_id.eq_ignore_ascii_case("HouseChimney01") {
        "Architecture\\Suburban\\HouseChimney01.NIF"
    } else {
        return Outcome::KEEP;
    };
    // The source mesh it meant, so it takes the run's root as every other source model.
    let replacement = rooted_record_path(replacement, "meshes", conv_core::legacy_assets::legacy_asset_root(&world.config.source_game));
    edit(c, |entries| match entries.iter_mut().find(|e| e.is(b"MODL")) {
        Some(e) => *e = Entry::str(b"MODL", &replacement),
        None => entries.push(Entry::str(b"MODL", &replacement)),
    });
    Outcome::KEEP
}

const IS_MARKER_RECORD_FLAG: u32 = 0x0080_0000;

/// FO4 does not render a reference whose base record carries "Is Marker"; vanilla marker meshes
/// (markerx.nif) have no EditorMarker node, so the flag is the only thing hiding them. FNV/FO3 hide
/// editor markers by mesh name instead, so the flag is derived from the model path.
fn is_editor_marker_model(sig: &[u8; 4], model: &str) -> bool {
    if !matches!(sig, b"STAT" | b"ACTI" | b"TACT" | b"FURN" | b"DOOR") {
        return false;
    }
    let lower = model.trim().trim_matches('\0').to_ascii_lowercase().replace('/', "\\");
    let (dir, file) = lower.rsplit_once('\\').unwrap_or(("", &lower));
    let in_markers_dir = dir.rsplit('\\').next() == Some("markers");
    file.starts_with("marker") || in_markers_dir || (sig == b"FURN" && file.trim_end().ends_with("marker.nif"))
}

pub fn flag_legacy_editor_markers(_: &World, c: &mut Cand) -> Outcome {
    let is_marker = c.rec.first(b"MODL").is_some_and(|m| is_editor_marker_model(&c.rec.sig, &conv_translate::default::zstring(m)));
    if is_marker {
        c.rec.flags |= IS_MARKER_RECORD_FLAG;
    }
    Outcome::KEEP
}

const LEGACY_TREE_MODELS: &[(&str, &str)] = &[
    ("euonymusbush01.spt", "Landscape\\Plants\\ShrubGroupSmall01.nif"),
    ("wastelandshrub01.spt", "Landscape\\Plants\\DeadShrub01.nif"),
    ("wastelandundergrowth01.spt", "Landscape\\Plants\\Bramble01.nif"),
    ("oasiselm01.spt", "Landscape\\Trees\\TreeMapleForest1.nif"),
    ("oasiselm02.spt", "Landscape\\Trees\\TreeMapleForest2.nif"),
    ("pine01.spt", "Landscape\\Trees\\TreeMapleForest3.nif"),
    ("sugarmaple01.spt", "Landscape\\Trees\\TreeMapleForest4.nif"),
    ("sycamore01.spt", "Landscape\\Trees\\TreeMapleForest5.nif"),
    ("whiteoak01.spt", "Landscape\\Trees\\TreeMapleForest6.nif"),
    ("oasistreetop01.spt", "Landscape\\Trees\\TreeMapleForestsmall1.nif"),
];

pub fn rewrite_legacy_speedtree_model(_: &World, c: &mut Cand) -> Outcome {
    if c.rec.sig != *b"TREE" {
        return Outcome::KEEP;
    }
    edit(c, |entries| {
        for e in entries.iter_mut().filter(|e| e.is(b"MODL") && e.kind == Kind::Str) {
            let path = e.text().unwrap_or_default();
            let file = path.trim().trim_matches('\0').rsplit(['/', '\\']).next().unwrap_or_default().to_string();
            if let Some((_, target)) = LEGACY_TREE_MODELS.iter().find(|(s, _)| file.eq_ignore_ascii_case(s)) {
                *e = Entry::str(b"MODL", target);
            }
        }
    });
    Outcome::KEEP
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn carried_items_get_a_preview_transform_sized_by_their_bounds() {
        use conv_core::plugin::Plugin;
        use conv_translate::site::SiteKind;
        use std::sync::Arc;
        let plugin = |name: &str| Arc::new(Plugin::from_records(name, &[], &[]).unwrap());
        let config = conv_translate::world::RunConfig { source_game: "fnv".into(), target_game: "fo4".into(), output_plugin: "FalloutNV.esm".into(), target_localized: false };
        let w = World::new(config, plugin("FalloutNV.esm"), false, Default::default(), Vec::new(), vec![plugin(FO4_MASTER)]).unwrap();
        let obnd = |b: [i16; 6]| Entry::bytes(b"OBND", &b.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<_>>());
        let run = |sig: &[u8; 4], entries: Vec<Entry>| {
            let k = FormKey { plugin: 0, local: 1 };
            let rec = conv_translate::rec::TRec { sig: *sig, key: k, flags: 0, version_control: 0, form_version: 0, version2: 0, subs: vec![], sites: vec![], warnings: vec![] };
            let mut c = Cand::new(k, rec, vec![]);
            super::super::fields::put(&mut c, entries);
            add_preview_transform(&w, &mut c);
            view(&c)
        };
        let e = run(b"ALCH", vec![Entry::str(b"EDID", "NVFreshMaize"), obnd([-4, -8, -3, 3, 8, 4]), Entry::str(b"FULL", "Maize"), Entry::str(b"MODL", "m.nif")]);
        let sigs: Vec<&[u8]> = e.iter().map(|x| &x.sig[..]).collect();
        assert_eq!(sigs, [&b"EDID"[..], b"OBND", b"PTRN", b"FULL", b"MODL"]);
        assert!(matches!(e[2].sites[0].1, SiteKind::FormRef(k) if w.names.name(k.plugin) == FO4_MASTER && k.local == 0x24_8D83));
        assert!(run(b"MISC", vec![Entry::str(b"EDID", "x")]).iter().all(|x| !x.is(b"PTRN")));
        let chosen = key(&w, FO4_MASTER, 0x07_B9C1);
        let kept = run(b"AMMO", vec![Entry::fk(b"PTRN", chosen), Entry::str(b"MODL", "m.nif")]);
        assert_eq!(kept.iter().filter(|x| x.is(b"PTRN")).count(), 1);
        assert_eq!(kept[0].data, 0x07_B9C1u32.to_le_bytes());
        let local = |sig: &[u8; 4], b: Option<[i16; 6]>| preview_transform_local(sig, &b.map(obnd).into_iter().collect::<Vec<_>>());
        assert_eq!(local(b"MISC", Some([0, 0, 0, 30, 2, 2])), 0x24_8C96);
        assert_eq!(local(b"MISC", Some([0, 0, 0, 0, 200, 0])), 0x24_9EF4);
        assert_eq!(local(b"ARMO", Some([0; 6])), 0x18_6DD7);
        assert_eq!(local(b"MISC", None), 0x24_8C96);
    }

    #[test]
    fn repair_kit_alch_becomes_a_misc_item_with_value_and_weight() {
        let k = FormKey { plugin: 0, local: 1 };
        let rec = conv_translate::rec::TRec { sig: *b"ALCH", key: k, flags: 0, version_control: 0, form_version: 0, version2: 0, subs: vec![], sites: vec![], warnings: vec![] };
        let mut c = Cand::new(k, rec, vec![]);
        let enit = [20u32.to_le_bytes(), [2, 0, 0, 0], [0; 4], [0; 4], [0; 4]].concat();
        super::super::fields::put(&mut c, vec![Entry::str(b"EDID", "NVRepairKit"), Entry::bytes(b"OBND", &[0; 12]), Entry::str(b"FULL", "Weapon Repair Kit"),
            Entry::str(b"MODL", "kit.nif"), Entry::bytes(b"ETYP", &[0; 4]), Entry::bytes(b"DATA", &1.0f32.to_le_bytes()), Entry::bytes(b"ENIT", &enit),
            Entry::bytes(b"EFID", &[0; 4]), Entry::str(b"FULL", "Repairs Current Weapon")]);
        assert_eq!(editor_id_of(&c).as_deref(), Some("NVRepairKit"));
        alch_to_misc(&mut c);
        assert_eq!(&c.rec.sig, b"MISC");
        let e = view(&c);
        let sigs: Vec<&[u8]> = e.iter().map(|x| &x.sig[..]).collect();
        assert_eq!(sigs, [&b"EDID"[..], b"OBND", b"FULL", b"MODL", b"DATA"]);
        assert_eq!(e[4].data, [20u32.to_le_bytes(), 1.0f32.to_le_bytes()].concat());
        assert!(conv_translate::maps::projection::legacy_misc_data(&mut c).is_ok());
        assert_eq!(view(&c)[4].data, [20u32.to_le_bytes(), 1.0f32.to_le_bytes()].concat());
        assert!(conv_fnv_scripting::script_synthesizer::alch_becomes_misc("nvrepairkit") && !conv_fnv_scripting::script_synthesizer::alch_becomes_misc("Stimpak"));
    }

    #[test]
    fn alch_equip_type_becomes_fo4_object_type_keywords() {
        use conv_core::plugin::Plugin;
        use conv_translate::site::SiteKind;
        use std::sync::Arc;
        let plugin = |name: &str| Arc::new(Plugin::from_records(name, &[], &[]).unwrap());
        let config = conv_translate::world::RunConfig { source_game: "fnv".into(), target_game: "fo4".into(), output_plugin: "FalloutNV.esm".into(), target_localized: true };
        let w = World::new(config, plugin("FalloutNV.esm"), false, Default::default(), Vec::new(), vec![plugin(FO4_MASTER)]).unwrap();
        let alch = |etyp: u32, extra: Vec<Entry>| {
            let mut e = vec![Entry::str(b"EDID", "x"), Entry::bytes(b"OBND", &[0; 12]), Entry::str(b"FULL", "y")];
            e.extend(extra);
            e.extend([Entry::str(b"MODL", "m.nif"), Entry::bytes(b"ETYP", &etyp.to_le_bytes())]);
            consumable_object_type_keywords(&w, &mut e);
            e
        };
        let keywords = |e: &[Entry]| -> Vec<u32> {
            let kwda = e.iter().find(|x| x.is(b"KWDA")).unwrap();
            assert!(kwda.sites.iter().all(|(_, s)| matches!(s, SiteKind::FormRef(k) if w.names.name(k.plugin) == FO4_MASTER)));
            assert_eq!(e.iter().find(|x| x.is(b"KSIZ")).unwrap().int(), Some(kwda.sites.len() as i64));
            kwda.data.chunks(4).map(|b| u32::from_le_bytes(b.try_into().unwrap())).collect()
        };
        let drink = |etyp: u32, model: &str| {
            let enit = Entry::bytes(b"ENIT", &[0; 20]);
            let mut e = vec![Entry::str(b"EDID", "x"), Entry::str(b"MODL", model), Entry::bytes(b"ETYP", &etyp.to_le_bytes()), enit];
            consumable_object_type_keywords(&w, &mut e);
            let flags = e.iter().find(|x| x.is(b"ENIT")).unwrap().data[4];
            (keywords(&e), flags)
        };
        assert_eq!(drink(12, "Clutter\\Junk\\SodaBottleClosed01.NIF"), (vec![0x249F30, 0x249F31], 2));
        assert_eq!(drink(12, "Clutter\\Food\\WaterPurified01.NIF"), (vec![0x055ECB, 0x0F4AED], 2));
        assert_eq!(drink(12, "clutter\\junk\\SSBottle01.NIF"), (vec![0x249F30, 0x249F31], 2));
        assert_eq!(drink(0, "Clutter\\Junk\\Cram01.NIF"), (vec![0x055ECC], 2));
        assert_eq!(drink(12, "Clutter\\Food\\GlassBottleStew.NIF"), (vec![0x055ECC], 2));
        assert_eq!(drink(10, "Clutter\\Chems\\WaterChem.NIF"), (vec![0x0F4AE7], 0));
        for (etyp, expected) in [(10, vec![0x0F4AE7]), (11, vec![0x0F4AEB]), (12, vec![0x055ECC]), (13, vec![0x10C416, 0x0F4AEC, 0x07956D])] {
            let e = alch(etyp, vec![]);
            let sigs: Vec<&[u8]> = e.iter().map(|x| &x.sig[..]).collect();
            assert_eq!(sigs, [&b"EDID"[..], b"OBND", b"FULL", b"KSIZ", b"KWDA", b"MODL"]);
            assert_eq!(keywords(&e), expected);
        }
        let none = alch(2, vec![]);
        assert!(none.iter().all(|x| !matches!(&x.sig, b"ETYP" | b"KSIZ" | b"KWDA")));
        let alcohol = key(&w, FO4_MASTER, 0x10C416);
        let kwda = Entry { sig: *b"KWDA", data: 0x10C416u32.to_le_bytes().to_vec(), kind: Kind::FormIds, sites: vec![(0, SiteKind::FormRef(alcohol))] };
        let e = alch(13, vec![Entry::uint(b"KSIZ", 1), kwda]);
        assert_eq!(keywords(&e), [0x10C416, 0x0F4AEC, 0x07956D]);
        assert_eq!(e.iter().filter(|x| x.is(b"KSIZ")).count(), 1);
    }

    #[test]
    fn editor_marker_models_get_the_is_marker_flag() {
        for (sig, model) in [
            (b"STAT", "Marker_Audio.NIF"),
            (b"STAT", "MarkerX.nif"),
            (b"STAT", "Markers\\FurnitureMarker16_TranquilityLounger .nif"),
            (b"STAT", "Markers\\MarkerMQ11Pylon.nif"),
            (b"ACTI", "Marker_Audio.nif"),
            (b"DOOR", "Marker_Prison.nif"),
            (b"FURN", "Furniture\\WallRepairMarker.nif"),
            (b"FURN", "DLCPitt\\Furniture\\DLCPittSitOnLedgeMarker.nif"),
        ] {
            assert!(is_editor_marker_model(sig, model), "{model}");
        }
        for (sig, model) in [
            (b"STAT", "Clutter\\Junk\\RoadMarker01.nif"),
            (b"STAT", "Dungeons\\Metro\\Signs\\MetroSignMapMarker01.nif"),
            (b"FURN", "Furniture\\NV_Bedroll_Caesar_Markers.nif"),
            (b"STAT", "Architecture\\Wall01.nif"),
            (b"CREA", "Marker_Creature.nif"),
            (b"NPC_", "Marker_Creature.nif"),
            (b"STAT", "Props\\Furniturecrate.nif"),
        ] {
            assert!(!is_editor_marker_model(sig, model), "{model}");
        }
    }

    #[test]
    fn legacy_record_paths_take_the_game_root() {
        use conv_core::plugin::Plugin;
        use std::sync::Arc;
        let plugin = |name: &str| Arc::new(Plugin::from_records(name, &[], &[]).unwrap());
        let normalized = |game: &str, sig: &[u8; 4], entries: Vec<Entry>| {
            let config = conv_translate::world::RunConfig { source_game: game.into(), target_game: "fo4".into(), output_plugin: "Out.esm".into(), target_localized: false };
            let w = World::new(config, plugin("Source.esm"), false, Default::default(), Vec::new(), vec![plugin(FO4_MASTER)]).unwrap();
            let k = FormKey { plugin: 0, local: 1 };
            let rec = conv_translate::rec::TRec { sig: *sig, key: k, flags: 0, version_control: 0, form_version: 0, version2: 0, subs: vec![], sites: vec![], warnings: vec![] };
            let mut c = Cand::new(k, rec, vec![]);
            super::super::fields::put(&mut c, entries);
            normalize_model_paths(&w, &mut c);
            view(&c).iter().map(|e| e.text().unwrap_or_default()).collect::<Vec<_>>()
        };
        let fields = || {
            vec![
                Entry::str(b"MODL", "Meshes\\Architecture\\Urban\\Wall01.NIF"),
                Entry::str(b"ICON", "interface\\icons\\pipboyimages\\weapons\\weapons_hatchet.dds"),
                Entry::str(b"XMRK", "Markers\\MarkerWallTerminal3rdP.nif"),
                Entry::str(b"MOD2", "fnv\\Armor\\Already.nif"),
                Entry::str(b"MOD3", "Actors\\FnvFo3Creature_0123456789abcdef\\CharacterAssets\\Skeleton.nif"),
            ]
        };
        assert_eq!(
            normalized("fnv", b"FURN", fields()),
            [
                "fnv\\Architecture\\Urban\\Wall01.NIF",
                "fnv\\interface\\icons\\pipboyimages\\weapons\\weapons_hatchet.dds",
                "Markers\\MarkerWallTerminal3rdP.nif",
                "fnv\\Armor\\Already.nif",
                "Actors\\FnvFo3Creature_0123456789abcdef\\CharacterAssets\\Skeleton.nif",
            ]
        );
        assert_eq!(normalized("fo3", b"TXST", vec![Entry::str(b"TX00", "Clutter\\Crate_d.dds")]), ["fo3\\Clutter\\Crate_d.dds"]);
        assert_eq!(
            normalized("oblivion", b"STAT", vec![Entry::str(b"MODL", "Meshes\\Clutter\\X.nif"), Entry::str(b"ICON", "Clutter\\X.dds")]),
            ["Clutter\\X.nif", "Clutter\\X.dds"]
        );
        {
            assert_eq!(canonical_model_path("Meshes\\fnv\\Landscape\\Grass\\G.nif").as_deref(), Some("Landscape\\Grass\\G.nif"));
            assert_eq!(canonical_model_path("DLC05/Effects/ X.NIF").as_deref(), Some("DLC05\\Effects\\X.NIF"));
            assert_eq!(canonical_model_path("textures\\x.dds"), None);
        }
    }

    #[test]
    fn term_rows_get_fo4_item_ids_and_markers() {
        let mut e = vec![
            Entry::str(b"MODL", "Desk\\T.nif"),
            Entry::str(b"ITXT", "a"),
            Entry::uint(b"ANAM", 2),
            Entry::bytes(b"TNAM", &[1, 0, 0, 0]),
            Entry::str(b"ITXT", "b"),
            Entry::str(b"RNAM", "shown"),
            Entry::uint(b"ANAM", 0),
        ];
        let mut c = Cand::new(FormKey { plugin: 0, local: 1 }, conv_translate::rec::TRec { sig: *b"TERM", key: FormKey { plugin: 0, local: 1 }, flags: 0, version_control: 0, form_version: 0, version2: 0, subs: vec![], sites: vec![], warnings: vec![] }, vec![]);
        super::super::fields::put(&mut c, std::mem::take(&mut e));
        rewrite_term_menu_rows(&term_world(), &mut c);
        let sigs: Vec<_> = c.rec.subs.iter().map(|s| String::from_utf8_lossy(&s.sig).into_owned()).collect();
        assert_eq!(sigs[..2], ["KSIZ", "KWDA"]);
        assert_eq!(sigs[2..4], ["MODL", "ISIZ"]);
        assert_eq!(sigs[4..8], ["ITXT", "ANAM", "ITID", "TNAM"]);
        assert_eq!(c.rec.subs[5].data, 6u32.to_le_bytes());
        assert_eq!(sigs[8..12], ["ITXT", "ANAM", "ITID", "UNAM"], "the display row keeps its result text");
        assert_eq!(c.rec.subs[3].data, 2u32.to_le_bytes());
        assert_eq!(c.rec.subs[9].data, 8u32.to_le_bytes());
        assert!(sigs.contains(&"XMRK".to_string()));
    }

    fn term_world() -> World {
        let plugin = conv_core::plugin::Plugin::from_records("FalloutNV.esm", &[], &[]).unwrap();
        let config = conv_translate::world::RunConfig { source_game: "fnv".into(), target_game: "fo4".into(), output_plugin: "Out.esm".into(), target_localized: false };
        World::new(config, std::sync::Arc::new(plugin), false, Default::default(), vec![], vec![]).unwrap()
    }

    #[test]
    fn terminal_dnam_becomes_a_placed_lock() {
        assert_eq!(terminal_lock(&[1, 0, 6, 0]).unwrap()[..9], [25, 0, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(terminal_lock(&[0, 0, 0, 0]).unwrap()[0], 1);
        assert_eq!(terminal_lock(&[4, 1, 0, 0]).unwrap()[..9], [100, 0, 0, 0, 0, 0, 0, 0, 4]);
        assert_eq!(terminal_lock(&[5, 0, 0, 0]).unwrap()[0], 255);
        assert_eq!(terminal_lock(&[3, 2, 0, 0]), None);
        assert_eq!(terminal_lock(&[3, 3, 0, 0]).map(|_| ()), None);
        {
            let levels: Vec<u8> = [0, 20, 25, 40, 50, 80, 99, 100, 255].into_iter().map(fo4_lock_level).collect();
            assert_eq!(levels, [0, 1, 25, 25, 50, 75, 75, 100, 255]);
        }
    }

    #[test]
    fn terminals_get_vanilla_furniture_keywords_and_welcome_text() {
        let world = term_world();
        let term = |model: &str| {
            let mut c = Cand::new(FormKey { plugin: 0, local: 1 }, conv_translate::rec::TRec { sig: *b"TERM", key: FormKey { plugin: 0, local: 1 }, flags: 0, version_control: 0, form_version: 0, version2: 0, subs: vec![], sites: vec![], warnings: vec![] }, vec![]);
            super::super::fields::put(&mut c, vec![Entry::str(b"DESC", "Welcome"), Entry::str(b"MODL", model)]);
            legacy_terminal(&world, &mut c);
            c
        };
        let keywords = |c: &Cand| -> Vec<u32> { c.rec.subs.iter().find(|s| s.sig == *b"KWDA").expect("KWDA").data.chunks(4).map(|b| u32::from_le_bytes(b.try_into().unwrap())).collect() };
        let desk = term("Terminals\\TerminalDesk01.NIF");
        assert_eq!(keywords(&desk), [0x0A56D7, 0x06D5BB, 0x0286E6, 0x0FCB12]);
        let marker = &desk.rec.subs.iter().find(|s| s.sig == *b"SNAM").expect("SNAM").data;
        let offset: Vec<f32> = marker[..16].chunks(4).map(|b| f32::from_le_bytes(b.try_into().unwrap())).collect();
        assert!(offset[2] < -50.0, "the marker stands on the floor below the desk, not on its top: {offset:?}");
        assert_eq!(keywords(&term("Clutter\\Consoles\\Mainframe01.NIF")), [0x0A56D7, 0x06D5BB, 0x0286E6, 0x0FCB12]);
        let wall = term("Terminals\\Terminal01.NIF");
        assert_eq!(keywords(&wall), [0x0A56D7, 0x06D5BB, 0x0C2022]);
        assert_eq!(wall.rec.subs.iter().find(|s| s.sig == *b"WNAM").map(|s| s.data.as_slice()), Some(&b"Welcome\0"[..]));
        assert_eq!(wall.rec.subs.iter().find(|s| s.sig == *b"ISIZ").map(|s| s.data.as_slice()), Some(&0u32.to_le_bytes()[..]));
        assert!(wall.rec.subs.iter().all(|s| s.sig != *b"DESC"));
        {
            let note = FormKey { plugin: 0, local: 0x31C9 };
            let world = term_world();
            let term = |extra: Vec<Entry>| {
                let mut c = Cand::new(FormKey { plugin: 0, local: 1 }, conv_translate::rec::TRec { sig: *b"TERM", key: FormKey { plugin: 0, local: 1 }, flags: 0, version_control: 0, form_version: 0, version2: 0, subs: vec![], sites: vec![], warnings: vec![] }, vec![]);
                let mut e = vec![Entry::str(b"MODL", "Terminals\\Terminal01.nif"), Entry::fk(b"PNAM", note)];
                e.extend(extra);
                super::super::fields::put(&mut c, e);
                legacy_terminal(&world, &mut c);
                c
            };
            let c = term(vec![]);
            let vmad_at = c.rec.subs.iter().position(|s| s.sig == *b"VMAD").expect("VMAD");
            let vmad = &c.rec.subs[vmad_at].data;
            assert!(vmad.windows(TERMINAL_PASSWORD_NOTE_SCRIPT.len()).any(|w| w == TERMINAL_PASSWORD_NOTE_SCRIPT.as_bytes()));
            assert!(c.rec.sites.iter().any(|s| s.sub as usize == vmad_at && s.off as usize == vmad.len() - 4 && s.kind == conv_translate::site::SiteKind::FormRef(note)));
            let pnam: Vec<_> = c.rec.subs.iter().filter(|s| s.sig == *b"PNAM").collect();
            assert_eq!(pnam.len(), 1);
            assert_eq!(pnam[0].data, [0xcc, 0x4c, 0x33, 0x00], "PNAM is the FO4 marker colour, not the note");
            let snam = &c.rec.subs.iter().find(|s| s.sig == *b"SNAM").unwrap().data;
            let f = |i: usize| f32::from_le_bytes(snam[i * 4..i * 4 + 4].try_into().unwrap());
            // The marker comes from the model's fitted Screen:0 plus vanilla's marker-to-screen offset.
            let (x, y, heading) = (f(0), f(1), f(3));
            assert!((x - 81.40).abs() < 0.01 && (y + 8.42).abs() < 0.01 && (heading + 1.3736).abs() < 0.001, "{x} {y} {heading}");
            let scripted = term(vec![Entry::bytes(b"SCRI", &[1, 2, 0, 0])]);
            assert!(scripted.rec.subs.iter().all(|s| s.sig != *b"VMAD"), "a scripted terminal keeps its own script");
        }
    }

    #[test]
    fn seat_furniture_gets_the_vanilla_fo4_sit_data() {
        let world = term_world();
        let furn = |eid: &str| {
            let mut c = Cand::new(FormKey { plugin: 0, local: 1 }, conv_translate::rec::TRec { sig: *b"FURN", key: FormKey { plugin: 0, local: 1 }, flags: 0, version_control: 0, form_version: 0, version2: 0, subs: vec![], sites: vec![], warnings: vec![] }, vec![]);
            let obnd = [-20i16, -19, -36, 21, 70, 89].iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<_>>();
            super::super::fields::put(&mut c, vec![Entry::str(b"EDID", eid), Entry::bytes(b"OBND", &obnd), Entry::str(b"MODL", "Furniture\\Hotel\\HotelChair02.NIF"), Entry::uint(b"MNAM", 0x4000_0004)]);
            legacy_furniture(&world, &mut c);
            c
        };
        let sub = |c: &Cand, sig: &[u8; 4]| c.rec.subs.iter().find(|s| s.sig == *sig).map(|s| s.data.clone());
        let keywords = |c: &Cand| -> Vec<u32> { sub(c, b"KWDA").expect("KWDA").chunks(4).map(|b| u32::from_le_bytes(b.try_into().unwrap())).collect() };

        // HotelChair01F (FalloutNV.esm 08B5DE): OBND z1 -36, MNAM 0x40000004. No model markers in this world.
        let chair = furn("HotelChair01F");
        assert_eq!(keywords(&chair), [0x030BB2, 0x144A65, 0x18F692, 0x1CC206, 0x12FD88], "NpcChairFederalistSit01's, then enter and exit through geometry");
        assert_eq!(sub(&chair, b"KSIZ"), Some(5u32.to_le_bytes().to_vec()));
        assert_eq!(sub(&chair, b"MNAM"), Some(0x4000_0001u32.to_le_bytes().to_vec()), "interaction point 0 and HasModel");
        assert_eq!(chair.rec.subs.iter().filter(|s| s.sig == *b"MNAM").count(), 1);
        assert_eq!(sub(&chair, b"WBDT"), Some(vec![0]));
        assert_eq!(sub(&chair, b"FNAM"), Some(vec![0, 0]));
        assert_eq!(sub(&chair, b"PNAM"), Some(vec![0; 4]));
        assert_eq!(sub(&chair, b"FNPR"), Some(vec![1, 0, 0x0D, 0]), "Sit, front/right/left, as vanilla");
        let snam = sub(&chair, b"SNAM").expect("SNAM");
        assert_eq!(snam.len(), 24);
        assert_eq!(f32::from_le_bytes(snam[8..12].try_into().unwrap()), -36.0, "the marker drops to the floor under the centered model");
        assert_eq!(snam[16..], [0, 0, 0, 0, 0xff, 0xff, 0xff, 0xff]);

        assert_eq!(keywords(&furn("Stool01L"))[0], 0x074EC7, "AnimFurnBarStool");
        // FO3's CG02WallyMack (0300EC, HumanChildRace) sat in DinerBooth01TableR (07DF90) at adult size.
        for seat in ["DinerBooth01TableR", "Stool01L", "Couch01", "WallMarker", "BarKeep"] {
            assert!(!keywords(&furn(seat)).contains(&0x12_F848), "{seat}: FurnitureScaleActorToOne scales a seated child to 1");
        }
        for untouched in ["WorkBenchMarker", "Anvil01", "DLC04BreakThroughWallMarker"] {
            let c = furn(untouched);
            assert_eq!(sub(&c, b"KWDA"), None, "{untouched}");
            assert_eq!(sub(&c, b"MNAM"), Some(0x4000_0004u32.to_le_bytes().to_vec()), "{untouched}");
        }
    }

    /// Real source values; each field checked against the vanilla FURN named in the comment.
    #[test]
    fn non_seat_furniture_gets_its_vanilla_fo4_use_data() {
        let world = term_world();
        let furn = |eid: &str, model: &str, mnam: u32, z1: i16, z2: i16| {
            let mut c = Cand::new(FormKey { plugin: 0, local: 1 }, conv_translate::rec::TRec { sig: *b"FURN", key: FormKey { plugin: 0, local: 1 }, flags: 0, version_control: 0, form_version: 0, version2: 0, subs: vec![], sites: vec![], warnings: vec![] }, vec![]);
            let obnd = [-44i16, -80, z1, 44, 80, z2].iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<_>>();
            super::super::fields::put(&mut c, vec![Entry::str(b"EDID", eid), Entry::bytes(b"OBND", &obnd), Entry::str(b"MODL", model), Entry::uint(b"MNAM", mnam)]);
            legacy_furniture(&world, &mut c);
            c
        };
        let sub = |c: &Cand, sig: &[u8; 4]| c.rec.subs.iter().find(|s| s.sig == *sig).map(|s| s.data.clone());
        let keywords = |c: &Cand| -> Vec<u32> { sub(c, b"KWDA").expect("KWDA").chunks(4).map(|b| u32::from_le_bytes(b.try_into().unwrap())).collect() };
        let floats = |c: &Cand, row: usize| -> [f32; 4] { let s = sub(c, b"SNAM").unwrap(); std::array::from_fn(|i| f32::from_le_bytes(s[24 * row + 4 * i..24 * row + 4 * i + 4].try_into().unwrap())) };
        let entry = |c: &Cand, row: usize| sub(c, b"SNAM").unwrap()[24 * row + 20];

        // BedTwin01R (FalloutNV.esm 0157FA), like NpcBedVaultLay02: IsSleepFurniture + AnimFurnBedAnims, MustExitToTalk | IsSleep | point 0.
        let twin = furn("BedTwin01R", "Furniture\\BedTwin01.NIF", 0x8000_0001, -29, 66);
        assert_eq!(keywords(&twin), [0x02_1B18, 0x0B_C262, 0x1C_C206, 0x12_FD88]);
        assert_eq!(sub(&twin, b"MNAM"), Some(0x8800_0001u32.to_le_bytes().to_vec()));
        let pose = floats(&twin, 0);
        assert_eq!(&pose[..3], [0.0, 0.0, -29.131], "centred, on the source marker's floor Z");
        assert!((pose[3] - 90f32.to_radians()).abs() < 1e-5, "{pose:?}");
        assert_eq!(sub(&twin, b"SNAM").unwrap().len(), 24);
        assert_eq!(entry(&twin, 0), 0xEC, "right or left, as NpcBedVaultLay02");
        assert_eq!(sub(&twin, b"FNPR"), None, "vanilla beds have no FNPR");
        assert_eq!(sub(&twin, b"WBDT"), Some(vec![0]));

        // BedQueenBothSides (01FB4C): both source markers → a double-bed pair across the width.
        let queen = furn("BedQueenBothSides", "Furniture\\BedQueen01.NIF", 0x8000_0003, -30, 66);
        assert_eq!(sub(&queen, b"MNAM"), Some(0x8800_0003u32.to_le_bytes().to_vec()));
        assert_eq!(sub(&queen, b"SNAM").unwrap().len(), 48);
        assert!((floats(&queen, 0)[0] - 22.0).abs() < 1e-5 && (floats(&queen, 1)[0] + 22.0).abs() < 1e-5);
        assert_eq!((entry(&queen, 0), entry(&queen, 1)), (0xE4, 0xE8), "Right / Left, as WorkshopNpcBedMetalLay02Dbl");

        // BedMattress01FloorL (015848), like NpcBedGroundSleep01: AnimFurnFloorBedAnims at the table's heading 0.
        let floor = furn("BedMattress01FloorL", "Furniture\\FloorBedMatress01.NIF", 0x8000_0001, -7, 7);
        assert_eq!(keywords(&floor)[..2], [0x02_1B18, 0x03_ADA2]);
        assert_eq!(floats(&floor, 0), [0.0, 0.0, -6.398, 0.0]);

        // VBedSingle01 (097BC5): the opposite head end of the same layout.
        assert!((floats(&furn("VBedSingle01", "Furniture\\Vault\\VBedSingle01.NIF", 0x8000_0001, -37, 88), 0)[3] - 270f32.to_radians()).abs() < 1e-5);

        // An unknown low model falls back to the floor-bed family and its OBND floor.
        let unknown = furn("NewBed", "Furniture\\NewBed.NIF", 0x8000_0001, -3, 10);
        assert_eq!(keywords(&unknown)[..2], [0x02_1B18, 0x03_ADA2]);
        assert_eq!(floats(&unknown, 0)[2], -3.0);

        // WallMarker (01CFB2) as NPCInvWallLean01; BarKeep (0B24DB) as NPCBarInvShopKeep; FloorSitMarker (06D086) as NPCInvGroundSit.
        let lean = furn("WallMarker", "Furniture\\WallMarker.NIF", 0x4000_0001, -1, 0);
        assert_eq!(keywords(&lean), [0x02_4831, 0x18_F692, 0x06_E9C7, 0x1C_C206, 0x12_FD88]);
        assert_eq!(sub(&lean, b"MNAM"), Some(0x4000_0001u32.to_le_bytes().to_vec()));
        assert_eq!(floats(&lean, 0), [0.0; 4]);
        assert_eq!(entry(&lean, 0), 0xFF, "AllowedAnimations -1, as vanilla loads its 20-byte rows");
        let marker_keywords = |eid: &str, model: &str, mnam: u32| keywords(&furn(eid, model, mnam, 0, 0))[..].strip_suffix(&THROUGH_GEOMETRY_KEYWORDS).unwrap().to_vec();
        assert_eq!(marker_keywords("BarKeep", "Furniture\\BarKeep.NIF", 0x1), [0x05_BC4E, 0x18_F691, 0x06_E9C7]);
        assert_eq!(marker_keywords("FloorSitMarker", "Furniture\\FloorSitMarker.NIF", 0x4000_0001), [0x02_99C3, 0x18_F692]);
        assert_eq!(marker_keywords("FFCaptiveMarker", "Furniture\\RestrainedSitMarker.NIF", 0x4000_0001), [0x0D_9C36]);
        assert_eq!(marker_keywords("VTopsBennyLeanOnRailMarker", "DLCPitt\\Furniture\\DLCPittLeanOnRailMarker.NIF", 0x1), [0x0C_18A2, 0x18_F692, 0x06_E9C7]);

        assert_eq!(legacy_furniture_use(&world, "NVRouletteTable", 0x8000_0003, "Furniture\\NV_RouletteTable.NIF"), None);
    }

    /// Real source markers (`HotelChair02.nif`, `BedTwin01.nif`) and the seat rows they make.
    #[test]
    fn furniture_rows_follow_the_model_markers() {
        let spot = |x: f32, y: f32, z: f32, orientation: u16, kind: u8| legacy_furniture::LegacyMarker { offset: [x, y, z], heading: f32::from(orientation) / 1000.0, kind };
        let models: FurnitureMarkers = [
            ("Furniture\\Hotel\\HotelChair02.NIF", vec![spot(-54.1186, 3.479, -35.5169, 1570, 11), spot(49.163, 3.0886, -35.5169, 4712, 12), spot(-2.4419, 58.388, -35.5169, 3141, 14)]),
            ("Furniture\\BedTwin01.NIF", vec![spot(-69.5973, -18.076, -29.1308, 1570, 1), spot(67.7115, -18.076, -29.1308, 4712, 2)]),
            ("Furniture\\Couch.NIF", vec![spot(-45.0, 55.0, -30.0, 3142, 14), spot(0.0, 55.0, -30.0, 3142, 14), spot(45.0, 55.0, -30.0, 3142, 14), spot(0.0, -40.0, -30.0, 0, 22)]),
            ("Furniture\\VaultSchoolDesk01.NIF", vec![spot(-51.331, -0.5178, -33.9112, 1570, 11), spot(51.826, -0.5411, -33.9112, 4712, 12)]),
            ("Furniture\\Stool01.NIF", vec![spot(0.0, -55.0, -30.0, 0, 13)]),
        ]
        .into_iter()
        .map(|(model, markers)| (legacy_furniture::model_key(model), markers))
        .collect();
        let mut world = term_world();
        world.registries.insert(LEGACY_FURNITURE_MARKERS, vec![models]);
        let furn = |eid: &str, model: &str, mnam: u32| {
            let mut c = Cand::new(FormKey { plugin: 0, local: 1 }, conv_translate::rec::TRec { sig: *b"FURN", key: FormKey { plugin: 0, local: 1 }, flags: 0, version_control: 0, form_version: 0, version2: 0, subs: vec![], sites: vec![], warnings: vec![] }, vec![]);
            super::super::fields::put(&mut c, vec![Entry::str(b"EDID", eid), Entry::str(b"MODL", model), Entry::uint(b"MNAM", mnam)]);
            legacy_furniture(&world, &mut c);
            c
        };
        let sub = |c: &Cand, sig: &[u8; 4]| c.rec.subs.iter().find(|s| s.sig == *sig).map(|s| s.data.clone());
        let keywords = |c: &Cand| -> Vec<u32> { sub(c, b"KWDA").expect("KWDA").chunks(4).map(|b| u32::from_le_bytes(b.try_into().unwrap())).collect() };
        let floats = |c: &Cand, row: usize| -> [f32; 4] { let s = sub(c, b"SNAM").unwrap(); std::array::from_fn(|i| f32::from_le_bytes(s[24 * row + 4 * i..24 * row + 4 * i + 4].try_into().unwrap())) };
        let fnpr = |c: &Cand| c.rec.subs.iter().filter(|s| s.sig == *b"FNPR").map(|s| s.data.clone()).collect::<Vec<_>>();
        let turn = |a: f32, b: f32| ((a - b + std::f32::consts::PI).rem_euclid(std::f32::consts::TAU) - std::f32::consts::PI).abs();

        // HotelChair01F (08B5DE, Easy Pete's chair) enables only the model's front entry: one seat at (-0.80, 2.20), 358.4°.
        let chair = furn("HotelChair01F", "Furniture\\Hotel\\HotelChair02.NIF", 0x4000_0004);
        assert_eq!(keywords(&chair), [0x030BB2, 0x144A65, 0x18F692, 0x1CC206, 0x12FD88]);
        assert_eq!(sub(&chair, b"MNAM"), Some(0x4000_0001u32.to_le_bytes().to_vec()), "the one seat its three entries end in");
        let [x, y, z, heading] = floats(&chair, 0);
        assert!((x + 0.80).hypot(y - 2.20) < 3.0 && z == -35.5169 && turn(heading, 6.2553) < 0.05, "{:?}", floats(&chair, 0));
        assert_eq!(sub(&chair, b"SNAM").unwrap()[20..], [0xF3, 0xFF, 0xFF, 0xFF], "front or rear: the source leaves its side spots off");
        assert_eq!(fnpr(&chair), [[1, 0, 13, 0]], "Sit, from the front, right and left");

        // BedTwin01R (0157FA): both sides end on the bed's centre line (0.01, -18.06), not at the origin.
        let twin = furn("BedTwin01R", "Furniture\\BedTwin01.NIF", 0x8000_0001);
        assert_eq!(sub(&twin, b"MNAM"), Some(0x8800_0001u32.to_le_bytes().to_vec()));
        let [x, y, z, heading] = floats(&twin, 0);
        assert!(x.abs() < 1.0 && (y + 18.06).abs() < 0.1 && z == -29.1308 && turn(heading, 1.5708) < 0.01, "{:?}", floats(&twin, 0));
        assert_eq!(sub(&twin, b"SNAM").unwrap()[20], 0xEC, "right or left, as NpcBedVaultLay02");
        assert_eq!(fnpr(&twin), [[2, 0, 12, 0]]);

        // A couch: a row per place. The source enables places 0 and 1 and the lean spot, which a seat leaves off.
        let couch = furn("Couch01", "Furniture\\Couch.NIF", 0x4000_000B);
        assert_eq!(sub(&couch, b"SNAM").unwrap().len(), 4 * 24);
        assert_eq!(sub(&couch, b"MNAM"), Some(0x4000_0003u32.to_le_bytes().to_vec()));
        assert_eq!(fnpr(&couch), [[1, 0, 1, 0], [1, 0, 1, 0], [1, 0, 1, 0], [4, 0, 1, 0]]);
        assert!((floats(&couch, 0)[0] + 45.0).abs() < 0.1 && (floats(&couch, 2)[0] - 45.0).abs() < 0.1);

        // FO3's school desks: one seat between the side spots; each variant enables one side, the other is the next desk.
        let desk = |eid: &str, mnam: u32| sub(&furn(eid, "Furniture\\VaultSchoolDesk01.NIF", mnam), b"SNAM").unwrap();
        assert_eq!(desk("VaultSchoolDeskLeft", 0x4000_0001).len(), 24);
        assert_eq!(desk("VaultSchoolDeskLeft", 0x4000_0001)[20], 0xEA, "left or rear: the right is the next desk, and the desk itself is in front");
        assert_eq!(desk("VaultSchoolDeskRight", 0x4000_0002)[20], 0xE6, "right or rear");
        assert_eq!(sub(&furn("Stool01L", "Furniture\\Stool01.NIF", 0x4000_0001), b"SNAM").unwrap()[20], 0xFF, "a stool's standing enter starts behind it");

        // No seat word in the editor id: the model's seat makes it a chair. The dance marker shares a sit model and stays a marker.
        assert_eq!(keywords(&furn("VaultSchoolDeskLeft", "Furniture\\VaultSchoolDesk01.NIF", 0x4000_0001))[..3], SEAT_CHAIR_KEYWORDS);
        assert_eq!(sub(&furn("DanceMarker01", "Furniture\\VaultSchoolDesk01.NIF", 0x1), b"KWDA"), None);
    }

    #[test]
    fn only_wind_driven_movable_statics_get_the_wind_script() {
        let mstt = |model: &str| {
            let mut c = Cand::new(FormKey { plugin: 0, local: 1 }, conv_translate::rec::TRec { sig: *b"MSTT", key: FormKey { plugin: 0, local: 1 }, flags: 0, version_control: 0, form_version: 0, version2: 0, subs: vec![], sites: vec![], warnings: vec![] }, vec![]);
            super::super::fields::put(&mut c, vec![Entry::str(b"MODL", model)]);
            legacy_wind_driven_static(&mut c);
            c
        };
        let c = mstt("clutter\\TumbleweedNV.NIF");
        let vmad = &c.rec.subs.iter().find(|s| s.sig == *b"VMAD").expect("VMAD").data;
        let mut expected = vec![6, 0, 2, 0, 1, 0, WIND_DRIVEN_SCRIPT.len() as u8, 0];
        expected.extend_from_slice(WIND_DRIVEN_SCRIPT.as_bytes());
        expected.extend_from_slice(&[0, 0, 0]);
        assert_eq!(vmad, &expected, "VMAD v6, object format 2, one script, no properties");
        assert!(mstt("clutter\\Fan01.nif").rec.subs.iter().all(|s| s.sig != *b"VMAD"));
        assert!(WIND_DRIVEN_SOURCE.contains("windSpeed * 68.25"), "impulse sized for fGameplayImpulseScale and the 0.5 s timer");
    }

    fn tuned(sig: &[u8; 4], entries: Vec<Entry>) -> Vec<Entry> {
        let plugin = conv_core::plugin::Plugin::from_records("FalloutNV.esm", &[], &[]).unwrap();
        let config = conv_translate::world::RunConfig { source_game: "fnv".into(), target_game: "fo4".into(), output_plugin: "Out.esm".into(), target_localized: false };
        let world = World::new(config, std::sync::Arc::new(plugin), false, Default::default(), vec![], vec![]).unwrap();
        let key = FormKey { plugin: 0, local: 1 };
        let mut c = Cand::new(key, conv_translate::rec::TRec { sig: *sig, key, flags: 0, version_control: 0, form_version: 0, version2: 0, subs: vec![], sites: vec![], warnings: vec![] }, vec![]);
        super::super::fields::put(&mut c, entries);
        lower_legacy_light(&world, &mut c);
        tune_legacy_lighting(&world, &mut c);
        view(&c)
    }

    fn lowered(sig: &[u8; 4], entries: Vec<Entry>) -> Vec<Entry> {
        let plugin = conv_core::plugin::Plugin::from_records("FalloutNV.esm", &[], &[]).unwrap();
        let config = conv_translate::world::RunConfig { source_game: "fnv".into(), target_game: "fo4".into(), output_plugin: "Out.esm".into(), target_localized: false };
        let world = World::new(config, std::sync::Arc::new(plugin), false, Default::default(), vec![], vec![]).unwrap();
        let key = FormKey { plugin: 0, local: 1 };
        let mut c = Cand::new(key, conv_translate::rec::TRec { sig: *sig, key, flags: 0, version_control: 0, form_version: 0, version2: 0, subs: vec![], sites: vec![], warnings: vec![] }, vec![]);
        super::super::fields::put(&mut c, entries);
        drop_incompatible_fields(&world, &mut c, Family::Fnv, &Default::default());
        view(&c)
    }

    fn form_ref(e: &Entry, at: u32) -> Option<u32> {
        e.sites.iter().find_map(|(off, site)| match site {
            conv_translate::site::SiteKind::FormRef(key) if *off == at => Some(key.local),
            _ => None,
        })
    }

    /// FalloutNV.esm's Vault 21 gamblers list food at count 0, which gives the actor nothing.
    #[test]
    fn inventory_rows_with_a_count_below_one_are_dropped_with_their_extra_data() {
        let row = |item: u32, count: i32| Entry::bytes(b"CNTO", &[item.to_le_bytes(), count.to_le_bytes()].concat());
        let extra = || Entry::bytes(b"COED", &[0; 12]);
        for sig in [b"NPC_", b"CONT"] {
            let out = lowered(sig, vec![row(0x0151A0, 0), extra(), row(0x11EB7B, 2), extra(), row(0x015197, -1)]);
            let rows: Vec<&Entry> = out.iter().filter(|e| e.is(b"CNTO") || e.is(b"COED")).collect();
            assert_eq!(rows.iter().map(|e| e.sig).collect::<Vec<_>>(), [*b"CNTO", *b"COED"]);
            assert_eq!(rows[0].data, [0x11EB7Bu32.to_le_bytes(), 2i32.to_le_bytes()].concat());
        }
        {
            let rows = |sig: &[u8; 4]| {
                let mut script_variable = [0u8; 28];
                script_variable[8] = 53;
                let mut c = Cand::new(FormKey { plugin: 0, local: 1 }, conv_translate::rec::TRec { sig: *sig, key: FormKey { plugin: 0, local: 1 }, flags: 0, version_control: 0, form_version: 0, version2: 0, subs: vec![], sites: vec![], warnings: vec![] }, vec![]);
                super::super::fields::put(&mut c, vec![Entry::bytes(b"CTDA", &script_variable), Entry::bytes(b"CTDA", &[0; 28])]);
                drop_unlowered_incompatible_conditions(&mut c);
                c.rec.subs.len()
            };
            assert_eq!(rows(b"PACK"), 2);
            assert_eq!(rows(b"TERM"), 2);
            assert_eq!(rows(b"ACTI"), 1);
        }
    }

    /// Long 15's ALConstructionWorker02: its own faction (index 06, past FalloutNV.esm + five DLCs) and a FalloutNV.esm
    /// one, each an 8-byte FO3/FNV row with garbage padding.
    #[test]
    fn a_user_mod_npc_factions_are_form_refs_through_its_own_index_space() {
        let masters = ["FalloutNV.esm", "DeadMoney.esm", "HonestHearts.esm", "OldWorldBlues.esm", "LonesomeRoad.esm", "GunRunnersArsenal.esm"];
        let plugin = conv_core::plugin::Plugin::from_records("Long15Reloaded.esm", &masters, &[]).unwrap();
        let config = conv_translate::world::RunConfig { source_game: "fnv".into(), target_game: "fo4".into(), output_plugin: "Long15Reloaded.esm".into(), target_localized: false };
        let world = World::new(config, std::sync::Arc::new(plugin), false, Default::default(), vec![], vec![]).unwrap();
        let key = FormKey { plugin: 0, local: 0xE0BC };
        let mut c = Cand::new(key, conv_translate::rec::TRec { sig: *b"NPC_", key, flags: 0, version_control: 0, form_version: 0, version2: 0, subs: vec![], sites: vec![], warnings: vec![] }, vec![]);
        let row = |raw: u32| Entry::bytes(b"SNAM", &[raw.to_le_bytes().as_slice(), &[0, 0x4F, 0x44, 0x4C]].concat());
        super::super::fields::put(&mut c, vec![row(0x0600_30D5), row(0x000A_46E7)]);
        drop_incompatible_fields(&world, &mut c, Family::Fnv, &Default::default());
        let factions: Vec<FormKey> = view(&c).iter().filter(|e| e.is(b"SNAM")).flat_map(|e| e.sites.iter().filter_map(|(at, site)| match site {
            conv_translate::site::SiteKind::FormRef(key) if *at == 0 => Some(*key),
            _ => None,
        })).collect();
        assert_eq!(factions.iter().map(|key| (world.names.name(key.plugin), key.local)).collect::<Vec<_>>(), [("Long15Reloaded.esm", 0x30D5), ("FalloutNV.esm", 0x0A46E7)]);
    }

    #[test]
    fn refr_teleport_door_and_lock_key_are_remapped_form_refs() {
        let mut teleport = vec![0u8; 32];
        teleport[..4].copy_from_slice(&0x13D89Du32.to_le_bytes());
        teleport[4..8].copy_from_slice(&17f32.to_le_bytes());
        let mut lock = vec![0u8; 20];
        lock[0] = 80;
        lock[4..8].copy_from_slice(&0x052BA6u32.to_le_bytes());
        let out = lowered(b"REFR", vec![Entry::bytes(b"XTEL", &teleport), Entry::bytes(b"XLOC", &lock)]);
        let (xtel, xloc) = (&out[0], &out[1]);
        assert_eq!(xtel.data.len(), 36);
        assert_eq!(f32_at(&xtel.data, 4), 17.0);
        assert_eq!(form_ref(xtel, 0), Some(0x13D89D));
        assert_eq!(xloc.data.len(), 16);
        assert_eq!(xloc.data[0], 75);
        assert_eq!(form_ref(xloc, 4), Some(0x052BA6));
        {
            let legacy = |range: f32, kind: u32, static_percent: f32| [range.to_le_bytes(), kind.to_le_bytes(), static_percent.to_le_bytes(), 0x05C6E4u32.to_le_bytes()].concat();
            let fo4 = |e: &Entry| e.data.chunks(4).map(|c| f32::from_le_bytes(c.try_into().unwrap())).collect::<Vec<_>>();
            let mut e = vec![Entry::bytes(b"XRDO", &legacy(80000.0, 0, 40.0)), Entry::str(b"EDID", "x")];
            relayout_refr_xrdo(&mut e);
            assert_eq!(fo4(&e[0])[..3], [0.0, 48000.0, 80000.0]);
            assert_eq!(e[0].data[12..], 0u32.to_le_bytes());
            let mut e = vec![Entry::bytes(b"XRDO", &legacy(0.0, 1, 0.0)), Entry::bytes(b"XRDO", &[1, 2])];
            relayout_refr_xrdo(&mut e);
            assert_eq!(e.len(), 1, "an unreadable XRDO is dropped");
            assert_eq!(e[0].data, [[0u8; 12].as_slice(), &1u32.to_le_bytes()].concat());
        }
        {
            for sig in [b"PGRE", b"PMIS", b"REFR"] {
                let xpwr = [0x17B59Eu32.to_le_bytes(), 2u32.to_le_bytes()].concat();
                let out = lowered(sig, vec![Entry::bytes(b"XPWR", &xpwr)]);
                assert_eq!(out[0].data.len(), 4, "{}", String::from_utf8_lossy(sig));
                assert_eq!(form_ref(&out[0], 0), Some(0x17B59E));
            }
        }
    }

    fn land_head(sig: &[u8; 4], local: u32, quadrant: u8, layer: i16) -> Entry {
        let data = [local.to_le_bytes().as_slice(), &[quadrant, 0], &layer.to_le_bytes()].concat();
        let refs = if local == 0 { vec![] } else { vec![(0, FormKey { plugin: 0, local })] };
        Entry::fitted(sig, data, &refs)
    }

    fn land_alpha(rows: &[(u16, f32)]) -> Entry {
        let data: Vec<u8> = rows.iter().flat_map(|(v, o)| [v.to_le_bytes().as_slice(), &[0, 0], &o.to_le_bytes()].concat()).collect();
        Entry::bytes(b"VTXT", &data)
    }

    fn land_weight(entries: &[Entry], local: u32, vertex: u16) -> Option<f32> {
        let at = entries.iter().position(|e| e.is(b"ATXT") && land_texture_key(e).map(|k| k.local) == Some(local))?;
        Some(entries[at + 1].data.chunks_exact(8).find(|r| u16::from_le_bytes([r[0], r[1]]) == vertex).map_or(0.0, |r| f32_at(r, 4)))
    }

    const LAND_DEFAULT: FormKey = FormKey { plugin: 0, local: LEGACY_DEFAULT_LTEX };

    #[test]
    fn land_opacity_over_one_is_normalized_so_the_engine_base_stays_in_range() {
        let mut e = vec![
            land_head(b"BTXT", 1, 0, -1),
            land_head(b"ATXT", 2, 0, 0),
            land_alpha(&[(40, 1.0)]),
            land_head(b"ATXT", 3, 0, 1),
            land_alpha(&[(40, 0.5)]),
        ];
        normalize_legacy_land_layers(&mut e, None);
        let (a, b) = (land_weight(&e, 2, 40).unwrap(), land_weight(&e, 3, 40).unwrap());
        assert!((a - 2.0 / 3.0).abs() < 1e-5 && (b - 1.0 / 3.0).abs() < 1e-5, "{a} {b}");
        {
            let mut e = vec![
                land_head(b"BTXT", 1, 0, -1),
                land_head(b"ATXT", 2, 0, 0),
                land_alpha(&[(40, 0.25)]),
                land_head(b"ATXT", 3, 0, 1),
                land_alpha(&[(40, 0.5)]),
            ];
            normalize_legacy_land_layers(&mut e, None);
            assert_eq!((land_weight(&e, 2, 40), land_weight(&e, 3, 40)), (Some(0.25), Some(0.5)));
        }
    }

    #[test]
    fn land_keeps_the_four_textures_fo4_draws_dropping_the_least_edge_visible_layers() {
        let mut e = vec![land_head(b"BTXT", 1, 0, -1)];
        // Vertices 1..=5 are on the quadrant edge, 144 is interior. Layer 10 is lowest and interior-only; the top layer 15
        // covers the edge most and must survive.
        for (slot, local) in (10u32..=15).enumerate() {
            e.push(land_head(b"ATXT", local, 0, slot as i16));
            e.push(land_alpha(&[(if local == 10 { 144 } else { local as u16 - 10 }, 0.1 * (local - 9) as f32)]));
        }
        normalize_legacy_land_layers(&mut e, None);
        let kept: Vec<u32> = e.iter().filter(|x| x.is(b"ATXT")).map(|x| land_texture_key(x).unwrap().local).collect();
        assert_eq!(kept, [13, 14, 15], "ATXT slot 3 and later are never drawn");
        let slots: Vec<i16> = e.iter().filter(|x| x.is(b"ATXT")).map(|x| i16::from_le_bytes([x.data[6], x.data[7]])).collect();
        assert_eq!(slots, [0, 1, 2]);
        let top = land_weight(&e, 15, 5).unwrap();
        assert!((top - 0.6).abs() < 1e-5, "a kept layer keeps its weight where nothing was dropped: {top}");
        {
            let mut e = vec![land_head(b"BTXT", 1, 0, -1)];
            for (slot, local) in (10u32..=15).enumerate() {
                e.push(land_head(b"ATXT", local, 0, slot as i16));
                let rows: Vec<(u16, f32)> = (0..289).map(|v| (v, if local == 15 { 0.5 } else { 0.1 })).collect();
                e.push(land_alpha(&rows));
            }
            normalize_legacy_land_layers(&mut e, None);
            let base: Vec<u32> = e.iter().filter(|x| x.is(b"BTXT")).map(|x| land_texture_key(x).unwrap().local).collect();
            assert_eq!(base, [15]);
            assert_eq!(e.iter().filter(|x| x.is(b"ATXT")).count(), 3);
        }
    }

    #[test]
    fn land_quadrants_draw_the_same_along_a_shared_edge() {
        // Cell (0,0) quadrant 1 meets cell (1,0) quadrant 0 on its east column. Both keep base 1 and texture 40;
        // only the west one has 20 and only the east one has 30. At row 8 neither common texture has weight.
        let column = |col: u16, weight: f32, at_eight: f32| land_alpha(&(0..17).map(|row| (row * 17 + col, if row == 8 { at_eight } else { weight })).collect::<Vec<_>>());
        let inside = land_alpha(&(0..17u16).flat_map(|row| [(row * 17 + 15, 0.8), (row * 17 + 16, if row == 8 { 1.0 } else { 0.8 })]).collect::<Vec<_>>());
        let west = vec![land_head(b"BTXT", 1, 1, -1), land_head(b"ATXT", 20, 1, 0), inside, land_head(b"ATXT", 40, 1, 1), column(16, 0.1, 0.0)];
        let east = vec![land_head(b"BTXT", 1, 0, -1), land_head(b"ATXT", 30, 0, 0), column(0, 0.5, 1.0), land_head(b"ATXT", 40, 0, 1), column(0, 0.3, 0.0)];
        let mut rims = LandRims::default();
        rims.insert(FormKey { plugin: 0, local: 0xA }, (7, 0, 0), west.clone(), None);
        rims.insert(FormKey { plugin: 0, local: 0xB }, (7, 1, 0), east.clone(), None);
        let (mut west, mut east) = (west, east);
        rebuild_land_layers(&mut west, None, Some((&rims, (7, 0, 0))));
        rebuild_land_layers(&mut east, None, Some((&rims, (7, 1, 0))));
        for row in 1..16u16 {
            let (w, e) = (row * 17 + 16, row * 17);
            let shared = if row == 8 { 1.0 } else { 0.4 / 0.7 };
            assert!((land_weight(&west, 40, w).unwrap() - shared).abs() < 1e-5 && (land_weight(&east, 40, e).unwrap() - shared).abs() < 1e-5, "row {row}");
            assert_eq!((land_weight(&west, 20, w), land_weight(&east, 30, e)), (Some(0.0), Some(0.0)), "a texture one side lacks leaves the edge");
            assert_eq!(land_weight(&west, 20, w - 1), Some(0.8), "and stays one vertex in");
        }
    }

    #[test]
    fn land_raw_layer_heads_share_an_identity_with_the_default_texture() {
        // As the decoder hands them over: raw heads. A null layer and one naming the default texture are one layer.
        let raw = |sig: &[u8; 4], local: u32, layer: i16| Entry::bytes(sig, &[local.to_le_bytes().as_slice(), &[1, 0], &layer.to_le_bytes()].concat());
        let e = lowered(b"LAND", vec![raw(b"BTXT", 7, -1), raw(b"ATXT", 0, 0), land_alpha(&[(7, 0.25)]), raw(b"ATXT", LEGACY_DEFAULT_LTEX, 1), land_alpha(&[(7, 0.5)])]);
        assert_eq!(e.iter().filter(|e| e.is(b"ATXT")).count(), 1);
        assert_eq!(land_weight(&e, LEGACY_DEFAULT_LTEX, 7), Some(0.75));
    }

    #[test]
    fn land_null_layers_and_missing_bases_use_the_legacy_default_texture() {
        let mut e = vec![land_head(b"ATXT", 0, 1, 0), land_alpha(&[(7, 0.5)])];
        normalize_legacy_land_layers(&mut e, Some(LAND_DEFAULT));
        let bases: Vec<(u8, u32)> = e.iter().filter(|x| x.is(b"BTXT")).map(|x| (x.data[4], land_texture_key(x).unwrap().local)).collect();
        assert_eq!(bases, [0, 1, 2, 3].map(|q| (q, LEGACY_DEFAULT_LTEX)));
        assert!(!e.iter().any(|x| x.is(b"ATXT")), "the null layer merges into its identical default base");

        let mut e = vec![land_head(b"BTXT", LEGACY_LTEX_WITHOUT_TEXTURE, 0, -1)];
        normalize_legacy_land_layers(&mut e, Some(LAND_DEFAULT));
        assert_eq!(land_texture_key(&e[0]).unwrap().local, LEGACY_DEFAULT_LTEX, "a base with no shipped texture uses the default");
        {
            use conv_core::plugin::Plugin;
            use std::sync::Arc;
            let world = |name: &str, masters: &[&str]| {
                let source = Arc::new(Plugin::from_records(name, masters, &[]).unwrap());
                let config = conv_translate::world::RunConfig { source_game: "fnv".into(), target_game: "fo4".into(), output_plugin: name.into(), target_localized: false };
                World::new(config, source, false, Default::default(), Vec::new(), vec![Arc::new(Plugin::from_records(FO4_MASTER, &[], &[]).unwrap())]).unwrap()
            };
            let base = world("FalloutNV.esm", &[]);
            assert_eq!(base.names.name(legacy_default_ltex(&base).plugin), "FalloutNV.esm");
            let user_mod = world("The Frontier.esm", &["FalloutNV.esm", "DeadMoney.esm", "HonestHearts.esm", "OldWorldBlues.esm", "LonesomeRoad.esm"]);
            let default = legacy_default_ltex(&user_mod);
            assert_eq!((user_mod.names.name(default.plugin), default.local), ("FalloutNV.esm", LEGACY_DEFAULT_LTEX));
        }
    }

    fn float(e: &Entry, o: usize) -> f32 {
        f32_at(&e.data, o)
    }

    fn fp(sig: &[u8; 4], v: f32) -> Entry {
        Entry { sig: *sig, data: v.to_le_bytes().to_vec(), kind: Kind::Float, sites: vec![] }
    }

    #[test]
    fn legacy_lights_get_fo4_radius_fade_and_effect_rates() {
        let mut data = vec![0u8; 32];
        data[4..8].copy_from_slice(&200u32.to_le_bytes());
        data[12..16].copy_from_slice(&(0x40u32 | 0x200).to_le_bytes());
        let out = tuned(b"LIGH", vec![Entry::bytes(b"DATA", &data), fp(b"FNAM", 2.0)]);
        let d = &out[0];
        assert_eq!(u32_at(&d.data, 4), 250);
        assert_eq!(u32_at(&d.data, 12), 0x1 | 0x8 | 0x4000, "dynamic; slow flicker is flicker; spot is FO4's non-shadow spot");
        assert_eq!(float(d, 24), FO4_LIGHT_NEAR_CLIP);
        assert_eq!((float(d, 28), float(d, 32)), (FLICKER_RATE * SLOW_EFFECT_RATE_SCALE, EFFECT_INTENSITY_AMPLITUDE));
        assert!((float(&out[1], 0) - 2f32.powf(2.2)).abs() < 1e-5, "FO4 applies fade to the linear colour");
        let rate = |flags: u32| {
            let mut data = vec![0u8; 32];
            data[12..16].copy_from_slice(&flags.to_le_bytes());
            float(&tuned(b"LIGH", vec![Entry::bytes(b"DATA", &data)])[0], 28)
        };
        assert_eq!((rate(0x8), rate(0x80), rate(0x100)), (FLICKER_RATE, PULSE_RATE, PULSE_RATE * SLOW_EFFECT_RATE_SCALE), "slow is a lower rate");
        let steady = tuned(b"LIGH", vec![Entry::bytes(b"DATA", &[0; 32]), fp(b"FNAM", 1.0)]);
        assert_eq!((float(&steady[0], 28), float(&steady[1], 0)), (0.0, 1.0), "steady lights keep a zero rate; fade 1 is unchanged");
        let fade = |f: f32| float(&tuned(b"LIGH", vec![fp(b"FNAM", f)])[0], 0);
        assert_eq!((fade(0.1), fade(5.0), fade(0.0)), (FADE_RANGE.0, FADE_RANGE.1, 0.0), "dim lights stay above FO4's cutoff; off stays off");
        let refr = tuned(b"REFR", vec![fp(b"XRDS", 100.0)]);
        assert_eq!(float(&refr[0], 0), 125.0);
    }

    fn legacy_lighting(ambient: [u8; 3], near: f32, far: f32) -> Vec<u8> {
        let mut x = vec![0u8; LEGACY_LIGHTING_SIZE];
        x[..3].copy_from_slice(&ambient);
        x[8..11].copy_from_slice(&[10, 20, 30]);
        x[12..16].copy_from_slice(&near.to_le_bytes());
        x[16..20].copy_from_slice(&far.to_le_bytes());
        x
    }

    #[test]
    fn legacy_cell_lighting_takes_the_fo4_layout_inherits_and_ambient() {
        let out = tuned(b"CELL", vec![Entry::bytes(b"XCLL", &legacy_lighting([60, 60, 60], 3000.0, 1000.0)), Entry::uint(b"LNAM", 0x1F)]);
        assert_eq!(out.len(), 1, "LNAM folds into XCLL");
        let x = &out[0];
        assert_eq!(x.data.len(), FO4_LIGHTING_SIZE);
        assert_eq!(x.data[..3], [39, 39, 39]);
        assert_eq!((x.data[40], x.data[56]), (33, 39), "sides and +Z of the ambient cube");
        assert_eq!((float(x, 12), float(x, 16), float(x, 76)), (MIN_FOG_FAR, MIN_FOG_FAR, FOG_MAX));
        assert_eq!(u32_at(&x.data, 88), 0x1F | INHERIT_FOG_MAX | INHERIT_LIGHT_FADE);
        assert_eq!(x.data[72..75], [10, 20, 30], "far fog colour");
        let fogless = tuned(b"CELL", vec![Entry::bytes(b"XCLL", &legacy_lighting([60, 0, 0], 0.0, 0.0))]);
        assert_eq!((float(&fogless[0], 16), float(&fogless[0], 76)), (0.0, 0.0), "no source fog stays fogless");
        assert_eq!(u32_at(&fogless[0].data, 88), INHERIT_LIGHT_FADE);
        assert!(fogless[0].data[1] > 0, "saturation is reduced, not kept at pure red");
        {
            use conv_core::plugin::{Plugin, Rec, Sub};
            let sub = |sig: &[u8; 4], data: Vec<u8>| Sub { sig: *sig, data };
            let cell = Rec { sig: *b"CELL", form_id: 0x800, flags: 0, version_control: 0, form_version: 0, version2: 0, subs: vec![sub(b"DATA", vec![1]), sub(b"XCLL", legacy_lighting([60, 60, 60], 0.0, 3000.0)), sub(b"LNAM", 0x3Fu32.to_le_bytes().to_vec())] };
            let plugin = Plugin::from_records("FalloutNV.esm", &[], std::slice::from_ref(&cell)).unwrap();
            let config = conv_translate::world::RunConfig { source_game: "fnv".into(), target_game: "fo4".into(), output_plugin: "Out.esm".into(), target_localized: false };
            let world = World::new(config, std::sync::Arc::new(plugin), false, Default::default(), vec![], vec![]).unwrap();
            let decoded = conv_translate::default::Decoder::new(&world).decode(&world, &cell);
            let mut c = Cand::new(decoded.trec.key, decoded.trec, decoded.kinds);
            tune_legacy_lighting(&world, &mut c);
            let xcll = c.rec.subs.iter().find(|s| s.sig == *b"XCLL").unwrap();
            assert_eq!(xcll.data.len(), FO4_LIGHTING_SIZE);
            assert_eq!(u32_at(&xcll.data, 88), 0x3F | INHERIT_FOG_MAX | INHERIT_LIGHT_FADE);
            assert!(c.rec.position(b"LNAM").is_none());
        }
        let mut short = legacy_lighting([60, 60, 60], 100.0, 3000.0);
        short.truncate(SHORT_LIGHTING_SIZE);
        let short = tuned(b"CELL", vec![Entry::bytes(b"XCLL", &short)]);
        assert_eq!(short[0].data.len(), FO4_LIGHTING_SIZE);
        assert_eq!((float(&short[0], 36), float(&short[0], 108), float(&short[0], 120)), (1.0, 1.0, 1.0), "fog power and FO4's fog colour scales");
    }

    #[test]
    fn legacy_weathers_get_wind_turbulence_and_rain_bits() {
        use conv_core::plugin::{Plugin, Rec, Sub};
        let plugin = Plugin::from_records("FalloutNV.esm", &[], &[]).unwrap();
        let config = conv_translate::world::RunConfig { source_game: "fnv".into(), target_game: "fo4".into(), output_plugin: "Out.esm".into(), target_localized: false };
        let world = World::new(config, std::sync::Arc::new(plugin), false, Default::default(), vec![], vec![]).unwrap();
        for (class, expected) in [(0x04, 0xC4), (0x01, 0x01)] {
            let mut data = vec![0; 15];
            data[11] = class;
            let wthr = Rec { sig: *b"WTHR", form_id: 0x800, flags: 0, version_control: 0, form_version: 0, version2: 0, subs: vec![Sub { sig: *b"DATA", data }] };
            let decoded = conv_translate::default::Decoder::new(&world).decode(&world, &wthr);
            let mut c = Cand::new(decoded.trec.key, decoded.trec, decoded.kinds);
            record_relayouts(&world, &mut c, &Default::default());
            let data = &c.rec.subs[c.rec.position(b"DATA").unwrap()].data;
            assert_eq!((data[11], data[19]), (expected, 51));
        }
    }

    /// An unlisted step sorts first (`None` < `Some`), ahead of the layout lowerings it builds on.
    #[test]
    fn every_pre_step_has_a_slot_in_the_pre_order() {
        let plugin = conv_core::plugin::Plugin::from_records("FalloutNV.esm", &[], &[]).unwrap();
        let config = conv_translate::world::RunConfig { source_game: "fnv".into(), target_game: "fo4".into(), output_plugin: "Out.esm".into(), target_localized: false };
        let world = World::new(config, std::sync::Arc::new(plugin), false, Default::default(), vec![], vec![]).unwrap();
        for family in [Family::Fnv, Family::Fo3] {
            let order = super::super::order(family, super::super::Slot::Pre);
            let names: Vec<_> = steps(&world, family).pre.into_iter().map(|(name, _)| name).collect();
            for name in &names {
                assert!(order.iter().any(|(o, _)| o == name), "{name} is missing from the pre order");
            }
            assert_eq!(order.last().unwrap().0, "lower_legacy_flags", "flags are rewritten after every lowering that reads them");
            assert!(names.contains(&"drop_global_fields") && names.contains(&"drop_incompatible_fields"), "{family:?}");
            assert!(names.contains(&"creature_imagespace_lower"), "{family:?}");
        }
    }

    #[test]
    fn legacy_templates_get_fo4_data_dalc_and_light_fade() {
        let out = tuned(b"LGTM", vec![Entry::str(b"EDID", "T"), Entry::bytes(b"DATA", &legacy_lighting([40, 40, 40], 0.0, 4000.0))]);
        let sigs: Vec<_> = out.iter().map(|e| e.sig).collect();
        assert_eq!(sigs, [*b"EDID", *b"DATA", *b"DALC"]);
        assert_eq!(out[1].data.len(), FO4_LIGHTING_SIZE);
        assert_eq!(out[1].data[..3], [34, 34, 34]);
        assert_eq!(out[2].data, out[1].data[40..72]);
        assert_eq!((float(&out[1], 80), float(&out[1], 84)), TEMPLATE_LIGHT_FADE);
        assert_eq!(float(&out[2], 28), 1.0, "fresnel power");
        {
            let hnam = |v: f32| {
                let mut d = vec![0u8; 36];
                d[..4].copy_from_slice(&v.to_le_bytes());
                float(&tuned(b"IMGS", vec![Entry::bytes(b"HNAM", &d)])[0], 0)
            };
            assert!((hnam(0.9) - 4.95).abs() < 1e-5);
            assert_eq!((hnam(0.1), hnam(5.0)), EYE_ADAPT_RANGE);
        }
    }

    fn proj_source(flags: u16, projectile_type: u16, speed: f32, range: f32) -> Vec<u8> {
        let mut data = vec![0u8; 84];
        data[0..2].copy_from_slice(&flags.to_le_bytes());
        data[2..4].copy_from_slice(&projectile_type.to_le_bytes());
        data[4..8].copy_from_slice(&3f32.to_le_bytes());
        data[8..12].copy_from_slice(&speed.to_le_bytes());
        data[12..16].copy_from_slice(&range.to_le_bytes());
        data[52..56].copy_from_slice(&5f32.to_le_bytes());
        data
    }

    fn proj_f32(dnam: &[u8], at: usize) -> f32 {
        f32::from_le_bytes(dnam[at..at + 4].try_into().unwrap())
    }

    /// Source records as measured in FalloutNV.esm vs the vanilla Projectile10mm record.
    #[test]
    fn hitscan_bullets_become_vanilla_beam_projectiles() {
        // 9mmBulletProjectile: Hitscan|MuzzleFlash|Supersonic, Missile, 23680 speed, gravity 3.
        let nine_mm = build_fo4_proj_dnam(Some(&proj_source(0x0089, PROJ_TYPE_MISSILE, 23680.0, 10000.0)));
        assert_eq!(u16::from_le_bytes([nine_mm[2], nine_mm[3]]), PROJ_TYPE_BEAM);
        assert_eq!(u16::from_le_bytes([nine_mm[0], nine_mm[1]]), 0x0208 | PROJ_FLAG_PENETRATES_GEOMETRY);
        assert_eq!(proj_f32(&nine_mm, 4), 0.0, "gravity");
        assert_eq!(proj_f32(&nine_mm, 8), 1000.0, "speed");
        assert_eq!(proj_f32(&nine_mm, 12), 10000.0, "range keeps the source value");
        assert_eq!(proj_f32(&nine_mm, 48), 5.0, "impact force keeps the source value");
        assert_eq!(proj_f32(&nine_mm, 68), 10.0, "collision radius");
        assert_eq!(proj_f32(&nine_mm, 72), 0.5, "lifetime");
        assert_eq!(proj_f32(&nine_mm, 76), 0.25, "relaunch");
        assert_eq!(nine_mm[88], 0, "tracer frequency stays off");
        // BuckshotProjectile: + AltTrigger (kept by vanilla bullets), 10000 speed, gravity 0.
        let buckshot = build_fo4_proj_dnam(Some(&proj_source(0x008D, PROJ_TYPE_MISSILE, 10000.0, 10000.0)));
        assert_eq!(u16::from_le_bytes([buckshot[2], buckshot[3]]), PROJ_TYPE_BEAM);
        assert_eq!(u16::from_le_bytes([buckshot[0], buckshot[1]]), 0x020C | PROJ_FLAG_PENETRATES_GEOMETRY);
        // Explosive bullets (GaussProjectile) stay Beam + Explosion, like vanilla GaussRifleProjectile.
        let gauss = build_fo4_proj_dnam(Some(&proj_source(0x008B, PROJ_TYPE_MISSILE, 60000.0, 60000.0)));
        assert_eq!(u16::from_le_bytes([gauss[2], gauss[3]]), PROJ_TYPE_BEAM);
        assert_eq!(u16::from_le_bytes([gauss[0], gauss[1]]) & 2, 2, "explosion flag preserved");
        {
            // FNV FlameProjectile (Hitscan|AltTrigger|MuzzleFlash|Supersonic, 12000 speed) takes the vanilla
            // FlamerProjectileStreamMedium stream shape; a hitscan Flame with no lifetime drew no flames.
            let flame = build_fo4_proj_dnam(Some(&proj_source(0x008D, PROJ_TYPE_FLAME, 12000.0, 640.0)));
            assert_eq!(u16::from_le_bytes([flame[2], flame[3]]), PROJ_TYPE_FLAME);
            assert_eq!(u16::from_le_bytes([flame[0], flame[1]]), PROJ_FLAG_PASS_THROUGH_SMALL_TRANSPARENT, "vanilla flame flags");
            assert_eq!(proj_f32(&flame, 4), 0.3, "gravity");
            assert_eq!(proj_f32(&flame, 8), 1000.0, "speed");
            assert_eq!(proj_f32(&flame, 12), 640.0, "range keeps the source value");
            assert_eq!(proj_f32(&flame, 44), 0.5, "fade");
            assert_eq!(proj_f32(&flame, 68), 5.0, "collision radius");
            assert_eq!(proj_f32(&flame, 72), 0.7, "lifetime");
            assert_eq!(proj_f32(&flame, 76), 0.01, "relaunch");
            let lobber = build_fo4_proj_dnam(Some(&proj_source(0x0008, 2, 1000.0, 2000.0)));
            assert_eq!(u16::from_le_bytes([lobber[2], lobber[3]]), 2);
            assert_eq!(proj_f32(&lobber, 8), 1000.0);
            assert_eq!(proj_f32(&lobber, 68), 0.0);
        }
        {
            // FNV BeamLaserAutoProjectile: AltTrigger|MuzzleFlash, Beam, 10000 speed and range.
            let laser = build_fo4_proj_dnam(Some(&proj_source(0x000C, PROJ_TYPE_BEAM, 10000.0, 10000.0)));
            assert_eq!(u16::from_le_bytes([laser[2], laser[3]]), PROJ_TYPE_BEAM);
            assert_eq!(proj_f32(&laser, 8), 10000.0, "speed keeps the source value");
            assert_eq!(proj_f32(&laser, 68), 10.0, "collision radius");
            assert_eq!(proj_f32(&laser, 72), 0.2, "lifetime");
            assert_eq!(proj_f32(&laser, 76), 0.1, "relaunch");
            assert_eq!(laser[88], 1, "tracer frequency");
        }
    }

    #[test]
    fn legacy_flames_draw_with_the_fo4_flamer_models() {
        let proj = |projectile_type| {
            let mut e = vec![
                Entry::str(b"EDID", "FlameProjectile"),
                Entry::str(b"MODL", r"Projectiles\FlamerFlame01.NIF"),
                Entry::bytes(b"MODT", &[0; 12]),
                Entry::bytes(b"DATA", &proj_source(0x008D, projectile_type, 12000.0, 640.0)),
                Entry::str(b"NAM1", r"Effects\MuzzleFlashes\FlamerMuzzleFlash01.NIF"),
                Entry::uint(b"VNAM", 0),
            ];
            relayout_proj_data(&mut e);
            swap_flame_models(&mut e);
            e
        };
        let post = |name| super::super::POST_ORDER.iter().position(|(n, _)| *n == name);
        assert!(post("use_fo4_flame_models") > post("normalize_model_paths"), "vanilla paths must not be rooted under fnv\\");
        let flame = proj(PROJ_TYPE_FLAME);
        let sigs: Vec<_> = flame.iter().map(|e| e.sig).collect();
        assert_eq!(sigs, [*b"EDID", *b"MODL", *b"DATA", *b"DNAM", *b"NAM1", *b"VNAM"]);
        assert_eq!(flame[1].text().as_deref(), Some(FO4_FLAME_SPRAY_MODEL));
        assert_eq!(flame[4].text().as_deref(), Some(FO4_FLAME_MUZZLE_FLASH_MODEL));
        let missile = proj(PROJ_TYPE_MISSILE);
        assert_eq!(missile[1].text().as_deref(), Some(r"Projectiles\FlamerFlame01.NIF"), "only flames swap models");
    }
}

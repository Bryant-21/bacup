//! Record rules: header and flag masks, fixed-width fields, metre -> unit scaling, component runs, furniture markers,
//! embedded navmeshes and the Starfield-only subrecords FO4 has no slot for.

use std::sync::{Arc, OnceLock};

use conv_rules_fo76::translate::fields::{edit, Entry, V};
use esp_authoring_core::plugin_runtime::{compiled_schema_for_game_str, CompiledSchema};
use conv_translate::default::Kind;
use conv_translate::driver::Cand;
use conv_translate::plan::fixed_size_for_codec;
use conv_translate::site::{LStr, SiteKind};
use conv_translate::world::{Outcome, World};

use super::navmesh::convert_nvnm_to_fo4;
use super::util::{set_bytes, set_int, warning, STARFIELD_METERS_TO_FO4_UNITS};

const CELL_STARFIELD_ONLY_HEADER_FLAGS: u32 = (1 << 2) | (1 << 22);
const FO4_CELL_XCLL_SIZE: usize = 136;
const STARFIELD_FURN_MARKER_ROW_SIZE: usize = 28;
const FO4_FURN_MARKER_ROW_SIZE: usize = 24;
/// Starfield layers on an index FO4 uses (37 L_DOORDETECTION, 43 L_CUSTOMPICK1), moved to FO4's free
/// 62 and 63: the engine ORs every record's GNAM flags into its filter by index and its index map is
/// last-loaded-wins, so a shared index changes the vanilla layer. Nothing references either by number.
const MOVED_COLLISION_LAYERS: [(&str, u32); 2] = [("L_VOLUME", 62), ("L_SHIELD", 63)];

pub fn sanitize_record_header_flags(_: &World, c: &mut Cand) -> Outcome {
    let mask = match &c.rec.sig {
        b"ACTI" => 0x6E93_BFF4,
        b"CELL" => 0x000E_54A0,
        b"CONT" => 0x4E01_9020,
        b"DOOR" => 0x0081_9030,
        b"FURN" => 0x3281_B0B4,
        b"GRAS" => 0x0000_1020,
        b"KYWD" => 0x0000_9020,
        b"LAND" => 0x0004_1020,
        b"LIGH" => 0x1203_1020,
        // FO4 leveled lists define no header flags; Starfield's 0x8000 Use All lives in LVLF there.
        b"LVLI" | b"LVLN" => 0x0000_1020,
        b"LTEX" => 0x0000_1020,
        b"PKIN" => 0x0000_1220,
        b"SCOL" => 0x4E00_9E30,
        b"STAT" => 0x5E8A_BEF4,
        b"TXST" => 0x0000_1020,
        b"WRLD" => 0x0008_5020,
        sig => {
            c.rec.flags = fo4_header_flags(sig, c.rec.flags);
            return Outcome::KEEP;
        }
    };
    c.rec.flags &= mask;
    Outcome::KEEP
}

/// `flags` with the bits FO4's schema does not define for `sig` cleared (Starfield NPC_ bit 22, TRNS
/// bit 17, LCTN bit 20, TERM bits 27-30 have no FO4 meaning); unchanged for a permissive or unknown record.
fn fo4_header_flags(sig: &[u8; 4], flags: u32) -> u32 {
    static FO4: OnceLock<Option<Arc<CompiledSchema>>> = OnceLock::new();
    let schema = FO4.get_or_init(|| compiled_schema_for_game_str("fo4").ok());
    let sig = String::from_utf8_lossy(sig);
    schema.as_ref().and_then(|s| s.record_def(&sig)).and_then(|r| r.record_flags()).map_or(flags, |rf| rf.strip(flags))
}

/// A string GMST (`s` EditorID): its `DATA` is a Starfield string-table id the decoder reads as a
/// number (the union has no lstring variant), so it would keep an id FO4's tables never hold. The text
/// goes through the target string tables instead.
pub fn gmst_string(world: &World, c: &mut Cand) -> Outcome {
    if c.rec.sig != *b"GMST" || !world.source_localized || !c.rec.first(b"EDID").is_some_and(|e| e.first() == Some(&b's')) {
        return Outcome::KEEP;
    }
    edit(c, |entries| {
        for e in entries.iter_mut().filter(|e| e.is(b"DATA") && e.data.len() == 4) {
            let id = u32::from_le_bytes(e.data[..4].try_into().unwrap());
            let text = world.source_strings.get(&id).cloned().unwrap_or_default();
            *e = Entry { sig: *b"DATA", data: vec![0; 4], kind: Kind::Fitted, sites: vec![(0, SiteKind::LStr(LStr::Text(text)))] };
        }
    });
    Outcome::KEEP
}

/// A PERK text override: an `EPFD` after an `EPFT` of 7 (LString) is a Starfield string-table id too.
pub fn perk_text_string(world: &World, c: &mut Cand) -> Outcome {
    if c.rec.sig != *b"PERK" || !world.source_localized {
        return Outcome::KEEP;
    }
    edit(c, |entries| {
        let mut lstring = false;
        for e in entries.iter_mut() {
            if e.is(b"EPFT") {
                lstring = e.data.first() == Some(&EPFT_LSTRING);
            } else if lstring && e.is(b"EPFD") && e.data.len() == 4 {
                let id = u32::from_le_bytes(e.data[..4].try_into().unwrap());
                let text = world.source_strings.get(&id).cloned().unwrap_or_default();
                *e = Entry { sig: *b"EPFD", data: vec![0; 4], kind: Kind::Fitted, sites: vec![(0, SiteKind::LStr(LStr::Text(text)))] };
            }
        }
    });
    Outcome::KEEP
}

const EPFT_LSTRING: u8 = 7;

/// Starfield controls whose name FO4's control map lacks -> the control that does it there. FO4 fills a `[<control>]` tag
/// with the player's key and shows an unknown one as written.
const CONTROL_TAGS: &[(&str, &str)] = &[
    ("[DataMenu]", "[Pipboy]"),
    ("[QuickInventory]", "[Pipboy]"),
    // Held, it is the flashlight in both games.
    ("[Monocle]", "[Pipboy]"),
    ("[WeaponReadyReload]", "[ReadyWeapon]"),
    ("[AltAttack]", "[Melee]"),
    ("[ToggleView]", "[TogglePOV]"),
    ("[Confirm]", "[Accept]"),
];

pub fn control_tags(_: &World, c: &mut Cand) -> Outcome {
    if !matches!(&c.rec.sig, b"MESG" | b"LSCR") {
        return Outcome::KEEP;
    }
    edit(c, |entries| {
        for (_, site) in entries.iter_mut().filter(|e| e.is(b"DESC")).flat_map(|e| &mut e.sites) {
            if let SiteKind::LStr(LStr::Text(text)) = site {
                *text = CONTROL_TAGS.iter().fold(std::mem::take(text), |t, (from, to)| t.replace(from, to));
            }
        }
    });
    Outcome::KEEP
}

/// Records whose struct bytes later Starfield steps read as raw (the serial normalisers, the weapon builders, the cell
/// metadata and armor post steps).
const RAW_STRUCT_OWNERS: &[&[u8; 4]] = &[b"MGEF", b"ALCH", b"SPEL", b"ENCH", b"BOOK", b"DMGT", b"ARTO", b"HAZD", b"EXPL", b"WEAP", b"AMMO", b"PROJ", b"OMOD", b"COBJ", b"CELL", b"ARMO", b"ARMA"];
/// Subrecords another step lays out (conditions, object properties, locks, package templates).
const RAW_STRUCT_SUBS: &[&[u8; 4]] = &[b"CTDA", b"PRPS", b"XLOC", b"PKCU"];

/// Struct bytes whose codec and FormID fields are the same in both games: those FormIDs become mapper sites. The encode
/// pass writes struct bytes as they are, so a raw Starfield FormID would name whatever `Fallout4.esm` record has that id
/// (QUST `ALLA` keywords, REFR `XTEL` doors). Runs last.
pub fn struct_formid_sites(world: &World, c: &mut Cand) -> Outcome {
    let rec = c.rec.sig;
    if rec == *b"SCOL" {
        // Starfield's ONAM is FormID + 4 flag bytes; FO4's is the bare FormID.
        edit(c, |entries| {
            for e in entries.iter_mut().filter(|e| e.is(b"ONAM") && e.kind.is_bytes() && e.data.len() >= 4) {
                let raw = u32::from_le_bytes(e.data[..4].try_into().unwrap());
                *e = world.source_key(raw).map_or_else(|| Entry::none(b"ONAM"), |k| Entry::fk(b"ONAM", k));
            }
        });
        return Outcome::KEEP;
    }
    let (Some(source), Some(target)) = (world.source_defs.rec(&rec), world.target_defs.rec(&rec)) else { return Outcome::KEEP };
    if RAW_STRUCT_OWNERS.contains(&&rec) {
        return Outcome::KEEP;
    }
    edit(c, |entries| {
        for e in entries.iter_mut().filter(|e| e.kind.is_bytes() && !RAW_STRUCT_SUBS.contains(&&e.sig)) {
            if target.all(&e.sig).count() != 1 {
                continue;
            }
            let (Some(s), Some(t)) = (source.for_decode(&e.sig, false).map(|i| source.def(i)), target.first(&e.sig).map(|i| target.def(i))) else { continue };
            let codec = t.codec().unwrap_or_default();
            if s.codec() != t.codec() || !(codec.starts_with("struct:") || codec.starts_with("array_struct:")) {
                continue;
            }
            let offsets = super::actors::fk_offsets(t, e.data.len());
            if super::actors::fk_offsets(s, e.data.len()) != offsets {
                continue;
            }
            let width = fixed_size_for_codec(&codec.replacen("array_struct:", "struct:", 1)).unwrap_or(0);
            if offsets.is_empty() || width == 0 || !e.data.len().is_multiple_of(width) || (codec.starts_with("struct:") && e.data.len() != width) {
                continue;
            }
            e.kind = Kind::Fitted;
            e.sites.clear();
            for off in offsets {
                let raw = u32::from_le_bytes(e.data[off..off + 4].try_into().unwrap());
                match (raw != 0).then(|| world.source_key(raw)).flatten() {
                    Some(k) => {
                        e.data[off..off + 4].copy_from_slice(&k.local.to_le_bytes());
                        e.sites.push((off as u32, SiteKind::FormRef(k)));
                    }
                    None => e.data[off..off + 4].fill(0),
                }
            }
        }
    });
    Outcome::KEEP
}

fn mask_flag_value(e: &mut Entry, mask: u64) {
    match e.v() {
        V::Uint(n) => set_int(e, n & mask),
        V::Int(n) => set_int(e, (n & mask as i64) as u64),
        V::Bytes(_) => {
            for (i, b) in e.data.iter_mut().enumerate() {
                *b &= mask.wrapping_shr(i as u32 * 8) as u8;
            }
        }
        _ => {}
    }
}

/// Flag bits of an entry (no decoded value is a list of flag names on raw records).
fn flag_bits(e: &Entry) -> u64 {
    match e.v() {
        V::Uint(n) => n,
        V::Int(n) => n as u64,
        V::Bytes(b) => b.iter().take(8).enumerate().fold(0, |bits, (i, x)| bits | (u64::from(*x) << (i * 8))),
        _ => 0,
    }
}

/// Starfield enum values FO4 numbers differently (xEdit `wbDefinitionsSF1.pas` vs `wbDefinitionsFO4.pas`):
/// IPCT sound levels, INNR targets (form-type codes), and PACK location types 15/16, which FO4 lacks.
pub fn fo4_enum_values(_: &World, c: &mut Cand) -> Outcome {
    let sig = c.rec.sig;
    if !matches!(&sig, b"IPCT" | b"INNR" | b"PACK") {
        return Outcome::KEEP;
    }
    edit(c, |entries| {
        for e in entries.iter_mut() {
            match (&sig, &e.sig) {
                (b"IPCT", b"DATA") if e.data.len() >= 20 => {
                    let level = super::serial::translate_sound_level(u32::from_le_bytes(e.data[16..20].try_into().unwrap()));
                    e.data[16..20].copy_from_slice(&level.to_le_bytes());
                }
                (b"INNR", b"UNAM") if e.data.len() == 4 => {
                    let target = match u32::from_le_bytes(e.data[..4].try_into().unwrap()) {
                        0x22 => 0x1D,
                        0x2F => 0x2A,
                        0x30 => 0x2B,
                        0x32 => 0x2D,
                        // Container and Flora: FO4 names no such target.
                        _ => 0,
                    };
                    e.data[..4].copy_from_slice(&u32::to_le_bytes(target));
                }
                // Starfield's "Unknown 15/16" have no FO4 type; Near self reads no location value, where FO4's
                // default (Near reference) would read the value as a reference.
                (b"PACK", b"PLDT" | b"PLVD") if e.data.len() >= 8 && matches!(u32::from_le_bytes(e.data[..4].try_into().unwrap()), 15 | 16) => {
                    e.data[..4].copy_from_slice(&12u32.to_le_bytes());
                    e.data[4..8].fill(0);
                    e.sites.retain(|(at, _)| *at != 4);
                }
                _ => {}
            }
        }
    });
    Outcome::KEEP
}

pub fn sanitize_scalar_flags(_: &World, c: &mut Cand) -> Outcome {
    let rec = c.rec.sig;
    edit(c, |entries| {
        for e in entries.iter_mut() {
            let mask = match (&rec, &e.sig) {
                (b"ACTI", b"FNAM") => 0x1F,
                (b"DOOR", b"FNAM") => 0x7F,
                (b"REFR", b"FNAM") => 0x0F,
                // Starfield bit 21 is Disable Physics; FO4's is a 22nd interaction point.
                (b"FURN", b"MNAM") => 0xFFDF_FFFF,
                _ => continue,
            };
            mask_flag_value(e, mask);
        }
        if rec == *b"AVIF" {
            // Starfield type 10 (animation graph variable) has no FO4 slot; FO4's plain Variable is 8.
            for e in entries.iter_mut().filter(|e| e.is(b"NAM1") && flag_bits(e) > 9) {
                set_int(e, 8);
            }
            return;
        }
        if rec != *b"FURN" {
            return;
        }
        for e in entries.iter_mut() {
            match &e.sig {
                b"FNAM" => {
                    let flags = flag_bits(e) & 0x03;
                    set_bytes(e, vec![flags as u8, 0]);
                }
                // A bench type FO4 does not define becomes None.
                b"WBDT" => match e.v() {
                    V::Uint(n) if n > 9 => set_int(e, 0),
                    V::Int(n) if n > 9 => set_int(e, 0),
                    V::Bytes(b) if b.first().is_some_and(|x| *x > 9) => e.data[0] = 0,
                    _ => {}
                },
                _ => {}
            }
        }
    });
    Outcome::KEEP
}

/// REFR `XPLK` / `TNAM` to FO4's widths. `XLOC` is `maps::layouts::normalize_refr_xloc`'s (16 bytes).
pub fn normalize_refr_fixed_width_fields(_: &World, c: &mut Cand) -> Outcome {
    if c.rec.sig != *b"REFR" {
        return Outcome::KEEP;
    }
    edit(c, |entries| {
        for e in entries.iter_mut() {
            let width = match &e.sig {
                b"XPLK" => 4,
                b"TNAM" => 2,
                _ => continue,
            };
            if let Some(b) = e.raw_mut() {
                b.truncate(width);
            }
        }
    });
    Outcome::KEEP
}

/// FO4 names one `XLOC` flag, Leveled Lock (0x04); Starfield sets 0x01 on most locks.
const FO4_XLOC_FLAGS: u8 = 0x04;

/// REFR `XLOC` after `normalize_refr_xloc` (16 FO4 bytes): Starfield-only flags cleared, the key a site
/// (raw bytes keep the Starfield FormID, which FO4 reads as a `Fallout4.esm` record).
pub fn fo4_lock_data(world: &World, c: &mut Cand) {
    edit(c, |entries| {
        for e in entries.iter_mut().filter(|e| e.is(b"XLOC") && e.kind.is_bytes() && e.data.len() == 16) {
            e.data[8] &= FO4_XLOC_FLAGS;
            e.kind = Kind::Fitted;
            e.sites.clear();
            let raw = u32::from_le_bytes(e.data[4..8].try_into().unwrap());
            match (raw != 0).then(|| world.source_key(raw)).flatten() {
                Some(k) => {
                    e.data[4..8].copy_from_slice(&k.local.to_le_bytes());
                    e.sites.push((4, SiteKind::FormRef(k)));
                }
                None => e.data[4..8].fill(0),
            }
        }
    });
}

/// Starfield `OBND` is 6 `f32` metres; FO4's is 6 `i16` units.
pub fn objectbounds_float_to_int(_: &World, c: &mut Cand) -> Outcome {
    edit(c, |entries| {
        for e in entries.iter_mut().filter(|e| e.is(b"OBND")) {
            let Some(b) = e.raw_mut().filter(|b| b.len() == 24) else { continue };
            *b = b
                .chunks_exact(4)
                .flat_map(|x| {
                    let units = (f32::from_le_bytes(x.try_into().unwrap()) * STARFIELD_METERS_TO_FO4_UNITS).round();
                    (units.clamp(i16::MIN as f32, i16::MAX as f32) as i16).to_le_bytes()
                })
                .collect();
        }
    });
    Outcome::KEEP
}

fn scale_f32s(b: &mut [u8], off: usize, count: usize) {
    for x in b[off..off + 4 * count].chunks_exact_mut(4) {
        let v = f32::from_le_bytes((&*x).try_into().unwrap()) * STARFIELD_METERS_TO_FO4_UNITS;
        x.copy_from_slice(&v.to_le_bytes());
    }
}

/// Placed `DATA` position, `XTEL` destination, `XPRM` primitive bounds and `XRDS` radius in FO4 units (`XSCL` is a ratio).
pub fn refr_position_meters_to_units(_: &World, c: &mut Cand) -> Outcome {
    if !matches!(&c.rec.sig, b"REFR" | b"ACHR" | b"PHZD" | b"PGRE" | b"PGRD") {
        return Outcome::KEEP;
    }
    edit(c, |entries| {
        for e in entries.iter_mut() {
            match &e.sig {
                b"DATA" => {
                    if let Some(b) = e.raw_mut().filter(|b| b.len() == 24) {
                        scale_f32s(b, 0, 3);
                    }
                }
                b"XTEL" => {
                    if let Some(b) = e.raw_mut().filter(|b| b.len() == 36) {
                        scale_f32s(b, 4, 3);
                    }
                }
                b"XPRM" => {
                    if let Some(b) = e.raw_mut().filter(|b| b.len() >= 12) {
                        scale_f32s(b, 0, 3);
                        // FO4 has no cylinder primitive (Starfield type 7); its bounding box keeps the volume covered.
                        if b.get(28..32) == Some(&7u32.to_le_bytes()[..]) {
                            b[28..32].copy_from_slice(&1u32.to_le_bytes());
                        }
                    }
                }
                b"XRDS" => {
                    if let V::Float(r) = e.v() {
                        e.data = (r * STARFIELD_METERS_TO_FO4_UNITS).to_le_bytes().to_vec();
                    }
                }
                _ => {}
            }
        }
    });
    Outcome::KEEP
}

/// Every `BFCB`…`BFCE` component run is dropped; a `BGSKeywordForm_Component`'s `KWDA` keywords are
/// hoisted to the top-level `KWDA` (appended, `KSIZ` re-counted) or a new `KSIZ`/`KWDA` pair at the end.
pub fn strip_components_extract_keywords(_: &World, c: &mut Cand) -> Outcome {
    if !c.rec.subs.iter().any(|s| s.sig == *b"BFCB") {
        return Outcome::KEEP;
    }
    edit(c, |entries| {
        let mut kept: Vec<Entry> = Vec::with_capacity(entries.len());
        let mut keywords: Option<Entry> = None;
        let mut i = 0;
        while i < entries.len() {
            if entries[i].is(b"BFCB") {
                let keyword_component = matches!(entries[i].v(), V::Str(s) if s == b"BGSKeywordForm_Component");
                i += 1;
                while i < entries.len() && !entries[i].is(b"BFCE") {
                    let e = &entries[i];
                    if keyword_component && e.is(b"KWDA") && e.kind == Kind::FormIds {
                        append_ids(keywords.get_or_insert_with(|| Entry { sig: *b"KWDA", data: Vec::new(), kind: Kind::FormIds, sites: Vec::new() }), e);
                    }
                    i += 1;
                }
                i += 1; // BFCE (harmless if the run was unterminated)
                continue;
            }
            kept.push(std::mem::replace(&mut entries[i], Entry::none(b"    ")));
            i += 1;
        }
        if let Some(extracted) = keywords.filter(|k| !k.data.is_empty()) {
            match kept.iter().position(|e| e.is(b"KWDA")) {
                Some(at) => {
                    let count = if kept[at].kind == Kind::FormIds {
                        append_ids(&mut kept[at], &extracted);
                        kept[at].data.len() / 4
                    } else {
                        0
                    };
                    if let Some(ksiz) = kept.iter_mut().find(|e| e.is(b"KSIZ")) {
                        *ksiz = Entry::uint(b"KSIZ", count as u32);
                    }
                }
                None => {
                    kept.push(Entry::uint(b"KSIZ", (extracted.data.len() / 4) as u32));
                    kept.push(extracted);
                }
            }
        }
        *entries = kept;
    });
    Outcome::KEEP
}

fn append_ids(to: &mut Entry, from: &Entry) {
    let base = to.data.len() as u32;
    to.data.extend_from_slice(&from.data);
    to.sites.extend(from.sites.iter().map(|(off, k)| (off + base, k.clone())));
}

/// FURN/TERM `SNAM` marker rows (FO4 loads both through `TESFurniture::LoadFurnitureData`, which reads
/// 24-byte rows and crashes on anything else): before `XMRK` dropped, after it projected from 28 bytes,
/// the metre offsets in units and the marker keyword (row byte 16) a FormRef site.
pub fn normalize_furniture_marker_parameters(world: &World, c: &mut Cand) -> Outcome {
    if !matches!(&c.rec.sig, b"FURN" | b"TERM") {
        return Outcome::KEEP;
    }
    edit(c, |entries| {
        let mut after_marker_model = false;
        entries.retain_mut(|e| match &e.sig {
            b"XMRK" => {
                after_marker_model = true;
                true
            }
            b"SNAM" if !after_marker_model => false,
            b"SNAM" => {
                let Some(b) = e.raw_mut() else { return false };
                if b.is_empty() || b.len() % STARFIELD_FURN_MARKER_ROW_SIZE != 0 {
                    return false;
                }
                *b = b.chunks_exact(STARFIELD_FURN_MARKER_ROW_SIZE).flat_map(|row| row[..FO4_FURN_MARKER_ROW_SIZE].to_vec()).collect();
                e.kind = Kind::Fitted;
                e.sites.clear();
                for (index, row) in e.data.chunks_exact_mut(FO4_FURN_MARKER_ROW_SIZE).enumerate() {
                    for axis in row[..12].chunks_exact_mut(4) {
                        let units = f32::from_le_bytes(axis.try_into().unwrap()) * STARFIELD_METERS_TO_FO4_UNITS;
                        axis.copy_from_slice(&units.to_le_bytes());
                    }
                    let key = world.source_key(u32::from_le_bytes(row[16..20].try_into().unwrap()));
                    row[16..20].copy_from_slice(&key.map_or(0, |k| k.local).to_le_bytes());
                    if let Some(k) = key {
                        e.sites.push(((index * FO4_FURN_MARKER_ROW_SIZE + 16) as u32, SiteKind::FormRef(k)));
                    }
                }
                true
            }
            _ => true,
        });
    });
    Outcome::KEEP
}

/// Embedded `NVNM` (ship ramps, activators) in FO4's v15 layout; unconvertible ones are dropped.
pub fn convert_embedded_navmesh(_: &World, c: &mut Cand) -> Outcome {
    let mut out = Outcome::KEEP;
    if !c.rec.subs.iter().any(|s| s.sig == *b"NVNM") {
        return out;
    }
    let mut dropped = Vec::new();
    edit(c, |entries| {
        entries.retain_mut(|e| {
            if !e.is(b"NVNM") {
                return true;
            }
            let Some(raw) = e.raw() else { return true };
            match convert_nvnm_to_fo4(raw, STARFIELD_METERS_TO_FO4_UNITS) {
                Ok(converted) => {
                    e.data = converted;
                    true
                }
                Err(error) => {
                    dropped.push(warning(&format!("starfield_nvnm_dropped:{error}")));
                    false
                }
            }
        });
    });
    c.rec.warnings.extend(dropped.iter().cloned());
    out.warnings = dropped;
    out
}

fn drop_subrecords(c: &mut Cand, sigs: &[&[u8; 4]]) -> Outcome {
    if c.rec.subs.iter().any(|s| sigs.contains(&&s.sig)) {
        edit(c, |entries| entries.retain(|e| !sigs.contains(&&e.sig)));
    }
    Outcome::KEEP
}

/// `VWWD` (vehicle WWise event GUIDs) has no FO4 equivalent.
pub fn null_wwise_sounds(_: &World, c: &mut Cand) -> Outcome {
    drop_subrecords(c, &[b"VWWD"])
}

/// Namespace of every converted Starfield script (`convert_scripts` emits `Starfield:<name>`): Starfield reuses FO4's
/// script names (`DefaultRefOnActivate`, `Fragments:Quests:QF_CA_Chems_000A7295` ...) with other properties and logic.
pub const STARFIELD_SCRIPT_NAMESPACE: &str = "Starfield";

/// Moves every script `vmad` names, fragment scripts included, into `namespace`.
pub(crate) fn namespace_scripts(vmad: &mut conv_codecs::vmad::Vmad, namespace: &str) {
    use conv_codecs::vmad::{Fragments, Tail};
    let namespaced = |name: &mut Vec<u8>| {
        if !name.is_empty() {
            name.splice(0..0, format!("{namespace}:").into_bytes());
        }
    };
    for script in vmad.scripts_mut() {
        namespaced(&mut script.name);
    }
    if let Tail::Fragments(fragments) = &mut vmad.tail {
        let names: Vec<&mut Vec<u8>> = match fragments {
            Fragments::InfoPack(block) => block.fragments.iter_mut().map(|f| &mut f.script_name).collect(),
            Fragments::Scen { base, phases } => base
                .fragments
                .iter_mut()
                .map(|f| &mut f.script_name)
                .chain(phases.iter_mut().map(|f| &mut f.script_name))
                .collect(),
            Fragments::PerkTerm(block) => block.fragments.iter_mut().map(|f| &mut f.script_name).collect(),
            Fragments::Quest(block) => block.fragments.iter_mut().map(|f| &mut f.script_name).collect(),
        };
        names.into_iter().for_each(namespaced);
    }
}

/// Keeps `VMAD` (FormIDs are remapped by the mapper walk) and moves every script it names, fragment scripts
/// included, into [`STARFIELD_SCRIPT_NAMESPACE`]. A VMAD the codec cannot read is dropped.
pub fn namespace_vmad_scripts(_: &World, c: &mut Cand) -> Outcome {
    use conv_codecs::vmad::{Tail, Vmad};
    use conv_codecs::{Blob, Codec, Game};
    if !c.rec.subs.iter().any(|s| s.sig == *b"VMAD") {
        return Outcome::KEEP;
    }
    let host = c.rec.sig;
    let mut dropped = Vec::new();
    edit(c, |entries| {
        entries.retain_mut(|e| {
            if !e.is(b"VMAD") {
                return true;
            }
            let Some(Blob::Typed(mut vmad)) = e.raw().map(|raw| Blob::<Vmad>::decode(raw, (Game::Starfield, host))) else {
                dropped.push(warning("starfield_vmad_dropped:unreadable"));
                return false;
            };
            // Fragment script names inside an unparsed tail cannot be namespaced.
            if matches!(vmad.tail, Tail::Opaque(_)) {
                dropped.push(warning("starfield_vmad_dropped:fragment_block_unreadable"));
                return false;
            }
            namespace_scripts(&mut vmad, STARFIELD_SCRIPT_NAMESPACE);
            e.data = vmad.encode();
            true
        });
    });
    c.rec.warnings.extend(dropped.iter().cloned());
    Outcome { warnings: dropped, ..Outcome::KEEP }
}

/// `PTT2` (inventory / workshop / ship-builder / preview transforms) has no FO4 field.
pub fn drop_transforms_default_preview(_: &World, c: &mut Cand) -> Outcome {
    drop_subrecords(c, &[b"PTT2"])
}

/// Same-4CC fields with another FO4 meaning and width (the decoder already lost bytes on the
/// zstring-shaped ones, so padding would invent data).
pub fn strip_incompatible_fixed_width_fields(_: &World, c: &mut Cand) -> Outcome {
    let sub: &[u8; 4] = match &c.rec.sig {
        b"STAT" | b"TXST" => b"DNAM",
        b"DOOR" => b"ANAM",
        b"KYWD" => b"CNAM",
        _ => return Outcome::KEEP,
    };
    drop_subrecords(c, &[sub])
}

pub fn move_reused_collision_layers(_: &World, c: &mut Cand) -> Outcome {
    if c.rec.sig != *b"COLL" {
        return Outcome::KEEP;
    }
    let index = c.rec.subs.iter().find(|s| s.sig == *b"EDID").and_then(|edid| {
        let name = conv_translate::default::zstring(&edid.data);
        MOVED_COLLISION_LAYERS.iter().find(|(layer, _)| *layer == name).map(|(_, index)| *index)
    });
    if let (Some(index), Some(bnam)) = (index, c.rec.subs.iter_mut().find(|s| s.sig == *b"BNAM")) {
        bnam.data = index.to_le_bytes().to_vec();
    }
    Outcome::KEEP
}

/// `FLLD` (light layer) has no FO4 analogue; an empty `MODT` is removed (the MODT phase rebuilds it).
pub fn model_lightlayer_to_modt(_: &World, c: &mut Cand) -> Outcome {
    if !c.rec.subs.iter().any(|s| matches!(&s.sig, b"FLLD" | b"MODT")) {
        return Outcome::KEEP;
    }
    edit(c, |entries| {
        entries.retain(|e| match &e.sig {
            b"FLLD" => false,
            b"MODT" => !matches!(e.v(), V::None) && e.raw().is_none_or(|b| !b.is_empty()),
            _ => true,
        })
    });
    Outcome::KEEP
}

/// Post: CELL Starfield-only header flags, a non-FO4 `XCLL`, null cell references.
pub fn sanitize_cell_metadata(_: &World, c: &mut Cand) -> Outcome {
    if c.rec.sig != *b"CELL" {
        return Outcome::KEEP;
    }
    c.rec.flags &= !CELL_STARFIELD_ONLY_HEADER_FLAGS;
    edit(c, |entries| {
        entries.retain(|e| match &e.sig {
            b"XCLL" => match e.v() {
                V::Bytes(b) => b.len() == FO4_CELL_XCLL_SIZE,
                V::None => false,
                _ => true,
            },
            b"XCIM" | b"XLCN" | b"XCAS" | b"XCMO" | b"XCCM" => !is_null_cell_reference(e),
            _ => true,
        })
    });
    Outcome::KEEP
}

fn is_null_cell_reference(e: &Entry) -> bool {
    match e.v() {
        V::None => true,
        V::Fk(k) => k.local == 0,
        V::Bytes(b) => b.len() == 4 && b.iter().all(|x| *x == 0),
        _ => false,
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use conv_rules_fo76::translate::fields::{put, take};
    use conv_translate::rec::TRec;
    use conv_translate::site::{FormKey, SiteKind};

    pub(crate) fn cand(sig: &[u8; 4], entries: Vec<Entry>) -> Cand {
        let rec = TRec { sig: *sig, key: FormKey { plugin: 0, local: 0x800 }, flags: 0, version_control: 0, form_version: 0, version2: 0, subs: Vec::new(), sites: Vec::new(), warnings: Vec::new() };
        let mut c = Cand::new(rec.key, rec, Vec::new());
        put(&mut c, entries);
        c
    }

    #[test]
    fn struct_formids_and_scol_parts_become_sites() {
        let w = crate::translate::tests::world();
        let alla = [0xBAu8, 0xFE, 0x17, 0, 96, 0, 0, 0, 0, 0, 0, 0, 3, 0, 0, 0];
        let mut c = cand(b"QUST", vec![Entry::bytes(b"ALLA", &alla), Entry::bytes(b"CTDA", &[0; 32])]);
        struct_formid_sites(&w, &mut c);
        let e = take(&mut c);
        let codec = w.target_defs.rec(b"QUST").and_then(|r| r.first(b"ALLA").map(|i| r.def(i).codec().unwrap_or_default().to_string()));
        assert_eq!(codec.as_deref(), Some("array_struct:I,i"), "the FO4 ALLA layout this test assumes");
        assert_eq!((e[0].kind, e[0].sites.clone()), (Kind::Fitted, vec![(0, SiteKind::FormRef(w.source_key(0x17_FEBA).unwrap()))]), "the null second keyword stays null");
        assert!(e[1].kind.is_bytes(), "conditions are lower_conditions'");
        {
            let w = crate::translate::tests::world();
            // DONOTUSE_SWAPPED_OpmExtPodSmFrontWin01SC01's second part, 029A13, with Starfield's flag bytes.
            let mut c = cand(b"SCOL", vec![Entry::bytes(b"ONAM", &[0x13, 0x9A, 0x02, 0, 0, 0, 0, 0]), Entry::bytes(b"DATA", &[0; 28])]);
            struct_formid_sites(&w, &mut c);
            let e = take(&mut c);
            assert_eq!((e[0].kind, e[0].data.len()), (Kind::FormId, 4));
            assert_eq!(e[0].sites, vec![(0, SiteKind::FormRef(w.source_key(0x02_9A13).unwrap()))], "the mapper sees the part");
            assert!(e[1].kind.is_bytes(), "placements are untouched");
        }
    }

    /// PlayerActivateMinibotTextOverride's EPFD (string 327A4), beside a float parameter of the same width.
    #[test]
    fn string_overrides_take_their_source_text() {
        let mut w = crate::translate::tests::world();
        w.source_localized = true;
        w.source_strings.insert(0x3_27A4, "Repair".into());
        let mut c = cand(b"PERK", vec![Entry::bytes(b"EPFT", &[7]), Entry::uint(b"EPFD", 0x3_27A4), Entry::bytes(b"EPFT", &[1]), Entry::bytes(b"EPFD", &[0, 0, 0x80, 0x3F])]);
        perk_text_string(&w, &mut c);
        let e = take(&mut c);
        assert_eq!((e[1].sites.clone(), e[1].data.clone()), (vec![(0, SiteKind::LStr(LStr::Text("Repair".into())))], vec![0; 4]));
        assert_eq!((e[3].sites.len(), e[3].data.clone()), (0, vec![0, 0, 0x80, 0x3F]), "a float stays a float");
        {
            let mut w = crate::translate::tests::world();
            w.source_localized = true;
            w.source_strings.insert(0x3_386B, "Failed".into());
            let mut c = cand(b"GMST", vec![Entry::str(b"EDID", "sSocialSpellFailureMsg"), Entry::uint(b"DATA", 0x3_386B)]);
            gmst_string(&w, &mut c);
            assert_eq!(take(&mut c)[1].sites, vec![(0, SiteKind::LStr(LStr::Text("Failed".into())))]);
            let mut c = cand(b"GMST", vec![Entry::str(b"EDID", "iMax"), Entry::uint(b"DATA", 7)]);
            gmst_string(&w, &mut c);
            assert!(take(&mut c)[1].sites.is_empty(), "a number stays a number");
        }
    }

    #[test]
    fn starfield_enum_numbering_becomes_fo4s() {
        let w = crate::translate::tests::world();
        let mut data = vec![0u8; 24];
        data[16..20].copy_from_slice(&3u32.to_le_bytes());
        let mut c = cand(b"IPCT", vec![Entry::bytes(b"DATA", &data)]);
        fo4_enum_values(&w, &mut c);
        assert_eq!(take(&mut c)[0].data[16..20], 1u32.to_le_bytes(), "Starfield Normal (3) is FO4 Normal (1)");
        for (sf, fo4) in [(0x32u32, 0x2Du32), (0x22, 0x1D), (0x30, 0x2B), (0x24, 0)] {
            let mut c = cand(b"INNR", vec![Entry::bytes(b"UNAM", &sf.to_le_bytes())]);
            fo4_enum_values(&w, &mut c);
            assert_eq!(take(&mut c)[0].data, fo4.to_le_bytes(), "{sf:#x}");
        }
        let mut pldt = 16u32.to_le_bytes().to_vec();
        pldt.extend(0x1234u32.to_le_bytes());
        pldt.extend(256i32.to_le_bytes());
        let mut c = cand(b"PACK", vec![Entry::bytes(b"PLDT", &pldt)]);
        fo4_enum_values(&w, &mut c);
        let out = take(&mut c);
        assert_eq!(out[0].data[..8], [12, 0, 0, 0, 0, 0, 0, 0], "Near self, no location value");
        assert_eq!(out[0].data[8..], 256i32.to_le_bytes(), "the radius stays");
    }

    #[test]
    fn header_flags_outside_the_table_take_the_fo4_schema_mask() {
        let w = crate::translate::tests::world();
        let flags = |sig: &[u8; 4], flags: u32| {
            let mut c = cand(sig, vec![]);
            c.rec.flags = flags;
            sanitize_record_header_flags(&w, &mut c);
            c.rec.flags
        };
        assert_eq!(flags(b"NPC_", 1 << 22 | 1 << 29 | 1 << 18), 1 << 29 | 1 << 18, "Starfield bit 22 goes, Bleedout Override and Compressed stay");
        assert_eq!(flags(b"TRNS", 1 << 17 | 1 << 16), 1 << 16);
        assert_eq!(flags(b"LCTN", 1 << 20), 0);
        assert_eq!(flags(b"REFR", 1 << 22), 1 << 22, "a permissive record keeps every bit");
    }

    #[test]
    fn lock_data_clears_starfield_flags_and_types_the_key() {
        let w = crate::translate::tests::world();
        let mut xloc = vec![0u8; 16];
        xloc[0] = 255;
        xloc[4..8].copy_from_slice(&0x19_D9C8u32.to_le_bytes());
        xloc[8] = 0x05;
        let mut c = cand(b"REFR", vec![Entry::bytes(b"XLOC", &xloc)]);
        fo4_lock_data(&w, &mut c);
        let e = take(&mut c);
        assert_eq!((e[0].kind, e[0].data[8], e[0].data[0]), (Kind::Fitted, 0x04, 255));
        assert_eq!(e[0].sites, vec![(4, SiteKind::FormRef(w.source_key(0x19_D9C8).unwrap()))], "the key resolves through the mapper");

        let mut c = cand(b"REFR", vec![Entry::bytes(b"XLOC", &[0; 16])]);
        fo4_lock_data(&w, &mut c);
        assert!(take(&mut c)[0].sites.is_empty(), "no key, no site");
    }

    fn floats(values: &[f32]) -> Vec<u8> {
        values.iter().flat_map(|v| v.to_le_bytes()).collect()
    }

    #[test]
    fn collision_layers_move_and_metre_fields_scale_once() {
        let w = crate::translate::tests::world();
        for (name, source, target) in [("L_VOLUME", 37u32, 62u32), ("L_SHIELD", 43, 63), ("L_VEHICLECHASSIS", 60, 60)] {
            let mut c = cand(b"COLL", vec![Entry::bytes(b"EDID", format!("{name} ").as_bytes()), Entry::bytes(b"BNAM", &source.to_le_bytes())]);
            move_reused_collision_layers(&w, &mut c);
            assert_eq!(c.rec.subs[1].data, target.to_le_bytes(), "{name}");
        }
        {
            let w = crate::translate::tests::world();
            let mut c = cand(b"STAT", vec![Entry::bytes(b"OBND", &floats(&[-0.5, -0.25, 0.0, 0.81884766, 0.25, 2.4003906]))]);
            objectbounds_float_to_int(&w, &mut c);
            let b = &c.rec.subs[0].data;
            let i: Vec<i16> = b.chunks_exact(2).map(|x| i16::from_le_bytes([x[0], x[1]])).collect();
            assert_eq!(i, vec![-35, -17, 0, 57, 17, 168]);
            objectbounds_float_to_int(&w, &mut c);
            assert_eq!(c.rec.subs[0].data.len(), 12, "a 12-byte OBND is left alone");
        }
        {
            let w = crate::translate::tests::world();
            let mut xtel = 0x14u32.to_le_bytes().to_vec();
            xtel.extend(floats(&[1.0, 2.0, 3.0, 0.5, 0.5, 0.5]));
            xtel.extend([0u8; 8]);
            let mut c = cand(b"REFR", vec![Entry::bytes(b"DATA", &floats(&[1.0, 2.0, 3.0, 0.1, 0.2, 0.3])), Entry::bytes(b"XTEL", &xtel), Entry { sig: *b"XRDS", data: 2.0f32.to_le_bytes().to_vec(), kind: Kind::Float, sites: vec![] }, Entry { sig: *b"XSCL", data: 2.0f32.to_le_bytes().to_vec(), kind: Kind::Float, sites: vec![] }, Entry::bytes(b"XPRM", &[floats(&[1.0, 2.0, 3.0, 0.5, 0.5, 0.5, 0.0]), 7u32.to_le_bytes().to_vec()].concat())]);
            refr_position_meters_to_units(&w, &mut c);
            let f = |j: usize, k: usize| f32::from_le_bytes(c.rec.subs[j].data[k * 4..k * 4 + 4].try_into().unwrap());
            assert_eq!((f(0, 0), f(0, 3)), (STARFIELD_METERS_TO_FO4_UNITS, 0.1));
            assert_eq!((u32_at0(&c.rec.subs[1].data), f(1, 1), f(1, 4)), (0x14, 1.0 * STARFIELD_METERS_TO_FO4_UNITS, 0.5));
            assert_eq!((f(2, 0), f(3, 0)), (2.0 * STARFIELD_METERS_TO_FO4_UNITS, 2.0));
            assert_eq!((f(4, 2), f(4, 3), u32_at0(&c.rec.subs[4].data[28..])), (3.0 * STARFIELD_METERS_TO_FO4_UNITS, 0.5, 1));
        }
    }

    fn u32_at0(b: &[u8]) -> u32 {
        u32::from_le_bytes(b[..4].try_into().unwrap())
    }

    fn ids(keys: &[FormKey]) -> Entry {
        let mut e = Entry { sig: *b"KWDA", data: Vec::new(), kind: Kind::FormIds, sites: Vec::new() };
        for k in keys {
            e.sites.push((e.data.len() as u32, SiteKind::FormRef(*k)));
            e.data.extend(k.local.to_le_bytes());
        }
        e
    }

    #[test]
    fn keyword_components_are_hoisted_and_other_components_dropped() {
        let w = crate::translate::tests::world();
        let (a, b, k) = (FormKey { plugin: 0, local: 0xA }, FormKey { plugin: 0, local: 0xB }, FormKey { plugin: 0, local: 0xC });
        let comp = |name: &str, body: Vec<Entry>| {
            let mut v = vec![Entry::str(b"BFCB", name)];
            v.extend(body);
            v.push(Entry::bytes(b"BFCE", &[]));
            v
        };
        let mut entries = vec![Entry::bytes(b"OBND", &[0; 12]), Entry::uint(b"KSIZ", 1), ids(&[k])];
        entries.extend(comp("BGSKeywordForm_Component", vec![Entry::uint(b"KSIZ", 2), ids(&[a, b])]));
        entries.extend(comp("BGSModelForm_Component", vec![Entry::str(b"MODL", "x.nif")]));
        let mut c = cand(b"DOOR", entries);
        strip_components_extract_keywords(&w, &mut c);
        let e = take(&mut c);
        assert_eq!(e.iter().map(|e| e.sig).collect::<Vec<_>>(), vec![*b"OBND", *b"KSIZ", *b"KWDA"]);
        assert_eq!(e[1].u32(), Some(3));
        assert_eq!(e[2].sites.iter().map(|(o, _)| *o).collect::<Vec<_>>(), vec![0, 4, 8]);

        let mut entries = vec![Entry::bytes(b"OBND", &[0; 12])];
        entries.extend(comp("BGSKeywordForm_Component", vec![Entry::uint(b"KSIZ", 2), ids(&[a, b])]));
        let mut c = cand(b"STAT", entries);
        strip_components_extract_keywords(&w, &mut c);
        let e = take(&mut c);
        assert_eq!(e.iter().map(|e| e.sig).collect::<Vec<_>>(), vec![*b"OBND", *b"KSIZ", *b"KWDA"]);
        assert_eq!((e[1].u32(), e[2].data.len()), (Some(2), 8));
    }

    #[test]
    fn furniture_markers_drop_early_snam_and_project_rows() {
        let w = crate::translate::tests::world();
        let row: Vec<u8> = [-0.35f32, 0.0, 0.6, 3.0].iter().flat_map(|f| f.to_le_bytes()).chain(0x0000_0019u32.to_le_bytes()).chain(20..28).collect();
        let mut c = cand(b"FURN", vec![Entry::bytes(b"SNAM", &[1, 2, 3, 4]), Entry::bytes(b"XMRK", b"m.nif\0"), Entry::bytes(b"SNAM", &[row.clone(), row].concat()), Entry::bytes(b"SNAM", &[0; 5])]);
        normalize_furniture_marker_parameters(&w, &mut c);
        assert_eq!(c.rec.subs.iter().map(|s| (s.sig, s.data.len())).collect::<Vec<_>>(), vec![(*b"XMRK", 6), (*b"SNAM", 48)]);
        let snam = &c.rec.subs[1].data;
        let f = |at: usize| f32::from_le_bytes(snam[at..at + 4].try_into().unwrap());
        assert_eq!((f(24), f(28), f(32), f(36)), (-0.35 * STARFIELD_METERS_TO_FO4_UNITS, 0.0, 0.6 * STARFIELD_METERS_TO_FO4_UNITS, 3.0), "offsets in units, rotation kept");
        assert_eq!(&snam[44..48], &[20, 21, 22, 23]);
        let keyword_sites: Vec<u32> = c.rec.sites.iter().filter(|s| s.sub == 1 && matches!(s.kind, SiteKind::FormRef(k) if k.local == 0x19)).map(|s| s.off).collect();
        assert_eq!(keyword_sites, [16, 40], "each row's marker keyword resolves through a site");
    }

    #[test]
    fn vmad_is_kept_with_every_script_name_namespaced() {
        use conv_codecs::vmad::{Fragments, Object, Property, QuestAlias, QuestFragment, QuestFragments, Script, Tail, Value, Vmad};
        use conv_codecs::{Codec, Game};
        let script = |name: &str, properties| Script { name: name.as_bytes().to_vec(), flags: 0, properties };
        let fragment_script = "Fragments:Quests:QF_MQ101_00012345";
        let vmad = Vmad {
            game: Game::Starfield,
            version: 6,
            object_format: 2,
            scripts: vec![script(
                "MQ101Script",
                vec![Property { name: b"Target".to_vec(), flags: 1, value: Value::Object(Object { form_id: 0x0012_3456, alias: -1, unused: 0 }) }],
            )],
            tail: Tail::Fragments(Fragments::Quest(QuestFragments {
                version: 3,
                script: script(fragment_script, vec![]),
                fragments: vec![QuestFragment {
                    stage: 10,
                    unknown: 0,
                    stage_index: 0,
                    unknown1: 1,
                    script_name: fragment_script.as_bytes().to_vec(),
                    fragment_name: b"Fragment_Stage_0010_Item_00".to_vec(),
                }],
                aliases: vec![QuestAlias {
                    object: Object { form_id: 0, alias: 3, unused: 0 },
                    version: 6,
                    object_format: 2,
                    scripts: vec![script("DefaultAliasOnDeath", vec![])],
                }],
            })),
        };
        let w = crate::translate::tests::world();
        let mut c = cand(b"QUST", vec![Entry::bytes(b"EDID", b"MQ101\0"), Entry::bytes(b"VMAD", &vmad.encode())]);
        namespace_vmad_scripts(&w, &mut c);
        let out = Vmad::parse(&c.rec.subs[1].data, (Game::Fo4, *b"QUST")).unwrap();
        let Tail::Fragments(Fragments::Quest(quest)) = &out.tail else { panic!("fragments lost") };
        assert_eq!(out.scripts[0].name, b"Starfield:MQ101Script");
        assert_eq!(out.scripts[0].properties, vmad.scripts[0].properties, "properties (and their FormIDs) are the mapper's");
        assert_eq!(quest.script.name, b"Starfield:Fragments:Quests:QF_MQ101_00012345");
        assert_eq!(quest.fragments[0].script_name, b"Starfield:Fragments:Quests:QF_MQ101_00012345");
        assert_eq!(quest.fragments[0].fragment_name, b"Fragment_Stage_0010_Item_00");
        assert_eq!(quest.aliases[0].scripts[0].name, b"Starfield:DefaultAliasOnDeath");

        let mut c = cand(b"ACTI", vec![Entry::bytes(b"VMAD", &[6, 0, 2, 0, 1, 0, 0xFF])]);
        let outcome = namespace_vmad_scripts(&w, &mut c);
        assert!(c.rec.subs.is_empty(), "an unreadable VMAD is dropped");
        assert_eq!(outcome.warnings.len(), 1);
    }

    #[test]
    fn flag_masks_and_furniture_bench_type() {
        let w = crate::translate::tests::world();
        let mut c = cand(b"FURN", vec![Entry { sig: *b"FNAM", data: vec![0xFF, 0xFF], kind: Kind::Uint(2), sites: vec![] }, Entry::bytes(b"WBDT", &[12, 3])]);
        c.rec.flags = 0xFFFF_FFFF;
        sanitize_record_header_flags(&w, &mut c);
        sanitize_scalar_flags(&w, &mut c);
        assert_eq!(c.rec.flags, 0x3281_B0B4);
        assert_eq!((c.rec.subs[0].data.clone(), c.kinds[0]), (vec![3, 0], Kind::Bytes));
        assert_eq!(c.rec.subs[1].data, vec![0, 3]);
        let mut c = cand(b"ACTI", vec![Entry { sig: *b"FNAM", data: vec![0xFF, 0xFF], kind: Kind::Uint(2), sites: vec![] }]);
        sanitize_scalar_flags(&w, &mut c);
        assert_eq!(c.rec.subs[0].data, vec![0x1F, 0]);
    }

    #[test]
    fn cell_metadata_drops_null_refs_and_bad_lighting() {
        let w = crate::translate::tests::world();
        let mut c = cand(b"CELL", vec![Entry::bytes(b"XCLL", &[0; 92]), Entry::none(b"XLCN"), Entry::bytes(b"XCIM", &[0; 4]), Entry::fk(b"XCAS", FormKey { plugin: 0, local: 5 })]);
        c.rec.flags = 0x0040_0004 | 0x1;
        sanitize_cell_metadata(&w, &mut c);
        assert_eq!(c.rec.flags, 1);
        assert_eq!(c.rec.subs.iter().map(|s| s.sig).collect::<Vec<_>>(), vec![*b"XCAS"]);
    }
}

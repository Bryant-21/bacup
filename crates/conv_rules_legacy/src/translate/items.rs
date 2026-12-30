//! Lane A's per-record lowerings. Values are read from raw records, so only byte paths and the hand-decoded `LVLO` / IMAD
//! `DNAM` structs apply.

use conv_core::error::ConversionError;
use conv_translate::default::hand::{self, Leaf, Shape};
use conv_translate::default::relayout::Relayout;
use conv_translate::default::Kind;
use conv_translate::driver::Cand;
use conv_translate::site::FormKey;
use conv_translate::slots::Hand;
use conv_translate::world::{Outcome, Warning, World};

use super::fields::{edit, view, Entry, V};
use super::lane_a::{key, raw_key, FO4_MASTER};
use super::Family;

fn u32_at(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}

fn f32_at(b: &[u8], o: usize) -> f32 {
    f32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}

fn is_str(e: &Entry) -> bool {
    matches!(e.v(), V::Str(_))
}

fn placeholder(k: FormKey) -> [u8; 4] {
    (k.local & 0x00FF_FFFF).to_le_bytes()
}

const LVLC_FIELDS: &[[u8; 4]] = &[*b"EDID", *b"OBND", *b"LVLD", *b"LVLF", *b"LVLG", *b"LVLO", *b"COED"];

fn representable_lvlc_entry(e: &Entry) -> bool {
    match e.kind {
        k if k.is_bytes() => e.data.len() == 12,
        Kind::Hand(Hand::LvlcLvlo) => !e.sites.is_empty(),
        _ => false,
    }
}

/// LVLC → LVLN: entries keep their layout (the legacy padding byte is not a chance roll), `LLCT` before the first entry.
/// Unrepresentable lists fail the `pre` body.
pub fn lower_legacy_lvlc_to_lvln(_: &World, c: &mut Cand) -> Result<Outcome, ConversionError> {
    if c.rec.sig != *b"LVLC" {
        return Ok(Outcome::KEEP);
    }
    edit(c, |entries| {
        let mut reasons = Vec::new();
        if entries.iter().any(|e| !LVLC_FIELDS.contains(&e.sig)) {
            reasons.push("legacy_lvlc_field_not_representable_in_fo4_lvln");
        }
        let count = entries.iter().filter(|e| e.is(b"LVLO")).count();
        if count == 0 {
            reasons.push("legacy_lvlc_has_no_entries");
        }
        if count > usize::from(u8::MAX) {
            reasons.push("legacy_lvlc_entry_count_exceeds_fo4_llct");
        }
        if entries.iter().filter(|e| e.is(b"LVLO")).any(|e| !representable_lvlc_entry(e)) {
            reasons.push("legacy_lvlc_entry_layout_unrepresentable");
        }
        reasons.sort();
        reasons.dedup();
        if !reasons.is_empty() {
            return Err(ConversionError::Unsupported(reasons.join(",")));
        }
        for e in entries.iter_mut().filter(|e| e.is(b"LVLO")) {
            e.data[10] = 0;
            if e.kind == Kind::Hand(Hand::LvlcLvlo) {
                e.kind = Kind::Hand(Hand::LvlnLvlo);
            }
        }
        let at = entries.iter().position(|e| e.is(b"LVLO")).expect("a classified LVLC has an entry");
        entries.insert(at, Entry::uint(b"LLCT", count as u32));
        Ok(())
    })?;
    c.rec.sig = *b"LVLN";
    Ok(Outcome::KEEP)
}

const AMMO_PRESERVED: &[[u8; 4]] = &[*b"EDID", *b"OBND", *b"FULL", *b"MODL", *b"DEST", *b"DSTD", *b"DMDL", *b"DSTF", *b"YNAM", *b"ZNAM", *b"ONAM"];
const AMMO_NON_RUNTIME: &[[u8; 4]] = &[*b"MODB", *b"MODT", *b"MODS", *b"MODD", *b"ICON", *b"MICO", *b"DMDT", *b"QNAM"];

struct Dat2 {
    projectile: Option<FormKey>,
    weight: f32,
}

fn raw_dat2(b: &[u8]) -> Option<(u32, u32, f32, u32, f32)> {
    if !matches!(b.len(), 12 | 20) {
        return None;
    }
    let (consumed, percentage) = if b.len() == 20 { (u32_at(b, 12), f32_at(b, 16)) } else { (0, 0.0) };
    Some((u32_at(b, 0), u32_at(b, 4), f32_at(b, 8), consumed, percentage))
}

fn decoded_dat2(world: &World, entries: &[Entry]) -> Option<Dat2> {
    let mut all = entries.iter().filter(|e| e.is(b"DAT2"));
    let e = all.next()?;
    if all.next().is_some() {
        return None;
    }
    let (_, projectile, weight, consumed, _) = raw_dat2(e.raw()?)?;
    let typed = |raw: u32| if raw == 0 { Some(None) } else { raw_key(world, raw).map(Some) };
    let projectile = typed(projectile)?;
    typed(consumed)?;
    Some(Dat2 { projectile, weight })
}

fn source_dat2(e: &Entry, decoded: Option<&Dat2>) -> Option<Dat2> {
    if let Some(d) = decoded {
        return Some(Dat2 { projectile: d.projectile, weight: d.weight });
    }
    let (_, projectile, weight, consumed, _) = raw_dat2(e.raw()?)?;
    (projectile == 0 && consumed == 0).then_some(Dat2 { projectile: None, weight })
}

fn source_ammo_data(e: &Entry) -> Option<(u8, u32)> {
    let b = e.raw().filter(|b| b.len() == 13)?;
    if b[5..8].iter().any(|&x| x != 0) {
        return None;
    }
    Some((b[4], u32::try_from(u32_at(b, 8) as i32).ok()?))
}

/// AMMO → FO4 `DATA` (value, weight) + `DNAM` (projectile, flags); unsupported sources take the fallback projection.
pub fn lower_legacy_ammo(world: &World, c: &mut Cand, family: Family) -> Outcome {
    if c.rec.sig != *b"AMMO" {
        return Outcome::KEEP;
    }
    let fnv = family == Family::Fnv;
    edit(c, |entries| {
        let decoded = if fnv { decoded_dat2(world, entries) } else { None };
        let exact = |sig: &[u8; 4]| -> Result<Option<&Entry>, ()> {
            let mut all = entries.iter().filter(|e| e.is(sig));
            let first = all.next();
            if all.next().is_some() { Err(()) } else { Ok(first) }
        };
        let mut ok = entries.iter().all(|e| AMMO_PRESERVED.contains(&e.sig) || AMMO_NON_RUNTIME.contains(&e.sig) || matches!(&e.sig, b"RCIL" | b"DATA" | b"DAT2" | b"SCRI"));
        let data = exact(b"DATA").ok().flatten().and_then(source_ammo_data);
        ok &= data.is_some();
        let dat2 = if fnv {
            let d = exact(b"DAT2").ok().flatten().and_then(|e| source_dat2(e, decoded.as_ref()));
            ok &= d.is_some();
            d
        } else {
            ok &= !entries.iter().any(|e| e.is(b"DAT2"));
            None
        };
        let weight = dat2.as_ref().map_or(if fnv { f32::NAN } else { 0.0 }, |d| d.weight);
        ok &= weight.is_finite() && weight >= 0.0;
        let (flags, value, weight, projectile) = if ok {
            let (flags, value) = data.unwrap();
            (flags, value, weight, dat2.and_then(|d| d.projectile))
        } else {
            let (flags, value) = exact(b"DATA").ok().flatten().map_or(Some((0, 0)), source_ammo_data).unwrap_or((0, 0));
            let (weight, projectile) = if fnv {
                exact(b"DAT2").ok().flatten().and_then(|e| source_dat2(e, decoded.as_ref())).map_or((0.0, None), |d| (if d.weight.is_finite() && d.weight >= 0.0 { d.weight } else { 0.0 }, d.projectile))
            } else {
                (0.0, None)
            };
            (flags, value, weight, projectile)
        };
        entries.retain(|e| AMMO_PRESERVED.contains(&e.sig));
        let mut data = value.to_le_bytes().to_vec();
        data.extend_from_slice(&weight.to_le_bytes());
        entries.push(Entry::fitted(b"DATA", data, &[]));
        let mut dnam = projectile.map_or([0; 4], placeholder).to_vec();
        dnam.extend_from_slice(&[flags & 0x03, 0, 0, 0]);
        dnam.extend_from_slice(&0f32.to_le_bytes());
        dnam.extend_from_slice(&0u32.to_le_bytes());
        let refs: Vec<(u32, FormKey)> = projectile.map(|p| (0, p)).into_iter().collect();
        entries.push(Entry::fitted(b"DNAM", dnam, &refs));
    });
    Outcome::KEEP
}

/// LVLI `LVLO` rows become FO4 rows (the item a FormRef; both legacy padding pairs zero). A row that does not parse or resolve
/// fails the `pre` body.
pub fn decode_legacy_leveled_item_entries(world: &World, c: &mut Cand) -> Result<Outcome, ConversionError> {
    if c.rec.sig != *b"LVLI" {
        return Ok(Outcome::KEEP);
    }
    edit(c, |entries| {
        for e in entries.iter_mut().filter(|e| e.is(b"LVLO")) {
            let Some(b) = e.raw() else { continue };
            if b.len() != 12 || u32_at(b, 4) & 0x00FF_FFFF == 0 {
                return Err(ConversionError::InvalidData("legacy_leveled_item_invalid_lvlo".to_string()));
            }
            let raw = u32_at(b, 4);
            let item = raw_key(world, raw).ok_or_else(|| ConversionError::InvalidData(format!("legacy_leveled_item_unresolved_entry_formid_{raw:08x}")))?;
            let mut data = vec![b[0], b[1], 0, 0];
            data.extend_from_slice(&placeholder(item));
            data.extend_from_slice(&[b[8], b[9], 0, 0]);
            *e = Entry::fitted(b"LVLO", data, &[(4, item)]);
        }
        Ok(())
    })?;
    Ok(Outcome::KEEP)
}

fn combat_style_ready(entries: &[Entry]) -> bool {
    let (mut edid, mut cstd, mut csad, mut cssd) = (0, 0, 0, 0);
    let mut reasons = false;
    for e in entries {
        let len_ok = |n: usize| match e.v() {
            V::Bytes(b) => b.len() == n,
            V::Struct => true,
            _ => false,
        };
        match &e.sig {
            b"EDID" if is_str(e) => edid += 1,
            b"CSTD" => {
                cstd += 1;
                reasons |= !len_ok(92);
            }
            b"CSAD" => {
                csad += 1;
                reasons |= !len_ok(84);
            }
            b"CSSD" => {
                cssd += 1;
                reasons |= !len_ok(64);
            }
            _ => reasons = true,
        }
    }
    !reasons && edid == 1 && cstd == 1 && csad == 1 && cssd == 1
}

fn floats(sig: &[u8; 4], values: &[f32]) -> Entry {
    Entry::bytes(sig, &values.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<_>>())
}

pub fn lower_legacy_combat_style(world: &World, c: &mut Cand) -> Outcome {
    if c.rec.sig != *b"CSTY" {
        return Outcome::KEEP;
    }
    edit(c, |entries| {
        if !(if world.config.source_game == "oblivion" { super::oblivion::creatures::combat_style_ready(entries) } else { combat_style_ready(entries) }) {
            return;
        }
        let edid = entries.iter().find(|e| e.is(b"EDID")).cloned();
        let mut cscr: Vec<u8> = [0.2_f32, 0.2, 0.2, 0.2, 0.0, 0.0, 0.0, 0.0, 0.0].iter().flat_map(|v| v.to_le_bytes()).collect();
        cscr.extend_from_slice(&0u32.to_le_bytes());
        cscr.extend_from_slice(&0.5_f32.to_le_bytes());
        *entries = edid.into_iter().collect();
        entries.extend([
            floats(b"CSGD", &[0.5, 0.5, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 0.8, 0.2, 0.2]),
            floats(b"CSME", &[1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 0.1, 1.0, 1.0]),
            floats(b"CSRA", &[0.75]),
            Entry::bytes(b"CSCR", &cscr),
            floats(b"CSLR", &[0.5, 0.5, 0.5, 0.0, 0.0]),
            floats(b"CSCV", &[0.5]),
            floats(b"CSFL", &[0.5, 1.0, 0.5, 0.5, 0.5, 0.5, 0.5, 0.75]),
            Entry::uint(b"DATA", 0),
        ]);
    });
    Outcome::KEEP
}

/// BPTD `BPND` rows still at the legacy 84 bytes: IK and absolute-hit-chance flags and the unknown trailing bytes
/// cleared, then relaid to FO4's 101 bytes.
pub fn lower_legacy_body_part_data(relayout: Option<&Relayout>, c: &mut Cand) -> Outcome {
    if c.rec.sig != *b"BPTD" {
        return Outcome::KEEP;
    }
    let Some(relayout) = relayout else { return Outcome::KEEP };
    edit(c, |entries| {
        for e in entries.iter_mut().filter(|e| e.is(b"BPND")) {
            let Some(b) = e.raw().filter(|b| b.len() == 84) else { continue };
            let mut source = b.to_vec();
            source[4] &= !(0x36 | 0x40);
            source[78] = 0;
            source[79] = 0;
            let Some(lowered) = relayout.apply("BPTD", "BPND", &source, 15) else { return };
            *e = Entry::bytes(b"BPND", &lowered);
        }
    });
    Outcome::KEEP
}

fn decode_debris_data(b: &[u8]) -> Option<(u8, &str, bool)> {
    if b.len() < 3 || b[0] > 100 {
        return None;
    }
    let terminator = b[1..].iter().position(|&x| x == 0)? + 1;
    if terminator + 2 != b.len() || !matches!(b[terminator + 1], 0 | 1) {
        return None;
    }
    let path = std::str::from_utf8(&b[1..terminator]).ok()?;
    let normalized = path.replace('/', "\\");
    if path.is_empty() || path.contains(':') || normalized.starts_with('\\') || !normalized.to_ascii_lowercase().ends_with(".nif") {
        return None;
    }
    Some((b[0], path, b[terminator + 1] != 0))
}

pub fn lower_legacy_debris(world: &World, c: &mut Cand, family: Family) -> Result<Outcome, ConversionError> {
    if c.rec.sig != *b"DEBR" {
        return Ok(Outcome::KEEP);
    }
    let identity = format!("{}|{}|{:06x}", family.game(), world.names.name(c.rec.key.plugin).to_ascii_lowercase(), c.rec.key.local);
    let namespace = format!("b21_fnvfo3_debr_{}", &blake3::hash(identity.as_bytes()).to_hex().as_str()[..16]);
    edit(c, |entries| {
        for e in entries.iter_mut().filter(|e| e.is(b"DATA")) {
            let Some((pct, path, collision)) = e.raw().and_then(decode_debris_data) else { continue };
            let target = format!("{namespace}\\{}", path.trim().replace('/', "\\"));
            // The engine draws a piece without collision ten times larger. Two gore pieces miss the flag though their models have it.
            let collision = collision || target.to_ascii_lowercase().contains("\\gore\\");
            let data: Vec<u8> = std::iter::once(pct).chain(target.bytes()).chain([0, u8::from(collision)]).collect();
            *e = Entry::bytes(b"DATA", &data);
        }
        entries.retain(|e| !e.is(b"MODT"));
    });
    Ok(Outcome::KEEP)
}

/// EXPL `DATA` 52 → 84 bytes (FO4 field order); model info goes.
pub fn lower_legacy_explosion(_: &World, c: &mut Cand) -> Outcome {
    if c.rec.sig != *b"EXPL" {
        return Outcome::KEEP;
    }
    edit(c, |entries| {
        for e in entries.iter_mut().filter(|e| e.is(b"DATA")) {
            let Some(s) = e.raw().filter(|b| b.len() == 52) else { continue };
            let mut t = vec![0u8; 84];
            for (to, from) in [(0, 12), (4, 16), (8, 32), (12, 28), (24, 0), (28, 4), (36, 8), (40, 24), (48, 20), (52, 48)] {
                t[to..to + 4].copy_from_slice(&s[from..from + 4]);
            }
            *e = Entry::bytes(b"DATA", &t);
        }
        entries.retain(|e| !e.is(b"MODT"));
    });
    Outcome::KEEP
}

fn valid_xnam(b: &[u8]) -> bool {
    b.len() == 12 && u32_at(b, 0) & 0x00FF_FFFF != 0 && u32_at(b, 8) <= 3
}

fn faction_ready(entries: &[Entry]) -> bool {
    let (mut edid, mut data) = (0, 0);
    let mut reasons = false;
    for e in entries {
        match &e.sig {
            b"EDID" if is_str(e) => edid += 1,
            b"FULL" | b"MNAM" | b"FNAM" if is_str(e) => {}
            b"XNAM" if e.raw().is_some_and(valid_xnam) => {}
            b"DATA" => {
                data += 1;
                reasons |= !e.raw().is_some_and(|b| matches!(b.len(), 1 | 4));
            }
            b"RNAM" => reasons |= !matches!(e.v(), V::Int(v) if v >= 0),
            b"WMI1" if e.fk_key().is_some() => {}
            b"CNAM" if matches!(e.v(), V::Float(_)) => {}
            _ => reasons = true,
        }
    }
    !reasons && edid == 1 && data == 1
}

fn faction_flags(b: &[u8]) -> u32 {
    if !matches!(b.len(), 1 | 4) {
        return 0;
    }
    let (f1, f2) = (b[0], b.get(1).copied().unwrap_or(0));
    u32::from(f1 & 0x01) | (if f1 & 0x04 != 0 { 0x0002 } else { 0 }) | (if f2 & 0x01 != 0 { 0x0040 } else { 0 })
}

/// FACT flags → FO4 (Hidden From PC, the FO4 CK's bit 0 too; special combat; track crime), rank to unsigned, `XNAM`
/// relations typed; reputation and crime multiplier go.
pub fn lower_legacy_faction(world: &World, c: &mut Cand) -> Result<Outcome, ConversionError> {
    if c.rec.sig != *b"FACT" {
        return Ok(Outcome::KEEP);
    }
    edit(c, |entries| {
        if !faction_ready(entries) {
            return Ok::<(), ConversionError>(());
        }
        for e in entries.iter_mut() {
            match &e.sig {
                b"DATA" => {
                    if let Some(b) = e.raw() {
                        *e = Entry::uint(b"DATA", faction_flags(b));
                    }
                }
                b"RNAM" => {
                    if let V::Int(rank) = e.v() {
                        *e = Entry::uint(b"RNAM", rank as u32);
                    }
                }
                b"XNAM" => {
                    let Some(b) = e.raw() else { continue };
                    let raw = u32_at(b, 0);
                    let faction = raw_key(world, raw).ok_or_else(|| ConversionError::InvalidData(format!("legacy_faction_unresolved_xnam_formid_{raw:08x}")))?;
                    let mut data = placeholder(faction).to_vec();
                    data.extend_from_slice(&b[4..12]);
                    *e = Entry::fitted(b"XNAM", data, &[(0, faction)]);
                }
                _ => {}
            }
        }
        entries.retain(|e| !matches!(&e.sig, b"WMI1" | b"CNAM"));
        Ok(())
    })?;
    Ok(Outcome::KEEP)
}

/// Legacy ECZN `DATA` (owner, rank, min level, flags, unused) → FO4 (owner, location, rank, min level, flags, max level).
pub fn relayout_legacy_encounter_zone(world: &World, entries: &mut [Entry]) {
    for e in entries.iter_mut().filter(|e| e.is(b"DATA")) {
        let Some(b) = e.raw().filter(|b| b.len() == 8) else { continue };
        let mut data = vec![0u8; 12];
        data[8] = b[4];
        data[9] = b[5];
        data[10] = b[6] & 0x03;
        let owner = raw_key(world, u32_at(b, 0));
        if let Some(owner) = owner {
            data[..4].copy_from_slice(&placeholder(owner));
        }
        *e = Entry::fitted(b"DATA", data, &owner.map(|o| (0, o)).into_iter().collect::<Vec<_>>());
    }
}

const FO4_IMPACT_MATERIALS: [u32; 12] = [0x012F34, 0x012F38, 0x012F46, 0x012F39, 0x0223D1, 0x043DCC, 0x012F3D, 0x022957, 0x012F40, 0x02295C, 0x10D5CC, 0x1C756F];

fn impact_rows(world: &World, entries: &[Entry]) -> Option<Vec<(usize, FormKey)>> {
    if entries.iter().any(|e| !(e.is(b"DATA") || (e.is(b"EDID") && is_str(e)))) {
        return None;
    }
    let mut data = entries.iter().filter(|e| e.is(b"DATA"));
    let b = data.next()?;
    if data.next().is_some() {
        return None;
    }
    let b = b.raw()?;
    let slots = match b.len() {
        36 => 9,
        40 => 10,
        48 => 12,
        _ => return None,
    };
    let mut rows = Vec::new();
    for slot in 0..slots {
        let raw = u32_at(b, slot * 4);
        if raw & 0x00FF_FFFF != 0 {
            rows.push((slot, raw_key(world, raw)?));
        }
    }
    Some(rows)
}

/// IPDS material slots → FO4 `PNAM` rows (FO4 material type, impact).
pub fn lower_legacy_impact_dataset(world: &World, c: &mut Cand) -> Outcome {
    if c.rec.sig != *b"IPDS" {
        return Outcome::KEEP;
    }
    edit(c, |entries| {
        let Some(rows) = impact_rows(world, entries) else { return };
        entries.retain(|e| e.is(b"EDID"));
        for (slot, impact) in rows {
            let material = key(world, FO4_MASTER, FO4_IMPACT_MATERIALS[slot]);
            let data = [placeholder(material), placeholder(impact)].concat();
            entries.push(Entry::fitted(b"PNAM", data, &[(0, material), (4, impact)]));
        }
    });
    Outcome::KEEP
}

fn scalar_u64(e: &Entry) -> Option<u64> {
    match e.v() {
        V::Uint(v) => Some(v),
        V::Int(v) => u64::try_from(v).ok(),
        V::Bytes(b) if b.len() == 1 => Some(u64::from(b[0])),
        V::Other if e.kind == Kind::Bool => Some(u64::from(e.data.first().is_some_and(|&b| b != 0))),
        _ => None,
    }
}

fn scalar_f32(e: &Entry) -> Option<f32> {
    match e.v() {
        V::Float(v) => Some(v),
        V::Bytes(b) if b.len() == 4 => Some(f32_at(b, 0)),
        _ => None,
    }
}

fn scalar_u32(e: &Entry) -> Option<u32> {
    match e.v() {
        V::Bytes(b) if b.len() == 4 => Some(u32_at(b, 0)),
        _ => scalar_u64(e).and_then(|v| u32::try_from(v).ok()),
    }
}

fn scalar_u16(e: &Entry) -> Option<u16> {
    match e.v() {
        V::Bytes(b) if b.len() == 2 => Some(u16::from_le_bytes([b[0], b[1]])),
        _ => scalar_u64(e).and_then(|v| u16::try_from(v).ok()),
    }
}

fn impact_data(e: &Entry) -> Option<Vec<u8>> {
    let mut b = e.raw().filter(|b| b.len() == 24)?.to_vec();
    b[20] = (u32_at(&b, 20) & 1) as u8;
    b[21..24].fill(0);
    Some(b)
}

fn decal_data(e: &Entry) -> Option<Vec<u8>> {
    let mut b = e.raw().filter(|b| b.len() == 36)?.to_vec();
    b[29] &= 0x06;
    b[30] = 0;
    b[31] = 0;
    b[35] = 0;
    Some(b)
}

fn impact_ready(entries: &[Entry]) -> bool {
    let (mut data, mut decals) = (0, 0);
    let mut reasons = false;
    for e in entries {
        match &e.sig {
            b"EDID" | b"MODL" if is_str(e) => {}
            b"MODB" if scalar_f32(e).is_some() => {}
            b"MODT" if e.raw().is_some() => {}
            b"MODD" if scalar_u64(e).and_then(|v| u8::try_from(v).ok()) == Some(0) => {}
            b"DATA" => {
                data += 1;
                reasons |= impact_data(e).is_none();
            }
            b"DODT" => {
                decals += 1;
                reasons |= decal_data(e).is_none();
            }
            b"DNAM" | b"SNAM" | b"NAM1" if e.fk_key().is_some() || scalar_u32(e) == Some(0) => {}
            _ => reasons = true,
        }
    }
    !reasons && data == 1 && decals <= 1
}

/// IPCT: model info goes, `DATA` keeps FO4's one flag, `DODT` FO4's decal flags.
pub fn lower_legacy_impact(_: &World, c: &mut Cand) -> Outcome {
    if c.rec.sig != *b"IPCT" {
        return Outcome::KEEP;
    }
    edit(c, |entries| {
        if !impact_ready(entries) {
            return;
        }
        entries.retain(|e| !matches!(&e.sig, b"MODB" | b"MODT" | b"MODD"));
        for e in entries.iter_mut() {
            let replaced = match &e.sig {
                b"DATA" => impact_data(e),
                b"DODT" => decal_data(e),
                _ => None,
            };
            if let Some(b) = replaced {
                *e = Entry::bytes(&e.sig.clone(), &b);
            }
        }
    });
    Outcome::KEEP
}

fn texture_set_ready(entries: &[Entry]) -> bool {
    let (mut decals, mut bounds) = (0, 0);
    let mut reasons = false;
    for e in entries {
        match &e.sig {
            b"EDID" | b"TX00" | b"TX01" | b"TX02" | b"TX03" | b"TX04" | b"TX05" if is_str(e) => {}
            b"OBND" if e.raw().is_some_and(|b| b.len() == 12) || e.v() == V::Struct => bounds += 1,
            b"DODT" => {
                decals += 1;
                reasons |= decal_data(e).is_none();
            }
            b"DNAM" if scalar_u16(e).is_some_and(|f| f <= 1) => {}
            _ => reasons = true,
        }
    }
    !reasons && decals <= 1 && bounds == 1
}

/// TXST `DODT` keeps FO4's decal flags.
pub fn lower_legacy_texture_set(_: &World, c: &mut Cand) -> Outcome {
    if c.rec.sig != *b"TXST" {
        return Outcome::KEEP;
    }
    edit(c, |entries| {
        if !texture_set_ready(entries) {
            return;
        }
        for e in entries.iter_mut().filter(|e| e.is(b"DODT")) {
            if let Some(b) = decal_data(e) {
                *e = Entry::bytes(b"DODT", &b);
            }
        }
    });
    Outcome::KEEP
}

const NELLIS_IMAD: u32 = 0x019CED;
pub const IMAD_LOWERED: &str = "fnv_creature_imagespace_curves_preserved";

fn imad_sig(index: u8) -> [u8; 4] {
    [index, b'I', b'A', b'D']
}

fn float_rows(entries: &[Entry], sig: [u8; 4], width: usize) -> Result<Vec<Vec<f32>>, ConversionError> {
    let e = entries.iter().find(|e| e.sig == sig).ok_or_else(|| ConversionError::Missing(format!("missing Nellis IMAD curve {sig:?}")))?;
    let b = e.raw().filter(|b| b.len() % (width * 4) == 0).ok_or(ConversionError::Unsupported("source IMAD curve has an unsupported shape".into()))?;
    let rows: Vec<Vec<f32>> = b.chunks_exact(width * 4).map(|r| r.chunks_exact(4).map(|v| f32::from_le_bytes(v.try_into().unwrap())).collect()).collect();
    if rows.iter().any(|r| r.iter().any(|v| !v.is_finite())) {
        return Err(ConversionError::InvalidData("source IMAD curve has invalid components".into()));
    }
    Ok(rows)
}

fn imad_dnam_fields(world: &World, e: &Entry) -> Option<Vec<(String, Leaf, Vec<u8>)>> {
    let Kind::Hand(Hand::ImadDnam) = e.kind else { return None };
    let Shape::Struct(fields) = hand::shape(&world.source_defs, b"IMAD", b"DNAM", Hand::ImadDnam, &e.data)? else { return None };
    Some(fields.into_iter().map(|f| (f.name.to_string(), f.leaf, e.data[f.off..f.off + f.width].to_vec())).collect())
}

fn animation_settings(world: &World, entries: &[Entry]) -> Result<(u32, f32), ConversionError> {
    let e = entries.iter().find(|e| e.is(b"DNAM")).ok_or(ConversionError::Missing("Nellis IMAD animation settings are missing".into()))?;
    if let Some(b) = e.raw() {
        return if matches!(b.len(), 244 | 252) { Ok((u32_at(b, 0), f32_at(b, 4))) } else { Err(ConversionError::Missing("Nellis IMAD animation settings are missing".into())) };
    }
    let fields = imad_dnam_fields(world, e).ok_or(ConversionError::Missing("Nellis IMAD animation settings are missing".into()))?;
    let get = |name: &str| fields.iter().find(|(n, _, _)| n == name);
    match (get("animatable"), get("duration")) {
        (Some((_, Leaf::Uint, a)), Some((_, Leaf::Float, d))) => {
            let mut v = [0u8; 8];
            v[..a.len()].copy_from_slice(a);
            Ok((u64::from_le_bytes(v) as u32, f32_at(d, 0)))
        }
        _ => Err(ConversionError::InvalidData("Nellis IMAD animation settings are malformed".into())),
    }
}

/// The Nellis image-space effect keeps its blur/contrast/brightness curves on the FO4 IMAD (the luminance curve goes to the
/// runtime catalog). Every other legacy effect keeps the curves FO4 has too. One the lowering cannot read stays neutral.
pub fn creature_imagespace_lower(world: &World, c: &mut Cand) -> Result<Outcome, ConversionError> {
    let nellis = c.rec.sig == *b"IMAD" && c.rec.key.local == NELLIS_IMAD && world.names.name(c.rec.key.plugin).eq_ignore_ascii_case("FalloutNV.esm");
    if c.rec.sig != *b"IMAD" || c.rec.warnings.iter().any(|w| w.kind == IMAD_LOWERED) {
        return Ok(Outcome::KEEP);
    }
    let source = view(c);
    if nellis {
        check_nellis(world, &source)?;
        lower_imagespace(world, c, source)
    } else {
        Ok(lower_imagespace(world, c, source).unwrap_or(Outcome::KEEP))
    }
}

fn check_nellis(world: &World, source: &[Entry]) -> Result<(), ConversionError> {
    let (animated, duration) = animation_settings(world, source)?;
    if animated != 1 || !duration.is_finite() || duration <= 0.0 {
        return Err(ConversionError::InvalidData("Nellis image-space effect requires a positive-duration animated source".into()));
    }
    let luminance = float_rows(source, imad_sig(19), 2)?;
    if luminance.is_empty() || luminance.iter().any(|r| r[1] <= 0.0 || r[1] > 1.0) || luminance.windows(2).any(|w| w[0][0] >= w[1][0]) || float_rows(source, imad_sig(83), 2)?.iter().any(|r| r[1] != 0.0) {
        return Err(ConversionError::InvalidData("Nellis image-space luminance curve is outside the verified multiplier contract".into()));
    }
    for index in 0u8..17 {
        for (operation, neutral) in [(0u8, 1.0f32), (64, 0.0)] {
            if float_rows(source, imad_sig(index + operation), 2)?.iter().any(|r| r[1] != neutral) {
                return Err(ConversionError::Unsupported("Nellis image-space HDR/bloom curve has unsupported nonneutral source semantics".into()));
            }
        }
    }
    Ok(())
}

fn lower_imagespace(world: &World, c: &mut Cand, source: Vec<Entry>) -> Result<Outcome, ConversionError> {
    let source_imad = world.source_defs.rec(b"IMAD").ok_or(ConversionError::Missing("source IMAD schema missing".into()))?;
    let target_imad = world.target_defs.rec(b"IMAD").ok_or(ConversionError::Missing("target IMAD schema missing".into()))?;
    let source_dnam = source.iter().find(|e| e.is(b"DNAM")).ok_or(ConversionError::Missing("source IMAD DNAM missing".into()))?;
    let source_fields = imad_dnam_fields(world, source_dnam).ok_or(ConversionError::InvalidData("source IMAD DNAM was not decoded before relayout".into()))?;
    let target_def = target_imad.def(target_imad.first(b"DNAM").ok_or(ConversionError::Missing("target IMAD schema missing".into()))?);
    let mut converted = Vec::new();
    for e in source.iter() {
        let target_sig = match e.sig {
            [17 | 81, b'I', b'A', b'D'] => e.sig,
            [18, b'I', b'A', b'D'] => imad_sig(19),
            [82, b'I', b'A', b'D'] => imad_sig(83),
            [20, b'I', b'A', b'D'] => imad_sig(18),
            [84, b'I', b'A', b'D'] => imad_sig(82),
            [_, b'I', b'A', b'D'] => continue,
            s if s == *b"EDID" || s == *b"DNAM" => continue,
            s => s,
        };
        let source_def = source_imad.def(source_imad.first(&e.sig).ok_or(ConversionError::InvalidData("Nellis image-space source subrecord has no schema".into()))?);
        let target_def = target_imad.def(target_imad.first(&target_sig).ok_or(ConversionError::InvalidData("Nellis image-space source subrecord has no target consumer".into()))?);
        let value = if source_def.codec.as_deref().is_some_and(|c| c.starts_with("array_struct:")) {
            if source_def.fields.len() != target_def.fields.len() {
                return Err(ConversionError::InvalidData("Nellis image-space source/target curve width differs".into()));
            }
            let rows = float_rows(&source, e.sig, source_def.fields.len())?;
            Entry::bytes(&target_sig, &rows.into_iter().flatten().flat_map(f32::to_le_bytes).collect::<Vec<_>>())
        } else {
            Entry { sig: target_sig, ..e.clone() }
        };
        converted.push(value);
    }
    conv_translate::maps::projection::neutral_imad(world, c).map_err(str::to_owned)?;
    c.rec.warnings.retain(|w| w.kind != "legacy_imad_neutral_target_replacement");
    edit(c, |entries| {
        if let Some(t) = entries.iter_mut().find(|e| e.is(b"DNAM")) {
            let mut off = 0usize;
            for f in &target_def.field_defs {
                let width = f.codec().and_then(conv_translate::default::value::fixed_size).unwrap_or(0);
                let name = f.id.as_str();
                let copy = !(name.starts_with("hdr_") || name.starts_with("bloom_") || name.starts_with("cinematic_unused_"));
                if copy && let Some((_, _, bytes)) = source_fields.iter().find(|(n, _, _)| n == name) {
                    let mut v = [0u8; 8];
                    v[..bytes.len()].copy_from_slice(bytes);
                    t.data[off..off + width].copy_from_slice(&v[..width]);
                }
                off += width;
            }
        }
        for value in converted {
            match entries.iter_mut().find(|e| e.sig == value.sig) {
                Some(e) => *e = value,
                None => entries.push(value),
            }
        }
    });
    c.rec.warnings.push(Warning::new(IMAD_LOWERED, ""));
    Ok(Outcome::KEEP.warn(Warning::new(IMAD_LOWERED, "")))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The game reads each curve's row count from `DNAM`: one that disagrees with its curve reads past it.
    #[test]
    #[ignore = "needs IMAD_SOURCE (Fallout3.esm or FalloutNV.esm) and IMAD_GAME (fo3 or fnv)"]
    fn lowered_imagespace_curves_match_their_counts() {
        use conv_core::plugin::Plugin;
        use conv_translate::default::Decoder;
        use conv_translate::world::RunConfig;
        use std::sync::Arc;

        let var = |name: &str| std::env::var(name).unwrap();
        let source = Plugin::open(std::path::Path::new(&var("IMAD_SOURCE"))).unwrap();
        let config = RunConfig { source_game: var("IMAD_GAME"), target_game: "fo4".into(), output_plugin: "Out.esm".into(), target_localized: true };
        let fo4 = Arc::new(Plugin::from_records("Fallout4.esm", &[], &[]).unwrap());
        let world = World::new(config, Arc::new(source), false, Default::default(), vec![], vec![fo4]).unwrap();
        let mut curves: Vec<([u8; 4], usize, usize)> = (0u8..21).flat_map(|i| [(imad_sig(i), 8 + 8 * i as usize, 8), (imad_sig(64 + i), 12 + 8 * i as usize, 8)]).collect();
        let named = [b"TNAM", b"BNAM", b"VNAM", b"RNAM", b"SNAM", b"UNAM", b"WNAM", b"XNAM", b"YNAM", b"NAM1", b"NAM2", b"NAM3", b"NAM4", b"NAM5", b"NAM6"];
        for (sig, off) in named.into_iter().zip([176, 180, 184, 188, 192, 196, 212, 216, 220, 228, 232, 236, 240, 244, 248]) {
            curves.push((*sig, off, if matches!(sig, b"TNAM" | b"NAM3") { 20 } else { 8 }));
        }
        let (mut lowered, mut neutral, mut wrong) = (0, 0, Vec::new());
        for &raw in world.source.form_ids(b"IMAD") {
            let d = Decoder::new(&world).decode(&world, &world.source.read(raw).unwrap());
            let mut c = Cand::new(d.trec.key, d.trec, d.kinds);
            creature_imagespace_lower(&world, &mut c).unwrap();
            if !c.rec.warnings.iter().any(|w| w.kind == IMAD_LOWERED) {
                neutral += 1;
                continue;
            }
            lowered += 1;
            let entries = view(&c);
            let dnam = entries.iter().find(|e| e.is(b"DNAM")).unwrap().data.clone();
            for &(sig, off, row) in &curves {
                if let Some(e) = entries.iter().find(|e| e.sig == sig)
                    && e.data.len() / row != u32_at(&dnam, off) as usize
                {
                    wrong.push(format!("{raw:06X} {sig:?}: {} rows, DNAM says {}", e.data.len() / row, u32_at(&dnam, off)));
                }
            }
        }
        println!("lowered {lowered}, neutral {neutral}");
        assert!(wrong.is_empty(), "{} mismatches, e.g. {:#?}", wrong.len(), &wrong[..wrong.len().min(12)]);
    }

    #[test]
    fn debris_rows_parse_like_the_old_decoder() {
        let mut row = vec![50u8];
        row.extend_from_slice(b"Debris\\A.nif\0");
        row.push(1);
        assert_eq!(decode_debris_data(&row), Some((50, "Debris\\A.nif", true)));
        row[0] = 101;
        assert_eq!(decode_debris_data(&row), None);
    }

    #[test]
    fn encounter_zone_data_moves_to_the_fo4_layout() {
        use conv_core::plugin::Plugin;
        use conv_translate::site::SiteKind;
        use conv_translate::world::RunConfig;
        use std::sync::Arc;

        let config = RunConfig { source_game: "fnv".into(), target_game: "fo4".into(), output_plugin: "FalloutNV.esm".into(), target_localized: false };
        let world = World::new(config, Arc::new(Plugin::from_records("FalloutNV.esm", &[], &[]).unwrap()), false, Default::default(), vec![], vec![]).unwrap();
        // GomorrahZone: no owner, rank -1, min level 22, flags 0; and an owned zone that never resets.
        let mut entries = vec![Entry::bytes(b"DATA", &[0, 0, 0, 0, 0xFF, 0x16, 0, 0]), Entry::bytes(b"DATA", &[0x34, 0x12, 0x01, 0x00, 2, 5, 0x83, 0])];
        relayout_legacy_encounter_zone(&world, &mut entries);
        assert_eq!(entries[0].data, [0, 0, 0, 0, 0, 0, 0, 0, 0xFF, 0x16, 0, 0], "no Location from the rank/level bytes");
        assert!(entries[0].sites.is_empty());
        assert_eq!(entries[1].data[4..], [0, 0, 0, 0, 2, 5, 0x03, 0]);
        let owner = raw_key(&world, 0x01_1234).unwrap();
        assert_eq!(entries[1].sites, vec![(0, SiteKind::FormRef(owner))]);
    }

    #[test]
    fn faction_flags_keep_special_combat_and_track_crime() {
        assert_eq!(faction_flags(&[0x04, 0x01, 0, 0]), 0x42);
        assert_eq!(faction_flags(&[0x03]), 0x01, "Hidden From PC stays, Evil goes");
        {
            let rank = |r: u8| Entry { sig: *b"RNAM", data: vec![r, 0, 0, 0], kind: Kind::Int(4), sites: Vec::new() };
            let entries =
                vec![Entry::str(b"EDID", "BrotherhoodSteelFaction"), Entry::bytes(b"DATA", &[0, 1, 0, 0]), rank(0), Entry::str(b"MNAM", "Initiate"), rank(1), Entry::str(b"MNAM", "Knight")];
            assert!(faction_ready(&entries));
        }
    }
}

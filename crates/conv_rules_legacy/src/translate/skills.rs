//! FNV/FO3 skills on FO4 (B21_LegendsOfTheWasteland runs them). The 14 skills stay the projected legacy AVIFs
//! (`AVBarter` 0004B0 .. `AVUnarmed` 0004BD, consecutive in both games; FNV Guns and FO3 Small Guns are the same
//! `AVSmallGuns`, FNV Survival is `AVThrowing`), so every lowering addresses a skill by its source AVIF and the
//! mapper's walk resolves it:
//!
//! - NPC_ `DNAM` (14 skill values, then 14 offsets the values already include) → `PRPS` rows on the skill AVIFs.
//! - BOOK `DATA` (flags, skill, value, weight) → FO4 `DATA` (value, weight) and `DNAM` with "Advance Actor Value"
//!   on the skill AVIF: FO4's `TESObjectBOOK::Read` then raises it and fires `BooksRead`, which Legends finishes.

use conv_translate::driver::Cand;
use conv_translate::site::FormKey;
use conv_translate::world::World;

use super::fields::{edit, Entry};
use super::lane_a::retain;
use super::mgef::{FIRST_SKILL_AVIF, SKILL_COUNT};
use super::Family;

/// FO3's skill slot 12 is the unused Throwing; FNV's is Survival.
const FO3_UNUSED_SKILL: usize = 12;
const NPC_SKILL_DNAM_LEN: usize = 2 * SKILL_COUNT;
const LEGACY_BOOK_DATA_LEN: usize = 10;
const SOURCE_BOOK_CANT_BE_TAKEN: u8 = 0x02;
pub const FO4_BOOK_ADVANCE_ACTOR_VALUE: u8 = 0x01;
pub const FO4_BOOK_CANT_BE_TAKEN: u8 = 0x02;
/// `TESObjectBOOK::Read` (run when the player takes the book, or reads it in the Pip-Boy) calls `Actor::AddSpell`.
pub const FO4_BOOK_ADD_SPELL: u8 = 0x04;

/// The source AVIF of skill slot `slot` (0 = Barter .. 13 = Unarmed), `None` for a slot the family lacks.
pub fn skill_avif(world: &World, family: Family, slot: usize) -> Option<FormKey> {
    if slot >= SKILL_COUNT || (family == Family::Fo3 && slot == FO3_UNUSED_SKILL) {
        return None;
    }
    world.source_key(FIRST_SKILL_AVIF + slot as u32)
}

/// NPC_ skill values as PRPS; the source `DNAM` goes (FO4 reads that 4CC as calculated health/AP).
pub fn npc_skills(world: &World, c: &mut Cand, family: Family) {
    edit(c, |entries| {
        let values = entries.iter().find(|e| e.is(b"DNAM")).map(|e| e.data.clone()).filter(|d| d.len() == NPC_SKILL_DNAM_LEN);
        retain(entries, &[b"DNAM"]);
        let Some(values) = values else { return };
        let rows: Vec<(FormKey, f32)> = (0..SKILL_COUNT).filter_map(|slot| Some((skill_avif(world, family, slot)?, f32::from(values[slot])))).collect();
        if let Some(prps) = properties(&rows) {
            entries.push(prps);
        }
    });
}

fn properties(rows: &[(FormKey, f32)]) -> Option<Entry> {
    if rows.is_empty() {
        return None;
    }
    let mut data = Vec::with_capacity(rows.len() * 8);
    let mut refs = Vec::with_capacity(rows.len());
    for (key, value) in rows {
        refs.push((data.len() as u32, *key));
        data.extend_from_slice(&key.local.to_le_bytes());
        data.extend_from_slice(&value.to_le_bytes());
    }
    Some(Entry::fitted(b"PRPS", data, &refs))
}

/// FO4 BOOK `DATA` (value, weight) and `DNAM` (FO4 flags, the AVIF/SPEL/PERK they teach, text offsets 0), shared by
/// the FNV/FO3, Oblivion and Skyrim BOOK lowerings.
pub fn fo4_book(value: u32, weight: f32, flags: u8, teaches: Option<FormKey>) -> [Entry; 2] {
    let mut dnam = vec![0u8; 13];
    dnam[0] = flags;
    if let Some(form) = teaches {
        dnam[1..5].copy_from_slice(&form.local.to_le_bytes());
    }
    let refs: Vec<(u32, FormKey)> = teaches.map(|form| (1, form)).into_iter().collect();
    [Entry::fitted(b"DATA", [value.to_le_bytes(), weight.to_le_bytes()].concat(), &[]), Entry::fitted(b"DNAM", dnam, &refs)]
}

pub fn put_fo4_book(entries: &mut Vec<Entry>, at: usize, book: [Entry; 2]) {
    let [data, dnam] = book;
    entries[at] = data;
    retain(entries, &[b"DNAM"]);
    let at = entries.iter().position(|e| e.is(b"DATA")).map_or(entries.len(), |at| at + 1);
    entries.insert(at, dnam);
}

pub fn book(world: &World, c: &mut Cand, family: Family) {
    edit(c, |entries| {
        let Some(at) = entries.iter().position(|e| e.is(b"DATA") && e.data.len() == LEGACY_BOOK_DATA_LEN) else { return };
        let source = &entries[at].data;
        let (flags, skill) = (source[0], source[1] as i8);
        let value = i32::from_le_bytes(source[2..6].try_into().unwrap()).max(0) as u32;
        let weight = f32::from_le_bytes(source[6..10].try_into().unwrap());
        let teaches = usize::try_from(skill).ok().and_then(|slot| skill_avif(world, family, slot));
        let cant_take = if flags & SOURCE_BOOK_CANT_BE_TAKEN != 0 { FO4_BOOK_CANT_BE_TAKEN } else { 0 };
        let advance = if teaches.is_some() { FO4_BOOK_ADVANCE_ACTOR_VALUE } else { 0 };
        put_fo4_book(entries, at, fo4_book(value, weight, cant_take | advance, teaches));
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use conv_core::plugin::Sub;
    use conv_translate::default::Kind;
    use conv_translate::rec::TRec;
    use conv_translate::site::SiteKind;

    fn cand(sig: &[u8; 4], subs: &[(&[u8; 4], Vec<u8>)]) -> Cand {
        let key = FormKey { plugin: 0, local: 0x800 };
        let rec = TRec { sig: *sig, key, flags: 0, version_control: 0, form_version: 15, version2: 0, subs: subs.iter().map(|(s, d)| Sub { sig: **s, data: d.clone() }).collect(), sites: Vec::new(), warnings: Vec::new() };
        Cand::new(key, rec, vec![Kind::Bytes; subs.len()])
    }

    fn refs(c: &Cand, sig: &[u8; 4]) -> Vec<(u32, u32)> {
        let sub = c.rec.subs.iter().position(|s| s.sig == *sig).unwrap() as u32;
        c.rec.sites.iter().filter(|s| s.sub == sub).map(|s| match s.kind {
            SiteKind::FormRef(k) => (s.off, k.local),
            _ => panic!("form ref expected"),
        }).collect()
    }

    fn world() -> World {
        use conv_core::plugin::Plugin;
        let source = Plugin::from_records("FalloutNV.esm", &[], &[]).unwrap();
        let fo4 = Plugin::from_records("Fallout4.esm", &[], &[]).unwrap();
        let config = conv_translate::world::RunConfig { source_game: "fnv".into(), target_game: "fo4".into(), output_plugin: "Out.esm".into(), target_localized: true };
        World::new(config, std::sync::Arc::new(source), false, Default::default(), Vec::new(), vec![std::sync::Arc::new(fo4)]).unwrap()
    }

    #[test]
    fn npc_skill_values_become_properties_on_the_skill_avifs() {
        let world = world();
        let mut dnam: Vec<u8> = (10..24).collect();
        dnam.extend([15; 14]);
        for (family, rows) in [(Family::Fnv, 14), (Family::Fo3, 13)] {
            let mut c = cand(b"NPC_", &[(b"EDID", b"Doc\0".to_vec()), (b"DNAM", dnam.clone())]);
            npc_skills(&world, &mut c, family);
            assert!(!c.rec.subs.iter().any(|s| s.sig == *b"DNAM"));
            let prps = &c.rec.subs.iter().find(|s| s.sig == *b"PRPS").unwrap().data;
            assert_eq!(prps.len(), rows * 8);
            let sites = refs(&c, b"PRPS");
            assert_eq!(sites[0], (0, 0x4B0));
            assert_eq!(f32::from_le_bytes(prps[4..8].try_into().unwrap()), 10.0);
            assert_eq!(sites.last().unwrap().1, 0x4BD, "Unarmed last");
            assert_eq!(sites.iter().any(|(_, l)| *l == 0x4BC), family == Family::Fnv, "Survival is FNV only");
        }
    }

    #[test]
    fn skill_book_teaches_its_avif_and_keeps_value_and_weight() {
        let world = world();
        // Big Book of Science: flags 0, skill 8, value 50, weight 2.0.
        let mut c = cand(b"BOOK", &[(b"DATA", hex("00083200000000000040"))]);
        book(&world, &mut c, Family::Fnv);
        assert_eq!(c.rec.subs[0].data, [50u32.to_le_bytes(), 2f32.to_le_bytes()].concat());
        assert_eq!(c.rec.subs[1].sig, *b"DNAM");
        assert_eq!(c.rec.subs[1].data[0], FO4_BOOK_ADVANCE_ACTOR_VALUE);
        assert_eq!(refs(&c, b"DNAM"), [(1, 0x4B8)]);
        // A plain note (skill -1), can't be taken.
        let mut c = cand(b"BOOK", &[(b"DATA", hex("02FF0500000000000000"))]);
        book(&world, &mut c, Family::Fnv);
        assert_eq!(c.rec.subs[1].data, [FO4_BOOK_CANT_BE_TAKEN, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        assert!(refs(&c, b"DNAM").is_empty());
    }

    fn hex(s: &str) -> Vec<u8> {
        (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
    }
}

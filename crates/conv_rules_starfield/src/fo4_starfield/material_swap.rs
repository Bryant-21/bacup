//! FO4 material swaps as Starfield layered material swaps. Starfield has no `MSWP`: its `LMSW` holds one `REFL` reflection
//! blob (`BGSLayeredMaterialSwap`: keywords, `Entries` of (key `.mat`, key material form, override `.mat`, properties), a
//! swaps collection). [`to_layered_swap`] rebuilds each FO4 `MSWP` as an `LMSW` at the same FormKey, one entry per
//! `BNAM`/`SNAM` pair, both paths through [`mat_out_rel`] (the `.mat` the material phase writes for that BGSM) without its
//! `materials\` root, as vanilla keys are. [`model_swap_list`] turns a base object's FO4 `MODS` into Starfield's `MOLM`
//! model swap list; placed refs carry theirs as `XLMS`.
//!
//! [`layered_swap_blob`] writes the one shape FO4 swaps produce: no keywords, no key material form, no properties.
//!
//! Not carried: the FO4 `CNAM` colour remap index (Starfield keeps colour in the entry's property snapshot) and the `FNAM`
//! tree folder. ARMO/ARMA have no Starfield model swap list: a PA piece's default-build swaps are baked into its own
//! converted NIF ([`super::power_armor::seed_paints`]); `MO2S`..`MO5S` and workbench paint OMODs have nowhere to go.

use conv_rules_fo76::translate::fields::{put, take, Entry};
use conv_translate::driver::Cand;
use conv_translate::site::SiteKind;
use conv_translate::world::{Outcome, World};

/// lowercase, `.bgsm` -> `.mat`, `.bgem` -> `_bgem.mat`, BACKSLASH separators always.
/// FO4 ships same-stem BGSM/BGEM pairs (e.g. `jukebox01.bgsm` + `jukebox01.bgem`, one lit
/// surface and one glass/glow effect) that would otherwise share one `.mat` path and CRC id.
pub fn mat_out_rel(bgsm_rel: &str) -> String {
    let lower = bgsm_rel.to_ascii_lowercase().replace('/', "\\");
    if let Some(stem) = lower.strip_suffix(".bgsm") {
        format!("{stem}.mat")
    } else if let Some(stem) = lower.strip_suffix(".bgem") {
        format!("{stem}_bgem.mat")
    } else {
        lower
    }
}

/// An `LMSW` entry path: [`mat_out_rel`] under the `materials\` root, the root itself left out.
pub fn swap_key(fo4_material: &str) -> String {
    let rel = mat_out_rel(fo4_material.trim().trim_start_matches(['\\', '/']));
    rel.strip_prefix("materials\\").map(str::to_string).unwrap_or(rel)
}

/// `STRT`, `TYPE` and the three `CLAS` chunks every `LMSW` with entries starts with (after `BETH`).
const LMSW_SCHEMA: &[u8] = &hex_bytes::<LMSW_SCHEMA_LEN>(LMSW_SCHEMA_HEX);
const LMSW_SCHEMA_HEX: &str = "535452549f0000004247534c6179657265644d6174657269616c53776170004b6579776f72647300456e7472696573005377617073436f6c6c656374696f6e004247534c6179657265644d6174657269616c537761703a3a456e747279004b6579004b65794d6174657269616c50617468466f726d004f766572726964654d6174657269616c5061746800425342696e643a3a536e617073686f740050726f7065727469657300545950450400000003000000434c4153300000000000000000000000000003001700000003ffffff380110002000000003ffffff480110002800000003ffffff58011000434c4153180000008300000000000000000001002000000003ffffff08009001434c41533c0000003800000000000000000004005600000002ffffff000008005a00000005ffffff080008006e00000002ffffff10000800940000008300000018009801";
const LMSW_SCHEMA_LEN: usize = LMSW_SCHEMA_HEX.len() / 2;

const fn hex_bytes<const N: usize>(hex: &str) -> [u8; N] {
    const fn nibble(c: u8) -> u8 {
        if c <= b'9' { c - b'0' } else { c - b'a' + 10 }
    }
    let h = hex.as_bytes();
    let mut out = [0u8; N];
    let mut i = 0;
    while i < N {
        out[i] = nibble(h[2 * i]) << 4 | nibble(h[2 * i + 1]);
        i += 1;
    }
    out
}

/// `BGSLayeredMaterialSwap::Entry` (STRT offset 0x38).
const ENTRY_CLASS: u32 = 0x38;
/// An empty `LIST` (keywords, a properties snapshot, the swaps collection).
const EMPTY_LIST: [u8; 16] = *b"LIST\x08\0\0\0\x01\xff\xff\xff\0\0\0\0";
/// A null `KeyMaterialPathForm`.
const NULL_FORM: [u8; 8] = [0x0D, 0xFF, 0xFF, 0xFF, 0, 0, 0, 0];

fn chunk(tag: &[u8; 4], body: &[u8]) -> Vec<u8> {
    [&tag[..], &(body.len() as u32).to_le_bytes(), body].concat()
}

fn string(s: &str) -> Vec<u8> {
    [&((s.len() + 1) as u16).to_le_bytes()[..], s.as_bytes(), &[0]].concat()
}

pub fn layered_swap_blob(pairs: &[(String, String)]) -> Vec<u8> {
    let mut entries = [ENTRY_CLASS.to_le_bytes(), (pairs.len() as u32).to_le_bytes()].concat();
    for (key, over) in pairs {
        entries.extend([string(key), NULL_FORM.to_vec(), string(over)].concat());
    }
    // BETH, STRT, TYPE, 3 CLAS, OBJT, keywords, entries, a properties list per entry, the collection.
    let chunks = 10 + pairs.len() as u32;
    let mut out = chunk(b"BETH", &[4u32.to_le_bytes(), chunks.to_le_bytes()].concat());
    out.extend_from_slice(LMSW_SCHEMA);
    out.extend(chunk(b"OBJT", &[0; 4]));
    out.extend_from_slice(&EMPTY_LIST);
    out.extend(chunk(b"LIST", &entries));
    for _ in 0..=pairs.len() {
        out.extend_from_slice(&EMPTY_LIST);
    }
    out
}

fn text(e: &Entry) -> String {
    String::from_utf8_lossy(e.data.strip_suffix(&[0]).unwrap_or(&e.data)).into_owned()
}

/// `pre`: a FO4 `MSWP` becomes an `LMSW` with its `BNAM` → `SNAM` pairs; one with none drops.
pub fn to_layered_swap(_: &World, c: &mut Cand) -> Outcome {
    if c.rec.sig != *b"MSWP" {
        return Outcome::KEEP;
    }
    let entries = take(c);
    let mut pairs = Vec::new();
    let mut base = None;
    for e in &entries {
        match &e.sig {
            b"BNAM" => base = Some(swap_key(&text(e))),
            b"SNAM" => pairs.extend(base.take().map(|b| (b, swap_key(&text(e))))),
            _ => {}
        }
    }
    pairs.retain(|(b, s)| !b.is_empty() && !s.is_empty());
    if pairs.is_empty() {
        return Outcome::drop("mswp_no_substitutions", "FO4 MSWP with no BNAM/SNAM pair".to_string());
    }
    let mut out: Vec<Entry> = entries.into_iter().filter(|e| e.is(b"EDID")).collect();
    out.push(Entry::bytes(b"REFL", &layered_swap_blob(&pairs)));
    c.rec.sig = *b"LMSW";
    put(c, out);
    Outcome::KEEP
}

const MODEL_SWAP_RECORDS: &[&[u8; 4]] = &[b"ACTI", b"ALCH", b"ARTO", b"BOOK", b"CONT", b"DOOR", b"FLOR", b"FURN", b"MISC", b"MSTT", b"STAT", b"TERM"];

/// `pre`: a base object's FO4 `MODS` (one swap) becomes `MOLM` (`u16` count + swaps).
pub fn model_swap_list(_: &World, c: &mut Cand) -> Outcome {
    if !MODEL_SWAP_RECORDS.contains(&&c.rec.sig) || !c.rec.subs.iter().any(|s| s.sig == *b"MODS") {
        return Outcome::KEEP;
    }
    let mut entries = take(c);
    for e in entries.iter_mut().filter(|e| e.is(b"MODS")) {
        let Some(SiteKind::FormRef(key)) = e.sites.first().map(|(_, k)| k.clone()) else { continue };
        *e = Entry::bytes(b"MOLM", &[&1u16.to_le_bytes()[..], &key.local.to_le_bytes()].concat());
        e.sites = vec![(2, SiteKind::FormRef(key))];
    }
    put(c, entries);
    Outcome::KEEP
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::translate::records::tests::cand;
    use conv_translate::site::FormKey;

    /// The blob is a chunk stream: `BETH` (version, chunk count), the schema chunks, `OBJT`, the empty keyword list,
    /// the entries list, one empty properties list per entry and the empty swaps collection.
    #[test]
    fn blob_is_a_chunk_stream_with_one_entry_per_pair() {
        let pairs = [("common\\glow\\one.mat", "common\\glow\\two.mat"), ("three.mat", "four.mat")].map(|(a, b)| (a.to_string(), b.to_string()));
        let blob = layered_swap_blob(&pairs);
        let mut chunks: Vec<([u8; 4], &[u8])> = Vec::new();
        let mut at = 0;
        while at < blob.len() {
            let len = u32::from_le_bytes(blob[at + 4..at + 8].try_into().unwrap()) as usize;
            chunks.push((blob[at..at + 4].try_into().unwrap(), &blob[at + 8..at + 8 + len]));
            at += 8 + len;
        }
        assert_eq!(at, blob.len(), "chunk lengths tile the blob");
        assert_eq!(chunks[0], (*b"BETH", &[4u32.to_le_bytes(), (chunks.len() as u32).to_le_bytes()].concat()[..]));
        let tags: Vec<&[u8; 4]> = chunks.iter().map(|(tag, _)| tag).collect();
        assert_eq!(tags[1..8], [b"STRT", b"TYPE", b"CLAS", b"CLAS", b"CLAS", b"OBJT", b"LIST"]);
        assert!(tags[8..].iter().all(|tag| **tag == *b"LIST"));
        assert_eq!(chunks.len(), 10 + pairs.len());
        assert!(chunks[1].1.windows(21).any(|w| w == b"BGSLayeredMaterialSwa"), "the schema names the swap class");

        // entries: class, count, then (key string, null form, override string) per pair.
        let entries = chunks[8].1;
        assert_eq!(entries[..4], ENTRY_CLASS.to_le_bytes());
        assert_eq!(entries[4..8], (pairs.len() as u32).to_le_bytes());
        let mut at = 8;
        let mut read_string = |at: &mut usize| {
            let len = u16::from_le_bytes(entries[*at..*at + 2].try_into().unwrap()) as usize;
            let text = std::str::from_utf8(&entries[*at + 2..*at + 1 + len]).unwrap().to_string();
            assert_eq!(entries[*at + 1 + len], 0, "strings are NUL-terminated");
            *at += 2 + len;
            text
        };
        for (key, over) in &pairs {
            assert_eq!(&read_string(&mut at), key);
            assert_eq!(entries[at..at + 8], NULL_FORM);
            at += 8;
            assert_eq!(&read_string(&mut at), over);
        }
        assert_eq!(at, entries.len());
    }

    #[test]
    fn mswp_becomes_lmsw_with_material_phase_keys_and_mods_becomes_molm() {
        let w = super::super::tests::world();
        // DLC04_PA_NukaColaColor, first two substitutions.
        let mut c = cand(b"MSWP", vec![Entry::str(b"EDID", "DLC04_PA_NukaColaColor"), Entry::str(b"FNAM", "DLC04\\Actors"), Entry::str(b"BNAM", "Actors\\PowerArmor\\T51ArmG01.BGSM"), Entry::str(b"SNAM", "Actors\\DLC04\\PowerArmor\\T51ArmNuka.BGSM"), Entry::str(b"BNAM", "actors\\PowerArmor\\T51Helmet01.BGSM"), Entry::str(b"SNAM", "Actors\\DLC04\\PowerArmor\\T51HelmetNuka.BGSM")]);
        let outcome = to_layered_swap(&w, &mut c);
        assert!(c.apply(outcome));
        assert_eq!(&c.rec.sig, b"LMSW");
        let pairs = [("actors\\powerarmor\\t51armg01.mat", "actors\\dlc04\\powerarmor\\t51armnuka.mat"), ("actors\\powerarmor\\t51helmet01.mat", "actors\\dlc04\\powerarmor\\t51helmetnuka.mat")].map(|(a, b)| (a.to_string(), b.to_string()));
        assert_eq!(c.rec.subs.iter().map(|s| (s.sig, s.data.clone())).collect::<Vec<_>>(), vec![(*b"EDID", b"DLC04_PA_NukaColaColor\0".to_vec()), (*b"REFL", layered_swap_blob(&pairs))]);
        let mut empty = cand(b"MSWP", vec![Entry::str(b"EDID", "Empty")]);
        let outcome = to_layered_swap(&w, &mut empty);
        assert!(!empty.apply(outcome));

        let swap = FormKey { plugin: w.names.get("Fallout4.esm").unwrap(), local: 0x0212DBC };
        let mut stat = cand(b"STAT", vec![Entry::str(b"MODL", "x.nif"), Entry::fk(b"MODS", swap), Entry::bytes(b"DNAM", &[0; 4])]);
        let outcome = model_swap_list(&w, &mut stat);
        assert!(stat.apply(outcome));
        assert_eq!(stat.rec.subs[1].sig, *b"MOLM");
        assert_eq!(stat.rec.subs[1].data, [1, 0, 0xBC, 0x2D, 0x21, 0]);
        assert_eq!((stat.rec.sites[0].sub, stat.rec.sites[0].off, stat.rec.sites[0].kind.clone()), (1, 2, SiteKind::FormRef(swap)));
        let mut armo = cand(b"ARMA", vec![Entry::fk(b"MODS", swap)]);
        let outcome = model_swap_list(&w, &mut armo);
        assert!(armo.apply(outcome));
        assert_eq!(armo.rec.subs[0].sig, *b"MODS", "no Starfield model swap list on ARMA");
        {
            assert_eq!(swap_key("Actors\\PowerArmor\\T51ArmG01.BGSM"), "actors\\powerarmor\\t51armg01.mat");
            assert_eq!(swap_key("Materials/FX/Smoke.BGEM"), "fx\\smoke_bgem.mat");
            assert_eq!(format!("materials\\{}", swap_key("Actors\\X.BGSM")), mat_out_rel("Materials\\Actors\\X.BGSM"), "the NIF's path");
        }
    }

    #[test]
    fn placed_refs_point_their_swap_at_xlms() {
        let w = super::super::tests::world();
        let swap = FormKey { plugin: w.names.get("Fallout4.esm").unwrap(), local: 0x0212DBC };
        let mut map = conv_translate::maps::PairMap::for_pair("fo4", "starfield").unwrap();
        map.skip.clear();
        let mut refr = cand(b"REFR", vec![Entry::fk(b"NAME", swap), Entry::fk(b"XMSP", swap)]);
        let outcome = map.apply(&w, &mut refr);
        assert!(refr.apply(outcome));
        assert_eq!(refr.rec.subs.iter().map(|s| s.sig).collect::<Vec<_>>(), vec![*b"NAME", *b"XLMS"]);
        let mut achr = cand(b"ACHR", vec![Entry::fk(b"NAME", swap), Entry::fk(b"XMSP", swap), Entry::fk(b"XOWN", swap)]);
        super::super::actor::trim_placed_actor(&mut achr);
        assert_eq!(achr.rec.subs.iter().map(|s| s.sig).collect::<Vec<_>>(), vec![*b"NAME", *b"XLMS"]);
        assert_eq!(achr.rec.sites[1].kind, SiteKind::FormRef(swap));
    }
}

//! Skyrim magic art records (PROJ/EXPL/HAZD/EFSH/IPDS) whose FormIDs live inside raw `struct:` bytes: the
//! decoder gives those subrecords as bytes with no sites, so the mapper never rewrote them and the
//! output kept Skyrim object ids under master byte 0 (= Fallout4.esm records). Each FormID field becomes a
//! FormRef site at its FO4 offset; EXPL `DATA` is also relaid to FO4's 84-byte layout.

use conv_rules_fo76::translate::fields::{edit, Entry};
use conv_translate::default::Kind;
use conv_translate::driver::Cand;
use conv_translate::maps::layouts::{self, SourceFamily};
use conv_translate::site::{FormKey, SiteKind};
use conv_translate::world::World;

use super::strict_key;

/// Skyrim PROJ `DATA` FormID offsets → FO4 `DNAM` (Light, MuzzleFlashLight, Explosion, Sound,
/// CountdownSound, DisableSound, DefaultWeaponSource, DecalData, CollisionLayer).
const PROJ_REFS: [(usize, usize); 9] = [(16, 16), (20, 20), (36, 32), (40, 36), (56, 52), (60, 56), (64, 60), (84, 80), (88, 84)];
/// Skyrim EFSH `DATA` AddonModels → FO4 `DNAM`.
const EFSH_REFS: [(usize, usize); 1] = [(248, 92)];
/// Skyrim HAZD `DATA` (Spell, Light, ImpactDataSet, Sound): FO4's first ten DNAM fields, same offsets.
const HAZD_REFS: [(usize, usize); 4] = [(24, 24), (28, 28), (32, 32), (36, 36)];
/// IPDS `PNAM` rows: Material, Impact.
const IPDS_REFS: [(usize, usize); 2] = [(0, 0), (4, 4)];
const FO4_EXPL_DATA: usize = 84;

fn raw_u32(data: &[u8], off: usize) -> Option<u32> {
    Some(u32::from_le_bytes(data.get(off..off + 4)?.try_into().ok()?))
}

fn refs(world: &World, data: &[u8], map: &[(usize, usize)]) -> Vec<(usize, FormKey)> {
    map.iter().filter_map(|&(so, to)| Some((to, strict_key(world, raw_u32(data, so).filter(|r| *r != 0)?)?))).collect()
}

/// Writes the refs as sites; the entry becomes `Fitted` (laid out for FO4), which pass E encodes with its
/// sites (a `Bytes` value is written without them).
fn put_refs(e: &mut Entry, refs: &[(usize, FormKey)]) {
    if !refs.is_empty() {
        e.kind = Kind::Fitted;
    }
    for &(off, key) in refs {
        if off + 4 <= e.data.len() && !e.sites.iter().any(|(o, _)| *o as usize == off) {
            e.data[off..off + 4].copy_from_slice(&(key.local & 0x00FF_FFFF).to_le_bytes());
            e.sites.push((off as u32, SiteKind::FormRef(key)));
        }
    }
    e.sites.sort_by_key(|(o, _)| *o);
}

fn raw_entry<'e>(es: &'e [Entry], sig: &[u8; 4], len: impl Fn(usize) -> bool) -> Option<&'e Entry> {
    es.iter().find(|e| e.sig == *sig && e.kind.is_bytes() && e.sites.is_empty() && len(e.data.len()))
}

pub fn proj(world: &World, c: &mut Cand) {
    let found = raw_entry(&conv_rules_fo76::translate::lane_c::view(c), b"DATA", |n| n == 92).map(|e| refs(world, &e.data, &PROJ_REFS));
    layouts::normalize_skyrim_proj(c);
    if let Some(found) = found {
        edit(c, |es| es.iter_mut().filter(|e| e.sig == *b"DNAM").for_each(|e| put_refs(e, &found)));
    }
}

pub fn efsh(world: &World, c: &mut Cand) {
    let found = raw_entry(&conv_rules_fo76::translate::lane_c::view(c), b"DATA", |n| n == 400).map(|e| refs(world, &e.data, &EFSH_REFS));
    layouts::normalize_efsh(c, SourceFamily::SkyrimSe);
    if let Some(found) = found {
        edit(c, |es| es.iter_mut().filter(|e| e.sig == *b"DNAM").for_each(|e| put_refs(e, &found)));
    }
}

/// HAZD `DATA` / IPDS `PNAM`: FormIDs as sites in place (HAZD becomes `DNAM` in the map step).
pub fn in_place(world: &World, c: &mut Cand) {
    let (sig, map, len): (&[u8; 4], &[(usize, usize)], usize) = match &c.rec.sig {
        b"HAZD" => (b"DATA", &HAZD_REFS, 40),
        b"IPDS" => (b"PNAM", &IPDS_REFS, 8),
        _ => return,
    };
    edit(c, |es| {
        for e in es.iter_mut().filter(|e| e.sig == *sig && e.kind.is_bytes() && e.sites.is_empty() && e.data.len() == len) {
            let found = refs(world, &e.data, map);
            put_refs(e, &found);
            if sig == b"DATA" {
                // The map step's HAZD lowering checks a raw 40-byte DATA, then marks it laid out.
                e.kind = Kind::Bytes;
            }
        }
    });
}

/// EXPL `DATA`: Skyrim's 52–60 bytes (Light, Sound1, Sound2, ImpactDataSet, PlacedObject, SpawnProjectile,
/// Force, Damage, Radius, ISRadius, VerticalOffsetMult, Flags, SoundLevel[, AutoFadeDelay[, Stagger]]) →
/// FO4's 84 (Inner and Outer radius both Skyrim's radius: Skyrim explosions do not fall off).
pub fn expl(world: &World, c: &mut Cand) {
    if c.rec.sig != *b"EXPL" {
        return;
    }
    edit(c, |es| {
        let Some(e) = es.iter_mut().find(|e| e.sig == *b"DATA" && e.kind.is_bytes() && e.sites.is_empty() && (52..=60).contains(&e.data.len())) else { return };
        let s = std::mem::take(&mut e.data);
        let mut t = vec![0u8; FO4_EXPL_DATA];
        let copy = |t: &mut [u8], so: usize, to: usize| {
            if let Some(v) = s.get(so..so + 4) {
                t[to..to + 4].copy_from_slice(v);
            }
        };
        for off in (0..32).step_by(4) {
            copy(&mut t, off, off);
        }
        copy(&mut t, 32, 32);
        copy(&mut t, 32, 36);
        for (so, to) in [(36, 40), (40, 44), (44, 48), (48, 52), (52, 56), (56, 60)] {
            copy(&mut t, so, to);
        }
        let found: Vec<(usize, FormKey)> = refs(world, &s, &[(0, 0), (4, 4), (8, 8), (12, 12), (16, 16), (20, 20)]);
        e.data = t;
        e.kind = Kind::Fitted;
        put_refs(e, &found);
    });
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use conv_core::plugin::{Plugin, Rec, Sub};
    use conv_translate::default::Decoder;
    use conv_translate::world::RunConfig;
    use rustc_hash::FxHashMap;

    use super::*;

    fn cand(sig: &[u8; 4], subs: Vec<Sub>, extra: Vec<Rec>) -> (World, Cand) {
        let rec = Rec { sig: *sig, form_id: 0x000800, flags: 0, version_control: 0, form_version: 44, version2: 0, subs };
        let mut all = vec![rec.clone()];
        all.extend(extra);
        let source = Plugin::from_records("Skyrim.esm", &[], &all).unwrap();
        let config = RunConfig { source_game: "skyrimse".into(), target_game: "fo4".into(), output_plugin: "Out.esm".into(), target_localized: true };
        let world = World::new(config, Arc::new(source), false, FxHashMap::default(), Vec::new(), Vec::new()).unwrap();
        let d = Decoder::new(&world).decode(&world, &rec);
        let mut c = Cand::new(world.source_key(0x800).unwrap(), d.trec, d.kinds);
        c.source_sig = *sig;
        (world, c)
    }

    fn sites(c: &Cand, sig: &[u8; 4]) -> Vec<(u32, u32)> {
        let at = c.rec.position(sig).unwrap();
        c.rec.sites_in(at).filter_map(|s| match s.kind {
            SiteKind::FormRef(k) => Some((s.off, k.local)),
            _ => None,
        }).collect()
    }

    #[test]
    fn projectile_and_explosion_form_ids_become_sites_and_explosion_data_is_relaid() {
        let mut data = vec![0u8; 92];
        data[2..4].copy_from_slice(&4u16.to_le_bytes());
        for (off, id) in [(16, 0x09EE7Cu32), (36, 0x0439C0), (40, 0x03EF56)] {
            data[off..off + 4].copy_from_slice(&id.to_le_bytes());
        }
        for (off, seconds) in [(48, 0.1f32), (80, 0.15)] {
            data[off..off + 4].copy_from_slice(&seconds.to_le_bytes());
        }
        let (world, mut c) = cand(b"PROJ", vec![Sub { sig: *b"EDID", data: b"P\0".to_vec() }, Sub { sig: *b"DATA", data }], Vec::new());
        proj(&world, &mut c);
        assert_eq!(sites(&c, b"DNAM"), vec![(16, 0x09EE7C), (32, 0x0439C0), (36, 0x03EF56)]);
        let dnam = c.rec.first(b"DNAM").unwrap();
        assert_eq!((&dnam[72..76], dnam[88]), (&(0.15f32 + 0.1).to_le_bytes()[..], 1), "FO4 draws a held beam only with a lifetime and a tracer frequency");
        {
            let mut data = vec![0u8; 52];
            let put = |d: &mut Vec<u8>, off: usize, v: [u8; 4]| d[off..off + 4].copy_from_slice(&v);
            put(&mut data, 4, 0x02518Eu32.to_le_bytes());
            put(&mut data, 12, 0x026113u32.to_le_bytes());
            put(&mut data, 24, 1.0f32.to_le_bytes());
            put(&mut data, 32, 320.0f32.to_le_bytes());
            put(&mut data, 36, 1024.0f32.to_le_bytes());
            put(&mut data, 44, 0x41u32.to_le_bytes());
            put(&mut data, 48, 1u32.to_le_bytes());
            let (world, mut c) = cand(b"EXPL", vec![Sub { sig: *b"EDID", data: b"E\0".to_vec() }, Sub { sig: *b"DATA", data }], Vec::new());
            expl(&world, &mut c);
            let d = c.rec.first(b"DATA").unwrap().to_vec();
            let f = |o: usize| f32::from_le_bytes(d[o..o + 4].try_into().unwrap());
            let u = |o: usize| u32::from_le_bytes(d[o..o + 4].try_into().unwrap());
            assert_eq!(d.len(), 84);
            assert_eq!((f(24), f(32), f(36), f(40)), (1.0, 320.0, 320.0, 1024.0));
            assert_eq!((u(48), u(52)), (0x41, 1));
            assert_eq!(sites(&c, b"DATA"), vec![(4, 0x02518E), (12, 0x026113)]);
        }
    }
}

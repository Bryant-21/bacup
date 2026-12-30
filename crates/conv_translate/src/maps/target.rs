//! The FO4 target hook, pass F after the pair's post hooks.
//!
//! What acts on raw records: IDLE drops `RELI`; NPC_ `DATA` `true` becomes the `{Marker: true}` struct;
//! ARMO/ARMA `BOD2` biped masks (an integer `BOD2`) lose FO76-only slots 55–58 (55 → 61 FX, a non-human pipboy
//! slot 60 → 61, empty → 33 BODY) and human-race armour with human hand addons gains slots 34/35; ARMA drops
//! its FO76-only model subrecords (`XFLG`, `ENLT`, `ENLS`, `AUUV`, `MODD`, `ENLM`, plus `MO2F`/`MO3F` for two
//! head-wear addons).
//!
//! Struct-key edits (NPC_ `CNFG` flags, BOOK `DNAM` `IsRecipe`, ENCH `TargetType`, LVLI `COED` curve tables,
//! ARMA `BipedModels` keys and the female-from-male model copy) match only named `Struct`/`List` values, which
//! the decoder never builds for those subrecords (they decode as bytes). A post hook that needs them writes FO4
//! bytes itself.

use crate::default::Kind;
use crate::driver::{Cand, Step};
use crate::site::{FormKey, SiteKind};
use crate::world::{Outcome, World};

const FO76_INCOMPATIBLE_FACE_BONES_ARMA_EDITOR_IDS: &[&str] = &["AAHeadwearLostHeadMirror_Storm", "AA_HeadwearSettlerWorkChief"];
const ARMA_DROP: [&[u8; 4]; 6] = [b"XFLG", b"ENLT", b"ENLS", b"AUUV", b"MODD", b"ENLM"];

const fn slot(n: u32) -> u64 {
    1 << (n - 30)
}

const DROPPED_HUMAN_SLOTS: u64 = slot(55) | slot(56) | slot(57) | slot(58);

pub fn target_step() -> Step {
    Box::new(|world, c| run(world, c))
}

pub fn run(world: &World, c: &mut Cand) -> Outcome {
    if world.config.target_game != "fo4" {
        return Outcome::KEEP;
    }
    match &c.rec.sig {
        b"IDLE" => super::retain(c, |s| s.sig != *b"RELI"),
        b"NPC_" => {
            if let Some(at) = c.rec.position(b"DATA")
                && c.kinds[at] == Kind::Bool
                && c.rec.subs[at].data == [1]
            {
                c.kinds[at] = Kind::Fitted;
            }
        }
        b"ARMO" => armo(world, c),
        b"ARMA" => arma(world, c),
        _ => {}
    }
    Outcome::KEEP
}

pub fn mentions(rec: &[u8; 4], sub: &[u8; 4]) -> bool {
    match rec {
        b"IDLE" => sub == b"RELI",
        b"NPC_" => sub == b"DATA",
        b"ARMO" => sub == b"BOD2",
        b"ARMA" => sub == b"BOD2" || ARMA_DROP.contains(&sub) || matches!(sub, b"MO2F" | b"MO3F"),
        _ => false,
    }
}

fn race(c: &Cand) -> Option<FormKey> {
    let at = c.rec.position(b"RNAM")?;
    c.rec.sites_in(at).find_map(|s| match s.kind {
        SiteKind::FormRef(k) if s.off == 0 && matches!(c.kinds[at], Kind::FormId) => Some(k),
        _ => None,
    })
}

fn fo4_or_fo76(world: &World, key: FormKey) -> bool {
    let name = world.names.name(key.plugin);
    name.eq_ignore_ascii_case("Fallout4.esm") || name.eq_ignore_ascii_case("SeventySix.esm")
}

fn is_human(world: &World, race: Option<FormKey>) -> bool {
    race.is_some_and(|k| k.local == 0x013746 && fo4_or_fo76(world, k))
}

/// Mannequins wear FO4's own armor rack parts, whose head fills slot 55.
fn is_armor_rack(world: &World, race: Option<FormKey>) -> bool {
    race.is_some_and(|k| matches!((world.names.name(k.plugin).to_ascii_lowercase().as_str(), k.local), ("dlcworkshop02.esm", 0x0008AB) | ("seventysix.esm", 0x111C04)))
}

fn mask(c: &Cand, at: usize) -> Option<u64> {
    let signed = match c.kinds[at] {
        Kind::Uint(_) => false,
        Kind::Int(_) => true,
        _ => return None,
    };
    let data = &c.rec.subs[at].data;
    let n = data.len().min(8);
    let mut b = [0u8; 8];
    b[..n].copy_from_slice(&data[..n]);
    if signed && n > 0 && data[n - 1] & 0x80 != 0 {
        return None;
    }
    Some(u64::from_le_bytes(b))
}

fn set_mask(c: &mut Cand, at: usize, value: u64) {
    let n = c.rec.subs[at].data.len().min(8);
    c.rec.subs[at].data[..n].copy_from_slice(&value.to_le_bytes()[..n]);
}

fn normalize(mask: u64, human: bool, preserve_empty: bool) -> u64 {
    let mut out = mask & !DROPPED_HUMAN_SLOTS;
    if mask & slot(55) != 0 {
        out |= slot(61);
    }
    if !human && out & slot(60) != 0 {
        out = (out & !slot(60)) | slot(61);
    }
    if out == 0 && !(preserve_empty && mask == 0) {
        out = slot(33);
    }
    out
}

fn armo(world: &World, c: &mut Cand) {
    let race = race(c);
    let human = is_human(world, race);
    let preserve_empty = race.is_some() && !human;
    let hand_addon = human
        && c.rec.sites.iter().any(|s| {
            c.rec.subs[s.sub as usize].sig == *b"MODL"
                && matches!(s.kind, SiteKind::FormRef(k) if matches!(k.local, 0x000D6C | 0x01D980 | 0x0316C7) && fo4_or_fo76(world, k))
        });
    let Some(at) = c.rec.position(b"BOD2") else { return };
    let Some(m) = mask(c, at) else { return };
    if is_armor_rack(world, race) {
        return;
    }
    let mut out = normalize(m, human, preserve_empty);
    if hand_addon {
        out |= slot(34) | slot(35);
    }
    set_mask(c, at, out);
}

fn arma(world: &World, c: &mut Cand) {
    let race = race(c);
    let human = is_human(world, race);
    // A raw ARMA has no named `MOD2`/`MOD3` struct, so "has actor model" is always false.
    if let Some(at) = c.rec.position(b"BOD2")
        && let Some(m) = mask(c, at)
        && !is_armor_rack(world, race)
    {
        set_mask(c, at, normalize(m, human, true));
    }
    let face_bones = crate::driver::collision::editor_id(&c.rec).is_some_and(|e| FO76_INCOMPATIBLE_FACE_BONES_ARMA_EDITOR_IDS.contains(&e.as_str()));
    super::retain(c, |s| !ARMA_DROP.contains(&&s.sig) && !(face_bones && matches!(&s.sig, b"MO2F" | b"MO3F")));
    male_model_from_female(c);
}

/// An addon with only a female world model (Gamebryo female-only gloves and dresses): FO4 reads the male
/// world model first, so the female group is copied in front of it as the male one.
fn male_model_from_female(c: &mut Cand) {
    const PAIRS: [(&conv_core::plugin::Sig, &conv_core::plugin::Sig); 4] = [(b"MOD3", b"MOD2"), (b"MO3T", b"MO2T"), (b"MO3F", b"MO2F"), (b"MO3S", b"MO2S")];
    let (None, Some(start)) = (c.rec.position(b"MOD2"), c.rec.position(b"MOD3")) else { return };
    let len = c.rec.subs[start..].iter().take_while(|s| PAIRS.iter().any(|(female, _)| s.sig == **female)).count();
    for i in 0..len {
        let source = start + 2 * i;
        let female = &c.rec.subs[source];
        let sig = *PAIRS.iter().find(|(f, _)| female.sig == **f).unwrap().1;
        let copy = conv_core::plugin::Sub { sig, data: female.data.clone() };
        let sites: Vec<_> = c.rec.sites_in(source).cloned().collect();
        let at = start + i;
        c.rec.insert_sub(at, copy);
        c.kinds.insert(at, c.kinds[source]);
        c.rec.sites.extend(sites.into_iter().map(|s| crate::site::Site { sub: at as u32, ..s }));
    }
}

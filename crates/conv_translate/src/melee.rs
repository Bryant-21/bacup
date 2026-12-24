//! A native FO4 melee `WEAP` built from a few source values and an audited profile of FO4 forms.
//! Oblivion's weapons are built from it: their records hold none of what FO4 melee needs.
//!
//! The output is a list of [`Part`]s (signature, bytes, kind, sites): the same four fields as the rule crates'
//! `Entry` views, which build theirs from it.

use std::borrow::Cow;

use conv_core::plugin::Sig;

use crate::default::hand::{Field, Leaf};
use crate::default::value::{fit_named, Value};
use crate::default::Kind;
use crate::site::{FormKey, Site, SiteKind};
use crate::world::World;

pub const FO4_RIGHT_HAND_EQUIP_LOCAL: u32 = 0x01_3F42;
pub const FO4_BOTH_HANDS_EQUIP_LOCAL: u32 = 0x01_3F45;
pub const FO4_UNARMED_WEAPON_EQUIP_LOCAL: u32 = 0x04_334D;

#[derive(Clone, Debug, PartialEq)]
pub struct Part {
    pub sig: Sig,
    pub data: Vec<u8>,
    pub kind: Kind,
    /// (offset, site) inside `data`.
    pub sites: Vec<(u32, SiteKind)>,
}

impl Part {
    pub fn fk(sig: &Sig, key: FormKey) -> Part {
        Part { sig: *sig, data: key.local.to_le_bytes().to_vec(), kind: Kind::FormId, sites: vec![(0, SiteKind::FormRef(key))] }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Profile {
    pub block_impact: u32,
    pub block_material: u32,
    pub keywords: &'static [u32],
    pub swing_sound: u32,
    pub idle_sound: Option<u32>,
    pub equip_sound: u32,
    pub unequip_sound: u32,
    pub impact: u32,
    pub animation_type: u64,
    pub flags: u64,
    pub animation_attack_seconds: f32,
    pub action_point_cost: f32,
    pub stagger: u64,
    pub trailing_unknowns: [u64; 4],
}

pub const ONE_HAND_PROFILE: Profile = Profile {
    block_impact: 0x0A_726B,
    block_material: 0x0A_726C,
    keywords: &[0x02_3465, 0x04_A0A4, 0x0C_F6B7, 0x09_3EB9, 0x10_C89B, 0x0F_4AEA],
    swing_sound: 0x03_C730,
    idle_sound: None,
    equip_sound: 0x24_98BB,
    unequip_sound: 0x15_26AC,
    impact: 0x01_3CAC,
    animation_type: 1,
    flags: 256,
    animation_attack_seconds: 1.117_955,
    action_point_cost: 30.0,
    stagger: 1,
    trailing_unknowns: [0, 0, 0, 0],
};

pub const TWO_HAND_PROFILE: Profile = Profile {
    block_impact: 0x0D398C,
    block_material: 0x0774C1,
    keywords: &[0x0EB4A2, 0x04A0A5, 0x10C89B],
    swing_sound: 0x094307,
    idle_sound: Some(0x24989F),
    equip_sound: 0x0C06CF,
    unequip_sound: 0x1526AC,
    impact: 0x2313F3,
    animation_type: 5,
    flags: 16 | 256,
    animation_attack_seconds: 1.764_111_9,
    action_point_cost: 20.0,
    stagger: 2,
    trailing_unknowns: [255, 255, 127, 127],
};

#[derive(Clone, Debug)]
pub struct Source {
    pub editor_id: Part,
    pub bounds: Option<Part>,
    pub display_name: Option<Part>,
    pub world_model: Option<Part>,
    pub first_person_model: Option<String>,
    pub value: u32,
    pub weight: f32,
    pub damage: u16,
}

/// A FO4 form the projection references.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Dependency {
    pub local: u32,
    pub signature: &'static str,
}

/// A named struct leaf of `DNAM`/`CRDT`.
pub(crate) enum N {
    U(u64),
    F(f32),
    K(FormKey),
}

pub fn fo4(world: &World, local: u32) -> FormKey {
    FormKey { plugin: world.names.get("Fallout4.esm").expect("fixed plugin names are interned by World::new"), local }
}

/// `row` laid out at the FO4 `WEAP` definition of `sub`.
fn fit(world: &World, sub: &Sig, row: &[(&str, N)]) -> Part {
    fit_record(world, b"WEAP", sub, row)
}

/// `row` laid out at the FO4 definition of `rec`/`sub` (source definition of `rec`/`sub` for raw target fields).
pub(crate) fn fit_record(world: &World, rec: &Sig, sub: &Sig, row: &[(&str, N)]) -> Part {
    let mut data = Vec::new();
    let mut sites = Vec::new();
    let mut shape = Vec::with_capacity(row.len());
    for (name, n) in row {
        let off = data.len();
        let (width, leaf) = match n {
            N::U(v) => {
                data.extend_from_slice(&v.to_le_bytes());
                (8, Leaf::Uint)
            }
            N::F(x) => {
                data.extend_from_slice(&x.to_le_bytes());
                (4, Leaf::Float)
            }
            N::K(k) => {
                data.extend_from_slice(&(k.local & 0x00FF_FFFF).to_le_bytes());
                sites.push(Site { sub: 0, off: off as u32, kind: SiteKind::FormRef(*k) });
                (4, Leaf::Ref)
            }
        };
        shape.push(Field { name: Cow::Owned((*name).to_string()), off, width, leaf });
    }
    let v = Value { kind: Kind::Fitted, data, sites };
    let tgt = world.target_defs.rec(rec).and_then(|r| r.first(sub).map(|i| r.def(i)));
    let src = world.source_defs.rec(rec).and_then(|r| r.first(sub).map(|i| r.def(i)));
    let Some(tgt) = tgt else {
        return Part { sig: *sub, data: v.data, kind: Kind::Fitted, sites: v.sites.into_iter().map(|s| (s.off, s.kind)).collect() };
    };
    let out = fit_named(&shape, &v, src, tgt);
    Part { sig: *sub, data: out.data, kind: Kind::Fitted, sites: out.sites.into_iter().map(|s| (s.off, s.kind)).collect() }
}

/// `KSIZ`/`KWDA` naming these FO4 keywords.
pub fn keywords(world: &World, locals: &[u32]) -> [Part; 2] {
    let keys: Vec<FormKey> = locals.iter().map(|&l| fo4(world, l)).collect();
    [
        Part { sig: *b"KSIZ", data: (keys.len() as u32).to_le_bytes().to_vec(), kind: Kind::Uint(4), sites: Vec::new() },
        Part {
            sig: *b"KWDA",
            data: keys.iter().flat_map(|k| k.local.to_le_bytes()).collect(),
            kind: Kind::FormIds,
            sites: keys.iter().enumerate().map(|(i, k)| (i as u32 * 4, SiteKind::FormRef(*k))).collect(),
        },
    ]
}

/// `MOD4`/`MO4T`: the first-person model.
pub fn first_person(model: &str) -> [Part; 2] {
    let mut mod4 = model.as_bytes().to_vec();
    mod4.push(0);
    let mut mo4t = vec![0u8; 20];
    mo4t[0] = 4;
    [Part { sig: *b"MOD4", data: mod4, kind: Kind::Str, sites: Vec::new() }, Part { sig: *b"MO4T", data: mo4t, kind: Kind::Bytes, sites: Vec::new() }]
}

fn critical_data(world: &World) -> Part {
    fit(world, b"CRDT", &[("crit_damage_mult", N::F(2.0)), ("crit_charge_bonus", N::F(1.0)), ("crit_effect", N::U(0))])
}

/// The record's new subrecords for `equip_type`.
pub fn emit_with_equip(world: &World, source: Source, profile: Profile, equip_type: u32) -> Vec<Part> {
    let dnam = target_dnam(world, &source, profile);
    let mut out = vec![source.editor_id];
    out.extend(source.bounds);
    out.extend(source.display_name);
    out.extend(source.world_model);
    out.push(Part::fk(b"ETYP", fo4(world, equip_type)));
    out.push(Part::fk(b"BIDS", fo4(world, profile.block_impact)));
    out.push(Part::fk(b"BAMT", fo4(world, profile.block_material)));
    out.extend(keywords(world, profile.keywords));
    if let Some(model) = &source.first_person_model {
        out.extend(first_person(model));
    }
    out.push(dnam);
    out.push(critical_data(world));
    out.push(Part::fk(b"INAM", fo4(world, profile.impact)));
    debug_assert!(audit(world, &out, profile, equip_type));
    out
}

pub fn dependencies(profile: Profile, equip_type: u32) -> Vec<Dependency> {
    let dep = |local, signature| Dependency { local, signature };
    let mut out = vec![dep(equip_type, "EQUP"), dep(profile.block_impact, "IPDS"), dep(profile.block_material, "MATT")];
    out.extend(profile.keywords.iter().map(|&local| dep(local, "KYWD")));
    out.push(dep(profile.swing_sound, "SNDR"));
    out.extend(profile.idle_sound.map(|local| dep(local, "SNDR")));
    out.extend([dep(profile.equip_sound, "SNDR"), dep(profile.unequip_sound, "SNDR"), dep(profile.impact, "IPDS")]);
    out
}

/// Whether every non-null reference is a FO4 form of the profile's dependency set.
pub fn audit(world: &World, parts: &[Part], profile: Profile, equip_type: u32) -> bool {
    let fallout4 = fo4(world, 0).plugin;
    let mut actual = Vec::new();
    for part in parts {
        for (_, site) in &part.sites {
            if let SiteKind::FormRef(k) = site
                && k.local != 0
            {
                if k.plugin != fallout4 {
                    return false;
                }
                actual.push(k.local);
            }
        }
    }
    actual.sort_unstable();
    let mut expected: Vec<u32> = dependencies(profile, equip_type).into_iter().map(|d| d.local).collect();
    expected.sort_unstable();
    actual == expected
}

fn target_dnam(world: &World, source: &Source, profile: Profile) -> Part {
    let z = || N::U(0);
    let k = |local| N::K(fo4(world, local));
    let idle = profile.idle_sound.map_or_else(z, k);
    fit(
        world,
        b"DNAM",
        &[
            ("ammo", z()),
            ("speed", N::F(1.0)),
            ("reload_speed", N::F(1.0)),
            ("reach", N::F(0.8)),
            ("min_range", N::F(0.0)),
            ("max_range", N::F(10.0)),
            ("attack_delay", N::F(0.0)),
            ("unused", N::F(0.0)),
            ("damage_outofrange_mult", N::F(-1.0)),
            ("on_hit", N::U(1)),
            ("skill", z()),
            ("resist", z()),
            ("flags", N::U(profile.flags)),
            ("capacity", z()),
            ("animation_type", N::U(profile.animation_type)),
            ("damage_secondary", N::F(0.0)),
            ("weight", N::F(source.weight)),
            ("value", N::U(source.value.into())),
            ("damage_base", N::U(source.damage.into())),
            ("sound_level", N::U(4)),
            ("sound_attack", k(profile.swing_sound)),
            ("sound_attack_2d", z()),
            ("sound_attack_loop", z()),
            ("sound_attack_fail", z()),
            ("sound_idle", idle),
            ("sound_equip_sound", k(profile.equip_sound)),
            ("sound_unequip_sound", k(profile.unequip_sound)),
            ("sound_fast_equip_sound", z()),
            ("accuracy_bonus", z()),
            ("animation_attack_seconds", N::F(profile.animation_attack_seconds)),
            ("unknown_u8_30", z()),
            ("unknown_u8_31", z()),
            ("action_point_cost", N::F(profile.action_point_cost)),
            ("full_power_seconds", N::F(0.0)),
            ("min_power_per_shot", N::F(0.0)),
            ("stagger", N::U(profile.stagger)),
            ("unknown_u8_36", N::U(profile.trailing_unknowns[0])),
            ("unknown_u8_37", N::U(profile.trailing_unknowns[1])),
            ("unknown_u8_38", N::U(profile.trailing_unknowns[2])),
            ("unknown_u8_39", N::U(profile.trailing_unknowns[3])),
        ],
    )
}

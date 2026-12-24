use std::collections::BTreeMap;

use conv_core::error::ConversionError;
use conv_core::plugin::Sub;
use conv_translate::driver::Cand;
use conv_translate::driver::mapper::{Mapper, MapperState};
use conv_translate::emit::Emitter;
use conv_translate::melee::{self, Part};
use conv_translate::ranged;
use conv_translate::rec::TRec;
use conv_translate::site::{FormKey, LStr, Site, SiteKind};
use conv_translate::world::{Outcome, Warning, World};
use nif_core_native::legacy_furniture::model_key;

use super::super::fields::{Entry, edit};
use super::super::named::{self, N};

type Projectiles = BTreeMap<FormKey, FormKey>;
const REGISTRY: &str = "oblivion/arrow-projectiles";
const EXPLOSION_REGISTRY: &str = "oblivion/arrow-explosions";
/// The arrow a converted bow is loaded with (Skyrim's bows take IronArrow); the bow runtime binds the stack carried.
const BASE_ARROW: &[u8] = b"Arrow1Iron";
const VENDOR_ITEM_WEAPON: u32 = 0x02_2CE8;
const CR_WEAPON_RANGED: u32 = 0x18_9348;
// Engine defaults, not in Oblivion.esm (UESP CS wiki): fArrowMaxDistance 2000, fArrowSpeedMult 1500, fArrowGravityBase 0.3.
const ARROW_MAX_DISTANCE: f32 = 2000.0;
const ARROW_SPEED_MULT: f32 = 1500.0;
const ARROW_GRAVITY: f32 = 0.3;
// FO4 sound levels; bows take the converted Skyrim bows' Silent, staffs their Normal.
const NORMAL: u32 = 1;
const SILENT: u32 = 2;
const IGNORES_NORMAL_WEAPON_RESISTANCE: u32 = 0x4000;
// PROJ.DNAM: CanBePickedUp | Supersonic, type Arrow (the converted Skyrim arrows').
const ARROW_FLAGS: u64 = 0x40 | 0x80;
const ARROW_TYPE: u64 = 0x40;
const EXPLODES: u64 = 0x2;
/// PROJ.DNAM's explosion reference.
const DNAM_EXPLOSION: u32 = 32;

pub fn lower(world: &World, c: &mut Cand) -> Outcome {
    match &c.rec.sig {
        b"WEAP" => weapon(world, c),
        b"REFR" => {
            placed(world, c);
            Outcome::KEEP
        }
        b"AMMO" => {
            let Some(projectile) = projectiles(world).and_then(|rows| rows.get(&c.source)).copied() else {
                return Outcome::fail("Oblivion arrow has no reserved projectile");
            };
            ammo(world, c, Some(projectile))
        }
        _ => Outcome::KEEP,
    }
}

pub fn validate_ammo(world: &World, c: &mut Cand) -> Outcome {
    ammo(world, c, None)
}

fn projectiles(world: &World) -> Option<&Projectiles> {
    world.registries.try_get::<Projectiles>(REGISTRY).and_then(|rows| rows.first())
}

fn base_arrow(world: &World) -> Option<FormKey> {
    world.source.form_ids(b"AMMO").iter().find_map(|&raw| {
        let record = world.source.read(raw)?;
        let editor_id = record.first(b"EDID")?;
        (record.flags & 0x20 == 0 && editor_id.strip_suffix(b"\0").unwrap_or(editor_id).eq_ignore_ascii_case(BASE_ARROW))
            .then(|| world.source_key(raw))
            .flatten()
    })
}

fn f32_at(data: &[u8], at: usize) -> f32 {
    f32::from_le_bytes(data[at..at + 4].try_into().unwrap())
}

fn u32_at(data: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(data[at..at + 4].try_into().unwrap())
}

fn exact<'a>(entries: &'a [Entry], sig: &[u8; 4], record: &str) -> Result<&'a Entry, String> {
    let mut matches = entries.iter().filter(|e| e.is(sig));
    match (matches.next(), matches.next()) {
        (Some(entry), None) => Ok(entry),
        _ => Err(format!("{record} requires exactly one {}", String::from_utf8_lossy(sig))),
    }
}

fn part(e: &Entry) -> Part {
    Part { sig: e.sig, data: e.data.clone(), kind: e.kind, sites: e.sites.clone() }
}

fn entry(p: Part) -> Entry {
    Entry { sig: p.sig, data: p.data, kind: p.kind, sites: p.sites }
}

/// The NIF stage seats an Oblivion melee WEAP's model on FO4's Weapon node under the melee basis even when its NIF names
/// no sheath node: `{"source_path": MODL}`.
pub const MELEE_MODEL: &str = "oblivion_melee_model";

fn melee_model(sig: &[u8; 4], data: Option<&[u8]>, model: Option<&[u8]>) -> Option<String> {
    let melee = *sig == *b"WEAP" && data.is_some_and(|data| data.len() == 30 && data[0] <= 3);
    model.map(conv_translate::default::zstring).filter(|model| melee && !model.is_empty())
}

fn weapon(world: &World, c: &mut Cand) -> Outcome {
    if let Some(model) = melee_model(&c.rec.sig, c.rec.first(b"DATA"), c.rec.first(b"MODL")) {
        let message = serde_json::json!({"source_path": model}).to_string();
        c.decisions.push(conv_translate::world::Decision { kind: MELEE_MODEL, message });
    }
    let result = edit(c, |entries| -> Result<Vec<Warning>, String> {
        let data = &exact(entries, b"DATA", "WEAP")?.data;
        if data.len() != 30 { return Err("Oblivion WEAP DATA requires 30 bytes".into()); }
        let kind = data[0];
        let weight = f32_at(data, 24);
        if !weight.is_finite() || weight < 0.0 { return Err("Invalid Oblivion weapon weight".into()); }
        let (value, damage) = (u32_at(data, 16), u16::from_le_bytes([data[28], data[29]]));
        // FO4 cannot recharge an item, so its weapons carry an enchantment without the TES4 charge (`ANAM`).
        let enchantment = super::enchantment(world, entries).map(|key| Part::fk(b"EITM", key));
        let mut warnings = Vec::new();
        let parts = match kind {
            0..=3 => {
                let (profile, equip) = if matches!(kind, 0 | 2) { (melee::ONE_HAND_PROFILE, melee::FO4_RIGHT_HAND_EQUIP_LOCAL) } else { (melee::TWO_HAND_PROFILE, melee::FO4_BOTH_HANDS_EQUIP_LOCAL) };
                let source = melee::Source {
                    editor_id: part(exact(entries, b"EDID", "WEAP")?),
                    bounds: entries.iter().find(|e| e.is(b"OBND")).map(part),
                    display_name: entries.iter().find(|e| e.is(b"FULL")).map(part),
                    world_model: Some(part(exact(entries, b"MODL", "WEAP")?)),
                    first_person_model: exact(entries, b"MODL", "WEAP")?.text(),
                    value,
                    weight,
                    damage,
                };
                warnings.push(Warning::new("oblivion_melee_template", "Native FO4 melee template supplies attack timing, reach and sounds (Oblivion's one- or two-handed animations play through the weapon's set); source durability and resistance bypass are not converted"));
                let mut out = melee::emit_with_equip(world, source, profile, equip);
                let after_model = out.iter().position(|p| p.sig == *b"ETYP").unwrap_or(out.len());
                out.splice(after_model..after_model, enchantment);
                out
            }
            4 | 5 => {
                let bow = kind == 5;
                let speed = f32_at(data, 4);
                let reach = f32_at(data, 8);
                if !speed.is_finite() || speed <= 0.0 || !reach.is_finite() || reach < 0.0 { return Err("Invalid Oblivion weapon speed or reach".into()); }
                let model = exact(entries, b"MODL", "WEAP")?;
                let first_person = model.text().ok_or("Oblivion WEAP MODL is not a path")?;
                let mut out = vec![part(exact(entries, b"EDID", "WEAP")?)];
                out.extend(entries.iter().find(|e| e.is(b"OBND")).map(part));
                out.extend(entries.iter().find(|e| e.is(b"FULL")).map(part));
                out.push(part(model));
                // A staff's spell: FO4 selects a staff enchantment (ENIT type 12) into the casting hand on equip.
                if !bow && enchantment.is_none() { warnings.push(Warning::new("oblivion_staff_unenchanted", "Source staff carries no enchantment to cast")); }
                out.extend(enchantment);
                let (equip, keyword) = if bow { (melee::FO4_BOTH_HANDS_EQUIP_LOCAL, VENDOR_ITEM_WEAPON) } else { (melee::FO4_RIGHT_HAND_EQUIP_LOCAL, CR_WEAPON_RANGED) };
                out.push(Part::fk(b"ETYP", melee::fo4(world, equip)));
                out.extend(melee::keywords(world, &[keyword]));
                out.extend(melee::first_person(&first_person));
                out.extend(ranged::weapon(world, &ranged::Weapon {
                    ammo: if bow { base_arrow(world) } else { None },
                    animation_type: if bow { ranged::BOW } else { ranged::STAFF },
                    speed,
                    reach,
                    min_range: 0.0,
                    max_range: if bow { ARROW_MAX_DISTANCE } else { 0.0 },
                    on_hit: 0,
                    flags: if u32_at(data, 12) != 0 { IGNORES_NORMAL_WEAPON_RESISTANCE } else { 0 },
                    weight,
                    value,
                    damage,
                    sound_level: if bow { SILENT } else { NORMAL },
                    sounds: ranged::Sounds::default(),
                    rumble: [0.0; 3],
                    projectiles: 1,
                    critical_damage_mult: ranged::BASE_CRITICAL_DAMAGE_MULT,
                    critical_effect: None,
                }));
                out
            }
            kind => return Err(format!("Unknown Oblivion weapon type {kind}")),
        };
        *entries = parts.into_iter().map(entry).collect();
        Ok(warnings)
    });
    match result {
        Ok(warnings) => {
            c.rec.flags &= !0x400;
            Outcome { warnings, ..Outcome::KEEP }
        }
        Err(error) => Outcome::fail(error),
    }
}

pub type MeshBases = rustc_hash::FxHashMap<FormKey, [f32; 4]>;
pub const MESH_BASES: &str = "oblivion/weapon-mesh-bases";

/// The weapon basis each placeable base's model gets from the NIF stage. A model is seated for every base showing it: a few
/// STAT, ACTI and MISC show weapon meshes.
pub fn read_mesh_bases(world: &World, roots: &[&std::path::Path]) -> MeshBases {
    let melee: std::collections::BTreeSet<String> = world.source.form_ids(b"WEAP").iter()
        .filter_map(|&raw| world.source.read(raw))
        .filter_map(|record| melee_model(&record.sig, record.first(b"DATA"), record.first(b"MODL")))
        .map(|model| model_key(&model))
        .collect();
    let mut seats: BTreeMap<String, Option<[f32; 4]>> = BTreeMap::new();
    let mut bases = MeshBases::default();
    for &raw in super::MODEL_SIGNATURES.iter().flat_map(|sig| world.source.form_ids(sig)) {
        let Some(record) = world.source.read(raw) else { continue };
        let Some(model) = record.first(b"MODL").map(|model| model_key(&conv_translate::default::zstring(model))) else { continue };
        // shortcut: besides melee and WEAP models only the weapons and staffs folders are read, where every sheath-marked
        // Oblivion NIF lives; read every model if a source adds one elsewhere.
        if record.sig != *b"WEAP" && !melee.contains(&model) && !model.starts_with("weapons/") && !model.starts_with("staffs/") {
            continue;
        }
        let seat = *seats.entry(model).or_insert_with_key(|model| {
            let path = roots.iter().map(|root| root.join("meshes").join(model)).find(|path| source_vfs::is_file(&path))?;
            let nif = nif_core_native::model::NifFile::from_bytes_raw_arrays(&source_vfs::read(path).ok()?, None).ok()?;
            Some(nif_core_native::skyrim_weapon::oblivion_weapon_seat(&nif, melee.contains(model))?.3)
        });
        // A baked Unreal model replaces the Oblivion NIF, and with it the basis.
        let key = world.source_key(raw).filter(|key| !super::model_bindings(world).is_some_and(|models| models.contains_key(key)));
        if let (Some(basis), Some(key)) = (seat, key) {
            bases.insert(key, basis);
        }
    }
    bases
}

type M3 = [[f64; 3]; 3];

fn placement([x, y, z]: [f64; 3]) -> M3 {
    let [(sx, cx), (sy, cy), (sz, cz)] = [x, y, z].map(f64::sin_cos);
    [
        [cz * cy, sz * cy, -sy],
        [cz * sy * sx - sz * cx, sz * sy * sx + cz * cx, cy * sx],
        [cz * sy * cx + sz * sx, sz * sy * cx - cz * sx, cy * cx],
    ]
}

fn angles(m: M3) -> [f64; 3] {
    let cos_y = m[1][2].hypot(m[2][2]);
    let y = (-m[0][2]).atan2(cos_y);
    if cos_y > 1e-9 {
        [m[1][2].atan2(m[2][2]), y, m[0][1].atan2(m[0][0])]
    } else {
        // Gimbal lock: only x - z (or x + z) is determined; z takes it all.
        [0.0, y, (-m[1][0]).atan2(m[1][1])]
    }
}

/// FO4 shows a WEAP's one model both in the hand and where it lies, so a placed Oblivion weapon shows its mesh under the basis
/// that seats it in the hand. The ref takes that basis's inverse, `placement(out) · basis = placement(source)`, so the mesh
/// lies as Oblivion placed it. The basis node has no translation, so the position stands.
fn placed(world: &World, c: &mut Cand) {
    let Some(name) = c.rec.position(b"NAME") else { return };
    let bases = world.registries.try_get::<MeshBases>(MESH_BASES).and_then(|rows| rows.first());
    let Some(basis) = c.rec.sites_in(name).find_map(|site| match site.kind {
        SiteKind::FormRef(base) if site.off == 0 => bases?.get(&base).copied(),
        _ => None,
    }) else {
        return;
    };
    let Some(at) = c.rec.position(b"DATA").filter(|&at| c.rec.subs[at].data.len() == 24) else { return };
    let data = &mut c.rec.subs[at].data;
    let source = placement([12, 16, 20].map(|offset| f64::from(f32_at(data, offset))));
    let basis = nif_core_native::skyrim_weapon::quat_matrix(basis).map(|row| row.map(f64::from));
    // basis is a rotation, so its inverse is its transpose: out = source · basisᵀ.
    let out: M3 = std::array::from_fn(|i| std::array::from_fn(|j| (0..3).map(|k| source[i][k] * basis[j][k]).sum()));
    for (offset, angle) in [12, 16, 20].into_iter().zip(angles(out)) {
        data[offset..offset + 4].copy_from_slice(&(angle as f32).to_le_bytes());
    }
}

fn ammo(world: &World, c: &mut Cand, projectile: Option<FormKey>) -> Outcome {
    let result = edit(c, |entries| -> Result<(), String> {
        let data = &exact(entries, b"DATA", "AMMO")?.data;
        if data.len() != 18 { return Err("Oblivion AMMO DATA requires 18 bytes".into()); }
        let speed = f32_at(data, 0);
        // DATA: speed f32, flags u8 (+3 unused), value u32, weight f32, damage u16.
        let weight = f32_at(data, 12);
        if !speed.is_finite() || speed <= 0.0 || !weight.is_finite() || weight < 0.0 { return Err("Invalid Oblivion arrow speed or weight".into()); }
        let [inventory, dnam] = ranged::ammo(world, u32_at(data, 8), weight, projectile, data[4] & 1, f32::from(u16::from_le_bytes([data[16], data[17]])));
        let mut out = vec![exact(entries, b"EDID", "AMMO")?.clone(), Entry::bytes(b"OBND", &[0; 12])];
        out.extend(entries.iter().find(|e| e.is(b"FULL")).cloned());
        out.push(exact(entries, b"MODL", "AMMO")?.clone());
        out.extend([entry(inventory), entry(dnam)]);
        *entries = out;
        Ok(())
    });
    result.map_or_else(Outcome::fail, |()| Outcome::KEEP)
}

pub fn seed(world: &mut World, state: &mut MapperState) -> Result<usize, ConversionError> {
    let arrows: Vec<_> = world
        .source
        .form_ids(b"AMMO")
        .iter()
        .filter_map(|&raw| {
            let record = world.source.read(raw).filter(|record| record.flags & 0x20 == 0)?;
            Some((world.source_key(raw)?, record.first(b"ENAM").is_some_and(|ench| ench != [0; 4])))
        })
        .collect();
    state.reserved.extend(world.source.all_form_ids().map(|raw| raw & 0x00ff_ffff));
    let mut mapper = Mapper { state, map: &mut world.mapper };
    let (mut projectiles, mut explosions) = (Projectiles::new(), Projectiles::new());
    for (arrow, enchanted) in arrows {
        let identity = super::source_form(&world.names, arrow).to_string();
        let mut reserve = |kind: &str| super::keyed(&mut world.names, &mut mapper, kind, &identity).and_then(|key| match key.local {
            0..=0x00ff_ffff => Ok(key),
            _ => Err(ConversionError::InvalidData("Oblivion arrow projectiles exhausted output FormIDs".into())),
        });
        projectiles.insert(arrow, reserve("PROJ.ob")?);
        if enchanted { explosions.insert(arrow, reserve("EXPL.ob_arrow")?); }
    }
    let count = projectiles.len();
    world.registries.insert(REGISTRY, vec![projectiles]);
    world.registries.insert(EXPLOSION_REGISTRY, vec![explosions]);
    Ok(count)
}

/// FO4 ammunition carries no enchantment; the arrow's explosion does, as in Fallout4.esm's DNPrimeBeamExplosion: no damage,
/// model or sound, and a radius that reaches little more than the struck target.
fn arrow_explosion(arrow: &str, ench: FormKey) -> (Vec<Sub>, [Site; 1]) {
    let mut data = vec![0u8; 84];
    data[36..40].copy_from_slice(&32f32.to_le_bytes()); // outer radius
    data[48] = 0x43; // world orientation, no screen effect
    data[52] = SILENT as u8;
    let subs = vec![
        Sub { sig: *b"EDID", data: format!("{arrow}Explosion\0").into_bytes() },
        Sub { sig: *b"OBND", data: vec![0; 12] },
        Sub { sig: *b"EITM", data: vec![0; 4] },
        Sub { sig: *b"DATA", data },
    ];
    (subs, [Site { sub: 2, off: 0, kind: SiteKind::FormRef(ench) }])
}

#[derive(serde::Serialize)]
struct Catalog {
    version: u32,
    source_game: &'static str,
    weapons: Vec<ranged::CatalogWeapon>,
    ammunition: Vec<ranged::CatalogAmmo>,
}
const CATALOG_REGISTRY: &str = "oblivion/weapons-catalog";

pub fn catalog_json(world: &World) -> Option<Vec<u8>> {
    world.registries.try_get::<Vec<u8>>(CATALOG_REGISTRY).and_then(|rows| rows.first()).cloned()
}

pub fn emit(world: &mut World, out: &mut conv_core::world::World, emitter: &mut Emitter) -> Result<usize, ConversionError> {
    let Some(projectiles) = projectiles(world) else { return Ok(0) };
    let explosions = world.registries.try_get::<Projectiles>(EXPLOSION_REGISTRY).and_then(|rows| rows.first());
    let mut count = 0;
    let key = |target: &FormKey| super::magic::form_key(world, *target);
    let written = |out: &mut conv_core::world::World, target: &FormKey, sig: &[u8; 4]| {
        let named = out.from_named(&(world.names.name(target.plugin).into(), target.local));
        out.record(named).is_some_and(|record| record.sig == *sig)
    };
    let mut ammunition = Vec::new();
    for (source, projectile) in projectiles {
        let Some(owner) = world.mapper.get(source) else { continue };
        let owner_key = out.from_named(&(world.names.name(owner.plugin).into(), owner.local));
        let Some(arrow) = out.record(owner_key).filter(|record| record.sig == *b"AMMO") else { continue };
        let index = world
            .source
            .masters
            .iter()
            .position(|name| name.eq_ignore_ascii_case(world.names.name(source.plugin)))
            .unwrap_or(world.source.masters.len()) as u32;
        let record = world.source.read((index << 24) | source.local).ok_or_else(|| ConversionError::Missing("Oblivion arrow source".into()))?;
        let data = record.first(b"DATA").filter(|data| data.len() == 18).ok_or_else(|| ConversionError::InvalidData("Oblivion AMMO DATA requires 18 bytes".into()))?;
        let text = |sig| record.first(sig).map(conv_translate::default::zstring).unwrap_or_default();
        let explosion = explosions.and_then(|rows| rows.get(source)).copied().and_then(|explosion| {
            let ench = world.source_key(u32::from_le_bytes(record.first(b"ENAM")?.try_into().ok()?))?;
            let ench = world.mapper.get(&ench).copied().filter(|ench| written(out, ench, b"ENCH"))?;
            Some((explosion, ench))
        });
        if let Some((explosion, ench)) = explosion {
            let head = TRec { sig: *b"EXPL", key: explosion, flags: 0, version_control: 0, form_version: 131, version2: 0, subs: Vec::new(), sites: Vec::new(), warnings: Vec::new() };
            let (subs, sites) = arrow_explosion(&text(b"EDID"), ench);
            out.try_add(emitter.bind(&world.names, &head, subs, &sites))?;
        }
        let dnam = named::fit(world, b"PROJ", b"DNAM", &[
            ("flags", N::Uint(ARROW_FLAGS | if explosion.is_some() { EXPLODES } else { 0 })),
            ("type", N::Uint(ARROW_TYPE)),
            ("gravity", N::Float(ARROW_GRAVITY)),
            ("speed", N::Float(ARROW_SPEED_MULT * f32_at(data, 0))),
            ("range", N::Float(60_000.0)),
            ("fade_duration", N::Float(5.0)),
            ("impact_force", N::Float(1.0)),
            ("collision_radius", N::Float(0.5)),
            ("relaunch_interval", N::Float(0.25)),
            ("light", N::Uint(0)), ("muzzle_flash_light", N::Uint(0)), ("explosion_alt_trigger_proximity", N::Float(0.0)),
            ("explosion_alt_trigger_timer", N::Float(0.0)), ("explosion", N::Uint(0)), ("sound", N::Uint(0)), ("muzzle_flash_duration", N::Float(0.0)),
            ("sound_countdown", N::Uint(0)), ("sound_disable", N::Uint(0)), ("default_weapon_source", N::Uint(0)), ("cone_spread", N::Float(0.0)),
            ("lifetime", N::Float(0.0)), ("decal_data", N::Uint(0)), ("collision_layer", N::Uint(0)), ("tracer_frequency", N::Uint(0)), ("vats_projectile", N::Uint(0)),
        ]);
        let mut subs = vec![
            Sub { sig: *b"EDID", data: format!("{}Projectile\0", text(b"EDID")).into_bytes() },
            Sub { sig: *b"OBND", data: arrow.first(b"OBND").map_or_else(|| vec![0; 12], <[u8]>::to_vec) },
        ];
        let mut sites = Vec::new();
        let name = text(b"FULL");
        if !name.is_empty() {
            sites.push(Site { sub: subs.len() as u32, off: 0, kind: SiteKind::LStr(LStr::Text(name)) });
            subs.push(Sub { sig: *b"FULL", data: vec![0; 4] });
        }
        subs.extend(arrow.first(b"MODL").map(|model| Sub { sig: *b"MODL", data: model.to_vec() }));
        if let Some((explosion, _)) = explosion {
            sites.push(Site { sub: subs.len() as u32 + 1, off: DNAM_EXPLOSION, kind: SiteKind::FormRef(explosion) });
        }
        subs.extend([
            Sub { sig: *b"DATA", data: Vec::new() },
            Sub { sig: *b"DNAM", data: dnam.data },
            Sub { sig: *b"NAM1", data: vec![0] },
            Sub { sig: *b"VNAM", data: NORMAL.to_le_bytes().to_vec() },
        ]);
        let head = TRec { sig: *b"PROJ", key: *projectile, flags: 0, version_control: 0, form_version: 131, version2: 0, subs: Vec::new(), sites: Vec::new(), warnings: Vec::new() };
        out.try_add(emitter.bind(&world.names, &head, subs, &sites))?;
        count += 1;
        ammunition.push(ranged::CatalogAmmo { ammo: key(owner), non_bolt: true, damage: f32::from(u16::from_le_bytes([data[16], data[17]])), projectile: key(projectile) });
    }
    let mut weapons = Vec::new();
    for &raw in world.source.form_ids(b"WEAP") {
        let Some(kind) = world.source.read(raw).and_then(|r| r.first(b"DATA").filter(|d| d.len() == 30).map(|d| d[0])) else { continue };
        let animation_type = match kind { 5 => ranged::BOW, 4 => ranged::STAFF, _ => continue };
        let Some(target) = world.source_key(raw).and_then(|source| world.mapper.get(&source)) else { continue };
        if written(out, target, b"WEAP") {
            weapons.push(ranged::CatalogWeapon { weapon: key(target), animation_type, dwarven_crossbow: false });
        }
    }
    weapons.sort_by(|a, b| a.weapon.cmp(&b.weapon));
    ammunition.sort_by(|a, b| a.ammo.cmp(&b.ammo));
    if !weapons.is_empty() || !ammunition.is_empty() {
        let catalog = serde_json::to_vec_pretty(&Catalog { version: 1, source_game: "oblivion", weapons, ammunition }).map_err(ConversionError::external)?;
        world.registries.insert(CATALOG_REGISTRY, vec![catalog]);
    }
    Ok(count)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use conv_core::plugin::{Plugin, Rec};
    use conv_translate::default::Decoder;
    use conv_translate::world::RunConfig;
    use nif_core_native::model::NifFile;
    use nif_core_native::skyrim_weapon::quat_matrix;
    use nif_core_native::tes_shield::{OBLIVION_BOW_BASIS, OBLIVION_MELEE_BASIS, OBLIVION_STAFF_BASIS};

    fn mul(a: M3, b: M3) -> M3 {
        std::array::from_fn(|i| std::array::from_fn(|j| (0..3).map(|k| a[i][k] * b[k][j]).sum()))
    }

    fn basis_matrix(basis: [f32; 4]) -> M3 {
        quat_matrix(basis).map(|row| row.map(f64::from))
    }

    fn close(a: M3, b: M3, tolerance: f64) -> bool {
        (0..3).all(|i| (0..3).all(|j| (a[i][j] - b[i][j]).abs() < tolerance))
    }

    const HALF_PI: f64 = std::f64::consts::FRAC_PI_2;
    const ANGLES: [[f64; 3]; 7] = [
        [0.0, 0.0, 0.0],
        [0.3, -0.4, 2.0],
        [-1.2, 0.1, -3.0],
        [0.0, 0.0, std::f64::consts::PI],
        [0.7, HALF_PI - 1e-4, -2.2],
        [-2.9, -HALF_PI + 1e-4, 1.1],
        [1.0, HALF_PI, 0.5],
    ];

    #[test]
    fn placement_is_the_engines_ref_rotation_and_angles_invert_it() {
        let rx = |a: f64| [[1.0, 0.0, 0.0], [0.0, a.cos(), a.sin()], [0.0, -a.sin(), a.cos()]];
        let ry = |a: f64| [[a.cos(), 0.0, -a.sin()], [0.0, 1.0, 0.0], [a.sin(), 0.0, a.cos()]];
        let rz = |a: f64| [[a.cos(), a.sin(), 0.0], [-a.sin(), a.cos(), 0.0], [0.0, 0.0, 1.0]];
        for [x, y, z] in ANGLES {
            assert!(close(placement([x, y, z]), mul(mul(rx(x), ry(y)), rz(z)), 1e-12), "{x} {y} {z}");
            assert!(close(placement(angles(placement([x, y, z]))), placement([x, y, z]), 1e-9), "{x} {y} {z}");
        }
    }

    fn sub(sig: &[u8; 4], data: Vec<u8>) -> conv_core::plugin::Sub {
        conv_core::plugin::Sub { sig: *sig, data }
    }

    fn world(records: &[Rec]) -> World {
        let plugin = Arc::new(Plugin::from_records("Oblivion.esm", &[], records).unwrap());
        let config = RunConfig { source_game: "oblivion".into(), target_game: "fo4".into(), output_plugin: "Oblivion.esm".into(), target_localized: false };
        World::new(config, plugin, false, Default::default(), vec![], vec![]).unwrap()
    }

    fn place(basis: Option<[f32; 4]>, at: [f32; 3], angles: [f64; 3]) -> Vec<u8> {
        let base = Rec { sig: *b"WEAP", form_id: 0x801, flags: 0, version_control: 0, form_version: 0, version2: 0, subs: vec![] };
        let data = at.into_iter().chain(angles.map(|a| a as f32)).flat_map(f32::to_le_bytes).collect();
        let refr = Rec { sig: *b"REFR", form_id: 0x802, flags: 0, version_control: 0, form_version: 0, version2: 0,
            subs: vec![sub(b"NAME", 0x801u32.to_le_bytes().to_vec()), sub(b"DATA", data)] };
        let mut world = world(&[base, refr.clone()]);
        let bases: MeshBases = basis.map(|basis| (world.source_key(0x801).unwrap(), basis)).into_iter().collect();
        world.registries.insert(MESH_BASES, vec![bases]);
        let decoded = Decoder::new(&world).decode(&world, &refr);
        let mut c = Cand::new(decoded.trec.key, decoded.trec, decoded.kinds);
        assert_eq!(lower(&world, &mut c).verdict, conv_translate::world::Verdict::Keep);
        c.rec.first(b"DATA").unwrap().to_vec()
    }

    #[test]
    fn placed_weapon_meshes_turn_back_by_their_basis() {
        let at = [1024.5, -77.25, 300.0];
        for basis in [OBLIVION_MELEE_BASIS, OBLIVION_STAFF_BASIS, OBLIVION_BOW_BASIS] {
            for source in ANGLES {
                let data = place(Some(basis), at, source);
                let out = [12, 16, 20].map(|offset| f64::from(f32_at(&data, offset)));
                let seated = mul(placement(out), basis_matrix(basis));
                let expected = placement(source.map(|a| f64::from(a as f32)));
                assert!(close(seated, expected, 1e-5), "{basis:?} at {source:?}: {seated:?} != {expected:?}");
                assert_eq!(data[..12], at.into_iter().flat_map(f32::to_le_bytes).collect::<Vec<_>>(), "the position stands");
            }
        }
        let source = [0.3, -0.4, 2.0];
        let unchanged: Vec<u8> = at.into_iter().chain(source.map(|a| a as f32)).flat_map(f32::to_le_bytes).collect();
        assert_eq!(place(None, at, source), unchanged, "a mesh the NIF stage seats under no basis keeps its angles");
    }

    #[test]
    fn melee_weapons_flag_their_model_for_the_nif_stage() {
        let decisions = |kind: u8, model: &str| {
            let mut data = vec![0; 30];
            data[0] = kind;
            let weapon = Rec { sig: *b"WEAP", form_id: 0x801, flags: 0, version_control: 0, form_version: 0, version2: 0,
                subs: vec![sub(b"MODL", format!("{model}\0").into_bytes()), sub(b"DATA", data)] };
            let world = world(&[weapon.clone()]);
            let decoded = Decoder::new(&world).decode(&world, &weapon);
            let mut c = Cand::new(decoded.trec.key, decoded.trec, decoded.kinds);
            lower(&world, &mut c);
            c.decisions.into_iter().map(|d| (d.kind, d.message)).collect::<Vec<_>>()
        };
        for kind in 0..=3 {
            assert_eq!(decisions(kind, r"Clutter\Farm\Hoe01.NIF"), [(MELEE_MODEL, r#"{"source_path":"Clutter\\Farm\\Hoe01.NIF"}"#.to_string())]);
        }
        assert!(decisions(4, r"Weapons\Staff\Staff01.NIF").is_empty(), "staffs keep their own rule");
        assert!(decisions(5, r"Weapons\Bow\Bow01.NIF").is_empty(), "bows keep their own rule");
    }

    #[test]
    fn melee_weapons_take_the_animation_type_their_set_keys_on() {
        for (kind, animation_type) in [(0u8, 1u8), (1, 5), (2, 1), (3, 5)] {
            let mut data = vec![0; 30];
            data[0] = kind;
            data[24..28].copy_from_slice(&15.0f32.to_le_bytes());
            let weapon = Rec { sig: *b"WEAP", form_id: 0x801, flags: 0, version_control: 0, form_version: 0, version2: 0,
                subs: vec![sub(b"EDID", b"WeapIronLongsword\0".to_vec()), sub(b"MODL", b"Weapons\\Iron\\Longsword.NIF\0".to_vec()), sub(b"DATA", data)] };
            let world = world(&[weapon.clone()]);
            let decoded = Decoder::new(&world).decode(&world, &weapon);
            let mut c = Cand::new(decoded.trec.key, decoded.trec, decoded.kinds);
            let outcome = lower(&world, &mut c);
            assert_eq!(outcome.verdict, conv_translate::world::Verdict::Keep, "Oblivion type {kind}");
            assert_eq!(c.rec.first(b"DNAM").map(|dnam| dnam[54]), Some(animation_type), "Oblivion type {kind}");
            let template = outcome.warnings.iter().find(|warning| warning.kind == "oblivion_melee_template").unwrap();
            assert!(template.detail.contains("animations play through the weapon's set"), "{}", template.detail);
        }
    }

    fn env_path(name: &str) -> std::path::PathBuf {
        std::path::PathBuf::from(std::env::var(name).unwrap_or_else(|_| panic!("{name}")))
    }

    #[test]
    #[ignore = "requires the regen's source plugin (OBLIVION_SOURCE_DATA) and the extracted Oblivion meshes (MODKIT_REPO_ROOT)"]
    fn record_side_basis_matches_every_oblivion_weapon_nif() {
        let extracted = env_path("MODKIT_REPO_ROOT").join("extracted/oblivionremastered");
        let world = World::new(
            RunConfig { source_game: "oblivion".into(), target_game: "fo4".into(), output_plugin: "Oblivion.esm".into(), target_localized: false },
            Arc::new(Plugin::open(&env_path("OBLIVION_SOURCE_DATA")).unwrap()), false, Default::default(), vec![], vec![],
        ).unwrap();
        let bases = read_mesh_bases(&world, &[&extracted]);
        let plugin = &world.source;
        let melee: std::collections::BTreeSet<String> = plugin.form_ids(b"WEAP").iter()
            .filter_map(|&raw| { let record = plugin.read(raw)?; melee_model(&record.sig, record.first(b"DATA"), record.first(b"MODL")) })
            .map(|model| model_key(&model))
            .collect();
        let mut sheathless = Vec::new();
        let mesh = |model: &str| extracted.join("meshes").join(model_key(model));
        let text = |record: &Rec, sig: &[u8; 4]| record.first(sig).map(conv_translate::default::zstring).filter(|path| !path.is_empty());
        let (mut placeable, mut weapons, mut missing) = (0, 0, Vec::new());
        let (mut seated, mut mismatches) = (BTreeMap::<String, usize>::new(), Vec::new());
        let mut seats = BTreeMap::<String, Option<Option<[f32; 4]>>>::new();
        for sig in super::super::MODEL_SIGNATURES {
            for &raw in plugin.form_ids(sig) {
                let record = plugin.read(raw).unwrap();
                let Some(model) = text(&record, b"MODL").filter(|_| record.flags & 0x20 == 0) else { continue };
                placeable += 1;
                weapons += usize::from(*sig == *b"WEAP");
                let label = format!("{} {raw:08X} {} {model}", String::from_utf8_lossy(sig), text(&record, b"EDID").unwrap_or_default());
                let flagged = melee.contains(&model_key(&model));
                let seat = *seats.entry(model_key(&model)).or_insert_with(|| {
                    let bytes = source_vfs::read(mesh(&model)).ok()?;
                    // The rule only seats a NIF that names a sheath node, or a flagged one; the rest need no parse.
                    let lower = bytes.to_ascii_lowercase();
                    let named = [&b"sideweapon"[..], b"backweapon"].iter().any(|needle| lower.windows(needle.len()).any(|w| w == *needle));
                    let seat = (named || flagged).then(|| nif_core_native::skyrim_weapon::oblivion_weapon_seat(&NifFile::from_bytes(&bytes, None).unwrap(), flagged)).flatten();
                    if flagged && !named {
                        sheathless.push(format!("{model}: Prn {:?}, parent {:?}", seat.map(|seat| seat.0), seat.map(|seat| seat.1)));
                    }
                    Some(seat.map(|seat| seat.3))
                });
                let Some(nif_side) = seat else {
                    missing.push(label);
                    continue;
                };
                let record_side = world.source_key(raw).and_then(|key| bases.get(&key)).copied();
                if nif_side.is_some() {
                    *seated.entry(String::from_utf8_lossy(sig).into_owned()).or_default() += 1;
                }
                if record_side != nif_side {
                    mismatches.push(format!("{label}: record {record_side:?}, NIF {nif_side:?}"));
                }
            }
        }
        let (mut shields, mut ground_variants, mut own_world_models, mut shield_world_bases) = (0, 0, 0, Vec::new());
        for &raw in plugin.form_ids(b"ARMO") {
            let record = plugin.read(raw).unwrap();
            let shield = record.first(b"BMDT").is_some_and(|bmdt| bmdt.len() == 4 && u16::from_le_bytes([bmdt[0], bmdt[1]]) & (1 << 13) != 0);
            if record.flags & 0x20 != 0 || !shield {
                continue;
            }
            shields += 1;
            let worn: Vec<_> = [b"MODL", b"MOD3"].into_iter().filter_map(|sig| text(&record, sig)).map(|path| model_key(&path)).collect();
            let Some(ground) = text(&record, b"MOD2").or_else(|| text(&record, b"MODL")).or_else(|| text(&record, b"MOD3")) else { continue };
            let female = text(&record, b"MOD4").unwrap_or_else(|| ground.clone());
            for world_model in [ground, female] {
                // A world model the worn one shares converts as a `_ground` variant, its Prn stripped.
                if worn.contains(&model_key(&world_model)) {
                    ground_variants += 1;
                    continue;
                }
                own_world_models += 1;
                let Ok(nif) = NifFile::load(mesh(&world_model)) else {
                    missing.push(format!("ARMO {raw:08X} world model {world_model}"));
                    continue;
                };
                if nif_core_native::tes_shield::is_shield(&nif) {
                    shield_world_bases.push(format!("{raw:08X} {} {world_model}", text(&record, b"EDID").unwrap_or_default()));
                }
            }
        }
        println!("{placeable} placeable bases with a model ({weapons} WEAP), {} without their NIF, first: {:#?}", missing.len(), &missing[..missing.len().min(10)]);
        println!("{} seated by the NIF stage: {seated:?}; {} melee models, those naming no sheath node: {sheathless:#?}", seated.values().sum::<usize>(), melee.len());
        println!("{} record/NIF basis mismatches: {mismatches:#?}", mismatches.len());
        println!("{shields} shields: {ground_variants} world models are `_ground` variants, {own_world_models} their own NIF, {} of those with the shield basis: {shield_world_bases:#?}", shield_world_bases.len());
        assert!(mismatches.is_empty() && shield_world_bases.is_empty());
    }
}

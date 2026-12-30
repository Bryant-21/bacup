//! FO3/FNV environmental radiation on FO4. A placed ref with `XRAD` (rads per second at its centre) and `XRDS` (radius in
//! units) irradiates the player around it; FO4 drops `XRAD`, so nothing did. FO4 irradiates through placed hazards: each ref
//! gets a `PHZD` at its position, each distinct dose and radius a `HAZD` (radius in feet, tapering linearly to nothing at
//! the edge, affecting the player only), and each dose a spell cloned from `Fallout4.esm` `RadiationHazardLight` with its
//! effects scaled from that spell's 10 rads/s. The hazard keeps the ref's enable parent; a persistent ref without one
//! becomes its parent, so a script enabling or disabling the ref switches the radiation with it.
//!
//! A FO3/FNV swimmer or wader gains the rads of the water's drink spell (`XNAM`) times `fSwimRadiationDamageMult` /
//! `fWadeRadiationDamageMult` (0.1) per second. FO4 casts a water's contact spell (`YNAM`) on actors in it, so each
//! irradiated water gets one cloned from `Fallout4.esm` `WaterRadiationHazard` at that rate, limited to the player.
//!
//! FO4's Survival learns that the player drank from a sink, a fountain or a pool only through an effect in the drink spell,
//! so each drink spell gets the clean or the dirty one.

use conv_core::engine::{Report, RuleFactory, RuleSet, RunContext};
use conv_core::error::ConversionError;
use conv_core::plugin::Rec;
use conv_core::world::{FormKey, World};
use rustc_hash::FxHashSet;

use crate::creature::radiation::{setting, source_settings};
use crate::radio::zstring;
use crate::speech::new_rec;

pub const CONVERT_LEGACY_RADIATION: RuleFactory = RuleFactory { name: "convert_legacy_radiation", build };

const FALLOUT4: &str = "Fallout4.esm";
/// `Fallout4.esm` `RadiationHazardLight` and `WaterRadiationHazard`: 10 rads/s each.
const HAZARD_SPELL_TEMPLATE: u32 = 0x09_252C;
const WATER_SPELL_TEMPLATE: u32 = 0x02_3F1B;
/// `Fallout4.esm` `HC_DrinkWaterEffect` and `HC_DrinkDirtyWaterEffect`.
const DRINK_CLEAN_EFFECT: u32 = 0x00_0889;
const DRINK_DIRTY_EFFECT: u32 = 0x24_9F4D;
const TEMPLATE_RADS: f32 = 10.0;
const RADS: u32 = 0x2E1;
const PLAYER_REF: u32 = 0x14;
/// FO4 `MGEF` `DATA`: flags at 0 (`Detrimental` 4), actor value at 68.
const MGEF_DETRIMENTAL: u32 = 0x4;
const MGEF_ACTOR_VALUE: usize = 68;
/// FO4 `HAZD` radii are in feet: `RadiationHazardLight256` has radius 12.
const FEET_PER_UNIT: f32 = 3.0 / 64.0;
const TARGET_INTERVAL: f32 = 0.3;
const HAZD_AFFECTS_PLAYER_ONLY: u32 = 0x1;
const HAZD_TAPER_BY_PROXIMITY: u32 = 0x20;
const HAZARD_MODEL: &str = "Markers\\RadiationMarker.nif";
const FLAG_DELETED: u32 = 0x20;
const FLAG_PERSISTENT: u32 = 0x400;
const FLAG_INITIALLY_DISABLED: u32 = 0x800;
const WATR_AFTER_YNAM: &[[u8; 4]] = &[*b"INAM", *b"DATA", *b"DNAM", *b"GNAM", *b"NAM0", *b"NAM1", *b"NAM2", *b"NAM3", *b"NAM4"];

fn build(run: &RunContext<'_>) -> Result<Option<Box<dyn RuleSet>>, ConversionError> {
    let game = if run.is_pair("fo3", "fo4") {
        "FO3"
    } else if run.is_pair("fnv", "fo4") {
        "FNV"
    } else {
        return Ok(None);
    };
    Ok(Some(Box::new(Rules { game })))
}

struct Rules {
    game: &'static str,
}

#[derive(Default)]
struct Stats {
    refs: usize,
    unplaced: usize,
    hazards: FxHashSet<u32>,
    spells: FxHashSet<u32>,
    waters: usize,
    water_spells: FxHashSet<u32>,
    drinks: usize,
}

impl RuleSet for Rules {
    fn run(&self, world: &mut World<'_>) -> Report {
        let name = CONVERT_LEGACY_RADIATION.name;
        let mut report = Report::default();
        if world.target.masters.first().is_none_or(|m| !m.eq_ignore_ascii_case(FALLOUT4)) {
            report.fail(name, "the cloned Fallout4.esm spells need Fallout4.esm as the first master".into());
            return report;
        }
        let [Some(hazard_template), Some(water_template)] = [HAZARD_SPELL_TEMPLATE, WATER_SPELL_TEMPLATE].map(|local| fo4_record(world, local)) else {
            report.fail(name, "Fallout4.esm RadiationHazardLight or WaterRadiationHazard is missing".into());
            return report;
        };
        let settings = source_settings(world);
        let multiplier = match ["fSwimRadiationDamageMult", "fWadeRadiationDamageMult"].map(|s| setting(&settings, s, 0.1)) {
            [Ok(swim), Ok(wade)] => swim.max(wade),
            [Err(error), _] | [_, Err(error)] => return crate::failed(report, name, error),
        };
        let mut stats = Stats::default();
        if let Err(error) = place_hazards(world, self.game, &hazard_template, &mut stats) {
            return crate::failed(report, name, error);
        }
        if let Err(error) = irradiate_waters(world, self.game, &water_template, multiplier, &mut stats) {
            return crate::failed(report, name, error);
        }
        stats.drinks = quench_thirst(world);
        report.added(name, stats.refs + stats.hazards.len() + stats.spells.len() + stats.water_spells.len());
        report.changed(name, stats.waters + stats.drinks);
        report.message(
            name,
            format!(
                "radiation: {} refs -> PHZD ({} HAZD, {} spells), {} without a placed ref; {} irradiated WATR ({} contact spells), {} drink spells quench thirst",
                stats.refs,
                stats.hazards.len(),
                stats.spells.len(),
                stats.unplaced,
                stats.waters,
                stats.water_spells.len(),
                stats.drinks
            ),
        );
        report
    }
}

fn u32_at(data: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(data.get(at..at + 4)?.try_into().ok()?))
}

fn f32_at(data: &[u8], at: usize) -> Option<f32> {
    u32_at(data, at).map(f32::from_bits).filter(|v| v.is_finite())
}

fn fo4_record(world: &World<'_>, local: u32) -> Option<Rec> {
    world.record(FormKey { plugin: world.plugin_id(FALLOUT4)?, local })
}

fn owner(world: &World<'_>, file: &str, raw: u32) -> Option<(String, u32)> {
    let masters = if file.eq_ignore_ascii_case(&world.target.name) {
        &world.target.masters
    } else {
        &world.masters.iter().find(|m| m.name.eq_ignore_ascii_case(file))?.masters
    };
    let plugin = masters.get((raw >> 24) as usize).map_or(file, String::as_str);
    Some((plugin.to_string(), raw & 0x00FF_FFFF))
}

fn resolve(world: &World<'_>, file: &str, raw: u32) -> Option<(String, Rec)> {
    let (plugin, local) = owner(world, file, raw)?;
    let key = FormKey { plugin: world.plugin_id(&plugin)?, local };
    if let Some(rec) = world.target_raw(key).and_then(|raw| world.target_record(raw)) {
        return Some((world.target.name.clone(), rec));
    }
    let master = world.masters.iter().find(|m| m.name.eq_ignore_ascii_case(&plugin))?;
    Some((master.name.clone(), master.read((master.own_index() << 24) | local)?))
}

fn keyed_record(world: &mut World<'_>, kind: &str, identity: impl std::fmt::Display, make: impl FnOnce(u32) -> Rec) -> Result<u32, ConversionError> {
    let id = crate::try_keyed_id(world, kind, identity)?;
    if !world.contains(id) {
        world.add(make(id));
    }
    Ok(id)
}

/// `template` (a `Fallout4.esm` spell) as `form_id`, its magnitudes scaled to `rads`; its localized name and
/// description dropped (they are `Fallout4.esm` string ids).
fn scaled_spell(template: &Rec, form_id: u32, editor_id: &str, rads: f32, player_only: bool) -> Rec {
    let mut rec = Rec { form_id, flags: 0, version_control: 0, version2: 0, ..template.clone() };
    rec.subs.retain(|s| !matches!(&s.sig, b"FULL" | b"DESC"));
    for s in &mut rec.subs {
        match &s.sig {
            b"EDID" => s.data = zstring(editor_id),
            b"EFIT" => {
                let magnitude = f32_at(&s.data, 0).unwrap_or(0.0) * rads / TEMPLATE_RADS;
                s.data[..4].copy_from_slice(&magnitude.to_le_bytes());
            }
            _ => {}
        }
    }
    if player_only {
        rec.subs.push(crate::radio::sub(b"CTDA", crate::vendors::is_reference(PLAYER_REF, false)));
    }
    rec
}

fn hazard(form_id: u32, editor_id: &str, radius: f32, spell: u32) -> Rec {
    // shortcut: FO3's falloff from a marker is unmeasured, so full effect radius 0, weight 1, curve 1 (linear) is
    // assumed; read the rads at half radius in FO3 and set the taper to match if they differ.
    let words: [u32; 13] = [
        0,
        (radius * FEET_PER_UNIT).to_bits(),
        0,
        0,
        TARGET_INTERVAL.to_bits(),
        HAZD_AFFECTS_PLAYER_ONLY | HAZD_TAPER_BY_PROXIMITY,
        spell,
        0,
        0,
        0,
        0f32.to_bits(),
        1f32.to_bits(),
        1f32.to_bits(),
    ];
    let dnam = words.iter().flat_map(|w| w.to_le_bytes()).collect();
    new_rec(b"HAZD", form_id, vec![(b"EDID", zstring(editor_id)), (b"OBND", vec![0; 12]), (b"MODL", zstring(HAZARD_MODEL)), (b"DNAM", dnam)])
}

fn place_hazards(world: &mut World<'_>, game: &str, template: &Rec, stats: &mut Stats) -> Result<(), ConversionError> {
    let Some(source) = world.source.clone() else { return Ok(()) };
    for &raw in source.form_ids(b"REFR") {
        let Some(rec) = source.read(raw).filter(|r| r.flags & FLAG_DELETED == 0) else { continue };
        let field = |sig: &[u8; 4]| rec.first(sig).and_then(|d| f32_at(d, 0)).filter(|v| *v > 0.0);
        let (Some(dose), Some(radius)) = (field(b"XRAD"), field(b"XRDS")) else { continue };
        let placed = world.map_source(world.source_key(raw)).filter(|fk| world.is_target_plugin(*fk)).and_then(|fk| world.target_raw(fk));
        let Some((marker_id, marker)) = placed.and_then(|id| Some((id, world.target_record(id)?))) else {
            stats.unplaced += 1;
            continue;
        };
        let name = crate::stable_name(&dose.to_string());
        let spell = keyed_record(world, "SPEL.radiation_hazard", dose, |id| scaled_spell(template, id, &format!("B21_{game}_RadHazardSpell_{name}"), dose, false))?;
        let hazard_name = format!("B21_{game}_RadHazard_{name}_{}", crate::stable_name(&radius.to_string()));
        let hazard_id = keyed_record(world, "HAZD.radiation", format_args!("{dose}|{radius}"), |id| hazard(id, &hazard_name, radius, spell))?;

        let parent = marker.first(b"XESP").map(<[u8]>::to_vec).or_else(|| (marker.flags & FLAG_PERSISTENT != 0).then(|| [marker_id.to_le_bytes(), [0; 4]].concat()));
        let mut subs = vec![(b"NAME", hazard_id.to_le_bytes().to_vec())];
        subs.extend(parent.map(|p| (b"XESP", p)));
        subs.extend(marker.first(b"DATA").map(|d| (b"DATA", d.to_vec())));
        let identity = crate::source_form(world, raw);
        let id = crate::try_keyed_id(world, "PHZD.radiation", identity)?;
        let placed = Rec { flags: marker.flags & (FLAG_PERSISTENT | FLAG_INITIALLY_DISABLED), ..new_rec(b"PHZD", id, subs) };
        if world.contains(id) {
            world.commit(vec![placed]);
        } else {
            let group = world.group_path(marker_id).to_vec();
            world.add_in_group(placed, group);
        }
        stats.refs += 1;
        stats.hazards.insert(hazard_id);
        stats.spells.insert(spell);
    }
    Ok(())
}

fn drink_rads(world: &World<'_>, file: &str, spell: u32) -> f32 {
    let Some((file, spell)) = resolve(world, file, spell) else { return 0.0 };
    let adds_rads = |(mgef_file, mgef): &(String, Rec)| {
        let data = mgef.first(b"DATA").unwrap_or_default();
        u32_at(data, 0).is_some_and(|f| f & MGEF_DETRIMENTAL != 0)
            && u32_at(data, MGEF_ACTOR_VALUE).and_then(|av| owner(world, mgef_file, av)).is_some_and(|(p, local)| p.eq_ignore_ascii_case(FALLOUT4) && local == RADS)
    };
    let mut effect = None;
    let mut rads = 0.0;
    for s in &spell.subs {
        match &s.sig {
            b"EFID" => effect = u32_at(&s.data, 0).and_then(|raw| resolve(world, &file, raw)),
            b"EFIT" if effect.as_ref().is_some_and(adds_rads) => rads += f32_at(&s.data, 0).unwrap_or(0.0),
            _ => {}
        }
    }
    rads
}

fn irradiate_waters(world: &mut World<'_>, game: &str, template: &Rec, multiplier: f32, stats: &mut Stats) -> Result<(), ConversionError> {
    let target = world.target.name.clone();
    let mut changed = Vec::new();
    for raw in world.target_form_ids(b"WATR") {
        let Some(mut water) = world.target_record(raw) else { continue };
        let Some(drink) = water.first(b"XNAM").and_then(|d| u32_at(d, 0)).filter(|id| id & 0x00FF_FFFF != 0) else { continue };
        let rate = drink_rads(world, &target, drink) * multiplier;
        if rate <= 0.0 {
            continue;
        }
        let name = format!("B21_{game}_WaterRadiation_{}", crate::stable_name(&rate.to_string()));
        let spell = keyed_record(world, "SPEL.water_radiation", rate, |id| scaled_spell(template, id, &name, rate, true))?;
        stats.waters += 1;
        stats.water_spells.insert(spell);
        if water.set_or_insert_before(*b"YNAM", &spell.to_le_bytes(), WATR_AFTER_YNAM) {
            changed.push(water);
        }
    }
    world.commit(changed);
    Ok(())
}

fn quench_thirst(world: &mut World<'_>) -> usize {
    let target = world.target.name.clone();
    let drinks: FxHashSet<u32> = world.target_form_ids(b"WATR").into_iter().filter_map(|raw| u32_at(world.target_record(raw)?.first(b"XNAM")?, 0)).collect();
    let mut changed = Vec::new();
    for raw in drinks {
        let Some(mut spell) = world.target_record(raw).filter(|r| r.sig == *b"SPEL") else { continue };
        let quenches = |s: &conv_core::plugin::Sub| s.sig == *b"EFID" && matches!(u32_at(&s.data, 0), Some(DRINK_CLEAN_EFFECT | DRINK_DIRTY_EFFECT));
        if spell.subs.iter().any(quenches) {
            continue;
        }
        let effect = if drink_rads(world, &target, raw) > 0.0 { DRINK_DIRTY_EFFECT } else { DRINK_CLEAN_EFFECT };
        spell.subs.extend([crate::radio::sub(b"EFID", effect.to_le_bytes()), crate::radio::sub(b"EFIT", [0; 12])]);
        changed.push(spell);
    }
    changed.sort_by_key(|spell| spell.form_id);
    let count = changed.len();
    world.commit(changed);
    count
}

#[cfg(test)]
mod tests {
    use super::*;
    use conv_core::mapper::MapperTable;
    use conv_core::plugin::Plugin;
    use std::sync::Arc;

    const OWN: u32 = 0x0100_0000;
    const CELL: u32 = OWN | 0x00_2DBB;
    const PARENT: u32 = OWN | 0x77;

    fn rec(sig: &[u8; 4], form_id: u32, flags: u32, subs: Vec<(&[u8; 4], Vec<u8>)>) -> Rec {
        Rec { flags, ..new_rec(sig, form_id, subs) }
    }

    fn f(v: f32) -> Vec<u8> {
        v.to_le_bytes().to_vec()
    }

    fn record_bytes(rec: &Rec) -> Vec<u8> {
        let payload: Vec<u8> = rec.subs.iter().flat_map(|s| [&s.sig[..], &(s.data.len() as u16).to_le_bytes(), &s.data].concat()).collect();
        [&rec.sig[..], &(payload.len() as u32).to_le_bytes(), &rec.flags.to_le_bytes(), &rec.form_id.to_le_bytes(), &[0; 8], &payload].concat()
    }

    fn group(label: [u8; 4], kind: i32, body: Vec<u8>) -> Vec<u8> {
        [&b"GRUP"[..], &((body.len() + 24) as u32).to_le_bytes(), &label, &kind.to_le_bytes(), &[0; 8], &body].concat()
    }

    fn fo4_spell(local: u32, effects: &[(u32, f32)]) -> Rec {
        let mut subs = vec![(b"EDID", zstring("Template")), (b"FULL", vec![1, 0, 0, 0])];
        for &(effect, magnitude) in effects {
            subs.extend([(b"EFID", effect.to_le_bytes().to_vec()), (b"EFIT", [f(magnitude), vec![0; 8]].concat()), (b"CTDA", vec![0; 32])]);
        }
        rec(b"SPEL", local, 0, subs)
    }

    fn world() -> World<'static> {
        let fo4 = Plugin::from_records("Fallout4.esm", &[], &[fo4_spell(HAZARD_SPELL_TEMPLATE, &[(0x09_252A, 10.0), (0x23_9550, 1.0)]), fo4_spell(WATER_SPELL_TEMPLATE, &[(0x02_3F16, 10.0)])]).unwrap();
        let source_ref = |local: u32, flags: u32, dose: f32, radius: f32| rec(b"REFR", local, flags, vec![(b"NAME", 0x33u32.to_le_bytes().to_vec()), (b"XRAD", f(dose)), (b"XRDS", f(radius))]);
        let source = Plugin::from_records(
            "Fallout3.esm",
            &[],
            &[
                rec(b"GMST", 0xCC61D, 0, vec![(b"EDID", zstring("fSwimRadiationDamageMult")), (b"DATA", f(0.1))]),
                source_ref(0x901, FLAG_PERSISTENT, 5.0, 512.0),
                source_ref(0x902, 0, 5.0, 512.0),
                source_ref(0x903, 0, 0.8, 200.0),
                rec(b"REFR", 0x904, 0, vec![(b"NAME", 0x33u32.to_le_bytes().to_vec()), (b"XRDS", f(300.0))]),
            ],
        )
        .unwrap();
        let mut mgef = vec![0u8; 72];
        mgef[..4].copy_from_slice(&MGEF_DETRIMENTAL.to_le_bytes());
        mgef[MGEF_ACTOR_VALUE..].copy_from_slice(&RADS.to_le_bytes());
        let water = |local: u32, drink: u32| rec(b"WATR", OWN | local, 0, vec![(b"EDID", zstring("Water")), (b"XNAM", (OWN | drink).to_le_bytes().to_vec()), (b"DNAM", vec![0; 4])]);
        let records = [
            rec(b"MGEF", OWN | 0x516, 0, vec![(b"DATA", mgef)]),
            rec(b"MGEF", OWN | 0x14E, 0, vec![(b"DATA", vec![0; 72])]),
            rec(b"SPEL", OWN | 0x5656, 0, vec![(b"EFID", (OWN | 0x516).to_le_bytes().to_vec()), (b"EFIT", [f(10.0), vec![0; 8]].concat()), (b"EFID", (OWN | 0x14E).to_le_bytes().to_vec()), (b"EFIT", [f(20.0), vec![0; 8]].concat())]),
            rec(b"SPEL", OWN | 0x878F, 0, vec![(b"EFID", (OWN | 0x14E).to_le_bytes().to_vec()), (b"EFIT", [f(30.0), vec![0; 8]].concat())]),
            water(0x30009, 0x5656),
            water(0x30010, 0x878F),
        ];
        let base = Plugin::from_records("FO3.esm", &["Fallout4.esm"], &records).unwrap();
        let data = [1.0f32, 2.0, 3.0, 0.0, 0.0, 0.0].iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>();
        let marker = |local: u32, flags: u32, xesp: bool| {
            let mut subs = vec![(b"NAME", 0x33u32.to_le_bytes().to_vec())];
            subs.extend(xesp.then(|| (b"XESP", [PARENT.to_le_bytes(), [1, 0, 0, 0]].concat())));
            subs.push((b"DATA", data.clone()));
            rec(b"REFR", OWN | local, flags, subs)
        };
        let refs = [marker(0x901, FLAG_PERSISTENT, false), marker(0x902, 0, true), marker(0x903, FLAG_INITIALLY_DISABLED, false)];
        let cell = [
            record_bytes(&new_rec(b"CELL", CELL, vec![(b"EDID", zstring("TestCell"))])),
            group(CELL.to_le_bytes(), 6, group(CELL.to_le_bytes(), 9, refs.iter().flat_map(record_bytes).collect())),
        ]
        .concat();
        let top = group(*b"CELL", 0, group([0; 4], 2, group([0; 4], 3, cell)));
        let target = Plugin::from_bytes("FO3.esm", [base.bytes().to_vec(), top].concat()).unwrap();
        let map = [0x901, 0x902, 0x903].map(|local| (("Fallout3.esm".to_string(), local), ("FO3.esm".to_string(), local))).to_vec();
        World::new(target, vec![Arc::new(fo4)], Some(Arc::new(source))).with_mapper(&MapperTable { map, next_object_id: 0xFF_FFFF, floor: 0x800, ..Default::default() })
    }

    fn run(world: &mut World<'_>) -> Report {
        let run = RunContext { source_game: "fo3", target_game: "fo4", ..Default::default() };
        (CONVERT_LEGACY_RADIATION.build)(&run).unwrap().unwrap().run(world)
    }

    fn all(world: &World<'_>, sig: &[u8; 4]) -> Vec<Rec> {
        world.target_form_ids(sig).into_iter().filter_map(|id| world.target_record(id)).collect()
    }

    fn magnitudes(spell: &Rec) -> Vec<f32> {
        spell.subs.iter().filter(|s| s.sig == *b"EFIT").map(|s| f32_at(&s.data, 0).unwrap()).collect()
    }

    #[test]
    fn radiation_refs_become_player_hazards_and_irradiated_water_a_contact_spell() {
        let mut world = world();
        let report = run(&mut world);
        assert!(report.error().is_none(), "{:?}", report.error());

        let hazards = all(&world, b"HAZD");
        assert_eq!(hazards.len(), 2, "one per dose and radius");
        let dnam = hazards[0].first(b"DNAM").unwrap();
        assert_eq!(dnam.len(), 52);
        assert_eq!(f32_at(dnam, 4), Some(24.0), "512 units are 24 feet");
        assert_eq!(u32_at(dnam, 20), Some(HAZD_AFFECTS_PLAYER_ONLY | HAZD_TAPER_BY_PROXIMITY));
        let spell = world.target_record(u32_at(dnam, 24).unwrap()).unwrap();
        assert_eq!(magnitudes(&spell), [5.0, 0.5], "the template's damage and ghoul heal, scaled to 5 rads/s");
        assert!(!spell.has(b"FULL"), "Fallout4.esm string ids never reach the target");

        let placed = all(&world, b"PHZD");
        assert_eq!(placed.len(), 3, "the ref without XRAD gets none");
        let parent = |p: &Rec| p.first(b"XESP").map(|x| (u32_at(x, 0).unwrap(), x[4]));
        assert_eq!(parent(&placed[0]), Some((OWN | 0x901, 0)), "a persistent ref parents its hazard");
        assert_eq!(placed[0].flags, FLAG_PERSISTENT);
        assert_eq!(parent(&placed[1]), Some((PARENT, 1)), "the ref's own enable parent carries over");
        assert_eq!((parent(&placed[2]), placed[2].flags), (None, FLAG_INITIALLY_DISABLED));
        assert!(placed.iter().all(|p| world.group_path(p.form_id) == world.group_path(OWN | 0x901)), "in the ref's cell");

        let water = world.target_record(OWN | 0x30009).unwrap();
        let contact = world.target_record(u32_at(water.first(b"YNAM").unwrap(), 0).unwrap()).unwrap();
        assert_eq!(magnitudes(&contact), [1.0], "10 rads a drink, a tenth of that per second in the water");
        assert_eq!(contact.subs.last().map(|s| &s.data[8..16]), Some(&[136, 0, 0, 0, 0x14, 0, 0, 0][..]), "GetIsReference PlayerRef");
        assert!(!world.target_record(OWN | 0x30010).unwrap().has(b"YNAM"), "clean water stays harmless");
        let water_order: Vec<_> = water.subs.iter().map(|s| s.sig).collect();
        assert_eq!(water_order, [*b"EDID", *b"XNAM", *b"YNAM", *b"DNAM"]);
        let effects = |world: &World<'_>, spell: u32| -> Vec<u32> {
            world.target_record(OWN | spell).unwrap().subs.iter().filter(|s| s.sig == *b"EFID").map(|s| u32_at(&s.data, 0).unwrap()).collect()
        };
        assert_eq!(effects(&world, 0x5656), [OWN | 0x516, OWN | 0x14E, DRINK_DIRTY_EFFECT]);
        assert_eq!(effects(&world, 0x878F), [OWN | 0x14E, DRINK_CLEAN_EFFECT]);

        let again = run(&mut world);
        assert!(again.error().is_none(), "a second run over the target (a DLC's) reuses the records");
        assert_eq!(effects(&world, 0x878F).len(), 2, "one drink effect, however often the rule runs");
        assert_eq!((all(&world, b"HAZD").len(), all(&world, b"PHZD").len(), all(&world, b"SPEL").len()), (2, 3, 5));
    }
}

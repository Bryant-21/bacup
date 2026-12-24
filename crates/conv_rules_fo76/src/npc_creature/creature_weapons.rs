//! Creature WEAP/IDLE/EXPL repairs, selected by EditorID; in place.
//! - WEAP: melee `AttackDelay >= 5` is zeroed; ranged weapons get FO4 defaults for a zero damage (10),
//!   accuracy (100) and AP cost (20); Liberator lasers become embedded weapons; creature guns get
//!   `crWeaponRanged` (Floater breath weapons swap their FO76/borrowed type keywords for
//!   `WeaponTypeFlamer`/`WeaponTypeCryolater`). Every one loses `NPCs Use Ammo` (and the Guardian bot
//!   shoulder launchers `Automatic`). A spit weapon whose EITM is one of the converted plugin's own
//!   enchantments gets FO4's `MirelurkHunterSpitAttackSpell` (`148D8F`).
//! - IDLE: the Floater fire/charge/release idles get animation group section 171.
//! - EXPL (spit/barf): a zero damage becomes 10; no EITM gets `crEnchMirelurkQueenSpit`. The Colossus fear
//!   explosion gets the anchor mesh FO4 needs to initialize it.
//!
//! The RACE equipment-flag mask ([`mask_race_equipment_flags`]) only runs from `fix_creature_race_records` in
//! a whole-plugin regen.

use conv_core::error::ConversionError;
use std::path::{Path, PathBuf};

use conv_core::plugin::{Rec, Sub};
use conv_core::world::{FormKey, World};

use super::creature::{
    ACTOR_TYPE_HUMANLIKE, ACTOR_TYPE_SUPER_MUTANT, edid, has_keyword, likely_creature_weapon_editor_id,
    likely_ranged_creature_weapon_editor_id, zstring,
};
use super::u32_at;
use super::{BuildCtx, Outcome, Rules, per_record};
use conv_core::engine::RuleFactory;
use super::support::MemberOrder;

pub const FIX_WEAPONS_AND_RECORDS: RuleFactory = RuleFactory { name: "fix_creature_weapons_and_records", build: |c| super::rule_set(build(c)) };

const DNAM_ATTACK_DELAY: usize = 24;
const DNAM_FLAGS: usize = 48;
const DNAM_ANIM_TYPE: usize = 54;
const DNAM_DAMAGE_BASE: usize = 67;
const DNAM_ACCURACY_BONUS: usize = 105;
const DNAM_AP_COST: usize = 112;
const ANIM_MELEE: u8 = 1;
const ANIM_GUN: u8 = 9;
const NPCS_USE_AMMO: u32 = 0x0000_0002;
const AUTOMATIC: u32 = 0x0000_8000;
const EMBEDDED_WEAPON: u32 = 0x0008_0000;

const CR_WEAPON_RANGED: u32 = 0x18_9348;
const WEAPON_TYPE_FLAMER: u32 = 0x22_5760;
const WEAPON_TYPE_CRYOLATER: u32 = 0x22_575F;
const ANIMS_GRIP_RIFLE_ASSAULT: u32 = 0x01_F947;
const BLOODBUG_WEAPON: u32 = 0x03_284E;
const SPIT_ENCHANTMENT: u32 = 0x00_148D8F;
const FO76_WEAPON_TYPE_RANGED: u32 = 0x33_A7C8;
const FO76_WEAPON_TYPE_FLOATER_FLAMER: u32 = 0x5E_8B44;

const FLOATER_GROUP_SECTION: u8 = 171;
const FLOATER_COMBAT_IDLES: [&str; 9] = [
    "floaterfiresingleroot",
    "floaterfire_default",
    "floaterfire_eyeattack",
    "floaterfireauto",
    "floaterfirecharge",
    "floaterrightrelease",
    "floaterrightreleaseroot",
    "floaterreleaseright",
    "floatermagiccastrighthand",
];

const EXPL_DAMAGE: usize = 28;
const EXPL_DATA_MIN: usize = 32;
const EXPL_SPIT_ENCHANTMENT: u32 = 0x00_115315;
const FEAR_EXPLOSION: &str = "crexplosionwendigocolossusfear";
const FEAR_ANCHOR_MODEL: &str = r"B21\CreatureCombat\B21_FearExplosionAnchor.nif";
const FEAR_ANCHOR_NIF: &[u8] = include_bytes!("B21_FearExplosionAnchor.nif");

const RACE_VNAM_KEEP: u32 = 0xFFFF_8000 | 512 | 4096 | 8192 | 16384;
const RACE_VNAM_ARMED: u32 = 1 | 2 | 4 | 8 | 16 | 32 | 64 | 128 | 256 | 1024 | 2048;

struct Weapons {
    order: MemberOrder,
    mod_path: Option<PathBuf>,
}

fn build(ctx: &BuildCtx<'_>) -> Result<Option<Box<dyn Rules>>, ConversionError> {
    if ctx.target_game != "fo4" {
        return Ok(None);
    }
    Ok(Some(Box::new(Weapons { order: MemberOrder::for_game(ctx.target_game)?, mod_path: ctx.mod_path.map(Path::to_path_buf) })))
}

impl Rules for Weapons {
    fn run(&self, world: &mut World<'_>) -> Outcome {
        let mut out = Outcome::default();
        let name = FIX_WEAPONS_AND_RECORDS.name;
        let mut changed = per_record(world, &[*b"WEAP"], |w, r| self.weapon(w, r)).len();
        changed += per_record(world, &[*b"IDLE"], |_, r| floater_idle(r)).len();
        changed += per_record(world, &[*b"EXPL"], |_, r| self.explosion(r)).len();
        out.report.changed(name, changed);
        let has_fear = world.target_form_ids(b"EXPL").into_iter().any(|id| world.target_record(id).is_some_and(|r| eid_lower(&r) == FEAR_EXPLOSION));
        if let (true, Some(mod_path)) = (has_fear, &self.mod_path) {
            let path = mod_path.join("data/Meshes").join(FEAR_ANCHOR_MODEL.replace('\\', "/"));
            let written = std::fs::create_dir_all(path.parent().unwrap()).and_then(|_| std::fs::write(&path, FEAR_ANCHOR_NIF));
            if let Err(e) = written {
                out.report.warn(name, format!("{}: {e}", path.display()));
            }
        }
        out
    }
}

fn eid_lower(rec: &Rec) -> String {
    edid(rec).unwrap_or_default().to_ascii_lowercase()
}

fn dnam<const N: usize>(rec: &mut Rec, at: usize) -> Option<&mut [u8; N]> {
    let dnam = rec.subs.iter_mut().find(|s| s.sig == *b"DNAM")?;
    dnam.data.get_mut(at..at + N).map(|b| b.try_into().unwrap())
}

impl Weapons {
    fn weapon(&self, w: &World, mut rec: Rec) -> Option<Rec> {
        let eid = eid_lower(&rec);
        if !likely_creature_weapon_editor_id(&eid) {
            return None;
        }
        let ranged = match dnam::<1>(&mut rec, DNAM_ANIM_TYPE).map(|b| b[0]) {
            Some(ANIM_MELEE) => false,
            Some(ANIM_GUN) => true,
            _ => likely_ranged_creature_weapon_editor_id(&eid),
        };
        let mut changed = false;
        if !ranged {
            if let Some(delay) = dnam::<4>(&mut rec, DNAM_ATTACK_DELAY).filter(|d| f32::from_le_bytes(**d) >= 5.0) {
                *delay = 0f32.to_le_bytes();
                changed = true;
            }
        } else {
            if let Some(damage) = dnam::<2>(&mut rec, DNAM_DAMAGE_BASE).filter(|d| u16::from_le_bytes(**d) == 0) {
                *damage = 10u16.to_le_bytes();
                changed = true;
            }
            if let Some(accuracy) = dnam::<1>(&mut rec, DNAM_ACCURACY_BONUS).filter(|d| d[0] == 0) {
                accuracy[0] = 100;
                changed = true;
            }
            if let Some(ap) = dnam::<4>(&mut rec, DNAM_AP_COST).filter(|d| f32::from_le_bytes(**d) == 0.0) {
                *ap = 20f32.to_le_bytes();
                changed = true;
            }
            if eid.contains("liberator") && eid.contains("laser") {
                changed |= set_flags(&mut rec, |f| f | EMBEDDED_WEAPON);
            }
            changed |= self.ranged_keywords(w, &mut rec, &eid);
        }
        let launcher = matches!(
            eid.as_str(),
            "crrd01_enc01_guardianbot_leftshoulderlauncher" | "crrd01_enc01_guardianbot_rightshoulderlauncher"
        );
        if eid.contains("spit")
            && let Some(eitm) = rec.subs.iter_mut().find(|s| s.sig == *b"EITM")
            && u32_at(&eitm.data, 0).is_some_and(|r| r != 0 && r >> 24 == w.target.own_index())
        {
            eitm.data[..4].copy_from_slice(&SPIT_ENCHANTMENT.to_le_bytes());
            changed = true;
        }
        // FO4 loops the twenty-shot automatic clip; the shoulder launchers use the finite single-fire clip.
        changed |= set_flags(&mut rec, |f| f & !NPCS_USE_AMMO & if launcher { !AUTOMATIC } else { !0 });
        changed.then_some(rec)
    }

    fn ranged_keywords(&self, w: &World, rec: &mut Rec, eid: &str) -> bool {
        let fo4 = w.plugin_id("Fallout4.esm");
        let own = w.target_key(rec.form_id).plugin;
        let own_index = w.target.own_index() & 0xFF;
        let is_fo4 = |k: FormKey| Some(k.plugin) == fo4;
        let mut changed = false;
        if eid.starts_with("crfloater") {
            for low in [ANIMS_GRIP_RIFLE_ASSAULT, BLOODBUG_WEAPON] {
                changed |= remove_keyword(w, rec, |raw| raw >> 24 == 0 && raw & 0xFF_FFFF == low, |k| is_fo4(k) && k.local == low);
            }
            for low in [FO76_WEAPON_TYPE_RANGED, FO76_WEAPON_TYPE_FLOATER_FLAMER] {
                changed |= remove_keyword(w, rec, |raw| raw >> 24 == own_index && raw & 0xFF_FFFF == low, |k| k.plugin == own && k.local == low);
            }
            if eid.contains("flamer") {
                changed |= self.append_keyword(w, rec, WEAPON_TYPE_FLAMER);
            } else if eid.contains("freezer") {
                changed |= self.append_keyword(w, rec, WEAPON_TYPE_CRYOLATER);
            }
        }
        changed |= self.append_keyword(w, rec, CR_WEAPON_RANGED);
        if changed {
            self.sync_keyword_count(rec);
        }
        changed
    }

    /// A KWDA of whole FormIDs decodes to a FormKey list (matched by key); a malformed one stays raw bytes
    /// (matched by master byte).
    fn append_keyword(&self, w: &World, rec: &mut Rec, low: u32) -> bool {
        let fo4 = w.plugin_id("Fallout4.esm");
        let present = rec.subs.iter().filter(|s| s.sig == *b"KWDA").any(|s| {
            let decoded = s.data.len() % 4 == 0;
            s.data.chunks_exact(4).map(|c| u32_at(c, 0).unwrap()).any(|raw| match decoded {
                true => raw != 0 && Some(w.target_key(raw).plugin) == fo4 && raw & 0xFF_FFFF == low,
                false => raw >> 24 == 0 && raw & 0xFF_FFFF == low,
            })
        });
        if present {
            return false;
        }
        match rec.subs.iter_mut().find(|s| s.sig == *b"KWDA") {
            Some(kwda) => {
                let raw = match kwda.data.len() % 4 == 0 {
                    true => fo4.and_then(|p| w.target_raw(FormKey { plugin: p, local: low })).unwrap_or(low),
                    false => low,
                };
                kwda.data.extend_from_slice(&raw.to_le_bytes());
            }
            None => self.order.insert(rec, Sub { sig: *b"KWDA", data: low.to_le_bytes().to_vec() }),
        }
        true
    }

    /// KSIZ follows the first KWDA's FormID count; a malformed first KWDA counts its raw rows plus non-null
    /// decoded keywords.
    fn sync_keyword_count(&self, rec: &mut Rec) {
        let kwdas = || rec.subs.iter().filter(|s| s.sig == *b"KWDA");
        let count = match kwdas().next() {
            Some(first) if first.data.len() % 4 == 0 => first.data.len() / 4,
            _ => kwdas()
                .map(|s| match s.data.len() % 4 {
                    0 => s.data.chunks_exact(4).filter(|c| u32_at(c, 0) != Some(0)).count(),
                    _ => s.data.len() / 4,
                })
                .sum(),
        } as u32;
        match rec.subs.iter_mut().find(|s| s.sig == *b"KSIZ") {
            Some(ksiz) => ksiz.data = count.to_le_bytes().to_vec(),
            None => self.order.insert(rec, Sub { sig: *b"KSIZ", data: count.to_le_bytes().to_vec() }),
        }
    }

    fn explosion(&self, mut rec: Rec) -> Option<Rec> {
        let eid = eid_lower(&rec);
        if eid == FEAR_EXPLOSION {
            return self.fear_anchor(rec);
        }
        if !eid.contains("spit") && !eid.contains("barf") {
            return None;
        }
        let mut changed = false;
        if let Some(data) = rec.subs.iter_mut().find(|s| s.sig == *b"DATA").filter(|d| d.data.len() >= EXPL_DATA_MIN) {
            let damage = &mut data.data[EXPL_DAMAGE..EXPL_DAMAGE + 4];
            if f32::from_le_bytes(damage.try_into().unwrap()) == 0.0 {
                damage.copy_from_slice(&10f32.to_le_bytes());
                changed = true;
            }
        }
        if !rec.has(b"EITM") {
            self.order.insert(&mut rec, Sub { sig: *b"EITM", data: EXPL_SPIT_ENCHANTMENT.to_le_bytes().to_vec() });
            changed = true;
        }
        changed.then_some(rec)
    }

    /// FO4 never initializes a meshless explosion, so its enchantment never runs.
    fn fear_anchor(&self, mut rec: Rec) -> Option<Rec> {
        let mut model = FEAR_ANCHOR_MODEL.as_bytes().to_vec();
        model.push(0);
        match rec.subs.iter_mut().find(|s| s.sig == *b"MODL") {
            Some(modl) if zstring(&modl.data).is_empty() => modl.data = model,
            Some(_) => return None,
            None => self.order.insert(&mut rec, Sub { sig: *b"MODL", data: model }),
        }
        Some(rec)
    }
}

fn set_flags(rec: &mut Rec, f: impl Fn(u32) -> u32) -> bool {
    let Some(flags) = dnam::<4>(rec, DNAM_FLAGS) else { return false };
    let repaired = f(u32::from_le_bytes(*flags));
    if repaired == u32::from_le_bytes(*flags) {
        return false;
    }
    *flags = repaired.to_le_bytes();
    true
}

fn remove_keyword(w: &World, rec: &mut Rec, raw_match: impl Fn(u32) -> bool, key_match: impl Fn(FormKey) -> bool) -> bool {
    let mut changed = false;
    for kwda in rec.subs.iter_mut().filter(|s| s.sig == *b"KWDA") {
        let decoded = kwda.data.len() % 4 == 0;
        let raws: Vec<u32> = kwda.data.chunks_exact(4).map(|c| u32_at(c, 0).unwrap()).collect();
        let hit = |raw: u32| match decoded {
            true => raw != 0 && key_match(w.target_key(raw)),
            false => raw_match(raw),
        };
        let kept: Vec<u8> =
            raws.iter().filter(|&&raw| !hit(raw) && !(decoded && raw == 0)).flat_map(|r| r.to_le_bytes()).collect();
        let removed = match decoded {
            true => raws.iter().any(|&raw| hit(raw)),
            false => kept.len() != kwda.data.len(),
        };
        if removed {
            kwda.data = kept;
            changed = true;
        }
    }
    changed
}

fn floater_idle(mut rec: Rec) -> Option<Rec> {
    if !FLOATER_COMBAT_IDLES.contains(&eid_lower(&rec).as_str()) {
        return None;
    }
    // shortcut: an IDLE with no or a short DATA is left alone; none occur in FO76.
    let data = rec.subs.iter_mut().find(|s| s.sig == *b"DATA").filter(|d| d.data.len() >= 4)?;
    if data.data[3] == FLOATER_GROUP_SECTION {
        return None;
    }
    data.data[3] = FLOATER_GROUP_SECTION;
    Some(rec)
}

/// RACE `VNAM`: keep FO4's upper equipment bits plus creature slots; races that carry weapons
/// (`ActorTypeHumanlike`, `ActorTypeSuperMutant`) also keep hand-to-hand and the weapon types.
#[allow(dead_code)]
pub(crate) fn mask_race_equipment_flags(rec: &mut Rec) -> bool {
    let armed = has_keyword(rec, ACTOR_TYPE_HUMANLIKE) || has_keyword(rec, ACTOR_TYPE_SUPER_MUTANT);
    let keep = if armed { RACE_VNAM_KEEP | RACE_VNAM_ARMED } else { RACE_VNAM_KEEP };
    let Some(vnam) = rec.subs.iter_mut().find(|s| s.sig == *b"VNAM") else { return false };
    let Some(flags) = u32_at(&vnam.data, 0) else { return false };
    if flags & keep == flags {
        return false;
    }
    vnam.data = (flags & keep).to_le_bytes().to_vec();
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn race(subs: Vec<Sub>) -> Rec {
        Rec { sig: *b"RACE", form_id: 0x0800_0001, flags: 0, version_control: 0, form_version: 131, version2: 0, subs }
    }

    #[test]
    fn race_equipment_mask_keeps_weapon_bits_for_armed_races() {
        let vnam = Sub { sig: *b"VNAM", data: (1u32 | 512 | 0x10000).to_le_bytes().to_vec() };
        let mut beast = race(vec![vnam.clone()]);
        assert!(mask_race_equipment_flags(&mut beast));
        assert_eq!(u32_at(&beast.subs[0].data, 0), Some(512 | 0x10000));
        let kwda = Sub { sig: *b"KWDA", data: (0x0800_0000 | ACTOR_TYPE_HUMANLIKE).to_le_bytes().to_vec() };
        let mut miner = race(vec![kwda, vnam]);
        assert!(!mask_race_equipment_flags(&mut miner));
    }
}

//! Skyrim PERK entry points on FO4: both games keep the Skyrim-era entry-point table by index (FO4's
//! `BGSEntryPoint::ENTRY_POINT` renames most rows but keeps their meaning), except the rows FO4 reused
//! for other effects. Entries on those rows drop: kept, they would run FO4's unrelated effect.
//! Skyrim stores an actor-value function's actor value (`EPFT` 2, functions 5/12/13/14) as a float
//! index; FO4 reads an AVIF FormID there.

use conv_core::fo4;
use conv_rules_fo76::translate::fields::{edit, Entry};
use conv_translate::default::hand::magic_actor_value;
use conv_translate::default::Kind;
use conv_translate::driver::Cand;
use conv_translate::site::SiteKind;
use conv_translate::world::{Warning, World};

pub const DROPPED_ENTRY_POINTS: [(u8, &str, &str); 11] = [
    (0, "Calculate Weapon Damage", "MOD_BREATH_TIMER"),
    (22, "Mod Skill Use", "MOD_EXPERIENCE"),
    (44, "Mod Player Reputation", "MOD_RICOCHET_CHANCE"),
    (45, "Mod Favor Points", "MOD_RICOCHET_DAMAGE"),
    (49, "Mod Soul Gem Recharge", "MOD_SCRAP_REWARD_MULT"),
    (76, "Mod Tempering Health", "MOD_OUTGOING_EXPLOSION_LIMB_DAMAGE"),
    (79, "Mod Soul Gem Enchanting", "MOD_VATS_ATTACK_AP"),
    (80, "Mod Applied Enchantments Allowed", "MOD_REFLECT_DAMAGE_CHANCE"),
    (82, "Mod Shout OK", "MOD_KILL_EXPERIENCE"),
    (89, "Mod Potions Created", "MOD_RICOCHET_CRITICAL_CHARGE_MULT"),
    (91, "Allow Mount Actor", "MOD_AUTO_LOCKPICK_CHANCE"),
];

const ENTRY_POINT_EFFECT: u8 = 2;
const FLOAT_AV_FLOAT: u8 = 2;
const ACTOR_VALUE_FUNCTIONS: [u8; 4] = [5, 12, 13, 14];

fn lower_effect(world: &World, effect: &mut [Entry]) -> Option<String> {
    let data = effect.iter().find(|e| e.sig == *b"DATA")?.data.clone();
    let (entry_point, function) = (*data.first()?, data.get(1).copied().unwrap_or(0));
    if let Some((_, name, fo4)) = DROPPED_ENTRY_POINTS.iter().find(|(index, ..)| *index == entry_point) {
        return Some(format!("entry point {entry_point} ({name}) is FO4's {fo4}"));
    }
    let epft = effect.iter().find(|e| e.sig == *b"EPFT").and_then(|e| e.data.first().copied()).unwrap_or(0);
    if let Some(reason) = fo4::perk_entry_point_unsupported(entry_point, function, epft) {
        return Some(reason);
    }
    let av_function = epft == FLOAT_AV_FLOAT
        && ACTOR_VALUE_FUNCTIONS.contains(&function);
    if !av_function {
        return None;
    }
    let epfd = effect.iter_mut().find(|e| e.sig == *b"EPFD" && e.data.len() == 8)?;
    let index = f32::from_le_bytes(epfd.data[..4].try_into().unwrap());
    let key = (index.fract() == 0.0 && (0.0..=255.0).contains(&index))
        .then(|| magic_actor_value(world, index as u32))
        .flatten()
        .flatten();
    let Some(key) = key else {
        return Some(format!("entry point {entry_point} reads Skyrim actor value {index}, which FO4 lacks"));
    };
    epfd.data[..4].copy_from_slice(&(key.local & 0x00FF_FFFF).to_le_bytes());
    epfd.sites = vec![(0, SiteKind::FormRef(key))];
    epfd.kind = Kind::Fitted;
    None
}

pub fn lower_entry_points(world: &World, c: &mut Cand) -> usize {
    if c.rec.sig != *b"PERK" {
        return 0;
    }
    let mut reasons = Vec::new();
    edit(c, |entries| {
        let mut out = Vec::with_capacity(entries.len());
        let mut effect: Vec<Entry> = Vec::new();
        for entry in entries.drain(..) {
            let opens = entry.sig == *b"PRKE";
            let closes = entry.sig == *b"PRKF";
            if opens || !effect.is_empty() {
                effect.push(entry);
            } else {
                out.push(entry);
            }
            if closes && !effect.is_empty() {
                let is_entry_point = effect[0].sig == *b"PRKE" && effect[0].data.first() == Some(&ENTRY_POINT_EFFECT);
                match is_entry_point.then(|| lower_effect(world, &mut effect)).flatten() {
                    Some(reason) => reasons.push(reason),
                    None => out.append(&mut effect),
                }
                effect.clear();
            }
        }
        out.append(&mut effect);
        // Hidden from FO4's perk chart, which files every playable, non-hidden perk by its actor value condition: a skill >= 30
        // perk made grid row 30 and the chart drew nothing. Northern Fables' own menus never read the flag.
        let first_entry = out.iter().position(|e| e.sig == *b"PRKE").unwrap_or(out.len());
        if let Some(data) = out[..first_entry].iter_mut().find(|e| e.sig == *b"DATA" && e.data.len() == 5) {
            if data.data[0] != 0 || data.data[3] != 0 {
                data.data[4] = 1;
            }
        }
        *entries = out;
    });
    let dropped = reasons.len();
    c.rec.warnings.extend(reasons.into_iter().map(|reason| Warning::new("skyrim_perk_entry_point", reason)));
    dropped
}

#[cfg(test)]
mod tests {
    use super::*;
    use conv_core::plugin::{Plugin, Rec, Sub};
    use conv_translate::{default::Decoder, world::RunConfig};
    use std::sync::Arc;

    fn effect(entry_point: u8, function: u8, epft: u8, epfd: Vec<u8>) -> Vec<Sub> {
        let sub = |sig: &[u8; 4], data: Vec<u8>| Sub { sig: *sig, data };
        vec![sub(b"PRKE", vec![2, 0, 0]), sub(b"DATA", vec![entry_point, function, 1]), sub(b"EPFT", vec![epft]), sub(b"EPFD", epfd), sub(b"PRKF", vec![])]
    }

    #[test]
    fn reused_rows_and_missing_actor_values_drop_and_skill_values_remap() {
        let av = |index: f32| [index.to_le_bytes(), 0.01f32.to_le_bytes()].concat();
        let mut subs = vec![Sub { sig: *b"EDID", data: b"Boosts\0".to_vec() }, Sub { sig: *b"DATA", data: vec![0, 0, 1, 1, 0] }];
        subs.extend(effect(76, 3, 1, 1.5f32.to_le_bytes().to_vec()));
        subs.extend(effect(35, 14, 2, av(6.0)));
        subs.extend(effect(65, 14, 2, av(4.0)));
        subs.extend(effect(8, 3, 1, 0.8f32.to_le_bytes().to_vec()));
        let record = Rec { sig: *b"PERK", form_id: 0x800, flags: 0, version_control: 0, form_version: 44, version2: 0, subs };
        let source = Plugin::from_records("Skyrim.esm", &[], &[record.clone()]).unwrap();
        let config = RunConfig { source_game: "skyrimse".into(), target_game: "fo4".into(), output_plugin: "Out.esm".into(), target_localized: false };
        let world = World::new(config, Arc::new(source), false, Default::default(), vec![], vec![]).unwrap();
        let decoded = Decoder::new(&world).decode(&world, &record);
        let mut cand = Cand::new(decoded.trec.key, decoded.trec, decoded.kinds);

        assert_eq!(lower_entry_points(&world, &mut cand), 2);
        let sigs: Vec<&[u8; 4]> = cand.rec.subs.iter().map(|s| &s.sig).collect();
        assert_eq!(sigs, [b"EDID", b"DATA", b"PRKE", b"DATA", b"EPFT", b"EPFD", b"PRKF", b"PRKE", b"DATA", b"EPFT", b"EPFD", b"PRKF"]);
        assert_eq!(cand.rec.subs[1].data, [0, 0, 1, 1, 1], "playable, hidden from the FO4 chart");
        assert_eq!(cand.rec.subs[3].data, [35, 14, 1]);
        assert_eq!(cand.rec.subs[5].data[..4], 0x376u32.to_le_bytes());
        assert_eq!(cand.rec.subs[5].data[4..], 0.01f32.to_le_bytes());
        let fallout4 = world.names.get("Fallout4.esm").unwrap();
        assert!(cand.rec.sites.iter().any(|s| s.sub == 5 && matches!(s.kind, SiteKind::FormRef(k) if k.plugin == fallout4 && k.local == 0x376)));
        assert_eq!(cand.rec.subs[8].data, [8, 3, 1]);
        assert_eq!(cand.rec.warnings.iter().filter(|w| w.kind == "skyrim_perk_entry_point").count(), 2);
        assert_eq!(cand.kinds.len(), cand.rec.subs.len());
    }

    #[test]
    fn perk_rows_read_skill_modifiers_and_drop_functions_past_fo4s_tables() {
        let av = |index: f32| [index.to_le_bytes(), 0.01f32.to_le_bytes()].concat();
        // PerkSkillBoosts' Speechcraft row and AlchemySkillBoosts' Speechcraft power row (Mod Buy Prices).
        let mut subs = vec![Sub { sig: *b"EDID", data: b"PerkSkillBoosts\0".to_vec() }, Sub { sig: *b"DATA", data: vec![0, 0, 1, 1, 0] }];
        subs.extend(effect(60, 14, 2, av(107.0)));
        subs.extend(effect(60, 14, 2, av(146.0)));
        let record = Rec { sig: *b"PERK", form_id: 0x800, flags: 0, version_control: 0, form_version: 44, version2: 0, subs };
        let source = Plugin::from_records("Skyrim.esm", &[], &[record.clone()]).unwrap();
        let config = RunConfig { source_game: "skyrimse".into(), target_game: "fo4".into(), output_plugin: "Out.esm".into(), target_localized: false };
        let world = World::new(config, Arc::new(source), false, Default::default(), vec![], vec![]).unwrap();
        let decoded = Decoder::new(&world).decode(&world, &record);
        let mut cand = Cand::new(decoded.trec.key, decoded.trec, decoded.kinds);
        assert_eq!(lower_entry_points(&world, &mut cand), 0);
        let runtime = world.names.get(conv_translate::world::SKYRIM_SKILL_RUNTIME).unwrap();
        let locals: Vec<u32> = cand.rec.sites.iter().filter_map(|s| match s.kind { SiteKind::FormRef(k) if k.plugin == runtime => Some(k.local), _ => None }).collect();
        assert_eq!(locals, [107, 146]);
        {
            let mut subs = vec![Sub { sig: *b"EDID", data: b"Odd\0".to_vec() }, Sub { sig: *b"DATA", data: vec![0, 0, 1, 1, 0] }];
            subs.extend(effect(8, 16, 1, 1.0f32.to_le_bytes().to_vec()));
            subs.extend(effect(8, 3, 9, 1.0f32.to_le_bytes().to_vec()));
            subs.extend(effect(8, 3, 1, 1.0f32.to_le_bytes().to_vec()));
            let record = Rec { sig: *b"PERK", form_id: 0x800, flags: 0, version_control: 0, form_version: 44, version2: 0, subs };
            let source = Plugin::from_records("Skyrim.esm", &[], &[record.clone()]).unwrap();
            let config = RunConfig { source_game: "skyrimse".into(), target_game: "fo4".into(), output_plugin: "Out.esm".into(), target_localized: false };
            let world = World::new(config, Arc::new(source), false, Default::default(), vec![], vec![]).unwrap();
            let decoded = Decoder::new(&world).decode(&world, &record);
            let mut cand = Cand::new(decoded.trec.key, decoded.trec, decoded.kinds);
            assert_eq!(lower_entry_points(&world, &mut cand), 2);
        }
    }
}

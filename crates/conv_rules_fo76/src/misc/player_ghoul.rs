//! FO76 player-ghoul records in FO4: a `Glow` actor value (cloned from `GHL_SURV_Feral`) that condition reads
//! of Rads are routed to, a race list for ghoul head parts, independent card ranks that each own the shared
//! ability, Bone Shatterer as an FO4 outgoing-limb-damage entry, and the human appearance kept on the naked
//! ghoul addons. The count includes unchanged records: every `GHL_` record of the output is written back.

use conv_core::converter_ids::ConverterKey;
use conv_core::error::ConversionError;
use conv_core::plugin::{Rec, Sub};
use conv_core::strings::Kind;
use conv_core::world::{FormKey, World};

use crate::family::{Ctx, Tally, editor_id, u32_at};

const SHARED_ABILITIES: &[&str] = &["GHL_ActionGhoul", "GHL_BattleGenes", "GHL_BreatheItIn", "GHL_GunTricks", "GHL_JaguarSpeed"];
const CANDIDATE_SIGS: &[[u8; 4]] = &[*b"AVIF", *b"PERK", *b"SPEL", *b"MGEF", *b"ARMA", *b"HDPT"];
const FO4: &str = "Fallout4.esm";
const HUMAN_RACE: u32 = 0x01_3746;
const HUMAN_CHILD_RACE: u32 = 0x0E_AFB6;
const RADS: u32 = 0x00_02E1;

fn shared_ability_root(eid: &str) -> Option<String> {
    SHARED_ABILITIES
        .iter()
        .find(|family| eid.strip_prefix(**family).is_some_and(|rank| matches!(rank, "01" | "02" | "03")))
        .map(|family| format!("{family}01"))
}

fn ability_entries(subs: &[Sub]) -> Vec<Sub> {
    let mut ability = false;
    let mut out = Vec::new();
    for sub in subs {
        if sub.sig == *b"PRKE" {
            ability = sub.data.first() == Some(&1);
        }
        if ability {
            out.push(sub.clone());
        }
        if sub.sig == *b"PRKF" {
            ability = false;
        }
    }
    out
}

fn sub(sig: &[u8; 4], data: impl Into<Vec<u8>>) -> Sub {
    Sub { sig: *sig, data: data.into() }
}

fn limb_damage_entries(subs: &[Sub], rank: usize) -> Result<Vec<Sub>, ConversionError> {
    let effects: Vec<&[Sub]> = subs.split(|s| s.sig == *b"EFID").skip(1).collect();
    if effects.len() != 3 || rank >= effects.len() {
        return Err(ConversionError::InvalidData("Bone Shatterer effects changed".into()));
    }
    let effect = effects[rank];
    let magnitude = effect
        .iter()
        .find(|s| s.sig == *b"EFIT" && s.data.len() == 12)
        .map(|s| f32::from_le_bytes(s.data[..4].try_into().unwrap()))
        .filter(|v| v.is_finite() && *v > 0.0)
        .ok_or(ConversionError::Missing("Bone Shatterer magnitude missing".into()))?;
    // FO4 Rifleman05 uses this outgoing-limb entrypoint/function/tab layout.
    // The source STAT_DmgLimbs ability has no corresponding FO4 stat consumer.
    let mut entries = vec![sub(b"PRKE", [2, 0, 0]), sub(b"DATA", [0x73, 3, 3]), sub(b"PRKC", [0])];
    let mut functions = Vec::new();
    for s in effect.iter().filter(|s| s.sig == *b"CTDA") {
        let function = s.data.get(8..10).map(|id| u16::from_le_bytes([id[0], id[1]]));
        if s.data.len() != 32 || !matches!(function, Some(682 | 560 | 448)) {
            return Err(ConversionError::InvalidData("Bone Shatterer condition changed".into()));
        }
        functions.extend(function);
        entries.push(s.clone());
    }
    if ![682, 560, 448].iter().all(|id| functions.contains(id)) {
        return Err(ConversionError::Missing("Bone Shatterer conditions missing".into()));
    }
    entries.extend([sub(b"EPFT", [1]), sub(b"EPFD", (1.0 + magnitude / 100.0).to_le_bytes()), sub(b"PRKF", [])]);
    Ok(entries)
}

/// Condition reads of Rads read Glow instead.
fn route_glow(rec: &mut Rec, rads_raw: u32, glow_raw: u32) {
    for s in rec.subs.iter_mut().filter(|s| s.sig == *b"CTDA") {
        if s.data.len() == 32 && u16::from_le_bytes([s.data[8], s.data[9]]) == 14 && u32_at(&s.data, 12) == Some(rads_raw) {
            s.data[12..16].copy_from_slice(&glow_raw.to_le_bytes());
        }
    }
}

fn normalize_rank(rec: &mut Rec) {
    for s in rec.subs.iter_mut().filter(|s| s.sig == *b"PRKE" && s.data.len() >= 2) {
        s.data[1] = 0;
    }
}

fn truncate_at_entries(rec: &mut Rec, entries: Vec<Sub>) {
    let keep = rec.subs.iter().position(|s| s.sig == *b"PRKE").unwrap_or(rec.subs.len());
    rec.subs.truncate(keep);
    rec.subs.extend(entries);
}

fn source_editor_ids(world: &World<'_>, sigs: &[[u8; 4]], keep: impl Fn(&str) -> bool) -> Vec<(String, FormKey)> {
    let Some(source) = world.source.clone() else { return Vec::new() };
    let mut out = Vec::new();
    for sig in sigs {
        for &raw in source.form_ids(sig).iter().filter(|raw| *raw >> 24 == 0) {
            if let Some(eid) = source.read(raw).as_ref().and_then(editor_id).filter(|e| !e.is_empty() && keep(e)) {
                out.push((eid, world.source_key(raw)));
            }
        }
    }
    out
}

fn bone_shatterer_spell(world: &World<'_>) -> Result<u32, ConversionError> {
    let (_, source) = source_editor_ids(world, &[*b"SPEL"], |e| e == "Perk_BoneShatterer_LimbDamageSpell")
        .into_iter()
        .next()
        .ok_or(ConversionError::Missing("Bone Shatterer source ability missing".into()))?;
    world.map_source(source).and_then(|t| world.target_raw(t)).ok_or_else(|| ConversionError::Missing("Bone Shatterer converted ability missing".into()))
}

fn lstring(world: &mut World<'_>, rec: &[u8; 4], field: &[u8; 4], text: &str) -> Vec<u8> {
    match world.strings_mut() {
        Some(strings) => {
            let kind = Kind::for_field(rec, field);
            strings.id_for_text(text, kind).unwrap_or_else(|| strings.allocate(text, kind)).to_le_bytes().to_vec()
        }
        None => format!("{text}\0").into_bytes(),
    }
}

pub fn run(world: &mut World<'_>, _ctx: &Ctx) -> Result<Tally, ConversionError> {
    let mut tally = Tally::default();
    let candidates: Vec<(String, FormKey)> = source_editor_ids(world, CANDIDATE_SIGS, |e| e.starts_with("GHL_"))
        .into_iter()
        .filter_map(|(eid, source)| Some((eid, world.map_source(source)?)))
        .collect();
    let Some((_, feral)) = candidates.iter().find(|(eid, _)| eid == "GHL_SURV_Feral") else { return Ok(tally) };
    let feral = world.target_raw(*feral).and_then(|raw| world.target_record(raw)).ok_or(ConversionError::InvalidData("GHL_SURV_Feral is not in the output".into()))?;

    let glow_eid = "B21_TFA_GhoulGlow";
    let glow_source = FormKey { plugin: world.intern(glow_eid), local: 1 };
    let glow_key = world.allocate_keyed(glow_source, &ConverterKey::new("AVIF.singleton", glow_eid))?;
    let glow_raw = world.target_raw(glow_key).ok_or(ConversionError::InvalidData("ghoul Glow binding".into()))?;
    let mut glow = feral.clone();
    glow.form_id = glow_raw;
    glow.subs.retain(|s| !matches!(&s.sig, b"EDID" | b"FULL" | b"DESC" | b"ANAM"));
    glow.subs.push(sub(b"EDID", format!("{glow_eid}\0")));
    let full = lstring(world, b"AVIF", b"FULL", "Glow");
    glow.subs.push(sub(b"FULL", full));

    let races_eid = "B21_TFA_GhoulAppearanceRaces";
    let races_source = FormKey { plugin: world.intern(races_eid), local: 1 };
    let races_key = world.allocate_keyed(races_source, &ConverterKey::new("FLST.singleton", races_eid))?;
    let races_raw = world.target_raw(races_key).ok_or(ConversionError::InvalidData("ghoul race list binding".into()))?;
    let fo4 = world.intern(FO4);
    let fo4_raw = |local| world.target_raw(FormKey { plugin: fo4, local });
    let human_raw = fo4_raw(HUMAN_RACE).ok_or(ConversionError::InvalidData("Fallout4.esm is not a master".into()))?;
    let rads_raw = fo4_raw(RADS).ok_or(ConversionError::InvalidData("ghoul rads binding".into()))?;
    let mut races = Rec { sig: *b"FLST", form_id: races_raw, flags: 0, version_control: 0, form_version: 0, version2: 0, subs: vec![sub(b"EDID", format!("{races_eid}\0"))] };
    for local in [HUMAN_RACE, HUMAN_CHILD_RACE] {
        races.subs.push(sub(b"LNAM", fo4_raw(local).ok_or(ConversionError::InvalidData("Fallout4.esm is not a master".into()))?.to_le_bytes()));
    }
    for rec in [glow, races] {
        let exists = world.target_record(rec.form_id).is_some();
        let rec = world.encode_target_record(rec)?;
        world.commit(vec![rec]);
        if exists {
            tally.changed += 1;
        } else {
            tally.added += 1;
        }
    }

    let mut changed = Vec::new();
    for (eid, key) in &candidates {
        let Some(mut rec) = world.target_raw(*key).and_then(|raw| world.target_record(raw)) else { continue };
        if !matches!(&rec.sig, b"PERK" | b"SPEL" | b"MGEF" | b"ARMA" | b"HDPT") {
            continue;
        }
        route_glow(&mut rec, rads_raw, glow_raw);
        if rec.sig == *b"PERK" {
            if let Some(rank) = eid.strip_prefix("GHL_BoneShatterer").and_then(|r| r.parse::<usize>().ok()).filter(|r| (1..=3).contains(r)) {
                let spell = bone_shatterer_spell(world)?;
                let fields = world.target_record(spell).ok_or(ConversionError::Missing("Bone Shatterer ability fields missing".into()))?;
                truncate_at_entries(&mut rec, limb_damage_entries(&fields.subs, rank - 1)?);
            }
            if let Some(root_eid) = shared_ability_root(eid) {
                let root_key = candidates.iter().find(|(e, _)| *e == root_eid).ok_or_else(|| ConversionError::InvalidData(format!("Missing ghoul ability root {root_eid}")))?.1;
                // FO76 keeps the shared ability only on rank 1.
                let root_raw = world.target_raw(root_key).ok_or(ConversionError::InvalidData("ghoul ability root binding".into()))?;
                let root = world.target_record(root_raw).ok_or(ConversionError::Missing("ghoul ability root missing".into()))?;
                let entries = ability_entries(&root.subs);
                if entries.is_empty() {
                    return Err(ConversionError::InvalidData(format!("Missing ability entry on {root_eid}")));
                }
                truncate_at_entries(&mut rec, entries);
            }
            normalize_rank(&mut rec);
        }
        if rec.sig == *b"ARMA"
            && matches!(eid.as_str(), "GHL_NakedGhoulHands" | "GHL_NakedGhoulTorso")
            && !rec.subs.iter().any(|s| s.sig == *b"MODL" && u32_at(&s.data, 0) == Some(human_raw))
        {
            rec.subs.push(sub(b"MODL", human_raw.to_le_bytes()));
        }
        if rec.sig == *b"HDPT" {
            rec.subs.retain(|s| s.sig != *b"RNAM");
            rec.subs.push(sub(b"RNAM", races_raw.to_le_bytes()));
        }
        changed.push(world.encode_target_record(rec)?);
    }
    tally.changed += changed.len() as u32;
    tally.upserts = changed;
    Ok(tally)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn condition(function: u16, comparison: f32, parameter: u32) -> Vec<u8> {
        let mut bytes = vec![0; 32];
        bytes[4..8].copy_from_slice(&comparison.to_le_bytes());
        bytes[8..10].copy_from_slice(&function.to_le_bytes());
        bytes[12..16].copy_from_slice(&parameter.to_le_bytes());
        bytes[28..32].copy_from_slice(&(-1i32).to_le_bytes());
        bytes
    }

    #[test]
    fn bone_shatterer_uses_source_magnitudes_and_keeps_rank_weapon_conditions() {
        let mut subs = Vec::new();
        for magnitude in [25.0f32, 50.0, 75.0] {
            let mut efit = magnitude.to_le_bytes().to_vec();
            efit.extend([0; 8]);
            subs.extend([
                sub(b"EFID", 123u32.to_le_bytes()),
                sub(b"EFIT", efit),
                sub(b"CTDA", condition(682, 1.0, 0x0100_0444)),
                sub(b"CTDA", condition(560, 1.0, 0x0100_0445)),
                sub(b"CTDA", condition(448, 0.0, 0x0100_0446)),
            ]);
        }
        for rank in 0..3 {
            let entries = limb_damage_entries(&subs, rank).unwrap();
            assert_eq!(entries[1].data, [0x73, 3, 3]);
            assert_eq!(entries[3].data, subs[2].data);
            assert_eq!(entries[7].data, (1.25 + 0.25 * rank as f32).to_le_bytes());
        }
        let mut without_identity = subs.clone();
        without_identity.remove(3);
        assert_eq!((limb_damage_entries(&without_identity, 0).unwrap_err()).to_string(), "Bone Shatterer conditions missing");
        subs[3].data[8..10].copy_from_slice(&10017u16.to_le_bytes());
        assert!(limb_damage_entries(&subs, 0).is_err());
        assert!(limb_damage_entries(&subs, 3).is_err());
    }

    #[test]
    fn glow_routing_rewrites_only_rads_condition_reads() {
        let mut rads = condition(14, 180.0, 0x2E1);
        rads[0] = 0x60;
        let mut rec = Rec { sig: *b"SPEL", form_id: 0x0100_0801, flags: 0, version_control: 0, form_version: 131, version2: 0, subs: vec![sub(b"CTDA", rads.clone()), sub(b"DATA", rads.clone())] };
        route_glow(&mut rec, 0x2E1, 0x0100_0800);
        assert_eq!(u32_at(&rec.subs[0].data, 12), Some(0x0100_0800));
        assert_eq!(rec.subs[0].data[..12], rads[..12]);
        assert_eq!(rec.subs[1].data, rads);
    }

    #[test]
    fn shared_abilities_are_granted_at_every_rank_with_zero_based_ranks() {
        let root = [
            sub(b"DATA", [0, 0, 1, 0, 1]),
            sub(b"PRKE", [1, 1, 0]),
            sub(b"DATA", 0x0100_1234u32.to_le_bytes()),
            sub(b"PRKF", []),
            sub(b"NNAM", [0; 4]),
            sub(b"PRKE", [2, 1, 0]),
            sub(b"DATA", [134, 3, 2]),
            sub(b"PRKF", []),
        ];
        let mut rank = Rec { sig: *b"PERK", form_id: 1, flags: 0, version_control: 0, form_version: 131, version2: 0, subs: vec![sub(b"EDID", *b"x\0"), sub(b"PRKE", [2, 1, 0])] };
        truncate_at_entries(&mut rank, ability_entries(&root));
        normalize_rank(&mut rank);
        let sigs: Vec<[u8; 4]> = rank.subs.iter().map(|s| s.sig).collect();
        assert_eq!(sigs, [*b"EDID", *b"PRKE", *b"DATA", *b"PRKF"]);
        assert_eq!(rank.subs[1].data, [1, 0, 0]);
        for family in SHARED_ABILITIES {
            for number in 1..=3 {
                assert_eq!(shared_ability_root(&format!("{family}{number:02}")), Some(format!("{family}01")));
            }
        }
        assert_eq!(shared_ability_root("GHL_RadiationPower01"), None);
    }
}

//! VMAD byte walkers the Skyrim hooks use, and the creature attack-script tables.

const VMAD_VERSION: u16 = 6;
const VMAD_OBJECT_FORMAT: u16 = 2;

struct Reader<'a> {
    bytes: &'a [u8],
    offset: usize,
}

impl<'a> Reader<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Reader { bytes, offset: 0 }
    }

    fn take(&mut self, count: usize) -> Option<&'a [u8]> {
        let end = self.offset.checked_add(count)?;
        let value = self.bytes.get(self.offset..end)?;
        self.offset = end;
        Some(value)
    }

    fn u8(&mut self) -> Option<u8> {
        self.take(1).map(|b| b[0])
    }

    fn u16(&mut self) -> Option<u16> {
        Some(u16::from_le_bytes(self.take(2)?.try_into().ok()?))
    }

    fn i32(&mut self) -> Option<i32> {
        Some(i32::from_le_bytes(self.take(4)?.try_into().ok()?))
    }

    fn string_bytes(&mut self) -> Option<&'a [u8]> {
        let length = self.u16()? as usize;
        self.take(length)
    }

    fn count(&mut self) -> Option<usize> {
        usize::try_from(self.i32()?).ok()
    }
}

fn skip_struct(r: &mut Reader<'_>, format: u16) -> Option<()> {
    for _ in 0..r.count()? {
        r.string_bytes()?;
        let kind = r.u8()?;
        r.u8()?;
        skip_value(r, kind, format)?;
    }
    Some(())
}

fn skip_value(r: &mut Reader<'_>, kind: u8, format: u16) -> Option<()> {
    match kind {
        0 | 6 => {}
        1 => {
            r.take(8)?;
        }
        2 => {
            r.string_bytes()?;
        }
        3 | 4 | 16 => {
            r.take(4)?;
        }
        5 => {
            r.take(1)?;
        }
        7 => skip_struct(r, format)?,
        11 => {
            let n = r.count()?;
            r.take(n.checked_mul(8)?)?;
        }
        12 => {
            for _ in 0..r.count()? {
                r.string_bytes()?;
            }
        }
        13 | 14 => {
            let n = r.count()?;
            r.take(n.checked_mul(4)?)?;
        }
        15 => {
            let n = r.count()?;
            r.take(n)?;
        }
        17 => {
            for _ in 0..r.count()? {
                skip_struct(r, format)?;
            }
        }
        _ => return None,
    }
    Some(())
}

pub fn map_top_level_script_names(existing: &mut Vec<u8>, map_name: &mut dyn FnMut(&str) -> Option<String>) -> Option<usize> {
    let mut r = Reader::new(existing);
    if !matches!(r.u16()?, 5 | 6) {
        return None;
    }
    let format = r.u16()?;
    if !matches!(format, 1 | 2) {
        return None;
    }
    let count = r.u16()?;
    let mut replacements = Vec::new();
    for _ in 0..count {
        let start = r.offset;
        let name = std::str::from_utf8(r.string_bytes()?).ok()?;
        let end = r.offset;
        if let Some(name) = map_name(name) {
            let mut encoded = u16::try_from(name.len()).ok()?.to_le_bytes().to_vec();
            encoded.extend_from_slice(name.as_bytes());
            replacements.push((start..end, encoded));
        }
        r.u8()?;
        for _ in 0..r.u16()? {
            r.string_bytes()?;
            let kind = r.u8()?;
            r.u8()?;
            skip_value(&mut r, kind, format)?;
        }
    }
    let changed = replacements.len();
    for (span, encoded) in replacements.into_iter().rev() {
        existing.splice(span, encoded);
    }
    Some(changed)
}

/// Appends object properties (`name`, raw FormID) to the top-level scripts `properties` names (VMAD v6/2 only).
pub fn add_top_level_object_properties(existing: &mut Vec<u8>, properties: &mut dyn FnMut(&str) -> Option<Vec<(String, u32)>>) -> Option<()> {
    let mut r = Reader::new(existing);
    if r.u16()? != VMAD_VERSION || r.u16()? != VMAD_OBJECT_FORMAT {
        return None;
    }
    let count = r.u16()?;
    let mut replacements = Vec::new();
    for _ in 0..count {
        let name = std::str::from_utf8(r.string_bytes()?).ok()?;
        let additions = properties(name)?;
        r.u8()?;
        let start = r.offset;
        let property_count = r.u16()?;
        let mut present = std::collections::BTreeSet::new();
        for _ in 0..property_count {
            present.insert(std::str::from_utf8(r.string_bytes()?).ok()?.to_ascii_lowercase());
            let kind = r.u8()?;
            r.u8()?;
            skip_value(&mut r, kind, VMAD_OBJECT_FORMAT)?;
        }
        if additions.is_empty() {
            continue;
        }
        let new_count = property_count.checked_add(u16::try_from(additions.len()).ok()?)?;
        let mut encoded = new_count.to_le_bytes().to_vec();
        encoded.extend_from_slice(&existing[start + 2..r.offset]);
        for (property, raw) in additions {
            if !present.insert(property.to_ascii_lowercase()) {
                return None;
            }
            encoded.extend_from_slice(&u16::try_from(property.len()).ok()?.to_le_bytes());
            encoded.extend_from_slice(property.as_bytes());
            encoded.extend_from_slice(&[1, 1]);
            encoded.extend_from_slice(&0u16.to_le_bytes());
            encoded.extend_from_slice(&(-1i16).to_le_bytes());
            encoded.extend_from_slice(&raw.to_le_bytes());
        }
        replacements.push((start..r.offset, encoded));
    }
    for (span, encoded) in replacements.into_iter().rev() {
        existing.splice(span, encoded);
    }
    Some(())
}

/// Ported creature attack scripts (`ports.rs`) and trap scripts (`traps.rs`): source → target class.
const SCRIPT_PORTS: &[(&str, &str)] = &[
    ("voicepusheffectscript", "B21_SkyrimVoicePushEffect"),
    ("magicabsorbfxscript", "B21_SkyrimAbsorbFXEffect"),
    ("AlduinInvulnerabilityEffectScript", "B21_SkyrimAlduinInvulnerability"),
    ("atronachfrostscript", "B21_SkyrimAtronachFrost"),
    ("DLC1ChaurusFlyerFXSCRIPT", "B21_SkyrimChaurusFlyerFX"),
    ("DLC1DeerFXGlowScript", "B21_SkyrimDeerFXGlow"),
    ("DLC1FXDeathHoundSCRIPT", "B21_SkyrimDeathHoundFX"),
    ("DLC1FXDwarvenCenturionSCRIPT", "B21_SkyrimDLC1CenturionFX"),
    ("DLC1GargoyleBruteHandFXScript", "B21_SkyrimGargoyleBruteHandFX"),
    ("DLC1SabreCatFXGlowScript", "B21_SkyrimSabreCatFXGlow"),
    ("DLC1SoulCairnCreatureFX", "B21_SkyrimSoulCairnCreatureFX"),
    ("DLC2AshSpawnConstantFX", "B21_SkyrimAshSpawnConstantFX"),
    ("DLC2AshSpawnDisintegrateDeathFX", "B21_SkyrimAshSpawnDeathFX"),
    ("DLC2dunKarstaagIceWraithParticles", "B21_SkyrimKarstaagIceWraithFX"),
    ("DLC2FXInsturmentsAttachSCRIPT", "B21_SkyrimInstrumentsAttachFX"),
    ("DLC2FXScrib", "B21_SkyrimScribFX"),
    ("DragonPriestActorScript", "B21_SkyrimDragonPriestActor"),
    ("DraugrFXScript", "B21_SkyrimDraugrFX"),
    ("FlameAtronachEffectScript", "B21_SkyrimFlameAtronachFX"),
    ("FXAtronachStormSCRIPT", "B21_SkyrimAtronachStormFX"),
    ("FXChaurusScript", "B21_SkyrimChaurusFX"),
    ("FXDragonBloodDamageScript", "B21_SkyrimDragonBloodDamageFX"),
    ("FxDraugrMagicScript", "B21_SkyrimDraugrMagicFX"),
    ("FXDwarvenCenturionSCRIPT", "B21_SkyrimCenturionFX"),
    ("FXDwarvenSphereScript", "B21_SkyrimDwarvenSphereFX"),
    ("FXDwarvenSpiderSCRIPT", "B21_SkyrimDwarvenSpiderFX"),
    ("FXMG07DogScript", "B21_SkyrimMG07DogFX"),
    ("FXSkeletonNecroScript", "B21_SkyrimSkeletonNecroFX"),
    ("FXWitchlightAttachSCRIPT", "B21_SkyrimWitchlightAttachFX"),
    ("icewraithparticlesscript", "B21_SkyrimIceWraithParticles"),
    ("magicAttachAshPileOnDeath", "B21_SkyrimAttachAshPileOnDeath"),
    ("magiceffectshadersonendscript", "B21_SkyrimEffectShadersOnEnd"),
    ("magicimodbeginloopend", "B21_SkyrimImodBeginLoopEnd"),
    ("MagicImodOnPlayerHitScript", "B21_SkyrimImodOnPlayerHit"),
    ("magicNightEyeScript", "B21_SkyrimNightEye"),
    ("MagicPlayEffectShaderOnHitScript", "B21_SkyrimEffectShaderOnHit"),
    ("magicProjectileStormScript", "B21_SkyrimProjectileStorm"),
    ("magicSetActorAlphaScript", "B21_SkyrimSetActorAlpha"),
    ("MG01FireEffectScript", "B21_SkyrimMG01FireEffect"),
    ("MG01QuestScript", "B21_SkyrimMG01Quest"),
    ("NoFlightAbilityScript", "B21_SkyrimNoFlightAbility"),
    ("ReanimateAshPile", "B21_SkyrimReanimateAshPile"),
    ("sprigganCallAnimalsAOE", "B21_SkyrimSprigganCallAnimals"),
    ("SprigganFXSCRIPT", "B21_SkyrimSprigganFX"),
    ("SprigganSwarmActorSCRIPT", "B21_SkyrimSprigganSwarmActor"),
    ("wispActorScript", "B21_SkyrimWispActor"),
    ("WispShadeActorScript", "B21_SkyrimWispShadeActor"),
    ("TrapBear", "B21_SkyrimTrapBear"),
    ("TrapHitBase", "B21_SkyrimTrapHitBase"),
    ("TrapTriggerBase", "B21_SkyrimTrapTriggerBase"),
    ("PressurePlate", "B21_SkyrimPressurePlate"),
    ("TrapFirePlate", "B21_SkyrimTrapFirePlate"),
    ("DLC2VahlokstombTrapPlateSCRIPT", "B21_SkyrimVahloksTrapPlate"),
];

pub fn target_script_name(source: &str) -> Option<&'static str> {
    SCRIPT_PORTS.iter().find_map(|(original, target)| original.eq_ignore_ascii_case(source).then_some(*target))
}

/// The actor values a ported script reads through `B21AV_*` properties.
pub fn actor_values(target_script: &str) -> &'static [&'static str] {
    match target_script {
        "B21_SkyrimAtronachFrost" | "B21_SkyrimDeerFXGlow" | "B21_SkyrimDeathHoundFX" | "B21_SkyrimSabreCatFXGlow" | "B21_SkyrimAshSpawnConstantFX" | "B21_SkyrimScribFX" | "B21_SkyrimAtronachStormFX" | "B21_SkyrimFlameAtronachFX"
        | "B21_SkyrimDragonBloodDamageFX" => &["Health"],
        "B21_SkyrimSprigganCallAnimals" => &["Aggression", "Confidence"],
        "B21_SkyrimSprigganFX" => &["Variable07"],
        "B21_SkyrimWispActor" => &["Health", "Magicka", "Variable06", "Variable07"],
        _ => &[],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vmad(version: u16, scripts: &[(&str, &[(&str, u32)])]) -> Vec<u8> {
        let mut out = version.to_le_bytes().to_vec();
        out.extend_from_slice(&2u16.to_le_bytes());
        out.extend_from_slice(&(scripts.len() as u16).to_le_bytes());
        for (name, props) in scripts {
            out.extend_from_slice(&(name.len() as u16).to_le_bytes());
            out.extend_from_slice(name.as_bytes());
            out.push(0);
            out.extend_from_slice(&(props.len() as u16).to_le_bytes());
            for (p, raw) in *props {
                out.extend_from_slice(&(p.len() as u16).to_le_bytes());
                out.extend_from_slice(p.as_bytes());
                out.extend_from_slice(&[1, 1, 0, 0, 0xFF, 0xFF]);
                out.extend_from_slice(&raw.to_le_bytes());
            }
        }
        out
    }

    #[test]
    fn walkers_rename_retain_and_add_properties() {
        let mut v = vmad(5, &[("DraugrFXScript", &[]), ("MG01QuestScript", &[("A", 1)])]);
        assert_eq!(map_top_level_script_names(&mut v, &mut |n| target_script_name(n).map(str::to_owned)), Some(2));
        assert_eq!(v, vmad(5, &[("B21_SkyrimDraugrFX", &[]), ("B21_SkyrimMG01Quest", &[("A", 1)])]));
        let mut a = vmad(6, &[("B21_SkyrimFlameAtronachFX", &[])]);
        assert!(add_top_level_object_properties(&mut a, &mut |_| Some(vec![("B21AV_Health".into(), 0x2D4)])).is_some());
        assert_eq!(a, vmad(6, &[("B21_SkyrimFlameAtronachFX", &[("B21AV_Health", 0x2D4)])]));
        // Version 5 is not bound: the binding needs the FO4 VMAD version.
        assert!(add_top_level_object_properties(&mut vmad(5, &[]), &mut |_| Some(Vec::new())).is_none());
    }
}

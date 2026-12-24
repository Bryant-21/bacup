//! Mapper seeding for Starfield->FO4.
//!
//! Two seeds, both by EditorID: [`seed_equivalents`] maps the actor values and damage types FO4 names
//! differently ([`VANILLA_EQUIVALENTS`]), then the generic preflight EditorID remap: a source record
//! whose (lowercased EditorID, signature) names a target-preflight row maps to that row's record, unless
//! the mapper's remap gate refuses the signature (every Starfield record type FO4 blocks for cross-game
//! sources, CELL, PACK, FLST). Existing mappings win.

use conv_core::plugin::Sig;
use conv_rules_fo76::translate::dialogue::{XDI_MASTER_NAME, XDI_SCENE_KEYWORD_FORM_ID};
use conv_translate::driver::mapper::{allows_remap, MapperState};
use conv_translate::site::FormKey;
use conv_translate::world::World;
use rustc_hash::FxHashMap;

/// One target preflight row: EditorID (as written), the target record, its signature.
pub struct PreflightRow {
    pub editor_id: String,
    pub target: FormKey,
    pub sig: Sig,
}

/// Starfield record (signature, EditorID) -> the FO4 record (EditorID) that plays its part, where the names differ
/// (same-named ones take the preflight remap). The damage types invert fo4:starfield's
/// `fo4_starfield::weapon::DAMAGE_TYPES`; each Starfield damage type's resistance actor value (its `DMGT.DNAM`) maps to
/// that FO4 type's resistance. Starfield's shield, structural and environmental damage have no FO4 counterpart and stay
/// converted. Starfield `EFSH` look up `.mat` materials FO4 cannot read, so the elemental, crit, stealth and teleport
/// effect shaders take FO4's.
pub const VANILLA_EQUIVALENTS: &[(&Sig, &str, &str)] = &[
    (b"DMGT", "Stim_dt_Physical", "dtPhysical"),
    (b"DMGT", "Stim_dt_piercing", "dtPhysical"),
    (b"DMGT", "dtElectromagnetic", "dtElectrical"),
    (b"DMGT", "Stim_dt_shocking", "dtElectrical"),
    (b"DMGT", "Stim_dt_flame", "dtFire"),
    (b"DMGT", "dtFire_DONOTUSE", "dtFire"),
    (b"DMGT", "Stim_dt_freezing", "dtCryo"),
    (b"DMGT", "dtToxic", "dtPoison"),
    (b"AVIF", "Stim_Resist_Piercing", "DamageResist"),
    (b"AVIF", "ElectromagneticDamageResist", "ElectricResist"),
    (b"AVIF", "Stim_Resist_Shocking", "ElectricResist"),
    (b"AVIF", "ElectricResist_DONOTUSE", "ElectricResist"),
    (b"AVIF", "Stim_Resist_Flame", "FireResist"),
    (b"AVIF", "FireResist_DONOTUSE", "FireResist"),
    (b"AVIF", "FrostResist_DONOTUSE", "FrostResist"),
    (b"AVIF", "ENV_Resist_Radiation", "RadResistExposure"),
    // Starfield's sprint/stamina pool (drained by sprinting and melee) is FO4's action points.
    (b"AVIF", "Oxygen", "ActionPoints"),
    (b"AVIF", "PlayerReloadSpeedMult", "WeapReloadSpeedMult"),
    (b"AVIF", "PlayerMeleeDamageMult", "MeleeDamage"),
    (b"EFSH", "Damage_Fire01_FXShader", "FireHitFXS"),
    (b"EFSH", "IncendiaryLegendary_FXS", "FireHitFXS"),
    (b"EFSH", "ArtifactPower_SolarFlareBurningFXS", "FireHitFXS"),
    (b"EFSH", "Crit_FireDisolve_FXS", "CritFireFXS"),
    (b"EFSH", "CritLaserDisintegration", "CritLaserFXS"),
    (b"EFSH", "RadioActiveLegendary_FXS", "LegendaryRadiationFXS01"),
    (b"EFSH", "PoisonLegendary_FXS", "LegendaryPoisonDamageFXS01"),
    (b"EFSH", "CorrosiveLegendary_FXS", "PoisonDamageFXS"),
    (b"EFSH", "StunHitShader_FXS", "ShockDamageFXS"),
    (b"EFSH", "ArtifactPower_SunlessSpaceFrozenFXS", "CryoFreezeFXS01"),
    (b"EFSH", "ShipAbility_CloakingFXS", "StealthBoyInvisibilityEffect"),
    (b"EFSH", "ArtifactPower_VoidInvisibleFXS", "StealthBoyInvisibilityEffect"),
    (b"EFSH", "Armor_VoidFormFXS", "StealthBoyInvisibilityEffect"),
    (b"EFSH", "Starborn_EntryShader", "TeleportInFXS"),
    (b"EFSH", "Starborn_DeathShader", "TeleportOutFXS"),
    (b"EFSH", "GrenadeTrajectoryEndPointFXS", "GrenadeTrajectoryFXS"),
    // The engine's currency and lock pick: vendors, scripts and locks only know FO4's.
    (b"MISC", "Credits", "Caps001"),
    (b"MISC", "Digipick", "BobbyPin"),
    // Starfield renamed FO4's legendary attach point (both 1E32C8): rank-1 legendary mods attach where
    // FO4's roller attaches its own (`crate::legendary`).
    (b"KYWD", "ap_Legendary_rank_1", "ap_Legendary"),
    // The lift that carries attached refs: Starfield's has an animation graph FO4 cannot run. `Elevator_*` scripts
    // drive FO4's (`script_patches/Starfield/ElevatorMasterScript.psc`), scaled by [`PLATFORM_HELPER_SCALE`].
    (b"ACTI", "PlatformHelperFree01", "platformhelperfree01"),
];

/// Starfield's `PlatformHelperFree01`.
pub const PLATFORM_HELPER: u32 = 0x0162EC;

/// Travel at scale 1: 16 m for Starfield's helper, 1024 units for FO4's.
pub const PLATFORM_HELPER_SCALE: f32 = 16.0 * super::util::STARFIELD_METERS_TO_FO4_UNITS / 1024.0;

/// Record-less engine actor values both games number alike (Starfield kept FO4's hard-coded ids and
/// turned the action-point pool into oxygen): Starfield's O2 recovery rate effects name 0x2D8
/// (`ActionPointsRate`) and 0x359 (`ActionPointsRateMult`), `FortifyReloadSpeedMult` 0x2D3
/// (`WeapReloadSpeedMult`), `ReflectDamageEffect` 0x35F (`ReflectDamage`). FO4's preflight built-ins.
pub const SHARED_HARDCODED_ACTOR_VALUES: &[(u32, &str)] = &[(0x2D3, "WeapReloadSpeedMult"), (0x2D8, "ActionPointsRate"), (0x359, "ActionPointsRateMult"), (0x35F, "ReflectDamage")];

/// Record-less engine references both games hard-code at the same id: `PlayerRef` (0x14). Without
/// the seed a condition or script naming the player resolves to the output plugin's `0x000014`.
pub const SHARED_ENGINE_REFERENCES: &[u32] = &[0x14];

/// Engine actor values (id = 0x2BC + `ActorValue::RegisterActorValues` slot) whose slot carries the
/// same name in Starfield CK 1.15.222 and FO4 CK 1.11.137 (`modkit re decomp`): Confidence 0x2BD,
/// Suspicious 0x2EC, Variable01 0x301, ... Inclusive ranges.
pub const SHARED_ENGINE_ACTOR_VALUES: &[(u32, u32)] = &[
    (0x2BC, 0x2BF), (0x2C1, 0x2D4), (0x2D6, 0x2D7), (0x2D9, 0x2DA), (0x2DC, 0x2DC), (0x2DE, 0x2E0), (0x2E3, 0x2ED), (0x2EF, 0x312),
    (0x314, 0x335), (0x337, 0x337), (0x339, 0x341), (0x343, 0x343), (0x345, 0x345), (0x348, 0x34B), (0x34E, 0x34E), (0x354, 0x354),
    (0x356, 0x358), (0x35A, 0x384), (0x388, 0x389),
];

/// The Starfield engine actor values FO4 does not register that Starfield.esm references (AV-typed condition
/// parameters, PERK entry-point parameters, MGEF actor values, PRPS rows, OMOD rows), named by the Starfield
/// 1.16.244 RegisterActorValues (`modkit re decomp 0xd96b20`); each becomes an output AVIF
/// ([`conv_translate::engine_actor_values`]), ElectromagneticDamageResist FO4's ElectricResist
/// ([`fo4_actor_value_editor_id`]).
// shortcut: the reference set is read from Starfield.esm once; re-scan the source when it adds engine values.
pub const STARFIELD_ENGINE_ACTOR_VALUES: &[conv_translate::engine_actor_values::EngineActorValue] = &[
    (0x2E1, "ENV_Damage"),
    (0x2E2, "ENV_Capacity"),
    (0x2EE, "ENV_DamageHealthMax"),
    (0x313, "ENV_Damage_Soak"),
    (0x338, "WorkshopProduceUntilNextCycle"),
    (0x342, "ProduceUses"),
    (0x34F, "CarbonDioxide"),
    (0x351, "CarbonDioxideRate"),
    (0x352, "CarbonDioxideRateMult"),
    (0x353, "StarPowerRateMult"),
    (0x385, "StarPower"),
    (0x386, "StarPowerRecoverRate"),
    (0x387, "OrganicResourceType"),
    (0x390, "Invulnerable"),
    (0x392, "ElectromagneticDamageResist"),
    (0x39D, "DockingPermission"),
    (0x39E, "Electromagnetic Health"),
    (0x39F, "ElectromagneticRecoverRateMult"),
    (0x3A0, "ElectromagneticRecoverRate"),
    (0x3A1, "ElectromagneticToDamageConversionRate"),
    (0x3A2, "WorkshopPowerConnectionAndReceiver"),
    (0x3AC, "Legendary Rank"),
    (0x3B1, "Security Menu Max Autoattempt Points"),
];

/// The FO4 actor value EditorID a Starfield actor value EditorID plays as ([`VANILLA_EQUIVALENTS`]), else itself.
pub fn fo4_actor_value_editor_id(editor_id: &str) -> &str {
    VANILLA_EQUIVALENTS.iter().find(|(sig, source, _)| *sig == b"AVIF" && source.eq_ignore_ascii_case(editor_id)).map_or(editor_id, |(_, _, target)| target)
}

/// Starfield `HealthAnim{Head,LeftArm,RightArm,LeftLeg,RightLeg,Torso}Condition` → FO4's Perception,
/// LeftAttack, RightAttack, LeftMobility, RightMobility, Endurance condition.
pub const LIMB_CONDITIONS: &[(u32, u32)] = &[(0x38A, 0x36C), (0x38B, 0x36E), (0x38C, 0x36F), (0x38D, 0x370), (0x38E, 0x371), (0x38F, 0x36D)];

fn engine_pairs() -> impl Iterator<Item = (u32, u32)> {
    let same = SHARED_ENGINE_REFERENCES.iter().copied().chain(SHARED_ENGINE_ACTOR_VALUES.iter().flat_map(|&(a, b)| a..=b));
    same.map(|id| (id, id)).chain(LIMB_CONDITIONS.iter().copied())
}

fn seed_engine_references(world: &mut World) -> usize {
    let Some(fo4) = world.names.get("Fallout4.esm") else { return 0 };
    let mut seeded = 0;
    for (local, target) in engine_pairs() {
        if world.source.read(local).is_some() {
            continue;
        }
        let Some(source) = world.source_key(local) else { continue };
        if let std::collections::hash_map::Entry::Vacant(v) = world.mapper.entry(source) {
            v.insert(FormKey { plugin: fo4, local: target });
            seeded += 1;
        }
    }
    seeded
}

pub(super) fn editor_id(world: &World, raw: u32) -> Option<String> {
    let rec = world.source.read(raw)?;
    rec.subs.iter().find(|s| s.sig == *b"EDID").map(|s| String::from_utf8_lossy(s.data.split(|&b| b == 0).next().unwrap_or(&[])).into_owned())
}

/// Seeds [`VANILLA_EQUIVALENTS`] from `preflight` (the FO4 built-in actor values included); returns
/// how many source records it mapped.
pub fn seed_equivalents(world: &mut World, state: &MapperState, preflight: &[PreflightRow]) -> usize {
    let mut seeded = seed_engine_references(world);
    if !state.options.use_base_game_assets {
        return seeded;
    }
    for &(sig, source_eid, target_eid) in VANILLA_EQUIVALENTS {
        let Some(target) = preflight.iter().find(|r| r.sig == *sig && r.editor_id.eq_ignore_ascii_case(target_eid)).map(|r| r.target) else { continue };
        let sources: Vec<u32> = world.source.form_ids(sig).iter().copied().filter(|&raw| editor_id(world, raw).is_some_and(|e| e.eq_ignore_ascii_case(source_eid))).collect();
        for raw in sources {
            let Some(source) = world.source_key(raw) else { continue };
            if let std::collections::hash_map::Entry::Vacant(v) = world.mapper.entry(source) {
                v.insert(target);
                seeded += 1;
            }
        }
    }
    for &(local, target_eid) in SHARED_HARDCODED_ACTOR_VALUES {
        let Some(target) = preflight.iter().find(|r| r.sig == *b"AVIF" && r.editor_id.eq_ignore_ascii_case(target_eid)).map(|r| r.target) else { continue };
        if world.source.read(local).is_some() {
            continue;
        }
        let Some(source) = world.source_key(local) else { continue };
        if let std::collections::hash_map::Entry::Vacant(v) = world.mapper.entry(source) {
            v.insert(target);
            seeded += 1;
        }
    }
    seeded
}

/// Seeds `world.mapper` from `preflight` (and the XDI scene keyword as itself when XDI.esm is a master);
/// returns how many source records it mapped.
pub fn seed_mapper(world: &mut World, state: &MapperState, preflight: &[PreflightRow]) -> usize {
    if world.masters.iter().any(|m| m.name.eq_ignore_ascii_case(XDI_MASTER_NAME)) {
        let xdi = FormKey { plugin: world.names.intern(XDI_MASTER_NAME), local: XDI_SCENE_KEYWORD_FORM_ID };
        world.mapper.insert(xdi, xdi);
    }
    if preflight.is_empty() || !state.options.use_base_game_assets {
        return 0;
    }
    let mut targets: FxHashMap<(String, Sig), FormKey> = FxHashMap::default();
    for row in preflight.iter().filter(|r| !r.editor_id.is_empty()) {
        targets.entry((row.editor_id.to_ascii_lowercase(), row.sig)).or_insert(row.target);
    }
    let mut seeded = 0;
    let sigs: Vec<Sig> = world.source_defs.recs.keys().copied().collect();
    for sig in sigs {
        for &raw in world.source.form_ids(&sig) {
            let Some(rec) = world.source.read(raw) else { continue };
            let Some(eid) = rec.subs.iter().find(|s| s.sig == *b"EDID").map(|s| String::from_utf8_lossy(s.data.split(|&b| b == 0).next().unwrap_or(&[])).into_owned()) else { continue };
            if eid.is_empty() || !allows_remap(&state.options, &sig, &eid) {
                continue;
            }
            let (Some(source), Some(&target)) = (world.source_key(raw), targets.get(&(eid.to_ascii_lowercase(), sig))) else { continue };
            if state.options.blocked_sources.contains(&source) { continue; }
            if let std::collections::hash_map::Entry::Vacant(v) = world.mapper.entry(source) {
                v.insert(target);
                seeded += 1;
            }
        }
    }
    seeded
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use conv_core::plugin::{Plugin, Rec, Sub};
    use conv_translate::driver::mapper::{EidIndex, MapperState};
    use conv_translate::driver::mapper_options;
    use conv_translate::world::RunConfig;

    fn rec(sig: &[u8; 4], id: u32, eid: &str) -> Rec {
        Rec { sig: *sig, flags: 0, form_id: id, version_control: 0, form_version: 0, version2: 0, subs: vec![Sub { sig: *b"EDID", data: format!("{eid}\0").into_bytes() }] }
    }

    #[test]
    fn preflight_rows_seed_by_editor_id_except_blocked_signatures_and_cell() {
        let source = Plugin::from_records("Starfield.esm", &[], &[rec(b"KYWD", 0x800, "Wrench"), rec(b"CELL", 0x801, "Wrench"), rec(b"MISC", 0x802, "Other"), rec(b"MISC", 0x803, "Wrench")]).unwrap();
        let config = RunConfig { source_game: "starfield".into(), target_game: "fo4".into(), output_plugin: "Starfield.esm".into(), target_localized: true };
        let mut world = World::new(config, Arc::new(source), false, Default::default(), Vec::new(), Vec::new()).unwrap();
        let mut state = MapperState::new(mapper_options(&world), Arc::new(EidIndex::default()));
        let fo4 = world.names.get("Fallout4.esm").unwrap();
        let rows = [PreflightRow { editor_id: "WRENCH".into(), target: FormKey { plugin: fo4, local: 0x14 }, sig: *b"KYWD" }, PreflightRow { editor_id: "Wrench".into(), target: FormKey { plugin: fo4, local: 0x15 }, sig: *b"CELL" }];
        assert_eq!(seed_mapper(&mut world, &state, &rows), 1);
        let src = world.source_key(0x800).unwrap();
        assert_eq!(world.mapper.get(&src), Some(&FormKey { plugin: fo4, local: 0x14 }));
        world.mapper.clear();
        state.options.blocked_sources.insert(src);
        assert_eq!(seed_mapper(&mut world, &state, &rows), 0);
        assert!(!world.mapper.contains_key(&src));
    }

    #[test]
    fn differently_named_actor_values_and_damage_types_map_to_their_fo4_counterparts() {
        let source = Plugin::from_records("Starfield.esm", &[], &[rec(b"AVIF", 0x2D5, "Oxygen"), rec(b"DMGT", 0x208DCD, "Stim_dt_piercing"), rec(b"AVIF", 0x391, "ShieldDamageResist"), rec(b"ACTI", PLATFORM_HELPER, "PlatformHelperFree01")]).unwrap();
        let config = RunConfig { source_game: "starfield".into(), target_game: "fo4".into(), output_plugin: "Starfield.esm".into(), target_localized: true };
        let mut world = World::new(config, Arc::new(source), false, Default::default(), Vec::new(), Vec::new()).unwrap();
        let state = MapperState::new(mapper_options(&world), Arc::new(EidIndex::default()));
        let fo4 = world.names.get("Fallout4.esm").unwrap();
        let rows = [
            PreflightRow { editor_id: "ActionPoints".into(), target: FormKey { plugin: fo4, local: 0x2D5 }, sig: *b"AVIF" },
            PreflightRow { editor_id: "dtPhysical".into(), target: FormKey { plugin: fo4, local: 0x60A87 }, sig: *b"DMGT" },
            PreflightRow { editor_id: "ReflectDamage".into(), target: FormKey { plugin: fo4, local: 0x35F }, sig: *b"AVIF" },
            PreflightRow { editor_id: "platformhelperfree01".into(), target: FormKey { plugin: fo4, local: 0x539CB }, sig: *b"ACTI" },
        ];
        let engine = engine_pairs().filter(|(s, _)| *s != 0x35F).count();
        assert_eq!(seed_equivalents(&mut world, &state, &rows), engine + 4, "0x35F is a shared slot and a hard-coded equivalent");
        let get = |raw| world.mapper.get(&world.source_key(raw).unwrap()).copied();
        assert_eq!(get(0x14), Some(FormKey { plugin: fo4, local: 0x14 }), "PlayerRef");
        assert_eq!(get(0x2BD), Some(FormKey { plugin: fo4, local: 0x2BD }), "Confidence");
        assert_eq!(get(0x38F), Some(FormKey { plugin: fo4, local: 0x36D }), "torso → EnduranceCondition");
        assert_eq!(get(0x313), None, "ENV_Damage_Soak has no FO4 slot");
        assert_eq!(world.mapper.get(&world.source_key(0x35F).unwrap()), Some(&FormKey { plugin: fo4, local: 0x35F }));
        let get = |raw| world.mapper.get(&world.source_key(raw).unwrap()).copied();
        assert_eq!(get(0x2D5), Some(FormKey { plugin: fo4, local: 0x2D5 }));
        assert_eq!(get(0x208DCD), Some(FormKey { plugin: fo4, local: 0x60A87 }));
        assert_eq!(get(0x391), None);
        assert_eq!(get(PLATFORM_HELPER), Some(FormKey { plugin: fo4, local: 0x539CB }));
    }
}

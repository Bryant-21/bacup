//! Pair policy the driver applies itself: which signatures and source records the mapper may remap to a
//! vanilla record by EditorID, which FO76 collisions are renamed, and the base-asset namespace. Data, not
//! rules; every list says why an entry is there.

use conv_core::plugin::Sig;

pub const FO76_MASTER: &str = "SeventySix.esm";

/// FO76 → FO4: signatures whose namesakes stay source-owned (placed world objects, INNR rulesets with different
/// content, shared container/NPC names with different inventories and stats). INNR: FO76 and FO4 share object ids
/// for `dn_PowerArmor`, `dn_CommonGun` and the like while the rulesets differ (357 rules to 120), so a remap leaves
/// FO76 gear unnamed. CONT: FO4's `Vault_Locker_01` has perk rolls and rare vault gear. NPC_: FO4's Warlords are
/// uncapped.
const FO76_BLOCKED_SIGS: &[&Sig] = &[b"STAT", b"SCOL", b"MSTT", b"INNR", b"CONT", b"PERK", b"NPC_"];

/// Every other source → FO4: a shared EditorID is a naming coincidence for world objects (Skyrim's and
/// FO4's `RockCliff04` are different rocks).
const PLACED_SIGS: &[&Sig] = &[b"REFR", b"ACHR", b"PGRE", b"PHZD"];

/// Every other source → FO4: placed world objects keep their source record and assets (ALCH and AMMO are
/// absent: inventory equivalents reuse FO4's, except FNV/FO3 ALCH, see `blocked_sigs`). The EditorID index
/// means "same record" only for FO76, which inherits FO4's records; elsewhere a namesake is a false friend
/// (Starfield's `CloudDistant04`, FNV's `IBeam01`).
pub const CROSS_GAME_BLOCKED_SIGS: &[&Sig] = &[
    b"ACTI", b"ADDN", b"ARMO", b"BOOK", b"CONT", b"DOOR", b"FLOR", b"FURN", b"GRAS", b"HAZD", b"IDLM", b"KEYM", b"DIAL", b"INFO", b"LIGH",
    b"LVLC", b"LVLI", b"MISC", b"MSTT", b"MUSC", b"MUST", b"NOTE", b"NPC_", b"QUST", b"SCEN", b"SCOL", b"SCPT", b"SOUN", b"STAT", b"TACT",
    b"TERM", b"TREE", b"WEAP",
];

/// FO76 records whose FO4 namesake is different content: the Charleston Herald, empty range OMODs, the four
/// `AnimsGrip*` keywords, the combat shotgun family, Automatron's robobrain template, the random-encounter
/// skeleton, and the artillery recipe, which FO4 allows in the Commonwealth only.
const FO76_BLOCKED_IDS: &[u32] = &[
    0x01_A4B9, 0x04_98A1, 0x04_98A2, 0x11_14F8, 0x01_F948, 0x01_F947, 0x04_64EF, 0x0A_A937, 0x0B_9560, 0x35_3D54, 0x02_7DE0, 0x02_E4FF,
    0x02_E500, 0x02_E501, 0x02_E502, 0x04_A600, 0x0A_C4EE, 0x10_27A6, 0x20_BE1A,
];

/// RE trigger bases: remap-blocked, and a renamed one keeps its own VMAD (no collision donor).
const FO76_RE_TRIGGER_BASES: &[u32] = &[0x02_DFE5, 0x02_E503, 0x02_E504, 0x02_E505, 0x02_E507, 0x02_E51B];

/// The smoke of the artillery grenade: FO4's namesake script calls the Minutemen's guns.
const FO76_ARTILLERY_SMOKE: u32 = 0x0A_133B;

/// HumanRace character presets: inherited ids, different face morphs.
const FO76_CHARACTER_PRESETS: &[u32] = &[
    0x18B5F8, 0x18B5F9, 0x18B5FB, 0x0576D1, 0x05A7A1, 0x05A79F, 0x05A795, 0x05A793, 0x05A791, 0x05A772, 0x1E73F4, 0x23228B, 0x23228C,
    0x23228D, 0x23228E, 0x18B5F7, 0x18B5F6, 0x18B5F5, 0x18B5F4, 0x18B5F3, 0x225B6A, 0x225B69, 0x225B68, 0x225B67, 0x231346, 0x231348,
    0x231349, 0x23134A, 0x23134B, 0x23134C,
];

/// Inherited perk-card magic whose FO76 version has rank conditions or other effects.
pub const PRESERVED_MAGIC: &[(u32, &Sig, &str)] = &[
    (0x04B252, b"SPEL", "AbPerkStrongBack"),
    (0x04B268, b"MGEF", "AbFortifyCharisma"),
    (0x04C47E, b"SPEL", "AbPerkLeadBelly"),
    (0x04C93A, b"SPEL", "AbPerkNightPerson"),
    (0x04D870, b"MGEF", "AbFortifyActionPoints"),
    (0x04D871, b"SPEL", "AbPerkActionBoyGirl"),
    (0x04D884, b"SPEL", "AbPerkNerdRage"),
    (0x04D8A9, b"SPEL", "AbPerkSolarPowered"),
    (0x05DD99, b"MGEF", "FortifyLimbRegenRate"),
    (0x0CA9A0, b"SPEL", "AbPerkRefractor"),
    (0x0E36FA, b"MGEF", "AbWaterbreathing"),
    (0x0E36FB, b"SPEL", "AbPerkAquaboy"),
    (0x1504F1, b"MGEF", "abRestoreHealth"),
    (0x1D246C, b"SPEL", "abPerkLoneWanderer"),
    (0x2387E2, b"MGEF", "modWeapBleedEffect"),
    (0x50CA63, b"SPEL", "AbPerkInspirational"),
    (0x006DC4, b"SPEL", "PerkOverlyGenerousRadDamage"),
    (0x18731E, b"SPEL", "AbPerkEMTHealthRegen03"),
    (0x1D33D6, b"SPEL", "PerkStagger"),
    (0x320161, b"SPEL", "PerkBulletShield"),
    (0x1E325A, b"SPEL", "PerkSneakInvisibility"),
    (0x3896EF, b"SPEL", "PerkHealingHandsSpell"),
    (0x38AB89, b"SPEL", "PerkInjector01Spell"),
    (0x397CB6, b"SPEL", "PerkRevenantSpell"),
    (0x43CEFE, b"SPEL", "PerkTargetDebuffSpell"),
    (0x3E21F8, b"SPEL", "PerkTenderizer01Spell"),
    (0x3E956B, b"SPEL", "PerkFriendlyFire01Spell"),
    (0x51ABC3, b"SPEL", "PerkFriendlyFire02Spell"),
    (0x51ABC5, b"SPEL", "PerkFriendlyFire03Spell"),
];

/// FO76 signatures renamed despite a same-signature collision (emitted creature skins need unique EDIDs).
const FO76_FORCE_RENAME_SIGS: &[&Sig] = &[b"STAT", b"SCOL", b"MSTT", b"ARMO", b"ARMA", b"INNR", b"CONT", b"PERK", b"NPC_"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pair<'a> {
    pub source: &'a str,
    pub target: &'a str,
}

impl Pair<'_> {
    pub fn is_fo76_fo4(self) -> bool {
        self.source == "fo76" && self.target == "fo4"
    }

    pub fn cross_game_to_fo4(self) -> bool {
        self.target == "fo4" && self.source != "fo76" && self.source != self.target
    }

    pub fn blocked_sigs(self) -> Vec<Sig> {
        let mut out: Vec<Sig> = Vec::new();
        if self.is_fo76_fo4() {
            out.extend(FO76_BLOCKED_SIGS.iter().map(|s| **s));
        }
        if self.cross_game_to_fo4() {
            out.extend(CROSS_GAME_BLOCKED_SIGS.iter().map(|s| **s));
        }
        // FNV/FO3 food and drink convert from the source; `conv_core::LEGACY_FO4_REUSED_CHEMS` stay FO4's.
        if matches!(self.source, "fnv" | "fo3") && self.target == "fo4" {
            out.push(*b"ALCH");
        }
        // FO4 has `RobotProtectron`, `RobotSentryBot`, `RobotEyebot` and `RobotLibertyPrime` too. Folded onto
        // them, FNV.esm's and FO3.esm's `GetIsVoiceType` lines (and FO4's own) played on each other's robots.
        // Skyrim's `MaleEvenToned`, `FemaleEvenToned`, `MaleChild` and `FemaleChild` are namesakes the same way.
        if matches!(self.source, "fnv" | "fo3" | "skyrimse") && self.target == "fo4" {
            out.push(*b"VTYP");
        }
        // A cell or placed ref is a place in the source's own world: another game's namesake
        // (Starfield's `aaaMarkers`, `CTEST`, `TestNatMarker`) is a coincidence, and taking it drops the
        // source cell with every ref in it. FO76 alone inherits FO4's placed refs.
        if self.source != self.target {
            out.push(*b"CELL");
        }
        // Starfield's quest nodes of the same name tell its own story, and its naming rules look for its own keywords.
        if self.source == "fo4" && self.target == "starfield" {
            out.extend([*b"QUST", *b"DLBR", *b"SMBN", *b"SMQN", *b"INNR"]);
        }
        if self.source != self.target && !self.is_fo76_fo4() {
            out.extend(PLACED_SIGS.iter().map(|s| **s));
        }
        out
    }

    pub fn shared_dna_sigs(self) -> Vec<Sig> {
        if self.is_fo76_fo4() {
            return vec![*b"QUST"];
        }
        // Starfield.esm grew out of FO4's data: the same EditorID at the same id is the same object, and at another id
        // another one (`Handcart01`, `DishRag01`, `FragMineProjectile`).
        if self.source == "fo4" && self.target == "starfield" {
            return CROSS_GAME_BLOCKED_SIGS.iter().map(|s| **s).chain([*b"PROJ", *b"EXPL", *b"ARTO", *b"TXST"]).collect();
        }
        Vec::new()
    }

    pub fn blocked_source_ids(self) -> Vec<u32> {
        if !self.is_fo76_fo4() {
            return Vec::new();
        }
        FO76_BLOCKED_IDS.iter().chain(FO76_RE_TRIGGER_BASES).chain(FO76_CHARACTER_PRESETS).copied().chain(PRESERVED_MAGIC.iter().map(|(id, _, _)| *id)).collect()
    }

    pub fn force_rename(self, sig: &Sig) -> bool {
        self.is_fo76_fo4() && FO76_FORCE_RENAME_SIGS.iter().any(|s| s.eq_ignore_ascii_case(sig))
    }

    /// The caller checks the plugin is [`FO76_MASTER`].
    pub fn keeps_source_vmad(self, local: u32) -> bool {
        let local = local & 0x00FF_FFFF;
        self.is_fo76_fo4() && (local == FO76_ARTILLERY_SMOKE || FO76_RE_TRIGGER_BASES.contains(&local))
    }

    pub fn default_namespace(self) -> Option<&'static str> {
        match (self.source, self.target) {
            ("fo76", "fo4") => Some("FO76"),
            ("skyrimse", "fo4") => Some("Skyrim"),
            _ => None,
        }
    }
}

pub fn is_static_marker_editor_id(sig: &Sig, editor_id: &str) -> bool {
    matches!(sig, b"STAT" | b"SCOL" | b"MSTT") && editor_id.to_ascii_lowercase().contains("marker")
}

/// Engine placement markers: exempt from a signature block (not from `use_base_game_assets`).
pub fn is_placement_marker_editor_id(sig: &Sig, editor_id: &str) -> bool {
    matches!(sig, b"ACTI" | b"CONT" | b"DOOR" | b"IDLM" | b"STAT" | b"SCOL" | b"MSTT") && editor_id.to_ascii_lowercase().contains("marker")
}

/// `Player`: the engine's own NPC at the same id in every game.
pub fn is_engine_identity_editor_id(sig: &Sig, editor_id: &str) -> bool {
    sig == b"NPC_" && editor_id.eq_ignore_ascii_case("Player")
}

pub fn is_fo76_decal_texture_set(sig: &Sig, editor_id: &str) -> bool {
    sig == b"TXST" && editor_id.as_bytes().get(..5).is_some_and(|p| p.eq_ignore_ascii_case(b"decal"))
}

pub fn preserves_magic_name(sig: &Sig, editor_id: &str) -> bool {
    PRESERVED_MAGIC.iter().any(|(_, s, e)| sig.eq_ignore_ascii_case(*s) && editor_id.eq_ignore_ascii_case(e))
}

#[cfg(test)]
mod tests {
    use super::Pair;

    #[test]
    fn cells_and_placed_refs_never_take_another_games_namesake() {
        let blocked = Pair { source: "fo4", target: "starfield" }.blocked_sigs();
        assert!([b"CELL", b"REFR", b"ACHR"].iter().all(|s| blocked.contains(s)), "{blocked:?}");
        let fo76 = Pair { source: "fo76", target: "fo4" }.blocked_sigs();
        assert!(fo76.contains(b"CELL") && !fo76.contains(b"REFR"), "FO76 inherits FO4's placed refs");
        assert!(Pair { source: "fo4", target: "fo4" }.blocked_sigs().is_empty());
    }

    #[test]
    fn only_fnv_and_fo3_block_alch_and_the_nine_chems_are_exempt() {
        let blocks_alch = |source| Pair { source, target: "fo4" }.blocked_sigs().contains(b"ALCH");
        assert!(blocks_alch("fnv") && blocks_alch("fo3"));
        for source in ["skyrimse", "oblivion", "starfield", "fo76"] {
            assert!(!blocks_alch(source), "{source}");
        }
        assert!(conv_core::is_legacy_fo4_reused_chem(b"ALCH", "stimpak"));
        assert!(!conv_core::is_legacy_fo4_reused_chem(b"ALCH", "NukaCola"));
        assert!(!conv_core::is_legacy_fo4_reused_chem(b"AMMO", "Stimpak"));
    }

    /// FO4's `MUSTownDay01`..`05` name Fallout 3 audio FO4 never shipped (Skyrim's town music folded onto them
    /// was silent), Starfield's `MUSDeath01`..`03` and Skyrim's `MUSSpecialDeath`/`MUSReward`/`MUSDiscovery*`
    /// would play FO4's audio. FO76 inherits FO4's music.
    #[test]
    fn converted_games_keep_their_own_music() {
        let blocks_music = |source| {
            let blocked = Pair { source, target: "fo4" }.blocked_sigs();
            blocked.contains(b"MUSC") && blocked.contains(b"MUST")
        };
        for source in ["skyrimse", "starfield", "fnv", "fo3", "oblivion"] {
            assert!(blocks_music(source), "{source}");
        }
        assert!(!blocks_music("fo76"));
    }
}

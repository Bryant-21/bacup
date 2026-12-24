//! FO4 creatures as Starfield creatures: [`ADMITTED_CREATURES`] (race -> Starfield [`Family`]) are the creature records let
//! through the fo4:starfield fence (`FO4_EXCLUDE_SIGNATURES` keeps RACE/NPC_/ARMO/ARMA in `skip_records`);
//! [`SKIPPED_CREATURES`] drop with their reason.
//!
//! `admit` lets each admitted race, its skin ARMO + ARMA and every NPC_ of that race past `skip_records`. `post` (after the
//! mapper) rebuilds each one from a vanilla Starfield record, because a FO4 actor record has almost no subrecord in
//! Starfield's layout:
//! - RACE from the family's vanilla race, with our skeleton/rig/animation paths, the family graph's subgraph blocks
//!   pointed at our clip folder, and FO4 attacks relaid onto Starfield `ATKD` + `AttackEvent` names.
//! - ARMO/ARMA from `Skin_HexapodA_CrimsonSpider` / `AA_HexapodA_CrimsonSpider`, with the FO4 race, addons and model
//!   path. A race's male default head parts (the synth heads) become ARMAs worn as extra addons of its skin
//!   ([`head_part_addon`]).
//!   shortcut: an NPC_'s own head parts (Nick Valentine, DiMa) are not worn; they get the race's.
//! - NPC_ from `SEDerelict_EncHexapodAGlider00_Template` (stats, factions, AI from `CCT_Creature`), with the FO4 race and
//!   skin. Turrets are rebuilt from `EncMiningTurret01Template` with the FO4 guns that convert.
//!
//! Kept from FO4: EDID, FULL, the race/skin/addon links, ATKD values and the armor-addon model path.
//!
//! The order kernel would reshuffle the template's MNAM/FNAM sections, so `post` hands the rebuilt record over as a
//! [`Rebuilt`] report and [`emit`] writes it over the kernel's copy. The template bytes keep their raw `Starfield.esm`
//! FormIDs (no sites), valid only because `Starfield.esm` is master 0 of a fo4:starfield output, which `post` checks.

use conv_core::plugin::{Rec, Sig};
use conv_rules_fo76::translate::fields::{take, put, Entry};
use conv_core::error::ConversionError;
use conv_translate::driver::{Cand, Step};
use conv_translate::emit::Emitter;
use conv_translate::rec::TRec;
use conv_translate::site::{FormKey, SiteKind};
use conv_translate::world::{Outcome, World};
use rustc_hash::{FxHashMap, FxHashSet};

/// The Starfield creature family a FO4 creature is rebuilt as, picked by locomotion: the vanilla RACE cloned (stats, body
/// data, attack weapons, subgraph blocks) and the `.agx` graph whose blocks are kept, pointed at our clips.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Family {
    /// `HexapodARace` / `Creature_Strafing`: ground crawlers that walk sideways (FO4 left/right clips).
    Strafing,
    /// `QuadrupedARace` / `Creature_NonStrafing`: four-legged walkers that turn to move.
    Quadruped,
    /// `BipedARace` / `Creature_NonStrafing`: upright walkers, incl. bipedal and tracked/legged robots.
    Biped,
    /// `FlyerARace` / `Creature_Flying`: hovering or winged creatures.
    Flyer,
    /// `BallisticTurretRace` / `Turret.agx`: stationary turrets aiming through the additive
    /// `LookDirections` clip `starfield_anims` writes from the FO4 heading/pitch bones.
    Turret,
}

impl Family {
    pub fn sf_race(self) -> u32 {
        match self {
            Family::Strafing => 0x2C_CAAA,
            Family::Quadruped => 0x05_0301,
            Family::Biped => 0x24_3BFC,
            Family::Flyer => 0x24_3E11,
            Family::Turret => 0x1C_C9BC,
        }
    }

    pub fn graph(self) -> &'static str {
        match self {
            Family::Strafing => "AnimTextData\\Tables\\Graphs\\Creature_Strafing.agx",
            Family::Quadruped | Family::Biped => "AnimTextData\\Tables\\Graphs\\Creature_NonStrafing.agx",
            Family::Flyer => "AnimTextData\\Tables\\Graphs\\Creature_Flying.agx",
            Family::Turret => "AnimTextData\\Tables\\Graphs\\Turret.agx",
        }
    }

    /// The template race's vanilla `skeleton_ref.nif` (relative to the Starfield data dir) whose
    /// ragdoll items the converted ragdolls are built from.
    pub fn ragdoll_template(self) -> &'static str {
        match self {
            Family::Strafing => "meshes/actors/hexapoda/characterassets/skeleton_ref.nif",
            Family::Quadruped => "meshes/actors/quadrupeda/characterassets/skeleton_ref.nif",
            Family::Biped => "meshes/actors/bipeda/characterassets/skeleton_ref.nif",
            Family::Flyer => "meshes/actors/flyera/characterassets/skeleton_ref.nif",
            Family::Turret => "meshes/actors/ballisticturret/characterassets/skeleton_ref.nif",
        }
    }

    pub fn sf_npc(self) -> u32 {
        match self {
            Family::Turret => SF_TURRET_NPC,
            _ => SF_NPC,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Creature {
    pub race: &'static str,
    /// Its FO4 behaviour project folder under `meshes/actors/` (skeleton + clips), lowercase.
    pub actor_dir: &'static str,
    /// Clip subfolder under that folder's `animations/` the race plays ("" = all): races sharing a
    /// project (CreateABot robots, super mutant weapon sets) each take their own set.
    pub clips: &'static str,
    /// Output folder under `meshes/actors/`, written with this case.
    pub folder: &'static str,
    pub family: Family,
    /// FO4 Havok skeleton under `meshes/actors/`, no extension; "" = `<actor_dir>/characterassets/skeleton`.
    pub rig: &'static str,
}

impl Creature {
    pub fn skeleton_nif(&self) -> String {
        format!("Actors\\{}\\CharacterAssets\\skeleton.nif", self.folder)
    }

    pub fn skeleton_rig(&self) -> String {
        format!("Actors\\{}\\CharacterAssets\\skeleton.rig", self.folder)
    }

    /// The FO4 `.hkx` skeleton (and its `.nif` beside it) under `meshes/actors/`, no extension.
    pub fn rig_stem(&self) -> String {
        match self.rig {
            "" => format!("{}/characterassets/skeleton", self.actor_dir),
            rig => rig.to_string(),
        }
    }

    /// The folder the race's subgraph blocks search for clips.
    pub fn animations(&self) -> String {
        match self.clips {
            "" => format!("Actors\\{}\\Animations", self.folder),
            sub => format!("Actors\\{}\\Animations\\{sub}", self.folder),
        }
    }
}

const fn creature(race: &'static str, actor_dir: &'static str, clips: &'static str, folder: &'static str, family: Family) -> Creature {
    Creature { race, actor_dir, clips, folder, family, rig: "" }
}

const fn on_rig(rig: &'static str, c: Creature) -> Creature {
    Creature { rig, ..c }
}

/// Every FO4 creature race of `Fallout4.esm` and the six DLC masters the fo4:starfield pair merges, except the humans,
/// (non-feral) ghouls and super mutants `npc.rs` owns, `PowerArmorRace`, the subgraph-only races (`DefaultRace`,
/// `HumanRaceSubGraphData`, the DLC `*AdditiveSubgraph*` ones) and [`SKIPPED_CREATURES`]. A DLC race on a base-game
/// project (the `DLC02*` arena copies, Nuka-World's rad rats) sits right after the base race and shares its rig and clips,
/// so each folder converts once; other DLC races use the FO4 `DLC0x\<Name>` folder. Ragdolls are rebuilt on the family's
/// vanilla `skeleton_ref.nif` ([`Family::ragdoll_template`]); the CreateABot robots and Handy have none in FO4 and get the
/// CC capsule + COM body only.
pub const ADMITTED_CREATURES: &[Creature] = {
    use Family::{Biped, Flyer, Quadruped, Strafing, Turret};
    &[
        // Radroach, radscorpion and the mirelurks walk sideways and back in FO4 (left/right clips).
        // The rad ant and Dima's VR data retriever run on the radroach skeleton and project.
        creature("RadRoachRace", "radroach", "", "Radroach", Strafing),
        creature("DLC02RadRoachRace", "radroach", "", "Radroach", Strafing),
        creature("DLC04_RadAntRace", "radroach", "", "Radroach", Strafing),
        creature("DLC03VRDataRetrieverRace", "radroach", "", "Radroach", Strafing),
        creature("RadScorpionRace", "radscorpion", "", "Radscorpion", Strafing),
        creature("DLC02RadScorpionRace", "radscorpion", "", "Radscorpion", Strafing),
        creature("MirelurkRace", "mirelurk", "", "Mirelurk", Strafing),
        creature("DLC02MirelurkRace", "mirelurk", "", "Mirelurk", Strafing),
        creature("MirelurkHunterRace", "mirelurkhunter", "", "MirelurkHunter", Strafing),
        creature("DLC02MirelurkHunterRace", "mirelurkhunter", "", "MirelurkHunter", Strafing),
        creature("MirelurkKingRace", "mirelurkking", "", "MirelurkKing", Strafing),
        creature("DLC02MirelurkKingRace", "mirelurkking", "", "MirelurkKing", Strafing),
        creature("MirelurkQueenRace", "mirelurkqueen", "", "MirelurkQueen", Strafing),
        creature("DLC03_HermitCrabRace", "dlc03/hermit", "", "DLC03\\Hermit", Strafing),
        // Four-legged walkers; the dogs share the Dogmeat project (ViciousDog has no own skeleton).
        creature("MoleratRace", "molerat", "", "Molerat", Quadruped),
        creature("DLC02MoleratRace", "molerat", "", "Molerat", Quadruped),
        creature("DLC04_RadRatRace", "molerat", "", "Molerat", Quadruped),
        creature("BrahminRace", "brahmin", "", "Brahmin", Quadruped),
        creature("DLC02BrahminRace", "brahmin", "", "Brahmin", Quadruped),
        creature("DLC04_BrahmiluffRace", "brahmin", "", "Brahmin", Quadruped),
        creature("RadStagRace", "radstag", "", "RadStag", Quadruped),
        creature("DLC02RadStagRace", "radstag", "", "RadStag", Quadruped),
        creature("YaoGuaiRace", "yaoguai", "", "YaoGuai", Quadruped),
        creature("DLC02YaoGuaiRace", "yaoguai", "", "YaoGuai", Quadruped),
        creature("FEVHoundRace", "fevhound", "", "FEVHound", Quadruped),
        creature("DLC02FEVHoundRace", "fevhound", "", "FEVHound", Quadruped),
        creature("CatRace", "cat", "", "Cat", Quadruped),
        creature("DLC02CatRace", "cat", "", "Cat", Quadruped),
        creature("DogmeatRace", "dogmeat", "", "Dogmeat", Quadruped),
        creature("ViciousDogRace", "dogmeat", "", "Dogmeat", Quadruped),
        creature("RaiderDogRace", "dogmeat", "", "Dogmeat", Quadruped),
        creature("DLC02ViciousDogRace", "dogmeat", "", "Dogmeat", Quadruped),
        creature("DLC02RaiderDogRace", "dogmeat", "", "Dogmeat", Quadruped),
        creature("DLC03_MutatedWolfRace", "dogmeat", "", "Dogmeat", Quadruped),
        creature("DLC03_FogCrawlerRace", "dlc03/fogcrawler", "", "DLC03\\FogCrawler", Quadruped),
        creature("DLC03_RadRabbitRace", "dlc03/radrabbit", "", "DLC03\\RadRabbit", Quadruped),
        creature("DLC04_BloodwormRace", "dlc04/bloodworm", "", "DLC04\\Bloodworm", Quadruped),
        creature("DLC04_CaveCricketRace", "dlc04/cavecricket", "", "DLC04\\CaveCricket", Quadruped),
        // Upright walkers. Super mutants are npc.rs's (Starfield humans, so they hold their guns). The
        // CreateABot robots share one rig; each Robobrain project has its own `skeletonRoboBrain`.
        creature("SupermutantBehemothRace", "supermutantbehemoth", "", "SupermutantBehemoth", Biped),
        creature("DeathclawRace", "deathclaw", "", "Deathclaw", Biped),
        creature("DLC02DeathclawRace", "deathclaw", "", "Deathclaw", Biped),
        creature("DLC04DeathclawRaceQuantum", "deathclaw", "", "Deathclaw", Biped),
        creature("DeathclawRaceCOPY0000", "deathclaw", "", "Deathclaw", Biped),
        // The gulpers' own clips and the gatorclaw (deathclaw clips) are authored on the deathclaw
        // skeleton (identical bones in the gatorclaw skeleton.nif); each gets its own copy of that rig
        // in the folder its meshes live in, so `starfield_meshes` skins them.
        on_rig("deathclaw/characterassets/skeleton", creature("DLC03_GulperRace", "dlc03/gulper", "", "DLC03\\Gulper", Biped)),
        on_rig("deathclaw/characterassets/skeleton", creature("DLC03_GulperSmallRace", "dlc03/gulper", "", "DLC03\\Gulper", Biped)),
        creature("DLC04_GatorclawRace", "deathclaw", "", "DLC04\\Gatorclaw", Biped),
        creature("GorillaRace", "gorilla", "", "Gorilla", Biped),
        creature("DLC02GorillaRace", "gorilla", "", "Gorilla", Biped),
        // Its male side is the gorilla skeleton + project; the female one is a MirelurkKing copy leftover.
        creature("DLC04GorillaRace", "gorilla", "", "Gorilla", Biped),
        creature("AlienRace", "alien", "", "Alien", Biped),
        creature("LibertyPrimeRace", "libertyprime", "", "LibertyPrime", Biped),
        creature("AssaultronRace", "createabot", "assaultron", "CreateABot", Biped),
        creature("ProtectronRace", "createabot", "protectron", "CreateABot", Biped),
        creature("SentryBotRace", "createabot", "sentrybot", "CreateABot", Biped),
        on_rig("dlc01/createabot/characterassets/skeletonrobobrain", creature("DLC01RoboBrainRace", "dlc01/createabot", "robobrain", "DLC01\\CreateABot", Biped)),
        on_rig("dlc03/createabot/characterassets/skeletonrobobrain", creature("DLC03RoboBrainRace", "dlc03/createabot", "robobrain", "DLC03\\CreateABot", Biped)),
        creature("DLC03_AnglerRace", "dlc03/angler", "", "DLC03\\Angler", Biped),
        creature("DLC03_RadChickenRace", "dlc03/radchicken", "", "DLC03\\RadChicken", Biped),
        // Feral ghouls have their own skeleton and clips (npc.rs makes only GhoulRace a human).
        creature("FeralGhoulRace", "feralghoul", "", "FeralGhoul", Biped),
        creature("FeralGhoulGlowingRace", "feralghoul", "", "FeralGhoul", Biped),
        creature("DLC02FeralGhoulRace", "feralghoul", "", "FeralGhoul", Biped),
        // Synth bodies (actors\Synths) are skinned to the FO4 human skeleton: its rig goes to Synths
        // with the unarmed (h2h) human set, so they never share the Starfield human rig's folder.
        creature("SynthGen1Race", "character", "h2h", "Synths", Biped),
        creature("SynthGen2Race", "character", "h2h", "Synths", Biped),
        creature("SynthGen2RaceValentine", "character", "h2h", "Synths", Biped),
        creature("DLC03_SynthGen2RaceDiMa", "character", "h2h", "Synths", Biped),
        creature("BloatflyRace", "bloatfly", "", "Bloatfly", Flyer),
        creature("DLC02BloatflyRace", "bloatfly", "", "Bloatfly", Flyer),
        creature("BloodbugRace", "mosquito", "", "Mosquito", Flyer),
        creature("DLC02BloodbugRace", "mosquito", "", "Mosquito", Flyer),
        creature("StingwingRace", "stingwing", "", "Stingwing", Flyer),
        creature("DLC02StingwingRace", "stingwing", "", "Stingwing", Flyer),
        creature("DLC03StingwingRace", "stingwing", "", "Stingwing", Flyer),
        creature("DLC04_StingwingRace", "stingwing", "", "Stingwing", Flyer),
        creature("EyeBotRace", "eyebot", "", "EyeBot", Flyer),
        creature("HandyRace", "robot", "", "Robot", Flyer),
        creature("DLC02HandyRace", "robot", "", "Robot", Flyer),
        creature("DLC01HandyCreateABotRace", "dlc01/handycreateabot", "", "DLC01\\HandyCreateABot", Flyer),
        creature("DLC04_SwarmRace", "dlc04/swarm", "", "DLC04\\Swarm", Flyer),
        // One FO4 turret project, three skeletons whose meshes share `actors\turret\characterassets`
        // ([`turret_folder`] picks each mesh's rig); each skeleton gets its own output folder.
        on_rig("turret/characterassets/turretstandingskeleton", creature("TurretTripodRace", "turret", "standing", "Turret\\Standing", Turret)),
        on_rig("turret/characterassets/turretmountedskeleton", creature("TurretBubbleRace", "turret", "mounted", "Turret\\Mounted", Turret)),
        on_rig("turret/characterassets/skeletonturretworkshop", creature("TurretWorkshopRace", "turret", "workshop", "Turret\\Workshop", Turret)),
    ]
};

/// The output folder (under `actors/`) whose rig a mesh of FO4 `actors\turret\characterassets` skins
/// onto, by file name: the bubble (wall/ceiling) turret, the workshop turret, else the tripod.
pub fn turret_folder(file: &str) -> &'static str {
    let file = file.to_ascii_lowercase();
    if file.contains("workshop") {
        "turret/workshop"
    } else if file.contains("bubble") || file.starts_with("turretmounted") || file.starts_with("mountedturret") {
        "turret/mounted"
    } else {
        "turret/standing"
    }
}

const TURRET_SKIP: &str = "a turret on its own skeleton (not one of the three FO4 turret rigs)";

/// FO4 creature races left out, with the reason `admit` logs as their drop decision.
pub const SKIPPED_CREATURES: &[(&str, &str)] = &[
    ("DLC01WorkshopWallLight", TURRET_SKIP),
    ("DLC03VRDefenderTurretRace", TURRET_SKIP),
    ("DLC04_AnimatronicAlienRace", TURRET_SKIP),
    ("VertibirdRace", "the vertibird is a scripted vehicle (take-off, landing, passengers); Creature_Flying has none of those states"),
    ("DLC05ArmorRackRace", "the workshop armor rack is a mannequin (furniture), not an actor body"),
    ("TestDLC04AnimatronicHumanRace", "Nuka-World test race: no placed actor uses it"),
];

pub fn admitted(race_edid: &str) -> Option<&'static Creature> {
    ADMITTED_CREATURES.iter().find(|c| c.race.eq_ignore_ascii_case(race_edid))
}

const STARFIELD_MASTER: &str = "Starfield.esm";
// shortcut: every family shares the HexapodA skin and the glider NPC_ template (stats, factions,
// AI); per-family skin/NPC_ templates when a family's stats must differ.
const SF_SKIN: u32 = 0x1D_2F70;
const SF_SKIN_ADDON: u32 = 0x1D_2F71;
const SF_NPC: u32 = 0x39_8BC0;
/// `EncMiningTurret01Template`: its `CNTO` turret gun stays when no FO4 weapon converts.
pub const SF_TURRET_NPC: u32 = 0x02_4FF6;
const TURRET_WEAPON_BONE: &str = "Weapon";

/// Starfield melee events FO4 attacks are relaid onto, in slot order: `meleeStart_<N>` takes slot
/// N-1, every other non-mirrored FO4 event the next free slot; attacks past the last slot drop.
/// Every creature spec writes a clip for each (tested in `conversion_native`).
pub const ATTACK_TAGS: &[&str] = &[
    "MeleeAttack01",
    "MeleeAttack02",
    "MeleeAttackPower01",
    "MeleeAttack_Head01",
    "MeleeAttack_Head02",
    "MeleeAttack_Claw01",
    "MeleeAttack_Claw02",
    "MeleeAttack_Bite01",
    "MeleeAttack_Bite02",
    "MeleeAttack_Tail01",
    "MeleeAttack_Tail02",
];

/// FO4 `ATKE` events (record order) → Starfield event per kept attack, by index into `events`.
pub fn attack_slots(events: &[&str]) -> Vec<Option<&'static str>> {
    let numbered = |e: &str| {
        let n: usize = e.strip_prefix("meleeStart_").or_else(|| e.strip_prefix("meleestart_"))?.parse().ok()?;
        n.checked_sub(1).filter(|i| *i < ATTACK_TAGS.len())
    };
    let mut taken: Vec<bool> = vec![false; ATTACK_TAGS.len()];
    let mut slots: Vec<Option<usize>> = events.iter().map(|e| if e.to_ascii_lowercase().contains("mirrored") { None } else { numbered(e) }).collect();
    for slot in slots.iter().flatten() {
        taken[*slot] = true;
    }
    for (event, slot) in events.iter().zip(slots.iter_mut()) {
        if slot.is_none() && !event.to_ascii_lowercase().contains("mirrored") && numbered(event).is_none() {
            *slot = taken.iter().position(|t| !t);
            if let Some(s) = *slot {
                taken[s] = true;
            }
        }
    }
    slots.into_iter().map(|s| s.map(|s| ATTACK_TAGS[s])).collect()
}
/// `ACBS` use-template flags (same bits in FO4 and Starfield).
const TEMPLATE_STATS: u16 = 0x02;
const TEMPLATE_MODEL_ANIMATION: u16 = 0x40;
const TEMPLATE_ATTACK_DATA: u16 = 0x800;
/// `ACBS` flag: the level field is a multiple of the player's (x1000).
const PC_LEVEL_MULT: u32 = 0x80;
const AV_HEALTH: u32 = 0x2D4;

/// The FO4 `Health` actor value of a race (`PRPS`: AV u32 + value f32 pairs).
pub(super) fn race_health(world: &World, race: FormKey) -> Option<f32> {
    let raw = world.source.form_ids(b"RACE").iter().copied().find(|raw| world.source_key(*raw) == Some(race))?;
    let prps = world.source.read(raw)?.subs.into_iter().find(|s| s.sig == *b"PRPS")?.data;
    prps.chunks_exact(8).find(|p| u32::from_le_bytes(p[..4].try_into().unwrap()) == AV_HEALTH).map(|p| f32::from_le_bytes(p[4..8].try_into().unwrap()))
}

/// Carries the FO4 actor's own level and health onto the template NPC_: the `ACBS` level fields (XP offset, level,
/// calc min/max @4..12) and PC-level-mult flag, health (FO4's calculated `DNAM` u16 @0, else the race's `Health` AV) into
/// the template's `PRPS` Health row. Stats the FO4 NPC_ takes from its own FO4 template stay on the vanilla template's.
/// A creature's damage rides on the relaid race `ATKD` damage mult.
pub(super) fn npc_stats(out: &mut Vec<Entry>, fo4: &[Entry], race_health: Option<f32>) {
    let fo4_first = |sig: &Sig| fo4.iter().find(|e| e.is(sig)).map(|e| e.data.as_slice());
    // A group the FO4 NPC_ itself takes from its FO4 template has no authoritative values here.
    let fo4_templated = fo4_first(b"ACBS").filter(|d| d.len() >= 16).map_or(0, |d| u16::from_le_bytes([d[14], d[15]]));
    let own_stats = fo4_templated & TEMPLATE_STATS == 0;
    let own = TEMPLATE_MODEL_ANIMATION | TEMPLATE_ATTACK_DATA | if own_stats { TEMPLATE_STATS } else { 0 };
    if let Some(acbs) = out.iter_mut().find(|e| e.is(b"ACBS")).filter(|e| e.data.len() >= 16) {
        let flags = u16::from_le_bytes([acbs.data[14], acbs.data[15]]) & !own;
        acbs.data[14..16].copy_from_slice(&flags.to_le_bytes());
        if let Some(src) = fo4_first(b"ACBS").filter(|d| d.len() >= 12 && own_stats) {
            acbs.data[4..12].copy_from_slice(&src[4..12]);
            let mult = u32::from_le_bytes(src[..4].try_into().unwrap()) & PC_LEVEL_MULT;
            let sf = u32::from_le_bytes(acbs.data[..4].try_into().unwrap()) & !PC_LEVEL_MULT | mult;
            acbs.data[..4].copy_from_slice(&sf.to_le_bytes());
        }
    }
    let calculated = fo4_first(b"DNAM").filter(|d| d.len() >= 2).map(|d| f32::from(u16::from_le_bytes([d[0], d[1]]))).filter(|h| *h > 0.0);
    let health = calculated.or(race_health.filter(|h| *h > 0.0)).filter(|_| own_stats);
    if let (Some(health), Some(prps)) = (health, out.iter_mut().find(|e| e.is(b"PRPS"))) {
        if let Some(row) = prps.data.chunks_exact_mut(12).find(|r| u32::from_le_bytes(r[..4].try_into().unwrap()) == AV_HEALTH) {
            row[4..8].copy_from_slice(&health.to_le_bytes());
        }
    }
}
const SF_MOD2_LEN: usize = 260;

struct Admitted(&'static Creature);
/// A head part's wearer races (the first is its `RNAM`).
struct HeadPart(Vec<FormKey>);
struct SkinHeads(Vec<FormKey>);

/// A rebuilt record, written by [`emit`] after the run.
pub struct Rebuilt(pub TRec);

/// Admitted race key → its creature, every race/skin/addon/head part key → the creature it belongs
/// to, each head part's races, each skin's head parts, and the skipped race keys with their reason.
#[derive(Default)]
struct Keys {
    races: FxHashMap<FormKey, &'static Creature>,
    owned: FxHashMap<FormKey, &'static Creature>,
    heads: FxHashMap<FormKey, Vec<FormKey>>,
    skin_heads: FxHashMap<FormKey, Vec<FormKey>>,
    skipped: FxHashMap<FormKey, &'static str>,
}

/// The male default head parts of a FO4 RACE: the `HEAD`s of its head data (after `NAM0`) in the
/// `MNAM` half. Only synths and super mutants have them; their FaceGen head is these parts.
pub fn race_heads(race: &Rec) -> Vec<u32> {
    let (mut head_data, mut male) = (false, false);
    race.subs
        .iter()
        .filter_map(|s| {
            match &s.sig {
                b"NAM0" => head_data = true,
                b"MNAM" => male = true,
                b"FNAM" => male = false,
                b"HEAD" if head_data && male => return Some(u32::from_le_bytes(s.data.get(..4)?.try_into().ok()?)),
                _ => {}
            }
            None
        })
        .collect()
}

fn creature_keys(world: &World) -> Keys {
    let source = &world.source;
    let first = |raw: u32, sig: &Sig| -> Option<u32> {
        let data = source.read(raw)?.subs.into_iter().find(|s| s.sig == *sig)?.data;
        Some(u32::from_le_bytes(data.get(..4)?.try_into().ok()?))
    };
    let mut keys = Keys::default();
    for raw in source.form_ids(b"RACE") {
        let Some(rec) = source.read(*raw) else { continue };
        let Some(eid) = rec.first(b"EDID") else { continue };
        let eid = String::from_utf8_lossy(eid.strip_suffix(&[0]).unwrap_or(eid)).into_owned();
        let Some(key) = world.source_key(*raw) else { continue };
        if let Some((_, reason)) = SKIPPED_CREATURES.iter().find(|(race, _)| race.eq_ignore_ascii_case(&eid)) {
            keys.skipped.insert(key, reason);
        }
        let Some(creature) = admitted(&eid) else { continue };
        keys.races.insert(key, creature);
        keys.owned.insert(key, creature);
        if let Some(skin) = first(*raw, b"WNAM") {
            keys.owned.extend(world.source_key(skin).map(|k| (k, creature)));
            let addons = source.read(skin).map(|r| r.subs).unwrap_or_default();
            for addon in addons.iter().filter(|s| s.sig == *b"MODL" && s.data.len() == 4) {
                keys.owned.extend(world.source_key(u32::from_le_bytes(addon.data[..4].try_into().unwrap())).map(|k| (k, creature)));
            }
            let Some(skin) = world.source_key(skin) else { continue };
            for head in race_heads(&rec).into_iter().filter(|h| source.sig(*h) == Some(*b"HDPT")).filter_map(|h| world.source_key(h)) {
                keys.owned.insert(head, creature);
                let races = keys.heads.entry(head).or_default();
                if !races.contains(&key) {
                    races.push(key);
                }
                let parts = keys.skin_heads.entry(skin).or_default();
                if !parts.contains(&head) {
                    parts.push(head);
                }
            }
        }
    }
    // An NPC_'s own skin (`WNAM` over its race's, e.g. `SkinSynthGen2Mech`) converts with its race:
    // the rebuilt NPC_ keeps the FO4 `WNAM`.
    for raw in source.form_ids(b"NPC_") {
        let (Some(race), Some(skin)) = (first(*raw, b"RNAM").and_then(|r| world.source_key(r)), first(*raw, b"WNAM")) else { continue };
        let Some(creature) = keys.races.get(&race).copied() else { continue };
        let Some(key) = world.source_key(skin).filter(|k| !keys.owned.contains_key(k)) else { continue };
        keys.owned.insert(key, creature);
        for addon in source.read(skin).map(|r| r.subs).unwrap_or_default().iter().filter(|s| s.sig == *b"MODL" && s.data.len() == 4) {
            keys.owned.extend(world.source_key(u32::from_le_bytes(addon.data[..4].try_into().unwrap())).map(|k| (k, creature)));
        }
    }
    keys
}

pub(super) fn admitted_races(world: &World) -> FxHashSet<FormKey> {
    creature_keys(world).races.into_keys().collect()
}

pub(super) fn form_ref(c: &Cand, sig: &Sig) -> Option<FormKey> {
    let sub = c.rec.position(sig)?;
    c.rec.sites_in(sub).find_map(|s| match s.kind {
        SiteKind::FormRef(key) => Some(key),
        _ => None,
    })
}

/// The `admit` and `post` steps; none when the source has no admitted or skipped creature race.
pub fn hooks(world: &World) -> Option<(Step, Step)> {
    let keys = creature_keys(world);
    if keys.owned.is_empty() && keys.skipped.is_empty() {
        return None;
    }
    let items = if keys.races.values().any(|c| c.family == Family::Turret) { super::objects::converted(world) } else { FxHashSet::default() };
    let admit: Step = Box::new(move |w: &World, c: &mut Cand| {
        if let Some(reason) = keys.skipped.get(&c.source) {
            return Outcome::drop("creature_race_skipped", *reason);
        }
        let creature = match &c.source_sig {
            b"NPC_" => form_ref(c, b"RNAM").and_then(|race| keys.races.get(&race)),
            _ => keys.owned.get(&c.source),
        };
        if let Some(creature) = creature {
            c.ignore_skip = true;
            // A turret's gun: `CNTO` is raw `struct:` bytes, so the items that convert keep a site here.
            if c.source_sig == *b"NPC_" && creature.family == Family::Turret {
                let mut entries = take(c);
                entries.retain_mut(|e| {
                    if !e.is(b"CNTO") {
                        return true;
                    }
                    let Some(key) = e.data.get(..4).and_then(|d| w.source_key(u32::from_le_bytes(d.try_into().unwrap()))).filter(|k| items.contains(k)) else { return false };
                    e.sites = vec![(0, SiteKind::FormRef(key))];
                    true
                });
                put(c, entries);
            }
            c.notes.push(Box::new(Admitted(creature)));
            if let Some(races) = keys.heads.get(&c.source) {
                c.notes.push(Box::new(HeadPart(races.clone())));
            }
            if let Some(parts) = keys.skin_heads.get(&c.source).filter(|_| c.source_sig == *b"ARMO") {
                c.notes.push(Box::new(SkinHeads(parts.clone())));
            }
        }
        Outcome::KEEP
    });
    Some((admit, Box::new(rebuild)))
}

pub(super) fn template(world: &World, local: u32) -> Option<Rec> {
    let master = world.masters.first().filter(|m| m.name.eq_ignore_ascii_case(STARFIELD_MASTER))?;
    master.read(master.own_index() << 24 | local)
}

fn rebuild(world: &World, c: &mut Cand) -> Outcome {
    let Some(Admitted(creature)) = c.note::<Admitted>() else {
        return Outcome::KEEP;
    };
    let creature: &'static Creature = creature;
    if c.source_sig == *b"HDPT" {
        let races = c.note::<HeadPart>().map(|h| h.0.clone()).unwrap_or_default();
        let Some((race, extra)) = races.split_first() else { return Outcome::KEEP };
        return head_part_addon(world, c, Entry::fk(b"RNAM", *race), extra);
    }
    let heads = c.note::<SkinHeads>().map(|h| h.0.clone()).unwrap_or_default();
    let (local, carry): (u32, &[&Sig]) = match &c.source_sig {
        b"RACE" => (creature.family.sf_race(), &[b"FULL", b"WNAM"]),
        b"ARMO" => (SF_SKIN, &[b"FULL", b"RNAM"]),
        b"ARMA" => (SF_SKIN_ADDON, &[b"RNAM"]),
        b"NPC_" => (creature.family.sf_npc(), &[b"FULL", b"RNAM", b"WNAM"]),
        _ => return Outcome::KEEP,
    };
    let Some(tpl) = template(world, local) else {
        return Outcome::drop("creature_template_missing", format!("{STARFIELD_MASTER} {local:06X} is not master 0"));
    };
    let race_health = (c.source_sig == *b"NPC_").then(|| form_ref(c, b"RNAM")).flatten().and_then(|race| race_health(world, race));
    let mut fo4 = take(c);
    let attacks = (c.source_sig == *b"RACE").then(|| fo4_attacks(&fo4));
    let model = fo4.iter().find(|e| e.is(b"MOD2")).map(|e| e.data.clone());
    let template: Vec<Entry> = tpl.subs.iter().map(|s| Entry::bytes(&s.sig, &s.data)).collect();
    let mut out: Vec<Entry> = fo4.iter().position(|e| e.is(b"EDID")).map(|i| fo4.remove(i)).into_iter().collect();
    let mut carried = FxHashSet::default();
    for t in template.into_iter().filter(|t| !t.is(b"EDID")) {
        if !carry.contains(&&t.sig) {
            out.push(t);
        } else if let Some(i) = fo4.iter().position(|e| e.sig == t.sig) {
            carried.insert(t.sig);
            out.push(fo4.remove(i));
        }
    }
    for sig in carry.iter().filter(|s| !carried.contains(**s)) {
        if let Some(i) = fo4.iter().position(|e| e.sig == **sig) {
            out.insert(1.min(out.len()), fo4.remove(i));
        }
    }
    match &c.source_sig {
        b"RACE" => race(&mut out, attacks.unwrap_or_default(), creature),
        b"ARMO" => {
            let addons = fo4.iter().filter(|e| e.is(b"MODL")).cloned().chain(heads.into_iter().map(|k| Entry::fk(b"MODL", k))).collect();
            set_addons(&mut out, addons);
        }
        b"ARMA" => {
            if let Some(path) = model {
                let mut fixed = path.strip_suffix(&[0]).unwrap_or(&path).to_vec();
                fixed.resize(SF_MOD2_LEN, 0);
                set(&mut out, b"MOD2", fixed);
                set(&mut out, b"MOD6", path);
            }
        }
        b"NPC_" => {
            npc_stats(&mut out, &fo4, race_health);
            if creature.family == Family::Turret {
                turret_guns(&mut out, &fo4);
            }
        }
        _ => {}
    }
    c.rec.flags = tpl.flags;
    c.rec.form_version = tpl.form_version;
    c.rec.version2 = tpl.version2;
    c.unresolved.clear();
    put(c, out);
    c.reports.push(Box::new(Rebuilt(c.rec.clone())));
    Outcome::KEEP
}

/// The FO4 turret's converted guns (`CNTO` kept by `admit`) over the template's; none converted
/// (or inherited from a FO4 template) keeps the template's turret gun.
fn turret_guns(out: &mut Vec<Entry>, fo4: &[Entry]) {
    let items: Vec<Entry> = fo4.iter().filter(|e| e.is(b"CNTO")).cloned().collect();
    if items.is_empty() {
        return;
    }
    let at = out.iter().position(|e| e.is(b"COCT") || e.is(b"CNTO")).unwrap_or(out.len());
    out.retain(|e| !(e.is(b"COCT") || e.is(b"CNTO")));
    let count = Entry::bytes(b"COCT", &(items.len() as u32).to_le_bytes());
    out.splice(at..at, std::iter::once(count).chain(items));
}

/// Replaces the template's `INDX`/`MODL` addon rows with `addons`, each after its own `INDX`.
pub(super) fn set_addons(out: &mut Vec<Entry>, addons: Vec<Entry>) {
    let Some(at) = out.iter().position(|e| e.is(b"INDX") || e.is(b"MODL")) else { return };
    let width = out.iter().find(|e| e.is(b"INDX")).map_or(4, |e| e.data.len().min(4));
    out.retain(|e| !(e.is(b"INDX") || e.is(b"MODL")));
    let rows: Vec<Entry> = addons.into_iter().enumerate().flat_map(|(i, modl)| [Entry::bytes(b"INDX", &(i as u32).to_le_bytes()[..width]), modl]).collect();
    out.splice(at..at, rows);
}

/// A FO4 head part (HDPT) as an ARMA on the creature skin-addon template: its model on `MOD2`/`MOD6`
/// like the skin addons, worn by `rnam`'s race and the `extra` ones (`MODL` additional races).
pub(super) fn head_part_addon(world: &World, c: &mut Cand, rnam: Entry, extra: &[FormKey]) -> Outcome {
    let Some(tpl) = template(world, SF_SKIN_ADDON) else {
        return Outcome::drop("creature_template_missing", format!("{STARFIELD_MASTER} {SF_SKIN_ADDON:06X} is not master 0"));
    };
    let fo4 = take(c);
    let Some(model) = fo4.iter().find(|e| e.is(b"MODL")).map(|e| e.data.clone()) else {
        return Outcome::drop("head_part_no_model", "FO4 head part has no model");
    };
    let mut out: Vec<Entry> = fo4.iter().filter(|e| e.is(b"EDID")).cloned().collect();
    out.extend(tpl.subs.iter().filter(|s| s.sig != *b"EDID").map(|s| Entry::bytes(&s.sig, &s.data)));
    if let Some(at) = out.iter().position(|e| e.is(b"RNAM")) {
        out[at] = rnam;
    }
    let mut fixed = model.strip_suffix(&[0]).unwrap_or(&model).to_vec();
    fixed.resize(SF_MOD2_LEN, 0);
    set(&mut out, b"MOD2", fixed);
    set(&mut out, b"MOD6", model);
    let at = out.iter().position(|e| e.is(b"MNAM")).unwrap_or(out.len());
    out.splice(at..at, extra.iter().map(|race| Entry::fk(b"MODL", *race)));
    c.rec.sig = *b"ARMA";
    c.rec.flags = tpl.flags;
    c.rec.form_version = tpl.form_version;
    c.rec.version2 = tpl.version2;
    c.unresolved.clear();
    put(c, out);
    c.reports.push(Box::new(Rebuilt(c.rec.clone())));
    Outcome::KEEP
}

/// `post`, last: what later steps changed reaches the copy that is written.
pub(super) fn refresh_rebuilt(_: &World, c: &mut Cand) -> Outcome {
    for Rebuilt(rec) in c.reports.iter_mut().filter_map(|r| r.downcast_mut::<Rebuilt>()).filter(|Rebuilt(r)| r.key == c.rec.key) {
        *rec = c.rec.clone();
    }
    Outcome::KEEP
}

/// Writes every [`Rebuilt`] record over the copy the encode pass added (same FormID).
pub fn emit(world: &World, out: &mut conv_core::world::World, emitter: &mut Emitter, reports: &[Box<dyn std::any::Any + Send + Sync>]) -> Result<usize, ConversionError> {
    let rebuilt: Vec<_> = reports.iter().filter_map(|r| r.downcast_ref::<Rebuilt>()).map(|Rebuilt(rec)| emitter.bind(&world.names, rec, rec.subs.clone(), &rec.sites)).collect();
    let count = rebuilt.len();
    out.commit(rebuilt);
    Ok(count)
}

fn set(out: &mut [Entry], sig: &Sig, data: Vec<u8>) {
    if let Some(e) = out.iter_mut().find(|e| e.is(sig)) {
        *e = Entry::bytes(sig, &data);
    }
}

fn zstr(text: &str) -> Vec<u8> {
    [text.as_bytes(), &[0]].concat()
}

/// FO4 `ATKD` (44 bytes: …, strike angle @20, attack type @24, knockdown…stagger offset @28..44) +
/// `ATKE` → Starfield `ATKD` (48 bytes: …, hit cone @20, stagger @24, knockdown…stagger offset
/// @28..44, strike angle @44) + its event. The attack spell is @8 in both.
fn fo4_attacks(fo4: &[Entry]) -> Vec<(Entry, &'static str)> {
    let pairs: Vec<(&Entry, &str)> = fo4
        .windows(2)
        .filter(|w| w[0].is(b"ATKD") && w[1].is(b"ATKE") && w[0].data.len() == 44)
        .filter_map(|w| Some((&w[0], std::str::from_utf8(w[1].data.strip_suffix(&[0]).unwrap_or(&w[1].data)).ok()?)))
        .collect();
    let slots = attack_slots(&pairs.iter().map(|(_, e)| *e).collect::<Vec<_>>());
    pairs
        .iter()
        .zip(slots)
        .filter_map(|((atkd, _), sf_event)| {
            let sf_event = sf_event?;
            let d = &atkd.data;
            let mut sf = Vec::with_capacity(48);
            sf.extend_from_slice(&d[..8]);
            let spell = atkd.sites.iter().find_map(|(at, kind)| match kind {
                SiteKind::FormRef(key) if *at == 8 => Some(*key),
                _ => None,
            });
            sf.extend_from_slice(&spell.map_or(0, |key| key.local).to_le_bytes());
            sf.extend_from_slice(&d[12..24]);
            sf.extend_from_slice(&[0; 4]);
            sf.extend_from_slice(&d[28..44]);
            sf.extend_from_slice(&[0; 4]);
            let sites = spell.map(|key| (8, SiteKind::FormRef(key))).into_iter().collect();
            Some((Entry { sites, ..Entry::bytes(b"ATKD", &sf) }, sf_event))
        })
        .collect()
}

fn race(out: &mut Vec<Entry>, attacks: Vec<(Entry, &'static str)>, creature: &Creature) {
    let animations = creature.animations();
    set(out, b"ANAM", zstr(&creature.skeleton_nif()));
    set(out, b"NAM5", zstr(&creature.skeleton_rig()));
    set(out, b"DNAM", zstr(&animations));

    // Equip slots bound to a template bone (QNAM + ZNAM) go: the FO4 skeleton has no such node. A
    // turret's gun slot moves to the FO4 weapon node instead.
    let mut i = 0;
    while i < out.len() {
        let slot = out[i].is(b"QNAM") && out.get(i + 1).is_some_and(|e| e.is(b"ZNAM"));
        if slot && creature.family == Family::Turret {
            out[i + 1] = Entry::bytes(b"ZNAM", &zstr(TURRET_WEAPON_BONE));
            i += 2;
        } else if slot {
            out.drain(i..i + 2);
        } else {
            i += 1;
        }
    }

    let atkw = |out: &[Entry], event: &str| {
        let at = out.windows(3).position(|w| w[0].is(b"ATKD") && w[1].is(b"ATKE") && w[2].is(b"ATKW") && w[1].data == zstr(event));
        at.map(|p| p + 2).or_else(|| out.iter().position(|e| e.is(b"ATKW"))).map(|p| out[p].clone())
    };
    let triples: Vec<Entry> = attacks
        .into_iter()
        .flat_map(|(attack, event)| {
            let weapon = atkw(out, event);
            [Some(attack), Some(Entry::bytes(b"ATKE", &zstr(event))), weapon]
        })
        .flatten()
        .collect();
    if let Some(first) = out.iter().position(|e| e.is(b"ATKD")) {
        out.retain(|e| !(e.is(b"ATKD") || e.is(b"ATKE") || e.is(b"ATKW")));
        out.splice(first..first, triples);
    }

    // Subgraph blocks: [SAKD|STKD]* SGNM SAPT+ SRAF. Keep the family graph's ones, on our clips.
    let graph = zstr(creature.family.graph());
    let Some(start) = out.iter().position(|e| [b"SAKD", b"STKD", b"SGNM"].iter().any(|s| e.is(s))) else { return };
    let end = out.iter().rposition(|e| e.is(b"SRAF")).map_or(start, |p| p + 1);
    let mut kept = Vec::new();
    let mut block = Vec::new();
    for e in out.drain(start..end) {
        let closes = e.is(b"SRAF");
        block.push(e);
        if closes {
            if block.iter().any(|e| e.is(b"SGNM") && e.data.eq_ignore_ascii_case(&graph)) {
                let path = block.iter().position(|e| e.is(b"SAPT")).unwrap_or(block.len());
                block.retain(|e| !e.is(b"SAPT"));
                block.insert(path.min(block.len()), Entry::bytes(b"SAPT", &zstr(&animations)));
                kept.append(&mut block);
            }
            block.clear();
        }
    }
    out.splice(start..start, kept);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn atkd(strike: f32) -> Entry {
        let mut d = vec![0u8; 44];
        d[..4].copy_from_slice(&0.5f32.to_le_bytes());
        d[20..24].copy_from_slice(&strike.to_le_bytes());
        d[36..40].copy_from_slice(&1.5f32.to_le_bytes());
        Entry::bytes(b"ATKD", &d)
    }

    #[test]
    fn race_graph_blocks_follow_the_creature_family() {
        let s = |sig: &Sig, text: &str| Entry::bytes(sig, &zstr(text));
        let raw = |sig: &Sig| Entry::bytes(sig, &[1, 2, 3, 4]);
        let mut out = vec![
            s(b"ANAM", "Actors\\HexapodA\\CharacterAssets\\skeleton.nif"),
            s(b"NAM5", "actors\\hexapoda\\characterassets\\skeleton.rig"),
            s(b"DNAM", "Actors\\HexapodA\\Animations"),
            Entry::bytes(b"ATKD", &[0; 48]),
            s(b"ATKE", "MeleeAttack02"),
            raw(b"ATKW"),
            raw(b"QNAM"),
            raw(b"QNAM"),
            s(b"ZNAM", "C_Tail"),
            s(b"SGNM", Family::Strafing.graph()),
            s(b"SAPT", "Actors\\HexapodA\\Animations"),
            raw(b"SRAF"),
            raw(b"STKD"),
            s(b"SGNM", "AnimTextData\\Tables\\Graphs\\Furniture.agx"),
            s(b"SAPT", "actors\\hexapoda\\animations\\furniture\\wallow"),
            raw(b"SRAF"),
            raw(b"PTOP"),
        ];
        let fo4 = vec![atkd(35.0), s(b"ATKE", "meleeStart_2"), atkd(0.0), s(b"ATKE", "meleeStart_2_Mirrored")];
        race(&mut out, fo4_attacks(&fo4), admitted("RadRoachRace").unwrap());
        let sigs: Vec<&str> = out.iter().map(|e| std::str::from_utf8(&e.sig).unwrap()).collect();
        assert_eq!(sigs, ["ANAM", "NAM5", "DNAM", "ATKD", "ATKE", "ATKW", "QNAM", "SGNM", "SAPT", "SRAF", "PTOP"]);
        assert_eq!(out[1].data, zstr("Actors\\Radroach\\CharacterAssets\\skeleton.rig"));
        assert_eq!(out[8].data, zstr("Actors\\Radroach\\Animations"));
        assert_eq!(out[4].data, zstr("MeleeAttack02"));
        let d = &out[3].data;
        assert_eq!(d.len(), 48);
        assert_eq!(f32::from_le_bytes(d[20..24].try_into().unwrap()), 35.0, "FO4 strike angle is the hit cone");
        assert_eq!(f32::from_le_bytes(d[36..40].try_into().unwrap()), 1.5);
        {
            let s = |sig: &Sig, text: &str| Entry::bytes(sig, &zstr(text));
            let mut out = vec![
                s(b"DNAM", "Actors\\FlyerA\\Animations"),
                s(b"SGNM", Family::Flyer.graph()),
                s(b"SAPT", "Actors\\FlyerA\\Animations"),
                Entry::bytes(b"SRAF", &[0]),
                s(b"SGNM", Family::Strafing.graph()),
                s(b"SAPT", "Actors\\FlyerA\\Animations"),
                Entry::bytes(b"SRAF", &[0]),
            ];
            let robot = creature("X", "createabot", "assaultron", "CreateABot", Family::Flyer);
            race(&mut out, Vec::new(), &robot);
            let sapt: Vec<_> = out.iter().filter(|e| e.is(b"SAPT")).map(|e| e.data.clone()).collect();
            assert_eq!(sapt, [zstr("Actors\\CreateABot\\Animations\\assaultron")]);
            assert_eq!(out[0].data, zstr("Actors\\CreateABot\\Animations\\assaultron"));
        }
        {
            let s = |sig: &Sig, text: &str| Entry::bytes(sig, &zstr(text));
            let raw = |sig: &Sig| Entry::bytes(sig, &[1, 2, 3, 4]);
            let mut out = vec![
                s(b"ANAM", "Actors\\BallisticTurret\\CharacterAssets\\skeleton.nif"),
                s(b"DNAM", "actors\\ballisticturret\\animations"),
                raw(b"QNAM"),
                s(b"ZNAM", "C_Spine1"),
                s(b"SGNM", Family::Turret.graph()),
                s(b"SAPT", "actors\\ballisticturret\\animations"),
                raw(b"SRAF"),
                s(b"SGNM", Family::Turret.graph()),
                s(b"SAPT", "actors\\ballisticturret\\animations"),
                raw(b"SRAF"),
            ];
            race(&mut out, Vec::new(), admitted("TurretBubbleRace").unwrap());
            let sigs: Vec<&str> = out.iter().map(|e| std::str::from_utf8(&e.sig).unwrap()).collect();
            assert_eq!(sigs, ["ANAM", "DNAM", "QNAM", "ZNAM", "SGNM", "SAPT", "SRAF", "SGNM", "SAPT", "SRAF"]);
            assert_eq!(out[0].data, zstr("Actors\\Turret\\Mounted\\CharacterAssets\\skeleton.nif"));
            assert_eq!(out[3].data, zstr("Weapon"));
            assert_eq!(out[5].data, zstr("Actors\\Turret\\Mounted\\Animations\\mounted"));
            assert_eq!(out[8].data, out[5].data);
        }
    }

    #[test]
    fn male_head_parts_and_skin_addon_rows() {
        let sub = |sig: &Sig, data: &[u8]| conv_core::plugin::Sub { sig: *sig, data: data.to_vec() };
        let head = |id: u32| sub(b"HEAD", &id.to_le_bytes());
        let race = Rec {
            sig: *b"RACE",
            form_id: 0x10BD65,
            flags: 0,
            version_control: 0,
            form_version: 131,
            version2: 0,
            // The skeleton/behavior MNAM/FNAM come before the head data and hold no HEAD.
            subs: vec![sub(b"MNAM", &[]), sub(b"ANAM", b"x\0"), sub(b"FNAM", &[]), sub(b"NAM0", &[]), sub(b"MNAM", &[]), sub(b"INDX", &[0; 4]), head(0x10BD6D), sub(b"INDX", &[1, 0, 0, 0]), head(0x05136C), sub(b"NAM0", &[]), sub(b"FNAM", &[]), head(0x0CFB3F)],
        };
        assert_eq!(race_heads(&race), [0x10BD6D, 0x05136C]);

        let key = |local| FormKey { plugin: 1, local };
        let mut out = vec![Entry::bytes(b"DESC", &[]), Entry::bytes(b"INDX", &[0; 4]), Entry::bytes(b"MODL", &[9; 4]), Entry::bytes(b"DATA", &[0; 10])];
        set_addons(&mut out, vec![Entry::fk(b"MODL", key(0x10BD67)), Entry::fk(b"MODL", key(0x10BD6D))]);
        let sigs: Vec<&str> = out.iter().map(|e| std::str::from_utf8(&e.sig).unwrap()).collect();
        assert_eq!(sigs, ["DESC", "INDX", "MODL", "INDX", "MODL", "DATA"]);
        assert_eq!(out[3].data, 1u32.to_le_bytes());
        assert_eq!(out[4].fk_key(), Some(key(0x10BD6D)));
    }

    #[test]
    fn npc_stats_carry_fo4_level_and_health() {
        let mut acbs = vec![0u8; 16];
        acbs[6] = 1;
        acbs[14..16].copy_from_slice(&0x7E7Fu16.to_le_bytes());
        let health_row = |v: f32| [AV_HEALTH.to_le_bytes(), v.to_le_bytes(), [0; 4]].concat();
        let template = || vec![Entry::bytes(b"ACBS", &acbs), Entry::bytes(b"SNAM", &[9; 8]), Entry::bytes(b"AIDT", &[2, 4, 50, 0]), Entry::bytes(b"PRPS", &[[0u8; 12].to_vec(), health_row(50.0)].concat())];
        let mut fo4_acbs = vec![0u8; 20];
        fo4_acbs[..4].copy_from_slice(&PC_LEVEL_MULT.to_le_bytes());
        fo4_acbs[6..8].copy_from_slice(&1500u16.to_le_bytes());
        let fo4 = vec![Entry::bytes(b"ACBS", &fo4_acbs), Entry::bytes(b"DNAM", &[40, 0, 0, 0])];

        let mut out = template();
        npc_stats(&mut out, &fo4, Some(510.0));
        let flags = u16::from_le_bytes([out[0].data[14], out[0].data[15]]);
        assert_eq!(flags & (TEMPLATE_STATS | TEMPLATE_MODEL_ANIMATION | TEMPLATE_ATTACK_DATA), 0);
        assert_eq!(u16::from_le_bytes([out[0].data[6], out[0].data[7]]), 1500, "FO4 level (x1000 with PC level mult)");
        assert_eq!(out[0].data[0] as u32 & PC_LEVEL_MULT, PC_LEVEL_MULT);
        assert_eq!(f32::from_le_bytes(out[3].data[16..20].try_into().unwrap()), 40.0, "FO4 calculated health");

        let mut out = template();
        npc_stats(&mut out, &[], Some(510.0));
        assert_eq!(f32::from_le_bytes(out[3].data[16..20].try_into().unwrap()), 510.0, "race health when FO4 has no calculated health");
    }

    #[test]
    fn attack_slots_keep_numbered_events_and_fill_named_ones_in_order() {
        let slots = attack_slots(&["meleeStart_2", "meleeStart_2_Mirrored", "meleeStart_Bite1", "meleeStart_1", "meleeStartCharge_1"]);
        assert_eq!(slots, [Some("MeleeAttack02"), None, Some("MeleeAttackPower01"), Some("MeleeAttack01"), Some("MeleeAttack_Head01")]);
        let many: Vec<String> = (1..=14).map(|n| format!("meleeStart_{n}")).collect();
        let slots = attack_slots(&many.iter().map(String::as_str).collect::<Vec<_>>());
        assert_eq!(slots.iter().flatten().count(), ATTACK_TAGS.len(), "attacks past the last slot drop");
    }

    #[test]
    fn creature_table_is_consistent() {
        let mut races = FxHashSet::default();
        for c in ADMITTED_CREATURES {
            assert!(races.insert(c.race.to_ascii_lowercase()), "{} listed twice", c.race);
            assert_eq!(c.actor_dir, c.actor_dir.to_ascii_lowercase(), "{}", c.race);
            assert!(!SKIPPED_CREATURES.iter().any(|(r, _)| r.eq_ignore_ascii_case(c.race)), "{} admitted and skipped", c.race);
        }
        // An output folder holds one rig: every race in it reads the same FO4 skeleton and project.
        for a in ADMITTED_CREATURES {
            for b in ADMITTED_CREATURES.iter().filter(|b| b.folder == a.folder) {
                assert_eq!((a.actor_dir, a.rig_stem()), (b.actor_dir, b.rig_stem()), "{} and {}", a.race, b.race);
                assert!(a.clips != b.clips || a.family == b.family, "{} and {} share clips but not a family", a.race, b.race);
            }
        }
        let gulper = admitted("DLC03_GulperRace").unwrap();
        assert_eq!((gulper.actor_dir, gulper.rig_stem().as_str()), ("dlc03/gulper", "deathclaw/characterassets/skeleton"), "its own clips on the deathclaw rig");
        assert_eq!(admitted("DLC01RoboBrainRace").unwrap().rig_stem(), "dlc01/createabot/characterassets/skeletonrobobrain");
        assert_eq!(admitted("DLC04_GatorclawRace").unwrap().skeleton_rig(), "Actors\\DLC04\\Gatorclaw\\CharacterAssets\\skeleton.rig");
        assert!(admitted("SuperMutantRace").is_none(), "super mutants are npc.rs's");
        assert_eq!(admitted("radroachrace").map(|c| c.family), Some(Family::Strafing));
        assert!(admitted("HumanRace").is_none() && admitted("GhoulRace").is_none(), "humans and ghouls are npc.rs's");
        // Each turret mesh skins onto the rig of the output folder its race uses.
        for (race, mesh) in [("TurretTripodRace", "TurretStanding.nif"), ("TurretBubbleRace", "TurretMounted.nif"), ("TurretWorkshopRace", "TurretWorkshop.nif")] {
            let turret = admitted(race).unwrap();
            assert_eq!(turret.folder.replace('\\', "/").to_ascii_lowercase(), turret_folder(mesh), "{race}");
        }
    }

    #[test]
    fn turret_guns_replace_the_template_gun_only_when_one_converts() {
        let gun = |id: u8| Entry::bytes(b"CNTO", &[id, 0, 0, 0, 1, 0, 0, 0]);
        let template = vec![Entry::bytes(b"PRPS", &[]), Entry::bytes(b"COCT", &1u32.to_le_bytes()), gun(9), Entry::bytes(b"AIDT", &[])];
        let mut out = template.clone();
        turret_guns(&mut out, &[]);
        assert_eq!(out, template, "the vanilla turret gun stays");
        turret_guns(&mut out, &[gun(1), gun(2)]);
        let sigs: Vec<&str> = out.iter().map(|e| std::str::from_utf8(&e.sig).unwrap()).collect();
        assert_eq!(sigs, ["PRPS", "COCT", "CNTO", "CNTO", "AIDT"]);
        assert_eq!(out[1].data, 2u32.to_le_bytes());
        assert_eq!((out[2].data[0], out[3].data[0]), (1, 2));
    }
}

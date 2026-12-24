use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use serde::Serialize;

use conversion_native::game::Game;

use crate::api::PairId;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MergeStageSpec {
    pub output_name: &'static str,
    /// File name the merge writes and translation reads.
    pub merged_name: &'static str,
    /// Per-DLC output local-id base; empty = the plain allocator.
    pub dlc_id_slots: &'static [(&'static str, u32)],
    /// (variant plugin, variant local id, original plugin, original local id): the variant's data lands on the
    /// original's record and every reference to the variant names the original.
    pub variant_swaps: &'static [(&'static str, u32, &'static str, u32)],
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CreatureCorpusPolicy {
    pub policy_id: &'static str,
    pub pair_id: PairId,
    pub source_games: &'static [&'static str],
    pub source_plugins: &'static [&'static str],
    pub execution_mode: &'static str,
    pub debug_dir: &'static str,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct CreatureCorpusPolicyPayload {
    pub policy_id: String,
    pub pair_id: PairId,
    pub source_games: Vec<String>,
    pub source_plugins: Vec<String>,
    pub execution_mode: String,
    pub debug_dir: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourcePair {
    pub pair_id: PairId,
    pub source_game: &'static str,
    pub source_install_game: &'static str,
    pub target_game: &'static str,
    pub source_plugins: &'static [&'static str],
    pub output_mod_name: &'static str,
    pub source_extracted_env: &'static str,
    pub source_data_env: &'static str,
    pub source_dir_env: &'static str,
    pub merge: Option<MergeStageSpec>,
    pub engine: &'static str,
    pub optional_source_plugins: &'static [&'static str],
    pub creature_corpus_policy: Option<CreatureCorpusPolicy>,
    /// A pair whose output masters another pair's output (fo3:fo4 on fnv:fo4's FNV.esm): that pair must run first.
    pub depends_on: Option<PairId>,
}

impl SourcePair {
    pub fn source_install_games(&self) -> Vec<&'static str> {
        vec![self.source_install_game]
    }

    pub fn games(&self) -> (Game, Game) {
        let game = |name| Game::from_str(name).unwrap_or_else(|| panic!("pair table names unknown game {name:?}"));
        (game(self.source_game), game(self.target_game))
    }

    pub fn output_plugin_name(&self) -> &'static str {
        self.merge.as_ref().map_or(self.source_plugins[0], |merge| merge.output_name)
    }

    /// Required, then optional plugins.
    pub(crate) fn all_source_plugins(&self) -> Vec<&'static str> {
        [self.source_plugins, self.optional_source_plugins].concat()
    }
}

/// starfield:fo4 merges these even with `starfield_dlc` off: the vehicle ports need SFBGS004 (REV-8) and SFBGS047
/// (Moon Jumper), and SFBGS00D (Free Lanes, a free update every install has) is SFBGS047's master.
pub const STARFIELD_ALWAYS_MERGED_PLUGINS: &[&str] = &["SFBGS004.esm", "SFBGS00D.esm", "SFBGS047.esm"];

/// The pair's optional plugins present in `data_dir`, in order, minus any whose masters are not loaded before it.
/// starfield:fo4 with `starfield_dlc` off considers only [`STARFIELD_ALWAYS_MERGED_PLUGINS`].
pub fn present_optional_plugins(pair: &SourcePair, data_dir: &Path, starfield_dlc: bool) -> Vec<PathBuf> {
    let base_only = pair.pair_id == PairId::StarfieldFo4 && !starfield_dlc;
    let mut loaded: Vec<String> = pair.source_plugins.iter().map(|name| name.to_lowercase()).collect();
    let mut present = Vec::new();
    for name in pair.optional_source_plugins {
        if base_only && !STARFIELD_ALWAYS_MERGED_PLUGINS.contains(name) {
            continue;
        }
        let path = data_dir.join(name);
        let Ok(masters) = crate::model::user_mod::read_masters(&path) else { continue };
        if masters.iter().all(|master| loaded.contains(&master.to_lowercase())) {
            loaded.push(name.to_lowercase());
            present.push(path);
        }
    }
    present
}

pub const DEFAULT_PAIR_ID: PairId = PairId::Fo76Fo4;

/// Records the pair map does not carry. Actors, armor, weapons and terminals are rebuilt by their own rules, which admit
/// what they convert. The rest has no use in Starfield: `DOBJ` would override Starfield's default objects, FO4's loading
/// screens would show everywhere in Starfield, body parts, movement and combat styles come with the Starfield race an actor
/// is rebuilt on, `CLFM`/`EYES` colour FO4 faces, and `DLVW` is Creation Kit layout.
pub const FO4_EXCLUDE_SIGNATURES: &[&str] = &[
    "ACHR", "AMMO", "ARMA", "ARMO", "BPTD", "CLFM", "CSTY", "DLVW", "DOBJ", "EYES", "FURN",
    "HDPT", "LSCR", "LVLN", "MOVT", "NPC_", "OMOD", "PROJ", "RACE",
    "TERM", "WEAP",
];

/// Records nothing converts: Starfield-novel planet/space/procgen records and Wwise-only audio. Armor, actors, quests,
/// dialogue, scenes, Story Manager nodes and weapons (with their ammo, OMODs and recipes) have their own translators.
pub const STARFIELD_EXCLUDE_SIGNATURES: &[&str] = &[
    "DLVW", "MOVT", "BIOM", "PNDT", "STDT", "PCBN",
    "PCCN", "PCMT", "GBFM", "GBFT",
    "SFBK", "SFPC", "SFPT", "SFTR", "AOPF", "AOPS", "AORU", "WBAR", "WKMF", "IRES", "SUNP", "ATMO",
    "CLDF", "FOGV", "WWED", "AMBS",
];

pub fn pair_exclude_signatures(pair_id: PairId) -> Option<&'static [&'static str]> {
    match pair_id {
        PairId::Fo4Starfield => Some(FO4_EXCLUDE_SIGNATURES),
        PairId::StarfieldFo4 => Some(STARFIELD_EXCLUDE_SIGNATURES),
        PairId::Fo76Fo4
        | PairId::FnvFo4
        | PairId::Fo3Fo4
        | PairId::SkyrimSeFo4
        | PairId::OblivionRemasteredFo4
        | PairId::FolonFo4 => None,
    }
}

/// fo4:starfield and starfield:fo4 always run their fence.
pub fn required_exclude_signatures(pair_id: PairId) -> BTreeSet<&'static str> {
    pair_exclude_signatures(pair_id).unwrap_or_default().iter().copied().collect()
}

fn policies_on(pair_id: PairId) -> bool {
    matches!(pair_id, PairId::FnvFo4 | PairId::Fo3Fo4 | PairId::SkyrimSeFo4 | PairId::OblivionRemasteredFo4)
}

/// The corpus is the only creature path, so a policy that does not match its pair is an error naming the pair and the field.
pub fn serialize_creature_corpus_policy(
    pair_id: PairId,
    policy: &CreatureCorpusPolicy,
) -> Result<CreatureCorpusPolicyPayload, String> {
    let pair = get_pair(pair_id);
    let mismatch = |field: &str, found: &dyn std::fmt::Debug, expected: &dyn std::fmt::Debug| {
        format!(
            "{} creature corpus policy does not match its pair: {field} is {found:?}, expected {expected:?}",
            pair_id.as_str()
        )
    };
    if policy.policy_id != "all_creatures_v1" {
        return Err(mismatch("policy_id", &policy.policy_id, &"all_creatures_v1"));
    }
    if policy.pair_id != pair_id {
        return Err(mismatch("pair_id", &policy.pair_id, &pair_id));
    }
    if policy.source_games != [pair.source_game] {
        return Err(mismatch("source_games", &policy.source_games, &[pair.source_game]));
    }
    let pair_plugins = pair.all_source_plugins();
    if policy.source_plugins != pair_plugins.as_slice() {
        return Err(mismatch("source_plugins", &policy.source_plugins, &pair_plugins));
    }
    if policy.execution_mode != "strict" {
        return Err(mismatch("execution_mode", &policy.execution_mode, &"strict"));
    }
    if policy.debug_dir != "debug/creature_corpus" {
        return Err(mismatch("debug_dir", &policy.debug_dir, &"debug/creature_corpus"));
    }
    Ok(CreatureCorpusPolicyPayload {
        policy_id: policy.policy_id.into(),
        pair_id: policy.pair_id,
        source_games: policy.source_games.iter().map(|s| (*s).into()).collect(),
        source_plugins: policy.source_plugins.iter().map(|s| (*s).into()).collect(),
        execution_mode: policy.execution_mode.into(),
        debug_dir: policy.debug_dir.into(),
    })
}

/// The validated creature corpus policy, when the pair's policies are on and it defines one.
pub fn creature_corpus_policy_payload(pair_id: PairId) -> Result<Option<CreatureCorpusPolicyPayload>, String> {
    if !policies_on(pair_id) {
        return Ok(None);
    }
    get_pair(pair_id)
        .creature_corpus_policy
        .as_ref()
        .map(|policy| serialize_creature_corpus_policy(pair_id, policy))
        .transpose()
}

const FNV_PLUGINS: &[&str] = &[
    "FalloutNV.esm",
    "DeadMoney.esm",
    "HonestHearts.esm",
    "OldWorldBlues.esm",
    "LonesomeRoad.esm",
    "GunRunnersArsenal.esm",
];
const FNV_OPTIONAL_PLUGINS: &[&str] = &["CaravanPack.esm", "ClassicPack.esm", "MercenaryPack.esm", "TribalPack.esm"];
const FO3_PLUGINS: &[&str] =
    &["Fallout3.esm", "Anchorage.esm", "ThePitt.esm", "BrokenSteel.esm", "PointLookout.esm", "Zeta.esm"];
const FNV_ALL_PLUGINS: &[&str] = &[
    "FalloutNV.esm",
    "DeadMoney.esm",
    "HonestHearts.esm",
    "OldWorldBlues.esm",
    "LonesomeRoad.esm",
    "GunRunnersArsenal.esm",
    "CaravanPack.esm",
    "ClassicPack.esm",
    "MercenaryPack.esm",
    "TribalPack.esm",
];
/// Per-DLC output local-id bases (a DLC's own records keep `slot | source id`).
const FNV_DLC_ID_SLOTS: &[(&str, u32)] = &[
    ("DeadMoney.esm", 0x50_0000),
    ("HonestHearts.esm", 0x60_0000),
    ("OldWorldBlues.esm", 0x70_0000),
    ("LonesomeRoad.esm", 0x80_0000),
    ("GunRunnersArsenal.esm", 0x90_0000),
    ("CaravanPack.esm", 0xA0_0000),
    ("ClassicPack.esm", 0xB0_0000),
    ("MercenaryPack.esm", 0xC0_0000),
    ("TribalPack.esm", 0xD0_0000),
];
/// Gun Runners' Arsenal's moddable weapon variants and the vanilla weapons they replace, then the two vanilla
/// weapon mods GRA's equivalents take over.
const GRA_VARIANT_SWAPS: &[(&str, u32, &str, u32)] = &[
    ("GunRunnersArsenal.esm", 0x00084C, "FalloutNV.esm", 0x00421C),
    ("GunRunnersArsenal.esm", 0x00084D, "FalloutNV.esm", 0x004335),
    ("GunRunnersArsenal.esm", 0x00084E, "FalloutNV.esm", 0x1429D1),
    ("GunRunnersArsenal.esm", 0x00084F, "FalloutNV.esm", 0x08F21C),
    ("GunRunnersArsenal.esm", 0x000850, "FalloutNV.esm", 0x08F21E),
    ("GunRunnersArsenal.esm", 0x000851, "FalloutNV.esm", 0x15FE44),
    ("GunRunnersArsenal.esm", 0x000852, "FalloutNV.esm", 0x08F214),
    ("GunRunnersArsenal.esm", 0x000853, "FalloutNV.esm", 0x090727),
    ("GunRunnersArsenal.esm", 0x000854, "FalloutNV.esm", 0x0E2BF4),
    ("GunRunnersArsenal.esm", 0x000855, "FalloutNV.esm", 0x004343),
    ("GunRunnersArsenal.esm", 0x000856, "FalloutNV.esm", 0x004347),
    ("GunRunnersArsenal.esm", 0x000857, "FalloutNV.esm", 0x004349),
    ("GunRunnersArsenal.esm", 0x000824, "FalloutNV.esm", 0x1476B0),
    ("GunRunnersArsenal.esm", 0x00082B, "FalloutNV.esm", 0x10C863),
];
const FO3_DLC_ID_SLOTS: &[(&str, u32)] = &[
    ("Anchorage.esm", 0x50_0000),
    ("ThePitt.esm", 0x60_0000),
    ("BrokenSteel.esm", 0x70_0000),
    ("PointLookout.esm", 0x80_0000),
    ("Zeta.esm", 0x90_0000),
];
/// Fallout4.esm and the six official DLC masters, in load order; the merge stage flattens them into one plugin.
const FO4_PLUGINS: &[&str] = &[
    "Fallout4.esm",
    "DLCRobot.esm",
    "DLCworkshop01.esm",
    "DLCCoast.esm",
    "DLCworkshop02.esm",
    "DLCworkshop03.esm",
    "DLCNukaWorld.esm",
];
/// Every Starfield master but Starfield.esm, all optional (players own none, some or all), in master-dependency order.
/// Merged only with `RunRequest::starfield_dlc` ([`STARFIELD_ALWAYS_MERGED_PLUGINS`] always); [`present_optional_plugins`]
/// skips absent ones and any whose own master is absent.
const STARFIELD_OPTIONAL_PLUGINS: &[&str] = &[
    "Constellation.esm", // Constellation Edition content
    "OldMars.esm", // Old Mars Creation skins: Cutter preorder + miner spacesuit AVMD/OMOD/COBJ
    "ShatteredSpace.esm", // Shattered Space expansion: SFBGS001* quests, Va'ruun Dazra worldspace
    "SFBGS003.esm", // Trackers Alliance bounties: SFBGS003_MB_* quests, TA HQ (medium master)
    "SFBGS004.esm", // REV-8 rover: BM_RoverA_* drivers + companion vehicle dialogue
    "SFBGS006.esm", // Empty ship habs, pilot seats and outpost furniture pack-ins (medium master)
    "SFBGS007.esm", // Gameplay options: SQ_PEO quests, PEO_GPO_* GPOF settings
    "SFBGS008.esm", // City maps: New Atlantis / Neon / Akila worldspace + cell overrides
    "SFBGS00D.esm", // Free Lanes update: SFFL_* quests, Anchorpoint station
    "SFBGS047.esm", // Moon Jumper vehicle: SFBGS047_MoonJumper BMOD/RACE; masters SFBGS004 + SFBGS00D
    "SFBGS050.esm", // Terran Armada: SFTER_* quests, assault platforms; masters SFBGS00D
    "BlueprintShips-Starfield.esm", // Base-game ship blueprints: BlueprintInterior/Exterior* LCTN/CELL/REFR
    "BlueprintShips-SFBGS050.esm", // Terran Armada ship blueprints; masters SFBGS00D + SFBGS050
];
const SKYRIM_PLUGINS: &[&str] =&["Skyrim.esm", "Update.esm", "Dawnguard.esm", "HearthFires.esm", "Dragonborn.esm"];
/// The four Creations every Skyrim SE 1.6 install gets free, in Skyrim.ccc order; merged when present (a downgraded
/// 1.5.97 install has none). Each masters only the five above.
const SKYRIM_OPTIONAL_PLUGINS: &[&str] =
    &["ccBGSSSE001-Fish.esm", "ccQDRSSE001-SurvivalMode.esl", "ccBGSSSE037-Curios.esl", "ccBGSSSE025-AdvDSGS.esm"];
const SKYRIM_ALL_PLUGINS: &[&str] = &["Skyrim.esm", "Update.esm", "Dawnguard.esm", "HearthFires.esm", "Dragonborn.esm",
    "ccBGSSSE001-Fish.esm", "ccQDRSSE001-SurvivalMode.esl", "ccBGSSSE037-Curios.esl", "ccBGSSSE025-AdvDSGS.esm"];
const OBLIVION_REMASTERED_PLUGINS: &[&str] = &["Oblivion.esm", "DLCShiveringIsles.esp", "DLCSpellTomes.esp", "DLCThievesDen.esp",
    "DLCBattlehornCastle.esp", "DLCFrostcrag.esp", "DLCHorseArmor.esp", "DLCMehrunesRazor.esp",
    "DLCOrrery.esp", "Knights.esp", "DLCVileLair.esp", "AltarESPMain.esp"];

fn profile(game: &str) -> &'static mk_core::game_profiles::GameProfile {
    mk_core::game_profiles::get_profile(game).expect("game profile registered in mk_core")
}

fn build_source_pairs() -> Vec<SourcePair> {
    let (fo76, fnv, fo3, skyrim, fo4, starfield) =
        (profile("fo76"), profile("fnv"), profile("fo3"), profile("skyrimse"), profile("fo4"), profile("starfield"));
    vec![
        SourcePair {
            pair_id: PairId::Fo76Fo4,
            source_game: "fo76",
            source_install_game: "fo76",
            target_game: "fo4",
            source_plugins: &["SeventySix.esm"],
            output_mod_name: "SeventySix",
            source_extracted_env: fo76.env_var_name,
            source_data_env: "FO76_DATA_DIR",
            source_dir_env: "FO76_DIR",
            merge: None,
            engine: fo76.engine,
            optional_source_plugins: &[],
            creature_corpus_policy: None,
            depends_on: None,
        },
        SourcePair {
            pair_id: PairId::FnvFo4,
            source_game: "fnv",
            source_install_game: "fnv",
            target_game: "fo4",
            source_plugins: FNV_PLUGINS,
            output_mod_name: "FNV",
            source_extracted_env: fnv.env_var_name,
            source_data_env: "FONV_DATA_DIR",
            source_dir_env: "FONV_DIR",
            merge: Some(MergeStageSpec {
                output_name: "FNV.esm",
                merged_name: "FalloutNV.esm",
                dlc_id_slots: FNV_DLC_ID_SLOTS,
                variant_swaps: GRA_VARIANT_SWAPS,
            }),
            engine: fnv.engine,
            optional_source_plugins: FNV_OPTIONAL_PLUGINS,
            creature_corpus_policy: Some(CreatureCorpusPolicy {
                policy_id: "all_creatures_v1",
                pair_id: PairId::FnvFo4,
                source_games: &["fnv"],
                source_plugins: FNV_ALL_PLUGINS,
                execution_mode: "strict",
                debug_dir: "debug/creature_corpus",
            }),
            depends_on: None,
        },
        SourcePair {
            pair_id: PairId::Fo3Fo4,
            source_game: "fo3",
            source_install_game: "fo3",
            target_game: "fo4",
            source_plugins: FO3_PLUGINS,
            output_mod_name: "FO3",
            source_extracted_env: fo3.env_var_name,
            source_data_env: "FO3_DATA_DIR",
            source_dir_env: "FO3_DIR",
            merge: Some(MergeStageSpec {
                output_name: "FO3.esm",
                merged_name: "Fallout3.esm",
                dlc_id_slots: FO3_DLC_ID_SLOTS,
                variant_swaps: &[],
            }),
            engine: fo3.engine,
            optional_source_plugins: &[],
            creature_corpus_policy: Some(CreatureCorpusPolicy {
                policy_id: "all_creatures_v1",
                pair_id: PairId::Fo3Fo4,
                source_games: &["fo3"],
                source_plugins: FO3_PLUGINS,
                execution_mode: "strict",
                debug_dir: "debug/creature_corpus",
            }),
            depends_on: Some(PairId::FnvFo4),
        },
        SourcePair {
            pair_id: PairId::SkyrimSeFo4,
            source_game: "skyrimse",
            source_install_game: "skyrimse",
            target_game: "fo4",
            source_plugins: SKYRIM_PLUGINS,
            output_mod_name: "Skyrim",
            source_extracted_env: skyrim.env_var_name,
            source_data_env: "SKYRIMSE_DATA_DIR",
            source_dir_env: "SKYRIMSE_DIR",
            merge: Some(MergeStageSpec {
                output_name: "Skyrim.esm",
                merged_name: "Skyrim.esm",
                dlc_id_slots: &[],
                variant_swaps: &[],
            }),
            engine: skyrim.engine,
            optional_source_plugins: SKYRIM_OPTIONAL_PLUGINS,
            creature_corpus_policy: Some(CreatureCorpusPolicy {
                policy_id: "all_creatures_v1",
                pair_id: PairId::SkyrimSeFo4,
                source_games: &["skyrimse"],
                source_plugins: SKYRIM_ALL_PLUGINS,
                execution_mode: "strict",
                debug_dir: "debug/creature_corpus",
            }),
            depends_on: None,
        },
        SourcePair {
            pair_id: PairId::Fo4Starfield,
            source_game: "fo4",
            source_install_game: "fo4",
            target_game: "starfield",
            source_plugins: FO4_PLUGINS,
            output_mod_name: "Fallout4_SF",
            source_extracted_env: fo4.env_var_name,
            source_data_env: "FO4_DATA_DIR",
            source_dir_env: "FO4_DIR",
            merge: Some(MergeStageSpec {
                output_name: "Fallout4_SF.esm",
                merged_name: "Fallout4_SF.esm",
                dlc_id_slots: &[],
                variant_swaps: &[],
            }),
            engine: fo4.engine,
            optional_source_plugins: &[],
            creature_corpus_policy: None,
            depends_on: None,
        },
        SourcePair {
            pair_id: PairId::StarfieldFo4,
            source_game: "starfield",
            source_install_game: "starfield",
            target_game: "fo4",
            source_plugins: &["Starfield.esm"],
            output_mod_name: "Starfield",
            source_extracted_env: starfield.env_var_name,
            source_data_env: "STARFIELD_DATA_DIR",
            source_dir_env: "STARFIELD_DIR",
            merge: Some(MergeStageSpec {
                output_name: "Starfield.esm",
                merged_name: "Starfield.esm",
                dlc_id_slots: &[],
                variant_swaps: &[],
            }),
            engine: starfield.engine,
            optional_source_plugins: STARFIELD_OPTIONAL_PLUGINS,
            creature_corpus_policy: None,
            depends_on: None,
        },
        SourcePair {
            pair_id: PairId::OblivionRemasteredFo4,
            source_game: "oblivion",
            source_install_game: "oblivionremastered",
            target_game: "fo4",
            source_plugins: OBLIVION_REMASTERED_PLUGINS,
            output_mod_name: "OblivionRemastered",
            source_extracted_env: profile("oblivionremastered").env_var_name,
            source_data_env: "OBLIVION_REMASTERED_DATA_DIR",
            source_dir_env: "OBLIVION_REMASTERED_DIR",
            merge: None,
            engine: profile("oblivionremastered").engine,
            optional_source_plugins: &[],
            creature_corpus_policy: Some(CreatureCorpusPolicy {
                policy_id: "all_creatures_v1", pair_id: PairId::OblivionRemasteredFo4,
                source_games: &["oblivion"], source_plugins: OBLIVION_REMASTERED_PLUGINS,
                execution_mode: "strict", debug_dir: "debug/creature_corpus",
            }),
            depends_on: None,
        },
        SourcePair {
            pair_id: PairId::FolonFo4,
            // FO4 records; London has its own install, so its own install id (no profile: Data/ is the data dir)
            source_game: "fo4",
            source_install_game: "folon",
            target_game: "fo4",
            source_plugins: &["LondonWorldSpace.esm"],
            output_mod_name: "London",
            source_extracted_env: "FOLON_EXTRACTED_DIR",
            source_data_env: "FOLON_DATA_DIR",
            source_dir_env: "FOLON_DIR",
            merge: None,
            engine: fo4.engine,
            optional_source_plugins: &[],
            creature_corpus_policy: None,
            depends_on: None,
        },
    ]
}

pub fn source_pairs() -> &'static [SourcePair] {
    static PAIRS: OnceLock<Vec<SourcePair>> = OnceLock::new();
    PAIRS.get_or_init(build_source_pairs)
}

pub fn get_pair(pair_id: PairId) -> &'static SourcePair {
    source_pairs().iter().find(|pair| pair.pair_id == pair_id).expect("every PairId has a source pair")
}

/// String lookup; an unknown id lists the available pairs.
pub fn get_pair_by_id(pair_id: &str) -> Result<&'static SourcePair, String> {
    pair_id.parse::<PairId>().map(get_pair).map_err(|_| {
        let mut available: Vec<&str> = PairId::ALL.iter().map(|pair| pair.as_str()).collect();
        available.sort_unstable();
        format!("Unknown source pair {pair_id:?}; available pairs: {}", available.join(", "))
    })
}

#[cfg(test)]
mod remaster_tests {
    use super::*;

    #[test]
    fn remaster_install_identity_does_not_replace_legacy_record_schema() {
        let pair = get_pair(PairId::OblivionRemasteredFo4);
        assert_eq!(pair.source_game, "oblivion");
        assert_eq!(pair.source_install_games(), ["oblivionremastered"]);
        assert_eq!(pair.output_mod_name, "OblivionRemastered");
        assert_eq!(pair.output_plugin_name(), "Oblivion.esm");
        assert_eq!(pair.source_plugins.last(), Some(&"AltarESPMain.esp"));
        let policy = creature_corpus_policy_payload(PairId::OblivionRemasteredFo4).unwrap().expect("Oblivion creature Regen policy");
        assert_eq!(policy.source_plugins.len(), pair.source_plugins.len());
        assert_eq!(policy.source_games, ["oblivion"]);
    }

    /// A TES4 header carrying only HEDR and the MAST rows, enough for `read_masters`.
    fn write_plugin(dir: &Path, name: &str, masters: &[&str]) {
        let mut fields = b"HEDR ".to_vec();
        fields.extend_from_slice(&[0; 12]);
        for master in masters {
            let mut value = master.as_bytes().to_vec();
            value.push(0);
            fields.extend_from_slice(b"MAST");
            fields.extend_from_slice(&(value.len() as u16).to_le_bytes());
            fields.extend_from_slice(&value);
        }
        let mut bytes = b"TES4".to_vec();
        bytes.extend_from_slice(&(fields.len() as u32).to_le_bytes());
        bytes.extend_from_slice(&[0; 16]);
        bytes.extend_from_slice(&fields);
        std::fs::write(dir.join(name), bytes).unwrap();
    }

    fn write_starfield_install(dir: &Path, skip: &[&str]) {
        let masters: &[(&str, &[&str])] = &[
            ("Starfield.esm", &[]),
            ("Constellation.esm", &["Starfield.esm"]),
            ("OldMars.esm", &["Starfield.esm"]),
            ("ShatteredSpace.esm", &["starfield.esm"]),
            ("SFBGS003.esm", &["starfield.esm"]),
            ("SFBGS004.esm", &["starfield.esm"]),
            ("SFBGS006.esm", &["Starfield.esm"]),
            ("SFBGS007.esm", &["Starfield.esm"]),
            ("SFBGS008.esm", &["starfield.esm"]),
            ("SFBGS00D.esm", &["starfield.esm"]),
            ("SFBGS047.esm", &["starfield.esm", "sfbgs004.esm", "sfbgs00d.esm"]),
            ("SFBGS050.esm", &["starfield.esm", "sfbgs00d.esm"]),
            ("BlueprintShips-Starfield.esm", &["Starfield.esm"]),
            ("BlueprintShips-SFBGS050.esm", &["Starfield.esm", "sfbgs00d.esm", "SFBGS050.esm"]),
        ];
        for (name, plugin_masters) in masters.iter().filter(|(name, _)| !skip.contains(name)) {
            write_plugin(dir, name, plugin_masters);
        }
    }

    fn names(paths: Vec<PathBuf>) -> Vec<String> {
        paths.iter().map(|path| path.file_name().unwrap().to_string_lossy().into_owned()).collect()
    }

    #[test]
    fn starfield_whitelist_keeps_the_base_master_required_and_every_dlc_optional() {
        let pair = get_pair(PairId::StarfieldFo4);
        assert_eq!(pair.source_plugins, ["Starfield.esm"]);
        assert_eq!(pair.output_plugin_name(), "Starfield.esm");
        assert_eq!(pair.optional_source_plugins.len(), 13);
        for name in ["ShatteredSpace.esm", "Constellation.esm", "SFBGS050.esm", "BlueprintShips-SFBGS050.esm", "SFBGS004.esm"] {
            assert!(pair.optional_source_plugins.contains(&name), "{name}");
        }
    }

    #[test]
    fn starfield_dlc_toggle_on_merges_any_installed_subset_in_master_order() {
        let pair = get_pair(PairId::StarfieldFo4);
        let base_only = tempfile::tempdir().unwrap();
        write_plugin(base_only.path(), "Starfield.esm", &[]);
        assert!(present_optional_plugins(pair, base_only.path(), true).is_empty());

        let one = tempfile::tempdir().unwrap();
        write_plugin(one.path(), "Starfield.esm", &[]);
        write_plugin(one.path(), "SFBGS007.esm", &["Starfield.esm"]);
        assert_eq!(names(present_optional_plugins(pair, one.path(), true)), ["SFBGS007.esm"]);

        let all = tempfile::tempdir().unwrap();
        write_starfield_install(all.path(), &[]);
        assert_eq!(names(present_optional_plugins(pair, all.path(), true)), pair.optional_source_plugins);
    }

    #[test]
    fn starfield_dlc_whose_master_dlc_is_absent_is_skipped() {
        let pair = get_pair(PairId::StarfieldFo4);
        let dir = tempfile::tempdir().unwrap();
        write_starfield_install(dir.path(), &["SFBGS00D.esm", "Constellation.esm"]);
        let present = names(present_optional_plugins(pair, dir.path(), true));
        for skipped in ["SFBGS00D.esm", "SFBGS047.esm", "SFBGS050.esm", "BlueprintShips-SFBGS050.esm", "Constellation.esm"] {
            assert!(!present.iter().any(|name| name == skipped), "{skipped} in {present:?}");
        }
        assert!(present.iter().any(|name| name == "BlueprintShips-Starfield.esm"));
    }

    #[test]
    fn starfield_dlc_toggle_off_merges_only_the_vehicle_plugins_when_installed() {
        let pair = get_pair(PairId::StarfieldFo4);
        let all = tempfile::tempdir().unwrap();
        write_starfield_install(all.path(), &[]);
        assert_eq!(names(present_optional_plugins(pair, all.path(), false)), ["SFBGS004.esm", "SFBGS00D.esm", "SFBGS047.esm"]);
        let without_004 = tempfile::tempdir().unwrap();
        write_starfield_install(without_004.path(), &["SFBGS004.esm"]);
        assert_eq!(names(present_optional_plugins(pair, without_004.path(), false)), ["SFBGS00D.esm"], "the Moon Jumper needs the REV-8's plugin");
    }

    #[test]
    fn fnv_optional_packs_ignore_the_starfield_toggle() {
        let pair = get_pair(PairId::FnvFo4);
        let dir = tempfile::tempdir().unwrap();
        write_plugin(dir.path(), "CaravanPack.esm", &["FalloutNV.esm"]);
        assert_eq!(names(present_optional_plugins(pair, dir.path(), false)), ["CaravanPack.esm"]);
    }

    #[test]
    fn skyrim_free_creations_merge_when_installed() {
        let pair = get_pair(PairId::SkyrimSeFo4);
        let installed = tempfile::tempdir().unwrap();
        for name in pair.optional_source_plugins {
            write_plugin(installed.path(), name, SKYRIM_PLUGINS);
        }
        assert_eq!(names(present_optional_plugins(pair, installed.path(), false)), pair.optional_source_plugins);
        let downgraded = tempfile::tempdir().unwrap();
        assert!(present_optional_plugins(pair, downgraded.path(), false).is_empty());
    }

    #[test]
    fn every_defined_policy_validates_against_the_pair_plugin_list() {
        for pair in source_pairs().iter().filter(|pair| policies_on(pair.pair_id)) {
            assert_eq!(
                creature_corpus_policy_payload(pair.pair_id).map(|policy| policy.is_some()),
                Ok(pair.creature_corpus_policy.is_some())
            );
        }
    }

    #[test]
    fn corpus_policy_that_does_not_match_its_pair_is_an_error_naming_the_pair_and_field() {
        let pair = get_pair(PairId::SkyrimSeFo4);
        let defined = pair.creature_corpus_policy.clone().unwrap();
        let stale_plugins = CreatureCorpusPolicy { source_plugins: SKYRIM_PLUGINS, ..defined.clone() };
        let error = serialize_creature_corpus_policy(PairId::SkyrimSeFo4, &stale_plugins).unwrap_err();
        assert!(error.starts_with("skyrimse:fo4 creature corpus policy") && error.contains("source_plugins"), "{error}");
        assert!(error.contains("ccBGSSSE001-Fish.esm"), "{error}");

        let lenient = CreatureCorpusPolicy { execution_mode: "lenient", ..defined };
        let error = serialize_creature_corpus_policy(PairId::SkyrimSeFo4, &lenient).unwrap_err();
        assert!(error.contains("execution_mode") && !error.contains("source_plugins"), "{error}");
    }

    #[test]
    fn legacy_fallout_pairs_are_independent() {
        let fnv = get_pair_by_id("fnv:fo4").unwrap();
        assert_eq!((fnv.pair_id, fnv.source_game, fnv.output_mod_name), (PairId::FnvFo4, "fnv", "FNV"));
        assert_eq!(fnv.source_plugins, FNV_PLUGINS);
        assert_eq!(fnv.all_source_plugins(), FNV_ALL_PLUGINS);
        let merge = fnv.merge.as_ref().unwrap();
        assert_eq!((merge.merged_name, fnv.output_plugin_name()), ("FalloutNV.esm", "FNV.esm"));
        assert_eq!(merge.dlc_id_slots.len(), 9);
        assert_eq!(merge.dlc_id_slots[0], ("DeadMoney.esm", 0x50_0000));
        assert!(creature_corpus_policy_payload(PairId::FnvFo4).unwrap().is_some());

        let fo3 = get_pair_by_id("fo3:fo4").unwrap();
        assert_eq!((fo3.pair_id, fo3.source_game, fo3.output_mod_name), (PairId::Fo3Fo4, "fo3", "FO3"));
        assert_eq!(fo3.all_source_plugins(), FO3_PLUGINS);
        let merge = fo3.merge.as_ref().unwrap();
        assert_eq!((merge.merged_name, fo3.output_plugin_name()), ("Fallout3.esm", "FO3.esm"));
        assert_eq!(merge.dlc_id_slots, FO3_DLC_ID_SLOTS);
        assert_eq!(merge.dlc_id_slots[4], ("Zeta.esm", 0x90_0000));
        assert!(creature_corpus_policy_payload(PairId::Fo3Fo4).unwrap().is_some());

        assert!(PairId::FnvFo4.is_legacy_fallout() && PairId::Fo3Fo4.is_legacy_fallout());
        assert!(get_pair_by_id(concat!("fnvfo3", ":fo4")).is_err());
    }

    #[test]
    fn fo4_starfield_merges_the_dlc_masters_into_one_output() {
        let pair = get_pair(PairId::Fo4Starfield);
        assert_eq!(pair.source_plugins, FO4_PLUGINS);
        assert_eq!(pair.source_plugins.len(), 7);
        assert_eq!(pair.output_plugin_name(), "Fallout4_SF.esm");
    }
}

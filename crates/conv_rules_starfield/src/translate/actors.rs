//! Starfield actors as FO4 actors. Starfield's actor stack (races, rigs, `.agx` graphs, chargen morphs) has no FO4
//! reader, so actors run on FO4's own.
//!
//! - RACE: every Starfield race maps to the nearest FO4 vanilla race ([`RACES`]), except [`NATIVE_FAMILIES`], which
//!   convert as their own FO4 race on their converted skeleton and behavior project ([`native_race`]) and keep their own
//!   stats, attacks and templates. BPTD follows its race: native races convert theirs, the rest map to their FO4 race's
//!   or drop (they name Starfield skeleton bones).
//! - HDPT: parts of baked faces convert ([`baked_part`]); otherwise hair and beards map to the closest FO4 style, eyes
//!   to FO4 eyes, and the other parts drop.
//! - VTYP: generic and faction-pool voices map to FO4's generic voices ([`voice`]); a named NPC's own voice type (and
//!   announcers, creatures) stays its own record so dialogue conditions on it keep their single speaker.
//! - OTFT: an outfit none of whose items converts maps to a FO4 vanilla outfit by role ([`fallback_outfit`]) so nobody
//!   spawns naked.
//! - NPC_ ([`npc`]): a human gets FO4 head parts, hair colour and skin tone; face morphs and tint groups drop. A human
//!   with a baked Starfield FaceGen ([`FACEGEN_NIFS_REGISTRY`]) keeps its own Starfield parts instead, which
//!   `conversion_native::starfield_facegen` ships as FO4 precalc FaceGen. A creature or robot inherits traits, inventory
//!   and attack data from the FO4 vanilla template of its race ([`TEMPLATES`]).

use std::sync::Arc;

use conv_codecs::obts::{Obts, OmodData, Property};
use conv_codecs::{Codec, Game};
use conv_core::plugin::{Plugin, Rec, Sig};
use conv_rules_fo76::translate::fields::{edit, Entry};
use conv_translate::default::Kind;
use conv_translate::driver::{Cand, Step};
use conv_translate::plan::{fixed_size_for_codec, Def};
use conv_translate::site::{FormKey, SiteKind};
use conv_translate::default::zstring;
use conv_translate::world::{Decision, Outcome, World};
use rustc_hash::{FxHashMap, FxHashSet};

use crate::fo4_starfield::npc::FACEGEN_NIFS_REGISTRY;

const FO4_MASTER: &str = "Fallout4.esm";

pub const RACES: &[(&str, &str)] = &[
    ("HumanRace", "HumanRace"),
    ("HumanCrowdRace", "HumanRace"),
    ("HumanCorpseRace", "HumanRace"),
    // FO4's Contraptions mannequin race: Immobile, wears human armor (ArmorRace HumanRace) and keeps human
    // body part data, so display mannequins stand posed instead of walking around as people.
    ("MannequinRace", MANNEQUIN_RACE),
    ("CCT_DummyRace", "HumanRace"),
    // Ship autopilot actors: invisible pilots, any race that loads.
    ("AutopilotRace", "HumanRace"),
    ("ChildRace", "HumanChildRace"),
    // Robots by body plan: Model A utility walker, Model S slim fighter, Model T heavy, floating MiniBot.
    ("ModelARace", "ProtectronRace"),
    ("ModelSRace", "AssaultronRace"),
    ("ModelTRace", "SentryBotRace"),
    ("MiniBotARace", "EyeBotRace"),
    ("SecurityCameraRace", "TurretBubbleRace"),
    ("BallisticTurretRace", "TurretTripodRace"),
    ("LaserTurretRace", "TurretTripodRace"),
    // Creatures by locomotion (fo4_starfield::creature::Family) and size.
    ("BipedARace", "DeathclawRace"),
    ("TerrormorphRace", "DeathclawRace"),
    ("TerrormorphElderRace", "DeathclawRace"),
    ("QuadrupedARace", "YaoGuaiRace"),
    ("QuadrupedBRace", "RadStagRace"),
    ("QuadrupedCRace", "BrahminRace"),
    ("HopperARace", "MoleratRace"),
    ("HexapodARace", "RadScorpionRace"),
    ("OctopedeARace", "RadScorpionRace"),
    ("MantidARace", "RadScorpionRace"),
    ("SwimmerARace", "MirelurkRace"),
    ("FlyerARace", "StingwingRace"),
    ("MantaARace", "StingwingRace"),
    ("FloaterARace", "BloatflyRace"),
    ("LarvaARace", "RadRoachRace"),
    ("ParasiteARace", "RadRoachRace"),
    ("CritterRace", "RadRoachRace"),
];

const HUMAN_RACES: &[&str] = &["HumanRace", "HumanChildRace"];
/// `DLCworkshop02.esm` (Contraptions) armor rack race.
const MANNEQUIN_RACE: &str = "DLC05ArmorRackRace";

/// Starfield actor folders (`meshes\actors\<folder>`) whose races convert as their own FO4 race, on
/// the skeleton, ragdoll, clips and behavior project `conversion_native::starfield_creatures` writes,
/// with the FO4 race whose engine-structural subrecords they reuse.
/// shortcut: DATA, BOD2, keywords, movement types, biped slots, sounds, unarmed weapon and phonemes
/// come from that FO4 race (Starfield `DAT2` has no FO4 layout); upgrade by relaying `DAT2`.
pub const NATIVE_FAMILIES: &[(&str, &str)] = &[
    ("terrormorph", "DeathclawRace"),
    ("quadrupeda", "YaoGuaiRace"),
    ("modela", "ProtectronRace"),
    ("bipeda", "DeathclawRace"),
    ("quadrupedb", "RadStagRace"),
    ("quadrupedc", "BrahminRace"),
    ("hoppera", "MoleratRace"),
    ("hexapoda", "RadScorpionRace"),
    ("octopedea", "RadScorpionRace"),
    ("mantida", "RadScorpionRace"),
    ("swimmera", "MirelurkRace"),
    ("flyera", "StingwingRace"),
    ("mantaa", "StingwingRace"),
    ("floatera", "BloatflyRace"),
    ("larvaa", "RadRoachRace"),
    ("parasitea", "RadRoachRace"),
    ("critter", "RadRoachRace"),
    ("models", "AssaultronRace"),
    ("modelt", "SentryBotRace"),
    ("minibota", "EyeBotRace"),
    ("ballisticturret", "TurretTripodRace"),
    ("laserturret", "TurretTripodRace"),
    ("securitycamera", "TurretBubbleRace"),
];

/// FO4 behavior event for a Starfield attack event: FO4 graphs expect a lowercase first letter
/// (`MeleeAttack_Bite01` -> `meleeAttack_Bite01`).
pub fn fo4_attack_event(starfield: &str) -> String {
    let mut chars = starfield.chars();
    chars.next().map(|first| first.to_ascii_lowercase().to_string() + chars.as_str()).unwrap_or_default()
}

/// FO4 folder name for a Starfield actor folder: `terrormorph` -> `B21_SFTerrormorph`.
pub fn fo4_folder(actor_dir: &str) -> String {
    let mut chars = actor_dir.chars();
    format!("B21_SF{}", chars.next().map(|c| c.to_ascii_uppercase().to_string() + chars.as_str()).unwrap_or_default())
}

/// Decision a native race leaves for the asset plan: `{"actor_dir", "attack_events"}` (Starfield `ATKE`s).
pub const NATIVE_CREATURE: &str = "starfield_native_creature";

/// Ranged attack clips (stems under `animations\`) per native family. FO4 races list no ranged attack
/// events, so each becomes its own projectile attack ([`fo4_ranged_event`]) in the RACE and the graph.
pub const RANGED_ATTACKS: &[(&str, &[&str])] = &[
    ("terrormorph", &["firesingle_mouth1", "firesingle_tail"]),
    ("quadrupeda", &["firesingle_mouth1", "firesingle_mouth2", "firesingle_tail"]),
    ("modela", &["fireauto", "firesingle"]),
    ("bipeda", &["firesingle_mouth1", "firesingle_mouth2", "firesingle_tail"]),
    ("quadrupedb", &["firesingle_mouth1", "firesingle_mouth2", "firesingle_tail"]),
    ("quadrupedc", &["firesingle_mouth1", "firesingle_mouth2", "firesingle_tail"]),
    ("hoppera", &["firesingle_mouth1", "firesingle_mouth2", "firesingle_tail"]),
    ("hexapoda", &["firesingle_mouth1", "firesingle_mouth2", "firesingle_tail"]),
    ("octopedea", &["firesingle_mouth1", "firesingle_mouth2", "firesingle_tail"]),
    ("mantida", &["firesingle_mouth1", "firesingle_mouth2", "firesingle_tail"]),
    ("swimmera", &["firesingle", "firesingle_mouth1"]),
    ("mantaa", &["firesingle_mouth1"]),
    ("floatera", &["firesingle"]),
    ("critter", &["firesingle"]),
    ("models", &["fireauto", "firesingle"]),
    ("minibota", &["firesingle_mouth1"]),
    ("ballisticturret", &["fireauto", "firesingle"]),
    ("laserturret", &["fireauto", "firesingle"]),
    ("securitycamera", &["fireauto", "firesingle"]),
];

pub fn ranged_clips(actor_dir: &str) -> &'static [&'static str] {
    RANGED_ATTACKS.iter().find(|(dir, _)| dir.eq_ignore_ascii_case(actor_dir)).map_or(&[], |(_, clips)| clips)
}

/// FO4 graph event of a family's `ordinal`th (1-based) ranged attack.
pub fn fo4_ranged_event(actor_dir: &str, ordinal: usize) -> String {
    format!("projectile_{}_{ordinal:02}", actor_dir.to_ascii_lowercase())
}

use super::seed::LIMB_CONDITIONS;
/// FO4 RACE subrecords of the template's subgraph table; a native race writes its own.
const SUBGRAPH_SIGS: &[&Sig] = &[b"SAKD", b"STKD", b"SGNM", b"SAPT", b"SRAF", b"SRAC"];

/// FO4 non-human race → the vanilla NPC_ its root actors take traits, inventory and attack data from.
pub const TEMPLATES: &[(&str, &str)] = &[
    ("ProtectronRace", "EncProtectron01Template"),
    ("AssaultronRace", "EncAssaultron01Template"),
    ("SentryBotRace", "EncSentryBot01Template"),
    ("EyeBotRace", "EncEyeBotMM"),
    ("TurretBubbleRace", "EncTurretBubbleLaserTemplate"),
    ("TurretTripodRace", "EncTurretTripod01Template"),
    ("DeathclawRace", "EncDeathclaw01Template"),
    ("YaoGuaiRace", "EncYaoGuai01Template"),
    ("RadStagRace", "EncRadstag00Template"),
    ("BrahminRace", "EncBrahminTemplate"),
    ("MoleratRace", "EncMolerat01Template"),
    ("RadScorpionRace", "EncRadscorpion01Template"),
    ("MirelurkRace", "EncMirelurk01Template"),
    ("StingwingRace", "EncStingwing01Template"),
    ("BloatflyRace", "EncBloatfly01Template"),
    ("RadRoachRace", "EncRadRoachNOSCALE"),
];

/// ACBS template flags a creature root takes from its FO4 template: Traits, Inventory, Attack Data.
const CREATURE_TEMPLATE_FLAGS: u16 = 1 | 1 << 8 | 1 << 11;
/// ACBS template flags FO4 defines; Starfield uses bits 13 and 14 as well.
const FO4_TEMPLATE_FLAGS: u16 = 0x1FFF;
/// ACBS flag "Is CharGen Face Preset": a Starfield preset must not join FO4's chargen list.
const CHARGEN_PRESET: u8 = 1 << 2;

/// Starfield face data with no FO4 reading: face tint/morph groups, morph regions, sliders, colours.
const FACE_SIGS: &[&Sig] = &[
    b"MNAM", b"TNAM", b"QNAM", b"VNAM", b"NNAM", b"INTV", b"FMRI", b"FMRS", b"FMRG", b"FMSI", b"BMPN", b"BMPV", b"STON", b"HCOL", b"BCOL", b"ECOL", b"JCOL",
    b"MSDK", b"MSDV", b"TETI", b"TEND", b"HCLF",
];

/// FO4 hair (male, female) for a Starfield hair style keyword, first match wins.
const HAIR: &[(&[&str], &str, &str)] = &[
    (&["mohawk"], "HairMale17", "HairFemale20"),
    (&["buzz", "high_and_tight"], "HairMale20", "HairFemale19"),
    (&["oldguy"], "HairMale18", "HairFemale12"),
    (&["receded", "receding", "wizard"], "HairMale08", "HairFemale03"),
    (&["business", "hairspray"], "HairMale14", "HairFemale02"),
    (&["dreadlocks", "cornrows", "braids"], "HairMale26", "HairFemale30"),
    (&["ponytail"], "HairMale26", "HairFemale06"),
    (&["bun", "updo"], "HairMale16", "HairFemale01"),
    (&["finger_waves", "hollywood", "whitney"], "HairMale05", "HairFemale07"),
    (&["afro", "curls", "coily", "natural"], "HairMale24", "HairFemale28"),
    (&["bob"], "HairMale24", "HairFemale16"),
    (&["mullet", "shaggy", "unkempt", "messy"], "HairMale06", "HairFemale04"),
    (&["spiked", "fade", "flat_top", "undercut"], "HairMale42", "HairFemale25"),
    (&["cropped", "short"], "HairMale37", "HairFemale25"),
];
const HAIR_DEFAULT: (&str, &str) = ("HairMale01", "HairFemale03");

/// FO4 beard for a Starfield beard keyword, first match wins.
const BEARD: &[(&[&str], &str)] = &[
    (&["stubble_light", "cleanthin"], "Beard01"),
    (&["stubble"], "Beard04"),
    (&["goatee", "chinfade"], "BigBeard03"),
    (&["wolfchops"], "BigBeard07"),
    (&["chincurtain"], "BigBeard21"),
    (&["wildman", "rugged"], "BigBeard06"),
    (&["classic", "pirate"], "BigBeard05"),
    (&["patchy"], "Beard10"),
    (&["moustache", "stache"], "Beard09"),
];
const BEARD_DEFAULT: &str = "BigBeard09";

const HAIR_COLOURS: &[(&str, &str)] = &[
    ("Black", "HairColor11WarmBlack"),
    ("Jet", "HairColor13JetBlack"),
    ("Brown", "HairColor21Brown"),
    ("BlackBrown", "HairColor18DeepBrown"),
    ("DirtyBlonde", "HairColor19DirtyBlond"),
    ("Blonde", "HairColor16Blond"),
    ("Platinum", "HairColor17PlatinumBlond"),
    ("Amber", "HairColor03GoldenBlond"),
    ("Yellow", "HairColor16Blond"),
    ("Copper", "HairColor06Red"),
    ("Auburn", "HairColor22Auburn"),
    ("Ruby", "HairColor15DeepRed"),
    ("SaltAndBrown", "HairColor05Graying"),
    ("SaltAndPepper", "HairColor09Gray"),
    ("Grey", "HairColor09Gray"),
    ("White", "HairColor07White"),
    ("Violet", "HairColor23_DLC04Purple"),
    ("AquaPurple", "HairColor23_DLC04Purple"),
    ("Blue", "HairColor24_DLC04Blue"),
    ("Teal", "HairColor25_DLC04BlueGreen"),
    ("TealBlonde", "HairColor25_DLC04BlueGreen"),
    ("Fuchsia", "HairColor32_DLC04Pink"),
];

/// Starfield `ECOL` → FO4 eye colour word (`{Male,Female}EyesHuman[Child]<word>`).
const EYE_COLOURS: &[(&str, &str)] = &[
    ("Brown", "Brown"),
    ("BrownDark", "Brown"),
    ("Hazel", "Hazel"),
    ("Iron", "DarkGrey"),
    ("Grey", "LightGrey"),
    ("Green", "Green"),
    ("Blue", "Blue"),
    ("Red", "Amber"),
    ("RedDevil", "Amber"),
    ("Copper", "Amber"),
    ("Sulfur", "Amber"),
];

/// FO4 outfit by Starfield outfit EditorID keyword, first match wins.
const OUTFITS: &[(&[&str], &str)] = &[
    (&["child", "kid"], "ChildOutfitStripedShirtAndJeans"),
    (&["underwear"], "ResidentLongJohns"),
    (&["police", "security", "guard", "ranger", "vanguard", "marine", "sysdef", "military", "soldier"], "DmndSecurityOutfit"),
    (&["crimsonfleet", "pirate", "spacer", "ecliptic", "zealot", "redmile", "outlaw"], "Outfit_Raider"),
    (&["spacesuit", "bountyhunter", "merc", "thefirst", "starborn"], "Outfit_Gunner"),
    (&["scien", "lab", "medic", "doctor"], "Scientist"),
    (&["business", "suit", "executive", "manager", "formal"], "ResidentThreePieceSuit"),
    (&["overalls", "mechanic", "worker", "utility", "miner", "welding", "jumpsuit"], "ResidentRedRocketJumpsuit"),
];
const OUTFIT_DEFAULT: &str = "ResidentTShirtAndJeans";

/// FO4 vanilla records by (signature, lowercased EditorID), FO4 race body part data, and the Starfield
/// head parts' EditorIDs. `Fallout4.esm` wins an EditorID its DLCs also use.
pub struct Tables {
    fo4: Option<u16>,
    by_edid: FxHashMap<(Sig, String), FormKey>,
    race_bptd: FxHashMap<FormKey, FormKey>,
    race_names: FxHashMap<u32, String>,
    sf_parts: FxHashMap<u32, String>,
    /// Starfield RACE local of a [`NATIVE_FAMILIES`] race → (actor folder, FO4 template race local).
    native: FxHashMap<u32, (&'static str, u32)>,
    native_bptd: FxHashMap<u32, &'static str>,
    native_skins: FxHashSet<u32>,
    baked: FxHashSet<u32>,
    /// Starfield HDPT local → its `MRPH` performance morph folder, for the parts baked NPCs use (their
    /// `PNAM` and, recursively, extra parts): these convert as FO4 head parts ([`baked_part`]).
    baked_parts: FxHashMap<u32, Option<String>>,
}

fn master_key(world: &World, master: &Plugin, raw: u32) -> Option<FormKey> {
    let name = master.masters.get((raw >> 24) as usize).unwrap_or(&master.name);
    Some(FormKey { plugin: world.names.get(name)?, local: raw & 0xFF_FFFF })
}

/// The `meshes\actors\<folder>` of a Starfield race's skeleton (`ANAM`), lowercased.
fn actor_folder(rec: &Rec) -> Option<String> {
    let path = String::from_utf8_lossy(rec.first(b"ANAM")?.split(|&b| b == 0).next()?).to_ascii_lowercase();
    let mut parts = path.split(['\\', '/']);
    (parts.next()? == "actors").then(|| parts.next().map(str::to_string))?
}

fn edid(rec: &Rec) -> Option<String> {
    let d = rec.first(b"EDID")?;
    Some(String::from_utf8_lossy(d.split(|&b| b == 0).next().unwrap_or(&[])).into_owned())
}

fn u32_at(d: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(d.get(at..at + 4)?.try_into().ok()?))
}

fn own_records<'p>(plugin: &'p Plugin, sig: &'p Sig) -> impl Iterator<Item = (u32, Rec)> + 'p {
    let own = plugin.own_index();
    plugin.form_ids(sig).iter().filter(move |raw| *raw >> 24 == own).filter_map(move |raw| Some((raw & 0xFF_FFFF, plugin.read(*raw)?)))
}

impl Tables {
    pub fn new(world: &World) -> Self {
        let mut t = Tables {
            fo4: world.names.get(FO4_MASTER),
            by_edid: FxHashMap::default(),
            race_bptd: FxHashMap::default(),
            race_names: FxHashMap::default(),
            sf_parts: FxHashMap::default(),
            native: FxHashMap::default(),
            native_bptd: FxHashMap::default(),
            native_skins: FxHashSet::default(),
            baked: world.registries.try_get::<u32>(FACEGEN_NIFS_REGISTRY).unwrap_or_default().iter().copied().collect(),
            baked_parts: FxHashMap::default(),
        };
        let is_fo4 = |m: &&Arc<Plugin>| m.name.eq_ignore_ascii_case(FO4_MASTER);
        for master in world.masters.iter().filter(is_fo4).chain(world.masters.iter().filter(|m| !is_fo4(m))) {
            let Some(plugin) = world.names.get(&master.name) else { continue };
            for sig in [b"RACE", b"HDPT", b"CLFM", b"VTYP", b"OTFT", b"NPC_", b"FLST"] {
                for (local, rec) in own_records(master, sig) {
                    let Some(e) = edid(&rec).map(|e| e.to_ascii_lowercase()) else { continue };
                    let key = FormKey { plugin, local };
                    if sig == b"RACE" {
                        if let Some(g) = rec.first(b"GNAM").and_then(|d| u32_at(d, 0)).and_then(|raw| master_key(world, master, raw)) {
                            t.race_bptd.insert(key, g);
                        }
                        if Some(plugin) == t.fo4 {
                            t.race_names.insert(local, e.clone());
                        }
                    }
                    t.by_edid.entry((*sig, e)).or_insert(key);
                }
            }
        }
        let own = world.source.own_index();
        let mut part_links: FxHashMap<u32, (Vec<u32>, Option<u32>)> = FxHashMap::default();
        for (local, rec) in own_records(&world.source, b"HDPT") {
            t.sf_parts.insert(local, edid(&rec).unwrap_or_default().to_ascii_lowercase());
            let extras = rec.subs.iter().filter(|s| s.sig == *b"HNAM").filter_map(|s| u32_at(&s.data, 0)).filter(|raw| raw >> 24 == own).map(|raw| raw & 0xFF_FFFF).collect();
            part_links.insert(local, (extras, rec.first(b"MNAM").and_then(|d| u32_at(d, 0))));
        }
        if !t.baked.is_empty() {
            let mut stack: Vec<u32> = Vec::new();
            for (local, rec) in own_records(&world.source, b"NPC_") {
                if t.baked.contains(&local) {
                    stack.extend(rec.subs.iter().filter(|s| s.sig == *b"PNAM").filter_map(|s| u32_at(&s.data, 0)).filter(|raw| raw >> 24 == own).map(|raw| raw & 0xFF_FFFF));
                }
            }
            while let Some(part) = stack.pop() {
                let Some((extras, morph)) = part_links.get(&part) else { continue };
                if t.baked_parts.contains_key(&part) || t.sf_parts.get(&part).is_some_and(|e| NOT_BAKED_HEADS.iter().any(|n| e.contains(n))) {
                    continue;
                }
                let folder = morph.and_then(|m| world.source.read(m)).and_then(|m| m.first(b"TMPP").map(|d| String::from_utf8_lossy(d.split(|&b| b == 0).next().unwrap_or(&[])).into_owned()));
                t.baked_parts.insert(part, folder.filter(|f| !f.is_empty()));
                stack.extend(extras);
            }
        }
        for (local, rec) in own_records(&world.source, b"RACE") {
            let Some(folder) = actor_folder(&rec) else { continue };
            let Some((family, template)) = NATIVE_FAMILIES.iter().find(|(f, _)| *f == folder) else { continue };
            let Some(template) = t.fo4(b"RACE", template) else { continue };
            t.native.insert(local, (family, template.local));
            if let Some(g) = rec.first(b"GNAM").and_then(|d| u32_at(d, 0)) {
                t.native_bptd.insert(g & 0xFF_FFFF, family);
            }
            // The skin (WNAM) and its addons pass the skip fence even when a run fences ARMO/ARMA.
            let own = world.source.own_index();
            let Some(skin) = rec.first(b"WNAM").and_then(|d| u32_at(d, 0)).filter(|raw| raw >> 24 == own) else { continue };
            t.native_skins.insert(skin & 0xFF_FFFF);
            let Some(armor) = world.source.read(skin) else { continue };
            t.native_skins.extend(armor.subs.iter().filter(|s| s.sig == *b"MODL").filter_map(|s| u32_at(&s.data, 0)).filter(|raw| raw >> 24 == own).map(|raw| raw & 0xFF_FFFF));
        }
        t
    }

    pub fn fo4(&self, sig: &Sig, editor_id: &str) -> Option<FormKey> {
        self.by_edid.get(&(*sig, editor_id.to_ascii_lowercase())).copied()
    }
}

/// Decision kind: a Starfield NPC_ whose baked FaceGen `conversion_native::starfield_facegen` converts
/// (JSON `{source_local, target_plugin, target_local}`).
pub const FACEGEN_FACE: &str = "starfield_facegen_face";
/// Decision kind: a head part of baked faces (JSON `{edid, tri, morphs, face}`): its FaceGen shape name,
/// the expression tri its `NAM1` names, its performance morph folder, whether it is the face.
pub const FACEGEN_PART: &str = "starfield_facegen_part";
const NOT_BAKED_HEADS: &[&str] = &["mannequin", "corpse", "frozen"];

/// FO4 `PNAM` head part type for a Starfield one: Misc 0, Face 1, Eyes 2, Hair 3, Facial Hair 4, Scar 5,
/// Eyebrows 6, Meatcaps 7, Teeth 8, Head Rear 9. Starfield's left eye, jewelry, extra hair, lashes
/// and creature parts have no FO4 type and become Misc.
pub fn fo4_part_type(starfield: u32) -> u32 {
    match starfield {
        1..=6 => starfield,
        8 => 7,
        9 => 8,
        10 => 9,
        _ => 0,
    }
}

/// The expression tri a converted head part names, Meshes-relative (FO4's `Actors\Character\FaceParts`).
pub fn part_tri(plugin: &str, editor_id: &str) -> String {
    format!(r"Actors\Character\FaceParts\{plugin}\Anim\{editor_id}.tri")
}

/// FO4 hair EditorID for a Starfield hair head part EditorID (lowercase); `None` for no hair.
pub fn hair(sf: &str, female: bool, child: bool) -> Option<&'static str> {
    if sf.ends_with("_none") {
        return (child && !female).then_some("BoyHairNone");
    }
    if child {
        return Some(if female { "GirlHair01" } else { "BoyHair01" });
    }
    let (m, f) = HAIR.iter().find(|(keys, _, _)| keys.iter().any(|k| sf.contains(k))).map_or(HAIR_DEFAULT, |(_, m, f)| (*m, *f));
    Some(if female { f } else { m })
}

pub fn beard(sf: &str) -> &'static str {
    BEARD.iter().find(|(keys, _)| keys.iter().any(|k| sf.contains(k))).map_or(BEARD_DEFAULT, |(_, b)| b)
}

/// FO4 eyes EditorID for a Starfield `ECOL`; brown when the colour is unknown.
pub fn eyes(ecol: &str, female: bool, child: bool) -> String {
    let colour = EYE_COLOURS.iter().find(|(s, _)| s.eq_ignore_ascii_case(ecol)).map_or("Brown", |(_, c)| c);
    format!("{}EyesHuman{}{colour}", if female { "Female" } else { "Male" }, if child { "Child" } else { "" })
}

/// FO4 `QNAM` texture lighting (RGBA f32) for a Starfield `STON` skin tone (0 lightest .. 8 darkest).
pub fn skin_tone(ston: u8) -> Vec<u8> {
    let t = f32::from(ston.min(8)) / 8.0;
    let light = [1.0f32, 0.87, 0.80];
    let dark = [0.42f32, 0.30, 0.25];
    let mut out: Vec<u8> = (0..3).flat_map(|i| (light[i] + (dark[i] - light[i]) * t).to_le_bytes()).collect();
    out.extend(1.0f32.to_le_bytes());
    out
}

/// FO4 generic voice type for a Starfield voice type EditorID, or `None` to keep it as its own record
/// (a named NPC's voice, announcers, creatures, unique robots).
pub fn voice(sf: &str) -> Option<&'static str> {
    let e = sf.to_ascii_lowercase();
    match e.as_str() {
        "robotmodelageneric" => return Some("RobotProtectron"),
        "robotmodelsgeneric" => return Some("RobotAssaultron"),
        "robotminibota" => return Some("RobotEyebot"),
        _ => {}
    }
    const OWN: &[&str] = &["npc", "announcer", "staryard", "eaw_", "template", "videoactor", "soundeffects", "robot", "nonbinary", "_cut_"];
    // Creature voices are `Cr<Name>` / `CR_<Name>` (not `CrimsonFleet...`).
    let creature = sf.starts_with("CR_") || (sf.starts_with("Cr") && sf.chars().nth(2).is_some_and(|c| c.is_ascii_uppercase()));
    if creature || e.starts_with('_') || e.starts_with("cf_") || OWN.iter().any(|k| e.contains(k)) {
        return None;
    }
    let female = e.contains("female");
    if !female && !e.contains("male") {
        return None;
    }
    let child = e.contains("child");
    let old = !child && e.contains("old");
    let rough = ["rough", "crimsonfleet", "spacer", "zealot", "ecliptic"].iter().any(|k| e.contains(k));
    Some(match (female, child, old, rough) {
        (false, true, _, _) => "MaleChild",
        (true, true, _, _) => "FemaleChild",
        (false, _, true, _) => "MaleOld",
        (true, _, true, _) => "FemaleOld",
        (false, _, _, true) => "MaleRough",
        (true, _, _, true) => "FemaleRough",
        (false, ..) => "MaleEvenToned",
        (true, ..) => "FemaleEvenToned",
    })
}

pub fn fallback_outfit(sf: &str) -> &'static str {
    let e = sf.to_ascii_lowercase();
    OUTFITS.iter().find(|(keys, _)| keys.iter().any(|k| e.contains(k))).map_or(OUTFIT_DEFAULT, |(_, o)| o)
}

/// Whether a Starfield outfit item (or a leveled list's entries, recursively) converts.
fn item_converts(source: &Plugin, raw: u32, excluded: &FxHashSet<Sig>, seen: &mut FxHashSet<u32>) -> bool {
    if !seen.insert(raw) {
        return false;
    }
    let Some(rec) = source.read(raw) else { return false };
    match &rec.sig {
        b"LVLI" => rec.subs.iter().filter(|s| s.sig == *b"LVLO").filter_map(|s| u32_at(&s.data, 4)).any(|r| item_converts(source, r, excluded, seen)),
        sig => !excluded.contains(sig),
    }
}

pub fn seed_mappings(world: &World) -> Vec<(FormKey, FormKey)> {
    seed_with(world, &Tables::new(world))
}

fn seed_with(world: &World, t: &Tables) -> Vec<(FormKey, FormKey)> {
    let source = &world.source;
    let own = source.own_index() << 24;
    let mut out: Vec<(FormKey, FormKey)> = Vec::new();
    let mut push = |local: u32, target: Option<FormKey>| {
        if let (Some(key), Some(target)) = (world.source_key(own | local), target) {
            out.push((key, target));
        }
    };
    let mut bptd: FxHashMap<u32, FormKey> = FxHashMap::default();
    for (local, rec) in own_records(source, b"RACE") {
        if t.native.contains_key(&local) {
            continue;
        }
        let Some(e) = edid(&rec) else { continue };
        let Some(target) = RACES.iter().find(|(sf, _)| sf.eq_ignore_ascii_case(&e)).and_then(|(_, fo4)| t.fo4(b"RACE", fo4)) else { continue };
        push(local, Some(target));
        if let (Some(g), Some(fo4_g)) = (rec.first(b"GNAM").and_then(|d| u32_at(d, 0)), t.race_bptd.get(&target)) {
            bptd.entry(g & 0xFF_FFFF).or_insert(*fo4_g);
        }
    }
    for (local, target) in bptd {
        push(local, Some(target));
    }
    for (local, e) in &t.sf_parts {
        if t.baked_parts.contains_key(local) {
            continue;
        }
        let (female, child) = (e.contains("_female_"), e.contains("_child_"));
        let target = if e.contains("_hair_") {
            hair(e, female, child).and_then(|h| t.fo4(b"HDPT", h))
        } else if e.contains("_beard_") {
            t.fo4(b"HDPT", beard(e))
        } else if e.ends_with("_lefteye") {
            t.fo4(b"HDPT", &eyes("Brown", female, child))
        } else {
            None
        };
        push(*local, target);
    }
    for (local, rec) in own_records(source, b"VTYP") {
        push(local, edid(&rec).and_then(|e| voice(&e)).and_then(|v| t.fo4(b"VTYP", v)));
    }
    let excluded: FxHashSet<Sig> = super::EXCLUDED_SIGNATURES.iter().filter_map(|(s, _)| s.as_bytes().try_into().ok()).collect();
    for (local, rec) in own_records(source, b"OTFT") {
        let items = rec.first(b"INAM").unwrap_or(&[]).chunks_exact(4).map(|c| u32::from_le_bytes(c.try_into().unwrap()));
        let mut seen = FxHashSet::default();
        if items.collect::<Vec<_>>().into_iter().any(|raw| item_converts(source, raw, &excluded, &mut seen)) {
            continue;
        }
        push(local, edid(&rec).and_then(|e| t.fo4(b"OTFT", fallback_outfit(&e))));
    }
    out
}

/// The `pre` step: Starfield RACE/BPTD/HDPT records without a FO4 mapping drop, NPC_s become FO4 actors.
pub fn step(world: &World) -> Step {
    let t = Arc::new(Tables::new(world));
    Box::new(move |world, c| match &c.rec.sig {
        b"RACE" if t.native.contains_key(&c.source.local) && is_source_own(world, c) => native_race(&t, world, c),
        b"BPTD" if t.native_bptd.contains_key(&c.source.local) && is_source_own(world, c) => native_body_parts(&t, world, c),
        b"ARMO" | b"ARMA" if t.native_skins.contains(&c.source.local) && is_source_own(world, c) => {
            c.ignore_skip = true;
            Outcome::KEEP
        }
        b"HDPT" if t.baked_parts.contains_key(&c.source.local) && is_source_own(world, c) => baked_part(&t, world, c),
        b"RACE" | b"BPTD" | b"HDPT" if !world.mapper.contains_key(&c.source) => Outcome::drop(
            "starfield_actor_part_unmapped",
            format!("{} {:06X} has no FO4 counterpart (FO4 actors use FO4 races, body parts and head parts)", String::from_utf8_lossy(&c.rec.sig), c.source.local),
        ),
        b"NPC_" => npc(&t, world, c),
        _ => Outcome::KEEP,
    })
}

fn is_source_own(world: &World, c: &Cand) -> bool {
    world.names.get(&world.source.name) == Some(c.source.plugin)
}

fn source_record(world: &World, c: &Cand) -> Option<Rec> {
    world.source.read(world.source.own_index() << 24 | c.source.local)
}

fn fo4_record(world: &World, local: u32) -> Option<Rec> {
    world.masters.iter().find(|m| m.name.eq_ignore_ascii_case(FO4_MASTER))?.read(local)
}

/// Byte offsets of the FormIDs in a target subrecord of `len` bytes, from its FO4 codec.
pub(crate) fn fk_offsets(def: &Def, len: usize) -> Vec<usize> {
    let codec = def.codec().unwrap_or_default();
    match codec {
        "formid" => vec![0],
        "formid_array" => (0..len / 4).map(|i| i * 4).collect(),
        _ => match codec.strip_prefix("array_struct:") {
            Some(body) => {
                let row = Def { codec: Some(format!("struct:{body}")), ..def.clone() };
                match (row.fk_offsets(), fixed_size_for_codec(&format!("struct:{body}"))) {
                    (Some(offsets), Some(width)) if width > 0 => (0..len / width).flat_map(|r| offsets.iter().map(move |o| r * width + o)).collect(),
                    _ => Vec::new(),
                }
            }
            None => def.fk_offsets().unwrap_or_default(),
        },
    }
}

/// A FO4 master subrecord written as is, its FormIDs as sites into `Fallout4.esm`.
fn fo4_entry(world: &World, fo4: u16, rec: &Sig, sub: &conv_core::plugin::Sub) -> Entry {
    let def = world.target_defs.rec(rec).and_then(|r| r.first(&sub.sig).map(|i| r.def(i)));
    let sites = def
        .map(|d| fk_offsets(d, sub.data.len()))
        .unwrap_or_default()
        .into_iter()
        .filter_map(|off| u32_at(&sub.data, off).filter(|raw| *raw != 0).map(|raw| (off as u32, SiteKind::FormRef(FormKey { plugin: fo4, local: raw & 0xFF_FFFF }))))
        .collect();
    Entry { sig: sub.sig, data: sub.data.clone(), kind: Kind::Fitted, sites }
}

/// A source subrecord of FormIDs (one or an array) as source-key sites.
fn source_fks(world: &World, sig: &Sig, data: &[u8]) -> Entry {
    let sites = data.chunks_exact(4).enumerate().filter_map(|(i, c)| world.source_key(u32::from_le_bytes(c.try_into().unwrap())).map(|k| ((i * 4) as u32, SiteKind::FormRef(k)))).collect();
    Entry { sig: *sig, data: data.to_vec(), kind: Kind::Fitted, sites }
}

/// A [`NATIVE_FAMILIES`] RACE: the FO4 template race's subrecords with the Starfield race's name, spells, skin,
/// properties, voices, attacks and body part data, and the converted skeleton, behavior project and subgraph.
fn native_race(t: &Tables, world: &World, c: &mut Cand) -> Outcome {
    let (family, template) = t.native[&c.source.local];
    let (Some(source), Some(template), Some(fo4)) = (source_record(world, c), fo4_record(world, template), t.fo4) else {
        return Outcome::drop("starfield_native_race_unresolved", format!("RACE {:06X}: its FO4 template race is not loaded", c.source.local));
    };
    let folder = fo4_folder(family);
    let root = format!("Actors\\{folder}");
    let src = |sig: &Sig| {
        let sig = *sig;
        source.subs.iter().filter(move |s| s.sig == sig)
    };
    let fo4_sraf_weapon_3rd = [1u8, 0, 0, 0];
    let ranged = !ranged_clips(family).is_empty();
    let nodes = slot_nodes(world, &source);
    edit(c, |e| {
        let mut text: Vec<Entry> = e.iter().filter(|x| x.is(b"FULL") || x.is(b"DESC")).cloned().collect();
        let prps = e.iter().find(|x| x.is(b"PRPS")).cloned();
        let mut out: Vec<Entry> = e.iter().filter(|x| x.is(b"EDID")).cloned().collect();
        let (mut attacks_done, mut subgraph_done, mut behavior, mut skip_modt, mut skip_znam) = (false, false, false, false, false);
        for sub in &template.subs {
            if !text.is_empty() && !matches!(&sub.sig, b"EDID" | b"STCP") {
                out.append(&mut text);
            }
            if (skip_modt && sub.sig == *b"MODT") || (skip_znam && sub.sig == *b"ZNAM") {
                continue;
            }
            (skip_modt, skip_znam) = (false, false);
            match &sub.sig {
                // Natural ranged attacks are guns (`CreatureRangedAttack_*` rebuild on a FO4 rifle): a race
                // without the Gun type never arms them.
                b"VNAM" if ranged => {
                    let mut flags = fo4_entry(world, fo4, b"RACE", sub);
                    if let Some(byte) = flags.data.get_mut(1) {
                        *byte |= GUN_TYPE_BIT;
                    }
                    out.push(flags);
                }
                // A hand slot attaches at the Starfield race's own node for it: the skeleton has no `Weapon` bone.
                b"QNAM" => {
                    out.push(fo4_entry(world, fo4, b"RACE", sub));
                    if let Some(node) = u32_at(&sub.data, 0).and_then(|slot| hand_node(&nodes, slot & 0xFF_FFFF)) {
                        out.push(Entry::str(b"ZNAM", node));
                        skip_znam = true;
                    }
                }
                b"EDID" | b"FULL" | b"DESC" | b"SPLO" => {}
                b"SPCT" => {
                    let spells: Vec<Entry> = src(b"SPLO").map(|s| source_fks(world, b"SPLO", &s.data)).collect();
                    if !spells.is_empty() {
                        out.push(Entry { sig: *b"SPCT", data: (spells.len() as u32).to_le_bytes().to_vec(), kind: Kind::Fitted, sites: Vec::new() });
                        out.extend(spells);
                    }
                }
                b"WNAM" | b"GNAM" => out.extend(src(&sub.sig).next().map(|s| source_fks(world, &sub.sig, &s.data))),
                // The serial stage maps the Starfield PRPS rows.
                b"PRPS" => out.push(prps.clone().unwrap_or_else(|| fo4_entry(world, fo4, b"RACE", sub))),
                b"VTCK" => out.push(src(b"VTCK").next().map_or_else(|| fo4_entry(world, fo4, b"RACE", sub), |s| source_fks(world, b"VTCK", &s.data))),
                b"ANAM" => {
                    out.push(Entry::str(b"ANAM", &format!("{root}\\CharacterAssets\\skeleton.nif")));
                    skip_modt = true;
                }
                b"ATKD" | b"ATKE" | b"ATKS" if attacks_done => {}
                b"ATKD" | b"ATKE" | b"ATKS" => {
                    attacks_done = true;
                    for s in source.subs.iter() {
                        match &s.sig {
                            // shortcut: Starfield ATKD is 48 bytes; its first 44 are read as FO4's layout,
                            // upgrade when the Starfield ATKD tail is decoded.
                            b"ATKD" if s.data.len() >= 44 => {
                                let data = s.data[..44].to_vec();
                                let sites = u32_at(&data, 8).and_then(|raw| world.source_key(raw)).map(|k| (8, SiteKind::FormRef(k))).into_iter().collect();
                                out.push(Entry { sig: *b"ATKD", data, kind: Kind::Fitted, sites });
                            }
                            b"ATKE" => out.push(Entry::str(b"ATKE", &fo4_attack_event(&String::from_utf8_lossy(s.data.split(|&b| b == 0).next().unwrap_or(&[]))))),
                            _ => {}
                        }
                    }
                    for ordinal in 1..=ranged_clips(family).len() {
                        out.push(Entry { sig: *b"ATKD", data: ranged_attack_data(), kind: Kind::Fitted, sites: Vec::new() });
                        out.push(Entry::str(b"ATKE", &fo4_ranged_event(family, ordinal)));
                    }
                }
                b"NAM3" => {
                    behavior = true;
                    out.push(fo4_entry(world, fo4, b"RACE", sub));
                }
                b"NAM4" => {
                    behavior = false;
                    out.push(fo4_entry(world, fo4, b"RACE", sub));
                }
                b"MODL" if behavior => {
                    out.push(Entry::str(b"MODL", &format!("{root}\\{folder}Project.hkx")));
                    skip_modt = true;
                }
                sig if SUBGRAPH_SIGS.contains(&sig) => {
                    if !subgraph_done {
                        subgraph_done = true;
                        out.push(Entry::str(b"SGNM", &format!("{root}\\Behaviors\\{folder}CoreBehavior.hkx")));
                        out.push(Entry::str(b"SAPT", &format!("{root}\\Animations")));
                        out.push(Entry { sig: *b"SRAF", data: fo4_sraf_weapon_3rd.to_vec(), kind: Kind::Fitted, sites: Vec::new() });
                    }
                }
                _ => out.push(fo4_entry(world, fo4, b"RACE", sub)),
            }
        }
        *e = out;
    });
    let attack_events: Vec<String> = src(b"ATKE").map(|s| zstring(&s.data)).collect();
    c.decisions.push(Decision { kind: NATIVE_CREATURE, message: serde_json::json!({"actor_dir": family, "attack_events": attack_events}).to_string() });
    Outcome::KEEP
}

/// VNAM bit 9 (Gun), in the field's second byte.
const GUN_TYPE_BIT: u8 = 1 << 1;
const FO4_RIGHT_HAND: u32 = 0x01_3F42;
const FO4_LEFT_HAND: u32 = 0x01_3F43;

/// A Starfield race's equip slots (lowercased EQUP EditorID) with the node each attaches at (a `QNAM`
/// and its `ZNAM`).
fn slot_nodes(world: &World, race: &Rec) -> Vec<(String, String)> {
    let mut nodes = Vec::new();
    let mut slot: Option<String> = None;
    for sub in &race.subs {
        match &sub.sig {
            b"QNAM" => slot = u32_at(&sub.data, 0).and_then(|raw| world.source.read(raw)).as_ref().and_then(edid).map(|e| e.to_ascii_lowercase()),
            b"ZNAM" => nodes.extend(slot.take().map(|s| (s, zstring(&sub.data)))),
            _ => {}
        }
    }
    nodes
}

/// The node a FO4 hand slot attaches at on a native race: the Starfield race's own node for that hand,
/// else (creatures, whose only guns are natural ranged attacks) its ranged mouth slot's, else any
/// ranged slot's.
fn hand_node(nodes: &[(String, String)], fo4_slot: u32) -> Option<&str> {
    let hand = match fo4_slot {
        FO4_RIGHT_HAND => "righthand",
        FO4_LEFT_HAND => "lefthand",
        _ => return None,
    };
    let find = |pred: &dyn Fn(&str) -> bool| nodes.iter().find(|(slot, node)| pred(slot) && !node.is_empty()).map(|(_, node)| node.as_str());
    find(&|s| s == hand).or_else(|| find(&|s| s == "creaturerangedmouth1")).or_else(|| find(&|s| s.starts_with("creatureranged")))
}

/// FO4 `ATKD` of a converted ranged attack: full damage and chance, a 35 degree strike cone; the
/// weapon the actor holds supplies damage and projectile.
fn ranged_attack_data() -> Vec<u8> {
    let mut d = vec![0u8; 44];
    for (at, value) in [(0, 1.0f32), (4, 1.0), (20, 35.0), (36, 1.0)] {
        d[at..at + 4].copy_from_slice(&value.to_le_bytes());
    }
    d
}

/// FO4 `BPND` from a Starfield `BPD2` (damage mult, flags, part type, health %, limb condition, to-hit
/// chance share FO4's values). shortcut: only the hit-reaction flags carry over (sever/explode need FO4
/// gore meshes, debris and explosions); upgrade with converted gore assets.
fn fo4_bpnd(sf: &[u8], fo4: u16) -> Entry {
    let mut d = vec![0u8; 101];
    let one = 1.0f32.to_le_bytes();
    for at in [0, 12, 24, 60, 95] {
        d[at..at + 4].copy_from_slice(&one);
    }
    let mut sites = Vec::new();
    if sf.len() >= 12 {
        d[0..4].copy_from_slice(&sf[0..4]);
        d[64] = sf[4] & 0x06;
        d[65] = sf[5];
        d[66] = sf[6];
        if let Some((_, fo4_av)) = u32_at(sf, 7).and_then(|av| LIMB_CONDITIONS.iter().find(|(s, _)| *s == av)) {
            d[67..71].copy_from_slice(&fo4_av.to_le_bytes());
            sites.push((67, SiteKind::FormRef(FormKey { plugin: fo4, local: *fo4_av })));
        }
        d[71] = sf[11];
    }
    Entry { sig: *b"BPND", data: d, kind: Kind::Fitted, sites }
}

/// A native race's BPTD: FO4 part layout on the converted skeleton (bone names stay Starfield's).
fn native_body_parts(t: &Tables, world: &World, c: &mut Cand) -> Outcome {
    let (Some(fo4), Some(source)) = (t.fo4, source_record(world, c)) else { return Outcome::KEEP };
    let skeleton = format!("Actors\\{}\\CharacterAssets\\skeleton.nif", fo4_folder(t.native_bptd[&c.source.local]));
    let mut parts = source.subs.iter().filter(|s| s.sig == *b"BPD2");
    edit(c, |e| {
        for x in std::mem::take(e) {
            match &x.sig {
                b"MODL" => e.push(Entry::str(b"MODL", &skeleton)),
                b"BPD2" => {
                    e.push(fo4_bpnd(parts.next().map_or(&[][..], |s| &s.data), fo4));
                    e.push(Entry::str(b"NAM1", ""));
                }
                b"NAM4" => {
                    e.push(Entry::str(b"NAM4", &format!("BASE Meshes\\{skeleton}")));
                    e.push(Entry { sig: *b"NAM5", data: Vec::new(), kind: Kind::Fitted, sites: Vec::new() });
                }
                b"FLLD" | b"MODT" => {}
                _ => e.push(x),
            }
        }
    });
    Outcome::KEEP
}

fn text(e: &Entry) -> String {
    String::from_utf8_lossy(e.data.split(|&b| b == 0).next().unwrap_or(&[])).into_owned()
}

/// The NPC_ object template (`OBTE` through `STOP`, its combination names included). Starfield NPC_
/// templates include `TESNPC_InstanceData` OMODs and set Starfield NPC property codes; neither
/// converts (only weapon OMODs do), so the rows would be raw Starfield FormIDs in FO4.
fn drop_object_template(e: &mut Vec<Entry>) {
    let in_template = |x: &Entry| [b"OBTE", b"OBTF", b"OBTS", b"STOP"].iter().any(|s| x.is(s));
    if let (Some(first), Some(last)) = (e.iter().position(in_template), e.iter().rposition(in_template)) {
        e.drain(first..=last);
    }
}

/// A head part of baked faces as a FO4 head part at its own FormKey: its converted model, the FO4 part
/// type, the generated expression tri (`NAM0` Tri, `NAM1`), valid for FO4's `HeadPartsHuman`; Starfield's
/// `FLLD` and morph link (`MNAM`) drop. No chargen or race morphs: the face is baked.
fn baked_part(t: &Tables, world: &World, c: &mut Cand) -> Outcome {
    let Some(edid) = t.sf_parts.get(&c.source.local).and(source_record(world, c)).as_ref().and_then(edid) else { return Outcome::KEEP };
    let plugin = world.names.name(c.rec.key.plugin).to_string();
    let tri = part_tri(&plugin, &edid);
    let valid = t.fo4(b"FLST", "HeadPartsHuman");
    let face = edit(c, |e| {
        e.retain(|x| !x.is(b"FLLD") && !x.is(b"MNAM") && !x.is(b"RNAM") && !x.is(b"NAM0") && !x.is(b"NAM1"));
        let mut kind = 0;
        if let Some(p) = e.iter_mut().find(|x| x.is(b"PNAM")) {
            kind = u32_at(&p.data, 0).unwrap_or(0);
            *p = Entry::uint(b"PNAM", fo4_part_type(kind));
        }
        let at = e.iter().rposition(|x| x.is(b"HNAM") || x.is(b"PNAM") || x.is(b"DATA")).map_or(e.len(), |i| i + 1);
        e.splice(at..at, [Entry::uint(b"NAM0", 1), Entry::str(b"NAM1", &tri)]);
        e.extend(valid.map(|k| Entry::fk(b"RNAM", k)));
        kind == 1
    });
    let morphs = t.baked_parts.get(&c.source.local).cloned().flatten();
    let message = serde_json::json!({"edid": edid, "tri": tri, "morphs": morphs, "face": face});
    c.decisions.push(Decision { kind: FACEGEN_PART, message: message.to_string() });
    Outcome::KEEP
}

/// OMOD properties of NPC object templates: add to inventory (`NINV`, FormID + count), race (`NRCE`), skin (`NSKN`).
const ADD_INVENTORY: u32 = u32::from_le_bytes(*b"NINV");
const SET_RACE: u32 = u32::from_le_bytes(*b"NRCE");
const SET_SKIN: u32 = u32::from_le_bytes(*b"NSKN");

/// What a Starfield NPC_'s object template hands it. Procedural (`CCT_`) creatures are `CCT_DummyRace` records whose
/// template sets their species race, skin and natural ranged attacks (`mod_CCT_Attack_Spitter_*` adds
/// `CreatureRangedAttack_*`). FO4 has no NPC_ OMODs, so they land on the record itself; FO4 creatures fire guns from
/// inventory (vanilla `WeapBloatfly`).
#[derive(Debug, Default, PartialEq)]
struct TemplateGrants {
    race: Option<FormKey>,
    skin: Option<FormKey>,
    weapons: Vec<FormKey>,
}

fn object_template_grants(world: &World, npc: &Rec) -> TemplateGrants {
    let mut grants = TemplateGrants::default();
    for p in template_properties(&world.source, npc).iter().filter(|p| p.value1_is_form_id()) {
        let sig = world.source.read(p.value1).map(|r| r.sig);
        let key = world.source_key(p.value1);
        match (p.property_code(), sig.as_ref()) {
            (ADD_INVENTORY, Some(b"WEAP")) => grants.weapons.extend(key.filter(|k| !grants.weapons.contains(k))),
            (SET_RACE, Some(b"RACE")) if grants.race.is_none() => grants.race = key,
            (SET_SKIN, Some(b"ARMO")) if grants.skin.is_none() => grants.skin = key,
            _ => {}
        }
    }
    grants
}

/// The properties of an NPC_'s object template and of every OMOD it includes, the default combination's first.
pub(super) fn template_properties(source: &Plugin, npc: &Rec) -> Vec<Property> {
    let mut properties = Vec::new();
    let mut combinations: Vec<Obts> = npc.subs.iter().filter(|s| s.sig == *b"OBTS").filter_map(|s| Obts::parse(&s.data, ())).collect();
    combinations.sort_by_key(|c| c.default == 0);
    let mut seen = FxHashSet::default();
    for combination in combinations {
        properties.extend(combination.properties);
        let mut pending: Vec<u32> = combination.includes.iter().rev().map(|i| i.omod).collect();
        while let Some(raw) = pending.pop() {
            if !seen.insert(raw) {
                continue;
            }
            let Some(data) = source.read(raw).filter(|r| r.sig == *b"OMOD").and_then(|r| r.first(b"DATA").and_then(|d| OmodData::parse(d, Game::Starfield))) else { continue };
            pending.extend(data.includes.iter().rev().map(|i| i.omod));
            properties.extend(data.properties);
        }
    }
    properties
}

/// FO4 ACBS template flags the template grants replace: Model/Animation (skin), Inventory.
const MODEL_ANIMATION_FLAG: u16 = 1 << 6;
const INVENTORY_FLAG: u16 = 1 << 8;

/// The NPC_'s own skin, so a species skin wins over the race's (the slot after the race block).
fn set_skin(e: &mut Vec<Entry>, skin: FormKey) {
    if let Some(w) = e.iter_mut().find(|x| x.is(b"WNAM")) {
        *w = Entry::fk(b"WNAM", skin);
        return;
    }
    const AFTER: &[&Sig] = &[b"ANAM", b"ATKR", b"ATKD", b"SPOR", b"OCOR", b"GWOR", b"ECOR", b"FCPL", b"RCLR", b"PRKZ", b"PRKR", b"PRPS", b"FTYP", b"NTRM", b"COCT", b"CNTO", b"AIDT", b"PKID", b"KSIZ", b"KWDA", b"CNAM"];
    let at = e.iter().position(|x| AFTER.contains(&&x.sig)).unwrap_or(e.len());
    e.insert(at, Entry::fk(b"WNAM", skin));
}

fn clear_template_flags(e: &mut [Entry], flags: u16) {
    if let Some(acbs) = e.iter_mut().find(|x| x.is(b"ACBS")).and_then(|x| x.raw_mut()).filter(|d| d.len() >= 16) {
        let kept = u16::from_le_bytes([acbs[14], acbs[15]]) & !flags;
        acbs[14..16].copy_from_slice(&kept.to_le_bytes());
    }
}

/// Adds `weapons` the NPC_ does not already carry as `CNTO` rows (count 1), `COCT` updated; whether it added any.
fn add_inventory_weapons(e: &mut Vec<Entry>, weapons: &[FormKey]) -> bool {
    let held: Vec<FormKey> = e.iter().filter(|x| x.is(b"CNTO")).flat_map(|x| x.sites.iter().filter_map(|(_, s)| match s {
        SiteKind::FormRef(k) => Some(*k),
        _ => None,
    })).collect();
    let rows: Vec<Entry> = weapons
        .iter()
        .filter(|k| !held.contains(k))
        .map(|k| Entry { sig: *b"CNTO", data: [k.local.to_le_bytes(), 1u32.to_le_bytes()].concat(), kind: Kind::Fitted, sites: vec![(0, SiteKind::FormRef(*k))] })
        .collect();
    if rows.is_empty() {
        return false;
    }
    let count = (e.iter().filter(|x| x.is(b"CNTO")).count() + rows.len()) as u32;
    e.retain(|x| !x.is(b"COCT"));
    let at = e.iter().rposition(|x| x.is(b"CNTO")).map(|i| i + 1).or_else(|| e.iter().position(|x| x.is(b"AIDT"))).unwrap_or(e.len());
    e.splice(at..at, rows);
    let first = e.iter().position(|x| x.is(b"CNTO")).unwrap_or(at);
    e.insert(first, Entry { sig: *b"COCT", data: count.to_le_bytes().to_vec(), kind: Kind::Fitted, sites: Vec::new() });
    true
}

/// Starfield's thin/muscular/fat weights are offsets from the average body (0, 0, 0). FO4's are shares of a triangle that add up
/// to 1, and a smaller sum shrinks the whole body.
fn complete_body_weights(e: &mut [Entry]) {
    let Some(data) = e.iter_mut().find(|x| x.is(b"MWGT")).and_then(|x| x.raw_mut()).filter(|d| d.len() == 12) else { return };
    let missing = 1.0 - data.chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).sum::<f32>();
    if missing > 0.0 {
        for c in data.chunks_exact_mut(4) {
            let weight = f32::from_le_bytes([c[0], c[1], c[2], c[3]]) + missing / 3.0;
            c.copy_from_slice(&weight.to_le_bytes());
        }
    }
}

/// A human with a baked face keeps its converted Starfield parts and announces the bake ([`FACEGEN_FACE`]).
pub fn npc(t: &Tables, world: &World, c: &mut Cand) -> Outcome {
    let grants = source_record(world, c).map(|r| object_template_grants(world, &r)).unwrap_or_default();
    let source_race = edit(c, |e| {
        if let (Some(race), Some(rnam)) = (grants.race, e.iter_mut().find(|x| x.is(b"RNAM"))) {
            *rnam = Entry::fk(b"RNAM", race);
        }
        e.iter().find(|x| x.is(b"RNAM")).and_then(Entry::fk_key)
    });
    let native = source_race.is_some_and(|k| world.names.get(&world.source.name) == Some(k.plugin) && t.native.contains_key(&k.local));
    let race = source_race.and_then(|k| world.mapper.get(&k).copied()).filter(|k| Some(k.plugin) == t.fo4);
    let race_name = race.and_then(|r| t.race_names.get(&r.local)).map(String::as_str);
    let human = race_name.is_some_and(|n| HUMAN_RACES.iter().any(|h| h.eq_ignore_ascii_case(n)));
    let child = race_name == Some("humanchildrace");
    let template = race_name.filter(|_| !human).and_then(|n| TEMPLATES.iter().find(|(r, _)| r.eq_ignore_ascii_case(n))).and_then(|(_, tpl)| t.fo4(b"NPC_", tpl));
    let baked = human && !child && t.baked.contains(&c.source.local) && is_source_own(world, c);
    let bake = edit(c, |e| {
        drop_object_template(e);
        // Starfield NTRM names a TMLM terminal menu; FO4 NTRM must be a TERM and nothing converts TMLM.
        e.retain(|x| !x.is(b"NTRM"));
        if human {
            complete_body_weights(e);
        }
        // Starfield SOFT is the space outfit (suit, helmet, pack), FO4 SOFT the sleep outfit. FO4 wears one
        // outfit: the clothes when there are any, otherwise the suit.
        match (e.iter().any(|x| x.is(b"DOFT")), e.iter().position(|x| x.is(b"SOFT"))) {
            (false, Some(at)) => e[at].sig = *b"DOFT",
            (true, Some(at)) => drop(e.remove(at)),
            _ => {}
        }
        let female = e.iter().find(|x| x.is(b"ACBS")).and_then(|x| x.data.first()).is_some_and(|f| f & 1 == 1);
        if let Some(flags) = e.iter_mut().find(|x| x.is(b"ACBS")).and_then(|x| x.raw_mut()).and_then(|d| d.first_mut()) {
            *flags &= !CHARGEN_PRESET;
        }
        if let Some(acbs) = e.iter_mut().find(|x| x.is(b"ACBS")).and_then(|x| x.raw_mut()).filter(|d| d.len() >= 16) {
            let flags = u16::from_le_bytes([acbs[14], acbs[15]]) & FO4_TEMPLATE_FLAGS;
            acbs[14..16].copy_from_slice(&flags.to_le_bytes());
        }
        let field = |sig: &Sig| e.iter().find(|x| x.is(sig)).map(text);
        let (hcol, ecol) = (field(b"HCOL"), field(b"ECOL"));
        let ston = e.iter().find(|x| x.is(b"STON")).and_then(|x| x.data.first().copied());
        let parts: Vec<u32> = e.iter().filter(|x| x.is(b"PNAM")).filter_map(Entry::fk_key).map(|k| k.local).collect();
        let has_face = ston.is_some() || !parts.is_empty();
        let own_parts = baked && parts.iter().any(|p| t.baked_parts.contains_key(p));
        e.retain(|x| !FACE_SIGS.contains(&&x.sig) && !(x.is(b"PNAM") && !(own_parts && x.fk_key().is_some_and(|k| t.baked_parts.contains_key(&k.local)))));
        if own_parts {
            if let Some(k) = hcol.and_then(|h| HAIR_COLOURS.iter().find(|(s, _)| s.eq_ignore_ascii_case(&h))).and_then(|(_, f)| t.fo4(b"CLFM", f)) {
                e.push(Entry::fk(b"HCLF", k));
            }
            let ston = ston.unwrap_or(0);
            e.push(Entry::bytes(b"QNAM", &super::skins::tone(ston, female)));
            if let Some(skin) = super::skins::skin(world, ston).filter(|_| !e.iter().any(|x| x.is(b"WNAM"))) {
                set_skin(e, skin);
            }
        } else if human && has_face {
            let names: Vec<&String> = parts.iter().filter_map(|l| t.sf_parts.get(l)).collect();
            let mut heads: Vec<FormKey> = Vec::new();
            heads.extend(names.iter().find(|n| n.contains("_hair_")).and_then(|n| hair(n, female, child)).and_then(|h| t.fo4(b"HDPT", h)));
            if !female && !child {
                heads.extend(names.iter().find(|n| n.contains("_beard_")).and_then(|n| t.fo4(b"HDPT", beard(n))));
            }
            heads.extend(t.fo4(b"HDPT", &eyes(ecol.as_deref().unwrap_or("Brown"), female, child)).or_else(|| t.fo4(b"HDPT", &eyes("Brown", female, child))));
            e.extend(heads.into_iter().map(|k| Entry::fk(b"PNAM", k)));
            if let Some(k) = hcol.and_then(|h| HAIR_COLOURS.iter().find(|(s, _)| s.eq_ignore_ascii_case(&h))).and_then(|(_, f)| t.fo4(b"CLFM", f)) {
                e.push(Entry::fk(b"HCLF", k));
            }
            e.push(Entry::bytes(b"QNAM", &skin_tone(ston.unwrap_or(0))));
        }
        if (race.is_some() && !human) || native {
            if add_inventory_weapons(e, &grants.weapons) {
                clear_template_flags(e, INVENTORY_FLAG);
            }
            if let Some(skin) = grants.skin {
                set_skin(e, skin);
                clear_template_flags(e, MODEL_ANIMATION_FLAG);
            }
            e.retain(|x| !x.is(b"DOFT") && !x.is(b"SOFT"));
            if let Some(k) = template.filter(|_| !e.iter().any(|x| x.is(b"TPLT"))) {
                e.push(Entry::fk(b"TPLT", k));
                if let Some(acbs) = e.iter_mut().find(|x| x.is(b"ACBS")).and_then(|x| x.raw_mut()).filter(|d| d.len() >= 16) {
                    let flags = u16::from_le_bytes([acbs[14], acbs[15]]) | CREATURE_TEMPLATE_FLAGS;
                    acbs[14..16].copy_from_slice(&flags.to_le_bytes());
                }
            }
        }
        own_parts
    });
    if bake {
        let message = serde_json::json!({
            "source_local": c.source.local, "target_plugin": world.names.name(c.rec.key.plugin), "target_local": c.rec.key.local,
        });
        c.decisions.push(Decision { kind: FACEGEN_FACE, message: message.to_string() });
    }
    Outcome::KEEP
}

#[cfg(test)]
mod tests {
    use super::*;
    use conv_codecs::obts::{Include, OmodTarget};

    #[test]
    fn npc_object_template_goes_with_its_combination_names() {
        let mut e = vec![Entry::bytes(b"KWDA", &[0; 4]), Entry::bytes(b"OBTE", &[1, 0, 0, 0]), Entry::bytes(b"OBTF", &[]), Entry::bytes(b"FULL", b"Combo\0"), Entry::bytes(b"OBTS", &[0; 18]), Entry::bytes(b"STOP", &[]), Entry::bytes(b"CNAM", &[0; 4]), Entry::bytes(b"FULL", b"Noel\0")];
        drop_object_template(&mut e);
        assert_eq!(e.iter().map(|x| x.sig).collect::<Vec<_>>(), vec![*b"KWDA", *b"CNAM", *b"FULL"]);
        assert_eq!(e[2].data, b"Noel\0", "the record name stays");
    }

    #[test]
    fn body_weights_add_up_to_one() {
        let bytes = |w: [f32; 3]| w.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>();
        for (starfield, fo4) in [([0.0, 0.0, 0.0], [1.0 / 3.0; 3]), ([0.21, 0.14, 0.0], [0.42667, 0.35667, 0.21667]), ([0.0, 1.0, 0.0], [0.0, 1.0, 0.0])] {
            let mut e = vec![Entry::bytes(b"MWGT", &bytes(starfield))];
            complete_body_weights(&mut e);
            let got: Vec<f32> = e[0].data.chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect();
            assert!(got.iter().zip(fo4).all(|(a, b)| (a - b).abs() < 1e-4), "{starfield:?} -> {got:?}");
        }
    }

    #[test]
    fn hair_beard_eyes_voices_outfits_and_skin_pick_fo4_parts() {
        assert_eq!(hair("human_male_hair_buzz_mohawk", false, false), Some("HairMale17"));
        assert_eq!(hair("human_female_hair_short_ponytail_hairmesh", true, false), Some("HairFemale06"));
        assert_eq!(hair("human_female_hair_bob", true, false), Some("HairFemale16"));
        assert_eq!(hair("human_male_hair_oldguy_business_receded", false, false), Some("HairMale18"));
        assert_eq!(hair("human_male_hair_none", false, false), None);
        assert_eq!(hair("human_child_hair_bob", true, true), Some("GirlHair01"));
        assert_eq!(hair("human_male_hair_something_new", false, false), Some("HairMale01"));
        assert_eq!(beard("human_male_beard_stubble_light"), "Beard01");
        assert_eq!(beard("human_male_beard_heavystubble"), "Beard04");
        assert_eq!(beard("human_male_beard_beardstache"), "Beard09");
        assert_eq!(beard("human_male_beard_full_rugged"), "BigBeard06");
        {
            assert_eq!(eyes("Iron", false, false), "MaleEyesHumanDarkGrey");
            assert_eq!(eyes("RedDevil", true, true), "FemaleEyesHumanChildAmber");
            assert_eq!(eyes("Plaid", true, false), "FemaleEyesHumanBrown");
            assert_eq!(voice("GenericFemaleRough"), Some("FemaleRough"));
            assert_eq!(voice("GenericMaleOld"), Some("MaleOld"));
            assert_eq!(voice("GenericFemaleChildFiveYearOld"), Some("FemaleChild"));
            assert_eq!(voice("CrimsonFleetMale01"), Some("MaleRough"));
            assert_eq!(voice("UCSecurityFemale02"), Some("FemaleEvenToned"));
            assert_eq!(voice("RobotModelAGeneric"), Some("RobotProtectron"));
            for own in ["NPCFSarahMorgan", "StarbornNPCEmissary", "AnnouncerFTheLock", "RobotModelAVasco", "CrTerrormorph_Base", "UnityVoiceNonbinary", "_NPC_NoLines"] {
                assert_eq!(voice(own), None, "{own}");
            }
            assert_eq!(fallback_outfit("Outfit_UCPolice_with_Helmet"), "DmndSecurityOutfit");
            assert_eq!(fallback_outfit("Outfit_Clothes_CrimsonFleet_Captain"), "Outfit_Raider");
            assert_eq!(fallback_outfit("Outfit_Clothes_Medical_Doctor"), "Scientist");
            assert_eq!(fallback_outfit("Outfit_ZolaAdisa"), "ResidentTShirtAndJeans");
            let tone = |s: u8| crate::fo4_starfield::npc::fo4_skin_tone(&skin_tone(s));
            assert!(tone(0) < tone(4) && tone(4) < tone(8), "{} {} {}", tone(0), tone(4), tone(8));
        }
    }

    fn rec(sig: &[u8; 4], form_id: u32, subs: &[(&[u8; 4], &[u8])]) -> Rec {
        let subs = subs.iter().map(|(s, d)| conv_core::plugin::Sub { sig: **s, data: d.to_vec() }).collect();
        Rec { sig: *sig, form_id, flags: 0, version_control: 0, form_version: 131, version2: 0, subs }
    }

    fn z(text: &str) -> Vec<u8> {
        [text.as_bytes(), &[0]].concat()
    }

    #[test]
    fn seeds_and_npc_step_land_on_fo4_vanilla_records() {
        let le = |v: u32| v.to_le_bytes();
        let fo4 = Plugin::from_records(
            "Fallout4.esm",
            &[],
            &[
                rec(b"RACE", 0x013746, &[(b"EDID", &z("HumanRace")), (b"GNAM", &le(0x017AD4))]),
                rec(b"RACE", 0x0DFB33, &[(b"EDID", &z("ProtectronRace"))]),
                rec(b"HDPT", 0x197BA2, &[(b"EDID", &z("HairFemale16"))]),
                rec(b"HDPT", 0x0209F5, &[(b"EDID", &z("FemaleEyesHumanGreen"))]),
                rec(b"CLFM", 0x19EE63, &[(b"EDID", &z("HairColor16Blond"))]),
                rec(b"VTYP", 0x013ADD, &[(b"EDID", &z("FemaleEvenToned"))]),
                rec(b"OTFT", 0x14D253, &[(b"EDID", &z("ResidentTShirtAndJeans"))]),
                rec(b"NPC_", 0x106B09, &[(b"EDID", &z("EncProtectron01Template"))]),
            ],
        )
        .unwrap();
        let contraptions = Plugin::from_records(
            "DLCworkshop02.esm",
            &["Fallout4.esm"],
            &[rec(b"RACE", 0x010008AB, &[(b"EDID", &z("DLC05ArmorRackRace")), (b"GNAM", &le(0x017AD4))])],
        )
        .unwrap();
        let acbs_female = [[1u8, 0, 0, 0].as_slice(), &[0; 16]].concat();
        let source = Plugin::from_records(
            "Starfield.esm",
            &[],
            &[
                rec(b"RACE", 0x00347D, &[(b"EDID", &z("HumanRace")), (b"GNAM", &le(0x003481))]),
                rec(b"RACE", 0x005629, &[(b"EDID", &z("ModelARace"))]),
                rec(b"RACE", 0x000900, &[(b"EDID", &z("SomeNewRace"))]),
                rec(b"RACE", 0x0009A0, &[(b"EDID", &z("MannequinRace")), (b"GNAM", &le(0x0009A1))]),
                rec(b"BPTD", 0x0009A1, &[(b"EDID", &z("MannequinBodyPartData"))]),
                rec(b"BPTD", 0x003481, &[(b"EDID", &z("HumanBodyPartData"))]),
                rec(b"HDPT", 0x000901, &[(b"EDID", &z("Human_Female_Hair_Choppy_Bob"))]),
                rec(b"HDPT", 0x000902, &[(b"EDID", &z("Human_Female_Teeth"))]),
                rec(b"VTYP", 0x000903, &[(b"EDID", &z("GenericFemale02"))]),
                rec(b"VTYP", 0x000904, &[(b"EDID", &z("NPCFSarahMorgan"))]),
                rec(b"ARMO", 0x000905, &[(b"EDID", &z("Clothes_X"))]),
                rec(b"OTFT", 0x000906, &[(b"EDID", &z("Outfit_ZolaAdisa")), (b"INAM", &le(0x000905))]),
                rec(b"MOVT", 0x000907, &[(b"EDID", &z("Movement_X"))]),
                rec(b"OTFT", 0x000908, &[(b"EDID", &z("Outfit_Nothing")), (b"INAM", &le(0x000907))]),
                rec(
                    b"NPC_",
                    0x005983,
                    &[
                        (b"EDID", &z("Sarah")),
                        (b"ACBS", &acbs_female),
                        (b"RNAM", &le(0x00347D)),
                        (b"PNAM", &le(0x000901)),
                        (b"PNAM", &le(0x000902)),
                        (b"FMRI", &le(9)),
                        (b"STON", &[2]),
                        (b"HCOL", &z("Blonde")),
                        (b"ECOL", &z("Green")),
                        (b"SOFT", &le(0x000906)),
                    ],
                ),
                rec(b"NPC_", 0x00590A, &[(b"EDID", &z("Crew")), (b"ACBS", &acbs_female), (b"RNAM", &le(0x00347D)), (b"DOFT", &le(0x000908)), (b"SOFT", &le(0x000906))]),
                rec(b"NPC_", 0x003A5A, &[(b"EDID", &z("Robot")), (b"ACBS", &{ let mut acbs = [0u8; 20]; acbs[15] = 0x60; acbs }), (b"RNAM", &le(0x005629)), (b"DOFT", &le(0x000906)), (b"NTRM", &le(0x000909))]),
            ],
        )
        .unwrap();
        let config = conv_translate::world::RunConfig { source_game: "starfield".into(), target_game: "fo4".into(), output_plugin: "Out.esm".into(), target_localized: false };
        let mut world = World::new(config, Arc::new(source), false, Default::default(), Vec::new(), vec![Arc::new(fo4), Arc::new(contraptions)]).unwrap();
        let fo4_key = |local| FormKey { plugin: world.names.get(FO4_MASTER).unwrap(), local };
        let src = |local| world.source_key(local).unwrap();
        let seeds: FxHashMap<FormKey, FormKey> = seed_mappings(&world).into_iter().collect();
        assert_eq!(seeds.get(&src(0x00347D)), Some(&fo4_key(0x013746)), "HumanRace");
        let armor_rack = FormKey { plugin: world.names.get("DLCworkshop02.esm").unwrap(), local: 0x0008AB };
        assert_eq!(seeds.get(&src(0x0009A0)), Some(&armor_rack), "MannequinRace → the immobile Contraptions armor rack race");
        assert_eq!(seeds.get(&src(0x0009A1)), Some(&fo4_key(0x017AD4)), "its body part data is the Fallout4.esm one the DLC race names");
        assert_eq!(seeds.get(&src(0x005629)), Some(&fo4_key(0x0DFB33)), "ModelARace → Protectron");
        assert_eq!(seeds.get(&src(0x003481)), Some(&fo4_key(0x017AD4)), "body part data follows the race");
        assert_eq!(seeds.get(&src(0x000901)), Some(&fo4_key(0x197BA2)), "bob → Parisian Bob");
        assert_eq!(seeds.get(&src(0x000903)), Some(&fo4_key(0x013ADD)), "generic voice");
        assert!(!seeds.contains_key(&src(0x000906)), "an outfit of converted ARMO keeps its own gear");
        assert_eq!(seeds.get(&src(0x000908)), Some(&fo4_key(0x14D253)), "an outfit with nothing that converts falls back");
        for own in [0x000900, 0x000902, 0x000904] {
            assert!(!seeds.contains_key(&src(own)), "{own:06X}");
        }
        let (space_outfit, clothes) = (src(0x000906), src(0x000908));
        world.mapper.extend(seeds);

        let decoder = conv_translate::default::Decoder::new(&world);
        let step = step(&world);
        let run = |local: u32| {
            let d = decoder.decode(&world, &world.source.read(local).unwrap());
            let mut c = Cand::new(d.trec.key, d.trec, d.kinds);
            let outcome = step(&world, &mut c);
            (outcome, c)
        };
        assert!(matches!(run(0x000900).0.verdict, conv_translate::world::Verdict::Drop(_)), "unmapped race drops");
        assert!(matches!(run(0x000902).0.verdict, conv_translate::world::Verdict::Drop(_)), "teeth drop");
        let (_, c) = run(0x005983);
        let refs = |c: &Cand, sig: &Sig| -> Vec<FormKey> {
            c.rec.sites.iter().filter(|s| c.rec.subs[s.sub as usize].sig == *sig).filter_map(|s| match s.kind { conv_translate::site::SiteKind::FormRef(k) => Some(k), _ => None }).collect()
        };
        assert_eq!(refs(&c, b"PNAM"), [fo4_key(0x197BA2), fo4_key(0x0209F5)], "FO4 hair + green eyes, teeth gone");
        assert_eq!(refs(&c, b"HCLF"), [fo4_key(0x19EE63)]);
        assert_eq!(c.rec.first(b"QNAM"), Some(skin_tone(2).as_slice()));
        assert!(c.rec.position(b"FMRI").is_none() && c.rec.position(b"STON").is_none() && c.rec.position(b"HCOL").is_none());
        assert_eq!(refs(&c, b"DOFT"), [space_outfit], "no clothes: the space outfit is what it wears");
        assert!(c.rec.position(b"SOFT").is_none(), "FO4 SOFT is the sleep outfit");
        let (_, c) = run(0x00590A);
        assert_eq!(refs(&c, b"DOFT"), [clothes], "clothes stay the default outfit");
        assert!(c.rec.position(b"SOFT").is_none());
        let (_, c) = run(0x003A5A);
        assert_eq!(refs(&c, b"TPLT"), [fo4_key(0x106B09)]);
        assert!(c.rec.position(b"DOFT").is_none());
        assert!(c.rec.position(b"NTRM").is_none(), "Starfield terminal menu");
        let acbs = c.rec.first(b"ACBS").unwrap();
        assert_eq!(u16::from_le_bytes([acbs[14], acbs[15]]), CREATURE_TEMPLATE_FLAGS);
    }

    #[test]
    fn baked_faces_keep_their_converted_head_parts() {
        let le = |v: u32| v.to_le_bytes();
        let fo4 = Plugin::from_records(
            "Fallout4.esm",
            &[],
            &[
                rec(b"RACE", 0x013746, &[(b"EDID", &z("HumanRace"))]),
                rec(b"HDPT", 0x0209F5, &[(b"EDID", &z("MaleEyesHumanBrown"))]),
                rec(b"FLST", 0x0A8026, &[(b"EDID", &z("HeadPartsHuman"))]),
            ],
        )
        .unwrap();
        let source = Plugin::from_records(
            "Starfield.esm",
            &[],
            &[
                rec(b"RACE", 0x00347D, &[(b"EDID", &z("HumanRace"))]),
                rec(b"MRPH", 0x0120F7, &[(b"EDID", &z("MORPH_Human_Male_Head")), (b"TMPP", &z(r"Meshes\Morphs\Human\Male\Performance\Head"))]),
                rec(b"HDPT", 0x24A022, &[(b"EDID", &z("Human_Male_Head")), (b"MODL", &z(r"Actors\Human\CharacterAssets\Male\MaleHead.nif")), (b"FLLD", &le(1)), (b"DATA", &[3]), (b"PNAM", &le(1)), (b"HNAM", &le(0x064D88)), (b"RNAM", &le(0x24A024)), (b"MNAM", &le(0x0120F7))]),
                rec(b"HDPT", 0x064D88, &[(b"EDID", &z("Human_Male_LeftEye")), (b"PNAM", &le(12))]),
                rec(b"HDPT", 0x24A023, &[(b"EDID", &z("Human_Male_Teeth")), (b"PNAM", &le(9))]),
                rec(b"HDPT", 0x000905, &[(b"EDID", &z("Human_Male_Hair_Buzz"))]),
                rec(b"NPC_", 0x009137, &[(b"EDID", &z("Kibwe")), (b"ACBS", &[0; 20]), (b"RNAM", &le(0x00347D)), (b"PNAM", &le(0x24A022)), (b"PNAM", &le(0x24A023)), (b"FMRI", &le(9)), (b"STON", &[7]), (b"ECOL", &z("Brown"))]),
            ],
        )
        .unwrap();
        let config = conv_translate::world::RunConfig { source_game: "starfield".into(), target_game: "fo4".into(), output_plugin: "Starfield.esm".into(), target_localized: false };
        let mut world = World::new(config, Arc::new(source), false, Default::default(), Vec::new(), vec![Arc::new(fo4)]).unwrap();
        world.registries.insert(FACEGEN_NIFS_REGISTRY, vec![0x009137u32]);
        let src = |world: &World, local| world.source_key(local).unwrap();
        let seeds: FxHashMap<FormKey, FormKey> = seed_mappings(&world).into_iter().collect();
        assert!(!seeds.contains_key(&src(&world, 0x064D88)), "a baked part is not seeded onto FO4 eyes");
        world.mapper.extend(seeds);

        let decoder = conv_translate::default::Decoder::new(&world);
        let step = step(&world);
        let run = |local: u32| {
            let d = decoder.decode(&world, &world.source.read(local).unwrap());
            let mut c = Cand::new(d.trec.key, d.trec, d.kinds);
            let outcome = step(&world, &mut c);
            (outcome, c)
        };
        let decision = |c: &Cand, kind: &str| -> serde_json::Value {
            serde_json::from_str(&c.decisions.iter().find(|d| d.kind == kind).expect(kind).message).unwrap()
        };
        let (outcome, head) = run(0x24A022);
        assert!(!matches!(outcome.verdict, conv_translate::world::Verdict::Drop(_)));
        assert_eq!(head.rec.first(b"PNAM"), Some(le(1).as_slice()), "Face");
        assert_eq!(head.rec.first(b"NAM0"), Some(le(1).as_slice()), "Tri");
        assert_eq!(head.rec.first(b"NAM1"), Some(z(r"Actors\Character\FaceParts\Starfield.esm\Anim\Human_Male_Head.tri").as_slice()));
        assert!(head.rec.position(b"MNAM").is_none() && head.rec.position(b"FLLD").is_none());
        let refs = |c: &Cand, sig: &Sig| -> Vec<FormKey> {
            c.rec.sites.iter().filter(|s| c.rec.subs[s.sub as usize].sig == *sig).filter_map(|s| match s.kind { conv_translate::site::SiteKind::FormRef(k) => Some(k), _ => None }).collect()
        };
        assert_eq!(refs(&head, b"RNAM"), [FormKey { plugin: world.names.get(FO4_MASTER).unwrap(), local: 0x0A8026 }]);
        let part = decision(&head, FACEGEN_PART);
        assert_eq!(part["edid"], "Human_Male_Head");
        assert_eq!(part["morphs"], r"Meshes\Morphs\Human\Male\Performance\Head");
        assert_eq!(part["face"], true);
        let (_, eye) = run(0x064D88);
        assert_eq!(eye.rec.first(b"PNAM"), Some(le(0).as_slice()), "left eye has no FO4 type: Misc");
        assert_eq!(decision(&eye, FACEGEN_PART)["face"], false);
        let (_, teeth) = run(0x24A023);
        assert_eq!(teeth.rec.first(b"PNAM"), Some(le(8).as_slice()), "Teeth");
        assert!(matches!(run(0x000905).0.verdict, conv_translate::world::Verdict::Drop(_)), "a part no bake uses still drops");

        let (_, npc) = run(0x009137);
        assert_eq!(refs(&npc, b"PNAM"), [src(&world, 0x24A022), src(&world, 0x24A023)], "its own Starfield parts, no FO4 eyes");
        assert!(npc.rec.position(b"FMRI").is_none() && npc.rec.position(b"STON").is_none());
        assert_eq!(npc.rec.first(b"QNAM"), Some(super::super::skins::tone(7, false).as_slice()));
        let face = decision(&npc, FACEGEN_FACE);
        assert_eq!((face["source_local"].as_u64(), face["target_local"].as_u64()), (Some(0x9137), Some(0x9137)));
        assert_eq!(face["target_plugin"], "Starfield.esm");
    }

    #[test]
    fn native_family_race_body_parts_and_npc_convert_as_their_own() {
        let le = |v: u32| v.to_le_bytes();
        let mut fo4_atkd = vec![0u8; 44];
        fo4_atkd[8..12].copy_from_slice(&le(0x05E1C9));
        let fo4 = Plugin::from_records(
            "Fallout4.esm",
            &[],
            &[rec(
                b"RACE",
                0x01DB4A,
                &[
                    (b"EDID", &z("DeathclawRace")),
                    (b"SPCT", &le(1)),
                    (b"SPLO", &le(0x021E7F)),
                    (b"WNAM", &le(0x01DB49)),
                    (b"KSIZ", &le(1)),
                    (b"KWDA", &le(0x013795)),
                    (b"MNAM", &[]),
                    (b"ANAM", &z("Actors\\Deathclaw\\CharacterAssets\\skeleton.nif")),
                    (b"MODT", &[0; 4]),
                    (b"ATKD", &fo4_atkd),
                    (b"ATKE", &z("meleeAttack1")),
                    (b"GNAM", &le(0x01DB4D)),
                    (b"NAM3", &[]),
                    (b"MNAM", &[]),
                    (b"MODL", &z("Actors\\Deathclaw\\DeathclawProject.hkx")),
                    (b"MODT", &[0; 4]),
                    (b"NAM4", &le(0x0C1AD7)),
                    (b"VNAM", &le(0xF8FF_E000)),
                    (b"QNAM", &le(0x013F42)),
                    (b"ZNAM", &z("Weapon")),
                    (b"QNAM", &le(0x013F43)),
                    (b"WKMV", &le(0x01E1EE)),
                    (b"SAKD", &le(0x030B01)),
                    (b"SGNM", &z("Actors\\deathclaw\\Behaviors\\DeathclawEverything.hkx")),
                    (b"SAPT", &z("Actors\\Deathclaw\\Animations")),
                    (b"SRAF", &[1, 0, 0, 0]),
                    (b"PTOP", &1.0f32.to_le_bytes()),
                ],
            )],
        )
        .unwrap();
        let mut sf_atkd = vec![0u8; 48];
        sf_atkd[0..4].copy_from_slice(&1.0f32.to_le_bytes());
        let bpd2 = [[0u8, 0, 0x80, 0x3F, 2, 1, 0x19].as_slice(), &le(0x38A), &[100], &[0; 22]].concat();
        // The NPC_'s object template includes a spitter OMOD, which includes the one that adds the gun (and its ammo).
        let include = |omod| Include { omod, attach_point_index: 0, optional: 0, dont_use_all: 0 };
        let set = |code: &[u8; 4], form: u32| Property { value_type: 4, unused1: [0; 3], function_type: 2, unused2: [0; 3], property: u16::from_le_bytes([code[0], code[1]]), unused3: [code[2], code[3]], value1: form, value2: 1, step: 0 };
        let add = |item: u32| set(b"NINV", item);
        let omod = |includes: Vec<Include>, properties: Vec<Property>| {
            let data = OmodData { unknown_bool1: 0, unknown_bool2: 0, target: OmodTarget::InstanceData(b"TESNPC_InstanceData".to_vec()), max_rank: 0, level_tier_scaled_offset: 0, attach_point: 0, attach_parent_slots: Vec::new(), items: Vec::new(), includes, properties };
            let mut out = Vec::new();
            data.encode_into(&mut out);
            out
        };
        let spitter = omod(vec![include(0x00A131)], vec![set(b"NRCE", 0x00A100), set(b"NSKN", 0x00A111)]);
        let fire = omod(Vec::new(), vec![add(0x00A133), add(0x00A132)]);
        let mut acbs = [0u8; 20];
        acbs[14..16].copy_from_slice(&(MODEL_ANIMATION_FLAG | INVENTORY_FLAG | 1 << 1).to_le_bytes());
        let mut obts = Vec::new();
        Obts { level_min: 0, unknown1: 0, level_max: 0, unknown2: 0, parent_combination_index: -1, default: 1, keywords: Vec::new(), min_level_for_ranks: 0, alt_levels_per_tier: 0, includes: vec![include(0x00A130)], properties: Vec::new() }.encode_into(&mut obts);
        let source = Plugin::from_records(
            "Starfield.esm",
            &[],
            &[
                rec(
                    b"RACE",
                    0x00A100,
                    &[
                        (b"EDID", &z("TerrormorphRace")),
                        (b"SPLO", &le(0x00A110)),
                        (b"WNAM", &le(0x00A111)),
                        (b"GNAM", &le(0x00A101)),
                        (b"ANAM", &z("Actors\\Terrormorph\\CharacterAssets\\skeleton.nif")),
                        (b"ATKD", &sf_atkd),
                        (b"ATKE", &z("MeleeAttack_Bite01")),
                        (b"ATKW", &le(0x00A112)),
                        (b"QNAM", &le(0x00A120)),
                        (b"QNAM", &le(0x00A121)),
                        (b"ZNAM", &z("C_Head")),
                    ],
                ),
                rec(b"EQUP", 0x00A120, &[(b"EDID", &z("CreatureBase"))]),
                rec(b"EQUP", 0x00A121, &[(b"EDID", &z("CreatureRangedMouth1"))]),
                rec(b"OMOD", 0x00A130, &[(b"EDID", &z("mod_CCT_Attack_Spitter_Base")), (b"DATA", &spitter)]),
                rec(b"OMOD", 0x00A131, &[(b"EDID", &z("mod_CCT_Attack_Spitter_Fire")), (b"DATA", &fire)]),
                rec(b"WEAP", 0x00A132, &[(b"EDID", &z("CreatureRangedAttack_Mouth1_Fire"))]),
                rec(b"AMMO", 0x00A133, &[(b"EDID", &z("CreatureAmmo"))]),
                rec(
                    b"BPTD",
                    0x00A101,
                    &[
                        (b"EDID", &z("TerrormorphBodyPartData")),
                        (b"MODL", &z("Actors\\Terrormorph\\CharacterAssets\\skeleton_ref.nif")),
                        (b"BPNN", &z("C_Head")),
                        (b"BPNT", &z("C_Head")),
                        (b"BPD2", &bpd2),
                        (b"NAM4", &z("BASE Meshes\\Actors\\Terrormorph\\CharacterAssets\\skeleton_ref.nif")),
                        (b"ENAM", &z("C_Neck3")),
                    ],
                ),
                rec(b"SPEL", 0x00A110, &[(b"EDID", &z("Ab"))]),
                rec(b"ARMO", 0x00A111, &[(b"EDID", &z("Skin_Terrormorph")), (b"INDX", &[0]), (b"MODL", &le(0x00A114))]),
                rec(b"ARMA", 0x00A114, &[(b"EDID", &z("Skin_TerrormorphAA"))]),
                rec(b"ARMO", 0x00A115, &[(b"EDID", &z("Clothes_Other"))]),
                rec(b"RACE", 0x00A140, &[(b"EDID", &z("CCT_DummyRace"))]),
                rec(b"NPC_", 0x00A102, &[(b"EDID", &z("Tm")), (b"ACBS", &acbs), (b"RNAM", &le(0x00A140)), (b"DOFT", &le(0x00A113)), (b"OBTE", &le(1)), (b"OBTS", &obts), (b"STOP", &[])]),
            ],
        )
        .unwrap();
        let config = conv_translate::world::RunConfig { source_game: "starfield".into(), target_game: "fo4".into(), output_plugin: "Out.esm".into(), target_localized: false };
        let world = World::new(config, Arc::new(source), false, Default::default(), Vec::new(), vec![Arc::new(fo4)]).unwrap();
        let fo4_key = |local| FormKey { plugin: world.names.get(FO4_MASTER).unwrap(), local };
        let src = |local| world.source_key(local).unwrap();
        let seeds: FxHashMap<FormKey, FormKey> = seed_mappings(&world).into_iter().collect();
        assert!(!seeds.contains_key(&src(0x00A100)) && !seeds.contains_key(&src(0x00A101)), "native race and body parts are not mapped");

        let decoder = conv_translate::default::Decoder::new(&world);
        let step = step(&world);
        let run = |local: u32| {
            let d = decoder.decode(&world, &world.source.read(local).unwrap());
            let mut c = Cand::new(d.trec.key, d.trec, d.kinds);
            let outcome = step(&world, &mut c);
            (outcome, c)
        };
        let sigs = |c: &Cand| c.rec.subs.iter().map(|s| String::from_utf8_lossy(&s.sig).into_owned()).collect::<Vec<_>>().join(" ");
        let refs = |c: &Cand, sig: &Sig| -> Vec<FormKey> {
            c.rec.sites.iter().filter(|s| c.rec.subs[s.sub as usize].sig == *sig).filter_map(|s| match s.kind { SiteKind::FormRef(k) => Some(k), _ => None }).collect()
        };
        let text = |c: &Cand, sig: &Sig| c.rec.subs.iter().filter(|s| s.sig == *sig).map(|s| zstring_of(&s.data)).collect::<Vec<_>>();

        let (outcome, race) = run(0x00A100);
        assert!(matches!(outcome.verdict, conv_translate::world::Verdict::Keep), "{:?}", outcome.verdict);
        assert_eq!(sigs(&race), "EDID SPCT SPLO WNAM KSIZ KWDA MNAM ANAM ATKD ATKE ATKD ATKE ATKD ATKE GNAM NAM3 MNAM MODL NAM4 VNAM QNAM ZNAM QNAM ZNAM WKMV SGNM SAPT SRAF PTOP");
        assert_eq!(race.rec.first(b"VNAM").map(|d| u32::from_le_bytes(d[..4].try_into().unwrap())), Some(0xF8FF_E200), "ranged family: Gun type allowed");
        assert_eq!(text(&race, b"ZNAM"), ["C_Head", "C_Head"], "both hands attach at the ranged mouth node");
        assert_eq!(refs(&race, b"SPLO"), [src(0x00A110)]);
        assert_eq!(refs(&race, b"KWDA"), [fo4_key(0x013795)], "structural subrecords come from the FO4 race");
        assert_eq!(refs(&race, b"GNAM"), [src(0x00A101)], "own body part data");
        assert!(refs(&race, b"ATKD").is_empty() && race.rec.first(b"ATKD").map(<[u8]>::len) == Some(44));
        assert_eq!(text(&race, b"ATKE"), ["meleeAttack_Bite01", "projectile_terrormorph_01", "projectile_terrormorph_02"], "Starfield attacks, then the ranged clips'");
        assert_eq!(race.decisions.len(), 1);
        let announced: serde_json::Value = serde_json::from_str(&race.decisions[0].message).unwrap();
        assert_eq!(announced, serde_json::json!({"actor_dir": "terrormorph", "attack_events": ["MeleeAttack_Bite01"]}));
        for (local, converts) in [(0x00A111, true), (0x00A114, true), (0x00A115, false)] {
            let (_, armor) = run(local);
            assert_eq!(armor.ignore_skip, converts, "{local:06X}: only the native skin and its addons pass the ARMO/ARMA fence");
        }
        assert_eq!(text(&race, b"ANAM"), ["Actors\\B21_SFTerrormorph\\CharacterAssets\\skeleton.nif"]);
        assert_eq!(text(&race, b"MODL"), ["Actors\\B21_SFTerrormorph\\B21_SFTerrormorphProject.hkx"]);
        assert_eq!(text(&race, b"SGNM"), ["Actors\\B21_SFTerrormorph\\Behaviors\\B21_SFTerrormorphCoreBehavior.hkx"]);

        let (_, parts) = run(0x00A101);
        assert_eq!(sigs(&parts), "EDID MODL BPNN BPNT BPND NAM1 NAM4 NAM5 ENAM");
        let bpnd = parts.rec.first(b"BPND").unwrap();
        assert_eq!((bpnd.len(), bpnd[64], bpnd[65], bpnd[66], bpnd[71]), (101, 2, 1, 0x19, 100));
        assert_eq!(refs(&parts, b"BPND"), [fo4_key(0x36C)], "head condition");
        assert_eq!(text(&parts, b"NAM4"), ["BASE Meshes\\Actors\\B21_SFTerrormorph\\CharacterAssets\\skeleton.nif"]);

        let (_, npc) = run(0x00A102);
        assert!(npc.rec.position(b"DOFT").is_none() && npc.rec.position(b"TPLT").is_none());
        assert!(npc.rec.position(b"OBTS").is_none(), "no FO4 NPC_ OMODs");
        assert_eq!(npc.rec.first(b"COCT"), Some(&le(1)[..]));
        assert_eq!(refs(&npc, b"CNTO"), [src(0x00A132)], "the object template's natural ranged weapon, not its ammo");
        assert_eq!(refs(&npc, b"RNAM"), [src(0x00A100)], "a procedural creature takes its object template's species race");
        assert_eq!(refs(&npc, b"WNAM"), [src(0x00A111)], "and its species skin");
        let acbs = npc.rec.first(b"ACBS").unwrap();
        assert_eq!(u16::from_le_bytes([acbs[14], acbs[15]]), 1 << 1, "skin and inventory are its own, not the template's");
    }

    fn zstring_of(d: &[u8]) -> String {
        String::from_utf8_lossy(d.split(|&b| b == 0).next().unwrap_or(&[])).into_owned()
    }

    #[test]
    fn every_race_maps_once_and_every_creature_race_has_a_template() {
        let mut seen = FxHashSet::default();
        for (sf, fo4) in RACES {
            assert!(seen.insert(*sf), "{sf} listed twice");
            assert!(HUMAN_RACES.contains(fo4) || *fo4 == MANNEQUIN_RACE || TEMPLATES.iter().any(|(r, _)| r == fo4), "{fo4} has no template");
        }
    }
}

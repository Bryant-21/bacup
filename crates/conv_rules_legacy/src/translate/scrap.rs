//! FO3/FNV MISC → FO4 scrap components (`CVPA`), so converted junk breaks down at a workbench.
//!
//! A quest item, a scripted item, a quest-prefixed EditorID, currency, keys/IDs and ammo-reloading stock
//! get none. Otherwise the item's FO4 counterpart (same display name, else same EditorID, in Fallout4.esm)
//! gives its components ([`FO4_PAIRS`], built from the masters' MISC data); an item without one derives
//! them from words in its name, EditorID and model ([`MATERIAL_RULES`]).

use conv_translate::driver::Cand;
use conv_translate::world::World;

use super::fields::{edit, Entry};
use super::lane_a::{eid, key, FO4_MASTER};

const QUEST_ITEM_FLAG: u32 = 0x400;

const C_ACID: u32 = 0x01FA8C;
const C_ADHESIVE: u32 = 0x01FAA5;
const C_ALUMINUM: u32 = 0x01FA91;
const C_ANTISEPTIC: u32 = 0x01FA96;
const C_ASBESTOS: u32 = 0x01FA97;
const C_BONE: u32 = 0x01FA98;
const C_CERAMIC: u32 = 0x01FA9A;
const C_CIRCUITRY: u32 = 0x01FA9B;
const C_CLOTH: u32 = 0x1223C7;
const C_CONCRETE: u32 = 0x05A0C4;
const C_COPPER: u32 = 0x01FA9C;
const C_CORK: u32 = 0x01FA9D;
const C_CRYSTAL: u32 = 0x01FA9F;
const C_FIBERGLASS: u32 = 0x01FAA1;
const C_GEARS: u32 = 0x01FAB0;
const C_GLASS: u32 = 0x01FAA4;
const C_GOLD: u32 = 0x01FAA6;
const C_LEAD: u32 = 0x01FAAD;
const C_LEATHER: u32 = 0x01FAAE;
const C_NUCLEARMATERIAL: u32 = 0x01FAB3;
const C_OIL: u32 = 0x01FAB4;
const C_PLASTIC: u32 = 0x01FAB7;
const C_RUBBER: u32 = 0x01FAB9;
const C_SCREWS: u32 = 0x03D294;
const C_SPRINGS: u32 = 0x01FABC;
const C_STEEL: u32 = 0x01FABD;
const C_WOOD: u32 = 0x01FAC2;

type Components = &'static [(u32, u32)];

/// (source EditorID, its Fallout4.esm counterpart, that counterpart's `CVPA`), generated from the FO3/FNV masters (DLC included)
/// and Fallout4.esm by English display name, else EditorID, of every non-quest MISC. An empty list is a counterpart that does not
/// scrap (caps, bobby pins).
#[rustfmt::skip]
const FO4_PAIRS: &[(&str, &str, Components)] = &[
    ("AbraxoCleaner", "AbraxoCleaner", &[(C_ACID, 1), (C_ANTISEPTIC, 2), (C_FIBERGLASS, 1)]),
    ("Ashtray", "Ashtray01", &[(C_CERAMIC, 1)]),
    ("Baseball01", "Baseball", &[(C_CORK, 2), (C_LEATHER, 1)]),
    ("BaseballGlove", "BaseballGlove", &[(C_LEATHER, 3)]),
    ("Basketball", "BasketBall01", &[(C_RUBBER, 3)]),
    ("BigPot", "BigPot", &[(C_STEEL, 3), (C_COPPER, 1)]),
    ("BoardCutting", "CuttingBoard", &[(C_WOOD, 2)]),
    ("BowlDog", "DogBowl", &[(C_PLASTIC, 2)]),
    ("Camera", "Camera", &[(C_GEARS, 2), (C_SPRINGS, 2), (C_CRYSTAL, 2)]),
    ("Caps001", "Caps001", &[]),
    ("Chessboard", "Chessboard", &[(C_WOOD, 2)]),
    ("Cigarette01", "Cigarette_Off01", &[(C_CLOTH, 1)]),
    ("CigaretteCarton", "CigaretteCarton", &[(C_PLASTIC, 2), (C_CLOTH, 4), (C_ASBESTOS, 2)]),
    ("CigarettePack", "CigarettePack", &[(C_PLASTIC, 1), (C_CLOTH, 2), (C_ASBESTOS, 1)]),
    ("Clipboard01", "Clipboard01", &[(C_SPRINGS, 1), (C_WOOD, 1)]),
    ("Clipboard02", "Clipboard_Prewar01", &[(C_SPRINGS, 2), (C_WOOD, 1)]),
    ("CoffeeKettle", "CoffeePot01", &[(C_PLASTIC, 1), (C_STEEL, 2), (C_ASBESTOS, 1)]),
    ("CuddlesToyCarUnnamed", "ToyCar", &[(C_SCREWS, 1), (C_WOOD, 2)]),
    ("DeathclawHand", "DeathclawHand", &[(C_BONE, 2), (C_LEATHER, 2)]),
    ("DinnerPlate01", "Plate_02_Dinner", &[(C_STEEL, 1)]),
    ("DLC04BogTeddyBear", "TeddyBear", &[(C_LEATHER, 1), (C_CLOTH, 3)]),
    ("DLC05AlienCrystal", "c_Crystal_scrap", &[(C_CRYSTAL, 1)]),
    ("DLC05ButtercupToy", "DN154_ButtercupToy", &[]),
    ("DrinkingGlass02", "Glass_Generic", &[(C_GLASS, 1)]),
    ("DuctTape", "DuctTape01", &[(C_ADHESIVE, 1), (C_CLOTH, 1)]),
    ("FFDCBrotherhoodDogtag", "BoS_Holotag", &[(C_STEEL, 1)]),
    ("Fork01", "Fork_02_StainlessSteel_Prewar", &[(C_STEEL, 1)]),
    ("GlassPitcher01", "GlassPitcher01", &[(C_GLASS, 3)]),
    ("Hammer01", "Hammer01_PreWar", &[(C_WOOD, 1), (C_STEEL, 2)]),
    ("HotPlate", "HotPlate", &[(C_CIRCUITRY, 2), (C_COPPER, 1), (C_SCREWS, 1)]),
    ("Lead", "c_Lead_scrap", &[(C_LEAD, 1)]),
    ("Lockpick", "BobbyPin", &[]),
    ("NVDLC01GoldBar", "MS07GoldBar", &[(C_GOLD, 10)]),
    ("Pencil01", "Pencil", &[(C_LEAD, 1), (C_WOOD, 1)]),
    ("Plate01", "PlateCeramic01_White_Dirty", &[(C_CERAMIC, 2)]),
    ("Plate02", "PlateCeramic01_Red_Dirty", &[(C_CERAMIC, 2)]),
    ("Plunger", "Plunger", &[(C_RUBBER, 2), (C_WOOD, 1)]),
    ("poolcueball", "PoolBallCue", &[(C_PLASTIC, 2)]),
    ("poolTriangle", "PoolTriangle", &[(C_WOOD, 2)]),
    ("PrewarMoney", "PrewarMoney", &[(C_CLOTH, 1)]),
    ("SensorModule", "SensorModule", &[(C_STEEL, 1), (C_CIRCUITRY, 5), (C_COPPER, 2)]),
    ("ShotGlass01", "ShotGlass01", &[(C_GLASS, 1)]),
    ("SkullBrahmin", "BrahminSkull", &[(C_BONE, 5)]),
    ("Spatula01", "Spatula", &[(C_RUBBER, 1), (C_STEEL, 1)]),
    ("SurgicalBonesaw01", "Bonesaw", &[(C_RUBBER, 1), (C_STEEL, 2)]),
    ("SurgicalScalpel01", "Scalpel", &[(C_STEEL, 1)]),
    ("SurgicalScissors01", "Scissors", &[(C_PLASTIC, 1), (C_STEEL, 2)]),
    ("SurgicalTweasers01", "Institute_Tweezers", &[(C_ALUMINUM, 1)]),
    ("TeddyBear01", "TeddyBear", &[(C_LEATHER, 1), (C_CLOTH, 3)]),
    ("TinCan01", "TinCan01", &[(C_STEEL, 2)]),
    ("TinCan02", "TinCan02", &[(C_ALUMINUM, 2)]),
    ("ToasterPostwar", "Toaster_01_Prewar", &[(C_SPRINGS, 2), (C_STEEL, 2)]),
    ("ToasterPrewar", "Toaster_01_Prewar", &[(C_SPRINGS, 2), (C_STEEL, 2)]),
    ("ToyCar", "ToyCar", &[(C_SCREWS, 1), (C_WOOD, 2)]),
    ("Turpentine", "Turpentine", &[(C_STEEL, 2), (C_ANTISEPTIC, 2)]),
    ("VMS01Fuel", "c_NuclearMaterial_scrap", &[(C_NUCLEARMATERIAL, 1)]),
    ("WonderGlue", "Wonderglue", &[(C_ADHESIVE, 2)]),
    ("Wrench01", "Wrench03", &[(C_STEEL, 2)]),
];

/// Words that keep an item whole: currency, access items, ammo-reloading stock, weapon parts (FO4's workbench would
/// break them down whenever a recipe needs a component), food and flesh.
const NO_SCRAP_WORDS: &[&str] = &[
    "cap", "caps", "money", "ncr", "denarius", "aureus", "chip", "chips", "token", "id", "pass", "key", "keycard",
    "case", "primer", "primers", "powder", "hull", "drained", "ammo", "carbine", "rifle", "pistol", "scope", "stock",
    "egg", "meat", "flour", "yeast", "blood", "ear", "finger", "organs", "brain", "mutilated", "severed",
];

/// First match wins: specific objects before bare materials. A keyword matches whole words.
#[rustfmt::skip]
const MATERIAL_RULES: &[(&[&str], Components)] = &[
    (&["scrap metal", "spare parts"], &[(C_STEEL, 3)]),
    (&["scrap electronics"], &[(C_CIRCUITRY, 2), (C_COPPER, 1)]),
    (&["fission battery", "battery"], &[(C_LEAD, 1), (C_ACID, 1)]),
    (&["light bulb", "bulb"], &[(C_GLASS, 1), (C_COPPER, 1)]),
    (&["bottle", "whiskey", "scotch"], &[(C_GLASS, 2)]),
    (&["glass", "jar", "pitcher", "syringe", "test tube"], &[(C_GLASS, 1)]),
    (&["mug", "gnome", "ceramic", "ashtray", "vase"], &[(C_CERAMIC, 2)]),
    (&["clipboard"], &[(C_SPRINGS, 1), (C_WOOD, 1)]),
    (&["inhaler"], &[(C_PLASTIC, 1)]),
    (&["hide", "pelt", "belt", "glove", "wallet"], &[(C_LEATHER, 2)]),
    (&["skull", "bone", "claw", "foreleg", "horn", "tooth"], &[(C_BONE, 2)]),
    (&["gland", "stinger"], &[(C_ACID, 1)]),
    (&["fishing pole", "fishing rod"], &[(C_GEARS, 2), (C_SPRINGS, 1), (C_WOOD, 1)]),
    (&["guitar"], &[(C_WOOD, 3), (C_STEEL, 1)]),
    (&["harmonica"], &[(C_STEEL, 1), (C_WOOD, 1)]),
    (&["crutch"], &[(C_ALUMINUM, 2), (C_RUBBER, 1)]),
    (&["brace"], &[(C_ALUMINUM, 1), (C_CLOTH, 1)]),
    (&["vacuum", "leaf blower", "wood chipper", "chipper"], &[(C_STEEL, 2), (C_GEARS, 1), (C_RUBBER, 1)]),
    (&["gas tank", "handbrake", "lawn mower", "mower", "blade", "lunchbox", "pressure cooker", "cooker"], &[(C_STEEL, 3)]),
    (&["pilot light", "nozzle", "gauge"], &[(C_COPPER, 1), (C_STEEL, 1)]),
    (&["conductor"], &[(C_COPPER, 2), (C_CERAMIC, 1)]),
    (&["paint gun"], &[(C_PLASTIC, 2), (C_SPRINGS, 1)]),
    (&["tubing", "tube", "hose"], &[(C_RUBBER, 2)]),
    (&["iron"], &[(C_STEEL, 2), (C_PLASTIC, 1)]),
    (&["detergent", "cleaner"], &[(C_ANTISEPTIC, 2)]),
    (&["whet stone", "whetstone", "paperweight", "stone"], &[(C_CONCRETE, 1)]),
    (&["rake", "broom", "shovel"], &[(C_WOOD, 1), (C_STEEL, 1)]),
    (&["timer", "clock", "watch"], &[(C_SPRINGS, 1), (C_GEARS, 1)]),
    (&["ophthalmoscope", "opthalmoscope", "microscope"], &[(C_GLASS, 1), (C_STEEL, 1)]),
    (&["satellite dish", "dish"], &[(C_ALUMINUM, 3), (C_CIRCUITRY, 1)]),
    (&["collar", "detonator", "component", "sensor", "module", "radio"], &[(C_CIRCUITRY, 1), (C_STEEL, 1)]),
    (&["widget", "gizmo", "doodad", "thingamabob", "thingamabon", "appliance", "contraption", "device", "mechanism", "imager", "tool"], &[(C_ALUMINUM, 1), (C_CIRCUITRY, 1)]),
    (&["crystal", "gemstone", "gem"], &[(C_CRYSTAL, 2)]),
    (&["canteen"], &[(C_ALUMINUM, 2)]),
    (&["fuel"], &[(C_OIL, 2)]),
    (&["ball"], &[(C_PLASTIC, 2)]),
    (&["toy", "truck", "rollerskate", "skate", "figure", "souvenir"], &[(C_PLASTIC, 2), (C_SCREWS, 1)]),
    (&["teddy", "bear", "doll"], &[(C_CLOTH, 3)]),
    (&["book", "journal", "diary", "magazine", "paper", "poster", "ticket", "note", "scripture", "sheet", "page", "card", "cards", "map", "underwear", "undies"], &[(C_CLOTH, 1)]),
    (&["pan", "pot", "spoon", "fork", "knife", "spork", "can", "tin", "plate", "forceps", "scalpel", "wrench", "hammer", "pipe", "chandelier"], &[(C_STEEL, 1)]),
    (&["steel", "metal", "iron"], &[(C_STEEL, 2)]),
    (&["aluminum", "aluminium"], &[(C_ALUMINUM, 2)]),
    (&["copper", "wire", "wiring"], &[(C_COPPER, 2)]),
    (&["wood", "wooden", "board"], &[(C_WOOD, 2)]),
    (&["plastic"], &[(C_PLASTIC, 2)]),
    (&["rubber", "tire"], &[(C_RUBBER, 2)]),
    (&["cloth", "rag", "fabric"], &[(C_CLOTH, 2)]),
    (&["leather"], &[(C_LEATHER, 2)]),
    (&["gold"], &[(C_GOLD, 1)]),
    (&["lead"], &[(C_LEAD, 1)]),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrapSource {
    Paired,
    Derived,
    Excluded,
    Unmatched,
}

pub fn misc_scrap_components(world: &World, c: &mut Cand) -> ScrapSource {
    if c.rec.sig != *b"MISC" {
        return ScrapSource::Excluded;
    }
    let editor_id = eid(c).unwrap_or_default();
    let name = c.rec.first(b"FULL").map(conv_translate::default::zstring).unwrap_or_default();
    let model = c.rec.first(b"MODL").map(conv_translate::default::zstring).unwrap_or_default();
    let scripted = c.rec.first(b"SCRI").is_some() || c.rec.first(b"VMAD").is_some();
    let (source, components) = components_for(&editor_id, &name, &model, c.rec.flags & QUEST_ITEM_FLAG != 0 || scripted);
    if components.is_empty() || c.rec.first(b"CVPA").is_some() {
        return source;
    }
    let mut data = Vec::with_capacity(components.len() * 8);
    let mut refs = Vec::with_capacity(components.len());
    for &(component, count) in components {
        refs.push((data.len() as u32, key(world, FO4_MASTER, component)));
        data.extend_from_slice(&component.to_le_bytes());
        data.extend_from_slice(&count.to_le_bytes());
    }
    edit(c, |entries| entries.push(Entry::fitted(b"CVPA", data, &refs)));
    source
}

pub fn components_for(editor_id: &str, name: &str, model: &str, quest_or_scripted: bool) -> (ScrapSource, Components) {
    if quest_or_scripted || is_quest_editor_id(editor_id) {
        return (ScrapSource::Excluded, &[]);
    }
    if let Some((_, _, components)) = FO4_PAIRS.iter().find(|(source, _, _)| source.eq_ignore_ascii_case(editor_id)) {
        return (ScrapSource::Paired, components);
    }
    let text = words(&[name, editor_id, model_stem(model)]);
    if NO_SCRAP_WORDS.iter().any(|w| has_word(&text, w)) {
        return (ScrapSource::Excluded, &[]);
    }
    match MATERIAL_RULES.iter().find(|(keys, _)| keys.iter().any(|k| has_word(&text, k))) {
        Some((_, components)) => (ScrapSource::Derived, components),
        None => (ScrapSource::Unmatched, &[]),
    }
}

/// Vanilla quest EditorID prefixes (`MQ04…`, `MS06…`, `VMS01…`, `xMS03…`, `CG01…`, freeform `FF…`): these items
/// are turned in or checked by quests even where the record lacks the quest-item flag.
fn is_quest_editor_id(editor_id: &str) -> bool {
    let lower = editor_id.to_ascii_lowercase();
    let rest = lower.strip_prefix(['v', 'x']).unwrap_or(&lower);
    let numbered = ["mq", "ms", "cg"].iter().any(|p| rest.strip_prefix(p).is_some_and(|tail| tail.starts_with(|ch: char| ch.is_ascii_digit())));
    numbered || lower.starts_with("ff")
}

fn model_stem(model: &str) -> &str {
    let file = model.rsplit(['\\', '/']).next().unwrap_or(model);
    file.split('.').next().unwrap_or(file)
}

fn words(parts: &[&str]) -> String {
    let mut out = String::from(" ");
    for part in parts {
        let mut prev_lower = false;
        for ch in part.chars() {
            if ch.is_ascii_alphabetic() {
                if ch.is_ascii_uppercase() && prev_lower {
                    out.push(' ');
                }
                out.push(ch.to_ascii_lowercase());
                prev_lower = ch.is_ascii_lowercase();
            } else {
                if !out.ends_with(' ') {
                    out.push(' ');
                }
                prev_lower = false;
            }
        }
        if !out.ends_with(' ') {
            out.push(' ');
        }
    }
    out
}

fn has_word(text: &str, word: &str) -> bool {
    text.contains(&format!(" {word} ")) || text.contains(&format!(" {word}s "))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn derive(editor_id: &str, name: &str, model: &str) -> (ScrapSource, Components) {
        components_for(editor_id, name, model, false)
    }

    #[test]
    fn unpaired_junk_derives_from_name_and_model() {
        assert_eq!(derive("NukaColaBottle", "Empty Nuka-Cola Bottle", "Clutter\\Junk\\SodaBottle01.NIF").1, &[(C_GLASS, 2)]);
        assert_eq!(derive("GeckoHide", "Gecko Hide", "clutter\\hides\\NVGeckohide.NIF").1, &[(C_LEATHER, 2)]);
        assert_eq!(derive("BurnedBook02", "Small Ruined Book", "Clutter\\Books\\BurnedBook02.NIF").1, &[(C_CLOTH, 1)]);
        assert_eq!(derive("SpareParts", "Scrap Metal", "Clutter\\Junk\\RobotThing.NIF").1, &[(C_STEEL, 3)]);
        assert_eq!(derive("PanCookingMetal", "Metal Cooking Pan", "").1, &[(C_STEEL, 1)]);
        assert_eq!(derive("Unknown", "Thing", "x.nif").0, ScrapSource::Unmatched);
        {
            assert_eq!(components_for("Crutch", "Crutch", "", true).0, ScrapSource::Excluded);
            assert_eq!(derive("MS06Pennies", "Antique Lincoln Coin Collection", "").0, ScrapSource::Excluded);
            assert_eq!(derive("VMS08PlansItem", "Monorail Sabotage Plans", "").0, ScrapSource::Excluded);
            assert_eq!(derive("FFEC09OfficerID", "Experimental Rho ID", "").0, ScrapSource::Excluded);
            assert_eq!(derive("NCRMoney5", "$5 NCR", "").0, ScrapSource::Excluded);
            assert_eq!(derive("CounterfeitCaps", "Counterfeit Bottle Cap", "").0, ScrapSource::Excluded);
            assert_eq!(derive("Case308", "Case, .308", "").0, ScrapSource::Excluded);
            assert_eq!(derive("PrimerShotshell", "Primer, Shotshell", "").0, ScrapSource::Excluded);
            assert_eq!(derive("GeckoEgg", "Gecko Egg", "").0, ScrapSource::Excluded);
        }
    }

    #[test]
    fn misc_gets_cvpa_rows_on_fallout4_components() {
        use conv_core::plugin::Plugin;
        use conv_translate::default::Decoder;
        use conv_translate::world::RunConfig;
        use std::sync::Arc;

        let world = World::new(RunConfig { source_game: "fnv".into(), target_game: "fo4".into(), output_plugin: "FalloutNV.esm".into(), target_localized: false }, Arc::new(Plugin::from_records("FalloutNV.esm", &[], &[]).unwrap()), false, Default::default(), vec![], vec![]).unwrap();
        let misc = |flags: u32| conv_core::plugin::Rec {
            sig: *b"MISC",
            form_id: 0x800,
            flags,
            version_control: 0,
            form_version: 15,
            version2: 0,
            subs: vec![
                conv_core::plugin::Sub { sig: *b"EDID", data: b"Crutch\0".to_vec() },
                conv_core::plugin::Sub { sig: *b"FULL", data: b"Crutch\0".to_vec() },
                conv_core::plugin::Sub { sig: *b"DATA", data: [5u32.to_le_bytes(), 2f32.to_le_bytes()].concat() },
            ],
        };
        let run = |rec: conv_core::plugin::Rec| {
            let decoded = Decoder::new(&world).decode(&world, &rec);
            let mut c = Cand::new(decoded.trec.key, decoded.trec, decoded.kinds);
            (misc_scrap_components(&world, &mut c), c)
        };
        let (source, c) = run(misc(0));
        assert_eq!(source, ScrapSource::Derived);
        let at = c.rec.position(b"CVPA").expect("CVPA");
        assert_eq!(c.rec.subs[at].data, [C_ALUMINUM.to_le_bytes(), 2u32.to_le_bytes(), C_RUBBER.to_le_bytes(), 1u32.to_le_bytes()].concat());
        let fo4 = world.names.get(FO4_MASTER).unwrap();
        assert_eq!(c.rec.sites.iter().filter(|s| s.sub == at as u32 && matches!(s.kind, conv_translate::site::SiteKind::FormRef(k) if k.plugin == fo4)).count(), 2);

        let (source, c) = run(misc(QUEST_ITEM_FLAG));
        assert_eq!(source, ScrapSource::Excluded);
        assert!(c.rec.position(b"CVPA").is_none());
    }

}

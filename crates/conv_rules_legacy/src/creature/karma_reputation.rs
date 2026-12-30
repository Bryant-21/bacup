//! The converted FNV reputations and karma for Fusion Framework's reputation module
//! (`F4SE/Plugins/FusionFramework/Reputation/<plugin>.json`, schema `docs/reputation-catalog.schema.json`). Each source REPU is a
//! fame/infamy faction stored on the actor-value block `translate::reputation` wrote (fame at the REPU's mapped AVIF, the rest at
//! fixed offsets); the FACTs whose `WMI1` names the REPU are its crime factions (FNV fReputationMajorCrimeNeg / MinorCrimeNeg:
//! 30 / 2 infamy). The converted `AVKarma` is kept equal to global karma. Kill karma: each converted actor's own karma (`ACBS`)
//! that gives it an alignment, which actors were creatures, and the game's kill rates; an FO3 run also brings FO3's karma titles
//! (the framework's default titles are FNV's).

use std::path::{Path, PathBuf};

use conv_core::error::ConversionError;
use conv_core::plugin::Plugin;
use conv_core::world::World as Out;
use conv_translate::default::zstring;
use serde_json::{Map, Value, json};

use super::catalog_key;
use crate::translate::Family;
use crate::translate::reputation::{slot_source, CRIME_FACTIONS, FAME, FAME_PCT, INFAMY, INFAMY_PCT, THRESHOLD_MIXED};

pub const KARMA_REPUTATION_DIR: &str = "F4SE/Plugins/FusionFramework/Reputation";
const LEGACY_KARMA_REPUTATION_DIR: &str = "F4SE/Plugins/B21_KarmaReputation";
const MAJOR_CRIME_INFAMY: f32 = 30.0;
const MINOR_CRIME_INFAMY: f32 = 2.0;
/// fKarmaModStealing, the same in FNV and FO3: every theft costs it, seen or not.
const STEALING_KARMA: f32 = -5.0;
/// FNV / FO3 `ACBS`: karma (f32) at 16, template flags (u16) at 22; "Use Traits" takes the karma from `TPLT`.
const ACBS_KARMA: usize = 16;
const ACBS_TEMPLATE_FLAGS: usize = 22;
const USE_TRAITS: u16 = 0x0001;
/// fAlignGoodMinKarma / fAlignEvilMaxKarma: karma inside (-250, 250) is neutral, which an absent entry also reads as.
const ALIGNED: f32 = 250.0;

/// Kill karma by the victim's alignment (the catalog's `kill_karma`). FNV: fKarmaModMurderingVeryGoodNPC -100, GoodNPC -50,
/// NonEvilNPC 0, NonEvilCreature 0, fKarmaModKillingEvilActor 100; a very evil kill also pays 100 (FNV leaves
/// fKarmaModKillingVeryEvilActor at its 2.0 default). FO3: NonEvilNPC -100, NonEvilCreature -25, and only a very evil victim pays
/// fKarmaModKillingEvilActor 100.
fn kill_karma(family: Family) -> Value {
    match family {
        Family::Fnv => json!({ "very_good": -100, "good": -50, "neutral": 0, "evil": 100, "very_evil": 100, "creature": 0 }),
        _ => json!({ "very_good": -100, "good": -100, "neutral": -100, "evil": 0, "very_evil": 100, "creature": -25 }),
    }
}

/// FO3's sKarmicTitle* per level: GECK.exe's defaults for 1-20, Broken Steel's for 21-30.
const FO3_KARMA_TITLES: [[&str; 30]; 3] = [
    [
        "Vault Guardian", "Vault Martyr", "Sentinel", "Defender", "Dignitary", "Peacekeeper", "Ranger of the Wastes", "Protector",
        "Urban Avenger", "Exemplar", "Capitol Crusader", "Paladin", "Vault Legend", "Ambassador of Peace", "Urban Legend",
        "Hero of the Wastes", "Paragon", "Wasteland Savior", "Saint", "Last, Best Hope of Humanity", "Restorer of Faith",
        "Model of Selflessness", "Shepherd", "Friend of the People", "Champion of Justice", "Symbol of Order",
        "Herald of Tranquility", "Lightbringer", "Earthly Angel", "Messiah",
    ],
    [
        "Vault Dweller", "Vault Renegade", "Seeker", "Wanderer", "Citizen", "Adventurer", "Vagabond of the Wastes", "Mercenary",
        "Urban Ranger", "Observer", "Capitol Councilor", "Keeper", "Vault Descendant", "Pinnacle of Survival", "Urban Myth",
        "Strider of the Wastes", "Beholder", "Wasteland Watcher", "Super-Human", "Paradigm of Humanity", "Soldier of Fortune",
        "Profiteer", "Egocentric", "Loner", "Hero for Hire", "Model of Apathy", "Person of Refinement", "Moneygrubber",
        "Gray Stranger", "True Mortal",
    ],
    [
        "Vault Delinquent", "Vault Outlaw", "Opportunist", "Plunderer", "Fat Cat", "Marauder", "Pirate of the Wastes", "Reaver",
        "Urban Invader", "Ne'er-do-well", "Capitol Crimelord", "Defiler", "Vault Boogeyman", "Harbinger of War",
        "Urban Superstition", "Villain of the Wastes", "Fiend", "Wasteland Destroyer", "Evil Incarnate", "Scourge of Humanity",
        "Architect of Doom", "Bringer of Sorrow", "Deceiver", "Consort of Discord", "Stuff of Nightmares", "Agent of Chaos",
        "Instrument of Ruin", "Soultaker", "Demon's Spawn", "Devil",
    ],
];

pub struct KarmaReputationOutput {
    pub catalog: Value,
    plugin: String,
}

impl KarmaReputationOutput {
    pub fn path(mod_path: &Path, plugin: &str) -> PathBuf {
        mod_path.join(KARMA_REPUTATION_DIR).join(format!("{plugin}.json"))
    }

    pub fn write(&self, mod_path: &Path) -> Result<(), ConversionError> {
        let path = Self::path(mod_path, &self.plugin);
        let _ = std::fs::remove_file(mod_path.join(LEGACY_KARMA_REPUTATION_DIR).join(format!("{}.json", self.plugin)));
        std::fs::create_dir_all(path.parent().unwrap()).map_err(ConversionError::external)?;
        std::fs::write(path, serde_json::to_vec_pretty(&self.catalog).map_err(ConversionError::external)?).map_err(ConversionError::external)
    }
}

pub fn faction_id(editor_id: &str) -> String {
    editor_id.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '_').map(|c| c.to_ascii_lowercase()).collect()
}

pub fn prepare(family: Family, out: &Out) -> Option<KarmaReputationOutput> {
    let source = out.source.as_ref()?;
    let target_is = |key, sig: &[u8; 4]| out.is_target_plugin(key) && out.target_raw(key).and_then(|r| out.target_record(r)).is_some_and(|r| r.sig == *sig);
    let mut crime_factions: Vec<(u32, String)> = Vec::new();
    for &raw in source.form_ids(b"FACT") {
        let Some(rec) = source.read(raw) else { continue };
        let Some(link) = rec.first(b"WMI1").and_then(|d| d.get(..4)).map(|d| u32::from_le_bytes(d.try_into().unwrap())) else { continue };
        if let Some(target) = out.map_source(out.source_key(raw)).filter(|t| target_is(*t, b"FACT")) {
            crime_factions.push((link, catalog_key(out, target)));
        }
    }
    let mut factions = Vec::new();
    for &raw in source.form_ids(b"REPU") {
        let Some(rec) = source.read(raw) else { continue };
        let editor_id = rec.first(b"EDID").map(zstring).unwrap_or_default();
        let Some(fame) = out.map_source(out.source_key(raw)).filter(|t| target_is(*t, b"AVIF")) else { continue };
        let maximum = rec.first(b"DATA").and_then(|d| d.get(..4)).map(|d| f32::from_le_bytes(d.try_into().unwrap())).unwrap_or(0.0);
        if editor_id.is_empty() || maximum <= 0.0 {
            continue;
        }
        let repu = out.source_key(raw);
        let plugin = out.name(repu).to_string();
        let at = |slot: usize| match slot {
            FAME => catalog_key(out, fame),
            _ => out
                .plugin_id(&slot_source(&plugin, slot))
                .and_then(|synthetic| out.map_source(conv_core::world::FormKey { plugin: synthetic, local: repu.local }))
                .map_or_else(|| format!("missing reputation slot {slot} of {plugin}"), |key| catalog_key(out, key)),
        };
        let name = rec.first(b"FULL").map(zstring).filter(|n| !n.is_empty()).unwrap_or_else(|| editor_id.clone());
        let crimes: Vec<&String> = crime_factions.iter().filter(|(link, _)| source_raw_matches(out, *link, raw)).map(|(_, key)| key).collect();
        let mut faction = json!({
            "id": faction_id(&editor_id),
            "name": name,
            "model": "fame_infamy",
            "maximum": maximum,
            "actor_values": {
                "fame": at(FAME), "infamy": at(INFAMY),
                "threshold_mixed": at(THRESHOLD_MIXED), "threshold_good": at(THRESHOLD_MIXED + 1), "threshold_bad": at(THRESHOLD_MIXED + 2),
                "fame_pct": at(FAME_PCT), "infamy_pct": at(INFAMY_PCT),
            },
            "note": format!("FNV REPU {editor_id}; crime factions also listed in {}", at(CRIME_FACTIONS)),
        });
        if !crimes.is_empty() {
            faction["crime_factions"] = json!(crimes);
            faction["crime_violent"] = json!(-MAJOR_CRIME_INFAMY);
            faction["crime_nonviolent"] = json!(-MINOR_CRIME_INFAMY);
        }
        factions.push(faction);
    }
    let karma: Vec<String> = out
        .target_form_ids(b"AVIF")
        .into_iter()
        .filter_map(|raw| out.target_record(raw).filter(|r| r.first(b"EDID").map(zstring).as_deref() == Some("AVKarma")).map(|_| out.target_key(raw)))
        .filter(|key| out.is_target_plugin(*key))
        .map(|key| catalog_key(out, key))
        .collect();
    let mut actor_karma = Map::new();
    let mut creatures = Vec::new();
    for sig in [b"NPC_", b"CREA"] {
        for &raw in source.form_ids(sig) {
            let Some(target) = out.map_source(out.source_key(raw)).filter(|t| target_is(*t, b"NPC_")) else { continue };
            let key = catalog_key(out, target);
            let value = own_karma(source, raw);
            if value.abs() >= ALIGNED {
                actor_karma.insert(key.clone(), json!(value));
            }
            if sig == b"CREA" {
                creatures.push(key);
            }
        }
    }
    if factions.is_empty() && karma.is_empty() && actor_karma.is_empty() && creatures.is_empty() {
        return None;
    }
    let plugin = out.target.name.clone();
    let group = match family {
        Family::Fnv => "Fallout: New Vegas",
        _ => "Fallout 3",
    };
    let mut catalog = json!({ "plugin": plugin, "group": group, "factions": factions, "kill_karma": kill_karma(family) });
    if !karma.is_empty() {
        catalog["karma_actor_values"] = json!(karma);
    }
    if !actor_karma.is_empty() {
        catalog["actor_karma"] = Value::Object(actor_karma);
    }
    if !creatures.is_empty() {
        catalog["creatures"] = json!(creatures);
    }
    // FO3.esm needs FNV.esm: one rule covers both, two would charge a theft twice.
    // shortcut: an evil owner's things cost no karma in FNV/FO3 (4% of owned things); the game's count doesn't name the owner.
    if family == Family::Fnv {
        catalog["stats"] = json!([{ "stat": "Items Stolen", "karma": STEALING_KARMA }]);
    }
    if family == Family::Fo3 {
        let [good, neutral, evil] = FO3_KARMA_TITLES;
        catalog["karma_titles"] = json!({ "good": good, "neutral": neutral, "evil": evil });
    }
    Some(KarmaReputationOutput { catalog, plugin })
}

/// An actor's karma, through its "Use Traits" templates while they are NPC_ / CREA records of the source (a leveled or
/// master template keeps the actor's own).
fn own_karma(source: &Plugin, mut raw: u32) -> f32 {
    // Template chains are a few links long; a cycle in broken data stops here.
    for _ in 0..16 {
        let Some(rec) = source.read(raw) else { return 0.0 };
        let Some(acbs) = rec.first(b"ACBS").filter(|d| d.len() >= ACBS_TEMPLATE_FLAGS + 2) else { return 0.0 };
        let own = f32::from_le_bytes(acbs[ACBS_KARMA..ACBS_KARMA + 4].try_into().unwrap());
        let flags = u16::from_le_bytes(acbs[ACBS_TEMPLATE_FLAGS..ACBS_TEMPLATE_FLAGS + 2].try_into().unwrap());
        let template = rec.first(b"TPLT").and_then(|d| d.get(..4)).map(|d| u32::from_le_bytes(d.try_into().unwrap()));
        match template.filter(|&t| flags & USE_TRAITS != 0 && source.read(t).is_some_and(|r| r.sig == *b"NPC_" || r.sig == *b"CREA")) {
            Some(next) => raw = next,
            None => return own,
        }
    }
    0.0
}

fn source_raw_matches(out: &Out, link: u32, repu: u32) -> bool {
    out.source_key(link) == out.source_key(repu)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use conv_core::plugin::{Rec, Sig, Sub};
    use conv_core::world::FormKey;

    use super::*;

    fn rec(sig: &Sig, id: u32, subs: Vec<(&Sig, Vec<u8>)>) -> Rec {
        Rec { sig: *sig, form_id: id, flags: 0, version_control: 0, form_version: 0, version2: 0, subs: subs.into_iter().map(|(s, d)| Sub { sig: *s, data: d }).collect() }
    }

    fn actor(sig: &Sig, id: u32, karma: f32, template: Option<u32>) -> Rec {
        let mut acbs = vec![0; 24];
        acbs[ACBS_KARMA..ACBS_KARMA + 4].copy_from_slice(&karma.to_le_bytes());
        let mut subs = vec![(b"ACBS", acbs)];
        if let Some(template) = template {
            subs[0].1[ACBS_TEMPLATE_FLAGS] = USE_TRAITS as u8;
            subs.push((b"TPLT", template.to_le_bytes().to_vec()));
        }
        rec(sig, id, subs)
    }

    fn catalog(family: Family) -> Value {
        let source = Arc::new(
            Plugin::from_records("FalloutNV.esm", &[], &[
                actor(b"NPC_", 0x1001, -800.0, None),
                actor(b"NPC_", 0x1002, 0.0, Some(0x1001)),
                actor(b"CREA", 0x1003, 0.0, None),
                actor(b"NPC_", 0x1004, 100.0, None),
            ])
            .unwrap(),
        );
        let target = Plugin::from_records("Converted.esm", &[], &(0x2001..=0x2004).map(|id| rec(b"NPC_", id, vec![])).collect::<Vec<_>>()).unwrap();
        let mut w = Out::new(target, Vec::new(), Some(source));
        let (sp, tp) = (w.intern("FalloutNV.esm"), w.intern("Converted.esm"));
        for s in 0x1001..=0x1004 {
            w.add_mapping(FormKey { plugin: sp, local: s }, FormKey { plugin: tp, local: s + 0x1000 });
        }
        prepare(family, &w).unwrap().catalog
    }

    #[test]
    fn kill_karma_carries_each_aligned_actor_its_creatures_and_the_games_rates() {
        let fnv = catalog(Family::Fnv);
        assert_eq!(fnv["actor_karma"], json!({ "002001:Converted.esm": -800.0, "002002:Converted.esm": -800.0 }), "Use Traits takes the template's karma; neutral is left out");
        assert_eq!(fnv["creatures"], json!(["002003:Converted.esm"]));
        assert_eq!(fnv["kill_karma"]["good"], json!(-50));
        assert!(fnv.get("karma_titles").is_none(), "FNV's titles are the runtime default");
        assert_eq!(fnv["stats"], json!([{ "stat": "Items Stolen", "karma": -5.0 }]));

        let fo3 = catalog(Family::Fo3);
        assert_eq!(fo3["kill_karma"]["creature"], json!(-25));
        assert!(fo3.get("stats").is_none(), "FNV.esm is loaded with FO3.esm and already charges a theft");
        assert_eq!(fo3["karma_titles"]["evil"][0], json!("Vault Delinquent"));
        assert_eq!(fo3["karma_titles"]["good"][29], json!("Messiah"));
    }
}

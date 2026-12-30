//! The standalone B21 mods (the ones split out of Tales, plus vehicles, dual wield and holsters): which ones BACUP
//! installs beside a conversion, and their settings in Configure Features.
//!
//! A mod's settings page is read from its shipped `<Mod>.toml`: keys carry Hungarian prefixes (`b`/`i`/`f`/`s`), and
//! the comment above a key is its help, which may name a range (`1-8`), choices (`a|b|c`) or numbered choices
//! (`0 = Off, 1 = On`). Tables without prefixed keys are free-form rows and are carried whole.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use regex::Regex;
use toml_edit::{DocumentMut, Item, Table, Value};

use crate::model::tales_config::{Choice, Group, Page, Schema, Setting, apply_edits, carry_forward};

pub struct SplitMod {
    pub name: &'static str,
    pub label: &'static str,
    pub description: &'static str,
    /// The pairs' source games (`companions::companion_source`) whose conversions need it, so it installs with them
    /// whatever the pick: the Tales ESM masters B21_CND ("fo76"); B21_Vehicles drives the vehicles a Starfield conversion ships.
    pub required_by: &'static [&'static str],
}

const fn split(name: &'static str, label: &'static str, description: &'static str) -> SplitMod {
    SplitMod { name, label, description, required_by: &[] }
}

pub const SPLIT_MODS: [SplitMod; 12] = [
    SplitMod {
        name: "B21_CND",
        label: "Equipment Condition",
        description: "Weapon and armor condition, wear and repair kits.",
        required_by: &["fo76"],
    },
    split("B21_Legendary", "Legendary Enemies and Gear", "Multi-star legendary enemies, weapons and armor."),
    split("B21_Respawn", "Death and Respawn", "Death bag, respawn at map markers, downed state and revives."),
    split("B21_Teams", "Companion Team", "A lead companion plus light companions as one team."),
    split("B21_Challenges", "Challenges", "Daily, weekly and exploration challenges."),
    split("B21_FoodSpoilage", "Food Spoilage", "Food spoils over time; fridges and freezers slow it."),
    split("B21_ItemLevels", "Item Levels", "Weapons and armor roll a level that scales their stats."),
    split("B21_Transmog", "Outfits over Armor", "Show outfits over worn armor."),
    SplitMod {
        name: "B21_Vehicles",
        label: "Drivable Vehicles",
        description: "Drivable cars, and the vehicles of converted games (Starfield's REV-8 rover).",
        required_by: &["starfield"],
    },
    split("B21_DualWield", "Dual Wield", "Any weapon in either hand, each with its own trigger."),
    split("B21_Holsters", "Holstered Weapons", "Holstered and favorited weapons show on the body in third person."),
    split("B21_DestructibleWorld", "Destructible World", "Vehicles and explosions break fences, signs, poles and more, the converted games' too."),
];

/// Fusion Framework's `FusionFramework.toml`: one new-game start for the whole load order and the switched engine
/// fixes (`[Fixes]`), offered once whatever mods are picked.
pub const FRAMEWORK: &str = "FusionFramework";
pub const FRAMEWORK_PAGE: &str = "Fusion Framework";
pub const VANILLA_START: (&str, &str) = ("vanilla", "Fallout 4 (Vault 111)");
/// A start id, its label, and the mod that registers it.
pub const STARTS: [(&str, &str, &str); 7] = [
    ("tales.vault76", "Fallout 76 (Vault 76)", "B21_TalesFromAppalachia"),
    ("legends.fnv", "Fallout: New Vegas", "B21_LegendsOfTheWasteland"),
    ("legends.fo3", "Fallout 3", "B21_LegendsOfTheWasteland"),
    ("northernfables.skyrim", "Skyrim", "B21_NorthernFables"),
    ("imperialcity.oblivion", "Oblivion", "B21_ImperialCity"),
    ("folon.london", "Fallout: London", "B21_LondonImmigration"),
    ("tothestars.starfield", "Starfield", "B21_ToTheStars"),
];

/// A BACUP build stages the framework as `mods/fusion-framework-fo4`; a checkout keeps it in the private repo.
pub fn framework_root(app_root: &Path) -> PathBuf {
    let mods = app_root.join("mods");
    let root = mods.join("fusion-framework-fo4");
    if source_vfs::is_file(&root.join(format!("{FRAMEWORK}.toml"))) { root } else { mods.join("fusion-framework-fo4") }
}

pub fn framework_template_path(app_root: &Path) -> PathBuf {
    framework_root(app_root).join(format!("{FRAMEWORK}.toml"))
}

/// The framework ships these on auto (on only with Tales); every conversion had them on while they were the B21_Stash and B21_PowerArmor mods.
const CONVERSION_FRAMEWORK_DEFAULTS: [&str; 2] = ["Stash/sSharedStash", "PowerArmor/sChassisStorage"];

/// The framework's TOML with the conversion's defaults: the page's defaults and the install's template.
pub fn framework_template(app_root: &Path) -> Option<String> {
    let text = read_text(&framework_template_path(app_root))?;
    Some(with_conversion_defaults(&text))
}

fn with_conversion_defaults(template: &str) -> String {
    let edits = CONVERSION_FRAMEWORK_DEFAULTS.map(|id| (id.to_owned(), "on".to_owned()));
    apply_edits(template, &edits, &schema_from_toml(FRAMEWORK_PAGE, template))
}

/// FusionPapyrus's `FusionPapyrus.toml`: the Papyrus engine fixes and the experimental VM switches, offered with the
/// framework (FusionPapyrus installs wherever FusionFramework does).
pub const PAPYRUS: &str = "FusionPapyrus";
pub const PAPYRUS_PAGE: &str = "Fusion Papyrus";

/// A BACUP build stages it as `mods/fusion-papyrus-fo4`; a checkout keeps it in the private repo.
pub fn papyrus_template_path(app_root: &Path) -> PathBuf {
    let mods = app_root.join("mods");
    let staged = mods.join("fusion-papyrus-fo4").join(format!("{PAPYRUS}.toml"));
    if source_vfs::is_file(&staged) { staged } else { mods.join("fusion-papyrus-fo4").join(format!("{PAPYRUS}.toml")) }
}

/// The framework page: `vanilla` plus the starts whose mod is in `start_mods`, and the `[Fixes]` switches.
pub fn framework_schema(template: &str, start_mods: &[String]) -> Schema {
    let mut schema = schema_from_toml(FRAMEWORK_PAGE, template);
    let rows = schema.pages.iter_mut().flat_map(|page| &mut page.groups).flat_map(|group| &mut group.settings);
    for row in rows.filter(|row| row.section == "AlternateStart" && row.key == "sStart") {
        row.label = "New game start".into();
        row.choices.retain_mut(|choice| {
            let known = std::iter::once((VANILLA_START.0, VANILLA_START.1, ""))
                .chain(STARTS)
                .find(|(id, ..)| *id == choice.value);
            let Some((_, label, module)) = known else { return false };
            choice.label = label.to_owned();
            module.is_empty() || start_mods.iter().any(|name| name == module)
        });
    }
    schema
}

/// Pending edits share the project's edits map as `<Mod>:<Section>/<key>`.
pub fn edit_prefix(name: &str) -> String {
    format!("{name}:")
}

pub fn config_relative_path(name: &str) -> String {
    format!("F4SE/Plugins/{name}.toml")
}

/// The shipped TOML a BACUP build (or a checkout) bundles beside the mod's payload.
pub fn template_path(app_root: &Path, name: &str) -> PathBuf {
    app_root.join("mods").join(name).join(format!("{name}.toml"))
}

pub fn read_text(path: &Path) -> Option<String> {
    let bytes = source_vfs::read(path).ok()?;
    let body = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(&bytes);
    Some(String::from_utf8(body.to_vec()).ok()?.replace("\r\n", "\n"))
}

/// Whether the mod installs: picked, or required by the conversion's source game (`fo76`, `fnv`, ...).
pub fn installs(module: &SplitMod, excluded: &[String], source: &str) -> bool {
    required(module, source) || !excluded.iter().any(|name| name.eq_ignore_ascii_case(module.name))
}

pub fn required(module: &SplitMod, source: &str) -> bool {
    module.required_by.iter().any(|game| game.eq_ignore_ascii_case(source))
}

fn regexes() -> &'static (Regex, Regex, Regex) {
    static REGEXES: OnceLock<(Regex, Regex, Regex)> = OnceLock::new();
    REGEXES.get_or_init(|| {
        (
            Regex::new(r"\((-?\d+(?:\.\d+)?)\s*-\s*(-?\d+(?:\.\d+)?)\)|\b(-?\d+(?:\.\d+)?)-(-?\d+(?:\.\d+)?)\b").unwrap(),
            // Values may be dotted ids (`tales.vault76`); a dot must be followed by a letter, so `a|b. Next` ends at b.
            Regex::new(r"\b[a-z][a-z0-9]*(?:\.[a-z][a-z0-9]*)*(?:\|[a-z][a-z0-9]*(?:\.[a-z][a-z0-9]*)*)+\b").unwrap(),
            Regex::new(r"\b(\d+) = ([A-Za-z][A-Za-z ]*?)\s*(?:[,.:(]|$)").unwrap(),
        )
    })
}

/// `CompanionHUD` -> `Companion HUD`, `Rank1Health` -> `Rank 1 health`.
fn humanize(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::new();
    for (index, &c) in chars.iter().enumerate() {
        let previous = index.checked_sub(1).map(|i| chars[i]);
        let next_lower = chars.get(index + 1).is_some_and(char::is_ascii_lowercase);
        let word_start = c.is_ascii_uppercase() && previous.is_some_and(|p| p.is_ascii_lowercase() || p.is_ascii_digit());
        let digit_start = c.is_ascii_digit() && previous.is_some_and(|p| p.is_ascii_alphabetic());
        if word_start || digit_start {
            out.push(' ');
        }
        out.push(if c.is_ascii_uppercase() && next_lower && index > 0 { c.to_ascii_lowercase() } else { c });
    }
    let mut chars = out.chars();
    chars.next().map(|first| first.to_uppercase().chain(chars).collect()).unwrap_or_default()
}

fn comment(item_prefix: Option<&str>) -> String {
    let lines = item_prefix.unwrap_or("").lines().map(str::trim).filter(|line| line.starts_with('#'));
    lines.map(|line| line.trim_start_matches('#').trim()).collect::<Vec<_>>().join(" ")
}

fn render(value: &Value) -> Option<String> {
    match value {
        Value::Boolean(b) => Some(if *b.value() { "1" } else { "0" }.to_owned()),
        Value::Integer(i) => Some(i.value().to_string()),
        Value::Float(f) => Some(f.value().to_string()),
        Value::String(s) => Some(s.value().clone()),
        _ => None,
    }
}

fn prefixed(key: &str) -> Option<char> {
    let mut chars = key.chars();
    let prefix = chars.next()?;
    (matches!(prefix, 'b' | 'i' | 'f' | 's') && chars.next()?.is_ascii_uppercase()).then_some(prefix)
}

fn setting(section: &str, key: &str, value: &Value, help: String) -> Option<Setting> {
    let prefix = prefixed(key)?;
    let default = render(value)?;
    let (range, choices, numbered) = regexes();
    let mut row = Setting {
        section: section.to_owned(),
        key: key.to_owned(),
        label: humanize(&key[1..]),
        help: help.clone(),
        kind: String::new(),
        default: default.clone(),
        min: 0.0,
        max: 0.0,
        step: 1.0,
        applies: String::new(),
        choices: Vec::new(),
        selects: String::new(),
    };
    match prefix {
        'b' => row.kind = "toggle".into(),
        'i' if numbered.captures_iter(&help).count() >= 2 => {
            row.kind = "choice".into();
            row.choices = numbered
                .captures_iter(&help)
                .map(|c| Choice { value: c[1].to_owned(), label: c[2].trim().to_owned() })
                .collect();
        }
        'i' | 'f' => {
            row.kind = if prefix == 'i' { "int" } else { "float" }.into();
            let current = default.parse::<f64>().unwrap_or(0.0);
            let bounds = range.captures(&help).and_then(|c| {
                let low = c.get(1).or(c.get(3))?.as_str().parse::<f64>().ok()?;
                let high = c.get(2).or(c.get(4))?.as_str().parse::<f64>().ok()?;
                (low < high).then_some((low, high))
            });
            let (min, max) = bounds.unwrap_or((0.0, if prefix == 'i' { 100f64 } else { 10.0 }.max(current * 4.0)));
            row.min = min.min(current);
            row.max = max.max(current);
            row.step = if prefix == 'i' { 1.0 } else { 0.01 };
        }
        _ if key.ends_with("Key") && default.contains(',') => row.kind = "key".into(),
        _ => match choices.find(&help) {
            Some(found) => {
                row.kind = "choice".into();
                row.choices = found
                    .as_str()
                    .split('|')
                    .map(|value| Choice { value: value.to_owned(), label: humanize(value) })
                    .collect();
            }
            None => row.kind = "text".into(),
        },
    }
    Some(row)
}

pub fn schema_from_toml(label: &str, text: &str) -> Schema {
    let mut groups = Vec::new();
    let mut tables = Vec::new();
    let Ok(doc) = text.parse::<DocumentMut>() else { return Schema { pages: Vec::new(), tables } };
    for (section, item) in doc.as_table().iter() {
        let Some(table) = item.as_table() else { continue };
        let rows: Vec<Setting> = table
            .iter()
            .filter_map(|(key, item)| {
                let value = item.as_value()?;
                let help = comment(table.key(key).and_then(|k| k.leaf_decor().prefix()).and_then(|p| p.as_str()));
                setting(section, key, value, help)
            })
            .collect();
        if rows.is_empty() {
            if !is_empty(table) {
                tables.push(section.to_owned());
            }
            continue;
        }
        groups.push(Group { title: humanize(section), settings: rows });
    }
    let pages = if groups.is_empty() {
        Vec::new()
    } else {
        vec![Page { title: label.to_owned(), icon: "\u{f1de}".to_owned(), groups }]
    };
    Schema { pages, tables }
}

fn is_empty(table: &Table) -> bool {
    table.iter().all(|(_, item)| matches!(item, Item::None))
}

/// The mod's TOML after install: shipped template, then the deployed values, then the pending edits.
pub fn install_text(template: &str, deployed: Option<&str>, edits: &[(String, String)], schema: &Schema) -> String {
    apply_edits(&carry_forward(deployed, Some(template), schema), edits, schema)
}

pub fn write_install_config(
    data_dir: &Path,
    name: &str,
    template: &str,
    label: &str,
    edits: &[(String, String)],
) -> io::Result<PathBuf> {
    let path = data_dir.join(config_relative_path(name));
    let deployed = read_text(&path);
    let schema = schema_from_toml(label, template);
    let text = install_text(template, deployed.as_deref(), edits, &schema);
    if let Some(parent) = path.parent() {
        crate::util::named_fs::create_dir_all(parent)?;
    }
    crate::util::named_fs::write(&path, text)?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    const RESPAWN: &str = r#"# header
[Respawn]
# Applies at the next death. 0 = Off (Fallout 4 death), 1 = On, 2 = Activities only: respawn only while another mod
# reports an activity.
iMode = 1
# Drop settings apply at the next death.
bDropJunk = true
# Light slots beside the lead, 1-8.
iLightCompanionSlots = 5
# An enemy's chance in percent.
fBaseChance = 1.0
# realistic|cartoon|hudtint|silhouette. HUD tint is drawn in the HUD color.
sPortraitStyle = "realistic"
sLeadCompanionKey = "75,0"
sContainer = ""

[ConditionTiers]
# Free rows
Default = "15,50"
"#;

    #[test]
    fn toml_comments_become_typed_rows() {
        let schema = schema_from_toml("Death and Respawn", RESPAWN);
        assert_eq!(schema.tables, ["ConditionTiers"]);
        let row = |key: &str| schema.settings().find(|s| s.key == key).unwrap().clone();
        let mode = row("iMode");
        assert_eq!(mode.kind, "choice");
        let labels: Vec<_> = mode.choices.iter().map(|c| (c.value.as_str(), c.label.as_str())).collect();
        assert_eq!(labels, [("0", "Off"), ("1", "On"), ("2", "Activities only")]);
        assert_eq!((row("bDropJunk").kind.as_str(), row("bDropJunk").default.as_str()), ("toggle", "1"));
        assert_eq!(row("bDropJunk").label, "Drop junk");
        assert_eq!((humanize("CompanionCompactHUD"), humanize("Rank1Health")), ("Companion compact HUD".into(), "Rank 1 health".into()));
        let slots = row("iLightCompanionSlots");
        assert_eq!((slots.kind.as_str(), slots.min, slots.max), ("int", 1.0, 8.0));
        let chance = row("fBaseChance");
        assert_eq!((chance.kind.as_str(), chance.min, chance.max), ("float", 0.0, 10.0));
        assert_eq!(row("sPortraitStyle").choices.len(), 4);
        assert_eq!(row("sLeadCompanionKey").kind, "key");
        assert_eq!(row("sContainer").kind, "text");
    }

    #[test]
    fn install_keeps_deployed_values_and_applies_edits() {
        let schema = schema_from_toml("Respawn", RESPAWN);
        let deployed = "[Respawn]\nbDropJunk = false\niMode = 2\n";
        let text = install_text(RESPAWN, Some(deployed), &[("Respawn/iMode".into(), "0".into())], &schema);
        let doc: DocumentMut = text.parse().unwrap();
        assert_eq!(doc["Respawn"]["bDropJunk"].as_bool(), Some(false));
        assert_eq!(doc["Respawn"]["iMode"].as_integer(), Some(0));
        assert!(text.contains("# Drop settings apply at the next death."));
    }

    #[test]
    fn modules_install_with_their_source_game_even_when_unpicked() {
        let excluded = vec!["B21_CND".to_owned(), "B21_Teams".to_owned(), "B21_Vehicles".to_owned()];
        let cnd = &SPLIT_MODS[0];
        let teams = SPLIT_MODS.iter().find(|m| m.name == "B21_Teams").unwrap();
        assert!(installs(cnd, &excluded, "fo76") && !installs(cnd, &excluded, "fnv"));
        assert!(!installs(teams, &excluded, "fo76"));
        let vehicles = SPLIT_MODS.iter().find(|m| m.name == "B21_Vehicles").unwrap();
        assert!(installs(vehicles, &excluded, "starfield") && !installs(vehicles, &excluded, "fnv"));
        for name in ["B21_Vehicles", "B21_DualWield", "B21_Holsters"] {
            let module = SPLIT_MODS.iter().find(|m| m.name == name).unwrap();
            assert!(["fo76", "fnv", "fo3", "starfield"].iter().all(|source| installs(module, &[], source)), "{name}");
        }
    }

    const FRAMEWORK_TOML: &str = r#"[AlternateStart]
# The new-game start. A mod's start id (tales.vault76) needs that mod installed.
# vanilla|tales.vault76|legends.fnv|legends.fo3|northernfables.skyrim|imperialcity.oblivion
sStart = "vanilla"
"#;

    #[test]
    fn new_game_start_offers_vanilla_and_installed_starts() {
        let schema = framework_schema(FRAMEWORK_TOML, &["B21_LegendsOfTheWasteland".to_owned()]);
        assert_eq!(schema.pages.len(), 1);
        assert_eq!(schema.pages[0].title, FRAMEWORK_PAGE);
        let start = schema.settings().find(|s| s.key == "sStart").unwrap();
        assert_eq!((start.kind.as_str(), start.label.as_str(), start.default.as_str()), ("choice", "New game start", "vanilla"));
        let values: Vec<_> = start.choices.iter().map(|c| c.value.as_str()).collect();
        assert_eq!(values, ["vanilla", "legends.fnv", "legends.fo3"]);
        assert_eq!(start.choices[0].label, "Fallout 4 (Vault 111)");
        let all = schema_from_toml("x", FRAMEWORK_TOML);
        assert_eq!(all.settings().next().unwrap().choices.len(), 6, "dotted choices parse whole");
    }

    #[test]
    fn conversions_turn_the_framework_stash_and_power_armor_on() {
        let template = "[Stash]\n# Requires restart.\nsSharedStash = \"auto\"\niStashWeightLimit = 100\n\n[PowerArmor]\nsChassisStorage = \"auto\"\nbRecallFrames = false\n";
        let doc: DocumentMut = with_conversion_defaults(template).parse().unwrap();
        assert_eq!((doc["Stash"]["sSharedStash"].as_str(), doc["PowerArmor"]["sChassisStorage"].as_str()), (Some("on"), Some("on")));
        assert_eq!((doc["Stash"]["iStashWeightLimit"].as_integer(), doc["PowerArmor"]["bRecallFrames"].as_bool()), (Some(100), Some(false)));
        assert!(doc.to_string().contains("# Requires restart.\nsSharedStash = \"on\""));
        assert_eq!(with_conversion_defaults(FRAMEWORK_TOML), FRAMEWORK_TOML, "an older framework without them is left alone");
    }

    #[test]
    fn bundled_framework_toml_yields_the_start_page() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().parent().unwrap();
        let Some(text) = read_text(&framework_template_path(root)) else { return };
        let mods: Vec<String> = STARTS.iter().map(|(_, _, module)| (*module).to_owned()).collect();
        let schema = framework_schema(&text, &mods);
        let start = schema.settings().find(|s| s.key == "sStart").cloned().unwrap();
        assert_eq!(start.choices.len(), 1 + STARTS.len());
        let fixes: Vec<_> = schema.settings().filter(|s| s.section == "Fixes").collect();
        assert!(!fixes.is_empty());
        let cold = fixes.iter().find(|s| s.key == "bStreamerColdListFix").unwrap();
        assert_eq!((cold.kind.as_str(), cold.default.as_str()), ("toggle", "0"));
        assert!(fixes.iter().all(|s| !s.key.contains("Papyrus")), "Papyrus fixes live in FusionPapyrus.toml");
    }
}

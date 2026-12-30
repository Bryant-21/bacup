//! Repoints NPC weapon entries at the playable twin of a `cr` weapon, and unseals the corpses that then have
//! something worth looting. FO76 arms humanoid creatures (mole miners, Scorched, Fanatics) from `cr`-marked
//! duplicates of ordinary weapons (`crPumpActionShotgun`, `HTO_crPowerFist`). Those carry the `Non-Playable`
//! header flag (`0x04`), which FO4 honours by keeping the item out of the player inventory, so a converted
//! mole miner never drops its shotgun. `LVLI` and `NPC_` inventory entries are repointed at the standard twin
//! (same EditorID minus the `cr`, or also minus the wielder's name, or minus a variant suffix), looked up in
//! the output first, then in the base-game masters, then under a DLC or Atomic Shop prefix. Duplicates are
//! found by the `cr` marker or a `_NONPLAYABLE` suffix, not the flag (see `build_twin_remap`). `cr` weapons
//! without a twin are natural attacks (`crUnarmedBigfoot`) and keep their entries. Packages that order an actor
//! to use such a duplicate follow it to the twin: an actor told to use a weapon it does not carry never acts,
//! and the scene waiting for that package never ends.

use conv_core::error::ConversionError;
use rustc_hash::{FxHashMap, FxHashSet};

use conv_core::plugin::Rec;
use conv_core::world::{FormKey, World};

use super::twins::{encoded, repoint, struct_form_ids};
use super::{Ctx, Tally, editor_id, encode_target, records_of_sig};

const NO_LOOT_BIT: u32 = 0x0000_1000;

const PTDA_OBJECT_ID: u32 = 1;

const MIN_TWIN_EDITOR_ID_LEN: usize = 2;

/// Prefixes a twin carries but its duplicate does not. FO76 imported the FO4 DLC weapons under their DLC
/// EditorIDs (`DLC03_LeverGun`), which fold onto the DLC masters, and named the duplicates without the prefix
/// (`crLeverGun`).
const TWIN_EDITOR_ID_PREFIXES: [&str; 7] = ["dlc01", "dlc02", "dlc03", "dlc04", "dlc05", "dlc06", "atx"];

const NONPLAYABLE_SUFFIX: &str = "_nonplayable";

/// Names FO76 writes one way on the duplicate and another on the weapon itself: `crShowmenHandMadeRifle`
/// beside `HandMadeGun`, `crBloodEagleBoss_AutoGL_DailyOps` beside `AutoGrenadeLauncher`.
const EDITOR_ID_ALIASES: [(&str, &str); 2] = [("handmaderifle", "handmadegun"), ("autogl", "autogrenadelauncher")];

pub fn run(world: &mut World<'_>, _ctx: &Ctx) -> Result<Tally, ConversionError> {
    let mut report = Tally::default();
    let weapons = records_of_sig(world, b"WEAP");
    if weapons.is_empty() {
        return Ok(report);
    }
    let mut weapons_by_editor_id: FxHashMap<String, FormKey> = FxHashMap::default();
    let mut marked: Vec<(FormKey, String, bool)> = Vec::new();
    for record in &weapons {
        let Some(editor_id) = editor_id(record) else { continue };
        let form_key = world.target_key(record.form_id);
        let editor_id_lower = editor_id.to_ascii_lowercase();
        if is_marked(&editor_id_lower) {
            let has_object_template = record.has(b"OBTE");
            marked.push((form_key, editor_id, is_hand_held(&editor_id_lower, has_object_template)));
        }
        weapons_by_editor_id.insert(editor_id_lower, form_key);
    }
    if weapons_by_editor_id.is_empty() {
        report.warnings.push("creature_weapon_twin_no_editor_ids_for_target_handle".into());
        return Ok(report);
    }
    let weapon_count = weapons_by_editor_id.len();
    let marked_count = marked.len();
    let modular_count = marked.iter().filter(|(_, _, hand_held)| *hand_held).count();
    let sample = marked.first().map(|(_, editor_id, _)| editor_id.clone()).unwrap_or_default();
    let remap = build_twin_remap(&weapons_by_editor_id, &marked, |stripped| world.find_vanilla(stripped, *b"WEAP"));
    if remap.is_empty() {
        report.message = Some(format!(
            "weapons={weapon_count} marked={marked_count} modular={modular_count} remap=0 first_marked={sample}"
        ));
        return Ok(report);
    }

    let world = &*world;
    let encoded_remap = encoded(world, &remap);
    let lists: Vec<u32> = world.target_form_ids(b"LVLI");
    let encoded_lists: FxHashSet<u32> = lists.iter().filter_map(|id| encode_target(world, world.target_key(*id))).collect();

    let mut changed: Vec<Rec> = Vec::new();
    let mut lists_repointed = 0usize;
    let mut actors_unsealed = 0usize;
    let mut carries_twin: FxHashSet<u32> = FxHashSet::default();
    let mut nested_lists: FxHashMap<u32, Vec<u32>> = FxHashMap::default();
    for id in lists {
        let Some(mut record) = world.target_record(id) else { continue };
        if let Some(encoded_self) = encode_target(world, world.target_key(id)) {
            let entries = struct_form_ids(&record, *b"LVLO");
            if entries.iter().any(|entry| encoded_remap.contains_key(entry)) {
                carries_twin.insert(encoded_self);
            }
            let children: Vec<u32> = entries.into_iter().filter(|entry| encoded_lists.contains(entry)).collect();
            if !children.is_empty() {
                nested_lists.insert(encoded_self, children);
            }
        }
        if repoint(world, &mut record, &remap, &encoded_remap) {
            lists_repointed += 1;
            changed.push(record);
        }
    }
    propagate_nested_lists(&nested_lists, &mut carries_twin);

    for mut record in records_of_sig(world, b"NPC_") {
        let armed = struct_form_ids(&record, *b"CNTO")
            .iter()
            .any(|item| encoded_remap.contains_key(item) || carries_twin.contains(item));
        let mut touched = repoint(world, &mut record, &remap, &encoded_remap);
        if armed && clear_no_loot(&mut record) {
            touched = true;
            actors_unsealed += 1;
        }
        if touched {
            changed.push(record);
        }
    }

    let mut packages_repointed = 0usize;
    for mut record in records_of_sig(world, b"PACK") {
        if repoint_package_weapons(&mut record, &encoded_remap) {
            packages_repointed += 1;
            changed.push(record);
        }
    }

    report.changed = changed.len() as u32;
    report.message = Some(format!(
        "weapons={weapon_count} marked={marked_count} modular={modular_count} remap={} encoded={} lists_carrying={} lists_repointed={lists_repointed} actors_unsealed={actors_unsealed} packages_repointed={packages_repointed}",
        remap.len(),
        encoded_remap.len(),
        carries_twin.len()
    ));
    report.deletes = changed.iter().map(|r| r.form_id).collect();
    report.upserts = changed;
    Ok(report)
}

fn repoint_package_weapons(record: &mut Rec, encoded_remap: &FxHashMap<u32, u32>) -> bool {
    let mut touched = false;
    for sub in record.subs.iter_mut().filter(|s| s.sig == *b"PTDA" && s.data.len() >= 8) {
        if sub.data[..4] != PTDA_OBJECT_ID.to_le_bytes() {
            continue;
        }
        if let Some(twin) = encoded_remap.get(&u32::from_le_bytes(sub.data[4..8].try_into().unwrap())) {
            sub.data[4..8].copy_from_slice(&twin.to_le_bytes());
            touched = true;
        }
    }
    touched
}

fn clear_no_loot(record: &mut Rec) -> bool {
    let mut cleared = false;
    for sub in record.subs.iter_mut().filter(|s| s.sig == *b"ACBS") {
        let Some(slot) = sub.data.get_mut(0..4) else { continue };
        let bits = u32::from_le_bytes((&*slot).try_into().unwrap());
        if bits & NO_LOOT_BIT != 0 {
            slot.copy_from_slice(&(bits & !NO_LOOT_BIT).to_le_bytes());
            cleared = true;
        }
    }
    cleared
}

fn propagate_nested_lists(
    nested_lists: &FxHashMap<u32, Vec<u32>>,
    carries_twin: &mut FxHashSet<u32>,
) {
    loop {
        let additions: Vec<u32> = nested_lists
            .iter()
            .filter(|(list, _)| !carries_twin.contains(list))
            .filter(|(_, children)| children.iter().any(|child| carries_twin.contains(child)))
            .map(|(list, _)| *list)
            .collect();
        if additions.is_empty() {
            return;
        }
        carries_twin.extend(additions);
    }
}

fn is_marked(editor_id_lower: &str) -> bool {
    !twin_candidates(editor_id_lower).is_empty() || editor_id_lower.ends_with(NONPLAYABLE_SUFFIX)
}

/// Whether the duplicate stands for a weapon an actor carries, rather than a natural attack. An object
/// template marks FO76's hand-held duplicates.
fn is_hand_held(editor_id_lower: &str, has_object_template: bool) -> bool {
    has_object_template || editor_id_lower.contains("grenade")
}

/// EditorIDs the standard twin of `editor_id_lower` could go by, best first. FO76 writes the marker either as
/// a leading `cr` or on the segment after a campaign prefix (`HTO_crPowerFist`). The prefixed form has two
/// plausible twins, because FO76 is inconsistent about whether the prefix belongs to the duplicate or to the
/// weapon (`HTO_crBearArm` sits beside plain `BearArm`, while other pairs keep the prefix).
fn twin_candidates(editor_id_lower: &str) -> Vec<String> {
    let mut candidates = Vec::new();
    if let Some(stripped) = editor_id_lower.strip_prefix("cr") {
        candidates.push(stripped.to_string());
    }
    let mut search = 0;
    while let Some(offset) = editor_id_lower[search..].find("_cr") {
        let at = search + offset;
        candidates.push(format!(
            "{}{}",
            &editor_id_lower[..=at],
            &editor_id_lower[at + 3..]
        ));
        candidates.push(editor_id_lower[at + 3..].to_string());
        search = at + 1;
    }
    candidates.retain(|candidate| candidate.len() >= MIN_TWIN_EDITOR_ID_LEN);
    candidates
}

/// Twins of a `cr` weapon named after its wielder, most specific first: the words between the marker and the
/// weapon are dropped one at a time (`crFanaticM79` -> `m79`). Only a lowercase `cr` followed by a capital
/// counts as the marker, so words such as `_CrowdControl` are not mistaken for one.
fn wielder_stripped_candidates(editor_id: &str) -> Vec<String> {
    let bytes = editor_id.as_bytes();
    let marker_at = |at: usize| {
        bytes.get(at..at + 2) == Some(b"cr".as_slice())
            && bytes.get(at + 2).is_some_and(u8::is_ascii_uppercase)
    };
    let mut tails = Vec::new();
    if marker_at(0) {
        tails.push(&editor_id[2..]);
    }
    for (at, _) in editor_id.match_indices("_cr") {
        if marker_at(at + 1) {
            tails.push(&editor_id[at + 3..]);
        }
    }

    let mut candidates = Vec::new();
    for tail in tails {
        let words = editor_id_words(tail);
        for first in 1..words.len() {
            let candidate = words[first..].concat().to_ascii_lowercase();
            if candidate.len() >= MIN_TWIN_EDITOR_ID_LEN && !candidates.contains(&candidate) {
                candidates.push(candidate);
            }
        }
    }
    candidates
}

fn editor_id_words(text: &str) -> Vec<&str> {
    let mut words = Vec::new();
    let mut start = 0;
    let mut previous: Option<u8> = None;
    for (index, byte) in text.bytes().enumerate() {
        if byte == b'_' {
            if start < index {
                words.push(&text[start..index]);
            }
            start = index + 1;
            previous = None;
            continue;
        }
        let boundary = previous.is_some_and(|previous| {
            (byte.is_ascii_uppercase()
                && (previous.is_ascii_lowercase() || previous.is_ascii_digit()))
                || (byte.is_ascii_digit() && previous.is_ascii_alphabetic())
        });
        if boundary && start < index {
            words.push(&text[start..index]);
            start = index;
        }
        previous = Some(byte);
    }
    if start < text.len() {
        words.push(&text[start..]);
    }
    words
}

/// Every EditorID the twin of `editor_id` could go by, best first. Dropping the wielder's name and trailing
/// variant segments is limited to the duplicates an actor carries (`hand_held`), because robot and creature
/// attacks that end in a real weapon's name (`crLiberatorLaserGun`) would otherwise match one. A variant is
/// shortened one `_segment` at a time, so the closest name wins, and each length is tried unprefixed before
/// under a prefix.
fn twin_names(editor_id: &str, hand_held: bool) -> Vec<String> {
    let mut names = Vec::new();
    let mut stem = editor_id;
    loop {
        let mut level = twin_candidates(&stem.to_ascii_lowercase());
        if hand_held {
            level.extend(wielder_stripped_candidates(stem));
        }
        push_with_dlc_forms(&mut names, level);
        match stem.rfind('_') {
            Some(at) if hand_held => stem = &stem[..at],
            _ => break,
        }
    }
    if let Some(stripped) = editor_id
        .to_ascii_lowercase()
        .strip_suffix(NONPLAYABLE_SUFFIX)
    {
        push_with_dlc_forms(&mut names, vec![stripped.to_string()]);
    }
    names
}

fn push_with_dlc_forms(names: &mut Vec<String>, level: Vec<String>) {
    let mut unprefixed: Vec<String> = Vec::new();
    for candidate in level {
        let alias = EDITOR_ID_ALIASES.iter().find_map(|(from, to)| {
            candidate
                .strip_suffix(from)
                .map(|head| format!("{head}{to}"))
        });
        for name in std::iter::once(candidate).chain(alias) {
            if !names.contains(&name) && !unprefixed.contains(&name) {
                unprefixed.push(name);
            }
        }
    }
    let dlc_named: Vec<String> = unprefixed
        .iter()
        .flat_map(|candidate| {
            TWIN_EDITOR_ID_PREFIXES.iter().flat_map(move |prefix| {
                [
                    format!("{prefix}_{candidate}"),
                    format!("{prefix}{candidate}"),
                ]
            })
        })
        .collect();
    names.extend(unprefixed);
    names.extend(dlc_named);
}

/// Duplicate FormKey to its standard twin, for every marked weapon whose stripped EditorID names another
/// weapon. Converted weapons win over the base game, since the rest of the conversion is wired to them.
/// Selection ignores the `Non-Playable` header flag, which reads as clear for every record on the target raw
/// scan at fixup time.
fn build_twin_remap(
    weapons_by_editor_id: &FxHashMap<String, FormKey>,
    marked: &[(FormKey, String, bool)],
    mut find_vanilla: impl FnMut(&str) -> Option<FormKey>,
) -> FxHashMap<FormKey, FormKey> {
    let mut remap = FxHashMap::default();
    for (form_key, editor_id, hand_held) in marked {
        for candidate in twin_names(editor_id, *hand_held) {
            let twin = weapons_by_editor_id.get(candidate.as_str()).copied().or_else(|| find_vanilla(&candidate));
            if let Some(twin) = twin {
                if twin != *form_key {
                    remap.insert(*form_key, twin);
                }
                break;
            }
        }
    }
    remap
}

#[cfg(test)]
mod tests {
    use super::*;

    const SEVENTY_SIX: u32 = 0;
    const FALLOUT4: u32 = 1;
    const COAST: u32 = 2;
    const ROBOT: u32 = 3;
    const NUKA_WORLD: u32 = 4;

    fn own(local: u32) -> FormKey {
        FormKey { plugin: SEVENTY_SIX, local }
    }

    fn index(entries: &[(&str, u32)]) -> FxHashMap<String, FormKey> {
        entries.iter().map(|(editor_id, local)| (editor_id.to_ascii_lowercase(), own(*local))).collect()
    }

    #[test]
    fn twin_and_wielder_candidate_names() {
        assert_eq!(
            twin_candidates("hto_crbeararm"),
            vec!["hto_beararm".to_string(), "beararm".to_string()]
        );

        assert_eq!(
            twin_candidates("crpumpactionshotgun"),
            vec!["pumpactionshotgun"]
        );

        assert!(is_hand_held("crshowmendynamitegrenade", false));
        assert!(is_hand_held("crhalluciGengrenade_bounty", false));
        assert!(!is_hand_held("crstormbossarmcannon_cryomine", false));
        assert!(!is_hand_held("crunarmedbigfoot", false));
        assert!(is_hand_held("cr44", true));

        assert_eq!(
            wielder_stripped_candidates("crMunicipalAuditor50CalMachineGun"),
            vec![
                "auditor50calmachinegun",
                "50calmachinegun",
                "calmachinegun",
                "machinegun",
                "gun"
            ]
        );
        assert_eq!(
            wielder_stripped_candidates("HTO_crBloodEagle_Boss_GatlingLaser"),
            vec![
                "eaglebossgatlinglaser",
                "bossgatlinglaser",
                "gatlinglaser",
                "laser"
            ]
        );

        assert!(wielder_stripped_candidates("E08B_CombatShotgun_CrowdControl").is_empty());
        assert!(is_marked("gatlinglaser_nonplayable"));
        assert!(!is_marked("gatlinglaser"));
    }

    #[test]
    fn build_twin_remap_picks_the_playable_twin() {
        let base = |local: u32, plugin: u32| FormKey { plugin, local };
        let minigun = base(0x0F_FFFF, FALLOUT4);
        let magnum = base(0x0C_E97D, FALLOUT4);
        let lever_gun = base(0x02_C8B0, COAST);
        let lightning_gun = base(0x00_3E07, ROBOT);
        let bat = base(0x08_E736, FALLOUT4);
        let blaster = base(0x0F_F995, FALLOUT4);
        let handmade = base(0x03_3B60, NUKA_WORLD);
        let gatling = base(0x0E_27BC, FALLOUT4);
        let own2 = own(0x02);
        let own3 = own(0x03);

        type Case<'a> = (
            &'a str,
            Vec<(&'a str, u32)>,
            Vec<(&'a str, bool)>,
            Vec<(&'a str, FormKey)>,
            Vec<(&'a str, FormKey)>,
        );
        let cases: Vec<Case> = vec![
            (
                "own prefixed twin",
                vec![("crPumpActionShotgun", 0x01), ("PumpActionShotgun", 0x02)],
                vec![("crPumpActionShotgun", true)],
                vec![],
                vec![("crPumpActionShotgun", own2.clone())],
            ),
            (
                "natural attack without twin",
                vec![("crUnarmedBigfoot", 0x01)],
                vec![("crUnarmedBigfoot", false)],
                vec![],
                vec![],
            ),
            (
                "unmarked weapon",
                vec![("Crossbow", 0x01), ("ossbow", 0x02)],
                vec![],
                vec![],
                vec![],
            ),
            (
                "base game fallback",
                vec![("DEL_crMinigun", 0x01)],
                vec![("DEL_crMinigun", true)],
                vec![("minigun", minigun.clone())],
                vec![("DEL_crMinigun", minigun.clone())],
            ),
            (
                "two character base game twin",
                vec![("cr44", 0x01), ("crMunicipalAuditor44", 0x02)],
                vec![("cr44", true), ("crMunicipalAuditor44", true)],
                vec![("44", magnum.clone())],
                vec![("cr44", magnum.clone()), ("crMunicipalAuditor44", magnum.clone())],
            ),
            (
                "dlc named base game twin",
                vec![
                    ("crMunicipalAuditorLeverGun", 0x01),
                    ("crLightningGun", 0x02),
                ],
                vec![
                    ("crMunicipalAuditorLeverGun", true),
                    ("crLightningGun", true),
                ],
                vec![
                    ("dlc03_levergun", lever_gun.clone()),
                    ("dlc01lightninggun", lightning_gun.clone()),
                ],
                vec![
                    ("crMunicipalAuditorLeverGun", lever_gun.clone()),
                    ("crLightningGun", lightning_gun.clone()),
                ],
            ),
            (
                "unprefixed twin beats dlc named",
                vec![("crLeverGun", 0x01), ("LeverGun", 0x02)],
                vec![("crLeverGun", true)],
                vec![("dlc03_levergun", lever_gun.clone())],
                vec![("crLeverGun", own2.clone())],
            ),
            (
                "variant onto standard weapon",
                vec![
                    ("crBaseballBat_Spiked", 0x01),
                    ("crFanaticBoss_50CalMachineGun_DailyOps", 0x02),
                    ("50CalMachineGun", 0x03),
                ],
                vec![
                    ("crBaseballBat_Spiked", true),
                    ("crFanaticBoss_50CalMachineGun_DailyOps", true),
                ],
                vec![("baseballbat", bat.clone())],
                vec![
                    ("crBaseballBat_Spiked", bat.clone()),
                    ("crFanaticBoss_50CalMachineGun_DailyOps", own3.clone()),
                ],
            ),
            (
                "full name beats shortened variant",
                vec![("crAlienBlaster_Cryo", 0x01), ("AlienBlaster_Cryo", 0x02)],
                vec![("crAlienBlaster_Cryo", true)],
                vec![("alienblaster", blaster.clone())],
                vec![("crAlienBlaster_Cryo", own2.clone())],
            ),
            (
                "variant kept without object template",
                vec![("crAlienBlaster_Cryo", 0x01)],
                vec![("crAlienBlaster_Cryo", false)],
                vec![("alienblaster", blaster.clone())],
                vec![],
            ),
            (
                "handmade rifle onto handmade gun",
                vec![("crShowmenHandMadeRifle", 0x01)],
                vec![("crShowmenHandMadeRifle", true)],
                vec![("dlc04_handmadegun", handmade.clone())],
                vec![("crShowmenHandMadeRifle", handmade.clone())],
            ),
            (
                "wielder grenade onto standard grenade",
                vec![
                    ("crShowmenDynamiteGrenade", 0x01),
                    ("DynamiteGrenade", 0x02),
                ],
                vec![("crShowmenDynamiteGrenade", true)],
                vec![],
                vec![("crShowmenDynamiteGrenade", own2.clone())],
            ),
            (
                "atomic shop twin",
                vec![("cr_alienprobe", 0x01), ("atx_alienprobe", 0x02)],
                vec![("cr_alienprobe", true)],
                vec![],
                vec![("cr_alienprobe", own2.clone())],
            ),
            (
                "daily ops auto grenade launcher",
                vec![
                    ("crBloodEagleBoss_AutoGL_DailyOps", 0x01),
                    ("AutoGrenadeLauncher", 0x02),
                ],
                vec![("crBloodEagleBoss_AutoGL_DailyOps", true)],
                vec![],
                vec![("crBloodEagleBoss_AutoGL_DailyOps", own2.clone())],
            ),
            (
                "nonplayable copy",
                vec![("GatlingLaser_NONPLAYABLE", 0x01)],
                vec![("GatlingLaser_NONPLAYABLE", true)],
                vec![("gatlinglaser", gatling.clone())],
                vec![("GatlingLaser_NONPLAYABLE", gatling.clone())],
            ),
            (
                "wielder name dropped",
                vec![("crFanaticM79", 0x01), ("M79", 0x02)],
                vec![("crFanaticM79", true)],
                vec![],
                vec![("crFanaticM79", own2.clone())],
            ),
            (
                "wielder name kept without object template",
                vec![("crLiberatorLaserGun", 0x01), ("LaserGun", 0x02)],
                vec![("crLiberatorLaserGun", false)],
                vec![],
                vec![],
            ),
        ];

        for (name, weapon_entries, marked_entries, vanilla, expected) in cases {
            let weapons = index(&weapon_entries);
            let local_of = |editor_id: &str| {
                weapon_entries
                    .iter()
                    .find(|(id, _)| *id == editor_id)
                    .map(|(_, local)| own(*local))
                    .unwrap()
            };
            let marked: Vec<(FormKey, String, bool)> = marked_entries
                .iter()
                .map(|(id, hand_held)| (local_of(id), id.to_string(), *hand_held))
                .collect();

            let remap = build_twin_remap(&weapons, &marked, |candidate| {
                vanilla
                    .iter()
                    .find(|(id, _)| *id == candidate)
                    .map(|(_, key)| *key)
            });

            assert_eq!(remap.len(), expected.len(), "{name}");
            for (editor_id, twin) in expected {
                assert_eq!(remap.get(&local_of(editor_id)), Some(&twin), "{name}");
            }
        }
    }

    #[test]
    fn package_orders_follow_the_weapon_to_its_twin() {
        let target = |kind: u32, id: u32| conv_core::plugin::Sub {
            sig: *b"PTDA",
            data: [kind, id, 0].iter().flat_map(|v| v.to_le_bytes()).collect(),
        };
        let mut record = Rec {
            sig: *b"PACK",
            form_id: 0x0800_0010,
            flags: 0,
            version_control: 0,
            form_version: 131,
            version2: 0,
            subs: vec![target(PTDA_OBJECT_ID, 0x0800_0001), target(4, 0x0800_0001)],
        };
        let remap = FxHashMap::from_iter([(0x0800_0001, 0x0000_4822)]);
        assert!(repoint_package_weapons(&mut record, &remap));
        assert_eq!(record.subs[0].data[4..8], 0x0000_4822u32.to_le_bytes());
        assert_eq!(record.subs[1].data[4..8], 0x0800_0001u32.to_le_bytes(), "an alias number is not a weapon");
        assert!(!repoint_package_weapons(&mut record, &remap));
    }

    #[test]
    fn clears_only_the_no_loot_bit() {
        let mut record = Rec {
            sig: *b"NPC_",
            form_id: 0x0800_0010,
            flags: 0,
            version_control: 0,
            form_version: 131,
            version2: 0,
            subs: vec![conv_core::plugin::Sub { sig: *b"ACBS", data: [0x1001u32.to_le_bytes().as_slice(), &[0u8; 16]].concat() }],
        };
        assert!(clear_no_loot(&mut record));
        assert_eq!(&record.subs[0].data[..4], &1u32.to_le_bytes());
        assert!(!clear_no_loot(&mut record));
    }
}

//! OMOD / weapon family: rules that rewrite WEAP, OMOD, object templates and their keywords.

use conv_core::error::ConversionError;
pub mod aim_models;
pub mod armor_twins;
pub mod armor_world_models;
pub mod backpack_ground_models;
pub mod backpack_skin_layouts;
pub mod curves;
pub mod flatten_includes;
pub mod granted_perks;
pub mod inject_cobjs;
pub mod legendary_perks;
pub mod npc_template_properties;
pub mod omod_data;
pub mod omod_properties;
pub mod omod_target_keywords;
pub mod power_armor_paint_slots;
pub mod race_filter;
pub mod templates;
pub mod twins;
pub mod weapon_extra_data;
pub mod weapon_templates;
pub mod weapon_twins;
pub mod weapon_sound_defaults;

use std::path::PathBuf;

use conv_core::engine::{Report, RuleFactory, RuleSet, RunContext};
use conv_core::plugin::{Plugin, Rec, Sig};
use conv_core::strings::Kind;
use conv_core::world::{FormKey, World};

#[derive(Clone, Debug, Default)]
pub struct Ctx {
    pub fo76_to_fo4: bool,
    pub source_extracted_dir: Option<PathBuf>,
    pub root_sig: Option<Sig>,
    pub whole_plugin: bool,
}

impl Ctx {
    fn of(run: &RunContext<'_>) -> Self {
        Self {
            fo76_to_fo4: run.is_pair("fo76", "fo4"),
            source_extracted_dir: run.source_extracted_dir.map(PathBuf::from),
            root_sig: run.root_sig,
            whole_plugin: run.whole_plugin,
        }
    }
}

/// What a rule did: a FormID in both `deletes` and `upserts` moves to the end of its group, other upserts
/// replace in place (or are appended when new), and the rest of `deletes` is removed.
#[derive(Debug, Default)]
pub struct Tally {
    pub upserts: Vec<Rec>,
    pub deletes: Vec<u32>,
    pub changed: u32,
    pub added: u32,
    pub dropped: u32,
    pub warnings: Vec<String>,
    pub message: Option<String>,
}

type RunFn = fn(&mut World<'_>, &Ctx) -> Result<Tally, ConversionError>;

struct Rule {
    name: &'static str,
    run: RunFn,
    ctx: Ctx,
}

impl RuleSet for Rule {
    fn run(&self, world: &mut World<'_>) -> Report {
        let mut report = Report::default();
        let tally = match (self.run)(world, &self.ctx) {
            Ok(tally) => tally,
            Err(error) => {
                report.fail(self.name, error.to_string());
                return report;
            }
        };
        for id in tally.deletes.iter().filter(|id| !tally.upserts.iter().any(|r| r.form_id == **id)) {
            world.delete(*id);
        }
        for rec in tally.upserts {
            if tally.deletes.contains(&rec.form_id) {
                world.move_to_end(rec);
            } else {
                world.commit(vec![rec]);
            }
        }
        report.changed(self.name, tally.changed as usize);
        report.added(self.name, tally.added as usize);
        report.deleted(self.name, tally.dropped as usize);
        tally.warnings.into_iter().for_each(|w| report.warn(self.name, w));
        if let Some(message) = tally.message {
            report.message(self.name, message);
        }
        report
    }
}

macro_rules! rule {
    ($factory:ident, $name:literal, $run:path) => {
        rule!($factory, $name, $run, crate::family::always);
    };
    ($factory:ident, $name:literal, $run:path, $applies:path) => {
        pub const $factory: RuleFactory = RuleFactory {
            name: $name,
            build: |run| Ok($applies(run).then(|| Box::new(Rule { name: $name, run: $run, ctx: Ctx::of(run) }) as Box<dyn RuleSet>)),
        };
    };
}

rule!(APPLY_WEAPON_SOUND_DEFAULTS, "apply_weapon_sound_defaults", weapon_sound_defaults::run, crate::family::targets_fo4);
rule!(INJECT_COBJS_FOR_OMODS, "inject_cobjs_for_omods", inject_cobjs::run);
rule!(BRIDGE_POWER_ARMOR_PAINT_SLOTS, "bridge_fo76_power_armor_paint_slots", power_armor_paint_slots::run, crate::family::fo76_to_fo4);
rule!(BRIDGE_WEAPON_OBJECT_TEMPLATES, "bridge_fo76_weapon_object_templates", weapon_templates::run, crate::family::fo76_to_fo4);
rule!(PRESERVE_AIM_MODELS, "preserve_fo76_aim_models", aim_models::run, crate::family::fo76_to_fo4);
rule!(NORMALIZE_OMOD_PROPERTIES, "normalize_fo76_omod_properties", omod_properties::run, crate::family::fo76_to_fo4);
rule!(GRANT_OMOD_PERKS, "grant_fo76_omod_perks", granted_perks::run, crate::family::fo76_to_fo4);
rule!(FLATTEN_OMOD_INCLUDES, "flatten_omod_includes", flatten_includes::run, flatten_includes::applies);
rule!(GIVE_BACKPACK_SKIN_LAYOUTS, "give_fo76_backpack_skin_layouts", backpack_skin_layouts::run, crate::family::fo76_to_fo4);
rule!(MOVE_NPC_TEMPLATE_PROPERTIES, "move_npc_template_properties_to_omods", npc_template_properties::run, crate::family::fo76_to_fo4);
rule!(LEGENDARY_PERKS, "legendary_perks", legendary_perks::run, crate::family::fo76_to_fo4);
rule!(REMAP_NONPLAYABLE_ARMOR, "remap_nonplayable_armor_to_playable_twin", armor_twins::run, crate::family::targets_fo4);
rule!(REMAP_CREATURE_WEAPONS, "remap_creature_weapon_to_playable_twin", weapon_twins::run, crate::family::targets_fo4);
rule!(INJECT_WEAP_EXTRA_DATA, "inject_weap_extra_data", weapon_extra_data::run, crate::family::targets_fo4);
rule!(FILTER_NON_VANILLA_RACES, "filter_non_vanilla_races_for_weapon_roots", race_filter::run, crate::family::targets_fo4);
rule!(REPAIR_OMOD_TARGET_KEYWORDS, "repair_omod_target_keywords", omod_target_keywords::run, crate::family::fo76_to_fo4);

pub const FACTORIES: &[RuleFactory] = &[
    APPLY_WEAPON_SOUND_DEFAULTS,
    INJECT_COBJS_FOR_OMODS,
    BRIDGE_POWER_ARMOR_PAINT_SLOTS,
    BRIDGE_WEAPON_OBJECT_TEMPLATES,
    PRESERVE_AIM_MODELS,
    NORMALIZE_OMOD_PROPERTIES,
    GRANT_OMOD_PERKS,
    FLATTEN_OMOD_INCLUDES,
    GIVE_BACKPACK_SKIN_LAYOUTS,
    MOVE_NPC_TEMPLATE_PROPERTIES,
    LEGENDARY_PERKS,
    REMAP_NONPLAYABLE_ARMOR,
    REMAP_CREATURE_WEAPONS,
    INJECT_WEAP_EXTRA_DATA,
    FILTER_NON_VANILLA_RACES,
    REPAIR_OMOD_TARGET_KEYWORDS,
    armor_world_models::RULE,
];

/// The target's string id for `text` in the table `record`.`field` belongs to, allocated when new; `None`
/// when the target is not localized.
fn localized_string_id(world: &mut World<'_>, text: &str, record: &Sig, field: &Sig) -> Option<u32> {
    let strings = world.strings_mut()?;
    let kind = Kind::for_field(record, field);
    Some(strings.id_for_text(text, kind).unwrap_or_else(|| strings.allocate(text, kind)))
}

fn records_of_sig(world: &World<'_>, sig: &Sig) -> Vec<Rec> {
    world.target_form_ids(sig).into_iter().filter_map(|id| world.target_record(id)).collect()
}

fn own_form_ids_by_object_id(plugin: &Plugin, sig: &Sig) -> Vec<u32> {
    let own = plugin.own_index();
    let mut ids: Vec<u32> = plugin.form_ids(sig).iter().copied().filter(|id| id >> 24 >= own).collect();
    ids.sort_by_key(|id| id & 0x00FF_FFFF);
    ids
}

fn encode_target(world: &World<'_>, fk: FormKey) -> Option<u32> {
    if fk.local == 0 {
        return Some(0);
    }
    world.target_raw(fk).or_else(|| (world.target.masters.len() <= u8::MAX as usize).then(|| (world.target.own_index() << 24) | fk.local))
}

/// Whether `fk` is a key of the source plugin (rows that hold source-local FormIDs name only those; the
/// mapper also has synthetic keys such as `B21_QuestVar_<..>:000001`).
fn is_source_key(world: &World<'_>, fk: FormKey) -> bool {
    world.source.as_ref().is_some_and(|s| world.name(fk).eq_ignore_ascii_case(&s.name))
}

fn editor_id(rec: &Rec) -> Option<String> {
    rec.first(b"EDID").map(zstring)
}

fn zstring(data: &[u8]) -> String {
    let end = data.iter().position(|b| *b == 0).unwrap_or(data.len());
    data[..end].iter().map(|b| cp1252(*b)).collect()
}

fn cp1252(byte: u8) -> char {
    const HIGH: [char; 32] = [
        '\u{20AC}', '\u{81}', '\u{201A}', '\u{192}', '\u{201E}', '\u{2026}', '\u{2020}', '\u{2021}', '\u{2C6}',
        '\u{2030}', '\u{160}', '\u{2039}', '\u{152}', '\u{8D}', '\u{17D}', '\u{8F}', '\u{90}', '\u{2018}', '\u{2019}',
        '\u{201C}', '\u{201D}', '\u{2022}', '\u{2013}', '\u{2014}', '\u{2DC}', '\u{2122}', '\u{161}', '\u{203A}',
        '\u{153}', '\u{9D}', '\u{17E}', '\u{178}',
    ];
    match byte {
        0x80..=0x9F => HIGH[(byte - 0x80) as usize],
        _ => byte as char,
    }
}

fn u32_at(data: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(data.get(at..at + 4)?.try_into().ok()?))
}

/// Forced FO76->FO4 keyword substitutions as `(FO76 SeventySix.esm object-id, target plugin name, target
/// object-id)`. These keywords either have no EditorID match in the FO4 masters or must resolve to a DLC
/// master keyword before OMOD target-keyword validation runs. Without an override they would be carried
/// through as own-plugin KYWD records or dropped from `MNAM`, making weapon mods appear on unrelated weapons.
pub const FO76_FO4_FORCED_KEYWORD_SUBSTITUTIONS: &[(u32, &str, u32)] = &[
    (0x0011_4364, "Fallout4.esm", 0x0024_A0D8), // ap_gun_Appearance   -> ap_WeaponMaterial
    (0x0037_D0B2, "Fallout4.esm", 0x0024_A0D7), // ma_Gun_Appearance   -> ma_WeaponMaterialSwaps
    (0x001A_001E, "Fallout4.esm", 0x001A_001E), // ap_melee_Appearance -> ap_melee_Material
    (0x0011_3855, "DLCNukaWorld.esm", 0x0003_3B61), // DLC04_ma_HandmadeAssaultRifle
    (0x0045_2EF4, "Fallout4.esm", 0x0024_A0FA), // ma_armor_Generic_Paint -> ap_armor_Paint
    (0x0053_03FE, "Fallout4.esm", 0x0018_DFCB), // ma_PowerArmorMod    -> ma_PA_Material
    // Linked-ref keywords FO76 renamed but kept at their FO4 object id.
    (0x001C_A8CF, "Fallout4.esm", 0x001C_A8CF), // DMP_Sandbox -> DMP_Sandbox_Prim
    (0x0004_21F8, "Fallout4.esm", 0x0004_21F8), // DMP_Suspicious_Sandbox -> DMP_Suspicious_Sandbox_512
    (0x0004_2241, "Fallout4.esm", 0x0004_2241), // DMP_Combat_HoldPosition -> DMP_Combat_HoldPosition_128
    (0x0006_6510, "Fallout4.esm", 0x0006_6510), // TurfSystemLinkToSleep -> EMSystemLinkToSleep
    (0x0018_12F6, "Fallout4.esm", 0x0018_12F6), // TurfSystemLinkToTurf -> EMSystemLinkToTurf
    (0x001C_5EDD, "Fallout4.esm", 0x001C_5EDD), // WorkshopStackedItemParent -> WorkshopStackedItemParentKEYWORD
    (0x000F_9E1B, "Fallout4.esm", 0x000F_9E1B), // LinkTerminalRobot -> LinkTerminalProtectron
    (0x000F_9E13, "Fallout4.esm", 0x000F_9E13), // LinkCaptive -> DefaultCaptiveLink
];

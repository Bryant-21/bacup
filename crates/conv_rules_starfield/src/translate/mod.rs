//! Starfield->FO4 translator rules as the driver's `pre`, `on_allocate` and `post` slots, run in [`PRE_ORDER`] and
//! [`POST_ORDER`]. The pair map and the FO4 target hook live in `conv_translate::maps` (`maps::map_step`,
//! `maps::target::target_step`).

pub mod animation;
pub mod actors;
pub mod armor;
pub mod conditions;
pub mod decals;
pub mod furniture;
pub mod gate;
pub mod greetings;
pub mod material_swap;
pub mod navmesh;
pub mod objects;
pub mod packages;
pub mod perks;
mod marker_animals;
pub mod placed_picks;
pub mod places;
pub mod quests;
pub mod records;
pub mod resources;
pub mod seed;
pub mod skins;
pub mod serial;
pub mod terminals;
pub mod stand_ins;
pub mod util;
pub mod vehicles;
pub mod weather;
pub mod weapons;

use conv_translate::driver::{Cand, Hooks, SerialStep, Step};
use conv_translate::maps::layouts::{normalize_efsh, normalize_refr_xloc, SourceFamily};
use conv_translate::world::{Outcome, World};

/// The `pre` steps, in call order.
pub const PRE_ORDER: &[&str] = &[
    "terminals",
    "stand_in_keywords",
    "sanitize_record_header_flags",
    "sanitize_scalar_flags",
    "gmst_strings",
    "perk_text_strings",
    "control_tags",
    "normalize_refr_fixed_width_fields",
    "objectbounds_float_to_int",
    "placed_picks",
    "quest_containers",
    "decals",
    "refr_position_meters_to_units",
    "announce_animated_model",
    "vehicle_furniture",
    "furniture_pose",
    "strip_components_extract_keywords",
    "normalize_furniture_marker_parameters",
    "convert_embedded_navmesh",
    "null_wwise_sounds",
    "namespace_vmad_scripts",
    "drop_transforms_default_preview",
    "strip_incompatible_fixed_width_fields",
    "move_reused_collision_layers",
    "quest_runtime",
    "inline_condition_forms",
    "lower_conditions",
    "model_lightlayer_to_modt",
    "placed_reference",
    "location_grids",
    "leveled_and_faction",
    "light",
    "grass",
    "sound_and_image_space",
    "radio_receiver",
    "material_swaps",
    "armor",
    "packages",
    "idles",
    "perks",
    "actors",
    "resources",
    "weather",
    "weapons",
    "fo4_enum_values",
    "fo4_layouts",
    "struct_formids",
];

/// The `post` steps, in call order.
pub const POST_ORDER: &[&str] = &["sanitize_cell_metadata", "normalize_model_paths", "armor_post"];

pub type Named = Vec<(&'static str, Step)>;

fn h(f: impl Fn(&World, &mut Cand) -> Outcome + Send + Sync + 'static) -> Step {
    Box::new(f)
}

/// `pre` steps by name, in [`PRE_ORDER`].
pub fn pre(world: &World) -> Named {
    let fo4_idles = packages::fo4_idle_names(world);
    let condition_forms = conv_rules_fo76::translate::conditions::ConditionForms::for_function(world, conditions::IS_TRUE_FOR_CONDITION_FORM, conditions::no_fo4_row);
    let form_index = conditions::ConditionFormIndex::from_world(world);
    vec![
        ("terminals", terminals::step(world)),
        ("stand_in_keywords", h(stand_ins::keyword)),
        ("sanitize_record_header_flags", h(records::sanitize_record_header_flags)),
        ("sanitize_scalar_flags", h(records::sanitize_scalar_flags)),
        ("gmst_strings", h(records::gmst_string)),
        ("perk_text_strings", h(records::perk_text_string)),
        ("control_tags", h(records::control_tags)),
        ("normalize_refr_fixed_width_fields", h(records::normalize_refr_fixed_width_fields)),
        ("objectbounds_float_to_int", h(records::objectbounds_float_to_int)),
        ("placed_picks", placed_picks::step(world)),
        ("quest_containers", places::quest_containers(world)),
        ("decals", decals::step(world)),
        ("refr_position_meters_to_units", h(records::refr_position_meters_to_units)),
        ("announce_animated_model", h(animation::announce_animated_model)),
        ("vehicle_furniture", h(vehicles::vehicle_furniture)),
        ("furniture_pose", h(furniture::furniture_pose)),
        ("strip_components_extract_keywords", h(records::strip_components_extract_keywords)),
        ("normalize_furniture_marker_parameters", h(records::normalize_furniture_marker_parameters)),
        ("convert_embedded_navmesh", h(records::convert_embedded_navmesh)),
        ("null_wwise_sounds", h(records::null_wwise_sounds)),
        ("namespace_vmad_scripts", h(records::namespace_vmad_scripts)),
        ("drop_transforms_default_preview", h(records::drop_transforms_default_preview)),
        ("strip_incompatible_fixed_width_fields", h(records::strip_incompatible_fixed_width_fields)),
        ("move_reused_collision_layers", h(records::move_reused_collision_layers)),
        ("quest_runtime", h(quests::lower)),
        ("inline_condition_forms", h(move |w, c| conv_rules_fo76::translate::conditions::inline_condition_forms(w, &condition_forms, c))),
        ("lower_conditions", h(move |w, c| conditions::lower_conditions(w, &form_index, c))),
        ("model_lightlayer_to_modt", h(records::model_lightlayer_to_modt)),
        ("placed_reference", h(places::normalize_placed_reference)),
        ("location_grids", h(places::location_grids)),
        ("leveled_and_faction", h(objects::normalize_leveled_and_faction)),
        ("light", h(objects::normalize_light)),
        ("grass", h(objects::normalize_grass)),
        ("sound_and_image_space", h(objects::normalize_sound_and_image_space)),
        ("radio_receiver", h(objects::radio_receiver)),
        ("material_swaps", h(material_swap::convert)),
        ("armor", h(armor::normalize)),
        ("packages", h(packages::normalize_package)),
        ("idles", h(move |w, c| match &c.rec.sig {
            b"IDLE" => packages::drop_unmatched_idle(&fo4_idles, w, c),
            _ => packages::idle_list(&fo4_idles, w, c),
        })),
        ("perks", h(perks::normalize_perk)),
        ("actors", actors::step(world)),
        ("resources", resources::step(world)),
        ("weather", weather::step(world)),
        ("weapons", weapons::step(world)),
        ("fo4_enum_values", h(records::fo4_enum_values)),
        // The shared FO4 contracts, last so they see the final field set: REFR `XLOC` 16 bytes, EFSH's
        // ICON/NAM7/NAM8/DATA/DNAM with a 157-byte DNAM.
        (
            "fo4_layouts",
            h(|w, c| {
                match &c.rec.sig {
                    b"REFR" => {
                        normalize_refr_xloc(c);
                        records::fo4_lock_data(w, c);
                    }
                    b"EFSH" => normalize_efsh(c, SourceFamily::Starfield),
                    _ => {}
                }
                Outcome::KEEP
            }),
        ),
        ("struct_formids", h(records::struct_formid_sites)),
    ]
}

/// Starfield signatures that stay out of FO4: the run adds them to `PairMap::skip`, and placed `REFR`/`ACHR` whose base
/// is one of them go to `DriverConfig::excluded_bases`. Evidence: `tests/widen.rs` plus `modkit esp check-errors` on
/// 200 emitted records per signature. Starfield-only signatures need no entry (the driver drops them as
/// `unsupported_target_record`), nor do `NAVM`/`NAVI` (the map's own `skip_records`).
pub const EXCLUDED_SIGNATURES: &[(&str, &str)] = &[
    ("MOVT", "38/38 fail check-errors (empty 1-byte fields)"),
    ("NOCM", "fails check-errors (11,624 DATA errors on one record)"),
    ("DOBJ", "a second default-object manager next to Fallout4.esm's"),
];

/// `post` steps by name, in [`POST_ORDER`].
pub fn post(_world: &World) -> Named {
    vec![
        ("sanitize_cell_metadata", h(records::sanitize_cell_metadata)),
        ("normalize_model_paths", h(conv_rules_fo76::translate::strings::normalize_model_paths)),
        ("armor_post", h(armor::post_normalize)),
    ]
}

/// The Starfield serial normalisers, run after allocation.
pub fn on_allocate(_world: &World) -> Vec<SerialStep> {
    vec![Box::new(serial::serial_normalize), Box::new(weapons::bake_sites), Box::new(objects::fo4_keyed_rows)]
}

/// `named` in `order`, without the steps `drop` names; panics on an unknown name.
pub fn in_order(order: &[&str], named: Named, drop: &[String]) -> Vec<Step> {
    for (name, _) in &named {
        assert!(order.contains(name), "{name} is not a Starfield hook");
    }
    let mut named = named;
    named.retain(|(name, _)| !drop.iter().any(|d| d == name));
    named.sort_by_key(|(name, _)| order.iter().position(|n| n == name));
    named.into_iter().map(|(_, s)| s).collect()
}

pub fn hooks(world: &World) -> Hooks {
    Hooks { pre: in_order(PRE_ORDER, pre(world), &[]), on_allocate: on_allocate(world), post: in_order(POST_ORDER, post(world), &[]), ..Hooks::default() }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::sync::Arc;

    use conv_core::plugin::Plugin;
    use conv_translate::world::{RunConfig, World};

    /// A Starfield→FO4 world over an empty source plugin named `Starfield.esm`.
    pub fn world() -> World {
        let plugin = Plugin::from_records("Starfield.esm", &[], &[]).unwrap();
        let config = RunConfig { source_game: "starfield".into(), target_game: "fo4".into(), output_plugin: "Starfield.esm".into(), target_localized: true };
        World::new(config, Arc::new(plugin), false, Default::default(), Vec::new(), Vec::new()).unwrap()
    }

    #[test]
    fn every_hook_is_in_the_order_lists() {
        super::hooks(&world());
    }

    #[test]
    fn excluded_signatures_are_fo4_records_listed_once() {
        let w = world();
        let mut seen = std::collections::BTreeSet::new();
        for (sig, _) in super::EXCLUDED_SIGNATURES {
            let s: [u8; 4] = sig.as_bytes().try_into().unwrap();
            assert!(w.target_defs.rec(&s).is_some(), "{sig} is not an FO4 record: the driver drops it anyway");
            assert!(seen.insert(*sig), "{sig} listed twice");
        }
    }
}

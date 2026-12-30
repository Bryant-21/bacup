//! Skyrim SE→FO4 translator rules on raw records, filling the driver's `admit`, `pre`, `after_walk` and `post` slots
//! ([`hooks`]; the `map` and `target` slots live in `conv_translate::maps`).
//!
//! - `admit`: the creature plan ([`creatures`]: batch-owned RACE/NPC_ defer, admissions ignore the skip list and the
//!   runtime-component drop), then the runtime-component preflight ([`planner`]): unsupported components drop,
//!   supported quest-runtime components defer to the projection pipeline, planned records ignore `skip_records`.
//! - `pre`: one step with its error semantics: the first error stops the body and becomes the run warning
//!   `pre_translate:hook runtime error: …`; the record goes on, except AMMO/WEAP, which fail as a read failure.
//! - `after_walk`: the creature-script actor-value binding (MGEF VMAD properties as target FormIDs).
//! - `post`: armor slots, NPC fields, model paths, TXST smooth-spec.

use conv_core::error::ConversionError;
pub mod benches;
pub mod creatures;
pub mod dialogue_menu;
pub mod furniture;
pub mod gate;
pub mod human_idles;
pub mod items;
pub mod magic;
pub mod magic_art;
pub mod named;
pub mod perks;
pub mod planner;
pub mod quests;
pub mod recipes;
pub mod seed;
pub mod talk_scenes;
pub mod vmad;
pub mod water;
pub mod weather;

use conv_rules_fo76::translate::strings::normalize_model_paths;
use conv_rules_legacy::translate::lane_a::add_preview_transform;
use conv_translate::default::Decoder;
use conv_translate::driver::{Cand, Hooks, SerialStep, Step};
use conv_translate::maps::layouts::{self, SourceFamily};
use conv_translate::maps::PairMap;
use conv_translate::site::FormKey;
use conv_translate::world::{Outcome, Warning, World};

pub fn fo4(world: &World, local: u32) -> FormKey {
    FormKey { plugin: world.names.get("Fallout4.esm").expect("fixed plugin names are interned by World::new"), local }
}

/// A raw source FormID whose master index is at most the master count.
pub fn strict_key(world: &World, raw: u32) -> Option<FormKey> {
    if (raw >> 24) as usize > world.source.masters.len() {
        return None;
    }
    world.source_key(raw)
}

/// In call order; the first error stops it.
fn pre_body(world: &World, ammo: &items::RangedAmmo, creatures: &items::CreatureAddons, c: &mut Cand) -> Result<(), ConversionError> {
    items::drop_alternate_textures(c);
    items::normalize_skyrim_ammo(world, c)?;
    items::normalize_skyrim_weapon(world, ammo, c)?;
    items::armor_rating_effects(world, c);
    magic::lower_magic_record_for_fo4(world, c)?;
    items::sound_properties_to_descriptors(world, c);
    let mut warnings = quests::convert_vmads(c);
    warnings.extend(quests::lower(world, c).unwrap_or_default());
    c.rec.warnings.extend(warnings.into_iter().map(|w| Warning::new("skyrim_quest_runtime", w)));
    magic::normalize_standalone_vmad_for_fo4(c);
    magic::rewrite_attack_script_bindings(c)?;
    items::drop_incompatible_debr_modt(c);
    items::normalize_refr_map_marker_tnam(c);
    items::normalize_sopm_attenuation(c);
    items::widen_skyrim_movt_sped(c);
    items::widen_skyrim_csty_long_range(c);
    items::lower_skyrim_enum_values(c);
    items::skyrim_pack_topic_to_pdto(world, c);
    items::lower_skyrim_light(c);
    perks::lower_entry_points(world, c);
    match &c.rec.sig {
        b"REFR" => {
            layouts::normalize_refr_xloc(c);
            items::never_fades_base_to_full_lod_ref(world, c);
        }
        b"ACHR" => items::horse_to_vehicle_link(world, c),
        b"PACK" => {
            furniture::off_the_chopping_block(c);
            items::skyrim_shout_procedure_to_done(c);
        }
        b"NPC_" => items::default_skyrim_npc_voice(world, c),
        b"ARMO" => {
            items::armor_rating(c);
            items::keep_worn_armor_addons(world, creatures, c);
        }
        b"ACTI" | b"FLOR" => items::activation_prompt(c),
        b"BOOK" => items::lower_skyrim_book(world, c),
        b"EFSH" => magic_art::efsh(world, c),
        b"WTHR" => {
            weather::retarget_weather_sounds(world, c);
            weather::normalize_skyrim_weather(c);
        }
        b"IMGS" => items::lower_skyrim_imagespace(c),
        b"WATR" => layouts::normalize_skyrim_watr(c),
        b"SPGD" => layouts::normalize_skyrim_spgd(c),
        b"CELL" => {
            water::unflowed_cell_water(world, c);
            weather::widen_interior_lighting(c);
        }
        b"LGTM" => weather::widen_interior_lighting(c),
        b"SNDR" => items::namespace_skyrim_sound_files(c),
        b"PROJ" => magic_art::proj(world, c),
        b"EXPL" => magic_art::expl(world, c),
        b"HAZD" | b"IPDS" => magic_art::in_place(world, c),
        _ => {}
    }
    items::bind_placed_struct_links(world, c);
    items::bind_record_struct_links(world, c);
    recipes::lower(world, c);
    Ok(())
}

pub fn pre_translate(world: &World, ammo: &items::RangedAmmo, creatures: &items::CreatureAddons, c: &mut Cand) -> Outcome {
    let start = c.rec.warnings.len();
    let mut out = Outcome::KEEP;
    if let Err(e) = pre_body(world, ammo, creatures, c) {
        if matches!(&c.source_sig, b"AMMO" | b"WEAP") {
            return Outcome::fail(format!("pre_translate:hook runtime error: {e}"));
        }
        out.warnings.push(Warning::new("pre_translate", format!("hook runtime error: {e}")));
    }
    out.warnings.extend(c.rec.warnings[start..].iter().cloned());
    out
}

pub fn post_translate(world: &World, creatures: &items::CreatureAddons, c: &mut Cand) -> Outcome {
    items::normalize_skyrim_armor(world, creatures, c);
    items::normalize_skyrim_npc(world, c);
    add_preview_transform(world, c);
    let out = normalize_model_paths(world, c);
    layouts::normalize_txst_smooth_spec(c, SourceFamily::SkyrimSe);
    out
}

/// The `after_walk` slot: a failure fails the record.
pub fn bind_actor_values() -> SerialStep {
    Box::new(|world, mapper, c| match magic::bind_attack_script_actor_values(world, mapper, c) {
        Ok(()) => Outcome::KEEP,
        Err(e) => Outcome::fail(format!("skyrim_creature_script_actor_values:{e}")),
    })
}

/// Widening (a listed delta): a Skyrim IMAD `DNAM` is FO4's first 244 bytes; FO4 appends the vignette
/// radius/strength key counts, set to the two neutral rows the map step's projection adds (`NAM5`/`NAM6`).
pub fn widen_imad(_: &World, c: &mut Cand) -> Outcome {
    let dnam: Vec<usize> = (0..c.rec.subs.len()).filter(|&i| c.rec.subs[i].sig == *b"DNAM").collect();
    if c.rec.sig == *b"IMAD" && dnam.len() == 1 && c.kinds[dnam[0]].is_bytes() && c.rec.subs[dnam[0]].data.len() == 244 {
        c.rec.subs[dnam[0]].data.extend([2u32, 2].iter().flat_map(|n| n.to_le_bytes()));
        c.kinds[dnam[0]] = conv_translate::default::Kind::Fitted;
    }
    Outcome::KEEP
}

/// Names of the slot steps, for the gate's attribution check (`TRANSLATE_DROP_HOOKS`); `widen-*` are the
/// widenings (dropping both gives the baseline's coverage).
pub const STEPS: [&str; 7] = ["admit", "pre_translate", "fit_land_layers", "bind_actor_values", "post_translate", "widen-vtyp", "widen-imad"];

/// The `admit`, `pre`, `after_walk` and `post` slots, without the steps named in `drop`. An error from the
/// runtime-component preflight over the source fails the run.
pub fn hooks(world: &World, drop: &[String]) -> Result<Hooks, ConversionError> {
    let on = |name: &str| !drop.iter().any(|d| d == name);
    let mut hooks = Hooks::default();
    if on("admit") {
        let skip = PairMap::for_pair(&world.config.source_game, &world.config.target_game)?.skip;
        let plan = std::sync::Arc::new(planner::plan(world, &Decoder::new(world), skip, on("widen-vtyp"))?);
        let creatures = creatures::run_of(world);
        let admit: Step = Box::new(move |_, c| {
            if let Some(deferred) = creatures.as_ref().and_then(|r| r.admit(c)) {
                return deferred;
            }
            plan.admit(c, creatures.as_ref().is_some_and(|r| r.admitted(c.source, &c.source_sig)))
        });
        hooks.admit.push(admit);
    }
    if let Some(run) = creatures::run_of(world) {
        hooks.gates.push(creatures::gates(run));
    }
    let addons = std::sync::Arc::new(items::CreatureAddons::of(world));
    if on("pre_translate") {
        let addons = addons.clone();
        let ammo = items::RangedAmmo::of(world);
        hooks.pre.push(Box::new(move |world, c| pre_translate(world, &ammo, &addons, c)));
        let recipe_benches = benches::RecipeBenches::of(world);
        hooks.pre.push(Box::new(move |world, c| {
            benches::open_crafting_menu(world, &recipe_benches, c);
            furniture::seats_beds_and_leans(world, c);
            Outcome::KEEP
        }));
        hooks.on_allocate.push(Box::new(recipes::drop_unmapped_ingredients));
    }
    if on("widen-imad") {
        hooks.pre.push(Box::new(widen_imad));
    }
    if on("fit_land_layers") {
        hooks.pre.push(conv_rules_legacy::translate::lane_a::fit_land_step(None));
    }
    if on("bind_actor_values") {
        hooks.after_walk.push(bind_actor_values());
    }
    if on("post_translate") {
        hooks.post.push(Box::new(move |world, c| post_translate(world, &addons, c)));
    }
    hooks.post.push(human_idles::step(world));
    Ok(hooks)
}

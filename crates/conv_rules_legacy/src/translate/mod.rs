//! FNV/FO3→FO4 translator rules on raw records, filling the driver's slots.
//!
//! Steps run in one fixed order per slot ([`order`]); each [`Lane`] registers its steps by name and [`hooks`] puts them in
//! that order. `A` is the `pre`/`post` record lowerings (here); `B` packages, conditions and the pass-A serial normalisers;
//! `C` admission, allocation and the creature dependency closure.
//!
//! `pre` semantics: a step that fails ends the `pre` body with the warning `pre_translate:hook runtime error: …`: it sets
//! [`PreStop`], which every later `pre` step honours.

use conv_core::error::ConversionError;
pub mod conditions;
pub mod creatures;
pub mod fields;
pub mod gate;
pub mod gate_a;
pub mod gate_c;
pub mod hit_effects;
pub mod idle_lists;
pub mod idles;
pub mod items;
pub mod key_tokens;
pub mod lane_a;
pub mod lane_b;
pub mod lane_c;
pub mod legacy_flags;
pub mod legacy_perks;
pub mod magic;
pub mod mgef;
pub mod named;
pub mod oblivion;
pub mod pack;
pub mod packages;
pub mod perk;
pub mod preflight;
pub mod race;
pub mod recipes;
pub mod reputation;
pub mod scrap;
pub mod seed;
pub mod serial;
pub mod skills;
pub mod sounds;
pub mod static_creatures;
pub mod wrld;

use conv_translate::driver::{Cand, ChunkGate, Hooks, SerialStep, Step};
use conv_translate::world::{Outcome, Warning, World};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lane {
    A,
    B,
    C,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Family {
    Fnv,
    Fo3,
    Oblivion,
}

impl Family {
    pub fn of(world: &World) -> Option<Family> {
        match world.config.source_game.as_str() {
            "fnv" => Some(Family::Fnv),
            "fo3" => Some(Family::Fo3),
            "oblivion" => Some(Family::Oblivion),
            _ => None,
        }
    }

    pub fn game(self) -> &'static str {
        match self {
            Family::Fnv => "fnv",
            Family::Fo3 => "fo3",
            Family::Oblivion => "oblivion",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Slot {
    Admit,
    Pre,
    OnAllocate,
    AfterRemap,
    OnDeferred,
    Post,
}

pub const ADMIT_ORDER: &[(&str, Lane)] = &[
    ("admit_creature_dependency", Lane::C),
    ("capture_fnv_scri_target", Lane::C),
    ("apply_legacy_creature_race_policy", Lane::C),
    ("lower_acre_signature", Lane::C),
    ("carry_base_starts_dead", Lane::C),
    ("lower_admitted_creature_idle", Lane::B),
];

/// `FnvFo4Hook::pre_translate`, in call order, for both legacy Fallout families. A step the family does not
/// register is skipped.
pub const LEGACY_FALLOUT_PRE_ORDER: &[(&str, Lane)] = &[
    ("creature_imagespace_lower", Lane::A),
    ("lower_legacy_lvlc_to_lvln", Lane::A),
    ("lower_legacy_ammo", Lane::A),
    ("decode_legacy_leveled_item_entries", Lane::A),
    ("lower_generic_legacy_package", Lane::B),
    ("lower_legacy_combat_style", Lane::A),
    ("lower_legacy_body_part_data", Lane::A),
    ("lower_legacy_debris", Lane::A),
    ("lower_legacy_explosion", Lane::A),
    ("lower_legacy_light", Lane::A),
    ("lower_legacy_faction", Lane::A),
    ("lower_legacy_impact_dataset", Lane::A),
    ("lower_legacy_impact", Lane::A),
    ("lower_legacy_texture_set", Lane::A),
    ("legacy_misc_scrap_components", Lane::A),
    ("drop_global_fields", Lane::A),
    ("drop_incompatible_fields", Lane::A),
    ("tune_legacy_lighting", Lane::A),
    ("lower_legacy_region_sounds", Lane::A),
    ("lower_legacy_flags", Lane::A),
];

pub const ON_ALLOCATE_ORDER: &[(&str, Lane)] = &[
    ("finalize_lowered_acre", Lane::C),
    ("map_creature_race", Lane::C),
    ("normalize_legacy_serial_record_once", Lane::B),
];

pub const AFTER_REMAP_ORDER: &[(&str, Lane)] = &[("append_fnv_scri_link", Lane::C)];

pub const ON_DEFERRED_ORDER: &[(&str, Lane)] = &[("append_deferred_fnv_scri_link", Lane::C)];

pub const POST_ORDER: &[(&str, Lane)] = &[
    ("normalize_model_paths", Lane::A),
    ("use_fo4_flame_models", Lane::A),
    ("repair_legacy_static_model", Lane::A),
    ("rewrite_legacy_speedtree_model", Lane::A),
    ("flag_legacy_editor_markers", Lane::A),
    ("normalize_txst_smooth_spec", Lane::A),
    ("rewrite_legacy_key_tokens", Lane::A),
];

pub fn order(family: Family, slot: Slot) -> &'static [(&'static str, Lane)] {
    match (slot, family) {
        (Slot::Admit, _) => ADMIT_ORDER,
        (Slot::Pre, Family::Fnv | Family::Fo3) => LEGACY_FALLOUT_PRE_ORDER,
        (Slot::Pre, Family::Oblivion) => &[],
        (Slot::OnAllocate, _) => ON_ALLOCATE_ORDER,
        (Slot::AfterRemap, _) => AFTER_REMAP_ORDER,
        (Slot::OnDeferred, _) => ON_DEFERRED_ORDER,
        (Slot::Post, _) => POST_ORDER,
    }
}

pub type Named = Vec<(&'static str, Step)>;
pub type NamedSerial = Vec<(&'static str, SerialStep)>;

#[derive(Default)]
pub struct LaneSteps {
    pub admit: Named,
    pub pre: Named,
    pub post: Named,
    pub on_allocate: NamedSerial,
    pub after_remap: NamedSerial,
    pub on_deferred: NamedSerial,
    pub gates: Vec<ChunkGate>,
}

pub struct PreStop;

pub fn h(f: impl Fn(&World, &mut Cand) -> Outcome + Send + Sync + 'static) -> Step {
    Box::new(f)
}

pub fn fallible(f: impl Fn(&World, &mut Cand) -> Result<Outcome, ConversionError> + Send + Sync + 'static) -> Step {
    Box::new(move |w, c| match f(w, c) {
        Ok(outcome) => outcome,
        Err(e) => {
            c.notes.push(Box::new(PreStop));
            Outcome::KEEP.warn(Warning::new("pre_translate", format!("hook runtime error: {e}")))
        }
    })
}

fn guarded(step: Step) -> Step {
    Box::new(move |w, c| if c.note::<PreStop>().is_some() { Outcome::KEEP } else { step(w, c) })
}

pub fn lane_steps(world: &World, family: Family, lane: Lane) -> LaneSteps {
    match lane {
        Lane::A => lane_a::steps(world, family),
        Lane::B => lane_b::steps(world, family),
        Lane::C => lane_c::steps(world, family),
    }
}

/// `named` in `order`; panics on a name the order does not list or that a lane registers twice.
pub fn in_order<T>(order: &[(&str, Lane)], named: Vec<(&'static str, T)>) -> Vec<T> {
    let mut slots: Vec<Option<T>> = order.iter().map(|_| None).collect();
    for (name, step) in named {
        let at = order.iter().position(|(n, _)| *n == name).unwrap_or_else(|| panic!("{name} is not a legacy hook of this slot"));
        assert!(slots[at].replace(step).is_none(), "{name} registered twice");
    }
    slots.into_iter().flatten().collect()
}

pub fn hooks(world: &World) -> Hooks {
    let family = Family::of(world).expect("the legacy hooks serve FNV/FO3 sources");
    let mut all = LaneSteps::default();
    for lane in [Lane::A, Lane::B, Lane::C] {
        let s = lane_steps(world, family, lane);
        all.admit.extend(s.admit);
        all.pre.extend(s.pre);
        all.post.extend(s.post);
        all.on_allocate.extend(s.on_allocate);
        all.after_remap.extend(s.after_remap);
        all.on_deferred.extend(s.on_deferred);
        all.gates.extend(s.gates);
    }
    Hooks {
        admit: in_order(order(family, Slot::Admit), all.admit),
        pre: in_order(order(family, Slot::Pre), all.pre).into_iter().map(guarded).collect(),
        on_allocate: in_order(order(family, Slot::OnAllocate), all.on_allocate),
        after_remap: in_order(order(family, Slot::AfterRemap), all.after_remap),
        on_deferred: in_order(order(family, Slot::OnDeferred), all.on_deferred),
        post: in_order(order(family, Slot::Post), all.post),
        gates: all.gates,
        ..Hooks::default()
    }
}

pub fn pre_steps(world: &World, family: Family, lanes: &[Lane], drop: &[String]) -> Named {
    let mut named: Named = lanes.iter().flat_map(|&l| lane_steps(world, family, l).pre).collect();
    named.retain(|(n, _)| !drop.iter().any(|d| d == n));
    let order = order(family, Slot::Pre);
    named.sort_by_key(|(n, _)| order.iter().position(|(o, _)| o == n));
    named.into_iter().map(|(n, s)| (n, guarded(s))).collect()
}

pub fn on_allocate_steps(world: &World, family: Family, lanes: &[Lane], drop: &[String]) -> NamedSerial {
    let mut named: NamedSerial = lanes.iter().flat_map(|&l| lane_steps(world, family, l).on_allocate).collect();
    named.retain(|(n, _)| !drop.iter().any(|d| d == n));
    named.sort_by_key(|(n, _)| ON_ALLOCATE_ORDER.iter().position(|(o, _)| o == n));
    named
}

pub fn post_steps(world: &World, family: Family, lanes: &[Lane], drop: &[String]) -> Named {
    let mut named: Named = lanes.iter().flat_map(|&l| lane_steps(world, family, l).post).collect();
    named.retain(|(n, _)| !drop.iter().any(|d| d == n));
    named.sort_by_key(|(n, _)| POST_ORDER.iter().position(|(o, _)| o == n));
    named
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_order_name_is_unique_per_slot() {
        for order in [ADMIT_ORDER, LEGACY_FALLOUT_PRE_ORDER, ON_ALLOCATE_ORDER, AFTER_REMAP_ORDER, ON_DEFERRED_ORDER, POST_ORDER] {
            let mut names: Vec<_> = order.iter().map(|(n, _)| *n).collect();
            names.sort();
            names.dedup();
            assert_eq!(names.len(), order.len());
        }
    }
}

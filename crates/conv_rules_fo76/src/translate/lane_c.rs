//! Lane C (world, actors, misc): registration by hook name, the helpers the lane's modules share, and the
//! small one-subrecord rules.
//!
//! Reading rules: only `Kind::Bytes`/`Relaid` are raw bytes; `Fitted` and `Hand` are rule- or decoder-built
//! structs, never re-read as bytes. A zstring and a localized string's resolved text are strings.

use std::sync::Arc;

use conv_translate::default::{zstring, Kind};
use conv_translate::driver::Cand;
use conv_translate::site::{FormKey, LStr, SiteKind};
use conv_translate::world::{Outcome, World};

use super::fields::{edit, from_fo76, Entry, V};
use super::{actors, furniture, lights, object_template, packages, places, strings, Named};

fn h(f: impl Fn(&World, &mut Cand) -> Outcome + Send + Sync + 'static) -> conv_translate::driver::Step {
    Box::new(f)
}

pub fn target_masters(world: &World) -> Arc<Vec<String>> {
    Arc::new(world.masters.iter().map(|m| m.name.clone()).collect())
}

pub fn lane_c_pre(world: &World) -> Named {
    let masters = target_masters(world);
    let templates = Arc::new(object_template::Catalog::from_source(world));
    let race_spells = Arc::new(actors::RemappedRaceSpells::from_world(world));
    let level_bands = Arc::new(actors::ActorLevelBands::from_world(world));
    vec![
        ("normalize_workshop_power_connection_keyword", h(places::normalize_workshop_power_connection_keyword)),
        ("route_skip_havok_misc_to_static_model", h(strings::route_skip_havok_misc_to_static_model)),
        ("strip_bee_swarm_ant_limb_replacements", h(actors::strip_bee_swarm_ant_limb_replacements)),
        ("normalize_child_underarmor_slots", h(actors::normalize_child_underarmor_slots)),
        ("start_actor_values_at_their_lower_limit", h(start_actor_values_at_their_lower_limit)),
        ("name_nameless_keywords_and_actor_values", h(name_nameless_keywords_and_actor_values)),
        ("normalize_arma_upper_body_skin_slots", h(actors::normalize_arma_upper_body_skin_slots)),
        ("materialize_inherited_object_template", h(move |w, c| object_template::materialize_inherited_object_template(w, &templates, c))),
        ("normalize_chinese_stealth_arma_pipboy_slot", h(actors::normalize_chinese_stealth_arma_pipboy_slot)),
        ("drop_global_fields", h(drop_global_fields)),
        ("lower_music_instrument_to_vmad", h(move |w, c| furniture::lower_music_instrument_to_vmad(w, &masters, c))),
        ("strip_unsupported_race_tint_tables", h(strip_unsupported_race_tint_tables)),
        ("convert_nif_backed_empty_scol_to_stat", h(places::convert_nif_backed_empty_scol_to_stat)),
        ("strip_wrld_runtime_tables", h(places::strip_wrld_runtime_tables)),
        ("normalize_npc_perk_entries", h(actors::normalize_npc_perk_entries)),
        ("normalize_npc_raw_form_refs", h(actors::normalize_npc_raw_form_refs)),
        ("carry_remapped_race_spells", h(move |_, c| actors::carry_remapped_race_spells(&race_spells, c))),
        ("scale_actors_to_their_fo76_level_band", h(move |_, c| actors::scale_actors_to_their_fo76_level_band(&level_bands, c))),
        ("normalize_cont_raw_form_refs", h(actors::normalize_cont_raw_form_refs)),
        ("strip_orphan_term_conditions", h(strip_orphan_term_conditions)),
        ("normalize_refr_map_marker_tnam", h(places::normalize_refr_map_marker_tnam)),
        ("rename_furniture_marker_parameters", h(furniture::rename_furniture_marker_parameters)),
        ("inherit_storm_cell_fog_from_fo4_template", h(places::inherit_storm_cell_fog_from_fo4_template)),
        ("inherit_ambient_light_for_unlit_fo76_cells", h(places::inherit_ambient_light_for_unlit_fo76_cells)),
        ("scale_cell_fog_color_by_source_imagespace", h(places::scale_cell_fog_color_by_source_imagespace)),
        ("strip_zero_health_cont_destructibles", h(actors::strip_zero_health_cont_destructibles)),
        ("normalize_explosive_mstt_destruction_flags", h(actors::normalize_explosive_mstt_destruction_flags)),
        ("normalize_note_scene_ref", h(normalize_note_scene_ref)),
        ("convert_txst_decal_data_to_fo4_layout", h(places::convert_txst_decal_data_to_fo4_layout)),
        ("normalize_fo76_watr", h(|_, c| {
            conv_translate::maps::layouts::normalize_fo76_watr(c);
            Outcome::KEEP
        })),
        ("adapt_emote_idle", h(strings::adapt_emote_idle)),
        ("convert_or_drop_cell_combined_reference_index", h(places::convert_or_drop_cell_combined_reference_index)),
        ("translate_weather_volumetric_lighting", h(places::translate_weather_volumetric_lighting)),
    ]
}

pub fn lane_c_post(world: &World) -> Named {
    let masters = target_masters(world);
    let aggro_radii = Arc::new(actors::VanillaAggroRadii::from_masters(world));
    vec![
        ("rewrite_fo76_font_aliases_in_record", h(strings::rewrite_fo76_font_aliases_in_record)),
        ("ensure_anio_unload_event", h(ensure_anio_unload_event)),
        ("strip_wsbunker_intercom_radio", h(strip_wsbunker_intercom_radio)),
        ("normalize_npc_raw_form_refs", h(actors::normalize_npc_raw_form_refs)),
        ("normalize_rd01_assassin_combat_style", h(actors::normalize_rd01_assassin_combat_style)),
        ("fill_vanilla_aggro_radii", h(move |w, c| actors::fill_vanilla_aggro_radii(w, &aggro_radii, c))),
        ("ensure_w05_nuke_reaction_base_outfit", h(move |w, c| actors::ensure_w05_nuke_reaction_base_outfit(w, &masters, c))),
        ("convert_or_drop_region_objects", h(places::convert_or_drop_region_objects)),
        ("map_fo76_fallback_package_procedure", h(packages::map_fo76_fallback_package_procedure)),
        ("normalize_fo76_pack_procedure_tree", h(packages::normalize_fo76_pack_procedure_tree)),
        ("strip_fo76_only_subrecord_tails", h(strip_fo76_only_subrecord_tails)),
        ("normalize_idlm_flags", h(normalize_idlm_flags)),
        ("ensure_default_one_state_activator_animation", h(furniture::ensure_default_one_state_activator_animation)),
        ("drop_furniture_workbench_data_without_bench_type", h(furniture::drop_furniture_workbench_data_without_bench_type)),
        ("strip_workbench_destructibles", h(furniture::strip_workbench_destructibles)),
        ("harden_raider_camp_pipe", h(furniture::harden_raider_camp_pipe)),
        ("ensure_power_armor_furniture_vmad", h(furniture::ensure_power_armor_furniture_vmad)),
        ("ensure_workbench_script_vmad", h(furniture::ensure_workbench_script_vmad)),
        ("strip_term_looping_sound_snam", h(furniture::strip_term_looping_sound_snam)),
        ("clear_invalid_furniture_active_marker_bits", h(furniture::clear_invalid_furniture_active_marker_bits)),
        ("ensure_terminal_player_path_keyword", h(furniture::ensure_terminal_player_path_keyword)),
        ("ensure_light_radius", h(lights::ensure_light_radius)),
        ("normalize_light_data_for_fo4", h(lights::normalize_light_data_for_fo4)),
        ("normalize_cage_bulb_gobo_light_for_fo4", h(lights::normalize_cage_bulb_gobo_light_for_fo4)),
        ("ensure_light_fade_value", h(lights::ensure_light_fade_value)),
        ("translate_weather_visual_effect", h(places::translate_weather_visual_effect)),
        ("normalize_vending_machine_vendor_faction", h(normalize_vending_machine_vendor_faction)),
        ("sell_everything_without_vendor_buy_sell_list", h(sell_everything_without_vendor_buy_sell_list)),
        ("normalize_model_paths", h(strings::normalize_model_paths)),
        ("normalize_boss_sound_paths", h(strings::normalize_boss_sound_paths)),
    ]
}

pub fn raw(e: &Entry) -> Option<&[u8]> {
    e.kind.is_bytes().then_some(e.data.as_slice())
}

pub fn raw_mut(e: &mut Entry) -> Option<&mut Vec<u8>> {
    e.kind.is_bytes().then_some(&mut e.data)
}

pub fn text(e: &Entry) -> Option<String> {
    match e.kind {
        Kind::Str => Some(zstring(&e.data)),
        Kind::LStr => e.sites.iter().find_map(|(off, s)| match s {
            SiteKind::LStr(LStr::Text(t)) if *off == 0 => Some(t.clone()),
            _ => None,
        }),
        _ => None,
    }
}

pub fn set_text(e: &mut Entry, value: &str) {
    if e.kind == Kind::LStr {
        for (_, s) in &mut e.sites {
            if let SiteKind::LStr(LStr::Text(t)) = s {
                *t = value.to_string();
            }
        }
    } else {
        *e = Entry::str(&e.sig, value);
    }
}

pub fn set_int(e: &mut Entry, value: u64) {
    let width = e.data.len().min(8);
    e.data.copy_from_slice(&value.to_le_bytes()[..width]);
}

pub fn fitted_ref(sig: &[u8; 4], key: FormKey, tail: &[u8]) -> Entry {
    let mut data = (key.local & 0x00FF_FFFF).to_le_bytes().to_vec();
    data.extend_from_slice(tail);
    Entry { sig: *sig, data, kind: Kind::Fitted, sites: vec![(0, SiteKind::FormRef(key))] }
}

pub fn view(c: &Cand) -> Vec<Entry> {
    let mut copy = Cand::new(c.source, c.rec.clone(), c.kinds.clone());
    super::fields::take(&mut copy)
}

pub fn eid(c: &Cand) -> Option<String> {
    c.rec.first(b"EDID").map(zstring)
}

pub fn plugin_name(world: &World, key: FormKey) -> &str {
    world.names.name(key.plugin)
}

pub fn own_key(c: &Cand, raw: u32) -> FormKey {
    FormKey { plugin: c.rec.key.plugin, local: raw & 0x00FF_FFFF }
}

pub fn source_form_key(c: &Cand, e: &Entry) -> Option<FormKey> {
    match e.v() {
        V::Fk(k) => Some(k),
        V::Uint(v) => u32::try_from(v).ok().map(|raw| own_key(c, raw)),
        V::Int(v) => u32::try_from(v).ok().map(|raw| own_key(c, raw)),
        _ => raw(e).filter(|b| b.len() == 4).map(|b| own_key(c, u32::from_le_bytes(b.try_into().unwrap()))),
    }
}

pub fn to_i64(e: &Entry) -> Option<i64> {
    match e.v() {
        V::Uint(v) => i64::try_from(v).ok(),
        V::Int(v) => Some(v),
        V::Float(v) if v.is_finite() => Some(v.round() as i64),
        _ => raw(e).filter(|b| b.len() >= 4).map(|b| i64::from(i32::from_le_bytes(b[..4].try_into().unwrap()))),
    }
}

pub fn refs(e: &Entry) -> impl Iterator<Item = FormKey> + '_ {
    e.sites.iter().filter_map(|(_, s)| match s {
        SiteKind::FormRef(k) => Some(*k),
        _ => None,
    })
}

pub fn form_id_usable(e: &Entry) -> bool {
    match e.v() {
        V::Uint(v) => v & 0x00FF_FFFF != 0,
        V::Int(v) => v > 0 && (v as u64) & 0x00FF_FFFF != 0,
        _ if e.kind.is_bytes() => e.data.len() >= 4 && u32::from_le_bytes(e.data[..4].try_into().unwrap()) & 0x00FF_FFFF != 0,
        // shortcut: a decoder-built struct counts its FormRefs only, not non-zero integer leaves; no FO76
        // ONAM/LTMP/PFIG decodes to a struct.
        _ => refs(e).any(|k| k.local & 0x00FF_FFFF != 0),
    }
}

pub fn to_u16(e: &Entry) -> Option<u16> {
    if matches!(e.kind, Kind::Fitted | Kind::Hand(_)) {
        return None;
    }
    e.u16()
}

pub fn to_u32(e: &Entry) -> Option<u32> {
    if matches!(e.kind, Kind::Fitted | Kind::Hand(_)) {
        return None;
    }
    e.u32()
}

const GLOBAL_DROP_SIGS: &[[u8; 4]] = &[*b"VCTX", *b"FVER", *b"FL76", *b"FLWR", *b"MIID", *b"MAGF", *b"CODV", *b"OPDS"];

/// FO76 raises an actor value to its own lower limit (`NAM5`); FO4 has no such limit. A default of -1 with a limit of 0
/// then stays -1, and conditions that ask for 0 never hold.
fn raise_default_to_lower_limit(fields: &mut [Entry]) {
    let float = |sig: &[u8; 4]| fields.iter().find(|e| e.is(sig)).and_then(|e| e.data.as_slice().try_into().ok()).map(f32::from_le_bytes);
    if let (Some(default), Some(limit)) = (float(b"NAM0"), float(b"NAM5"))
        && default < 0.0
        && limit >= 0.0
        && let Some(e) = fields.iter_mut().find(|e| e.is(b"NAM0"))
    {
        e.data = limit.to_le_bytes().to_vec();
    }
}

pub fn start_actor_values_at_their_lower_limit(world: &World, c: &mut Cand) -> Outcome {
    if c.rec.sig == *b"AVIF" && from_fo76(world, c) {
        edit(c, |f| raise_default_to_lower_limit(f));
    }
    Outcome::KEEP
}

/// FO4 keeps these names in memory and always has them, so script extender plugins read them unchecked.
pub fn name_nameless_keywords_and_actor_values(_: &World, c: &mut Cand) -> Outcome {
    if matches!(&c.rec.sig, b"AVIF" | b"LCRT") {
        let name = generated_editor_id(&c.rec.sig, c.source.local);
        edit(c, |f| name_if_nameless(f, &name));
    }
    Outcome::KEEP
}

fn generated_editor_id(sig: &[u8; 4], local: u32) -> String {
    format!("B21_{}_{local:06X}", String::from_utf8_lossy(sig))
}

fn name_if_nameless(fields: &mut Vec<Entry>, name: &str) {
    if fields.iter().any(|e| e.is(b"EDID") && e.data.first().is_some_and(|b| *b != 0)) {
        return;
    }
    fields.retain(|e| !e.is(b"EDID"));
    fields.insert(0, Entry::str(b"EDID", name));
}

pub fn drop_global_fields(_: &World, c: &mut Cand) -> Outcome {
    if c.rec.subs.iter().any(|s| GLOBAL_DROP_SIGS.contains(&s.sig)) {
        edit(c, |f| f.retain(|e| !GLOBAL_DROP_SIGS.contains(&e.sig)));
    }
    Outcome::KEEP
}

pub fn strip_unsupported_race_tint_tables(_: &World, c: &mut Cand) -> Outcome {
    if c.rec.sig != *b"RACE" {
        return Outcome::KEEP;
    }
    edit(c, |f| {
        let mut in_tint_row = false;
        f.retain(|e| match &e.sig {
            b"TINL" => false,
            b"TTGP" | b"TETI" | b"TTEF" | b"TTET" | b"TTEB" | b"TTEC" | b"TTED" | b"TTGE" => {
                in_tint_row = true;
                false
            }
            b"CTDA" | b"CTDT" | b"CIS1" | b"CIS2" if in_tint_row => false,
            _ => {
                in_tint_row = false;
                true
            }
        });
    });
    Outcome::KEEP
}

pub fn strip_orphan_term_conditions(_: &World, c: &mut Cand) -> Outcome {
    if c.rec.sig != *b"TERM" {
        return Outcome::KEEP;
    }
    edit(c, |f| {
        let (mut anchor, mut started, mut keep_strings) = (false, false, false);
        f.retain(|e| match &e.sig {
            b"BSIZ" | b"ISIZ" => {
                (anchor, started, keep_strings) = (false, false, false);
                true
            }
            b"BTXT" | b"ITXT" => {
                (anchor, started, keep_strings) = (true, false, false);
                true
            }
            b"CTDA" | b"CTDT" => {
                keep_strings = anchor;
                started |= keep_strings;
                keep_strings
            }
            b"CIS1" | b"CIS2" => keep_strings,
            _ => {
                if started {
                    (anchor, started) = (false, false);
                }
                keep_strings = false;
                true
            }
        });
    });
    Outcome::KEEP
}

pub fn normalize_note_scene_ref(_: &World, c: &mut Cand) -> Outcome {
    if c.rec.sig != *b"NOTE" {
        return Outcome::KEEP;
    }
    let mut f = super::fields::take(c);
    for e in f.iter_mut().filter(|e| e.is(b"SNAM")) {
        if !matches!(e.kind, Kind::FormId)
            && let Some(key) = source_form_key(c, e)
        {
            *e = Entry::fk(&e.sig, key);
        }
    }
    super::fields::put(c, f);
    Outcome::KEEP
}

pub fn ensure_anio_unload_event(_: &World, c: &mut Cand) -> Outcome {
    if c.rec.sig == *b"ANIO" && !c.rec.subs.iter().any(|s| s.sig == *b"BNAM") {
        edit(c, |f| f.push(Entry::str(b"BNAM", "AnimObjUnequip")));
    }
    Outcome::KEEP
}

pub fn strip_wsbunker_intercom_radio(_: &World, c: &mut Cand) -> Outcome {
    if c.rec.sig == *b"ACTI" && eid(c).is_some_and(|e| e.eq_ignore_ascii_case("WSBunkerIntercom")) {
        edit(c, |f| f.retain(|e| !e.is(b"FNAM") && !e.is(b"RADR")));
    }
    Outcome::KEEP
}

pub fn strip_fo76_only_subrecord_tails(_: &World, c: &mut Cand) -> Outcome {
    let (sig, max) = match &c.rec.sig {
        b"FURN" | b"TERM" => (b"WBDT", 1),
        b"MOVT" => (b"SPED", 112),
        _ => return Outcome::KEEP,
    };
    edit(c, |f| {
        for e in f.iter_mut().filter(|e| e.is(sig)) {
            if let Some(b) = raw_mut(e) {
                b.truncate(max);
            }
        }
    });
    Outcome::KEEP
}

pub fn normalize_idlm_flags(_: &World, c: &mut Cand) -> Outcome {
    const UNKNOWN_5: u8 = 0x20;
    if c.rec.sig != *b"IDLM" {
        return Outcome::KEEP;
    }
    edit(c, |f| {
        for e in f.iter_mut().filter(|e| e.is(b"IDLF")) {
            match e.v() {
                V::Uint(v) => set_int(e, v & !u64::from(UNKNOWN_5)),
                V::Int(v) => set_int(e, (v & !i64::from(UNKNOWN_5)) as u64),
                _ => {
                    if let Some(b) = raw_mut(e).filter(|b| b.len() == 1) {
                        b[0] &= !UNKNOWN_5;
                    }
                }
            }
        }
    });
    Outcome::KEEP
}

const MEDICAL_VENDING_MACHINE_FACTION: u32 = 0x175087;
const AMMO_VENDING_MACHINE_FACTION: u32 = 0x1750A5;
const FO4_VENDING_MACHINE_VENDOR_VALUES: [u8; 12] = [0, 0, 24, 0, 0xF4, 0x01, 0, 0, 1, 1, 1, 0];
const FO4_VENDOR_NEAR_SELF: [u8; 16] = [12, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
const FACT_VENDOR_FLAG: u64 = 0x4000;

pub fn sell_everything_without_vendor_buy_sell_list(_: &World, c: &mut Cand) -> Outcome {
    let flags = |e: &Entry| match e.v() {
        V::Uint(v) => v,
        _ => raw(e).filter(|b| b.len() >= 4).map_or(0, |b| u64::from(u32::from_le_bytes(b[..4].try_into().unwrap()))),
    };
    if c.rec.sig != *b"FACT" || c.rec.subs.iter().any(|s| s.sig == *b"VEND") {
        return Outcome::KEEP;
    }
    edit(c, |f| {
        if !f.iter().any(|e| e.is(b"DATA") && flags(e) & FACT_VENDOR_FLAG != 0) {
            return;
        }
        for e in f.iter_mut().filter(|e| e.is(b"VENV")) {
            if let Some(flag) = raw_mut(e).and_then(|b| b.get_mut(9)) {
                *flag = 1;
            }
        }
    });
    Outcome::KEEP
}

pub fn normalize_vending_machine_vendor_faction(_: &World, c: &mut Cand) -> Outcome {
    if c.rec.sig != *b"FACT" || !matches!(c.rec.key.local, MEDICAL_VENDING_MACHINE_FACTION | AMMO_VENDING_MACHINE_FACTION) {
        return Outcome::KEEP;
    }
    edit(c, |f| {
        for (sig, value) in [(b"VENV", &FO4_VENDING_MACHINE_VENDOR_VALUES[..]), (b"PLVD", &FO4_VENDOR_NEAR_SELF[..])] {
            match f.iter_mut().find(|e| e.is(sig)) {
                Some(e) => *e = Entry::bytes(sig, value),
                None => f.push(Entry::bytes(sig, value)),
            }
        }
    });
    Outcome::KEEP
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_below_a_limit_of_zero_start_at_the_limit() {
        let start = |default: f32, limit: f32| {
            let mut fields = vec![Entry::bytes(b"NAM0", &default.to_le_bytes()), Entry::bytes(b"NAM5", &limit.to_le_bytes())];
            raise_default_to_lower_limit(&mut fields);
            f32::from_le_bytes(fields[0].data.as_slice().try_into().unwrap())
        };
        assert_eq!(start(-1.0, 0.0), 0.0);
        assert_eq!(start(-1.0, f32::MIN), -1.0);
        assert_eq!(start(0.0, 100.0), 0.0);
    }

    #[test]
    fn only_a_missing_or_empty_name_is_generated() {
        let name = generated_editor_id(b"AVIF", 0x8F610C);
        assert_eq!(name, "B21_AVIF_8F610C");
        let value = || Entry::bytes(b"NAM0", &[0; 4]);
        for mut fields in [vec![value()], vec![Entry::str(b"EDID", ""), value()]] {
            name_if_nameless(&mut fields, &name);
            assert!(fields.len() == 2 && fields[0].is(b"EDID") && fields[0].zstr_is(&name));
        }
        let mut named = vec![Entry::str(b"EDID", "Health"), value()];
        name_if_nameless(&mut named, &name);
        assert!(named.len() == 2 && named[0].zstr_is("Health"));
    }
}

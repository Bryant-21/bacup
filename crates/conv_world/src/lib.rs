//! The record track's world stages as `conv_core` rule sets, one module per record phase. Each module
//! exports a `FACTORY`; `conversion::world_stages` lists them by phase label.

pub mod cell_locations;
pub mod encounter_zones;
pub mod interior_cells;
pub mod light_model;
pub mod leveled_bases;
pub mod light_radii;
pub mod linked_refs;
pub mod loc_ref_types;
pub mod material_swaps;
pub mod navi;
pub mod placed_locations;
pub mod placed_offset;
pub mod placed_lod_flags;
pub mod placed_record_vmad;
pub mod projected;
pub mod quest_reference_conditions;
pub mod record_dependencies;
pub mod runtime_gates;
pub mod security_bars;
pub mod sky_regions;
pub mod story_manager;
pub mod strip_refr_placed_child;
pub mod two_state_initial_state;
pub mod teleport_doors;
pub mod unreal_navigation;
pub mod vault79_reactor;
pub mod vendor_dialogue;
pub mod water_primitives;
pub mod worldspace_carry;
pub mod workshop_border_mesh;
pub mod workshop_boundaries;
pub mod xezn_finalize;
pub mod xtel_recentre;

/// Target key to the lowest source key the run mapped to it: the identity a converter key is built from when it
/// names a translated record (never the target id, which a registry-less run can move).
pub(crate) fn target_sources(world: &conv_core::world::World<'_>) -> rustc_hash::FxHashMap<conv_core::world::FormKey, conv_core::world::FormKey> {
    let mut sources = rustc_hash::FxHashMap::<conv_core::world::FormKey, conv_core::world::FormKey>::default();
    for (source, target) in world.mappings() {
        let kept = sources.entry(target).or_insert(source);
        if (world.name(source), source.local) < (world.name(*kept), kept.local) {
            *kept = source;
        }
    }
    sources
}

pub(crate) fn fo76_to_fo4(run: &conv_core::engine::RunContext<'_>) -> bool {
    run.is_pair("fo76", "fo4")
}

/// Any source → FO4.
pub(crate) fn targets_fo4(run: &conv_core::engine::RunContext<'_>) -> bool {
    run.target_game.eq_ignore_ascii_case("fo4") && !run.source_game.eq_ignore_ascii_case("fo4")
}

/// A changed record re-encoded to the schema: subrecords in schema order, null optional FormIDs dropped,
/// no version-control info.
pub(crate) fn reencoded(schema: &conv_core::schema::Schema, mut rec: conv_core::plugin::Rec) -> conv_core::plugin::Rec {
    schema.reorder(&mut rec);
    schema.drop_null_optional_formids(&mut rec);
    conv_core::plugin::Rec { version_control: 0, version2: 0, ..rec }
}

/// Re-encodes a changed own record's localized strings: each lstring id decodes to its text in the target
/// tables and encodes to the lowest id holding that text (same table preferred), allocated when none does;
/// id 0 is the empty text. An id the tables lack is left alone.
pub(crate) fn reintern_lstrings(schema: &conv_core::schema::Schema, world: &mut conv_core::world::World<'_>, rec: &mut conv_core::plugin::Rec) {
    use conv_core::strings::Kind;
    let Some(strings) = world.strings_mut() else { return };
    for sub in rec.subs.iter_mut().filter(|s| s.data.len() == 4 && schema.is_lstring(&rec.sig, &s.sig)) {
        let id = u32::from_le_bytes(sub.data[..4].try_into().unwrap());
        let text = if id == 0 { Some(String::new()) } else { strings.resolve(id).map(str::to_string) };
        let Some(text) = text else { continue };
        let kind = Kind::for_field(&rec.sig, &sub.sig);
        let lowest = strings.id_for_text(&text, kind).unwrap_or_else(|| strings.allocate(&text, kind));
        sub.data = lowest.to_le_bytes().to_vec();
    }
}

#[cfg(test)]
mod tests {
    use conv_core::mapper::MapperTable;
    use conv_core::plugin::Plugin;
    use conv_core::world::{FormKey, World};

    #[test]
    fn a_target_names_the_lowest_source_mapped_to_it() {
        let target = Plugin::from_records("Out.esm", &["Fallout4.esm"], &[]).unwrap();
        let mut world = World::new(target, Vec::new(), None).with_mapper(&MapperTable { next_object_id: 0xFF_FFFF, floor: 0x800, ..MapperTable::default() });
        let (source, own) = (world.intern("SeventySix.esm"), world.intern("Out.esm"));
        let target = FormKey { plugin: own, local: 0x3000 };
        world.add_mapping(FormKey { plugin: source, local: 0x20 }, target);
        world.add_mapping(FormKey { plugin: source, local: 0x10 }, target);
        assert_eq!(super::target_sources(&world)[&target], FormKey { plugin: source, local: 0x10 });
    }
}

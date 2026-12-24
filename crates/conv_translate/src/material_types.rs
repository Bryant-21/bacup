//! Source MATT → the Fallout4.esm MATT the engine already knows it as.
//!
//! FO4 keys a material by the BSCRC32 of its lowercased name (`BGSMaterialType::CalcMaterialID`), and the
//! last loaded record of a name wins (`InitItemImpl` → `MaterialIDMap.SetAt`). A converted MATT named like
//! one of FO4's therefore replaces FO4's for every collision and LTEX that names it, in FO4's own cells
//! too: Skyrim's parentless `Stone` silenced footsteps, Starfield's `GlassStairs` / `GrassStairs` /
//! `SnowStairs` dropped the stairs flag and its `Dirt` dropped CanTunnel. Such a MATT is the FO4 one.

use rustc_hash::FxHashMap;

use crate::default::zstring;
use crate::site::FormKey;
use crate::world::World;

/// Every source MATT whose name is a Fallout4.esm MATT's, mapped to it. With `by_object_id`, a name FO4
/// lacks falls back to the Fallout4.esm MATT at the same object id: FO4 inherited Skyrim's MATTs and
/// renamed some (`Broken Stone` is `StoneBroken`).
pub fn fold(world: &World, by_object_id: bool) -> Vec<(FormKey, FormKey)> {
    let Some(target) = world.masters.iter().find(|m| m.name.eq_ignore_ascii_case("Fallout4.esm")) else { return Vec::new() };
    let Some(plugin) = world.names.get(&target.name) else { return Vec::new() };
    let name = |source: &conv_core::plugin::Plugin, raw| Some(zstring(source.read(raw)?.first(b"MNAM")?).to_ascii_lowercase());
    let own: Vec<u32> = target.form_ids(b"MATT").iter().filter(|raw| *raw >> 24 == target.own_index()).copied().collect();
    let by_name: FxHashMap<String, u32> = own.iter().filter_map(|&raw| Some((name(target, raw)?, raw & 0x00FF_FFFF))).collect();
    world
        .source
        .form_ids(b"MATT")
        .iter()
        .filter_map(|&raw| {
            let key = world.source_key(raw)?;
            let local = name(&world.source, raw)
                .and_then(|n| by_name.get(&n).copied())
                .or_else(|| (by_object_id && own.contains(&key.local)).then_some(key.local))?;
            Some((key, FormKey { plugin, local }))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use conv_core::plugin::{Plugin, Rec, Sub};
    use std::sync::Arc;

    fn matt(form_id: u32, name: &str) -> Rec {
        Rec { sig: *b"MATT", form_id, flags: 0, version_control: 0, form_version: 44, version2: 0, subs: vec![Sub { sig: *b"MNAM", data: format!("{name}\0").into_bytes() }] }
    }

    fn world(source_game: &str, source: &str, records: &[Rec]) -> World {
        let fo4 = Plugin::from_records(
            "Fallout4.esm",
            &[],
            &[matt(0x012F34, "Stone"), matt(0x012F35, "StoneBroken"), matt(0x012F37, "OtherParent"), matt(0x022957, "cloth"), matt(0x012F38, "Dirt"), matt(0x0C6FB1, "GlassStairs")],
        )
        .unwrap();
        let config = crate::world::RunConfig { source_game: source_game.into(), target_game: "fo4".into(), output_plugin: source.into(), target_localized: true };
        World::new(config, Arc::new(Plugin::from_records(source, &[], records).unwrap()), false, Default::default(), Vec::new(), vec![Arc::new(fo4)]).unwrap()
    }

    fn folded(world: &World, by_object_id: bool) -> impl Fn(u32) -> Option<u32> + '_ {
        let fo4 = world.names.get("Fallout4.esm").unwrap();
        let map: FxHashMap<FormKey, FormKey> = fold(world, by_object_id).into_iter().collect();
        move |local| map.get(&world.source_key(local).unwrap()).inspect(|t| assert_eq!(t.plugin, fo4)).map(|t| t.local)
    }

    #[test]
    fn skyrim_materials_fold_by_name_then_inherited_id() {
        let world = world("skyrimse", "Skyrim.esm", &[matt(0x012F34, "Stone"), matt(0x012F35, "Broken Stone"), matt(0x012F37, "Cloth"), matt(0x2D7C5B, "MaterialAsh")]);
        let mapped = folded(&world, true);
        assert_eq!(mapped(0x012F34), Some(0x012F34));
        // The name wins over the shared id 012F37 (FO4's Material_Other).
        assert_eq!(mapped(0x012F37), Some(0x022957));
        assert_eq!(mapped(0x012F35), Some(0x012F35));
        assert_eq!(mapped(0x2D7C5B), None);
    }

    #[test]
    fn starfield_materials_named_like_fo4_fold_and_the_rest_convert() {
        let world = world("starfield", "Starfield.esm", &[matt(0x2F063B, "Dirt"), matt(0x210E73, "GlassStairs"), matt(0x012F35, "Broken"), matt(0x0179D1, "Ore_Iron")]);
        let mapped = folded(&world, false);
        assert_eq!(mapped(0x2F063B), Some(0x012F38));
        assert_eq!(mapped(0x210E73), Some(0x0C6FB1));
        // No object-id fallback outside Skyrim: a shared id is a coincidence there.
        assert_eq!(mapped(0x012F35), None);
        assert_eq!(mapped(0x0179D1), None);
    }
}

use std::collections::BTreeSet;

use super::models::PhaseSelection;

pub const FAMILY_FEEDERS: &[(&str, &[&str])] = &[
    ("NIFs", &["convert_nifs"]),
    ("Havok", &["convert_havok", "synthesize_drivers", "generate_anim_text_data"]),
    ("Meshes", &["convert_nifs", "convert_npc_faces", "generate_anim_text_data"]),
    ("Materials", &["convert_materials"]),
    ("Textures", &["convert_textures", "convert_npc_faces"]),
    ("Terrain", &["convert_terrain"]),
    ("LOD", &["convert_lod"]),
    ("Animations", &["convert_havok", "synthesize_drivers", "convert_animations", "generate_anim_text_data"]),
    ("Scripts", &["convert_scripts"]),
    ("Sounds", &["copy_sounds"]),
];

/// BA2 label prefixes per family. Not identity: FO4 archive aliasing splits Meshes into
/// Meshes/MeshesExtra and renames Scripts' archive to Misc (mod_pack.rs `family_label_aliases`).
pub const FAMILY_BA2_LABEL: &[(&str, &[&str])] = &[
    ("NIFs", &["Meshes", "MeshesExtra"]),
    ("Havok", &["Animations"]),
    ("Meshes", &["Meshes", "MeshesExtra"]),
    ("Materials", &["Materials"]),
    ("Textures", &["Textures"]),
    ("Terrain", &["Materials", "Textures"]),
    ("LOD", &["LOD", "LODTextures"]),
    ("Animations", &["Animations"]),
    ("Scripts", &["Misc"]),
    ("Sounds", &["Sounds"]),
];

#[derive(Clone, Debug, PartialEq)]
pub struct UpgradePlan {
    pub phases: PhaseSelection,
    pub regen_terrain: bool,
    /// Sorted, deduplicated.
    pub swap_labels: Vec<&'static str>,
    pub full_build: bool,
    pub force_regen: bool,
}

#[derive(Debug, thiserror::Error)]
#[error("unknown family {0:?}")]
pub struct UnknownFamily(pub String);

fn lookup<'a>(table: &'a [(&str, &[&'static str])], family: &str) -> Result<&'a [&'static str], UnknownFamily> {
    table
        .iter()
        .find(|(name, _)| *name == family)
        .map(|(_, values)| *values)
        .ok_or_else(|| UnknownFamily(family.to_owned()))
}

fn phases_off() -> PhaseSelection {
    let mut phases = PhaseSelection::default();
    for (_, feeders) in FAMILY_FEEDERS {
        for phase in *feeders {
            phases.set_flag(phase, false);
        }
    }
    phases.build_esp = true;
    phases.translate_records = true;
    phases.convert_placed_records = true;
    // ESM-record mutations always run on the rebuilt ESM (rebuild_cell_offsets must stay last).
    phases.regenerate_modt = true;
    phases.rebuild_cell_offsets = true;
    phases
}

pub fn resolve_upgrade_plan(family_set: &BTreeSet<String>) -> Result<UpgradePlan, UnknownFamily> {
    if family_set.contains("ALL") {
        let swap_labels: BTreeSet<&str> = FAMILY_BA2_LABEL.iter().flat_map(|(_, labels)| labels.iter().copied()).collect();
        return Ok(UpgradePlan {
            phases: PhaseSelection::default(),
            regen_terrain: true,
            swap_labels: swap_labels.into_iter().collect(),
            full_build: true,
            force_regen: false,
        });
    }
    let mut phases = phases_off();
    let mut labels: BTreeSet<&'static str> = BTreeSet::new();
    for family in family_set {
        for phase in lookup(FAMILY_FEEDERS, family)? {
            phases.set_flag(phase, true);
        }
        labels.extend(lookup(FAMILY_BA2_LABEL, family)?.iter().copied());
    }
    // convert_terrain always runs in upgrade mode: the LAND/NAVM graft from the deployed ESM lives
    // inside this phase. `regen_terrain` is what separates a fresh compute from a graft-only pass.
    phases.convert_terrain = true;
    Ok(UpgradePlan {
        phases,
        regen_terrain: family_set.contains("Terrain"),
        swap_labels: labels.into_iter().collect(),
        full_build: false,
        force_regen: false,
    })
}

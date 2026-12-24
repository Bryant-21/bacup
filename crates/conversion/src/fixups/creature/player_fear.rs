use conv_core::error::ConversionError;
use std::collections::HashSet;
use std::path::Path;

use ck_native::anim_text_data::bucket_files::{
    ClipGenEntry, ClipTrigger, clip_generator_data_body,
};
use ck_native::anim_text_data::core::name_id;
use ck_native::anim_text_data::emit::SubgraphInput;
use ck_native::anim_text_data::extract::clip_generator_entries;

fn add_selection_time(entries: &mut [ClipGenEntry]) -> bool {
    let mut changed = false;
    for entry in entries {
        if !entry.clip_name.eq_ignore_ascii_case("AttackFear")
            || !entry.anim_name.eq_ignore_ascii_case("AttackFear")
            || entry
                .triggers
                .iter()
                .any(|trigger| trigger.name.eq_ignore_ascii_case("HitFrame"))
        {
            continue;
        }
        if let Some(donor) = entry
            .triggers
            .iter()
            .find(|trigger| trigger.name == "SpawnExplosionOnGround")
        {
            // Attack selection needs HitFrame metadata; emitting it in HKX would cause melee damage.
            let trigger = ClipTrigger {
                name: "HitFrame".into(),
                time: donor.time,
                flag: donor.flag,
            };
            entry.triggers.push(trigger);
            changed = true;
        }
    }
    changed
}

pub fn write_selection_timing(
    subgraphs: &[SubgraphInput],
    src_meshes: &Path,
    out_meshes: &Path,
) -> Result<(), ConversionError> {
    let mut seen = HashSet::new();
    for subgraph in subgraphs {
        let core = &subgraph.core_behavior;
        if !core
            .to_ascii_lowercase()
            .contains("wendigocolossuscorebehavior")
            || !seen.insert(name_id(core))
        {
            continue;
        }
        let path = out_meshes.join(format!(
            "AnimTextData/ClipGeneratorData/{}.txt",
            name_id(core)
        ));
        if !source_vfs::is_file(&path) {
            continue;
        }
        let mut entries = clip_generator_entries(&src_meshes.join(core.replace('\\', "/")));
        if add_selection_time(&mut entries) {
            std::fs::write(&path, clip_generator_data_body(core, &entries))
                .map_err(|e| ConversionError::context(format!("{}: {e}", path.display()), e))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;

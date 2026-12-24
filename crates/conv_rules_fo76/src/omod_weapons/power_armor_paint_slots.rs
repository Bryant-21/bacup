//! Names the six per-part power armor attach points ("Paint") on their vanilla keywords. FO4 ships the same
//! keywords at the same object ids and EditorIDs (`ap_PowerArmor_HeadMod` and the five body parts) with no
//! display name, so the EditorID remap points every FO76 reference at them and FO76's named copies are never
//! written. The FO4 workbench leaves out an attach point whose keyword has no display name
//! (`ExamineMenu::FindWeaponMods`), so this writes a master override of each keyword carrying FO76's name.

use conv_core::error::ConversionError;
use conv_core::plugin::{Rec, Sub};
use conv_core::world::{FormKey, World};

use super::{Ctx, Tally, localized_string_id};

const PART_ATTACH_POINTS: [u32; 6] = [0x0003_DAFC, 0x0005_5F8C, 0x0005_5F8D, 0x0005_5F8E, 0x0005_5F8F, 0x0005_5F90];

pub fn run(world: &mut World<'_>, ctx: &Ctx) -> Result<Tally, ConversionError> {
    let mut report = Tally::default();
    let Some(source) = world.source.clone().filter(|_| ctx.fo76_to_fo4) else { return Ok(report) };
    let mut added = Vec::new();
    let mut replaced = Vec::new();
    for local in PART_ATTACH_POINTS {
        let source_keyword = FormKey { plugin: world.intern(&source.name), local };
        let Some(target) = world.map_source(source_keyword).filter(|t| !world.is_target_plugin(*t)) else { continue };
        let Ok(Some(name)) = world.source_text(source_keyword, *b"FULL") else { continue };
        let existing = world.target_raw(target).and_then(|raw| world.target_record(raw)).filter(|r| r.sig == *b"KYWD");
        let exists = existing.is_some();
        let keyword = match existing {
            Some(record) => Ok(record),
            None if !world.masters.iter().any(|m| m.name.eq_ignore_ascii_case(world.name(target))) => continue,
            None => world.master_record_for_target(target),
        };
        let Ok(keyword) = keyword else { continue };
        if keyword.has(b"FULL") {
            continue;
        }
        if exists { replaced.push((keyword, name)) } else { added.push((keyword, name)) }
    }
    let name = |world: &mut World<'_>, mut keyword: Rec, text: String| -> Rec {
        let full = match localized_string_id(world, &text, b"KYWD", b"FULL") {
            Some(id) => id.to_le_bytes().to_vec(),
            None => text.into_bytes().into_iter().chain([0]).collect(),
        };
        keyword.subs.push(Sub { sig: *b"FULL", data: full });
        keyword
    };
    for (keyword, text) in added {
        report.upserts.push(name(world, keyword, text));
        report.added += 1;
    }
    for (keyword, text) in replaced {
        report.upserts.push(name(world, keyword, text));
        report.changed += 1;
    }
    report.message = Some(format!("fo76_power_armor_paint_slots:named={}", report.added + report.changed));
    Ok(report)
}

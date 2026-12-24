//! Shelter floors and prefab pieces stack workshop objects.
//!
//! FO4 lets an object be built on another only when the base carries the `WorkshopStackableItem` property.
//! FO76 Shelter floors/terrain and every prefab piece are built on, so their `STAT`/`ACTI` get `PRPS` row
//! `WorkshopStackableItem = 1` unless they already have one; a sheet without it gains the row.

use conv_core::error::ConversionError;
use conv_core::engine::{self, RunContext, Report, RuleFactory, RuleSet};
use conv_core::plugin::Sig;
use conv_core::world::World;

use super::{SchemaOrder, eid_of, fo4_key};

pub const RULE: RuleFactory = RuleFactory { name: NAME, build };
const NAME: &str = "mark_shelter_workshop_surfaces";

const WORKSHOP_STACKABLE_ITEM: u32 = 0x00033D;
const PRPS: Sig = *b"PRPS";

fn build(ctx: &RunContext<'_>) -> Result<Option<Box<dyn RuleSet>>, ConversionError> {
    if ctx.source_game != "fo76" || ctx.target_game != "fo4" {
        return Ok(None);
    }
    Ok(Some(Box::new(Surfaces { order: SchemaOrder::new(ctx.target_game)? })))
}

struct Surfaces {
    order: SchemaOrder,
}

impl RuleSet for Surfaces {
    fn run(&self, world: &mut World<'_>) -> Report {
        let mut report = Report::default();
        let Some(stackable) = fo4_key(world, WORKSHOP_STACKABLE_ITEM).and_then(|fk| world.target_raw(fk)) else {
            return report;
        };
        let changed = engine::per_record(world, &[*b"STAT", *b"ACTI"], |_, mut rec| {
            let model = rec.first(b"MODL").map(|d| String::from_utf8_lossy(d.split(|b| *b == 0).next().unwrap_or(d)).into_owned());
            let eid = eid_of(&rec).map(|e| String::from_utf8_lossy(e).into_owned());
            if !is_shelter_workshop_surface(eid.as_deref(), model.as_deref()) {
                return None;
            }
            let row: Vec<u8> = stackable.to_le_bytes().into_iter().chain(1.0f32.to_le_bytes()).collect();
            match rec.first_mut(&PRPS) {
                Some(sheet) if sheet.chunks_exact(8).any(|r| r[..4] == stackable.to_le_bytes()) => return None,
                Some(sheet) => sheet.extend_from_slice(&row),
                None => self.order.insert(&mut rec, PRPS, row),
            }
            self.order.reencode(&mut rec);
            Some(rec)
        });
        report.changed(NAME, changed);
        report
    }
}

fn is_shelter_workshop_surface(editor_id: Option<&str>, model_path: Option<&str>) -> bool {
    if model_path.is_some_and(|path| is_shelter_model_path(path) || is_prefab_model_path(path)) {
        return true;
    }
    let Some(editor_id) = editor_id else { return false };
    let editor_id = editor_id.to_ascii_lowercase();
    if !editor_id.starts_with("shelters_") {
        return false;
    }
    editor_id.contains("_mainfloor")
        || (editor_id.contains("_mainterrain") && !editor_id.contains("decal"))
        || editor_id.starts_with("shelters_missilesilo_concretefloor_")
        || (editor_id.starts_with("shelters_soundstage_concretefloor_") && !editor_id.contains("_snap_"))
        || editor_id == "shelters_nucleartestbunker_floor"
        || editor_id.starts_with("shelters_vault_basic_floor_")
        || editor_id.starts_with("shelters_vault_basic_floor02_")
        || editor_id.starts_with("shelters_vault_basic_flooroverhang")
        || editor_id.starts_with("shelters_vault_basic_floorpanel")
        || editor_id.starts_with("shelters_vault_basic_floorglasspanel")
}

fn is_shelter_model_path(model_path: &str) -> bool {
    let model_path = model_path.replace('\\', "/").to_ascii_lowercase();
    model_path.strip_prefix("meshes/").unwrap_or(&model_path).starts_with("setdressing/shelters/")
}

fn is_prefab_model_path(model_path: &str) -> bool {
    model_path.replace('\\', "/").to_ascii_lowercase().split('/').any(|c| c == "prefabs")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selects_shelter_floors_and_prefabs() {
        assert!(is_shelter_workshop_surface(None, Some("Meshes/SetDressing/Shelters/X/Floor.nif")));
        assert!(is_shelter_workshop_surface(None, Some("Workshop\\Prefabs\\Wall.nif")));
        assert!(is_shelter_workshop_surface(Some("Shelters_RootCellar_MainFloor01"), None));
        assert!(!is_shelter_workshop_surface(Some("Shelters_RootCellar_MainTerrainDecal"), None));
        assert!(!is_shelter_workshop_surface(Some("Shelters_SoundStage_ConcreteFloor_Snap_01"), None));
        assert!(!is_shelter_workshop_surface(Some("Workshop_Floor"), Some("SetDressing/Other.nif")));
    }
}

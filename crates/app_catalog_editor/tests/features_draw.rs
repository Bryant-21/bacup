//! Headless draws of the feature extensions' views: none of them may change the entry they only show.

use std::rc::Rc;

use app_catalog_editor::features::weapon_model_swaps::{self, Mod, Weapon, World};
use app_catalog_editor::features::{EntryView, extension_for};
use app_catalog_editor::forms::FakeForms;
use app_catalog_editor::model::{FeatureDocument, FeatureSource, Schemas};
use serde_json::{Value, json};
use ui_kit::dear_app::imgui::{Context, Ui};

static ONE_CONTEXT_AT_A_TIME: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn headless(frames: usize, mut draw: impl FnMut(&Ui)) {
    let _serial = ONE_CONTEXT_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let mut ctx = Context::create();
    ctx.set_ini_filename(None::<std::path::PathBuf>).unwrap();
    ctx.font_atlas().try_claim_legacy_renderer().expect("legacy font atlas").build();
    ctx.io_mut().set_display_size([1600.0, 1000.0]);
    ctx.io_mut().set_delta_time(1.0 / 60.0);
    for _ in 0..frames {
        let ui = ctx.frame();
        draw(ui);
        let _ = ctx.render_legacy();
    }
}

fn document(feature: &str) -> FeatureDocument {
    let schema_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../resource/catalog_schemas");
    let source = FeatureSource {
        plugin: "Mod.esp".into(),
        author_path: "Mod_catalog.json".into(),
        layers: Vec::new(),
        layer_problems: Vec::new(),
        author_doc: None,
        author_problems: Vec::new(),
    };
    FeatureDocument::new(feature, Rc::new(Schemas::load(&schema_dir).unwrap()), source).unwrap()
}

const SMOKE: [(&str, &str, &str, Option<&str>); 7] = [
    ("Diseases", "diseases", r#"{"spell": "Mod.esp:000A01"}"#, None),
    ("FoodSpoilage", "foods", r#"{"form": "Mod.esp:000B01", "curve": [{"x": 1, "y": 60}, {"x": 50, "y": 600}]}"#, None),
    ("GoldBullion", "bullion", r#"{"form": "Mod.esp:000C01", "price": 20000}"#, None),
    ("PerkCards", "cards", r#"{"form": "Mod.esp:000D01", "special": 1, "ranks": [{"cost": 1, "name": "A", "description": "B"}]}"#, None),
    ("NpcStats", "curves", r#"{"points": [[1, 2], [50, 9]]}"#, Some("Mod.esp:000E02")),
    ("NpcStats", "npcs", r#"{"source": "Mod.esp:000E01", "health_curve": "Mod.esp:000E02"}"#, Some("Mod.esp:000E01")),
    ("WeaponModelSwaps", "skins", r#"{"form": "Mod.esp:000900", "editor_id": "mod_Bat_Skin", "models": [["a.nif", "b.nif"], ["", ""]]}"#, None),
];

#[test]
fn every_result_view_and_form_draws_without_changing_the_entry() {
    let key_set = |s: &str| [s.to_owned()].into_iter().collect();
    weapon_model_swaps::EXTENSION.set_world(Some(World {
        weapons: vec![Weapon {
            key: "Base.esm:000810".into(),
            editor_id: "BaseballBat".into(),
            name: String::new(),
            model: "Weapons/Bat/Bat.nif".into(),
            attach_points: key_set("Base.esm:000800"),
            keywords: Default::default(),
        }],
        mods: vec![Mod {
            key: "Mod.esp:000900".into(),
            editor_id: "mod_Bat_Skin".into(),
            model: String::new(),
            attach_point: "Base.esm:000800".into(),
            keywords: Vec::new(),
        }],
    }));
    let forms = FakeForms::new(["Mod.esp:000900"]);
    for (feature, section, entry, map_key) in SMOKE {
        let mut doc = document(feature);
        doc.set_entry(section, serde_json::from_str::<Value>(entry).unwrap(), map_key).unwrap();
        let row = doc.rows(section).unwrap().remove(0);
        let extension = extension_for(feature).unwrap_or_else(|| panic!("{feature} is registered"));
        let view = EntryView::new(&doc, section, &row, Some(&forms), false, "");
        let result = extension.result_view(&doc, section).unwrap_or_else(|| panic!("{feature}/{section} has a result view"));
        let mut changed = Vec::new();
        headless(3, |ui| {
            changed.push((result.draw)(ui, &view));
            extension.draw_detail(ui, &view);
            for tab in extension.inspector_tabs(&view) {
                changed.push((tab.draw)(ui, &view));
            }
            if extension.custom_form(&doc, section) {
                changed.push(extension.draw_form(ui, &view));
            }
        });
        assert!(changed.iter().all(Option::is_none), "{feature}/{section}");
    }
    assert_eq!(json!(extension_for("Reputation").is_some()), json!(true));
}

use std::path::Path;
use std::rc::Rc;

use app_catalog_editor::features::leveled_lists::EXTENSION;
use app_catalog_editor::features::{EntryView, FeatureExtension};
use app_catalog_editor::forms::FakeForms;
use app_catalog_editor::model::{FeatureDocument, FeatureSource, Layer, Schemas};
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

fn item(form: &str, conditions: Value) -> Value {
    json!({"form": form, "level": {"value": 1}, "count": {"value": 2}, "chance_none": {"value": 0}, "conditions": conditions})
}

#[test]
fn roll_panel_drops_table_and_tabs_draw_without_changing_the_list() {
    let schemas = Rc::new(Schemas::load(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../../resource/catalog_schemas")).unwrap());
    let master = json!({
        "source": "Base.esm:000800", "target": "Base.esm:000800", "scope": "always", "flags": 0x200,
        "chance_none": {"value": 10}, "max_count": {"value": 0}, "conditions": [],
        "entries": [item("Base.esm:000801", json!([])), item("Base.esm:000802", json!([])), item("Base.esm:000803", json!([]))],
    });
    let layer = Layer { plugin: "Base.esm".into(), path: Default::default(), doc: json!({"version": 1, "lists": [master.clone()]}).as_object().unwrap().clone() };
    let source = FeatureSource {
        plugin: "My.esp".into(),
        author_path: "My_LeveledLists.json".into(),
        layers: vec![layer],
        layer_problems: Vec::new(),
        author_doc: None,
        author_problems: Vec::new(),
    };
    let mut doc = FeatureDocument::new("LeveledLists", schemas, source).unwrap();
    let mut mine = master.clone();
    mine["entries"] = json!([item("Base.esm:000801", json!([])), item("Base.esm:000803", json!([{"function": 448, "op": "==", "value": 1.0, "run_on": "subject", "params": [null, null]}]))]);
    mine["entries"][0]["extra"] = json!({"health": 0.5, "owner": "Base.esm:000900", "rank": 1});
    doc.set_entry("lists", mine, None).unwrap();
    let rows = doc.rows("lists").unwrap();
    let forms = FakeForms::new(["Base.esm:000801", "Base.esm:000802", "Base.esm:000803"]);
    let mut view = EntryView::new(&doc, "lists", &rows[0], Some(&forms), false, "Base.esm");

    assert!(EXTENSION.has_situation(&doc, "lists"));
    let result = EXTENSION.result_view(&doc, "lists").unwrap();
    let mut changed = Vec::new();
    for selected in [None, Some(0), Some(1)] {
        view.item = selected;
        let tabs = EXTENSION.inspector_tabs(&view);
        assert_eq!(tabs.len(), 5);
        headless(3, |ui| {
            ui.window("panel").build(|| {
                EXTENSION.draw_situation(ui, &view);
                changed.push((result.draw)(ui, &view));
                for tab in &tabs {
                    changed.push((tab.draw)(ui, &view));
                }
            });
        });
    }
    assert!(changed.iter().all(Option::is_none));

    EXTENSION.roll(&view);
    let state = EXTENSION.situation.lock().unwrap();
    let (_, counts) = state.histogram.as_ref().expect("a histogram after rolling");
    assert_eq!(counts.values().sum::<i64>(), 1000);
    assert!(state.roll_error.is_none());
}

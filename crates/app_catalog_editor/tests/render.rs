use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Mutex;

use app_catalog_editor::asset_browser::AssetBrowser;
use app_catalog_editor::assets::AssetSource;
use app_catalog_editor::forms::FakeForms;
use app_catalog_editor::picker::{LoadedPlugins, Picker};
use app_catalog_editor::render::{Drawn, Kind, RenderContext, RenderState, draw_value, widget};
use app_catalog_editor::schema::{load_envelope, load_schemas};
use app_catalog_editor::schema_form::{Ctx, child, default_value, field_kind, map_value_node, simplify, walk_fields};
use serde_json::{Value, json};
use ui_kit::dear_app::imgui::{Context, Ui};

static ONE_CONTEXT_AT_A_TIME: Mutex<()> = Mutex::new(());

struct World {
    schemas: BTreeMap<String, Value>,
    envelope: Value,
}

fn world() -> World {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../resource/catalog_schemas");
    World { schemas: load_schemas(&dir).unwrap(), envelope: load_envelope(&dir).unwrap() }
}

fn test_schema() -> Value {
    json!({
        "$id": "https://modbox21.local/catalog_schemas/Test.schema.json",
        "$defs": {"optionalForm": {"oneOf": [{"$ref": "envelope.schema.json#/$defs/formKey"}, {"type": "null"}]}},
    })
}

fn form() -> Value {
    json!({"$ref": "envelope.schema.json#/$defs/formKey"})
}

struct Harness {
    picker: Picker,
    state: RenderState,
    forms: FakeForms,
    assets: Option<AssetBrowser>,
}

impl Harness {
    fn new() -> Self {
        let mut picker = Picker::new();
        picker.set_plugins(LoadedPlugins { own: "Mod.esp".into(), masters: vec!["Base.esm".into()], loaded: vec!["Mod.esp".into(), "Base.esm".into()] });
        Self { picker, state: RenderState::default(), forms: FakeForms::new(["Mod.esp:000900"]), assets: None }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw(&mut self, w: &World, schema: &Value, label: &str, node: &Value, value: &Value, path: &str, frames: usize) -> Drawn {
        let _serial = ONE_CONTEXT_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
        let mut context = Context::create();
        context.set_ini_filename(None::<std::path::PathBuf>).unwrap();
        context.font_atlas().try_claim_legacy_renderer().expect("legacy font atlas").build();
        context.io_mut().set_display_size([1600.0, 1000.0]);
        context.io_mut().set_delta_time(1.0 / 60.0);
        let no_keys = |_: &str| Vec::<String>::new();
        let mut result = None;
        for _ in 0..frames {
            let ui: &Ui = context.frame();
            let mut ctx = RenderContext {
                cx: Ctx { schema, envelope: &w.envelope },
                forms: Some(&self.forms),
                picker: &mut self.picker,
                assets: self.assets.as_mut(),
                section_keys: &no_keys,
                read_only: false,
                state: &mut self.state,
            };
            ui.window("test").build(|| result = draw_value(ui, label, node, value, &mut ctx, path));
            let _ = context.render_legacy();
        }
        result
    }
}

#[test]
fn every_section_and_setting_of_every_schema_draws_unchanged() {
    let w = world();
    let mut harness = Harness::new();
    for (feature, schema) in &w.schemas {
        let cx = Ctx { schema, envelope: &w.envelope };
        for (name, node) in schema["properties"].as_object().unwrap().iter().filter(|(name, _)| *name != "version") {
            let n = simplify(cx, node);
            let kind = field_kind(cx, node);
            let mut value = default_value(cx, node, &[]);
            if matches!(kind.as_str(), "object_list" | "list" | "tuple_list") {
                let keys: Vec<String> = n["x-key"].as_array().into_iter().flatten().filter_map(|k| k.as_str().map(str::to_owned)).collect();
                value = json!([default_value(cx, &child(cx, &n, &n["items"]), &keys)]);
            }
            if kind == "map" {
                value = json!({"Example": default_value(cx, &map_value_node(cx, &n), &[])});
            }
            assert_eq!(harness.draw(&w, schema, name, node, &value, name, 2), None, "{feature}:{name} ({kind})");
        }
    }
}

#[test]
fn asset_value_round_trips_through_the_landing_slot() {
    let w = world();
    let schema = test_schema();
    let dir = tempfile::tempdir().unwrap();
    let mut harness = Harness::new();
    harness.assets = Some(AssetBrowser::new(AssetSource::new([dir.path().to_path_buf()])));
    let node = json!({"type": "string", "x-asset": {"kind": "nif", "root": "Meshes", "strip_root": true}});
    harness.assets.as_mut().unwrap().request("mesh", app_catalog_editor::asset_browser::BrowseConfig::from_json(&node["x-asset"]), "");
    harness.assets.as_mut().unwrap().finish("Meshes\\Weapons\\Gun.nif");
    assert_eq!(harness.draw(&w, &schema, "Mesh", &node, &json!(""), "mesh", 1), Some(json!("Weapons\\Gun.nif")));
    let keep = json!({"type": "string", "x-asset": {"kind": "swf", "root": "Interface", "strip_root": false}});
    harness.assets.as_mut().unwrap().request("s", app_catalog_editor::asset_browser::BrowseConfig::from_json(&keep["x-asset"]), "");
    harness.assets.as_mut().unwrap().finish("interface/Menu.swf");
    assert_eq!(harness.draw(&w, &schema, "S", &keep, &json!(""), "s", 1), Some(json!("interface\\Menu.swf")));
}

#[test]
fn picked_forms_land_in_fields_lists_and_maps() {
    let w = world();
    let schema = test_schema();
    let mut harness = Harness::new();
    let field = json!({"allOf": [form()], "x-form-type": ["SPEL"]});
    harness.picker.request("f", &["SPEL"], "");
    harness.picker.pick("Mod.esp:000900");
    assert_eq!(harness.draw(&w, &schema, "Spell", &field, &json!(""), "f", 1), Some(json!("Mod.esp:000900")));
    let list = json!({"type": "array", "items": form(), "x-form-type": ["SPEL"]});
    harness.picker.request("l+", &["SPEL"], "");
    harness.picker.pick("Mod.esp:000900");
    assert_eq!(harness.draw(&w, &schema, "Spells", &list, &json!(["A.esm:000001"]), "l", 1), Some(json!(["A.esm:000001", "Mod.esp:000900"])));
    let map = json!({"type": "object", "propertyNames": form(), "additionalProperties": {"type": "integer"}});
    harness.picker.request("m+", &["SPEL"], "");
    harness.picker.pick("Mod.esp:000900");
    assert_eq!(harness.draw(&w, &schema, "Ranks", &map, &json!({}), "m", 1), Some(json!({"Mod.esp:000900": 0})));
}

#[test]
fn every_classified_kind_has_a_draw_path() {
    let w = world();
    for (feature, schema) in &w.schemas {
        let cx = Ctx { schema, envelope: &w.envelope };
        for (name, node) in schema["properties"].as_object().unwrap() {
            for (path, _, kind) in walk_fields(cx, node, name) {
                let drawn = Kind::of(&kind);
                assert!(drawn != Kind::Tree || kind == "tree", "{feature}:{path} -> {kind}");
                if let Kind::Widget(name) = drawn {
                    assert!(widget(&name).is_some(), "{feature}:{path} -> widget {name}");
                }
            }
        }
    }
}

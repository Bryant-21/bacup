// Renders a LeveledLists entry and a Pets entry offscreen: `cargo run -p app_catalog_editor --example render_form -- --out <png>`.
use std::path::{Path, PathBuf};

use app_catalog_editor::forms::FormSource;
use app_catalog_editor::picker::Picker;
use app_catalog_editor::render::{RenderContext, RenderState, draw_value};
use app_catalog_editor::schema::{load_envelope, load_schemas};
use app_catalog_editor::schema_form::{Ctx, child, simplify};
use app_catalog_editor::widgets::conditions::new_condition;
use app_catalog_editor::widgets::templates::{build, by_template_id, set_form};
use serde_json::json;
use ui_kit::dear_app::imgui::{Condition, Context};
use ui_kit::{fonts, screenshot, theme};

struct Names;

impl FormSource for Names {
    fn search(&self, _: &str, _: &[&str], _: usize) -> Vec<(String, String)> {
        Vec::new()
    }
    fn describe(&self, key: &str) -> Option<String> {
        let name = match key {
            "MyMod.esp:000800" => "B21_LL_Junk [LVLI]",
            "Fallout4.esm:00000F" => "Caps001 [MISC]",
            "Fallout4.esm:0001F669" => "Stimpak [ALCH]",
            "MyMod.esp:000900" => "B21_Dogmeat_Pet [NPC_]",
            "MyMod.esp:000901" => "B21_Doghouse [FURN]",
            "MyMod.esp:000810" => "Scrounger [PERK]",
            _ => return None,
        };
        Some(format!("{name} {key}"))
    }
    fn resolves(&self, key: &str) -> bool {
        self.describe(key).is_some()
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let mut scale = 1.0f32;
    let mut out = PathBuf::from("render_form.png");
    while let Some(flag) = args.next() {
        match flag.as_str() {
            "--scale" => scale = args.next().expect("--scale needs a value").parse().expect("--scale <f32>"),
            "--out" => out = PathBuf::from(args.next().expect("--out needs a value")),
            other => panic!("unknown argument {other}"),
        }
    }
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../resource/catalog_schemas");
    let (schemas, envelope) = (load_schemas(&dir)?, load_envelope(&dir)?);
    let (leveled, pets) = (&schemas["LeveledLists"], &schemas["Pets"]);
    let lists_cx = Ctx { schema: leveled, envelope: &envelope };
    let pets_cx = Ctx { schema: pets, envelope: &envelope };
    let lists_node = simplify(lists_cx, &leveled["properties"]["lists"]);
    let list_entry = child(lists_cx, &lists_node, &lists_node["items"]);
    let pet_node = simplify(pets_cx, &pets["properties"]["pets"]);
    let pet_entry = child(pets_cx, &pet_node, &pet_node["items"]);
    let settings_node = pets["properties"]["settings"].clone();

    let mut perk = build(by_template_id("perk").unwrap(), None);
    set_form(&mut perk, "MyMod.esp:000810");
    let mut list = json!({
        "target": "MyMod.esp:000800", "editor_id": "B21_LL_Junk", "signature": "LVLI", "scope": "seventysix", "flags": 513,
        "chance_none": {"kind": "literal", "value": 10}, "max_count": {"kind": "literal", "value": 0},
        "conditions": [perk, build(by_template_id("level").unwrap(), None)],
        "entries": [
            {"form": "Fallout4.esm:00000F", "level": {"kind": "literal", "value": 1}, "count": {"kind": "literal", "value": 25},
             "extra": {"owner": "Fallout4.esm:0001F669", "health": 0.75}},
            {"form": "Fallout4.esm:0001F669", "level": {"kind": "literal", "value": 5}, "count": {"kind": "literal", "value": 2}, "conditions": [new_condition(105)]},
        ],
    });
    let mut pet = json!({"actor": "MyMod.esp:000900", "home": "MyMod.esp:000901", "species": "dog"});
    let mut settings = json!({
        "bindings": {"sandbox": "MyMod.esp:000900", "world_keyword": null},
        "interactions": {"0": {"pet": "MyMod.esp:000810", "sit": null}, "1": {}},
        "xp_thresholds": [100, 250, 500],
        "progression": {"track": "dog", "levels": [1, 2]},
    });

    let (mut picker, mut state, forms) = (Picker::new(), RenderState::default(), Names);
    let no_keys = |_: &str| Vec::<String>::new();
    let mut ctx = Context::create();
    ctx.set_ini_filename(None::<PathBuf>)?;
    fonts::install(&mut ctx);
    theme::apply(ctx.style_mut(), &theme::get_theme(theme::DEFAULT_THEME_ID), &theme::ColorOverrides::new(), scale);
    ctx.style_mut().set_font_scale_main(scale);
    screenshot::render_png(&out, &mut ctx, ((1500.0 * scale) as u32, (2400.0 * scale) as u32), 12, theme::tokens().background, |ui| {
        let viewport = ui.main_viewport();
        let (origin, size) = (viewport.work_pos(), viewport.work_size());
        let half = [size[0] * 0.5, size[1]];
        macro_rules! cx {
            ($schema:expr) => {
                RenderContext {
                    cx: Ctx { schema: $schema, envelope: &envelope },
                    forms: Some(&forms),
                    picker: &mut picker,
                    assets: None,
                    section_keys: &no_keys,
                    read_only: false,
                    state: &mut state,
                }
            };
        }
        ui.window("LeveledLists entry").position(origin, Condition::Always).size(half, Condition::Always).build(|| {
            if let Some(new) = draw_value(ui, "", &list_entry, &list, &mut cx!(leveled), "lists.0") {
                list = new;
            }
        });
        ui.window("Pets entry").position([origin[0] + half[0], origin[1]], Condition::Always).size(half, Condition::Always).build(|| {
            if let Some(new) = draw_value(ui, "", &pet_entry, &pet, &mut cx!(pets), "pets.0") {
                pet = new;
            }
            ui.separator();
            if let Some(new) = draw_value(ui, "Settings", &settings_node, &settings, &mut cx!(pets), "settings") {
                settings = new;
            }
        });
    })
}

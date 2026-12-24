// Renders the workbench offscreen: `cargo run -p app_catalog_editor --example workbench -- --out <png>`.
use std::path::{Path, PathBuf};
use std::rc::Rc;

use app_catalog_editor::forms::FormSource;
use app_catalog_editor::model::{FeatureDocument, FeatureSource, Layer, Schemas};
use app_catalog_editor::picker::Picker;
use app_catalog_editor::workbench::{Env, Workbench};
use serde_json::json;
use ui_kit::dear_app::imgui::{ChildFlags, Condition, Context};
use ui_kit::{fonts, screenshot, theme};

struct Names;

impl FormSource for Names {
    fn search(&self, _: &str, _: &[&str], _: usize) -> Vec<(String, String)> {
        Vec::new()
    }
    fn describe(&self, key: &str) -> Option<String> {
        let name = match key {
            "Base.esm:000801" => "Dogmeat [NPC_]",
            "Base.esm:000802" => "Cat_Stray [NPC_]",
            "Base.esm:000803" => "Parrot [NPC_]",
            "Base.esm:000100" => "Doghouse [FURN]",
            _ => return None,
        };
        Some(format!("{name} {key}"))
    }
    fn resolves(&self, key: &str) -> bool {
        self.describe(key).is_some()
    }
}

fn pet(actor: &str, species: &str) -> serde_json::Value {
    json!({"actor": actor, "home": "Base.esm:000100", "species": species})
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let mut scale = 1.0f32;
    let mut out = PathBuf::from("workbench.png");
    while let Some(flag) = args.next() {
        match flag.as_str() {
            "--scale" => scale = args.next().expect("--scale needs a value").parse().expect("--scale <f32>"),
            "--out" => out = PathBuf::from(args.next().expect("--out needs a value")),
            other => panic!("unknown argument {other}"),
        }
    }
    let schemas = Rc::new(Schemas::load(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../../resource/catalog_schemas"))?);
    let envelope = schemas.envelope.clone();
    let base = json!({"version": 1, "pets": [pet("Base.esm:000801", "dog"), pet("Base.esm:000802", "cat"), pet("Base.esm:000803", "bird")]});
    let layers = vec![Layer { plugin: "Base.esm".into(), path: "Base_Pets.json".into(), doc: base.as_object().unwrap().clone() }];
    let source = FeatureSource { plugin: "My.esp".into(), author_path: "My_Pets.json".into(), layers, layer_problems: Vec::new(), author_doc: None, author_problems: Vec::new() };
    let mut doc = FeatureDocument::new("Pets", schemas, source)?;
    let mut wb = Workbench::new();
    let rows = doc.rows("pets")?;
    let dog = rows[0].clone();
    let mut changed = dog.entry.clone();
    changed["species"] = json!("wolf");
    wb.edit_entry(&mut doc, "pets", &dog, changed)?;
    wb.remove_row(&mut doc, "pets", &rows[1])?;
    wb.new_entry(&mut doc, "pets", "", &envelope);
    wb.select_row(&dog.key);

    let (forms, mut picker) = (Names, Picker::new());
    let mut ctx = Context::create();
    ctx.set_ini_filename(None::<PathBuf>)?;
    fonts::install(&mut ctx);
    theme::apply(ctx.style_mut(), &theme::get_theme(theme::DEFAULT_THEME_ID), &theme::ColorOverrides::new(), scale);
    ctx.style_mut().set_font_scale_main(scale);
    screenshot::render_png(&out, &mut ctx, ((1500.0 * scale) as u32, (760.0 * scale) as u32), 12, theme::tokens().background, |ui| {
        let viewport = ui.main_viewport();
        let (origin, size) = (viewport.work_pos(), viewport.work_size());
        ui.window("Tales Catalogs").position(origin, Condition::Always).size(size, Condition::Always).build(|| {
            let mut env = Env { forms: Some(&forms), envelope: &envelope, picker: &mut picker, assets: None };
            let height = size[1] - 90.0;
            ui.child_window("##catalog_browser").size([size[0] * 0.22, height]).child_flags(ChildFlags::BORDERS).build(ui, || wb.draw_browser(ui, &doc, "pets", Some(&forms), 0.0));
            ui.same_line();
            ui.child_window("##catalog_centre").size([size[0] * 0.46, height]).child_flags(ChildFlags::BORDERS).build(ui, || wb.draw_centre(ui, &mut doc, "pets", &mut env));
            ui.same_line();
            ui.child_window("##catalog_inspector").size([0.0, height]).child_flags(ChildFlags::BORDERS).build(ui, || wb.draw_inspector(ui, &mut doc, "pets", &mut env));
            wb.draw_status_bar(ui, &doc, "pets", Some(&forms));
        });
    })
}

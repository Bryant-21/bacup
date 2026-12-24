// Renders the whole Tales Catalogs tool over a fixture plugin offscreen: `cargo run -p app_catalog_editor --example catalog_editor -- --out <png>`.
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use app_catalog_editor::catalog_io::catalog_path;
use app_catalog_editor::forms::FormSource;
use app_catalog_editor::{CatalogEditorTool, LoadedForms};
use serde_json::{Value, json};
use tool_window::ToolWindow;
use ui_kit::dear_app::imgui::{Condition, Context};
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
            "Mod.esp:000900" => "B21_Hound [NPC_]",
            "Base.esm:000100" => "Doghouse [FURN]",
            _ => return None,
        };
        Some(format!("{name} {key}"))
    }
    fn resolves(&self, key: &str) -> bool {
        self.describe(key).is_some()
    }
}

fn write_plugin(path: &Path, masters: &[&str]) {
    let sub = |tag: &[u8], data: &[u8]| [tag, &(data.len() as u16).to_le_bytes(), data].concat();
    let mut payload = sub(b"HEDR", &[1.0f32.to_le_bytes().as_slice(), &0u32.to_le_bytes(), &0x800u32.to_le_bytes()].concat());
    for master in masters {
        payload.extend(sub(b"MAST", &[master.as_bytes(), &[0]].concat()));
        payload.extend(sub(b"DATA", &[0; 8]));
    }
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let header = [&(payload.len() as u32).to_le_bytes()[..], &[0; 12], &131u16.to_le_bytes(), &0u16.to_le_bytes()].concat();
    std::fs::write(path, [b"TES4".as_slice(), &header, &payload].concat()).unwrap();
}

fn pet(actor: &str, species: &str) -> Value {
    json!({"actor": actor, "home": "Base.esm:000100", "species": species})
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let mut scale = 1.0f32;
    let mut out = PathBuf::from("catalog-editor-open.png");
    while let Some(flag) = args.next() {
        match flag.as_str() {
            "--scale" => scale = args.next().expect("--scale needs a value").parse().expect("--scale <f32>"),
            "--out" => out = PathBuf::from(args.next().expect("--out needs a value")),
            other => panic!("unknown argument {other}"),
        }
    }
    let root = tempfile::tempdir()?;
    let data = root.path().join("data");
    write_plugin(&data.join("Base.esm"), &[]);
    let base = json!({"version": 1, "pets": [pet("Base.esm:000801", "dog"), pet("Base.esm:000802", "cat"), pet("Base.esm:000803", "bird")]});
    let catalog = data.join(catalog_path("Pets", "Base.esm"));
    std::fs::create_dir_all(catalog.parent().unwrap())?;
    std::fs::write(catalog, base.to_string())?;
    let plugin = root.path().join("mod/My.esp");
    write_plugin(&plugin, &["Base.esm", "Gone.esm"]);

    let mut tool = CatalogEditorTool::new(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../resource/catalog_schemas"));
    tool.data_dir_provider = Some(Box::new(move || Some(data.clone())));
    tool.set_forms_loader(Arc::new(|_| Ok(LoadedForms { forms: Box::new(Names), weapon_world: None })));
    tool.open_plugin(&plugin);
    let deadline = Instant::now() + Duration::from_secs(10);
    while tool.is_loading() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
        tool.poll();
    }
    tool.select_feature("Pets");
    tool.select_section("pets");
    let rows = tool.document("Pets").unwrap().rows("pets")?;
    let mut changed = rows[0].entry.clone();
    changed["species"] = json!("wolf");
    tool.edit_entry("pets", &rows[0], changed);
    tool.remove_row("pets", &rows[1]);
    tool.document_mut("Pets").unwrap().set_entry("pets", pet("Mod.esp:000900", "dog"), None)?;
    tool.select_row(&rows[0].key);
    tool.set_about_open(false);

    let mut ctx = Context::create();
    ctx.set_ini_filename(None::<PathBuf>)?;
    fonts::install(&mut ctx);
    theme::apply(ctx.style_mut(), &theme::get_theme(theme::DEFAULT_THEME_ID), &theme::ColorOverrides::new(), scale);
    ctx.style_mut().set_font_scale_main(scale);
    screenshot::render_png(&out, &mut ctx, ((1700.0 * scale) as u32, (860.0 * scale) as u32), 12, theme::tokens().background, |ui| {
        let viewport = ui.main_viewport();
        let (origin, size) = (viewport.work_pos(), viewport.work_size());
        ui.window("Tales Catalogs").position(origin, Condition::Always).size(size, Condition::Always).build(|| {
            tool.draw_content(ui);
            tool.draw_footer(ui);
        });
    })
}

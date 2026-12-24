// Renders one popup offscreen: `cargo run -p app_catalog_editor --example popups -- --popup picker|assets|json|copy --out <png>`.
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use app_catalog_editor::asset_browser::{AssetBrowser, BrowseConfig};
use app_catalog_editor::assets::{ArchiveLister, AssetSource};
use app_catalog_editor::forms::FakeForms;
use app_catalog_editor::jsonview::{CopyNotice, JsonViewer, copy_notice_text};
use app_catalog_editor::picker::{LoadedPlugins, Picker};
use serde_json::json;
use ui_kit::dear_app::imgui::Context;
use ui_kit::{fonts, screenshot, theme};

fn touch(path: &Path) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, b"x").unwrap();
}

fn demo_assets(dir: &Path) -> AssetSource {
    let (plugin_dir, data) = (dir.join("mod"), dir.join("Data"));
    for file in ["Meshes/Weapons/Gun.nif", "Meshes/Weapons/Rifle/Long.nif", "Meshes/Armor/Vest.nif", "Meshes/Armor/Helmet.nif"] {
        touch(&data.join(file));
    }
    touch(&plugin_dir.join("Meshes/MyMod/Crate.nif"));
    fs::write(data.join("Fallout4 - Meshes.ba2"), b"BTDX").unwrap();
    let lister: Arc<ArchiveLister> = Arc::new(|_| {
        Some(["meshes/Creatures/Mole/Mole.nif", "meshes/Creatures/Deathclaw/Claw.nif"].map(String::from).to_vec())
    });
    AssetSource::with_lister([plugin_dir, data], lister)
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let mut scale = 1.0f32;
    let (mut out, mut popup) = (PathBuf::from("popup.png"), String::from("picker"));
    while let Some(flag) = args.next() {
        match flag.as_str() {
            "--scale" => scale = args.next().expect("--scale needs a value").parse().expect("--scale <f32>"),
            "--out" => out = PathBuf::from(args.next().expect("--out needs a value")),
            "--popup" => popup = args.next().expect("--popup needs a value"),
            other => panic!("unknown argument {other}"),
        }
    }
    let dir = std::env::temp_dir().join(format!("popups_example_{}", std::process::id()));
    let forms = FakeForms::new([
        "Base.esm:000800", "Base.esm:000801", "Mod.esp:000900", "Fallout4.esm:000001", "Fallout4.esm:000002", "Other.esp:000A00",
    ]);
    let mut picker = Picker::new();
    picker.set_plugins(LoadedPlugins {
        own: "Mod.esp".into(),
        masters: vec!["Base.esm".into()],
        loaded: vec!["Mod.esp".into(), "Base.esm".into(), "Fallout4.esm".into(), "Other.esp".into()],
    });
    picker.open(&["PERK", "SPEL"], Box::new(|_| {}), "Base.esm:000801", None);
    picker.set_plugin_enabled("Other.esp", false);
    let mut browser = AssetBrowser::new(demo_assets(&dir));
    browser.request("s", BrowseConfig { kind: "nif".into(), root: "Meshes".into(), strip_root: true }, "Armor\\Vest.nif");
    browser.source.wait(Duration::from_secs(30));
    browser.set_filter("Meshes", "");
    let mut viewer = JsonViewer::default();
    viewer.show("Perk entry", &json!({"key": "Mod.esp:000810", "name": "Scrounger", "ranks": [1, 2, 3]}));
    let mut notice = CopyNotice::new(copy_notice_text("Base.esm", "entry", " (4 conditions)"));

    let mut ctx = Context::create();
    ctx.set_ini_filename(None::<PathBuf>)?;
    fonts::install(&mut ctx);
    theme::apply(ctx.style_mut(), &theme::get_theme(theme::DEFAULT_THEME_ID), &theme::ColorOverrides::new(), scale);
    ctx.style_mut().set_font_scale_main(scale);
    let result = screenshot::render_png(&out, &mut ctx, ((1100.0 * scale) as u32, (700.0 * scale) as u32), 12, theme::tokens().background, |ui| match popup.as_str() {
        "picker" => picker.draw(ui, Some(&forms)),
        "assets" => browser.draw(ui),
        "json" => viewer.draw(ui),
        _ => drop(notice.draw(ui)),
    });
    let _ = fs::remove_dir_all(&dir);
    result
}

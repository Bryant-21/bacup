use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use app_catalog_editor::asset_browser::{AssetBrowser, BrowseConfig};
use app_catalog_editor::assets::{ArchiveLister, AssetSource};
use serde_json::json;
use ui_kit::dear_app::imgui::{Context, Ui};

fn touch(path: &Path) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, b"x").unwrap();
}

fn roots(dir: &Path) -> AssetSource {
    let (plugin_dir, data) = (dir.join("mod"), dir.join("Data"));
    touch(&plugin_dir.join("Meshes/Weapons/Gun.nif"));
    touch(&data.join("Meshes/weapons/gun.nif"));
    touch(&data.join("Meshes/Armor/Vest.nif"));
    touch(&data.join("Textures/a/tex.dds"));
    fs::write(data.join("Fallout4 - Meshes.ba2"), b"BTDX").unwrap();
    let lister: Arc<ArchiveLister> = Arc::new(|path: &Path| {
        (path.file_name().unwrap() == "Fallout4 - Meshes.ba2")
            .then(|| ["meshes/Creatures/Mole.nif", "Meshes/Armor/vest.nif"].map(String::from).to_vec())
    });
    AssetSource::with_lister([plugin_dir, data], lister)
}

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

#[test]
fn browser_request_take_and_headless_draw() {
    let dir = tempfile::tempdir().unwrap();
    let mut browser = AssetBrowser::new(roots(dir.path()));
    browser.request(
        "slot",
        BrowseConfig::from_json(&json!({"kind": "nif", "root": "Meshes", "strip_root": true})),
        "Weapons\\Gun.nif",
    );
    assert_eq!(browser.typed(), "Meshes\\Weapons\\Gun.nif");
    assert!(browser.source.wait(Duration::from_secs(30)));
    headless(4, |ui| {
        ui.window("t").build(|| browser.draw(ui));
    });
    browser.refresh();
    assert_eq!(browser.shown()[0].path.to_lowercase(), "meshes\\armor\\vest.nif");
    browser.finish("Meshes\\x.nif");
    assert_eq!(browser.take("slot").as_deref(), Some("Meshes\\x.nif"));
    assert_eq!(browser.take("slot"), None);
}

#[test]
fn folder_filter_narrows_the_shown_files() {
    let dir = tempfile::tempdir().unwrap();
    let mut browser = AssetBrowser::new(roots(dir.path()));
    browser.request("s", BrowseConfig { kind: "nif".into(), root: "Meshes".into(), strip_root: false }, "");
    assert!(browser.source.wait(Duration::from_secs(30)));
    browser.refresh();
    assert_eq!(browser.shown().len(), 3);
    browser.set_filter("Meshes\\Armor", "");
    browser.refresh();
    assert_eq!(browser.shown().len(), 1);
    browser.set_filter("Meshes", "mole");
    browser.refresh();
    assert_eq!(browser.shown()[0].source, "Fallout4 - Meshes.ba2");
}

//! The Fusion tools and standalone B21 mods every deployment can install beside the conversion.

use bacup_driver::model::split_mods::{self, SPLIT_MODS};
use bacup_driver::real_driver::companions::{VERTIBIRD_TRAVEL_MOD, companion_source};
use dear_app::imgui::{TableOptions, TableSizingPolicy, Ui};
use ui_kit::widgets::{scaled, toggle};

use super::conversion_settings::{ColumnInputs, save, tooltip};
use super::panel_settings::{Key, PanelSettings};
use crate::app::Cx;

const FUSION_TOOLS_TIP: &str = "Optional developer suite: catalogs, spawning, quest control, Engine Lab and a performance \
    HUD (F10 / Home). An existing FusionTools.toml is kept.";
const FUSION_HUD_TIP: &str = "Fusion HUD: the native HUD. The companions draw their menus and notices \
    through it (Legends' skills, Northern Fables' magic, Tales' currency), so those stay hidden without it.";
const FUSION_MAP_TIP: &str = "Fusion Map: full-screen, live, mini and interior maps for every worldspace.";
const VERTIBIRD_TRAVEL_TIP: &str = "Vertibird Travel: fly between the Commonwealth and every converted world, on by default.";
const FUSION_SHADERS_TIP: &str = "Fallout 4 Fusion Shaders. Always installed when Native Materials is \
    enabled, which needs it to render, and then with BGSM v22+ materials turned on. An existing F4FS.toml is kept, with \
    Optimized Shadows, Advanced Lighting, dynamic cubemaps, the distant terrain depth fix, the longer exterior view distance and, with Hybrid instanced LOD, the instanced object \
    LOD fix and per-object LOD textures turned on.";

const EXCLUDABLE_FUSION_MODS: [&str; 2] = ["fusion-hud-fo4", "fusion-map-fo4"];

/// The switches start off, except Vertibird Travel's.
pub fn default_excluded_mods() -> Vec<String> {
    EXCLUDABLE_FUSION_MODS.into_iter().chain(SPLIT_MODS.iter().map(|module| module.name)).map(str::to_owned).collect()
}

/// A cell's switch, greyed and held on when `forced`; returns the new value when the user flipped it.
fn cell(ui: &Ui, label: &str, id: &str, on: bool, forced: bool, tip: &str) -> Option<bool> {
    ui.table_next_column();
    let mut shown = on || forced;
    let _forced = ui.begin_disabled_with_cond(forced);
    let changed = toggle(ui, &format!("{label}##companion_{id}"), &mut shown);
    tooltip(ui, tip);
    (changed && !forced).then_some(shown)
}

pub fn draw(ui: &Ui, cx: &mut Cx, settings: &mut PanelSettings, inputs: &ColumnInputs) {
    let _running = ui.begin_disabled_with_cond(inputs.run_active);
    if ui.button("Turn all off##companion_mods") {
        settings.install_devtools = false;
        settings.install_f4fs = false;
        settings.excluded_mods = default_excluded_mods();
        settings.excluded_mods.push(VERTIBIRD_TRAVEL_MOD.to_owned());
        for key in [Key::InstallDevtools, Key::InstallF4fs, Key::ExcludedMods] {
            save(cx, settings, key);
        }
    }
    let width = ui.content_region_avail()[0];
    let columns = if width >= scaled(ui, 720.0) { 3 } else if width >= scaled(ui, 440.0) { 2 } else { 1 };
    let Some(_table) = ui.begin_table_with_flags(
        "##companion_mods",
        columns,
        TableOptions::new().sizing_policy(TableSizingPolicy::StretchSame),
    ) else {
        return;
    };
    if let Some(on) = cell(ui, "Fusion Tools", "devtools", settings.install_devtools, false, FUSION_TOOLS_TIP) {
        settings.install_devtools = on;
        save(cx, settings, Key::InstallDevtools);
    }
    for (label, name, tip) in [
        ("Vertibird Travel", VERTIBIRD_TRAVEL_MOD, VERTIBIRD_TRAVEL_TIP),
        ("Fusion HUD", "fusion-hud-fo4", FUSION_HUD_TIP),
        ("Fusion Map", "fusion-map-fo4", FUSION_MAP_TIP),
    ] {
        let picked = !settings.excluded_mods.iter().any(|excluded| excluded == name);
        if let Some(on) = cell(ui, label, name, picked, false, tip) {
            settings.excluded_mods.retain(|excluded| excluded != name);
            if !on {
                settings.excluded_mods.push(name.to_owned());
            }
            save(cx, settings, Key::ExcludedMods);
        }
    }
    {
        let available = inputs.deploy.fusion_shaders_available;
        let _unreleased = ui.begin_disabled_with_cond(!available);
        let label = if available { "Fusion Shaders" } else { "Fusion Shaders (coming soon)" };
        let forced = available && settings.native_assets_effective();
        if let Some(on) = cell(ui, label, "f4fs", available && settings.install_f4fs, forced, FUSION_SHADERS_TIP) {
            settings.install_f4fs = on;
            save(cx, settings, Key::InstallF4fs);
        }
    }
    let source = companion_source(settings.pair).unwrap_or_default();
    for module in &SPLIT_MODS {
        let forced = split_mods::required(module, source);
        let picked = !settings.excluded_mods.iter().any(|name| name == module.name);
        let tip = if forced {
            format!("{} ({}). Always installed with this conversion, which builds on it.", module.description, module.name)
        } else {
            format!("{} ({}). Settings are in Configure Features.", module.description, module.name)
        };
        if let Some(on) = cell(ui, module.label, module.name, picked, forced, &tip) {
            settings.excluded_mods.retain(|name| name != module.name);
            if !on {
                settings.excluded_mods.push(module.name.to_owned());
            }
            save(cx, settings, Key::ExcludedMods);
        }
    }
}

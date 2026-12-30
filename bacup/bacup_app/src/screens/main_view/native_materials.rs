use bacup_driver::{PairId, RunMode};
use dear_app::imgui::Ui;
use ui_kit::widgets::{action_button, toggle};

use super::conversion_settings::{ColumnInputs, flag, save, tooltip};
use super::panel_settings::{Key, PanelSettings};
use crate::actions::Action;
use crate::app::Cx;

pub fn applies(pair: PairId) -> bool {
    matches!(pair, PairId::Fo76Fo4 | PairId::StarfieldFo4)
}

/// Baked Lighting and Baked World, which every Fallout 4 target offers, sit in Advanced.
pub fn baking_shown(pair: PairId) -> bool {
    pair != PairId::Fo4Starfield
}

pub fn draw(ui: &Ui, cx: &mut Cx, settings: &mut PanelSettings, inputs: &ColumnInputs) {
    if !applies(settings.pair) {
        return;
    }
    let _running = ui.begin_disabled_with_cond(inputs.run_active);
    draw_native(ui, cx, settings, inputs);
}

/// Advanced's Baking group: optional, long GPU steps players should not mistake for a required one.
pub fn draw_baking(ui: &Ui, cx: &mut Cx, settings: &mut PanelSettings, inputs: &ColumnInputs) {
    draw_lighting(ui, cx, settings, inputs);
    draw_world(ui, cx, settings, inputs);
}

/// A [`flag`] that needs Fusion Shaders: greyed out and off without it, whatever is saved.
#[allow(clippy::too_many_arguments)]
pub fn shaders_flag(
    ui: &Ui,
    cx: &mut Cx,
    settings: &mut PanelSettings,
    available: bool,
    key: Key,
    label: &str,
    tip: &str,
    field: fn(&mut PanelSettings) -> &mut bool,
) {
    if available {
        flag(ui, cx, settings, key, label, tip, field);
        return;
    }
    let _unreleased = ui.begin_disabled();
    toggle(ui, &label.replacen("##", " (needs Fusion Shaders)##", 1), &mut false);
    tooltip(ui, tip);
}

fn draw_native(ui: &Ui, cx: &mut Cx, settings: &mut PanelSettings, inputs: &ColumnInputs) {
    let found = inputs.deploy.fusion_shaders_available;
    if !found {
        flag(ui, cx, settings, Key::PbrWithoutShaders, "Convert to PBR without Fusion Shaders##native",
            "BACUP did not find Fusion Shaders (coming soon). Fallout 4 crashes on PBR materials without it: turn this \
             on only if you will have it before you play the conversion.",
            |s| &mut s.pbr_without_shaders);
    }
    let available = found || settings.pbr_without_shaders;
    shaders_flag(ui, cx, settings, available, Key::NativeAssets, "Enabled##native",
        "Keep FO76 or Starfield materials and PBR textures for Fallout 4 Fusion Shaders, which is then \
         always installed. Meshes are still converted. Starfield needs extracted JSON .mat files and \
         includes parent materials and original DDS textures.",
        |s| &mut s.native_assets);
    if !settings.is_default_pair() {
        return;
    }
    {
        let _off = ui.begin_disabled_with_cond(!settings.native_assets);
        shaders_flag(ui, cx, settings, available, Key::ReplaceFo4Materials, "Replace FO4 Materials##native",
            "Use converted FO76 meshes and matching FO76 materials and textures for shared Fallout 4 paths. \
             Relocated assets, including protected landscape meshes, keep their separate paths. Fallout 4's content needs Fusion Shaders.",
            |s| &mut s.replace_fo4_materials);
        shaders_flag(ui, cx, settings, available, Key::UpgradeFo4Materials, "Upgrade FO4 Materials (~20 GB) (WIP)##native",
            "Upgrade Fallout 4's own materials, textures and meshes to BGSM v22+ so Fusion Shaders renders them with \
             PBR lighting. Adds about 20 GB to the workspace and the packed mod, and a long step to the conversion.",
            |s| &mut s.upgrade_fo4_materials);
    }
    let enabled = available && inputs.gates.can_deploy_existing && !inputs.run_active;
    let label = if available { "Upgrade to PBR##native" } else { "Upgrade to PBR (needs Fusion Shaders)##native" };
    if action_button(ui, label, false, 0.0, 0.0, "", enabled) {
        settings.native_assets = true;
        save(cx, settings, Key::NativeAssets);
        let request = settings.build_request(RunMode::UpgradeToPbr);
        cx.actions.push(Action::StartRun(cx.project, Box::new(request), bacup_driver::ResumePhase::Prepare));
    }
    tooltip(
        ui,
        "Turns Native PBR Materials on and rebuilds the existing mod's meshes, textures and materials with \
         the options above, then packs and deploys it. Records, LOD and precombines are kept. Dense Land \
         terrain still needs a full conversion. Available once the mod has been converted.",
    );
}

fn draw_lighting(ui: &Ui, cx: &mut Cx, settings: &mut PanelSettings, inputs: &ColumnInputs) {
    flag(ui, cx, settings, Key::BakeLighting, "Baked Lighting (WIP)##lighting",
        "After each conversion, bake F4FS lighting for every interior cell into the mod's loose \
         F4SE/Plugins/F4FS/TransportBake folder. Adds a long step to the conversion.",
        |s| &mut s.bake_lighting);
    ui.set_next_item_width(-1.0);
    ui.input_text("##bake_exteriors", &mut settings.bake_exteriors).hint("Exterior worldspaces to bake (EditorIDs, comma-separated)").build();
    if ui.is_item_deactivated_after_edit() {
        save(cx, settings, Key::BakeExteriors);
    }
    tooltip(ui, "Exterior worldspaces Bake lighting also bakes, beside the interiors. A whole worldspace takes hours.");
    let enabled = inputs.gates.can_deploy_existing && !inputs.run_active;
    if action_button(ui, "Bake lighting##lighting", false, 0.0, 0.0, "", enabled) {
        settings.bake_lighting = true;
        save(cx, settings, Key::BakeLighting);
        let request = settings.build_request(RunMode::BakeLighting);
        cx.actions.push(Action::StartRun(cx.project, Box::new(request), bacup_driver::ResumePhase::Prepare));
    }
    tooltip(
        ui,
        "Turns Baked Lighting on and bakes the existing mod's interiors (and the worldspaces above) into its loose \
         F4SE/Plugins/F4FS/TransportBake folder, then updates the deployed copy. Cancel any time: the next run \
         resumes where it stopped unless the plugin was rebuilt. Available once the mod has been converted.",
    );
}

fn draw_world(ui: &Ui, cx: &mut Cx, settings: &mut PanelSettings, inputs: &ColumnInputs) {
    flag(ui, cx, settings, Key::BakeWorld, "Baked World (WIP)##world",
        "After each conversion, bake F4FS world data (sky visibility, ground fog, solid and porous voxels, refs) for \
         every exterior worldspace into the mod's loose F4SE/Plugins/F4FS/WorldBake folder. Adds a long step to the \
         conversion. Independent of Baked Lighting.",
        |s| &mut s.bake_world);
    flag(ui, cx, settings, Key::WriteLodl, "Write LODL (WIP)##lodl",
        "Fallout 76 conversions: after each conversion, write the F4FS landscape file (terrain, water bodies, river \
         flow from Fallout 76's flowmaps) into the mod's loose FO4CSLOD folder. About 4 minutes and 10 GB for \
         Appalachia. Needs Fusion Shaders with .lodl version 5.",
        |s| &mut s.write_lodl);
    let enabled = inputs.gates.can_deploy_existing && !inputs.run_active;
    if action_button(ui, "Bake world##world", false, 0.0, 0.0, "", enabled) {
        settings.bake_world = true;
        save(cx, settings, Key::BakeWorld);
        let request = settings.build_request(RunMode::BakeWorld);
        cx.actions.push(Action::StartRun(cx.project, Box::new(request), bacup_driver::ResumePhase::Prepare));
    }
    tooltip(
        ui,
        "Turns Baked World on and bakes every exterior worldspace of the existing mod into its loose \
         F4SE/Plugins/F4FS/WorldBake folder, one worldspace at a time on the GPU, then updates the deployed copy. \
         Cancel any time: worldspaces already baked since the plugin was last rebuilt are kept. Available once the \
         mod has been converted.",
    );
}

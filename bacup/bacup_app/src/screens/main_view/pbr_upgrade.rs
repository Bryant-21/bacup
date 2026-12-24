//! "Upgrade to PBR": one Fallout 4 mod's materials, textures and meshes upgraded to BGSM v22 for F4FS.

use app_texture_tools::texture_upgrader::TextureUpgraderTool;
use dear_app::imgui::Ui;
use tool_window::ToolWindow;
use ui_kit::widgets::heading;

use crate::app::Cx;

pub const NAV_ID: &str = "pbr_upgrade";
pub const NAV_TITLE: &str = "Upgrade to PBR";
pub const NAV_ICON: &str = "\u{f0d0}";

pub fn draw(ui: &Ui, cx: &Cx, tool: &mut Option<TextureUpgraderTool>) {
    let tool = tool.get_or_insert_with(|| TextureUpgraderTool::new(Some(&*cx.settings)));
    tool.fill_data_dir_if_empty(Some(&*cx.settings));
    heading(ui, NAV_TITLE, 17.0);
    ui.text_wrapped(
        "Upgrade a Fallout 4 mod to PBR materials (BGSM v22) for Fusion Shaders. Metalness, roughness and \
         colour are converted with a model fitted on Fallout 76's remakes of Fallout 4's own assets.",
    );
    ui.spacing();
    tool.draw_content(ui);
    tool.draw_footer(ui);
}

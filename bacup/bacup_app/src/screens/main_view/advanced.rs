use bacup_driver::{PairId, ResumePhase, RunMode};
use dear_app::imgui::Ui;

use super::conversion_settings::{ColumnInputs, ConversionState, cell, flag, grid, save, tooltip, upgrade};
use super::panel_settings::{DeployFormat, Key, PanelSettings};
use crate::actions::Action;
use crate::app::{ConfirmKind, Cx, Modal};
use crate::screens::setup::paths::READ_SOURCE_ARCHIVES_KEY;

const BA2_CODECS: [&str; 3] = ["Standard", "Starfield LZ4", "Asciim0v Faster Archives"];

const BA2_COMPRESSION: [(Option<u8>, &str); 4] = [
    (None, "Default (recommended)"),
    (Some(1), "Fast (level 1)"),
    (Some(6), "Balanced (level 6)"),
    (Some(9), "High (level 9)"),
];

pub const RESUME_PHASES: [(ResumePhase, &str); 21] = [
    (ResumePhase::Prepare, "Prepare Conversion (full rebuild)"),
    (ResumePhase::Records, "Translate Records (full rebuild)"),
    (ResumePhase::Terrain, "Convert Terrain (full rebuild)"),
    (ResumePhase::TerrainAssets, "Convert Terrain Assets (full rebuild)"),
    (ResumePhase::Nifs, "Convert NIFs"),
    (ResumePhase::Textures, "Convert Textures"),
    (ResumePhase::Materials, "Convert Materials"),
    (ResumePhase::Havok, "Convert Havok"),
    (ResumePhase::Drivers, "Synthesize Drivers (reruns Havok)"),
    (ResumePhase::Animations, "Convert Animations"),
    (ResumePhase::Sounds, "Copy Sounds"),
    (ResumePhase::Scaffold, "Scaffold Mod (full rebuild)"),
    (ResumePhase::Build, "Build ESP (full rebuild)"),
    (ResumePhase::Modt, "Regenerate MODT"),
    (ResumePhase::Offsets, "Rebuild Cell Offsets"),
    (ResumePhase::Precombine, "Build Precombines"),
    (ResumePhase::Previs, "Generate Previs"),
    (ResumePhase::Animtext, "Generate AnimTextData"),
    (ResumePhase::Lodgen, "Generate LOD"),
    (ResumePhase::Pack, "Pack BA2"),
    (ResumePhase::Deploy, "Deploy Mod"),
];

/// The "Partial run" modes: each reruns one part of an existing conversion, then packs and deploys.
pub const PARTIAL_RUNS: [(RunMode, &str, &str); 4] = [
    (
        RunMode::EspOnly,
        "ESP only",
        "Rebuilds the plugin from the source records, keeping terrain and navmesh from the current plugin.          Meshes, textures, sounds, LOD and scripts are kept.",
    ),
    (RunMode::ScriptsOnly, "Scripts only", "Recompiles the Papyrus scripts. The plugin and assets are kept."),
    (
        RunMode::AssetsOnly,
        "Assets only",
        "Reconverts meshes, textures and materials over the old ones. The plugin, sounds, LOD and precombines are kept.",
    ),
    (
        RunMode::UpgradeMaterialsOnly,
        "Upgrade materials only",
        "Reruns the BGSM v22+ material upgrade on the converted mod. Everything else is kept.",
    ),
];

pub fn partial_run_blocker(mode: RunMode, settings: &PanelSettings) -> Option<&'static str> {
    match mode {
        RunMode::ScriptsOnly if !matches!(settings.pair, PairId::Fo76Fo4 | PairId::StarfieldFo4) => {
            Some("Scripts only is available for Fallout 76 and Starfield conversions.")
        }
        RunMode::UpgradeMaterialsOnly if !settings.native_assets_effective() => {
            Some("Upgrade materials only needs native assets turned on.")
        }
        _ => None,
    }
}

pub fn resume_hint(phase: ResumePhase) -> &'static str {
    if phase.is_full_rebuild() {
        "No durable ESP exists at this point; recovery reruns record conversion."
    } else {
        "Resume overwrites outputs from the selected phase onward."
    }
}

/// "A", "A and B", "A, B and C".
pub fn natural_list(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [only] => only.clone(),
        [init @ .., last] => format!("{} and {last}", init.join(", ")),
    }
}

pub fn undeploy_hint(targets: &[String]) -> String {
    format!(
        "Removes {} from the install folder, plus their archive entries in Fallout4Custom.ini.",
        natural_list(targets)
    )
}

pub fn draw_archives(ui: &Ui, cx: &mut Cx, settings: &mut PanelSettings, inputs: &ColumnInputs) {
    let _running = ui.begin_disabled_with_cond(inputs.run_active);
    let shaders_available = settings.install_f4fs || settings.native_assets_effective()
        || inputs.deploy.fusion_shaders_dll.is_some();
    let lz4_available = shaders_available && settings.deploy_format == DeployFormat::Standard;

    grid(ui, "##advanced_source", || {
        ui.table_next_column();
        if ui_kit::widgets::toggle(ui, "Read the game's BA2/BSA archives##advanced_source_archives", &mut settings.source_archives) {
            cx.store.setup_set(cx.settings, settings.project, READ_SOURCE_ARCHIVES_KEY, serde_json::json!(settings.source_archives));
            if let Err(error) = cx.store.save(cx.settings) {
                eprintln!("cannot save the source archives setting: {error}");
            }
        }
        tooltip(
            ui,
            "On: the conversion reads the source game's archives in place and ignores any extracted folder.              Off: it reads the extracted folder from setup.",
        );
        ui.table_next_column();
        {
            let _packed = ui.begin_disabled_with_cond(settings.deploy_format != DeployFormat::Standard);
            flag(ui, cx, settings, Key::DeleteWhilePacking, "Delete While Packing##advanced",
                "Off by default. Deletes the converted loose files as they are packed into the BA2s, also by Deploy existing mod, so packing needs \
                 almost no extra disk space. Packing takes longer, and the mod then exists only as BA2s: repacking, \
                 resuming, partial runs and reinstalling after an uninstall need a full conversion.",
                |s| &mut s.delete_while_packing);
        }
        ui.table_next_column();
        flag(ui, cx, settings, Key::StreamArchives, "Stream textures and sounds into archives##advanced",
            "Experimental, off by default. Writes converted textures and sounds straight into the packed BA2s \
             instead of loose files first. Fallout 76 full builds with standard archives only; upgrades and \
             custom compression always use loose files.",
            |s| &mut s.stream_archives);
    });

    grid(ui, "##advanced_archives", || {
        {
            let _disabled = ui.begin_disabled_with_cond(settings.deploy_format != DeployFormat::Standard);
            let mut index = usize::from(settings.ba2_lz4) + 2 * usize::from(settings.ba2_faster_archives && !settings.ba2_lz4);
            cell(ui, "BA2 compression");
            if ui.combo_simple_string("##ba2_codec", &mut index, &BA2_CODECS) && (index != 1 || lz4_available) {
                (settings.ba2_lz4, settings.ba2_faster_archives) = (index == 1, index == 2);
                save(cx, settings, Key::Ba2Lz4);
                save(cx, settings, Key::Ba2FasterArchives);
            }
            tooltip(
                ui,
                "Standard: zlib, readable by every Fallout 4 install.\n\
                 Starfield LZ4: Starfield-format (v3) archives. Needs Fusion Shaders selected for installation or \
                 F4FS.dll detected in the selected mod folder, a sibling MO2 mod, or the game Data folder; \
                 deployment enables Fusion Framework's LZ4 archive reader.\n\
                 Asciim0v Faster Archives: Fallout 4 archives with LZ4-frame chunks, as Faster Archives repacks \
                 them. Players need Faster Archives (FasterArchives.dll) installed to load them.",
            );
        }
        if settings.ba2_faster_archives && !settings.ba2_lz4 {
            ui.text_disabled("Needs Faster Archives in game");
        } else if settings.deploy_format != DeployFormat::Standard {
            ui.text_disabled("LZ4 needs the Packed BA2 deploy format");
        } else if let Some(dll) = &inputs.deploy.fusion_shaders_dll {
            ui.text_disabled("Fusion Shaders detected");
            tooltip(ui, &dll.display().to_string());
        } else if !shaders_available {
            ui.text_disabled("LZ4 requires Fusion Shaders");
        }
        let _zlib = ui.begin_disabled_with_cond(settings.ba2_lz4 || settings.ba2_faster_archives);
        let mut index = BA2_COMPRESSION.iter().position(|(level, _)| *level == settings.ba2_compression).unwrap_or(0);
        let names: Vec<&str> = BA2_COMPRESSION.iter().map(|(_, name)| *name).collect();
        cell(ui, "Zlib compression");
        if ui.combo_simple_string("##zlib_compression", &mut index, &names) {
            settings.ba2_compression = BA2_COMPRESSION[index].0;
            save(cx, settings, Key::Ba2Compression);
        }
        tooltip(
            ui,
            "Higher levels make smaller BA2s but take longer to pack. Default preserves the format-specific \
             levels (general 6, textures 4).",
        );
    });
}

pub fn draw_recovery(ui: &Ui, cx: &mut Cx, settings: &mut PanelSettings, inputs: &ColumnInputs, state: &mut ConversionState) {
    let _running = ui.begin_disabled_with_cond(inputs.run_active);
    group(ui, "Upgrade", true);
    upgrade(ui, settings, inputs, state);

    group(ui, "Recovery", false);
    let mut phase_index =
        RESUME_PHASES.iter().position(|(phase, _)| *phase == settings.recovery_phase).unwrap_or(18);
    let phase_names: Vec<&str> = RESUME_PHASES.iter().map(|(_, name)| *name).collect();
    grid(ui, "##advanced_recovery", || {
        cell(ui, "Resume from");
        let style = ui.clone_style();
        let resume_width = ui.calc_text_size("Resume")[0] + style.frame_padding()[0] * 2.0;
        ui.set_next_item_width(ui.content_region_avail()[0] - resume_width - style.item_spacing()[0]);
        if ui.combo_simple_string("##resume_from", &mut phase_index, &phase_names) {
            settings.recovery_phase = RESUME_PHASES[phase_index].0;
            save(cx, settings, Key::RecoveryPhase);
        }
        ui.same_line();
        let can_resume = inputs.gates.can_resume(settings.is_default_pair(), settings.recovery_phase);
        if button(ui, "Resume##advanced", can_resume) {
            let phase = settings.recovery_phase;
            let request = settings.build_request(RunMode::ResumeFrom(phase));
            cx.actions.push(Action::StartRun(cx.project, Box::new(request), phase));
        }
        let _wrap = ui.push_text_wrap_pos(0.0);
        ui.text_disabled(resume_hint(settings.recovery_phase));
    });

    let (mode, _, hint) = PARTIAL_RUNS[state.partial_run.min(PARTIAL_RUNS.len() - 1)];
    let blocker = partial_run_blocker(mode, settings);
    grid(ui, "##advanced_partial", || {
        cell(ui, "Partial run");
        let style = ui.clone_style();
        let run_width = ui.calc_text_size("Run")[0] + style.frame_padding()[0] * 2.0;
        ui.set_next_item_width(ui.content_region_avail()[0] - run_width - style.item_spacing()[0]);
        let names: Vec<&str> = PARTIAL_RUNS.iter().map(|(_, name, _)| *name).collect();
        ui.combo_simple_string("##partial_run", &mut state.partial_run, &names);
        ui.same_line();
        if button(ui, "Run##partial", blocker.is_none() && inputs.gates.can_deploy_existing) {
            let request = settings.build_request(mode);
            cx.actions.push(Action::StartRun(cx.project, Box::new(request), ResumePhase::Prepare));
        }
        let _wrap = ui.push_text_wrap_pos(0.0);
        ui.text_disabled(blocker.unwrap_or(hint));
        ui.text_disabled("Needs an existing conversion; packs and deploys when it finishes.");
    });

    let can_repair = inputs.gates.can_repair_tales_features(settings.is_default_pair());
    if button(ui, "Repair Tales features##advanced", can_repair) {
        let request = settings.build_request(RunMode::RepairTalesFeatures);
        cx.actions.push(Action::StartRun(cx.project, Box::new(request), ResumePhase::Prepare));
    }
    tooltip(
        ui,
        "Re-runs only the Tales UI and feature steps (Photo Mode, Emotes, menus, catalogs) on the existing \
         mod, then packs and deploys it. Records, meshes, textures, LOD and precombines are kept; item \
         icons are not redrawn.",
    );
    ui.same_line();
    if button(ui, "Undeploy##advanced", inputs.gates.can_undeploy) {
        cx.actions.push(Action::OpenModal(Modal::Confirm(ConfirmKind::Undeploy)));
    }
    let _wrap = ui.push_text_wrap_pos(0.0);
    ui.text_disabled(undeploy_hint(&inputs.deploy.undeploy_targets));
}

pub fn draw(ui: &Ui, cx: &mut Cx, settings: &mut PanelSettings, inputs: &ColumnInputs) {
    let _running = ui.begin_disabled_with_cond(inputs.run_active);
    group(ui, "Textures", true);
    grid(ui, "##advanced_textures", || {
        ui.table_next_column();
        flag(ui, cx, settings, Key::AtlasMipFlooding, "Atlas mip flooding##advanced",
            "Flood atlas base RGB through transparent pixels in Rust before normal DDS mip generation. \
             Alpha-bearing BC1 atlases are promoted to BC3 so flooded RGB survives compression; infinite \
             dilation is the fallback.",
            |s| &mut s.atlas_mip_flooding);
        ui.table_next_column();
        flag(ui, cx, settings, Key::TextureLandscapeMipFlooding, "Landscape diffuse mip flooding##advanced",
            "Flood converted landscape *_d.dds base RGB through transparent pixels before normal DDS mip \
             generation. Alpha-bearing BC1 inputs are promoted to BC3; effects and other texture folders are \
             not changed.",
            |s| &mut s.texture_landscape_mip_flooding);
    });

    group(ui, "Precombines and previs", false);
    grid(ui, "##advanced_previs", || {
        ui.table_next_column();
        flag(ui, cx, settings, Key::BuildPrecombines, "Build precombines##advanced",
            "Build precombined meshes (Meshes/PreCombined/*_OC.NIF and the plugin geometry file) and CELL \
             precombine stamps for interior cells inside the CK-verified subset. Runs before previs; \
             unsupported cells are skipped and listed in diagnostics/precombine.",
            |s| &mut s.build_precombines);
        ui.table_next_column();
        flag(ui, cx, settings, Key::GeneratePrevis, "Generate previs##advanced",
            "Generate Umbra visibility (Vis/*.uvd) and CELL previs stamps for clusters the planner supports, \
             solved in Rust. Unsupported clusters are skipped and listed in diagnostics/previs.",
            |s| &mut s.generate_previs);
        ui.table_next_column();
        flag(ui, cx, settings, Key::PrevisGpu, "GPU previs occupancy##advanced",
            "Voxelize previs occupancy on the GPU. Output is byte-identical to the CPU path; any triangle the \
             GPU cannot prove exact falls back to the CPU, as does a machine without an NVIDIA GPU. On by \
             default.",
            |s| &mut s.previs_gpu);
        ui.table_next_column();
        flag(ui, cx, settings, Key::InteriorCdxOnly, "Interior-only precombine index##advanced",
            "Leave exterior cells out of the precombine index. Off, their rows go to '<plugin> - Exterior.cdx' \
             (about 75 MB for Appalachia), which FusionFramework loads beside the game's own index. \
             Exterior precombines still load without it.",
            |s| &mut s.interior_cdx_only);
    });

    if super::native_materials::baking_shown(settings.pair) && crate::menu::developer_options(cx.settings) {
        group(ui, "Baking (optional)", false);
        super::native_materials::draw_baking(ui, cx, settings, inputs);
    }

    group(ui, "Diagnostics", false);
    grid(ui, "##advanced_diagnostics", || {
        ui.table_next_column();
        flag(ui, cx, settings, Key::FullLogging, "Full logging##advanced",
            "Write per-conversion INFO logs, native stderr, memory/timing reports, and terrain debug output. \
             Per-record drop tracing is included only when MODBOX_TRACE_DROPS is set and can use substantial \
             disk space.",
            |s| &mut s.full_logging);
        ui.table_next_column();
        flag(ui, cx, settings, Key::ContinueOnError, "Continue on error##advanced",
            "A failing phase (for example a missing intro movie or a SWF that won't convert) is logged and \
             skipped; the conversion carries on and deploys everything else. The failures are listed when it \
             finishes.",
            |s| &mut s.continue_on_error);
    });
}

fn group(ui: &Ui, title: &str, first: bool) {
    if !first {
        ui.spacing();
        ui.separator();
    }
    ui.text(title);
}

fn button(ui: &Ui, label: &str, enabled: bool) -> bool {
    let _disabled = ui.begin_disabled_with_cond(!enabled);
    ui.button(label) && enabled
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn partial_runs_are_blocked_where_the_pipeline_cannot_run_them() {
        use crate::screens::main_view::panel_settings::LoadContext;
        let context = || LoadContext { has_playtest_root: false, recommended_workers: 4, max_workers: 7 };
        let fo76 = PanelSettings::defaults("appalachia", PairId::Fo76Fo4, context());
        let skyrim = PanelSettings::defaults("tamriel", PairId::SkyrimSeFo4, context());
        assert_eq!(partial_run_blocker(RunMode::ScriptsOnly, &fo76), None);
        assert!(partial_run_blocker(RunMode::ScriptsOnly, &skyrim).is_some());
        for mode in [RunMode::EspOnly, RunMode::AssetsOnly] {
            assert_eq!(partial_run_blocker(mode, &skyrim), None, "{mode:?}");
        }
        assert_eq!(
            partial_run_blocker(RunMode::UpgradeMaterialsOnly, &skyrim).is_none(),
            skyrim.native_assets_effective()
        );
    }
}

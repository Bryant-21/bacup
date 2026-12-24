use std::path::Path;

use glam::{Mat4, Vec2, Vec3, Vec4};
use parity::skip_unless_parity;
use renderer::camera::{NavInput, NavStyle, OrbitCamera};
use renderer::grid::Grid;
use renderer::lighting::{LightType, LightingSetup, ScenePreset};
use renderer::modes::{RenderMode, RenderModeManager};
use serde_json::Value;

const TOL: f32 = 1e-4;

fn read_golden(dir: &Path, rel: &str) -> Value {
    let text = std::fs::read_to_string(dir.join(rel)).unwrap_or_else(|err| panic!("{rel}: {err}"));
    serde_json::from_str(&text).unwrap_or_else(|err| panic!("{rel}: {err}"))
}

fn flat(value: &Value) -> Vec<f32> {
    match value {
        Value::Array(items) => items.iter().map(|v| v.as_f64().expect("number") as f32).collect(),
        other => vec![other.as_f64().expect("number") as f32],
    }
}

fn assert_floats(what: &str, expected: &[f32], actual: &[f32]) {
    assert_eq!(expected.len(), actual.len(), "{what}: length");
    for (i, (e, a)) in expected.iter().zip(actual).enumerate() {
        assert!((e - a).abs() <= TOL, "{what}[{i}]: expected {e}, got {a}");
    }
}

fn mat4_colmajor(value: &Value) -> Mat4 {
    let values = flat(value);
    Mat4::from_cols_array(&values.try_into().expect("16 floats"))
}

#[test]
fn camera_matrices_match_depth_remapped_baseline() {
    let dir = skip_unless_parity!();
    let cases = read_golden(&dir, "u2/cpu/camera_orbit_matrices/camera.json");
    // GL clip z in -1..1 to wgpu 0..1: z' = 0.5 z + 0.5 w (2.5).
    let gl_to_wgpu = Mat4::from_cols(Vec4::X, Vec4::Y, Vec4::new(0.0, 0.0, 0.5, 0.0), Vec4::new(0.0, 0.0, 0.5, 1.0));
    let mut checked = 0;
    for case in cases.as_array().expect("array") {
        let Some(params) = case.get("params") else {
            continue;
        };
        let mut camera = OrbitCamera::default();
        camera.azimuth = flat(&params["azimuth"])[0];
        camera.elevation = flat(&params["elevation"])[0];
        camera.distance = flat(&params["distance"])[0];
        camera.target = Vec3::from_slice(&flat(&params["target"]));
        camera.fov = flat(&params["fov"])[0];
        camera.near = flat(&params["near"])[0];
        camera.far = flat(&params["far"])[0];
        let aspect = if case["aspect"] == "16x9" { 16.0 / 9.0 } else { 1.0 };
        let name = case["name"].as_str().expect("name");

        assert_floats(&format!("{name} eye"), &flat(&case["eye"]), &camera.eye_position().to_array());
        assert_floats(
            &format!("{name} view"),
            &flat(&case["view_colmajor"]),
            &camera.view_matrix().to_cols_array(),
        );
        let expected_proj = gl_to_wgpu * mat4_colmajor(&case["proj_colmajor"]);
        assert_floats(
            &format!("{name} proj"),
            &expected_proj.to_cols_array(),
            &camera.projection_matrix(aspect).to_cols_array(),
        );
        checked += 1;
    }
    assert_eq!(checked, 8, "four camera cases times two aspects");
}

#[test]
fn lighting_presets_match_baseline_uniforms() {
    let dir = skip_unless_parity!();
    let golden = read_golden(&dir, "u2/cpu/lighting_presets_uniforms/lighting.json");
    let mut checked = 0;
    for (preset_name, light_types) in golden.as_object().expect("object") {
        let preset = ScenePreset::from_name(preset_name).expect("preset");
        for (type_name, entry) in light_types.as_object().expect("object") {
            let light_type = LightType::from_name(type_name).expect("light type");
            let mut setup = LightingSetup::default();
            setup.set_preset(preset);
            setup.set_light_type(light_type);
            let case = format!("{preset_name}/{type_name}");

            assert_floats(&format!("{case} key_dir"), &flat(&entry["key_dir"]), &setup.key_dir().to_array());
            assert_floats(&format!("{case} fill_dir"), &flat(&entry["fill_dir"]), &setup.fill_dir().to_array());
            assert_floats(&format!("{case} key_color"), &flat(&entry["key_color"]), &setup.key_color().to_array());
            assert_floats(&format!("{case} fill_color"), &flat(&entry["fill_color"]), &setup.fill_color().to_array());
            assert_floats(
                &format!("{case} ambient_color"),
                &flat(&entry["ambient_color"]),
                &setup.ambient_color().to_array(),
            );
            assert_floats(&format!("{case} key_intensity"), &flat(&entry["key_intensity"]), &[setup.key_intensity]);

            let uniforms = setup.uniforms();
            for (name, value) in entry["uniforms"].as_object().expect("uniforms") {
                let actual = match name.as_str() {
                    "ambientCol" => uniforms.ambient_col.to_array().to_vec(),
                    "lightCol0" => uniforms.light_col0.to_array().to_vec(),
                    "lightCol1" => uniforms.light_col1.to_array().to_vec(),
                    "lightDir0" => uniforms.light_dir0.to_array().to_vec(),
                    "lightDir1" => uniforms.light_dir1.to_array().to_vec(),
                    "mirrorLightEnabled" => vec![uniforms.mirror_light_enabled],
                    "numPointLights" => vec![uniforms.num_point_lights as f32],
                    other => panic!("{case}: golden uniform {other} has no Rust field"),
                };
                assert_floats(&format!("{case} {name}"), &flat(value), &actual);
            }
            checked += 1;
        }
    }
    assert_eq!(checked, ScenePreset::ALL.len() * LightType::ALL.len());
}

#[test]
fn frame_on_bounds_expands_far_plane_for_large_bounds() {
    let mut camera = OrbitCamera::default();
    camera.frame_on_bounds(Vec3::ZERO, 5203.5);
    assert_eq!(camera.distance, 13008.75);
    assert!(camera.far > camera.distance + 5203.5);
}

#[test]
fn zoom_out_keeps_far_plane_ahead_of_framed_scene() {
    let mut camera = OrbitCamera::default();
    camera.frame_on_bounds(Vec3::ZERO, 5203.5);
    for _ in 0..5 {
        camera.zoom(-1.0);
    }
    assert!(camera.distance > 20814.0);
    assert!(camera.far > camera.distance + 5203.5);
}

#[test]
fn three_ds_max_alt_middle_drag_orbits_and_middle_drag_pans() {
    let mut camera = OrbitCamera::default();
    camera.nav_style = NavStyle::ThreeDsMax;
    let azimuth = camera.azimuth;
    camera.handle_input(NavInput { mouse_delta: Vec2::new(10.0, 0.0), mmb: true, alt: true, ..NavInput::default() });
    assert!((camera.azimuth - (azimuth - 3.0)).abs() < TOL);
    let target = camera.target;
    camera.handle_input(NavInput { mouse_delta: Vec2::new(10.0, 0.0), mmb: true, ..NavInput::default() });
    assert!(camera.target != target);
}

#[test]
fn blender_style_shift_middle_drag_pans_not_orbits() {
    let mut camera = OrbitCamera::default();
    let azimuth = camera.azimuth;
    camera.nav_style = NavStyle::Blender;
    camera.handle_input(NavInput { mouse_delta: Vec2::new(10.0, 0.0), mmb: true, shift: true, ..NavInput::default() });
    assert_eq!(camera.azimuth, azimuth);
}

#[test]
fn render_mode_toggles_are_independent() {
    let mut manager = RenderModeManager::default();
    manager.toggle_mode(RenderMode::Wireframe);
    assert!(manager.is_enabled(RenderMode::Textured));
    assert!(manager.is_enabled(RenderMode::Wireframe));
    manager.toggle_mode(RenderMode::Textured);
    assert!(!manager.is_enabled(RenderMode::Textured));
    assert!(manager.is_enabled(RenderMode::Wireframe));
}

#[test]
fn uv_checker_wins_over_textured_base() {
    let mut manager = RenderModeManager::default();
    manager.toggle_mode(RenderMode::UvChecker);
    assert!(manager.is_enabled(RenderMode::Textured));
    assert!(manager.is_enabled(RenderMode::UvChecker));
    assert!(!manager.should_draw_textured_base());
}

#[test]
fn disabling_the_current_mode_falls_back_to_the_first_enabled_one() {
    let mut manager = RenderModeManager::default();
    manager.toggle_mode(RenderMode::Wireframe);
    manager.set_enabled(RenderMode::Wireframe, false);
    assert_eq!(manager.mode(), RenderMode::Textured);
    manager.set_enabled(RenderMode::Textured, false);
    assert_eq!(manager.label(), "None");
    assert_eq!(manager.mode(), RenderMode::Textured);
}

#[test]
fn grid_lines_skip_the_axes_and_span_the_size() {
    let grid = Grid::new(200.0, 4.0);
    // 100 grid values (the centre value is the axis), two segments each, two vertices per segment.
    assert_eq!(grid.lines.len(), 400);
    assert!(grid.lines.iter().all(|p| p[0].abs() <= 200.0 && p[1].abs() <= 200.0 && p[2] == 0.0));
    assert_eq!(grid.x_axis, [[-200.0, 0.0, 0.0], [200.0, 0.0, 0.0]]);
    assert_eq!(grid.y_axis, [[0.0, -200.0, 0.0], [0.0, 200.0, 0.0]]);
}

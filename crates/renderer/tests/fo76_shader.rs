//! The FO76 material program: it validates through naga, and a lit sphere responds to each BGSM v22 map
//! the way the game's model says it should.

mod common;

use std::sync::Arc;

use glam::Vec3;
use renderer::material::{MODEL_METALLIC_ROUGHNESS, Material};
use renderer::scene::{Mesh, MeshArrays, SceneNode};
use renderer::shader::{load_include_map, resolve_includes};
use renderer::texture::{DecodedTexture, Texture2d, upload_decoded};
use renderer::{GameId, Gpu, LightingSetup, OrbitCamera, SceneRenderer, read_rgba, update_world_transforms};
use wgpu::naga;

const SIZE: u32 = 128;

#[test]
fn fo76_fragment_validates_through_naga() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("shaders");
    let files = load_include_map(&dir).unwrap();
    let frag = std::fs::read_to_string(dir.join("compose/fo76_default.frag")).unwrap();
    let source = resolve_includes(&frag, &files).unwrap();
    let module = naga::front::glsl::Frontend::default()
        .parse(&naga::front::glsl::Options::from(naga::ShaderStage::Fragment), &source)
        .unwrap_or_else(|err| panic!("{}", err.emit_to_string(&source)));
    naga::valid::Validator::new(naga::valid::ValidationFlags::all(), naga::valid::Capabilities::all())
        .validate(&module)
        .unwrap();
}

fn solid(gpu: &Gpu, rgba: [u8; 4]) -> Arc<Texture2d> {
    upload_decoded(gpu, &DecodedTexture { width: 1, height: 1, rgba: rgba.to_vec() }, false)
}

fn sphere() -> MeshArrays {
    let (rings, segments) = (32u32, 48u32);
    let mut arrays = MeshArrays { positions: Vec::new(), normals: Vec::new(), uvs: Vec::new(), indices: Vec::new() };
    for r in 0..=rings {
        let theta = std::f32::consts::PI * r as f32 / rings as f32;
        for s in 0..=segments {
            let phi = std::f32::consts::TAU * s as f32 / segments as f32;
            let n = [theta.sin() * phi.cos(), theta.sin() * phi.sin(), theta.cos()];
            arrays.positions.push(n);
            arrays.normals.push(n);
            arrays.uvs.push([s as f32 / segments as f32, r as f32 / rings as f32]);
        }
    }
    let row = segments + 1;
    for r in 0..rings {
        for s in 0..segments {
            let (a, b) = (r * row + s, (r + 1) * row + s);
            arrays.indices.extend_from_slice(&[a, b, a + 1, a + 1, b, b + 1]);
        }
    }
    arrays
}

/// A metal-rough material with `_d`, and `_r` / `_l` when given.
fn material(gpu: &Gpu, albedo: [u8; 4], reflectance: Option<[u8; 4]>, lighting: Option<[u8; 4]>) -> Material {
    let mut mat = Material { material_model: MODEL_METALLIC_ROUGHNESS.to_string(), double_sided: true, ..Material::default() };
    mat.textures.insert("diffuse".into(), solid(gpu, albedo));
    if let Some(r) = reflectance {
        mat.textures.insert("reflectivity".into(), solid(gpu, r));
    }
    if let Some(l) = lighting {
        mat.textures.insert("lighting".into(), solid(gpu, l));
    }
    mat
}

/// The sphere rendered head-on; returns the mean RGB of a central patch, in display values.
fn render(gpu: &Gpu, mat: Material) -> Vec3 {
    let mut node = SceneNode::new("sphere", Some(0), "fo76_shader");
    node.meshes.push(Mesh::from_arrays(gpu, sphere(), mat).unwrap());
    update_world_transforms(&mut node, glam::Mat4::IDENTITY);
    let mut camera = OrbitCamera::default();
    camera.frame_on_bounds(Vec3::ZERO, 1.0);
    let mut renderer = SceneRenderer::new(gpu);
    // The synthetic sphere has no colour stream, and a missing one reads as black.
    renderer.toggles.vertex_colors = false;
    renderer.ensure_game_backend(gpu, GameId::Fo76);
    renderer.ensure_fbo(gpu, SIZE, SIZE);
    renderer.scene_root = Some(node);
    renderer.try_render(gpu, &camera, &LightingSetup::default()).unwrap();
    let pixels = read_rgba(gpu, renderer.color_texture().unwrap()).unwrap();
    let (lo, hi) = (SIZE / 2 - 6, SIZE / 2 + 6);
    let mut sum = Vec3::ZERO;
    for y in lo..hi {
        for x in lo..hi {
            let p = pixels.get_pixel(x, y).0;
            sum += Vec3::new(f32::from(p[0]), f32::from(p[1]), f32::from(p[2]));
        }
    }
    sum / ((hi - lo) * (hi - lo)) as f32
}

#[test]
fn coloured_reflectance_tints_a_black_metal() {
    let Some(gpu) = common::headless_gpu() else { return };
    let gold = render(&gpu, material(&gpu, [0, 0, 0, 255], Some([255, 200, 80, 255]), Some([200, 255, 0, 0])));
    assert!(gold.x > 20.0, "a metal with black albedo still reflects: {gold}");
    assert!(gold.x > gold.z * 1.5, "F0 colours the reflection: {gold}");
}

#[test]
fn one_channel_reflectance_reads_as_grey() {
    let Some(gpu) = common::headless_gpu() else { return };
    let gloss = Some([200, 255, 0, 0]);
    let bc4 = render(&gpu, material(&gpu, [0, 0, 0, 255], Some([128, 0, 0, 255]), gloss));
    let grey = render(&gpu, material(&gpu, [0, 0, 0, 255], Some([128, 128, 128, 255]), gloss));
    assert!((bc4 - grey).abs().max_element() < 2.0, "a BC4 `_r` is the grey F0 of its red channel: {bc4} vs {grey}");
}

#[test]
fn lighting_map_ao_occludes_ambient_only() {
    let Some(gpu) = common::headless_gpu() else { return };
    let open = render(&gpu, material(&gpu, [180, 180, 180, 255], None, Some([60, 255, 0, 0])));
    let occluded = render(&gpu, material(&gpu, [180, 180, 180, 255], None, Some([60, 0, 0, 0])));
    assert!(open.x > occluded.x + 2.0, "AO darkens: {open} vs {occluded}");
    assert!(occluded.x > 10.0, "direct light ignores AO: {occluded}");
}

#[test]
fn lighting_map_alpha_masks_emission() {
    let Some(gpu) = common::headless_gpu() else { return };
    let emissive = |mask: u8| {
        let mut mat = material(&gpu, [0, 0, 0, 255], None, Some([0, 255, 0, mask]));
        mat.has_emit = true;
        mat.glow_color = [0.0, 1.0, 0.0];
        mat.glow_mult = 1.0;
        mat.lighting_has_emissive_alpha = true;
        render(&gpu, mat)
    };
    let (on, off) = (emissive(255), emissive(0));
    assert!(on.y > 250.0 && on.x < 40.0, "a full mask emits the emittance colour: {on}");
    assert!(off.y < 60.0, "no mask, no emission: {off}");
}

/// A black, rough, translucent sphere: `_l`.B = 1, so only transmission and specular light it.
fn translucent(gpu: &Gpu, albedo: [u8; 4], turbulence: f32, mix_albedo: bool, thick: bool) -> Material {
    let mut mat = material(gpu, albedo, None, Some([0, 255, 255, 255]));
    mat.subsurface_enabled = true;
    mat.subsurface_color = [1.0; 3];
    mat.subsurface_scale = 1.0;
    mat.subsurface_turbulence = turbulence;
    mat.subsurface_mix_albedo = mix_albedo;
    mat.subsurface_thick_object = thick;
    mat
}

#[test]
fn turbulence_spreads_transmission_to_the_lit_side() {
    let Some(gpu) = common::headless_gpu() else { return };
    let calm = render(&gpu, translucent(&gpu, [0, 0, 0, 255], 0.0, false, false));
    let turbulent = render(&gpu, translucent(&gpu, [0, 0, 0, 255], 1.0, false, false));
    assert!(turbulent.x > calm.x + 10.0, "turbulence flattens the lobe towards 0.5: {turbulent} vs {calm}");
}

#[test]
fn thick_objects_take_no_transmission_from_local_lights() {
    let Some(gpu) = common::headless_gpu() else { return };
    let thin = render(&gpu, translucent(&gpu, [0, 0, 0, 255], 1.0, false, false));
    let thick = render(&gpu, translucent(&gpu, [0, 0, 0, 255], 1.0, false, true));
    assert!(thick.x + 5.0 < thin.x, "only the key reaches through a thick object: {thick} vs {thin}");
}

/// A black sphere whose `_l` alpha emits grey 0.2 under the given exposure parameters.
fn emitter(gpu: &Gpu, emit_exposure: [f32; 3]) -> Vec3 {
    let mut mat = material(gpu, [0, 0, 0, 255], None, Some([0, 255, 0, 255]));
    mat.has_emit = true;
    mat.glow_color = [0.2; 3];
    mat.glow_mult = 1.0;
    mat.lighting_has_emissive_alpha = true;
    mat.emit_exposure = emit_exposure;
    render(gpu, mat)
}

#[test]
fn lum_emittance_is_display_referred_and_capped() {
    let Some(gpu) = common::headless_gpu() else { return };
    let constant = emitter(&gpu, [0.0; 3]);
    let lamp = emitter(&gpu, [100.0, 0.0, 0.0]);
    let sign = emitter(&gpu, [10000.0, 0.0, 0.0]);
    let faint = emitter(&gpu, [1.0, 0.0, 0.0]);
    assert!(lamp.x > 215.0, "LumEmittance 100 under the studio exposure reaches the 4x cap (0.8 linear): {lamp}");
    assert!((sign - lamp).abs().max_element() < 3.0, "the display cap holds brighter emitters: {sign} vs {lamp}");
    assert!(faint.x + 40.0 < constant.x, "a 1-nit emitter is dimmer than the plain constant: {faint} vs {constant}");
}

#[test]
fn adaptive_emission_clamps_to_its_exposure_window() {
    let Some(gpu) = common::headless_gpu() else { return };
    // 2^13.5 nits under the studio exposure is far above the window, so it lands on max = 3 (0.6 linear).
    let adaptive = emitter(&gpu, [-(13.5f32.exp2()), 2.0, 3.0]);
    let lamp = emitter(&gpu, [100.0, 0.0, 0.0]);
    assert!(adaptive.x > 190.0 && adaptive.x + 10.0 < lamp.x, "adaptive emission sits at its max: {adaptive} vs {lamp}");
}

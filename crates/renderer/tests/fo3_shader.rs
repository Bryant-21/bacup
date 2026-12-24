//! The FO3/FNV material program: it validates through naga, a lit sphere responds to the specular flag and the
//! glow mask the way `compose/fo3_default.frag` says, and (with `FO3_EXTRACTED` set to an extracted FO3 tree)
//! vanilla NIFs parse into the expected material inputs.

mod common;

use std::path::PathBuf;
use std::sync::Arc;

use glam::Vec3;
use renderer::material::{Material, ShadingModel};
use renderer::scene::{Mesh, MeshArrays, SceneNode};
use renderer::shader::{load_include_map, resolve_includes};
use renderer::texture::{DecodedTexture, Texture2d, upload_decoded};
use renderer::{
    AssetContext, GameId, Gpu, LightingSetup, OrbitCamera, SceneRenderer, TextureCache, load_nif_to_scene, read_rgba,
    update_world_transforms,
};
use wgpu::naga;

const SIZE: u32 = 96;

#[test]
fn fo3_fragment_validates_through_naga() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("shaders");
    let files = load_include_map(&dir).unwrap();
    let frag = std::fs::read_to_string(dir.join("compose/fo3_default.frag")).unwrap();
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
    let (rings, segments) = (24u32, 32u32);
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

fn material(gpu: &Gpu, albedo: [u8; 4]) -> Material {
    let mut mat = Material { double_sided: true, glossiness: 0.05, ..Material::default() };
    mat.lit.specular_enabled = false;
    mat.textures.insert("diffuse".into(), solid(gpu, albedo));
    mat
}

/// Mean RGB of the whole frame, in display values.
fn render(gpu: &Gpu, mat: Material) -> Vec3 {
    let mut node = SceneNode::new("sphere", Some(0), "fo3_shader");
    node.meshes.push(Mesh::from_arrays(gpu, sphere(), mat).unwrap());
    update_world_transforms(&mut node, glam::Mat4::IDENTITY);
    let mut camera = OrbitCamera::default();
    camera.frame_on_bounds(Vec3::ZERO, 1.0);
    let mut renderer = SceneRenderer::new(gpu);
    // The synthetic sphere has no colour stream, and a missing one reads as black.
    renderer.toggles.vertex_colors = false;
    renderer.ensure_game_backend(gpu, GameId::Fo3);
    renderer.ensure_fbo(gpu, SIZE, SIZE);
    renderer.scene_root = Some(node);
    renderer.try_render(gpu, &camera, &LightingSetup::default()).unwrap();
    let pixels = read_rgba(gpu, renderer.color_texture().unwrap()).unwrap();
    let sum = pixels.pixels().fold(Vec3::ZERO, |acc, p| acc + Vec3::new(f32::from(p[0]), f32::from(p[1]), f32::from(p[2])));
    sum / (SIZE * SIZE) as f32
}

#[test]
fn specular_flag_adds_a_highlight() {
    let Some(gpu) = common::headless_gpu() else { return };
    let matte = render(&gpu, material(&gpu, [60, 60, 60, 255]));
    let mut shiny = material(&gpu, [60, 60, 60, 255]);
    shiny.lit.specular_enabled = true;
    let shiny = render(&gpu, shiny);
    assert!(matte.x > 2.0, "the sphere is lit: {matte}");
    assert!(shiny.x > matte.x + 1.0, "Specular adds a white highlight: {shiny} vs {matte}");
}

#[test]
fn glow_mask_lights_the_diffuse() {
    let Some(gpu) = common::headless_gpu() else { return };
    let glowing = |mask: u8| {
        let mut mat = material(&gpu, [0, 200, 0, 255]);
        mat.textures.insert("glow".into(), solid(&gpu, [mask, mask, mask, 255]));
        mat.has_glow_map = true;
        render(&gpu, mat)
    };
    let (dark, lit) = (glowing(0), glowing(255));
    assert!(lit.y > dark.y + 10.0, "a white glow mask shows the diffuse at full brightness: {lit} vs {dark}");
    assert!(lit.x < dark.x + 1.0 && lit.z < dark.z + 1.0, "the glow takes the diffuse colour, not white: {lit}");
}

fn first_material(node: &SceneNode) -> Option<&Material> {
    node.meshes.first().map(|m| &m.material).or_else(|| node.children.iter().find_map(first_material))
}

#[test]
fn vanilla_nifs_parse_into_fo3_inputs() {
    let Some(root) = std::env::var_os("FO3_EXTRACTED").map(PathBuf::from) else {
        eprintln!("skipped: FO3_EXTRACTED is not set");
        return;
    };
    let Some(gpu) = common::headless_gpu() else { return };
    let assets = AssetContext { texture_dirs: vec![root.clone()], archives: Vec::new(), game: GameId::Fo3 };
    let load = |rel: &str| {
        let scene = load_nif_to_scene(&gpu, &mut TextureCache::default(), &root.join(rel), &assets).unwrap();
        first_material(&scene).expect("a drawable shape").clone()
    };

    let pistol = load("meshes/weapons/1handpistol/10mmpistol.nif");
    assert!(pistol.lit.specular_enabled);
    assert!((pistol.glossiness - 0.8).abs() < 1e-4, "NiMaterialProperty Glossiness 80: {}", pistol.glossiness);
    assert!(!pistol.lit.env_mapping, "Environment_Mapping without a cube in the set reflects nothing");

    let radio = load("meshes/clutter/vintageradio/vintageradio01.nif");
    assert!(radio.lit.env_mapping && radio.has_env_mask && radio.has_glow_map);
    assert_eq!(radio.lit.model, ShadingModel::Default);

    assert_eq!(load("meshes/characters/head/headhuman.nif").lit.model, ShadingModel::Skin);
    assert_eq!(load("meshes/characters/hair/hairbase.nif").lit.model, ShadingModel::Hair);
}

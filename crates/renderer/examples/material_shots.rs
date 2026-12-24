//! Offline material screenshots: renders representative FO4, Skyrim SE and FO3/FNV meshes from an extracted game tree
//! under the default studio rig and writes one PNG per mesh, for before/after comparisons of shading changes.
//!
//! `cargo run -p renderer --example material_shots -- <extracted root> <out dir> [filter]`
//! (the extracted root holds `fo4/`, `skyrimse/`, `fo3/`, `fnv/` and, when extracted, `oblivion/`). Reads files
//! only; opens no window.
//!
//! `material_shots <extracted root> --bench <copies> [frames]` instead times frames of a scene holding `copies` of the
//! FO4 10mm pistol (6 meshes each) and prints the mean frame time.

use std::path::{Path, PathBuf};

use glam::Vec3;
use renderer::scene::{SceneNode, update_world_transforms};
use renderer::{AssetContext, GameId, Gpu, LightingSetup, OrbitCamera, SceneRenderer, TextureCache, load_nif_to_scene, read_rgba};

const SIZE: u32 = 640;

const SHOTS: &[(&str, GameId, &str)] = &[
    ("fo4_10mm_palette", GameId::Fo4, "meshes/weapons/10mmpistol/10mmpistol.nif"),
    ("fo4_cryolator_env_bgem", GameId::Fo4, "meshes/weapons/cryolator/cryolator.nif"),
    ("fo4_combat_armor", GameId::Fo4, "meshes/armor/combatarmor/go_torso.nif"),
    ("fo4_head_skin", GameId::Fo4, "meshes/actors/character/characterassets/basefemalehead.nif"),
    ("fo4_hair", GameId::Fo4, "meshes/actors/character/characterassets/hair/female/femalehair01.nif"),
    ("fo4_hair_lgrad", GameId::Fo4, "meshes/actors/character/characterassets/hair/female/femalehair04.nif"),
    ("fo4_nukacola_glass", GameId::Fo4, "meshes/props/nukacolabottlefull.nif"),
    ("fo4_neon_glow", GameId::Fo4, "meshes/dlc02/setdressing/workshop/neonsignage/neonsign-animatedopen.nif"),
    ("fo4_bgem_window_beam", GameId::Fo4, "meshes/effects/ambient/fxambwindowbeam.nif"),
    ("fo4_editor_marker_flare", GameId::Fo4, "meshes/ammo/flare/flareprojectileshoot01.nif"),
    ("sse_ebony_cuirass_env", GameId::SkyrimSe, "meshes/armor/ebony/m/cuirassgnd.nif"),
    ("sse_glass_cuirass_mlp", GameId::SkyrimSe, "meshes/armor/glass/m/cuirassglassgo.nif"),
    ("sse_femalehead_skin", GameId::SkyrimSe, "meshes/actors/character/character assets/femalehead.nif"),
    ("sse_eyes", GameId::SkyrimSe, "meshes/actors/character/character assets/eyesfemale.nif"),
    ("sse_hair", GameId::SkyrimSe, "meshes/actors/character/character assets/hair/femaledarkelfhair01.nif"),
    ("sse_troll_soft_rim", GameId::SkyrimSe, "meshes/actors/troll/character assets/troll.nif"),
    ("sse_dragon_backlight", GameId::SkyrimSe, "meshes/actors/dragon/character assets/dragon.nif"),
    ("sse_potion_glass", GameId::SkyrimSe, "meshes/clutter/potions/potionfortifycarryextreme.nif"),
    ("sse_effect_glow", GameId::SkyrimSe, "meshes/effects/ambient/fxglowfillrndlitbrt.nif"),
    ("fo3_combat_armor", GameId::Fo3, "meshes/armor/combatarmor/m/go.nif"),
    ("fo3_10mm_pistol", GameId::Fo3, "meshes/weapons/1handpistol/10mmpistol.nif"),
    ("fo3_soda_bottle_env", GameId::Fo3, "meshes/clutter/junk/sodabottle01.nif"),
    ("fo3_radio_glow_env", GameId::Fo3, "meshes/clutter/vintageradio/vintageradio01.nif"),
    ("fo3_head_skin", GameId::Fo3, "meshes/characters/head/headhuman.nif"),
    ("fo3_eye_env", GameId::Fo3, "meshes/characters/head/eyelefthuman.nif"),
    ("fo3_hair", GameId::Fo3, "meshes/characters/hair/hairbase.nif"),
    ("fo3_glow_sign", GameId::Fo3, "meshes/dungeons/vaultruined/accessories/vsignutilityr01.nif"),
    ("fo3_parallax_rubble", GameId::Fo3, "meshes/architecture/pentagon/citadelrubblepile01.nif"),
    ("fo3_parallax_occlusion_stairs", GameId::Fo3, "meshes/architecture/urban/sidewalk/rwstairsstone01.nif"),
    ("fo3_water", GameId::Fo3, "meshes/water_placeable/waterpcircle512.nif"),
    ("fo3_refraction_jet", GameId::Fo3, "meshes/creatures/mistergutsy/fxmrhandyjetaddon.nif"),
    ("fo3_decal_wall", GameId::Fo3, "meshes/architecture/megaton/megatonextwall01.nif"),
    ("fnv_combat_ranger", GameId::Fnv, "meshes/armor/combatranger/combatranger_go.nif"),
    ("fnv_9mm", GameId::Fnv, "meshes/weapons/1handpistol/9mm.nif"),
    ("fnv_neon_sign", GameId::Fnv, "meshes/architecture/noso/nv_noso_neonsign01a.nif"),
    ("fnv_glow_sign", GameId::Fnv, "meshes/architecture/urban/signage/nv_signmontecarlo.nif"),
    ("fnv_head_skin", GameId::Fnv, "meshes/characters/head/headhuman.nif"),
];

fn bounds(node: &SceneNode, lo: &mut Vec3, hi: &mut Vec3) {
    if !node.visible {
        return;
    }
    if let (false, Some(verts)) = (node.meshes.is_empty(), node.local_verts.as_ref()) {
        for v in verts.iter() {
            let p = node.world.transform_point3(Vec3::from_array(*v));
            *lo = lo.min(p);
            *hi = hi.max(p);
        }
    }
    for child in &node.children {
        bounds(child, lo, hi);
    }
}

fn framed_camera(root: &SceneNode) -> OrbitCamera {
    let (mut lo, mut hi) = (Vec3::splat(1e30), Vec3::splat(-1e30));
    bounds(root, &mut lo, &mut hi);
    if lo.x > hi.x {
        (lo, hi) = (Vec3::splat(-0.5), Vec3::splat(0.5));
    }
    let mut camera = OrbitCamera::default();
    camera.azimuth = 35.0;
    camera.elevation = 15.0;
    camera.frame_on_bounds((lo + hi) * 0.5, ((hi - lo).length() * 0.42).max(1e-3));
    camera
}

fn count_meshes(node: &SceneNode) -> usize {
    node.meshes.len() + node.children.iter().map(count_meshes).sum::<usize>()
}

fn game_dir(game: GameId) -> &'static str {
    match game {
        GameId::SkyrimSe => "skyrimse",
        GameId::Fo3 => "fo3",
        GameId::Fnv => "fnv",
        GameId::Oblivion => "oblivion",
        _ => "fo4",
    }
}

fn shoot(gpu: &Gpu, extracted: &Path, game: GameId, nif: &Path) -> Result<image::RgbaImage, String> {
    let assets = AssetContext { texture_dirs: vec![extracted.join(game_dir(game))], archives: Vec::new(), game };
    let root = load_nif_to_scene(gpu, &mut TextureCache::default(), nif, &assets).map_err(|e| e.to_string())?;
    if count_meshes(&root) == 0 {
        return Err("no drawable meshes".into());
    }
    let camera = framed_camera(&root);
    let mut renderer = SceneRenderer::new(gpu);
    renderer.ensure_game_backend(gpu, game);
    renderer.ensure_fbo(gpu, SIZE, SIZE);
    renderer.scene_root = Some(root);
    renderer.try_render(gpu, &camera, &LightingSetup::default()).map_err(|e| e.to_string())?;
    read_rgba(gpu, renderer.color_texture().ok_or("no colour target")?).map_err(|e| e.to_string())
}

fn bench(gpu: &Gpu, extracted: &Path, copies: usize, frames: u32) {
    let game = GameId::Fo4;
    let nif = extracted.join("fo4/meshes/weapons/10mmpistol/10mmpistol.nif");
    let assets = AssetContext { texture_dirs: vec![extracted.join("fo4")], archives: Vec::new(), game };
    let one = load_nif_to_scene(gpu, &mut TextureCache::default(), &nif, &assets).expect("bench nif loads");
    let side = (copies as f32).sqrt().ceil() as usize;
    let mut root = SceneNode::new("bench", None, "bench");
    for i in 0..copies {
        let mut copy = one.clone();
        copy.transform = glam::Mat4::from_translation(Vec3::new((i % side) as f32 * 30.0, (i / side) as f32 * 30.0, 0.0));
        root.children.push(copy);
    }
    update_world_transforms(&mut root, glam::Mat4::IDENTITY);
    let meshes = count_meshes(&root);
    let camera = framed_camera(&root);
    let mut renderer = SceneRenderer::new(gpu);
    renderer.ensure_game_backend(gpu, game);
    renderer.ensure_fbo(gpu, SIZE, SIZE);
    renderer.scene_root = Some(root);
    let frame = |renderer: &mut SceneRenderer| {
        renderer.try_render(gpu, &camera, &LightingSetup::default()).expect("frame renders");
        gpu.device.poll(wgpu::PollType::wait_indefinitely()).expect("gpu idle");
    };
    for _ in 0..3 {
        frame(&mut renderer);
    }
    let start = std::time::Instant::now();
    for _ in 0..frames {
        frame(&mut renderer);
    }
    let ms = start.elapsed().as_secs_f64() * 1000.0 / f64::from(frames);
    println!("bench: {copies} copies, {meshes} meshes, {frames} frames: {ms:.2} ms/frame");
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if let (Some(extracted), Some("--bench"), Some(copies)) = (args.get(1), args.get(2).map(String::as_str), args.get(3)) {
        let frames = args.get(4).map_or(60, |f| f.parse().expect("frames"));
        bench(&Gpu::headless().expect("headless GPU"), Path::new(extracted), copies.parse().expect("copies"), frames);
        return;
    }
    let (Some(extracted), Some(out)) = (args.get(1), args.get(2)) else {
        eprintln!("usage: material_shots <extracted root> <out dir> [filter]");
        std::process::exit(2);
    };
    let filter = args.get(3).cloned().unwrap_or_default();
    let (extracted, out) = (PathBuf::from(extracted), PathBuf::from(out));
    std::fs::create_dir_all(&out).expect("create out dir");
    let gpu = Gpu::headless().expect("headless GPU");
    for (id, game, rel) in SHOTS.iter().filter(|(id, ..)| id.contains(filter.as_str())) {
        let nif = extracted.join(game_dir(*game)).join(rel);
        if !nif.is_file() {
            eprintln!("{id}: missing {}", nif.display());
            continue;
        }
        match shoot(&gpu, &extracted, *game, &nif) {
            Ok(image) => {
                let path = out.join(format!("{id}.png"));
                image.save(&path).expect("write png");
                println!("{id}: {}", path.display());
            }
            Err(err) => eprintln!("{id}: {err}"),
        }
    }
}

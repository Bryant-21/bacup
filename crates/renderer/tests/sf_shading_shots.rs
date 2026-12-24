//! Offline review shots of the Starfield material shading (SFScene path).
//!
//! Runs only when `SF_SHOTS_OUT` names an output directory; otherwise it returns at once. Meshes come from
//! `SF_SHOTS_EXTRACTED` (default `$MK_EXTRACTED_DIR/starfield`) and the studio environment from
//! `SF_SHOTS_EXR` (default: the renderer's bundled monochrome studio EXR). Each NIF in `SHOTS` is drawn
//! headless from two azimuths into `<out>/<name>_<azimuth>.png`; `SF_SHOTS_ONLY=a,b` limits the set.

#[allow(dead_code)]
mod common;

use std::path::{Path, PathBuf};

use renderer::{LightingSetup, OrbitCamera, SceneRenderer, read_rgba};

const SIZE: u32 = 768;

const SHOTS: [(&str, &str); 6] = [
    ("sidecover", "meshes/architecture/catwalks/industrial/addons/catindaddon_sidecover01.nif"),
    ("starborn_door", "meshes/ships/starborn/starbornshipint_door01/starbornshipint_door01.nif"),
    ("starborn_ext_door", "meshes/ships/starborn/starbornshipext_door01/starbornshipext_door01.nif"),
    ("panel06", "meshes/ships/gen/interiors/addon/shpgenintaddon_panel06.nif"),
    ("porthole_glass", "meshes/ships/gen/interiors/addon/shpgenintaddonportholebot_glass01.nif"),
    ("cockpit_overseer", "meshes/ships/modules/cockpit/smod/smod_cockpit_hope_overseer-300_interior.nif"),
];


fn camera(renderer: &mut SceneRenderer, azimuth: f32) -> OrbitCamera {
    let scene = renderer.sf_backend().scene().expect("scene loaded");
    let (lo, hi) = (scene.bbox_min, scene.bbox_max);
    let mut camera = OrbitCamera::default();
    camera.azimuth = azimuth;
    camera.elevation = 20.0;
    camera.frame_on_bounds((lo + hi) * 0.5, ((hi - lo).length() * 0.5).max(1e-3));
    camera
}

fn studio() -> LightingSetup {
    let mut lighting = LightingSetup::default();
    lighting.skylight = true;
    lighting
}

#[test]
fn starfield_review_shots() {
    let Some(out) = std::env::var_os("SF_SHOTS_OUT").map(PathBuf::from) else { return };
    let Some(gpu) = common::headless_gpu() else { return };
    std::fs::create_dir_all(&out).unwrap();
    let Some(extracted) = std::env::var_os("SF_SHOTS_EXTRACTED")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("MK_EXTRACTED_DIR").map(|root| PathBuf::from(root).join("starfield")))
    else {
        eprintln!("set SF_SHOTS_EXTRACTED or MK_EXTRACTED_DIR");
        return;
    };
    let exr = std::env::var_os("SF_SHOTS_EXR").map_or_else(
        || Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/monochrome_studio_02_1k.exr"),
        PathBuf::from,
    );
    let exr = exr.exists().then_some(exr.as_path());

    let only = std::env::var("SF_SHOTS_ONLY").ok();
    for (name, rel) in SHOTS {
        if only.as_deref().is_some_and(|o| !o.split(',').any(|n| n == name)) {
            continue;
        }
        let nif = extracted.join(rel);
        if !nif.exists() {
            eprintln!("skip {name}: {} missing", nif.display());
            continue;
        }
        let mut renderer = SceneRenderer::new(&gpu);
        renderer.ensure_fbo(&gpu, SIZE, SIZE);
        renderer.load_sf_scene(&gpu, &nif, &extracted, exr).expect("SFScene loads");
        renderer.sf_backend().set_animation_time(Some(0.0));
        for mesh in &renderer.sf_backend().scene().expect("scene loaded").meshes {
            let m = &mesh.mat;
            eprintln!(
                "{name}: {} -> {} layers={} blenders={} alpha={:?} glass={} emissive={:.2} translucent={}",
                mesh.name,
                m.filename,
                m.layers.len(),
                m.blenders.len(),
                m.alpha_mode(),
                m.is_glass,
                m.emissive.scale(),
                m.translucency.enabled
            );
        }
        for azimuth in [35.0_f32, 215.0] {
            let cam = camera(&mut renderer, azimuth);
            renderer.try_render(&gpu, &cam, &studio()).unwrap();
            let image = read_rgba(&gpu, renderer.color_texture().unwrap()).unwrap();
            let path: PathBuf = out.join(format!("{name}_{azimuth:.0}.png"));
            image.save(&path).unwrap();
            eprintln!("wrote {}", Path::new(&path).display());
        }
    }
}

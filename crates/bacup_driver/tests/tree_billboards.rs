//! Tree billboards. Packing and manifest equal the goldens (`cpu/billboards_pack_*`); the rendered
//! tile and the decoded atlas are within the image tolerance of the goldens
//! (`img/fo76_tree_billboard`). Side-by-sides are written to `target/billboard_side_by_side/`.

use std::path::{Path, PathBuf};

use bacup_driver::regen::billboards::{
    BillboardTile, Species, generate_billboards, manifest_text, pack_billboards, render_species_tile,
};
use lodgen_native::progress::Progress;
use renderer::Gpu;
use serde_json::Value;

// Concurrent Gpu::headless() calls in one process stall on this driver, so a test binary shares one device.
fn headless_gpu() -> Option<Gpu> {
    static GPU: std::sync::OnceLock<Option<Gpu>> = std::sync::OnceLock::new();
    GPU.get_or_init(|| match Gpu::headless() {
        Ok(gpu) => Some(gpu),
        Err(err) => {
            eprintln!("skipping GPU test: {err}");
            None
        }
    })
    .clone()
}

const TOLERANCE: u8 = 8;
const MAX_DIFFERING_FRACTION: f64 = 0.005;
const WORLD: &str = "TG2Fo76Trees";

fn billboard_parity_dir() -> Option<PathBuf> {
    parity::parity_dir().map(|d| d.join("u2"))
}

fn read_json(path: &Path) -> Value {
    serde_json::from_slice(&std::fs::read(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))).unwrap()
}

/// `tg1_cpu._tile`: numpy int64 arithmetic on the (y, x) grid, stored as u8.
fn synthetic_tile(h: u32, w: u32, seed: i64) -> Vec<u8> {
    let mut rgba = Vec::with_capacity((h * w * 4) as usize);
    for y in 0..i64::from(h) {
        for x in 0..i64::from(w) {
            rgba.extend_from_slice(&[
                ((x * 17 + seed * 31) % 256) as u8,
                ((y * 13 + seed * 7) % 256) as u8,
                (((x + y) * 5 + seed) % 256) as u8,
                if (x + y) % 7 != 0 { 255 } else { 0 },
            ]);
        }
    }
    rgba
}

/// (model, index, width, height, shift_z, tile h, tile w, seed)
type TileSpec = (&'static str, i32, f64, f64, f64, u32, u32, i64);

fn tiles_of(spec: &[TileSpec]) -> Vec<BillboardTile> {
    spec.iter()
        .map(|&(model, index, width, height, shift_z, h, w, seed)| BillboardTile {
            model: model.to_owned(),
            index,
            width,
            height,
            shift_z,
            tile_w: w,
            tile_h: h,
            rgba: synthetic_tile(h, w, seed),
        })
        .collect()
}

fn check_pack(case: &str, spec: &[TileSpec], max_atlas: u32) {
    let Some(root) = billboard_parity_dir() else { return };
    let dir = root.join("cpu").join(case);
    let (atlas, entries) = pack_billboards(&tiles_of(spec), max_atlas).unwrap();

    let golden = read_json(&dir.join("entries.json"));
    let shape = golden["atlas_shape"].as_array().unwrap();
    assert_eq!((u64::from(atlas.height), u64::from(atlas.width)), (shape[0].as_u64().unwrap(), shape[1].as_u64().unwrap()), "{case}: atlas size");
    assert!(atlas.rgba == std::fs::read(dir.join("atlas_rgba.bin")).unwrap(), "{case}: atlas pixels");

    let want = golden["entries"].as_array().unwrap();
    assert_eq!(entries.len(), want.len());
    for (got, want) in entries.iter().zip(want) {
        assert_eq!(got.model, want["model"].as_str().unwrap());
        assert_eq!(i64::from(got.index), want["index"].as_i64().unwrap());
        for (name, value) in [
            ("width", got.width),
            ("height", got.height),
            ("shift_z", got.shift_z),
            ("uv_min_x", got.uv_min_x),
            ("uv_max_x", got.uv_max_x),
            ("uv_min_y", got.uv_min_y),
            ("uv_max_y", got.uv_max_y),
        ] {
            assert_eq!(value, want[name].as_f64().unwrap(), "{case}: entry {} {name}", got.index);
        }
    }

    let text = manifest_text("atlas_rgba.bin", "", atlas.width, atlas.height, &entries);
    assert_eq!(text, std::fs::read_to_string(dir.join("tg1_billboard_manifest.json")).unwrap(), "{case}: manifest text");
}

#[test]
fn billboards_pack_basic_equals_the_baseline() {
    check_pack(
        "billboards_pack_basic",
        &[
            ("meshes/trees/red.nif", 0, 100.0, 200.0, 0.0, 200, 100, 1),
            ("meshes/trees/green.nif", 1, 80.0, 160.0, 2.5, 160, 80, 2),
            ("meshes/trees/redcopy.nif", 2, 100.0, 200.0, 0.0, 200, 100, 1),
            ("meshes/trees/pine.nif", 3, 150.0, 300.0, -4.0, 300, 150, 3),
        ],
        512,
    );
}

#[test]
fn billboards_pack_grow_equals_the_baseline() {
    let names: Vec<String> = (0..6).map(|i| format!("meshes/trees/grow{i:02}.nif")).collect();
    let spec: Vec<TileSpec> = (0..6)
        .map(|i| {
            let name: &'static str = Box::leak(names[i as usize].clone().into_boxed_str());
            (name, i, f64::from(120 + 10 * i), f64::from(260 + 15 * i), 0.0, (260 + 15 * i) as u32, (120 + 10 * i) as u32, i64::from(10 + i))
        })
        .collect();
    check_pack("billboards_pack_grow", &spec, 1024);
}

#[test]
fn packing_rejects_what_cannot_fit() {
    let big = tiles_of(&[("a", 0, 1.0, 1.0, 0.0, 600, 600, 1)]);
    assert!(pack_billboards(&big, 512).is_err());
    assert!(pack_billboards(&[], 512).is_err());
}

fn side_by_side_dir() -> PathBuf {
    let target = std::env::var_os("CARGO_TARGET_DIR")
        .map_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target"), PathBuf::from);
    let dir = target.join("billboard_side_by_side");
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// golden | rust | |diff| x 4
fn write_side_by_side(golden: &image::RgbaImage, actual: &image::RgbaImage, out: &Path) {
    let (w, h) = golden.dimensions();
    let mut sheet = image::RgbaImage::new(w * 3, h);
    for (x, y, px) in golden.enumerate_pixels() {
        let a = actual.get_pixel(x, y);
        sheet.put_pixel(x, y, *px);
        sheet.put_pixel(w + x, y, *a);
        let d = |i: usize| px.0[i].abs_diff(a.0[i]).saturating_mul(4);
        sheet.put_pixel(2 * w + x, y, image::Rgba([d(0), d(1), d(2), 255]));
    }
    sheet.save(out).unwrap();
}

/// Writes the side-by-side and asserts the image tolerance; returns the differing fraction.
fn assert_image_matches(label: &str, golden_png: &Path, actual: &image::RgbaImage) -> f64 {
    if bless_file(golden_png, |path| actual.save(path).unwrap()) {
        return 0.0;
    }
    let out_dir = side_by_side_dir();
    let actual_path = out_dir.join(format!("billboards_{label}_rust.png"));
    actual.save(&actual_path).unwrap();
    write_side_by_side(&image::open(golden_png).unwrap().to_rgba8(), actual, &out_dir.join(format!("billboards_{label}.png")));
    let diff = parity::diff_png(golden_png, &actual_path, TOLERANCE).unwrap();
    let fraction = diff.differing_pixels as f64 / f64::from(diff.width * diff.height);
    eprintln!(
        "billboards {label}: {} differing pixels ({:.3}% of {:.1}% allowed), max channel delta {}",
        diff.differing_pixels,
        fraction * 100.0,
        MAX_DIFFERING_FRACTION * 100.0,
        diff.max_channel_delta
    );
    assert!(fraction <= MAX_DIFFERING_FRACTION, "{label}: {:.3}% differ, first at {:?}", fraction * 100.0, diff.first_difference);
    fraction
}

/// `MK_BLESS=1`: the golden becomes the Rust render; the old file is copied to `$MK_BLESS_BACKUP` first.
fn bless_file(golden: &Path, write: impl FnOnce(&Path)) -> bool {
    if std::env::var_os("MK_BLESS").is_none() {
        return false;
    }
    let backup = PathBuf::from(std::env::var_os("MK_BLESS_BACKUP").expect("MK_BLESS_BACKUP"));
    std::fs::create_dir_all(&backup).unwrap();
    std::fs::copy(golden, backup.join(golden.file_name().unwrap())).unwrap();
    write(golden);
    eprintln!("blessed {}", golden.display());
    true
}

fn backslashed(path: &Path) -> String {
    path.to_string_lossy().replace('/', "\\")
}

#[test]
fn species_tiles_match_the_baseline() {
    let Some(root) = billboard_parity_dir() else { return };
    let Some(gpu) = headless_gpu() else { return };
    let data_dirs = vec![root.join("fixture/fo76")];
    for label in ["cedar01", "cedar02"] {
        let nif = root.join(format!("fixture/fo76/meshes/landscape/trees/{label}.nif"));
        let (rgba, _bounds) = render_species_tile(&gpu, &nif, &data_dirs, 256, 1.0).unwrap();
        let tile = image::RgbaImage::from_raw(256, 256, rgba).unwrap();
        assert_image_matches(&format!("tile_{label}"), &root.join(format!("img/fo76_tree_billboard/billboard_tile_{label}.png")), &tile);
    }
}

struct Silent;
impl Progress for Silent {
    fn report(&mut self, _: &str, _: f32) {}
}

#[test]
fn generated_atlas_and_manifest_match_the_baseline() {
    let Some(root) = billboard_parity_dir() else { return };
    if headless_gpu().is_none() {
        return;
    }
    let golden_dir = root.join("img/fo76_tree_billboard");
    let models: Vec<String> = ["cedar01", "cedar02"]
        .iter()
        .map(|l| backslashed(&root.join(format!("fixture/fo76/meshes/landscape/trees/{l}.nif"))))
        .collect();
    let species: Vec<Species> = models
        .iter()
        .enumerate()
        .map(|(i, m)| Species { model: m.clone(), render_model: None, index: i as i32, width: 0.0, height: 0.0, shift_z: None })
        .collect();
    let out = tempfile::tempdir().unwrap();
    let manifest_path =
        generate_billboards(&species, &[root.join("fixture/fo76")], out.path(), WORLD, 1024, 1.0, 256, &mut Silent).unwrap();

    let got = read_json(&manifest_path);
    let golden_manifest = golden_dir.join("generated/TG2Fo76Trees_billboard_manifest.json");
    let golden_atlas = golden_dir.join("generated/Textures/Terrain/LODGen/TG2Fo76Trees/TG2Fo76TreesTreeLod.dds");
    if bless_file(&golden_manifest, |path| std::fs::copy(&manifest_path, path).map(drop).unwrap()) {
        let atlas_rel = got["atlas"].as_str().unwrap().replace('\\', "/");
        bless_file(&golden_atlas, |path| std::fs::copy(out.path().join(atlas_rel), path).map(drop).unwrap());
    }
    let want = read_json(&golden_manifest);
    for key in ["atlas", "atlas_normal", "atlas_w", "atlas_h"] {
        assert_eq!(got[key], want[key], "manifest {key}");
    }
    let (got_entries, want_entries) = (got["entries"].as_array().unwrap(), want["entries"].as_array().unwrap());
    assert_eq!(got_entries.len(), want_entries.len());
    let mut worst = 0.0f64;
    for (g, w) in got_entries.iter().zip(want_entries) {
        for key in ["model", "index", "uv_min_x", "uv_max_x", "uv_min_y", "uv_max_y"] {
            assert_eq!(g[key], w[key], "entry {} {key}", w["index"]);
        }
        for key in ["width", "height", "shift_z"] {
            let (a, b) = (g[key].as_f64().unwrap(), w[key].as_f64().unwrap());
            worst = worst.max((a - b).abs());
            assert!((a - b).abs() <= 1e-2, "entry {} {key}: {a} vs {b}", w["index"]);
        }
    }
    eprintln!("billboards manifest: worst dimension delta {worst:.6} (tolerance 0.01)");

    let atlas_rel = got["atlas"].as_str().unwrap().replace('\\', "/");
    let decoded = directxtex_native::read_dds_rgba_image(&out.path().join(&atlas_rel)).unwrap();
    let atlas = image::RgbaImage::from_raw(decoded.width, decoded.height, decoded.rgba).unwrap();
    assert_image_matches("atlas", &golden_dir.join("billboard_atlas.png"), &atlas);

    let normal_rel = got["atlas_normal"].as_str().unwrap().replace('\\', "/");
    let golden_normal = golden_dir.join("generated/Textures/Terrain/LODGen/TG2Fo76Trees/TG2Fo76TreesTreeLod_n.dds");
    assert!(std::fs::read(out.path().join(normal_rel)).unwrap() == std::fs::read(golden_normal).unwrap(), "flat-normal DDS bytes");
}

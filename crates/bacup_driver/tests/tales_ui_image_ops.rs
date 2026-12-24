use std::path::PathBuf;

use bacup_driver::tales_ui::image_ops::{align_to_blocks, load_png, merge, Gray, Rgba};
use base64::Engine;
use serde_json::Value;

fn decode(image: &Value) -> Vec<u8> {
    base64::engine::general_purpose::STANDARD.decode(image["b64"].as_str().unwrap()).unwrap()
}

fn size(image: &Value) -> (usize, usize) {
    (image["w"].as_u64().unwrap() as usize, image["h"].as_u64().unwrap() as usize)
}

fn gray(image: &Value) -> Gray {
    let (width, height) = size(image);
    assert_eq!(image["mode"], "L");
    Gray { width, height, data: decode(image) }
}

fn rgba(image: &Value) -> Rgba {
    let (width, height) = size(image);
    match image["mode"].as_str().unwrap() {
        "RGBA" => Rgba { width, height, data: decode(image) },
        "RGB" => Rgba { width, height, data: decode(image).chunks_exact(3).flat_map(|p| [p[0], p[1], p[2], 255]).collect() },
        mode => panic!("unexpected mode {mode}"),
    }
}

fn bbox(value: &Value) -> Option<(usize, usize, usize, usize)> {
    value.as_array().map(|v| {
        let n = |i: usize| v[i].as_u64().unwrap() as usize;
        (n(0), n(1), n(2), n(3))
    })
}

fn lut(case: &Value) -> [u8; 256] {
    let mut table = [0u8; 256];
    for (slot, value) in table.iter_mut().zip(case["lut"].as_array().unwrap()) {
        *slot = value.as_u64().unwrap() as u8;
    }
    table
}

fn pixel_equal(label: &str, got: (usize, usize, &[u8]), want: &Value) {
    assert_eq!((got.0, got.1), size(want), "{label}: size");
    assert!(got.2 == decode(want).as_slice(), "{label}: pixels differ");
}

fn white_cell(mask: &Gray) -> Rgba {
    let mask = mask.thumbnail(224, 224);
    let mut coverage = Gray::new(256, 256);
    coverage.paste(&mask, (((256 - mask.width) / 2) as i64, ((256 - mask.height) / 2) as i64));
    let mut cell = Rgba::new(256, 256, [255, 255, 255, 0]);
    cell.putalpha(&coverage);
    cell
}

#[test]
fn pillow_cases_are_pixel_equal() {
    let dir = std::env::var_os("MK_PARITY_DIR").map(PathBuf::from).unwrap_or_default();
    let file = dir.join("b5/cases/image_ops/cases.json");
    if dir.as_os_str().is_empty() || !file.exists() {
        eprintln!("MK_PARITY_DIR unset or cases missing; skipping");
        return;
    }
    let cases: Vec<Value> = serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap();
    let mut counts = std::collections::BTreeMap::<String, usize>::new();
    for (index, case) in cases.iter().enumerate() {
        let op = case["op"].as_str().unwrap();
        let label = format!("{op}#{index}");
        match op {
            "thumbnail_l" => {
                let size = case["size"].as_array().unwrap();
                let out = gray(&case["in"]).thumbnail(size[0].as_u64().unwrap() as usize, size[1].as_u64().unwrap() as usize);
                pixel_equal(&label, (out.width, out.height, &out.data), &case["out"]);
            }
            "convert_l" => {
                let out = rgba(&case["in"]).to_l();
                pixel_equal(&label, (out.width, out.height, &out.data), &case["out"]);
            }
            "multiply" => {
                let out = gray(&case["in"]).multiply(&gray(&case["in2"]));
                pixel_equal(&label, (out.width, out.height, &out.data), &case["out"]);
            }
            "point" => {
                let out = gray(&case["in"]).point(&lut(case));
                pixel_equal(&label, (out.width, out.height, &out.data), &case["out"]);
            }
            "getbbox" => assert_eq!(gray(&case["in"]).bbox(), bbox(&case["bbox"]), "{label}"),
            "getbbox_alpha" => assert_eq!(rgba(&case["in"]).alpha_bbox(), bbox(&case["bbox"]), "{label}"),
            "paste" => {
                let at = case["offset"].as_array().unwrap();
                let at = (at[0].as_i64().unwrap(), at[1].as_i64().unwrap());
                if case["in"]["mode"] == "L" {
                    let mut dst = gray(&case["in"]);
                    dst.paste(&gray(&case["in2"]), at);
                    pixel_equal(&label, (dst.width, dst.height, &dst.data), &case["out"]);
                } else {
                    let mut dst = rgba(&case["in"]);
                    dst.paste(&rgba(&case["in2"]), at);
                    pixel_equal(&label, (dst.width, dst.height, &dst.data), &case["out"]);
                }
            }
            "align_to_blocks" => {
                let out = align_to_blocks(&rgba(&case["in"]), case["pad"].as_bool().unwrap());
                pixel_equal(&label, (out.width, out.height, &out.data), &case["out"]);
            }
            "icon_cells" => {
                let icon = rgba(&case["in"]);
                let (alpha, luma) = (icon.channel(3), icon.to_l());
                let mut cells = vec![white_cell(&alpha)];
                for band in 0..4u8 {
                    let limits = [0.12f64, 0.68, 0.93];
                    let mut table = [0u8; 256];
                    for (value, slot) in table.iter_mut().enumerate() {
                        let found = limits.iter().filter(|l| value as f64 / 255.0 >= **l).count() as u8;
                        *slot = if found == band { 255 } else { 0 };
                    }
                    cells.push(white_cell(&luma.point(&table).multiply(&alpha)));
                }
                for (got, want) in cells.iter().zip(case["out"].as_array().unwrap()) {
                    pixel_equal(&label, (got.width, got.height, &got.data), want);
                }
            }
            other => panic!("unknown op {other}"),
        }
        *counts.entry(op.to_string()).or_default() += 1;
    }
    eprintln!("pixel-equal cases: {counts:?}");
}

#[test]
fn png_load_and_channel_merge_round_trip() {
    let mut png = Vec::new();
    image::RgbaImage::from_raw(2, 1, vec![10, 20, 30, 40, 50, 60, 70, 80])
        .unwrap()
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .unwrap();
    let loaded = load_png(&png).unwrap();
    let rebuilt = merge(&loaded.channel(0), &loaded.channel(1), &loaded.channel(2), &loaded.channel(3));
    assert_eq!(loaded, rebuilt);
    assert_eq!(loaded.data, vec![10, 20, 30, 40, 50, 60, 70, 80]);
}

#[test]
fn write_ui_dds_aligns_and_forces_dds_suffix() {
    let dir = tempfile::tempdir().unwrap();
    let image = Rgba::new(5, 6, [200, 100, 50, 255]);
    let path = bacup_driver::tales_ui::image_ops::write_ui_dds(&image, &dir.path().join("sub/art.png"), true).unwrap();
    assert_eq!(path, dir.path().join("sub/art.dds"));
    let decoded = bacup_driver::tales_ui::image_ops::load_dds(&path).unwrap();
    assert_eq!((decoded.width, decoded.height), (8, 8));
}

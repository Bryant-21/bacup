//! Offline power-armor icon catalog: renders each piece's NIF front view into FusionHUD's format-v2 catalog,
//! keyed to the converted ARMOs by Tales' power-armor keyword rule.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use item_icons::geometry::{IDENTITY, Matrix, array, local, member, number, point, transform};
use item_icons::ui_icon::front_view as render_front;
use nif_core_native::model::NifFile;
use serde_json::{Map, Value};

use crate::tales_ui::image_ops::Gray;
use crate::tales_ui::hud_source::invalid;
use crate::tales_ui::Result;

const MODELS: &[u8] = include_bytes!("../../resources/power_armor_icon_models.json");
/// FusionHUD reads every format-v2 catalog in this folder.
pub const CATALOG: &str = "F4SE/Plugins/FusionHUD/icons/fo76_power_armor.json";
const KEYWORD_PREFIX: &str = "dn_PowerArmor_";
const SIZE: usize = 128;
const FULL: usize = SIZE * 2;
// Tales' kLineAlpha: detail lines are cut into an opaque silhouette rather than drawn over a faint fill.
const LINE_ALPHA: u8 = 40;

type Triangles = Vec<[[f64; 3]; 3]>;
type Mask = Vec<bool>;
type Alpha = Vec<u8>;

fn model_triangles(path: &Path) -> Result<Triangles> {
    let nif = NifFile::load(path).or_else(|e| invalid(format!("{}: {e}", path.display())))?;
    let mut result = Vec::new();
    visit(&nif, 0, IDENTITY, &mut HashSet::new(), &mut result);
    Ok(result)
}

fn visit(nif: &NifFile, id: i64, parent: Matrix, visited: &mut HashSet<i64>, result: &mut Triangles) {
    if id < 0 || !visited.insert(id) {
        return;
    }
    let Some(block) = nif.get_block(id as usize) else { return };
    let matrix = transform(parent, local(block));
    let vertices = array(block.get_field("Vertex Data"));
    let faces = array(block.get_field("Triangles"));
    if !vertices.is_empty() && !faces.is_empty() {
        let points: Vec<[f64; 3]> = vertices
            .iter()
            .map(|v| {
                let [x, y, z] = point(member(v, "Vertex"));
                std::array::from_fn(|r| z.mul_add(matrix[r][2], y.mul_add(matrix[r][1], x * matrix[r][0])) + matrix[r][3])
            })
            .collect();
        for face in faces {
            result.push(["v1", "v2", "v3"].map(|key| points[number(member(face, key), 0.) as usize]));
        }
    }
    for child in array(block.get_field("Children")) {
        visit(nif, child.as_i64(), matrix, visited, result);
    }
}

fn map_points(triangles: &Triangles, f: impl Fn([f64; 3]) -> [f64; 3]) -> Triangles {
    triangles.iter().map(|t| t.map(&f)).collect()
}

fn rotated(rotation: &[[f64; 3]; 3], p: [f64; 3]) -> [f64; 3] {
    rotation.map(|row| row[0] * p[0] + row[1] * p[1] + row[2] * p[2])
}

fn turned(triangles: &Triangles, degrees: f64) -> Triangles {
    let (s, c) = (degrees.to_radians().sin(), degrees.to_radians().cos());
    let rotation = [[c, -s, 0.], [s, c, 0.], [0., 0., 1.]];
    map_points(triangles, |p| rotated(&rotation, p))
}

fn pitched(triangles: &Triangles, degrees: f64) -> Triangles {
    let (s, c) = (degrees.to_radians().sin(), degrees.to_radians().cos());
    let rotation = [[1., 0., 0.], [0., c, -s], [0., s, c]];
    map_points(triangles, |p| rotated(&rotation, p))
}

// A camera in front of a piece (+y) sees the wearer's right (+x) on its left; front_view draws +x rightward.
fn facing_front(triangles: &Triangles) -> Triangles {
    map_points(triangles, |p| [-p[0], p[1], p[2]])
}

struct View {
    covered: Mask,
    depth: Vec<f64>,
    normals: Vec<[f64; 3]>,
}

fn front_view(triangles: &Triangles) -> Result<View> {
    let bytes: Vec<u8> = triangles.iter().flatten().flatten().flat_map(|v| v.to_le_bytes()).collect();
    let (covered, depth, normals) = render_front(&bytes).or_else(|error| invalid(error.to_string()))?;
    let floats = |data: &[u8]| -> Vec<f64> { data.chunks_exact(8).map(|b| f64::from_le_bytes(b.try_into().unwrap())).collect() };
    let normals = floats(&normals).chunks_exact(3).map(|n| [n[0], n[1], n[2]]).collect();
    Ok(View { covered: covered.iter().map(|&c| c != 0).collect(), depth: floats(&depth), normals })
}

/// `np.rint(alpha.reshape(S, 2, S, 2).mean(axis=(1, 3)))`: halves round to even.
fn halved(alpha: &[u8]) -> Alpha {
    let mut out = Vec::with_capacity(SIZE * SIZE);
    for y in 0..SIZE {
        for x in 0..SIZE {
            let sum: u32 = [(0, 0), (0, 1), (1, 0), (1, 1)].iter().map(|(dy, dx)| alpha[(2 * y + dy) * FULL + 2 * x + dx] as u32).sum();
            let (q, r) = (sum / 4, sum % 4);
            out.push((if r > 2 || (r == 2 && q % 2 == 1) { q + 1 } else { q }) as u8);
        }
    }
    out
}

fn front_icon(view: &View) -> Alpha {
    let mut lines = vec![false; FULL * FULL];
    for (dx, dy) in [(2isize, 0isize), (-2, 0), (0, 2), (0, -2)] {
        for y in 0..FULL {
            for x in 0..FULL {
                let here = y * FULL + x;
                let there = (y as isize + dy).rem_euclid(FULL as isize) as usize * FULL + (x as isize + dx).rem_euclid(FULL as isize) as usize;
                if !view.covered[there] {
                    continue;
                }
                let (n, m) = (view.normals[here], view.normals[there]);
                let difference = view.depth[there] - view.depth[here];
                let (fx, fy) = (dx as f64, dy as f64);
                let plane = |n: [f64; 3]| (difference * n[2] + fx * n[0] + fy * n[1]).abs() > 4.;
                let dot = n[0] * m[0] + n[1] * m[1] + n[2] * m[2];
                if dot < 0.85 || (plane(n) && plane(m)) {
                    lines[here] = true;
                }
            }
        }
    }
    let full: Vec<u8> = (0..FULL * FULL).map(|i| if !view.covered[i] { 0 } else if lines[i] { LINE_ALPHA } else { 255 }).collect();
    halved(&full)
}

fn rotated_clockwise(image: &[u8]) -> Alpha {
    (0..SIZE * SIZE).map(|k| image[(SIZE - 1 - k % SIZE) * SIZE + k / SIZE]).collect()
}

/// Tales' `ArmorKey`: only `dn_PowerArmor_*` keywords count; an ARMO takes the first entry (catalog order) whose family
/// keyword it has and, when the entry names a piece, also `dn_PowerArmor_<piece>`.
fn matched_forms(entries: &[(String, String, usize)], armors: &[(String, Vec<String>)]) -> item_icons::Forms {
    let mut forms = item_icons::Forms::new();
    for (form, keywords) in armors {
        let has = |name: &str| keywords.iter().any(|k| k.starts_with(KEYWORD_PREFIX) && k == name);
        let found = entries
            .iter()
            .find(|(keyword, piece, _)| has(keyword) && (piece.is_empty() || has(&format!("{KEYWORD_PREFIX}{piece}"))));
        if let (Some((_, _, icon)), Some((object, plugin))) = (found, form.split_once(':')) {
            forms.entry(plugin.to_string()).or_default().insert(object.to_string(), *icon);
        }
    }
    forms
}

/// `masters` are read for their keywords.
pub fn generate(source_root: &Path, mod_root: &Path, plugin: &str, masters: &[PathBuf]) -> Result<PathBuf> {
    let models: Vec<Map<String, Value>> = serde_json::from_slice(MODELS).or_else(|e| invalid(e.to_string()))?;
    let (mut icons, mut shared, mut entries, mut missing) = (Vec::new(), HashMap::new(), Vec::new(), Vec::new());
    let mut fronts: HashMap<(PathBuf, u64, u64), Alpha> = HashMap::new();
    for entry in models {
        let text = |key: &str| entry.get(key).and_then(Value::as_str).unwrap_or_default().to_string();
        let model = source_root.join("Meshes").join(text("model"));
        if !source_vfs::is_file(&model) {
            missing.push(format!("{}:{}", text("keyword"), text("piece")));
            continue;
        }
        let yaw = entry.get("yaw").and_then(Value::as_f64).unwrap_or(0.);
        let pitch = entry.get("pitch").and_then(Value::as_f64).unwrap_or(0.);
        let key = (model.clone(), yaw.to_bits(), pitch.to_bits());
        if !fronts.contains_key(&key) {
            // A ground model authored facing sideways names the turn about its vertical axis that faces it forward;
            // one lying down also names the tip about its left-right axis that stands it up.
            let triangles = facing_front(&pitched(&turned(&model_triangles(&model)?, yaw), pitch));
            let mut alpha = front_icon(&front_view(&triangles)?);
            // Ground models lie on their side; limbs read better standing.
            if !matches!(text("piece").as_str(), "Helmet" | "Torso")
                && let Some((left, top, right, bottom)) = (Gray { width: SIZE, height: SIZE, data: alpha.clone() }).bbox()
                && right - left > bottom - top
            {
                alpha = rotated_clockwise(&alpha);
            }
            fronts.insert(key.clone(), alpha);
        }
        let mut alpha = fronts[&key].clone();
        // Some families ship one ground mesh for both sides; the other side is its mirror image.
        if entry.get("mirror").and_then(Value::as_bool).unwrap_or(false) {
            alpha.chunks_exact_mut(SIZE).for_each(|row| row.reverse());
        }
        let icon = item_icons::add_icon(&mut icons, &mut shared, "front", &alpha).or_else(|e| invalid(e.to_string()))?;
        entries.push((text("keyword"), text("piece"), icon));
    }
    let mut plugins: Vec<String> = masters.iter().map(|p| p.to_string_lossy().into_owned()).collect();
    plugins.push(mod_root.join(plugin).to_string_lossy().into_owned());
    let armors = item_icons::records::armor_keywords(&plugins, plugin).or_else(|e| invalid(e.to_string()))?;
    let forms = matched_forms(&entries, &armors);
    let output = mod_root.join(CATALOG);
    let catalog = item_icons::v2_catalog(icons, &forms, &item_icons::Forms::new());
    item_icons::write_json(&output, &catalog, false).or_else(|e| invalid(e.to_string()))?;
    log::info!(
        "Generated {} offline power armor icons for {} pieces and {} forms; missing {:?}",
        catalog["icons"].as_array().map_or(0, Vec::len),
        entries.len(),
        forms.values().map(|f| f.len()).sum::<usize>(),
        missing
    );
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn halved_rounds_half_to_even() {
        let mut full = vec![0u8; FULL * FULL];
        for (i, v) in [(0, 1), (1, 1), (2, 3), (3, 3)] {
            full[i] = v;
        }
        let out = halved(&full);
        assert_eq!((out[0], out[1]), (0, 2));
    }

    #[test]
    fn armors_take_the_first_entry_whose_family_and_piece_keywords_match() {
        let entry = |keyword: &str, piece: &str, icon| (keyword.to_string(), piece.to_string(), icon);
        let entries = [
            entry("dn_PowerArmor_T65", "Helmet", 0),
            entry("dn_PowerArmor_T65", "", 1),
            entry("dn_PowerArmor_X01", "Helmet", 2),
            entry("dn_PowerArmor_X01", "Helmet", 3),
        ];
        let armor = |form: &str, keywords: &[&str]| (form.to_string(), keywords.iter().map(|k| k.to_string()).collect());
        let armors = [
            armor("000001:SeventySix.esm", &["dn_PowerArmor_T65", "dn_PowerArmor_Helmet"]),
            armor("000002:SeventySix.esm", &["dn_PowerArmor_T65", "dn_PowerArmor_LeftArm"]),
            armor("000003:SeventySix.esm", &["dn_PowerArmor_X01", "dn_PowerArmor_Helmet"]),
            armor("000004:SeventySix.esm", &["dn_PowerArmor_X01", "ma_PowerArmor_Helmet"]),
            armor("000005:SeventySix.esm", &["dn_PowerArmor_Helmet"]),
        ];
        let forms = matched_forms(&entries, &armors);
        assert_eq!(serde_json::json!(forms), serde_json::json!({"SeventySix.esm": {"000001": 0, "000002": 1, "000003": 2}}));
    }
}

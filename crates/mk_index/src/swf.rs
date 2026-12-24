//! `<game>_swf_shapes.db`: every vector shape of the VaultBoy/quest SWFs under `Interface/`,
//! with an SVG preview and the encoded geometry the library panel places back into documents.

use std::fs;
use std::path::{Path, PathBuf};

use rusqlite::{Connection, params};
use swf_native::library_assets::encoded_geometry;
use swf_native::parser::parse_swf_file;
use swf_native::shapes::{ShapeDef, ShapeRecord};
use swf_native::svg_io::shape_to_svg;

use crate::pyjson;

pub type Log<'a> = &'a dyn Fn(&str);
pub type SwfResult<T> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const CREATE_TABLES_DDL: &str = "
CREATE TABLE IF NOT EXISTS shapes (
    id          INTEGER PRIMARY KEY,
    name        TEXT,
    source_swf  TEXT,
    source_tag  INTEGER,
    bounds      TEXT,
    fill_colors TEXT,
    path_count  INTEGER,
    shape_data  BLOB,
    svg_preview TEXT,
    tags        TEXT,
    user_added  INTEGER DEFAULT 0
);
CREATE VIRTUAL TABLE IF NOT EXISTS shapes_fts USING fts5(
    name, tags, source_swf, content=shapes, content_rowid=id
);
";

const TWIPS_PER_PIXEL: f64 = 20.0;
const PREVIEW_BACKGROUND: &str = "#333333";

const CATEGORY_RULES: [(&str, &str); 9] = [
    ("components/vaultboys/perks", "Perk"),
    ("components/vaultboys/special", "SPECIAL"),
    ("components/vaultboys/dlc", "DLC Perk"),
    ("components/vaultboys", "Perk"),
    ("components/quest vault boys", "Quest"),
    ("quest animations", "Quest"),
    ("components/faction vault boys", "Faction"),
    ("components/magazine perks", "Magazine"),
    ("components/conditionclips", "Condition"),
];

fn dir_name(p: &Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

/// `(category, subcategory)` of a SWF by its path under the Interface root.
pub fn classify_swf(swf_path: &Path, interface_root: &Path) -> (String, String) {
    let parent = swf_path.parent().unwrap_or(swf_path);
    let Ok(rel) = swf_path.strip_prefix(interface_root) else {
        return ("Other".into(), dir_name(parent));
    };
    let rel_lower = rel.to_string_lossy().replace('\\', "/").to_lowercase();
    for (pattern, category) in CATEGORY_RULES {
        if rel_lower.contains(pattern) {
            let mut sub = dir_name(parent);
            if sub.eq_ignore_ascii_case("swf") {
                sub = dir_name(parent.parent().unwrap_or(parent));
            }
            return (category.into(), sub);
        }
    }
    ("UI".into(), dir_name(parent))
}

fn collect_swf_dirs(interface_root: &Path) -> std::io::Result<Vec<PathBuf>> {
    let c = interface_root.join("Components");
    let mut roots: Vec<PathBuf> = ["VaultBoys", "Quest Vault Boys", "Faction Vault boys", "Magazine perks", "ConditionClips"]
        .iter()
        .map(|d| c.join(d))
        .collect();
    let mut quest_dirs: Vec<PathBuf> = fs::read_dir(interface_root)?
        .flatten()
        .filter(|e| {
            let n = e.file_name().to_string_lossy().to_lowercase();
            source_vfs::is_dir(&e.path()) && n.contains("quest") && n.contains("animation")
        })
        .map(|e| e.path())
        .collect();
    quest_dirs.sort_by_key(|p| dir_name(p).to_lowercase());
    roots.extend(quest_dirs);
    Ok(roots.into_iter().filter(|d| source_vfs::is_dir(&d)).collect())
}

fn walk_swfs(dir: &Path, out: &mut Vec<PathBuf>) -> std::io::Result<()> {
    for entry in fs::read_dir(dir)?.flatten() {
        let path = entry.path();
        if source_vfs::is_dir(&path) {
            walk_swfs(&path, out)?;
        } else if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("swf")) {
            out.push(path);
        }
    }
    Ok(())
}

fn sort_key(p: &Path) -> Vec<String> {
    p.components().map(|c| c.as_os_str().to_string_lossy().to_lowercase()).collect()
}

fn fill_hexes(shape: &ShapeDef) -> Vec<String> {
    shape.fill_styles.iter().filter_map(|fs| fs.color.map(|c| c.to_hex())).collect()
}

fn opt_int(v: Option<i64>) -> String {
    v.map_or("null".into(), |n| n.to_string())
}

fn bounds_json(shape: &ShapeDef) -> String {
    pyjson::list(&shape.bounds_px(), |v| pyjson::float_repr(*v))
}

/// The `shape_data` blob: library-v2 tag geometry plus the flat record list older readers use.
fn serialize_shape_records(shape: &ShapeDef) -> Result<Vec<u8>, String> {
    let geometry = encoded_geometry(shape)?.to_json();
    let geometry_body = geometry.trim_start_matches('{').trim_end_matches('}');
    let records = pyjson::list(&shape.records, |r| match r {
        ShapeRecord::Style(sc) => format!(
            "{{\"type\": \"sc\", \"move\": {}, \"dx\": {}, \"dy\": {}, \"fill0\": {}, \"fill1\": {}}}",
            sc.has_move(),
            opt_int(sc.move_x),
            opt_int(sc.move_y),
            opt_int(sc.fill0),
            opt_int(sc.fill1)
        ),
        ShapeRecord::Straight { dx, dy } => format!("{{\"type\": \"se\", \"dx\": {dx}, \"dy\": {dy}}}"),
        ShapeRecord::Curved { cx, cy, ax, ay } => {
            format!("{{\"type\": \"ce\", \"cx\": {cx}, \"cy\": {cy}, \"ax\": {ax}, \"ay\": {ay}}}")
        }
        ShapeRecord::End => "{\"type\": \"end\"}".into(),
    });
    let colored: Vec<_> = shape.fill_styles.iter().filter(|f| f.color.is_some()).collect();
    let fills = pyjson::list(&colored, |f| {
        format!(
            "{{\"color\": {}, \"type\": {}}}",
            pyjson::string(&f.color.map(|c| c.to_hex()).unwrap_or_default()),
            f.fill_type
        )
    });
    Ok(format!(
        "{{{geometry_body}, \"records\": {records}, \"fill_styles\": {fills}, \"bounds\": {}}}",
        bounds_json(shape)
    )
    .into_bytes())
}

/// `<db_dir>/<game>_swf_shapes.db` from `<extracted_dir>/Interface`.
pub fn build_game_db(game: &str, extracted_dir: Option<&Path>, db_dir: &Path, log: Log) -> SwfResult<usize> {
    let profile = mk_core::game_profiles::get_profile(game).ok_or_else(|| format!("Invalid --game '{game}'"))?;
    let extracted = extracted_dir.ok_or_else(|| format!("{} is not set", profile.env_var_name))?;
    let interface = extracted.join("Interface");
    if !source_vfs::is_dir(&interface) {
        return Err(format!("Interface directory not found: {}", interface.display()).into());
    }
    build_db(&interface, &db_dir.join(format!("{game}_swf_shapes.db")), log)
}

/// Index every shape of the scanned SWF directories under `interface_root` into a fresh `db_path`.
pub fn build_db(interface_root: &Path, db_path: &Path, log: Log) -> SwfResult<usize> {
    let scan_dirs = collect_swf_dirs(interface_root)?;
    let mut swf_files = Vec::new();
    for dir in &scan_dirs {
        let mut found = Vec::new();
        walk_swfs(dir, &mut found)?;
        found.sort_by_key(|p| sort_key(p));
        swf_files.extend(found);
    }
    if swf_files.is_empty() {
        log(&format!("No SWF files found under {}", interface_root.display()));
        return Ok(0);
    }
    log(&format!("Found {} SWF files across {} directories", swf_files.len(), scan_dirs.len()));

    if let Some(parent) = db_path.parent() {
        fs::create_dir_all(parent)?;
    }
    if source_vfs::exists(db_path) {
        fs::remove_file(db_path)?;
    }
    let mut conn = Connection::open(db_path)?;
    conn.execute_batch(CREATE_TABLES_DDL)?;
    let tx = conn.transaction()?;
    let mut insert = tx.prepare(
        "INSERT INTO shapes (name, source_swf, source_tag, bounds, fill_colors, path_count, shape_data, svg_preview, tags, user_added)          VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 0)",
    )?;
    let mut total = 0usize;
    for (idx, swf_path) in swf_files.iter().enumerate() {
        let doc = match parse_swf_file(swf_path) {
            Ok(d) => d,
            Err(e) => {
                log(&format!("Failed to parse {}: {e}", dir_name(swf_path)));
                continue;
            }
        };
        let (category, subcategory) = classify_swf(swf_path, interface_root);
        let tags = if subcategory != category { format!("{category}/{subcategory}") } else { category };
        let stem = swf_path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();

        for (shape_id, shape) in &doc.shapes {
            let svg = shape_to_svg(shape, 1.0 / TWIPS_PER_PIXEL, Some(PREVIEW_BACKGROUND));
            let path_count = shape.records.iter().filter(|r| matches!(r, ShapeRecord::Style(sc) if sc.has_move())).count();
            let blob = serialize_shape_records(shape).unwrap_or_default();
            insert.execute(params![
                format!("{stem}_shape{shape_id}"),
                dir_name(swf_path),
                i64::from(*shape_id),
                bounds_json(shape),
                pyjson::list(&fill_hexes(shape), |h| pyjson::string(h)),
                path_count as i64,
                blob,
                svg,
                tags,
            ])?;
            total += 1;
        }
        if (idx + 1) % 10 == 0 {
            log(&format!("  {}/{} files - {total} shapes...", idx + 1, swf_files.len()));
        }
    }
    drop(insert);
    tx.execute_batch("INSERT INTO shapes_fts(shapes_fts) VALUES('rebuild')")?;
    tx.commit()?;
    log(&format!("Indexed {total} shapes from {} SWF files", swf_files.len()));
    Ok(total)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classify_swf_assigns_category() {
        let root = Path::new("/game/Interface");
        for (path, expected) in [
            ("Components/VaultBoys/Perks/Test.swf", "Perk"),
            ("Components/VaultBoys/SPECIAL/Test.swf", "SPECIAL"),
            ("Components/Quest Vault Boys/Act 1 Quest/Test.swf", "Quest"),
            ("Components/Faction Vault boys/Minutemen/Test.swf", "Faction"),
            ("Components/Magazine perks/Test.swf", "Magazine"),
            ("Components/ConditionClips/Test.swf", "Condition"),
            ("99439_DLC04 Quest animations/SWF/Test.swf", "Quest"),
            ("Components/VaultBoys/DLC04/Test.swf", "DLC Perk"),
        ] {
            assert_eq!(classify_swf(&root.join(path), root).0, expected, "{path}");
        }
    }

    #[test]
    fn swf_subfolder_uses_grandparent_as_subcategory() {
        let root = Path::new("/game/Interface");
        let (_, sub) = classify_swf(&root.join("99439_DLC04 Quest animations/SWF/Test.swf"), root);
        assert_eq!(sub, "99439_DLC04 Quest animations");
    }

    #[test]
    fn serialized_shape_matches_library_v2_layout() {
        use swf_native::shapes::StyleChange;
        use swf_native::types::{FillStyle, Rgba};
        let shape = ShapeDef {
            shape_id: 1,
            bounds: [0, 0, 2000, 1000],
            fill_styles: vec![FillStyle::solid(Rgba::new(255, 255, 255, 255))],
            line_styles: vec![],
            records: vec![
                ShapeRecord::Style(StyleChange { move_x: Some(0), move_y: Some(0), fill1: Some(1), ..Default::default() }),
                ShapeRecord::Straight { dx: 2000, dy: 0 },
                ShapeRecord::Straight { dx: 0, dy: 1000 },
                ShapeRecord::Straight { dx: -2000, dy: 0 },
                ShapeRecord::Straight { dx: 0, dy: -1000 },
                ShapeRecord::End,
            ],
            shape_version: 1,
            edge_bounds: None,
            shape_flags: 0,
        };
        let json: serde_json::Value = serde_json::from_slice(&serialize_shape_records(&shape).unwrap()).unwrap();
        assert_eq!(json["format"], "swf-library-v2");
        assert_eq!(json["records"][0]["fill0"], serde_json::Value::Null);
        assert_eq!(json["records"][0]["move"], true);
        assert_eq!(json["fill_styles"][0]["color"], "#ffffff");
        assert_eq!(json["bounds"], serde_json::json!([0.0, 0.0, 100.0, 50.0]));
    }
}

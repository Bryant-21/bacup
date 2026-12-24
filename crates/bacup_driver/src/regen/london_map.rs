//! Every London world with its own Pip-Boy map (WRLD ICON + MNAM) gets `F4SE/Plugins/FusionMap/maps/<id>/map.json`: its
//! title, native discovery (London's markers are FO4 map markers) and London's Pip-Boy projection. No image: FusionMap's
//! default is London's own map texture (the WRLD ICON). Worlds that borrow a parent's map (WNAM + UseMapData) follow
//! their parent.

use std::path::{Path, PathBuf};

use bsarchive_native::archive_api::ArchiveReader;
use serde_json::{Value, json};

use crate::assets::skyrim_papyrus::cp1252_char;
use crate::catalogs::source::Plugin;

pub const MAPS: &str = "F4SE/Plugins/FusionMap/maps";
const CELL: f64 = 4096.0;
// pipboy_mappage.swf WorldMapHolder's default gutters (FO4's and London's): the MNAM corners land this far inside
// the texture, as fractions of its width/height.
const GUTTER_LEAD: f64 = 55.0 / 2048.0;
const GUTTER_TRAIL: f64 = 58.0 / 2048.0;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct World {
    pub editor_id: String,
    pub title: String,
    pub icon: String,
    /// MNAM `nwCellX, nwCellY, seCellX, seCellY`.
    pub cells: [i16; 4],
}

/// London's Pip-Boy projection as a FusionMap `frame`. The engine hands the swf the MNAM corners (`cell * 4096`, no
/// +1: `PipboyMapData::UpdateWorldMapExtents`) and the swf draws them inside its gutters. FusionMap's frame spans
/// `nwCell*4096 .. (seCell+1)*4096` (X) and `seCell*4096 .. (nwCell+1)*4096` (Y), hence the -1s.
/// The engine also scales a parentless world's markers by its ONAM scale (St Paul's 0.5, Bank of England 0.3), which
/// bunches London's own markers. London's map art follows the unscaled frame, so the packs do too.
pub fn calibration(world: &World, width: f64, height: f64) -> Value {
    let [nw_x, nw_y, se_x, se_y] = world.cells;
    json!({
        "mode": "frame",
        "nwCellX": nw_x, "nwCellY": nw_y - 1, "seCellX": se_x - 1, "seCellY": se_y,
        "x0": width * GUTTER_LEAD, "y0": height * GUTTER_LEAD,
        "x1": width * (1.0 - GUTTER_TRAIL), "y1": height * (1.0 - GUTTER_TRAIL),
    })
}

pub fn manifest(world: &World, width: f64, height: f64) -> Value {
    let title = if world.title.is_empty() { &world.editor_id } else { &world.title };
    json!({
        "worldspace": world.editor_id,
        "title": title.to_uppercase(),
        "discovery": "native",
        "calibration": calibration(world, width, height),
    })
}

fn texture_key(icon: &str) -> String {
    let key = icon.replace('\\', "/").trim_start_matches('/').to_lowercase();
    if key.starts_with("textures/") { key } else { format!("textures/{key}") }
}

fn dds_size(header: &[u8]) -> Option<(u32, u32)> {
    let word = |at: usize| header.get(at..at + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
    (header.starts_with(b"DDS ")).then_some(())?;
    Some((word(16)?, word(12)?))
}

fn text(data: &[u8]) -> String {
    data.split(|b| *b == 0).next().unwrap_or_default().iter().map(|b| cp1252_char(*b)).collect::<String>().trim().to_owned()
}

/// The plugin's own worlds with a map of their own (ICON + an MNAM box).
fn worlds(plugin: &Path) -> Result<Vec<World>, String> {
    let plugin = Plugin::load(plugin, "fo4").map_err(|e| e.to_string())?;
    let mut worlds = Vec::new();
    for (_, editor_id, _, _, raw) in plugin.index_rows("WRLD").map_err(|e| e.to_string())? {
        if raw >> 24 == 0 {
            continue; // Fallout4.esm's worlds (decouple dropped London's overrides of them)
        }
        let mut world = World { editor_id, ..World::default() };
        let mut cells = None;
        for (sig, data) in plugin.subrecords(raw).map_err(|e| e.to_string())? {
            match sig.as_str() {
                "FULL" => world.title = text(&data),
                "ICON" => world.icon = text(&data),
                "MNAM" if data.len() >= 16 => {
                    cells = Some([8, 10, 12, 14].map(|at| i16::from_le_bytes([data[at], data[at + 1]])));
                }
                _ => {}
            }
        }
        if let Some(cells) = cells.filter(|[nw_x, nw_y, se_x, se_y]| se_x > nw_x && nw_y > se_y && !world.icon.is_empty()) {
            world.cells = cells;
            worlds.push(world);
        }
    }
    Ok(worlds)
}

/// Returns the summary line.
pub fn write_packs(plugin: &Path, source_data: &Path, output_root: &Path) -> Result<String, String> {
    let mut archives: Vec<PathBuf> = std::fs::read_dir(source_data)
        .map_err(|e| format!("{}: {e}", source_data.display()))?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("LondonWorldSpace - Textures") && n.ends_with(".ba2")))
        .collect();
    archives.sort();
    let archives = archives.iter().map(|path| ArchiveReader::open(path).map_err(|e| format!("{}: {e}", path.display()))).collect::<Result<Vec<_>, _>>()?;
    let (mut written, mut skipped) = (Vec::new(), Vec::new());
    for world in worlds(plugin)? {
        let key = texture_key(&world.icon);
        let Some((width, height)) = archives.iter().find_map(|archive| archive.read_head(&key, 128).ok().as_deref().and_then(dds_size)) else {
            skipped.push(format!("{} ({key} not found)", world.editor_id));
            continue;
        };
        let pack = output_root.join(MAPS).join(world.editor_id.to_lowercase());
        std::fs::create_dir_all(&pack).map_err(|e| format!("{}: {e}", pack.display()))?;
        let text = serde_json::to_string_pretty(&manifest(&world, f64::from(width), f64::from(height))).map_err(|e| e.to_string())?;
        std::fs::write(pack.join("map.json"), text + "\n").map_err(|e| format!("{}: {e}", pack.display()))?;
        written.push(world.editor_id);
    }
    if written.is_empty() {
        return Err(format!("no London worldspace map written (skipped: {skipped:?})"));
    }
    let skipped = if skipped.is_empty() { String::new() } else { format!("; skipped {}", skipped.join(", ")) };
    Ok(format!("{} FusionMap pack(s) under {}: {}{skipped}", written.len(), output_root.join(MAPS).display(), written.join(", ")))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn london() -> World {
        World {
            editor_id: "LondonWorld".into(),
            title: "London".into(),
            icon: "Interface\\Pip-Boy\\LondonWorld.DDS".into(),
            cells: [-30, 30, 30, -30],
        }
    }

    /// FusionMap's frame affine (`maptf::AffineFromCellsFrame` + `AffineWorldToPixel`).
    fn fusionmap_pixel(calibration: &Value, x: f64, y: f64) -> (f64, f64) {
        let get = |key: &str| calibration[key].as_f64().unwrap();
        let (left, right) = (get("nwCellX") * CELL, (get("seCellX") + 1.0) * CELL);
        let (top, bottom) = ((get("nwCellY") + 1.0) * CELL, get("seCellY") * CELL);
        let sx = (get("x1") - get("x0")) / (right - left);
        let sy = (get("y1") - get("y0")) / (top - bottom);
        (get("x0") + (x - left) * sx, get("y0") + (top - y) * sy)
    }

    #[test]
    fn mnam_corners_land_on_the_pipboy_gutters() {
        let c = calibration(&london(), 2048.0, 2048.0);
        assert_eq!(
            c,
            json!({"mode": "frame", "nwCellX": -30, "nwCellY": 29, "seCellX": 29, "seCellY": -30,
                "x0": 55.0, "y0": 55.0, "x1": 1990.0, "y1": 1990.0})
        );
        // pipboy_mappage.swf: NW corner -> gutter, SE corner -> 1 - gutter, linear between
        for (x, y, ex, ey) in [(-122_880.0, 122_880.0, 55.0, 55.0), (122_880.0, -122_880.0, 1990.0, 1990.0), (0.0, 0.0, 1022.5, 1022.5)] {
            let (px, py) = fusionmap_pixel(&c, x, y);
            assert!((px - ex).abs() < 1e-9 && (py - ey).abs() < 1e-9, "({x},{y}) -> ({px},{py})");
        }
    }

    #[test]
    fn texture_keys_and_dds_sizes() {
        assert_eq!(texture_key("Interface\\Pip-Boy\\LondonWorld.DDS"), "textures/interface/pip-boy/londonworld.dds");
        assert_eq!(texture_key("Textures\\Interface\\X.dds"), "textures/interface/x.dds");
        let mut header = b"DDS ".to_vec();
        header.extend([124, 0, 0, 0, 7, 0x10, 0, 0]);
        header.extend(1024u32.to_le_bytes()); // height
        header.extend(2048u32.to_le_bytes()); // width
        assert_eq!(dds_size(&header), Some((2048, 1024)));
        assert_eq!(dds_size(b"PNG"), None);
    }

    /// Real data: `FOLON_DIR=<London install> cargo test -p bacup_driver --lib london_map -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn london_worlds_with_their_own_map() {
        let Ok(dir) = std::env::var("FOLON_DIR") else { return };
        let data = Path::new(&dir).join("Data");
        let temp = tempfile::tempdir().unwrap();
        println!("{}", write_packs(&data.join("LondonWorldSpace.esm"), &data, temp.path()).unwrap());
        let names: Vec<_> = worlds(&data.join("LondonWorldSpace.esm")).unwrap().into_iter().map(|w| w.editor_id).collect();
        assert_eq!(names.len(), 7, "{names:?}");
        assert!(!names.iter().any(|n| n == "DumpWorld" || n == "Commonwealth"), "{names:?}");
    }
}

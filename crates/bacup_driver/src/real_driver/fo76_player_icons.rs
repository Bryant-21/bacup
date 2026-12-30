//! B21_Teams' companion icons (`sCompanionPortraitSource`): copied from the player's own install as 128-pixel PNGs, which
//! B21_Teams reads with WIC. B21_Teams ships none.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub const ICON_DIR: &str = "F4SE/Plugins/B21_Teams/Icons/FO76";
const SIDE: u32 = 128;

/// `textures/<any>/playericons/<name>.dds` -> `<name>.png`, lower case.
fn icon_name(member: &str) -> Option<String> {
    let member = member.replace('\\', "/").to_ascii_lowercase();
    let (folder, file) = member.rsplit_once('/')?;
    let stem = file.strip_suffix(".dds")?;
    (member.starts_with("textures/") && folder.rsplit('/').next() == Some("playericons") && !stem.is_empty())
        .then(|| format!("{stem}.png"))
}

enum Origin {
    Loose(PathBuf),
    Archive(PathBuf, String),
}

/// Every icon in the roots: loose files first (an extracted folder), then each root's BA2s; the first copy of a name wins.
fn find(roots: &[PathBuf]) -> BTreeMap<String, Origin> {
    let mut found = BTreeMap::new();
    for root in roots {
        for file in source_vfs::walk_files(root.join("textures")) {
            let relative = file.strip_prefix(root).unwrap_or(&file).to_string_lossy().replace('\\', "/");
            if let Some(name) = icon_name(&relative) {
                found.entry(name).or_insert(Origin::Loose(file));
            }
        }
    }
    for archive in roots.iter().flat_map(|root| mk_index::extraction::find_archives(root, "ba2")) {
        for member in bsarchive_native::archive_api::list_archive_files(&archive).unwrap_or_default() {
            if let Some(name) = icon_name(&member) {
                found.entry(name).or_insert_with(|| Origin::Archive(archive.clone(), member));
            }
        }
    }
    found
}

fn png(dds: &[u8]) -> Result<Vec<u8>, String> {
    let image = directxtex_native::read_dds_rgba_image_bytes(dds)?;
    let rgba = image::RgbaImage::from_raw(image.width, image.height, image.rgba).ok_or("pixel data does not match the size")?;
    let fitted = image::imageops::resize(&rgba, SIDE, SIDE, image::imageops::FilterType::Lanczos3);
    let mut bytes = Vec::new();
    fitted.write_to(&mut std::io::Cursor::new(&mut bytes), image::ImageFormat::Png).map_err(|error| error.to_string())?;
    Ok(bytes)
}

/// Returns how many icons were written and the ones that could not be read.
pub fn copy(roots: &[PathBuf], deploy: &Path, deployed: &mut Vec<String>) -> std::io::Result<(usize, Vec<String>)> {
    let folder = deploy.join(ICON_DIR);
    let mut written = 0;
    let mut failed = Vec::new();
    for (name, origin) in find(roots) {
        let dds = match &origin {
            Origin::Loose(file) => source_vfs::read(file).map_err(|error| error.to_string()),
            Origin::Archive(archive, member) => bsarchive_native::archive_api::extract_one_impl(archive, member),
        };
        match dds.and_then(|bytes| png(&bytes)) {
            Ok(bytes) => {
                crate::util::named_fs::create_dir_all(&folder)?;
                crate::util::named_fs::write(folder.join(&name), bytes)?;
                deployed.push(format!("{ICON_DIR}/{name}"));
                written += 1;
            }
            Err(error) => failed.push(format!("{name}: {error}")),
        }
    }
    Ok((written, failed))
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    #[test]
    fn only_dds_files_in_a_playericons_folder_under_textures_are_icons() {
        assert_eq!(icon_name("textures/atx/storefront/player/playericons/ATX_PlayerIcon_A.dds").as_deref(), Some("atx_playericon_a.png"));
        assert_eq!(icon_name("Textures\\Babylon\\PlayerIcons\\b.DDS").as_deref(), Some("b.png"));
        assert_eq!(icon_name("textures/playericons/c.dds").as_deref(), Some("c.png"));
        assert_eq!(icon_name("textures/atx/playericons/sub/d.dds"), None);
        assert_eq!(icon_name("interface/playericons/e.dds"), None);
        assert_eq!(icon_name("textures/atx/playericons/f.png"), None);
    }

    #[test]
    fn loose_icons_become_128_pixel_pngs_in_b21_teams_icon_folder_and_the_first_root_wins() {
        let tmp = tempfile::tempdir().unwrap();
        let (first, second, deploy) = (tmp.path().join("extracted"), tmp.path().join("data"), tmp.path().join("deploy"));
        let write = |root: &Path, name: &str, colour: [u8; 4]| {
            let dir = root.join("textures/atx/storefront/player/playericons");
            fs::create_dir_all(&dir).unwrap();
            let rgba: Vec<u8> = colour.iter().copied().cycle().take(256 * 256 * 4).collect();
            directxtex_native::write_dds_rgba_image(&dir.join(name), 256, 256, &rgba, "BC1_UNORM", true).unwrap();
        };
        write(&first, "ATX_PlayerIcon_Red.dds", [255, 0, 0, 255]);
        write(&second, "atx_playericon_red.dds", [0, 0, 255, 255]);
        write(&second, "atx_playericon_green.dds", [0, 255, 0, 255]);
        fs::write(second.join("textures/atx/storefront/player/playericons/broken.dds"), b"not a dds").unwrap();
        let mut deployed = Vec::new();
        let (written, failed) = copy(&[first, second], &deploy, &mut deployed).unwrap();
        assert_eq!(written, 2);
        assert_eq!(failed.len(), 1, "{failed:?}");
        assert_eq!(deployed, [format!("{ICON_DIR}/atx_playericon_green.png"), format!("{ICON_DIR}/atx_playericon_red.png")]);
        let red = image::open(deploy.join(ICON_DIR).join("atx_playericon_red.png")).unwrap().to_rgba8();
        assert_eq!(red.dimensions(), (SIDE, SIDE));
        assert_eq!(red.get_pixel(64, 64).0, [255, 0, 0, 255], "the extracted folder's copy wins");
    }
}

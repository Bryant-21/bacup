use std::path::Path;

use crate::tales_ui::Result;

const FO76_ONLY_PROGRAMS: [&str; 2] = ["nukatapper", "wastelad"];

pub fn copy_fo76_holotape_programs(source_root: &Path, output_data: &Path) -> Result<Vec<String>> {
    let source = source_root.join("programs");
    if !source_vfs::is_dir(&source) {
        return Ok(Vec::new());
    }
    let mut relatives = Vec::new();
    for path in source_vfs::walk_files(&source) {
        let name = path.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
        if FO76_ONLY_PROGRAMS.iter().any(|prefix| name.starts_with(prefix)) {
            relatives.push(path.strip_prefix(&source).unwrap_or(&path).to_path_buf());
        }
    }
    // Windows path order: case-insensitive per component.
    relatives.sort_by_cached_key(|relative| {
        relative.components().map(|part| part.as_os_str().to_string_lossy().to_lowercase()).collect::<Vec<_>>()
    });

    let programs = output_data.join("Programs");
    let mut copied = Vec::with_capacity(relatives.len());
    for relative in relatives {
        let target = programs.join(&relative);
        crate::util::named_fs::create_dir_all(target.parent().unwrap_or(&programs))?;
        crate::util::named_fs::write(&target, crate::util::named_fs::source::read(source.join(&relative))?)?;
        let joined = relative.components().map(|part| part.as_os_str().to_string_lossy()).collect::<Vec<_>>().join("/");
        copied.push(format!("Programs/{joined}"));
    }
    Ok(copied)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    #[test]
    fn copies_only_fo76_only_games_with_their_assets_and_config() {
        let tmp = tempfile::tempdir().unwrap();
        let programs = tmp.path().join("source").join("programs");
        fs::create_dir_all(programs.join("xml")).unwrap();
        for name in [
            "nukatapper.swf",
            "NukaTapperAssets.swf",
            "wasteladmapassets.swf",
            "xml/nukatapperconfig.xml",
            "atomiccommand.swf",
            "fonts_programs.swf",
            "xml/atomiccommandconfig.xml",
        ] {
            fs::write(programs.join(name), name.as_bytes()).unwrap();
        }

        let output = tmp.path().join("data");
        let mut copied = copy_fo76_holotape_programs(&tmp.path().join("source"), &output).unwrap();
        copied.sort();

        assert_eq!(
            copied,
            [
                "Programs/NukaTapperAssets.swf",
                "Programs/nukatapper.swf",
                "Programs/wasteladmapassets.swf",
                "Programs/xml/nukatapperconfig.xml",
            ]
        );
        assert_eq!(source_vfs::read(output.join("Programs/xml/nukatapperconfig.xml")).unwrap(), b"xml/nukatapperconfig.xml");
        assert!(!output.join("Programs/atomiccommand.swf").exists());
    }
}

//! Reads and writes the plugin version kept in the TES4 `SNAM` (description) subrecord.
use std::io::Read;
use std::path::Path;

const TES4_HEADER_LEN: usize = 24;
const TES4_COMPRESSED_FLAG: u32 = 0x0004_0000;

/// Reads the TES4 `SNAM` of a plugin on disk. `None` when the file is missing or has no `SNAM`. Parses only the
/// TES4 record, which is never compressed, so it stays fast on hot UI paths.
pub fn read_plugin_snam(esm_path: &Path) -> Option<String> {
    if !source_vfs::is_file(&esm_path) {
        return None;
    }
    read_plugin_snam_header(esm_path)
}

pub fn read_plugin_snam_header(esm_path: &Path) -> Option<String> {
    let mut file = source_vfs::open(esm_path).ok()?;
    let mut header = [0u8; TES4_HEADER_LEN];
    file.read_exact(&mut header).ok()?;
    if &header[..4] != b"TES4" {
        return None;
    }
    let data_size = u32::from_le_bytes(header[4..8].try_into().unwrap()) as u64;
    let flags = u32::from_le_bytes(header[8..12].try_into().unwrap());
    if flags & TES4_COMPRESSED_FLAG != 0 {
        return None;
    }
    let mut data = Vec::new();
    file.take(data_size).read_to_end(&mut data).ok()?;
    if (data.len() as u64) < data_size {
        return None;
    }

    let mut i = 0;
    while i + 6 <= data.len() {
        let sig = &data[i..i + 4];
        let size = u16::from_le_bytes([data[i + 4], data[i + 5]]) as usize;
        i += 6;
        if i + size > data.len() {
            break;
        }
        if sig == b"SNAM" {
            let text = data[i..i + size]
                .split(|&b| b == 0)
                .next()
                .unwrap_or_default();
            let text = String::from_utf8_lossy(text).into_owned();
            return (!text.is_empty()).then_some(text);
        }
        i += size;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn subrecord(sig: &[u8; 4], payload: &[u8]) -> Vec<u8> {
        let mut out = sig.to_vec();
        out.extend_from_slice(&(payload.len() as u16).to_le_bytes());
        out.extend_from_slice(payload);
        out
    }

    fn tes4(subrecords: &[u8], flags: u32) -> Vec<u8> {
        let mut out = b"TES4".to_vec();
        out.extend_from_slice(&(subrecords.len() as u32).to_le_bytes());
        out.extend_from_slice(&flags.to_le_bytes());
        out.extend_from_slice(&[0u8; 12]);
        out.extend_from_slice(subrecords);
        out
    }

    fn write_temp(tag: &str, bytes: &[u8]) -> std::path::PathBuf {
        let path = std::env::temp_dir().join(format!("b1b_snam_{tag}_{}.esm", std::process::id()));
        std::fs::write(&path, bytes).unwrap();
        path
    }

    #[test]
    fn reads_snam_from_header() {
        let subrecords = [
            subrecord(b"HEDR", &[0u8; 12]),
            subrecord(b"SNAM", b"alpha2\0"),
        ]
        .concat();
        let path = write_temp("stamped", &tes4(&subrecords, 0));
        assert_eq!(read_plugin_snam_header(&path).as_deref(), Some("alpha2"));
        assert_eq!(read_plugin_snam(&path).as_deref(), Some("alpha2"));
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn unstamped_unreadable_or_missing_plugins_return_none() {
        let no_snam = write_temp("no_snam", &tes4(&subrecord(b"HEDR", &[0u8; 12]), 0));
        let not_tes4 = write_temp("not_tes4", &[b"GRUP".as_slice(), &[0u8; 40]].concat());
        let compressed = write_temp(
            "compressed",
            &tes4(&subrecord(b"SNAM", b"x\0"), TES4_COMPRESSED_FLAG),
        );
        let missing = std::env::temp_dir().join("b1b_snam_definitely_missing.esm");

        for path in [&no_snam, &not_tes4, &compressed] {
            assert_eq!(read_plugin_snam(path), None, "{}", path.display());
            std::fs::remove_file(path).unwrap();
        }
        assert_eq!(read_plugin_snam(&missing), None);
    }
}

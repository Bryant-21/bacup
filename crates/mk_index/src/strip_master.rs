//! Remove a master (MAST + DATA pair) from a plugin's TES4 header by raw binary edit.
//! FormIDs are not remapped, so records that used the removed master keep stale indices;
//! this is an experimental testing tool.

use std::path::Path;

const TES4_HEADER_LEN: usize = 24;

#[derive(Debug, PartialEq, Eq)]
pub struct StripReport {
    pub removed_index: usize,
    pub bytes_removed: usize,
    pub old_data_size: u32,
    pub new_data_size: u32,
    /// The MAST was not followed by a DATA subrecord, so only the MAST was removed.
    pub missing_data_subrecord: bool,
    /// Type of the subrecord that followed the MAST when it was not DATA; `None` at the end of the header.
    pub next_kind: Option<String>,
    pub header: HeaderInfo,
}

#[derive(Debug, PartialEq, Eq)]
pub struct MasterEntry {
    pub name: String,
    pub offset: usize,
    pub total_size: usize,
}

#[derive(Debug, PartialEq, Eq)]
pub struct HeaderInfo {
    pub data_size: u32,
    pub masters: Vec<MasterEntry>,
}

struct Subrecord {
    kind: [u8; 4],
    offset: usize,
    total_size: usize,
    data_start: usize,
    data_len: usize,
}

fn subrecords(payload: &[u8]) -> Vec<Subrecord> {
    let mut out = Vec::new();
    let mut pos = 0;
    while pos + 6 <= payload.len() {
        let len = usize::from(u16::from_le_bytes([payload[pos + 4], payload[pos + 5]]));
        out.push(Subrecord {
            kind: payload[pos..pos + 4].try_into().unwrap(),
            offset: pos,
            total_size: 6 + len,
            data_start: pos + 6,
            data_len: len.min(payload.len().saturating_sub(pos + 6)),
        });
        pos += 6 + len;
    }
    out
}

fn master_name(payload: &[u8], sr: &Subrecord) -> String {
    let data = &payload[sr.data_start..sr.data_start + sr.data_len];
    let end = data.iter().rposition(|b| *b != 0).map_or(0, |i| i + 1);
    String::from_utf8_lossy(&data[..end]).into_owned()
}

/// The TES4 header size and its MAST entries, in file order.
pub fn read_header(data: &[u8]) -> Result<HeaderInfo, String> {
    if data.len() < TES4_HEADER_LEN || &data[0..4] != b"TES4" {
        return Err(format!(
            "Not an ESP/ESM — first record is '{}', expected 'TES4'",
            String::from_utf8_lossy(data.get(0..4).unwrap_or(&[]))
        ));
    }
    let data_size = u32::from_le_bytes(data[4..8].try_into().unwrap());
    let payload_end = (TES4_HEADER_LEN + data_size as usize).min(data.len());
    let payload = &data[TES4_HEADER_LEN..payload_end];
    let masters = subrecords(payload)
        .iter()
        .filter(|s| &s.kind == b"MAST")
        .map(|s| MasterEntry { name: master_name(payload, s), offset: s.offset, total_size: s.total_size })
        .collect();
    Ok(HeaderInfo { data_size, masters })
}

/// Strip `master_name` (case-insensitive) from `data`, returning the edited file bytes.
pub fn strip_master_bytes(data: &[u8], master_name_to_remove: &str) -> Result<(Vec<u8>, StripReport), String> {
    let header = read_header(data)?;
    let old_size = header.data_size;
    let payload_end = (TES4_HEADER_LEN + old_size as usize).min(data.len());
    let payload = &data[TES4_HEADER_LEN..payload_end];
    let subs = subrecords(payload);

    let masters: Vec<usize> = subs.iter().enumerate().filter(|(_, s)| &s.kind == b"MAST").map(|(i, _)| i).collect();
    let (master_index, sub_index) = masters
        .iter()
        .enumerate()
        .find(|(_, si)| master_name(payload, &subs[**si]).eq_ignore_ascii_case(master_name_to_remove))
        .map(|(mi, si)| (mi, *si))
        .ok_or_else(|| format!("Master '{master_name_to_remove}' not found in TES4 header"))?;

    let mast = &subs[sub_index];
    let mut bytes_removed = mast.total_size;
    let data_follows = subs.get(sub_index + 1).is_some_and(|s| &s.kind == b"DATA");
    if data_follows {
        bytes_removed += subs[sub_index + 1].total_size;
    }
    let start = TES4_HEADER_LEN + mast.offset;
    let end = (start + bytes_removed).min(data.len());

    let mut out = data.to_vec();
    out.drain(start..end);
    let new_size = old_size - u32::try_from(bytes_removed).map_err(|e| e.to_string())?;
    out[4..8].copy_from_slice(&new_size.to_le_bytes());
    Ok((
        out,
        StripReport {
            removed_index: master_index,
            bytes_removed,
            old_data_size: old_size,
            new_data_size: new_size,
            missing_data_subrecord: !data_follows,
            next_kind: subs
                .get(sub_index + 1)
                .filter(|s| &s.kind != b"DATA")
                .map(|s| String::from_utf8_lossy(&s.kind).into_owned()),
            header,
        },
    ))
}

/// Strip a master from `esp_path`, writing to `output_path` (or in place).
pub fn strip_master(esp_path: &Path, master_name_to_remove: &str, output_path: Option<&Path>) -> Result<StripReport, String> {
    let data = source_vfs::read(esp_path).map_err(|e| format!("{}: {e}", esp_path.display()))?;
    let (out, report) = strip_master_bytes(&data, master_name_to_remove)?;
    std::fs::write(output_path.unwrap_or(esp_path), out).map_err(|e| e.to_string())?;
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sub(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
        let mut v = kind.to_vec();
        v.extend((data.len() as u16).to_le_bytes());
        v.extend(data);
        v
    }

    fn plugin(masters: &[&str]) -> Vec<u8> {
        let mut payload = sub(b"HEDR", &[0; 12]);
        for m in masters {
            payload.extend(sub(b"MAST", format!("{m}\0").as_bytes()));
            payload.extend(sub(b"DATA", &[0; 8]));
        }
        let mut file = b"TES4".to_vec();
        file.extend((payload.len() as u32).to_le_bytes());
        file.extend([0; 16]);
        file.extend(payload);
        file
    }

    #[test]
    fn removes_the_mast_data_pair_and_shrinks_the_record() {
        let file = plugin(&["Fallout4.esm", "DLCRobot.esm"]);
        let (out, report) = strip_master_bytes(&file, "dlcrobot.ESM").unwrap();
        assert_eq!(report.removed_index, 1);
        assert_eq!(report.bytes_removed, 6 + 13 + 6 + 8);
        assert_eq!(out, plugin(&["Fallout4.esm"]));
        assert_eq!(report.new_data_size, report.old_data_size - report.bytes_removed as u32);
    }

    #[test]
    fn unknown_master_and_non_plugins_are_errors() {
        assert!(strip_master_bytes(&plugin(&["A.esm"]), "B.esm").unwrap_err().contains("not found"));
        assert!(strip_master_bytes(b"NOPE0000000000000000000000", "A.esm").unwrap_err().contains("expected 'TES4'"));
    }
}

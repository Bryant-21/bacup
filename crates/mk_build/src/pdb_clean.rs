//! A shippable copy of a linker `/PDBSTRIPPED` PDB with no local paths.
//!
//! A stripped PDB keeps public symbols (enough to name crash-log frames) but its DBI stream still lists every
//! object and library by absolute build path. This rewrites those names to bare file names and re-lays the MSF
//! file, which also drops the stale free blocks where old path strings linger. The PDB GUID and age are
//! untouched, so the copy still matches its DLL.

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::Path;

const MSF_MAGIC: &[u8] = b"Microsoft C/C++ MSF 7.00\r\n\x1aDS\x00\x00\x00";
const DBI_STREAM: usize = 3;
const DBI_HEADER_SIZE: usize = 64;
const MOD_INFO_FIXED_SIZE: usize = 64;
const NIL_STREAM: u32 = 0xFFFF_FFFF;

type Streams = Vec<Option<Vec<u8>>>;

fn u16_at(data: &[u8], at: usize) -> Result<u16, String> {
    data.get(at..at + 2).map(|b| u16::from_le_bytes([b[0], b[1]])).ok_or_else(|| "truncated PDB".to_string())
}

fn u32_at(data: &[u8], at: usize) -> Result<u32, String> {
    data.get(at..at + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]])).ok_or_else(|| "truncated PDB".to_string())
}

fn i32_at(data: &[u8], at: usize) -> Result<usize, String> {
    usize::try_from(u32_at(data, at)? as i32).map_err(|_| "negative DBI substream size".to_string())
}

fn put_u32(data: &mut [u8], at: usize, value: u32) {
    data[at..at + 4].copy_from_slice(&value.to_le_bytes());
}

fn slice(data: &[u8], start: usize, len: usize) -> Result<&[u8], String> {
    data.get(start..start + len).ok_or_else(|| "truncated PDB".to_string())
}

fn nul_from(data: &[u8], start: usize) -> Result<usize, String> {
    data.get(start..).and_then(|rest| rest.iter().position(|&b| b == 0)).map(|i| start + i).ok_or_else(|| "unterminated name".to_string())
}

/// `[A-Za-z]:[\\/]` followed by a printable byte, at `at`.
fn local_path_at(data: &[u8], at: usize) -> bool {
    matches!(data.get(at..at + 4), Some([drive, b':', b'\\' | b'/', next]) if drive.is_ascii_alphabetic() && (0x20..=0x7e).contains(next))
}

fn has_local_path(data: &[u8]) -> bool {
    (0..data.len()).any(|at| local_path_at(data, at))
}

fn basename(name: &[u8]) -> Vec<u8> {
    if !local_path_at(name, 0) {
        return name.to_vec();
    }
    let start = name.iter().rposition(|&b| b == b'\\' || b == b'/').map_or(0, |i| i + 1);
    name[start..].to_vec()
}

fn align4(data: &mut Vec<u8>) {
    data.resize(data.len().next_multiple_of(4), 0);
}

pub fn read_msf(data: &[u8]) -> Result<(usize, Streams), String> {
    if !data.starts_with(MSF_MAGIC) {
        return Err("not an MSF 7.00 PDB".into());
    }
    let block_size = u32_at(data, 32)? as usize;
    let directory_size = u32_at(data, 44)? as usize;
    let block_map = u32_at(data, 52)? as usize;
    if block_size == 0 {
        return Err("PDB block size is 0".into());
    }
    let block = |index: usize| slice(data, index * block_size, block_size);
    let mut directory = Vec::new();
    for i in 0..directory_size.div_ceil(block_size) {
        directory.extend_from_slice(block(u32_at(data, block_map * block_size + 4 * i)? as usize)?);
    }
    let stream_count = u32_at(&directory, 0)? as usize;
    let mut pos = 4 + 4 * stream_count;
    let mut streams = Vec::with_capacity(stream_count);
    for s in 0..stream_count {
        let size = u32_at(&directory, 4 + 4 * s)?;
        if size == NIL_STREAM {
            streams.push(None);
            continue;
        }
        let mut stream = Vec::with_capacity(size as usize);
        for _ in 0..(size as usize).div_ceil(block_size) {
            stream.extend_from_slice(block(u32_at(&directory, pos)? as usize)?);
            pos += 4;
        }
        stream.truncate(size as usize);
        streams.push(Some(stream));
    }
    Ok((block_size, streams))
}

pub fn write_msf(block_size: usize, streams: &Streams) -> Vec<u8> {
    let mut blocks: BTreeMap<usize, Vec<u8>> = BTreeMap::new();
    let mut next_block = 3;
    let mut allocate = |payload: &[u8], blocks: &mut BTreeMap<usize, Vec<u8>>| -> Vec<u32> {
        let mut used = Vec::new();
        for chunk in payload.chunks(block_size) {
            // Blocks 1 and 2 of every block_size interval belong to the free block maps.
            while matches!(next_block % block_size, 1 | 2) {
                next_block += 1;
            }
            blocks.insert(next_block, chunk.to_vec());
            used.push(next_block as u32);
            next_block += 1;
        }
        used
    };

    let mut directory = (streams.len() as u32).to_le_bytes().to_vec();
    for stream in streams {
        directory.extend_from_slice(&stream.as_ref().map_or(NIL_STREAM, |s| s.len() as u32).to_le_bytes());
    }
    for stream in streams.iter().flatten().filter(|s| !s.is_empty()) {
        for b in allocate(stream, &mut blocks) {
            directory.extend_from_slice(&b.to_le_bytes());
        }
    }
    let directory_blocks: Vec<u8> = allocate(&directory, &mut blocks).iter().flat_map(|b| b.to_le_bytes()).collect();
    let block_map = allocate(&directory_blocks, &mut blocks)[0];

    let intervals = next_block.div_ceil(block_size);
    let block_count = next_block.max((intervals - 1) * block_size + 3);
    let mut free_map = vec![0xFFu8; intervals * block_size];
    let fpm_blocks = (0..intervals).flat_map(|i| [i * block_size + 1, i * block_size + 2]);
    for used in std::iter::once(0).chain(blocks.keys().copied()).chain(fpm_blocks) {
        free_map[used / 8] &= !(1u8 << (used % 8));
    }
    for i in 0..intervals {
        blocks.insert(i * block_size + 1, free_map[i * block_size..(i + 1) * block_size].to_vec());
        blocks.insert(i * block_size + 2, vec![0xFF; block_size]);
    }

    let mut out = vec![0u8; block_count * block_size];
    out[..MSF_MAGIC.len()].copy_from_slice(MSF_MAGIC);
    for (i, value) in [block_size, 1, block_count, directory.len(), 0, block_map as usize].into_iter().enumerate() {
        put_u32(&mut out, 32 + 4 * i, value as u32);
    }
    for (index, payload) in blocks {
        out[index * block_size..index * block_size + payload.len()].copy_from_slice(&payload);
    }
    out
}

fn clean_mod_info(mod_info: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = Vec::with_capacity(mod_info.len());
    let mut pos = 0;
    while pos < mod_info.len() {
        out.extend_from_slice(slice(mod_info, pos, MOD_INFO_FIXED_SIZE)?);
        pos += MOD_INFO_FIXED_SIZE;
        let module_end = nul_from(mod_info, pos)?;
        let obj_end = nul_from(mod_info, module_end + 1)?;
        out.extend(basename(&mod_info[pos..module_end]));
        out.push(0);
        out.extend(basename(&mod_info[module_end + 1..obj_end]));
        out.push(0);
        align4(&mut out);
        pos = (obj_end + 1).next_multiple_of(4);
    }
    Ok(out)
}

fn clean_source_info(source_info: &[u8]) -> Result<Vec<u8>, String> {
    if source_info.is_empty() {
        return Ok(Vec::new());
    }
    let modules = u16_at(source_info, 0)? as usize;
    let mut files = 0;
    for m in 0..modules {
        files += u16_at(source_info, 4 + 2 * modules + 2 * m)? as usize;
    }
    let offsets_at = 4 + 4 * modules;
    let names_at = offsets_at + 4 * files;
    let mut names = Vec::new();
    let mut new_offsets: HashMap<Vec<u8>, u32> = HashMap::new();
    let mut out = slice(source_info, 0, offsets_at)?.to_vec();
    for f in 0..files {
        let start = names_at + u32_at(source_info, offsets_at + 4 * f)? as usize;
        let name = basename(&source_info[start..nul_from(source_info, start)?]);
        let offset = *new_offsets.entry(name.clone()).or_insert_with(|| {
            let at = names.len() as u32;
            names.extend_from_slice(&name);
            names.push(0);
            at
        });
        out.extend_from_slice(&offset.to_le_bytes());
    }
    out.extend(names);
    align4(&mut out);
    Ok(out)
}

/// Blank paths in place: offsets into the table stay valid, the names become bare.
fn clean_string_table(table: &[u8]) -> Result<Vec<u8>, String> {
    if table.len() < 12 {
        return Ok(table.to_vec());
    }
    let size = u32_at(table, 8)? as usize;
    let mut out = table.to_vec();
    let buffer = out.get_mut(12..12 + size).ok_or("truncated string table")?;
    let mut start = 0;
    while start < buffer.len() {
        let end = buffer[start..].iter().position(|&b| b == 0).map_or(buffer.len(), |i| start + i);
        if end > start && local_path_at(buffer, start) {
            let bare = basename(&buffer[start..end]);
            buffer[start..start + bare.len()].copy_from_slice(&bare);
            buffer[start + bare.len()..end].fill(0);
        }
        start = end + 1;
    }
    Ok(out)
}

pub fn clean_dbi(dbi: &[u8]) -> Result<Vec<u8>, String> {
    let sizes: Vec<usize> = (0..5).map(|i| i32_at(dbi, 24 + 4 * i)).collect::<Result<_, _>>()?;
    let (optional_size, ec_size) = (i32_at(dbi, 48)?, i32_at(dbi, 52)?);
    let mut parts = Vec::new();
    let mut pos = DBI_HEADER_SIZE;
    for size in [sizes[0], sizes[1], sizes[2], sizes[3], sizes[4], ec_size, optional_size] {
        parts.push(slice(dbi, pos, size)?);
        pos += size;
    }
    let mod_info = clean_mod_info(parts[0])?;
    let source_info = clean_source_info(parts[3])?;
    let ec = clean_string_table(parts[5])?;
    let mut out = slice(dbi, 0, DBI_HEADER_SIZE)?.to_vec();
    put_u32(&mut out, 24, mod_info.len() as u32);
    put_u32(&mut out, 36, source_info.len() as u32);
    put_u32(&mut out, 52, ec.len() as u32);
    for part in [&mod_info[..], parts[1], parts[2], &source_info, parts[4], &ec, parts[6]] {
        out.extend_from_slice(part);
    }
    Ok(out)
}

/// The DLL's CodeView reference: (GUID + age, PDB name).
fn dll_pdb_reference(dll: &Path) -> Result<(Vec<u8>, Vec<u8>), String> {
    let data = fs::read(dll).map_err(|e| format!("{}: {e}", dll.display()))?;
    let pe = u32_at(&data, 0x3C)? as usize;
    let optional = pe + 24;
    if data.get(pe..pe + 4) != Some(b"PE\0\0") || u16_at(&data, optional)? != 0x20B {
        return Err(format!("{}: not a PE32+ DLL", dll.display()));
    }
    let section_count = u16_at(&data, pe + 6)? as usize;
    let optional_size = u16_at(&data, pe + 20)? as usize;
    let debug_rva = u32_at(&data, optional + 112 + 6 * 8)? as usize;
    let debug_size = u32_at(&data, optional + 112 + 6 * 8 + 4)? as usize;
    for index in 0..section_count {
        let section = optional + optional_size + index * 40;
        let virtual_size = u32_at(&data, section + 8)? as usize;
        let address = u32_at(&data, section + 12)? as usize;
        let raw_size = u32_at(&data, section + 16)? as usize;
        let raw_pointer = u32_at(&data, section + 20)? as usize;
        if !(address <= debug_rva && debug_rva < address + virtual_size.max(raw_size)) {
            continue;
        }
        let debug_offset = debug_rva - address + raw_pointer;
        for entry in (debug_offset..debug_offset + debug_size).step_by(28) {
            if u32_at(&data, entry + 12)? != 2 {
                continue;
            }
            let size = u32_at(&data, entry + 16)? as usize;
            let pointer = u32_at(&data, entry + 24)? as usize;
            let reference = slice(&data, pointer, size)?;
            if reference.starts_with(b"RSDS") && reference.len() >= 25 {
                let name = &reference[24..];
                let name = &name[..name.iter().position(|&b| b == 0).unwrap_or(name.len())];
                return Ok((reference[4..24].to_vec(), name.to_vec()));
            }
        }
    }
    Err(format!("{}: no CodeView PDB reference", dll.display()))
}

/// Writes `target` from the `/PDBSTRIPPED` PDB `source`; with `dll`, checks the copy is the one linked with it.
pub fn clean_pdb(source: &Path, target: &Path, dll: Option<&Path>) -> Result<(), String> {
    let data = fs::read(source).map_err(|e| format!("{}: {e}", source.display()))?;
    let (block_size, mut streams) = read_msf(&data).map_err(|e| format!("{}: {e}", source.display()))?;
    // Stream 0 is the previous directory; it names blocks of the old layout, and dbghelp fails the whole PDB
    // when those lie past the end of the re-laid file.
    streams[0] = Some(Vec::new());
    let dbi = streams.get(DBI_STREAM).cloned().flatten().ok_or_else(|| format!("{}: no DBI stream", source.display()))?;
    streams[DBI_STREAM] = Some(clean_dbi(&dbi).map_err(|e| format!("{}: {e}", source.display()))?);
    if let Some(index) = streams.iter().position(|s| s.as_deref().is_some_and(has_local_path)) {
        return Err(format!("{}: stream {index} still holds a local path; is it a /PDBSTRIPPED PDB?", source.display()));
    }
    if let Some(dll) = dll {
        let (identity, name) = dll_pdb_reference(dll)?;
        let info = streams.get(1).cloned().flatten().unwrap_or_default();
        let linked = [info.get(12..28).unwrap_or_default(), info.get(8..12).unwrap_or_default()].concat();
        if identity != linked {
            return Err(format!("{}: stripped PDB does not match {}", source.display(), dll.display()));
        }
        let expected = target.file_name().unwrap_or_default().to_string_lossy();
        if name != expected.as_bytes() {
            return Err(format!("{}: PDB reference must be the bare filename {expected}", dll.display()));
        }
    }
    fs::write(target, write_msf(block_size, &streams)).map_err(|e| format!("{}: {e}", target.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixture {
        _temp: tempfile::TempDir,
        source: std::path::PathBuf,
        target: std::path::PathBuf,
        dll: std::path::PathBuf,
        info: Vec<u8>,
    }

    const GUID: [u8; 16] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15];

    fn fixture() -> Fixture {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().to_path_buf();
        let mut info = Vec::new();
        for value in [20000404u32, 0, 1] {
            info.extend_from_slice(&value.to_le_bytes());
        }
        info.extend_from_slice(&GUID);
        let mut module = vec![0u8; 64];
        module.extend_from_slice(b"D:\\build\\module.obj\0C:\\Users\\builder\\module.obj\0");
        align4(&mut module);
        let mut dbi = vec![0u8; 64];
        put_u32(&mut dbi, 24, module.len() as u32);
        dbi.extend(module);
        let streams = vec![Some(b"old directory".to_vec()), Some(info.clone()), None, Some(dbi), Some(b"public symbol".to_vec())];
        let source = root.join("Plugin.stripped.pdb");
        fs::write(&source, write_msf(4096, &streams)).unwrap();
        let f = Fixture { source, target: root.join("Plugin.pdb"), dll: root.join("Plugin.dll"), info, _temp: temp };
        write_dll(&f.dll, &GUID, 1, b"Plugin.pdb");
        f
    }

    fn write_dll(path: &Path, guid: &[u8], age: u32, name: &[u8]) {
        let mut data = vec![0u8; 1024];
        put_u32(&mut data, 0x3C, 0x80);
        data[0x80..0x84].copy_from_slice(b"PE\0\0");
        data[0x86..0x88].copy_from_slice(&1u16.to_le_bytes());
        data[0x94..0x96].copy_from_slice(&240u16.to_le_bytes());
        data[0x98..0x9A].copy_from_slice(&0x20Bu16.to_le_bytes());
        put_u32(&mut data, 0x98 + 112 + 48, 0x1000);
        put_u32(&mut data, 0x98 + 112 + 52, 28);
        for (i, value) in [512u32, 0x1000, 512, 0x200].into_iter().enumerate() {
            put_u32(&mut data, 0x188 + 8 + 4 * i, value);
        }
        let mut reference = b"RSDS".to_vec();
        reference.extend_from_slice(guid);
        reference.extend_from_slice(&age.to_le_bytes());
        reference.extend_from_slice(name);
        reference.push(0);
        for (i, value) in [2u32, reference.len() as u32, 0x1020, 0x220].into_iter().enumerate() {
            put_u32(&mut data, 0x200 + 12 + 4 * i, value);
        }
        data[0x220..0x220 + reference.len()].copy_from_slice(&reference);
        fs::write(path, data).unwrap();
    }

    #[test]
    fn clean_symbols_keep_identity_and_lose_local_paths() {
        let f = fixture();
        clean_pdb(&f.source, &f.target, Some(&f.dll)).unwrap();
        let (_, streams) = read_msf(&fs::read(&f.target).unwrap()).unwrap();
        assert_eq!(streams[0].as_deref(), Some(&b""[..]));
        assert_eq!(streams[1].as_deref(), Some(&f.info[..]));
        assert_eq!(streams[4].as_deref(), Some(&b"public symbol"[..]));
        let dbi = streams[3].as_deref().unwrap();
        assert!(dbi.windows(11).any(|w| w == b"module.obj\0"));
        assert!(!has_local_path(&fs::read(&f.target).unwrap()));
        clean_pdb(&f.source, &f.target, None).unwrap();
    }

    #[test]
    fn mismatched_guid_or_age_is_rejected() {
        let f = fixture();
        for (guid, age) in [([b'x'; 16], 1), (GUID, 2)] {
            write_dll(&f.dll, &guid, age, b"Plugin.pdb");
            let error = clean_pdb(&f.source, &f.target, Some(&f.dll)).unwrap_err();
            assert!(error.contains("does not match"), "{error}");
            assert!(!f.target.exists());
        }
    }

    #[test]
    fn embedded_build_path_is_rejected() {
        let f = fixture();
        write_dll(&f.dll, &GUID, 1, b"C:\\Users\\builder\\Plugin.pdb");
        let error = clean_pdb(&f.source, &f.target, Some(&f.dll)).unwrap_err();
        assert!(error.contains("bare filename"), "{error}");
    }

    #[test]
    fn string_table_paths_become_bare_in_place() {
        let mut table = vec![0u8; 12];
        let names = b"C:\\src\\a.cpp\0b.h\0";
        put_u32(&mut table, 8, names.len() as u32);
        table.extend_from_slice(names);
        let cleaned = clean_string_table(&table).unwrap();
        assert_eq!(cleaned.len(), table.len());
        assert_eq!(&cleaned[12..], b"a.cpp\0\0\0\0\0\0\0\0b.h\0");
    }
}

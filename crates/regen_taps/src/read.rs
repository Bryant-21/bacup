//! Raw reader for taps (and any plugin): one mmap, records in file order with their group paths.
//! Compressed records (a real output ESM) are inflated on demand.

use std::borrow::Cow;
use std::collections::HashMap;
use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

use memmap2::Mmap;

use crate::write::COMPRESSED_FLAG;

pub type Sig = [u8; 4];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct GroupKey {
    pub label: [u8; 4],
    pub kind: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RecordHeader {
    pub sig: Sig,
    pub flags: u32,
    pub form_id: u32,
    pub version_control: u32,
    pub form_version: u16,
    pub version2: u16,
}

impl RecordHeader {
    /// The header as compared by the differ: the compression bit is storage, not content.
    pub fn content_eq(&self, other: &Self) -> bool {
        Self { flags: self.flags & !COMPRESSED_FLAG, ..*self } == Self { flags: other.flags & !COMPRESSED_FLAG, ..*other }
    }
}

pub enum Payload<'a> {
    Raw(&'a [u8]),
    Compressed(&'a [u8]),
    Owned(Vec<u8>),
}

impl Payload<'_> {
    pub fn bytes(&self) -> io::Result<Cow<'_, [u8]>> {
        match self {
            Payload::Raw(bytes) => Ok(Cow::Borrowed(bytes)),
            Payload::Owned(bytes) => Ok(Cow::Borrowed(bytes)),
            Payload::Compressed(bytes) => {
                let declared = bytes.get(..4).map_or(0, |b| u32::from_le_bytes(b.try_into().unwrap()) as usize);
                let mut out = Vec::with_capacity(declared);
                flate2::read::ZlibDecoder::new(bytes.get(4..).unwrap_or_default()).read_to_end(&mut out)?;
                Ok(Cow::Owned(out))
            }
        }
    }
}

pub struct Entry<'a> {
    pub head: RecordHeader,
    pub payload: Payload<'a>,
    /// Index into [`View::groups`].
    pub group: u32,
}

pub struct View<'a> {
    pub plugin_name: String,
    pub masters: Vec<String>,
    pub groups: Vec<Vec<GroupKey>>,
    pub entries: Vec<Entry<'a>>,
}

impl View<'_> {
    /// `ObjectID:Plugin` for a raw FormID read in this plugin.
    pub fn form_key(&self, form_id: u32) -> String {
        let index = (form_id >> 24) as usize;
        let plugin = self.masters.get(index).unwrap_or(&self.plugin_name);
        format!("{:06X}:{plugin}", form_id & 0x00FF_FFFF)
    }
}

pub struct TapFile {
    map: Mmap,
    name: String,
}

impl TapFile {
    pub fn open(path: &Path) -> io::Result<Self> {
        #[expect(clippy::disallowed_methods, reason = "memory-mapped tap file: needs a real file")]
        let file = File::open(path)?;
        // SAFETY: taps and plugins are opened read-only and are not modified while mapped.
        let map = unsafe { Mmap::map(&file)? };
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        Ok(Self { map, name })
    }

    pub fn view(&self) -> io::Result<View<'_>> {
        parse(&self.map, self.name.clone())
    }
}

fn bad(what: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, what.into())
}

fn u32_at(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap())
}

fn u16_at(bytes: &[u8], at: usize) -> u16 {
    u16::from_le_bytes(bytes[at..at + 2].try_into().unwrap())
}

fn parse(bytes: &[u8], plugin_name: String) -> io::Result<View<'_>> {
    if bytes.len() < 24 || &bytes[..4] != b"TES4" {
        return Err(bad("not a TES4 plugin"));
    }
    let header_size = if &bytes[20..24] == b"HEDR" { 20 } else { 24 };
    let tes4_end = header_size + u32_at(bytes, 4) as usize;
    let tes4 = bytes.get(header_size..tes4_end).ok_or_else(|| bad("truncated TES4"))?;
    let masters = split_subrecords(tes4)
        .into_iter()
        .filter(|(sig, _)| sig == b"MAST")
        .map(|(_, data)| String::from_utf8_lossy(data.strip_suffix(&[0]).unwrap_or(data)).into_owned())
        .collect();
    let mut view = View { plugin_name, masters, groups: vec![Vec::new()], entries: Vec::new() };
    let mut interned: HashMap<Vec<GroupKey>, u32> = HashMap::from([(Vec::new(), 0)]);
    let mut path: Vec<GroupKey> = Vec::new();
    let mut ends: Vec<usize> = Vec::new();
    let mut group = 0u32;
    let mut pos = tes4_end;
    while pos < bytes.len() {
        while ends.last().is_some_and(|end| pos >= *end) {
            ends.pop();
            path.pop();
            group = interned[&path];
        }
        let head = bytes.get(pos..pos + header_size).ok_or_else(|| bad(format!("truncated header at {pos}")))?;
        let size = u32_at(head, 4) as usize;
        if &head[..4] == b"GRUP" {
            path.push(GroupKey { label: head[8..12].try_into().unwrap(), kind: u32_at(head, 12) as i32 });
            ends.push(pos + size);
            let next = interned.len() as u32;
            group = *interned.entry(path.clone()).or_insert_with(|| {
                view.groups.push(path.clone());
                next
            });
            pos += header_size;
            continue;
        }
        let data = bytes.get(pos + header_size..pos + header_size + size).ok_or_else(|| bad(format!("truncated record at {pos}")))?;
        let head = RecordHeader {
            sig: head[..4].try_into().unwrap(),
            flags: u32_at(head, 8),
            form_id: u32_at(head, 12),
            version_control: u32_at(head, 16),
            form_version: if header_size >= 24 { u16_at(head, 20) } else { 0 },
            version2: if header_size >= 24 { u16_at(head, 22) } else { 0 },
        };
        let payload = if head.flags & COMPRESSED_FLAG != 0 { Payload::Compressed(data) } else { Payload::Raw(data) };
        view.entries.push(Entry { head, payload, group });
        pos += header_size + size;
    }
    Ok(view)
}

/// Subrecords of a record payload, `XXXX`-aware. A truncated tail is dropped.
pub fn split_subrecords(data: &[u8]) -> Vec<(Sig, &[u8])> {
    subrecords(data).collect()
}

pub(crate) fn subrecords(mut data: &[u8]) -> impl Iterator<Item = (Sig, &[u8])> + Clone {
    std::iter::from_fn(move || {
        let mut big: Option<usize> = None;
        while data.len() >= 6 {
            let sig: Sig = data[..4].try_into().unwrap();
            let mut len = u16_at(data, 4) as usize;
            data = &data[6..];
            if sig == *b"XXXX" && len == 4 && data.len() >= 4 {
                big = Some(u32_at(data, 0) as usize);
                data = &data[4..];
                continue;
            }
            if let Some(size) = big.take() {
                len = size;
            }
            let len = len.min(data.len());
            let payload = &data[..len];
            data = &data[len..];
            return Some((sig, payload));
        }
        None
    })
}

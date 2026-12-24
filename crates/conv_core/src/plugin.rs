//! Raw plugin access: one mmap (or owned buffer), one index, records decoded to subrecord byte lists on
//! demand. No schema decode, no global handle store; a record is exactly the bytes in the file.

use std::borrow::Cow;
use std::fs::File;
use std::io::Read;
use std::path::Path;

use memmap2::Mmap;
use regen_taps::read::GroupKey;
use rustc_hash::FxHashMap;

pub type Sig = [u8; 4];

/// Record and group header size from FO4/FO76/Skyrim SE/Starfield on; FO3/FNV/Oblivion use 20.
const HEADER_LEN: usize = 24;
const LEGACY_HEADER_LEN: usize = 20;
pub const FLAG_COMPRESSED: u32 = 0x0004_0000;
pub const FLAG_DELETED: u32 = 0x20;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sub {
    pub sig: Sig,
    pub data: Vec<u8>,
}

#[derive(Clone)]
pub struct Subrecords<'a>(SubrecordData<'a>);

#[derive(Clone)]
enum SubrecordData<'a> {
    Raw(&'a [u8]),
    Parsed(std::slice::Iter<'a, Sub>),
}

impl<'a> Subrecords<'a> {
    pub fn from_framed_bytes(data: &'a [u8]) -> Self {
        Self(SubrecordData::Raw(data))
    }

    pub(crate) fn parsed(subs: &'a [Sub]) -> Self {
        Self(SubrecordData::Parsed(subs.iter()))
    }
}

impl<'a> Iterator for Subrecords<'a> {
    type Item = (Sig, &'a [u8]);

    fn next(&mut self) -> Option<Self::Item> {
        match &mut self.0 {
            SubrecordData::Raw(data) => next_subrecord(data),
            SubrecordData::Parsed(subs) => subs.next().map(|sub| (sub.sig, sub.data.as_slice())),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rec {
    pub sig: Sig,
    pub form_id: u32,
    /// Record header flags as stored, [`FLAG_COMPRESSED`] included: `subs` are always the inflated
    /// subrecords, and the bit says how the writer stores the record.
    pub flags: u32,
    pub version_control: u32,
    pub form_version: u16,
    pub version2: u16,
    pub subs: Vec<Sub>,
}

impl Rec {
    pub fn first(&self, sig: &Sig) -> Option<&[u8]> {
        self.subs.iter().find(|s| s.sig == *sig).map(|s| s.data.as_slice())
    }

    pub fn first_mut(&mut self, sig: &Sig) -> Option<&mut Vec<u8>> {
        self.subs.iter_mut().find(|s| s.sig == *sig).map(|s| &mut s.data)
    }

    pub fn has(&self, sig: &Sig) -> bool {
        self.subs.iter().any(|s| s.sig == *sig)
    }

    /// Makes an FO4 INFO start `scene` (`TSCE`) when its line ends, optionally forcing the speaker into the
    /// scene quest's alias `forced_alias` (`ALFA`).
    pub fn start_scene_on_end(&mut self, scene: u32, forced_alias: Option<u32>) {
        const START_SCENE_ON_END: u8 = 0x01;
        match self.first_mut(b"ENAM") {
            Some(flags) if !flags.is_empty() => flags[0] |= START_SCENE_ON_END,
            _ => {
                let at = self.subs.iter().position(|s| !matches!(&s.sig, b"EDID" | b"VMAD")).unwrap_or(self.subs.len());
                self.subs.insert(at, Sub { sig: *b"ENAM", data: vec![START_SCENE_ON_END, 0, 0, 0] });
            }
        }
        self.set_or_insert_before(*b"TSCE", &scene.to_le_bytes(), &[*b"INTV", *b"ALFA", *b"ONAM", *b"GREE", *b"TIQS", *b"NAM0", *b"INCC", *b"MODQ", *b"INAM"]);
        if let Some(alias) = forced_alias {
            self.set_or_insert_before(*b"ALFA", &alias.to_le_bytes(), &[*b"ONAM", *b"GREE", *b"TIQS", *b"NAM0", *b"INCC", *b"MODQ", *b"INAM"]);
        }
    }

    pub fn set_or_insert_before(&mut self, sig: Sig, data: &[u8], before: &[Sig]) -> bool {
        if let Some(sub) = self.subs.iter_mut().find(|s| s.sig == sig) {
            if sub.data == data {
                return false;
            }
            sub.data = data.to_vec();
            return true;
        }
        let at = self.subs.iter().position(|s| before.contains(&s.sig)).unwrap_or(self.subs.len());
        self.subs.insert(at, Sub { sig, data: data.to_vec() });
        true
    }

    pub fn remove_all(&mut self, sig: &Sig) -> bool {
        let before = self.subs.len();
        self.subs.retain(|s| s.sig != *sig);
        self.subs.len() != before
    }
}

enum Backing {
    Map(Mmap),
    Owned(Vec<u8>),
}

impl Backing {
    fn bytes(&self) -> &[u8] {
        match self {
            Backing::Map(map) => map,
            Backing::Owned(bytes) => bytes,
        }
    }
}

pub struct Plugin {
    pub name: String,
    pub masters: Vec<String>,
    pub next_object_id: u32,
    /// TES4 record flags (0x80 = localized).
    pub flags: u32,
    header_len: usize,
    backing: Backing,
    /// Raw FormID → record offset. Later duplicates replace earlier ones, as the plugin store does.
    index: FxHashMap<u32, usize>,
    /// FormIDs per signature, each once: under the signature of the copy `index` reads.
    by_sig: FxHashMap<Sig, Vec<u32>>,
    /// Earlier copies of a duplicated FormID (`index` reads the last one): FormID and that copy's signature.
    shadowed: Vec<(u32, Sig)>,
    group_of: FxHashMap<u32, u32>,
    groups: Vec<Vec<GroupKey>>,
    /// Every record as stored, in file order: (FormID, index into `groups`); duplicates included.
    order: Vec<(u32, u32)>,
    own_index: u32,
    /// `None` for a plugin held in memory.
    path: Option<std::path::PathBuf>,
}

impl Plugin {
    pub fn open(path: &Path) -> std::io::Result<Self> {
        #[expect(clippy::disallowed_methods, reason = "memory-mapped plugin: needs a real file")]
        let file = File::open(path)?;
        // SAFETY: the plugin file is opened read-only and is not modified while mapped.
        let map = unsafe { Mmap::map(&file)? };
        let mut plugin = Self::new(file_name(path), Backing::Map(map))?;
        plugin.path = Some(path.to_path_buf());
        Ok(plugin)
    }

    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    pub fn from_bytes(name: impl Into<String>, bytes: Vec<u8>) -> std::io::Result<Self> {
        Self::new(name.into(), Backing::Owned(bytes))
    }

    fn new(name: String, backing: Backing) -> std::io::Result<Self> {
        let mut plugin = Plugin {
            name,
            masters: Vec::new(),
            next_object_id: 0,
            flags: 0,
            header_len: HEADER_LEN,
            backing,
            index: FxHashMap::default(),
            by_sig: FxHashMap::default(),
            shadowed: Vec::new(),
            group_of: FxHashMap::default(),
            groups: vec![Vec::new()],
            order: Vec::new(),
            own_index: 0,
            path: None,
        };
        plugin.build_index()?;
        Ok(plugin)
    }

    fn build_index(&mut self) -> std::io::Result<()> {
        let bytes = self.backing.bytes();
        let bad = |what: &str| std::io::Error::new(std::io::ErrorKind::InvalidData, what.to_string());
        if bytes.len() < HEADER_LEN || &bytes[..4] != b"TES4" {
            return Err(bad("not a TES4 plugin"));
        }
        let hl = if &bytes[LEGACY_HEADER_LEN..LEGACY_HEADER_LEN + 4] == b"HEDR" { LEGACY_HEADER_LEN } else { HEADER_LEN };
        self.header_len = hl;
        let header = read_at(bytes, 0, hl).ok_or_else(|| bad("bad TES4 header"))?;
        self.masters = header
            .subs
            .iter()
            .filter(|s| s.sig == *b"MAST")
            .map(|s| String::from_utf8_lossy(s.data.strip_suffix(&[0]).unwrap_or(&s.data)).into_owned())
            .collect();
        self.flags = header.flags;
        self.next_object_id = header.first(b"HEDR").filter(|d| d.len() >= 12).map_or(0, |d| u32_at(d, 8));
        let mut pos = hl + u32_at(bytes, 4) as usize;
        let mut path: Vec<GroupKey> = Vec::new();
        let mut ends: Vec<usize> = Vec::new();
        let mut interned: FxHashMap<Vec<GroupKey>, u32> = FxHashMap::default();
        interned.insert(Vec::new(), 0);
        let mut group = 0u32;
        while pos + hl <= bytes.len() {
            while ends.last().is_some_and(|end| pos >= *end) {
                ends.pop();
                path.pop();
                group = interned[&path];
            }
            let sig: Sig = bytes[pos..pos + 4].try_into().unwrap();
            if sig == *b"GRUP" {
                path.push(GroupKey { label: bytes[pos + 8..pos + 12].try_into().unwrap(), kind: u32_at(bytes, pos + 12) as i32 });
                ends.push(pos + u32_at(bytes, pos + 4) as usize);
                let next = self.groups.len() as u32;
                group = *interned.entry(path.clone()).or_insert_with(|| {
                    self.groups.push(path.clone());
                    next
                });
                pos += hl;
                continue;
            }
            let form_id = u32_at(bytes, pos + 12);
            match self.index.insert(form_id, pos) {
                None => self.by_sig.entry(sig).or_default().push(form_id),
                Some(earlier) => {
                    // `read` gives the later copy, so `form_ids` lists the FormID under its signature.
                    let earlier_sig: Sig = bytes[earlier..earlier + 4].try_into().unwrap();
                    if earlier_sig != sig {
                        if let Some(ids) = self.by_sig.get_mut(&earlier_sig) {
                            ids.retain(|id| *id != form_id);
                        }
                        self.by_sig.entry(sig).or_default().push(form_id);
                    }
                    self.shadowed.push((form_id, earlier_sig));
                }
            }
            self.group_of.insert(form_id, group);
            self.order.push((form_id, group));
            pos += hl + u32_at(bytes, pos + 4) as usize;
        }
        let count = self.masters.len() as u32;
        let used = |index: u32| self.order.iter().any(|(id, _)| id >> 24 == index);
        // Starfield light/medium masters (SFBGS004.esm) store their own records under 0xFE/0xFD.
        self.own_index = if used(count) { count } else { [0xFE, 0xFD].into_iter().find(|i| *i > count && used(*i)).unwrap_or(count) };
        Ok(())
    }

    /// The group path of a record (outermost first); empty for an unknown FormID.
    pub fn group_path(&self, form_id: u32) -> &[GroupKey] {
        self.group_of.get(&form_id).map_or(&[], |g| self.groups[*g as usize].as_slice())
    }

    /// Every record occurrence in file order, with its group path (duplicated FormIDs appear once per copy;
    /// `read` gives the last copy's content).
    pub fn file_order(&self) -> impl Iterator<Item = (u32, &[GroupKey])> + '_ {
        self.order.iter().map(|(id, g)| (*id, self.groups[*g as usize].as_slice()))
    }

    /// Every group path in the file, empty groups included, in the order their GRUP headers appear.
    pub fn group_paths(&self) -> &[Vec<GroupKey>] {
        &self.groups[1..]
    }

    pub fn sig(&self, form_id: u32) -> Option<Sig> {
        let at = *self.index.get(&form_id)?;
        self.backing.bytes().get(at..at + 4).map(|s| s.try_into().unwrap())
    }

    /// Raw FormIDs of every record of `sig`, in file order; a duplicated FormID is listed once, under the copy `read` gives.
    pub fn form_ids(&self, sig: &Sig) -> &[u32] {
        self.by_sig.get(sig).map(Vec::as_slice).unwrap_or(&[])
    }

    /// `read`, `form_ids` and `group_path` all see the last copy.
    pub fn shadowed(&self) -> &[(u32, Sig)] {
        &self.shadowed
    }

    pub fn all_form_ids(&self) -> impl Iterator<Item = u32> + '_ {
        self.index.keys().copied()
    }

    pub fn contains(&self, form_id: u32) -> bool {
        self.index.contains_key(&form_id)
    }

    pub fn is_empty(&self) -> bool {
        self.index.is_empty()
    }

    pub fn read(&self, form_id: u32) -> Option<Rec> {
        read_at(self.backing.bytes(), *self.index.get(&form_id)?, self.header_len)
    }

    /// Compressed records are inflated once for the callback.
    pub(crate) fn with_subrecords<T>(&self, form_id: u32, inspect: impl FnOnce(Subrecords<'_>) -> T) -> Option<T> {
        let (_, data) = record_parts(self.backing.bytes(), *self.index.get(&form_id)?, self.header_len)?;
        Some(inspect(Subrecords(SubrecordData::Raw(&data))))
    }

    pub fn bytes(&self) -> &[u8] {
        self.backing.bytes()
    }

    /// lstring fields are string-table ids.
    pub fn is_localized(&self) -> bool {
        self.flags & 0x80 != 0
    }

    pub fn own_index(&self) -> u32 {
        self.own_index
    }

    pub fn owns(&self, object_id: u32) -> bool {
        self.contains((self.own_index() << 24) | (object_id & 0x00FF_FFFF))
    }

    pub fn own_object_ids(&self) -> impl Iterator<Item = u32> + '_ {
        let own = self.own_index();
        self.index.keys().filter(move |id| *id >> 24 == own).map(|id| id & 0x00FF_FFFF)
    }
}

impl Plugin {
    /// An uncompressed plugin holding `records` in top groups by signature, for rule tests.
    pub fn from_records(name: &str, masters: &[&str], records: &[Rec]) -> std::io::Result<Self> {
        let mut header = Vec::new();
        let sub = |out: &mut Vec<u8>, sig: &Sig, data: &[u8]| {
            out.extend_from_slice(sig);
            out.extend_from_slice(&(data.len() as u16).to_le_bytes());
            out.extend_from_slice(data);
        };
        sub(&mut header, b"HEDR", &[0, 0, 0x80, 0x3F, 0, 0, 0, 0, 0, 8, 0, 0]);
        for master in masters {
            sub(&mut header, b"MAST", format!("{master}\0").as_bytes());
            sub(&mut header, b"DATA", &[0; 8]);
        }
        let head = |out: &mut Vec<u8>, sig: &[u8], size: usize, flags: u32, id: u32| {
            out.extend_from_slice(sig);
            out.extend_from_slice(&(size as u32).to_le_bytes());
            out.extend_from_slice(&flags.to_le_bytes());
            out.extend_from_slice(&id.to_le_bytes());
            out.extend_from_slice(&[0; 8]);
        };
        let mut bytes = Vec::new();
        head(&mut bytes, b"TES4", header.len(), 0, 0);
        bytes.extend_from_slice(&header);
        let mut sigs: Vec<Sig> = records.iter().map(|r| r.sig).collect();
        sigs.dedup();
        for sig in sigs {
            let mut group = Vec::new();
            for rec in records.iter().filter(|r| r.sig == sig) {
                let mut payload = Vec::new();
                for s in &rec.subs {
                    sub(&mut payload, &s.sig, &s.data);
                }
                head(&mut group, &rec.sig, payload.len(), rec.flags & !FLAG_COMPRESSED, rec.form_id);
                group.extend_from_slice(&payload);
            }
            let mut label = [0u8; 4];
            label.copy_from_slice(&sig);
            bytes.extend_from_slice(b"GRUP");
            bytes.extend_from_slice(&((group.len() + HEADER_LEN) as u32).to_le_bytes());
            bytes.extend_from_slice(&label);
            bytes.extend_from_slice(&[0; 12]);
            bytes.extend_from_slice(&group);
        }
        Self::from_bytes(name, bytes)
    }
}

fn file_name(path: &Path) -> String {
    path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

fn u32_at(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap())
}

fn read_at(bytes: &[u8], offset: usize, header_len: usize) -> Option<Rec> {
    let (head, data) = record_parts(bytes, offset, header_len)?;
    Some(Rec {
        sig: head[..4].try_into().unwrap(),
        form_id: u32_at(head, 12),
        flags: u32_at(head, 8),
        version_control: u32_at(head, 16),
        form_version: head.get(20..22).map_or(0, |v| u16::from_le_bytes([v[0], v[1]])),
        version2: head.get(22..24).map_or(0, |v| u16::from_le_bytes([v[0], v[1]])),
        subs: Subrecords(SubrecordData::Raw(&data)).map(|(sig, data)| Sub { sig, data: data.to_vec() }).collect(),
    })
}

fn record_parts(bytes: &[u8], offset: usize, header_len: usize) -> Option<(&[u8], Cow<'_, [u8]>)> {
    let head = bytes.get(offset..offset + header_len)?;
    let size = u32_at(head, 4) as usize;
    let flags = u32_at(head, 8);
    let payload = bytes.get(offset + header_len..offset + header_len + size)?;
    let data = if flags & FLAG_COMPRESSED != 0 && payload.len() >= 4 {
        let mut out = Vec::with_capacity(u32_at(payload, 0) as usize);
        flate2::read::ZlibDecoder::new(&payload[4..]).read_to_end(&mut out).ok()?;
        Cow::Owned(out)
    } else {
        Cow::Borrowed(payload)
    };
    Some((head, data))
}

fn next_subrecord<'a>(data: &mut &'a [u8]) -> Option<(Sig, &'a [u8])> {
    let mut big: Option<usize> = None;
    while data.len() >= 6 {
        let sig: Sig = data[..4].try_into().unwrap();
        let len = u16::from_le_bytes([data[4], data[5]]) as usize;
        *data = &data[6..];
        if sig == *b"XXXX" && data.len() >= 4 {
            big = Some(u32_at(data, 0) as usize);
            *data = &data[len.min(data.len())..];
            continue;
        }
        let len = big.unwrap_or(len).min(data.len());
        let (value, remaining) = data.split_at(len);
        *data = remaining;
        return Some((sig, value));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn own_index_follows_how_the_records_are_stored() {
        let rec = |form_id| Rec { sig: *b"KYWD", form_id, flags: 0, version_control: 0, form_version: 0, version2: 0, subs: Vec::new() };
        let light = Plugin::from_records("SFBGS004.esm", &["Starfield.esm"], &[rec(0xFE00_0017), rec(0x0000_0800)]).unwrap();
        assert_eq!(light.own_index(), 0xFE);
        assert!(light.owns(0x17) && light.read(light.own_index() << 24 | 0x17).is_some());
        let full = Plugin::from_records("Mod.esp", &["Fallout4.esm"], &[rec(0x0100_0800), rec(0xFE00_0001)]).unwrap();
        assert_eq!(full.own_index(), 1);
    }

    #[test]
    fn start_scene_on_end_inserts_enam_after_edid_and_vmad() {
        let sub = |sig: &Sig| Sub { sig: *sig, data: vec![0; 4] };
        let mut rec = Rec { sig: *b"INFO", form_id: 0x800, flags: 0, version_control: 0, form_version: 0, version2: 0, subs: vec![sub(b"EDID"), sub(b"VMAD"), sub(b"DNAM"), sub(b"CTDA")] };
        rec.start_scene_on_end(9, Some(1));
        let order: Vec<Sig> = rec.subs.iter().map(|s| s.sig).collect();
        assert_eq!(order, [*b"EDID", *b"VMAD", *b"ENAM", *b"DNAM", *b"CTDA", *b"TSCE", *b"ALFA"]);
    }
}

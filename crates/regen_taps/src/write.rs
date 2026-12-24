//! Snapshot of a live plugin handle as an uncompressed plugin file.
//!
//! Read-only on the handle: unlike the esp save path it rewrites no FF-prefixed FormIDs and leaves
//! `num_records` alone, so taking a tap cannot change what later stages see. Records are written with
//! their effective (decompressed) subrecords and the compression flag cleared; group order, labels and
//! types are kept. The plugin store lock is held while the file is written.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, BufWriter, Write};
use std::path::Path;

use esp_authoring_core::plugin_runtime::{
    NativePluginSlot, ParsedGroup, ParsedItem, ParsedPlugin, ParsedRecord, ParsedSubrecord, effective_subrecords_for_record,
    plugin_handle_store_ref,
};

pub const COMPRESSED_FLAG: u32 = 0x0004_0000;

#[derive(Clone, Debug, Default)]
pub struct SnapshotStats {
    pub plugin_name: String,
    pub masters: Vec<String>,
    pub records: u64,
    pub bytes: u64,
    pub sig_counts: BTreeMap<String, u64>,
}

/// `sigs` keeps only those record signatures.
pub fn write_handle_snapshot(handle: u64, dir: &Path, sigs: Option<&[[u8; 4]]>) -> io::Result<SnapshotStats> {
    let store = plugin_handle_store_ref().lock().map_err(|e| io::Error::other(format!("plugin store poisoned: {e}")))?;
    let slot = store.get(&handle).ok_or_else(|| io::Error::other(format!("unknown plugin handle {handle}")))?;
    if slot.is_lazy() {
        return Err(io::Error::other(format!("plugin handle {handle} is lazy (index-only); only eager handles can be tapped")));
    }
    write_plugin(&slot.parsed, dir, sigs)
}

pub fn handle_file_path(handle: u64) -> Option<String> {
    let store = plugin_handle_store_ref().lock().ok()?;
    let path = &store.get(&handle)?.parsed.file_path;
    (!path.is_empty()).then(|| path.clone())
}

pub fn write_plugin(plugin: &ParsedPlugin, dir: &Path, sigs: Option<&[[u8; 4]]>) -> io::Result<SnapshotStats> {
    let name = plugin_file_name(plugin);
    let out = BufWriter::with_capacity(8 << 20, File::create(dir.join(&name))?);
    let mut stats = SnapshotStats {
        plugin_name: name,
        masters: plugin.header.masters.clone(),
        ..Default::default()
    };
    stats.bytes = encode_plugin(plugin, None, out, sigs, |_, _| {}, |signature| {
        *stats.sig_counts.entry(signature.to_string()).or_default() += 1;
        stats.records += 1;
    })?;
    Ok(stats)
}

pub fn encode_handle(handle: u64) -> io::Result<(String, Vec<u8>)> {
    encode_handle_sigs(handle, None)
}

/// Every group is kept.
pub fn encode_handle_sigs(handle: u64, sigs: Option<&[[u8; 4]]>) -> io::Result<(String, Vec<u8>)> {
    let store = plugin_handle_store_ref().lock().map_err(|e| io::Error::other(format!("plugin store poisoned: {e}")))?;
    let slot = store.get(&handle).ok_or_else(|| io::Error::other(format!("unknown plugin handle {handle}")))?;
    if slot.is_lazy() {
        return Err(io::Error::other(format!("plugin handle {handle} is lazy (index-only); only eager handles can be encoded")));
    }
    let mut bytes = Vec::new();
    // Sized up front: a buffer doubling to a whole plugin held about three times its size at the last copy.
    encode_plugin(&slot.parsed, Some(slot), &mut bytes, sigs, |out, size| out.reserve_exact(size), |_| {})?;
    Ok((plugin_file_name(&slot.parsed), bytes))
}

/// A lookup-only view. Preserve every occurrence of selected IDs in file order, and a record
/// from each plugin index so readers still infer the same own index for light and medium plugins.
pub fn encode_handle_record_ids(handle: u64, keep: impl Fn(u32) -> bool) -> io::Result<(String, Vec<u8>)> {
    encode_selected_ids::<false>(handle, keep)
}

/// As [`encode_handle_record_ids`], retaining the ancestry of every included record.
pub fn encode_handle_record_ids_with_groups(handle: u64, keep: impl Fn(u32) -> bool) -> io::Result<(String, Vec<u8>)> {
    encode_selected_ids::<true>(handle, keep)
}

fn encode_selected_ids<const GROUPS: bool>(handle: u64, keep: impl Fn(u32) -> bool) -> io::Result<(String, Vec<u8>)> {
    let mut seen = [false; 256];
    encode_view::<GROUPS>(handle, false, |record, writer| {
        let first = !std::mem::replace(&mut seen[(record.form_id >> 24) as usize], true);
        if first || keep(record.form_id) {
            writer.complete_record(record)?;
        }
        Ok(())
    })
}

/// Retain every group and record header, including shadowed IDs. Include complete records
/// selected by signature or field presence, and just the requested lookup fields on all others.
pub fn encode_handle_indexed_view(
    handle: u64, signatures: &[&str], complete_if_present: &[&str], lookup_fields: &[&str],
) -> io::Result<(String, Vec<u8>)> {
    encode_view::<true>(handle, true, |record, writer| {
        let full = signatures.contains(&record.signature.as_str());
        if full {
            return writer.complete_record(record);
        }
        if complete_if_present.is_empty() && lookup_fields.is_empty() {
            return writer.record(record, &[]);
        }
        if let Some(raw) = writer.packed_payload(record) {
            let fields = crate::read::subrecords(raw);
            if fields.clone().any(|(sig, _)| complete_if_present.iter().any(|field| field.as_bytes() == sig)) {
                writer.record_header(record, checked_u32(raw.len() as u64)?)?;
                return writer.put(raw);
            }
            if lookup_fields.is_empty() {
                return writer.record(record, &[]);
            }
            return writer.record_fields(record, fields.filter(|(sig, _)| lookup_fields.iter().any(|field| field.as_bytes() == sig)));
        }
        let subs = effective_subrecords_for_record(record);
        if subs.iter().any(|sub| complete_if_present.contains(&sub.signature.as_str())) {
            writer.record(record, &subs)
        } else if lookup_fields.is_empty() {
            writer.record(record, &[])
        } else {
            writer.record_fields(record, subs.iter().filter(|sub| lookup_fields.contains(&sub.signature.as_str()))
                .map(|sub| (sig4(sub.signature.as_str()), sub.data.as_ref())))
        }
    })
}

pub fn encode_handle_signature_view(handle: u64, signatures: &[&str]) -> io::Result<(String, Vec<u8>)> {
    encode_handle_indexed_view(handle, signatures, &[], &[])
}

fn encode_view<const GROUPS: bool>(
    handle: u64, empty_groups: bool, mut record: impl FnMut(&ParsedRecord, &mut Writer<'_, Vec<u8>>) -> io::Result<()>,
) -> io::Result<(String, Vec<u8>)> {
    fn visit<const GROUPS: bool>(
        items: &[ParsedItem], empty_groups: bool, emit: &mut impl FnMut(&ParsedRecord, &mut Writer<'_, Vec<u8>>) -> io::Result<()>, writer: &mut Writer<'_, Vec<u8>>,
    ) -> io::Result<()> {
        for item in items {
            match item {
                ParsedItem::Group(group) => {
                    let start = writer.out.len();
                    let head = writer.header_size.max(16);
                    if GROUPS {
                        writer.out.resize(start + head, 0);
                    }
                    visit::<GROUPS>(&group.children, empty_groups, emit, writer)?;
                    if GROUPS {
                        let size = writer.out.len() - start;
                        if size == head && !empty_groups {
                            writer.out.truncate(start);
                        } else {
                            group_header(&mut writer.out[start..start + head], group, checked_u32(size as u64)?);
                            writer.written += head as u64;
                        }
                    }
                }
                ParsedItem::Record(record) => emit(record, writer)?,
            }
        }
        Ok(())
    }
    let store = plugin_handle_store_ref().lock().map_err(|e| io::Error::other(format!("plugin store poisoned: {e}")))?;
    let slot = store.get(&handle).ok_or_else(|| io::Error::other(format!("unknown plugin handle {handle}")))?;
    if slot.is_lazy() {
        return Err(io::Error::other(format!("plugin handle {handle} is lazy (index-only); only eager handles can be encoded")));
    }
    let plugin = &slot.parsed;
    let mut writer = Writer { out: Vec::new(), header_size: plugin.header_size, sigs: None, slot: Some(slot), written: 0 };
    writer.tes4(plugin)?;
    visit::<GROUPS>(&plugin.root_items, empty_groups, &mut record, &mut writer)?;
    Ok((plugin_file_name(plugin), writer.out))
}

fn plugin_file_name(plugin: &ParsedPlugin) -> String {
    if plugin.plugin_name.is_empty() { "target.esp".to_string() } else { plugin.plugin_name.clone() }
}

fn group_header(head: &mut [u8], group: &ParsedGroup, size: u32) {
    head[..4].copy_from_slice(b"GRUP");
    head[4..8].copy_from_slice(&size.to_le_bytes());
    head[8..12].copy_from_slice(&group.label);
    head[12..16].copy_from_slice(&group.group_type.to_le_bytes());
    let n = group.tail.len().min(head.len() - 16);
    head[16..16 + n].copy_from_slice(&group.tail[..n]);
}

/// `reserve` gets the encoded size before anything is written.
fn encode_plugin<W: Write>(
    plugin: &ParsedPlugin,
    slot: Option<&NativePluginSlot>,
    out: W,
    sigs: Option<&[[u8; 4]]>,
    reserve: impl FnOnce(&mut W, usize),
    mut observe_signature: impl FnMut(&str),
) -> io::Result<u64> {
    let mut writer = Writer { out, header_size: plugin.header_size, sigs, slot, written: 0 };
    let mut group_sizes = Vec::new();
    let total = plugin.header_size as u64 + payload_size(&header_subrecords(plugin))
        + plugin.root_items.iter().map(|item| writer.item_size(item, &mut group_sizes)).sum::<u64>();
    reserve(&mut writer.out, usize::try_from(total).map_err(io::Error::other)?);
    writer.tes4(plugin)?;
    let mut sizes = group_sizes.into_iter();
    for item in &plugin.root_items {
        writer.item(item, &mut sizes, &mut observe_signature)?;
    }
    writer.out.flush()?;
    Ok(writer.written)
}

struct Writer<'a, W: Write> {
    out: W,
    header_size: usize,
    sigs: Option<&'a [[u8; 4]]>,
    slot: Option<&'a NativePluginSlot>,
    written: u64,
}

impl<W: Write> Writer<'_, W> {
    fn put(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.written += bytes.len() as u64;
        self.out.write_all(bytes)
    }

    fn keeps(&self, record: &ParsedRecord) -> bool {
        self.sigs.is_none_or(|sigs| sigs.iter().any(|s| s == record.signature.as_bytes()))
    }

    fn packed_payload<'a>(&self, record: &'a ParsedRecord) -> Option<&'a [u8]> {
        if record.subrecords.is_empty() && record.flags & COMPRESSED_FLAG == 0 && record.parse_error.is_none() {
            self.slot?.packed_placed_payload(record)
        } else {
            None
        }
    }

    fn complete_record(&mut self, record: &ParsedRecord) -> io::Result<()> {
        if let Some(bytes) = self.packed_payload(record) {
            self.record_header(record, checked_u32(bytes.len() as u64)?)?;
            return self.put(bytes);
        }
        self.record(record, &effective_subrecords_for_record(record))
    }

    fn item_size(&self, item: &ParsedItem, group_sizes: &mut Vec<u64>) -> u64 {
        match item {
            ParsedItem::Record(record) if self.keeps(record) => {
                self.header_size as u64 + self.packed_payload(record).map_or_else(|| payload_size(&effective_subrecords_for_record(record)), |b| b.len() as u64)
            }
            ParsedItem::Record(_) => 0,
            ParsedItem::Group(group) => {
                let index = group_sizes.len();
                group_sizes.push(0);
                let size = self.header_size as u64 + group.children.iter().map(|child| self.item_size(child, group_sizes)).sum::<u64>();
                group_sizes[index] = size;
                size
            }
        }
    }

    fn item(&mut self, item: &ParsedItem, group_sizes: &mut impl Iterator<Item = u64>, observe_signature: &mut impl FnMut(&str)) -> io::Result<()> {
        match item {
            ParsedItem::Record(record) if self.keeps(record) => {
                observe_signature(record.signature.as_str());
                self.complete_record(record)
            }
            ParsedItem::Record(_) => Ok(()),
            ParsedItem::Group(group) => {
                let mut head = vec![0u8; self.header_size.max(16)];
                let size = group_sizes.next().expect("one size per group in file order");
                group_header(&mut head, group, checked_u32(size)?);
                self.put(&head)?;
                for child in &group.children {
                    self.item(child, group_sizes, observe_signature)?;
                }
                Ok(())
            }
        }
    }

    fn record(&mut self, record: &ParsedRecord, subs: &[ParsedSubrecord]) -> io::Result<()> {
        self.record_fields(record, subs.iter().map(|sub| (sig4(sub.signature.as_str()), sub.data.as_ref())))
    }

    fn record_fields<'a>(&mut self, record: &ParsedRecord, subs: impl Iterator<Item = ([u8; 4], &'a [u8])> + Clone) -> io::Result<()> {
        let size = checked_u32(subs.clone().map(|(_, data)| subrecord_size(data.len())).sum())?;
        self.record_header(record, size)?;
        for (sig, data) in subs {
            let (head, len) = subrecord_header(sig, data.len());
            self.put(&head[..len])?;
            self.put(data)?;
        }
        Ok(())
    }

    fn record_header(&mut self, record: &ParsedRecord, size: u32) -> io::Result<()> {
        let mut head = [0; 24];
        head[..4].copy_from_slice(&sig4(record.signature.as_str()));
        head[4..8].copy_from_slice(&size.to_le_bytes());
        head[8..12].copy_from_slice(&(record.flags & !COMPRESSED_FLAG).to_le_bytes());
        head[12..16].copy_from_slice(&record.form_id.to_le_bytes());
        head[16..20].copy_from_slice(&record.version_control.to_le_bytes());
        head[20..22].copy_from_slice(&record.form_version.unwrap_or(0).to_le_bytes());
        head[22..24].copy_from_slice(&record.version2.unwrap_or(0).to_le_bytes());
        self.put(&head[..if self.header_size >= 24 { 24 } else { 20 }])
    }

    fn tes4(&mut self, plugin: &ParsedPlugin) -> io::Result<()> {
        let subs = header_subrecords(plugin);
        let record = ParsedRecord {
            signature: "TES4".into(),
            form_id: 0,
            flags: plugin.header.flags,
            version_control: plugin.header.version_control,
            form_version: plugin.header.form_version,
            version2: plugin.header.version2,
            subrecords: subs,
            raw_payload: None,
            parse_error: None,
        };
        let subs = record.subrecords.clone();
        self.record(&record, &subs)
    }
}

/// The TES4 subrecords as esp writes them, without its save-time `num_records` recount.
fn header_subrecords(plugin: &ParsedPlugin) -> Vec<ParsedSubrecord> {
    let header = &plugin.header;
    if !header.raw_subrecords.is_empty() {
        return header.raw_subrecords.clone();
    }
    let sub = |sig: &str, data: Vec<u8>| ParsedSubrecord { signature: sig.into(), data: data.into(), semantic_type: None };
    let zstring = |text: &str| {
        let mut bytes: Vec<u8> = text.chars().map(|c| if (c as u32) < 256 { c as u8 } else { b'?' }).collect();
        bytes.push(0);
        bytes
    };
    let mut hedr = header.hedr_raw.as_ref().map(|b| b.to_vec()).filter(|b| b.len() >= 12).unwrap_or_else(|| vec![0; 12]);
    hedr[0..4].copy_from_slice(&header.version.to_le_bytes());
    hedr[4..8].copy_from_slice(&header.num_records.to_le_bytes());
    hedr[8..12].copy_from_slice(&header.next_object_id.to_le_bytes());
    let mut out = vec![sub("HEDR", hedr)];
    if !header.author.is_empty() {
        out.push(sub("CNAM", zstring(&header.author)));
    }
    if !header.description.is_empty() {
        out.push(sub("SNAM", zstring(&header.description)));
    }
    for (index, master) in header.masters.iter().enumerate() {
        out.push(sub("MAST", zstring(master)));
        out.push(sub("DATA", header.master_sizes.get(index).copied().unwrap_or(0).to_le_bytes().to_vec()));
    }
    if !header.overridden_forms.is_empty() {
        out.push(sub("ONAM", header.overridden_forms.iter().flat_map(|f| f.to_le_bytes()).collect()));
    }
    out.extend(header.extra_subrecords.iter().cloned());
    out
}

fn payload_size(subs: &[ParsedSubrecord]) -> u64 {
    subs.iter().map(|s| subrecord_size(s.data.len())).sum()
}

fn subrecord_size(len: usize) -> u64 {
    if len > 0xFFFF { 10 + 6 + len as u64 } else { 6 + len as u64 }
}

pub fn encode_subrecord(out: &mut Vec<u8>, sig: [u8; 4], data: &[u8]) {
    let (head, len) = subrecord_header(sig, data.len());
    out.extend_from_slice(&head[..len]);
    out.extend_from_slice(data);
}

fn subrecord_header(sig: [u8; 4], len: usize) -> ([u8; 16], usize) {
    let mut head = [0; 16];
    if len > 0xFFFF {
        head[..4].copy_from_slice(b"XXXX");
        head[4..6].copy_from_slice(&4u16.to_le_bytes());
        head[6..10].copy_from_slice(&(len as u32).to_le_bytes());
        head[10..14].copy_from_slice(&sig);
        (head, 16)
    } else {
        head[..4].copy_from_slice(&sig);
        head[4..6].copy_from_slice(&(len as u16).to_le_bytes());
        (head, 6)
    }
}

fn sig4(text: &str) -> [u8; 4] {
    let mut sig = [b' '; 4];
    for (slot, byte) in sig.iter_mut().zip(text.bytes()) {
        *slot = byte;
    }
    sig
}

fn checked_u32(size: u64) -> io::Result<u32> {
    u32::try_from(size).map_err(|_| io::Error::other(format!("size {size} does not fit a plugin size field")))
}


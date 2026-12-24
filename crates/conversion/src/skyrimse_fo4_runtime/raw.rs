//! Raw-record reads for the NorthernFables catalog writers: subrecord bytes straight from the plugin handles, no schema decode.

use conv_core::error::ConversionError;
use std::sync::Arc;

use bytes::Bytes;
use esp_authoring_core::plugin_runtime::{ParsedSubrecord, effective_subrecords_for_record};
use smol_str::SmolStr;

use conv_legacy_model::ids::{FormKey, SigCode};
use crate::run::ConversionRun;
use crate::session::{HandleRawScan, open_session};
use conv_legacy_model::sym::{StringInterner, Sym};

pub(crate) const DELETED: u32 = 0x20;

#[derive(Clone, Debug)]
pub(crate) struct RawRecord {
    pub sig: [u8; 4],
    pub key: FormKey,
    pub flags: u32,
    pub subs: Vec<([u8; 4], Bytes)>,
    /// `FULL` as text (an lstring resolved through the plugin's string tables).
    pub full: Option<String>,
    /// `DESC` as text, resolved like `full`.
    pub desc: Option<String>,
    /// The plugin of each raw FormID index: the file's masters, then the file itself.
    files: Arc<[Sym]>,
}

impl RawRecord {
    pub fn deleted(&self) -> bool {
        self.flags & DELETED != 0
    }

    pub fn first(&self, sig: &[u8; 4]) -> Option<&[u8]> {
        self.subs.iter().find(|(s, _)| s == sig).map(|(_, d)| &d[..])
    }

    pub fn all<'a>(&'a self, sig: &'a [u8; 4]) -> impl Iterator<Item = &'a [u8]> + 'a {
        self.subs.iter().filter(move |(s, _)| s == sig).map(|(_, d)| &d[..])
    }

    /// A zstring subrecord, decoded as the schema decoder did.
    pub fn text(&self, sig: &[u8; 4]) -> Option<String> {
        self.first(sig).map(crate::session::zstring)
    }

    pub fn eid(&self) -> Option<String> {
        self.text(b"EDID")
    }

    /// A raw FormID in this record's file, as the schema decoder resolved it (0 is none).
    pub fn form(&self, raw: u32) -> Option<FormKey> {
        if raw == 0 {
            return None;
        }
        let index = ((raw >> 24) as usize).min(self.files.len() - 1);
        Some(FormKey { local: raw & 0x00FF_FFFF, plugin: self.files[index] })
    }

    pub fn form_at(&self, data: &[u8], offset: usize) -> Option<FormKey> {
        self.form(u32_at(data, offset)?)
    }

    pub fn form_of(&self, sig: &[u8; 4]) -> Option<FormKey> {
        self.first(sig).filter(|data| data.len() == 4).and_then(|data| self.form_at(data, 0))
    }

    /// The raw FormID that names `key` in this record's file.
    pub fn raw_of(&self, key: FormKey) -> Option<u32> {
        let index = self.files.iter().position(|plugin| *plugin == key.plugin)?;
        Some((index as u32) << 24 | key.local)
    }

    /// Inserts `subs` (one signature, an FO4 target record) before the first subrecord the FO4 schema lists later.
    pub fn insert_in_fo4_order(&mut self, subs: Vec<([u8; 4], Bytes)>) {
        let Some(sig) = subs.first().map(|(sig, _)| *sig) else { return };
        let schema = esp_authoring_core::plugin_runtime::compiled_schema_for_game_str("fo4").expect("the fo4 schema is built in");
        let rank = |s: &[u8; 4]| {
            let spec = schema.record_def(std::str::from_utf8(&self.sig).ok()?)?;
            spec.subrecords.iter().position(|d| d.id.as_bytes() == s)
        };
        let own = rank(&sig);
        let at = own
            .and_then(|own| self.subs.iter().position(|(s, _)| rank(s).is_some_and(|r| r > own)))
            .unwrap_or(self.subs.len());
        self.subs.splice(at..at, subs);
    }
}

#[cfg(test)]
impl RawRecord {
    /// `files`: the record file's masters, then the file itself.
    pub fn new(sig: &[u8; 4], key: FormKey, subs: Vec<(&[u8; 4], Vec<u8>)>, files: &[Sym]) -> Self {
        RawRecord {
            sig: *sig,
            key,
            flags: 0,
            subs: subs.into_iter().map(|(sig, data)| (*sig, data.into())).collect(),
            full: None,
            desc: None,
            files: files.into(),
        }
    }
}

pub(crate) fn u32_at(data: &[u8], offset: usize) -> Option<u32> {
    data.get(offset..offset + 4).map(|word| u32::from_le_bytes(word.try_into().unwrap()))
}

pub(crate) fn f32_at(data: &[u8], offset: usize) -> Option<f32> {
    u32_at(data, offset).map(f32::from_bits)
}

pub(crate) fn u16_at(data: &[u8], offset: usize) -> Option<u16> {
    data.get(offset..offset + 2).map(|word| u16::from_le_bytes(word.try_into().unwrap()))
}

struct Scan<'s> {
    scan: HandleRawScan<'s>,
    plugin: String,
    files: Arc<[Sym]>,
}

/// The run's source, target and target-master handles, read raw.
pub(crate) struct Reader<'s> {
    scans: Vec<Scan<'s>>,
    output: Sym,
    interner: &'s StringInterner,
}

impl Reader<'_> {
    /// Source records of `sig`, in the handle's index order.
    pub fn source_keys(&self, sig: [u8; 4]) -> Vec<FormKey> {
        self.keys(0, sig)
    }

    /// Target records of `sig` (own and master overrides), in the handle's index order.
    pub fn target_keys(&self, sig: [u8; 4]) -> Vec<FormKey> {
        self.keys(1, sig)
    }

    fn keys(&self, index: usize, sig: [u8; 4]) -> Vec<FormKey> {
        self.scans[index]
            .scan
            .record_identities_of_sig(SigCode(sig))
            .map(|(key, _)| FormKey { local: key.object_id, plugin: self.interner.intern(&key.plugin) })
            .collect()
    }

    /// Which of `keys` a source record of `signatures` names, in a field or a script property (VMAD).
    pub fn source_referenced(&self, keys: &[FormKey], signatures: &[&str]) -> std::collections::HashSet<FormKey> {
        let query = |key: &FormKey| Some(format!("{}:{:06X}", self.interner.resolve(key.plugin)?, key.local));
        let queries: Vec<String> = keys.iter().filter_map(query).collect();
        let found = self.scans[0].scan.referencing_form_keys_by_query_from_signatures(&queries, signatures);
        keys.iter()
            .filter(|key| query(key).and_then(|text| found.get(&text)).is_some_and(|referrers| !referrers.is_empty()))
            .copied()
            .collect()
    }

    pub fn source(&self, key: FormKey) -> Result<RawRecord, ConversionError> {
        self.get(0, key).ok_or_else(|| ConversionError::InvalidData(format!("no source record {}", key.format(self.interner))))
    }

    /// Reads like `read_target_record_if_available`: own records from the target, a master's from its handle, else none.
    pub fn target(&self, key: FormKey) -> Option<RawRecord> {
        self.get(self.target_scan(key)?, key)
    }

    /// The signature of the record [`Self::target`] would read, from the index alone.
    pub fn target_sig(&self, key: FormKey) -> Option<[u8; 4]> {
        let plugin = self.interner.resolve(key.plugin)?;
        let (_, sig, _) = self.scans[self.target_scan(key)?].scan.record_metadata_by_form_key(&format!("{plugin}:{:06X}", key.local))?;
        sig.as_bytes().try_into().ok()
    }

    fn target_scan(&self, key: FormKey) -> Option<usize> {
        if key.plugin == self.output {
            return Some(1);
        }
        let plugin = self.interner.resolve(key.plugin)?;
        (2..self.scans.len()).find(|&i| self.scans[i].plugin.eq_ignore_ascii_case(plugin))
    }

    fn get(&self, index: usize, key: FormKey) -> Option<RawRecord> {
        let scan = &self.scans[index];
        let plugin = self.interner.resolve(key.plugin)?;
        let (raw, ..) = scan.scan.record_metadata_by_form_key(&format!("{plugin}:{:06X}", key.local))?;
        scan.scan.with_record(raw, |record| {
            let subs = effective_subrecords_for_record(record);
            let lstring = |sig: &str| subs.iter().find(|s| s.signature == sig).and_then(|s| scan.scan.lstring(&s.data));
            let (full, desc) = (lstring("FULL"), lstring("DESC"));
            RawRecord {
                sig: sig4(&record.signature),
                key,
                flags: record.flags,
                subs: subs.iter().map(|s| (sig4(&s.signature), s.data.clone())).collect(),
                full,
                desc,
                files: scan.files.clone(),
            }
        })
    }
}

fn sig4(sig: &SmolStr) -> [u8; 4] {
    sig.as_bytes().try_into().unwrap_or(*b"????")
}

/// Run `f` over the run's handles (one session; the plugin store stays locked inside `f`).
pub(crate) fn read<R>(run: &ConversionRun, f: impl FnOnce(&Reader<'_>) -> Result<R, ConversionError>) -> Result<R, ConversionError> {
    let mut ids = vec![run.source_handle_id, run.target_handle_id];
    ids.extend(run.target_master_handles().map(|(_, handle)| handle));
    let mut session = open_session(run.target_handle_id, Some(run.source_handle_id)).map_err(ConversionError::external)?;
    let scans = session
        .handle_raw_scans(&ids).map_err(ConversionError::external)?
        .into_iter()
        .map(|scan| {
            let (masters, plugin) = scan.load_order();
            let files = masters.iter().map(String::as_str).chain([plugin]).map(|name| run.interner.intern(name)).collect();
            let plugin = plugin.to_string();
            Scan { scan, plugin, files }
        })
        .collect();
    f(&Reader { scans, output: run.interner.intern(&run.config.output_plugin_name), interner: &run.interner })
}

pub(crate) fn write_target(run: &ConversionRun, records: Vec<RawRecord>) -> Result<(), ConversionError> {
    if records.is_empty() {
        return Ok(());
    }
    let mut session = open_session(run.target_handle_id, None).map_err(ConversionError::external)?;
    let masters = session.target_masters().len() as u32;
    for record in records {
        let subs = record
            .subs
            .into_iter()
            .map(|(sig, data)| {
                Ok(ParsedSubrecord {
                    signature: SmolStr::new(std::str::from_utf8(&sig).map_err(ConversionError::external)?),
                    data,
                    semantic_type: None,
                })
            })
            .collect::<Result<Vec<_>, ConversionError>>()?;
        session
            .set_target_subrecords(masters << 24 | record.key.local, subs).map_err(ConversionError::external)?;
    }
    Ok(())
}

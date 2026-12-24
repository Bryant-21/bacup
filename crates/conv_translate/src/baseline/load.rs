//! Streaming reader for a capture (`translate-baseline-dumps/<pair>/baseline/` or a fixture dir): run info,
//! per-step rows, per-record outcomes, side state and string tables. Formats: the dumps' README.

use conv_core::error::ConversionError;
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::marker::PhantomData;
use std::path::{Path, PathBuf};

use conv_core::plugin::Sub;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer};
use serde_json::Value;

pub const STEPS: [&str; 10] = ["decode", "pre", "map", "pass_a", "post", "target_hook", "class_a", "normalize", "paths", "encode"];

#[derive(Clone, Debug, Deserialize)]
pub struct RunInfo {
    pub source_game: String,
    pub target_game: String,
    pub source_plugin: String,
    #[serde(default)]
    pub source_masters: Vec<String>,
    pub source_localized: bool,
    pub output_plugin: String,
    #[serde(default)]
    pub target_masters: Vec<String>,
    pub enumerated: u64,
}

/// A site as dumped: `[kind, sub, off, value]`.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DumpSite {
    /// `f` FormRef, `t` lstring text, `i` unresolved lstring id.
    pub kind: char,
    pub sub: u32,
    pub off: u32,
    /// FormKey text (`%06X@Plugin`), the text, or the id in decimal.
    pub value: String,
}

impl<'de> Deserialize<'de> for DumpSite {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let (kind, sub, off, value): (String, u32, u32, Value) = Deserialize::deserialize(d)?;
        let value = match value {
            Value::String(s) => s,
            other => other.to_string(),
        };
        Ok(DumpSite { kind: kind.chars().next().unwrap_or('?'), sub, off, value })
    }
}

fn hex_subs<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<Sub>, D::Error> {
    let raw: Vec<(String, String)> = Deserialize::deserialize(d)?;
    raw.into_iter()
        .map(|(sig, data)| {
            let mut s = [b' '; 4];
            for (dst, src) in s.iter_mut().zip(sig.bytes()) {
                *dst = src;
            }
            Ok(Sub { sig: s, data: hex::decode(&data).map_err(serde::de::Error::custom)? })
        })
        .collect()
}

/// One record at one step. Main and tail rows; `encode` rows fill `fid`/`vc`/`fv`/`extra` instead of
/// `fk`/`eid`/`rwarn`/`err`.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct StepRow {
    pub i: u64,
    /// `QuestChild` / `TopicChildInfo` for tail rows.
    pub mode: Option<String>,
    pub src: String,
    pub sig: String,
    pub fk: Option<String>,
    pub flags: u32,
    pub eid: Option<String>,
    #[serde(deserialize_with = "hex_subs")]
    pub subs: Vec<Sub>,
    pub sites: Vec<DumpSite>,
    pub rwarn: Vec<String>,
    pub err: Option<String>,
    pub fid: Option<u32>,
    pub vc: Option<u32>,
    pub fv: Option<u16>,
    pub extra: Vec<StepRow>,
    pub dropped_at_encode: bool,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct RecordRow {
    pub i: u64,
    pub src: String,
    pub src_sig: String,
    pub seen: bool,
    /// translated | dropped | deferred | failed | vanilla_remapped
    pub disposition: String,
    pub warnings: Vec<String>,
    pub decisions: Vec<(String, String)>,
    pub deferred: Vec<(String, String)>,
    pub fnv_scri_links: Vec<(String, String)>,
    pub collision_donor: Option<String>,
    pub unresolved_source_refs: Value,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct DumpStrings {
    pub default_language: String,
    pub table_types: Vec<(u32, String)>,
    pub by_language: std::collections::BTreeMap<String, Vec<(u32, String)>>,
    pub target_localized: bool,
}

pub struct Capture {
    pub dir: PathBuf,
    pub run: RunInfo,
}

impl Capture {
    /// `dir` holds `run.json` (a pair's `baseline/` dir or a fixture dir).
    pub fn open(dir: &Path) -> Result<Self, ConversionError> {
        let text = source_vfs::read_to_string(dir.join("run.json")).map_err(|e| ConversionError::context(format!("{}: {e}", dir.display()), e))?;
        let run = serde_json::from_str(&text).map_err(|e| ConversionError::context(format!("{}: {e}", dir.display()), e))?;
        Ok(Capture { dir: dir.to_path_buf(), run })
    }

    pub fn step_lines(&self, step: &str) -> Result<Lines, ConversionError> {
        Lines::open(&self.dir.join("steps").join(format!("{step}.jsonl.zst")))
    }

    /// The main (`tail = false`) or quest-child tail step file.
    pub fn lines(&self, step: &str, tail: bool) -> Result<Lines, ConversionError> {
        Lines::open(&self.dir.join(if tail { "tail" } else { "steps" }).join(format!("{step}.jsonl.zst")))
    }

    pub fn steps(&self, step: &str) -> Result<Rows<StepRow>, ConversionError> {
        self.step_lines(step).map(Rows::new)
    }

    pub fn tail(&self, step: &str) -> Result<Rows<StepRow>, ConversionError> {
        Lines::open(&self.dir.join("tail").join(format!("{step}.jsonl.zst"))).map(Rows::new)
    }

    pub fn records(&self) -> Result<Rows<RecordRow>, ConversionError> {
        Lines::open(&self.dir.join("records.jsonl.zst")).map(Rows::new)
    }

    /// The run state after translate (one document; typed by the lanes that read it).
    pub fn side_state(&self) -> Result<Value, ConversionError> {
        read_doc(&self.dir.join("side_state.json.zst"))
    }

    pub fn strings(&self) -> Result<DumpStrings, ConversionError> {
        let value = read_doc(&self.dir.join("strings.json.zst"))?;
        serde_json::from_value(value).map_err(|e| ConversionError::context(format!("strings: {e}"), e))
    }
}

fn read_doc(path: &Path) -> Result<Value, ConversionError> {
    #[expect(clippy::disallowed_methods, reason = "parity baseline files, never game sources")]
    let file = File::open(path).map_err(|e| ConversionError::context(format!("{}: {e}", path.display()), e))?;
    let reader = zstd::stream::read::Decoder::new(file).map_err(|e| ConversionError::context(format!("{}: {e}", path.display()), e))?;
    serde_json::from_reader(BufReader::new(reader)).map_err(|e| ConversionError::context(format!("{}: {e}", path.display()), e))
}

/// The raw JSON lines of a `.jsonl.zst` file (parse in parallel with [`parse_row`]).
pub struct Lines {
    path: PathBuf,
    inner: std::io::Lines<BufReader<zstd::stream::read::Decoder<'static, BufReader<File>>>>,
}

impl Lines {
    pub fn open(path: &Path) -> Result<Self, ConversionError> {
        #[expect(clippy::disallowed_methods, reason = "parity baseline files, never game sources")]
        let file = File::open(path).map_err(|e| ConversionError::context(format!("{}: {e}", path.display()), e))?;
        let reader = zstd::stream::read::Decoder::new(file).map_err(|e| ConversionError::context(format!("{}: {e}", path.display()), e))?;
        Ok(Lines { path: path.to_path_buf(), inner: BufReader::with_capacity(1 << 20, reader).lines() })
    }

    pub fn chunk(&mut self, n: usize) -> Result<Vec<String>, ConversionError> {
        let mut out = Vec::with_capacity(n);
        for line in self.inner.by_ref().take(n) {
            out.push(line.map_err(|e| ConversionError::context(format!("{}: {e}", self.path.display()), e))?);
        }
        Ok(out)
    }
}

pub fn parse_row<T: DeserializeOwned>(line: &str) -> Result<T, ConversionError> {
    serde_json::from_str(line).map_err(|e| ConversionError::context(format!("{e}: {}", &line[..line.len().min(200)]), e))
}

pub struct Rows<T> {
    lines: Lines,
    _t: PhantomData<T>,
}

impl<T> Rows<T> {
    fn new(lines: Lines) -> Self {
        Rows { lines, _t: PhantomData }
    }
}

impl<T: DeserializeOwned> Iterator for Rows<T> {
    type Item = Result<T, ConversionError>;

    fn next(&mut self) -> Option<Self::Item> {
        let line = self.lines.inner.next()?;
        Some(line.map_err(ConversionError::from).and_then(|l| parse_row(&l)))
    }
}

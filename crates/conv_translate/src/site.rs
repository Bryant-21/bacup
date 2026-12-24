//! Late-bound values inside a `TRec`. A `FormRef` is a FormKey at a byte offset whose bytes hold a
//! placeholder until pass E knows the target master list; an `LStr` is a localized string whose id is
//! allocated in pass E order.

use rustc_hash::FxHashMap;

/// `local` is the 24-bit object id; `plugin` indexes [`PluginNames`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FormKey {
    pub plugin: u16,
    pub local: u32,
}

/// Plugin names a run's FormKeys refer to (source, its masters, target masters, output). Lookups are
/// case-insensitive; the first spelling is kept.
#[derive(Clone, Debug, Default)]
pub struct PluginNames {
    names: Vec<String>,
    by_lower: FxHashMap<String, u16>,
}

impl PluginNames {
    pub fn intern(&mut self, name: &str) -> u16 {
        let lower = name.to_ascii_lowercase();
        if let Some(id) = self.by_lower.get(&lower) {
            return *id;
        }
        let id = u16::try_from(self.names.len()).expect("more than 65535 plugin names");
        self.names.push(name.to_string());
        self.by_lower.insert(lower, id);
        id
    }

    pub fn get(&self, name: &str) -> Option<u16> {
        self.by_lower.get(&name.to_ascii_lowercase()).copied()
    }

    pub fn name(&self, id: u16) -> &str {
        &self.names[id as usize]
    }

    pub fn names(&self) -> &[String] {
        &self.names
    }

    /// `%06X@Plugin`, the baseline dumps' spelling.
    pub fn render(&self, key: FormKey) -> String {
        format!("{:06X}@{}", key.local, self.name(key.plugin))
    }

    /// `XXXXXX@Plugin` or `XXXXXX:Plugin` (modkit spelling).
    pub fn parse(&mut self, text: &str) -> Option<FormKey> {
        let (hex, plugin) = text.split_once('@').or_else(|| text.split_once(':'))?;
        let local = u32::from_str_radix(hex.trim(), 16).ok()? & 0x00FF_FFFF;
        Some(FormKey { plugin: self.intern(plugin.trim()), local })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LStr {
    /// Resolved text; the bytes hold `00000000` until pass E allocates the target id.
    Text(String),
    /// A source string id the source tables could not resolve; the bytes hold that id.
    Id(u32),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SiteKind {
    FormRef(FormKey),
    LStr(LStr),
}

/// A late-bound value at `off` inside subrecord `sub` of its `TRec`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Site {
    pub sub: u32,
    pub off: u32,
    pub kind: SiteKind,
}

impl Site {
    /// The 4 bytes a site holds before pass E: a FormRef's object id with master byte 00, a text
    /// lstring 0, an unresolved lstring its source id.
    pub fn placeholder(&self) -> [u8; 4] {
        match &self.kind {
            SiteKind::FormRef(key) => (key.local & 0x00FF_FFFF).to_le_bytes(),
            SiteKind::LStr(LStr::Text(_)) => [0; 4],
            SiteKind::LStr(LStr::Id(id)) => id.to_le_bytes(),
        }
    }
}

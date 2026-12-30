//! Fallout: London's asset stage. Every London file is classified against Fallout 4's archives: a London-only path ships
//! as is, a byte-identical copy of a vanilla file is dropped, and a changed one moves below `FOLON/` under its asset root
//! (`textures/x.dds` -> `textures/FOLON/x.dds`). NIFs, materials, records, FaceGen and voices then follow the move.

pub mod records;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use aho_corasick::{AhoCorasick, AhoCorasickBuilder, MatchKind};
use bsarchive_native::archive_api::MountedArchive;
use rayon::prelude::*;
use rustc_hash::{FxHashMap, FxHashSet};
use serde::Serialize;

use crate::london_pad::{PREFIX, is_pad_file};
use crate::target_assets::TargetAssetStore;

const ROOTS: [&str; 12] =
    ["meshes", "textures", "materials", "sound", "music", "interface", "scripts", "vis", "lodsettings", "strings", "programs", "video"];
const FACEGEOM: &str = "meshes/actors/character/facegendata/facegeom/fallout4.esm/";
const FACETINT: &str = "textures/actors/character/facecustomization/fallout4.esm/";
const VOICE: &str = "sound/voice/fallout4.esm/";
/// Longest path a length-prefixed string may hold before the scan gives up on it.
const MAX_PATH: usize = 512;
/// The NIF version Fallout 4, Fallout 76 and Starfield write (20.2.0.7).
const NIF_VERSION: u32 = 0x1402_0007;

/// Fallout 4's own files, by lowercase forward-slash key.
pub trait VanillaFiles: Sync {
    fn size(&self, key: &str) -> Option<u64>;
    fn read(&self, key: &str) -> Result<Vec<u8>, String>;
    fn keys_under(&self, prefix: &str) -> Vec<String>;
}

impl VanillaFiles for TargetAssetStore {
    fn size(&self, key: &str) -> Option<u64> {
        self.resolve(key).and_then(|path| source_vfs::len(path).ok())
    }
    fn read(&self, key: &str) -> Result<Vec<u8>, String> {
        let path = self.resolve(key).ok_or_else(|| format!("Fallout 4 has no {key}"))?;
        source_vfs::read(&path).map_err(|e| format!("{key}: {e}"))
    }
    fn keys_under(&self, prefix: &str) -> Vec<String> {
        self.list_assets(prefix, "")
    }
}

fn root_for_extension(path: &str) -> Option<&'static str> {
    let extension = path.rsplit_once('.')?.1;
    Some(match extension {
        "dds" => "textures",
        "bgsm" | "bgem" => "materials",
        "nif" | "hkx" | "tri" | "bto" | "btr" | "ssf" => "meshes",
        "wav" | "xwm" | "fuz" | "lip" => "sound",
        "swf" => "interface",
        "pex" => "scripts",
        "bk2" => "video",
        _ => return None,
    })
}

/// The lowercase forward-slash Data key of an asset path, and whether the text named its asset root.
pub fn asset_key(path: &str) -> Option<(String, bool)> {
    let path = path.trim_end_matches(['\0', ' ']).replace('\\', "/").to_ascii_lowercase();
    let path = path.trim_start_matches("./").trim_start_matches('/');
    let path = path.strip_prefix("data/").unwrap_or(path);
    let (first, rest) = path.split_once('/').unwrap_or(("", path));
    if ROOTS.contains(&first) && !rest.is_empty() {
        return Some((path.to_owned(), true));
    }
    let root = root_for_extension(path)?;
    Some((format!("{root}/{path}"), false))
}

pub fn relocated(key: &str) -> String {
    match key.split_once('/') {
        Some((root, rest)) => format!("{root}/{PREFIX}/{rest}"),
        None => format!("{PREFIX}/{key}"),
    }
}

/// `new_key` written the way `original` was: with or without its asset root, with its separator.
fn render(original: &str, had_root: bool, new_key: &str) -> String {
    let text = if had_root { new_key } else { new_key.split_once('/').map_or(new_key, |(_, rest)| rest) };
    if original.contains('/') && !original.contains('\\') { text.to_owned() } else { text.replace('/', "\\") }
}

/// A length-prefixed string in a byte region; `nul` is whether a NUL the length counts follows it.
struct Found {
    len_at: usize,
    start: usize,
    end: usize,
    nul: bool,
}

/// Old key -> new key.
pub type RelocationMap = FxHashMap<String, String>;
/// Old addon node index -> new index.
pub type AddonNodes = FxHashMap<u32, u32>;

/// London's own addon nodes, numbered from its conversion range: models name a node by its index, so an index another
/// game's node has makes both games' models play the same effect.
pub fn addon_nodes(plugin: &conv_core::plugin::Plugin) -> Result<AddonNodes, String> {
    let mut ids: Vec<u32> = plugin.form_ids(b"ADDN").iter().copied().filter(|id| id >> 24 == plugin.own_index()).collect();
    ids.sort_unstable();
    let mut nodes = AddonNodes::default();
    for (id, new) in ids.into_iter().zip(conv_rules_fo76::misc::addon_nodes::range_start("folon")..) {
        let record = plugin.read(id).ok_or_else(|| format!("addon node {id:08X} could not be read"))?;
        let index = record.first(b"DATA").and_then(|data| data.try_into().ok()).map(u32::from_le_bytes);
        nodes.insert(index.ok_or_else(|| format!("addon node {id:08X} has no index"))?, new);
    }
    Ok(nodes)
}

pub struct Rewriter {
    map: RelocationMap,
    /// File names of the map's keys: a hit locates a candidate string, whose length prefix gives its start.
    names: Option<AhoCorasick>,
    addon_nodes: AddonNodes,
}

impl Rewriter {
    pub fn new(map: FxHashMap<String, String>) -> Self {
        let mut names: Vec<&str> = map.keys().map(|key| key.rsplit('/').next().unwrap_or(key)).collect();
        names.sort_unstable();
        names.dedup();
        let names = (!names.is_empty()).then(|| {
            AhoCorasickBuilder::new()
                .ascii_case_insensitive(true)
                .match_kind(MatchKind::LeftmostLongest)
                .build(&names)
                .expect("file-name patterns build")
        });
        Self { map, names, addon_nodes: AddonNodes::default() }
    }

    pub fn with_addon_nodes(mut self, addon_nodes: AddonNodes) -> Self {
        self.addon_nodes = addon_nodes;
        self
    }

    pub fn addon_nodes(&self) -> &AddonNodes {
        &self.addon_nodes
    }

    /// `AddOnNode1006@#0` -> `AddOnNode45003@#0`
    fn addon_node_name(&self, name: &str) -> Option<String> {
        let prefix = "AddOnNode".len();
        let rest = name.get(..prefix).filter(|head| head.eq_ignore_ascii_case("AddOnNode")).and_then(|_| name.get(prefix..))?.trim_start();
        let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
        let new = self.addon_nodes.get(&rest[..digits].parse().ok()?)?;
        Some(format!("AddOnNode{new}{}", &rest[digits..]))
    }

    pub fn map(&self) -> &FxHashMap<String, String> {
        &self.map
    }

    pub fn get(&self, key: &str) -> Option<&str> {
        self.map.get(key).map(String::as_str)
    }

    pub fn replacement(&self, original: &str) -> Option<String> {
        let (key, had_root) = asset_key(original)?;
        self.map.get(&key).map(|new_key| render(original, had_root, new_key))
    }

    /// Whether `bytes` holds a moved file's name: the cheap test before any parse.
    fn may_contain(&self, bytes: &[u8]) -> bool {
        self.names.as_ref().is_some_and(|names| names.is_match(bytes))
    }

    /// Length-prefixed strings (u32 length, then the text, NUL counted or not) that end in a mapped file name.
    fn sized_strings(&self, region: &[u8]) -> Vec<Found> {
        let Some(names) = &self.names else { return Vec::new() };
        let mut found = Vec::new();
        for hit in names.find_iter(region) {
            let (name_start, end) = (hit.start(), hit.end());
            let nul = region.get(end) == Some(&0);
            let total = end + usize::from(nul);
            let mut start = name_start;
            loop {
                if start >= 4 && u32::from_le_bytes(region[start - 4..start].try_into().unwrap()) as usize == total - start {
                    found.push(Found { len_at: start - 4, start, end, nul });
                    break;
                }
                if start == 0 || name_start - start >= MAX_PATH || !(0x20..0x7F).contains(&region[start - 1]) {
                    break;
                }
                start -= 1;
            }
        }
        found
    }

    /// `region` with mapped strings replaced, and per replacement its offset and length change; `None` when none changed.
    fn rewrite_sized(&self, region: &[u8]) -> Option<(Vec<u8>, Vec<(usize, isize)>)> {
        let mut out = Vec::new();
        let mut changes = Vec::new();
        let mut copied = 0;
        for found in self.sized_strings(region) {
            if found.len_at < copied {
                continue;
            }
            let Ok(text) = std::str::from_utf8(&region[found.start..found.end]) else { continue };
            let Some(new) = self.replacement(text) else { continue };
            if out.is_empty() {
                out.reserve(region.len() + 64);
            }
            out.extend_from_slice(&region[copied..found.len_at]);
            let len = new.len() + usize::from(found.nul);
            out.extend_from_slice(&(len as u32).to_le_bytes());
            out.extend_from_slice(new.as_bytes());
            if found.nul {
                out.push(0);
            }
            copied = found.end + usize::from(found.nul);
            changes.push((found.len_at, new.len() as isize - (found.end - found.start) as isize));
        }
        if changes.is_empty() {
            return None;
        }
        out.extend_from_slice(&region[copied..]);
        Some((out, changes))
    }

    /// A rewritten copy of a NIF (`.nif`, `.bto`, `.btr`) that names relocated files or renumbered addon nodes; `None` when
    /// none or not a 20.2.0.7 NIF.
    pub fn rewrite_nif(&self, bytes: &[u8]) -> Option<Vec<u8>> {
        if self.addon_nodes.is_empty() && !self.may_contain(bytes) {
            return None;
        }
        let layout = NifLayout::parse(bytes)?;
        let node_values = self.addon_node_values(bytes, &layout);
        if node_values.is_empty() && !self.may_contain(bytes) {
            return None;
        }
        let mut strings_changed = false;
        let strings: Vec<std::borrow::Cow<[u8]>> = layout
            .strings
            .iter()
            .map(|range| {
                let text = &bytes[range.clone()];
                match std::str::from_utf8(text).ok().and_then(|text| self.replacement(text).or_else(|| self.addon_node_name(text))) {
                    Some(new) => {
                        strings_changed = true;
                        std::borrow::Cow::Owned(new.into_bytes())
                    }
                    None => std::borrow::Cow::Borrowed(text),
                }
            })
            .collect();
        let mut blocks = std::borrow::Cow::Borrowed(&bytes[layout.blocks_at..layout.blocks_end]);
        for (at, new) in &node_values {
            blocks.to_mut()[*at..*at + 4].copy_from_slice(&new.to_le_bytes());
        }
        let rewritten = self.rewrite_sized(&blocks);
        if !strings_changed && node_values.is_empty() && rewritten.is_none() {
            return None;
        }
        let mut sizes = layout.block_sizes.clone();
        if let Some((_, changes)) = &rewritten {
            let mut ends = Vec::with_capacity(sizes.len());
            let mut end = 0usize;
            for size in &sizes {
                end += *size as usize;
                ends.push(end);
            }
            for (offset, delta) in changes {
                let block = ends.partition_point(|end| *end <= *offset);
                sizes[block] = (sizes[block] as isize + delta) as u32;
            }
        }
        let mut out = Vec::with_capacity(bytes.len() + 256);
        out.extend_from_slice(&bytes[..layout.sizes_at]);
        sizes.iter().for_each(|size| out.extend_from_slice(&size.to_le_bytes()));
        out.extend_from_slice(&(strings.len() as u32).to_le_bytes());
        let max_len = if strings_changed {
            strings.iter().map(|text| text.len() as u32).max().unwrap_or(0)
        } else {
            u32::from_le_bytes(bytes[layout.strings_at + 4..layout.strings_at + 8].try_into().unwrap())
        };
        out.extend_from_slice(&max_len.to_le_bytes());
        for text in &strings {
            out.extend_from_slice(&(text.len() as u32).to_le_bytes());
            out.extend_from_slice(text);
        }
        out.extend_from_slice(&bytes[layout.groups_at..layout.blocks_at]);
        match &rewritten {
            Some((blocks, _)) => out.extend_from_slice(blocks),
            None => out.extend_from_slice(&blocks),
        }
        out.extend_from_slice(&bytes[layout.blocks_end..]);
        Some(out)
    }

    /// `(offset below the first block, new index)` of each `BSValueNode` whose index moves. A block ends in the value and a flags byte.
    fn addon_node_values(&self, bytes: &[u8], layout: &NifLayout) -> Vec<(usize, u32)> {
        let Some(node_type) = layout.value_node_type.filter(|_| !self.addon_nodes.is_empty()) else { return Vec::new() };
        let mut end = 0;
        let mut values = Vec::new();
        for (index, size) in layout.block_sizes.iter().enumerate() {
            end += *size as usize;
            let type_at = layout.block_types_at + 2 * index;
            // the top bit marks PhysX blocks
            if *size >= 5 && u16::from_le_bytes([bytes[type_at], bytes[type_at + 1]]) & 0x7FFF == node_type {
                let at = end - 5;
                let value = &bytes[layout.blocks_at + at..layout.blocks_at + at + 4];
                if let Some(new) = self.addon_nodes.get(&u32::from_le_bytes(value.try_into().unwrap())) {
                    values.push((at, *new));
                }
            }
        }
        values
    }

    pub fn rewrite_material(&self, bytes: &[u8]) -> Option<Vec<u8>> {
        if !self.may_contain(bytes) {
            return None;
        }
        self.rewrite_sized(bytes).map(|(out, _)| out)
    }

    /// Code names strings by table index, so only the string table is rewritten.
    pub fn rewrite_pex(&self, bytes: &[u8]) -> Option<Vec<u8>> {
        if !self.may_contain(bytes) || u32::from_le_bytes(bytes.get(..4)?.try_into().ok()?) != papyrus_core::pex::PEX_MAGIC {
            return None;
        }
        // (text start, end) of the u16-length string at `at`
        let wstring = |at: usize| -> Option<(usize, usize)> {
            let start = at + 2;
            let end = start + u16::from_le_bytes(bytes.get(at..start)?.try_into().ok()?) as usize;
            (end <= bytes.len()).then_some((start, end))
        };
        // magic, version, game id, compile time, then source file, user and machine names
        let mut at = 16;
        for _ in 0..3 {
            at = wstring(at)?.1;
        }
        let count = u16::from_le_bytes(bytes.get(at..at + 2)?.try_into().ok()?);
        at += 2;
        let mut out = bytes[..at].to_vec();
        let mut changed = false;
        for _ in 0..count {
            let (start, end) = wstring(at)?;
            match std::str::from_utf8(&bytes[start..end]).ok().and_then(|text| self.replacement(text)) {
                Some(new) => {
                    out.extend_from_slice(&u16::try_from(new.len()).ok()?.to_le_bytes());
                    out.extend_from_slice(new.as_bytes());
                    changed = true;
                }
                None => out.extend_from_slice(&bytes[at..end]),
            }
            at = end;
        }
        out.extend_from_slice(&bytes[at..]);
        changed.then_some(out)
    }

    pub fn rewrite_file(&self, key: &str, bytes: &[u8]) -> Option<Vec<u8>> {
        match key.rsplit_once('.').map(|(_, extension)| extension) {
            Some("nif" | "bto" | "btr") => self.rewrite_nif(bytes),
            Some("bgsm" | "bgem") => self.rewrite_material(bytes),
            Some("pex") => self.rewrite_pex(bytes),
            _ => None,
        }
    }

    /// Material swaps for a vanilla NIF's relocated materials, and whether it names a `direct` texture and needs a copy.
    pub fn analyze_vanilla_nif(&self, bytes: &[u8], direct: &FxHashSet<String>) -> Option<VanillaNif> {
        if !self.may_contain(bytes) {
            return None;
        }
        let layout = NifLayout::parse(bytes)?;
        let mut swaps = Vec::new();
        for range in &layout.strings {
            let Ok(text) = std::str::from_utf8(&bytes[range.clone()]) else { continue };
            let Some((key, _)) = asset_key(text) else { continue };
            if let (true, Some(new_key)) = (key.starts_with("materials/"), self.map.get(&key)) {
                swaps.push((materials_relative(text), materials_relative(new_key)));
            }
        }
        let blocks = &bytes[layout.blocks_at..layout.blocks_end];
        let copy = self.sized_strings(blocks).iter().any(|found| {
            std::str::from_utf8(&blocks[found.start..found.end])
                .ok()
                .and_then(asset_key)
                .is_some_and(|(key, _)| direct.contains(&key))
        });
        swaps.sort();
        swaps.dedup();
        (copy || !swaps.is_empty()).then_some(VanillaNif { swaps, copy })
    }
}

/// A material path as a material swap stores it: below `Materials\`, with backslashes.
fn materials_relative(path: &str) -> String {
    let path = path.replace('/', "\\");
    match path.get(..10) {
        Some(head) if head.eq_ignore_ascii_case("materials\\") => path[10..].to_owned(),
        _ => path,
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VanillaNif {
    /// `(original, replacement)` below `Materials\`, for a material swap.
    pub swaps: Vec<(String, String)>,
    /// It names a moved texture directly: London's uses get a relocated copy of the NIF instead of a swap.
    pub copy: bool,
}

struct NifLayout {
    block_types_at: usize,
    value_node_type: Option<u16>,
    sizes_at: usize,
    strings_at: usize,
    strings: Vec<std::ops::Range<usize>>,
    groups_at: usize,
    blocks_at: usize,
    blocks_end: usize,
    block_sizes: Vec<u32>,
}

impl NifLayout {
    fn parse(bytes: &[u8]) -> Option<Self> {
        let mut at = bytes.iter().take(128).position(|byte| *byte == b'\n')? + 1;
        let u32_at = |at: &mut usize| -> Option<u32> {
            let value = u32::from_le_bytes(bytes.get(*at..*at + 4)?.try_into().ok()?);
            *at += 4;
            Some(value)
        };
        if u32_at(&mut at)? != NIF_VERSION || *bytes.get(at)? != 1 {
            return None;
        }
        at += 1;
        let user_version = u32_at(&mut at)?;
        let num_blocks = u32_at(&mut at)? as usize;
        if user_version >= 3 {
            let bs_version = u32_at(&mut at)?;
            let export = |at: &mut usize| -> Option<()> {
                *at += 1 + *bytes.get(*at)? as usize;
                Some(())
            };
            export(&mut at)?;
            if bs_version > 130 {
                at += 4;
            }
            if bs_version < 131 {
                export(&mut at)?;
            }
            export(&mut at)?;
            if (103..170).contains(&bs_version) {
                export(&mut at)?;
            }
            if bs_version >= 170 {
                export(&mut at)?;
            }
        }
        let num_types = u16::from_le_bytes(bytes.get(at..at + 2)?.try_into().ok()?) as usize;
        at += 2;
        let mut value_node_type = None;
        for index in 0..num_types {
            let len = u32_at(&mut at)? as usize;
            if bytes.get(at..at + len)? == b"BSValueNode" {
                value_node_type = Some(index as u16);
            }
            at += len;
        }
        let block_types_at = at;
        at += 2 * num_blocks;
        let sizes_at = at;
        let mut block_sizes = Vec::with_capacity(num_blocks);
        for _ in 0..num_blocks {
            block_sizes.push(u32_at(&mut at)?);
        }
        let strings_at = at;
        let num_strings = u32_at(&mut at)? as usize;
        at += 4;
        let mut strings = Vec::with_capacity(num_strings.min(bytes.len() / 4));
        for _ in 0..num_strings {
            let len = u32_at(&mut at)? as usize;
            strings.push(at..at + len);
            at += len;
        }
        let groups_at = at;
        at += 4 * u32_at(&mut at)? as usize;
        let blocks_at = at;
        let blocks_end = blocks_at.checked_add(block_sizes.iter().map(|size| *size as usize).sum())?;
        (blocks_end <= bytes.len() && strings.last().is_none_or(|last| last.end <= groups_at))
            .then_some(Self { block_types_at, value_node_type, sizes_at, strings_at, strings, groups_at, blocks_at, blocks_end, block_sizes })
    }
}

/// London's archives (`<plugin stem> - *.ba2`), indexed once; members read by positional IO.
pub struct LondonArchives {
    pub paths: Vec<PathBuf>,
    archives: Vec<MountedArchive>,
    /// Sorted by key; a key in several archives keeps the last archive's member.
    pub files: Vec<LondonFile>,
    pub duplicates: usize,
}

#[derive(Clone, Debug)]
pub struct LondonFile {
    pub key: String,
    pub archive: u16,
    pub entry: u32,
    pub size: u64,
}

impl LondonArchives {
    pub fn open(data_dir: &Path, plugin_stem: &str) -> Result<Self, String> {
        let prefix = format!("{} - ", plugin_stem.to_ascii_lowercase());
        let mut paths: Vec<PathBuf> = std::fs::read_dir(data_dir)
            .map_err(|e| format!("{}: {e}", data_dir.display()))?
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|path| {
                path.file_name().and_then(|n| n.to_str()).map(str::to_ascii_lowercase).is_some_and(|name| name.starts_with(&prefix) && name.ends_with(".ba2"))
            })
            .collect();
        paths.sort_by_cached_key(|path| path.file_name().map(|n| n.to_string_lossy().to_ascii_lowercase()));
        let opened: Vec<_> = paths.par_iter().map(|path| MountedArchive::open(path).map_err(|e| format!("{}: {e}", path.display()))).collect();
        let mut archives = Vec::with_capacity(paths.len());
        let mut files = Vec::new();
        for (index, opened) in opened.into_iter().enumerate() {
            let (archive, names) = opened?;
            archives.push(archive);
            files.extend(names.into_iter().enumerate().map(|(entry, (key, size))| LondonFile { key, archive: index as u16, entry: entry as u32, size }));
        }
        files.sort_by(|a, b| a.key.cmp(&b.key));
        let before = files.len();
        let mut winners: Vec<LondonFile> = Vec::with_capacity(before);
        for file in files {
            match winners.last_mut() {
                Some(last) if last.key == file.key => *last = file,
                _ => winners.push(file),
            }
        }
        Ok(Self { paths, archives, duplicates: before - winners.len(), files: winners })
    }

    #[cfg(test)]
    pub(crate) fn empty() -> Self {
        Self { paths: Vec::new(), archives: Vec::new(), files: Vec::new(), duplicates: 0 }
    }

    pub fn position(&self, key: &str) -> Option<usize> {
        self.files.binary_search_by(|file| file.key.as_str().cmp(key)).ok()
    }

    pub fn get(&self, key: &str) -> Option<&LondonFile> {
        self.position(key).map(|index| &self.files[index])
    }

    pub fn archive(&self, file: &LondonFile) -> &MountedArchive {
        &self.archives[file.archive as usize]
    }

    pub fn read(&self, file: &LondonFile) -> Result<Vec<u8>, String> {
        self.archive(file).read(file.entry, &file.key, None).map_err(|e| format!("{}: {e}", file.key))
    }
}

/// Cuts B21_Vehicles' London vehicles (`phase/folon_vehicles.json`) from London's meshes into `data`.
/// Returns `(is_warning, message)` lines.
pub fn cut_vehicles(london: &LondonArchives, data: &Path, workers: Option<usize>) -> Result<Vec<(bool, String)>, String> {
    let vehicles = crate::phase::vehicles::Vehicles::load("folon").ok_or("no London vehicle specs")??;
    for file in &london.files {
        let key = crate::phase::vehicles::key(&file.key);
        if vehicles.wants(&key) {
            vehicles.capture_bytes(&key, london.read(file)?);
        }
    }
    Ok(vehicles.cut_all(&regen_core::Sink::loose(data.to_path_buf()), workers))
}

/// Cuts B21_DestructibleWorld's London pieces (`phase/folon_destructible.json`) into `data`, named after `output_plugin`.
/// A relocated mesh is matched at its new path. Without a list nothing is cut.
pub fn cut_destructible(london: &LondonArchives, fates: &[Fate], data: &Path, workers: Option<usize>, output_plugin: &str) -> Result<Vec<(bool, String)>, String> {
    let Some(destructible) = crate::phase::destructible::Destructible::load("folon").transpose()? else { return Ok(Vec::new()) };
    for (file, fate) in london.files.iter().zip(fates) {
        let key = crate::phase::vehicles::key(&file.key);
        if destructible.wants(&key) {
            let published = match fate {
                Fate::Relocate(moved) => moved.as_str(),
                _ => &file.key,
            };
            destructible.capture_bytes(&key, london.read(file)?, published);
        }
    }
    Ok(destructible.cut_all(&regen_core::Sink::loose(data.to_path_buf()), workers, output_plugin))
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub enum Fate {
    Ship,
    Identical,
    /// Changed on a vanilla path: moved to this key.
    Relocate(String),
    /// FaceGen or a voice line keyed by a vanilla FormID: moves with the clone ([`assign_keyed`]).
    FollowsClone,
    /// Not shipped; another stage or the runtime owns it.
    Excluded(&'static str),
}

/// Why a changed London file on a vanilla path is not relocated by this stage, if it is not.
fn exclusion(key: &str) -> Option<&'static str> {
    Some(if key.starts_with("scripts/") {
        "scripts stage"
    } else if key.starts_with("interface/") {
        "London's UI (the FusionHUD london style replaces it)"
    } else if is_pad_file(key) {
        "pad stage"
    } else if key.starts_with("meshes/animtextdata/") {
        "AnimTextData of a vanilla behavior graph"
    } else if key.starts_with("meshes/actors/character/characterassets/") && key.ends_with(".txt") {
        "HumanRace chargen data (HumanRace is not carried)"
    } else {
        return None;
    })
}

/// Files of the mods London bundles (FavoritesMenuEx, LooksMenu, PRKF). Their DLLs are not carried, and a player who has
/// one of these mods has its own copy, which these would replace.
fn bundled_mod_file(key: &str) -> bool {
    key == "interface/favoritesmenuex.swf"
        || key.strip_prefix("interface/translations/").is_some_and(|name| name.starts_with("looksmenu_") || name.starts_with("prkf_"))
}

/// Every London file's fate, in `london.files` order. Vanilla-path files are compared byte for byte, DDS headers included.
pub fn classify(london: &LondonArchives, vanilla: &dyn VanillaFiles) -> Result<Vec<Fate>, String> {
    london
        .files
        .par_iter()
        .map(|file| {
            if bundled_mod_file(&file.key) {
                return Ok(Fate::Excluded("a file of a mod London bundles"));
            }
            let Some(size) = vanilla.size(&file.key) else { return Ok(Fate::Ship) };
            if size == file.size && london.read(file)? == vanilla.read(&file.key)? {
                return Ok(Fate::Identical);
            }
            Ok(match exclusion(&file.key) {
                Some(reason) => Fate::Excluded(reason),
                None if [FACEGEOM, FACETINT, VOICE].iter().any(|base| file.key.starts_with(base)) => Fate::FollowsClone,
                None => Fate::Relocate(relocated(&file.key)),
            })
        })
        .collect()
}

/// `XXXXXX:Fallout4.esm` -> the clone's object id, from the decouple's `clones`.
pub type CloneIds = FxHashMap<u32, u32>;

pub fn clone_ids(clones: &BTreeMap<String, (String, String)>) -> CloneIds {
    let id = |key: &str| u32::from_str_radix(key.split(':').next()?, 16).ok();
    clones.iter().filter_map(|(old, (new, _))| Some((id(old)?, id(new)?))).collect()
}

/// The 8-digit FormID a FaceGen or voice file name starts with.
fn file_form_id(key: &str) -> Option<(u32, &str)> {
    let name = key.rsplit('/').next()?;
    let digits = name.get(..8)?;
    u32::from_str_radix(digits, 16).ok().map(|id| (id & 0x00FF_FFFF, &name[8..]))
}

/// Resolves [`Fate::FollowsClone`] to the clone's FaceGen and voice paths; files of records London did not clone are excluded.
pub fn assign_keyed(london: &LondonArchives, fates: &mut [Fate], clones: &CloneIds, plugin: &str) {
    for (file, fate) in london.files.iter().zip(fates.iter_mut()) {
        if *fate != Fate::FollowsClone {
            continue;
        }
        *fate = match facegen_key(&file.key, clones, plugin) {
            Some(new_key) => Fate::Relocate(new_key),
            None => Fate::Excluded("FaceGen or voice of a record London did not clone"),
        };
    }
}

fn facegen_key(key: &str, clones: &CloneIds, plugin: &str) -> Option<String> {
    let base = [FACEGEOM, FACETINT, VOICE].into_iter().find(|base| key.starts_with(base))?;
    let rest = &key[base.len()..];
    let (folder, name) = rest.rsplit_once('/').map_or(("", rest), |(folder, name)| (folder, name));
    let (id, tail) = file_form_id(name)?;
    let clone = clones.get(&id)?;
    let folder = if folder.is_empty() { String::new() } else { format!("{folder}/") };
    Some(format!("{}{}/{folder}{clone:08x}{tail}", &base[..base.len() - "fallout4.esm/".len()], plugin.to_ascii_lowercase()))
}

/// `(vanilla key, new key)` for files a clone needs at its own keys: FaceGen of cloned NPCs, voice of cloned INFOs. Sorted.
pub fn clone_copies(vanilla: &dyn VanillaFiles, london: &LondonArchives, fates: &[Fate], clones: &CloneIds, plugin: &str) -> Vec<(String, String)> {
    let moved: FxHashSet<&str> = london
        .files
        .iter()
        .zip(fates)
        .filter_map(|(_, fate)| match fate {
            Fate::Relocate(new_key) => Some(new_key.as_str()),
            _ => None,
        })
        .collect();
    let mut copies: Vec<(String, String)> = [FACEGEOM, FACETINT, VOICE]
        .into_iter()
        .flat_map(|base| vanilla.keys_under(base))
        .filter_map(|key| {
            let new_key = facegen_key(&key, clones, plugin)?;
            (!moved.contains(new_key.as_str())).then_some((key, new_key))
        })
        .collect();
    copies.sort();
    copies
}

/// The voice folders with a recording of each of `plugin`'s INFOs (object id): its own lines, and a cloned vanilla line's
/// London or Fallout 4 files, which move to the clone.
pub fn voice_recordings(vanilla: &dyn VanillaFiles, london: &LondonArchives, clones: &CloneIds, plugin: &str) -> FxHashMap<u32, Vec<String>> {
    let own = format!("sound/voice/{}/", plugin.to_ascii_lowercase());
    let london_keys = london.files.iter().map(|file| file.key.clone());
    let mut found: FxHashMap<u32, Vec<String>> = FxHashMap::default();
    for key in london_keys.chain(vanilla.keys_under(VOICE)) {
        let key = if key.starts_with(VOICE) { facegen_key(&key, clones, plugin) } else { Some(key) };
        let Some(rest) = key.as_deref().and_then(|key| key.strip_prefix(&own)) else { continue };
        let Some((folder, name)) = rest.split_once('/') else { continue };
        if let Some((id, _)) = file_form_id(name) {
            found.entry(id).or_default().push(folder.to_owned());
        }
    }
    for folders in found.values_mut() {
        folders.sort_unstable();
        folders.dedup();
    }
    found
}

pub struct MaterialScan {
    /// Vanilla materials (London shipped no changed copy) that name a relocated texture: they get a relocated copy.
    pub copies: Vec<String>,
    /// Relocated textures no vanilla or London material names: only NIFs name them directly.
    pub direct_textures: FxHashSet<String>,
}

pub fn scan_materials(vanilla: &dyn VanillaFiles, london: &LondonArchives, fates: &[Fate], map: &FxHashMap<String, String>) -> Result<MaterialScan, String> {
    let is_material = |key: &str| key.ends_with(".bgsm") || key.ends_with(".bgem");
    let extension = |key: &str| key.rsplit_once('.').map_or("", |(_, extension)| extension).to_owned();
    let vanilla_keys: Vec<String> = vanilla.keys_under("materials/").into_iter().filter(|key| is_material(key)).collect();
    let vanilla_textures: Vec<(String, Vec<String>)> = vanilla_keys
        .par_iter()
        .map(|key| Ok((key.clone(), crate::target_assets::material_texture_paths(&vanilla.read(key)?, &extension(key)))))
        .collect::<Result<_, String>>()?;
    let london_textures: Vec<Vec<String>> = london
        .files
        .par_iter()
        .zip(fates.par_iter())
        .filter(|(file, fate)| is_material(&file.key) && matches!(fate, Fate::Ship | Fate::Relocate(_)))
        .map(|(file, _)| Ok(crate::target_assets::material_texture_paths(&london.read(file)?, &extension(&file.key))))
        .collect::<Result<_, String>>()?;
    let mut named: FxHashSet<String> = london_textures.into_iter().flatten().collect();
    let mut copies = Vec::new();
    for (key, textures) in vanilla_textures {
        // London's own changed copy is relocated and rewritten instead
        if !map.contains_key(&key) && textures.iter().any(|texture| map.contains_key(texture)) {
            copies.push(key);
        }
        named.extend(textures);
    }
    copies.sort();
    let direct_textures = map.keys().filter(|key| key.starts_with("textures/") && !named.contains(*key)).cloned().collect();
    Ok(MaterialScan { copies, direct_textures })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rewriter(pairs: &[(&str, &str)]) -> Rewriter {
        Rewriter::new(pairs.iter().map(|(a, b)| ((*a).to_owned(), (*b).to_owned())).collect())
    }

    fn sized(text: &str, nul: bool) -> Vec<u8> {
        let mut out = ((text.len() + usize::from(nul)) as u32).to_le_bytes().to_vec();
        out.extend_from_slice(text.as_bytes());
        if nul {
            out.push(0);
        }
        out
    }

    #[test]
    fn keys_normalize_roots_and_relocate_below_the_root() {
        assert_eq!(asset_key("Architecture\\Brick_d.DDS"), Some(("textures/architecture/brick_d.dds".into(), false)));
        assert_eq!(asset_key("Materials\\Setdressing\\x.BGSM"), Some(("materials/setdressing/x.bgsm".into(), true)));
        assert_eq!(asset_key("Data/Meshes/x.nif\0"), Some(("meshes/x.nif".into(), true)));
        assert_eq!(asset_key("Scene Root"), None);
        assert_eq!(relocated("textures/architecture/brick_d.dds"), "textures/FOLON/architecture/brick_d.dds");
        let rewriter = rewriter(&[("textures/architecture/brick_d.dds", "textures/FOLON/architecture/brick_d.dds")]);
        assert_eq!(rewriter.replacement("Architecture/Brick_d.DDS").as_deref(), Some("FOLON/architecture/brick_d.dds"));
        assert_eq!(rewriter.replacement("Textures\\Architecture\\Brick_d.dds").as_deref(), Some("textures\\FOLON\\architecture\\brick_d.dds"));
        assert_eq!(rewriter.replacement("Architecture\\Other_d.dds"), None);
    }

    #[test]
    fn londons_menus_never_replace_fallout_4s_or_another_mods() {
        struct Fallout4;
        impl VanillaFiles for Fallout4 {
            fn size(&self, key: &str) -> Option<u64> {
                (key == "interface/hudmenu.swf").then_some(3)
            }
            fn read(&self, _: &str) -> Result<Vec<u8>, String> {
                Ok(b"fo4".to_vec())
            }
            fn keys_under(&self, _: &str) -> Vec<String> {
                Vec::new()
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let staging = dir.path().join("staging");
        for file in ["HUDMenu.swf", "GamesBlackjack.swf", "FavoritesMenuEx.swf", "Translations/PRKF_en.txt", "Translations/LooksMenu_en.txt"] {
            let path = staging.join("Interface").join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, b"london").unwrap();
        }
        let archive = dir.path().join("LondonWorldSpace - Interface.ba2");
        bsarchive_native::archive_api::pack_archive_impl(&staging, &archive, "fo4", true, 6, false, None, None, vec![], vec![]).unwrap();

        let london = LondonArchives::open(dir.path(), "LondonWorldSpace").unwrap();
        let fates = classify(&london, &Fallout4).unwrap();
        let shipped: Vec<&str> = london.files.iter().zip(&fates).filter(|(_, fate)| **fate == Fate::Ship).map(|(file, _)| file.key.as_str()).collect();
        assert_eq!((london.files.len(), shipped), (5, vec!["interface/gamesblackjack.swf"]));
        assert!(fates.iter().all(|fate| matches!(fate, Fate::Ship | Fate::Excluded(_))), "{fates:?}");
    }

    #[test]
    fn sized_strings_rewrite_with_and_without_nul() {
        let rewriter = rewriter(&[("textures/a/b_d.dds", "textures/FOLON/a/b_d.dds")]);
        let mut material = b"BGSM\x02\0\0\0".to_vec();
        material.extend(sized("A\\B_d.dds", true));
        material.extend(sized("A\\Kept_d.dds", true));
        material.extend(sized("Other\\B_d.dds", true));
        let out = rewriter.rewrite_material(&material).unwrap();
        let mut expected = b"BGSM\x02\0\0\0".to_vec();
        expected.extend(sized("FOLON\\a\\b_d.dds", true));
        expected.extend(sized("A\\Kept_d.dds", true));
        expected.extend(sized("Other\\B_d.dds", true));
        assert_eq!(out, expected);
        assert_eq!(rewriter.rewrite_material(&expected), None, "a rewrite is idempotent");
    }

    fn nif(strings: &[&str], blocks: &[Vec<u8>]) -> Vec<u8> {
        let mut out = b"Gamebryo File Format, Version 20.2.0.7\n".to_vec();
        out.extend(NIF_VERSION.to_le_bytes());
        out.push(1);
        out.extend(12u32.to_le_bytes());
        out.extend((blocks.len() as u32).to_le_bytes());
        out.extend(130u32.to_le_bytes());
        // author, process script, export script, max filepath
        for export in ["a", "b", "c", "d"] {
            out.push(export.len() as u8);
            out.extend(export.as_bytes());
        }
        out.extend(1u16.to_le_bytes());
        out.extend(sized("BSShaderTextureSet", false));
        blocks.iter().for_each(|_| out.extend(0u16.to_le_bytes()));
        blocks.iter().for_each(|block| out.extend((block.len() as u32).to_le_bytes()));
        out.extend((strings.len() as u32).to_le_bytes());
        out.extend((strings.iter().map(|s| s.len()).max().unwrap_or(0) as u32).to_le_bytes());
        strings.iter().for_each(|s| out.extend(sized(s, false)));
        out.extend(0u32.to_le_bytes());
        blocks.iter().for_each(|block| out.extend(block));
        out.extend(1u32.to_le_bytes());
        out.extend(0u32.to_le_bytes());
        out
    }

    #[test]
    fn nif_rewrite_updates_strings_block_sizes_and_keeps_the_rest() {
        let rewriter = rewriter(&[
            ("materials/arch/wall.bgsm", "materials/FOLON/arch/wall.bgsm"),
            ("textures/arch/wall_d.dds", "textures/FOLON/arch/wall_d.dds"),
        ]);
        let block = |texture: &str| {
            let mut block = 2u32.to_le_bytes().to_vec();
            block.extend(sized(texture, false));
            block.extend(sized("Arch/Kept_n.dds", false));
            block
        };
        let original = nif(&["Scene Root", "Materials\\Arch\\Wall.BGSM"], &[block("Arch/Wall_d.DDS"), vec![7; 12]]);
        let expected = nif(&["Scene Root", "materials\\FOLON\\arch\\wall.bgsm"], &[block("FOLON/arch/wall_d.dds"), vec![7; 12]]);
        assert_eq!(rewriter.rewrite_nif(&original).unwrap(), expected);
        assert_eq!(rewriter.rewrite_nif(&expected), None);

        let direct: FxHashSet<String> = ["textures/arch/wall_d.dds".to_owned()].into_iter().collect();
        let used = rewriter.analyze_vanilla_nif(&original, &direct).unwrap();
        assert_eq!(used.swaps, [("Arch\\Wall.BGSM".to_owned(), "FOLON\\arch\\wall.bgsm".to_owned())]);
        assert!(used.copy);
        assert!(!rewriter.analyze_vanilla_nif(&original, &FxHashSet::default()).unwrap().copy);
    }

    #[test]
    fn a_models_addon_nodes_are_renumbered_by_name_and_value() {
        let rewriter = Rewriter::new(FxHashMap::default()).with_addon_nodes([(1006, 45_000), (7, 45_001)].into_iter().collect());
        let node = |index: u32| [&[9u8; 12][..], &index.to_le_bytes(), &[1]].concat();
        let value_nodes = |names: &[&str], blocks: &[Vec<u8>]| {
            let mut nif = nif(names, blocks);
            let at = nif.windows(18).position(|window| window == b"BSShaderTextureSet").unwrap();
            nif.splice(at - 4..at + 18, sized("BSValueNode", false));
            nif
        };
        let original = value_nodes(&["AddOnNode1006@#0", "AddOnNode35", "AddOnNodes"], &[node(1006), node(35)]);
        let expected = value_nodes(&["AddOnNode45000@#0", "AddOnNode35", "AddOnNodes"], &[node(45_000), node(35)]);
        assert_eq!(rewriter.rewrite_nif(&original).unwrap(), expected);
        assert_eq!(rewriter.rewrite_nif(&expected), None);
        assert_eq!(rewriter.rewrite_nif(&nif(&["Scene Root"], &[node(1006)])), None, "other blocks keep their bytes");
    }

    #[test]
    fn facegen_and_voices_follow_the_clone() {
        let clones: CloneIds = [(0x019567, 0x350A10)].into_iter().collect();
        assert_eq!(
            facegen_key("meshes/actors/character/facegendata/facegeom/fallout4.esm/00019567.nif", &clones, "LondonWorldSpace.esm").as_deref(),
            Some("meshes/actors/character/facegendata/facegeom/londonworldspace.esm/00350a10.nif")
        );
        assert_eq!(
            facegen_key("textures/actors/character/facecustomization/fallout4.esm/00019567_msn.dds", &clones, "LondonWorldSpace.esm").as_deref(),
            Some("textures/actors/character/facecustomization/londonworldspace.esm/00350a10_msn.dds")
        );
        assert_eq!(
            facegen_key("sound/voice/fallout4.esm/malebrute/00019567_1.fuz", &clones, "LondonWorldSpace.esm").as_deref(),
            Some("sound/voice/londonworldspace.esm/malebrute/00350a10_1.fuz")
        );
        assert_eq!(facegen_key("meshes/actors/character/facegendata/facegeom/fallout4.esm/00012345.nif", &clones, "L.esm"), None);
    }

    #[test]
    fn a_script_playing_a_moved_video_plays_the_moved_copy() {
        let source = "ScriptName B21_Overture\nString Movie = \"Intro.bk2\"\nString Train = \"TrainIntro.bk2\"\n";
        let compiled = papyrus_core::compiler::compile_source(source, &[], papyrus_core::profile::Game::Fo4, None);
        let pex = compiled.pex_bytes.unwrap_or_else(|| panic!("{:?}", compiled.diagnostics));
        assert_eq!(asset_key("Intro.bk2"), Some(("video/intro.bk2".into(), false)));
        let rewriter = rewriter(&[("video/intro.bk2", "video/FOLON/intro.bk2")]);

        let rewritten = rewriter.rewrite_file("scripts/fragments/quests/qf_x.pex", &pex).unwrap();
        let before = papyrus_core::pex::parse_pex_bytes(&pex).unwrap();
        let after = papyrus_core::pex::parse_pex_bytes(&rewritten).unwrap();
        let mut moved: Vec<&String> = after.string_table.iter().filter(|s| s.ends_with(".bk2")).collect();
        moved.sort();
        assert_eq!(moved, ["FOLON\\intro.bk2", "TrainIntro.bk2"]);
        assert_eq!(after.string_table.len(), before.string_table.len());
        assert_eq!(after.objects.len(), before.objects.len());
        assert_eq!(rewriter.rewrite_file("scripts/x.pex", &rewritten), None);
    }
}

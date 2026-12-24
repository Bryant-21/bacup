//! Converter-made FormIDs. Records the converter creates (no source record: encounter zones, workshop variant
//! recipes, frame power armor, ...) take object ids in one window at the top of their output plugin, handed out
//! top-down from [`CEILING`] by a [`Cursor`], so the source game can grow up toward them. A record with a
//! [`ConverterKey`] (built from source identities, never pipeline order or a hash) takes the id its plugin's shipped
//! [`Registry`] gives that key; an unknown key takes the next free id below the registry's lowest. A hand-added alias
//! line (old key -> new key) keeps a record's id when a fix changes how its key is built.

use std::fmt::{Display, Write as _};
use std::sync::{Arc, LazyLock, OnceLock};

use rustc_hash::{FxHashMap, FxHashSet};

pub const CEILING: u32 = 0x00FF_FFFF;
/// The run warns when the source's highest object id comes this close to the lowest converter id.
pub const SOURCE_GROWTH_WARNING: u32 = 1_500_000;
const FIRST_ALLOCATION_ID: u32 = 0x800;
/// A plugin missing here (a user's own mod) starts with an empty registry.
const SHIPPED_REGISTRIES: [(&str, &str); 8] = [
    ("SeventySix.esm", include_str!("converter_ids/SeventySix.esm.tsv")),
    ("FNV.esm", include_str!("converter_ids/FNV.esm.tsv")),
    ("FO3.esm", include_str!("converter_ids/FO3.esm.tsv")),
    ("Skyrim.esm", include_str!("converter_ids/Skyrim.esm.tsv")),
    ("Starfield.esm", include_str!("converter_ids/Starfield.esm.tsv")),
    ("Fallout4_SF.esm", include_str!("converter_ids/Fallout4_SF.esm.tsv")),
    ("Oblivion.esm", include_str!("converter_ids/Oblivion.esm.tsv")),
    ("LondonWorldSpace.esm", include_str!("converter_ids/LondonWorldSpace.esm.tsv")),
];
const REGISTRY_HEADER: &str = "# BACUP converter FormID registry (conv_core::converter_ids). Append-only: never edit, reorder or remove a line.\n# object_id<TAB>plugin<TAB>key, or alias<TAB>old key<TAB>new key when a fix renames a key (the record keeps its id).\n";
const ALIAS: &str = "alias";

/// The stable identity of a converter-made record: its kind plus the source identities that make it, e.g.
/// `ECZN|seventysix.esm:01A2B3`.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ConverterKey(String);

impl ConverterKey {
    /// `identity` is the source identities in a fixed order (use [`form`] for a FormKey). Keys never hold a tab or
    /// line break (the registry is tab-separated text).
    pub fn new(kind: &str, identity: impl Display) -> Self {
        let mut key = String::with_capacity(48);
        let _ = write!(key, "{kind}|{identity}");
        assert!(!key.contains(['\t', '\n', '\r']), "converter key {key:?} holds a tab or line break");
        ConverterKey(key)
    }

    pub fn of_form(plugin: &str, local: u32) -> Self {
        let key = form(plugin, local).to_string();
        assert!(!key.contains(['\t', '\n', '\r']), "converter key {key:?} holds a tab or line break");
        ConverterKey(key)
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl Display for ConverterKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// A FormKey inside a key: `plugin:OBJECTID`, plugin lowercased so a key never depends on how a run spells it.
pub fn form(plugin: &str, local: u32) -> impl Display + '_ {
    struct Form<'a>(&'a str, u32);
    impl Display for Form<'_> {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            for c in self.0.chars() {
                f.write_char(c.to_ascii_lowercase())?;
            }
            write!(f, ":{:06X}", self.1 & CEILING)
        }
    }
    Form(plugin, local)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RegistryEntry {
    pub key: ConverterKey,
    pub plugin: String,
    pub object_id: u32,
}

/// Key -> (plugin, object id), append-only. Every id stays reserved for its key even when no run makes that record
/// any more, so no other record takes it. An alias hands a key's id on to the key that replaces it.
#[derive(Debug)]
pub struct Registry {
    /// The text as read; the next registry appends to it, so a shipped registry stays a byte-exact prefix.
    text: String,
    entries: Vec<RegistryEntry>,
    by_key: FxHashMap<ConverterKey, usize>,
    /// Keyed by lowercase plugin and object id.
    by_id: FxHashMap<(String, u32), usize>,
    /// New key → the old key an alias renamed.
    renamed_from: FxHashMap<ConverterKey, ConverterKey>,
}

impl Default for Registry {
    fn default() -> Self {
        Registry::parse(REGISTRY_HEADER).expect("the header alone is an empty registry")
    }
}

impl Registry {
    /// Empty for a plugin BACUP ships none for. Each registry is read on first use, so a bad one stops only the runs
    /// that write that plugin.
    pub fn shipped(output_plugin: &str) -> Arc<Registry> {
        static SHIPPED: [OnceLock<Arc<Registry>>; SHIPPED_REGISTRIES.len()] = [const { OnceLock::new() }; SHIPPED_REGISTRIES.len()];
        static EMPTY: LazyLock<Arc<Registry>> = LazyLock::new(|| Arc::new(Registry::default()));
        let Some(index) = SHIPPED_REGISTRIES.iter().position(|(plugin, _)| plugin.eq_ignore_ascii_case(output_plugin)) else {
            return EMPTY.clone();
        };
        let (plugin, text) = SHIPPED_REGISTRIES[index];
        SHIPPED[index]
            .get_or_init(|| Arc::new(Registry::parse(text).unwrap_or_else(|error| panic!("shipped converter_ids/{plugin}.tsv: {error}"))))
            .clone()
    }

    /// Relative to the checkout; `None` when BACUP ships none.
    pub fn shipped_file(output_plugin: &str) -> Option<std::path::PathBuf> {
        let (plugin, _) = SHIPPED_REGISTRIES.iter().find(|(plugin, _)| plugin.eq_ignore_ascii_case(output_plugin))?;
        Some(std::path::Path::new("crates/conv_core/src/converter_ids").join(format!("{plugin}.tsv")))
    }

    /// Reads the registry text: `#` comments, `object_id<TAB>plugin<TAB>key` lines and `alias<TAB>old<TAB>new` lines.
    /// Refuses an id outside the plugin's range, a key listed twice, an id two keys share, a key aliased twice or
    /// in a cycle, and an alias whose new key is also pinned to an id of its own.
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut entries = Vec::new();
        let mut aliases = Vec::new();
        for (number, line) in text.lines().enumerate().map(|(i, l)| (i + 1, l.trim_end_matches('\r'))) {
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let mut columns = line.split('\t');
            let (Some(first), Some(second), Some(third), None) = (columns.next(), columns.next(), columns.next(), columns.next()) else {
                return Err(format!("line {number}: expected object_id<TAB>plugin<TAB>key or alias<TAB>old key<TAB>new key"));
            };
            if second.is_empty() || third.is_empty() {
                return Err(format!("line {number}: {line:?} has an empty column"));
            }
            if first == ALIAS {
                aliases.push((number, ConverterKey(second.to_owned()), ConverterKey(third.to_owned())));
                continue;
            }
            let object_id = u32::from_str_radix(first, 16).map_err(|_| format!("line {number}: bad object id {first:?}"))?;
            if !(FIRST_ALLOCATION_ID..=CEILING).contains(&object_id) {
                return Err(format!("line {number}: {object_id:06X} is outside a plugin's own object ids"));
            }
            entries.push(RegistryEntry { key: ConverterKey(third.to_owned()), plugin: second.to_owned(), object_id });
        }
        let mut by_key = FxHashMap::default();
        let mut by_id = FxHashMap::default();
        for (index, entry) in entries.iter().enumerate() {
            if by_key.insert(entry.key.clone(), index).is_some() {
                return Err(format!("key {} is listed twice", entry.key));
            }
            if by_id.insert((entry.plugin.to_ascii_lowercase(), entry.object_id), index).is_some() {
                return Err(format!("{:06X} in {} is given to two keys", entry.object_id, entry.plugin));
            }
        }
        let mut renamed_from = FxHashMap::default();
        let mut renamed = FxHashSet::default();
        for (number, old, new) in &aliases {
            if old == new || !renamed.insert(old.clone()) || renamed_from.insert(new.clone(), old.clone()).is_some() {
                return Err(format!("line {number}: alias {old} -> {new} renames a key twice or to itself"));
            }
        }
        let mut registry = Registry { text: text.to_owned(), entries, by_key, by_id, renamed_from };
        if !registry.text.ends_with('\n') {
            registry.text.push('\n');
        }
        for (number, old, new) in &aliases {
            if registry.chain(new).nth(aliases.len() + 1).is_some() {
                return Err(format!("line {number}: alias {old} -> {new} is part of a cycle"));
            }
            if let (Some(pinned), Some(inherited)) = (registry.by_key.get(new), registry.get(old)) {
                return Err(format!(
                    "line {number}: alias {old} -> {new}: {new} is pinned to {:06X}, but the alias hands it {:06X}",
                    registry.entries[*pinned].object_id, inherited.object_id
                ));
            }
        }
        Ok(registry)
    }

    pub fn from_entries(entries: Vec<RegistryEntry>) -> Result<Self, String> {
        Self::parse(&Self::to_text(&entries))
    }

    /// `key`, then each older key an alias renamed it from.
    fn chain<'a>(&'a self, key: &'a ConverterKey) -> impl Iterator<Item = &'a ConverterKey> + 'a {
        std::iter::successors(Some(key), |key| self.renamed_from.get(*key))
    }

    /// The entry `key` holds, its own or the one an alias chain hands it (its `key` is then the old key).
    pub fn get(&self, key: &ConverterKey) -> Option<&RegistryEntry> {
        self.chain(key).take(self.renamed_from.len() + 1).find_map(|key| self.by_key.get(key)).map(|index| &self.entries[*index])
    }

    pub fn entries(&self) -> &[RegistryEntry] {
        &self.entries
    }

    /// `plugin` must be lowercase.
    fn holder(&self, plugin: &str, object_id: u32) -> Option<&RegistryEntry> {
        self.by_id.get(&(plugin.to_owned(), object_id)).map(|index| &self.entries[*index])
    }

    pub fn lowest(&self, plugin: &str) -> Option<u32> {
        self.entries.iter().filter(|e| e.plugin.eq_ignore_ascii_case(plugin)).map(|e| e.object_id).min()
    }

    /// Right below every registry id in `plugin`, so a fresh id never takes a retired one.
    pub fn cursor_start(&self, plugin: &str) -> u32 {
        self.lowest(plugin).map_or(CEILING, |lowest| lowest - 1)
    }

    pub fn to_text(entries: &[RegistryEntry]) -> String {
        let mut text = String::with_capacity(REGISTRY_HEADER.len() + entries.len() * 56);
        text.push_str(REGISTRY_HEADER);
        push_entries(&mut text, entries);
        text
    }
}

fn push_entries<'a>(text: &mut String, entries: impl IntoIterator<Item = &'a RegistryEntry>) {
    for entry in entries {
        let _ = writeln!(text, "{:06X}\t{}\t{}", entry.object_id, entry.plugin, entry.key);
    }
}

/// A top-down cursor: hands out the highest object id at or below `next` that is not taken, never one below
/// `floor` (the run sets the floor right above the source's highest id).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cursor {
    pub next: u32,
    pub floor: u32,
}

impl Cursor {
    pub fn new(next: u32, floor: u32) -> Self {
        Cursor { next: next.min(CEILING), floor: floor.max(FIRST_ALLOCATION_ID) }
    }

    /// `None` once every id down to the floor is taken.
    pub fn take(&mut self, taken: impl Fn(u32) -> bool) -> Option<u32> {
        let mut id = self.next;
        while id >= self.floor && taken(id) {
            id -= 1;
        }
        if id < self.floor {
            self.next = id;
            return None;
        }
        self.next = id - 1;
        Some(id)
    }
}

/// A run's keyed allocations into one output plugin: its registry plus every key the run resolved, in order.
#[derive(Clone, Debug, Default)]
pub struct ConverterIds {
    registry: Arc<Registry>,
    resolved: Vec<RegistryEntry>,
    by_key: FxHashMap<ConverterKey, usize>,
    /// Keyed by lowercase plugin and object id.
    by_id: FxHashMap<(String, u32), usize>,
}

impl ConverterIds {
    pub fn new(registry: Arc<Registry>) -> Self {
        ConverterIds { registry, resolved: Vec::new(), by_key: FxHashMap::default(), by_id: FxHashMap::default() }
    }

    pub fn shipped(output_plugin: &str) -> Self {
        Self::new(Registry::shipped(output_plugin))
    }

    pub fn registry(&self) -> &Registry {
        &self.registry
    }

    /// The id `key` holds in `plugin`: the one it took earlier in this run, else its registry id (through its alias
    /// chain), else the first id `fresh` hands out (the window cursor) that no registry key and no key of this run
    /// holds. Fails when the registry puts the key in another plugin, when its registry id is `taken` by another
    /// record, or when the window is full.
    pub fn resolve(
        &mut self,
        key: &ConverterKey,
        plugin: &str,
        taken: impl Fn(u32) -> bool,
        mut fresh: impl FnMut() -> Option<u32>,
    ) -> Result<u32, String> {
        if let Some(index) = self.by_key.get(key) {
            return Ok(self.resolved[*index].object_id);
        }
        let object_id = match self.registry.get(key) {
            Some(entry) if !entry.plugin.eq_ignore_ascii_case(plugin) => {
                return Err(format!("the registry puts {key} in {}, but this run writes {plugin}", entry.plugin));
            }
            Some(entry) if taken(entry.object_id) => {
                return Err(format!("registry id {:06X} of {key} is already taken in {plugin}", entry.object_id));
            }
            Some(entry) => entry.object_id,
            None => {
                let lowercase = plugin.to_ascii_lowercase();
                loop {
                    let id = fresh().ok_or_else(|| format!("no free converter id left in {plugin} for {key}"))?;
                    if self.registry.holder(&lowercase, id).is_none() && !self.by_id.contains_key(&(lowercase.clone(), id)) {
                        break id;
                    }
                }
            }
        };
        self.record(RegistryEntry { key: key.clone(), plugin: plugin.to_owned(), object_id });
        Ok(object_id)
    }

    pub fn get(&self, key: &ConverterKey) -> Option<&RegistryEntry> {
        self.by_key.get(key).map(|index| &self.resolved[*index])
    }

    pub fn holder(&self, plugin: &str, object_id: u32) -> Option<&RegistryEntry> {
        let id = (plugin.to_ascii_lowercase(), object_id);
        self.by_id.get(&id).map(|index| &self.resolved[*index]).or_else(|| self.registry.holder(&id.0, id.1))
    }

    /// A record of `plugin` as the identity part of a key once the run's mapper is gone: the key holding its id (a
    /// relocated source record's `moved|<source form>`), else its own id, which a source record that kept its id
    /// shares with its source.
    pub fn record_identity(&self, plugin: &str, object_id: u32) -> String {
        match self.holder(plugin, object_id & CEILING) {
            Some(entry) => entry.key.to_string(),
            None => form(plugin, object_id).to_string(),
        }
    }

    pub fn resolved(&self) -> &[RegistryEntry] {
        &self.resolved
    }

    /// Where a window cursor starts in `plugin` once the run's mapper is gone: below every registry id there and
    /// every id this run's keys took, so a fresh id never takes one a key holds.
    pub fn cursor_start(&self, plugin: &str) -> u32 {
        let lowest = self.resolved.iter().filter(|e| e.plugin.eq_ignore_ascii_case(plugin)).map(|e| e.object_id).min();
        self.registry.cursor_start(plugin).min(lowest.map_or(CEILING, |lowest| lowest - 1))
    }

    /// Takes over what another allocator (a rule world) resolved since it was handed a copy of this state. Fails
    /// when a key took another id than this run gave it, or an id another key holds here or in the registry; the
    /// entries before the failing one are taken over.
    pub fn absorb(&mut self, entries: impl IntoIterator<Item = RegistryEntry>) -> Result<(), String> {
        for entry in entries {
            if let Some(index) = self.by_key.get(&entry.key) {
                let held = &self.resolved[*index];
                if held.object_id != entry.object_id || !held.plugin.eq_ignore_ascii_case(&entry.plugin) {
                    return Err(format!(
                        "{} took {:06X} in {}, but this run gave it {:06X} in {}",
                        entry.key, entry.object_id, entry.plugin, held.object_id, held.plugin
                    ));
                }
                continue;
            }
            let id = (entry.plugin.to_ascii_lowercase(), entry.object_id);
            let other = self.by_id.get(&id).map(|index| &self.resolved[*index].key);
            let other = other.or_else(|| self.registry.holder(&id.0, id.1).map(|held| &held.key).filter(|held| self.registry.get(&entry.key).is_none_or(|own| own.key != **held)));
            if let Some(other) = other {
                return Err(format!("{} took {:06X} in {}, which {other} holds", entry.key, entry.object_id, entry.plugin));
            }
            self.record(entry);
        }
        Ok(())
    }

    /// Takes the registry keys holding `object_ids` in `plugin` as resolved there. A graft (`--re-use-land`) copies a
    /// prior output's records in at those ids, so each key keeps its id and resolves to the grafted record.
    pub fn adopt_registry_ids(&mut self, plugin: &str, object_ids: impl IntoIterator<Item = u32>) -> Result<(), String> {
        let lowercase = plugin.to_ascii_lowercase();
        let mut held: Vec<RegistryEntry> = object_ids.into_iter().filter_map(|id| self.registry.holder(&lowercase, id).cloned()).collect();
        held.sort_unstable_by_key(|entry| entry.object_id);
        self.absorb(held)
    }

    fn record(&mut self, entry: RegistryEntry) {
        self.by_id.insert((entry.plugin.to_ascii_lowercase(), entry.object_id), self.resolved.len());
        self.by_key.insert(entry.key.clone(), self.resolved.len());
        self.resolved.push(entry);
    }

    pub fn run_text(&self) -> String {
        Registry::to_text(&self.resolved)
    }

    /// What the next release ships: the shipped registry text unchanged, then the keys it cannot resolve, in
    /// resolution order.
    pub fn next_registry_text(&self) -> String {
        let mut text = self.registry.text.clone();
        push_entries(&mut text, self.resolved.iter().filter(|e| self.registry.get(&e.key).is_none()));
        text
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct ReleaseCheck {
    /// Shipped keys the run put at another id or plugin.
    pub moved: Vec<String>,
    /// Run keys new to the registry that took a shipped id (a retired key's included).
    pub reused: Vec<String>,
    /// Run keys that kept a shipped id through an alias (moved safely, not retired).
    pub renamed: usize,
    /// Shipped keys the run no longer makes; their ids stay reserved.
    pub retired: usize,
    pub new: usize,
}

impl ReleaseCheck {
    pub fn passed(&self) -> bool {
        self.moved.is_empty() && self.reused.is_empty()
    }
}

/// The release check: a run's keyed ids (`run`, as [`ConverterIds::run_text`] writes them) against the shipped
/// registry. Fails when a shipped id moved or a key new to the registry reused a shipped id.
pub fn check_release(shipped: &Registry, run: &Registry) -> ReleaseCheck {
    let shipped_ids: FxHashMap<(String, u32), &ConverterKey> =
        shipped.entries.iter().map(|e| ((e.plugin.to_ascii_lowercase(), e.object_id), &e.key)).collect();
    let mut check = ReleaseCheck::default();
    let mut live = FxHashSet::default();
    for entry in &run.entries {
        match shipped.get(&entry.key) {
            Some(old) if old.object_id != entry.object_id || !old.plugin.eq_ignore_ascii_case(&entry.plugin) => check.moved.push(format!(
                "{} moved from {:06X} in {} to {:06X} in {}",
                entry.key, old.object_id, old.plugin, entry.object_id, entry.plugin
            )),
            Some(old) => {
                live.insert(&old.key);
                check.renamed += usize::from(old.key != entry.key);
            }
            None => {
                check.new += 1;
                if let Some(owner) = shipped_ids.get(&(entry.plugin.to_ascii_lowercase(), entry.object_id)) {
                    check.reused.push(format!("{} took {:06X} in {}, which the registry gives {owner}", entry.key, entry.object_id, entry.plugin));
                }
            }
        }
    }
    check.retired = shipped.entries.iter().filter(|e| !live.contains(&e.key)).count();
    check
}

/// The run check: the source's highest object id must stay below the lowest converter id. `Ok(Some(warning))`
/// once they are within [`SOURCE_GROWTH_WARNING`] of each other.
pub fn check_source_growth(max_source_id: u32, lowest_converter_id: u32) -> Result<Option<String>, String> {
    if max_source_id >= lowest_converter_id {
        return Err(format!(
            "the source's highest object id {max_source_id:06X} reached the converter id window (lowest converter id {lowest_converter_id:06X}): move converter-made records to a plugin of their own before converting this source"
        ));
    }
    let room = lowest_converter_id - max_source_id - 1;
    Ok((room < SOURCE_GROWTH_WARNING).then(|| {
        format!(
            "converter id window: only {room} object ids left between the source's highest id {max_source_id:06X} and the lowest converter id {lowest_converter_id:06X}; plan a plugin of their own for converter-made records"
        )
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(n: u32) -> ConverterKey {
        ConverterKey::new("ECZN", form("SeventySix.esm", n))
    }

    fn entry(n: u32, id: u32) -> RegistryEntry {
        RegistryEntry { key: key(n), plugin: "SeventySix.esm".into(), object_id: id }
    }

    #[test]
    fn every_shipped_registry_parses_and_keeps_its_ids_in_its_own_plugin() {
        for (plugin, _) in SHIPPED_REGISTRIES {
            let shipped = Registry::shipped(&plugin.to_ascii_uppercase());
            assert!(shipped.entries().iter().all(|e| e.plugin.eq_ignore_ascii_case(plugin)), "{plugin}: converter ids stay in the output plugin");
        }
        assert!(Registry::shipped("B21_SomeoneElsesMod.esp").entries().is_empty());
    }

    #[test]
    fn registry_text_round_trips_and_refuses_duplicates() {
        let registry = Registry::from_entries(vec![entry(1, 0xFF_FFFF), entry(2, 0xFF_FFFE)]).unwrap();
        let text = Registry::to_text(registry.entries());
        assert_eq!(Registry::parse(&text).unwrap().entries(), registry.entries());
        assert_eq!(registry.lowest("SEVENTYSIX.ESM"), Some(0xFF_FFFE));
        assert_eq!(registry.cursor_start("SeventySix.esm"), 0xFF_FFFD);
        assert_eq!(registry.cursor_start("Other.esm"), CEILING, "another plugin's ids leave this one's window alone");
        assert!(Registry::from_entries(vec![entry(1, 0xFF_FFFF), entry(1, 0xFF_FFFE)]).is_err());
        assert!(Registry::from_entries(vec![entry(1, 0xFF_FFFF), entry(2, 0xFF_FFFF)]).is_err());
        assert!(Registry::parse("1000000\tA.esm\tX|1").is_err());
        assert!(Registry::parse("0007FF\tA.esm\tX|1").is_err());
        assert!(Registry::parse("FFFFFF\tA.esm").is_err());
    }

    #[test]
    fn cursor_walks_down_past_taken_ids_and_stops_at_the_floor() {
        let mut cursor = Cursor::new(0x1005, 0x1000);
        let taken = [0x1005, 0x1003];
        let take = |cursor: &mut Cursor| cursor.take(|id| taken.contains(&id));
        assert_eq!([take(&mut cursor), take(&mut cursor), take(&mut cursor)], [Some(0x1004), Some(0x1002), Some(0x1001)]);
        assert_eq!(take(&mut cursor), Some(0x1000));
        assert_eq!(take(&mut cursor), None);
        assert_eq!(Cursor::new(u32::MAX, 0).next, CEILING);
    }

    #[test]
    fn registry_keys_keep_their_ids_and_new_keys_go_below_the_registry() {
        let registry = Arc::new(Registry::from_entries(vec![entry(1, 0xFF_FFFF), entry(2, 0xFF_FFF0)]).unwrap());
        let mut ids = ConverterIds::new(registry.clone());
        let mut cursor = Cursor::new(registry.cursor_start("SeventySix.esm"), 0x800);
        let mut resolve = |ids: &mut ConverterIds, n| ids.resolve(&key(n), "SeventySix.esm", |_| false, || cursor.take(|_| false));
        assert_eq!(resolve(&mut ids, 3), Ok(0xFF_FFEF), "a new key takes the next id below the lowest registry id");
        assert_eq!(resolve(&mut ids, 2), Ok(0xFF_FFF0));
        assert_eq!(resolve(&mut ids, 3), Ok(0xFF_FFEF), "a key resolves once per run");
        assert!(ids.resolve(&key(1), "Other.esm", |_| false, || None).is_err(), "the registry names the plugin");
        assert!(ids.resolve(&key(1), "SeventySix.esm", |id| id == 0xFF_FFFF, || None).is_err(), "a taken registry id fails");

        let run = Registry::parse(&ids.run_text()).unwrap();
        assert_eq!(run.entries().iter().map(|e| e.object_id).collect::<Vec<_>>(), [0xFF_FFEF, 0xFF_FFF0]);
        let check = check_release(&registry, &run);
        assert!(check.passed(), "{check:?}");
        assert_eq!((check.new, check.retired), (1, 1), "key 1 was not made: retired, its id stays reserved");
        let next = Registry::parse(&ids.next_registry_text()).unwrap();
        assert_eq!(&next.entries()[..2], registry.entries(), "the next registry starts with the shipped one unchanged");
        assert_eq!(next.entries()[2], entry(3, 0xFF_FFEF));
    }

    #[test]
    fn an_alias_hands_the_old_key_its_id_and_the_release_check_counts_it_renamed() {
        let text = format!("{}alias\t{}\t{}\nalias\t{}\t{}\n", Registry::to_text(&[entry(1, 0xFF_FFFF), entry(2, 0xFF_FFFE)]), key(1), key(5), key(5), key(6));
        let shipped = Arc::new(Registry::parse(&text).unwrap());
        let mut ids = ConverterIds::new(shipped.clone());
        let mut cursor = Cursor::new(shipped.cursor_start("SeventySix.esm"), 0x800);
        assert_eq!(ids.resolve(&key(6), "SeventySix.esm", |_| false, || cursor.take(|_| false)), Ok(0xFF_FFFF), "1 -> 5 -> 6 keeps 1's id");
        assert_eq!(ids.resolve(&key(2), "SeventySix.esm", |_| false, || cursor.take(|_| false)), Ok(0xFF_FFFE));
        let check = check_release(&shipped, &Registry::parse(&ids.run_text()).unwrap());
        assert!(check.passed(), "{check:?}");
        assert_eq!((check.renamed, check.retired, check.new), (1, 0, 0));
        assert_eq!(ids.next_registry_text(), text, "a renamed key appends nothing");
    }

    #[test]
    fn an_alias_onto_a_key_pinned_to_another_id_is_an_error() {
        let pinned = Registry::to_text(&[entry(1, 0xFF_FFFF), entry(2, 0xFF_FFFE)]);
        let error = Registry::parse(&format!("{pinned}alias\t{}\t{}\n", key(1), key(2))).unwrap_err();
        assert!(error.contains("pinned"), "{error}");
        assert!(Registry::parse(&format!("{pinned}alias\t{}\t{}\nalias\t{}\t{}\n", key(3), key(4), key(4), key(3))).is_err(), "cycle");
        assert!(Registry::parse(&format!("{pinned}alias\t{}\t{}\nalias\t{}\t{}\n", key(1), key(4), key(1), key(5))).is_err(), "renamed twice");
        assert!(Registry::parse(&format!("{pinned}alias\t{}\t{}\n", key(7), key(2))).is_ok(), "an alias from an unpinned key hands nothing on");
    }

    #[test]
    fn a_fresh_id_skips_ids_the_registry_or_this_run_already_gave_a_key() {
        let registry = Arc::new(Registry::from_entries(vec![entry(1, 0xFF_FFF0)]).unwrap());
        let mut ids = ConverterIds::new(registry);
        ids.absorb([entry(2, 0xFF_FFEF)]).unwrap();
        let mut offered = [0xFF_FFF0, 0xFF_FFEF, 0xFF_FFEE].into_iter();
        assert_eq!(ids.resolve(&key(3), "SEVENTYSIX.ESM", |_| false, || offered.next()), Ok(0xFF_FFEE));
        let mut offered = [0xFF_FFEE].into_iter();
        assert!(ids.resolve(&key(4), "SeventySix.esm", |_| false, || offered.next()).is_err(), "an exhausted window fails");
    }

    #[test]
    fn absorb_refuses_a_key_on_another_id_and_an_id_another_key_holds() {
        let registry = Arc::new(Registry::from_entries(vec![entry(1, 0xFF_FFFF)]).unwrap());
        let mut ids = ConverterIds::new(registry);
        ids.absorb([entry(1, 0xFF_FFFF), entry(2, 0xFF_FFFE), entry(2, 0xFF_FFFE)]).unwrap();
        assert!(ids.absorb([entry(2, 0xFF_FFFD)]).unwrap_err().contains("this run gave it"));
        assert!(ids.absorb([entry(3, 0xFF_FFFE)]).unwrap_err().contains(&key(2).to_string()));
        assert!(ids.absorb([entry(3, 0xFF_FFFF)]).unwrap_err().contains(&key(1).to_string()), "the registry's id of another key");
        assert_eq!(ids.resolved().len(), 2);
    }

    #[test]
    fn a_relocated_record_is_known_by_its_key_and_any_other_by_its_own_id() {
        let mut ids = ConverterIds::default();
        let moved = ConverterKey::new("moved", form("SeventySix.esm", 0x12_3456));
        ids.absorb([RegistryEntry { key: moved.clone(), plugin: "SeventySix.esm".into(), object_id: 0xFF_FFF0 }]).unwrap();
        assert_eq!(ids.record_identity("SeventySix.esm", 0x05FF_FFF0), moved.to_string());
        assert_eq!(ids.record_identity("SeventySix.esm", 0x0500_ABCD), "seventysix.esm:00ABCD", "a record that kept its source id");
    }

    #[test]
    fn grafted_ids_keep_the_keys_the_registry_gives_them() {
        let registry = Arc::new(Registry::from_entries(vec![entry(1, 0xFF_FFFF), entry(2, 0xFF_FFFE)]).unwrap());
        let mut ids = ConverterIds::new(registry);
        ids.adopt_registry_ids("SEVENTYSIX.ESM", [0xFF_FFFE, 0x1234]).unwrap();
        assert_eq!(ids.resolved(), [entry(2, 0xFF_FFFE)]);
        assert_eq!(ids.resolve(&key(2), "SeventySix.esm", |_| true, || None), Ok(0xFF_FFFE), "the grafted record is the key's");
    }

    #[test]
    fn release_check_fails_on_a_moved_or_reused_id() {
        let shipped = Registry::from_entries(vec![entry(1, 0xFF_FFFF), entry(2, 0xFF_FFFE)]).unwrap();
        let run = Registry::from_entries(vec![entry(1, 0xFF_FFFD), entry(3, 0xFF_FFFE)]).unwrap();
        let check = check_release(&shipped, &run);
        assert!(!check.passed());
        assert_eq!(check.moved.len(), 1, "{check:?}");
        assert_eq!(check.reused.len(), 1, "key 3 took retired key 2's id: {check:?}");
    }

    #[test]
    fn source_growth_fails_at_the_window_and_warns_well_before() {
        assert_eq!(check_source_growth(0x97_6161, 0xFF_0000), Ok(None));
        assert!(check_source_growth(0xFF_0000 - SOURCE_GROWTH_WARNING, 0xFF_0000).unwrap().is_some());
        assert!(check_source_growth(0xFF_0000, 0xFF_0000).is_err());
    }
}

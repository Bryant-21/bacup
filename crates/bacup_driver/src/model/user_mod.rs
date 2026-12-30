//! "Convert your own": one third-party plugin converted on top of a base pair the player already converted.

use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::api::PairId;
use crate::model::source_pairs::get_pair;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum UserModGame {
    #[default]
    FalloutNv,
    Fallout3,
    SkyrimSe,
    Oblivion,
    OblivionRemastered,
    Fallout4,
    Starfield,
    /// No player plugins: its mods (mostly textures) convert as assets only.
    Fallout76,
}

impl UserModGame {
    pub const ALL: [Self; 8] = [
        Self::FalloutNv,
        Self::Fallout3,
        Self::SkyrimSe,
        Self::Oblivion,
        Self::OblivionRemastered,
        Self::Fallout4,
        Self::Starfield,
        Self::Fallout76,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::FalloutNv => "Fallout: New Vegas",
            Self::Fallout3 => "Fallout 3",
            Self::SkyrimSe => "Skyrim Special Edition",
            Self::Oblivion => "Oblivion",
            Self::OblivionRemastered => "Oblivion Remastered",
            Self::Fallout4 => "Fallout 4",
            Self::Starfield => "Starfield",
            Self::Fallout76 => "Fallout 76",
        }
    }

    pub fn game_id(self) -> &'static str {
        match self {
            Self::FalloutNv => "fnv",
            Self::Fallout3 => "fo3",
            Self::SkyrimSe => "skyrimse",
            Self::Oblivion => "oblivion",
            Self::OblivionRemastered => "oblivionremastered",
            Self::Fallout4 => "fo4",
            Self::Starfield => "starfield",
            Self::Fallout76 => "fo76",
        }
    }

    pub fn has_plugins(self) -> bool {
        self != Self::Fallout76
    }

    /// The pairs that can convert this game's mods, one per target game; a pair's converted output is the base the
    /// mod masters on. Classic and Remastered Oblivion share the `oblivion` record rules, so classic mods master on
    /// the converted Remastered game.
    pub fn pairs(self) -> Vec<PairId> {
        let source = match self {
            Self::OblivionRemastered => "oblivion",
            game => game.game_id(),
        };
        // London converts its own plugin only, never a Fallout 4 mod
        PairId::ALL.into_iter().filter(|pair| get_pair(*pair).source_game == source && *pair != PairId::FolonFo4).collect()
    }

    /// The one game whose mods convert through `pair`; None when none does or several share it (both Oblivions).
    pub fn for_pair(pair: PairId) -> Option<Self> {
        let mut games = Self::ALL.into_iter().filter(|game| game.pairs().contains(&pair));
        let game = games.next()?;
        games.next().is_none().then_some(game)
    }
}

/// The name a mod's output is named after: a plugin's stem, or a folder's name without the Nexus download suffix
/// (`WAP Recharger - Main file-82044-1-1688898406` -> `WAP Recharger - Main file`).
pub fn source_stem(path: &Path) -> String {
    if !source_vfs::is_dir(&path) {
        return path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
    }
    static NEXUS_SUFFIX: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"-\d+(-[0-9A-Za-z]+)*-\d{9,}$").expect("static regex"));
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    match NEXUS_SUFFIX.replace(&name, "").trim() {
        "" => name.into_owned(),
        stem => stem.to_owned(),
    }
}

/// The plugins directly in `folder`. A folder without any converts as assets only, and only the request names its game.
pub fn plugins_in(folder: &Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(folder) else { return Vec::new() };
    entries
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| {
            let lower = name.to_ascii_lowercase();
            [".esp", ".esm", ".esl"].iter().any(|ext| lower.ends_with(ext))
        })
        .collect()
}

/// Whether "Convert your own" converts mods through `pair`: its base regen writes the id maps user mods read.
pub fn is_user_mod_pair(pair: PairId) -> bool {
    UserModGame::ALL.into_iter().any(|game| game.pairs().contains(&pair))
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserModSource {
    /// The mod's plugin; with `assets_only`, the mod's folder.
    pub plugin: PathBuf,
    pub game: UserModGame,
    /// Convert every asset in the folder (and its archives) and build no plugin.
    #[serde(default)]
    pub assets_only: bool,
    /// Also generate LOD for the base-game worlds the mod changes (base plugin + this mod), shipped in its output.
    #[serde(default)]
    pub regen_master_lod: bool,
    /// The converted base mod's folder the player picked, holding its `<mod>_translate_id_map.json`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub maps_dir: Option<PathBuf>,
}

impl UserModSource {
    /// The mod's own folder: loose assets and its BSAs sit next to the plugin.
    pub fn data_dir(&self) -> &Path {
        if self.assets_only { &self.plugin } else { self.plugin.parent().unwrap_or(Path::new(".")) }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UserModInspection {
    pub masters: Vec<String>,
    /// From the masters; None when the plugin has no base-game master.
    pub guessed_game: Option<UserModGame>,
    /// Masters the base pair converts (the mod's references into them resolve to the converted base).
    pub base_masters: Vec<String>,
    /// Masters outside the base game (other mods): not supported.
    pub other_masters: Vec<String>,
    /// Base-game worldspaces the mod places, moves or deletes refs in, or changes LAND of.
    pub master_worlds: Vec<String>,
}

/// `pair` None: the guessed game's first pair.
pub fn inspect(plugin: &Path, pair: Option<PairId>) -> io::Result<UserModInspection> {
    let masters = read_masters(plugin)?;
    let guessed_game = guess_game(&masters);
    let pair = pair.or_else(|| guessed_game.unwrap_or_default().pairs().first().copied());
    let base = pair.map(|pair| get_pair(pair).all_source_plugins()).unwrap_or_default();
    let (base_masters, other_masters): (Vec<String>, Vec<String>) = masters.iter().cloned().partition(|master| is_one_of(master, &base));
    let master_worlds = edited_master_worlds(plugin, &base_masters).unwrap_or_default();
    Ok(UserModInspection { masters, guessed_game, base_masters, other_masters, master_worlds })
}

/// The worldspaces of `owners` (master names) that `plugin` places, moves or deletes refs in, or changes LAND of.
/// A world it only overrides as the parent of other edits (navmesh, a CELL header) is left out.
pub fn edited_master_worlds(plugin: &Path, owners: &[String]) -> io::Result<Vec<String>> {
    let plugin = conv_core::plugin::Plugin::open(plugin)?;
    let mut worlds: Vec<u32> = Vec::new();
    for id in plugin.form_ids(b"REFR").iter().chain(plugin.form_ids(b"LAND")) {
        let Some(world) = plugin.group_path(*id).iter().find(|g| g.kind == 1).map(|g| u32::from_le_bytes(g.label)) else { continue };
        let owner = plugin.masters.get((world >> 24) as usize);
        if owner.is_some_and(|owner| owners.iter().any(|o| o.eq_ignore_ascii_case(owner))) && !worlds.contains(&world) {
            worlds.push(world);
        }
    }
    Ok(worlds
        .into_iter()
        .filter_map(|world| plugin.read(world)?.first(b"EDID").map(|e| String::from_utf8_lossy(e.split(|b| *b == 0).next().unwrap_or_default()).into_owned()))
        .collect())
}

fn guess_game(masters: &[String]) -> Option<UserModGame> {
    UserModGame::ALL.into_iter().filter(|game| game.has_plugins()).find(|game| {
        game.pairs().into_iter().any(|pair| masters.iter().any(|master| is_one_of(master, &get_pair(pair).all_source_plugins())))
    })
}

fn is_one_of(name: &str, names: &[&str]) -> bool {
    names.iter().any(|candidate| candidate.eq_ignore_ascii_case(name))
}

/// MAST names from the TES4 header. Oblivion's record header is 20 bytes, later games' 24.
pub fn read_masters(plugin: &Path) -> io::Result<Vec<String>> {
    let mut file = crate::util::named_fs::source::open(plugin)?;
    let mut head = [0u8; 24];
    file.read_exact(&mut head)?;
    if &head[..4] != b"TES4" {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "not a Bethesda plugin (no TES4 header)"));
    }
    let size = u32::from_le_bytes(head[4..8].try_into().expect("4 bytes")) as u64;
    let header_len = if &head[20..24] == b"HEDR" { 20 } else { 24 };
    file.seek(SeekFrom::Start(header_len))?;
    let mut fields = Vec::new();
    file.take(size).read_to_end(&mut fields)?;
    Ok(parse_masters(&fields))
}

fn parse_masters(mut fields: &[u8]) -> Vec<String> {
    let mut masters = Vec::new();
    while fields.len() >= 6 {
        let length = u16::from_le_bytes([fields[4], fields[5]]) as usize;
        let Some(value) = fields.get(6..6 + length) else { break };
        if &fields[..4] == b"MAST" {
            let name = value.split(|byte| *byte == 0).next().unwrap_or_default();
            masters.push(String::from_utf8_lossy(name).into_owned());
        }
        fields = &fields[6 + length..];
    }
    masters
}

#[cfg(test)]
mod tests {
    use super::*;

    fn field(sig: &[u8; 4], value: &[u8]) -> Vec<u8> {
        let mut out = sig.to_vec();
        out.extend_from_slice(&(value.len() as u16).to_le_bytes());
        out.extend_from_slice(value);
        out
    }

    fn plugin(header_len: usize, masters: &[&str]) -> Vec<u8> {
        let mut fields = field(b"HEDR", &[0; 12]);
        for master in masters {
            fields.extend(field(b"MAST", format!("{master}\0").as_bytes()));
            fields.extend(field(b"DATA", &[0; 8]));
        }
        let mut out = b"TES4".to_vec();
        out.extend_from_slice(&(fields.len() as u32).to_le_bytes());
        out.resize(header_len, 0);
        out.extend(fields);
        out.extend_from_slice(b"GRUP");
        out
    }

    #[test]
    fn reads_masters_for_both_header_sizes_and_sorts_them() {
        let dir = tempfile::tempdir().unwrap();
        for (len, masters, game) in [
            (24, ["FalloutNV.esm", "SomeOther.esp"], UserModGame::FalloutNv),
            (20, ["Oblivion.esm", "SomeOther.esp"], UserModGame::Oblivion),
            (24, ["Skyrim.esm", "SomeOther.esp"], UserModGame::SkyrimSe),
            (24, ["Fallout4.esm", "SomeOther.esp"], UserModGame::Fallout4),
            (24, ["Starfield.esm", "SomeOther.esp"], UserModGame::Starfield),
        ] {
            let path = dir.path().join(format!("{len}.esp"));
            std::fs::write(&path, plugin(len, &masters)).unwrap();
            let info = inspect(&path, None).unwrap();
            assert_eq!(info.masters, masters);
            assert_eq!(info.guessed_game, Some(game));
            assert_eq!(info.base_masters, [masters[0]]);
            assert_eq!(info.other_masters, ["SomeOther.esp"]);
        }
    }

    fn record(sig: &[u8; 4], form_id: u32, data: &[u8]) -> Vec<u8> {
        [sig.as_slice(), &(data.len() as u32).to_le_bytes(), &[0; 4], &form_id.to_le_bytes(), &[0; 8], data].concat()
    }

    fn grup(label: u32, kind: i32, children: &[u8]) -> Vec<u8> {
        [b"GRUP".as_slice(), &((24 + children.len()) as u32).to_le_bytes(), &label.to_le_bytes(), &kind.to_le_bytes(), &[0; 8], children].concat()
    }

    /// A world's children group holding one cell whose temporary group holds `records`.
    fn world(world_id: u32, name: &str, records: &[u8]) -> Vec<u8> {
        let cell = [record(b"CELL", world_id + 1, &[]), grup(world_id + 1, 6, &grup(world_id + 1, 9, records))].concat();
        [record(b"WRLD", world_id, &field(b"EDID", format!("{name}\0").as_bytes())), grup(world_id, 1, &cell)].concat()
    }

    #[test]
    fn master_worlds_are_the_base_worlds_the_mod_places_refs_or_land_in() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Mod.esp");
        let mut bytes = plugin(24, &["FalloutNV.esm", "Other.esm"]);
        bytes.truncate(bytes.len() - 4);
        let worlds = [
            world(0x0000_0F11, "WastelandNV", &record(b"REFR", 0x0200_0900, &[])),
            world(0x0000_0F20, "NavmeshOnly", &record(b"NAVM", 0x0200_0901, &[])),
            world(0x0100_0F30, "OtherWorld", &record(b"LAND", 0x0200_0902, &[])),
            world(0x0200_0800, "OwnWorld", &record(b"REFR", 0x0200_0903, &[])),
        ]
        .concat();
        bytes.extend(grup(u32::from_le_bytes(*b"WRLD"), 0, &worlds));
        std::fs::write(&path, bytes).unwrap();
        assert_eq!(edited_master_worlds(&path, &["falloutnv.esm".into()]).unwrap(), ["WastelandNV"]);
        assert_eq!(edited_master_worlds(&path, &["FalloutNV.esm".into(), "Other.esm".into()]).unwrap(), ["WastelandNV", "OtherWorld"]);
        assert_eq!(inspect(&path, Some(PairId::FnvFo4)).unwrap().master_worlds, ["WastelandNV"]);
    }

    #[test]
    fn fallout3_masters_go_through_the_fo3_pair() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("fo3.esp");
        std::fs::write(&path, plugin(24, &["Fallout3.esm", "BrokenSteel.esm"])).unwrap();
        let info = inspect(&path, None).unwrap();
        assert_eq!(info.guessed_game, Some(UserModGame::Fallout3));
        assert_eq!(info.base_masters, ["Fallout3.esm", "BrokenSteel.esm"]);
    }

    #[test]
    fn a_folder_is_named_without_its_nexus_download_suffix() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("WAP F4NV Recharger Weaponry - Main file-82044-1-1688898406");
        std::fs::create_dir_all(&folder).unwrap();
        assert_eq!(source_stem(&folder), "WAP F4NV Recharger Weaponry - Main file");
        let plain = dir.path().join("My Mod v1.2");
        std::fs::create_dir_all(&plain).unwrap();
        assert_eq!(source_stem(&plain), "My Mod v1.2", "a folder keeps its dots");
        assert_eq!(source_stem(Path::new("x/The Frontier.esm")), "The Frontier");
        assert!(plugins_in(&folder).is_empty());
        std::fs::write(folder.join("Mod.ESP"), b"").unwrap();
        assert_eq!(plugins_in(&folder), ["Mod.ESP"]);
    }
}

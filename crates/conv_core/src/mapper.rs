//! The run's FormKey mapper state as plain data. The in-pipeline bridge fills it from the live state; a stage tap
//! carries it as the `mapper.tsv` sidecar so a tap replays with the run's mappings instead of an empty mapper.

use std::fmt::Write as _;
use std::io;
use std::path::Path;

pub const SIDECAR: &str = "mapper.tsv";

/// A FormKey by plugin name: (plugin, 24-bit object id).
pub type NamedKey = (String, u32);

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MapperTable {
    /// Source to target.
    pub map: Vec<(NamedKey, NamedKey)>,
    /// Fresh ids go top-down from here.
    pub next_object_id: u32,
    pub floor: u32,
    pub used: Vec<u32>,
    pub reserved: Vec<u32>,
    pub leased: Vec<u32>,
    /// A source record may keep its object id in the output when that id is free.
    pub preserve_source_ids: bool,
    /// The plugins whose records may keep their object id: the source plugin and its masters. A synthetic key
    /// (a converter-made record) never does, whatever its local number.
    pub source_plugins: Vec<String>,
    /// The other source plugins (the Oblivion snapshot's DLCs): their records never keep their object id but keep
    /// the one their key `moved|<source form>` holds.
    pub moved_plugins: Vec<String>,
}

impl MapperTable {
    /// Writes `dir/mapper.tsv`, sorted so equal states give equal files.
    pub fn write(&self, dir: &Path) -> io::Result<()> {
        let mut map = self.map.clone();
        map.sort_unstable_by_key(|((plugin, local), _)| (plugin.to_ascii_lowercase(), *local));
        let mut out = String::with_capacity(map.len() * 48);
        let _ = writeln!(out, "next\t{:06X}", self.next_object_id);
        let _ = writeln!(out, "floor\t{:06X}", self.floor);
        let _ = writeln!(out, "preserve\t{}", u8::from(self.preserve_source_ids));
        for plugin in &self.source_plugins {
            let _ = writeln!(out, "source\t{plugin}");
        }
        for plugin in &self.moved_plugins {
            let _ = writeln!(out, "moved\t{plugin}");
        }
        for ((sp, sl), (tp, tl)) in &map {
            let _ = writeln!(out, "map\t{sp}\t{sl:06X}\t{tp}\t{tl:06X}");
        }
        for (kind, ids) in [("used", &self.used), ("reserved", &self.reserved), ("leased", &self.leased)] {
            let mut ids = ids.clone();
            ids.sort_unstable();
            for id in ids {
                let _ = writeln!(out, "{kind}\t{id:06X}");
            }
        }
        std::fs::write(dir.join(SIDECAR), out)
    }

    /// Reads `dir/mapper.tsv`; `None` when the tap has no sidecar.
    pub fn read(dir: &Path) -> io::Result<Option<Self>> {
        let path = dir.join(SIDECAR);
        if !source_vfs::is_file(&path) {
            return Ok(None);
        }
        let text = source_vfs::read_to_string(&path)?;
        let bad = |line: &str| io::Error::new(io::ErrorKind::InvalidData, format!("{}: bad line {line:?}", path.display()));
        let hex = |s: &str| u32::from_str_radix(s, 16);
        let mut table = MapperTable::default();
        for line in text.lines().filter(|l| !l.is_empty()) {
            let cols: Vec<&str> = line.split('\t').collect();
            match cols.as_slice() {
                ["next", id] => table.next_object_id = hex(id).map_err(|_| bad(line))?,
                ["floor", id] => table.floor = hex(id).map_err(|_| bad(line))?,
                ["preserve", flag] => table.preserve_source_ids = *flag == "1",
                ["source", plugin] => table.source_plugins.push(plugin.to_string()),
                ["moved", plugin] => table.moved_plugins.push(plugin.to_string()),
                ["map", sp, sl, tp, tl] => table.map.push((
                    (sp.to_string(), hex(sl).map_err(|_| bad(line))?),
                    (tp.to_string(), hex(tl).map_err(|_| bad(line))?),
                )),
                ["used", id] => table.used.push(hex(id).map_err(|_| bad(line))?),
                ["reserved", id] => table.reserved.push(hex(id).map_err(|_| bad(line))?),
                ["leased", id] => table.leased.push(hex(id).map_err(|_| bad(line))?),
                _ => return Err(bad(line)),
            }
        }
        Ok(Some(table))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sidecar_round_trips() {
        let dir = tempfile::tempdir().unwrap();
        let table = MapperTable {
            map: vec![(("SeventySix.esm".into(), 0x12), ("Fallout4.esm".into(), 0x0F))],
            next_object_id: 0xFF_FFFF,
            floor: 0x97_6162,
            used: vec![0x801, 0x800],
            reserved: vec![0x900],
            leased: vec![],
            preserve_source_ids: true,
            source_plugins: vec!["SeventySix.esm".into()],
            moved_plugins: vec!["DLC.esm".into()],
        };
        table.write(dir.path()).unwrap();
        let back = MapperTable::read(dir.path()).unwrap().unwrap();
        assert_eq!(back.map, table.map);
        assert_eq!((back.next_object_id, back.floor, back.used, back.reserved), (0xFF_FFFF, 0x97_6162, vec![0x800, 0x801], vec![0x900]));
        assert!(back.preserve_source_ids);
        assert_eq!((back.source_plugins, back.moved_plugins), (table.source_plugins, table.moved_plugins));
        assert!(MapperTable::read(&dir.path().join("none")).unwrap().is_none());
    }
}

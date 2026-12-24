//! Starfield `DistantLOD/LODRuntimeDB[-<plugin>].bgsdb`: the store the engine resolves a base form's distant LOD meshes from.
//! Layout (little-endian): u32 version (8; the game rejects < 7, and v7 has no swap lists), u32 entry_count, then entry_count
//! entries sorted by unique key: u32 key (FormID, file-local in a per-plugin file), 4 x ResourceId (LOD 0..3 mesh, all-zero = none),
//! 4 x { u32 count, count x { u32 swap_form_id, ResourceId material } }. ResourceId = { u32 directory_crc, u32 file_crc, u32 extension }
//! (BA2 name hash, ext "nif\0"/"mat\0"). The game loads the base file, then one per checked plugin with its keys remapped through that plugin's masters.

use bsarchive_native::{BStr, fo4::hash_file};

pub const VERSION: u32 = 8;
pub const LEVELS: usize = 4;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ResourceId {
    pub directory: u32,
    pub file: u32,
    pub extension: u32,
}

impl ResourceId {
    /// The BA2 name hash of a Data-relative path.
    pub fn of_path(path: &str) -> Self {
        let (hash, _) = hash_file(BStr::new(path.as_bytes()));
        Self { directory: hash.directory, file: hash.file, extension: hash.extension }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Entry {
    pub key: u32,
    pub meshes: [ResourceId; LEVELS],
    pub material_swaps: [Vec<(u32, ResourceId)>; LEVELS],
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LodRuntimeDb {
    pub version: u32,
    pub entries: Vec<Entry>,
}

struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl Reader<'_> {
    fn u32(&mut self) -> Result<u32, String> {
        let word = self.bytes.get(self.at..self.at + 4).ok_or_else(|| format!("truncated at {:#x}", self.at))?;
        self.at += 4;
        Ok(u32::from_le_bytes(word.try_into().expect("4 bytes")))
    }

    fn resource(&mut self) -> Result<ResourceId, String> {
        Ok(ResourceId { directory: self.u32()?, file: self.u32()?, extension: self.u32()? })
    }
}

impl LodRuntimeDb {
    pub fn parse(bytes: &[u8]) -> Result<Self, String> {
        let mut r = Reader { bytes, at: 0 };
        let version = r.u32()?;
        if version != VERSION {
            return Err(format!("unsupported LODRuntimeDB version {version}"));
        }
        let count = r.u32()? as usize;
        let mut entries = Vec::with_capacity(count.min(bytes.len() / 68));
        for _ in 0..count {
            let key = r.u32()?;
            let mut meshes = [ResourceId::default(); LEVELS];
            for mesh in &mut meshes {
                *mesh = r.resource()?;
            }
            let mut material_swaps: [Vec<(u32, ResourceId)>; LEVELS] = Default::default();
            for swaps in &mut material_swaps {
                let n = r.u32()? as usize;
                for _ in 0..n {
                    swaps.push((r.u32()?, r.resource()?));
                }
            }
            entries.push(Entry { key, meshes, material_swaps });
        }
        if r.at != bytes.len() {
            return Err(format!("{} trailing bytes", bytes.len() - r.at));
        }
        Ok(Self { version, entries })
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(8 + self.entries.len() * 68);
        let put = |v: u32, out: &mut Vec<u8>| out.extend_from_slice(&v.to_le_bytes());
        put(self.version, &mut out);
        put(self.entries.len() as u32, &mut out);
        for entry in &self.entries {
            put(entry.key, &mut out);
            for mesh in &entry.meshes {
                for v in [mesh.directory, mesh.file, mesh.extension] {
                    put(v, &mut out);
                }
            }
            for swaps in &entry.material_swaps {
                put(swaps.len() as u32, &mut out);
                for (form, mat) in swaps {
                    for v in [*form, mat.directory, mat.file, mat.extension] {
                        put(v, &mut out);
                    }
                }
            }
        }
        out
    }

    /// A per-plugin database: one entry per key, sorted, no material swaps.
    pub fn from_meshes(mut entries: Vec<(u32, [String; LEVELS])>) -> Self {
        entries.sort_by_key(|(key, _)| *key);
        entries.dedup_by_key(|(key, _)| *key);
        let entries = entries
            .into_iter()
            .map(|(key, paths)| Entry {
                key,
                meshes: paths.map(|path| ResourceId::of_path(&path)),
                material_swaps: Default::default(),
            })
            .collect();
        Self { version: VERSION, entries }
    }
}

/// The per-plugin file the game loads for `plugin_file_name`.
pub fn plugin_db_rel(plugin_file_name: &str) -> String {
    format!("distantlod/LODRuntimeDB-{plugin_file_name}.bgsdb")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resource_ids_are_the_ba2_hash_of_the_lod_path() {
        let id = ResourceId::of_path("meshes\\lod\\generated\\landscape\\rocks\\rockjaggedlargea_lod_0.nif");
        assert_eq!(id, ResourceId { directory: 0x2c86_b86f, file: 0x242f_7bd7, extension: u32::from_le_bytes(*b"nif\0") });
        assert_eq!(ResourceId::of_path("meshes/lod/generated/landscape/rocks/rockjaggedlargea_lod_0.nif"), id);
    }

    #[test]
    fn writes_sorted_entries_and_round_trips() {
        let paths = |stem: &str| std::array::from_fn(|n| format!("meshes\\lod\\generated\\{stem}_lod_{n}.nif"));
        let db = LodRuntimeDb::from_meshes(vec![(0x0100_0802, paths("b")), (0x0100_0801, paths("a"))]);
        assert_eq!(db.entries.iter().map(|e| e.key).collect::<Vec<_>>(), [0x0100_0801, 0x0100_0802]);
        let bytes = db.to_bytes();
        assert_eq!(bytes.len(), 8 + 2 * (4 + 48 + 16));
        assert_eq!(&bytes[0..8], &[8, 0, 0, 0, 2, 0, 0, 0]);
        assert_eq!(LodRuntimeDb::parse(&bytes).unwrap(), db);
        assert_eq!(db.entries[0].meshes[3], ResourceId::of_path("meshes\\lod\\generated\\a_lod_3.nif"));
        assert!(LodRuntimeDb::parse(&bytes[..bytes.len() - 1]).is_err());
    }

    #[test]
    #[ignore]
    fn vanilla_databases_round_trip_byte_identical() {
        let data = std::path::Path::new("C:/Games/Starfield/Data");
        let mut counts = Vec::new();
        for name in ["Starfield - LODMeshes.ba2", "Starfield - LODMeshesPatch.ba2"] {
            let bytes = bsarchive_native::extract_one_impl(&data.join(name), "distantlod/lodruntimedb.bgsdb").unwrap();
            let db = LodRuntimeDb::parse(&bytes).unwrap();
            assert_eq!(db.to_bytes(), bytes, "{name}");
            assert!(db.entries.windows(2).all(|w| w[0].key < w[1].key), "{name}: keys sorted and unique");
            assert!(db.entries.iter().all(|e| e.key < 0x0100_0000), "{name}: Starfield.esm-local keys");
            counts.push(db.entries.len());
        }
        eprintln!("vanilla entry counts: {counts:?}");
        let extracted = source_vfs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/../../extracted/starfield/distantlod/lodruntimedb.bgsdb")).unwrap();
        assert_eq!(LodRuntimeDb::parse(&extracted).unwrap().to_bytes(), extracted);
    }
}

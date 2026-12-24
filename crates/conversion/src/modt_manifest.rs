//! MODT compute manifest: the per-output-mesh material, texture and addon-node graph the asset waves emit and the
//! `regenerate_modt` phase consumes. A record's `MODT` textures come from the resolved material slots, not the NIF's inline
//! texture sets, with each slot's role (RULE 4 in `src/test_fixtures/modt/README.md`); the phase resolves material swaps.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use nif_core_native::convert_file::FinalNifDependencies;

use serde::{Deserialize, Serialize};

#[derive(Default)]
pub struct OutputNifDependencies {
    entries: Mutex<HashMap<String, Arc<FinalNifDependencies>>>,
    hits: AtomicUsize,
    misses: AtomicUsize,
}

impl OutputNifDependencies {
    fn key(path: &Path) -> String {
        path.to_string_lossy()
            .chars()
            .map(|character| {
                if character == '\\' {
                    '/'
                } else {
                    character.to_ascii_lowercase()
                }
            })
            .collect()
    }

    pub fn insert(&self, path: &Path, dependencies: FinalNifDependencies) {
        self.entries
            .lock()
            .unwrap()
            .insert(Self::key(path), Arc::new(dependencies));
    }

    pub fn matching(&self, path: &Path, bytes: &[u8]) -> Option<Arc<FinalNifDependencies>> {
        let entry = self.lookup(path);
        let matched = entry.filter(|entry| entry.digest == *blake3::hash(bytes).as_bytes());
        self.record_match(matched.is_some());
        matched
    }

    pub(crate) fn lookup(&self, path: &Path) -> Option<Arc<FinalNifDependencies>> {
        let key = Self::key(path);
        self.entries.lock().unwrap().get(&key).cloned()
    }

    pub(crate) fn record_match(&self, matched: bool) {
        if matched {
            self.hits.fetch_add(1, Ordering::Relaxed);
        } else {
            self.misses.fetch_add(1, Ordering::Relaxed);
        }
    }

    pub fn counts(&self) -> (usize, usize) {
        (
            self.hits.load(Ordering::Relaxed),
            self.misses.load(Ordering::Relaxed),
        )
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ManifestTexture {
    /// FO4 texture path as stored on the resolved material slot. It may already carry a leading `textures\`; the encoder normalizes it (RULE 1).
    pub path: String,
    /// Semantic slot role. Drives sRGB per RULE 4 via [`role_is_srgb`]; a free-form string, and unknown roles are linear.
    pub role: String,
}

impl ManifestTexture {
    pub fn is_srgb(&self) -> bool {
        role_is_srgb(&self.role)
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MeshModtEntry {
    /// Resolved FO4 material paths (leaf `.bgsm`/`.bgem`), Mode-A order; deduped by file hash at encode time.
    #[serde(default)]
    pub materials: Vec<String>,
    /// Textures from the resolved material slots (Mode A), with slot roles, deduped by file hash at encode time.
    #[serde(default)]
    pub textures: Vec<ManifestTexture>,
    /// `BGSAddonNode` indices referenced by the mesh's addon-node blocks. Empty for static-mesh targets (the only calibrated case).
    #[serde(default)]
    pub addon_nodes: Vec<u32>,
}

/// The full manifest: `output-mesh-path -> entry`, a bare JSON object. The key is normalized like `harvest_modt::normalize_model_path`
/// (lowercase, forward slashes, no leading `meshes/`) so the phase can look up a record's `MODL` directly.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub struct MeshModtManifest {
    pub meshes: BTreeMap<String, MeshModtEntry>,
}

impl MeshModtManifest {
    pub fn get(&self, normalized_model_path: &str) -> Option<&MeshModtEntry> {
        self.meshes.get(normalized_model_path)
    }

    pub fn is_empty(&self) -> bool {
        self.meshes.is_empty()
    }
}

/// The sRGB rule (README RULE 4): sRGB-ness is a property of the texture's semantic slot role, not its filename suffix or DDS format.
/// sRGB: diffuse/base, greyscale, envmap/cubemap, glow/emissive, and the effect shader Source/Greyscale/EnvMap roles. Everything
/// else (normal, smoothspec, specular, inner/wrinkle/displacement/envmask) and any unknown role is linear.
pub fn role_is_srgb(role: &str) -> bool {
    matches!(
        role.trim().to_ascii_lowercase().as_str(),
        "diffuse"
            | "base"
            | "greyscale"
            | "grayscale"
            | "envmap"
            | "cubemap"
            | "eff_envmap"
            | "glow"
            | "emissive"
            | "eff_source"
            | "eff_greyscale"
            | "eff_grayscale"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manifest_serializes_as_bare_map() {
        let mut m = MeshModtManifest::default();
        m.meshes.insert(
            "setdressing/x.nif".to_string(),
            MeshModtEntry {
                materials: vec!["materials\\x.bgsm".to_string()],
                textures: vec![ManifestTexture {
                    path: "textures\\x_d.dds".to_string(),
                    role: "diffuse".to_string(),
                }],
                addon_nodes: vec![],
            },
        );
        let json = serde_json::to_string(&m).unwrap();
        assert!(json.starts_with("{\"setdressing/x.nif\":"), "got {json}");
        let back: MeshModtManifest = serde_json::from_str(&json).unwrap();
        assert!(back.get("setdressing/x.nif").is_some());
    }
}

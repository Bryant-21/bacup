//! FO4 `MODT` compute for novel converted meshes: the raw bytes the Creation Kit builds from a [`MeshModtEntry`], calibrated
//! against vanilla (`src/test_fixtures/modt/README.md` defines the RULE numbers). The layout matches the ESP `model_info` codec:
//! ```text
//! u32 counter_count == 4
//! u32 counters[4]    == [num_textures, num_addon_nodes, srgb_count, num_materials]
//! Texture[num_textures] | u32 addon_nodes[num_addon_nodes] | Material[num_materials]   (Texture and Material: 12 bytes)
//! ```
//! An entry is `{ u32 file_hash, u8 ext[4], u32 folder_hash }` (the BA2 file hash; `ext` is `dds\0`/`bgsm`/`bgem`, little-endian).
//! Hash is `bsarchive_native::fo4::hash_file`. RULE 1: prepend `textures\` / `materials\` unless already there. RULE 2: textures
//! come from the resolved material slots, deduped by file hash. RULE 4: sRGB is counted by slot role
//! ([`crate::modt_manifest::role_is_srgb`]); linear textures go first and sRGB last. RULE 3: swapped records get `None`.

use bsarchive_native::{BStr, fo4::hash_file};
use rustc_hash::FxHashSet;

use crate::modt_manifest::MeshModtEntry;

/// Hashes one path (already prefix-normalized) into its 12-byte MODT entry and a dedup key.
fn hash_entry(path: &str) -> ([u8; 12], (u32, u32, u32)) {
    let (h, _) = hash_file(BStr::new(path.as_bytes()));
    let mut out = [0u8; 12];
    out[0..4].copy_from_slice(&h.file.to_le_bytes());
    out[4..8].copy_from_slice(&h.extension.to_le_bytes());
    out[8..12].copy_from_slice(&h.directory.to_le_bytes());
    (out, (h.file, h.extension, h.directory))
}

fn ensure_prefixed(path: &str, prefix_dir: &str) -> String {
    let normalized = path.to_ascii_lowercase().replace('/', "\\");
    let needle = format!("{prefix_dir}\\");
    if normalized.starts_with(&needle) {
        path.to_string()
    } else {
        format!("{prefix_dir}\\{path}")
    }
}

/// Encodes the raw `MODT` bytes for a mesh's resolved graph. No material swap: the caller gates swaps via [`compute_modt`].
pub fn encode_modt(entry: &MeshModtEntry) -> Vec<u8> {
    let mut seen_tex: FxHashSet<(u32, u32, u32)> = FxHashSet::default();
    let mut tex_bytes: Vec<[u8; 12]> = Vec::with_capacity(entry.textures.len());
    let mut srgb_bytes: Vec<[u8; 12]> = Vec::new();
    for t in &entry.textures {
        let path = ensure_prefixed(&t.path, "textures");
        let (bytes, key) = hash_entry(&path);
        if seen_tex.insert(key) {
            if t.is_srgb() {
                srgb_bytes.push(bytes);
            } else {
                tex_bytes.push(bytes);
            }
        }
    }
    // `srgb_count` is a tail count, as in every vanilla MODT: a diffuse listed first is preloaded as linear and renders washed out.
    let srgb_count = srgb_bytes.len() as u32;
    tex_bytes.append(&mut srgb_bytes);

    let mut seen_mat: FxHashSet<(u32, u32, u32)> = FxHashSet::default();
    let mut mat_bytes: Vec<[u8; 12]> = Vec::with_capacity(entry.materials.len());
    for m in &entry.materials {
        let path = ensure_prefixed(m, "materials");
        let (bytes, key) = hash_entry(&path);
        if seen_mat.insert(key) {
            mat_bytes.push(bytes);
        }
    }

    let mut out = Vec::with_capacity(
        20 + tex_bytes.len() * 12 + entry.addon_nodes.len() * 4 + mat_bytes.len() * 12,
    );
    out.extend_from_slice(&4u32.to_le_bytes());
    out.extend_from_slice(&(tex_bytes.len() as u32).to_le_bytes());
    out.extend_from_slice(&(entry.addon_nodes.len() as u32).to_le_bytes());
    out.extend_from_slice(&srgb_count.to_le_bytes());
    out.extend_from_slice(&(mat_bytes.len() as u32).to_le_bytes());
    for e in &tex_bytes {
        out.extend_from_slice(e);
    }
    for a in &entry.addon_nodes {
        out.extend_from_slice(&a.to_le_bytes());
    }
    for e in &mat_bytes {
        out.extend_from_slice(e);
    }
    out
}

/// `Some(bytes)` for a non-swapped record, `None` if it carries a material swap (`MODS`/`MSWP`). Swaps
/// aren't resolved, so the caller falls back to deployed-ESM reuse (upgrade) or drops the record.
pub fn compute_modt(entry: &MeshModtEntry, has_material_swap: bool) -> Option<Vec<u8>> {
    if has_material_swap {
        return None;
    }
    Some(encode_modt(entry))
}

/// A decoded `MODT`: hashes only, since paths are not recoverable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedModt {
    pub num_textures: u32,
    pub num_addon_nodes: u32,
    pub srgb_count: u32,
    pub num_materials: u32,
    pub textures: Vec<[u8; 12]>,
    pub addon_nodes: Vec<u32>,
    pub materials: Vec<[u8; 12]>,
}

/// Decodes raw `MODT` bytes. `None` for a malformed payload, `counter_count != 4`, or trailing bytes.
pub fn decode_modt(b: &[u8]) -> Option<DecodedModt> {
    if b.len() < 20 {
        return None;
    }
    let rd = |o: usize| -> u32 { u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]]) };
    if rd(0) != 4 {
        return None;
    }
    let num_textures = rd(4);
    let num_addon_nodes = rd(8);
    let srgb_count = rd(12);
    let num_materials = rd(16);
    let mut off = 20usize;

    let read_entry = |off: &mut usize| -> Option<[u8; 12]> {
        if *off + 12 > b.len() {
            return None;
        }
        let mut e = [0u8; 12];
        e.copy_from_slice(&b[*off..*off + 12]);
        *off += 12;
        Some(e)
    };

    let mut textures = Vec::with_capacity(num_textures as usize);
    for _ in 0..num_textures {
        textures.push(read_entry(&mut off)?);
    }
    let mut addon_nodes = Vec::with_capacity(num_addon_nodes as usize);
    for _ in 0..num_addon_nodes {
        if off + 4 > b.len() {
            return None;
        }
        addon_nodes.push(rd(off));
        off += 4;
    }
    let mut materials = Vec::with_capacity(num_materials as usize);
    for _ in 0..num_materials {
        materials.push(read_entry(&mut off)?);
    }
    if off != b.len() {
        return None;
    }
    Some(DecodedModt {
        num_textures,
        num_addon_nodes,
        srgb_count,
        num_materials,
        textures,
        addon_nodes,
        materials,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::modt_manifest::{ManifestTexture, role_is_srgb};

    struct Case {
        name: &'static str,
        /// (path as stored on the slot, slot role, counts toward sRGB)
        textures: &'static [(&'static str, &'static str, bool)],
        materials: &'static [&'static str],
        addon_nodes: &'static [u32],
        /// Full normalized paths in `MODT` order: linear textures in gather order, then sRGB textures in gather order.
        linear: &'static [&'static str],
        srgb: &'static [&'static str],
        expected_materials: &'static [&'static str],
    }

    const CASES: &[Case] = &[
        Case {
            name: "effect shaders, one material, a diffuse-slot _n, case and slash variants",
            textures: &[
                ("textures\\Test\\Effects\\FlameTile_d.dds", "eff_source", true),
                ("textures\\Test\\Effects\\Gradients\\FlameGrad.dds", "eff_greyscale", true),
                ("textures\\Test\\Barrel\\barrel_d.dds", "diffuse", true),
                ("textures\\test\\barrel\\barrel_n.dds", "normal", false),
                ("textures\\test\\barrel\\barrel_s.dds", "smoothspec", false),
                ("textures\\Test\\Cubemaps\\Chrome_e.dds", "envmap", true),
                ("textures\\Test\\Effects\\VaporTile_n.dds", "diffuse", true),
                ("TEXTURES/TEST/BARREL/BARREL_D.DDS", "diffuse", true),
            ],
            materials: &["Materials\\Test\\Barrel01.BGSM", "materials/test/barrel01.bgsm"],
            addon_nodes: &[],
            linear: &["textures\\test\\barrel\\barrel_n.dds", "textures\\test\\barrel\\barrel_s.dds"],
            srgb: &[
                "textures\\test\\effects\\flametile_d.dds",
                "textures\\test\\effects\\gradients\\flamegrad.dds",
                "textures\\test\\barrel\\barrel_d.dds",
                "textures\\test\\cubemaps\\chrome_e.dds",
                "textures\\test\\effects\\vaportile_n.dds",
            ],
            expected_materials: &["materials\\test\\barrel01.bgsm"],
        },
        Case {
            name: "slots stored without the textures folder, two materials",
            textures: &[
                ("armor/testraider/raider_d.dds", "diffuse", true),
                ("armor/testraider/raider_n.dds", "normal", false),
                ("Armor/TestRaider/raider_s.dds", "smoothspec", false),
            ],
            materials: &["materials\\armor\\testraider\\raider.bgsm", "materials\\armor\\testraider\\skin.bgsm"],
            addon_nodes: &[],
            linear: &["textures\\armor\\testraider\\raider_n.dds", "textures\\armor\\testraider\\raider_s.dds"],
            srgb: &["textures\\armor\\testraider\\raider_d.dds"],
            expected_materials: &["materials\\armor\\testraider\\raider.bgsm", "materials\\armor\\testraider\\skin.bgsm"],
        },
        Case {
            name: "no material, inline texture sets only",
            textures: &[
                ("textures\\test\\lamp\\lamp_d.dds", "diffuse", true),
                ("textures\\test\\lamp\\lamp_n.dds", "normal", false),
                ("textures\\test\\lamp\\lamp_g.dds", "glow", true),
                ("textures\\test\\lamp\\lamp_s.dds", "smoothspec", false),
            ],
            materials: &[],
            addon_nodes: &[],
            linear: &["textures\\test\\lamp\\lamp_n.dds", "textures\\test\\lamp\\lamp_s.dds"],
            srgb: &["textures\\test\\lamp\\lamp_d.dds", "textures\\test\\lamp\\lamp_g.dds"],
            expected_materials: &[],
        },
        Case {
            name: "a BGEM and a BGSM whose slots the inline texture set never had",
            textures: &[
                ("textures\\test\\chandelier\\glass_e.dds", "eff_envmap", true),
                ("textures\\test\\chandelier\\glass_n.dds", "normal", false),
                ("textures\\test\\chandelier\\frame_d.dds", "diffuse", true),
            ],
            materials: &["Materials\\Test\\Chandelier\\Glass.BGEM", "Materials\\Test\\Chandelier\\Frame.BGSM"],
            addon_nodes: &[],
            linear: &["textures\\test\\chandelier\\glass_n.dds"],
            srgb: &["textures\\test\\chandelier\\glass_e.dds", "textures\\test\\chandelier\\frame_d.dds"],
            expected_materials: &["materials\\test\\chandelier\\glass.bgem", "materials\\test\\chandelier\\frame.bgsm"],
        },
        Case {
            name: "addon nodes sit between the textures and the materials",
            textures: &[("textures\\test\\flare\\flare_d.dds", "diffuse", true)],
            materials: &["materials\\test\\flare.bgem"],
            addon_nodes: &[7, 3],
            linear: &[],
            srgb: &["textures\\test\\flare\\flare_d.dds"],
            expected_materials: &["materials\\test\\flare.bgem"],
        },
    ];

    fn entry_of(case: &Case) -> MeshModtEntry {
        MeshModtEntry {
            materials: case.materials.iter().map(|m| m.to_string()).collect(),
            textures: case
                .textures
                .iter()
                .map(|&(path, role, _)| ManifestTexture { path: path.into(), role: role.into() })
                .collect(),
            addon_nodes: case.addon_nodes.to_vec(),
        }
    }

    fn expected_modt(case: &Case) -> Vec<u8> {
        let mut out = Vec::new();
        let counters = [
            4,
            (case.linear.len() + case.srgb.len()) as u32,
            case.addon_nodes.len() as u32,
            case.srgb.len() as u32,
            case.expected_materials.len() as u32,
        ];
        for word in counters {
            out.extend_from_slice(&word.to_le_bytes());
        }
        for path in case.linear.iter().chain(case.srgb) {
            out.extend_from_slice(&hash_entry(path).0);
        }
        for node in case.addon_nodes {
            out.extend_from_slice(&node.to_le_bytes());
        }
        for path in case.expected_materials {
            out.extend_from_slice(&hash_entry(path).0);
        }
        out
    }

    #[test]
    fn compute_follows_the_documented_rules_on_hand_made_meshes() {
        for case in CASES {
            // RULE 4: sRGB follows the slot role, whatever the file suffix says.
            for &(path, role, srgb) in case.textures {
                assert_eq!(role_is_srgb(role), srgb, "{}: role '{role}' ({path})", case.name);
            }
            let got = encode_modt(&entry_of(case));
            assert_eq!(got, expected_modt(case), "{}", case.name);
            let decoded = decode_modt(&got).expect("computed MODT decodes");
            assert_eq!(decoded.srgb_count as usize, case.srgb.len(), "{}", case.name);
            assert_eq!(decoded.addon_nodes, case.addon_nodes, "{}", case.name);
        }
    }

    #[test]
    fn decode_rejects_malformed() {
        assert!(decode_modt(&[]).is_none());
        assert!(decode_modt(&[0u8; 8]).is_none());
        let mut b = 5u32.to_le_bytes().to_vec();
        b.extend_from_slice(&[0u8; 16]);
        assert!(decode_modt(&b).is_none());
        let mut b = 4u32.to_le_bytes().to_vec();
        b.extend_from_slice(&0u32.to_le_bytes()); // 0 textures
        b.extend_from_slice(&0u32.to_le_bytes()); // 0 addon
        b.extend_from_slice(&0u32.to_le_bytes()); // 0 srgb
        b.extend_from_slice(&0u32.to_le_bytes()); // 0 materials
        b.push(0xAB);
        assert!(decode_modt(&b).is_none());
    }
}

//! A user mod's alternate textures on base-game meshes. The mod's run does not convert those meshes: the converted master ships them, with
//! materials named by that run. A swap only reaches a shape through the material its NIF names, so the MSWP names the master's material
//! (read from the master's converted NIF) and the replacement is that material with the mod's textures, written under the mod's namespace.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use bsarchive_native::archive_api::ArchiveReader;
use conv_core::error::ConversionError;
use conv_core::legacy_assets::strip_legacy_asset_root;
use conv_core::host::replacement_path;
use materials_native::{bgem, bgsm};
use nif_core_native::material_swaps::{converted_shape, shader_of, source_shape};
use nif_core_native::model::{NifFile, NifValue};

use crate::phase::gamebryo_nifs::{normalize_texture_slot, smooth_spec_path};

/// What [`ConvertedMasters`] reads: the converted masters' archives, the mod's own Data folders and the source game's (unconverted base meshes).
#[derive(Clone, Default)]
pub struct Inputs<'a> {
    pub archives: &'a [PathBuf],
    pub mod_roots: &'a [PathBuf],
    pub source_roots: Vec<PathBuf>,
}

pub struct ConvertedMasters {
    archives: Vec<(PathBuf, Option<ArchiveReader>)>,
    mod_roots: Vec<PathBuf>,
    source_roots: Vec<PathBuf>,
    materials_out: PathBuf,
    /// Model key -> the master's material per source geometry index; `None` when the run converts it or no master has it.
    by_model: HashMap<String, Option<Vec<Option<String>>>>,
}

impl ConvertedMasters {
    /// `None` outside a user-mod run (no converted master archives).
    pub fn new(inputs: &Inputs<'_>, mod_path: Option<&Path>) -> Option<Self> {
        if inputs.archives.is_empty() {
            return None;
        }
        Some(Self {
            archives: inputs.archives.iter().map(|path| (path.clone(), None)).collect(),
            mod_roots: inputs.mod_roots.to_vec(),
            source_roots: inputs.source_roots.iter().filter(|root| !inputs.mod_roots.contains(root)).cloned().collect(),
            materials_out: mod_path?.join("data").join("materials"),
            by_model: HashMap::new(),
        })
    }

    pub fn material_swap(&mut self, model: &str, index: u32, replacement: &str, textures: [&str; 3]) -> Result<Option<String>, ConversionError> {
        let Some(original) = self.shape_material(model, index) else { return Ok(None) };
        let Some(bytes) = self.read_master(&format!("materials/{original}")) else { return Ok(None) };
        let invalid = |error: String| ConversionError::InvalidData(format!("{original}: {error}"));
        let effect = is_effect_material(&original);
        let swapped = if effect {
            bgem::write(&swapped_effect_material(bgem::parse(&bytes).map_err(|error| invalid(error.to_string()))?, textures))
        } else {
            bgsm::write(&swapped_material(bgsm::parse(&bytes).map_err(|error| invalid(error.to_string()))?, textures))
        };
        let path = self.materials_out.join(replacement_path(replacement, &original).replace('\\', "/"));
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|error| ConversionError::context(format!("create {}: {error}", parent.display()), error))?;
        }
        std::fs::write(&path, swapped).map_err(|error| ConversionError::context(format!("write {}: {error}", path.display()), error))?;
        Ok(Some(original))
    }

    fn shape_material(&mut self, model: &str, index: u32) -> Option<String> {
        let source = mesh_relative(strip_legacy_asset_root(&mesh_relative(model)));
        let key = model.replace('/', "\\").to_ascii_lowercase();
        if !self.by_model.contains_key(&key) {
            let materials = self.model_materials(&mesh_relative(model), &source);
            self.by_model.insert(key.clone(), materials);
        }
        self.by_model[&key].as_ref()?.get(index as usize)?.clone()
    }

    fn model_materials(&mut self, converted: &str, source: &str) -> Option<Vec<Option<String>>> {
        let base_source = find_file(&self.source_roots, &format!("meshes/{source}"));
        // The run converts a mesh the mod ships (unless it is the base's own file).
        if let Some(own) = find_file(&self.mod_roots, &format!("meshes/{source}"))
            && base_source.as_ref().is_none_or(|base| !same_bytes(base, &own))
        {
            return None;
        }
        let source = NifFile::load(base_source?).ok()?;
        let converted = NifFile::from_bytes(&self.read_master(&format!("meshes/{converted}"))?, None).ok()?;
        let geometry = source.blocks.iter().filter(|block| block.type_name.ends_with("TriShape") || block.type_name.ends_with("TriStrips")).count();
        Some((0..geometry as u32).map(|index| master_material(&source, &converted, index)).collect())
    }

    /// A converted master's file (`Data`-relative): loose beside its archive first, else from the archive.
    fn read_master(&mut self, relative: &str) -> Option<Vec<u8>> {
        for (archive, reader) in &mut self.archives {
            let dir = archive.parent().unwrap_or(Path::new("."));
            if let Some(loose) = find_file(&[dir.join("data"), dir.to_path_buf()], relative) {
                return source_vfs::read(loose).ok();
            }
            if reader.is_none() && source_vfs::is_file(&archive) {
                *reader = ArchiveReader::open(archive).ok();
            }
            if let Some(bytes) = reader.as_ref().and_then(|reader| reader.read_file(relative).ok()) {
                return Some(bytes);
            }
        }
        None
    }
}

/// The material file the converted NIF gives the source shape at `index`, `Materials\`-relative: the BGSM of a lit shape, or the BGEM of one
/// the conversion made an effect; `None` for a dropped shape or one without a material file.
fn master_material(source: &NifFile, converted: &NifFile, index: u32) -> Option<String> {
    let (shape, rank) = source_shape(source, index)?;
    let shader = converted.blocks.get(shader_of(&converted.blocks[converted_shape(converted, &shape, rank)?])?)?;
    let Some(NifValue::String(name)) = shader.get_field("Name") else { return None };
    let name = name.trim_end_matches('\0').trim().replace('/', "\\");
    let shader_type = if is_effect_material(&name) { "BSEffectShaderProperty" } else { "BSLightingShaderProperty" };
    if shader.type_name != shader_type || !(name.to_ascii_lowercase().ends_with(".bgsm") || is_effect_material(&name)) {
        return None;
    }
    let relative = match name.get(..10) {
        Some(head) if head.eq_ignore_ascii_case("materials\\") => &name[10..],
        _ => &name,
    };
    Some(relative.to_string())
}

/// The master's material with the alternate texture's diffuse, normal and smooth-spec, as the NIF stage swaps a shape's own material.
fn swapped_material(mut material: bgsm::BgsmData, [diffuse, normal, smooth_spec]: [&str; 3]) -> bgsm::BgsmData {
    let normal = normalize_texture_slot(normal);
    material.SmoothSpecTexture = if smooth_spec.is_empty() { smooth_spec_path(&normal) } else { normalize_texture_slot(smooth_spec) };
    material.SpecularEnabled &= !material.SmoothSpecTexture.is_empty();
    material.DiffuseTexture = normalize_texture_slot(diffuse);
    material.NormalTexture = normal;
    material
}

/// The same for an effect material: the diffuse is its base texture, and an environment mask follows the normal as the NIF stage derives it.
fn swapped_effect_material(mut material: bgem::BgemData, [diffuse, normal, smooth_spec]: [&str; 3]) -> bgem::BgemData {
    let normal = normalize_texture_slot(normal);
    if !material.EnvmapMaskTexture.is_empty() {
        material.EnvmapMaskTexture = if smooth_spec.is_empty() { smooth_spec_path(&normal) } else { normalize_texture_slot(smooth_spec) };
    }
    material.BaseTexture = normalize_texture_slot(diffuse);
    material.NormalTexture = normal;
    material
}

fn is_effect_material(path: &str) -> bool {
    path.to_ascii_lowercase().ends_with(".bgem")
}

/// `Meshes\`-relative, forward slashes.
fn mesh_relative(path: &str) -> String {
    let path = path.trim_end_matches('\0').trim().replace('\\', "/");
    let path = path.trim_start_matches('/');
    match path.get(..7) {
        Some(head) if head.eq_ignore_ascii_case("meshes/") => path[7..].to_string(),
        _ => path.to_string(),
    }
}

/// The first root holding `relative`, any case (the source trees keep the archives' case).
fn find_file(roots: &[PathBuf], relative: &str) -> Option<PathBuf> {
    roots.iter().find_map(|root| {
        let mut path = root.clone();
        for part in relative.split('/').filter(|part| !part.is_empty()) {
            let exact = path.join(part);
            path = if source_vfs::exists(&exact) {
                exact
            } else {
                source_vfs::read_dir(&path).ok()?.into_iter().find(|entry| entry.file_name().unwrap_or_default().to_string_lossy().eq_ignore_ascii_case(part))?
            };
        }
        source_vfs::is_file(&path).then_some(path)
    })
}

fn same_bytes(a: &Path, b: &Path) -> bool {
    match (source_vfs::read(a), source_vfs::read(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn named(name: &str) -> Option<indexmap::IndexMap<String, NifValue>> {
        Some([("Name".to_string(), NifValue::String(name.into()))].into_iter().collect())
    }

    /// The master's shapes are found by source index (name and rank), not by position.
    #[test]
    fn a_swap_on_a_converted_master_mesh_names_the_master_material_and_writes_the_mod_replacement() {
        let dir = tempfile::tempdir().unwrap();
        let (master, source_root, mod_root, mod_path) = (dir.path().join("fnv"), dir.path().join("source"), dir.path().join("mod"), dir.path().join("out"));

        let mut source = NifFile::new("fnv");
        for name in ["Pole:0", "Cloth:0", "Cloth:1", "Glow"] {
            source.add_block("NiTriShape", named(name));
        }
        let source_path = source_root.join("meshes/clutter/flags/NV_FOA_Flag.NIF");
        std::fs::create_dir_all(source_path.parent().unwrap()).unwrap();
        source.save(Some(source_path.clone())).unwrap();

        let mut converted = NifFile::new("fo4");
        let lit = |nif: &mut NifFile, material: &str| nif.add_block("BSLightingShaderProperty", named(material));
        let pole = lit(&mut converted, r"Materials\fnv\gamebryo\gamebryo_0001.bgsm");
        let cloth = lit(&mut converted, r"Materials\fnv\gamebryo\gamebryo_0002.bgsm");
        let cloth_hem = lit(&mut converted, r"Materials\fnv\gamebryo\gamebryo_0003.bgsm");
        let glow = converted.add_block("BSEffectShaderProperty", named(r"Materials\fnv\gamebryo\gamebryo_0004.bgem"));
        for (name, shader) in [("Cloth:0", cloth), ("Pole:0", pole), ("Cloth:1", cloth_hem), ("Glow", glow)] {
            let mut fields = named(name).unwrap();
            fields.insert("Shader Property".into(), NifValue::Ref(shader as i32));
            converted.add_block("BSTriShape", Some(fields));
        }
        let converted_path = master.join("data/meshes/fnv/clutter/flags/nv_foa_flag.nif");
        std::fs::create_dir_all(converted_path.parent().unwrap()).unwrap();
        converted.save(Some(converted_path)).unwrap();
        let mut material = bgsm::BgsmData {
            DiffuseTexture: r"fnv\clutter\flags\foa_d.dds".into(),
            NormalTexture: r"fnv\clutter\flags\foa_n.dds".into(),
            SmoothSpecTexture: r"fnv\clutter\flags\foa_s.dds".into(),
            SpecularEnabled: true,
            SpecularMult: 0.25,
            ..Default::default()
        };
        material.header.signature = bgsm::BGSM_SIGNATURE;
        material.header.version = 2;
        let material_path = master.join("data/materials/fnv/gamebryo/gamebryo_0003.bgsm");
        std::fs::create_dir_all(material_path.parent().unwrap()).unwrap();
        std::fs::write(&material_path, bgsm::write(&material)).unwrap();

        let archives = [master.join("FNV - Main.ba2")];
        let inputs = Inputs { archives: &archives, mod_roots: std::slice::from_ref(&mod_root), source_roots: vec![source_root.clone()] };
        let mut masters = ConvertedMasters::new(&inputs, Some(&mod_path)).unwrap();
        let model = r"fnv\clutter\flags\NV_FOA_Flag.NIF";
        let replacement = r"fnv\Long15Reloaded\swaps\fnv\clutter\flags\nv_foa_flag_cloth_2_003755.bgsm";
        let textures = [r"fnv\Long15Reloaded\Flags\NCR_d.dds", r"textures\fnv\Long15Reloaded\Flags\NCR_n.dds", ""];
        let original = masters.material_swap(model, 2, replacement, textures).unwrap();
        assert_eq!(original.as_deref(), Some(r"fnv\gamebryo\gamebryo_0003.bgsm"), "\"Cloth:1\" is the second Cloth");
        let written = bgsm::parse(&source_vfs::read(mod_path.join("data/materials").join(replacement.replace('\\', "/"))).unwrap()).unwrap();
        assert_eq!(written.DiffuseTexture.trim_end_matches('\0'), "fnv/Long15Reloaded/Flags/NCR_d.dds");
        assert_eq!(written.NormalTexture.trim_end_matches('\0'), "fnv/Long15Reloaded/Flags/NCR_n.dds");
        assert_eq!(written.SmoothSpecTexture.trim_end_matches('\0'), "fnv/Long15Reloaded/Flags/NCR_s.dds");
        assert!(written.SpecularEnabled);
        assert_eq!(written.SpecularMult, 0.25, "everything else is the master's material");

        let mut effect = bgem::BgemData { BaseTexture: r"fnv\clutter\flags\glow_d.dds".into(), EnvmapMaskTexture: r"fnv\clutter\flags\glow_s.dds".into(), ..Default::default() };
        effect.header.signature = bgem::BGEM_SIGNATURE;
        effect.header.version = 2;
        std::fs::write(material_path.with_file_name("gamebryo_0004.bgem"), bgem::write(&effect)).unwrap();
        let original = masters.material_swap(model, 3, replacement, textures).unwrap();
        assert_eq!(original.as_deref(), Some(r"fnv\gamebryo\gamebryo_0004.bgem"), "the master made the shape an effect");
        let written = bgem::parse(&source_vfs::read(mod_path.join("data/materials").join(replacement.replace('\\', "/").replace(".bgsm", ".bgem"))).unwrap()).unwrap();
        assert_eq!(written.BaseTexture.trim_end_matches('\0'), "fnv/Long15Reloaded/Flags/NCR_d.dds");
        assert_eq!(written.EnvmapMaskTexture.trim_end_matches('\0'), "fnv/Long15Reloaded/Flags/NCR_s.dds");

        assert_eq!(masters.material_swap(model, 4, replacement, textures).unwrap(), None, "no such shape");
        assert_eq!(masters.material_swap(r"fnv\clutter\flags\Other.nif", 0, replacement, textures).unwrap(), None, "no master ships it");

        let own = mod_root.join("meshes/clutter/flags/NV_FOA_Flag.NIF");
        std::fs::create_dir_all(own.parent().unwrap()).unwrap();
        std::fs::write(&own, b"edited").unwrap();
        let mut masters = ConvertedMasters::new(&inputs, Some(&mod_path)).unwrap();
        assert_eq!(masters.material_swap(model, 2, replacement, textures).unwrap(), None);
        source_vfs::copy(&source_path, &own).unwrap();
        let mut masters = ConvertedMasters::new(&inputs, Some(&mod_path)).unwrap();
        assert!(masters.material_swap(model, 2, replacement, textures).unwrap().is_some(), "an unchanged copy is the master's mesh");

        assert!(ConvertedMasters::new(&Inputs::default(), Some(&mod_path)).is_none(), "not a user-mod run");
    }
}

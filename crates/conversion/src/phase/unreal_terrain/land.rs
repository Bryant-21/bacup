use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use conv_core::converter_ids::ConverterKey;
use conv_core::error::ConversionError;
use conv_core::world::{FormKey, World};
use terrain_native::btd4::Btd4Reader;
use terrain_native::land_encode::{decode_vhgt_heights, encode_vhgt, generate_vnml};

use super::TerrainImport;

pub(crate) fn synchronize(run: &mut crate::run::ConversionRun) -> Result<usize, ConversionError> {
    if run.target != crate::game::Game::Fo4 { return Ok(0); }
    let Some(mod_path) = run.config.mod_path.clone() else { return Ok(0) };
    let path = mod_path.join("unreal_import.json");
    if !source_vfs::is_file(&path) { return Ok(0); }
    let read = || -> Result<crate::unreal_plan::ImportManifest, String> {
        let receipt: serde_json::Value = serde_json::from_slice(&source_vfs::read(path).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
        serde_json::from_value(receipt["manifest"].clone()).map_err(|e| e.to_string())
    };
    let import = read().map_err(ConversionError::InvalidData)?;
    if import.terrain.is_empty() { return Ok(0); }
    import.validate().map_err(ConversionError::InvalidData)?;
    if !import.target_plugin.as_deref().is_some_and(|p| p.eq_ignore_ascii_case(&run.config.output_plugin_name)) {
        return Err(ConversionError::InvalidData("Terrain import target plugin differs from the record conversion".into()));
    }
    let cancel = run.cancel.clone();
    let (count, grass) = super::super::creature_worlds::with_output_world(run, &[*b"WRLD", *b"CELL", *b"LAND", *b"GRAS"], |world| {
        let grass = grass_records(world, &mod_path, &import.terrain).map_err(ConversionError::InvalidData)?;
        let count = install(world, &mod_path, &import.terrain, &cancel).map_err(ConversionError::InvalidData)?;
        Ok((count, grass))
    })?;
    for (path, index, forms) in grass {
        index.bind_grass_forms(&path, &forms).map_err(ConversionError::InvalidData)?;
    }
    Ok(count)
}

fn grass_records(world: &mut World<'_>, mod_path: &Path, imports: &[TerrainImport])
    -> Result<Vec<(std::path::PathBuf, terrain_native::unreal::archive::Index, serde_json::Value)>, String> {
    use conv_core::plugin::{Rec, Sub};
    let mut result = Vec::new();
    let mut records = BTreeMap::new();
    for id in world.target_form_ids(b"GRAS") {
        let record = world.target_record(id).ok_or("Cannot read grass record")?;
        if let Some(name) = record.first(b"EDID") {
            let name = std::str::from_utf8(name.strip_suffix(&[0]).unwrap_or(name)).map_err(|e| e.to_string())?.to_ascii_lowercase();
            if records.insert(name, record).is_some() { return Err("Duplicate grass EditorID".into()); }
        }
    }
    let mut bounds = BTreeMap::new();
    for import in imports.iter().filter(|i| i.grass.is_some()) {
        let path = mod_path.join("Terrain").join(format!("{}.btd4", import.worldspace));
        let index = terrain_native::unreal::archive::Index::open(&path)?;
        let models = index.metadata["grass_models"].as_object().ok_or("Terrain lacks generated grass batches")?;
        let mut forms = serde_json::Map::new();
        for (binding, model) in models {
            if binding.len() != 64 || !binding.bytes().all(|b| b.is_ascii_hexdigit()) { return Err("Invalid grass batch identity".into()); }
            let model = model.as_str().ok_or("Invalid grass model")?;
            if !import.grass.as_deref().unwrap().iter().any(|b| b.model.eq_ignore_ascii_case(model)) { return Err("Terrain grass model is absent from its import manifest".into()); }
            let prefix = model.split('/').next().ok_or("Missing grass model prefix")?;
            if !prefix.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') { return Err("Grass model prefix cannot form an EditorID".into()); }
            let editor_id = format!("{prefix}_Grass_{}", &binding[..32]);
            let name = editor_id.to_ascii_lowercase();
            let model_key = model.to_ascii_lowercase();
            if !bounds.contains_key(&model_key) {
                let model_path = terrain_native::unreal::archive::checked_path(&mod_path.join("data/Meshes"), model)?;
                let nif = nif_core_native::model::NifFile::from_bytes(&source_vfs::read(model_path).map_err(|e| e.to_string())?, None).map_err(|e| e.to_string())?;
                bounds.insert(model_key.clone(), super::super::unreal_meshes::baked_model_bounds(&nif)?);
            }
            let mut data = vec![0u8;32];
            data[0] = 1;
            data[2] = 90;
            data[28] = 1;
            let subs = vec![Sub { sig:*b"EDID",data:format!("{editor_id}\0").into_bytes() },
                Sub { sig:*b"OBND",data:bounds[&model_key].iter().flat_map(|v| v.to_le_bytes()).collect() },
                Sub { sig:*b"MODL",data:format!("{model}\0").into_bytes() }, Sub { sig:*b"DATA",data }];
            let id = if let Some(existing) = records.get(&name) {
                if existing.flags & 0x20 != 0 || existing.subs != subs { return Err(format!("Generated grass EditorID conflicts with existing record: {editor_id}")); }
                existing.form_id
            } else {
                let key = ConverterKey::new("GRAS.unreal", binding.to_ascii_lowercase());
                let synthetic = FormKey { plugin: world.intern(key.as_str()), local: 0 };
                let target = world.allocate_keyed(synthetic, &key).map_err(|e| e.to_string())?;
                let id = world.target_raw(target).ok_or("Grass id outside the target")?;
                let record = Rec { sig:*b"GRAS",form_id:id,flags:0,version_control:0,form_version:131,version2:0,subs };
                world.try_add(record.clone()).map_err(|e| e.to_string())?;
                records.insert(name,record);
                id
            };
            forms.insert(binding.clone(), serde_json::json!({"plugin":world.target.name,"object_id":id & 0xffffff}));
        }
        result.push((path,index,serde_json::Value::Object(forms)));
    }
    Ok(result)
}

fn install(world: &mut World<'_>, mod_path: &Path, imports: &[TerrainImport], cancel: &AtomicBool) -> Result<usize, String> {
    let mut changed = Vec::new();
    for import in imports {
        if cancel.load(Ordering::Relaxed) { return Err("cancelled".into()); }
        let worlds: Vec<_> = world.target_form_ids(b"WRLD").into_iter().filter(|&id| {
            world.target_record(id).and_then(|r| r.first(b"EDID").map(|s| s.strip_suffix(&[0]).unwrap_or(s).eq_ignore_ascii_case(import.worldspace.as_bytes()))) == Some(true)
        }).collect();
        let [world_id] = worlds.as_slice() else { return Err(format!("Terrain requires one target WRLD named {}", import.worldspace)); };
        let btd = Btd4Reader::open(&mod_path.join("Terrain").join(format!("{}.btd4", import.worldspace)))?;
        let header = btd.header();
        if !btd.external_geometry() || !header.worldspace_editor_id.eq_ignore_ascii_case(&import.worldspace)
            || header.plugin_names.len() != 1 || !header.plugin_names[0].eq_ignore_ascii_case(&world.target.name) {
            return Err(format!("BTD4 identity does not match target {}/{}", world.target.name, import.worldspace));
        }
        let requested: BTreeSet<_> = import.cells.iter().copied().collect();
        let mut lands = BTreeMap::new();
        for id in world.target_form_ids(b"LAND") {
            let path = world.group_path(id);
            if !path.iter().any(|g| g.kind == 1 && g.label == world_id.to_le_bytes()) { continue; }
            let cell_id = path.iter().find(|g| g.kind == 6).map(|g| u32::from_le_bytes(g.label)).ok_or("LAND has no parent CELL")?;
            let cell = world.target_record(cell_id).filter(|r| r.sig == *b"CELL").ok_or("LAND parent CELL is missing")?;
            let grid = cell.first(b"XCLC").filter(|d| d.len() == 12).ok_or("Terrain CELL lacks a valid FO4 grid")?;
            let xy = [i32::from_le_bytes(grid[..4].try_into().unwrap()), i32::from_le_bytes(grid[4..8].try_into().unwrap())];
            if requested.contains(&xy) && lands.insert(xy, id).is_some() {
                return Err(format!("Multiple LAND records for {} {xy:?}", import.worldspace));
            }
        }
        for xy in requested {
            if cancel.load(Ordering::Relaxed) { return Err("cancelled".into()); }
            let id = lands.get(&xy).ok_or_else(|| format!("Missing target LAND for {} {xy:?}", import.worldspace))?;
            let dense = btd.cell(xy[0], xy[1]).and_then(|c| c.heights).ok_or_else(|| format!("Missing BTD4 heights for {} {xy:?}", import.worldspace))?;
            let heights: Vec<_> = (0..33).flat_map(|y| (0..33).map(move |x| (x * 4, y * 4)))
                .map(|(x, y)| header.height_min + f32::from(dense[y * 129 + x]) * header.height_scale).collect();
            let encoded = encode_vhgt(&heights).map_err(|e| format!("{} {xy:?}: {e}", import.worldspace))?;
            let normals = generate_vnml(&decode_vhgt_heights(&encoded)?);
            let mut record = world.target_record(*id).ok_or("LAND disappeared during terrain synchronization")?;
            if !record.first(b"DATA").is_some_and(|d| d.len() == 4 && d[0] & 1 != 0) {
                return Err(format!("LAND {id:08X} has no enabled height map"));
            }
            for (sig, bytes) in [(*b"VHGT", encoded.raw), (*b"VNML", normals)] {
                let field = record.first_mut(&sig).ok_or_else(|| format!("LAND {id:08X} lacks {}", String::from_utf8_lossy(&sig)))?;
                *field = bytes;
            }
            changed.push(record);
        }
    }
    let count = changed.len();
    world.commit(changed);
    Ok(count)
}

#[cfg(test)]
mod tests {
    use super::*;
    use conv_core::plugin::{Plugin, Rec, Sub};
    use conv_core::world::GroupKey;
    use terrain_native::btd4::{Btd4Header, Btd4Writer, CellChannels};

    fn record(sig: &[u8; 4], id: u32, fields: Vec<(&[u8; 4], Vec<u8>)>) -> Rec {
        Rec { sig: *sig, form_id: id, flags: 0, version_control: 0, form_version: 131, version2: 0,
            subs: fields.into_iter().map(|(s, data)| Sub { sig: *s, data }).collect() }
    }

    fn world_named(plugin: &str) -> World<'static> {
        let mut world = World::new(Plugin::from_records(plugin, &[], &[]).unwrap(), vec![], None);
        for (i, name) in ["Tamriel", "Other"].into_iter().enumerate() {
            let wrld = 0x800 + i as u32 * 0x10;
            let cell = wrld + 1;
            world.add(record(b"WRLD", wrld, vec![(b"EDID", format!("{name}\0").into_bytes())]));
            let mut groups = vec![GroupKey { label: *b"WRLD", kind: 0 }, GroupKey { label: wrld.to_le_bytes(), kind: 1 },
                GroupKey { label: [0; 4], kind: 4 }, GroupKey { label: [0; 4], kind: 5 }];
            world.add_in_group(record(b"CELL", cell, vec![(b"XCLC", [(-1i32).to_le_bytes(), 2i32.to_le_bytes(), [0; 4]].concat())]), groups.clone());
            groups.extend([GroupKey { label: cell.to_le_bytes(), kind: 6 }, GroupKey { label: cell.to_le_bytes(), kind: 9 }]);
            world.add_in_group(record(b"LAND", wrld + 2, vec![(b"DATA", 1u32.to_le_bytes().to_vec()),
                (b"VNML", generate_vnml(&vec![0.0; 1089])), (b"VHGT", encode_vhgt(&vec![0.0; 1089]).unwrap().raw),
                (b"BTXT", vec![1, 2, 3, 4, 0, 0, 0, 0])]), groups);
        }
        world
    }

    fn world() -> World<'static> { world_named("ImperialCity.esm") }

    fn import() -> TerrainImport {
        TerrainImport { worldspace: "Tamriel".into(), packages: vec!["/Game/Tile".into()], cells: vec![[-1, 2]],grass:None,
            unreal_to_target: [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0]] }
    }

    fn btd(root: &Path, owner: &str, heights: Vec<u16>) {
        let mut writer = Btd4Writer::with_external_geometry(Btd4Header {
            density: 128, height_min: -1024.0, height_scale: 0.5, worldspace_editor_id: "Tamriel".into(),
            plugin_names: vec![owner.into()], cell_min_x: -1, cell_min_y: 2, cell_max_x: -1, cell_max_y: 2,
        }, &root.join("Terrain/Tamriel.spill")).unwrap();
        writer.add_cell(-1, 2, CellChannels { heights: Some(heights), raw_terrain: None, alphas: None,
            layers: None, gcvr: None, colors: None, grass_points: None }).unwrap();
        writer.finish(&root.join("Terrain/Tamriel.btd4")).unwrap();
    }

    #[test]
    fn grass_records_roundtrip_bounds_identity_and_reject_conflicting_editor_ids() {
        use serde_json::json;
        use sha2::{Digest,Sha256};
        use super::super::super::unreal_meshes::{build_visual_nif,MeshMaterial,MeshTransform};
        let root = tempfile::tempdir().unwrap();
        btd(root.path(), "ImperialCity.esm", vec![32768;129*129]);
        let geometry = root.path().join("Terrain/Tamriel.btd4");
        let binding = "a".repeat(64);
        let model = "B21_ImperialCity/grass.nif";
        let metadata = serde_json::to_vec(&json!({"schema":"bethesda-unreal-terrain-index-v1",
            "components":[{"file":"unused.uterrain","sha256":"b".repeat(64),"bounds":[0,0,1,1]}],
            "grass_models":{&binding:model}})).unwrap();
        let mut envelope = b"UTRN\x01\0\0\0".to_vec();
        envelope.extend_from_slice(&(88+metadata.len() as u64).to_le_bytes());
        envelope.extend_from_slice(&Sha256::digest(source_vfs::read(&geometry).unwrap()));
        envelope.extend_from_slice(&1u32.to_le_bytes());
        envelope.extend_from_slice(&[0;12]);
        envelope.extend_from_slice(b"META\0\0\0\0");
        envelope.extend_from_slice(&88u64.to_le_bytes());
        envelope.extend_from_slice(&(metadata.len() as u64).to_le_bytes());
        envelope.extend(metadata);
        std::fs::write(geometry.with_extension("uterrain"),envelope).unwrap();
        let export = json!({"schema":"bethesda-unreal-export-v1","operation":"mesh","payload":{
            "coordinate_space":"unreal-local","positions":[[0,0,0],[2,0,0],[0,4,10]],"normals":[[0,0,1],[0,0,1],[0,0,1]],
            "uv_sets":[[[0,0],[1,0],[0,1]]],"indices":[0,1,2],"sections":[{"MaterialIndex":0,"FirstIndex":0,"NumTriangles":1}]}});
        let materials = [Some(MeshMaterial { path:"Test.bgsm".into(),diffuse:"d.dds".into(),normal:"n.dds".into(),requires_unreal_surface:false,two_sided:true,alpha_test:Some(128), uv_set:0 })];
        let mesh = build_visual_nif(&export,&materials,&MeshTransform::new([[1.0,0.0,0.0,0.0],[0.0,1.0,0.0,0.0],[0.0,0.0,1.0,0.0]]).unwrap(),false).unwrap();
        let mesh_path = root.path().join("data/Meshes").join(model);
        std::fs::create_dir_all(mesh_path.parent().unwrap()).unwrap();
        std::fs::write(&mesh_path,mesh.bytes).unwrap();
        let mut import = import();
        import.grass = Some(vec![terrain_native::unreal::grass::MeshBinding { grass_type:"grass".into(),variety_index:0,model:model.into(),mesh_scale:[1.0;3] }]);
        let mut world = world();
        world.reserve([0x800,0x801,0x802,0x810,0x811,0x812]);
        let generated = grass_records(&mut world,root.path(),&[import.clone()]).unwrap();
        assert_eq!(generated.len(),1);
        let forms = &generated[0].2;
        let id = forms[&binding]["object_id"].as_u64().unwrap() as u32;
        assert_eq!(forms[&binding]["plugin"],"ImperialCity.esm");
        let record = world.target_record(id).unwrap();
        assert_eq!(record.sig,*b"GRAS");
        assert_eq!(record.first(b"MODL").unwrap(),format!("{model}\0").as_bytes());
        let bounds:Vec<_> = record.first(b"OBND").unwrap().chunks_exact(2).map(|b|i16::from_le_bytes(b.try_into().unwrap())).collect();
        assert_eq!(bounds,[0,0,0,2,4,10]);
        assert_eq!(record.first(b"DATA").unwrap()[28],1);
        assert_eq!(grass_records(&mut world,root.path(),&[import.clone()]).unwrap()[0].2,*forms);
        assert_eq!(world.target_form_ids(b"GRAS").len(),1);
        generated[0].1.bind_grass_forms(&geometry,forms).unwrap();
        assert_eq!(terrain_native::unreal::archive::Index::open(&geometry).unwrap().metadata["grass_forms"],*forms);
        let mut changed = record;
        changed.first_mut(b"MODL").unwrap().push(b'x');
        world.commit(vec![changed]);
        assert!(grass_records(&mut world,root.path(),&[import]).err().unwrap().contains("conflicts"));
    }

    #[test]
    fn btd4_land_heights_preserve_world_topology_and_texture_fields() {
        let root = tempfile::tempdir().unwrap();
        btd(root.path(), "ImperialCity.esm", (0..129).flat_map(|y| (0..129).map(move |x| (x * 4 + y * 8) as u16)).collect());
        let mut world = world();
        let before = world.target_record(0x802).unwrap();
        let other = world.target_record(0x812).unwrap();
        let groups = world.group_path(0x802).to_vec();
        assert_eq!(install(&mut world, root.path(), &[import()], &AtomicBool::new(false)).unwrap(), 1);
        let after = world.target_record(0x802).unwrap();
        let heights = decode_vhgt_heights(&terrain_native::land_encode::EncodedVhgt { offset: 0.0, raw: after.first(b"VHGT").unwrap().to_vec() }).unwrap();
        for y in 0..33 { for x in 0..33 { assert_eq!(heights[y * 33 + x], -1024.0 + x as f32 * 8.0 + y as f32 * 16.0); } }
        assert_eq!(after.first(b"VNML").unwrap(), generate_vnml(&heights));
        assert_eq!(after.first(b"BTXT"), before.first(b"BTXT"));
        assert_eq!(after.first(b"DATA"), before.first(b"DATA"));
        assert_eq!(world.group_path(0x802), groups);
        assert_eq!(world.target_record(0x812), Some(other));
    }

    #[test]
    fn btd4_land_rejects_missing_cells_owner_mismatch_and_unrepresentable_heights_without_edits() {
        let root = tempfile::tempdir().unwrap();
        let mut world = world();
        let before = world.target_record(0x802);
        let mut missing = import();
        missing.cells.push([0, 2]);
        btd(root.path(), "ImperialCity.esm", vec![100; 129 * 129]);
        assert!(install(&mut world, root.path(), &[missing], &AtomicBool::new(false)).unwrap_err().contains("Missing target LAND"));
        assert_eq!(world.target_record(0x802), before);
        btd(root.path(), "Wrong.esm", vec![100; 129 * 129]);
        assert!(install(&mut world, root.path(), &[import()], &AtomicBool::new(false)).unwrap_err().contains("identity"));
        let mut heights = vec![100; 129 * 129];
        heights[4] = u16::MAX;
        btd(root.path(), "ImperialCity.esm", heights);
        assert!(install(&mut world, root.path(), &[import()], &AtomicBool::new(false)).unwrap_err().contains("VHGT delta"));
        assert_eq!(world.target_record(0x802), before);
        assert_eq!(install(&mut world, root.path(), &[import()], &AtomicBool::new(true)).unwrap_err(), "cancelled");
    }
}

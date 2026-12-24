use super::{CoverageIssue, source_form};
use crate::phase::unreal_meshes::{MeshGeometry, MeshImport, MeshPart, material_override_packages};
use crate::phase::unreal_terrain::TerrainImport;
use conv_core::plugin::Plugin;
use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, Ordering};
use terrain_native::unreal::{Affine, compose};

#[derive(Debug, Default, Serialize)]
pub struct TerrainCoverage {
    pub worlds: Vec<WorldCoverage>,
    pub unbound_maps: Vec<String>,
    pub grass_meshes: Vec<GrassMeshBinding>,
}
pub use terrain_native::unreal::grass::MeshBinding as GrassMeshBinding;

#[derive(Debug, PartialEq)]
pub struct GrassMeshPlan {
    pub meshes: Vec<MeshImport>,
    pub bindings: Vec<GrassMeshBinding>,
}
#[derive(Debug, Serialize)]
pub struct WorldCoverage {
    pub source_form: String,
    pub editor_id: String,
    pub source_cells: usize,
    pub catalog_covered_cells: usize,
    pub uncovered_cells: Vec<[i32; 2]>,
    pub unlocated_land_cells: Vec<String>,
    pub source_packages: Vec<String>,
    pub material_instances: usize,
    pub unverified_materials: usize,
    pub grass_types: Vec<String>,
}
pub struct Plan {
    pub imports: Vec<TerrainImport>,
    pub coverage: TerrainCoverage,
    pub issues: Vec<CoverageIssue>,
}

pub fn grass_meshes(
    catalog: &Value,
    prefix: &str,
    scale: [f64; 3],
) -> Result<GrassMeshPlan, String> {
    let definitions = catalog["payload"]["grass_types"]
        .as_object()
        .ok_or("Terrain catalog lacks cooked grass definitions; re-export it")?;
    let mut meshes = BTreeMap::new();
    let mut bindings = Vec::new();
    for (grass_type, definition) in definitions {
        if definition["Type"] != "LandscapeGrassType" {
            return Err("Invalid cooked grass definition".into());
        }
        let properties = &definition["Properties"];
        if properties.get("GrassVarieties").is_none() {
            if !properties["GrassMesh"].is_null() || !properties["GrassMesh_DEPRECATED"].is_null() {
                return Err("Deprecated grass mesh requires variety conversion".into());
            }
            continue;
        }
        let varieties = properties["GrassVarieties"]
            .as_array()
            .ok_or("Invalid cooked grass varieties")?;
        for (variety_index, variety) in varieties.iter().enumerate() {
            if terrain_native::unreal::grass::active_density(variety)? == 0.0 {
                continue;
            }
            let object = variety["GrassMesh"]["ObjectPath"]
                .as_str()
                .ok_or("Grass variety lacks a mesh identity")?;
            let package = object.split('.').next().unwrap_or_default();
            if !package.starts_with("/Game/")
                || package.contains(['\\', ':'])
                || package
                    .split('/')
                    .skip(1)
                    .any(|v| v.is_empty() || v == "..")
            {
                return Err(format!("Invalid cooked grass mesh: {object}"));
            }
            let overrides = match variety.get("OverrideMaterials") {
                None => vec![],
                Some(value) => material_override_packages(value.as_array().ok_or("Invalid grass material overrides")?)?,
            };
            let key = serde_json::to_vec(&(package.to_ascii_lowercase(), overrides.iter()
                .map(|value| value.as_ref().map(|s| s.to_ascii_lowercase())).collect::<Vec<_>>()))
                .map_err(|e| e.to_string())?;
            let hash = format!("{:x}", Sha256::digest(&key));
            let mesh = meshes.entry(key).or_insert_with(|| MeshImport {
                prefix: format!("{prefix}/terrain/grass/{}", &hash[..32]),
                source_form: None,
                scale: scale.map(|v| v as f32),
                offset: [0.0; 3],
                static_collision: false,
                tree: false,
                geometry: MeshGeometry::Single(MeshPart {
                    package: package.to_string(),
                    component_transform: [
                        [1.0, 0.0, 0.0, 0.0],
                        [0.0, 1.0, 0.0, 0.0],
                        [0.0, 0.0, 1.0, 0.0],
                    ],
                    material_overrides: overrides,
                }),
            });
            bindings.push(GrassMeshBinding { grass_type: grass_type.clone(), variety_index, model: format!("{}.nif", mesh.prefix), mesh_scale: mesh.scale });
        }
    }
    Ok(GrassMeshPlan { meshes: meshes.into_values().collect(), bindings })
}

struct Plane {
    matrix: Affine,
    quads: f64,
    bounds: [f64; 4],
}
impl Plane {
    fn read(component: &Value, frame: Affine) -> Result<Self, String> {
        let local: Affine = serde_json::from_value(component["local_to_unreal"].clone())
            .map_err(|e| e.to_string())?;
        let matrix = compose(frame, local);
        let quads = component["size_quads"]
            .as_u64()
            .filter(|&v| v > 0 && v <= 2048)
            .ok_or("Invalid catalog landscape dimensions")? as f64;
        if matrix.iter().flatten().any(|v| !v.is_finite())
            || matrix[0][2] != 0.0
            || matrix[1][2] != 0.0
            || (matrix[0][0] * matrix[1][1] - matrix[0][1] * matrix[1][0]).abs() < 1e-12
        {
            return Err("Invalid catalog landscape transform".into());
        }
        let mut bounds = [
            f64::INFINITY,
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::NEG_INFINITY,
        ];
        for x in [0.0, quads] {
            for y in [0.0, quads] {
                for r in 0..2 {
                    let v = matrix[r][0] * x + matrix[r][1] * y + matrix[r][3];
                    bounds[r] = bounds[r].min(v);
                    bounds[r + 2] = bounds[r + 2].max(v);
                }
            }
        }
        Ok(Self {
            matrix,
            quads,
            bounds,
        })
    }
    fn contains(&self, x: f64, y: f64) -> bool {
        let m = self.matrix;
        let (x, y) = (x - m[0][3], y - m[1][3]);
        let d = m[0][0] * m[1][1] - m[0][1] * m[1][0];
        let local = [
            (x * m[1][1] - y * m[0][1]) / d,
            (y * m[0][0] - x * m[1][0]) / d,
        ];
        local.iter().all(|&v| v >= -1e-6 && v <= self.quads + 1e-6)
    }
}

pub fn plan(
    plugins: &[Plugin],
    catalog: &Value,
    frame: Affine,
    cancel: &AtomicBool,
) -> Result<Plan, String> {
    if plugins.is_empty() || frame.iter().flatten().any(|v| !v.is_finite()) {
        return Err("Terrain planning requires source plugins and a finite frame".into());
    }
    if catalog["schema"] != "bethesda-unreal-export-v1"
        || catalog["operation"] != "landscape-catalog"
        || catalog["payload"]["recursive"] != true
        || catalog["payload"]["canonical_world_root"] != "/Game/Maps"
    {
        return Err("Terrain planning requires a complete /Game/Maps landscape catalog".into());
    }
    let key = |plugin: &Plugin, id| source_form(plugin, id).map(|v| v.to_ascii_lowercase());
    let mut worlds = BTreeMap::new();
    let mut cells = BTreeMap::new();
    let mut lands = BTreeMap::new();
    for plugin in plugins {
        for signature in [b"WRLD", b"CELL", b"LAND"] {
            for &id in plugin.form_ids(signature) {
                if cancel.load(Ordering::Relaxed) {
                    return Err("cancelled".into());
                }
                let record = plugin.read(id).ok_or("Cannot read terrain source record")?;
                let identity = key(plugin, id)?;
                if signature == b"WRLD" {
                    if record.flags & 0x20 != 0 {
                        worlds.remove(&identity);
                        continue;
                    }
                    let edid = record
                        .first(b"EDID")
                        .ok_or("Terrain world lacks EditorID")?;
                    let name = std::str::from_utf8(edid.strip_suffix(&[0]).unwrap_or(edid))
                        .map_err(|e| e.to_string())?;
                    worlds.insert(identity, name.to_string());
                } else if signature == b"CELL" {
                    cells.remove(&identity);
                    if record.flags & 0x20 != 0 {
                        continue;
                    }
                    if let Some(grid) = record.first(b"XCLC") {
                        if grid.len() < 8 {
                            return Err("Invalid legacy terrain cell grid".into());
                        }
                        cells.insert(
                            identity,
                            [
                                i32::from_le_bytes(grid[..4].try_into().unwrap()),
                                i32::from_le_bytes(grid[4..8].try_into().unwrap()),
                            ],
                        );
                    }
                } else {
                    if record.flags & 0x20 != 0 {
                        lands.remove(&identity);
                        continue;
                    }
                    let group = plugin.group_path(id);
                    let owner = group
                        .iter()
                        .rev()
                        .find(|g| g.kind == 1)
                        .ok_or("Source LAND lacks world ownership")?;
                    let cell = group
                        .iter()
                        .rev()
                        .find(|g| g.kind == 6)
                        .ok_or("Source LAND lacks cell ownership")?;
                    lands.insert(
                        identity,
                        (
                            key(plugin, u32::from_le_bytes(owner.label))?,
                            key(plugin, u32::from_le_bytes(cell.label))?,
                        ),
                    );
                }
            }
        }
    }
    let packages = catalog["payload"]["packages"]
        .as_array()
        .ok_or("Terrain catalog lacks packages")?;
    let recipes = catalog["payload"]["material_recipes"]
        .as_array()
        .ok_or("Terrain catalog lacks material variants")?;
    let mut materials = BTreeMap::<&str, Vec<&Value>>::new();
    for recipe in recipes {
        materials
            .entry(
                recipe["material"]
                    .as_str()
                    .ok_or("Terrain recipe lacks source identity")?,
            )
            .or_default()
            .push(recipe);
    }
    let mut maps = BTreeMap::<String, Vec<&Value>>::new();
    let mut issues = Vec::new();
    let mut issue = |source: String, kind: &str, detail: String| {
        issues.push(CoverageIssue {
            source,
            kind: kind.into(),
            detail,
            placed_references: 0,
        })
    };
    for package in packages {
        if package["status"] != "indexed" {
            issue(
                package["package"].to_string(),
                "terrain_catalog_error",
                "Source package could not be completely indexed".into(),
            );
        }
        if package["components"]
            .as_array()
            .is_some_and(|v| !v.is_empty())
        {
            maps.entry(
                package["world_package"]
                    .as_str()
                    .ok_or("Terrain package lacks world identity")?
                    .to_string(),
            )
            .or_default()
            .push(package);
        }
    }
    let mut coverage = TerrainCoverage::default();
    let mut imports = Vec::new();
    for (identity, name) in worlds {
        if cancel.load(Ordering::Relaxed) {
            return Err("cancelled".into());
        }
        let land_cells: BTreeSet<_> = lands
            .values()
            .filter(|(world, _)| world == &identity)
            .map(|(_, cell)| cell.clone())
            .collect();
        let requested: BTreeSet<_> = land_cells
            .iter()
            .filter_map(|cell| cells.get(cell).copied())
            .collect();
        let unlocated: Vec<_> = land_cells
            .into_iter()
            .filter(|cell| !cells.contains_key(cell))
            .collect();
        let expected = format!("/Game/Maps/World/L_{name}");
        let matches: Vec<_> = maps
            .keys()
            .filter(|map| map.eq_ignore_ascii_case(&expected))
            .cloned()
            .collect();
        if matches.len() > 1 {
            return Err(format!("Ambiguous terrain world mapping: {name}"));
        }
        let rows = matches
            .first()
            .and_then(|map| maps.remove(map))
            .unwrap_or_default();
        let packages: Vec<_> = rows
            .iter()
            .map(|p| p["package"].as_str().unwrap().to_string())
            .collect();
        let components: Vec<_> = rows
            .iter()
            .flat_map(|p| p["components"].as_array().unwrap())
            .collect();
        let planes: Vec<_> = components
            .iter()
            .map(|c| Plane::read(c, frame))
            .collect::<Result<_, _>>()?;
        let mut covered = Vec::new();
        let mut uncovered = Vec::new();
        for cell in &requested {
            let origin = cell.map(|v| f64::from(v) * 4096.0);
            let nearby: Vec<_> = planes
                .iter()
                .filter(|p| {
                    p.bounds[0] <= origin[0] + 4096.0
                        && p.bounds[2] >= origin[0]
                        && p.bounds[1] <= origin[1] + 4096.0
                        && p.bounds[3] >= origin[1]
                })
                .collect();
            let contains = |x, y| nearby.iter().any(|p| p.contains(x, y));
            let complete = !nearby.is_empty()
                && (0..=128).all(|y| {
                    (0..=128).all(|x| {
                        contains(
                            origin[0] + f64::from(x) * 32.0,
                            origin[1] + f64::from(y) * 32.0,
                        )
                    })
                });
            if complete {
                covered.push(*cell)
            } else {
                uncovered.push(*cell)
            }
        }
        let material_ids: BTreeSet<_> = components
            .iter()
            .flat_map(|c| c["material_instances"].as_array().into_iter().flatten())
            .filter_map(|m| m["ObjectPath"].as_str())
            .collect();
        let unverified = material_ids
            .iter()
            .filter(|&&id| {
                materials.get(id).is_none_or(|variants| {
                    variants.iter().any(|r| {
                        materials_native::unreal_terrain_textures::landscape_shader_features(
                            r["shader_hash"].as_str().unwrap_or_default(),
                        )
                        .is_none()
                    })
                })
            })
            .count();
        let grasses: BTreeSet<_> = components
            .iter()
            .flat_map(|c| c["grass_types"].as_array().into_iter().flatten())
            .filter_map(Value::as_str)
            .map(String::from)
            .collect();
        if !uncovered.is_empty() {
            issue(
                identity.clone(),
                "terrain_coverage",
                format!(
                    "{} of {} LAND cells lack complete remastered heightfield coverage",
                    uncovered.len(),
                    requested.len()
                ),
            );
        }
        if !unlocated.is_empty() {
            issue(
                identity.clone(),
                "terrain_cell_grid",
                format!(
                    "{} source LAND parent cells lack a winning exterior grid",
                    unlocated.len()
                ),
            );
        }
        if requested.is_empty() && !planes.is_empty() {
            issue(
                identity.clone(),
                "terrain_without_land",
                "Remastered landscape requires native CELL/LAND synthesis in this world".into(),
            );
        }
        if unverified > 0 {
            issue(
                identity.clone(),
                "terrain_materials",
                format!(
                    "{unverified} landscape material instances have unverified cooked shader variants"
                ),
            );
        }
        if !grasses.is_empty() {
            issue(
                identity.clone(),
                "terrain_grass",
                format!(
                    "{} cooked grass types require verified mesh/material rendering and source-specific placement coverage",
                    grasses.len()
                ),
            );
        }
        if !covered.is_empty() {
            imports.push(TerrainImport {
                worldspace: name.clone(),
                packages: packages.clone(),
                cells: covered.clone(),
                unreal_to_target: frame,
                grass: None,
            });
        }
        coverage.worlds.push(WorldCoverage {
            source_form: identity,
            editor_id: name,
            source_cells: requested.len(),
            catalog_covered_cells: covered.len(),
            uncovered_cells: uncovered,
            unlocated_land_cells: unlocated,
            source_packages: packages,
            material_instances: material_ids.len(),
            unverified_materials: unverified,
            grass_types: grasses.into_iter().collect(),
        });
    }
    for map in maps.into_keys() {
        issue(map.clone(),"unbound_landscape","Landscape map has no matching legacy WRLD; interiors need separate geometry conversion".into());
        coverage.unbound_maps.push(map);
    }
    Ok(Plan {
        imports,
        coverage,
        issues,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use conv_core::plugin::{Rec, Sub};
    fn record(sig: &[u8; 4], id: u32, subs: Vec<(&[u8; 4], Vec<u8>)>) -> Rec {
        Rec {
            sig: *sig,
            form_id: id,
            flags: 0,
            version_control: 0,
            form_version: 131,
            version2: 0,
            subs: subs
                .into_iter()
                .map(|(sig, data)| Sub { sig: *sig, data })
                .collect(),
        }
    }
    fn grouped_source() -> Plugin {
        fn group(label: [u8; 4], kind: i32, body: Vec<u8>) -> Vec<u8> {
            [
                b"GRUP".to_vec(),
                ((body.len() + 24) as u32).to_le_bytes().to_vec(),
                label.to_vec(),
                kind.to_le_bytes().to_vec(),
                vec![0; 8],
                body,
            ]
            .concat()
        }
        let bytes = |rec: Rec| {
            let plugin = Plugin::from_records("Source.esm", &[], &[rec]).unwrap();
            let bytes = plugin.bytes();
            let end = 24 + u32::from_le_bytes(bytes[4..8].try_into().unwrap()) as usize;
            bytes[end + 24..].to_vec()
        };
        let wrld = bytes(record(b"WRLD", 0x800, vec![(b"EDID", b"W\0".to_vec())]));
        let cell = bytes(record(
            b"CELL",
            0x801,
            vec![(
                b"XCLC",
                [(-1i32).to_le_bytes(), 0i32.to_le_bytes()].concat(),
            )],
        ));
        let land = group(
            0x801u32.to_le_bytes(),
            6,
            group(
                0x801u32.to_le_bytes(),
                9,
                bytes(record(b"LAND", 0x802, vec![])),
            ),
        );
        let body = group(
            *b"WRLD",
            0,
            [
                wrld,
                group(0x800u32.to_le_bytes(), 1, [cell, land].concat()),
            ]
            .concat(),
        );
        let header = Plugin::from_records("Source.esm", &[], &[]).unwrap();
        Plugin::from_bytes("Source.esm", [header.bytes(), body.as_slice()].concat()).unwrap()
    }
    #[test]
    fn plans_covered_cells_but_keeps_unknown_material_and_grass_gaps_blocking() {
        let catalog = serde_json::json!({"schema":"bethesda-unreal-export-v1","operation":"landscape-catalog","payload":{
            "recursive":true,"canonical_world_root":"/Game/Maps","material_recipes":[{"material":"/Game/Mat.0","shader_hash":"unknown"}],
            "packages":[{"package":"/Game/Maps/World/L_W","world_package":"/Game/Maps/World/L_W","status":"indexed","components":[{
                "size_quads":4,"local_to_unreal":[[1024,0,0,-4096],[0,1024,0,0],[0,0,1,0]],
                "material_instances":[{"ObjectPath":"/Game/Mat.0"}],"grass_types":["/Game/Grass.Grass"]}]}]}});
        let frame = [
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
        ];
        let source = grouped_source();
        let result = plan(
            std::slice::from_ref(&source),
            &catalog,
            frame,
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(result.imports[0].cells, vec![[-1, 0]]);
        assert_eq!(result.coverage.worlds[0].catalog_covered_cells, 1);
        assert_eq!(
            result
                .issues
                .iter()
                .map(|i| i.kind.as_str())
                .collect::<Vec<_>>(),
            vec!["terrain_materials", "terrain_grass"]
        );
        let override_plugin = Plugin::from_records(
            "Override.esp",
            &["Source.esm"],
            &[record(b"CELL", 0x801, vec![(b"XCLC", [0; 8].to_vec())])],
        )
        .unwrap();
        let result = plan(
            &[source, override_plugin],
            &catalog,
            frame,
            &AtomicBool::new(false),
        )
        .unwrap();
        assert!(result.imports.is_empty());
        assert_eq!(result.coverage.worlds[0].uncovered_cells, vec![[0, 0]]);
        assert!(result.issues.iter().any(|i| i.kind == "terrain_coverage"));
        let no_grid = Plugin::from_records(
            "Override.esp",
            &["Source.esm"],
            &[record(b"CELL", 0x801, vec![])],
        )
        .unwrap();
        let result = plan(
            &[grouped_source(), no_grid],
            &catalog,
            frame,
            &AtomicBool::new(false),
        )
        .unwrap();
        assert!(result.imports.is_empty());
        assert_eq!(
            result.coverage.worlds[0].unlocated_land_cells,
            vec!["000801:source.esm"]
        );
        assert!(result.issues.iter().any(|i| i.kind == "terrain_cell_grid"));
        assert!(plan(&[], &catalog, frame, &AtomicBool::new(false)).is_err());
    }
    #[test]
    fn catalog_plane_respects_reflection_translation_and_shared_edges() {
        let component = serde_json::json!({"size_quads":4,"local_to_unreal":[[1024,0,0,-4096],[0,1024,0,0],[0,0,1,0]]});
        let plane = Plane::read(
            &component,
            [
                [1.0, 0.0, 0.0, 0.0],
                [0.0, -1.0, 0.0, 0.0],
                [0.0, 0.0, 1.0, 0.0],
            ],
        )
        .unwrap();
        assert!(plane.contains(-4096.0, -4096.0));
        assert!(plane.contains(0.0, 0.0));
        assert!(!plane.contains(1.0, 0.0));
        assert!(!plane.contains(-2048.0, 1.0));
    }
    #[test]
    fn grass_mesh_dependencies_are_shared_and_keep_local_origins() {
        let variety = serde_json::json!({"GrassMesh":{"ObjectPath":"/Game/Grass/Mesh.2"}});
        let catalog = serde_json::json!({"payload":{"grass_types":{
            "grass":{"Type":"LandscapeGrassType","Properties":{"GrassVarieties":[variety,variety,{"GrassMesh":null}]}},
            "empty":{"Type":"LandscapeGrassType"}
        }}});
        let plan = grass_meshes(&catalog, "B21_ImperialCity", [0.7, -0.7, 0.7]).unwrap();
        assert_eq!(plan.meshes.len(), 1);
        assert_eq!(plan.meshes[0].parts()[0].package, "/Game/Grass/Mesh");
        assert_eq!(plan.meshes[0].offset, [0.0; 3]);
        assert!(!plan.meshes[0].static_collision);
        assert_eq!(plan.bindings.len(), 2);
        assert_eq!(plan.bindings[0].variety_index, 0);
        assert_eq!(plan.bindings[1].variety_index, 1);
        assert_eq!(plan.bindings[0].model, plan.bindings[1].model);
        assert_eq!(
            plan,
            grass_meshes(&catalog, "B21_ImperialCity", [0.7, -0.7, 0.7]).unwrap()
        );
        let mut invalid = catalog;
        invalid["payload"]["grass_types"]["empty"]["Type"] = serde_json::json!("Unknown");
        assert!(grass_meshes(&invalid, "B21_ImperialCity", [0.7, -0.7, 0.7]).is_err());
        invalid["payload"]["grass_types"]["empty"] =
            serde_json::json!({"Type":"LandscapeGrassType","Properties":{"GrassVarieties":null}});
        assert!(grass_meshes(&invalid, "B21_ImperialCity", [0.7, -0.7, 0.7]).is_err());
    }

    #[test]
    fn disabled_grass_does_not_require_assets_or_renumber_active_varieties() {
        let mut catalog = serde_json::json!({"payload":{"grass_types":{
            "grass":{"Type":"LandscapeGrassType","Properties":{"GrassVarieties":[
                {"GrassMesh":{"ObjectPath":"/Game/DisabledDensity.0"},"GrassDensity":{"bCooked":true,"Value":0}},
                {"GrassMesh":{"ObjectPath":"/Game/DisabledCull.0"},"EndCullDistance":{"bCooked":true,"Default":0}},
                {"GrassMesh":{"ObjectPath":"/Game/Active.0"}}
            ]}}
        }}});
        let plan = grass_meshes(&catalog, "B21_ImperialCity", [0.7, -0.7, 0.7]).unwrap();
        assert_eq!(plan.meshes.len(), 1);
        assert_eq!(plan.meshes[0].parts()[0].package, "/Game/Active");
        assert_eq!(plan.bindings.len(), 1);
        assert_eq!(plan.bindings[0].variety_index, 2);
        catalog["payload"]["grass_types"]["grass"]["Properties"]["GrassVarieties"][0]["GrassDensity"]["bCooked"] = serde_json::json!(false);
        assert!(grass_meshes(&catalog, "B21_ImperialCity", [0.7, -0.7, 0.7]).unwrap_err().contains("cooked"));
    }

    #[test]
    fn grass_variants_preserve_override_slots_and_variety_bindings() {
        let mut catalog = serde_json::json!({"payload":{"grass_types":{
            "grass":{"Type":"LandscapeGrassType","Properties":{"GrassVarieties":[
                {"GrassMesh":{"ObjectPath":"/Game/Grass/Mesh.2"},"OverrideMaterials":[null,{"ObjectPath":"/Game/Grass/Red.0"}]},
                {"GrassMesh":{"ObjectPath":"/Game/Grass/MESH.1"},"OverrideMaterials":[null,"/Game/Grass/RED.RED"]},
                {"GrassMesh":{"ObjectPath":"/Game/Grass/Mesh.2"},"OverrideMaterials":["/Game/Grass/Red.0",null]},
                {"GrassMesh":{"ObjectPath":"/Game/Grass/Mesh.2"}},
                {"GrassMesh":null},
                {"GrassMesh":{"ObjectPath":"/Game/Grass/Mesh.2"},"OverrideMaterials":[null,"/Game/Grass/Blue.0"]}
            ]}}
        }}});
        let plan = grass_meshes(&catalog, "B21_ImperialCity", [0.7, -0.7, 0.7]).unwrap();
        assert_eq!(plan.meshes.len(), 4);
        assert_eq!(plan.bindings.len(), 5);
        assert_eq!(plan.bindings[0].model, plan.bindings[1].model);
        assert_ne!(plan.bindings[0].model, plan.bindings[2].model);
        assert_eq!(plan.bindings[4].variety_index, 5);
        assert!(plan.bindings.iter().all(|binding| binding.grass_type == "grass"));
        let mesh = plan.meshes.iter().find(|mesh| format!("{}.nif", mesh.prefix) == plan.bindings[0].model).unwrap();
        assert_eq!(mesh.parts()[0].material_overrides, [None, Some("/Game/Grass/Red".into())]);
        for invalid in [serde_json::json!(null), serde_json::json!([{}]), serde_json::json!(["/Game/../Bad"])] {
            catalog["payload"]["grass_types"]["grass"]["Properties"]["GrassVarieties"][0]["OverrideMaterials"] = invalid;
            assert!(grass_meshes(&catalog, "B21_ImperialCity", [0.7, -0.7, 0.7]).is_err());
        }
    }
}

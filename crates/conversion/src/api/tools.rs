use super::{ApiError, ApiResult};
use item_icons::render::Triangle;
use std::path::Path;

pub struct FaceHeadRepair {
    pub head_materials_repointed: u32,
    pub base_head_textures_reencoded: u32,
    pub warnings: Vec<String>,
}

pub fn repair_face_head_files(data_root: &Path, source_root: &Path) -> ApiResult<FaceHeadRepair> {
    let mut warnings = Vec::new();
    let (head_materials_repointed, base_head_textures_reencoded) =
        crate::phase::final_plugin::face_texture_sets::repair_head_files(
            data_root,
            source_root,
            &mut warnings,
        )
        .map_err(|e| ApiError::value(e.to_string()))?;
    Ok(FaceHeadRepair {
        head_materials_repointed,
        base_head_textures_reencoded,
        warnings,
    })
}

pub fn item_icon_flags(alpha: &[u8]) -> ApiResult<Vec<String>> {
    if alpha.len() != 128 * 128 {
        return Err(ApiError::value("Expected 128x128 alpha bytes"));
    }
    Ok(item_icons::icon_flags(alpha)
        .into_iter()
        .map(String::from)
        .collect())
}

/// Visible triangles of an item NIF plus the `(block, reason)` rows it skipped.
pub fn item_icon_geometry(
    nif: &nif_core_native::model::NifFile,
    data: &item_icons::assets::GameData,
) -> ApiResult<(Vec<Triangle>, Vec<(String, String)>)> {
    let assets = item_icons::assets::Assets::new(data).map_err(|error| ApiError::Value(error.to_string()))?;
    item_icons::geometry::visible_triangles(nif, &assets).map_err(|error| ApiError::Value(error.to_string()))
}

pub struct AlphaCutMesh<'a> {
    pub points: &'a [[f64; 3]],
    pub uvs: &'a [[f64; 2]],
    pub faces: &'a [[usize; 3]],
    pub vertex_alpha: &'a [f64],
}

/// Alpha-tested triangles of a textured mesh; rejects mismatched sizes and
/// out-of-range face indices before touching the kernel.
pub fn item_icon_alpha_cut(
    mesh: &AlphaCutMesh<'_>,
    texture: item_icons::assets::Alpha,
    threshold: f64,
    pixel: f64,
) -> ApiResult<Vec<Triangle>> {
    if texture.width * texture.height != texture.values.len()
        || texture.width == 0
        || texture.height == 0
        || mesh.points.len() != mesh.uvs.len()
        || mesh.points.len() != mesh.vertex_alpha.len()
        || mesh.faces.iter().flatten().any(|&i| i >= mesh.points.len())
    {
        return Err(ApiError::value("Invalid alpha-cut dimensions or indices"));
    }
    Ok(item_icons::geometry::alpha_tested_triangles(
        mesh.points,
        mesh.uvs,
        mesh.faces,
        &texture,
        mesh.vertex_alpha,
        threshold,
        pixel,
    ))
}

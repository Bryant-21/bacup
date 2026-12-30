//! Bodies of NPCs that do not wear their RACE's skin: the record keys, the models and the projected records.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use conv_core::error::ConversionError;
use conv_legacy_model::ids::FormKey;
use conv_legacy_model::sym::StringInterner;
use nif_core_native::creature_closure::{CreatureClosureError, CreatureClosureReceipt, CreatureClosureRequest, CreatureNifInput, CreatureNifRole, stage_creature_nif_closure_with_dependency_models};
use nif_core_native::material_swaps::{converted_shape, shader_of, source_shape};
use nif_core_native::model::{NifFile, NifValue};
use nif_core_native::skin::creature_parts::CreatureBodyPartSegment;

use super::creature_catalog::{CreatureAlternateTexture, CreatureCorpusPlan, CreatureNpcSkinPart, CreatureNpcSkinPlan};
use super::creature_live::{asset_path, data_relative_mesh_path, path_key};
use crate::run::{SkyrimCreatureAncillaryRecordKind, SkyrimCreatureAncillaryReservationRequest};
use crate::source_rig::{CreatureBodyNifRecordPart, CreatureNpcSkin, TargetFormKey};

/// The reservation event of the skin (`form` its ARMO) or of one of its addons.
fn reservation_event(plan: &CreatureNpcSkinPlan, form: FormKey, interner: &StringInterner) -> String {
    let sex = if plan.female { "npc_skin_female" } else { "npc_skin" };
    format!("{sex}:{}:{}", plan.skin.format(interner), form.format(interner)).to_ascii_lowercase()
}

pub(super) fn reservation_requests(catalog: &CreatureCorpusPlan, interner: &StringInterner) -> Vec<SkyrimCreatureAncillaryReservationRequest> {
    let request = |plan: &CreatureNpcSkinPlan, form: FormKey, kind| SkyrimCreatureAncillaryReservationRequest {
        source_race: plan.source_race,
        event: reservation_event(plan, form, interner),
        ordinal: form.local,
        kind,
    };
    catalog
        .npc_skins
        .iter()
        .flat_map(|plan| {
            std::iter::once(request(plan, plan.skin, SkyrimCreatureAncillaryRecordKind::ArmorVariant))
                .chain(plan.parts.iter().map(move |part| request(plan, part.armor_addon, SkyrimCreatureAncillaryRecordKind::ArmorAddonVariant)))
        })
        .collect()
}

/// Where the family's closure reads the part's model: its NIF, or the copy of it that carries the addon's alternate textures.
fn source_model(part: &CreatureNpcSkinPart) -> String {
    let path = data_relative_mesh_path(&part.body_nif);
    if part.alternate_textures.is_empty() {
        return path;
    }
    let stem = path.rsplit_once('.').map_or(path.as_str(), |(stem, _)| stem);
    format!("{stem}_{:06x}.nif", part.armor_addon.local)
}

fn write_retextured_model(part: &CreatureNpcSkinPart, source_data_root: &Path, retextured_root: &Path) -> Result<(), ConversionError> {
    let source = asset_path(source_data_root, &part.body_nif);
    let bytes = source_vfs::read(&source).map_err(|error| ConversionError::context(format!("read {}: {error}", source.display()), error))?;
    let mut nif = NifFile::from_bytes(&bytes, Some(source)).map_err(ConversionError::external)?;
    apply_alternate_textures(&mut nif, &part.alternate_textures);
    let output = retextured_root.join(source_model(part));
    if let Some(parent) = output.parent() {
        std::fs::create_dir_all(parent).map_err(ConversionError::external)?;
    }
    nif.save(Some(output)).map_err(ConversionError::external)
}

/// Gives each named shape a shader and texture set of its own holding the alternate textures.
fn apply_alternate_textures(nif: &mut NifFile, alternates: &[CreatureAlternateTexture]) {
    for alternate in alternates {
        let Some(shape) = source_shape(nif, alternate.shape_index).and_then(|(name, rank)| converted_shape(nif, &name, rank)) else { continue };
        let Some(shader) = shader_of(&nif.blocks[shape]) else { continue };
        let Some(set) = nif.blocks[shader].get_field("Texture Set").map(NifValue::as_i64).and_then(|id| usize::try_from(id).ok()).filter(|id| *id < nif.blocks.len()) else { continue };
        let Some(NifValue::Array(mut textures)) = nif.blocks[set].get_field("Textures").cloned() else { continue };
        for (slot, path) in &alternate.textures {
            if let Some(texture) = textures.get_mut(*slot) {
                *texture = NifValue::String(format!("textures\\{path}"));
            }
        }
        let mut copy = |id: usize| {
            let mut block = nif.blocks[id].clone();
            block.block_id = nif.add_block(block.type_name.clone(), None);
            let id = block.block_id;
            nif.blocks[id] = block;
            id
        };
        let (own_set, own_shader) = (copy(set), copy(shader));
        nif.blocks[own_set].set_field("Textures", NifValue::Array(textures));
        nif.blocks[own_shader].set_field("Texture Set", NifValue::Ref(own_set as i32));
        nif.blocks[shape].set_field("Shader Property", NifValue::Ref(own_shader as i32));
    }
}

const SKIN_BODY_VARIANT: &str = "npc_skin_";

/// Whether the closure body belongs to an NPC's own skin, which the RACE's asset inventory does not list.
pub(super) fn is_skin_body(body_variant: Option<&str>) -> bool {
    body_variant.is_some_and(|variant| variant.starts_with(SKIN_BODY_VARIANT))
}

/// Models left out of a family's closure and why.
pub(super) type RefusedModels = BTreeMap<String, String>;

/// Stages the family's closure with the bodies of its NPCs' own skins. A body the closure refuses is left out, so its
/// NPCs keep the RACE's.
pub(super) fn stage_closure(
    mut request: CreatureClosureRequest,
    body_parts: &[CreatureBodyPartSegment],
    dependency_targets: &BTreeMap<String, String>,
    skins: &[&CreatureNpcSkinPlan],
    retextured_root: PathBuf,
) -> Result<(CreatureClosureReceipt, RefusedModels), CreatureClosureError> {
    let mut refused = RefusedModels::new();
    let mut bodies = BTreeMap::new();
    for part in skins.iter().flat_map(|skin| &skin.parts) {
        let model = source_model(part);
        if bodies.contains_key(&path_key(&model)) {
            continue;
        }
        if !part.alternate_textures.is_empty()
            && let Err(error) = write_retextured_model(part, &request.source_data_root, &retextured_root)
        {
            refused.insert(path_key(&model), error.to_string());
            continue;
        }
        bodies.insert(path_key(&model), model);
    }
    for input in request.inputs.iter().filter(|input| input.role == CreatureNifRole::Body) {
        bodies.remove(&path_key(&input.source_data_relative_path));
    }
    let family_inputs = request.inputs.clone();
    let source_owner = family_inputs.first().map(|input| input.source_owner.clone()).unwrap_or_default();
    request.mod_data_roots.insert(0, retextured_root);
    loop {
        request.inputs = family_inputs.clone();
        request.inputs.extend(bodies.values().enumerate().map(|(index, model)| CreatureNifInput {
            role: CreatureNifRole::Body,
            source_data_relative_path: model.clone(),
            source_owner: source_owner.clone(),
            body_variant: Some(format!("{SKIN_BODY_VARIANT}{index:04}")),
        }));
        let error = match stage_creature_nif_closure_with_dependency_models(&request, body_parts, dependency_targets) {
            Err(error) if !bodies.is_empty() => error,
            staged => return staged.map(|receipt| (receipt, refused)),
        };
        let culprit = error.source_data_relative_path.as_deref().map(path_key).filter(|path| bodies.contains_key(path));
        let left_out = match culprit {
            Some(path) => bodies.remove_entry(&path).into_iter().collect(),
            None => std::mem::take(&mut bodies),
        };
        refused.extend(left_out.into_keys().map(|path| (path, error.to_string())));
    }
}

pub(super) fn refusal(plan: &CreatureNpcSkinPlan, refused: &RefusedModels, interner: &StringInterner) -> String {
    let models = plan.parts.iter().map(source_model).filter_map(|model| Some(format!("{model}: {}", refused.get(&path_key(&model))?))).collect::<Vec<_>>();
    format!("skin {} of {} NPCs falls back to the RACE's body: {}", plan.skin.format(interner), plan.npcs.len(), models.join("; "))
}

/// The skin's records; `None` when one of its models is missing from the family's closure.
pub(super) fn project(
    plan: &CreatureNpcSkinPlan,
    editor_stem: &str,
    npc_targets: &HashMap<FormKey, TargetFormKey>,
    body_runtime_paths: &BTreeMap<String, String>,
    target: impl Fn(&str, FormKey, SkyrimCreatureAncillaryRecordKind) -> Result<TargetFormKey, ConversionError>,
    interner: &StringInterner,
) -> Result<Option<CreatureNpcSkin>, ConversionError> {
    let Some(body_nifs) = plan.parts.iter().map(|part| body_runtime_paths.get(&path_key(&source_model(part))).cloned()).collect::<Option<Vec<_>>>() else {
        return Ok(None);
    };
    let reserved = |form, kind| target(&reservation_event(plan, form, interner), form, kind);
    let editor_id = format!("{editor_stem}Skin_{:06X}{}", plan.skin.local, if plan.female { "F" } else { "" });
    Ok(Some(CreatureNpcSkin {
        form_key: reserved(plan.skin, SkyrimCreatureAncillaryRecordKind::ArmorVariant)?,
        body_nif_parts: plan
            .parts
            .iter()
            .zip(body_nifs)
            .map(|(part, body_nif)| {
                Ok(CreatureBodyNifRecordPart {
                    body_nif,
                    armor_addon_form_key: reserved(part.armor_addon, SkyrimCreatureAncillaryRecordKind::ArmorAddonVariant)?,
                    armor_addon_editor_id: format!("{editor_id}AA_{:06X}", part.armor_addon.local),
                })
            })
            .collect::<Result<_, ConversionError>>()?,
        npcs: plan.npcs.iter().filter_map(|npc| npc_targets.get(npc).cloned()).collect(),
        editor_id,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alternate_textures_reach_only_the_shape_they_name() {
        let mut nif = NifFile::new("skyrimse");
        let fields = |rows: &[(&str, NifValue)]| Some(rows.iter().map(|(name, value)| (name.to_string(), value.clone())).collect());
        let textures = ["body.dds", "body_n.dds", "body_sk.dds"].map(|path| NifValue::String(path.into())).to_vec();
        let set = nif.add_block("BSShaderTextureSet", fields(&[("Textures", NifValue::Array(textures))]));
        let shader = nif.add_block("BSLightingShaderProperty", fields(&[("Texture Set", NifValue::Ref(set as i32))]));
        let shapes = ["Horse:0", "Horse:1"].map(|name| nif.add_block("BSTriShape", fields(&[("Name", NifValue::String(name.into())), ("Shader Property", NifValue::Ref(shader as i32))])));

        apply_alternate_textures(&mut nif, &[CreatureAlternateTexture { shape_index: 1, textures: vec![(0, "black.dds".into())] }]);

        let textures_of = |shape: usize| {
            let set = nif.blocks[shader_of(&nif.blocks[shape]).unwrap()].get_field("Texture Set").unwrap().as_i64() as usize;
            let Some(NifValue::Array(textures)) = nif.blocks[set].get_field("Textures") else { panic!() };
            textures.iter().map(|texture| match texture { NifValue::String(path) => path.clone(), _ => panic!() }).collect::<Vec<_>>()
        };
        assert_eq!(textures_of(shapes[0]), ["body.dds", "body_n.dds", "body_sk.dds"]);
        assert_eq!(textures_of(shapes[1]), ["textures\\black.dds", "body_n.dds", "body_sk.dds"]);
    }
}

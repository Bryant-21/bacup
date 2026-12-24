//! The models of the source's melee weapons and the files those weapons name. The NIF stage seats the models on the
//! hand, and the asset waves convert the files even where FO4 ships one at the same path.

use std::collections::{BTreeSet, HashMap, HashSet};

use serde_json::Value;

use super::weapon_report::MetadataRow;
use super::{form_key_identity, normalize_asset_source_path};
use crate::model::models::AssetRef;

/// Lowercase asset type and rooted source path.
pub type AssetKey = (String, String);

const ASSET_ROOTS: [(&str, &str); 3] = [("material", "materials"), ("nif", "meshes"), ("texture", "textures")];
const FORM_ID_MASK: u32 = 0x00FF_FFFF;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MeleeAssets {
    pub models: BTreeSet<AssetKey>,
    /// The models and every mesh, material and texture their weapons name.
    pub assets: BTreeSet<AssetKey>,
}

impl MeleeAssets {
    /// A weapon with a model the source does not have contributes nothing.
    pub fn build(assets: &[AssetRef], metadata_rows: &[MetadataRow]) -> Self {
        let resolved: HashSet<AssetKey> = assets.iter().filter(|a| a.resolved_path.as_deref().is_some_and(|p| !p.is_empty())).map(asset_key).collect();
        let mut melee = Self::default();
        let mut owners = HashSet::new();
        for row in metadata_rows.iter().filter(|row| row_text(row, "weapon_role") == "melee") {
            let models: Vec<AssetKey> =
                ["base_model", "first_person_model"].iter().map(|field| row_text(row, field)).filter(|path| !path.is_empty()).map(|path| melee_asset_key("nif", path)).collect();
            if models.is_empty() || !models.iter().all(|model| resolved.contains(model)) {
                continue;
            }
            melee.models.extend(models);
            owners.extend(masked_identity(row_text(row, "source_form_key")));
        }
        melee.assets = melee.models.clone();
        let mut identities: HashMap<&str, bool> = HashMap::new();
        for asset in assets {
            let Some(provenance) = asset.provenance.as_ref() else { continue };
            let owner = provenance.added_by_record_fk.as_str();
            if *identities.entry(owner).or_insert_with(|| masked_identity(owner).is_some_and(|identity| owners.contains(&identity))) {
                let key = asset_key(asset);
                if ASSET_ROOTS.iter().any(|(kind, _)| *kind == key.0) && !key.1.is_empty() {
                    melee.assets.insert(key);
                }
            }
        }
        melee
    }
}

pub fn melee_asset_key(asset_type: &str, source_path: &str) -> AssetKey {
    let asset_type = asset_type.to_lowercase();
    let mut path = normalize_asset_source_path(source_path).to_lowercase();
    let root = ASSET_ROOTS.iter().find(|(kind, _)| *kind == asset_type).map(|(_, root)| *root);
    if let Some(root) = root
        && !path.is_empty()
        && path.split('/').next() != Some(root)
    {
        path = format!("{root}/{path}");
    }
    (asset_type, path)
}

fn asset_key(asset: &AssetRef) -> AssetKey {
    melee_asset_key(&asset.asset_type, &asset.source_path)
}

fn masked_identity(form_key: &str) -> Option<(String, u32)> {
    form_key_identity(form_key).map(|(plugin, id)| (plugin, id & FORM_ID_MASK))
}

fn row_text<'a>(row: &'a MetadataRow, key: &str) -> &'a str {
    row.get(key).and_then(Value::as_str).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::models::AssetProvenance;
    use serde_json::json;

    fn asset(kind: &str, path: &str, owner: &str, resolved: bool) -> AssetRef {
        AssetRef {
            asset_type: kind.into(),
            source_path: path.into(),
            resolved_path: resolved.then(|| "x".into()),
            provenance: Some(AssetProvenance { added_by_record_fk: owner.into(), added_by_record_sig: "WEAP".into(), ..Default::default() }),
            ..Default::default()
        }
    }

    fn row(form_key: &str, role: &str, world: &str, first_person: &str) -> MetadataRow {
        json!({"source_form_key": form_key, "weapon_role": role, "base_model": world, "first_person_model": first_person}).as_object().unwrap().clone()
    }

    #[test]
    fn melee_weapons_claim_their_models_and_what_their_records_name() {
        let assets = [
            asset("nif", r"Weapons\Hatchet\Hatchet.nif", "00ABCD@FalloutNV.esm", true),
            asset("nif", "meshes/weapons/hatchet_1st.nif", "001111@FalloutNV.esm", true),
            asset("texture", "Weapons/Hatchet_d.dds", "0x0100ABCD@falloutnv.esm", true),
            asset("sound", "sound/fx/wpn/hatchet.wav", "00ABCD@FalloutNV.esm", true),
            asset("nif", "Weapons/Rifle.nif", "002222@FalloutNV.esm", true),
            asset("nif", "Weapons/Missing.nif", "003333@FalloutNV.esm", false),
        ];
        let rows = [
            row("00ABCD@FalloutNV.esm", "melee", "Weapons/Hatchet/Hatchet.nif", "Weapons/Hatchet_1st.nif"),
            row("002222@FalloutNV.esm", "gun", "Weapons/Rifle.nif", ""),
            row("003333@FalloutNV.esm", "melee", "Weapons/Missing.nif", ""),
            row("0001F4@FalloutNV.esm", "melee", "", ""),
        ];
        let melee = MeleeAssets::build(&assets, &rows);
        let paths = |keys: &BTreeSet<AssetKey>| keys.iter().map(|key| key.1.clone()).collect::<Vec<_>>();
        assert_eq!(paths(&melee.models), ["meshes/weapons/hatchet/hatchet.nif", "meshes/weapons/hatchet_1st.nif"]);
        assert_eq!(paths(&melee.assets), ["meshes/weapons/hatchet/hatchet.nif", "meshes/weapons/hatchet_1st.nif", "textures/weapons/hatchet_d.dds"]);
    }
}

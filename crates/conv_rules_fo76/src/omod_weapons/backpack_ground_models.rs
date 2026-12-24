//! Ground and preview models for FO76 backpacks, planned here for the `give_fo76_omod_armor_world_models`
//! rule and the `emit_backpack_ground_models` phase. An FO76 backpack ARMO has no world model: FO76 draws the
//! worn assembly, the skin's layout (connect points `P-BackpackMod`, `P-BP_Flair|1`, `P-BP_Flair|2`) with the
//! skin and flair OMOD models attached to them. FO4 draws the ARMO world model and attaches the instance's
//! OMOD models to it. Flair points move by up to 30 units between layouts, so each (skin, layout) pair gets
//! its own ground model: the skin mesh at the layout's `P-BackpackMod`, the layout's flair points and
//! collision, but no `P-BackpackMod`, so the skin OMOD is not attached a second time.

use std::collections::BTreeMap;

use conv_codecs::Codec;
use conv_codecs::obts::Obts;
use conv_core::plugin::Rec;

use super::backpack_skin_layouts::{addon_index, addons, is_backpack_skin};
use super::omod_data::form_type;

const ARMO_FORM_TYPE: u32 = u32::from_le_bytes(*b"ARMO");
const DELETED: u32 = 0x20;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ground {
    pub path: String,
    pub skin_model: String,
    pub layout_model: String,
    pub material_swap: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkinSwap {
    pub omod: u32,
    pub pairs: Vec<(String, String)>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Plan {
    pub world_models: Vec<(u32, String)>,
    pub grounds: Vec<Ground>,
    pub swaps: Vec<SkinSwap>,
}

struct Skin {
    index: u32,
    model: String,
    material_swap: Option<u32>,
}

pub fn plan(armors: &[Rec], omods: &[Rec], armas: &[Rec]) -> Plan {
    let skins: BTreeMap<u32, Skin> = omods
        .iter()
        .filter(|omod| omod.flags & DELETED == 0 && is_backpack_skin(omod))
        .filter_map(|omod| {
            let data = omod.first(b"DATA")?;
            (form_type(data) == Some(ARMO_FORM_TYPE)).then_some(())?;
            let material_swap = omod.first(b"MODS").and_then(|d| Some(u32::from_le_bytes(d.get(..4)?.try_into().ok()?))).filter(|id| *id != 0);
            Some((omod.form_id, Skin { index: addon_index(data)?, model: mesh_path(omod.first(b"MODL")?)?, material_swap }))
        })
        .collect();
    let arma_models: BTreeMap<u32, String> =
        armas.iter().filter_map(|arma| Some((arma.form_id, mesh_path(arma.first(b"MOD2")?)?))).collect();

    let mut plan = Plan::default();
    let mut grounds: BTreeMap<String, Ground> = BTreeMap::new();
    let mut pairs: BTreeMap<u32, Vec<(String, String)>> = BTreeMap::new();
    for armor in armors.iter().filter(|armor| armor.flags & DELETED == 0) {
        let rows = addons(armor);
        let layout = |index: u32| rows.iter().filter(|(i, _)| *i == index).find_map(|(_, arma)| arma_models.get(arma));
        let ground = |skin: &Skin| {
            let layout = layout(skin.index)?;
            let path = ground_path(&skin.model, layout, skin.material_swap)?;
            Some(Ground { path, skin_model: skin.model.clone(), layout_model: layout.clone(), material_swap: skin.material_swap })
        };
        let Some(default) = default_template_omods(armor).into_iter().find_map(|omod| skins.get(&omod)).and_then(ground) else {
            continue;
        };
        plan.world_models.push((armor.form_id, default.path.clone()));
        for (&omod, skin) in &skins {
            let Some(skin_ground) = ground(skin) else { continue };
            if skin_ground.path != default.path {
                pairs.entry(omod).or_default().push((default.path.clone(), skin_ground.path.clone()));
            }
            grounds.entry(skin_ground.path.clone()).or_insert(skin_ground);
        }
    }
    plan.grounds = grounds.into_values().collect();
    plan.swaps = pairs.into_iter().map(|(omod, pairs)| SkinSwap { omod, pairs }).collect();
    plan
}

fn default_template_omods(armor: &Rec) -> Vec<u32> {
    let templates: Vec<Obts> = armor.subs.iter().filter(|s| s.sig == *b"OBTS").filter_map(|s| Obts::parse(&s.data, ())).collect();
    let template = templates.iter().find(|t| t.default != 0).or(templates.first());
    template.map(|t| t.includes.iter().map(|include| include.omod).collect()).unwrap_or_default()
}

fn mesh_path(data: &[u8]) -> Option<String> {
    let end = data.iter().position(|b| *b == 0).unwrap_or(data.len());
    let path = std::str::from_utf8(&data[..end]).ok()?.trim().replace('/', "\\");
    let path = match path.get(..7) {
        Some(prefix) if prefix.eq_ignore_ascii_case("meshes\\") => path[7..].to_owned(),
        _ => path,
    };
    (!path.is_empty()).then_some(path)
}

fn stem(path: &str) -> Option<&str> {
    let at = path.len().checked_sub(".nif".len()).filter(|&at| path[at..].eq_ignore_ascii_case(".nif"))?;
    Some(&path[..at])
}

/// `dir\Skin.nif` on `..\Layout.nif` -> `dir\Skin_Layout_go.nif`, or `dir\Skin_Layout_<swap object
/// id>_go.nif` with a material swap (the `_go` suffix marks a ground object for the NIF collision synthesis).
fn ground_path(skin_model: &str, layout_model: &str, material_swap: Option<u32>) -> Option<String> {
    let layout = stem(layout_model)?.rsplit('\\').next()?;
    let swap = material_swap.map(|id| format!("_{:06X}", id & 0x00FF_FFFF)).unwrap_or_default();
    Some(format!("{}_{layout}{swap}_go.nif", stem(skin_model)?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::npc_creature::test_plugin::{rec, sub};

    fn obts(includes: &[u32]) -> Vec<u8> {
        let mut data = (includes.len() as u32).to_le_bytes().to_vec();
        data.extend(0u32.to_le_bytes());
        data.extend([0, 0, 0, 0, 0xFF, 0xFF, 1, 0, 0, 0]);
        for omod in includes {
            data.extend(omod.to_le_bytes());
            data.extend([0, 0, 1]);
        }
        data
    }

    fn skin(form_id: u32, index: u32, model: &str) -> Rec {
        let mut data = vec![0u8; 20];
        data[4..8].copy_from_slice(&1u32.to_le_bytes());
        data[10..14].copy_from_slice(b"ARMO");
        data[16..20].copy_from_slice(&0x0047_876Fu32.to_le_bytes());
        data.extend(0u32.to_le_bytes());
        data.extend(0u32.to_le_bytes());
        let mut row = vec![0u8; 24];
        row[8..10].copy_from_slice(&7u16.to_le_bytes());
        row[12..16].copy_from_slice(&index.to_le_bytes());
        data.extend(row);
        rec(b"OMOD", form_id, vec![sub(b"MODL", format!("{model}\0").into_bytes()), sub(b"DATA", data)])
    }

    fn armo(form_id: u32, addons: &[(u16, u32)], default_skin: u32) -> Rec {
        let mut subs = vec![sub(b"EDID", *b"Armor_Backpack_Standard\0")];
        for (index, arma) in addons {
            subs.push(sub(b"INDX", index.to_le_bytes()));
            subs.push(sub(b"MODL", arma.to_le_bytes()));
        }
        subs.push(sub(b"OBTS", obts(&[default_skin])));
        rec(b"ARMO", form_id, subs)
    }

    fn arma(form_id: u32, model: &str) -> Rec {
        rec(b"ARMA", form_id, vec![sub(b"MOD2", format!("{model}\0").into_bytes())])
    }

    #[test]
    fn each_skin_gets_its_layouts_ground_model_and_swaps_the_default() {
        let armors = [armo(0x800, &[(1, 0x810), (14, 0x811)], 0x820), armo(0x801, &[(1, 0x810)], 0x821)];
        let omods = [
            skin(0x820, 1, "atx/BackPacks/Backpack_01/Backpack_01.nif"),
            skin(0x821, 14, r"ATX\BackPacks\Backpack_RazorBackPack\ATX_RazorBackPack.nif"),
        ];
        let armas = [
            arma(0x810, r"atx\BackPacks\_Attachment_Layouts\BP_Attachment_Layout01.nif"),
            arma(0x811, r"ATX\BackPacks\Backpack_RazorBackPack\BP_Attachment_Layout14_RazorBackPack.nif"),
        ];
        let plan = plan(&armors, &omods, &armas);

        let canvas = r"atx\BackPacks\Backpack_01\Backpack_01_BP_Attachment_Layout01_go.nif";
        let razorback = r"ATX\BackPacks\Backpack_RazorBackPack\ATX_RazorBackPack_BP_Attachment_Layout14_RazorBackPack_go.nif";
        assert_eq!(plan.world_models, vec![(0x800, canvas.to_owned())]);
        assert_eq!(plan.grounds.iter().map(|g| g.path.as_str()).collect::<Vec<_>>(), [razorback, canvas]);
        assert_eq!(plan.grounds[0].skin_model, r"ATX\BackPacks\Backpack_RazorBackPack\ATX_RazorBackPack.nif");
        assert_eq!(plan.swaps, vec![SkinSwap { omod: 0x821, pairs: vec![(canvas.to_owned(), razorback.to_owned())] }]);
    }

    #[test]
    fn a_material_swapped_skin_gets_its_own_ground_model() {
        let mut communist = skin(0x822, 1, "atx/BackPacks/Backpack_04/Backpack_04.nif");
        communist.subs.push(sub(b"MODS", 0x0056_417Eu32.to_le_bytes()));
        let omods = [skin(0x820, 1, "atx/BackPacks/Backpack_04/Backpack_04.nif"), communist];
        let plan = plan(&[armo(0x800, &[(1, 0x810)], 0x820)], &omods, &[arma(0x810, r"layouts\Layout05.nif")]);

        let plain = r"atx\BackPacks\Backpack_04\Backpack_04_Layout05_go.nif";
        let swapped = r"atx\BackPacks\Backpack_04\Backpack_04_Layout05_56417E_go.nif";
        assert_eq!(plan.grounds.iter().map(|g| (g.path.as_str(), g.material_swap)).collect::<Vec<_>>(), [
            (swapped, Some(0x0056_417E)),
            (plain, None)
        ]);
        assert_eq!(plan.swaps, vec![SkinSwap { omod: 0x822, pairs: vec![(plain.to_owned(), swapped.to_owned())] }]);
    }
}

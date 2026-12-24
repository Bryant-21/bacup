//! World models for FO76 armor that gets its look only from object mods. FO76 backpacks carry no ARMO world
//! model: the default template's OMOD supplies the mesh. FO4 renders the inventory preview and a dropped item
//! from the ARMO world model alone and only attaches OMOD meshes to it, so such armor shows nothing. A
//! playable ARMO without `MOD2`/`MOD4` gets the model of the first OMOD its default object template includes
//! as its `MOD2`. That OMOD mesh is the worn one and has no collision, so a dropped item fell through the
//! floor: a `<stem>_go.nif` with collision beside it in the source is used instead.

use std::path::{Path, PathBuf};

use conv_codecs::Codec;
use conv_codecs::obts::Obts;
use conv_core::error::ConversionError;

use conv_core::engine::{RunContext, Report, RuleFactory, RuleSet};
use conv_core::plugin::Rec;
use conv_core::world::World;

use rustc_hash::FxHashMap;

use super::{backpack_ground_models, records_of_sig};
use crate::workshop::SchemaOrder;

pub const RULE: RuleFactory = RuleFactory { name: NAME, build };
const NAME: &str = "give_fo76_omod_armor_world_models";
const NON_PLAYABLE_RECORD_FLAG: u32 = 0x0000_0004;

fn build(ctx: &RunContext<'_>) -> Result<Option<Box<dyn RuleSet>>, ConversionError> {
    if ctx.source_game != "fo76" || ctx.target_game != "fo4" {
        return Ok(None);
    }
    Ok(Some(Box::new(ArmorWorldModels {
        order: SchemaOrder::new(ctx.target_game)?,
        source_meshes: ctx.source_extracted_dir.map(|dir| dir.join("meshes")),
    })))
}

struct ArmorWorldModels {
    order: SchemaOrder,
    source_meshes: Option<PathBuf>,
}

impl RuleSet for ArmorWorldModels {
    fn run(&self, world: &mut World<'_>) -> Report {
        let mut report = Report::default();
        let mut changed = Vec::new();
        let armors = records_of_sig(world, b"ARMO");
        let backpacks: FxHashMap<u32, String> =
            backpack_ground_models::plan(&armors, &records_of_sig(world, b"OMOD"), &records_of_sig(world, b"ARMA"))
                .world_models
                .into_iter()
                .collect();
        for mut rec in armors {
            if rec.flags & NON_PLAYABLE_RECORD_FLAG != 0 || rec.first(b"MOD2").is_some() || rec.first(b"MOD4").is_some() {
                continue;
            }
            let model = match backpacks.get(&rec.form_id) {
                Some(ground) => [ground.as_bytes(), &[0]].concat(),
                None => {
                    let Some(model) = default_template_model(world, &rec) else { continue };
                    self.source_meshes.as_deref().and_then(|meshes| ground_model(meshes, &model)).unwrap_or(model)
                }
            };
            self.order.insert(&mut rec, *b"MOD2", model);
            changed.push(rec);
        }
        report.changed(NAME, changed.len());
        world.commit(changed);
        report
    }
}

fn default_template_model(world: &World<'_>, armor: &Rec) -> Option<Vec<u8>> {
    let templates: Vec<Obts> = armor.subs.iter().filter(|s| s.sig == *b"OBTS").filter_map(|s| Obts::parse(&s.data, ())).collect();
    let template = templates.iter().find(|t| t.default != 0).or(templates.first())?;
    template.includes.iter().find_map(|include| {
        let omod = world.target_record(include.omod).filter(|r| r.sig == *b"OMOD")?;
        omod.first(b"MODL").filter(|path| path.first().is_some_and(|b| *b != 0)).map(<[u8]>::to_vec)
    })
}

fn ground_model(meshes: &Path, model: &[u8]) -> Option<Vec<u8>> {
    let path = std::str::from_utf8(model.strip_suffix(&[0]).unwrap_or(model)).ok()?;
    let stem = path.len().checked_sub(".nif".len()).filter(|&at| path[at..].eq_ignore_ascii_case(".nif")).map(|at| &path[..at])?;
    let ground = format!("{stem}_go.nif");
    source_vfs::is_file(meshes.join(ground.replace('\\', "/").to_ascii_lowercase())).then(|| [ground.as_bytes(), &[0]].concat())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::npc_creature::test_plugin::{plugin, rec, sub};

    fn obts(default: u8, includes: &[u32]) -> Vec<u8> {
        let mut data = (includes.len() as u32).to_le_bytes().to_vec();
        data.extend(0u32.to_le_bytes());
        data.extend([0, 0, 0, 0, 0xFF, 0xFF, default, 0, 0, 0]);
        for omod in includes {
            data.extend(omod.to_le_bytes());
            data.extend([0, 0, 1]);
        }
        data
    }

    #[test]
    fn omod_only_armor_takes_its_default_omod_model() {
        let target = plugin("Out.esm", &[], &[
            rec(b"ARMO", 0x800, vec![sub(b"EDID", *b"Backpack\0"), sub(b"OBTE", 2u32.to_le_bytes()), sub(b"OBTS", obts(0, &[0x803])), sub(b"OBTS", obts(1, &[0x804, 0x805])), sub(b"STOP", [0; 4])]),
            rec(b"ARMO", 0x801, vec![sub(b"EDID", *b"Shirt\0"), sub(b"MOD2", *b"shirt.nif\0"), sub(b"OBTS", obts(1, &[0x805]))]),
            rec(b"OMOD", 0x803, vec![sub(b"MODL", *b"other.nif\0")]),
            rec(b"OMOD", 0x804, vec![sub(b"EDID", *b"mod_Effect\0")]),
            rec(b"OMOD", 0x805, vec![sub(b"MODL", *b"atx\\Backpack_01.nif\0")]),
        ]);
        let mut world = World::new(target, vec![], None);
        let rules = build(&RunContext { source_game: "fo76", target_game: "fo4", ..Default::default() }).unwrap().unwrap();
        assert_eq!(rules.run(&mut world).total_changed(), 1);

        let backpack = world.target_record(0x800).unwrap();
        assert_eq!(backpack.first(b"MOD2"), Some(b"atx\\Backpack_01.nif\0".as_slice()));
        assert!(backpack.subs.iter().position(|s| s.sig == *b"MOD2") < backpack.subs.iter().position(|s| s.sig == *b"OBTE"));
        assert_eq!(world.target_record(0x801).unwrap().first(b"MOD2"), Some(b"shirt.nif\0".as_slice()));
        assert_eq!(rules.run(&mut world).total_changed(), 0);
    }

    #[test]
    fn the_source_ground_model_with_collision_wins_over_the_worn_mesh() {
        let extracted = tempfile::tempdir().unwrap();
        let folder = extracted.path().join("meshes/atx/backpacks/backpack_01");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("backpack_01_go.nif"), b"").unwrap();
        let target = plugin("Out.esm", &[], &[
            rec(b"ARMO", 0x800, vec![sub(b"EDID", *b"Armor_Backpack_Standard\0"), sub(b"OBTS", obts(1, &[0x805]))]),
            rec(b"ARMO", 0x801, vec![sub(b"EDID", *b"Other\0"), sub(b"OBTS", obts(1, &[0x806]))]),
            rec(b"OMOD", 0x805, vec![sub(b"MODL", *b"atx\\BackPacks\\Backpack_01\\Backpack_01.nif\0")]),
            rec(b"OMOD", 0x806, vec![sub(b"MODL", *b"atx\\BackPacks\\Other\\Other.nif\0")]),
        ]);
        let mut world = World::new(target, vec![], None);
        let ctx = RunContext { source_game: "fo76", target_game: "fo4", source_extracted_dir: Some(extracted.path()), ..Default::default() };
        assert_eq!(build(&ctx).unwrap().unwrap().run(&mut world).total_changed(), 2);
        assert_eq!(world.target_record(0x800).unwrap().first(b"MOD2"), Some(b"atx\\BackPacks\\Backpack_01\\Backpack_01_go.nif\0".as_slice()));
        assert_eq!(world.target_record(0x801).unwrap().first(b"MOD2"), Some(b"atx\\BackPacks\\Other\\Other.nif\0".as_slice()), "no ground model: the worn mesh stays");
    }
}

//! `_sweep_unmapped_formkeys`: a reference the translator left pointing at a source record it had not mapped
//! yet (`RunContext::unresolved_source_refs`, the translate-time owners of each one) is repointed at the
//! record the run's mapper has for it by now, else nulled. A reference whose source record kept its own id
//! (mapped to itself) and is in the output stays. Whole-plugin runs only.

use conv_core::error::ConversionError;
use rustc_hash::FxHashMap;

use conv_core::engine::{Report, RuleFactory, RuleSet, RunContext};
use conv_core::mapper::NamedKey;
use conv_core::plugin::{Rec, Sig};
use conv_core::world::{FormKey, World};

use crate::decoded::{Decoder, Shape};
use crate::family::{Ctx, Tally, u32_at, write_tally};
use crate::sweeps::own_plugin_refs::{DEFERRED, listed};

const NAME: &str = "_sweep_unmapped_formkeys";

pub const SWEEP_UNMAPPED_FORMKEYS: RuleFactory = RuleFactory { name: NAME, build };

fn build(run: &RunContext<'_>) -> Result<Option<Box<dyn RuleSet>>, ConversionError> {
    Ok(run.whole_plugin.then(|| {
        Box::new(Sweep { ctx: Ctx::of(run), refs: run.unresolved_source_refs.to_vec() }) as Box<dyn RuleSet>
    }))
}

struct Sweep {
    ctx: Ctx,
    refs: Vec<(NamedKey, NamedKey)>,
}

impl RuleSet for Sweep {
    fn run(&self, world: &mut World<'_>) -> Report {
        let tally = run(world, &self.ctx, &self.refs);
        write_tally(world, NAME, tally)
    }
}

fn run(world: &mut World<'_>, ctx: &Ctx, refs: &[(NamedKey, NamedKey)]) -> Result<Tally, ConversionError> {
    let mut tally = Tally::default();
    let Some(source_name) = world.source.as_ref().map(|s| s.name.clone()) else { return Ok(tally) };
    let output_name = world.target.name.clone();
    if world.target.masters.iter().any(|m| m.eq_ignore_ascii_case(&source_name)) && !output_name.eq_ignore_ascii_case(&source_name) {
        return Err(ConversionError::InvalidData(format!("{source_name} is a master of {output_name}: the source-record decision tree is not ported")));
    }

    // The translator writes an unmapped ref as an output local whatever its source namespace (the Oblivion
    // winning snapshot keeps its masters'), so a leaf finds its source ref by local; `None` when two share it.
    let mut by_owner: FxHashMap<FormKey, FxHashMap<u32, Option<FormKey>>> = FxHashMap::default();
    for (source_ref, owner) in refs {
        let source_fk = world.from_named(source_ref);
        if world.map_source(source_fk) == Some(source_fk) && world.exists(source_fk) == Some(true) {
            continue;
        }
        let owner = world.from_named(owner);
        by_owner
            .entry(owner)
            .or_default()
            .entry(source_fk.local)
            .and_modify(|seen| if *seen != Some(source_fk) { *seen = None })
            .or_insert(Some(source_fk));
    }
    let mut owners: Vec<(FormKey, FxHashMap<u32, Option<FormKey>>)> = by_owner.into_iter().collect();
    owners.sort_unstable_by_key(|(owner, _)| *owner);

    let decoder = Decoder::for_game(&ctx.target_game)?;
    let schema = esp_authoring_core::plugin_runtime::compiled_schema_for_game_str(&ctx.target_game)?;
    for (owner, unresolved) in owners {
        let Some(mut rec) = world.target_raw(owner).and_then(|raw| world.target_record(raw)) else {
            tally.warnings.push(format!("sweep_worklist_read_err:{} {:06X} not in the output", world.name(owner), owner.local));
            continue;
        };
        let shapes = decoder.shapes(&rec);
        let sites = decoder.sites(&rec);
        let mut changed = false;
        for site in sites {
            let sub = &rec.subs[site.sub];
            if shapes[site.sub] == Shape::Bytes || (ctx.defer_placed_child_ref_class && listed(DEFERRED, &rec.sig, &sub.sig)) {
                continue;
            }
            let Some(raw) = u32_at(&sub.data, site.offset).filter(|raw| *raw != 0) else { continue };
            let leaf = world.target_key(raw);
            if !world.is_target_plugin(leaf) {
                continue;
            }
            let Some(&Some(source_fk)) = unresolved.get(&leaf.local) else { continue };
            if already_mapped(world, &schema, &rec, site.sub, raw, source_fk) {
                continue;
            }
            let new_raw = match world.map_source(source_fk).filter(|mapped| *mapped != source_fk) {
                Some(mapped) => world.target_raw(mapped).ok_or_else(|| {
                    ConversionError::InvalidData(format!("{} {:06X} maps to {} {:06X}, neither the output nor a target master", source_name, leaf.local, world.name(mapped), mapped.local))
                })?,
                None => {
                    tally.dropped += 1;
                    site.null.nulled()
                }
            };
            if new_raw != raw {
                rec.subs[site.sub].data[site.offset..site.offset + 4].copy_from_slice(&new_raw.to_le_bytes());
                changed = true;
            }
        }
        if changed {
            tally.upserts.push(world.encode_target_record(rec)?);
            tally.changed += 1;
        }
    }
    Ok(tally)
}

/// The output is named like its source, so a site the translator already mapped can hold the same local as an
/// unresolved source ref of its owner (INFO ONAM -> SOPM target 013AE5 while a VTYP 013AE5 is deferred). The
/// site is already in output space when it names an output record its field accepts and the unresolved source
/// record is a type the field does not accept.
fn already_mapped(world: &World<'_>, schema: &esp_authoring_core::plugin_runtime::CompiledSchema, rec: &Rec, sub: usize, raw: u32, source_fk: FormKey) -> bool {
    let Some(out_sig) = world.target_record(raw).map(|r| r.sig) else { return false };
    let Some(src_sig) = world.source_record(source_fk).map(|r| r.sig) else { return false };
    let sub_sig = rec.subs[sub].sig;
    let occurrence = rec.subs[..sub].iter().filter(|s| s.sig == sub_sig).count();
    let spec = std::str::from_utf8(&rec.sig).ok().and_then(|r| esp_authoring_core::plugin_runtime::schema_record_spec(schema, r)).and_then(|spec| {
        esp_authoring_core::plugin_runtime::schema_subrecord_spec(spec, std::str::from_utf8(&sub_sig).ok()?, occurrence)
    });
    let Some(spec) = spec else { return false };
    let mut field_targets = spec.fields.iter().map(|f| &f.formlink_targets).filter(|t| !t.is_empty());
    let targets = match (spec.formlink_targets.is_empty(), field_targets.next(), field_targets.next()) {
        (false, ..) => &spec.formlink_targets,
        (true, Some(only), None) => only,
        _ => return false,
    };
    let accepts = |sig: &Sig| targets.iter().any(|t| t.as_bytes() == sig);
    accepts(&out_sig) && !accepts(&src_sig)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use conv_core::plugin::{Plugin, Sub};

    use super::*;

    #[test]
    fn sites_already_in_output_space_are_not_mapped_again() {
        let rec = |sig: &[u8; 4], form_id: u32, subs: Vec<Sub>| Rec { sig: *sig, form_id, flags: 0, version_control: 0, form_version: 131, version2: 0, subs };
        let onam = |raw: u32| vec![Sub { sig: *b"ENAM", data: vec![0; 4] }, Sub { sig: *b"ONAM", data: raw.to_le_bytes().to_vec() }];
        let own = 0x0100_0000;
        let target = Plugin::from_records("Skyrim.esm", &["Fallout4.esm"], &[
            rec(b"INFO", own | 0x10B056, onam(own | 0x013AE5)),
            rec(b"INFO", own | 0x10B057, onam(own | 0x000500)),
            rec(b"SOPM", own | 0x013AE5, vec![]),
            rec(b"VTYP", own | 0x0166E0, vec![]),
            rec(b"SOPM", own | 0x000600, vec![]),
        ])
        .unwrap();
        let source = Plugin::from_records("Skyrim.esm", &[], &[
            rec(b"SOPM", 0x000F86, vec![]),
            rec(b"VTYP", 0x013AE5, vec![]),
            rec(b"SOPM", 0x000500, vec![]),
        ])
        .unwrap();
        let fallout4 = Arc::new(Plugin::from_records("Fallout4.esm", &[], &[]).unwrap());
        let mut world = World::new(target, vec![fallout4], Some(Arc::new(source)));
        let skyrim = world.intern("Skyrim.esm");
        let key = |local| FormKey { plugin: skyrim, local };
        world.add_mapping(key(0x000F86), key(0x013AE5));
        world.add_mapping(key(0x013AE5), key(0x0166E0));
        world.add_mapping(key(0x000500), key(0x000600));
        let named = |local| ("Skyrim.esm".to_string(), local);
        let ctx = Ctx { source_game: "skyrimse".into(), target_game: "fo4".into(), whole_plugin: true, ..Ctx::default() };
        let tally = run(&mut world, &ctx, &[(named(0x013AE5), named(0x10B056))]).unwrap();
        assert_eq!(tally.changed, 0);

        let schema = esp_authoring_core::plugin_runtime::compiled_schema_for_game_str("fo4").unwrap();
        let deferred = world.target_record(own | 0x10B057).unwrap();
        assert!(!already_mapped(&world, &schema, &deferred, 1, own | 0x000500, key(0x000500)));
    }

    struct Passthrough;

    impl conv_core::host::Host for Passthrough {
        fn sync(&mut self, _: &[(NamedKey, NamedKey)], _: &[conv_core::strings::TouchedString]) {}
        fn take_strings(&mut self) -> Vec<conv_core::strings::TouchedString> { Vec::new() }
        fn vanilla_for(&self, _: &NamedKey, _: &str, _: Sig) -> Option<NamedKey> { None }
        fn find_vanilla(&self, _: &str, _: Sig) -> Option<NamedKey> { None }
        fn project_source_record(&mut self, _: &NamedKey, _: &NamedKey) -> Result<Rec, ConversionError> { unreachable!() }
        fn source_form_keys(&mut self, _: &NamedKey) -> Result<Vec<NamedKey>, ConversionError> { unreachable!() }
        fn source_text(&mut self, _: &NamedKey, _: Sig) -> Result<Option<String>, ConversionError> { unreachable!() }
        fn master_record_for_target(&mut self, _: &NamedKey) -> Result<Rec, ConversionError> { unreachable!() }
        fn encode_target_record(&mut self, rec: Rec) -> Result<Rec, ConversionError> { Ok(rec) }
    }

    #[test]
    fn unmapped_refs_of_every_source_namespace_are_nulled_or_repointed() {
        let rec = |sig: &[u8; 4], form_id: u32, subs: Vec<Sub>| Rec { sig: *sig, form_id, flags: 0, version_control: 0, form_version: 131, version2: 0, subs };
        let own = 0x0100_0000;
        let entries = [own | 0x187C9A, own | 0x002E66].map(|raw: u32| Sub { sig: *b"LNAM", data: raw.to_le_bytes().to_vec() });
        let target = Plugin::from_records("Oblivion.esm", &["Fallout4.esm"], &[
            rec(b"FLST", own | 0x000900, entries.to_vec()),
            rec(b"MISC", own | 0x18D938, vec![]),
        ])
        .unwrap();
        let source = Plugin::from_records("AltarESPMain.esp", &["Oblivion.esm", "Knights.esp"], &[
            rec(b"LTEX", 0x0018_7C9A, vec![]),
            rec(b"MISC", 0x0100_2E66, vec![]),
            rec(b"FLST", 0x0000_0900, vec![]),
        ])
        .unwrap();
        let fallout4 = Arc::new(Plugin::from_records("Fallout4.esm", &[], &[]).unwrap());
        let mut host = Passthrough;
        let mut world = World::new(target, vec![fallout4], Some(Arc::new(source))).with_host(&mut host);
        let (oblivion, knights) = (world.intern("Oblivion.esm"), world.intern("Knights.esp"));
        world.add_mapping(FormKey { plugin: knights, local: 0x002E66 }, FormKey { plugin: oblivion, local: 0x18D938 });
        let named = |plugin: &str, local| (plugin.to_string(), local);
        let refs = [(named("Oblivion.esm", 0x187C9A), named("Oblivion.esm", 0x900)), (named("Knights.esp", 0x002E66), named("Oblivion.esm", 0x900))];
        let ctx = Ctx { source_game: "oblivion".into(), target_game: "fo4".into(), whole_plugin: true, ..Ctx::default() };
        let tally = run(&mut world, &ctx, &refs).unwrap();
        assert_eq!((tally.changed, tally.dropped), (1, 1));
        let lnam: Vec<u32> = tally.upserts[0].subs.iter().map(|s| u32::from_le_bytes(s.data[..4].try_into().unwrap())).collect();
        assert_eq!(lnam, [0xFF00_0000, own | 0x18D938]);
    }
}

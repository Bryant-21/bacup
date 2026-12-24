//! VMAD script-property Object FormIDs that resolve to neither the output plugin nor a target master.
//! `rewrite_vmad_formids` remaps objects whose source record was translated, but objects naming FO76 records
//! outside the converted slice (interior REFR/CELL/ACHR, un-emitted SCEN/CHAL) keep their source `00` prefix
//! and dangle as `Fallout4.esm:00xxxxxx`. Each FormID is judged on its encoded `(master index, object id)`:
//! resolving in its addressed plugin keeps it, absent there but present in the output repairs it to the
//! output's master byte, resolving nowhere nulls it. Whole-plugin FO76->FO4 runs copy interior cells and
//! placed children after the fixups, so the pre-copy pass defers the null (`defer_null`); the post-copy
//! `repair_dangling_vmad_refs` runs this resolver with it off.

use conv_core::error::ConversionError;
use conv_codecs::vmad::{Fragments, Object, Script, Tail, Vmad};
use conv_codecs::{Blob, Game};

use conv_core::plugin::{Plugin, Rec, Sig};
use conv_core::world::World;

use super::OBJECT_ID;
use crate::actor_values::fo4_hardcoded_actor_value;
use crate::sweeps::own_plugin_refs::PLAYER_REF_OBJECT_ID;

pub(super) const TOUCHED: &[Sig] = &[
    *b"ACTI", *b"TERM", *b"DOOR", *b"NOTE", *b"CONT", *b"MGEF", *b"PACK", *b"INFO", *b"QUST", *b"BOOK", *b"FURN", *b"MISC",
    *b"MSTT", *b"NPC_", *b"REFR", *b"ACHR", *b"SCEN", *b"TACT", *b"ARMO", *b"WEAP", *b"KEYM", *b"LIGH", *b"FLOR",
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Lane {
    TopLevel,
    Fragment,
    Alias(i16),
}

/// FO76 QUST VMAD bindings whose source-local target collides with a real Fallout4.esm record at the same
/// object id: only these exact paths prefer the output record over the addressed master.
type Binding = (u32, Lane, &'static [u8], &'static [u8], u32);

const QUST_FORCED_OUTPUT_BINDINGS: &[Binding] = &[
    (0x0007_1505, Lane::Alias(0), b"EN01_BunkerAccessPadAliasScript", b"InvisibleBunkerDoor", 0x001A_E92D),
    (0x0010_E201, Lane::Fragment, b"Fragments:Quests:QF_TW002_0010E201", b"TW002Hunter01Ref", 0x0010_E216),
    (0x0010_E201, Lane::Fragment, b"Fragments:Quests:QF_TW002_0010E201", b"TW002Hunter02Ref", 0x0010_E218),
    (0x0010_E201, Lane::Fragment, b"Fragments:Quests:QF_TW002_0010E201", b"TW002Hunter03Ref", 0x0010_E217),
    (0x0034_43FB, Lane::TopLevel, b"MTR07_EarthQuestScript", b"MTR07_EarthIgnitionCoreReactorTrigger04Ref", 0x0013_AAEE),
    (0x0034_43FB, Lane::TopLevel, b"MTR07_EarthQuestScript", b"myWorkshop", 0x0018_43FC),
    (0x0034_43FB, Lane::Fragment, b"Fragments:Quests:QF_MTR07_Earth_003443FB", b"MountBlairWorkshopRef", 0x0018_43FC),
    (0x002C_460C, Lane::Alias(22), b"DefaultAliasOnContainerChangedFrom", b"ItemChangedFromReferences", 0x0023_D302),
    (0x002A_93F5, Lane::TopLevel, b"CB04_QuestScript", b"CB04_Reward_LootPrewar_SafeRef", 0x0023_AD3C),
    (0x002A_93F5, Lane::TopLevel, b"CB04_QuestScript", b"EBSActor", 0x0022_278C),
    (0x0013_1033, Lane::TopLevel, b"SFL02_Track_QuestScript", b"SFL02_Track_RadioSignalMarkerRef", 0x0013_3D6A),
];

fn has_object(plugin: &Plugin, object_id: u32) -> bool {
    object_id != 0 && (0..=plugin.own_index()).any(|index| plugin.contains((index << 24) | object_id))
}

pub(super) struct VmadResolver<'w, 'h> {
    world: &'w World<'h>,
    fo4_base: Option<u32>,
    output_index: u32,
    defer_null: bool,
    fo76_source: bool,
    /// Off for a Starfield source, whose shared engine ActorValues the mapper already sends to Fallout4.esm:
    /// an output-addressed one left over is Starfield-only, not FO4's value at that slot.
    pub(super) repoint_output_actor_values: bool,
    /// Skyrim's Papyrus `Sound` is the SOUN; FO4's is the SNDR, so a property naming a SOUN binds to nothing.
    pub(super) sound_descriptors: bool,
}

impl<'w, 'h> VmadResolver<'w, 'h> {
    pub(super) fn new(world: &'w World<'h>, defer_null: bool, fo76_source: bool) -> Self {
        let fo4_base = world.target.masters.iter().position(|m| m.eq_ignore_ascii_case("Fallout4.esm")).map(|i| i as u32);
        VmadResolver {
            world,
            fo4_base,
            output_index: world.target.own_index(),
            defer_null,
            fo76_source,
            repoint_output_actor_values: true,
            sound_descriptors: false,
        }
    }

    /// The SNDR an output SOUN plays.
    fn sound_descriptor(&self, raw: u32) -> Option<u32> {
        if !self.sound_descriptors || raw >> 24 != self.output_index || self.world.target.sig(raw) != Some(*b"SOUN") {
            return None;
        }
        let descriptor = self.world.target_record(raw)?.first(b"SDSC")?.get(..4)?.try_into().map(u32::from_le_bytes).ok()?;
        (descriptor != 0).then_some(descriptor)
    }

    fn output_has(&self, object_id: u32) -> bool {
        has_object(&self.world.target, object_id)
            || (0..=self.output_index).any(|index| self.world.edits().contains_key(&((index << 24) | object_id)))
    }

    /// A creature's reserved `NPC_`, which the creature corpus writes after the fixups and nulls itself when
    /// it cannot: nulled here, every script naming a creature (its PlaceAtMe, its dead count) would read
    /// None.
    fn pending_creature(&self, object_id: u32) -> bool {
        self.world
            .converter_ids()
            .holder(&self.world.target.name, object_id)
            .is_some_and(|entry| entry.key.as_str().starts_with("NPC_.creature|"))
    }

    fn null_replacement(&self) -> Option<u32> {
        (!self.defer_null).then_some(0)
    }

    /// FO4 has no `QMDL` quest module form, so a slot naming a FO76 module binds the module's quest (`QMDQ`)
    /// instead of dangling: expedition masters, raid encounter lists and dialogue handlers start that quest.
    fn quest_module_quest(&self, object_id: u32) -> Option<u32> {
        let source = self.world.source.as_deref()?;
        let raw = (source.own_index() << 24) | object_id;
        if source.sig(raw) != Some(*b"QMDL") {
            return None;
        }
        let quest = source.read(raw)?.first(b"QMDQ")?.get(..4)?.try_into().map(u32::from_le_bytes).ok()? & OBJECT_ID;
        self.output_has(quest).then_some((self.output_index << 24) | quest)
    }

    fn unresolved(&self, object_id: u32) -> Option<u32> {
        self.quest_module_quest(object_id).or_else(|| self.null_replacement())
    }

    /// The repaired/nulled FormID for a VMAD object slot, `None` to keep it.
    fn replacement_for(&self, raw: u32, force_output: bool) -> Option<u32> {
        if raw == 0 {
            return None;
        }
        let master = raw >> 24;
        let object_id = raw & OBJECT_ID;
        let output = (self.output_index << 24) | object_id;
        if force_output && self.output_has(object_id) {
            return (raw != output).then_some(output);
        }
        // The engine creates the player at 0x14 in every game: no plugin holds a record for it.
        if object_id == PLAYER_REF_OBJECT_ID
            && let Some(fo4) = self.fo4_base
            && (master == fo4 || (master == self.output_index && !self.output_has(object_id)))
        {
            let player = (fo4 << 24) | PLAYER_REF_OBJECT_ID;
            return (raw != player).then_some(player);
        }
        if self.fo4_base == Some(master) && fo4_hardcoded_actor_value(object_id, self.fo76_source).is_some() {
            return None;
        }
        if master == self.output_index {
            if self.output_has(object_id) || self.pending_creature(object_id) {
                return None;
            }
            if let Some((fo4, actor_value)) = self
                .fo4_base
                .filter(|_| self.repoint_output_actor_values)
                .zip(fo4_hardcoded_actor_value(object_id, self.fo76_source))
            {
                return Some((fo4 << 24) | actor_value);
            }
            return self.unresolved(object_id);
        }
        match self.world.masters.get(master as usize) {
            Some(plugin) if has_object(plugin, object_id) => None,
            Some(_) if self.fo76_source && self.output_has(object_id) => Some(output),
            Some(_) => self.unresolved(object_id),
            None => None,
        }
    }

    fn fix(&self, object: &mut Object, forced: impl Fn(u32) -> bool) -> bool {
        let force = self.fo76_source && self.fo4_base.is_some() && forced(object.form_id) && self.output_has(object.form_id & OBJECT_ID);
        let mut changed = false;
        if let Some(replacement) = self.replacement_for(object.form_id, force) {
            object.form_id = replacement;
            changed = true;
        }
        if let Some(descriptor) = self.sound_descriptor(object.form_id) {
            object.form_id = descriptor;
            changed = true;
        }
        changed
    }

    fn fix_script(&self, script: &mut Script, scope: Option<(u32, Lane)>) -> bool {
        let mut changed = false;
        for property in &mut script.properties {
            let forced = |raw: u32| {
                scope.is_some_and(|(quest, lane)| {
                    QUST_FORCED_OUTPUT_BINDINGS.iter().any(|(q, l, s, p, target)| {
                        *q == quest && *l == lane && *s == script.name.as_slice() && *p == property.name.as_slice() && *target == raw & OBJECT_ID
                    })
                })
            };
            for object in property.value.objects_mut() {
                changed |= self.fix(object, forced);
            }
        }
        changed
    }

    pub(super) fn fix_record(&self, rec: &mut Rec) -> bool {
        let local = rec.form_id & OBJECT_ID;
        let quest = (rec.sig == *b"QUST" && self.fo4_base.is_some() && QUST_FORCED_OUTPUT_BINDINGS.iter().any(|b| b.0 == local))
            .then_some(local);
        let lane = |lane| quest.map(|q| (q, lane));
        let sig = rec.sig;
        let mut changed = false;
        for sub in rec.subs.iter_mut().filter(|s| s.sig == *b"VMAD") {
            changed |= edit_vmad(&mut sub.data, sig, |vmad| {
                let mut changed = false;
                for script in &mut vmad.scripts {
                    changed |= self.fix_script(script, lane(Lane::TopLevel));
                }
                if let Tail::Fragments(fragments) = &mut vmad.tail {
                    match fragments {
                        Fragments::InfoPack(block) | Fragments::Scen { base: block, .. } => changed |= self.fix_script(&mut block.script, None),
                        Fragments::PerkTerm(block) => changed |= self.fix_script(&mut block.script, None),
                        Fragments::Quest(block) => {
                            changed |= self.fix_script(&mut block.script, lane(Lane::Fragment));
                            for alias in &mut block.aliases {
                                changed |= self.fix(&mut alias.object, |_| false);
                                let alias_lane = lane(Lane::Alias(alias.object.alias));
                                for script in &mut alias.scripts {
                                    changed |= self.fix_script(script, alias_lane);
                                }
                            }
                        }
                    }
                }
                changed
            });
        }
        changed
    }
}

pub(super) fn edit_vmad(data: &mut Vec<u8>, host: Sig, edit: impl FnOnce(&mut Vmad) -> bool) -> bool {
    let Blob::Typed(mut vmad) = Blob::<Vmad>::decode(data, (Game::Fo4, host)) else { return false };
    if vmad.version == 0 || !matches!(vmad.object_format, 1 | 2) || !edit(&mut vmad) {
        return false;
    }
    *data = conv_codecs::Codec::encode(&vmad);
    true
}

pub const REPAIR_DANGLING_VMAD_REFS: conv_core::engine::RuleFactory =
    conv_core::engine::RuleFactory { name: "null_dangling_vmad_refs", build: build_repair };

fn build_repair(run: &conv_core::engine::RunContext<'_>) -> Result<Option<Box<dyn conv_core::engine::RuleSet>>, ConversionError> {
    Ok(Some(Box::new(RepairDanglingVmadRefs::for_source(run.source_game))))
}

struct RepairDanglingVmadRefs {
    fo76_source: bool,
    starfield_source: bool,
    skyrim_source: bool,
}

impl RepairDanglingVmadRefs {
    fn for_source(source_game: &str) -> Self {
        RepairDanglingVmadRefs {
            fo76_source: source_game.eq_ignore_ascii_case("fo76"),
            starfield_source: source_game.eq_ignore_ascii_case("starfield"),
            skyrim_source: source_game.eq_ignore_ascii_case("skyrimse"),
        }
    }
}

impl conv_core::engine::RuleSet for RepairDanglingVmadRefs {
    fn run(&self, world: &mut World<'_>) -> conv_core::engine::Report {
        use rayon::prelude::*;
        let name = REPAIR_DANGLING_VMAD_REFS.name;
        let mut report = conv_core::engine::Report::default();
        if world.target.own_object_ids().next().is_none() {
            return report;
        }
        let frozen = &*world;
        let mut resolver = VmadResolver::new(frozen, false, self.fo76_source);
        resolver.repoint_output_actor_values = !self.starfield_source;
        resolver.sound_descriptors = self.skyrim_source;
        let ids: Vec<u32> = TOUCHED.iter().flat_map(|sig| frozen.target_form_ids(sig)).collect();
        let changed: Vec<Rec> = ids
            .par_iter()
            .filter_map(|raw| {
                let mut rec = frozen.target_record(*raw)?;
                (rec.has(b"VMAD") && resolver.fix_record(&mut rec)).then_some(rec)
            })
            .collect();
        let mut encoded = Vec::with_capacity(changed.len());
        for rec in changed {
            match world.encode_target_record(rec) {
                Ok(rec) => encoded.push(rec),
                Err(e) => {
                    report.fail(name, e.to_string());
                    return report;
                }
            }
        }
        report.changed(name, encoded.len());
        world.commit(encoded);
        report
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use conv_core::plugin::Sub;
    use std::sync::Arc;

    fn rec(sig: &[u8; 4], form_id: u32, subs: Vec<(&[u8; 4], Vec<u8>)>) -> Rec {
        Rec { sig: *sig, form_id, flags: 0, version_control: 0, form_version: 131, version2: 0, subs: subs.into_iter().map(|(sig, data)| Sub { sig: *sig, data }).collect() }
    }

    #[test]
    fn quest_module_slot_binds_the_module_quest() {
        let source = Plugin::from_records(
            "SeventySix.esm",
            &[],
            &[rec(b"QMDL", 0x0069_9B1F, vec![(b"QMDQ", 0x0065_4525u32.to_le_bytes().to_vec()), (b"QMDP", 0x0069_9AD1u32.to_le_bytes().to_vec())]), rec(b"QUST", 0x0065_4525, vec![])],
        )
        .unwrap();
        let target = Plugin::from_records("SeventySix.esm", &["Fallout4.esm"], &[rec(b"QUST", 0x0165_4525, vec![])]).unwrap();
        let fo4 = Arc::new(Plugin::from_records("Fallout4.esm", &[], &[]).unwrap());
        let world = World::new(target, vec![fo4], Some(Arc::new(source)));
        let resolver = VmadResolver::new(&world, false, true);
        assert_eq!(resolver.replacement_for(0x0069_9B1F, false), Some(0x0165_4525), "source-prefixed QMDL");
        assert_eq!(resolver.replacement_for(0x0169_9B1F, false), Some(0x0165_4525), "output-prefixed QMDL");
        assert_eq!(resolver.replacement_for(0x0065_4526, false), Some(0), "other dangling slots still null");
        assert_eq!(VmadResolver::new(&world, true, true).replacement_for(0x0069_9B1F, false), Some(0x0165_4525), "pre-copy sweep binds it too");
    }

    #[test]
    fn skyrim_sound_properties_bind_the_sound_descriptor() {
        let soun = rec(b"SOUN", 0x0105_6B18, vec![(b"SDSC", 0x0108_4783u32.to_le_bytes().to_vec())]);
        let target = Plugin::from_records("Skyrim.esm", &["Fallout4.esm"], &[soun, rec(b"SNDR", 0x0108_4783, vec![]), rec(b"ACTI", 0x0100_0900, vec![])]).unwrap();
        let fo4 = Arc::new(Plugin::from_records("Fallout4.esm", &[], &[]).unwrap());
        let world = World::new(target, vec![fo4], None);
        let mut resolver = VmadResolver::new(&world, false, false);
        let mut cart = Object { form_id: 0x0105_6B18, alias: -1, unused: 0 };
        assert!(!resolver.fix(&mut cart.clone(), |_| false), "other sources keep the SOUN");
        resolver.sound_descriptors = true;
        assert!(resolver.fix(&mut cart, |_| false));
        assert_eq!(cart.form_id, 0x0108_4783);
        assert!(!resolver.fix(&mut Object { form_id: 0x0100_0900, alias: -1, unused: 0 }, |_| false), "other forms stay");
    }

    #[test]
    fn only_fo76_repairs_master_addressed_objects_to_the_output() {
        let target = Plugin::from_records("Out.esm", &["Fallout4.esm"], &[rec(b"REFR", 0x0100_0900, vec![])]).unwrap();
        let fo4 = Arc::new(Plugin::from_records("Fallout4.esm", &[], &[rec(b"REFR", 0x0000_0800, vec![])]).unwrap());
        let world = World::new(target, vec![fo4], None);
        for (fo76_source, expected) in [(true, Some(0x0100_0900)), (false, Some(0))] {
            let resolver = VmadResolver::new(&world, false, fo76_source);
            assert_eq!(resolver.replacement_for(0x0000_0900, false), expected, "fo76_source={fo76_source}");
            assert_eq!(resolver.replacement_for(0x0000_0800, false), None, "resolves in Fallout4.esm");
            assert_eq!(resolver.replacement_for(0x0100_0900, false), None, "resolves in the output");
            assert_eq!(resolver.replacement_for(0x0100_0A00, false), Some(0), "dangles");
        }
    }

    #[test]
    fn a_property_naming_the_player_keeps_it() {
        let fo4 = Arc::new(Plugin::from_records("Fallout4.esm", &[], &[]).unwrap());
        let target = Plugin::from_records("Out.esm", &["Fallout4.esm"], &[]).unwrap();
        let world = World::new(target, vec![fo4], None);
        for fo76_source in [true, false] {
            let resolver = VmadResolver::new(&world, false, fo76_source);
            assert_eq!(resolver.replacement_for(0x0000_0014, false), None, "fo76_source={fo76_source}");
            assert_eq!(resolver.replacement_for(0x0100_0014, false), Some(0x0000_0014), "unmapped source player");
            assert_eq!(resolver.replacement_for(0x0000_0015, false), Some(0), "other missing records still null");
        }
    }

    #[test]
    fn a_reserved_creature_is_kept_until_the_corpus_writes_it() {
        use conv_core::converter_ids::{ConverterIds, ConverterKey, Registry};
        let mut ids = ConverterIds::new(Arc::new(Registry::default()));
        for (kind, id) in [("NPC_.creature", 0xFF_FF94), ("RACE.creature", 0xFF_FF93)] {
            ids.resolve(&ConverterKey::new(kind, "fallout3.esm:02A171"), "FO3.esm", |_| false, || Some(id)).unwrap();
        }
        let fo4 = Arc::new(Plugin::from_records("Fallout4.esm", &[], &[]).unwrap());
        let target = Plugin::from_records("FO3.esm", &["Fallout4.esm"], &[]).unwrap();
        let world = World::new(target, vec![fo4], None).with_converter_ids(ids);
        let resolver = VmadResolver::new(&world, false, false);
        assert_eq!(resolver.replacement_for(0x01FF_FF94, false), None);
        assert_eq!(resolver.replacement_for(0x01FF_FF93, false), Some(0), "any other unwritten record still nulls");
    }

    #[test]
    fn source_hardcoded_actor_values_repoint_to_fallout4() {
        let fo4 = Arc::new(Plugin::from_records("Fallout4.esm", &[], &[]).unwrap());
        let target = Plugin::from_records("SeventySix.esm", &["Fallout4.esm"], &[]).unwrap();
        let world = World::new(target, vec![fo4], None);
        let resolver = VmadResolver::new(&world, false, true);
        assert_eq!(resolver.replacement_for(0x0100_02BC, false), Some(0x0000_02BC));
        assert_eq!(resolver.replacement_for(0x0100_0373, false), Some(0x0000_0373));
        assert_eq!(resolver.replacement_for(0x0100_032C, false), Some(0));
        assert_eq!(resolver.replacement_for(0x0100_0392, false), Some(0));
        assert_eq!(resolver.replacement_for(0x0000_02BC, false), None);
        assert_eq!(resolver.replacement_for(0x0000_032C, false), Some(0));
        assert_eq!(resolver.replacement_for(0x0100_035F, false), Some(0x0000_035F));
        assert_eq!(resolver.replacement_for(0x0100_0900, false), Some(0));
    }

    #[test]
    fn starfield_output_addressed_actor_values_null_instead_of_taking_fo4_slots() {
        let fo4 = Arc::new(Plugin::from_records("Fallout4.esm", &[], &[]).unwrap());
        let target = Plugin::from_records("Starfield.esm", &["Fallout4.esm"], &[rec(b"QUST", 0x0100_3000, vec![])]).unwrap();
        let world = World::new(target, vec![fo4], None);
        let mut resolver = VmadResolver::new(&world, false, false);
        resolver.repoint_output_actor_values = false;
        assert_eq!(resolver.replacement_for(0x0100_0313, false), Some(0));
        assert_eq!(resolver.replacement_for(0x0000_02BD, false), None, "mapper-seeded shared value");
        assert_eq!(resolver.replacement_for(0x0100_3448, false), Some(0), "unconverted Starfield record");
        assert_eq!(resolver.replacement_for(0x0100_3000, false), None);
    }
}

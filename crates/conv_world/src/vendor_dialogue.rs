//! "Synthesize Vendor Dialogue" (FO76 → FO4, post-copy). FO4 vendors trade through a "Let's trade" topic
//! running the vanilla `VendorInfoScript`; that topic ships in the companion `B21_VendorDialogue.esp`
//! gated on `GetInFaction(B21_VendorDialogueFaction)`. This stage adds that FACT to the output and enrolls
//! every NPC of a vendor faction (a FACT carrying `VENC`, the merchant container) at rank 0.
//!
//! Runs after "Repair Placed-Child Refs" finalizes `FACT.VENC`, with the source plugin already closed.

use conv_core::converter_ids::ConverterKey;
use conv_core::error::ConversionError;
use conv_core::engine::{Report, RuleFactory, RuleSet, RunContext, per_record};
use conv_core::plugin::{Rec, Sig, Sub};
use conv_core::world::{FormKey, World};
use rustc_hash::FxHashSet;

pub const FACTORY: RuleFactory = RuleFactory { name: "synthesize_vendor_dialogue", build };

pub const EDITOR_ID: &str = "B21_VendorDialogueFaction";
/// The synthetic source key the gate faction is mapped from (object id 0).
pub const SYNTH_PLUGIN: &str = "__synth_vendor_dialogue__";
const FACT: Sig = *b"FACT";
const NPC_: Sig = *b"NPC_";
const SNAM: Sig = *b"SNAM";
/// FO76 keeps FO4's `DialogueMerchantsFaction` id but none of the dialogue it gates. In FO4 it starts the
/// GenericMerchants greetings, voiced only for FO4's Boston and Rough voice types, so FO76 vendors spoke them silently.
const DIALOGUE_MERCHANTS_FACTION: u32 = 0x0792F2;

fn build(run: &RunContext<'_>) -> Result<Option<Box<dyn RuleSet>>, ConversionError> {
    Ok(crate::fo76_to_fo4(run).then(|| Box::new(Rules) as Box<dyn RuleSet>))
}

struct Rules;

impl RuleSet for Rules {
    fn run(&self, world: &mut World<'_>) -> Report {
        let mut report = Report::default();
        let vendors: FxHashSet<FormKey> = world
            .target_form_ids(&FACT)
            .into_iter()
            .filter(|raw| world.target_record(*raw).is_some_and(|r| r.has(b"VENC")))
            .map(|raw| world.target_key(raw))
            .collect();
        if vendors.is_empty() {
            return report;
        }
        let synth = FormKey { plugin: world.intern(SYNTH_PLUGIN), local: 0 };
        let gate = match world.allocate_keyed(synth, &ConverterKey::new("FACT.singleton", "B21_VendorDialogueFaction")) {
            Ok(gate) => gate,
            Err(error) => {
                report.fail(FACTORY.name, error.to_string());
                return report;
            }
        };
        let gate_raw = world.target_raw(gate).expect("the gate faction is allocated in the target");
        world.add(faction(gate_raw));
        report.added(FACTORY.name, 1);

        let merchants = FormKey { plugin: world.intern("Fallout4.esm"), local: DIALOGUE_MERCHANTS_FACTION };
        let enrolled = per_record(world, &[NPC_], |w, rec| enroll(w, rec, &vendors, merchants, gate, gate_raw));
        report.changed(FACTORY.name, enrolled);
        eprintln!(
            "[vendor_dialogue] vendor_factions={} gate_fact={:06X}@{} enrolled_npcs={enrolled}",
            vendors.len(),
            gate.local,
            world.name(gate)
        );
        report
    }
}

/// The gate FACT: `EDID` + `DATA` flags 0 (a plain, non-crime, NPC-visible faction), written as a new FO4
/// record (form version 131, no version-control info).
fn faction(form_id: u32) -> Rec {
    let mut edid = EDITOR_ID.as_bytes().to_vec();
    edid.push(0);
    let subs = vec![Sub { sig: *b"EDID", data: edid }, Sub { sig: *b"DATA", data: 0u32.to_le_bytes().to_vec() }];
    Rec { sig: FACT, form_id, flags: 0, version_control: 0, form_version: 131, version2: 0, subs }
}

/// `SNAM` is `faction` (FormID) + `rank` (+ padding).
fn snam_faction(world: &World<'_>, data: &[u8]) -> Option<FormKey> {
    let raw = u32::from_le_bytes(data.get(..4)?.try_into().ok()?);
    (raw != 0).then(|| world.target_key(raw))
}

/// Drops FO4's `DialogueMerchantsFaction`, then appends a copy of the NPC's first `SNAM` naming the gate faction
/// at rank 0, after its last `SNAM`.
fn enroll(
    world: &World<'_>,
    mut rec: Rec,
    vendors: &FxHashSet<FormKey>,
    merchants: FormKey,
    gate: FormKey,
    gate_raw: u32,
) -> Option<Rec> {
    let before = rec.subs.len();
    rec.subs.retain(|s| s.sig != SNAM || snam_faction(world, &s.data) != Some(merchants));
    let stripped = rec.subs.len() != before;
    let factions: Vec<FormKey> =
        rec.subs.iter().filter(|s| s.sig == SNAM).filter_map(|s| snam_faction(world, &s.data)).collect();
    if !factions.iter().any(|f| vendors.contains(f)) || factions.contains(&gate) {
        return stripped.then_some(rec);
    }
    let mut entry = rec.subs.iter().find(|s| s.sig == SNAM)?.clone();
    entry.data.fill(0);
    entry.data[..4].copy_from_slice(&gate_raw.to_le_bytes());
    let at = rec.subs.iter().rposition(|s| s.sig == SNAM).map_or(rec.subs.len(), |i| i + 1);
    rec.subs.insert(at, entry);
    Some(rec)
}

#[cfg(test)]
mod tests {
    use super::*;
    use conv_core::plugin::Plugin;

    fn rec(sig: Sig, form_id: u32, subs: Vec<Sub>) -> Rec {
        Rec { sig, form_id, flags: 0, version_control: 0, form_version: 131, version2: 0, subs }
    }

    fn snam(faction: u32, rank: u8) -> Sub {
        let mut data = faction.to_le_bytes().to_vec();
        data.extend([rank, 0xAA, 0xBB, 0xCC]);
        Sub { sig: SNAM, data }
    }

    #[test]
    fn adds_the_gate_and_enrolls_vendor_npcs_once() {
        let vendor = rec(FACT, 0x0100_0900, vec![Sub { sig: *b"VENC", data: vec![0; 4] }]);
        let other = rec(FACT, 0x0100_0901, vec![]);
        let seller = rec(NPC_, 0x0100_0A00, vec![snam(0x0100_0901, 3), snam(0x0100_0900, 1), Sub { sig: *b"TPLT", data: vec![0; 4] }]);
        let bystander = rec(NPC_, 0x0100_0A01, vec![snam(0x0100_0901, 0)]);
        let target = Plugin::from_records("Out.esm", &["Fallout4.esm"], &[vendor, other, seller, bystander]).unwrap();
        let mut world = World::new(target, Vec::new(), None);
        let report = Rules.run(&mut world);
        let output = world.into_output();
        assert_eq!((report.rules[0].added, report.rules[0].changed), (1, 1));
        let gate = &output.added[0];
        assert_eq!(gate.first(b"EDID"), Some(&b"B21_VendorDialogueFaction\0"[..]));
        assert_eq!(output.converter_ids.iter().map(|e| e.key.as_str()).collect::<Vec<_>>(), ["FACT.singleton|B21_VendorDialogueFaction"]);
        let npc = &output.changed[0];
        assert_eq!(npc.form_id, 0x0100_0A00);
        let sigs: Vec<Sig> = npc.subs.iter().map(|s| s.sig).collect();
        assert_eq!(sigs, [SNAM, SNAM, SNAM, *b"TPLT"]);
        let mut expected = gate.form_id.to_le_bytes().to_vec();
        expected.extend([0; 4]);
        assert_eq!(npc.subs[2].data, expected);
    }

    #[test]
    fn drops_fo4_dialogue_merchants_faction() {
        let vendor = rec(FACT, 0x0100_0900, vec![Sub { sig: *b"VENC", data: vec![0; 4] }]);
        let seller = rec(NPC_, 0x0100_0A00, vec![snam(0x0007_92F2, 0), snam(0x0100_0900, 1)]);
        let bystander = rec(NPC_, 0x0100_0A01, vec![snam(0x0007_92F2, 0), snam(0x0100_0901, 0)]);
        let target = Plugin::from_records("Out.esm", &["Fallout4.esm"], &[vendor, seller, bystander]).unwrap();
        let mut world = World::new(target, Vec::new(), None);
        Rules.run(&mut world);
        let output = world.into_output();
        let factions = |id: u32| -> Vec<u32> {
            let npc = output.changed.iter().find(|r| r.form_id == id).expect("changed");
            npc.subs.iter().filter(|s| s.sig == SNAM).map(|s| u32::from_le_bytes(s.data[..4].try_into().unwrap())).collect()
        };
        assert_eq!(factions(0x0100_0A00), [0x0100_0900, output.added[0].form_id]);
        assert_eq!(factions(0x0100_0A01), [0x0100_0901]);
    }
}

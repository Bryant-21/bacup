//! Adds an `Int[]` of local Scene object ids next to each radio station's track struct array (`songsData` ->
//! `songFormIDs`, ...). FO4 registers the converted SCEN records, but the struct-member Scene objects FO76
//! stores in `songsData[].Track` arrive unbound in the Papyrus VM; the station scripts resolve the int ids
//! instead. An int array already present is left alone, so the rule is idempotent.

use conv_core::error::ConversionError;
use conv_codecs::vmad::{Property, Value, Vmad};
use conv_codecs::{Blob, Game};

use conv_core::engine::{Report, RuleFactory, RuleSet, per_record};
use conv_core::world::World;

use super::OBJECT_ID;

pub const FACTORY: RuleFactory = RuleFactory { name: "repair_radio_scene_properties", build };

type TrackArray = (&'static [u8], &'static [u8], &'static [u8]);

const RADIO_SCRIPTS: &[(&[u8], &[TrackArray])] = &[
    (b"RadioGeneral_MasterScript", &[(b"songsData", b"Track", b"songFormIDs")]),
    (
        b"RadioDramaRadio_MasterScript",
        &[
            (b"songsData", b"trackScene", b"songFormIDs"),
            (b"dramasData", b"trackScene", b"dramaFormIDs"),
            (b"commercialsData", b"trackScene", b"commercialFormIDs"),
        ],
    ),
];

fn build(run: &conv_core::engine::RunContext<'_>) -> Result<Option<Box<dyn RuleSet>>, ConversionError> {
    Ok(crate::family::targets_fo4(run).then(|| Box::new(Rules) as Box<dyn RuleSet>))
}

struct Rules;

impl RuleSet for Rules {
    fn needs_mapper(&self) -> bool { false }

    fn run(&self, world: &mut World) -> Report {
        let own = world.target.own_index();
        let changed = per_record(world, &[*b"QUST"], |_, mut rec| {
            let mut any = false;
            for sub in rec.subs.iter_mut().filter(|s| s.sig == *b"VMAD") {
                let mut blob = Blob::<Vmad>::decode(&sub.data, (Game::Fo4, *b"QUST"));
                if blob.typed_mut().is_some_and(|vmad| repair(vmad, own)) {
                    sub.data = blob.encode();
                    any = true;
                }
            }
            any.then_some(rec)
        });
        let mut report = Report::default();
        report.changed(FACTORY.name, changed);
        report
    }
}

fn repair(vmad: &mut Vmad, own: u32) -> bool {
    let mut any = false;
    for script in &mut vmad.scripts {
        let Some((_, arrays)) = RADIO_SCRIPTS.iter().find(|(name, _)| script.name.eq_ignore_ascii_case(name)) else {
            continue;
        };
        let mut collected = Vec::new();
        let mut present = Vec::new();
        for property in &script.properties {
            if let Some(slot) = arrays.iter().position(|a| property.name.eq_ignore_ascii_case(a.0)) {
                if let Value::StructArray(rows) = &property.value {
                    collected.push((slot, rows.iter().map(|row| track_id(row, arrays[slot].1, own)).collect()));
                }
            } else if let Some(slot) = arrays.iter().position(|a| property.name.eq_ignore_ascii_case(a.2)) {
                present.push(slot);
            }
        }
        for (slot, ids) in collected {
            if !present.contains(&slot) {
                script.properties.push(Property { name: arrays[slot].2.to_vec(), flags: 1, value: Value::IntArray(ids) });
                any = true;
            }
        }
    }
    any
}

fn track_id(row: &[conv_codecs::vmad::Member], member: &[u8], own: u32) -> i32 {
    let mut id = 0;
    for m in row.iter().filter(|m| m.name.eq_ignore_ascii_case(member)) {
        if let Value::Object(object) = m.value
            && object.form_id >> 24 == own
        {
            id = (object.form_id & OBJECT_ID) as i32;
        }
    }
    id
}

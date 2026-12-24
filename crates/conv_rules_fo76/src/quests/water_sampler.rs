//! RSVP01 water samples: FO76 collects a sample by activating a well pump with the testing kit while the
//! quest waits for it. Builds `B21_RSVP01WaterSamplePerk` from Fallout4.esm's fill-water perk (`249F55`) with
//! the activation gated on the quest, and binds `B21:RSVP01WaterSampleQuest` to the quest.

use conv_core::converter_ids::ConverterKey;
use conv_core::error::ConversionError;
use conv_codecs::vmad::{Object, Tail, Value, Vmad};
use conv_codecs::{Codec, Game};

use conv_core::engine::{Report, RuleFactory, RuleSet};
use conv_core::plugin::{Rec, Sub};
use conv_core::strings::Kind;
use conv_core::world::{FormKey, World};

use super::common::as_new;
use super::quest_script::{Attach, attach, emitted_target_form, object, property, script};

pub const FACTORY: RuleFactory = RuleFactory { name: "attach_fo76_water_sampler", build };

const PERK_EID: &str = "B21_RSVP01WaterSamplePerk";
const PERK_SCRIPT: &str = "B21:RSVP01WaterSamplePerk";
const QUEST_SCRIPT: &str = "B21:RSVP01WaterSampleQuest";
const SAMPLE_QUEST: u32 = 0x3B32DC;
const FILL_WATER_PERK: u32 = 0x249F55;
const PERK_LSTRINGS: &[(&[u8; 4], &[u8; 4])] = &[(b"PERK", b"FULL"), (b"PERK", b"DESC")];
const BUTTON_LABEL: &str = "Collect water sample";

fn build(run: &conv_core::engine::RunContext<'_>) -> Result<Option<Box<dyn RuleSet>>, ConversionError> {
    let (source_game, target_game) = (run.source_game, run.target_game);
    Ok((source_game == "fo76" && target_game == "fo4").then(|| Box::new(Rules) as Box<dyn RuleSet>))
}

struct Rules;

impl RuleSet for Rules {
    fn run(&self, world: &mut World) -> Report {
        let mut report = Report::default();
        if let Err(message) = sample(world, &mut report) {
            report.warn(FACTORY.name, format!("RSVP01 water sampler: {message}"));
        }
        report
    }
}

fn sample(world: &mut World, report: &mut Report) -> Result<(), ConversionError> {
    let Some(source) = world.source.as_ref() else { return Ok(()) };
    let own = source.own_index() << 24;
    let source_form = |world: &World, local: u32| world.source_key(own | local);
    let Some(quest) = emitted_target_form(world, source_form(world, SAMPLE_QUEST)) else { return Ok(()) };
    let mut properties = Vec::new();
    let mut kit = None;
    for (name, local) in [("SampleQuest", SAMPLE_QUEST), ("TestingKit", 0x3B56EB), ("WaterDirty", 0x00EE1D)] {
        let target = emitted_target_form(world, source_form(world, local)).ok_or(ConversionError::Missing(format!("missing {name}")))?;
        if name == "TestingKit" {
            kit = Some(target);
        }
        properties.push(property(name, Value::Object(object(world, Some(target)).ok_or(ConversionError::InvalidData(format!("cannot encode {name}")))?)));
    }
    for (name, alias) in [("WellPump01", 74), ("WellPump02", 75)] {
        let pump = Object { alias, ..object(world, Some(quest)).ok_or(ConversionError::InvalidData("cannot encode pump alias".into()))? };
        properties.push(property(name, Value::Object(pump)));
    }
    let fallout4 = world.target.masters.iter().position(|m| m.eq_ignore_ascii_case("Fallout4.esm")).ok_or(ConversionError::Missing("missing Fallout4.esm".into()))?;
    let donor_raw = (world.masters[fallout4].own_index() << 24) | FILL_WATER_PERK;
    let donor = world.masters[fallout4].read(donor_raw).ok_or(ConversionError::Missing("missing fill-water perk".into()))?;
    let quest_raw = world.target_raw(quest).ok_or(ConversionError::InvalidData("cannot encode quest".into()))?;
    let kit_raw = world.target_raw(kit.expect("set above")).ok_or(ConversionError::InvalidData("cannot encode testing kit".into()))?;
    let synthetic = FormKey { plugin: world.intern(PERK_EID), local: 1 };
    let perk_key = world.allocate_keyed(synthetic, &ConverterKey::new("PERK.singleton", PERK_EID))?;
    let perk_raw = world.target_raw(perk_key).ok_or(ConversionError::InvalidData("cannot encode perk".into()))?;
    let vmad = Vmad { game: Game::Fo4, version: 6, object_format: 2, scripts: vec![script(PERK_SCRIPT, properties)], tail: Tail::None };
    let perk = sampler_perk(donor, perk_raw, vmad.encode(), quest_raw, kit_raw)?;
    let mut perk = as_new(world, perk, PERK_LSTRINGS);
    set_button_labels(world, &mut perk);
    if world.target_record(perk_raw).is_some() {
        world.commit(vec![perk]);
        report.changed(FACTORY.name, 1);
    } else {
        world.add(perk);
        report.added(FACTORY.name, 1);
    }
    let quest_script = script(QUEST_SCRIPT, vec![property("SamplePerk", Value::Object(object(world, Some(perk_key)).ok_or("cannot encode sample perk")?))]);
    let mut quest_rec = world.target_record(quest_raw).ok_or(ConversionError::Missing("missing quest".into()))?;
    match attach(&mut quest_rec, quest_script) {
        Some(Attach::Changed) => {
            world.commit(vec![quest_rec]);
            report.changed(FACTORY.name, 1);
        }
        Some(Attach::AlreadyPresent) => {}
        _ => return Err(ConversionError::InvalidData("quest binding failed".into())),
    }
    Ok(())
}

fn sampler_perk(mut donor: Rec, form_id: u32, vmad: Vec<u8>, quest: u32, kit: u32) -> Result<Rec, ConversionError> {
    let tabs: Vec<usize> = donor.subs.iter().enumerate().filter(|(_, s)| s.sig == *b"PRKC").map(|(i, _)| i).collect();
    if tabs.len() != 2 || donor.subs[tabs[0]].data != [0] || donor.subs[tabs[1]].data != [1] {
        return Err(ConversionError::InvalidData("unexpected fill-water perk condition tabs".into()));
    }
    donor.subs.splice(
        tabs[0] + 1..tabs[1],
        [
            condition(56, quest, 0, 1.0, 0),
            condition(59, quest, 600, 1.0, 0),
            condition(59, quest, 605, 0.0, 0),
            condition(58, quest, 0, 700.0, 128),
            condition(47, kit, 0, 1.0, 96),
        ],
    );
    donor.form_id = form_id;
    for sub in &mut donor.subs {
        match &sub.sig {
            b"EDID" => sub.data = [PERK_EID.as_bytes(), &[0]].concat(),
            b"VMAD" => sub.data = vmad.clone(),
            _ => {}
        }
    }
    Ok(donor)
}

fn set_button_labels(world: &mut World, perk: &mut Rec) {
    let label = match world.strings_mut() {
        Some(strings) => {
            let kind = Kind::for_field(b"PERK", b"EPF2");
            strings.id_for_text(BUTTON_LABEL, kind).unwrap_or_else(|| strings.allocate(BUTTON_LABEL, kind)).to_le_bytes().to_vec()
        }
        None => [BUTTON_LABEL.as_bytes(), &[0]].concat(),
    };
    for sub in perk.subs.iter_mut().filter(|s| s.sig == *b"EPF2") {
        sub.data = label.clone();
    }
}

fn condition(function: u16, parameter: u32, stage: u32, comparison: f32, flags: u8) -> Sub {
    let mut data = vec![0; 32];
    data[0] = flags;
    data[4..8].copy_from_slice(&comparison.to_le_bytes());
    data[8..10].copy_from_slice(&function.to_le_bytes());
    data[12..16].copy_from_slice(&parameter.to_le_bytes());
    data[16..20].copy_from_slice(&stage.to_le_bytes());
    data[28..32].copy_from_slice(&(-1_i32).to_le_bytes());
    Sub { sig: *b"CTDA", data }
}

//! Attaches quest fragments that handle events or are called through a quest cast.
//!
//! FO4 runs a fragment whose VMAD header names the script on a throwaway object (`GameVM::DispatchFragment`),
//! so events, timers and registrations of that script are lost, and a cast from a quest cannot resolve that
//! temporary object either. When the header names another script than the rows, the rows run on the instance in the
//! quest's script list. The header can't stay empty: the Creation Kit crashes on a quest with fragments and no header
//! script.

use conv_codecs::vmad::{Fragments, Script, Tail, Vmad};
use conv_core::engine::{Report, RuleFactory, RuleSet};
use conv_core::error::ConversionError;
use conv_core::plugin::Rec;
use conv_core::world::World;

use super::vmad_refs::edit_vmad;

pub const FACTORY: RuleFactory = RuleFactory { name: "bind_event_quest_fragment_scripts", build };

const NAMESPACE: &str = "fragments:quests:";

const HEADER_SCRIPT: &str = "B21:QuestFragments";

#[rustfmt::skip]
pub const EVENT_QUEST_FRAGMENT_SCRIPTS: &[&str] = &[
    "qf_ac_mq02_stage_006f0128",
    "qf_ac_mq04_sins_006f7be3",
    "qf_ac_sq01_hellseagles_0073bafc",
    "qf_ac_sq_pointerquest_00748e5d",
    "qf_bos01_00052c77",
    "qf_bos02_0004e89c",
    "qf_bos03_000183ca",
    "qf_bosr02_000044d0",
    "qf_bosz03_0031307f",
    "qf_bosz04_00065dfe",
    "qf_bs01_arms_005cb547",
    "qf_bs01_dialogue_putnamboys__005dc0e0",
    "qf_bs01_dialogue_putnamfamil_005dc0df",
    "qf_bs01_fieldtesting_005c70cd",
    "qf_bs01_fortatlasdungeon01_m_005ef38c",
    "qf_bs01_invention_005b79eb",
    "qf_bs01_leonepointer_misc_005e65f1",
    "qf_bs01_mq00_breadcrumb_005ead3c",
    "qf_bs01_mq00_breadcrumb_onin_005eecb8",
    "qf_bs01_mq06a_raiders_005d2aff",
    "qf_bs01_mq06b_settlers_005d1f89",
    "qf_bs01_mq07_over_005dc4fe",
    "qf_bs01_mq08_defense_005d951e",
    "qf_bs01_newbrothers_005c70cc",
    "qf_bs02_mq01_penance_onconne_00606c1c",
    "qf_bs02_mq02_missing_005f56c4_1",
    "qf_bs02_mq03_blue_005f5e1a",
    "qf_bs02_mq04_conscience_005f3cf5",
    "qf_burn_e02_sinkhole_0080bfd0",
    "qf_burn_mq03_rustkingmid_00838038",
    "qf_burn_quest_pe_007f1e8a",
    "qf_burn_re_travel_travelling_0081acb0",
    "qf_burn_sq01_007df76b",
    "qf_burn_sq04_visions_007f1922",
    "qf_cb04_mayor_002a93f5",
    "qf_cb06_asam_0034608a",
    "qf_cbz03_deputy_00116532",
    "qf_cbz09_census_0052808b",
    "qf_cbz13_robots_0052bdf7",
    "qf_comp_astronaut_initial_0054eb40",
    "qf_d01c_misc_pompy_00536d7f",
    "qf_d01c_misc_treadly_00536d80",
    "qf_e05_radiation_00562877",
    "qf_e08a_moonshine_006216da",
    "qf_e08b_evictionnotice_006431ce",
    "qf_e09c_lovetunnel_0065b0a8",
    "qf_e09d_gwws_0065e071",
    "qf_en05_basic_0008c87f",
    "qf_en05_combatcourse_00052a62",
    "qf_farmrobot01_0000ffed",
    "qf_ff11_raid_002d64ee",
    "qf_ffz11_pack_00095360",
    "qf_ffz16_swatter_00029183",
    "qf_ffz17_teatime_0004a357",
    "qf_fishing_mq01_casting_007acb4c",
    "qf_fs01_mq_warn_00002315",
    "qf_fs02_mq_reassembly_004e0719",
    "qf_fs03_mq_fruition_00012566",
    "qf_gq_workshopdefendnew_003aa534",
    "qf_houseofscares_questrestar_004f82bd",
    "qf_lc129_pumpkin_grenade_que_00137931",
    "qf_moon_sq06_vera_0069f2c7",
    "qf_mtn_mq_missing_003a5fa0",
    "qf_mtnl01_raiders_00045a40",
    "qf_mtnm01_mayhem_0009732e",
    "qf_mtns01_intro_00031163",
    "qf_mtns05_voices_000043a2",
    "qf_mtr04_games_001ed40a",
    "qf_mtr05_mother_0006a379",
    "qf_mtr06_brigade_0003363b",
    "qf_npe_dq01_bettertomorrow_006fd072",
    "qf_nuke_launchcardpatrol_003e133f_1",
    "qf_re_scene_jp02_0055c541",
    "qf_re_scenekmk02_0012bd5f",
    "qf_re_scenets02_gq_00430010",
    "qf_rs01a_contact_003c4c22",
    "qf_rs01b_contact_003c4c23",
    "qf_rs03_inoculation_0022730f",
    "qf_rtsv_sq01_cosmo_008abb19",
    "qf_sdow_mq01_bodies_008f15c1",
    "qf_sdow_mq04_infestations_008f15c2",
    "qf_sfz04_waste_00124487",
    "qf_sq_workshopvertibirdfind_00245337",
    "qf_storm_mq02_intropt1_00734c6b",
    "qf_tw003_0010e200",
    "qf_tw010_0023c7f3",
    "qf_tw043patrol_0005a243",
    "qf_twz01_0000418b",
    "qf_twz05_0025c090",
    "qf_twz07_0025c0f4",
    "qf_twz11_0015b1e2",
    "qf_w05_community_raiderfishc_005a4f49",
    "qf_w05_mq_001p_wayward_00405e14",
    "qf_w05_mq_004p_crane_0041c976",
    "qf_w05_mqs_203p_0040571c",
    "qf_xpd_hubre_takephoto_nosur_006454df",
    "qf_xpd_pitt01_006274ec",
];

pub const CAST_QUEST_FRAGMENT_SCRIPTS: &[&str] = &[
    "qf_bs02_mq01_penance_005f38f1",
    "qf_lc184_westtekmisc_0050e622",
    "qf_mtr11_delve_002b7c4d",
    "qf_p01a_nukashine_0047a44d",
    "qf_sfm04_organic_0010ae02",
    "qf_w05_dialoguethewayward_0040f5bf",
];

fn build(run: &conv_core::engine::RunContext<'_>) -> Result<Option<Box<dyn RuleSet>>, ConversionError> {
    Ok(run.is_pair("fo76", "fo4").then(|| Box::new(Rules) as Box<dyn RuleSet>))
}

struct Rules;

impl RuleSet for Rules {
    fn run(&self, world: &mut World) -> Report {
        let mut report = Report::default();
        let changed: Vec<Rec> = world
            .target_form_ids(b"QUST")
            .into_iter()
            .filter_map(|raw| {
                let mut rec = world.target_record(raw)?;
                bind(&mut rec).then_some(rec)
            })
            .collect();
        report.changed(FACTORY.name, changed.len());
        world.commit(changed);
        report
    }
}

fn bind(rec: &mut Rec) -> bool {
    let mut changed = false;
    for sub in rec.subs.iter_mut().filter(|s| s.sig == *b"VMAD") {
        changed |= edit_vmad(&mut sub.data, *b"QUST", move_header_script);
    }
    changed
}

fn move_header_script(vmad: &mut Vmad) -> bool {
    let Tail::Fragments(Fragments::Quest(block)) = &mut vmad.tail else { return false };
    let name = String::from_utf8_lossy(&block.script.name).to_ascii_lowercase();
    let listed = name.strip_prefix(NAMESPACE).is_some_and(|n| {
        EVENT_QUEST_FRAGMENT_SCRIPTS.contains(&n) || CAST_QUEST_FRAGMENT_SCRIPTS.contains(&n)
    });
    if !listed || vmad.scripts.iter().any(|s| s.name.eq_ignore_ascii_case(&block.script.name)) {
        return false;
    }
    let header = Script { name: HEADER_SCRIPT.into(), flags: 0, properties: Vec::new() };
    vmad.scripts.push(std::mem::replace(&mut block.script, header));
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use conv_codecs::vmad::{Property, QuestFragment, QuestFragments, Value};
    use conv_codecs::{Codec, Game};
    use conv_core::plugin::Sub;

    fn quest(script_name: &str) -> Rec {
        let name = script_name.as_bytes().to_vec();
        let properties = vec![Property { name: b"pCount".to_vec(), flags: 1, value: Value::Int(7) }];
        let fragments = vec![QuestFragment { stage: 10, unknown: 0, stage_index: 0, unknown1: 2, script_name: name.clone(), fragment_name: b"Fragment_Stage_0010_Item_00".to_vec() }];
        let block = QuestFragments { version: 4, script: Script { name, flags: 0, properties }, fragments, aliases: Vec::new() };
        let vmad = Vmad { game: Game::Fo4, version: 6, object_format: 2, scripts: Vec::new(), tail: Tail::Fragments(Fragments::Quest(block)) };
        Rec { sig: *b"QUST", form_id: 0x0100_0800, flags: 0, version_control: 0, form_version: 131, version2: 0, subs: vec![Sub { sig: *b"VMAD", data: vmad.encode() }] }
    }

    fn vmad(rec: &Rec) -> Vmad {
        Vmad::parse(&rec.subs[0].data, (Game::Fo4, *b"QUST")).unwrap()
    }

    #[test]
    fn event_fragment_script_moves_to_the_quest_script_list() {
        let name = "Fragments:Quests:QF_NPE_DQ01_BetterTomorrow_006FD072";
        let mut rec = quest(name);
        let before = vmad(&rec);
        assert!(bind(&mut rec));

        let after = vmad(&rec);
        let (Tail::Fragments(Fragments::Quest(old)), Tail::Fragments(Fragments::Quest(new))) = (&before.tail, &after.tail) else { panic!("{:?}", after.tail) };
        assert_eq!(after.scripts, [old.script.clone()]);
        assert_eq!(new.script, Script { name: HEADER_SCRIPT.into(), flags: 0, properties: Vec::new() });
        assert_eq!(new.version, 4);
        assert_eq!(new.fragments, old.fragments);
        assert!(!bind(&mut rec));
    }

    #[test]
    fn caller_can_resolve_fragment_script_without_events() {
        let name = "Fragments:Quests:QF_P01A_Nukashine_0047A44D";
        let mut rec = quest(name);
        assert!(bind(&mut rec));
        let after = vmad(&rec);
        assert_eq!(after.scripts[0].name, name.as_bytes());
        assert_eq!(after.scripts[0].properties.len(), 1);
        assert!(!bind(&mut rec));
    }
}

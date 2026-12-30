use super::*;
use conv_core::plugin::{Rec, Sub};

/// A real DOOR `DOSH` event GUID: the text form and its stored byte order.
const DOOR_GUID: &str = "{CF377CC1-0B61-4930-9E09-C2D8CDBEA33C}";
const DOOR_GUID_BYTES: [u8; 16] = [0x30, 0x49, 0x61, 0x0B, 0xC1, 0x7C, 0x37, 0xCF, 0x3C, 0xA3, 0xBE, 0xCD, 0xD8, 0xC2, 0x09, 0x9E];
const LOOP_GUID: &str = "{11111111-0000-0000-0000-000000000001}";
const MUSIC_GUID: &str = "{11111111-0000-0000-0000-000000000002}";
const SWITCH_GUID: &str = "{11111111-0000-0000-0000-000000000003}";
const POSTER_GUID: &str = "{11111111-0000-0000-0000-000000000004}";
const STOP_GUID: &str = "{11111111-0000-0000-0000-000000000005}";

fn guid(s: &str) -> [u8; 16] {
    guid_string_to_bytes(s).unwrap()
}

fn file(id: u32, short: &str) -> String {
    let path = if short.starts_with("Metallic") { format!("Plugins\\\\iZotope\\\\{short}") } else { format!("SFX\\\\{short}") };
    format!(r#"{{"Id":"{id}","Language":"SFX","ShortName":"{short}","Path":"{path}"}}"#)
}

/// A soundbanksinfo.json in Starfield's shape: a one-shot with an IR plugin file, a loop, a music track, a switch, a posting event and a stop event.
fn catalog_json() -> String {
    format!(
        r#"{{"SoundBanksInfo":{{"SoundBanks":[
  {{"ShortName":"Starfield_DRS","IncludedEvents":[
    {{"Id":"3737223132","Name":"DRS_Door_Open","GUID":"{DOOR_GUID}","MaxAttenuation":"20.","DurationType":"OneShot",
      "ReferencedStreamedFiles":[{a},{b}],"ExcludedMemoryFiles":[{ir}]}},
    {{"Id":"9","Name":"DRS_Door_Stop","GUID":"{STOP_GUID}","DurationType":"OneShot"}}
  ]}},
  {{"ShortName":"Starfield_AMB","IncludedEvents":[
    {{"Id":"1","Name":"AMB_Vent_LP","GUID":"{LOOP_GUID}","MaxAttenuation":"15.","DurationType":"Infinite","ReferencedStreamedFiles":[{c}]}},
    {{"Id":"2","Name":"AMB_Switch","GUID":"{SWITCH_GUID}","DurationType":"OneShot","ReferencedStreamedFiles":[{d},{e},{f}],
      "SwitchContainers":[{{"SwitchValue":"{{A}}","Media":[{{"Id":"40"}}]}},{{"SwitchValue":"{{B}}","Media":[{{"Id":"50"}}]}}],
      "DefaultSwitchValue":"{{B}}"}},
    {{"Id":"3","Name":"AMB_Poster","GUID":"{POSTER_GUID}","DurationType":"OneShot","ReferencedStreamedFiles":[{g}],
      "ActionPostEvent":[{{"Id":"1","Name":"AMB_Vent_LP","GUID":"{LOOP_GUID}"}}]}}
  ]}},
  {{"ShortName":"Starfield_MUS","IncludedEvents":[
    {{"Id":"4","Name":"MUS_Explore_01","GUID":"{MUSIC_GUID}","DurationType":"Infinite","ReferencedStreamedFiles":[{h}]}}
  ]}}
]}}}}"#,
        a = file(10, "DRS\\\\Door\\\\DRS_Door_Open_01.wav"),
        b = file(11, "DRS\\\\Door\\\\DRS_Door_Open_02.wav"),
        ir = file(99, "Metallic Hall.wav"),
        c = file(30, "AMB\\\\Vent_LP.wav"),
        d = file(40, "AMB\\\\Switch_A.wav"),
        e = file(50, "AMB\\\\Switch_B.wav"),
        f = file(60, "AMB\\\\Switch_Any.wav"),
        g = file(70, "AMB\\\\Poster.wav"),
        h = file(80, "MUS\\\\Explore_01.wav"),
    )
}

fn catalog() -> WwiseCatalog {
    WwiseCatalog::parse(&catalog_json()).unwrap()
}

fn ids(event: &Event) -> Vec<u32> {
    event.media.iter().map(|m| m.id).collect()
}

#[test]
fn esm_guid_bytes_resolve_to_the_manifest_event() {
    assert_eq!(guid(DOOR_GUID), DOOR_GUID_BYTES);
    let cat = catalog();
    let door = &cat.events[&DOOR_GUID_BYTES];
    assert_eq!(door.name, "DRS_Door_Open");
    assert_eq!(ids(door), [10, 11], "IR plugin media are not sounds");
    assert_eq!(door.media[0].short_name, "DRS\\Door\\DRS_Door_Open_01.wav");
    assert_eq!(door.max_attenuation, Some(20.0));
    assert!(!door.looping);
    assert!(cat.events[&guid(LOOP_GUID)].looping);
    assert!(cat.events[&guid(STOP_GUID)].media.is_empty());
}

#[test]
fn switches_keep_the_default_value_and_posted_events_join() {
    let cat = catalog();
    assert_eq!(ids(&cat.events[&guid(SWITCH_GUID)]), [50, 60]);
    assert_eq!(cat.events[&guid(SWITCH_GUID)].media.iter().map(|m| m.switched).collect::<Vec<_>>(), [true, false]);
    assert_eq!(ids(&cat.events[&guid(POSTER_GUID)]), [70, 30]);
}

#[test]
fn creation_bank_files_join_the_catalog() {
    const JUMP_GUID: &str = "{77B04001-6B81-4599-A494-76821DDDDFC5}";
    let creation = format!(
        r#"{{"SoundBanksInfo":{{"SoundBanks":[{{"ShortName":"SFBGS00D","IncludedEvents":[
    {{"Id":"5","Name":"SFBGS00D_VEH_Moon_Jumper_BoostJump_Play","GUID":"{JUMP_GUID}","DurationType":"OneShot","ReferencedStreamedFiles":[{a}]}},
    {{"Id":"6","Name":"DRS_Door_Open","GUID":"{DOOR_GUID}","DurationType":"OneShot","ReferencedStreamedFiles":[{b}]}}
]}}]}}}}"#,
        a = file(90, "VEH\\\\Jump.wav"),
        b = file(91, "DRS\\\\Other.wav"),
    );
    let cat = WwiseCatalog::parse_all(&[&catalog_json(), &creation]).unwrap();
    assert_eq!(cat.guid_of("SFBGS00D_VEH_Moon_Jumper_BoostJump_Play"), Some(guid(JUMP_GUID)));
    assert_eq!(ids(&cat.events[&guid(JUMP_GUID)]), [90]);
    assert_eq!(ids(&cat.events[&DOOR_GUID_BYTES]), [10, 11]);
}

#[test]
fn endless_events_of_spaced_one_shots_repeat_and_beds_drop_their_sweeteners() {
    use crate::wwise::hirc::tests::{bank, container, object};
    use crate::wwise::hirc::HIRC_SOUND;
    let mut hirc = HircIndex::default();
    hirc.add_bank(&bank(&[
        container(10, 0, 0, [10_000.0, -2_500.0, 7_500.0], 3, 0x1A, &[1001, 1002]),
        container(20, 0, 0, [5_000.0, -5_000.0, 3_000.0], 3, 0x1A, &[1003]),
        object(HIRC_SOUND, 1001, 10, Some(1)),
        object(HIRC_SOUND, 1002, 10, Some(2)),
        object(HIRC_SOUND, 1003, 20, Some(3)),
        object(HIRC_SOUND, 1004, 0, Some(4)),
    ]))
    .unwrap();
    hirc.resolve_schedules();
    let media = |id: u32| Media { id, short_name: format!("AMB\\{id}.wav"), switched: false };
    let event = |looping, ids: &[u32]| Event { name: String::new(), bank: "Starfield_AMB".into(), looping, repeat: None, max_attenuation: None, media: ids.iter().copied().map(media).collect() };
    let mut cat = WwiseCatalog::default();
    cat.events.insert([1; 16], event(true, &[1, 2, 3]));
    cat.events.insert([2; 16], event(true, &[4, 3]));
    cat.events.insert([3; 16], event(true, &[4]));
    cat.events.insert([4; 16], event(false, &[1]));
    assert_eq!(cat.apply_repeat_delays(&hirc), 2);
    let groans = &cat.events[&[1; 16]];
    assert_eq!((groans.looping, groans.repeat, ids(groans)), (false, Some((0.0, 17.5)), vec![1, 2, 3]), "the widest gap");
    let debris = &cat.events[&[2; 16]];
    assert_eq!((debris.looping, debris.repeat, ids(debris)), (true, None, vec![4]), "the bed alone");
    assert!(cat.events[&[3; 16]].looping && cat.events[&[3; 16]].repeat.is_none());
    assert_eq!(cat.events[&[4; 16]].repeat, None, "one-shots are not touched");
}

#[test]
fn kssm_fire_loops_of_several_shots_play_per_shot_without_trigger_sweeteners() {
    let media = |id: u32, switched| Media { id, short_name: format!("WPN\\Shot_{id}.wav"), switched };
    let event = |media: Vec<Media>| Event { name: String::new(), bank: "Starfield_WPN".into(), looping: true, repeat: None, max_attenuation: None, media };
    let mut cat = WwiseCatalog::default();
    cat.events.insert([1; 16], event(vec![media(1, false), media(2, false), media(3, false), media(4, true)]));
    cat.events.insert([2; 16], event(vec![media(5, false), media(6, false)]));
    cat.events.insert([3; 16], event(vec![media(7, false)]));
    cat.events.insert([4; 16], event(vec![media(8, false), media(9, false)]));
    cat.events.insert([5; 16], event(vec![media(10, false), media(11, false)]));
    let key = |n: u8| SoundKey { guid: [n; 16], ambience: false };
    let kssm = |primary, tail| Kssm { form_id: 0, editor_id: String::new(), primary: key(primary), keywords: Vec::new(), reverbs: vec![(0, key(tail))] };
    assert_eq!(cat.apply_fire_one_shots(&[kssm(1, 2), kssm(3, 4)]), 2);
    assert_eq!((ids(&cat.events[&[1; 16]]), cat.events[&[1; 16]].looping), (vec![1, 2, 3], false), "one shot per weaponFire, no trigger press");
    assert!(!cat.events[&[2; 16]].looping, "a one-shot primary's tails are one-shots");
    assert!(cat.events[&[3; 16]].looping && cat.events[&[4; 16]].looping, "a single seamless loop keeps FO4's per-burst loop");
    assert!(cat.events[&[5; 16]].looping, "no KSSM plays it");
}

#[test]
fn kssm_fire_events_drop_trigger_and_low_ammo_layers_beside_the_shots() {
    let media = |id: u32, name: &str| Media { id, short_name: format!("WPN\\Hand\\Rifle\\AA99\\{name}.wav"), switched: false };
    let event = |media: Vec<Media>| Event { name: String::new(), bank: "Starfield_WPN".into(), looping: false, repeat: None, max_attenuation: None, media };
    let mut cat = WwiseCatalog::default();
    let semi = ["WPN_Hand_Rifle_AA99_Fire_PC_01", "WPN_Hand_Rifle_AA99_Trigger_Release_01", "WPN_Hand_Rifle_AA99_Trigger_Press_01", "WPN_Hand_Rifle_AA99_Fire_PC_02", "WPN_LowAmmo_Rifle_Mechanical_03"];
    cat.events.insert([1; 16], event(semi.iter().enumerate().map(|(i, n)| media(i as u32 + 1, n)).collect()));
    cat.events.insert([2; 16], event(vec![media(9, "WPN_Cutter_Fire_Trigger_Press_Player_01")]));
    let key = |n: u8| SoundKey { guid: [n; 16], ambience: false };
    let kssm = |primary| Kssm { form_id: 0, editor_id: String::new(), primary: key(primary), keywords: Vec::new(), reverbs: Vec::new() };
    assert_eq!(cat.apply_fire_one_shots(&[kssm(1), kssm(2)]), 1);
    assert_eq!(ids(&cat.events[&[1; 16]]), vec![1, 4], "only the shots");
    assert_eq!(ids(&cat.events[&[2; 16]]), vec![9], "an event of nothing else keeps it");
}

fn rec(sig: &[u8; 4], form_id: u32, subs: Vec<(&[u8; 4], Vec<u8>)>) -> Rec {
    Rec { sig: *sig, form_id, flags: 0, version_control: 0, form_version: 0, version2: 0, subs: subs.into_iter().map(|(sig, data)| Sub { sig: *sig, data }).collect() }
}

fn sound_ref(g: &str) -> Vec<u8> {
    let mut v = guid(g).to_vec();
    v.resize(40, 0);
    v
}

#[test]
fn uses_cover_fields_aspc_ambience_sets_and_music_tracks() {
    let mut enit = vec![0u8; 16];
    enit.extend(sound_ref(DOOR_GUID));
    let records = [
        rec(b"DOOR", 0x0100, vec![(b"EDID", b"Door\0".to_vec()), (b"DOSH", sound_ref(DOOR_GUID)), (b"DCSH", sound_ref(STOP_GUID))]),
        rec(b"ALCH", 0x0101, vec![(b"ENIT", enit)]),
        rec(b"AMBS", 0x0200, vec![(b"ASAE", sound_ref(SWITCH_GUID)), (b"ASAE", sound_ref(LOOP_GUID))]),
        rec(b"ASPC", 0x0300, vec![(b"ASLS", vec![0; 40]), (b"AAMB", 0x0200u32.to_le_bytes().to_vec())]),
        rec(b"MUST", 0x0400, vec![(b"CNAM", b"SingleTrack\0".to_vec()), (b"MTSH", sound_ref(MUSIC_GUID))]),
    ];
    let plugin = Plugin::from_records("Starfield.esm", &[], &records).unwrap();
    let uses = collect_uses(&plugin, &catalog());
    let door = SoundKey { guid: DOOR_GUID_BYTES, ambience: false };
    assert!(uses.contains(&Use::Field { sig: *b"DOOR", form_id: 0x0100, slot: Slot::Form(b"SNAM"), sound: door }));
    assert!(!uses.iter().any(|u| matches!(u, Use::Field { slot: Slot::Form(b"ANAM"), .. })), "a stop event without media wires nothing");
    assert!(uses.contains(&Use::Field { sig: *b"ALCH", form_id: 0x0101, slot: Slot::StructField(b"ENIT", "sound_consume", 16), sound: door }));
    // No ASLS: the ambience set's first looping layer, as a 2D bed.
    assert!(uses.contains(&Use::Field { sig: *b"ASPC", form_id: 0x0300, slot: Slot::Form(b"SNAM"), sound: SoundKey { guid: guid(LOOP_GUID), ambience: true } }));
    assert!(uses.contains(&Use::MustTrack { form_id: 0x0400, sound: SoundKey { guid: guid(MUSIC_GUID), ambience: false } }));
    assert_eq!(uses.len(), 4);
}

#[test]
fn media_plan_routes_music_and_loops_to_xwm() {
    let cat = catalog();
    let keys: BTreeSet<SoundKey> = [DOOR_GUID, LOOP_GUID, MUSIC_GUID].iter().map(|g| SoundKey { guid: guid(g), ambience: false }).collect();
    let plan = plan_media(&cat, &keys);
    assert_eq!(plan[&10], MediaOut { at: "Sound/FX/Starfield/DRS/Door/DRS_Door_Open_01.wav".into(), xwm: false });
    assert_eq!(plan[&30], MediaOut { at: "Sound/FX/Starfield/AMB/Vent_LP.xwm".into(), xwm: true });
    assert_eq!(plan[&80], MediaOut { at: "Music/Starfield/MUS/Explore_01.xwm".into(), xwm: true });
    assert_eq!(plan[&80].record_path(), "Data\\Music\\Starfield\\MUS\\Explore_01.xwm");
    assert_eq!(plan.len(), 4);

    let mut dup = cat;
    dup.events.get_mut(&guid(LOOP_GUID)).unwrap().media[0].short_name = "DRS\\Door\\DRS_Door_Open_01.wav".into();
    let plan = plan_media(&dup, &keys);
    assert_eq!(plan[&30].at, "Sound/FX/Starfield/DRS/Door/DRS_Door_Open_01_30.xwm", "a second id with the same source name gets its id");
}

#[test]
fn sndr_lists_every_file_and_picks_category_model_and_loop() {
    let interner = StringInterner::new();
    let cat = catalog();
    let field = |r: &Record, sig: &str| r.fields.iter().filter(|f| f.sig.as_str() == sig).map(|f| f.value.clone()).collect::<Vec<_>>();
    let fo4 = |local| FieldValue::FormKey(FormKey { local, plugin: interner.intern(FO4_MASTER) });
    let fk = FormKey { local: 0x800, plugin: interner.intern("Starfield.esm") };

    let door = &cat.events[&DOOR_GUID_BYTES];
    let files = ["Data\\Sound\\FX\\Starfield\\a.wav".to_string(), "Data\\Sound\\FX\\Starfield\\b.wav".to_string()];
    let r = build_sndr(fk, &sndr_editor_id(door, false), door, false, &files, &interner);
    assert_eq!(r.sig.as_str(), "SNDR");
    assert_eq!(r.fields.iter().map(|f| f.sig.as_str().to_string()).collect::<Vec<_>>(), ["EDID", "CNAM", "GNAM", "ANAM", "ANAM", "ONAM", "LNAM", "BNAM"]);
    assert_eq!(interner.resolve(r.eid.unwrap()), Some("SF_DRS_Door_Open"));
    assert_eq!(field(&r, "CNAM"), [FieldValue::Uint(STANDARD_DESCRIPTOR_TYPE)]);
    assert_eq!(field(&r, "GNAM"), [fo4(AUDIO_CATEGORY_SFX)]);
    // 20 m = 1400 units: SOMMono01500.
    assert_eq!(field(&r, "ONAM"), [fo4(0x05A28A)]);
    assert_eq!(field(&r, "LNAM"), [FieldValue::Bytes(SmallVec::from_slice(&[0, 0, 0, 0]))]);

    // No MaxAttenuation: SOMMono10000, not the 500-unit model.
    let unranged = &cat.events[&guid(SWITCH_GUID)];
    assert_eq!(unranged.max_attenuation, None);
    let r = build_sndr(fk, &sndr_editor_id(unranged, false), unranged, false, &files[..1], &interner);
    assert_eq!(field(&r, "ONAM"), [fo4(0x0B4248)]);

    let lp = &cat.events[&guid(LOOP_GUID)];
    let r = build_sndr(fk, &sndr_editor_id(lp, true), lp, true, &files[..1], &interner);
    assert_eq!(interner.resolve(r.eid.unwrap()), Some("SF_AMB_Vent_LP_2D"));
    assert_eq!(field(&r, "GNAM"), [fo4(AUDIO_CATEGORY_AMB)]);
    assert_eq!(field(&r, "ONAM"), [fo4(SOM_STEREO)]);
    assert_eq!(field(&r, "LNAM"), [FieldValue::Bytes(SmallVec::from_slice(&[0, LNAM_LOOP, 0, 0]))]);
}

#[test]
fn missing_subrecords_go_where_the_fo4_schema_orders_them() {
    let schema = AuthoringSchema::for_game("fo4").unwrap();
    let interner = StringInterner::new();
    let fk = |local| FormKey { local, plugin: interner.intern("Fallout4.esm") };
    let mut door = Record::new(SigCode::from_str("DOOR").unwrap(), fk(1));
    for sig in ["EDID", "MODL", "FNAM"] {
        door.fields.push(FieldEntry { sig: SubrecordSig::from_str(sig).unwrap(), value: FieldValue::None });
    }
    set_field(&mut door, &schema, "ANAM", FieldValue::FormKey(fk(3)));
    set_field(&mut door, &schema, "SNAM", FieldValue::FormKey(fk(2)));
    set_field(&mut door, &schema, "SNAM", FieldValue::FormKey(fk(4)));
    let order: Vec<&str> = door.fields.iter().map(|f| f.sig.as_str()).collect();
    assert_eq!(order, ["EDID", "MODL", "SNAM", "ANAM", "FNAM"]);
    assert_eq!(door.fields[2].value, FieldValue::FormKey(fk(4)));
}

#[test]
fn struct_sound_fields_take_the_sndr_decoded_or_raw() {
    let interner = StringInterner::new();
    let sndr = FormKey { local: 0x801, plugin: interner.intern("Starfield.esm") };
    let mut alch = Record::new(SigCode::from_str("ALCH").unwrap(), sndr);
    alch.fields.push(FieldEntry {
        sig: SubrecordSig::from_str("ENIT").unwrap(),
        value: FieldValue::Struct(vec![(interner.intern("value"), FieldValue::Uint(5)), (interner.intern("sound_consume"), FieldValue::None)]),
    });
    assert!(set_struct_form(&mut alch, "ENIT", "sound_consume", 16, sndr, 0, &interner));
    let FieldValue::Struct(fields) = &alch.fields[0].value else { panic!() };
    assert_eq!(fields[1].1, FieldValue::FormKey(sndr));

    alch.fields[0].value = FieldValue::Bytes(SmallVec::from_slice(&[0; 20]));
    assert!(set_struct_form(&mut alch, "ENIT", "sound_consume", 16, sndr, 0x0100_0801, &interner));
    let FieldValue::Bytes(b) = &alch.fields[0].value else { panic!() };
    assert_eq!(&b[16..20], &0x0100_0801u32.to_le_bytes());
    assert!(!set_struct_form(&mut alch, "DNAM", "sound", 36, sndr, 0, &interner), "absent subrecord");
}

/// A Wwise PCM wem: WAVE_FORMAT_EXTENSIBLE fmt plus a JUNK chunk, as Starfield ships them.
fn pcm_wem(channels: u16, frames: &[i16]) -> Vec<u8> {
    let mut fmt = Vec::new();
    fmt.extend(WAVE_FORMAT_EXTENSIBLE.to_le_bytes());
    fmt.extend(channels.to_le_bytes());
    fmt.extend(48_000u32.to_le_bytes());
    fmt.extend((48_000 * 2 * u32::from(channels)).to_le_bytes());
    fmt.extend((2 * channels).to_le_bytes());
    fmt.extend(16u16.to_le_bytes());
    fmt.extend(6u16.to_le_bytes());
    fmt.extend([0, 0]);
    fmt.extend(if channels == 1 { 4u32 } else { 0x3F }.to_le_bytes());
    let data: Vec<u8> = frames.iter().flat_map(|s| s.to_le_bytes()).collect();
    let mut body = b"WAVE".to_vec();
    for (id, chunk) in [(b"fmt ", &fmt), (b"JUNK", &vec![0u8; 4]), (b"data", &data)] {
        body.extend(id);
        body.extend((chunk.len() as u32).to_le_bytes());
        body.extend(chunk.iter());
    }
    let mut wem = b"RIFF".to_vec();
    wem.extend((body.len() as u32).to_le_bytes());
    wem.extend(body);
    wem
}

#[test]
fn pcm_wems_decode_and_surround_folds_to_stereo() {
    let frames: Vec<i16> = (0..4800).map(|i| ((i % 100) * 300 - 15_000) as i16).collect();
    let pcm = wem_to_pcm(&pcm_wem(1, &frames), None).unwrap();
    assert_eq!((pcm.sample_rate, pcm.channels, pcm.samples.len()), (48_000, 1, 4800));
    assert!(pcm.samples.iter().zip(&frames).all(|(a, b)| (a - b).abs() <= 1));

    let wav = pcm_wav_bytes(&pcm);
    let back = audio_native::decode::decode_audio_bytes(wav, "wav", true).unwrap();
    assert_eq!((back.sample_rate, back.channels, back.samples.len()), (48_000, 1, 4800));

    let six: Vec<i16> = (0..480).flat_map(|_| [1000, -1000, 3000, -3000, 2000, -2000]).collect();
    let pcm = wem_to_pcm(&pcm_wem(6, &six), None).unwrap();
    assert_eq!((pcm.channels, pcm.samples.len()), (2, 960));
    assert!((pcm.samples[0] - 2000).abs() <= 1 && (pcm.samples[1] + 2000).abs() <= 1);

    assert!(wem_to_pcm(b"RIFF\0\0\0\0WAVEfmt \x10\0\0\0\xff\xff", None).err().unwrap().contains("codebook"));
}

/// A mod's door opens with the mod's own event; its copy of a game file replaces the game's, and its broken list stops nothing.
#[test]
fn a_mods_own_banks_and_files_are_read_before_the_games() {
    use crate::phase::PhaseCtx;
    use crate::run::{create_run, RunConfig, RunError, RunParams};
    use conv_legacy_model::formkey_mapper::{MapperOptions, MapperState};
    use crate::game::Game;
    use crate::run::OwnedPluginHandle;

    const OWN_GUID: &str = "{22222222-0000-0000-0000-000000000001}";
    let temp = tempfile::tempdir().unwrap();
    let (game, own, out) = (temp.path().join("game"), temp.path().join("mod"), temp.path().join("out"));
    let put = |root: &std::path::Path, name: &str, bytes: &[u8]| {
        let path = root.join("sound/soundbanks").join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
    };
    let tone = |level: i16| pcm_wem(1, &[level; 4800]);
    put(&game, "soundbanksinfo.json", catalog_json().as_bytes());
    put(&game, "10.wem", &tone(1000));
    put(&game, "11.wem", &tone(1000));
    put(&own, "11.wem", &tone(5000));
    put(&own, "900.wem", &tone(3000));
    put(&own, "12.json", b"{}");
    let own_bank = format!(
        r#"{{"SoundBanksInfo":{{"SoundBanks":[{{"ShortName":"Mod","IncludedEvents":[{{"Id":"77","Name":"Mod_Door","GUID":"{OWN_GUID}","DurationType":"OneShot","ReferencedStreamedFiles":[{}]}}]}}]}}}}"#,
        file(900, "Mod\\\\Door.wav")
    );
    put(&own, "77.json", own_bank.as_bytes());

    let door = |id, name: &str, sound: &str| rec(b"DOOR", id, vec![(b"EDID", format!("{name}\0").into_bytes()), (b"DOSH", sound_ref(sound))]);
    let source = temp.path().join("Mod.esm");
    std::fs::write(&source, Plugin::from_records("Mod.esm", &[], &[door(0x800, "OwnDoor", OWN_GUID), door(0x801, "GameDoor", DOOR_GUID)]).unwrap().bytes()).unwrap();
    let source = OwnedPluginHandle::load(&source, "starfield", None).unwrap();
    let target = OwnedPluginHandle::new("Mod.esm", "fo4");
    let config = RunConfig { output_plugin_name: "Mod.esm".into(), user_mod: true, user_mod_asset_roots: vec![own], ..Default::default() };
    let run = RunParams { source: Game::Starfield, target: Game::Fo4, source_handle_id: source.id(), target_handle_id: target.id(), master_handle_ids: vec![], config };
    let report = create_run(run)
        .unwrap()
        .with(|run| {
            run.mapper_state = Some(MapperState::new([], MapperOptions { output_plugin_name: "Mod.esm".into(), source_plugin_name: "Mod.esm".into(), ..MapperOptions::default() }));
            let (params, cancel) = (serde_json::json!({}), std::sync::atomic::AtomicBool::new(false));
            let mut ctx = PhaseCtx { run, mod_path: &out, source_extracted_dir: &game, target_extracted_dir: None, target_data_dir: None, params: &params, cancel: &cancel };
            StarfieldSoundsPhase.run(&mut ctx).map_err(|error| RunError::InvalidConfig(error.to_string()))
        })
        .unwrap();
    assert_eq!((report.assets_written, report.items_failed), (3, 0));
    let level = |rel: &str| {
        let wav = std::fs::read(out.join("data").join(rel)).unwrap();
        audio_native::decode::decode_audio_bytes(wav, "wav", true).unwrap().samples[2400]
    };
    let near = |got: f32, want: i16| (got - f32::from(want) / 32768.0).abs() < 0.001;
    assert!(near(level("Sound/FX/Starfield/Mod/Door.wav"), 3000));
    assert!(near(level("Sound/FX/Starfield/DRS/Door/DRS_Door_Open_01.wav"), 1000));
    assert!(near(level("Sound/FX/Starfield/DRS/Door/DRS_Door_Open_02.wav"), 5000), "the mod's file wins");
}

/// A mod with no plugin of its own: the files land where the converted base plays them, and nothing else of the game ships.
#[test]
fn a_replaced_sound_and_music_track_land_on_the_names_the_converted_base_plays() {
    use crate::game::Game;
    use crate::run::{create_run, OwnedPluginHandle, RunConfig, RunError, RunParams};
    use conv_legacy_model::formkey_mapper::{MapperOptions, MapperState};

    let temp = tempfile::tempdir().unwrap();
    let (game, own, out) = (temp.path().join("game"), temp.path().join("mod"), temp.path().join("out"));
    for (root, id) in [(&game, 10), (&game, 11), (&game, 30), (&game, 60), (&game, 80), (&own, 11), (&own, 30), (&own, 60), (&own, 80)] {
        let dir = root.join("sound/soundbanks");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(format!("{id}.wem")), pcm_wem(1, &[if root == &own { 5000 } else { 1000 }; 48_000])).unwrap();
    }
    std::fs::write(game.join("sound/soundbanks/soundbanksinfo.json"), catalog_json()).unwrap();
    let write = |path: &str, masters: &[&str], records: &[Rec]| {
        let path = temp.path().join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, Plugin::from_records(path.file_name().unwrap().to_str().unwrap(), masters, records).unwrap().bytes()).unwrap();
        path
    };
    let named = |sig, id, name: &str, files: &[&str]| {
        let files = files.iter().map(|file| (b"ANAM", format!("Data\\{file}\0").into_bytes()));
        rec(sig, id, std::iter::once((b"EDID", format!("{name}\0").into_bytes())).chain(files).collect())
    };
    let base = write("converted/Starfield.esm", &["Fallout4.esm"], &[
        named(b"SNDR", 0x0100_0801, "SF_DRS_Door_Open", &[r"Sound\FX\Starfield\DRS\Door\DRS_Door_Open_01.wav", r"Sound\FX\Starfield\DRS\Door\DRS_Door_Open_02.wav"]),
        named(b"SNDR", 0x0100_0802, "SF_AMB_Vent_LP_2D", &[r"Sound\FX\Starfield\AMB\Vent_LP_30.xwm"]),
        named(b"MUST", 0x0100_0803, "MUSExplore01", &[r"Music\Starfield\MUS\Explore_01.xwm"]),
    ]);
    let games = write("game/Starfield.esm", &[], &[rec(b"MUST", 0x803, vec![(b"EDID", b"MUSExplore01\0".to_vec()), (b"MTSH", sound_ref(MUSIC_GUID))])]);
    let source = OwnedPluginHandle::load(&write("empty/Mod.esp", &[], &[]), "starfield", None).unwrap();
    let target = OwnedPluginHandle::new("Mod.esp", "fo4");
    let config = RunConfig {
        output_plugin_name: "Mod.esp".into(),
        user_mod: true,
        user_mod_asset_roots: vec![own],
        user_mod_base_masters: vec![games],
        converted_master_plugins: vec![base],
        ..Default::default()
    };
    let run = RunParams { source: Game::Starfield, target: Game::Fo4, source_handle_id: source.id(), target_handle_id: target.id(), master_handle_ids: vec![], config };
    let report = create_run(run)
        .unwrap()
        .with(|run| {
            run.mapper_state = Some(MapperState::new([], MapperOptions { output_plugin_name: "Mod.esp".into(), source_plugin_name: "Mod.esp".into(), ..MapperOptions::default() }));
            let (params, cancel) = (serde_json::json!({}), std::sync::atomic::AtomicBool::new(false));
            let mut ctx = PhaseCtx { run, mod_path: &out, source_extracted_dir: &game, target_extracted_dir: None, target_data_dir: None, params: &params, cancel: &cancel };
            StarfieldSoundsPhase.run(&mut ctx).map_err(|error| RunError::InvalidConfig(error.to_string()))
        })
        .unwrap();
    assert_eq!((report.assets_written, report.items_failed, report.records_added), (3, 0, 0));
    let data = out.join("data");
    let mut shipped: Vec<String> = source_vfs::walk_files(&data).into_iter().map(|file| file.strip_prefix(&data).unwrap().to_string_lossy().replace('\\', "/")).collect();
    shipped.sort();
    assert_eq!(shipped, ["Music/Starfield/MUS/Explore_01.xwm", "Sound/FX/Starfield/AMB/Vent_LP_30.xwm", "Sound/FX/Starfield/DRS/Door/DRS_Door_Open_02.wav"]);
    let wav = std::fs::read(data.join(&shipped[2])).unwrap();
    let level = audio_native::decode::decode_audio_bytes(wav, "wav", true).unwrap().samples[2400];
    assert!((level - 5000.0 / 32768.0).abs() < 0.001, "the mod's file, not the game's");
}

#[test]
fn a_guid_in_two_banks_keeps_the_copy_with_media_and_overrides_pick_the_engine_idle() {
    let engine = "{3CCF3328-5E1F-4F60-A847-873E3F5F8867}";
    let json = format!(
        r#"{{"SoundBanksInfo":{{"SoundBanks":[
  {{"ShortName":"Starfield_PHY","IncludedEvents":[{{"Id":"1","Name":"SFBGS004_CreationsVehicle_Engine_Play","GUID":"{engine}","DurationType":"Infinite"}}]}},
  {{"ShortName":"Starfield_VEH","IncludedEvents":[{{"Id":"1","Name":"SFBGS004_CreationsVehicle_Engine_Play","GUID":"{engine}","DurationType":"Infinite",
    "ReferencedStreamedFiles":[{a},{b}]}}]}}
]}}}}"#,
        a = file(1, "VEH\\\\Engine\\\\SFBGS004_Vehicle_Rev8_Start_01.wav"),
        b = file(2, "VEH\\\\Engine\\\\SFBGS004_Vehicle_Rev8_Engine_Idle.wav"),
    );
    let mut catalog = WwiseCatalog::parse(&json).unwrap();
    assert_eq!(catalog.events[&guid(engine)].media.len(), 2, "the VEH copy, not the empty PHY one");
    catalog.apply_overrides();
    let event = &catalog.events[&guid(engine)];
    assert_eq!((ids(event), event.looping), (vec![2], true));
    assert_eq!(catalog.guid_of("SFBGS004_CreationsVehicle_Engine_Play"), Some(guid(engine)));
}

#[test]
fn kssms_read_keywords_and_reverb_rows_and_npcs_their_conscious_loop() {
    let u32le = |v: u32| v.to_le_bytes().to_vec();
    let records = [
        // Count 3; the second tail has no media and the third no sound at all.
        rec(b"KSSM", 0x0500, vec![
            (b"EDID", b"SKMHandRifleTest\0".to_vec()),
            (b"WED0", sound_ref(DOOR_GUID)),
            (b"KNAM", u32le(0x0A01)),
            (b"KNAM", u32le(0x0A02)),
            (b"RSMC", u32le(3)),
            (b"RSMC", u32le(5)),
            (b"RSMH", sound_ref(LOOP_GUID)),
            (b"RSMC", u32le(1)),
            (b"RSMH", sound_ref(STOP_GUID)),
            (b"RSMC", u32le(2)),
            (b"RSMH", vec![0; 40]),
        ]),
        rec(b"KSSM", 0x0501, vec![(b"WED0", sound_ref(STOP_GUID)), (b"KNAM", u32le(0x0A01))]),
        rec(b"NPC_", 0x0600, vec![(b"CS3H", u32le(1)), (b"CS3S", sound_ref(LOOP_GUID)), (b"CS3F", vec![1]), (b"CS3E", vec![])]),
        rec(b"NPC_", 0x0601, vec![(b"CS3H", u32le(1)), (b"CS3S", sound_ref(STOP_GUID)), (b"CS3F", vec![0]), (b"CS3E", vec![])]),
        rec(b"RACE", 0x0700, vec![(b"WED0", sound_ref(DOOR_GUID)), (b"WED1", sound_ref(STOP_GUID))]),
    ];
    let plugin = Plugin::from_records("Starfield.esm", &[], &records).unwrap();
    let cat = catalog();
    let kssms = collect_kssms(&plugin, &cat);
    let key = |g: &str| SoundKey { guid: guid(g), ambience: false };
    assert_eq!(kssms, vec![Kssm { form_id: 0x0500, editor_id: "SKMHandRifleTest".into(), primary: key(DOOR_GUID), keywords: vec![0x0A01, 0x0A02], reverbs: vec![(5, key(LOOP_GUID))] }], "a KSSM whose event has no media is left out");
    assert_eq!(kssms[0].sounds().count(), 2);

    let uses = collect_uses(&plugin, &cat);
    assert!(uses.contains(&Use::ActorSound { form_id: 0x0600, sound: key(LOOP_GUID), stop_when_unconscious: true }));
    assert!(!uses.iter().any(|u| u.form_id() == 0x0601), "an actor loop without media wires nothing");
    assert!(uses.contains(&Use::Field { sig: *b"RACE", form_id: 0x0700, slot: Slot::Form(b"ONAM"), sound: SoundKey { guid: DOOR_GUID_BYTES, ambience: false } }));
    assert!(!uses.iter().any(|u| matches!(u, Use::Field { slot: Slot::Form(b"LNAM"), .. })));
}

#[test]
fn actor_sounds_replace_the_cs2_block_in_schema_order_and_flag_acbs() {
    let schema = AuthoringSchema::for_game("fo4").unwrap();
    let interner = StringInterner::new();
    let fk = |local| FormKey { local, plugin: interner.intern("Starfield.esm") };
    let mut npc = Record::new(SigCode::from_str("NPC_").unwrap(), fk(1));
    let push = |r: &mut Record, sig: &str, value: FieldValue| r.fields.push(FieldEntry { sig: SubrecordSig::from_str(sig).unwrap(), value });
    push(&mut npc, "EDID", FieldValue::None);
    push(&mut npc, "ACBS", FieldValue::Struct(vec![(interner.intern("flags"), FieldValue::Uint(0x20))]));
    push(&mut npc, "NAM8", FieldValue::Uint(2));
    push(&mut npc, "CS2H", FieldValue::Uint(1));
    push(&mut npc, "CS2D", FieldValue::FormKey(fk(9)));
    push(&mut npc, "CS2E", FieldValue::None);
    push(&mut npc, "CS2F", FieldValue::None);
    push(&mut npc, "QNAM", FieldValue::None);
    set_actor_sound(&mut npc, &schema, fk(0x800), true, &interner);
    let order: Vec<&str> = npc.fields.iter().map(|f| f.sig.as_str()).collect();
    assert_eq!(order, ["EDID", "ACBS", "NAM8", "CS2H", "CS2D", "CS2E", "CS2F", "QNAM"]);
    assert_eq!(npc.fields[4].value, FieldValue::FormKey(fk(0x800)));
    assert_eq!(npc.fields[6].value, FieldValue::Bytes(SmallVec::from_slice(&[1])));
    assert_eq!(npc.fields[1].value, FieldValue::Struct(vec![(interner.intern("flags"), FieldValue::Uint(0x120))]));

    let kssm = build_kssm(fk(2), "SKMTest", fk(0x800), &[fk(3), fk(4)], &[(5, fk(0x801))], &interner);
    let order: Vec<&str> = kssm.fields.iter().map(|f| f.sig.as_str()).collect();
    assert_eq!(order, ["EDID", "DNAM", "KNAM", "KNAM", "RNAM"]);
    assert_eq!(kssm.fields[4].value, FieldValue::Struct(vec![(interner.intern("reverb_class"), FieldValue::Uint(5)), (interner.intern("descriptor"), FieldValue::FormKey(fk(0x801)))]));
}

#[test]
fn impact_and_projectile_sounds_wire_ipct_and_proj_dnam() {
    let records = [
        rec(b"IPCT", 0x0500, vec![(b"IDSH", sound_ref(DOOR_GUID)), (b"IDP1", sound_ref(LOOP_GUID))]),
        rec(b"PROJ", 0x0600, vec![(b"PRAS", sound_ref(LOOP_GUID)), (b"PRCS", sound_ref(DOOR_GUID))]),
    ];
    let plugin = Plugin::from_records("Starfield.esm", &[], &records).unwrap();
    let uses = collect_uses(&plugin, &catalog());
    let door = SoundKey { guid: DOOR_GUID_BYTES, ambience: false };
    let vent = SoundKey { guid: guid(LOOP_GUID), ambience: false };
    assert!(uses.contains(&Use::Field { sig: *b"IPCT", form_id: 0x0500, slot: Slot::Form(b"SNAM"), sound: door }));
    assert!(uses.contains(&Use::Field { sig: *b"PROJ", form_id: 0x0600, slot: Slot::StructField(b"DNAM", "sound", 36), sound: vent }));
    assert!(uses.contains(&Use::Field { sig: *b"PROJ", form_id: 0x0600, slot: Slot::StructField(b"DNAM", "sound_countdown", 52), sound: door }));
    assert_eq!(uses.len(), 3, "IDP1 (player-shooter variant) has no FO4 slot");
}

#[test]
fn weapon_foley_reads_the_afx_rows_of_the_weapons_anim_set() {
    let dir = tempfile::tempdir().unwrap();
    let meshes = dir.path().join("meshes");
    let grip = meshes.join("actors/human/_1stperson/animations/gun/grippistol");
    std::fs::create_dir_all(grip.join("eon")).unwrap();
    std::fs::write(grip.join("eon/reload.af"), b"").unwrap();
    std::fs::write(
        grip.join("eon/reload.afx"),
        "<root>\r\n\t<audios>\r\n\t\t<audio><frame>2</frame><foley>drs_door_open</foley></audio>\r\n\t\t<audio><frame>3</frame><foley>AMB_Vent_LP_WwiseMotion</foley></audio>\r\n\t\t<audio><frame>4</frame><foley>Missing_Event</foley></audio>\r\n\t</audios>\r\n</root>",
    )
    .unwrap();
    let kwda: Vec<u8> = [0x0700u32, 0x0701].iter().flat_map(|k| k.to_le_bytes()).collect();
    let records = [
        rec(b"KYWD", 0x0700, vec![(b"EDID", b"AnimGripPistol\0".to_vec())]),
        rec(b"KYWD", 0x0701, vec![(b"EDID", b"AnimEon\0".to_vec())]),
        rec(b"WEAP", 0x0800, vec![(b"KWDA", kwda)]),
    ];
    let plugin = Plugin::from_records("Starfield.esm", &[], &records).unwrap();
    let foley = weapon_foley(&plugin, &catalog(), &meshes);
    assert_eq!(foley, BTreeSet::from([SoundKey { guid: DOOR_GUID_BYTES, ambience: false }]), "matched case-insensitively; haptics and unknown events dropped");
}

/// Checked around every half step and across a spread of bit patterns, infinities and NaNs included.
#[test]
fn pcm16_is_the_rounded_clamped_sample() {
    let rounded = |s: f32| (s * 32767.0).round().clamp(-32768.0, 32767.0) as i16;
    let mut checked = 0u32;
    let mut check = |s: f32| {
        assert_eq!(pcm16(s), rounded(s), "{s:e} ({:#010x})", s.to_bits());
        checked += 1;
    };
    for half_steps in -70_000..=70_000 {
        let at = half_steps as f32 * 0.5 / 32767.0;
        for bits in at.to_bits().saturating_sub(3)..=at.to_bits() + 3 {
            check(f32::from_bits(bits));
        }
    }
    for bits in (0..=u32::MAX).step_by(977) {
        check(f32::from_bits(bits));
    }
    assert!(checked > 5_000_000);
}

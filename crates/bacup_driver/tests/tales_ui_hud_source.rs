//! `hud_source` and `ui_contract` helpers against values recorded on the same synthetic inputs.
const SPRITE: &str = "07000200bf06080000002601000a00004100bf06080000002602000b00004200bf06060000000603000c00007f0000000000bf0604000000050100003f070200000002007f00000000003f0000000000";
const SELECT_A: &str = "07000200bf06080000002601000a000041007f0000000000bf0604000000050100007f00000000003f0000000000";
const SELECT_A_UNNAMED: &str = "07000200bf06080000002601000a00004100bf06060000000603000c00007f0000000000bf0604000000050100007f00000000003f0000000000";
const SELECT_AB: &str = "07000200bf06080000002601000a00004100bf06080000002602000b000042007f0000000000bf0604000000050100003f070200000002007f00000000003f0000000000";
const SPR3: &str = "08000100bf110900000000080400436c7300aa7f00000000003f0000000000";
const RESOLVE: &str = "08000100bf06060000000204006300aa7f00000000003f0000000000";
const MOVIE: &str = "46575311410000007800055f00000fa000001e01007f0e0a0000004b6565702e7377660000ff110a00000064726f702e73776600007f00000000003f0000000000";
const FO4_STAGE: &str = "465753114100000080000320000001c200001e01007f0e0a0000004b6565702e7377660000ff110a00000064726f702e73776600007f00000000003f0000000000";
const KEEP_IMPORTS: &str = "46575311310000007800055f00000fa000001e01007f0e0a0000004b6565702e73776600007f00000000003f0000000000";
const REPLACE_TAGS: &str = "46575311210000007800055f00000fa000001e01007f00000000003f0000000000";
const EMPTY_HUD_IN: &str = "4357531153000000789cab60608d6760e05fc0c020c7c8f09f53868181418b8191613f1b1b909599579c99925acf0002f660723f1b0b902ccacf2f818822cb0100c1f60ac9";
const EMPTY_HUD: &str = "46575311430000007800055f00000fa000001e0100ff091c0000002a000100bf0606000000696e736964657f00000000003f00000000007f00000000003f0000000000";

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use bacup_driver::tales_ui::hud_source::{
    bitmap_dependencies, closure, empty_hud_timeline, fo4_stage, frame_actions, keep_imports,
    placed_characters, replace_tags, resolve_class_placements, reward_contract, reward_symbols,
    select_children, sprite_children, sprite_tags, states, symbol_ids, transform,
};
use bacup_driver::tales_ui::ui_contract::{
    render_as3_template, resolve_numbered_call_in, resolve_numbered_name,
};
use serde_json::{Value, json};
use swf_native::tag_edit::swf_tags;

fn unhex(text: &str) -> Vec<u8> {
    (0..text.len()).step_by(2).map(|at| u8::from_str_radix(&text[at..at + 2], 16).unwrap()).collect()
}

fn error_text<T>(result: bacup_driver::tales_ui::Result<T>) -> String {
    match result {
        Ok(_) => panic!("expected an error"),
        Err(error) => error.to_string(),
    }
}

#[test]
fn numbered_name_requires_one_semantic_match() {
    let names = ["Menu_fla.WidgetPlain_10", "Menu_fla.Widget_777", "Other"];
    assert_eq!(resolve_numbered_name(names, "Menu_fla.Widget_", "widget").unwrap(), "Menu_fla.Widget_777");
    assert!(error_text(resolve_numbered_name(names, "Menu_fla.Missing_", "widget")).contains("found none"));
    let crowded = [names[0], names[1], names[2], "Menu_fla.Widget_1"];
    assert!(error_text(resolve_numbered_name(crowded, "Menu_fla.Widget_", "widget")).contains("Widget_1, Menu_fla.Widget_777"));
}

#[test]
fn actionscript_template_requires_and_replaces_every_token() {
    assert_eq!(
        render_as3_template("new __CLASS__()", &[("__CLASS__", "Menu_fla.Widget_777")]).unwrap(),
        "new Menu_fla.Widget_777()"
    );
    assert!(error_text(render_as3_template("source", &[("__MISSING__", "value")])).contains("__MISSING__"));
}

#[test]
fn numbered_as3_call_resolves_generated_setter() {
    let listing = json!([{"method": "constructor", "code": ["  42  CallPropVoid __setProp_Widget_Menu_Widget_908 (0)"]}]);
    assert_eq!(
        resolve_numbered_call_in(&listing, "Menu", "$constructor", "__setProp_Widget_Menu_Widget_", "widget setter").unwrap(),
        "__setProp_Widget_Menu_Widget_908"
    );
    assert!(error_text(resolve_numbered_call_in(&listing, "Menu", "other", "x", "y")).contains("Expected one Menu.other method"));
}

fn short_tag(code: u16, payload: &[u8]) -> Vec<u8> {
    let mut out = ((code << 6) | payload.len() as u16).to_le_bytes().to_vec();
    out.extend_from_slice(payload);
    out
}

fn text(character: u16, flags: &[u8]) -> Vec<u8> {
    let mut out = character.to_le_bytes().to_vec();
    out.extend_from_slice(b"\x08\x00");
    out.extend_from_slice(flags);
    out.extend_from_slice(b"$Futura_Bold\0\x40\x01");
    out
}

fn sprite(character: u16, placed: &[u16]) -> Vec<u8> {
    let mut out = character.to_le_bytes().to_vec();
    out.extend_from_slice(&1u16.to_le_bytes());
    for child in placed {
        out.extend(short_tag(26, &[&b"\x02\x01\x00"[..], &child.to_le_bytes()].concat()));
    }
    out.extend(short_tag(1, b""));
    out.extend(short_tag(0, b""));
    out
}

fn quest_area_tags(text_flags: &[u8]) -> Vec<(u16, Vec<u8>)> {
    let symbols = [&2u16.to_le_bytes()[..], &20u16.to_le_bytes(), b"Quest_777\0", &0u16.to_le_bytes(), b"HUDMenu\0"].concat();
    vec![
        (69, b"\x08\0\0\0".to_vec()),
        (2, b"\x05\x00unrelated art".to_vec()),
        (32, b"\x0a\x00ring\x18\x1c\x1d\xa5art".to_vec()),
        (37, text(11, text_flags)),
        (39, sprite(12, &[11])),
        (39, sprite(20, &[10, 12])),
        (82, b"FO76 HUD code".to_vec()),
        (76, symbols),
        (26, b"stage placement".to_vec()),
        (1, vec![]),
    ]
}

#[test]
fn closure_keeps_only_reachable_art_and_rejects_embedded_fonts() {
    let tags = quest_area_tags(b"\x00\x80");
    let ids = symbol_ids(&tags).unwrap();
    assert_eq!(ids.iter().map(|(name, &cid)| (name.as_str(), cid)).collect::<Vec<_>>(), [("Quest_777", 20), ("HUDMenu", 0)]);
    let kept = closure(&tags, 20, "Quest_777").unwrap();
    let defined: Vec<u16> = kept.iter().map(|(_, payload)| u16::from_le_bytes([payload[0], payload[1]])).collect();
    assert_eq!(defined, [10, 11, 12, 20]);
    assert_eq!(placed_characters(&tags[5].1).unwrap(), BTreeSet::from([10, 12]));

    let embedded = quest_area_tags(b"\x01\x80");
    assert!(error_text(closure(&embedded, 20, "Quest_777")).contains("text field 11 embeds a font"));
    assert!(error_text(closure(&tags, 99, "Quest_777")).contains("references unsupported character 99"));
}

#[test]
fn sprite_placements_match_the_baseline() {
    let sprite = unhex(SPRITE);
    assert_eq!(sprite_children(&sprite).unwrap(), BTreeSet::from([10, 11, 12]));
    assert_eq!(select_children(&sprite, &["A"], false).unwrap(), unhex(SELECT_A));
    assert_eq!(select_children(&sprite, &["A"], true).unwrap(), unhex(SELECT_A_UNNAMED));
    assert_eq!(select_children(&sprite, &["A", "B"], false).unwrap(), unhex(SELECT_AB));
    assert!(error_text(select_children(&sprite, &["A", "Z", "Y"], false))
        .contains("Missing source HUD placements: ['Y', 'Z']"));

    let frames = states(sprite_tags(&sprite).unwrap()).unwrap();
    assert_eq!(frames.len(), 2);
    assert_eq!(frames[0].keys().collect::<Vec<_>>(), ["A", "B"]);
    assert_eq!(frames[1].keys().collect::<Vec<_>>(), ["A"]);
    assert!(frames[1]["A"].move_ && frames[1]["A"].character_id == Some(10));
    assert_eq!(transform(&frames[0]["A"]).unwrap(), [1.0, 0.0, 0.0, 1.0, 0.0, 0.0]);
}

#[test]
fn class_placements_resolve_to_character_ids() {
    let sprite = unhex(SPR3);
    let known = BTreeMap::from([("Cls".to_string(), 99u16)]).into_iter().collect();
    let resolved = resolve_class_placements(&sprite, &known).unwrap();
    assert_eq!(resolved, unhex(RESOLVE));
    assert_eq!(sprite_children(&resolved).unwrap(), BTreeSet::from([99]));
    assert!(error_text(resolve_class_placements(&sprite, &Default::default())).contains("Missing status HUD imported symbol: Cls"));
}

#[test]
fn movie_helpers_match_the_baseline() {
    let movie = unhex(MOVIE);
    assert_eq!(fo4_stage(&movie).unwrap(), unhex(FO4_STAGE));
    assert_eq!(keep_imports(&movie, &["keep.swf"]).unwrap(), unhex(KEEP_IMPORTS));
    assert_eq!(replace_tags(&movie, &[(1, vec![]), (0, vec![])]).unwrap(), unhex(REPLACE_TAGS));
    assert!(error_text(fo4_stage(&unhex(EMPTY_HUD_IN))).contains("uncompressed"));
}

#[test]
fn hud_does_not_construct_source_game_root_children() {
    let data = unhex(EMPTY_HUD_IN);
    let result = empty_hud_timeline(&data).unwrap();
    assert_eq!(result, unhex(EMPTY_HUD));
    let tags = swf_tags(&result).unwrap();
    assert!(tags.iter().any(|(code, _)| *code == 39));
    assert!(!tags.iter().any(|(code, _)| *code == 26));
    assert_eq!(tags.iter().filter(|(code, _)| *code == 1).count(), 1);
}

fn method(lines: &[&str]) -> Value {
    json!({"method": "m", "code": lines})
}

#[test]
fn frame_actions_follow_the_baseline_stack_machine() {
    let first = method(&[
        "    0  GetLocal { index: 0 }", "    1  PushScope", "    2  FindPropStrict foo", "    3  PushString \"lbl\"",
        "    4  PushTrue", "    5  CallPropVoid gotoAndPlay (2)", "    6  GetLocal { index: 0 }", "    7  CallPropVoid stop (0)",
        "    8  FindPropStrict flash.events.Event", "    9  PushString \"done\"",
        "   10  ConstructProp flash.events.Event (1)", "   11  GetLocal { index: 0 }", "   12  CallPropVoid dispatchEvent (1)",
        "   13  PushByte { value: 5 }", "   14  Debug x", "   15  ReturnVoid",
    ]);
    assert_eq!(
        frame_actions(&first).unwrap(),
        [json!(["goto", "", "lbl", true]), json!(["stop", ""]), json!(["event", "this"])]
    );
    let second = method(&[
        "    0  GetLocal { index: 0 }", "    1  GetProperty clip_mc", "    2  PushString \"lab\"", "    3  PushFalse",
        "    4  CallPropVoid gotoAndStop (2)", "    5  GetLocal { index: 0 }", "    6  PushString \"HUDMenu_fla.__setTab_1\"",
        "    7  CallPropVoid HUDMenu_fla.__setTab_1 (0)", "    8  GetLocal { index: 0 }", "    9  CallPropVoid stop (0)",
        "   10  FindPropStrict a", "   11  PushString \"x\"", "   12  PushByte { value: 7 }", "   13  PushShort { value: 300 }",
    ]);
    assert_eq!(frame_actions(&second).unwrap(), [json!(["goto", "clip_mc", "lab", false]), json!(["stop", ""])]);
    assert!(frame_actions(&method(&["    0  GetLocal { index: 0 }", "    1  CallPropVoid gotoAndStop (0)"])).is_err());
    assert!(error_text(frame_actions(&method(&["    0  Nop"]))).contains("Unsupported reward frame instruction: Nop"));
}

fn interface_dir() -> Option<(PathBuf, PathBuf)> {
    let parity = PathBuf::from(std::env::var_os("MK_PARITY_DIR")?);
    let golden = parity.join("b5/cases/hud_source/hudmenu.json");
    let movie = parity.parent()?.parent()?.join("extracted/fo76/interface/hudmenu.swf");
    (golden.is_file() && movie.is_file()).then_some((golden, movie))
}

#[test]
fn real_hudmenu_reward_contract_equals_the_baseline() {
    let Some((golden, movie)) = interface_dir() else {
        eprintln!("skipped: MK_PARITY_DIR golden or FO76 hudmenu.swf missing");
        return;
    };
    let expected: Value = serde_json::from_slice(&std::fs::read(golden).unwrap()).unwrap();
    let source = std::fs::read(movie).unwrap();
    let tags = swf_tags(&source).unwrap();
    let symbols = symbol_ids(&tags).unwrap();
    assert_eq!(symbols.len() as u64, expected["symbol_count"].as_u64().unwrap());
    let head: Vec<Value> = symbols.iter().take(20).map(|(name, cid)| json!([name, cid])).collect();
    assert_eq!(Value::Array(head), expected["symbols_head"]);

    let rewards = reward_symbols(&symbols).unwrap();
    assert_eq!(Value::Object(rewards.iter().map(|(k, v)| (k.clone(), json!(v))).collect()), expected["rewards"]);
    let wanted: Vec<&str> = rewards.keys().map(String::as_str).collect();
    let (ids, contract) = reward_contract(&source, &tags, &symbols, &wanted).unwrap();
    assert_eq!(serde_json::to_value(&ids).unwrap(), expected["ids"]);
    assert_eq!(contract, expected["contract"]);

    let mut selected = BTreeSet::new();
    for name in &wanted {
        selected.extend(closure(&tags, symbols[*name], name).unwrap());
    }
    let digest = |rows: &BTreeSet<(u16, Vec<u8>)>| -> Value {
        use sha2::{Digest, Sha256};
        rows.iter()
            .map(|(code, payload)| {
                let hash: String = Sha256::digest(payload).iter().map(|b| format!("{b:02x}")).collect();
                (*code, hash)
            })
            .collect::<BTreeSet<_>>()
            .into_iter()
            .map(|(code, hash)| json!([code, hash]))
            .collect()
    };
    assert_eq!(digest(&selected), expected["selected"]);
    assert_eq!(digest(&bitmap_dependencies(&tags, &selected).unwrap()), expected["deps"]);
}

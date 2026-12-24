//! Skyrim's opening title cards. MQ101 shows `TitleSequenceMenu` and plays `Sequence1`..`Sequence4` over the cart
//! ride; FO4 keeps that menu and its Papyrus natives, but its menu loads `Interface/Titles.swf`, which FO4 never
//! shipped, and plays a card as `_root.<name lowercased>.gotoAndPlay(1)`. Skyrim's `titles.swf` has those clips but
//! is AS2, which FO4's Scaleform cannot run, so it is rebuilt as AS3: the vector art is kept and one document class
//! does what its AS2 frame scripts did (hold every card on frame 1, stop each on its last frame).
//!
//! Starfield's opening scene still calls the same natives, but its menu ignores the names and plays `intro.swf`, one clip
//! with every card in it. That clip takes the first name the scene asks for.

use swf_native::tag_edit::{rebuild, replace_all, swf_tags, uncompressed, RawTags, TAG_DEFINE_EDIT_TEXT};

pub const SKYRIM_SOURCE: &str = "interface/titles.swf";
pub const STARFIELD_SOURCE: &str = "interface/intro.swf";
pub const TARGET: &str = "Interface/Titles.swf";

const SHOW_FRAME: u16 = 1;
const DO_ACTION: u16 = 12;
const PLACE_OBJECT_2: u16 = 26;
const FILE_ATTRIBUTES: u16 = 69;
const SYMBOL_CLASS: u16 = 76;
const DO_ABC_DEFINE: u16 = 82;
const ACTION_SCRIPT_3: u8 = 0x08;

const DOCUMENT_CLASS: &str = r#"package {
    import flash.display.MovieClip;

    public class B21TitleCards extends MovieClip {
        public function B21TitleCards() {
            super();
            addFrameScript(0, this.holdCards);
        }

        public function holdCards():void {
            stop();
            var i:int = 1;
            while (i <= 4) {
                this.hold(MovieClip(getChildByName("sequence" + i)));
                i++;
            }
            this.hold(MovieClip(getChildByName("bgs_anim")));
        }

        private function hold(card:MovieClip):void {
            if (card == null) {
                return;
            }
            card.gotoAndStop(1);
            card.addFrameScript(card.totalFrames - 1, card.stop);
        }
    }
}
"#;

pub fn convert_titles(source: &[u8]) -> Result<Vec<u8>, String> {
    let flat = uncompressed(source)?;
    let mut tags = swf_tags(&flat)?;
    let attributes = tags.iter_mut().find(|(code, _)| *code == FILE_ATTRIBUTES).ok_or("titles.swf has no FileAttributes")?;
    *attributes.1.first_mut().ok_or("empty FileAttributes")? |= ACTION_SCRIPT_3;
    // Sprite-level AS2 stops are left in their sprites: FO4 skips them.
    tags.retain(|(code, _)| *code != DO_ACTION);
    with_document_class(&flat, tags)
}

/// shortcut: the cards stay English; the texts are keys of Starfield's own translation files, which FO4 does not load.
pub fn convert_intro(source: &[u8]) -> Result<Vec<u8>, String> {
    let flat = uncompressed(source)?;
    let mut tags = swf_tags(&flat)?;
    tags.retain(|(code, _)| ![DO_ABC_DEFINE, SYMBOL_CLASS].contains(code));
    for (code, data) in &mut tags {
        match *code {
            PLACE_OBJECT_2 => *data = replace_all(data, b"Menu_mc\0", b"bgs_anim\0"),
            TAG_DEFINE_EDIT_TEXT => *data = replace_all(&replace_all(data, b"$", b""), b"NB_Grotesk_Semibold\0", b"$MAIN_Font_Bold\0"),
            _ => {}
        }
    }
    with_document_class(&flat, tags)
}

fn with_document_class(flat: &[u8], mut tags: RawTags) -> Result<Vec<u8>, String> {
    let first_frame = tags.iter().position(|(code, _)| *code == SHOW_FRAME).ok_or("titles.swf has no frames")?;
    let abc = swf_native::compile_as3_do_abc(&[DOCUMENT_CLASS.to_owned()])?;
    let mut symbol = vec![1, 0, 0, 0];
    symbol.extend_from_slice(b"B21TitleCards\0");
    tags.splice(first_frame..first_frame, [(DO_ABC_DEFINE, abc), (SYMBOL_CLASS, symbol)]);
    rebuild(flat, &tags)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn starfields_intro_is_one_card_under_the_name_the_scene_asks_for() {
        let clip = [&[0x26, 1, 0, 0x17, 0, 0][..], b"Menu_mc\0"].concat();
        let text = [&[1, 0, 0][..], b"$NB_Grotesk_Semibold\0", &[8, 2], b"$PRESENTS\0"].concat();
        let mut movie = b"FWS\x0c\0\0\0\0\0\0\x1e\x01\0".to_vec();
        for (code, data) in [(FILE_ATTRIBUTES, vec![8, 0, 0, 0]), (TAG_DEFINE_EDIT_TEXT, text), (PLACE_OBJECT_2, clip), (SYMBOL_CLASS, vec![0, 0]), (SHOW_FRAME, vec![]), (0, vec![])] {
            movie.extend((code << 6 | data.len() as u16).to_le_bytes());
            movie.extend(data);
        }
        let length = movie.len() as u32;
        movie[4..8].copy_from_slice(&length.to_le_bytes());
        let tags = swf_tags(&convert_intro(&movie).unwrap()).unwrap();
        let data = |wanted| &tags.iter().find(|(code, _)| *code == wanted).unwrap().1;
        assert!(data(PLACE_OBJECT_2).ends_with(b"\0bgs_anim\0"));
        assert_eq!(data(TAG_DEFINE_EDIT_TEXT)[3..], *b"$MAIN_Font_Bold\0\x08\x02PRESENTS\0");
        assert_eq!(tags.iter().filter(|(code, _)| *code == SYMBOL_CLASS).count(), 1, "Starfield's own class is gone");
    }

    #[test]
    fn skyrims_titles_become_an_as3_movie_with_a_document_class() {
        let Ok(source) = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/../../extracted/skyrimse/interface/titles.swf")) else {
            return;
        };
        let converted = convert_titles(&source).unwrap();
        let tags = swf_tags(&converted).unwrap();
        assert!(tags.iter().find(|(code, _)| *code == FILE_ATTRIBUTES).unwrap().1[0] & ACTION_SCRIPT_3 != 0);
        assert!(!tags.iter().any(|(code, _)| *code == DO_ACTION));
        let codes: Vec<u16> = tags.iter().map(|(code, _)| *code).collect();
        let abc = codes.iter().position(|code| *code == DO_ABC_DEFINE).unwrap();
        assert_eq!(codes[abc + 1], SYMBOL_CLASS);
        assert!(abc < codes.iter().position(|code| *code == SHOW_FRAME).unwrap());
        assert_eq!(swf_native::abc_class_names(&converted).unwrap(), ["B21TitleCards"]);
        assert!(swf_native::unbacked_symbol_classes(&converted).unwrap().is_empty());
        let shows = |tags: &[(u16, Vec<u8>)]| tags.iter().filter(|(code, _)| *code == SHOW_FRAME).count();
        assert_eq!(shows(&tags), shows(&swf_tags(&uncompressed(&source).unwrap()).unwrap()));
    }
}

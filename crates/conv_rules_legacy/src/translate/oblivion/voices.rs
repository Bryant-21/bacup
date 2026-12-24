//! Oblivion voice types. TES4 picks a line's voice file by the speaker's race and sex
//! (`Sound/Voice/Oblivion.esm/<race name>/<m|f>/`); FO4 by the speaker's voice type
//! (`Sound/Voice/<plugin>/<VTYP EditorID>/`). Each race and sex the source NPCs use becomes a VTYP named
//! by [`voice_type_editor_id`] from the race's voice folder, and each NPC speaks with its own; the voice
//! port writes the lines under the same names.

use std::collections::BTreeMap;

use conv_core::error::ConversionError;
use conv_core::plugin::Sub;
use conv_translate::driver::mapper::{Mapper, MapperState};
use conv_translate::emit::Emitter;
use conv_translate::rec::TRec;
use conv_translate::site::FormKey;
use conv_translate::world::World;

const REGISTRY: &str = "oblivion/voice-types";
const ALLOW_DEFAULT_DIALOG: u8 = 1;
const FEMALE: u8 = 2;

#[derive(Default)]
pub struct VoiceTypes {
    pub by_npc: BTreeMap<FormKey, FormKey>,
    pub types: BTreeMap<FormKey, (String, bool)>,
}

/// The FO4 voice-type EditorID of a TES4 voice folder (`dark elf`, female → `B21_OB_Voice_darkelfF`).
pub fn voice_type_editor_id(race_folder: &str, female: bool) -> String {
    let race: String = race_folder.chars().filter(char::is_ascii_alphanumeric).collect::<String>().to_ascii_lowercase();
    format!("B21_OB_Voice_{race}{}", if female { "F" } else { "M" })
}

pub fn voice_types(world: &World) -> Option<&VoiceTypes> {
    world.registries.try_get::<VoiceTypes>(REGISTRY).and_then(|rows| rows.first())
}

/// Allocates a VTYP per (race, sex) of the source NPCs. A race's voice folder is its name (`FULL`).
pub fn seed(world: &mut World, state: &mut MapperState) -> Result<usize, ConversionError> {
    let mut by_npc = BTreeMap::new();
    let mut names: BTreeMap<String, FormKey> = BTreeMap::new();
    let mut pending = Vec::new();
    for &raw in world.source.form_ids(b"NPC_") {
        let Some(record) = world.source.read(raw) else { continue };
        let Some(npc) = world.source_key(raw) else { continue };
        let Some(race) = record.first(b"RNAM").and_then(|b| <[u8; 4]>::try_from(b).ok()).map(u32::from_le_bytes) else { continue };
        let Some(name) = world.source.read(race).and_then(|race| race.first(b"FULL").map(conv_translate::default::zstring)) else { continue };
        let female = record.first(b"ACBS").and_then(|acbs| acbs.first()).is_some_and(|flags| flags & 1 != 0);
        pending.push((npc, voice_type_editor_id(&name, female), female));
    }
    state.reserved.extend(world.source.all_form_ids().map(|raw| raw & 0x00ff_ffff));
    let mut mapper = Mapper { state, map: &mut world.mapper };
    let mut types = BTreeMap::new();
    for (npc, editor_id, female) in pending {
        let key = match names.get(&editor_id) {
            Some(key) => *key,
            None => {
                let key = super::keyed(&mut world.names, &mut mapper, "VTYP.ob", &editor_id)?;
                if key.local > 0x00ff_ffff { return Err(ConversionError::InvalidData("Oblivion voice types exhausted output FormIDs".into())); }
                names.insert(editor_id.clone(), key);
                types.insert(key, (editor_id, female));
                key
            }
        };
        by_npc.insert(npc, key);
    }
    let count = types.len();
    world.registries.insert(REGISTRY, vec![VoiceTypes { by_npc, types }]);
    Ok(count)
}

pub fn emit(world: &World, out: &mut conv_core::world::World, emitter: &mut Emitter) -> Result<usize, ConversionError> {
    let Some(voices) = voice_types(world) else { return Ok(0) };
    for (key, (editor_id, female)) in &voices.types {
        let head = TRec { sig: *b"VTYP", key: *key, flags: 0, version_control: 0, form_version: 131, version2: 0, subs: Vec::new(), sites: Vec::new(), warnings: Vec::new() };
        let mut edid = editor_id.as_bytes().to_vec();
        edid.push(0);
        let flags = ALLOW_DEFAULT_DIALOG | if *female { FEMALE } else { 0 };
        let record = emitter.bind(&world.names, &head, vec![Sub { sig: *b"EDID", data: edid }, Sub { sig: *b"DNAM", data: vec![flags] }], &[]);
        out.try_add(record)?;
    }
    Ok(voices.types.len())
}

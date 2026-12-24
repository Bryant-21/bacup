//! Reads the voice-reference SQLite index for the Voice Browser and FallTalk (Settings > Indexes builds it).

use std::path::Path;

use audio_native::voice_reference::{VoiceIndexBackend, VoiceLine};

pub struct EspVoiceIndex;

impl VoiceIndexBackend for EspVoiceIndex {
    fn build_index(&self, _: &Path, _: &str, _: &Path, _: &Path, _: &str, _: &str, _: &[String], _: &[String], _: bool) -> Result<bool, String> {
        Err("only reads voice reference indexes".into())
    }

    fn read_index(&self, db_path: &Path) -> Result<Vec<VoiceLine>, String> {
        let rows = esp_authoring_core::voice_reference::voice_reference_read_index_native(&db_path.to_string_lossy())
            .map_err(|e| e.to_string())?;
        Ok(rows
            .into_iter()
            .map(|r| VoiceLine {
                game: r.0,
                plugin: r.1,
                info_form_id: r.2,
                response_number: i64::from(r.3),
                response_text: r.4,
                response_filename: r.5,
                voice_type: r.6,
                characters: r.7,
                archive_path: r.8,
                member_path: r.9,
                topic_form_id: r.10,
                topic_text: r.11,
            })
            .collect())
    }
}

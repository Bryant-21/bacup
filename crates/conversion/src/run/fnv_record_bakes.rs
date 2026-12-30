//! Record changes a FNV/FO3 user mod makes at run time through xNVSE plugins, baked into the converted records:
//! `GenericAddForm 1` (a race's eyes) from the runner files, and B42 Inventory descriptions.

use super::*;
use crate::fnv_legacy_scripting::runner;
use conv_core::converter_ids::ConverterKey;
use conv_legacy_model::record::{FieldEntry, FieldValue, Record};
use conv_legacy_model::schema::RecordDef;
use esp_authoring_core::plugin_runtime as runtime;

/// HDPT `PNAM` Eyes.
const HDPT_TYPE_EYES: u64 = 2;
/// HDPT `DATA` Playable: the character creator lists the part.
const HDPT_FLAG_PLAYABLE: u64 = 1;

fn is_eyes_part(part: &Record, interner: &StringInterner) -> bool {
    part.fields.iter().any(|field| {
        field.sig.as_str() == "PNAM"
            && match &field.value {
                FieldValue::Uint(kind) => *kind == HDPT_TYPE_EYES,
                FieldValue::Int(kind) => *kind == HDPT_TYPE_EYES as i64,
                FieldValue::String(name) => interner.resolve(*name).is_some_and(|name| name.eq_ignore_ascii_case("Eyes")),
                _ => false,
            }
    })
}

/// The head parts a RACE lists per sex `(female, HDPT)` in its head data (`NAM0`, then `MNAM`/`FNAM` sections of `INDX` + `HEAD`).
fn race_head_parts(race: &Record) -> Vec<(bool, FormKey)> {
    let mut parts = Vec::new();
    let mut female = false;
    let mut in_head_data = false;
    for field in race.fields.iter() {
        match field.sig.as_str() {
            "NAM0" => in_head_data = true,
            _ if !in_head_data => {}
            "MNAM" => female = false,
            "FNAM" => female = true,
            "HEAD" => {
                if let FieldValue::FormKey(key) = &field.value {
                    parts.push((female, *key));
                }
            }
            "NNAM" | "INDX" => {}
            _ => break,
        }
    }
    parts
}

fn replace_field(record: &mut Record, sig: &str, value: FieldValue) {
    for field in record.fields.iter_mut().filter(|field| field.sig.as_str() == sig) {
        field.value = value.clone();
    }
}

/// An eyes head part `eid` copied from a race's own eyes part `template` (the race lists it), with `name` and, when given, `texture_set`.
fn eyes_part(template: &Record, key: FormKey, eid: &str, name: &str, texture_set: Option<FormKey>, interner: &StringInterner) -> Record {
    let mut part = template.clone();
    part.form_key = key;
    part.eid = Some(interner.intern(eid));
    replace_field(&mut part, "EDID", FieldValue::String(interner.intern(eid)));
    replace_field(&mut part, "FULL", FieldValue::String(interner.intern(name)));
    if let Some(texture_set) = texture_set {
        replace_field(&mut part, "TNAM", FieldValue::FormKey(texture_set));
    }
    if let Some(FieldEntry { value: FieldValue::Uint(flags), .. }) = part.fields.iter_mut().find(|field| field.sig.as_str() == "DATA") {
        *flags |= HDPT_FLAG_PLAYABLE;
    }
    // The hashes name the template's textures.
    part.fields.retain(|field| field.sig.as_str() != "MODT");
    part
}

fn eyes_texture_set(template: &Record, key: FormKey, eid: &str, diffuse: &str, interner: &StringInterner) -> Record {
    let mut set = template.clone();
    set.form_key = key;
    set.eid = Some(interner.intern(eid));
    replace_field(&mut set, "EDID", FieldValue::String(interner.intern(eid)));
    replace_field(&mut set, "TX00", FieldValue::String(interner.intern(diffuse)));
    set
}

/// Sets `record`'s text `signature` at its place in `definition`'s subrecord order; false when the record type has none.
fn set_text(record: &mut Record, signature: [u8; 4], text: &str, definition: &RecordDef, interner: &StringInterner) -> bool {
    let signature = conv_legacy_model::ids::SubrecordSig(signature);
    let Some(place) = definition.subrecords.iter().position(|subrecord| subrecord.id == signature.as_str()) else { return false };
    let value = FieldValue::String(interner.intern(text));
    if record.fields.iter().any(|field| field.sig == signature) {
        replace_field(record, signature.as_str(), value);
        return true;
    }
    let after = |sig: &str| definition.subrecords.iter().position(|subrecord| subrecord.id == sig).is_some_and(|at| at > place);
    let at = record.fields.iter().position(|field| after(field.sig.as_str())).unwrap_or(record.fields.len());
    record.fields.insert(at, FieldEntry { sig: signature, value });
    true
}

/// What a nameless model shows, from its file name: `clutter\\ControlPanel\\ControlPanel.NIF` is a "Control Panel".
fn model_name(model: &str) -> String {
    let stem = model.rsplit(['\\', '/']).next().and_then(|file| file.split('.').next()).unwrap_or_default();
    let mut name = String::new();
    for letter in stem.chars() {
        if letter.is_uppercase() && name.ends_with(char::is_lowercase) {
            name.push(' ');
        }
        name.push(letter);
    }
    name
}

fn text_of(raw: &[u8]) -> String {
    conv_core::legacy_text::decode(raw.strip_suffix(&[0]).unwrap_or(raw)).into_owned()
}

impl ConversionRun {
    fn write_target_record(&mut self, record: Record) -> bool {
        let own = record.form_key.plugin == self.interner.intern(&self.config.output_plugin_name);
        let written = if own && self.read_target_record_if_available(record.form_key).ok().flatten().is_some() {
            crate::target_write::replace_record_native(self.target_handle_id, record, &self.schema_target, &self.interner)
        } else {
            crate::target_write::add_record_native(self.target_handle_id, record, &self.schema_target, &self.interner)
        };
        written.is_ok()
    }

    /// The converted race a runner name binds to: the mapped race, else FO4's race for a humanoid FNV/FO3 race the converter never converts.
    fn runner_race_key(&self, context: &serde_json::Value, name: &str) -> Option<FormKey> {
        let symbol = &context["__source_form_symbols"][name.to_ascii_lowercase()];
        if let Some(source_text) = symbol["form_key"].as_str().filter(|_| symbol["signature"].as_str() == Some("RACE")) {
            let target_text = context["__mapped_form_keys"][source_text].as_str()?;
            return parse_legacy_form_key_text(target_text, &self.interner).ok();
        }
        let (_, local) = conv_rules_legacy::translate::seed::HUMANOID_RACES.iter().find(|(race, _)| race.eq_ignore_ascii_case(name))?;
        Some(FormKey { plugin: self.interner.intern("Fallout4.esm"), local: *local })
    }

    /// Bakes `GenericAddForm 1 <race> <eyes>`: per sex, a copy of the race's eyes head part showing the EYES record's name and
    /// texture, added to that part's valid races. False (the call stays run-time) when the names bind to no EYES and RACE or the race has no eyes part.
    pub(super) fn bake_race_eyes(&mut self, context: &serde_json::Value, call: &runner::RaceEyes) -> bool {
        self.try_bake_race_eyes(context, call).is_some()
    }

    fn try_bake_race_eyes(&mut self, context: &serde_json::Value, call: &runner::RaceEyes) -> Option<()> {
        let symbol = &context["__source_form_symbols"][call.eyes.to_ascii_lowercase()];
        if symbol["signature"].as_str() != Some("EYES") {
            return None;
        }
        let source_key = parse_legacy_form_key_text(symbol["form_key"].as_str()?, &self.interner).ok()?;
        let source_id = format!("{}:{:06X}", self.interner.resolve(source_key.plugin)?, source_key.local);
        let first = |sig: &str| runtime::plugin_handle_read_raw_subrecords_no_py(self.source_handle_id, &source_id, sig).ok()?.into_iter().next().map(|raw| text_of(&raw));
        let name = first("FULL").filter(|name| !name.is_empty()).unwrap_or_else(|| call.eyes.clone());
        let icon = first("ICON").filter(|icon| !icon.is_empty())?;
        let race = self.read_target_record_if_available(self.runner_race_key(context, &call.race)?).ok()??;
        let mut sources = Vec::new();
        for (female, part) in race_head_parts(&race) {
            let template = self.read_target_record_if_available(part).ok().flatten().filter(|template| is_eyes_part(template, &self.interner));
            if let Some(template) = template.filter(|_| !sources.iter().any(|(known, _)| *known == female)) {
                sources.push((female, template));
            }
        }
        if sources.is_empty() {
            return None;
        }
        let relative = icon.replace('/', "\\");
        let relative = relative.trim_start_matches('\\');
        let relative = relative.get(..9).filter(|head| head.eq_ignore_ascii_case("textures\\")).map_or(relative, |_| &relative[9..]);
        let plugin = std::path::Path::new(&self.config.output_plugin_name).file_stem()?.to_string_lossy().into_owned();
        let diffuse = format!("textures\\{plugin}\\HeadParts\\{relative}");
        let source_texture = self.config.user_mod_asset_roots.iter().map(|root| root.join("Textures").join(relative.replace('\\', "/"))).find(|path| source_vfs::is_file(&path))?;
        let destination = self.config.mod_path.as_ref()?.join("data").join(diffuse.replace('\\', "/"));
        std::fs::create_dir_all(destination.parent()?).ok()?;
        source_vfs::copy(source_texture, destination).ok()?;
        for (female, template) in sources {
            let template_set = template
                .fields
                .iter()
                .find_map(|field| match (&field.value, field.sig.as_str()) {
                    (FieldValue::FormKey(set), "TNAM") => Some(*set),
                    _ => None,
                })
                .and_then(|set| self.read_target_record_if_available(set).ok().flatten());
            let sex = if female { "Female" } else { "Male" };
            let eid = format!("{}{sex}", call.eyes);
            let identity = format!("{}|{}|{sex}", self.source_form(source_key), call.race.to_ascii_lowercase());
            let part_key = self.allocate_keyed(&ConverterKey::new("HDPT.eyes", &identity)).ok()?;
            let set_key = match template_set {
                Some(_) => Some(self.allocate_keyed(&ConverterKey::new("TXST.eyes", &identity)).ok()?),
                None => None,
            };
            if let (Some(template_set), Some(set_key)) = (&template_set, set_key) {
                if !self.write_target_record(eyes_texture_set(template_set, set_key, &eid, &diffuse, &self.interner)) {
                    return None;
                }
            }
            if !self.write_target_record(eyes_part(&template, part_key, &eid, &name, set_key, &self.interner)) {
                return None;
            }
        }
        Some(())
    }

    /// FO4 offers no E on a talking activator without a name, FNV did: Hoover Dam's control panel, which takes the override chip.
    pub(super) fn name_used_talking_activators(&mut self) -> Result<(), FnvScriptingError> {
        if !matches!(self.source, Game::Fnv | Game::Fo3) {
            return Ok(());
        }
        let mut named = Vec::new();
        for key in self.source_keys("TACT")? {
            let first = |key: FormKey, signature: &str| self.read_source(key, signature).into_iter().next();
            if first(key, "FULL").is_some_and(|name| !text_of(&name).is_empty()) {
                continue;
            }
            let (Some(model), Some(script)) = (first(key, "MODL"), first(key, "SCRI").and_then(|raw| Some(u32::from_le_bytes(raw.try_into().ok()?)))) else { continue };
            let Some(script) = self.mapper_state.as_ref().and_then(|state| state.options.source_form_key_for_raw_formid(script, &self.interner)) else { continue };
            let used = first(script, "SCTX").is_some_and(|text| text_of(&text).lines().any(|line| {
                let mut words = line.split_whitespace();
                words.next().is_some_and(|word| word.eq_ignore_ascii_case("begin")) && words.next().is_some_and(|word| word.eq_ignore_ascii_case("onactivate"))
            }));
            if used {
                named.push((self.source_raw_formid(key), model_name(&text_of(&model))));
            }
        }
        for (raw, name) in named {
            let target = raw.zip(self.mapper_state.as_mut()).and_then(|(raw, state)| FormKeyMapper::from_state(state, &self.interner).target_formkey_for_raw_formid(raw));
            let Some(mut record) = target.and_then(|key| self.read_target_record_if_available(key).ok().flatten()) else { continue };
            if self.schema_target.record_def("TACT").is_some_and(|definition| set_text(&mut record, *b"FULL", &name, definition, &self.interner)) {
                self.write_target_record(record);
            }
        }
        Ok(())
    }

    /// Bakes the B42 Inventory descriptions into the `DESC` of the converted records their EditorIDs name (an override when
    /// a master owns the record). A record type FO4 gives no description is skipped with a warning.
    pub(super) fn bake_user_mod_descriptions(&mut self) -> Result<(), FnvScriptingError> {
        if self.config.fnv_descriptions.is_empty() || !matches!(self.source, Game::Fnv | Game::Fo3) {
            return Ok(());
        }
        let descriptions: std::collections::BTreeMap<String, String> = self.config.fnv_descriptions.iter().map(|(eid, text)| (eid.to_ascii_lowercase(), text.clone())).collect();
        let context = self.runner_symbols(&descriptions.keys().cloned().collect())?;
        let output = self.interner.intern(&self.config.output_plugin_name);
        // Written after every read: a write drops the record index the next read would rebuild.
        let (mut own, mut overrides) = (Vec::new(), Vec::new());
        let (mut baked, mut unsupported, mut missing) = (0usize, Vec::new(), 0usize);
        for (name, text) in &descriptions {
            let symbol = &context["__source_form_symbols"][name];
            let target = symbol["form_key"].as_str().and_then(|source| context["__mapped_form_keys"][source].as_str()).and_then(|target| parse_legacy_form_key_text(target, &self.interner).ok());
            let Some(mut record) = target.and_then(|key| self.read_target_record_if_available(key).ok().flatten()) else {
                missing += 1;
                continue;
            };
            let signature = record.sig.as_str().to_owned();
            let supported = self.schema_target.record_def(&signature).is_some_and(|definition| set_text(&mut record, *b"DESC", text, definition, &self.interner));
            if !supported {
                unsupported.push(format!("{name} ({signature})"));
            } else if record.form_key.plugin == output {
                own.push(record);
            } else {
                overrides.push(record);
            }
        }
        let own_count = own.len();
        if crate::target_write::replace_records_native(self.target_handle_id, own, &self.schema_target, &self.interner).is_ok() {
            baked += own_count;
        }
        baked += overrides.into_iter().map(|record| self.write_target_record(record)).filter(|written| *written).count();
        let summary = format!("fnv_descriptions: {baked} B42 description(s) baked, {missing} EditorID(s) match no converted record, {} on a record type FO4 gives no description{}", unsupported.len(), if unsupported.is_empty() { String::new() } else { format!(": {}", unsupported.join(", ")) });
        self.warnings.push(self.interner.intern(&summary));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use conv_legacy_model::ids::{SigCode, SubrecordSig};

    fn key(interner: &StringInterner, plugin: &str, local: u32) -> FormKey {
        FormKey { plugin: interner.intern(plugin), local }
    }

    fn field(sig: &[u8; 4], value: FieldValue) -> FieldEntry {
        FieldEntry { sig: SubrecordSig(*sig), value }
    }

    fn definition(sigs: &[&str]) -> RecordDef {
        serde_json::from_value(serde_json::json!({"id": "WEAP", "subrecords": sigs.iter().map(|id| serde_json::json!({"id": id})).collect::<Vec<_>>()})).unwrap()
    }

    #[test]
    fn a_model_file_names_a_nameless_panel() {
        assert_eq!(model_name("clutter\\ControlPanel\\ControlPanel.NIF"), "Control Panel");
    }

    #[test]
    fn a_race_lists_its_head_parts_per_sex() {
        let interner = StringInterner::new();
        let mut race = Record::new(SigCode(*b"RACE"), key(&interner, "Fallout4.esm", 0xEAFB6));
        let (male, female, body) = (key(&interner, "Fallout4.esm", 1), key(&interner, "Fallout4.esm", 2), key(&interner, "Fallout4.esm", 3));
        race.fields = vec![
            field(b"MNAM", FieldValue::Bool(true)),
            field(b"HEAD", FieldValue::FormKey(body)),
            field(b"NAM0", FieldValue::Bool(true)),
            field(b"MNAM", FieldValue::Bool(true)),
            field(b"INDX", FieldValue::Uint(2)),
            field(b"HEAD", FieldValue::FormKey(male)),
            field(b"FNAM", FieldValue::Bool(true)),
            field(b"INDX", FieldValue::Uint(2)),
            field(b"HEAD", FieldValue::FormKey(female)),
            field(b"AHCM", FieldValue::FormKey(body)),
            field(b"HEAD", FieldValue::FormKey(body)),
        ]
        .into();
        assert_eq!(race_head_parts(&race), [(false, male), (true, female)]);
    }

    #[test]
    fn the_eyes_part_keeps_the_templates_model_and_races_and_shows_the_new_name_and_texture_set() {
        let interner = StringInterner::new();
        let template_key = key(&interner, "Fallout4.esm", 0x17A5E9);
        let mut template = Record::new(SigCode(*b"HDPT"), template_key);
        let (old_set, new_set, races) = (key(&interner, "Fallout4.esm", 0x17A5E6), key(&interner, "Mod.esm", 0x801), key(&interner, "Fallout4.esm", 0x160C43));
        template.fields = vec![
            field(b"EDID", FieldValue::String(interner.intern("MaleEyesGhoulJaundice"))),
            field(b"FULL", FieldValue::String(interner.intern("Jaundice"))),
            field(b"MODL", FieldValue::String(interner.intern("Actors\\Character\\CharacterAssets\\FaceParts\\MaleGhoulEyes.nif"))),
            field(b"MODT", FieldValue::Bytes(Default::default())),
            field(b"DATA", FieldValue::Uint(2)),
            field(b"PNAM", FieldValue::Uint(HDPT_TYPE_EYES)),
            field(b"TNAM", FieldValue::FormKey(old_set)),
            field(b"RNAM", FieldValue::FormKey(races)),
        ]
        .into();
        assert!(is_eyes_part(&template, &interner));
        let part = eyes_part(&template, key(&interner, "Mod.esm", 0x800), "AZEyeMale", "Ghoul (Blind)", Some(new_set), &interner);
        let value = |sig: &str| part.fields.iter().find(|field| field.sig.as_str() == sig).map(|field| field.value.clone());
        assert_eq!(value("EDID"), Some(FieldValue::String(interner.intern("AZEyeMale"))));
        assert_eq!(value("FULL"), Some(FieldValue::String(interner.intern("Ghoul (Blind)"))));
        assert_eq!(value("TNAM"), Some(FieldValue::FormKey(new_set)));
        assert_eq!(value("RNAM"), Some(FieldValue::FormKey(races)));
        assert_eq!(value("DATA"), Some(FieldValue::Uint(3)));
        assert_eq!(value("MODT"), None);
        assert!(value("MODL").is_some());
        assert_eq!(template.fields.len(), 8, "the template is only copied");
    }

    #[test]
    fn a_description_lands_in_schema_order_or_is_refused_without_a_desc_slot() {
        let interner = StringInterner::new();
        let weapon = definition(&["EDID", "FULL", "MODL", "DESC", "DNAM"]);
        let mut record = Record::new(SigCode(*b"WEAP"), key(&interner, "Mod.esm", 0x800));
        record.fields = vec![field(b"EDID", FieldValue::None), field(b"FULL", FieldValue::None), field(b"DNAM", FieldValue::None)].into();
        assert!(set_text(&mut record, *b"DESC", "A fish.", &weapon, &interner));
        assert_eq!(record.fields.iter().map(|field| field.sig.as_str()).collect::<Vec<_>>(), ["EDID", "FULL", "DESC", "DNAM"]);
        assert!(set_text(&mut record, *b"DESC", "Again.", &weapon, &interner));
        assert_eq!(record.fields.iter().filter(|field| field.sig.as_str() == "DESC").count(), 1);
        assert_eq!(record.fields[2].value, FieldValue::String(interner.intern("Again.")));
        assert!(!set_text(&mut record, *b"DESC", "No.", &definition(&["EDID", "FULL"]), &interner));
    }
}

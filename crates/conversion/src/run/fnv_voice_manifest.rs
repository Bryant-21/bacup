use super::*;
use crate::fnv_legacy_scripting::dialogue::response_transcripts;
use crate::fnv_legacy_scripting::voice::{
    FnvVoiceManifest, VoiceGap, VoiceInfoInput, VoiceManifestStats, VoiceOrigin, build_voice_manifest, index_voice_files,
};
use crate::merge_sources::LegacyRuntimeOriginRow;

/// Oblivion voices by `<root>/sound/voice/<plugin>/<race>/<m|f>/<quest>_<topic>_<info id>_<response>.(ogg|mp3)`:
/// [`index_voice_files`] with `<race>/<sex>` as the voice-type folder. An OGG is a decoded remastered line, an MP3 the 2006 one.
fn index_oblivion_voice_files(roots: &[PathBuf]) -> crate::fnv_legacy_scripting::voice::VoiceFileIndex {
    let mut index = crate::fnv_legacy_scripting::voice::VoiceFileIndex::new();
    let list = |dir: &std::path::Path| source_vfs::read_dir(dir).into_iter().flatten().filter(|p| source_vfs::is_dir(&p));
    let name = |path: &std::path::Path| path.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
    for root in roots {
        for plugin in list(&root.join("sound").join("voice")) {
            for race in list(&plugin) {
                for sex in list(&race) {
                    for file in source_vfs::read_dir(&sex).into_iter().flatten() {
                        let file_name = name(&file);
                        let Some(stem) = file_name.strip_suffix(".ogg").or_else(|| file_name.strip_suffix(".mp3")) else { continue };
                        let mut parts = stem.rsplit('_');
                        let (Some(response), Some(info)) = (parts.next().and_then(|r| r.parse().ok()), parts.next()) else { continue };
                        let Some(info) = (info.len() == 8).then(|| u32::from_str_radix(info, 16).ok()).flatten() else { continue };
                        index.entry((name(&plugin), info, response)).or_default().insert(format!("{}/{}", name(&race), name(&sex)));
                    }
                }
            }
        }
    }
    index
}

impl ConversionRun {
    /// One manifest entry per source OGG of each written INFO response, as `(source, target)` INFO keys; `unwritten` INFOs with source audio are gaps.
    pub(crate) fn fnv_voice_manifest(
        &self,
        infos: &[(FormKey, FormKey)],
        unwritten: &[(FormKey, FormKey, String)],
    ) -> Result<(FnvVoiceManifest, VoiceManifestStats), FnvScriptingError> {
        let mut lap = std::time::Instant::now();
        let roots: Vec<PathBuf> =
            self.config.source_extracted_dir.iter().chain(&self.config.additional_source_asset_roots).cloned().collect();
        let index = if self.source == Game::Oblivion { index_oblivion_voice_files(&roots) } else { index_voice_files(&roots) };
        self.voice_manifest_lap("index_voice_files", &mut lap);
        let local_of = |key: &str| key.split('@').next().and_then(|hex| u32::from_str_radix(hex, 16).ok());
        let origins: HashMap<u32, &LegacyRuntimeOriginRow> = self
            .config
            .legacy_runtime_origins
            .iter()
            .filter(|row| row.signature == "INFO")
            .filter_map(|row| Some((local_of(&row.merged_form_key)? & 0x00FF_FFFF, row)))
            .collect();
        let input_for = |source: FormKey, target: FormKey| -> Result<VoiceInfoInput, FnvScriptingError> {
            let record = read_record_relayout_by_form_key(self.source_handle_id, &source, &self.schema_source, &self.interner, None)
                .map_err(|error| FnvScriptingError::Setup(format!("read INFO {:06X} for voice: {error}", source.local)))?;
            let origin = if origins.is_empty() {
                // An unmerged source: the INFO's own plugin and id name its voice files.
                self.interner.resolve(source.plugin).map(|plugin| VoiceOrigin {
                    plugin: plugin.to_string(),
                    root_key: format!("{}-base", self.source.as_str()),
                    info_local: source.local & 0x00FF_FFFF,
                })
            } else {
                origins.get(&(source.local & 0x00FF_FFFF)).and_then(|row| VoiceOrigin::from_runtime_origin(row))
            };
            Ok(VoiceInfoInput {
                target_info_local: target.local & 0x00FF_FFFF,
                origin,
                responses: response_transcripts(&record, &self.interner),
            })
        };
        let mut inputs = Vec::with_capacity(infos.len());
        let mut outside_output = 0;
        for &(source, target) in infos {
            if !self.interner.resolve(target.plugin).is_some_and(|p| p.eq_ignore_ascii_case(&self.config.output_plugin_name)) {
                outside_output += 1;
                continue;
            }
            inputs.push(input_for(source, target)?);
        }
        let unwritten_inputs = unwritten.iter().map(|&(source, target, _)| input_for(source, target)).collect::<Result<Vec<_>, _>>()?;
        self.voice_manifest_lap("read_infos", &mut lap);
        let source_plugin = infos.iter().map(|(source, _)| source).chain(unwritten.iter().map(|(source, ..)| source)).next().map(|source| source.plugin);
        let mut voice_types = HashMap::<String, Result<String, String>>::new();
        let base_masters = std::cell::OnceCell::new();
        let mut target_voice_type = |_: &VoiceOrigin, folder: &str| {
            voice_types
                .entry(folder.to_string())
                .or_insert_with(|| self.target_voice_type_edid(source_plugin, base_masters.get_or_init(|| self.voice_base_masters()), folder))
                .clone()
        };
        let (mut manifest, mut stats) = build_voice_manifest(&inputs, &index, &self.config.output_plugin_name, &mut target_voice_type);
        self.voice_manifest_lap("build_with_voice_types", &mut lap);
        stats.infos += outside_output;
        if outside_output > 0 {
            stats.unresolved.insert("target INFO is not in the output plugin".into(), outside_output);
        }
        // An INFO that was not written loses its audio with it: listed once, with the record's receipt.
        let (lost, _) = build_voice_manifest(&unwritten_inputs, &index, &self.config.output_plugin_name, &mut target_voice_type);
        let silent: std::collections::BTreeSet<&str> =
            lost.gaps.iter().filter(|gap| gap.source_voice_type.is_none()).map(|gap| gap.info_form_id.as_str()).collect();
        for (input, (_, _, reason)) in unwritten_inputs.iter().zip(unwritten) {
            let info_form_id = format!("{:08X}", input.target_info_local);
            if silent.contains(info_form_id.as_str()) {
                continue;
            }
            *stats.unresolved.entry("voiced INFO was not written".into()).or_default() += 1;
            manifest.gaps.push(VoiceGap {
                info_form_id,
                origin_plugin: input.origin.as_ref().map(|origin| origin.plugin.clone()),
                source_info_form_id: input.origin.as_ref().map(|origin| format!("{:08X}", origin.info_local)),
                source_voice_type: None,
                reason: format!("INFO not written: {reason}"),
            });
        }
        self.voice_manifest_lap("unwritten_gaps", &mut lap);
        manifest.gaps.sort_by(|a, b| (&a.info_form_id, &a.source_voice_type, &a.reason).cmp(&(&b.info_form_id, &b.source_voice_type, &b.reason)));
        Ok((manifest, stats))
    }

    fn voice_manifest_lap(&self, step: &str, lap: &mut std::time::Instant) {
        let parent = ("parent".to_string(), serde_json::json!("fnv_legacy_scripting:voice_manifest"));
        self.event_tx.timing(format!("fnv_legacy_scripting:voice_manifest:{step}"), lap.elapsed().as_secs_f64(), vec![parent]);
        *lap = std::time::Instant::now();
    }

    /// A user mod's base masters by plugin name, last loaded first (none for a base conversion). A master that fails
    /// to load leaves its voice types unresolved.
    fn voice_base_masters(&self) -> Vec<(String, OwnedPluginHandle)> {
        self.config
            .user_mod_base_masters
            .iter()
            .rev()
            .filter_map(|path| Some((path.file_name()?.to_string_lossy().into_owned(), OwnedPluginHandle::load_index(path, self.source.as_str()).ok()?)))
            .collect()
    }

    /// The FO4 VTYP EditorID a source voice-type folder converts to. FNV names the folder after the speaker's VTYP wherever
    /// it is defined, so a user mod's lines for a base voice type resolve through the base master and the mapper's seed.
    fn target_voice_type_edid(&self, source_plugin: Option<Sym>, base_masters: &[(String, OwnedPluginHandle)], folder: &str) -> Result<String, String> {
        if self.source == Game::Oblivion {
            let (race, sex) = folder.rsplit_once('/').ok_or("Oblivion voice folder is not <race>/<sex>")?;
            let editor_id = conv_rules_legacy::translate::oblivion::voices::voice_type_editor_id(race, sex.eq_ignore_ascii_case("f"));
            let written = esp_authoring_core::plugin_runtime::plugin_handle_find_record_object_id_by_editor_id_no_py(self.target_handle_id, "VTYP", &editor_id);
            return match written {
                Ok(Some(_)) => Ok(editor_id),
                _ => Err("no converted NPC speaks with this Oblivion race and sex".into()),
            };
        }
        let find = |handle: u64| {
            esp_authoring_core::plugin_runtime::plugin_handle_find_record_object_id_by_editor_id_no_py(handle, "VTYP", folder).ok().flatten()
        };
        let source = match find(self.source_handle_id) {
            Some(local) => FormKey { plugin: source_plugin.ok_or("no source plugin")?, local },
            None => base_masters
                .iter()
                .find_map(|(name, handle)| find(handle.id()).map(|local| FormKey { plugin: self.interner.intern(name), local }))
                .ok_or("voice-type folder names no VTYP in the plugin or its masters")?,
        };
        let target = self
            .mapper_state
            .as_ref()
            .and_then(|state| state.source_to_target.get(&source))
            .copied()
            .ok_or("source VTYP has no target mapping")?;
        let record = self.read_target_record_if_available(target).ok().flatten().ok_or("target VTYP record is not readable")?;
        record.eid.and_then(|eid| self.interner.resolve(eid)).map(str::to_string).ok_or_else(|| "target VTYP has no EditorID".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_base_voice_type_folder_resolves_through_the_base_master() {
        use conv_core::plugin::{Plugin, Rec, Sub};
        let temp = tempfile::tempdir().unwrap();
        let vtyp = |id, eid: &str| Rec {
            sig: *b"VTYP", form_id: id, flags: 0, version_control: 0, form_version: 0, version2: 0,
            subs: vec![Sub { sig: *b"EDID", data: format!("{eid}\0").into_bytes() }],
        };
        let write = |name: &str, masters: &[&str], records: &[Rec]| {
            let path = temp.path().join(name);
            std::fs::write(&path, Plugin::from_records(name, masters, records).unwrap().bytes()).unwrap();
            path
        };
        let base_path = write("FalloutNV.esm", &[], &[vtyp(0x0A_0001, "RobotProtectron")]);
        let mod_path = write("Mod.esp", &["FalloutNV.esm"], &[vtyp(0x0100_0800, "TFLegionBlackAliceVT")]);
        let converted_path = write("FNV.esm", &["Fallout4.esm"], &[vtyp(0x010A_0001, "RobotProtectron")]);
        let source = OwnedPluginHandle::load(&mod_path, "fnv", None).unwrap();
        let target = OwnedPluginHandle::new("Mod.esp", "fo4");
        let converted = OwnedPluginHandle::load(&converted_path, "fo4", None).unwrap();
        let owned = create_run(RunParams { source: Game::Fnv, target: Game::Fo4, source_handle_id: source.id(), target_handle_id: target.id(),
            master_handle_ids: vec![converted.id()],
            config: RunConfig { output_plugin_name: "Mod.esp".into(), user_mod: true, user_mod_base_masters: vec![base_path], ..Default::default() } }).unwrap();
        owned.with(|run| {
            let mut state = MapperState::new([], MapperOptions { output_plugin_name: "Mod.esp".into(), source_plugin_name: "Mod.esp".into(),
                source_master_names: vec!["FalloutNV.esm".into()], ..MapperOptions::default() });
            state.source_to_target.insert(FormKey { local: 0x0A_0001, plugin: run.interner.intern("FalloutNV.esm") }, FormKey { local: 0x0A_0001, plugin: run.interner.intern("FNV.esm") });
            run.mapper_state = Some(state);
            let source_plugin = Some(run.interner.intern("Mod.esp"));
            let base_masters = run.voice_base_masters();
            assert_eq!(run.target_voice_type_edid(source_plugin, &base_masters, "robotprotectron"), Ok("RobotProtectron".to_string()));
            assert_eq!(
                run.target_voice_type_edid(source_plugin, &base_masters, "tfblackalicevt"),
                Err("voice-type folder names no VTYP in the plugin or its masters".to_string())
            );
            assert!(run.target_voice_type_edid(source_plugin, &[], "robotprotectron").is_err(), "without base masters the base voice type stays unknown");
            Ok::<_, RunError>(())
        }).unwrap();
    }
}

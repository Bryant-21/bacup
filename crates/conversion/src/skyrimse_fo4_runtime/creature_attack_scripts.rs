use conv_core::error::ConversionError;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use conv_legacy_model::record::{FieldValue, Record};

use super::creature_candidate_adapter::SkyrimCreatureConvertedArtifact;

mod ports;

#[derive(serde::Serialize, serde::Deserialize)]
struct AttackScriptReceipt {
    source_script: String,
    source_pex_blake3: String,
    source_manifest: super::papyrus::GeneratedPscManifestRow,
    runtime_path: String,
    pex_blake3: String,
    target_game: String,
}

pub(crate) fn target_script_name(source: &str) -> Option<&'static str> {
    ports::SCRIPT_PORTS
        .iter()
        .find_map(|(original, target)| original.eq_ignore_ascii_case(source).then_some(*target))
}

pub(crate) fn required_attack_scripts(record: &Record) -> Result<BTreeSet<String>, ConversionError> {
    let mut required = BTreeSet::new();
    if !matches!(&record.sig.0, b"MGEF" | b"QUST" | b"ACTI") {
        return Ok(required);
    }
    for field in &record.fields {
        if field.sig.0 != *b"VMAD" {
            continue;
        }
        let FieldValue::Bytes(bytes) = &field.value else {
            return Err(ConversionError::InvalidData("creature attack VMAD is not binary".to_string()));
        };
        let mut bytes = bytes.to_vec();
        crate::fixups::quest_script_vmad::map_top_level_script_names(&mut bytes, &mut |name| {
            if target_script_name(name).is_some() {
                required.insert(name.to_ascii_lowercase());
            }
            None
        })
        .ok_or_else(|| ConversionError::InvalidData("cannot read creature attack VMAD script bindings".to_string()))?;
    }
    Ok(required)
}

pub(crate) fn has_unported_attack_scripts(record: &Record) -> bool {
    let mut unsupported = false;
    for field in record.fields.iter().filter(|field| field.sig.0 == *b"VMAD") {
        let FieldValue::Bytes(bytes) = &field.value else {
            return true;
        };
        let mut bytes = bytes.to_vec();
        if crate::fixups::quest_script_vmad::map_top_level_script_names(&mut bytes, &mut |name| {
            unsupported |= target_script_name(name).is_none();
            None
        })
        .is_none()
        {
            return true;
        }
    }
    unsupported
}

pub(crate) fn attack_script_form_references(
    record: &Record,
    plugin_name: &str,
    masters: &[String],
    interner: &conv_legacy_model::sym::StringInterner,
) -> Result<Vec<(String, conv_legacy_model::ids::FormKey)>, ConversionError> {
    if required_attack_scripts(record)?.is_empty() {
        return Ok(Vec::new());
    }
    fn collect(
        value: &serde_json::Value,
        path: String,
        interner: &conv_legacy_model::sym::StringInterner,
        output: &mut Vec<(String, conv_legacy_model::ids::FormKey)>,
    ) -> Result<(), ConversionError> {
        match value {
            serde_json::Value::Object(object) => {
                if let Some(reference) = object.get("reference") {
                    let plugin = reference
                        .get("plugin")
                        .and_then(serde_json::Value::as_str)
                        .ok_or_else(|| ConversionError::InvalidData(format!("unresolved source VMAD master at {path}")))?;
                    let local = reference
                        .get("object_id")
                        .and_then(serde_json::Value::as_str)
                        .and_then(|value| u32::from_str_radix(value, 16).ok())
                        .ok_or_else(|| ConversionError::InvalidData(format!("invalid source VMAD FormID at {path}")))?;
                    output.push((
                        path,
                        conv_legacy_model::ids::FormKey {
                            plugin: interner.intern(plugin),
                            local,
                        },
                    ));
                } else {
                    for (name, value) in object {
                        collect(value, format!("{path}.{name}"), interner, output)?;
                    }
                }
            }
            serde_json::Value::Array(values) => {
                for (index, value) in values.iter().enumerate() {
                    collect(value, format!("{path}[{index}]"), interner, output)?;
                }
            }
            _ => {}
        }
        Ok(())
    }
    let mut references = Vec::new();
    for (index, field) in record
        .fields
        .iter()
        .enumerate()
        .filter(|(_, field)| field.sig.0 == *b"VMAD")
    {
        let FieldValue::Bytes(bytes) = &field.value else {
            return Err(ConversionError::InvalidData("creature attack VMAD is not binary".to_string()));
        };
        let mut filtered = bytes.to_vec();
        if record.sig.0 == *b"QUST" {
            crate::fixups::quest_script_vmad::retain_standalone_scripts(&mut filtered, &|name| {
                name.eq_ignore_ascii_case("MG01QuestScript")
            })
            .ok_or(ConversionError::InvalidData("cannot read creature callback quest VMAD".into()))?;
        }
        let payload = esp_authoring_core::plugin_runtime::authoring::authoring_serialize::compact_vmad_payload_json(&filtered, masters, plugin_name, Some("MGEF"))
            .ok_or_else(|| ConversionError::InvalidData("cannot resolve creature attack script properties".to_string()))?;
        collect(
            &payload,
            format!("VMAD[{index}]"),
            interner,
            &mut references,
        )?;
    }
    Ok(references)
}

#[cfg(test)]
pub(crate) fn rewrite_attack_script_bindings(record: &mut Record) -> Result<(), ConversionError> {
    if !matches!(&record.sig.0, b"MGEF" | b"QUST" | b"ACTI") {
        return Ok(());
    }
    for field in &mut record.fields {
        if field.sig.0 != *b"VMAD" {
            continue;
        }
        let FieldValue::Bytes(bytes) = &mut field.value else {
            return Err(ConversionError::InvalidData("creature attack VMAD is not binary".to_string()));
        };
        let mut rewritten = bytes.to_vec();
        crate::fixups::quest_script_vmad::map_top_level_script_names(&mut rewritten, &mut |name| {
            target_script_name(name).map(str::to_owned)
        })
        .ok_or_else(|| ConversionError::InvalidData("cannot rewrite creature attack VMAD script bindings".to_string()))?;
        *bytes = rewritten.into();
    }
    Ok(())
}

#[cfg(test)]
pub(crate) fn bind_attack_script_actor_values(
    record: &mut Record,
    mapper: &conv_legacy_model::formkey_mapper::FormKeyMapper<'_>,
    interner: &conv_legacy_model::sym::StringInterner,
) -> Result<(), ConversionError> {
    if record.sig.0 != *b"MGEF" {
        return Ok(());
    }
    for field in record
        .fields
        .iter_mut()
        .filter(|field| field.sig.0 == *b"VMAD")
    {
        let FieldValue::Bytes(bytes) = &mut field.value else {
            return Err(ConversionError::InvalidData("creature script VMAD is not binary".into()));
        };
        let mut rewritten = bytes.to_vec();
        crate::fixups::quest_script_vmad::add_top_level_object_properties(
            &mut rewritten,
            &mut |script| {
                ports::actor_values(script)
                    .iter()
                    .map(|name| {
                        let local = match *name {
                            "Health" => 0x2D4,
                            "Aggression" => 0x2BC,
                            "Confidence" => 0x2BD,
                            "Variable06" => 0x306,
                            "Variable07" => 0x307,
                            "Magicka" => 0,
                            _ => return None,
                        };
                        let target = if local != 0 {
                            conv_legacy_model::ids::FormKey {
                                plugin: interner.intern("Fallout4.esm"),
                                local,
                            }
                        } else {
                            let source = super::magic_resources::magic_resource_source_key(
                                &FieldValue::String(interner.intern(name)),
                                interner,
                            )?;
                            mapper.lookup(source)?
                        };
                        Some((
                            format!("B21AV_{name}"),
                            mapper.raw_formid_for_target(target)?,
                        ))
                    })
                    .collect()
            },
        )
        .ok_or_else(|| {
            ConversionError::InvalidData("cannot bind creature script actor value properties after FormID mapping".to_string())
        })?;
        *bytes = rewritten.into();
    }
    Ok(())
}

/// The converted actor value of a Skyrim name, as `Game.GetFormFromFile` arguments.
pub(crate) fn converted_actor_value(run: &crate::run::ConversionRun, name: &str) -> Option<(u32, String)> {
    use conv_translate::default::hand::{SKYRIM_ACTOR_VALUES, skyrim_actor_value_target};
    let (_, index) = SKYRIM_ACTOR_VALUES.iter().find(|(known, _)| known.eq_ignore_ascii_case(name))?;
    let (plugin, local) = skyrim_actor_value_target(*index)??;
    if plugin == "Fallout4.esm" {
        return Some((local, plugin.into()));
    }
    let source = conv_legacy_model::ids::FormKey { plugin: run.interner.intern(plugin), local };
    let target = run.mapper_state.as_ref()?.source_to_target.get(&source)?;
    Some((target.local, run.interner.resolve(target.plugin)?.to_string()))
}

fn port_source(source_name: &str, bytes: &[u8], actor_value: ports::ActorValueLookup) -> Result<String, ConversionError> {
    let target = target_script_name(source_name)
        .ok_or_else(|| ConversionError::Unsupported(format!("unsupported Skyrim attack script {source_name}")))?;
    let pex = papyrus_core::pex::parse_pex_bytes(bytes)?;
    if pex.game_id != 1
        || pex.objects.len() != 1
        || !pex.objects[0].name.eq_ignore_ascii_case(source_name)
        || !pex.objects[0].parent.eq_ignore_ascii_case(
            if source_name.eq_ignore_ascii_case("MG01QuestScript") {
                "Quest"
            } else {
                "ActiveMagicEffect"
            },
        )
    {
        return Err(ConversionError::InvalidData(format!(
            "unexpected Skyrim attack PEX class for {source_name}"
        )));
    }
    let mut ast = papyrus_core::decompiler::decompile(
        &pex,
        &papyrus_core::decompiler::DecompileOptions {
            type_aliases: ports::SCRIPT_PORTS
                .iter()
                .map(|(source, target)| (source.to_ascii_lowercase(), target.to_string()))
                .collect(),
            skip_internal_functions: true,
            fo4_api_compat: true,
            ..Default::default()
        },
    )?;
    ast.name = target.to_string();
    ports::adapt(&mut ast, actor_value)?;
    Ok(papyrus_core::emitter::emit_script(&ast))
}

/// The staged scripts, and one line for each script that could not be ported (a mod's own copy, mostly): its record keeps the
/// script name, which Fallout 4 ignores when the script is not there, so the rest of the conversion does not need it.
pub(crate) fn stage_attack_scripts(
    names: &BTreeSet<String>,
    source_data_root: &Path,
    staging_root: &Path,
    imports: &[String],
    flags: Option<&str>,
    actor_value: ports::ActorValueLookup,
) -> Result<(BTreeMap<String, SkyrimCreatureConvertedArtifact>, Vec<String>), ConversionError> {
    let mut artifacts = BTreeMap::new();
    let mut failures = Vec::new();
    let mut receipts = Vec::new();
    std::fs::create_dir_all(staging_root).map_err(ConversionError::external)?;
    let mut names = names.clone();
    if names
        .iter()
        .any(|name| name.eq_ignore_ascii_case("MG01FireEffectScript"))
    {
        names.insert("mg01questscript".into());
    }
    let mut sources = BTreeMap::new();
    for source_name in &names {
        let target_name = target_script_name(source_name)
            .ok_or_else(|| ConversionError::Unsupported(format!("unsupported Skyrim attack script {source_name}")))?;
        let source_path = source_data_root.join(format!("Scripts/{source_name}.pex"));
        let ported = source_vfs::read(&source_path)
            .map_err(|error| ConversionError::context(format!("read {}: {error}", source_path.display()), error))
            .and_then(|bytes| Ok((port_source(source_name, &bytes, actor_value)?, bytes)));
        let (source, source_bytes) = match ported {
            Ok(ported) => ported,
            Err(error) => {
                failures.push(format!("{source_name}: {error}"));
                continue;
            }
        };
        let source_artifact = super::papyrus::SkyrimPscSourceArtifact {
            class_name: target_name.to_string(),
            source,
            kind: super::papyrus::SkyrimPscKind::RecordScript,
            required: true,
        };
        sources.insert(source_name.clone(), (source_bytes, source_artifact));
    }
    let artifacts_to_emit: Vec<_> = sources
        .values()
        .map(|(_, artifact)| artifact.clone())
        .collect();
    let manifests = super::papyrus::emit_script_sources(staging_root, &artifacts_to_emit)?;
    let mut batch_imports = vec![
        staging_root
            .join("Scripts/Source/User")
            .to_string_lossy()
            .into_owned(),
    ];
    batch_imports.extend_from_slice(imports);
    for ((source_name, (source_bytes, source_artifact)), manifest) in
        sources.into_iter().zip(manifests)
    {
        let target_name = &source_artifact.class_name;
        let compiled = papyrus_core::compiler::compile_source_with_path(
            &source_artifact.source,
            &batch_imports,
            papyrus_core::profile::Game::Fo4,
            flags,
            Some(
                &staging_root
                    .join(&manifest.relative_source_path)
                    .to_string_lossy(),
            ),
        );
        let Some(bytes) = compiled.pex_bytes.filter(|_| compiled.ok) else {
            failures.push(format!("{source_name}: compile: {:?}", compiled.diagnostics));
            continue;
        };
        let pex = papyrus_core::pex::parse_pex_bytes(&bytes)?;
        if pex.game_id != 2 || pex.objects.len() != 1 || pex.objects[0].name != *target_name {
            return Err(ConversionError::InvalidData(format!(
                "invalid Fallout 4 attack script output for {source_name}"
            )));
        }
        let runtime_path = format!("Scripts/{target_name}.pex");
        let output = staging_root.join("data").join(&runtime_path);
        std::fs::create_dir_all(output.parent().unwrap()).map_err(ConversionError::external)?;
        std::fs::write(&output, &bytes).map_err(ConversionError::external)?;
        let receipt = AttackScriptReceipt {
            source_script: source_name.clone(),
            source_pex_blake3: blake3::hash(&source_bytes).to_hex().to_string(),
            source_manifest: manifest,
            runtime_path: runtime_path.clone(),
            pex_blake3: blake3::hash(&bytes).to_hex().to_string(),
            target_game: "fo4".to_string(),
        };
        std::fs::write(
            staging_root.join(format!("{target_name}.json")),
            serde_json::to_vec_pretty(&receipt).map_err(ConversionError::external)?,
        )
        .map_err(|error| ConversionError::external(error))?;
        receipts.push(receipt);
        artifacts.insert(
            source_name.clone(),
            SkyrimCreatureConvertedArtifact {
                runtime_path,
                source_path: output,
            },
        );
    }
    std::fs::write(
        staging_root.join("attack_scripts.json"),
        serde_json::to_vec_pretty(&receipts).map_err(ConversionError::external)?,
    )
    .map_err(|error| ConversionError::external(error))?;
    Ok((artifacts, failures))
}

pub(crate) fn publish_attack_scripts(staging_root: &Path, mod_root: &Path) -> Result<(), ConversionError> {
    validate_attack_script_publication(staging_root, staging_root)?;
    for receipt in read_receipts(staging_root)? {
        for relative in [
            receipt.source_manifest.relative_source_path,
            format!("data/{}", receipt.runtime_path),
        ] {
            let output = mod_root.join(&relative);
            std::fs::create_dir_all(output.parent().unwrap()).map_err(ConversionError::external)?;
            source_vfs::copy(staging_root.join(relative), &output)
                .map_err(|error| ConversionError::context(format!("publish attack script {}: {error}", output.display()), error))?;
        }
    }
    validate_attack_script_publication(staging_root, mod_root)
}

fn read_receipts(staging_root: &Path) -> Result<Vec<AttackScriptReceipt>, ConversionError> {
    let path = staging_root.join("attack_scripts.json");
    serde_json::from_slice(
        &source_vfs::read(&path).map_err(|error| ConversionError::context(format!("read {}: {error}", path.display()), error))?,
    ).map_err(ConversionError::external)
}

pub(crate) fn validate_attack_script_publication(
    staging_root: &Path,
    mod_root: &Path,
) -> Result<(), ConversionError> {
    for receipt in read_receipts(staging_root)? {
        let target_name = target_script_name(&receipt.source_script)
            .ok_or_else(|| ConversionError::InvalidData(format!("unknown attack script receipt {}", receipt.source_script)))?;
        if receipt.target_game != "fo4"
            || receipt.runtime_path != format!("Scripts/{target_name}.pex")
            || receipt.source_manifest.relative_source_path
                != format!("Scripts/Source/User/{target_name}.psc")
        {
            return Err(ConversionError::InvalidData(format!("invalid attack script receipt for {target_name}")));
        }
        for (relative, expected) in [
            (
                receipt.source_manifest.relative_source_path,
                receipt.source_manifest.source_blake3,
            ),
            (format!("data/{}", receipt.runtime_path), receipt.pex_blake3),
        ] {
            let bytes = source_vfs::read(mod_root.join(&relative))
                .map_err(|error| ConversionError::context(format!("required creature attack script {relative}: {error}"), error))?;
            if blake3::hash(&bytes).to_hex().as_str() != expected {
                return Err(ConversionError::InvalidData(format!(
                    "required creature attack script changed: {relative}"
                )));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;

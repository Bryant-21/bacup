use conv_core::error::ConversionError;
// Phase `synthesize_drivers`: rewrites behavior HKX files in mod_path/data/<meshes_subdir>/ (param `meshes_subdir`, default "meshes") with internally driven telemetry variable chains (hkbDampingModifier + hkbModifierGenerator).
// assets_written = files with at least one chain injected; warnings = files that could not be unpacked or re-packed; records_dropped = chains injected across all files.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use havok_native::hkx::types::HkxValue;
use havok_native::hkx::{HkxFile, HkxMember};

use crate::hkx_post::postprocess_scan::{entry_is_dir, read_asset_dir};
use crate::phase::progress::ProgressReporter;
use crate::phase::{LogLevel, Phase, PhaseCtx, PhaseError, PhaseEvent, PhaseReport};
use regen_core::{AssetJob, DataPath, ItemFailure, JobCx, JobKey, JobKind, Jobs};

const DRIVERS_YAML: &str = include_str!("havok/drivers.yaml");

#[derive(Debug, Clone)]
struct VariablePattern {
    ramp_events: Vec<String>,
    decay_events: Vec<String>,
    ramp_target: f64,
    decay_target: f64,
    ramp_damping_kp: f64,
    decay_damping_kp: f64,
}

impl Default for VariablePattern {
    fn default() -> Self {
        Self {
            ramp_events: vec!["WeaponFire".into()],
            decay_events: vec!["WeaponSheathe".into()],
            ramp_target: 1.0,
            decay_target: 0.0,
            ramp_damping_kp: 0.15,
            decay_damping_kp: 0.15,
        }
    }
}

#[derive(Debug)]
struct DriverConfig {
    variable_patterns: HashMap<String, VariablePattern>,
    telemetry_sinks: Vec<String>,
    internal_writer_classes: HashSet<String>,
}

impl DriverConfig {
    fn load(yaml_text: &str) -> Result<Self, ConversionError> {
        let raw: serde_json::Value = serde_yaml_to_json(yaml_text)?;

        let variable_patterns = {
            let mut map = HashMap::new();
            if let Some(patterns) = raw.get("variable_patterns").and_then(|v| v.as_object()) {
                for (name, pat) in patterns {
                    let damping_kp = pat
                        .get("damping_kp")
                        .and_then(|v| v.as_f64())
                        .unwrap_or(0.15);
                    let p = VariablePattern {
                        ramp_events: string_list_from_value(pat.get("ramp_events")),
                        decay_events: string_list_from_value(pat.get("decay_events")),
                        ramp_target: pat
                            .get("ramp_target")
                            .and_then(|v| v.as_f64())
                            .unwrap_or(1.0),
                        decay_target: pat
                            .get("decay_target")
                            .and_then(|v| v.as_f64())
                            .unwrap_or(0.0),
                        ramp_damping_kp: pat
                            .get("ramp_damping_kp")
                            .and_then(|v| v.as_f64())
                            .unwrap_or(damping_kp),
                        decay_damping_kp: pat
                            .get("decay_damping_kp")
                            .and_then(|v| v.as_f64())
                            .unwrap_or(damping_kp),
                    };
                    map.insert(name.to_lowercase(), p);
                }
            }
            map
        };

        let telemetry_sinks = string_list_from_value(raw.get("telemetry_sinks"));

        let internal_writer_classes: HashSet<String> = {
            let mut s: HashSet<String> = string_list_from_value(raw.get("internal_writer_classes"))
                .into_iter()
                .map(|c| c.to_lowercase())
                .collect();
            // Always treated as writers, whatever the YAML lists.
            s.insert("hkbdampingmodifier".into());
            s.insert("bstimermodifier".into());
            s
        };

        Ok(Self {
            variable_patterns,
            telemetry_sinks,
            internal_writer_classes,
        })
    }

    fn resolve_pattern(&self, var_name: &str, sink: &str) -> VariablePattern {
        let name_key = var_name.to_lowercase();
        if let Some(p) = self.variable_patterns.get(&name_key) {
            return p.clone();
        }
        let sink_key = sink.split('.').last().unwrap_or(sink).to_lowercase();
        if let Some(p) = self.variable_patterns.get(&sink_key) {
            return p.clone();
        }
        VariablePattern::default()
    }
}

pub struct SynthesizeDriversPhase;

impl Phase for SynthesizeDriversPhase {
    fn name(&self) -> &'static str {
        "synthesize_drivers"
    }

    fn run(&self, ctx: &mut PhaseCtx<'_>) -> Result<PhaseReport, PhaseError> {
        let p = ctx.params;

        let meshes_subdir = p
            .get("meshes_subdir")
            .and_then(|v| v.as_str())
            .unwrap_or("meshes")
            .to_string();

        let meshes_dir = ctx.mod_path.join("data").join(&meshes_subdir);
        let data_root = ctx.mod_path.join("data");

        let discovery_started = std::time::Instant::now();
        let hkx_files = find_behavior_hkx_files(&meshes_dir);
        let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
            phase: "synthesize_drivers",
            level: LogLevel::Info,
            message: format!(
                "Behavior driver discovery: {} file(s) in {:.3}s",
                hkx_files.len(),
                discovery_started.elapsed().as_secs_f64()
            ),
        });

        let total = hkx_files.len() as u32;

        if hkx_files.is_empty() {
            let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
                phase: "synthesize_drivers",
                level: LogLevel::Info,
                message: "No behavior HKX files in mod output — skipping driver synthesis".into(),
            });
            let _ = ctx.run.event_tx.try_send(PhaseEvent::Progress {
                phase: "synthesize_drivers",
                current: 0,
                total: 0,
                item: None,
            });
            return Ok(PhaseReport::default());
        }

        let config = DriverConfig::load(DRIVERS_YAML).map_err(|error| PhaseError::Internal(error.to_string()))?;

        let mut jobs = Vec::with_capacity(hkx_files.len());
        let mut warnings: u32 = 0;
        for path in hkx_files {
            let rel = relative_path(ctx.mod_path, &path);
            let data_relative = relative_path(&data_root, &path);
            match DataPath::new(&data_relative) {
                Ok(at) => jobs.push(DriverJob { rel, path, at, config: &config }),
                Err(e) => {
                    let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
                        phase: "synthesize_drivers",
                        level: LogLevel::Error,
                        message: format!("[BehaviorDriver] Write failed for {rel}: {e}"),
                    });
                    warnings += 1;
                }
            }
        }

        let reporter = ProgressReporter::new("synthesize_drivers", total, ctx.run.event_tx.clone());
        let jobs_core = crate::phase::sounds::asset_jobs_core(ctx);
        let runner = Jobs {
            workers: ctx.run.config.conversion_workers,
            budget: &jobs_core.budget,
            sink: &jobs_core.sink,
            gpu: None,
            cancel: ctx.cancel,
        };
        let results = runner.run_with(&jobs, || reporter.inc(1));
        reporter.finish();

        let mut files_patched: u32 = 0;
        let mut chains_injected: u32 = 0;
        let mut xml_expanded: u32 = 0;
        let mut cancelled = false;
        for result in results {
            match result {
                Ok(DriverOutcome::Unbound) => {}
                Ok(DriverOutcome::Skipped { expanded, level, message }) => {
                    xml_expanded += u32::from(expanded);
                    warnings += 1;
                    let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
                        phase: "synthesize_drivers",
                        level,
                        message,
                    });
                }
                Ok(DriverOutcome::Patched { behavior_name, rel, variables }) => {
                    xml_expanded += 1;
                    files_patched += 1;
                    chains_injected += variables.len() as u32;
                    for var_name in &variables {
                        let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
                            phase: "synthesize_drivers",
                            level: LogLevel::Info,
                            message: format!(
                                "[BehaviorDriver] Injected damper for {behavior_name}.{var_name} -> {rel}"
                            ),
                        });
                    }
                }
                Err(ItemFailure::Cancelled) => cancelled = true,
                Err(ItemFailure::Failed(message)) => {
                    warnings += 1;
                    let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
                        phase: "synthesize_drivers",
                        level: LogLevel::Error,
                        message,
                    });
                }
            }
        }
        regen_core::sink::store_receipts(ctx.mod_path, &jobs_core.sink.receipts())
            .map_err(|e| PhaseError::Internal(format!("synthesize_drivers: receipt store: {e}")))?;
        if cancelled {
            return Err(PhaseError::Cancelled);
        }

        let _ = ctx.run.event_tx.try_send(PhaseEvent::Progress {
            phase: "synthesize_drivers",
            current: total,
            total,
            item: None,
        });

        let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
            phase: "synthesize_drivers",
            level: LogLevel::Info,
            message: format!(
                "Behavior driver synthesis: {chains_injected} injection(s) across \
                 {files_patched} file(s), {warnings} skipped, {total} HKX file(s) scanned, \
                 {xml_expanded} expanded to XML for injection"
            ),
        });

        Ok(PhaseReport {
            assets_written: files_patched,
            warnings,
            items_failed: warnings,
            records_dropped: chains_injected,
            ..Default::default()
        })
    }
}

/// One behavior file: telemetry variables bound to a sink and written by nothing get a damper chain.
struct DriverJob<'c> {
    /// Mod-relative, for messages.
    rel: String,
    path: PathBuf,
    at: DataPath,
    config: &'c DriverConfig,
}

enum DriverOutcome {
    /// No unbound telemetry variable: the file is left as it is.
    Unbound,
    Patched { behavior_name: String, rel: String, variables: Vec<String> },
    Skipped { expanded: bool, level: LogLevel, message: String },
}

impl AssetJob for DriverJob<'_> {
    const KIND: JobKind = JobKind::HkxPass;
    type Out = DriverOutcome;

    fn key(&self) -> JobKey {
        let params = format!("synthesize_drivers\n{}\n{DRIVERS_YAML}", self.at);
        JobKey::new(Self::KIND, params.as_bytes(), &[regen_core::jobs::input_fingerprint(&self.path)])
    }

    fn estimate(&self) -> u64 {
        Self::KIND.estimate(source_vfs::len(&self.path).unwrap_or(0))
    }

    fn run(&self, cx: &JobCx<'_>) -> Result<DriverOutcome, ItemFailure> {
        let rel = &self.rel;
        let skipped = |expanded, level, message| Ok(DriverOutcome::Skipped { expanded, level, message });
        let hkx_bytes = match source_vfs::read(&self.path) {
            Ok(b) => b,
            Err(e) => return skipped(false, LogLevel::Warn, format!("[BehaviorDriver] Could not read {rel}: {e}")),
        };
        let hkx = match HkxFile::read(&hkx_bytes) {
            Ok(file) => file,
            Err(e) => return skipped(false, LogLevel::Warn, format!("[BehaviorDriver] Could not unpack {rel}: {e}")),
        };
        let detections = detect_unbound_variables(&hkx, self.config);
        if detections.is_empty() {
            return Ok(DriverOutcome::Unbound);
        }
        let xml = match havok_native::hkx::tagxml::write_tagxml_string(&hkx) {
            Ok(xml) => xml,
            Err(e) => return skipped(false, LogLevel::Warn, format!("[BehaviorDriver] Could not serialize {rel}: {e}")),
        };

        let behavior_name = behavior_name_from_rel_path(rel);
        let mut current_xml = xml;
        for (var_name, sink) in &detections {
            let pattern = self.config.resolve_pattern(var_name, sink);
            match inject_driver_chain(&current_xml, var_name, sink, &behavior_name, &pattern) {
                Ok(new_xml) => current_xml = new_xml,
                Err(e) => {
                    return skipped(
                        true,
                        LogLevel::Error,
                        format!("[BehaviorDriver] Injection failed for {behavior_name}.{var_name}: {e}"),
                    );
                }
            }
        }

        let new_hkx = match havok_native::api::havok_xml_to_hkx(&current_xml) {
            Ok(b) => b,
            Err(e) => return skipped(true, LogLevel::Error, format!("[BehaviorDriver] Repack failed for {rel}: {e}")),
        };
        let written = match cx.sink().receipt(&self.at) {
            Some(prev) => cx.sink().rewrite(&self.at, &prev, &new_hkx, cx.by()),
            None => cx.sink().put(&self.at, &new_hkx, cx.by()),
        };
        if let Err(e) = written {
            return skipped(true, LogLevel::Error, format!("[BehaviorDriver] Write failed for {rel}: {e}"));
        }
        Ok(DriverOutcome::Patched {
            behavior_name,
            rel: rel.clone(),
            variables: detections.into_iter().map(|(name, _)| name).collect(),
        })
    }
}

fn find_behavior_hkx_files(meshes_dir: &Path) -> Vec<PathBuf> {
    if !source_vfs::is_dir(&meshes_dir) {
        return Vec::new();
    }
    let mut found = Vec::new();
    visit_dir_for_behaviors(meshes_dir, meshes_dir, &mut found);
    found.sort();
    found
}

fn visit_dir_for_behaviors(dir: &Path, scan_root: &Path, out: &mut Vec<PathBuf>) {
    let entries = match read_asset_dir(dir, scan_root) {
        Ok(e) => e,
        Err(_) => return,
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if entry_is_dir(&entry) {
            visit_dir_for_behaviors(&path, scan_root, out);
        } else if path
            .extension()
            .map_or(false, |e| e.eq_ignore_ascii_case("hkx"))
            && is_behavior_hkx_path(&path)
        {
            out.push(path);
        }
    }
}

fn is_behavior_hkx_path(path: &Path) -> bool {
    path.components()
        .any(|component| component.as_os_str().eq_ignore_ascii_case("behaviors"))
}

fn relative_path(base: &Path, abs: &Path) -> String {
    abs.strip_prefix(base)
        .unwrap_or(abs)
        .to_string_lossy()
        .replace('\\', "/")
}

fn behavior_name_from_rel_path(rel_path: &str) -> String {
    let normalized = rel_path.replace('\\', "/");
    let parts: Vec<&str> = normalized.split('/').collect();
    // A folder after UniqueBehaviors wins, else the grandparent folder, else the file stem.
    if let Some(idx) = parts
        .iter()
        .position(|p| p.eq_ignore_ascii_case("UniqueBehaviors"))
    {
        if idx + 1 < parts.len() {
            return parts[idx + 1].to_string();
        }
    }
    if parts.len() >= 3 {
        return parts[parts.len() - 3].to_string();
    }
    parts
        .last()
        .and_then(|s| s.rsplit('.').nth(1).or(Some(s)))
        .unwrap_or("unknown")
        .to_string()
}

fn native_member<'a>(members: &'a [HkxMember], name: &str) -> Option<&'a HkxValue> {
    members
        .iter()
        .find(|member| member.name == name)
        .map(|member| &member.value)
}

fn detect_unbound_variables(hkx: &HkxFile, config: &DriverConfig) -> Vec<(String, String)> {
    let variable_names = hkx
        .objects()
        .iter()
        .find(|object| object.class_name == "hkbBehaviorGraphStringData")
        .and_then(|object| native_member(&object.members, "variableNames"));
    let Some(HkxValue::Array(variable_names)) = variable_names else {
        return Vec::new();
    };
    let variable_names: Vec<_> = variable_names
        .iter()
        .filter_map(|value| match value {
            HkxValue::String { value, is_null } => Some(if *is_null { "" } else { value.trim() }),
            _ => None,
        })
        .collect();
    let sinks: HashSet<_> = config
        .telemetry_sinks
        .iter()
        .map(|sink| sink.to_lowercase())
        .collect();
    // First-binding order: it decides the order of the appended graph variables.
    let mut sink_bindings = indexmap::IndexMap::new();
    let mut written_indices = HashSet::new();
    for object in hkx.objects() {
        let Some(HkxValue::Pointer(Some(index))) =
            native_member(&object.members, "variableBindingSet")
        else {
            continue;
        };
        let Some(binding_set) = hkx.objects().get(*index) else {
            continue;
        };
        let Some(HkxValue::Array(bindings)) = native_member(&binding_set.members, "bindings")
        else {
            continue;
        };
        let class = object.class_name.to_lowercase();
        let is_writer = config.internal_writer_classes.contains(&class)
            || (class.contains("modifier") && class != "hkbvariablebindingset");
        for binding in bindings {
            let Some(members) = binding.as_object_members() else {
                continue;
            };
            let Some(HkxValue::I32(index)) = native_member(members, "variableIndex") else {
                continue;
            };
            let Ok(index) = usize::try_from(*index) else {
                continue;
            };
            if index >= variable_names.len() {
                continue;
            }
            let member_path = match native_member(members, "memberPath") {
                Some(HkxValue::String {
                    value,
                    is_null: false,
                }) => value.trim(),
                Some(HkxValue::String { is_null: true, .. }) => "null",
                _ => "",
            };
            if member_path.is_empty() {
                continue;
            }
            let simple = member_path
                .rsplit('.')
                .next()
                .unwrap_or(member_path)
                .rsplit('/')
                .next()
                .unwrap_or(member_path)
                .to_lowercase();
            if sinks.contains(&simple) {
                sink_bindings.entry(index).or_insert(member_path);
            }
            if is_writer {
                written_indices.insert(index);
            }
        }
    }
    let mut seen_vars = HashSet::new();
    sink_bindings
        .into_iter()
        .filter_map(|(index, member_path)| {
            let variable_name = variable_names[index];
            if written_indices.contains(&index) || !seen_vars.insert(variable_name) {
                return None;
            }
            Some((variable_name.to_string(), member_path.to_string()))
        })
        .collect()
}

/// Variables declared in hkbBehaviorGraphStringData.variableNames, bound via hkbVariableBindingSet to a telemetry sink member path and written by
/// no modifier-class object, as `(variable_name, sink_member_path)`.
#[cfg(test)]
fn detect_unbound_variables_xml(
    xml: &str,
    config: &DriverConfig,
) -> Result<Vec<(String, String)>, ConversionError> {
    let doc = roxmltree::Document::parse(xml).map_err(|e| ConversionError::context(format!("XML parse: {e}"), e))?;

    let sinks: HashSet<String> = config
        .telemetry_sinks
        .iter()
        .map(|s| s.to_lowercase())
        .collect();

    let writer_classes: &HashSet<String> = &config.internal_writer_classes;

    let mut objects_by_name: HashMap<&str, roxmltree::Node> = HashMap::new();
    for node in doc.descendants() {
        if node.tag_name().name() == "hkobject" {
            if let Some(name) = node.attribute("name") {
                objects_by_name.insert(name, node);
            }
        }
    }

    let mut variable_names: Vec<String> = Vec::new();
    for node in doc.descendants() {
        if node.tag_name().name() == "hkobject"
            && node.attribute("class") == Some("hkbBehaviorGraphStringData")
        {
            variable_names = read_hkcstrings(&node, "variableNames");
            break;
        }
    }
    if variable_names.is_empty() {
        return Ok(Vec::new());
    }

    let mut sink_bindings: HashMap<usize, String> = HashMap::new(); // var_index -> member_path
    let mut written_indices: HashSet<usize> = HashSet::new();

    for node in doc.descendants() {
        if node.tag_name().name() != "hkobject" {
            continue;
        }
        let cls = node.attribute("class").unwrap_or("").to_lowercase();

        let binding_ref = read_hkparam_text(&node, "variableBindingSet");
        if !binding_ref.is_empty() && binding_ref != "null" {
            if let Some(bs_node) = objects_by_name.get(binding_ref.as_str()) {
                let pairs = read_binding_pairs(bs_node);
                for (member_path, vi) in &pairs {
                    if *vi < variable_names.len() {
                        let simple = member_path
                            .split('.')
                            .last()
                            .unwrap_or(member_path)
                            .split('/')
                            .last()
                            .unwrap_or(member_path)
                            .to_lowercase();
                        if sinks.contains(&simple) {
                            sink_bindings
                                .entry(*vi)
                                .or_insert_with(|| member_path.clone());
                        }
                    }
                }

                let is_writer = writer_classes.contains(&cls)
                    || (cls.contains("modifier") && cls != "hkbvariablebindingset");
                if is_writer {
                    for (_, vi) in &pairs {
                        if *vi < variable_names.len() {
                            written_indices.insert(*vi);
                        }
                    }
                }
            }
        }
    }

    let mut results = Vec::new();
    let mut seen_vars = HashSet::new();
    for (vi, member_path) in &sink_bindings {
        if written_indices.contains(vi) {
            continue;
        }
        let var_name = variable_names[*vi].clone();
        if seen_vars.insert(var_name.clone()) {
            results.push((var_name, member_path.clone()));
        }
    }
    Ok(results)
}

fn read_hkcstrings(node: &roxmltree::Node, param_name: &str) -> Vec<String> {
    for child in node.children() {
        if child.tag_name().name() == "hkparam" && child.attribute("name") == Some(param_name) {
            return child
                .children()
                .filter(|n| n.tag_name().name() == "hkcstring")
                .map(|n| n.text().unwrap_or("").trim().to_string())
                .collect();
        }
    }
    Vec::new()
}

fn read_hkparam_text(node: &roxmltree::Node, param_name: &str) -> String {
    for child in node.children() {
        if child.tag_name().name() == "hkparam" && child.attribute("name") == Some(param_name) {
            return child.text().unwrap_or("").trim().to_string();
        }
    }
    String::new()
}

#[cfg(test)]
fn read_binding_pairs(bs_node: &roxmltree::Node) -> Vec<(String, usize)> {
    let mut pairs = Vec::new();
    for child in bs_node.children() {
        if child.tag_name().name() != "hkparam" || child.attribute("name") != Some("bindings") {
            continue;
        }
        for binding in child.children() {
            if binding.tag_name().name() != "hkobject" {
                continue;
            }
            let mp = read_hkparam_text(&binding, "memberPath");
            let vi_str = read_hkparam_text(&binding, "variableIndex");
            if let Ok(vi) = vi_str.parse::<isize>() {
                if vi >= 0 && !mp.is_empty() {
                    pairs.push((mp, vi as usize));
                }
            }
        }
    }
    pairs
}

/// Injects the full driver chain into the XML string and returns the modified XML. Idempotent: skips when an `hkbDampingModifier` already writes `variable_name`.
///
/// Adds helper variables `<var>_Raw` and `<var>_DampRate`, a damper wrapping the host state's generator, and an inner 2-state `hkbStateMachine` (IdleState / FiringState) that keeps the damper active in both states so the driven value can decay while idle; the host state is re-pointed at it.
fn inject_driver_chain(
    xml: &str,
    var_name: &str,
    _sink: &str,
    _behavior_name: &str,
    pattern: &VariablePattern,
) -> Result<String, ConversionError> {
    if is_already_driven(xml, var_name) {
        return Ok(xml.to_string());
    }

    let var_names = extract_variable_names(xml)?;
    let target_var_index = var_names
        .iter()
        .position(|n| n == var_name)
        .ok_or_else(|| ConversionError::InvalidData(format!("variable {var_name:?} not declared in this behavior")))?;

    let max_id = find_max_object_id(xml);
    let mut id_counter = max_id + 1;
    let mut next_id = || -> String {
        let id = format!("#{id_counter:04}");
        id_counter += 1;
        id
    };

    let raw_var_index = var_names.len();
    let damp_rate_var_index = var_names.len() + 1;

    let mut xml_mut = append_variables(
        xml,
        &[
            (format!("{var_name}_Raw"), pattern.decay_target),
            (format!("{var_name}_DampRate"), pattern.decay_damping_kp),
        ],
    )?;

    let (xml_after_events, ramp_event_ids) =
        resolve_or_append_events(&xml_mut, &pattern.ramp_events)?;
    xml_mut = xml_after_events;
    let (xml_after_events2, decay_event_ids) =
        resolve_or_append_events(&xml_mut, &pattern.decay_events)?;
    xml_mut = xml_after_events2;

    xml_mut = extend_event_infos(&xml_mut)?;

    let (host_gen_ref, host_state_id_in_sm) = find_host_state_generator(&xml_mut)?;

    let damp_bs_id = next_id();
    let damp_mod_id = next_id();
    let damper_gen_id = next_id();
    let idle_bs_id = next_id();
    let idle_assign_id = next_id();
    let idle_mod_gen_id = next_id();
    let fire_bs_id = next_id();
    let fire_assign_id = next_id();
    let fire_mod_gen_id = next_id();
    let transition_eff_id = next_id();
    let idle_trans_arr_id = next_id();
    let fire_trans_arr_id = next_id();
    let idle_state_info_id = next_id();
    let fire_state_info_id = next_id();
    let inner_sm_id = next_id();

    let mut new_objects = String::new();

    new_objects += &build_binding_set(
        &damp_bs_id,
        &[
            ("kP", damp_rate_var_index),
            ("rawValue", raw_var_index),
            ("dampedValue", target_var_index),
        ],
    );

    new_objects += &build_damping_modifier(
        &damp_mod_id,
        &format!("{var_name}_DampingModifier"),
        pattern.decay_damping_kp,
        &damp_bs_id,
    );

    new_objects += &build_modifier_generator(
        &damper_gen_id,
        &format!("{var_name}_DamperGen"),
        &damp_mod_id,
        &host_gen_ref,
    );

    new_objects += &build_binding_set(
        &idle_bs_id,
        &[
            ("floatVariable1", raw_var_index),
            ("floatVariable2", damp_rate_var_index),
        ],
    );
    new_objects += &build_assign_variables_modifier(
        &idle_assign_id,
        &format!("{var_name}_AssignIdle"),
        &idle_bs_id,
        &[pattern.decay_target, pattern.decay_damping_kp],
    );
    new_objects += &build_modifier_generator(
        &idle_mod_gen_id,
        &format!("{var_name}_IdleModGen"),
        &idle_assign_id,
        &damper_gen_id,
    );

    new_objects += &build_binding_set(
        &fire_bs_id,
        &[
            ("floatVariable1", raw_var_index),
            ("floatVariable2", damp_rate_var_index),
        ],
    );
    new_objects += &build_assign_variables_modifier(
        &fire_assign_id,
        &format!("{var_name}_AssignFire"),
        &fire_bs_id,
        &[pattern.ramp_target, pattern.ramp_damping_kp],
    );
    new_objects += &build_modifier_generator(
        &fire_mod_gen_id,
        &format!("{var_name}_FireModGen"),
        &fire_assign_id,
        &damper_gen_id,
    );

    new_objects += &build_blending_transition_effect(
        &transition_eff_id,
        &format!("{var_name}_SnapTransition"),
    );

    let idle_transitions: Vec<(usize, usize)> =
        ramp_event_ids.iter().map(|&eid| (eid, 1usize)).collect();
    new_objects +=
        &build_transition_info_array(&idle_trans_arr_id, &idle_transitions, &transition_eff_id);

    let fire_transitions: Vec<(usize, usize)> =
        decay_event_ids.iter().map(|&eid| (eid, 0usize)).collect();
    new_objects +=
        &build_transition_info_array(&fire_trans_arr_id, &fire_transitions, &transition_eff_id);

    new_objects += &build_state_machine_state_info(
        &idle_state_info_id,
        &format!("{var_name}_IdleState"),
        0,
        &idle_mod_gen_id,
        &idle_trans_arr_id,
    );
    new_objects += &build_state_machine_state_info(
        &fire_state_info_id,
        &format!("{var_name}_FiringState"),
        1,
        &fire_mod_gen_id,
        &fire_trans_arr_id,
    );

    new_objects += &build_inner_state_machine(
        &inner_sm_id,
        &format!("{var_name}_DriverStateMachine"),
        0,
        &[idle_state_info_id.clone(), fire_state_info_id.clone()],
    );

    xml_mut =
        replace_host_state_generator(&xml_mut, &host_gen_ref, host_state_id_in_sm, &inner_sm_id)?;

    xml_mut = append_to_data_section(&xml_mut, &new_objects)?;

    Ok(xml_mut)
}

fn fmt_float(v: f64) -> String {
    format!("{v:.6}")
}

fn is_already_driven(xml: &str, var_name: &str) -> bool {
    xml.contains("hkbDampingModifier") && xml.contains(&format!("{var_name}_DampingModifier"))
}

fn extract_variable_names(xml: &str) -> Result<Vec<String>, ConversionError> {
    let doc = roxmltree::Document::parse(xml).map_err(|e| ConversionError::context(format!("XML parse: {e}"), e))?;
    for node in doc.descendants() {
        if node.tag_name().name() == "hkobject"
            && node.attribute("class") == Some("hkbBehaviorGraphStringData")
        {
            return Ok(read_hkcstrings(&node, "variableNames"));
        }
    }
    Ok(Vec::new())
}

fn find_max_object_id(xml: &str) -> usize {
    let mut max: usize = 0;
    let doc = match roxmltree::Document::parse(xml) {
        Ok(d) => d,
        Err(_) => return 1000,
    };
    for node in doc.descendants() {
        if node.tag_name().name() == "hkobject" {
            if let Some(name) = node.attribute("name") {
                if let Some(stripped) = name.strip_prefix('#') {
                    if let Ok(n) = stripped.parse::<usize>() {
                        if n > max {
                            max = n;
                        }
                    }
                }
            }
        }
    }
    max
}

/// Appends helper variables to variableInfos, variableNames (in stringData) and wordVariableValues.
fn append_variables(xml: &str, vars: &[(String, f64)]) -> Result<String, ConversionError> {
    let mut result = xml.to_string();
    for (name, initial_value) in vars {
        result = append_one_variable(&result, name, *initial_value)?;
    }
    Ok(result)
}

fn append_one_variable(xml: &str, var_name: &str, initial_value: f64) -> Result<String, ConversionError> {
    let var_info_block = format!(
        r#"
                            <hkobject class="hkbVariableInfo" signature="0xa5ae6be2">
                                <hkparam name="role">
                                    <hkobject class="hkbRoleAttribute" signature="0xfecef669">
                                        <hkparam name="role">ROLE_DEFAULT</hkparam>
                                        <hkparam name="flags">FLAG_NONE</hkparam>
                                    </hkobject>
                                </hkparam>
                                <hkparam name="type">VARIABLE_TYPE_REAL</hkparam>
                            </hkobject>"#
    );

    let result = insert_into_numelements_param(xml, "variableInfos", &var_info_block, 1)?;

    let cstring = format!("\n                    <hkcstring>{var_name}</hkcstring>");
    let result = insert_into_numelements_param(&result, "variableNames", &cstring, 1)?;

    let raw_bits = initial_value.to_f32_bits();
    let word_entry = format!(
        r#"
                    <hkobject class="hkbVariableValue" signature="0x0b99bd6a">
                        <hkparam name="value">{raw_bits}</hkparam>
                    </hkobject>"#
    );
    let result = insert_into_numelements_param(&result, "wordVariableValues", &word_entry, 1)?;

    Ok(result)
}

trait ToF32Bits {
    fn to_f32_bits(self) -> u32;
}

impl ToF32Bits for f64 {
    fn to_f32_bits(self) -> u32 {
        (self as f32).to_bits()
    }
}

fn resolve_or_append_events(
    xml: &str,
    event_names: &[String],
) -> Result<(String, Vec<usize>), ConversionError> {
    let existing = extract_event_names(xml)?;
    let lower_index: HashMap<String, usize> = existing
        .iter()
        .enumerate()
        .map(|(i, n)| (n.to_lowercase(), i))
        .collect();

    let mut ids = Vec::new();
    let mut to_append = Vec::new();

    for name in event_names {
        let key = name.to_lowercase();
        if let Some(&idx) = lower_index.get(&key) {
            ids.push(idx);
        } else {
            ids.push(existing.len() + to_append.len());
            to_append.push(name.clone());
        }
    }

    let mut result = xml.to_string();
    for name in &to_append {
        let cstring = format!("\n                    <hkcstring>{name}</hkcstring>");
        result = insert_into_numelements_param(&result, "eventNames", &cstring, 1)?;
    }

    Ok((result, ids))
}

fn extract_event_names(xml: &str) -> Result<Vec<String>, ConversionError> {
    let doc = roxmltree::Document::parse(xml).map_err(|e| ConversionError::context(format!("XML parse: {e}"), e))?;
    for node in doc.descendants() {
        if node.tag_name().name() == "hkobject"
            && node.attribute("class") == Some("hkbBehaviorGraphStringData")
        {
            return Ok(read_hkcstrings(&node, "eventNames"));
        }
    }
    Ok(Vec::new())
}

fn extend_event_infos(xml: &str) -> Result<String, ConversionError> {
    let event_count = extract_event_names(xml)?.len();
    let info_count = count_event_infos(xml)?;
    let to_add = event_count.saturating_sub(info_count);
    let mut result = xml.to_string();
    for _ in 0..to_add {
        let entry = r#"
                            <hkobject class="hkbEventInfo" signature="0x5874eed4">
                                <hkparam name="flags">0</hkparam>
                            </hkobject>"#;
        result = insert_into_numelements_param(&result, "eventInfos", entry, 1)?;
    }
    Ok(result)
}

fn count_event_infos(xml: &str) -> Result<usize, ConversionError> {
    let doc = roxmltree::Document::parse(xml).map_err(|e| ConversionError::context(format!("XML parse: {e}"), e))?;
    for node in doc.descendants() {
        if node.tag_name().name() == "hkobject"
            && node.attribute("class") == Some("hkbBehaviorGraphData")
        {
            for child in node.children() {
                if child.tag_name().name() == "hkparam"
                    && child.attribute("name") == Some("eventInfos")
                {
                    return Ok(child
                        .children()
                        .filter(|n| n.tag_name().name() == "hkobject")
                        .count());
                }
            }
        }
    }
    Ok(0)
}

fn find_host_state_generator(xml: &str) -> Result<(String, usize), ConversionError> {
    let doc = roxmltree::Document::parse(xml).map_err(|e| ConversionError::context(format!("XML parse: {e}"), e))?;

    // hkbBehaviorGraph.rootGenerator -> hkbStateMachine.states[0] -> hkbStateMachineStateInfo
    let graph = doc
        .descendants()
        .find(|n| {
            n.tag_name().name() == "hkobject" && n.attribute("class") == Some("hkbBehaviorGraph")
        })
        .ok_or(ConversionError::InvalidData("no hkbBehaviorGraph".into()))?;

    let root_gen_ref = read_hkparam_text(&graph, "rootGenerator");

    let mut objects_by_name: HashMap<&str, roxmltree::Node> = HashMap::new();
    for node in doc.descendants() {
        if node.tag_name().name() == "hkobject" {
            if let Some(name) = node.attribute("name") {
                objects_by_name.insert(name, node);
            }
        }
    }

    let state_info = find_first_state_info(&objects_by_name, &root_gen_ref);

    if let Some(state) = state_info {
        let gen_ref = read_hkparam_text(&state, "generator");
        let state_id_str = read_hkparam_text(&state, "stateId");
        let state_id = state_id_str.parse::<usize>().unwrap_or(0);
        if !gen_ref.is_empty() && gen_ref != "null" {
            return Ok((gen_ref, state_id));
        }
    }

    for node in doc.descendants() {
        if node.tag_name().name() == "hkobject"
            && node.attribute("class") == Some("hkbStateMachineStateInfo")
        {
            let gen_ref = read_hkparam_text(&node, "generator");
            let state_id_str = read_hkparam_text(&node, "stateId");
            let state_id = state_id_str.parse::<usize>().unwrap_or(0);
            if !gen_ref.is_empty() && gen_ref != "null" {
                return Ok((gen_ref, state_id));
            }
        }
    }

    Err(ConversionError::InvalidData("could not find a host state with a generator".into()))
}

fn find_first_state_info<'a>(
    objects_by_name: &HashMap<&str, roxmltree::Node<'a, 'a>>,
    root_gen_ref: &str,
) -> Option<roxmltree::Node<'a, 'a>> {
    let mut current_ref = root_gen_ref.to_string();
    let mut visited = HashSet::new();
    loop {
        if visited.contains(&current_ref) {
            break;
        }
        visited.insert(current_ref.clone());
        let node = objects_by_name.get(current_ref.as_str())?;
        let cls = node.attribute("class").unwrap_or("");
        if cls == "hkbStateMachineStateInfo" {
            return Some(*node);
        }
        if cls == "hkbStateMachine" {
            for child in node.children() {
                if child.tag_name().name() == "hkparam" && child.attribute("name") == Some("states")
                {
                    for state_ref_el in child.children() {
                        if state_ref_el.tag_name().name() == "hkobject" {
                            let text = state_ref_el.text().unwrap_or("").trim();
                            if !text.is_empty() {
                                current_ref = text.to_string();
                                break;
                            }
                        }
                    }
                    break;
                }
            }
        } else {
            break;
        }
    }
    None
}

fn replace_host_state_generator(
    xml: &str,
    original_gen_ref: &str,
    _host_state_id: usize,
    new_gen_ref: &str,
) -> Result<String, ConversionError> {
    let search = format!(r#"<hkparam name="generator">{original_gen_ref}</hkparam>"#);
    let replace = format!(r#"<hkparam name="generator">{new_gen_ref}</hkparam>"#);

    if xml.contains(&search) {
        Ok(xml.replacen(&search, &replace, 1))
    } else {
        Err(ConversionError::InvalidData(format!(
            "could not find generator reference {original_gen_ref:?} in state info"
        )))
    }
}

fn append_to_data_section(xml: &str, new_objects: &str) -> Result<String, ConversionError> {
    const END_TAG: &str = "</hksection>";
    let pos = xml.rfind(END_TAG).ok_or(ConversionError::InvalidData("no </hksection> tag in XML".into()))?;
    let mut result = xml.to_string();
    result.insert_str(pos, new_objects);
    Ok(result)
}

fn insert_into_numelements_param(
    xml: &str,
    param_name: &str,
    content: &str,
    count: usize,
) -> Result<String, ConversionError> {
    let search_open = format!(r#"<hkparam name="{param_name}" numelements=""#);
    let pos = xml
        .find(&search_open)
        .ok_or_else(|| ConversionError::Missing(format!("param {param_name:?} not found")))?;

    let after = &xml[pos + search_open.len()..];
    let end_quote = after
        .find('"')
        .ok_or_else(|| ConversionError::InvalidData(format!("malformed numelements for {param_name}")))?;
    let num_str = &after[..end_quote];
    let num: usize = num_str
        .parse()
        .map_err(|e| ConversionError::context(format!("parse numelements for {param_name}: {e}"), e))?;
    let new_num = num + count;

    // Nested hkobjects inside the param need a depth-counted match for the closing tag.
    let open_end_in_after = after.find('>').ok_or(ConversionError::InvalidData("malformed hkparam".into()))?;
    let param_body_start =
        pos + search_open.len() + end_quote + 1 + (open_end_in_after - end_quote);

    let param_body = &xml[param_body_start..];
    let close_pos = find_hkparam_close(param_body)
        .ok_or_else(|| ConversionError::InvalidData(format!("no closing </hkparam> for {param_name}")))?;

    let insert_pos = param_body_start + close_pos;

    let mut result = xml.to_string();
    let num_start = pos + search_open.len();
    let num_end = num_start + end_quote;
    result.replace_range(num_start..num_end, &new_num.to_string());

    // The numelements text may change length, which shifts the insert position.
    let len_diff = new_num.to_string().len() as isize - num_str.len() as isize;
    let adjusted_insert = (insert_pos as isize + len_diff) as usize;
    result.insert_str(adjusted_insert, content);

    Ok(result)
}

fn find_hkparam_close(s: &str) -> Option<usize> {
    let mut depth = 0i32;
    let mut i = 0;
    while i < s.len() {
        if s[i..].starts_with("<hkparam") {
            depth += 1;
            i += 8;
        } else if s[i..].starts_with("</hkparam>") {
            if depth == 0 {
                return Some(i);
            }
            depth -= 1;
            i += 10;
        } else {
            i += 1;
        }
    }
    None
}

fn build_binding_set(id: &str, bindings: &[(&str, usize)]) -> String {
    let count = bindings.len();
    let mut binding_rows = String::new();
    for (member_path, vi) in bindings {
        binding_rows += &format!(
            r#"
                    <hkobject class="hkbVariableBindingSetBinding" signature="0x4d592f72">
                        <hkparam name="memberPath">{member_path}</hkparam>
                        <hkparam name="memberClass">null</hkparam>
                        <hkparam name="offsetInObjectPlusOne">0</hkparam>
                        <hkparam name="offsetInArrayPlusOne">0</hkparam>
                        <hkparam name="rootVariableIndex">0</hkparam>
                        <hkparam name="variableIndex">{vi}</hkparam>
                        <hkparam name="bitIndex">-1</hkparam>
                        <hkparam name="bindingType">BINDING_TYPE_VARIABLE</hkparam>
                        <hkparam name="memberType">0</hkparam>
                        <hkparam name="variableType">0</hkparam>
                        <hkparam name="flags">0</hkparam>
                    </hkobject>"#
        );
    }
    format!(
        r#"
                <hkobject name="{id}" class="hkbVariableBindingSet" signature="0xe942f339">
                    <hkparam name="bindings" numelements="{count}">{binding_rows}
                    </hkparam>
                    <hkparam name="indexOfBindingToEnable">-1</hkparam>
                </hkobject>"#
    )
}

fn build_damping_modifier(id: &str, name: &str, kp: f64, binding_set_ref: &str) -> String {
    let kp_s = fmt_float(kp);
    format!(
        r#"
                <hkobject name="{id}" class="hkbDampingModifier" signature="0x68a51d05">
                    <hkparam name="variableBindingSet">{binding_set_ref}</hkparam>
                    <hkparam name="userData">1</hkparam>
                    <hkparam name="name">{name}</hkparam>
                    <hkparam name="enable">true</hkparam>
                    <hkparam name="kP">{kp_s}</hkparam>
                    <hkparam name="kI">0.000000</hkparam>
                    <hkparam name="kD">0.000000</hkparam>
                    <hkparam name="enableScalarDamping">true</hkparam>
                    <hkparam name="enableVectorDamping">false</hkparam>
                    <hkparam name="rawValue">0.000000</hkparam>
                    <hkparam name="dampedValue">0.000000</hkparam>
                    <hkparam name="rawVector">(0.000000 0.000000 0.000000 0.000000)</hkparam>
                    <hkparam name="dampedVector">(0.000000 0.000000 0.000000 0.000000)</hkparam>
                    <hkparam name="vecErrorSum">(0.000000 0.000000 0.000000 0.000000)</hkparam>
                    <hkparam name="vecPreviousError">(0.000000 0.000000 0.000000 0.000000)</hkparam>
                    <hkparam name="errorSum">0.000000</hkparam>
                    <hkparam name="previousError">0.000000</hkparam>
                </hkobject>"#
    )
}

fn build_modifier_generator(
    id: &str,
    name: &str,
    modifier_ref: &str,
    inner_gen_ref: &str,
) -> String {
    format!(
        r#"
                <hkobject name="{id}" class="hkbModifierGenerator" signature="0xc499fc9e">
                    <hkparam name="variableBindingSet">null</hkparam>
                    <hkparam name="userData">1</hkparam>
                    <hkparam name="name">{name}</hkparam>
                    <hkparam name="modifier">{modifier_ref}</hkparam>
                    <hkparam name="generator">{inner_gen_ref}</hkparam>
                </hkobject>"#
    )
}

fn build_assign_variables_modifier(
    id: &str,
    name: &str,
    binding_set_ref: &str,
    float_values: &[f64],
) -> String {
    let mut slots = String::new();
    for i in 1..=20 {
        let fv_i = float_values
            .get(i - 1)
            .map(|value| fmt_float(*value))
            .unwrap_or_else(|| "0.000000".into());
        slots += &format!(
            "                    <hkparam name=\"floatVariable{i}\">0.000000</hkparam>\n\
             \t\t\t\t    <hkparam name=\"floatValue{i}\">{fv_i}</hkparam>\n"
        );
    }
    for i in 1..=4 {
        slots += &format!(
            "                    <hkparam name=\"intVariable{i}\">0</hkparam>\n\
             \t\t\t\t    <hkparam name=\"intValue{i}\">0</hkparam>\n"
        );
    }
    format!(
        r#"
                <hkobject name="{id}" class="BSAssignVariablesModifier" signature="0x64a6ca08">
                    <hkparam name="variableBindingSet">{binding_set_ref}</hkparam>
                    <hkparam name="userData">0</hkparam>
                    <hkparam name="name">{name}</hkparam>
                    <hkparam name="enable">true</hkparam>
{slots}                </hkobject>"#
    )
}

fn build_blending_transition_effect(id: &str, name: &str) -> String {
    format!(
        r#"
                <hkobject name="{id}" class="hkbBlendingTransitionEffect" signature="0x14e54c5c">
                    <hkparam name="variableBindingSet">null</hkparam>
                    <hkparam name="userData">0</hkparam>
                    <hkparam name="name">{name}</hkparam>
                    <hkparam name="selfTransitionMode">SELF_TRANSITION_MODE_CONTINUE_IF_CYCLIC_BLEND_IF_ACYCLIC</hkparam>
                    <hkparam name="eventMode">EVENT_MODE_DEFAULT</hkparam>
                    <hkparam name="duration">0.000000</hkparam>
                    <hkparam name="toGeneratorStartTimeFraction">0.000000</hkparam>
                    <hkparam name="flags">FLAG_NONE</hkparam>
                    <hkparam name="endMode">END_MODE_NONE</hkparam>
                    <hkparam name="blendCurve">0</hkparam>
                    <hkparam name="alignmentBone">-1</hkparam>
                </hkobject>"#
    )
}

fn build_transition_info_array(
    id: &str,
    transitions: &[(usize, usize)], // (event_id, to_state_id)
    transition_eff_ref: &str,
) -> String {
    let count = transitions.len();
    let mut rows = String::new();
    for (event_id, to_state_id) in transitions {
        rows += &format!(
            r#"
                    <hkobject class="hkbStateMachineTransitionInfo" signature="0xcdec8025">
                        <hkparam name="triggerInterval">
                            <hkobject class="hkbStateMachineTimeInterval" signature="0x60a881e5">
                                <hkparam name="enterEventId">-1</hkparam>
                                <hkparam name="exitEventId">-1</hkparam>
                                <hkparam name="enterTime">0.000000</hkparam>
                                <hkparam name="exitTime">0.000000</hkparam>
                            </hkobject>
                        </hkparam>
                        <hkparam name="initiateInterval">
                            <hkobject class="hkbStateMachineTimeInterval" signature="0x60a881e5">
                                <hkparam name="enterEventId">-1</hkparam>
                                <hkparam name="exitEventId">-1</hkparam>
                                <hkparam name="enterTime">0.000000</hkparam>
                                <hkparam name="exitTime">0.000000</hkparam>
                            </hkobject>
                        </hkparam>
                        <hkparam name="transition">{transition_eff_ref}</hkparam>
                        <hkparam name="condition">null</hkparam>
                        <hkparam name="eventId">{event_id}</hkparam>
                        <hkparam name="toStateId">{to_state_id}</hkparam>
                        <hkparam name="fromNestedStateId">0</hkparam>
                        <hkparam name="toNestedStateId">0</hkparam>
                        <hkparam name="priority">0</hkparam>
                        <hkparam name="flags">0</hkparam>
                    </hkobject>"#
        );
    }
    format!(
        r#"
                <hkobject name="{id}" class="hkbStateMachineTransitionInfoArray" signature="0x704a19af">
                    <hkparam name="transitions" numelements="{count}">{rows}
                    </hkparam>
                </hkobject>"#
    )
}

fn build_state_machine_state_info(
    id: &str,
    name: &str,
    state_id: usize,
    generator_ref: &str,
    transitions_ref: &str,
) -> String {
    format!(
        r#"
                <hkobject name="{id}" class="hkbStateMachineStateInfo" signature="0x39d76713">
                    <hkparam name="variableBindingSet">null</hkparam>
                    <hkparam name="listeners" numelements="0"></hkparam>
                    <hkparam name="enterNotifyEvents">null</hkparam>
                    <hkparam name="exitNotifyEvents">null</hkparam>
                    <hkparam name="transitions">{transitions_ref}</hkparam>
                    <hkparam name="generator">{generator_ref}</hkparam>
                    <hkparam name="name">{name}</hkparam>
                    <hkparam name="stateId">{state_id}</hkparam>
                    <hkparam name="probability">1.000000</hkparam>
                    <hkparam name="enable">true</hkparam>
                </hkobject>"#
    )
}

fn build_inner_state_machine(
    id: &str,
    name: &str,
    start_state_id: usize,
    state_refs: &[String],
) -> String {
    let count = state_refs.len();
    let state_list = state_refs.join(" ");
    format!(
        r#"
                <hkobject name="{id}" class="hkbStateMachine" signature="0xa5896bcf">
                    <hkparam name="variableBindingSet">null</hkparam>
                    <hkparam name="userData">0</hkparam>
                    <hkparam name="name">{name}</hkparam>
                    <hkparam name="eventToSendWhenStateOrTransitionChanges">
                        <hkobject class="hkbEvent" signature="0x3e0fd810">
                            <hkparam name="id">-1</hkparam>
                            <hkparam name="payload">null</hkparam>
                            <hkparam name="sender">null</hkparam>
                        </hkobject>
                    </hkparam>
                    <hkparam name="startStateIdSelector">null</hkparam>
                    <hkparam name="startStateId">{start_state_id}</hkparam>
                    <hkparam name="returnToPreviousStateEventId">-1</hkparam>
                    <hkparam name="randomTransitionEventId">-1</hkparam>
                    <hkparam name="transitionToNextHigherStateEventId">-1</hkparam>
                    <hkparam name="transitionToNextLowerStateEventId">-1</hkparam>
                    <hkparam name="syncVariableIndex">-1</hkparam>
                    <hkparam name="wrapAroundStateId">false</hkparam>
                    <hkparam name="maxSimultaneousTransitions">32</hkparam>
                    <hkparam name="startStateMode">START_STATE_MODE_DEFAULT</hkparam>
                    <hkparam name="selfTransitionMode">SELF_TRANSITION_MODE_NO_TRANSITION</hkparam>
                    <hkparam name="states" numelements="{count}">{state_list}</hkparam>
                    <hkparam name="wildcardTransitions">null</hkparam>
                </hkobject>"#
    )
}

/// Converts simple YAML (no anchors or aliases) to serde_json::Value with `serde-saphyr`.
fn serde_yaml_to_json(yaml_text: &str) -> Result<serde_json::Value, ConversionError> {
    serde_saphyr::from_str::<serde_json::Value>(yaml_text)
        .map_err(|e| ConversionError::context(format!("bundled drivers.yaml is malformed: {e}"), e))
}

fn string_list_from_value(v: Option<&serde_json::Value>) -> Vec<String> {
    v.and_then(|val| val.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str())
                .map(|s| s.to_string())
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use havok_native::hkx::HkxObject;

    #[test]
    fn discovers_behaviors_without_generated_precombine_geometry() {
        let temp = tempfile::tempdir().unwrap();
        let meshes = temp.path().join("MeShEs");
        let expected = [
            "Actors/A/Behaviors/child/graph.HKX",
            "Actors/Meshes/PreCombined/Behaviors/custom.hkx",
            "Weapons/B/behaviors/graph.hkx",
        ];
        for relative in expected.iter().chain(
            [
                "PreCombined/Example.esm/generated.nif",
                "PreCombined/Example.esm/Behaviors/ignored.hkx",
                "Actors/A/animations/clip.hkx",
                "Actors/A/Behaviors/notes.txt",
            ]
            .iter(),
        ) {
            let path = meshes.join(relative);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, []).unwrap();
        }
        let mut expected: Vec<_> = expected
            .iter()
            .map(|relative| meshes.join(relative))
            .collect();
        expected.sort();
        assert_eq!(find_behavior_hkx_files(&meshes), expected);
        assert!(find_behavior_hkx_files(&meshes.join("missing")).is_empty());
    }

    fn object(class_name: &str, members: Vec<(&str, HkxValue)>) -> HkxObject {
        HkxObject {
            name: None,
            offset: 0,
            signature: 0,
            class_name: class_name.into(),
            members: members
                .into_iter()
                .map(|(name, value)| HkxMember {
                    name: name.into(),
                    value,
                })
                .collect(),
        }
    }

    fn string(value: &str) -> HkxValue {
        HkxValue::String {
            value: value.into(),
            is_null: false,
        }
    }

    fn binding(path: &str, index: i32) -> HkxValue {
        HkxValue::Object(vec![
            HkxMember {
                name: "memberPath".into(),
                value: string(path),
            },
            HkxMember {
                name: "variableIndex".into(),
                value: HkxValue::I32(index),
            },
        ])
    }

    fn detection_fixture(writer_class: &str) -> HkxFile {
        HkxFile::from_tagxml(
            11,
            "hk_2014.1.0-r1",
            vec![
                object(
                    "hkbBehaviorGraphStringData",
                    vec![(
                        "variableNames",
                        HkxValue::Array(vec![string(" heat "), string("owned")]),
                    )],
                ),
                object(
                    "hkbVariableBindingSet",
                    vec![(
                        "bindings",
                        HkxValue::Array(vec![
                            binding("nested/path.FTimePercent", 0),
                            binding("fPercent", 0),
                            binding("fCharge", 1),
                            binding("fPercent", -1),
                            binding("fPercent", 99),
                        ]),
                    )],
                ),
                object(
                    "BGSGamebryoSequenceGenerator",
                    vec![("variableBindingSet", HkxValue::Pointer(Some(1)))],
                ),
                object(
                    "hkbVariableBindingSet",
                    vec![("bindings", HkxValue::Array(vec![binding("rawValue", 1)]))],
                ),
                object(
                    writer_class,
                    vec![("variableBindingSet", HkxValue::Pointer(Some(3)))],
                ),
                object(
                    "BGSGamebryoSequenceGenerator",
                    vec![("variableBindingSet", HkxValue::Pointer(None))],
                ),
            ],
        )
    }

    fn assert_detection_parity(file: &HkxFile) -> Vec<(String, String)> {
        let config = DriverConfig::load(DRIVERS_YAML).unwrap();
        let mut native = detect_unbound_variables(file, &config);
        let xml = havok_native::hkx::tagxml::write_tagxml_string(file).unwrap();
        let mut legacy = detect_unbound_variables_xml(&xml, &config).unwrap();
        native.sort();
        legacy.sort();
        assert_eq!(native, legacy);
        native
    }

    #[test]
    fn native_detection_preserves_sinks_indices_and_writer_rules() {
        for writer in [
            "hkbDampingModifier",
            "hkbScriptGenerator",
            "hkbTimerModifier",
        ] {
            let file = detection_fixture(writer);
            assert_eq!(
                assert_detection_parity(&file),
                vec![("heat".into(), "nested/path.FTimePercent".into())],
                "{writer}"
            );
        }
        let packed = detection_fixture("hkbDampingModifier").save();
        let parsed = HkxFile::read(&packed).unwrap();
        assert_eq!(
            assert_detection_parity(&parsed),
            vec![("heat".into(), "nested/path.FTimePercent".into())],
            "packed"
        );
    }

    #[test]
    fn native_detection_keeps_first_binding_order() {
        let names = (0..8).map(|i| string(&format!("Character{i}"))).collect();
        let order = [5, 2, 7, 0, 3];
        let file = HkxFile::from_tagxml(
            11,
            "hk_2014.1.0-r1",
            vec![
                object("hkbBehaviorGraphStringData", vec![("variableNames", HkxValue::Array(names))]),
                object(
                    "hkbVariableBindingSet",
                    vec![("bindings", HkxValue::Array(order.iter().map(|&i| binding("fPercent", i)).collect()))],
                ),
                object("BGSGamebryoSequenceGenerator", vec![("variableBindingSet", HkxValue::Pointer(Some(1)))]),
            ],
        );
        let config = DriverConfig::load(DRIVERS_YAML).unwrap();
        let detected: Vec<String> = detect_unbound_variables(&file, &config).into_iter().map(|(name, _)| name).collect();
        assert_eq!(detected, order.map(|i| format!("Character{i}")));
    }

    #[test]
    fn native_detection_ignores_blank_missing_and_dangling_bindings() {
        let mut file = detection_fixture("hkbDampingModifier");
        let HkxValue::Array(bindings) = &mut file.objects_mut()[3].members[0].value else {
            panic!("fixture bindings must be an array");
        };
        bindings.extend([
            binding("", 0),
            binding(" \t ", 0),
            HkxValue::Object(vec![HkxMember {
                name: "variableIndex".into(),
                value: HkxValue::I32(0),
            }]),
        ]);
        assert_eq!(
            assert_detection_parity(&file),
            vec![("heat".into(), "nested/path.FTimePercent".into())]
        );

        let mut file = detection_fixture("hkbDampingModifier");
        file.objects_mut()[2].members[0].value = HkxValue::Pointer(Some(999));
        assert!(detect_unbound_variables(&file, &DriverConfig::load(DRIVERS_YAML).unwrap()).is_empty());
        file.objects_mut()[0].members.clear();
        assert!(assert_detection_parity(&file).is_empty());
    }

    #[test]
    fn inner_state_machine_emits_state_refs_as_text_array() {
        let xml = build_inner_state_machine(
            "#0100",
            "SyncedAnimProgress_DriverStateMachine",
            0,
            &["#0098".to_string(), "#0099".to_string()],
        );

        assert!(xml.contains(r#"<hkparam name="states" numelements="2">#0098 #0099</hkparam>"#));
        assert!(!xml.contains("<hkobject>#0098</hkobject>"));
        assert!(!xml.contains("<hkobject>#0099</hkobject>"));
    }
}

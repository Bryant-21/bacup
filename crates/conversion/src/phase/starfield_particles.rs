//! `starfield_particles`: the particle leg of `starfield:fo4`, run after `translate_v2`. Starfield records attach particle systems through a
//! `PTCL` component (inline `Defines` plus `ReferenceDefines` naming `PSDC` collections); their own `MODL` is a placeholder node. Each record's
//! defines convert into one FO4 particle NIF (shared per `.psfx` when plain, else per record) with BGEM materials, and the translated record's
//! model points at it (`MODL`; a projectile's muzzle defines go to `NAM1`; a beam projectile keeps its FO4 beam mesh, see [`is_beam`]).
//! Records that keep their own mesh are left alone: FO4 has no record-level particle attachment.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use conv_core::plugin::{Plugin, Rec};
use conv_legacy_model::formkey_mapper::FormKeyMapper;
use conv_legacy_model::ids::SubrecordSig;
use conv_legacy_model::record::{FieldValue, Record};
use conv_legacy_model::sym::StringInterner;
use nif_core_native::sf_particles::{self, ParticleOptions, ParticlePart, ParticleReport};
use rayon::prelude::*;
use serde_json::Value;

use crate::phase::starfield_sounds::set_field;
use crate::phase::{LogLevel, Phase, PhaseCtx, PhaseError, PhaseEvent, PhaseReport};
use crate::source_read::read_record_relayout_by_form_key;
use crate::target_write::replace_records_native;

const PHASE: &str = "starfield_particles";
/// Record types whose `PTCL` the phase reads; `WEAP` is counted only (no FO4 model slot takes it).
const SIGS: &[&[u8; 4]] = &[b"ARTO", b"MSTT", b"EXPL", b"IPCT", b"HAZD", b"EFSH", b"PROJ", b"ACTI", b"STAT", b"FLOR", b"CONT", b"FURN", b"WEAP"];
/// Lowercase prefixes of models that only mark an attach point.
const PLACEHOLDER_PREFIXES: &[&str] = &[
    "effects\\fxattachnode",
    "effects\\fxemptynode",
    "effects\\fxmarker",
    "effects\\explosions\\fxemptyexplosion",
    "effects\\debugfiles\\editormarker",
    "effects\\effectmarkers\\",
    "markers\\",
];

#[derive(Debug, Clone, PartialEq)]
pub struct Define {
    /// Lowercase, `/`-separated, from the data root.
    pub path: String,
    /// Metres.
    pub offset: [f32; 3],
    pub variables: Vec<(String, [f32; 4])>,
}

/// `Data/Particles/X.psfx` or `particles\x.psfx` -> `particles/x.psfx`.
pub fn psfx_rel(path: &str) -> String {
    let p = path.trim_matches(|c: char| c == '\0' || c.is_whitespace()).replace('\\', "/").to_ascii_lowercase();
    let p = p.trim_start_matches('/');
    let p = p.strip_prefix("data/").unwrap_or(p);
    if p.starts_with("particles/") { p.to_string() } else { format!("particles/{p}") }
}

fn number(v: &Value) -> f32 {
    match v {
        Value::Number(n) => n.as_f64().unwrap_or(0.0) as f32,
        Value::String(s) => s.parse().unwrap_or(0.0),
        Value::Bool(b) => f32::from(*b),
        Value::Object(o) => o.get("Value").map_or(0.0, number),
        _ => 0.0,
    }
}

fn truthy(v: &Value) -> bool {
    matches!(v, Value::Bool(true)) || v.as_str() == Some("true") || number(v) != 0.0
}

/// A `ParticleFormComponent` (or `PSDC` collection)'s inline defines.
pub fn component_defines(component: &Value) -> Vec<Define> {
    let mut out = Vec::new();
    for define in component["Defines"].as_array().into_iter().flatten() {
        let attachment = &define["Attachment"];
        let Some(path) = attachment["ParticleSystemPath"].as_str().filter(|p| !p.trim().is_empty()) else { continue };
        let config = &attachment["Config"];
        let offset = if truthy(&config["PositionOffsetEnabled"]) { ["x", "y", "z"].map(|k| number(&config["PositionOffset"][k])) } else { [0.0; 3] };
        let variables = attachment["Variables"]["Entries"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|e| {
                let name = e["Property"]["Path"].as_array()?.last()?.as_str()?;
                Some((name.to_string(), sf_particles::variable_value(&e["Value"])?))
            })
            .collect();
        out.push(Define { path: psfx_rel(path), offset, variables });
    }
    out
}

/// The `PSDC` form ids a component's `ReferenceDefines` name.
pub fn component_references(component: &Value) -> Vec<u32> {
    component["ReferenceDefines"].as_array().into_iter().flatten().map(|r| number(&r["pDefineCollection"]) as u32).filter(|id| *id != 0).collect()
}

fn decode_roots(data: &[u8]) -> Vec<Value> {
    materials_native::bsrefl_tree::decode(data).map(|roots| roots.into_iter().map(|(_, v)| v).collect()).unwrap_or_default()
}

/// Every define a source record attaches, inline and through `PSDC`. `None` when its `PTCL` does not decode.
pub fn record_defines(source: &Plugin, rec: &Rec) -> Option<(Vec<Define>, usize)> {
    let ptcl = rec.first(b"PTCL")?;
    let roots = materials_native::bsrefl_tree::decode(ptcl).ok()?;
    let mut defines = Vec::new();
    let mut unresolved = 0;
    for (_, component) in &roots {
        defines.extend(component_defines(component));
        for id in component_references(component) {
            match source.read(id).and_then(|psdc| psdc.first(b"REFL").map(decode_roots)) {
                Some(collections) => collections.iter().for_each(|c| defines.extend(component_defines(c))),
                None => unresolved += 1,
            }
        }
    }
    Some((defines, unresolved))
}

/// A Starfield model that only marks where the particles attach.
pub fn is_placeholder_model(modl: &str) -> bool {
    let m = modl.trim_matches('\0').replace('/', "\\").to_ascii_lowercase();
    let m = m.strip_prefix("meshes\\").unwrap_or(&m);
    m.is_empty() || PLACEHOLDER_PREFIXES.iter().any(|p| m.starts_with(p))
}

/// Whether a translated FO4 `PROJ` is a beam (`DNAM` type 4). FO4 stretches a beam's own mesh from the muzzle
/// to the hit point; a particle model in its place draws nothing.
pub fn is_beam(record: &Record, interner: &StringInterner) -> bool {
    record.fields.iter().find(|f| f.sig.as_str() == "DNAM").is_some_and(|f| match &f.value {
        FieldValue::Struct(fields) => {
            fields.iter().any(|(name, value)| interner.resolve(*name) == Some("type") && matches!(value, FieldValue::Uint(4) | FieldValue::Int(4)))
        }
        FieldValue::Bytes(bytes) => bytes.get(2..4) == Some(&[4, 0]),
        _ => false,
    })
}

/// The FO4 model field a define lands in.
pub fn slot_for(sig: &str, define: &Define) -> &'static str {
    if sig == "PROJ" && define.path.contains("muzzle") { "NAM1" } else { "MODL" }
}

/// Meshes-relative NIF path: shared per `.psfx` for a plain single define, else per record.
pub fn nif_path(sig: &str, record_name: &str, slot: &str, defines: &[Define]) -> String {
    match defines {
        [d] if d.offset == [0.0; 3] && d.variables.is_empty() => {
            let rel = d.path.strip_prefix("particles/").unwrap_or(&d.path);
            let stem = rel.strip_suffix(".psfx").unwrap_or(rel);
            format!("Particles\\{}.nif", stem.replace('/', "\\"))
        }
        _ => {
            let suffix = if slot == "MODL" { String::new() } else { format!("_{slot}") };
            format!("Particles\\_Records\\{sig}\\{record_name}{suffix}.nif")
        }
    }
}

fn cstring(data: Option<&[u8]>) -> String {
    data.map(|d| String::from_utf8_lossy(d.split(|b| *b == 0).next().unwrap_or_default()).into_owned()).unwrap_or_default()
}

/// `Data/Materials/Effects/X.mat` -> `Materials\Effects\X.mat`.
fn canonical_mat(name: &str) -> String {
    let p = name.trim_matches('\0').replace('/', "\\");
    let p = p.strip_prefix("Data\\").or_else(|| p.strip_prefix("data\\")).unwrap_or(&p).to_string();
    if p.to_ascii_lowercase().starts_with("materials\\") { p } else { format!("Materials\\{p}") }
}

/// A loose `.mat`'s flipbook grid (columns, rows), from its `BSMaterial::FlipbookComponent`.
pub fn mat_flipbook(json: &Value) -> Option<(u32, u32)> {
    match json {
        Value::Object(o) => {
            if o.get("Type").and_then(Value::as_str) == Some("BSMaterial::FlipbookComponent") {
                let data = &o["Data"];
                if truthy(&data["IsAFlipbook"]) {
                    let (c, r) = (number(&data["Columns"]) as u32, number(&data["Rows"]) as u32);
                    if c * r > 1 {
                        return Some((c, r));
                    }
                }
            }
            o.values().find_map(mat_flipbook)
        }
        Value::Array(a) => a.iter().find_map(mat_flipbook),
        _ => None,
    }
}

fn index_psfx(root: &Path) -> HashMap<String, PathBuf> {
    let mut out = HashMap::new();
    let mut stack = vec![root.join("particles")];
    while let Some(dir) = stack.pop() {
        for path in source_vfs::read_dir(&dir).into_iter().flatten() {
            if source_vfs::is_dir(&path) {
                stack.push(path);
            } else if let Ok(rel) = path.strip_prefix(root) {
                out.insert(rel.to_string_lossy().replace('\\', "/").to_ascii_lowercase(), path);
            }
        }
    }
    out
}

struct Job {
    form_id: u32,
    slot: &'static str,
    nif: String,
}

pub struct StarfieldParticlesPhase;

impl Phase for StarfieldParticlesPhase {
    fn name(&self) -> &'static str {
        PHASE
    }

    fn run(&self, ctx: &mut PhaseCtx<'_>) -> Result<PhaseReport, PhaseError> {
        let log = |ctx: &PhaseCtx<'_>, level: LogLevel, message: String| {
            let _ = ctx.run.event_tx.try_send(PhaseEvent::Log { phase: PHASE, level, message });
        };
        let internal = |e: String| PhaseError::Internal(format!("{PHASE}: {e}"));
        let root = ctx.source_extracted_dir.to_path_buf();
        let files = index_psfx(&root);
        if files.is_empty() {
            log(ctx, LogLevel::Warn, format!("{PHASE}: no .psfx under {}; no particles converted", root.join("particles").display()));
            return Ok(PhaseReport { warnings: 1, ..Default::default() });
        }
        let source_handle = ctx.run.source_handle().ok_or_else(|| internal("requires a source plugin".into()))?;
        let source_path = regen_taps::write::handle_file_path(source_handle).map(PathBuf::from).ok_or_else(|| internal("source plugin has no file".into()))?;
        let source = Plugin::open(&source_path).map_err(|e| internal(format!("{}: {e}", source_path.display())))?;
        ctx.check_cancel()?;

        // shortcut: meshes, materials and textures share the run's base namespace; Starfield runs default to none.
        let namespace = crate::run::base_asset_namespace_for_run(ctx.run);
        let prefixed = |path: &str| if namespace.is_empty() { path.to_string() } else { format!("{namespace}\\{path}") };

        let mut nifs: BTreeMap<String, Vec<Define>> = BTreeMap::new();
        let mut jobs: Vec<Job> = Vec::new();
        // Laser projectiles are rebuilt on FO4's beams (`translate::weapons`) and keep that mesh.
        let beams: HashSet<u32> = {
            let interner = &ctx.run.interner;
            let state = ctx.run.mapper_state.as_mut().ok_or_else(|| internal("mapper_state not initialized; must run after translate".into()))?;
            let mapper = FormKeyMapper::from_state(state, interner);
            let options = mapper.state().options.clone();
            let (schema, handle) = (ctx.run.schema_target.clone(), ctx.run.target_handle_id);
            let beam = |form_id: &u32| {
                options
                    .source_form_key_for_raw_formid(*form_id, interner)
                    .and_then(|src| mapper.lookup(src))
                    .and_then(|key| read_record_relayout_by_form_key(handle, &key, schema.as_ref(), interner, None).ok())
                    .is_some_and(|record| is_beam(&record, interner))
            };
            source.form_ids(b"PROJ").iter().copied().filter(beam).collect()
        };
        let mut skipped: BTreeMap<String, u32> = BTreeMap::new();
        let mut records_with_ptcl = 0u32;
        for sig in SIGS {
            let sig_str = std::str::from_utf8(*sig).unwrap();
            for &form_id in source.form_ids(sig) {
                let Some(rec) = source.read(form_id) else { continue };
                if !rec.has(b"PTCL") {
                    continue;
                }
                records_with_ptcl += 1;
                let Some((defines, unresolved)) = record_defines(&source, &rec) else {
                    *skipped.entry("PTCL does not decode".into()).or_default() += 1;
                    continue;
                };
                if unresolved > 0 {
                    *skipped.entry("PSDC reference not in the source plugin".into()).or_default() += 1;
                }
                if defines.is_empty() {
                    *skipped.entry("no particle define".into()).or_default() += 1;
                    continue;
                }
                if sig_str == "WEAP" {
                    *skipped.entry("WEAP (no FO4 model slot)".into()).or_default() += 1;
                    continue;
                }
                let name = Some(cstring(rec.first(b"EDID"))).filter(|n| !n.is_empty()).unwrap_or_else(|| format!("{form_id:08X}"));
                let modl = cstring(rec.first(b"MODL"));
                let mut by_slot: BTreeMap<&'static str, Vec<Define>> = BTreeMap::new();
                for d in defines {
                    by_slot.entry(slot_for(sig_str, &d)).or_default().push(d);
                }
                for (slot, defines) in by_slot {
                    if slot == "MODL" && beams.contains(&form_id) {
                        *skipped.entry("PROJ beam keeps its FO4 beam mesh".into()).or_default() += 1;
                        continue;
                    }
                    if slot == "MODL" && !is_placeholder_model(&modl) {
                        *skipped.entry(format!("{sig_str} keeps its own mesh")).or_default() += 1;
                        continue;
                    }
                    if let Some(missing) = defines.iter().find(|d| !files.contains_key(&d.path)) {
                        *skipped.entry(format!("missing {}", missing.path)).or_default() += 1;
                        continue;
                    }
                    let nif = prefixed(&nif_path(sig_str, &name, slot, &defines));
                    nifs.entry(nif.clone()).or_insert(defines);
                    jobs.push(Job { form_id, slot, nif });
                }
            }
        }
        ctx.check_cancel()?;

        let sink = ctx.run.output_sink.clone();
        let data = ctx.mod_path.join("data");
        let write = |rel: &str, bytes: &[u8]| crate::sinks::sink_write_or_fs(sink.as_ref(), &data.join(rel), rel, bytes).map_err(|e| format!("{rel}: {e}"));
        let cdb = root.join("materials").join("materialsbeta.cdb");
        let materials: Mutex<HashMap<String, (String, String)>> = Mutex::new(HashMap::new());
        let failures: Mutex<Vec<String>> = Mutex::new(Vec::new());
        let material = |name: &str| -> (String, String) {
            let key = name.to_ascii_lowercase();
            if let Some(hit) = materials.lock().unwrap().get(&key) {
                return hit.clone();
            }
            let mat = canonical_mat(name);
            let converted = materials_native::cdb_to_bgsm::project_material(&cdb, &mat)
                .and_then(|payload| materials_native::sf_mat_bake::convert(&payload, &root, &mat, &namespace))
                .and_then(|out| {
                    for texture in &out.textures {
                        write(&texture.path, &texture.bytes)?;
                    }
                    match &out.material {
                        materials_native::sf_mat_bake::SfMaterial::Bgem(_) => {
                            let path = prefixed(&materials_native::sf_mat_bake::output_material_path(&mat, true));
                            write(&path.replace('\\', "/"), &out.material.to_bytes())?;
                            Ok((path, String::new()))
                        }
                        // An effect shader cannot take a lit BGSM: keep its colour texture.
                        materials_native::sf_mat_bake::SfMaterial::Bgsm(bgsm) => Ok((String::new(), format!("textures\\{}", bgsm.DiffuseTexture.replace('/', "\\")))),
                    }
                });
            let value = converted.unwrap_or_else(|e| {
                failures.lock().unwrap().push(format!("material {mat}: {e}"));
                Default::default()
            });
            materials.lock().unwrap().insert(key, value.clone());
            value
        };
        let flipbook = |name: &str| -> Option<(u32, u32)> {
            let rel = canonical_mat(name).replace('\\', "/").to_ascii_lowercase();
            let json: Value = serde_json::from_slice(&source_vfs::read(root.join(rel)).ok()?).ok()?;
            mat_flipbook(&json)
        };
        let built: Vec<(String, Result<ParticleReport, (String, ParticleReport)>)> = nifs
            .par_iter()
            .map(|(nif, defines)| {
                let opts = ParticleOptions { material: &material, flipbook: &flipbook };
                let bytes: Vec<Vec<u8>> = defines.iter().map(|d| source_vfs::read(&files[&d.path]).unwrap_or_default()).collect();
                let parts: Vec<ParticlePart<'_>> = defines
                    .iter()
                    .zip(&bytes)
                    .map(|(d, b)| ParticlePart { psfx: b, path: d.path.clone(), offset: d.offset, variables: d.variables.iter().cloned().collect() })
                    .collect();
                let name = nif.rsplit('\\').next().unwrap_or(nif).trim_end_matches(".nif");
                let result = sf_particles::build_nif(name, &parts, &opts).and_then(|(bytes, report)| {
                    let rel = format!("meshes/{}", nif.replace('\\', "/"));
                    write(&rel, &bytes).map(|_| report.clone()).map_err(|e| (e, report))
                });
                (nif.clone(), result)
            })
            .collect();
        ctx.check_cancel()?;

        let mut total = ParticleReport::default();
        let mut written: HashMap<&str, ()> = HashMap::new();
        let mut nif_failures: BTreeMap<String, u32> = BTreeMap::new();
        for (nif, result) in &built {
            match result {
                Ok(report) => {
                    total.merge(report);
                    written.insert(nif, ());
                }
                Err((reason, report)) => {
                    total.merge(report);
                    *nif_failures.entry(reason.clone()).or_default() += 1;
                }
            }
        }

        let interner = &ctx.run.interner;
        let state = ctx.run.mapper_state.as_mut().ok_or_else(|| internal("mapper_state not initialized; must run after translate".into()))?;
        let mapper = FormKeyMapper::from_state(state, interner);
        let options = mapper.state().options.clone();
        let target_of = |form_id: u32| options.source_form_key_for_raw_formid(form_id, interner).and_then(|src| mapper.lookup(src));
        let schema_target = ctx.run.schema_target.clone();
        let target_handle = ctx.run.target_handle_id;
        let mut edits: BTreeMap<u32, Vec<&Job>> = BTreeMap::new();
        for job in jobs.iter().filter(|j| written.contains_key(j.nif.as_str())) {
            edits.entry(job.form_id).or_default().push(job);
        }
        let mut changed = Vec::new();
        let mut wired: BTreeMap<String, u32> = BTreeMap::new();
        let mut unwired = 0u32;
        for (form_id, list) in &edits {
            let record = target_of(*form_id).and_then(|tfk| read_record_relayout_by_form_key(target_handle, &tfk, schema_target.as_ref(), interner, None).ok());
            let Some(mut record) = record else {
                unwired += 1;
                continue;
            };
            for job in list {
                set_field(&mut record, schema_target.as_ref(), job.slot, FieldValue::String(interner.intern(&job.nif)));
                // The old model's texture hashes no longer describe it.
                let stale = SubrecordSig::from_str(if job.slot == "NAM1" { "NAM2" } else { "MODT" }).unwrap();
                record.fields.retain(|f| f.sig != stale);
            }
            *wired.entry(record.sig.as_str().to_string()).or_default() += 1;
            changed.push(record);
        }
        let records_changed = changed.len() as u32;
        replace_records_native(target_handle, changed, schema_target.as_ref(), interner).map_err(|e| internal(e.to_string()))?;

        let failures = failures.into_inner().unwrap();
        for message in failures.iter().take(20) {
            log(ctx, LogLevel::Warn, format!("{PHASE}: {message}"));
        }
        let mut emitter_skips: BTreeMap<&str, usize> = BTreeMap::new();
        for s in &total.skipped {
            *emitter_skips.entry(s.rsplit(": ").next().unwrap_or(s)).or_default() += 1;
        }
        log(
            ctx,
            LogLevel::Info,
            format!(
                "{PHASE}: records_with_ptcl={records_with_ptcl} nifs={}/{} emitters={}/{} records_wired={records_changed} {wired:?} unwired={unwired} skipped={skipped:?} nif_failures={nif_failures:?} emitter_skips={emitter_skips:?} approximated={:?} material_failures={}",
                written.len(),
                nifs.len(),
                total.converted,
                total.emitters,
                total.features,
                failures.len()
            ),
        );
        let failed = (nifs.len() - written.len()) as u32;
        Ok(PhaseReport {
            records_changed,
            assets_written: written.len() as u32,
            warnings: failed + unwired + failures.len() as u32,
            items_failed: failed,
            ..Default::default()
        })
    }
}

#[cfg(test)]
mod tests;

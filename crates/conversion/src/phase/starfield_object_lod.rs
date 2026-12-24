//! Phase: `starfield_object_lod`: FO4 DistantLOD (`MNAM`) -> Starfield per-base distant LOD. Vanilla Starfield has four meshes per base at
//! `meshes/lod/generated/<MODL without .nif>_lod_<0..3>.nif` (lowercase) and a `BFCB "BGSLodOwner_Component"` / `REFL` / `BFCE` block on the base.
//! FO4 `MNAM` holds four `char[260]` LOD paths; an empty slot is filled from the nearest coarser-or-equal filled slot below it (simplified by
//! half per level skipped), else the first filled slot above, as is. The engine finds the meshes through `DistantLOD/LODRuntimeDB-<plugin>.bgsdb`
//! per active plugin, which this phase writes ([`crate::phase::lod_runtime_db`]).

use std::collections::HashSet;
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering};

use bytes::Bytes;
use conv_core::plugin::Plugin;
use esp_authoring_core::plugin_runtime::{ParsedItem, ParsedRecord, ParsedSubrecord, plugin_handle_store_ref};
use nif_core_native::model::{NifBlock, NifFile};
use nif_core_native::starfield_write::{NO_RENDER_GEOMETRY, convert_fo4_nif_to_starfield_lod};
use rayon::prelude::*;
use smol_str::SmolStr;

use crate::game::Game;
use crate::phase::lod_runtime_db::{LodRuntimeDb, plugin_db_rel};
use crate::phase::starfield_meshes::{mat_out_rel, shader_material_rel};
use crate::phase::{LogLevel, Phase, PhaseCtx, PhaseError, PhaseEvent, PhaseReport};

pub const LOD_LEVELS: usize = 4;

/// The FO4 base types that carry `MNAM` DistantLOD and that this pair translates.
const LOD_BASE_SIGS: [&[u8; 4]; 4] = [b"STAT", b"SCOL", b"MSTT", b"ACTI"];

const TOP_GROUP_TYPE: i32 = 0;

/// `REFL` of a vanilla base: settings template "Reduction", no distance or mesh overrides.
const LOD_OWNER_REFL_HEX: &str = "4245544808000000040000000B000000535452540C0100004247534C6F644F776E6572436F6D706F6E656E740053657474696E677354656D706C617465004D6573684C4F4444697374616E63654F7665727269646500456E61626C6564004261736544697374616E6365004F766572726964654D6573684C4F4444697374616E636500436F6E666967757261626C654C4F44446174613C332C20333E004D6573684F7665727269646573004F766572726964654C6576656C436F756E7400446573697265644C4F444C6576656C436F756E74004D6573684C4F447300436F6E666967757261626C654C4F44446174613C342C20343E0044697374616E744C4F4473004C4F444D6573684F7665727269646573004D65736846696C654F7665727269646500545950450400000005000000434C41533C000000C400000000000000000004003E00000010FFFFFF080001008500000003FFFFFF180020009300000010FFFFFF38000100A60000000DFFFFFF3C000400434C4153240000002600000000000000000002003E00000010FFFFFF080001004600000011FFFFFF0C000400434C41533C0000000000000000000000000004001500000002FFFFFF48000800530000002600000050001000BB0000006B00000060003800DE000000C400000098004000434C41533C0000006B00000000000000000004003E00000010FFFFFF080001008500000003FFFFFF180018009300000010FFFFFF30000100A60000000DFFFFFF34000400434C415318000000EA0000000000000000000100FB00000002FFFFFF000008004F424A5421000000000000000A00526564756374696F6E0000000000000100000000000100000000004C49535411000000EA000000030000000100000100000100004C49535414000000EA00000004000000010000010000010000010000";

const LOD_OWNER_COMPONENT: &str = "BGSLodOwner_Component";

/// FO4 `MNAM` DistantLOD: four fixed 260-byte zero-padded path slots. Mirrors
/// `lodgen_native`'s private `decode_distant_lod`.
pub fn decode_distant_lod(mnam: &[u8]) -> [Option<String>; LOD_LEVELS] {
    const SLOT: usize = 260;
    std::array::from_fn(|i| {
        let buf = mnam.get(i * SLOT..(i + 1) * SLOT)?;
        let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
        let path = String::from_utf8_lossy(&buf[..end]).trim().to_string();
        (!path.is_empty()).then_some(path)
    })
}

/// `meshes/lod/generated/<model without .nif>_lod_<level>.nif`, lowercase, forward slashes.
pub fn lod_output_rel(model: &str, level: usize) -> String {
    let lower = model.replace('\\', "/").to_ascii_lowercase();
    let lower = lower.trim_start_matches('/');
    let lower = lower.strip_prefix("meshes/").unwrap_or(lower);
    let stem = lower.strip_suffix(".nif").unwrap_or(lower);
    format!("meshes/lod/generated/{stem}_lod_{level}.nif")
}

/// Per Starfield level: `(source MNAM slot, triangle ratio)`. `None` when every slot is empty.
pub fn lod_level_sources(lods: &[Option<String>; LOD_LEVELS]) -> Option<[(usize, f32); LOD_LEVELS]> {
    let first = lods.iter().position(Option::is_some)?;
    Some(std::array::from_fn(|level| match (0..=level).rev().find(|&slot| lods[slot].is_some()) {
        Some(slot) => (slot, 0.5f32.powi((level - slot) as i32)),
        None => (first, 1.0),
    }))
}

fn lod_owner_refl() -> Vec<u8> {
    hex::decode(LOD_OWNER_REFL_HEX).expect("LOD_OWNER_REFL_HEX is valid hex")
}

fn sub(sig: &str, data: Vec<u8>) -> ParsedSubrecord {
    ParsedSubrecord { signature: SmolStr::new(sig), data: Bytes::from(data), semantic_type: None }
}

fn is_lod_owner_start(sub: &ParsedSubrecord) -> bool {
    sub.signature == "BFCB" && sub.data.strip_suffix(&[0]).unwrap_or(&sub.data) == LOD_OWNER_COMPONENT.as_bytes()
}

/// Adds the `BGSLodOwner_Component` block before the record's first component (vanilla order),
/// else before `MODL`, else at the end. Returns `false` when the record already has one.
pub fn add_lod_owner_component(subrecords: &mut Vec<ParsedSubrecord>) -> bool {
    if subrecords.iter().any(is_lod_owner_start) {
        return false;
    }
    let at = subrecords
        .iter()
        .position(|s| s.signature == "BFCB")
        .or_else(|| subrecords.iter().position(|s| s.signature == "MODL"))
        .unwrap_or(subrecords.len());
    let mut name = LOD_OWNER_COMPONENT.as_bytes().to_vec();
    name.push(0);
    let block = [sub("BFCB", name), sub("REFL", lod_owner_refl()), sub("BFCE", Vec::new())];
    subrecords.splice(at..at, block);
    true
}

struct LodBase {
    sig: [u8; 4],
    source_raw: u32,
    model: String,
    lods: [Option<String>; LOD_LEVELS],
}

fn zstring(bytes: &[u8]) -> String {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).trim().to_string()
}

fn collect_bases(source: &Plugin) -> Vec<LodBase> {
    let mut out = Vec::new();
    for sig in LOD_BASE_SIGS {
        for &form_id in source.form_ids(sig) {
            let Some(rec) = source.read(form_id) else { continue };
            let Some(lods) = rec.first(b"MNAM").map(decode_distant_lod) else { continue };
            let model = rec.first(b"MODL").map(zstring).unwrap_or_default();
            if !model.is_empty() && lods.iter().any(Option::is_some) {
                out.push(LodBase { sig: *sig, source_raw: form_id, model, lods });
            }
        }
    }
    out
}

fn mesh_path(extracted: &Path, rel: &str) -> std::path::PathBuf {
    let rel = rel.replace('\\', "/");
    let rel = rel.trim_start_matches('/');
    let lower = rel.to_ascii_lowercase();
    if lower.starts_with("meshes/") { extracted.join(rel) } else { extracted.join("meshes").join(rel) }
}

fn read_nif(path: &Path) -> Result<NifFile, String> {
    let bytes = source_vfs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    NifFile::from_bytes(&bytes, None).map_err(|e| format!("{}: {e}", path.display()))
}

/// The converted `.mat` of the base model's first textured shape.
fn base_material(extracted: &Path, model: &str) -> Option<String> {
    let nif = read_nif(&mesh_path(extracted, model)).ok()?;
    nif.blocks.iter().find_map(|block| shader_material_rel(&nif, block)).map(|bgsm| mat_out_rel(&bgsm))
}

struct Written {
    files: u32,
}

/// Converts one base's four levels and writes them (plus new `.mesh` files) under `data_dir`.
fn convert_base(
    extracted: &Path,
    data_dir: &Path,
    base: &LodBase,
    written_meshes: &Mutex<HashSet<String>>,
) -> Result<Written, String> {
    let sources = lod_level_sources(&base.lods).ok_or("no LOD slot")?;
    let material = base_material(extracted, &base.model);
    let mut parsed: [Option<NifFile>; LOD_LEVELS] = Default::default();
    let mut outputs = Vec::with_capacity(LOD_LEVELS);
    for (level, (slot, ratio)) in sources.into_iter().enumerate() {
        if parsed[slot].is_none() {
            let rel = base.lods[slot].as_deref().unwrap_or_default();
            parsed[slot] = Some(read_nif(&mesh_path(extracted, rel))?);
        }
        let nif = parsed[slot].as_ref().expect("parsed above");
        let mat_for = |shape: &NifBlock| {
            material.clone().or_else(|| shader_material_rel(nif, shape).map(|bgsm| mat_out_rel(&bgsm))).unwrap_or_default()
        };
        let out = convert_fo4_nif_to_starfield_lod(nif, &mat_for, ratio)?;
        outputs.push((lod_output_rel(&base.model, level), out));
    }
    let mut files = 0;
    for (rel, out) in outputs {
        write_file(&data_dir.join(&rel), &out.nif_bytes)?;
        files += 1;
        for (mesh_rel, bytes) in out.mesh_files {
            let key = mesh_rel.replace('\\', "/").to_ascii_lowercase();
            if written_meshes.lock().unwrap_or_else(|p| p.into_inner()).insert(key) {
                write_file(&data_dir.join(&mesh_rel), &bytes)?;
                files += 1;
            }
        }
    }
    Ok(Written { files })
}

fn write_file(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    }
    std::fs::write(path, bytes).map_err(|e| format!("{}: {e}", path.display()))
}

/// Adds the LOD owner component to every listed target record found in the output plugin.
/// Returns those records' FormIDs and how many changed.
fn tag_target_records(target_handle: u64, targets: &[([u8; 4], u32)]) -> Result<(HashSet<u32>, u32), PhaseError> {
    let mut store = plugin_handle_store_ref().lock().map_err(|_| PhaseError::Internal("plugin handle store poisoned".into()))?;
    let slot = store
        .get_mut(&target_handle)
        .ok_or_else(|| PhaseError::Internal(format!("unknown target plugin handle: {target_handle}")))?;
    let wanted: HashSet<([u8; 4], u32)> = targets.iter().copied().collect();
    let mut found = HashSet::new();
    let mut changed = 0;
    for item in &mut slot.parsed.root_items {
        let ParsedItem::Group(group) = item else { continue };
        if group.group_type != TOP_GROUP_TYPE || !LOD_BASE_SIGS.contains(&&group.label) {
            continue;
        }
        for child in &mut group.children {
            let ParsedItem::Record(record) = child else { continue };
            if !wanted.contains(&(group.label, record.form_id)) {
                continue;
            }
            found.insert(record.form_id);
            if tag_record(record) {
                changed += 1;
            }
        }
    }
    Ok((found, changed))
}

/// The per-plugin runtime DB for every base the output plugin owns. Keys are the records' own
/// FormIDs: the engine remaps them through the plugin's master list and compile index.
pub fn plugin_lod_db(bases: &[(u32, &str)]) -> LodRuntimeDb {
    let entries = bases
        .iter()
        .map(|&(key, model)| (key, std::array::from_fn(|level| lod_output_rel(model, level).replace('/', "\\"))))
        .collect();
    LodRuntimeDb::from_meshes(entries)
}

fn summary_line(bases: usize, converted: usize, failed: usize, tagged: u32, db_entries: usize, files: u32) -> String {
    format!(
        "starfield_object_lod: bases_with_lod={bases} converted={converted} failed={failed} records_tagged={tagged} db_entries={db_entries} files={files}"
    )
}

fn tag_record(record: &mut ParsedRecord) -> bool {
    // A record still held as an undecoded payload cannot take a subrecord edit.
    if record.subrecords.is_empty() || !add_lod_owner_component(&mut record.subrecords) {
        return false;
    }
    record.raw_payload = None;
    true
}

pub struct StarfieldObjectLodPhase;

impl Phase for StarfieldObjectLodPhase {
    fn name(&self) -> &'static str {
        "starfield_object_lod"
    }

    fn run(&self, ctx: &mut PhaseCtx<'_>) -> Result<PhaseReport, PhaseError> {
        ctx.check_cancel()?;
        if ctx.run.source != Game::Fo4 || ctx.run.target != Game::Starfield {
            return Ok(PhaseReport::default());
        }
        let extracted = if ctx.source_extracted_dir.as_os_str().is_empty() {
            ctx.run.config.source_extracted_dir.clone().ok_or_else(|| {
                PhaseError::Internal("starfield_object_lod needs the FO4 extracted dir".into())
            })?
        } else {
            ctx.source_extracted_dir.to_path_buf()
        };
        let source = crate::subset_bridge::open_plugin(ctx.run.source_handle_id)
            .map_err(|error| PhaseError::Internal(error.to_string()))?;
        let bases = collect_bases(&source);
        let raw = crate::phase::starfield_cells::raw_form_id_map(ctx.run)?;
        let bases: Vec<(LodBase, u32)> =
            bases.into_iter().filter_map(|base| raw.get(&base.source_raw).map(|&target| (base, target))).collect();

        let data_dir = ctx.mod_path.join("data");
        let written_meshes = Mutex::new(HashSet::new());
        let files = AtomicU32::new(0);
        let failures = Mutex::new(Vec::new());
        let empty_lods = AtomicU32::new(0);
        let cancel = ctx.cancel;
        let converted: Vec<([u8; 4], u32, &str)> = bases
            .par_iter()
            .filter_map(|(base, target)| {
                if cancel.load(Ordering::Relaxed) {
                    return None;
                }
                match convert_base(&extracted, &data_dir, base, &written_meshes) {
                    Ok(written) => {
                        files.fetch_add(written.files, Ordering::Relaxed);
                        Some((base.sig, *target, base.model.as_str()))
                    }
                    // An empty FO4 LOD model hides the object at distance: it gets no Starfield LOD either.
                    Err(error) if error.contains(NO_RENDER_GEOMETRY) => {
                        empty_lods.fetch_add(1, Ordering::Relaxed);
                        None
                    }
                    Err(error) => {
                        failures.lock().unwrap_or_else(|p| p.into_inner()).push(format!("{}: {error}", base.model));
                        None
                    }
                }
            })
            .collect();
        ctx.check_cancel()?;

        let targets: Vec<([u8; 4], u32)> = converted.iter().map(|&(sig, target, _)| (sig, target)).collect();
        let (owned, tagged) = tag_target_records(ctx.run.target_handle_id, &targets)?;
        let db_bases: Vec<(u32, &str)> =
            converted.iter().filter(|(_, target, _)| owned.contains(target)).map(|&(_, target, model)| (target, model)).collect();
        let db = plugin_lod_db(&db_bases);
        if !db.entries.is_empty() {
            let rel = plugin_db_rel(&ctx.run.config.output_plugin_name);
            write_file(&data_dir.join(rel), &db.to_bytes()).map_err(PhaseError::Internal)?;
            files.fetch_add(1, Ordering::Relaxed);
        }
        let failures = failures.into_inner().unwrap_or_else(|p| p.into_inner());
        for failure in failures.iter().take(20) {
            let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
                phase: self.name(),
                level: LogLevel::Warn,
                message: format!("starfield_object_lod: {failure}"),
            });
        }
        let empty_lods = empty_lods.into_inner();
        if empty_lods > 0 {
            let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
                phase: self.name(),
                level: LogLevel::Info,
                message: format!("starfield_object_lod: {empty_lods} base(s) have an empty FO4 LOD model and get no distant LOD"),
            });
        }
        let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
            phase: self.name(),
            level: LogLevel::Info,
            message: summary_line(
                bases.len(),
                converted.len(),
                failures.len(),
                tagged,
                db.entries.len(),
                files.load(Ordering::Relaxed),
            ),
        });
        Ok(PhaseReport {
            records_changed: tagged,
            assets_written: files.into_inner(),
            warnings: failures.len() as u32,
            items_failed: failures.len() as u32,
            ..PhaseReport::default()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_levels_fill_from_the_nearest_lower_slot() {
        let some = |s: &str| Some(s.to_string());
        assert_eq!(
            lod_level_sources(&[some("a"), None, some("c"), None]),
            Some([(0, 1.0), (0, 0.5), (2, 1.0), (2, 0.5)])
        );
        assert_eq!(lod_level_sources(&[None, some("b"), None, None]), Some([(1, 1.0), (1, 1.0), (1, 0.5), (1, 0.25)]));
        assert_eq!(lod_level_sources(&[None, None, None, None]), None);
    }

    #[test]
    fn lod_owner_component_goes_before_the_first_component_once() {
        let mut subs = vec![
            sub("EDID", b"X\0".to_vec()),
            sub("OBND", vec![0; 12]),
            sub("BFCB", b"BGSKeywordForm_Component\0".to_vec()),
            sub("BFCE", Vec::new()),
            sub("MODL", b"a.nif\0".to_vec()),
        ];
        assert!(add_lod_owner_component(&mut subs));
        let sigs: Vec<&str> = subs.iter().map(|s| s.signature.as_str()).collect();
        assert_eq!(sigs, ["EDID", "OBND", "BFCB", "REFL", "BFCE", "BFCB", "BFCE", "MODL"]);
        assert_eq!(&subs[2].data[..], b"BGSLodOwner_Component\0");
        assert!(subs[3].data.starts_with(b"BETH"));
        assert!(!add_lod_owner_component(&mut subs));

        let mut bare = vec![sub("EDID", b"X\0".to_vec()), sub("MODL", b"a.nif\0".to_vec())];
        assert!(add_lod_owner_component(&mut bare));
        assert_eq!(bare[1].signature, "BFCB");
        assert_eq!(bare.last().unwrap().signature, "MODL");
    }

    #[test]
    fn plugin_db_points_each_base_at_its_four_lod_meshes() {
        let db = plugin_lod_db(&[(0x0100_0900, "Architecture\\Wall.nif"), (0x0100_0800, "Landscape\\Rocks\\RockA.nif")]);
        assert_eq!(db.entries.iter().map(|e| e.key).collect::<Vec<_>>(), [0x0100_0800, 0x0100_0900]);
        for level in 0..LOD_LEVELS {
            let expected = crate::phase::lod_runtime_db::ResourceId::of_path(&format!(
                "meshes\\lod\\generated\\landscape\\rocks\\rocka_lod_{level}.nif"
            ));
            assert_eq!(db.entries[0].meshes[level], expected);
        }
        assert!(db.entries.iter().all(|e| e.material_swaps.iter().all(Vec::is_empty)));
    }
}

//! `starfield_decals`: the material leg of `starfield:fo4` placed decals, run after `translate_v2`. The translate turned each `PDCL` into a
//! `TXST` with no material; FO4 cannot draw a layered `.mat` on one, so each material is baked into a BGSM with its textures (with
//! `--native-assets` too, where models keep their `.mat`) and named in `MNAM`.

use std::collections::BTreeMap;
use std::path::PathBuf;

use conv_core::plugin::Plugin;
use conv_legacy_model::formkey_mapper::FormKeyMapper;
use conv_legacy_model::record::FieldValue;
use materials_native::convert::{Game as MaterialGame, downgrade_bgsm};
use materials_native::sf_mat_bake::{self, SfMaterial};
use rayon::prelude::*;

use crate::phase::starfield_sounds::set_field;
use crate::phase::{LogLevel, Phase, PhaseCtx, PhaseError, PhaseEvent, PhaseReport};
use crate::source_read::read_record_relayout_by_form_key;
use crate::target_write::replace_records_native;

const PHASE: &str = "starfield_decals";
/// A faint vanilla stain for a decal whose material does not bake: its refs are placed already, and a texture set needs a material.
const FALLBACK_MATERIAL: &str = "decals\\GrimeSubtle01.BGSM";

pub struct StarfieldDecalsPhase;

impl Phase for StarfieldDecalsPhase {
    fn name(&self) -> &'static str {
        PHASE
    }

    fn run(&self, ctx: &mut PhaseCtx<'_>) -> Result<PhaseReport, PhaseError> {
        let internal = |e: String| PhaseError::Internal(format!("{PHASE}: {e}"));
        let root = ctx.source_extracted_dir.to_path_buf();
        let source_handle = ctx.run.source_handle().ok_or_else(|| internal("requires a source plugin".into()))?;
        let source_path = regen_taps::write::handle_file_path(source_handle).map(PathBuf::from).ok_or_else(|| internal("source plugin has no file".into()))?;
        let source = Plugin::open(&source_path).map_err(|e| internal(format!("{}: {e}", source_path.display())))?;

        // `.mat` path in lowercase → its path as written and the decals that use it.
        let mut decals: BTreeMap<String, (String, Vec<u32>)> = BTreeMap::new();
        for &raw in source.form_ids(b"PDCL") {
            if let Some(mat) = conv_rules_starfield::translate::decals::material(&source, raw) {
                decals.entry(mat.to_ascii_lowercase()).or_insert_with(|| (mat, Vec::new())).1.push(raw);
            }
        }
        ctx.check_cancel()?;

        let namespace = crate::native_starfield::material_namespace(ctx.run);
        let cdb = root.join("materials").join("materialsbeta.cdb");
        let sink = ctx.run.output_sink.clone();
        let data = ctx.mod_path.join("data");
        let write = |rel: &str, bytes: &[u8]| crate::sinks::sink_write_or_fs(sink.as_ref(), &data.join(rel), rel, bytes).map_err(|e| format!("{rel}: {e}"));
        let bake = |mat: &str| -> Result<String, String> {
            let mat = format!("Materials\\{mat}");
            let mut payload = materials_native::cdb_to_bgsm::project_material(&cdb, &mat)?;
            // A texture set takes a lit material only.
            payload.surface.effect = false;
            let baked = sf_mat_bake::convert(&payload, &root, &mat, &namespace)?;
            let SfMaterial::Bgsm(mut bgsm) = baked.material else { unreachable!("not an effect material") };
            bgsm.header.decal = true;
            // The bake cuts opacity out at a threshold; decals fade at their edges, as FO4's own do.
            bgsm.header.alpha_test = false;
            bgsm.header.alpha_blend_mode0 = 1;
            let path = sf_mat_bake::output_material_path(&format!("{namespace}\\{}", &mat["Materials\\".len()..]), false);
            let bgsm = downgrade_bgsm(bgsm, &mat, MaterialGame::Starfield, MaterialGame::Fo4);
            for texture in &baked.textures {
                write(&texture.path, &texture.bytes)?;
            }
            write(&format!("materials/{}", path.replace('\\', "/")), &materials_native::bgsm::write(&bgsm))?;
            Ok(path)
        };
        let baked: Vec<(&[u32], Result<String, String>)> = decals.par_iter().map(|(_, (mat, users))| (users.as_slice(), bake(mat).map_err(|e| format!("{mat}: {e}")))).collect();
        ctx.check_cancel()?;

        let interner = &ctx.run.interner;
        let state = ctx.run.mapper_state.as_mut().ok_or_else(|| internal("mapper_state not initialized; must run after translate".into()))?;
        let mapper = FormKeyMapper::from_state(state, interner);
        let options = mapper.state().options.clone();
        let schema = ctx.run.schema_target.clone();
        let handle = ctx.run.target_handle_id;
        let mut changed = Vec::new();
        let mut unwired = 0u32;
        let mut failures = Vec::new();
        for (users, path) in &baked {
            let path = path.as_deref().unwrap_or_else(|error| {
                failures.push(error);
                FALLBACK_MATERIAL
            });
            for &raw in *users {
                let record = options
                    .source_form_key_for_raw_formid(raw, interner)
                    .and_then(|key| mapper.lookup(key))
                    .and_then(|key| read_record_relayout_by_form_key(handle, &key, schema.as_ref(), interner, None).ok());
                match record {
                    Some(mut record) => {
                        set_field(&mut record, schema.as_ref(), "MNAM", FieldValue::String(interner.intern(path)));
                        changed.push(record);
                    }
                    None => unwired += 1,
                }
            }
        }
        let records_changed = changed.len() as u32;
        replace_records_native(handle, changed, schema.as_ref(), interner).map_err(|e| internal(e.to_string()))?;

        let failed = failures.len() as u32;
        let written = baked.len() as u32 - failed;
        for (level, message) in failures
            .iter()
            .take(20)
            .map(|failure| (LogLevel::Warn, format!("{PHASE}: {failure}")))
            .chain([(LogLevel::Info, format!("{PHASE}: materials={written}/{} texture_sets_wired={records_changed} unwired={unwired}", baked.len()))])
        {
            let _ = ctx.run.event_tx.try_send(PhaseEvent::Log { phase: PHASE, level, message });
        }
        Ok(PhaseReport { records_changed, assets_written: written, warnings: failed + unwired, items_failed: failed, ..Default::default() })
    }
}

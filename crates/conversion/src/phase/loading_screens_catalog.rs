//! `emit_loading_screens_catalog`: FO76 loading screens (LSCR) for the Tales runtime pick. FO4 can't show these records (2D BNAM image vs FO4's NNAM model),
//! so translation drops LSCR and Tales draws the screen through Fusion HUD, choosing it as `LoadingMenu::PopulateLoadScreens` does:
//! by each screen's conditions on the player at the destination.

use std::collections::{BTreeSet, HashMap, HashSet};

use serde_json::json;

use crate::game::Game;
use crate::phase::leveled_catalog::decode::{self, Diagnostics};
use crate::phase::leveled_catalog::{Resolved, resolve_outputs, write_catalog};
use crate::phase::{Phase, PhaseCtx, PhaseError, PhaseReport};
use crate::session::open_session;
use conv_legacy_model::ids::SigCode;

pub struct LoadingScreensCatalogPhase;

const SCHEMA_VERSION: u32 = 1;
const DELETED: u32 = 0x20;
const BACKGROUNDS: &str = "textures/interface/loadingmenubackgrounds/";

struct SourceScreen {
    raw: u32,
    editor_id: String,
    text: String,
    background: Option<String>,
    conditions: Vec<[u8; 32]>,
}

fn internal(error: impl std::fmt::Display) -> PhaseError {
    PhaseError::Internal(error.to_string())
}

/// BNAM `data\Textures\Interface\LoadingMenuBackgrounds\LS_X.DDS` as the path Tales reads,
/// `Textures/interface/loadingmenubackgrounds/ls_x.dds`; None for anything outside that folder.
fn background_path(bnam: &[u8]) -> Option<String> {
    let path = String::from_utf8_lossy(bnam).trim_end_matches('\0').replace('\\', "/").to_lowercase();
    let path = path.strip_prefix("data/").unwrap_or(&path);
    let name = path.strip_prefix(BACKGROUNDS)?;
    (name.ends_with(".dds") && !name.is_empty() && !name.contains('/') && !name.contains("..") && !name.contains(':'))
        .then(|| format!("Textures/interface/loadingmenubackgrounds/{name}"))
}

impl Phase for LoadingScreensCatalogPhase {
    fn name(&self) -> &'static str {
        "emit_loading_screens_catalog"
    }

    fn run(&self, ctx: &mut PhaseCtx<'_>) -> Result<PhaseReport, PhaseError> {
        if ctx.run.source != Game::Fo76 || ctx.run.target != Game::Fo4 {
            return Ok(PhaseReport::default());
        }
        if ctx.mod_path.as_os_str().is_empty() {
            return Err(PhaseError::BadParams("loading screens catalog requires mod_path".into()));
        }
        let output_plugin = ctx.run.config.output_plugin_name.clone();
        let mut session = open_session(ctx.run.target_handle_id, Some(ctx.run.source_handle_id)).map_err(internal)?;
        let (masters, plugin) = session
            .handle_load_order(ctx.run.source_handle_id)
            .map(|(masters, plugin)| (masters.to_vec(), plugin.to_string()))
            .map_err(internal)?;
        let mut screens = Vec::new();
        let mut undecodable = Vec::new();
        {
            let scan = session.handle_raw_scan(ctx.run.source_handle_id).map_err(internal)?;
            for raw in scan.raw_form_ids_of_sig(SigCode::from_str("LSCR").expect("signature")) {
                ctx.check_cancel()?;
                let read = scan.with_record(raw, |record| {
                    if record.flags & DELETED != 0 {
                        return None;
                    }
                    let fields = esp_authoring_core::plugin_runtime::effective_subrecords_for_record(record);
                    let field = |signature: &str| fields.iter().find(|field| field.signature == signature);
                    Some((
                        decode::editor_id(&fields),
                        field("DESC").and_then(|field| scan.lstring(&field.data)).unwrap_or_default(),
                        field("BNAM").and_then(|field| background_path(&field.data)),
                        decode::decode_conditions(&fields),
                    ))
                });
                match read.flatten() {
                    Some((editor_id, text, background, Ok(conditions))) => {
                        screens.push(SourceScreen { raw, editor_id, text, background, conditions })
                    }
                    Some((editor_id, _, _, Err(error))) => undecodable.push(format!("{raw:08X} {editor_id}: {error}")),
                    None => {}
                }
            }
        }

        let mut wanted = BTreeSet::new();
        for screen in &screens {
            decode::condition_references(&screen.conditions, &mut wanted);
        }
        let mut keys = Resolved { masters, plugin, outputs: HashMap::new(), factions: HashSet::new() };
        keys.outputs = resolve_outputs(ctx, &mut session, &keys, &wanted)?;
        drop(session);

        let mut diagnostics = Diagnostics::default();
        let mut no_background = Vec::new();
        let mut rows = Vec::new();
        for screen in &screens {
            let source = decode::Keys::source(&keys, screen.raw).unwrap_or_default();
            // FO4 skips a screen without art (CollectGoodLoadingScreensFunctor needs its load NIF).
            let Some(background) = &screen.background else {
                no_background.push(source);
                continue;
            };
            rows.push(json!({
                "source": source,
                "editor_id": screen.editor_id,
                "background": background,
                "text": screen.text,
                "conditions": decode::conditions_json(&screen.conditions, &keys, &mut diagnostics),
            }));
        }
        rows.sort_by(|left, right| left["source"].as_str().cmp(&right["source"].as_str()));
        let screen_count = rows.len();
        let catalog = json!({
            "version": SCHEMA_VERSION,
            "settings": {"source_plugin": keys.plugin},
            "screens": rows,
            "diagnostics": {
                "screens": screen_count,
                "no_background": no_background,
                "undecodable": undecodable,
                "unmapped_forms": diagnostics.unmapped_forms,
                "unresolved_conditions": diagnostics.unresolved_conditions,
            },
        });
        write_catalog(ctx.mod_path, "LoadingScreens", &output_plugin, &catalog)?;
        Ok(PhaseReport {
            assets_written: 1,
            records_changed: u32::try_from(screen_count).unwrap_or(u32::MAX),
            warnings: u32::try_from(diagnostics.unmapped_forms.len()).unwrap_or(u32::MAX),
            ..PhaseReport::default()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backgrounds_read_as_the_tales_texture_path() {
        let bnam = b"data\\Textures\\Interface\\LoadingMenuBackgrounds\\LS_CloudyFoggyWoods.DDS\0";
        assert_eq!(
            background_path(bnam).as_deref(),
            Some("Textures/interface/loadingmenubackgrounds/ls_cloudyfoggywoods.dds")
        );
        assert_eq!(
            background_path(b"Textures\\Interface\\LoadingMenuBackgrounds\\LS_A.dds").as_deref(),
            Some("Textures/interface/loadingmenubackgrounds/ls_a.dds")
        );
        for outside in [&b"data\\Textures\\Other\\LS_A.DDS\0"[..], b"data\\Textures\\Interface\\LoadingMenuBackgrounds\\x\\..\\a.dds", b""] {
            assert_eq!(background_path(outside), None);
        }
    }
}

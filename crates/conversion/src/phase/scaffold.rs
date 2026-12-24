// Phase: scaffold. Creates the mod directory skeleton (data/Meshes, Textures, Materials, Sound and Scripts,
// plus yaml/ when emit_authoring_yaml is set) and a .modprefix sentinel holding mod_prefix.
// Params: mod_prefix, output_plugin_name, emit_authoring_yaml. assets_written = directories created.

use crate::phase::{LogLevel, Phase, PhaseCtx, PhaseError, PhaseEvent, PhaseReport};

pub struct ScaffoldPhase;

impl Phase for ScaffoldPhase {
    fn name(&self) -> &'static str {
        "scaffold"
    }

    fn run(&self, ctx: &mut PhaseCtx<'_>) -> Result<PhaseReport, PhaseError> {
        let p = ctx.params;

        let mod_prefix = p
            .get("mod_prefix")
            .and_then(|v| v.as_str())
            .unwrap_or("B21")
            .to_string();

        let emit_authoring_yaml = p
            .get("emit_authoring_yaml")
            .and_then(|v| v.as_bool())
            .unwrap_or(true);

        ctx.check_cancel()?;

        let mod_path = ctx.mod_path;
        let mut dirs_created: u32 = 0;

        let data_dir = mod_path.join("data");
        for subdir in &["Meshes", "Textures", "Materials", "Sound", "Scripts"] {
            let dir = data_dir.join(subdir);
            if let Err(e) = std::fs::create_dir_all(&dir) {
                return Err(PhaseError::Internal(format!(
                    "scaffold: mkdir '{}' failed: {e}",
                    dir.display()
                )));
            }
            dirs_created += 1;
        }

        if emit_authoring_yaml {
            let yaml_dir = mod_path.join("yaml");
            if let Err(e) = std::fs::create_dir_all(&yaml_dir) {
                return Err(PhaseError::Internal(format!(
                    "scaffold: mkdir yaml/ failed: {e}",
                )));
            }
            dirs_created += 1;
        }

        if !mod_prefix.is_empty() {
            let sentinel = mod_path.join(".modprefix");
            if let Err(e) = std::fs::write(&sentinel, mod_prefix.as_bytes()) {
                let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
                    phase: self.name(),
                    level: LogLevel::Warn,
                    message: format!("scaffold: failed to write .modprefix: {e}"),
                });
            }
        }

        let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
            phase: self.name(),
            level: LogLevel::Info,
            message: format!(
                "scaffold: created {dirs_created} directories under '{}'",
                mod_path.display()
            ),
        });

        Ok(PhaseReport {
            assets_written: dirs_created,
            ..Default::default()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;

    use crate::run::{RunConfig, RunError, RunParams, create_run};
    use crate::game::Game;

    fn make_run() -> crate::run::OwnedRun {
        create_run(RunParams {
            source: Game::Fo4,
            target: Game::Fo4,
            source_handle_id: 9999,
            target_handle_id: 9998,
            master_handle_ids: vec![],
            config: RunConfig {
                output_plugin_name: "Output.esp".into(),
                ..Default::default()
            },
        })
        .unwrap()
    }

    #[test]
    fn scaffold_creates_data_subdirs_and_yaml_dir_only_when_enabled() {
        let tmp = tempfile::tempdir().unwrap();
        let mod_path = tmp.path().to_path_buf();
        let owned = make_run();

        let result = owned.with(|run| -> Result<PhaseReport, RunError> {
            let cancel = Arc::new(AtomicBool::new(false));
            let params = serde_json::json!({
                "mod_prefix": "B21",
                "output_plugin_name": "Test.esp",
                "emit_authoring_yaml": true
            });
            let source_dir = mod_path.clone();
            let mut ctx = crate::phase::PhaseCtx {
                run,
                mod_path: &mod_path,
                source_extracted_dir: &source_dir,
                target_extracted_dir: None,
                target_data_dir: None,
                params: &params,
                cancel: &cancel,
            };
            ScaffoldPhase
                .run(&mut ctx)
                .map_err(|e| RunError::InvalidConfig(e.to_string()))
        })
        .unwrap();

        assert!(
            result.assets_written >= 6,
            "expected >=6 dirs (5 data + yaml)"
        );
        assert!(mod_path.join("data").join("Meshes").is_dir());
        assert!(mod_path.join("data").join("Textures").is_dir());
        assert!(mod_path.join("data").join("Materials").is_dir());
        assert!(mod_path.join("data").join("Sound").is_dir());
        assert!(mod_path.join("data").join("Scripts").is_dir());
        assert!(mod_path.join("yaml").is_dir());

        drop(owned);

        let tmp = tempfile::tempdir().unwrap();
        let mod_path = tmp.path().to_path_buf();
        let owned = make_run();

        let report = owned.with(|run| -> Result<PhaseReport, RunError> {
            let cancel = Arc::new(AtomicBool::new(false));
            let params = serde_json::json!({
                "mod_prefix": "B21",
                "output_plugin_name": "Test.esp",
                "emit_authoring_yaml": false
            });
            let source_dir = mod_path.clone();
            let mut ctx = crate::phase::PhaseCtx {
                run,
                mod_path: &mod_path,
                source_extracted_dir: &source_dir,
                target_extracted_dir: None,
                target_data_dir: None,
                params: &params,
                cancel: &cancel,
            };
            ScaffoldPhase
                .run(&mut ctx)
                .map_err(|e| RunError::InvalidConfig(e.to_string()))
        })
        .unwrap();

        assert_eq!(report.assets_written, 5, "5 dirs when yaml disabled");
        assert!(!mod_path.join("yaml").exists(), "yaml/ must not exist");
        drop(owned);
    }
}

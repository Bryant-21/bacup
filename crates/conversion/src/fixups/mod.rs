//! Fixup trait and registry for the FO76→FO4 conversion pipeline.
//!
//! `FixupRegistry::run_all` runs fixups in registration order and loops `convergent()` ones to a fixed point.

pub(crate) mod allow_interior_fast_travel;
pub mod assign_legacy_worldspace_music;
pub mod creature;
pub(crate) mod curve_table;
pub mod face;
pub mod harvest_modt;
#[cfg(test)]
mod legacy_weap_rule_tests;
pub mod havok;
pub mod ltex_txst_synth;
pub(crate) mod mark_public_wastelanders_hubs;
pub(crate) mod master_record_numbering;
pub mod normalize_light_radii;
pub(crate) mod quest_script_vmad;
pub mod ref_index;
pub mod remap_struct_internal_formids;
pub mod synthesize_legacy_music;

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use conv_legacy_model::formkey_mapper::FormKeyMapper;
use crate::full_plugin::{AssetPhaseFlags, FixupScope, FixupStatus, FullPluginRunState};
use conv_legacy_model::schema::AuthoringSchema;
use crate::session::{PluginSession, open_session};
use conv_legacy_model::sym::Sym;

#[derive(Default, Clone)]
pub struct FixupConfig {
    /// Abort on a structural problem instead of demoting it to a warning.
    pub strict: bool,
    pub preserve_source_ids: bool,
    /// Lets fixups pull in base-game records for references with no FO76 equivalent.
    pub use_base_game_assets: bool,
    pub is_whole_plugin: bool,
    /// Record signature of the conversion root; `None` for a whole-plugin run.
    pub root_sig: Option<conv_legacy_model::ids::SigCode>,
    pub skip_record_sigs: rustc_hash::FxHashSet<String>,
    pub mod_path: Option<std::path::PathBuf>,
    pub source_extracted_dir: Option<std::path::PathBuf>,
    pub additional_source_asset_roots: Vec<std::path::PathBuf>,
    pub legacy_music_tracks: Vec<crate::run::LegacyMusicTrackRow>,
    /// Must be the extracted root: fixups resolve paths like `Meshes/Actors/Character/Behaviors` under it.
    pub target_extracted_dir: Option<std::path::PathBuf>,
    /// Archives to read base-game files from when the target was never extracted.
    pub target_assets: Option<Arc<crate::target_assets::TargetAssetStore>>,
    pub target_master_handle_ids: Vec<u64>,
    pub target_schema: Option<Arc<AuthoringSchema>>,
    pub source_schema: Option<Arc<AuthoringSchema>>,
    pub asset_phases: AssetPhaseFlags,
    /// Set for whole-plugin FO76→FO4 worldspace runs. The cell-slice copy re-inserts exterior placed children after the fixups, so pre-copy
    /// fixups defer LCTN placed-ref targets (LCUN/LCEP/ACEP) and the LCPR/LCSR arrays; `ConversionRun::repair_placed_child_refs` resolves them post-copy.
    pub defer_placed_child_ref_class: bool,
    pub frame_power_armor: bool,
}

/// State for one fixup invocation. `FormKeyMapper` is passed separately because it already borrows a
/// `StringInterner`, and nesting it here would nest lifetimes.
pub struct FixupContext<'a> {
    pub source_handle_id: u64,
    pub target_handle_id: u64,
    pub schema_target: &'a Arc<AuthoringSchema>,
    pub schema_source: &'a Arc<AuthoringSchema>,
    pub skip_record_sigs: &'a rustc_hash::FxHashSet<String>,
    pub mod_path: Option<&'a Path>,
    pub source_extracted_dir: Option<&'a Path>,
    pub target_master_handle_ids: &'a [u64],
    pub config: &'a FixupConfig,
}

pub fn empty_skip_record_sigs() -> &'static rustc_hash::FxHashSet<String> {
    use std::sync::OnceLock;
    static EMPTY: OnceLock<rustc_hash::FxHashSet<String>> = OnceLock::new();
    EMPTY.get_or_init(rustc_hash::FxHashSet::default)
}

#[derive(Clone, Debug)]
pub struct FixupReport {
    pub records_changed: u32,
    pub records_dropped: u32,
    pub records_added: u32,
    pub warnings: Vec<Sym>,
    pub diagnostics: Vec<Sym>,
    pub elapsed_ms: u64,
    pub iteration: u32,
    pub status: FixupStatus,
    pub scope: FixupScope,
    pub message: Option<Sym>,
    /// `(old, new)` AddonNode `NodeIndex` reassignments from `resolve_addon_node_indices`, for the NIF phase to repoint `BSValueNode` blocks.
    pub addon_index_remap: Vec<(i64, i64)>,
}

impl FixupReport {
    pub fn is_no_op(&self) -> bool {
        self.records_changed + self.records_dropped + self.records_added == 0
    }

    pub fn empty() -> Self {
        Self {
            records_changed: 0,
            records_dropped: 0,
            records_added: 0,
            warnings: Vec::new(),
            diagnostics: Vec::new(),
            elapsed_ms: 0,
            iteration: 1,
            status: FixupStatus::Ran,
            scope: FixupScope::WholePluginSafe,
            message: None,
            addon_index_remap: Vec::new(),
        }
    }
}

fn skipped_report(scope: FixupScope, message: Sym) -> FixupReport {
    let mut report = FixupReport::empty();
    report.status = FixupStatus::Skipped;
    report.scope = scope;
    report.message = Some(message);
    report.iteration = 0;
    report
}

fn whole_plugin_skip_message(
    fixup: &dyn Fixup,
    config: &FixupConfig,
) -> Option<(FixupScope, String)> {
    if !config.is_whole_plugin {
        return None;
    }

    let scope = fixup.scope();
    let asset_allowed =
        matches!(scope, FixupScope::AssetOnly) && fixup.asset_phase_allowed(&config.asset_phases);
    let should_skip = matches!(scope, FixupScope::GraphOnly | FixupScope::DisabledPending)
        || (matches!(scope, FixupScope::AssetOnly) && !asset_allowed);

    should_skip.then(|| {
        (
            scope,
            format!("fixup_skipped:{}:{}", fixup.name(), scope.as_str()),
        )
    })
}

#[derive(Debug)]
pub enum FixupError {
    /// A convergent fixup did not reach a fixed point in 64 iterations. Carries the fixup name.
    ConvergenceFailure(&'static str),
    HandleError(String),
    SchemaError(String),
    Cancelled,
    Other(String),
}

impl std::fmt::Display for FixupError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FixupError::ConvergenceFailure(name) => {
                write!(f, "fixup '{name}' failed to converge within 64 iterations")
            }
            FixupError::HandleError(msg) => write!(f, "handle error: {msg}"),
            FixupError::SchemaError(msg) => write!(f, "schema error: {msg}"),
            FixupError::Cancelled => write!(f, "fixup run cancelled"),
            FixupError::Other(msg) => write!(f, "fixup error: {msg}"),
        }
    }
}

impl std::error::Error for FixupError {}

/// A converter-made record's FormKey by its stable key ([`conv_core::converter_ids`]); the key is also the record's synthetic source.
pub fn allocate_keyed(
    mapper: &mut FormKeyMapper,
    kind: &str,
    identity: impl std::fmt::Display,
) -> Result<conv_legacy_model::ids::FormKey, FixupError> {
    allocate_key(mapper, &conv_core::converter_ids::ConverterKey::new(kind, identity))
}

/// [`allocate_keyed`] for a key built elsewhere.
pub fn allocate_key(mapper: &mut FormKeyMapper, key: &conv_core::converter_ids::ConverterKey) -> Result<conv_legacy_model::ids::FormKey, FixupError> {
    let source = conv_legacy_model::ids::FormKey { local: 0, plugin: mapper.interner.intern(key.as_str()) };
    mapper.allocate_keyed(source, key).map_err(FixupError::Other)
}

/// Like [`allocate_keyed`], but reuses a vanilla record with this EditorID and signature when the mapper's remap
/// gates allow it, and then takes no converter id.
pub fn allocate_keyed_or_vanilla(
    mapper: &mut FormKeyMapper,
    kind: &str,
    identity: impl std::fmt::Display,
    editor_id: Sym,
    sig: conv_legacy_model::ids::SigCode,
) -> Result<conv_legacy_model::ids::FormKey, FixupError> {
    let key = conv_core::converter_ids::ConverterKey::new(kind, identity);
    let source = conv_legacy_model::ids::FormKey { local: 0, plugin: mapper.interner.intern(key.as_str()) };
    if mapper.lookup(source).is_none()
        && let Some(vanilla) = mapper.vanilla_remap(source, editor_id, sig)
    {
        mapper.add_mapping(source, vanilla);
        return Ok(vanilla);
    }
    mapper.allocate_keyed(source, &key).map_err(FixupError::Other)
}

/// A converter's one record of `sig` named `editor_id`: `<SIG>.singleton|<EditorID>`, or its vanilla namesake.
pub fn allocate_singleton(
    mapper: &mut FormKeyMapper,
    sig: conv_legacy_model::ids::SigCode,
    editor_id: &str,
) -> Result<conv_legacy_model::ids::FormKey, FixupError> {
    let editor_id_sym = mapper.interner.intern(editor_id);
    allocate_keyed_or_vanilla(mapper, &format!("{}.singleton", sig.as_str()), editor_id, editor_id_sym, sig)
}

/// Stable names for the records a converter-made record is keyed on, as [`conv_core::converter_ids::form`]. An
/// output-plugin record takes the name of the lowest source record mapped to it; any other record uses its own FormKey.
pub struct SourceIdentities<'a> {
    interner: &'a conv_legacy_model::sym::StringInterner,
    sources: rustc_hash::FxHashMap<conv_legacy_model::ids::FormKey, conv_legacy_model::ids::FormKey>,
}

impl<'a> SourceIdentities<'a> {
    pub fn new(mapper: &mut FormKeyMapper<'a>) -> Self {
        let (output, interner) = (mapper.output_plugin_sym(), mapper.interner);
        let mut identities = SourceIdentities { interner, sources: Default::default() };
        let mut sources = rustc_hash::FxHashMap::default();
        for (source, target) in mapper.source_to_target_iter().filter(|(_, target)| target.plugin == output) {
            sources
                .entry(target)
                .and_modify(|lowest| if identities.form(source) < identities.form(*lowest) { *lowest = source })
                .or_insert(source);
        }
        identities.sources = sources;
        identities
    }

    pub fn of(&self, key: conv_legacy_model::ids::FormKey) -> String {
        self.form(self.sources.get(&key).copied().unwrap_or(key))
    }

    fn form(&self, key: conv_legacy_model::ids::FormKey) -> String {
        conv_core::converter_ids::form(self.interner.resolve(key.plugin).unwrap_or(""), key.local).to_string()
    }
}

/// A post-translation fixup pass. `run` takes the `FormKeyMapper` directly because `FixupContext` cannot hold it.
pub trait Fixup: Send + Sync {
    fn name(&self) -> &'static str;

    fn scope(&self) -> FixupScope {
        FixupScope::WholePluginSafe
    }

    fn asset_phase_allowed(&self, _phases: &AssetPhaseFlags) -> bool {
        false
    }

    fn applies_to(&self, _ctx: &FixupContext) -> bool {
        true
    }

    fn run(
        &self,
        _ctx: &mut FixupContext,
        _mapper: &mut FormKeyMapper,
    ) -> Result<FixupReport, FixupError> {
        Err(FixupError::Other(format!(
            "fixup '{}' does not implement the legacy API",
            self.name()
        )))
    }

    fn uses_session(&self) -> bool {
        false
    }

    fn requires_mod_path(&self) -> bool {
        false
    }

    fn applies_to_session(&self, _session: &PluginSession, config: &FixupConfig) -> bool {
        self.uses_session() && (!self.requires_mod_path() || config.mod_path.is_some())
    }

    fn run_with_session(
        &self,
        _session: &mut PluginSession,
        _mapper: &mut FormKeyMapper,
        _config: &FixupConfig,
    ) -> Result<FixupReport, FixupError> {
        Err(FixupError::Other(format!(
            "fixup '{}' does not implement the session API",
            self.name()
        )))
    }

    /// Overrides the generic session run, which would scan the full target plugin.
    fn run_full_plugin_worklist(
        &self,
        _session: &mut PluginSession,
        _mapper: &mut FormKeyMapper,
        _config: &FixupConfig,
        _state: &FullPluginRunState,
    ) -> Result<Option<FixupReport>, FixupError> {
        Ok(None)
    }

    /// When `true`, re-run until `FixupReport::is_no_op()` or the 64-iteration budget runs out; for fixups whose output feeds their own input.
    fn convergent(&self) -> bool {
        false
    }
}

pub struct FixupRegistry {
    in_run_order: Vec<Box<dyn Fixup>>,
}

impl FixupRegistry {
    pub fn new() -> Self {
        Self {
            in_run_order: Vec::new(),
        }
    }

    pub fn register(&mut self, f: Box<dyn Fixup>) {
        self.in_run_order.push(f);
    }

    pub fn fixup_names(&self) -> Vec<&'static str> {
        self.in_run_order.iter().map(|f| f.name()).collect()
    }

    /// Convergent fixups loop until their report is a no-op; running past 64 iterations returns `FixupError::ConvergenceFailure`.
    pub fn run_all_in_session(
        &self,
        session: &mut PluginSession,
        mapper: &mut FormKeyMapper,
        config: &FixupConfig,
    ) -> Result<Vec<(String, FixupReport)>, FixupError> {
        self.run_all_in_session_with_progress(
            session,
            mapper,
            config,
            |_name, _iteration, _status, _report| {},
        )
    }

    pub fn run_all_in_session_with_progress<F>(
        &self,
        session: &mut PluginSession,
        mapper: &mut FormKeyMapper,
        config: &FixupConfig,
        progress: F,
    ) -> Result<Vec<(String, FixupReport)>, FixupError>
    where
        F: FnMut(&'static str, u32, &'static str, Option<&FixupReport>),
    {
        self.run_all_in_session_with_progress_and_cancel(session, mapper, config, progress, None)
    }

    pub fn run_all_in_session_with_progress_and_cancel<F>(
        &self,
        session: &mut PluginSession,
        mapper: &mut FormKeyMapper,
        config: &FixupConfig,
        mut progress: F,
        cancel: Option<&AtomicBool>,
    ) -> Result<Vec<(String, FixupReport)>, FixupError>
    where
        F: FnMut(&'static str, u32, &'static str, Option<&FixupReport>),
    {
        let mut reports: Vec<(String, FixupReport)> = Vec::new();

        session.flush_pending_effects();
        for fixup in &self.in_run_order {
            if let Some(c) = cancel {
                if c.load(Ordering::Relaxed) {
                    return Err(FixupError::Cancelled);
                }
            }
            if !fixup.uses_session() {
                continue;
            }

            if let Some((scope, message)) = whole_plugin_skip_message(fixup.as_ref(), config) {
                let report = skipped_report(scope, mapper.interner.intern(&message));
                progress(fixup.name(), 0, "skipped", Some(&report));
                reports.push((fixup.name().to_string(), report));
                continue;
            }

            session.flush_pending_effects();
            if !fixup.applies_to_session(session, config) {
                continue;
            }

            let mut iter = 0u32;
            loop {
                if let Some(c) = cancel {
                    if c.load(Ordering::Relaxed) {
                        return Err(FixupError::Cancelled);
                    }
                }
                session.flush_pending_effects();
                let iteration = iter + 1;
                let start = Instant::now();
                progress(fixup.name(), iteration, "started", None);
                let mut report = fixup.run_with_session(session, mapper, config)?;
                report.elapsed_ms = start.elapsed().as_millis().try_into().unwrap_or(u64::MAX);
                report.iteration = iteration;
                report.status = FixupStatus::Ran;
                report.scope = fixup.scope();
                let no_op = report.is_no_op();
                session.flush_pending_effects();
                progress(fixup.name(), iteration, "finished", Some(&report));
                reports.push((fixup.name().to_string(), report));

                if !fixup.convergent() || no_op {
                    break;
                }

                iter += 1;
                if iter > 64 {
                    return Err(FixupError::ConvergenceFailure(fixup.name()));
                }
            }
        }

        Ok(reports)
    }

    pub fn run_all(
        &self,
        ctx: &mut FixupContext,
        mapper: &mut FormKeyMapper,
    ) -> Result<Vec<(String, FixupReport)>, FixupError> {
        self.run_all_with_progress(ctx, mapper, |_name, _iteration, _status, _report| {})
    }

    /// Calls `progress` before and after each iteration. Session fixups get a fresh `PluginSession` per iteration so pending writes flush before the next pass.
    pub fn run_all_with_progress<F>(
        &self,
        ctx: &mut FixupContext,
        mapper: &mut FormKeyMapper,
        progress: F,
    ) -> Result<Vec<(String, FixupReport)>, FixupError>
    where
        F: FnMut(&'static str, u32, &'static str, Option<&FixupReport>),
    {
        self.run_all_with_progress_and_cancel(ctx, mapper, progress, None)
    }

    /// Checks `cancel` between fixups and convergent iterations and returns `FixupError::Cancelled` when set.
    pub fn run_all_with_progress_and_cancel<F>(
        &self,
        ctx: &mut FixupContext,
        mapper: &mut FormKeyMapper,
        progress: F,
        cancel: Option<&AtomicBool>,
    ) -> Result<Vec<(String, FixupReport)>, FixupError>
    where
        F: FnMut(&'static str, u32, &'static str, Option<&FixupReport>),
    {
        self.run_all_with_progress_and_cancel_and_full_plugin_state(
            ctx, mapper, progress, cancel, None,
        )
    }

    pub fn run_all_with_progress_and_cancel_and_full_plugin_state<F>(
        &self,
        ctx: &mut FixupContext,
        mapper: &mut FormKeyMapper,
        mut progress: F,
        cancel: Option<&AtomicBool>,
        full_plugin_state: Option<&FullPluginRunState>,
    ) -> Result<Vec<(String, FixupReport)>, FixupError>
    where
        F: FnMut(&'static str, u32, &'static str, Option<&FixupReport>),
    {
        let config = ctx.config;
        let mut reports: Vec<(String, FixupReport)> = Vec::new();

        for fixup in &self.in_run_order {
            if let Some(c) = cancel {
                if c.load(Ordering::Relaxed) {
                    return Err(FixupError::Cancelled);
                }
            }

            if let Some((scope, message)) = whole_plugin_skip_message(fixup.as_ref(), config) {
                let report = skipped_report(scope, mapper.interner.intern(&message));
                progress(fixup.name(), 0, "skipped", Some(&report));
                reports.push((fixup.name().to_string(), report));
                continue;
            }

            if fixup.uses_session() {
                let source_id = Some(ctx.source_handle_id).filter(|id| *id != 0);
                let applies = {
                    let session = open_session(ctx.target_handle_id, source_id)
                        .map_err(|err| FixupError::HandleError(err.to_string()))?;
                    fixup.applies_to_session(&session, config)
                };
                if !applies {
                    continue;
                }

                let mut iter = 0u32;
                loop {
                    let iteration = iter + 1;
                    progress(fixup.name(), iteration, "started", None);
                    let start = Instant::now();
                    let mut report = {
                        let mut session = open_session(ctx.target_handle_id, source_id)
                            .map_err(|err| FixupError::HandleError(err.to_string()))?;
                        if let Some(state) = full_plugin_state.filter(|_| config.is_whole_plugin) {
                            match fixup.run_full_plugin_worklist(
                                &mut session,
                                mapper,
                                config,
                                state,
                            )? {
                                Some(report) => report,
                                None => fixup.run_with_session(&mut session, mapper, config)?,
                            }
                        } else {
                            fixup.run_with_session(&mut session, mapper, config)?
                        }
                    };
                    report.elapsed_ms = start.elapsed().as_millis().try_into().unwrap_or(u64::MAX);
                    report.iteration = iteration;
                    report.status = FixupStatus::Ran;
                    report.scope = fixup.scope();
                    let no_op = report.is_no_op();
                    progress(fixup.name(), iteration, "finished", Some(&report));
                    reports.push((fixup.name().to_string(), report));

                    if !fixup.convergent() || no_op {
                        break;
                    }

                    iter += 1;
                    if iter > 64 {
                        return Err(FixupError::ConvergenceFailure(fixup.name()));
                    }
                }
                continue;
            }

            if !fixup.applies_to(ctx) {
                continue;
            }

            let mut iter = 0u32;
            loop {
                let iteration = iter + 1;
                let start = Instant::now();
                progress(fixup.name(), iteration, "started", None);
                let mut report = fixup.run(ctx, mapper)?;
                report.elapsed_ms = start.elapsed().as_millis().try_into().unwrap_or(u64::MAX);
                report.iteration = iteration;
                report.status = FixupStatus::Ran;
                report.scope = fixup.scope();
                let no_op = report.is_no_op();
                progress(fixup.name(), iteration, "finished", Some(&report));
                reports.push((fixup.name().to_string(), report));

                if !fixup.convergent() || no_op {
                    break;
                }

                iter += 1;
                if iter > 64 {
                    return Err(FixupError::ConvergenceFailure(fixup.name()));
                }
            }
        }

        Ok(reports)
    }
}

impl Default for FixupRegistry {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use conv_legacy_model::formkey_mapper::{FormKeyMapper, MapperOptions, MapperState};
    use conv_legacy_model::ids::{FormKey, SigCode, SubrecordSig};
    use conv_legacy_model::record::{FieldEntry, FieldValue, Record, RecordFlags};
    use conv_legacy_model::sym::StringInterner;
    use esp_authoring_core::plugin_runtime::plugin_handle_new_native;
    use std::sync::Arc as StdArc;
    use std::sync::atomic::{AtomicU32, Ordering};

    fn create_test_plugin_handle() -> u64 {
        plugin_handle_new_native("FixupRegistryTest.esp", Some("fo4")).expect("test plugin handle")
    }

    fn make_mapper_and_config() -> (StringInterner, MapperState, FixupConfig) {
        let interner = StringInterner::new();
        let config = FixupConfig::default();
        let state = MapperState::new(std::iter::empty(), MapperOptions::default());
        (interner, state, config)
    }

    #[test]
    fn keyed_ids_repeat_by_key_whatever_comes_first() {
        use conv_core::converter_ids::{ConverterIds, Registry};
        let interner = StringInterner::new();
        let run = |registry: Option<&str>, keys: &[&str], extra_first: bool| {
            let mut state = MapperState::new([], MapperOptions { output_plugin_name: "Keyed.esm".into(), ..Default::default() });
            if let Some(text) = registry {
                let registry = StdArc::new(Registry::parse(text).unwrap());
                state.next_object_id = registry.cursor_start("Keyed.esm");
                state.converter_ids = ConverterIds::new(registry);
            }
            let mut mapper = FormKeyMapper::from_state(&mut state, &interner);
            if extra_first {
                mapper.allocate_generated();
                allocate_keyed(&mut mapper, "MUST.test", "unrelated").unwrap();
            }
            let mut ids: Vec<_> = keys.iter().map(|key| (key.to_string(), allocate_keyed(&mut mapper, "MUST.test", key).unwrap().local)).collect();
            assert_eq!(allocate_keyed(&mut mapper, "MUST.test", keys[0]).unwrap().local, ids[0].1, "a key resolves once per run");
            ids.sort();
            (ids, state.converter_ids.next_registry_text())
        };
        let (first, registry) = run(None, &["a", "b"], false);
        assert_eq!(run(None, &["a", "b"], false).0, first, "a second run");
        assert_eq!(run(Some(&registry), &["b", "a"], true).0, first, "another order after another record, over the shipped registry");
    }

    #[test]
    fn keyed_records_reuse_a_vanilla_namesake_without_taking_an_id() {
        use conv_legacy_model::ids::{FormKey, SigCode};
        let interner = StringInterner::new();
        let kywd = SigCode(*b"KYWD");
        let vanilla = FormKey { local: 0x02_4A4B, plugin: interner.intern("Fallout4.esm") };
        let (vanilla_eid, own_eid) = (interner.intern("AnimsWeaponShield"), interner.intern("B21_OwnKeyword"));
        let options = MapperOptions { output_plugin_name: "Keyed.esm".into(), use_base_game_assets: true, ..Default::default() };
        let mut state = MapperState::new([(vanilla_eid, vanilla, kywd)], options);
        let mut mapper = FormKeyMapper::from_state(&mut state, &interner);
        for _ in 0..2 {
            assert_eq!(allocate_keyed_or_vanilla(&mut mapper, "KYWD.singleton", "AnimsWeaponShield", vanilla_eid, kywd).unwrap(), vanilla);
        }
        let own = allocate_keyed_or_vanilla(&mut mapper, "KYWD.singleton", "B21_OwnKeyword", own_eid, kywd).unwrap();
        assert_eq!(interner.resolve(own.plugin), Some("Keyed.esm"));
        drop(mapper);
        let run_ids = state.converter_ids.run_text();
        assert!(!run_ids.contains("AnimsWeaponShield") && run_ids.contains("KYWD.singleton|B21_OwnKeyword"), "{run_ids}");
        assert_eq!(state.used_object_ids.len(), 1, "the vanilla record takes no converter id");
    }

    struct CountingFixup {
        fixup_name: &'static str,
        calls: AtomicU32,
    }

    impl CountingFixup {
        fn new(name: &'static str) -> Self {
            Self {
                fixup_name: name,
                calls: AtomicU32::new(0),
            }
        }
    }

    impl Fixup for CountingFixup {
        fn name(&self) -> &'static str {
            self.fixup_name
        }

        fn uses_session(&self) -> bool {
            true
        }

        fn applies_to_session(&self, _session: &PluginSession, _config: &FixupConfig) -> bool {
            true
        }

        fn run_with_session(
            &self,
            _session: &mut PluginSession,
            _mapper: &mut FormKeyMapper,
            _config: &FixupConfig,
        ) -> Result<FixupReport, FixupError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(FixupReport::empty())
        }
    }

    #[test]
    fn registry_iterates_convergent_fixups_and_skips_non_applicable() {
        {
            let target_handle = create_test_plugin_handle();
            let (mapper_interner, mut mapper_state, config) = make_mapper_and_config();
            let mut mapper = FormKeyMapper::from_state(&mut mapper_state, &mapper_interner);
            let mut session = open_session(target_handle, None).expect("open session");

            let fixup = CountingFixup::new("counting");
            let mut registry = FixupRegistry::new();
            registry.register(Box::new(fixup));

            let reports = registry
                .run_all_in_session(&mut session, &mut mapper, &config)
                .expect("run_all should succeed");

            assert_eq!(reports.len(), 1);
            assert_eq!(reports[0].0, "counting");
            assert_eq!(reports[0].1.iteration, 1);
            assert!(reports[0].1.is_no_op());
        }

        {
            let target_handle = create_test_plugin_handle();
            let (mapper_interner, mut mapper_state, config) = make_mapper_and_config();
            let mut mapper = FormKeyMapper::from_state(&mut mapper_state, &mapper_interner);
            let mut session = open_session(target_handle, None).expect("open session");

            let fixup = ConvergingFixup::new("converging", 3);
            let mut registry = FixupRegistry::new();
            registry.register(Box::new(fixup));

            let reports = registry
                .run_all_in_session(&mut session, &mut mapper, &config)
                .expect("should converge");

            assert_eq!(reports.len(), 4);
            assert_eq!(reports[0].1.iteration, 1);
            assert_eq!(reports[3].1.iteration, 4);
            assert!(reports[3].1.is_no_op());
            for report in &reports[..3] {
                assert!(!report.1.is_no_op());
            }
        }

        {
            let target_handle = create_test_plugin_handle();
            let (mapper_interner, mut mapper_state, config) = make_mapper_and_config();
            let mut mapper = FormKeyMapper::from_state(&mut mapper_state, &mapper_interner);
            let mut session = open_session(target_handle, None).expect("open session");

            let mut registry = FixupRegistry::new();
            registry.register(Box::new(NeverConvergesFixup));

            let result = registry.run_all_in_session(&mut session, &mut mapper, &config);
            assert!(
                matches!(
                    result,
                    Err(FixupError::ConvergenceFailure("never_converges"))
                ),
                "expected ConvergenceFailure, got: {result:?}"
            );
        }

        {
            let target_handle = create_test_plugin_handle();
            let (mapper_interner, mut mapper_state, config) = make_mapper_and_config();
            let mut mapper = FormKeyMapper::from_state(&mut mapper_state, &mapper_interner);
            let mut session = open_session(target_handle, None).expect("open session");

            let mut registry = FixupRegistry::new();
            registry.register(Box::new(NeverAppliesFixup));

            let reports = registry
                .run_all_in_session(&mut session, &mut mapper, &config)
                .expect("run_all should succeed");
            assert!(reports.is_empty());
        }
    }

    struct ConvergingFixup {
        fixup_name: &'static str,
        changes_remaining: AtomicU32,
    }

    impl ConvergingFixup {
        fn new(name: &'static str, changes: u32) -> Self {
            Self {
                fixup_name: name,
                changes_remaining: AtomicU32::new(changes),
            }
        }
    }

    impl Fixup for ConvergingFixup {
        fn name(&self) -> &'static str {
            self.fixup_name
        }

        fn uses_session(&self) -> bool {
            true
        }

        fn convergent(&self) -> bool {
            true
        }

        fn applies_to_session(&self, _session: &PluginSession, _config: &FixupConfig) -> bool {
            true
        }

        fn run_with_session(
            &self,
            _session: &mut PluginSession,
            _mapper: &mut FormKeyMapper,
            _config: &FixupConfig,
        ) -> Result<FixupReport, FixupError> {
            let prev = self
                .changes_remaining
                .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |v| {
                    if v > 0 { Some(v - 1) } else { Some(0) }
                })
                .unwrap();

            if prev > 0 {
                Ok(FixupReport {
                    records_changed: 1,
                    ..FixupReport::empty()
                })
            } else {
                Ok(FixupReport::empty())
            }
        }
    }

    struct NeverConvergesFixup;

    impl Fixup for NeverConvergesFixup {
        fn name(&self) -> &'static str {
            "never_converges"
        }

        fn uses_session(&self) -> bool {
            true
        }

        fn convergent(&self) -> bool {
            true
        }

        fn applies_to_session(&self, _session: &PluginSession, _config: &FixupConfig) -> bool {
            true
        }

        fn run_with_session(
            &self,
            _session: &mut PluginSession,
            _mapper: &mut FormKeyMapper,
            _config: &FixupConfig,
        ) -> Result<FixupReport, FixupError> {
            Ok(FixupReport {
                records_changed: 1,
                ..FixupReport::empty()
            })
        }
    }

    struct NeverAppliesFixup;

    impl Fixup for NeverAppliesFixup {
        fn name(&self) -> &'static str {
            "never_applies"
        }

        fn uses_session(&self) -> bool {
            true
        }

        fn applies_to_session(&self, _session: &PluginSession, _config: &FixupConfig) -> bool {
            false
        }

        fn run_with_session(
            &self,
            _session: &mut PluginSession,
            _mapper: &mut FormKeyMapper,
            _config: &FixupConfig,
        ) -> Result<FixupReport, FixupError> {
            panic!("run() must not be called when applies_to returns false");
        }
    }

    struct HavokAssetFixup {
        calls: StdArc<AtomicU32>,
    }

    impl Fixup for HavokAssetFixup {
        fn name(&self) -> &'static str {
            "havok_asset"
        }

        fn scope(&self) -> FixupScope {
            FixupScope::AssetOnly
        }

        fn asset_phase_allowed(&self, phases: &AssetPhaseFlags) -> bool {
            phases.havok
        }

        fn uses_session(&self) -> bool {
            true
        }

        fn applies_to_session(&self, _session: &PluginSession, _config: &FixupConfig) -> bool {
            true
        }

        fn run_with_session(
            &self,
            _session: &mut PluginSession,
            _mapper: &mut FormKeyMapper,
            _config: &FixupConfig,
        ) -> Result<FixupReport, FixupError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(FixupReport::empty())
        }
    }

    #[test]
    fn whole_plugin_asset_fixup_runs_only_with_its_phase() {
        let target_handle = create_test_plugin_handle();
        let (mapper_interner, mut mapper_state, mut config) = make_mapper_and_config();
        config.is_whole_plugin = true;
        config.asset_phases.animations = true;
        let mut mapper = FormKeyMapper::from_state(&mut mapper_state, &mapper_interner);
        let mut session = open_session(target_handle, None).expect("open session");
        let calls = StdArc::new(AtomicU32::new(0));

        let mut registry = FixupRegistry::new();
        registry.register(Box::new(HavokAssetFixup {
            calls: StdArc::clone(&calls),
        }));

        let reports = registry
            .run_all_in_session(&mut session, &mut mapper, &config)
            .expect("run_all should succeed");

        assert_eq!(reports.len(), 1);
        assert_eq!(reports[0].0, "havok_asset");
        assert_eq!(reports[0].1.status, FixupStatus::Skipped);
        assert_eq!(reports[0].1.scope, FixupScope::AssetOnly);
        assert_eq!(reports[0].1.iteration, 0);
        let message = reports[0]
            .1
            .message
            .and_then(|sym| mapper_interner.resolve(sym))
            .unwrap();
        assert_eq!(message, "fixup_skipped:havok_asset:asset_only");
        assert_eq!(calls.load(Ordering::SeqCst), 0);

        drop(session);

        {
            let target_handle = create_test_plugin_handle();
            let (mapper_interner, mut mapper_state, mut config) = make_mapper_and_config();
            config.is_whole_plugin = true;
            config.asset_phases.havok = true;
            let mut mapper = FormKeyMapper::from_state(&mut mapper_state, &mapper_interner);
            let mut session = open_session(target_handle, None).expect("open session");
            let calls = StdArc::new(AtomicU32::new(0));

            let mut registry = FixupRegistry::new();
            registry.register(Box::new(HavokAssetFixup {
                calls: StdArc::clone(&calls),
            }));

            let reports = registry
                .run_all_in_session(&mut session, &mut mapper, &config)
                .expect("run_all should succeed");

            assert_eq!(reports.len(), 1);
            assert_eq!(reports[0].1.status, FixupStatus::Ran);
            assert_eq!(reports[0].1.scope, FixupScope::AssetOnly);
            assert_eq!(calls.load(Ordering::SeqCst), 1);
        }
    }

    struct AddRecordUntilVisibleFixup;

    impl Fixup for AddRecordUntilVisibleFixup {
        fn name(&self) -> &'static str {
            "add_record_until_visible"
        }

        fn uses_session(&self) -> bool {
            true
        }

        fn convergent(&self) -> bool {
            true
        }

        fn applies_to_session(&self, _session: &PluginSession, _config: &FixupConfig) -> bool {
            true
        }

        fn run_with_session(
            &self,
            session: &mut PluginSession,
            mapper: &mut FormKeyMapper,
            _config: &FixupConfig,
        ) -> Result<FixupReport, FixupError> {
            let ammo_sig = SigCode::from_str("AMMO").expect("valid AMMO sig");
            if !session
                .form_keys_of_sig(ammo_sig, mapper.interner)
                .map_err(|err| FixupError::HandleError(err.to_string()))?
                .is_empty()
            {
                return Ok(FixupReport::empty());
            }

            let schema = session
                .schema()
                .map_err(|err| FixupError::HandleError(err.to_string()))?;
            let edid_sig = SubrecordSig::from_str("EDID").expect("valid EDID sig");
            let edid = mapper.interner.intern("AddedByFixup");
            let fk = FormKey::parse("000800@FixupRegistryTest.esp", mapper.interner)
                .expect("valid form key");
            let record = Record {
                sig: ammo_sig,
                form_key: fk,
                eid: Some(edid),
                flags: RecordFlags::empty(),
                fields: smallvec::smallvec![FieldEntry {
                    sig: edid_sig,
                    value: FieldValue::String(edid),
                }],
                warnings: smallvec::SmallVec::new(),
            };
            session
                .add_record(record, schema.as_ref(), mapper.interner)
                .map_err(|err| FixupError::HandleError(err.to_string()))?;

            Ok(FixupReport {
                records_added: 1,
                ..FixupReport::empty()
            })
        }
    }

    #[test]
    fn run_all_in_session_refreshes_between_iterations_and_flushes_on_error() {
        let target_handle = create_test_plugin_handle();
        let (mapper_interner, mut mapper_state, config) = make_mapper_and_config();
        let mut mapper = FormKeyMapper::from_state(&mut mapper_state, &mapper_interner);
        let mut session = open_session(target_handle, None).expect("open session");

        let mut registry = FixupRegistry::new();
        registry.register(Box::new(AddRecordUntilVisibleFixup));

        let reports = registry
            .run_all_in_session(&mut session, &mut mapper, &config)
            .expect("run_all should converge");

        assert_eq!(reports.len(), 2);
        assert_eq!(reports[0].0, "add_record_until_visible");
        assert_eq!(reports[0].1.records_added, 1);
        assert_eq!(reports[0].1.iteration, 1);
        assert!(reports[1].1.is_no_op());
        assert_eq!(reports[1].1.iteration, 2);

        let ammo_sig = SigCode::from_str("AMMO").expect("valid AMMO sig");
        let ammo_records = session
            .form_keys_of_sig(ammo_sig, &mapper_interner)
            .expect("fresh session should see added record");
        assert_eq!(ammo_records.len(), 1);

        drop(session);

        {
            let target_handle = create_test_plugin_handle();
            let (mapper_interner, mut mapper_state, config) = make_mapper_and_config();
            let mut mapper = FormKeyMapper::from_state(&mut mapper_state, &mapper_interner);
            let mut session = open_session(target_handle, None).expect("open session");

            let mut registry = FixupRegistry::new();
            registry.register(Box::new(ErrorAfterStructuralWriteFixup));

            let result = registry.run_all_in_session(&mut session, &mut mapper, &config);
            assert!(
                matches!(result, Err(FixupError::HandleError(message)) if message == "expected test error")
            );

            let ammo_sig = SigCode::from_str("AMMO").expect("valid AMMO sig");
            let ammo_records = session
                .form_keys_of_sig(ammo_sig, &mapper_interner)
                .expect("session should remain usable after helper error");
            assert_eq!(ammo_records.len(), 1);
        }
    }

    struct ErrorAfterStructuralWriteFixup;

    impl Fixup for ErrorAfterStructuralWriteFixup {
        fn name(&self) -> &'static str {
            "error_after_structural_write"
        }

        fn uses_session(&self) -> bool {
            true
        }

        fn applies_to_session(&self, _session: &PluginSession, _config: &FixupConfig) -> bool {
            true
        }

        fn run_with_session(
            &self,
            session: &mut PluginSession,
            mapper: &mut FormKeyMapper,
            _config: &FixupConfig,
        ) -> Result<FixupReport, FixupError> {
            let ammo_sig = SigCode::from_str("AMMO").expect("valid AMMO sig");
            let schema = session
                .schema()
                .map_err(|err| FixupError::HandleError(err.to_string()))?;
            let edid_sig = SubrecordSig::from_str("EDID").expect("valid EDID sig");
            let edid = mapper.interner.intern("ErrorPathAmmo");
            let fk = FormKey::parse("000801@FixupRegistryTest.esp", mapper.interner)
                .expect("valid form key");
            let record = Record {
                sig: ammo_sig,
                form_key: fk,
                eid: Some(edid),
                flags: RecordFlags::empty(),
                fields: smallvec::smallvec![FieldEntry {
                    sig: edid_sig,
                    value: FieldValue::String(edid),
                }],
                warnings: smallvec::SmallVec::new(),
            };
            session
                .add_record(record, schema.as_ref(), mapper.interner)
                .map_err(|err| FixupError::HandleError(err.to_string()))?;
            Err(FixupError::HandleError("expected test error".to_string()))
        }
    }
}

pub(crate) fn encode_target_form_id(
    target: conv_legacy_model::ids::FormKey,
    interner: &conv_legacy_model::sym::StringInterner,
    target_masters: &[String],
) -> Option<u32> {
    if target.local == 0 {
        return Some(0);
    }
    let plugin_name = interner.resolve(target.plugin)?;
    let load_index = target_masters
        .iter()
        .position(|master| master.eq_ignore_ascii_case(plugin_name))
        .unwrap_or(target_masters.len());
    if load_index > u8::MAX as usize || target.local > 0x00FF_FFFF {
        return None;
    }
    Some(((load_index as u32) << 24) | target.local)
}

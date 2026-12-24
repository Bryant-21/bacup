//! Creature catalog keys and provenance, on decoded raw records ([`Cand`]).

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::{Path, PathBuf};

use conv_translate::driver::Cand;
use conv_translate::site::{FormKey, SiteKind};
use conv_translate::world::World;
use serde::{Deserialize, Serialize};

use crate::translate::fields::{view, Entry, V};
use crate::translate::Family;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LegacyCreatureGame {
    Fnv,
    Fo3,
    Oblivion,
}

impl LegacyCreatureGame {
    /// The run's game (`world.config.source_game`); `None` for a non-legacy source.
    pub fn of(world: &World) -> Option<Self> {
        Family::of(world).map(|family| match family {
            Family::Fnv => LegacyCreatureGame::Fnv,
            Family::Fo3 => LegacyCreatureGame::Fo3,
            Family::Oblivion => LegacyCreatureGame::Oblivion,
        })
    }

    pub fn as_str(self) -> &'static str {
        match self {
            LegacyCreatureGame::Fnv => "fnv",
            LegacyCreatureGame::Fo3 => "fo3",
            LegacyCreatureGame::Oblivion => "oblivion",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreatureProvenance {
    pub game: LegacyCreatureGame,
    pub source_plugin: String,
    pub precedence: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct RigFamilyKey {
    pub game: LegacyCreatureGame,
    pub skeleton_path: String,
}

#[derive(Clone)]
pub struct LegacyRecordSource<'a> {
    pub record: &'a Cand,
    pub provenance: CreatureProvenance,
}

/// A FormKey by plugin name (displayed `XXXXXX@Plugin`), ordered by local id then plugin.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct StableFormKey {
    pub local: u32,
    pub plugin: String,
}

impl StableFormKey {
    pub fn of(world: &World, key: FormKey) -> Self {
        StableFormKey { local: key.local, plugin: world.names.name(key.plugin).to_string() }
    }

    pub fn key(&self, world: &World) -> Option<FormKey> {
        Some(FormKey { plugin: world.names.get(&self.plugin)?, local: self.local })
    }
}

impl fmt::Display for StableFormKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:06X}@{}", self.local, self.plugin)
    }
}

// The corpus plan: every CREA winner's visual disposition, rig families with their KF scan, body variants and attack
// sets. Keys carry lowercased plugins.

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct BodyVariantKey {
    pub rig: RigFamilyKey,
    pub body_paths: Vec<String>,
    pub nift: Vec<u8>,
    pub nifz_supported: bool,
    pub nift_supported: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AssetReadiness {
    Ready,
    AssetRootNotConfigured,
    MissingSkeleton(String),
    ScanFailed(Vec<String>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BodyReadiness {
    Ready,
    AssetRootNotConfigured,
    MissingBodyDeclaration,
    MissingAssets(Vec<String>),
    UnsupportedNifzEncoding,
    UnsupportedNiftEncoding,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CreatureFamilyKind {
    Organic,
    RobotOrTurret,
    HumanoidWeaponOverlay,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AttackProfile {
    Melee,
    Ranged,
    Mixed,
    Undetermined,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GraphReadiness {
    NeedsMeleeGraph,
    NeedsRangedGraph,
    NeedsWeaponOverlayGraph,
    NeedsClipClassification,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RigFamily {
    pub key: RigFamilyKey,
    pub members: Vec<StableFormKey>,
    pub direct_kf_paths: Vec<String>,
    pub recursive_kf_paths: Vec<String>,
    pub asset_dependencies: Vec<String>,
    pub readiness: AssetReadiness,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BodyVariant {
    pub key: BodyVariantKey,
    pub members: Vec<StableFormKey>,
    pub asset_dependencies: Vec<String>,
    pub readiness: BodyReadiness,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttackSet {
    pub rig: RigFamilyKey,
    pub family_kind: CreatureFamilyKind,
    pub profile: AttackProfile,
    pub animation_paths: Vec<String>,
    pub melee_candidates: Vec<String>,
    pub ranged_candidates: Vec<String>,
    pub looping_candidates: Vec<String>,
    pub graph_readiness: GraphReadiness,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum ProxyBlocker {
    MissingTarget(StableFormKey),
    UnsupportedTarget { target: StableFormKey, signature: String },
    EmptyLeveledList(StableFormKey),
    UndecodableLeveledEntry(StableFormKey),
    TerminalSpecial(StableFormKey),
    TemplateCycle(Vec<StableFormKey>),
    MalformedTemplate(StableFormKey),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProxyReadiness {
    Ready,
    Blocked(Vec<ProxyBlocker>),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum SpecialCreatureReason {
    NoVisualTemplate,
    StaticOrMarkerModel(String),
    MalformedModel,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CreatureDisposition {
    VisualOwner { rig: RigFamilyKey, body: BodyVariantKey },
    Proxy { terminal_visual_owners: Vec<StableFormKey>, readiness: ProxyReadiness },
    Special { reason: SpecialCreatureReason },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordVariant {
    pub source: StableFormKey,
    pub editor_id: Option<String>,
    pub provenance: CreatureProvenance,
    pub record_dependencies: Vec<StableFormKey>,
    pub disposition: CreatureDisposition,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CorpusAccounting {
    pub input_records: usize,
    pub winning_records: usize,
    pub winning_creatures: usize,
    pub dispositions: usize,
    pub fnv_creatures: usize,
    pub fo3_creatures: usize,
    pub oblivion_creatures: usize,
    pub visual_owners: usize,
    pub proxies: usize,
    pub blocked_proxies: usize,
    pub specials: usize,
    pub rig_families: usize,
    pub body_variants: usize,
    pub attack_sets: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreatureCorpusPlan {
    pub records: Vec<RecordVariant>,
    pub rig_families: Vec<RigFamily>,
    pub body_variants: Vec<BodyVariant>,
    pub attack_sets: Vec<AttackSet>,
    pub accounting: CorpusAccounting,
}

impl CreatureCorpusPlan {
    pub fn record(&self, source: &StableFormKey) -> Option<&RecordVariant> {
        self.records.iter().find(|record| &record.source == source)
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct CreatureCatalogOptions<'a> {
    pub mesh_root: Option<&'a Path>,
    pub mod_data_roots: &'a [PathBuf],
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum CreatureCatalogError {
    #[error("record FormKey uses an unresolved plugin symbol")]
    UnresolvedPlugin,
    #[error("record {record} uses an unresolved EditorID symbol")]
    UnresolvedEditorId { record: StableFormKey },
    #[error("winning-record collision for {record} at precedence {precedence}: {first_plugin} and {second_plugin}")]
    WinnerCollision { record: StableFormKey, precedence: u32, first_plugin: String, second_plugin: String },
    #[error("creature corpus accounting drifted: {detail}")]
    AccountingDrift { detail: String },
}

pub fn build_creature_corpus_plan(world: &World, records: &[LegacyRecordSource<'_>], options: CreatureCatalogOptions<'_>) -> Result<CreatureCorpusPlan, CreatureCatalogError> {
    let winners = select_winners(world, records)?;
    let creature_keys = winners.iter().filter(|(_, w)| &w.record.source_sig == b"CREA").map(|(key, _)| key.clone()).collect::<Vec<_>>();
    let seeds = winners.iter().map(|(key, w)| (key.clone(), record_seed(world, &w.entries, key))).collect::<BTreeMap<_, _>>();

    let mut proxy_memo = BTreeMap::new();
    let mut record_variants = Vec::with_capacity(creature_keys.len());
    let mut rig_members = BTreeMap::<RigFamilyKey, BTreeSet<StableFormKey>>::new();
    let mut body_members = BTreeMap::<BodyVariantKey, BTreeSet<StableFormKey>>::new();
    for key in creature_keys {
        let winner = &winners[&key];
        let seed = &seeds[&key];
        let disposition = match &seed.model {
            PathEvidence::Resolved(model) if is_skeleton_path(model) => {
                let game = winner.provenance.game;
                let rig = RigFamilyKey { game, skeleton_path: model.clone() };
                // Oblivion loads NIFZ parts from the skeleton's folder and draws the skeleton NIF's own geometry: a will-o'-wisp (no NIFZ)
                // is all glow strips and particles there, and a record whose parts are all absent from that folder is the bare skeleton.
                let parts_absent = |root: &Path| {
                    let roots = source_mesh_roots(root, options.mod_data_roots, game);
                    seed.body_paths.iter().all(|path| !source_vfs::is_file(&find_mesh(&roots, path)))
                };
                // FNV/FO3 draw the skeleton's own geometry the same way when a record names no NIFZ.
                let skeleton_only = seed.body_paths.is_empty()
                    || (game == LegacyCreatureGame::Oblivion && options.mesh_root.is_some_and(parts_absent));
                let body_paths = if skeleton_only { vec![model.clone()] } else { seed.body_paths.clone() };
                let body = BodyVariantKey { rig: rig.clone(), body_paths, nift: seed.nift.clone(), nifz_supported: seed.nifz_supported, nift_supported: seed.nift_supported };
                rig_members.entry(rig.clone()).or_default().insert(key.clone());
                body_members.entry(body.clone()).or_default().insert(key.clone());
                CreatureDisposition::VisualOwner { rig, body }
            }
            PathEvidence::Resolved(model) => CreatureDisposition::Special { reason: SpecialCreatureReason::StaticOrMarkerModel(model.clone()) },
            PathEvidence::Invalid => CreatureDisposition::Special { reason: SpecialCreatureReason::MalformedModel },
            PathEvidence::Absent if seed.template.is_some() || seed.template_malformed => {
                let resolution = resolve_proxy(world, &key, &winners, &seeds, &mut proxy_memo, &mut Vec::new());
                CreatureDisposition::Proxy {
                    terminal_visual_owners: resolution.owners.into_iter().collect(),
                    readiness: if resolution.blockers.is_empty() { ProxyReadiness::Ready } else { ProxyReadiness::Blocked(resolution.blockers.into_iter().collect()) },
                }
            }
            PathEvidence::Absent => CreatureDisposition::Special { reason: SpecialCreatureReason::NoVisualTemplate },
        };
        let editor_id = winner.entries.iter().find(|e| e.is(b"EDID")).and_then(Entry::text);
        record_variants.push(RecordVariant { source: key, editor_id, provenance: winner.provenance.clone(), record_dependencies: seed.dependencies.clone(), disposition });
    }

    let mut rig_families = Vec::with_capacity(rig_members.len());
    let mut attack_sets = Vec::with_capacity(rig_members.len());
    for (key, members) in rig_members {
        let mesh_roots = options.mesh_root.map(|root| source_mesh_roots(root, options.mod_data_roots, key.game));
        let scan = scan_rig_assets(&key.skeleton_path, mesh_roots.as_deref());
        attack_sets.push(build_attack_set(&key, &scan.recursive_kfs));
        let mut dependencies = vec![key.skeleton_path.clone()];
        dependencies.extend(scan.recursive_kfs.iter().cloned());
        dependencies.sort();
        dependencies.dedup();
        rig_families.push(RigFamily { key, members: members.into_iter().collect(), direct_kf_paths: scan.direct_kfs, recursive_kf_paths: scan.recursive_kfs, asset_dependencies: dependencies, readiness: scan.readiness });
    }
    let mut body_variants = body_members
        .into_iter()
        .map(|(key, members)| {
            let mesh_roots = options.mesh_root.map(|root| source_mesh_roots(root, options.mod_data_roots, key.rig.game));
            let (readiness, asset_dependencies) = body_readiness(&key, mesh_roots.as_deref());
            BodyVariant { key, members: members.into_iter().collect(), asset_dependencies, readiness }
        })
        .collect::<Vec<_>>();
    record_variants.sort_by(|l, r| l.source.cmp(&r.source));
    rig_families.sort_by(|l, r| l.key.cmp(&r.key));
    attack_sets.sort_by(|l, r| l.rig.cmp(&r.rig));
    body_variants.sort_by(|l, r| l.key.cmp(&r.key));
    let accounting = account(records.len(), winners.len(), &record_variants, rig_families.len(), body_variants.len(), attack_sets.len());
    validate_accounting(&accounting)?;
    Ok(CreatureCorpusPlan { records: record_variants, rig_families, body_variants, attack_sets, accounting })
}

/// `<root>/<game>/Meshes` when the root holds the game's namespace, else `<root>/Meshes` (a single-game run whose primary
/// root is that game's extracted dir). An FNV+FO3 record set must have both namespaces.
pub fn game_mesh_root(root: &Path, game: LegacyCreatureGame) -> PathBuf {
    meshes_dir(&game_data_root(root, game))
}

fn meshes_dir(data_root: &Path) -> PathBuf {
    ["Meshes", "meshes"].iter().map(|meshes| data_root.join(meshes)).find(|candidate| source_vfs::is_dir(&candidate)).unwrap_or_else(|| data_root.to_path_buf())
}

/// The mesh trees one game's source assets resolve against, in lookup order: a user mod's own Data folders (its
/// loose files, then its unpacked archives), then the base root's tree for the game ([`game_mesh_root`]).
pub fn source_mesh_roots(base_root: &Path, mod_data_roots: &[PathBuf], game: LegacyCreatureGame) -> Vec<PathBuf> {
    mod_data_roots.iter().map(|root| meshes_dir(root)).chain([game_mesh_root(base_root, game)]).collect()
}

#[derive(Debug, Clone, Copy)]
pub struct MeshRoots<'a> {
    pub base: &'a Path,
    pub mods: &'a [PathBuf],
}

impl MeshRoots<'_> {
    pub fn game(&self, game: LegacyCreatureGame) -> Vec<PathBuf> {
        source_mesh_roots(self.base, self.mods, game)
    }
}

pub fn find_mesh(roots: &[PathBuf], relative: &str) -> PathBuf {
    let mut paths = roots.iter().map(|root| join_asset_path(root, relative));
    let last = paths.next_back().unwrap_or_else(|| PathBuf::from(relative));
    paths.find(|path| source_vfs::is_file(&path)).unwrap_or(last)
}

pub fn game_data_root(root: &Path, game: LegacyCreatureGame) -> PathBuf {
    // Oblivion's mesh tree contains an "oblivion" asset folder, not another game namespace.
    if root.file_name().and_then(|name| name.to_str()).is_some_and(|name| name.eq_ignore_ascii_case("meshes")) {
        return root.to_path_buf();
    }
    let aliases: &[&str] = match game {
        LegacyCreatureGame::Fnv => &["fnv", "falloutnv"],
        LegacyCreatureGame::Fo3 => &["fo3", "fallout3"],
        LegacyCreatureGame::Oblivion => &["oblivion"],
    };
    aliases.iter().map(|a| root.join(a)).find(|c| source_vfs::is_dir(&c)).unwrap_or_else(|| root.to_path_buf())
}

struct Winner<'a> {
    record: &'a Cand,
    entries: Vec<Entry>,
    provenance: CreatureProvenance,
}

fn catalog_key(world: &World, key: FormKey) -> StableFormKey {
    StableFormKey { local: key.local, plugin: world.names.name(key.plugin).to_ascii_lowercase() }
}

fn select_winners<'r>(world: &World, records: &[LegacyRecordSource<'r>]) -> Result<BTreeMap<StableFormKey, Winner<'r>>, CreatureCatalogError> {
    let mut winners = BTreeMap::<StableFormKey, Winner<'r>>::new();
    for source in records {
        let key = catalog_key(world, source.record.source);
        if let Some(existing) = winners.get(&key) {
            match source.provenance.precedence.cmp(&existing.provenance.precedence) {
                std::cmp::Ordering::Less => continue,
                std::cmp::Ordering::Equal => {
                    return Err(CreatureCatalogError::WinnerCollision {
                        record: key,
                        precedence: source.provenance.precedence,
                        first_plugin: existing.provenance.source_plugin.clone(),
                        second_plugin: source.provenance.source_plugin.clone(),
                    });
                }
                std::cmp::Ordering::Greater => {}
            }
        }
        winners.insert(key, Winner { record: source.record, entries: view(source.record), provenance: source.provenance.clone() });
    }
    Ok(winners)
}

#[derive(Clone)]
enum PathEvidence {
    Absent,
    Resolved(String),
    Invalid,
}

#[derive(Clone)]
struct RecordSeed {
    model: PathEvidence,
    body_paths: Vec<String>,
    nift: Vec<u8>,
    nifz_supported: bool,
    nift_supported: bool,
    template: Option<StableFormKey>,
    template_malformed: bool,
    dependencies: Vec<StableFormKey>,
}

fn record_seed(world: &World, entries: &[Entry], key: &StableFormKey) -> RecordSeed {
    let of = |sig: &'static [u8; 4]| entries.iter().filter(move |e| e.is(sig));
    let model_values = of(b"MODL").flat_map(strings_of).filter_map(|v| normalize_asset_path(&v)).collect::<Vec<_>>();
    let model = match model_values.as_slice() {
        [] if of(b"MODL").next().is_some() => PathEvidence::Invalid,
        [] => PathEvidence::Absent,
        [only] => PathEvidence::Resolved(only.clone()),
        _ => PathEvidence::Invalid,
    };
    let model_parent = match &model {
        PathEvidence::Resolved(path) => path.rsplit_once('/').map(|(parent, _)| parent),
        _ => None,
    };
    let nifz_supported = of(b"NIFZ").all(supports_strings);
    let mut body_paths = of(b"NIFZ").flat_map(strings_of).filter_map(|body| resolve_body_path(&body, model_parent)).collect::<Vec<_>>();
    let mut seen = BTreeSet::new();
    body_paths.retain(|path| seen.insert(path.clone()));
    let nift_field = of(b"NIFT").next();
    let nift = nift_field.and_then(bytes_of).unwrap_or_default();
    let nift_supported = nift_field.is_none_or(|e| bytes_of(e).is_some());
    let template_values = of(b"TPLT").flat_map(form_keys_of).map(|k| catalog_key(world, k)).collect::<Vec<_>>();
    let template = (template_values.len() == 1).then(|| template_values[0].clone());
    let template_malformed = of(b"TPLT").next().is_some() && template.is_none();
    let mut dependencies = entries.iter().flat_map(form_keys_of).map(|k| catalog_key(world, k)).filter(|d| d != key).collect::<Vec<_>>();
    dependencies.sort();
    dependencies.dedup();
    RecordSeed { model, body_paths, nift, nifz_supported, nift_supported, template, template_malformed, dependencies }
}

#[derive(Clone, Default)]
struct ProxyResolution {
    owners: BTreeSet<StableFormKey>,
    blockers: BTreeSet<ProxyBlocker>,
}

fn blocked(blocker: ProxyBlocker) -> ProxyResolution {
    ProxyResolution { blockers: BTreeSet::from([blocker]), ..ProxyResolution::default() }
}

fn resolve_proxy(
    world: &World,
    key: &StableFormKey,
    winners: &BTreeMap<StableFormKey, Winner<'_>>,
    seeds: &BTreeMap<StableFormKey, RecordSeed>,
    memo: &mut BTreeMap<StableFormKey, ProxyResolution>,
    stack: &mut Vec<StableFormKey>,
) -> ProxyResolution {
    if let Some(cached) = memo.get(key) {
        return cached.clone();
    }
    if let Some(start) = stack.iter().position(|c| c == key) {
        let mut cycle = stack[start..].to_vec();
        cycle.push(key.clone());
        return blocked(ProxyBlocker::TemplateCycle(cycle));
    }
    let Some(winner) = winners.get(key) else {
        return blocked(ProxyBlocker::MissingTarget(key.clone()));
    };
    stack.push(key.clone());
    let resolution = match &winner.record.source_sig {
        b"CREA" => {
            let seed = &seeds[key];
            match &seed.model {
                PathEvidence::Resolved(model) if is_skeleton_path(model) => ProxyResolution { owners: BTreeSet::from([key.clone()]), ..ProxyResolution::default() },
                PathEvidence::Resolved(_) | PathEvidence::Invalid => blocked(ProxyBlocker::TerminalSpecial(key.clone())),
                PathEvidence::Absent if seed.template_malformed => blocked(ProxyBlocker::MalformedTemplate(key.clone())),
                PathEvidence::Absent => match &seed.template {
                    Some(target) => resolve_proxy(world, target, winners, seeds, memo, stack),
                    None => blocked(ProxyBlocker::TerminalSpecial(key.clone())),
                },
            }
        }
        b"LVLC" => resolve_leveled_proxy(world, key, &winner.entries, winners, seeds, memo, stack),
        signature => blocked(ProxyBlocker::UnsupportedTarget { target: key.clone(), signature: String::from_utf8_lossy(signature).into_owned() }),
    };
    stack.pop();
    if !resolution.blockers.iter().any(|b| matches!(b, ProxyBlocker::TemplateCycle(cycle) if cycle.contains(key))) {
        memo.insert(key.clone(), resolution.clone());
    }
    resolution
}

fn resolve_leveled_proxy(
    world: &World,
    key: &StableFormKey,
    entries: &[Entry],
    winners: &BTreeMap<StableFormKey, Winner<'_>>,
    seeds: &BTreeMap<StableFormKey, RecordSeed>,
    memo: &mut BTreeMap<StableFormKey, ProxyResolution>,
    stack: &mut Vec<StableFormKey>,
) -> ProxyResolution {
    let rows = entries.iter().filter(|e| e.is(b"LVLO") || e.is(b"LVLE")).collect::<Vec<_>>();
    if rows.is_empty() {
        return blocked(ProxyBlocker::EmptyLeveledList(key.clone()));
    }
    let mut resolution = ProxyResolution::default();
    for row in rows {
        // The planner's LVLO rows are decoded structs whose only FormKey is the entry's reference.
        let targets = if row.raw().is_some() { Vec::new() } else { form_keys_of(row) };
        if targets.is_empty() {
            resolution.blockers.insert(ProxyBlocker::UndecodableLeveledEntry(key.clone()));
            continue;
        }
        for target in targets {
            let target = catalog_key(world, target);
            // A user mod's entry on a master record the run does not carry is the converted base's own record
            // (templates::LegacyTemplatePlan::Base), not a visual owner this run proves.
            if !target.plugin.eq_ignore_ascii_case(&key.plugin) && !winners.contains_key(&target) {
                continue;
            }
            let nested = resolve_proxy(world, &target, winners, seeds, memo, stack);
            resolution.owners.extend(nested.owners);
            resolution.blockers.extend(nested.blockers);
        }
    }
    resolution
}

struct RigAssetScan {
    direct_kfs: Vec<String>,
    recursive_kfs: Vec<String>,
    readiness: AssetReadiness,
}

/// The family's KFs are the union of every tree's copy of the skeleton's folder (a mod adds clips beside a base rig).
fn scan_rig_assets(skeleton_path: &str, mesh_roots: Option<&[PathBuf]>) -> RigAssetScan {
    let empty = |readiness| RigAssetScan { direct_kfs: Vec::new(), recursive_kfs: Vec::new(), readiness };
    let Some(mesh_roots) = mesh_roots else {
        return empty(AssetReadiness::AssetRootNotConfigured);
    };
    if !source_vfs::is_file(&find_mesh(mesh_roots, skeleton_path)) {
        return empty(AssetReadiness::MissingSkeleton(skeleton_path.to_owned()));
    }
    let (mut direct, mut recursive, mut errors) = (Vec::new(), Vec::new(), Vec::new());
    for mesh_root in mesh_roots {
        let skeleton = join_asset_path(mesh_root, skeleton_path);
        let directory = skeleton.parent().unwrap_or(mesh_root);
        if source_vfs::is_dir(&directory) {
            collect_kfs(directory, mesh_root, directory, &mut direct, &mut recursive, &mut errors);
        }
    }
    direct.sort();
    direct.dedup();
    recursive.sort();
    recursive.dedup();
    let readiness = if errors.is_empty() {
        AssetReadiness::Ready
    } else {
        errors.sort();
        errors.dedup();
        AssetReadiness::ScanFailed(errors)
    };
    RigAssetScan { direct_kfs: direct, recursive_kfs: recursive, readiness }
}

fn collect_kfs(directory: &Path, mesh_root: &Path, family_root: &Path, direct: &mut Vec<String>, recursive: &mut Vec<String>, errors: &mut Vec<String>) {
    let mut paths = match source_vfs::read_dir(directory) {
        Ok(paths) => paths,
        Err(error) => {
            errors.push(format!("{}: {error}", directory.display()));
            return;
        }
    };
    paths.sort();
    for path in paths {
        if source_vfs::is_dir(&path) {
            collect_kfs(&path, mesh_root, family_root, direct, recursive, errors);
            continue;
        }
        if !path.extension().and_then(|x| x.to_str()).is_some_and(|x| x.eq_ignore_ascii_case("kf")) {
            continue;
        }
        if let Some(relative) = path.strip_prefix(mesh_root).ok().and_then(|p| normalize_asset_path(&p.to_string_lossy())) {
            if path.parent() == Some(family_root) {
                direct.push(relative.clone());
            }
            recursive.push(relative);
        }
    }
}

fn body_readiness(key: &BodyVariantKey, mesh_roots: Option<&[PathBuf]>) -> (BodyReadiness, Vec<String>) {
    let dependencies = key.body_paths.clone();
    if !key.nifz_supported {
        return (BodyReadiness::UnsupportedNifzEncoding, dependencies);
    }
    if !key.nift_supported {
        return (BodyReadiness::UnsupportedNiftEncoding, dependencies);
    }
    if key.body_paths.is_empty() {
        return (BodyReadiness::MissingBodyDeclaration, dependencies);
    }
    let Some(mesh_roots) = mesh_roots else {
        return (BodyReadiness::AssetRootNotConfigured, dependencies);
    };
    let missing = key.body_paths.iter().filter(|p| !source_vfs::is_file(&find_mesh(mesh_roots, p))).cloned().collect::<Vec<_>>();
    if missing.len() < key.body_paths.len() { (BodyReadiness::Ready, dependencies) } else { (BodyReadiness::MissingAssets(missing), dependencies) }
}

fn build_attack_set(rig: &RigFamilyKey, animations: &[String]) -> AttackSet {
    let family_kind = family_kind(&rig.skeleton_path);
    let (mut melee, mut ranged, mut looping) = (Vec::new(), Vec::new(), Vec::new());
    for path in animations {
        let name = path.rsplit('/').next().unwrap_or(path).to_ascii_lowercase();
        let is_ranged = ["fire", "shoot", "spit", "throw", "attackauto", "attackloop"].iter().any(|t| name.contains(t));
        let is_attack = name.contains("attack") || is_ranged;
        if is_ranged {
            ranged.push(path.clone());
        } else if is_attack {
            melee.push(path.clone());
        }
        if is_attack && (name.contains("loop") || name.contains("auto")) {
            looping.push(path.clone());
        }
    }
    let profile = match (melee.is_empty(), ranged.is_empty()) {
        (false, true) => AttackProfile::Melee,
        (true, false) => AttackProfile::Ranged,
        (false, false) => AttackProfile::Mixed,
        (true, true) => AttackProfile::Undetermined,
    };
    let graph_readiness = match family_kind {
        CreatureFamilyKind::RobotOrTurret => GraphReadiness::NeedsRangedGraph,
        CreatureFamilyKind::HumanoidWeaponOverlay => GraphReadiness::NeedsWeaponOverlayGraph,
        CreatureFamilyKind::Organic if profile == AttackProfile::Melee => GraphReadiness::NeedsMeleeGraph,
        CreatureFamilyKind::Organic if matches!(profile, AttackProfile::Ranged | AttackProfile::Mixed) => GraphReadiness::NeedsRangedGraph,
        CreatureFamilyKind::Organic => GraphReadiness::NeedsClipClassification,
    };
    AttackSet { rig: rig.clone(), family_kind, profile, animation_paths: animations.to_vec(), melee_candidates: melee, ranged_candidates: ranged, looping_candidates: looping, graph_readiness }
}

fn family_kind(path: &str) -> CreatureFamilyKind {
    let lower = path.to_ascii_lowercase();
    if ["robot", "gutsy", "protectron", "securitron", "sentry", "eyebot", "brainbot", "braintank", "computer", "edeclone", "robo"].iter().any(|t| lower.contains(t)) {
        CreatureFamilyKind::RobotOrTurret
    } else if ["characters/_male", "smspinebreaker", "smbonecrusher", "alien"].iter().any(|t| lower.contains(t)) {
        CreatureFamilyKind::HumanoidWeaponOverlay
    } else {
        CreatureFamilyKind::Organic
    }
}

fn account(input_records: usize, winning_records: usize, records: &[RecordVariant], rig_families: usize, body_variants: usize, attack_sets: usize) -> CorpusAccounting {
    let mut a = CorpusAccounting { input_records, winning_records, winning_creatures: records.len(), dispositions: records.len(), rig_families, body_variants, attack_sets, ..CorpusAccounting::default() };
    for record in records {
        match record.provenance.game {
            LegacyCreatureGame::Fnv => a.fnv_creatures += 1,
            LegacyCreatureGame::Fo3 => a.fo3_creatures += 1,
            LegacyCreatureGame::Oblivion => a.oblivion_creatures += 1,
        }
        match &record.disposition {
            CreatureDisposition::VisualOwner { .. } => a.visual_owners += 1,
            CreatureDisposition::Proxy { readiness, .. } => {
                a.proxies += 1;
                if matches!(readiness, ProxyReadiness::Blocked(_)) {
                    a.blocked_proxies += 1;
                }
            }
            CreatureDisposition::Special { .. } => a.specials += 1,
        }
    }
    a
}

fn validate_accounting(a: &CorpusAccounting) -> Result<(), CreatureCatalogError> {
    let drift = |detail: String| Err(CreatureCatalogError::AccountingDrift { detail });
    if a.dispositions != a.winning_creatures {
        return drift(format!("{} dispositions for {} winning CREA", a.dispositions, a.winning_creatures));
    }
    if a.visual_owners + a.proxies + a.specials != a.winning_creatures {
        return drift("visual/proxy/special partition does not cover every winner".to_owned());
    }
    if a.fnv_creatures + a.fo3_creatures + a.oblivion_creatures != a.winning_creatures {
        return drift("FNV/FO3 provenance partition does not cover every winner".to_owned());
    }
    if a.rig_families != a.attack_sets {
        return drift("every rig family must have exactly one attack set".to_owned());
    }
    Ok(())
}

fn strings_of(e: &Entry) -> Vec<String> {
    match e.v() {
        V::Bytes(b) => b.split(|&x| x == 0).filter(|v| !v.is_empty()).filter_map(|v| std::str::from_utf8(v).ok().map(str::to_owned)).collect(),
        _ => e.text().into_iter().collect(),
    }
}

fn supports_strings(e: &Entry) -> bool {
    matches!(e.v(), V::Bytes(_)) || is_text(e)
}

fn is_text(e: &Entry) -> bool {
    super::classify::is_string(e)
}

fn bytes_of(e: &Entry) -> Option<Vec<u8>> {
    match e.v() {
        V::None => Some(Vec::new()),
        V::Bytes(b) => Some(b.to_vec()),
        V::Uint(v) => u32::try_from(v).ok().map(|v| v.to_le_bytes().to_vec()),
        V::Int(v) => u32::try_from(v).ok().map(|v| v.to_le_bytes().to_vec()),
        _ => None,
    }
}

fn form_keys_of(e: &Entry) -> Vec<FormKey> {
    if e.raw().is_some() {
        return Vec::new();
    }
    e.sites.iter().filter_map(|(_, s)| match s {
        SiteKind::FormRef(k) => Some(*k),
        _ => None,
    }).collect()
}

fn normalize_asset_path(path: &str) -> Option<String> {
    let normalized = path.trim().replace('\\', "/");
    let parts = normalized.split('/').filter(|p| !p.is_empty() && !p.eq_ignore_ascii_case("meshes")).map(str::to_ascii_lowercase).collect::<Vec<_>>();
    if parts.is_empty() || parts.iter().any(|p| matches!(p.as_str(), "." | "..")) || parts[0].ends_with(':') {
        return None;
    }
    Some(parts.join("/"))
}

fn resolve_body_path(body: &str, model_parent: Option<&str>) -> Option<String> {
    let body = normalize_asset_path(body)?;
    if body.contains('/') {
        Some(body)
    } else {
        Some(model_parent.map_or(body.clone(), |parent| format!("{parent}/{body}")))
    }
}

pub(crate) fn is_skeleton_path(path: &str) -> bool {
    path.rsplit('/').next().is_some_and(|name| name.starts_with("skeleton") && name.ends_with(".nif"))
}

fn join_asset_path(mesh_root: &Path, relative: &str) -> PathBuf {
    relative.split('/').fold(mesh_root.to_path_buf(), |path, part| path.join(part))
}

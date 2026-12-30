use conv_core::error::ConversionError;
use super::*;
use crate::hkx_post::normalize_weapon_behavior_contracts::{BehaviorContract, GraphNames, appended_names, merge_contract, read_contract};
use havok_native::convert::fo76::{Fo76MigrationOptions, Fo76RigBones};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;
use std::time::Instant;

#[cfg(test)]
thread_local! {
    static SERIALIZED_CONVERSION: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Converted clips keep FO76's AimSource track; `ship_restored_rig` ships the bone it binds to.
fn fo76_options() -> Fo76MigrationOptions {
    Fo76MigrationOptions {
        keep_aim_source: true,
        ..Default::default()
    }
}

fn convert_bytes(
    bytes: &[u8],
    path: &Path,
    options: Fo76MigrationOptions,
) -> Result<HkxFile, ConversionError> {
    #[cfg(test)]
    if SERIALIZED_CONVERSION.get() {
        let report =
            havok_native::api::havok_convert_bytes_report_with_fo76_options(bytes, VERSION, options)
                .map_err(|e| ConversionError::context(format!("{}: {e}", path.display()), e))?;
        return HkxFile::read(&report.bytes).map_err(ConversionError::external);
    }
    havok_native::api::havok_convert_for_editing_with_fo76_options(bytes, VERSION, options)
        .map_err(|e| ConversionError::context(format!("{}: {e}", path.display()), e))
}

/// The pass's timed steps. `lookup` reads rigs and graph dependencies, `merge` joins event and variable tables, and `queue`
/// is the route thread handing a graph to a writer.
const STEPS: [&str; 9] =
    ["read", "decode", "lookup", "repair", "merge", "queue", "serialize", "mkdir", "write"];
type StepSeconds = crate::phase::WorkerSeconds<9>;

const CLIP_ROOT: &str = "actors/B21_FO76/Source";

/// The projects of the player and human NPCs. Other mods replace their main graphs, so the output leaves those files alone and
/// lists the names converted graphs need, which Fusion Framework adds to whichever copy the game loads.
const HUMAN_PROJECTS: [&str; 4] =
    ["actors/character", "actors/character/_1stperson", "actors/powerarmor", "actors/powerarmor/_1stperson"];

/// One clip to convert, planned in route order and converted on the pool; clips need nothing from each other.
struct Clip {
    origin: String,
    destination: String,
    work: ClipWork,
    strip_shredder_swings: bool,
}

enum ClipWork {
    /// FO76 to FO4, onto the rig pair of the clip's actor folder.
    Convert(Option<Arc<Fo76RigBones>>),
    /// Projects that keep their FO76 rig ship the clip as authored.
    Parse,
    /// Bow clips authored on the human rig, moved onto the power armor rig.
    Retarget(Arc<super::bow_power_armor::Retargeter>),
}

impl Clip {
    fn convert(&self, source: &Path, output: &Path, seconds: &StepSeconds) -> Result<(), ConversionError> {
        let path = source.join(&self.origin);
        let bytes = seconds.time("read", || source_bytes(&path))?;
        let mut animation = seconds.time("decode", || match &self.work {
            ClipWork::Convert(rig_bones) => {
                let options = Fo76MigrationOptions { rig_bones: rig_bones.clone(), ..fo76_options() };
                convert_bytes(&bytes, &path, options)
            }
            ClipWork::Parse => parse(&bytes, &path),
            ClipWork::Retarget(retarget) => {
                let mut animation = parse(&bytes, &path)?;
                retarget
                    .apply(&mut animation)
                    .map_err(|e| ConversionError::context(format!("{}: {e}", self.origin), e))?;
                Ok(animation)
            }
        })?;
        animation.set_contents_version(VERSION);
        if self.strip_shredder_swings {
            remove_shredder_swing_events(&mut animation, &self.origin);
        }
        let bytes = seconds.time("serialize", || animation.save());
        let path = output.join(&self.destination);
        seconds
            .time("write", || std::fs::write(&path, bytes))
            .map_err(|e| ConversionError::context(format!("{}: {e}", path.display()), e))
    }
}

/// Converts `clips` on the caller's pool, each to its own file. The failure reported is the first in plan order, so a damaged
/// input is recovered in the same order on every run.
fn convert_clips(
    clips: &[Clip],
    source: &Path,
    output: &Path,
    seconds: &StepSeconds,
) -> Result<(), ConversionError> {
    use rayon::prelude::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    let folders: BTreeSet<PathBuf> = clips
        .iter()
        .filter_map(|clip| output.join(&clip.destination).parent().map(Path::to_path_buf))
        .collect();
    for folder in &folders {
        seconds
            .time("mkdir", || std::fs::create_dir_all(folder))
            .map_err(ConversionError::external)?;
    }
    let first_failed = AtomicUsize::new(usize::MAX);
    let failures: Vec<ConversionError> = clips
        .par_iter()
        .enumerate()
        .filter_map(|(index, clip)| {
            if index > first_failed.load(Ordering::Relaxed) {
                return None;
            }
            let failure = clip.convert(source, output, seconds).err()?;
            first_failed.fetch_min(index, Ordering::Relaxed);
            Some(failure)
        })
        .collect();
    failures.into_iter().next().map_or(Ok(()), Err)
}

/// Actor folder a clip was authored in: everything before its `animations` folder.
pub fn clip_project_dir(clip: &str) -> Option<String> {
    let clip = clean(clip);
    clip.find("/animations/").map(|end| clip[..end].to_string())
}

/// FO76 clip folders that ship no rig of their own, and the actor whose rig they play on.
const RIGLESS_CLIP_FOLDERS: &[(&str, &str)] =
    &[("actors/supermutant_rustking", "actors/supermutant")];

/// Rig pair to convert a FO76 clip for: the rig of the actor folder it was authored in, and the rig it plays on after conversion
/// (FO4's rig with restored FO76 bones, or the converted FO76 rig when FO4 has no such actor).
pub fn clip_rig_bones(source: &Path, target: &Path, dir: &str) -> Option<Fo76RigBones> {
    let dir = RIGLESS_CLIP_FOLDERS
        .iter()
        .find(|(folder, _)| *folder == dir)
        .map_or(dir, |(_, actor)| actor);
    let source_bones = skeleton_bones(&project_rig(source, dir).ok()?);
    let target_bones = match shipped_rig(source, target, dir) {
        Ok((rig, _)) => skeleton_bones(&rig),
        Err(_) => source_bones.clone(),
    };
    (!source_bones.is_empty() && !target_bones.is_empty()).then_some(Fo76RigBones {
        source: source_bones,
        target: target_bones,
    })
}
fn write(
    root: &Path,
    relative: &str,
    file: &HkxFile,
    seconds: &StepSeconds,
) -> Result<(), ConversionError> {
    let path = root.join(relative.replace('\\', "/"));
    let bytes = seconds.time("serialize", || file.save());
    seconds
        .time("mkdir", || std::fs::create_dir_all(path.parent().unwrap()))
        .map_err(ConversionError::external)?;
    seconds
        .time("write", || std::fs::write(&path, bytes))
        .map_err(|e| ConversionError::context(format!("{}: {e}", path.display()), e))
}

/// Serializes and writes files off the route-building thread; a path always goes to the same worker, so writes of one file land in call order.
struct Writer {
    senders: Vec<std::sync::mpsc::SyncSender<(PathBuf, String, HkxFile)>>,
    workers: Vec<std::thread::JoinHandle<Result<(), ConversionError>>>,
}

impl Writer {
    fn new(seconds: &Arc<StepSeconds>) -> Self {
        let (senders, workers) = (0..rayon::current_num_threads().max(1))
            .map(|_| {
                let (sender, receiver) =
                    std::sync::mpsc::sync_channel::<(PathBuf, String, HkxFile)>(4);
                let seconds = Arc::clone(seconds);
                let worker = std::thread::spawn(move || {
                    let mut result = Ok(());
                    for (root, relative, file) in receiver {
                        if result.is_ok() {
                            result = write(&root, &relative, &file, &seconds);
                        }
                    }
                    result
                });
                (sender, worker)
            })
            .unzip();
        Self { senders, workers }
    }

    fn send(&self, root: &Path, relative: &str, file: HkxFile) -> Result<(), ConversionError> {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        root.join(relative.replace('\\', "/")).hash(&mut hasher);
        let worker = hasher.finish() as usize % self.senders.len();
        self.senders[worker]
            .send((root.to_owned(), relative.to_owned(), file))
            .map_err(|_| ConversionError::InvalidData("behavior writer stopped".to_owned()))
    }

    fn finish(&mut self) -> Result<(), ConversionError> {
        self.senders.clear();
        let mut result = Ok(());
        for worker in self.workers.drain(..) {
            let outcome = worker
                .join()
                .unwrap_or_else(|_| Err(ConversionError::InvalidData("behavior writer panicked".into())));
            result = result.and(outcome);
        }
        result
    }
}

impl Drop for Writer {
    // An early error return must not leave writers racing a recovery retry.
    fn drop(&mut self) {
        let _ = self.finish();
    }
}

#[derive(Default)]
pub struct BehaviorGenerationReport {
    pub assets_written: u32,
    /// Project folder below `Meshes` to the names its main graph needs.
    pub graph_names: BTreeMap<String, GraphNames>,
    /// Wall seconds of each stage, in run order.
    pub stages: Vec<(&'static str, f64)>,
    /// Seconds per step of [`STEPS`], summed over the threads that ran it.
    pub steps: Vec<(&'static str, f64)>,
    pub parsed_inputs: u32,
    pub shared_input_cache_hits: u32,
    pub bone_order_cache_hits: u32,
}

impl BehaviorGenerationReport {
    pub fn timing_summary(&self) -> String {
        let list = |rows: &[(&str, f64)]| {
            rows.iter()
                .map(|(name, seconds)| format!("{name}={seconds:.1}s"))
                .collect::<Vec<_>>()
                .join(" ")
        };
        format!("stages: {}; worker seconds: {}", list(&self.stages), list(&self.steps))
    }
}

struct ParsedInputs {
    reuse_shared_inputs: bool,
    route_converted: HashMap<String, HkxFile>,
    shared_converted: HashMap<String, HkxFile>,
    parsed: BTreeMap<PathBuf, HkxFile>,
    bone_orders: HashMap<String, Vec<Option<usize>>>,
    clip_rigs: HashMap<String, Option<Arc<Fo76RigBones>>>,
    clips: Vec<Clip>,
    seconds: Arc<StepSeconds>,
    parsed_inputs: u32,
    shared_input_cache_hits: u32,
    bone_order_cache_hits: u32,
    writer: Option<Writer>,
}

impl ParsedInputs {
    fn new(reuse_shared_inputs: bool) -> Self {
        let seconds = Arc::new(StepSeconds::new(STEPS));
        Self {
            reuse_shared_inputs,
            route_converted: HashMap::new(),
            shared_converted: HashMap::new(),
            parsed: BTreeMap::new(),
            bone_orders: HashMap::new(),
            clip_rigs: HashMap::new(),
            clips: Vec::new(),
            writer: Some(Writer::new(&seconds)),
            seconds,
            parsed_inputs: 0,
            shared_input_cache_hits: 0,
            bone_order_cache_hits: 0,
        }
    }

    /// Reads and parses one input; `options` converts it from FO76 as well.
    fn load(
        &mut self,
        path: &Path,
        options: Option<Fo76MigrationOptions>,
    ) -> Result<HkxFile, ConversionError> {
        let bytes = self.seconds.time("read", || source_bytes(path))?;
        let file = self.seconds.time("decode", || match options {
            Some(options) => convert_bytes(&bytes, path, options),
            None => parse(&bytes, path),
        })?;
        self.parsed_inputs += 1;
        Ok(file)
    }

    fn convert(&mut self, source: &Path, relative: &str) -> Result<HkxFile, ConversionError> {
        self.convert_with(source, relative, fo76_options())
    }

    fn convert_with(
        &mut self,
        source: &Path,
        relative: &str,
        options: Fo76MigrationOptions,
    ) -> Result<HkxFile, ConversionError> {
        if self.reuse_shared_inputs {
            if let Some(file) = self.shared_converted.get(relative) {
                self.shared_input_cache_hits += 1;
                return Ok(file.clone());
            }
        }
        let file = self.load(&source.join(relative), Some(options))?;
        if self.reuse_shared_inputs {
            self.shared_converted
                .insert(relative.to_owned(), file.clone());
        }
        Ok(file)
    }

    fn route_convert(&mut self, source: &Path, relative: &str) -> Result<HkxFile, ConversionError> {
        if self.reuse_shared_inputs {
            return self.convert(source, relative);
        }
        if let Some(file) = self.route_converted.get(relative) {
            return Ok(file.clone());
        }
        let file = self.load(&source.join(relative), Some(fo76_options()))?;
        self.route_converted
            .insert(relative.to_owned(), file.clone());
        Ok(file)
    }

    fn read(&mut self, path: &Path) -> Result<HkxFile, ConversionError> {
        if self.reuse_shared_inputs {
            if let Some(file) = self.parsed.get(path) {
                self.shared_input_cache_hits += 1;
                return Ok(file.clone());
            }
        }
        let file = self.load(path, None)?;
        if self.reuse_shared_inputs {
            self.parsed.insert(path.to_owned(), file.clone());
        }
        Ok(file)
    }

    fn clip_rig(&mut self, source: &Path, target: &Path, clip: &str) -> Option<Arc<Fo76RigBones>> {
        let dir = clip_project_dir(clip)?;
        let seconds = &self.seconds;
        self.clip_rigs
            .entry(dir)
            .or_insert_with_key(|dir| {
                seconds.time("lookup", || clip_rig_bones(source, target, dir).map(Arc::new))
            })
            .clone()
    }

    fn plan_conversion(&mut self, source: &Path, target: &Path, origin: &str, destination: String) -> Clip {
        Clip {
            origin: origin.to_owned(),
            destination,
            work: ClipWork::Convert(self.clip_rig(source, target, origin)),
            strip_shredder_swings: false,
        }
    }

    fn bone_order(
        &mut self,
        source: &Path,
        target: &Path,
        dir: &str,
    ) -> Result<Vec<Option<usize>>, ConversionError> {
        if self.reuse_shared_inputs {
            if let Some(order) = self.bone_orders.get(dir) {
                self.bone_order_cache_hits += 1;
                return Ok(order.clone());
            }
        }
        let order = self.seconds.time("lookup", || bone_order(source, target, dir))?;
        self.parsed_inputs += 2;
        if self.reuse_shared_inputs {
            self.bone_orders.insert(dir.to_owned(), order.clone());
        }
        Ok(order)
    }

    fn dependencies(&mut self, source: &Path, graph: &str) -> Result<Vec<String>, ConversionError> {
        let mut cache = BTreeMap::new();
        let result = self.seconds.time("lookup", || dependencies(source, graph, &mut cache));
        self.parsed_inputs += cache.len() as u32;
        result
    }

    fn write(&mut self, root: &Path, relative: &str, file: HkxFile) -> Result<(), ConversionError> {
        // Clips are written last; a file written to a planned clip's path still replaces it.
        if relative.starts_with(CLIP_ROOT) {
            self.clips.retain(|clip| clip.destination != relative);
        }
        match &self.writer {
            Some(writer) => self.seconds.time("queue", || writer.send(root, relative, file)),
            None => write(root, relative, &file, &self.seconds),
        }
    }

    fn finish_writes(&mut self) -> Result<(), ConversionError> {
        self.writer
            .take()
            .map_or(Ok(()), |mut writer| writer.finish())
    }
}
fn animation_path(project: &Project, source: &str) -> String {
    format!(
        "{CLIP_ROOT}/{}/{}",
        if project.vanilla {
            "fo4rig"
        } else {
            "source_rig"
        },
        clean(source)
    )
}

pub fn namespace_draw(file: &mut HkxFile, event: &str) -> bool {
    let Some(strings) = file
        .objects_mut()
        .iter_mut()
        .find(|o| o.class_name == "hkbBehaviorGraphStringData")
    else {
        return false;
    };
    let Some(member) = strings.members.iter_mut().find(|m| m.name == "eventNames") else {
        return false;
    };
    let HkxValue::Array(names) = &mut member.value else {
        return false;
    };
    let Some(name) = names
        .iter_mut()
        .find(|v| text(v).is_some_and(|s| s.eq_ignore_ascii_case("weapEquip")))
    else {
        return false;
    };
    *name = HkxValue::String {
        value: event.to_string(),
        is_null: false,
    };
    true
}

fn restore_character_values(source: &HkxFile, target: &mut HkxFile) {
    let Some(data) = source
        .objects()
        .iter()
        .find(|o| o.class_name == "hkbCharacterData")
    else {
        return;
    };
    let Some(source_values) = pointer(data, "characterPropertyValues") else {
        return;
    };
    let infos = array(data, "characterPropertyInfos");
    let words = array(&source.objects()[source_values], "wordVariableValues");
    let Some(target_values) = target
        .objects()
        .iter()
        .find(|o| o.class_name == "hkbCharacterData")
        .and_then(|o| pointer(o, "characterPropertyValues"))
    else {
        return;
    };
    let mut converted = array(&target.objects()[target_values], "wordVariableValues");
    for (i, info) in infos.iter().enumerate() {
        let pointer_type = info
            .as_object_members()
            .and_then(|m| m.iter().find(|m| m.name == "type"))
            .and_then(|m| number(&m.value))
            == Some(5.0);
        if !pointer_type && i < converted.len() && i < words.len() {
            converted[i] = words[i].clone();
        }
    }
    set(
        &mut target.objects_mut()[target_values],
        "wordVariableValues",
        HkxValue::Array(converted),
    );
}

fn skeleton_bones(file: &HkxFile) -> Vec<String> {
    file.objects()
        .iter()
        .find(|o| o.class_name == "hkaSkeleton")
        .map(|o| {
            array(o, "bones")
                .iter()
                .filter_map(|v| {
                    v.as_object_members()?
                        .iter()
                        .find(|m| m.name == "name")
                        .and_then(|m| text(&m.value))
                        .map(str::to_string)
                })
                .collect()
        })
        .unwrap_or_default()
}
pub(super) fn project_rig(root: &Path, dir: &str) -> Result<HkxFile, ConversionError> {
    read(&root.join(project_rig_path(root, dir)?))
}

fn project_rig_path(root: &Path, dir: &str) -> Result<String, ConversionError> {
    let conventional = format!("{dir}/characterassets/skeleton.hkx");
    if source_vfs::exists(root.join(&conventional)) {
        return Ok(conventional);
    }
    // A character can reference a shared rig outside its project directory.
    let mut rigs = BTreeSet::new();
    for path in
        source_vfs::read_dir(root.join(dir).join("characters")).map_err(|e| ConversionError::context(format!("{dir}: {e}"), e))?
    {
        if path
            .extension()
            .is_none_or(|e| !e.eq_ignore_ascii_case("hkx"))
        {
            continue;
        }
        for object in read(&path)?
            .objects()
            .iter()
            .filter(|o| o.class_name == "hkbCharacterStringData")
        {
            let rig = string(object, "rigName");
            if !rig.is_empty() {
                rigs.insert(relative_asset(dir, &rig));
            }
        }
    }
    if rigs.len() != 1 {
        return Err(ConversionError::InvalidData(format!("{dir}: expected one character rig, found {rigs:?}")));
    }
    Ok(rigs.into_iter().next().unwrap())
}

/// FO76 bones absent from FO4's rigs that converted graphs still drive: the 3P gun aim modifier targets `AimSource`; any other
/// bone in its place makes the spine chase it.
const RESTORED_BONES: &[&str] = &["AimSource"];

/// Appends `RESTORED_BONES` from the FO76 rig to the FO4 rig, returning their target indices; FO4 bone indices are unchanged.
fn restore_rig_bones(source: &HkxFile, target: &mut HkxFile) -> Result<Vec<usize>, ConversionError> {
    let skeleton = |file: &HkxFile| {
        file.objects()
            .iter()
            .position(|o| o.class_name == "hkaSkeleton")
    };
    let (Some(source_skeleton), Some(target_skeleton)) = (skeleton(source), skeleton(target))
    else {
        return Ok(vec![]);
    };
    let source_object = &source.objects()[source_skeleton];
    let source_bones = skeleton_bones(source);
    let mut target_bones = skeleton_bones(target);
    let mut object = target.objects()[target_skeleton].clone();
    let mut bones = array(&object, "bones");
    let mut parents = array(&object, "parentIndices");
    let mut pose = array(&object, "referencePose");
    let mut restored = vec![];
    for name in RESTORED_BONES {
        let Some(bone) = source_bones.iter().position(|b| b == name) else {
            continue;
        };
        if target_bones.iter().any(|b| b == name) {
            continue;
        }
        let parent = array(source_object, "parentIndices")
            .get(bone)
            .and_then(number)
            .ok_or_else(|| ConversionError::Missing(format!("{name}: missing source parent")))? as usize;
        let parent_name = &source_bones[parent];
        let parent = target_bones
            .iter()
            .position(|b| b == parent_name)
            .ok_or_else(|| ConversionError::InvalidData(format!("{name}: FO4 rig lacks parent {parent_name}")))?;
        bones.push(array(source_object, "bones")[bone].clone());
        parents.push(HkxValue::I16(parent as i16));
        pose.push(array(source_object, "referencePose")[bone].clone());
        restored.push(target_bones.len());
        target_bones.push(name.to_string());
    }
    if restored.is_empty() {
        return Ok(restored);
    }
    set(&mut object, "bones", HkxValue::Array(bones));
    set(&mut object, "parentIndices", HkxValue::Array(parents));
    set(&mut object, "referencePose", HkxValue::Array(pose));
    target.objects_mut()[target_skeleton] = object;
    // Ragdoll-driven poses keep unmapped animation bones local; FO76 lists AimSource there.
    for mapper in target
        .objects_mut()
        .iter_mut()
        .filter(|o| o.class_name == "hkaSkeletonMapper")
    {
        let Some(HkxValue::Object(mapping)) = mapper
            .members
            .iter_mut()
            .find(|m| m.name == "mapping")
            .map(|m| &mut m.value)
        else {
            continue;
        };
        let maps_into_animation = mapping
            .iter()
            .any(|m| m.name == "skeletonB" && m.value == HkxValue::Pointer(Some(target_skeleton)));
        if let Some(HkxValue::Array(unmapped)) = mapping
            .iter_mut()
            .find(|m| m.name == "unmappedBones")
            .map(|m| &mut m.value)
            .filter(|_| maps_into_animation)
        {
            unmapped.extend(restored.iter().map(|&bone| HkxValue::I16(bone as i16)));
        }
    }
    Ok(restored)
}

pub(super) fn shipped_rig(
    source: &Path,
    target: &Path,
    dir: &str,
) -> Result<(HkxFile, Vec<usize>), ConversionError> {
    let mut rig = project_rig(target, dir)?;
    let restored = restore_rig_bones(&project_rig(source, dir)?, &mut rig)?;
    Ok((rig, restored))
}

fn ship_restored_rig(
    source: &Path,
    target: &Path,
    output: &Path,
    dir: &str,
    written: &mut BTreeSet<String>,
    inputs: &mut ParsedInputs,
) -> Result<(), ConversionError> {
    let (rig, restored) = shipped_rig(source, target, dir)?;
    if !restored.is_empty() {
        let relative = project_rig_path(target, dir)?;
        inputs.write(output, &relative, rig)?;
        written.insert(relative);
    }
    Ok(())
}

pub(super) fn bone_order(
    source: &Path,
    target: &Path,
    dir: &str,
) -> Result<Vec<Option<usize>>, ConversionError> {
    let source_bones = skeleton_bones(&project_rig(source, dir)?);
    let target_bones = skeleton_bones(&shipped_rig(source, target, dir)?.0);
    if source_bones.is_empty() || target_bones.is_empty() {
        return Err(ConversionError::Missing(format!("{dir}: missing skeleton bone table")));
    }
    Ok(target_bones
        .iter()
        .map(|name| source_bones.iter().position(|s| s == name))
        .collect())
}

fn bone_weights(object: &HkxObject) -> Vec<f32> {
    match value(object, "boneWeights") {
        Some(HkxValue::F32List(values)) => values.clone(),
        Some(HkxValue::Array(values)) => values.iter().filter_map(number).collect(),
        _ => vec![],
    }
}

fn remap_masks(file: &mut HkxFile, order: &[Option<usize>]) {
    for object in file
        .objects_mut()
        .iter_mut()
        .filter(|o| o.class_name == "hkbBoneWeightArray")
    {
        let weights = bone_weights(object);
        if weights.is_empty() {
            continue;
        }
        set(
            object,
            "boneWeights",
            HkxValue::Array(
                order
                    .iter()
                    // Havok weights bones past the end of a mask at 1.0.
                    .map(|i| HkxValue::F32(i.map_or(0.0, |i| *weights.get(i).unwrap_or(&1.0))))
                    .collect(),
            ),
        );
    }
}

fn property_mask(
    file: &HkxFile,
    info: &HkxValue,
    word: &HkxValue,
    variants: &[HkxValue],
) -> Option<usize> {
    let member_number = |value: &HkxValue, name: &str| {
        value
            .as_object_members()?
            .iter()
            .find(|m| m.name == name)
            .and_then(|m| number(&m.value))
    };
    if member_number(info, "type") != Some(5.0) {
        return None;
    }
    let slot = member_number(word, "value")? as usize;
    let HkxValue::Pointer(Some(index)) = variants.get(slot)? else {
        return None;
    };
    (file.objects().get(*index)?.class_name == "hkbBoneWeightArray").then_some(*index)
}

fn property_bone_weights(
    file: &HkxFile,
    info: &HkxValue,
    word: &HkxValue,
    variants: &[HkxValue],
) -> Option<Vec<HkxValue>> {
    property_mask(file, info, word, variants)
        .map(|index| array(&file.objects()[index], "boneWeights"))
}

/// Copies a kept FO4 mask with the FO76 weights of the restored bones; `None` when the mask already weights them like the source.
fn restore_mask_weights(
    target: &mut HkxFile,
    target_mask: usize,
    source_weights: &[f32],
    restored: &[usize],
) -> Option<usize> {
    let mut weights = bone_weights(&target.objects()[target_mask]);
    if weights.is_empty() {
        return None;
    }
    let mut changed = false;
    for &bone in restored {
        let weight = *source_weights.get(bone).unwrap_or(&1.0);
        if *weights.get(bone).unwrap_or(&1.0) != weight {
            if weights.len() <= bone {
                weights.resize(bone + 1, 1.0);
            }
            weights[bone] = weight;
            changed = true;
        }
    }
    if !changed {
        return None;
    }
    // FO4 masks can back several properties; only this one takes the FO76 weights.
    let mut mask = target.objects()[target_mask].clone();
    set(
        &mut mask,
        "boneWeights",
        HkxValue::Array(weights.into_iter().map(HkxValue::F32).collect()),
    );
    Some(add(target, mask))
}

fn append_property_values(
    target: &mut HkxFile,
    source: &HkxFile,
    bone_order: Option<&[Option<usize>]>,
    restored: &[usize],
) -> Result<bool, ConversionError> {
    let data_index = |f: &HkxFile| {
        f.objects()
            .iter()
            .position(|o| o.class_name == "hkbCharacterData")
            .ok_or(ConversionError::Missing("missing character data".to_string()))
    };
    let source_data = data_index(source)?;
    let target_data = data_index(target)?;
    let source_strings = pointer(&source.objects()[source_data], "stringData")
        .ok_or(ConversionError::Missing("missing source character strings".into()))?;
    let target_strings = pointer(&target.objects()[target_data], "stringData")
        .ok_or(ConversionError::Missing("missing target character strings".into()))?;
    let source_values = pointer(&source.objects()[source_data], "characterPropertyValues")
        .ok_or(ConversionError::Missing("missing source character values".into()))?;
    let target_values = pointer(&target.objects()[target_data], "characterPropertyValues")
        .ok_or(ConversionError::Missing("missing target character values".into()))?;
    let names = array(&source.objects()[source_strings], "characterPropertyNames");
    let infos = array(&source.objects()[source_data], "characterPropertyInfos");
    let words = array(&source.objects()[source_values], "wordVariableValues");
    let variants = array(&source.objects()[source_values], "variantVariableValues");
    let mut target_names = array(&target.objects()[target_strings], "characterPropertyNames");
    let mut target_infos = array(&target.objects()[target_data], "characterPropertyInfos");
    let mut target_words = array(&target.objects()[target_values], "wordVariableValues");
    let original_words = target_words.clone();
    let mut target_variants = array(&target.objects()[target_values], "variantVariableValues");
    let target_aim_source = target_names
        .iter()
        .position(|n| text(n).is_some_and(|s| s.eq_ignore_ascii_case("DirectAtWeaponBoneIndex")))
        .and_then(|i| target_words.get(i))
        .cloned();
    if names.len() != infos.len() || names.len() != words.len() {
        return Err(ConversionError::InvalidData("misaligned source character properties".into()));
    }
    for (i, name) in names.iter().enumerate() {
        let existing = target_names.iter().position(|n| {
            text(n)
                .zip(text(name))
                .is_some_and(|(a, b)| a.eq_ignore_ascii_case(b))
        });
        if let Some(index) = existing {
            let target_mask = property_bone_weights(
                target,
                &target_infos[index],
                &target_words[index],
                &target_variants,
            );
            let source_mask = property_bone_weights(source, &infos[i], &words[i], &variants);
            if !target_mask
                .zip(source_mask)
                .is_some_and(|(target, source)| target.is_empty() && !source.is_empty())
            {
                let masks = property_mask(
                    target,
                    &target_infos[index],
                    &target_words[index],
                    &target_variants,
                )
                .zip(property_mask(source, &infos[i], &words[i], &variants));
                if let Some((target_mask, source_mask)) = masks {
                    let source_weights = bone_weights(&source.objects()[source_mask]);
                    if let Some(copy) =
                        restore_mask_weights(target, target_mask, &source_weights, restored)
                    {
                        let slot = target_words[index]
                            .as_object_members_mut()
                            .and_then(|members| members.iter_mut().find(|m| m.name == "value"))
                            .ok_or(ConversionError::Missing("missing character property word".into()))?;
                        slot.value = HkxValue::I32(target_variants.len() as i32);
                        target_variants.push(HkxValue::Pointer(Some(copy)));
                    }
                }
                continue;
            }
        }
        let mut word = words[i].clone();
        if text(name).is_some_and(|s| s.eq_ignore_ascii_case("AimSource")) {
            // The rig order maps AimSource onto the restored bone; rigs without it (first person) aim from the weapon bone.
            let value = word
                .as_object_members_mut()
                .and_then(|members| members.iter_mut().find(|m| m.name == "value"))
                .ok_or(ConversionError::Missing("missing bone property value".into()))?;
            let restored = bone_order.and_then(|order| {
                let index = number(&value.value).filter(|index| *index >= 0.0)? as usize;
                order.iter().position(|bone| *bone == Some(index))
            });
            match (restored, &target_aim_source) {
                (Some(bone), _) => value.value = HkxValue::I32(bone as i32),
                (None, Some(target_word)) => word = target_word.clone(),
                (None, None) => {}
            }
        } else if let Some(order) =
            bone_order.filter(|_| text(name).is_some_and(|s| s.ends_with("BoneIndex")))
        {
            let value = word
                .as_object_members_mut()
                .and_then(|members| members.iter_mut().find(|m| m.name == "value"))
                .ok_or(ConversionError::Missing("missing bone property value".into()))?;
            let index = number(&value.value).ok_or(ConversionError::InvalidData("invalid bone property index".into()))? as i32;
            if index >= 0 {
                let target_index = order
                    .iter()
                    .position(|source| *source == Some(index as usize))
                    .ok_or_else(|| {
                        ConversionError::InvalidData(format!(
                            "unmapped character bone property {}: {index}",
                            text(name).unwrap()
                        ))
                    })?;
                value.value = HkxValue::I32(target_index as i32);
            }
        }
        let ty = infos[i]
            .as_object_members()
            .and_then(|m| m.iter().find(|m| m.name == "type"))
            .and_then(|m| number(&m.value));
        if ty == Some(5.0) {
            let fields = word
                .as_object_members_mut()
                .ok_or(ConversionError::InvalidData("invalid character property word".into()))?;
            let value = fields
                .iter_mut()
                .find(|m| m.name == "value")
                .ok_or(ConversionError::Missing("missing character property word".into()))?;
            let slot = number(&value.value).ok_or(ConversionError::InvalidData("invalid pointer property slot".into()))? as usize;
            let Some(HkxValue::Pointer(Some(index))) = variants.get(slot) else {
                return Err(ConversionError::InvalidData(format!(
                    "{}: null source character property",
                    text(name).unwrap_or_default()
                )));
            };
            let object = &source.objects()[*index];
            if object.class_name != "hkbBoneWeightArray" {
                return Err(ConversionError::Unsupported(format!(
                    "unsupported source character property {}: {}",
                    text(name).unwrap_or_default(),
                    object.class_name
                )));
            }
            let copied = add(target, object.clone());
            value.value = HkxValue::I32(target_variants.len() as i32);
            target_variants.push(HkxValue::Pointer(Some(copied)));
        }
        if let Some(index) = existing {
            // FO4's empty placeholders (including the camera reload mask) can share a variant.
            target_words[index] = word;
        } else {
            target_names.push(name.clone());
            target_infos.push(infos[i].clone());
            target_words.push(word);
        }
    }
    let changed = target_words != original_words;
    set(
        &mut target.objects_mut()[target_strings],
        "characterPropertyNames",
        HkxValue::Array(target_names),
    );
    set(
        &mut target.objects_mut()[target_data],
        "characterPropertyInfos",
        HkxValue::Array(target_infos),
    );
    set(
        &mut target.objects_mut()[target_values],
        "wordVariableValues",
        HkxValue::Array(target_words),
    );
    set(
        &mut target.objects_mut()[target_values],
        "variantVariableValues",
        HkxValue::Array(target_variants),
    );
    Ok(changed)
}

/// Removes a file that an earlier conversion wrote and this one leaves to the game.
fn leave_to_game(output: &Path, relative: &str) -> Result<(), ConversionError> {
    match std::fs::remove_file(output.join(relative)) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(ConversionError::external(error)),
        _ => Ok(()),
    }
}

fn remove_shredder_swing_events(animation: &mut HkxFile, origin: &str) {
    let origin = clean(origin);
    if !matches!(
        origin.as_str(),
        "actors/character/animations/weapon/chainsaw/wpnmeleeshredder.hkx"
            | "actors/character/animations/weapon/chainsaw/wpnmeleeshredder_additive.hkx"
    ) {
        return;
    }
    for object in animation.objects_mut() {
        let mut tracks = array(object, "annotationTracks");
        if tracks.is_empty() {
            continue;
        }
        for track in &mut tracks {
            let HkxValue::Object(members) = track else {
                continue;
            };
            for member in members {
                if let ("annotations", HkxValue::Array(events)) =
                    (member.name.as_str(), &mut member.value)
                {
                    // FO4 treats every loop's weaponSwing as another player combat grunt.
                    events.retain(|event| {
                        !event.as_object_members().is_some_and(|fields| {
                            fields.iter().any(|field| {
                                field.name == "text"
                                    && text(&field.value).is_some_and(|value| {
                                        value.eq_ignore_ascii_case("weaponSwing")
                                    })
                            })
                        })
                    });
                }
            }
        }
        set(object, "annotationTracks", HkxValue::Array(tracks));
    }
}

fn copy_animation(
    source: &Path,
    target: &Path,
    project: &Project,
    origin: &str,
    written: &mut BTreeSet<String>,
    inputs: &mut ParsedInputs,
) {
    let destination = animation_path(project, origin);
    if !written.insert(destination.clone()) {
        return;
    }
    let clip = if project.vanilla {
        inputs.plan_conversion(source, target, origin, destination)
    } else {
        Clip { origin: origin.to_owned(), destination, work: ClipWork::Parse, strip_shredder_swings: false }
    };
    inputs.clips.push(Clip { strip_shredder_swings: true, ..clip });
}

pub(super) fn project_roots(root: &Path, project: &str) -> Result<BTreeSet<String>, ConversionError> {
    let mut roots = BTreeSet::new();
    for path in
        source_vfs::read_dir(root.join(project).join("characters")).map_err(ConversionError::external)?
    {
        if path
            .extension()
            .is_none_or(|e| !e.eq_ignore_ascii_case("hkx"))
        {
            continue;
        }
        let character = read(&path)?;
        for object in character.objects() {
            if object.class_name == "hkbCharacterStringData" {
                let behavior = string(object, "behaviorFilename");
                if !behavior.is_empty() {
                    roots.insert(relative_asset(project, &behavior));
                }
            }
        }
    }
    for path in
        source_vfs::read_dir(root.join(project).join("behaviors")).map_err(ConversionError::external)?
    {
        let name = path
            .file_name()
            .unwrap()
            .to_string_lossy()
            .to_ascii_lowercase();
        if name.contains("root") && name.ends_with(".hkx") {
            roots.insert(format!("{project}/behaviors/{name}"));
        }
    }
    Ok(roots)
}

pub fn build(mod_path: &Path, source_root: &Path, target_root: &Path) -> Result<u32, ConversionError> {
    Ok(build_profiled(mod_path, source_root, target_root)?.assets_written)
}

pub fn build_profiled(
    mod_path: &Path,
    source_root: &Path,
    target_root: &Path,
) -> Result<BehaviorGenerationReport, ConversionError> {
    build_with_profile(mod_path, source_root, target_root, true)
}

fn build_with_profile(
    mod_path: &Path,
    source_root: &Path,
    target_root: &Path,
    reuse_shared_inputs: bool,
) -> Result<BehaviorGenerationReport, ConversionError> {
    let plan_path = mod_path.join(PLAN_PATH);
    if !source_vfs::is_file(&plan_path) {
        return Ok(BehaviorGenerationReport::default());
    }
    let mut stages = Vec::new();
    let mut stage_started = Instant::now();
    let mut stage = |name: &'static str| {
        stages.push((name, stage_started.elapsed().as_secs_f64()));
        stage_started = Instant::now();
    };
    let plan: Plan = serde_json::from_slice(&source_vfs::read(&plan_path).map_err(ConversionError::external)?)
        .map_err(|e| ConversionError::external(e))?;
    let source = meshes(source_root);
    let target = meshes(target_root);
    let output = mod_path.join("data/Meshes");
    stage("plan");
    let mut inputs = ParsedInputs::new(reuse_shared_inputs);
    let vanilla_blends =
        inputs.read(&target.join("actors/character/behaviors/weaponbehavior.hkx"))?;
    let mut written = BTreeSet::new();
    let mut motions = super::locomotion::ClipMotions::default();
    let mut shipped_rigs = BTreeSet::new();
    let mut contracts: BTreeMap<String, Vec<BehaviorContract>> = BTreeMap::new();
    let mut graph_names: BTreeMap<String, GraphNames> = BTreeMap::new();
    for route in &plan.routes {
        let project = &plan.projects[&route.project];
        let bow_retarget = if project.vanilla && super::bow::power_armor_route(route) {
            Some(Arc::new(super::bow_power_armor::Retargeter::load(
                &source,
                &target,
                &project.source,
            )?))
        } else {
            None
        };
        // Looked up once: the namespace test scans every animation of the route.
        let namespace = super::bow::animation_namespace(project, route);
        let animation_destination =
            |origin: &str| format!("{CLIP_ROOT}/{namespace}/{}", clean(origin));
        if project.vanilla
            && !project.source.contains("_1stperson")
            && shipped_rigs.insert(project.source.clone())
        {
            ship_restored_rig(
                &source,
                &target,
                &output,
                &project.source,
                &mut written,
                &mut inputs,
            )?;
        }
        let order = if bow_retarget.as_ref().is_some_and(|rig| !rig.is_identity()) {
            let source_rig =
                project_rig(&source, &project.source.replace("powerarmor", "character"))?;
            let (target_rig, _) = shipped_rig(&source, &target, &project.source)?;
            let source_bones = skeleton_bones(&source_rig);
            Some(
                skeleton_bones(&target_rig)
                    .iter()
                    .map(|name| source_bones.iter().position(|source| source == name))
                    .collect(),
            )
        } else if project.vanilla && !project.source.contains("_1stperson") {
            Some(inputs.bone_order(&source, &target, &project.source)?)
        } else {
            None
        };
        let mut graphs = BTreeMap::new();
        for (origin, destination) in &route.dependencies {
            let mut graph = inputs.route_convert(&source, origin)?;
            let repair_started = Instant::now();
            super::boss::repair(&mut graph, &source, origin, &route.project)?;
            super::locomotion::repair(
                &mut graph,
                &source,
                &mut motions,
                &route.animations,
                origin,
                &vanilla_blends,
            )?;
            super::bow::repair_player_locomotion(&mut graph, route);
            super::bow::repair_ready_locomotion_hand_ik(&mut graph, route);
            super::bow::cull_bolt_on_equip(&mut graph, route);
            super::bow::suppress_power_armor_first_person_fidgets(&mut graph, route);
            if let Some(order) = &order {
                remap_masks(&mut graph, order);
            }
            for object in graph.objects_mut() {
                match object.class_name.as_str() {
                    "hkbBehaviorGraph" => set_string(
                        object,
                        "name",
                        &format!(
                            "{}.hkb",
                            Path::new(destination)
                                .file_stem()
                                .unwrap()
                                .to_string_lossy()
                        ),
                    ),
                    "hkbBehaviorReferenceGenerator" => {
                        let dependency =
                            relative_asset(&project_dir(origin), &string(object, "behaviorName"));
                        let destination = route
                            .dependencies
                            .get(&dependency)
                            .ok_or_else(|| ConversionError::InvalidData(format!("unplanned graph dependency {dependency}")))?;
                        set_string(
                            object,
                            "behaviorName",
                            &relative_path(&project.destination, destination),
                        );
                    }
                    "hkbClipGenerator" => {
                        let name = string(object, "animationName");
                        let origin = route
                            .animations
                            .get(&name)
                            .cloned()
                            .unwrap_or_else(|| relative_asset(&project_dir(origin), &name));
                        set_string(
                            object,
                            "animationName",
                            &relative_path(&project.destination, &animation_destination(&origin)),
                        );
                    }
                    _ => {}
                }
            }
            super::furniture::repair_gas_pump_exit(&mut graph, origin, &target)?;
            super::draw::repair(&mut graph, origin)?;
            if project.vanilla {
                super::draw::report_equip_ready(&mut graph, origin)?;
                super::draw::draw_on_ready(&mut graph, origin)?;
            }
            super::jump::repair(&mut graph, origin)?;
            super::charge::repair(&mut graph, origin);
            super::sneak::repair(&mut graph)?;
            if let Some(event) = &route.draw_event {
                namespace_draw(&mut graph, event);
            }
            inputs.seconds.add("repair", repair_started.elapsed());
            graphs.insert(destination.clone(), graph);
        }
        // FO4 resolves wrapper events against its own tables, which FO76 wrappers may leave empty: merge the closure first.
        let merge_started = Instant::now();
        // Read before any merge: each graph takes the tables its dependencies were authored with.
        let dependency_contracts =
            graphs.values().map(read_contract).collect::<Result<Vec<_>, _>>()?;
        for graph in graphs.values_mut() {
            for dependency in &dependency_contracts {
                merge_contract(graph, dependency)?;
            }
        }
        // Fishing is driven by native events and variables absent from FO4's root.
        if !project.vanilla
            || !furniture_graph(&route.source)
            || clean(&route.source) == "actors/character/behaviors/furniturefishingbehavior.hkx"
        {
            // The project roots need the route's tables, not its graph.
            let direct = graphs
                .get(&route.destination)
                .ok_or(ConversionError::InvalidData("route has no direct graph".into()))?;
            contracts.entry(route.project.clone()).or_default().push(read_contract(direct)?);
        }
        inputs.seconds.add("merge", merge_started.elapsed());
        for (path, graph) in graphs {
            inputs.write(&output, &path, graph)?;
            written.insert(path);
        }
        for origin in route.animations.values() {
            if let Some(retarget) = &bow_retarget {
                let destination = animation_destination(origin);
                if written.insert(destination.clone()) {
                    // The graph also borrows clips that are on the power armor rig already.
                    let clip = if retarget.is_identity() || clean(origin).starts_with("actors/powerarmor/") {
                        inputs.plan_conversion(&source, &target, origin, destination)
                    } else {
                        Clip {
                            origin: origin.clone(),
                            destination,
                            work: ClipWork::Retarget(Arc::clone(retarget)),
                            strip_shredder_swings: false,
                        }
                    };
                    inputs.clips.push(clip);
                }
            } else {
                copy_animation(&source, &target, project, origin, &mut written, &mut inputs);
            }
        }
    }
    stage("routes");
    for (key, project) in &plan.projects {
        let graphs = contracts.get(key).map(Vec::as_slice).unwrap_or_default();
        if project.vanilla {
            if graphs.is_empty() {
                continue;
            }
            let (order, restored) = if !project.source.contains("_1stperson") {
                (
                    Some(inputs.bone_order(&source, &target, &project.source)?),
                    shipped_rig(&source, &target, &project.source)?.1,
                )
            } else {
                (None, vec![])
            };
            let human = HUMAN_PROJECTS.contains(&project.source.as_str());
            for relative in project_roots(&target, &project.source)? {
                let path = target.join(&relative);
                let mut root = inputs.read(&path)?;
                let merge_started = Instant::now();
                let known = human.then(|| read_contract(&root)).transpose()?;
                for graph in graphs {
                    merge_contract(&mut root, graph)?;
                }
                inputs.seconds.add("merge", merge_started.elapsed());
                let destination = relative.replacen(&project.source, &project.destination, 1);
                if let Some(known) = known {
                    graph_names.entry(project.source.replace('/', "\\")).or_default().extend(appended_names(&root, &known)?);
                    leave_to_game(&output, &destination)?;
                    continue;
                }
                inputs.write(&output, &destination, root)?;
                written.insert(destination);
            }
            for path in source_vfs::read_dir(target.join(&project.source).join("characters")).map_err(ConversionError::external)? {
                if path
                    .extension()
                    .is_none_or(|e| !e.eq_ignore_ascii_case("hkx"))
                {
                    continue;
                }
                let relative = format!(
                    "{}/characters/{}",
                    project.source,
                    path.file_name().unwrap().to_string_lossy()
                );
                if !source_vfs::is_file(&source.join(&relative)) {
                    continue;
                }
                let mut donor = inputs.convert(&source, &relative)?;
                if let Some(order) = &order {
                    remap_masks(&mut donor, order);
                }
                let mut character = inputs.read(&path)?;
                let changed = append_property_values(&mut character, &donor, order.as_deref(), &restored)?;
                if human && !changed {
                    leave_to_game(&output, &relative)?;
                    continue;
                }
                inputs.write(&output, &relative, character)?;
                written.insert(relative);
            }
        } else {
            let source_dir = project.source.rsplit_once('/').unwrap().0;
            let project_file = inputs.convert(&source, &project.source)?;
            let project_destination = format!(
                "{}/{}",
                project.destination,
                project.source.rsplit('/').next().unwrap()
            );
            inputs.write(&output, &project_destination, project_file.clone())?;
            written.insert(project_destination);
            let strings = project_file
                .objects()
                .iter()
                .find(|o| o.class_name == "hkbProjectStringData")
                .ok_or(ConversionError::Missing("missing project string data".into()))?;
            for name in array(strings, "characterFilenames").iter().filter_map(text) {
                let relative = relative_asset(source_dir, name);
                let original = inputs.read(&source.join(&relative))?;
                let mut character = inputs.convert(&source, &relative)?;
                restore_character_values(&original, &mut character);
                let strings = character
                    .objects_mut()
                    .iter_mut()
                    .find(|o| o.class_name == "hkbCharacterStringData")
                    .ok_or(ConversionError::Missing("missing character string data".into()))?;
                let root_name = string(strings, "behaviorFilename");
                let rig_name = original
                    .objects()
                    .iter()
                    .find(|o| o.class_name == "hkbCharacterStringData")
                    .map(|o| string(o, "rigName"))
                    .ok_or(ConversionError::Missing("missing source rig name".into()))?;
                let rig_source = relative_asset(source_dir, &rig_name);
                if !source_vfs::is_file(&source.join(&rig_source)) {
                    return Err(ConversionError::Missing(format!("missing source rig {rig_source}")));
                }
                for name in ["rigName", "ragdollName"] {
                    set_string(strings, name, "CharacterAssets\\skeleton.hkx");
                }
                let mut skins = array(strings, "skinNames");
                for skin in &mut skins {
                    if let Some(fields) = skin.as_object_members_mut() {
                        if let Some(filename) = fields.iter_mut().find(|m| m.name == "fileName") {
                            filename.value = HkxValue::String {
                                value: "CharacterAssets\\skeleton.hkx".into(),
                                is_null: false,
                            };
                        }
                    }
                }
                set(strings, "skinNames", HkxValue::Array(skins));
                let rig_destination =
                    format!("{}/characterassets/skeleton.hkx", project.destination);
                let rig = inputs.convert(&source, &rig_source)?;
                inputs.write(&output, &rig_destination, rig)?;
                written.insert(rig_destination);
                let root_source = relative_asset(source_dir, &root_name);
                let root_dependencies = inputs.dependencies(&source, &root_source)?;
                for root_source in root_dependencies {
                    let mut root = inputs.convert(&source, &root_source)?;
                    for graph in graphs {
                        merge_contract(&mut root, graph)?;
                    }
                    for object in root.objects_mut() {
                        if object.class_name == "hkbClipGenerator" {
                            let name = string(object, "animationName");
                            if let Some(origin) =
                                resolve_animation(&source, &root_source, &name, &[])
                            {
                                copy_animation(
                                    &source,
                                    &target,
                                    project,
                                    &origin,
                                    &mut written,
                                    &mut inputs,
                                );
                                set_string(
                                    object,
                                    "animationName",
                                    &relative_path(
                                        &project.destination,
                                        &animation_path(project, &origin),
                                    ),
                                );
                            }
                        } else if object.class_name == "hkbBehaviorReferenceGenerator" {
                            let dependency = relative_asset(
                                &project_dir(&root_source),
                                &string(object, "behaviorName"),
                            );
                            set_string(
                                object,
                                "behaviorName",
                                &format!("Behaviors\\{}", dependency.rsplit('/').next().unwrap()),
                            );
                        }
                    }
                    let root_destination = format!(
                        "{}/behaviors/{}",
                        project.destination,
                        root_source.rsplit('/').next().unwrap()
                    );
                    inputs.write(&output, &root_destination, root)?;
                    written.insert(root_destination);
                }
                let destination = format!("{}/{}", project.destination, clean(name));
                inputs.write(&output, &destination, character)?;
                written.insert(destination);
            }
        }
    }
    stage("projects");
    inputs.finish_writes()?;
    stage("flush");
    convert_clips(&inputs.clips, &source, &output, &inputs.seconds)?;
    stage("clips");
    let report = serde_json::json!({"routes":plan.routes.len(),"projects":plan.projects.len(),"files":written});
    std::fs::write(
        mod_path.join("debug/fo76_behaviors/assets.json"),
        serde_json::to_vec_pretty(&report).map_err(ConversionError::external)?,
    )
    .map_err(|e| ConversionError::external(e))?;
    stage("manifest");
    Ok(BehaviorGenerationReport {
        assets_written: report["files"].as_array().unwrap().len() as u32,
        graph_names,
        stages,
        steps: inputs.seconds.seconds().collect(),
        parsed_inputs: inputs.parsed_inputs,
        shared_input_cache_hits: inputs.shared_input_cache_hits,
        bone_order_cache_hits: inputs.bone_order_cache_hits,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn converted_fixture(root: &Path) -> (PathBuf, String) {
        let relative = "actors/test/characterassets/ragdoll.hkx".to_string();
        let source = root.join("source");
        let path = source.join(&relative);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, havok_native::test_support::fo76_character_tag0()).unwrap();
        (source, relative)
    }

    #[test]
    fn the_players_main_graph_stays_the_games_and_its_missing_names_are_listed() {
        use crate::hkx_post::normalize_weapon_behavior_contracts::tests::contract_file;
        let temp = tempfile::tempdir().unwrap();
        let [source, target, output] = ["source", "target", "output"].map(|name| temp.path().join(name));
        let put = |path: PathBuf, bytes: Vec<u8>| {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, bytes).unwrap();
        };
        let project = "actors/character/_1stperson";
        let graph = |events: &[&str], variables: &[(&str, i32, i32)]| contract_file(events, variables, &[], vec![]).save();
        put(source.join(format!("Meshes/{project}/behaviors/gun.hkx")), graph(&["attackStart", "FireBurst"], &[("fKick", 4, 0x3F80_0000)]));
        put(target.join(format!("Meshes/{project}/behaviors/rootbehavior.hkx")), graph(&["attackStart"], &[]));
        put(target.join("Meshes/actors/character/behaviors/weaponbehavior.hkx"), graph(&[], &[]));
        std::fs::create_dir_all(target.join(format!("Meshes/{project}/characters"))).unwrap();
        let earlier = output.join(format!("data/Meshes/{project}/behaviors/rootbehavior.hkx"));
        put(earlier.clone(), b"an earlier conversion's".to_vec());
        let gun = format!("{project}/behaviors/b21_gun.hkx");
        let plan = serde_json::json!({
            "projects": {project: {"source": project, "destination": project, "vanilla": true}},
            "routes": [{
                "source": format!("{project}/behaviors/gun.hkx"), "destination": gun, "project": project,
                "dependencies": {format!("{project}/behaviors/gun.hkx"): gun}, "animations": {}, "draw_event": null
            }]
        });
        put(output.join(PLAN_PATH), serde_json::to_vec(&plan).unwrap());

        let report = build_profiled(&output, &source, &target).unwrap();

        assert!(!earlier.exists());
        assert!(output.join("data/Meshes").join(&gun).exists());
        assert_eq!(
            serde_json::to_value(&report.graph_names).unwrap(),
            serde_json::json!({"actors\\character\\_1stperson": {"events": ["FireBurst"], "variables": [["fKick", 4, 0x3F80_0000]], "properties": []}})
        );
    }

    #[test]
    fn clips_are_planned_once_and_stay_out_of_shared_caches() {
        {
            let temp = tempfile::tempdir().unwrap();
            let (source, origin) = converted_fixture(temp.path());
            let target = temp.path().join("target");
            let output = temp.path().join("output");
            let mut inputs = ParsedInputs::new(true);
            let mut written = BTreeSet::new();
            let vanilla = Project {
                source: "actors/test".into(),
                destination: "actors/test".into(),
                vanilla: true,
            };
            let custom = Project {
                source: "actors/test".into(),
                destination: "actors/test".into(),
                vanilla: false,
            };

            for _ in 0..2 {
                copy_animation(&source, &target, &vanilla, &origin, &mut written, &mut inputs);
                copy_animation(&source, &target, &custom, &origin, &mut written, &mut inputs);
            }

            assert_eq!(written.len(), 2);
            assert_eq!(inputs.clips.len(), 2);
            assert!(inputs.shared_converted.is_empty());
            assert!(inputs.parsed.is_empty());
            convert_clips(&inputs.clips, &source, &output, &inputs.seconds).unwrap();
            for destination in &written {
                read(&output.join(destination)).unwrap();
            }

            let graph = read(&source.join(&origin)).unwrap();
            let taken = inputs.clips[0].destination.clone();
            inputs.write(&output, &taken, graph).unwrap();
            assert_eq!(inputs.clips.len(), 1);
            assert_ne!(inputs.clips[0].destination, taken);
        }
        {
            let temp = tempfile::tempdir().unwrap();
            let (source, origin) = converted_fixture(temp.path());
            let mut inputs = ParsedInputs::new(true);

            let first = inputs.convert(&source, &origin).unwrap();
            let second = inputs.convert(&source, &origin).unwrap();

            assert_eq!(first.save(), second.save());
            assert_eq!(inputs.shared_converted.len(), 1);
            assert_eq!(inputs.shared_input_cache_hits, 1);
        }
    }

    fn serial_clip_bytes(clip: &Clip, source: &Path) -> Vec<u8> {
        let path = source.join(&clip.origin);
        let mut animation = match &clip.work {
            ClipWork::Convert(rig_bones) => {
                let options = Fo76MigrationOptions { rig_bones: rig_bones.clone(), ..fo76_options() };
                convert_bytes(&source_bytes(&path).unwrap(), &path, options).unwrap()
            }
            ClipWork::Parse => read(&path).unwrap(),
            ClipWork::Retarget(_) => unreachable!("no bow clips in the fixture"),
        };
        animation.set_contents_version(VERSION);
        if clip.strip_shredder_swings {
            remove_shredder_swing_events(&mut animation, &clip.origin);
        }
        animation.clone().save()
    }

    fn fixture_clips(source: &Path, count: usize) -> Vec<Clip> {
        use havok_native::test_support::{file, fo76_character_tag0, member, object, string, write_tag0};
        let names = write_tag0(&file(11, "hk_2015.1.0-r1", vec![object("hkbCharacterStringData", 5, vec![member("name", string("TestCreature"))])])).unwrap();
        let fixtures = [names, fo76_character_tag0()];
        (0..count)
            .map(|index| {
                let origin = format!("actors/test/animations/clip{index:02}.hkx");
                let path = source.join(&origin);
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(path, &fixtures[index % 2]).unwrap();
                let (namespace, work) = if index % 3 == 0 {
                    ("source_rig", ClipWork::Parse)
                } else {
                    ("fo4rig", ClipWork::Convert(None))
                };
                Clip {
                    destination: format!("{CLIP_ROOT}/{namespace}/{origin}"),
                    origin,
                    work,
                    strip_shredder_swings: index % 4 != 0,
                }
            })
            .collect()
    }

    #[test]
    fn pooled_clips_write_the_bytes_of_serial_conversion() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("source");
        let clips = fixture_clips(&source, 24);
        let expected: Vec<_> = clips.iter().map(|clip| serial_clip_bytes(clip, &source)).collect();
        assert!(expected.iter().any(|bytes| bytes != &expected[0]));
        for workers in [1, 4] {
            let output = temp.path().join(format!("output{workers}"));
            let seconds = StepSeconds::new(STEPS);
            crate::worker_pool::install(Some(workers), || convert_clips(&clips, &source, &output, &seconds))
                .unwrap()
                .unwrap();
            for (clip, expected) in clips.iter().zip(&expected) {
                assert_eq!(
                    &source_vfs::read(output.join(&clip.destination)).unwrap(),
                    expected,
                    "{} on {workers} threads",
                    clip.destination
                );
            }
        }
    }

    #[test]
    fn pooled_clips_report_the_first_failure_in_plan_order() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("source");
        let clips = fixture_clips(&source, 24);
        for damaged in [5, 17, 22] {
            std::fs::write(source.join(&clips[damaged].origin), []).unwrap();
        }
        let seconds = StepSeconds::new(STEPS);
        for round in 0..8 {
            let output = temp.path().join(format!("output{round}"));
            let failure =
                crate::worker_pool::install(Some(4), || convert_clips(&clips, &source, &output, &seconds))
                    .unwrap()
                    .unwrap_err();
            assert!(
                matches!(&failure, ConversionError::ShortHavokInput { path } if *path == source.join(&clips[5].origin)),
                "{failure}"
            );
        }
    }

    fn character_properties(properties: &[(&str, i32)]) -> HkxFile {
        let mut objects: Vec<_> = [
            "hkbCharacterData",
            "hkbCharacterStringData",
            "hkbVariableValueSet",
        ]
        .into_iter()
        .map(|class| HkxObject {
            name: None,
            offset: 0,
            signature: 0,
            class_name: class.into(),
            members: vec![],
        })
        .collect();
        set(&mut objects[0], "stringData", HkxValue::Pointer(Some(1)));
        set(
            &mut objects[0],
            "characterPropertyValues",
            HkxValue::Pointer(Some(2)),
        );
        set(
            &mut objects[0],
            "characterPropertyInfos",
            HkxValue::Array(
                properties
                    .iter()
                    .map(|_| {
                        HkxValue::Object(vec![HkxMember {
                            name: "type".into(),
                            value: HkxValue::I8(3),
                        }])
                    })
                    .collect(),
            ),
        );
        set(
            &mut objects[1],
            "characterPropertyNames",
            HkxValue::Array(
                properties
                    .iter()
                    .map(|(name, _)| HkxValue::String {
                        value: (*name).into(),
                        is_null: false,
                    })
                    .collect(),
            ),
        );
        set(
            &mut objects[2],
            "wordVariableValues",
            HkxValue::Array(
                properties
                    .iter()
                    .map(|(_, value)| {
                        HkxValue::Object(vec![HkxMember {
                            name: "value".into(),
                            value: HkxValue::I32(*value),
                        }])
                    })
                    .collect(),
            ),
        );
        set(
            &mut objects[2],
            "variantVariableValues",
            HkxValue::Array(vec![]),
        );
        HkxFile::from_tagxml(11, VERSION, objects)
    }

    #[test]
    fn aim_sources_and_mirrored_grips_use_target_weapon_bone() {
        {
            let source = character_properties(&[
                ("DirectAtWeaponBoneIndex", 99),
                ("AimSource", 12),
                ("Other", 7),
            ]);
            for weapon_bone in [28, 41] {
                let mut target = character_properties(&[
                    ("DirectAtWeaponBoneIndex", weapon_bone),
                    ("Existing", 4),
                ]);
                let expected = character_properties(&[
                    ("DirectAtWeaponBoneIndex", weapon_bone),
                    ("Existing", 4),
                    ("AimSource", weapon_bone),
                    ("Other", 7),
                ]);
                for _ in 0..2 {
                    append_property_values(&mut target, &source, None, &[]).unwrap();
                    for (index, member) in [
                        (0, "characterPropertyInfos"),
                        (1, "characterPropertyNames"),
                        (2, "wordVariableValues"),
                    ] {
                        assert_eq!(
                            array(&target.objects()[index], member),
                            array(&expected.objects()[index], member)
                        );
                    }
                }
            }
        }
        {
            let source = character_properties(&[("AimSource", 12)]);
            for properties in [
                vec![("AimSource", 15), ("DirectAtWeaponBoneIndex", 28)],
                vec![("AimSource", 12)],
            ] {
                let mut target = character_properties(&properties);
                let before = array(&target.objects()[2], "wordVariableValues");
                append_property_values(&mut target, &source, None, &[]).unwrap();
                assert_eq!(array(&target.objects()[2], "wordVariableValues"), before);
            }
            let mut target = character_properties(&[]);
            append_property_values(&mut target, &source, None, &[]).unwrap();
            assert_eq!(
                array(&target.objects()[2], "wordVariableValues"),
                array(&source.objects()[2], "wordVariableValues")
            );

            let mut creature = character_properties(&[("AimSource", 28)]);
            restore_character_values(&source, &mut creature);
            assert_eq!(
                array(&creature.objects()[2], "wordVariableValues"),
                array(&source.objects()[2], "wordVariableValues")
            );
        }
        {
            let source = character_properties(&[
                ("DirectAtWeaponBoneIndex", 29),
                ("WeaponGripMirroredBoneIndex", 32),
                ("Other", 32),
            ]);
            let mut order = vec![None; 95];
            order[28] = Some(29);
            order[84] = Some(32);
            for existing in [
                vec![("DirectAtWeaponBoneIndex", 28)],
                vec![
                    ("DirectAtWeaponBoneIndex", 28),
                    ("WeaponGripMirroredBoneIndex", 85),
                ],
            ] {
                let expected_grip = if existing.len() == 1 { 84 } else { 85 };
                let mut target = character_properties(&existing);
                for _ in 0..2 {
                    append_property_values(&mut target, &source, Some(&order), &[]).unwrap();
                    let expected = character_properties(&[
                        ("DirectAtWeaponBoneIndex", 28),
                        ("WeaponGripMirroredBoneIndex", expected_grip),
                        ("Other", 32),
                    ]);
                    assert_eq!(
                        array(&target.objects()[2], "wordVariableValues"),
                        array(&expected.objects()[2], "wordVariableValues")
                    );
                }
            }
            let mut unchanged = character_properties(&[]);
            append_property_values(&mut unchanged, &source, None, &[]).unwrap();
            assert_eq!(
                array(&unchanged.objects()[2], "wordVariableValues"),
                array(&source.objects()[2], "wordVariableValues")
            );
        }
    }

    #[test]
    fn character_masks_import_remapped_weights_and_keep_target_values() {
        {
            let mut object = HkxObject {
                name: None,
                offset: 0,
                signature: 0,
                class_name: "hkbBoneWeightArray".into(),
                members: vec![],
            };
            set(
                &mut object,
                "boneWeights",
                HkxValue::Array(vec![HkxValue::F32(0.25), HkxValue::F32(1.0)]),
            );
            let mut file = HkxFile::from_tagxml(11, VERSION, vec![object]);
            remap_masks(&mut file, &[Some(1), None, Some(0), Some(5)]);
            let packed = HkxFile::read(&file.save()).unwrap();
            let weights: Vec<_> = array(&packed.objects()[0], "boneWeights")
                .iter()
                .filter_map(number)
                .collect();
            assert_eq!(weights, [1.0, 0.0, 0.25, 1.0]);
        }
        {
            let mut source = masked_character(vec![0.25, 1.0]);
            let mut target = masked_character(vec![]);
            for (index, member) in [
                (0, "characterPropertyInfos"),
                (1, "characterPropertyNames"),
                (2, "wordVariableValues"),
            ] {
                let values = array(&source.objects()[index], member);
                set(
                    &mut source.objects_mut()[index],
                    member,
                    HkxValue::Array(values[..1].to_vec()),
                );
            }
            remap_masks(&mut source, &[Some(1), None, Some(0)]);
            append_property_values(&mut target, &source, None, &[]).unwrap();
            assert_eq!(target.objects().len(), 5);
            assert_eq!(
                array(&target.objects()[4], "boneWeights"),
                vec![HkxValue::F32(1.0), HkxValue::F32(0.0), HkxValue::F32(0.25)]
            );
            assert!(array(&target.objects()[3], "boneWeights").is_empty());
            let expected =
                character_properties(&[("UpperBodyFeatheredSpine00", 1), ("OtherMask", 0)]);
            assert_eq!(
                array(&target.objects()[2], "wordVariableValues"),
                array(&expected.objects()[2], "wordVariableValues")
            );
            let once = target.save();
            append_property_values(&mut target, &source, None, &[]).unwrap();
            assert_eq!(target.save(), once);
        }
        {
            let source = masked_character(vec![1.0, 0.5]);
            for mut target in [
                masked_character(vec![0.0, 0.0]),
                character_properties(&[("UpperBodyFeatheredSpine00", 0), ("OtherMask", 0)]),
            ] {
                let before = target.save();
                append_property_values(&mut target, &source, None, &[]).unwrap();
                assert_eq!(target.save(), before);
            }
            let mut target = masked_character(vec![]);
            let before = target.save();
            append_property_values(&mut target, &masked_character(vec![]), None, &[]).unwrap();
            assert_eq!(target.save(), before);
        }
    }

    #[test]
    fn shipped_rig_appends_aim_source_and_keeps_fo4_physics() {
        const CHEST: usize = 2;
        let fo4 = HkxFile::read(&havok_native::test_support::fo4_skeleton_hkx()).unwrap();
        let skeleton = fo4
            .objects()
            .iter()
            .position(|o| o.class_name == "hkaSkeleton")
            .unwrap();
        let aim = skeleton_bones(&fo4).len();
        let mut fo76 = fo4.clone();
        let object = &mut fo76.objects_mut()[skeleton];
        let mut bones = array(object, "bones");
        let mut aim_source = bones[CHEST].clone();
        for member in aim_source.as_object_members_mut().unwrap() {
            if member.name == "name" {
                member.value = HkxValue::String {
                    value: "AimSource".into(),
                    is_null: false,
                };
            }
        }
        bones.push(aim_source);
        let mut parents = array(object, "parentIndices");
        parents.push(HkxValue::I16(CHEST as i16));
        let mut pose = array(object, "referencePose");
        pose.push(pose[3].clone());
        set(object, "bones", HkxValue::Array(bones));
        set(object, "parentIndices", HkxValue::Array(parents));
        set(object, "referencePose", HkxValue::Array(pose.clone()));

        let mut shipped = fo4.clone();
        assert_eq!(restore_rig_bones(&fo76, &mut shipped).unwrap(), [aim]);
        assert!(restore_rig_bones(&fo76, &mut shipped).unwrap().is_empty());
        let shipped = HkxFile::read(&shipped.save()).unwrap();
        let bones = skeleton_bones(&shipped);
        assert_eq!((bones.len(), bones[aim].as_str()), (aim + 1, "AimSource"));
        let object = &shipped.objects()[skeleton];
        assert_eq!(number(&array(object, "parentIndices")[aim]), Some(CHEST as f32));
        assert_eq!(array(object, "referencePose")[aim], pose[aim]);
        let unmapped: Vec<_> = shipped
            .objects()
            .iter()
            .filter(|o| o.class_name == "hkaSkeletonMapper")
            .map(|mapper| {
                let mapping = value(mapper, "mapping")
                    .unwrap()
                    .as_object_members()
                    .unwrap();
                let field = |name: &str| &mapping.iter().find(|m| m.name == name).unwrap().value;
                let HkxValue::Array(bones) = field("unmappedBones") else {
                    panic!("unmappedBones")
                };
                (
                    *field("skeletonB") == HkxValue::Pointer(Some(skeleton)),
                    bones.iter().filter_map(number).any(|bone| bone == aim as f32),
                )
            })
            .collect();
        assert_eq!(unmapped.len(), 2);
        assert_eq!(unmapped.iter().filter(|(_, has)| *has).count(), 1);
        assert!(
            unmapped
                .iter()
                .all(|(into_animation, has)| into_animation == has)
        );
        for (index, (before, after)) in fo4.objects().iter().zip(shipped.objects()).enumerate() {
            if index != skeleton && before.class_name != "hkaSkeletonMapper" {
                assert_eq!(before.members, after.members, "{}", before.class_name);
            }
        }
    }

    #[test]
    fn aim_source_and_kept_masks_follow_the_restored_bone() {
        let mut order = vec![None; 96];
        order[28] = Some(29);
        order[95] = Some(12);
        let mut target = character_properties(&[("DirectAtWeaponBoneIndex", 28)]);
        append_property_values(
            &mut target,
            &character_properties(&[("AimSource", 12)]),
            Some(&order),
            &[95],
        )
        .unwrap();
        assert_eq!(
            array(&target.objects()[2], "wordVariableValues"),
            array(
                &character_properties(&[("DirectAtWeaponBoneIndex", 28), ("AimSource", 95)])
                    .objects()[2],
                "wordVariableValues"
            )
        );

        let mut source_weights = vec![1.0; 96];
        source_weights[95] = 0.0;
        let mut source = masked_character(source_weights);
        for (index, member) in [
            (0, "characterPropertyInfos"),
            (1, "characterPropertyNames"),
            (2, "wordVariableValues"),
        ] {
            let values = array(&source.objects()[index], member);
            set(
                &mut source.objects_mut()[index],
                member,
                HkxValue::Array(values[..1].to_vec()),
            );
        }
        let mut target = masked_character(vec![0.5; 48]);
        append_property_values(&mut target, &source, None, &[95]).unwrap();
        let variants = pointers(&target.objects()[2], "variantVariableValues");
        let slot = |property: usize| {
            let words = array(&target.objects()[2], "wordVariableValues");
            let value = words[property].as_object_members().unwrap()[0]
                .value
                .clone();
            variants[number(&value).unwrap() as usize]
        };
        let mut expected = vec![0.5; 48];
        expected.resize(95, 1.0);
        expected.push(0.0);
        assert_eq!(bone_weights(&target.objects()[slot(0)]), expected);
        assert_eq!(bone_weights(&target.objects()[slot(1)]), vec![0.5; 48]);
        let once = target.save();
        append_property_values(&mut target, &source, None, &[95]).unwrap();
        assert_eq!(target.save(), once);
    }

    fn masked_character(weights: Vec<f32>) -> HkxFile {
        let mut file = character_properties(&[("UpperBodyFeatheredSpine00", 0), ("OtherMask", 0)]);
        let mut infos = array(&file.objects()[0], "characterPropertyInfos");
        for info in &mut infos {
            info.as_object_members_mut().unwrap()[0].value = HkxValue::I8(5);
        }
        set(
            &mut file.objects_mut()[0],
            "characterPropertyInfos",
            HkxValue::Array(infos),
        );
        let mask = HkxObject {
            name: None,
            offset: 0,
            signature: 0,
            class_name: "hkbBoneWeightArray".into(),
            members: vec![HkxMember {
                name: "boneWeights".into(),
                value: HkxValue::F32List(weights),
            }],
        };
        let index = add(&mut file, mask);
        set(
            &mut file.objects_mut()[2],
            "variantVariableValues",
            HkxValue::Array(vec![HkxValue::Pointer(Some(index))]),
        );
        file
    }
}

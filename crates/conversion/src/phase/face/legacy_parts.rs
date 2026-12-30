use conv_core::error::ConversionError;
use super::*;
use super::own_heads::BeardFit;
use conv_legacy_model::ids::SubrecordSig;
use nif_core_native::model::{NifBlock, NifFile, NifValue};
use nif_core_native::skinning::SkinData;
use std::sync::{Mutex, OnceLock, PoisonError};

/// One value per key, built by the first caller; the others wait for it and share it.
pub(super) struct Memo<K, V>(Mutex<HashMap<K, Arc<OnceLock<Arc<V>>>>>);

impl<K, V> Default for Memo<K, V> {
    fn default() -> Self {
        Self(Mutex::default())
    }
}

impl<K: Eq + std::hash::Hash, V> Memo<K, V> {
    pub(super) fn get(&self, key: K, load: impl FnOnce() -> V) -> Arc<V> {
        let cell = self.0.lock().unwrap_or_else(PoisonError::into_inner).entry(key).or_default().clone();
        cell.get_or_init(|| Arc::new(load())).clone()
    }
}

type FaceBoneSkins = Option<(SkinData, HashMap<String, (String, indexmap::IndexMap<String, NifValue>, NifValue)>)>;

/// Inputs many NPCs share, read once per `convert_face` run.
#[derive(Default)]
pub(super) struct SharedFaceInputs {
    prepared: Memo<(PathBuf, Option<String>), Result<NifFile, ConversionError>>,
    beard_textures: HashMap<FormKey, HashMap<u32, [Option<String>; 2]>>,
    faces: Memo<(PathBuf, Option<String>), Result<NifFile, ConversionError>>,
    nifs: Memo<PathBuf, Result<NifFile, String>>,
    egms: Memo<PathBuf, Option<(usize, usize, Vec<f32>)>>,
    images: Memo<PathBuf, Option<directxtex_native::DdsRgbaImage>>,
    float_images: Memo<PathBuf, Option<directxtex_native::DdsRgbaFloatImage>>,
    face_bones: Memo<RaceClass, FaceBoneSkins>,
    pub(super) gpu_bc7: bool,
    /// The first BC7 file encoded from each (pixel hash, width, height, mips), with the hash of its bytes.
    bc7_files: Memo<([u8; 32], u32, u32, bool), Option<(PathBuf, [u8; 32])>>,
    /// BC7 files encoded, then files copied from an identical earlier one, for the `convert_face:bake` row.
    bc7_counts: [AtomicU64; 2],
    pub(super) spill: Option<Arc<crate::sinks::SinkSet>>,
    pub(super) spill_error: OnceLock<String>,
    pub(super) loose_only: HashSet<PathBuf>,
}

impl SharedFaceInputs {
    pub(super) fn new(gpu_bc7: bool) -> Self {
        Self { gpu_bc7, ..Self::default() }
    }

    pub(super) fn collect_beard_textures(
        &mut self, part: &Record, source_handles: &[u64], schema: &conv_legacy_model::schema::AuthoringSchema,
        interner: &StringInterner,
    ) {
        let Some(FieldValue::Bytes(mods)) = part.fields.iter().find(|f| f.sig.0 == *b"MODS").map(|f| &f.value) else {
            return;
        };
        self.beard_textures.entry(part.form_key).or_insert_with(|| {
            // Raw MODS IDs use the winning file's master table, even when it overrides another plugin's part.
            let key = form_key_to_read_str(&part.form_key, interner);
            let context = source_handles.iter().copied()
                .find(|&handle| read_record(handle, &key, schema, interner).is_ok())
                .and_then(|handle| crate::source_read::plugin_context_for_handle(handle).ok());
            let Some((owner, masters)) = context else { return HashMap::new() };
            beard_texture_slots(mods, &masters, &owner, interner, |key| {
                read_source_record(source_handles, &form_key_to_read_str(&key, interner), schema, interner).ok()
            })
        });
    }

    pub(super) fn nif(&self, path: PathBuf) -> Arc<Result<NifFile, String>> {
        self.nifs.get(path.clone(), || NifFile::load(path).map_err(|error| error.to_string()))
    }

    pub(super) fn image(&self, path: &Path) -> Arc<Option<directxtex_native::DdsRgbaImage>> {
        self.images.get(path.to_path_buf(), || directxtex_native::read_dds_rgba_image(path).ok())
    }

    pub(super) fn bc7_counts(&self) -> (u64, u64) {
        (self.bc7_counts[0].load(Ordering::Relaxed), self.bc7_counts[1].load(Ordering::Relaxed))
    }

    pub(super) fn write_dds(&self, out: &Path, bytes: &[u8]) -> Result<(), String> {
        regen_core::sink::write_creating_parent(out, bytes).map_err(|error| error.to_string())?;
        if let Some(spill) = &self.spill && !self.loose_only.contains(out) {
            use regen_core::{ArchiveSink, DataPath};
            let archive = || -> Result<(), String> {
                let rel = out.strip_prefix(spill.loose.mod_root.join("data")).map_err(|error| error.to_string())?;
                let at = DataPath::new(rel.to_str().ok_or("invalid face texture path")?).map_err(|error| error.to_string())?;
                spill.replace_bytes(&at, bytes).map_err(|error| error.to_string())
            };
            if let Err(error) = archive() {
                // An archive failure is a phase error, not a reason to fall back to race defaults.
                let _ = self.spill_error.set(format!("spill {}: {error}", out.display()));
            }
        }
        Ok(())
    }

    /// Many NPCs bake the same pixels, so a texture already encoded in this run is copied instead.
    pub(super) fn write_bc7(&self, out: &Path, width: u32, height: u32, rgba: &[u8], mips: bool) -> Result<(), String> {
        timed_encode(1, || {
            let encode = || {
                self.bc7_counts[0].fetch_add(1, Ordering::Relaxed);
                let bytes = directxtex_native::encode_dds_bc7(width, height, rgba, mips, self.gpu_bc7)?;
                self.write_dds(out, &bytes)?;
                Ok(*blake3::hash(&bytes).as_bytes())
            };
            let mut encoded_here = None;
            let source = self.bc7_files.get((*blake3::hash(rgba).as_bytes(), width, height, mips), || {
                let encoded: Result<[u8; 32], String> = encode();
                let source = encoded.as_ref().ok().map(|digest| (out.to_path_buf(), *digest));
                encoded_here = Some(encoded.map(drop));
                source
            });
            if let Some(encoded) = encoded_here {
                return encoded;
            }
            // The first file is a source only while no other bake has written over its path.
            // shortcut: an overwritten first file is never replaced as the source, so its later twins
            // each encode; make the source replaceable if the row's `bc7_reused` ever shows that.
            let twin = (*source).as_ref().and_then(|(path, digest)| {
                let bytes = source_vfs::read(path).ok()?;
                (blake3::hash(&bytes).as_bytes() == digest).then_some(bytes)
            });
            let Some(bytes) = twin else { return encode().map(drop) };
            self.write_dds(out, &bytes)?;
            self.bc7_counts[1].fetch_add(1, Ordering::Relaxed);
            Ok(())
        })
    }
}

fn beard_texture_slots(
    mods: &[u8], masters: &[String], owner: &str, interner: &StringInterner,
    mut read: impl FnMut(FormKey) -> Option<Record>,
) -> HashMap<u32, [Option<String>; 2]> {
    conv_rules_fo76::misc::alternate_textures(mods).into_iter().filter_map(|(_, raw, index)| {
        if (index as i32) < 0 {
            return None;
        }
        let key = conv_legacy_model::form_key_util::resolve_raw_form_id_strict(raw, masters, owner, interner)?;
        let txst = read(key)?;
        if txst.sig.0 != *b"TXST" {
            return None;
        }
        // FO4's palette beard material keeps the source diffuse and normal. Its other slots come from FO4.
        let paths = ["TX00", "TX01"].map(|sig| {
            regen_core::DataPath::new(field_strings(&txst, sig, interner).next()?).ok().map(|p| p.to_string())
        });
        Some((index, paths))
    }).collect()
}

/// `anim` is the run's facial animation tris and the NPC's source head tri, which brows and facial
/// hair follow. `scalp` sets hair on FO4's head ([`ScalpFit`]), `beard` a beard on
/// its wearer's ([`BeardFit`]). `name` is the part's EditorID, NIF and shape name; its Hat cut takes `{name}_Hat`.
pub(super) fn convert_part(
    source: &Record,
    name: &str,
    target_key: FormKey,
    hat_key: Option<FormKey>,
    race: RaceClass,
    reference_spec: &HeadPartSpec,
    frame: Option<&HeadFrame>,
    scalp: Option<&ScalpFit>,
    beard: Option<&BeardFit>,
    morph: Option<&[f32]>,
    source_roots: &[&Path],
    target_extracted: &Path,
    mod_path: &Path,
    interner: &StringInterner,
    inputs: &SharedFaceInputs,
    anim: Option<(&anim_tri::AnimTris, &Path)>,
    use_beard_textures: bool,
    palette: Option<&str>,
) -> Result<(FacePartAsset, Vec<Record>), ConversionError> {
    let source_model = source
        .fields
        .iter()
        .find_map(|field| {
            if field.sig.0 != *b"MODL" {
                return None;
            }
            match field.value {
                FieldValue::String(value) => interner.resolve(value),
                _ => None,
            }
        })
        .ok_or_else(|| ConversionError::InvalidData("legacy head part has no model".to_string()))?;
    let model = source_model.replace('\\', "/");
    let model = model
        .strip_prefix("Meshes/")
        .or_else(|| model.strip_prefix("meshes/"))
        .unwrap_or(&model);
    let kind = part_kind(source, interner);
    let icon = (source.sig.0 == *b"HAIR").then(|| field_strings(source, "ICON", interner).next()).flatten();
    let source_path = source_file(source_roots, Path::new("Meshes").join(model));
    let prepared = inputs.prepared.get((PathBuf::from(source_model), icon.map(str::to_string)), || {
        let mut nif = NifFile::load(source_path.clone())
            .map_err(|error| ConversionError::context(format!("load legacy head part {source_model}: {error}"), error))?;
        // Before the ICON override: an Oblivion texture set is built from its NiTexturingProperty.
        nif_core_native::convert_file::adopt_oblivion_face_materials(&mut nif)
            .map_err(|error| ConversionError::InvalidData(format!("{source_model}: {error}")))?;
        if let Some(icon) = icon {
            apply_hair_texture_override(&mut nif, icon, source_roots);
        }
        if nif_core_native::convert_file::prepare_legacy_face_part_for_fo4(&mut nif) == 0 {
            return Err(ConversionError::InvalidData(format!("no convertible geometry in {source_model}")));
        }
        Ok(nif)
    });
    let mut source_nif = prepared.as_ref().clone()?;
    let reference = inputs.nif(target_extracted.join(&reference_spec.model_path));
    let reference = reference
        .as_ref()
        .as_ref()
        .map_err(|error| ConversionError::context(format!("load head-part skin reference: {error}"), error.clone()))?;
    let schema = nif_core_native::schema::NifSchema::from_generated();
    let mut shapes = source_nif
        .blocks
        .iter()
        .filter(|block| {
            schema.is_subtype_of(&block.type_name, "BSTriShape")
                && matches!(block.get_field("Vertex Data"), Some(NifValue::Array(_)))
        })
        .map(|block| block.block_id)
        .collect::<Vec<_>>();
    let (hat, no_hat): (Vec<usize>, Vec<usize>) = shapes.iter().copied().partition(|id| {
        matches!(source_nif.blocks[*id].get_field("Name"), Some(NifValue::String(name)) if name.eq_ignore_ascii_case("Hat"))
    });
    let split = !no_hat.is_empty();
    if split {
        shapes = no_hat;
    }
    // FNV/FO3 hair is a NoHat shell plus a short Hat cut. The shell hides under Hair Top (`hide_under_hair_top`) and the Hat cut, an extra part
    // without segments, stays: without it a converted NPC is bald under a brimmed hat.
    let hat = if kind == HDPT_TYPE_HAIR && hat_key.is_some() && split { hat } else { Vec::new() };
    if shapes.is_empty() {
        return Err(ConversionError::InvalidData(format!("no head-part geometry in {source_model}")));
    }
    // The engine morphs the shape named after the HDPT, the first one.
    let first_shape = shapes[0];
    let plugin = interner
        .resolve(target_key.plugin)
        .ok_or(ConversionError::InvalidData("unresolved output plugin".into()))?;
    let namespace = Path::new(plugin)
        .file_stem()
        .and_then(|name| name.to_str())
        .ok_or(ConversionError::InvalidData("invalid output plugin".into()))?;
    let mut beard_slots = HashMap::new();
    if use_beard_textures && let Some(rows) = inputs.beard_textures.get(&source.form_key) {
        let shapes = source_nif.blocks.iter().filter(|b| b.type_name.ends_with("TriShape") || b.type_name.ends_with("TriStrips"));
        for (ordinal, shape) in shapes.enumerate() {
            if let Some(slots) = rows.get(&(ordinal as u32)) {
                beard_slots.insert(shape.block_id, slots);
            }
        }
    }
    if beard_slots.is_empty() {
        copy_textures(&mut source_nif, source_roots, mod_path, namespace, true)?;
    }
    for shape in shapes.iter().chain(&hat) {
        if let Some(coefficients) = morph {
            apply_part_facegen_morph(&mut source_nif, *shape, &source_path, coefficients, false, inputs);
        }
        nif_core_native::processors::bake_shape_hierarchy_transform(&mut source_nif, *shape)?;
        // Parts ride the converted FNV head, which takes the same frame.
        if let Some(frame) = frame {
            transform_shape_vertices(&mut source_nif, *shape, |vertex| apply_head_frame(frame, vertex));
        }
    }
    if let Some(beard) = beard {
        let (ids, shells) = part_shells(&source_nif, &shapes);
        for (shape, shell) in ids.into_iter().zip(&shells) {
            let mut placed = beard.place_shell(shell).into_iter();
            transform_shape_vertices(&mut source_nif, shape, |vertex| placed.next().unwrap_or(vertex));
        }
    }
    // The NoHat shells and the Hat cut each fit as one part: which shell is outermost is judged across its shapes.
    for group in [&shapes, &hat] {
        let Some(scalp) = scalp else { break };
        let (ids, shells) = part_shells(&source_nif, group);
        for (shape, fitted) in ids.into_iter().zip(scalp.fit_shells(&shells)) {
            let mut fitted = fitted.into_iter();
            transform_shape_vertices(&mut source_nif, shape, |vertex| fitted.next().unwrap_or(vertex));
        }
    }
    if let Some(scalp) = scalp
        && !hat.is_empty()
    {
        let (_, hair) = part_shells(&source_nif, &shapes);
        let (ids, cut) = part_shells(&source_nif, &hat);
        for (shape, tucked) in ids.into_iter().zip(scalp.tuck_under(&hair, &cut)) {
            let mut tucked = tucked.into_iter();
            transform_shape_vertices(&mut source_nif, shape, |vertex| tucked.next().unwrap_or(vertex));
        }
    }
    let reference_shape = reference
        .blocks
        .iter()
        .find(|block| schema.is_subtype_of(&block.type_name, "BSTriShape"))
        .map(|block| block.block_id)
        .ok_or(ConversionError::InvalidData("head-part reference has no shape".into()))?;
    // Vanilla child hair skins to `Head_skin`, not `HEAD`.
    let has_head = reference.blocks.iter().any(|block| matches!(block.get_field("Name"), Some(NifValue::String(name)) if name.eq_ignore_ascii_case("HEAD")));
    let head_bone = if has_head { "HEAD" } else { "Head_skin" };
    // FNV/FO3 hair and beards are full alpha shells; blended FO4 decal materials render low-alpha texels as a
    // see-through film, so shells take a 1-bit alpha-tested material. Brows stay decals like vanilla.
    let material_reference = match kind {
        HDPT_TYPE_HAIR => Some(HAIR_MATERIAL_REFERENCE),
        HDPT_TYPE_FACIAL_HAIR => Some(BEARD_MATERIAL_REFERENCE),
        _ => None,
    };
    let hair_material = material_reference.map(|path| inputs.nif(target_extracted.join(path)));
    let hair_material = match &hair_material {
        Some(nif) => Some(nif.as_ref().as_ref().map_err(|error| {
            ConversionError::context(format!("load hair material reference: {error}"), error.clone())
        })?),
        None => None,
    };
    let (material, material_shape) = match hair_material {
        Some(nif) => (
            nif,
            nif.blocks
                .iter()
                .find(|block| schema.is_subtype_of(&block.type_name, "BSTriShape"))
                .map(|block| block.block_id)
                .ok_or(ConversionError::InvalidData("hair material reference has no shape".into()))?,
        ),
        None => (reference, reference_shape),
    };
    let assemble = |parts: &[usize], name: &str, under_hat: bool| -> Result<(NifFile, Vec<usize>, String), ConversionError> {
        let mut output = reference.clone();
        remove_shapes_with_properties(&mut output, &schema);
        let root = output
            .header
            .footer_roots
            .first()
            .copied()
            .filter(|id| *id >= 0)
            .ok_or(ConversionError::InvalidData("head-part reference has no root".into()))? as usize;
        output.blocks[root].set_field("Name", NifValue::String("BSFaceGenNiNodeSkinned".into()));
        let mut shape_ids = Vec::new();
        for (index, source_shape) in parts.iter().copied().enumerate() {
            let shape_name = if index == 0 { name.to_string() } else { format!("{name}:{index}") };
            let copied = append_face_part_shape(&mut output, &source_nif, source_shape, root, &shape_name)?;
            // Each appended shape owns its texture set, even when two source shapes shared one.
            if !beard_slots.is_empty() && let Some(set) = shape_texture_set(&output, copied)
                && let Some(NifValue::Array(slots)) = output.blocks[set].get_field_mut("Textures")
            {
                if let Some(overrides) = beard_slots.get(&source_shape) {
                    for (slot, path) in slots.iter_mut().zip(overrides.iter()) {
                        if let Some(path) = path {
                            *slot = NifValue::String(path.clone());
                        }
                    }
                }
                copy_texture_slots(slots, source_roots, mod_path, namespace, true)?;
            }
            if kind == HDPT_TYPE_HAIR {
                nif_core_native::skin::rig_facegen_shape_rigid_to_bone(&mut output, copied, reference, head_bone)?;
            } else {
                nif_core_native::skin::rig_facegen_shape_from_reference(&mut output, copied, reference)?;
            }
            shape_ids.push(copied);
        }
        nif_core_native::convert_file::finalize_assembled_facegeom_for_fo4(&mut output);
        for shape in &shape_ids {
            mirror_reference_material(&mut output, *shape, material, material_shape)?;
            if kind == HDPT_TYPE_HAIR {
                use_anisotropic_hair_highlight(&mut output, *shape, LEGACY_HAIR_SPECULAR_STRENGTH);
            }
            if !under_hat {
                hide_under_hair_top(&mut output.blocks[*shape]);
            }
            if let Some(palette) = palette
                && let Some(set) = shape_texture_set(&output, *shape)
                && let Some(NifValue::Array(slots)) = output.blocks[set].get_field_mut("Textures")
                && let Some(slot) = slots.get_mut(PALETTE_SLOT)
            {
                *slot = NifValue::String(format!("textures\\{}", palette.replace('/', "\\")));
            }
        }
        let relative = format!("{namespace}/HeadParts/{name}.nif");
        let path = mod_path.join("data/Meshes").join(&relative);
        std::fs::create_dir_all(path.parent().ok_or(ConversionError::InvalidData("head-part output has no parent".into()))?).map_err(ConversionError::external)?;
        write_facebones_variant(&output, &shape_ids, race, target_extracted, &path.with_file_name(format!("{name}_faceBones.nif")), inputs)?;
        output.save(Some(path)).map_err(ConversionError::external)?;
        Ok((output, shape_ids, relative))
    };
    let (output, shape_ids, relative) = assemble(&shapes, name, hat.is_empty())?;
    let mut record = head_part_record(target_key, name, &relative, race, kind, interner);
    let (mut extra, mut extra_record) = (None, None);
    if let Some(hat_key) = hat_key.filter(|_| !hat.is_empty()) {
        let hat_name = format!("{name}_Hat");
        let (nif, shape_ids, relative) = assemble(&hat, &hat_name, true)?;
        let mut hat_record = head_part_record(hat_key, &hat_name, &relative, race, HDPT_TYPE_MISC, interner);
        for field in hat_record.fields.iter_mut().filter(|field| field.sig.0 == *b"DATA") {
            if let FieldValue::Uint(flags) = &mut field.value {
                *flags = (*flags & !HDPT_FLAG_USE_SOLID_TINT) | HDPT_FLAG_IS_EXTRA_PART;
            }
        }
        let at = record.fields.iter().position(|field| field.sig.0 == *b"PNAM").map_or(record.fields.len(), |i| i + 1);
        record.fields.insert(at, FieldEntry { sig: SubrecordSig(*b"HNAM"), value: FieldValue::FormKey(hat_key) });
        let spec = HeadPartSpec { plugin: plugin.to_string(), local: hat_key.local, model_path: format!("Meshes/{relative}"), source_model_path: None, shape_name: hat_name };
        extra = Some(Arc::new(FacePartAsset { spec, nif, shape_ids, skin_reference: None, color_index: None, extra: None }));
        extra_record = Some(hat_record);
    }
    // Vanilla facial hair moves with the face through its Tri part; hair has none.
    if kind != HDPT_TYPE_HAIR && let Some((tris, head_tri)) = anim {
        let stem = Path::new(model).file_stem().and_then(|stem| stem.to_str()).unwrap_or("part").to_ascii_lowercase();
        let source_tri = source_file(source_roots, Path::new("Meshes").join(model).with_extension("tri"));
        let mesh = || {
            let mut nif = prepared.as_ref().as_ref().ok()?.clone();
            nif_core_native::processors::bake_shape_hierarchy_transform(&mut nif, first_shape).ok()?;
            let mut positions = Vec::new();
            transform_shape_vertices(&mut nif, first_shape, |vertex| {
                positions.push(vertex);
                vertex
            });
            let triangles = nif_triangles(nif.blocks[first_shape].get_field("Triangles"));
            Some((positions, triangles.into_iter().map(|t| t.map(|v| v as i32)).collect()))
        };
        let fo4_head = anim_tri::fo4_head_tri(target_extracted, race.is_female());
        let delta_scale = frame.map_or([1.0; 3], |frame| frame.map(|axis| axis[0]));
        if let Some(tri) = tris.face_part(head_tri, &fo4_head, delta_scale, &stem, Some(&source_tri), mesh) {
            anim_tri::add_tri_part(&mut record, &tri, interner);
        }
    }
    Ok((
        FacePartAsset {
            spec: HeadPartSpec {
                plugin: plugin.to_string(),
                local: target_key.local,
                model_path: format!("Meshes/{relative}"),
                source_model_path: None,
                shape_name: name.to_string(),
            },
            nif: output,
            shape_ids,
            skin_reference: None,
            color_index: None,
            extra,
        },
        std::iter::once(record).chain(extra_record).collect(),
    ))
}

/// Puts all of a hair shape in a sub-segment of Hair Top. `TESObjectREFR::FixDisplayedHeadParts` hides a hair for each worn slot, Hair Top (30) and then
/// Hair Long (31): in a shape without the slot's sub-segment the whole shape, which the free one of the two then shows again.
fn hide_under_hair_top(shape: &mut NifBlock) {
    use nif_core_native::operations::access::structure;
    const HAIR_TOP: u64 = 30;
    const NONE: u64 = 0xFFFF_FFFF;
    let head_bone = u64::from(materials_native::cdb::bethesda_crc32(b"head"));
    let count = nif_triangles(shape.get_field("Triangles")).len() as u64;
    let segment = |count: u64, children: Vec<NifValue>| {
        structure([
            ("Start Index", NifValue::UInt(0)),
            ("Num Primitives", NifValue::UInt(count)),
            ("Parent Array Index", NifValue::UInt(NONE)),
            ("Num Sub Segments", NifValue::UInt(children.len() as u64)),
            ("Sub Segment", NifValue::Array(children)),
        ])
    };
    let all = structure([
        ("Start Index", NifValue::UInt(0)),
        ("Num Primitives", NifValue::UInt(count)),
        ("Parent Array Index", NifValue::UInt(1)),
        ("Unused", NifValue::UInt(0)),
    ]);
    let shared = [(0, NONE), (1, NONE), (HAIR_TOP, head_bone)].map(|(user, bone)| {
        structure([
            ("User Index", NifValue::UInt(user)),
            ("Bone ID", NifValue::UInt(bone)),
            ("Num Cut Offsets", NifValue::UInt(0)),
            ("Cut Offsets", NifValue::Array(Vec::new())),
        ])
    });
    let (segments, total) = (NifValue::UInt(2), NifValue::UInt(shared.len() as u64));
    shape.set_field("Num Primitives", NifValue::UInt(count));
    shape.set_field("Num Segments", segments.clone());
    shape.set_field("Total Segments", total.clone());
    shape.set_field("Segment", NifValue::Array(vec![segment(0, Vec::new()), segment(count, vec![all])]));
    shape.set_field(
        "Segment Data",
        structure([
            ("Num Segments", segments),
            ("Total Segments", total),
            ("Segment Starts", NifValue::Array(vec![NifValue::UInt(0), NifValue::UInt(1)])),
            ("Per Segment Data", NifValue::Array(shared.to_vec())),
            ("SSF File", NifValue::String(String::new())),
        ]),
    );
}

/// Morphs a head part with the NPC's FaceGen coefficients through the part's own EGM (`<model>.egm`, or
/// `<model><shape>.egm` for the Hat/NoHat hair shells). A missing or mismatched EGM leaves the shape as authored.
/// Face models (head, eyes, mouth) pair with a TRI whose modifier vertices follow the NIF's; their EGMs cover those too (`tri_tail`).
fn apply_part_facegen_morph(nif: &mut NifFile, shape: usize, model: &Path, coefficients: &[f32], tri_tail: bool, inputs: &SharedFaceInputs) {
    let shape_name = match nif.blocks[shape].get_field("Name") {
        Some(NifValue::String(name)) => name.clone(),
        _ => String::new(),
    };
    let stem = model.with_extension("");
    let mut vertices = Vec::new();
    transform_shape_vertices(nif, shape, |vertex| {
        vertices.push(vertex);
        vertex
    });
    let candidates = [format!("{}{shape_name}.egm", stem.display()), format!("{}.egm", stem.display())];
    let Some((count, verts, egm)) = candidates.iter().find_map(|path| {
        let egm = inputs.egms.get(PathBuf::from(path), || parse_egm_basis(Path::new(path)).ok());
        let (count, verts, _) = egm.as_ref().as_ref()?;
        let fits = *verts == vertices.len() || (tri_tail && *verts > vertices.len());
        (fits && *count == coefficients.len()).then_some((*count, *verts, egm.clone()))
    }) else {
        return;
    };
    // The engine adds EGM deltas to the NIF's own vertices, not the TRI neutral (which drifts), and leaves normals and tangents as authored.
    let mut padded = vertices.clone();
    padded.resize(verts, [0.0; 3]);
    let Some((_, _, basis)) = egm.as_ref() else { return };
    let Ok(mut morphed) = reconstruct_fnv_face_from_basis(&padded, count, verts, basis, coefficients) else { return };
    morphed.truncate(vertices.len());
    let mut morphed = morphed.into_iter();
    transform_shape_vertices(nif, shape, |vertex| morphed.next().unwrap_or(vertex));
}

/// FNV/FO3 RACE face-part slots (INDX under NAM0's MNAM/FNAM), their part suffix, and the FO4 HDPT type each becomes
/// (1 Face, 2 Eyes, 8 Teeth, 9 HeadRear, 0 Misc). The engine looks head parts up by type, so ears, the second eye and extra mouth pieces are Misc.
/// On load it gives an NPC the FO4 race's own part of each of types 1-4, 6, 8 and 9 it has none of (`TESNPC::InitItemImpl`). The FNV/FO3 head is closed,
/// and FO4's rear head stands around it as an orange cap; the tongue, which every race has, takes that type to keep it out.
pub(super) const FACE_SLOTS: [(u64, &str, u64); 8] = [
    (0, "Head", 1),
    (1, "Ears", 0),
    (6, "EyeLeft", 2),
    (7, "EyeRight", 0),
    (2, "Mouth", 8),
    (3, "TeethLower", 0),
    (4, "TeethUpper", 0),
    (5, "Tongue", 9),
];

#[derive(Clone, Debug)]
pub(super) struct FaceModel {
    pub index: u64,
    pub model: String,
    pub icon: Option<String>,
}

pub(super) fn race_face_models(race: &Record, female: bool, interner: &StringInterner) -> Vec<FaceModel> {
    let mut models = Vec::<FaceModel>::new();
    let (mut in_head, mut section_female, mut index) = (false, None, None);
    for field in race.fields.iter() {
        match field.sig.as_str() {
            "NAM0" => in_head = true,
            "NAM1" => break,
            "MNAM" => section_female = Some(false),
            "FNAM" => section_female = Some(true),
            "INDX" => {
                let raw = match &field.value {
                    FieldValue::Uint(value) => Some(*value),
                    FieldValue::Int(value) => u64::try_from(*value).ok(),
                    FieldValue::Bytes(bytes) if bytes.len() == 4 => Some(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as u64),
                    _ => None,
                };
                // An index before any MNAM/FNAM is TES4's one face list for both sexes.
                index = if in_head && section_female.is_none() { raw.and_then(|raw| tes4_face_index(raw, female)) } else { raw };
            }
            sig @ ("MODL" | "ICON") if in_head && section_female.is_none_or(|section| section == female) => {
                let (Some(index), FieldValue::String(value)) = (index, &field.value) else { continue };
                let Some(value) = interner.resolve(*value) else { continue };
                let at = match models.iter().position(|model| model.index == index) {
                    Some(at) => at,
                    None => {
                        models.push(FaceModel { index, model: String::new(), icon: None });
                        models.len() - 1
                    }
                };
                if sig == "MODL" {
                    models[at].model = value.to_string();
                } else {
                    models[at].icon = Some(value.to_string());
                }
            }
            _ => {}
        }
    }
    models.retain(|model| !model.model.is_empty() && FACE_SLOTS.iter().any(|slot| slot.0 == model.index));
    models.sort_by_key(|model| FACE_SLOTS.iter().position(|slot| slot.0 == model.index));
    models
}

/// TES4 face data (0 head, 1/2 male/female ears, 3 mouth, 4/5 lower/upper teeth, 6 tongue, 7/8 left/right eye)
/// in the FNV/FO3 numbering [`FACE_SLOTS`] uses.
fn tes4_face_index(index: u64, female: bool) -> Option<u64> {
    match index {
        0 => Some(0),
        1 => (!female).then_some(1),
        2 => female.then_some(1),
        3..=8 => Some(index - 1),
        _ => None,
    }
}

pub(super) fn face_slot(index: u64) -> Option<usize> {
    FACE_SLOTS.iter().position(|slot| slot.0 == index)
}

/// FaceGeom shape names are the head parts' EditorIDs.
pub(super) fn face_part_eid(npc_eid: &str, formid_hex: &str, slot: usize) -> String {
    let stem = if npc_eid.is_empty() { formid_hex } else { npc_eid };
    format!("{stem}Face{}", FACE_SLOTS[slot].1)
}

/// `Actors/Character/FaceParts/<plugin>/<id>_<suffix>.nif` under `meshes/`.
pub(super) fn face_part_relpath(output_plugin_name: &str, formid_hex: &str, slot: usize) -> String {
    format!("Actors/Character/FaceParts/{output_plugin_name}/{formid_hex}_{}.nif", FACE_SLOTS[slot].1)
}

pub(super) struct FaceShape {
    pub index: u64,
    pub nif: NifFile,
    pub shape: usize,
}

/// The translation of a model's first skin's overall Skin Transform (NiSkinData).
pub(super) fn skin_translation(nif: &NifFile) -> Option<[f32; 3]> {
    let at = |value: Option<&NifValue>| match value {
        Some(NifValue::Ref(index)) if *index >= 0 => nif.blocks.get(*index as usize),
        _ => None,
    };
    let data = nif.blocks.iter().find_map(|block| at(at(block.get_field("Skin Instance"))?.get_field("Data")))?;
    let Some(NifValue::Struct(transform)) = data.get_field("Skin Transform") else { return None };
    match transform.get("Translation")? {
        NifValue::Vec3(translation) => Some(*translation),
        NifValue::Struct(translation) => Some(["x", "y", "z"].map(|axis| match translation.get(axis) {
            Some(NifValue::Float(value)) => *value as f32,
            _ => 0.0,
        })),
        _ => None,
    }
}

/// FaceGen models carry the head bone's offset in their skin and sit around the origin. One authored in body space (identity
/// skin) moves there by the race head's offset; left up there it floated above the FO4 head and took no head motion.
pub(super) fn move_body_space_model_to_facegen(nif: &mut NifFile, own_skin: Option<[f32; 3]>, facegen_origin: Option<[f32; 3]>) {
    let length = |v: [f32; 3]| (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    let Some(origin) = facegen_origin.filter(|origin| length(*origin) > 1.0) else { return };
    if own_skin.is_some_and(|skin| length(skin) > 1.0) {
        return;
    }
    let schema = nif_core_native::schema::NifSchema::from_generated();
    let shapes: Vec<usize> = nif
        .blocks
        .iter()
        .filter(|block| schema.is_subtype_of(&block.type_name, "BSTriShape") && matches!(block.get_field("Vertex Data"), Some(NifValue::Array(_))))
        .map(|block| block.block_id)
        .collect();
    let positions: Vec<[f32; 3]> =
        shapes.iter().flat_map(|shape| nif_core_native::operations::access::vertex_positions(&nif.blocks[*shape]).unwrap_or_default()).collect();
    if positions.is_empty() {
        return;
    }
    let centroid: [f32; 3] = std::array::from_fn(|axis| positions.iter().map(|p| p[axis]).sum::<f32>() / positions.len() as f32);
    if length(centroid) < 0.5 * length(origin) {
        return;
    }
    for shape in shapes {
        transform_shape_vertices(nif, shape, |v| std::array::from_fn(|axis| v[axis] + origin[axis]));
    }
}

/// A FaceGen model's first shape in FaceGen space (raw vertex data) and in the vertex order the baked
/// face part keeps: the same geometry steps as [`legacy_face_shapes`] (skin dropped, then prepared).
pub(super) fn facegen_model_mesh(path: &Path, facegen_origin: Option<[f32; 3]>) -> Option<anim_tri::Mesh> {
    let mut nif = NifFile::load(path.to_path_buf()).ok()?;
    nif_core_native::convert_file::adopt_oblivion_face_materials(&mut nif).ok()?;
    let own_skin = skin_translation(&nif);
    for block in &mut nif.blocks {
        if block.get_field("Skin Instance").is_some() {
            block.set_field("Skin Instance", NifValue::Ref(-1));
        }
    }
    if nif_core_native::convert_file::prepare_legacy_face_part_for_fo4(&mut nif) == 0 {
        return None;
    }
    move_body_space_model_to_facegen(&mut nif, own_skin, facegen_origin);
    let schema = nif_core_native::schema::NifSchema::from_generated();
    let shape = nif.blocks.iter().find(|block| {
        schema.is_subtype_of(&block.type_name, "BSTriShape") && matches!(block.get_field("Vertex Data"), Some(NifValue::Array(_)))
    })?;
    let positions = nif_core_native::operations::access::vertex_positions(shape)?;
    let triangles = nif_triangles(shape.get_field("Triangles")).into_iter().map(|t| t.map(|v| v as i32)).collect();
    Some((positions, triangles))
}

/// The NPC's own FNV/FO3 face: the race's head, eyes, mouth, teeth and tongue models, each morphed through its EGM and put in
/// the FO4 head frame, with the head's neck opening welded onto the FO4 neck seam the body meets.
pub(super) fn legacy_face_shapes(
    models: &[FaceModel],
    eye_icon: Option<&str>,
    coefficients: &[f32],
    frame: &HeadFrame,
    neck_seam: &[[f32; 3]],
    facegen_origin: Option<[f32; 3]>,
    source_roots: &[&Path],
    mod_path: &Path,
    namespace: &str,
    inputs: &SharedFaceInputs,
) -> Result<Vec<FaceShape>, ConversionError> {
    let schema = nif_core_native::schema::NifSchema::from_generated();
    let mut out = Vec::new();
    for face_model in models {
        let relative = face_model.model.replace('\\', "/");
        let relative = relative.strip_prefix("Meshes/").or_else(|| relative.strip_prefix("meshes/")).unwrap_or(&relative);
        let path = source_file(source_roots, Path::new("Meshes").join(relative));
        let icon = matches!(face_model.index, 6 | 7).then_some(eye_icon).flatten().or(face_model.icon.as_deref());
        let prepared = inputs.faces.get((path.clone(), icon.map(str::to_string)), || {
            let mut nif = NifFile::load(path.clone())
                .map_err(|error| ConversionError::context(format!("load FaceGen model {relative}: {error}"), error))?;
            nif_core_native::convert_file::adopt_oblivion_face_materials(&mut nif)
                .map_err(|error| ConversionError::InvalidData(format!("{relative}: {error}")))?;
            if let Some(icon) = icon {
                apply_hair_texture_override(&mut nif, icon, source_roots);
            }
            // FaceGen heads are skinned to Bip01 Head; the shapes are re-rigged from the FO4 head.
            let own_skin = skin_translation(&nif);
            for block in &mut nif.blocks {
                if block.get_field("Skin Instance").is_some() {
                    block.set_field("Skin Instance", NifValue::Ref(-1));
                }
            }
            if nif_core_native::convert_file::prepare_legacy_face_part_for_fo4(&mut nif) == 0 {
                return Err(ConversionError::InvalidData(format!("no convertible geometry in {relative}")));
            }
            // shortcut: the memo keeps the first race's origin; the FNV male and female heads share one (z -112.84).
            move_body_space_model_to_facegen(&mut nif, own_skin, facegen_origin);
            copy_textures(&mut nif, source_roots, mod_path, namespace, false)?;
            Ok(nif)
        });
        let mut nif = prepared.as_ref().clone()?;
        let shapes = nif
            .blocks
            .iter()
            .filter(|block| {
                schema.is_subtype_of(&block.type_name, "BSTriShape") && matches!(block.get_field("Vertex Data"), Some(NifValue::Array(_)))
            })
            .map(|block| block.block_id)
            .collect::<Vec<_>>();
        for shape in shapes {
            apply_part_facegen_morph(&mut nif, shape, &path, coefficients, true, inputs);
            // FaceGen space is the raw vertex data (the TRI and EGM pair with it), without the shape's translation or bone-attach rotations.
            let block = &mut nif.blocks[shape];
            block.set_field("Translation", NifValue::Vec3([0.0; 3]));
            block.set_field("Rotation", identity_rotation());
            block.set_field("Scale", NifValue::Float(1.0));
            transform_shape_vertices(&mut nif, shape, |vertex| apply_head_frame(frame, vertex));
            if face_model.index == 0 {
                conform_neck_ring(&mut nif, shape, neck_seam);
            }
            out.push(FaceShape { index: face_model.index, nif: nif.clone(), shape });
        }
    }
    Ok(out)
}

fn identity_rotation() -> NifValue {
    NifValue::Struct(
        [("m11", 1.0), ("m21", 0.0), ("m31", 0.0), ("m12", 0.0), ("m22", 1.0), ("m32", 0.0), ("m13", 0.0), ("m23", 0.0), ("m33", 1.0)]
            .into_iter()
            .map(|(key, value)| (key.to_string(), NifValue::Float(value)))
            .collect(),
    )
}

/// Vertices this far from the neck opening follow it partly (smoothstep), as outfit collars do.
const NECK_FALLOFF: f32 = 6.0;

/// Indices of the lowest open loop, positions welded so UV seams are not borders.
pub(super) fn neck_ring(positions: &[[f32; 3]], triangles: &[[usize; 3]]) -> Vec<usize> {
    let mut first = HashMap::<[i64; 3], usize>::new();
    let canon = positions
        .iter()
        .enumerate()
        .map(|(i, p)| *first.entry(p.map(|c| (c * 1000.0).round() as i64)).or_insert(i))
        .collect::<Vec<_>>();
    let mut edges = HashMap::<(usize, usize), u32>::new();
    for t in triangles.iter().filter(|t| t.iter().all(|i| *i < positions.len())) {
        let t = t.map(|v| canon[v]);
        for (a, b) in [(t[0], t[1]), (t[1], t[2]), (t[2], t[0])] {
            *edges.entry((a.min(b), a.max(b))).or_default() += 1;
        }
    }
    let mut adjacent = HashMap::<usize, Vec<usize>>::new();
    for ((a, b), _) in edges.into_iter().filter(|(_, n)| *n == 1) {
        adjacent.entry(a).or_default().push(b);
        adjacent.entry(b).or_default().push(a);
    }
    let mut starts = adjacent.keys().copied().collect::<Vec<_>>();
    starts.sort_unstable();
    let (mut seen, mut lowest) = (HashSet::new(), None::<(f32, HashSet<usize>)>);
    for start in starts {
        if !seen.insert(start) {
            continue;
        }
        let (mut component, mut pending) = (HashSet::from([start]), vec![start]);
        while let Some(v) = pending.pop() {
            for &n in &adjacent[&v] {
                if seen.insert(n) {
                    component.insert(n);
                    pending.push(n);
                }
            }
        }
        let z = component.iter().map(|&v| positions[v][2]).sum::<f32>() / component.len() as f32;
        if lowest.as_ref().is_none_or(|(low, _)| z < *low) {
            lowest = Some((z, component));
        }
    }
    let Some((_, ring)) = lowest else { return Vec::new() };
    (0..positions.len()).filter(|v| ring.contains(&canon[*v])).collect()
}

/// Vertices of different head meshes this close are one point.
const MESH_JOIN: f32 = 0.02;

/// The FO4 face + rear head's neck opening, ordered around the neck: the seam vanilla bodies meet.
pub(super) fn neck_seam(meshes: &[HeadMesh]) -> Vec<[f32; 3]> {
    let (mut positions, mut triangles) = (Vec::new(), Vec::new());
    for (vertices, mesh_triangles) in meshes {
        let offset = positions.len();
        triangles.extend(mesh_triangles.iter().map(|t| t.map(|v| v + offset)));
        // Face and rear heads can meet up to 0.008 apart (half floats): unwelded, the mouth becomes the lowest open loop.
        let joined = vertices.iter().map(|&p| positions[..offset].iter().copied().find(|&q| length(sub(p, q)) < MESH_JOIN).unwrap_or(p)).collect::<Vec<_>>();
        positions.extend(joined);
    }
    let mut seam = neck_ring(&positions, &triangles).into_iter().map(|v| positions[v]).collect::<Vec<_>>();
    seam.dedup_by(|a, b| length(sub(*a, *b)) < 1e-3);
    let centre = seam.iter().fold([0.0f32; 3], |acc, p| std::array::from_fn(|a| acc[a] + p[a] / seam.len() as f32));
    seam.sort_by(|a, b| (a[1] - centre[1]).atan2(a[0] - centre[0]).total_cmp(&(b[1] - centre[1]).atan2(b[0] - centre[0])));
    seam
}

pub(super) fn closest_on_seam(p: [f32; 3], seam: &[[f32; 3]]) -> [f32; 3] {
    (0..seam.len())
        .map(|i| {
            let (a, b) = (seam[i], seam[(i + 1) % seam.len()]);
            let ab = sub(b, a);
            let t = (dot(sub(p, a), ab) / dot(ab, ab).max(1e-12)).clamp(0.0, 1.0);
            std::array::from_fn(|axis| a[axis] + ab[axis] * t)
        })
        .min_by(|a, b| length(sub(*a, p)).total_cmp(&length(sub(*b, p))))
        .unwrap_or(p)
}

/// Where each ring point welds: an order-preserving cyclic match puts min(ring, seam) of the ring's distinct positions on
/// seam corners (least squared travel); the rest land on the seam edge between their matched neighbours. Snapping each point
/// to its own closest seam point cuts across corners at the sparse back of the neck ring.
fn ring_weld_targets(points: &[[f32; 3]], seam: &[[f32; 3]]) -> Vec<[f32; 3]> {
    let mut unique = Vec::<[f32; 3]>::new();
    let slot = points
        .iter()
        .map(|p| unique.iter().position(|u| length(sub(*u, *p)) < 1e-3).unwrap_or_else(|| {
            unique.push(*p);
            unique.len() - 1
        }))
        .collect::<Vec<_>>();
    let centre = seam.iter().fold([0.0f32; 3], |acc, p| std::array::from_fn(|a| acc[a] + p[a] / seam.len() as f32));
    let angle = |p: &[f32; 3]| (p[1] - centre[1]).atan2(p[0] - centre[0]);
    let mut order = (0..unique.len()).collect::<Vec<_>>();
    order.sort_by(|a, b| angle(&unique[*a]).total_cmp(&angle(&unique[*b])));
    let (n, m) = (order.len(), seam.len());
    // step[i][j]: 0 pairs ring point i with corner j, 1 leaves the ring point between corners, 2 skips the corner.
    let mut best: Option<(f32, usize, Vec<Vec<u8>>)> = None;
    for rotation in 0..m {
        let (mut cost, mut step) = (vec![vec![f32::INFINITY; m + 1]; n + 1], vec![vec![0u8; m + 1]; n + 1]);
        cost[0][0] = 0.0;
        for i in 0..=n {
            for j in 0..=m {
                let here = cost[i][j];
                let mut relax = |(ti, tj): (usize, usize), add: f32, kind: u8| {
                    if here + add < cost[ti][tj] {
                        cost[ti][tj] = here + add;
                        step[ti][tj] = kind;
                    }
                };
                if i < n && j < m {
                    let d = sub(unique[order[i]], seam[(rotation + j) % m]);
                    relax((i + 1, j + 1), dot(d, d), 0);
                }
                if i < n && n > m {
                    relax((i + 1, j), 0.0, 1);
                }
                if j < m && n < m {
                    relax((i, j + 1), 0.0, 2);
                }
            }
        }
        if best.as_ref().is_none_or(|(total, _, _)| cost[n][m] < *total) {
            best = Some((cost[n][m], rotation, step));
        }
    }
    let Some((_, rotation, step)) = best else { return points.to_vec() };
    let mut corner = vec![None; n];
    let (mut i, mut j) = (n, m);
    while i > 0 || j > 0 {
        match step[i][j] {
            0 => {
                corner[i - 1] = Some((rotation + j - 1) % m);
                (i, j) = (i - 1, j - 1);
            }
            1 => i -= 1,
            _ => j -= 1,
        }
    }
    let mut target = vec![[0.0f32; 3]; unique.len()];
    for (k, &u) in order.iter().enumerate() {
        target[u] = match corner[k] {
            Some(c) => seam[c],
            None => {
                let matched = |k: usize| corner[k % n];
                let before = (1..n).find_map(|back| matched(k + n - back)).unwrap_or(0);
                let after = (1..n).find_map(|ahead| matched(k + ahead)).unwrap_or(0);
                closest_on_seam(unique[u], &[seam[before], seam[after]])
            }
        };
    }
    slot.into_iter().map(|s| target[s]).collect()
}

/// Distance to the nearest anchor and the anchors' deltas blended by inverse squared distance (the nearest alone steps at boundaries).
fn blended_neck_delta(p: [f32; 3], anchors: &[([f32; 3], [f32; 3])]) -> (f32, [f32; 3]) {
    let (mut nearest, mut weight, mut sum) = (f32::MAX, 0.0f32, [0.0f32; 3]);
    for (anchor, delta) in anchors {
        let distance = length(sub(p, *anchor));
        if distance < 1e-5 {
            return (0.0, *delta);
        }
        nearest = nearest.min(distance);
        let w = 1.0 / (distance * distance);
        weight += w;
        sum = std::array::from_fn(|a| sum[a] + delta[a] * w);
    }
    (nearest, sum.map(|c| c / weight))
}

/// Welds the head's neck opening onto the seam; the neck above follows with a falloff.
fn conform_neck_ring(nif: &mut NifFile, shape: usize, seam: &[[f32; 3]]) {
    conform_neck_ring_with(nif, shape, &[], seam);
}

/// `conform_neck_ring`, with `followers` (beard, hair and other parts on the same head) moved by the same falloff.
pub(super) fn conform_neck_ring_with(nif: &mut NifFile, shape: usize, followers: &[usize], seam: &[[f32; 3]]) {
    if seam.len() < 3 {
        return;
    }
    let mut positions = Vec::new();
    transform_shape_vertices(nif, shape, |vertex| {
        positions.push(vertex);
        vertex
    });
    let ring = neck_ring(&positions, &nif_triangles(nif.blocks[shape].get_field("Triangles")));
    // Anchors stay in vertex order: the blend sums over them, and a float sum's last bits follow its order.
    let targets = ring_weld_targets(&ring.iter().map(|&v| positions[v]).collect::<Vec<_>>(), seam);
    let anchors = ring.iter().zip(targets).map(|(&v, target)| (positions[v], sub(target, positions[v]))).collect::<Vec<_>>();
    if anchors.is_empty() {
        return;
    }
    let ring = ring.into_iter().collect::<HashSet<_>>();
    let none = HashSet::new();
    for (target, ring) in std::iter::once((shape, &ring)).chain(followers.iter().map(|&follower| (follower, &none))) {
        let mut index = 0;
        transform_shape_vertices(nif, target, |p| {
            let on_ring = ring.contains(&index);
            index += 1;
            let (distance, delta) = blended_neck_delta(p, &anchors);
            let factor = if on_ring {
                1.0
            } else if distance < NECK_FALLOFF {
                let t = 1.0 - distance / NECK_FALLOFF;
                t * t * (3.0 - 2.0 * t)
            } else {
                0.0
            };
            std::array::from_fn(|a| p[a] + delta[a] * factor)
        });
    }
}

/// UVs of the head's neck opening, where the body's Skin tone color must meet the face texture.
pub(super) fn neck_ring_uvs(nif: &NifFile, shape: usize) -> Vec<[f32; 2]> {
    let Some(NifValue::Array(vertices)) = nif.blocks[shape].get_field("Vertex Data") else { return Vec::new() };
    let positions = vertices
        .iter()
        .map(|vertex| match vertex {
            NifValue::Struct(fields) => fields.get("Vertex").and_then(nif_vec3).unwrap_or([0.0; 3]),
            _ => [0.0; 3],
        })
        .collect::<Vec<_>>();
    neck_ring(&positions, &nif_triangles(nif.blocks[shape].get_field("Triangles")))
        .into_iter()
        .filter_map(|v| match &vertices[v] {
            NifValue::Struct(fields) => match fields.get("UV")? {
                NifValue::Struct(uv) => match (uv.get("u")?, uv.get("v")?) {
                    (NifValue::Float(u), NifValue::Float(v)) => Some([*u as f32, *v as f32]),
                    _ => None,
                },
                _ => None,
            },
            _ => None,
        })
        .collect()
}

/// The runtime head's BGSM asks for model-space normals; the FaceGeom head reads the tangent map. Re-expresses the tangent map
/// (R=+u, G=+v) in model space (R=x, G=z, B=y), the inverse of `model_to_tangent_normal_map`.
/// shortcut: texels outside every triangle stay flat and seams get no dilation, like the inverse.
pub(super) fn write_head_model_space_normal(nif: &NifFile, shape: usize, tangent_map: &Path, out: &Path, inputs: &SharedFaceInputs) -> Result<bool, ConversionError> {
    let image = inputs.float_images.get(tangent_map.to_path_buf(), || directxtex_native::read_dds_float_rgba_image(tangent_map).ok());
    let Some(image) = image.as_ref() else { return Ok(false) };
    let Some(NifValue::Array(vertices)) = nif.blocks[shape].get_field("Vertex Data") else { return Ok(false) };
    let float = |fields: &indexmap::IndexMap<String, NifValue>, key: &str| match fields.get(key) {
        Some(NifValue::Float(v)) => *v as f32,
        _ => 0.0,
    };
    let frames = vertices
        .iter()
        .filter_map(|vertex| {
            let NifValue::Struct(fields) = vertex else { return None };
            let NifValue::Struct(uv) = fields.get("UV")? else { return None };
            Some(TangentFrameVertex {
                uv: [float(uv, "u"), float(uv, "v")],
                normal: nif_vec3(fields.get("Normal")?)?,
                along_v: nif_vec3(fields.get("Tangent")?)?,
                along_u: [float(fields, "Bitangent X"), float(fields, "Bitangent Y"), float(fields, "Bitangent Z")],
            })
        })
        .collect::<Vec<_>>();
    if frames.len() != vertices.len() {
        return Ok(false);
    }
    let triangles = nif_triangles(nif.blocks[shape].get_field("Triangles"));
    let rgba = tangent_to_model_normal_map(&image.rgba, image.width, image.height, &frames, &triangles);
    if let Some(parent) = out.parent() {
        std::fs::create_dir_all(parent).map_err(|error| ConversionError::context(format!("create {}: {error}", parent.display()), error))?;
    }
    inputs
        .write_bc7(out, image.width, image.height, &rgba, true)
        .map_err(|error| ConversionError::InvalidData(format!("write {}: {error}", out.display())))?;
    Ok(true)
}

fn tangent_to_model_normal_map(tangent: &[f32], width: u32, height: u32, frames: &[TangentFrameVertex], triangles: &[[usize; 3]]) -> Vec<u8> {
    let (w, h) = (width as usize, height as usize);
    let mut out = [128u8, 128, 128, 255].repeat(w * h);
    let encode = |x: f32| ((x.clamp(-1.0, 1.0) + 1.0) * 127.5).round() as u8;
    let lerp3 = |a: [f32; 3], b: [f32; 3], c: [f32; 3], l: [f32; 3]| [0, 1, 2].map(|i| a[i] * l[0] + b[i] * l[1] + c[i] * l[2]);
    for &[a, b, c] in triangles {
        let (Some(fa), Some(fb), Some(fc)) = (frames.get(a), frames.get(b), frames.get(c)) else { continue };
        let p = [fa.uv, fb.uv, fc.uv].map(|uv| [uv[0] * w as f32, uv[1] * h as f32]);
        let area = (p[1][0] - p[0][0]) * (p[2][1] - p[0][1]) - (p[2][0] - p[0][0]) * (p[1][1] - p[0][1]);
        if area.abs() < 1e-9 {
            continue;
        }
        let x0 = p.iter().map(|q| q[0]).fold(f32::INFINITY, f32::min).floor().max(0.0) as usize;
        let x1 = (p.iter().map(|q| q[0]).fold(f32::NEG_INFINITY, f32::max).ceil().max(0.0) as usize).min(w);
        let y0 = p.iter().map(|q| q[1]).fold(f32::INFINITY, f32::min).floor().max(0.0) as usize;
        let y1 = (p.iter().map(|q| q[1]).fold(f32::NEG_INFINITY, f32::max).ceil().max(0.0) as usize).min(h);
        for y in y0..y1 {
            for x in x0..x1 {
                let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
                let l1 = ((px - p[0][0]) * (p[2][1] - p[0][1]) - (p[2][0] - p[0][0]) * (py - p[0][1])) / area;
                let l2 = ((p[1][0] - p[0][0]) * (py - p[0][1]) - (px - p[0][0]) * (p[1][1] - p[0][1])) / area;
                let l = [1.0 - l1 - l2, l1, l2];
                if l.iter().any(|v| *v < -1e-4) {
                    continue;
                }
                let texel = (y * w + x) * 4;
                let (tu, tv) = (tangent[texel] * 2.0 - 1.0, tangent[texel + 1] * 2.0 - 1.0);
                let tn = (1.0 - tu * tu - tv * tv).max(0.0).sqrt();
                let (Some(normal), Some(along_u), Some(along_v)) = (
                    unit(lerp3(fa.normal, fb.normal, fc.normal, l)),
                    unit(lerp3(fa.along_u, fb.along_u, fc.along_u, l)),
                    unit(lerp3(fa.along_v, fb.along_v, fc.along_v, l)),
                ) else {
                    continue;
                };
                let Some(model) = unit(std::array::from_fn(|i| along_u[i] * tu + along_v[i] * tv + normal[i] * tn)) else { continue };
                out[texel] = encode(model[0]);
                out[texel + 1] = encode(model[2]);
                out[texel + 2] = encode(model[1]);
            }
        }
    }
    out
}

/// The diffuse of an FNV/FO3 hair or head part, or of that piece of a `composite` beard (`collect_beard_textures`).
pub(super) fn part_texture(
    part: &Record, composite: bool, roots: &[&Path], inputs: &SharedFaceInputs, interner: &StringInterner,
) -> Result<PathBuf, ConversionError> {
    let named = if composite {
        let shapes = inputs.beard_textures.get(&part.form_key).into_iter().flatten();
        shapes.min_by_key(|(shape, _)| **shape).and_then(|(_, [diffuse, _])| diffuse.as_deref())
    } else {
        (part.sig.0 == *b"HAIR").then(|| field_strings(part, "ICON", interner).next()).flatten()
    };
    let texture = match named {
        Some(named) => named.replace('\\', "/"),
        None => {
            let model = field_strings(part, "MODL", interner).next().ok_or_else(|| ConversionError::Missing("model".into()))?;
            let path = source_file(roots, Path::new("Meshes").join(legacy_model_relative(model)));
            let nif = inputs.nif(path.clone());
            let nif = nif.as_ref().as_ref().map_err(|error| ConversionError::context(format!("load {}: {error}", path.display()), error.clone()))?;
            let diffuse = |block: &nif_core_native::model::NifBlock| match block.get_field("Textures") {
                Some(NifValue::Array(textures)) => match textures.first() {
                    Some(NifValue::String(texture)) => Some(texture.replace('\\', "/")),
                    _ => None,
                },
                _ => None,
            };
            nif.blocks.iter().find_map(diffuse).ok_or_else(|| ConversionError::Missing(format!("texture of {}", path.display())))?
        }
    };
    let relative = if texture.to_ascii_lowercase().starts_with("textures/") { &texture["textures/".len()..] } else { &texture };
    find_source_texture(roots, relative).ok_or_else(|| ConversionError::Missing(texture.clone()))
}

/// FNV HAIR.ICON replaces the shared model's diffuse.
fn apply_hair_texture_override(nif: &mut NifFile, icon: &str, source_roots: &[&Path]) {
    // An icon naming a texture that was never shipped leaves the model its own, instead of failing the NPC's whole bake.
    if find_source_texture(source_roots, icon).is_none() {
        return;
    }
    let diffuse = format!("textures\\{}", icon.replace('/', "\\"));
    let normal = diffuse
        .rsplit_once('.')
        .map(|(stem, _)| format!("{stem}_n.dds"))
        .filter(|normal| find_source_texture(source_roots, &normal["textures\\".len()..]).is_some());
    for block in nif.blocks.iter_mut().filter(|block| block.type_name == "BSShaderTextureSet") {
        let Some(NifValue::Array(textures)) = block.get_field_mut("Textures") else {
            continue;
        };
        if let Some(slot) = textures.get_mut(0) {
            *slot = NifValue::String(diffuse.clone());
        }
        if let (Some(normal), Some(slot)) = (&normal, textures.get_mut(1)) {
            *slot = NifValue::String(normal.clone());
        }
    }
}

const HDPT_TYPE_MISC: u64 = 0;
const HDPT_TYPE_HAIR: u64 = 3;
/// The hair material reference: alpha test 90, double-sided, greyscale-to-palette.
pub(super) const HAIR_MATERIAL_REFERENCE: &str = "Meshes/Actors/Character/CharacterAssets/Hair/Male/Hair18.nif";
const HDPT_TYPE_FACIAL_HAIR: u64 = 4;
/// The beard material reference: alpha test 90, z-write, double-sided, greyscale-to-palette.
const BEARD_MATERIAL_REFERENCE: &str = "Meshes/Actors/Character/CharacterAssets/Beards/BigBeard01.nif";
/// The vanilla parts whose material a converted hair-tinted part takes: hair shells, facial-hair shells and blended decals.
pub(super) const PALETTE_HAIR_REFERENCES: [&str; 3] =
    [HAIR_MATERIAL_REFERENCE, BEARD_MATERIAL_REFERENCE, "Meshes/Actors/Character/CharacterAssets/Beards/HumanBeard10.nif"];
const HDPT_TYPE_EYEBROWS: u64 = 6;
/// The texture slot of the hair color palette.
const PALETTE_SLOT: usize = 3;
const HDPT_FLAG_MALE: u64 = 2;
const HDPT_FLAG_FEMALE: u64 = 4;
const HDPT_FLAG_USE_SOLID_TINT: u64 = 16;
const HDPT_FLAG_IS_EXTRA_PART: u64 = 8;
/// Fallout4.esm FLST HeadPartsHumanGhouls (HumanRace, GhoulRace), the vanilla hair ValidRaces.
pub(super) const HEAD_PARTS_HUMAN_GHOULS: u32 = 0x0011_25DF;

pub(super) fn part_kind(record: &Record, interner: &StringInterner) -> u64 {
    if record.sig.0 == *b"HAIR" {
        HDPT_TYPE_HAIR
    } else if is_eyebrow(record, interner) {
        HDPT_TYPE_EYEBROWS
    } else {
        HDPT_TYPE_FACIAL_HAIR
    }
}

/// The engine drives only one head part per type with its Tri, so a second part of a type is Misc, like the second eye.
pub(super) fn retype_as_misc(record: &mut Record) {
    for field in record.fields.iter_mut().filter(|field| field.sig.0 == *b"PNAM") {
        field.value = FieldValue::Uint(HDPT_TYPE_MISC);
    }
}

/// HNAM extra parts after the part's own (the head part draws them with itself, as vanilla hair draws its hairline).
pub(super) fn add_extra_parts(record: &mut Record, parts: &[FormKey]) {
    let mut at = record.fields.iter().rposition(|field| matches!(&field.sig.0, b"PNAM" | b"HNAM")).map_or(record.fields.len(), |i| i + 1);
    for &part in parts {
        record.fields.insert(at, FieldEntry { sig: SubrecordSig(*b"HNAM"), value: FieldValue::FormKey(part) });
        at += 1;
    }
}

pub(super) fn is_eyebrow(record: &Record, interner: &StringInterner) -> bool {
    record.sig.0 == *b"HDPT"
        && field_strings(record, "MODL", interner)
            .any(|model| model.to_ascii_lowercase().contains("eyebrow"))
}

pub(super) fn remove_shapes_with_properties(nif: &mut NifFile, schema: &nif_core_native::schema::NifSchema) {
    let mut remove = nif
        .blocks
        .iter()
        .filter(|block| schema.is_subtype_of(&block.type_name, "BSTriShape"))
        .map(|block| block.block_id)
        .collect::<HashSet<_>>();
    let mut pending = remove.iter().copied().collect::<Vec<_>>();
    while let Some(id) = pending.pop() {
        for (_, refs) in nif.blocks[id].get_all_ref_fields(schema) {
            for child in refs.into_iter().filter(|child| *child >= 0).map(|child| child as usize) {
                // Skin bone lists point at skeleton nodes the copied shapes rebind to.
                if child < nif.blocks.len()
                    && !schema.is_subtype_of(&nif.blocks[child].type_name, "NiNode")
                    && remove.insert(child)
                {
                    pending.push(child);
                }
            }
        }
    }
    for block in &mut nif.blocks {
        let Some(NifValue::Array(children)) = block.get_field("Children").cloned() else {
            continue;
        };
        let retained = children
            .into_iter()
            .filter(|child| !matches!(child, NifValue::Ref(id) if *id >= 0 && remove.contains(&(*id as usize))))
            .collect::<Vec<_>>();
        block.set_field("Num Children", NifValue::UInt(retained.len() as u64));
        block.set_field("Children", NifValue::Array(retained));
    }
    let mut ids = remove.into_iter().collect::<Vec<_>>();
    ids.sort_unstable();
    nif.remove_blocks(&ids);
}

/// Mod NPC heads are built at runtime from HDPT NIFs, so each part renders like the vanilla part it replaces: the Default greyscale-to-palette
/// shader and alpha, colored by the NPC HCLF. Converted hair has no material name, so it carries the fields CK FaceGeoms inline for 1-bit hair
/// without a flow map (`normalize_facegen_hair_shaders`). FNV hair UVs don't fit the Glow technique's flow map, so the highlight comes from the
/// spec its source normal carried (`copy_texture_slots`' `_s`), at `specular_strength`.
pub(super) fn use_anisotropic_hair_highlight(output: &mut NifFile, shape: usize, specular_strength: f64) {
    const SLSF2_ANISOTROPIC_LIGHTING: u64 = 1 << 21;
    const FLOW_SLOT: usize = 2;
    const SPEC_SLOT: usize = 7;
    let Some(shader) = shader_id(output, shape) else { return };
    let flags = output.blocks[shader].get_field("Shader Flags 2").map_or(0, |value| value.as_i64() as u64);
    output.blocks[shader].set_field("Shader Flags 2", NifValue::UInt(flags | SLSF2_ANISOTROPIC_LIGHTING));
    output.blocks[shader].set_field("Specular Strength", NifValue::Float(specular_strength));
    if let Some(textures) = texture_set_id(output, shader)
        && let Some(NifValue::Array(slots)) = output.blocks[textures].get_field_mut("Textures")
    {
        if let Some(flow) = slots.get_mut(FLOW_SLOT) {
            *flow = NifValue::String(String::new());
        }
        let spec = match slots.get(1) {
            Some(NifValue::String(normal)) if normal.to_ascii_lowercase().contains("\\headparts\\") && normal.to_ascii_lowercase().ends_with("_n.dds") => {
                Some(format!("{}_s.dds", &normal[..normal.len() - "_n.dds".len()]))
            }
            _ => None,
        };
        if let (Some(spec), Some(slot)) = (spec, slots.get_mut(SPEC_SLOT)) {
            *slot = NifValue::String(spec);
        }
    }
}

pub(super) fn mirror_reference_material(
    output: &mut NifFile,
    shape: usize,
    reference: &NifFile,
    reference_shape: usize,
) -> Result<(), ConversionError> {
    let missing = || ConversionError::InvalidData("head part has no shader".into());
    let reference_shader = shader_id(reference, reference_shape).ok_or_else(missing)?;
    let shader = shader_id(output, shape).ok_or_else(missing)?;
    let reference_slots = texture_set_id(reference, reference_shader).and_then(|id| {
        match reference.blocks[id].get_field("Textures") {
            Some(NifValue::Array(textures)) => Some(textures.clone()),
            _ => None,
        }
    });
    let kept = ["Name", "Texture Set"].map(|key| output.blocks[shader].get_field(key).cloned());
    output.blocks[shader].fields = reference.blocks[reference_shader].fields.clone();
    for (key, value) in ["Name", "Texture Set"].into_iter().zip(kept) {
        // No material name keeps the engine on these NIF textures instead of the reference BGSM.
        output.blocks[shader].set_field(key, value.unwrap_or(NifValue::String(String::new())));
    }
    // The source keeps its diffuse and normal; the other slots come from the vanilla part.
    if let (Some(textures), Some(reference_slots)) = (texture_set_id(output, shader), reference_slots)
        && let Some(NifValue::Array(slots)) = output.blocks[textures].get_field_mut("Textures")
    {
        slots.resize_with(slots.len().max(reference_slots.len()).max(8), || NifValue::String(String::new()));
        for (slot, value) in slots.iter_mut().enumerate() {
            let own = slot <= 1 && matches!(value, NifValue::String(path) if !path.is_empty());
            if !own {
                *value = reference_slots.get(slot).cloned().unwrap_or(NifValue::String(String::new()));
            }
        }
    }
    if let Some(alpha) = alpha_id(output, shape) {
        match alpha_id(reference, reference_shape) {
            Some(reference_alpha) => output.blocks[alpha].fields = reference.blocks[reference_alpha].fields.clone(),
            // FNV teeth blend a texture with holes against FO4's opaque mouth, and a blended lit shape never draws.
            None => nif_core_native::lit_transparency::blend_to_alpha_test(&mut output.blocks[alpha]),
        }
    }
    const VERTEX_COLORS: u64 = 1 << 5;
    let has_vertex_colors = matches!(output.blocks[shape].get_field("Vertex Data"), Some(NifValue::Array(vertices))
        if matches!(vertices.first(), Some(NifValue::Struct(fields)) if fields.contains_key("Vertex Colors")));
    if !has_vertex_colors && let Some(flags) = output.blocks[shader].get_field("Shader Flags 2").map(|value| value.as_i64() as u64) {
        // The vanilla male iris has a color stream and its flag; FNV eyes have neither, like the female iris.
        output.blocks[shader].set_field("Shader Flags 2", NifValue::UInt(flags & !VERTEX_COLORS));
    }
    // FNV vertex colors are baked shading, not FO4 tint; white lets the palette carry the color.
    whiten_vertex_colors(output, shape);
    Ok(())
}

/// Keeps the vertex alpha.
pub(super) fn whiten_vertex_colors(nif: &mut NifFile, shape: usize) {
    if let Some(NifValue::Array(vertices)) = nif.blocks[shape].get_field_mut("Vertex Data") {
        for vertex in vertices {
            if let NifValue::Struct(fields) = vertex
                && let Some(color) = fields.get_mut("Vertex Colors")
            {
                let alpha = match color {
                    NifValue::Color4(rgba) => rgba[3],
                    NifValue::Struct(rgba) => match rgba.get("a") {
                        Some(NifValue::Float(alpha)) => *alpha as f32,
                        Some(alpha) => alpha.as_i64() as f32 / 255.0,
                        None => 1.0,
                    },
                    _ => 1.0,
                };
                *color = NifValue::Color4([1.0, 1.0, 1.0, alpha]);
            }
        }
    }
}

/// Face-region sliders reach a head part only through its `<model>_faceBones.nif`: the engine skins that copy with the posed face
/// bones and bakes the result into the part by vertex index. Vanilla parts ship one; ours take the weights of the nearest point on the
/// vanilla head and rear head `_faceBones` meshes.
pub(super) fn write_facebones_variant(
    part: &NifFile,
    shapes: &[usize],
    race: RaceClass,
    target_extracted: &Path,
    out: &Path,
    inputs: &SharedFaceInputs,
) -> Result<(), ConversionError> {
    use nif_core_native::skinning::{reference_body::merge_skin_data, shape_skin, transfer_weights};
    let block_ref = |nif: &NifFile, block: usize, field: &str| match nif.blocks.get(block)?.get_field(field)? {
        NifValue::Ref(id) if *id >= 0 => Some(*id as usize),
        _ => None,
    };
    let face_bones = inputs.face_bones.get(race, || {
        // FO4 child heads ship no `_faceBones` rear (children have no face sliders).
        let rear = race
            .head_rear_model()
            .map(|model| target_extracted.join(model.replace(".nif", "_faceBones.nif")))
            .filter(|path| source_vfs::is_file(&path));
        let mut skins = Vec::new();
        let mut bones = HashMap::new();
        for path in find_target_face_bones_nif(target_extracted, race).into_iter().chain(rear) {
            let Ok(nif) = NifFile::load(path.clone()) else {
                eprintln!("[convert_face] WARN: no face-region bones from {}", path.display());
                continue;
            };
            let Some(shape) = nif.blocks.iter().position(|b| matches!(b.get_field("Vertex Data"), Some(NifValue::Array(_)))) else { continue };
            let (Ok(skin), Some(instance)) = (shape_skin::extract(&nif, &nif.blocks[shape]), block_ref(&nif, shape, "Skin")) else { continue };
            let Some(data) = block_ref(&nif, instance, "Data") else { continue };
            let (Some(NifValue::Array(refs)), Some(NifValue::Array(entries))) =
                (nif.blocks[instance].get_field("Bones"), nif.blocks[data].get_field("Bone List"))
            else {
                continue;
            };
            for (bone, entry) in refs.iter().zip(entries) {
                if let NifValue::Ref(id) = bone
                    && let Some(node) = usize::try_from(*id).ok().and_then(|id| nif.blocks.get(id))
                    && let Some(NifValue::String(name)) = node.get_field("Name")
                {
                    bones.entry(name.clone()).or_insert_with(|| (node.type_name.clone(), node.fields.clone(), entry.clone()));
                }
            }
            skins.push(skin);
        }
        (!skins.is_empty()).then(|| (merge_skin_data(&skins), bones))
    });
    let Some((head, bones)) = face_bones.as_ref() else {
        return Ok(());
    };
    let mut part = part.clone();
    let root = part.header.footer_roots.first().copied().filter(|id| *id >= 0).ok_or(ConversionError::InvalidData("head part has no root".into()))? as usize;
    let mut nodes: HashMap<String, usize> = part
        .blocks
        .iter()
        .filter_map(|block| match block.get_field("Name") {
            Some(NifValue::String(name)) if block.get_field("Children").is_some() => Some((name.clone(), block.block_id)),
            _ => None,
        })
        .collect();
    for &shape in shapes {
        let target = shape_skin::extract(&part, &part.blocks[shape]).map_err(ConversionError::InvalidData)?;
        let (weights, indices, _) = transfer_weights(head, &target.vertices, "barycentric", 0.0, 0.0);
        let instance = block_ref(&part, shape, "Skin").ok_or(ConversionError::InvalidData("head part shape has no skin".into()))?;
        let data = block_ref(&part, instance, "Data").ok_or(ConversionError::InvalidData("head part skin has no bone data".into()))?;
        // The part's own bones keep their slots; the engine pairs the two skins' bones by name.
        let mut names = target.bone_names.clone();
        let mut list = match part.blocks[data].get_field("Bone List") {
            Some(NifValue::Array(list)) => list.clone(),
            _ => Vec::new(),
        };
        let mut rows = Vec::with_capacity(weights.len());
        for (row_weights, row_indices) in weights.iter().zip(&indices) {
            let mut row = Vec::new();
            for (weight, index) in row_weights.iter().zip(row_indices) {
                let Some(name) = usize::try_from(*index).ok().and_then(|i| head.bone_names.get(i)) else { continue };
                if *weight <= 0.0 {
                    continue;
                }
                let slot = match names.iter().position(|n| n == name) {
                    Some(slot) => slot,
                    None => {
                        let Some((_, _, entry)) = bones.get(name) else { continue };
                        names.push(name.clone());
                        list.push(entry.clone());
                        names.len() - 1
                    }
                };
                row.push((slot, *weight));
            }
            let total: f32 = row.iter().map(|(_, w)| w).sum();
            row.iter_mut().for_each(|(_, w)| *w /= total.max(1e-6));
            row.resize(4, (0, 0.0));
            rows.push(row);
        }
        let mut refs = Vec::with_capacity(names.len());
        for name in &names {
            let id = match nodes.get(name) {
                Some(id) => *id,
                None => {
                    let (kind, fields, _) = &bones[name];
                    let mut fields = fields.clone();
                    fields.insert("Controller".into(), NifValue::Ref(-1));
                    fields.insert("Num Extra Data List".into(), NifValue::UInt(0));
                    fields.insert("Extra Data List".into(), NifValue::Array(Vec::new()));
                    fields.insert("Num Children".into(), NifValue::UInt(0));
                    fields.insert("Children".into(), NifValue::Array(Vec::new()));
                    let id = part.add_block(kind.clone(), Some(fields));
                    if let Some(NifValue::Array(children)) = part.blocks[root].get_field_mut("Children") {
                        children.push(NifValue::Ref(id as i32));
                        let count = children.len() as u64;
                        part.blocks[root].set_field("Num Children", NifValue::UInt(count));
                    }
                    nodes.insert(name.clone(), id);
                    id
                }
            };
            refs.push(NifValue::Ref(id as i32));
        }
        part.blocks[instance].set_field("Num Bones", NifValue::UInt(refs.len() as u64));
        part.blocks[instance].set_field("Bones", NifValue::Array(refs));
        part.blocks[data].set_field("Num Bones", NifValue::UInt(list.len() as u64));
        part.blocks[data].set_field("Bone List", NifValue::Array(list));
        if let Some(NifValue::Array(vertices)) = part.blocks[shape].get_field_mut("Vertex Data") {
            for (vertex, row) in vertices.iter_mut().zip(rows) {
                let NifValue::Struct(fields) = vertex else { continue };
                fields.insert("Bone Weights".into(), NifValue::Array(row.iter().map(|(_, w)| NifValue::Float(f64::from(*w))).collect()));
                fields.insert("Bone Indices".into(), NifValue::Array(row.iter().map(|(slot, _)| NifValue::UInt(*slot as u64)).collect()));
            }
        }
    }
    part.save(Some(out.to_path_buf()))
        .map_err(|error| ConversionError::context(format!("write {}: {error}", out.display()), error))
}

fn texture_set_id(nif: &NifFile, shader: usize) -> Option<usize> {
    match nif.blocks.get(shader)?.get_field("Texture Set")? {
        NifValue::Ref(id) if *id >= 0 => Some(*id as usize),
        _ => None,
    }
}

fn alpha_id(nif: &NifFile, shape: usize) -> Option<usize> {
    match nif.blocks.get(shape)?.get_field("Alpha Property")? {
        NifValue::Ref(id) if *id >= 0 => Some(*id as usize),
        _ => None,
    }
}

fn transform_shape_vertices(nif: &mut NifFile, shape: usize, mut map: impl FnMut([f32; 3]) -> [f32; 3]) {
    let Some(NifValue::Array(vertices)) = nif.blocks[shape].get_field_mut("Vertex Data") else {
        return;
    };
    for vertex in vertices {
        let NifValue::Struct(fields) = vertex else {
            continue;
        };
        match fields.get_mut("Vertex") {
            Some(NifValue::Vec3(position)) => *position = map(*position),
            Some(NifValue::Struct(position)) => {
                let read = |axis: &str| match position.get(axis) {
                    Some(NifValue::Float(value)) => *value as f32,
                    _ => 0.0,
                };
                let mapped = map([read("x"), read("y"), read("z")]);
                for (axis, value) in ["x", "y", "z"].into_iter().zip(mapped) {
                    position.insert(axis.into(), NifValue::Float(value as f64));
                }
            }
            _ => {}
        }
    }
}

/// An FNV/FO3 part on FO4's runtime head (face-morph NPCs). FO4's cranium stands up to ~1.5 units taller than the part's own head, so each vertex
/// moves out from the head's centre by FO4's scalp height over the source scalp and keeps its height over the scalp. What shows on the source head
/// then keeps clear of FO4's scalp ([`Self::fit_shells`]).
pub(super) struct ScalpFit {
    centre: [f32; 3],
    source: Surface,
    target: Surface,
    level: bool,
}

impl ScalpFit {
    /// `source`: the source head's triangles in FO4's frame; `target`: FO4's face and rear head. The centre is about the
    /// middle of the target's upper half, inside both craniums.
    pub(super) fn new(source: Vec<[[f32; 3]; 3]>, target: Vec<[[f32; 3]; 3]>) -> Self {
        let bounds = |axis: usize, points: &mut dyn Iterator<Item = &[f32; 3]>| points.fold((f32::MAX, f32::MIN), |(low, high), p| (low.min(p[axis]), high.max(p[axis])));
        let (low, high) = bounds(2, &mut target.iter().flatten());
        let upper: Vec<&[f32; 3]> = target.iter().flatten().filter(|p| p[2] > (low + high) / 2.0).collect();
        let mut centre: [f32; 3] = std::array::from_fn(|axis| upper.iter().map(|p| p[axis]).sum::<f32>() / upper.len().max(1) as f32);
        // Most vertices are around the eyes: from their mean, close behind the forehead, its hairline moved up instead of out.
        const CROWDED: f32 = 0.3;
        let (back, front) = bounds(1, &mut upper.iter().copied());
        centre[1] = CROWDED * centre[1] + (1.0 - CROWDED) * (back + front) / 2.0;
        ScalpFit { centre, source: Surface::new(source, centre), target: Surface::new(target, centre), level: false }
    }

    /// Rays to points below the centre start level with them, on the axis under it: from the centre to the nape they would run along the neck, where a
    /// small gap between two different heads pulls hair out in spikes.
    pub(super) fn level_at_the_neck(self) -> Self {
        ScalpFit { level: true, ..self }
    }

    /// Whether moving `p` out `by` this much would take it over the rim the neck widens to where the body starts. The rim reaches out as far as long hair
    /// does and pulled single strands with it; hair that ends above it dips in only a little.
    fn over_the_rim(&self, p: [f32; 3], by: f32) -> bool {
        const NAPE: f32 = 5.0;
        const DIP: f32 = 0.6;
        self.level && p[2] < self.centre[2] - NAPE && by.abs() > DIP
    }

    /// A vertex whose ray misses a head (the neck opening, a seam) or meets the rim under the neck takes the nearest hit vertex's height.
    pub(super) fn apply(&self, vertices: &[[f32; 3]]) -> Vec<[f32; 3]> {
        // Hair that hangs beside the neck does not follow it: next to the jaw's edge, which two heads have at different heights, it would jump.
        let hanging = |p: [f32; 3], off: f32| if self.level { ((self.centre[2] - p[2]) / 2.0).clamp(0.0, 1.0) * ((off - 0.5) / 2.0).clamp(0.0, 1.0) } else { 0.0 };
        let heights: Vec<Option<f32>> = vertices
            .iter()
            .map(|&p| {
                let (from, dir, length) = self.ray(p)?;
                let scalp = self.source.farthest_hit(from, dir)?;
                let height = (self.target.farthest_hit(from, dir)? - scalp) * (1.0 - hanging(p, length - scalp));
                (!self.over_the_rim(p, height)).then_some(height)
            })
            .collect();
        let distance = |a: [f32; 3], b: [f32; 3]| (0..3).map(|axis| (a[axis] - b[axis]).powi(2)).sum::<f32>();
        vertices
            .iter()
            .zip(&heights)
            .map(|(&p, height)| {
                let height = height.unwrap_or_else(|| {
                    (0..vertices.len())
                        .filter_map(|j| heights[j].map(|height| (distance(p, vertices[j]), height)))
                        .min_by(|a, b| a.0.total_cmp(&b.0))
                        .map_or(0.0, |(_, height)| height)
                });
                self.lift(p, height)
            })
            .collect()
    }

    /// One part's shapes ([`Self::apply`]), then what shows of them on the source head lifted clear of FO4's scalp: its outermost vertices to
    /// `SCALP_CLEARANCE`, those under other hair to `INNER_CLEARANCE`, and triangles until their middles clear it (coarse FNV triangles cut into FO4's
    /// rounder cranium). What lies in the source head stays inside: the ends of a cap, or a human haircut under a ghoul's skull. Seam copies of a
    /// vertex move as one.
    pub(super) fn fit_shells(&self, shells: &[Shell]) -> Vec<Vec<[f32; 3]>> {
        let starts: Vec<usize> = shells.iter().scan(0, |at, (vertices, _)| Some(std::mem::replace(at, *at + vertices.len()))).collect();
        let vertices: Vec<[f32; 3]> = shells.iter().flat_map(|(vertices, _)| vertices.iter().copied()).collect();
        let triangles: Vec<[usize; 3]> = shells
            .iter()
            .zip(&starts)
            .flat_map(|((vertices, triangles), &start)| triangles.iter().filter(|t| t.iter().all(|&i| i < vertices.len())).map(move |t| t.map(|i| i + start)))
            .collect();
        let mut moved = self.apply(&vertices);
        // Seam copies (one surface point split for its UVs or normals) move together, or a crack opens between them.
        let mut first = HashMap::new();
        let weld: Vec<usize> = vertices.iter().enumerate().map(|(vertex, p)| *first.entry(p.map(f32::to_bits)).or_insert(vertex)).collect();
        let height = |p: [f32; 3]| {
            let (from, dir, length) = self.ray(p)?;
            Some(length - self.target.farthest_hit(from, dir)?)
        };
        let hair = Surface::new(triangles.iter().map(|t| t.map(|i| vertices[i])).collect(), self.centre);
        // On the source head: whether hair other than `own` lies over a point, and how far that is off the scalp.
        let covered = |p: [f32; 3], own: &dyn Fn(usize) -> bool| {
            self.ray(p).is_some_and(|(from, dir, length)| hair.hits(from, dir).enumerate().any(|(t, hit)| hit.is_some_and(|hit| hit > length + 1e-3) && !own(t)))
        };
        let off = |p: [f32; 3]| self.ray(p).and_then(|(from, dir, length)| Some(length - self.source.farthest_hit(from, dir)?)).unwrap_or(0.0);
        let mut outer = vec![true; moved.len()];
        for vertex in 0..moved.len() {
            outer[weld[vertex]] &= !covered(vertices[vertex], &|t| triangles[t].contains(&vertex));
        }
        let outer: Vec<bool> = weld.iter().map(|&copy| outer[copy]).collect();
        let split = |moved: Vec<[f32; 3]>| starts.iter().zip(shells).map(|(&start, (vertices, _))| moved[start..start + vertices.len()].to_vec()).collect();
        // A human haircut on a ghoul lies mostly in the skull: lifting what sticks out of it pulled the buried hair around it out as well.
        let outermost: Vec<f32> = (0..moved.len()).filter(|&vertex| outer[vertex]).map(|vertex| off(vertices[vertex])).collect();
        if outermost.iter().filter(|off| **off < 0.0).count() * 2 > outermost.len() {
            return split(moved);
        }
        let mut heights: Vec<Option<f32>> = moved.iter().map(|&p| height(p)).collect();
        for vertex in (0..moved.len()).filter(|vertex| off(vertices[*vertex]) > -SCALP_CLEARANCE) {
            let clearance = if outer[vertex] { SCALP_CLEARANCE } else { INNER_CLEARANCE };
            if let Some(below) = heights[vertex].filter(|height| *height < clearance && !self.over_the_rim(moved[vertex], clearance - height)) {
                moved[vertex] = self.lift(moved[vertex], clearance - below);
                heights[vertex] = Some(clearance);
            }
        }
        let middles = |[a, b, c]: [[f32; 3]; 3]| {
            let middle = |p: [f32; 3], q: [f32; 3]| std::array::from_fn(|axis| (p[axis] + q[axis]) / 2.0);
            [std::array::from_fn(|axis| (a[axis] + b[axis] + c[axis]) / 3.0), middle(a, b), middle(b, c), middle(c, a)]
        };
        // Lifting a vertex only raises its triangles, so a pass checks only the triangles the last one lifted.
        let mut dipping: Vec<([usize; 3], [bool; 4])> = triangles
            .iter()
            .enumerate()
            .filter(|(_, t)| t.iter().any(|&i| heights[i].is_some_and(|height| height < SAG_REACH)))
            .map(|(own, t)| (*t, middles(t.map(|i| vertices[i])).map(|p| off(p) >= 0.0 && !covered(p, &|t| t == own))))
            .collect();
        for _ in 0..SAG_PASSES {
            let mut lifts = vec![0.0f32; moved.len()];
            dipping.retain(|(t, seen)| {
                let deficit = middles(t.map(|i| moved[i]))
                    .into_iter()
                    .zip(seen)
                    .filter(|(_, seen)| **seen)
                    .filter_map(|(p, _)| Some((p, SCALP_CLEARANCE / 2.0 - height(p)?)))
                    .filter(|(p, deficit)| !self.over_the_rim(*p, *deficit))
                    .map(|(_, deficit)| deficit)
                    .fold(0.0, f32::max);
                for &i in t {
                    lifts[weld[i]] = lifts[weld[i]].max(deficit);
                }
                deficit > 0.0
            });
            let lifts: Vec<f32> = weld.iter().map(|&copy| lifts[copy]).collect();
            for (vertex, by) in lifts.into_iter().enumerate().filter(|(_, by)| *by > 0.0) {
                moved[vertex] = self.lift(moved[vertex], by);
            }
        }
        split(moved)
    }

    /// FNV/FO3 drew a hair's Hat cut only under a hat; FO4 always draws it as an extra part, so it goes under the hair it stands in for: each
    /// vertex at most [`HAT_TUCK`] inside the hair's outermost surface along its ray, never nearer the scalp than [`INNER_CLEARANCE`]. A vertex
    /// with no hair near its ray goes to the centre, inside the head.
    pub(super) fn tuck_under(&self, hair: &[Shell], hat: &[Shell]) -> Vec<Vec<[f32; 3]>> {
        let hair = Surface::new(
            hair.iter()
                .flat_map(|(vertices, triangles)| {
                    triangles.iter().filter(|t| t.iter().all(|&i| i < vertices.len())).map(|t| t.map(|i| vertices[i]))
                })
                .collect(),
            self.centre,
        );
        // A Hat-cut vertex on the shared hairline can sit just past the hair's edge or slip through a seam between hair
        // triangles: a miss looks for hair within [`HAIRLINE_REACH`] before hiding the vertex, else the hairline triangles go
        // with it. A ring a thousandth off comes first, because inside the hair a ray wants the depth right there.
        let outer_hit = |from: [f32; 3], dir: [f32; 3], length: f32| {
            hair.farthest_hit(from, dir).or_else(|| {
                let side = cross(dir, if dir[2].abs() < 0.9 { [0.0, 0.0, 1.0] } else { [1.0, 0.0, 0.0] });
                let side = side.map(|c| c / dot(side, side).sqrt());
                let up = cross(dir, side);
                [1e-3, HAIRLINE_REACH].into_iter().find_map(|reach| {
                    (0..16)
                        .map(|k| {
                            let (sin, cos) = (k as f32 * std::f32::consts::PI / 8.0).sin_cos();
                            let off: [f32; 3] = std::array::from_fn(|i| dir[i] + (side[i] * cos + up[i] * sin) * reach / length);
                            off.map(|c| c / dot(off, off).sqrt())
                        })
                        .filter_map(|off| hair.farthest_hit(from, off))
                        .reduce(f32::max)
                })
            })
        };
        let tuck = |p: [f32; 3]| {
            let Some((from, dir, length)) = self.ray(p) else { return p };
            let Some(outer) = outer_hit(from, dir, length) else { return self.centre };
            let floor = self.target.farthest_hit(from, dir).map_or(0.0, |scalp| scalp + INNER_CLEARANCE);
            let cap = (outer - HAT_TUCK).max(floor);
            if length > cap { std::array::from_fn(|axis| from[axis] + dir[axis] * cap) } else { p }
        };
        hat.iter().map(|(vertices, _)| vertices.iter().map(|&p| tuck(p)).collect()).collect()
    }

    /// Where the ray out to `p` starts, its direction and the distance.
    fn ray(&self, p: [f32; 3]) -> Option<([f32; 3], [f32; 3], f32)> {
        let mut from = self.centre;
        if self.level {
            from[2] = from[2].min(p[2]);
        }
        let d = sub(p, from);
        let length = dot(d, d).sqrt();
        (length > 1e-6).then(|| (from, d.map(|c| c / length), length))
    }

    fn lift(&self, p: [f32; 3], by: f32) -> [f32; 3] {
        self.ray(p).map_or(p, |(_, dir, _)| std::array::from_fn(|axis| p[axis] + dir[axis] * by))
    }
}

pub(super) type Shell = (Vec<[f32; 3]>, Vec<[usize; 3]>);

fn part_shells(nif: &NifFile, group: &[usize]) -> (Vec<usize>, Vec<Shell>) {
    use nif_core_native::operations::access::{triangle_indices, vertex_positions};
    group
        .iter()
        .filter_map(|&shape| {
            let block = &nif.blocks[shape];
            let triangles = triangle_indices(block).unwrap_or_default();
            let triangles = triangles.iter().filter_map(|t| Some([usize::try_from(t[0]).ok()?, usize::try_from(t[1]).ok()?, usize::try_from(t[2]).ok()?]));
            Some((shape, (vertex_positions(block)?, triangles.collect())))
        })
        .unzip()
}

const HAT_TUCK: f32 = 0.02;
/// How far past the hair's edge a Hat-cut vertex still counts as on its hairline.
const HAIRLINE_REACH: f32 = 0.1;

/// How far the outermost hair shell stands over FO4's scalp at the least (its triangles' middles half as far).
const SCALP_CLEARANCE: f32 = 0.1;
/// How far hair under other hair stands over FO4's scalp at the least.
const INNER_CLEARANCE: f32 = 0.02;
/// Triangles with a vertex this close to FO4's scalp are checked for dipping into it between their vertices.
const SAG_REACH: f32 = 0.5;
const SAG_PASSES: usize = 3;

/// Triangles as seen from the scalp fit's centre. Each keeps the cone of directions it covers (centroid direction and the
/// cosine of the widest corner angle), so a ray outside the cone skips the intersection test.
struct Surface {
    centre: [f32; 3],
    triangles: Vec<[[f32; 3]; 3]>,
    cones: Vec<([f32; 3], f32)>,
}

impl Surface {
    fn new(triangles: Vec<[[f32; 3]; 3]>, centre: [f32; 3]) -> Self {
        let unit = |p: [f32; 3]| {
            let d = sub(p, centre);
            d.map(|c| c / dot(d, d).sqrt().max(1e-9))
        };
        let cones = triangles
            .iter()
            .map(|t| {
                let axis = unit(std::array::from_fn(|i| (t[0][i] + t[1][i] + t[2][i]) / 3.0));
                (axis, t.iter().map(|&corner| dot(axis, unit(corner))).fold(1.0, f32::min) - 1e-4)
            })
            .collect();
        Surface { centre, triangles, cones }
    }

    /// Where the ray crosses each triangle, in triangle order.
    fn hits(&self, from: [f32; 3], dir: [f32; 3]) -> impl Iterator<Item = Option<f32>> + '_ {
        // The cones are seen from the centre, and one wider than a hemisphere is not convex: else a triangle is always tested.
        let inside = move |axis: [f32; 3], cos: f32| from != self.centre || cos < 0.0 || dot(axis, dir) >= cos;
        self.triangles.iter().zip(&self.cones).map(move |(&triangle, &(axis, cos))| inside(axis, cos).then(|| ray_hit(triangle, from, dir)).flatten())
    }

    fn farthest_hit(&self, from: [f32; 3], dir: [f32; 3]) -> Option<f32> {
        self.hits(from, dir).flatten().reduce(f32::max)
    }
}

/// Where the ray crosses the triangle, ahead of its origin (Möller-Trumbore).
pub(super) fn ray_hit([a, b, c]: [[f32; 3]; 3], origin: [f32; 3], dir: [f32; 3]) -> Option<f32> {
    let (e1, e2) = (sub(b, a), sub(c, a));
    let p = cross(dir, e2);
    let det = dot(e1, p);
    if det.abs() < 1e-9 {
        return None;
    }
    let s = sub(origin, a);
    let u = dot(s, p) / det;
    let q = cross(s, e1);
    let v = dot(dir, q) / det;
    let t = dot(e2, q) / det;
    ((0.0..=1.0).contains(&u) && v >= 0.0 && u + v <= 1.0 && t > 0.0).then_some(t)
}

fn shader_id(nif: &NifFile, shape: usize) -> Option<usize> {
    match nif.blocks.get(shape)?.get_field("Shader Property")? {
        NifValue::Ref(id) if *id >= 0 => Some(*id as usize),
        _ => None,
    }
}

/// Vanilla FaceGeom hair keeps white vertex colors and bakes the NPC's HCLF ColorIndex into the palette scale.
pub(super) fn apply_hair_color_index(nif: &mut NifFile, shape: usize, color_index: f32) {
    if let Some(shader) = shader_id(nif, shape) {
        nif.blocks[shader].set_field("Grayscale to Palette Scale", NifValue::Float(color_index as f64));
    }
}

fn head_part_record(
    key: FormKey,
    name: &str,
    model: &str,
    race: RaceClass,
    kind: u64,
    interner: &StringInterner,
) -> Record {
    let mut record = Record::new(SigCode(*b"HDPT"), key);
    record.eid = Some(interner.intern(name));
    let female = matches!(
        race,
        RaceClass::HumanFemale | RaceClass::GhoulFemale | RaceClass::ChildFemale
    );
    record.fields = vec![
        FieldEntry {
            sig: SubrecordSig(*b"EDID"),
            value: FieldValue::String(interner.intern(name)),
        },
        FieldEntry {
            sig: SubrecordSig(*b"MODL"),
            value: FieldValue::String(interner.intern(&model.replace('/', "\\"))),
        },
        FieldEntry {
            sig: SubrecordSig(*b"DATA"),
            value: FieldValue::Uint(
                (if female { HDPT_FLAG_FEMALE } else { HDPT_FLAG_MALE })
                    | if kind == HDPT_TYPE_HAIR { 0 } else { HDPT_FLAG_USE_SOLID_TINT },
            ),
        },
        FieldEntry {
            sig: SubrecordSig(*b"PNAM"),
            value: FieldValue::Uint(kind),
        },
    ]
    .into();
    if matches!(
        race,
        RaceClass::HumanMale | RaceClass::HumanFemale | RaceClass::GhoulMale | RaceClass::GhoulFemale
    ) {
        record.fields.push(FieldEntry {
            sig: SubrecordSig(*b"RNAM"),
            value: FieldValue::FormKey(FormKey {
                plugin: interner.intern("Fallout4.esm"),
                local: HEAD_PARTS_HUMAN_GHOULS,
            }),
        });
    }
    record
}

/// The brightness vanilla FO4 hair textures have on average.
pub(super) const HAIR_TEXTURE_MEAN: f32 = 150.0 / 255.0;

/// FO4 hair shaders look up the HCLF palette row by diffuse luminance; FNV hair diffuses are darker tinted maps, so they
/// become greyscale at vanilla FO4 hair brightness.
fn palette_greyscale(rgba: &mut [f32]) {
    let luminance = |pixel: &[f32]| 0.2126 * pixel[0] + 0.7152 * pixel[1] + 0.0722 * pixel[2];
    let opaque = rgba.chunks_exact(4).filter(|pixel| pixel[3] > 90.0 / 255.0);
    let (sum, count) = opaque.fold((0.0f64, 0usize), |(sum, count), pixel| (sum + luminance(pixel) as f64, count + 1));
    let scale = if count == 0 || sum <= 0.0 { 1.0 } else { HAIR_TEXTURE_MEAN / (sum / count as f64) as f32 };
    for pixel in rgba.chunks_exact_mut(4) {
        let grey = (luminance(pixel) * scale).min(1.0);
        pixel[..3].fill(grey);
    }
}

/// `relative` under the first source root that has it (the base game's extracted archives, then a user
/// mod's loose files), else under the first root, so a miss still names the base game's path.
pub(super) fn source_file(roots: &[&Path], relative: impl AsRef<Path>) -> PathBuf {
    let relative = relative.as_ref();
    roots.iter().map(|root| root.join(relative)).find(|path| source_vfs::is_file(&path)).unwrap_or_else(|| roots[0].join(relative))
}

fn copy_textures(
    nif: &mut NifFile,
    source: &[&Path],
    output: &Path,
    namespace: &str,
    palette: bool,
) -> Result<(), ConversionError> {
    for block in &mut nif.blocks {
        if block.type_name != "BSShaderTextureSet" {
            continue;
        }
        let Some(NifValue::Array(textures)) = block.get_field_mut("Textures") else {
            continue;
        };
        copy_texture_slots(textures, source, output, namespace, palette)?;
    }
    Ok(())
}

/// One texture set's textures, copied under `<namespace>/HeadParts/`; `palette` turns the diffuse into
/// palette greyscale.
pub(super) fn copy_texture_slots(
    textures: &mut [NifValue],
    source: &[&Path],
    output: &Path,
    namespace: &str,
    palette: bool,
) -> Result<(), ConversionError> {
    for (slot, texture) in textures.iter_mut().enumerate() {
        let NifValue::String(path) = texture else {
            continue;
        };
        if path.is_empty() {
            continue;
        }
        let relative = path.replace('\\', "/");
        let relative = relative
            .strip_prefix("textures/")
            .or_else(|| relative.strip_prefix("Textures/"))
            .unwrap_or(&relative);
        let target_relative = format!("{namespace}/HeadParts/{relative}");
        let destination = output.join("data/Textures").join(&target_relative);
        let source_texture = source_file(source, Path::new("Textures").join(relative));
        publish_shared_texture_once(&destination, |partial| {
            // Oblivion names no normal map: its `_n` is implied, and the eyes have none.
            if slot == 1 && relative.to_ascii_lowercase().ends_with("_n.dds") && !source_vfs::is_file(&source_texture) {
                let spec = directxtex_native::encode_dds_from_rgba8_chain(&[(4, 4, VANILLA_HAIR_SPEC.repeat(16))], "BC5_UNORM", true, None)
                    .map_err(dds_error("encode flat spec"))?;
                std::fs::write(spec_sibling(&destination), spec)
                    .map_err(|error| ConversionError::context(format!("write flat spec for {}: {error}", source_texture.display()), error))?;
                return std::fs::write(partial, nif_core_native::convert_file::flat_fo4_normal_dds()).map_err(|error| {
                    ConversionError::context(format!("write flat normal for {}: {error}", source_texture.display()), error)
                });
            }
            source_vfs::copy(&source_texture, partial).map_err(|error| {
                ConversionError::context(format!("copy head-part texture {}: {error}", source_texture.display()), error)
            })?;
            if slot == 0 && palette {
                let mut image = directxtex_native::read_dds_float_rgba_image(partial).map_err(dds_error("read diffuse"))?;
                palette_greyscale(&mut image.rgba);
                directxtex_native::write_dds_float_rgba_image(partial, image.width, image.height, &image.rgba, "BC3_UNORM", true).map_err(dds_error("write BC3 palette diffuse"))?;
            } else if slot == 1 && relative.to_ascii_lowercase().ends_with("_n.dds") {
                let image = directxtex_native::read_dds_float_rgba_image(partial).map_err(dds_error("read normal"))?;
                // Spec comes from the source normal's alpha; gloss is vanilla hair's, since the converter's full gloss makes hair a mirror.
                let params = materials_native::texture_convert::GamebryoSpecParams {
                    gloss_baseline: f32::from(VANILLA_HAIR_SPEC[1]) / 255.0,
                    ..Default::default()
                };
                let converted =
                    materials_native::texture_convert::gamebryo_normal_envmask_to_fo4_specgloss_pixels(
                        &image.rgba,
                        None,
                        image.width as usize,
                        image.height as usize,
                        0,
                        0,
                        params,
                    ).map_err(ConversionError::external)?;
                directxtex_native::write_dds_float_rgba_image(&spec_sibling(&destination), image.width, image.height, &converted.specgloss, "BC5_UNORM", true)
                    .map_err(dds_error("write BC5 spec"))?;
                directxtex_native::write_dds_float_rgba_image(partial, image.width, image.height, &converted.normal, "BC5_UNORM", true).map_err(dds_error("write BC5 normal"))?;
            }
            Ok(())
        })?;
        *path = format!("textures\\{}", target_relative.replace('/', "\\"));
    }
    Ok(())
}

const VANILLA_HAIR_SPEC: [u8; 4] = [2, 80, 0, 255];

/// FNV/FO3 hair normal alphas (the `_s` R) span 0-255; at full strength the anisotropic highlight blows out to white
/// streaks. FNV never lit them that strongly (black specular colour). Vanilla no-flow anisotropic hair peaks at R 47
/// (p99), so 47/255 matches its peak.
const LEGACY_HAIR_SPECULAR_STRENGTH: f64 = 47.0 / 255.0;

fn spec_sibling(normal: &Path) -> PathBuf {
    let name = normal.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
    normal.with_file_name(format!("{}_s.dds", &name[..name.len().saturating_sub("_n.dds".len())]))
}

fn dds_error(operation: &'static str) -> impl Fn(String) -> ConversionError {
    move |error| ConversionError::InvalidData(format!("{operation}: {error}"))
}

/// Head-part textures are shared and face jobs run in parallel: each destination is built once into a side file renamed
/// into place, so no job reads or overwrites a texture another job is still writing.
fn publish_shared_texture_once(
    destination: &Path,
    build: impl FnOnce(&Path) -> Result<(), ConversionError>,
) -> Result<(), ConversionError> {
    use std::sync::{LazyLock, Mutex, PoisonError};
    static PUBLISHED: LazyLock<Mutex<HashMap<PathBuf, Arc<Mutex<bool>>>>> = LazyLock::new(Default::default);
    let entry = PUBLISHED
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        // Records spell one texture in several casings; on NTFS those are one file and one side file.
        .entry(PathBuf::from(destination.to_string_lossy().to_ascii_lowercase()))
        .or_default()
        .clone();
    let mut published = entry.lock().unwrap_or_else(PoisonError::into_inner);
    // A later run in the same process may have wiped the output, so existence is re-checked.
    if *published && source_vfs::exists(&destination) {
        return Ok(());
    }
    let parent = destination.parent().ok_or(ConversionError::InvalidData("texture has no parent".into()))?;
    std::fs::create_dir_all(parent)
        .map_err(|error| ConversionError::context(format!("create {}: {error}", parent.display()), error))?;
    let partial = destination.with_extension("partial.dds");
    build(&partial).map_err(|error| {
        let _ = std::fs::remove_file(&partial);
        ConversionError::InvalidData(format!("{}: {error}", destination.display()))
    })?;
    if let Err(error) = std::fs::rename(&partial, destination) {
        let _ = std::fs::remove_file(&partial);
        // A failed rename over an existing texture leaves it usable; failing the bake would send NPCs to vanilla head parts
        // with a stale FaceGeom.
        if !source_vfs::exists(&destination) {
            return Err(ConversionError::context(format!("publish {}: {error}", destination.display()), error));
        }
    }
    *published = true;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn beard_shape_ordinals_survive_face_preparation_of_mixed_geometry() {
        let mut nif = NifFile::new("fnv");
        for (kind, name) in [("NiTriStrips", "Beard:0"), ("NiTriShape", "Beard:1")] {
            let geometry = nif.add_block(&format!("{kind}Data"), None);
            nif.blocks[geometry].set_field("Vertices", NifValue::Array(vec![NifValue::Vec3([0.0; 3])]));
            let shape = nif.add_block(kind, None);
            nif.blocks[shape].set_field("Data", NifValue::Ref(geometry as i32));
            nif.blocks[shape].set_field("Name", NifValue::String(name.into()));
        }
        assert_eq!(nif_core_native::convert_file::prepare_legacy_face_part_for_fo4(&mut nif), 2);
        let names: Vec<_> = nif.blocks.iter().filter(|b| b.type_name.ends_with("TriShape"))
            .map(|b| b.get_field("Name").cloned()).collect();
        assert_eq!(names, [Some(NifValue::String("Beard:0".into())), Some(NifValue::String("Beard:1".into()))]);
    }

    #[test]
    fn beard_overrides_resolve_txst_in_the_authors_load_order_and_only_address_real_ordinals() {
        let interner = StringInterner::new();
        let masters = vec!["FalloutNV.esm".into()];
        let mut mods = 3u32.to_le_bytes().to_vec();
        for (raw, index) in [(0x0009_f925u32, 0i32), (0x0109_f926, 1), (0x0009_f928, -1)] {
            mods.extend(4u32.to_le_bytes());
            mods.extend(b"Hair");
            mods.extend(raw.to_le_bytes());
            mods.extend(index.to_le_bytes());
        }
        let mut read_keys = Vec::new();
        let slots = beard_texture_slots(&mods, &masters, "Patch.esp", &interner, |key| {
            read_keys.push((interner.resolve(key.plugin).unwrap().to_string(), key.local));
            let mut txst = Record::new(SigCode(*b"TXST"), key);
            let name = if key.local == 0x09_f925 { "Full" } else { "Thin" };
            for (sig, suffix) in [(*b"TX00", ""), (*b"TX01", "_n"), (*b"TX03", "_hl")] {
                let path = format!(r"Characters\Hair\Beard{name}{suffix}.dds");
                txst.fields.push(FieldEntry { sig: SubrecordSig(sig), value: FieldValue::String(interner.intern(&path)) });
            }
            Some(txst)
        });
        assert_eq!(read_keys, [("FalloutNV.esm".into(), 0x09_f925), ("Patch.esp".into(), 0x09_f926)]);
        assert_eq!(slots.len(), 2);
        assert_eq!(slots[&0][0].as_deref(), Some("Characters/Hair/BeardFull.dds"));
        assert_eq!(slots[&1][1].as_deref(), Some("Characters/Hair/BeardThin_n.dds"));
    }

    #[test]
    fn converted_hair_gets_the_anisotropic_highlight_and_no_flow_map() {
        let mut nif = NifFile::new("fo4");
        let textures = nif.add_block("BSShaderTextureSet", None);
        let slots = [
            r"textures\FNV\HeadParts\Characters\Hair\HairBun.dds",
            r"textures\FNV\HeadParts\Characters\Hair\HairBun_n.dds",
            "HairShort01_f.dds",
            "HairColor_LGrad_d.dds",
            "",
            "",
            "",
            r"Actors\Character\Hair\Hair03_s.dds",
        ]
        .map(|path| NifValue::String(path.into()));
        nif.blocks[textures].set_field("Textures", NifValue::Array(slots.to_vec()));
        let shader = nif.add_block("BSLightingShaderProperty", None);
        nif.blocks[shader].set_field("Texture Set", NifValue::Ref(textures as i32));
        nif.blocks[shader].set_field("Shader Flags 2", NifValue::UInt(0x30));
        nif.blocks[shader].set_field("Specular Strength", NifValue::Float(1.0));
        let shape = nif.add_block("BSSubIndexTriShape", None);
        nif.blocks[shape].set_field("Shader Property", NifValue::Ref(shader as i32));

        use_anisotropic_hair_highlight(&mut nif, shape, LEGACY_HAIR_SPECULAR_STRENGTH);

        assert_eq!(nif.blocks[shader].get_field("Shader Flags 2"), Some(&NifValue::UInt(0x30 | 1 << 21)));
        let Some(NifValue::Float(strength)) = nif.blocks[shader].get_field("Specular Strength") else { panic!("no strength") };
        assert!((249.0 * strength - 47.0).abs() < 2.0, "peak spec {}", 249.0 * strength);
        let Some(NifValue::Array(slots)) = nif.blocks[textures].get_field("Textures") else { panic!("no textures") };
        assert_eq!(slots[2], NifValue::String(String::new()));
        assert_eq!(slots[3], NifValue::String("HairColor_LGrad_d.dds".into()));
        assert_eq!(slots[7], NifValue::String(r"textures\FNV\HeadParts\Characters\Hair\HairBun_s.dds".into()), "the spec its source normal carried");
    }

    #[test]
    fn a_converted_normal_publishes_its_spec_beside_it() {
        let (source, output) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let normal = source.path().join("Textures/characters/hair/hairbun_n.dds");
        std::fs::create_dir_all(normal.parent().unwrap()).unwrap();
        directxtex_native::write_dds_rgba_image(&normal, 4, 4, &[128, 128, 255, 153].repeat(16), "R8G8B8A8_UNORM", false).unwrap();
        let mut slots = ["", r"textures\characters\hair\hairbun_n.dds"].map(|path| NifValue::String(path.into())).to_vec();
        copy_texture_slots(&mut slots, &[source.path()], output.path(), "FNV", true).unwrap();
        let spec = directxtex_native::read_dds_rgba_image(&output.path().join("data/Textures/FNV/HeadParts/characters/hair/hairbun_s.dds")).unwrap();
        let (r, g) = (spec.rgba[0], spec.rgba[1]);
        assert!((r as i32 - 153).abs() <= 2 && (g as i32 - i32::from(VANILLA_HAIR_SPEC[1])).abs() <= 2, "spec {r} gloss {g}");
    }

    #[test]
    fn all_of_a_hair_with_a_hat_cut_hides_under_hair_top() {
        use nif_core_native::operations::access::triangle_value;
        let mut nif = NifFile::new("fo4");
        let shape = nif.add_block("BSSubIndexTriShape", None);
        nif.blocks[shape].set_field("Triangles", NifValue::Array(vec![triangle_value([0, 1, 2]), triangle_value([2, 1, 3])]));
        hide_under_hair_top(&mut nif.blocks[shape]);
        let field = |value: &NifValue, name: &str| match value {
            NifValue::Struct(fields) => fields[name].clone(),
            other => panic!("{other:?}"),
        };
        let list = |value: NifValue| match value {
            NifValue::Array(values) => values,
            other => panic!("{other:?}"),
        };
        let segments = list(nif.blocks[shape].get_field("Segment").unwrap().clone());
        let hair = &list(field(&segments[1], "Sub Segment"))[0];
        assert_eq!(field(hair, "Num Primitives"), NifValue::UInt(2));
        let users = list(field(nif.blocks[shape].get_field("Segment Data").unwrap(), "Per Segment Data"));
        assert_eq!(users.iter().map(|user| field(user, "User Index")).collect::<Vec<_>>(), [0, 1, 30].map(NifValue::UInt));
        assert_eq!(field(&users[2], "Bone ID"), NifValue::UInt(2_260_150_656), "vanilla hair's Bone ID");
    }

    fn lit_shape(nif: &mut NifFile, alpha: Option<(u64, u64)>) -> usize {
        let shader = nif.add_block("BSLightingShaderProperty", None);
        let shape = nif.add_block("BSSubIndexTriShape", None);
        nif.blocks[shape].set_field("Shader Property", NifValue::Ref(shader as i32));
        if let Some((flags, threshold)) = alpha {
            let property = nif.add_block("NiAlphaProperty", None);
            nif.blocks[property].set_field("Flags", NifValue::UInt(flags));
            nif.blocks[property].set_field("Threshold", NifValue::UInt(threshold));
            nif.blocks[shape].set_field("Alpha Property", NifValue::Ref(property as i32));
        }
        shape
    }

    #[test]
    fn blended_fnv_teeth_on_an_opaque_vanilla_mouth_become_alpha_tested() {
        let mut output = NifFile::new("fo4");
        let teeth = lit_shape(&mut output, Some((4333, 0)));
        let mut mouth = NifFile::new("fo4");
        let mouth_shape = lit_shape(&mut mouth, None);

        mirror_reference_material(&mut output, teeth, &mouth, mouth_shape).unwrap();

        let alpha = &output.blocks[alpha_id(&output, teeth).unwrap()];
        assert_eq!(alpha.get_field("Flags"), Some(&NifValue::UInt(4844)), "the vanilla hair flag word: test on, blend off");
        assert_eq!(alpha.get_field("Threshold"), Some(&NifValue::UInt(128)));
    }

    #[test]
    fn a_vanilla_reference_alpha_still_wins_and_a_decal_brow_stays_blended() {
        let mut output = NifFile::new("fo4");
        let brow = lit_shape(&mut output, Some((4333, 0)));
        let mut vanilla = NifFile::new("fo4");
        let vanilla_brow = lit_shape(&mut vanilla, Some((4333, 128)));

        mirror_reference_material(&mut output, brow, &vanilla, vanilla_brow).unwrap();

        let alpha = &output.blocks[alpha_id(&output, brow).unwrap()];
        assert_eq!(alpha.get_field("Flags"), Some(&NifValue::UInt(4333)));
        assert_eq!(alpha.get_field("Threshold"), Some(&NifValue::UInt(128)));
    }

    #[test]
    fn head_part_textures_come_from_the_first_source_root_that_has_them() {
        let (base, user_mod, output) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let put = |root: &Path, relative: &str, bytes: &[u8]| {
            let path = root.join("Textures").join(relative);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, bytes).unwrap();
        };
        put(base.path(), "characters/male/headhuman.dds", b"base");
        put(user_mod.path(), "characters/male/headhuman.dds", b"mod copy");
        put(user_mod.path(), "thefrontier/characters/raider/headhuman.dds", b"mod");
        let roots = [base.path(), user_mod.path()];
        let mut nif = NifFile::new("fo4");
        for texture in ["textures\\characters\\male\\headhuman.dds", "textures\\thefrontier\\characters\\raider\\headhuman.dds"] {
            let set = nif.add_block("BSShaderTextureSet", None);
            nif.blocks[set].set_field("Textures", NifValue::Array(vec![NifValue::String(texture.into())]));
        }
        copy_textures(&mut nif, &roots, output.path(), "The Frontier", false).unwrap();
        let written = |relative: &str| source_vfs::read(output.path().join("data/Textures/The Frontier/HeadParts").join(relative)).unwrap();
        assert_eq!(written("characters/male/headhuman.dds"), b"base");
        assert_eq!(written("thefrontier/characters/raider/headhuman.dds"), b"mod");
        assert_eq!(source_file(&roots, "Textures/nowhere.dds"), base.path().join("Textures/nowhere.dds"));
    }

    #[test]
    fn a_body_space_facegen_model_moves_to_facegen_space() {
        let shape_at = |z: f32| {
            let mut nif = NifFile::new("fo4");
            let shape = nif.add_block("BSTriShape", None);
            let vertex = |p: [f32; 3]| NifValue::Struct([("Vertex".to_string(), NifValue::Vec3(p))].into_iter().collect());
            nif.blocks[shape].set_field("Vertex Data", NifValue::Array(vec![vertex([0.0, 0.0, z]), vertex([1.0, 0.0, z + 2.0])]));
            (nif, shape)
        };
        let origin = Some([0.0, -0.29, -112.84]);
        let z = |nif: &NifFile, shape: usize| nif_core_native::operations::access::vertex_positions(&nif.blocks[shape]).unwrap()[0][2];

        let (mut robot, shape) = shape_at(113.0);
        move_body_space_model_to_facegen(&mut robot, Some([0.0; 3]), origin);
        assert!(z(&robot, shape).abs() < 0.5, "moved into FaceGen space: {}", z(&robot, shape));

        let (mut vanilla, shape) = shape_at(3.0);
        move_body_space_model_to_facegen(&mut vanilla, origin, origin);
        assert_eq!(z(&vanilla, shape), 3.0);
        let (mut eye, shape) = shape_at(7.0);
        move_body_space_model_to_facegen(&mut eye, None, origin);
        assert_eq!(z(&eye, shape), 7.0, "an unskinned FaceGen-space part (vanilla eyes) stays");
        let (mut oblivion, shape) = shape_at(113.0);
        move_body_space_model_to_facegen(&mut oblivion, None, None);
        assert_eq!(z(&oblivion, shape), 113.0, "no race origin, no move");
    }

    #[test]
    fn an_oblivion_eye_without_its_implied_normal_gets_a_flat_one() {
        let (source, output) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let eye = source.path().join("Textures/characters/eyes/EyeArgonian.dds");
        std::fs::create_dir_all(eye.parent().unwrap()).unwrap();
        std::fs::write(&eye, b"DDS ").unwrap();
        let mut nif = NifFile::new("fo4");
        let set = nif.add_block("BSShaderTextureSet", None);
        let textures = ["textures\\characters\\eyes\\EyeArgonian.dds", "textures\\characters\\eyes\\EyeArgonian_n.dds", ""];
        nif.blocks[set].set_field("Textures", NifValue::Array(textures.map(|path| NifValue::String(path.into())).to_vec()));
        copy_textures(&mut nif, &[source.path()], output.path(), "Oblivion", false).unwrap();
        let written = output.path().join("data/Textures/Oblivion/HeadParts/characters/eyes/EyeArgonian_n.dds");
        assert_eq!(source_vfs::read(&written).unwrap(), nif_core_native::convert_file::flat_fo4_normal_dds());
        assert!(spec_sibling(&written).is_file(), "every published normal has its spec beside it");
        assert_eq!(nif.blocks[set].get_field("Textures"), Some(&NifValue::Array(vec![
            NifValue::String("textures\\Oblivion\\HeadParts\\characters\\eyes\\EyeArgonian.dds".into()),
            NifValue::String("textures\\Oblivion\\HeadParts\\characters\\eyes\\EyeArgonian_n.dds".into()),
            NifValue::String(String::new()),
        ])));
    }

    #[test]
    fn race_face_models_read_the_npc_sex_section_of_the_head_data_only() {
        let interner = StringInterner::new();
        let mut race = Record::new(SigCode(*b"RACE"), FormKey { plugin: interner.intern("FalloutNV.esm"), local: 0x42C3 });
        let field = |sig: &[u8; 4], value: FieldValue| FieldEntry { sig: SubrecordSig(*sig), value };
        let text = |value: &str| FieldValue::String(interner.intern(value));
        let index = |value: u32| FieldValue::Bytes(smallvec::SmallVec::from_slice(&value.to_le_bytes()));
        race.fields = vec![
            field(b"NAM0", FieldValue::None),
            field(b"MNAM", FieldValue::None),
            field(b"INDX", FieldValue::Uint(0)),
            field(b"MODL", text("Characters\\Head\\HeadHuman.NIF")),
            field(b"ICON", text("Characters\\Male\\HeadHumanOld.dds")),
            field(b"INDX", index(1)),
            field(b"ICON", text("Characters\\Head\\EarsHuman.dds")),
            field(b"INDX", index(7)),
            field(b"MODL", text("Characters\\Head\\EyeRightHuman.NIF")),
            field(b"INDX", index(6)),
            field(b"MODL", text("Characters\\Head\\EyeLeftHuman.NIF")),
            field(b"FNAM", FieldValue::None),
            field(b"INDX", index(0)),
            field(b"MODL", text("Characters\\Head\\HeadFemale.NIF")),
            field(b"NAM1", FieldValue::None),
            field(b"MNAM", FieldValue::None),
            field(b"INDX", index(0)),
            field(b"MODL", text("Characters\\_Male\\UpperBody.NIF")),
        ]
        .into();
        let male = race_face_models(&race, false, &interner);
        assert_eq!(male.iter().map(|model| model.index).collect::<Vec<_>>(), [0, 6, 7]);
        assert_eq!(male[0].icon.as_deref(), Some("Characters\\Male\\HeadHumanOld.dds"));
        let female = race_face_models(&race, true, &interner);
        assert_eq!(female.len(), 1);
        assert_eq!(female[0].model, "Characters\\Head\\HeadFemale.NIF");
    }

    #[test]
    fn a_baked_face_fills_every_head_slot_fo4_would_fill_from_the_race() {
        // Hair, beards and brows are the NPC's own parts; these four every FO4 race has a default for.
        for kind in [1, 2, 8, 9] {
            assert_eq!(FACE_SLOTS.iter().filter(|slot| slot.2 == kind).count(), 1, "head part type {kind}");
        }
    }

    #[test]
    fn oblivion_race_face_models_share_one_list_and_take_their_sex_s_ears() {
        let interner = StringInterner::new();
        let mut race = Record::new(SigCode(*b"RACE"), FormKey { plugin: interner.intern("Oblivion.esm"), local: 0x0191C1 });
        let field = |sig: &[u8; 4], value: FieldValue| FieldEntry { sig: SubrecordSig(*sig), value };
        let text = |value: &str| FieldValue::String(interner.intern(value));
        let mut fields = vec![field(b"NAM0", FieldValue::None)];
        for (index, model, icon) in [
            (0, "Characters\\Imperial\\HeadHuman.nif", Some("Characters\\DarkElf\\HeadDarkElf.dds")),
            (1, "Characters\\DarkElf\\EarsDarkElf.NIF", Some("Characters\\DarkElf\\EarsDarkElf.dds")),
            (2, "Characters\\DarkElf\\EarsDarkElfFemale.NIF", None),
            (3, "Characters\\Imperial\\MouthHuman.nif", None),
            (4, "Characters\\Imperial\\TeethLowerHuman.nif", None),
            (5, "Characters\\Imperial\\TeethUpperHuman.nif", None),
            (6, "Characters\\Imperial\\TongueHuman.nif", None),
            (7, "Characters\\Imperial\\EyeLeftHuman.nif", None),
            (8, "Characters\\Imperial\\EyeRightHuman.nif", None),
        ] {
            fields.push(field(b"INDX", FieldValue::Uint(index)));
            fields.push(field(b"MODL", text(model)));
            fields.extend(icon.map(|icon| field(b"ICON", text(icon))));
        }
        fields.extend([field(b"NAM1", FieldValue::None), field(b"MNAM", FieldValue::None), field(b"MODL", text("Characters\\Argonian\\Tail.NIF"))]);
        race.fields = fields.into();

        let male = race_face_models(&race, false, &interner);
        let slots = |models: &[FaceModel]| models.iter().map(|model| (model.index, model.model.rsplit('\\').next().unwrap().to_string())).collect::<Vec<_>>();
        let expected = |ears: &str| {
            [(0, "HeadHuman.nif"), (1, ears), (6, "EyeLeftHuman.nif"), (7, "EyeRightHuman.nif"), (2, "MouthHuman.nif"), (3, "TeethLowerHuman.nif"),
                (4, "TeethUpperHuman.nif"), (5, "TongueHuman.nif")]
                .map(|(index, model)| (index, model.to_string()))
        };
        assert_eq!(slots(&male), expected("EarsDarkElf.NIF"));
        assert_eq!(male[0].icon.as_deref(), Some("Characters\\DarkElf\\HeadDarkElf.dds"));
        assert_eq!(male[1].icon.as_deref(), Some("Characters\\DarkElf\\EarsDarkElf.dds"));
        assert_eq!(slots(&race_face_models(&race, true, &interner)), expected("EarsDarkElfFemale.NIF"));
    }

    #[test]
    fn the_neck_seam_joins_a_face_and_rear_that_meet_a_hair_apart() {
        let half = |angles: [f32; 3], nudge: f32| -> HeadMesh {
            let vertices = angles.iter().flat_map(|a| [-6.0, 4.0].map(|z| [5.0 * a.cos() + nudge, 5.0 * a.sin(), z])).collect::<Vec<_>>();
            let triangles = (0..2).flat_map(|c| [[2 * c, 2 * c + 2, 2 * c + 1], [2 * c + 2, 2 * c + 3, 2 * c + 1]]).collect();
            (vertices, triangles)
        };
        let pi = std::f32::consts::PI;
        let (mut face, face_triangles) = half([0.0, pi / 2.0, pi], 0.0);
        let mut face_triangles: Vec<[usize; 3]> = face_triangles;
        face.extend([[-1.0, 5.0, -3.5], [1.0, 5.0, -3.5], [1.0, 5.0, -2.5], [-1.0, 5.0, -2.5]]);
        face_triangles.extend([[6, 7, 8], [6, 8, 9]]);
        let rear = half([pi, 1.5 * pi, 2.0 * pi], 0.006);

        let seam = neck_seam(&[(face, face_triangles), rear]);

        assert!(seam.iter().all(|p| p[2] == -6.0), "the neck, not the mouth: {seam:?}");
        assert!(seam.iter().any(|p| p[1] < -4.9) && seam.iter().any(|p| p[1] > 4.9), "round the whole neck: {seam:?}");
    }

    #[test]
    fn facegen_morph_adds_egm_deltas_to_nif_vertices_and_keeps_authored_normals() {
        let dir = tempfile::tempdir().unwrap();
        let model = dir.path().join("head.nif");
        let mut egm = vec![0u8; 64];
        egm[..8].copy_from_slice(b"FREGM002");
        egm[8..12].copy_from_slice(&3u32.to_le_bytes());
        egm[12..16].copy_from_slice(&1u32.to_le_bytes());
        egm.extend_from_slice(&0.5f32.to_le_bytes());
        for delta in [2i16, 0, 0, 0, 2, 0, 0, 0, 2] {
            egm.extend_from_slice(&delta.to_le_bytes());
        }
        std::fs::write(model.with_extension("egm"), egm).unwrap();
        let mut tri = vec![0u8; 64];
        tri[..8].copy_from_slice(b"FRTRI003");
        tri[8..12].copy_from_slice(&3u32.to_le_bytes());
        for value in [7.0f32; 9] {
            tri.extend_from_slice(&value.to_le_bytes());
        }
        std::fs::write(model.with_extension("tri"), tri).unwrap();

        let (nif_vertices, normal, tangent) = ([[0.0f32, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]], [0.6f32, 0.0, 0.8], [0.0f32, 1.0, 0.0]);
        let mut nif = NifFile::new("fo4");
        let shape = nif.add_block("BSTriShape", None);
        let vertices = nif_vertices
            .iter()
            .map(|vertex| {
                NifValue::Struct(
                    [("Vertex", NifValue::Vec3(*vertex)), ("Normal", NifValue::Vec3(normal)), ("Tangent", NifValue::Vec3(tangent))]
                        .into_iter()
                        .map(|(key, value)| (key.to_string(), value))
                        .collect(),
                )
            })
            .collect();
        nif.blocks[shape].set_field("Vertex Data", NifValue::Array(vertices));
        nif.blocks[shape].set_field(
            "Triangles",
            NifValue::Array(vec![NifValue::Struct(
                [("v1", 0u64), ("v2", 1), ("v3", 2)].into_iter().map(|(key, value)| (key.to_string(), NifValue::UInt(value))).collect(),
            )]),
        );

        apply_part_facegen_morph(&mut nif, shape, &model, &[1.0], true, &SharedFaceInputs::default());

        let Some(NifValue::Array(out)) = nif.blocks[shape].get_field("Vertex Data") else { panic!() };
        let read = |vertex: &NifValue, key: &str| match vertex {
            NifValue::Struct(fields) => nif_vec3(fields.get(key).unwrap()).unwrap(),
            _ => panic!(),
        };
        let expected = [[1.0f32, 0.0, 0.0], [1.0, 1.0, 0.0], [0.0, 1.0, 1.0]];
        for (vertex, want) in out.iter().zip(expected) {
            assert_eq!(read(vertex, "Vertex"), want, "EGM deltas land on the NIF vertex, not the TRI neutral");
            assert_eq!(read(vertex, "Normal"), normal, "FaceGen does not touch the authored normal");
            assert_eq!(read(vertex, "Tangent"), tangent);
        }
    }

    #[test]
    fn neck_conform_gives_the_same_position_bits_every_time() {
        let row = |z: f32| {
            (0..24).map(move |i| {
                let angle = i as f32 * 0.2618;
                [(2.0 + 0.1 * (i % 5) as f32) * angle.cos(), 2.3 * angle.sin(), z]
            })
        };
        let positions = row(0.0).chain(row(3.0)).chain(row(10.0)).collect::<Vec<_>>();
        let triangles = (0..48usize).flat_map(|i| {
            let (next, up) = (i / 24 * 24 + (i + 1) % 24, i + 24);
            [[i, next, up], [next, next + 24, up]]
        });
        let field = |pairs: Vec<(&str, NifValue)>| NifValue::Struct(pairs.into_iter().map(|(key, value)| (key.to_string(), value)).collect());
        let mut nif = NifFile::new("fo4");
        let shape = nif.add_block("BSTriShape", None);
        nif.blocks[shape]
            .set_field("Vertex Data", NifValue::Array(positions.iter().map(|p| field(vec![("Vertex", NifValue::Vec3(*p))])).collect()));
        nif.blocks[shape].set_field(
            "Triangles",
            NifValue::Array(triangles.map(|t| field(["v1", "v2", "v3"].into_iter().zip(t.map(|v| NifValue::UInt(v as u64))).collect())).collect()),
        );
        let seam = neck_seam(&[(vec![[3.0, 0.0, -1.0], [0.0, 3.0, -1.0], [-3.0, 0.0, -1.0], [0.0, -3.0, -1.0]], vec![[0, 1, 2], [0, 2, 3]])]);
        let conformed = || {
            let (mut nif, mut bits) = (nif.clone(), Vec::new());
            conform_neck_ring(&mut nif, shape, &seam);
            transform_shape_vertices(&mut nif, shape, |p| {
                bits.push(p.map(f32::to_bits));
                p
            });
            bits
        };
        let first = conformed();
        assert_ne!(first[24], positions[24].map(f32::to_bits), "the row inside the falloff follows the ring");
        assert!((0..16).all(|_| conformed() == first), "hash order reached the conformed positions");
    }

    #[test]
    fn scalp_fit_keeps_the_height_over_the_scalp() {
        let ellipsoid = |radii: [f32; 3], rings: usize| {
            let point = |i: usize, j: usize| {
                let (theta, phi) = (std::f32::consts::PI * i as f32 / 16.0, std::f32::consts::TAU * j as f32 / 24.0);
                [radii[0] * theta.sin() * phi.cos(), radii[1] * theta.sin() * phi.sin(), radii[2] * theta.cos()]
            };
            (0..rings).flat_map(|i| (0..24).flat_map(move |j| [[point(i, j), point(i + 1, j), point(i + 1, j + 1)], [point(i, j), point(i + 1, j + 1), point(i, j + 1)]])).collect::<Vec<_>>()
        };
        let fit = ScalpFit::new(ellipsoid([5.0, 5.0, 5.0], 16), ellipsoid([6.0, 6.0, 7.0], 13));
        let up = [0.3f32, 0.2, 0.93];
        let length = dot(up, up).sqrt();
        let up = up.map(|c| c / length);
        let source = fit.source.farthest_hit(fit.centre, up).unwrap();
        let target = fit.target.farthest_hit(fit.centre, up).unwrap();
        let along = |t: f32| std::array::from_fn(|axis| fit.centre[axis] + up[axis] * t);
        let below = [0.0, 0.0, -5.4];
        let moved = fit.apply(&[along(source + 0.5), along(source - 0.2), below, [0.0, 0.0, -5.6]]);
        let close = |a: [f32; 3], b: [f32; 3]| (0..3).all(|axis| (a[axis] - b[axis]).abs() < 1e-3);
        assert!(target > source + 0.5, "the target scalp stands taller");
        assert!(close(moved[0], along(target + 0.5)), "{:?} vs {:?}", moved[0], along(target + 0.5));
        assert!(close(moved[1], along(target - 0.2)), "an inner shell stays under the scalp by its own depth");
        assert!(fit.target.farthest_hit(fit.centre, [0.0, 0.0, -1.0]).is_none());
        assert!(moved[2][0].abs() < 1e-3 && moved[2][1].abs() < 1e-3, "{:?}", moved[2]);
        assert!((moved[2][2] - moved[3][2] - (below[2] - -5.6)).abs() < 1e-3, "both misses take the same nearest height");
    }

    #[test]
    fn hair_at_the_nape_moves_by_the_gap_between_the_necks() {
        // A skull on a neck that widens at `rim`, open below.
        let head = |skull: f32, neck: f32, rim: f32| -> Vec<[[f32; 3]; 3]> {
            let rows: Vec<(f32, f32)> = (0..=12).map(|i| std::f32::consts::PI * 0.75 * i as f32 / 12.0).map(|a| (skull * a.sin(), skull * a.cos())).chain([(neck, -4.5), (neck, rim), (neck + 6.0, rim - 1.0)]).collect();
            let at = |(radius, z): (f32, f32), j: usize| {
                let turn = std::f32::consts::TAU * j as f32 / 48.0;
                [radius * turn.cos(), radius * turn.sin(), z]
            };
            rows.windows(2).flat_map(|r| (0..48).flat_map(move |j| [[at(r[0], j), at(r[1], j), at(r[1], j + 1)], [at(r[0], j), at(r[1], j + 1), at(r[0], j + 1)]])).collect()
        };
        let fit = ScalpFit::new(head(5.0, 3.0, -9.4), head(5.2, 3.4, -9.0)).level_at_the_neck();
        let [moved, over_the_rim] = fit.apply(&[[0.0, -3.1, -6.0], [0.0, -3.1, -9.3]])[..] else { panic!() };
        assert!((moved[1] - -3.5).abs() < 0.01 && moved[2] == -6.0, "{moved:?}");
        assert!((over_the_rim[1] - -3.5).abs() < 0.01, "{over_the_rim:?}");
    }

    #[test]
    fn hair_that_shows_on_its_own_head_shows_on_fo4s() {
        let sphere = |radius: f32, rings: usize, segments: usize, reach: f32| -> Shell {
            let mut vertices = vec![[0.0, 0.0, radius]];
            for ring in 1..=rings {
                let theta = reach * ring as f32 / rings as f32;
                for segment in 0..segments {
                    let phi = std::f32::consts::TAU * segment as f32 / segments as f32;
                    vertices.push([radius * theta.sin() * phi.cos(), radius * theta.sin() * phi.sin(), radius * theta.cos()]);
                }
            }
            let at = |ring: usize, segment: usize| if ring == 0 { 0 } else { 1 + (ring - 1) * segments + segment % segments };
            let mut triangles = Vec::new();
            for ring in 0..rings {
                for segment in 0..segments {
                    triangles.push([at(ring, segment), at(ring + 1, segment), at(ring + 1, segment + 1)]);
                    if ring > 0 {
                        triangles.push([at(ring, segment), at(ring + 1, segment + 1), at(ring, segment + 1)]);
                    }
                }
            }
            (vertices, triangles)
        };
        let faces = |(vertices, triangles): &Shell| triangles.iter().map(|t| t.map(|i| vertices[i])).collect::<Vec<_>>();
        let pi = std::f32::consts::PI;
        // FNV's head is as coarse as its hair, FO4's is round.
        let fit = ScalpFit::new(faces(&sphere(5.0, 9, 8, pi)), faces(&sphere(6.0, 32, 48, pi)));
        let over = |surface: &Surface, p: [f32; 3]| {
            let (from, dir, length) = fit.ray(p).unwrap();
            length - surface.farthest_hit(from, dir).unwrap()
        };
        let nudge = |(vertices, triangles): Shell| -> Shell { (vertices.iter().map(|p| [p[0] + 0.013, p[1] + 0.007, p[2]]).collect(), triangles) };
        let mut outer = nudge(sphere(5.05, 3, 8, pi / 3.0));
        let tucked = 1 + 2 * 8 + 2;
        outer.0[tucked] = outer.0[tucked].map(|c| c * 4.0 / 5.05);
        let seam = outer.0.len();
        outer.0.push(outer.0[1 + 8 + 7]);
        for t in outer.1.iter_mut().filter(|t| t.contains(&(1 + 8 + 7)) && t.iter().any(|&i| i > 0 && (i - 1) % 8 == 0)) {
            t.iter_mut().filter(|i| **i == 1 + 8 + 7).for_each(|i| *i = seam);
        }
        let inner = nudge(sphere(4.95, 2, 8, pi / 4.5));
        let fitted = fit.fit_shells(&[outer.clone(), inner.clone()]);
        assert_eq!([fitted[0].len(), fitted[1].len()], [outer.0.len(), inner.0.len()]);
        assert!(over(&fit.target, fitted[0][tucked]) < -0.2, "what is tucked under the source scalp stays inside");
        for (vertex, &p) in fitted[0].iter().enumerate().filter(|(vertex, _)| *vertex != tucked) {
            assert!(over(&fit.target, p) > SCALP_CLEARANCE - 1e-3, "outer vertex {vertex} {:.3} over the scalp", over(&fit.target, p));
        }
        for t in outer.1.iter().filter(|t| !t.contains(&tucked)) {
            let [a, b, c] = t.map(|i| fitted[0][i]);
            let centroid = std::array::from_fn(|axis| (a[axis] + b[axis] + c[axis]) / 3.0);
            assert!(over(&fit.target, centroid) > SCALP_CLEARANCE / 2.0 - 0.01, "{t:?}: middle {:.3} over the scalp", over(&fit.target, centroid));
        }
        assert_eq!(fitted[0][seam], fitted[0][1 + 8 + 7], "the seam copies stay together");
        for (vertex, &p) in fitted[1].iter().enumerate() {
            let height = over(&fit.target, p);
            assert!((INNER_CLEARANCE - 1e-3..SCALP_CLEARANCE).contains(&height), "inner vertex {vertex} {height:.3} over the scalp, under the outer shell");
        }
        let (outer, inner) = (nudge(sphere(5.4, 8, 32, pi / 4.0)), nudge(sphere(5.1, 4, 24, pi / 7.0)));
        let heights: Vec<f32> = outer.0.iter().chain(&inner.0).map(|&p| over(&fit.source, p)).collect();
        let fitted = fit.fit_shells(&[outer, inner]);
        for (vertex, (&p, height)) in fitted.concat().iter().zip(heights).enumerate() {
            assert!(height > SCALP_CLEARANCE && (over(&fit.target, p) - height).abs() < 1e-3, "vertex {vertex} keeps its height {height:.3}");
        }
        let mut sunk = nudge(sphere(4.95, 3, 8, pi / 3.0));
        sunk.0[tucked] = sunk.0[tucked].map(|c| c * 5.2 / 4.95);
        let fitted = fit.fit_shells(&[sunk.clone()]).remove(0);
        for (vertex, (&from, &to)) in sunk.0.iter().zip(&fitted).enumerate() {
            assert!((over(&fit.target, to) - over(&fit.source, from)).abs() < 1e-3, "vertex {vertex} of hair sunk in the head keeps its depth");
        }
    }

    #[test]
    fn the_hat_cut_tucks_under_the_hair_and_hides_where_the_hair_has_none() {
        let sphere = |radius: f32, rings: usize, segments: usize, reach: f32| -> Shell {
            let mut vertices = vec![[0.013, 0.007, radius]];
            for ring in 1..=rings {
                let theta = reach * ring as f32 / rings as f32;
                for segment in 0..segments {
                    let phi = std::f32::consts::TAU * segment as f32 / segments as f32;
                    vertices.push([radius * theta.sin() * phi.cos() + 0.013, radius * theta.sin() * phi.sin() + 0.007, radius * theta.cos()]);
                }
            }
            let at = |ring: usize, segment: usize| if ring == 0 { 0 } else { 1 + (ring - 1) * segments + segment % segments };
            let triangles = (0..rings)
                .flat_map(|ring| (0..segments).flat_map(move |s| [[at(ring, s), at(ring + 1, s), at(ring + 1, s + 1)], [at(ring, s), at(ring + 1, s + 1), at(ring, s + 1)]]))
                .filter(|t| t[0] != t[2])
                .collect();
            (vertices, triangles)
        };
        let faces = |(vertices, triangles): &Shell| triangles.iter().map(|t| t.map(|i| vertices[i])).collect::<Vec<_>>();
        let pi = std::f32::consts::PI;
        let fit = ScalpFit::new(Vec::new(), faces(&sphere(6.0, 32, 48, pi)));
        let unit = |d: [f32; 3]| d.map(|c| c / dot(d, d).sqrt());
        let along = |dir: [f32; 3], t: f32| -> [f32; 3] { std::array::from_fn(|axis| fit.centre[axis] + dir[axis] * t) };
        let close = |a: [f32; 3], b: [f32; 3]| (0..3).all(|axis| (a[axis] - b[axis]).abs() < 1e-3);
        let (up, side) = (unit([0.05, 0.03, 1.0]), unit([1.0, 0.1, -0.3]));
        let scalp = fit.target.farthest_hit(fit.centre, up).unwrap();
        for (hair_radius, tucked_to) in [(6.15, None), (6.03, Some(scalp + INNER_CLEARANCE))] {
            let hair = sphere(hair_radius, 8, 32, pi / 4.0);
            let outer = Surface::new(faces(&hair), fit.centre).farthest_hit(fit.centre, up).unwrap();
            let tucked_to = tucked_to.unwrap_or(outer - HAT_TUCK);
            let cut: Shell = (vec![along(up, outer + 0.05), along(up, tucked_to - 0.01), along(side, 7.0)], vec![[0, 1, 2]]);
            let moved = fit.tuck_under(&[hair], &[cut.clone()]).remove(0);
            assert!(close(moved[0], along(up, tucked_to)), "over the hair {hair_radius}: {:?} vs {:?}", moved[0], along(up, tucked_to));
            assert_eq!(moved[1], cut.0[1], "already under the hair");
            assert_eq!(moved[2], fit.centre, "no hair over it: hidden in the head");
        }
        let hair = sphere(6.15, 8, 32, pi / 4.0);
        let moved = fit.tuck_under(std::slice::from_ref(&hair), std::slice::from_ref(&hair)).remove(0);
        for (vertex, (&p, &q)) in hair.0.iter().zip(&moved).enumerate() {
            let sunk = dot(sub(p, q), sub(p, q)).sqrt();
            assert!((sunk - HAT_TUCK).abs() < 1e-3, "copy vertex {vertex} sank {sunk:.4}");
        }
    }

    #[test]
    fn neck_ring_welds_onto_every_seam_corner() {
        use std::f32::consts::{FRAC_PI_2, PI, TAU};
        for (ring_count, seam_count) in [(24usize, 24usize), (24, 22)] {
            let row = |z: f32| {
                (0..ring_count).map(move |i| {
                    let s = -1.0 + 2.0 * i as f32 / ring_count as f32;
                    let angle = FRAC_PI_2 + PI * s * s * s;
                    [4.6 * angle.cos(), 5.5 * angle.sin(), z]
                })
            };
            let positions = row(0.0).chain(row(3.0)).chain(row(10.0)).collect::<Vec<_>>();
            let triangles = (0..2 * ring_count).flat_map(|i| {
                let (next, up) = (i / ring_count * ring_count + (i + 1) % ring_count, i + ring_count);
                [[i, next, up], [next, next + ring_count, up]]
            });
            let field = |pairs: Vec<(&str, NifValue)>| NifValue::Struct(pairs.into_iter().map(|(key, value)| (key.to_string(), value)).collect());
            let mut nif = NifFile::new("fo4");
            let shape = nif.add_block("BSTriShape", None);
            nif.blocks[shape]
                .set_field("Vertex Data", NifValue::Array(positions.iter().map(|p| field(vec![("Vertex", NifValue::Vec3(*p))])).collect()));
            nif.blocks[shape].set_field(
                "Triangles",
                NifValue::Array(triangles.map(|t| field(["v1", "v2", "v3"].into_iter().zip(t.map(|v| NifValue::UInt(v as u64))).collect())).collect()),
            );
            let corners = (0..seam_count)
                .map(|i| {
                    let angle = i as f32 * TAU / seam_count as f32;
                    [5.0 * angle.cos(), 6.0 * angle.sin(), -1.0 + 0.3 * angle.sin()]
                })
                .collect::<Vec<_>>();
            let seam = neck_seam(&[(corners.clone(), (1..seam_count - 1).map(|i| [0, i, i + 1]).collect())]);
            assert_eq!(seam.len(), seam_count);

            conform_neck_ring(&mut nif, shape, &seam);
            let mut welded = Vec::new();
            transform_shape_vertices(&mut nif, shape, |p| {
                welded.push(p);
                p
            });
            let welded = &welded[..ring_count];
            for corner in &corners {
                let gap = welded.iter().map(|p| length(sub(*p, *corner))).fold(f32::MAX, f32::min);
                assert!(gap < 1e-4, "{ring_count}/{seam_count}: seam corner {corner:?} is {gap} from the head ring");
            }
            for p in welded {
                let off = length(sub(closest_on_seam(*p, &seam), *p));
                assert!(off < 1e-4, "{ring_count}/{seam_count}: ring vertex {p:?} is {off} off the seam");
            }
        }
    }

    #[test]
    fn shared_head_part_texture_is_built_once_by_concurrent_jobs() {
        let output = tempfile::tempdir().unwrap();
        let destination = output.path().join("Textures/FNV/HeadParts/characters/hair/Eyebrow.dds");
        let builds = std::sync::atomic::AtomicUsize::new(0);
        std::thread::scope(|scope| {
            for _ in 0..8 {
                scope.spawn(|| {
                    publish_shared_texture_once(&destination, |partial| {
                        builds.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        std::fs::write(partial, b"converted").map_err(ConversionError::external)?;
                        std::thread::sleep(std::time::Duration::from_millis(20));
                        Ok(())
                    })
                    .unwrap();
                    assert_eq!(source_vfs::read(&destination).unwrap(), b"converted");
                });
            }
        });
        assert_eq!(builds.into_inner(), 1);
        assert!(!destination.with_extension("partial.dds").exists());
    }

    fn face_pixels(seed: usize) -> Vec<u8> {
        (0..16 * 16 * 4).map(|i| ((i * 31 + seed) % 256) as u8).collect()
    }

    #[test]
    fn identical_face_pixels_are_encoded_once_and_copied() {
        let dir = tempfile::tempdir().unwrap();
        let path = |name: &str| dir.path().join(name);
        let inputs = SharedFaceInputs::new(false);
        inputs.write_bc7(&path("first.dds"), 16, 16, &face_pixels(0), true).unwrap();
        inputs.write_bc7(&path("twin.dds"), 16, 16, &face_pixels(0), true).unwrap();
        inputs.write_bc7(&path("other.dds"), 16, 16, &face_pixels(7), true).unwrap();
        inputs.write_bc7(&path("no_mips.dds"), 16, 16, &face_pixels(0), false).unwrap();

        let first = source_vfs::read(path("first.dds")).unwrap();
        assert_eq!(source_vfs::read(path("twin.dds")).unwrap(), first);
        assert_ne!(source_vfs::read(path("other.dds")).unwrap(), first);
        assert_ne!(source_vfs::read(path("no_mips.dds")).unwrap(), first);
        assert_eq!(inputs.bc7_counts(), (3, 1));
    }

    #[test]
    fn baked_face_spills_match_archiving_final_loose_files() {
        use crate::sinks::{Ba2ShardWriter, LooseSink, SinkSet, TerrainSidecarSink};
        use bsarchive_native::archive_api::ArchiveReader;
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        let spill = Arc::new(SinkSet {
            ba2: Some(Ba2ShardWriter::new(dir.path().join("spill")).unwrap()),
            loose: LooseSink { enabled: true, mod_root: dir.path().into() },
            terrain: TerrainSidecarSink::default(),
        });
        let duplicate = "Textures/Actors/duplicate_d.dds";
        let inputs = SharedFaceInputs {
            spill: Some(spill.clone()),
            loose_only: HashSet::from([data.join(duplicate)]),
            ..Default::default()
        };
        let rels = ["Textures/Actors/first_d.dds", "Textures/Actors/twin_head_msn.dds", "Textures/Actors/copied_msn.dds", "Textures/Actors/flat_s.dds"];
        for rel in &rels[..2] {
            inputs.write_bc7(&data.join(rel), 16, 16, &face_pixels(0), true).unwrap();
        }
        let first = source_vfs::read(data.join(rels[0])).unwrap();
        inputs.write_dds(&data.join(rels[2]), &first).unwrap();
        inputs.write_dds(&data.join(rels[3]), LEGACY_HEAD_SPEC_DDS.as_ref().unwrap()).unwrap();
        directxtex_native::write_dds_rgba_image(&dir.path().join("spec.dds"), 4, 4, &LEGACY_HEAD_SPEC.repeat(16), "BC5_UNORM", false).unwrap();
        assert_eq!(source_vfs::read(data.join(rels[3])).unwrap(), source_vfs::read(dir.path().join("spec.dds")).unwrap());
        inputs.write_bc7(&data.join(rels[0]), 16, 16, &face_pixels(7), true).unwrap();
        assert_eq!(inputs.bc7_counts(), (2, 1));
        directxtex_native::write_dds_rgba_image(&dir.path().join("legacy.dds"), 16, 16, &face_pixels(7), "BC7_UNORM", true).unwrap();
        assert_eq!(source_vfs::read(data.join(rels[0])).unwrap(), source_vfs::read(dir.path().join("legacy.dds")).unwrap());
        let writer = spill.ba2.as_ref().unwrap();
        inputs.write_dds(&data.join(duplicate), &first).unwrap();
        assert!(!writer.is_fresh(duplicate, &data.join(duplicate)));
        assert!(inputs.spill_error.get().is_none());
        let invalid = data.join("Textures/invalid.dds");
        inputs.write_dds(&invalid, b"invalid").unwrap();
        assert_eq!(source_vfs::read(&invalid).unwrap(), b"invalid");
        assert!(inputs.spill_error.get().unwrap().contains("invalid.dds"));
        let reference = Ba2ShardWriter::new(dir.path().join("reference")).unwrap();
        for rel in rels {
            assert!(writer.is_fresh(rel, &data.join(rel)));
            reference.add_file(rel, &data.join(rel)).unwrap();
        }
        let archive = |w: &Ba2ShardWriter, name| {
            let path = dir.path().join(name);
            w.finalize_archive(&path, true, &rels).unwrap();
            ArchiveReader::open(&path).unwrap()
        };
        let actual = archive(writer, "actual.ba2");
        let expected = archive(&reference, "expected.ba2");
        assert_eq!(actual.list_files(), expected.list_files());
        for rel in rels {
            assert_eq!(actual.read_file(rel).unwrap(), expected.read_file(rel).unwrap());
        }
    }

    #[test]
    fn a_first_file_overwritten_since_is_not_copied() {
        let dir = tempfile::tempdir().unwrap();
        let path = |name: &str| dir.path().join(name);
        let inputs = SharedFaceInputs::new(false);
        inputs.write_bc7(&path("first.dds"), 16, 16, &face_pixels(0), true).unwrap();
        let first = source_vfs::read(path("first.dds")).unwrap();
        std::fs::write(path("first.dds"), b"another bake's bytes").unwrap();

        inputs.write_bc7(&path("twin.dds"), 16, 16, &face_pixels(0), true).unwrap();

        assert_eq!(source_vfs::read(path("twin.dds")).unwrap(), first);
        assert_eq!(inputs.bc7_counts(), (2, 0));
    }
}

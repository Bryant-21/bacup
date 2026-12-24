//! Khajiit and Argonians for the player: whole heads of Skyrim's own people, their fur or scales on FO4's body and hands,
//! so FO4's clothes, gloves and first-person arms fit, and a tail.

use super::super::{
    BEAST_FACE_PART_TYPES, BakeResult, SkyrimFaceBakeProfile, SkyrimHumanoidFaceKind, TargetFaceAssets, attempt_preserved_skyrim_face_bake_cached,
    beast_face_part_eids, beast_face_part_record, beast_face_part_relpath, closest_on_triangle, find_skyrim_facegeom_nif, load_skyrim_face_bake_profile,
    own_race_addons, timed_encode,
};
use super::*;
use crate::race_origins::HeadPreset;

const SKYRIM: &str = "Skyrim.esm";
const FO4: &str = "Fallout4.esm";
const TYPE_HEAD_REAR: u64 = 9;
/// FO4 keeps its body models this far under the ground.
const BODY_RISE: f32 = 120.3436;
/// The lowest underwear on FO4's body. Its feet are as pale.
const LEGS: f32 = 50.0;
/// Where the male body has nothing but underwear, stained as brown as the skin.
const HIPS: std::ops::Range<f32> = 67.0..76.0;
const HIPS_WIDTH: f32 = 15.0;
/// FO4's naked skin, its body and its hands.
const NAKED: u32 = 0x000D64;
const NAKED_BODY: u32 = 0x000D67;
const NAKED_HANDS: u32 = 0x000D6C;
/// Biped slot 61, the one Skyrim's tails get on FO4.
const TAIL_SLOT: u32 = 1 << 31;

struct Beast {
    origin: &'static str,
    race: &'static str,
    kind: SkyrimHumanoidFaceKind,
    /// By sex, as `SEXES`: the moving mouth, and the NPCs whose heads they are.
    mouths: [&'static str; 2],
    people: [&'static [u32]; 2],
}

const BEASTS: [Beast; 2] = [
    Beast {
        origin: "khajiit",
        race: "KhajiitRace",
        kind: SkyrimHumanoidFaceKind::Khajiit,
        mouths: ["malemouthkhajiit", "mouthkhajiitfemale"],
        people: [
            &[0x01B1D2, 0x01C195, 0x01B1DB, 0x01B1CF, 0x01B1D1, 0x013298, 0x01B1D5, 0x01B1D7, 0x0954BF],
            &[0x01B1D6, 0x01B1D0, 0x01B1D3, 0x01B1D9, 0x01B1DA, 0x0353C7, 0x06C868],
        ],
    },
    Beast {
        origin: "argonian",
        race: "ArgonianRace",
        kind: SkyrimHumanoidFaceKind::Argonian,
        mouths: ["mouthargonian"; 2],
        people: [
            &[0x01403E, 0x01B072, 0x013373, 0x013284, 0x01328D, 0x01412E, 0x01412F, 0x01C3AA],
            &[0x013365, 0x013268, 0x01335A, 0x013382, 0x01411A, 0x103511],
        ],
    },
];

struct Patch {
    corners: [V3; 3],
    uvs: [[f32; 2]; 3],
    normal: V3,
    center: V3,
    reach: f32,
    image: usize,
}

fn sphere(corners: [V3; 3]) -> (V3, f32) {
    let center = add(add(corners[0], corners[1]), corners[2]).map(|sum| sum / 3.0);
    (center, corners.iter().map(|corner| length(sub(*corner, center))).fold(0.0, f32::max))
}

fn mix<const N: usize>(corners: [[f32; N]; 3], l: V3) -> [f32; N] {
    std::array::from_fn(|axis| (0..3).map(|i| l[i] * corners[i][axis]).sum())
}

/// The patches that may hold the point nearest to any point of a triangle. Skin facing the other way is another limb's.
fn near(patches: &[Patch], corners: [V3; 3]) -> Vec<&Patch> {
    let facing = unit(cross(sub(corners[1], corners[0]), sub(corners[2], corners[0]))).unwrap_or_default();
    let (center, reach) = sphere(corners);
    let gap = |patch: &Patch| length(sub(patch.center, center));
    let alike: Vec<&Patch> = patches.iter().filter(|patch| dot(patch.normal, facing) > 0.1).collect();
    let within = alike.iter().map(|patch| gap(patch) + patch.reach).fold(f32::INFINITY, f32::min) + reach;
    alike.into_iter().filter(|patch| gap(patch) - patch.reach - reach <= within).collect()
}

fn place(at: V3, patches: &[&Patch]) -> Option<(usize, [f32; 2])> {
    let spot = |patch: &&Patch| {
        let l = closest_on_triangle(at, patch.corners);
        (length(sub(mix(patch.corners, l), at)), patch.image, mix(patch.uvs, l))
    };
    patches.iter().map(spot).min_by(|a, b| a.0.total_cmp(&b.0)).map(|(_, image, uv)| (image, uv))
}

/// FO4 paints the underwear on its body: the pale texels on the brown.
fn underwear(pixel: &[u8]) -> f32 {
    let (high, low) = (pixel[0].max(pixel[1]).max(pixel[2]), pixel[0].min(pixel[1]).min(pixel[2]));
    let saturation = f32::from(high - low) / f32::from(high.max(1));
    ((0.3 - saturation) / 0.06).clamp(0.0, 1.0)
}

/// Spreads the covered texels over the rest, so the mipmaps keep the seams.
fn spread(rgba: &mut [u8], mut covered: Vec<bool>, width: usize) {
    const REACH: usize = 12;
    for _ in 0..REACH {
        let before = covered.clone();
        for at in (0..before.len()).filter(|at| !before[*at]) {
            let beside = [(at % width > 0, at.wrapping_sub(1)), (at % width + 1 < width, at + 1), (at >= width, at.wrapping_sub(width)), (at + width < before.len(), at + width)];
            let (mut sum, mut count) = ([0u32; 3], 0);
            for (_, other) in beside.into_iter().filter(|(inside, other)| *inside && before[*other]) {
                (0..3).for_each(|channel| sum[channel] += u32::from(rgba[other * 4 + channel]));
                count += 1;
            }
            if count > 0 {
                (0..3).for_each(|channel| rgba[at * 4 + channel] = (sum[channel] / count) as u8);
                covered[at] = true;
            }
        }
    }
}

/// Where a tail that Skyrim models straight back hangs on FO4, whose skeleton has no bones to move it.
fn hang(vertices: &[V3]) -> Vec<V3> {
    const STEP: f32 = 0.25;
    let root = vertices.iter().map(|v| v[1]).fold(f32::NEG_INFINITY, f32::max);
    let tip = root - vertices.iter().map(|v| v[1]).fold(f32::INFINITY, f32::min);
    let middle = vertices.iter().map(|v| v[2]).sum::<f32>() / vertices.len().max(1) as f32;
    // Out of the body first, then down, and out again at the tip.
    let droop = |along: f32| {
        let ease = |t: f32| t.clamp(0.0, 1.0).powi(2) * (3.0 - 2.0 * t.clamp(0.0, 1.0));
        let t = along / tip.max(1.0);
        68f32.to_radians() * ease((t - 0.06) / 0.28) - 75f32.to_radians() * ease((t - 0.5) / 0.5)
    };
    let mut line = vec![[root, middle]];
    for i in 0..(tip / STEP) as usize + 2 {
        let (angle, last) = (droop((i as f32 + 0.5) * STEP), line[i]);
        line.push([last[0] - STEP * angle.cos(), last[1] - STEP * angle.sin()]);
    }
    let hung = |v: &V3| {
        let along = root - v[1];
        let (at, part) = ((along / STEP) as usize, (along / STEP).fract());
        let (from, to) = (line[at], line[at + 1]);
        let (angle, up) = (droop(along), v[2] - middle);
        [v[0], from[0] + part * (to[0] - from[0]) - up * angle.sin(), from[1] + part * (to[1] - from[1]) + up * angle.cos()]
    };
    vertices.iter().map(hung).collect()
}

fn block_at(nif: &NifFile, block: usize, field: &str) -> Option<usize> {
    match nif.blocks[block].get_field(field) {
        Some(NifValue::Ref(id)) => usize::try_from(*id).ok(),
        _ => None,
    }
}

fn follow_pelvis(nif: &mut NifFile, shape: usize) -> Option<()> {
    let skin = block_at(nif, shape, "Skin")?;
    let data = block_at(nif, skin, "Data")?;
    let Some(NifValue::Array(bones)) = nif.blocks[skin].get_field("Bones").cloned() else { return None };
    let is_pelvis = |bone: &NifValue| match bone {
        NifValue::Ref(id) if *id >= 0 => {
            matches!(nif.blocks[*id as usize].get_field("Name"), Some(NifValue::String(name)) if name.to_ascii_lowercase().starts_with("pelvis"))
        }
        _ => false,
    };
    let pelvis = bones.iter().position(is_pelvis)?;
    let Some(NifValue::Array(binds)) = nif.blocks[data].get_field_mut("Bone List") else { return None };
    let mut bind = binds.get(pelvis)?.clone();
    // The pelvis alone would be out of view with the tail still in it.
    if let NifValue::Struct(fields) = &mut bind
        && let Some(NifValue::Struct(sphere)) = fields.get_mut("Bounding Sphere")
    {
        sphere.insert("Radius".into(), NifValue::Float(90.0));
    }
    binds.fill(bind);
    nif.blocks[skin].set_field("Bones", NifValue::Array(vec![bones[pelvis].clone(); bones.len()]));
    let unused: Vec<NifValue> = bones.iter().filter(|bone| **bone != bones[pelvis]).cloned().collect();
    for block in &mut nif.blocks {
        let Some(NifValue::Array(children)) = block.get_field("Children").cloned() else { continue };
        let kept: Vec<NifValue> = children.into_iter().filter(|child| !unused.contains(child)).collect();
        block.set_field("Num Children", NifValue::UInt(kept.len() as u64));
        block.set_field("Children", NifValue::Array(kept));
    }
    let mut unused: Vec<usize> = unused.iter().filter_map(|bone| if let NifValue::Ref(id) = bone { usize::try_from(*id).ok() } else { None }).collect();
    unused.sort_unstable();
    nif.remove_blocks(&unused);
    Some(())
}

fn vertex_uvs(nif: &NifFile, shape: usize) -> Option<Vec<[f32; 2]>> {
    let Some(NifValue::Array(vertices)) = nif.blocks[shape].get_field("Vertex Data") else { return None };
    let uv = |vertex: &NifValue| {
        let NifValue::Struct(fields) = vertex else { return None };
        let NifValue::Struct(uv) = fields.get("UV")? else { return None };
        let axis = |key: &str| if let Some(NifValue::Float(value)) = uv.get(key) { Some(*value as f32) } else { None };
        Some([axis("u")?, axis("v")?])
    };
    vertices.iter().map(uv).collect()
}

fn add_slots(armor: &mut Record, add: u32) -> bool {
    match armor.fields.iter_mut().find(|entry| entry.sig.as_str() == "BOD2").map(|entry| &mut entry.value) {
        Some(FieldValue::Uint(slots)) => *slots |= u64::from(add),
        Some(FieldValue::Bytes(bytes)) => bytes.iter_mut().zip(add.to_le_bytes()).for_each(|(byte, add)| *byte |= add),
        _ => return false,
    }
    true
}

struct Head {
    file: String,
    geometry: PathBuf,
    eids: [String; 3],
    keys: [FormKey; 3],
    hair: Vec<String>,
}

/// One sex's model and diffuse texture of a Skyrim skin.
struct Worn {
    model: String,
    diffuse: String,
    set: FormKey,
}

impl<'a> Build<'a> {
    pub(super) fn beasts(
        &mut self,
        races: &HashMap<String, Record>,
        inputs: &Arc<SharedFaceInputs>,
        parts: &mut Vec<Part<'a>>,
        built: &mut Built,
    ) -> Result<Vec<(&'static str, bool, SexLook)>, PhaseError> {
        let mut looks = Vec::new();
        for beast in &BEASTS {
            let Some(race) = races.get(beast.race) else { continue };
            let (armor, necks) = match self.beast_skin(beast, race, &mut built.records)? {
                Ok(skin) => skin,
                Err(error) => {
                    built.failures.push(format!("{} skin: {error}", beast.race));
                    continue;
                }
            };
            for (sex, neck) in SEXES.iter().zip(necks) {
                let profile = match load_skyrim_face_bake_profile(sex.class, self.target, &TargetFaceAssets::default()) {
                    Ok(profile) => profile,
                    Err(error) => {
                        built.failures.push(format!("{} {} heads: {error}", beast.race, sex.name));
                        continue;
                    }
                };
                let mut look = self.beast_heads(beast, race, sex, &profile, neck, inputs, parts, built)?;
                look.skin.armor = self.key(armor);
                looks.push((beast.origin, sex.female, look));
            }
        }
        Ok(looks)
    }

    /// A head part that draws nothing, in place of the one FO4's race would add.
    fn no_part(&mut self, beast: &Beast, sex: &Sex, name: &str, part_type: u64) -> Result<Record, PhaseError> {
        let flags = if sex.female { HDPT_FEMALE } else { HDPT_MALE };
        let mut record = self.new_head_part("HDPT.race_none", &format!("{}No{name}{}", beast.race, sex.name), "", flags, part_type)?;
        record.fields.retain(|entry| entry.sig.as_str() != "MODL");
        record.fields.insert(1, FieldEntry { sig: SubrecordSig(*b"FULL"), value: FieldValue::String(self.interner.intern("None")) });
        Ok(record)
    }

    #[allow(clippy::too_many_arguments)]
    fn beast_heads(
        &mut self,
        beast: &Beast,
        race: &Record,
        sex: &Sex,
        profile: &SkyrimFaceBakeProfile,
        neck: [f64; 3],
        inputs: &Arc<SharedFaceInputs>,
        parts: &mut Vec<Part<'a>>,
        built: &mut Built,
    ) -> Result<SexLook, PhaseError> {
        let at = usize::from(sex.female);
        let mut look = SexLook::default();
        let (no_hair, no_rear) = (self.no_part(beast, sex, "Hair", TYPE_HAIR)?, self.no_part(beast, sex, "HeadRear", TYPE_HEAD_REAR)?);
        let (no_hair_key, no_rear_key) = (self.key(no_hair.form_key), self.key(no_rear.form_key));
        built.records.extend([no_hair, no_rear]);
        look.head_parts.extend(no_hair_key.clone());

        let worn = if sex.female { HDPT_FEMALE } else { HDPT_MALE };
        for key in self.skyrim_parts.clone() {
            let Some(part) = (self.skyrim)(key) else { continue };
            let flags = uint(&part, "DATA").unwrap_or(0);
            if !matches!(uint(&part, "PNAM"), Some(TYPE_HAIR | TYPE_FACIAL_HAIR)) || flags & HDPT_PLAYABLE == 0 || flags & worn == 0 {
                continue;
            }
            let wearers = field_form_key(&part, "RNAM").and_then(|list| (self.skyrim)(list));
            if wearers.is_none_or(|list| !field_form_keys(&list, *b"LNAM").any(|wearer| wearer == race.form_key)) {
                continue;
            }
            let key = self.hair(&part, beast.race, sex, None, inputs, parts)?;
            look.head_parts.extend(key.and_then(|key| self.key(key)));
        }

        let mut heads = Vec::new();
        for local in beast.people[at] {
            let Some(npc) = (self.skyrim)(FormKey { local: *local, plugin: self.interner.intern(SKYRIM) }) else { continue };
            let Some(geometry) = find_skyrim_facegeom_nif(self.source, SKYRIM, &format!("{local:08X}")) else { continue };
            let eids = beast_face_part_eids(&format!("{}{}", beast.race, self.eid(&npc)), "");
            let mut keys = [npc.form_key; 3];
            for (key, eid) in keys.iter_mut().zip(&eids) {
                *key = (self.allocate)("HDPT.race_preset", eid)?;
            }
            let mut hair = [no_hair_key.clone(), None];
            for part in field_form_keys(&npc, *b"PNAM").filter_map(|part| (self.skyrim)(part)) {
                let slot = match uint(&part, "PNAM") {
                    Some(TYPE_HAIR) => 0,
                    Some(TYPE_FACIAL_HAIR) => 1,
                    _ => continue,
                };
                if let Some(key) = self.hair(&part, beast.race, sex, None, inputs, parts)? {
                    hair[slot] = self.key(key);
                }
            }
            heads.push(Head { file: format!("{:08X}", keys[0].local), geometry, eids, keys, hair: hair.into_iter().flatten().collect() });
        }

        let (mod_path, plugin, maps) = (self.mod_path, self.plugin, self.translation_maps);
        let bake = |head: &Head| -> Result<BakeResult, ConversionError> {
            let baked = attempt_preserved_skyrim_face_bake_cached(&head.file, &head.geometry, mod_path, plugin, profile, beast.kind, Some(&head.eids), maps, true)?;
            // What only an NPC's baked face reads.
            for file in [baked.facegeom_relpath.clone(), baked.facetint_relpath.replace("_d.dds", "_msn.dds")] {
                std::fs::remove_file(mod_path.join("data").join(file)).ok();
            }
            Ok(baked)
        };
        let baked: Vec<_> = heads.par_iter().map(bake).collect();
        let folder = self.source.join(SKYRIM_HEADS);
        let mouth = folder.join(format!("mouth/{}.tri", beast.mouths[at]));
        let head_tri = folder.join(format!("{}head{}.tri", sex.name, beast.origin));
        let moving = self.tris.get(&head_tri, &[&mouth], &anim_tri::fo4_head_tri(self.target, sex.female), [1.0; 3]);
        if moving.is_none() {
            built.failures.push(format!("{} {}: the heads do not move", beast.race, sex.name));
        }
        let wearers = FormKey { local: legacy_parts::HEAD_PARTS_HUMAN_GHOULS, plugin: self.interner.intern(FO4) };
        for (head, baked) in heads.into_iter().zip(baked) {
            let baked = match baked {
                Ok(baked) => baked,
                Err(error) => {
                    built.failures.push(format!("{}: {error}", head.eids[0]));
                    continue;
                }
            };
            let tone = hex(soft_light_tint_matching(neck, baked.neck.unwrap_or(neck)).map(|channel| (channel * 255.0).round() as u8));
            let mut preset = HeadPreset { parts: Vec::new(), tone };
            for slot in 0..3 {
                let model = beast_face_part_relpath(plugin, &head.file, slot);
                let mut record = beast_face_part_record(head.keys[slot], &head.eids[slot], &model, BEAST_FACE_PART_TYPES[slot], sex.female, self.interner);
                let tri = match (&moving, slot) {
                    (Some((head, _)), 0) => Some(head),
                    (Some((_, mouth)), 2) => mouth.first().and_then(Option::as_ref),
                    _ => None,
                };
                if let Some(tri) = tri {
                    anim_tri::add_tri_part(&mut record, tri, self.interner);
                }
                record.fields.push(FieldEntry { sig: SubrecordSig(*b"RNAM"), value: FieldValue::FormKey(wearers) });
                preset.parts.extend(self.key(head.keys[slot]));
                built.records.push(record);
            }
            preset.parts.extend(no_rear_key.clone());
            preset.parts.extend(head.hair);
            look.presets.push(preset);
        }
        Ok(look)
    }

    /// The race's skin as FO4 armor, and each sex's color at the neck.
    #[allow(clippy::type_complexity)]
    fn beast_skin(&mut self, beast: &Beast, race: &Record, records: &mut Vec<Record>) -> Result<Result<(FormKey, [[f64; 3]; 2]), ConversionError>, PhaseError> {
        let missing = |what: &str| Ok(Err(ConversionError::Missing(what.to_string())));
        let Some(own) = field_form_key(race, "WNAM").and_then(|skin| (self.skyrim)(skin)) else { return missing("the race's skin") };
        let addons = own_race_addons(&own, race.form_key, |key| (self.skyrim)(key)).unwrap_or_else(|| field_form_keys(&own, *b"MODL").collect());
        let addons: Vec<Record> = addons.into_iter().filter_map(|addon| (self.skyrim)(addon)).collect();
        let worn = |what: &str| -> Option<(FormKey, [Worn; 2])> {
            let addon = addons.iter().find(|addon| field_strings(addon, "MOD2", self.interner).any(|model| model.rsplit(['\\', '/']).next().is_some_and(|file| file.to_ascii_lowercase().contains(what))))?;
            let of_sex = |model: &str, set: &str| {
                let model = field_strings(addon, model, self.interner).next()?.replace('\\', "/");
                let set = (self.skyrim)(field_form_key(addon, set)?)?;
                let diffuse = field_strings(&set, "TX00", self.interner).next()?.replace('\\', "/");
                Some(Worn { model, diffuse, set: set.form_key })
            };
            Some((addon.form_key, [of_sex("MOD2", "NAM0")?, of_sex("MOD3", "NAM1")?]))
        };
        let (Some((_, torso)), Some((_, hands)), Some((_, feet)), Some((tail_key, tail))) = (worn("body"), worn("hands"), worn("feet"), worn("tail")) else {
            return missing("the race's body, hands, feet or tail");
        };
        let vanilla = |local| (self.fo4)(FormKey { local, plugin: self.interner.intern(FO4) });
        let (Some(mut armor), Some(body), Some(hand), Some(mut tail_addon)) = (vanilla(NAKED), vanilla(NAKED_BODY), vanilla(NAKED_HANDS), (self.converted)(tail_key)) else {
            return missing("FO4's naked skin or the converted tail");
        };
        let folder = format!("Actors/Character/FaceParts/{}/{}", self.plugin, beast.race);
        let file = |sex: &Sex, name: &str| format!("{folder}/{}{name}", sex.name);
        let mut necks = [[0.0; 3]; 2];
        for (at, sex) in SEXES.iter().enumerate() {
            let written = self
                .write_fur(sex, &body, &[&torso[at], &feet[at]], &file(sex, "body_d.dds"), true)
                .and_then(|neck| self.write_fur(sex, &hand, &[&hands[at]], &file(sex, "hands_d.dds"), false).map(|_| neck))
                .and_then(|neck| self.write_tail(sex, &body, &tail[at].model, &file(sex, "tail.nif")).map(|()| neck));
            match written {
                Ok(neck) => necks[at] = neck,
                Err(error) => return Ok(Err(error)),
            }
        }

        let mut sets = [[FieldValue::None, FieldValue::None], [FieldValue::None, FieldValue::None], [FieldValue::None, FieldValue::None]];
        for (at, sex) in SEXES.iter().enumerate() {
            let skin = if sex.female { "NAM1" } else { "NAM0" };
            let gloss = (self.converted)(tail[at].set).and_then(|set| field_strings(&set, "TX07", self.interner).next().map(str::to_string));
            let mut tail_textures = vec![(*b"TX00", tail[at].diffuse.as_str()), (*b"TX01", "Shared/FlatFlat_n.dds")];
            tail_textures.extend(gloss.as_deref().map(|gloss| (*b"TX07", gloss)));
            let (body_file, hands_file) = (file(sex, "body_d.dds"), file(sex, "hands_d.dds"));
            let wanted = [
                (&body, "Body", vec![(*b"TX00", body_file.as_str())]),
                (&hand, "Hands", vec![(*b"TX00", hands_file.as_str())]),
                (&body, "Tail", tail_textures),
            ];
            for (sets, (vanilla, name, textures)) in sets.iter_mut().zip(wanted) {
                let eid = format!("{}{name}{}", beast.race, sex.name);
                let Some(set) = self.texture_set(field_form_key(vanilla, skin), &eid, &textures)? else { return missing("FO4's skin textures") };
                sets[at] = FieldValue::FormKey(set.form_key);
                records.push(set);
            }
        }
        for (sig, sex) in [*b"MOD2", *b"MOD3"].into_iter().zip(&SEXES) {
            set_field(&mut tail_addon, sig, FieldValue::String(self.interner.intern(&file(sex, "tail.nif").replace('/', "\\"))));
        }
        // The other model's texture hashes.
        tail_addon.fields.retain(|entry| !matches!(entry.sig.as_str(), "MO2T" | "MO3T"));
        let mut worn_addons = Vec::new();
        for ((mut addon, name), sets) in [(body, "Body"), (hand, "Hands"), (tail_addon, "Tail")].into_iter().zip(sets) {
            let eid = format!("{}Player{name}", beast.race);
            let key = (self.allocate)("ARMA.race_skin_player", &eid)?;
            self.rename(&mut addon, key, &eid);
            for (sig, set) in [*b"NAM0", *b"NAM1"].into_iter().zip(sets) {
                set_field(&mut addon, sig, set);
            }
            worn_addons.push(key);
            records.push(addon);
        }
        let eid = format!("{}PlayerSkin", beast.race);
        let key = (self.allocate)("ARMO.race_skin_player", &eid)?;
        self.rename(&mut armor, key, &eid);
        let first = armor.fields.iter().position(|entry| entry.sig.as_str() == "INDX");
        let (true, Some(first)) = (add_slots(&mut armor, TAIL_SLOT), first) else { return missing("the slots or addons of FO4's naked skin") };
        let index = armor.fields[first].clone();
        armor.fields.retain(|entry| !matches!(entry.sig.as_str(), "INDX" | "MODL"));
        let rows = worn_addons.into_iter().flat_map(|key| [index.clone(), FieldEntry { sig: SubrecordSig(*b"MODL"), value: FieldValue::FormKey(key) }]);
        armor.fields.insert_many(first, rows);
        records.push(armor);
        Ok(Ok((key, necks)))
    }

    fn fitted(&self, sex: &Sex, model: &str) -> Result<NifFile, ConversionError> {
        use nif_core_native::convert_file::{ConvertFileOptions, convert_nif_file};
        let path = self.source.join("meshes").join(model);
        let temporary = tempfile::Builder::new().prefix("bacup-race-skin-").tempdir().map_err(ConversionError::external)?;
        let out = temporary.path().join("part.nif");
        let options = ConvertFileOptions {
            translation_maps_dir: Some(self.translation_maps.to_path_buf()),
            target_skeleton: Some(self.target.join(format!("{FO4_HEADS}/skeleton.nif"))),
            female_model: sex.female,
            ..ConvertFileOptions::default()
        };
        let report = convert_nif_file(&path, &out, "skyrimse", "fo4", None, &options).map_err(ConversionError::external)?;
        if !report.supported || !report.errors.is_empty() {
            return Err(ConversionError::InvalidData(format!("convert {}: {}", path.display(), report.errors.join("; "))));
        }
        NifFile::load(out).map_err(ConversionError::external)
    }

    /// The fur or scales of Skyrim's models on the texture of FO4's `addon`; a body's color at its neck.
    fn write_fur(&self, sex: &Sex, addon: &Record, sources: &[&Worn], relative: &str, clothed: bool) -> Result<[f64; 3], ConversionError> {
        let bad = |what: &str| ConversionError::InvalidData(format!("{relative}: {what}"));
        let (model, set) = if sex.female { ("MOD3", "NAM1") } else { ("MOD2", "NAM0") };
        let model = field_strings(addon, model, self.interner).next().ok_or_else(|| bad("no FO4 model"))?.replace('\\', "/");
        let set = field_form_key(addon, set).and_then(|set| (self.fo4)(set)).ok_or_else(|| bad("no FO4 texture set"))?;
        let diffuse = field_strings(&set, "TX00", self.interner).next().ok_or_else(|| bad("no FO4 texture"))?.replace('\\', "/");

        let (mut patches, mut images) = (Vec::new(), Vec::new());
        for source in sources {
            let nif = self.fitted(sex, &source.model)?;
            images.push(image(&self.source.join("textures").join(source.diffuse.to_ascii_lowercase()))?);
            for shape in shapes(&nif) {
                let name = match nif.blocks[shape].get_field("Name") {
                    Some(NifValue::String(name)) => name.to_ascii_lowercase(),
                    _ => String::new(),
                };
                let cloth = name.contains("underwear") && !name.contains("body");
                let Some(uvs) = vertex_uvs(&nif, shape).filter(|_| !cloth) else { continue };
                let points = positions(&nif, shape);
                for triangle in nif_triangles(nif.blocks[shape].get_field("Triangles")) {
                    let corners = triangle.map(|v| points[v]);
                    let Some(normal) = unit(cross(sub(corners[1], corners[0]), sub(corners[2], corners[0]))) else { continue };
                    let (center, reach) = sphere(corners);
                    patches.push(Patch { corners, uvs: triangle.map(|v| uvs[v]), normal, center, reach, image: images.len() - 1 });
                }
            }
        }
        if patches.is_empty() {
            return Err(bad("no Skyrim skin"));
        }
        let path = self.target.join("meshes").join(&model);
        let nif = NifFile::load(path.clone()).map_err(|error| ConversionError::context(format!("load {}: {error}", path.display()), error))?;
        let shape = *shapes(&nif).first().ok_or_else(|| bad("no FO4 shape"))?;
        let uvs = vertex_uvs(&nif, shape).ok_or_else(|| bad("no FO4 texture coordinates"))?;
        let points: Vec<V3> = positions(&nif, shape).into_iter().map(|v| add(v, [0.0, 0.0, BODY_RISE])).collect();
        let human = image(&self.target.join("textures").join(diffuse.to_ascii_lowercase()))?;
        let (width, height) = (human.width as usize, human.height as usize);
        let texels: Vec<(usize, [f32; 3], f32)> = nif_triangles(nif.blocks[shape].get_field("Triangles"))
            .par_iter()
            .flat_map_iter(|triangle| {
                let corners = triangle.map(|v| points[v]);
                let close = near(&patches, corners);
                let mut texels = Vec::new();
                for_each_uv_texel(&uvs, std::slice::from_ref(triangle), width, height, |texel, _, l| {
                    let spot = mix(corners, l);
                    let cloth = if !clothed || spot[2] < LEGS {
                        0.0
                    } else if !sex.female && HIPS.contains(&spot[2]) && spot[0].abs() < HIPS_WIDTH {
                        1.0
                    } else {
                        underwear(&human.rgba[texel * 4..texel * 4 + 4])
                    };
                    let Some((source, uv)) = place(spot, &close) else { return };
                    let source = &images[source];
                    let at = (wrap(uv[1], source.height) * source.width as usize + wrap(uv[0], source.width)) * 4;
                    texels.push((texel, [0, 1, 2].map(|channel| f32::from(source.rgba[at + channel])), cloth));
                });
                texels
            })
            .collect();
        let mut out = human.rgba.clone();
        let mut covered = vec![false; width * height];
        for (texel, fur, cloth) in texels {
            for channel in 0..3 {
                let human = f32::from(human.rgba[texel * 4 + channel]);
                out[texel * 4 + channel] = (fur[channel] + cloth * (human - fur[channel])).round() as u8;
            }
            covered[texel] = true;
        }
        spread(&mut out, covered, width);
        // The neck is the highest hole, and this finds the lowest.
        let upside_down: Vec<V3> = points.iter().map(|v| [v[0], v[1], -v[2]]).collect();
        let rim: Vec<[f32; 2]> = legacy_parts::neck_ring(&upside_down, &nif_triangles(nif.blocks[shape].get_field("Triangles"))).into_iter().map(|v| uvs[v]).collect();
        let neck = rgba_border_mean(&out, human.width, human.height, &rim).ok_or_else(|| bad("no neck"))?;
        let file = self.mod_path.join("data/Textures").join(relative);
        create_parent(&file)?;
        timed_encode(0, || directxtex_native::write_dds_rgba_image(&file, human.width, human.height, &out, "BC1_UNORM", true)).map_err(ConversionError::InvalidData)?;
        Ok(neck)
    }

    /// The tail hung from the pelvis, under the shader of FO4's `body`, whose skin tone it takes.
    fn write_tail(&self, sex: &Sex, body: &Record, model: &str, relative: &str) -> Result<(), ConversionError> {
        let bad = |what: &str| ConversionError::InvalidData(format!("{model}: {what}"));
        let own = field_strings(body, if sex.female { "MOD3" } else { "MOD2" }, self.interner).next().ok_or_else(|| bad("no FO4 body"))?.replace('\\', "/");
        let skin = NifFile::load(self.target.join("meshes").join(own)).map_err(ConversionError::external)?;
        let skin = skin.blocks.iter().find(|block| block.type_name == "BSLightingShaderProperty").ok_or_else(|| bad("FO4's body has no shader"))?;
        let mut nif = self.fitted(sex, model)?;
        let shape = match shapes(&nif)[..] {
            [shape] => shape,
            _ => return Err(bad("not one shape")),
        };
        if tangent_frames(&nif, shape).is_none() {
            return Err(bad("no tangents"));
        }
        let rest = positions(&nif, shape);
        let delta: Vec<V3> = hang(&rest).into_iter().zip(&rest).map(|(to, from)| sub(to, *from)).collect();
        move_vertices(&mut nif, shape, &delta);
        let shader = block_at(&nif, shape, "Shader Property").ok_or_else(|| bad("no shader"))?;
        // A bare conversion leaves the shader's own reference unset.
        let textures = nif.blocks.iter().position(|block| block.type_name == "BSShaderTextureSet").ok_or_else(|| bad("no textures"))?;
        nif.blocks[shader].fields = skin.fields.clone();
        nif.blocks[shader].set_field("Texture Set", NifValue::Ref(textures as i32));
        follow_pelvis(&mut nif, shape).ok_or_else(|| bad("no pelvis"))?;
        let out = self.mod_path.join("data/Meshes").join(relative);
        create_parent(&out)?;
        nif.save(Some(out)).map_err(ConversionError::external)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tail_hangs_out_of_the_body_at_its_own_length() {
        let straight: Vec<V3> = (0..=76).map(|i| [0.0, -8.0 - i as f32, 71.0]).collect();
        let hung = hang(&straight);
        assert!(length(sub(hung[0], straight[0])) < 0.01, "{:?}", hung[0]);
        let reach: f32 = hung.windows(2).map(|pair| length(sub(pair[1], pair[0]))).sum();
        assert!((reach - 76.0).abs() < 1.0, "{reach}");
        assert!(hung.windows(2).all(|pair| pair[1][1] < pair[0][1]), "it turned back into the legs");
        assert!(hung.iter().all(|v| v[2] > 8.0), "it lies on the ground: {:?}", hung[76]);
        assert!(hung[76][2] < 45.0, "it stands out: {:?}", hung[76]);
    }

    #[test]
    fn skin_takes_the_color_of_the_nearest_skin_that_faces_its_way() {
        let patch = |y: f32, normal: V3, image| {
            let corners = [[0.0, y, 0.0], [4.0, y, 0.0], [0.0, y, 4.0]];
            let (center, reach) = sphere(corners);
            Patch { corners, uvs: [[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]], normal, center, reach, image }
        };
        let patches = [patch(0.5, [0.0, 1.0, 0.0], 0), patch(1.0, [0.0, -1.0, 0.0], 1)];
        let corners = [[0.0, 0.0, 0.0], [4.0, 0.0, 0.0], [0.0, 0.0, 4.0]];
        let (image, uv) = place([1.0, 0.0, 2.0], &near(&patches, corners)).unwrap();
        assert_eq!(image, 1);
        assert!((uv[0] - 0.25).abs() < 1e-5 && (uv[1] - 0.5).abs() < 1e-5, "{uv:?}");
    }
}

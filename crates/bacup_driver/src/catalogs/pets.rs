//! CAMP pets catalog for Tales (`Pets/<plugin>.json`).

use std::collections::{BTreeSet, HashSet};
use std::path::Path;

use serde_json::{Map, Value, json};

use super::source::*;
use super::pet_rewards::node_delivery;

pub const FEATURE: &str = "Pets";

const RACES: [(u32, i64); 4] = [(0x77D825, 0), (0x77D824, 1), (0x84FB91, 2), (0x8A52BE, 3)];

fn active(editor_id: &str) -> bool {
    let name = editor_id.to_lowercase();
    !name.starts_with("zzz") && !["_template", "_debug", "_test"].iter().any(|part| name.contains(part))
}

#[derive(Clone, Debug)]
pub struct PetRecord {
    pub editor_id: String,
    pub keywords: HashSet<u32>,
}

pub struct Binding {
    pub home: PetRecord,
    pub actor: PetRecord,
    pub keyword: u32,
}

pub struct Rejection {
    pub home: String,
    pub candidates: Vec<String>,
}

pub fn bind_homes(homes: &[PetRecord], actors: &[PetRecord], identity_keywords: &HashSet<u32>) -> (Vec<Binding>, Vec<Rejection>) {
    let (mut bindings, mut rejected) = (Vec::new(), Vec::new());
    let actors: Vec<&PetRecord> = actors.iter().filter(|actor| active(&actor.editor_id)).collect();
    for home in homes {
        if !home.editor_id.to_lowercase().contains("camppets_spawnfurniture_") || !active(&home.editor_id) {
            continue;
        }
        let matches: Vec<(&PetRecord, BTreeSet<u32>)> = actors
            .iter()
            .map(|actor| {
                let keys: BTreeSet<u32> =
                    home.keywords.iter().filter(|key| actor.keywords.contains(key) && identity_keywords.contains(key)).copied().collect();
                (*actor, keys)
            })
            .filter(|(_, keys)| !keys.is_empty())
            .collect();
        if matches.len() != 1 || matches[0].1.len() != 1 {
            rejected.push(Rejection { home: home.editor_id.clone(), candidates: matches.iter().map(|m| m.0.editor_id.clone()).collect() });
            continue;
        }
        let (actor, keys) = &matches[0];
        bindings.push(Binding { home: home.clone(), actor: (*actor).clone(), keyword: *keys.iter().next().unwrap() });
    }
    (bindings, rejected)
}

/// Tales layout: pets (key actor) and apparel (key form) are sections, everything else settings.
/// Unconverted pets stay out of the section (they are listed in `missing_converted`).
fn to_document(catalog: &Value, source_plugin: &str) -> Map<String, Value> {
    let pets: Vec<Value> = catalog["pets"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|row| row["available"] == true)
        .map(|row| {
            let mut row = row.as_object().unwrap().clone();
            let keyword = u32::from_str_radix(row["source_keyword"].as_str().unwrap_or("0"), 16).unwrap_or(0);
            row.insert("source_keyword".into(), json!(form_key(source_plugin, keyword)));
            Value::Object(row)
        })
        .collect();
    let settings: Map<String, Value> = catalog
        .as_object()
        .unwrap()
        .iter()
        .filter(|(key, _)| !["pets", "apparel", "schema_version"].contains(&key.as_str()))
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect();
    object(json!({"version": catalog["schema_version"], "settings": settings, "pets": pets, "apparel": catalog["apparel"]}))
}

pub fn sample_curve(points: &[Value], maximum: i64) -> Result<Vec<f64>> {
    let coordinate = |point: &Value, key: &str| -> Result<f64> {
        point.get(key).and_then(Value::as_f64).map_or_else(|| invalid(format!("KeyError: '{key}'")), Ok)
    };
    if points.is_empty() || coordinate(&points[0], "x")? != 1.0 || coordinate(&points[0], "y")? != 0.0 {
        return invalid("Pet XP curve must start at level one with zero XP");
    }
    for point in points {
        if !coordinate(point, "x")?.is_finite() || !coordinate(point, "y")?.is_finite() {
            return invalid("Pet XP curve contains non-finite values");
        }
    }
    for pair in points.windows(2) {
        if coordinate(&pair[0], "x")? >= coordinate(&pair[1], "x")? || coordinate(&pair[0], "y")? >= coordinate(&pair[1], "y")? {
            return invalid("Pet XP curve must increase");
        }
    }
    if maximum < 1 || maximum as f64 > coordinate(points.last().unwrap(), "x")? {
        return invalid("Pet XP curve does not cover the level cap");
    }
    let mut values = Vec::new();
    let mut segment = 0;
    for level in 1..=maximum {
        let level = level as f64;
        while segment + 1 < points.len() - 1 && coordinate(&points[segment + 1], "x")? < level {
            segment += 1;
        }
        let (a, b) = (&points[segment], &points[(segment + 1).min(points.len() - 1)]);
        let (ax, ay, bx, by) = (coordinate(a, "x")?, coordinate(a, "y")?, coordinate(b, "x")?, coordinate(b, "y")?);
        values.push(if a == b { ay } else { ay + (by - ay) * (level - ax) / (bx - ax) });
    }
    Ok(values)
}

/// `strings` resolves the localized string ids retail tracks carry where the PTS had inline `<ID=n>text`.
pub fn parse_track(fields: &[Value], strings: &dyn Fn(u32) -> Result<Option<String>>) -> Result<Vec<Map<String, Value>>> {
    let mut nodes: Vec<Map<String, Value>> = Vec::new();
    let mut ended = false;
    for field in fields {
        for (tag, value) in field.as_object().into_iter().flatten() {
            let Some(hex) = value.get("raw_hex").and_then(Value::as_str) else { continue };
            let raw = decode_hex(hex);
            let little_endian = |bytes: &[u8]| bytes.iter().rev().fold(0u128, |acc, &b| (acc << 8) | u128::from(b));
            if tag == "PGTI" {
                if raw.len() != 8 {
                    return invalid("Invalid pet progression node UID");
                }
                let mut node = Map::new();
                node.insert("uid".into(), json!(little_endian(&raw).to_string()));
                nodes.push(node);
                ended = false;
                continue;
            }
            let Some(node) = nodes.last_mut() else { continue };
            if tag == "NAME" && raw.len() == 8 {
                let requires = node.entry("requires").or_insert(json!([]));
                requires.as_array_mut().unwrap().push(json!(little_endian(&raw).to_string()));
            } else if !ended {
                if tag == "ITME" {
                    ended = true;
                } else if let Some(key) = ["NAM0:level", "NAM4:image_id", "NAM5:icon_id", "VPRR:reward_id"]
                    .iter()
                    .find_map(|pair| pair.strip_prefix(tag.as_str()).and_then(|rest| rest.strip_prefix(':')))
                {
                    if raw.len() != 4 {
                        return invalid(format!("Invalid pet progression {tag}"));
                    }
                    node.insert(key.into(), json!(little_endian(&raw) as u64));
                } else if let Some(key) = ["NAM1:name", "NAM2:title", "NAM3:description"]
                    .iter()
                    .find_map(|pair| pair.strip_prefix(tag.as_str()).and_then(|rest| rest.strip_prefix(':')))
                {
                    let text = match raw.strip_prefix(b"<ID=") {
                        Some(rest) => rest.splitn(2, |&b| b == b'>').nth(1).map(|rest| {
                            let end = rest.iter().rposition(|&b| b != 0).map_or(0, |at| at + 1);
                            String::from_utf8_lossy(&rest[..end]).into_owned()
                        }),
                        None if raw.len() == 4 && little_endian(&raw) != 0 => {
                            strings(little_endian(&raw) as u32)?.filter(|text| !text.is_empty())
                        }
                        None => None,
                    };
                    if let Some(text) = text {
                        node.insert(key.into(), json!(text));
                    }
                }
            }
        }
    }
    let uids: HashSet<&str> = nodes.iter().filter_map(|node| node["uid"].as_str()).collect();
    let complete = |node: &Map<String, Value>| truthy(node.get("level")) && truthy(node.get("name"));
    if nodes.is_empty() || uids.len() != nodes.len() || !nodes.iter().all(complete) {
        return invalid("Incomplete pet progression track");
    }
    Ok(nodes)
}

/// Converts the source pet progression board (SWF) and returns its manifest. The converter lives
/// with the Tales SWF/UI work, so catalogs take it as a parameter.
pub type ProgressionUi<'a> = &'a dyn Fn(&Path, &Path) -> Value;

fn progression_tracks(
    source: &Plugin,
    reader: &Reader,
    resolver: &Resolver,
    root: &Path,
    output_mod: &Path,
    curve_file: &str,
    progression_ui: ProgressionUi,
    xp: &mut Vec<f64>,
) -> Result<Value> {
    let curve_path = root.join("misc/curvetables/json").join(curve_file.replace('\\', "/"));
    let (_, cap) = reader.lookup("GLOB", "WorldPets_MaxLVL")?;
    let cap = first(&cap, "Value").as_f64().map_or_else(|| invalid("TypeError"), |v| Ok(v as i64))?;
    let curve: Value = serde_json::from_str(&crate::util::named_fs::source::read_to_string(&curve_path)?).map_err(|e| CatalogError::Invalid(e.to_string()))?;
    *xp = sample_curve(curve["curve"].as_array().map_or(&[][..], Vec::as_slice), cap)?;
    let mut tracks = Vec::new();
    for (species, (race, _)) in RACES.iter().enumerate() {
        let (_, _, race_fields) = reader.fields(*race)?;
        let track_ref = first_set(&race_fields, "PGTF");
        let mut track_id = reference_of(track_ref);
        if track_id.is_none()
            && let Some(hex) = track_ref.and_then(|v| v.get("raw_hex")).and_then(Value::as_str)
        {
            track_id = try_u32_at(&decode_hex(hex), 0);
        }
        let Some(track_id) = track_id.filter(|&id| id != 0) else {
            return invalid(format!("Pet race {race:06X} has no progression track"));
        };
        let track = reader.record(track_id)?;
        let mut nodes = parse_track(track["fields"].as_array().map_or(&[][..], Vec::as_slice), &|id| source.resolve_string(id))?;
        for node in &mut nodes {
            node.insert("delivery".into(), node_delivery(node, reader, resolver));
            let icon_id = node.remove("icon_id").and_then(|v| v.as_u64()).map(|v| v as u32);
            let icon_fields = match icon_id {
                Some(id) => reader.fields(id)?.2,
                None => return invalid("KeyError: 'icon_id'"),
            };
            node.insert("icon".into(), json!(first_set(&icon_fields, "IconName").cloned().filter(|v| truthy(Some(v))).unwrap_or(json!(""))));
        }
        tracks.push(json!({"species": species, "nodes": nodes}));
    }
    let mut progression = progression_ui(root, &output_mod.join("data"));
    if progression["available"] == true {
        progression["tracks"] = Value::Array(tracks);
    }
    Ok(progression)
}

pub fn emit_pet_catalog(
    source: &Plugin,
    converted: &Plugin,
    source_sha256: &str,
    output_mod: &Path,
    source_root: Option<&Path>,
    progression_ui: ProgressionUi,
) -> Result<Value> {
    let reader = Reader::new(source);
    let converted_name = converted.file_name.clone();
    let resolver = Resolver::new(converted)?;

    let discover = |signature: &str, pattern: &str| -> Result<Vec<(u32, PetRecord)>> {
        let mut records = Vec::new();
        for row in source.search(&format!("*{pattern}*"), signature, false)? {
            let (_, _, fields) = reader.fields(row.raw_id)?;
            let keywords = first(&fields, "Keywords").as_array().into_iter().flatten().filter_map(reference_id).collect();
            records.push((row.raw_id, PetRecord { editor_id: row.editor_id, keywords }));
        }
        Ok(records)
    };
    let (_, keyword_list) = reader.lookup("FLST", "CAMPPets_Keywords")?;
    let identity: HashSet<u32> = values(&keyword_list, "FormID").iter().filter_map(reference_id).collect();
    let homes: Vec<PetRecord> = discover("FURN", "CAMPPets_SpawnFurniture_")?.into_iter().map(|r| r.1).collect();
    let actors: Vec<PetRecord> = discover("NPC_", "CAMPPets_Actor_")?.into_iter().map(|r| r.1).collect();
    let (bindings, rejections) = bind_homes(&homes, &actors, &identity);
    let mut rejected: Vec<Value> = rejections.iter().map(|r| json!({"home": r.home, "candidates": r.candidates})).collect();

    let (mut pets, mut missing) = (Vec::new(), Vec::new());
    for binding in &bindings {
        let (home, actor) = (&binding.home, &binding.actor);
        let home_form = resolver.resolve("FURN", &home.editor_id)?;
        let actor_form = resolver.resolve("NPC_", &actor.editor_id)?;
        let lowered = actor.editor_id.to_lowercase();
        let species = lowered.split_once("camppets_actor_").map_or("", |(_, rest)| rest.split('_').next().unwrap_or(""));
        if !["dog", "cat", "radhog", "deathclaw"].contains(&species) {
            rejected.push(json!({"home": home.editor_id, "reason": "unrecognized species"}));
            continue;
        }
        if home_form.is_none() || actor_form.is_none() {
            missing.push(home.editor_id.clone());
        }
        let available = home_form.is_some() && actor_form.is_some();
        pets.push(json!({
            "home": home_form, "actor": actor_form, "species": species,
            "home_editor_id": home.editor_id, "actor_editor_id": actor.editor_id,
            "source_keyword": format!("{:06X}", binding.keyword),
            "available": available,
        }));
    }

    let converted_source = |object_id: u32| -> Result<Option<String>> {
        let Ok((signature, editor_id, _)) = reader.fields(object_id) else { return Ok(None) };
        if editor_id.is_empty() {
            return Ok(None);
        }
        resolver.resolve(&signature, &editor_id)
    };
    let mut runtime_bindings = Map::new();
    for (key, object_id) in [
        ("sandbox", 0x77D823), ("follow", 0x8ABEF7), ("world_keyword", 0x8ABEF6), ("owner_link", 0x8ABEF5),
        ("player_link", 0x7875BA), ("home_link", 0x7875BB), ("marker_link", 0x7875BC), ("workshop_link", 0x7875BD),
        ("object_workshop_link", 0x7875B8), ("player_pet", 0x786D52), ("player_pet_first", 0x7A8365), ("player_pet_pa", 0x7BD0EA),
    ] {
        runtime_bindings.insert(key.into(), json!(converted_source(object_id)?));
    }
    runtime_bindings.insert("stimpak".into(), json!("Fallout4.esm:023736"));
    let mut interactions = Map::new();
    let species_actions: [[u32; 3]; 4] = [
        [0x7A833A, 0x7A8339, 0x7A8338],
        [0x786D51, 0x786C5A, 0x786C5B],
        [0x8B1CC3, 0x8B1CA1, 0x8B1CCA],
        [0x8AC4B2, 0x8AC4B4, 0x8AC4B3],
    ];
    for (species, ids) in species_actions.iter().enumerate() {
        let mut actions = Map::new();
        for (action, &id) in ["pet", "speak", "sit"].iter().zip(ids) {
            actions.insert(action.to_string(), json!(converted_source(id)?));
        }
        interactions.insert(species.to_string(), Value::Object(actions));
    }

    let mut apparel = Vec::new();
    for row in source.search("*", "ARMO", false)? {
        let editor_id = row.editor_id;
        if !active(&editor_id) {
            continue;
        }
        let (_, _, fields) = reader.fields(row.raw_id)?;
        let race = reference_id(first(&fields, "Race"));
        let form = resolver.resolve("ARMO", &editor_id)?;
        let species = race.and_then(|race| RACES.iter().find(|(id, _)| *id == race)).map(|(_, species)| *species);
        if let (Some(species), Some(form)) = (species, form) {
            let slots = first_set(&fields, "BipedBodyTemplate").filter(|v| truthy(Some(v))).cloned().unwrap_or(json!([]));
            apparel.push(json!({"form": form, "species": species, "slots": slots}));
        }
    }

    let mut xp = vec![0.0];
    let root = source_root.map(Path::to_path_buf).unwrap_or_else(|| source.path.parent().unwrap_or(Path::new("")).to_path_buf());
    let mut progression = json!({"available": false, "reason": "Source pet progression data is absent"});
    if let Ok((_, curve)) = reader.lookup("CURV", "CT_WorldPets_XP_LevelingProgression") {
        let curve_file = first_set(&curve, "JASF").map(|v| v.as_str().map_or_else(|| v.to_string(), str::to_string)).unwrap_or("None".into());
        // The sampled XP curve survives a later track failure.
        match progression_tracks(source, &reader, &resolver, &root, output_mod, &curve_file, progression_ui, &mut xp) {
            Ok(board) => progression = board,
            Err(error) => progression = json!({"available": false, "reason": format!("Pet progression data unavailable: {error}")}),
        }
    }
    let catalog = json!({
        "schema_version": 1,
        "source": {"plugin": source.file_name, "sha256": source_sha256},
        "pets": pets, "rejected": rejected, "missing_converted": missing,
        "bindings": runtime_bindings, "interactions": interactions, "apparel": apparel,
        "xp_thresholds": xp, "xp_per_second": 1.0, "progression": progression,
    });
    write_document(FEATURE, &converted_name, &to_document(&catalog, &source.file_name), output_mod)?;
    Ok(catalog)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalogs::golden;

    fn record(editor_id: &str, keywords: &[u32]) -> PetRecord {
        PetRecord { editor_id: editor_id.into(), keywords: keywords.iter().copied().collect() }
    }

    #[test]
    fn homes_bind_to_the_single_actor_sharing_one_identity_keyword_and_ambiguous_homes_are_rejected() {
        let homes = [record("CAMPPets_SpawnFurniture_Dog", &[1, 9]), record("CAMPPets_SpawnFurniture_Cat", &[2, 9])];
        let actors = [record("CAMPPets_Actor_Dog_A", &[1]), record("CAMPPets_Actor_Cat_A", &[2, 3]), record("zzzCAMPPets_Actor_Dog_B", &[1])];
        let identity = HashSet::from([1, 2, 3]);
        let (bindings, rejected) = bind_homes(&homes, &actors, &identity);
        assert!(rejected.is_empty());
        let pairs: Vec<_> = bindings.iter().map(|b| (b.actor.editor_id.as_str(), b.keyword)).collect();
        assert_eq!(pairs, [("CAMPPets_Actor_Dog_A", 1), ("CAMPPets_Actor_Cat_A", 2)]);

        let homes = [record("CAMPPets_SpawnFurniture_Dog", &[1])];
        let actors = [record("CAMPPets_Actor_Dog_A", &[1]), record("CAMPPets_Actor_Dog_B", &[1])];
        let (bindings, rejected) = bind_homes(&homes, &actors, &HashSet::from([1]));
        assert!(bindings.is_empty());
        assert_eq!(rejected[0].candidates.len(), 2);
    }

    #[test]
    fn xp_curve_interpolates_between_points_and_checks_the_level_cap() {
        let points = [json!({"x": 1, "y": 0}), json!({"x": 3, "y": 100}), json!({"x": 5, "y": 300})];
        assert_eq!(sample_curve(&points, 5).unwrap(), [0.0, 50.0, 100.0, 200.0, 300.0]);
        assert!(sample_curve(&points, 6).is_err());
        assert!(sample_curve(&[json!({"x": 2, "y": 0})], 2).is_err());
    }

    fn raw(bytes: &[u8]) -> Value {
        json!({"raw_hex": bytes.iter().map(|b| format!("{b:02x}")).collect::<String>()})
    }

    #[test]
    fn track_nodes_collect_level_names_and_requirements_until_item_marker() {
        let name = b"<ID=7>Nice\0";
        let fields = vec![
            json!({"PGTI": raw(&5u64.to_le_bytes())}),
            json!({"NAM0": raw(&3u32.to_le_bytes())}),
            json!({"NAM1": raw(name)}),
            json!({"NAME": raw(&4u64.to_le_bytes())}),
            json!({"ITME": raw(&[1])}),
            json!({"NAM0": raw(&9u32.to_le_bytes())}),
        ];
        let nodes = parse_track(&fields, &|_| Ok(None)).unwrap();
        assert_eq!(Value::Object(nodes[0].clone()), json!({"uid": "5", "level": 3, "name": "Nice", "requires": ["4"]}));
        assert!(parse_track(&[json!({"PGTI": raw(&[1, 2])})], &|_| Ok(None)).is_err());
    }

    #[test]
    fn retail_track_names_resolve_localized_string_ids() {
        let fields = vec![
            json!({"PGTI": raw(&5u64.to_le_bytes())}),
            json!({"NAM0": raw(&5u32.to_le_bytes())}),
            json!({"NAM1": raw(&0u32.to_le_bytes())}),
            json!({"NAM2": raw(&[])}),
            json!({"NAM1": raw(&7u32.to_le_bytes())}),
            json!({"NAM2": raw(&8u32.to_le_bytes())}),
        ];
        let nodes = parse_track(&fields, &|id| {
            assert_ne!(id, 0, "a zero id is no string");
            Ok((id == 7).then(|| "Good Boy".to_string()))
        })
        .unwrap();
        assert_eq!(Value::Object(nodes[0].clone()), json!({"uid": "5", "level": 5, "name": "Good Boy"}));
    }

    #[test]
    fn matches_baseline_on_fo76_source() {
        let Some(inputs) = golden::inputs() else { return };
        let out = tempfile::tempdir().unwrap();
        let progression_ui: ProgressionUi = &|source: &Path, output: &Path| {
            crate::tales_ui::pet_progression::convert(source, output)
                .unwrap_or_else(|error| json!({"available": false, "reason": error.to_string()}))
        };
        let (source, converted) = (Plugin::load(&inputs.source, "fo76").unwrap(), Plugin::load(&inputs.converted, "fo4").unwrap());
        let digest = sha256_file(&inputs.source).unwrap();
        emit_pet_catalog(&source, &converted, &digest, out.path(), Some(&inputs.source_root), progression_ui).unwrap();
        golden::assert_matches("pets", out.path(), FEATURE, "SeventySix.esm");
    }
}

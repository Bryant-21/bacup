use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::{Component, Path};

use esp_authoring_core::plugin_runtime::{
    ParsedSubrecord, compiled_schema_for_game_str, effective_subrecords_for_record,
    schema_record_spec, schema_subrecord_spec,
};
use serde_json::{Map, Value, json};

use conv_rules_fo76::raw_formids::ctda::fo76_condition_references;
use conv_rules_fo76::omod_weapons::omod_data::layout as parse_data_layout;
use conv_legacy_model::ids::{FormKey, SigCode};
use crate::phase::{Phase, PhaseCtx, PhaseError, PhaseReport};
use mk_core::plugin_catalog;
use crate::session::open_session;
use crate::game::Game;

pub struct EquipmentConditionPhase;

const TYPES: &[&str] = &[
    "WEAP", "ARMO", "OMOD", "PERK", "COBJ", "UTIL", "CURV", "ENCH", "MGEF", "SPEL", "KYWD", "FLST",
    "CNDF", "GLOB", "AVIF", "CMPO",
];

fn attachment_references(bytes: &[u8]) -> Result<Vec<u32>, PhaseError> {
    let layout = parse_data_layout(bytes)
        .ok_or_else(|| PhaseError::Internal("invalid source equipment attachment".into()))?;
    let mut result = Vec::new();
    let includes = u32::from_le_bytes(bytes[0..4].try_into().unwrap()) as usize;
    for row in bytes[layout.properties_start - includes * 7..layout.properties_start].chunks_exact(7) {
        result.push(u32::from_le_bytes(row[0..4].try_into().unwrap()));
    }
    // Property ids newer than FO4 (including direct perk grants) have no schema reference path.
    for row in bytes[layout.properties_start..layout.properties_end].chunks_exact(24) {
        if matches!(row[0], 4 | 6) {
            result.push(u32::from_le_bytes(row[12..16].try_into().unwrap()));
        }
    }
    Ok(result)
}

fn editor_id(fields: &[ParsedSubrecord]) -> String {
    fields
        .iter()
        .find(|f| f.signature == "EDID")
        .map(|f| {
            String::from_utf8_lossy(&f.data)
                .trim_end_matches('\0')
                .to_owned()
        })
        .unwrap_or_default()
}

fn is_root(signature: &str, fields: &[ParsedSubrecord]) -> bool {
    match signature {
        "WEAP" | "ARMO" | "OMOD" => true,
        "COBJ" => fields.iter().any(|f| {
            matches!(f.signature.as_str(), "RCND" | "REPR") && f.data.iter().any(|b| *b != 0)
        }),
        "UTIL" => matches!(
            editor_id(fields).as_str(),
            "ATX_Utility_RepairKit_Basic" | "Utility_RepairKit_Improved"
        ),
        "PERK" => {
            let mut entry_point = false;
            fields.iter().any(|f| {
                if f.signature == "PRKE" {
                    entry_point = f.data.first() == Some(&2);
                }
                if f.signature == "PRKF" {
                    entry_point = false;
                }
                entry_point
                    && f.signature == "DATA"
                    && f.data.len() == 4
                    && matches!(f.data[0], 163 | 166 | 176)
            })
        }
        _ => false,
    }
}

fn is_armor_creation_recipe(fields: &[ParsedSubrecord], armor: &BTreeSet<u32>) -> bool {
    let has_components = fields
        .iter()
        .any(|field| field.signature == "FVPA" && !field.data.is_empty());
    has_components
        && fields.iter().any(|field| {
            field.signature == "CNAM"
                && field.data.len() == 4
                && armor.contains(&u32::from_le_bytes(field.data.as_ref().try_into().unwrap()))
        })
}

fn keep_field(signature: &str, field: &str) -> bool {
    if matches!(field, "EDID" | "KWDA" | "KSIZ") {
        return true;
    }
    match signature {
        "WEAP" | "ARMO" => matches!(
            field,
            "DATA"
                | "DNAM"
                | "CVT0"
                | "CVT1"
                | "CVT2"
                | "CVT3"
                | "CVT4"
                | "DAMA"
                | "EITM"
                | "ETYP"
                | "BOD2"
                | "OBTS"
                | "EILV"
                | "IBSD"
        ),
        "OMOD" => field == "DATA",
        "PERK" => matches!(
            field,
            "DATA"
                | "PRKE"
                | "PRKC"
                | "CTDA"
                | "CIS1"
                | "CIS2"
                | "EPFT"
                | "EPFB"
                | "EPFD"
                | "EPF2"
                | "EPF3"
                | "EPF4"
                | "PRKF"
                | "NNAM"
        ),
        "COBJ" => matches!(
            field,
            "FVPA" | "REPR" | "REPM" | "CNAM" | "BNAM" | "FNAM" | "DNAM" | "INTV" | "RCND" | "CTDA"
        ),
        "CURV" => matches!(field, "CRVE" | "JASF"),
        "CMPO" => field == "ILAC",
        "MGEF" => matches!(field, "DATA" | "CTDA"),
        "ENCH" | "SPEL" => matches!(field, "ENIT" | "SPIT" | "EFID" | "EFIT" | "CTDA"),
        "FLST" => field == "LNAM",
        "CNDF" => field == "CTDA",
        "GLOB" => matches!(field, "FNAM" | "FLTV"),
        "UTIL" => matches!(field, "DATA" | "UITE" | "UITO" | "UITV" | "UIFL" | "UIUS"),
        _ => false,
    }
}

/// B21_ItemLevels' `items` section: each converted weapon's and armor's eligible levels. Its highest marker is 200.
fn item_levels<'a>(
    records: impl Iterator<Item = &'a Value>,
    target_forms: &BTreeMap<String, Option<String>>,
) -> Map<String, Value> {
    let mut items = Map::new();
    for record in records.filter(|record| matches!(record["signature"].as_str(), Some("WEAP" | "ARMO"))) {
        let Some(Some(target)) = record["form"].as_str().and_then(|form| target_forms.get(form)) else { continue };
        let Some(bytes) = record["fields"]
            .as_array()
            .and_then(|fields| fields.iter().find(|field| field["signature"] == "EILV"))
            .and_then(|field| hex::decode(field["hex"].as_str()?).ok())
        else {
            continue;
        };
        let levels: BTreeSet<u32> = bytes
            .chunks_exact(4)
            .map(|chunk| u32::from_le_bytes(chunk.try_into().unwrap()).min(200))
            .filter(|level| *level != 0)
            .collect();
        if !levels.is_empty() && !items.contains_key(target) {
            items.insert(target.clone(), json!({ "levels": levels }));
        }
    }
    items
}

fn source_key(raw: u32, masters: &[String], plugin: &str) -> Result<String, PhaseError> {
    let index = (raw >> 24) as usize;
    let owner = if index == masters.len() || index == 0xff {
        plugin
    } else {
        masters.get(index).map(String::as_str).ok_or_else(|| {
            PhaseError::Internal(format!("invalid condition catalog FormID {raw:08X}"))
        })?
    };
    Ok(plugin_catalog::form_key(owner, raw & 0xffffff))
}

pub(crate) fn curve_path(root: &Path, relative: &str) -> Result<std::path::PathBuf, PhaseError> {
    let normalized = relative.replace('\\', "/");
    let path = Path::new(&normalized);
    if path.as_os_str().is_empty()
        || path
            .components()
            .any(|c| !matches!(c, Component::Normal(_)))
        || normalized.contains(':')
    {
        return Err(PhaseError::Internal(format!(
            "invalid condition curve path {relative:?}"
        )));
    }
    Ok(root.join("misc/curvetables/json").join(path))
}

impl Phase for EquipmentConditionPhase {
    fn name(&self) -> &'static str {
        "emit_equipment_condition"
    }

    fn run(&self, ctx: &mut PhaseCtx<'_>) -> Result<PhaseReport, PhaseError> {
        if ctx.run.source != Game::Fo76 || ctx.run.target != Game::Fo4 {
            return Ok(PhaseReport::default());
        }
        if ctx.mod_path.as_os_str().is_empty() {
            return Err(PhaseError::BadParams(
                "condition catalog requires mod_path".into(),
            ));
        }
        let schema = compiled_schema_for_game_str("fo76").map_err(PhaseError::Internal)?;
        let mut session = open_session(ctx.run.target_handle_id, Some(ctx.run.source_handle_id))
            .map_err(|e| PhaseError::Internal(e.to_string()))?;
        let (masters, plugin) = session
            .handle_load_order(ctx.run.source_handle_id)
            .map(|(masters, plugin)| (masters.to_vec(), plugin.to_string()))
            .map_err(|e| PhaseError::Internal(e.to_string()))?;
        let signatures: Vec<_> = TYPES.iter().map(|name| SigCode::from_str(name).unwrap().0).collect();
        let scan = session
            .raw_scan_for_signatures(ctx.run.source_handle_id, &signatures)
            .map_err(|e| PhaseError::Internal(e.to_string()))?;
        let armor = scan
            .raw_form_ids_of_sig(SigCode::from_str("ARMO").unwrap())
            .into_iter()
            .collect::<BTreeSet<_>>();
        let mut candidates = BTreeMap::new();
        let mut pending = BTreeSet::new();
        for signature in TYPES {
            for raw in scan.raw_form_ids_of_sig(SigCode::from_str(signature).unwrap()) {
                ctx.check_cancel()?;
                let root = scan
                    .with_record(raw, |record| {
                        if record.flags & 0x20 != 0 {
                            return None;
                        }
                        let fields = effective_subrecords_for_record(record);
                        Some(
                            is_root(signature, &fields)
                                || (*signature == "COBJ"
                                    && is_armor_creation_recipe(&fields, &armor)),
                        )
                    })
                    .flatten();
                if let Some(root) = root {
                    candidates.insert(raw, *signature);
                    if root {
                        pending.insert(raw);
                    }
                }
            }
        }
        let source_root = ctx
            .run
            .config
            .source_extracted_dir
            .as_deref()
            .unwrap_or(ctx.source_extracted_dir);
        let mut records = BTreeMap::new();
        let mut references = BTreeSet::new();
        let mut missing_curves = Vec::new();
        while let Some(raw) = pending.pop_first() {
            if records.contains_key(&raw) {
                continue;
            }
            ctx.check_cancel()?;
            let signature = candidates[&raw];
            let (fields, eid) = scan
                .with_record(raw, |record| {
                    if let Some(error) = &record.parse_error {
                        return Err(PhaseError::Internal(format!(
                            "condition record {raw:08X}: {error}"
                        )));
                    }
                    let all = effective_subrecords_for_record(record);
                    Ok((
                        all.iter()
                            .filter(|f| keep_field(signature, &f.signature))
                            .cloned()
                            .collect::<Vec<_>>(),
                        editor_id(&all),
                    ))
                })
                .ok_or_else(|| {
                    PhaseError::Internal(format!("missing condition record {raw:08X}"))
                })??;
            let spec = schema_record_spec(&schema, signature).ok_or_else(|| {
                PhaseError::Internal(format!("missing condition schema {signature}"))
            })?;
            let mut occurrences = BTreeMap::new();
            let mut links = Vec::new();
            let mut perk_data_type = None;
            for field in &fields {
                if signature == "OMOD" && field.signature == "DATA" {
                    links.extend(attachment_references(&field.data)?);
                }
                let occurrence = occurrences.entry(field.signature.clone()).or_insert(0);
                if signature == "PERK" && field.signature == "PRKE" {
                    perk_data_type = None;
                }
                if signature == "PERK" && field.signature == "EPFT" {
                    perk_data_type = field.data.first().copied();
                }
                if signature == "PERK" && field.signature == "EPF3" && perk_data_type == Some(8) {
                    if field.data.len() != 4 {
                        return Err(PhaseError::Internal(format!(
                            "invalid perk actor value at {raw:08X}"
                        )));
                    }
                    links.push(u32::from_le_bytes(field.data.as_ref().try_into().unwrap()));
                } else if signature == "COBJ" && matches!(field.signature.as_str(), "REPR" | "FVPA")
                {
                    if field.data.len() % 12 != 0 {
                        return Err(PhaseError::Internal(format!(
                            "invalid repair component table at {raw:08X}"
                        )));
                    }
                    for component in field.data.chunks_exact(12) {
                        links.push(u32::from_le_bytes(component[0..4].try_into().unwrap()));
                        links.push(u32::from_le_bytes(component[8..12].try_into().unwrap()));
                    }
                } else if signature == "CMPO" && field.signature == "ILAC" {
                    if field.data.len() % 8 != 0 {
                        return Err(PhaseError::Internal(format!(
                            "invalid component level curve table at {raw:08X}"
                        )));
                    }
                    for entry in field.data.chunks_exact(8) {
                        links.push(u32::from_le_bytes(entry[4..8].try_into().unwrap()));
                    }
                } else if field.signature == "CTDA" {
                    if field.data.len() != 32 {
                        return Err(PhaseError::Internal(format!(
                            "invalid condition size at {raw:08X}"
                        )));
                    }
                    links.extend(fo76_condition_references(&field.data));
                } else if let Some(field_spec) =
                    schema_subrecord_spec(spec, &field.signature, *occurrence)
                {
                    esp_authoring_core::plugin_runtime::authoring::authoring_serialize::extract_nested_form_ids(
                        field_spec, &schema, &field.data, &mut links);
                }
                *occurrence += 1;
            }
            for link in links.into_iter().filter(|v| *v != 0) {
                source_key(link, &masters, &plugin)?;
                references.insert(link);
                if candidates.contains_key(&link) && !records.contains_key(&link) {
                    pending.insert(link);
                }
            }
            // Ordered subrecords preserve perk effect/tab boundaries and OR condition groups.
            let mut saved = json!({"source_form_id": format!("{raw:08X}"),
                "form": source_key(raw, &masters, &plugin)?, "signature": signature, "editor_id": eid,
                "fields": fields.iter().map(|f| json!({"signature": f.signature.as_str(), "hex": hex::encode(&f.data)})).collect::<Vec<_>>()});
            if signature == "CURV" {
                if let Some(field) = fields
                    .iter()
                    .find(|f| matches!(f.signature.as_str(), "CRVE" | "JASF"))
                {
                    let relative = String::from_utf8_lossy(&field.data)
                        .trim_end_matches('\0')
                        .to_owned();
                    let path = curve_path(source_root, &relative)?;
                    match source_vfs::read(&path) {
                        Ok(bytes) => {
                            saved["curve"] =
                                serde_json::from_slice::<Value>(&bytes).map_err(|e| {
                                    PhaseError::Internal(format!("{}: {e}", path.display()))
                                })?;
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                            missing_curves.push(relative)
                        }
                        Err(e) => {
                            return Err(PhaseError::Internal(format!("{}: {e}", path.display())));
                        }
                    }
                } else {
                    missing_curves.push(format!("{raw:08X}: missing CRVE/JASF"));
                }
            }
            records.insert(raw, saved);
        }
        references.extend(records.keys());
        drop(scan);
        let mut target_forms = BTreeMap::new();
        let mut pending = BTreeSet::new();
        for raw in references {
            let key = source_key(raw, &masters, &plugin)?;
            let owner = key.split_once(':').unwrap().0;
            let source = FormKey {
                local: raw & 0xffffff,
                plugin: ctx.run.interner.intern(owner),
            };
            let target = ctx
                .run
                .mapper_state
                .as_ref()
                .and_then(|s| s.source_to_target.get(&source));
            let lookup = target.map(|target| {
                let owner = ctx.run.interner.resolve(target.plugin).unwrap_or("");
                let target_key = format!("{owner}:{:06X}", target.local);
                pending.insert(target_key.clone());
                (target_key, plugin_catalog::form_key(owner, target.local))
            });
            target_forms.insert(key, lookup);
        }
        for handle in std::iter::once(ctx.run.target_handle_id).chain(ctx.run.master_handle_ids.iter().copied()) {
            if pending.is_empty() { break; }
            let found = session.signatures_for_form_keys(handle, pending.iter().map(String::as_str))
                .map_err(|e| PhaseError::Internal(e.to_string()))?;
            pending.retain(|key| !found.contains_key(key));
        }
        let target_forms: BTreeMap<_, _> = target_forms.into_iter().map(|(source, lookup)| {
            (source, lookup.and_then(|(key, identity)| (!pending.contains(&key)).then_some(identity)))
        }).collect();
        let item_levels = item_levels(records.values(), &target_forms);
        let catalog = json!({"version": 1,
            "settings": {"crafting_cost_schema": 1, "source_plugin": plugin, "source_masters": masters,
                "output_plugin": ctx.run.config.output_plugin_name, "mapping_available": ctx.run.mapper_state.is_some(),
                "missing_curves": missing_curves},
            "records": records.into_values().collect::<Vec<_>>(), "target_forms": target_forms});
        let filename = Path::new(&ctx.run.config.output_plugin_name)
            .file_name()
            .ok_or_else(|| PhaseError::BadParams("missing output plugin filename".into()))?;
        let destination = ctx
            .mod_path
            .join(plugin_catalog::owned_catalog_path("B21_CND", "Condition", &filename.to_string_lossy()));
        let directory = destination.parent().unwrap().to_path_buf();
        std::fs::create_dir_all(&directory).map_err(|e| PhaseError::Internal(e.to_string()))?;
        let mut temporary = tempfile::NamedTempFile::new_in(&directory)
            .map_err(|e| PhaseError::Internal(e.to_string()))?;
        temporary
            .write_all(
                &serde_json::to_vec(&catalog).map_err(|e| PhaseError::Internal(e.to_string()))?,
            )
            .map_err(|e| PhaseError::Internal(e.to_string()))?;
        temporary
            .persist(destination)
            .map_err(|e| PhaseError::Internal(e.to_string()))?;
        plugin_catalog::write_owned_document(
            "B21_ItemLevels",
            "ItemLevels",
            &filename.to_string_lossy(),
            &Map::from_iter([("items".to_owned(), Value::Object(item_levels))]),
            ctx.mod_path,
        )
        .map_err(|e| PhaseError::Internal(e.to_string()))?;
        Ok(PhaseReport {
            assets_written: 2,
            warnings: missing_curves.len() as u32,
            ..PhaseReport::default()
        })
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn attachment_links_include_perk_grants_and_pairs_without_treating_scalars_as_forms() {
        let mut bytes = vec![0u8; 28 + 7 + 3 * 24];
        bytes[0..4].copy_from_slice(&1u32.to_le_bytes());
        bytes[4..8].copy_from_slice(&3u32.to_le_bytes());
        bytes[28..32].copy_from_slice(&0x801u32.to_le_bytes());
        for (index, value_type) in [4u8, 6, 1].into_iter().enumerate() {
            let offset = 35 + index * 24;
            bytes[offset] = value_type;
            bytes[offset + 8..offset + 12].copy_from_slice(&116u32.to_le_bytes());
            bytes[offset + 12..offset + 16].copy_from_slice(&(0x802u32 + index as u32).to_le_bytes());
        }
        assert_eq!(super::attachment_references(&bytes).unwrap(), vec![0x801, 0x802, 0x803]);
        bytes.pop();
        assert!(super::attachment_references(&bytes).is_err());
    }
    use super::*;

    fn field(signature: &str, data: &[u8]) -> ParsedSubrecord {
        ParsedSubrecord {
            signature: signature.into(),
            data: data.to_vec().into(),
            semantic_type: None,
        }
    }

    #[test]
    fn item_levels_keep_converted_gear_with_eligible_levels() {
        let record = |signature: &str, form: &str, levels: &[u32]| {
            let bytes: Vec<u8> = levels.iter().flat_map(|level| level.to_le_bytes()).collect();
            json!({"signature": signature, "form": form, "fields": [{"signature": "EILV", "hex": hex::encode(bytes)}]})
        };
        let records = [
            record("WEAP", "Source.esm:000800", &[50, 20, 0]),
            record("ARMO", "Source.esm:000801", &[300]),
            record("WEAP", "Source.esm:000802", &[]),
            record("WEAP", "Source.esm:000803", &[10]),
            record("OMOD", "Source.esm:000800", &[10]),
        ];
        let targets = BTreeMap::from([
            ("Source.esm:000800".to_owned(), Some("Out.esm:000900".to_owned())),
            ("Source.esm:000801".to_owned(), Some("Out.esm:000901".to_owned())),
            ("Source.esm:000802".to_owned(), Some("Out.esm:000902".to_owned())),
            ("Source.esm:000803".to_owned(), None),
        ]);
        assert_eq!(
            Value::Object(item_levels(records.iter(), &targets)),
            json!({"Out.esm:000900": {"levels": [20, 50]}, "Out.esm:000901": {"levels": [200]}})
        );
    }

    #[test]
    fn condition_perks_are_selected_by_entry_point_not_name() {
        assert!(is_root(
            "PERK",
            &[field("PRKE", &[2, 0, 0]), field("DATA", &[163, 3, 2, 1])]
        ));
        assert!(is_root(
            "PERK",
            &[field("PRKE", &[2, 0, 0]), field("DATA", &[176, 3, 2, 0])]
        ));
        assert!(!is_root(
            "PERK",
            &[field("PRKE", &[0, 0, 0]), field("DATA", &[163, 3, 2, 0])]
        ));
        assert!(!is_root(
            "PERK",
            &[
                field("PRKE", &[2, 0, 0]),
                field("PRKF", &[]),
                field("DATA", &[163, 3, 2, 0])
            ]
        ));
    }

    #[test]
    fn curve_paths_cannot_escape_the_extracted_tree() {
        let root = Path::new("source");
        assert_eq!(
            curve_path(root, "ItemCondition\\Weapon.json").unwrap(),
            root.join("misc/curvetables/json/ItemCondition/Weapon.json")
        );
        for path in [
            "../secret",
            "C:\\secret",
            "/secret",
            "\\\\server\\secret",
            "",
        ] {
            assert!(curve_path(root, path).is_err(), "{path}");
        }
    }

    #[test]
    fn phase_preserves_curves_perk_scopes_and_verified_remapped_identity() {
        use conv_legacy_model::formkey_mapper::{MapperOptions, MapperState};
        use crate::run::{RunConfig, RunError, RunParams, create_run};
        use esp_authoring_core::plugin_runtime::{
            ParsedItem, ParsedRecord, ensure_core_section, ensure_records_section,
            plugin_handle_close_native, plugin_handle_new_no_py, plugin_handle_store_ref,
        };

        fn record(signature: &str, form_id: u32, subrecords: Vec<ParsedSubrecord>) -> ParsedItem {
            ParsedItem::Record(ParsedRecord {
                signature: signature.into(),
                form_id,
                flags: 0,
                version_control: 0,
                form_version: Some(209),
                version2: Some(1),
                subrecords,
                raw_payload: None,
                parse_error: None,
            })
        }
        let mut condition = [0u8; 32];
        condition[8..10].copy_from_slice(&448u16.to_le_bytes());
        condition[12..16].copy_from_slice(&0x804u32.to_le_bytes());
        let perk_fields = vec![
            field("EDID", b"B21_Durability\0"),
            field("DATA", &[1, 0, 1]),
            field("PRKE", &[2, 1]),
            field("DATA", &[163, 3, 2, 0]),
            field("PRKC", &[0]),
            field("CTDA", &condition),
            field("EPFT", &[1]),
            field("EPFD", &0.8f32.to_le_bytes()),
            field("PRKF", &[]),
        ];
        let source = plugin_handle_new_no_py("Source.esm", Some("fo76"));
        let target = plugin_handle_new_no_py("Renamed.esp", Some("fo4"));
        let mut unique_mod = vec![0u8; 28 + 24];
        unique_mod[4..8].copy_from_slice(&1u32.to_le_bytes());
        unique_mod[10..14].copy_from_slice(b"WEAP");
        unique_mod[28] = 4;
        unique_mod[32] = 2;
        unique_mod[36..40].copy_from_slice(&116u32.to_le_bytes());
        unique_mod[40..44].copy_from_slice(&0x806u32.to_le_bytes());
        {
            let mut store = plugin_handle_store_ref().lock().unwrap();
            for (handle, records) in [
                (
                    source,
                    vec![
                        record(
                            "WEAP",
                            0x800,
                            vec![
                                field("EDID", b"B21_Weapon\0"),
                                field("CVT1", &0x801u32.to_le_bytes()),
                            ],
                        ),
                        record(
                            "CURV",
                            0x801,
                            vec![field("CRVE", b"ItemCondition\\Weapon.json\0")],
                        ),
                        record("PERK", 0x803, perk_fields.clone()),
                        record(
                            "PERK",
                            0x804,
                            vec![
                                field("EDID", b"B21_HigherRank\0"),
                                field("DATA", &[1, 0, 1]),
                            ],
                        ),
                        record(
                            "UTIL",
                            0x805,
                            vec![
                                field("EDID", b"Utility_RepairKit_Improved\0"),
                                field("UITE", &0u32.to_le_bytes()),
                                field("UITO", &0u32.to_le_bytes()),
                                field("UITV", &1.5f32.to_le_bytes()),
                            ],
                        ),
                        record("PERK", 0x806, vec![field("EDID", b"B21_GrantedPerk\0")]),
                        record("OMOD", 0x80c, vec![field("DATA", &unique_mod)]),
                        record(
                            "CMPO",
                            0x807,
                            vec![
                                field("EDID", b"B21_Component\0"),
                                field("ILAC", &[0x41, 0x52, 0x4d, 0x4f, 9, 8, 0, 0]),
                            ],
                        ),
                        record(
                            "CURV",
                            0x809,
                            vec![field("CRVE", b"Crafting\\Armor.json\0")],
                        ),
                        record("ARMO", 0x80a, vec![field("EILV", &50u32.to_le_bytes())]),
                        record(
                            "COBJ",
                            0x80b,
                            vec![
                                field("CNAM", &0x80au32.to_le_bytes()),
                                field("FVPA", &[0x07, 0x08, 0, 0, 5, 0, 0, 0, 1, 8, 0, 0]),
                            ],
                        ),
                        record(
                            "COBJ",
                            0x808,
                            vec![
                                field("CNAM", &0x800u32.to_le_bytes()),
                                field("REPR", &[0x07, 0x08, 0, 0, 2, 0, 0, 0, 1, 8, 0, 0]),
                            ],
                        ),
                    ],
                ),
                (
                    target,
                    vec![
                        record("WEAP", 0x900, vec![field("EDID", b"B21_ConvertedWeapon\0")]),
                        record("CMPO", 0x907, vec![field("EDID", b"B21_RepairComponent\0")]),
                        record("PERK", 0x906, vec![field("EDID", b"B21_GrantedPerk\0")]),
                    ],
                ),
            ] {
                let slot = store.get_mut(&handle).unwrap();
                slot.parsed.root_items = records;
                let _ = ensure_core_section(slot);
                let _ = ensure_records_section(slot);
            }
        }
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("Source.esm");
        esp_authoring_core::plugin_runtime::plugin_handle_save_preserving_identity_no_py(
            source, path.to_str().unwrap(),
        ).unwrap();
        plugin_handle_close_native(source);
        let source = esp_authoring_core::plugin_runtime::plugin_handle_load_lazy_records_no_py(
            path.to_str().unwrap(), "fo76", None, &[*b"REFR"],
        ).unwrap();
        let owned = create_run(RunParams {
            source: Game::Fo76,
            target: Game::Fo4,
            source_handle_id: source,
            target_handle_id: target,
            master_handle_ids: vec![],
            config: RunConfig {
                output_plugin_name: "Renamed.esp".into(),
                ..Default::default()
            },
        })
        .unwrap();
        let run_phase = || {
            owned.with(|run| -> Result<PhaseReport, RunError> {
                let mut mapper = MapperState::new([], MapperOptions::default());
                mapper.source_to_target.insert(
                    FormKey { local: 0x806, plugin: run.interner.intern("Source.esm") },
                    FormKey { local: 0x906, plugin: run.interner.intern("Renamed.esp") },
                );
                mapper.source_to_target.insert(
                    FormKey {
                        local: 0x800,
                        plugin: run.interner.intern("Source.esm"),
                    },
                    FormKey {
                        local: 0x900,
                        plugin: run.interner.intern("Renamed.esp"),
                    },
                );
                mapper.source_to_target.insert(
                    FormKey {
                        local: 0x807,
                        plugin: run.interner.intern("Source.esm"),
                    },
                    FormKey {
                        local: 0x907,
                        plugin: run.interner.intern("Renamed.esp"),
                    },
                );
                // A mapping to an absent target must never become a usable runtime FormID.
                mapper.source_to_target.insert(
                    FormKey {
                        local: 0x803,
                        plugin: run.interner.intern("Source.esm"),
                    },
                    FormKey {
                        local: 0x999,
                        plugin: run.interner.intern("Renamed.esp"),
                    },
                );
                run.mapper_state = Some(mapper);
                EquipmentConditionPhase
                    .run(&mut PhaseCtx {
                        run,
                        mod_path: directory.path(),
                        source_extracted_dir: directory.path(),
                        target_extracted_dir: None,
                        target_data_dir: None,
                        params: &Value::Null,
                        cancel: &std::sync::atomic::AtomicBool::new(false),
                    })
                    .map_err(|e| RunError::InvalidConfig(e.to_string()))
            })
            .unwrap()
        };
        assert_eq!(run_phase().warnings, 2);
        let curve = curve_path(directory.path(), "ItemCondition/Weapon.json").unwrap();
        std::fs::create_dir_all(curve.parent().unwrap()).unwrap();
        std::fs::write(curve, br#"{"curve":[{"x":1,"y":30},{"x":50,"y":70}]}"#).unwrap();
        let crafting_curve = curve_path(directory.path(), "Crafting/Armor.json").unwrap();
        std::fs::create_dir_all(crafting_curve.parent().unwrap()).unwrap();
        std::fs::write(
            crafting_curve,
            br#"{"curve":[{"x":1,"y":0},{"x":50,"y":17}]}"#,
        )
        .unwrap();
        assert_eq!(run_phase().warnings, 0);
        let catalog_path = directory.path().join("F4SE/Plugins/B21_CND/Condition/Renamed.esp.json");
        let bytes = source_vfs::read(&catalog_path).unwrap();
        crate::api::run::finish_world_translation(&owned, true).unwrap();
        assert!(plugin_handle_store_ref().lock().unwrap()[&source].is_lazy());
        assert_eq!(run_phase().warnings, 0);
        assert_eq!(source_vfs::read(&catalog_path).unwrap(), bytes);
        let catalog: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(catalog["version"], 1);
        assert_eq!(catalog["target_forms"]["Source.esm:000800"], "Renamed.esp:000900");
        assert!(catalog["target_forms"]["Source.esm:000803"].is_null());
        let records = catalog["records"].as_array().unwrap();
        assert_eq!(catalog["settings"]["crafting_cost_schema"], 1);
        assert_eq!(records.len(), 12);
        assert_eq!(catalog["target_forms"]["Source.esm:000806"], "Renamed.esp:000906");
        assert!(records.iter().any(|r| r["source_form_id"] == "00000806"));
        assert!(records.iter().any(|r| r["source_form_id"] == "0000080B"));
        let component = records.iter().find(|r| r["signature"] == "CMPO").unwrap();
        assert!(
            component["fields"]
                .as_array()
                .unwrap()
                .iter()
                .any(|f| f["signature"] == "ILAC")
        );
        let crafting_curve = records
            .iter()
            .find(|r| r["source_form_id"] == "00000809")
            .unwrap();
        assert_eq!(crafting_curve["curve"]["curve"][1]["y"], 17);
        assert_eq!(catalog["target_forms"]["Source.esm:000807"], "Renamed.esp:000907");
        assert!(records.iter().any(|r| r["source_form_id"] == "00000804"));
        let perk = records
            .iter()
            .find(|r| r["source_form_id"] == "00000803")
            .unwrap();
        for (saved, original) in perk["fields"]
            .as_array()
            .unwrap()
            .iter()
            .zip(perk_fields.iter())
        {
            assert_eq!(saved["signature"], original.signature.as_str());
            assert_eq!(saved["hex"], hex::encode(&original.data));
        }
        let curve = records.iter().find(|r| r["signature"] == "CURV").unwrap();
        assert_eq!(curve["curve"]["curve"][1]["y"], 70);
        let kit = records.iter().find(|r| r["signature"] == "UTIL").unwrap();
        assert_eq!(kit["fields"][3]["hex"], hex::encode(1.5f32.to_le_bytes()));
        drop(owned);
        plugin_handle_close_native(source);
        plugin_handle_close_native(target);
    }
}

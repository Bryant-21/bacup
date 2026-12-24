//! FO76 furniture buffs (well rested, well tuned, ...) for FO4. FO76's player script
//! `SURV_PlayerUseFurnitureScript` casts a buff spell when the player has used a furniture of a keyword for
//! `WaitTime` seconds. Each FURN carrying one of those keywords gets the `B21:FurnitureBuff` script with its
//! keyword's spells. Beds are left to FO4's sleep system (disease, healing, companion bonuses).

use conv_core::converter_ids::{ConverterKey, form};
use conv_core::error::ConversionError;
use conv_codecs::vmad::Vmad;
use conv_codecs::{Codec, Game};
use esp_authoring_core::plugin_runtime::authoring::authoring_serialize::compact_vmad_payload_json;
use esp_authoring_core::plugin_runtime::build_vmad_bytes_from_payload;
use serde_json::{Value, json};

use conv_core::plugin::{Rec, Sub};
use conv_core::world::{FormKey, World};

use crate::family::{Ctx, Tally, u32_at};

const SOURCE_SCRIPT: &str = "SURV_PlayerUseFurnitureScript";
const SCRIPT_NAME: &str = "B21:FurnitureBuff";
const MGEF_DATA_LEN: usize = 152;
const MGEF_ACTOR_VALUE: usize = 68;
const MGEF_PERK: usize = 136;

#[derive(Clone, Debug, PartialEq)]
struct BuffSpec {
    keyword: FormKey,
    spell: FormKey,
    wait_time: f64,
}

pub fn run(world: &mut World<'_>, _ctx: &Ctx) -> Result<Tally, ConversionError> {
    let mut tally = Tally::default();
    let Some(source) = world.source.clone() else { return Ok(tally) };
    repair_buff_effects(world, &mut tally)?;

    let source_plugin = world.intern(&source.name);
    let Some(player) = world.source_record(FormKey { plugin: source_plugin, local: 7 }) else { return Ok(tally) };
    let Some(vmad) = player.first(b"VMAD") else { return Ok(tally) };
    let payload = compact_vmad_payload_json(vmad, &source.masters, &source.name, Some("NPC_")).ok_or(ConversionError::InvalidData("cannot decode source player furniture buffs".into()))?;

    let mut specs = Vec::new();
    for spec in source_buff_specs(world, &payload) {
        let (Some(keyword), Some(spell)) = (world.map_source(spec.keyword), world.map_source(spec.spell)) else {
            tally.warnings.push("furniture_buff:unmapped_keyword_or_spell".into());
            continue;
        };
        let valid = [(keyword, b"KYWD"), (spell, b"SPEL")].into_iter().all(|(fk, sig)| target_record(world, fk).is_some_and(|r| r.sig == *sig));
        if !valid {
            tally.warnings.push("furniture_buff:missing_keyword_or_spell".into());
            continue;
        }
        let raw_keyword = encode(world, keyword).ok_or(ConversionError::InvalidData("cannot encode furniture buff keyword".into()))?;
        specs.push((raw_keyword, BuffSpec { keyword, spell, wait_time: spec.wait_time }));
    }

    let mut attached = 0;
    for raw in world.target_form_ids(b"FURN") {
        let Some(mut rec) = world.target_record(raw) else { continue };
        let keywords = rec.first(b"KWDA").unwrap_or_default();
        let matching: Vec<BuffSpec> = specs
            .iter()
            .filter(|(keyword, _)| keywords.chunks_exact(4).any(|bytes| bytes == keyword.to_le_bytes()))
            .map(|(_, spec)| spec.clone())
            .collect();
        if matching.is_empty() {
            continue;
        }
        let vmad = buff_vmad(world, &matching).ok_or(ConversionError::InvalidData("cannot encode furniture buff VMAD".into()))?;
        match attach_buff_script(&mut rec, &vmad) {
            Attach::Changed => {
                tally.upserts.push(world.encode_target_record(rec)?);
                attached += 1;
            }
            Attach::AlreadyPresent => {}
            Attach::Conflict(reason) => tally.warnings.push(format!("furniture_buff:{:06X}:{reason}", raw & 0x00FF_FFFF)),
        }
    }
    tally.changed += attached;
    tally.diagnostics.push(format!("furniture_buff:types={}:attached={attached}", specs.len()));
    Ok(tally)
}

fn encode(world: &World<'_>, fk: FormKey) -> Option<u32> {
    if fk.local == 0 { Some(0) } else { world.target_raw(fk) }
}

fn target_record(world: &World<'_>, fk: FormKey) -> Option<Rec> {
    world.target_record(world.target_raw(fk)?)
}

fn source_key(world: &mut World<'_>, local: u32) -> FormKey {
    let name = world.source.as_ref().expect("source plugin").name.clone();
    FormKey { plugin: world.intern(&name), local }
}

fn mapped_target_record(world: &mut World<'_>, local: u32) -> Option<Rec> {
    let source = source_key(world, local);
    target_record(world, world.map_source(source)?)
}

fn sub(sig: &[u8; 4], data: impl Into<Vec<u8>>) -> Sub {
    Sub { sig: *sig, data: data.into() }
}

fn set_first_data(rec: &mut Rec, data: Vec<u8>) {
    if let Some(sub) = rec.subs.iter_mut().find(|s| s.sig == *b"DATA") {
        sub.data = data;
    }
}

fn repair_buff_effects(world: &mut World<'_>, tally: &mut Tally) -> Result<(), ConversionError> {
    let mut changed = Vec::new();
    for (local, entry_point, tabs) in [(0x76B52D, 22u8, 3u8), (0x89ADB4, 123, 1)] {
        let Some(mut effect) = mapped_target_record(world, local) else { continue };
        let Some(mut data) = effect.first(b"DATA").map(<[u8]>::to_vec) else { continue };
        if effect.sig != *b"MGEF" || data.len() != MGEF_DATA_LEN || u32_at(&data, MGEF_PERK) != Some(0) {
            continue;
        }
        let actor_value = u32_at(&data, MGEF_ACTOR_VALUE).unwrap_or(0);
        if actor_value == 0 {
            return Err(ConversionError::InvalidData(format!("buff effect {local:06X} has no actor value")));
        }
        let eid = format!("B21_FurnitureBuffPerk_{local:06X}");
        let synthetic = FormKey { plugin: world.intern(&eid), local: 1 };
        let mgef = source_key(world, local);
        let key = ConverterKey::new("PERK.furniture_buff", form(world.name(mgef), local));
        let perk_fk = world.allocate_keyed(synthetic, &key)?;
        let perk_raw = encode(world, perk_fk).ok_or(ConversionError::InvalidData("cannot encode furniture buff perk".into()))?;
        let mut parameter = actor_value.to_le_bytes().to_vec();
        parameter.extend(0.01f32.to_le_bytes());
        let perk = Rec {
            sig: *b"PERK",
            form_id: perk_raw,
            flags: 0,
            version_control: 0,
            form_version: 0,
            version2: 0,
            subs: vec![
                sub(b"EDID", format!("{eid}\0")),
                sub(b"DATA", [0, 0, 1, 0, 1]),
                sub(b"PRKE", [2, 0, 0]),
                sub(b"DATA", [entry_point, 14, tabs]),
                sub(b"EPFT", [8]),
                sub(b"EPFD", parameter),
                sub(b"PRKF", []),
            ],
        };
        tally.upserts.push(world.encode_target_record(perk)?);
        tally.added += 1;
        data[MGEF_PERK..MGEF_PERK + 4].copy_from_slice(&perk_raw.to_le_bytes());
        set_first_data(&mut effect, data);
        changed.push(effect);
    }

    for (local, tabs, parameter_is_form) in [(0x3CD031, 3u8, false), (0x8D1C9B, 2, true)] {
        let source_fk = source_key(world, local);
        let Some(target_fk) = world.map_source(source_fk) else { continue };
        let (Some(source), Some(mut target)) = (world.source_record(source_fk), target_record(world, target_fk)) else { continue };
        if restore_perk_entry(world, &source, &mut target, tabs, parameter_is_form)? {
            changed.push(target);
        }
    }

    let rest = source_key(world, 0x3CD033);
    if let Some(target_fk) = world.map_source(rest)
        && let (Some(source), Some(mut target)) = (world.source_record(rest), target_record(world, target_fk))
        && restore_rest_conditions(world, &source, &mut target)?
    {
        changed.push(target);
    }

    let effect_source = source_key(world, 0x897406);
    let spell_source = source_key(world, 0x897408);
    if let (Some(effect_fk), Some(spell_fk)) = (world.map_source(effect_source), world.map_source(spell_source))
        && let (Some(mut effect), Some(mut spell)) = (target_record(world, effect_fk), target_record(world, spell_fk))
        && let Some(mut data) = effect.first(b"DATA").map(<[u8]>::to_vec)
    {
        let fo4 = world.intern("Fallout4.esm");
        let perk_raw = encode(world, FormKey { plugin: fo4, local: 0x0BA448 }).ok_or(ConversionError::InvalidData("chem duration buff requires Fallout4.esm".into()))?;
        if data.len() == MGEF_DATA_LEN && u32_at(&data, MGEF_PERK) == Some(0) {
            // FO76 stores 0.25; FO4's ChemDurationMod perk consumes percentage points.
            scale_magnitude(world, &mut spell, effect_fk, 100.0);
            data[MGEF_PERK..MGEF_PERK + 4].copy_from_slice(&perk_raw.to_le_bytes());
            set_first_data(&mut effect, data);
            changed.extend([effect, spell]);
        }
    }

    if mapped_target_record(world, 0x8B3A2A).is_some() {
        tally.warnings.push("furniture_buff:8B3A2A:Rip_Bounty_loot_entry_point_169_requires_FO4_adapter".into());
    }
    tally.changed += changed.len() as u32;
    for rec in changed {
        tally.upserts.push(world.encode_target_record(rec)?);
    }
    Ok(())
}

fn mapped_raw(world: &mut World<'_>, raw: u32) -> Option<u32> {
    let source = source_key(world, raw);
    let target = world.map_source(source)?;
    encode(world, target)
}

fn restore_perk_entry(world: &mut World<'_>, source: &Rec, target: &mut Rec, tabs: u8, parameter_is_form: bool) -> Result<bool, ConversionError> {
    let Some(source_data) = source.subs.iter().skip_while(|s| s.sig != *b"PRKE").find(|s| s.sig == *b"DATA").map(|s| s.data.clone()) else {
        return Ok(false);
    };
    let Some(parameter) = source.first(b"EPFD").map(<[u8]>::to_vec) else { return Ok(false) };
    if source_data.len() != 4 || parameter.len() != 4 {
        return Ok(false);
    }
    let parameter = if parameter_is_form {
        let raw = u32_at(&parameter, 0).unwrap_or(0);
        mapped_raw(world, raw).ok_or(ConversionError::InvalidData("sharpening stone loot list is unmapped".into()))?.to_le_bytes().to_vec()
    } else {
        parameter
    };
    let before = target.subs.clone();
    target.subs.retain(|s| s.sig != *b"EPFD");
    let mut in_entry = false;
    for sub in &mut target.subs {
        if sub.sig == *b"PRKE" {
            in_entry = true;
        }
        if sub.sig == *b"DATA" {
            sub.data = if in_entry { vec![source_data[0], source_data[1], tabs] } else { vec![0, 0, 1, 0, 1] };
        }
    }
    let Some(end) = target.subs.iter().position(|s| s.sig == *b"PRKF") else { return Ok(false) };
    target.subs.insert(end, sub(b"EPFD", parameter));
    Ok(target.subs != before)
}

fn scale_magnitude(world: &World<'_>, spell: &mut Rec, effect: FormKey, factor: f32) {
    let mut matching = false;
    for sub in &mut spell.subs {
        if sub.sig == *b"EFID" {
            matching = u32_at(&sub.data, 0).filter(|raw| *raw != 0).is_some_and(|raw| world.target_key(raw) == effect);
        }
        if sub.sig != *b"EFIT" || !matching || sub.data.len() < 4 {
            continue;
        }
        let value = f32::from_le_bytes(sub.data[..4].try_into().unwrap()) * factor;
        sub.data[..4].copy_from_slice(&value.to_le_bytes());
    }
}

/// The source spell's per-effect rest conditions (`GetSleeping`/`IsInInterior`-style functions 74 and 448),
/// mapped, replace the target's effect conditions.
fn restore_rest_conditions(world: &mut World<'_>, source: &Rec, target: &mut Rec) -> Result<bool, ConversionError> {
    let mut conditions: Vec<Vec<Sub>> = Vec::new();
    for s in &source.subs {
        if s.sig == *b"EFID" {
            conditions.push(Vec::new());
        }
        if s.sig != *b"CTDA" {
            continue;
        }
        if s.data.len() != 32 || conditions.is_empty() {
            return Ok(false);
        }
        let function = u16::from_le_bytes(s.data[8..10].try_into().unwrap());
        if !matches!(function, 74 | 448) {
            return Ok(false);
        }
        let mapped = mapped_raw(world, u32_at(&s.data, 12).unwrap_or(0)).ok_or(ConversionError::InvalidData("resting buff condition reference is unmapped".into()))?;
        let mut bytes = s.data.clone();
        bytes[12..16].copy_from_slice(&mapped.to_le_bytes());
        conditions.last_mut().expect("checked non-empty").push(sub(b"CTDA", bytes));
    }
    if conditions.len() != target.subs.iter().filter(|s| s.sig == *b"EFID").count() {
        return Ok(false);
    }
    let mut output = Vec::with_capacity(target.subs.len());
    let mut in_effects = false;
    let mut index = 0;
    for s in &target.subs {
        if s.sig == *b"EFID" {
            in_effects = true;
        }
        if in_effects && s.sig == *b"CTDA" {
            continue;
        }
        output.push(s.clone());
        if s.sig == *b"EFIT" {
            output.extend(conditions[index].iter().cloned());
            index += 1;
        }
    }
    let changed = output != target.subs;
    target.subs = output;
    Ok(changed)
}

fn named_value<'a>(items: &'a Value, name_key: &str, name: &str) -> Option<&'a Value> {
    items
        .as_array()?
        .iter()
        .find(|item| item.get(name_key).and_then(Value::as_str).is_some_and(|value| value.eq_ignore_ascii_case(name)))?
        .get("Value")
}

fn object_form(world: &mut World<'_>, value: &Value) -> Option<FormKey> {
    let reference = value.get("FormID")?.get("reference")?;
    let local = u32::from_str_radix(reference.get("object_id")?.as_str()?, 16).ok()?;
    Some(FormKey { plugin: world.intern(reference.get("plugin")?.as_str()?), local })
}

fn source_buff_specs(world: &mut World<'_>, payload: &Value) -> Vec<BuffSpec> {
    let script = payload
        .get("Scripts")
        .and_then(Value::as_array)
        .and_then(|scripts| scripts.iter().find(|s| s.get("ScriptName").and_then(Value::as_str).is_some_and(|n| n.eq_ignore_ascii_case(SOURCE_SCRIPT))));
    let Some(rows) = script.and_then(|s| s.get("Properties")).and_then(|props| named_value(props, "propertyName", "FurnitureTypeData")).and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut specs = Vec::new();
    for row in rows {
        let member = |name| named_value(row, "memberName", name);
        // Beds also need disease, healing and companion logic owned by FO4's sleep system.
        let companion_spell = ["SpellToCast_RomanticAllyPresent", "SpellToCast_InfatuatedAllyPresent"].iter().any(|name| member(name).is_some_and(|v| object_form(world, v).is_some()));
        if member("IsDiseaseRisk").and_then(Value::as_bool) == Some(true) || companion_spell {
            continue;
        }
        let wait_time = member("WaitTime").and_then(Value::as_f64).unwrap_or(30.0);
        if !wait_time.is_finite() || wait_time <= 0.0 {
            continue;
        }
        let (Some(keyword), Some(spell)) = (member("FurnitureTypeKeyword"), member("SpellToCast")) else { continue };
        let (Some(keyword), Some(spell)) = (object_form(world, keyword), object_form(world, spell)) else { continue };
        specs.push(BuffSpec { keyword, spell, wait_time });
    }
    specs
}

fn buff_vmad(world: &World<'_>, specs: &[BuffSpec]) -> Option<Vec<u8>> {
    let rows: Vec<Value> = specs
        .iter()
        .map(|spec| {
            json!([
                {"memberName": "BuffSpell", "Type": "Object", "Flags": 1, "Value": {
                    "Alias": -1, "FormID": {"reference": {
                        "plugin": world.name(spec.spell), "object_id": format!("{:06X}", spec.spell.local)
                    }}
                }},
                {"memberName": "WaitTime", "Type": "Float", "Flags": 1, "Value": spec.wait_time}
            ])
        })
        .collect();
    build_vmad_bytes_from_payload(
        &json!({
            "Version": 6, "Object Format": 2,
            "Scripts": [{"ScriptName": SCRIPT_NAME, "Properties": [{
                "propertyName": "Buffs", "Type": "Array of Struct", "Flags": 1, "Value": rows
            }]}]
        }),
        &world.target.masters,
        &world.target.name,
    )
}

#[derive(Debug, PartialEq)]
enum Attach {
    Changed,
    AlreadyPresent,
    Conflict(&'static str),
}

/// Adds the generated one-script `vmad` to the record's VMAD after its top-level scripts (a new VMAD goes
/// first; the encoder puts it in place).
fn attach_buff_script(rec: &mut Rec, vmad: &[u8]) -> Attach {
    let Some(existing) = rec.subs.iter_mut().find(|s| s.sig == *b"VMAD") else {
        rec.subs.insert(0, sub(b"VMAD", vmad));
        return Attach::Changed;
    };
    if vmad.len() < 6 {
        return Attach::Conflict("generated_vmad_invalid");
    }
    let Some(parsed) = Vmad::parse(&existing.data, (Game::Fo4, rec.sig)).filter(|v| v.version == 6 && v.object_format == 2) else {
        return Attach::Conflict("unsupported_or_malformed_vmad");
    };
    let script = &vmad[6..];
    let mut insert_at = 6;
    let mut matching = Vec::new();
    for parsed_script in &parsed.scripts {
        let one = Vmad { game: Game::Fo4, version: 6, object_format: 2, scripts: vec![parsed_script.clone()], tail: conv_codecs::vmad::Tail::None };
        let bytes = one.encode().split_off(6);
        insert_at += bytes.len();
        if parsed_script.name == SCRIPT_NAME.as_bytes() {
            matching.push(bytes);
        }
    }
    match matching.as_slice() {
        [] => {}
        [one] if one == script => return Attach::AlreadyPresent,
        [_] => return Attach::Conflict("same_script_different_binding"),
        _ => return Attach::Conflict("duplicate_script_binding"),
    }
    let Some(count) = (parsed.scripts.len() as u16).checked_add(1) else { return Attach::Conflict("script_count_overflow") };
    existing.data[4..6].copy_from_slice(&count.to_le_bytes());
    existing.data.splice(insert_at..insert_at, script.iter().copied());
    Attach::Changed
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(subs: Vec<Sub>) -> Rec {
        Rec { sig: *b"PERK", form_id: 0x0100_0800, flags: 0, version_control: 0, form_version: 131, version2: 0, subs }
    }

    #[test]
    fn script_attaches_once_after_existing_scripts() {
        let mut one_script = vec![6, 0, 2, 0, 1, 0];
        one_script.extend([3, 0, b'F', b'o', b'o', 0, 0, 0]);
        let mut generated = vec![6, 0, 2, 0, 1, 0];
        let name = SCRIPT_NAME.as_bytes();
        generated.extend((name.len() as u16).to_le_bytes());
        generated.extend(name);
        generated.extend([0, 0, 0]);
        let mut furn = Rec { sig: *b"FURN", ..rec(vec![sub(b"EDID", *b"x\0"), sub(b"VMAD", one_script.clone())]) };
        assert_eq!(attach_buff_script(&mut furn, &generated), Attach::Changed);
        let data = furn.first(b"VMAD").unwrap();
        assert_eq!(&data[4..6], &[2, 0]);
        assert_eq!(&data[6..14], &one_script[6..]);
        assert_eq!(&data[14..], &generated[6..]);
        assert_eq!(attach_buff_script(&mut furn, &generated), Attach::AlreadyPresent);
        let mut bare = Rec { sig: *b"FURN", ..rec(vec![sub(b"EDID", *b"x\0")]) };
        assert_eq!(attach_buff_script(&mut bare, &generated), Attach::Changed);
        assert_eq!(bare.subs[0].sig, *b"VMAD");
    }
}

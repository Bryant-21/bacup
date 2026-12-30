use std::collections::BTreeMap;

use conv_core::{
    error::ConversionError,
    plugin::Sub,
};
use conv_translate::{
    default::Kind,
    driver::{
        Cand,
        mapper::{Mapper, MapperState},
        paths::Relocation,
    },
    emit::Emitter,
    rec::TRec,
    site::{FormKey, Site, SiteKind},
    world::{Outcome, Warning, World},
};

use super::super::fields::{Entry, edit};

type Addons = BTreeMap<FormKey, FormKey>;
const REGISTRY: &str = "oblivion/armor-addons";
const SHIELD: u32 = 1 << 29;

fn slots(data: &[u8]) -> Result<u32, String> {
    if data.len() != 4 { return Err("Oblivion BMDT requires 4 bytes".into()); }
    let source = u16::from_le_bytes([data[0], data[1]]);
    if source == 0 || source & 0x5e00 != 0 { return Err(format!("Unsupported Oblivion wearable slots {source:#06x}")); }
    let mut mask = 0;
    // shortcut: separate garments overlay FO4 skin; replace body partitions when visual fit is validated.
    // Head hides the face under a closed helmet; FO4's is FaceGen Head (32), its slot 30 only the top hair.
    for (bit, target) in [(0, 1 | (1 << 2)), (1, 2 | (1 << 22)), (2, 0x1c0), (3, 0x600),
        (4, 0x30), (5, 0xc000), (6, 1 << 21), (7, 1 << 24), (8, 1 << 20),
        (13, SHIELD), (15, 1 << 31)] {
        if source & (1 << bit) != 0 { mask |= target; }
    }
    Ok(mask)
}

pub fn seed(world: &mut World, state: &mut MapperState) -> Result<usize, ConversionError> {
    world.names.intern("Fallout4.esm");
    let sources: Vec<_> = world
        .source
        .form_ids(b"ARMO")
        .iter()
        .chain(world.source.form_ids(b"CLOT"))
        .filter_map(|raw| {
            let record = world.source.read(*raw)?;
            (record.flags & 0x20 == 0)
                .then(|| world.source_key(*raw))
                .flatten()
        })
        .collect();
    state
        .reserved
        .extend(world.source.all_form_ids().map(|raw| raw & 0x00ff_ffff));
    let mut mapper = Mapper {
        state,
        map: &mut world.mapper,
    };
    let mut addons = Addons::new();
    for source in sources {
        let identity = super::source_form(&world.names, source).to_string();
        let addon = super::keyed(&mut world.names, &mut mapper, "ARMA.ob", identity)?;
        if addon.local > 0x00ff_ffff {
            return Err(ConversionError::InvalidData(
                "Oblivion wearable addons exhausted output FormIDs".into(),
            ));
        }
        addons.insert(source, addon);
    }
    let count = addons.len();
    world.registries.insert(REGISTRY, vec![addons]);
    Ok(count)
}

pub fn lower(world: &World, c: &mut Cand) -> Outcome {
    if !matches!(&c.source_sig, b"ARMO" | b"CLOT") {
        return Outcome::KEEP;
    }
    let Some(addon) = world
        .registries
        .try_get::<Addons>(REGISTRY)
        .and_then(|rows| rows.first())
        .and_then(|addons| addons.get(&c.source))
        .copied()
    else {
        return Outcome::fail("Oblivion wearable has no reserved armor addon");
    };
    lower_with_addon(world, c, Some(addon))
}

pub fn validate(world: &World, c: &mut Cand) -> Outcome {
    lower_with_addon(world, c, None)
}

fn lower_with_addon(world: &World, c: &mut Cand, addon: Option<FormKey>) -> Outcome {
    let clothing = c.source_sig == *b"CLOT";
    let mut ground_variants = Vec::new();
    let mut target_flags = c.rec.flags & !(0x400 | 4 | 0x40);
    let result = edit(c, |entries| -> Result<Vec<Warning>, String> {
        let exact = |sig: &[u8; 4]| -> Result<&Entry, String> {
            let mut found = entries.iter().filter(|entry| entry.is(sig));
            match (found.next(), found.next()) {
                (Some(entry), None) => Ok(entry),
                _ => Err(format!("Wearable requires exactly one {}", String::from_utf8_lossy(sig))),
            }
        };
        let data = &exact(b"DATA")?.data;
        let expected = if clothing { 8 } else { 14 };
        if data.len() != expected {
            return Err(format!("Oblivion wearable DATA requires {expected} bytes"));
        }
        let weight = f32::from_le_bytes(data[expected - 4..].try_into().unwrap());
        if !weight.is_finite() || weight < 0.0 {
            return Err("Invalid Oblivion wearable weight".into());
        }
        let bmdt = &exact(b"BMDT")?.data;
        let mask = slots(bmdt)?;
        let non_playable = bmdt[2] & 0x40 != 0;
        target_flags |= if non_playable { 4 } else { 0 } | if mask & SHIELD != 0 { 0x40 } else { 0 };
        for entry in entries
            .iter()
            .filter(|entry| matches!(&entry.sig, b"MODL" | b"MOD2" | b"MOD3" | b"MOD4"))
        {
            let path = entry.text().ok_or("Wearable model is not text")?;
            if !path.is_empty()
                && (!path.to_ascii_lowercase().ends_with(".nif")
                    || path.starts_with(['/', '\\'])
                    || path.contains(':')
                    || path.split(['/', '\\']).any(|part| part == ".."))
            {
                return Err("Wearable model must be a relative NIF path".into());
            }
        }
        let worn = entries.iter().find(|entry| entry.is(b"MODL")).and_then(Entry::text)
            .filter(|path| !path.is_empty())
            .or_else(|| entries.iter().find(|entry| entry.is(b"MOD3")).and_then(Entry::text).filter(|path| !path.is_empty()))
            .ok_or("Wearable has no worn model")?;
        let mut ground = entries
            .iter()
            .find(|entry| entry.is(b"MOD2"))
            .and_then(Entry::text)
            .filter(|path| !path.is_empty())
            .unwrap_or(worn);
        let mut female = entries
            .iter()
            .find(|entry| entry.is(b"MOD4"))
            .and_then(Entry::text)
            .filter(|path| !path.is_empty())
            .unwrap_or_else(|| ground.clone());
        let target_data = [if clothing { data.clone() } else { [data[2..6].to_vec(), data[10..14].to_vec()].concat() }, vec![0; 4]].concat();
        let mut armor = vec![0; 8];
        if !clothing { armor[..2].copy_from_slice(&(u16::from_le_bytes(data[..2].try_into().unwrap()) / 100).to_le_bytes()); }
        let enchantment = super::enchantment(world, entries);
        let warnings = vec![Warning::new(
            "oblivion_wearable_preview",
            "Wearable uses FO4 armor slots; source durability and hide-jewelry flags are not converted. Separate garments overlay the human skin; fit requires visual verification",
        )];
        let Some(addon) = addon else { return Ok(warnings); };
        for path in [&mut ground, &mut female] {
            if entries.iter().filter(|e| matches!(&e.sig, b"MODL" | b"MOD3")).filter_map(Entry::text)
                .any(|worn| worn.replace('\\', "/").eq_ignore_ascii_case(&path.replace('\\', "/"))) {
                ground_variants.push(path.clone());
                *path = format!("{}_ground.nif", &path[..path.len() - 4]);
            }
        }
        let fallout4 = world.names.get("Fallout4.esm").expect("armor seed interns target master");
        entries.retain(|entry| matches!(&entry.sig, b"EDID" | b"FULL"));
        entries.extend(enchantment.map(|key| Entry::fk(b"EITM", key)));
        entries.extend([
            Entry::bytes(b"OBND", &[0; 12]),
            Entry::str(b"MOD2", &ground),
            Entry::str(b"MOD4", &female),
            Entry::uint(b"BOD2", mask),
            Entry::fk(
                b"RNAM",
                FormKey {
                    plugin: fallout4,
                    local: 0x13746,
                },
            ),
            Entry::fitted(b"DATA", target_data, &[]),
            Entry::fitted(b"FNAM", armor, &[]),
            Entry::uint(b"INDX", 0),
        ]);
        if mask & SHIELD != 0 { entries.push(Entry::fk(b"ETYP", FormKey { plugin: fallout4, local: 0x141e8 })); }
        entries.push(Entry::fk(b"MODL", addon));
        Ok(warnings)
    });
    match result {
        Ok(warnings) => {
            ground_variants.sort();
            ground_variants.dedup();
            c.decisions.extend(ground_variants.into_iter().map(|source_path| conv_translate::world::Decision {
                kind: "oblivion_wearable_ground_variant",
                message: serde_json::json!({"source_path": source_path}).to_string(),
            }));
            c.rec.sig = *b"ARMO";
            c.rec.flags = target_flags;
            Outcome {
                warnings,
                ..Outcome::KEEP
            }
        }
        Err(error) => Outcome::fail(error),
    }
}

pub fn emit(
    world: &World,
    out: &mut conv_core::world::World,
    emitter: &mut Emitter,
    relocation: &Relocation,
) -> Result<usize, ConversionError> {
    let Some(addons) = world.registries.try_get::<Addons>(REGISTRY).and_then(|rows| rows.first()) else {
        return Ok(0);
    };
    let mut count = 0;
    for (source, addon) in addons {
        let Some(owner) = world.mapper.get(source) else {
            continue;
        };
        let owner_key = out.from_named(&(world.names.name(owner.plugin).into(), owner.local));
        if out.record(owner_key).is_none_or(|record| record.sig != *b"ARMO") {
            continue;
        }
        let index = world
            .source
            .masters
            .iter()
            .position(|name| name.eq_ignore_ascii_case(world.names.name(source.plugin)))
            .unwrap_or(world.source.masters.len()) as u32;
        let record = world
            .source
            .read((index << 24) | source.local)
            .ok_or_else(|| ConversionError::Missing("Oblivion wearable source".into()))?;
        let model = |sig| {
            record
                .first(sig)
                .map(conv_translate::default::zstring)
                .filter(|path| !path.is_empty())
        };
        let mask = slots(record.first(b"BMDT").unwrap_or_default()).map_err(ConversionError::InvalidData)?;
        let male = model(b"MODL").or_else(|| model(b"MOD3")).ok_or_else(|| ConversionError::Missing("Oblivion worn model".into()))?;
        let female = model(b"MOD3").unwrap_or_else(|| male.clone());
        let mut head = TRec {
            sig: *b"ARMA",
            key: *addon,
            flags: 0,
            version_control: 0,
            form_version: 131,
            version2: 0,
            subs: vec![
                Sub {
                    sig: *b"BOD2",
                    data: mask.to_le_bytes().to_vec(),
                },
                Sub {
                    sig: *b"RNAM",
                    data: vec![0; 4],
                },
                Sub {
                    sig: *b"DNAM",
                    data: vec![0, 0, 0, 0, 2, 0, 0, 23, 0, 0, 0, 0],
                },
            ],
            sites: vec![Site {
                sub: 1,
                off: 0,
                kind: SiteKind::FormRef(FormKey {
                    plugin: world
                        .names
                        .get("Fallout4.esm")
                        .expect("armor seed interns target master"),
                    local: 0x13746,
                }),
            }],
            warnings: vec![],
        };
        let mut kinds = vec![Kind::Uint(4), Kind::FormId, Kind::Fitted];
        let first = |path: &str| format!("{}_1stPerson.nif", &path[..path.len() - 4]);
        for (sig, path) in [
            (b"MOD2", male.clone()),
            (b"MOD3", female.clone()),
            (b"MOD4", first(&male)),
            (b"MOD5", first(&female)),
        ] {
            if matches!(sig, b"MOD4" | b"MOD5") && mask & (SHIELD | 0x1f0 | (1 << 21) | (1 << 24)) == 0 { continue; }
            head.subs.push(Sub {
                sig: *sig,
                data: [path.as_bytes(), &[0]].concat(),
            });
            kinds.push(Kind::Str);
        }
        relocation.apply(&mut head, &kinds);
        out.try_add(emitter.bind(&world.names, &head, head.subs.clone(), &head.sites))?;
        count += 1;
    }
    Ok(count)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn closed_helmets_hide_the_face_and_open_ones_do_not() {
        const FACEGEN_HEAD: u32 = 1 << 2;
        assert_eq!(slots(&[3, 0, 0, 0]).unwrap(), 1 | 2 | FACEGEN_HEAD | (1 << 22), "Head and Hair");
        assert_eq!(slots(&[2, 0, 0, 0]).unwrap() & FACEGEN_HEAD, 0, "Hair");
    }
}

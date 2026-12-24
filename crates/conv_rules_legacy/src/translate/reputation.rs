//! FNV reputation on FO4 (Fusion Framework's reputation module owns the logic). FO4 has no REPU, so each source REPU
//! becomes eight AVIFs and a FormList in the output, each with a converter key of its own, and the REPU maps to the
//! fame one: scripts bind it as an ActorValue property and conditions read the values with GetValue on the player.
//!
//! | slot | EditorID | value |
//! |---|---|---|
//! | 0 | the REPU's own (name = its FULL) | fame |
//! | 1 | `<EDID>_Infamy` | infamy |
//! | 2..4 | `<EDID>_ThresholdMixed` / `_ThresholdGood` / `_ThresholdBad` | GetReputationThreshold per axis (default 1 = neutral) |
//! | 5 | `<EDID>_ReputationMax` | default value = the REPU's maximum (`DATA`) |
//! | 6, 7 | `<EDID>_FamePct` / `_InfamyPct` | GetReputationPct: fame / infamy over the maximum |
//! | 8 | `<EDID>_CrimeFactions` (FLST) | the factions whose `WMI1` names this REPU: crimes against them add infamy |
//!
//! `creature::karma_reputation` lists each block in the reputation catalog, which keeps the threshold and
//! percentage values in step; the condition lowerings find each slot by its key ([`slot_key`]), the catalog by the
//! slot's own synthetic source in the mapping table ([`slot_source`]).

use conv_core::plugin::Sub;
use conv_translate::default::{zstring, Kind};
use conv_translate::driver::mapper::{Mapper, MapperState};
use conv_translate::rec::TRec;
use conv_translate::site::{FormKey, LStr, Site, SiteKind};
use conv_translate::world::World;

use super::seed::Generated;

/// GetReputationThreshold's axis 0/1/2 is slot `THRESHOLD_MIXED + axis`.
pub use conv_fnv_scripting::fnv_conditions::{
    reputation_slot_key as slot_key, reputation_slot_source_plugin as slot_source, REPUTATION_CRIME_FACTIONS as CRIME_FACTIONS, REPUTATION_FAME as FAME,
    REPUTATION_FAME_PCT as FAME_PCT, REPUTATION_INFAMY as INFAMY, REPUTATION_INFAMY_PCT as INFAMY_PCT, REPUTATION_MAX as MAX,
    REPUTATION_THRESHOLD_MIXED as THRESHOLD_MIXED,
};

pub fn seed(world: &mut World, state: &mut MapperState) -> Vec<Generated> {
    let sources: Vec<_> = world
        .source
        .form_ids(b"REPU")
        .iter()
        .filter_map(|raw| Some((world.source_key(*raw)?, world.source.read(*raw)?)))
        .collect();
    let factions: Vec<(FormKey, String, FormKey)> = world
        .source
        .form_ids(b"FACT")
        .iter()
        .filter_map(|raw| {
            let rec = world.source.read(*raw)?;
            let link = world.source_key(u32::from_le_bytes(rec.first(b"WMI1")?.get(..4)?.try_into().ok()?))?;
            Some((world.source_key(*raw)?, rec.first(b"EDID").map(zstring).unwrap_or_default(), link))
        })
        .collect();
    let mut records = Vec::new();
    for (source, rec) in sources {
        let editor_id = rec.first(b"EDID").map(zstring).unwrap_or_default();
        let name = rec.first(b"FULL").map(zstring).unwrap_or_default();
        let maximum = rec.first(b"DATA").and_then(|d| d.get(..4)).map(|d| f32::from_le_bytes(d.try_into().unwrap())).unwrap_or(0.0);
        let mut mapper = Mapper { state, map: &mut world.mapper };
        if editor_id.is_empty() || mapper.lookup(source).is_some() {
            continue;
        }
        let plugin = world.names.name(source.plugin).to_string();
        let mut at = |slot: usize| -> FormKey {
            let synthetic = if slot == FAME { source } else { FormKey { plugin: world.names.intern(&slot_source(&plugin, slot)), local: source.local } };
            let key = slot_key(&plugin, source.local, slot);
            mapper.allocate_keyed(synthetic, &key).unwrap_or_else(|error| panic!("converter id for {key}: {error}"))
        };
        let mut slots = [FormKey { plugin: 0, local: 0 }; 9];
        for (slot, key) in slots.iter_mut().enumerate() {
            *key = at(slot);
        }
        records.push(avif(slots[FAME], &editor_id, Some(&name), 0.0));
        records.push(avif(slots[INFAMY], &format!("{editor_id}_Infamy"), None, 0.0));
        for (axis, label) in ["Mixed", "Good", "Bad"].into_iter().enumerate() {
            records.push(avif(slots[THRESHOLD_MIXED + axis], &format!("{editor_id}_Threshold{label}"), None, 1.0));
        }
        records.push(avif(slots[MAX], &format!("{editor_id}_ReputationMax"), None, maximum));
        records.push(avif(slots[FAME_PCT], &format!("{editor_id}_FamePct"), None, 0.0));
        records.push(avif(slots[INFAMY_PCT], &format!("{editor_id}_InfamyPct"), None, 0.0));
        let members: Vec<FormKey> = factions
            .iter()
            .filter(|(_, _, link)| *link == source)
            .map(|(faction, faction_editor_id, _)| mapper.allocate_or_resolve(*faction, Some(faction_editor_id).filter(|e| !e.is_empty()).map(String::as_str), *b"FACT"))
            .collect();
        records.push(form_list(slots[CRIME_FACTIONS], &format!("{editor_id}_CrimeFactions"), &members));
    }
    records
}

fn form_list(key: FormKey, editor_id: &str, members: &[FormKey]) -> Generated {
    let mut edid = editor_id.as_bytes().to_vec();
    edid.push(0);
    let mut subs = vec![Sub { sig: *b"EDID", data: edid }];
    let mut kinds = vec![Kind::Str];
    let mut sites = Vec::new();
    for member in members {
        sites.push(Site { sub: subs.len() as u32, off: 0, kind: SiteKind::FormRef(*member) });
        subs.push(Sub { sig: *b"LNAM", data: member.local.to_le_bytes().to_vec() });
        kinds.push(Kind::FormId);
    }
    Generated {
        trec: TRec { sig: *b"FLST", key, flags: 0, version_control: 0, form_version: 131, version2: 0, subs, sites, warnings: Vec::new() },
        kinds,
    }
}

fn avif(key: FormKey, editor_id: &str, name: Option<&str>, default_value: f32) -> Generated {
    let mut edid = editor_id.as_bytes().to_vec();
    edid.push(0);
    let mut subs = vec![Sub { sig: *b"EDID", data: edid }];
    let mut kinds = vec![Kind::Str];
    let mut sites = Vec::new();
    if let Some(name) = name.filter(|name| !name.is_empty()) {
        sites.push(Site { sub: subs.len() as u32, off: 0, kind: SiteKind::LStr(LStr::Text(name.into())) });
        subs.push(Sub { sig: *b"FULL", data: vec![0; 4] });
        kinds.push(Kind::LStr);
    }
    subs.push(Sub { sig: *b"NAM0", data: default_value.to_le_bytes().to_vec() });
    kinds.push(Kind::Float);
    Generated {
        trec: TRec { sig: *b"AVIF", key, flags: 0, version_control: 0, form_version: 131, version2: 0, subs, sites, warnings: Vec::new() },
        kinds,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_slot_has_its_own_key_and_the_seed_and_lowerings_build_it_alike() {
        use conv_fnv_scripting::fnv_conditions::REPUTATION_SLOTS;
        let keys: std::collections::BTreeSet<String> = (0..REPUTATION_SLOTS.len()).map(|slot| slot_key("FalloutNV.esm", 0x1234, slot).to_string()).collect();
        assert_eq!(keys.len(), REPUTATION_SLOTS.len());
        assert_eq!(slot_key("FALLOUTNV.ESM", 0x1234, INFAMY), slot_key("falloutnv.esm", 0x1234, INFAMY));
        assert_eq!(slot_key("FalloutNV.esm", 0x1234, CRIME_FACTIONS).as_str(), "FLST.reputation|falloutnv.esm:001234");
    }

    #[test]
    fn avif_carries_name_site_and_default_value() {
        let g = avif(FormKey { plugin: 1, local: 0x800 }, "RepNVNCR_ReputationMax", None, 80.0);
        assert_eq!(g.trec.subs.iter().map(|s| s.sig).collect::<Vec<_>>(), [*b"EDID", *b"NAM0"]);
        assert_eq!(g.trec.subs[1].data, 80f32.to_le_bytes());
        let g = avif(FormKey { plugin: 1, local: 0x800 }, "RepNVNCR", Some("NCR"), 0.0);
        assert_eq!(g.trec.subs[1].sig, *b"FULL");
        assert_eq!(g.trec.sites[0].kind, SiteKind::LStr(LStr::Text("NCR".into())));
        assert_eq!(g.kinds, [Kind::Str, Kind::LStr, Kind::Float]);
    }
}

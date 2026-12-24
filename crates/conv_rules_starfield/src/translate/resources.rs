//! Starfield resources (`IRES`) as FO4 components (`CMPO`), one per resource some MISC, COBJ or RSPJ
//! uses: the IRES name and EditorID, the resource MISC as the scrap item (`MNAM`) and its value
//! (`DATA`), FO4 `c_Steel`'s crafting sound and scrap scalar. [`seed`] gives each one a fresh output id
//! before the run (a dropped IRES id goes to another record) and maps the IRES to it, so MISC `CVPA`,
//! COBJ `FVPA` and every other reference resolve through the ordinary mapping. Other IRES (mission
//! supply demands, unused organic variants, tests) drop as [`RESOURCE_UNUSED`].

use conv_core::converter_ids::{form, ConverterKey};
use conv_core::error::ConversionError;
use conv_core::plugin::{Plugin, Rec};
use conv_rules_fo76::translate::fields::{take, put, Entry};
use conv_translate::driver::mapper::{Mapper, MapperState};
use conv_translate::driver::Step;
use conv_translate::site::FormKey;
use conv_translate::world::{Outcome, World};
use rustc_hash::FxHashMap;

use super::weapons::{edid, fitted, u32_at};

pub const RESOURCE_UNUSED: &str = "starfield_resource_unused";
/// The FO4 component whose crafting sound and scrap scalar every converted resource takes.
const FO4_TEMPLATE: &str = "c_Steel";
const STARFIELD_ROW: usize = 12;

/// Every IRES (raw FormID) some MISC `CVPA`, COBJ `FVPA` or RSPJ `FVPA` row names, with its resource
/// MISC: the item its `ResourceItem` link recipe creates, else a MISC whose only component it is.
pub fn used(source: &Plugin) -> Vec<(u32, u32)> {
    let mut named: Vec<u32> = Vec::new();
    let mut sole: FxHashMap<u32, u32> = FxHashMap::default();
    for (sig, sub) in [(b"MISC", b"CVPA"), (b"COBJ", b"FVPA"), (b"RSPJ", b"FVPA")] {
        for &raw in source.form_ids(sig) {
            let Some(rec) = source.read(raw) else { continue };
            let rows: Vec<u32> = rec.first(sub).unwrap_or_default().chunks_exact(STARFIELD_ROW).filter_map(|r| u32_at(r, 0)).filter(|f| source.sig(*f) == Some(*b"IRES")).collect();
            if sig == b"MISC" && rows.len() == 1 {
                sole.entry(rows[0]).or_insert(raw);
            }
            named.extend(rows);
        }
    }
    named.sort_unstable();
    named.dedup();
    named.into_iter().filter_map(|ires| Some((ires, resource_item(source, ires).or_else(|| sole.get(&ires).copied())?))).collect()
}

/// The MISC an IRES's link recipe (the COBJ among its form fields) creates.
fn resource_item(source: &Plugin, ires: u32) -> Option<u32> {
    let rec = source.read(ires)?;
    rec.subs.iter().filter(|s| s.data.len() == 4).filter_map(|s| u32_at(&s.data, 0)).filter(|f| source.sig(*f) == Some(*b"COBJ")).find_map(|cobj| {
        let made = source.read(cobj)?.first(b"CNAM").and_then(|d| u32_at(d, 0))?;
        (source.sig(made) == Some(*b"MISC")).then_some(made)
    })
}

/// Maps every [`used`] IRES to its CMPO, keyed by the IRES; returns how many. Source ids stay out of the
/// allocation (a dropped IRES id is taken by another record).
pub fn seed(world: &mut World, state: &mut MapperState) -> Result<usize, ConversionError> {
    let keys: Vec<FormKey> = used(&world.source).iter().filter_map(|(ires, _)| world.source_key(*ires)).collect();
    let reserved = state.reserved.clone();
    state.reserved.extend(world.source.all_form_ids().map(|raw| raw & 0x00FF_FFFF));
    let mut mapper = Mapper { state: &mut *state, map: &mut world.mapper };
    let seeded = keys.iter().try_for_each(|&k| mapper.allocate_keyed(k, &ConverterKey::new("CMPO.resource", form(world.names.name(k.plugin), k.local))).map(|_| ()));
    state.reserved = reserved;
    seeded.map(|()| keys.len())
}

/// The pre step: a seeded IRES becomes its CMPO, any other drops.
pub fn step(world: &World) -> Step {
    let items: FxHashMap<u32, u32> = used(&world.source).into_iter().map(|(ires, misc)| (ires & 0x00FF_FFFF, misc)).collect();
    let fo4 = world.masters.first().and_then(|m| Some((world.names.get(&m.name)?, template(m)?)));
    Box::new(move |world, c| {
        if c.rec.sig != *b"IRES" {
            return Outcome::KEEP;
        }
        let (Some(&misc), true, Some((fo4, tpl))) = (items.get(&c.source.local), world.mapper.contains_key(&c.source), fo4.as_ref()) else {
            return Outcome::drop(RESOURCE_UNUSED, "no MISC, COBJ or RSPJ uses it");
        };
        let value = world.source.read(misc).and_then(|r| r.first(b"DATA").and_then(|d| u32_at(d, 0))).unwrap_or(0);
        let fo4_fk = |sig| tpl.first(sig).and_then(|d| u32_at(d, 0)).map(|local| FormKey { plugin: *fo4, local: local & 0x00FF_FFFF });
        let old = take(c);
        let mut out: Vec<Entry> = old.iter().filter(|e| e.is(b"EDID")).cloned().collect();
        out.push(fitted(b"OBND", &[0; 12]));
        out.extend(old.iter().find(|e| e.is(b"FULL")).cloned());
        out.extend(fo4_fk(b"CUSD").map(|k| Entry::fk(b"CUSD", k)));
        out.push(fitted(b"DATA", &value.to_le_bytes()));
        out.extend(world.source_key(misc).map(|k| Entry::fk(b"MNAM", k)));
        out.extend(fo4_fk(b"GNAM").map(|k| Entry::fk(b"GNAM", k)));
        c.rec.sig = *b"CMPO";
        put(c, out);
        Outcome::KEEP
    })
}

fn template(fo4: &Plugin) -> Option<Rec> {
    fo4.form_ids(b"CMPO").iter().filter_map(|&raw| fo4.read(raw)).find(|r| edid(r).eq_ignore_ascii_case(FO4_TEMPLATE))
}

#[cfg(test)]
pub(crate) mod tests {
    use std::sync::Arc;

    use conv_core::plugin::{Plugin, Rec, Sub};
    use conv_translate::driver::mapper::{EidIndex, MapperState};
    use conv_translate::world::{RunConfig, World};

    use super::*;
    use crate::translate::records::tests::cand;

    pub fn rec(sig: &[u8; 4], form_id: u32, subs: &[(&[u8; 4], Vec<u8>)]) -> Rec {
        Rec { sig: *sig, form_id, flags: 0, version_control: 0, form_version: 131, version2: 0, subs: subs.iter().map(|(s, d)| Sub { sig: **s, data: d.clone() }).collect() }
    }

    pub fn z(text: &str) -> Vec<u8> {
        [text.as_bytes(), &[0]].concat()
    }

    pub fn row(form: u32, n: u32) -> Vec<u8> {
        [form.to_le_bytes(), n.to_le_bytes(), [0; 4]].concat()
    }

    /// Lead (link recipe), Water (only a MISC), a mission supply IRES no MISC makes, an unused one.
    pub fn world() -> World {
        world_with(Vec::new())
    }

    pub fn world_with(extra: Vec<Rec>) -> World {
        let mut records = vec![
            rec(b"IRES", 0x0057C1, &[(b"EDID", z("ResInorgCommonLead")), (b"NAM2", 0x05EF54u32.to_le_bytes().to_vec())]),
            rec(b"IRES", 0x0057C5, &[(b"EDID", z("ResInorgCommonWater_L"))]),
            rec(b"IRES", 0x0057C6, &[(b"EDID", z("ResMissionSupplyNeed001"))]),
            rec(b"IRES", 0x0057C7, &[(b"EDID", z("ResTest"))]),
            rec(b"COBJ", 0x05EF54, &[(b"EDID", z("co_Resource_Inorg_Lead")), (b"CNAM", 0x005568u32.to_le_bytes().to_vec())]),
            rec(b"COBJ", 0x05EF55, &[(b"EDID", z("co_MissionSupplyNeed001")), (b"FVPA", row(0x0057C6, 1))]),
            rec(b"MISC", 0x005568, &[(b"EDID", z("InorgCommonLead")), (b"CVPA", row(0x0057C1, 1)), (b"DATA", [10u32.to_le_bytes(), 0.7f32.to_le_bytes()].concat())]),
            rec(b"MISC", 0x005569, &[(b"EDID", z("InorgCommonWater")), (b"CVPA", row(0x0057C5, 1))]),
        ];
        records.extend(extra);
        let source = Plugin::from_records("Starfield.esm", &[], &records).unwrap();
        let fo4 = Plugin::from_records("Fallout4.esm", &[], &[rec(b"CMPO", 0x01FA98, &[(b"EDID", z("c_Steel")), (b"CUSD", 0x020A53u32.to_le_bytes().to_vec()), (b"DATA", 1u32.to_le_bytes().to_vec()), (b"GNAM", 0x2074A5u32.to_le_bytes().to_vec())])]).unwrap();
        let config = RunConfig { source_game: "starfield".into(), target_game: "fo4".into(), output_plugin: "Starfield.esm".into(), target_localized: false };
        World::new(config, Arc::new(source), false, Default::default(), Vec::new(), vec![Arc::new(fo4)]).unwrap()
    }

    #[test]
    fn used_resources_get_fresh_components_with_their_item() {
        let mut w = world();
        assert_eq!(used(&w.source), [(0x0057C1, 0x005568), (0x0057C5, 0x005569)], "the mission supply IRES makes no MISC, the test one is unused");
        let mut state = MapperState::new(conv_translate::driver::mapper_options(&w), Arc::new(EidIndex::default()));
        assert_eq!(seed(&mut w, &mut state).unwrap(), 2);
        let lead = w.mapper[&w.source_key(0x0057C1).unwrap()];
        assert_eq!(lead.plugin, state.options.output);
        assert_eq!(state.keyed(&ConverterKey::new("CMPO.resource", "starfield.esm:0057C1")), Some(lead), "the IRES's key");
        assert!(w.source.read(lead.local).is_none(), "never a source id");
        assert!(state.reserved.is_empty(), "the reservation is the seed's own");

        let step = step(&w);
        let mut c = cand(b"IRES", vec![Entry::str(b"EDID", "ResInorgCommonLead")]);
        c.source = w.source_key(0x0057C1).unwrap();
        let o = step(&w, &mut c);
        assert!(c.apply(o));
        let fo4 = w.names.get("Fallout4.esm").unwrap();
        assert_eq!(c.rec.sig, *b"CMPO");
        assert_eq!(c.rec.subs.iter().map(|s| s.sig).collect::<Vec<_>>(), [*b"EDID", *b"OBND", *b"CUSD", *b"DATA", *b"MNAM", *b"GNAM"]);
        assert_eq!(c.rec.subs[3].data, 10u32.to_le_bytes(), "the resource MISC's value");
        let sites: Vec<_> = c.rec.sites.iter().map(|s| (s.sub, s.kind.clone())).collect();
        use conv_translate::site::SiteKind::FormRef;
        assert_eq!(sites, [(2, FormRef(FormKey { plugin: fo4, local: 0x020A53 })), (4, FormRef(w.source_key(0x005568).unwrap())), (5, FormRef(FormKey { plugin: fo4, local: 0x2074A5 }))]);

        let mut c = cand(b"IRES", vec![]);
        c.source = w.source_key(0x0057C6).unwrap();
        let o = step(&w, &mut c);
        assert!(!c.apply(o), "no MISC: dropped");
        assert_eq!(c.decisions[0].kind, RESOURCE_UNUSED);
    }
}

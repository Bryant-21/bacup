//! Starfield vehicles (the SFBGS004 REV-8): a FURN carrying a `BGSVehicleConfig` component. FO4 keeps it
//! a sit furniture the player activates ("Drive"); B21_Vehicles drives it from the catalog in
//! `F4SE/Plugins/B21_Vehicles/` (`conversion::phase::starfield_vehicle_data`). The FO4 record starts on a vanilla
//! sit animation; `convert_starfield_weapon_animations` swaps it for the converted Starfield rover driver set
//! (`conversion::phase::animations::starfield_rover`) once those clips are written.

use conv_rules_fo76::translate::fields::{Entry, edit};
use conv_translate::default::Kind;
use conv_translate::driver::Cand;
use conv_translate::site::{FormKey, SiteKind};
use conv_translate::world::{Outcome, World};

/// `Fallout4.esm` `AnimFurnChairSitAnims` (KYWD 030BB2), the vanilla chair sit/enter/exit set.
pub const FO4_ANIM_FURN_CHAIR_SIT: u32 = 0x03_0BB2;
const FO4_MASTER: &str = "Fallout4.esm";

/// A vehicle FURN (its `BGSVehicleConfig` component, with the `VCCD` packed config, not stripped yet)
/// gets FO4's chair sit keyword next to its own (`VehicleKeyword` stays for the plugin).
pub fn vehicle_furniture(world: &World, c: &mut Cand) -> Outcome {
    if c.rec.sig == *b"FURN" && c.rec.subs.iter().any(|s| s.sig == *b"VCCD") {
        add_fo4_keyword(world, c, FO4_ANIM_FURN_CHAIR_SIT);
    }
    Outcome::KEEP
}

/// Adds `local` of Fallout4.esm to the record's keywords.
pub(super) fn add_fo4_keyword(world: &World, c: &mut Cand, local: u32) {
    let Some(fo4) = world.names.get(FO4_MASTER) else {
        return;
    };
    let key = FormKey { plugin: fo4, local };
    edit(c, |entries| {
        let count = match entries.iter_mut().find(|e| e.is(b"KWDA")) {
            Some(kwda) => {
                kwda.sites
                    .push((kwda.data.len() as u32, SiteKind::FormRef(key)));
                kwda.data.extend_from_slice(&key.local.to_le_bytes());
                kwda.data.len() / 4
            }
            None => {
                let mut kwda = Entry::bytes(b"KWDA", &key.local.to_le_bytes());
                kwda.kind = Kind::FormIds;
                kwda.sites.push((0, SiteKind::FormRef(key)));
                let at = entries
                    .iter()
                    .position(|e| e.is(b"MODL"))
                    .map_or(entries.len(), |i| i + 1);
                entries.insert(at, kwda);
                1
            }
        };
        match entries.iter().position(|e| e.is(b"KSIZ")) {
            Some(i) => entries[i] = Entry::uint(b"KSIZ", count as u32),
            None => {
                let at = entries.iter().position(|e| e.is(b"KWDA")).unwrap();
                entries.insert(at, Entry::uint(b"KSIZ", count as u32));
            }
        }
    });
}

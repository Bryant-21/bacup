//! Target-preflight EditorID rows built from the opened target masters: every record with an EditorID in the
//! official masters, each master's rows ordered by rendered FormKey, the first row per (case-folded EditorID,
//! signature) kept, then FO4's built-in rows for records the masters carry no EditorID for.

use conv_core::plugin::Sig;
use conv_translate::site::FormKey;
use conv_translate::world::World;
use rayon::prelude::*;
use rustc_hash::FxHashSet;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreflightRow {
    pub editor_id: String,
    pub target: FormKey,
    pub sig: Sig,
}

const FO4_OFFICIAL: [&str; 7] = ["Fallout4.esm", "DLCRobot.esm", "DLCworkshop01.esm", "DLCCoast.esm", "DLCworkshop02.esm", "DLCworkshop03.esm", "DLCNukaWorld.esm"];

const FO4_BUILTINS: &[(&str, &[u8; 4], u32)] = &[
    ("AnimationMult", b"AVIF", 0x0002D2),
    ("WeapReloadSpeedMult", b"AVIF", 0x0002D3),
    ("ActionPointsRate", b"AVIF", 0x0002D8),
    ("RadsRate", b"AVIF", 0x0002DB),
    ("MeleeDamage", b"AVIF", 0x0002DE),
    ("weaponSpeedMult", b"AVIF", 0x000312),
    ("PowerGenerated", b"AVIF", 0x00032E),
    ("Food", b"AVIF", 0x000331),
    ("Water", b"AVIF", 0x000332),
    ("Fatigue", b"AVIF", 0x00034F),
    ("ActionPointsRateMult", b"AVIF", 0x000359),
    ("ConditionRateMult", b"AVIF", 0x00035A),
    ("PowerArmorBattery", b"AVIF", 0x00035C),
    ("ReflectDamage", b"AVIF", 0x00035F),
    ("Sneak", b"AVIF", 0x00037F),
    ("PlayCredits", b"GLOB", 0x000063),
];

/// The rows for `world.masters`; an FO4 target uses only the official masters.
pub fn rows(world: &mut World) -> Vec<PreflightRow> {
    let fo4 = world.config.target_game == "fo4";
    let masters: Vec<_> = world.masters.iter().filter(|m| !fo4 || FO4_OFFICIAL.iter().any(|o| o.eq_ignore_ascii_case(&m.name))).cloned().collect();
    let mut sigs: Vec<Sig> = world.target_defs.recs.keys().copied().collect();
    sigs.sort_unstable();
    let mut out = Vec::new();
    let mut seen: FxHashSet<(String, Sig)> = FxHashSet::default();
    let mut push = |out: &mut Vec<PreflightRow>, editor_id: String, target: FormKey, sig: Sig| {
        if !editor_id.is_empty() && seen.insert((editor_id.to_lowercase(), sig)) {
            out.push(PreflightRow { editor_id, target, sig });
        }
    };
    for master in &masters {
        let ids: Vec<(Sig, u32)> = sigs.iter().flat_map(|s| master.form_ids(s).iter().map(move |id| (*s, *id))).collect();
        let found: Vec<(String, u32, Sig)> = ids
            .par_iter()
            .filter_map(|&(sig, id)| {
                let rec = master.read(id)?;
                Some((conv_translate::default::zstring(rec.first(b"EDID")?), id, sig))
            })
            .collect();
        let plugins: Vec<u16> = master.masters.iter().map(|m| world.names.intern(m)).collect();
        let own = world.names.intern(&master.name);
        let mut rows: Vec<(String, String, FormKey, Sig)> = found
            .into_iter()
            .map(|(eid, id, sig)| {
                let key = FormKey { plugin: plugins.get((id >> 24) as usize).copied().unwrap_or(own), local: id & 0x00FF_FFFF };
                (format!("{:06X}:{}", key.local, world.names.name(key.plugin)), eid, key, sig)
            })
            .collect();
        rows.sort_by(|a, b| a.0.cmp(&b.0));
        for (_, eid, key, sig) in rows {
            push(&mut out, eid, key, sig);
        }
    }
    if fo4 && masters.iter().any(|m| m.name.eq_ignore_ascii_case("Fallout4.esm")) {
        let plugin = world.names.intern("Fallout4.esm");
        for (eid, sig, local) in FO4_BUILTINS {
            push(&mut out, (*eid).to_string(), FormKey { plugin, local: *local }, **sig);
        }
    }
    out
}

//! The pair translation map on [`TRec`], the legacy FO4 target projections it runs, and the FO4 target hook
//! ([`target`]). The map is the driver's `map` slot ([`map_step`]), the target hook its `target` slot
//! ([`target::target_step`]).
//!
//! Per record, in order: the Starfield record fence, the FNV unused-ingredient sentinel, `skip_records` (unless
//! `Cand::ignore_skip`), legacy `CREA` → `NPC_`; then the signature's map: no map → the record route
//! (legacy/Skyrim sources: unclassified / blocked drops, [`projection`]); a map → `delegate`,
//! `target_record_type`, `drop`, `fields` (each renames the *first* subrecord of its signature), `transforms`
//! (every subrecord of the field's signature, in YAML order), and the legacy `MISC` `DATA` widening.
//!
//! Map YAML keys that are not 4-byte signatures (`Name`, `Data`, `group_model`, …) match no subrecord; they load
//! and do nothing.

use conv_core::error::ConversionError;
pub mod layouts;
pub mod projection;
pub mod target;
pub mod transforms;

use std::sync::OnceLock;

use conv_core::plugin::{Sig, Sub};
use rustc_hash::{FxHashMap, FxHashSet};
use serde_json::Value;

use crate::default::Kind;
use crate::driver::{Cand, Step};
use crate::world::{Deferred, Outcome, World};
use transforms::Transform;

const FO76: &str = include_str!("../../maps/fo76_to_fo4.yaml");
const SKYRIMSE: &str = include_str!("../../maps/skyrimse_to_fo4.yaml");
/// Both legacy Fallout games share this map.
const LEGACY_FALLOUT: &str = include_str!("../../maps/fnv_to_fo4.yaml");
const OBLIVION: &str = include_str!("../../maps/oblivion_to_fo4.yaml");
const STARFIELD: &str = include_str!("../../maps/starfield_to_fo4.yaml");
const FO4_STARFIELD: &str = include_str!("../../maps/fo4_to_starfield.yaml");

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Route {
    Compatible,
    TargetProjection,
    PairHook,
    TopologyRebuild,
    Blocked,
}

#[derive(Debug, Default)]
pub struct RecMap {
    pub target_sig: Option<Sig>,
    /// (source, target) subrecord renames, in YAML order.
    pub renames: Vec<(Sig, Sig)>,
    pub transforms: Vec<(Sig, Transform)>,
    pub drops: Vec<Sig>,
    pub delegate: Option<Deferred>,
}

#[derive(Debug, Default)]
pub struct PairMap {
    pub source_game: String,
    pub target_game: String,
    pub recs: FxHashMap<Sig, RecMap>,
    pub skip: FxHashSet<Sig>,
    pub routes: FxHashMap<Sig, Route>,
    /// Target masters that are another pair's converted output (FO3.esm's FNV.esm): not FO4 settings.
    pub converted_masters: Vec<String>,
    fo4_setting_names: OnceLock<FxHashSet<String>>,
    /// The face tint layers of each FO4 race, by the race's object id.
    fo4_race_tints: OnceLock<FxHashMap<u32, FxHashSet<u16>>>,
}

/// Fallout4.exe's GameSettingCollection settings; the masters' `GMST` records are added per run.
const FO4_EXE_GAME_SETTINGS: &str = include_str!("fo4_exe_game_settings.txt");

fn sig4(text: &str) -> Option<Sig> {
    text.as_bytes().try_into().ok()
}

impl PairMap {
    /// The embedded map of `source → target` (empty for a pair without one).
    pub fn for_pair(source_game: &str, target_game: &str) -> Result<Self, ConversionError> {
        let text = match (source_game, target_game) {
            ("fo76", "fo4") => FO76,
            ("skyrimse", "fo4") => SKYRIMSE,
            ("fnv" | "fo3", "fo4") => LEGACY_FALLOUT,
            ("oblivion", "fo4") => OBLIVION,
            ("starfield", "fo4") => STARFIELD,
            ("fo4", "starfield") => FO4_STARFIELD,
            _ => "",
        };
        let mut map = PairMap { source_game: source_game.into(), target_game: target_game.into(), ..PairMap::default() };
        if text.trim().is_empty() {
            return Ok(map);
        }
        let raw: Value = serde_saphyr::from_str(text).map_err(|e| ConversionError::context(format!("{source_game}_to_{target_game}.yaml: {e}"), e))?;
        let Value::Object(root) = raw else { return Ok(map) };
        for (key, val) in root {
            match key.as_str() {
                "skip_records" => map.skip.extend(val.as_array().into_iter().flatten().filter_map(Value::as_str).filter_map(sig4)),
                "record_routes" => {
                    for (policy, sigs) in val.as_object().into_iter().flatten() {
                        let route = match policy.as_str() {
                            "compatible" => Route::Compatible,
                            "target_projection" => Route::TargetProjection,
                            "pair_hook" => Route::PairHook,
                            "topology_rebuild" => Route::TopologyRebuild,
                            "blocked" => Route::Blocked,
                            _ => continue,
                        };
                        for sig in sigs.as_array().into_iter().flatten().filter_map(Value::as_str).filter_map(sig4) {
                            map.routes.insert(sig, route);
                        }
                    }
                }
                "material_overrides" => {}
                sig => {
                    if let Some(sig) = sig4(sig) {
                        map.recs.insert(sig, rec_map(&val));
                    }
                }
            }
        }
        Ok(map)
    }

    fn pair(&self, source: &[&str]) -> bool {
        self.target_game == "fo4" && source.contains(&self.source_game.as_str())
    }

    /// FO4 matches `GMST`s by EditorID, so a converted setting named like one FO4 already has would
    /// replace FO4's value game-wide, whether it lives in a master or in the executable.
    fn fo4_has_setting(&self, world: &World, editor_id: &str) -> bool {
        self.fo4_setting_names
            .get_or_init(|| {
                let exe = FO4_EXE_GAME_SETTINGS.lines().filter(|l| !l.starts_with('#') && !l.is_empty());
                let masters = world.masters.iter().filter(|m| !self.converted_masters.iter().any(|c| c.eq_ignore_ascii_case(&m.name))).flat_map(|m| m.form_ids(b"GMST").iter().filter_map(|&id| m.read(id)))
                    .filter_map(|r| r.first(b"EDID").map(crate::default::zstring));
                exe.map(str::to_owned).chain(masters).map(|n| n.to_ascii_lowercase()).collect()
            })
            .contains(&editor_id.to_ascii_lowercase())
    }

    /// Skin tone, brows and makeup name layers of the race's table. Races FO4 has (humans, ghouls) keep FO4's table, which
    /// shares nearly all layer numbers with FO76's; the tables of other races are not carried over.
    fn keep_known_tints(&self, world: &World, c: &mut Cand) {
        let layers = self.fo4_race_tints.get_or_init(|| {
            let races = world.masters.iter().flat_map(|m| m.form_ids(b"RACE").iter().filter_map(|&id| m.read(id)));
            races.map(|r| (r.form_id & 0xFF_FFFF, r.subs.iter().filter(|s| s.sig == *b"TETI").filter_map(|s| tint_layer(&s.data)).collect())).collect()
        });
        let race = c.rec.position(b"RNAM").and_then(|at| {
            c.rec.sites_in(at).find_map(|site| match &site.kind {
                crate::site::SiteKind::FormRef(key) => Some(key.local),
                _ => None,
            })
        });
        let known = race.and_then(|race| layers.get(&race));
        let mut keep = false;
        retain(c, |s| match &s.sig {
            b"TETI" => {
                keep = tint_layer(&s.data).is_some_and(|layer| known.is_some_and(|known| known.contains(&layer)));
                keep
            }
            b"TEND" => keep,
            _ => true,
        });
    }

    pub fn apply(&self, world: &World, c: &mut Cand) -> Outcome {
        let sig = c.rec.sig;
        let name = String::from_utf8_lossy(&sig).into_owned();
        let rec_map = self.recs.get(&sig);
        if self.pair(&["fnv"]) && &sig == b"INGR" && c.source.local == 0x03_135B
            && crate::driver::collision::editor_id(&c.rec).as_deref() == Some("DoNotCreateNewIngredientsWeArentUsingThemInFallout")
        {
            return Outcome::drop("unused_legacy_ingredient_sentinel", format!("INGR {:06X} dropped: source placeholder is not a creatable ingredient", c.source.local));
        }
        if !c.ignore_skip && self.skip.contains(&sig) {
            return Outcome::drop("skip_records", format!("sig {name} in skip_records"));
        }
        let legacy = self.pair(&["fnv", "fo3"]);
        if self.pair(&["fnv", "fo3", "skyrimse", "starfield"]) && &sig == b"GMST"
            && let Some(editor_id) = crate::driver::collision::editor_id(&c.rec)
            && self.fo4_has_setting(world, &editor_id)
        {
            return Outcome::drop("fo4_game_setting_not_overridden", format!("GMST {editor_id} dropped: FO4 already defines this setting"));
        }
        if legacy && &sig == b"CREA" {
            c.rec.sig = *b"NPC_";
        }
        let Some(m) = rec_map else {
            if (self.pair(&["fnv", "fo3", "skyrimse"]) && !is_quest_runtime(&sig)) || self.pair(&["oblivion"]) {
                match self.routes.get(&sig) {
                    None => {
                        return Outcome::drop("unclassified_record_shape", format!("sig {name} has no explicit compatible, target-projection, pair-hook, topology, or blocked route"));
                    }
                    Some(Route::Blocked) => {
                        return Outcome::drop("required_field_lowering_blocked", format!("sig {name} is blocked because no semantically valid FO4 required-field lowering is registered"));
                    }
                    Some(Route::TargetProjection) => {
                        if let Err(blocker) = projection::complete(world, &self.source_game, c) {
                            return Outcome::drop("required_field_lowering_blocked", format!("sig {name} projection blocked: {blocker}"));
                        }
                    }
                    Some(_) => {}
                }
            }
            return Outcome::KEEP;
        };
        if let Some(kind) = m.delegate {
            return Outcome { verdict: crate::world::Verdict::Defer(kind), warnings: Vec::new() };
        }
        if let Some(t) = m.target_sig {
            c.rec.sig = t;
        }
        if !m.drops.is_empty() {
            retain(c, |s| !m.drops.contains(&s.sig));
        }
        if self.pair(&["fo76"]) && &sig == b"NPC_" {
            self.keep_known_tints(world, c);
        }
        for (from, to) in &m.renames {
            if let Some(at) = c.rec.position(from) {
                c.rec.subs[at].sig = *to;
            }
        }
        for (field, t) in &m.transforms {
            for at in 0..c.rec.subs.len() {
                if c.rec.subs[at].sig == *field {
                    t.apply(world, c, at);
                }
            }
        }
        if legacy && &c.rec.sig == b"MISC"
            && let Err(blocker) = projection::legacy_misc_data(c)
        {
            return Outcome::drop("required_field_lowering_blocked", format!("sig {name} projection blocked: {blocker}"));
        }
        Outcome::KEEP
    }
}

impl PairMap {
    /// Whether the map can change subrecord `sub` (of `kind`) of a `rec` record: named by its renames,
    /// drops or a transform that acts on `kind`; any subrecord of a projected record.
    pub fn mentions(&self, rec: &Sig, sub: &Sig, kind: Kind) -> bool {
        match self.recs.get(rec) {
            Some(m) => {
                m.renames.iter().any(|(a, b)| a != b && (a == sub || b == sub))
                    || m.transforms.iter().any(|(f, t)| f == sub && t.acts_on(kind))
                    || m.drops.contains(sub)
                    || (self.pair(&["fo76"]) && rec == b"NPC_" && matches!(sub, b"TETI" | b"TEND"))
                    || (self.pair(&["fnv", "fo3"]) && sub == b"DATA" && m.target_sig.unwrap_or(*rec) == *b"MISC")
            }
            None => self.routes.get(rec) == Some(&Route::TargetProjection),
        }
    }
}

pub fn map_step(map: PairMap) -> Step {
    Box::new(move |world, c| map.apply(world, c))
}

fn rec_map(val: &Value) -> RecMap {
    let mut m = RecMap::default();
    let Some(obj) = val.as_object() else { return m };
    m.target_sig = obj.get("target_record_type").and_then(Value::as_str).and_then(sig4);
    for (from, to) in obj.get("fields").and_then(Value::as_object).into_iter().flatten() {
        if let (Some(from), Some(to)) = (sig4(from), to.as_str().and_then(sig4)) {
            m.renames.push((from, to));
        }
    }
    for (field, config) in obj.get("transforms").and_then(Value::as_object).into_iter().flatten() {
        if let (Some(field), Some(t)) = (sig4(field), Transform::parse(config)) {
            m.transforms.push((field, t));
        }
    }
    m.drops = obj.get("drop").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).filter_map(sig4).collect();
    if obj.get("delegate").and_then(Value::as_str) == Some("fnv_legacy_scripting") {
        m.delegate = Some(Deferred::FnvLegacyScripting);
    }
    m
}

/// `TETI`: data type u16, layer number u16.
fn tint_layer(teti: &[u8]) -> Option<u16> {
    Some(u16::from_le_bytes(teti.get(2..4)?.try_into().ok()?))
}

fn is_quest_runtime(sig: &Sig) -> bool {
    matches!(sig, b"QUST" | b"DIAL" | b"INFO" | b"SCEN" | b"SMBN" | b"SMEN" | b"SMQN" | b"DLBR" | b"DLVW")
}

/// Keeps the subrecords `keep` accepts, with their sites and kinds.
pub(crate) fn retain(c: &mut Cand, mut keep: impl FnMut(&Sub) -> bool) {
    let mut at = 0;
    while at < c.rec.subs.len() {
        if keep(&c.rec.subs[at]) {
            at += 1;
        } else {
            c.rec.remove_sub(at);
            c.kinds.remove(at);
        }
    }
}

/// Appends `sub` with `kind`, without a presence check.
pub(crate) fn push(c: &mut Cand, sig: Sig, data: Vec<u8>, kind: Kind) -> usize {
    c.kinds.push(kind);
    c.rec.push_sub(Sub { sig, data })
}

pub(crate) fn insert(c: &mut Cand, at: usize, sig: Sig, data: Vec<u8>, kind: Kind) {
    c.rec.insert_sub(at, Sub { sig, data });
    c.kinds.insert(at, kind);
}

/// Stable-sorts the subrecords by `rank`, sites and kinds moving with them.
pub(crate) fn reorder(c: &mut Cand, rank: impl Fn(&Sig) -> usize) {
    let mut order: Vec<usize> = (0..c.rec.subs.len()).collect();
    order.sort_by_key(|&i| rank(&c.rec.subs[i].sig));
    let mut new_index = vec![0u32; order.len()];
    for (to, &from) in order.iter().enumerate() {
        new_index[from] = to as u32;
    }
    let subs = std::mem::take(&mut c.rec.subs);
    let mut subs: Vec<Option<Sub>> = subs.into_iter().map(Some).collect();
    c.rec.subs = order.iter().map(|&i| subs[i].take().unwrap()).collect();
    c.kinds = order.iter().map(|&i| c.kinds[i]).collect();
    for site in &mut c.rec.sites {
        site.sub = new_index[site.sub as usize];
    }
    c.rec.sites.sort_by_key(|s| (s.sub, s.off));
}

/// The text of a string subrecord: a zstring, or an lstring's text.
pub(crate) fn text(c: &Cand, at: usize) -> Option<String> {
    match c.kinds[at] {
        Kind::Str => Some(crate::default::zstring(&c.rec.subs[at].data)),
        Kind::LStr => c.rec.sites_in(at).find_map(|s| match &s.kind {
            crate::site::SiteKind::LStr(crate::site::LStr::Text(t)) => Some(t.clone()),
            crate::site::SiteKind::LStr(crate::site::LStr::Id(id)) => Some(id.to_string()),
            crate::site::SiteKind::FormRef(_) => None,
        }),
        _ => None,
    }
}

pub(crate) fn zstr(text: &str) -> Vec<u8> {
    let mut d = text.as_bytes().to_vec();
    d.push(0);
    d
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use conv_core::plugin::{Plugin, Rec};
    use rustc_hash::FxHashMap;

    use super::*;
    use crate::rec::TRec;
    use crate::site::FormKey;
    use crate::world::{RunConfig, Verdict};

    fn world(source_game: &str) -> World {
        let source = Plugin::from_records("SeventySix.esm", &[], &[]).unwrap();
        let config = RunConfig { source_game: source_game.into(), target_game: "fo4".into(), output_plugin: "Out.esm".into(), target_localized: false };
        World::new(config, Arc::new(source), false, FxHashMap::default(), Vec::new(), Vec::new()).unwrap()
    }

    fn cand(sig: &Sig, subs: &[(&Sig, &[u8], Kind)]) -> Cand {
        let rec = TRec {
            sig: *sig,
            key: FormKey { plugin: 0, local: 0x800 },
            flags: 0,
            version_control: 0,
            form_version: 208,
            version2: 0,
            subs: subs.iter().map(|(s, d, _)| Sub { sig: **s, data: d.to_vec() }).collect(),
            sites: Vec::new(),
            warnings: Vec::new(),
        };
        Cand::new(rec.key, rec, subs.iter().map(|s| s.2).collect())
    }

    #[test]
    fn oblivion_routes_gameplay_through_adapters_and_legacy_scripting() {
        let w = world("oblivion");
        let map = PairMap::for_pair("oblivion", "fo4").unwrap();
        assert!(matches!(map.apply(&w, &mut cand(b"PGRD", &[])).verdict, Verdict::Drop(_)));
        for sig in [b"SCPT", b"QUST", b"DIAL", b"INFO"] {
            assert_eq!(map.apply(&w, &mut cand(sig, &[])).verdict, Verdict::Defer(Deferred::FnvLegacyScripting));
        }
        for sig in [b"WRLD", b"CELL", b"LAND", b"REFR", b"STAT", b"TREE", b"DOOR", b"ACTI", b"CONT", b"LIGH", b"MISC", b"KEYM", b"BOOK", b"FLOR", b"SOUN", b"WEAP", b"NPC_", b"ACHR", b"CREA", b"ACRE", b"LTEX", b"GRAS", b"EFSH", b"GLOB"] {
            assert_eq!(map.apply(&w, &mut cand(sig, &[])).verdict, Verdict::Keep);
        }
        // A creature-admitted IDLE (lowered to FO4 shape at admit) passes; any other is skipped.
        assert!(matches!(map.apply(&w, &mut cand(b"IDLE", &[])).verdict, Verdict::Drop(d) if d.kind == "skip_records"));
        let mut admitted = cand(b"IDLE", &[(b"EDID", b"SE03Grummites\0", Kind::Str), (b"DNAM", b"\0", Kind::Str), (b"ENAM", b"\0", Kind::Str), (b"ANAM", &[0; 8], Kind::Bytes), (b"DATA", &[0, 0, 1, 0, 0, 0], Kind::Bytes)]);
        admitted.ignore_skip = true;
        assert_eq!(map.apply(&w, &mut admitted).verdict, Verdict::Keep);
        assert_eq!(admitted.rec.subs.len(), 5);
    }

    /// FO4 loads words of power as they are; dropped, word walls teach nothing and every shout loses its words.
    #[test]
    fn skyrim_keeps_words_of_power() {
        let w = world("skyrimse");
        let map = PairMap::for_pair("skyrimse", "fo4").unwrap();
        let mut c = cand(b"WOOP", &[(b"EDID", b"WordFus\0", Kind::Str), (b"FULL", &[1, 0, 0, 0], Kind::Bytes), (b"TNAM", &[2, 0, 0, 0], Kind::Bytes)]);
        assert_eq!(map.apply(&w, &mut c).verdict, Verdict::Keep);
        assert_eq!(c.rec.subs.len(), 3);
    }

    #[test]
    fn fo76_map_renames_relays_and_drops() {
        let w = world("fo76");
        let map = PairMap::for_pair("fo76", "fo4").unwrap();

        // DNAM → INTV (first only), relaid: count u16, then the f32 priority rounded to u16.
        let mut c = cand(b"COBJ", &[(b"DNAM", &[0, 0, 0x1C, 0x42, 1, 0, 0, 0], Kind::Bytes), (b"DNAM", &[9; 8], Kind::Bytes)]);
        assert_eq!(map.apply(&w, &mut c).verdict, Verdict::Keep);
        assert_eq!(c.rec.subs[0].sig, *b"INTV");
        assert_eq!(c.rec.subs[0].data, [1, 0, 39, 0]);
        assert_eq!(c.rec.subs[1].sig, *b"DNAM");

        // VENP → VENV: radius narrows to u16, FO4-only bytes zero, the trailing FO76 byte goes.
        let venp = [8, 0, 20, 0, 0xB0, 4, 0, 0, 1, 0, 1, 7];
        let mut c = cand(b"FACT", &[(b"VENP", &venp, Kind::Bytes)]);
        map.apply(&w, &mut c);
        assert_eq!((c.rec.subs[0].sig, c.rec.subs[0].data.as_slice()), (*b"VENV", &[8, 0, 20, 0, 0xB0, 4, 0, 0, 1, 0, 1, 0][..]));

        // MISC CVPA rows become (component, count) with sites.
        let rows = [0x34, 0x12, 0, 0x01, 0x25, 0xC7, 0x11, 0, 0, 0, 0, 0, 0x3D, 0x0F, 0x71, 0];
        let mut c = cand(b"MISC", &[(b"MCQP", &rows, Kind::Bytes)]);
        map.apply(&w, &mut c);
        let at = c.rec.position(b"CVPA").unwrap();
        assert_eq!(c.rec.subs[at].data, [0x34, 0x12, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0]);
        assert_eq!(c.rec.sites.len(), 1);
        assert_eq!(c.kinds[at], Kind::Fitted);

        // skip_records unless an admit hook lets it through.
        let mut c = cand(b"GMST", &[]);
        assert!(matches!(map.apply(&w, &mut c).verdict, Verdict::Drop(d) if d.kind == "skip_records"));
        c.ignore_skip = true;
        assert_eq!(map.apply(&w, &mut c).verdict, Verdict::Keep);
    }

    #[test]
    fn fo76_people_keep_the_face_tints_their_fo4_race_knows() {
        let sub = |sig: &Sig, data: &[u8]| Sub { sig: *sig, data: data.to_vec() };
        let human = Rec { sig: *b"RACE", form_id: 0x01_3746, flags: 0, version_control: 0, form_version: 131, version2: 0, subs: vec![sub(b"TETI", &[12, 0, 0x84, 4])] };
        let masters = vec![Arc::new(Plugin::from_records("Fallout4.esm", &[], &[human]).unwrap())];
        let config = RunConfig { source_game: "fo76".into(), target_game: "fo4".into(), output_plugin: "Out.esm".into(), target_localized: false };
        let w = World::new(config, Arc::new(Plugin::from_records("SeventySix.esm", &[], &[]).unwrap()), false, FxHashMap::default(), Vec::new(), masters).unwrap();
        let map = PairMap::for_pair("fo76", "fo4").unwrap();
        let tints = |race: u32| {
            let layers: [(&Sig, &[u8], Kind); 5] = [
                (b"RNAM", &[0; 4], Kind::Bytes),
                (b"TETI", &[2, 0, 0x90, 7], Kind::Bytes),
                (b"TEND", &[50], Kind::Bytes),
                (b"TETI", &[1, 0, 0x84, 4], Kind::Bytes),
                (b"TEND", &[100, 231, 211, 203, 0, 0x87, 4], Kind::Bytes),
            ];
            let mut c = cand(b"NPC_", &layers);
            c.rec.set_form_ref(0, 0, FormKey { plugin: 0, local: race });
            map.apply(&w, &mut c);
            assert_eq!(c.kinds.len(), c.rec.subs.len());
            c.rec.subs[1..].iter().map(|s| s.data.clone()).collect::<Vec<_>>()
        };
        assert_eq!(tints(0x01_3746), [vec![1, 0, 0x84, 4], vec![100, 231, 211, 203, 0, 0x87, 4]]);
        assert!(tints(0x40_0000).is_empty());
    }

    #[test]
    fn fnv_caravan_decks_and_casinos_become_empty_form_lists() {
        let w = world("fnv");
        let map = PairMap::for_pair("fnv", "fo4").unwrap();
        let mut deck = cand(b"CDCK", &[(b"EDID", b"CaravanDeckNash\0", Kind::Str), (b"FULL", b"Deck\0", Kind::Str), (b"CARD", &[1, 2, 3, 0], Kind::Bytes), (b"DATA", &[1, 0, 0, 0], Kind::Bytes)]);
        assert_eq!(map.apply(&w, &mut deck).verdict, Verdict::Keep);
        assert_eq!(deck.rec.sig, *b"FLST");
        assert_eq!(deck.rec.subs.iter().map(|s| s.sig).collect::<Vec<_>>(), [*b"EDID", *b"FULL"]);
        let mut casino = cand(b"CSNO", &[(b"EDID", b"GomorrahCasinoData\0", Kind::Str), (b"DATA", &[0; 56], Kind::Bytes), (b"MODL", b"x.nif\0", Kind::Str), (b"ICON", b"a.dds\0", Kind::Str), (b"ICO2", b"b.dds\0", Kind::Str)]);
        assert_eq!(map.apply(&w, &mut casino).verdict, Verdict::Keep);
        assert_eq!(casino.rec.sig, *b"FLST");
        assert_eq!(casino.rec.subs.iter().map(|s| s.sig).collect::<Vec<_>>(), [*b"EDID"]);
    }

    #[test]
    fn fnv_refs_drop_gamebryo_only_subrecords() {
        let w = world("fnv");
        let map = PairMap::for_pair("fnv", "fo4").unwrap();
        let mut c = cand(b"REFR", &[(b"NAME", &[0; 4], Kind::Bytes), (b"XESP", &[0; 8], Kind::Bytes), (b"MNAM", &0.33f32.to_le_bytes(), Kind::Float), (b"XPOD", &[0; 8], Kind::FormIds), (b"XOWN", &[0; 4], Kind::FormId), (b"DATA", &[0; 24], Kind::Bytes)]);
        map.apply(&w, &mut c);
        assert_eq!(c.rec.subs.iter().map(|s| s.sig).collect::<Vec<_>>(), [*b"NAME", *b"XESP", *b"XPOD", *b"XOWN", *b"DATA"], "enable parents, portals and ownership have FO4 REFR homes");
    }

    #[test]
    fn fnv_regn_drops_imposter_region_data() {
        let w = world("fnv");
        let map = PairMap::for_pair("fnv", "fo4").unwrap();
        let rdat = |t: u32| [t.to_le_bytes(), [0, 50, 0, 0]].concat();
        let mut c = cand(b"REGN", &[(b"RPLI", &[0; 4], Kind::Uint(4)), (b"RDAT", &rdat(8), Kind::Bytes), (b"RDID", &[0; 4], Kind::FormIds), (b"RDAT", &rdat(3), Kind::Bytes)]);
        map.apply(&w, &mut c);
        assert_eq!(c.rec.subs.iter().map(|s| s.sig).collect::<Vec<_>>(), [*b"RPLI", *b"RDAT", *b"RLDM"]);
        assert_eq!(c.rec.subs[1].data[..4], 3u32.to_le_bytes());
        assert_eq!(c.kinds.len(), c.rec.subs.len());
    }

    #[test]
    fn fnv_tree_drops_speedtree_seeds() {
        let w = world("fnv");
        let map = PairMap::for_pair("fnv", "fo4").unwrap();
        let mut c = cand(b"TREE", &[(b"EDID", b"T\0", Kind::Str), (b"SNAM", &0x29E9Du32.to_le_bytes(), Kind::Bytes)]);
        map.apply(&w, &mut c);
        assert_eq!(c.rec.subs.iter().map(|s| s.sig).collect::<Vec<_>>(), [*b"EDID"], "seeds are not a FO4 harvest sound");
        for game in ["fnv", "fo3"] {
            let map = PairMap::for_pair(game, "fo4").unwrap();
            let mut c = cand(b"CELL", &[(b"EDID", b"C\0", Kind::Str), (b"XCCM", &[0; 4], Kind::FormId)]);
            assert_eq!(map.apply(&world(game), &mut c).verdict, Verdict::Keep);
            assert_eq!(c.rec.subs.iter().map(|s| s.sig).collect::<Vec<_>>(), [*b"EDID"], "{game}: a climate is not a FO4 sky region");
        }
    }

    #[test]
    fn converted_settings_never_override_fo4_exe_or_master_settings() {
        let master_setting = conv_core::plugin::Rec { sig: *b"GMST", flags: 0, form_id: 0x800, version_control: 0, form_version: 131, version2: 0, subs: vec![Sub { sig: *b"EDID", data: b"fMasterOnlySetting ".to_vec() }] };
        let fo4 = Arc::new(Plugin::from_records("Fallout4.esm", &[], &[master_setting]).unwrap());
        let converted_fnv_setting = conv_core::plugin::Rec { sig: *b"GMST", flags: 0, form_id: 0x800, version_control: 0, form_version: 131, version2: 0, subs: vec![Sub { sig: *b"EDID", data: b"fFnvConvertedSetting ".to_vec() }] };
        let fnv = Arc::new(Plugin::from_records("FNV.esm", &[], &[converted_fnv_setting]).unwrap());
        for source in ["fnv", "fo3", "skyrimse", "starfield"] {
            let source_plugin = Plugin::from_records("Src.esm", &[], &[]).unwrap();
            let config = RunConfig { source_game: source.into(), target_game: "fo4".into(), output_plugin: "Out.esm".into(), target_localized: false };
            let w = World::new(config, Arc::new(source_plugin), false, FxHashMap::default(), Vec::new(), vec![fo4.clone(), fnv.clone()]).unwrap();
            let mut map = PairMap::for_pair(source, "fo4").unwrap();
            map.converted_masters = vec!["FNV.esm".into()];
            for (editor_id, dropped) in [("fBlockSkillBase", true), ("FBLOCKSKILLBASE", true), ("fMasterOnlySetting", true), ("fFalloutOnlyHungerRate", false), ("fFnvConvertedSetting", false)] {
                let data = [editor_id.as_bytes(), b" "].concat();
                let verdict = map.apply(&w, &mut cand(b"GMST", &[(b"EDID", &data, Kind::Str), (b"DATA", &[0; 4], Kind::Float)])).verdict;
                assert_eq!(matches!(verdict, Verdict::Drop(ref d) if d.kind == "fo4_game_setting_not_overridden"), dropped, "{source} {editor_id}: {verdict:?}");
            }
        }
    }

    #[test]
    fn legacy_projection_completes_required_fields() {
        let w = world("skyrimse");
        let map = PairMap::for_pair("skyrimse", "fo4").unwrap();
        let mut c = cand(b"HAZD", &[(b"EDID", b"H\0", Kind::Str), (b"DATA", &[7; 40], Kind::Bytes)]);
        assert_eq!(map.apply(&w, &mut c).verdict, Verdict::Keep);
        assert_eq!((c.rec.subs[1].sig, c.rec.subs[1].data.len()), (*b"DNAM", 52));
        let mut c = cand(b"EQUP", &[(b"EDID", b"E\0", Kind::Str)]);
        map.apply(&w, &mut c);
        assert_eq!((c.rec.subs[1].sig, c.rec.subs[1].data.as_slice()), (*b"ANAM", &[0xFF; 4][..]));
        let mut c = cand(b"REGN", &[(b"RDAT", &[0; 8], Kind::Bytes), (b"RDAT", &[1; 8], Kind::Bytes), (b"RLDM", &[0; 4], Kind::Float)]);
        map.apply(&w, &mut c);
        assert_eq!(c.rec.subs.iter().map(|s| s.sig).collect::<Vec<_>>(), [*b"RDAT", *b"RLDM", *b"RDAT", *b"RLDM"]);
        // A sound row keeps its RDSA last: FO4 reads no RLDM before it.
        let mut c = cand(b"REGN", &[(b"RDAT", &[3, 0, 0, 0, 0, 50, 0, 0], Kind::Bytes), (b"RDAT", &[7, 0, 0, 0, 0, 50, 0, 0], Kind::Bytes), (b"RDSA", &[0; 12], Kind::Bytes)]);
        map.apply(&w, &mut c);
        assert_eq!(c.rec.subs.iter().map(|s| s.sig).collect::<Vec<_>>(), [*b"RDAT", *b"RLDM", *b"RDAT", *b"RDSA"]);
        let mut c = cand(b"XXXX", &[]);
        assert!(matches!(map.apply(&w, &mut c).verdict, Verdict::Drop(d) if d.kind == "unclassified_record_shape"));
    }

    #[test]
    fn fo4_target_hook_normalizes_biped_slots_and_arma_models() {
        let w = world("fo76");
        // Only slot 57 (coverall) → dropped, empty → 33 BODY.
        let mut c = cand(b"ARMO", &[(b"BOD2", &(1u32 << 27).to_le_bytes(), Kind::Uint(4))]);
        target::run(&w, &mut c);
        assert_eq!(c.rec.subs[0].data, (1u32 << 3).to_le_bytes());
        let mut c = cand(b"ARMA", &[(b"EDID", b"AA_HeadwearSettlerWorkChief\0", Kind::Str), (b"MO2F", &[1], Kind::Bytes), (b"XFLG", &[1], Kind::Bytes), (b"MOD2", b"m\0", Kind::Str)]);
        target::run(&w, &mut c);
        assert_eq!(c.rec.subs.iter().map(|s| s.sig).collect::<Vec<_>>(), [*b"EDID", *b"MOD2"]);
        // A female-only addon gets the female world model as its male one too.
        let mut c = cand(b"ARMA", &[(b"DNAM", &[0; 12], Kind::Bytes), (b"MOD3", b"f.nif\0", Kind::Str), (b"MO3T", &[4, 0, 0, 0], Kind::Bytes), (b"MO3F", &[1], Kind::Bytes)]);
        target::run(&w, &mut c);
        assert_eq!(c.rec.subs.iter().map(|s| s.sig).collect::<Vec<_>>(), [*b"DNAM", *b"MOD2", *b"MO2T", *b"MO2F", *b"MOD3", *b"MO3T", *b"MO3F"]);
        assert_eq!((c.rec.first(b"MOD2"), c.kinds.len()), (Some(&b"f.nif\0"[..]), 7));
        let mut c = cand(b"IDLE", &[(b"RELI", &[0; 4], Kind::FormId), (b"ENAM", b"e\0", Kind::Str)]);
        target::run(&w, &mut c);
        assert_eq!(c.kinds, [Kind::Str]);
    }

    #[test]
    fn layouts_rebuild_fo4_shapes() {
        use layouts::SourceFamily;
        let sigs = |c: &Cand| c.rec.subs.iter().map(|s| String::from_utf8_lossy(&s.sig).into_owned()).collect::<Vec<_>>();

        let mut c = cand(b"REFR", &[(b"XLOC", &[7; 20], Kind::Bytes), (b"XLOC", &[1; 5], Kind::Bytes)]);
        layouts::normalize_refr_xloc(&mut c);
        assert_eq!(c.rec.subs.len(), 1);
        assert_eq!(c.rec.subs[0].data, [[7u8; 12].as_slice(), &[0; 4]].concat());

        let mut c = cand(b"EFSH", &[(b"EDID", b"e\0", Kind::Str), (b"DATA", &[0; 12], Kind::Bytes), (b"NAM7", b"a\0", Kind::Str), (b"NAM7", b"b\0", Kind::Str)]);
        layouts::normalize_efsh(&mut c, SourceFamily::LegacyFallout);
        assert_eq!(sigs(&c), ["EDID", "ICON", "NAM7", "NAM8", "DATA", "DNAM"]);
        assert_eq!(c.rec.subs[2].data, b"a\0");
        assert_eq!(c.rec.subs[5].data.len(), 157);
        assert_eq!(c.rec.subs[5].data[8], 8, "AlwaysShow z-test default");

        let mut c = cand(b"PROJ", &[(b"DATA", &[0; 92], Kind::Bytes), (b"NAM2", &[0; 4], Kind::Bytes)]);
        layouts::normalize_skyrim_proj(&mut c);
        assert_eq!(sigs(&c), ["DATA", "DNAM"]);
        assert_eq!((c.rec.subs[0].data.len(), c.rec.subs[1].data.len(), c.rec.subs[1].data[2]), (0, 93, 1));

        let mut c = cand(b"TXST", &[(b"TX01", b"t\\rock_n.dds\0", Kind::Str), (b"TX02", b"env\0", Kind::Str)]);
        layouts::normalize_txst_smooth_spec(&mut c, SourceFamily::LegacyFallout);
        assert_eq!(sigs(&c), ["TX01", "TX07"]);
        assert_eq!(c.rec.subs[1].data, b"t\\rock_s.dds\0");

        let mut c = cand(b"TXST", &[(b"DNAM", &[2, 0], Kind::Uint(2))]);
        layouts::apply_fo4_landscape_txst_shape(&mut c);
        assert_eq!(sigs(&c), ["OBND", "DNAM"]);
        assert_eq!(c.rec.subs[1].data, [3, 0]);

        let mut nam0 = [0u8; 160];
        nam0[16..32].fill(7); // the legacy fog row
        // WastelandClear's sun row: sunrise, day, sunset, night.
        nam0[80..96].copy_from_slice(&[244, 62, 0, 0, 255, 188, 134, 0, 244, 91, 0, 0, 0, 0, 0, 0]);
        let fog: Vec<u8> = [1000.0f32, 250_000.0, 1000.0, 200_000.0, 0.4, 0.4].iter().flat_map(|v| v.to_le_bytes()).collect();
        let mut c = cand(b"WTHR", &[(b"EDID", b"RainWeather\0", Kind::Str), (b"NAM0", &nam0, Kind::Bytes), (b"FNAM", &fog, Kind::Bytes)]);
        layouts::normalize_legacy_wthr(&mut c);
        let len = |sig: &Sig| c.rec.position(sig).map(|at| c.rec.subs[at].data.len());
        assert_eq!((len(b"NAM0"), len(b"PNAM"), len(b"WGDR"), len(b"FNAM")), (Some(608), Some(1024), Some(32), Some(72)));
        let colours = &c.rec.subs[c.rec.position(b"NAM0").unwrap()].data;
        let row = |at: usize| colours[at * 32..at * 32 + 4].to_vec();
        assert_eq!((row(1), row(12), row(17), row(18)), (vec![7; 4], vec![7; 4], vec![7; 4], vec![7; 4]), "one legacy fog colour fills FO4's fog rows");
        let sun = colours[5 * 32..6 * 32].to_vec();
        assert_eq!(&sun[16..32], &[122, 31, 0, 0, 249, 125, 67, 0, 249, 139, 67, 0, 122, 45, 0, 0], "in-between periods blend their neighbours, as TESWeather::Load does");
        assert_eq!(colours[15 * 32..16 * 32], sun[..], "sun glare takes the sun colour");
        let floats = |sig: &Sig| c.rec.subs[c.rec.position(sig).unwrap()].data.chunks(4).map(|b| f32::from_le_bytes(b.try_into().unwrap())).collect::<Vec<_>>();
        let fnam = floats(b"FNAM");
        assert_eq!(fnam[..8], [1000.0, 250_000.0, 1000.0, 200_000.0, 0.4, 0.4, 0.85, 0.95]);
        assert_eq!(fnam[8..], [0.0, 10_000.0, 0.0, 10_000.0, 1.0, 1.0, 0.0, 10_000.0, 0.0, 10_000.0], "uniform height fog");
        assert_eq!(floats(b"NAM4"), [1.0; 32], "neutral fog colour scales");
        assert_eq!(c.rec.subs.iter().filter(|s| s.sig == *b"DALC").count(), 8);
        assert_eq!(c.rec.subs[c.rec.position(b"NAM1").unwrap()].data, [0xff; 4], "no cloud texture: every layer masked");

        // FO3's four-period weather uses the same FO4 layers as FNV's six-period one.
        for (periods, nam0_len) in [(4usize, 160usize), (6, 240)] {
            let pnam: Vec<u8> = (1..=4u8).flat_map(|layer| vec![layer; 4 * periods]).collect();
            let mut c = cand(b"WTHR", &[
                (b"DNAM", b"sky\\dome.dds\0", Kind::Bytes),
                (b"CNAM", b"sky\\horizon.dds\0", Kind::Bytes),
                (b"ANAM", b"sky\\alpha.dds\0", Kind::Bytes),
                (b"BNAM", b"sky\\lower.dds\0", Kind::Bytes),
                (b"LNAM", &4u32.to_le_bytes(), Kind::Bytes),
                (b"ONAM", &[22, 0, 0, 58], Kind::Bytes),
                (b"PNAM", &pnam, Kind::Bytes),
                (b"NAM0", &vec![0; nam0_len], Kind::Bytes),
            ]);
            layouts::normalize_legacy_wthr(&mut c);
            let sub = |sig: &Sig| c.rec.subs[c.rec.position(sig).unwrap()].data.clone();
            assert_eq!(sub(b"40TX"), b"sky\\dome.dds\0");
            assert_eq!(sub(b"50TX"), b"sky\\lower.dds\0");
            assert_eq!(c.kinds[c.rec.position(b"40TX").unwrap()], Kind::Str, "a carried layer is the target's zstring");
            assert!(c.rec.position(b"00TX").is_none());
            assert_eq!(sub(b"LNAM"), 16u32.to_le_bytes());
            let colours = sub(b"PNAM");
            assert_eq!((colours[4 * 32], colours[5 * 32], colours[32]), (1, 4, 2), "colour rows follow their layer");
            assert_eq!(sub(b"NAM1"), (!0b11_0110_u32).to_le_bytes());
            let speeds = sub(b"QNAM");
            assert_eq!((speeds[4], speeds[1], speeds[5], speeds[6]), (149, 127, 185, 127), "per-layer ONAM speed");
        }
    }
}

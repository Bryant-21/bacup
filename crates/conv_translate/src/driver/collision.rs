//! FO76 → FO4 EditorID collisions: pass P renames a translated record whose EditorID a target master already
//! uses (`<eid>fo76`, `<eid>fo76<n>`) and names the namesake it inherits flags and VMAD from; pass A merges
//! that donor.

use conv_core::error::ConversionError;
use std::sync::{Arc, OnceLock};

use conv_core::plugin::{Plugin, Sig, Sub};
use rustc_hash::FxHashMap;

use super::mapper::{EidIndex, Mapper, MapperOptions, MapperState};
use super::policy::{self, Pair};
use crate::default::{Decoded, Decoder, Kind};
use crate::default::hand::{self, Shape};
use crate::rec::TRec;
use crate::site::{FormKey, SiteKind};
use crate::world::{RunConfig, World};

pub fn editor_id(rec: &TRec) -> Option<String> {
    rec.first(b"EDID").map(crate::default::zstring)
}

pub fn set_editor_id(rec: &mut TRec, kinds: &mut Vec<Kind>, editor_id: &str) {
    let mut data = editor_id.as_bytes().to_vec();
    data.push(0);
    match rec.position(b"EDID") {
        Some(at) => rec.replace_data(at, data),
        None => {
            rec.insert_sub(0, Sub { sig: *b"EDID", data });
            kinds.insert(0, Kind::Str);
        }
    }
}

pub fn rename(pair: Pair, eids: &EidIndex, options: &MapperOptions, rec: &mut TRec, kinds: &mut Vec<Kind>) -> Option<(String, String)> {
    let original = editor_id(rec)?;
    if original.is_empty() || policy::is_engine_identity_editor_id(&rec.sig, &original) {
        return None;
    }
    let sig = rec.sig;
    let matches = eids.matches(&original)?;
    let same_signature = matches.iter().any(|(_, s)| *s == sig);
    let static_marker = policy::is_static_marker_editor_id(&sig, &original);
    let container_marker = &sig == b"CONT" && policy::is_placement_marker_editor_id(&sig, &original);
    let should = if options.blocked_sources.contains(&rec.key) {
        true
    } else if same_signature && (static_marker || container_marker) {
        false
    } else if same_signature && options.shared_dna_sigs.iter().any(|s| s.eq_ignore_ascii_case(&sig)) {
        !matches.iter().any(|(k, s)| *s == sig && k.local == rec.key.local & 0x00FF_FFFF)
    } else if pair.force_rename(&sig) || policy::is_fo76_decal_texture_set(&sig, &original) || &sig == b"CELL" || matches!(&sig, b"PACK" | b"FLST") {
        true
    } else {
        !same_signature
    };
    if !should {
        return None;
    }
    // shortcut: every pair but fo4:starfield keeps the historical `fo76` tag, so its shipped EditorIDs do not move.
    let tag = if pair.target == "starfield" { pair.source } else { "fo76" };
    Some((original.clone(), rename_to_free(eids, rec, kinds, &original, tag)))
}

fn rename_to_free(eids: &EidIndex, rec: &mut TRec, kinds: &mut Vec<Kind>, original: &str, tag: &str) -> String {
    let mut candidate = format!("{original}{tag}");
    let mut suffix = 1u32;
    while eids.matches(&candidate).is_some() {
        candidate = format!("{original}{tag}{suffix}");
        suffix += 1;
    }
    set_editor_id(rec, kinds, &candidate);
    candidate
}

/// Cross-game → FO4: a record the output owns never keeps a vanilla EditorID. The engine's EditorID
/// lookup takes the last plugin's, so Starfield's `DebugRange` cell took `coc DebugRange` from FO4's.
/// Renamed `<eid><source>` after the mapper chose an output id (records folded onto FO4's keep FO4's name).
/// A voice type keeps its name: it is the folder its voice files ship in (`Sound\Voice\<plugin>\<VTYP EDID>`).
pub fn rename_vanilla_namesake(pair: Pair, eids: &EidIndex, rec: &mut TRec, kinds: &mut Vec<Kind>) -> Option<(String, String)> {
    let original = editor_id(rec)?;
    if original.is_empty() || &rec.sig == b"VTYP" || policy::is_engine_identity_editor_id(&rec.sig, &original) || eids.matches(&original).is_none() {
        return None;
    }
    Some((original.clone(), rename_to_free(eids, rec, kinds, &original, pair.source)))
}

/// The namesake a renamed record inherits from: none for PERK/NPC_, preserved perk magic and shared-DNA
/// signatures (renamed only because the namesake is a different record).
pub fn donor(eids: &EidIndex, options: &MapperOptions, old_editor_id: &str, sig: &Sig) -> Option<FormKey> {
    if matches!(sig, b"PERK" | b"NPC_") || policy::preserves_magic_name(sig, old_editor_id) || options.shared_dna_sigs.iter().any(|s| s.eq_ignore_ascii_case(sig)) {
        return None;
    }
    eids.find(old_editor_id, sig)
}

/// Target-master records decoded with the target schema, for donors (one decoder world per master).
pub struct Donors {
    config: RunConfig,
    masters: Vec<Arc<Plugin>>,
    worlds: Vec<OnceLock<Result<(World, Decoder), ConversionError>>>,
}

impl Donors {
    pub fn new(world: &World) -> Self {
        let config = RunConfig {
            source_game: world.config.target_game.clone(),
            target_game: world.config.target_game.clone(),
            output_plugin: world.config.output_plugin.clone(),
            target_localized: world.config.target_localized,
        };
        let worlds = world.masters.iter().map(|_| OnceLock::new()).collect();
        Donors { config, masters: world.masters.clone(), worlds }
    }

    pub fn read(&self, world: &World, key: FormKey) -> Result<(Decoded, &World), ConversionError> {
        let name = world.names.name(key.plugin);
        let at = self.masters.iter().position(|m| m.name.eq_ignore_ascii_case(name)).ok_or_else(|| ConversionError::Missing(format!("collision donor master is not loaded: {name}")))?;
        let master = &self.masters[at];
        let slot = self.worlds[at].get_or_init(|| {
            let w = World::new(self.config.clone(), master.clone(), true, FxHashMap::default(), Vec::new(), Vec::new())?;
            let d = Decoder::new(&w);
            Ok((w, d))
        });
        let (dw, decoder) = slot.as_ref().map_err(Clone::clone)?;
        let raw = (master.own_index() << 24) | key.local;
        let rec = master.read(raw).ok_or_else(|| ConversionError::Missing(format!("collision donor read failed: record not found: {}", world.names.render(key))))?;
        Ok((decoder.decode(dw, &rec), dw))
    }
}

/// Pass A: the donor's header flags and VMAD (re-indexed from its master into the target's master
/// list), its struct flag fields, and a `PRPS` the record lacks.
pub fn merge(world: &World, donors: &Donors, state: &MapperState, rec: &mut TRec, kinds: &mut Vec<Kind>, key: FormKey) -> Result<(), ConversionError> {
    let (mut donor, dw) = donors.read(world, key)?;
    if donor.trec.sig != rec.sig {
        return Ok(());
    }
    // The donor's raw VMAD FormIDs are in its master's index space: a mapper with an empty table and a
    // target-master fallback re-indexes them.
    let donor_options = MapperOptions {
        output: state.options.output,
        source: world.names.get(&dw.source.name).expect("target masters are interned"),
        source_masters: dw.source.masters.iter().map(|m| world.names.get(m).expect("target masters are interned")).collect(),
        target_masters: state.options.target_masters.clone(),
        ..MapperOptions::default()
    };
    let mut donor_state = MapperState::new(donor_options, Arc::default());
    let mut empty = FxHashMap::default();
    let m = Mapper { state: &mut donor_state, map: &mut empty };
    for k in 0..donor.trec.subs.len() {
        if donor.trec.subs[k].sig == *b"VMAD" {
            let mut data = std::mem::take(&mut donor.trec.subs[k].data);
            m.rewrite_vmad(&mut data, &donor.trec.sig);
            donor.trec.subs[k].data = data;
        }
    }
    let d = &donor.trec;
    let carry = Carry { world, donor: dw, rec: d, kinds: &donor.kinds };
    rec.flags = d.flags;

    // VMAD: the record's goes; the donor's takes its place (or the donor's position).
    let previous = rec.position(b"VMAD");
    remove_all(rec, kinds, b"VMAD");
    if let Some(di) = d.position(b"VMAD") {
        match previous {
            Some(at) => carry.insert(rec, kinds, at.min(rec.subs.len()), di),
            None => carry.insert_at_donor_position(rec, kinds, di),
        }
    }

    // Struct flag fields, occurrence by occurrence.
    let mut seen: FxHashMap<Sig, usize> = FxHashMap::default();
    for k in 0..rec.subs.len() {
        let sig = rec.subs[k].sig;
        let n = seen.entry(sig).or_default();
        let nth = *n;
        *n += 1;
        let Some(di) = (0..d.subs.len()).filter(|&i| d.subs[i].sig == sig).nth(nth) else { continue };
        if let (Kind::Hand(a), Kind::Hand(b)) = (kinds[k], donor.kinds[di]) {
            merge_flag_fields(world, rec, k, a, &d.subs[di].data, b)?;
        }
    }

    if !rec.subs.iter().any(|s| s.sig == *b"PRPS")
        && let Some(di) = d.position(b"PRPS")
    {
        carry.insert_at_donor_position(rec, kinds, di);
    }
    Ok(())
}

fn merge_flag_fields(world: &World, rec: &mut TRec, k: usize, a: crate::slots::Hand, donor: &[u8], b: crate::slots::Hand) -> Result<(), ConversionError> {
    let mine = hand::shape(&world.target_defs, &rec.sig, &rec.subs[k].sig, a, &rec.subs[k].data);
    let theirs = hand::shape(&world.target_defs, &rec.sig, &rec.subs[k].sig, b, donor);
    let (Some(Shape::Struct(mine)), Some(Shape::Struct(theirs))) = (mine, theirs) else { return Ok(()) };
    for field in theirs.iter().filter(|f| is_flag_field(&f.name)) {
        let Some(at) = mine.iter().find(|m| m.name == field.name && m.width == field.width) else {
            return Err(ConversionError::InvalidData(format!("donor flag field {} has no slot in {}", field.name, String::from_utf8_lossy(&rec.subs[k].sig))));
        };
        let bytes = donor[field.off..field.off + field.width].to_vec();
        rec.subs[k].data[at.off..at.off + at.width].copy_from_slice(&bytes);
    }
    Ok(())
}

fn is_flag_field(name: &str) -> bool {
    let n: String = name.chars().filter(char::is_ascii_alphanumeric).flat_map(|c| c.to_lowercase()).collect();
    n.ends_with("flag") || n.ends_with("flags")
}

fn remove_all(rec: &mut TRec, kinds: &mut Vec<Kind>, sig: &Sig) {
    while let Some(at) = rec.position(sig) {
        rec.remove_sub(at);
        kinds.remove(at);
    }
}

struct Carry<'a> {
    world: &'a World,
    donor: &'a World,
    rec: &'a TRec,
    kinds: &'a [Kind],
}

impl Carry<'_> {
    fn insert(&self, rec: &mut TRec, kinds: &mut Vec<Kind>, at: usize, di: usize) {
        rec.insert_sub(at, self.rec.subs[di].clone());
        kinds.insert(at, self.kinds[di]);
        for site in self.rec.sites_in(di) {
            if let SiteKind::FormRef(key) = site.kind {
                let plugin = self.world.names.get(self.donor.names.name(key.plugin)).expect("donor FormKeys name target masters");
                rec.set_form_ref(at, site.off as usize, FormKey { plugin, local: key.local });
            }
        }
    }

    /// After the last record subrecord matching a donor neighbour before it, else before the first one
    /// matching a neighbour after it, else at the end.
    fn insert_at_donor_position(&self, rec: &mut TRec, kinds: &mut Vec<Kind>, di: usize) {
        let donor = self.rec;
        for before in donor.subs[..di].iter().rev() {
            if let Some(at) = rec.subs.iter().rposition(|s| s.sig == before.sig) {
                return self.insert(rec, kinds, at + 1, di);
            }
        }
        for after in &donor.subs[di + 1..] {
            if let Some(at) = rec.subs.iter().position(|s| s.sig == after.sig) {
                return self.insert(rec, kinds, at, di);
            }
        }
        self.insert(rec, kinds, rec.subs.len(), di);
    }
}

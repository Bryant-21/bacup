//! `generate_additive_races` (FO76 -> FO4 only). Overriding a base-game RACE crashes FO4, so every source
//! RACE with a vanilla twin (by EditorID) whose subgraph blocks are gated on a converted animation keyword
//! yields a new additive RACE `<Race>AdditivePluginPort`: the target master's race (or its
//! `FO4_ADDITIVE_PARENTS` parent) as template, its subgraph data replaced by `SADD` to that race plus the
//! FO76-unique blocks. A `HumanRace` additive also yields a PowerArmor additive with the derived PA blocks.
//! Converted weapons that got no third-person block of their own get FO4's generic grip keyword back.

use conv_core::error::ConversionError;
use conv_core::plugin::{Rec, Sub};
use conv_core::world::{FormKey, World};
use rustc_hash::{FxHashMap, FxHashSet};

use super::creature::{edid, zstring};
use super::lstrings::{id_for_text, id_for_unresolved, table_type};
use super::race_layout::RaceLayout;
use super::support::FormIdLayouts;
use super::{RACE, u16_at, u32_at};
use super::{BuildCtx, Outcome, Rules};
use conv_core::engine::RuleFactory;

pub const GENERATE_ADDITIVE_RACES: RuleFactory = RuleFactory { name: "generate_additive_races", build: |c| super::rule_set(build(c)) };

const FO4_ADDITIVE_PARENTS: &[(&str, u32)] = &[("HumanRace", 0x166729), ("PowerArmorRace", 0x01D31E)];
const FALLOUT4: &str = "Fallout4.esm";
const SYNTHETIC_ADDITIVE_RACE: &str = "__fo76_to_fo4_additive_race__";
const POWER_ARMOR_RACE: u32 = 0x01D31E;
const KEYWORD_OWNERS: [[u8; 4]; 6] = [*b"WEAP", *b"ARMO", *b"FURN", *b"TERM", *b"ALCH", *b"NPC_"];
const KYWD: [u8; 4] = *b"KYWD";
const FO4_GRIP_KEYWORDS: [(u32, &str); 4] = [
    (0x01_F948, "AnimsGripPistol"),
    (0x01_F947, "AnimsGripRifleAssault"),
    (0x04_64EF, "AnimsGripRifleStraight"),
    (0x0A_A937, "AnimsGripShoulderFired"),
];
const SUBGRAPH_SIGS: [[u8; 4]; 6] = [*b"SGNM", *b"SAPT", *b"SAKD", *b"STKD", *b"SRAF", *b"SADD"];
const SUBGRAPH_TAIL_SIGS: [[u8; 4]; 20] = [
    *b"SADD", *b"SAKD", *b"STKD", *b"SGNM", *b"SAPT", *b"SRAF", *b"PTOP", *b"NTOP", *b"MSID", *b"MSM0", *b"MSM1",
    *b"MLSI", *b"HNAM", *b"HLTX", *b"QSTI", *b"BSMP", *b"BSMB", *b"BSMS", *b"BMMP", *b"ICON",
];
const TINT_SIGS: [[u8; 4]; 8] = [*b"TTGP", *b"TETI", *b"TTEF", *b"TTET", *b"TTEB", *b"TTEC", *b"TTED", *b"TTGE"];

fn build(ctx: &BuildCtx<'_>) -> Result<Option<Box<dyn Rules>>, ConversionError> {
    if ctx.source_game != "fo76" || ctx.target_game != "fo4" {
        return Ok(None);
    }
    Ok(Some(Box::new(AdditiveRaces {
        formids: FormIdLayouts::for_record(ctx.target_game, b"RACE")?,
        layout: RaceLayout::for_game(ctx.target_game)?,
    })))
}

struct AdditiveRaces {
    formids: FormIdLayouts,
    layout: RaceLayout,
}

#[derive(Clone, Debug, PartialEq)]
struct Block {
    graph: String,
    paths: Vec<String>,
    subgraph_keywords: Vec<FormKey>,
    target_keywords: Vec<FormKey>,
    flags: Option<Vec<u8>>,
}

struct Run<'a> {
    rule: &'a AdditiveRaces,
    vanilla: FxHashMap<([u8; 4], String), FormKey>,
}

impl Rules for AdditiveRaces {
    fn run(&self, world: &mut World<'_>) -> Outcome {
        let mut out = Outcome::default();
        if world.strings().is_none() {
            out.report.warn(GENERATE_ADDITIVE_RACES.name, format!("{}: no target string tables", world.target.name));
            return out;
        }
        let mut run = Run { rule: self, vanilla: vanilla_index(world) };
        run.generate(world, &mut out);
        out
    }
}

fn vanilla_index(w: &World) -> FxHashMap<([u8; 4], String), FormKey> {
    let mut index = FxHashMap::default();
    for master in &w.masters {
        for sig in [RACE, KYWD] {
            for &raw in master.form_ids(&sig) {
                let Some(rec) = master.read(raw) else { continue };
                let Some(eid) = edid(&rec).filter(|e| !e.is_empty()) else { continue };
                let plugin = master.masters.get((raw >> 24) as usize).unwrap_or(&master.name);
                let Some(id) = w.plugin_id(plugin) else { continue };
                index.entry((sig, eid.to_ascii_lowercase())).or_insert(FormKey { plugin: id, local: raw & 0xFF_FFFF });
            }
        }
    }
    index
}

impl Run<'_> {
    fn lookup(&self, w: &World, fk: FormKey) -> Option<FormKey> {
        w.map_source(fk)
    }

    fn generate(&mut self, w: &mut World, out: &mut Outcome) {
        let name = GENERATE_ADDITIVE_RACES.name;
        let Some(source) = w.source.clone() else { return };
        let keywords = animation_keywords(w, self);
        if keywords.is_empty() {
            return;
        }
        let mut existing: FxHashSet<String> =
            w.target_form_ids(&RACE).into_iter().filter_map(|id| w.target_record(id)).filter_map(|r| edid(&r)).collect();
        let source_plugin = w.plugin_id(&source.name).expect("source interned");
        let source_plugins: FxHashSet<u32> =
            source.masters.iter().filter_map(|m| w.plugin_id(m)).chain([source_plugin]).collect();
        let mut human_additives = Vec::new();
        let mut third_person_keywords = FxHashSet::default();
        let mut added = 0;

        for &raw in source.form_ids(&RACE) {
            let Some(race) = source.read(raw) else { continue };
            let Some(eid) = edid(&race) else { continue };
            let Some(&vanilla) = self.vanilla.get(&(RACE, eid.to_ascii_lowercase())) else { continue };
            let owned: Vec<Block> = parse_blocks(&race, |raw| (raw != 0).then(|| w.source_key(raw)))
                .into_iter()
                .filter(|b| b.target_keywords.iter().any(|k| keywords.contains(k)))
                .collect();
            if owned.is_empty() {
                continue;
            }
            self.seed_vanilla_keywords(w, &owned);
            let base = additive_parent(w, &eid).unwrap_or(vanilla);
            let prefix = if eid == "HumanRaceSubGraphData" { "HumanRace" } else { eid.as_str() };
            let additive_eid = format!("{prefix}AdditivePluginPort");
            if existing.contains(&additive_eid) {
                continue;
            }
            let mut blocks: Vec<Block> = owned
                .into_iter()
                .map(|mut b| {
                    b.subgraph_keywords = self.remap(w, &b.subgraph_keywords, &source_plugins);
                    b.target_keywords = self.remap(w, &b.target_keywords, &source_plugins);
                    b
                })
                .collect();
            normalize_fo76_blocks(&mut blocks);
            blocks.retain(|b| b.target_keywords.iter().any(|k| w.is_target_plugin(*k)));
            if blocks.is_empty() {
                continue;
            }
            for block in blocks.iter().filter(|b| is_third_person_weapon(b)) {
                third_person_keywords.extend(block.target_keywords.iter().filter(|k| !is_fo4_grip(w, **k)).copied());
            }
            let (template, master) = self.master_template(w, base).unzip();
            let mut rec = build_additive(w, template, base, &blocks);
            set_editor_id(&mut rec, &additive_eid);
            let identity = conv_core::converter_ids::form(&source.name, raw & 0x00FF_FFFF).to_string();
            let Some(form_id) = allocate(w, out, &identity, &additive_eid) else { return };
            rec.form_id = form_id;
            self.add(w, &mut rec, master.as_deref());
            let id = rec.form_id;
            w.add(rec);
            added += 1;
            existing.insert(additive_eid.clone());
            if prefix == "HumanRace" {
                human_additives.push((additive_eid, id));
            }
        }

        let third_person: FxHashSet<u32> = third_person_keywords.iter().filter_map(|k| w.target_raw(*k)).collect();
        let mut changed = restore_generic_grips(w, &third_person);

        let pa_base = FormKey { plugin: w.plugin_id(FALLOUT4).expect("Fallout4.esm is a target master"), local: POWER_ARMOR_RACE };
        let Some((pa_template, pa_master)) = self.master_template(w, pa_base) else {
            out.report.warn(name, "generate_additive_races:missing_target_power_armor_race_template".into());
            self.finish(out, added, changed);
            return;
        };
        for (human_eid, human_id) in human_additives {
            let Some(human) = w.target_record(human_id) else { continue };
            let mut human_blocks = parse_blocks(&human, |raw| (raw != 0).then(|| w.target_key(raw)));
            for b in &mut human_blocks {
                b.paths.retain(|p| !is_namespaced_anim_path(p));
            }
            let mut pa_blocks = derive_pa_blocks(&human_blocks);
            if pa_blocks.is_empty() {
                continue;
            }
            insert_namespaced_paths(&mut pa_blocks);
            let pa_eid = human_eid.replacen("HumanRaceAdditive", "PowerArmorRaceAdditive", 1);
            if existing.contains(&pa_eid) {
                let found = w.target_form_ids(&RACE).into_iter().filter_map(|id| w.target_record(id)).find(|r| edid(r).as_deref() == Some(&pa_eid));
                if let Some(pa) = found {
                    let mut blocks = parse_blocks(&pa, |raw| (raw != 0).then(|| w.target_key(raw)));
                    let mut bows = human_blocks.clone();
                    insert_namespaced_paths(&mut bows);
                    if merge_missing_bow_blocks(&mut blocks, &bows) != 0 {
                        let mut rebuilt = build_additive(w, Some(pa), pa_base, &blocks);
                        self.rule.layout.normalize(&mut rebuilt);
                        w.commit(vec![rebuilt]);
                        changed += 1;
                    }
                }
                continue;
            }
            let mut rec = build_additive(w, Some(pa_template.clone()), pa_base, &pa_blocks);
            set_editor_id(&mut rec, &pa_eid);
            let Some(form_id) = allocate(w, out, "power_armor", &pa_eid) else { return };
            rec.form_id = form_id;
            self.add(w, &mut rec, Some(&pa_master));
            w.add(rec);
            added += 1;
            existing.insert(pa_eid);
        }
        self.finish(out, added, changed);
    }

    fn finish(&self, out: &mut Outcome, added: usize, changed: usize) {
        out.report.changed(GENERATE_ADDITIVE_RACES.name, changed + added);
    }

    fn remap(&self, w: &World, keys: &[FormKey], source_plugins: &FxHashSet<u32>) -> Vec<FormKey> {
        keys.iter()
            .filter_map(|k| match self.lookup(w, *k) {
                Some(mapped) => Some(mapped),
                None => (!source_plugins.contains(&k.plugin)).then_some(*k),
            })
            .collect()
    }

    fn seed_vanilla_keywords(&mut self, w: &mut World, blocks: &[Block]) {
        let mut seen = FxHashSet::default();
        for fk in blocks.iter().flat_map(|b| b.subgraph_keywords.iter().chain(&b.target_keywords)) {
            if !seen.insert(*fk) || self.lookup(w, *fk).is_some() {
                continue;
            }
            let Some(eid) = w.source_record(*fk).and_then(|r| edid(&r)) else { continue };
            if eid.is_empty() {
                continue;
            }
            if let Some(&vanilla) = self.vanilla.get(&(KYWD, eid.to_ascii_lowercase())) {
                w.add_mapping(*fk, vanilla);
            }
        }
    }

    fn master_template(&self, w: &World, fk: FormKey) -> Option<(Rec, String)> {
        let name = w.name(fk).to_string();
        for master in &w.masters {
            let index = match master.masters.iter().position(|m| m.eq_ignore_ascii_case(&name)) {
                Some(i) => i as u32,
                None if master.name.eq_ignore_ascii_case(&name) => master.own_index(),
                None => continue,
            };
            let Some(mut rec) = master.read((index << 24) | fk.local) else { continue };
            let numbering: Vec<Option<u32>> = master
                .masters
                .iter()
                .chain([&master.name])
                .map(|p| w.plugin_id(p).and_then(|id| w.target_raw(FormKey { plugin: id, local: 0 })).map(|r| r >> 24))
                .collect();
            let own = numbering[master.masters.len()];
            for sub in &mut rec.subs {
                self.rule.formids.renumber(sub, &numbering, own);
            }
            rec.version_control = 0;
            rec.version2 = 0;
            return Some((rec, master.name.clone()));
        }
        None
    }

    fn add(&mut self, w: &mut World, rec: &mut Rec, master: Option<&str>) {
        strip_tint_tables(rec);
        self.rule.layout.normalize(rec);
        let Some(master) = master else { return };
        let master = w.masters.iter().position(|m| m.name.eq_ignore_ascii_case(master)).expect("template master is a target master");
        for sub in rec.subs.iter_mut().filter(|s| matches!(&s.sig, b"FULL" | b"DESC" | b"TTGP" | b"MPPN" | b"FMRN")) {
            let Some(id) = u32_at(&sub.data, 0).filter(|_| sub.data.len() == 4) else { continue };
            let kind = table_type(&sub.sig);
            let text = if id == 0 { Some(String::new()) } else { w.master_strings(master).and_then(|t| t.resolve(id)).map(str::to_string) };
            let strings = w.strings_mut().expect("checked in run");
            let target = match text {
                Some(text) => id_for_text(strings, &text, kind),
                None => id_for_unresolved(strings, id, kind),
            };
            sub.data = target.to_le_bytes().to_vec();
        }
    }
}

fn allocate(w: &mut World, out: &mut Outcome, identity: &str, eid: &str) -> Option<u32> {
    let key = conv_core::converter_ids::ConverterKey::new("RACE.additive", identity);
    let synthetic = FormKey { plugin: w.intern(&format!("{SYNTHETIC_ADDITIVE_RACE}:{eid}")), local: 1 };
    match w.allocate_keyed(synthetic, &key) {
        Ok(target) => Some(w.target_raw(target).expect("allocated in the target")),
        Err(error) => {
            out.report.fail(GENERATE_ADDITIVE_RACES.name, error.to_string());
            None
        }
    }
}

fn additive_parent(w: &World, eid: &str) -> Option<FormKey> {
    let local = FO4_ADDITIVE_PARENTS.iter().find(|(e, _)| *e == eid)?.1;
    Some(FormKey { plugin: w.plugin_id(FALLOUT4)?, local })
}

fn animation_keywords(w: &World, run: &Run<'_>) -> FxHashSet<FormKey> {
    let source = w.source.as_ref().expect("source plugin");
    let mut candidates: Vec<FormKey> = Vec::new();
    for sig in KEYWORD_OWNERS {
        for &raw in source.form_ids(&sig) {
            if run.lookup(w, w.source_key(raw)).is_none() {
                continue;
            }
            let Some(rec) = source.read(raw) else { continue };
            for kwda in rec.subs.iter().filter(|s| s.sig == *b"KWDA" && s.data.len() % 4 == 0) {
                candidates.extend(kwda.data.chunks_exact(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).filter(|r| *r != 0).map(|r| w.source_key(r)));
            }
        }
    }
    for &raw in source.form_ids(b"OMOD") {
        let owner = w.source_key(raw);
        if run.lookup(w, owner).is_none() {
            continue;
        }
        let Some(rec) = source.read(raw) else { continue };
        for data in rec.subs.iter().filter(|s| s.sig == *b"DATA") {
            candidates.extend(omod_keyword_properties(&data.data).into_iter().map(|local| FormKey { plugin: owner.plugin, local }));
        }
    }
    let mut out = FxHashSet::default();
    for fk in candidates {
        if out.contains(&fk) {
            continue;
        }
        let Some(eid) = w.source_record(fk).and_then(|r| edid(&r)) else { continue };
        if eid.strip_prefix("Anims").or_else(|| eid.strip_prefix("Anim")).is_some_and(|rest| !rest.is_empty()) {
            out.insert(fk);
        }
    }
    out
}

/// `Keywords` (property 31) FormID values (types 4/6) of a raw OMOD DATA, own-plugin ids only: 20-byte
/// header (include count @0, property count @4), attach-parent slots (count @20), one 4-byte item row,
/// 7-byte include rows, 24-byte property rows (type @0, property @8, value 1 @12).
fn omod_keyword_properties(bytes: &[u8]) -> Vec<u32> {
    let mut out = Vec::new();
    let (Some(includes), Some(properties), Some(slots)) = (u32_at(bytes, 0), u32_at(bytes, 4), u32_at(bytes, 20)) else {
        return out;
    };
    let start = (slots as usize).checked_mul(4).and_then(|n| n.checked_add(28)).and_then(|p| p.checked_add((includes as usize).checked_mul(7)?));
    let Some(start) = start else { return out };
    let Some(end) = (properties as usize).checked_mul(24).and_then(|n| start.checked_add(n)).filter(|e| *e <= bytes.len()) else {
        return out;
    };
    for row in bytes[start..end].chunks_exact(24) {
        let raw = u32_at(row, 12).unwrap();
        if u16_at(row, 8) == Some(31) && matches!(row[0], 4 | 6) && raw != 0 && raw >> 24 == 0 {
            out.push(raw);
        }
    }
    out
}

/// Subgraph blocks in record order: SGNM opens a block; SAKD/STKD before a block's SRAF join it, later ones
/// wait for the next SGNM; an unreadable SGNM closes the current block.
fn parse_blocks(rec: &Rec, key: impl Fn(u32) -> Option<FormKey>) -> Vec<Block> {
    let mut blocks = Vec::new();
    let mut current: Option<Block> = None;
    let (mut pending_sub, mut pending_target) = (Vec::new(), Vec::new());
    let mut has_flags = false;
    for sub in &rec.subs {
        match &sub.sig {
            b"SGNM" => {
                blocks.extend(current.take());
                current = Some(Block {
                    graph: zstring(&sub.data),
                    paths: Vec::new(),
                    subgraph_keywords: std::mem::take(&mut pending_sub),
                    target_keywords: std::mem::take(&mut pending_target),
                    flags: None,
                });
                has_flags = false;
            }
            b"SAKD" | b"STKD" => {
                let Some(fk) = u32_at(&sub.data, 0).and_then(&key) else { continue };
                let target = sub.sig == *b"STKD";
                match current.as_mut().filter(|_| !has_flags) {
                    Some(b) if target => b.target_keywords.push(fk),
                    Some(b) => b.subgraph_keywords.push(fk),
                    None if target => pending_target.push(fk),
                    None => pending_sub.push(fk),
                }
            }
            b"SAPT" => {
                if let Some(b) = current.as_mut() {
                    b.paths.push(zstring(&sub.data));
                }
            }
            b"SRAF" => {
                if let Some(b) = current.as_mut() {
                    b.flags = Some(sub.data.clone());
                    has_flags = true;
                }
            }
            _ => {}
        }
    }
    blocks.extend(current);
    blocks
}

fn normalize_fo76_blocks(blocks: &mut Vec<Block>) {
    blocks.retain(|b| !b.graph.eq_ignore_ascii_case("Actors\\Character\\Behaviors\\FaceGen.hkx"));
    for b in blocks.iter_mut() {
        if b.graph.eq_ignore_ascii_case("Actors\\Character\\_1stPerson\\Behaviors\\Pipboy2000.hkx") {
            b.graph = "Actors\\Character\\_1stPerson\\Behaviors\\Pipboy.hkx".into();
        }
    }
    insert_namespaced_paths(blocks);
}

fn is_third_person_weapon(b: &Block) -> bool {
    b.flags.as_deref().is_some_and(|f| u16_at(f, 0) == Some(1) && u16_at(f, 2) == Some(0))
}

fn is_fo4_grip(w: &World, fk: FormKey) -> bool {
    FO4_GRIP_KEYWORDS.iter().any(|(id, _)| *id == fk.local & 0xFF_FFFF) && w.name(fk).eq_ignore_ascii_case(FALLOUT4)
}

fn encode_key(w: &World, fk: FormKey) -> u32 {
    let local = fk.local & 0xFF_FFFF;
    if local == 0 {
        return 0;
    }
    w.target_raw(fk).unwrap_or((w.target.own_index() << 24) | local)
}

fn zsub(sig: &[u8; 4], text: &str) -> Sub {
    let mut data = text.as_bytes().to_vec();
    data.push(0);
    Sub { sig: *sig, data }
}

fn build_additive(w: &World, template: Option<Rec>, base: FormKey, blocks: &[Block]) -> Rec {
    let mut out = template.unwrap_or(Rec { sig: RACE, form_id: 0, flags: 0, version_control: 0, form_version: 131, version2: 0, subs: Vec::new() });
    let insertion = out.subs.iter().position(|s| SUBGRAPH_TAIL_SIGS.contains(&s.sig)).unwrap_or(out.subs.len());
    out.subs.retain(|s| !SUBGRAPH_SIGS.contains(&s.sig));
    let tail = out.subs.split_off(insertion.min(out.subs.len()));
    out.subs.push(Sub { sig: *b"SADD", data: encode_key(w, base).to_le_bytes().to_vec() });
    for b in blocks {
        out.subs.extend(b.subgraph_keywords.iter().map(|k| Sub { sig: *b"SAKD", data: encode_key(w, *k).to_le_bytes().to_vec() }));
        out.subs.extend(b.target_keywords.iter().map(|k| Sub { sig: *b"STKD", data: encode_key(w, *k).to_le_bytes().to_vec() }));
        out.subs.push(zsub(b"SGNM", &b.graph));
        out.subs.extend(b.paths.iter().map(|p| zsub(b"SAPT", p)));
        if let Some(flags) = &b.flags {
            let mut data = flags.clone();
            data.resize(4, 0);
            out.subs.push(Sub { sig: *b"SRAF", data });
        }
    }
    out.subs.extend(tail);
    out
}

fn set_editor_id(rec: &mut Rec, eid: &str) {
    let sub = zsub(b"EDID", eid);
    match rec.subs.iter_mut().find(|s| s.sig == *b"EDID") {
        Some(s) => *s = sub,
        None => rec.subs.insert(0, sub),
    }
}

fn strip_tint_tables(rec: &mut Rec) {
    let mut in_tint = false;
    rec.subs.retain(|s| {
        if s.sig == *b"TINL" {
            return false;
        }
        if TINT_SIGS.contains(&s.sig) {
            in_tint = true;
            return false;
        }
        if in_tint && matches!(&s.sig, b"CTDA" | b"CTDT" | b"CIS1" | b"CIS2") {
            return false;
        }
        in_tint = false;
        true
    });
}

/// FO76 inherits FO4's `AnimsGrip*` keywords at the same ids; the mapper keeps them source-owned under a
/// `fo76`-suffixed EditorID so FO4's generic block fan cannot outrank a converted weapon's own block. A
/// weapon carrying such a twin and no keyword of an emitted third-person block gets the FO4 grip back
/// (appended to its first KWDA; KSIZ resynced).
fn restore_generic_grips(w: &mut World, third_person: &FxHashSet<u32>) -> usize {
    let mut twins: FxHashMap<u32, u32> = FxHashMap::default();
    for id in w.target_form_ids(&KYWD) {
        let Some(eid) = w.target_record(id).and_then(|r| edid(&r)) else { continue };
        if let Some((object_id, _)) = FO4_GRIP_KEYWORDS.iter().find(|(_, base)| is_collision_renamed_twin(&eid, base)) {
            twins.insert(id, *object_id);
        }
    }
    if twins.is_empty() {
        return 0;
    }
    let fallout4 = w.target_raw(FormKey { plugin: w.plugin_id(FALLOUT4).expect("Fallout4.esm"), local: 0 }).expect("master") >> 24;
    let mut changed = Vec::new();
    for id in w.target_form_ids(b"WEAP") {
        let Some(mut rec) = w.target_record(id) else { continue };
        let keywords: Vec<u32> = rec
            .subs
            .iter()
            .filter(|s| s.sig == *b"KWDA" && s.data.len() % 4 == 0)
            .flat_map(|s| s.data.chunks_exact(4))
            .filter_map(|c| super::creature::reference(w, u32::from_le_bytes([c[0], c[1], c[2], c[3]])))
            .collect();
        if keywords.iter().any(|k| third_person.contains(k) && !twins.contains_key(k)) {
            continue;
        }
        let is_grip = |k: &u32, object_id: u32| k >> 24 == fallout4 && k & 0xFF_FFFF == object_id;
        let mut restore: Vec<u32> = keywords
            .iter()
            .filter_map(|k| twins.get(k).copied())
            .filter(|id| !keywords.iter().any(|k| is_grip(k, *id)))
            .collect();
        restore.sort_unstable();
        restore.dedup();
        if restore.is_empty() || !rec.has(b"KWDA") {
            continue;
        }
        let first = rec.subs.iter().position(|s| s.sig == *b"KWDA").unwrap();
        for object_id in &restore {
            rec.subs[first].data.extend(((fallout4 << 24) | object_id).to_le_bytes());
        }
        let kept: usize = rec.subs.iter().filter(|s| s.sig == *b"KWDA").map(|s| s.data.len() / 4).sum();
        if let Some(ksiz) = rec.subs.iter_mut().find(|s| s.sig == *b"KSIZ") {
            ksiz.data = (kept as u32).to_le_bytes().to_vec();
        }
        changed.push(rec);
    }
    let n = changed.len();
    w.commit(changed);
    n
}

fn is_collision_renamed_twin(editor_id: &str, base: &str) -> bool {
    let Some(rest) = editor_id.get(..base.len()).filter(|p| p.eq_ignore_ascii_case(base)).and_then(|_| editor_id.get(base.len()..)) else {
        return false;
    };
    rest.get(..4).is_some_and(|s| s.eq_ignore_ascii_case("fo76")) && rest[4..].chars().all(|c| c.is_ascii_digit())
}

const ANIM_NAMESPACE: &str = "FO76";
const ELIGIBLE_TREES: &[(&str, usize, usize)] = &[
    ("actors/character/animations/weapon/", 3, 4),
    ("actors/character/_1stperson/animations/", 4, 4),
    ("actors/powerarmor/animations/weapons/", 3, 4),
    ("actors/powerarmor/_1stperson/animations/", 4, 4),
];
const SHARED_ANIM_DIRS: &[&str] = &["common", "paired", "furniture", "pipboy", "loose"];

fn namespaced_anim_path(path: &str) -> Option<String> {
    let forward = path.replace('\\', "/");
    let lower = forward.to_ascii_lowercase();
    let at = ELIGIBLE_TREES.iter().find_map(|(prefix, at, _)| lower.starts_with(prefix).then_some(*at))?;
    let mut segments: Vec<&str> = forward.split('/').collect();
    if segments.len() <= at || segments[at].eq_ignore_ascii_case(ANIM_NAMESPACE) {
        return None;
    }
    let head = segments[at];
    if SHARED_ANIM_DIRS.iter().any(|s| head.eq_ignore_ascii_case(s))
        || (at + 1 == segments.len() && head.to_ascii_lowercase().ends_with(".hkx"))
    {
        return None;
    }
    segments.insert(at, ANIM_NAMESPACE);
    Some(segments.join(if path.contains('\\') { "\\" } else { "/" }))
}

fn animation_set_key(path: &str) -> Option<String> {
    namespaced_anim_path(path)?;
    let lower = path.replace('\\', "/").to_ascii_lowercase();
    let root = ELIGIBLE_TREES.iter().find_map(|(prefix, _, root)| lower.starts_with(prefix).then_some(*root))?;
    let segments: Vec<&str> = lower.split('/').collect();
    Some(segments.get(..=root)?.join("/"))
}

fn is_namespaced_anim_path(path: &str) -> bool {
    let forward = path.replace('\\', "/");
    let mut segments: Vec<&str> = forward.split('/').collect();
    let Some(index) = segments.iter().position(|s| s.eq_ignore_ascii_case(ANIM_NAMESPACE)) else { return false };
    segments.remove(index);
    let without = segments.join("/").to_ascii_lowercase();
    ELIGIBLE_TREES.iter().any(|(prefix, at, _)| *at == index && without.starts_with(prefix))
}

/// Each block's owning animation set (its first namespaceable path's set) gets its namespaced twins inserted
/// ahead of the originals; fallback sets stay unnamespaced.
fn insert_namespaced_paths(blocks: &mut [Block]) {
    for b in blocks {
        let Some(owning) = b.paths.iter().find_map(|p| animation_set_key(p)) else { continue };
        let mut paths = Vec::with_capacity(b.paths.len());
        for p in &b.paths {
            if let Some(ns) = namespaced_anim_path(p).filter(|_| animation_set_key(p).as_deref() == Some(&owning))
                && !paths.contains(&ns)
                && !b.paths.contains(&ns)
            {
                paths.push(ns);
            }
            paths.push(p.clone());
        }
        b.paths = paths;
    }
}

fn is_furniture_role(b: &Block) -> bool {
    b.flags.as_deref().and_then(|f| u16_at(f, 0)) == Some(2)
}

fn is_bow_block(b: &Block) -> bool {
    !is_furniture_role(b)
        && b.paths.iter().any(|p| {
            let p = p.replace('\\', "/").to_ascii_lowercase();
            p.starts_with("actors/character/animations/weapon/compoundbow") || p.starts_with("actors/character/_1stperson/animations/compoundbow")
        })
}

fn merge_missing_bow_blocks(existing: &mut Vec<Block>, human: &[Block]) -> usize {
    let before = existing.len();
    for b in human.iter().filter(|b| is_bow_block(b)) {
        if !existing.iter().any(|o| o.target_keywords == b.target_keywords && o.subgraph_keywords == b.subgraph_keywords && o.flags == b.flags) {
            existing.push(b.clone());
        }
    }
    existing.len() - before
}

fn strip_segments<'a>(mut s: &'a str, segments: &[&str]) -> Option<&'a str> {
    for seg in segments {
        if s.len() <= seg.len() || !s[..seg.len()].eq_ignore_ascii_case(seg) || !matches!(s.as_bytes()[seg.len()], b'/' | b'\\') {
            return None;
        }
        s = &s[seg.len() + 1..];
    }
    Some(s)
}

fn character_weapon_rest(s: &str) -> Option<&str> {
    strip_segments(s, &["Actors", "Character", "animations", "weapon"])
}

fn under(rest: &str, prefix: &str) -> bool {
    let n = rest.replace('/', "\\");
    n.eq_ignore_ascii_case(prefix) || (n.len() > prefix.len() && n[..prefix.len()].eq_ignore_ascii_case(prefix) && n.as_bytes()[prefix.len()] == b'\\')
}

fn path_eq(path: &str, target: &str) -> bool {
    path.replace('/', "\\").eq_ignore_ascii_case(target)
}

fn push_path(paths: &mut Vec<String>, path: &str) {
    if !paths.iter().any(|p| path_eq(p, path)) {
        paths.push(path.to_string());
    }
}

fn derive_pa_blocks(human: &[Block]) -> Vec<Block> {
    let mut out = Vec::new();
    for b in human {
        if is_furniture_role(b) {
            continue;
        }
        if is_bow_block(b) {
            out.push(b.clone());
            continue;
        }
        let heavy = b.paths.iter().any(|p| character_weapon_rest(p).is_some_and(|r| under(r, "M2") || under(r, "GripHeavy")));
        let (mut paths, mut first_person) = (Vec::new(), Vec::new());
        let mut specific = false;
        for p in &b.paths {
            if let Some(rest) = character_weapon_rest(p) {
                let pa = if heavy && under(rest, "M2") {
                    "Actors\\PowerArmor\\Animations\\Weapons\\M2".to_string()
                } else if heavy && under(rest, "GripHeavy") {
                    "Actors\\PowerArmor\\Animations\\Grips\\Minigun".to_string()
                } else if heavy {
                    format!("Actors\\PowerArmor\\Animations\\Weapons\\{rest}")
                } else {
                    format!("Actors\\powerarmor\\animations\\Weapons\\{rest}")
                };
                push_path(&mut paths, &pa);
                specific = true;
            } else if let Some(rest) = strip_segments(p, &["Actors", "Character", "_1stPerson", "animations"]) {
                if !under(rest, "Common") && !under(rest, "Paired") {
                    push_path(&mut first_person, &format!("Actors\\powerarmor\\_1stperson\\animations\\{rest}"));
                    specific = true;
                }
                paths.push(p.clone());
            } else if heavy && path_eq(p, "Actors\\Character\\Animations\\Paired") {
                push_path(&mut paths, "Actors\\PowerArmor\\Animations\\Paired");
            } else {
                paths.push(p.clone());
            }
        }
        if !specific {
            continue;
        }
        if !first_person.is_empty() {
            first_person.extend(paths);
            paths = first_person;
        }
        let mut nb = b.clone();
        nb.graph = pa_graph(&b.graph, heavy);
        nb.paths = paths;
        if heavy {
            push_path(&mut nb.paths, "Actors\\PowerArmor\\Animations\\Paired");
        }
        out.push(nb);
    }
    out
}

fn pa_graph(graph: &str, heavy: bool) -> String {
    let eq = |s: &str| graph.eq_ignore_ascii_case(s);
    if heavy && (eq("Actors\\Character\\Behaviors\\WeaponBehavior.hkx") || eq("Actors\\Character\\Behaviors\\BigGunWrappingBehavior.hkx")) {
        return "Actors\\Character\\Behaviors\\PowerArmorHeavyWeaponWrappingBehavior.hkx".into();
    }
    if eq("Actors\\Character\\Behaviors\\NoHandIKRelaxedWeaponWrappingBehavior.hkx") {
        return "Actors\\Character\\Behaviors\\NoHandIKWeaponWrappingBehavior.hkx".into();
    }
    if eq("Actors\\Character\\_1stPerson\\Behaviors\\Pistol_GunWrappingBehavior.hkx") {
        return "Actors\\Character\\_1stPerson\\Behaviors\\GunBehavior.hkx".into();
    }
    graph.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block(paths: &[&str], flags: Option<[u8; 4]>) -> Block {
        Block {
            graph: "Actors\\Character\\Behaviors\\WeaponBehavior.hkx".into(),
            paths: paths.iter().map(|p| p.to_string()).collect(),
            subgraph_keywords: Vec::new(),
            target_keywords: Vec::new(),
            flags: flags.map(|f| f.to_vec()),
        }
    }

    #[test]
    fn namespaces_only_the_owning_weapon_set() {
        let mut blocks = vec![block(
            &["Actors\\Character\\Animations\\Weapon\\AlienRifle", "Actors\\Character\\Animations\\Weapon\\GripRifleStraight", "Actors\\Character\\Animations\\Paired"],
            None,
        )];
        insert_namespaced_paths(&mut blocks);
        assert_eq!(
            blocks[0].paths,
            [
                "Actors\\Character\\Animations\\FO76\\Weapon\\AlienRifle",
                "Actors\\Character\\Animations\\Weapon\\AlienRifle",
                "Actors\\Character\\Animations\\Weapon\\GripRifleStraight",
                "Actors\\Character\\Animations\\Paired",
            ]
        );
        assert!(is_namespaced_anim_path(&blocks[0].paths[0]) && !is_namespaced_anim_path(&blocks[0].paths[1]));
    }

    #[test]
    fn derives_power_armor_heavy_and_first_person_paths() {
        let heavy = block(&["Actors\\Character\\Animations\\Weapon\\GripHeavy", "Actors\\Character\\Animations\\Paired"], Some([1, 0, 0, 0]));
        let first = block(&["Actors\\Character\\_1stPerson\\Animations\\Pistol"], Some([1, 0, 1, 0]));
        let furniture = block(&["Actors\\Character\\Animations\\Weapon\\X"], Some([2, 0, 0, 0]));
        let pa = derive_pa_blocks(&[heavy, first, furniture]);
        assert_eq!(pa.len(), 2);
        assert_eq!(pa[0].graph, "Actors\\Character\\Behaviors\\PowerArmorHeavyWeaponWrappingBehavior.hkx");
        assert_eq!(pa[0].paths, ["Actors\\PowerArmor\\Animations\\Grips\\Minigun", "Actors\\PowerArmor\\Animations\\Paired"]);
        assert_eq!(pa[1].paths, ["Actors\\powerarmor\\_1stperson\\animations\\Pistol", "Actors\\Character\\_1stPerson\\Animations\\Pistol"]);
    }

    #[test]
    fn omod_keyword_rows_and_grip_twins() {
        let mut data = vec![0u8; 28];
        data[4] = 2;
        let row = |kind: u8, property: u16, value: u32| {
            let mut r = vec![0u8; 24];
            r[0] = kind;
            r[8..10].copy_from_slice(&property.to_le_bytes());
            r[12..16].copy_from_slice(&value.to_le_bytes());
            r
        };
        data.extend(row(4, 73, 0x123));
        data.extend(row(4, 31, 0x8445E2));
        assert_eq!(omod_keyword_properties(&data), [0x8445E2]);
        assert!(is_collision_renamed_twin("AnimsGripPistolFO762", "AnimsGripPistol"));
        assert!(!is_collision_renamed_twin("AnimsGripPistol", "AnimsGripPistol"));
    }
}

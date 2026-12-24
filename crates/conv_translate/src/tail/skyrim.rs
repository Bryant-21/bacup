//! Skyrim → FO4 quest projections onto the raw driver. The Skyrim runtime projectors build the records and
//! check their receipts; this writes them in order (PACK, QUST, each component's dialogue top level / quest
//! children / topic children, SCEN) and returns what it wrote, so the caller can freeze the localized-string
//! receipts. No Skyrim capture admits a projection (its tail is empty): only the unit test covers this.

use conv_core::error::ConversionError;
use conv_core::plugin::{Rec, Sig};

use super::Placement;
use crate::default::Kind;
use crate::driver::{Parts, SigStats};
use crate::emit::Emitter;
use crate::rec::TRec;
use crate::site::FormKey;
use crate::world::World;

/// A projected record; `label` names it in errors (the component, or the source PACK / target SCEN).
pub struct Projected {
    pub label: String,
    pub rec: TRec,
    pub kinds: Vec<Kind>,
}

pub struct Dialogue {
    pub component: String,
    pub top_level: Vec<(TRec, Vec<Kind>)>,
    pub quest_children: Vec<(TRec, Vec<Kind>)>,
    /// INFOs and their topic (target key).
    pub topic_children: Vec<(TRec, Vec<Kind>, FormKey)>,
}

#[derive(Default)]
pub struct Projections {
    pub packs: Vec<Projected>,
    pub quests: Vec<Projected>,
    pub dialogue: Vec<Dialogue>,
    pub scenes: Vec<Projected>,
}

/// Writes `projections` into `out`. Returns the written records (with their label) and per-signature
/// `translated` counts.
pub fn emit(world: &World, parts: &Parts, placement: &mut Placement, out: &mut conv_core::world::World, emitter: &mut Emitter, projections: Projections) -> Result<(Vec<(String, Rec)>, Vec<(Sig, SigStats)>), ConversionError> {
    let mut written: Vec<(String, Rec)> = Vec::new();
    let mut encode = |rec: &TRec, kinds: &[Kind]| emitter.emit(&world.target_defs, &world.source_defs, &parts.tflags, &world.names, &rec.sig, rec, kinds);
    let top = |out: &mut conv_core::world::World, rec: Rec, what: String| -> Result<Rec, ConversionError> {
        if out.target_record(rec.form_id).is_some() {
            return Err(ConversionError::Conflict(format!("{what}: {:08X} already exists", rec.form_id)));
        }
        out.add(rec.clone());
        Ok(rec)
    };
    for p in projections.packs {
        let rec = top(out, encode(&p.rec, &p.kinds), format!("emit admitted Skyrim PACK {}", p.label))?;
        written.push((p.label, rec));
    }
    for p in projections.quests {
        let rec = top(out, encode(&p.rec, &p.kinds), format!("emit admitted Skyrim quest {}", p.label))?;
        written.push((p.label, rec));
    }
    for d in projections.dialogue {
        for (rec, kinds) in &d.top_level {
            let rec = top(out, encode(rec, kinds), format!("{} emit top-level dialogue record", d.component))?;
            written.push((d.component.clone(), rec));
        }
        for (rec, kinds) in &d.quest_children {
            let rec = encode(rec, kinds);
            if !placement.quest_child(out, rec.clone()) {
                return Err(ConversionError::Missing(format!("{} dialogue QUST parent is missing", d.component)));
            }
            written.push((d.component.clone(), rec));
        }
        for (rec, kinds, topic) in &d.topic_children {
            let rec = encode(rec, kinds);
            if !placement.topic_child(out, rec.clone(), topic.local) {
                return Err(ConversionError::Missing(format!("{} dialogue DIAL parent is missing", d.component)));
            }
            written.push((d.component.clone(), rec));
        }
    }
    for p in projections.scenes {
        let rec = encode(&p.rec, &p.kinds);
        if !placement.quest_child(out, rec.clone()) {
            return Err(ConversionError::Missing(format!("emit admitted Skyrim SCEN {}: target QUST parent is missing", p.label)));
        }
        written.push((p.label, rec));
    }
    let mut stats: Vec<(Sig, SigStats)> = Vec::new();
    for (_, rec) in &written {
        match stats.iter_mut().find(|(s, _)| *s == rec.sig) {
            Some((_, s)) => s.translated += 1,
            None => stats.push((rec.sig, SigStats { translated: 1, ..SigStats::default() })),
        }
    }
    Ok((written, stats))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use conv_core::plugin::{Plugin, Sub};
    use rustc_hash::FxHashMap;

    use super::*;
    use crate::world::RunConfig;

    fn trec(sig: &Sig, local: u32, subs: Vec<Sub>) -> (TRec, Vec<Kind>) {
        let kinds = vec![Kind::Bytes; subs.len()];
        (TRec { sig: *sig, key: FormKey { plugin: 0, local }, flags: 0, version_control: 0, form_version: 0, version2: 0, subs, sites: Vec::new(), warnings: Vec::new() }, kinds)
    }

    /// A quest, its topic under it, an INFO under the topic and a scene, in order; a scene whose quest is missing fails.
    #[test]
    fn places_projections_under_their_quest_and_topic() {
        let source = Arc::new(Plugin::from_records("Skyrim.esm", &[], &[]).unwrap());
        let fo4 = Arc::new(Plugin::from_records("Fallout4.esm", &[], &[]).unwrap());
        let config = RunConfig { source_game: "skyrimse".into(), target_game: "fo4".into(), output_plugin: "Skyrim.esm".into(), target_localized: false };
        let world = World::new(config, source.clone(), false, FxHashMap::default(), Vec::new(), vec![fo4.clone()]).unwrap();
        let parts = Parts::new(&world).unwrap();
        let target = Plugin::from_records("Skyrim.esm", &["Fallout4.esm"], &[]).unwrap();
        let mut out = conv_core::world::World::new(target, vec![fo4], Some(source));
        let mut emitter = Emitter::new("fo4", &["Fallout4.esm".to_string()], None);
        let quest_id = 0x01_000801u32.to_le_bytes();
        let (q, qk) = trec(b"QUST", 0x801, vec![Sub { sig: *b"EDID", data: b"Q\0".to_vec() }]);
        let (dial, dk) = trec(b"DIAL", 0x802, vec![Sub { sig: *b"QNAM", data: quest_id.to_vec() }]);
        let (info, ik) = trec(b"INFO", 0x803, vec![Sub { sig: *b"ENAM", data: vec![0; 4] }]);
        let (scen, sk) = trec(b"SCEN", 0x804, vec![Sub { sig: *b"PNAM", data: quest_id.to_vec() }]);
        let projections = Projections {
            quests: vec![Projected { label: "q".into(), rec: q, kinds: qk }],
            dialogue: vec![Dialogue { component: "q".into(), top_level: Vec::new(), quest_children: vec![(dial, dk)], topic_children: vec![(info, ik, FormKey { plugin: 0, local: 0x802 })] }],
            scenes: vec![Projected { label: "s".into(), rec: scen, kinds: sk }],
            ..Projections::default()
        };
        let mut placement = Placement::default();
        let (written, stats) = emit(&world, &parts, &mut placement, &mut out, &mut emitter, projections).unwrap();
        assert_eq!(written.iter().map(|(_, r)| r.sig).collect::<Vec<_>>(), [*b"QUST", *b"DIAL", *b"INFO", *b"SCEN"]);
        assert_eq!(stats.len(), 4);
        assert_eq!(out.group_path(0x01_000803).iter().map(|g| g.kind).collect::<Vec<_>>(), [0, 10, 7]);
        let (orphan, ok) = trec(b"SCEN", 0x805, vec![Sub { sig: *b"PNAM", data: 0x01_000900u32.to_le_bytes().to_vec() }]);
        let lost = Projections { scenes: vec![Projected { label: "x".into(), rec: orphan, kinds: ok }], ..Projections::default() };
        assert!(emit(&world, &parts, &mut placement, &mut out, &mut emitter, lost).unwrap_err().to_string().contains("QUST parent is missing"));
    }
}

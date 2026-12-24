use super::*;
use crate::rules_bridge::{log_rule_timings, memory_now};
use conv_translate::driver::Cand;

pub(super) fn emit(run: &mut ConversionRun, carry_previs: bool) -> Result<TranslateStats, RunError> {
    let mut stats = TranslateStats::default();
    if run.source != Game::Fo76 || run.target != Game::Fo4 {
        return Ok(stats);
    }
    run.world_state.interior_placed_refs.clear();
    run.world_state.recentre_offsets.clear();
    run.world_state.navmesh_offsets.clear();
    if run.mapper_state.is_none() {
        run.init_mapper_state()?;
    }
    let started = std::time::Instant::now();
    let mut memory = vec![("begin", memory_now())];
    let mut bridge = crate::subset_bridge::Bridge::open(run)?;
    let opened = started.elapsed();
    let source = bridge.world.source.clone();
    let is_interior = |id: &u32| {
        source.read(*id).and_then(|rec| rec.first(b"DATA").and_then(|d| d.first().copied()))
            .is_some_and(|flags| flags & 0x01 != 0)
    };
    let interior_ids: Vec<u32> = source.form_ids(b"CELL").iter().copied().filter(is_interior).collect();
    if interior_ids.is_empty() {
        return Ok(stats);
    }
    let interior_objs: FxHashSet<u32> = interior_ids.iter().map(|id| id & 0x00FF_FFFF).collect();
    let children_map = interior_cell_children(&source, &interior_objs);

    let options = conv_translate_stage::subset::SubsetOptions { ignore_skip: true, ..Default::default() };
    let crate::subset_bridge::Bridge { world, persisted, emitter, .. } = &mut bridge;
    let mut session = conv_translate_stage::subset::Session::open(world, persisted, options).map_err(|error| RunError::InvalidConfig(error.to_string()))?;

    let cell_edit = move |_: &conv_translate::world::World, c: &mut Cand| {
        if !carry_previs {
            for sig in [b"PCMB", b"VISI", b"RVIS", b"XPRI", b"XCRI"] {
                while let Some(at) = c.rec.position(sig) {
                    c.rec.remove_sub(at);
                    c.kinds.remove(at);
                }
            }
        }
        crate::fixups::mark_public_wastelanders_hubs::mark_public_social_hub(c.source.local, &mut c.rec);
        crate::fixups::allow_interior_fast_travel::allow_fast_travel_from_interior(&mut c.rec);
    };
    let mut translated_cells = Vec::with_capacity(interior_ids.len());
    let mut groups: FxHashMap<u32, CellGroup> = FxHashMap::default();
    for chunk in interior_ids.chunks(conv_translate::driver::CHUNK) {
        let records: Vec<_> = chunk.iter().map(|id| (*b"CELL", *id)).collect();
        for c in session.translate(&records, Some(&cell_edit)) {
            crate::subset_bridge::absorb(run, &session.world().names, &c);
            if !interior_translated(&c, &mut stats) {
                continue;
            }
            let obj = c.source.local & 0x00FF_FFFF;
            let file_id = session.mapper().state.options.target_raw(c.rec.key).unwrap_or(0);
            let header = (!conv_translate_stage::subset::kernel_dropped(&c)).then(|| {
                let label = conv_translate::driver::collision::editor_id(&c.rec).filter(|e| !e.is_empty()).unwrap_or_else(|| format!("{obj:06X}"));
                (label, session.prepare_emission(c))
            });
            let group = groups.entry(obj).or_insert(CellGroup { parent: file_id, emit: header.is_some(), remaining: 0 });
            group.parent = file_id;
            if let Some(kids) = children_map.get(&obj) {
                group.remaining += kids.persistent.len() + kids.temporary.len();
            }
            translated_cells.push((obj, header));
        }
    }
    let encode_started = std::time::Instant::now();
    let failure = |error: String| RunError::InvalidConfig(format!("interior_cells:handle error: {}: {error}", conv_world::interior_cells::FACTORY.name));
    let (name, bytes) = regen_taps::write::encode_handle_signature_view(run.target_handle_id, &["CELL"]).map_err(|e| failure(e.to_string()))?;
    memory.push(("encoded", memory_now()));
    let target = conv_core::plugin::Plugin::from_bytes(name, bytes).map_err(|e| failure(e.to_string()))?;
    memory.push(("indexed", memory_now()));
    let encoded = encode_started.elapsed();
    let mut placement = conv_core::world::World::new(target, Vec::new(), None);
    memory.push(("world", memory_now()));
    let mut report = conv_core::engine::Report::default();
    conv_world::interior_cells::remove_stubs(&mut placement, &interior_objs);

    let cell_order: Vec<_> = translated_cells.iter().map(|(obj, _)| *obj).collect();
    let mut child_ids = cell_order.iter().flat_map(|obj| {
        children_map.get(obj).into_iter().flat_map(move |kids| {
            kids.persistent.iter().map(move |id| (*obj, true, *id))
                .chain(kids.temporary.iter().map(move |id| (*obj, false, *id)))
        })
    });
    let mut cells = translated_cells.into_iter().peekable();
    let mut waiting: FxHashMap<u32, (Vec<DeferredChild>, Vec<DeferredChild>)> = FxHashMap::default();
    let mut refs = Vec::new();
    loop {
        // Pass P reads the mapper before pass A updates it. Its global chunk boundaries must stay fixed.
        let batch: Vec<_> = child_ids.by_ref().take(conv_translate::driver::CHUNK).collect();
        let records: Vec<_> = batch.iter().map(|(_, _, id)| (source.sig(*id).unwrap_or(*b"????"), *id)).collect();
        for (mut cand, &(obj, persistent, _)) in session.translate(&records, None).into_iter().zip(&batch) {
            let group = groups.get_mut(&obj).unwrap();
            group.remaining -= 1;
            if cand.rec.sig == *b"NAVM" {
                set_nvnm_parent_interior(&mut cand.rec, group.parent);
            }
            crate::subset_bridge::absorb(run, &session.world().names, &cand);
            if !interior_translated(&cand, &mut stats) {
                continue;
            }
            if matches!(&cand.source_sig, b"REFR" | b"ACHR" | b"PHZD" | b"PGRE" | b"PGRD") {
                refs.push((session.world().names.name(cand.rec.key.plugin).to_string(), cand.rec.key.local));
            }
            if group.emit {
                let sig = SigCode(cand.source_sig);
                let record = (!conv_translate_stage::subset::kernel_dropped(&cand)).then(|| session.prepare_emission(cand));
                let groups = waiting.entry(obj).or_default();
                if persistent { groups.0.push((sig, record)) } else { groups.1.push((sig, record)) }
            }
        }
        let bind = |mut rec: conv_translate::rec::TRec, emitter: &mut conv_translate::emit::Emitter| {
            let subs = std::mem::take(&mut rec.subs);
            let sites = std::mem::take(&mut rec.sites);
            emitter.bind(&session.world().names, &rec, subs, &sites)
        };
        // Cells sharing a local id give all their children to its first translated occurrence.
        while let Some(&(obj, _)) = cells.peek() {
            if groups[&obj].remaining != 0 {
                break;
            }
            let (_, header) = cells.next().unwrap();
            let cell_sig = SigCode(*b"CELL");
            let Some((label, record)) = header else {
                stats.records_dropped += 1;
                stats.signature_entry(cell_sig).dropped += 1;
                continue;
            };
            stats.records_translated += 1;
            stats.signature_entry(cell_sig).translated += 1;
            let mut cell = conv_core::world_state::InteriorCell {
                label, cell: bind(record, emitter), persistent: Vec::new(), temporary: Vec::new(),
            };
            let (persistent, temporary) = waiting.remove(&obj).unwrap_or_default();
            for (children, section) in [(persistent, &mut cell.persistent), (temporary, &mut cell.temporary)] {
                section.reserve(children.len());
                for (sig, record) in children {
                    stats.signature_entry(sig).translated += 1;
                    if let Some(record) = record {
                        stats.records_translated += 1;
                        section.push(bind(record, emitter));
                    } else {
                        stats.records_dropped += 1;
                    }
                }
            }
            conv_world::interior_cells::place_translated(cell, carry_previs, &mut placement, &mut report);
        }
        if batch.is_empty() {
            break;
        }
    }
    drop(session);
    bridge.close(run)?;
    drop((source, children_map, groups));

    let context = conv_core::engine::RunContext { source_game: run.source.as_str(), target_game: run.target.as_str(), ..Default::default() };
    let hand_changed = (conv_rules_fo76::placed_world::CLEAR_INTERIOR_HAND_CHANGED.build)(&context)
        .map_err(|e| failure(e.to_string()))?.expect("FO76 interior placement");
    report.rules.extend(hand_changed.run(&mut placement).rules);
    memory.push(("ran", memory_now()));
    let mut output = placement.into_output();
    let ran = started.elapsed();
    memory.push(("dropped", memory_now()));
    run.world_state.interior_cells = None;
    run.world_state.interior_placed_refs = refs;
    run.world_state.recentre_offsets = std::mem::take(&mut output.state.recentre_offsets);
    run.world_state.navmesh_offsets = std::mem::take(&mut output.state.navmesh_offsets);
    crate::rules_bridge::write_back(run.target_handle_id, &mut output).map_err(|e| failure(e.to_string()))?;
    memory.push(("written", memory_now()));
    let elapsed = started.elapsed();
    log_rule_timings(conv_world::interior_cells::FACTORY.name, opened, encoded, ran - opened - encoded, elapsed - ran, &memory);
    let total = rules_total(&report, elapsed.as_millis() as u64, &run.interner);
    run.warnings.extend(total.warnings);
    Ok(stats)
}

struct CellGroup {
    parent: u32,
    emit: bool,
    remaining: usize,
}

type DeferredChild = (SigCode, Option<conv_translate::rec::TRec>);

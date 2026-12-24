//! FO4 registers an actor for `ActorBase.GetUniqueActor()` only when its base NPC_ has the Unique ACBS flag
//! (`TESNPC::StoreUniqueActor` under `flags & 0x20`). FO3/FNV have no such flag, so the bases the lowering reaches through
//! `GetUniqueActor()` get it here; no other NPC_ does, since dialogue and perk conditions read `IsUnique`.

use super::*;

const ACBS_UNIQUE: u32 = 0x20;

fn unique_actor_sources<'a>(psc: &str, properties: impl IntoIterator<Item = (&'a str, &'a str, &'a str)>) -> Vec<&'a str> {
    let called: FxHashSet<String> = psc
        .match_indices(".GetUniqueActor()")
        .filter_map(|(at, _)| {
            let start = psc[..at].rfind(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).map_or(0, |i| i + 1);
            (start < at).then(|| psc[start..at].to_ascii_lowercase())
        })
        .collect();
    properties
        .into_iter()
        .filter(|(name, ty, _)| ty.eq_ignore_ascii_case("ActorBase") && called.contains(&name.to_ascii_lowercase()))
        .map(|(_, _, source)| source)
        .collect()
}

impl ConversionRun {
    pub(super) fn mark_unique_actor_bases(&mut self, ctx: &FnvLegacyScriptingContext) -> Result<(), FnvScriptingError> {
        if !matches!(self.source, Game::Fnv | Game::Fo3) {
            return Ok(());
        }
        let mut sources = BTreeSet::new();
        for script in &ctx.translated_scripts {
            let properties = script.properties.iter().map(|p| (p.papyrus_name.as_str(), p.papyrus_type.as_str(), p.source_form_key.as_str()));
            sources.extend(unique_actor_sources(&script.psc_text, properties));
        }
        for quest in &ctx.translated_quests {
            let properties = quest.fragment_properties.iter().map(|p| (p.name.as_str(), p.papyrus_type.as_str(), p.source_form_key.as_str()));
            sources.extend(unique_actor_sources(&quest.fragment_psc_text, properties));
        }
        let fragments = ctx.translated_infos.iter().filter_map(|info| Some((info.fragment_psc_text.as_deref()?, &info.fragment_properties)))
            .chain(ctx.translated_packages.iter().map(|package| (package.fragment_psc_text.as_str(), &package.fragment_properties)))
            .chain(ctx.translated_terminals.iter().map(|terminal| (terminal.fragment_psc_text.as_str(), &terminal.fragment_properties)));
        for (psc, properties) in fragments {
            sources.extend(unique_actor_sources(psc, properties.iter().map(|p| (p.name.as_str(), p.papyrus_type.as_str(), p.source_form_key.as_str()))));
        }

        let mut edits: HashMap<u32, Vec<(String, Vec<u8>)>> = HashMap::new();
        for source_text in sources {
            let Ok(source) = parse_legacy_form_key_text(source_text, &self.interner) else { continue };
            let Some(target_text) = self.oblivion_target_text(source) else { continue };
            let target = parse_legacy_form_key_text(&target_text, &self.interner).map_err(|error| FnvScriptingError::Setup(error.to_string()))?;
            let form_id = crate::target_write::encode_form_key_for_handle(self.target_handle_id, target, &self.interner)
                .map_err(|error| FnvScriptingError::Setup(error.to_string()))?;
            let subrecords = esp_authoring_core::plugin_runtime::plugin_handle_record_subrecords_no_py(self.target_handle_id, form_id)
                .map_err(|error| FnvScriptingError::Setup(format!("read {form_id:08X}: {error}")))?;
            let mut subrecords: Vec<(String, Vec<u8>)> = subrecords.into_iter().flatten().map(|(signature, data, _)| (signature, data)).collect();
            let Some((_, acbs)) = subrecords.iter_mut().find(|(signature, data)| signature == "ACBS" && data.len() >= 4) else {
                self.warnings.push(self.interner.intern(&format!("fnv_unique_actor_unmarked:{source_text}: the output {target_text} has no ACBS, GetUniqueActor() finds no actor")));
                continue;
            };
            let flags = u32::from_le_bytes([acbs[0], acbs[1], acbs[2], acbs[3]]) | ACBS_UNIQUE;
            acbs[..4].copy_from_slice(&flags.to_le_bytes());
            edits.insert(form_id, subrecords);
        }
        if edits.is_empty() {
            return Ok(());
        }
        let count = edits.len();
        crate::target_write::set_records_subrecords_native(self.target_handle_id, edits)
            .map_err(|error| FnvScriptingError::Setup(format!("set Unique on {count} GetUniqueActor bases: {error}")))?;
        self.warnings.push(self.interner.intern(&format!("fnv_unique_actor_bases:{count} NPC_ bases reached through GetUniqueActor() are Unique")));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_actor_bases_called_through_get_unique_actor_are_marked() {
        let psc = "ActorBase Property Bumble Auto Const\nActorBase Property Moira Auto Const\nActor Property BumbleREF Auto Const\n\
                   If ((Bumble.GetUniqueActor() as Actor).IsInCombat() == 1)\n    BumbleREF.Say(T)\nEndIf\nMoira.GetSex()";
        let properties = [
            ("Bumble", "ActorBase", "051E00:Fallout3.esm"),
            ("Moira", "ActorBase", "051E01:Fallout3.esm"),
            ("BumbleREF", "Actor", "051E02:Fallout3.esm"),
        ];
        assert_eq!(unique_actor_sources(psc, properties), ["051E00:Fallout3.esm"]);
    }
}

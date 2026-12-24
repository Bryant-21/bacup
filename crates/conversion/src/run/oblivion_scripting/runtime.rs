//! `B21_OB_Runtime`: one generated start-game quest for TES4 functions FO4 has no single call for, reached through
//! `B21_OB_Runtime.Get()` from `oblivion_functions.yaml`: one persistent `InputEnableLayer` for `Disable`/`EnablePlayerControls`;
//! one optional alias per package (`ALPC`) for `AddScriptPackage`, `Wait` and `StopWaiting`; and one Quest Object collection
//! alias holding every quest item the player receives (the TES4 Quest Item flag), which `SetQuestObject` flags or releases.
//!
//! shortcut: TES4 `Wait <package>` runs the package until `StopWaiting <package>`; both map onto the package's
//! alias, and an `AddScriptPackage` package stays applied until the actor is evaluated off it by another package.

use super::*;
use super::super::fnv_condition_state::{quest_vmad, vmad_object};
use conv_codecs::vmad::Value as VmadValue;
use conv_core::converter_ids::ConverterKey;

pub(crate) const RUNTIME_SCRIPT: &str = "B21_OB_Runtime";

/// `[ref.]AddScriptPackage|Wait|StopWaiting <name>` statements: the names they pass, for [`RUNTIME_SCRIPT`]'s aliases.
pub(super) fn runtime_package_names(source: &str) -> Vec<String> {
    let mut names = Vec::new();
    for line in source.lines() {
        let mut words = line.split(';').next().unwrap_or_default().split_whitespace();
        let (Some(call), Some(name), None) = (words.next(), words.next(), words.next()) else { continue };
        let call = call.rsplit('.').next().unwrap_or(call).to_ascii_lowercase();
        if matches!(call.as_str(), "addscriptpackage" | "wait" | "stopwaiting") {
            names.push(name.to_ascii_lowercase());
        }
    }
    names
}

/// The quest item collection alias follows the `packages` aliases. `QuestItemList` and `ReleasedItemList` are the FLSTs of
/// quest items and of released items; the global `Get()` has no instance to read them from, so it reaches the quest by number.
fn runtime_source(quest_local: u32, plugin: &str, packages: usize) -> String {
    let quest_item_alias = packages;
    format!(
        "Scriptname {RUNTIME_SCRIPT} extends Quest Hidden
{{Converted Oblivion scripts' player controls and script packages.}}

Package[] Property Packages Auto Const
FormList Property QuestItemList Auto Const
FormList Property ReleasedItemList Auto Const

InputEnableLayer Controls

{RUNTIME_SCRIPT} Function Get() Global
\tReturn Game.GetFormFromFile(0x{quest_local:06X}, \"{plugin}\") as {RUNTIME_SCRIPT}
EndFunction

Function DisablePlayerControls()
\tIf !Controls
\t\tControls = InputEnableLayer.Create()
\tEndIf
\tControls.DisablePlayerControls()
EndFunction

Function EnablePlayerControls()
\tIf Controls
\t\tControls.Delete()
\t\tControls = None
\tEndIf
EndFunction

ReferenceAlias Function PackageAlias(Package akPackage)
\tIf Packages
\t\tInt alias = Packages.Find(akPackage)
\t\tIf alias >= 0
\t\t\tReturn GetAlias(alias) as ReferenceAlias
\t\tEndIf
\tEndIf
\tReturn None
EndFunction

FormList Function QuestItems()
\tReturn QuestItemList
EndFunction

FormList Function ReleasedItems()
\tReturn ReleasedItemList
EndFunction

Event OnQuestInit()
\tAddInventoryEventFilter(QuestItems())
\tRegisterForRemoteEvent(Game.GetPlayer(), \"OnItemAdded\")
EndEvent

; TES4 SetQuestObject: the item is (again) a quest item, or no longer one, and the alias lets go of the ones held.
Function SetQuestObject(Form akItem, Bool abQuestObject)
\tIf abQuestObject
\t\tReleasedItems().RemoveAddedForm(akItem)
\t\tQuestItems().AddForm(akItem)
\t\tReturn
\tEndIf
\tReleasedItems().AddForm(akItem)
\tRefCollectionAlias held = GetAlias({quest_item_alias}) as RefCollectionAlias
\tInt i = held.GetCount() - 1
\tWhile i >= 0
\t\tObjectReference item = held.GetAt(i)
\t\tIf item.GetBaseObject() == akItem
\t\t\theld.RemoveRef(item)
\t\tEndIf
\t\ti -= 1
\tEndWhile
EndFunction

; shortcut: an item added by base form has no reference for the alias to hold, so it is re-created as a persistent one;
; a scripted quest item given that way sees a second OnContainerChanged into the player.
Event ObjectReference.OnItemAdded(ObjectReference akSender, Form akBaseItem, Int aiItemCount, ObjectReference akItemReference, ObjectReference akSourceContainer)
\tIf ReleasedItems().HasForm(akBaseItem)
\t\tReturn
\tEndIf
\tRefCollectionAlias held = GetAlias({quest_item_alias}) as RefCollectionAlias
\tIf akItemReference
\t\theld.AddRef(akItemReference)
\t\tReturn
\tEndIf
\takSender.RemoveItem(akBaseItem, aiItemCount, True)
\tInt i = 0
\tWhile i < aiItemCount
\t\tObjectReference item = akSender.PlaceAtMe(akBaseItem, 1, True, True, False)
\t\theld.AddRef(item)
\t\takSender.AddItem(item, 1, True)
\t\ti += 1
\tEndWhile
EndEvent

Function AddScriptPackage(Actor akActor, Package akPackage)
\tReferenceAlias packageAlias = PackageAlias(akPackage)
\tIf akActor && packageAlias
\t\tpackageAlias.ApplyToRef(akActor)
\t\takActor.EvaluatePackage(True)
\tEndIf
EndFunction

Function RemoveScriptPackage(Actor akActor, Package akPackage)
\tReferenceAlias packageAlias = PackageAlias(akPackage)
\tIf akActor && packageAlias
\t\tpackageAlias.RemoveFromRef(akActor)
\t\takActor.EvaluatePackage(True)
\tEndIf
EndFunction
"
    )
}

pub(crate) struct OblivionRuntime {
    pub script_source: String,
    pub packages: usize,
    pub quest_items: usize,
    /// Source quest items whose record did not convert, as `EditorID:FormID`.
    pub unconverted_quest_items: Vec<String>,
}

const ITEM_SIGNATURES: [&str; 13] = ["WEAP", "ARMO", "CLOT", "MISC", "KEYM", "BOOK", "LIGH", "INGR", "ALCH", "SLGM", "AMMO", "SGST", "APPA"];

impl ConversionRun {
    pub(crate) fn synthesize_oblivion_runtime(&mut self) -> Result<OblivionRuntime, FnvScriptingError> {
        use esp_authoring_core::plugin_runtime as runtime;
        let setup = |error: String| FnvScriptingError::Setup(format!("{RUNTIME_SCRIPT}: {error}"));
        let index = crate::source_read::collect_eid_index(self.source_handle_id, &self.schema_source, &self.interner).map_err(|error| setup(error.to_string()))?;
        let mut quest_items = Vec::new();
        let mut unconverted_quest_items = Vec::new();
        for (eid, key, sig) in &index {
            if !ITEM_SIGNATURES.contains(&sig.as_str()) { continue }
            let record = crate::source_read::read_record_relayout_by_form_key(self.source_handle_id, key, &self.schema_source, &self.interner, None).map_err(|error| setup(error.to_string()))?;
            if record.flags.bits() & 0x400 == 0 { continue }
            match self.oblivion_target_text(*key).as_deref().and_then(local_of) {
                Some(local) => quest_items.push(local & 0x00FF_FFFF),
                None => unconverted_quest_items.push(format!("{}:{:06X}", self.interner.resolve(*eid).unwrap_or_default(), key.local)),
            }
        }
        quest_items.sort_unstable();
        quest_items.dedup();
        let mut packages: Vec<u32> = index.into_iter()
            .filter(|(eid, _, sig)| sig.as_str() == "PACK" && self.interner.resolve(*eid).is_some_and(|eid| self.oblivion_runtime_packages.contains(&eid.to_ascii_lowercase())))
            .filter_map(|(_, key, _)| local_of(&self.oblivion_target_text(key)?))
            .map(|local| local & 0x00FF_FFFF)
            .collect();
        packages.sort_unstable();
        packages.dedup();
        let mut keyed = |kind: &str, identity: &str| self.allocate_keyed(&ConverterKey::new(kind, identity)).map_err(setup);
        let (quest, list, released) = (keyed("QUST.singleton", "ob_runtime")?, keyed("FLST.singleton", "B21_OB_QuestItems")?, keyed("FLST.singleton", "B21_OB_ReleasedQuestItems")?);
        let raw = encode_form_key_for_handle(self.target_handle_id, quest, &self.interner).map_err(|error| setup(error.to_string()))?;
        let plugin_bits = raw & 0xFF00_0000;
        let vmad = quest_vmad(RUNTIME_SCRIPT, vec![
            ("Packages".into(), VmadValue::ObjectArray(packages.iter().map(|local| vmad_object(plugin_bits | local)).collect())),
            ("QuestItemList".into(), VmadValue::Object(vmad_object(plugin_bits | list.local))),
            ("ReleasedItemList".into(), VmadValue::Object(vmad_object(plugin_bits | released.local))),
        ]);
        let mut dnam = 0x0011u16.to_le_bytes().to_vec();
        dnam.extend([0, 0]);
        dnam.extend(0f32.to_le_bytes());
        dnam.extend([0; 4]);
        let zstring = |text: &str| text.bytes().chain([0]).collect::<Vec<u8>>();
        let mut subs: Vec<(String, Vec<u8>, Option<String>)> = vec![
            ("EDID".into(), zstring(RUNTIME_SCRIPT), None),
            ("VMAD".into(), vmad, None),
            ("DNAM".into(), dnam, None),
            ("NEXT".into(), Vec::new(), None),
            ("ANAM".into(), (packages.len() as u32 + 1).to_le_bytes().to_vec(), None),
        ];
        for (alias, package) in packages.iter().enumerate() {
            subs.push(("ALST".into(), (alias as u32).to_le_bytes().to_vec(), None));
            subs.push(("ALID".into(), zstring(&format!("Package{alias}")), None));
            // Optional, Allow Reuse in Quest, Allow Reserved: never filled, only applied with `ApplyToRef`.
            subs.push(("FNAM".into(), 0x20Au32.to_le_bytes().to_vec(), None));
            subs.push(("ALPC".into(), (plugin_bits | package).to_le_bytes().to_vec(), None));
            subs.push(("ALED".into(), Vec::new(), None));
        }
        let quest_item_alias = (packages.len() as u32).to_le_bytes().to_vec();
        subs.push(("ALCS".into(), quest_item_alias.clone(), None));
        subs.push(("ALMI".into(), vec![0], None));
        subs.push(("ALST".into(), quest_item_alias, None));
        subs.push(("ALID".into(), zstring("QuestItems"), None));
        // Optional, Quest Object: filled only by the script's AddRef.
        subs.push(("FNAM".into(), 0x6u32.to_le_bytes().to_vec(), None));
        subs.push(("ALED".into(), Vec::new(), None));
        for (key, editor_id, entries) in [(list, "B21_OB_QuestItems", quest_items.as_slice()), (released, "B21_OB_ReleasedQuestItems", &[])] {
            let mut list_subs = vec![("EDID".to_string(), zstring(editor_id), None)];
            list_subs.extend(entries.iter().map(|local| ("LNAM".to_string(), (plugin_bits | local).to_le_bytes().to_vec(), None)));
            let list_raw = plugin_bits | key.local;
            runtime::plugin_handle_add_record_raw_native(self.target_handle_id, "FLST".into(), list_raw, 0, 0, Some(131), Some(0), list_subs).map_err(|error| setup(error.to_string()))?;
            match relocate_authoring_record_native(self.target_handle_id, list_raw, ExistingAuthoringRecordPlacement::TopLevel) {
                Ok(true) => {}
                result => return Err(setup(format!("place {list_raw:08X}: {result:?}"))),
            }
        }
        runtime::plugin_handle_add_record_raw_native(self.target_handle_id, "QUST".into(), raw, 0, 0, Some(131), Some(0), subs).map_err(|error| setup(error.to_string()))?;
        match relocate_authoring_record_native(self.target_handle_id, raw, ExistingAuthoringRecordPlacement::TopLevel) {
            Ok(true) => {}
            result => return Err(setup(format!("place {raw:08X}: {result:?}"))),
        }
        Ok(OblivionRuntime {
            script_source: runtime_source(quest.local, &self.config.output_plugin_name, packages.len()),
            packages: packages.len(), quest_items: quest_items.len(), unconverted_quest_items,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn package_statements_name_their_packages_and_variables_do_not() {
        let source = "short wait\nset wait to 1\nif wait == 0\n  SEMuurineRef.AddScriptPackage SEMuurineFight ; partner\n  Wait TG06Follow\n  StopWaiting TG06Follow\nendif";
        assert_eq!(runtime_package_names(source), ["semuurinefight", "tg06follow", "tg06follow"]);
    }

    #[test]
    fn the_runtime_finds_each_package_alias() {
        let source = runtime_source(0x123, "Oblivion.esm", 2);
        assert!(source.contains("\tReturn QuestItemList\n") && source.contains("FormList Property QuestItemList Auto Const\n"));
        assert!(source.contains("Function SetQuestObject(Form akItem, Bool abQuestObject)"));
        assert!(source.contains("GetAlias(2) as RefCollectionAlias"));
        let headers = papyrus_core::corpus::bundled_corpus_root("fo4").unwrap().unwrap().to_string_lossy().into_owned();
        let compiled = papyrus_core::compiler::compile_source(&source, &[headers], papyrus_core::profile::Game::Fo4, None);
        assert!(compiled.ok, "{:?}", compiled.diagnostics);
        assert!(source.contains("\t\tInt alias = Packages.Find(akPackage)\n\t\tIf alias >= 0\n\t\t\tReturn GetAlias(alias) as ReferenceAlias\n"));
        // Only the global accessor names a form by number: the runtime quest itself.
        assert_eq!(source.matches("GetFormFromFile").count(), 1);
        assert!(source.contains("\tReturn Game.GetFormFromFile(0x000123, \"Oblivion.esm\") as B21_OB_Runtime\n"));
    }
}

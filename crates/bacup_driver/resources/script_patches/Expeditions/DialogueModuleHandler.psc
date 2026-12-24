Bool Function HasFixedDialogueAliases()
	; Only these off-mission owners have fixed local quest aliases. Expedition pilots need SCPT Location1.
	Quest owner = Self as Quest
	Return owner == Game.GetFormFromFile(0x0076CA90, "SeventySix.esm") || \
		owner == Game.GetFormFromFile(0x0076CA91, "SeventySix.esm") || \
		owner == Game.GetFormFromFile(0x0076CA92, "SeventySix.esm") || \
		owner == Game.GetFormFromFile(0x0076CA93, "SeventySix.esm") || \
		owner == Game.GetFormFromFile(0x0076CA94, "SeventySix.esm") || \
		owner == Game.GetFormFromFile(0x0076CA95, "SeventySix.esm") || \
		owner == Game.GetFormFromFile(0x0076CA97, "SeventySix.esm")
EndFunction

Event Actor.OnLocationChange(Actor akSender, Location akOldLoc, Location akNewLoc)
	If akSender == Game.GetPlayer() && IsRunning()
		EvaluateConfiguredDialogueModules(True, GetStage())
	EndIf
EndEvent

Event OnQuestShutdown()
	UnregisterForAllRemoteEvents()
EndEvent

Event OnQuestInit()
	If HasFixedDialogueAliases()
		RegisterForRemoteEvent(Game.GetPlayer(), "OnLocationChange")
	EndIf
	EvaluateConfiguredDialogueModules(True, GetStage())
EndEvent

Event OnStageSet(Int auiStageID, Int auiItemID)
	EvaluateConfiguredDialogueModules(False, auiStageID)
EndEvent

Function EvaluateConfiguredDialogueModules(Bool abQuestInitializing, Int aiStage)
	Actor playerRef = Game.GetPlayer()
	Location playerLocation = None
	If playerRef != None
		playerLocation = playerRef.GetCurrentLocation()
	EndIf

	Int index = 0
	While ModulesToStart != None && index < ModulesToStart.Length
		ModuleDatum moduleData = ModulesToStart[index]
		Bool timingMatches = (abQuestInitializing && moduleData.StartOnQuestInit) || (!abQuestInitializing && moduleData.StageToStart == aiStage)
		Bool locationMatches = moduleData.ModuleLoc == None || moduleData.ModuleLoc == playerLocation
		If timingMatches && locationMatches
			StartLocalDialogueModule(moduleData)
		EndIf
		index += 1
	EndWhile
EndFunction

Bool Function StartLocalDialogueModule(ModuleDatum akModuleData)
	If !HasFixedDialogueAliases()
		Return False
	EndIf
	Quest dialogue = akModuleData.DialogueModule
	If dialogue == None || !akModuleData.StartOnQuestInit || akModuleData.ModuleLoc == None
		Return False
	EndIf
	If dialogue.IsRunning() || dialogue.IsStarting()
		Return True
	EndIf
	If dialogue.IsCompleted() || dialogue.GetCurrentStageID() > 0
		dialogue.Reset()
	EndIf
	Return dialogue.Start()
EndFunction

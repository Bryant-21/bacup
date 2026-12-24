Scriptname B21:RandomEncounterStartup Extends Quest

; FO76's random encounters bind Fallout 4's own REScript, but the stage
; fragment that calls Startup() was stripped server-side, so nothing ever
; runs it. Startup() is what registers the quest for REParent's
; RECheckForCleanup event, so without it a converted encounter never stops:
; its actors persist, REParent's running-encounter budget fills permanently,
; and SendStoryEventAndWait then fails for every later encounter.
;
; FO76 also creates its encounter actors initially disabled and its own
; RE alias scripts enabled them; the stock FO4 RECollectionAliasScript and
; REAliasScript those aliases now bind never do, so the actors stayed hidden.
; Actors in RE-script aliases are enabled when the encounter begins: at
; REScript's RangeCheckStage when it has a range check, else at start.
; Aliases without an RE alias script keep their quest-staged reveal.
;
; FO76 assaults bind REAssaultQuestScript with array properties
; (Alias_Attackers/Alias_Defenders, AttackerLinks/DefenderLinks) that the
; stock FO4 script, which reads Attacker01Links..05, cannot bind, so its
; InitAssault/StartAssault find no actors. Each side can span several aliases.
; Each tracked member reports its own death through the alias's GroupIndex.

Event OnQuestInit()
	Quest OwningQuest = Self As Quest
	REScript Encounter = OwningQuest As REScript
	If Encounter
		Bool waitingForRange = WaitsForRangeCheck(Encounter) && !IsStageDone(Encounter.RangeCheckStage)
		If waitingForRange
			; Startup can fire the range event immediately if the player is already close.
			SetAssaultRoles(1, False, False)
		EndIf
		Encounter.Startup()
		If waitingForRange
			Return
		EndIf
	EndIf
	EnableEncounterActors()
EndEvent

Event OnStageSet(Int auiStageID, Int auiItemID)
	REScript Encounter = (Self As Quest) As REScript
	If Encounter && WaitsForRangeCheck(Encounter) && auiStageID == Encounter.RangeCheckStage
		EnableEncounterActors()
		SetAssaultRoles(2, True, True)
		; A side can be wiped out while the remaining collections are still taking their roles.
		If ((Self As Quest) As REAssaultQuestScript) && (IsStageDone(40) || IsStageDone(50))
			SetAssaultRoles(0, False, False)
		EndIf
	ElseIf auiStageID == 40 || auiStageID == 50
		SetAssaultRoles(0, False, False)
	EndIf
EndEvent

Function SetAssaultRoles(Int aiAttackerRole, Bool abBreakTruce, Bool abIncludeDefenders)
	REAssaultQuestScript Assault = (Self As Quest) As REAssaultQuestScript
	If !Assault || !Assault.REAssaultRole
		Return
	EndIf
	REScript Encounter = (Self As Quest) As REScript
	If !Encounter || !Encounter.DeadCountGroups || Encounter.DeadCountGroups.Length != 2
		Return
	EndIf
	If Encounter.DeadCountGroups[0].stageToSet != 50 || Encounter.DeadCountGroups[1].stageToSet != 40
		Return
	EndIf
	Int attackerCount = 0
	Int defenderCount = 0
	; Storm BG01 splits the defending squad into three collections without TrackDeath.
	Bool stormDefense = aiAttackerRole == 1 && Self == Game.GetFormFromFile(0x007444F9, "SeventySix.esm")
	Int aliasID = 0
	While aliasID < 128
		RECollectionAliasScript participants = GetAlias(aliasID) As RECollectionAliasScript
		If stormDefense && participants && (aliasID == 56 || aliasID == 58 || aliasID == 59)
			participants.GroupIndex = 0
			participants.TrackDeath = True
		EndIf
		If participants && participants.TrackDeath
			If participants.GroupIndex == 1
				If aiAttackerRole == 1
					FillAssaultLinks(participants, attackerCount, True)
				EndIf
				attackerCount += participants.GetCount()
				SetCollectionRole(participants, aiAttackerRole, abBreakTruce, Assault)
			ElseIf participants.GroupIndex == 0
				If aiAttackerRole == 1
					FillAssaultLinks(participants, defenderCount, False)
				EndIf
				defenderCount += participants.GetCount()
				If abIncludeDefenders
					SetCollectionRole(participants, 0, abBreakTruce, Assault)
				EndIf
			EndIf
		EndIf
		aliasID += 1
	EndWhile
	If aiAttackerRole == 1
		If defenderCount > 0
			Encounter.UpdateDeadCountGroupSize(0, defenderCount)
		EndIf
		If attackerCount > 0
			Encounter.UpdateDeadCountGroupSize(1, attackerCount)
		EndIf
	EndIf
EndFunction

; Package targets live on five optional link aliases per side. The defender slots skip alias 41.
Function FillAssaultLinks(RefCollectionAlias akGroup, Int aiOffset, Bool abAttacker)
	Int index = 0
	While aiOffset + index < 5 && index < akGroup.GetCount()
		Int slot = aiOffset + index
		Int linkID = 35 + slot
		If !abAttacker
			linkID = 40
			If slot > 0
				linkID = 41 + slot
			EndIf
		EndIf
		ReferenceAlias links = GetAlias(linkID) As ReferenceAlias
		Actor member = akGroup.GetAt(index) As Actor
		If links && member
			links.ForceRefIfEmpty(member)
		EndIf
		index += 1
	EndWhile
EndFunction

Function SetCollectionRole(RefCollectionAlias akGroup, Int aiRole, Bool abBreakTruce, REAssaultQuestScript akAssault)
	If !akGroup
		Return
	EndIf
	Int index = akGroup.GetCount() - 1
	While index >= 0
		Actor member = akGroup.GetAt(index) As Actor
		If member
			member.SetValue(akAssault.REAssaultRole, aiRole)
			If abBreakTruce && akAssault.REAssaultFactionFriend
				member.RemoveFromFaction(akAssault.REAssaultFactionFriend)
			EndIf
			member.EvaluatePackage()
		EndIf
		index -= 1
	EndWhile
EndFunction

Bool Function WaitsForRangeCheck(REScript akEncounter)
	Return akEncounter.RangeCheckDistance > 0 && akEncounter.RangeCheckStage > 0
EndFunction

Function EnableEncounterActors()
	; The flyover rolls its extras. The deathclaw and Sheepsquatch wait for stages 200 and 20.
	If Self == Game.GetFormFromFile(0x0033A7E2, "SeventySix.esm") \
		|| Self == Game.GetFormFromFile(0x0052F17A, "SeventySix.esm") \
		|| Self == Game.GetFormFromFile(0x00454C49, "SeventySix.esm")
		Return
	EndIf
	; The cult encounter chooses one of four statues at the same marker.
	Bool hasStatueVariants = Self == Game.GetFormFromFile(0x0056368F, "SeventySix.esm")
	Int aliasID = 0
	While aliasID < 128
		Alias encounterAlias = GetAlias(aliasID)
		If encounterAlias && !(hasStatueVariants && aliasID >= 32 && aliasID <= 35)
			RECollectionAliasScript collection = encounterAlias As RECollectionAliasScript
			If collection
				Int index = collection.GetCount() - 1
				While index >= 0
					EnableIfDisabled(collection.GetAt(index))
					index -= 1
				EndWhile
			Else
				REAliasScript single = encounterAlias As REAliasScript
				If single
					EnableIfDisabled(single.GetReference())
				EndIf
			EndIf
		EndIf
		aliasID += 1
	EndWhile
EndFunction

Function EnableIfDisabled(ObjectReference akRef)
	If akRef && akRef.IsDisabled() && !akRef.IsDeleted()
		akRef.Enable()
	EndIf
EndFunction

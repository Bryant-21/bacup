Event OnInit()
	If RQData == None
		Return
	EndIf

	Int index = 0
	While index < RQData.Length
		If RQData[index].BaseQuest
			UnregisterForRemoteEvent(RQData[index].BaseQuest, "OnStageSet")
			RegisterForRemoteEvent(RQData[index].BaseQuest, "OnStageSet")
		EndIf
		index += 1
	EndWhile
EndEvent

Event Quest.OnStageSet(Quest akSender, Int auiStageID, Int auiItemID)
	Actor player = Game.GetPlayer()
	If player == None || RQData == None
		Return
	EndIf
	COMP_RQ_Script job = akSender as COMP_RQ_Script
	If job && job.Alias_Companion
		; A job that already stopped has an empty alias; its completion still counts.
		Actor jobCompanion = job.Alias_Companion.GetActorReference()
		If jobCompanion && jobCompanion != Self
			Return
		EndIf
	EndIf

	Int index = 0
	While index < RQData.Length
		RQDatum currentDatum = RQData[index]
		If currentDatum.BaseQuest == akSender && currentDatum.Stage == auiStageID
			ApplyRadiantQuestStageDatum(player, currentDatum)
		EndIf
		index += 1
	EndWhile
EndEvent

Function ApplyRadiantQuestStageDatum(Actor player, RQDatum currentDatum)
	If currentDatum.PlayerActorValueToSet == None
		Return
	EndIf
	If GetValue(COMP_QuestCount) < currentDatum.RequiredQuestCount
		Return
	EndIf
	If currentDatum.IgnoreOnPlayerActorValue && player.GetValue(currentDatum.IgnoreOnPlayerActorValue) == currentDatum.IgnoreOnValue
		Return
	EndIf
	; Every later radiant quest re-matches the lower thresholds; a visitor conversation
	; moves the value past its threshold, so never move it back.
	If player.GetValue(currentDatum.PlayerActorValueToSet) >= currentDatum.ValueToSet
		Return
	EndIf

	player.SetValue(currentDatum.PlayerActorValueToSet, currentDatum.ValueToSet)
EndFunction

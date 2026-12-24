Function RefreshClueProgress()
	clueCounter = 0
	Int clueStage = minClueStage
	While clueStage <= maxClueStage
		If IsStageDone(clueStage)
			clueCounter += 1
		EndIf
		clueStage += 1
	EndWhile

	B21:QuestVariables variables = (Self as Quest) as B21:QuestVariables
	If variables != None
		variables.SetVariable("RoomClues", clueCounter as Float)
	EndIf
	If IsObjectiveDisplayed(52)
		SetObjectiveDisplayed(52, True, True)
	EndIf
	If clueCounter >= totalCluesNeeded && !IsStageDone(allCluesFoundStage)
		SetStage(allCluesFoundStage)
	EndIf
EndFunction

Event OnQuestInit()
	RefreshClueProgress()
EndEvent

Event OnStageSet(Int auiStageID, Int auiItemID)
	If auiStageID >= minClueStage && auiStageID <= maxClueStage
		RefreshClueProgress()
	ElseIf auiStageID == 272 || auiStageID == 274 || auiStageID == 276 || auiStageID == 277 || auiStageID == 280
		If !IsStageDone(271)
			SetStage(271)
		EndIf
	EndIf
EndEvent

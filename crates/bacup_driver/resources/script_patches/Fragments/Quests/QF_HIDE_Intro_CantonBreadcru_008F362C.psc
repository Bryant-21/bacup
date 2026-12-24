; The lead recipes unlock through Canton's tutorial response (HIDEPlayerHasSeenTutorialAV). FO4 has no player
; titles, so the Bloodhound title is not granted.
Function Fragment_Stage_0100_Item_00()
	SetObjectiveDisplayed(10, True)
EndFunction

Function Fragment_Stage_0200_Item_00()
	SetObjectiveCompleted(10, True)
	SetObjectiveDisplayed(20, True)
EndFunction

Function Fragment_Stage_0300_Item_00()
	SetObjectiveCompleted(10, True)
	SetObjectiveCompleted(20, True)
	SetObjectiveDisplayed(30, True)
EndFunction

Function Fragment_Stage_0400_Item_00()
	SetObjectiveCompleted(30, True)
	If !IsStageDone(9000)
		SetStage(9000)
	EndIf
EndFunction

Function Fragment_Stage_9000_Item_00()
	CompleteAllObjectives()
	CompleteQuest()
EndFunction

Quests:XPD_HubRE:XPD_HubRE_QuestScript Function Controller()
	Return (Self as Quest) as Quests:XPD_HubRE:XPD_HubRE_QuestScript
EndFunction

Function Fragment_Stage_0100_Item_00()
	Controller().SelectSceneLocation()
	; FO76 picked the argument topic server-side; 150 dresses the couple from 101-103.
	If !IsStageDone(101) && !IsStageDone(102) && !IsStageDone(103)
		SetStage(101 + Utility.RandomInt(0, 2))
	EndIf
	SetObjectiveDisplayed(10)
	If !IsStageDone(150)
		SetStage(150)
	EndIf
EndFunction

Function Fragment_Stage_0101_Item_00()
EndFunction

Function Fragment_Stage_0102_Item_00()
EndFunction

Function Fragment_Stage_0103_Item_00()
EndFunction

Function Fragment_Stage_0150_Item_00()
	ObjectReference center = Alias_Marker_Center.GetReference()
	Controller().MoveActorToReference(Alias_Actor_1, center, MarkerAKeyword)
	Controller().MoveActorToReference(Alias_Actor_2, center, MarkerBKeyword)
	If IsStageDone(101)
		Controller().EquipActor(Alias_Actor_1, Outfit_A_Radiation)
		Controller().EquipActor(Alias_Actor_2, Outfit_B_Radiation)
	ElseIf IsStageDone(102)
		Controller().EquipActor(Alias_Actor_1, Outfit_A_PA)
		Controller().EquipActor(Alias_Actor_2, Outfit_B_PA)
	ElseIf IsStageDone(103)
		Controller().EquipActor(Alias_Actor_1, Outfit_A_Dirt)
		Controller().EquipActor(Alias_Actor_2, Outfit_B_Dirt)
	EndIf
EndFunction

Function Fragment_Stage_0200_Item_00()
	Controller().StartLocalScene(AmbientScene)
EndFunction

Function Fragment_Stage_2100_Item_00()
	SetObjectiveCompleted(10)
	If !IsStageDone(9000)
		SetStage(9000)
	EndIf
EndFunction

Function Fragment_Stage_2200_Item_00()
	SetObjectiveCompleted(10)
	If !IsStageDone(9000)
		SetStage(9000)
	EndIf
EndFunction

Function Fragment_Stage_2300_Item_00()
	SetObjectiveCompleted(10)
	If !IsStageDone(9000)
		SetStage(9000)
	EndIf
EndFunction

Function Fragment_Stage_9000_Item_00()
	SetObjectiveCompleted(10)
	Controller().RecordEncounter(Alias_Player, NumEncounters)
	Controller().StopLocalScene(AmbientScene)
	Controller().ScheduleLocalStop()
EndFunction

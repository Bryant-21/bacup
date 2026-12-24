Quests:XPD_HubRE:XPD_HubRE_TakePhoto_QuestScript Function Controller()
	Return (Self as Quest) as Quests:XPD_HubRE:XPD_HubRE_TakePhoto_QuestScript
EndFunction

Function GiveCamera()
	Actor player = Alias_Player.GetActorReference()
	If player != None && Bucketlist_Camera != None && player.GetItemCount(Bucketlist_Camera) < 1
		player.AddItem(Bucketlist_Camera, 1, True)
	EndIf
EndFunction

Function MoveToPhotoLocation(Int markerID)
	ReferenceAlias destination = GetAlias(markerID) as ReferenceAlias
	If destination != None && destination.GetReference() != None
		Controller().MoveActorToMarker(Alias_Actor_Character, destination)
	Else
		Controller().MoveActorToSceneCenter(Alias_Actor_Character)
	EndIf
	SetObjectiveCompleted(18)
	SetObjectiveDisplayed(20)
	Controller().BeginLocalPhotoValidation(Bucketlist_Camera)
EndFunction

Function Fragment_Stage_0100_Item_00()
	Controller().PreparePhotoEncounter()
	SetObjectiveDisplayed(10)
	If !IsStageDone(200)
		SetStage(200)
	EndIf
EndFunction

Function Fragment_Stage_0200_Item_00()
	Controller().MoveActorToSceneCenter(Alias_Actor_Character)
	Controller().EquipActor(Alias_Actor_Character, Clothes_Casual)
EndFunction

Function Fragment_Stage_0225_Item_00()
	Controller().StartLocalScene(Scene_Ambient)
EndFunction

Function Fragment_Stage_0300_Item_00()
	SetObjectiveCompleted(10)
	SetObjectiveDisplayed(12)
EndFunction

Function Fragment_Stage_1500_Item_00()
	SetObjectiveCompleted(10)
	SetObjectiveDisplayed(12)
EndFunction

Function Fragment_Stage_2000_Item_00()
	GiveCamera()
EndFunction

Function Fragment_Stage_3000_Item_00()
	SetObjectiveCompleted(12)
	SetObjectiveDisplayed(14)
EndFunction

Function Fragment_Stage_3100_Item_00()
	Controller().EquipActor(Alias_Actor_Character, Clothes_Casual)
	If !IsStageDone(3000)
		SetStage(3000)
	EndIf
EndFunction

Function Fragment_Stage_3200_Item_00()
	Controller().EquipActor(Alias_Actor_Character, Clothes_Formal)
	If !IsStageDone(3000)
		SetStage(3000)
	EndIf
EndFunction

Function Fragment_Stage_3300_Item_00()
	Controller().EquipActor(Alias_Actor_Character, Clothes_Silly)
	If !IsStageDone(3000)
		SetStage(3000)
	EndIf
EndFunction

Function Fragment_Stage_4000_Item_00()
	SetObjectiveCompleted(14)
	SetObjectiveDisplayed(16)
EndFunction

Function Fragment_Stage_4100_Item_00()
	Actor subject = Alias_Actor_Character.GetActorReference()
	If subject != None
		subject.EvaluatePackage()
	EndIf
	If !IsStageDone(4000)
		SetStage(4000)
	EndIf
EndFunction

Function Fragment_Stage_4200_Item_00()
	Actor subject = Alias_Actor_Character.GetActorReference()
	If subject != None && SeriousIdle != None
		subject.PlayIdle(SeriousIdle)
	EndIf
	If !IsStageDone(4000)
		SetStage(4000)
	EndIf
EndFunction

Function Fragment_Stage_4300_Item_00()
	Actor subject = Alias_Actor_Character.GetActorReference()
	If subject != None
		subject.EvaluatePackage()
	EndIf
	If !IsStageDone(4000)
		SetStage(4000)
	EndIf
EndFunction

Function Fragment_Stage_5000_Item_00()
	SetObjectiveCompleted(16)
	SetObjectiveDisplayed(18)
EndFunction

Function Fragment_Stage_5100_Item_00()
	If !IsStageDone(5000)
		SetStage(5000)
	EndIf
	MoveToPhotoLocation(23)
EndFunction

Function Fragment_Stage_5200_Item_00()
	If !IsStageDone(5000)
		SetStage(5000)
	EndIf
	MoveToPhotoLocation(21)
EndFunction

Function Fragment_Stage_5300_Item_00()
	If !IsStageDone(5000)
		SetStage(5000)
	EndIf
	MoveToPhotoLocation(22)
EndFunction

Function Fragment_Stage_8000_Item_00()
	SetObjectiveCompleted(18)
	SetObjectiveCompleted(20)
	SetObjectiveDisplayed(30)
EndFunction

Function Fragment_Stage_9000_Item_00()
	SetObjectiveCompleted(30)
	Controller().RecordEncounter(Alias_Player, NumEncounters)
	Controller().StopLocalScene(Scene_Ambient)
	Controller().ScheduleLocalStop()
EndFunction

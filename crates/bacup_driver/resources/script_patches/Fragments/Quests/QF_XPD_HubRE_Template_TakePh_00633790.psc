Quests:XPD_HubRE:XPD_HubRE_TakePhoto_QuestScript Function Controller()
	Return (Self as Quest) as Quests:XPD_HubRE:XPD_HubRE_TakePhoto_QuestScript
EndFunction

Function GiveCamera()
	Actor player = Alias_Player.GetActorReference()
	If player != None && Bucketlist_Camera != None && player.GetItemCount(Bucketlist_Camera) < 1
		player.AddItem(Bucketlist_Camera, 1, True)
	EndIf
	Controller().BeginLocalPhotoValidation(Bucketlist_Camera)
EndFunction

Int Function ChosenPhotoStage()
	Int stage = 1100
	While stage <= 1500
		If IsStageDone(stage)
			Return stage
		EndIf
		stage += 100
	EndWhile
	Return -1
EndFunction

Function DisplayChosenTarget()
	Int targetStage = ChosenPhotoStage()
	If targetStage >= 1100 && targetStage <= 1500
		SetObjectiveDisplayed(20 + ((targetStage - 1100) / 100))
	EndIf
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
	Controller().EquipActor(Alias_Actor_Character, CharacterOutfit, CharacterHat)
EndFunction

Function Fragment_Stage_0205_Item_00()
	Controller().StartLocalScene(Scene_Ambient)
EndFunction

Function Fragment_Stage_0300_Item_00()
	SetObjectiveCompleted(10)
	DisplayChosenTarget()
	GiveCamera()
EndFunction

Function Fragment_Stage_8000_Item_00()
	Int targetStage = ChosenPhotoStage()
	If targetStage >= 1100 && targetStage <= 1500
		SetObjectiveCompleted(20 + ((targetStage - 1100) / 100))
	EndIf
	SetObjectiveDisplayed(30)
EndFunction

Function Fragment_Stage_9000_Item_00()
	SetObjectiveCompleted(30)
	Controller().RecordEncounter(Alias_Player, NumEncounters)
	Controller().StopLocalScene(Scene_Ambient)
	Controller().ScheduleLocalStop()
EndFunction

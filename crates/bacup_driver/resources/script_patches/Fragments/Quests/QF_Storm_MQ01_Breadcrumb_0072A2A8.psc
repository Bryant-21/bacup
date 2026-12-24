Function Fragment_Stage_0100_Item_00()
	ObjectReference playerRef = Alias_Player.GetReference()
	If playerRef == None
		playerRef = Game.GetPlayer()
	EndIf
	SetObjectiveDisplayed(10)
	If Storm_MQ01_Breadcrumb_Radio == None
		Return
	EndIf
	; The radio can run once before this quest reaches its level gate.
	If Storm_MQ01_Breadcrumb_Radio.IsStageDone(20) || Storm_MQ01_Breadcrumb_Radio.IsCompleted()
		If !IsStageDone(200)
			SetStage(200)
		EndIf
	ElseIf !Storm_MQ01_Breadcrumb_Radio.IsRunning()
		Storm_MQ01_Breadcrumb_Radio_QuestStartKeyword.SendStoryEventAndWait(None, playerRef, playerRef)
	EndIf
EndFunction

Function Fragment_Stage_0200_Item_00()
	SetObjectiveCompleted(10)
	SetObjectiveDisplayed(20)
EndFunction

Function Fragment_Stage_0300_Item_00()
	SetObjectiveCompleted(20)
	SetObjectiveDisplayed(30)
EndFunction

Function Fragment_Stage_0400_Item_00()
	SetObjectiveCompleted(30)
	If Vault63ObjectRef != None && Vault63ObjectRef.CanFastTravelToMarker()
		SetObjectiveDisplayed(50)
	Else
		SetObjectiveDisplayed(40)
	EndIf
EndFunction

Function Fragment_Stage_0500_Item_00()
	SetObjectiveCompleted(40)
	SetObjectiveCompleted(50)
	If Storm_MQ01_Breadcrumb_Radio != None && Storm_MQ01_Breadcrumb_Radio.IsRunning()
		Storm_MQ01_Breadcrumb_Radio.Stop()
	EndIf
	ObjectReference playerRef = Alias_Player.GetReference()
	If playerRef == None
		playerRef = Game.GetPlayer()
	EndIf
	If Storm_MQ02_IntroPt1 != None && !Storm_MQ02_IntroPt1.IsRunning() && !Storm_MQ02_IntroPt1.IsCompleted()
		Storm_MQ02_IntroPt1_QuestStartKeyword.SendStoryEventAndWait(None, playerRef, playerRef)
	EndIf
	If !IsStageDone(9000)
		SetStage(9000)
	EndIf
EndFunction

Function Fragment_Stage_9000_Item_00()
	CompleteAllObjectives()
	Stop()
EndFunction

Function Fragment_Stage_9900_Item_00()
	If Storm_MQ01_Breadcrumb_Radio != None && Storm_MQ01_Breadcrumb_Radio.IsRunning()
		Storm_MQ01_Breadcrumb_Radio.Stop()
	EndIf
EndFunction

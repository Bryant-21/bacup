Function ShowObjective(Int aiObjective)
	SetObjectiveDisplayed(aiObjective, True, True)
EndFunction

Function CompleteObjective(Int aiObjective)
	SetObjectiveCompleted(aiObjective, True)
EndFunction

Function Fragment_Stage_0000_Item_00()
	If !IsStageDone(10)
		SetStage(10)
	EndIf
EndFunction

Function Fragment_Stage_0010_Item_00()
	Actor playerRef = Game.GetPlayer()
	If playerRef != None
		If Alias_SFL02Player.GetReference() == None
			Alias_SFL02Player.ForceRefTo(playerRef)
		EndIf
		If SFL02_Track_StartedValue != None
			playerRef.SetValue(SFL02_Track_StartedValue, 1.0)
		EndIf
	EndIf

	SetStage(25)
EndFunction

Function Fragment_Stage_0025_Item_00()
	If !IsStageDone(100) && !IsStageDone(150)
		ShowObjective(25)
	EndIf
EndFunction

Function Fragment_Stage_0050_Item_00()
	If !IsStageDone(100) && !IsStageDone(150)
		ShowObjective(50)
	EndIf
EndFunction

Function Fragment_Stage_0100_Item_00()
	CompleteObjective(25)
	CompleteObjective(50)
	If !IsStageDone(150)
		ShowObjective(100)
	EndIf
EndFunction

Function Fragment_Stage_0150_Item_00()
	If IsObjectiveDisplayed(25)
		CompleteObjective(25)
	EndIf
	If IsObjectiveDisplayed(50)
		CompleteObjective(50)
	EndIf
	CompleteObjective(100)
	ShowObjective(200)
	If SFL02_Track_HardballGreet != None
		SFL02_Track_HardballGreet.Start()
	EndIf
EndFunction

Function Fragment_Stage_0200_Item_00()
	ShowObjective(200)
EndFunction

Function Fragment_Stage_0200_Item_01()
	ShowObjective(200)
EndFunction

Function Fragment_Stage_0250_Item_00()
	If SFL02_Track_HardballScene != None
		SFL02_Track_HardballScene.Start()
	EndIf
EndFunction

Function Fragment_Stage_0275_Item_00()
	Actor playerRef = Game.GetPlayer()
	If playerRef != None && SFL02_Track_VertibotTerminalCode != None && playerRef.GetItemCount(SFL02_Track_VertibotTerminalCode) == 0
		playerRef.AddItem(SFL02_Track_VertibotTerminalCode, 1, False)
	EndIf
	CompleteObjective(200)
	ShowObjective(300)
EndFunction

Function Fragment_Stage_0300_Item_00()
	ShowObjective(300)
	SFL02_MoveHeldItem(Alias_SignalBooster01, Alias_SignalBoosterContainer01)
	SFL02_MoveHeldItem(Alias_SignalBooster03, Alias_SignalBoosterContainer03)
EndFunction

; The quest items are created in the region holding container (and the beacon at its
; holding marker); FO76's server script then distributed them. Move each one from the
; holding spot to the place the walkthrough finds it. Items already elsewhere are left alone.
Function SFL02_MoveHeldItem(ReferenceAlias akItemAlias, ReferenceAlias akDestinationAlias)
	ObjectReference itemRef = akItemAlias.GetReference()
	ObjectReference destinationRef = akDestinationAlias.GetReference()
	ObjectReference holdingRef = Alias_HoldingContainer.GetReference()
	If itemRef == None || destinationRef == None
		Return
	EndIf
	ObjectReference currentContainer = itemRef.GetContainer()
	If currentContainer != None && currentContainer == holdingRef
		holdingRef.RemoveItem(itemRef, 1, True, destinationRef)
	ElseIf currentContainer == None && akItemAlias == Alias_RandyBeacon && !IsStageDone(900)
		destinationRef.AddItem(itemRef, 1, True)
	EndIf
EndFunction

Function Fragment_Stage_0350_Item_00()
	If SFL02_Track_HardballFlavorScene != None
		SFL02_Track_HardballFlavorScene.Start()
	EndIf
EndFunction

Function Fragment_Stage_0400_Item_00()
	CompleteObjective(300)
	ShowObjective(400)
	If !IsStageDone(401)
		SetStage(401)
	EndIf
EndFunction

Function Fragment_Stage_0450_Item_00()
	CompleteObjective(400)
	ShowObjective(450)
	If SFL02_Track_Vertibot_QuestStartKeyword != None && SFL02_Track_VertibotQuest != None && !SFL02_Track_VertibotQuest.IsRunning()
		SFL02_Track_Vertibot_QuestStartKeyword.SendStoryEvent()
	EndIf
EndFunction

Function Fragment_Stage_0460_Item_00()
	CompleteObjective(450)
EndFunction

Function Fragment_Stage_0500_Item_00()
	; The vertibot sub-quest sets 500 directly, skipping 460, which is what completes objective 450.
	CompleteObjective(450)
	ShowObjective(500)
EndFunction

Function Fragment_Stage_0550_Item_00()
	CompleteObjective(500)
	ShowObjective(600)
EndFunction

Function Fragment_Stage_0600_Item_00()
	ShowObjective(600)
EndFunction

Function Fragment_Stage_0800_Item_00()
	If IsObjectiveDisplayed(600) && !IsObjectiveCompleted(600)
		SetObjectiveCompleted(600, True)
	EndIf
	CompleteObjective(700)
	ShowObjective(800)
	If SFL02_Track_Radio_QuestStartKeyword != None && SFL02_Track_RadioQuest != None && !SFL02_Track_RadioQuest.IsRunning()
		SFL02_Track_Radio_QuestStartKeyword.SendStoryEvent()
	EndIf
	SFL02_MoveHeldItem(Alias_RandyBeacon, Alias_Randy)
	SFL02_MoveHeldItem(Alias_HolotapeRandy, Alias_Randy)
	SFL02_MoveHeldItem(Alias_HolotapeNari, Alias_Nari)
	SFL02_MoveHeldItem(Alias_NariIDCard, Alias_Nari)
	SFL02_MoveHeldItem(Alias_NariHazmatSuit, Alias_NariBackpack)
	If !IsStageDone(801)
		SetStage(801)
	EndIf
EndFunction

Function Fragment_Stage_0900_Item_00()
	CompleteObjective(800)
	If !IsStageDone(1000)
		ShowObjective(900)
	EndIf
	If SFL02_Track_RadioQuest != None && SFL02_Track_RadioQuest.IsRunning()
		SFL02_Track_RadioQuest.SetStage(1000)
	EndIf
EndFunction

Function Fragment_Stage_0910_Item_00()
	If !IsStageDone(1010)
		ShowObjective(1000)
	EndIf
	If !IsStageDone(1000)
		SetStage(1000)
	EndIf
EndFunction

Function Fragment_Stage_0920_Item_00()
	If !IsStageDone(1020)
		ShowObjective(1050)
	EndIf
	If !IsStageDone(1000)
		SetStage(1000)
	EndIf
EndFunction

Function Fragment_Stage_0930_Item_00()
	CompleteObjective(1020)
EndFunction

Function Fragment_Stage_1000_Item_00()
	CompleteObjective(900)
	If !IsStageDone(1030)
		ShowObjective(1010)
	EndIf
EndFunction

Function Fragment_Stage_1010_Item_00()
	CompleteObjective(1000)
	If !IsStageDone(930)
		ShowObjective(1020)
	EndIf
	If !IsStageDone(1100)
		SetStage(1100)
	EndIf
EndFunction

Function Fragment_Stage_1020_Item_00()
	CompleteObjective(1050)
	If !IsStageDone(1100)
		SetStage(1100)
	EndIf
EndFunction

Function Fragment_Stage_1030_Item_00()
	CompleteObjective(1010)
EndFunction

Function Fragment_Stage_1100_Item_00()
	ShowObjective(1100)
EndFunction

Function Fragment_Stage_1200_Item_00()
	B21:QuestObjects.Refresh(Self)
	CompleteObjective(1100)
	ShowObjective(1200)
EndFunction

Function Fragment_Stage_1300_Item_00()
	CompleteObjective(1200)
	ShowObjective(1300)
EndFunction

Function Fragment_Stage_2000_Item_00()
	CompleteObjective(1300)
	SetObjectiveDisplayed(1000, False)
	SetObjectiveDisplayed(1010, False)
	SetObjectiveDisplayed(1020, False)
	SetObjectiveDisplayed(1050, False)
EndFunction

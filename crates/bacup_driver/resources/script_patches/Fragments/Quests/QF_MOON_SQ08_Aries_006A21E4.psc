Function Fragment_Stage_0100_Item_00()
	Quest costaMaster = Game.GetFormFromFile(0x0056B640, "SeventySix.esm") as Quest
	If costaMaster as Quests:E05_Caravan:Master_QuestScript
		If !(costaMaster as Quests:E05_Caravan:Master_QuestScript).AreCostaBusinessPrerequisitesComplete()
			Stop()
			Return
		EndIf
	EndIf
	Alias_Player.ForceRefIfEmpty(Game.GetPlayer())
	SetObjectiveDisplayed(100)
EndFunction

Function Fragment_Stage_0200_Item_00()
	SetObjectiveCompleted(100)
	PlaceHolotapes()
	SetObjectiveDisplayed(210)
	SetObjectiveDisplayed(220)
	SetObjectiveDisplayed(230)
	SetObjectiveDisplayed(240)
	SetObjectiveDisplayed(250)
EndFunction

Function Fragment_Stage_0410_Item_00()
	SetObjectiveCompleted(210)
	CheckHolotapeProgress()
EndFunction

Function Fragment_Stage_0420_Item_00()
	SetObjectiveCompleted(220)
	CheckHolotapeProgress()
EndFunction

Function Fragment_Stage_0430_Item_00()
	SetObjectiveCompleted(230)
	CheckHolotapeProgress()
EndFunction

Function Fragment_Stage_0440_Item_00()
	SetObjectiveCompleted(240)
	CheckHolotapeProgress()
EndFunction

Function Fragment_Stage_0450_Item_00()
	SetObjectiveCompleted(250)
	CheckHolotapeProgress()
EndFunction

Function Fragment_Stage_0550_Item_00()
	Actor player = Game.GetPlayer()
	If player != None && MOON_SQ08_Aries_Holotape_Scene06_Tape06 != None && player.GetItemCount(MOON_SQ08_Aries_Holotape_Scene06_Tape06) == 0
		player.AddItem(MOON_SQ08_Aries_Holotape_Scene06_Tape06, 1, True)
	EndIf
	SetObjectiveCompleted(200)
	SetObjectiveDisplayed(300)
	SetObjectiveDisplayed(325)
	SetObjectiveDisplayed(350)
EndFunction

Function Fragment_Stage_0600_Item_00()
	Actor player = Game.GetPlayer()
	If player != None && MOON_SQ08_Aries_AV_BurnedTapes != None
		player.SetValue(MOON_SQ08_Aries_AV_BurnedTapes, 1.0)
	EndIf
	RemoveHolotapes()
	SetObjectiveCompleted(300)
	SetObjectiveCompleted(325)
	SetObjectiveDisplayed(400)
EndFunction

Function Fragment_Stage_0650_Item_00()
	SetObjectiveCompleted(400)
	Stop()
EndFunction

Function Fragment_Stage_0700_Item_00()
	RemoveHolotapes()
	SetObjectiveCompleted(300)
	SetObjectiveCompleted(325)
	SetObjectiveDisplayed(500)
EndFunction

Function Fragment_Stage_0800_Item_00()
	SetObjectiveCompleted(500)
EndFunction

Function Fragment_Stage_0850_Item_00()
	If MOON_SQ08_Aries_PostQuestScene != None
		MOON_SQ08_Aries_PostQuestScene.Start()
	EndIf
	If !IsStageDone(9000)
		SetStage(9000)
	EndIf
EndFunction

Function Fragment_Stage_0900_Item_00()
EndFunction

Function Fragment_Stage_0950_Item_00()
	SetObjectiveCompleted(350)
EndFunction

Function Fragment_Stage_9999_Item_00()
	RemoveHolotapes()
	Stop()
EndFunction

Function PlaceHolotapes()
	PlaceHolotape(Alias_container_Holo_ScootsCabin_05, MOON_SQ08_Aries_Holotape_Scene01_Tape05)
	PlaceHolotape(Alias_container_Holo_LostHome_04, MOON_SQ08_Aries_Holotape_Scene02_Tape04)
	PlaceHolotape(Alias_container_Holo_Welch_03, MOON_SQ08_Aries_Holotape_Scene03_Tape03)
	PlaceHolotape(Alias_container_Holo_Uncanny_02, MOON_SQ08_Aries_Holotape_Scene04_Tape02)
	PlaceHolotape(Alias_container_Holo_VanLowe_01, MOON_SQ08_Aries_Holotape_Scene05_Tape01)
EndFunction

Function PlaceHolotape(ReferenceAlias akContainerAlias, Form akHolotape)
	Actor player = Game.GetPlayer()
	ObjectReference holder = None
	If akContainerAlias != None
		holder = akContainerAlias.GetReference()
	EndIf
	If holder != None && akHolotape != None && holder.GetItemCount(akHolotape) == 0 && (player == None || player.GetItemCount(akHolotape) == 0)
		holder.AddItem(akHolotape, 1, True)
	EndIf
EndFunction

Function CheckHolotapeProgress()
	If IsStageDone(410) && IsStageDone(420) && IsStageDone(430) && IsStageDone(440) && IsStageDone(450) && !IsStageDone(550)
		SetObjectiveDisplayed(200)
	EndIf
EndFunction

Function RemoveHolotapes()
	Actor player = Game.GetPlayer()
	If player == None
		Return
	EndIf
	player.RemoveItem(MOON_SQ08_Aries_Holotape_Scene01_Tape05, 1, True)
	player.RemoveItem(MOON_SQ08_Aries_Holotape_Scene02_Tape04, 1, True)
	player.RemoveItem(MOON_SQ08_Aries_Holotape_Scene03_Tape03, 1, True)
	player.RemoveItem(MOON_SQ08_Aries_Holotape_Scene04_Tape02, 1, True)
	player.RemoveItem(MOON_SQ08_Aries_Holotape_Scene05_Tape01, 1, True)
	player.RemoveItem(MOON_SQ08_Aries_Holotape_Scene06_Tape06, 1, True)
EndFunction

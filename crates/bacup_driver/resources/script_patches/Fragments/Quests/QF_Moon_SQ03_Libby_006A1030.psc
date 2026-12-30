Function Fragment_Stage_0100_Item_00()
	If !IsCostaBusinessStartAllowed()
		Stop()
		Return
	EndIf
	Alias_Player.ForceRefIfEmpty(Game.GetPlayer())
	SetObjectiveDisplayed(10)
EndFunction

Bool Function IsCostaBusinessStartAllowed()
	Quest costaMaster = Game.GetFormFromFile(0x0056B640, "SeventySix.esm") as Quest
	If costaMaster as Quests:E05_Caravan:Master_QuestScript
		Return (costaMaster as Quests:E05_Caravan:Master_QuestScript).IsCostaBusinessQuestEligible(Self as Quest)
	EndIf
	Return True
EndFunction

Function NotifyCostaBusinessCompleted()
	Quest costaMaster = Game.GetFormFromFile(0x0056B640, "SeventySix.esm") as Quest
	If costaMaster as Quests:E05_Caravan:Master_QuestScript
		(costaMaster as Quests:E05_Caravan:Master_QuestScript).NotifyCostaBusinessCompleted(Self as Quest)
	EndIf
EndFunction

Function Fragment_Stage_0200_Item_00()
	SetObjectiveCompleted(10)
	SetObjectiveDisplayed(20)
EndFunction

Function Fragment_Stage_0300_Item_00()
	SetObjectiveCompleted(20)
	SetObjectiveDisplayed(25)
EndFunction

Function Fragment_Stage_0325_Item_00()
	SetObjectiveCompleted(25)
	SetObjectiveDisplayed(30)
EndFunction

Function Fragment_Stage_0350_Item_00()
	SetObjectiveCompleted(30)
	SetObjectiveDisplayed(35)
EndFunction

Function Fragment_Stage_0375_Item_00()
	SetObjectiveCompleted(35)
	SetObjectiveDisplayed(36)
	If !IsStageDone(380)
		SetStage(380)
	EndIf
EndFunction

Function Fragment_Stage_0380_Item_00()
	If Alias_enemy_Wendigo != None && Alias_enemy_Wendigo.GetReference() != None
		Alias_enemy_Wendigo.GetReference().Enable()
	EndIf
EndFunction

Function Fragment_Stage_0400_Item_00()
	SetObjectiveCompleted(36)
	SetObjectiveDisplayed(40)
EndFunction

Function Fragment_Stage_0500_Item_00()
	SetObjectiveCompleted(40)
EndFunction

Function Fragment_Stage_0510_Item_00()
	Game.GetPlayer().SetValue(Moon_SQ03_AV_LibbysChoice, 1.0)
	SetObjectiveDisplayed(50)
EndFunction

Function Fragment_Stage_0520_Item_00()
	Fragment_Stage_0510_Item_00()
	Game.GetPlayer().SetValue(Moon_SQ03_AV_LibbysChoice, 2.0)
EndFunction

Function Fragment_Stage_0530_Item_00()
	Fragment_Stage_0510_Item_00()
	Game.GetPlayer().SetValue(Moon_SQ03_AV_LibbysChoice, 3.0)
EndFunction

Function Fragment_Stage_0600_Item_00()
	If !IsStageDone(9000)
		SetStage(9000)
	EndIf
EndFunction

Function Fragment_Stage_0610_Item_00()
EndFunction

Function Fragment_Stage_0620_Item_00()
	Game.GetPlayer().SetValue(Moon_SQ03_AV_LibbysChoice, 4.0)
EndFunction

Function Fragment_Stage_9000_Item_00()
	NotifyCostaBusinessCompleted()
	SetObjectiveCompleted(50)
	Stop()
EndFunction

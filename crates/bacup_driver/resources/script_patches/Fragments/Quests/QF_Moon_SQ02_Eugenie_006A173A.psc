Function Fragment_Stage_0100_Item_00()
	If !IsCostaBusinessStartAllowed()
		Stop()
		Return
	EndIf
	If Alias_Player != None
		Alias_Player.ForceRefIfEmpty(Game.GetPlayer())
	EndIf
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
	SetObjectiveDisplayed(30)
	If IsStageDone(425)
		ShowLetterReturn()
	EndIf
EndFunction

Function Fragment_Stage_0400_Item_00()
	If !IsStageDone(425)
		SetStage(425)
	EndIf
EndFunction

Function Fragment_Stage_0425_Item_00()
	Actor player = Game.GetPlayer()
	If player == None || Base_Letter == None
		Return
	EndIf
	ObjectReference letter = player.PlaceAtMe(Base_Letter, 1, True)
	If letter != None
		Alias_Letter.ForceRefTo(letter)
		player.AddItem(letter, 1, True)
	Else
		player.AddItem(Base_Letter, 1, True)
	EndIf
	player.RemoveItem(Base_Envelope, 1, True)
	ShowLetterReturn()
EndFunction

Function ShowLetterReturn()
	If IsStageDone(300) && !IsStageDone(500) && !IsObjectiveCompleted(30)
		SetObjectiveCompleted(30)
		SetObjectiveDisplayed(40)
	EndIf
EndFunction

Function Fragment_Stage_0475_Item_00()
	ShowLetterReturn()
EndFunction

Function Fragment_Stage_0500_Item_00()
	Actor player = Game.GetPlayer()
	If player != None
		player.RemoveItem(Base_Letter, 1, True)
	EndIf
	SetObjectiveCompleted(40)
	SetObjectiveDisplayed(50)
EndFunction

Function Fragment_Stage_0600_Item_00()
EndFunction

Function Fragment_Stage_0750_Item_00()
	If !IsStageDone(9000)
		SetStage(9000)
	EndIf
EndFunction

Function Fragment_Stage_9000_Item_00()
	; 1 kept her secret, 2 gave it away without having read the letter, 3 gave it away knowingly.
	Float choice = 1.0
	If IsStageDone(600)
		choice = 2.0
		If IsStageDone(475)
			choice = 3.0
		EndIf
	EndIf
	Game.GetPlayer().SetValue(Moon_SQ02_AV_EugenieCompoundChoice, choice)
	SetObjectiveCompleted(50)
	NotifyCostaBusinessCompleted()
	Stop()
EndFunction

Function Fragment_Stage_9999_Item_00()
	Stop()
EndFunction

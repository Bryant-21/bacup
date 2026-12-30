Function Fragment_Stage_0100_Item_00()
	If !IsCostaBusinessStartAllowed()
		Stop()
		Return
	EndIf
	If Alias_Player != None
		Alias_Player.ForceRefIfEmpty(Game.GetPlayer())
	EndIf
	SetPageCount()
	SetObjectiveDisplayed(100)
EndFunction

; Moon_SQ06_Vera_Branch (6A9F35) and all six of its quest nodes carry no conditions, and
; the converted QUST lost the FO76 event-condition block, so any script story event that
; reaches the branch starts this quest out of order. The Blue Ridge master quest owns the
; real order/one-per-day rule; refuse the start when it says this is not our turn.
; The namespaced script type must not be stored in a local -- the emitted local is
; unresolvable at runtime -- so the cast is inlined.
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
	SetObjectiveCompleted(100)
	SetObjectiveDisplayed(200)
EndFunction

Function Fragment_Stage_0300_Item_00()
	SetObjectiveCompleted(200)
	SetPageCount()
	SetObjectiveDisplayed(300)
EndFunction

Function Fragment_Stage_0410_Item_00()
	UpdatePageProgress()
EndFunction

Function Fragment_Stage_0420_Item_00()
	UpdatePageProgress()
EndFunction

Function Fragment_Stage_0430_Item_00()
	UpdatePageProgress()
EndFunction

Function Fragment_Stage_0440_Item_00()
	UpdatePageProgress()
EndFunction

Function Fragment_Stage_0450_Item_00()
	UpdatePageProgress()
EndFunction

Function Fragment_Stage_0500_Item_00()
	SetPageCount()
	SetObjectiveCompleted(300)
	SetObjectiveDisplayed(400)
EndFunction

Function Fragment_Stage_0600_Item_00()
	RemovePages()
EndFunction

Function Fragment_Stage_0610_Item_00()
	Game.GetPlayer().SetValue(Moon_SQ05_AV_QuestChoice, 1.0)
	SetObjectiveCompleted(400)
EndFunction

Function Fragment_Stage_0620_Item_00()
	Fragment_Stage_0610_Item_00()
	Game.GetPlayer().SetValue(Moon_SQ05_AV_QuestChoice, 2.0)
EndFunction

Function Fragment_Stage_0700_Item_00()
	SetObjectiveDisplayed(500)
EndFunction

Function Fragment_Stage_0800_Item_00()
	SetObjectiveCompleted(500)
	If !IsStageDone(9000)
		SetStage(9000)
	EndIf
EndFunction

Function Fragment_Stage_9000_Item_00()
	NotifyCostaBusinessCompleted()
	RemovePages()
	Stop()
EndFunction

Function UpdatePageProgress()
	SetPageCount()
	If IsStageDone(410) && IsStageDone(420) && IsStageDone(430) && IsStageDone(440) && IsStageDone(450) && !IsStageDone(500)
		SetStage(500)
	EndIf
EndFunction

Function SetPageCount()
	Int count = 0
	If IsStageDone(410)
		count += 1
	EndIf
	If IsStageDone(420)
		count += 1
	EndIf
	If IsStageDone(430)
		count += 1
	EndIf
	If IsStageDone(440)
		count += 1
	EndIf
	If IsStageDone(450)
		count += 1
	EndIf
	Actor player = Game.GetPlayer()
	If player != None && Moon_SQ05_AV_PagesCurrent != None
		player.SetValue(Moon_SQ05_AV_PagesCurrent, count)
	EndIf

	; Objective 300 reads <Global=B21_QuestVar_6A17A9_Pages_Current/_Max>; nothing else
	; writes either global, so the counter reads 0/0 until this publishes it.
	Quest owner = Self as Quest
	If owner as B21:QuestVariables
		(owner as B21:QuestVariables).SetVariable("Pages_Current", count as Float)
		(owner as B21:QuestVariables).SetVariable("Pages_Max", 5.0)
	EndIf
EndFunction

Function RemovePages()
	Actor player = Game.GetPlayer()
	If player == None
		Return
	EndIf
	player.RemoveItem(Moon_SQ05_Page1, 1, True)
	player.RemoveItem(Moon_SQ05_Page2, 1, True)
	player.RemoveItem(Moon_SQ05_Page3, 1, True)
	player.RemoveItem(Moon_SQ05_Page4, 1, True)
	player.RemoveItem(Moon_SQ05_Page5, 1, True)
EndFunction

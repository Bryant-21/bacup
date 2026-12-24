Function Fragment_Stage_0100_Item_00()
	If !IsCostaBusinessStartAllowed()
		Stop()
		Return
	EndIf
	Alias_Player.ForceRefIfEmpty(Game.GetPlayer())
	PublishIngredientCount()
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

; Objective 300 reads <Global=B21_QuestVar_6A0F94_IngredientsCurrent/_Max>. FO76 drove
; those from DefaultCounterQuest's CurrentValueTextVar/TargetValueTextVar; FO4's stock
; DefaultCounterQuest has no such properties, so the counter reads 0/0 without this.
Function PublishIngredientCount()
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

	Quest owner = Self as Quest
	If owner as B21:QuestVariables
		(owner as B21:QuestVariables).SetVariable("IngredientsCurrent", count as Float)
		(owner as B21:QuestVariables).SetVariable("IngredientsMax", 5.0)
	EndIf
EndFunction

Function Fragment_Stage_0200_Item_00()
	SetObjectiveCompleted(100)
	SetObjectiveDisplayed(200)
EndFunction

Function Fragment_Stage_0210_Item_00()
EndFunction

Function Fragment_Stage_0220_Item_00()
EndFunction

Function Fragment_Stage_0230_Item_00()
EndFunction

Function Fragment_Stage_0300_Item_00()
	SetObjectiveCompleted(200)
	Actor player = Game.GetPlayer()
	If player != None && MOON_SQ04_Rudy_ShoppingList != None && player.GetItemCount(MOON_SQ04_Rudy_ShoppingList) == 0
		player.AddItem(MOON_SQ04_Rudy_ShoppingList, 1, True)
	EndIf
	SetObjectiveDisplayed(300)
EndFunction

Function Fragment_Stage_0410_Item_00()
	CheckIngredientProgress()
EndFunction

Function Fragment_Stage_0420_Item_00()
	CheckIngredientProgress()
EndFunction

Function Fragment_Stage_0430_Item_00()
	CheckIngredientProgress()
EndFunction

Function Fragment_Stage_0440_Item_00()
	CheckIngredientProgress()
EndFunction

Function Fragment_Stage_0450_Item_00()
	CheckIngredientProgress()
EndFunction

Function Fragment_Stage_0500_Item_00()
	SetObjectiveCompleted(300)
	SetObjectiveDisplayed(400)
EndFunction

Function Fragment_Stage_0600_Item_00()
	SetObjectiveCompleted(400)
	Actor player = Game.GetPlayer()
	If player != None
		player.RemoveItem(Ref_Ingredient_ChickenDispenser, 1, True)
		player.RemoveItem(Ref_Ingredient_PorkNBeansDispenser, 1, True)
		player.RemoveItem(Ref_Ingredient_CornDispenser, 1, True)
		player.RemoveItem(Ref_Ingredient_TatosDispenser, 1, True)
		player.RemoveItem(Ref_Ingredient_SiltBeanDispenser, 1, True)
	EndIf
EndFunction

; Vinny's closing lines, the only way to stage 700, each ask for one of these values.
Function Fragment_Stage_0610_Item_00()
	Game.GetPlayer().SetValue(Moon_SQ04_AV_QuestChoice, 1.0)
	SetObjectiveDisplayed(500)
EndFunction

Function Fragment_Stage_0620_Item_00()
	Game.GetPlayer().SetValue(Moon_SQ04_AV_QuestChoice, 2.0)
	SetObjectiveDisplayed(500)
EndFunction

Function Fragment_Stage_0630_Item_00()
	Game.GetPlayer().SetValue(Moon_SQ04_AV_QuestChoice, 3.0)
	SetObjectiveDisplayed(500)
EndFunction

Function Fragment_Stage_9000_Item_00()
	NotifyCostaBusinessCompleted()
	SetObjectiveCompleted(500)
	Actor player = Game.GetPlayer()
	If player != None
		player.RemoveItem(MOON_SQ04_Rudy_ShoppingList, 1, True)
	EndIf
	Stop()
EndFunction

Function Fragment_Stage_9999_Item_00()
	Stop()
EndFunction

Function CheckIngredientProgress()
	PublishIngredientCount()
	If IsStageDone(410) && IsStageDone(420) && IsStageDone(430) && IsStageDone(440) && IsStageDone(450) && !IsStageDone(500)
		SetStage(500)
	EndIf
EndFunction

Bool Function CanContribute()
	Quests:E05_Radiation:QuestScript eventScript = GetOwningQuest() as Quests:E05_Radiation:QuestScript
	Return Parent.CanContribute() && eventScript != None && eventScript.IsStageDone(300) && !eventScript.IsOperationOver()
EndFunction

Function OnProgressItemsDeposited(Actor akActivator, Int aiCount)
	Quest radiationQuest = E05_Radiation
	If radiationQuest == None
		radiationQuest = GetOwningQuest()
	EndIf
	Quests:E05_Radiation:QuestScript eventScript = radiationQuest as Quests:E05_Radiation:QuestScript
	If eventScript != None
		eventScript.HandleOreDeposited(aiCount)
	EndIf
EndFunction

Event OnActivate(ObjectReference akSenderRef, ObjectReference akActionRef)
	Quest owningQuest = GetOwningQuest()
	If owningQuest == None || akActionRef != Game.GetPlayer() || owningQuest.IsStageDone(StageToSet)
		Return
	EndIf

	B21:QuestVariables variables = owningQuest as B21:QuestVariables
	If variables != None
		Int repaired = 0
		Int index = 0
		While index < GetCount()
			DefaultFixable2StateActivator pipe = GetAt(index) as DefaultFixable2StateActivator
			; The alias can receive OnActivate before the pipe's own repair handler.
			If pipe != None && (akSenderRef == pipe || !pipe.IsActivatorBroken())
				repaired += 1
			EndIf
			index += 1
		EndWhile
		variables.SetVariable(sPipesRepairedVariable, repaired as Float)
	EndIf

	If !owningQuest.IsObjectiveDisplayed(iObjectiveToShowOnFirstRepair)
		owningQuest.SetObjectiveCompleted(iObjectiveToCompleteOnFirstRepair)
		owningQuest.SetObjectiveDisplayed(iObjectiveToShowOnFirstRepair)
	EndIf

	TryToSetStage(akSenderRef, False)
EndEvent

Event OnActivate(ObjectReference akActionRef)
	ObjectReference playerRef = PlayerAlias.GetReference()
	If playerRef == None
		playerRef = Game.GetPlayer()
	EndIf
	Quest owningQuest = GetOwningQuest()
	If akActionRef != playerRef || owningQuest == None || ButtonStagesToSet == None || ButtonStagesToSet.Length == 0
		Return
	EndIf

	; FO4 drops the activation conditions on the three inspection triggers.
	Int inspectionStage = ButtonStagesToSet[0]
	If owningQuest.IsStageDone(inspectionStage)
		Return
	EndIf
	If (inspectionStage == 610 && !owningQuest.IsStageDone(600)) || (inspectionStage == 620 && !owningQuest.IsStageDone(610)) || (inspectionStage == 630 && !owningQuest.IsStageDone(625))
		Return
	EndIf

	Message messageToShow = FallbackMessage
	Int highestRequirement = -1
	Int index = 0
	While Messages != None && index < Messages.Length
		If Messages[index].ShownMessage != None && Messages[index].TargetAV != None && playerRef.GetValue(Messages[index].TargetAV) >= Messages[index].RequiredAmount && Messages[index].RequiredAmount > highestRequirement
			messageToShow = Messages[index].ShownMessage
			highestRequirement = Messages[index].RequiredAmount
		EndIf
		index += 1
	EndWhile
	If messageToShow == None
		Return
	EndIf

	Int selectedButton = messageToShow.Show()
	If selectedButton < 0 || selectedButton >= ButtonStagesToSet.Length
		Return
	EndIf
	Int stageToSet = ButtonStagesToSet[selectedButton]
	If stageToSet > 0 && !owningQuest.IsStageDone(stageToSet)
		owningQuest.SetStage(stageToSet)
	EndIf
EndEvent

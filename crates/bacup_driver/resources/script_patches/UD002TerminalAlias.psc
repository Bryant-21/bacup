Event OnActivate(ObjectReference akActionRef)
	Quest owner = GetOwningQuest()
	If akActionRef != Game.GetPlayer()
		Return
	EndIf
	If iStageToSet != 310
		owner.SetStage(iStageToSet)
		Return
	EndIf
	If owner.IsStageDone(350)
		Return
	EndIf
	Objects:UD002OldTunnelTerminal tunnel = GetReference() as Objects:UD002OldTunnelTerminal
	If tunnel != None && tunnel.LinkCustom03 != None
		ObjectReference doorRef = GetReference().GetLinkedRef(tunnel.LinkCustom03)
		If doorRef != None
			Int doorState = doorRef.GetOpenState()
			If doorState == 1 || doorState == 2
				Return
			EndIf
		EndIf
	EndIf
	owner.SetStage(iStageToSet)
EndEvent

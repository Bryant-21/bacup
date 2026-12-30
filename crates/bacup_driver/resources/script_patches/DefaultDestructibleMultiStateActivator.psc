Event OnDestructionStageChanged(int aiOldStage, int aiCurrentStage)
	If aiCurrentStage > 0
		SetLocalStateByName(DestroyedStateName)
		GoToState("Destroyed")
		ArmRepair()
	EndIf
EndEvent

; A destroyed activator gives no prompt in FO4, so its repair starts when the player comes near.
Function ArmRepair()
	If DefaultAliasOnObjectRepaired.NeedsRepair(Self) && DefaultAliasOnObjectRepaired.HasRepairCost(GetBaseObject())
		RegisterForDistanceLessThanEvent(Game.GetPlayer(), Self, 250.0)
	EndIf
EndFunction

Function RepairWhenNear()
	If DefaultAliasOnObjectRepaired.TryRepairObject(Self, Game.GetPlayer())
		If GetState() == "Destroyed" && !IsDestroyed()
			OnDestructionStageChanged(1, 0)
		EndIf
	EndIf
EndFunction

Event OnDistanceLessThan(ObjectReference akObj1, ObjectReference akObj2, Float afDistance)
	RepairWhenNear()
	If DefaultAliasOnObjectRepaired.NeedsRepair(Self)
		RegisterForDistanceGreaterThanEvent(Game.GetPlayer(), Self, 600.0)
	EndIf
EndEvent

Event OnDistanceGreaterThan(ObjectReference akObj1, ObjectReference akObj2, Float afDistance)
	ArmRepair()
EndEvent

Function SetLocalStateByName(String stateName)
	If stateName == "" || AnimationStates == None
		Return
	EndIf
	AnimationState[] states = AnimationStates
	Int i = 0
	While i < states.Length
		If states[i].StateName == stateName
			SetLocalState(i)
			i = states.Length
		Else
			i += 1
		EndIf
	EndWhile
EndFunction

State Destroyed
	Event OnActivate(ObjectReference akActionRef)
		If DefaultAliasOnObjectRepaired.TryRepairObject(Self, akActionRef as Actor)
			If GetState() == "Destroyed" && !IsDestroyed()
				OnDestructionStageChanged(1, 0)
			EndIf
		EndIf
	EndEvent

	Event OnDestructionStageChanged(int aiOldStage, int aiCurrentStage)
		If aiCurrentStage == 0 && aiOldStage > 0
			If ShouldRepairToFixedStateName != ""
				SetLocalStateByName(ShouldRepairToFixedStateName)
			Else
				SetLocalStateByName(StartStateName)
			EndIf
			GoToState("")
		EndIf
	EndEvent
EndState

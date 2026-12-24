Scriptname Fragments:Quests:QF_PETS_EscortToCorpse_0041C9B5 Extends Quest Hidden Const

Function Fragment_Stage_0100_Item_00()
	SetObjectiveDisplayed(100, True)

	; Alias 4 creates a disabled, temporary leveled ghoul as the escort destination.
	; Make it a corpse before it can enter combat at the player's camp.
	ReferenceAlias corpseAlias = GetAlias(4) as ReferenceAlias
	If corpseAlias != None
		Actor corpse = corpseAlias.GetActorReference()
		If corpse != None && corpse.IsDisabled()
			If !corpse.IsDead()
				corpse.KillSilent()
			EndIf
			corpse.Enable()
		EndIf
	EndIf
	ReferenceAlias pet = GetAlias(3) as ReferenceAlias
	If pet != None
		pet.TryToEvaluatePackage()
	EndIf
EndFunction

Function Fragment_Stage_9000_Item_00()
	SetObjectiveCompleted(100, True)
	Stop()
EndFunction

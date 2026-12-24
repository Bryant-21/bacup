Event OnEffectStart(Actor akTarget, Actor akCaster)
    DenizenDialogueScript ownerQuest = InitialQuest as DenizenDialogueScript
    If !akTarget || !ownerQuest || !ownerQuest.ArrayofAliasStructs
        Return
    EndIf
    DenizenDialogueScript:AliasStruct[] structs = ownerQuest.ArrayofAliasStructs
    Int found = structs.FindStruct("TargetActor", akTarget.GetActorBase())
    If found < 0 || !structs[found].DestAlias
        Return
    EndIf

    ; DenizenEnableMarker is a required event alias filled from Reference2.
    If !ownerQuest.IsRunning() && !ownerQuest.IsCompleted() && InitialQuestStartKeyword && DenizenLinkToEnableMarker
        ObjectReference marker = akTarget.GetLinkedRef(DenizenLinkToEnableMarker)
        If marker
            InitialQuestStartKeyword.SendStoryEventAndWait(akTarget.GetCurrentLocation(), akTarget, marker)
        EndIf
    EndIf
    If !ownerQuest.IsRunning() || akTarget.IsDead()
        Return
    EndIf
    If structs[found].DestAlias.GetReference() != akTarget
        structs[found].DestAlias.ForceRefTo(akTarget)
    EndIf
    ReferenceAlias general = ownerQuest.GeneralLinesDestAlias
    If !general || (general.GetReference() && general.GetReference().Is3DLoaded())
        Return
    EndIf
    SelectDenizenLines(ownerQuest, akTarget)
    general.ForceRefTo(akTarget)
EndEvent

Function SelectDenizenLines(DenizenDialogueScript ownerQuest, Actor speaker)
    ownerQuest.DialogueDT = 0
    If ownerQuest.NumberOfGeneralLines < 1 || Utility.RandomInt(1, 100) <= ownerQuest.ChanceToUseSpecificLines
        Return
    EndIf
    Int choice = Utility.RandomInt(1, ownerQuest.NumberOfGeneralLines)
    If (choice == 1 || choice == 8) && !speaker.IsInFaction(ownerQuest.Denizen_RaiderFac) && !speaker.IsInFaction(ownerQuest.Denizen_SettlerFac)
        Return
    EndIf
    If choice == 4
        ownerQuest.ChemsDV = Utility.RandomInt(1, ownerQuest.NumberOfChemChoices)
    ElseIf choice == 7
        ownerQuest.MagazineDV = Utility.RandomInt(1, ownerQuest.NumberOfMagChoices)
    ElseIf choice == 8
        Actor playerRef = Game.GetPlayer()
        Float crater = playerRef.GetValue(ownerQuest.Reputation_AV_Crater)
        Float foundation = playerRef.GetValue(ownerQuest.Reputation_AV_Foundation)
        ownerQuest.PlayersFactionRepDV = 0
        If crater > foundation
            ownerQuest.PlayersFactionRepDV = 1
        ElseIf foundation > crater
            ownerQuest.PlayersFactionRepDV = 2
        EndIf
    EndIf
    ownerQuest.DialogueDT = choice
EndFunction

Function Fragment_Stage_0010_Item_00()
    If !IsStageDone(100)
        SetStage(100)
    EndIf
EndFunction

Function Fragment_Stage_0100_Item_00()
    ObjectReference center = Alias_CenterMarker.GetReference()
    If !center || Alias_Ally.GetReference() || !COMP_AllySpawnMarker_List_Default
        Return
    EndIf
    Int count = COMP_AllySpawnMarker_List_Default.GetSize()
    If count < 1
        Return
    EndIf
    ActorBase allyBase = COMP_AllySpawnMarker_List_Default.GetAt(Utility.RandomInt(0, count - 1)) as ActorBase
    If allyBase
        Actor ally = center.PlaceActorAtMe(allyBase)
        If ally
            Alias_Ally.ForceRefTo(ally)
        EndIf
    EndIf
EndFunction

Function Fragment_Stage_1000_Item_00()
    RETriggerScript triggerScript = Alias_TRIGGER.GetReference() as RETriggerScript
    If triggerScript && triggerScript.myQuest == Self
        triggerScript.ReArmTrigger()
    EndIf
EndFunction

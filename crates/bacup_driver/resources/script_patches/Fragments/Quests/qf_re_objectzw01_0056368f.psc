Function Fragment_Stage_0010_Item_00()
    ObjectReference[] statues = New ObjectReference[0]
    Int index = 32
    While index <= 35
        ReferenceAlias statueAlias = GetAlias(index) as ReferenceAlias
        If statueAlias != None
            ObjectReference statue = statueAlias.GetReference()
            If statue != None
                If !statue.IsDisabled()
                    Return
                EndIf
                statues.Add(statue)
            EndIf
        EndIf
        index += 1
    EndWhile
    If statues.Length > 0
        statues[Utility.RandomInt(0, statues.Length - 1)].Enable()
    EndIf
EndFunction

Function Fragment_Stage_1000_Item_00()
    RETriggerScript triggerScript = Alias_TRIGGER.GetReference() as RETriggerScript
    If triggerScript != None && triggerScript.myQuest == Self
        triggerScript.ReArmTrigger()
    EndIf
EndFunction

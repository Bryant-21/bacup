Function Fragment_Stage_0010_Item_00()
    If W05_NPCNuke_HumanHazmatSuitOutfit == None
        Return
    EndIf
    EquipScientist(Alias_Actor01)
    EquipScientist(Alias_Actor02)
    EquipScientist(Alias_Actor03)
EndFunction

Function EquipScientist(ReferenceAlias scientistAlias)
    Actor scientist = scientistAlias.GetActorReference()
    If scientist != None
        scientist.SetOutfit(W05_NPCNuke_HumanHazmatSuitOutfit)
    EndIf
EndFunction

Function Fragment_Stage_1000_Item_00()
    RETriggerScript triggerScript = Alias_TRIGGER.GetReference() as RETriggerScript
    If triggerScript != None && triggerScript.myQuest == Self
        triggerScript.ReArmTrigger()
    EndIf
EndFunction

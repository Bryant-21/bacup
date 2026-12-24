Function Fragment_Stage_0020_Item_00()
    If W05_RE_TravelAF02_KillActor != None
        W05_RE_TravelAF02_KillActor.Start()
    EndIf
EndFunction

Function Fragment_Stage_1000_Item_00()
    RETriggerScript triggerScript = Alias_TRIGGER.GetReference() as RETriggerScript
    If triggerScript != None && triggerScript.myQuest == Self
        triggerScript.ReArmTrigger()
    EndIf
EndFunction

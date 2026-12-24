Function Fragment_Stage_0010_Item_00()
    If Alias_EnableMarker.GetReference() != None
        Alias_EnableMarker.GetReference().Enable()
    EndIf
EndFunction

Function Fragment_Stage_0020_Item_00()
EndFunction

Function Fragment_Stage_0040_Item_00()
EndFunction

Function Fragment_Stage_0050_Item_00()
EndFunction

Function Fragment_Stage_1000_Item_00()
    RETriggerScript triggerScript = Alias_TRIGGER.GetReference() as RETriggerScript
    If triggerScript != None && triggerScript.myQuest == Self
        triggerScript.ReArmTrigger()
    EndIf
EndFunction

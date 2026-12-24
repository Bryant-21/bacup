Function Fragment_Stage_0010_Item_00()
    If Alias_ClutterMarkerEnable.GetReference() != None
        Alias_ClutterMarkerEnable.GetReference().Enable()
    EndIf
    If Alias_ClutterMarkerDisable.GetReference() != None
        Alias_ClutterMarkerDisable.GetReference().Disable()
    EndIf
EndFunction

Function Fragment_Stage_0020_Item_00()
    If StartDialogue != None && StartDialogue.GetOwningQuest() == Self
        StartDialogue.Start()
    EndIf
EndFunction

Function Fragment_Stage_0030_Item_00()
    If StartDialogue != None && StartDialogue.GetOwningQuest() == Self
        StartDialogue.Start()
    EndIf
EndFunction

Function Fragment_Stage_1000_Item_00()
    RETriggerScript triggerScript = Alias_TRIGGER.GetReference() as RETriggerScript
    If triggerScript != None && triggerScript.myQuest == Self
        triggerScript.ReArmTrigger()
    EndIf
EndFunction

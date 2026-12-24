Function Fragment_Stage_0150_Item_00()
    ObjectReference source = Alias_TravelMarkerA03.GetReference()
    If source != None && pSound != None
        pSound.Play(source)
    EndIf
EndFunction

Function Fragment_Stage_1000_Item_00()
    RETriggerScript triggerScript = Alias_TRIGGER.GetReference() as RETriggerScript
    If triggerScript != None
        triggerScript.ReArmTrigger()
    EndIf
EndFunction

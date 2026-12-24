Function Fragment_Stage_0050_Item_00()
    ObjectReference sourceMarker = Alias_TravelMarkerA03.GetReference()
    If sourceMarker != None && pSound != None
        pSound.Play(sourceMarker)
    EndIf
EndFunction

Function Fragment_Stage_1000_Item_00()
    RETriggerScript triggerScript = Alias_TRIGGER.GetReference() as RETriggerScript
    If triggerScript != None
        triggerScript.ReArmTrigger()
    EndIf
EndFunction

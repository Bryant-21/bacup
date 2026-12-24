Function Fragment_Stage_0100_Item_00()
    ObjectReference howlMarker = Alias_TravelMarkerA03.GetReference()
    If pSound != None && howlMarker != None
        pSound.Play(howlMarker)
    EndIf
EndFunction

Function Fragment_Stage_1000_Item_00()
    RETriggerScript triggerScript = Alias_TRIGGER.GetReference() as RETriggerScript
    If triggerScript != None
        triggerScript.ReArmTrigger()
    EndIf
EndFunction

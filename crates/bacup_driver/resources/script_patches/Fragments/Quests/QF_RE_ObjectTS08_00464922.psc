Function Fragment_Stage_0100_Item_00()
    ObjectReference sleepSound = Alias_SleepSound.GetReference()
    If sleepSound != None && !IsStageDone(200)
        sleepSound.Enable()
    EndIf
EndFunction

Function Fragment_Stage_0200_Item_00()
    ObjectReference sleepSound = Alias_SleepSound.GetReference()
    If sleepSound != None
        sleepSound.Disable()
    EndIf
EndFunction

Function Fragment_Stage_1000_Item_00()
    RETriggerScript triggerScript = Alias_TRIGGER.GetReference() as RETriggerScript
    If triggerScript != None
        triggerScript.ReArmTrigger()
    EndIf
EndFunction

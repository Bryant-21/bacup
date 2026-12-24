Function Fragment_Stage_0050_Item_00()
    ObjectReference visitor = Alias_MysteriousMan.GetReference()
    If visitor != None && !visitor.IsDisabled()
        If pExplosion != None
            visitor.PlaceAtMe(pExplosion)
        EndIf
        visitor.DisableNoWait()
    EndIf
    Stop()
EndFunction

Function Fragment_Stage_1000_Item_00()
    RETriggerScript triggerScript = Alias_TRIGGER.GetReference() as RETriggerScript
    If triggerScript != None
        triggerScript.ReArmTrigger()
    EndIf
EndFunction

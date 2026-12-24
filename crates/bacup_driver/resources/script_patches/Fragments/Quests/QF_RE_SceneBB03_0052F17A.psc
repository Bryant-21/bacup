Function Fragment_Stage_0100_Item_00()
    If !IsStageDone(200) && RE_SceneBB03_Scene != None && !RE_SceneBB03_Scene.IsPlaying()
        RE_SceneBB03_Scene.Start()
    EndIf
EndFunction

Function Fragment_Stage_0200_Item_00()
    ObjectReference deathclaw = Alias_Deathclaw.GetReference()
    If deathclaw != None && deathclaw.IsDisabled() && !deathclaw.IsDeleted()
        deathclaw.Enable()
    EndIf
EndFunction

Function Fragment_Stage_1000_Item_00()
    RETriggerScript triggerScript = Alias_TRIGGER.GetReference() as RETriggerScript
    If triggerScript != None
        triggerScript.ReArmTrigger()
    EndIf
EndFunction
